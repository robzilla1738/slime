"""Public table method contracts checked through all seed execution backends."""
import subprocess
import tempfile
from pathlib import Path
import unittest

import table_callbacks


class TableApi(unittest.TestCase):
    exercise = table_callbacks.TableCallbacks.exercise

    def test_control_pair(self):
        self.exercise("""
            let a = t.insert(Row { n: 3, flag: false })
            let _ = t.insert(Row { n: 7, flag: true })
            t.for_each_pair_mut(|mut x, mut y| { x.n += y.n })
            t.get(a).unwrap().n
        """, 10)

    def test_capacity_after_clear(self):
        self.exercise("""
            t.reserve(7usize)
            let cap = t.capacity()
            if cap < 7usize { return 0 }
            let _ = t.insert(Row { n: 1, flag: false })
            t.clear()
            if t.capacity() == cap { 31 } else { 2 }
        """, 31)

    def test_no_growth_after_reserve(self):
        self.exercise("""
            t.reserve(47usize)
            let cap = t.capacity()
            for i in 0usize..47usize {
                if t.try_insert(Row { n: i.to_i32(), flag: true }).is_err() { return i.to_i32() }
            }
            if t.capacity() != cap { return 99 }
            t.len().to_i32()
        """, 47)

    def test_mutation_when_live(self):
        self.exercise("""
            let old = t.insert(Row { n: 3, flag: false })
            let _ = t.remove(old)
            let id = t.insert(Row { n: 5, flag: true })
            let mut count = 0i32
            if t.with_mut(old, |mut x| { count += 100; x.n }).is_some() { return 0 }
            let n = t.with_mut(id, |mut x| { count += 1; x.n += 7; x.flag = false; x.n + 1 })
            let row = t.get(id).unwrap()
            if row.flag { return 1 }
            count * 100 + n.unwrap() + row.n
        """, 125)

    def test_pair_ids_reuse(self):
        self.exercise("""
            let a = t.insert(Row { n: 2, flag: false })
            let old = t.insert(Row { n: 7, flag: true })
            let b = t.insert(Row { n: 3, flag: false })
            let _ = t.remove(old)
            let c = t.insert(Row { n: 4, flag: true })
            let mut sum = 0i32
            t.for_each_pair_id_mut(|i, mut x, j, mut y| {
                if i == a && j == b { sum += 1 }
                if i == a && j == c { sum += 10 }
                if i == b && j == c { sum += 100 }
                if i == old || j == old { sum -= 500 }
                x.n += 2
                y.n += 5
            })
            sum + t.get(a).unwrap().n + t.get(b).unwrap().n + t.get(c).unwrap().n
        """, 141)

    def test_owned_row_and_output(self):
        self.exercise("""
            let mut lines: table<Line> = table.new()
            let id = lines.insert(Line { text: String.from("abc") })
            let Some(out) = lines.with_mut(id, replace) else { return 0 }
            out.len().to_i32() * 10 + lines.remove(id).unwrap().text.len().to_i32()
        """, 56, functions="""
            struct Line { text: String }
            fn replace(mut x: Line) -> String {
                x.text.push_str("def")
                String.from("hello")
            }
        """)

    def test_named_indexed(self):
        self.exercise("""
            let _ = t.insert(Row { n: 3, flag: false })
            let b = t.insert(Row { n: 7, flag: true })
            t.for_each_pair_id_mut(add)
            let _ = t.with_mut(b, |mut y| { y.n += 2 })
            t.get(b).unwrap().n
        """, 12, functions="""
            fn add(i: Id<Row>, mut x: Row, j: Id<Row>, mut y: Row) {
                if i != j { y.n += x.n }
            }
        """)

    def test_bad_table_calls(self):
        for call in ("t.reserve()", "t.clear(2usize)", "t.insert()", "t.get(false)",
                     "t.pair_mut(1,2,3)", "t.with_mut(id, |x| { x.n })",
                     "t.with_mut(id, |mut x| { t.clear() })",
                     "t.for_each_pair_id_mut(|i, mut x, j, mut y| { t.clear() })"):
            with self.subTest(call=call), tempfile.TemporaryDirectory() as work:
                source = Path(work) / "main.slime"
                source.write_text(table_callbacks.HEADER + """
                    let id = t.insert(Row { n: 0, flag: false })
                    let _ = """ + call + "\n0i32\n}")
                run = subprocess.run([table_callbacks.SLIME, "check", source], cwd=work, text=True,
                                     capture_output=True, timeout=10)
                self.assertGreater(run.returncode, 0, run.stderr + run.stdout)
                self.assertNotIn("panicked", run.stderr)


if __name__ == "__main__":
    unittest.main()
