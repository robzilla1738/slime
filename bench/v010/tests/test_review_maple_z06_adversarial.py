#!/usr/bin/env python3
"""Blind adversarial review tests for Z06 (helium-maple).

Written prior to reading bench/v010/moonshot/test_moonshot.py.
Covers anti-gaming, verbatim plan.json integrity, strict JSON, path/PII
hardening, manifest/symlink/commit verification, and dossier consistency.
"""

from __future__ import annotations

import copy
import hashlib
import json
import re
import shutil
import sys
import tempfile
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[3]
MOONSHOT_DIR = REPO_ROOT / "bench/v010/moonshot"
sys.path.insert(0, str(MOONSHOT_DIR))

import protocol  # noqa: E402
import verify_moonshot  # noqa: E402


def _sha256(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def _refresh_manifest(target_dir: Path) -> None:
    files = {}
    for p in sorted(target_dir.iterdir()):
        if p.name in ("manifest.json", "__pycache__") or p.name.endswith(".pyc"):
            continue
        if p.is_symlink() or not p.is_file():
            continue
        files[p.name] = _sha256(p)
    (target_dir / "manifest.json").write_text(
        json.dumps({"schema": "slime.moonshot.manifest.v1", "files": files}, indent=2, sort_keys=True) + "\n",
        encoding="utf-8",
    )


class TestReviewMapleZ06Adversarial(unittest.TestCase):
    def setUp(self) -> None:
        self.plan = json.loads((REPO_ROOT / "docs/v0.1.0/plan.json").read_text(encoding="utf-8"))
        self.plan_gates = self.plan["gates"]
        self.report_raw = (MOONSHOT_DIR / "results-macos-arm64.json").read_text(encoding="utf-8")
        self.report = protocol.loads_strict_json(self.report_raw)
        self.dossier = (MOONSHOT_DIR / "OWNER-DECISION-DOSSIER.md").read_text(encoding="utf-8")

    def _clone_report(self) -> dict:
        return copy.deepcopy(self.report)

    def _recompute_summary(self, rep: dict) -> None:
        rows = rep["rows"]
        rep["summary"] = {
            "total_rows": len(rows),
            "met": sum(1 for r in rows if r["status"] == "met"),
            "partial": sum(1 for r in rows if r["status"] == "partial"),
            "not_met": sum(1 for r in rows if r["status"] == "not_met"),
            "blocked_external": sum(1 for r in rows if r["status"] == "blocked_external"),
            "owner_decision_required": sum(1 for r in rows if r["external_decision_required"]),
            "rows_with_three_distinct_linked_agents": sum(1 for r in rows if r["distinct_attempt_agents"] >= 3),
            "rows_dedicated_three_attempts_complete": sum(1 for r in rows if r["dedicated_three_attempts_complete"]),
        }

    def test_adv_live_report_and_dossier_exact_match(self) -> None:
        res = verify_moonshot.verify_directory(MOONSHOT_DIR, REPO_ROOT, check_git=True)
        self.assertEqual(res["total_rows"], 45)
        self.assertEqual(res["met"], 0)
        self.assertEqual(res["not_met"], 1)
        self.assertEqual(res["blocked_external"], 9)
        self.assertEqual(res["partial"], 35)
        self.assertEqual(res["rows_dedicated_three_attempts_complete"], 0)
        self.assertIs(res["overall_moonshot_column_passed"], False)
        self.assertIs(res["owner_decision_approved"], False)
        self.assertIsNone(re.search(r"rcourson|/Users/|/home/", self.report_raw, re.IGNORECASE))

        # Verify every single dossier table row agrees with JSON row metadata.
        by_id = {r["id"]: r for r in self.report["rows"]}
        self.assertEqual(set(by_id.keys()), {g["id"] for g in self.plan_gates})
        self.assertEqual(by_id["A25"]["status"], "not_met")
        matched_rows = set()
        for line in self.dossier.splitlines():
            if not line.startswith("| A"):
                continue
            cols = [c.strip() for c in line.strip("|").split("|")]
            gid, metric, status, acc_prov, distinct_agents, commit = cols[:6]
            row = by_id[gid]
            self.assertEqual(metric, row["metric"], gid)
            self.assertEqual(status, f"`{row['status']}`", gid)
            self.assertEqual(acc_prov, f"{row['accepted_order_count']}/{row['provisional_order_count']}", gid)
            self.assertEqual(int(distinct_agents), row["distinct_attempt_agents"], gid)
            self.assertEqual(commit, f"`{row['measured_commit'][:8]}`", gid)
            matched_rows.add(gid)
        self.assertEqual(matched_rows, set(by_id.keys()))

    def test_adv_verbatim_plan_drop_rename_duplicate_relabel(self) -> None:
        # Drop last row.
        rep = self._clone_report()
        rep["rows"].pop()
        self._recompute_summary(rep)
        with self.assertRaises(protocol.ProtocolError):
            protocol.validate_report(rep, self.plan_gates)

        # Duplicate row.
        rep = self._clone_report()
        rep["rows"].append(copy.deepcopy(rep["rows"][0]))
        with self.assertRaises(protocol.ProtocolError):
            protocol.validate_report(rep, self.plan_gates)

        # Rename row ID.
        rep = self._clone_report()
        rep["rows"][0]["id"] = "A99"
        with self.assertRaises(protocol.ProtocolError):
            protocol.validate_report(rep, self.plan_gates)

        # Subtle drift in metric, required, moonshot.
        for field in ("metric", "required", "moonshot"):
            rep = self._clone_report()
            rep["rows"][0][field] = rep["rows"][0][field] + " "
            with self.assertRaises(protocol.ProtocolError, msg=f"field={field}"):
                protocol.validate_report(rep, self.plan_gates)

    def test_adv_anti_gaming_flags_agents_and_rollups(self) -> None:
        # owner_decision_approved spoofing.
        for bad_val in (True, 1, "false", None):
            rep = self._clone_report()
            rep["owner_decision_approved"] = bad_val
            with self.assertRaises(protocol.ProtocolError):
                protocol.validate_report(rep, self.plan_gates)

        # overall_moonshot_column_passed spoofing.
        for bad_val in (True, 1, "false"):
            rep = self._clone_report()
            rep["overall_moonshot_column_passed"] = bad_val
            with self.assertRaises(protocol.ProtocolError):
                protocol.validate_report(rep, self.plan_gates)

        # Spoofed "met" while unverified / external / blocked.
        for patch in (
            {"status": "met", "independent_verified": False, "external_decision_required": False, "owner_blockers": []},
            {"status": "met", "independent_verified": True, "external_decision_required": True, "owner_blockers": []},
            {"status": "met", "independent_verified": True, "external_decision_required": False, "owner_blockers": ["open"]},
        ):
            rep = self._clone_report()
            rep["rows"][0].update(patch)
            self._recompute_summary(rep)
            with self.assertRaises(protocol.ProtocolError):
                protocol.validate_report(rep, self.plan_gates)

        # Non-met row dropping external_decision_required or owner_blockers.
        for patch in ({"external_decision_required": False}, {"owner_blockers": []}):
            rep = self._clone_report()
            rep["rows"][0].update(patch)
            self._recompute_summary(rep)
            with self.assertRaises(protocol.ProtocolError):
                protocol.validate_report(rep, self.plan_gates)

        # Dedicated 3 attempts spoofing with <3 distinct agents or missing_attempts_count==0.
        rep = self._clone_report()
        r = rep["rows"][0]
        r["attempts"] = [copy.deepcopy(r["attempts"][0]) for _ in range(3)]
        r["distinct_attempt_agents"] = 3
        self._recompute_summary(rep)
        with self.assertRaises(protocol.ProtocolError):
            protocol.validate_report(rep, self.plan_gates)

        rep = self._clone_report()
        r = rep["rows"][0]
        r["attempts"] = [copy.deepcopy(r["attempts"][0]) for _ in range(3)]
        r["distinct_attempt_agents"] = 1
        r["dedicated_three_attempts_complete"] = True
        self._recompute_summary(rep)
        with self.assertRaises(protocol.ProtocolError):
            protocol.validate_report(rep, self.plan_gates)

        rep = self._clone_report()
        rep["rows"][0]["missing_attempts_count"] = 0
        with self.assertRaises(protocol.ProtocolError):
            protocol.validate_report(rep, self.plan_gates)

        # Duplicate linked_orders and accepted+provisional overflow.
        rep = self._clone_report()
        rep["rows"][0]["linked_orders"].append(rep["rows"][0]["linked_orders"][0])
        with self.assertRaises(protocol.ProtocolError):
            protocol.validate_report(rep, self.plan_gates)

        rep = self._clone_report()
        rep["rows"][0]["accepted_order_count"] = len(rep["rows"][0]["linked_orders"])
        rep["rows"][0]["provisional_order_count"] = 1
        with self.assertRaises(protocol.ProtocolError):
            protocol.validate_report(rep, self.plan_gates)

        # Bool disguised as int in row and summary fields.
        rep = self._clone_report()
        rep["rows"][0]["missing_attempts_count"] = True
        with self.assertRaises(protocol.ProtocolError):
            protocol.validate_report(rep, self.plan_gates)

        rep = self._clone_report()
        rep["summary"]["met"] = False
        with self.assertRaises(protocol.ProtocolError):
            protocol.validate_report(rep, self.plan_gates)

        # Tampered rollup count.
        rep = self._clone_report()
        rep["summary"]["partial"] -= 1
        with self.assertRaises(protocol.ProtocolError):
            protocol.validate_report(rep, self.plan_gates)

        # Trailing newline in 40-hex commit SHA must fail closed.
        rep = self._clone_report()
        rep["rows"][0]["measured_commit"] = "a" * 40 + "\n"
        with self.assertRaises(protocol.ProtocolError):
            protocol.validate_report(rep, self.plan_gates)

    def test_adv_strict_json_pii_and_paths(self) -> None:
        for bad in (
            '{"a": 1, "a": 2}',
            '{"nested": {"k": 1, "k": 1}}',
            '{"x": NaN}',
            '{"x": Infinity}',
            '{"x": -Infinity}',
        ):
            with self.assertRaises(protocol.ProtocolError, msg=bad):
                protocol.loads_strict_json(bad)

        for secret in (
            "/Users/alice/work",
            "/home/bob/work",
            "C:\\Users\\alice\\work",
            "C:/Users/alice/work",
            "c:\\users\\alice\\work",
            "ghp_" + "a" * 20,
            "github_pat_" + "b" * 20,
            "sk-" + "c" * 20,
            "AKIA" + "0" * 16,
            "person@example.com",
        ):
            rep = self._clone_report()
            rep["rows"][0]["best_result"] = f"leak {secret}"
            with self.assertRaises(protocol.ProtocolError, msg=f"secret={secret}"):
                protocol.validate_report(rep, self.plan_gates)

        # PII in JSON dict key must also be rejected.
        rep = self._clone_report()
        rep["/Users/alice"] = "ok"
        with self.assertRaises(protocol.ProtocolError):
            protocol.validate_report(rep, self.plan_gates)

        for bad_path in ("../escape", "a/../../b", "/abs/path", "~/home", "a\\b", ".", "..", ""):
            with self.assertRaises(protocol.ProtocolError, msg=f"path={bad_path!r}"):
                protocol.check_safe_rel_path(bad_path, "test")

    def test_adv_verify_directory_tamper_symlink_and_fake_commit(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            work = Path(td) / "moonshot"
            shutil.copytree(MOONSHOT_DIR, work)

            # Baseline copy passes.
            verify_moonshot.verify_directory(work, REPO_ROOT, check_git=True)

            # Stray file fails.
            stray = work / "extra.txt"
            stray.write_text("stray", encoding="utf-8")
            with self.assertRaises(protocol.ProtocolError):
                verify_moonshot.verify_directory(work, REPO_ROOT, check_git=False)
            stray.unlink()

            # Tampered deliverable fails manifest digest.
            orig_dossier = (work / "OWNER-DECISION-DOSSIER.md").read_text(encoding="utf-8")
            (work / "OWNER-DECISION-DOSSIER.md").write_text(orig_dossier + " ", encoding="utf-8")
            with self.assertRaises(protocol.ProtocolError):
                verify_moonshot.verify_directory(work, REPO_ROOT, check_git=False)
            (work / "OWNER-DECISION-DOSSIER.md").write_text(orig_dossier, encoding="utf-8")

            # Symlinked manifest fails.
            real_manifest = work / "manifest.real.json"
            (work / "manifest.json").rename(real_manifest)
            (work / "manifest.json").symlink_to(real_manifest)
            with self.assertRaises(protocol.ProtocolError):
                verify_moonshot.verify_directory(work, REPO_ROOT, check_git=False)
            (work / "manifest.json").unlink()
            real_manifest.rename(work / "manifest.json")

            # Fake 40-hex commit SHA fails even with refreshed manifest.
            rep = protocol.loads_strict_json((work / "results-macos-arm64.json").read_text(encoding="utf-8"))
            rep["rows"][0]["measured_commit"] = "0" * 40
            (work / "results-macos-arm64.json").write_text(json.dumps(rep), encoding="utf-8")
            _refresh_manifest(work)
            with self.assertRaises(protocol.ProtocolError):
                verify_moonshot.verify_directory(work, REPO_ROOT, check_git=True)

            # Symlinked evidence file inside fake repo fails.
            fake_repo = Path(td) / "repo"
            (fake_repo / "docs/v0.1.0").mkdir(parents=True)
            shutil.copy(REPO_ROOT / "docs/v0.1.0/plan.json", fake_repo / "docs/v0.1.0/plan.json")
            target_file = Path(td) / "outside.md"
            target_file.write_text("outside", encoding="utf-8")
            (fake_repo / "docs/v0.1.0/SCORECARD.md").symlink_to(target_file)
            rep = self._clone_report()
            rep["rows"][0]["evidence_paths"] = ["docs/v0.1.0/SCORECARD.md"]
            (work / "results-macos-arm64.json").write_text(json.dumps(rep), encoding="utf-8")
            _refresh_manifest(work)
            with self.assertRaises(protocol.ProtocolError):
                verify_moonshot.verify_directory(work, fake_repo, check_git=False)

            # Dossier missing A25 row fails even with refreshed manifest.
            (work / "results-macos-arm64.json").write_text(self.report_raw, encoding="utf-8")
            dropped_dossier = "\n".join(ln for ln in orig_dossier.splitlines() if not ln.startswith("| A25 |"))
            (work / "OWNER-DECISION-DOSSIER.md").write_text(dropped_dossier, encoding="utf-8")
            _refresh_manifest(work)
            with self.assertRaises(protocol.ProtocolError):
                verify_moonshot.verify_directory(work, REPO_ROOT, check_git=False)

            # Dossier flipping owner_decision_approved to true fails even with refreshed manifest.
            flipped_dossier = orig_dossier.replace("`owner_decision_approved`:** `false`", "`owner_decision_approved`:** `true`")
            (work / "OWNER-DECISION-DOSSIER.md").write_text(flipped_dossier, encoding="utf-8")
            _refresh_manifest(work)
            with self.assertRaises(protocol.ProtocolError):
                verify_moonshot.verify_directory(work, REPO_ROOT, check_git=False)

            # Dossier contradicting results-macos-arm64.json (A25 not_met -> met) must fail even with refreshed manifest.
            spoofed_dossier = orig_dossier.replace("| A25 | Reason to switch | `not_met` |", "| A25 | Reason to switch | `met` |")
            self.assertNotEqual(spoofed_dossier, orig_dossier)
            (work / "OWNER-DECISION-DOSSIER.md").write_text(spoofed_dossier, encoding="utf-8")
            _refresh_manifest(work)
            with self.assertRaises(protocol.ProtocolError):
                verify_moonshot.verify_directory(work, REPO_ROOT, check_git=False)
            (work / "OWNER-DECISION-DOSSIER.md").write_text(orig_dossier, encoding="utf-8")
            _refresh_manifest(work)

            # Symlink disguised with .pyc suffix inside moonshot dir must fail closed.
            evil_pyc = work / "evil.pyc"
            evil_pyc.symlink_to(target_file)
            with self.assertRaises(protocol.ProtocolError):
                verify_moonshot.verify_directory(work, REPO_ROOT, check_git=False)
            evil_pyc.unlink()


if __name__ == "__main__":
    unittest.main()
