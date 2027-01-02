#!/usr/bin/env python3
"""Independent adversarial review tests for helium-z03-standalone (eae903b2)."""

from __future__ import annotations

import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


class TestReviewHeliumZ03Standalone(unittest.TestCase):
    def setUp(self) -> None:
        self.slime = os.environ["SLIME"]
        self.s2 = os.environ["Z03_SLIMEC"]
        self.cc = os.environ.get("SLIMEC_CC", "clang")

    def run_three_way(self, td: Path, name: str, src: str) -> str:
        p = td / f"{name}.slime"
        p.write_text(src)
        rs = subprocess.run([self.slime, "run", "--no-record", str(p)], capture_output=True, text=True)
        self.assertEqual(rs.returncode, 0, f"{name} rust failed: {rs.stdout}\n{rs.stderr}")
        vm = subprocess.run([self.s2, "run", str(p)], capture_output=True, text=True)
        self.assertEqual(vm.returncode, 0, f"{name} vm failed: {vm.stdout}\n{vm.stderr}")
        nat_bin = td / f"{name}_nat"
        bld = subprocess.run(
            [self.s2, "build", str(p), "--rt", "compiler/rt/slime_selfhost_rt.c", "-o", str(nat_bin)],
            env=dict(os.environ, SLIMEC_CC=self.cc),
            capture_output=True,
            text=True,
        )
        self.assertEqual(bld.returncode, 0, f"{name} c-build failed: {bld.stdout}\n{bld.stderr}")
        nat = subprocess.run([str(nat_bin)], capture_output=True, text=True)
        self.assertEqual(nat.returncode, 0, f"{name} native failed: {nat.stdout}\n{nat.stderr}")
        self.assertEqual(vm.stdout, rs.stdout, f"{name} vm != rust: vm={vm.stdout!r} rs={rs.stdout!r}")
        self.assertEqual(nat.stdout, rs.stdout, f"{name} nat != rust: nat={nat.stdout!r} rs={rs.stdout!r}")
        return rs.stdout

    def run_trap_parity(self, td: Path, name: str, src: str) -> None:
        p = td / f"{name}.slime"
        p.write_text(src)
        rs = subprocess.run([self.slime, "run", "--no-record", str(p)], capture_output=True, text=True)
        vm = subprocess.run([self.s2, "run", str(p)], capture_output=True, text=True)
        nat_bin = td / f"{name}_nat"
        bld = subprocess.run(
            [self.s2, "build", str(p), "--rt", "compiler/rt/slime_selfhost_rt.c", "-o", str(nat_bin)],
            env=dict(os.environ, SLIMEC_CC=self.cc),
            capture_output=True,
            text=True,
        )
        self.assertNotEqual(rs.returncode, 0, f"{name} rust should trap, got 0 ({rs.stdout!r})")
        self.assertNotEqual(vm.returncode, 0, f"{name} vm should trap, got 0 ({vm.stdout!r})")
        self.assertEqual(bld.returncode, 0, f"{name} c-build failed: {bld.stdout}\n{bld.stderr}")
        nat = subprocess.run([str(nat_bin)], capture_output=True, text=True)
        self.assertNotEqual(nat.returncode, 0, f"{name} nat should trap, got 0 ({nat.stdout!r})")

    def test_01_user_struct_gpu_methods_not_swallowed(self) -> None:
        src = """struct Gpu { count: i32 }
impl Gpu {
    fn dispatch(mut self, n: i32) -> i32 {
        self.count = self.count + n
        self.count
    }
    fn draw_instanced(self, n: i32) -> i32 {
        self.count * n
    }
}
pub fn main() {
    let mut g = Gpu { count: 2i32 }
    println(g.dispatch(5i32))
    println(g.draw_instanced(3i32))
}
"""
        with tempfile.TemporaryDirectory(dir=".") as d:
            out = self.run_three_way(Path(d), "user_gpu", src)
            self.assertEqual(out, "7\n21\n")

    def test_02_atomic_u64_bool_boundaries_and_sharing(self) -> None:
        src = """fn bump(a: AtomicU64, d: u64) -> u64 {
    a.fetch_add(d)
}
pub fn main() {
    let u = AtomicU64.new(18446744073709551615u64)
    println(bump(u, 1u64))
    println(u.load())
    u.store(42u64)
    println(u.compare_exchange(99u64, 7u64))
    println(u.load())
    println(u.compare_exchange(42u64, 7u64))
    println(u.load())
    let b = AtomicBool.new(true)
    println(b.load())
    println(b.swap(false))
    println(b.load())
    b.store(true)
    println(b.load())
}
"""
        with tempfile.TemporaryDirectory(dir=".") as d:
            out = self.run_three_way(Path(d), "atomic_edge", src)
            self.assertEqual(out, "18446744073709551615\n0\n42\n42\n42\n7\ntrue\ntrue\nfalse\ntrue\n")

    def test_03_const_struct_swapped_fields_and_nested(self) -> None:
        src = """@copy
struct Inner { a: i32, b: u8 }
@copy
struct Outer { tag: i32, inner: Inner, vals: [i32; 2] }
const CFG: Outer = Outer { vals: [10i32, 20i32], inner: Inner { b: 255u8, a: -7i32 }, tag: 99i32 }
pub fn main() {
    let c = CFG
    println(c.tag)
    println(c.inner.a)
    println(c.inner.b)
    println(c.vals[0usize])
    println(c.vals[1usize])
}
"""
        with tempfile.TemporaryDirectory(dir=".") as d:
            out = self.run_three_way(Path(d), "const_struct", src)
            self.assertEqual(out, "99\n-7\n255\n10\n20\n")

    def test_04_multiline_method_chain_and_enum_shorthand(self) -> None:
        src = """@copy
enum Mode { Low, High }
struct Boxed { v: i32 }
impl Boxed {
    fn add(self, d: i32) -> Boxed { Boxed { v: self.v + d } }
    fn get(self) -> i32 { self.v }
}
fn score(m: Mode) -> i32 {
    match m {
        .Low => 1i32,
        .High => 9i32,
    }
}
pub fn main() {
    let b = Boxed { v: 1i32 }
        .add(4i32)
        .add(10i32)
    println(b.get())
    println(score(.High))
    let m: Mode = .Low
    println(score(m))
}
"""
        with tempfile.TemporaryDirectory(dir=".") as d:
            out = self.run_three_way(Path(d), "multiline_chain", src)
            self.assertEqual(out, "15\n9\n1\n")

    def test_05_bridged_field_index_chain_and_traps(self) -> None:
        src = """struct Inner { arr: Vec<i32> }
struct Outer { inner: Inner, base: usize }
pub fn main() {
    let mut a: Vec<i32> = Vec.new()
    a.push(10i32); a.push(20i32); a.push(30i32); a.push(40i32); a.push(50i32)
    let mut o = Outer { inner: Inner { arr: a }, base: 1usize }
    let k = 1usize
    println(o.inner.arr[o.base + k * 2usize])
    o.inner.arr[k] = 99i32
    println(o.inner.arr[k])
}
"""
        oob = """struct Inner { arr: Vec<i32> }
struct Outer { inner: Inner }
pub fn main() {
    let mut a: Vec<i32> = Vec.new()
    a.push(10i32); a.push(20i32)
    let o = Outer { inner: Inner { arr: a } }
    let k = 2usize
    println(o.inner.arr[k + 1usize])
}
"""
        div0 = """struct Inner { arr: Vec<i32> }
struct Outer { inner: Inner }
pub fn main() {
    let mut a: Vec<i32> = Vec.new()
    a.push(10i32); a.push(20i32)
    let o = Outer { inner: Inner { arr: a } }
    let d = 0usize
    println(o.inner.arr[1usize / d])
}
"""
        with tempfile.TemporaryDirectory(dir=".") as d:
            td = Path(d)
            self.assertEqual(self.run_three_way(td, "bridge_ok", src), "40\n99\n")
            self.run_trap_parity(td, "bridge_oob", oob)
            self.run_trap_parity(td, "bridge_div0", div0)

    def test_06_mut_field_move_sibling_read_and_trap(self) -> None:
        src = """struct Pair { xs: Vec<i32>, ys: Vec<i32>, tag: i32 }
fn push_tag(mut v: Vec<i32>, t: i32) -> i32 {
    v.push(t)
    v.len().to_i32()
}
fn swap_push(mut a: Vec<i32>, mut b: Vec<i32>) -> i32 {
    a.push(7i32)
    b.push(8i32)
    a.len().to_i32() + b.len().to_i32()
}
pub fn main() {
    let mut x: Vec<i32> = Vec.new()
    x.push(1i32)
    let mut y: Vec<i32> = Vec.new()
    y.push(2i32)
    let mut p = Pair { xs: x, ys: y, tag: 5i32 }
    let n = push_tag(mut p.xs, p.tag)
    println(n)
    println(p.xs[1usize])
    let tot = swap_push(mut p.xs, mut p.ys)
    println(tot)
    println(p.xs[2usize])
    println(p.ys[1usize])
}
"""
        trap = """struct Holder { xs: Vec<i32> }
fn boom(mut v: Vec<i32>) -> i32 {
    v.push(1i32)
    assert(false)
    0i32
}
pub fn main() {
    let mut x: Vec<i32> = Vec.new()
    x.push(1i32)
    let mut h = Holder { xs: x }
    println(boom(mut h.xs))
}
"""
        with tempfile.TemporaryDirectory(dir=".") as d:
            td = Path(d)
            self.assertEqual(self.run_three_way(td, "mut_field_ok", src), "2\n5\n5\n7\n8\n")
            self.run_trap_parity(td, "mut_field_trap", trap)


if __name__ == "__main__":
    unittest.main()
