"""Unit and negative-control tests for Q10 single-candidate HOLD verifier."""

from __future__ import annotations

import copy
import importlib.util
import pathlib
import sys
import unittest

REPO = pathlib.Path(__file__).resolve().parents[4]
VERIFY_PATH = REPO / "bench" / "v010" / "q10" / "verify_candidate.py"


def _load_verifier():
    spec = importlib.util.spec_from_file_location("q10_verify_candidate", VERIFY_PATH)
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = mod
    spec.loader.exec_module(mod)
    return mod


MOD = _load_verifier()


def _base_inputs():
    plan = MOD.loads_strict_json((REPO / MOD.DEFAULT_PLAN_REL).read_text(encoding="utf-8"))
    ledger = MOD._load_ledger(REPO, MOD.DEFAULT_LEDGER_REF)
    workflow = (REPO / MOD.DEFAULT_WORKFLOW_REL).read_text(encoding="utf-8")
    evidence = (REPO / MOD.DEFAULT_EVIDENCE_REL).read_text(encoding="utf-8")
    return plan, ledger, workflow, evidence


class Q10CandidateTests(unittest.TestCase):
    def test_live_repo_passes_as_hold(self) -> None:
        report, code = MOD.verify_candidate(REPO)
        self.assertEqual(code, 0, report["errors"])
        self.assertTrue(report["ok"])
        self.assertEqual(report["internal_decision"], "hold")
        self.assertFalse(report["publication_authorized"])
        self.assertEqual(report["summary"]["prior_orders_covered"], 176)
        self.assertEqual(report["summary"]["verified_commits"], 176)
        self.assertEqual(report["summary"]["verified_evidence"], 176)
        self.assertTrue(report["summary"]["requires_hold"])

    def test_tampered_release_claim_rejected(self) -> None:
        plan, ledger, workflow, evidence = _base_inputs()
        bad_ev = evidence.replace(
            "- **Internal decision:** **`HOLD`**",
            "- **Internal decision:** **`RELEASE`**",
            1,
        )
        self.assertNotEqual(bad_ev, evidence)
        report, code = MOD.verify_candidate(
            REPO,
            plan=plan,
            ledger=ledger,
            workflow_text=workflow,
            evidence_text=bad_ev,
            verify_swarm=False,
            scan_dirs=False,
        )
        self.assertEqual(code, 1)
        self.assertTrue(any("HOLD" in e for e in report["errors"]), report["errors"])

    def test_missing_scorecard_row_rejected(self) -> None:
        plan, ledger, workflow, evidence = _base_inputs()
        bad_ev = "\n".join(ln for ln in evidence.splitlines() if not ln.startswith("| `A42` |"))
        report, code = MOD.verify_candidate(
            REPO,
            plan=plan,
            ledger=ledger,
            workflow_text=workflow,
            evidence_text=bad_ev,
            verify_swarm=False,
            scan_dirs=False,
        )
        self.assertEqual(code, 1)
        self.assertTrue(any("A42" in e for e in report["errors"]), report["errors"])

    def test_personal_path_and_secret_leaks_rejected(self) -> None:
        plan, ledger, workflow, evidence = _base_inputs()
        for snippet, needle in (
            ("/Users/alice/slime", "personal host path"),
            ("C:\\Users\\bob\\slime", "personal host path"),
            ("ghp_1234567890abcdefghijklmnop", "secret token"),
        ):
            bad_ev = evidence + f"\nLeak test: {snippet}\n"
            report, code = MOD.verify_candidate(
                REPO,
                plan=plan,
                ledger=ledger,
                workflow_text=workflow,
                evidence_text=bad_ev,
                verify_swarm=False,
                scan_dirs=False,
            )
            self.assertEqual(code, 1, snippet)
            self.assertTrue(any(needle in e for e in report["errors"]), report["errors"])

    def test_workflow_auto_tag_trigger_rejected(self) -> None:
        plan, ledger, workflow, evidence = _base_inputs()
        bad_wf = workflow.replace(
            "on:\n  workflow_dispatch:",
            "on:\n  push:\n    tags:\n      - 'v*'\n  workflow_dispatch:",
            1,
        )
        self.assertNotEqual(bad_wf, workflow)
        report, code = MOD.verify_candidate(
            REPO,
            plan=plan,
            ledger=ledger,
            workflow_text=bad_wf,
            evidence_text=evidence,
            verify_swarm=False,
            scan_dirs=False,
        )
        self.assertEqual(code, 1)
        self.assertTrue(any("push" in e for e in report["errors"]), report["errors"])

    def test_missing_order_bad_sha_and_traversal_evidence_rejected(self) -> None:
        plan, ledger, workflow, evidence = _base_inputs()
        bad_ledger = copy.deepcopy(ledger)
        bad_ledger["accepted"].pop("B01")
        bad_ledger["accepted"]["B02"]["commit"] = "0" * 40
        bad_ledger["accepted"]["B03"]["evidence"] = "../secret.md"
        report, code = MOD.verify_candidate(
            REPO,
            plan=plan,
            ledger=bad_ledger,
            workflow_text=workflow,
            evidence_text=evidence,
            verify_swarm=False,
            scan_dirs=False,
        )
        self.assertEqual(code, 1)
        joined = "\n".join(report["errors"])
        self.assertIn("B01", joined)
        self.assertIn("B02", joined)
        self.assertIn("B03", joined)

    def test_plan_publication_authorized_true_rejected(self) -> None:
        plan, ledger, workflow, evidence = _base_inputs()
        bad_plan = copy.deepcopy(plan)
        bad_plan["publication_authorized"] = True
        bad_plan["decision"] = "release"
        report, code = MOD.verify_candidate(
            REPO,
            plan=bad_plan,
            ledger=ledger,
            workflow_text=workflow,
            evidence_text=evidence,
            verify_swarm=False,
            scan_dirs=False,
        )
        self.assertEqual(code, 1)
        joined = "\n".join(report["errors"])
        self.assertIn("publication_authorized", joined)
        self.assertIn("decision", joined)


if __name__ == "__main__":
    unittest.main()
