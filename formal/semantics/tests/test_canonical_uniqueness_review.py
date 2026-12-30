"""Independent controls for the generated-program diversity gate."""

from pathlib import Path
import sys
import unittest

HERE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(HERE))

from campaign import check_reference
from core_ast import render_program
from generate import canonical_source, generate
from runner import run_uniqueness


class CanonicalUniquenessReview(unittest.TestCase):
    def test_trace_seed_does_not_turn_repeated_bodies_into_distinct_cases(self):
        for first, second, status in ((64, 677, "trap"), (16100, 34324, "ok")):
            left, right = generate(first), generate(second)
            self.assertEqual(left.expected["status"], status)
            self.assertEqual(right.expected["status"], status)
            wrapped = render_program(left.program)
            self.assertNotEqual(wrapped, render_program(right.program))
            self.assertEqual(canonical_source(left), canonical_source(right))
            self.assertEqual(render_program(left.program), wrapped)

    def test_first_20000_seeds_count_the_actual_duplicate_bodies(self):
        result = run_uniqueness(20000, 1)
        self.assertEqual(result["identity"], "program-without-trace-seed-wrapper")
        self.assertEqual(
            (result["rendered"], result["unique"], result["duplicates"]),
            (20000, 19774, 226),
        )
        self.assertEqual(
            (result["value_programs"], result["unique_values"],
             result["trap_programs"], result["unique_traps"]),
            (18845, 18845, 1155, 929),
        )
        self.assertFalse(result["ok"])

    def test_million_total_distinct_cannot_hide_value_diversity_miss(self):
        reference = {
            "ok": True, "seed_start": 0, "count": 1100000,
            "checked_ok": 1100000, "mismatches": [], "traps": {"Bounds": 65698},
        }
        unique = {
            "ok": True, "identity": "program-without-trace-seed-wrapper",
            "seed_start": 0, "count": 1100000, "rendered": 1100000,
            "value_programs": 1034302, "unique_values": 999999,
            "value_duplicates": 34303, "trap_programs": 65698,
            "unique_traps": 20322, "trap_duplicates": 45376,
            "unique": 1020321, "duplicates": 79679,
            "cross_status_collisions": 0,
        }
        with self.assertRaisesRegex(ValueError, "distinct nontrapping"):
            check_reference(reference, unique)


if __name__ == "__main__":
    unittest.main()
