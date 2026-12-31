#!/usr/bin/env python3
"""Unit and adversarial negative-control tests for Z06 Moonshot suite."""

from __future__ import annotations

import copy
import json
import shutil
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
if str(HERE) not in sys.path:
    sys.path.insert(0, str(HERE))

from protocol import ProtocolError, loads_strict_json, validate_report
from verify_moonshot import REPO_ROOT, verify_directory


def load_fixture() -> tuple[dict, list[dict]]:
    plan = json.loads((REPO_ROOT / "docs/v0.1.0/plan.json").read_text(encoding="utf-8"))
    report = json.loads((HERE / "results-macos-arm64.json").read_text(encoding="utf-8"))
    return report, plan["gates"]


class TestMoonshotProtocol(unittest.TestCase):
    def test_live_directory_verifies_cleanly(self) -> None:
        res = verify_directory(HERE, REPO_ROOT, check_git=True)
        self.assertEqual(res["total_rows"], 45)
        self.assertEqual(res["met"], 0)
        self.assertFalse(res["overall_moonshot_column_passed"])
        self.assertFalse(res["owner_decision_approved"])

    def test_dropped_or_renamed_row_fails(self) -> None:
        rep, gates = load_fixture()
        rep_drop = copy.deepcopy(rep)
        rep_drop["rows"].pop()
        with self.assertRaises(ProtocolError):
            validate_report(rep_drop, gates)

        rep_ren = copy.deepcopy(rep)
        rep_ren["rows"][0]["id"] = "A99"
        with self.assertRaises(ProtocolError):
            validate_report(rep_ren, gates)

    def test_relabelled_moonshot_or_required_fails(self) -> None:
        rep, gates = load_fixture()
        rep["rows"][0]["moonshot"] += " (weakened)"
        with self.assertRaises(ProtocolError):
            validate_report(rep, gates)

        rep2, _ = load_fixture()
        rep2["rows"][5]["required"] = "nerfed"
        with self.assertRaises(ProtocolError):
            validate_report(rep2, gates)

    def test_fake_met_or_overall_pass_or_owner_approval_fails(self) -> None:
        rep, gates = load_fixture()
        rep["rows"][0]["status"] = "met"
        with self.assertRaises(ProtocolError):
            validate_report(rep, gates)

        rep2, _ = load_fixture()
        rep2["overall_moonshot_column_passed"] = True
        with self.assertRaises(ProtocolError):
            validate_report(rep2, gates)

        rep3, _ = load_fixture()
        rep3["owner_decision_approved"] = True
        with self.assertRaises(ProtocolError):
            validate_report(rep3, gates)

    def test_duplicate_agent_cannot_satisfy_three_attempts(self) -> None:
        rep, gates = load_fixture()
        row = next(r for r in rep["rows"] if len(r["attempts"]) >= 2)
        row["attempts"] = [copy.deepcopy(row["attempts"][0]) for _ in range(3)]
        row["distinct_attempt_agents"] = 3
        row["dedicated_three_attempts_complete"] = True
        with self.assertRaises(ProtocolError):
            validate_report(rep, gates)

    def test_missing_attempts_zero_and_dup_linked_orders_rejected(self) -> None:
        rep, gates = load_fixture()
        rep["rows"][0]["missing_attempts_count"] = 0
        with self.assertRaises(ProtocolError):
            validate_report(rep, gates)

        rep2, _ = load_fixture()
        lo = rep2["rows"][0]["linked_orders"]
        rep2["rows"][0]["linked_orders"] = [lo[0], lo[0]] + lo[1:]
        with self.assertRaises(ProtocolError):
            validate_report(rep2, gates)

        rep3, _ = load_fixture()
        rep3["rows"][0]["accepted_order_count"] = len(rep3["rows"][0]["linked_orders"]) + 1
        with self.assertRaises(ProtocolError):
            validate_report(rep3, gates)

    def test_rollup_mismatch_and_bool_int_rejected(self) -> None:
        rep, gates = load_fixture()
        rep["summary"]["met"] = 1
        with self.assertRaises(ProtocolError):
            validate_report(rep, gates)

        rep2, _ = load_fixture()
        rep2["summary"]["met"] = False
        with self.assertRaises(ProtocolError):
            validate_report(rep2, gates)

    def test_strict_json_rejects_duplicates_and_non_finite(self) -> None:
        with self.assertRaises(ProtocolError):
            loads_strict_json('{"a": 1, "a": 2}')
        with self.assertRaises(ProtocolError):
            loads_strict_json('{"x": NaN}')
        with self.assertRaises(ProtocolError):
            loads_strict_json('{"x": Infinity}')

    def test_pii_secrets_and_traversal_rejected(self) -> None:
        for bad in (
            "/Users/alice/slime",
            "C:\\Users\\alice\\slime",
            "ghp_1234567890abcdefghij12345",
            "owner@example.com",
        ):
            rep, gates = load_fixture()
            rep["rows"][0]["explained_limit"] = bad
            with self.assertRaises(ProtocolError):
                validate_report(rep, gates)

        rep_tr, gates = load_fixture()
        rep_tr["rows"][0]["evidence_paths"] = ["../secret.md"]
        with self.assertRaises(ProtocolError):
            validate_report(rep_tr, gates)

    def test_manifest_tamper_stray_file_and_missing_dossier_row_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            dst = Path(td) / "moonshot"
            shutil.copytree(HERE, dst, ignore=shutil.ignore_patterns("__pycache__", "*.pyc"))
            # Stray file
            (dst / "stray.txt").write_text("oops", encoding="utf-8")
            with self.assertRaises(ProtocolError):
                verify_directory(dst, REPO_ROOT, check_git=False)
            (dst / "stray.txt").unlink()

            # Tampered artifact
            dossier = dst / "OWNER-DECISION-DOSSIER.md"
            dossier.write_text(dossier.read_text(encoding="utf-8") + "\n", encoding="utf-8")
            with self.assertRaises(ProtocolError):
                verify_directory(dst, REPO_ROOT, check_git=False)

    def test_fake_git_commit_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            dst = Path(td) / "moonshot"
            shutil.copytree(HERE, dst, ignore=shutil.ignore_patterns("__pycache__", "*.pyc"))
            rp = dst / "results-macos-arm64.json"
            data = json.loads(rp.read_text(encoding="utf-8"))
            data["rows"][0]["measured_commit"] = "0" * 40
            rp.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")
            mp = dst / "manifest.json"
            man = json.loads(mp.read_text(encoding="utf-8"))
            import hashlib

            man["files"]["results-macos-arm64.json"] = hashlib.sha256(rp.read_bytes()).hexdigest()
            mp.write_text(json.dumps(man, indent=2, sort_keys=True) + "\n", encoding="utf-8")
            with self.assertRaises(ProtocolError):
                verify_directory(dst, REPO_ROOT, check_git=True)

    def test_trailing_newline_sha_lowercase_pii_symlink_pyc_and_dossier_spoof_rejected(self) -> None:
        import hashlib
        import os

        # Trailing newline on 40-hex commit SHA
        rep, gates = load_fixture()
        rep["rows"][0]["measured_commit"] = "a" * 40 + "\n"
        with self.assertRaises(ProtocolError):
            validate_report(rep, gates)

        # Lowercase PII paths
        for bad in ("c:\\users\\alice\\work", "c:/users/alice/work", "/users/alice/work"):
            rep_p, _ = load_fixture()
            rep_p["rows"][0]["explained_limit"] = bad
            with self.assertRaises(ProtocolError):
                validate_report(rep_p, gates)

        # Symlinked *.pyc inside moonshot dir
        with tempfile.TemporaryDirectory() as td:
            dst = Path(td) / "moonshot"
            shutil.copytree(HERE, dst, ignore=shutil.ignore_patterns("__pycache__", "*.pyc"))
            os.symlink("/etc/hosts", dst / "evil.pyc")
            with self.assertRaises(ProtocolError):
                verify_directory(dst, REPO_ROOT, check_git=False)

        # Spoofed status in OWNER-DECISION-DOSSIER.md even with refreshed manifest.json
        with tempfile.TemporaryDirectory() as td:
            dst = Path(td) / "moonshot"
            shutil.copytree(HERE, dst, ignore=shutil.ignore_patterns("__pycache__", "*.pyc"))
            dp = dst / "OWNER-DECISION-DOSSIER.md"
            txt = dp.read_text(encoding="utf-8")
            spoofed = txt.replace("| A25 | Reason to switch | `not_met` |", "| A25 | Reason to switch | `met` |", 1)
            self.assertNotEqual(txt, spoofed)
            dp.write_text(spoofed, encoding="utf-8")
            mp = dst / "manifest.json"
            man = json.loads(mp.read_text(encoding="utf-8"))
            man["files"]["OWNER-DECISION-DOSSIER.md"] = hashlib.sha256(dp.read_bytes()).hexdigest()
            mp.write_text(json.dumps(man, indent=2, sort_keys=True) + "\n", encoding="utf-8")
            with self.assertRaises(ProtocolError):
                verify_directory(dst, REPO_ROOT, check_git=False)


if __name__ == "__main__":
    unittest.main()
