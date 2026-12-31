#!/usr/bin/env python3
"""Independent cross-check oracle for G12:
1. Checks dumped holdout Metal GEMM output against independent NumPy FP64.
2. Checks packages/tensor/host.mjs explicit-route & numerical-error contracts.
3. Checks real Slime compile-fail probes for mismatched StaticMat shapes and SI units.
"""

import json
import os
import subprocess
import sys
import tempfile
import numpy as np


def check_holdout(dump_path: str) -> None:
    data = json.loads(open(dump_path).read())
    for c in data["cases"]:
        m, n, k = c["m"], c["n"], c["k"]
        lda, ldb = c["lda"], c["ldb"]
        ta, tb = bool(c["ta"]), bool(c["tb"])
        a_raw = np.array(c["a"], dtype=np.float64)
        b_raw = np.array(c["b"], dtype=np.float64)
        rows_a, cols_a = (k, m) if ta else (m, k)
        rows_b, cols_b = (n, k) if tb else (k, n)
        a = a_raw.reshape(rows_a, lda)[:, :cols_a]
        b = b_raw.reshape(rows_b, ldb)[:, :cols_b]
        if ta:
            a = a.T
        if tb:
            b = b.T
        c0 = np.array(c["c0"], dtype=np.float64).reshape(m, n)
        ref = c["alpha"] * (a @ b) + c["beta"] * c0
        got = np.array(c["metal"], dtype=np.float64).reshape(m, n)
        diff = np.abs(got - ref)
        max_abs = float(diff.max())
        l2_rel = float(np.linalg.norm(got - ref) / max(np.linalg.norm(ref), 1e-12))
        print(f"numpy_holdout[{c['name']}]: max_abs={max_abs:.3e} l2_rel={l2_rel:.3e}")
        assert np.isfinite(got).all(), f"non-finite output in {c['name']}"
        assert max_abs < 1e-5 and l2_rel < 1e-5, f"holdout error too high: {max_abs}, {l2_rel}"


def check_host_mjs(repo_root: str) -> None:
    host_path = os.path.join(repo_root, "packages", "tensor", "host.mjs")
    script = f"""
import assert from "node:assert/strict";
import {{ planTensorNode, compareNumericalError, scalarGemmF64 }} from {json.dumps("file://" + host_path)};

const exact = planTensorNode({{
  id: 1, op: "gemm", batch: 1, m: 1024, n: 1024, k: 1024,
  elemBytes: 4, resident: false, policy: "exact_bits", requestedRoute: "auto"
}}, {{ metal: true, accelerate: true, mps: true, simd: true }});
assert.equal(exact.selectedRoute, "scalar");
assert.equal(exact.movement.uploadBytes, 0);

assert.throws(() => planTensorNode({{
  id: 2, op: "gemm", batch: 1, m: 512, n: 512, k: 512,
  elemBytes: 4, resident: false, policy: "f32_strict", requestedRoute: "vendor_mps"
}}, {{ metal: true, accelerate: true, mps: false, simd: true }}), /E_ROUTE_UNAVAILABLE/);

assert.throws(() => planTensorNode({{
  id: 3, op: "gemm", batch: 1, m: 512, n: 512, k: 512,
  elemBytes: 8, resident: false, policy: "f64_ref", requestedRoute: "gpu_metal"
}}, {{ metal: true, accelerate: true, mps: true, simd: true }}), /E_INVALID_PRECISION/);

const res = planTensorNode({{
  id: 4, op: "gemm", batch: 1, m: 1024, n: 1024, k: 1024,
  elemBytes: 4, resident: true, policy: "f32_compensated", requestedRoute: "auto"
}}, {{ metal: true, accelerate: true, mps: true, simd: true }});
assert.equal(res.selectedRoute, "gpu_metal");
assert.equal(res.movement.uploadBytes, 0);
assert.equal(res.movement.readbackBytes, 0);

const a = new Float64Array([1, 2, 99, 3, 4, 99]); // 2x2 sliced lda=3
const b = new Float64Array([5, 6, 99, 7, 8, 99]); // 2x2 transposed B lda=3 => [[5,7],[6,8]]
const c = scalarGemmF64(a, b, 2, 2, 2, {{ transB: true, lda: 3, ldb: 3, alpha: 2, beta: 0 }});
assert.deepEqual([...c], [34, 46, 78, 106]);

const errOk = compareNumericalError([1.0, 2.0], [1.0, 2.0], "exact_bits");
assert.equal(errOk.withinPolicy, true);
const errBad = compareNumericalError([1.0, 2.0 + 1e-12], [1.0, 2.0], "exact_bits");
assert.equal(errBad.withinPolicy, false);
console.log("host_mjs_contracts: ok");
"""
    subprocess.run(["node", "--input-type=module", "-e", script], check=True)


def check_compile_fail_probes(slime_bin: str, repo_root: str) -> None:
    tensor_dir = os.path.join(repo_root, "packages", "tensor")
    probes = [
        (
            "shape_mismatch_static_matmul",
            """
use tensor.layout.{StaticMat, static_matmul}
pub fn bad() -> StaticMat<2usize, 2usize> {
    let a = StaticMat.from_rows([[1.0f64, 2.0f64, 3.0f64], [4.0f64, 5.0f64, 6.0f64]])
    let b = StaticMat.from_rows([[1.0f64, 2.0f64], [3.0f64, 4.0f64]])
    static_matmul(a, b)
}
""",
        ),
        (
            "unit_mismatch_meters_plus_seconds",
            """
use tensor.units.{meters, seconds, add_m, Meters}
pub fn bad() -> Meters {
    add_m(meters(3.0f64), seconds(2.0f64))
}
""",
        ),
    ]
    for name, src in probes:
        with tempfile.TemporaryDirectory() as td:
            with open(os.path.join(td, "slime.toml"), "w") as f:
                f.write(
                    f'[package]\nname = "probe"\nversion = "0.1.0"\nedition = "2026"\n\n'
                    f'[lib]\npath = "lib.slime"\n\n[dependencies]\n'
                    f'tensor = {{ path = {json.dumps(tensor_dir)}, capabilities = [] }}\n'
                )
            with open(os.path.join(td, "lib.slime"), "w") as f:
                f.write(src)
            proc = subprocess.run([slime_bin, "check", td], capture_output=True, text=True)
            assert proc.returncode != 0, f"expected compile failure for {name}, got 0!\n{proc.stdout}\n{proc.stderr}"
            print(f"compile_fail_probe[{name}]: rejected as expected (exit={proc.returncode})")


def main() -> None:
    if len(sys.argv) != 4:
        print("usage: verify_independent.py <dump_json> <slime_bin> <repo_root>", file=sys.stderr)
        sys.exit(2)
    check_holdout(sys.argv[1])
    check_host_mjs(sys.argv[3])
    check_compile_fail_probes(sys.argv[2], sys.argv[3])
    print("verify_independent: ALL CHECKS PASSED")


if __name__ == "__main__":
    main()
