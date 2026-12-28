"""Calibrate the eight-cell comparison with two independent unrecorded arms."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import platform
import subprocess
import sys
import time

from record_perf import (
    LADDER, LOAD_CLIENT_SRC, OPENING_STOCK, PAIRS, SOURCES, WorkerFailure, paired_summary, request_counts, trial,
)
from record_perf_audit import require
from record_perf_verify import arm_metrics, canonical, decode, digest, read, same, save

RUNS = 20
CONTROLS = ("null", "delay")
EPHEMERAL_ARTIFACTS = ("service.db", "service.db-wal", "service.db-shm", "observed.jsonl")
HEX_DIGEST = set("0123456789abcdef")


def _artifact_digests(directory):
    return {name: digest(directory / name) for name in EPHEMERAL_ARTIFACTS if (directory / name).is_file()}


def _valid_digests(digests):
    return (isinstance(digests, dict)
            and {"service.db", "observed.jsonl"} <= digests.keys() <= set(EPHEMERAL_ARTIFACTS)
            and all(isinstance(v, str) and len(v) == 64 and set(v) <= HEX_DIGEST for v in digests.values()))


def inputs(binaries, client="c"):
    hashes = {}
    for service in SOURCES:
        raw = binaries[service].read_bytes()
        require(b"SLIME_RECORD_OUT" not in raw, f"use a default {service} binary")
        hashes[service] = sha256(raw).hexdigest()
    meta = dict(platform=platform.platform(), python=platform.python_version(),
                binary_sha256=hashes, runs=RUNS, pairs=PAIRS, ladder=list(LADDER),
                loads={s: dict(zip(("warmup", "measured"), request_counts(s))) for s in SOURCES},
                loads_by_clients={
                    s: {str(c): dict(zip(("warmup", "measured"), request_counts(s, False, c))) for c in LADDER}
                    for s in SOURCES
                })
    if client == "c":
        meta["client"] = "c"
        meta["load_client_sha256"] = digest(LOAD_CLIENT_SRC)
    else:
        meta["client"] = "python"
    return meta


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


def _wait_timewait_drain(service, *, read_tw=_read_linux_tw, sleep=time.sleep,
                         monotonic=time.monotonic, max_wait_s=70.0):
    if service != "shop":
        return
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


def schedule():
    # Reverse the order between repetitions so neither control always goes first,
    # and interleave w5/shop at each client count to reduce back-to-back TIME_WAIT churn.
    for run in range(1, RUNS + 1):
        for control in CONTROLS if run % 2 else reversed(CONTROLS):
            for offset, clients in enumerate(LADDER):
                for service in SOURCES:
                    yield run, control, service, clients, offset


def pilot_delay(samples):
    # One fifth of the mean latency, rounded up to a whole nanosecond.
    n = 5 * len(samples)
    return (sum(samples) + n - 1) // n


def verdict(rows):
    summary = paired_summary(rows)
    speed = summary["record_over_default_rps"]
    tail = summary["record_over_default_p99"]
    result = dict(throughput=speed, p99=tail, p99_100=summary["within_10_percent"],
                  p99_110=summary["within_10_percent_p99_110"])
    if "method" in summary:
        result["method"] = summary["method"]
        result["paired_t_p99_110"] = summary["paired_t"]["within_10_percent_p99_110"]
        result["legacy_n5_p99_110"] = summary["legacy_n5"]["within_10_percent_p99_110"]
        result["paired_t"] = summary["paired_t"]
        result["hodges_lehmann"] = summary["hodges_lehmann"]
        result["legacy_n5"] = summary["legacy_n5"]
    return result


def score(cells, key):
    expected = {(run, control, service, clients)
                for run, control, service, clients, _ in schedule()}
    require(len(cells) == len(expected) and
            {(c["run"], c["control"], c["service"], c["clients"]) for c in cells} == expected,
            "incomplete calibration")
    counts = {}
    for control in CONTROLS:
        counts[control] = sum(all(c[key] for c in cells if c["run"] == run and c["control"] == control)
                              for run in range(1, RUNS + 1))
    return dict(null_passes=counts["null"], slowdown_failures=RUNS - counts["delay"],
                passed=counts["null"] >= 19 and counts["delay"] == 0)


def campaign(root, binaries, measure, client="c"):
    config = inputs(binaries, client=client)
    if measure:
        root.mkdir()
        save(root / "inputs.json", config)
    else:
        same(read(root / "inputs.json"), config, "control inputs")
    samples_seen = set()
    delays = {}
    cells = []

    def arm(name, service, clients, delay_ns=0):
        directory = root / name
        load = (config["loads_by_clients"][service][str(clients)]
                if "loads_by_clients" in config else config["loads"][service])
        plan = dict(service=service, **load)
        expected_receipts = (OPENING_STOCK if service == "shop" else 0) + load["warmup"] + load["measured"]
        if measure:
            same(digest(binaries[service]), config["binary_sha256"][service], "control binary")
            _wait_timewait_drain(service)
            try:
                trial(directory, service, binaries[service], False, client=client,
                      clients=clients, delay_ns=delay_ns, **load)
            except (WorkerFailure, ValueError) as exc:
                raise ValueError(f"arm={name} {exc}") from exc
            # Verify receipts, DB integrity and metrics before pruning bulky control artifacts.
            arm_metrics(directory, plan, clients, False, delay_ns=delay_ns, verify_receipts=True)
            data = read(directory / "metrics.json")
            digests = _artifact_digests(directory)
            require(_valid_digests(digests), f"missing control artifacts at {name}")
            sample_hash = sha256(canonical(data["samples_ns"])).hexdigest()
            require(sample_hash not in samples_seen, f"reused measurements at {name}")
            samples_seen.add(sample_hash)
            entry = dict(arm=name, delay_ns=delay_ns,
                         metrics_sha256=sha256(canonical(data)).hexdigest(),
                         verified_receipts=expected_receipts, artifacts=digests)
            print(json.dumps(entry), file=log, flush=True)
            for fname in EPHEMERAL_ARTIFACTS:
                (directory / fname).unlink(missing_ok=True)
            return data
        saved_entry = decode(log.readline())
        present = {fname for fname in EPHEMERAL_ARTIFACTS if (directory / fname).exists()}
        if present:
            require({"service.db", "observed.jsonl"} <= present, f"incomplete control artifacts for {name}")
            arm_metrics(directory, plan, clients, False, delay_ns=delay_ns, verify_receipts=True)
            data = read(directory / "metrics.json")
            entry = dict(arm=name, delay_ns=delay_ns, metrics_sha256=sha256(canonical(data)).hexdigest())
            if "artifacts" in saved_entry:
                entry["verified_receipts"] = expected_receipts
                entry["artifacts"] = _artifact_digests(directory)
        else:
            # Pruned passing control arm: keep all raw samples/delays and verify provenance digests.
            require("artifacts" in saved_entry and _valid_digests(saved_entry["artifacts"])
                    and saved_entry.get("verified_receipts") == expected_receipts,
                    f"missing control artifacts for {name}")
            arm_metrics(directory, plan, clients, False, delay_ns=delay_ns, verify_receipts=False)
            data = read(directory / "metrics.json")
            entry = dict(arm=name, delay_ns=delay_ns,
                         metrics_sha256=sha256(canonical(data)).hexdigest(),
                         verified_receipts=expected_receipts,
                         artifacts=saved_entry["artifacts"])
        sample_hash = sha256(canonical(data["samples_ns"])).hexdigest()
        require(sample_hash not in samples_seen, f"reused measurements at {name}")
        samples_seen.add(sample_hash)
        same(saved_entry, entry, f"control log for {name}")
        return data

    with (root / "arms.jsonl").open("x" if measure else "r") as log:
        for service in SOURCES:
            for clients in LADDER:
                key = f"{service}-c{clients}"
                pilot = arm(f"pilot-{key}", service, clients)
                delays[key] = pilot_delay(pilot["samples_ns"])
        if measure:
            save(root / "delays_ns.json", delays)
        else:
            same(read(root / "delays_ns.json"), delays, "pilot delays")

        for run, control, service, clients, offset in schedule():
            key = f"{service}-c{clients}"
            delay = delays[key] if control == "delay" else 0
            prefix = f"r{run:02}-{control}-{key}"
            rows = []
            actual = []
            for pair in range(PAIRS):
                row = {}
                order = ["default", "candidate"]
                if (pair + offset) % 2:
                    order.reverse()
                for role in order:
                    data = arm(f"{prefix}-p{pair+1}-{role}", service, clients,
                               delay if role == "candidate" else 0)
                    # Reuse production statistics. Both binaries here are default.
                    row["record" if role == "candidate" else "default"] = data
                    actual.extend(data.get("delays_ns", []))
                rows.append(row)
            cell = dict(run=run, control=control, service=service, clients=clients,
                        delay_ns=delay, mean_actual_delay_ns=sum(actual)/len(actual) if actual else 0,
                        **verdict(rows))
            cells.append(cell)
            if measure:
                spd, tail = cell["throughput"], cell["p99"]
                print(prefix,
                      f"1.00={cell['p99_100']} 1.10={cell['p99_110']} "
                      f"rps=[{spd['low']:.4f},{spd['high']:.4f}] "
                      f"p99=[{tail['low']:.4f},{tail['high']:.4f}]",
                      file=sys.stderr, flush=True)
        if not measure:
            require(not log.read(), "unexpected control arms")
    same(inputs(binaries, client=client), config, "inputs after controls")
    out = dict(inputs=config, delays_ns=delays, log_sha256=digest(root / "arms.jsonl"),
               verified_arms=len(samples_seen) if not measure else None,
               cells=cells, p99_100=score(cells, "p99_100"), p99_110=score(cells, "p99_110"))
    if cells and "paired_t_p99_110" in cells[0]:
        out["paired_t_p99_110"] = score(cells, "paired_t_p99_110")
        out["legacy_n5_p99_110"] = score(cells, "legacy_n5_p99_110")
    return out


def calibrate(root, binaries, measure, client="c"):
    if measure:
        campaign(root, binaries, True, client=client)
    summary = campaign(root, binaries, False, client=client)
    if measure:
        save(root / "controls.json", summary)
    else:
        same(read(root / "controls.json"), summary, "saved controls")
    return {k: v for k, v in summary.items() if k != "cells"}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=["run", "verify"])
    parser.add_argument("directory", type=Path)
    parser.add_argument("--client", choices=("c", "python"), default="c")
    for service in SOURCES:
        parser.add_argument(f"--{service}", required=True, type=Path, help="unrecorded native executable")
    args = parser.parse_args()
    binaries = {s: getattr(args, s).resolve() for s in SOURCES}
    root = args.directory.resolve()
    summary = calibrate(root, binaries, args.action == "run", client=args.client)
    print(json.dumps(summary, allow_nan=False))
    return 0 if summary["p99_110"]["passed"] else 1


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (ValueError, KeyError, TypeError, OSError, subprocess.SubprocessError) as exc:
        print(f"Invalid or incomplete controls: {exc}", file=sys.stderr)
        sys.exit(2)
