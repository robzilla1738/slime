"""Exercise leading binary operators versus a new statement."""
from pathlib import Path
import unittest

import generic_calls
import native_testing


class Indent(unittest.TestCase):
    compare = generic_calls.GenericCalls.compare

    def test_negative_tail(self):
        self.compare("""
            fn f(x: i32) -> i32 {
                let y = x + 5
                -y
            }
            pub fn main() { println(f(3)) }
        """, "-8\n")

    def test_subtraction_across_newlines(self):
        self.compare("""
            fn determinant(x: i32, y: i32) -> i32 {
                return x * 10
                    - y * 3
                    - 1
            }
            pub fn main() {
                println(determinant(5, 3))
                println(determinant(-2, 4))
            }
        """, "40\n-33\n")

    def test_tabs_and_spaces(self):
        self.compare("fn f() -> i32 {\n   let x = 20\n\t- 1\n   x\n}\n"
                     "pub fn main() { println(f()) }", "19\n")

    def test_continued_or(self):
        self.compare("""
            fn f(x: i32) -> bool {
                x > 1
                    || x < -1
            }
            pub fn main() { println(f(-2)) }
        """, "true\n")

    def test_continued_package_expressions(self):
        for name in ("convex_hull", "line_reduce", "polygon_simple", "datetime_tz"):
            with self.subTest(name=name):
                tests = native_testing.NativeTesting.compare(self, Path("packages") / name / "src/lib.slime")
                self.assertEqual(len(tests), 2)


if __name__ == "__main__":
    unittest.main()
