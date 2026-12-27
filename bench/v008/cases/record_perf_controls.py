"""Calibrate the eight-cell comparison with two independent unrecorded arms."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import platform
import subprocess
import sys

from record_perf import LADDER, PAIRS, SOURCES, WorkerFailure, paired_summary, request_counts, trial
from record_perf_audit import require
from record_perf_verify import arm_metrics, canonical, decode, digest, read, same, save

RUNS = 20
CONTROLS = ("null", "delay")


def inputs(binaries):
    hashes = {}
    for service in SOURCES:
        raw = binaries[service].read_bytes()
        require(b"SLIME_RECORD_OUT" not in raw, f"use a default {service} binary")
        hashes[service] = sha256(raw).hexdigest()
    return dict(platform=platform.platform(), python=platform.python_version(),
                binary_sha256=hashes, runs=RUNS, pairs=PAIRS, ladder=list(LADDER),
                loads={s: dict(zip(("warmup", "measured"), request_counts(s))) for s in SOURCES})


def schedule():
    # Reverse the order between repetitions so neither control always goes first.
    for run in range(1, RUNS + 1):
        for control in CONTROLS if run % 2 else reversed(CONTROLS):
            for service in SOURCES:
                for offset, clients in enumerate(LADDER):
                    yield run, control, service, clients, offset


def pilot_delay(samples):
    # One fifth of the mean latency, rounded up to a whole nanosecond.
    n = 5 * len(samples)
    return (sum(samples) + n - 1) // n


def verdict(rows):
    summary = paired_summary(rows)
    speed = summary["record_over_default_rps"]
    tail = summary["record_over_default_p99"]
    return dict(throughput=speed, p99=tail, p99_100=summary["within_10_percent"],
                p99_110=summary["within_10_percent_p99_110"])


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


def campaign(root, binaries, measure):
    config = inputs(binaries)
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
        load = config["loads"][service]
        if measure:
            same(digest(binaries[service]), config["binary_sha256"][service], "control binary")
            try:
                data = trial(directory, service, binaries[service], False, clients=clients,
                             delay_ns=delay_ns, **load)
            except WorkerFailure as exc:
                raise ValueError(f"arm={name} {exc}") from exc
        else:
            arm_metrics(directory, dict(service=service, **load), clients, False, delay_ns=delay_ns)
            data = read(directory / "metrics.json")
        sample_hash = sha256(canonical(data["samples_ns"])).hexdigest()
        require(sample_hash not in samples_seen, f"reused measurements at {name}")
        samples_seen.add(sample_hash)
        entry = dict(arm=name, delay_ns=delay_ns, metrics_sha256=sha256(canonical(data)).hexdigest())
        if measure:
            print(json.dumps(entry), file=log, flush=True)
        else:
            same(decode(log.readline()), entry, f"control log for {name}")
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
                print(prefix, f"1.00={cell['p99_100']} 1.10={cell['p99_110']}", file=sys.stderr, flush=True)
        if not measure:
            require(not log.read(), "unexpected control arms")
    same(inputs(binaries), config, "inputs after controls")
    return dict(inputs=config, delays_ns=delays, log_sha256=digest(root / "arms.jsonl"),
                verified_arms=len(samples_seen) if not measure else None,
                cells=cells, p99_100=score(cells, "p99_100"), p99_110=score(cells, "p99_110"))


def calibrate(root, binaries, measure):
    if measure:
        campaign(root, binaries, True)
    summary = campaign(root, binaries, False)
    if measure:
        save(root / "controls.json", summary)
    else:
        same(read(root / "controls.json"), summary, "saved controls")
    return {k: v for k, v in summary.items() if k != "cells"}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=["run", "verify"])
    parser.add_argument("directory", type=Path)
    for service in SOURCES:
        parser.add_argument(f"--{service}", required=True, type=Path, help="unrecorded native executable")
    args = parser.parse_args()
    binaries = {s: getattr(args, s).resolve() for s in SOURCES}
    root = args.directory.resolve()
    summary = calibrate(root, binaries, args.action == "run")
    print(json.dumps(summary, allow_nan=False))
    return 0 if summary["p99_110"]["passed"] else 1


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (ValueError, KeyError, TypeError, OSError, subprocess.SubprocessError) as exc:
        print(f"Invalid or incomplete controls: {exc}", file=sys.stderr)
        sys.exit(2)
