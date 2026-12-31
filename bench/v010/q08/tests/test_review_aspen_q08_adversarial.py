#!/usr/bin/env python3
"""Blind adversarial review tests for Order Q08 (reviewer-aspen / helium-aspen).

Written before inspecting bench/v010/q08/verify_q08.py.
Tests:
  1. Independent mathematical, parity, source-hash, manifest-hash, and README-honesty audit
     of the committed bench/v010/q08/results-macos-arm64.json dataset.
  2. Fail-closed adversarial mutations fed to bench/v010/q08/verify_q08.py.
"""

from __future__ import annotations

import copy
import hashlib
import json
import math
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

Q08_DIR = Path(__file__).resolve().parent.parent
REPO_ROOT = Q08_DIR.parents[2]
VERIFY_PY = Q08_DIR / "verify_q08.py"
RESULTS_JSON = Q08_DIR / "results-macos-arm64.json"
PROJECTS_DIR = Q08_DIR / "projects"
EVIDENCE_MD = REPO_ROOT / "docs/v0.1.0/evidence/orders/Q08/README.md"

EXPECTED_SCENARIOS = [
    "private_edit",
    "public_api_change",
    "ownership_repair",
    "deployment_change",
    "incident_repair",
]
EXPECTED_LANGUAGES = ["slime", "rust", "blood"]
NEGATIVE_SCENARIOS = {"public_api_change", "ownership_repair", "incident_repair"}

EXPECTED_STDOUT = {
    "private_edit": (
        "deploy=v1 port=8080 max_total=500000\n"
        "order=1 subtotal=5000 fee=71 total=4821 accepted=true\n"
        "order=2 subtotal=12000 fee=486 total=11286 accepted=true\n"
        "order=3 subtotal=600000 fee=9000 total=609000 accepted=false\n"
    ),
    "public_api_change": (
        "deploy=v1 port=8080 max_total=500000\n"
        "order=1 subtotal=5000 fee=47 total=5177 accepted=true\n"
        "order=2 subtotal=12000 fee=324 total=11988 accepted=true\n"
        "order=3 subtotal=600000 fee=6000 total=654000 accepted=false\n"
    ),
    "ownership_repair": (
        "deploy=v1 port=8080 max_total=500000\n"
        "order=1 subtotal=5000 fee=47 total=4797 accepted=true\n"
        "order=2 subtotal=12000 fee=324 total=11124 accepted=true\n"
        "order=3 subtotal=600000 fee=6000 total=606000 accepted=false\n"
    ),
    "deployment_change": (
        "deploy=v2 port=9090 max_total=700000\n"
        "order=1 subtotal=5000 fee=47 total=4797 accepted=true\n"
        "order=2 subtotal=12000 fee=324 total=11124 accepted=true\n"
        "order=3 subtotal=600000 fee=6000 total=606000 accepted=true\n"
    ),
    "incident_repair": (
        "deploy=v1 port=8080 max_total=500000\n"
        "order=1 subtotal=5000 fee=47 total=4797 accepted=true\n"
        "order=2 subtotal=12000 fee=324 total=11124 accepted=true\n"
        "order=3 subtotal=600000 fee=6000 total=606000 accepted=false\n"
    ),
}


def sha256_text(text: str) -> str:
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


def sha256_file(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def percentile(vals: list[float], p: float) -> float:
    s = sorted(vals)
    idx = max(0, min(len(s) - 1, math.ceil((p / 100.0) * len(s)) - 1))
    return round(s[idx], 3)


def run_verify(path: Path) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [sys.executable, "-B", str(VERIFY_PY), str(path)],
        capture_output=True,
        text=True,
    )


def write_and_verify(raw_text: str) -> subprocess.CompletedProcess[str]:
    with tempfile.NamedTemporaryFile("w", suffix=".json", encoding="utf-8", delete=False) as fh:
        fh.write(raw_text)
        tmp = Path(fh.name)
    try:
        return run_verify(tmp)
    finally:
        tmp.unlink(missing_ok=True)


def write_obj_and_verify(obj: dict) -> subprocess.CompletedProcess[str]:
    return write_and_verify(json.dumps(obj, indent=2) + "\n")


class Q08IndependentDatasetAuditTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.raw = RESULTS_JSON.read_text(encoding="utf-8")
        cls.data = json.loads(cls.raw)

    def test_baseline_passes_verifier(self) -> None:
        proc = run_verify(RESULTS_JSON)
        self.assertEqual(proc.returncode, 0, msg=f"stdout={proc.stdout}\nstderr={proc.stderr}")

    def test_no_personal_paths_in_dataset_or_evidence(self) -> None:
        leak_re = re.compile(r"(/Users/|/home/|C:\\\\Users\\\\|C:\\Users\\)")
        self.assertIsNone(leak_re.search(self.raw), "personal path leaked in results-macos-arm64.json")
        if EVIDENCE_MD.exists():
            md = EVIDENCE_MD.read_text(encoding="utf-8")
            self.assertIsNone(leak_re.search(md), "personal path leaked in Q08 evidence README.md")

    def test_source_hashes_match_committed_projects(self) -> None:
        actual: dict[str, str] = {}
        for lang in EXPECTED_LANGUAGES:
            root = PROJECTS_DIR / f"{lang}_svc"
            for p in sorted(root.rglob("*")):
                if p.is_file():
                    actual[f"{lang}/{p.relative_to(root).as_posix()}"] = sha256_file(p)
        self.assertEqual(self.data["source_hashes"], actual)

    def test_trials_totals_summary_and_exact_cross_language_parity(self) -> None:
        trials = self.data["trials"]
        self.assertEqual(len(trials), 90)
        self.assertTrue(self.data["advantage_claims_withheld"])
        self.assertEqual(self.data["paired_rounds"], 3)
        self.assertFalse(self.data["host"]["quiet_host"])

        v1_manifest_sha = sha256_file(PROJECTS_DIR / "deploy.json")
        v2_manifest_sha = sha256_text(
            json.dumps(
                {"service": "q08_order_svc", "version": "v2", "port": 9090, "max_total_cents": 700000},
                indent=2,
            )
            + "\n"
        )

        seen_keys: set[tuple[str, str, str, int]] = set()
        for t in trials:
            key = (t["language"], t["scenario"], t["mode"], t["round"])
            self.assertNotIn(key, seen_keys, f"duplicate trial key {key}")
            seen_keys.add(key)

            # Timing sanity and exact phase sum
            for field in ("check_ms", "test_ms", "build_ms", "observe_ms", "total_ms"):
                self.assertGreater(t[field], 0.0, f"non-positive {field} on {key}")
            phase_sum = t["check_ms"] + t["test_ms"] + t["build_ms"] + t["observe_ms"]
            self.assertLessEqual(abs(t["total_ms"] - phase_sum), 0.005, f"phase sum drift on {key}")

            if t["scenario"] in NEGATIVE_SCENARIOS:
                self.assertIsNotNone(t["neg_check_ms"], f"missing neg_check_ms on {key}")
                self.assertGreater(t["neg_check_ms"], 0.0, f"non-positive neg_check_ms on {key}")
            else:
                self.assertIsNone(t["neg_check_ms"], f"unexpected neg_check_ms on {key}")

            exp_sha = sha256_text(EXPECTED_STDOUT[t["scenario"]])
            self.assertEqual(t["output_sha256"], exp_sha, f"wrong stdout hash on {key}")
            self.assertEqual(t["clean_output_sha256"], exp_sha, f"wrong clean hash on {key}")
            self.assertTrue(t["clean_parity_exact"], f"clean_parity_exact false on {key}")

            exp_msha = v2_manifest_sha if t["scenario"] == "deployment_change" else v1_manifest_sha
            self.assertEqual(t["manifest_sha256"], exp_msha, f"wrong manifest hash on {key}")

        for lang in EXPECTED_LANGUAGES:
            for scenario in EXPECTED_SCENARIOS:
                for mode in ("cold", "warm"):
                    rows = [
                        t
                        for t in trials
                        if t["language"] == lang and t["scenario"] == scenario and t["mode"] == mode
                    ]
                    self.assertEqual(len(rows), 3)
                    s_entry = self.data["summary"][lang][scenario][mode]
                    self.assertEqual(s_entry["count"], 3)
                    self.assertTrue(s_entry["all_clean_parity_exact"])
                    self.assertEqual(s_entry["max_rss_bytes"], max(r["max_rss_bytes"] for r in rows))
                    for metric in ("total_ms", "check_ms", "test_ms", "build_ms", "observe_ms"):
                        vals = sorted(r[metric] for r in rows)
                        self.assertEqual(s_entry[metric]["min"], round(vals[0], 3))
                        self.assertEqual(s_entry[metric]["p50"], percentile(vals, 50.0))
                        self.assertEqual(s_entry[metric]["p95"], percentile(vals, 95.0))
                        self.assertEqual(s_entry[metric]["max"], round(vals[-1], 3))

    def test_evidence_table_matches_dataset(self) -> None:
        md = EVIDENCE_MD.read_text(encoding="utf-8")
        for scenario in EXPECTED_SCENARIOS:
            for mode in ("cold", "warm"):
                sl = self.data["summary"]["slime"][scenario][mode]["total_ms"]
                ru = self.data["summary"]["rust"][scenario][mode]["total_ms"]
                bl = self.data["summary"]["blood"][scenario][mode]["total_ms"]
                row = (
                    f"| `{scenario}` | {mode} | "
                    f"{sl['p50']:.1f} / {sl['p95']:.1f} | "
                    f"{ru['p50']:.1f} / {ru['p95']:.1f} | "
                    f"{bl['p50']:.1f} / {bl['p95']:.1f} |"
                )
                self.assertIn(row, md, f"evidence table row mismatch or missing: {row}")


class Q08VerifierFailClosedAdversarialTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.raw = RESULTS_JSON.read_text(encoding="utf-8")
        cls.base = json.loads(cls.raw)

    def fresh(self) -> dict:
        return copy.deepcopy(self.base)

    def assert_rejected(self, obj: dict, label: str) -> None:
        proc = write_obj_and_verify(obj)
        self.assertNotEqual(
            proc.returncode,
            0,
            msg=f"verifier FAILED to reject adversarial case [{label}]!\nstdout={proc.stdout}\nstderr={proc.stderr}",
        )

    def test_reject_premature_advantage_claim_low_rounds(self) -> None:
        d = self.fresh()
        d["advantage_claims_withheld"] = False
        d["withheld_reason"] = None
        self.assert_rejected(d, "advantage_claims_withheld=false with paired_rounds=3")

    def test_reject_premature_advantage_claim_busy_host_at_30_rounds(self) -> None:
        d = self.fresh()
        d["paired_rounds"] = 30
        d["host"]["quiet_host"] = False
        d["advantage_claims_withheld"] = False
        d["withheld_reason"] = None
        self.assert_rejected(d, "advantage_claims_withheld=false with quiet_host=false")

    def test_reject_tampered_total_ms(self) -> None:
        d = self.fresh()
        d["trials"][0]["total_ms"] = round(d["trials"][0]["total_ms"] + 50.0, 3)
        self.assert_rejected(d, "tampered total_ms inconsistent with phase sum")

    def test_reject_negative_timing(self) -> None:
        d = self.fresh()
        d["trials"][0]["check_ms"] = -1.0
        d["trials"][0]["total_ms"] = round(
            d["trials"][0]["check_ms"]
            + d["trials"][0]["test_ms"]
            + d["trials"][0]["build_ms"]
            + d["trials"][0]["observe_ms"],
            3,
        )
        self.assert_rejected(d, "negative check_ms")

    def test_reject_clean_parity_false(self) -> None:
        d = self.fresh()
        warm_idx = next(i for i, t in enumerate(d["trials"]) if t["mode"] == "warm")
        d["trials"][warm_idx]["clean_parity_exact"] = False
        self.assert_rejected(d, "clean_parity_exact=false")

    def test_reject_clean_output_sha_mismatch(self) -> None:
        d = self.fresh()
        warm_idx = next(i for i, t in enumerate(d["trials"]) if t["mode"] == "warm")
        orig = d["trials"][warm_idx]["clean_output_sha256"]
        d["trials"][warm_idx]["clean_output_sha256"] = ("0" if orig[0] != "0" else "1") + orig[1:]
        self.assert_rejected(d, "clean_output_sha256 mismatch")

    def test_reject_cross_language_output_mismatch_both_hashes_spoofed(self) -> None:
        d = self.fresh()
        bogus = sha256_text("bogus output\n")
        for t in d["trials"]:
            if t["language"] == "rust" and t["scenario"] == "private_edit":
                t["output_sha256"] = bogus
                t["clean_output_sha256"] = bogus
        self.assert_rejected(d, "rust private_edit output spoofed (output==clean==bogus)")

    def test_reject_dropped_scenario(self) -> None:
        d = self.fresh()
        dropped = "incident_repair"
        d["scenarios"] = [s for s in d["scenarios"] if s != dropped]
        d["trials"] = [t for t in d["trials"] if t["scenario"] != dropped]
        for lang in list(d["summary"].keys()):
            d["summary"][lang].pop(dropped, None)
        self.assert_rejected(d, "dropped incident_repair scenario")

    def test_reject_dropped_language(self) -> None:
        d = self.fresh()
        dropped = "blood"
        d["languages"] = [x for x in d["languages"] if x != dropped]
        d["trials"] = [t for t in d["trials"] if t["language"] != dropped]
        d["summary"].pop(dropped, None)
        self.assert_rejected(d, "dropped blood language")

    def test_reject_personal_path_leak(self) -> None:
        d = self.fresh()
        d["withheld_reason"] = "ran under /Users/alice/work on busy host"
        self.assert_rejected(d, "personal path /Users/ leaked in withheld_reason")

    def test_reject_duplicate_round_index(self) -> None:
        d = self.fresh()
        d["trials"][0]["round"] = 1
        self.assert_rejected(d, "duplicate round index (0 replaced with 1)")

    def test_reject_tampered_summary_p50(self) -> None:
        d = self.fresh()
        d["summary"]["slime"]["private_edit"]["warm"]["total_ms"]["p50"] = 1.0
        self.assert_rejected(d, "tampered summary p50")

    def test_reject_missing_negative_check_timing(self) -> None:
        d = self.fresh()
        idx = next(i for i, t in enumerate(d["trials"]) if t["scenario"] == "ownership_repair")
        d["trials"][idx]["neg_check_ms"] = None
        self.assert_rejected(d, "missing neg_check_ms on ownership_repair")

    def test_reject_tampered_source_hash(self) -> None:
        d = self.fresh()
        orig = d["source_hashes"]["slime/src/service.slime"]
        d["source_hashes"]["slime/src/service.slime"] = ("a" if orig[0] != "a" else "b") + orig[1:]
        self.assert_rejected(d, "tampered source_hashes")

    def test_reject_duplicate_json_key(self) -> None:
        needle = '"advantage_claims_withheld": true,'
        self.assertIn(needle, self.raw)
        tampered = self.raw.replace(
            needle,
            '"advantage_claims_withheld": false,\n  "advantage_claims_withheld": true,',
            1,
        )
        proc = write_and_verify(tampered)
        self.assertNotEqual(
            proc.returncode,
            0,
            msg=f"verifier FAILED to reject duplicate JSON key!\nstdout={proc.stdout}\nstderr={proc.stderr}",
        )


if __name__ == "__main__":
    unittest.main(verbosity=2)
