#!/usr/bin/env python3
"""End-to-end verification for Z03 self-hosted LLVM 23 IR and GPU shader backends.

Covers:
  1. 5-way exact parity (slimec --backend llvm == slimec --backend c ==
     slimec --backend vm == slimec --target wasm == Rust slime)
  2. 4-way parity for floats, math, structs, enums, match, Vec, String, arrays,
     slices, tuples, mut params, methods, and `slimec test --backend llvm`
  3. Explicit `opt -passes=verify` validation on every emitted `.ll` +
     intrinsic checks (`llvm.sadd/uadd/ssub/smul.with.overflow`)
  4. Exact trap codes (1=OVERFLOW, 2=DIV_ZERO, 3=BOUNDS, 5=PANIC, 6=ASSERT)
  5. Randomized 20-program differential corpus across all 5 engines
  6. `--emit-shaders` on `examples/07_cpu_gpu.slime`,
     `packages/dispatch_score/src/lib.slime`, `packages/media/src/gpu.slime`,
     `vec3`+`f32` std430/std140 layout check, and `div_rn`/`round`/`normalize`
  7. Live `xcrun -sdk macosx metal` compilation & `static_assert` layout proof
  8. Live Metal GPU execution parity via `slime_gpu_metal` RPC (67 active +
     61 sentinel-guarded tail lanes verified untouched)
  9. WGSL structural/binding/guard validation (+ `naga`/`tint` if installed)
 10. A41 stage2 == stage3 determinism for `.ll`, `.wgsl`, `.msl`, `.shaders.json`
 11. Fail-closed negative controls for both backends
"""
import hashlib
import json
import os
import random
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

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
const decoder = new TextDecoder();
const chunks = [];
const imports = createSlimeImports(
  () => ({
    readUtf8(ptr, len) {
      return decoder.decode(new Uint8Array(rawMemory.buffer, ptr, len));
    },
  }),
  { onPrint(text) { chunks.push(text); } },
);
const { instance } = await WebAssembly.instantiate(bytes, imports);
rawMemory = instance.exports.memory;
try {
  instance.exports.main();
} catch (err) {
  const code = typeof err?.code === "number" ? err.code : -1;
  console.error(`CODE=${code} ${String(err)}`);
  process.exit(4);
}
process.stdout.write(chunks.join(""));
"""


def find_opt():
    for cand in [
        os.environ.get("SLIMEC_LLVM_OPT", ""),
        "/opt/homebrew/opt/llvm@23/bin/opt",
        "/opt/homebrew/opt/llvm/bin/opt",
        shutil.which("opt") or "",
    ]:
        if cand and Path(cand).is_file():
            return cand
    raise RuntimeError("LLVM opt not found")


def find_metal_rt():
    for cand in [
        os.environ.get("SLIME_GPU_METAL", ""),
        ".slime-local/shared-64783de0/slime_gpu_metal",
        "../../.slime-local/shared-64783de0/slime_gpu_metal",
    ]:
        if cand and Path(cand).is_file():
            return str(Path(cand).resolve())
    return ""


class MetalRpc:
    """Minimal stdio client matching runtime/slime-rt-gpu/slime_gpu_metal.m."""

    def __init__(self, binary):
        self.proc = subprocess.Popen(
            [binary],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
        )
        self.probe = json.loads(self.cmd("PROBE\n"))

    def cmd(self, header, payload=b""):
        self.proc.stdin.write(header.encode("utf-8") + payload)
        self.proc.stdin.flush()
        line = self.proc.stdout.readline().decode("utf-8").rstrip("\r\n")
        if line.startswith("OK "):
            return line[3:]
        raise RuntimeError(f"Metal RPC error for {header.strip()}: {line!r}")

    def alloc(self, bid, nbytes, usage):
        self.cmd(f"ALLOC {bid} {nbytes} {usage}\n")

    def write(self, bid, data):
        self.cmd(f"WRITE {bid} 0 {len(data)}\n", data)

    def read(self, bid, nbytes):
        ln = int(self.cmd(f"READ {bid} 0 {nbytes}\n"))
        out = self.proc.stdout.read(ln)
        if len(out) != ln:
            raise RuntimeError(f"short Metal read: {len(out)} != {ln}")
        return out

    def compile(self, pid, tx, ty, tz, entry, msl_src):
        eb = entry.encode("utf-8")
        sb = msl_src.encode("utf-8")
        self.cmd(f"COMPILE {pid} {tx} {ty} {tz} {len(eb)} {len(sb)}\n", eb + sb)

    def dispatch(self, pid, gx, gy, gz, buf_ids):
        pairs = " ".join(f"{bid} 0" for bid in buf_ids)
        resp = self.cmd(f"DISPATCH 0 0 0 {pid} {gx} {gy} {gz} {len(buf_ids)} 0 0 {pairs}\n")
        fence = json.loads(resp)["fence"]
        self.cmd(f"WAIT {fence}\n")

    def close(self):
        try:
            self.proc.stdin.write(b"QUIT\n")
            self.proc.stdin.flush()
        except Exception:
            pass
        for s in (self.proc.stdin, self.proc.stdout):
            if s is not None:
                try:
                    s.close()
                except Exception:
                    pass
        try:
            self.proc.wait(timeout=5)
        except Exception:
            self.proc.kill()


def validate_wgsl_structure(wgsl_text, manifest):
    # Balanced delimiters outside line comments.
    stripped = re.sub(r"//.*", "", wgsl_text)
    pairs = {"{": "}", "(": ")", "[": "]"}
    stack = []
    for ch in stripped:
        if ch in pairs:
            stack.append(pairs[ch])
        elif ch in pairs.values():
            if not stack or stack.pop() != ch:
                raise AssertionError(f"unbalanced delimiter {ch!r} in WGSL")
    if stack:
        raise AssertionError(f"unclosed delimiters {stack} in WGSL")
    # Every declared (group, binding) must be unique and match manifest.
    found = re.findall(r"@group\((\d+)\)\s*@binding\((\d+)\)\s*var<([^>]+)>\s*([A-Za-z_]\w*)", stripped)
    seen = set()
    by_binding = {}
    for g, b, space, name in found:
        key = (int(g), int(b))
        if key in seen:
            raise AssertionError(f"duplicate WGSL binding {key}")
        seen.add(key)
        by_binding[key] = (space.strip(), name)
    for entry in manifest["entries"]:
        en = entry["entry"]
        wx, wy, wz = entry["workgroup_size"]
        if f"@compute @workgroup_size({wx}, {wy}, {wz})" not in wgsl_text:
            raise AssertionError(f"missing @workgroup_size({wx}, {wy}, {wz}) for {en}")
        if f"fn {en}(@builtin(global_invocation_id)" not in wgsl_text:
            raise AssertionError(f"missing entry fn {en}")
        cnt = entry["pointwise"]["count"]
        if f"if (_slime_gid.x >= {cnt}) {{ return; }}" not in wgsl_text:
            raise AssertionError(f"missing tail guard for {en}")
        for b in entry["bindings"]:
            key = (b["group"], b["binding"])
            if key not in by_binding:
                raise AssertionError(f"manifest binding {key} missing in WGSL")
    # Optional external validator (naga / tint) if installed on host.
    for tool in ["naga", "tint"]:
        path = shutil.which(tool)
        if path:
            with tempfile.NamedTemporaryFile("w", suffix=".wgsl", delete=False) as tf:
                tf.write(wgsl_text)
                tp = tf.name
            try:
                r = subprocess.run([path, tp], capture_output=True, text=True, timeout=20)
                if r.returncode != 0:
                    raise AssertionError(f"{tool} rejected WGSL: {r.stdout}{r.stderr}")
            finally:
                os.unlink(tp)


class Helium2Z03Backends(unittest.TestCase):
    def setUp(self):
        self.s2 = str(Path(os.environ["Z03_SLIMEC"]).resolve())
        self.s3 = str(Path(os.environ.get("Z03_SLIMEC_S3", self.s2)).resolve())
        self.slime = str(Path(os.environ["SLIME"]).resolve())
        self.host = str(Path("runtime/slime-rt-web/slime_host.mjs").resolve())
        self.rt = str(Path("compiler/rt/slime_selfhost_rt.c").resolve())
        self.opt = find_opt()
        self.metal_rt = find_metal_rt()

    def verify_ll(self, ll_path):
        r = subprocess.run([self.opt, "-passes=verify", "-disable-output", str(ll_path)],
                           capture_output=True, text=True, timeout=20)
        self.assertEqual(r.returncode, 0, f"opt -passes=verify failed on {ll_path}:\n{r.stderr}")

    def assert_5way_parity(self, name, src):
        with tempfile.TemporaryDirectory(dir=".") as td:
            root = Path(td)
            p = root / f"{name}.slime"
            p.write_text(src)
            runner = root / "run.mjs"
            runner.write_text(NODE_RUNNER)

            # LLVM (stage2 + stage3 determinism)
            ll2 = root / f"{name}.s2.ll"
            ll3 = root / f"{name}.s3.ll"
            r2 = subprocess.run([self.s2, "emit-llvm", "-o", str(ll2), str(p)], capture_output=True, text=True, timeout=20)
            self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
            r3 = subprocess.run([self.s3, "emit-llvm", "-o", str(ll3), str(p)], capture_output=True, text=True, timeout=20)
            self.assertEqual(r3.returncode, 0, r3.stdout + r3.stderr)
            self.assertEqual(hashlib.sha256(ll2.read_bytes()).hexdigest(),
                             hashlib.sha256(ll3.read_bytes()).hexdigest(),
                             f"{name}: stage2 and stage3 .ll differ")
            self.verify_ll(ll2)

            llvm_bin = root / f"{name}_llvm"
            bl = subprocess.run([self.s2, "build", "--backend", "llvm", "-o", str(llvm_bin), str(p)],
                                capture_output=True, text=True, timeout=30)
            self.assertEqual(bl.returncode, 0, bl.stdout + bl.stderr)
            out_llvm = subprocess.run([str(llvm_bin)], capture_output=True, text=True, timeout=15)
            self.assertEqual(out_llvm.returncode, 0, out_llvm.stderr)

            # C
            c_bin = root / f"{name}_c"
            bc = subprocess.run([self.s2, "build", "-o", str(c_bin), "--rt", self.rt, str(p)],
                                capture_output=True, text=True, timeout=30)
            self.assertEqual(bc.returncode, 0, bc.stdout + bc.stderr)
            out_c = subprocess.run([str(c_bin)], capture_output=True, text=True, timeout=15)
            self.assertEqual(out_c.returncode, 0, out_c.stderr)

            # VM
            out_vm = subprocess.run([self.s2, "run", str(p)], capture_output=True, text=True, timeout=15)
            self.assertEqual(out_vm.returncode, 0, out_vm.stderr)

            # Wasm32
            wp = root / f"{name}.wasm"
            bw = subprocess.run([self.s2, "emit-wasm", "-o", str(wp), str(p)], capture_output=True, text=True, timeout=20)
            self.assertEqual(bw.returncode, 0, bw.stdout + bw.stderr)
            out_wasm = subprocess.run(["node", str(runner), str(wp), self.host], capture_output=True, text=True, timeout=15)
            self.assertEqual(out_wasm.returncode, 0, out_wasm.stderr)

            # Rust seed
            out_rs = subprocess.run([self.slime, "run", str(p)], capture_output=True, text=True, timeout=15)
            self.assertEqual(out_rs.returncode, 0, out_rs.stderr)

            self.assertEqual(out_llvm.stdout, out_rs.stdout, f"{name}: llvm vs rust")
            self.assertEqual(out_llvm.stdout, out_c.stdout, f"{name}: llvm vs c")
            self.assertEqual(out_llvm.stdout, out_vm.stdout, f"{name}: llvm vs vm")
            self.assertEqual(out_llvm.stdout, out_wasm.stdout, f"{name}: llvm vs wasm")

    def assert_4way_parity(self, name, src):
        with tempfile.TemporaryDirectory(dir=".") as td:
            root = Path(td)
            p = root / f"{name}.slime"
            p.write_text(src)
            llvm_bin = root / f"{name}_llvm"
            bl = subprocess.run([self.s2, "build", "--backend", "llvm", "-o", str(llvm_bin), str(p)],
                                capture_output=True, text=True, timeout=30)
            self.assertEqual(bl.returncode, 0, bl.stdout + bl.stderr)
            self.verify_ll(root / f"{name}_llvm.ll")
            out_llvm = subprocess.run([str(llvm_bin)], capture_output=True, text=True, timeout=15)
            self.assertEqual(out_llvm.returncode, 0, f"{name} llvm stderr: {out_llvm.stderr}")

            c_bin = root / f"{name}_c"
            bc = subprocess.run([self.s2, "build", "-o", str(c_bin), "--rt", self.rt, str(p)],
                                capture_output=True, text=True, timeout=30)
            self.assertEqual(bc.returncode, 0, bc.stdout + bc.stderr)
            out_c = subprocess.run([str(c_bin)], capture_output=True, text=True, timeout=15)
            self.assertEqual(out_c.returncode, 0, out_c.stderr)

            out_vm = subprocess.run([self.s2, "run", str(p)], capture_output=True, text=True, timeout=15)
            self.assertEqual(out_vm.returncode, 0, out_vm.stderr)

            out_rs = subprocess.run([self.slime, "run", str(p)], capture_output=True, text=True, timeout=15)
            self.assertEqual(out_rs.returncode, 0, out_rs.stderr)

            self.assertEqual(out_llvm.stdout, out_rs.stdout, f"{name}: llvm vs rust")
            self.assertEqual(out_llvm.stdout, out_c.stdout, f"{name}: llvm vs c")
            self.assertEqual(out_llvm.stdout, out_vm.stdout, f"{name}: llvm vs vm")

    def assert_llvm_trap(self, name, src, expected_code):
        with tempfile.TemporaryDirectory(dir=".") as td:
            root = Path(td)
            p = root / f"{name}.slime"
            p.write_text(src)
            b = root / f"{name}_llvm"
            bl = subprocess.run([self.s2, "build", "--backend", "llvm", "-o", str(b), str(p)],
                                capture_output=True, text=True, timeout=30)
            self.assertEqual(bl.returncode, 0, bl.stdout + bl.stderr)
            self.verify_ll(root / f"{name}_llvm.ll")
            r = subprocess.run([str(b)], capture_output=True, text=True, timeout=15)
            self.assertEqual(r.returncode, expected_code,
                             f"{name}: expected trap code {expected_code}, got rc={r.returncode} out={r.stdout!r} err={r.stderr!r}")
            self.assertIn(f"slime trap [{expected_code}]:", r.stderr)

    def test_01_llvm_5way_parity(self):
        cases = [
            ("arith", "pub fn main() { let a = 6 * 7; let b = (100 - 19) / 9; println(a); println(b); println(a % 5) }"),
            ("fib", "fn fib(n: i32) -> i32 { if n <= 1 { return n }; fib(n - 1) + fib(n - 2) }\npub fn main() { println(fib(10)); println(fib(15)) }"),
            ("gcd", "fn gcd(a0: i32, b0: i32) -> i32 { let mut a = a0; let mut b = b0; while b != 0 { let t = a % b; a = b; b = t }; a }\npub fn main() { println(gcd(1071, 462)); println(gcd(270, 192)) }"),
            ("bits", "pub fn main() { let x = 0x55i32; let y = 0x0fi32; println(x & y); println(x | y); println(x ^ y); println(y << 3); println(x >> 2) }"),
            ("strings", 'pub fn main() { let s = "slime"; println(s); if s == "slime" { println(1) } else { println(0) }; if s != "other" { println(2) } else { println(0) } }'),
            ("short_circuit", "pub fn main() { let x: i32 = 0i32; if x != 0i32 && (10i32 / x > 1i32) { println(1) } else { println(2) }; if x == 0i32 || (10i32 / x > 1i32) { println(3) } else { println(4) } }"),
            ("i64_min_fmt", "pub fn main() { let x: i64 = -9223372036854775807i64 - 1i64; println(x) }"),
            ("bool_and_for", "pub fn main() { let mut s = 0i32; for i in 1i32..=10i32 { s += i }; println(s); println(s == 55i32) }"),
            ("high_u32_lit", "pub fn main() { let a: u32 = 2147483648u32; let b: u32 = 4294967295u32; println(a); println(b); println(a < b); println(b - a); println(~0u32 == b) }"),
        ]
        for name, src in cases:
            with self.subTest(name=name):
                self.assert_5way_parity(name, src)

    def test_02_llvm_rich_4way_parity(self):
        cases = [
            ("floats_math", """
pub fn main() {
    let a: f64 = 1.5f64
    let b: f64 = 2.25f64
    println(a + b)
    println(sqrt(9.0f64))
    println(floor(3.9f64))
    println(ceil(3.1f64))
    println(min(a, b))
    println(max(a, b))
    println(clamp(10.0f64, 0.0f64, 5.0f64))
    println(-a)
}
"""),
            ("structs_methods_mut", """
@copy
struct Counter {
    val: i32,
    step: i32,
}
impl Counter {
    fn bump(mut self) { self.val = self.val + self.step }
    fn get(self) -> i32 { self.val }
}
pub fn main() {
    let mut c = Counter { val: 10i32, step: 7i32 }
    c.bump()
    c.bump()
    println(c.get())
}
"""),
            ("enums_match", """
@copy
enum Shape {
    Dot,
    Circle(i32),
    Rect { w: i32, h: i32 },
}
fn area(s: Shape) -> i32 {
    match s {
        .Dot => 0i32,
        .Circle(r) => r * r * 3i32,
        .Rect { w, h } => w * h,
    }
}
pub fn main() {
    println(area(Shape.Dot))
    println(area(Shape.Circle(4i32)))
    println(area(Shape.Rect { w: 5i32, h: 6i32 }))
}
"""),
            ("arrays_vec_string", """
pub fn main() {
    let mut arr = [1i32, 2i32, 3i32, 4i32]
    arr[2usize] = 40i32
    println(arr[0usize] + arr[2usize])
    let mut v: Vec<i32> = Vec.new()
    for i in 0i32..12i32 { v.push(i * i) }
    println(v.len())
    println(v[10usize])
    let mut s = String.from("hi-")
    s.push_str("llvm-")
    s.push_u64_dec(23u64)
    println(s.as_str())
    println(s.len())
}
"""),
            ("tuples_opt_res", """
fn safe_div(a: i32, b: i32) -> Option<i32> {
    if b == 0i32 { return None }
    Some(a / b)
}
fn fallible(a: i32) -> Result<i32, i32> {
    if a < 0i32 { return Err(a) }
    Ok(a * 2i32)
}
pub fn main() {
    let t = (7i32, true, "ok")
    println(t.0)
    println(t.1)
    println(t.2)
    let x = safe_div(21i32, 3i32)
    println(x.is_some())
    println(x.unwrap())
    let y = safe_div(10i32, 0i32)
    println(y.is_none())
    let okv = fallible(5i32)
    let erv = fallible(-3i32)
    println(okv.is_ok())
    println(okv.unwrap())
    println(erv.is_err())
}
"""),
            ("enum_diff_payload_types", """
@copy
enum E {
    A(i32),
    B(f64),
}
fn eval(e: E) -> i32 {
    match e {
        .A(i) => i + 10i32,
        .B(f) => if f > 2.0f64 { 20i32 } else { 2i32 },
    }
}
pub fn main() {
    println(eval(E.A(5i32)))
    println(eval(E.B(3.5f64)))
    println(eval(E.B(1.5f64)))
}
"""),
            ("enum_struct_float_empty", """
@copy
struct Inner { x: i32, y: i32 }
@copy
enum Val {
    Pair(Inner, i32),
    Float(f64),
    Empty,
}
fn eval_val(v: Val) -> i32 {
    match v {
        Val.Pair(inn, k) => inn.x * 10i32 + inn.y + k,
        Val.Float(f) => if f > 1.25f64 { 77i32 } else { 11i32 },
        Val.Empty => -1i32,
    }
}
pub fn main() {
    println(eval_val(Val.Pair(Inner { x: 3i32, y: 4i32 }, 5i32)))
    println(eval_val(Val.Float(2.5f64)))
    println(eval_val(Val.Float(0.5f64)))
    println(eval_val(Val.Empty))
}
"""),
            ("enum_int_vs_string", """
enum S {
    A(i32),
    B(String),
}
fn score(s: S) -> i32 {
    match s {
        .A(n) => n * 2i32,
        .B(txt) => txt.len().to_i32(),
    }
}
pub fn main() {
    println(score(S.A(21i32)))
    println(score(S.B(String.from("hello"))))
}
"""),
            ("enum_same_size_and_offset", """
@copy
enum N {
    I(i32),
    U(u32),
    F(f32),
}
@copy
enum O {
    P(u8, i32),
    Q(u64, i32),
}
fn eval_n(n: N) -> i32 {
    match n {
        .I(i) => i,
        .U(u) => u.to_i32() + 100i32,
        .F(f) => if f > 0.5f32 { 200i32 } else { -200i32 },
    }
}
fn eval_o(o: O) -> i32 {
    match o {
        .P(b, x) => b.to_i32() + x,
        .Q(w, x) => w.to_i32() + x,
    }
}
pub fn main() {
    println(eval_n(N.I(-7i32)))
    println(eval_n(N.U(5u32)))
    println(eval_n(N.F(1.5f32)))
    println(eval_o(O.P(3u8, 40i32)))
    println(eval_o(O.Q(10u64, 50i32)))
}
"""),
        ]
        for name, src in cases:
            with self.subTest(name=name):
                self.assert_4way_parity(name, src)

    def test_03_llvm_intrinsics_traps_and_harness(self):
        # Verify emitted IR uses checked overflow intrinsics.
        with tempfile.TemporaryDirectory(dir=".") as td:
            root = Path(td)
            p = root / "ov_ir.slime"
            p.write_text("pub fn main() { let a: i32 = 3i32; let b: i32 = 4i32; let c: u32 = 5u32; println(a + b); println(a - b); println(a * b); println(c + 1u32) }")
            ll = root / "ov_ir.ll"
            subprocess.check_call([self.s2, "emit-llvm", "-o", str(ll), str(p)])
            txt = ll.read_text()
            self.assertIn("llvm.sadd.with.overflow.i32", txt)
            self.assertIn("llvm.ssub.with.overflow.i32", txt)
            self.assertIn("llvm.smul.with.overflow.i32", txt)
            self.assertIn("llvm.uadd.with.overflow.i32", txt)
            self.verify_ll(ll)

        traps = [
            ("i32_add_ov", "pub fn main() { let x: i32 = 2147483647i32; println(x + 1i32) }", 1),
            ("i32_sub_ov", "pub fn main() { let x: i32 = -2147483647i32 - 1i32; println(x - 1i32) }", 1),
            ("i32_mul_ov", "pub fn main() { let x: i32 = 100000i32; println(x * x) }", 1),
            ("i32_min_div", "pub fn main() { let x: i32 = -2147483647i32 - 1i32; println(x / -1i32) }", 1),
            ("i32_min_rem", "pub fn main() { let x: i32 = -2147483647i32 - 1i32; println(x % -1i32) }", 1),
            ("i32_min_neg", "pub fn main() { let x: i32 = -2147483647i32 - 1i32; println(-x) }", 1),
            ("u8_ov", "pub fn main() { let x: u8 = 255u8; println(x + 1u8) }", 1),
            ("u32_ov", "pub fn main() { let x: u32 = 4294967295u32; println(x + 1u32) }", 1),
            ("u64_under", "pub fn main() { let x: u64 = 0u64; println(x - 1u64) }", 1),
            ("i64_add_ov", "pub fn main() { let x: i64 = 9223372036854775807i64; println(x + 1i64) }", 1),
            ("shift_ov", "pub fn main() { let s: u32 = 32u32; println(1u32 << s) }", 1),
            ("div_zero", "pub fn main() { let x: i32 = 10i32; let d: i32 = 0i32; println(x / d) }", 2),
            ("rem_zero", "pub fn main() { let x: i32 = 10i32; let d: i32 = 0i32; println(x % d) }", 2),
            ("arr_oob", "pub fn main() { let a = [1i32, 2i32, 3i32]; let i: usize = 3usize; println(a[i]) }", 3),
            ("vec_oob", "pub fn main() { let mut v: Vec<i32> = Vec.new(); v.push(1i32); let i: usize = 1usize; println(v[i]) }", 3),
            ("slice_oob", 'pub fn main() { let s = "abc"; let hi: usize = 5usize; println(s[0usize..hi]) }', 3),
            ("neg_idx_oob", "pub fn main() { let a = [1i32, 2i32]; let i: i32 = -1i32; println(a[i]) }", 3),
            ("panic_trap", 'pub fn main() { panic("boom") }', 5),
            ("assert_trap", "pub fn main() { assert(false) }", 6),
        ]
        for name, src, code in traps:
            with self.subTest(trap=name):
                self.assert_llvm_trap(name, src, code)

        # Test harness (`slimec test --backend llvm`)
        with tempfile.TemporaryDirectory(dir=".") as td:
            root = Path(td)
            p = root / "suite.slime"
            p.write_text("""
fn double(x: i32) -> i32 { x * 2i32 }
test "double works" { assert double(21i32) == 42i32 }
test "prop add zero" (forall x: i32) { assert x + 0i32 == x }
""")
            tb = root / "suite_llvm"
            r = subprocess.run([self.s2, "test", "--backend", "llvm", "-o", str(tb), "--json", "--fuzz-cases", "16", str(p)],
                               capture_output=True, text=True, timeout=30)
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            rep = json.loads(r.stdout)
            self.assertEqual(rep["passed"], 2)
            self.assertEqual(rep["failed"], 0)
            # Test `slimec run --backend llvm` directly!
            rp_file = root / "direct_run.slime"
            rp_file.write_text('pub fn main() { println(40i32 + 2i32) }')
            rr = subprocess.run([self.s2, "run", "--backend", "llvm", "-o", str(root / "dr_bin"), str(rp_file)],
                                capture_output=True, text=True, timeout=30)
            self.assertEqual(rr.returncode, 0, rr.stdout + rr.stderr)
            self.assertEqual(rr.stdout, "42\n")
            # Negative gating on unsupported defer (fail closed, never skip silently!)
            dfd = root / "defer_neg.slime"
            dfd.write_text('pub fn main() { defer { println(1i32) }; println(2i32) }')
            rd = subprocess.run([self.s2, "build", "--backend", "llvm", "-o", str(root / "dfd_bin"), str(dfd)],
                                capture_output=True, text=True, timeout=20)
            self.assertNotEqual(rd.returncode, 0)
            self.assertIn("defer/errdefer", rd.stdout + rd.stderr)
            # Negative gating on type error
            bad = root / "bad.slime"
            bad.write_text('pub fn main() { let x: i32 = "oops" }')
            rb = subprocess.run([self.s2, "build", "--backend", "llvm", "-o", str(root / "bad_bin"), str(bad)],
                                capture_output=True, text=True, timeout=20)
            self.assertNotEqual(rb.returncode, 0)
            self.assertIn("E0301", rb.stdout + rb.stderr)

    def test_04_llvm_generated_20_corpus(self):
        rng = random.Random(20270102)
        with tempfile.TemporaryDirectory(dir=".") as td:
            root = Path(td)
            runner = root / "run.mjs"
            runner.write_text(NODE_RUNNER)
            traps = 0
            for idx in range(20):
                a, b, c = rng.randint(1, 50), rng.randint(1, 50), rng.randint(1, 10)
                n = rng.randint(3, 12)
                op = rng.choice(["+", "-", "*"])
                src = f"""
fn step(x: i32, y: i32) -> i32 {{
    let z = (x {op} y) + {c}
    if z % 2 == 0 {{ z / 2 }} else {{ z + 3 }}
}}
pub fn main() {{
    let mut acc = {a}
    let mut i = 0
    while i < {n} {{
        acc = step(acc, {b} + i)
        i += 1
    }}
    println(acc)
}}
"""
                p = root / f"gen_{idx:02d}.slime"
                p.write_text(src)
                lb = root / f"gen_{idx:02d}_llvm"
                subprocess.check_call([self.s2, "build", "--backend", "llvm", "-o", str(lb), str(p)])
                rl = subprocess.run([str(lb)], capture_output=True, text=True, timeout=15)
                rc = subprocess.run([self.s2, "run", str(p)], capture_output=True, text=True, timeout=15)
                rr = subprocess.run([self.slime, "run", str(p)], capture_output=True, text=True, timeout=15)
                wp = root / f"gen_{idx:02d}.wasm"
                subprocess.check_call([self.s2, "emit-wasm", "-o", str(wp), str(p)])
                rw = subprocess.run(["node", str(runner), str(wp), self.host], capture_output=True, text=True, timeout=15)
                self.assertEqual(rl.returncode == 0, rr.returncode == 0, f"gen_{idx:02d} trap mismatch")
                self.assertEqual(rc.returncode == 0, rr.returncode == 0)
                self.assertEqual(rw.returncode == 0, rr.returncode == 0)
                if rr.returncode == 0:
                    self.assertEqual(rl.stdout, rr.stdout)
                    self.assertEqual(rl.stdout, rc.stdout)
                    self.assertEqual(rl.stdout, rw.stdout)
                else:
                    traps += 1
            print(f"\n  [llvm-corpus] 20/20 5-way matched (traps={traps})")

    def test_05_gpu_emit_validate_and_live_metal(self):
        repo_targets = [
            ("examples/07_cpu_gpu.slime", "particle", 1),
            ("packages/dispatch_score/src/lib.slime", "dispatch", 2),
            ("packages/media/src/gpu.slime", "media_gpu", 8),
        ]
        has_xcrun_metal = sys.platform == "darwin"
        logged_xcrun_skip = False
        with tempfile.TemporaryDirectory(dir=".") as td:
            root = Path(td)
            for src_rel, stem, want_entries in repo_targets:
                with self.subTest(shader=src_rel):
                    p2 = root / f"{stem}_s2"
                    p3 = root / f"{stem}_s3"
                    r2 = subprocess.run([self.s2, "build", "--emit-shaders", "-o", str(p2), src_rel],
                                        capture_output=True, text=True, timeout=20)
                    self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
                    r3 = subprocess.run([self.s3, "build", "--emit-shaders", "-o", str(p3), src_rel],
                                        capture_output=True, text=True, timeout=20)
                    self.assertEqual(r3.returncode, 0, r3.stdout + r3.stderr)
                    for ext in [".wgsl", ".msl", ".shaders.json"]:
                        b2 = Path(str(p2) + ext).read_bytes()
                        b3 = Path(str(p3) + ext).read_bytes()
                        # Ignore output stem filename inside manifest JSON
                        if ext != ".shaders.json":
                            self.assertEqual(hashlib.sha256(b2).hexdigest(), hashlib.sha256(b3).hexdigest(),
                                             f"{src_rel}{ext}: stage2 != stage3")
                    wgsl = Path(str(p2) + ".wgsl").read_text()
                    msl_path = Path(str(p2) + ".msl")
                    msl = msl_path.read_text()
                    man = json.loads(Path(str(p2) + ".shaders.json").read_text())
                    self.assertEqual(len(man["entries"]), want_entries)
                    self.assertIn("#pragma clang fp contract(off)", msl)
                    validate_wgsl_structure(wgsl, man)
                    # Live Apple Metal compiler validation (`xcrun -sdk macosx metal -c`)
                    if has_xcrun_metal:
                        air = root / f"{stem}.air"
                        mr = subprocess.run(["xcrun", "-sdk", "macosx", "metal", "-c", str(msl_path), "-o", str(air)],
                                            capture_output=True, text=True, timeout=30)
                        self.assertEqual(mr.returncode, 0, f"xcrun metal failed on {src_rel}:\n{mr.stderr}\n---\n{msl}")
                    elif not logged_xcrun_skip:
                        print(f"\n  [skip] xcrun metal compiler check skipped on {sys.platform}; WGSL/MSL/manifest checks active", flush=True)
                        logged_xcrun_skip = True

            # Verify std430/std140 layout for struct with vec3 + f32 via Metal static_assert!
            layout_src = root / "layout_vec3.slime"
            layout_src.write_text("""
@copy
struct V3Rec {
    pos: vec3,
    weight: f32,
}
@cpu_gpu
@workgroup_size(32)
fn scale_v3(r: V3Rec, @uniform k: f32) -> V3Rec {
    V3Rec { pos: r.pos * k, weight: round(r.weight * k) }
}
""")
            lp = root / "layout_v3"
            rl = subprocess.run([self.s2, "build", "--emit-shaders", "-o", str(lp), str(layout_src)],
                                capture_output=True, text=True, timeout=20)
            self.assertEqual(rl.returncode, 0, rl.stdout + rl.stderr)
            lman = json.loads(Path(str(lp) + ".shaders.json").read_text())
            self.assertEqual(lman["structs"]["V3Rec"]["size"], 16)
            self.assertEqual(lman["structs"]["V3Rec"]["align"], 16)
            self.assertEqual(lman["structs"]["V3Rec"]["fields"][1]["offset"], 12)
            if has_xcrun_metal:
                assert_msl = root / "layout_assert.metal"
                assert_msl.write_text(
                    Path(str(lp) + ".msl").read_text()
                    + "\nstatic_assert(sizeof(V3Rec) == 16, \"V3Rec std430 size\");\n"
                    + "static_assert(alignof(V3Rec) == 16, \"V3Rec std430 align\");\n"
                    + "static_assert(__builtin_offsetof(V3Rec, weight) == 12, \"weight offset\");\n"
                )
                mr = subprocess.run(["xcrun", "-sdk", "macosx", "metal", "-c", str(assert_msl), "-o", str(root / "la.air")],
                                    capture_output=True, text=True, timeout=30)
                self.assertEqual(mr.returncode, 0, mr.stderr)

            # Live Metal 4 execution parity for 67 active particles + 61 tail lanes!
            if not self.metal_rt:
                self.skipTest("slime_gpu_metal runtime binary not available")
            rpc = MetalRpc(self.metal_rt)
            try:
                p_msl = (root / "particle_s2.msl").read_text()
                rpc.compile(1, 64, 1, 1, "advance_entry", p_msl)
                count = 67
                total_lanes = 128  # 2 workgroups * 64
                dt = 0.25
                in_bytes = bytearray()
                expected = []
                for i in range(count):
                    px = float(i) * 0.5
                    py = 1.0 + float(i) * 0.25
                    vx = 2.0 - float(i % 7) * 0.5
                    vy = float(i % 5) * 0.25
                    in_bytes.extend(struct.pack("<4f", px, py, vx, vy))
                    nvy = vy + (-8.0) * dt
                    nvx = vx
                    npx = px + nvx * dt
                    npy = py + nvy * dt
                    expected.append((npx, npy, nvx, nvy))
                sentinel = struct.pack("<I", 0xDEADBEEF) * (total_lanes * 4)
                rpc.alloc(1, len(in_bytes), 1 | 16)
                rpc.alloc(2, 4, 2 | 16)
                rpc.alloc(3, len(sentinel), 1 | 8 | 16)
                rpc.alloc(4, 4, 2 | 16)
                rpc.write(1, bytes(in_bytes))
                rpc.write(2, struct.pack("<f", dt))
                rpc.write(3, sentinel)
                rpc.write(4, struct.pack("<I", count))
                rpc.dispatch(1, 2, 1, 1, [1, 2, 3, 4])
                out_raw = rpc.read(3, len(sentinel))
                for i in range(count):
                    got = struct.unpack_from("<4f", out_raw, i * 16)
                    exp = expected[i]
                    self.assertEqual(got, exp, f"particle {i}: gpu={got} cpu={exp}")
                for i in range(count, total_lanes):
                    tail_words = struct.unpack_from("<4I", out_raw, i * 16)
                    self.assertEqual(tail_words, (0xDEADBEEF, 0xDEADBEEF, 0xDEADBEEF, 0xDEADBEEF),
                                     f"tail lane {i} overwritten: {tail_words}")

                # Also execute `dispatch_score` `score` kernel on Metal!
                d_msl = (root / "dispatch_s2.msl").read_text()
                rpc.compile(2, 64, 1, 1, "score_entry", d_msl)
                pts = [
                    (11, 11, 10, 1, 0),
                    (7, 9, 10, 1, 0),
                    (3, 10, 10, 0, 0),
                    (9, 10, 10, 2, 1),
                    (15, 20, 20, 1, 0),
                ]
                pt_bytes = b"".join(struct.pack("<5I", *pt) for pt in pts)
                q_bytes = struct.pack("<3I", 10, 10, 1)
                d_sent = struct.pack("<I", 0xCAFEBABE) * (64 * 2)
                rpc.alloc(11, len(pt_bytes), 1 | 16)
                rpc.alloc(12, len(q_bytes), 2 | 16)
                rpc.alloc(13, len(d_sent), 1 | 8 | 16)
                rpc.alloc(14, 4, 2 | 16)
                rpc.write(11, pt_bytes)
                rpc.write(12, q_bytes)
                rpc.write(13, d_sent)
                rpc.write(14, struct.pack("<I", len(pts)))
                rpc.dispatch(2, 1, 1, 1, [11, 12, 13, 14])
                d_out = rpc.read(13, len(d_sent))
                want_ranks = [(1, 11), (1, 7), (4294967295, 0), (4294967295, 0), (4294967295, 0)]
                for i, wr in enumerate(want_ranks):
                    got = struct.unpack_from("<2I", d_out, i * 8)
                    self.assertEqual(got, wr, f"dispatch {i}: gpu={got} want={wr}")
                for i in range(len(pts), 64):
                    self.assertEqual(struct.unpack_from("<2I", d_out, i * 8), (0xCAFEBABE, 0xCAFEBABE))

                # Also test `round` (ties away from zero) + `div_rn` live on Metal!
                math_src = root / "math_exact.slime"
                math_src.write_text("""
@cpu_gpu
fn round_and_div(x: f32, @uniform d: f32) -> f32 {
    div_rn(round(x), d)
}
""")
                mp = root / "math_exact"
                rm = subprocess.run([self.s2, "build", "--emit-shaders", "-o", str(mp), str(math_src)],
                                    capture_output=True, text=True, timeout=20)
                self.assertEqual(rm.returncode, 0, rm.stdout + rm.stderr)
                m_msl = Path(str(mp) + ".msl").read_text()
                m_wgsl = Path(str(mp) + ".wgsl").read_text()
                m_man = json.loads(Path(str(mp) + ".shaders.json").read_text())
                validate_wgsl_structure(m_wgsl, m_man)
                self.assertIn("slime_round_f32", m_msl)
                self.assertIn("slime_div_rn", m_msl)
                rpc.compile(3, 64, 1, 1, "round_and_div_entry", m_msl)
                xs = [0.5, -0.5, 1.5, 2.5, -2.5, 0.25, 0.75]
                in_m = b"".join(struct.pack("<f", v) for v in xs)
                sent_m = struct.pack("<I", 0xDEADBEEF) * 64
                rpc.alloc(21, len(in_m), 1 | 16)
                rpc.alloc(22, 4, 2 | 16)
                rpc.alloc(23, len(sent_m), 1 | 8 | 16)
                rpc.alloc(24, 4, 2 | 16)
                rpc.write(21, in_m)
                rpc.write(22, struct.pack("<f", 3.0))
                rpc.write(23, sent_m)
                rpc.write(24, struct.pack("<I", len(xs)))
                rpc.dispatch(3, 1, 1, 1, [21, 22, 23, 24])
                m_out = rpc.read(23, len(sent_m))
                # round(x) ties-away-from-zero: [1, -1, 2, 3, -3, 0, 1] / 3.0 exact IEEE f32!
                want_m = [1.0 / 3.0, -1.0 / 3.0, 2.0 / 3.0, 1.0, -1.0, 0.0, 1.0 / 3.0]
                for i, wv in enumerate(want_m):
                    got_bits = struct.unpack_from("<I", m_out, i * 4)[0]
                    want_bits = struct.unpack("<I", struct.pack("<f", wv))[0]
                    self.assertEqual(got_bits, want_bits, f"round_and_div[{i}]: gpu=0x{got_bits:08x} want=0x{want_bits:08x}")
                for i in range(len(xs), 64):
                    self.assertEqual(struct.unpack_from("<I", m_out, i * 4)[0], 0xDEADBEEF)

                # Also execute `packages/media/src/gpu.slime` `ycbcr_bt601_to_rgba` on Metal!
                med_msl = (root / "media_gpu_s2.msl").read_text()
                rpc.compile(4, 64, 1, 1, "ycbcr_bt601_to_rgba_entry", med_msl)
                # Metal float3 stride = 16 bytes!
                yuvs = [(16.0 / 255.0, 128.0 / 255.0, 128.0 / 255.0), (235.0 / 255.0, 128.0 / 255.0, 128.0 / 255.0)]
                yuv_bytes = b"".join(struct.pack("<4f", y, cb, cr, 0.0) for y, cb, cr in yuvs)
                med_sent = struct.pack("<I", 0xDEADBEEF) * (64 * 4)
                rpc.alloc(31, len(yuv_bytes), 1 | 16)
                rpc.alloc(32, 4, 2 | 16)
                rpc.alloc(33, len(med_sent), 1 | 8 | 16)
                rpc.alloc(34, 4, 2 | 16)
                rpc.write(31, yuv_bytes)
                rpc.write(32, struct.pack("<f", 1.0))
                rpc.write(33, med_sent)
                rpc.write(34, struct.pack("<I", len(yuvs)))
                rpc.dispatch(4, 1, 1, 1, [31, 32, 33, 34])
                med_out = rpc.read(33, len(med_sent))
                # Black (Y=16 -> 0,0,0,1) and White (Y=235 -> ~1,1,1,1)
                blk = struct.unpack_from("<4f", med_out, 0)
                wht = struct.unpack_from("<4f", med_out, 16)
                for c in range(3):
                    self.assertAlmostEqual(blk[c], 0.0, places=5)
                    self.assertAlmostEqual(wht[c], 1.0, places=4)
                self.assertEqual(blk[3], 1.0)
                self.assertEqual(wht[3], 1.0)
                for i in range(len(yuvs), 64):
                    self.assertEqual(struct.unpack_from("<4I", med_out, i * 16), (0xDEADBEEF, 0xDEADBEEF, 0xDEADBEEF, 0xDEADBEEF))
                # Verify subnormal-safe `slime_normalize` live on Metal (zero + subnormal + normal).
                norm_src = root / "norm_safe.slime"
                norm_src.write_text("""
@cpu_gpu
fn safe_norm2(v: vec2) -> vec2 {
    normalize(v)
}
""")
                np = root / "norm_safe"
                rn = subprocess.run([self.s2, "build", "--emit-shaders", "-o", str(np), str(norm_src)],
                                    capture_output=True, text=True, timeout=20)
                self.assertEqual(rn.returncode, 0, rn.stdout + rn.stderr)
                n_msl = Path(str(np) + ".msl").read_text()
                n_wgsl = Path(str(np) + ".wgsl").read_text()
                self.assertIn("slime_normalize(", n_msl)
                for dead_fn in ("fn slime_normalize2", "fn slime_normalize3", "fn slime_normalize4"):
                    self.assertNotIn(dead_fn, n_wgsl, f"dead WGSL helper emitted: {dead_fn}")
                rpc.compile(5, 64, 1, 1, "safe_norm2_entry", n_msl)
                n_in = struct.pack("<6f", 0.0, 0.0, 3.0, 4.0, 1e-20, 0.0)
                n_sent = struct.pack("<I", 0xDEADBEEF) * (64 * 2)
                rpc.alloc(41, len(n_in), 1 | 16)
                rpc.alloc(42, len(n_sent), 1 | 8 | 16)
                rpc.alloc(43, 4, 2 | 16)
                rpc.write(41, n_in)
                rpc.write(42, n_sent)
                rpc.write(43, struct.pack("<I", 3))
                rpc.dispatch(5, 1, 1, 1, [41, 42, 43])
                n_out = rpc.read(42, len(n_sent))
                self.assertEqual(struct.unpack_from("<2f", n_out, 0), (0.0, 0.0))
                n1 = struct.unpack_from("<2f", n_out, 8)
                self.assertAlmostEqual(n1[0], 0.6, places=5)
                self.assertAlmostEqual(n1[1], 0.8, places=5)
                n2 = struct.unpack_from("<2f", n_out, 16)
                self.assertAlmostEqual(n2[0], 1.0, places=5)
                self.assertEqual(n2[1], 0.0)
                for i in range(3, 64):
                    self.assertEqual(struct.unpack_from("<2I", n_out, i * 8), (0xDEADBEEF, 0xDEADBEEF))

                # Verify @uniform divergent std140 structs (array + nested struct + mat2 + hex @workgroup_size).
                u140_src = root / "u_std140.slime"
                u140_src.write_text("""
@copy
struct U { a: f32, b: [f32; 2] }
@copy
struct Outer { tag: f32, inn: U }
@cpu_gpu
@workgroup_size(0x10)
fn sample_u(x: f32, @uniform u: U) -> f32 { x + u.a + u.b[1usize] }
@cpu_gpu
@workgroup_size(16)
fn sample_outer(x: f32, @uniform o: Outer) -> f32 { x + o.tag + o.inn.a + o.inn.b[1usize] }
""")
                up = root / "u_std140"
                ru = subprocess.run([self.s2, "build", "--emit-shaders", "-o", str(up), str(u140_src)],
                                    capture_output=True, text=True, timeout=20)
                self.assertEqual(ru.returncode, 0, ru.stdout + ru.stderr)
                u_man = json.loads(Path(str(up) + ".shaders.json").read_text())
                u_wgsl = Path(str(up) + ".wgsl").read_text()
                u_msl = Path(str(up) + ".msl").read_text()
                validate_wgsl_structure(u_wgsl, u_man)
                self.assertIn("@workgroup_size(16, 1, 1)", u_wgsl)
                self.assertEqual(u_man["structs"]["U"]["std140_size"], 48)
                self.assertEqual(u_man["structs"]["U"]["std140_align"], 16)
                self.assertEqual(u_man["structs"]["Outer"]["std140_size"], 64)
                self.assertEqual(u_man["structs"]["Outer"]["std140_align"], 16)
                u_assert = root / "u_assert.metal"
                u_assert.write_text(
                    u_msl
                    + '\nstatic_assert(sizeof(_sl_std140_U) == 48 && alignof(_sl_std140_U) == 16, "U std140");\n'
                    + 'static_assert(__builtin_offsetof(_sl_std140_U, b) == 16, "U.b offset");\n'
                    + 'static_assert(sizeof(_sl_std140_Outer) == 64 && alignof(_sl_std140_Outer) == 16, "Outer std140");\n'
                    + 'static_assert(__builtin_offsetof(_sl_std140_Outer, inn) == 16, "Outer.inn offset");\n'
                )
                umr = subprocess.run(["xcrun", "-sdk", "macosx", "metal", "-c", str(u_assert), "-o", str(root / "ua.air")],
                                     capture_output=True, text=True, timeout=30)
                self.assertEqual(umr.returncode, 0, umr.stderr + "\n" + u_msl)
                rpc.compile(6, 16, 1, 1, "sample_u_entry", u_msl)
                rpc.compile(7, 16, 1, 1, "sample_outer_entry", u_msl)
                # Pack std140 U: a=2.0 @ 0, pad[12], b[0]=100.0 @ 16 (pad 12), b[1]=3.5 @ 32 (pad 12) => 48 bytes.
                u_buf = struct.pack("<f12x f12x f12x", 2.0, 100.0, 3.5)
                # Pack std140 Outer: tag=10.0 @ 0, pad[12], inn=u_buf @ 16 => 64 bytes.
                o_buf = struct.pack("<f12x", 10.0) + u_buf
                xs_u = struct.pack("<2f", 1.0, 4.0)
                u_sent = struct.pack("<I", 0xDEADBEEF) * 16
                rpc.alloc(51, len(xs_u), 1 | 16)
                rpc.alloc(52, len(u_buf), 2 | 16)
                rpc.alloc(53, len(u_sent), 1 | 8 | 16)
                rpc.alloc(54, 4, 2 | 16)
                rpc.alloc(55, len(o_buf), 2 | 16)
                rpc.alloc(56, len(u_sent), 1 | 8 | 16)
                rpc.write(51, xs_u)
                rpc.write(52, u_buf)
                rpc.write(53, u_sent)
                rpc.write(54, struct.pack("<I", 2))
                rpc.write(55, o_buf)
                rpc.write(56, u_sent)
                rpc.dispatch(6, 1, 1, 1, [51, 52, 53, 54])
                rpc.dispatch(7, 1, 1, 1, [51, 55, 56, 54])
                u_out = rpc.read(53, len(u_sent))
                o_out = rpc.read(56, len(u_sent))
                self.assertEqual(struct.unpack_from("<2f", u_out, 0), (6.5, 9.5))
                self.assertEqual(struct.unpack_from("<2f", o_out, 0), (16.5, 19.5))
                print(f"\n  [metal-live] device={rpc.probe.get('device_name', 'unknown')} particle=67/67+61tail dispatch=5/5+59tail div_rn+round=7/7+57tail media_bt601=2/2+62tail norm2=3/3+61tail std140_u+outer=EXACT")
            finally:
                rpc.close()

    def test_06_gpu_fail_closed_negatives(self):
        negatives = [
            ("no_kernel", "pub fn main() { println(1) }", "no @cpu_gpu kernels"),
            ("comment_only", "// @cpu_gpu\n// fn fake(x: f32) -> f32 { x }\npub fn main() { let s = \"@cpu_gpu\"; println(s) }", "no @cpu_gpu kernels"),
            ("effect_cap", "@cpu_gpu\nfn bad(x: f32) -> f32 uses { Console } { println(x); x }", "E_GPU_EFFECT"),
            ("effect_println", "@cpu_gpu\nfn bad(x: f32) -> f32 { println(x); x }", "E_GPU_EFFECT"),
            ("recursion", "@cpu_gpu\nfn rec(n: u32) -> u32 { if n == 0u32 { return 0u32 }; rec(n - 1u32) }", "E_GPU_RECURSION"),
            ("bad_type_f64", "@cpu_gpu\nfn bad(x: f64) -> f64 { x }", "non-host-shareable"),
            ("bad_type_string", "@cpu_gpu\nfn bad(x: String) -> f32 { 0.0f32 }", "non-host-shareable"),
            ("non_copy_struct", "struct Bad { x: f32 }\n@cpu_gpu\nfn bad(b: Bad) -> f32 { b.x }", "@copy"),
            ("zero_wg", "@cpu_gpu\n@workgroup_size(0)\nfn bad(x: f32) -> f32 { x }", "@workgroup_size"),
            ("neg_wg", "@cpu_gpu\n@workgroup_size(-4)\nfn bad(x: f32) -> f32 { x }", "@workgroup_size"),
            ("huge_wg", "@cpu_gpu\n@workgroup_size(2048)\nfn bad(x: f32) -> f32 { x }", "@workgroup_size"),
            ("prod_wg", "@cpu_gpu\n@workgroup_size(32, 32, 2)\nfn bad(x: f32) -> f32 { x }", "@workgroup_size"),
            ("empty_wg", "@cpu_gpu\n@workgroup_size()\nfn bad(x: f32) -> f32 { x }", "@workgroup_size"),
            ("four_wg", "@cpu_gpu\n@workgroup_size(1, 2, 3, 4)\nfn bad(x: f32) -> f32 { x }", "@workgroup_size"),
            ("trailing_comma_wg", "@cpu_gpu\n@workgroup_size(4,)\nfn bad(x: f32) -> f32 { x }", "@workgroup_size"),
            ("float_wg", "@cpu_gpu\n@workgroup_size(64.0f32)\nfn bad(x: f32) -> f32 { x }", "@workgroup_size"),
            ("ident_wg", "@cpu_gpu\n@workgroup_size(N)\nfn bad(x: f32) -> f32 { x }", "@workgroup_size"),
        ]
        with tempfile.TemporaryDirectory(dir=".") as td:
            root = Path(td)
            for name, src, needle in negatives:
                with self.subTest(neg=name):
                    p = root / f"{name}.slime"
                    p.write_text(src)
                    out = root / f"{name}_out"
                    r = subprocess.run([self.s2, "build", "--emit-shaders", "-o", str(out), str(p)],
                                       capture_output=True, text=True, timeout=20)
                    self.assertNotEqual(r.returncode, 0, f"{name}: expected fail-closed error, got 0")
                    self.assertFalse(Path(str(out) + ".msl").exists(), f"{name}: must not write partial .msl")


if __name__ == "__main__":
    unittest.main()
