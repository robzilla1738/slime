"""Unit and fail-closed adversarial negative controls for Y12."""
from __future__ import annotations

import copy
import json
import os
from pathlib import Path
import shutil
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import protocol  # noqa: E402
import verify_y12  # noqa: E402


def _good_sub(peer: str = "rust", **overrides: object) -> dict[str, object]:
    base: dict[str, object] = {
        "team_id": "team-alpha-01",
        "peer": peer,
        "project_id": "order-ledger",
        "acceptance_set_sha256": "a" * 64,
        "parity_exact": True,
        "upgrade_survived": True,
        "rollback_verified": True,
        "capabilities_matched": True,
        "correctness_failures": 0,
        "missing_capabilities": [],
        "unsupported_claims": [],
        "reasons_to_stay": [f"Team knows {peer} toolchain"],
        "losses": [
            {
                "metric": "compile_ms",
                "peer": peer,
                "owner": "slime-cli-build",
                "case_id": "case-compile-01",
                "detail": "slower compile than peer",
                "measured_ratio": 1.8,
            }
        ],
        "runtime_ratio_slime_over_peer": 0.72,
        "workflow_ratio_slime_over_peer": 0.68,
        "shipped_bytes_ratio_slime_over_peer": 0.08,
    }
    base.update(overrides)
    return base


class Y12ProtocolControls(unittest.TestCase):
    def test_valid_per_peer_gate_passes_only_with_external_teams(self) -> None:
        g = protocol.evaluate_peer_gate("rust", [_good_sub("rust")], external_teams_completed=1, upgrade_teams_completed=1)
        self.assertTrue(g["gate_passed"], g["blockers"])
        g_no_ext = protocol.evaluate_peer_gate("rust", [_good_sub("rust")], external_teams_completed=0, upgrade_teams_completed=1)
        self.assertFalse(g_no_ext["gate_passed"])
        self.assertIn("missing_independent_external_team", g_no_ext["blockers"])

    def test_aggregate_win_cannot_hide_correctness_failure(self) -> None:
        sub = _good_sub("rust", runtime_ratio_slime_over_peer=0.20, workflow_ratio_slime_over_peer=0.20, correctness_failures=1)
        g = protocol.evaluate_peer_gate("rust", [sub], external_teams_completed=1, upgrade_teams_completed=1)
        self.assertFalse(g["gate_passed"])
        self.assertTrue(any("correctness_failure" in b for b in g["blockers"]))

    def test_aggregate_win_cannot_hide_missing_capability_or_unsupported_claim(self) -> None:
        s1 = _good_sub("blood", missing_capabilities=["effect_handler_resume_twice"])
        g1 = protocol.evaluate_peer_gate("blood", [s1], external_teams_completed=1, upgrade_teams_completed=1)
        self.assertFalse(g1["gate_passed"])
        self.assertTrue(any("missing_capabilities" in b for b in g1["blockers"]))
        s2 = _good_sub("blood", unsupported_claims=["beats_blood_on_rollback_cache"])
        g2 = protocol.evaluate_peer_gate("blood", [s2], external_teams_completed=1, upgrade_teams_completed=1)
        self.assertFalse(g2["gate_passed"])
        self.assertTrue(any("unsupported_claims" in b for b in g2["blockers"]))

    def test_pooled_peer_rejected(self) -> None:
        with self.assertRaises(protocol.ProtocolError) as ctx:
            protocol.validate_team_submission(_good_sub("combined"))
        self.assertEqual(ctx.exception.code, "E_POOLED_OR_UNKNOWN_PEER")

    def test_loss_requires_owner_and_case_id(self) -> None:
        bad_owner = _good_sub("rust", losses=[{"metric": "x", "peer": "rust", "owner": "", "case_id": "c1", "detail": "d", "measured_ratio": 1.2}])
        with self.assertRaises(protocol.ProtocolError) as c1:
            protocol.validate_team_submission(bad_owner)
        self.assertEqual(c1.exception.code, "E_MISSING_FIELD")
        bad_case = _good_sub("rust", losses=[{"metric": "x", "peer": "rust", "owner": "o1", "case_id": "  ", "detail": "d", "measured_ratio": 1.2}])
        with self.assertRaises(protocol.ProtocolError) as c2:
            protocol.validate_team_submission(bad_case)
        self.assertEqual(c2.exception.code, "E_MISSING_FIELD")

    def test_empty_stay_reasons_rejected(self) -> None:
        with self.assertRaises(protocol.ProtocolError) as ctx:
            protocol.validate_team_submission(_good_sub("blood", reasons_to_stay=[]))
        self.assertEqual(ctx.exception.code, "E_EMPTY_STAY_REASONS")

    def test_pii_and_host_paths_rejected(self) -> None:
        for bad in (
            _good_sub("rust", team_id="alice@example.com"),
            _good_sub("rust", reasons_to_stay=["/Users/alice/project"]),
            _good_sub("rust", reasons_to_stay=["/home/bob/project"]),
            _good_sub("rust", reasons_to_stay=["C:\\Users\\eve\\proj"]),
        ):
            with self.assertRaises(protocol.ProtocolError):
                protocol.validate_team_submission(bad)

    def test_duplicate_json_key_rejected(self) -> None:
        with self.assertRaises(protocol.ProtocolError) as ctx:
            protocol.loads_strict_json('{"a": 1, "a": 2}')
        self.assertEqual(ctx.exception.code, "E_DUPLICATE_KEY")

    def test_fake_external_claim_rejected(self) -> None:
        res_path = Path(__file__).resolve().parent / "results-macos-arm64.json"
        if not res_path.is_file():
            self.skipTest("results-macos-arm64.json not generated yet")
        rep = json.loads(res_path.read_text(encoding="utf-8"))
        bad = copy.deepcopy(rep)
        bad["adoption_gate_passed"] = True
        with self.assertRaises(protocol.ProtocolError) as ctx:
            protocol.evaluate_report(bad)
        self.assertEqual(ctx.exception.code, "E_FAKE_EXTERNAL_CLAIM")

    def test_parity_mismatch_rejected(self) -> None:
        res_path = Path(__file__).resolve().parent / "results-macos-arm64.json"
        if not res_path.is_file():
            self.skipTest("results-macos-arm64.json not generated yet")
        with tempfile.TemporaryDirectory() as td:
            bad = json.loads(res_path.read_text(encoding="utf-8"))
            bad["switching_experiment"]["peers"]["rust"]["stdout"] = "tampered"
            p = Path(td) / "bad.json"
            p.write_text(json.dumps(bad), encoding="utf-8")
            with self.assertRaises(protocol.ProtocolError) as ctx:
                verify_y12.verify_report_file(p, check_manifest=False)
            self.assertEqual(ctx.exception.code, "E_PARITY_MISMATCH")

    def test_manifest_symlink_stray_and_traversal_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            base = Path(td) / "kit"
            base.mkdir()
            f = base / "a.txt"
            f.write_text("hello", encoding="utf-8")
            m = {"schema": "slime.y12.manifest.v1", "files": {"a.txt": protocol.sha256_file(f)}}
            (base / "manifest.json").write_text(json.dumps(m), encoding="utf-8")
            self.assertEqual(protocol.verify_manifest(base)["files_verified"], 1)

            # Stray file
            (base / "stray.txt").write_text("x", encoding="utf-8")
            with self.assertRaises(protocol.ProtocolError) as c1:
                protocol.verify_manifest(base)
            self.assertEqual(c1.exception.code, "E_MANIFEST_FILE_SET")
            (base / "stray.txt").unlink()

            # Symlink pointing outside with identical contents
            ext = Path(td) / "outside.txt"
            ext.write_text("hello", encoding="utf-8")
            f.unlink()
            os.symlink(ext, f)
            with self.assertRaises(protocol.ProtocolError) as c2:
                protocol.verify_manifest(base)
            self.assertEqual(c2.exception.code, "E_SYMLINK_REJECTED")
            f.unlink()
            f.write_text("hello", encoding="utf-8")

            # Traversal key
            bad_m = {"schema": "slime.y12.manifest.v1", "files": {"../outside.txt": protocol.sha256_file(ext)}}
            (base / "manifest.json").write_text(json.dumps(bad_m), encoding="utf-8")
            with self.assertRaises(protocol.ProtocolError) as c3:
                protocol.verify_manifest(base)
            self.assertEqual(c3.exception.code, "E_INVALID_PATH")

    def test_round2_verifier_and_protocol_hardening(self) -> None:
        # Reject bare NaN/Infinity JSON constants.
        for raw in ('{"x": NaN}', '{"x": Infinity}', '{"x": -Infinity}'):
            with self.assertRaises(protocol.ProtocolError) as ctx:
                protocol.loads_strict_json(raw)
            self.assertEqual(ctx.exception.code, "E_INVALID_JSON")
        # Reject boolean counts in evaluate_peer_gate.
        with self.assertRaises(protocol.ProtocolError) as ctx:
            protocol.evaluate_peer_gate("rust", [_good_sub("rust")], external_teams_completed=True, upgrade_teams_completed=1)
        self.assertEqual(ctx.exception.code, "E_INVALID_INT")

        res_path = Path(__file__).resolve().parent / "results-macos-arm64.json"
        if not res_path.is_file():
            self.skipTest("results-macos-arm64.json not generated yet")
        base = json.loads(res_path.read_text(encoding="utf-8"))

        # Reject fake per-peer pass when ext_upgrade == 0.
        bad_up = copy.deepcopy(base)
        bad_up["external_switch_teams_completed"] = 1
        bad_up["external_upgrade_teams_completed"] = 0
        bad_up["per_peer_gates"]["rust"]["gate_passed"] = True
        with self.assertRaises(protocol.ProtocolError) as ctx:
            protocol.evaluate_report(bad_up)
        self.assertEqual(ctx.exception.code, "E_FAKE_EXTERNAL_CLAIM")

        with tempfile.TemporaryDirectory() as td:
            def check_bad(mut, expected_code: str) -> None:
                cand = copy.deepcopy(base)
                mut(cand)
                p = Path(td) / "cand.json"
                p.write_text(json.dumps(cand), encoding="utf-8")
                with self.assertRaises(protocol.ProtocolError) as c:
                    verify_y12.verify_report_file(p, check_manifest=False)
                self.assertEqual(c.exception.code, expected_code)

            # All 3 peers FAKE stdout != expected_stdout.
            def all_fake(c):
                for k in ("slime", "rust", "blood"):
                    c["switching_experiment"]["peers"][k]["stdout"] = "FAKE"
            check_bad(all_fake, "E_PARITY_MISMATCH")

            # Tampered peer stdout_sha256.
            check_bad(lambda c: c["switching_experiment"]["peers"]["rust"].__setitem__("stdout_sha256", "0" * 64), "E_BAD_SHA256")
            # Negative / zero timing.
            check_bad(lambda c: c["switching_experiment"]["peers"]["slime"].__setitem__("compile_ms", -1.0), "E_INVALID_FLOAT")
            check_bad(lambda c: c["switching_experiment"]["peers"]["slime"].__setitem__("binary_bytes", 0), "E_INVALID_INT")
            # Tampered ratio.
            check_bad(lambda c: c["switching_experiment"]["ratios_slime_over_peer"]["rust"].__setitem__("compile_ms", 0.5), "E_RATIO_MISMATCH")
            # Substituted prerequisite keyset.
            def bad_prereq(c):
                c["audit"]["prerequisites"]["FAKE_ORDER"] = c["audit"]["prerequisites"].pop("Y01")
            check_bad(bad_prereq, "E_PREREQ_KEYSET")
            # Traversal audit path.
            check_bad(lambda c: c["audit"]["prerequisites"]["Y01"].__setitem__("path", "../README.md"), "E_INVALID_PATH")
            # Truthy non-bool rollback_exact_bytes.
            check_bad(lambda c: c["upgrade_survival"].__setitem__("rollback_exact_bytes", 1), "E_UPGRADE_SURVIVAL")


if __name__ == "__main__":
    unittest.main()
