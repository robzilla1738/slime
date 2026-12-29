#!/usr/bin/env python3
"""Enforce the archived everyday results without changing the frozen runner."""

from __future__ import annotations

import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
CORPUS = ROOT / "bench/v010/failure-corpus"
EXAM = ROOT / "bench/v009/everyday"
INVENTORY = CORPUS / "inventory/everyday_sets.json"
AUDIT = ROOT / "docs/v0.1.0/evidence/0.0.10/everyday.txt"


def load_cases() -> dict:
    for path, expected in (
        (INVENTORY, "5968dde07146fd85497f75e3c311c3920ba40d6a5e6cdb24ce5596ac7b0ea7e7"),
        (AUDIT, "34550d16f00708b7599c45fb0fca4410e5a067ab284a826b01b5b732beb2e4bb"),
    ):
        if hashlib.sha256(path.read_bytes()).hexdigest() != expected:
            raise ValueError(f"changed everyday baseline: {path.name}")
    subprocess.run([sys.executable, "-B", CORPUS / "check_everyday.py", "--verify-only"],
                   check=True, stdout=sys.stderr)
    groups = json.loads(INVENTORY.read_bytes())["sets"]
    cases = {row["id"]: row for group in groups.values() for row in group["entries"]}
    for line in AUDIT.read_text(encoding="utf-8").splitlines():
        if line.startswith("["):
            tag, details = line.split("]", 1)
            cases[details.split()[0]]["status"] = tag[1:].strip()
    return cases


def succeeded(run: dict) -> bool:
    return run["returncode"] == 0 and not run["timed_out"]


def passed(attempt: dict, expected: str) -> bool:
    if not succeeded(attempt["check"]):
        return False
    for backend in ("vm", "jit", "native"):
        run = attempt["runs"][backend]
        if not succeeded(run) or run["stdout"] != expected:
            return False
    return True


def score(cases: dict, results: list, *, repairs: bool) -> dict:
    rows = {row["id"]: row for row in results}
    if rows.keys() != cases.keys() or len(rows) != len(results):
        raise ValueError("missing, duplicate or unexpected everyday result IDs")
    errors = []
    first_ids, repaired_ids, groups = [], [], {}
    for key, case in cases.items():
        row = rows[key]
        if any(row[k] != case[k] for k in ("source", "sha256")):
            errors.append(f"{key}: changed source or hash")
        group = groups.setdefault(case["source"], {"total": 0, "first_try_all3": 0})
        group["total"] += 1
        if passed(row["first_try"], case["expected_stdout"]):
            group["first_try_all3"] += 1
            first_ids.append(key)
            continue
        if case["status"] == "PASS":
            errors.append(f"{key}: first attempt regressed")
        if repairs:
            fix = row["one_fix"]
            if fix is None:
                errors.append(f"{key}: repair result missing")
            elif passed(fix, case["expected_stdout"]):
                repaired_ids.append(key)
            elif case["status"] == "FIX_PASS":
                errors.append(f"{key}: repair regressed")
    if errors:
        raise ValueError("\n".join(errors))
    return {
        "total": len(rows), "first_try_all3": len(first_ids), "first_try_ids": first_ids,
        "sets": groups, "original_16": "unavailable",
        "one_fix_all3": len(first_ids) + len(repaired_ids) if repairs else None,
        "repaired_ids": repaired_ids if repairs else None,
    }


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--slime", required=True, type=Path)
    parser.add_argument("--skip-fix", action="store_true")
    args = parser.parse_args()
    cases = load_cases()
    with tempfile.TemporaryDirectory(prefix="slime-everyday-") as folder:
        report = Path(folder) / "results.json"
        command = [sys.executable, "-B", EXAM / "run_exam.py", "--slime", args.slime,
                   "--out", report]
        if args.skip_fix:
            command.append("--skip-fix")
        subprocess.run(command, check=True, stdout=subprocess.DEVNULL)
        results = json.loads(report.read_bytes())["results"]
    if load_cases() != cases:
        raise ValueError("everyday cases changed during run")
    summary = score(cases, results, repairs=not args.skip_fix)
    summary["slime_sha256"] = hashlib.sha256(args.slime.read_bytes()).hexdigest()
    print(json.dumps(summary, indent=2))


if __name__ == "__main__":
    main()
