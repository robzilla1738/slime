"""Exact width-aware integer answers independent of any implementation."""
from pathlib import Path
import unittest

import generic_calls
import native_testing


class IntegerClients(unittest.TestCase):
    compare = generic_calls.GenericCalls.compare

    def test_control(self):
        self.compare("pub fn main() { println(max(7u64, 4u64)) }", "7\n")

    def test_integer_selection(self):
        self.compare("""
            pub fn main() {
                println(18446744073709551615u64.max(2u64))
                println((-3i16).min(4i16))
                println(19i32.clamp(-2i32, 6i32))
                println((-33i64).abs())
                println(0xffffffffu32 << 8u32)
            }
        """, "18446744073709551615\n-3\n6\n33\n4294967040\n")

    def test_shifts(self):
        lines = []
        answers = []
        for signed in (False, True):
            for width in (8, 16, 32, 64):
                suffix = ("i" if signed else "u") + str(width)
                mask = (1 << width) - 1
                low = -(1 << (width - 1)) if signed else 0
                n = -73 if signed else mask - 41
                for amount in (width, width + 3):
                    k = amount % width
                    raw = n & mask
                    for name, result in (
                        ("wrapping_shl", n << k),
                        ("wrapping_shr", n >> k),
                        ("rotate_right", (raw >> k) | (raw << (width - k))),
                        ("rotate_left", (raw << k) | (raw >> (width - k))),
                    ):
                        lines.append(f"println(({n}{suffix}).{name}({amount}u32))")
                        answers.append(f"{((result-low)&mask)+low}\n")
        self.compare("pub fn main() {\n" + "\n".join(lines) + "\n}", "".join(answers))

    def test_selected_packages(self):
        for name in ("midi_vlq", "pbm_row", "hampel", "ip_cidr"):
            with self.subTest(name=name):
                result = native_testing.NativeTesting.compare(self, Path("packages") / name / "src/lib.slime")
                self.assertTrue(result)


if __name__ == "__main__":
    unittest.main()
