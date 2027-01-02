"""Regression tests for Z03 self-hosted check, VM, and native closures."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


def slimec():
    return os.environ["Z03_SLIMEC"]


def rust_slime():
    return os.environ["SLIME"]


class Z03Closures(unittest.TestCase):
    def check_source(self, src, expect_ok=True, code=None):
        with tempfile.TemporaryDirectory(dir=".") as td:
            p = Path(td) / "main.slime"
            p.write_text(src)
            r = subprocess.run([slimec(), "check", p], capture_output=True, text=True, timeout=15)
            if expect_ok:
                self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            else:
                self.assertNotEqual(r.returncode, 0, r.stdout + r.stderr)
                if code:
                    self.assertIn(code, r.stdout + r.stderr)

    def compare_engines(self, src, expected, modules=None):
        with tempfile.TemporaryDirectory(dir=".") as td:
            root = Path(td)
            p = root / "main.slime"
            p.write_text(src)
            if modules:
                for name, body in modules.items():
                    (root / f"{name}.slime").write_text(body)
            out_rs = subprocess.run([rust_slime(), "run", p], capture_output=True, text=True, timeout=20)
            self.assertEqual(out_rs.returncode, 0, out_rs.stderr)
            self.assertEqual(out_rs.stdout, expected)
            out_vm = subprocess.run([slimec(), "run", p], capture_output=True, text=True, timeout=20)
            self.assertEqual(out_vm.returncode, 0, out_vm.stderr)
            self.assertEqual(out_vm.stdout, expected)
            bin_p = root / "prog"
            bld = subprocess.run([slimec(), "build", p, "--rt", "compiler/rt/slime_selfhost_rt.c", "-o", bin_p],
                                 capture_output=True, text=True, timeout=30)
            self.assertEqual(bld.returncode, 0, bld.stdout + bld.stderr)
            out_nat = subprocess.run([bin_p], capture_output=True, text=True, timeout=20)
            self.assertEqual(out_nat.returncode, 0, out_nat.stderr)
            self.assertEqual(out_nat.stdout, expected)

    def test_float_and_generic_array_repeat(self):
        self.check_source("pub fn main() { let a = [0.0; 16]; assert a[0usize] == 0.0 }")
        self.check_source(
            "@copy pub struct Ring<T, const N: usize> { buf: [T; N] }\n"
            "pub fn make<T, const N: usize>(v: T) -> Ring<T, N> { Ring { buf: [v; N] } }"
        )
        # Negative controls must stay rejected.
        self.check_source(
            'pub fn main() { let s = String.from("hi"); let _ = [s; 2] }',
            expect_ok=False, code="E0407",
        )
        self.check_source(
            'pub fn f<T>(x: T) -> [T; 2] { [x; 2] }\npub fn main() { let _ = f(String.from("hi")) }',
            expect_ok=False,
        )

    def test_reexported_copy_and_noncopy(self):
        with tempfile.TemporaryDirectory(dir=".") as td:
            root = Path(td)
            (root / "inner.slime").write_text(
                "@copy pub struct Copied { pub x: i32 }\n"
                "pub struct Owned { pub s: String }\n"
            )
            (root / "mid.slime").write_text("mod inner\npub use inner.{Copied, Owned}\n")
            (root / "ok.slime").write_text(
                "mod mid\nuse mid.{Copied}\n"
                "fn read(c: Copied) -> i32 { c.x }\n"
                "pub fn main() { let c = Copied { x: 3i32 }; assert read(c) + read(c) == 6i32 }\n"
            )
            (root / "bad.slime").write_text(
                "mod mid\nuse mid.{Owned}\n"
                "fn take_it(take o: Owned) -> i32 { o.s.len().to_i32() }\n"
                "pub fn main() { let o = Owned { s: String.from(\"a\") }; let _ = take_it(take o); let _ = o.s.len() }\n"
            )
            r_ok = subprocess.run([slimec(), "check", root / "ok.slime"], capture_output=True, text=True, timeout=15)
            self.assertEqual(r_ok.returncode, 0, r_ok.stdout + r_ok.stderr)
            r_bad = subprocess.run([slimec(), "check", root / "bad.slime"], capture_output=True, text=True, timeout=15)
            self.assertNotEqual(r_bad.returncode, 0, r_bad.stdout + r_bad.stderr)
            self.assertIn("E0401", r_bad.stdout + r_bad.stderr)

    def test_real_corpus_check_targets(self):
        for path in [
            "examples/03_audio_synth.slime",
            "packages/dsp_ring/src/lib.slime",
            "packages/game_sdk/tests/y07_text3d_rayquery.slime",
            "packages/hal/sim/src/lib.slime",
            "packages/media/tests/cli/src/main.slime",
            "packages/web/src/escape.slime",
            "packages/web/src/routing.slime",
            "std/atomic/src/lib.slime",
            "std/crypto/src/lib.slime",
        ]:
            with self.subTest(path=path):
                r = subprocess.run([slimec(), "check", path], capture_output=True, text=True, timeout=15)
                self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        # Negative control: invalid package test must stay rejected.
        r_inv = subprocess.run([slimec(), "check", "packages/priority_queue/tests/invalid/src/lib.slime"],
                               capture_output=True, text=True, timeout=15)
        self.assertNotEqual(r_inv.returncode, 0)

    def test_local_vector_len_method(self):
        self.compare_engines(
            "pub fn main() {\n"
            "    let p = vec2(3.0f32, 4.0f32)\n"
            "    let d = p.len() - 5.0f32\n"
            "    println(abs(d) < 0.001f32)\n"
            "    let q = vec3(2.0f32, 3.0f32, 6.0f32)\n"
            "    println(abs(q.len() - 7.0f32) < 0.001f32)\n"
            "}\n",
            "true\ntrue\n",
        )

    def test_vec_literal_arg_and_unwrap(self):
        self.compare_engines(
            "fn sum_vec(take xs: Vec<i32>) -> i32 {\n"
            "    let mut total = 0i32\n"
            "    for i in 0usize..xs.len() { total += xs[i] }\n"
            "    total\n"
            "}\n"
            "fn ok_num(n: i32) -> Result<i32, str> { Ok(n) }\n"
            "pub fn main() {\n"
            "    println(sum_vec([1i32, 2i32, 3i32]))\n"
            "    println(ok_num(42i32).unwrap())\n"
            "}\n",
            "6\n42\n",
        )

    def test_real_vm_and_native_suites(self):
        for path in [
            "examples/02_particle_arena.slime",
            "packages/sdf_2d/src/lib.slime",
            "std/render.slime",
        ]:
            with self.subTest(vm=path):
                r = subprocess.run([slimec(), "test", path, "--json", "--no-record"],
                                   capture_output=True, text=True, timeout=15)
                self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
                report = json.loads(r.stdout)
                self.assertEqual(report["failed"], 0, report)

    def test_media_wedge_and_av1_vm_budget(self):
        for filt in [
            "AV1 16x8 wedge signs",
            "AV1 keyframe streams",
            "AV1 track header at byte zero",
        ]:
            with self.subTest(filter=filt):
                r = subprocess.run(
                    [slimec(), "test", "packages/media/src/lib.slime", "--json", "--no-record", "--filter", filt],
                    capture_output=True, text=True, timeout=20,
                )
                self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
                report = json.loads(r.stdout)
                self.assertGreaterEqual(report["passed"], 1, report)
                self.assertEqual(report["failed"], 0, report)


if __name__ == "__main__":
    unittest.main()
