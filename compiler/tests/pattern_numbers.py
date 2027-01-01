"""Exercise literal width, radix and sign in nested and ordinary patterns."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

import generic_calls


class PatternNumbers(unittest.TestCase):
    compare = generic_calls.GenericCalls.compare

    def test_boundaries_match_checked_expressions(self):
        with tempfile.TemporaryDirectory(dir=".") as work:
            path = Path(work) / "main.slime"
            for number, error in [
                ("255u8", None),
                ("0xffu8", None),
                ("256", "E0319"),
                ("0x100u8", "E0319"),
                ("-1", "E0319"),
                ("0u16", "E0301"),
            ]:
                path.write_text("""
                    enum Byte { Data(u8), End }
                    pub fn main() {
                        let input = Byte.Data(7u8)
                        match input { .Data(""" + number + """) => {}, _ => {} }
                    }
                """)
                for compiler in ("SLIME", "Z03_SLIMEC"):
                    with self.subTest(compiler=compiler, number=number):
                        run = subprocess.run([os.environ[compiler], "check", path],
                                             capture_output=True, text=True, timeout=10)
                        self.assertEqual(run.returncode, int(error is not None), run.stderr)
                        if error:
                            self.assertIn(error, run.stdout + run.stderr)

    def test_named_and_signed_matches(self):
        self.compare("""
            enum Event { Entry { data: u8 }, End }
            fn signed(n: i32) -> i32 {
                match n { -42i32 => 17i32, _ => -1i32 }
            }
            pub fn main() {
                let sample = Event.Entry { data: 12u8 }
                println(match sample { .Entry { data: 0b1100u8 } => 8i32, _ => 0i32 })
                println(signed(-42i32))
                println(signed(42i32))
            }
        """, "8\n17\n-1\n")


if __name__ == "__main__":
    unittest.main()
