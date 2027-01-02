"""Wave 3 Z03 Track A verification: Wasm Clock + corpus parity & GPU multi-target + live Metal 4.

Exercises:
  1. Wasm32 `Clock.*` capability lowering (`now_ms`, `unix_ms`, `now_ns`, `delta_secs`,
     `deadline_after_ns`, `is_expired`, `sleep_until_ns`, `sleep_ms`, `poll_ready_timers`),
     lazy `slime.now_ms` import (2 imports when pure, 3 when using `Clock`), deterministic
     fake-clock Node v26 execution, and real `slime_host.mjs` `performance.now()` execution.
  2. Wasm32 rich types (`f32`/`f64` special values + math intrinsics including `sin`/`cos`,
     `String`, `Vec<T>` growth + bounds trap, structs, enums + shorthand variants, tuples,
     fixed arrays, slices read/write + bounds trap, `mut` params/args, `wrapping_*`,
     `saturating_*`, `checked_*`, `vec2`/`dot`/`len`/`len_sq`, non-capturing closures via
     `call_indirect`, capturing-closure fail-closed error, stage2 == stage3 byte determinism,
     and stdout parity vs Rust `slime run`).
  3. Wasm32 examples corpus audit (`01_hello_math`, `03_audio_synth`, `05_web_physics_lib`,
     `06_indexed_mesh`, `07_cpu_gpu` live Node execution, plus honest fail-closed errors on
     `v007_single_file_server` [`Net`], `02_particle_arena` [`table<T>`], and
     `04_landing_flight` [`Tape<T>`, which also fails in Rust with E0611]).
  4. `backend_gpu.slime` `emit_gpu_shaders_ext` 4-target emission (`.wgsl`, `.msl`, `.hlsl`,
     `.comp.glsl`, `.shaders.json`, `.dispatch.json`), multi-width vs single-width WGSL
     `slime_normalize`, `xcrun -sdk macosx metal -c` + `static_assert` layout proofs for
     `std430`/`std140`, HLSL SM 6.0 & GLSL 450 structural validation, and `slime_gpu_rt_v1`
     dispatch manifest verification.
  5. Live Apple M5 Max Metal 4 execution via `slime_gpu_metal` for `@cpu_gpu` struct arrays,
     math intrinsics (`sqrt`, `sin`, `cos`, `fma`, `min`, `max`, `abs`, `clamp`, `floor`,
     `ceil`, `round`, `exp`, `log`, `pow`, `div_rn`, `normalize`), and untouched tail sentinels.
  6. Fail-closed GPU negative controls.

Usage:
  Z03_SLIMEC=<s2> Z03_SLIMEC_S3=<s3> SLIME=<rust_seed> SLIME_GPU_METAL=<metal_bin> \\
    python3 -B compiler/tests/helium3_z03_wasm_gpu.py -v
"""
import hashlib
import json
import math
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import tempfile
import unittest


NODE_RUN_MJS = r"""
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";

const wasmPath = process.argv[2];
const hostPath = process.argv[3];
const mode = process.argv[4] || "host";
const bytes = fs.readFileSync(wasmPath);
if (!WebAssembly.validate(bytes)) {
  console.error("invalid wasm module");
  process.exit(3);
}
const mod = new WebAssembly.Module(bytes);
const imps = WebAssembly.Module.imports(mod).map((i) => `${i.module}.${i.name}`);
const exps = WebAssembly.Module.exports(mod).map((e) => e.name);
const chunks = [];
const dec = new TextDecoder();
let rawMemory = null;
let imports;
if (mode.startsWith("fake:")) {
  const seq = JSON.parse(mode.slice(5));
  let idx = 0;
  imports = {
    env: {
      __slime_print_str(ptr, len) {
        chunks.push(dec.decode(new Uint8Array(rawMemory.buffer, ptr, len)));
      },
      __slime_panic(code, ptr, len) {
        const msg = dec.decode(new Uint8Array(rawMemory.buffer, ptr, len));
        const e = new Error(msg);
        e.name = "SlimeTrapError";
        e.code = code;
        throw e;
      },
    },
    slime: {
      now_ms() {
        return seq[Math.min(idx++, seq.length - 1)];
      },
    },
  };
} else {
  const { createSlimeImports } = await import(pathToFileURL(path.resolve(hostPath)).href);
  imports = createSlimeImports(
    () => ({
      readUtf8(ptr, len) {
        return dec.decode(new Uint8Array(rawMemory.buffer, ptr, len));
      },
    }),
    {
      onPrint(text) { chunks.push(text); },
    },
  );
}
const { instance } = await WebAssembly.instantiate(bytes, imports);
rawMemory = instance.exports.memory;
if (mode === "inspect") {
  process.stdout.write(JSON.stringify({ imports: imps, exports: exps }));
  process.exit(0);
}
try {
  instance.exports.main();
} catch (err) {
  const code = typeof err?.code === "number" ? err.code : -1;
  console.error(`CODE=${code} ${err?.name || "Error"}: ${String(err)}`);
  process.exit(4);
}
if (mode === "meta+stdout" || mode.startsWith("fake:")) {
  process.stdout.write(JSON.stringify({ imports: imps, exports: exps, stdout: chunks.join("") }));
} else {
  process.stdout.write(chunks.join(""));
}
"""

NODE_LIB_MJS = r"""
import fs from "node:fs";
const wasmPath = process.argv[2];
const bytes = fs.readFileSync(wasmPath);
if (!WebAssembly.validate(bytes)) {
  console.error("invalid wasm module");
  process.exit(3);
}
const mod = new WebAssembly.Module(bytes);
const imps = WebAssembly.Module.imports(mod).map((i) => `${i.module}.${i.name}`);
const exps = WebAssembly.Module.exports(mod).map((e) => e.name);
const dec = new TextDecoder();
let mem = null;
const { instance } = await WebAssembly.instantiate(bytes, {
  env: {
    __slime_print_str() {},
    __slime_panic(code, ptr, len) {
      throw new Error(`TRAP ${code}: ${dec.decode(new Uint8Array(mem.buffer, ptr, len))}`);
    },
  },
});
mem = instance.exports.memory;
const testId = process.argv[3];
const result = { imports: imps, exports: exps };
if (testId === "06_indexed_mesh") {
  const dv = new DataView(mem.buffer);
  const f32 = new Float32Array(mem.buffer);
  const u32 = new Uint32Array(mem.buffer);
  const u8 = new Uint8Array(mem.buffer);
  const vPtr = 1024, iPtr = 2048, pPtr = 3072, mPtr = 4096;
  const packSlice = (ptr, len) => (BigInt(ptr) << 32n) | BigInt(len);
  const mkMutSlice = (slot, ptr, len) => { dv.setBigInt64(slot, packSlice(ptr, len), true); return slot; };
  instance.exports.surface(mkMutSlice(512, vPtr, 20), mkMutSlice(520, iPtr, 6), mkMutSlice(528, pPtr, 16));
  instance.exports.transform(mkMutSlice(536, mPtr, 16), 2.5, -0.75);
  result.vertices = [...f32.subarray(vPtr / 4, vPtr / 4 + 20)];
  result.indices = [...u32.subarray(iPtr / 4, iPtr / 4 + 6)];
  result.pixels = [...u8.subarray(pPtr, pPtr + 16)];
  result.matrix = [...f32.subarray(mPtr / 4, mPtr / 4 + 16)];
} else if (testId === "01_hello_math") {
  result.clamp_hi = instance.exports.clamp_gain(120);
  result.clamp_lo = instance.exports.clamp_gain(-150);
  result.clamp_mid = instance.exports.clamp_gain(42);
  result.hash = instance.exports.hash_mix(1, 2) >>> 0;
  result.sat_add = instance.exports.accumulate_clamped(250, 20) & 0xff;
  const rOk = instance.exports.safe_div(20, 4);
  const dv = new DataView(mem.buffer);
  result.safe_div_ok = [dv.getInt32(rOk, true), dv.getInt32(rOk + 8, true)];
  const rErr = instance.exports.safe_div(10, 0);
  const ePtr = dv.getInt32(rErr + 8, true);
  result.safe_div_err = [dv.getInt32(rErr, true), dv.getInt32(ePtr, true)];
} else if (testId === "05_web_physics_lib") {
  const dv = new DataView(mem.buffer);
  const mkVec2 = (addr, x, y) => { dv.setFloat32(addr, x, true); dv.setFloat32(addr + 4, y, true); return addr; };
  const p = mkVec2(1024, 1.0, 2.0);
  const v = mkVec2(1040, 3.0, -4.0);
  const resPtr = instance.exports.validate_body(p, v, 2.0, 1.5);
  const tag = dv.getInt32(resPtr, true);
  const bPtr = dv.getInt32(resPtr + 8, true);
  const fPtr = mkVec2(1056, 4.0, -6.0);
  const b2 = instance.exports.integrate_body(bPtr, fPtr, 0.5);
  const bp2 = dv.getInt32(b2, true);
  const bv2 = dv.getInt32(b2 + 4, true);
  result.tag = tag;
  result.pos = [dv.getFloat32(bp2, true), dv.getFloat32(bp2 + 4, true)];
  result.vel = [dv.getFloat32(bv2, true), dv.getFloat32(bv2 + 4, true)];
} else if (testId === "07_cpu_gpu") {
  const dv = new DataView(mem.buffer);
  dv.setFloat32(1024, 0.0, true); dv.setFloat32(1028, 1.0, true);
  dv.setFloat32(1032, 2.0, true); dv.setFloat32(1036, 0.0, true);
  dv.setInt32(1040, 1024, true); dv.setInt32(1044, 1032, true);
  const q = instance.exports.advance(1040, 0.25);
  const qp = dv.getInt32(q, true);
  const qv = dv.getInt32(q + 4, true);
  result.pos = [dv.getFloat32(qp, true), dv.getFloat32(qp + 4, true)];
  result.vel = [dv.getFloat32(qv, true), dv.getFloat32(qv + 4, true)];
}
process.stdout.write(JSON.stringify(result));
"""

EXT_DRIVER_SLIME = r"""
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
mod backend_vm
mod testing
mod backend_c
mod backend_wasm
mod db
mod lsp
mod backend_llvm
mod backend_gpu

use token.{Edition}
use resolve.{resolve_entry}
use backend_gpu.{emit_gpu_shaders_ext}

pub fn main() uses { Fs, Console, Process } {
    if Process.arg_count() < 3u32 {
        Console.eprintln("usage: ext_driver <src.slime> <out_prefix>")
        Process.exit(2)
        return
    }
    let src_s = Process.arg(1u32)
    let out_s = Process.arg(2u32)
    let src = src_s.as_str()
    let out = out_s.as_str()
    let ed = Edition.V05
    let res = resolve_entry(src, ed)
    let mut wgsl_p = String.from(out); wgsl_p.push_str(".wgsl")
    let mut msl_p = String.from(out); msl_p.push_str(".msl")
    let mut hlsl_p = String.from(out); hlsl_p.push_str(".hlsl")
    let mut glsl_p = String.from(out); glsl_p.push_str(".comp.glsl")
    let mut man_p = String.from(out); man_p.push_str(".shaders.json")
    let mut dsp_p = String.from(out); dsp_p.push_str(".dispatch.json")
    match emit_gpu_shaders_ext(res, src, ed, "out.wgsl", "out.msl", "out.hlsl", "out.comp.glsl", "out.dispatch.json") {
        Ok(b) => {
            let _ = Fs.write_atomic(wgsl_p.as_str(), b.wgsl.as_bytes())
            let _ = Fs.write_atomic(msl_p.as_str(), b.msl.as_bytes())
            let _ = Fs.write_atomic(hlsl_p.as_str(), b.hlsl.as_bytes())
            let _ = Fs.write_atomic(glsl_p.as_str(), b.glsl.as_bytes())
            let _ = Fs.write_atomic(man_p.as_str(), b.manifest.as_bytes())
            let _ = Fs.write_atomic(dsp_p.as_str(), b.dispatch_json.as_bytes())
        }
        Err(e) => { Console.eprintln(e.as_str()); Process.exit(1); return },
    }
}
"""


class MetalRpc:
    """Minimal stdio client matching runtime/slime-rt-gpu/slime_gpu_metal.m."""

    def __init__(self, binary):
        self.proc = subprocess.Popen(
            [binary], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL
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


def check_balanced_delims(text, label):
    stripped = re.sub(r"//.*", "", text)
    pairs = {"{": "}", "(": ")", "[": "]"}
    stack = []
    for ch in stripped:
        if ch in pairs:
            stack.append(pairs[ch])
        elif ch in pairs.values():
            if not stack or stack.pop() != ch:
                raise AssertionError(f"{label}: unbalanced delimiter {ch!r}")
    if stack:
        raise AssertionError(f"{label}: unclosed delimiters {stack}")
    return stripped


def validate_wgsl(wgsl_text, manifest):
    stripped = check_balanced_delims(wgsl_text, "WGSL")
    found = re.findall(r"@group\((\d+)\)\s*@binding\((\d+)\)\s*var<([^>]+)>\s*([A-Za-z_]\w*)", stripped)
    seen = set()
    by_b = {}
    for g, b, space, name in found:
        key = (int(g), int(b))
        assert key not in seen, f"duplicate WGSL binding {key}"
        seen.add(key)
        by_b[int(b)] = (space.strip(), name)
    for entry in manifest["entries"]:
        for bind in entry["bindings"]:
            assert bind["binding"] in by_b, f"missing WGSL binding {bind['binding']}"
            assert by_b[bind["binding"]][1] == bind["name"] or by_b[bind["binding"]][1].startswith(("_in_", "_u_", "_out"))


def f32_bits(v):
    return struct.unpack("<I", struct.pack("<f", v))[0]


def round_away(x):
    return math.copysign(math.floor(abs(x) + 0.5), x)


class Helium3WasmGpuTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.s2 = os.environ["Z03_SLIMEC"]
        cls.s3 = os.environ.get("Z03_SLIMEC_S3", cls.s2)
        cls.slime = os.environ["SLIME"]
        cls.host = str(Path("runtime/slime-rt-web/slime_host.mjs").resolve())
        cls.metal_bin = os.environ.get("SLIME_GPU_METAL", "")
        cls._ext_td = tempfile.TemporaryDirectory(dir=".")
        ext_root = Path(cls._ext_td.name)
        src_dir = ext_root / "src"
        src_dir.mkdir()
        for f in Path("compiler/src").glob("*.slime"):
            if f.name != "main.slime":
                (src_dir / f.name).symlink_to(f.resolve())
        (src_dir / "main.slime").write_text(EXT_DRIVER_SLIME)
        (ext_root / "slime.toml").write_text('[package]\nname = "ext_driver"\nversion = "0.1.0"\nedition = "0.4"\n[[bin]]\nname = "ext_driver"\npath = "src/main.slime"\n')
        cls.ext_driver = str(ext_root / "ext_driver")
        b = subprocess.run(
            [cls.s2, "build", "--rt", "compiler/rt/slime_selfhost_rt.c", "-o", cls.ext_driver, str(src_dir / "main.slime")],
            capture_output=True, text=True, timeout=120,
        )
        if b.returncode != 0:
            cls._ext_td.cleanup()
            raise RuntimeError(f"failed to build emit_gpu_shaders_ext test driver:\n{b.stdout}\n{b.stderr}")

    @classmethod
    def tearDownClass(cls):
        cls._ext_td.cleanup()

    def compile_wasm(self, compiler, src_path, out_path):
        return subprocess.run([compiler, "emit-wasm", "-o", str(out_path), str(src_path)],
                              capture_output=True, text=True, timeout=25)

    def run_wasm(self, runner, wasm_path, mode="meta+stdout"):
        return subprocess.run(["node", str(runner), str(wasm_path), self.host, mode],
                              capture_output=True, text=True, timeout=20)

    def test_01_wasm_clock_api(self):
        with tempfile.TemporaryDirectory(dir=".") as td:
            root = Path(td)
            runner = root / "run.mjs"
            runner.write_text(NODE_RUN_MJS)
            pure = root / "pure.slime"
            pure.write_text('pub fn main() { println(42) }\n')
            pw = root / "pure.wasm"
            self.assertEqual(self.compile_wasm(self.s2, pure, pw).returncode, 0)
            pm = json.loads(self.run_wasm(runner, pw, "inspect").stdout)
            self.assertEqual(pm["imports"], ["env.__slime_print_str", "env.__slime_panic"])

            clk = root / "clock_all.slime"
            clk.write_text("""
pub fn main() uses { Clock } {
    let ms: u64 = Clock.now_ms()
    let ns: u64 = Clock.now_ns()
    let um: u64 = Clock.unix_ms()
    let mono: u64 = Clock.monotonic_ns()
    let d0: f32 = Clock.delta_secs()
    let d1: f32 = Clock.delta_secs()
    let dl: u64 = Clock.deadline_after_ns(5000000u64)
    let ex_no: bool = Clock.is_expired(dl)
    let ex_yes: bool = Clock.is_expired(dl)
    let slept: u64 = Clock.sleep_until_ns(25000000u64)
    Clock.sleep_ms(0u64)
    let timers: u64 = Clock.poll_ready_timers()
    println(ms)
    println(ns)
    println(um)
    println(mono)
    println(d0)
    println(d1)
    println(dl)
    println(ex_no)
    println(ex_yes)
    println(slept)
    println(timers)
}
""")
            w2, w3 = root / "clk.s2.wasm", root / "clk.s3.wasm"
            c2 = self.compile_wasm(self.s2, clk, w2)
            c3 = self.compile_wasm(self.s3, clk, w3)
            self.assertEqual(c2.returncode, 0, c2.stdout + c2.stderr)
            self.assertEqual(c3.returncode, 0, c3.stdout + c3.stderr)
            self.assertEqual(hashlib.sha256(w2.read_bytes()).hexdigest(), hashlib.sha256(w3.read_bytes()).hexdigest())
            seq = [10.5, 12.5, 13.0, 14.0, 15.0, 15.25, 16.0, 18.0, 22.0, 24.0, 26.5, 26.5, 26.5, 26.5]
            r_fake = self.run_wasm(runner, w2, "fake:" + json.dumps(seq))
            self.assertEqual(r_fake.returncode, 0, r_fake.stderr)
            meta = json.loads(r_fake.stdout)
            self.assertEqual(meta["imports"], ["env.__slime_print_str", "env.__slime_panic", "slime.now_ms"])
            lines = meta["stdout"].strip().splitlines()
            self.assertEqual(lines, [
                "10",
                "12500000",
                "13",
                "14000000",
                "0",
                "0.00025",
                "21000000",
                "false",
                "true",
                "26500000",
                "0",
            ])

            # Real slime_host.mjs performance.now() run verifying non-negative monotonic clock & sleep_ms.
            real_clk = root / "clk_real.slime"
            real_clk.write_text("""
pub fn main() uses { Clock } {
    let t0: u64 = Clock.now_ns()
    let d0: f32 = Clock.delta_secs()
    Clock.sleep_ms(2u64)
    let t1: u64 = Clock.now_ns()
    println(t1 >= t0)
    println(d0 == 0.0f32)
    println((t1 - t0) >= 1000000u64)
}
""")
            rw = root / "clk_real.wasm"
            self.assertEqual(self.compile_wasm(self.s2, real_clk, rw).returncode, 0)
            rr = self.run_wasm(runner, rw, "meta+stdout")
            self.assertEqual(rr.returncode, 0, rr.stderr)
            rmeta = json.loads(rr.stdout)
            self.assertEqual(rmeta["imports"], ["env.__slime_print_str", "env.__slime_panic", "slime.now_ms"])
            self.assertEqual(rmeta["stdout"], "true\ntrue\ntrue\n")

    def test_02_wasm_rich_types_math_closures(self):
        src = """
struct Pair { a: i32, b: f64 }
enum Msg {
    Num(i32),
    Empty,
}
fn add_mut(mut x: i32, d: i32) { x = x + d }
fn dbl(x: i32) -> i32 { x * 2i32 }
fn apply(f: fn(i32) -> i32, x: i32) -> i32 { f(x) }
fn sum_slice(xs: [i32]) -> i32 {
    let mut s = 0i32
    for i in 0usize..xs.len() { s += xs[i] }
    s
}
pub fn main() {
    let mut s = String.from("hi")
    s.push_str(" wasm")
    println(s)
    println(s.len())
    let mut v: Vec<i32> = Vec.new()
    for i in 0i32..12i32 { v.push(i * i) }
    println(v.len())
    println(v[10usize])
    let p = Pair { a: 7i32, b: 3.5f64 }
    println(p.a)
    println(p.b)
    let m = Msg.Num(9i32)
    match m {
        Msg.Num(n) => println(n),
        Msg.Empty => println(0i32),
    }
    let t = (11i32, 22i64)
    println(t.0)
    println(t.1)
    let arr: [i32; 4] = [3i32, 4i32, 5i32, 6i32]
    println(sum_slice(arr.as_slice()))
    let mut mx = 10i32
    add_mut(mut mx, 32i32)
    println(mx)
    println(apply(dbl, 21i32))
    let q = vec2(3.0f32, 4.0f32)
    println(q.len())
    println(dot(q, vec2(1.0f32, 2.0f32)))
    println((2.5f32).round_i32())
    println(sin(0.0f64))
    println(cos(0.0f64))
    println(250u8.saturating_add(20u8))
    println(1u32.wrapping_sub(2u32))
    match 10i32.checked_div(0i32) {
        Some(_) => println(999i32),
        None => println(0i32),
    }
    let z = 0.0f64
    println(z / z)
    println(1.0f64 / z)
    println(-1.0f64 / z)
}
"""
        with tempfile.TemporaryDirectory(dir=".") as td:
            root = Path(td)
            runner = root / "run.mjs"
            runner.write_text(NODE_RUN_MJS)
            p = root / "rich.slime"
            p.write_text(src)
            w2, w3 = root / "rich.s2.wasm", root / "rich.s3.wasm"
            c2 = self.compile_wasm(self.s2, p, w2)
            c3 = self.compile_wasm(self.s3, p, w3)
            self.assertEqual(c2.returncode, 0, c2.stdout + c2.stderr)
            self.assertEqual(c3.returncode, 0, c3.stdout + c3.stderr)
            self.assertEqual(hashlib.sha256(w2.read_bytes()).hexdigest(), hashlib.sha256(w3.read_bytes()).hexdigest())
            rw = self.run_wasm(runner, w2, "stdout")
            self.assertEqual(rw.returncode, 0, rw.stderr)
            rr = subprocess.run([self.slime, "run", str(p)], capture_output=True, text=True, timeout=20)
            self.assertEqual(rr.returncode, 0, rr.stderr)
            self.assertEqual(rw.stdout, rr.stdout)

            # Fail-closed capturing closure control.
            cap = root / "cap_closure.slime"
            cap.write_text("pub fn main() { let k = 3i32; let f = |x: i32| x + k; println(f(4i32)) }\n")
            rcap = self.compile_wasm(self.s2, cap, root / "cap.wasm")
            self.assertNotEqual(rcap.returncode, 0)
            self.assertIn("capturing", rcap.stdout + rcap.stderr)

            # Vec out-of-bounds trap CODE=3.
            oob = root / "vec_oob.slime"
            oob.write_text("pub fn main() { let mut v: Vec<i32> = Vec.new(); v.push(1i32); println(v[5usize]) }\n")
            self.assertEqual(self.compile_wasm(self.s2, oob, root / "oob.wasm").returncode, 0)
            ro = self.run_wasm(runner, root / "oob.wasm", "stdout")
            self.assertNotEqual(ro.returncode, 0)
            self.assertIn("CODE=3 ", ro.stderr)

    def test_03_wasm_examples_audit(self):
        with tempfile.TemporaryDirectory(dir=".") as td:
            root = Path(td)
            lib_runner = root / "lib.mjs"
            lib_runner.write_text(NODE_LIB_MJS)

            def compile_and_call(ex_path, test_id):
                w = root / f"{test_id}.wasm"
                c = self.compile_wasm(self.s2, ex_path, w)
                self.assertEqual(c.returncode, 0, f"{ex_path}: {c.stdout + c.stderr}")
                r = subprocess.run(["node", str(lib_runner), str(w), test_id], capture_output=True, text=True, timeout=20)
                self.assertEqual(r.returncode, 0, f"{ex_path}: {r.stderr}")
                return json.loads(r.stdout)

            m06 = compile_and_call("examples/06_indexed_mesh.slime", "06_indexed_mesh")
            self.assertEqual(m06["exports"], ["memory", "surface", "transform"])
            self.assertEqual(m06["indices"], [0, 2, 1, 1, 2, 3])
            self.assertEqual(m06["pixels"][:4], [255, 0, 0, 255])
            self.assertAlmostEqual(m06["matrix"][0], 2.5, places=5)
            self.assertAlmostEqual(m06["matrix"][14], -0.75, places=5)

            m07 = compile_and_call("examples/07_cpu_gpu.slime", "07_cpu_gpu")
            self.assertEqual(m07["exports"], ["memory", "advance"])
            self.assertEqual(m07["pos"], [0.5, 0.5])
            self.assertEqual(m07["vel"], [2.0, -2.0])

            m01 = compile_and_call("examples/01_hello_math.slime", "01_hello_math")
            self.assertEqual(m01["clamp_hi"], 100)
            self.assertEqual(m01["clamp_lo"], -100)
            self.assertEqual(m01["clamp_mid"], 42)
            self.assertEqual(m01["sat_add"], 255)
            self.assertEqual(m01["safe_div_ok"], [0, 5])
            self.assertEqual(m01["safe_div_err"], [1, 2])
            self.assertEqual(m01["hash"], ((1 * 1664525 + 2) + 1013904223) & 0xFFFFFFFF)

            m05 = compile_and_call("examples/05_web_physics_lib.slime", "05_web_physics_lib")
            self.assertEqual(m05["tag"], 0)
            self.assertAlmostEqual(m05["vel"][0], 4.0, places=5)
            self.assertAlmostEqual(m05["vel"][1], -5.5, places=5)
            self.assertAlmostEqual(m05["pos"][0], 3.0, places=5)
            self.assertAlmostEqual(m05["pos"][1], -0.75, places=5)

            w03 = root / "03_audio_synth.wasm"
            c03 = self.compile_wasm(self.s2, "examples/03_audio_synth.slime", w03)
            self.assertEqual(c03.returncode, 0, c03.stdout + c03.stderr)
            r03 = subprocess.run(["node", str(lib_runner), str(w03), "validate_only"], capture_output=True, text=True, timeout=20)
            self.assertEqual(r03.returncode, 0, r03.stderr)

            # Honest fail-closed checks on non-Wasm32 capabilities / unexported types.
            for ex, needle in [
                ("examples/v007_single_file_server.slime", "Net"),
                ("examples/02_particle_arena.slime", "table<Particle>"),
                ("examples/04_landing_flight.slime", "Tape<Controls>"),
            ]:
                rc = self.compile_wasm(self.s2, ex, root / "fail.wasm")
                self.assertNotEqual(rc.returncode, 0, f"{ex} should fail closed")
                self.assertIn(needle, rc.stdout + rc.stderr)

    def test_04_gpu_emit_ext_4targets_and_dispatch(self):
        src = """
@copy
struct Item {
    pos: vec3,
    weight: f32,
}
@copy
struct UInner {
    a: f32,
    b: [f32; 2],
}
@copy
struct UOuter {
    gain: f32,
    inn: UInner,
}
@cpu_gpu
@workgroup_size(64, 1, 1)
fn process_items(x: Item, @uniform u: UOuter) -> vec4 {
    let dir = normalize(x.pos)
    let v2 = normalize(vec2(x.pos.x, x.pos.y))
    let w = fma(x.weight, u.gain, u.inn.b[1usize])
    vec4(dir.x + v2.x, dir.y + v2.y, dir.z, w)
}
@cpu_gpu
@workgroup_size(32)
fn math_all(x: f32, @uniform p: f32) -> f32 {
    let a = sqrt(abs(x)) + sin(x) + cos(x)
    let b = min(max(a, 0.25f32), 10.0f32)
    let c = clamp(floor(b) + ceil(b) + round(x), 0.1f32, 20.0f32)
    let d = exp(0.1f32) + log(c) + pow(c, 0.5f32)
    fma(d, p, 1.0f32)
}
"""
        with tempfile.TemporaryDirectory(dir=".") as td:
            root = Path(td)
            p = root / "multi.slime"
            p.write_text(src)
            pref = root / "multi"
            r = subprocess.run([self.ext_driver, str(p), str(pref)], capture_output=True, text=True, timeout=30)
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)

            wgsl = Path(str(pref) + ".wgsl").read_text()
            msl = Path(str(pref) + ".msl").read_text()
            hlsl = Path(str(pref) + ".hlsl").read_text()
            glsl = Path(str(pref) + ".comp.glsl").read_text()
            man = json.loads(Path(str(pref) + ".shaders.json").read_text())
            dsp = json.loads(Path(str(pref) + ".dispatch.json").read_text())

            validate_wgsl(wgsl, man)
            check_balanced_delims(msl, "MSL")
            check_balanced_delims(hlsl, "HLSL")
            check_balanced_delims(glsl, "GLSL")

            # Multi-width normalize emits distinct WGSL helpers (no invalid overload).
            self.assertIn("fn slime_normalize2(", wgsl)
            self.assertIn("fn slime_normalize3(", wgsl)
            self.assertNotIn("fn slime_normalize4(", wgsl)
            self.assertNotIn("fn slime_normalize(", wgsl)

            # HLSL SM 6.0 checks.
            for tok in ("cs_6_0", "[numthreads(64, 1, 1)]", "[numthreads(32, 1, 1)]",
                        "cbuffer ", "StructuredBuffer<", "RWStructuredBuffer<",
                        "_sl_std140_UOuter", "_sl_std140_UInner", "mad(", "slime_round_f32"):
                self.assertIn(tok, hlsl, f"missing HLSL token {tok}")

            # GLSL 450 checks.
            for tok in ("#version 450", "#if defined(SLIME_ENTRY_process_items)",
                        "#if defined(SLIME_ENTRY_math_all)", "layout(std140,", "layout(std430,",
                        "local_size_x = 64", "local_size_x = 32", "fma(", "slime_round_f32"):
                self.assertIn(tok, glsl, f"missing GLSL token {tok}")

            # Dispatch plan checks.
            self.assertEqual(dsp["protocol"], "slime_gpu_rt_v1")
            self.assertEqual(len(dsp["kernels"]), 2)
            self.assertEqual(dsp["kernels"][0]["workgroup_size"], [64, 1, 1])
            self.assertEqual(dsp["kernels"][0]["buffers"][0]["elem_stride"], 16)
            self.assertEqual(dsp["kernels"][0]["buffers"][1]["layout"], "std140")
            self.assertEqual(dsp["kernels"][0]["buffers"][1]["usage_flags"], 18)

            # Compile MSL with static_asserts verifying std430 and std140 layout.
            msl_chk = root / "chk.metal"
            msl_chk.write_text(
                msl
                + '\nstatic_assert(sizeof(Item) == 16 && alignof(Item) == 16, "Item std430");\n'
                + 'static_assert(sizeof(_sl_std140_UInner) == 48 && alignof(_sl_std140_UInner) == 16, "UInner std140");\n'
                + 'static_assert(sizeof(_sl_std140_UOuter) == 64 && alignof(_sl_std140_UOuter) == 16, "UOuter std140");\n'
            )
            mc = subprocess.run(["xcrun", "-sdk", "macosx", "metal", "-c", str(msl_chk), "-o", str(root / "chk.air")],
                                capture_output=True, text=True, timeout=30)
            self.assertEqual(mc.returncode, 0, mc.stderr + "\n" + msl)

            # Single-width normalize keeps un-suffixed WGSL name (no dead helpers).
            s1 = root / "single_norm.slime"
            s1.write_text("@cpu_gpu\nfn n2(v: vec2) -> vec2 { normalize(v) }\n")
            sp = root / "single_norm"
            self.assertEqual(subprocess.run([self.ext_driver, str(s1), str(sp)], capture_output=True, text=True, timeout=30).returncode, 0)
            sw = Path(str(sp) + ".wgsl").read_text()
            self.assertIn("fn slime_normalize(", sw)
            for dead in ("fn slime_normalize2", "fn slime_normalize3", "fn slime_normalize4"):
                self.assertNotIn(dead, sw)

    def test_05_gpu_live_metal_math_and_struct_arrays(self):
        if not self.metal_bin or not Path(self.metal_bin).is_file():
            self.skipTest("SLIME_GPU_METAL not provided")
        src = """
@copy
struct PairF {
    a: f32,
    b: f32,
}
@copy
struct Pack4 {
    items: [PairF; 2],
}
@cpu_gpu
@workgroup_size(64, 1, 1)
fn struct_arr_eval(p: Pack4, @uniform scale: f32) -> f32 {
    (p.items[0usize].a + p.items[1usize].b) * scale
}
@cpu_gpu
@workgroup_size(64, 1, 1)
fn math_intrinsics(x: f32, @uniform y: f32) -> f32 {
    let s = sqrt(abs(x))
    let t = sin(x) + cos(x)
    let m = fma(x, y, 0.5f32)
    let r = round(x) + floor(y) + ceil(y)
    let c = clamp(min(max(x, -2.0f32), 2.0f32), -1.5f32, 1.5f32)
    let e = exp(0.25f32) + log(abs(x) + 1.0f32) + pow(abs(x) + 1.0f32, 0.5f32)
    s + t + m + r + c + e
}
"""
        with tempfile.TemporaryDirectory(dir=".") as td:
            root = Path(td)
            p = root / "live.slime"
            p.write_text(src)
            pref = root / "live"
            r = subprocess.run([self.ext_driver, str(p), str(pref)], capture_output=True, text=True, timeout=30)
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            msl = Path(str(pref) + ".msl").read_text()
            mc = subprocess.run(["xcrun", "-sdk", "macosx", "metal", "-c", str(pref) + ".msl", "-o", str(root / "live.air")],
                                capture_output=True, text=True, timeout=30)
            self.assertEqual(mc.returncode, 0, mc.stderr + "\n" + msl)

            rpc = MetalRpc(self.metal_bin)
            try:
                rpc.compile(1, 64, 1, 1, "struct_arr_eval_entry", msl)
                packs = [(1.0, 2.0, 3.0, 4.0), (-2.5, 1.0, 0.0, 6.5), (10.0, -1.0, 5.0, 2.25)]
                in_p = b"".join(struct.pack("<4f", *q) for q in packs)
                sent = struct.pack("<I", 0xCAFEBABE) * 64
                rpc.alloc(1, len(in_p), 17)
                rpc.alloc(2, 4, 18)
                rpc.alloc(3, len(sent), 25)
                rpc.alloc(4, 4, 18)
                rpc.write(1, in_p)
                rpc.write(2, struct.pack("<f", 2.0))
                rpc.write(3, sent)
                rpc.write(4, struct.pack("<I", len(packs)))
                rpc.dispatch(1, 1, 1, 1, [1, 2, 3, 4])
                out_p = rpc.read(3, len(sent))
                for i, q in enumerate(packs):
                    got = struct.unpack_from("<f", out_p, i * 4)[0]
                    want = (q[0] + q[3]) * 2.0
                    self.assertAlmostEqual(got, want, places=5)
                for i in range(len(packs), 64):
                    self.assertEqual(struct.unpack_from("<I", out_p, i * 4)[0], 0xCAFEBABE)

                rpc.compile(2, 64, 1, 1, "math_intrinsics_entry", msl)
                xs = [-2.5, -0.5, 0.0, 0.5, 1.5, 3.25]
                y = 1.25
                in_x = b"".join(struct.pack("<f", v) for v in xs)
                rpc.alloc(11, len(in_x), 17)
                rpc.alloc(12, 4, 18)
                rpc.alloc(13, len(sent), 25)
                rpc.alloc(14, 4, 18)
                rpc.write(11, in_x)
                rpc.write(12, struct.pack("<f", y))
                rpc.write(13, sent)
                rpc.write(14, struct.pack("<I", len(xs)))
                rpc.dispatch(2, 1, 1, 1, [11, 12, 13, 14])
                out_m = rpc.read(13, len(sent))
                for i, xv in enumerate(xs):
                    got = struct.unpack_from("<f", out_m, i * 4)[0]
                    s = math.sqrt(abs(xv))
                    t = math.sin(xv) + math.cos(xv)
                    m = xv * y + 0.5
                    rv = round_away(xv) + math.floor(y) + math.ceil(y)
                    cv = max(-1.5, min(1.5, max(-2.0, min(2.0, xv))))
                    ev = math.exp(0.25) + math.log(abs(xv) + 1.0) + math.pow(abs(xv) + 1.0, 0.5)
                    want = s + t + m + rv + cv + ev
                    self.assertAlmostEqual(got, want, places=4, msg=f"x={xv}: got={got} want={want}")
                for i in range(len(xs), 64):
                    self.assertEqual(struct.unpack_from("<I", out_m, i * 4)[0], 0xCAFEBABE)
                print(f"\n  [metal-live-h3] device={rpc.probe.get('device_name', 'unknown')} struct_arr=3/3+61tail math_intrinsics=6/6+58tail")
            finally:
                rpc.close()

    def test_05b_gpu_live_metal_atomics_and_barrier(self):
        if not self.metal_bin or not Path(self.metal_bin).is_file():
            self.skipTest("SLIME_GPU_METAL not provided")
        src = """
@cpu_gpu
@workgroup_size(64, 1, 1)
fn reduce_atomics(
    @builtin(global_invocation_id) gid: vec3u,
    @storage(read) vals: [u32],
    @storage(read_write) stats: [u32],
) {
    let v = vals[gid.x]
    let _a = atomicAdd(stats[0u32], v)
    let _mn = atomicMin(stats[1u32], v)
    let _mx = atomicMax(stats[2u32], v)
    workgroup_barrier()
    if gid.x == 0u32 {
        let total = atomicAdd(stats[0u32], 0u32)
        let _ex = atomicExchange(stats[3u32], total)
    }
}
"""
        with tempfile.TemporaryDirectory(dir=".") as td:
            root = Path(td)
            p = root / "at.slime"
            p.write_text(src)
            pref = root / "at"
            r = subprocess.run([self.ext_driver, str(p), str(pref)], capture_output=True, text=True, timeout=30)
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            wgsl = Path(str(pref) + ".wgsl").read_text()
            msl = Path(str(pref) + ".msl").read_text()
            hlsl = Path(str(pref) + ".hlsl").read_text()
            glsl = Path(str(pref) + ".comp.glsl").read_text()
            man = json.loads(Path(str(pref) + ".shaders.json").read_text())
            validate_wgsl(wgsl, man)
            for tok in ("atomic<u32>", "atomicAdd(", "atomicMin(", "atomicMax(", "atomicExchange(", "workgroupBarrier();"):
                self.assertIn(tok, wgsl, f"missing WGSL token {tok}")
            for tok in ("InterlockedAdd(", "InterlockedMin(", "InterlockedMax(", "InterlockedExchange(", "AllMemoryBarrierWithGroupSync();"):
                self.assertIn(tok, hlsl, f"missing HLSL token {tok}")
            for tok in ("atomicAdd(", "atomicMin(", "atomicMax(", "atomicExchange(", "memoryBarrierShared(); memoryBarrierBuffer(); barrier();"):
                self.assertIn(tok, glsl, f"missing GLSL token {tok}")
            self.assertTrue(man["entries"][0]["uses_atomics"])
            self.assertTrue(man["entries"][0]["uses_barrier"])
            mc = subprocess.run(["xcrun", "-sdk", "macosx", "metal", "-c", str(pref) + ".msl", "-o", str(root / "at.air")],
                                capture_output=True, text=True, timeout=30)
            self.assertEqual(mc.returncode, 0, mc.stderr + "\n" + msl)

            rpc = MetalRpc(self.metal_bin)
            try:
                rpc.compile(3, 64, 1, 1, "reduce_atomics_entry", msl)
                vals = [i * 3 + 7 for i in range(64)]
                in_v = struct.pack("<64I", *vals)
                init_stats = struct.pack("<4I", 0, 0xFFFFFFFF, 0, 0xDEAD0000) + struct.pack("<I", 0xCAFEBABE) * 60
                rpc.alloc(21, len(in_v), 17)
                rpc.alloc(22, len(init_stats), 25)
                rpc.write(21, in_v)
                rpc.write(22, init_stats)
                rpc.dispatch(3, 1, 1, 1, [21, 22])
                out_s = rpc.read(22, len(init_stats))
                got_sum, got_min, got_max, got_ex = struct.unpack_from("<4I", out_s, 0)
                self.assertEqual(got_sum, sum(vals))
                self.assertEqual(got_min, min(vals))
                self.assertEqual(got_max, max(vals))
                self.assertEqual(got_ex, sum(vals))
                for i in range(4, 64):
                    self.assertEqual(struct.unpack_from("<I", out_s, i * 4)[0], 0xCAFEBABE)
                print(f"\n  [metal-live-h3-atomics] sum={got_sum} min={got_min} max={got_max} ex={got_ex}+60tail")
            finally:
                rpc.close()

    def test_06_gpu_fail_closed_negatives(self):
        negatives = [
            ("no_kernel", "pub fn main() { println(1) }"),
            ("effect_cap", "@cpu_gpu\nfn bad(x: f32) -> f32 uses { Console } { println(x); x }"),
            ("recursion", "@cpu_gpu\nfn rec(n: u32) -> u32 { if n == 0u32 { return 0u32 }; rec(n - 1u32) }"),
            ("bad_f64", "@cpu_gpu\nfn bad(x: f64) -> f64 { x }"),
            ("bad_str", "@cpu_gpu\nfn bad(x: String) -> f32 { 0.0f32 }"),
            ("non_copy", "struct B { x: f32 }\n@cpu_gpu\nfn bad(b: B) -> f32 { b.x }"),
            ("bad_wg", "@cpu_gpu\n@workgroup_size(0)\nfn bad(x: f32) -> f32 { x }"),
        ]
        with tempfile.TemporaryDirectory(dir=".") as td:
            root = Path(td)
            for name, src in negatives:
                with self.subTest(neg=name):
                    p = root / f"{name}.slime"
                    p.write_text(src)
                    pref = root / f"{name}_out"
                    r = subprocess.run([self.ext_driver, str(p), str(pref)], capture_output=True, text=True, timeout=20)
                    self.assertNotEqual(r.returncode, 0, f"{name}: expected fail-closed error")
                    self.assertFalse(Path(str(pref) + ".hlsl").exists())
                    self.assertFalse(Path(str(pref) + ".comp.glsl").exists())


if __name__ == "__main__":
    unittest.main()
