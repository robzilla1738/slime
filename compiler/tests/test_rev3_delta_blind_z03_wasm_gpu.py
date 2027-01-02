#!/usr/bin/env python3
"""Independent blind adversarial review tests for Z03 Wasm32 & multi-target GPU backends.

Run with:
  Z03_SLIMEC=/path/to/slimec SLIME=/path/to/slime SLIME_GPU_METAL=/path/to/slime_gpu_metal \
    python3 -m unittest compiler/tests/test_rev3_delta_blind_z03_wasm_gpu.py -v
"""
import hashlib
import json
import math
import os
from pathlib import Path
import shutil
import struct
import subprocess
import tempfile
import unittest


NODE_RUNNER = r"""
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";

const wasmPath = process.argv[2];
const hostPath = process.argv[3];
const mode = process.argv[4] || "main";
const cfgJson = process.argv[5] || "{}";
const cfg = JSON.parse(cfgJson);

const bytes = fs.readFileSync(wasmPath);
if (!WebAssembly.validate(bytes)) {
  console.error("INVALID_WASM");
  process.exit(3);
}

const mod = await WebAssembly.compile(bytes);
const modImports = WebAssembly.Module.imports(mod).map((i) => `${i.module}.${i.name}`);
const modExports = WebAssembly.Module.exports(mod).map((e) => e.name);

if (mode === "meta") {
  process.stdout.write(JSON.stringify({ imports: modImports, exports: modExports }));
  process.exit(0);
}

const { createSlimeImports } = await import(pathToFileURL(path.resolve(hostPath)).href);
let rawMemory = null;
const decoder = new TextDecoder();
const chunks = [];
let mockIdx = 0;
const opts = { onPrint(text) { chunks.push(text); } };
if (Array.isArray(cfg.nowSeq)) {
  opts.now = () => {
    const idx = Math.min(mockIdx, cfg.nowSeq.length - 1);
    mockIdx += 1;
    return cfg.nowSeq[idx];
  };
}
const imports = createSlimeImports(
  () => ({
    readUtf8(ptr, len) {
      return decoder.decode(new Uint8Array(rawMemory.buffer, ptr, len));
    },
  }),
  opts,
);

const instance = await WebAssembly.instantiate(mod, imports);
rawMemory = instance.exports.memory;

if (mode === "lib") {
  const results = {};
  for (const call of cfg.calls || []) {
    const args = call.args.map((a) => (typeof a === "object" && a && "u64" in a ? BigInt(a.u64) : a));
    const ret = instance.exports[call.fn](...args);
    results[call.name] = typeof ret === "bigint" ? BigInt.asUintN(64, ret).toString() : ret;
  }
  process.stdout.write(JSON.stringify({ imports: modImports, exports: modExports, results }));
  process.exit(0);
}

try {
  instance.exports.main();
} catch (err) {
  const code = typeof err?.code === "number" ? err.code : -1;
  console.error(`CODE=${code} ${String(err)}`);
  process.exit(4);
}
process.stdout.write(chunks.join(""));
"""


class MetalRpc:
    """Minimal stdio RPC client for runtime/slime-rt-gpu/slime_gpu_metal.m."""

    def __init__(self, binary):
        self.proc = subprocess.Popen(
            [binary],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )

    def _readline(self):
        line = self.proc.stdout.readline().decode("utf-8", errors="replace").strip()
        if not line:
            err = self.proc.stderr.read().decode("utf-8", errors="replace")
            raise RuntimeError(f"slime_gpu_metal EOF; stderr={err}")
        if not line.startswith("OK"):
            raise RuntimeError(f"slime_gpu_metal error: {line}")
        return line

    def cmd(self, text, payload=b""):
        self.proc.stdin.write((text + "\n").encode("utf-8"))
        if payload:
            self.proc.stdin.write(payload)
        self.proc.stdin.flush()
        return self._readline()

    def alloc(self, bid, nbytes, usage=25):
        return self.cmd(f"ALLOC {bid} {nbytes} {usage}")

    def write(self, bid, data):
        return self.cmd(f"WRITE {bid} 0 {len(data)}", data)

    def read(self, bid, nbytes):
        self.proc.stdin.write(f"READ {bid} 0 {nbytes}\n".encode("utf-8"))
        self.proc.stdin.flush()
        hdr = self._readline()
        got = int(hdr.split()[1])
        assert got == nbytes, f"short read header {got} != {nbytes}"
        buf = self.proc.stdout.read(nbytes)
        assert len(buf) == nbytes
        return buf

    def compile(self, pid, tx, ty, tz, entry, msl):
        eb = entry.encode("utf-8")
        sb = msl.encode("utf-8")
        return self.cmd(f"COMPILE {pid} {tx} {ty} {tz} {len(eb)} {len(sb)}", eb + sb)

    def dispatch(self, pid, g0, g1, g2, bufs):
        parts = [f"DISPATCH 0 0 {pid} 0 {g0} {g1} {g2} {len(bufs)}"]
        for bid in bufs:
            parts.append(f"{bid} 0")
        parts.append("0 0")
        return self.cmd(" ".join(parts))

    def close(self):
        try:
            self.cmd("QUIT")
        except Exception:
            pass
        self.proc.wait(timeout=5)


GPU_EXT_DRIVER = r"""
mod token
mod integer
mod lexer
mod ast
mod parser
mod manifest
mod resolve
mod instantiate
mod check
mod table_layout
mod borrow
mod reflection
mod specialize
mod mir
mod order_index
mod table_index
mod backend_gpu

use token.{Edition}
use resolve.{resolve_check}
use backend_gpu.{emit_gpu_shaders_ext}

pub fn main() uses { Process, Fs, Console } {
    if Process.arg_count() < 3u32 {
        Console.eprintln("usage: gpu_ext_driver <src.slime> <out_prefix>")
        Process.exit(2)
        return
    }
    let src = Process.arg(1u32)
    let out = Process.arg(2u32)
    let prog = resolve_check(src.as_str(), Edition.V04)
    if prog.diags.len() > 0usize {
        Console.eprintln("resolve error")
        Process.exit(3)
        return
    }
    match emit_gpu_shaders_ext(prog, src.as_str(), Edition.V04, "out.wgsl", "out.msl", "out.hlsl", "out.comp.glsl", "out.dispatch.json") {
        Ok(b) => {
            let mut p = out.clone(); p.push_str(".wgsl")
            let _ = Fs.write_atomic(p.as_str(), b.wgsl.as_bytes())
            p = out.clone(); p.push_str(".msl")
            let _ = Fs.write_atomic(p.as_str(), b.msl.as_bytes())
            p = out.clone(); p.push_str(".hlsl")
            let _ = Fs.write_atomic(p.as_str(), b.hlsl.as_bytes())
            p = out.clone(); p.push_str(".comp.glsl")
            let _ = Fs.write_atomic(p.as_str(), b.glsl.as_bytes())
            p = out.clone(); p.push_str(".shaders.json")
            let _ = Fs.write_atomic(p.as_str(), b.manifest.as_bytes())
            p = out.clone(); p.push_str(".dispatch.json")
            let _ = Fs.write_atomic(p.as_str(), b.dispatch_json.as_bytes())
        }
        Err(msg) => {
            Console.eprintln(msg.as_str())
            Process.exit(1)
        }
    }
}
"""


def find_metal_rt():
    cand = os.environ.get("SLIME_GPU_METAL", "")
    if cand and Path(cand).is_file():
        return str(Path(cand).resolve())
    return ""


def check_balanced_braces(text):
    depth = 0
    for ch in text:
        if ch == "{":
            depth += 1
        elif ch == "}":
            depth -= 1
            if depth < 0:
                return False
    return depth == 0


class BlindZ03WasmGpuTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.repo = Path(__file__).resolve().parents[2]
        cls.s2 = os.environ["Z03_SLIMEC"]
        cls.slime = os.environ["SLIME"]
        cls.host = str((cls.repo / "runtime/slime-rt-web/slime_host.mjs").resolve())
        cls.metal_rt = find_metal_rt()
        cls.gpu_driver_td = tempfile.TemporaryDirectory(dir=".", prefix=".tmp_blind_gpu_drv_")
        drv_dir = Path(cls.gpu_driver_td.name)
        src_dir = cls.repo / "compiler/src"
        for f in src_dir.glob("*.slime"):
            if f.name == "main.slime":
                continue
            (drv_dir / f.name).symlink_to(f)
        drv_main = drv_dir / "main.slime"
        drv_main.write_text(GPU_EXT_DRIVER)
        cls.gpu_driver = str(drv_dir / "gpu_ext_driver")
        env = dict(os.environ)
        env["SLIME_GRANT_FS_ROOT"] = str(Path(".").resolve())
        r = subprocess.run(
            [cls.s2, "build", str(drv_main), "--rt", str(cls.repo / "compiler/rt/slime_selfhost_rt.c"), "-o", cls.gpu_driver],
            capture_output=True, text=True, timeout=60, env=env,
        )
        if r.returncode != 0:
            cls.gpu_driver = ""
            cls.gpu_driver_err = r.stdout + r.stderr
        else:
            cls.gpu_driver_err = ""

    @classmethod
    def tearDownClass(cls):
        cls.gpu_driver_td.cleanup()

    def _compile_wasm(self, td, name, src):
        p = td / f"{name}.slime"
        p.write_text(src)
        w = td / f"{name}.wasm"
        env = dict(os.environ)
        env["SLIME_GRANT_FS_ROOT"] = str(Path(".").resolve())
        r = subprocess.run([self.s2, "emit-wasm", "-o", str(w), str(p)], capture_output=True, text=True, timeout=30, env=env)
        return p, w, r

    def _run_wasm(self, td, w, mode="main", cfg=None):
        runner = td / "run.mjs"
        if not runner.exists():
            runner.write_text(NODE_RUNNER)
        return subprocess.run(
            ["node", str(runner), str(w), self.host, mode, json.dumps(cfg or {})],
            capture_output=True, text=True, timeout=20,
        )

    def _run_rust(self, p):
        return subprocess.run([self.slime, "run", str(p)], capture_output=True, text=True, timeout=20)

    def _emit_gpu_ext(self, td, name, src):
        self.assertTrue(self.gpu_driver, f"failed building gpu_ext_driver: {self.gpu_driver_err}")
        p = td / f"{name}.slime"
        p.write_text(src)
        prefix = td / f"{name}_out"
        env = dict(os.environ)
        env["SLIME_GRANT_FS_ROOT"] = str(Path(".").resolve())
        r = subprocess.run([self.gpu_driver, str(p), str(prefix)], capture_output=True, text=True, timeout=30, env=env)
        out = {}
        if r.returncode == 0:
            for ext in (".wgsl", ".msl", ".hlsl", ".comp.glsl", ".shaders.json", ".dispatch.json"):
                out[ext] = (td / f"{name}_out{ext}").read_text()
        return p, r, out

    def _assert_wasm_matches_rust(self, name, src):
        with tempfile.TemporaryDirectory(dir=".") as t:
            td = Path(t)
            p, w, c = self._compile_wasm(td, name, src)
            self.assertEqual(c.returncode, 0, f"{name} emit-wasm failed: {c.stdout}{c.stderr}")
            rw = self._run_wasm(td, w)
            self.assertEqual(rw.returncode, 0, f"{name} wasm run failed: {rw.stderr}")
            rr = self._run_rust(p)
            self.assertEqual(rr.returncode, 0, f"{name} rust run failed: {rr.stderr}")
            self.assertEqual(rw.stdout, rr.stdout, f"{name} wasm != rust:\nwasm={rw.stdout!r}\nrust={rr.stdout!r}")

    def test_wasm_pure_module_has_only_two_imports(self):
        pure_src = """
struct Pt { x: i32, y: i32 }
pub fn main() {
    let p = Pt { x: 3i32, y: 4i32 }
    println(p.x * p.x + p.y * p.y)
}
"""
        clk_src = """
pub fn main() uses { Clock } {
    let t = Clock.now_ms()
    println(t)
}
"""
        with tempfile.TemporaryDirectory(dir=".") as t:
            td = Path(t)
            _, wp, cp = self._compile_wasm(td, "pure", pure_src)
            self.assertEqual(cp.returncode, 0, cp.stdout + cp.stderr)
            mp = self._run_wasm(td, wp, mode="meta")
            self.assertEqual(mp.returncode, 0, mp.stderr)
            meta_p = json.loads(mp.stdout)
            self.assertEqual(meta_p["imports"], ["env.__slime_print_str", "env.__slime_panic"])

            _, wc, cc = self._compile_wasm(td, "clk", clk_src)
            self.assertEqual(cc.returncode, 0, cc.stdout + cc.stderr)
            mc = self._run_wasm(td, wc, mode="meta")
            self.assertEqual(mc.returncode, 0, mc.stderr)
            meta_c = json.loads(mc.stdout)
            self.assertEqual(
                meta_c["imports"],
                ["env.__slime_print_str", "env.__slime_panic", "slime.now_ms"],
            )

    def test_wasm_clock_real_and_mock_monotonic_edges(self):
        mock_src = """
pub fn main() uses { Clock } {
    let d0 = Clock.delta_secs()
    let d1 = Clock.delta_secs()
    let d2 = Clock.delta_secs()
    let d3 = Clock.delta_secs()
    let ns = Clock.now_ns()
    let um = Clock.unix_ms()
    let dl = Clock.deadline_after_ns(50000000u64)
    let dl0 = Clock.deadline_after_ns(0u64)
    let sat = Clock.deadline_after_ns(18446744073709551615u64)
    let eq_exp = Clock.is_expired(1200000000u64)
    let gt_exp = Clock.is_expired(1200000001u64)
    let lt_exp = Clock.is_expired(1199999999u64)
    Clock.sleep_ms(0)
    println(d0)
    println(d1)
    println(d2)
    println(d3)
    println(ns)
    println(um)
    println(dl)
    println(dl0)
    println(sat)
    println(eq_exp)
    println(gt_exp)
    println(lt_exp)
}
"""
        real_src = """
pub fn main() uses { Clock } {
    let t0 = Clock.now_ms()
    let um = Clock.unix_ms()
    let ns0 = Clock.now_ns()
    let m0 = Clock.monotonic_ns()
    let dl = Clock.deadline_after_ns(10000000000u64)
    let exp_now = Clock.is_expired(dl)
    let d0 = Clock.delta_secs()
    Clock.sleep_ms(0)
    let ns1 = Clock.now_ns()
    println(t0 >= 0u64)
    println(um >= 0u64)
    println(ns1 >= ns0)
    println(m0 >= 0u64)
    println(exp_now)
    println(d0 == 0.0f32)
}
"""
        with tempfile.TemporaryDirectory(dir=".") as t:
            td = Path(t)
            _, wm, cm = self._compile_wasm(td, "clk_mock", mock_src)
            self.assertEqual(cm.returncode, 0, cm.stdout + cm.stderr)
            # delta calls: 1000, 1000 (zero), 950 (backward/negative), 1200 (+250ms from 950 or +200ms from 1000)
            rm = self._run_wasm(td, wm, cfg={"nowSeq": [1000.0, 1000.0, 950.0, 1200.0]})
            self.assertEqual(rm.returncode, 0, rm.stderr)
            lines = rm.stdout.strip().splitlines()
            self.assertEqual(lines[0], "0")
            self.assertEqual(lines[1], "0")
            self.assertEqual(lines[2], "0")
            self.assertEqual(lines[3], "0.25")
            self.assertEqual(lines[4], "1200000000")
            self.assertEqual(lines[5], "1200")
            self.assertEqual(lines[6], "1250000000")
            self.assertEqual(lines[7], "1200000000")
            self.assertEqual(lines[8], "18446744073709551615")
            self.assertEqual(lines[9], "true")
            self.assertEqual(lines[10], "false")
            self.assertEqual(lines[11], "true")

            _, wr, cr = self._compile_wasm(td, "clk_real", real_src)
            self.assertEqual(cr.returncode, 0, cr.stdout + cr.stderr)
            rr = self._run_wasm(td, wr)
            self.assertEqual(rr.returncode, 0, rr.stderr)
            self.assertEqual(rr.stdout.strip().splitlines(), ["true", "true", "true", "true", "false", "true"])

    def test_wasm_float_specials_trig_round_and_fmt_parity(self):
        # 1. Special IEEE bits + round ties + comparisons (exact vs Rust)
        src_specials = """
pub fn main() {
    let pz: f64 = 0.0f64
    let nz: f64 = -0.0f64
    let pinf: f64 = 1.0f64 / pz
    let ninf: f64 = -1.0f64 / pz
    let nanv: f64 = pz / pz
    println(nz.to_bits())
    println(pinf.to_bits())
    println(ninf.to_bits())
    println(nanv == nanv)
    println(nanv != nanv)
    println(nz == pz)
    println(round(0.5f64).to_bits())
    println(round(-0.5f64).to_bits())
    println(round(1.5f64).to_bits())
    println(round(-1.5f64).to_bits())
    println(round(2.5f64).to_bits())
    println(round(-2.5f64).to_bits())
    println(round(-0.0f64).to_bits())
    println(round(pinf).to_bits())
    println(round(ninf).to_bits())
    println(round(0.5f32).to_bits())
    println(round(-0.5f32).to_bits())
    println(round(1.5f32).to_bits())
    println(round(-1.5f32).to_bits())
}
"""
        self._assert_wasm_matches_rust("fp_specials", src_specials)

        # 2. Trig range reduction including 1e6 and -1e6 (vs Rust)
        src_trig = """
pub fn main() {
    let x1: f64 = 1000000.0f64
    let x2: f64 = -1000000.0f64
    let x3: f64 = 0.0f64
    let x4: f64 = -0.0f64
    let pinf: f64 = 1.0f64 / x3
    let nanv: f64 = x3 / x3
    println(sin(x1))
    println(cos(x1))
    println(sin(x2))
    println(cos(x2))
    println(sin(x3).to_bits())
    println(sin(x4).to_bits())
    println(sin(pinf) != sin(pinf))
    println(cos(nanv) != cos(nanv))
}
"""
        with tempfile.TemporaryDirectory(dir=".") as t:
            td = Path(t)
            p, w, c = self._compile_wasm(td, "fp_trig", src_trig)
            self.assertEqual(c.returncode, 0, c.stdout + c.stderr)
            rw = self._run_wasm(td, w)
            self.assertEqual(rw.returncode, 0, rw.stderr)
            rr = self._run_rust(p)
            self.assertEqual(rr.returncode, 0, rr.stderr)
            wl = rw.stdout.strip().splitlines()
            rl = rr.stdout.strip().splitlines()
            self.assertEqual(len(wl), len(rl))
            for i in range(4):
                self.assertAlmostEqual(float(wl[i]), float(rl[i]), delta=1e-6, msg=f"trig line {i}: {wl[i]} vs {rl[i]}")
            self.assertEqual(wl[4:], rl[4:])

    def test_wasm_string_vec_nested_structs_enums_stack_balance(self):
        src = """
struct Inner { a: u8, b: i64, flag: bool, val: f64 }
struct Outer { tag: i32, inner: Inner, name: String, nums: [i32; 4], pair: (u8, i64) }
enum Msg {
    Empty,
    Mixed(u8, i64, bool, f64),
}

fn check_res(r: Result<Option<i32>, String>) -> i32 {
    match r {
        Ok(opt) => match opt {
            Some(v) => v,
            None => -1i32,
        },
        Err(e) => e.len().to_i32() * -10i32,
    }
}

fn make_res(k: i32) -> Result<Option<i32>, String> {
    if k == 0i32 { return Ok(Some(42i32)) }
    if k == 1i32 { return Ok(None) }
    Err(String.from("boom!"))
}

fn check_diff_res(r: Result<i32, i64>) -> i64 {
    if r.is_ok() {
        match r { Ok(v) => v.to_i64(), Err(_) => 0i64 }
    } else {
        match r { Ok(_) => 0i64, Err(e) => e }
    }
}

pub fn main() {
    let mut s = String.new()
    let mut i = 0i32
    while i < 40i32 {
        s.push_str("abcd")
        i += 1i32
    }
    println(s.len())
    let mut v: Vec<i32> = Vec.new()
    let mut vf: Vec<f64> = Vec.new()
    let mut vs: Vec<String> = Vec.new()
    i = 0i32
    while i < 40i32 {
        v.push(i * 3i32)
        vf.push(i.to_f64() * 0.25f64)
        vs.push(String.from("hi"))
        i += 1i32
    }
    println(v.len())
    println(v[39usize])
    println(vf[39usize])
    println(vs.len())
    println(vs[0usize])

    let inn = Inner { a: 7u8, b: 9000000000i64, flag: true, val: 3.25f64 }
    let o = Outer { tag: 9i32, inner: inn, name: String.from("outer"), nums: [10i32, 20i32, 30i32, 40i32], pair: (5u8, 12345678901i64) }
    println(o.inner.b)
    println(o.inner.val)
    println(o.nums[2usize])
    println(o.pair.1)

    let m1 = Msg.Mixed(3u8, 7777777777i64, true, 1.5f64)
    match m1 {
        Msg.Empty => println(0i32),
        Msg.Mixed(x, y, fl, d) => { println(x); println(y); println(fl); println(d) },
    }
    println(check_res(make_res(0i32)))
    println(check_res(make_res(1i32)))
    println(check_res(make_res(2i32)))
    println(check_diff_res(Ok(7i32)))
    println(check_diff_res(Err(5000000000i64)))
}
"""
        self._assert_wasm_matches_rust("nested_types", src)

    def test_wasm_named_enum_struct_variant_supported(self):
        src = """
enum Msg { Empty, Named { label: String, code: i32 } }
pub fn main() {
    let m2 = Msg.Named { label: String.from("ok"), code: 200i32 }
    match m2 {
        Msg.Empty => println(0i32),
        Msg.Named { label, code } => { println(label); println(code) },
    }
}
"""
        self._assert_wasm_matches_rust("named_enum_variant", src)

    def test_wasm_mut_param_and_slice_recursion_shadow_stack(self):
        src = """
fn swap_pair(mut a: i64, mut b: i64) {
    let t = a
    a = b
    b = t
}

fn fill_rec(depth: i32, mut acc: i32, mut arr: [i32; 8]) {
    if depth <= 0i32 {
        return
    }
    let idx = (depth - 1i32).to_usize()
    arr[idx] = depth * 10i32
    acc += depth
    fill_rec(depth - 1i32, mut acc, mut arr)
    arr[idx] += acc
}

pub fn main() {
    let mut x = 100i64
    let mut y = 200i64
    swap_pair(mut x, mut y)
    println(x)
    println(y)
    let mut acc = 1i32
    let mut data: [i32; 8] = [0i32, 0i32, 0i32, 0i32, 0i32, 0i32, 0i32, 0i32]
    fill_rec(8i32, mut acc, mut data)
    println(acc)
    let mut i = 0usize
    while i < 8usize {
        println(data[i])
        i += 1usize
    }
}
"""
        self._assert_wasm_matches_rust("mut_rec_stack", src)

    def test_wasm_float_fmod_inf_and_fmt_precision(self):
        src_fmod_fmt = """
pub fn main() {
    let pinf: f64 = 1.0f64 / 0.0f64
    println(5.0f64 % pinf)
    println(1.9999999f64)
    println(1e25f64)
}
"""
        self._assert_wasm_matches_rust("fp_fmod_fmt", src_fmod_fmt)

    def test_wasm_u64_oob_index_must_trap_bounds(self):
        # 64-bit usize index wrapping to 0 in i32.wrap_i64 MUST trap BOUNDS (3)
        src_oob64 = """
pub fn main() {
    let a: [i32; 4] = [11i32, 22i32, 33i32, 44i32]
    let idx: usize = 4294967296usize
    println(a[idx])
}
"""
        with tempfile.TemporaryDirectory(dir=".") as t:
            td = Path(t)
            _, w, c = self._compile_wasm(td, "oob64", src_oob64)
            self.assertEqual(c.returncode, 0, c.stdout + c.stderr)
            rw = self._run_wasm(td, w)
            self.assertNotEqual(rw.returncode, 0, f"expected TRAP_BOUNDS on a[2^32], got stdout={rw.stdout!r}")
            self.assertIn("CODE=3 ", rw.stderr, f"expected CODE=3, got: {rw.stderr}")

    def test_wasm_wrapping_saturating_checked_boundaries(self):
        src_arith = """
fn show_opt_i64(o: Option<i64>) {
    match o { Some(v) => println(v), None => println("None") }
}
fn show_opt_u64(o: Option<u64>) {
    match o { Some(v) => println(v), None => println("None") }
}
fn show_opt_i8(o: Option<i8>) {
    match o { Some(v) => println(v), None => println("None") }
}
fn show_opt_u8(o: Option<u8>) {
    match o { Some(v) => println(v), None => println("None") }
}
pub fn main() {
    let i64_min: i64 = -9223372036854775807i64 - 1i64
    let i64_max: i64 = 9223372036854775807i64
    let u64_max: u64 = 18446744073709551615u64
    println(i64_max.wrapping_add(1i64))
    println(i64_min.wrapping_sub(1i64))
    println(i64_min.wrapping_mul(-1i64))
    println(i64_max.saturating_add(1i64))
    println(i64_min.saturating_sub(1i64))
    println((0i64).saturating_sub(i64_min))
    println(u64_max.saturating_add(1u64))
    println((0u64).saturating_sub(1u64))
    show_opt_i64(i64_max.checked_add(1i64))
    show_opt_i64(i64_min.checked_sub(1i64))
    show_opt_i64(i64_min.checked_mul(-1i64))
    show_opt_i64((-1i64).checked_mul(i64_min))
    show_opt_i64(i64_min.checked_div(-1i64))
    show_opt_u64(u64_max.checked_add(1u64))
    show_opt_u64((0u64).checked_sub(1u64))
    let i8_max: i8 = 127i8
    let i8_min: i8 = -128i8
    let u8_max: u8 = 255u8
    println(i8_max.wrapping_add(1i8))
    println(i8_min.saturating_sub(1i8))
    println(u8_max.saturating_add(1u8))
    show_opt_i8(i8_max.checked_add(1i8))
    show_opt_i8(i8_min.checked_div(-1i8))
    show_opt_u8(u8_max.checked_add(1u8))
}
"""
        self._assert_wasm_matches_rust("int_boundaries", src_arith)

    def test_wasm_closures_fail_closed_and_call_indirect(self):
        # 1. Capturing closure MUST fail closed
        cap_src = """
pub fn main() {
    let k: i32 = 10i32
    let f = |x: i32| -> i32 { x + k }
    println(f(5i32))
}
"""
        with tempfile.TemporaryDirectory(dir=".") as t:
            td = Path(t)
            _, _, c = self._compile_wasm(td, "cap", cap_src)
            self.assertNotEqual(c.returncode, 0, "capturing closure must fail closed on wasm backend")
            self.assertIn("capturing", (c.stdout + c.stderr).lower())

        # 2. Multiple non-capturing closure signatures via call_indirect
        noncap_src = """
fn apply_i32(f: fn(i32) -> i32, x: i32) -> i32 { f(x) }
fn apply_i64(f: fn(i64, i64) -> i64, a: i64, b: i64) -> i64 { f(a, b) }
fn apply_f64(f: fn(f64, f64) -> f64, a: f64, b: f64) -> f64 { f(a, b) }
fn apply_void(f: fn(i32), x: i32) { f(x) }

fn inc(x: i32) -> i32 { x + 1i32 }
fn add_wide(a: i64, b: i64) -> i64 { a + b }
fn mul_fp(a: f64, b: f64) -> f64 { a * b }
fn noop(x: i32) { let _ = x }

pub fn main() {
    println(apply_i32(inc, 41i32))
    println(apply_i32(|x: i32| -> i32 { x * 3i32 }, 7i32))
    println(apply_i64(add_wide, 3000000000i64, 4000000000i64))
    println(apply_f64(mul_fp, 2.5f64, 4.0f64))
    apply_void(noop, 99i32)
}
"""
        self._assert_wasm_matches_rust("noncap_closures", noncap_src)

        # 3. Indirect closure taking `mut` parameter MUST NOT silently pass by value!
        mut_cb_src = """
fn apply_mut(f: fn(mut i32), mut x: i32) { f(mut x) }
fn inc_mut(mut x: i32) { x += 1i32 }
pub fn main() {
    let mut v = 5i32
    apply_mut(inc_mut, mut v)
    println(v)
}
"""
        self._assert_wasm_matches_rust("indirect_mut_closure", mut_cb_src)

    def test_wasm_library_export_mode(self):
        lib_src = """
fn helper(x: i32) -> i32 { x * 2i32 }
pub fn add_scaled(a: i32, b: i32) -> i32 { helper(a) + b }
pub fn mix_f64(x: f64, y: f64) -> f64 { x * 1.5f64 + y }
pub fn sum_to(n: u64) -> u64 {
    let mut s = 0u64
    let mut i = 1u64
    while i <= n { s += i; i += 1u64 }
    s
}
test "not exported" {
    assert add_scaled(2i32, 3i32) == 7i32
}
"""
        with tempfile.TemporaryDirectory(dir=".") as t:
            td = Path(t)
            _, w, c = self._compile_wasm(td, "mylib", lib_src)
            self.assertEqual(c.returncode, 0, c.stdout + c.stderr)
            cfg = {
                "calls": [
                    {"name": "add", "fn": "add_scaled", "args": [5, 3]},
                    {"name": "mix", "fn": "mix_f64", "args": [4.0, 2.5]},
                    {"name": "sum", "fn": "sum_to", "args": [{"u64": "100"}]},
                ]
            }
            rw = self._run_wasm(td, w, mode="lib", cfg=cfg)
            self.assertEqual(rw.returncode, 0, rw.stderr)
            data = json.loads(rw.stdout)
            self.assertEqual(data["imports"], ["env.__slime_print_str", "env.__slime_panic"])
            self.assertNotIn("main", data["exports"])
            self.assertIn("memory", data["exports"])
            self.assertIn("add_scaled", data["exports"])
            self.assertIn("mix_f64", data["exports"])
            self.assertIn("sum_to", data["exports"])
            self.assertEqual(len(data["exports"]), 4, f"unexpected exports: {data['exports']}")
            self.assertEqual(data["results"]["add"], 13)
            self.assertEqual(data["results"]["mix"], 8.5)
            self.assertEqual(data["results"]["sum"], "5050")

    def test_gpu_ext_multi_kernel_shared_atomics_uniform_layout_and_metal(self):
        src = """
@copy
struct Params {
    dir: vec3,
    scale: f32,
    bias: vec2,
}

@cpu_gpu @workgroup_size(64)
fn k_one(
    @storage(read_write) mut out_f: [f32],
    @storage(read_write) mut stats: [u32],
    @uniform p: Params,
    @builtin(global_invocation_id) gid: u32,
) {
    let v2 = normalize(vec2(3.0, 4.0))
    let v3 = normalize(p.dir)
    let v4 = normalize(vec4(1.0, 2.0, 2.0, 4.0))
    let q = div_rn(1.0, 3.0)
    let m = fma(p.scale, v2.x, p.bias.y)
    workgroup_barrier()
    storage_barrier()
    if gid < 67u32 {
        out_f[gid] = m + v3.x + v4.w + q + f32(gid) * 0.25
        let _old_add = atomicAdd(stats[0], 1u32)
        let _old_min = atomicMin(stats[1], gid + 10u32)
        let _old_max = atomicMax(stats[2], gid + 1u32)
        let _old_ex = atomicExchange(stats[3], 77u32)
    }
}

@cpu_gpu @workgroup_size(32)
fn k_two(
    @storage(read_write) mut out_f: [f32],
    @uniform p: Params,
    @builtin(global_invocation_id) gid: u32,
) {
    let n3 = normalize(vec3(0.0, 3.0, 4.0))
    if gid < 67u32 {
        out_f[gid] = n3.y * p.scale + p.dir.z
    }
}
"""
        with tempfile.TemporaryDirectory(dir=".") as t:
            td = Path(t)
            p, r1, out1 = self._emit_gpu_ext(td, "multi", src)
            self.assertEqual(r1.returncode, 0, f"emit_gpu_shaders_ext failed: {r1.stdout}{r1.stderr}")
            # Determinism check (same source path)
            prefix2 = td / "multi_det"
            env_det = dict(os.environ)
            env_det["SLIME_GRANT_FS_ROOT"] = str(Path(".").resolve())
            r2 = subprocess.run([self.gpu_driver, str(p), str(prefix2)], capture_output=True, text=True, timeout=30, env=env_det)
            self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
            out2 = {ext: (td / f"multi_det{ext}").read_text() for ext in out1}
            for ext in out1:
                self.assertEqual(
                    hashlib.sha256(out1[ext].encode()).hexdigest(),
                    hashlib.sha256(out2[ext].encode()).hexdigest(),
                    f"non-deterministic output for {ext}",
                )

            # Structural checks across all 6 emitted files
            for ext in (".wgsl", ".hlsl", ".comp.glsl", ".msl"):
                self.assertTrue(out1[ext].strip(), f"empty {ext}")
                self.assertTrue(check_balanced_braces(out1[ext]), f"unbalanced braces in {ext}")

            man = json.loads(out1[".shaders.json"])
            disp = json.loads(out1[".dispatch.json"])
            self.assertEqual(len(man["entries"]), 2)
            self.assertEqual(len(disp["kernels"]), 2)
            self.assertIn("Params", man["structs"])
            p_info = man["structs"]["Params"]
            self.assertEqual(p_info["fields"][1]["offset"], 12)  # scale right after vec3!
            self.assertEqual(p_info["size"], 32)
            self.assertEqual(p_info["std140_size"], 32)

            # Verify no duplicate global binding names across explicit multi-kernel shaders!
            self.assertEqual(out1[".wgsl"].count("var<storage, read_write> out_f:"), 1,
                             f"duplicate WGSL binding out_f:\n{out1['.wgsl']}")
            self.assertEqual(out1[".wgsl"].count("var<uniform> _u_p:"), 1,
                             f"duplicate WGSL uniform _u_p:\n{out1['.wgsl']}")
            self.assertEqual(out1[".hlsl"].count("RWStructuredBuffer<float> out_f"), 1,
                             f"duplicate HLSL binding out_f:\n{out1['.hlsl']}")
            self.assertEqual(out1[".hlsl"].count("cbuffer _cb__u_p"), 1,
                             f"duplicate HLSL cbuffer _cb__u_p:\n{out1['.hlsl']}")
            self.assertEqual(out1[".comp.glsl"].count("buffer _sb_out_f"), 1,
                             f"duplicate GLSL buffer _sb_out_f:\n{out1['.comp.glsl']}")
            self.assertEqual(out1[".comp.glsl"].count("uniform _ub__u_p"), 1,
                             f"duplicate GLSL uniform _ub__u_p:\n{out1['.comp.glsl']}")

            self.assertIn("SLIME_ENTRY_k_one", out1[".comp.glsl"])
            self.assertIn("SLIME_ENTRY_k_two", out1[".comp.glsl"])
            self.assertIn("InterlockedAdd", out1[".hlsl"])
            self.assertIn("InterlockedMin", out1[".hlsl"])
            self.assertIn("InterlockedMax", out1[".hlsl"])
            self.assertIn("InterlockedExchange", out1[".hlsl"])
            self.assertIn("atomicAdd", out1[".wgsl"])
            self.assertIn("atomicAdd", out1[".comp.glsl"])

            # Verify backwards-compat CLI --emit-shaders still produces .wgsl/.msl/.shaders.json
            cli_out = td / "cli_pfx"
            env = dict(os.environ)
            env["SLIME_GRANT_FS_ROOT"] = str(Path(".").resolve())
            rc = subprocess.run([self.s2, "check", "--emit-shaders", "-o", str(cli_out), str(p)],
                                capture_output=True, text=True, timeout=30, env=env)
            self.assertEqual(rc.returncode, 0, rc.stdout + rc.stderr)
            for ext in (".wgsl", ".msl", ".shaders.json"):
                self.assertTrue(Path(f"{cli_out}{ext}").is_file(), f"missing {ext} from --emit-shaders")

            # Compile emitted .msl with Apple Metal compiler + static_assert layout check
            msl_path = td / "check_layout.metal"
            msl_src = out1[".msl"] + """
static_assert(sizeof(Params) == 32, "Params size");
static_assert(offsetof(Params, dir) == 0, "dir off");
static_assert(offsetof(Params, scale) == 12, "scale off");
static_assert(offsetof(Params, bias) == 16, "bias off");
"""
            msl_path.write_text(msl_src)
            air_path = td / "check_layout.air"
            mc = subprocess.run(["xcrun", "-sdk", "macosx", "metal", "-c", str(msl_path), "-o", str(air_path)],
                                capture_output=True, text=True, timeout=30)
            self.assertEqual(mc.returncode, 0, f"Metal compile failed:\n{mc.stderr}\nMSL:\n{msl_src}")

            # Live Apple Metal execution with 67 active + 61 sentinel-guarded tail lanes
            if not self.metal_rt:
                self.skipTest("SLIME_GPU_METAL not set")
            rpc = MetalRpc(self.metal_rt)
            try:
                sentinel = -99999.0
                total_lanes = 128
                out_init = struct.pack(f"<{total_lanes}f", *([sentinel] * total_lanes))
                stats_init = struct.pack("<4I", 0, 1000, 0, 1)
                # Params: dir=(0,0,5) at 0..12, scale=2.0 at 12..16, bias=(0.25, 0.5) at 16..24, pad 24..32
                params_bytes = struct.pack("<3ff2f2f", 0.0, 0.0, 5.0, 2.0, 0.25, 0.5, 0.0, 0.0)
                rpc.alloc(1, len(out_init))
                rpc.alloc(2, len(stats_init))
                rpc.alloc(3, len(params_bytes))
                rpc.write(1, out_init)
                rpc.write(2, stats_init)
                rpc.write(3, params_bytes)
                rpc.compile(1, 64, 1, 1, "k_one_entry", out1[".msl"])
                rpc.dispatch(1, 2, 1, 1, [1, 2, 3])
                got_out = struct.unpack(f"<{total_lanes}f", rpc.read(1, len(out_init)))
                got_stats = struct.unpack("<4I", rpc.read(2, len(stats_init)))

                v2x = 3.0 / 5.0
                v3x = 0.0
                v4w = 4.0 / 5.0
                expected_base = (2.0 * v2x + 0.5) + v3x + v4w + (1.0 / 3.0)
                for gid in range(67):
                    self.assertAlmostEqual(got_out[gid], expected_base + gid * 0.25, places=5)
                for gid in range(67, total_lanes):
                    self.assertEqual(got_out[gid], sentinel, f"tail lane {gid} corrupted")
                self.assertEqual(got_stats, (67, 10, 67, 77))

                # Also run k_two
                rpc.alloc(4, len(out_init))
                rpc.write(4, out_init)
                rpc.compile(2, 32, 1, 1, "k_two_entry", out1[".msl"])
                rpc.dispatch(2, 3, 1, 1, [4, 3])
                got_out2 = struct.unpack(f"<{total_lanes}f", rpc.read(4, len(out_init)))
                expected_k2 = (3.0 / 5.0) * 2.0 + 5.0
                for gid in range(67):
                    self.assertAlmostEqual(got_out2[gid], expected_k2, places=5)
                for gid in range(67, total_lanes):
                    self.assertEqual(got_out2[gid], sentinel, f"k_two tail lane {gid} corrupted")
            finally:
                rpc.close()

    def test_gpu_fail_closed_and_shared_atomic_float_rejection(self):
        cases = [
            ("recursion", """
fn rec(x: f32) -> f32 { if x <= 0.0 { return 0.0 }; rec(x - 1.0) }
@cpu_gpu
fn k(x: f32) -> f32 { rec(x) }
"""),
            ("string_in_gpu", """
@cpu_gpu
fn k(x: f32) -> f32 {
    let s: String = String.from("nope")
    x
}
"""),
            ("vec_in_gpu", """
@cpu_gpu
fn k(x: f32) -> f32 {
    let v: Vec<f32> = Vec.new()
    x
}
"""),
            ("storage_atomic_float", """
@cpu_gpu @workgroup_size(64)
fn k(@storage(read_write) mut buf: [f32], @builtin(global_invocation_id) gid: u32) {
    let _o = atomicAdd(buf[0], 1.0)
}
"""),
            ("shared_atomic_float", """
@cpu_gpu @workgroup_size(64)
fn k(@storage(read_write) mut buf: [f32], @builtin(global_invocation_id) gid: u32) {
    @shared let mut s: [f32; 16]
    let _o = atomicAdd(s[0], 1.0)
}
"""),
        ]
        with tempfile.TemporaryDirectory(dir=".") as t:
            td = Path(t)
            for name, src in cases:
                with self.subTest(name=name):
                    _, r, _ = self._emit_gpu_ext(td, name, src)
                    self.assertNotEqual(r.returncode, 0, f"{name} must fail closed in emit_gpu_shaders_ext")

    def test_gpu_glsl_pointwise_uses_gl_global_invocation_id_and_trunc_rem(self):
        src = """
@cpu_gpu
fn neg_rem(x: f32) -> f32 {
    x % 1.0
}
"""
        with tempfile.TemporaryDirectory(dir=".") as t:
            td = Path(t)
            _, r, out = self._emit_gpu_ext(td, "neg_rem", src)
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            glsl = out[".comp.glsl"]
            # Every pointwise GLSL entry has no `_slime_gid` parameter; must use `gl_GlobalInvocationID.x`.
            self.assertNotIn("_slime_gid", glsl, f"GLSL pointwise entry references undeclared _slime_gid:\n{glsl}")
            # GLSL mod(x, y) = x - y * floor(x/y) differs from truncated fmod(x, y) = x - y * trunc(x/y) for x < 0!
            self.assertNotIn("mod(x, 1.0)", glsl, f"GLSL emits floor-based mod() instead of truncated remainder:\n{glsl}")


if __name__ == "__main__":
    unittest.main()
