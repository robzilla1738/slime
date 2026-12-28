"""Paired native recording cost at identical client counts and request counts."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing, contextmanager
import gc
from hashlib import sha256
from http.client import HTTPConnection
import json
import math
import os
from pathlib import Path
import platform
import select
import socket
import sqlite3
import subprocess
import sys
import tempfile
import threading
from time import perf_counter_ns, sleep
from traceback import extract_tb

from record_perf_audit import audit_http, frames, require
from record_perf_effects import db_scopes, w5_batches
from record_perf_stats import paired_summary

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "v007/shop"))
from http_client import format_request, read_http_response, send_request
from model import LedgerModel, OPENING_STOCK, SKU, wire

LADDER = (1, 4, 16, 32)
PAIRS = 30
SPIN_TAIL_NS = 150_000
LOAD_CLIENT_SRC = Path(__file__).resolve().parent / "record_load_client.c"
SOURCES = {"w5": "apps/order_service/slime_native/src/main.slime",
           "shop": "apps/slime_shop/server/main.slime"}


def request_counts(service, smoke=False, clients=None):
    if smoke:
        return 32, 100
    # Run Shop at 2,000 for c=1/32 (~8.2 MiB < 16 MiB cap) and 1,000 for c=4/16
    # (~4.2 MiB < 16 MiB cap) to keep Linux TIME_WAIT churn bounded.
    if service == "shop":
        return (100, 2000) if clients in (1, 32) else (100, 1000)
    # Warm W5 with 128 imports (4 reqs/client at c=32); time 1,000 at c=1,
    # 1,500 at c=4 (~12 MiB < 16 MiB), and 2,000 at c=16/32 (batched commits).
    if clients in (16, 32):
        return 128, 2000
    if clients == 4:
        return 128, 1500
    return 128, 1000


def compile_load_client():
    cc = os.environ.get("CC", "cc")
    source = LOAD_CLIENT_SRC.read_bytes()
    digest = sha256(source + b"\0" + cc.encode()).hexdigest()[:16]
    binary = Path(tempfile.gettempdir()) / f"slime-record-load-client-{digest}"
    if binary.is_file():
        return binary
    tmp = binary.with_name(f"{binary.name}.{os.getpid()}.tmp")
    try:
        subprocess.run(
            [cc, "-std=c11", "-O2", "-pthread", "-Wall", "-Wextra", "-Werror",
             str(LOAD_CLIENT_SRC), "-o", str(tmp)],
            check=True,
        )
        os.replace(tmp, binary)
    finally:
        tmp.unlink(missing_ok=True)
    return binary


def precise_delay(delay_ns):
    target = perf_counter_ns() + delay_ns
    if delay_ns > SPIN_TAIL_NS + 50_000:
        sleep((delay_ns - SPIN_TAIL_NS) / 1e9)
    while perf_counter_ns() < target:
        pass
    return perf_counter_ns()


# Rotate server ports outside Linux (32768..60999) and macOS (49152..65535)
# ephemeral client pools so back-to-back arms avoid cross-arm TIME_WAIT collisions.
_SERVER_PORT_MIN = 10000
_SERVER_PORT_SPAN = 20000
_server_port_cursor = _SERVER_PORT_MIN + (os.getpid() * 997) % _SERVER_PORT_SPAN


def _read_linux_tw():
    max_path = Path("/proc/sys/net/ipv4/tcp_max_tw_buckets")
    sockstat_path = Path("/proc/net/sockstat")
    if not (max_path.is_file() and sockstat_path.is_file()):
        return None
    max_tw = int(max_path.read_text().strip())
    for line in sockstat_path.read_text().splitlines():
        if line.startswith("TCP:"):
            parts = line.split()
            if "tw" in parts:
                idx = parts.index("tw")
                if idx + 1 < len(parts):
                    return int(parts[idx + 1]), max_tw
    return None


def wait_timewait_drain(service, *, read_tw=_read_linux_tw, sleep=sleep,
                        monotonic=None, max_wait_s=70.0):
    if service != "shop":
        return
    if monotonic is None:
        from time import monotonic as _monotonic
        monotonic = _monotonic
    reading = read_tw()
    if reading is None:
        return
    tw, max_tw = reading
    if max_tw <= 0 or tw < 0.65 * max_tw:
        return
    start = monotonic()
    target = 0.50 * max_tw
    while tw >= target and monotonic() - start < max_wait_s:
        sleep(0.5)
        reading = read_tw()
        if reading is None:
            return
        tw, max_tw = reading
        target = 0.50 * max_tw
    print(f"tw_drain service={service} tw={tw}/{max_tw} waited_s={monotonic() - start:.1f}",
          file=sys.stderr, flush=True)


def _next_server_port():
    global _server_port_cursor
    for _ in range(_SERVER_PORT_SPAN):
        port = _server_port_cursor
        _server_port_cursor = _SERVER_PORT_MIN + ((_server_port_cursor - _SERVER_PORT_MIN + 1) % _SERVER_PORT_SPAN)
        with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as probe:
            probe.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            try:
                probe.bind(("127.0.0.1", port))
                return port
            except OSError:
                continue
    return 0


@contextmanager
def server(binary, db, recording):
    env = {k: v for k, v in os.environ.items() if not k.startswith("SLIME_")}
    env.update(SLIME_GRANT_NET="loopback", SLIME_GRANT_DB=str(db))
    if recording:
        env["SLIME_RECORD_OUT"] = str(recording)
    port = _next_server_port()
    with db.with_suffix(".stderr").open("xb") as log, subprocess.Popen(
        [binary, "--db", db, "--port", str(port)], stdout=subprocess.PIPE, stderr=log, env=env
    ) as proc:
        try:
            if not select.select([proc.stdout], [], [], 10)[0]:
                raise TimeoutError(f"no listening port for {db}")
            ready = json.loads(proc.stdout.readline())
            yield ready["port"] if isinstance(ready, dict) else ready
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                proc.kill()
                raise
        require(proc.returncode == 0, f"shutdown failed for {db}")


def timed_checkout(port, body, phases, index):
    # Mirror v007 shop/http_client.send_request. Keep setup and close separate
    # so thread scheduling there cannot be misreported as server response time.
    raw = format_request(body)
    start = perf_counter_ns()
    with socket.create_connection(("127.0.0.1", port), timeout=6.0) as sock:
        connected = perf_counter_ns()
        sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        sock.settimeout(6.0)
        ready = perf_counter_ns()
        sock.sendall(raw)
        sent = perf_counter_ns()
        status, _, payload = read_http_response(sock)
        received = perf_counter_ns()
    closed = perf_counter_ns()
    phases[index] = dict(connect=connected-start, setup=ready-connected,
                         send=sent-ready, read=received-sent, close=closed-received)
    return status, payload


def phase_summary(phases):
    summary = {}
    for name in phases[0]:
        values = sorted(item[name] for item in phases)
        summary[name] = dict(max_ns=values[-1], p99_ns=values[math.ceil(.99*len(values))-1],
                             over_10ms=sum(ns > 10_000_000 for ns in values))
    return summary


def shop(port, phases=None):
    ledger = LedgerModel()
    orders = [wire(dict(id=i+1, sku=SKU, qty=1)) for i in range(OPENING_STOCK)]
    expected = [ledger.post(json.loads(order)) for order in orders]

    def submit(connection, index):
        slot = index % OPENING_STOCK
        if phases is None:
            reply = send_request(port, orders[slot])
        else:
            arrival = index if connection is None else OPENING_STOCK + index
            reply = timed_checkout(port, orders[slot], phases, arrival)
        require(reply == expected[slot], f"bad Shop receipt {index}")
        return (orders[slot], *reply)

    seeds = []
    for index in range(OPENING_STOCK):
        try:
            seeds.append(submit(None, index))
        except Exception as exc:
            raise WorkerFailure(None, "seed", index, exc) from exc
    return submit, seeds, ledger.check


def w5(connection, index):
    key = str(index+1)
    body = wire(dict(req_id=key, csv=f"{key},1"))
    connection.request("POST", "/import", body, {"Content-Type": "application/json"})
    with connection.getresponse() as response:
        reply = response.read()
        require(response.status == 200, f"W5 status {response.status} for {key}")
        return body, response.status, reply


def check_w5(db, exchanges):
    # Concurrent commits can be reordered. Check each observed receipt against
    # the durable transaction and require each running total exactly once.
    expected = {}
    totals = set()
    for request, _, reply in exchanges:
        key = json.loads(request)["req_id"]
        total = json.loads(reply)["total_cents"]
        require(reply == wire(dict(req_id=key, decisions=[1], total_cents=str(int(total)))),
                f"bad W5 receipt {key}")
        totals.add(int(total))
        expected[key] = (sha256(f"{key},1\n".encode()).hexdigest(), reply.decode())
    n = len(exchanges)
    require(totals == set(range(1, n+1)) and set(expected) == {str(i+1) for i in range(n)},
            "duplicate or missing W5 import")
    with closing(sqlite3.connect(f"{db.as_uri()}?mode=ro", uri=True)) as reader:
        require(reader.execute("PRAGMA integrity_check").fetchall() == [("ok",)], "bad W5 database")
        require(reader.execute("PRAGMA journal_mode").fetchone() == ("wal",), "W5 WAL disabled")
        require(reader.execute("SELECT id,total FROM ledger").fetchall() == [(1, n)], "bad W5 ledger")
        require(sorted(reader.execute("SELECT id,cents FROM orders")) == sorted((k, 1) for k in expected),
                "bad W5 orders")
        rows = reader.execute("SELECT req_id,payload_hash,outcome FROM requests ORDER BY rowid").fetchall()
        require(sorted(rows) == sorted((k, *v) for k, v in expected.items()), "bad W5 receipts")
        require(all(json.loads(outcome)["total_cents"] == str(i)
                    for i, (_, _, outcome) in enumerate(rows, 1)), "W5 receipt order")


class WorkerFailure(ValueError):
    """Report zero-based slot and phase-local index without requests or replies."""

    def __init__(self, slot, phase, index, cause):
        operation = failed_operation(cause) if index is not None else "worker"
        errno = cause.errno if isinstance(cause, OSError) else None
        super().__init__(f"slot={slot} phase={phase} index={index} operation={operation} "
                         f"error={type(cause).__name__} errno={errno}")


def failed_operation(exc):
    # Classify only known client calls on failure. Leave the socket protocol
    # and timed path alone, and never print traceback lines or local values.
    for frame in extract_tb(exc.__traceback__, limit=12):
        if frame.name not in ("send_request", "timed_checkout", "w5", "submit"):
            continue
        for call, operation in (
            ("socket.create_connection(", "connect"), ("sock.set", "setup"),
            ("sock.sendall(", "send"), ("read_http_response(", "read"),
            ("connection.request(", "request"), ("connection.getresponse(", "read"),
            ("response.read(", "read"), ("require(response.status", "status"),
            ("require(reply == expected", "receipt"),
        ):
            if call in (frame.line or ""):
                return operation
    return "submit"


def drive(port, submit, clients, warmup, measured, delay_ns=0):
    # Reuse W5 HTTP connections across the barrier. Shop opens one socket per request.
    exchanges = [None] * (warmup + measured)
    elapsed = [0] * measured
    delays = [0] * measured if delay_ns else None
    stamps = []
    gate = threading.Barrier(clients, action=lambda: stamps.append(perf_counter_ns()), timeout=15)
    jobs = iter(range(measured))
    lock = threading.Lock()
    failure = []

    def worker(slot):
        index = None
        try:
            with closing(HTTPConnection("127.0.0.1", port, timeout=5)) as connection:
                for index in range(slot, warmup, clients):
                    exchanges[index] = submit(connection, index)
                if slot == 0:
                    gc.collect()
                gate.wait()
                while True:
                    with lock:
                        index = next(jobs, None)
                    if index is None:
                        break
                    start = perf_counter_ns()
                    exchanges[warmup+index] = submit(connection, warmup+index)
                    if delays is not None:
                        # Controls only. Hold this client slot before releasing
                        # its next request and keep scheduler overshoot visible.
                        before = perf_counter_ns()
                        end = precise_delay(delay_ns)
                        delays[index] = end - before
                    else:
                        end = perf_counter_ns()
                    elapsed[index] = end - start
                gate.wait()
        except BaseException as exc:
            # pool.map returns in slot order. A peer awakened by abort()
            # can otherwise hide the original failure behind BrokenBarrierError.
            with lock:
                if not failure:
                    failure.append((exc, slot, len(stamps), index))
            gate.abort()
            raise

    try:
        with ThreadPoolExecutor(max_workers=clients) as pool:
            list(pool.map(worker, range(clients)))
    except Exception:
        if not failure:
            raise
        cause, slot, stage, index = failure[0]
        if not isinstance(cause, Exception):
            raise cause
        phase = ("warmup", "measured", "close")[stage]
        if isinstance(cause, threading.BrokenBarrierError):
            phase, index = phase + "_barrier", None
        raise WorkerFailure(slot, phase, index, cause) from cause
    duration = stamps[1] - stamps[0]
    result = dict(elapsed_ns=duration, rps=1e9*measured/duration, samples_ns=elapsed,
                  p99_ns=sorted(elapsed)[math.ceil(.99*measured)-1])
    if delays is not None:
        result["delays_ns"] = delays
    return exchanges, result


def _log_socket_diagnostics():
    for cmd in (
        ["sysctl", "net.ipv4.tcp_max_tw_buckets", "net.ipv4.ip_local_port_range", "net.ipv4.tcp_tw_reuse"],
        ["ss", "-s"],
    ):
        try:
            proc = subprocess.run(cmd, capture_output=True, text=True, timeout=5)
            out = ((proc.stdout or "") + (proc.stderr or "")).strip()
            if out:
                print(f"[sockdiag] {' '.join(cmd)}:\n{out}", file=sys.stderr, flush=True)
        except (OSError, subprocess.TimeoutExpired) as exc:
            print(f"[sockdiag] {' '.join(cmd)}: unavailable ({exc})", file=sys.stderr, flush=True)


def drive_c(service, port, clients, warmup, measured, observed_path, metrics_path, delay_ns=0):
    binary = compile_load_client()
    proc = subprocess.run(
        [str(binary), "--service", service, "--port", str(port),
         "--clients", str(clients), "--warmup", str(warmup), "--measured", str(measured),
         "--delay-ns", str(delay_ns), "--observed", str(observed_path), "--metrics", str(metrics_path)],
        capture_output=True, text=True,
    )
    if proc.returncode != 0:
        lines = (proc.stderr or "").strip().splitlines()
        msg = lines[0] if lines else f"load client exited {proc.returncode}"
        if "operation=connect" in (proc.stderr or ""):
            _log_socket_diagnostics()
        raise WorkerFailure(None, "client", None, RuntimeError(msg)) if "slot=" not in msg else RuntimeError(msg)
    result = json.loads(metrics_path.read_text())
    result["rps"] = measured * 1e9 / result["elapsed_ns"]
    exchanges = []
    for line in observed_path.read_bytes().splitlines():
        body, status, reply = json.loads(line)
        exchanges.append((body.encode(), status, reply.encode()))
    return exchanges, result


def trial(directory, service, binary, record, diagnostic=False, client="c", **load):
    directory.mkdir()
    db = directory / "service.db"
    recording = directory / "capture.slimerun" if record else None
    use_c = client == "c" and not diagnostic
    phases = [None] * (OPENING_STOCK + load["warmup"] + load["measured"]) if diagnostic else None
    observed_path = directory / "observed.jsonl"
    metrics_tmp = directory / ".metrics.tmp.json"
    with server(binary, db, recording) as port:
        if use_c:
            try:
                exchanges, result = drive_c(
                    service, port, load["clients"], load["warmup"], load["measured"],
                    observed_path, metrics_tmp, load.get("delay_ns", 0),
                )
            except RuntimeError as exc:
                if "slot=" in str(exc):
                    raise ValueError(str(exc)) from exc
                raise WorkerFailure(None, "client", None, exc) from exc
            finally:
                metrics_tmp.unlink(missing_ok=True)
            seeds = OPENING_STOCK if service == "shop" else 0
            observed = exchanges[seeds:]
            if service == "shop":
                ledger = LedgerModel()
                for body, _, _ in exchanges[:seeds]:
                    ledger.post(json.loads(body))
                check = ledger.check
            else:
                check = None
        else:
            if service == "shop":
                submit, seeds_data, check = shop(port, phases)
            else:
                submit, seeds_data = w5, []
            observed, result = drive(port, submit, **load)
            exchanges = seeds_data + observed
        start = perf_counter_ns()
    result["shutdown_ns"] = perf_counter_ns() - start
    if diagnostic:
        (directory / "phases_ns.json").write_text(json.dumps(phases) + "\n")
        result["measured_phases"] = phase_summary(phases[-load["measured"]:])
    if not use_c:
        with observed_path.open("x") as log:
            for request, status, reply in exchanges:
                print(json.dumps([request.decode(), status, reply.decode()]), file=log)
    if service == "shop":
        check(db)
    else:
        check_w5(db, observed)
    if record:
        path = "/checkout" if service == "shop" else "/import"
        raw = recording.read_bytes()
        events = list(frames(raw))
        http = audit_http(events, path, exchanges)
        scopes = db_scopes(events)
        exact = not scopes["ambiguous_events"] and scopes["serial_requests_with_outcomes"] == len(exchanges)
        result["archive"] = dict(**http, bytes=len(raw), sha256=sha256(raw).hexdigest(),
                                 events=len(events), db_scopes=scopes,
                                 effect_attribution_verified=exact)
        if service == "w5":
            batches = w5_batches(events, exchanges)
            (directory / "batches.json").write_text(json.dumps(batches) + "\n")
            result["archive"]["committed_batches"] = len(batches)
    (directory / "metrics.json").write_text(json.dumps(result) + "\n")
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--service", required=True, choices=SOURCES)
    parser.add_argument("--default", type=Path, required=True)
    parser.add_argument("--record", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--pairs", type=int, default=PAIRS, help="paired runs per concurrency (default 30)")
    parser.add_argument("--client", choices=("c", "python"), default="c")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--smoke", action="store_true")
    mode.add_argument("--shop-phases", action="store_true",
                      help="diagnostic only, five Shop pairs at four clients with TCP phase timings")
    args = parser.parse_args()
    if args.shop_phases and args.service != "shop":
        parser.error("--shop-phases requires --service shop")
    if not args.smoke and args.pairs not in (5, 15, 30):
        parser.error("--pairs must be 5 (legacy), 15, or 30")
    diagnostic = args.shop_phases or args.smoke
    binaries = {"default": args.default.resolve(), "record": args.record.resolve()}
    hashes = {}
    for arm, path in binaries.items():
        contents = path.read_bytes()
        require((b"SLIME_RECORD_OUT" in contents) == (arm == "record"), f"wrong {arm} binary")
        hashes[arm] = sha256(contents).hexdigest()

    directory = args.out.resolve()
    directory.mkdir(parents=True)
    pairs = 1 if args.smoke else args.pairs
    ladder = [4] if diagnostic else list(LADDER)
    warmup, measured = request_counts(args.service, args.smoke)
    loads = {str(c): dict(zip(("warmup", "measured"), request_counts(args.service, args.smoke, c)))
             for c in ladder}
    client = "python" if args.shop_phases else args.client
    manifest = dict(service=args.service, binary_sha256=hashes, platform=platform.platform(),
                    python=platform.python_version(), pairs=pairs, ladder=ladder, warmup=warmup,
                    measured=measured, loads=loads, smoke=args.smoke, shop_phases=args.shop_phases, client=client)
    (directory / "plan.json").write_text(json.dumps(manifest, indent=2) + "\n")
    results = {}
    for offset, clients in enumerate(ladder):
        cell_load = loads[str(clients)]
        rows = []
        for pair in range(pairs):
            row = {}
            order = list(binaries)
            if (pair + offset) % 2:
                order.reverse()
            for arm in order:
                run = directory / f"c{clients}-p{pair+1}-{arm}"
                require(sha256(binaries[arm].read_bytes()).hexdigest() == hashes[arm],
                        f"changed binary {arm}")
                try:
                    wait_timewait_drain(args.service)
                    metrics = trial(run, args.service, binaries[arm], arm == "record",
                                    diagnostic=args.shop_phases, client=client,
                                    clients=clients, warmup=cell_load["warmup"], measured=cell_load["measured"])
                except (WorkerFailure, ValueError) as exc:
                    parser.exit(2, f"service={args.service} arm={run.name} {exc}\n")
                row[arm] = {k: v for k, v in metrics.items() if k != "samples_ns"}
            rows.append(row)
            print(json.dumps(dict(clients=clients, pair=pair+1, **row)), flush=True)
        results[clients] = dict(rows=rows, summary=None if diagnostic else paired_summary(rows))

    passed = all(r["summary"]["within_10_percent"] for r in results.values()) if not diagnostic else None
    report = dict(**manifest, results=results, passed=passed)
    (directory / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    if passed is False:
        raise SystemExit("Recording overhead or p99 not demonstrated within budget")


if __name__ == "__main__":
    main()
