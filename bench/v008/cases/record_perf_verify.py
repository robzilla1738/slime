"""Offline consistency check for full paired recording-cost runs, including failed gates."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import shutil
from tempfile import TemporaryDirectory

from record_perf import LedgerModel, OPENING_STOCK, SKU, check_w5, paired_summary, wire
from record_perf_audit import audit_http, frames, require, unique
from record_perf_effects import db_scopes, w5_batches


def decode(raw):
    return json.loads(raw, object_pairs_hook=unique)


def read(path):
    return decode(path.read_bytes())


def save(path, data):
    with path.open("x") as stream:
        json.dump(data, stream, indent=2, allow_nan=False)
        stream.write("\n")


def digest(path):
    return sha256(path.read_bytes()).hexdigest()


def canonical(value):
    return json.dumps(value, sort_keys=True, allow_nan=False).encode()


def same(actual, expected, label):
    require(canonical(actual) == canonical(expected), f"inconsistent {label}")


def timing(metrics, n, clients):
    samples = metrics["samples_ns"]
    elapsed = metrics["elapsed_ns"]
    require(isinstance(samples, list) and len(samples) == n and all(type(v) is int and v > 0
            for v in [*samples, elapsed, metrics["shutdown_ns"]]), "invalid timing samples")
    require(max(samples) <= elapsed and sum(samples) <= elapsed * clients, "impossible elapsed time")
    same(metrics["rps"], n * 1e9 / elapsed, "throughput")
    same(metrics["p99_ns"], sorted(samples)[(99*n+99)//100-1], "p99")


def check_receipts(db, service, exchanges):
    # Let SQLite create any shared-memory sidecars only in a disposable copy.
    with TemporaryDirectory() as scratch:
        copy = Path(scratch).resolve() / "service.db"
        shutil.copyfile(db, copy)
        wal = db.with_suffix(".db-wal")
        if wal.exists():
            shutil.copyfile(wal, copy.with_suffix(".db-wal"))
        if service == "shop":
            ledger = LedgerModel()
            for i, exchange in enumerate(exchanges):
                order = dict(id=i % OPENING_STOCK + 1, sku=SKU, qty=1)
                require(exchange == (wire(order), *ledger.post(order)), f"Shop receipt {i}")
            ledger.check(copy)
        else:
            for i, (body, status, _) in enumerate(exchanges, 1):
                require(body == wire(dict(req_id=str(i), csv=f"{i},1")) and status == 200,
                        f"W5 import {i}")
            check_w5(copy, exchanges)


def check_archive(directory, service, exchanges):
    raw = (directory / "capture.slimerun").read_bytes()
    events = list(frames(raw))
    http = audit_http(events, "/import" if service == "w5" else "/checkout", exchanges)
    scopes = db_scopes(events)
    exact = not scopes["ambiguous_events"] and scopes["serial_requests_with_outcomes"] == len(exchanges)
    info = dict(**http, bytes=len(raw), sha256=sha256(raw).hexdigest(), events=len(events),
                db_scopes=scopes, effect_attribution_verified=exact)
    if service == "w5":
        batches = w5_batches(events, exchanges)
        same(decode((directory / "batches.json").read_bytes()), batches, "W5 batches")
        info["committed_batches"] = len(batches)
    return info


def cell_load(plan, clients):
    if "loads" in plan:
        return plan["loads"][str(clients)]
    return dict(warmup=plan["warmup"], measured=plan["measured"])


def arm_metrics(directory, plan, clients, record, *, delay_ns=0, verify_receipts=True):
    metrics = read(directory / "metrics.json")
    load = cell_load(plan, clients)
    timing(metrics, load["measured"], clients)
    if verify_receipts:
        exchanges = []
        for line in (directory / "observed.jsonl").read_bytes().splitlines():
            body, status, reply = decode(line)
            require(type(status) is int, "invalid HTTP status")
            exchanges.append((body.encode(), status, reply.encode()))
        service = plan["service"]
        seeds = OPENING_STOCK if service == "shop" else 0
        require(len(exchanges) == seeds + load["warmup"] + load["measured"], "receipt count")
        check_receipts(directory / "service.db", service, exchanges)
    else:
        require(not record, "cannot skip receipts on recorded arm")
    expected = {k: metrics[k] for k in ("elapsed_ns", "rps", "p99_ns", "shutdown_ns")}
    if delay_ns:
        delays = metrics.pop("delays_ns")
        require(not record and isinstance(delays, list) and len(delays) == load["measured"] and
                all(type(d) is int and delay_ns <= d < s for d, s in zip(delays, metrics["samples_ns"])),
                "invalid injected delay")
    if record:
        expected["archive"] = check_archive(directory, service, exchanges)
    else:
        require(not (directory / "capture.slimerun").exists(), "unexpected default capture")
    metrics.pop("samples_ns")
    same(metrics, expected, str(directory))
    return expected


def verify(root, binaries, log):
    plan = read(root / "plan.json")
    service = plan["service"]
    require(service in {"w5", "shop"} and plan["smoke"] is False and plan.get("shop_phases", False) is False,
            "full W5 or Shop report required")
    ladder = [1, 4, 16, 32]
    w5_loads_15 = {str(c): dict(warmup=128, measured=2000 if c in (16, 32) else 1000) for c in ladder}
    shop_loads_15 = {str(c): dict(warmup=100, measured=1000) for c in ladder}
    w5_loads = {str(c): dict(warmup=128, measured=2000 if c in (16, 32) else (1500 if c == 4 else 1000)) for c in ladder}
    shop_loads = {str(c): dict(warmup=100, measured=2000 if c in (1, 32) else 1000) for c in ladder}
    pairs, warmup, measured = plan["pairs"], plan["warmup"], plan["measured"]
    legacy = (pairs, warmup, measured) in {
        (5, 32 if service == "w5" else 100, 1000),
        (15, 32 if service == "w5" else 100, 1000),
    } and "loads" not in plan
    prior_15 = (
        pairs == 15
        and warmup == (128 if service == "w5" else 100)
        and measured == 1000
        and "loads" in plan
        and canonical(plan["loads"]) == canonical(w5_loads_15 if service == "w5" else shop_loads_15)
    )
    current = (
        pairs == 30
        and warmup == (128 if service == "w5" else 100)
        and measured == 1000
        and "loads" in plan
        and canonical(plan["loads"]) == canonical(w5_loads if service == "w5" else shop_loads)
    )
    require(plan["ladder"] == ladder and (legacy or prior_15 or current), "paired protocol")
    hashes = {}
    for arm in ("default", "record"):
        raw = binaries[arm].read_bytes()
        require((b"SLIME_RECORD_OUT" in raw) == (arm == "record"), f"wrong {arm} binary")
        hashes[arm] = sha256(raw).hexdigest()
    same(plan["binary_sha256"], hashes, "binary hashes")
    results, entries, captures = {}, [], set()
    for offset, clients in enumerate(ladder):
        rows = []
        for pair in range(1, pairs + 1):
            row = {}
            for arm in (hashes if (offset + pair) % 2 else reversed(hashes)):
                directory = root / f"c{clients}-p{pair}-{arm}"
                require(directory.is_dir(), f"missing {directory}")
                row[arm] = arm_metrics(directory, plan, clients, arm == "record")
            digest = row["record"]["archive"]["sha256"]
            require(digest not in captures, f"reused recording at {directory}")
            captures.add(digest)
            entries.append(dict(clients=clients, pair=pair, **row))
            rows.append(row)
        results[str(clients)] = dict(rows=rows, summary=paired_summary(rows))
    passed = all(cell["summary"]["within_10_percent"] for cell in results.values())
    lines = [
        line for line in log.read_bytes().splitlines()
        if not line.startswith(b"tw_drain service=")
    ]
    if not passed and lines[-1:] == [b"Recording overhead or p99 not demonstrated within budget"]:
        lines.pop()
    original = [decode(line) for line in lines]
    same(original, entries, "original run log")
    same([list(row) for row in original], [list(row) for row in entries], "arm order")
    report = (root / "report.json").read_bytes()
    same(decode(report), dict(**plan, results=results, passed=passed), "report")
    out = dict(service=service, binary_sha256=hashes, report_sha256=sha256(report).hexdigest(),
               verified_arms=len(entries)*2, pairs=pairs, warmup=warmup, measured=measured,
               client=plan.get("client", "python"),
               within_budget=passed, p99_110=all(cell["summary"]["within_10_percent_p99_110"]
                                                for cell in results.values()))
    if "loads" in plan:
        out["loads"] = plan["loads"]
    return out


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--default", required=True, type=Path)
    parser.add_argument("--record", required=True, type=Path)
    parser.add_argument("--log", required=True, type=Path)
    args = parser.parse_args()
    print(json.dumps(verify(args.directory, {"default": args.default, "record": args.record}, args.log)))
