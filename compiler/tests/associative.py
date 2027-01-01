"""VM insertion order, lookups, projection writes and rehashing."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

import generic_calls


class Associative(unittest.TestCase):
    def compare(self, source):
        with tempfile.TemporaryDirectory(dir=".") as work:
            path = Path(work) / "main.slime"
            path.write_text(source)
            for env in ("SLIME", "Z03_SLIMEC"):
                with self.subTest(compiler=env):
                    proc = subprocess.run([os.environ[env], "test", path, "--json", "--no-record"],
                                          text=True, capture_output=True, timeout=20)
                    self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
                    report = json.loads(proc.stdout)
                    self.assertEqual((report["passed"], report["failed"]), (1, 0))

    def test_exchange(self):
        generic_calls.GenericCalls.compare(self, """
            struct Pair { a: i32, b: i32 }
            pub fn main() {
                let mut p = Pair { a: 7, b: 3 }
                swap(mut p.a, mut p.b)
                let n = replace(mut p.b, take 8)
                println(n)
                println(p.a * 10 + p.b)
                let mut label = String.from("start")
                let old = replace(mut label, take String.from("finish"))
                println(old.as_str())
                println(label.as_str())
            }
        """, "7\n38\nstart\nfinish\n")

    def test_exchange_errors(self):
        with tempfile.TemporaryDirectory(dir=".") as work:
            path = Path(work) / "main.slime"
            for command, code in [
                ("let mut v=7; let old=replace(mut v, 8)", "E0406"),
                ("let mut a=[1i32,2]; swap(mut a[0usize], mut a[1usize])", "E0405"),
                ("let mut x=2; swap(mut x, mut x)", "E0404"),
            ]:
                path.write_text("pub fn main() { " + command + " }")
                for env in ("SLIME", "Z03_SLIMEC"):
                    with self.subTest(compiler=env, command=command):
                        run = subprocess.run([os.environ[env], "check", path],
                                             text=True, capture_output=True, timeout=15)
                        self.assertNotEqual(run.returncode, 0)
                        self.assertIn(code, run.stdout + run.stderr)

    def test_projected_key_update(self):
        self.compare("""
            struct Pair { x: i32, y: i32 }
            test "keys are not offsets" {
                let mut m: Map<i32, Pair> = Map.new()
                m.insert(99, Pair { x: 1, y: 2 })
                m.insert(0, Pair { x: 3, y: 4 })
                m[99].x += 6
                m[0].y = 5
                assert m[99].x == 7 && m[99].y == 2
                assert m[0].x == 3 && m[0].y == 5
            }
        """)

    def test_key_and_value_types(self):
        with tempfile.TemporaryDirectory(dir=".") as work:
            path = Path(work) / "main.slime"
            for op in ("items.insert(8, true)", "items.insert(true, 9)", "let result=items.get(false)"):
                path.write_text("pub fn main() { let mut items: Map<i32,i32> = Map.new(); " + op + " }")
                for env in ("SLIME", "Z03_SLIMEC"):
                    with self.subTest(compiler=env, op=op):
                        run = subprocess.run([os.environ[env], "check", path],
                                             text=True, capture_output=True, timeout=15)
                        self.assertNotEqual(run.returncode, 0)
                        self.assertIn("E0301", run.stdout + run.stderr)

    def test_standard_clients(self):
        for module, count in [
            ("map", 2), ("set", 1), ("verify", 6), ("collections", 10), ("xml", 1), ("smallvec", 1),
        ]:
            with self.subTest(module=module):
                path = Path("std") / (module + ".slime")
                result = subprocess.run([os.environ["Z03_SLIMEC"], "test", path, "--json", "--no-record"],
                                        text=True, capture_output=True, timeout=30)
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                data = json.loads(result.stdout)
                self.assertEqual((data["passed"], data["failed"]), (count, 0))

    def test_control(self):
        self.compare("""
            test "sequence ordinary order" {
                let rows = [8u32, 4u32, 1u32]
                let mut out = 0u32
                for k in rows { out = out * 10u32 + k }
                assert out == 841u32
            }
        """)

    def test_map_order_and_projection(self):
        self.compare("""
            struct Totals { entries: Map<i32, i32> }
            test "updates preserve order, removal and reinsertion append" {
                let mut state = Totals { entries: Map.with_capacity(2usize) }
                state.entries.insert(1, 31)
                state.entries.insert(2, 32)
                state.entries.insert(3, 33)
                state.entries.insert(4, 34)
                state.entries.insert(1, 41)
                assert state.entries.get(1) == Some(41)
                assert state.entries.remove(2) == Some(32)
                assert state.entries.remove(2) == None
                state.entries.insert(2, 42)
                let mut keys = 0
                let mut total = 0
                for k, v in state.entries {
                    keys = keys * 10 + k
                    total += v
                }
                assert keys == 1342 && total == 150
                assert state.entries.swap_remove(3) == Some(33)
                assert state.entries[1] == 41
                assert state.entries.get(3) == None
                keys = 0
                for k, _ in state.entries { keys = keys * 10 + k }
                assert keys == 124
                state.entries.clear()
                assert state.entries.is_empty()
            }
        """)

    def test_string_views(self):
        self.compare("""
            test "exact borrowed string keys" {
                let mut data: Map<String, i32> = Map.new()
                data.insert(String.from(""), 0)
                data.insert(String.from("a"), -1)
                data.insert(String.from("α"), 8)
                data.insert(String.from("α"), 9)
                assert data.contains_key("") && data.len() == 3usize
                assert data.get("α") == Some(9)
                assert data.remove("a") == Some(-1)
                assert !data.contains_key("a")
                assert data.get("") == Some(0)
            }
        """)

    def test_set_growth_and_compaction(self):
        self.compare("""
            test "insert remove grow compact and iterate" {
                let mut s: Set<u32> = Set.with_capacity(1usize)
                for i in 0u32..130u32 {
                    assert s.insert(i * 64u32)
                    assert !s.insert(i * 64u32)
                }
                for i in 0u32..130u32 {
                    if i % 3u32 != 1u32 { assert s.remove(i * 64u32) }
                }
                let mut n = 1u32
                for x in s {
                    assert x == n * 64u32
                    n += 3u32
                }
                assert n == 130u32 && s.len() == 43usize
                for i in 0u32..130u32 {
                    assert s.contains(i * 64u32) == (i % 3u32 == 1u32)
                }
                assert !s.remove(0u32)
                assert s.insert(0u32)
                assert s.swap_remove(64u32)
                assert s.contains(0u32)
            }
        """)

    def test_composite_keys(self):
        self.compare("""
            test "tuple and alternative identity" {
                let mut m: Map<(Option<i32>, bool), i32> = Map.new()
                m.insert((Some(0), false), 7)
                m.insert((Some(0), true), 9)
                m.insert((None, true), 11)
                assert m.get((Some(0), true)) == Some(9)
                assert m.get((None, true)) == Some(11)
                assert m.get((None, false)) == None
            }
        """)


if __name__ == "__main__":
    unittest.main()
