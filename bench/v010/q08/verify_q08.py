#!/usr/bin/env python3
"""Independent verifier and tamper controls for Q08 `results.json`."""

from __future__ import annotations

import copy
import hashlib
import json
import sys
import tempfile
from pathlib import Path

EXPECTED_SCENARIOS = [
    "private_edit",
    "public_api_change",
    "ownership_repair",
    "deployment_change",
    "incident_repair",
]
EXPECTED_LANGS = ["slime", "rust", "blood"]


def verify_report(report_path: Path, base_dir: Path) -> None:
    raw = report_path.read_text(encoding="utf-8")
    if "/Users/" in raw or "/home/" in raw:
        raise AssertionError("personal path leak in results.json")
    rep = json.loads(raw)
    if rep.get("schema") != "slime.q08.change_to_result.v1":
        raise AssertionError(f"bad schema: {rep.get('schema')!r}")
    if rep.get("scenarios") != EXPECTED_SCENARIOS:
        raise AssertionError(f"missing/reordered scenarios: {rep.get('scenarios')!r}")
    if sorted(rep.get("languages", [])) != sorted(EXPECTED_LANGS):
        raise AssertionError(f"missing languages: {rep.get('languages')!r}")
    host = rep.get("host", {})
    rounds = int(rep.get("paired_rounds", 0))
    if rounds < 1:
        raise AssertionError("paired_rounds must be >= 1")
    if (rounds < 30 or not host.get("quiet_host")) and not rep.get("advantage_claims_withheld"):
        raise AssertionError("advantage claims MUST be withheld when rounds < 30 or host not quiet")
    src_hashes = rep.get("source_hashes", {})
    for lang in EXPECTED_LANGS:
        for p in sorted((base_dir / f"{lang}_svc").rglob("*")):
            if p.is_file():
                key = f"{lang}/{p.relative_to(base_dir / f'{lang}_svc').as_posix()}"
                want = hashlib.sha256(p.read_bytes()).hexdigest()
                if src_hashes.get(key) != want:
                    raise AssertionError(f"source hash mismatch for {key}")
    trials = rep.get("trials", [])
    expected_n = len(EXPECTED_LANGS) * len(EXPECTED_SCENARIOS) * 2 * rounds
    if len(trials) != expected_n:
        raise AssertionError(f"expected {expected_n} trials, got {len(trials)}")
    for t in trials:
        if not t.get("clean_parity_exact"):
            raise AssertionError(f"clean parity failed: {t}")
        if t.get("output_sha256") != t.get("clean_output_sha256"):
            raise AssertionError(f"incremental vs clean hash mismatch: {t}")
        if t["scenario"] in ("public_api_change", "ownership_repair", "incident_repair"):
            if t.get("neg_check_ms") is None or t["neg_check_ms"] < 0:
                raise AssertionError(f"missing negative control timing: {t}")
        for k in ("check_ms", "test_ms", "build_ms", "observe_ms", "total_ms"):
            if float(t.get(k, -1.0)) < 0.0:
                raise AssertionError(f"negative/missing timing {k}: {t}")
    for lang in EXPECTED_LANGS:
        for sc in EXPECTED_SCENARIOS:
            for mode in ("cold", "warm"):
                s = rep["summary"][lang][sc][mode]
                if not s["all_clean_parity_exact"] or s["count"] != rounds:
                    raise AssertionError(f"bad summary {lang}/{sc}/{mode}: {s}")


def run_tamper_controls(report_path: Path, base_dir: Path) -> None:
    rep = json.loads(report_path.read_text(encoding="utf-8"))
    with tempfile.TemporaryDirectory(prefix="q08_tamper_") as td:
        tmp = Path(td)
        cases = []

        c1 = copy.deepcopy(rep)
        c1["trials"][0]["clean_parity_exact"] = False
        cases.append(("parity_false", c1))

        c2 = copy.deepcopy(rep)
        c2["trials"][0]["clean_output_sha256"] = "0" * 64
        cases.append(("hash_mismatch", c2))

        c3 = copy.deepcopy(rep)
        c3["advantage_claims_withheld"] = False
        cases.append(("premature_advantage_claim", c3))

        c4 = copy.deepcopy(rep)
        c4["trials"] = c4["trials"][:-1]
        cases.append(("missing_trial", c4))

        c5 = copy.deepcopy(rep)
        k = next(iter(c5["source_hashes"]))
        c5["source_hashes"][k] = "f" * 64
        cases.append(("tampered_source_hash", c5))

        for name, obj in cases:
            p = tmp / f"{name}.json"
            p.write_text(json.dumps(obj), encoding="utf-8")
            try:
                verify_report(p, base_dir)
            except AssertionError:
                continue
            raise AssertionError(f"tamper control {name} was NOT rejected!")


def main() -> int:
    if len(sys.argv) < 2:
        print("usage: verify_q08.py <results.json> [--controls]", file=sys.stderr)
        return 2
    rp = Path(sys.argv[1]).resolve()
    base_dir = Path(__file__).resolve().parent / "projects"
    verify_report(rp, base_dir)
    if "--controls" in sys.argv[2:]:
        run_tamper_controls(rp, base_dir)
        print("Q08_VERIFY_AND_CONTROLS_OK (5/5 tamper controls rejected)")
    else:
        print("Q08_VERIFY_OK")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
