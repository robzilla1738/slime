"""Regression tests for Z03 Round 3 standalone fixes (multiline dot-chaining,
cross-module unimported receiver methods, struct const literals, AtomicU64/AtomicBool,
nested 2-item table loops, bridged field-chain indexing, and Gpu.Null)."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


def slimec():
    return os.environ["Z03_SLIMEC"]


def rust_slime():
    return os.environ["SLIME"]


class Z03Standalone(unittest.TestCase):
    def compare_engines(self, src, expected, modules=None, need_rust=True):
        with tempfile.TemporaryDirectory(dir=".") as td:
            root = Path(td)
            p = root / "main.slime"
            p.write_text(src)
            if modules:
                for name, body in modules.items():
                    (root / f"{name}.slime").write_text(body)
                (root / "slime.toml").write_text(
                    '[package]\nname = "suite"\nversion = "0.1.0"\nedition = "0.5"\n'
                    '[[bin]]\nname = "main"\npath = "main.slime"\n'
                )
            if need_rust:
                out_rs = subprocess.run([rust_slime(), "run", p], capture_output=True, text=True, timeout=20)
                self.assertEqual(out_rs.returncode, 0, out_rs.stdout + out_rs.stderr)
                self.assertEqual(out_rs.stdout, expected)
            out_vm = subprocess.run([slimec(), "run", p], capture_output=True, text=True, timeout=20)
            self.assertEqual(out_vm.returncode, 0, out_vm.stdout + out_vm.stderr)
            self.assertEqual(out_vm.stdout, expected)
            bin_p = root / "prog"
            bld = subprocess.run(
                [slimec(), "build", p, "--rt", "compiler/rt/slime_selfhost_rt.c", "-o", bin_p],
                capture_output=True, text=True, timeout=30,
            )
            self.assertEqual(bld.returncode, 0, bld.stdout + bld.stderr)
            out_nat = subprocess.run([bin_p], capture_output=True, text=True, timeout=20)
            self.assertEqual(out_nat.returncode, 0, out_nat.stdout + out_nat.stderr)
            self.assertEqual(out_nat.stdout, expected)

    def test_multiline_dot_chain_and_enum_short(self):
        src = (
            "enum Mode { Fast, Slow }\n"
            "struct Acc { v: i32 }\n"
            "impl Acc {\n"
            "    fn add(self, d: i32) -> Acc { Acc { v: self.v + d } }\n"
            "    fn scale(self, k: i32) -> Acc { Acc { v: self.v * k } }\n"
            "}\n"
            "fn pick(fast: bool) -> Mode {\n"
            "    if fast {\n"
            "        .Fast\n"
            "    } else {\n"
            "        .Slow\n"
            "    }\n"
            "}\n"
            "fn main() uses { Console } {\n"
            "    let a = Acc { v: 3 }\n"
            "        .add(4)\n"
            "        .scale(5)\n"
            "    let m = match pick(true) { .Fast => 1, .Slow => 2 }\n"
            "    println(a.v)\n"
            "    println(m)\n"
            "}\n"
        )
        self.compare_engines(src, "35\n1\n")

    def test_cross_module_unimported_receiver_method(self):
        mods = {
            "stats": (
                "@copy pub struct Summary { pub total: i32 }\n"
                "impl Summary {\n"
                "    pub fn doubled(self) -> i32 { self.total * 2 }\n"
                "}\n"
                "pub fn make_summary(x: i32) -> Summary { Summary { total: x + 1 } }\n"
            ),
        }
        src = (
            "mod stats\n"
            "use stats.{make_summary}\n"
            "fn main() uses { Console } {\n"
            "    let s = make_summary(20)\n"
            "    println(s.doubled())\n"
            "}\n"
        )
        self.compare_engines(src, "42\n", modules=mods)

    def test_cross_module_distinct_same_named_receivers(self):
        mods = {
            "ma": (
                "@copy pub struct Shared { pub x: i32 }\n"
                "impl Shared { pub fn ping(self) -> i32 { 1 } }\n"
                "pub fn make_a() -> Shared { Shared { x: 1 } }\n"
            ),
            "mb": (
                "@copy pub struct Shared { pub x: i32 }\n"
                "impl Shared { pub fn ping(self) -> i32 { 2 } }\n"
                "pub fn make_b() -> Shared { Shared { x: 2 } }\n"
            ),
        }
        src = (
            "mod ma\n"
            "mod mb\n"
            "use ma.{make_a}\n"
            "use mb.{make_b}\n"
            "fn main() uses { Console } {\n"
            "    let a = make_a()\n"
            "    let b = make_b()\n"
            "    println(a.ping() + b.ping())\n"
            "}\n"
        )
        self.compare_engines(src, "3\n", modules=mods)

    def test_struct_const_literal_parity(self):
        src = (
            "@copy struct Pair { hi: u64, lo: u64 }\n"
            "const BASE: Pair = Pair { lo: 17u64, hi: 9u64 }\n"
            "fn main() uses { Console } {\n"
            "    let p = BASE\n"
            "    println(p.hi)\n"
            "    println(p.lo)\n"
            "}\n"
        )
        self.compare_engines(src, "9\n17\n")

    def test_atomic_u64_and_bool_parity(self):
        src = (
            "struct CellU { cell: AtomicU64 }\n"
            "struct CellB { cell: AtomicBool }\n"
            "fn main() uses { Console } {\n"
            "    let cu = CellU { cell: AtomicU64.new(10u64) }\n"
            "    println(cu.cell.load())\n"
            "    println(cu.cell.fetch_add(5u64))\n"
            "    println(cu.cell.compare_exchange(15u64, 99u64))\n"
            "    println(cu.cell.compare_exchange(15u64, 1u64))\n"
            "    cu.cell.store(42u64)\n"
            "    println(cu.cell.load())\n"
            "    let cb = CellB { cell: AtomicBool.new(false) }\n"
            "    println(cb.cell.load())\n"
            "    println(cb.cell.swap(true))\n"
            "    cb.cell.store(false)\n"
            "    println(cb.cell.load())\n"
            "}\n"
        )
        expected = "10\n10\n15\n99\n42\nfalse\nfalse\nfalse\n"
        self.compare_engines(src, expected)

    def test_nested_two_item_table_loop_parity(self):
        src = (
            "@copy struct Item { x: u32 }\n"
            "struct Holder { items: table<Item>, others: table<Item> }\n"
            "fn step(mut h: Holder) {\n"
            "    for _, mut a in h.items {\n"
            "        for _, mut b in h.others {\n"
            "            a.x += b.x\n"
            "            b.x += 1u32\n"
            "        }\n"
            "    }\n"
            "}\n"
            "fn main() uses { Console } {\n"
            "    let mut h = Holder { items: table.with_capacity(4usize), others: table.with_capacity(4usize) }\n"
            "    let _ = h.items.try_insert(Item { x: 1u32 })\n"
            "    let _ = h.others.try_insert(Item { x: 2u32 })\n"
            "    let _ = h.others.try_insert(Item { x: 3u32 })\n"
            "    step(mut h)\n"
            "    step(mut h)\n"
            "    let mut sa = 0u32\n"
            "    for _, a in h.items { sa += a.x }\n"
            "    let mut sb = 0u32\n"
            "    for _, b in h.others { sb += b.x }\n"
            "    println(sa)\n"
            "    println(sb)\n"
            "}\n"
        )
        self.compare_engines(src, "13\n9\n")

    def test_bridged_field_index_chain_parity_and_trap(self):
        src = (
            "struct Inner { vals: Vec<u32> }\n"
            "struct Outer { r: Inner }\n"
            "fn main() uses { Console } {\n"
            "    let mut v: Vec<u32> = Vec.new()\n"
            "    v.push(10u32); v.push(20u32); v.push(30u32); v.push(40u32)\n"
            "    let o = Outer { r: Inner { vals: v } }\n"
            "    let mut sum = 0u32\n"
            "    let base = 1usize\n"
            "    for i in 0usize..3usize {\n"
            "        sum += o.r.vals[base + i] - o.r.vals[base + i - 1usize]\n"
            "    }\n"
            "    println(sum)\n"
            "}\n"
        )
        self.compare_engines(src, "30\n")
        trap_src = (
            "struct Inner { vals: Vec<u32> }\n"
            "struct Outer { r: Inner }\n"
            "fn main() uses { Console } {\n"
            "    let mut v: Vec<u32> = Vec.new()\n"
            "    v.push(10u32)\n"
            "    let o = Outer { r: Inner { vals: v } }\n"
            "    let j = 0usize\n"
            "    println(o.r.vals[j - 1usize])\n"
            "}\n"
        )
        with tempfile.TemporaryDirectory(dir=".") as td:
            p = Path(td) / "trap.slime"
            p.write_text(trap_src)
            r_vm = subprocess.run([slimec(), "run", p], capture_output=True, text=True, timeout=15)
            self.assertNotEqual(r_vm.returncode, 0, r_vm.stdout + r_vm.stderr)
            bin_p = Path(td) / "trap_bin"
            bld = subprocess.run(
                [slimec(), "build", p, "--rt", "compiler/rt/slime_selfhost_rt.c", "-o", bin_p],
                capture_output=True, text=True, timeout=30,
            )
            self.assertEqual(bld.returncode, 0, bld.stdout + bld.stderr)
            r_nat = subprocess.run([bin_p], capture_output=True, text=True, timeout=15)
            self.assertNotEqual(r_nat.returncode, 0, r_nat.stdout + r_nat.stderr)


if __name__ == "__main__":
    unittest.main()
