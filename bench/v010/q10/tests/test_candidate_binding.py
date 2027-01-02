"""Cross-check the Q10 report against the selected source and order records."""

import subprocess
import unittest

from test_q10_candidate import MOD, REPO, _base_inputs


class CandidateBindingTests(unittest.TestCase):
    def setUp(self):
        self.plan, self.ledger, self.workflow, self.evidence = _base_inputs()

    def reject(self, expected):
        report, code = MOD.verify_candidate(
            REPO, plan=self.plan, ledger=self.ledger,
            workflow_text=self.workflow, evidence_text=self.evidence,
            verify_swarm=False, scan_dirs=False,
        )
        self.assertEqual(code, 1)
        self.assertEqual(report["internal_decision"], "hold")
        self.assertIn(expected, " ".join(report["errors"]))

    def test_evidence_belongs_to_the_claimed_order(self):
        orders = self.ledger["accepted"]
        orders["B01"]["evidence"] = orders["B02"]["evidence"]
        self.reject("B01")

    def test_unrelated_existing_commit_is_not_proof(self):
        self.ledger["accepted"]["B01"]["commit"] = subprocess.check_output(
            ["git", "rev-parse", MOD.DEFAULT_LEDGER_REF], cwd=REPO, text=True,
        ).strip()
        self.reject("B01")

    def test_conflicting_decision_is_rejected(self):
        self.evidence += "\n- **Internal decision:** **RELEASE**\n"
        self.reject("decision")

    def test_gate_totals_must_match_ledger(self):
        self.evidence = self.evidence.replace("176 (94/82/56)", "176 (176/0/0)")
        self.reject("A01")

    def test_author_cannot_be_reviewer(self):
        order = self.ledger["accepted"]["B01"]
        order["reviewer"] = order["author"]
        self.reject("B01")

    def test_order_counts_cannot_qualify_a_gate(self):
        self.evidence = self.evidence.replace("| OPEN |", "| QUALIFIED |", 1)
        self.reject("OPEN")

    def test_existing_ancestor_without_order_evidence(self):
        self.ledger["accepted"]["B01"]["commit"] = subprocess.check_output(
            ["git", "rev-parse", MOD.BASELINE_REF], cwd=REPO, text=True,
        ).strip()
        self.reject("B01")

    def test_missed_target_needs_two_independent_reviews(self):
        oid, record = next((k, v) for k, v in self.ledger["provisional"].items() if v.get("missed"))
        record["second"] = record["reviewer"]
        self.reject(oid)

    def test_pinned_audit_rejects_unrelated_source_history(self):
        self.assertTrue(MOD.check_source(REPO, MOD.LEDGER_SHA))

    def test_conflicting_publication_flag(self):
        self.evidence += "\n- **Publication authorized:** true\n"
        self.reject("Publication authorized")

    def test_conflicting_source_pin(self):
        self.evidence += f"\n- **Candidate base revision:** `{MOD.LEDGER_SHA}`\n"
        self.reject("Candidate base revision")

    def test_missing_ledger_reports_hold_as_json(self):
        for ref in ("HEAD", "no-such-ledger-ref"):
            report, code = MOD.verify_candidate(REPO, ledger_ref=ref, verify_swarm=False)
            self.assertEqual(code, 1)
            self.assertEqual(report["internal_decision"], "hold")
            self.assertFalse(report["publication_authorized"])
            self.assertTrue(any("ledger" in e for e in report["errors"]))
