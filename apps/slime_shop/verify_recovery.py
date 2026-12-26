"""Independent model, real TCP clients and forced process stops. Python 3.10+."""

import argparse
import concurrent.futures
import http.client
import json
import select
import socket
import sqlite3
import subprocess
import sys
import tempfile
import time
from contextlib import closing, contextmanager
from pathlib import Path


def wire(value):
    return json.dumps(value, separators=(",", ":")).encode()


def order(identity, quantity):
    return {"id": identity, "sku": 101, "qty": quantity}


A = order(1, 3)
B = order(2, 2)


class Reference:
    """Derive balances from orders alone, never from the server's response."""

    def __init__(self):
        self.receipts = {}

    def balance(self):
        sold = sum(row[1] for row in self.receipts.values())
        return 10 - sold, 0, sold * 1500

    def post(self, request):
        key, sku, qty = request["id"], request["sku"], request["qty"]
        prior = self.receipts.get(key)
        if prior and prior[:2] == (sku, qty):
            return 201, prior[2]
        if prior or sku != 101 or qty > self.balance()[0]:
            return 409, wire({"status": 409})
        self.receipts[key] = (sku, qty, None)
        stock, reserved, ledger = self.balance()
        payload = wire({"order": request, "amount": qty * 1500,
                        "balance": {"stock": stock, "reserved": reserved, "ledger": ledger}})
        self.receipts[key] = (sku, qty, payload)
        return 201, payload

    def check(self, database):
        with closing(sqlite3.connect(database.as_uri() + "?mode=ro", uri=True)) as db:
            db.execute("BEGIN")
            assert db.execute("PRAGMA integrity_check").fetchall() == [("ok",)]
            actual = db.execute("SELECT stock,reserved,ledger FROM balance").fetchall()
            assert actual == [self.balance()], (actual, self.balance())
            rows = db.execute("SELECT id,sku,qty,response FROM receipts ORDER BY id").fetchall()
            expected = [(key, *row) for key, row in sorted(self.receipts.items())]
            assert rows == expected, (rows, expected)


def event(server):
    if not select.select([server.stdout], [], [], 10)[0]:
        raise TimeoutError("host checkpoint missing")
    line = server.stdout.readline()
    if not line:
        raise RuntimeError(f"host exited {server.poll()}")
    return line.strip()


@contextmanager
def running(library, database, stop="none", timeout=3):
    cmd = [sys.executable, "-B", __file__, "--worker", stop, library, database,
           "--timeout", str(timeout)]
    with subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as child:
        try:
            yield child, int(event(child))
        finally:
            child.kill()
            child.wait(timeout=5)


def request(port, body, path="/checkout", method="POST"):
    with closing(http.client.HTTPConnection("127.0.0.1", port, timeout=6)) as client:
        client.request(method, path, wire(body) if isinstance(body, dict) else body,
                       {"Content-Type": "application/json"})
        response = client.getresponse()
        return response.status, response.read()


def stopped_commit(port, child, boundary):
    with concurrent.futures.ThreadPoolExecutor(1) as pool:
        pending = pool.submit(request, port, A)
        assert event(child) == boundary
        child.kill()
        child.wait(timeout=5)
        try:
            pending.result()
        except (ConnectionError, http.client.RemoteDisconnected):
            return
        raise AssertionError("received a response despite simulated process death")


def recover(library, directory):
    for point in ("before_begin", "after_begin", "after_receipt", "before_commit", "after_commit"):
        db = directory / (point + ".db")
        expected = Reference()
        with running(library, db, point) as (child, port):
            expected.check(db)
            stopped_commit(port, child, point)
        if point == "after_commit":
            expected.post(A)
        with running(library, db) as (_, port):
            expected.check(db)
            if point != "after_commit":
                assert request(port, A) == expected.post(A)
                expected.check(db)
            for body in (B, A, A, order(1, 4), order(3, 6), dict(A, sku=999)):
                assert request(port, body) == expected.post(body)
                expected.check(db)
            assert expected.balance() == (5, 0, 7500) and len(expected.receipts) == 2
            reordered = b'{ "qty":3, "id":1, "sku":101 }'
            assert request(port, reordered) == expected.post(A)
            expected.check(db)
        print(f"{point}: recovered, stock=5 reserved=0 ledger=7500 receipts=2")


def race(library, directory):
    db = directory / "race.db"
    expected = Reference()
    with running(library, db) as (_, port):
        for body in (A, B, A):
            result = expected.post(body)
            with concurrent.futures.ThreadPoolExecutor(8) as pool:
                futures = [pool.submit(request, port, body) for _ in range(16)]
                for future in futures:
                    assert future.result() == result
            expected.check(db)
        for bad in (b'{"id":3,', b'{"id":3,"sku":101,"qty":2,"qty":3}', b'\xff',
                    order(0, 1), order(3, 0), order(3, 2**32), dict(A, extra=1)):
            assert request(port, bad) == (400, b'{"status":400}'), bad
        assert request(port, A, "/other") == (404, b'{"status":404}')
        assert request(port, A, method="GET") == (405, b'{"status":405}')
        expected.check(db)
    print("48 concurrent submissions, payload checks and routing passed")


def aborts(library, directory):
    db = directory / "cancel.db"
    expected = Reference()
    with running(library, db, "before_commit") as (child, port):
        with socket.create_connection(("127.0.0.1", port), timeout=5) as client:
            payload = wire(A)
            client.sendall(b"POST /checkout HTTP/1.0\r\nContent-Length: %d\r\n\r\n" %
                           len(payload) + payload)
            assert event(child) == "before_commit"
            client.shutdown(socket.SHUT_WR)
            child.stdin.write("go\n")
            child.stdin.flush()
            response = http.client.HTTPResponse(client)
            response.begin()
            assert response.status == 499 and response.read() == b'{"status":499}'
        expected.check(db)
    with running(library, db, "before_commit", 0.2) as (child, port):
        with concurrent.futures.ThreadPoolExecutor(1) as pool:
            pending = pool.submit(request, port, A)
            assert event(child) == "before_commit"
            time.sleep(0.25)
            child.stdin.write("go\n")
            child.stdin.flush()
            assert pending.result() == (504, b'{"status":504}')
        expected.check(db)
    with running(library, db) as (_, port):
        assert request(port, A) == expected.post(A)
        expected.check(db)
    print("cancellation and expired deadline rolled back, same request then succeeded")


def main():
    if not __debug__:
        raise RuntimeError("validation requires Python assertions")
    if sys.argv[1:2] == ["--worker"]:
        from host import serve
        point = sys.argv[2]
        sys.argv = sys.argv[:1] + sys.argv[3:]

        def pause(stage):
            if stage == point:
                print(stage, flush=True)
                input()

        serve(pause)
        return
    parser = argparse.ArgumentParser()
    parser.add_argument("library", type=Path)
    args = parser.parse_args()
    work = Path(tempfile.mkdtemp(prefix="shop-", dir=args.library.resolve().parent))
    print(f"recovered databases: {work}")
    recover(args.library, work)
    race(args.library, work)
    aborts(args.library, work)


if __name__ == "__main__":
    main()
