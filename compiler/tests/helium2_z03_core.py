"""Parity, memory-safety, and corpus regression suite for Z03 core fixes.

Environment:
  Z03_SLIMEC  path to stage2 self-hosted slimec binary
  SLIME       path to Rust slime binary (optional for corpus-only runs)
  SLIMEC_CC   optional C compiler override (defaults to clang)
"""
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

REPO = Path(__file__).resolve().parents[2]
RT = str(REPO / "compiler" / "rt" / "slime_selfhost_rt.c")
WASM_HOST = str(REPO / "runtime" / "slime-rt-web" / "slime_host.mjs")

NODE_WASM_RUNNER = r"""
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";
const wasmPath = process.argv[2];
const hostPath = process.argv[3];
const bytes = fs.readFileSync(wasmPath);
if (!WebAssembly.validate(bytes)) { process.exit(3); }
const { createSlimeImports } = await import(pathToFileURL(path.resolve(hostPath)).href);
let rawMemory = null;
const decoder = new TextDecoder();
const chunks = [];
const imports = createSlimeImports(
  () => ({ readUtf8(ptr, len) { return decoder.decode(new Uint8Array(rawMemory.buffer, ptr, len)); } }),
  { onPrint(text) { chunks.push(text); } },
);
const { instance } = await WebAssembly.instantiate(bytes, imports);
rawMemory = instance.exports.memory;
instance.exports.main();
process.stdout.write(chunks.join(""));
"""


def slimec():
    return os.environ["Z03_SLIMEC"]


def rust_slime():
    return os.environ["SLIME"]


def base_cc():
    return os.environ.get("SLIMEC_CC", "clang")


ALLOC_TRACK_H = r"""
#ifndef SLIME_ALLOC_TRACK_H
#define SLIME_ALLOC_TRACK_H
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
typedef struct { size_t size; size_t magic; } sl_trk_hdr;
static _Atomic long long sl_trk_live = 0;
static _Atomic long long sl_trk_bytes = 0;
static inline void *sl_trk_malloc(size_t n) {
    sl_trk_hdr *h = (sl_trk_hdr *)malloc(sizeof(sl_trk_hdr) + n);
    if (!h) return NULL;
    h->size = n; h->magic = 0x51a110c1u;
    atomic_fetch_add(&sl_trk_live, 1);
    atomic_fetch_add(&sl_trk_bytes, (long long)n);
    return (void *)(h + 1);
}
static inline void *sl_trk_calloc(size_t c, size_t s) {
    if (c != 0 && s > SIZE_MAX / c) return NULL;
    size_t n = c * s;
    void *p = sl_trk_malloc(n);
    if (p) memset(p, 0, n);
    return p;
}
static inline void sl_trk_free(void *p) {
    if (!p) return;
    sl_trk_hdr *h = ((sl_trk_hdr *)p) - 1;
    if (h->magic == 0x51a110c1u) {
        h->magic = 0;
        atomic_fetch_sub(&sl_trk_live, 1);
        atomic_fetch_sub(&sl_trk_bytes, (long long)h->size);
        free(h);
    } else {
        fprintf(stderr, "ALLOC_TRACK_BAD_FREE\n");
        abort();
    }
}
static inline void *sl_trk_realloc(void *p, size_t n) {
    if (!p) return sl_trk_malloc(n);
    sl_trk_hdr *old = ((sl_trk_hdr *)p) - 1;
    if (old->magic != 0x51a110c1u) { fprintf(stderr, "ALLOC_TRACK_BAD_REALLOC\n"); abort(); }
    size_t old_n = old->size;
    sl_trk_hdr *nh = (sl_trk_hdr *)realloc(old, sizeof(sl_trk_hdr) + n);
    if (!nh) return NULL;
    nh->size = n;
    atomic_fetch_add(&sl_trk_bytes, (long long)n - (long long)old_n);
    return (void *)(nh + 1);
}
static void sl_trk_report(void) {
    long long live = atomic_load(&sl_trk_live);
    long long bytes = atomic_load(&sl_trk_bytes);
    if (live != 0 || bytes != 0) {
        fprintf(stderr, "ALLOC_LEAK live=%lld bytes=%lld\n", live, bytes);
        _exit(97);
    }
}
__attribute__((constructor)) static void sl_trk_init(void) { atexit(sl_trk_report); }
#define malloc(n) sl_trk_malloc(n)
#define calloc(c, s) sl_trk_calloc(c, s)
#define realloc(p, n) sl_trk_realloc(p, n)
#define free(p) sl_trk_free(p)
#endif
"""


def make_asan_cc(td: Path, track_alloc: bool = True) -> str:
    wrapper = td / "cc_asan.sh"
    cc = base_cc()
    if track_alloc:
        hdr = td / "alloc_track.h"
        hdr.write_text(ALLOC_TRACK_H)
        # Ensure stdlib/stdatomic are parsed before macro overrides.
        wrapper.write_text(
            f'#!/bin/sh\nexec "{cc}" -O1 -g -fsanitize=address -fno-omit-frame-pointer -include "{hdr}" "$@"\n'
        )
    else:
        wrapper.write_text(
            f'#!/bin/sh\nexec "{cc}" -O1 -g -fsanitize=address -fno-omit-frame-pointer "$@"\n'
        )
    wrapper.chmod(0o755)
    return str(wrapper)


def assert_asan_linked(tc: unittest.TestCase, bin_path: Path):
    if sys.platform == "darwin":
        r = subprocess.run(["otool", "-L", str(bin_path)], capture_output=True, text=True, check=True)
        out = r.stdout.lower()
        tc.assertTrue("asan" in out, f"expected ASan runtime linked in {bin_path}:\n{r.stdout}")
    else:
        r = subprocess.run(["nm", str(bin_path)], capture_output=True, text=True, check=True)
        tc.assertIn("__asan_init", r.stdout)


def run_asan_test_cases(tc: unittest.TestCase, slime_path: Path, count: int):
    with tempfile.TemporaryDirectory(prefix="z03asan_") as td:
        tdir = Path(td)
        bin_p = tdir / "tbin"
        env = os.environ.copy()
        env["SLIMEC_CC"] = make_asan_cc(tdir, track_alloc=True)
        bld = subprocess.run(
            [slimec(), "test", "--backend", "native", "--rt", RT, "-o", str(bin_p), str(slime_path)],
            cwd=REPO, env=env, capture_output=True, text=True, timeout=60,
        )
        tc.assertEqual(bld.returncode, 0, bld.stdout + bld.stderr)
        assert_asan_linked(tc, bin_p)
        run_env = os.environ.copy()
        run_env["ASAN_OPTIONS"] = "halt_on_error=1"
        for i in range(count):
            r = subprocess.run([str(bin_p), str(i)], env=run_env, capture_output=True, text=True, timeout=30)
            tc.assertEqual(r.returncode, 0, f"{slime_path} case {i} failed:\nstdout={r.stdout}\nstderr={r.stderr}")
            tc.assertNotIn("ALLOC_LEAK", r.stderr, r.stderr)
            tc.assertNotIn("AddressSanitizer", r.stderr, r.stderr)


def run_asan_main(tc: unittest.TestCase, src: str, expected: str):
    with tempfile.TemporaryDirectory(prefix="z03asan_main_") as td:
        tdir = Path(td)
        sp = tdir / "main.slime"
        sp.write_text(src)
        bin_p = tdir / "prog"
        env = os.environ.copy()
        env["SLIMEC_CC"] = make_asan_cc(tdir, track_alloc=True)
        bld = subprocess.run(
            [slimec(), "build", "--rt", RT, "-o", str(bin_p), str(sp)],
            cwd=REPO, env=env, capture_output=True, text=True, timeout=60,
        )
        tc.assertEqual(bld.returncode, 0, bld.stdout + bld.stderr)
        assert_asan_linked(tc, bin_p)
        run_env = os.environ.copy()
        run_env["ASAN_OPTIONS"] = "halt_on_error=1"
        r = subprocess.run([str(bin_p)], env=run_env, capture_output=True, text=True, timeout=30)
        tc.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        tc.assertEqual(r.stdout, expected)
        tc.assertNotIn("ALLOC_LEAK", r.stderr, r.stderr)
        tc.assertNotIn("AddressSanitizer", r.stderr, r.stderr)


class Z03CoreParity(unittest.TestCase):
    def compare_vm_native_rust(self, src: str, expected: str, wasm: bool = False):
        with tempfile.TemporaryDirectory(prefix="z03cmp_") as td:
            tdir = Path(td)
            sp = tdir / "main.slime"
            sp.write_text(src)
            r_rs = subprocess.run([rust_slime(), "run", "--backend", "vm", str(sp)], capture_output=True, text=True, timeout=30)
            self.assertEqual(r_rs.returncode, 0, r_rs.stdout + r_rs.stderr)
            self.assertEqual(r_rs.stdout, expected)
            r_vm = subprocess.run([slimec(), "run", "--backend", "vm", str(sp)], capture_output=True, text=True, timeout=30)
            self.assertEqual(r_vm.returncode, 0, r_vm.stdout + r_vm.stderr)
            self.assertEqual(r_vm.stdout, expected)
            bin_p = tdir / "prog"
            bld = subprocess.run(
                [slimec(), "build", "--rt", RT, "-o", str(bin_p), str(sp)],
                cwd=REPO, capture_output=True, text=True, timeout=45,
            )
            self.assertEqual(bld.returncode, 0, bld.stdout + bld.stderr)
            r_nat = subprocess.run([str(bin_p)], capture_output=True, text=True, timeout=20)
            self.assertEqual(r_nat.returncode, 0, r_nat.stdout + r_nat.stderr)
            self.assertEqual(r_nat.stdout, expected)
            if wasm:
                wp = tdir / "prog.wasm"
                ew = subprocess.run([slimec(), "emit-wasm", "-o", str(wp), str(sp)], capture_output=True, text=True, timeout=30)
                self.assertEqual(ew.returncode, 0, ew.stdout + ew.stderr)
                rp = tdir / "run.mjs"
                rp.write_text(NODE_WASM_RUNNER)
                rw = subprocess.run(["node", str(rp), str(wp), WASM_HOST], capture_output=True, text=True, timeout=20)
                self.assertEqual(rw.returncode, 0, rw.stdout + rw.stderr)
                self.assertEqual(rw.stdout, expected)

    def test_alloc_tracker_negative_control(self):
        with tempfile.TemporaryDirectory(prefix="z03negleak_") as td:
            tdir = Path(td)
            cfile = tdir / "leak.c"
            cfile.write_text("int main(void) { void *p = malloc(64); (void)p; return 0; }\n")
            hdr = tdir / "alloc_track.h"
            hdr.write_text(ALLOC_TRACK_H)
            bin_p = tdir / "leak"
            r = subprocess.run(
                [base_cc(), "-O1", "-include", str(hdr), str(cfile), "-o", str(bin_p)],
                capture_output=True, text=True, check=True,
            )
            self.assertEqual(r.returncode, 0)
            rr = subprocess.run([str(bin_p)], capture_output=True, text=True)
            self.assertEqual(rr.returncode, 97, rr.stderr)
            self.assertIn("ALLOC_LEAK live=1 bytes=64", rr.stderr)

    def test_04_landing_flight_vm_native_rust_and_asan(self):
        flight = REPO / "examples" / "04_landing_flight.slime"
        r_rs = subprocess.run([rust_slime(), "test", "--backend", "vm", str(flight)], capture_output=True, text=True, timeout=30)
        self.assertEqual(r_rs.returncode, 0, r_rs.stdout + r_rs.stderr)
        self.assertIn("5 passed; 0 failed", r_rs.stdout)

        r_vm = subprocess.run([slimec(), "test", "--backend", "vm", str(flight)], capture_output=True, text=True, timeout=30)
        self.assertEqual(r_vm.returncode, 0, r_vm.stdout + r_vm.stderr)
        self.assertIn("5 passed; 0 failed", r_vm.stdout)

        with tempfile.TemporaryDirectory(prefix="z03flight_") as td:
            bin_p = Path(td) / "flight"
            r_nat = subprocess.run(
                [slimec(), "test", "--backend", "native", "--rt", RT, "-o", str(bin_p), str(flight)],
                cwd=REPO, capture_output=True, text=True, timeout=45,
            )
            self.assertEqual(r_nat.returncode, 0, r_nat.stdout + r_nat.stderr)
            self.assertIn("5 passed; 0 failed", r_nat.stdout)

        run_asan_test_cases(self, flight, 5)

    def test_replay_general_owning_world_and_error_paths(self):
        # 3-way parity via `test` (Rust slime enables Replay provider in `slime test`)
        # plus standalone `main` exact stdout + ASan/alloc-track on stage2 VM & native.
        src_test = (
            "@world\n"
            "pub struct World {\n"
            "    pub log: String,\n"
            "    pub score: i32,\n"
            "}\n"
            "@copy\n"
            "pub struct Input { pub delta: i32 }\n"
            "@params\n"
            "pub struct Params { pub mult: i32 }\n"
            "@step\n"
            "pub fn tick(mut w: World, inp: Input, p: Params) {\n"
            "    w.score = w.score + inp.delta * p.mult\n"
            "    w.log.push_str(\"+\")\n"
            "}\n"
            "test \"general owning world replay\" {\n"
            "    let tape = Tape.generate(12u32, |t| Input { delta: t.to_i32() })\n"
            "    let init = World { log: \"s\".to_string(), score: 0 }\n"
            "    let r1 = simulate(init, tape, ticks: 12, params: Params { mult: 1 })\n"
            "    assert r1.final_state().score == 66\n"
            "    assert r1.final_state().log.len() == 13usize\n"
            "    assert r1.at(0u32)?.score == 0\n"
            "    assert r1.at(12u32)?.score == 66\n"
            "    let mut b0 = r1.branch(after: 0u32)?\n"
            "    b0.set_params(Params { mult: 2 })?\n"
            "    let r2 = b0.run(12u32)?\n"
            "    assert r1.diff(r1, |s| s.score)?.is_none()\n"
            "    let dw = r1.diff(r2, |s| s.score)?.expect(\"expected diff\")\n"
            "    assert dw.tick == 2u32\n"
            "    assert dw.left == 1\n"
            "    assert dw.right == 2\n"
            "    let mut br = r1.branch(after: 10u32)?\n"
            "    let out = br.run(2u32)?\n"
            "    assert out.final_state().score == 66\n"
            "}\n"
        )
        with tempfile.TemporaryDirectory(prefix="z03rep_") as td:
            sp = Path(td) / "rep_test.slime"
            sp.write_text(src_test)
            r_rs = subprocess.run([rust_slime(), "test", "--backend", "vm", str(sp)], capture_output=True, text=True, timeout=30)
            self.assertEqual(r_rs.returncode, 0, r_rs.stdout + r_rs.stderr)
            self.assertIn("1 passed; 0 failed", r_rs.stdout)
            r_vm = subprocess.run([slimec(), "test", "--backend", "vm", str(sp)], capture_output=True, text=True, timeout=30)
            self.assertEqual(r_vm.returncode, 0, r_vm.stdout + r_vm.stderr)
            self.assertIn("1 passed; 0 failed", r_vm.stdout)
            run_asan_test_cases(self, sp, 1)

        # Extended stage2 methods (not yet lowered in Rust slime) + ASan/alloc-track
        ext_src = (
            "@world\n"
            "pub struct World { pub log: String, pub score: i32 }\n"
            "@copy\n"
            "pub struct Input { pub delta: i32 }\n"
            "@params\n"
            "pub struct Params { pub mult: i32, pub tag: String }\n"
            "@step\n"
            "pub fn tick(mut w: World, inp: Input, p: Params) {\n"
            "    w.score = w.score + inp.delta * p.mult\n"
            "    w.log.push_str(\"+\")\n"
            "}\n"
            "pub fn main() {\n"
            "    let tape = Tape.generate(12u32, |t| Input { delta: t.to_i32() })\n"
            "    println(tape.len())\n"
            "    println(match tape.get(3u32) { Some(v) => v.delta, None => -1 })\n"
            "    println(match tape.get(12u32) { Some(v) => v.delta, None => -1 })\n"
            "    let init = World { log: \"s\".to_string(), score: 0 }\n"
            "    let r1 = simulate(init, tape, ticks: 12, params: Params { mult: 1, tag: \"p1\".to_string() })\n"
            "    println(r1.contains(|s| s.score >= 20))\n"
            "    println(r1.contains(|s| s.score >= 999))\n"
            "    let r2 = r1.replay(Params { mult: 2, tag: \"p2\".to_string() }).unwrap()\n"
            "    println(r2.final_state().score)\n"
            "    println(r1.at(99u32).is_err())\n"
            "    println(r1.branch(after: 99u32).is_err())\n"
            "    let mut br = r1.branch(after: 10u32).unwrap()\n"
            "    println(br.set_params(Params { mult: 3, tag: \"p3\".to_string() }).is_ok())\n"
            "    println(br.run(5u32).is_err())\n"
            "}\n"
        )
        ext_exp = "12\n3\n-1\ntrue\nfalse\n132\ntrue\ntrue\ntrue\ntrue\n"
        with tempfile.TemporaryDirectory(prefix="z03repx_") as td:
            sp = Path(td) / "ext.slime"
            sp.write_text(ext_src)
            r_vm = subprocess.run([slimec(), "run", "--backend", "vm", str(sp)], capture_output=True, text=True, timeout=30)
            self.assertEqual(r_vm.returncode, 0, r_vm.stdout + r_vm.stderr)
            self.assertEqual(r_vm.stdout, ext_exp)
        run_asan_main(self, ext_src, ext_exp)

    def test_let_wild_borrow_and_owned_temp_drop(self):
        preserve = (
            "struct Box { name: String }\n"
            "fn touch(b: Box) { let _ = b; }\n"
            "pub fn main() {\n"
            "    let b = Box { name: \"hello\".to_string() }\n"
            "    touch(b)\n"
            "    println(b.name)\n"
            "}\n"
        )
        self.compare_vm_native_rust(preserve, "hello\n")
        run_asan_main(self, preserve, "hello\n")

        temp_drop = (
            "struct Box { name: String }\n"
            "fn make_box() -> Box { Box { name: \"temp-owned-payload-0123456789abcdef\".to_string() } }\n"
            "pub fn main() {\n"
            "    let _ = make_box()\n"
            "    println(\"ok\")\n"
            "}\n"
        )
        run_asan_main(self, temp_drop, "ok\n")

        neg = (
            "struct Box { name: String }\n"
            "fn touch(b: Box) -> usize {\n"
            "    let _ = b\n"
            "    b.name.len()\n"
            "}\n"
            "pub fn main() {\n"
            "    let b = Box { name: \"hello\".to_string() }\n"
            "    println(touch(b))\n"
            "}\n"
        )
        with tempfile.TemporaryDirectory(prefix="z03lwb_") as td:
            sp = Path(td) / "neg.slime"
            sp.write_text(neg)
            r_rs = subprocess.run([rust_slime(), "check", str(sp)], capture_output=True, text=True, timeout=20)
            self.assertNotEqual(r_rs.returncode, 0)
            self.assertIn("E0407", r_rs.stdout + r_rs.stderr)
            r_sc = subprocess.run([slimec(), "check", str(sp)], capture_output=True, text=True, timeout=20)
            self.assertNotEqual(r_sc.returncode, 0)
            self.assertIn("E0401", r_sc.stdout + r_sc.stderr)

    def test_atomics_asan_and_abool_no_cas(self):
        run_asan_test_cases(self, REPO / "std" / "atomic" / "src" / "lib.slime", 4)

        ops_src = (
            "pub fn main() {\n"
            "    let a = AtomicU64.new(10u64)\n"
            "    println(a.fetch_add(5u64))\n"
            "    println(a.compare_exchange(15u64, 42u64))\n"
            "    println(a.load())\n"
            "    a.store(9u64)\n"
            "    println(a.load())\n"
            "    let b = AtomicBool.new(false)\n"
            "    println(b.swap(true))\n"
            "    println(b.load())\n"
            "    b.store(false)\n"
            "    println(b.load())\n"
            "}\n"
        )
        ops_exp = "10\n15\n42\n9\nfalse\ntrue\nfalse\n"
        self.compare_vm_native_rust(ops_src, ops_exp)
        run_asan_main(self, ops_src, ops_exp)

        cas_neg = (
            "pub fn main() {\n"
            "    let b = AtomicBool.new(false)\n"
            "    println(b.compare_exchange(false, true))\n"
            "}\n"
        )
        with tempfile.TemporaryDirectory(prefix="z03cas_") as td:
            sp = Path(td) / "cas.slime"
            sp.write_text(cas_neg)
            r_rs = subprocess.run([rust_slime(), "check", str(sp)], capture_output=True, text=True, timeout=20)
            self.assertNotEqual(r_rs.returncode, 0)
            self.assertIn("E0310", r_rs.stdout + r_rs.stderr)
            r_sc = subprocess.run([slimec(), "check", str(sp)], capture_output=True, text=True, timeout=20)
            self.assertNotEqual(r_sc.returncode, 0)
            self.assertIn("E0310", r_sc.stdout + r_sc.stderr)

    def test_print_and_println_char_4way_parity(self):
        src = (
            "pub fn main() {\n"
            "    println('A')\n"
            "    println('é')\n"
            "    println('中')\n"
            "    println('🦀')\n"
            "    print(42)\n"
            "    print(true)\n"
            "    print(7u32)\n"
            "    print('!')\n"
            "    println()\n"
            "}\n"
        )
        self.compare_vm_native_rust(src, "A\né\n中\n🦀\n42true7!\n", wasm=True)

    def test_phase2_native_regressions(self):
        clone_src = (
            "struct Cfg {\n"
            "    title: String,\n"
            "    items: Vec<String>,\n"
            "}\n"
            "fn dup_cfg(mut c: Cfg) -> Cfg {\n"
            "    let out = c.clone()\n"
            "    c.items.push(\"changed\".to_string())\n"
            "    out\n"
            "}\n"
            "pub fn main() {\n"
            "    let mut c = Cfg { title: \"app\".to_string(), items: Vec.new() }\n"
            "    c.items.push(\"one\".to_string())\n"
            "    let d = dup_cfg(mut c)\n"
            "    println(c.items.len())\n"
            "    println(d.items.len())\n"
            "    println(d.title)\n"
            "}\n"
        )
        with tempfile.TemporaryDirectory(prefix="z03clone_") as td:
            sp = Path(td) / "clone.slime"
            sp.write_text(clone_src)
            r_vm = subprocess.run([slimec(), "run", "--backend", "vm", str(sp)], capture_output=True, text=True, timeout=30)
            self.assertEqual(r_vm.returncode, 0, r_vm.stdout + r_vm.stderr)
            self.assertEqual(r_vm.stdout, "2\n1\napp\n")
        run_asan_main(self, clone_src, "2\n1\napp\n")
        run_asan_test_cases(self, REPO / "std" / "cli.slime", 1)

        misc_src = (
            "struct Holder { vals: Vec<f32> }\n"
            "struct Bus { tag: u8 }\n"
            "impl Bus {\n"
            "    fn fill(self, mut dst: [u8]) {\n"
            "        dst[0] = self.tag\n"
            "    }\n"
            "}\n"
            "fn sum_u(xs: [usize]) -> usize {\n"
            "    let mut s = 0usize\n"
            "    for x in xs { s += x }\n"
            "    s\n"
            "}\n"
            "fn sum_opt(o: Option<[f32]>) -> usize {\n"
            "    match o { Some(xs) => xs.len(), None => 0usize }\n"
            "}\n"
            "fn write_f32(mut buf: [f32]) { buf[1] = 2.5 }\n"
            "fn push_b(mut v: Vec<u8>) { v.push(7u8) }\n"
            "pub fn main() {\n"
            "    println(sum_u([].as_slice()))\n"
            "    let mut rx = [0u8; 4]\n"
            "    let bus = Bus { tag: 9u8 }\n"
            "    bus.fill(mut rx[1..3])\n"
            "    println(rx[1])\n"
            "    let mut hv: Vec<f32> = Vec.new()\n"
            "    hv.push(1.0)\n"
            "    let h = Holder { vals: hv }\n"
            "    println(sum_opt(Some(h.vals)))\n"
            "    println(h.vals.len())\n"
            "    let mut buf = [0.0; 4]\n"
            "    write_f32(mut buf)\n"
            "    println(buf[1])\n"
            "    let mut vg = Vec.new()\n"
            "    push_b(mut vg)\n"
            "    println(vg.len())\n"
            "}\n"
        )
        self.compare_vm_native_rust(misc_src, "0\n9\n1\n1\n2.5\n1\n")

    def test_closure_explicit_return_type(self):
        src = (
            "pub fn main() {\n"
            "    let mask: u32 = 0x5Au32\n"
            "    let read_bits = |bp: usize, nbits: u32| -> u32 {\n"
            "        (mask >> bp.to_u32()) & ((1u32 << nbits) - 1u32)\n"
            "    }\n"
            "    let zero_arg = || -> i32 { 7 }\n"
            "    println(read_bits(1usize, 4u32))\n"
            "    println(zero_arg())\n"
            "}\n"
        )
        self.compare_vm_native_rust(src, "13\n7\n")
        bad = (
            "pub fn main() {\n"
            "    let f = |x: i32| -> u32 { \"nope\" }\n"
            "    println(f(1))\n"
            "}\n"
        )
        with tempfile.TemporaryDirectory(prefix="z03cret_") as td:
            sp = Path(td) / "bad.slime"
            sp.write_text(bad)
            r_sc = subprocess.run([slimec(), "check", str(sp)], capture_output=True, text=True, timeout=20)
            self.assertNotEqual(r_sc.returncode, 0, r_sc.stdout + r_sc.stderr)
            self.assertIn("E_TYPE_MISMATCH", r_sc.stdout + r_sc.stderr)

    def test_previously_failing_corpus_native(self):
        targets = [
            "examples/03_audio_synth.slime",
            "std/cli.slime",
            "packages/dataframe/src/lib.slime",
            "packages/hal/sim/src/lib.slime",
            "packages/edge_science/tests/edge_science_suite.slime",
            "packages/edge_science/tests/review_aspen_x09_adversarial.slime",
            "packages/game_sdk/tests/y07_text3d_rayquery.slime",
            "packages/ml/tests/ml_suite.slime",
            "packages/model_import/tests/import_suite.slime",
        ]
        with tempfile.TemporaryDirectory(prefix="z03corp_") as td:
            for i, rel in enumerate(targets):
                bin_p = Path(td) / f"t{i}"
                r = subprocess.run(
                    [slimec(), "test", "--backend", "native", "--rt", RT, "-o", str(bin_p), rel],
                    cwd=REPO, capture_output=True, text=True, timeout=60,
                )
                self.assertEqual(r.returncode, 0, f"{rel} failed:\n{r.stdout}\n{r.stderr}")


if __name__ == "__main__":
    unittest.main()
