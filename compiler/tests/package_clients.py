"""Exact width-aware integer answers independent of any implementation."""
import os
from pathlib import Path
import subprocess
import tempfile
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

    def test_signed_operators(self):
        self.compare("""
            pub fn main() {
                println((-65i8) << 1u32)
                println((-9i16) >> 2u32)
                println(2147483647i32 << 2u32)
                println((-3i64) << 63u32)
            }
        """, "126\n-3\n-4\n-9223372036854775808\n")

    def test_excessive_signed_count(self):
        compiler = os.environ["Z03_SLIMEC"]
        with tempfile.TemporaryDirectory(dir=".") as work:
            path = Path(work) / "main.slime"
            binary = Path(work) / "shift"
            path.write_text("""
                fn sh(x: i16, n: u32) -> i16 { x << n }
                pub fn main() { println(sh(-2i16, 16u32)) }
            """)
            subprocess.run([compiler, "build", path, "--rt", "compiler/rt/slime_selfhost_rt.c",
                            "-o", binary], check=True, timeout=15)
            for command in ([os.environ["SLIME"], "run", path], [compiler, "run", path], [binary]):
                with self.subTest(command=command):
                    result = subprocess.run(command, capture_output=True, text=True, timeout=10)
                    self.assertNotEqual(result.returncode, 0, result.stdout)
                    self.assertIn("overflow", result.stderr.lower())

    def test_selected_packages(self):
        for name in ("midi_vlq", "pbm_row", "hampel", "ip_cidr", "lens_core"):
            with self.subTest(name=name):
                result = native_testing.NativeTesting.compare(self, Path("packages") / name / "src/lib.slime")
                self.assertTrue(result)


if __name__ == "__main__":
    unittest.main()
