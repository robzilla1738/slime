"""Benchmark fresh single-core CLI processes on the same CSV and check every result."""
import argparse
import csv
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


SLIMECSV = {
    "count": ["count"],
    "filter": ["filter", "level", "ERROR"],
    "sum": ["sum", "ms"],
    "group": ["group", "level"],
    "group-sum": ["group-sum", "level", "ms"],
}

XSV = {
    "count": ["count"],
    "filter": ["search", "--select", "level", "^ERROR$"],
    "group": ["frequency", "--jobs", "1", "--select", "level"],
}

SQL = {
    "count": "SELECT count(*) FROM events",
    "filter": "SELECT * FROM events WHERE level = 'ERROR'",
    "sum": "SELECT sum(ms) FROM events",
    "group": 'SELECT level AS "key", count(*) AS count FROM events GROUP BY level',
    "group-sum": 'SELECT level AS "key", count(*) AS count, sum(ms) AS total FROM events GROUP BY level',
}

POLARS = """
import sys
from time import perf_counter_ns
import polars as pl

start = perf_counter_ns()
case = sys.argv[1]
schema = dict.fromkeys("id service level status ms user_id path message".split(), pl.String)
schema["ms"] = pl.Int64
events = pl.scan_csv("events.csv", schema=schema)
if case == "count":
    query = events.select(pl.len())
elif case == "filter":
    query = events.filter(pl.col("level") == "ERROR")
elif case == "sum":
    query = events.select(pl.col("ms").sum())
else:
    fields = [pl.len().alias("count")]
    if case == "group-sum":
        fields.append(pl.col("ms").sum().alias("total"))
    query = events.group_by("level").agg(fields).rename({"level": "key"})
query.collect().write_csv(sys.stdout.buffer, include_header=case not in ("count", "sum"))
sys.stdout.buffer.flush()
print(perf_counter_ns() - start, file=sys.stderr)
"""


def commands(case, binaries):
    header = case not in ("count", "sum")
    columns = {name: "VARCHAR" for name in corpus.HEADER.strip().split(",")}
    columns["ms"] = "BIGINT"
    sql = (
        "SET threads=1; SET enable_progress_bar=false; "
        f"CREATE VIEW events AS SELECT * FROM read_csv('events.csv', header=true, "
        f"auto_detect=false, columns={columns}); "
        f"COPY ({SQL[case]}) TO STDOUT (FORMAT CSV, HEADER {header})"
    )
    args = {
        "slimecsv": [binaries["slimecsv"], *SLIMECSV[case], "events.csv"],
        "duckdb": [binaries["duckdb"], "-batch", "-init", "/dev/null", "-c", sql],
        "polars": [sys.executable, "-c", POLARS, case],
    }
    if case in XSV:
        args["xsv"] = [binaries["xsv"], *XSV[case], "events.csv"]
    return args


def verify(case, tool, output, expected):
    if case == "filter":
        return sha256(output).hexdigest() == expected["filter_sha256"]
    if case == "count":
        return output == f"{expected['rows']}\n".encode()
    totals = expected["totals"]
    if case == "sum":
        return output == f"{sum(totals.values())}\n".encode()
    header, *rows = csv.reader(output.decode().splitlines())
    if tool == "xsv":
        if header != ["field", "value", "count"] or any(row[0] != "level" for row in rows):
            return False
        header = ["key", "count"]
        rows = [row[1:] for row in rows]
    labels = ["key", "count"]
    values = [[key, str(count)] for key, count in expected["counts"].items()]
    if case == "group-sum":
        labels.append("total")
        for row in values:
            row.append(str(totals[row[0]]))
    return header == labels and sorted(rows) == sorted(values)


def measure(root, core, case, tool, args, expected):
    if core is not None:
        allowed = os.sched_getaffinity(0)
        os.sched_setaffinity(0, {core})
    start = time.perf_counter_ns()
    try:
        proc = subprocess.Popen(args, cwd=root, stdin=subprocess.DEVNULL,
                                stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    finally:
        if core is not None:
            os.sched_setaffinity(0, allowed)
    output, errors = proc.communicate()
    elapsed = time.perf_counter_ns() - start
    if proc.returncode:
        raise RuntimeError(f"{tool} {case}: {errors.decode()}")
    if not verify(case, tool, output, expected):
        raise ValueError(f"{tool} {case} returned {len(output)} unexpected bytes: {output[:180]!r}")
    return elapsed, int(errors.splitlines()[-1]) if tool == "polars" else None


def cpu_ticks(core):
    if core is None:
        return None
    for line in Path("/proc/stat").read_text().splitlines():
        if line.startswith(f"cpu{core} "):
            ticks = list(map(int, line.split()[1:9]))
            return sum(ticks), ticks[7]
    raise RuntimeError(f"missing CPU {core} counters")


def benchmark(case, binaries, root, expected, core, runs):
    args = commands(case, binaries)
    names = list(args)
    print(case, file=sys.stderr)
    for tool in names:
        measure(root, core, case, tool, args[tool], expected)

    start_load = os.getloadavg()[0]
    before = cpu_ticks(core)
    samples = []
    for i in range(runs):
        # Rotate first position. Reverse each successive block of rotations.
        offset = i % len(names)
        order = names[offset:] + names[:offset]
        if (i // len(names)) % 2:
            order.reverse()
        sample = {}
        for tool in order:
            elapsed, query = measure(root, core, case, tool, args[tool], expected)
            sample[tool] = elapsed
            if query is not None:
                sample["polars_after_import"] = query
        samples.append(sample)
    after = cpu_ticks(core)
    steal = None
    if before and after[0] > before[0]:
        steal = 100 * (after[1] - before[1]) / (after[0] - before[0])
    medians = {name: median(s[name] for s in samples) / 1e6 for name in samples[0]}
    print(f"  median ms {medians}", file=sys.stderr)
    return {
        "commands": args, "warmup": 1, "core": core,
        "steal_pct": steal, "load_1m_start": start_load, "load_1m_end": os.getloadavg()[0],
        "median_ms": medians, "rounds_ns": samples,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--corpus", type=Path, default=corpus.ROOT)
    parser.add_argument("--slimecsv", default="./target/slimecsv/bin/slimecsv")
    parser.add_argument("--duckdb", default="duckdb")
    parser.add_argument("--xsv", default="xsv")
    parser.add_argument("--runs", type=int, default=12)
    args = parser.parse_args()
    if args.runs < 1:
        parser.error("--runs must be positive")
    os.environ.update(LC_ALL="C", TZ="UTC", POLARS_MAX_THREADS="1")
    binaries = {}
    for name in ("slimecsv", "duckdb", "xsv"):
        command = getattr(args, name)
        path = which(command)
        if not path:
            parser.error(f"missing executable {command}")
        binaries[name] = str(Path(path).resolve())
    binaries["python"] = sys.executable
    versions = {name: subprocess.check_output([binaries[name], "--version"], text=True).strip()
                for name in ("duckdb", "xsv", "python")}
    versions["polars"] = subprocess.check_output(
        [sys.executable, "-c", "import polars; print(polars.__version__)"], text=True).strip()
    if (args.corpus / "events.csv.idx").exists():
        parser.error("run against an unindexed CSV")
    expected = corpus.prepare(args.corpus)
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
        "input": expected, "runs": args.runs, "versions": versions,
        "binaries": {name: {"sha256": sha256(Path(path).read_bytes()).hexdigest(),
                            "bytes": Path(path).stat().st_size} for name, path in binaries.items()},
        "cases": {case: benchmark(case, binaries, args.corpus, expected, core, args.runs)
                  for case in SLIMECSV},
    }
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
