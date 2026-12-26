"""Compare Slime, ripgrep and Blood on the three homepage grep commands."""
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


BLOOD = "f3fc22cb0beab5bef698feaf274a7d472deb61af"
COMPILER_HASH = "22c7ec159d04e440dd871e091a9b0ef076f816e86b6a9334e06c78b7601e60be"
LOG = "corpus_log_regex_1t_pipe"
SOURCE = "compiler_pub_fn_1t_pipe"
TREE = "corpus_tree_count_mt_nosort"
CASES = {
    LOG: ["-j1", "svc-(0[0-9]|1[0-5]).*ms=[89][0-9]{2}", "corpus/log50m.txt"],
    SOURCE: ["-j1", "-n", "pub fn", "compiler"],
    TREE: ["-c", "NEEDLE_A", "corpus/tree"],
}
# Independent reference output from ripgrep, normalized only for file order.
EXPECTED = {
    LOG: "ddf22ccd0ed11ebbf06c36470c816a7ebd2d9a10dd953b90d7ec583e90e2e0d5",
    SOURCE: "5250eff9365898aed81a64d28a14ef7d9a5f024d04160d7ac3068bfb8350fee1",
    TREE: "1d24c1f5dd70a47fa147b49148cc9ed2c37d1c2d7cdf3d4f510be3daf59259c0",
}


def verify_source(blood: Path) -> None:
    digest = sha256()
    for path in sorted((blood / "compiler").rglob("*")):
        if path.is_file():
            digest.update(str(path.relative_to(blood)).encode() + b"\0")
            digest.update(sha256(path.read_bytes()).digest())
    if digest.hexdigest() != COMPILER_HASH:
        raise ValueError(f"{blood}/compiler differs from Blood v0.0.23 ({BLOOD})")


def verify(case: str, name: str, data: bytes) -> None:
    if case != LOG:
        data = b"".join(sorted(data.splitlines(keepends=True)))
    digest = sha256(data).hexdigest()
    if digest != EXPECTED[case]:
        raise ValueError(f"{name} failed {case} parity: {len(data)} bytes, SHA-256 {digest}")


def execute(command, cwd, core, output):
    # The worker inherits affinity at spawn. Restore the parent's CPU set before draining.
    if core is not None:
        allowed = os.sched_getaffinity(0)
        os.sched_setaffinity(0, {core})
    start = time.perf_counter_ns()
    try:
        process = subprocess.Popen(command, cwd=cwd, stdout=output, stdin=subprocess.DEVNULL)
    finally:
        if core is not None:
            os.sched_setaffinity(0, allowed)
    data, _ = process.communicate()
    elapsed = time.perf_counter_ns() - start
    if process.returncode:
        raise subprocess.CalledProcessError(process.returncode, command)
    return elapsed, data


def cpu_ticks(core):
    stats = Path("/proc/stat")
    if not stats.exists():
        return None
    key = "cpu" if core is None else f"cpu{core}"
    for line in stats.read_text().splitlines():
        fields = line.split()
        if fields and fields[0] == key:
            # The guest counters after steal are already included in user/nice.
            ticks = list(map(int, fields[1:9]))
            return sum(ticks), ticks[7]
    return None


def benchmark(case, binaries, blood, runs, core):
    cwd = blood if case == SOURCE else blood.parent
    if case == TREE:
        core = None
    args = CASES[case]
    for name, binary in binaries.items():
        _, data = execute([binary, *args], cwd, core, subprocess.PIPE)
        verify(case, name, data)

    print(case, file=sys.stderr)
    order = list(binaries)
    samples = []
    load = os.getloadavg()[0]
    before = cpu_ticks(core)
    for i in range(-3, runs):
        # Rotate the starting tool each pair and reverse every other round.
        offset = (i // 2) % len(order)
        sequence = order[offset:] + order[:offset]
        if i % 2:
            sequence.reverse()
        times = {}
        for name in sequence:
            command = [binaries[name], *args]
            output = subprocess.DEVNULL if case == TREE else subprocess.PIPE
            times[name], data = execute(command, cwd, core, output)
            if data is not None:
                verify(case, name, data)
        if i >= 0:
            samples.append(times)
    after = cpu_ticks(core)
    steal = None
    if before and after and after[0] > before[0]:
        steal = 100 * (after[1] - before[1]) / (after[0] - before[0])
    medians = {name: median(s[name] for s in samples) / 1e6 for name in order}
    print(f"  median ms {medians}", file=sys.stderr)
    return {
        "args": args, "core": core, "stdout": "null" if case == TREE else "pipe",
        "steal_pct": steal, "load_1m_start": load, "load_1m_end": os.getloadavg()[0],
        "parity_sha256": EXPECTED[case], "warmup": 3,
        "median_ms": medians, "rounds_ns": samples,
    }


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--blood", required=True, type=Path, help="Blood v0.0.23 source root")
    parser.add_argument("--slimegrep", required=True)
    parser.add_argument("--bgrep", required=True)
    parser.add_argument("--rg", default="rg")
    parser.add_argument("--rg16")
    parser.add_argument("--bgrep-native")
    parser.add_argument("--runs", type=int, default=12)
    args = parser.parse_args()
    if args.runs < 1:
        parser.error("--runs must be positive")
    os.environ.update(LC_ALL="C", TZ="UTC", BGREP_NO_CACHE="1")
    os.environ.pop("RIPGREP_CONFIG_PATH", None)
    binaries = {}
    for name in ("slimegrep", "bgrep", "rg", "rg16", "bgrep_native"):
        command = getattr(args, name)
        if command:
            path = which(command)
            if not path:
                parser.error(f"missing executable {command}")
            binaries[name] = Path(path).resolve()

    blood = args.blood.resolve()
    verify_source(blood)
    corpus.prepare(blood.parent / "corpus")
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
        "compiler_input_commit": BLOOD, "compiler_sha256": COMPILER_HASH,
        "log_sha256": corpus.LOG_HASH, "tree_names_sha256": corpus.NAMES_HASH,
        "binaries": {name: {"sha256": sha256(path.read_bytes()).hexdigest(),
                            "bytes": path.stat().st_size} for name, path in binaries.items()},
        "cases": {case: benchmark(case, binaries, blood, args.runs, core) for case in CASES},
    }
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
