"""Controls for the frozen replay comparison itself."""
from copy import deepcopy
import unittest
from unittest.mock import patch

from qualify import (
    HERE,
    compare,
    read_capture,
    release_reference,
    schedule_reference,
    trap_location_reference,
)


class QualificationTest(unittest.TestCase):
    def setUp(self):
        _, self.reference, _ = read_capture(HERE / "qualification/apple")

    def test_release_expectations_preserve_the_previous_assertions(self):
        expected, guards = release_reference(self.reference)
        self.assertEqual(len(guards), 18)
        with self.assertRaises(AssertionError):
            compare(expected, self.reference)
        source = (HERE / "qualification/releases.slime").read_text()
        for changed in (
            source.replace("assert zone_rate(", "assert true // zone_rate(", 1),
            source.replace("releases ", "", 1),
            source.split("\n\n", 1)[1],
        ):
            with patch("pathlib.Path.read_text", return_value=changed):
                with self.assertRaises(AssertionError):
                    release_reference(self.reference)
        swapped = source.replace("v1:2:t2,t1", "v1:2:t1,t2", 1)
        with patch("pathlib.Path.read_text", return_value=swapped):
            altered, _ = release_reference(self.reference)
        with self.assertRaises(AssertionError):
            compare(expected, altered)

    def test_schedule_sources_and_dispatch_results_remain_pinned(self):
        expected = schedule_reference(self.reference)
        self.assertNotEqual(self.reference, expected)
        for field in ("candidate_sha256", "sim_history_blake3", "verdict"):
            changed = deepcopy(expected)
            row = next(r for r in changed["schedules"][1:] if r["case"] == "race")
            row[field] = "changed"
            with self.assertRaises(AssertionError):
                compare(expected, changed)
        with patch("qualify.digest", return_value="changed"):
            with self.assertRaises(AssertionError):
                schedule_reference(self.reference)

    def test_trap_location_expectations_remain_pinned(self):
        expected = trap_location_reference(self.reference)
        with self.assertRaises(AssertionError):
            compare(expected, self.reference)
        for case, backend, bad in (
            ("inline", "vm", "error: vm trap DivideByZero (2): 10 / 0 at original.slime:2:19 (saved .slimerun: failure.slimerun)"),
            ("inline", "jit", "error: trap DivideByZero (2): 10 / 0 at file#0:52..67"),
            ("worker", "vm", "error: vm trap Panic (5): panic after child task trapped with DivideByZero (2) (saved .slimerun: failure.slimerun)"),
            ("worker", "jit", "error: trap Panic (5): panic after child task trapped with DivideByZero (2) at original.slime:3:9"),
        ):
            changed = deepcopy(expected)
            row = next(r for r in changed["limits"][1:] if r["case"] == case and r.get("backend") == backend)
            row["error"] = bad
            with self.assertRaises(AssertionError):
                compare(expected, changed)
        with patch("qualify.digest", return_value="changed"):
            with self.assertRaises(AssertionError):
                trap_location_reference(self.reference)

    def test_equal_regressions_on_both_hosts_do_not_match_reference(self):
        for fault in ("missing", "verdict", "history", "guard", "source"):
            with self.subTest(fault=fault):
                changed = deepcopy(self.reference)
                tree = next(r["dispatch"] for r in changed["schedules"][1:] if r["case"] == "flush_tree")
                if fault == "missing":
                    changed["programs"].pop()
                elif fault == "verdict":
                    tree["wrong1"]["verdict"] = "fixed_for_case"
                elif fault == "history":
                    tree["fix"]["sim_history_blake3"] = tree["wrong2"]["sim_history_blake3"]
                elif fault == "guard":
                    changed["scalars"][1]["test_sha256"] = changed["scalars"][2]["test_sha256"]
                else:
                    hashes = changed["programs"][1]["source_sha256"]
                    hashes["fix"] = hashes["wrong1"]
                compare(changed, deepcopy(changed))
                with self.assertRaises(AssertionError):
                    compare(self.reference, changed)


if __name__ == "__main__":
    unittest.main()
