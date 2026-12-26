"""Run Blood's three bjq commands and check every result against the published digests."""
import argparse
import datetime
from hashlib import sha256
import json
import os
from pathlib import Path
import platform
from shutil import which
from statistics import median
import subprocess
import sys
import time

import corpus


# anomalyco/blood-benchmarks results/v0.0.17/cli-suite.json, tools[bjq].workloads.
CASES = {
    "json_array_select": (
        ["-r", ".[] | select(.status >= 500) | .id", "array15m.json"],
        "745647943717b4cb9ef3e64cd2505667fc128c9a070896a1d51ca63c21d8b625",
    ),
    "ndjson_levels": (
        ["-r", ".level", "events.ndjson"],
        "ac26a0e072f369fb7d5db587cb3d8f2759e0bc2ffdbf24c713fb878d1dad89d9",
    ),
    "ndjson_select": (
        ["-c", "select(.status >= 400) | {id, level, ms}", "events.ndjson"],
        "065c239b693b666f7c34ad35c947889813f28334f881bfcdbb03430428483992",
    ),
}


def balanced_orders(names):
    # Williams design balances both position and the preceding tool within rounds.
    n = len(names)
    offsets = [i // 2 if i % 2 == 0 else -(i + 1) // 2 for i in range(n)]
    orders = [[names[(i + j) % n] for j in offsets] for i in range(n)]
    if n % 2:
        orders += [row[::-1] for row in orders]
    return orders


def cpu_ticks(core):
    if core is None:
        return None
    for line in Path("/proc/stat").read_text().splitlines():
        if line.startswith(f"cpu{core} "):
            # Guest time is already included in user and nice.
            ticks = list(map(int, line.split()[1:9]))
            return sum(ticks), ticks[7]
    raise RuntimeError(f"missing CPU {core} counters")


def measure(binary, case, root, core):
    args, expected = CASES[case]
    # The child inherits a one-CPU mask. Unpin the pipe reader immediately after spawn.
    if core is not None:
        allowed = os.sched_getaffinity(0)
        os.sched_setaffinity(0, {core})
    start = time.perf_counter_ns()
    try:
        proc = subprocess.Popen([binary, *args], cwd=root, stdin=subprocess.DEVNULL,
                                stdout=subprocess.PIPE)
    finally:
        if core is not None:
            os.sched_setaffinity(0, allowed)
    output, _ = proc.communicate()
    elapsed = time.perf_counter_ns() - start
    if proc.returncode:
        raise subprocess.CalledProcessError(proc.returncode, proc.args)
    digest = sha256(output).hexdigest()
    if digest != expected:
        raise ValueError(f"{binary} failed {case}: {len(output)} bytes, SHA-256 {digest}")
    return elapsed


def benchmark(case, binaries, root, core, orders):
    print(case, file=sys.stderr)
    # Separate validity check, then three warmups and whole blocks of timed rounds.
    for name in binaries:
        measure(binaries[name], case, root, core)
    for order in orders[-3:]:
        for name in order:
            measure(binaries[name], case, root, core)

    load = os.getloadavg()[0]
    before = cpu_ticks(core)
    samples = [
        {name: measure(binaries[name], case, root, core) for name in order}
        for order in orders
    ]
    after = cpu_ticks(core)
    steal = None
    if before and after[0] > before[0]:
        steal = 100 * (after[1] - before[1]) / (after[0] - before[0])
    medians = {name: median(s[name] for s in samples) / 1e6 for name in binaries}
    print(f"  median ms {medians}", file=sys.stderr)
    args, expected = CASES[case]
    return {
        "args": args, "core": core, "stdout": "pipe", "parity_sha256": expected,
        "steal_pct": steal, "load_1m_start": load, "load_1m_end": os.getloadavg()[0],
        "warmup": 3, "median_ms": medians, "rounds_ns": samples,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--corpus", type=Path, default=Path("target/slimejq/corpus"))
    parser.add_argument("--slimejq", required=True)
    parser.add_argument("--bjq", required=True)
    parser.add_argument("--jq", default="jq")
    parser.add_argument("--jaq", default="jaq")
    parser.add_argument("--bjq-native")
    parser.add_argument("--jq18")
    parser.add_argument("--runs", type=int, help="positive multiple of the order block size")
    args = parser.parse_args()
    os.environ.update(LC_ALL="C", TZ="UTC")
    binaries = {}
    for name in ("slimejq", "bjq", "jq", "jaq", "bjq_native", "jq18"):
        command = getattr(args, name)
        if command:
            path = which(command)
            if not path:
                parser.error(f"missing executable {command}")
            binaries[name] = Path(path).resolve()

    block = balanced_orders(list(binaries))
    runs = args.runs if args.runs is not None else 3 * len(block)
    if runs < 1 or runs % len(block):
        parser.error(f"--runs must be a positive multiple of {len(block)}")
    orders = block * (runs // len(block))

    corpus.prepare(args.corpus)
    allowed = sorted(os.sched_getaffinity(0)) if hasattr(os, "sched_getaffinity") else []
    core = 2 if 2 in allowed else next(iter(allowed), None)
    cpu = platform.processor()
    if Path("/proc/cpuinfo").exists():
        for line in Path("/proc/cpuinfo").read_text().splitlines():
            if line.startswith("model name"):
                cpu = line.split(":", 1)[1].strip()
                break
    report = {
        "utc": datetime.datetime.now(datetime.timezone.utc).isoformat(),
        "platform": platform.platform(), "cpu": cpu, "allowed_cpus": allowed,
        "inputs_sha256": corpus.INPUTS, "runs": runs,
        "binaries": {name: {"sha256": sha256(path.read_bytes()).hexdigest(),
                            "bytes": path.stat().st_size} for name, path in binaries.items()},
        "cases": {case: benchmark(case, binaries, args.corpus, core, orders) for case in CASES},
    }
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
