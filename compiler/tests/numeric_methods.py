"""Independent exact integer answers for the seed, MIR and generated C."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

import generic_calls


class NumericMethods(unittest.TestCase):
    compare = generic_calls.GenericCalls.compare

    def test_control(self):
        self.compare("pub fn main() { println(19u32 / 4u32) }", "4\n")

    def test_integer_widths(self):
        lines = []
        answers = []
        for signed in (False, True):
            for width in (8, 16, 32, 64):
                ty = ("i" if signed else "u") + str(width)
                lo = -(1 << (width - 1)) if signed else 0
                hi = (1 << (width - signed)) - 1
                for op, a, b, value in (
                    ("add", hi, 1, hi + 1), ("sub", lo, 1, lo - 1),
                    ("mul", hi, hi, hi * hi), ("mul", lo, 3, lo * 3),
                    ("add", hi, lo, hi + lo),
                ):
                    for mode, want in (
                        ("wrapping", (value - lo) % (1 << width) + lo),
                        ("saturating", min(hi, max(lo, value))),
                        ("checked", value if lo <= value <= hi else 11),
                    ):
                        tail = f".unwrap_or(11{ty})" if mode == "checked" else ""
                        lines.append(f"println(({a}{ty}).{mode}_{op}({b}{ty}){tail})")
                        answers.append(f"{want}\n")
        self.compare("pub fn main() {\n" + "\n".join(lines) + "\n}", "".join(answers))

    def test_division_domain(self):
        self.compare("""
            fn rhs() -> i32 { println(23i32); 2i32 }
            pub fn main() {
                println((-17i32).checked_div(rhs()).unwrap())
                println((-17i32).checked_rem(3i32).unwrap())
                println(13u16.checked_rem(0u16).is_none())
                println(19i8.checked_div(0i8).is_none())
                println((-2147483648i32).checked_div(-1i32).is_none())
                println((-2147483648i32).checked_rem(-1i32).is_none())
                println(18446744073709551615u64.checked_div(2u64).unwrap())
            }
        """, "23\n-8\n-2\ntrue\ntrue\ntrue\ntrue\n9223372036854775807\n")

    def test_clamp_and_floor(self):
        self.compare("""
            pub fn main() {
                println(clamp(5.25f32, 0.0f32, 1.0f32) == 1.0f32)
                println((-2.25f64).floor() == -3.0f64)
                println(clamp(-2.75f64, -2.0f64, 2.0f64) == -2.0f64)
            }
        """, "true\ntrue\ntrue\n")

    def test_argument_and_branch_inference(self):
        self.compare("""
            fn factor(v: f32) -> f32 {
                let x = if v < 0.0 { 0.0 } else { v }
                x.floor().pow(3.0)
            }
            pub fn main() {
                println(factor(2.5f32) == 8.0f32)
                println(clamp(18446744073709551615u64, 0u64, 48u64))
                println(clamp(-11i32, -5i32, 7i32))
            }
        """, "true\n48\n-5\n")

    def test_nested_minimum_uses_argument_precision(self):
        self.compare("""
            fn damp(a: f32, b: f32, c: f32) -> f32 {
                let x = clamp(min(a, b), 0.0, 1.0)
                x * c
            }
            pub fn main() {
                println(damp(2.0f32, 0.75f32, 4.0f32) == 3.0f32)
                println(max(99u64, 18446744073709551615u64))
                println(min(-1i16, 2i16))
                println((-2.0f32).max(0.0f32) == 0.0f32)
            }
        """, "true\n18446744073709551615\n-1\ntrue\n")

    def test_invalid_methods(self):
        with tempfile.TemporaryDirectory(dir=".") as work:
            path = Path(work) / "main.slime"
            for method in ("checked_add", "saturating_mul", "wrapping_sub"):
                for arg, code in (("", "E0309"), ("1u16", "E0301")):
                    path.write_text(f"pub fn main() {{ let x = 1u8.{method}({arg}) }}")
                    for compiler in ("SLIME", "Z03_SLIMEC"):
                        with self.subTest(compiler=compiler, method=method, arg=arg):
                            p = subprocess.run([os.environ[compiler], "check", path],
                                               text=True, capture_output=True, timeout=5)
                            self.assertNotEqual(p.returncode, 0)
                            self.assertIn(code, p.stdout + p.stderr)


if __name__ == "__main__":
    unittest.main()
