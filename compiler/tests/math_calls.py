"""Independent scalar results for math calls in the checker and both backends."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

import generic_calls


class MathCalls(unittest.TestCase):
    compare = generic_calls.GenericCalls.compare

    def test_control(self):
        self.compare("fn main() { let a = 1.0f64; let b = a; println(a == b) }", "true\n")

    def test_cosine_recurrence(self):
        self.compare("""
            fn sample(angle: f64) -> f64 {
                let mut a = cos(angle * 0.5f64)
                let mut b = a
                let step = 2.0f64 * cos(angle)
                let next = step * b - a
                a = b
                b = next
                a + b
            }
            fn main() {
                println(sample(0.0f64) == 2.0f64)
                println(sample(1.0f64) > 0.94f64)
                println(sample(1.0f64) < 0.95f64)
            }
        """, "true\n" * 3)

    def test_scope(self):
        self.compare("""
            mod libops
            fn main() {
                println(sqrt(9.0f64) == 3.0f64)
                println(abs(-1.5f32) == 1.5f32)
                println(abs(-2.25f64) == 2.25f64)
            }
        """, "true\n" * 3, "fn sqrt(x: f64) -> f64 { x }")

    def test_integer_abs(self):
        self.compare("""
            fn main() {
                println(abs(-7i16))
                println(abs(-4i64))
                println(abs(18446744073709551615u64))
            }
        """, "7\n4\n18446744073709551615\n")

    def test_library(self):
        cases = [
            ("sin", "0", 0), ("cos", "0", 1), ("tan", "0", 0),
            ("asin", "0", 0), ("acos", "1", 0), ("atan", "0", 0),
            ("sqrt", "9", 3), ("exp", "0", 1), ("log", "1", 0),
            ("log2", "8", 3), ("exp2", "3", 8), ("round", "-2.5", -3),
            ("floor", "-2.1", -3), ("ceil", "-2.1", -2),
            ("atan2", "0 1", 0), ("hypot", "3 4", 5), ("pow", "2 3", 8),
        ]
        for width in ("f32", "f64"):
            body = []
            for fn, args, result in cases:
                values = ", ".join(f"{float(n)}{width}" for n in args.split())
                body.append(f"println({fn}({values}) == {float(result)}{width})")
            self.compare("fn main() {\n" + "\n".join(body) + "\n}", "true\n" * len(cases))

    def test_vector_reduction(self):
        with tempfile.TemporaryDirectory(dir=".") as temp:
            path = Path(temp) / "main.slime"
            path.write_text("""
                fn length(x: vec3) -> f32 {
                    let d = dot(x, x) + 0.01
                    sqrt(d) * 2.0f32
                }
                fn main() {}
            """)
            for tool in ("SLIME", "Z03_SLIMEC"):
                with self.subTest(tool=tool):
                    result = subprocess.run([os.environ[tool], "check", path], text=True,
                                            capture_output=True, timeout=10)
                    self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_invalid(self):
        with tempfile.TemporaryDirectory(dir=".") as temp:
            path = Path(temp) / "main.slime"
            for call, code in (("cos(2i32)", "E0301"), ("pow(1.0f32, 2.0f64)", "E0301"),
                               ("dot(vec2(0.0, 0.0), vec3(0.0, 0.0, 0.0))", "E0301"),
                               ("dot(1.0, 1.0)", "E0301"), ("dot()", "E0309"),
                               ("sin()", "E0309"), ("hypot(3.0f64)", "E0309")):
                path.write_text("fn main() { println(" + call + ") }")
                for tool in ("SLIME", "Z03_SLIMEC"):
                    with self.subTest(tool=tool, call=call):
                        p = subprocess.run([os.environ[tool], "check", path], text=True,
                                           capture_output=True, timeout=10)
                        self.assertNotEqual(p.returncode, 0)
                        self.assertIn(code, p.stdout + p.stderr)


if __name__ == "__main__":
    unittest.main()
