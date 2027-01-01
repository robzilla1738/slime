"""Write through projected lvalues, retaining untouched fields and indices."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


class MutablePlaces(unittest.TestCase):
    def compare(self, body, expected):
        with tempfile.TemporaryDirectory(dir=".") as work:
            root = Path(work)
            path = root / "main.slime"
            binary = root / "native"
            path.write_text("""
                @copy
                struct Cell { left: i32, right: i32 }
                struct Row { items: [Cell; 2] }
                struct Wrapper { cell: Cell }
                struct Buffer { slots: [i32; 2], count: i32 }
                fn set(mut x: i32, mut y: i32) { x = 11i32; y = 22i32 }
                fn step(mut value: i32) -> i32 {
                    value += 5i32
                    value
                }
                fn index() -> usize { println(99i32); 1usize }
                pub fn main() {
            """ + body + "\n}")
            exe = os.environ["Z03_SLIMEC"]
            for engine, command in [
                ("seed", [os.environ["SLIME"], "run", path]),
                ("interpreter", [exe, "run", path]),
                ("compiled", [binary]),
            ]:
                with self.subTest(engine=engine):
                    if engine == "compiled":
                        subprocess.run([exe, "build", path, "--rt", "compiler/rt/slime_selfhost_rt.c",
                                        "-o", binary], check=True, timeout=15)
                    result = subprocess.run(command, capture_output=True, text=True, timeout=10)
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertEqual(result.stdout, expected)

    def test_local(self):
        self.compare("let mut x = 10i32; println(step(mut x)); println(x)", "15\n15\n")

    def test_field(self):
        self.compare("""
            let mut x = Cell { left: 2i32, right: 3i32 }
            println(step(mut x.left))
            println(x.left)
            println(x.right)
        """, "7\n7\n3\n")

    def test_array(self):
        self.compare("""
            let mut x = [4i32, 9i32]
            println(step(mut x[index()]))
            println(x[1usize])
            println(x[0usize])
        """, "99\n14\n14\n4\n")

    def test_nested_field_and_index(self):
        self.compare("""
            let mut row = Row { items: [
                Cell { left: 1i32, right: 2i32 },
                Cell { left: 3i32, right: 4i32 },
            ] }
            println(step(mut row.items[index()].right))
            row.items[1usize].left += 3i32
            println(row.items[1usize].right)
            println(row.items[1usize].left)
            println(row.items[0usize].right)
        """, "99\n9\n9\n6\n2\n")

    def test_disjoint_nested_fields(self):
        self.compare("""
            let mut w = Wrapper { cell: Cell { left: 1i32, right: 2i32 } }
            set(mut w.cell.left, mut w.cell.right)
            println(w.cell.left)
            println(w.cell.right)
        """, "11\n22\n")

    def test_index_and_sibling(self):
        self.compare("""
            let mut buf = Buffer { slots: [1i32, 2i32], count: 3i32 }
            set(mut buf.slots[index()], mut buf.count)
            println(buf.slots[1usize])
            println(buf.count)
            set(mut buf.slots[0usize], mut buf.slots[1usize])
            println(buf.slots[0usize])
            println(buf.slots[1usize])
        """, "99\n11\n22\n11\n22\n")

    def test_same_dynamic_index_different_fields(self):
        self.compare("""
            let mut row = Row { items: [
                Cell { left: 1i32, right: 2i32 },
                Cell { left: 3i32, right: 4i32 },
            ] }
            let i = 1usize
            set(mut row.items[i].left, mut row.items[index()].right)
            println(row.items[i].left)
            println(row.items[i].right)
        """, "99\n11\n22\n")

    def test_index_compound(self):
        self.compare("""
            let mut x = [2i32, 8i32]
            x[index()] += 7i32
            println(x[1usize])
        """, "99\n15\n")


if __name__ == "__main__":
    unittest.main()
