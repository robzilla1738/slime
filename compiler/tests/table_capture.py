"""The row reference excludes captures of its owner for the whole callback."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


class TableCapture(unittest.TestCase):
    def test_capture(self):
        with tempfile.TemporaryDirectory(dir=".") as work:
            src = Path(work) / "capture.slime"
            for statement in (
                "let _ = t.pair_mut(a, b, |mut x, mut y| { OWNER.clear(); x += y })",
                "let _ = t.with_mut(a, |mut x| { OWNER.clear(); x += 1 })",
                "t.for_each_pair_mut(|mut x, mut y| { OWNER.clear(); x += y })",
                "t.for_each_pair_id_mut(|i, mut x, j, mut y| { OWNER.clear(); x += y })",
                "t.retain_mut(|mut row| { OWNER.clear(); row > 0 })",
                "t.retain_id_mut(|id, mut row| { OWNER.clear(); row > 0 })",
            ):
                for owner in ("other", "t"):
                    src.write_text("""
                        pub fn main() {
                            let mut t: table<i32> = table.new()
                            let mut other: table<i32> = table.new()
                            let a = t.insert(1)
                            let b = t.insert(2)
                    """ + statement.replace("OWNER", owner) + "\n}")
                    for tool in ("SLIME", "Z03_SLIMEC"):
                        with self.subTest(tool=tool, owner=owner, statement=statement):
                            result = subprocess.run([os.environ[tool], "check", src],
                                                    capture_output=True, text=True, timeout=10)
                            if owner == "other":
                                self.assertEqual(result.returncode, 0, result.stderr + result.stdout)
                            else:
                                self.assertNotEqual(result.returncode, 0)
                                self.assertIn("E0404", result.stderr + result.stdout)


if __name__ == "__main__":
    unittest.main()
