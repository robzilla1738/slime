"""A valid capture can still fail the recording budget."""
from copy import deepcopy
import math
import unittest

from record_matrix import cells


class MatrixTests(unittest.TestCase):
    def setUp(self):
        self.audit = dict(service="shop", verified_arms=40, within_budget=True)
        self.report = dict(service="shop", passed=True, results={str(n): dict(summary=dict(
            record_over_default_rps=dict(low=.90, median=1., high=1.05),
            record_over_default_p99=dict(low=.90, median=.95, high=1.),
            within_10_percent=True,
        )) for n in (1, 4, 16, 32)})

    def test_exact_limits(self):
        self.assertTrue(all(row["passed"] for row in cells("shop", self.report, self.audit, 0)))

    def test_verified_miss(self):
        for key, bound, value in [("record_over_default_rps", "low", math.nextafter(.90, 0.)),
                                  ("record_over_default_p99", "high", math.nextafter(1., 2.))]:
            report = deepcopy(self.report)
            last = report["results"]["32"]["summary"]
            last[key][bound] = value
            with self.assertRaises(ValueError):
                cells("shop", report, self.audit, 0)
            report["passed"] = last["within_10_percent"] = False
            audit = dict(self.audit, within_budget=False)
            with self.assertRaises(ValueError):
                cells("shop", report, audit, 0)
            result = cells("shop", report, audit, 1)
            self.assertEqual([row["passed"] for row in result], [True, True, True, False])

    def test_invalid_evidence(self):
        for audit in (dict(self.audit, service="w5"), dict(self.audit, verified_arms=39),
                      dict(self.audit, within_budget=False)):
            with self.assertRaises(ValueError):
                cells("shop", self.report, audit, 0)
        del self.report["results"]["16"]
        with self.assertRaises(ValueError):
            cells("shop", self.report, self.audit, 0)


if __name__ == "__main__":
    unittest.main()
