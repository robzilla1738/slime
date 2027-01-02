"""The expression arm of a match can contain a complete assignment."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

import generic_calls


class MatchAssignment(unittest.TestCase):
    compare = generic_calls.GenericCalls.compare

    def test_braced_control(self):
        self.compare("""
            pub fn main() {
                let mut n = 0i32
                match false { true => { n = 1i32 }, false => { n = 6i32 } }
                println(n)
            }
        """, "6\n")

    def test_compound_with_projections(self):
        self.compare("""
            pub fn main() {
                let mut data = [8i32,9i32]
                for i in 0usize..2usize {
                    match i {
                        0usize => data[i] += 5i32,
                        _ => data[i] *= 4i32,
                    }
                }
                println(data[0usize])
                println(data[1usize])
            }
        """, "13\n36\n")

    def test_rhs_eval(self):
        self.compare("""
            fn next(mut n: i32) -> i32 { n += 1i32; n * 7i32 }
            pub fn main() {
                let mut x = 2i32
                let mut y = 0i32
                match true {
                    true => y = next(mut x),
                    false => y = 1i32,
                }
                println(x)
                println(y)
            }
        """, "3\n21\n")

    def test_mismatch(self):
        with tempfile.TemporaryDirectory(dir=".") as td:
            path = Path(td) / "main.slime"
            path.write_text("""
                pub fn main() {
                    let mut n = 0i32
                    match false { true => n = true, false => n = 2i32 }
                }
            """)
            for key in ("SLIME", "Z03_SLIMEC"):
                with self.subTest(compiler=key):
                    run = subprocess.run([os.environ[key], "check", path],
                                         text=True, capture_output=True, timeout=10)
                    self.assertGreater(run.returncode, 0)
                    self.assertIn("E0301", run.stdout + run.stderr)


if __name__ == "__main__":
    unittest.main()
