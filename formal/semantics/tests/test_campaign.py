"""Only complete independent comparisons may certify the million-program gate."""

from copy import deepcopy
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from campaign import verify


class CampaignTests(unittest.TestCase):
    def setUp(self):
        self.compiler = "a" * 64
        self.reference = {"ok": True, "count": 1100000, "checked_ok": 1100000,
                          "seed_start": 0, "traps": {"Bounds": 50000}, "mismatches": []}
        self.unique = {"ok": True, "count": 1100000, "rendered": 1100000, "unique": 1100000,
                       "duplicates": 0, "seed_start": 0}
        self.rows = [
            {"command": "bulk-backend", "comparison": "exact-i32", "backend": backend,
             "seed_start": start, "seed_end": start + 550000, "scanned_programs": 550000,
             "value_programs": 525000, "batches": 525, "batch_size": 1000, "workers": 1,
             "elapsed_s": 1, "binary_sha256": self.compiler, "ok": True, "failures": []}
            for backend in ("native", "jit", "vm", "wasm") for start in (0, 550000)
        ]

    def check(self, rows):
        return verify(rows, self.reference, self.unique, self.compiler)

    def test_complete(self):
        self.assertEqual(self.check(self.rows)["values_per_backend"], 1050000)

    def test_no_partial_or_double_counted_seeds(self):
        for rows in (self.rows[:-2], self.rows[:-1], self.rows + [self.rows[-1]]):
            with self.assertRaises(ValueError):
                self.check(rows)

    def test_corrupt_block(self):
        for key, value in [("seed_start", 1), ("scanned_programs", 100),
                           ("binary_sha256", "b"*64), ("comparison", "digest"),
                           ("value_programs", 524999), ("batches", 524),
                           ("ok", False), ("failures", ["timeout"])]:
            rows = deepcopy(self.rows)
            rows[0][key] = value
            with self.subTest(key=key), self.assertRaises(ValueError):
                self.check(rows)

    def test_failed_reference_or_uniqueness(self):
        for record in (self.reference, self.unique):
            with self.assertRaises(ValueError):
                record["ok"] = False
                self.check(self.rows)
            record["ok"] = True


if __name__ == "__main__":
    unittest.main()
