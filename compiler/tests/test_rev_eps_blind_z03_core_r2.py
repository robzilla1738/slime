"""Round 2 review tests for v0.1.0/fix/helium2-z03-core.

Covers edge cases probed after Round 2 fixes:
  - Run.diff equality on String, str, and f64 (-0.0 vs +0.0): VM vs Native parity
  - Owning Tape<Msg> get (matched & bound) + Run.first returning None (0 leaks)
  - Rejecting bogus static/instance AtomicU64/AtomicBool methods and wrong arity
  - Rejecting mismatched array lengths on assignment ([float; 3] = [f32; 4])
"""
from __future__ import annotations

import os
import re
import subprocess
import tempfile
import unittest
from pathlib import Path

from test_rev_eps_blind_z03_core import TRK_HEADER, TRK_IMPL


class RevEpsBlindZ03CoreR2(unittest.TestCase):
    def setUp(self):
        self.s2 = os.environ["Z03_SLIMEC"]
        self.slime = os.environ["SLIME"]
        self.cc = os.environ.get("SLIMEC_CC", "clang")
        self.root = Path(__file__).resolve().parents[2]
        self.rt = str(self.root / "compiler/rt/slime_selfhost_rt.c")

    def _run_tracked(self, td: Path, name: str, src: str):
        p = td / f"{name}.slime"
        p.write_text(src)
        vm = subprocess.run([self.s2, "run", str(p)], capture_output=True, text=True, timeout=30)
        self.assertEqual(vm.returncode, 0, f"{name} VM failed:\n{vm.stdout}\n{vm.stderr}")

        c_path = td / f"{name}.c"
        emit = subprocess.run([self.s2, "emit-c", "-o", str(c_path), str(p)], capture_output=True, text=True, timeout=30)
        self.assertEqual(emit.returncode, 0, f"{name} emit-c failed:\n{emit.stdout}\n{emit.stderr}")

        trk_h = td / "rev_eps_trk.h"
        trk_c = td / "rev_eps_trk.c"
        trk_h.write_text(TRK_HEADER)
        trk_c.write_text(TRK_IMPL)
        trk_o = td / "rev_eps_trk.o"
        rt_o = td / f"{name}_rt.o"
        prog_o = td / f"{name}_prog.o"
        bin_p = td / f"{name}_trk"
        for cmd in (
            [self.cc, "-std=c11", "-O1", "-g", "-c", str(trk_c), "-o", str(trk_o)],
            [self.cc, "-std=c11", "-O1", "-g", "-include", str(trk_h), "-c", self.rt, "-o", str(rt_o)],
            [self.cc, "-std=c11", "-O1", "-g", "-include", str(trk_h), "-c", str(c_path), "-o", str(prog_o)],
            [self.cc, "-std=c11", "-O1", "-g", str(prog_o), str(rt_o), str(trk_o), "-lm", "-pthread", "-o", str(bin_p)],
        ):
            r = subprocess.run(cmd, capture_output=True, text=True, timeout=30)
            self.assertEqual(r.returncode, 0, f"{name} clang failed:\n{r.stderr}")

        run = subprocess.run([str(bin_p)], capture_output=True, text=True, timeout=30)
        self.assertEqual(run.returncode, 0, f"{name} native failed rc={run.returncode}:\n{run.stderr}")
        self.assertEqual(run.stdout, vm.stdout, f"{name} native stdout != VM stdout")
        m = re.search(r"TRK_LEAKS=(\d+) TRK_BYTES=(\d+) TRK_INVALID=(\d+) TRK_DOUBLE=(\d+)", run.stderr)
        self.assertIsNotNone(m, f"{name} missing tracker line: {run.stderr!r}")
        self.assertEqual(tuple(map(int, m.groups())), (0, 0, 0, 0), f"{name} leak/error: {run.stderr!r}")

    def test_diff_string_str_and_f64_neg_zero_parity(self):
        src = r'''
@world pub struct W { pub label: String, pub v: f64, pub n: i32 }
@copy pub struct I { pub d: i32 }
@params pub struct P { pub m: i32 }
@step
pub fn step_w(mut w: W, inp: I, p: P) {
    w.n += inp.d * p.m
    w.v = if p.m == 1 { 0.0f64 } else { -0.0f64 }
}
pub fn main() {
    let tape = Tape.generate(4u32, |t| I { d: t.to_i32() })
    let r1 = simulate(W { label: String.from("same"), v: 0.0f64, n: 0 }, tape, ticks: 4, params: P { m: 1 })
    let r2 = simulate(W { label: String.from("same"), v: -0.0f64, n: 0 }, tape, ticks: 4, params: P { m: 2 })
    assert r1.diff(r1, |s| s.label.clone()).expect("d_self") == None
    assert r1.diff(r2, |s| s.label.clone()).expect("d_str") == None
    assert r1.diff(r2, |s| s.v).expect("d_f64") == None
    let d_n = r1.diff(r2, |s| s.n).expect("d_n").expect("some")
    assert d_n.tick == 2u32 && d_n.left == 1 && d_n.right == 2
    println("ok")
}
'''
        with tempfile.TemporaryDirectory(dir=".") as td:
            self._run_tracked(Path(td), "diff_eq", src)

    def test_owning_tape_get_and_first_none_zero_leaks(self):
        src = r'''
@world pub struct W { pub label: String, pub n: i32 }
pub struct Msg { pub text: String, pub v: i32 }
@params pub struct P { pub mult: i32 }
@step
pub fn step_w(mut w: W, inp: Msg, p: P) {
    w.n += inp.v * p.mult
    w.label.push_str(inp.text.as_str())
}
pub fn main() {
    let tape = Tape.generate(10u32, |t| Msg { text: String.from("x"), v: t.to_i32() + 1 })
    let mut k = 0
    while k < 10 {
        let g = tape.get(0u32).expect("g0")
        assert g.text.as_str() == "x" && g.v == 1
        match tape.get(1u32) { Some(m) => { assert m.v == 2 }, None => { assert false } }
        let r1 = simulate(W { label: String.from("s"), n: 0 }, tape, ticks: 10, params: P { mult: 1 })
        assert r1.first(|s| s.n > 9999) == None
        k += 1
    }
    println("ok")
}
'''
        with tempfile.TemporaryDirectory(dir=".") as td:
            self._run_tracked(Path(td), "tape_owning_get", src)

    def test_atomic_bogus_methods_and_array_len_mismatch_rejected(self):
        with tempfile.TemporaryDirectory(dir=".") as td:
            root = Path(td)
            for idx, expr in enumerate((
                "AtomicU64.bogus()",
                "AtomicBool.bogus()",
                "AtomicU64.new(0u64, 1u64)",
                "AtomicBool.new(false).fetch_add(1u64)",
                "AtomicU64.new(0u64).bogus()",
                "AtomicBool.new(false).bogus()",
            )):
                p = root / f"at_{idx}.slime"
                p.write_text(f"pub fn main() {{ let _ = {expr} }}\n")
                r = subprocess.run([self.s2, "check", str(p)], capture_output=True, text=True, timeout=15)
                self.assertNotEqual(r.returncode, 0, f"{expr} unexpectedly accepted")
                self.assertIn("E0310", r.stdout + r.stderr)

            pa = root / "arr_mismatch.slime"
            pa.write_text(
                "pub fn main() {\n"
                "    let mut a = [1.0, 2.0, 3.0]\n"
                "    let b: [f32; 4] = [1.0f32, 2.0f32, 3.0f32, 4.0f32]\n"
                "    a = b\n"
                "}\n"
            )
            ra = subprocess.run([self.s2, "check", str(pa)], capture_output=True, text=True, timeout=15)
            self.assertNotEqual(ra.returncode, 0)
            self.assertIn("E0301", ra.stdout + ra.stderr)


if __name__ == "__main__":
    unittest.main()
