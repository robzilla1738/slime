"""Replay overlapping Shop checkouts and a real pre-commit client half-close."""
import argparse
from contextlib import closing
from hashlib import sha256
from http.client import HTTPResponse
import json
from pathlib import Path
import select
import socket
import sqlite3
import struct
import subprocess
import sys
import tempfile
import time

from native_matrix import check, retain
from shop import APP, HERE, ROOT, demo


def build(slime, work):
    source = (APP / "server/main.slime").read_text()
    rollback = "        let _ = tx.rollback()\n        reply"
    for region in [rollback, demo.RETRY_ORIG, demo.COMMIT_ORIG]:
        assert source.count(region) == 1, "Review the Shop source mutations"
    sources = {
        "healthy": source,
        "charge_retry": source.replace(demo.RETRY_ORIG, demo.PATCH1_BODY).replace(
            demo.COMMIT_ORIG, demo.COMMIT_PATCH1),
        "charge_cancelled": source.replace(rollback, """        if reply.status == 499u32 {
            let _ = tx.commit()
        } else {
            let _ = tx.rollback()
        }
        reply"""),
    }
    binaries = {}
    for name, text in sources.items():
        project = work / name
        project.mkdir()
        src = project / "shop.slime"
        src.write_text(text)
        (project / "slime.toml").write_text('[package]\nname = "shop"\nedition = "0.4"\n')
        subprocess.run([slime, "build", src, "--backend", "native", "--dev",
                        "--record-runtime", "-o", project], stdout=subprocess.DEVNULL,
                       check=True, timeout=120)
        binaries[name] = project / "shop"
    return binaries


def snapshot(db):
    with closing(sqlite3.connect(db.as_uri() + "?mode=ro", uri=True)) as conn:
        conn.execute("BEGIN")
        assert conn.execute("PRAGMA journal_mode").fetchone() == ("wal",)
        assert conn.execute("PRAGMA integrity_check").fetchall() == [("ok",)]
        balances = conn.execute("SELECT stock,reserved,ledger FROM balance").fetchall()
        assert len(balances) == 1
        rows = conn.execute("SELECT id,sku,qty,response FROM receipts ORDER BY id").fetchall()
        return (*balances[0], [(key, sku, qty, receipt.decode()) for key, sku, qty, receipt in rows])


def recorded(data):
    assert data[:8] == b"SLMRUN02"
    offset = 20 + struct.unpack_from("<I", data, 8)[0]
    header = json.loads(data[20:offset])
    assert header["complete"] and not header["dropped_events"] and not header["dropped_bytes"]
    trace = []
    while offset < len(data):
        length, seq, kind, _ = struct.unpack_from("<IQHQ", data, offset)
        offset += 22
        event = json.loads(data[offset:offset + length])
        offset += length
        assert event["seq"] == seq and event["kind"] == kind
        name, rid, payload = event["kind_name"], event["request_id"], event["payload"]
        if name == "RequestStart":
            assert payload["method"] == "POST" and payload["path"] == "/orders"
            trace.append((name, rid, payload["body"]))
        elif name == "ResponseSent":
            trace.append((name, rid, (payload["status"], payload["body"])))
        elif name == "TxOutcome" and rid:
            trace.append((name, rid, payload["outcome"]))
    assert offset == len(data)
    assert trace[0] == ("TxOutcome", "native", "committed"), trace
    return trace[1:]


def wire(rid, body):
    raw = body.encode()
    return (f"POST /orders HTTP/1.1\r\nHost: localhost\r\nX-Request-Id: {rid}\r\n"
            f"Content-Type: application/json\r\nContent-Length: {len(raw)}\r\n"
            "Connection: close\r\n\r\n").encode() + raw


def response(sock):
    with HTTPResponse(sock) as reply:
        reply.begin()
        return reply.status, reply.read().decode()


def half_close(sock):
    # shutdown() queues a FIN. The server checks disconnect non-blockingly
    # immediately after release, so wait for the peer kernel to ACK the FIN.
    # Both OS structs begin with tcpi_state (u8), but their state enums differ.
    if sys.platform == "darwin":
        option, fin_wait_2 = socket.TCP_CONNECTION_INFO, 9
    elif sys.platform == "linux":
        option, fin_wait_2 = socket.TCP_INFO, 5
    else:
        raise RuntimeError("FIN acknowledgment observation needs Darwin or Linux TCP state")
    sock.shutdown(socket.SHUT_WR)
    deadline = time.monotonic() + 1
    while sock.getsockopt(socket.IPPROTO_TCP, option, 256)[0] != fin_wait_2:
        if time.monotonic() >= deadline:
            raise TimeoutError("peer did not acknowledge FIN at the commit barrier")
        time.sleep(0.001)


def exercise(binary, archive, requests, cancel, late=False):
    all_requests = requests
    selector = ["SLIME_STOP_REQUEST=A"] if late else []
    db = archive.with_suffix(".sqlite")
    spec = demo.ServerSpec(("env", "SLIME_GRANT_NET=loopback", "SLIME_GRANT_DB={db}", *selector,
                            str(binary), "--db", "{db}", "--port", "{port}",
                            "--stop", "{stop}", "--record-policy", str(APP / "record-native.toml"),
                            "--record-out", str(archive)))
    states = {}
    replies = {}
    with demo.launch_server(spec, db, stop="before_commit") as server:
        addr = ("127.0.0.1", server.port)
        if late:
            with socket.create_connection(addr, timeout=5) as prior:
                prior.sendall(wire(*requests[0]))
                replies["B"] = response(prior)
            requests = requests[1:]
        with socket.create_connection(addr, timeout=5) as first:
            first.sendall(wire(*requests[0]))
            assert server.wait_event() == "before_commit"
            states["staged"] = snapshot(db)
            with socket.create_connection(addr, timeout=5) as waiting:
                data = wire(*requests[1])
                # Keep the retry one byte short on cancellation. This lets a
                # separate reader inspect the first transaction before a retry
                # could repair its effects. In the other run send all bytes.
                waiting.sendall(data[:-1] if cancel else data)
                if cancel:
                    half_close(first)
                server.release()
                replies["A"] = response(first)
                if cancel:
                    states["A"] = snapshot(db)
                    waiting.sendall(data[-1:])
                    # A rolled-back order reaches the write barrier on retry.
                    # A wrongly committed one returns the old receipt directly.
                    ready, _, _ = select.select([server.proc.stdout, waiting], [], [], 5)
                    assert ready, "missing retry or commit barrier"
                    if server.proc.stdout in ready:
                        assert server.wait_event() == "before_commit"
                        assert snapshot(db) == states["A"]
                        server.release()
                    replies["A_retry"] = response(waiting)
                else:
                    assert server.wait_event() == "before_commit"
                    states["A"] = snapshot(db)
                    # The retry arrives on a third connection while B is
                    # inside its transaction. Neither client has a reply yet.
                    with socket.create_connection(addr, timeout=5) as retry:
                        retry.sendall(wire(*requests[2]))
                        server.release()
                        replies["B"] = response(waiting)
                        replies["A_retry"] = response(retry)
        states["final"] = snapshot(db)
        server.proc.terminate()
        assert server.proc.wait(timeout=5) == 0
    assert snapshot(db) == states["final"]
    trace = recorded(archive.read_bytes())
    assert [(rid, body) for name, rid, body in trace if name == "RequestStart"] == all_requests, trace
    assert [(rid, r) for name, rid, r in trace if name == "ResponseSent"] == list(replies.items())
    assert [(name, rid) for name, rid, _ in trace] == [
        (kind, rid) for rid, _ in all_requests for kind in ("RequestStart", "TxOutcome", "ResponseSent")]
    outcomes = {rid: value for kind, rid, value in trace if kind == "TxOutcome"}
    return dict(states=states, replies=replies, transactions=outcomes,
                archive_sha256=sha256(archive.read_bytes()).hexdigest())


def expected(cancel, faulty, late=False):
    model = demo.LedgerModel()
    if late:
        _, earlier = model.post(demo.ORDER_B)
    _, receipt_a = model.post(demo.ORDER_A)
    a = (201, receipt_a.decode())
    rows = [(1, 101, 3, a[1])]
    empty = (10, 0, 0, [])
    purchased = (7, 0, 4500, rows)
    if cancel:
        replies = dict(A=(499, '{"status":499}'), A_retry=a)
        states = dict(staged=empty, A=purchased if faulty else empty, final=purchased)
        tx = dict(A="committed", A_retry="rolled_back") if faulty else dict(
            A="rolled_back", A_retry="committed")
        if late:
            prior = [(2, 101, 2, earlier.decode())]
            staged = (8, 0, 3000, prior)
            final = (5, 0, 7500, rows + prior)
            states = dict(staged=staged, A=final if faulty else staged, final=final)
            replies["B"] = (201, earlier.decode())
            tx["B"] = "committed"
    else:
        _, receipt_b = model.post(demo.ORDER_B)
        replies = dict(A=a, B=(201, receipt_b.decode()), A_retry=a)
        final = (5, 0, 12000 if faulty else 7500, rows + [(2, 101, 2, receipt_b.decode())])
        states = dict(staged=empty, A=purchased, final=final)
        tx = dict(A="committed", B="committed", A_retry="committed" if faulty else "rolled_back")
    return dict(replies=replies, states=states, transactions=tx)


def digest(path):
    return sha256(path.read_bytes()).hexdigest()


def replay_inputs(case, contract, schedule):
    # Read the embedded capture. Compare the entire case, reviewed contract
    # and original recording separately before permitting any local sockets.
    data = case.read_bytes()
    assert data[:8] == b"SLMCASE1" and sha256(data).hexdigest() == schedule["case_sha256"]
    end = 44 + struct.unpack_from("<I", data, 8)[0]
    assert data[44:end] == contract.read_bytes()
    assert digest(contract) == schedule["contract_sha256"]
    assert sha256(data[end:]).hexdigest() == schedule["archive_sha256"]
    assert schedule["schema"] == 1 and schedule["stop"] == "before_commit"
    mode = schedule["queued"], schedule["half_close"], schedule["retry_tail_bytes"]
    assert mode in [("B", None, 0), ("A_retry", "A", 1)], mode
    cancel = schedule["half_close"] == "A"
    assert cancel == (contract.name in ("shop_cancel.contract", "shop_cancel_late.contract"))
    return [(rid, body) for kind, rid, body in recorded(data[end:]) if kind == "RequestStart"], cancel


def verify_schedule(slime, binaries, work, cancel, late=False):
    fault = "charge_cancelled" if cancel else "charge_retry"
    contract = HERE / ("shop_cancel.contract" if cancel else "shop.contract")
    if late:
        contract = HERE / "shop_cancel_late.contract"
    stem = fault + ("_late" if late else "")
    source = work / (stem + ".slimerun")
    orders = [("A", demo.ORDER_A), ("A_retry", demo.ORDER_A)]
    if late:
        orders.insert(0, ("B", demo.ORDER_B))
    elif not cancel:
        orders.insert(1, ("B", demo.ORDER_B))
    inputs = [(rid, json.dumps(order)) for rid, order in orders]
    captured = exercise(binaries[fault], source, inputs, cancel, late)
    case = retain(slime, source, contract, work)
    missing_eof = None
    if late:
        assert source.read_bytes().count(b"peer_write_eof") == 1
        wrong = work / "wrong_request.contract"
        wrong.write_text(contract.read_text().replace('A = "before_commit"', 'B = "before_commit"')
                         .replace("B = 201", "B = 499").replace("A = 499", "A = 201"))
        wrong_case = retain(slime, source, wrong, work)
        result = check(slime, source, wrong, wrong_case, binaries["healthy"], 4)
        assert "half_close_evidence" in result["missing_evidence"], result
    elif cancel:
        # An intact recording of the same first order without EOF cannot certify a cancellation.
        raw = source.read_bytes()
        assert raw.count(b"peer_write_eof") == 1
        without = work / "charge_retry.slimerun"
        assert b"peer_write_eof" not in without.read_bytes()
        result = subprocess.run([slime, "prove", without, "--expect", contract,
                                 "--candidate", binaries["healthy"], "--json"],
                                text=True, stdout=subprocess.PIPE, timeout=30)
        assert result.returncode == 4, result
        result = json.loads(result.stdout)
        assert "half_close_evidence" in result["missing_evidence"], result
    if cancel:
        missing_eof = {key: result[key] for key in
                       ("verdict", "error_code", "exit_code", "request_id", "missing_evidence")}
    # The exact queue and fragmentation schedule remains independently checked.
    schedule = dict(schema=1, archive_sha256=digest(source), contract_sha256=digest(contract),
                    case_sha256=digest(case), stop="before_commit", queued="A_retry" if cancel else "B",
                    half_close="A" if cancel else None, retry_tail_bytes=1 if cancel else 0)
    schedule_path = case.with_suffix(".schedule.json")
    schedule_path.write_text(json.dumps(schedule))
    recorded_inputs, half_close = replay_inputs(case, contract, json.loads(schedule_path.read_text()))
    assert recorded_inputs == inputs and half_close == cancel
    for corrupted in [dict(schedule, half_close="B"), dict(schedule, archive_sha256="0" * 64)]:
        try:
            replay_inputs(case, contract, corrupted)
        except AssertionError:
            continue
        raise AssertionError("invalid schedule was accepted")
    observations = {}
    serial = {}
    for candidate in (fault, "healthy"):
        binary = binaries[candidate]
        # Give each replay its own database and archive, apart from the original captures.
        trial = work / f"{stem}-{candidate}"
        trial.mkdir()
        replay = exercise(binary, trial / "replay.slimerun", recorded_inputs, half_close, late)
        oracle = expected(cancel, candidate == fault, late)
        for field, value in oracle.items():
            assert replay[field] == value, (candidate, field, replay[field], value)
            if candidate == fault:
                assert captured[field] == value, (field, captured[field], value)
        correct = expected(cancel, False, late)
        first_wrong = next((step for step, state in correct["states"].items()
                            if replay["states"][step] != state), None)
        if candidate == fault:
            assert first_wrong == ("A" if cancel else "final")
            replay["first_divergence"] = dict(request="A" if cancel else "A_retry",
                                              column="balance.1.ledger",
                                              expected=correct["states"][first_wrong][2],
                                              actual=replay["states"][first_wrong][2])
        else:
            assert first_wrong is None
        observations[candidate] = replay
        code = 1 if candidate == fault else 0
        report = check(slime, source, contract, case, binary, code)
        if code:
            # The cancelled commit precedes the ledger divergence checked above.
            if cancel:
                assert report["error_code"] == "E_CANCELLED_COMMIT", report
                assert report["first_wrong_effect"] == {"kind": "TxOutcome"}, report
                mismatch = ("A", "rolled_back", "committed")
            else:
                assert report["error_code"] == "E_DURABLE_MISMATCH", report
                mismatch = ("A_retry", 7500, 12000)
            assert (report["request_id"], report["expected"], report["actual"]) == mismatch, report
        assert report["candidate_sha256"] == digest(binary)
        serial[candidate] = {key: report[key] for key in (
            "verdict", "detail", "exit_code", "error_code", "first_wrong_effect", "candidate_sha256")}
        if code:
            serial[candidate].update({key: report[key] for key in ("request_id", "expected", "actual")})
    assert digest(source) == schedule["archive_sha256"]
    assert digest(contract) == schedule["contract_sha256"] and digest(case) == schedule["case_sha256"]
    return dict(schedule=schedule, capture=captured, scheduled_replay=observations,
                serial_cli=serial, serial_supports_schedule=False, cli_half_close=cancel, missing_eof=missing_eof)


def run(slime, work):
    compiler = digest(slime)
    binaries = build(slime, work)
    hashes = {name: digest(binary) for name, binary in binaries.items()}
    assert len(set(hashes.values())) == len(hashes)
    overlap = verify_schedule(slime, binaries, work, False)
    cancelled = verify_schedule(slime, binaries, work, True)
    late = verify_schedule(slime, binaries, work, True, late=True)
    assert digest(slime) == compiler
    return dict(compiler_sha256=compiler, binaries=hashes, overlap=overlap, cancelled=cancelled, late_cancelled=late)


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Run with Python assertions enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--slime", type=Path, default=ROOT / "target/release/slime")
    parser.add_argument("--out", type=Path, help="New JSON report path")
    args = parser.parse_args()
    if args.out and args.out.exists():
        parser.error("choose a new report path")
    with tempfile.TemporaryDirectory(prefix="shop-schedule-") as tmp:
        result = run(args.slime.resolve(), Path(tmp))
    if args.out:
        with args.out.open("x") as file:
            json.dump(result, file, indent=2)
    print("Verified scheduled Shop overlap and half-close against native recordings and SQLite")
    print("CLI and retained cases verified retry and cancellation, including missing EOF evidence.")
