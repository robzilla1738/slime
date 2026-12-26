"""Loopback TCP framing, native Slime ABI and a single SQLite commit boundary."""

import argparse
import ctypes as c
import select
import socket
import sqlite3
import time
from contextlib import closing
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

U32 = c.c_uint32
U64 = c.c_uint64


class Slice(c.Structure):
    _fields_ = [("ptr", c.c_char_p), ("length", c.c_size_t)]

    @classmethod
    def read(cls, data):
        return cls(data, len(data))


class Checkout(c.Structure):
    _fields_ = [("id", U32), ("sku", U32), ("qty", U32)]


class Balance(c.Structure):
    _fields_ = [("stock", U32), ("reserved", U32), ("ledger", U64)]

    def values(self):
        return self.stock, self.reserved, self.ledger


class Slime:
    """Signatures correspond to the generated slime_shop.h."""

    def __init__(self, path):
        lib = c.CDLL(str(Path(path).resolve()))
        self.open = lib.shop_open
        self.open.argtypes = [c.POINTER(Balance)]
        self.open.restype = None
        self.decode = lib.shop_decode
        self.decode.argtypes = [Slice, Slice, Slice, c.POINTER(Checkout)]
        self.apply = lib.shop_apply
        self.apply.argtypes = [U32] * 5 + [c.POINTER(Balance)]
        self.gate = lib.shop_gate
        self.gate.argtypes = [U32, U32]
        self.response = lib.shop_response
        self.response.argtypes = [U32] * 6 + [U64, U64, Slice]
        for function in (self.decode, self.apply, self.gate, self.response):
            function.restype = U32

    def render(self, status, request, balance, previous=0):
        buf = c.create_string_buffer(512)
        dest = Slice(c.cast(buf, c.c_char_p), len(buf))
        n = self.response(status, request.id, request.sku, request.qty, *balance.values(), previous, dest)
        if not 0 < n <= len(buf):
            raise RuntimeError("Slime response exceeds ABI buffer")
        return status, buf.raw[:n]

    def error(self, status):
        return self.render(status, Checkout(), Balance())


class Ledger:
    def __init__(self, path, slime, checkpoint):
        self.path = path
        self.slime = slime
        self.checkpoint = checkpoint
        with closing(self.connect(5)) as db:
            if db.execute("PRAGMA journal_mode=WAL").fetchone() != ("wal",):
                raise RuntimeError("SQLite WAL required")
            db.executescript("""
                BEGIN IMMEDIATE;
                CREATE TABLE IF NOT EXISTS balance(
                    singleton INTEGER PRIMARY KEY CHECK(singleton=1),
                    stock INTEGER NOT NULL CHECK(stock>=0),
                    reserved INTEGER NOT NULL CHECK(reserved>=0),
                    ledger INTEGER NOT NULL CHECK(ledger>=0)
                );
                CREATE TABLE IF NOT EXISTS receipts(
                    id INTEGER PRIMARY KEY CHECK(id>0),
                    sku INTEGER NOT NULL,
                    qty INTEGER NOT NULL CHECK(qty>0),
                    response BLOB NOT NULL
                );
            """)
            initial = Balance()
            slime.open(initial)
            db.execute("INSERT OR IGNORE INTO balance VALUES (1,?,?,?)", initial.values())
            db.commit()

    def connect(self, timeout):
        db = sqlite3.connect(self.path, timeout=timeout, isolation_level=None)
        db.execute("PRAGMA synchronous=FULL")
        return db

    def checkout(self, order, gate, remaining):
        # Closing an uncommitted connection always rolls back its write set.
        with closing(self.connect(max(0, remaining()))) as db:
            self.checkpoint("before_begin")
            db.execute("BEGIN IMMEDIATE")
            self.checkpoint("after_begin")
            if (status := gate()) != 200:
                return self.slime.error(status)
            prior = db.execute(
                "SELECT sku,qty,response FROM receipts WHERE id=?", (order.id,)
            ).fetchone()
            balance = Balance(*db.execute("SELECT stock,reserved,ledger FROM balance").fetchone())
            sku, qty, response = prior or (0, 0, None)
            previous = balance.ledger
            status = self.slime.apply(order.id, order.sku, order.qty, sku, qty, balance)
            if status == 200:
                if response is None:
                    raise RuntimeError("Slime requested a missing receipt")
                return 201, response
            if status != 201:
                return self.slime.error(status)

            result = self.slime.render(status, order, balance, previous)
            db.execute("INSERT INTO receipts VALUES (?,?,?,?)",
                       (order.id, order.sku, order.qty, result[1]))
            self.checkpoint("after_receipt")
            db.execute("UPDATE balance SET stock=?,reserved=?,ledger=?", balance.values())
            self.checkpoint("before_commit")
            if (status := gate()) != 200:
                return self.slime.error(status)
            db.commit()
            self.checkpoint("after_commit")
            return result


class Transport(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def handle(self):
        self.connection.settimeout(self.server.timeout_seconds)
        self.deadline = time.monotonic() + self.server.timeout_seconds
        super().handle()

    def remaining(self):
        return self.deadline - time.monotonic()

    def gate(self):
        disconnected = False
        if select.select([self.connection], [], [], 0)[0]:
            try:
                disconnected = not self.connection.recv(1, socket.MSG_PEEK)
            except ConnectionError:
                disconnected = True
        return self.server.ledger.slime.gate(disconnected, self.remaining() <= 0)

    def dispatch(self):
        slime = self.server.ledger.slime
        lengths = self.headers.get_all("Content-Length", [])
        if self.headers.get("Transfer-Encoding") is not None or len(lengths) > 1:
            return slime.error(400)
        raw = lengths[0] if lengths else "0"
        if not raw.isascii() or not raw.isdigit() or len(raw) > 9:
            return slime.error(400)
        if int(raw) > 4096:
            return slime.error(413)
        body = self.rfile.read(int(raw))
        if len(body) != int(raw):
            return slime.error(400)
        body.decode("utf-8")
        order = Checkout()
        status = slime.decode(Slice.read(self.command.encode("ascii")),
                              Slice.read(self.path.encode("ascii")), Slice.read(body), order)
        if status != 200:
            return slime.error(status)
        try:
            return self.server.ledger.checkout(order, self.gate, self.remaining)
        except sqlite3.Error:
            return slime.error(504 if self.remaining() <= 0 else 503)

    def do_POST(self):
        try:
            status, payload = self.dispatch()
        except UnicodeError:
            status, payload = self.server.ledger.slime.error(400)
        except TimeoutError:
            status, payload = self.server.ledger.slime.error(504)
        try:
            self.send_response_only(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(payload)))
            self.send_header("Connection", "close")
            self.end_headers()
            if self.command != "HEAD":
                self.wfile.write(payload)
        except ConnectionError:
            pass

    do_GET = do_HEAD = do_PUT = do_PATCH = do_DELETE = do_OPTIONS = do_POST


def serve(checkpoint=lambda _: None):
    parser = argparse.ArgumentParser()
    parser.add_argument("library")
    parser.add_argument("database")
    parser.add_argument("--port", type=int, default=0)
    parser.add_argument("--timeout", type=float, default=3)
    args = parser.parse_args()
    ledger = Ledger(args.database, Slime(args.library), checkpoint)
    with ThreadingHTTPServer(("127.0.0.1", args.port), Transport) as server:
        server.ledger = ledger
        server.timeout_seconds = args.timeout
        print(server.server_port, flush=True)
        server.serve_forever()


if __name__ == "__main__":
    serve()
