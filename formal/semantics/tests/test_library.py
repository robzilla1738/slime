"""Closed reductions must preserve operands and assertions independently."""

from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from core_ast import parse
from core_interp import interpret
from h04_numeric import numeric


class LibraryTests(unittest.TestCase):
    def check(self, key, body):
        case = numeric("library.builtin." + key, f"pub fn main() {{ {body} }}")
        return interpret(parse(case.source))

    def test_wrapping_and_saturation_differ_at_boundary(self):
        body = "assert (255u8).wrapping_add(1u8) == 0u8"
        self.assertEqual(self.check("u8.wrapping_add.method", body)["value"], 0)
        changed = body.replace("wrapping", "saturating")
        self.assertEqual(self.check("u8.saturating_add.method", changed)["trap"], "AssertFailed")

    def test_checked_division_observes_the_zero_divisor(self):
        body = "assert (7i32).checked_div(0i32).is_none()"
        self.assertEqual(self.check("i32.checked_div.method", body)["value"], 0)
        changed = body.replace("0i32", "1i32")
        self.assertEqual(self.check("i32.checked_div.method", changed)["trap"], "AssertFailed")

    def test_float_tolerance_is_checked(self):
        body = "assert abs(vec2(3.0, 4.0).length() - 5.0) < 0.001"
        self.assertEqual(self.check("vec2.length.method", body)["value"], 0)
        changed = body.replace("4.0", "0.0")
        self.assertEqual(self.check("vec2.length.method", changed)["trap"], "AssertFailed")

    def test_unknown_reduction_is_never_assumed(self):
        with self.assertRaises(ValueError):
            self.check("u8.unknown.method", "assert (7u8).unknown() == 7u8")


if __name__ == "__main__":
    unittest.main()
