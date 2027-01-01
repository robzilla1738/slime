"""Check Copy bounds, move-only controls, and mutable slice parameters."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


class CopyBounds(unittest.TestCase):
    def check(self, program, expected=None):
        with tempfile.TemporaryDirectory(dir=".") as work:
            path = Path(work) / "case.slime"
            path.write_text(program)
            run = subprocess.run([os.environ["Z03_SLIMEC"], "check", path],
                                 capture_output=True, text=True, timeout=10)
            diagnostics = json.loads(run.stdout)["diags"]
            if expected:
                self.assertGreater(run.returncode, 0)
                self.assertIn(expected, [d["code"] for d in diagnostics])
            else:
                self.assertEqual(run.returncode, 0, diagnostics)
                self.assertEqual(diagnostics, [])

    def test_copy_bounds(self):
        for bound in ("Copy", "Ord", "Eq + Copy"):
            with self.subTest(bound=bound):
                self.check(f"""
                    fn replace<T: {bound}>(mut data: Vec<T>, x: T) -> T {{
                        let old = data[0usize]
                        data[0usize] = x
                        old
                    }}
                """)

    def test_copy_struct(self):
        self.check("""
            @copy
            struct Pair<T> { x: T, y: T }
            fn replace<T: Copy>(mut data: Vec<Pair<T>>, p: Pair<T>) -> T {
                let old = data[0usize]
                data[0usize] = p
                old.x
            }
        """)

    def test_not_copy(self):
        self.check("""
            fn pick<T: Copy>(x: T) -> T { x }
            fn read<T>(mut data: Vec<T>, x: T) -> T {
                let old = data[0usize]
                data[0usize] = x
                old
            }
        """, "E0403")
        self.check("""
            struct Owned<T> { x: T }
            fn read<T: Copy>(mut data: Vec<Owned<T>>, x: Owned<T>) -> T {
                let old = data[0usize]
                data[0usize] = x
                old.x
            }
        """, "E0403")

    def test_slice(self):
        self.check("fn set(a: mut [u8]) { a[0usize] = 1u8 }")
        self.check("fn set(a: [u8]) { a[0usize] = 1u8 }", "E0402")
        self.check("fn set(a: mut [u8], b: mut [u8]) { a = b }", "E0402")

    def test_library(self):
        for path in ("std/ring.slime", "std/ordered_map.slime", "std/slotmap.slime",
                     "std/smallvec.slime", "packages/media/src/webp.slime"):
            with self.subTest(path=path):
                subprocess.run([os.environ["Z03_SLIMEC"], "check", path], check=True,
                               capture_output=True, text=True, timeout=10)


if __name__ == "__main__":
    unittest.main()
