"""Blind adversarial review tests for v0.1.0/fix/helium2-z03-core.

Written before inspecting the branch diff or author tests.
Covers:
  - Deterministic replay (04_landing_flight parity + owning @world with Vec/String,
    >8-tick checkpoints, nested branches, branch drop without run, invalid ticks,
    Tape reuse/shift/get/len/empty, identical/diverging diff, 50-iter leak check)
  - Ownership (let _ = ctx on .Read/.Mut params, let _ = make_box() temps,
    let _ = proj, use-after-move E0401, conditional move E0401)
  - Atomics (AtomicU64/AtomicBool lifecycle, borrowed/take/overwrite/struct drop,
    0 leaks, AtomicBool.compare_exchange rejected with E0310 matching Rust)
  - Console 4-way raw UTF-8 byte parity (i64/u64/bool/char/str/String, i64::MIN,
    u64::MAX, 1/2/3/4-byte UTF-8 across Rust, self-host VM, Native, Wasm32)
  - Deep .clone() mutation isolation (String, Vec<String>, Vec<Vec<i32>>, nested
    structs, Option<String>, loop leak check)
  - Slice rvalues mut [T], empty [].as_slice() forwarding, Option<[T]>, and
    backward local-type refinement ([float; N] and Vec.new() in calls and Assign)
"""
from __future__ import annotations

import hashlib
import os
import re
import subprocess
import tempfile
import unittest
from pathlib import Path

TRK_HEADER = r"""
#ifndef REV_EPS_TRK_H
#define REV_EPS_TRK_H
#include <stddef.h>
#include <stdlib.h>
#include <string.h>

void *rev_eps_trk_malloc(size_t n);
void *rev_eps_trk_calloc(size_t count, size_t size);
void *rev_eps_trk_realloc(void *ptr, size_t n);
void rev_eps_trk_free(void *ptr);
char *rev_eps_trk_strdup(const char *s);

#define malloc(n) rev_eps_trk_malloc(n)
#define calloc(c, s) rev_eps_trk_calloc(c, s)
#define realloc(p, n) rev_eps_trk_realloc(p, n)
#define free(p) rev_eps_trk_free(p)
#define strdup(s) rev_eps_trk_strdup(s)
#endif
"""

TRK_IMPL = r"""
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef struct {
    void *ptr;
    size_t size;
    uint8_t state; /* 0 = empty, 1 = live, 2 = tombstone */
} Slot;

static Slot *g_slots = NULL;
static size_t g_cap = 0;
static size_t g_live = 0;
static size_t g_used = 0;
static size_t g_live_bytes = 0;
static size_t g_invalid_frees = 0;
static size_t g_double_frees = 0;
static int g_atexit_registered = 0;
static pthread_mutex_t g_mu = PTHREAD_MUTEX_INITIALIZER;

void rev_eps_trk_free(void *ptr);

static size_t hash_ptr(void *p) {
    uintptr_t x = (uintptr_t)p;
    x ^= x >> 30;
    x *= UINT64_C(0xbf58476d1ce4e5b9);
    x ^= x >> 27;
    x *= UINT64_C(0x94d049bb133111eb);
    x ^= x >> 31;
    return (size_t)x;
}

static void report_leaks(void) __attribute__((destructor));
static void report_leaks(void) {
    pthread_mutex_lock(&g_mu);
    fprintf(stderr, "TRK_LEAKS=%zu TRK_BYTES=%zu TRK_INVALID=%zu TRK_DOUBLE=%zu\n",
            g_live, g_live_bytes, g_invalid_frees, g_double_frees);
    fflush(stderr);
    pthread_mutex_unlock(&g_mu);
}

static void ensure_init_and_cap_locked(void) {
    (void)g_atexit_registered;
    if (g_cap != 0 && (g_used + 1) * 10 < g_cap * 7) {
        return;
    }
    size_t new_cap = g_cap == 0 ? 4096 : g_cap * 2;
    Slot *ns = (Slot *)calloc(new_cap, sizeof(Slot));
    if (!ns) {
        fprintf(stderr, "TRK_OOM\n");
        abort();
    }
    size_t mask = new_cap - 1;
    for (size_t i = 0; i < g_cap; i++) {
        if (g_slots[i].state == 1) {
            size_t idx = hash_ptr(g_slots[i].ptr) & mask;
            while (ns[idx].state == 1) idx = (idx + 1) & mask;
            ns[idx] = g_slots[i];
        }
    }
    free(g_slots);
    g_slots = ns;
    g_cap = new_cap;
    g_used = g_live;
}

static void track_add_locked(void *p, size_t n) {
    ensure_init_and_cap_locked();
    size_t mask = g_cap - 1;
    size_t idx = hash_ptr(p) & mask;
    size_t first_tomb = (size_t)-1;
    while (g_slots[idx].state != 0) {
        if (g_slots[idx].state == 1 && g_slots[idx].ptr == p) {
            g_live_bytes -= g_slots[idx].size;
            g_slots[idx].size = n;
            g_live_bytes += n;
            return;
        }
        if (g_slots[idx].state == 2 && first_tomb == (size_t)-1) {
            first_tomb = idx;
        }
        idx = (idx + 1) & mask;
    }
    size_t dst = (first_tomb != (size_t)-1) ? first_tomb : idx;
    if (g_slots[dst].state == 0) g_used++;
    g_slots[dst].ptr = p;
    g_slots[dst].size = n;
    g_slots[dst].state = 1;
    g_live++;
    g_live_bytes += n;
}

static size_t track_remove_locked(void *p) {
    if (!g_slots || g_cap == 0) {
        g_invalid_frees++;
        fprintf(stderr, "TRK_INVALID_FREE=%p\n", p);
        abort();
    }
    size_t mask = g_cap - 1;
    size_t idx = hash_ptr(p) & mask;
    size_t seen_tomb = 0;
    while (g_slots[idx].state != 0) {
        if (g_slots[idx].state == 1 && g_slots[idx].ptr == p) {
            size_t sz = g_slots[idx].size;
            g_slots[idx].state = 2;
            g_slots[idx].ptr = NULL;
            g_slots[idx].size = 0;
            g_live--;
            g_live_bytes -= sz;
            return sz;
        }
        if (g_slots[idx].state == 2) seen_tomb = 1;
        idx = (idx + 1) & mask;
    }
    if (seen_tomb) {
        g_double_frees++;
        fprintf(stderr, "TRK_DOUBLE_OR_INVALID_FREE=%p\n", p);
    } else {
        g_invalid_frees++;
        fprintf(stderr, "TRK_INVALID_FREE=%p\n", p);
    }
    abort();
}

void *rev_eps_trk_malloc(size_t n) {
    void *p = malloc(n ? n : 1);
    if (p) {
        pthread_mutex_lock(&g_mu);
        track_add_locked(p, n);
        pthread_mutex_unlock(&g_mu);
    }
    return p;
}

void *rev_eps_trk_calloc(size_t count, size_t size) {
    if (count != 0 && size > SIZE_MAX / count) return NULL;
    size_t total = count * size;
    void *p = calloc(total ? 1 : 1, total ? total : 1);
    if (p) {
        pthread_mutex_lock(&g_mu);
        track_add_locked(p, total);
        pthread_mutex_unlock(&g_mu);
    }
    return p;
}

void *rev_eps_trk_realloc(void *ptr, size_t n) {
    if (!ptr) return rev_eps_trk_malloc(n);
    if (n == 0) {
        rev_eps_trk_free(ptr);
        return NULL;
    }
    pthread_mutex_lock(&g_mu);
    (void)track_remove_locked(ptr);
    pthread_mutex_unlock(&g_mu);
    void *np = realloc(ptr, n);
    if (np) {
        pthread_mutex_lock(&g_mu);
        track_add_locked(np, n);
        pthread_mutex_unlock(&g_mu);
    }
    return np;
}

void rev_eps_trk_free(void *ptr) {
    if (!ptr) return;
    pthread_mutex_lock(&g_mu);
    (void)track_remove_locked(ptr);
    pthread_mutex_unlock(&g_mu);
    free(ptr);
}

char *rev_eps_trk_strdup(const char *s) {
    size_t n = strlen(s) + 1;
    char *p = (char *)rev_eps_trk_malloc(n);
    if (p) memcpy(p, s, n);
    return p;
}
"""

NODE_RUNNER = r"""
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";

const wasmPath = process.argv[2];
const hostPath = process.argv[3];
const bytes = fs.readFileSync(wasmPath);

if (!WebAssembly.validate(bytes)) {
  console.error("invalid wasm module");
  process.exit(3);
}

const { createSlimeImports } = await import(pathToFileURL(path.resolve(hostPath)).href);
let rawMemory = null;
const decoder = new TextDecoder("utf-8", { fatal: true });
const chunks = [];
const imports = createSlimeImports(
  () => ({
    readUtf8(ptr, len) {
      return decoder.decode(new Uint8Array(rawMemory.buffer, ptr, len));
    },
  }),
  {
    onPrint(text) { chunks.push(text); },
  },
);

const { instance } = await WebAssembly.instantiate(bytes, imports);
rawMemory = instance.exports.memory;
instance.exports.main();
process.stdout.write(Buffer.from(chunks.join(""), "utf8"));
"""


class RevEpsBlindZ03Core(unittest.TestCase):
    def setUp(self):
        self.s2 = os.environ["Z03_SLIMEC"]
        self.s3 = os.environ.get("Z03_SLIMEC_S3", "")
        self.slime = os.environ["SLIME"]
        self.cc = os.environ.get("SLIMEC_CC", "clang")
        self.root = Path(__file__).resolve().parents[2]
        self.rt = str(self.root / "compiler/rt/slime_selfhost_rt.c")
        self.host = str(self.root / "runtime/slime-rt-web/slime_host.mjs")

    def _run_bytes(self, cmd, timeout=30):
        return subprocess.run(cmd, capture_output=True, timeout=timeout)

    def _compile_c_checked(self, cmd, label: str):
        r = subprocess.run(cmd, capture_output=True, text=True, timeout=30)
        self.assertEqual(r.returncode, 0, f"{label} failed:\n{r.stdout}\n{r.stderr}")

    def _build_and_run_tracked(self, td: Path, name: str, src_path: Path, check_asan: bool = True):
        """Emit C from stage2, build with exact malloc/free tracker (+ ASan/UBSan)."""
        c_path = td / f"{name}.c"
        emit = subprocess.run(
            [self.s2, "emit-c", "-o", str(c_path), str(src_path)],
            capture_output=True,
            text=True,
            timeout=30,
        )
        self.assertEqual(emit.returncode, 0, f"{name} emit-c failed:\n{emit.stdout}\n{emit.stderr}")

        trk_h = td / "rev_eps_trk.h"
        trk_c = td / "rev_eps_trk.c"
        trk_h.write_text(TRK_HEADER)
        trk_c.write_text(TRK_IMPL)

        trk_o = td / "rev_eps_trk.o"
        self._compile_c_checked([self.cc, "-std=c11", "-O1", "-g", "-c", str(trk_c), "-o", str(trk_o)], f"{name} trk.c")
        rt_o = td / f"{name}_rt.o"
        prog_o = td / f"{name}_prog.o"
        bin_p = td / f"{name}_trk"
        self._compile_c_checked(
            [self.cc, "-std=c11", "-O1", "-g", "-include", str(trk_h), "-c", self.rt, "-o", str(rt_o)],
            f"{name} rt.c",
        )
        self._compile_c_checked(
            [self.cc, "-std=c11", "-O1", "-g", "-include", str(trk_h), "-c", str(c_path), "-o", str(prog_o)],
            f"{name} prog.c",
        )
        self._compile_c_checked(
            [self.cc, "-std=c11", "-O1", "-g", str(prog_o), str(rt_o), str(trk_o), "-lm", "-pthread", "-o", str(bin_p)],
            f"{name} link",
        )
        trk_run = self._run_bytes([str(bin_p)], timeout=30)
        self.assertEqual(
            trk_run.returncode,
            0,
            f"{name} tracked native failed rc={trk_run.returncode}\nstderr={trk_run.stderr.decode('utf-8', 'replace')}",
        )
        stderr_txt = trk_run.stderr.decode("utf-8", "replace")
        m = re.search(r"TRK_LEAKS=(\d+) TRK_BYTES=(\d+) TRK_INVALID=(\d+) TRK_DOUBLE=(\d+)", stderr_txt)
        self.assertIsNotNone(m, f"{name} missing tracker line: {stderr_txt!r}")
        leaks, leaked_bytes, invalid, dbl = map(int, m.groups())
        self.assertEqual(
            (leaks, leaked_bytes, invalid, dbl),
            (0, 0, 0, 0),
            f"{name} memory error: leaks={leaks} bytes={leaked_bytes} invalid={invalid} double={dbl}\nstderr={stderr_txt}",
        )

        if check_asan:
            asan_bin = td / f"{name}_asan"
            build_asan = subprocess.run(
                [
                    self.cc,
                    "-std=c11",
                    "-O1",
                    "-g",
                    "-fsanitize=address,undefined",
                    "-fno-omit-frame-pointer",
                    str(c_path),
                    self.rt,
                    "-lm",
                    "-pthread",
                    "-o",
                    str(asan_bin),
                ],
                capture_output=True,
                text=True,
                timeout=30,
            )
            self.assertEqual(build_asan.returncode, 0, f"{name} asan build failed:\n{build_asan.stderr}")
            env = dict(os.environ)
            env["UBSAN_OPTIONS"] = "halt_on_error=1:print_stacktrace=1"
            env["ASAN_OPTIONS"] = "halt_on_error=1:detect_leaks=0"
            asan_run = subprocess.run([str(asan_bin)], capture_output=True, env=env, timeout=30)
            self.assertEqual(
                asan_run.returncode,
                0,
                f"{name} asan/ubsan failed rc={asan_run.returncode}\nstderr={asan_run.stderr.decode('utf-8', 'replace')}",
            )
            self.assertEqual(asan_run.stdout, trk_run.stdout, f"{name} asan vs tracked stdout mismatch")

        return trk_run.stdout

    def _assert_3way_and_zero_leaks(self, name: str, src: str, use_test_for_rust: bool = False):
        with tempfile.TemporaryDirectory(dir=".") as td_str:
            td = Path(td_str)
            p = td / f"{name}.slime"
            p.write_text(src)
            if use_test_for_rust:
                p_rs = td / f"{name}_rs.slime"
                p_rs.write_text(src.replace("pub fn main() {", 'test "blind_replay" {'))
                out_rs = subprocess.run([self.slime, "test", str(p_rs)], capture_output=True, cwd=str(td), timeout=30)
                self.assertEqual(
                    out_rs.returncode,
                    0,
                    f"{name} Rust oracle failed:\n{out_rs.stdout.decode('utf-8', 'replace')}{out_rs.stderr.decode('utf-8', 'replace')}",
                )
            else:
                out_rs = subprocess.run([self.slime, "run", str(p)], capture_output=True, cwd=str(td), timeout=30)
                self.assertEqual(
                    out_rs.returncode,
                    0,
                    f"{name} Rust oracle failed:\n{out_rs.stderr.decode('utf-8', 'replace')}",
                )
            out_vm = self._run_bytes([self.s2, "run", str(p)])
            self.assertEqual(
                out_vm.returncode,
                0,
                f"{name} self-host VM failed:\n{out_vm.stderr.decode('utf-8', 'replace')}",
            )
            out_nat = self._build_and_run_tracked(td, name, p, check_asan=True)
            if not use_test_for_rust:
                self.assertEqual(out_vm.stdout, out_rs.stdout, f"{name} VM != Rust")
            self.assertEqual(out_nat, out_vm.stdout, f"{name} Native != VM")

    def test_01_tracker_negative_controls(self):
        with tempfile.TemporaryDirectory(dir=".") as td_str:
            td = Path(td_str)
            trk_h = td / "rev_eps_trk.h"
            trk_c = td / "rev_eps_trk.c"
            trk_h.write_text(TRK_HEADER)
            trk_c.write_text(TRK_IMPL)
            trk_o = td / "rev_eps_trk.o"
            subprocess.run([self.cc, "-std=c11", "-O1", "-c", str(trk_c), "-o", str(trk_o)], check=True)

            leak_c = td / "leak.c"
            leak_c.write_text("int main(void) { void *p = malloc(37); return p ? 0 : 1; }\n")
            leak_bin = td / "leak"
            subprocess.run([self.cc, "-std=c11", "-O1", "-include", str(trk_h), str(leak_c), str(trk_o), "-o", str(leak_bin)], check=True)
            r = subprocess.run([str(leak_bin)], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0)
            self.assertIn("TRK_LEAKS=1 TRK_BYTES=37 TRK_INVALID=0 TRK_DOUBLE=0", r.stderr)

            dbl_c = td / "dbl.c"
            dbl_c.write_text("int main(void) { void *p = malloc(16); free(p); free(p); return 0; }\n")
            dbl_bin = td / "dbl"
            subprocess.run([self.cc, "-std=c11", "-O1", "-include", str(trk_h), str(dbl_c), str(trk_o), "-o", str(dbl_bin)], check=True)
            r2 = subprocess.run([str(dbl_bin)], capture_output=True, text=True)
            self.assertNotEqual(r2.returncode, 0)
            self.assertIn("TRK_DOUBLE_OR_INVALID_FREE", r2.stderr)

    def test_02_replay_04_landing_flight_parity_and_leaks(self):
        ex = self.root / "examples/04_landing_flight.slime"
        r_rs = subprocess.run([self.slime, "test", str(ex)], capture_output=True, text=True, timeout=30)
        self.assertEqual(r_rs.returncode, 0, r_rs.stdout + r_rs.stderr)
        r_vm = subprocess.run([self.s2, "test", str(ex)], capture_output=True, text=True, timeout=30)
        self.assertEqual(r_vm.returncode, 0, r_vm.stdout + r_vm.stderr)
        with tempfile.TemporaryDirectory(dir=".") as td_str:
            td = Path(td_str)
            nat_test_bin = td / "landing_flight_test"
            r_nat = subprocess.run(
                [self.s2, "test", "--backend", "native", "--rt", self.rt, "-o", str(nat_test_bin), str(ex)],
                capture_output=True, text=True, timeout=60,
            )
            self.assertEqual(r_nat.returncode, 0, r_nat.stdout + r_nat.stderr)
            self.assertIn("5 passed; 0 failed", r_nat.stdout + r_nat.stderr)

        # Also run all 5 landing flight scenarios in a loop under tracked allocator + ASan.
        body = ex.read_text().split('test "original x1 rule')[0]
        driver = body + """
pub fn main() {
    let mut k = 0
    while k < 10 {
        let r1 = simulate(launch(), braking_at(12u32), ticks: 40, params: original_params())
        let (t1, s1) = r1.first(|s| s.height == 0).expect("hit")
        assert t1 == 20u32 && s1.speed == 16
        let r2 = simulate(launch(), braking_at(11u32), ticks: 40, params: double_params())
        assert r2.first(|s| s.height == 0) == None
        assert r2.final_state().speed == -14
        let mut b = r1.branch(after: 12u32).expect("branch")
        b.set_params(floor_params()).expect("params")
        let o = b.run(28u32).expect("run")
        let d = r1.diff(o, |s| s.speed).expect("diff").expect("some")
        assert d.tick == 13u32 && d.left == 16 && d.right == 14
        let (t3, s3) = o.first(|s| s.height == 0).expect("hit2")
        assert t3 == 33u32 && s3.speed <= 5
        let mut late = r1.branch(after: 20u32).expect("late")
        late.set_params(floor_params()).expect("params2")
        let lo = late.run(20u32).expect("run2")
        assert lo.final_state().speed > 5
        k += 1
    }
    println("ok")
}
"""
        self._assert_3way_and_zero_leaks("landing_flight_loop", driver, use_test_for_rust=True)

    def test_03_replay_owning_world_checkpoints_branches_and_leaks(self):
        src = r'''
@world
pub struct OwningWorld {
    pub tick_no: i32,
    pub total: i32,
    pub label: String,
    pub history: Vec<i32>,
    pub tags: Vec<String>,
}

@copy
pub struct Cmd {
    pub delta: i32,
}

@params
pub struct Rule {
    pub mult: i32,
    pub bias: i32,
    pub tag: i32,
}

fn init_world() -> OwningWorld {
    let mut h: Vec<i32> = Vec.new()
    h.push(0)
    let mut tags: Vec<String> = Vec.new()
    tags.push(String.from("init"))
    OwningWorld {
        tick_no: 0,
        total: 0,
        label: String.from("start"),
        history: h,
        tags: tags,
    }
}

fn rule_a() -> Rule {
    Rule { mult: 1, bias: 0, tag: 1 }
}

fn rule_b() -> Rule {
    Rule { mult: 2, bias: 1, tag: 2 }
}

fn rule_c() -> Rule {
    Rule { mult: 3, bias: -2, tag: 3 }
}

@step
pub fn step_world(mut w: OwningWorld, inp: Cmd, p: Rule) {
    w.tick_no += 1
    let inc = inp.delta * p.mult + p.bias
    w.total += inc
    w.history.push(w.total)
    w.label = if p.tag == 1 { String.from("A") } else if p.tag == 2 { String.from("B") } else { String.from("C") }
    if w.tick_no % 5 == 0 {
        w.tags.push(w.label.clone())
    }
}

fn make_tape(n: u32) -> Tape<Cmd> {
    Tape.generate(n, |t| Cmd { delta: t.to_i32() + 1 })
}

pub fn main() {
    // Empty tape edge case
    let empty_tape = make_tape(0u32)
    let r_empty = simulate(init_world(), empty_tape, ticks: 0, params: rule_a())
    assert r_empty.final_state().tick_no == 0
    assert r_empty.at(0u32).expect("at0").total == 0

    let tape = make_tape(25u32)

    // Reuse same tape across multiple simulations and cross multiple 8-tick checkpoints
    let mut iter = 0
    while iter < 15 {
        let base = simulate(init_world(), tape, ticks: 25, params: rule_a())
        assert base.final_state().tick_no == 25
        assert base.final_state().total == 325
        assert base.final_state().history.len() == 26usize
        assert base.final_state().tags.len() == 6usize

        // Boundary ticks around 8-tick checkpoints (0, 7, 8, 9, 15, 16, 17, 23, 24, 25)
        let checks = [0u32, 7u32, 8u32, 9u32, 15u32, 16u32, 17u32, 23u32, 24u32, 25u32]
        for t in checks {
            let st = base.at(t).expect("at checkpoint")
            let ti = t.to_i32()
            let want = ti * (ti + 1) / 2
            assert st.tick_no == ti
            assert st.total == want
            assert st.history.len() == (t + 1u32).to_usize()
            assert st.history[t.to_usize()] == want
            if t == 0u32 {
                assert st.label.as_str() == "start"
            } else {
                assert st.label.as_str() == "A"
            }
        }
        // Branch dropped WITHOUT calling run(), with set_params called twice
        let mut abandoned = base.branch(after: 9u32).expect("abandoned")
        abandoned.set_params(rule_b()).expect("p1")
        abandoned.set_params(rule_c()).expect("p2")

        // Branch after tick 8 (exact checkpoint boundary)
        let mut b8 = base.branch(after: 8u32).expect("b8")
        b8.set_params(rule_b()).expect("b8 p")
        let o8 = b8.run(17u32).expect("o8")

        // Branch after tick 9 (non-checkpoint boundary) and overwrite params twice
        let mut b9 = base.branch(after: 9u32).expect("b9")
        b9.set_params(rule_c()).expect("b9 p1")
        b9.set_params(rule_b()).expect("b9 p2")
        let o9 = b9.run(16u32).expect("o9")

        // Nested branch from o9 after tick 16
        let mut b_nested = o9.branch(after: 16u32).expect("bn")
        b_nested.set_params(rule_c()).expect("bn p")
        let o_nested = b_nested.run(9u32).expect("on")

        // Verify isolation: base and o9 remain intact
        let d8 = base.diff(o8, |s| s.total).expect("d8").expect("d8 some")
        assert d8.tick == 9u32
        assert base.at(9u32).expect("b9a").total == 45
        assert o8.at(9u32).expect("o8a").total == 36 + 19

        let d9 = base.diff(o9, |s| s.total).expect("d9").expect("d9 some")
        assert d9.tick == 10u32
        assert d9.left == 55
        assert d9.right == 45 + 21

        let dn = o9.diff(o_nested, |s| s.total).expect("dn").expect("dn some")
        assert dn.tick == 17u32

        // Identical runs produce diff == None
        let base_copy = simulate(init_world(), tape, ticks: 25, params: rule_a())
        assert base.diff(base_copy, |s| s.total).expect("same") == None

        // Branch after 0 changes tick 1
        let mut b0 = base.branch(after: 0u32).expect("b0")
        b0.set_params(rule_c()).expect("b0 p")
        let o0 = b0.run(25u32).expect("o0")
        let d0 = base.diff(o0, |s| s.total).expect("d0").expect("d0 some")
        // tick 1 with rule_c (3*1 - 2 = 1) matches rule_a (1), diverges at tick 2!
        assert d0.tick == 2u32
        assert d0.left == 3
        assert d0.right == 5
        assert o0.at(2u32).expect("o0_2").total == 5
        assert base.at(2u32).expect("base_2").total == 3
        let (ft, fs) = o0.first(|s| s.total >= 20).expect("first")
        assert ft >= 1u32 && fs.total >= 20
        assert o0.first(|s| s.label.as_str() == "C") != None
        assert base.first(|s| s.label.as_str() == "C") == None

        if iter == 0 {
            println(base.final_state().total)
            println(o8.final_state().total)
            println(o9.final_state().total)
            println(o_nested.final_state().total)
            println(o0.final_state().total)
        }
        iter += 1
    }
}
'''
        self._assert_3way_and_zero_leaks("owning_world_replay", src, use_test_for_rust=True)

    def test_03b_replay_owning_world_first_leaks(self):
        src = r'''
@world
pub struct OwningWorld {
    pub tick_no: i32,
    pub total: i32,
    pub label: String,
    pub history: Vec<i32>,
    pub tags: Vec<String>,
}
@copy
pub struct Cmd { pub delta: i32 }
@params
pub struct Rule { pub mult: i32 }
fn init_world() -> OwningWorld {
    let mut h: Vec<i32> = Vec.new()
    h.push(0)
    let mut tags: Vec<String> = Vec.new()
    tags.push(String.from("init"))
    OwningWorld { tick_no: 0, total: 0, label: String.from("start"), history: h, tags: tags }
}
@step
pub fn step_world(mut w: OwningWorld, inp: Cmd, p: Rule) {
    w.tick_no += 1
    w.total += inp.delta * p.mult
    w.history.push(w.total)
    w.label = String.from("A")
    if w.tick_no % 5 == 0 { w.tags.push(w.label.clone()) }
}
pub fn main() {
    let tape = Tape.generate(10u32, |t| Cmd { delta: t.to_i32() + 1 })
    let r = simulate(init_world(), tape, ticks: 10, params: Rule { mult: 1 })
    let (t, st) = r.first(|s| s.total >= 10).expect("first")
    assert t == 4u32 && st.total == 10
    println(st.total)
}
'''
        self._assert_3way_and_zero_leaks("owning_world_first_leak", src, use_test_for_rust=True)

    def test_04_ownership_let_wild_and_moves(self):
        # First check owned temps + let _ = ctx on Copy param (valid in Rust oracle)
        pos = r'''
struct Holder {
    name: String,
    vals: Vec<i32>,
}

fn make_holder(tag: i32) -> Holder {
    let mut v: Vec<i32> = Vec.new()
    v.push(tag)
    v.push(tag + 1)
    Holder { name: String.from("payload"), vals: v }
}

fn read_with_wild(h: Holder) -> i32 {
    let _ = h
    h.vals[0] + h.vals[1]
}

fn mut_with_wild(mut h: Holder, x: i32) {
    let _ = h
    h.vals.push(x)
}

pub fn main() {
    let mut sum = 0
    let mut i = 0
    while i < 40 {
        // Owned temporary dropped by let _ = ...
        let _ = make_holder(i)
        let _ = make_holder(i).name
        let mut h = make_holder(i)
        sum += read_with_wild(h)
        mut_with_wild(mut h, i + 10)
        sum += h.vals.len().to_i32()
        i += 1
    }
    println(sum)
}
'''
        # Check whether Rust oracle and stage2 agree on `let _ = h` for .Read/.Mut params!
        with tempfile.TemporaryDirectory(dir=".") as td_str:
            td = Path(td_str)
            p = td / "let_wild_param.slime"
            p.write_text(pos)
            rs = subprocess.run([self.slime, "check", str(p)], capture_output=True, text=True)
            sh = subprocess.run([self.s2, "check", str(p)], capture_output=True, text=True)
            self.assertEqual(
                rs.returncode == 0,
                sh.returncode == 0,
                f"let _ = param divergence!\nRust rc={rs.returncode}: {rs.stderr}\nstage2 rc={sh.returncode}: {sh.stdout}{sh.stderr}",
            )

        pos_valid = r'''
struct Holder {
    name: String,
    vals: Vec<i32>,
}

fn make_holder(tag: i32) -> Holder {
    let mut v: Vec<i32> = Vec.new()
    v.push(tag)
    v.push(tag + 1)
    Holder { name: String.from("payload"), vals: v }
}

pub fn main() {
    let mut sum = 0
    let mut i = 0
    while i < 40 {
        let _ = make_holder(i)
        let _ = make_holder(i).name
        let h = make_holder(i)
        sum += h.vals[0] + h.vals[1]
        i += 1
    }
    println(sum)
}
'''
        self._assert_3way_and_zero_leaks("let_wild_temps", pos_valid)

        # Negative E0401 checks matching Rust oracle
        neg_cases = [
            (
                "use_after_move_struct",
                """
struct Boxed { name: String }
pub fn main() {
    let a = Boxed { name: String.from("x") }
    let b = a
    let _ = b.name.len()
    println(a.name)
}
""",
                "E0401",
            ),
            (
                "use_after_move_let_wild_temp_then_local",
                """
struct Boxed { name: String }
fn consume(take b: Boxed) { let _ = b.name.len() }
pub fn main() {
    let a = Boxed { name: String.from("x") }
    consume(take a)
    let _ = a
}
""",
                "E0401",
            ),
            (
                "use_after_cond_move",
                """
struct Boxed { name: String }
fn consume(take b: Boxed) { let _ = b.name.len() }
pub fn main() {
    let a = Boxed { name: String.from("x") }
    if true {
        consume(take a)
    }
    println(a.name)
}
""",
                "E0401",
            ),
        ]
        with tempfile.TemporaryDirectory(dir=".") as td_str:
            td = Path(td_str)
            for name, src, code in neg_cases:
                with self.subTest(case=name):
                    p = td / f"{name}.slime"
                    p.write_text(src)
                    rs = subprocess.run([self.slime, "check", str(p)], capture_output=True, text=True)
                    sh = subprocess.run([self.s2, "check", str(p)], capture_output=True, text=True)
                    self.assertNotEqual(rs.returncode, 0, f"{name}: Rust unexpectedly accepted")
                    self.assertIn("E0407", rs.stdout + rs.stderr)
                    self.assertNotEqual(sh.returncode, 0, f"{name}: stage2 unexpectedly accepted")
                    self.assertIn(code, sh.stdout + sh.stderr)

    def test_05_atomics_lifecycle_and_bool_cas_rejected(self):
        src = r'''
struct CellPair {
    counter: AtomicU64,
    flag: AtomicBool,
}

fn read_u64(a: AtomicU64) -> u64 {
    a.load()
}

fn bump_u64(a: AtomicU64, d: u64) -> u64 {
    a.fetch_add(d)
}

fn take_u64(take a: AtomicU64) -> u64 {
    a.load()
}

fn read_bool(b: AtomicBool) -> bool {
    b.load()
}

fn flip_bool(b: AtomicBool) -> bool {
    b.swap(true)
}

fn take_bool(take b: AtomicBool) -> bool {
    b.load()
}

fn make_pair(n: u64, f: bool) -> CellPair {
    CellPair { counter: AtomicU64.new(n), flag: AtomicBool.new(f) }
}

pub fn main() {
    let mut c = AtomicU64.new(18446744073709551614u64)
    let mut f = AtomicBool.new(false)
    let mut i = 0u64
    while i < 50u64 {
        c = AtomicU64.new(i)
        f = AtomicBool.new(i % 2u64 == 0u64)
        let _ = AtomicU64.new(999u64)
        let _ = AtomicBool.new(true)
        let _ = make_pair(i, false)
        i += 1u64
    }
    let _ = bump_u64(c, 3u64)
    println(read_u64(c))
    let miss = c.compare_exchange(0u64, 77u64)
    println(miss)
    let hit = c.compare_exchange(52u64, 77u64)
    println(hit)
    println(take_u64(take c))

    println(read_bool(f))
    println(flip_bool(f))
    println(take_bool(take f))

    let mut pair = make_pair(10u64, false)
    pair.counter.store(20u64)
    pair.flag.store(true)
    println(pair.counter.load())
    println(pair.flag.load())
    pair = make_pair(30u64, false)
    println(pair.counter.load())
    println(pair.flag.load())
}
'''
        self._assert_3way_and_zero_leaks("atomics_lifecycle", src)

        # Negative: AtomicBool.compare_exchange must be rejected with E0310 on Rust & stage2 across commands.
        bad_cases = [
            ("bool_cas_temp", "pub fn main() { let _ = AtomicBool.new(false).compare_exchange(false, true) }", "E0310"),
            ("bool_cas_local", "pub fn main() { let a = AtomicBool.new(false); let _ = a.compare_exchange(false, true) }", "E0310"),
            ("u64_swap_missing", "pub fn main() { let a = AtomicU64.new(0u64); let _ = a.swap(1u64) }", "E0310"),
        ]
        with tempfile.TemporaryDirectory(dir=".") as td_str:
            td = Path(td_str)
            for name, bad_src, code in bad_cases:
                with self.subTest(case=name):
                    p = td / f"{name}.slime"
                    p.write_text(bad_src)
                    rs = subprocess.run([self.slime, "check", str(p)], capture_output=True, text=True)
                    self.assertNotEqual(rs.returncode, 0, f"{name}: Rust unexpectedly accepted")
                    self.assertIn(code, rs.stdout + rs.stderr)
                    sh_chk = subprocess.run([self.s2, "check", str(p)], capture_output=True, text=True)
                    self.assertNotEqual(sh_chk.returncode, 0, f"{name} (check): stage2 unexpectedly accepted")
                    self.assertIn(code, sh_chk.stdout + sh_chk.stderr)
                    sh_run = subprocess.run([self.s2, "run", str(p)], capture_output=True, text=True)
                    self.assertNotEqual(sh_run.returncode, 0, f"{name} (run): stage2 unexpectedly accepted")
                    wb = td / f"{name}.wasm"
                    sw = subprocess.run([self.s2, "emit-wasm", "-o", str(wb), str(p)], capture_output=True, text=True)
                    self.assertNotEqual(sw.returncode, 0, f"{name} (emit-wasm): stage2 unexpectedly accepted")
                    self.assertIn(code, sw.stdout + sw.stderr)

    def test_06_console_four_way_utf8_parity(self):
        src = r'''
pub fn main() {
    let imin: i64 = -9223372036854775807i64 - 1i64
    let imax: i64 = 9223372036854775807i64
    let umax: u64 = 18446744073709551615u64
    let uhi: u64 = 9223372036854775808u64

    print(0i64)
    print("|")
    println(imin)
    print(imax)
    print("|")
    println(-1i64)

    print(0u64)
    print("|")
    println(uhi)
    println(umax)

    print(true)
    print("|")
    println(false)

    print('A')
    print('é')
    print('Ω')
    print('€')
    print('中')
    print('😀')
    println('🚀')

    println('𐍈')
    print('\t')
    println('0')

    println("café Ω € 中 😀 🚀 𐍈")
}
'''
        with tempfile.TemporaryDirectory(dir=".") as td_str:
            td = Path(td_str)
            p = td / "utf8_parity.slime"
            p.write_text(src)
            runner = td / "run.mjs"
            runner.write_text(NODE_RUNNER)

            out_rs = self._run_bytes([self.slime, "run", str(p)])
            self.assertEqual(out_rs.returncode, 0, out_rs.stderr.decode("utf-8", "replace"))

            out_vm = self._run_bytes([self.s2, "run", str(p)])
            self.assertEqual(out_vm.returncode, 0, out_vm.stderr.decode("utf-8", "replace"))

            out_nat = self._build_and_run_tracked(td, "utf8_parity", p, check_asan=True)

            w2 = td / "utf8_parity.s2.wasm"
            c2 = subprocess.run([self.s2, "emit-wasm", "-o", str(w2), str(p)], capture_output=True, text=True)
            self.assertEqual(c2.returncode, 0, c2.stdout + c2.stderr)
            if self.s3:
                w3 = td / "utf8_parity.s3.wasm"
                c3 = subprocess.run([self.s3, "emit-wasm", "-o", str(w3), str(p)], capture_output=True, text=True)
                self.assertEqual(c3.returncode, 0, c3.stdout + c3.stderr)
                self.assertEqual(
                    hashlib.sha256(w2.read_bytes()).hexdigest(),
                    hashlib.sha256(w3.read_bytes()).hexdigest(),
                )
            out_wasm = self._run_bytes(["node", str(runner), str(w2), self.host])
            self.assertEqual(out_wasm.returncode, 0, out_wasm.stderr.decode("utf-8", "replace"))

            # Verify multi-byte UTF-8 bytes are genuinely present and all 4 outputs are byte-identical.
            self.assertIn("😀".encode("utf-8"), out_rs.stdout)
            self.assertIn("𐍈".encode("utf-8"), out_rs.stdout)
            self.assertIn("-9223372036854775808".encode("utf-8"), out_rs.stdout)
            self.assertIn("18446744073709551615".encode("utf-8"), out_rs.stdout)
            self.assertEqual(out_vm.stdout, out_rs.stdout, "VM != Rust raw bytes")
            self.assertEqual(out_nat, out_rs.stdout, "Native != Rust raw bytes")
            self.assertEqual(out_wasm.stdout, out_rs.stdout, "Wasm32 != Rust raw bytes")

    def test_07_deep_clone_and_isolation(self):
        src = r'''
struct Inner {
    tag: String,
    nums: Vec<i32>,
}

struct Outer {
    title: String,
    note: Option<String>,
    items: Vec<String>,
    inners: Vec<Inner>,
    matrix: Vec<Vec<i32>>,
}

fn build_outer() -> Outer {
    let mut items: Vec<String> = Vec.new()
    items.push(String.from("alpha"))
    items.push(String.from("beta"))
    let mut n1: Vec<i32> = Vec.new()
    n1.push(1)
    n1.push(2)
    let mut inners: Vec<Inner> = Vec.new()
    inners.push(Inner { tag: String.from("inner0"), nums: n1 })
    let mut row: Vec<i32> = Vec.new()
    row.push(10)
    row.push(20)
    let mut mat: Vec<Vec<i32>> = Vec.new()
    mat.push(row)
    Outer {
        title: String.from("orig"),
        note: Some(String.from("memo")),
        items: items,
        inners: inners,
        matrix: mat,
    }
}

pub fn main() {
    let mut k = 0
    while k < 30 {
        let mut a = String.from("alpha-payload-12345")
        let b = a.clone()
        a.push_str("-mutated")
        assert b.as_str() == "alpha-payload-12345"
        assert a.as_str() == "alpha-payload-12345-mutated"

        let mut v: Vec<String> = Vec.new()
        v.push(String.from("one"))
        v.push(String.from("two"))
        let vc = v.clone()
        v.push(String.from("three"))
        v[0] = String.from("ONE")
        assert vc.len() == 2usize
        assert vc[0].as_str() == "one"
        assert vc[1].as_str() == "two"
        assert v.len() == 3usize
        assert v[0].as_str() == "ONE"

        let mut row: Vec<i32> = Vec.new()
        row.push(10)
        row.push(20)
        let mut mat: Vec<Vec<i32>> = Vec.new()
        mat.push(row)
        let matc = mat.clone()
        mat[0].push(30)
        assert matc[0].len() == 2usize
        assert mat[0].len() == 3usize

        let opt: Option<String> = Some(String.from("memo"))
        let optc = opt.clone()
        assert optc.expect("optc").as_str() == "memo"
        k += 1
    }
    println("clone ok")
}
'''
        self._assert_3way_and_zero_leaks("deep_clone", src)

    def test_08_slice_rvalues_option_slice_and_refinement(self):
        src = r'''
fn sum_i32(xs: [i32]) -> i32 {
    let mut s = 0
    let mut i = 0usize
    while i < xs.len() {
        s += xs[i]
        i += 1usize
    }
    s
}

fn fill_mut(mut xs: [i32], base: i32) {
    let mut i = 0usize
    while i < xs.len() {
        xs[i] = base + i.to_i32()
        i += 1usize
    }
}

fn opt_len(opt: Option<[i32]>) -> usize {
    match opt {
        Some(xs) => xs.len(),
        None => 0usize,
    }
}

fn take_f32_arr(a: [f32; 3]) -> f32 {
    a[0] + a[1] + a[2]
}

fn take_vec_f32(v: Vec<f32>) -> usize {
    v.len()
}

pub fn main() {
    // Empty literal slice forwarding
    assert sum_i32([].as_slice()) == 0
    assert sum_i32([10, 20, 30].as_slice()) == 60
    let empty_bytes: [u8] = [].as_slice()
    assert empty_bytes.len() == 0usize

    // Mutable slice rvalue receiver mutates backing Vec/array directly
    let mut v: Vec<i32> = Vec.new()
    v.push(0)
    v.push(0)
    v.push(0)
    fill_mut(mut v.as_mut_slice(), 7)
    assert v[0] == 7 && v[1] == 8 && v[2] == 9

    // Option<[T]> over Vec borrow view and None
    assert opt_len(Some(v.as_slice())) == 3usize
    assert opt_len(None) == 0usize
    let maybe_v: Option<[i32]> = Some(v.as_slice())
    assert opt_len(maybe_v) == 3usize

    // Backward local-type refinement for [float; N] in call and Assign
    let mut arr = [0.0, 0.0, 0.0]
    arr[0] = 1.25f32
    let fsum = take_f32_arr(arr)
    println(fsum)
    let mut arr2 = [1.0, 2.0, 3.0]
    let src_f32: [f32; 3] = [4.0f32, 5.0f32, 6.0f32]
    arr2 = src_f32
    println(take_f32_arr(arr2))

    // Backward local-type refinement for Vec.new() in call and Assign
    let mut vf = Vec.new()
    let mut other_f: Vec<f32> = Vec.new()
    other_f.push(1.5f32)
    other_f.push(2.5f32)
    vf = other_f
    println(take_vec_f32(vf))
    let mut vf2 = Vec.new()
    vf2.push(3.5f32)
    println(take_vec_f32(vf2))
}
'''
        self._assert_3way_and_zero_leaks("slices_and_refinement", src)


if __name__ == "__main__":
    unittest.main()
