#!/usr/bin/env python3
"""E02 order-service synchronization-log replay experiment runner.

The runner launches the instrumented native order service, drives one of the
fixed workloads, captures every externally visible output (HTTP bytes, final
SQLite rows, stdout/stderr and exit status) and compares recorded runs with
replays that enforce only the recorded channel/lock call order.

Commands:
  record   --scenario NAME --out DIR [--timeout-ms N] [--workers N]
  replay   --scenario NAME --reference-log PATH --replays N --out DIR [...]
  plain    --scenario NAME --out DIR [--count N] [...]   (no logging/replay)

All scenario request content is fixed in this file. No payload, HTTP, SQL or
clock value is read by the replay gate.
"""
import argparse
import hashlib
import json
import os
import random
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
DEFAULT_BINARY = HERE.parents[2] / "target/e02/instrumented/main"

EVENT_NAMES = {
    1: "chan_try_send_owned",
    2: "chan_recv_state",
    3: "chan_recv_wait",
    4: "chan_send_wait",
    5: "chan_close",
    6: "chan_try_send",
    7: "chan_try_recv",
    8: "lock_acquire",
    9: "lock_release",
    10: "lock_poll",
    20: "wake_task",
    21: "wake_chan",
}
GATE_EVENTS = set(range(1, 20))


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def canonical_json(obj) -> str:
    return json.dumps(obj, sort_keys=True, separators=(",", ":"))


def read_http_response(sock: socket.socket) -> bytes:
    buf = bytearray()
    while b"\r\n\r\n" not in buf:
        chunk = sock.recv(4096)
        if not chunk:
            raise ConnectionError(f"eof before headers ({bytes(buf)!r})")
        buf.extend(chunk)
    head, rest = bytes(buf).split(b"\r\n\r\n", 1)
    lines = head.split(b"\r\n")
    status = int(lines[0].split()[1])
    headers = {}
    for line in lines[1:]:
        if b":" in line:
            k, v = line.split(b":", 1)
            headers[k.strip().lower().decode("latin1")] = v.strip().decode("latin1")
    length = int(headers.get("content-length", "0"))
    body = bytearray(rest)
    while len(body) < length:
        chunk = sock.recv(min(65536, length - len(body)))
        if not chunk:
            raise ConnectionError(f"eof before body: got {len(body)} of {length}")
        body.extend(chunk)
    return head + b"\r\n\r\n" + bytes(body[:length])


class Client:
    def __init__(self, port: int, timeout: float = 4.0):
        self.port = port
        self.timeout = timeout
        self.sock = None

    def connect(self):
        self.close()
        self.sock = socket.create_connection(("127.0.0.1", self.port), timeout=self.timeout)
        self.sock.settimeout(self.timeout)
        self.sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        return self

    def close(self):
        if self.sock is not None:
            try:
                self.sock.close()
            except OSError:
                pass
            self.sock = None

    def send(self, method: str, path: str, body=None, close: bool = False):
        payload = b""
        headers = [f"{method} {path} HTTP/1.1", "Host: 127.0.0.1"]
        if body is not None:
            payload = body.encode() if isinstance(body, str) else body
            headers.append("Content-Type: application/json")
            headers.append(f"Content-Length: {len(payload)}")
        headers.append("Connection: close" if close else "Connection: keep-alive")
        request = ("\r\n".join(headers) + "\r\n\r\n").encode() + payload
        self.sock.sendall(request)

    def exchange(self, method: str, path: str, body=None, close: bool = False) -> str:
        try:
            if self.sock is None:
                self.connect()
            self.send(method, path, body, close=close)
            raw = read_http_response(self.sock)
            if close or raw.split(b"\r\n", 1)[0].split()[1].startswith(b"4") or raw.split(b"\r\n", 1)[0].split()[1].startswith(b"5"):
                self.close()
            return raw.decode("utf-8", "backslashreplace")
        except Exception as exc:  # noqa: BLE001
            self.close()
            return f"ERR:{type(exc).__name__}:{exc}"


def post_import(req_id: str, csv: str) -> str:
    return json.dumps({"req_id": req_id, "csv": csv}, separators=(",", ":"))


def scenario_serial(port: int, seed: int, timeout_ms: int) -> dict:
    c = Client(port)
    out = {}
    # Connect before sending so the listener's accept and first idle wait happen
    # before any request bytes arrive.
    c.connect()
    time.sleep(0.005)
    steps = [
        ("POST", "/import", post_import("A", "1,7\n2,11"), False),
        ("POST", "/import", post_import("B", "3,13"), False),
        ("GET", "/requests/A", None, False),
        ("GET", "/orders/1", None, False),
        ("POST", "/import", post_import("A", "1,7\n2,11"), False),
        ("POST", "/import", post_import("C", "3,99"), False),
        ("GET", "/health", None, False),
    ]
    for i, (m, path, body, close) in enumerate(steps):
        out[f"s{i}"] = c.exchange(m, path, body, close=close)
    c.close()
    for name, m, path, body in [
        ("bad", "POST", "/import", post_import("D", "bad")),
        ("missing", "GET", "/orders/999", None),
        ("badtype", "POST", "/import", "{}"),
    ]:
        c2 = Client(port)
        out[name] = c2.exchange(m, path, body, close=True)
        c2.close()
    return out


def scenario_concurrent(port: int, seed: int, timeout_ms: int, jitter: bool = False) -> dict:
    rng = random.Random(seed)
    plans = {
        "c0": [
            ("POST", "/import", post_import("X0", "900,1")),
            ("POST", "/import", post_import("Y0", "10,5")),
            ("GET", "/orders/900", None),
            ("POST", "/import", post_import("X0", "900,1")),
        ],
        "c1": [
            ("POST", "/import", post_import("X1", "900,2")),
            ("POST", "/import", post_import("Y1", "11,6")),
            ("GET", "/requests/X1", None),
            ("GET", "/orders/10", None),
        ],
        "c2": [
            ("POST", "/import", post_import("Y2", "12,7")),
            ("GET", "/health", None),
            ("POST", "/import", post_import("BAD", "nope")),
        ],
        "c3": [
            ("POST", "/import", post_import("Y3", "13,8")),
            ("POST", "/import", post_import("X0", "900,9")),
            ("GET", "/orders/12", None),
        ],
    }
    delays = {name: (rng.uniform(0.0, 0.004) if jitter else 0.0) for name in plans}
    barrier = threading.Barrier(len(plans) + 1)
    results = {}

    def worker(name, steps):
        c = Client(port)
        local = {}
        try:
            c.connect()
            barrier.wait(timeout=5)
            if delays[name] > 0:
                time.sleep(delays[name])
            for i, (m, path, body) in enumerate(steps):
                local[f"{name}:{i}"] = c.exchange(m, path, body)
                if local[f"{name}:{i}"].startswith("ERR:"):
                    break
        except Exception as exc:  # noqa: BLE001
            local[f"{name}:setup"] = f"ERR:{type(exc).__name__}:{exc}"
        finally:
            c.close()
            results.update(local)

    threads = [threading.Thread(target=worker, args=(n, s)) for n, s in plans.items()]
    for t in threads:
        t.start()
    try:
        barrier.wait(timeout=5)
    except threading.BrokenBarrierError:
        pass
    for t in threads:
        t.join(timeout=8)
    # deterministic key order
    return {k: results[k] for k in sorted(results)}


def scenario_conflict(port: int, seed: int, timeout_ms: int) -> dict:
    names = ["P0", "P1"]
    csvs = ["900,1", "900,2"]
    barrier = threading.Barrier(len(names) + 1)
    results = {}

    def worker(name, csv):
        c = Client(port)
        try:
            c.connect()
            barrier.wait(timeout=5)
            results[f"{name}:reply"] = c.exchange("POST", "/import", post_import(name, csv))
        except Exception as exc:  # noqa: BLE001
            results[f"{name}:reply"] = f"ERR:{type(exc).__name__}:{exc}"
        finally:
            c.close()

    threads = [threading.Thread(target=worker, args=(n, csv)) for n, csv in zip(names, csvs)]
    for t in threads:
        t.start()
    try:
        barrier.wait(timeout=5)
    except threading.BrokenBarrierError:
        pass
    for t in threads:
        t.join(timeout=8)
    probe = Client(port)
    results["order900"] = probe.exchange("GET", "/orders/900", None)
    probe.close()
    return {k: results[k] for k in sorted(results)}


def scenario_deadline_cancel(port: int, seed: int, timeout_ms: int) -> dict:
    out = {}
    # Slow partial body: header arrives, body never completes before deadline.
    c = Client(port, timeout=4.0)
    try:
        c.connect()
        head = (
            "POST /import HTTP/1.1\r\nHost: 127.0.0.1\r\n"
            "Content-Type: application/json\r\nContent-Length: 100\r\n"
            "Connection: keep-alive\r\n\r\n{"
        ).encode()
        c.sock.sendall(head)
        out["slow"] = read_http_response(c.sock).decode("utf-8", "backslashreplace")
    except Exception as exc:  # noqa: BLE001
        out["slow"] = f"ERR:{type(exc).__name__}:{exc}"
    finally:
        c.close()

    # Abandon a valid import immediately after sending it: whether the writer
    # commits before the listener marks the slot cancelled is an atomic race.
    for i in range(2):
        c2 = Client(port, timeout=4.0)
        try:
            c2.connect()
            c2.send("POST", "/import", post_import(f"Q{i}", f"{100 + i},3"))
            c2.sock.close()
            c2.sock = None
        except Exception as exc:  # noqa: BLE001
            out[f"abandon{i}"] = f"ERR:{type(exc).__name__}:{exc}"
        finally:
            c2.close()
    # Let the writer settle, then probe the resulting state.
    time.sleep(0.05)
    probe = Client(port)
    for name, path in [("q0", "/requests/Q0"), ("q1", "/requests/Q1"), ("order100", "/orders/100")]:
        out[name] = probe.exchange("GET", path, None)
    probe.close()
    return out


SCENARIOS = {
    "serial": scenario_serial,
    "concurrent": scenario_concurrent,
    "concurrent_jitter": scenario_concurrent,
    "conflict": scenario_conflict,
    "deadline_cancel": scenario_deadline_cancel,
}


def dump_db(db_path: Path) -> dict:
    if not db_path.exists():
        return {"missing": True}
    try:
        conn = sqlite3.connect(str(db_path))
        try:
            # Logical durable state: compare sorted application rows, not
            # physical SQLite rowid/insertion order.
            orders = conn.execute("SELECT id, cents FROM orders ORDER BY id").fetchall()
            requests = conn.execute(
                "SELECT req_id, payload_hash, outcome FROM requests ORDER BY req_id"
            ).fetchall()
            ledger = conn.execute("SELECT id, total FROM ledger ORDER BY id").fetchall()
            return {
                "orders": [[str(a), int(b)] for a, b in orders],
                "requests": [[str(a), str(b), str(c)] for a, b, c in requests],
                "ledger": [[int(a), int(b)] for a, b in ledger],
            }
        finally:
            conn.close()
    except Exception as exc:  # noqa: BLE001
        return {"error": f"{type(exc).__name__}: {exc}"}


class Server:
    def __init__(self, binary: Path, workdir: Path, extra_env: dict, timeout_ms: int, extra_args=()):
        self.workdir = workdir
        self.db_path = workdir / "orders.sqlite"
        env = os.environ.copy()
        env["SLIME_GRANT_NET"] = "loopback"
        env["SLIME_GRANT_DB"] = str(workdir) + "/"
        env["SLIME_GRANT_FS_ROOT"] = str(workdir)
        env.update(extra_env)
        cmd = [
            str(binary),
            "--db",
            str(self.db_path),
            "--port",
            "0",
            "--timeout-ms",
            str(timeout_ms),
            *extra_args,
        ]
        self.proc = subprocess.Popen(
            cmd,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            env=env,
            cwd=workdir,
        )
        self.stdout_lines = []
        self.stderr_chunks = []
        self.ready_event = threading.Event()
        self.port = None
        self.out_thread = threading.Thread(target=self._read_stdout, daemon=True)
        self.err_thread = threading.Thread(target=self._read_stderr, daemon=True)
        self.out_thread.start()
        self.err_thread.start()
        deadline = time.monotonic() + 5.0
        while time.monotonic() < deadline and not self.ready_event.is_set():
            if self.proc.poll() is not None:
                break
            time.sleep(0.002)
        if not self.ready_event.is_set() or self.port is None:
            if self.proc.poll() is None:
                self.proc.kill()
            try:
                self.proc.wait(timeout=1)
            except subprocess.TimeoutExpired:
                pass
            self.out_thread.join(timeout=1)
            self.err_thread.join(timeout=1)
            raise RuntimeError(
                f"server did not become ready: exit={self.proc.poll()} "
                f"stdout={self.stdout_lines!r} stderr={b''.join(self.stderr_chunks)!r}"
            )

    def _read_stdout(self):
        try:
            while True:
                line = self.proc.stdout.readline()
                if not line:
                    break
                self.stdout_lines.append(line.decode("utf-8", "replace"))
                if self.port is None:
                    try:
                        obj = json.loads(line.decode("utf-8", "replace"))
                        if "port" in obj:
                            self.port = int(obj["port"])
                            self.ready_event.set()
                    except Exception:  # noqa: BLE001
                        pass
        finally:
            if not self.ready_event.is_set():
                self.ready_event.set()

    def _read_stderr(self):
        while True:
            chunk = self.proc.stderr.read(4096)
            if not chunk:
                break
            self.stderr_chunks.append(chunk)

    def stop(self, sig=signal.SIGTERM, wait_s: float = 5.0):
        if self.proc.poll() is None:
            try:
                self.proc.send_signal(sig)
            except ProcessLookupError:
                pass
        try:
            self.proc.wait(timeout=wait_s)
        except subprocess.TimeoutExpired:
            self.proc.kill()
            self.proc.wait(timeout=wait_s)
        self.out_thread.join(timeout=2)
        self.err_thread.join(timeout=2)
        self.port = None
        return self.proc.returncode

    def stop_gracefully(self, wait_s: float = 3.0):
        if self.proc.poll() is not None:
            return self.stop(signal.SIGKILL, wait_s=wait_s)
        port = self.port
        # Let the listener return to its idle Net.wait, then interrupt the
        # blocking poll with SIGTERM and one short loopback connection.
        time.sleep(0.005)
        if self.proc.poll() is None:
            try:
                self.proc.send_signal(signal.SIGTERM)
            except ProcessLookupError:
                pass
        if port is not None:
            try:
                w = socket.create_connection(("127.0.0.1", port), timeout=0.2)
                w.sendall(b"GET /health HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
                w.close()
            except OSError:
                pass
        try:
            self.proc.wait(timeout=wait_s)
        except subprocess.TimeoutExpired:
            self.proc.kill()
            self.proc.wait(timeout=wait_s)
        self.out_thread.join(timeout=2)
        self.err_thread.join(timeout=2)
        self.port = None
        return self.proc.returncode


def normalize_stdout(lines) -> list:
    out = []
    for line in lines:
        try:
            obj = json.loads(line)
            if "port" in obj:
                obj["port"] = "PORT"
                out.append(json.dumps(obj, sort_keys=True, separators=(",", ":")))
                continue
        except Exception:  # noqa: BLE001
            pass
        out.append(line)
    return out


def run_once(
    binary: Path,
    scenario_name: str,
    timeout_ms: int,
    workers: int,
    seed: int,
    jitter: bool,
    env_extra: dict,
    gate_timeout_ms: int,
):
    binary = Path(binary).resolve()
    workdir = Path(tempfile.mkdtemp(prefix="e02_run_"))
    server = None
    try:
        env_extra = dict(env_extra)
        env_extra["SLIME_E02_WORKERS"] = str(workers)
        env_extra["SLIME_E02_GATE_TIMEOUT_MS"] = str(gate_timeout_ms)
        try:
            server = Server(binary, workdir, env_extra, timeout_ms)
        except Exception as exc:  # noqa: BLE001
            return {
                "launch_error": str(exc),
                "exit": {"code": None, "signal": None},
                "stdout": [],
                "stderr": "",
                "exchanges": {},
                "database": {},
            }
        fn = SCENARIOS[scenario_name]
        time.sleep(0.005)
        if scenario_name == "concurrent_jitter":
            exchanges = scenario_concurrent(server.port, seed, timeout_ms, jitter=True)
        else:
            exchanges = fn(server.port, seed, timeout_ms)
        if scenario_name in ("serial", "concurrent", "concurrent_jitter"):
            # Allow graceful drain of queued replies before asking the server to stop.
            pass
        rc = server.stop_gracefully()
        stderr = b"".join(server.stderr_chunks).decode("utf-8", "backslashreplace")
        stdout = normalize_stdout(server.stdout_lines)
        database = dump_db(workdir / "orders.sqlite")
        return {
            "exit": {"code": rc, "signal": None if rc >= 0 else -rc},
            "stdout": stdout,
            "stderr": stderr,
            "exchanges": exchanges,
            "database": database,
        }
    finally:
        if server is not None and server.proc.poll() is None:
            server.stop(signal.SIGKILL)
        shutil.rmtree(workdir, ignore_errors=True)


def first_diff(a, b, path=""):
    if type(a) is not type(b):
        return {"path": path, "reference": repr(a)[:240], "replay": repr(b)[:240]}
    if isinstance(a, dict):
        keys = sorted(set(a) | set(b))
        for k in keys:
            if k not in a or k not in b:
                return {
                    "path": f"{path}.{k}",
                    "reference": repr(a.get(k, "<missing>"))[:240],
                    "replay": repr(b.get(k, "<missing>"))[:240],
                }
            d = first_diff(a[k], b[k], f"{path}.{k}")
            if d:
                return d
        return None
    if isinstance(a, list):
        if len(a) != len(b):
            return {"path": f"{path}.len", "reference": len(a), "replay": len(b)}
        for i, (x, y) in enumerate(zip(a, b)):
            d = first_diff(x, y, f"{path}[{i}]")
            if d:
                return d
        return None
    if a != b:
        return {"path": path, "reference": repr(a)[:240], "replay": repr(b)[:240]}
    return None


def parse_gate_error(stderr: str) -> dict:
    for line in stderr.splitlines():
        if line.startswith("e02-replay-error "):
            parts = line.split()
            result = {"raw": line}
            for p in parts[1:]:
                if "=" in p:
                    k, v = p.split("=", 1)
                    result[k] = v
            reason = parts[1] if len(parts) > 1 else "error"
            result["reason"] = reason
            for key in ("expected(kind", "actual(kind"):
                pass
            return result
    return {}


def classify(reference: dict, replay: dict) -> tuple[str, dict]:
    stderr = replay.get("stderr", "")
    gate = parse_gate_error(stderr)
    diff = first_diff(reference, replay)
    if gate:
        return "gate_" + gate.get("reason", "error").replace("-", "_"), {
            "gate": gate,
            "first_diff": diff,
        }
    if diff is None:
        return "match", {}
    path = diff.get("path", "")
    category = "output_diff"
    explanation = ""
    if ".database.orders" in path or ".database.ledger" in path:
        category = "durable_state_diff"
        explanation = "final SQLite rows differ"
    elif ".exchanges." in path:
        category = "http_output_diff"
        explanation = "an HTTP response status/body differed"
    elif ".exit" in path:
        category = "exit_trap_diff"
        explanation = "process exit status or trap differed"
    elif ".stderr" in path:
        category = "stderr_diff"
        explanation = "stderr differed"
    elif ".stdout" in path:
        category = "stdout_diff"
        explanation = "stdout differed"
    return category, {"first_diff": diff, "explanation": explanation}


def read_gate_and_wake_lines(path: Path):
    gates, wakes = [], []
    with path.open() as fp:
        for line in fp:
            parts = line.split()
            if len(parts) != 5:
                continue
            seq, kind, task, resource, extra = (int(p) for p in parts)
            ev = EVENT_NAMES.get(kind, f"kind{kind}")
            if kind in GATE_EVENTS:
                gates.append((kind, task, resource, extra, seq))
            else:
                wakes.append((kind, task, resource, extra, seq))
    return gates, wakes


def cmd_record(args):
    out = Path(args.out).resolve()
    out.mkdir(parents=True, exist_ok=True)
    log_path = out / "reference.log"
    env = {"SLIME_E02_LOG": str(log_path)} if not args.no_log else {}
    result = run_once(
        Path(args.binary),
        args.scenario,
        args.timeout_ms,
        args.workers,
        args.seed,
        args.jitter,
        env,
        args.gate_timeout_ms,
    )
    (out / "reference.json").write_text(json.dumps(result, indent=2, sort_keys=True) + "\n")
    summary = {
        "scenario": args.scenario,
        "binary_sha256": sha256_bytes(Path(args.binary).read_bytes()),
        "result_sha256": sha256_bytes(canonical_json(result).encode()),
        "log_sha256": sha256_bytes(log_path.read_bytes()) if log_path.exists() else None,
        "gate_events": None,
        "wake_events": None,
    }
    if log_path.exists():
        gates, wakes = read_gate_and_wake_lines(log_path)
        summary["gate_events"] = len(gates)
        summary["wake_events"] = len(wakes)
        summary["gate_kind_counts"] = {}
        for g in gates:
            name = EVENT_NAMES.get(g[0], str(g[0]))
            summary["gate_kind_counts"][name] = summary["gate_kind_counts"].get(name, 0) + 1
    (out / "record-summary.json").write_text(json.dumps(summary, indent=2, sort_keys=True) + "\n")
    print(json.dumps(summary, indent=2, sort_keys=True))
    return 0


def cmd_replay(args):
    out = Path(args.out).resolve()
    out.mkdir(parents=True, exist_ok=True)
    ref_dir = Path(args.reference_log).resolve().parent
    reference = json.loads((ref_dir / "reference.json").read_text())
    ref_gates, ref_wakes = read_gate_and_wake_lines(Path(args.reference_log).resolve())
    raw_path = out / "replays.jsonl"
    counts = {}
    trace_match_count = 0
    trace_diff_count = 0
    examples = {}
    with raw_path.open("w") as raw:
        for i in range(args.replays):
            trace_path = out / "trace.tmp"
            if trace_path.exists():
                trace_path.unlink()
            seed = args.seed + i
            env = {"SLIME_E02_REPLAY": str(Path(args.reference_log).resolve())}
            if args.trace:
                env["SLIME_E02_TRACE"] = str(trace_path)
            result = run_once(
                Path(args.binary),
                args.scenario,
                args.timeout_ms,
                args.workers,
                seed,
                args.jitter,
                env,
                args.gate_timeout_ms,
            )
            category, detail = classify(reference, result)
            trace_match = None
            if trace_path.exists() and args.trace:
                try:
                    r_gates, r_wakes = read_gate_and_wake_lines(trace_path)
                    trace_match = (r_gates == ref_gates) and (r_wakes == ref_wakes)
                    if not trace_match:
                        detail = dict(detail)
                        detail["trace_match"] = False
                        if len(r_gates) != len(ref_gates):
                            detail["gate_count"] = [len(ref_gates), len(r_gates)]
                        else:
                            for j, (a, b) in enumerate(zip(ref_gates, r_gates)):
                                if a != b:
                                    detail["gate_first_diff"] = {"index": j, "ref": a, "replay": b}
                                    break
                            for j, (a, b) in enumerate(zip(ref_wakes, r_wakes)):
                                if a != b:
                                    detail["wake_first_diff"] = {"index": j, "ref": a, "replay": b}
                                    break
                    if trace_match:
                        trace_match_count += 1
                    else:
                        trace_diff_count += 1
                finally:
                    trace_path.unlink(missing_ok=True)
            if category == "match" and trace_match is False:
                category = "outputs_match_trace_diff"
            counts[category] = counts.get(category, 0) + 1
            if category not in examples:
                examples[category] = detail
            record = {
                "i": i,
                "seed": seed,
                "category": category,
                "result_sha256": sha256_bytes(canonical_json(result).encode()),
                "exit": result.get("exit"),
                "trace_match": trace_match,
                "detail": detail,
            }
            raw.write(json.dumps(record, sort_keys=True) + "\n")
            if args.replays >= 20 and (i + 1) % 100 == 0:
                print(f"progress {i + 1}/{args.replays} {counts}", file=sys.stderr, flush=True)
    summary = {
        "scenario": args.scenario,
        "replays": args.replays,
        "binary_sha256": sha256_bytes(Path(args.binary).read_bytes()),
        "reference_log_sha256": sha256_bytes(Path(args.reference_log).read_bytes()),
        "reference_result_sha256": sha256_bytes(canonical_json(reference).encode()),
        "matches": counts.get("match", 0),
        "mismatches": args.replays - counts.get("match", 0),
        "categories": dict(sorted(counts.items())),
        "trace_match_count": trace_match_count if args.trace else None,
        "trace_diff_count": trace_diff_count if args.trace else None,
        "reference_gate_events": len(ref_gates),
        "reference_wake_events": len(ref_wakes),
        "examples": examples,
        "raw_jsonl_sha256": sha256_bytes(raw_path.read_bytes()),
    }
    (out / "summary.json").write_text(json.dumps(summary, indent=2, sort_keys=True) + "\n")
    print(json.dumps(summary, indent=2, sort_keys=True))
    return 0


def cmd_plain(args):
    out = Path(args.out).resolve()
    out.mkdir(parents=True, exist_ok=True)
    results = []
    hashes = {}
    log_hashes = {}
    log_to_outputs = {}
    gate_sequences = {}
    wake_sequences = {}
    raw_path = out / "plain.jsonl"
    log_dir = Path(args.log_dir).resolve() if args.log_dir else None
    if log_dir:
        log_dir.mkdir(parents=True, exist_ok=True)
    samples_dir = out / "samples"
    samples_dir.mkdir(parents=True, exist_ok=True)
    with raw_path.open("w") as raw:
        for i in range(args.count):
            env_extra = {}
            log_path = None
            if log_dir:
                log_path = log_dir / f"run_{i:04d}.log"
                env_extra["SLIME_E02_LOG"] = str(log_path)
            result = run_once(
                Path(args.binary),
                args.scenario,
                args.timeout_ms,
                args.workers,
                args.seed + i,
                args.jitter,
                env_extra,
                args.gate_timeout_ms,
            )
            h = sha256_bytes(canonical_json(result).encode())
            if h not in hashes:
                (samples_dir / f"{h}.json").write_text(
                    json.dumps(result, indent=2, sort_keys=True) + "\n"
                )
            hashes[h] = hashes.get(h, 0) + 1
            log_hash = None
            gate_hash = None
            gate_count = None
            wake_count = None
            if log_path is not None and log_path.exists():
                data = log_path.read_bytes()
                log_hash = sha256_bytes(data)
                gates, wakes = read_gate_and_wake_lines(log_path)
                gate_seq = tuple((g[0], g[1], g[2]) for g in gates)
                wake_seq = tuple((w[0], w[1], w[2], w[3]) for w in wakes)
                gate_hash = sha256_bytes(repr(gate_seq).encode())
                wake_hash = sha256_bytes(repr(wake_seq).encode())
                gate_count = len(gates)
                wake_count = len(wakes)
                log_hashes[log_hash] = log_hashes.get(log_hash, 0) + 1
                log_to_outputs.setdefault(log_hash, set()).add(h)
                gate_sequences.setdefault(gate_hash, set()).add(h)
                wake_sequences.setdefault(wake_hash, set()).add(h)
                if not args.keep_logs:
                    log_path.unlink(missing_ok=True)
            results.append({
                "i": i,
                "result_sha256": h,
                "exit": result.get("exit"),
                "log_sha256": log_hash,
                "gate_sequence_sha256": gate_hash,
                "gate_events": gate_count,
                "wake_events": wake_count,
            })
            raw.write(json.dumps(results[-1], sort_keys=True) + "\n")
            if i == 0:
                (out / "sample.json").write_text(json.dumps(result, indent=2, sort_keys=True) + "\n")
            if args.count >= 50 and (i + 1) % 50 == 0:
                print(f"progress {i + 1}/{args.count}", file=sys.stderr, flush=True)
    summary = {
        "scenario": args.scenario,
        "runs": args.count,
        "distinct_output_hashes": len(hashes),
        "output_hash_counts": hashes,
        "distinct_log_hashes": len(log_hashes) if log_dir else None,
        "log_hash_counts": log_hashes if log_dir else None,
        "distinct_gate_sequence_hashes": len(gate_sequences) if log_dir else None,
        "distinct_wake_sequence_hashes": len(wake_sequences) if log_dir else None,
        "gate_sequence_to_distinct_outputs": {
            k: len(v) for k, v in sorted(gate_sequences.items())
        } if log_dir else None,
        "log_to_distinct_outputs": {
            k: len(v) for k, v in sorted(log_to_outputs.items())
        } if log_dir else None,
        "max_outputs_per_gate_sequence": max((len(v) for v in gate_sequences.values()), default=0) if log_dir else None,
        "max_outputs_per_full_log": max((len(v) for v in log_to_outputs.values()), default=0) if log_dir else None,
        "raw_jsonl_sha256": sha256_bytes(raw_path.read_bytes()),
    }
    (out / "plain-summary.json").write_text(json.dumps(summary, indent=2, sort_keys=True) + "\n")
    print(json.dumps(summary, indent=2, sort_keys=True))
    return 0


def main():
    parser = argparse.ArgumentParser()
    sub = parser.add_subparsers(dest="command", required=True)
    for name in ("record", "replay", "plain"):
        p = sub.add_parser(name)
        p.add_argument("--binary", default=str(DEFAULT_BINARY))
        p.add_argument("--scenario", default="serial", choices=sorted(SCENARIOS))
        p.add_argument("--timeout-ms", type=int, default=2000)
        p.add_argument("--workers", type=int, default=4)
        p.add_argument("--seed", type=int, default=1)
        p.add_argument("--jitter", action="store_true")
        p.add_argument("--gate-timeout-ms", type=int, default=1000)
        p.add_argument("--out", required=True)
        if name == "record":
            p.add_argument("--no-log", action="store_true")
        elif name == "replay":
            p.add_argument("--reference-log", required=True)
            p.add_argument("--replays", type=int, required=True)
            p.add_argument("--trace", action="store_true", default=True)
            p.add_argument("--no-trace", dest="trace", action="store_false")
        else:
            p.add_argument("--count", type=int, default=10)
            p.add_argument("--keep-one", action="store_true")
            p.add_argument("--log-dir", default=None)
            p.add_argument("--keep-logs", action="store_true")
    args = parser.parse_args()
    if args.command == "record":
        return cmd_record(args)
    if args.command == "replay":
        return cmd_replay(args)
    return cmd_plain(args)


if __name__ == "__main__":
    sys.exit(main())
