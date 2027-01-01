"""Q10 must reject an earlier assignment even if all order results match."""

import unittest

from test_q10_candidate import MOD, REPO


class PinnedAssignmentTests(unittest.TestCase):
    def test_same_results_different_assignment_stays_on_hold(self):
        previous = "89dc561131bdd0db35f0e4ef920608795bf9b43e"
        reviewed = "9ad5a5901fcc98af33c584079f48318067ae077a"
        prior = MOD._load_ledger(REPO, previous)
        snapshot = MOD._load_ledger(REPO, reviewed)
        for bucket in ("accepted", "provisional"):
            self.assertEqual(prior[bucket], snapshot[bucket])
        self.assertNotEqual(
            prior["active"]["Q10"]["agent"], snapshot["active"]["Q10"]["agent"]
        )

        report, status = MOD.verify_candidate(REPO, ledger_ref=previous, verify_swarm=False)
        self.assertEqual(status, 1)
        self.assertTrue(any("ledger revision differs" in error for error in report["errors"]))
        self.assertIs(report["ok"], False)
        self.assertEqual(report["internal_decision"], "hold")
        self.assertIs(report["publication_authorized"], False)
