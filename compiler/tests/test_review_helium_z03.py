#!/usr/bin/env python3
"""Independent adversarial review tests for helium-z03 (self-hosted compiler & Wasm32 backend)."""

import hashlib
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
HOST_MJS = ROOT / "runtime" / "slime-rt-web" / "slime_host.mjs"
RT_C = ROOT / "compiler" / "rt" / "slime_selfhost_rt.c"
MAIN_SLIME = ROOT / "compiler" / "src" / "main.slime"

JS_RUNNER = r"""
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";

const hostUrl = pathToFileURL(path.resolve(process.argv[2])).href;
const { createSlimeImports, SlimeTrapError } = await import(hostUrl);

const wasmBytes = fs.readFileSync(process.argv[3]);
let rawMemory = null;
const decoder = new TextDecoder();
let out = "";
let trapInfo = null;

const imports = createSlimeImports(
  () => ({
    readUtf8(ptr, len) {
      return decoder.decode(new Uint8Array(rawMemory.buffer, ptr, len));
    },
  }),
  {
    onPrint(chunk) {
      out += chunk;
    },
    onTrap(err) {
      trapInfo = { code: err.code, message: err.message };
      throw err;
    },
  },
);

try {
  const mod = await WebAssembly.compile(wasmBytes);
  const inst = await WebAssembly.instantiate(mod, imports);
  rawMemory = inst.exports.memory ?? null;
  inst.exports.main();
  console.log(JSON.stringify({ ok: true, out, trap: null, compileError: null }));
} catch (err) {
  if (err instanceof SlimeTrapError) {
    console.log(JSON.stringify({ ok: false, out, trap: { code: err.code, message: err.message }, compileError: null }));
  } else {
    console.log(JSON.stringify({ ok: false, out, trap: trapInfo, compileError: String(err) }));
  }
}
"""


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


class TestReviewHeliumZ03(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        slime_env = os.environ.get("SLIME")
        if not slime_env:
            raise RuntimeError("set SLIME=/path/to/slime (Rust seed compiler)")
        cls.slime = Path(slime_env)
        if not cls.slime.exists():
            raise RuntimeError(f"SLIME binary not found: {cls.slime}")
        cls.cc = os.environ.get("SLIMEC_CC") or shutil.which("clang") or shutil.which("cc")
        if not cls.cc:
            raise RuntimeError("no C compiler found")
        cls.tmp = Path(tempfile.mkdtemp(prefix=".rev_z03_", dir=str(ROOT)))
        cls.js_runner = cls.tmp / "run_wasm.mjs"
        cls.js_runner.write_text(JS_RUNNER, encoding="utf-8")

        s2_env = os.environ.get("Z03_SLIMEC")
        s3_env = os.environ.get("Z03_SLIMEC_S3")
        if s2_env and s3_env:
            cls.s2 = Path(s2_env)
            cls.s3 = Path(s3_env)
            return

        stage1_dir = cls.tmp / "stage1"
        stage1_dir.mkdir()
        r1 = subprocess.run(
            [str(cls.slime), "build", str(MAIN_SLIME), "--target", "native", "--release", "-o", str(stage1_dir)],
            cwd=str(ROOT),
            capture_output=True,
            text=True,
        )
        if r1.returncode != 0:
            raise RuntimeError(f"stage1 build failed:\n{r1.stdout}\n{r1.stderr}")
        cls.s1 = stage1_dir / "main"
        cls.s2 = cls.tmp / "s2" / "slimec"
        cls.s3 = cls.tmp / "s3" / "slimec"
        cls.s2.parent.mkdir()
        cls.s3.parent.mkdir()
        env = os.environ.copy()
        env["SLIME_GRANT_FS_ROOT"] = str(ROOT)
        env["SLIMEC_CC"] = cls.cc
        r2 = subprocess.run(
            [str(cls.s1), "build", "compiler/src/main.slime", "--rt", "compiler/rt/slime_selfhost_rt.c", "-o", str(cls.s2.relative_to(ROOT))],
            cwd=str(ROOT),
            env=env,
            capture_output=True,
            text=True,
        )
        if r2.returncode != 0:
            raise RuntimeError(f"stage2 build failed:\n{r2.stdout}\n{r2.stderr}")
        r3 = subprocess.run(
            [str(cls.s2), "build", "compiler/src/main.slime", "--rt", "compiler/rt/slime_selfhost_rt.c", "-o", str(cls.s3.relative_to(ROOT))],
            cwd=str(ROOT),
            env=env,
            capture_output=True,
            text=True,
        )
        if r3.returncode != 0:
            raise RuntimeError(f"stage3 build failed:\n{r3.stdout}\n{r3.stderr}")

    @classmethod
    def tearDownClass(cls) -> None:
        if hasattr(cls, "tmp") and cls.tmp.exists():
            shutil.rmtree(cls.tmp, ignore_errors=True)

    def write_src(self, name: str, src: str) -> Path:
        p = self.tmp / f"{name}.slime"
        p.write_text(src, encoding="utf-8")
        return p

    def emit_wasm(self, compiler: Path, src_path: Path, out_path: Path) -> subprocess.CompletedProcess:
        return subprocess.run(
            [str(compiler), "emit-wasm", str(src_path), "-o", str(out_path)],
            cwd=str(ROOT),
            capture_output=True,
            text=True,
        )

    def run_wasm(self, wasm_path: Path) -> dict:
        import json

        r = subprocess.run(
            ["node", str(self.js_runner), str(HOST_MJS), str(wasm_path)],
            cwd=str(ROOT),
            capture_output=True,
            text=True,
            check=True,
        )
        return json.loads(r.stdout.strip())

    def assert_4way_parity(self, name: str, src: str) -> str:
        p = self.write_src(name, src)
        rs = subprocess.run([str(self.slime), "run", str(p)], cwd=str(ROOT), capture_output=True, text=True)
        self.assertEqual(rs.returncode, 0, f"{name} Rust seed failed: {rs.stderr}\n{rs.stdout}")

        vm = subprocess.run([str(self.s2), "run", str(p)], cwd=str(ROOT), capture_output=True, text=True)
        self.assertEqual(vm.returncode, 0, f"{name} selfhost VM failed: {vm.stderr}\n{vm.stdout}")

        nat_bin = self.tmp / f"{name}_nat"
        nb = subprocess.run(
            [str(self.s2), "build", str(p), "--rt", str(RT_C), "-o", str(nat_bin)],
            cwd=str(ROOT),
            capture_output=True,
            text=True,
        )
        self.assertEqual(nb.returncode, 0, f"{name} selfhost native build failed: {nb.stderr}\n{nb.stdout}")
        nat = subprocess.run([str(nat_bin)], cwd=str(ROOT), capture_output=True, text=True)
        self.assertEqual(nat.returncode, 0, f"{name} selfhost native run failed: {nat.stderr}\n{nat.stdout}")

        w2 = self.tmp / f"{name}_s2.wasm"
        w3 = self.tmp / f"{name}_s3.wasm"
        e2 = self.emit_wasm(self.s2, p, w2)
        e3 = self.emit_wasm(self.s3, p, w3)
        self.assertEqual(e2.returncode, 0, f"{name} s2 emit-wasm failed: {e2.stderr}")
        self.assertEqual(e3.returncode, 0, f"{name} s3 emit-wasm failed: {e3.stderr}")
        self.assertEqual(sha256_file(w2), sha256_file(w3), f"{name} wasm not deterministic across s2/s3")

        wr = self.run_wasm(w2)
        self.assertIsNone(wr["compileError"], f"{name} wasm invalid/failed: {wr}")
        self.assertTrue(wr["ok"], f"{name} wasm trapped unexpectedly: {wr}")

        self.assertEqual(wr["out"], rs.stdout, f"{name} wasm!=rust: wasm={wr['out']!r} rust={rs.stdout!r}")
        self.assertEqual(vm.stdout, rs.stdout, f"{name} vm!=rust: vm={vm.stdout!r} rust={rs.stdout!r}")
        self.assertEqual(nat.stdout, rs.stdout, f"{name} nat!=rust: nat={nat.stdout!r} rust={rs.stdout!r}")
        return rs.stdout

    def assert_wasm_trap(self, name: str, src: str, expected_code: int | None = None) -> dict:
        p = self.write_src(name, src)
        rs = subprocess.run([str(self.slime), "run", str(p)], cwd=str(ROOT), capture_output=True, text=True)
        self.assertNotEqual(rs.returncode, 0, f"{name} Rust seed unexpectedly exited 0: {rs.stdout!r}")
        w2 = self.tmp / f"{name}_s2.wasm"
        e2 = self.emit_wasm(self.s2, p, w2)
        self.assertEqual(e2.returncode, 0, f"{name} emit-wasm failed: {e2.stderr}")
        wr = self.run_wasm(w2)
        self.assertIsNone(wr["compileError"], f"{name} wasm compile error: {wr}")
        self.assertFalse(wr["ok"], f"{name} wasm did NOT trap! out={wr['out']!r} rust_stderr={rs.stderr!r}")
        if expected_code is not None:
            self.assertEqual(
                wr["trap"]["code"],
                expected_code,
                f"{name} wrong SlimeTrapError code under slime_host.mjs: got {wr['trap']} expected {expected_code}",
            )
        return wr

    def assert_wasm_rejected_or_valid(self, name: str, src: str) -> None:
        p = self.write_src(name, src)
        w2 = self.tmp / f"{name}_s2.wasm"
        e2 = self.emit_wasm(self.s2, p, w2)
        if e2.returncode != 0:
            self.assertTrue(e2.stderr.strip(), f"{name} failed silently without error message")
            return
        wr = self.run_wasm(w2)
        self.assertIsNone(
            wr["compileError"],
            f"{name} emitted MALFORMED wasm instead of returning explicit error: {wr['compileError']}",
        )

    def test_01_stage2_equals_stage3_determinism(self) -> None:
        self.assertEqual(sha256_file(self.s2.with_suffix(".c")), sha256_file(self.s3.with_suffix(".c")))
        self.assertEqual(sha256_file(self.s2), sha256_file(self.s3))

    def test_02_wasm_core_parity_nested_cfg_recursion_utf8(self) -> None:
        src = r"""
fn ack_like(m: i32, n: i32) -> i32 {
    if m == 0 { return n + 1 }
    if n == 0 { return ack_like(m - 1, 1) }
    ack_like(m - 1, ack_like(m, n - 1))
}
pub fn main() {
    let mut sum = 0i32
    let mut i = 0i32
    while i < 6i32 {
        i += 1i32
        if i == 2i32 { continue }
        for j in 0i32..=4i32 {
            if j == 3i32 { break }
            if (i + j) % 2i32 == 0i32 {
                sum += i * 10i32 + j
            } else {
                sum -= j
            }
        }
        if i == 5i32 { break }
    }
    println(sum)
    println(ack_like(2, 3))
    println("utf8: héllo 🦀\t\"quoted\"\\slash\nnext")
    println("")
    println(true)
    println(false)
    let imin: i64 = -9223372036854775807i64 - 1i64
    let umax: u64 = 18446744073709551615u64
    println(imin)
    println(umax)
    println(0x55i32 ^ 0x0fi32)
    println(0b1010u8)
    println(0o77i32)
}
"""
        self.assert_4way_parity("core_cfg_rec_utf8", src)

    def test_03_wasm_shift_u64_rhs_overflow_traps(self) -> None:
        # Rust seed rejects `u64 << u64` with E0301; self-hosted check accepts it,
        # and backend_wasm.slime wraps rhs with i32.wrap_i64 BEFORE checking >= width,
        # so 0x1_0000_0000u64 silently shifts by 0 and prints "1\n" instead of rejecting/trapping.
        src = """
pub fn main() {
    let x: u64 = 1u64
    let s: u64 = 4294967296u64
    let y: u64 = x << s
    println(y)
}
"""
        p = self.write_src("shift_u64_wrap", src)
        w2 = self.tmp / "shift_u64_wrap_s2.wasm"
        e2 = self.emit_wasm(self.s2, p, w2)
        if e2.returncode != 0:
            self.assertTrue(e2.stderr.strip())
            return
        wr = self.run_wasm(w2)
        self.assertIsNone(wr["compileError"], f"shift_u64_wrap malformed wasm: {wr}")
        self.assertFalse(
            wr["ok"],
            f"shift_u64_wrap silently wrapped u64 shift rhs to 0 and succeeded: out={wr['out']!r}",
        )

    def test_04_wasm_range_u64_high_bit_parity(self) -> None:
        src = """
pub fn main() {
    let mut c: u64 = 0u64
    let lo: u64 = 9223372036854775806u64
    let hi: u64 = 9223372036854775810u64
    let r = lo..hi
    for i in r {
        println(i)
        c += 1u64
    }
    println(c)
    let mut d: u64 = 0u64
    let a: u64 = 18446744073709551613u64
    let b: u64 = 18446744073709551615u64
    let r2 = a..=b
    for j in r2 {
        println(j)
        d += 1u64
    }
    println(d)
}
"""
        self.assert_4way_parity("range_u64_high_bit", src)

    def test_05_wasm_unsuffixed_lhs_unsigned_u64_cmp_parity(self) -> None:
        src = """
pub fn main() {
    let x: u64 = 18446744073709551615u64
    println(0 < x)
    println(0 <= x)
    println(0 > x)
    println(0 >= x)
}
"""
        self.assert_4way_parity("unsuffixed_lhs_u64_cmp", src)

    def test_06_wasm_subword_bitnot_and_shl_parity(self) -> None:
        src = """
pub fn main() {
    let a: u8 = 0u8
    let b: u8 = ~a
    println(b)
    println(b == 255u8)
    let c: u16 = 0u16
    let d: u16 = ~c
    println(d)
    println(d == 65535u16)
    let e: i8 = 1i8
    let f: i8 = e << 7u32
    println(f)
}
"""
        self.assert_4way_parity("subword_bitnot_shl", src)

    def test_07_wasm_trap_abi_matches_slime_host(self) -> None:
        # SLIME_TRAP: OVERFLOW=1, DIV_ZERO=2, ASSERT=6
        self.assert_wasm_trap(
            "trap_div0",
            "pub fn main() { let x: i32 = 10i32; let d: i32 = 0i32; println(x / d) }",
            expected_code=2,
        )
        self.assert_wasm_trap(
            "trap_i32_min_div",
            "pub fn main() { let x: i32 = -2147483647i32 - 1i32; let d: i32 = -1i32; println(x / d) }",
            expected_code=1,
        )
        self.assert_wasm_trap(
            "trap_i64_min_div",
            "pub fn main() { let x: i64 = -9223372036854775807i64 - 1i64; let d: i64 = -1i64; println(x / d) }",
            expected_code=1,
        )
        self.assert_wasm_trap(
            "trap_assert",
            "pub fn main() { assert(false) }",
            expected_code=6,
        )

    def test_08_wasm_rejects_mut_param_instead_of_miscompiling(self) -> None:
        src = """
fn inc(mut x: i32) {
    x = x + 1i32
}
pub fn main() {
    let mut a: i32 = 5i32
    inc(mut a)
    println(a)
}
"""
        p = self.write_src("mut_param_wasm", src)
        rs = subprocess.run([str(self.slime), "run", str(p)], cwd=str(ROOT), capture_output=True, text=True)
        self.assertEqual(rs.returncode, 0, rs.stderr)
        w2 = self.tmp / "mut_param_wasm.wasm"
        e2 = self.emit_wasm(self.s2, p, w2)
        if e2.returncode == 0:
            wr = self.run_wasm(w2)
            self.assertIsNone(wr["compileError"], f"mut_param emitted malformed wasm: {wr}")
            self.assertTrue(wr["ok"], f"mut_param trapped: {wr}")
            self.assertEqual(
                wr["out"],
                rs.stdout,
                f"mut_param SILENTLY MISCOMPILED in wasm: got {wr['out']!r}, expected {rs.stdout!r} (should error or pass by mut)",
            )

    def test_09_wasm_unsupported_and_edge_types_never_malformed(self) -> None:
        cases = {
            "unit_param": "fn f(x: ()) -> i32 { 7i32 }\npub fn main() { println(f(())) }",
            "println_unit": "pub fn main() { println(()) }",
            "str_lt": 'pub fn main() { let a = "a"; let b = "b"; println(a < b) }',
            "float_val": "pub fn main() { let x: f64 = 1.5f64; println(x) }",
            "vec_val": "pub fn main() { let v: Vec<i32> = Vec.new(); println(v.len()) }",
            "closure_val": "pub fn main() { let f = |x: i32| x + 1i32; println(f(2i32)) }",
            "println_char": "pub fn main() { println('A') }",
        }
        for name, src in cases.items():
            with self.subTest(case=name):
                p = self.write_src(f"edge_{name}", src)
                rs = subprocess.run([str(self.slime), "run", str(p)], cwd=str(ROOT), capture_output=True, text=True)
                w2 = self.tmp / f"edge_{name}.wasm"
                e2 = self.emit_wasm(self.s2, p, w2)
                if e2.returncode != 0:
                    self.assertTrue(e2.stderr.strip())
                    continue
                wr = self.run_wasm(w2)
                self.assertIsNone(wr["compileError"], f"{name} emitted malformed wasm: {wr['compileError']}")
                if rs.returncode == 0:
                    self.assertEqual(wr["out"], rs.stdout, f"{name} output mismatch: wasm={wr['out']!r} rust={rs.stdout!r}")

    def test_10_vm_aliasing_and_fused_field_store_safety(self) -> None:
        src = """
struct Boxed {
    x: i32,
    v: Vec<i32>,
}
fn add_to(mut b: i32, d: i32) -> i32 {
    b = b + d
    b
}
fn mutate_vec(mut v: Vec<i32>) {
    v.push(99i32)
}
fn read_two(a: Vec<i32>, b: Vec<i32>) -> usize {
    a.len() + b.len()
}
pub fn main() {
    let mut s = Boxed { x: 10i32, v: Vec.new() }
    s.v.push(1i32)
    let mut t = s.x
    let r = add_to(mut t, 5i32)
    s.x = t + 100i32
    println(r)
    println(s.x)
    let mut w: Vec<i32> = Vec.new()
    w.push(1i32)
    w.push(2i32)
    w.push(3i32)
    println(read_two(w, w))
    mutate_vec(mut w)
    println(w.len())
}
"""
        p = self.write_src("vm_alias_and_vec_coerce", src)
        rs = subprocess.run([str(self.slime), "run", str(p)], cwd=str(ROOT), capture_output=True, text=True)
        self.assertEqual(rs.returncode, 0, f"Rust seed failed: {rs.stderr}")
        vm = subprocess.run([str(self.s2), "run", str(p)], cwd=str(ROOT), capture_output=True, text=True)
        self.assertEqual(vm.returncode, 0, f"VM failed: {vm.stderr}")
        nat_bin = self.tmp / "vm_alias_nat"
        nb = subprocess.run([str(self.s2), "build", str(p), "--rt", str(RT_C), "-o", str(nat_bin)], cwd=str(ROOT), capture_output=True, text=True)
        self.assertEqual(nb.returncode, 0, f"Native build failed: {nb.stderr}")
        nat = subprocess.run([str(nat_bin)], cwd=str(ROOT), capture_output=True, text=True)
        self.assertEqual(nat.returncode, 0, f"Native run failed: {nat.stderr}")
        self.assertEqual(vm.stdout, rs.stdout, f"VM mismatch: vm={vm.stdout!r} rust={rs.stdout!r}")
        self.assertEqual(nat.stdout, rs.stdout, f"Native mismatch: nat={nat.stdout!r} rust={rs.stdout!r}")

    def test_11_generic_repeat_copy_and_noncopy_check(self) -> None:
        ok_src = """
fn rep3<T>(x: T) -> [T; 3] { [x; 3] }
pub fn main() {
    let a = rep3(7i32)
    println(a[2])
}
"""
        bad_src = """
struct NonCopy { s: String }
fn rep3<T>(x: T) -> [T; 3] { [x; 3] }
pub fn main() {
    let nc = NonCopy { s: String.from("hi") }
    let a = rep3(nc)
    println(a[0].s.len())
}
"""
        ok_p = self.write_src("gen_rep_ok", ok_src)
        ok_r = subprocess.run([str(self.s2), "check", str(ok_p)], cwd=str(ROOT), capture_output=True, text=True)
        self.assertEqual(ok_r.returncode, 0, f"generic repeat Copy failed check: {ok_r.stdout}\n{ok_r.stderr}")

        bad_p = self.write_src("gen_rep_bad", bad_src)
        bad_r = subprocess.run([str(self.s2), "check", str(bad_p)], cwd=str(ROOT), capture_output=True, text=True)
        self.assertNotEqual(bad_r.returncode, 0, f"generic repeat NonCopy should fail check: {bad_r.stdout}")
        self.assertIn("E0407", bad_r.stdout + bad_r.stderr)


if __name__ == "__main__":
    unittest.main(verbosity=2)
