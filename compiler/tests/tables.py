"""Independent dense order, capacity and generation results for table<T>."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


class Tables(unittest.TestCase):
    def compare(self, body, expected):
        with tempfile.TemporaryDirectory(dir=".") as work:
            src = Path(work) / "main.slime"
            src.write_text("""
                @copy
                struct Row { n: i32 }
                fn create() -> table<Row> { table.<Row>.with_capacity(3usize) }
                pub fn main() {
            """ + body + "\n}")
            for tool in ["SLIME", "Z03_SLIMEC"]:
                with self.subTest(tool=tool):
                    proc = subprocess.run([os.environ[tool], "run", src], text=True,
                                          capture_output=True, timeout=15)
                    self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
                    self.assertEqual(proc.stdout, expected)

    def test_control(self):
        self.compare("println(Row { n: 42 }.n)", "42\n")

    def test_identity(self):
        self.compare("""
            let mut a = create()
            let mut b = create()
            let old = a.insert(Row { n: 1 })
            let still = a.insert(Row { n: 2 })
            let other = b.insert(Row { n: 3 })
            assert a.get(other).is_none()
            assert a.remove(old).unwrap().n == 1
            let fresh = a.insert(Row { n: 4 })
            assert a.get(old).is_none()
            assert a.remove(old).is_none()
            assert !a.set(old, Row { n: 7 })
            assert a.set(still, Row { n: 8 })
            assert a.set(fresh, Row { n: 9 })
            println(a.get(still).unwrap().n)
            println(a.get(fresh).unwrap().n)
            println(b.get(other).unwrap().n)
        """, "8\n9\n3\n")

    def test_capacity_word(self):
        self.compare("""
            let cap = 2u32
            let mut t = table.<Row>.with_capacity(cap)
            assert t.try_insert(Row { n: 4 }).is_ok()
            assert t.try_insert(Row { n: 8 }).is_ok()
            assert t.try_insert(Row { n: 12 }).is_err()
            println(t.len())
        """, "2\n")

    def test_capacity(self):
        self.compare("""
            let mut t = table.<Row>.with_capacity(1usize)
            let Ok(id) = t.try_insert(Row { n: 12 }) else { return }
            assert t.try_insert(Row { n: 99 }).is_err()
            assert t.swap_remove(id).unwrap().n == 12
            assert t.try_insert(Row { n: 7 }).is_ok()
            assert t.get(id).is_none()
            let _ = t.insert(Row { n: 4 })
            assert t.try_insert(Row { n: 3 }).is_err()
            println(t.len())
        """, "2\n")

    def test_dense_order(self):
        self.compare("""
            let mut t = create()
            let a = t.insert(Row { n: 1 })
            let b = t.insert(Row { n: 2 })
            let c = t.insert(Row { n: 3 })
            let d = t.insert(Row { n: 4 })
            let _ = t.remove(a)
            for _, row in t { println(row.n) }
            let _ = t.swap_remove(b)
            for _, row in t { println(row.n) }
            println(t.get(c).unwrap().n)
            println(t.get(d).unwrap().n)
        """, "2\n3\n4\n4\n3\n3\n4\n")


    def test_mutable_iteration(self):
        self.compare("""
            let mut t = create()
            let a = t.insert(Row { n: 1 })
            let b = t.insert(Row { n: 3 })
            let c = t.insert(Row { n: 5 })
            for _, mut row in t {
                row.n += 10
                if row.n == 11 { continue }
                row.n += 1
                if row.n == 14 { break }
            }
            println(t.get(a).unwrap().n)
            println(t.get(b).unwrap().n)
            println(t.get(c).unwrap().n)
        """, "11\n14\n5\n")

    def test_pair_and_retain(self):
        self.compare("""
            let mut t = create()
            let a = t.insert(Row { n: 1 })
            let b = t.insert(Row { n: 3 })
            let c = t.insert(Row { n: 5 })
            t.for_each_pair_mut(|mut first, mut second| {
                first.n += 1
                second.n += 2
            })
            println(t.get(a).unwrap().n)
            println(t.get(b).unwrap().n)
            println(t.get(c).unwrap().n)
            t.retain_mut(|mut row| {
                row.n += 10
                row.n != 16
            })
            assert t.get(b).is_none()
            println(t.get(c).unwrap().n)
            println(t.len())
        """, "3\n6\n9\n19\n2\n")


if __name__ == "__main__":
    unittest.main()
