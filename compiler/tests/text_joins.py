"""A selected loan must keep every possible owner live across binding."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

import generic_calls


class TextJoins(unittest.TestCase):
    compare = generic_calls.GenericCalls.compare

    def test_control(self):
        self.compare("""
            pub fn main() {
                let mut a = [97u8]
                let mut b = [98u8]
                let chosen = if a[0usize] != 0u8 { str.view_utf8(a) } else { str.view_utf8(b) }
                println(chosen.unwrap())
                a[0usize] = 1u8
                b[0usize] = 2u8
                println(a[0usize] + b[0usize])
            }
        """, "a\n3\n")

    def test_return_and_mutation(self):
        for choice in [
            "if flag { str.view_utf8(a) } else { None }",
            "if flag { str.view_utf8(b) } else { str.view_utf8(a) }",
            "match flag { true => str.view_utf8(a), false => str.view_utf8(b) }",
            "{ let alias = str.view_utf8(a); alias }",
        ]:
            for tail, code in [
                ("chosen", "E_BORROW_ESCAPE"),
                ("a[0usize] = 255u8; assert chosen.is_some(); None", "E_ALIAS_CONFLICT"),
            ]:
                with self.subTest(choice=choice, tail=tail), tempfile.TemporaryDirectory(dir=".") as work:
                    src = Path(work) / "main.slime"
                    src.write_text("""
                        fn leak(flag: bool) -> Option<str> {
                            let mut a = [97u8]
                            let b = [98u8]
                            let chosen = """ + choice + "\n" + tail + "\n}")
                    proc = subprocess.run([os.environ["Z03_SLIMEC"], "check", src],
                                          text=True, capture_output=True, timeout=10)
                    self.assertNotEqual(proc.returncode, 0)
                    self.assertIn(code, proc.stdout + proc.stderr)


if __name__ == "__main__":
    unittest.main()
