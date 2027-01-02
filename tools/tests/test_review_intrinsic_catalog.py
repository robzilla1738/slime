"""The offline catalog should explain the expected allocation signature."""
from pathlib import Path
import unittest


class IntrinsicHelp(unittest.TestCase):
    def test_offline_signature(self):
        path = Path(__file__).resolve().parents[2] / "docs/spec/generated/diagnostics.md"
        matches = [row for row in path.read_text().splitlines() if "E_BAD_INTRINSIC" in row]
        self.assertEqual(len(matches), 1)
        self.assertIn("mir/verify", matches[0])
        self.assertIn("HeapAllocs", matches[0])
        self.assertIn("u64", matches[0])
