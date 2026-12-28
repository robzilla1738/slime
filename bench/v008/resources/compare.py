# /// script
# requires-python = ">=3.11"
# dependencies = ["psutil==7.2.2"]
# ///
"""Compare measured Dispatch artifacts against an explicitly pinned revision."""

import argparse
from collections import Counter
import json
from pathlib import Path
import re
import sys
import subprocess

import audit
import ledger


def read(directory):
    record = json.loads((directory / "report.json").read_text())
    if record.get("dirty") is not False or not re.fullmatch("[0-9a-f]{40}", record["revision"]):
        raise ValueError("a clean, identified source revision is required")
    build, run = audit.audit(directory)
    for name, digest in build["inputs"].items():
        if name == "proof.json":
            continue  # verified by the artifact auditor
        path = (directory / "stage" / name).resolve()
        if not path.is_relative_to((directory / "stage").resolve()) or ledger.digest(path) != digest:
            raise ValueError(f"changed input {name}")
    return record


def section_bytes(record):
    sizes = Counter()
    for part in record["build"]["stripped_sections"]:
        sizes[part["section"]] += part["bytes"]
    return sizes


def compare(base, candidate, revision):
    if base["revision"] != revision:
        raise ValueError("baseline revision does not match the supplied pin")
    for key in ("profile", "platform"):
        if not base[key] or base[key] != candidate[key]:
            raise ValueError(f"unmatched {key}")
    if base["run"]["data"] != candidate["run"]["data"]:
        raise ValueError("different input datasets")
    if ("proof.json" in base["build"]["inputs"]) != ("proof.json" in candidate["build"]["inputs"]):
        raise ValueError("proof-enabled and plain bundles cannot be compared")
    if base["build"]["inputs"].get(ledger.SQLITE) != candidate["build"]["inputs"].get(ledger.SQLITE):
        raise ValueError("different SQLite archives")
    if bool(base["build"].get("static_pie")) != bool(candidate["build"].get("static_pie")):
        raise ValueError("different native link modes")
    old, new = section_bytes(base), section_bytes(candidate)
    metrics = {}
    for name in ledger.PROFILE["stretch"]:
        before = ledger.number(base["summary"]["metrics"][name], positive=True)
        after = ledger.number(candidate["summary"]["metrics"][name], positive=True)
        metrics[name] = dict(baseline=before, candidate=after, delta_bytes=after - before,
                             change_pct=100 * (after - before) / before,
                             review=100 * after > 105 * before)
    return {
        "verdict": "REVIEW" if any(row["review"] for row in metrics.values()) else "PASS",
        "scope": "Single host observations. Confirm any regression in independent paired runs.",
        "baseline": revision, "candidate": candidate["revision"],
        "metrics": metrics,
        "native_section_delta_bytes": {k: new[k] - old[k] for k in sorted(new.keys() | old.keys())},
        "changed_inputs": [k for k in sorted(base["build"]["inputs"].keys() | candidate["build"]["inputs"].keys())
                           if base["build"]["inputs"].get(k) != candidate["build"]["inputs"].get(k)],
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline", type=Path)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("--pin", required=True, help="Full Git revision of the Dispatch baseline")
    args = parser.parse_args()
    try:
        if not __debug__:
            raise ValueError("audit requires assertions")
        if args.baseline.samefile(args.candidate):
            raise ValueError("independent artifact directories required")
        result = compare(read(args.baseline), read(args.candidate), args.pin)
    except (ValueError, TypeError, KeyError, OSError, AssertionError, subprocess.SubprocessError) as exc:
        print(json.dumps(dict(verdict="INCONCLUSIVE", reason=str(exc) or type(exc).__name__)))
        sys.exit(2)
    print(json.dumps(result, indent=2, allow_nan=False))
    sys.exit(0 if result["verdict"] == "PASS" else 1)
