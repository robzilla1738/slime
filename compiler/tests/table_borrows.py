"""A mutable iteration excludes structural changes only on overlapping places."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


class TableBorrows(unittest.TestCase):
    def test_disjoint_projections(self):
        text = """
            @copy
            struct Row { n: i32 }
            struct Book { left: table<Row>, right: table<Row> }
            pub fn main() {
                let mut book = Book { left: table.new(), right: table.new() }
                let id = book.left.insert(Row { n: 9 })
                for _, mut row in book.left {
                    row.n += 4
                    let _ = book.right.insert(row)
                }
                println(book.left.get(id).unwrap().n)
                println(book.right.len())
            }
        """
        with tempfile.TemporaryDirectory(dir=".") as work:
            src = Path(work) / "main.slime"
            for tool in ["SLIME", "Z03_SLIMEC"]:
                with self.subTest(tool=tool):
                    src.write_text(text)
                    output = subprocess.check_output([os.environ[tool], "run", src], text=True, timeout=15)
                    self.assertEqual(output, "13\n1\n")
                    src.write_text(text.replace("book.right.insert", "book.left.insert"))
                    proc = subprocess.run([os.environ[tool], "check", src], text=True, capture_output=True, timeout=10)
                    self.assertNotEqual(proc.returncode, 0)
                    self.assertIn("E0403", proc.stdout + proc.stderr)


if __name__ == "__main__":
    unittest.main()
