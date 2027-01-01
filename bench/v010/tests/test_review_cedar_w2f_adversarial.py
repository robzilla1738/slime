#!/usr/bin/env python3
"""Blind adversarial review tests for Wave 2F PR #571 (Q06 final 5 packages,
M03 CoreML/ANE probe, and G12 native Metal 4 tensor bridge)."""

from __future__ import annotations

import importlib.util
import json
import math
import os
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[3]
SLIME_BIN = Path(os.environ.get("SLIME_BIN", str(REPO_ROOT / "target" / "debug" / "slime")))
M03_BENCH = REPO_ROOT / "docs" / "v0.1.0" / "evidence" / "orders" / "M03" / "bench"
BRIDGE_DIR = REPO_ROOT / "packages" / "tensor" / "examples" / "native_metal_bridge"


def _load_coreml_builder():
    spec = importlib.util.spec_from_file_location("build_coreml_linear", M03_BENCH / "build_coreml_linear.py")
    assert spec and spec.loader
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


class TestWave2FReviewCedar(unittest.TestCase):
    def test_scope_pure_tensor_and_metadata(self) -> None:
        base = "origin/v0.1.0/integration"
        changed = subprocess.check_output(
            ["git", "diff", "--name-only", f"{base}...HEAD"], cwd=REPO_ROOT, text=True
        ).splitlines()
        allowed_prefixes = (
            "packages/ml/",
            "packages/model_import/",
            "packages/tensor/",
            "packages/cluster/",
            "packages/kernel/",
            "docs/v0.1.0/evidence/orders/Q06/",
            "docs/v0.1.0/evidence/orders/M03/",
            "docs/v0.1.0/evidence/orders/G12/",
        )
        bad = [p for p in changed if not p.startswith(allowed_prefixes)]
        self.assertEqual(bad, [], f"out-of-scope edits: {bad}")

        # packages/tensor/src must stay pure Slime (zero native inputs / extern "c").
        for p in (REPO_ROOT / "packages" / "tensor" / "src").rglob("*"):
            if p.is_file():
                self.assertEqual(p.suffix, ".slime", f"non-slime file in tensor/src: {p}")
                txt = p.read_text(encoding="utf-8")
                self.assertNotIn('extern "c"', txt, f"extern c in pure tensor/src: {p}")

        for pkg in ("ml", "model_import", "tensor", "cluster", "kernel/core"):
            toml = (REPO_ROOT / "packages" / pkg / "slime.toml").read_text(encoding="utf-8")
            self.assertIn('license = "MIT OR Apache-2.0"', toml, pkg)
            self.assertIn('slime = ">=0.0.10"', toml, pkg)
            readme = (REPO_ROOT / "packages" / pkg / "README.md")
            self.assertTrue(readme.is_file() and readme.stat().st_size > 100, f"bad README for {pkg}")

        diff = subprocess.check_output(["git", "diff", f"{base}...HEAD"], cwd=REPO_ROOT, text=True)
        leaks = [
            ln for ln in diff.splitlines()
            if ln.startswith("+") and not ln.startswith("+++")
            and re.search(r"(/Users/|/home/|BEGIN .*KEY|AKIA|ghp_)", ln)
        ]
        self.assertEqual(leaks, [], f"privacy leaks: {leaks}")

    def test_q06_five_packages_tests_and_ecosystem_audit(self) -> None:
        self.assertTrue(SLIME_BIN.is_file(), f"missing SLIME_BIN: {SLIME_BIN}")
        kc = subprocess.run(
            [str(SLIME_BIN), "check", "packages/kernel/core", "--locked", "--offline"],
            cwd=REPO_ROOT, capture_output=True, text=True,
        )
        self.assertEqual(kc.returncode, 0, kc.stdout + kc.stderr)

        for pkg in ("ml", "model_import", "tensor", "cluster", "kernel/core"):
            r = subprocess.run(
                [str(SLIME_BIN), "test", f"packages/{pkg}", "--offline", "--no-record"],
                cwd=REPO_ROOT, capture_output=True, text=True,
            )
            self.assertEqual(r.returncode, 0, f"{pkg} failed:\n{r.stdout}\n{r.stderr}")

        for pkg, expect in (("ml", 7), ("model_import", 5), ("tensor", 6), ("cluster", 3)):
            for backend in ("vm", "jit"):
                r = subprocess.run(
                    [str(SLIME_BIN), "test", f"packages/{pkg}/tests", "--backend", backend, "--offline", "--no-record"],
                    cwd=REPO_ROOT, capture_output=True, text=True,
                )
                self.assertEqual(r.returncode, 0, f"{pkg}/tests {backend} failed:\n{r.stdout}\n{r.stderr}")
                self.assertIn(f"{expect} passed; 0 failed", r.stdout, f"{pkg}/tests {backend}: {r.stdout}")

        audit_out = subprocess.check_output(
            [sys.executable, "-B", "bench/v008/packages/ecosystem_audit.py", "--strict-trusted", "--slime", str(SLIME_BIN)],
            cwd=REPO_ROOT, text=True,
        )
        self.assertIn("check=66/66", audit_out) if "check=" in audit_out else None
        # Check exact JSON or text summary from ecosystem_audit.py
        if audit_out.lstrip().startswith("{"):
            aud = json.loads(audit_out)
            self.assertEqual(aud.get("check_passed"), 66, aud)
            self.assertEqual(aud.get("verify_passed"), 66, aud)
            self.assertEqual(aud.get("consumer_passed"), 65, aud)
            self.assertEqual(aud.get("tests_passed_packages"), 61, aud)
            self.assertEqual(aud.get("tests_failed_packages"), 0, aud)
            self.assertEqual(aud.get("trusted_unverified_self"), [], aud)
        else:
            self.assertIn("FAILURES: {}", audit_out)

    def test_m03_coreml_builder_validation_and_live_probe(self) -> None:
        mod = _load_coreml_builder()
        # Wrong length MUST fail.
        with self.assertRaises((AssertionError, ValueError)):
            mod.build_linear_relu_mlmodel(2, 2, [1.0, 2.0, 3.0], [0.0, 0.0])
        with self.assertRaises((AssertionError, ValueError)):
            mod.build_linear_relu_mlmodel(2, 2, [1.0, 2.0, 3.0, 4.0], [0.0])
        # Zero/negative dims and non-finite weights MUST fail closed (not emit corrupt .mlmodel).
        with self.assertRaises((AssertionError, ValueError)):
            mod.build_linear_relu_mlmodel(0, 2, [], [0.0, 0.0])
        with self.assertRaises((AssertionError, ValueError)):
            mod.build_linear_relu_mlmodel(-1, -1, [1.0], [])
        with self.assertRaises((AssertionError, ValueError)):
            mod.build_linear_relu_mlmodel(1, 1, [float("nan")], [0.0])
        with self.assertRaises((AssertionError, ValueError)):
            mod.build_linear_relu_mlmodel(1, 1, [float("inf")], [0.0])

        if sys.platform != "darwin" or not shutil.which("xcrun"):
            return
        with tempfile.TemporaryDirectory(prefix="slime-cedar-coreml-") as td:
            subprocess.run([sys.executable, "-B", str(M03_BENCH / "build_coreml_linear.py"), td], check=True)
            for name in ("linear_relu_2x2", "linear_relu_256x256"):
                subprocess.run(
                    ["xcrun", "coremlcompiler", "compile", f"{td}/{name}.mlmodel", td],
                    check=True, capture_output=True, text=True,
                )
            probe = f"{td}/coreml_ane_probe"
            subprocess.run(
                [
                    "/usr/bin/clang", "-fobjc-arc", "-O2", "-Wall", "-Wextra", "-Werror",
                    str(M03_BENCH / "coreml_ane_probe.m"),
                    "-framework", "Foundation", "-framework", "CoreML", "-lm", "-o", probe,
                ],
                check=True,
            )
            out = subprocess.check_output(
                [probe, f"{td}/linear_relu_2x2.mlmodelc", f"{td}/linear_relu_256x256.mlmodelc"],
                text=True,
            ).strip()
            data = json.loads(out)
            self.assertEqual(data["parity_2x2"]["all_units"]["max_abs_err_vs_slime"], 0)
            self.assertEqual(data["parity_2x2"]["cpu_only"]["max_abs_err_vs_slime"], 0)
            self.assertEqual(data["bench_256x256"]["all_units"]["max_abs_err_vs_fp64"], 0)
            self.assertEqual(data["physical_unit_telemetry"], "not_exposed_by_public_coreml_api")

    def test_g12_native_metal_bridge_and_negative_controls(self) -> None:
        if sys.platform != "darwin":
            return
        with tempfile.TemporaryDirectory(prefix="slime-cedar-bridge-") as td:
            out = subprocess.check_output(
                ["bash", str(BRIDGE_DIR / "run_bridge.sh"), str(SLIME_BIN), td], text=True
            ).strip()
            data = json.loads(out.splitlines()[-1])
            self.assertEqual(len(data["shapes"]), 2)
            for s in data["shapes"]:
                self.assertEqual(s["slime_verify_failures"], 0, s)
                self.assertTrue(math.isfinite(s["max_abs_err"]) and s["max_abs_err"] <= 1e-5, s)

            # Negative control against compiled Slime @export verifier: planted mismatch, NaN, Inf MUST return 0!
            libs = list(Path(td).glob("**/libbridge.a")) + list(Path(td).glob("**/*.a"))
            self.assertTrue(libs, f"missing libbridge.a in {td}")
            neg_c = Path(td) / "neg_verify.c"
            neg_c.write_text(
                '#include <math.h>\n#include <stdint.h>\n#include <stdio.h>\n'
                'extern double slime_tensor_gemm_ref_f64(uint32_t r, uint32_t c, uint32_t n, uint32_t k);\n'
                'extern int32_t slime_tensor_gemm_verify_f32(uint32_t r, uint32_t c, uint32_t n, uint32_t k, float got, double tol);\n'
                'int main(void) {\n'
                '  double ref = slime_tensor_gemm_ref_f64(3, 5, 41, 53);\n'
                '  if (slime_tensor_gemm_verify_f32(3, 5, 41, 53, (float)ref, 1e-5) != 1) return 1;\n'
                '  if (slime_tensor_gemm_verify_f32(3, 5, 41, 53, (float)(ref + 0.01), 1e-5) != 0) return 2;\n'
                '  if (slime_tensor_gemm_verify_f32(3, 5, 41, 53, NAN, 1e-5) != 0) return 3;\n'
                '  if (slime_tensor_gemm_verify_f32(3, 5, 41, 53, INFINITY, 1e-5) != 0) return 4;\n'
                '  if (slime_tensor_gemm_verify_f32(3, 5, 41, 53, (float)ref, NAN) != 0) return 5;\n'
                '  return 0;\n}\n',
                encoding="utf-8",
            )
            neg_bin = Path(td) / "neg_verify"
            subprocess.run(
                ["/usr/bin/clang", "-O2", "-Wall", "-Wextra", "-Werror", str(neg_c), str(libs[0]), "-lm", "-o", str(neg_bin)],
                check=True,
            )
            r = subprocess.run([str(neg_bin)], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, f"verifier negative control failed with rc={r.returncode}")


if __name__ == "__main__":
    unittest.main()
