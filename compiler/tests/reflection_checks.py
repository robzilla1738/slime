"""Check generic reflection without losing comparison and scope diagnostics."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


class Reflection(unittest.TestCase):
    def check(self, text, expected=None):
        with tempfile.TemporaryDirectory(dir=".") as work:
            path = Path(work) / "input.slime"
            path.write_text(text)
            proc = subprocess.run([os.environ["Z03_SLIMEC"], "check", path],
                                  capture_output=True, text=True, timeout=10)
            errors = json.loads(proc.stdout)["diags"]
            if expected:
                self.assertGreater(proc.returncode, 0)
                self.assertIn(expected, [d["code"] for d in errors])
            else:
                self.assertEqual(proc.returncode, 0, errors)

    def test_generic_schema(self):
        self.check("""
            struct Wrap<T> { value: T }
            fn names<T>(v: T) {
                comptime for f in Wrap<Vec<T>>.fields { let s: str = f.name }
                comptime for variant in T.variants {
                    let s: str = variant.name
                    comptime for field in variant.fields { let t: str = field.ty }
                }
            }
        """)

    def test_invalid_descriptors(self):
        self.check("fn f<T>() { comptime for f in T.variants { let n: bool = f.name } }", "E0301")
        self.check("fn f<T>() { comptime for f in Missing<T>.fields {} }", "E0302")
        self.check("fn f<T>() { comptime for f in Wrap<Unknown>.fields {} } struct Wrap<T> { x: T }", "E0302")
        self.check("fn main() { let bad = 1 < 2 < 3 }", "E0108")


if __name__ == "__main__":
    unittest.main()
