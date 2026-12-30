"""Failing-control and passing-control tests for the H01 verification harness."""

from __future__ import annotations

from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

import controls  # noqa: E402


class ControlTests(unittest.TestCase):
    def test_broken_overlap_is_caught(self):
        result = controls.broken_overlap()
        self.assertTrue(result["caught"], result)
        self.assertTrue(any("share lock" in item for item in result["sample"]))

    def test_broken_unready_is_caught(self):
        result = controls.broken_unready()
        self.assertTrue(result["caught"], result)
        self.assertTrue(any("unready" in item for item in result["sample"]))

    def test_broken_queue_without_gate_turns_main_red_and_is_caught(self):
        result = controls.broken_queue_no_gate(agents=10, orders=8, seed=7)
        self.assertTrue(result["caught"], result)
        self.assertGreater(result["red_commits"], 0)
        self.assertTrue(any("main line red" in item for item in result["sample"]))

    def test_valid_control_passes(self):
        result = controls.valid_control(agents=10, orders=8, seed=7)
        self.assertTrue(result["passed"], result)
        self.assertEqual(result["accepted"], result["orders"])


if __name__ == "__main__":
    unittest.main()
