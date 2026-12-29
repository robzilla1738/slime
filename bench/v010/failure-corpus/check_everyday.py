#!/usr/bin/env python3
"""Verify the frozen everyday sets and score them separately by source.

The original 16 tasks are missing and listed by source.  Entries 01-16 are
reconstructions and entries 17-40 are new; they stay in two separate sets.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent
REPO = ROOT.parents[2]
EXAM = REPO / "bench/v009/everyday"


def sha256_file(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def sha256_tree(path: Path) -> str:
    h = hashlib.sha256()
    if path.is_file():
        h.update(path.name.encode("utf-8"))
        h.update(path.read_bytes())
    else:
        for child in sorted(p for p in path.rglob("*") if p.is_file()):
            h.update(str(child.relative_to(path)).encode("utf-8"))
            h.update(child.read_bytes())
    return h.hexdigest()


def verify_frozen(inventory: dict) -> list[str]:
    errors: list[str] = []
    if sha256_file(EXAM / "manifest.json") != inventory["frozen_manifest_sha256"]:
        errors.append("frozen everyday manifest.json changed")
    manifest = json.loads((EXAM / "manifest.json").read_text(encoding="utf-8"))
    by_id = {item["id"]: item for item in manifest}
    seen: set[str] = set()
    for set_name, info in inventory["sets"].items():
        for row in info["entries"]:
            if row["id"] in seen:
                errors.append(f"duplicate everyday id across sets: {row['id']}")
            seen.add(row["id"])
            item = by_id.get(row["id"])
            if not item:
                errors.append(f"everyday item missing from frozen manifest: {row['id']}")
                continue
            if item["source"] != info["source_label"]:
                errors.append(f"{row['id']} source changed")
            if item["expected_stdout"] != row["expected_stdout"]:
                errors.append(f"{row['id']} expected_stdout changed")
            if sha256_tree(EXAM / item["path"]) != row["sha256"]:
                errors.append(f"{row['id']} frozen program hash changed")
    if seen != set(by_id):
        errors.append("everyday inventory and manifest id sets differ")
    for name, digest in inventory.get("frozen_files", {}).items():
        p = EXAM / name
        if not p.exists() or sha256_file(p) != digest:
            errors.append(f"frozen everyday file changed: {name}")
    missing = inventory["missing_original_tasks"]
    if missing.get("present") != 0:
        errors.append("missing original tasks must remain listed as absent")
    return errors


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--verify-only", action="store_true")
    parser.add_argument("--slime", default="")
    parser.add_argument("--out", default="")
    parser.add_argument("--timeout", type=int, default=30)
    args = parser.parse_args()
    inventory = json.loads((ROOT / "inventory/everyday_sets.json").read_text(encoding="utf-8"))
    errors = verify_frozen(inventory)
    if errors:
        print("FAIL everyday integrity:")
        for e in errors:
            print(" -", e)
        return 1
    print(
        "OK everyday integrity: 40 entries in separate sets (reconstructed_original_16=16, new_24=24); "
        "original tasks listed missing: 16"
    )
    if args.verify_only:
        return 0
    if not args.slime:
        print("--slime is required unless --verify-only is used", file=sys.stderr)
        return 2
    slime = Path(args.slime).resolve()
    before = sha256_file(EXAM / "manifest.json")
    with tempfile.TemporaryDirectory(prefix="slime_everyday_score_") as td:
        raw = Path(td) / "exam.json"
        proc = subprocess.run(
            [
                sys.executable,
                "-B",
                str(EXAM / "run_exam.py"),
                "--slime",
                str(slime),
                "--skip-fix",
                "--timeout",
                str(args.timeout),
                "--out",
                str(raw),
            ],
            capture_output=True,
            text=True,
            check=False,
        )
        if proc.returncode != 0:
            print(proc.stdout)
            print(proc.stderr, file=sys.stderr)
            return 1
        results = json.loads(raw.read_text(encoding="utf-8"))["results"]
    if sha256_file(EXAM / "manifest.json") != before:
        print("FAIL exam run modified the frozen manifest", file=sys.stderr)
        return 1
    label = {v["source_label"]: k for k, v in inventory["sets"].items()}
    per_set: dict[str, dict] = {}
    for set_name in ("reconstructed_original_16", "new_24"):
        rows = [r for r in results if label.get(r["source"]) == set_name]
        per_set[set_name] = {
            "total": len(rows),
            "first_try_all3": sum(1 for r in rows if r["first_try"]["passed"]),
            "first_try_check": sum(1 for r in rows if r["first_try"]["check_ok"]),
            "failed_ids": [r["id"] for r in rows if not r["first_try"]["passed"]],
        }
    summary = {
        "slime_sha256": sha256_file(slime),
        "frozen_manifest_sha256": before,
        "sets": per_set,
        "original_16": {
            "status": "not_scored_external_people_check",
            "expected": 16,
            "present": 0,
        },
    }
    text = json.dumps(summary, indent=2, sort_keys=True) + "\n"
    if args.out:
        Path(args.out).write_text(text, encoding="utf-8")
    print(text, end="")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
