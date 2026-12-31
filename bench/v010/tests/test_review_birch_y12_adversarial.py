"""Blind adversarial review tests for Order Y12 (PR #556, reviewer helium-birch).

Written strictly before reading bench/v010/y12/test_y12.py.
Placed in bench/v010/tests/ so bench/v010/y12/manifest.json remains untouched.
"""
from __future__ import annotations

import copy
import hashlib
import json
from pathlib import Path
import shutil
import sys
import tempfile
import unittest

Y12_DIR = Path(__file__).resolve().parents[1] / "y12"
sys.path.insert(0, str(Y12_DIR))

import protocol  # noqa: E402
import verify_y12  # noqa: E402


def _load_baseline() -> dict:
    return json.loads((Y12_DIR / "results-macos-arm64.json").read_text(encoding="utf-8"))


def _write_temp_report(tmp: Path, obj: dict) -> Path:
    p = tmp / "report.json"
    p.write_text(json.dumps(obj), encoding="utf-8")
    return p


class Y12ReviewBirchAdversarial(unittest.TestCase):
    def test_baseline_passes_and_is_honest(self) -> None:
        res = verify_y12.verify_report_file(Y12_DIR / "results-macos-arm64.json", check_manifest=True)
        self.assertEqual(res["status"], "Y12_VERIFIED")
        self.assertFalse(res["blood_passed"])
        self.assertFalse(res["rust_passed"])
        self.assertFalse(res["adoption_gate_passed"])
        self.assertTrue(res["blood_version_skew"])

    def test_fake_external_and_skew_hiding_rejected(self) -> None:
        base = _load_baseline()
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            for field in ("blood", "rust"):
                bad = copy.deepcopy(base)
                bad["per_peer_gates"][field]["gate_passed"] = True
                with self.assertRaises(protocol.ProtocolError):
                    verify_y12.verify_report_file(_write_temp_report(tmp, bad), check_manifest=False)

            bad_overall = copy.deepcopy(base)
            bad_overall["adoption_gate_passed"] = True
            with self.assertRaises(protocol.ProtocolError):
                verify_y12.verify_report_file(_write_temp_report(tmp, bad_overall), check_manifest=False)

            # Peer gate marked passed when ext_upgrade == 0 MUST fail closed
            bad_up = copy.deepcopy(base)
            bad_up["external_switch_teams_completed"] = 1
            bad_up["external_upgrade_teams_completed"] = 0
            bad_up["per_peer_gates"]["rust"]["gate_passed"] = True
            with self.assertRaises(protocol.ProtocolError):
                protocol.evaluate_report(bad_up)

            # Bool counts rejected in evaluate_peer_gate
            with self.assertRaises(protocol.ProtocolError):
                protocol.evaluate_peer_gate("rust", [], external_teams_completed=True, upgrade_teams_completed=1)
            with self.assertRaises(protocol.ProtocolError):
                protocol.evaluate_peer_gate("rust", [], external_teams_completed=1, upgrade_teams_completed=True)

            # Hiding blood version skew
            bad_skew = copy.deepcopy(base)
            bad_skew["tools"]["blood_version_skew"] = False
            with self.assertRaises(protocol.ProtocolError):
                verify_y12.verify_report_file(_write_temp_report(tmp, bad_skew), check_manifest=False)

    def test_switching_stdout_mismatch_and_bad_timings_rejected(self) -> None:
        base = _load_baseline()
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            # expected_stdout differs from all three peers' stdout
            bad_exp = copy.deepcopy(base)
            for k in ("slime", "rust", "blood"):
                bad_exp["switching_experiment"]["peers"][k]["stdout"] = "FAKE"
                bad_exp["switching_experiment"]["peers"][k]["stdout_sha256"] = hashlib.sha256(b"FAKE").hexdigest()
            with self.assertRaises(protocol.ProtocolError):
                verify_y12.verify_report_file(_write_temp_report(tmp, bad_exp), check_manifest=False)

            # Per-peer stdout_sha256 mismatch
            bad_sha = copy.deepcopy(base)
            bad_sha["switching_experiment"]["peers"]["rust"]["stdout_sha256"] = "0" * 64
            with self.assertRaises(protocol.ProtocolError):
                verify_y12.verify_report_file(_write_temp_report(tmp, bad_sha), check_manifest=False)

            # Negative / NaN / zero / Inf runtime_p50_ms MUST fail closed
            for bad_val in (-1.0, 0.0, float("nan"), float("inf")):
                bad_t = copy.deepcopy(base)
                bad_t["switching_experiment"]["peers"]["slime"]["runtime_p50_ms"] = bad_val
                p = tmp / "bad_t.json"
                p.write_text(json.dumps(bad_t, allow_nan=True), encoding="utf-8")
                with self.assertRaises(protocol.ProtocolError):
                    verify_y12.verify_report_file(p, check_manifest=False)

            # Tampered ratio MUST fail closed
            bad_ratio = copy.deepcopy(base)
            bad_ratio["switching_experiment"]["ratios_slime_over_peer"]["rust"]["runtime_p50_ms"] = 0.01
            with self.assertRaises(protocol.ProtocolError):
                verify_y12.verify_report_file(_write_temp_report(tmp, bad_ratio), check_manifest=False)

    def test_audit_keyset_and_symlink_safety(self) -> None:
        base = _load_baseline()
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            # Replace prerequisite key Y01 with bogus key while keeping len == 18
            bad_keys = copy.deepcopy(base)
            y01_info = bad_keys["audit"]["prerequisites"].pop("Y01")
            bad_keys["audit"]["prerequisites"]["FAKE_ORDER"] = y01_info
            with self.assertRaises(protocol.ProtocolError):
                verify_y12.verify_report_file(_write_temp_report(tmp, bad_keys), check_manifest=False)

            # Traversal path on journey artifact
            bad_path = copy.deepcopy(base)
            bad_path["audit"]["journeys"]["Y02_web_app"]["path"] = "../slime/apps/slime_shop/slime.toml"
            with self.assertRaises(protocol.ProtocolError):
                verify_y12.verify_report_file(_write_temp_report(tmp, bad_path), check_manifest=False)

            # Duplicate JSON key
            raw = (Y12_DIR / "results-macos-arm64.json").read_text(encoding="utf-8")
            dup = raw.replace('"adoption_gate_passed": false,', '"adoption_gate_passed": true,\n  "adoption_gate_passed": false,', 1)
            dup_p = tmp / "dup.json"
            dup_p.write_text(dup, encoding="utf-8")
            with self.assertRaises(protocol.ProtocolError):
                verify_y12.verify_report_file(dup_p, check_manifest=False)

    def test_pii_host_paths_pooled_peer_and_loss_ownership_rejected(self) -> None:
        base = _load_baseline()
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            for leak in ("/Users/alice/x", r"C:\Users\bob\y", "dev@example.com"):
                bad = copy.deepcopy(base)
                bad["reasons_to_stay"]["rust"].append(leak)
                with self.assertRaises(protocol.ProtocolError):
                    verify_y12.verify_report_file(_write_temp_report(tmp, bad), check_manifest=False)

            bad_pool = copy.deepcopy(base)
            bad_pool["per_peer_gates"]["combined"] = bad_pool["per_peer_gates"].pop("blood")
            with self.assertRaises(protocol.ProtocolError):
                protocol.evaluate_report(bad_pool)

            bad_loss = copy.deepcopy(base)
            bad_loss["losses"][0]["owner"] = ""
            with self.assertRaises(protocol.ProtocolError):
                protocol.evaluate_report(bad_loss)

            bad_stay = copy.deepcopy(base)
            bad_stay["reasons_to_stay"]["blood"] = []
            with self.assertRaises(protocol.ProtocolError):
                protocol.evaluate_report(bad_stay)

    def test_manifest_rejects_tamper_stray_symlink_and_traversal(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            copy_dir = tmp / "y12"
            shutil.copytree(Y12_DIR, copy_dir, ignore=shutil.ignore_patterns("tests", "__pycache__"))
            self.assertEqual(protocol.verify_manifest(copy_dir)["files_verified"], 6)

            # 1-byte tamper
            sw_p = copy_dir / "SWITCHING-PROTOCOL.md"
            orig = sw_p.read_text(encoding="utf-8")
            sw_p.write_text(orig + " ", encoding="utf-8")
            with self.assertRaises(protocol.ProtocolError):
                protocol.verify_manifest(copy_dir)
            sw_p.write_text(orig, encoding="utf-8")

            # Symlink replacing valid file with identical content
            ext = tmp / "ext_proto.md"
            ext.write_text(orig, encoding="utf-8")
            sw_p.unlink()
            sw_p.symlink_to(ext)
            with self.assertRaises(protocol.ProtocolError):
                protocol.verify_manifest(copy_dir)
            sw_p.unlink()
            sw_p.write_text(orig, encoding="utf-8")

            # Stray file
            stray = copy_dir / "stray.txt"
            stray.write_text("x", encoding="utf-8")
            with self.assertRaises(protocol.ProtocolError):
                protocol.verify_manifest(copy_dir)
            stray.unlink()

            # Traversal key
            mp = copy_dir / "manifest.json"
            m = json.loads(mp.read_text(encoding="utf-8"))
            m["files"]["../escape"] = "0" * 64
            mp.write_text(json.dumps(m), encoding="utf-8")
            with self.assertRaises(protocol.ProtocolError):
                protocol.verify_manifest(copy_dir)

    def test_aggregate_win_cannot_mask_peer_failure(self) -> None:
        sub = {
            "team_id": "team-rust-01",
            "peer": "rust",
            "project_id": "svc",
            "acceptance_set_sha256": "a" * 64,
            "parity_exact": True,
            "upgrade_survived": True,
            "rollback_verified": True,
            "capabilities_matched": True,
            "correctness_failures": 1,
            "missing_capabilities": [],
            "unsupported_claims": [],
            "reasons_to_stay": ["ecosystem"],
            "losses": [],
            "runtime_ratio_slime_over_peer": 0.50,
            "workflow_ratio_slime_over_peer": 0.50,
            "shipped_bytes_ratio_slime_over_peer": 0.10,
        }
        res = protocol.evaluate_peer_gate("rust", [sub], external_teams_completed=1, upgrade_teams_completed=1)
        self.assertFalse(res["gate_passed"])


if __name__ == "__main__":
    unittest.main()
