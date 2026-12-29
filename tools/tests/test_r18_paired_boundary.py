"""Exercise the release comparison with exact hundredth-ms trial inputs."""
import contextlib
import io
import json
from pathlib import Path
import sys
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "docs/v0.1.0/evidence/orders/R18"))
import pairs


class ReleaseTimingBoundary(unittest.TestCase):
    def compare(self, audit, candidate):
        # Inject trial readings only. Keep the real frozen reference, pair
        # order, median, legacy checks and both release verdicts intact.
        baseline = (ROOT / "tools/ci_perf_baseline.json").read_text(encoding="utf8")
        readings = {
            "audit": iter(list(audit) * 5),
            "candidate": iter(list(candidate) * 5),
        }
        order = []

        def trial(repo):
            label = "candidate" if repo == ROOT else "audit"
            order.append(label)
            sample = json.loads(baseline)
            sample["scaling_ok"] = True
            sample["targets"]["shop"]["check_ms"] = next(readings[label])
            return sample

        with (
            patch.object(pairs, "trial", trial),
            patch.object(sys, "argv", ["pairs.py", "target/audit"]),
            contextlib.redirect_stdout(io.StringIO()),
        ):
            try:
                pairs.main()
            except SystemExit as exc:
                failure = str(exc)
            else:
                failure = ""
        self.assertEqual(order, ["audit", "candidate", "candidate", "audit"] * 5)
        return failure

    def test_exact_median_does_not_round_above_cap(self):
        # (16.55 + 16.60) / 2 = 16.575 exactly, the inclusive 2% limit.
        self.assertEqual(self.compare((16.24, 16.26), (16.55, 16.60)), "")

    def test_next_half_hundredth_is_over_the_paired_cap(self):
        message = self.compare((16.24, 16.26), (16.55, 16.61))
        self.assertIn("paired reference: shop.check_ms", message)
        self.assertNotIn("frozen reference:", message)

    def test_paired_success_cannot_hide_a_frozen_failure(self):
        message = self.compare((30.0, 30.0), (30.6, 30.6))
        self.assertIn("frozen reference: shop.check_ms", message)
        self.assertNotIn("paired reference:", message)


if __name__ == "__main__":
    unittest.main()
