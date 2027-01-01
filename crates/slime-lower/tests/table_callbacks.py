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
    def exercise(self, body, expected):
        with tempfile.TemporaryDirectory() as work:
            source = Path(work) / "main.slime"
            source.write_text(HEADER + body + "\n}")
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
