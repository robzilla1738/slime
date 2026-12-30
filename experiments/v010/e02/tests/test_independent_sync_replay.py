#!/usr/bin/env python3
"""Independent reviewer checks for the E02 multicore sync-order experiment.

Does not import experiments/v010/e02/run.py. Verifies:
1. The committed identical-log/different-output fixture is internally consistent
   (logs byte-identical, durable rows and HTTP bodies differ, lengths match).
2. A fresh 2-way conflict on order 777 (different from the author's order 900)
   reproduces identical full sync logs with two different durable outcomes.
3. A log whose first gate event is changed to an impossible lock event is refused
   with exit 87 and an e02-replay-error diagnostic.

Usage:
  python3 experiments/v010/e02/tests/test_independent_sync_replay.py \
      --binary target/e02/instrumented/main [--runs 40]
"""
import argparse
import hashlib
import json
import os
import shutil
import signal
import socket
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
E02 = HERE.parent
ROOT = HERE.parents[3]


def sha_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def canon(obj) -> bytes:
    return json.dumps(obj, sort_keys=True, separators=(",", ":")).encode()


def read_http(sock: socket.socket) -> bytes:
    buf = bytearray()
    while b"\r\n\r\n" not in buf:
        chunk = sock.recv(4096)
        if not chunk:
            raise ConnectionError("eof before headers")
        buf.extend(chunk)
    head, rest = bytes(buf).split(b"\r\n\r\n", 1)
    length = 0
    for line in head.split(b"\r\n")[1:]:
        if line.lower().startswith(b"content-length:"):
            length = int(line.split(b":", 1)[1].strip())
    body = bytearray(rest)
    while len(body) < length:
        chunk = sock.recv(65536)
        if not chunk:
            raise ConnectionError("eof before body")
        body.extend(chunk)
    return head + b"\r\n\r\n" + bytes(body[:length])


def check_fixture() -> dict:
    fixtures = E02 / "fixtures"
    log_a = (fixtures / "conflict_run_0000.log").read_bytes()
    log_b = (fixtures / "conflict_run_0002.log").read_bytes()
    assert log_a == log_b, "fixture logs are not byte-identical"
    res_a = json.loads((fixtures / "conflict_result_p0_wins.json").read_text())
    res_b = json.loads((fixtures / "conflict_result_p1_wins.json").read_text())
    hash_a, hash_b = sha_bytes(canon(res_a)), sha_bytes(canon(res_b))
    assert hash_a != hash_b, "fixture results must differ"
    for res in (res_a, res_b):
        for raw in res["exchanges"].values():
            head, body = raw.split("\r\n\r\n", 1)
            cl = next(
                int(line.split(":", 1)[1].strip())
                for line in head.split("\r\n")
                if line.lower().startswith("content-length:")
            )
            assert cl == len(body.encode()), "fixture HTTP Content-Length mismatch"
    assert res_a["database"]["orders"] == [["900", 1]], "P0 fixture order row"
    assert res_b["database"]["orders"] == [["900", 2]], "P1 fixture order row"
    assert res_a["database"]["ledger"] == [[1, 1]], "P0 fixture ledger"
    assert res_b["database"]["ledger"] == [[1, 2]], "P1 fixture ledger"
    return {
        "log_sha256": sha_bytes(log_a),
        "result_sha256": [hash_a, hash_b],
        "order900": [res_a["database"]["orders"], res_b["database"]["orders"]],
    }


def start_server(binary: Path, workdir: Path, env_extra: dict):
    env = os.environ.copy()
    env.update({
        "SLIME_GRANT_NET": "loopback",
        "SLIME_GRANT_DB": str(workdir) + "/",
        "SLIME_GRANT_FS_ROOT": str(workdir),
        "SLIME_E02_WORKERS": "4",
    })
    env.update(env_extra)
    proc = subprocess.Popen(
        [str(binary), "--db", str(workdir / "orders.sqlite"), "--port", "0", "--timeout-ms", "2000"],
        stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        env=env, cwd=workdir,
    )
    port = [None]
    lines = []

    def reader():
        for raw in iter(proc.stdout.readline, b""):
            lines.append(raw.decode("utf-8", "replace"))
            if port[0] is None:
                try:
                    obj = json.loads(lines[-1])
                    if "port" in obj:
                        port[0] = int(obj["port"])
                except Exception:
                    pass

    t = threading.Thread(target=reader, daemon=True)
    t.start()
    deadline = time.monotonic() + 5.0
    while time.monotonic() < deadline and port[0] is None and proc.poll() is None:
        time.sleep(0.002)
    return proc, port[0], lines, t


def send_conflict(port: int, requests):
    barrier = threading.Barrier(len(requests) + 1)
    out = {}

    def worker(key: str, req_id: str, csv: str):
        try:
            s = socket.create_connection(("127.0.0.1", port), timeout=4)
            s.settimeout(4)
            s.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
            barrier.wait(timeout=5)
            body = json.dumps({"req_id": req_id, "csv": csv}, separators=(",", ":")).encode()
            req = (
                f"POST /import HTTP/1.1\r\nHost: 127.0.0.1\r\n"
                f"Content-Type: application/json\r\nContent-Length: {len(body)}\r\n"
                f"Connection: keep-alive\r\n\r\n"
            ).encode() + body
            s.sendall(req)
            out[key] = read_http(s).decode("utf-8", "backslashreplace")
            s.close()
        except Exception as exc:
            out[key] = f"ERR:{type(exc).__name__}:{exc}"

    ts = [threading.Thread(target=worker, args=r) for r in requests]
    for t in ts:
        t.start()
    try:
        barrier.wait(timeout=5)
    except threading.BrokenBarrierError:
        pass
    for t in ts:
        t.join(timeout=8)
    return out


def probe(port: int, path: str) -> str:
    s = socket.create_connection(("127.0.0.1", port), timeout=4)
    s.settimeout(4)
    try:
        s.sendall(f"GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n".encode())
        return read_http(s).decode("utf-8", "backslashreplace")
    finally:
        s.close()


def dump_db(path: Path) -> dict:
    con = sqlite3.connect(str(path))
    try:
        return {
            "orders": [[str(a), int(b)] for a, b in con.execute("SELECT id, cents FROM orders ORDER BY id")],
            "requests": [[str(a), str(b), str(c)] for a, b, c in con.execute(
                "SELECT req_id, payload_hash, outcome FROM requests ORDER BY req_id"
            )],
            "ledger": [[int(a), int(b)] for a, b in con.execute("SELECT id, total FROM ledger ORDER BY id")],
        }
    finally:
        con.close()


def conflict_run(binary: Path):
    wd = Path(tempfile.mkdtemp(prefix="e02_indep_"))
    proc = None
    try:
        log_path = wd / "events.log"
        proc, port, lines, t = start_server(binary, wd, {"SLIME_E02_LOG": str(log_path)})
        assert port is not None, f"server did not start: {lines!r}"
        time.sleep(0.005)
        replies = send_conflict(port, [("A", "V0", "777,11"), ("B", "V1", "777,22")])
        replies["probe"] = probe(port, "/orders/777")
        time.sleep(0.005)
        proc.send_signal(signal.SIGTERM)
        try:
            w = socket.create_connection(("127.0.0.1", port), timeout=0.2)
            w.sendall(b"GET /health HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
            w.close()
        except OSError:
            pass
        try:
            rc = proc.wait(timeout=4)
        except subprocess.TimeoutExpired:
            proc.kill()
            rc = proc.wait(timeout=2)
        t.join(timeout=1)
        stderr = proc.stderr.read().decode("utf-8", "replace")
        result = {"exit": rc, "stderr": stderr, "replies": replies, "database": dump_db(wd / "orders.sqlite")}
        log = log_path.read_bytes()
        return log, sha_bytes(canon(result)), result
    finally:
        if proc is not None and proc.poll() is None:
            proc.kill()
            proc.wait(timeout=2)
        shutil.rmtree(wd, ignore_errors=True)


def gate_reject_check(binary: Path, good_log: bytes) -> dict:
    wd = Path(tempfile.mkdtemp(prefix="e02_gate_"))
    proc = None
    try:
        lines = good_log.decode().splitlines()
        gate_idx = next(i for i, l in enumerate(lines) if len(l.split()) == 5 and int(l.split()[1]) < 20)
        parts = lines[gate_idx].split()
        parts[1] = "8"  # lock_release: the order service uses no Slime locks
        parts[3] = "777"
        lines[gate_idx] = " ".join(parts)
        bad_log = wd / "bad.log"
        bad_log.write_text("\n".join(lines) + "\n")
        proc, port, out, t = start_server(binary, wd, {"SLIME_E02_REPLAY": str(bad_log)})
        if port is not None:
            try:
                send_conflict(port, [("A", "X0", "777,11")])
            except Exception:
                pass
        try:
            rc = proc.wait(timeout=4)
        except subprocess.TimeoutExpired:
            proc.kill()
            rc = proc.wait(timeout=2)
        stderr = proc.stderr.read().decode("utf-8", "replace")
        diag = next((l for l in stderr.splitlines() if l.startswith("e02-replay-error ")), "")
        assert rc == 87, f"expected exit 87 from corrupt log, got {rc}: {stderr!r}"
        assert "same-task-sync-mismatch" in diag, f"missing gate diagnostic: {stderr!r}"
        return {"exit": rc, "diagnostic": diag}
    finally:
        if proc is not None and proc.poll() is None:
            proc.kill()
            proc.wait(timeout=2)
        shutil.rmtree(wd, ignore_errors=True)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default=str(ROOT / "target/e02/instrumented/main"))
    parser.add_argument("--runs", type=int, default=40)
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    if not binary.is_file():
        raise SystemExit(f"instrumented binary not found: {binary}")
    fixture = check_fixture()
    by_log = {}
    states = set()
    sample_log = None
    for _ in range(args.runs):
        log, result_sha, result = conflict_run(binary)
        assert result["exit"] == 0 and result["stderr"] == "", f"bad run: {result['exit']} {result['stderr']!r}"
        db = result["database"]
        state = (tuple(map(tuple, db["orders"])), tuple(map(tuple, db["ledger"])))
        assert state in (
            ((("777", 11),), ((1, 11),)),
            ((("777", 22),), ((1, 22),)),
        ), f"unexpected durable state: {db}"
        states.add(state)
        by_log.setdefault(sha_bytes(log), set()).add(result_sha)
        sample_log = sample_log or log
    mixed = {k: sorted(v) for k, v in by_log.items() if len(v) > 1}
    assert len(states) == 2, f"expected both winners, saw {states}"
    assert mixed, f"no identical full log produced two outputs in {args.runs} runs"
    gate = gate_reject_check(binary, sample_log)
    summary = {
        "fixture": fixture,
        "runs": args.runs,
        "distinct_logs": len(by_log),
        "distinct_durable_states": sorted(map(str, states)),
        "identical_logs_with_two_outputs": len(mixed),
        "runs_in_mixed_log_groups": sum(len(v) for v in by_log.values() if len(v) > 1),
        "gate_reject_control": gate,
    }
    print(json.dumps(summary, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    sys.exit(main())
