"""Only two live handles to the same table slot should trap."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


class PairAlias(unittest.TestCase):
    def test_identity(self):
        program = """
            @copy struct Row { count: i32 }
            pub fn main() {
                let mut rows: table<Row> = table.new()
                let a = rows.insert(Row { count: 3 })
                let b = rows.insert(Row { count: 6 })
                let stale = rows.insert(Row { count: 9 })
                let _ = rows.remove(stale)
                let _ = rows.insert(Row { count: 12 })
                let _ = rows.pair_mut(a, SECOND, |mut x, mut y| { x.count += y.count })
                println(rows.get(a).unwrap().count)
            }
        """
        with tempfile.TemporaryDirectory(dir=".") as work:
            src = Path(work) / "main.slime"
            for other, expected in [("b", "9\n"), ("stale", "3\n"), ("a", None)]:
                src.write_text(program.replace("SECOND", other))
                for tool in ["SLIME", "Z03_SLIMEC"]:
                    with self.subTest(tool=tool, other=other):
                        run = subprocess.run([os.environ[tool], "run", src], text=True,
                                             capture_output=True, timeout=10)
                        if expected is not None:
                            self.assertEqual(run.returncode, 0, run.stderr)
                            self.assertEqual(run.stdout, expected)
                        else:
                            self.assertNotEqual(run.returncode, 0)
                            self.assertIn("AliasedPairMut", run.stderr + run.stdout)


if __name__ == "__main__":
    unittest.main()
