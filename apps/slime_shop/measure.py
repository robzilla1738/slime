"""Local loopback measurements. Every request gets a new TCP and SQLite connection."""

import argparse
import hashlib
import json
import math
import platform
import sqlite3
import tempfile
import time
from pathlib import Path

from verify_recovery import Reference, order, request, running


def main():
    if not __debug__:
        raise RuntimeError("measurement requires Python assertions")
    parser = argparse.ArgumentParser()
    parser.add_argument("library", type=Path)
    parser.add_argument("--rounds", type=int, default=10)
    args = parser.parse_args()
    if args.rounds <= 0:
        parser.error("rounds must be positive")
    root = Path(tempfile.mkdtemp(prefix="shop-time-", dir=args.library.resolve().parent))
    samples = {"launch_and_first_commit": [], "warm_commit": [], "warm_receipt": []}
    for index in range(args.rounds):
        db = root / f"round{index}.db"
        reference = Reference()
        start = time.perf_counter_ns()
        with running(args.library, db) as (_, port):
            for n in range(20):
                body = order(n % 10 + 1, 1)
                expected = reference.post(body)
                if n:
                    start = time.perf_counter_ns()
                result = request(port, body)
                elapsed = time.perf_counter_ns() - start
                assert result == expected
                group = "launch_and_first_commit" if n == 0 else "warm_commit" if n < 10 else "warm_receipt"
                samples[group].append(elapsed)
            reference.check(db)

    summary = {}
    for key, times in samples.items():
        sorted_times = sorted(times)
        summary[key] = {"samples": len(times)}
        for percentile in (50, 95):
            ns = sorted_times[math.ceil(len(times) * percentile / 100) - 1]
            summary[key][f"p{percentile}_ms"] = round(ns / 1_000_000, 3)
    report = {
        "platform": platform.platform(),
        "python": platform.python_version(),
        "sqlite": sqlite3.sqlite_version,
        "library_sha256": hashlib.sha256(args.library.read_bytes()).hexdigest(),
        "summary": summary,
        "samples_ns": samples,
    }
    output = root / "report.json"
    output.write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps(summary, indent=2))
    print(output)


if __name__ == "__main__":
    main()
