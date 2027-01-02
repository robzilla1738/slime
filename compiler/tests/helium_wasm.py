"""End-to-end parity and determinism tests for the self-hosted Wasm32 backend."""
import hashlib
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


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
  {
    onPrint(text) { chunks.push(text); },
  },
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


class WasmBackend(unittest.TestCase):
    def setUp(self):
        self.s2 = os.environ["Z03_SLIMEC"]
        self.s3 = os.environ.get("Z03_SLIMEC_S3", self.s2)
        self.slime = os.environ["SLIME"]
        self.host = str(Path("runtime/slime-rt-web/slime_host.mjs").resolve())

    def compile_wasm(self, compiler, src_path, out_path):
        r = subprocess.run([compiler, "emit-wasm", "-o", out_path, src_path],
                             capture_output=True, text=True, timeout=20)
        return r

    def run_wasm(self, wasm_path, runner_path):
        return subprocess.run(["node", runner_path, wasm_path, self.host],
                              capture_output=True, text=True, timeout=15)

    def assert_four_way_parity(self, name, src):
        with tempfile.TemporaryDirectory(dir=".") as td:
            root = Path(td)
            p = root / f"{name}.slime"
            p.write_text(src)
            runner = root / "run.mjs"
            runner.write_text(NODE_RUNNER)
            w2 = root / f"{name}.s2.wasm"
            w3 = root / f"{name}.s3.wasm"
            c2 = self.compile_wasm(self.s2, p, w2)
            self.assertEqual(c2.returncode, 0, c2.stdout + c2.stderr)
            c3 = self.compile_wasm(self.s3, p, w3)
            self.assertEqual(c3.returncode, 0, c3.stdout + c3.stderr)
            self.assertEqual(
                hashlib.sha256(w2.read_bytes()).hexdigest(),
                hashlib.sha256(w3.read_bytes()).hexdigest(),
                f"{name}: stage2 and stage3 wasm differ",
            )
            out_wasm = self.run_wasm(w2, runner)
            self.assertEqual(out_wasm.returncode, 0, out_wasm.stderr)
            out_vm = subprocess.run([self.s2, "run", p], capture_output=True, text=True, timeout=15)
            self.assertEqual(out_vm.returncode, 0, out_vm.stderr)
            nat_bin = root / f"{name}_nat"
            bn = subprocess.run([self.s2, "build", p, "--rt", "compiler/rt/slime_selfhost_rt.c", "-o", nat_bin],
                                capture_output=True, text=True, timeout=30)
            self.assertEqual(bn.returncode, 0, bn.stdout + bn.stderr)
            out_nat = subprocess.run([nat_bin], capture_output=True, text=True, timeout=15)
            self.assertEqual(out_nat.returncode, 0, out_nat.stderr)
            out_rs = subprocess.run([self.slime, "run", p], capture_output=True, text=True, timeout=15)
            self.assertEqual(out_rs.returncode, 0, out_rs.stderr)
            self.assertEqual(out_wasm.stdout, out_rs.stdout, name)
            self.assertEqual(out_wasm.stdout, out_vm.stdout, name)
            self.assertEqual(out_wasm.stdout, out_nat.stdout, name)

    def assert_trap(self, name, src, expected_code):
        with tempfile.TemporaryDirectory(dir=".") as td:
            root = Path(td)
            p = root / f"{name}.slime"
            p.write_text(src)
            runner = root / "run.mjs"
            runner.write_text(NODE_RUNNER)
            w = root / f"{name}.wasm"
            c = self.compile_wasm(self.s2, p, w)
            self.assertEqual(c.returncode, 0, c.stdout + c.stderr)
            r = self.run_wasm(w, runner)
            self.assertNotEqual(r.returncode, 0, f"{name}: expected wasm trap, got stdout={r.stdout!r}")
            self.assertIn("SlimeTrapError", r.stderr, f"{name}: unexpected error: {r.stderr}")
            self.assertIn(f"CODE={expected_code} ", r.stderr, f"{name}: wrong trap code: {r.stderr}")

    def test_parity_suite(self):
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
                self.assert_four_way_parity(name, src)

    def test_traps_and_gating(self):
        self.assert_trap("i32_add_ov", "pub fn main() { let x: i32 = 2147483647i32; println(x + 1i32) }", 1)
        self.assert_trap("i32_min_neg", "pub fn main() { let x: i32 = -2147483647i32 - 1i32; println(-x) }", 1)
        self.assert_trap("i32_min_div", "pub fn main() { let x: i32 = -2147483647i32 - 1i32; println(x / -1i32) }", 1)
        self.assert_trap("i32_min_rem", "pub fn main() { let x: i32 = -2147483647i32 - 1i32; println(x % -1i32) }", 1)
        self.assert_trap("u8_ov", "pub fn main() { let x: u8 = 255u8; println(x + 1u8) }", 1)
        self.assert_trap("u32_max_ov", "pub fn main() { let x: u32 = 4294967295u32; println(x + 1u32) }", 1)
        self.assert_trap("i64_add_ov", "pub fn main() { let x: i64 = 9223372036854775807i64; println(x + 1i64) }", 1)
        self.assert_trap("div_zero", "pub fn main() { let x: i32 = 10i32; let d: i32 = 0i32; println(x / d) }", 2)
        self.assert_trap("assert_fail", "pub fn main() { assert(false) }", 6)
        with tempfile.TemporaryDirectory(dir=".") as td:
            p = Path(td) / "bad.slime"
            p.write_text('pub fn main() { let x: i32 = "oops" }')
            r = self.compile_wasm(self.s2, p, Path(td) / "bad.wasm")
            self.assertNotEqual(r.returncode, 0)
            self.assertIn("E0301", r.stdout + r.stderr)
            ps = Path(td) / "bad_shift.slime"
            ps.write_text("pub fn main() { let s: usize = 2usize; println(1u32 << s) }")
            rs = self.compile_wasm(self.s2, ps, Path(td) / "bad_shift.wasm")
            self.assertNotEqual(rs.returncode, 0)
            self.assertIn("E0301", rs.stdout + rs.stderr)

    def test_build_target_wasm_flag(self):
        with tempfile.TemporaryDirectory(dir=".") as td:
            root = Path(td)
            p = root / "hello.slime"
            p.write_text('pub fn main() { println("wasm ok") }')
            w = root / "hello.wasm"
            runner = root / "run.mjs"
            runner.write_text(NODE_RUNNER)
            r = subprocess.run([self.s2, "build", "--target", "wasm", "-o", w, p],
                               capture_output=True, text=True, timeout=20)
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            out = self.run_wasm(w, runner)
            self.assertEqual(out.returncode, 0, out.stderr)
            self.assertEqual(out.stdout, "wasm ok\n")


if __name__ == "__main__":
    unittest.main()
