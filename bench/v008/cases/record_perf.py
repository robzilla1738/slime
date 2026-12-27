"""Paired native recording cost at identical client counts and request counts."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing, contextmanager
from hashlib import sha256
from http.client import HTTPConnection
import itertools
import json
import math
import os
from pathlib import Path
import platform
import select
import socket
import sqlite3
from statistics import median
import subprocess
import sys
import threading
from time import perf_counter_ns, sleep
from traceback import extract_tb

from record_perf_audit import audit_http, frames, require
from record_perf_effects import db_scopes, w5_batches

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "v007/shop"))
from http_client import format_request, read_http_response, send_request
from model import LedgerModel, OPENING_STOCK, SKU, wire

LADDER = (1, 4, 16, 32)
PAIRS = 5
SOURCES = {"w5": "apps/order_service/slime_native/src/main.slime",
           "shop": "apps/slime_shop/server/main.slime"}


def request_counts(service, smoke=False):
    if smoke:
        return 32, 100
    return (32 if service == "w5" else 100), 1000


@contextmanager
def server(binary, db, recording):
    env = {k: v for k, v in os.environ.items() if not k.startswith("SLIME_")}
    env.update(SLIME_GRANT_NET="loopback", SLIME_GRANT_DB=str(db))
    if recording:
        env["SLIME_RECORD_OUT"] = str(recording)
    with db.with_suffix(".stderr").open("xb") as log, subprocess.Popen(
        [binary, "--db", db, "--port", "0"], stdout=subprocess.PIPE, stderr=log, env=env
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
                        sleep(delay_ns / 1e9)
                        end = perf_counter_ns()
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


def trial(directory, service, binary, record, diagnostic=False, **load):
    directory.mkdir()
    db = directory / "service.db"
    recording = directory / "capture.slimerun" if record else None
    phases = [None] * (OPENING_STOCK + load["warmup"] + load["measured"]) if diagnostic else None
    with server(binary, db, recording) as port:
        if service == "shop":
            submit, seeds, check = shop(port, phases)
        else:
            submit, seeds = w5, []
        observed, result = drive(port, submit, **load)
        start = perf_counter_ns()
    result["shutdown_ns"] = perf_counter_ns() - start
    if diagnostic:
        (directory / "phases_ns.json").write_text(json.dumps(phases) + "\n")
        result["measured_phases"] = phase_summary(phases[-load["measured"]:])
    exchanges = seeds + observed
    with (directory / "observed.jsonl").open("x") as log:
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


def paired_summary(rows):
    def ratios(metric):
        values = [row["record"][metric] / row["default"][metric] for row in rows]
        # Enumerate all 5**5 paired bootstrap resamples, including ties.
        samples = sorted(median(draw) for draw in itertools.product(values, repeat=len(values)))
        return dict(median=median(values), low=samples[int(len(samples)*.025)],
                    high=samples[math.ceil(len(samples)*.975)-1])

    speed, tail = ratios("rps"), ratios("p99_ns")
    matched = tail["high"] <= 1
    return dict(record_over_default_rps=speed, record_over_default_p99=tail,
                within_10_percent=matched and speed["low"] >= .90,
                within_10_percent_p99_110=tail["high"] <= 1.10 and speed["low"] >= .90,
                within_3_percent=matched and speed["low"] >= .97)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--service", required=True, choices=SOURCES)
    parser.add_argument("--default", type=Path, required=True)
    parser.add_argument("--record", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--smoke", action="store_true")
    mode.add_argument("--shop-phases", action="store_true",
                      help="diagnostic only, five Shop pairs at four clients with TCP phase timings")
    args = parser.parse_args()
    if args.shop_phases and args.service != "shop":
        parser.error("--shop-phases requires --service shop")
    diagnostic = args.shop_phases or args.smoke
    binaries = {"default": args.default.resolve(), "record": args.record.resolve()}
    hashes = {}
    for arm, path in binaries.items():
        contents = path.read_bytes()
        require((b"SLIME_RECORD_OUT" in contents) == (arm == "record"), f"wrong {arm} binary")
        hashes[arm] = sha256(contents).hexdigest()

    directory = args.out.resolve()
    directory.mkdir(parents=True)
    pairs = 1 if args.smoke else PAIRS
    ladder = [4] if diagnostic else list(LADDER)
    warmup, measured = request_counts(args.service, args.smoke)
    manifest = dict(service=args.service, binary_sha256=hashes, platform=platform.platform(),
                    python=platform.python_version(), pairs=pairs, ladder=ladder, warmup=warmup,
                    measured=measured, smoke=args.smoke, shop_phases=args.shop_phases)
    (directory / "plan.json").write_text(json.dumps(manifest, indent=2) + "\n")
    results = {}
    for offset, clients in enumerate(ladder):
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
                    metrics = trial(run, args.service, binaries[arm], arm == "record",
                                    diagnostic=args.shop_phases, clients=clients, warmup=warmup, measured=measured)
                except WorkerFailure as exc:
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
