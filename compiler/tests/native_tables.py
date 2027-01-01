"""Run the independent dense-table expectations through emitted C as well."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

import tables


class NativeTables(tables.Tables):
    def compare(self, body, expected):
        with tempfile.TemporaryDirectory(dir=".") as work:
            src = Path(work) / "client.slime"
            binary = Path(work) / "client"
            src.write_text("""
                @copy
                struct Row { n: i32 }
                fn create() -> table<Row> { table.<Row>.with_capacity(3usize) }
                pub fn main() {
            """ + body + "\n}")
            result = subprocess.run(
                [os.environ["Z03_SLIMEC"], "build", src, "--rt", "compiler/rt/slime_selfhost_rt.c",
                 "-o", binary], text=True, capture_output=True, timeout=20)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            run = subprocess.run([binary], text=True, capture_output=True, timeout=10)
            if expected is None:
                self.assertNotEqual(run.returncode, 0)
                self.assertIn("AliasedPairMut", run.stderr)
            else:
                self.assertEqual(run.returncode, 0, run.stderr)
                self.assertEqual(run.stdout, expected)

    def test_scalar(self):
        with tempfile.TemporaryDirectory(dir=".") as work:
            src = Path(work) / "control.slime"
            binary = Path(work) / "control"
            src.write_text("pub fn main() { println(86i32 / 2i32) }")
            subprocess.run([os.environ["Z03_SLIMEC"], "build", src, "--rt",
                            "compiler/rt/slime_selfhost_rt.c", "-o", binary], check=True, timeout=20)
            self.assertEqual(subprocess.check_output([binary], text=True, timeout=10), "43\n")

    def test_callback_values(self):
        self.compare("""
            let mut t = create()
            let a = t.insert(Row { n: 12 })
            let b = t.insert(Row { n: 31 })
            let c = t.insert(Row { n: 44 })
            let mut calls = 0i32
            let pair = t.pair_mut(a, c, |mut x, mut y| {
                calls += 1
                x.n += 300
                y.n -= 8
                x.n + y.n
            })
            println(pair.unwrap())
            t.retain_id_mut(|id, mut v| {
                v.n += 7
                id != b
            })
            let miss = t.pair_mut(b, b, |mut x, mut y| {
                calls += 1
                x.n + y.n
            })
            assert miss.is_none()
            println(calls)
            println(t.get(a).unwrap().n)
            println(t.get(c).unwrap().n)
        """, "348\n1\n319\n43\n")

    def test_alias(self):
        self.compare("""
            let mut t = create()
            let a = t.insert(Row { n: 2 })
            let _ = t.pair_mut(a, a, |mut x, mut y| { x.n += y.n })
        """, None)

    def test_reallocation(self):
        self.compare("""
            let mut t = create()
            let a = t.insert(Row { n: 2 })
            let mut sum = 0i32
            t.reserve(65usize)
            for n in 1i32..66i32 {
                assert t.try_insert(Row { n: n }).is_ok()
            }
            for id, row in t {
                assert t.get(id).unwrap().n == row.n
                sum += row.n
            }
            t.clear()
            assert t.get(a).is_none()
            assert t.is_empty()
            println(sum)
        """, "2147\n")


if __name__ == "__main__":
    unittest.main()
