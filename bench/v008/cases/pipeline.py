"""Real W5 wire ordering, writer barriers, process death and ownership controls."""
import argparse
from contextlib import closing, contextmanager
from hashlib import sha256
import json
import os
from pathlib import Path
import select
import signal
import socket
import sqlite3
import struct
import subprocess
import time

from native_matrix import check, retain
from record_perf_audit import audit_http, checksum, frames, packed, require, unique
from record_perf_effects import db_scopes, rows, w5_transactions

HERE = Path(__file__).resolve().parent
CONTRACT = HERE / "w5.contract"
# Wire identity, business key, order ID, price, expected cumulative receipt.
A = ("A", "A", 7, 7, 7)
B = ("B", "B", 11, 11, 18)
RETRY = ("A_retry", "A", 7, 7, 7)
C = ("C", "C", 13, 13, 13)


def exchange(item):
    _, key, order, cents, total = item
    body = json.dumps(dict(req_id=key, csv=f"{order},{cents}"), separators=(",", ":")).encode()
    receipt = f'{{"req_id":"{key}","decisions":[1],"total_cents":"{total}"}}'.encode()
    return body, 200, receipt


def request(item, padding=0):
    body = exchange(item)[0]
    return (f"POST /import HTTP/1.1\r\nHost: localhost\r\nX-Request-Id: {item[0]}\r\n"
            f"Content-Type: application/json\r\nContent-Length: {len(body)}\r\n"
            f"X-Pad: {'x' * padding}\r\n\r\n").encode() + body


def receive(reader, name, expected, code=200):
    # One buffered reader per socket so coalesced replies retain their tail.
    status = reader.readline(4096)
    require(status.startswith(f"HTTP/1.1 {code} ".encode()), f"{name} status {status!r}")
    lengths, connections = [], []
    for _ in range(64):
        line = reader.readline(4096)
        if line == b"\r\n":
            break
        require(line.endswith(b"\r\n"), "short response header")
        field, value = line.split(b":", 1)
        if field.lower() == b"content-length":
            lengths.append(int(value))
        if field.lower() == b"connection":
            connections.append(value.strip().lower())
    else:
        raise ValueError("too many response headers")
    require(lengths == [len(expected)], f"wrong content length for {name}: {lengths}")
    actual = reader.read(len(expected))
    require(actual == expected, f"wrong receipt for {name}: {actual!r}, expected {expected!r}")
    return connections


def receipt(reader, item):
    receive(reader, item[0], exchange(item)[2])


def payload_hash(item):
    return sha256(f"{item[2]},{item[3]}\n".encode()).hexdigest()


def durable(db, items, snapshot=None):
    with closing(sqlite3.connect(f"{db.as_uri()}?mode=ro", uri=True)) as conn:
        require(conn.execute("PRAGMA integrity_check").fetchall() == [("ok",)], "invalid database")
        require(conn.execute("SELECT id,total FROM ledger").fetchall() ==
                [(1, sum(i[3] for i in items))], "ledger mismatch")
        orders = [(str(i[2]), i[3]) for i in items]
        require(conn.execute("SELECT id,cents FROM orders ORDER BY rowid").fetchall() == orders,
                "incorrect order rows")
        receipts = [(i[1], payload_hash(i), exchange(i)[2].decode())
                    for i in items]
        require(conn.execute("SELECT req_id,payload_hash,outcome FROM requests ORDER BY rowid").fetchall()
                == receipts, "incorrect durable receipts")
        if snapshot:
            with closing(sqlite3.connect(snapshot)) as copy:
                conn.backup(copy)


@contextmanager
def service(binary, db, fault, recording=None, *, kill=False, slots=128, capacity=64):
    env = {k: v for k, v in os.environ.items() if not k.startswith("SLIME_")}
    env.update(SLIME_GRANT_FS_ROOT=str(db.parent), SLIME_GRANT_NET="loopback", SLIME_GRANT_DB=str(db))
    if recording:
        env["SLIME_RECORD_OUT"] = str(recording)
    with subprocess.Popen([binary, "--db", db, "--port", "0", "--fault", fault,
                           "--max-connections", str(slots), "--capacity", str(capacity)],
                          env=env, stdout=subprocess.PIPE) as proc:
        try:
            require(select.select([proc.stdout], [], [], 5)[0], "W5 startup timeout")
            port = json.loads(proc.stdout.readline())["port"]
            yield proc, port
            if kill:
                require(proc.poll() == -signal.SIGKILL, "expected process death")
            else:
                require(proc.poll() is None, "unexpected W5 exit")
        finally:
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    raise
                require(proc.returncode == 0, "W5 shutdown failed")


def paused(db):
    deadline = time.monotonic() + 2
    while not Path(str(db) + ".paused").exists():
        require(time.monotonic() < deadline, "writer did not reach barrier")
        time.sleep(.001)


def connect(port):
    return socket.create_connection(("127.0.0.1", port), timeout=5)


def advance(port, count):
    # Each completed probe forces a further pass over the waiting connection.
    with connect(port) as probe, probe.makefile("rb") as reader:
        for _ in range(count):
            probe.sendall(b"GET /health HTTP/1.1\r\nHost: localhost\r\n\r\n")
            receive(reader, "health", b'{"ok":true}')


def connection_limit(binary, folder):
    # Keep pipelining below the recorder's separate FIFO bound. The final
    # coalesced pair crosses the service's connection lifetime boundary.
    db = folder / "limit.sqlite"
    with service(binary, db, "none", slots=1) as (_, port):
        with connect(port) as sock, sock.makefile("rb") as reader:
            for start in range(0, 255, 15):
                sock.sendall(b"".join(
                    f"GET /health HTTP/1.1\r\nHost: localhost\r\nX-Request-Id: h{i}\r\n\r\n".encode()
                    for i in range(start, start + 15)))
                for i in range(start, start + 15):
                    require(b"close" not in receive(reader, f"health {i}", b'{"ok":true}'),
                            "premature close")
            sock.sendall(request(A) + request(B))
            require(receive(reader, A[0], exchange(A)[2]) == [b"close"], "missing close at 256")
            require(reader.read(1) == b"", "reply after connection limit")
        with connect(port) as sock, sock.makefile("rb") as reader:
            sock.sendall(request(RETRY))
            receipt(reader, RETRY)
    durable(db, [A])


def pressure(binary, folder):
    db = folder / "pressure.sqlite"
    with service(binary, db, "pause") as (_, port), connect(port) as sock, sock.makefile("rb") as reader:
        sock.sendall(request(A))
        paused(db)
        # Legal requests individually, collectively larger than one input slot.
        batch = [(f"wire_{i}", *(A if i % 2 else B)[1:]) for i in range(9)]
        wire = b"".join(request(item, 3400) for item in batch) + request(RETRY)
        end = len(request(batch[0], 3400))
        sock.sendall(wire[:24])
        advance(port, 2)
        sock.sendall(wire[24:end - 3])
        advance(port, 64)
        sock.sendall(wire[end - 3:])
        for _ in range(2):
            advance(port, 200)
        Path(str(db) + ".resume").touch()
        for item in [A, *batch, RETRY]:
            receipt(reader, item)
    durable(db, [A, B])


def queued(binary, folder):
    db = folder / "queued.sqlite"
    with service(binary, db, "pause", capacity=2) as (_, port), connect(port) as first, first.makefile("rb") as reader:
        first.sendall(request(A))
        paused(db)
        with connect(port) as other:
            other.sendall(request(B))
            advance(port, 3)
            # With A paused inside the writer, an immediate 429 proves B
            # already occupies the second slot before we disconnect it.
            with connect(port) as probe, probe.makefile("rb") as rejected:
                probe.sendall(request(C))
                receive(rejected, "admission probe", b'{"error":"queue_full"}', 429)
            disconnect(other)
        Path(str(db) + ".resume").touch()
        receipt(reader, A)
        # A retry must observe the original receipt. The queued write must
        # have been discarded before this read can reach the writer.
        first.sendall(request(RETRY))
        receipt(reader, RETRY)
    durable(db, [A])


BATCH_CASES = ("commit", "cancel-first", "cancel-last", "kill")


def shared_batch(binary, folder, case):
    """Observe both sides of a shared writer transaction, including a lost member."""
    db = folder / f"batch-{case}.sqlite"
    archive = db.with_suffix(".slimerun") if case == "commit" else None
    with service(binary, db, "batch", archive, kill=case == "kill", capacity=2) as (proc, port), \
            connect(port) as first, connect(port) as last:
        first.sendall(request(A))
        paused(db)
        last.sendall(request(B))
        advance(port, 3)
        with connect(port) as probe, probe.makefile("rb") as rejected:
            probe.sendall(request(C))
            receive(rejected, "full batch", b'{"error":"queue_full"}', 429)
        Path(str(db) + ".resume").touch()
        paused(str(db) + ".staged")
        durable(db, [], folder / f"batch-{case}-before.sqlite")
        if case == "kill":
            proc.kill()
            proc.wait(timeout=5)
        else:
            if case.startswith("cancel-"):
                cancelled, survivor = (first, last) if case == "cancel-first" else (last, first)
                disconnect(cancelled)
            Path(str(db) + ".staged.resume").touch()
            if case == "commit":
                with first.makefile("rb") as a, last.makefile("rb") as b:
                    receipt(a, A)
                    receipt(b, B)
            else:
                with survivor.makefile("rb") as reader:
                    receive(reader, "aborted sibling", b'{"error":"batch_cancelled"}', 503)
    durable(db, [A, B] if case == "commit" else [], folder / f"batch-{case}-after.sqlite")
    with service(binary, db, "none") as (_, port), connect(port) as sock, sock.makefile("rb") as reader:
        sock.sendall(request(RETRY) + request(B))
        receipt(reader, RETRY)
        receipt(reader, B)
    durable(db, [A, B])


def verify_shared(folder):
    for case in BATCH_CASES:
        durable(folder / f"batch-{case}-before.sqlite", [])
        durable(folder / f"batch-{case}-after.sqlite", [A, B] if case == "commit" else [])
        durable(folder / f"batch-{case}.sqlite", [A, B])
    events = list(frames((folder / "batch-commit.slimerun").read_bytes()))
    # Health probes and a rejected import are also on the wire. They
    # must not produce additional commits or affect the receipt delta.
    transactions = list(w5_transactions(events))
    require(len(transactions) == 1, "expected exactly one shared commit")
    tx, before, snapshot = transactions[0]
    compare_tables(before, [], False)
    require(len(snapshot) == 3, "wrong batch snapshot table count")
    if os.uname().sysname == "Linux":
        require(all(t.get("snapshot") == "changes" for t in snapshot),
                "released W5 savepoints must preserve row recording")
    compare_tables({t["table"]: rows(t) for t in snapshot}, [A, B], False)
    intent, = [e for e in events if e["kind_name"] == "TxCommitIntent"]
    require(packed(intent) == tx and intent["request_id"] == ""
            and intent["payload"].get("request_scope") == "overlap", "false sole owner")
    connections = set()
    for item in A, B:
        start, reply = [e for e in events if e["kind_name"] in ("RequestStart", "ResponseSent")
                        and e["request_id"] == item[0]]
        body, _, result = exchange(item)
        require(start["kind_name"] == "RequestStart" and start["payload"]["body"].encode() == body
                and reply["kind_name"] == "ResponseSent" and reply["payload"]["body"].encode() == result
                and packed(start) == packed(reply) and start["seq"] < intent["seq"] < reply["seq"],
                "shared batch wire order or receipt mismatch")
        connections.add(packed(start))
    require(len(connections) == 2, "shared batch must use two socket generations")


def pipeline(binary, folder):
    db, archive = folder / "pipeline.sqlite", folder / "pipeline.slimerun"
    with service(binary, db, "pause", archive) as (_, port):
        with connect(port) as sock, sock.makefile("rb") as reader:
            sock.sendall(request(A) + request(B) + request(RETRY))
            paused(db)
            # Prove overlap from the recorded frame order below.
            Path(str(db) + ".resume").touch()
            for item in A, B, RETRY:
                receipt(reader, item)
    durable(db, [A, B])
    return archive


def verify_archive(archive):
    events = list(frames(archive.read_bytes()))
    audit_http(events, "/import", [exchange(i) for i in (A, B, RETRY)])
    for kind, index in (("RequestStart", 0), ("ResponseSent", 2)):
        require([(e["request_id"], e["payload"]["body"].encode()) for e in events
                 if e["kind_name"] == kind] == [(i[0], exchange(i)[index]) for i in (A, B, RETRY)],
                f"wrong {kind} body or sequence")
    http = [(e["kind_name"], e["request_id"], packed(e)) for e in events
            if e["kind_name"] in ("RequestStart", "ResponseSent")]
    require(len({h for _, _, h in http}) == 1, "socket generation changed")
    require([(kind, rid) for kind, rid, _ in http] ==
            [(k, i[0]) for k in ("RequestStart", "ResponseSent") for i in (A, B, RETRY)],
            "requests did not overlap or replies out of order")
    require(db_scopes(events)["outcomes"].get("overlap") == 3, "missing shared outcomes")
    # The retry takes a read-only path. Its intent covers just requests.
    # Compare committed snapshots with independent expected table contents.
    expected = [[], [A], [A, B], [A, B]]
    intents = [e for e in events if e["kind_name"] == "TxCommitIntent"]
    require(len(intents) == 3 and len({packed(e) for e in intents}) == 3, "transaction handle reuse")
    transactions = list(w5_transactions(events, receipt_reads={packed(intents[2])}))
    require(len(transactions) == 3, "wrong commit count")
    for i, (tx, before, snapshot) in enumerate(transactions):
        require(packed(intents[i]) == tx, "transaction order")
        after = {table["table"]: rows(table) for table in snapshot}
        require(len(after) == len(snapshot), "duplicate table in commit intent")
        compare_tables(before, expected[i], i == 2)
        compare_tables(after, expected[i + 1], i == 2)


def compare_tables(tables, items, retry):
    expected = {"requests": {item[1]: dict(req_id=item[1], payload_hash=payload_hash(item),
                                            outcome=exchange(item)[2].decode()) for item in items}}
    if not retry:
        expected["orders"] = {str(i[2]): dict(id=str(i[2]), cents=i[3]) for i in items}
        expected["ledger"] = {"1": dict(id=1, total=sum(i[3] for i in items))}
    actual = {name: {pk: {col: cell["v"] for col, cell in row.items()} for pk, row in data.items()}
              for name, data in tables.items()}
    require(actual == expected, "wrong transaction snapshot")


def recovery(binary, folder, fault):
    db = folder / (fault + ".sqlite")
    with service(binary, db, fault, kill=fault != "pause") as (proc, port), connect(port) as sock:
        sock.sendall(request(A) + request(B))
        paused(db)
        before = [A] if fault == "lost" else []
        durable(db, before, folder / f"{fault}-paused.sqlite")
        if fault == "pause":
            disconnect(sock)
            Path(str(db) + ".resume").touch()
        else:
            proc.kill()
            proc.wait(timeout=5)
    durable(db, before, folder / f"{fault}-stopped.sqlite")
    with service(binary, db, "none") as (_, port), connect(port) as sock, sock.makefile("rb") as reader:
        sock.sendall(request(RETRY) + request(B))
        receipt(reader, RETRY)
        receipt(reader, B)
        sock.sendall(request(("conflict", "A", 7, 8, 0)))
        receive(reader, "conflict", b'{"error":"payload_conflict"}', 409)
    durable(db, [A, B], folder / f"{fault}-retried.sqlite")
    with service(binary, db, "none") as (_, port), connect(port) as sock, sock.makefile("rb") as reader:
        sock.sendall(request(RETRY))
        receipt(reader, RETRY)
    durable(db, [A, B])


def disconnect(sock):
    sock.shutdown(socket.SHUT_WR)
    require(sock.recv(1) == b"", "unexpected reply on cancelled socket")


def cancel(binary, folder, fault):
    db = folder / ("cancel-" + fault + ".sqlite")
    with service(binary, db, fault, db.with_suffix(".slimerun"), slots=1) as (_, port):
        with connect(port) as sock:
            sock.sendall(request(A) + request(B)[:-3])
            paused(db)
            disconnect(sock)
        # Reuse the only connection slot before the writer returns. A stale
        # response belongs to the old generation even while a new job waits.
        with connect(port) as sock, sock.makefile("rb") as reader:
            sock.sendall(b"GET /health HTTP/1.1\r\nHost: localhost\r\n\r\n")
            receive(reader, "health", b'{"ok":true}')
            sock.sendall(request(C))
            Path(str(db) + ".resume").touch()
            receipt(reader, C)
    durable(db, [C])


def ambiguous(binary, folder, duplicate):
    db = folder / ("duplicate.sqlite" if duplicate else "missing.sqlite")
    with service(binary, db, "pause", db.with_suffix(".slimerun")) as (_, port):
        with connect(port) as sock, sock.makefile("rb") as reader:
            wire = request(B).replace(b"X-Request-Id: B\r\n", b"X-Request-Id: A\r\n" if duplicate else b"")
            sock.sendall(request(A) + wire)
            paused(db)
            Path(str(db) + ".resume").touch()
            receipt(reader, A)
            receipt(reader, B)
    durable(db, [A, B])


def gap(slime, archive, reason):
    raw = archive.read_bytes()
    size, digest = struct.unpack_from("<IQ", raw, 8)
    data = raw[20:20+size]
    require(raw[:8] == b"SLMRUN02" and checksum(data) == digest, "invalid header")
    header = json.loads(data, object_pairs_hook=unique)
    require(header["complete"] is False and header["incomplete_reason"] == reason, header)
    info = json.loads(subprocess.check_output([slime, "open", archive, "--json"], timeout=10))
    require(not info["complete"] and not info["reconciled"] and info["gap_count"], info)


def verify(slime, binary, folder):
    archive = folder / "pipeline.slimerun"
    verify_archive(archive)
    verify_shared(folder)
    durable(folder / "queued.sqlite", [A])
    durable(folder / "limit.sqlite", [A])
    require(json.loads((folder / "inputs.json").read_bytes(), object_pairs_hook=unique) ==
            identities(slime, binary), "different pipeline inputs")
    for name in ("pipeline", "duplicate", "missing", "pressure", "pause", "lost", "uncommitted"):
        durable(folder / f"{name}.sqlite", [A, B])
    for fault in ("pause", "uncommitted", "lost"):
        for step in ("paused", "stopped", "retried"):
            expected = [A, B] if step == "retried" else [A] if fault == "lost" else []
            durable(folder / f"{fault}-{step}.sqlite", expected)
    for name in ("duplicate", "missing"):
        gap(slime, folder / f"{name}.slimerun", "unsupported_http_overlap")
    for fault in ("pause", "uncommitted"):
        durable(folder / f"cancel-{fault}.sqlite", [C])
        gap(slime, folder / f"cancel-{fault}.slimerun", "incomplete_http_pipeline")
    report = check(slime, archive, CONTRACT, folder / "w5.slimecase", binary, 4)
    require("missing_input:transaction_ownership" in report["missing_evidence"], "ownership inferred")


def identities(slime, binary):
    return {k: sha256(v.read_bytes()).hexdigest() for k, v in
            (("compiler", slime), ("service", binary), ("contract", CONTRACT))}


def run(slime, binary, folder):
    folder.mkdir()
    (folder / "inputs.json").write_text(json.dumps(identities(slime, binary)) + "\n")
    archive = pipeline(binary, folder)
    retain(slime, archive, CONTRACT, folder)
    for duplicate in (False, True):
        ambiguous(binary, folder, duplicate)
    for fault in ("pause", "uncommitted", "lost"):
        recovery(binary, folder, fault)
    connection_limit(binary, folder)
    pressure(binary, folder)
    queued(binary, folder)
    for case in BATCH_CASES:
        shared_batch(binary, folder, case)
    for fault in ("pause", "uncommitted"):
        cancel(binary, folder, fault)
    verify(slime, binary, folder)
    print("W5 pipeline, ownership, cancellation and crash recovery verified")


if __name__ == "__main__":
    require(__debug__, "replay checks require Python assertions")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("slime", type=Path)
    parser.add_argument("binary", type=Path)
    parser.add_argument("out", type=Path)
    parser.add_argument("--verify", action="store_true")
    args = parser.parse_args()
    (verify if args.verify else run)(args.slime.resolve(), args.binary.resolve(), args.out.resolve())
