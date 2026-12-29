"""Measure collection growth and pair the exact same 5M input with Rust."""

import argparse
import hashlib
import json
import math
from pathlib import Path
import statistics
import subprocess


SORTS = ("stable", "unstable")
GROWTH = {"stable": 1.0, "unstable": 1.0, "map_remove": 1.0, "set_remove": 1.0}
SIZES = (5000, 10000, 20000, 40000)
N = 5_000_000
SEED = 506161


def measure(exe, operation, size, seed):
    output = subprocess.check_output(
        [exe, operation, str(size), str(seed)], text=True, timeout=120
    )
    nanos, fingerprint = map(int, output.split())
    if nanos <= 0:
        raise ValueError(f"missing elapsed time for {operation}")
    return nanos, fingerprint


def compare(slime, rust, operation, size, runs):
    trials = []
    for i in range(runs):
        seed = SEED + i
        engines = [("slime", slime)]
        if operation in SORTS:
            engines.append(("rust", rust))
        row = {"op": operation, "size": size, "seed": seed}
        hashes = set()
        for name, exe in engines[:: -1 if i % 2 else 1]:
            row[name], fingerprint = measure(exe, operation, size, seed)
            hashes.add(fingerprint)
        if len(hashes) != 1:
            raise ValueError(f"mismatched sorted result for {row}")
        if operation in ("map_remove", "set_remove") and fingerprint != size * (size - 1) // 2:
            raise ValueError(f"incorrect removed values for {row}")
        row["result"] = fingerprint
        print(json.dumps(row), flush=True)
        trials.append(row)
    return {key: statistics.median(row[key] for row in trials) for key, _ in engines}


def growth(slime, rust, runs):
    failures = []
    xs = [math.log2(n) for n in SIZES]
    for op, bound in GROWTH.items():
        times = [compare(slime, rust, op, n, runs)["slime"] for n in SIZES]
        # Remove the declared log factor before testing the remaining power.
        ys = [math.log2(t / (x if op in SORTS else 1)) for x, t in zip(xs, times)]
        slope = statistics.linear_regression(xs, ys).slope
        print(json.dumps({"op": op, "median_ns": times, "slope": slope}), flush=True)
        if slope > bound + 0.25:
            failures.append(f"{op} slope {slope:.3f} exceeds {bound} + 0.25")
    return failures


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("slime", type=Path)
    parser.add_argument("rust", type=Path)
    parser.add_argument("--runs", type=int, default=10)
    parser.add_argument("--growth-only", action="store_true")
    parser.add_argument("--pairs-only", action="store_true")
    args = parser.parse_args()
    if args.runs < 1 or args.growth_only and args.pairs_only:
        parser.error("expected at least one trial and one measurement set")
    for path in (args.slime, args.rust):
        print(path, hashlib.sha256(path.read_bytes()).hexdigest(), flush=True)
    patterns = subprocess.check_output([args.slime, "networks"], text=True, timeout=60)
    if patterns.strip() != "65792":
        raise ValueError("incomplete sorting network verification")
    print("All 65,792 binary input patterns passed", flush=True)
    payloads = subprocess.check_output([args.slime, "patterns"], text=True, timeout=120)
    if payloads.strip() != "25592":
        raise ValueError("incomplete stable payload verification")
    print("All 25,592 payload permutations passed", flush=True)
    failures = [] if args.pairs_only else growth(args.slime, args.rust, args.runs)
    if not args.growth_only:
        for op in SORTS:
            medians = compare(args.slime, args.rust, op, N, args.runs)
            ratio = medians["slime"] / medians["rust"]
            print(json.dumps({"op": op, "ratio": ratio, "median_ns": medians}), flush=True)
            if medians["slime"] * 5 > medians["rust"] * 6:
                failures.append(f"{op} ratio {ratio:.4f} exceeds 1.2")
    if failures:
        raise SystemExit("\n".join(failures))


if __name__ == "__main__":
    main()
