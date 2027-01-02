"""Cross-engine probes for generational table methods and callback outputs."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

SLIME = Path(os.environ["SLIME_BIN"]).resolve()
WASM = """
const mod = new WebAssembly.Module(require('fs').readFileSync('out/main.wasm'));
const api = new WebAssembly.Instance(mod).exports;
const result = api.main();
const trap = new DataView(api.memory.buffer).getUint32(api.__slime_trap_code.value,true);
if (trap) throw Error('unexpected trap: '+trap);
console.log(result);
"""

HEADER = """
@copy struct Row { n: i32, flag: bool }
pub fn main() -> i32 {
    let mut t: table<Row> = table.new()
"""


class TableCallbacks(unittest.TestCase):
    def exercise(self, body, expected, functions=""):
        with tempfile.TemporaryDirectory() as work:
            source = Path(work) / "main.slime"
            source.write_text(functions + HEADER + body + "\n}")
            for backend in ("vm", "jit", "native", "wasm"):
                with self.subTest(backend=backend):
                    if backend == "wasm":
                        build = subprocess.run([SLIME, "build", source, "--target", "wasm", "-o", "out"],
                                               cwd=work, text=True, capture_output=True, timeout=30)
                        self.assertEqual(build.returncode, 0, build.stdout + build.stderr)
                        output = subprocess.check_output(["node", "-e", WASM], cwd=work, timeout=10)
                        result = int(output)
                    else:
                        run = subprocess.run([SLIME, "run", source, "--no-record", "--json",
                                              "--backend", backend], cwd=work, text=True,
                                             capture_output=True, timeout=30)
                        self.assertEqual(run.returncode, 0, run.stderr + run.stdout)
                        result = json.loads(run.stdout)["result"]
                    self.assertEqual(result, expected)

    def test_control(self):
        self.exercise("""
            let id = t.insert(Row { n: 35i32, flag: true })
            t.get(id).unwrap().n
        """, 35)

    def test_reserve_and_clear(self):
        self.exercise("""
            let a = t.insert(Row { n: 0, flag: true })
            t.reserve(2usize)
            if t.try_insert(Row { n: 1, flag: true }).is_err() { return 1 }
            if t.try_insert(Row { n: 2, flag: true }).is_err() { return 2 }
            t.clear()
            if !t.is_empty() { return 3 }
            let Ok(b) = t.try_insert(Row { n: 41, flag: false }) else { return 4 }
            if t.get(a).is_some() { return 5 }
            t.get(b).unwrap().n
        """, 41)

    def test_retain_id_mut(self):
        self.exercise("""
            let a = t.insert(Row { n: 1, flag: false })
            let b = t.insert(Row { n: 2, flag: true })
            let c = t.insert(Row { n: 3, flag: true })
            let mut visits = 0i32
            t.retain_id_mut(|id, mut row| {
                visits += 1
                row.n += visits
                id != a && row.flag
            })
            if t.get(a).is_some() || t.len() != 2usize { return 0 }
            visits * 100 + t.get(b).unwrap().n * 10 + t.get(c).unwrap().n
        """, 346)

    def test_id_after_reuse_and_compaction(self):
        self.exercise("""
            let stale = t.insert(Row { n: 1, flag: true })
            let first = t.insert(Row { n: 2, flag: true })
            let middle = t.insert(Row { n: 3, flag: true })
            let _ = t.remove(stale)
            let reused = t.insert(Row { n: 4, flag: true })
            let mut foreign: table<Row> = table.new()
            let other = foreign.insert(Row { n: 1, flag: true })
            let mut trace = 0i32
            t.retain_id_mut(|id, mut row| {
                if id == stale || id == other { return false }
                if id == middle { row.n += 5 }
                trace = 10 * trace + row.n
                id != first
            })
            if t.len() != 2usize || t.get(first).is_some() { return 0 }
            trace + t.get(middle).unwrap().n + t.get(reused).unwrap().n
        """, 296)

    def test_clear_owned_rows(self):
        self.exercise("""
            let mut lines: table<Line> = table.new()
            let old = lines.insert(Line { text: String.from("alpha") })
            let _ = lines.insert(Line { text: String.from("beta") })
            lines.clear()
            if !lines.is_empty() || lines.get(old).is_some() { return 0 }
            let Ok(id) = lines.try_insert(Line { text: String.from("after") }) else { return 1 }
            lines.remove(id).unwrap().text.len().to_i32()
        """, 5, functions="struct Line { text: String }")

    def test_named_callbacks(self):
        self.exercise("""
            let one = t.insert(Row { n: 2, flag: false })
            let two = t.insert(Row { n: 4, flag: true })
            let Some(answer) = t.pair_mut(one, two, combine) else { return 1 }
            t.retain_id_mut(keep)
            if t.get(one).is_some() { return 2 }
            answer * 10 + t.get(two).unwrap().n
        """, 138, functions="""
            fn combine(mut first: Row, mut second: Row) -> i32 {
                first.n += 4
                second.n += 3
                first.n + second.n
            }
            fn keep(id: Id<Row>, mut row: Row) -> bool {
                row.n += 1
                row.flag
            }
        """)

    def test_owned_pair_payload(self):
        self.exercise("""
            let one = t.insert(Row { n: 2, flag: true })
            let two = t.insert(Row { n: 4, flag: false })
            let Some(answer) = t.pair_mut(one, two, |mut a, mut b| {
                a.n += b.n
                String.from("six")
            }) else { return 1 }
            answer.len().to_i32() + t.get(one).unwrap().n
        """, 9)

    def test_pair_result(self):
        self.exercise("""
            let a = t.insert(Row { n: 4, flag: false })
            let b = t.insert(Row { n: 9, flag: true })
            let mut calls = 0i32
            let result = t.pair_mut(b, a, |mut x, mut y| {
                calls += 1
                x.n += 3
                y.n -= 1
                x.n - y.n
            })
            let _ = t.remove(a)
            if t.pair_mut(a, b, |mut x, mut y| { calls += 1; x.n + y.n }).is_some() { return 0 }
            calls * 1000 + result.unwrap() * 100 + t.get(b).unwrap().n
        """, 1912)


if __name__ == "__main__":
    unittest.main()
