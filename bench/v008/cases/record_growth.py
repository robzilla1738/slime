"""Measure W5 growth and post-limit speed with one sequential HTTP client.

Every block starts three fresh services with identical sequential imports.
Only the order of the arms changes. The small budget must be exhausted in
the first window, so no transition request enters the post-limit measurement.
"""
import argparse
from collections import Counter
from contextlib import closing, contextmanager
from hashlib import sha256
from http.client import HTTPConnection
import json
import os
from pathlib import Path
import platform
import select
from statistics import median
import struct
import subprocess
from time import perf_counter_ns

from record_perf import check_w5, w5
from record_perf_audit import audit_http, checksum, frames, require, unique
from record_perf_effects import db_scopes, w5_batches

WINDOW = 100
BUDGETS = {"growth": 48 << 20, "full": 64 << 10}
TABLES = ("orders", "requests", "ledger")


def save(path, data):
    path.write_text(json.dumps(data, indent=2, allow_nan=False) + "\n")


@contextmanager
def server(binary, run, arm):
    db = run / "service.db"
    env = {k: v for k, v in os.environ.items() if not k.startswith("SLIME_")}
    env.update(SLIME_GRANT_NET="loopback", SLIME_GRANT_DB=str(db))
    if arm in BUDGETS:
        policy = run / "policy.toml"
        policy.write_text(f'[record]\nmode = "all"\n[limits]\nmax_bytes = {BUDGETS[arm]}\n')
        env.update(SLIME_RECORD_OUT=str(run / "capture.slimerun"), SLIME_RECORD_POLICY=str(policy))
    with (run / "service.stderr").open("xb") as log, subprocess.Popen(
        [binary, "--db", db, "--port", "0"], stdout=subprocess.PIPE, stderr=log, env=env
    ) as proc:
        try:
            require(select.select([proc.stdout], [], [], 10)[0], f"no W5 port for {run}")
            port = json.loads(proc.stdout.readline())["port"]
            require(type(port) is int and 0 < port < 65536, f"invalid W5 port for {run}")
            yield port
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                proc.kill()
                raise
        require(proc.returncode == 0, f"W5 shutdown failed for {run}")


def trial(binary, run, arm, orders):
    run.mkdir()
    log = run / "service.stderr"
    exchanges, samples, windows = [], [], []
    with server(binary, run, arm) as port, closing(HTTPConnection("127.0.0.1", port, timeout=10)) as client:
        client.connect()
        connections = 1
        for first in range(0, orders, WINDOW):
            start = perf_counter_ns()
            for i in range(first, first + WINDOW):
                # Honor a server-requested connection close. Let the client
                # reconnect on the next request, never retry an import.
                if client.sock is None:
                    connections += 1
                before = perf_counter_ns()
                exchanges.append(w5(client, i))
                samples.append(perf_counter_ns() - before)
            elapsed = perf_counter_ns() - start
            windows.append(dict(end_order=first+WINDOW, median_ns=median(samples[-WINDOW:]),
                                elapsed_ns=elapsed, rps=WINDOW*1e9/elapsed))
            if first == 0:
                require(log.read_text().count("recording incomplete") == int(arm == "full"),
                        f"unexpected first-window saturation in {run}")
    with (run / "observed.jsonl").open("x") as out:
        for body, status, reply in exchanges:
            print(json.dumps([body.decode(), status, reply.decode()]), file=out)
    save(run / "metrics.json", dict(windows=windows, samples_ns=samples))
    check_w5(run / "service.db", exchanges)
    return exchanges, dict(windows=windows, orders=len(exchanges), connections=connections,
                           post_window_rps=(orders-WINDOW)*1e9/sum(w["elapsed_ns"] for w in windows[1:]),
                           median_post_window_rps=median(w["rps"] for w in windows[1:]))


def full_prefix(raw, pos, exchanges):
    # frames() correctly rejects incomplete archives. Check the retained
    # contiguous prefix directly, allowing one unfinished final request.
    count = started = sent = 0
    pending = None
    while pos < len(raw):
        count += 1
        require(pos + 22 <= len(raw), "short frame header")
        size, seq, kind, digest = struct.unpack_from("<IQHQ", raw, pos)
        end = pos + 22 + size
        data = raw[pos+22:end]
        require(end <= len(raw) and checksum(raw[pos+4:pos+14] + data) == digest,
                f"damaged prefix frame {count}")
        event = json.loads(data, object_pairs_hook=unique)
        require(count == seq == event["seq"] and kind == event["kind"]
                and event["kind_name"] != "RecordGap", "invalid retained prefix")
        payload = event["payload"]
        if event["kind_name"] == "RequestStart":
            require(pending is None and started < WINDOW and event["request_id"]
                    and payload["method"] == "POST" and payload["path"] == "/import"
                    and payload["body"].encode() == exchanges[started][0], "unexpected retained request")
            pending = event["request_id"]
            started += 1
        elif event["kind_name"] == "ResponseSent":
            require(pending is not None and event["request_id"] == pending
                    and (payload["status"], payload["body"].encode()) == exchanges[sent][1:],
                    "unexpected retained response")
            pending = None
            sent += 1
        pos = end
    require(0 < sent < WINDOW, "expected a populated prefix ending within the first window")
    return dict(events=count, requests_started=started, exchanges=sent)


def growth_archive(raw, exchanges):
    events = list(frames(raw))
    http = audit_http(events, "/import", exchanges)
    scopes = db_scopes(events)
    n = len(exchanges)
    require(not scopes["ambiguous_events"] and scopes["serial_requests_with_outcomes"] == n,
            "ambiguous or missing W5 outcomes")
    modes = {name: Counter() for name in TABLES}
    for event in events:
        if event["kind_name"] not in ("TxPrestate", "TxCommitIntent"):
            continue
        for table in event["payload"]["tables"]:
            name = table["table"]
            require(table.get("delta_version") == 1 and name in modes, "expected W5 baseline/delta format")
            modes[name][table["snapshot"]] += 1
            if table["snapshot"] == "changes":
                expected = ["remove", "put"] if name == "ledger" else ["put"]
                require([row["op"] for row in table["delta"]] == expected, f"wrong {name} changes")
    require(all(counts == Counter(base=1, ref=n-1, changes=n) for counts in modes.values()),
            f"unexpected baseline or delta counts {modes}")
    # Verify reconstructed table contents before and after every transaction.
    batches = w5_batches(events, exchanges)
    require([b["req_ids"] for b in batches] == [[str(i+1)] for i in range(n)], "wrong W5 commit order")
    return dict(**http, events=len(events), snapshots=modes, committed_batches=len(batches))


def audit(run, arm, exchanges):
    warning = (run / "service.stderr").read_text()
    if arm != "full":
        require("recording incomplete" not in warning, f"unexpected recorder warning in {run}")
    archive = run / "capture.slimerun"
    if arm == "default":
        require(not archive.exists(), "unexpected recording in default arm")
        return None
    raw = archive.read_bytes()
    require(raw[:8] == b"SLMRUN02" and len(raw) >= 20, "bad recording magic")
    size, digest = struct.unpack_from("<IQ", raw, 8)
    pos = 20 + size
    require(pos <= len(raw) and checksum(raw[20:pos]) == digest, "bad recording header")
    header = json.loads(raw[20:pos], object_pairs_hook=unique)
    budget = BUDGETS[arm]
    require(0 < len(raw)-pos <= budget and header["policy"]["mode"] == "all"
            and header["fidelity"] == "exact" and header["excluded_requests"] == 0
            and not header["redacted_fields"], "unexpected capture budget or policy")
    if arm == "full":
        require(warning.count("recording incomplete") == 1
                and f"byte limit reached ({budget})" in warning and "max_bytes" in warning
                and "--record-policy" in warning, f"missing or repeated limit warning in {run}")
        require(header["complete"] is False and header["incomplete_reason"] == "byte_limit_exceeded"
                and header["dropped_events"] > 0 and header["dropped_bytes"] > 0,
                "missing saturation evidence")
        result = full_prefix(raw, pos, exchanges)
    else:
        result = growth_archive(raw, exchanges)
    return dict(**result, sha256=sha256(raw).hexdigest(), bytes=len(raw), frame_bytes=len(raw)-pos,
                warnings=warning.count("recording incomplete"),
                **{key: header[key] for key in ("complete", "incomplete_reason", "dropped_events", "dropped_bytes")})


def summarize(blocks, smoke):
    def ratios(arm):
        return [b[arm]["windows"][-1]["median_ns"] / b[arm]["windows"][0]["median_ns"] for b in blocks]

    growth = ratios("growth")
    speed = [b["full"]["post_window_rps"] / b["default"]["post_window_rps"] for b in blocks]
    window_speed = [b["full"]["median_post_window_rps"] / b["default"]["median_post_window_rps"]
                    for b in blocks]
    growth_ok, full_ok = median(growth) <= 1.10, median(speed) >= .90
    return dict(growth_latency_ratios=growth, median_growth_latency_ratio=median(growth),
                default_latency_ratios=ratios("default"), full_rps_ratios=speed,
                median_full_rps_ratio=median(speed), median_full_window_rps_ratio=median(window_speed),
                growth_passed=None if smoke else growth_ok,
                full_passed=None if smoke else full_ok, passed=None if smoke else growth_ok and full_ok)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("default", "record", "out"):
        parser.add_argument(f"--{name}", type=Path, required=True)
    parser.add_argument("--smoke", action="store_true", help="one 200-order block, no performance verdict")
    args = parser.parse_args()
    out = args.out.resolve()
    out.mkdir(parents=True)
    binaries = {"default": args.default.resolve(), "record": args.record.resolve()}
    hashes = {}
    for arm, path in binaries.items():
        data = path.read_bytes()
        require((b"SLIME_RECORD_OUT" in data) == (arm == "record"), f"wrong {arm} binary")
        hashes[arm] = sha256(data).hexdigest()
    pairs, orders = (1, 200) if args.smoke else (5, 2000)
    plan = dict(binary_sha256=hashes, pairs=pairs, orders=orders, window=WINDOW, budgets=BUDGETS,
                clients=1, smoke=args.smoke, platform=platform.platform(), python=platform.python_version())
    save(out / "plan.json", plan)
    blocks = []
    for pair in range(1, pairs+1):
        block = {}
        arms = ["default", "growth", "full"]
        if pair % 2 == 0:
            arms.reverse()
        reference = None
        for arm in arms:
            build = "default" if arm == "default" else "record"
            binary = binaries[build]
            require(sha256(binary.read_bytes()).hexdigest() == hashes[build], f"changed {build} binary")
            exchanges, block[arm] = trial(binary, out / f"p{pair}-{arm}", arm, orders)
            require(reference is None or reference == exchanges, f"different W5 responses for {arm}")
            reference = exchanges
        blocks.append(block)
        print(f"Completed W5 block {pair}/{pairs}: {', '.join(arms)}", flush=True)

    # Keep archive reconstruction and checksum work outside the timed blocks.
    for pair, block in enumerate(blocks, 1):
        for arm, result in block.items():
            run = out / f"p{pair}-{arm}"
            with (run / "observed.jsonl").open() as log:
                exchanges = [(b.encode(), s, r.encode()) for b, s, r in map(json.loads, log)]
            result["archive"] = audit(run, arm, exchanges)
    summary = summarize(blocks, args.smoke)
    save(out / "report.json", dict(**plan, blocks=blocks, summary=summary, passed=summary["passed"]))
    print(json.dumps(summary))
    if summary["passed"] is False:
        raise SystemExit("W5 growth or post-limit speed outside the 10% budget")


if __name__ == "__main__":
    main()
