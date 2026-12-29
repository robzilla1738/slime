"""Structural controls for a complete per-pass mutation campaign."""

from collections import Counter
from pathlib import Path
import unittest

from fault_inject import Patcher, apply_patches

REPO = Path(__file__).resolve().parents[3]
PASSES = {"syntax", "hir", "checker", "diagnostics", "lower", "mir", "vm",
          "cranelift", "llvm", "gpu"}


class CatalogTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.patcher = Patcher(REPO)
        apply_patches(cls.patcher)

    def test_historical_controls_remain(self):
        faults = self.patcher.faults
        self.assertEqual(faults[0]["id"], "F001")
        self.assertEqual(faults[109]["pass"], "lower")
        self.assertEqual(faults[171]["pass"], "vm")
        self.assertEqual(faults[227]["pass"], "gpu")
        for file, original in self.patcher.originals.items():
            self.assertEqual((REPO / file).read_text(), original)

    def test_at_least_two_hundred_distinct_faults_in_each_pass(self):
        faults = self.patcher.faults
        counts = Counter(fault["pass"] for fault in faults)
        self.assertEqual(set(counts), PASSES)
        self.assertGreaterEqual(min(counts.values()), 200, counts)
        self.assertEqual(len(set(f["id"] for f in faults)), len(faults))
        identities = {(f["pass"], f["file"], f["description"]) for f in faults}
        self.assertEqual(len(identities), len(faults))
        for fault in faults:
            self.assertGreater(fault["line"], 0)
            self.assertIn(f'"{fault["id"]}"', self.patcher.contents[fault["file"]])


if __name__ == "__main__":
    unittest.main()
