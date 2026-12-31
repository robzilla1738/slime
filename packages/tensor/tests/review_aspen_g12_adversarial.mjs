// Blind adversarial review tests for G12 (`packages/tensor` + `host.mjs`).
// Exercises route/precision refusal controls, numerical error reporting,
// odd transposed/sliced GEMM parity, compile-fail shape/unit probes, and
// pure-Slime layout/CSR/solver/stability/transform/unit runtime edge cases.

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

import {
  compareNumericalError,
  planTensorNode,
  scalarGemmF64,
} from "../host.mjs";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const PKG_DIR = path.resolve(__dirname, "..");
const REPO_ROOT = path.resolve(PKG_DIR, "..", "..");
const SLIME_BIN =
  process.env.SLIME_BIN || path.join(REPO_ROOT, "target", "debug", "slime");

const ALL_CAPS = { metal: true, accelerate: true, mps: true, simd: true };
const NO_CAPS = { metal: false, accelerate: false, mps: false, simd: false };

function baseNode(overrides = {}) {
  return {
    id: 1,
    op: "gemm",
    batch: 1,
    m: 64,
    n: 64,
    k: 64,
    elemBytes: 4,
    resident: false,
    policy: "f32_strict",
    requestedRoute: "auto",
    ...overrides,
  };
}

function testHostRoutingAndRefusals() {
  // 1. ExactBits always stays scalar even when all accelerators are enabled.
  const exactPlan = planTensorNode(baseNode({ policy: "exact_bits" }), ALL_CAPS);
  assert.equal(exactPlan.schema, "slime.tensor.graph.v1");
  assert.equal(exactPlan.selectedRoute, "scalar");

  // 2. Explicit f64_ref on Metal/MPS must throw (no silent fallback);
  //    note: graph.slime:186 documents that explicit routes override exact_bits auto-routing.
  const exactOverride = planTensorNode(baseNode({ policy: "exact_bits", requestedRoute: "vendor_mps" }), ALL_CAPS);
  assert.equal(exactOverride.selectedRoute, "vendor_mps");
  assert.throws(
    () => planTensorNode(baseNode({ elemBytes: 8, policy: "f64_ref", requestedRoute: "gpu_metal" }), ALL_CAPS),
    /E_INVALID_PRECISION|f64|FP64/i,
  );
  assert.throws(
    () => planTensorNode(baseNode({ elemBytes: 8, policy: "f64_ref", requestedRoute: "vendor_mps" }), ALL_CAPS),
    /E_INVALID_PRECISION|f64|FP64/i,
  );

  // 3. Explicit unavailable route must fail closed (no silent fallback to scalar).
  for (const [route, cap] of [
    ["vendor_mps", "mps"],
    ["vendor_accelerate", "accelerate"],
    ["gpu_metal", "metal"],
    ["simd", "simd"],
  ]) {
    assert.throws(
      () => planTensorNode(baseNode({ requestedRoute: route }), { ...ALL_CAPS, [cap]: false }),
      /E_ROUTE_UNAVAILABLE|unavailable/i,
      `expected ${route} to fail when ${cap}=false`,
    );
  }

  // 4. Auto with no accelerators falls back only under auto to scalar.
  assert.equal(planTensorNode(baseNode(), NO_CAPS).selectedRoute, "scalar");

  // 5. Resident=true reports zero upload and readback bytes; cold reports > 0.
  const resPlan = planTensorNode(baseNode({ resident: true, requestedRoute: "gpu_metal" }), ALL_CAPS);
  assert.equal(resPlan.movement.uploadBytes, 0);
  assert.equal(resPlan.movement.readbackBytes, 0);
  const coldPlan = planTensorNode(baseNode({ resident: false, requestedRoute: "gpu_metal" }), ALL_CAPS);
  assert.ok(coldPlan.movement.uploadBytes > 0);
  assert.ok(coldPlan.movement.readbackBytes > 0);

  // 6. Malformed routes, policies, element sizes, and dimensions must throw.
  for (const bad of [
    { requestedRoute: "cuda_cublas" },
    { policy: "fast_approx" },
    { elemBytes: 2 },
    { elemBytes: 16 },
    { batch: 0 },
    { m: 0 },
    { n: -1 },
    { k: 1.5 },
    { m: Number.NaN },
    { n: Number.POSITIVE_INFINITY },
    { op: "bogus_op" },
  ]) {
    assert.throws(
      () => planTensorNode(baseNode(bad), ALL_CAPS),
      `expected planTensorNode to reject ${JSON.stringify(bad)}`,
    );
  }
}

function testHostNumericalErrorAndGemm() {
  // Non-finite inputs must always fail withinPolicy even with huge tolerances.
  const nanRep = compareNumericalError([1.0, Number.NaN], [1.0, 2.0], "within_abs_rel", 1e30, 1e30);
  assert.equal(nanRep.nonFiniteCount, 1);
  assert.equal(nanRep.withinPolicy, false);

  const infRep = compareNumericalError([Number.POSITIVE_INFINITY], [1.0], "within_abs_rel", 1e30, 1e30);
  assert.equal(infRep.nonFiniteCount, 1);
  assert.equal(infRep.withinPolicy, false);

  assert.throws(() => compareNumericalError([1.0, 2.0], [1.0], "f32_strict"));

  const exactOk = compareNumericalError([1.25, -2.5], [1.25, -2.5], "exact_bits");
  assert.equal(exactOk.withinPolicy, true);
  assert.equal(exactOk.maxAbs, 0);

  const exactBad = compareNumericalError([1.0], [1.0 + 1e-12], "exact_bits");
  assert.equal(exactBad.withinPolicy, false);

  // Odd prime transposed+sliced GEMM parity against naive triple loop.
  const m = 7, k = 13, n = 11;
  const lda = 10, ldb = 16; // transA: A stored as (k x lda); transB: B stored as (n x ldb)
  const a = new Float64Array(k * lda);
  const b = new Float64Array(n * ldb);
  for (let i = 0; i < a.length; i++) a[i] = Math.sin(i * 0.37) * 1.3;
  for (let i = 0; i < b.length; i++) b[i] = Math.cos(i * 0.29) * 0.9;
  const cInit = new Float64Array(m * n);
  for (let i = 0; i < cInit.length; i++) cInit[i] = (i - 30) * 0.05;
  const alpha = 1.7, beta = -0.4;
  const actual = scalarGemmF64(a, b, m, k, n, {
    transA: true,
    transB: true,
    lda,
    ldb,
    alpha,
    beta,
    c: cInit,
  });
  const expected = new Float64Array(m * n);
  for (let i = 0; i < m; i++) {
    for (let j = 0; j < n; j++) {
      let acc = 0.0;
      for (let p = 0; p < k; p++) {
        acc += a[p * lda + i] * b[j * ldb + p];
      }
      expected[i * n + j] = alpha * acc + beta * cInit[i * n + j];
    }
  }
  const rep = compareNumericalError(actual, expected, "f64_ref");
  assert.equal(rep.nonFiniteCount, 0);
  assert.ok(rep.maxAbs < 1e-12, `unexpected scalarGemmF64 maxAbs=${rep.maxAbs}`);
}

function writeTempPkg(dir, name, src) {
  fs.mkdirSync(path.join(dir, "src"), { recursive: true });
  fs.writeFileSync(
    path.join(dir, "slime.toml"),
    `[package]\nname = "${name}"\nedition = "2026"\n\n[dependencies]\ntensor = { path = "${PKG_DIR}" }\n`,
  );
  fs.writeFileSync(path.join(dir, "src", "lib.slime"), src);
}

function runSlime(args, cwd) {
  try {
    const out = execFileSync(SLIME_BIN, args, { cwd, encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] });
    return { status: 0, stdout: out, stderr: "" };
  } catch (err) {
    return { status: err.status ?? 1, stdout: err.stdout ?? "", stderr: err.stderr ?? "" };
  }
}

function testSlimeCompileFailAndRuntimeAdversarial() {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "slime-g12-aspen-"));
  try {
    // Compile-fail probes
    const badProbes = [
      [
        "bad_static_matmul",
        `use tensor.layout.{StaticMat, static_matmul}
pub fn run() -> StaticMat<2, 5> {
    let a: StaticMat<2, 3> = StaticMat.zeros()
    let b: StaticMat<4, 5> = StaticMat.zeros()
    static_matmul(a, b)
}
`,
      ],
      [
        "bad_units_add",
        `use tensor.units.{Meters, add_m, meters, seconds}
pub fn run() -> Meters {
    add_m(meters(1.0), seconds(2.0))
}
`,
      ],
      [
        "bad_units_vel",
        `use tensor.units.{MetersPerSec, velocity, meters, seconds}
pub fn run() -> MetersPerSec {
    velocity(seconds(2.0), meters(1.0))
}
`,
      ],
    ];
    for (const [name, src] of badProbes) {
      const pdir = path.join(tmp, name);
      writeTempPkg(pdir, name, src);
      const res = runSlime(["check", pdir, "--offline"], REPO_ROOT);
      assert.notEqual(res.status, 0, `compile-fail probe ${name} unexpectedly succeeded`);
    }

    // Runtime adversarial package covering layout, alias, CSR, solvers, stability, transforms, and units.
    const rdir = path.join(tmp, "adv_runtime");
    fs.mkdirSync(path.join(rdir, "tests"), { recursive: true });
    writeTempPkg(
      rdir,
      "adv_runtime",
      `use tensor.error.{TensorError, TensorErrorKind}
use tensor.layout.{TensorLayout, TensorF64}
use tensor.ops.{sum_neumaier_f64, l2_norm_f64, logsumexp_f64, softmax_f64, stats_welford_f64, gemm_f64}
use tensor.sparse.{CsrF64}
use tensor.solver.{solve_lu_f64, solve_cholesky_f64, solve_tri_lower_f64, solve_tri_upper_f64}
use tensor.transform.{ComplexVec, dft_1d_f64, fft_radix2_f64, fft_any_f64}
use tensor.units.{Dim, UnitF64}

fn is_err<T>(r: Result<T, TensorError>) -> bool {
    match r {
        Err(_) => true,
        Ok(_) => false,
    }
}

fn abs_f64(x: f64) -> f64 {
    if x < 0.0 { -x } else { x }
}

fn vec_u(xs: [usize]) -> Vec<usize> {
    let mut v: Vec<usize> = Vec.new()
    let mut i = 0usize
    while i < xs.len() {
        v.push(xs[i])
        i = i + 1usize
    }
    v
}

fn vec_f(xs: [f64]) -> Vec<f64> {
    let mut v: Vec<f64> = Vec.new()
    let mut i = 0usize
    while i < xs.len() {
        v.push(xs[i])
        i = i + 1usize
    }
    v
}

pub fn check_all() -> bool {
    // 1. TensorLayout & may_alias
    let bad_rank0 = TensorLayout { rank: 0usize, dims: [0usize; 4], strides: [0usize; 4], offset: 0usize, storage_len: 1usize }
    assert is_err(bad_rank0.validate())
    let bad_rank5 = TensorLayout { rank: 5usize, dims: [1usize; 4], strides: [1usize; 4], offset: 0usize, storage_len: 1usize }
    assert is_err(bad_rank5.validate())
    let overflow_lay = TensorLayout { rank: 2usize, dims: [9223372036854775808usize, 4usize, 1usize, 1usize], strides: [4usize, 1usize, 0usize, 0usize], offset: 0usize, storage_len: 100usize }
    assert is_err(overflow_lay.validate())

    let base_l = match TensorLayout.contiguous_2d(4usize, 6usize) { Ok(v) => v, Err(_) => { return false } }
    let tr_l = match base_l.transpose_last2() { Ok(v) => v, Err(_) => { return false } }
    let aliased = match base_l.may_alias(tr_l) { Ok(v) => v, Err(_) => { return false } }
    assert aliased
    let off_l = TensorLayout { rank: 2usize, dims: [2usize, 3usize, 1usize, 1usize], strides: [3usize, 1usize, 0usize, 0usize], offset: 100usize, storage_len: 106usize }
    let disjoint = match base_l.may_alias(off_l) { Ok(v) => v, Err(_) => { return false } }
    assert !disjoint
    assert is_err(base_l.slice_axis(0usize, 3usize, 3usize, 1usize))

    // 2. CSR validation rejects malformed structures
    assert is_err(CsrF64.new(2usize, 2usize, vec_u([1usize, 1usize, 1usize]), vec_u([0usize]), vec_f([1.0])))
    assert is_err(CsrF64.new(2usize, 2usize, vec_u([0usize, 2usize, 1usize]), vec_u([0usize, 1usize]), vec_f([1.0, 2.0])))
    assert is_err(CsrF64.new(2usize, 2usize, vec_u([0usize, 1usize, 1usize]), vec_u([0usize, 1usize]), vec_f([1.0, 2.0])))
    assert is_err(CsrF64.new(1usize, 3usize, vec_u([0usize, 2usize]), vec_u([2usize, 1usize]), vec_f([1.0, 2.0])))
    assert is_err(CsrF64.new(1usize, 3usize, vec_u([0usize, 2usize]), vec_u([1usize, 1usize]), vec_f([1.0, 2.0])))
    assert is_err(CsrF64.new(1usize, 2usize, vec_u([0usize, 1usize]), vec_u([2usize]), vec_f([1.0])))
    assert is_err(CsrF64.new(1usize, 2usize, vec_u([0usize, 1usize]), vec_u([0usize]), vec_f([1.0, 2.0])))
    let csr_ok = match CsrF64.new(2usize, 3usize, vec_u([0usize, 1usize, 2usize]), vec_u([0usize, 2usize]), vec_f([2.0, 3.0])) { Ok(v) => v, Err(_) => { return false } }
    assert is_err(csr_ok.spmv([1.0, 2.0]))

    // 3. Solvers reject singular, zero-diag, non-symmetric, and indefinite matrices
    let l22 = match TensorLayout.contiguous_2d(2usize, 2usize) { Ok(v) => v, Err(_) => { return false } }
    let sing = match TensorF64.from_vec(l22, vec_f([1.0, 2.0, 2.0, 4.0])) { Ok(v) => v, Err(_) => { return false } }
    assert is_err(solve_lu_f64(sing, [1.0, 2.0]))
    let zdiag = match TensorF64.from_vec(l22, vec_f([0.0, 0.0, 1.0, 1.0])) { Ok(v) => v, Err(_) => { return false } }
    assert is_err(solve_tri_lower_f64(zdiag, [1.0, 2.0]))
    let zdiag_u = match TensorF64.from_vec(l22, vec_f([1.0, 1.0, 0.0, 0.0])) { Ok(v) => v, Err(_) => { return false } }
    assert is_err(solve_tri_upper_f64(zdiag_u, [1.0, 2.0]))
    let nonsym = match TensorF64.from_vec(l22, vec_f([4.0, 1.0, 2.0, 3.0])) { Ok(v) => v, Err(_) => { return false } }
    assert is_err(solve_cholesky_f64(nonsym, [1.0, 1.0]))
    let indef = match TensorF64.from_vec(l22, vec_f([1.0, 2.0, 2.0, 1.0])) { Ok(v) => v, Err(_) => { return false } }
    assert is_err(solve_cholesky_f64(indef, [1.0, 1.0]))
    let spd = match TensorF64.from_vec(l22, vec_f([4.0, 1.0, 1.0, 3.0])) { Ok(v) => v, Err(_) => { return false } }
    let sol = match solve_cholesky_f64(spd, [5.0, 4.0]) { Ok(v) => v, Err(_) => { return false } }
    assert abs_f64(sol[0usize] - 1.0) < 1.0e-12
    assert abs_f64(sol[1usize] - 1.0) < 1.0e-12

    // 4. Numerical stability
    let s = sum_neumaier_f64([1.0e16, 1.0, 1.0, -1.0e16])
    assert abs_f64(s - 2.0) < 1.0e-12
    let nrm = l2_norm_f64([1.0e200, 1.0e200])
    assert nrm > 1.4e200 && nrm < 1.42e200
    let lse = match logsumexp_f64([1000.0, 1001.0]) { Ok(v) => v, Err(_) => { return false } }
    assert lse > 1001.31 && lse < 1001.32
    let sm = match softmax_f64([1000.0, 1001.0]) { Ok(v) => v, Err(_) => { return false } }
    assert abs_f64((sm[0usize] + sm[1usize]) - 1.0) < 1.0e-12
    let st = match stats_welford_f64([1.0e9, 1.0e9 + 1.0, 1.0e9 + 2.0]) { Ok(v) => v, Err(_) => { return false } }
    assert abs_f64(st.mean - (1.0e9 + 1.0)) < 1.0e-6
    assert abs_f64(st.variance_sample() - 1.0) < 1.0e-9

    // 5. Transforms: fft_radix2 rejects odd length, dft/fft_any agree on prime length 7
    let ref_arr = [1.0, -2.0, 0.5, 3.0, -1.0, 2.0, 0.25]
    assert is_err(fft_radix2_f64(ComplexVec.from_real(ref_arr), false))
    let dft7 = match dft_1d_f64(ComplexVec.from_real(ref_arr), false) { Ok(v) => v, Err(_) => { return false } }
    let fft7 = match fft_any_f64(ComplexVec.from_real(ref_arr), false) { Ok(v) => v, Err(_) => { return false } }
    let mut i = 0usize
    while i < 7usize {
        assert abs_f64(dft7.re[i] - fft7.re[i]) < 1.0e-11
        assert abs_f64(dft7.im[i] - fft7.im[i]) < 1.0e-11
        i = i + 1usize
    }
    let inv7 = match fft_any_f64(fft7, true) { Ok(v) => v, Err(_) => { return false } }
    let mut j = 0usize
    while j < 7usize {
        assert abs_f64(inv7.re[j] - ref_arr[j]) < 1.0e-11
        assert abs_f64(inv7.im[j]) < 1.0e-11
        j = j + 1usize
    }

    // 6. Runtime Dim mismatch rejected
    let m_u = UnitF64.new(5.0, Dim.length())
    let s_u = UnitF64.new(2.0, Dim.time())
    assert is_err(m_u.add(s_u))
    assert is_err(m_u.sub(s_u))

    // 7. GEMM shape mismatch rejected
    let l23 = match TensorLayout.contiguous_2d(2usize, 3usize) { Ok(v) => v, Err(_) => { return false } }
    let l42 = match TensorLayout.contiguous_2d(4usize, 2usize) { Ok(v) => v, Err(_) => { return false } }
    let ga = match TensorF64.from_vec(l23, vec_f([1.0, 2.0, 3.0, 4.0, 5.0, 6.0])) { Ok(v) => v, Err(_) => { return false } }
    let gb = match TensorF64.from_vec(l42, vec_f([1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0])) { Ok(v) => v, Err(_) => { return false } }
    let mut gc = match TensorF64.zeros_2d(2usize, 2usize) { Ok(v) => v, Err(_) => { return false } }
    assert is_err(gemm_f64(ga, gb, mut gc, 1.0, 0.0))
    true
}
`,
    );
    fs.writeFileSync(
      path.join(rdir, "tests", "adv_runtime_test.slime"),
      `use adv_runtime.{check_all}\ntest "g12 adversarial runtime checks" { assert check_all() }\n`,
    );
    const res = runSlime(["test", rdir, "--backend", "vm", "--offline"], REPO_ROOT);
    assert.equal(res.status, 0, `Slime runtime adversarial test failed:\nstdout:\n${res.stdout}\nstderr:\n${res.stderr}`);
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
}

testHostRoutingAndRefusals();
testHostNumericalErrorAndGemm();
testSlimeCompileFailAndRuntimeAdversarial();
console.log("G12_REVIEW_ASPEN_ADVERSARIAL_OK");
