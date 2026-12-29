"""Reconcile the exact backend checkpoints with the interpreter and uniqueness runs."""

import argparse
import hashlib
import json
import math
from pathlib import Path

BACKENDS = ("vm", "jit", "native", "wasm")


def check_reference(reference, unique):
    count = reference["count"]
    if (not reference["ok"] or reference["seed_start"] != 0 or reference["mismatches"]
            or reference["checked_ok"] != count):
        raise ValueError("the interpreter did not agree with every generated oracle")
    traps = list(reference["traps"].values())
    if any(type(n) is not int or n < 0 for n in traps):
        raise ValueError("invalid trap count")
    values = count - sum(traps)
    required = ("identity", "count", "rendered", "value_programs", "trap_programs",
                "unique_values", "value_duplicates", "unique_traps", "trap_duplicates",
                "unique", "duplicates", "cross_status_collisions")
    if any(name not in unique for name in required):
        raise ValueError("canonical generated-program diversity fields are missing")
    if (not unique["ok"] or unique["seed_start"] != 0
            or unique["identity"] != "program-without-trace-seed-wrapper"
            or any(unique[name] != count for name in ("count", "rendered"))
            or unique["value_programs"] != values
            or unique["trap_programs"] != count - values
            or unique["unique_values"] + unique["value_duplicates"] != values
            or unique["unique_traps"] + unique["trap_duplicates"] != count - values
            or unique["unique"] + unique["duplicates"] != count
            or unique["unique"] != unique["unique_values"] + unique["unique_traps"]
            or unique["cross_status_collisions"] != 0):
        raise ValueError("canonical generated-program diversity audit is incomplete")
    if unique["unique_values"] < 1_000_000:
        raise ValueError("fewer than one million distinct nontrapping programs")
    return count, values


def backend_summary(blocks, compiler):
    ranges = []
    scanned = batches = 0
    elapsed = 0.0
    for row in sorted(blocks, key=lambda item: item["seed_start"]):
        start, end = row["seed_start"], row["seed_end"]
        n, size = row["value_programs"], row["batch_size"]
        if (row["command"] != "bulk-backend" or row["comparison"] != "exact-i32"
                or row["binary_sha256"] != compiler or row["ok"] is not True or row["failures"]):
            raise ValueError(f"failed block or inconsistent build at {start}")
        if start != scanned or end <= start or end-start != row["scanned_programs"]:
            raise ValueError(f"seed gap, duplicate or invalid range at {start}")
        if (row["workers"] != 1 or not 0 < n <= end-start or size < 1
                or row["batches"] != (n + size - 1) // size):
            raise ValueError(f"invalid single-worker batch count at {start}")
        if not math.isfinite(row["elapsed_s"]) or row["elapsed_s"] <= 0:
            raise ValueError(f"invalid elapsed time at {start}")
        ranges.append((start, end, n))
        scanned = end
        batches += row["batches"]
        elapsed += row["elapsed_s"]
    return ranges, {"blocks": len(ranges), "batches": batches, "worker_seconds": round(elapsed, 3)}


def verify(rows, reference, unique, compiler):
    count, values = check_reference(reference, unique)
    if {row["backend"] for row in rows} != set(BACKENDS):
        raise ValueError("expected all four backends")
    summary = {}
    baseline = None
    for backend in BACKENDS:
        blocks = [row for row in rows if row["backend"] == backend]
        ranges, summary[backend] = backend_summary(blocks, compiler)
        if ranges[-1][1] != count or sum(n for _, _, n in ranges) != values:
            raise ValueError(f"{backend}: coverage differs from interpreter")
        if baseline is not None and ranges != baseline:
            raise ValueError(f"{backend}: seed partitions differ")
        baseline = ranges
    return {
        "comparison": "exact-i32", "binary_sha256": compiler, "seeds": count,
        "traps": reference["traps"], "values_per_backend": values,
        "distinct_value_programs": unique["unique_values"],
        "distinct_trap_programs": unique["unique_traps"], "backends": summary,
        "blocks_sha256": hashlib.sha256(json.dumps(
            sorted(rows, key=lambda r: (r["backend"], r["seed_start"])),
            sort_keys=True, separators=(",", ":"), allow_nan=False).encode()).hexdigest(),
        "ok": True,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ("blocks", "interpreter", "unique", "slime", "json-out"):
        parser.add_argument("--" + flag, required=True, type=Path)
    args = parser.parse_args()
    generated = json.loads(args.interpreter.read_text(encoding="utf-8"))
    if not generated["ok"] or generated["command"] != "generated":
        raise ValueError("reference run failed")
    unique = json.loads(args.unique.read_text(encoding="utf-8"))
    compiler = hashlib.sha256(args.slime.read_bytes()).hexdigest()
    rows = [json.loads(p.read_text(encoding="utf-8")) for p in args.blocks.glob("*.json")]
    result = verify(rows, generated["interpreter"], unique, compiler)
    args.json_out.write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")
    print(json.dumps(result))


if __name__ == "__main__":
    main()
