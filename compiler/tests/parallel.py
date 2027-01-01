"""Checked numeric and deterministic reductions plus disjoint writes."""
from pathlib import Path
import unittest

import generic_calls
import native_testing


class Parallel(unittest.TestCase):
    compare = generic_calls.GenericCalls.compare

    def test_serial_control(self):
        self.compare("""
            pub fn main() {
                let mut x = 0usize
                for i in 3usize..7usize { x += i }
                println(x)
            }
        """, "18\n")

    def test_offset_and_empty(self):
        self.compare("""
            pub fn main() {
                let start = 3usize
                let factor = 2usize
                let sum = par for i in start..7usize { i * factor }
                let empty = par for i in 7usize..2usize { i }
                println(sum)
                println(empty)
            }
        """, "36\n0\n")

    def test_fixed_tree(self):
        self.compare("""
            pub fn main() {
                let values = [1.0e16f64, 1.0f64, -1.0e16f64, 1.0f64]
                let total = par for v in values { v }
                println(total == 0.0f64)
            }
        """, "true\n")

    def test_wrapping(self):
        self.compare("""
            pub fn main() {
                let src = [127i8, 2i8]
                let total = par for v in src { v }
                println(total)
            }
        """, "-127\n")

    def test_array_disjoint(self):
        self.compare("""
            pub fn main() {
                let mut outputs = [0usize; 1025]
                par for i in 0usize..1025usize { outputs[i] = i + 2usize }
                let sum = par for v in outputs.as_slice() { v }
                println(sum)
            }
        """, "526850\n")

    def test_offsets(self):
        self.compare("""
            pub fn main() {
                let total = par for idx, item in 11usize..14usize { idx + item }
                println(total)
                let data = [10usize, 11usize, 12usize]
                let sum = par for k,v in data { k * v }
                println(sum)
            }
        """, "39\n35\n")

    def test_unsafe_capture(self):
        import json
        import os
        import subprocess
        import tempfile
        with tempfile.TemporaryDirectory(dir=".") as wd:
            path = Path(wd) / "bad.slime"
            for operations in (
                "let mut value = 0usize; par for i in 0usize..4usize { value += i }",
                "let mut a = [0usize;4]; par for i in 0usize..4usize { a[0usize] = i }",
                "let mut a = [0usize;4]; par for i in 0usize..4usize { a[i] = a[0usize] }",
                "let mut a = [0usize;4]; let s = a.as_slice(); par for i in 0usize..4usize { a[i] = s[i] }",
            ):
                path.write_text("pub fn main() { " + operations + " }")
                for key in ("SLIME", "Z03_SLIMEC"):
                    with self.subTest(program=operations, compiler=key):
                        run = subprocess.run([os.environ[key], "check", path],
                                             capture_output=True, text=True, timeout=10)
                        self.assertGreater(run.returncode, 0)
                        if key == "Z03_SLIMEC":
                            self.assertIn("E0421", {d["code"] for d in json.loads(run.stdout)["diags"]})

    def test_dataframe(self):
        got = native_testing.NativeTesting.compare(self, Path("packages/dataframe/src/lib.slime"))
        self.assertEqual(len(got), 1)


if __name__ == "__main__":
    unittest.main()
