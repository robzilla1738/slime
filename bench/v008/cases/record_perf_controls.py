"""Calibrate the eight-cell comparison with two independent unrecorded arms."""
import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess
import sys

from record_perf import (
    LADDER, LOAD_CLIENT_SRC, OPENING_STOCK, PAIRS, SOURCES, WorkerFailure,
    _read_linux_tw, paired_summary, request_counts, trial,
    wait_timewait_drain as _wait_timewait_drain,
)
from record_perf_audit import require
from record_perf_verify import arm_metrics, canonical, decode, digest, read, same, save

RUNS = 20
SHARD_COUNT = 8
CONTROLS = ("null", "delay")
EPHEMERAL_ARTIFACTS = ("service.db", "service.db-wal", "service.db-shm", "observed.jsonl")
HEX_DIGEST = set("0123456789abcdef")


def cpu_identity():
    """Return a deterministic CPU descriptor used to reject cross-CPU shard mixing."""
    info = dict(logical_cpus=os.cpu_count() or 0)
    cpuinfo = Path("/proc/cpuinfo")
    if cpuinfo.is_file():
        wanted = {
            "vendor_id": "vendor_id",
            "cpu family": "cpu_family",
            "model": "model",
            "model name": "model_name",
            "stepping": "stepping",
        }
        for line in cpuinfo.read_text(errors="replace").splitlines():
            if not line.strip():
                if len(info) > 1:
                    break
                continue
            if ":" in line:
                key, value = (part.strip() for part in line.split(":", 1))
                if key in wanted and wanted[key] not in info:
                    info[wanted[key]] = value
    else:
        info["vendor_id"] = ""
        info["model_name"] = platform.processor() or platform.machine()
    return info


def runner_matches(directory):
    """Only an incompatible host may request another runner, before sampling."""
    matrix = read(directory / "inputs.json")["cpu"]
    pilots = read(directory / "controls-pilots" / "inputs.json")["cpu"]
    _check_cpu_match(matrix, pilots, "matrix vs pilots")
    host = cpu_identity()
    for cpu in (matrix, host):
        require(type(cpu.get("logical_cpus")) is int and cpu["logical_cpus"] > 0,
                "missing logical CPU count")
        for name in ("vendor_id", "cpu_family", "model", "model_name", "stepping"):
            require(isinstance(cpu.get(name), str) and cpu[name].strip(), f"missing CPU {name}")
        for name in ("cpu_family", "model", "stepping"):
            require(cpu[name].isascii() and cpu[name].isdecimal(), f"invalid CPU {name}")
    if canonical(host) != canonical(matrix):
        print(f"Runner CPU {host!r} differs from the campaign CPU {matrix!r}", file=sys.stderr)
        return False
    return True


def shard_rounds(shard, shards=SHARD_COUNT):
    """Assign whole (run, control) rounds across shards with balanced null/delay order."""
    if shards < 1 or not (0 <= shard < shards):
        raise ValueError(f"shard must be in 0..{shards - 1}, got {shard}")
    shift = max(1, shards // 2)
    rounds = []
    for run in range(1, RUNS + 1):
        for c_idx, control in enumerate(CONTROLS):
            assigned = ((run - 1) + c_idx * shift) % shards
            if assigned == shard:
                rounds.append((run, control))
    return rounds


def _check_cpu_match(actual, expected, label):
    require(isinstance(actual, dict) and isinstance(expected, dict), f"missing CPU identity for {label}")
    if canonical(actual) != canonical(expected):
        raise ValueError(f"CPU mismatch for {label}: got {actual!r}, expected {expected!r}")


def _check_config_match(actual, expected, label, *, check_cpu=True):
    if check_cpu:
        _check_cpu_match(actual.get("cpu"), expected.get("cpu"), label)
    for key in ("platform", "python", "binary_sha256", "runs", "pairs", "ladder",
                "loads", "loads_by_clients", "client", "load_client_sha256"):
        if key in expected or key in actual:
            same(actual.get(key), expected.get(key), f"{label} {key}")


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
                cpu=cpu_identity(),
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


def _arm_load(config, service, clients):
    return (config["loads_by_clients"][service][str(clients)]
            if "loads_by_clients" in config else config["loads"][service])


def _run_arm(root, name, service, clients, binaries, config, log, samples_seen, delay_ns=0):
    directory = root / name
    load = _arm_load(config, service, clients)
    plan = dict(service=service, **load)
    expected_receipts = (OPENING_STOCK if service == "shop" else 0) + load["warmup"] + load["measured"]
    same(digest(binaries[service]), config["binary_sha256"][service], "control binary")
    _wait_timewait_drain(service)
    try:
        trial(directory, service, binaries[service], False, client=config.get("client", "c"),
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
    return data, entry


def _verify_arm(root, name, service, clients, config, saved_entry, samples_seen, delay_ns=0):
    directory = root / name
    load = _arm_load(config, service, clients)
    plan = dict(service=service, **load)
    expected_receipts = (OPENING_STOCK if service == "shop" else 0) + load["warmup"] + load["measured"]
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


def _copy_arm_evidence(src_dir, dst_dir):
    dst_dir.mkdir(parents=True)
    for fname in ("metrics.json", "service.stderr"):
        src = src_dir / fname
        if src.is_file():
            shutil.copy2(src, dst_dir / fname)


def _run_round_cells(root, run, control, binaries, config, delays, log, samples_seen):
    cells = []
    for offset, clients in enumerate(LADDER):
        for service in SOURCES:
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
                    data, _ = _run_arm(root, f"{prefix}-p{pair+1}-{role}", service, clients,
                                       binaries, config, log, samples_seen,
                                       delay if role == "candidate" else 0)
                    # Reuse production statistics. Both binaries here are default.
                    row["record" if role == "candidate" else "default"] = data
                    actual.extend(data.get("delays_ns", []))
                rows.append(row)
            cell = dict(run=run, control=control, service=service, clients=clients,
                        delay_ns=delay, mean_actual_delay_ns=sum(actual)/len(actual) if actual else 0,
                        **verdict(rows))
            cells.append(cell)
            spd, tail = cell["throughput"], cell["p99"]
            print(prefix,
                  f"1.00={cell['p99_100']} 1.10={cell['p99_110']} "
                  f"rps=[{spd['low']:.4f},{spd['high']:.4f}] "
                  f"p99=[{tail['low']:.4f},{tail['high']:.4f}]",
                  file=sys.stderr, flush=True)
    return cells


def run_pilots(root, binaries, client="c"):
    """Run and record the eight pilot arms and derived per-cell delays."""
    config = inputs(binaries, client=client)
    root.mkdir()
    save(root / "inputs.json", config)
    samples_seen = set()
    delays = {}
    with (root / "arms.jsonl").open("x") as log:
        for service in SOURCES:
            for clients in LADDER:
                key = f"{service}-c{clients}"
                pilot, _ = _run_arm(root, f"pilot-{key}", service, clients,
                                    binaries, config, log, samples_seen)
                delays[key] = pilot_delay(pilot["samples_ns"])
    save(root / "delays_ns.json", delays)
    same(inputs(binaries, client=client), config, "inputs after pilots")
    return delays


def run_shard(root, binaries, pilots_dir, shard, shards=SHARD_COUNT, client="c", expected_inputs=None):
    """Run one shard of whole (run, control) rounds after preflight CPU verification."""
    rounds = shard_rounds(shard, shards)
    config = inputs(binaries, client=client)
    pilot_inputs = read(pilots_dir / "inputs.json")
    _check_config_match(config, pilot_inputs, f"shard {shard} vs pilots")
    if expected_inputs is not None:
        matrix_inputs = read(expected_inputs)
        _check_cpu_match(config["cpu"], matrix_inputs.get("cpu"), f"shard {shard} vs matrix")
        for key in ("platform", "python"):
            same(config[key], matrix_inputs[key], f"shard {shard} vs matrix {key}")
    delays = read(pilots_dir / "delays_ns.json")
    expected_keys = {f"{s}-c{c}" for s in SOURCES for c in LADDER}
    require(set(delays) == expected_keys, "incomplete pilot delays")
    root.mkdir()
    save(root / "inputs.json", config)
    save(root / "meta.json", dict(shard=shard, shards=shards, rounds=rounds))
    samples_seen = set()
    cells = []
    with (root / "arms.jsonl").open("x") as log:
        for run, control in rounds:
            cells.extend(_run_round_cells(root, run, control, binaries, config, delays, log, samples_seen))
    save(root / "cells.json", cells)
    same(inputs(binaries, client=client), config, f"inputs after shard {shard}")
    return cells


def merge_shards(root, binaries, pilots_dir, shard_dirs, client="c", expected_cpu=None):
    """Merge verified shard directories into a canonical offline-verifiable controls directory."""
    require(len(shard_dirs) >= 1, "no control shards provided")
    pilot_inputs = read(pilots_dir / "inputs.json")
    reference_cpu = expected_cpu if expected_cpu is not None else pilot_inputs.get("cpu")
    _check_cpu_match(pilot_inputs.get("cpu"), reference_cpu, "pilots")
    delays = read(pilots_dir / "delays_ns.json")

    shards_total = None
    seen_shards = {}
    entries_by_arm = {}
    arm_dirs = {}
    for sdir in shard_dirs:
        sinputs = read(sdir / "inputs.json")
        meta = read(sdir / "meta.json")
        _check_config_match(sinputs, pilot_inputs, f"shard {meta.get('shard')}")
        _check_cpu_match(sinputs.get("cpu"), reference_cpu, f"shard {meta.get('shard')}")
        if shards_total is None:
            shards_total = meta["shards"]
        require(meta["shards"] == shards_total, "inconsistent shard count")
        idx = meta["shard"]
        require(isinstance(idx, int) and idx not in seen_shards, f"duplicate or invalid shard {idx}")
        expected_rounds = [list(pair) for pair in shard_rounds(idx, shards_total)]
        require(meta["rounds"] == expected_rounds, f"unexpected rounds in shard {idx}")
        seen_shards[idx] = sdir
        for line in (sdir / "arms.jsonl").read_text().splitlines():
            entry = decode(line)
            name = entry["arm"]
            require(name not in entries_by_arm, f"duplicate arm {name}")
            entries_by_arm[name] = entry
            arm_dirs[name] = sdir / name

    require(set(seen_shards) == set(range(shards_total)),
            f"missing shards: got {sorted(seen_shards)}, expected 0..{shards_total - 1}")
    for line in (pilots_dir / "arms.jsonl").read_text().splitlines():
        entry = decode(line)
        name = entry["arm"]
        require(name not in entries_by_arm, f"duplicate arm {name}")
        entries_by_arm[name] = entry
        arm_dirs[name] = pilots_dir / name

    # Verify all binaries match the recorded hashes without requiring the merge host CPU to match.
    hashes = {s: digest(binaries[s]) for s in SOURCES}
    for s in SOURCES:
        require(b"SLIME_RECORD_OUT" not in binaries[s].read_bytes(), f"use a default {s} binary")
    same(hashes, pilot_inputs["binary_sha256"], "merge binary hashes")
    config = dict(pilot_inputs)

    root.mkdir()
    save(root / "inputs.json", config)
    save(root / "delays_ns.json", delays)

    samples_seen = set()
    cells = []
    with (root / "arms.jsonl").open("x") as log:
        for service in SOURCES:
            for clients in LADDER:
                key = f"{service}-c{clients}"
                name = f"pilot-{key}"
                entry = entries_by_arm.pop(name)
                _copy_arm_evidence(arm_dirs[name], root / name)
                pilot = _verify_arm(root, name, service, clients, config, entry, samples_seen)
                same(pilot_delay(pilot["samples_ns"]), delays[key], f"pilot delay {key}")
                print(json.dumps(entry), file=log, flush=True)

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
                    name = f"{prefix}-p{pair+1}-{role}"
                    entry = entries_by_arm.pop(name)
                    _copy_arm_evidence(arm_dirs[name], root / name)
                    data = _verify_arm(root, name, service, clients, config, entry, samples_seen,
                                       delay if role == "candidate" else 0)
                    print(json.dumps(entry), file=log, flush=True)
                    row["record" if role == "candidate" else "default"] = data
                    actual.extend(data.get("delays_ns", []))
                rows.append(row)
            cells.append(dict(run=run, control=control, service=service, clients=clients,
                              delay_ns=delay, mean_actual_delay_ns=sum(actual)/len(actual) if actual else 0,
                              **verdict(rows)))
    require(not entries_by_arm, f"unexpected extra control arms: {sorted(entries_by_arm)[:5]}")

    summary = dict(inputs=config, delays_ns=delays, log_sha256=digest(root / "arms.jsonl"),
                   verified_arms=len(samples_seen),
                   cells=cells, p99_100=score(cells, "p99_100"), p99_110=score(cells, "p99_110"))
    if cells and "paired_t_p99_110" in cells[0]:
        summary["paired_t_p99_110"] = score(cells, "paired_t_p99_110")
        summary["legacy_n5_p99_110"] = score(cells, "legacy_n5_p99_110")
    save(root / "controls.json", summary)
    return {k: v for k, v in summary.items() if k != "cells"}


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

    with (root / "arms.jsonl").open("x" if measure else "r") as log:
        for service in SOURCES:
            for clients in LADDER:
                key = f"{service}-c{clients}"
                name = f"pilot-{key}"
                if measure:
                    pilot, _ = _run_arm(root, name, service, clients, binaries, config, log, samples_seen)
                else:
                    pilot = _verify_arm(root, name, service, clients, config, decode(log.readline()), samples_seen)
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
                    name = f"{prefix}-p{pair+1}-{role}"
                    d = delay if role == "candidate" else 0
                    if measure:
                        data, _ = _run_arm(root, name, service, clients, binaries, config, log, samples_seen, d)
                    else:
                        data = _verify_arm(root, name, service, clients, config, decode(log.readline()), samples_seen, d)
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
    parser.add_argument("action", choices=["run", "verify", "pilots", "probe", "shard", "merge"])
    parser.add_argument("directory", type=Path)
    parser.add_argument("--client", choices=("c", "python"), default="c")
    parser.add_argument("--pilots", type=Path, help="pilot directory produced by the pilots action")
    parser.add_argument("--shard", type=int, help="0-based shard index")
    parser.add_argument("--shards", type=int, help="total shard count (default 8 for shard)")
    parser.add_argument("--shard-dir", action="append", dest="shard_dirs", type=Path,
                        help="shard output directory for merge (repeatable)")
    parser.add_argument("--expected-inputs", type=Path,
                        help="matrix inputs.json used to enforce matching CPU identity")
    for service in SOURCES:
        parser.add_argument(f"--{service}", type=Path, help="unrecorded native executable")
    args = parser.parse_args()
    if args.action == "probe":
        print("matched" if runner_matches(args.directory) else "different")
        return 0
    for service in SOURCES:
        if getattr(args, service) is None:
            parser.error(f"{args.action} requires --{service}")
    binaries = {s: getattr(args, s).resolve() for s in SOURCES}
    root = args.directory.resolve()
    if args.action == "pilots":
        delays = run_pilots(root, binaries, client=args.client)
        print(json.dumps(dict(delays_ns=delays), allow_nan=False))
        return 0
    if args.action == "shard":
        if args.shards is None:
            args.shards = SHARD_COUNT
        if args.pilots is None or args.shard is None:
            parser.error("shard requires --pilots and --shard")
        cells = run_shard(root, binaries, args.pilots.resolve(), args.shard, args.shards,
                          client=args.client,
                          expected_inputs=args.expected_inputs.resolve() if args.expected_inputs else None)
        print(json.dumps(dict(shard=args.shard, shards=args.shards, cells=len(cells)), allow_nan=False))
        return 0
    if args.action == "merge":
        if args.pilots is None or not args.shard_dirs:
            parser.error("merge requires --pilots and --shard-dir")
        if args.shards is not None and len(args.shard_dirs) != args.shards:
            parser.error(f"expected {args.shards} shard directories, received {len(args.shard_dirs)}")
        expected_cpu = read(args.expected_inputs.resolve()).get("cpu") if args.expected_inputs else None
        summary = merge_shards(root, binaries, args.pilots.resolve(),
                               [p.resolve() for p in args.shard_dirs],
                               client=args.client, expected_cpu=expected_cpu)
        print(json.dumps(summary, allow_nan=False))
        return 0 if summary["p99_110"]["passed"] else 1
    summary = calibrate(root, binaries, args.action == "run", client=args.client)
    print(json.dumps(summary, allow_nan=False))
    return 0 if summary["p99_110"]["passed"] else 1


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (ValueError, KeyError, TypeError, OSError, subprocess.SubprocessError) as exc:
        print(f"Invalid or incomplete controls: {exc}", file=sys.stderr)
        sys.exit(2)
