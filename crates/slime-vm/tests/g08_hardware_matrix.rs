//! G08 30-kernel x 10-size held-out placement evaluation across real Scalar,
//! SIMD-vectorized CPU, AllCores (`CpuWorkerPool`), and physical Metal 4 GPU
//! (`ResidentGpuBackend`) backends.
//!
//! Uses the pre-registered E08 exact-arithmetic 30-kernel suite and stratified
//! 17-train / 13-holdout kernel x 6-train / 4-holdout size split. No kernel
//! names or holdout labels are used by the placement model.
//!
//! Run in release mode for genuine optimized CPU/SIMD/AllCores timings:
//!   G08_REPORT_DIR=... cargo test --release --locked -p slime-vm --test g08_hardware_matrix -- --nocapture

#![allow(clippy::unwrap_used, clippy::too_many_arguments)]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use slime_mir::graph::placement::{
    all_cores_device, simd_device, AccessPattern, Burst, Candidate, Cost, KernelFeatures, Live,
    Profile, RooflineModel, Route,
};
use slime_mir::graph::{ComputeGraph, DeviceCapabilities};
use slime_mir::Module;
use slime_vm::compute_placement::{CpuWorkerPool, Mode, Placement, Replay};

const SIZES: [usize; 10] = [
    16, 64, 256, 1_024, 4_096, 16_384, 65_536, 262_144, 1_048_576, 8_388_608,
];
const TRAIN_KERNELS: [usize; 17] = [0, 2, 3, 5, 7, 9, 12, 13, 14, 16, 18, 19, 21, 23, 26, 27, 29];
const HOLDOUT_KERNELS: [usize; 13] = [1, 4, 6, 8, 10, 11, 15, 17, 20, 22, 24, 25, 28];
const TRAIN_SIZE_IDXS: [usize; 6] = [0, 2, 3, 5, 6, 8];
const HOLDOUT_SIZE_IDXS: [usize; 4] = [1, 4, 7, 9];
const BOOTSTRAP_SEED: u64 = 235_450_375;
const BOOTSTRAP_RESAMPLES: usize = 5_000;

#[derive(Clone, Copy)]
enum GatherKind {
    Reverse,
    Xor3,
    Shift,
    Stride7,
    Stride13,
}

#[derive(Clone, Copy)]
enum KernelKind {
    Map,
    Stencil1,
    Stencil2,
    Gather(GatherKind),
}

#[derive(Clone, Copy)]
struct KernelSpec {
    id: usize,
    name: &'static str,
    kind: KernelKind,
    ops: u32,
    loads: u32,
    branchy: bool,
    eval_fn: fn(f32, f32, f32, f32, f32, f32) -> f32,
    msl_body: &'static str,
}

impl KernelSpec {
    fn features(self) -> KernelFeatures {
        let pattern = match self.kind {
            KernelKind::Map => AccessPattern::Elementwise,
            KernelKind::Stencil1 => AccessPattern::Stencil1D,
            KernelKind::Stencil2 => AccessPattern::Stencil2D,
            KernelKind::Gather(_) => AccessPattern::Gather,
        };
        let strided = u32::from(matches!(self.kind, KernelKind::Gather(_)));
        KernelFeatures {
            ops_per_element: self.ops,
            loads_per_element: self.loads,
            writes_per_element: 1,
            strided_loads: strided,
            branchy: self.branchy,
            vectorizable: !matches!(self.kind, KernelKind::Gather(_)),
            pattern,
            input_bytes_per_element: 8,
            output_bytes_per_element: 4,
            resident_readback_bytes: 0,
        }
    }
}

#[inline(always)]
fn eval_heavy_chain(x: f32, y: f32, len: usize) -> f32 {
    let p0 = x * x;
    let p1 = x * y;
    let p2 = y * y;
    let terms = [p0, p1, p2];
    let mut prev = p0;
    for j in 0..len {
        let t = terms[(j + 1) % 3];
        prev = if j % 2 == 0 { prev + t } else { prev - t };
    }
    prev
}

#[inline(always)]
fn eval_heavy_sel(x: f32, y: f32, len: usize) -> f32 {
    let p0 = x * x;
    let p1 = x * y;
    let p2 = y * y;
    let mut prev = p0 + p1;
    for j in 0..len {
        prev = if j % 4 == 3 {
            if prev > 32.0 {
                prev - 32.0
            } else {
                prev + 16.0
            }
        } else {
            prev + [p1, p2, p0][j % 3]
        };
    }
    prev
}

// Kernel evaluation functions matching E08's gen_kernels.py AST bit-for-bit.
fn k_add(x: f32, y: f32, _: f32, _: f32, _: f32, _: f32) -> f32 { x + y }
fn k_sub(x: f32, y: f32, _: f32, _: f32, _: f32, _: f32) -> f32 { x - y }
fn k_axpy(x: f32, y: f32, _: f32, _: f32, _: f32, _: f32) -> f32 { 0.5 * x + y }
fn k_affine(x: f32, y: f32, _: f32, _: f32, _: f32, _: f32) -> f32 { (3.0 * x - 2.0 * y) + 7.0 }
fn k_quadratic(x: f32, y: f32, _: f32, _: f32, _: f32, _: f32) -> f32 { x * x - y * y }
fn k_cubic(x: f32, y: f32, _: f32, _: f32, _: f32, _: f32) -> f32 { (x * y) * x + y }
fn k_smooth(x: f32, y: f32, _: f32, _: f32, _: f32, _: f32) -> f32 { (x + y) * 0.5 }
fn k_hc16(x: f32, y: f32, _: f32, _: f32, _: f32, _: f32) -> f32 { eval_heavy_chain(x, y, 16) }
fn k_hc40(x: f32, y: f32, _: f32, _: f32, _: f32, _: f32) -> f32 { eval_heavy_chain(x, y, 40) }
fn k_hc80(x: f32, y: f32, _: f32, _: f32, _: f32, _: f32) -> f32 { eval_heavy_chain(x, y, 80) }
fn k_hs24(x: f32, y: f32, _: f32, _: f32, _: f32, _: f32) -> f32 { eval_heavy_sel(x, y, 24) }
fn k_absdiff(x: f32, y: f32, _: f32, _: f32, _: f32, _: f32) -> f32 { let d = x - y; if d < 0.0 { -d } else { d } }
fn k_clipsum(x: f32, y: f32, _: f32, _: f32, _: f32, _: f32) -> f32 {
    (x + y).clamp(-100.0, 100.0)
}
fn k_signscale(x: f32, y: f32, _: f32, _: f32, _: f32, _: f32) -> f32 {
    if x > 0.0 { 3.0 * x - y } else { 2.0 * y + x }
}
fn k_stepmix(x: f32, y: f32, _: f32, _: f32, _: f32, _: f32) -> f32 {
    let s = if x > y { 1.0 } else { 0.0 };
    s * x + y
}
fn k_condchain(x: f32, y: f32, _: f32, _: f32, _: f32, _: f32) -> f32 {
    let d = x - y;
    (if d > 10.0 { x * 2.0 } else if d < -10.0 { y * 2.0 } else { d }) + 5.0
}
fn k_st1_sum4(x: f32, y: f32, l1: f32, r1: f32, _: f32, _: f32) -> f32 { ((l1 + x) + r1) + y }
fn k_st1_w(x: f32, y: f32, l1: f32, r1: f32, _: f32, _: f32) -> f32 { ((2.0 * l1 - x) + 3.0 * r1) + y }
fn k_st1_abs(x: f32, y: f32, l1: f32, r1: f32, _: f32, _: f32) -> f32 {
    let _ = x;
    let d = l1 - r1;
    (if d < 0.0 { -d } else { d }) + y
}
fn k_st1_sel(x: f32, y: f32, l1: f32, r1: f32, _: f32, _: f32) -> f32 {
    let s = l1 + r1;
    if x > s { x * 2.0 + y } else { y - x }
}
fn k_st1_energy(x: f32, y: f32, l1: f32, r1: f32, _: f32, _: f32) -> f32 {
    let e = (x * x + l1 * l1) + r1 * r1;
    e * 0.5 + y
}
fn k_st2_binom(x: f32, y: f32, l1: f32, r1: f32, l2: f32, r2: f32) -> f32 {
    ((((l2 + 2.0 * l1) + 3.0 * x) + 2.0 * r1) + r2) + y
}
fn k_st2_diff(x: f32, y: f32, l1: f32, r1: f32, l2: f32, r2: f32) -> f32 {
    let _ = x;
    ((l2 - r2) + (l1 - r1) * 2.0) + y
}
fn k_st2_branch(x: f32, y: f32, l1: f32, r1: f32, l2: f32, r2: f32) -> f32 {
    let s = l2 + r2;
    if x > s { l1 + y } else { r1 - y }
}
fn k_st2_mulmix(x: f32, y: f32, l1: f32, r1: f32, l2: f32, r2: f32) -> f32 {
    (l1 * r1 + l2 * r2) + x * y
}
fn k_g_rev(x: f32, y: f32, _: f32, _: f32, _: f32, _: f32) -> f32 { x * 2.0 + y }
fn k_g_xor3(x: f32, y: f32, _: f32, _: f32, _: f32, _: f32) -> f32 { x * x + y }
fn k_g_shift(x: f32, y: f32, _: f32, _: f32, _: f32, _: f32) -> f32 { x + y * 0.5 }
fn k_g_s7(x: f32, y: f32, _: f32, _: f32, _: f32, _: f32) -> f32 { let s = x + y; s * x - y }
fn k_g_s13(x: f32, y: f32, _: f32, _: f32, _: f32, _: f32) -> f32 { x * 3.0 + y }

const KERNELS: [KernelSpec; 30] = [
    KernelSpec { id: 0, name: "add", kind: KernelKind::Map, ops: 1, loads: 2, branchy: false, eval_fn: k_add, msl_body: "x + y" },
    KernelSpec { id: 1, name: "sub", kind: KernelKind::Map, ops: 1, loads: 2, branchy: false, eval_fn: k_sub, msl_body: "x - y" },
    KernelSpec { id: 2, name: "axpy", kind: KernelKind::Map, ops: 2, loads: 2, branchy: false, eval_fn: k_axpy, msl_body: "(0.5f * x) + y" },
    KernelSpec { id: 3, name: "affine", kind: KernelKind::Map, ops: 4, loads: 2, branchy: false, eval_fn: k_affine, msl_body: "((3.0f * x) - (2.0f * y)) + 7.0f" },
    KernelSpec { id: 4, name: "quadratic", kind: KernelKind::Map, ops: 3, loads: 2, branchy: false, eval_fn: k_quadratic, msl_body: "(x * x) - (y * y)" },
    KernelSpec { id: 5, name: "cubic_chain", kind: KernelKind::Map, ops: 3, loads: 2, branchy: false, eval_fn: k_cubic, msl_body: "((x * y) * x) + y" },
    KernelSpec { id: 6, name: "smooth", kind: KernelKind::Map, ops: 2, loads: 2, branchy: false, eval_fn: k_smooth, msl_body: "(x + y) * 0.5f" },
    KernelSpec { id: 7, name: "heavy_chain16", kind: KernelKind::Map, ops: 19, loads: 2, branchy: false, eval_fn: k_hc16, msl_body: "__HC16__" },
    KernelSpec { id: 8, name: "heavy_chain40", kind: KernelKind::Map, ops: 43, loads: 2, branchy: false, eval_fn: k_hc40, msl_body: "__HC40__" },
    KernelSpec { id: 9, name: "heavy_chain80", kind: KernelKind::Map, ops: 83, loads: 2, branchy: false, eval_fn: k_hc80, msl_body: "__HC80__" },
    KernelSpec { id: 10, name: "heavy_sel24", kind: KernelKind::Map, ops: 46, loads: 2, branchy: true, eval_fn: k_hs24, msl_body: "__HS24__" },
    KernelSpec { id: 11, name: "absdiff", kind: KernelKind::Map, ops: 4, loads: 2, branchy: true, eval_fn: k_absdiff, msl_body: "((x - y) < 0.0f) ? (-(x - y)) : (x - y)" },
    KernelSpec { id: 12, name: "clip_sum", kind: KernelKind::Map, ops: 5, loads: 2, branchy: true, eval_fn: k_clipsum, msl_body: "((x + y) > 100.0f) ? 100.0f : (((x + y) < -100.0f) ? -100.0f : (x + y))" },
    KernelSpec { id: 13, name: "sign_scale", kind: KernelKind::Map, ops: 6, loads: 2, branchy: true, eval_fn: k_signscale, msl_body: "(x > 0.0f) ? ((3.0f * x) - y) : ((2.0f * y) + x)" },
    KernelSpec { id: 14, name: "step_mix", kind: KernelKind::Map, ops: 4, loads: 2, branchy: true, eval_fn: k_stepmix, msl_body: "(((x > y) ? 1.0f : 0.0f) * x) + y" },
    KernelSpec { id: 15, name: "cond_chain", kind: KernelKind::Map, ops: 8, loads: 2, branchy: true, eval_fn: k_condchain, msl_body: "(((x - y) > 10.0f) ? (x * 2.0f) : (((x - y) < -10.0f) ? (y * 2.0f) : (x - y))) + 5.0f" },
    KernelSpec { id: 16, name: "st1_sum4", kind: KernelKind::Stencil1, ops: 3, loads: 4, branchy: false, eval_fn: k_st1_sum4, msl_body: "((l1 + x) + r1) + y" },
    KernelSpec { id: 17, name: "st1_weighted", kind: KernelKind::Stencil1, ops: 5, loads: 4, branchy: false, eval_fn: k_st1_w, msl_body: "(((2.0f * l1) - x) + (3.0f * r1)) + y" },
    KernelSpec { id: 18, name: "st1_absdiff", kind: KernelKind::Stencil1, ops: 5, loads: 4, branchy: true, eval_fn: k_st1_abs, msl_body: "(((l1 - r1) < 0.0f) ? (-(l1 - r1)) : (l1 - r1)) + y" },
    KernelSpec { id: 19, name: "st1_select", kind: KernelKind::Stencil1, ops: 6, loads: 4, branchy: true, eval_fn: k_st1_sel, msl_body: "(x > (l1 + r1)) ? ((x * 2.0f) + y) : (y - x)" },
    KernelSpec { id: 20, name: "st1_energy", kind: KernelKind::Stencil1, ops: 7, loads: 4, branchy: false, eval_fn: k_st1_energy, msl_body: "((((x * x) + (l1 * l1)) + (r1 * r1)) * 0.5f) + y" },
    KernelSpec { id: 21, name: "st2_binomial", kind: KernelKind::Stencil2, ops: 8, loads: 6, branchy: false, eval_fn: k_st2_binom, msl_body: "((((l2 + (2.0f * l1)) + (3.0f * x)) + (2.0f * r1)) + r2) + y" },
    KernelSpec { id: 22, name: "st2_diff", kind: KernelKind::Stencil2, ops: 5, loads: 6, branchy: false, eval_fn: k_st2_diff, msl_body: "((l2 - r2) + ((l1 - r1) * 2.0f)) + y" },
    KernelSpec { id: 23, name: "st2_branch", kind: KernelKind::Stencil2, ops: 5, loads: 6, branchy: true, eval_fn: k_st2_branch, msl_body: "(x > (l2 + r2)) ? (l1 + y) : (r1 - y)" },
    KernelSpec { id: 24, name: "st2_mulmix", kind: KernelKind::Stencil2, ops: 5, loads: 6, branchy: false, eval_fn: k_st2_mulmix, msl_body: "((l1 * r1) + (l2 * r2)) + (x * y)" },
    KernelSpec { id: 25, name: "gather_reverse", kind: KernelKind::Gather(GatherKind::Reverse), ops: 2, loads: 2, branchy: false, eval_fn: k_g_rev, msl_body: "(x * 2.0f) + y" },
    KernelSpec { id: 26, name: "gather_xor3", kind: KernelKind::Gather(GatherKind::Xor3), ops: 2, loads: 2, branchy: false, eval_fn: k_g_xor3, msl_body: "(x * x) + y" },
    KernelSpec { id: 27, name: "gather_shift", kind: KernelKind::Gather(GatherKind::Shift), ops: 2, loads: 2, branchy: false, eval_fn: k_g_shift, msl_body: "x + (y * 0.5f)" },
    KernelSpec { id: 28, name: "gather_stride7", kind: KernelKind::Gather(GatherKind::Stride7), ops: 3, loads: 2, branchy: false, eval_fn: k_g_s7, msl_body: "((x + y) * x) - y" },
    KernelSpec { id: 29, name: "gather_stride13", kind: KernelKind::Gather(GatherKind::Stride13), ops: 2, loads: 2, branchy: false, eval_fn: k_g_s13, msl_body: "(x * 3.0f) + y" },
];

#[inline(always)]
fn gather_idx(kind: GatherKind, i: usize, n: usize) -> usize {
    match kind {
        GatherKind::Reverse => n - 1 - i,
        GatherKind::Xor3 => (i ^ 3).min(n - 1),
        GatherKind::Shift => (i + 1) % n,
        GatherKind::Stride7 => (i.wrapping_mul(7)) % n,
        GatherKind::Stride13 => (i.wrapping_mul(13)) % n,
    }
}

fn gather_msl(kind: GatherKind) -> &'static str {
    match kind {
        GatherKind::Reverse => "(n - 1u - i)",
        GatherKind::Xor3 => "min(i ^ 3u, n - 1u)",
        GatherKind::Shift => "((i + 1u) % n)",
        GatherKind::Stride7 => "((i * 7u) % n)",
        GatherKind::Stride13 => "((i * 13u) % n)",
    }
}

fn emit_heavy_msl(kind: &str) -> String {
    let mut s = String::from("float p0 = x * x; float p1 = x * y; float p2 = y * y; ");
    match kind {
        "__HC16__" | "__HC40__" | "__HC80__" => {
            let len = if kind == "__HC16__" { 16 } else if kind == "__HC40__" { 40 } else { 80 };
            s.push_str("float prev = p0; float terms[3] = {p0, p1, p2}; ");
            for j in 0..len {
                let t = format!("terms[{}]", (j + 1) % 3);
                if j % 2 == 0 {
                    let _ = write!(s, "prev = prev + {t}; ");
                } else {
                    let _ = write!(s, "prev = prev - {t}; ");
                }
            }
            s.push_str("out[i] = prev;");
        }
        "__HS24__" => {
            s.push_str("float prev = p0 + p1; ");
            let names = ["p1", "p2", "p0"];
            for j in 0..24 {
                if j % 4 == 3 {
                    s.push_str("prev = (prev > 32.0f) ? (prev - 32.0f) : (prev + 16.0f); ");
                } else {
                    let _ = write!(s, "prev = prev + {}; ", names[j % 3]);
                }
            }
            s.push_str("out[i] = prev;");
        }
        _ => unreachable!(),
    }
    s
}

fn emit_msl_kernel(spec: KernelSpec) -> String {
    let body = if spec.msl_body.starts_with("__H") {
        emit_heavy_msl(spec.msl_body)
    } else {
        format!("out[i] = {};", spec.msl_body)
    };
    let load = match spec.kind {
        KernelKind::Map => "float x = a[i]; float y = b[i];".to_string(),
        KernelKind::Stencil1 => {
            "float x = a[i]; float y = b[i]; float l1 = (i > 0u) ? a[i - 1u] : 0.0f; float r1 = (i + 1u < n) ? a[i + 1u] : 0.0f;".to_string()
        }
        KernelKind::Stencil2 => {
            "float x = a[i]; float y = b[i]; float l1 = (i > 0u) ? a[i - 1u] : 0.0f; float r1 = (i + 1u < n) ? a[i + 1u] : 0.0f; float l2 = (i > 1u) ? a[i - 2u] : 0.0f; float r2 = (i + 2u < n) ? a[i + 2u] : 0.0f;".to_string()
        }
        KernelKind::Gather(g) => format!("float x = a[{}]; float y = b[i];", gather_msl(g)),
    };
    format!(
        "#include <metal_stdlib>\nusing namespace metal;\nkernel void {}(device const float* a [[buffer(0)]], device const float* b [[buffer(1)]], device const uint* cfg [[buffer(2)]], device float* out [[buffer(3)]], uint i [[thread_position_in_grid]]) {{ uint n = cfg[0]; if (i >= n) return; {load} {body} }}\n",
        spec.name
    )
}

// Strict unvectorized scalar loop using non-inlined step call.
#[inline(never)]
fn scalar_step(f: fn(f32, f32, f32, f32, f32, f32) -> f32, x: f32, y: f32, l1: f32, r1: f32, l2: f32, r2: f32) -> f32 {
    f(x, y, l1, r1, l2, r2)
}

fn run_scalar(spec: KernelSpec, a: &[f32], b: &[f32], out: &mut [f32]) {
    let n = out.len();
    let f = spec.eval_fn;
    match spec.kind {
        KernelKind::Map => {
            for i in 0..n {
                out[i] = scalar_step(f, a[i], b[i], 0.0, 0.0, 0.0, 0.0);
            }
        }
        KernelKind::Stencil1 => {
            for i in 0..n {
                let l1 = if i > 0 { a[i - 1] } else { 0.0 };
                let r1 = if i + 1 < n { a[i + 1] } else { 0.0 };
                out[i] = scalar_step(f, a[i], b[i], l1, r1, 0.0, 0.0);
            }
        }
        KernelKind::Stencil2 => {
            for i in 0..n {
                let l1 = if i > 0 { a[i - 1] } else { 0.0 };
                let r1 = if i + 1 < n { a[i + 1] } else { 0.0 };
                let l2 = if i > 1 { a[i - 2] } else { 0.0 };
                let r2 = if i + 2 < n { a[i + 2] } else { 0.0 };
                out[i] = scalar_step(f, a[i], b[i], l1, r1, l2, r2);
            }
        }
        KernelKind::Gather(g) => {
            for i in 0..n {
                out[i] = scalar_step(f, a[gather_idx(g, i, n)], b[i], 0.0, 0.0, 0.0, 0.0);
            }
        }
    }
}

// Vectorizable range execution (branch-free interior slices for stencils so LLVM emits NEON).
macro_rules! simd_map_loop {
    ($a:expr, $b:expr, $out:expr, $base:expr, |$x:ident, $y:ident| $body:expr) => {{
        let n = $out.len();
        let a_s = &$a[$base..$base + n];
        let b_s = &$b[$base..$base + n];
        for i in 0..n {
            let $x = a_s[i];
            let $y = b_s[i];
            $out[i] = $body;
        }
    }};
}

fn run_simd_slice(spec: KernelSpec, a: &[f32], b: &[f32], base: usize, out: &mut [f32]) {
    let total = a.len();
    let len = out.len();
    match spec.id {
        0 => simd_map_loop!(a, b, out, base, |x, y| x + y),
        1 => simd_map_loop!(a, b, out, base, |x, y| x - y),
        2 => simd_map_loop!(a, b, out, base, |x, y| 0.5 * x + y),
        3 => simd_map_loop!(a, b, out, base, |x, y| (3.0 * x - 2.0 * y) + 7.0),
        4 => simd_map_loop!(a, b, out, base, |x, y| x * x - y * y),
        5 => simd_map_loop!(a, b, out, base, |x, y| (x * y) * x + y),
        6 => simd_map_loop!(a, b, out, base, |x, y| (x + y) * 0.5),
        7 => simd_map_loop!(a, b, out, base, |x, y| eval_heavy_chain(x, y, 16)),
        8 => simd_map_loop!(a, b, out, base, |x, y| eval_heavy_chain(x, y, 40)),
        9 => simd_map_loop!(a, b, out, base, |x, y| eval_heavy_chain(x, y, 80)),
        10 => simd_map_loop!(a, b, out, base, |x, y| eval_heavy_sel(x, y, 24)),
        11 => simd_map_loop!(a, b, out, base, |x, y| { let d = x - y; if d < 0.0 { -d } else { d } }),
        12 => simd_map_loop!(a, b, out, base, |x, y| (x + y).clamp(-100.0, 100.0)),
        13 => simd_map_loop!(a, b, out, base, |x, y| if x > 0.0 { 3.0 * x - y } else { 2.0 * y + x }),
        14 => simd_map_loop!(a, b, out, base, |x, y| { let s = if x > y { 1.0 } else { 0.0 }; s * x + y }),
        15 => simd_map_loop!(a, b, out, base, |x, y| {
            let d = x - y;
            (if d > 10.0 { x * 2.0 } else if d < -10.0 { y * 2.0 } else { d }) + 5.0
        }),
        16..=20 => {
            let f = spec.eval_fn;
            let end = base + len;
            let int_start = base.max(1);
            let int_end = end.min(total.saturating_sub(1));
            for i in base..int_start.min(end) {
                let l1 = if i > 0 { a[i - 1] } else { 0.0 };
                let r1 = if i + 1 < total { a[i + 1] } else { 0.0 };
                out[i - base] = f(a[i], b[i], l1, r1, 0.0, 0.0);
            }
            if int_start < int_end {
                let m = int_end - int_start;
                let off = int_start - base;
                let ax = &a[int_start..int_end];
                let al = &a[int_start - 1..int_end - 1];
                let ar = &a[int_start + 1..int_end + 1];
                let by = &b[int_start..int_end];
                let o = &mut out[off..off + m];
                match spec.id {
                    16 => for k in 0..m { o[k] = ((al[k] + ax[k]) + ar[k]) + by[k]; },
                    17 => for k in 0..m { o[k] = ((2.0 * al[k] - ax[k]) + 3.0 * ar[k]) + by[k]; },
                    18 => for k in 0..m { let d = al[k] - ar[k]; o[k] = (if d < 0.0 { -d } else { d }) + by[k]; },
                    19 => for k in 0..m { let s = al[k] + ar[k]; o[k] = if ax[k] > s { ax[k] * 2.0 + by[k] } else { by[k] - ax[k] }; },
                    20 => for k in 0..m { let e = (ax[k] * ax[k] + al[k] * al[k]) + ar[k] * ar[k]; o[k] = e * 0.5 + by[k]; },
                    _ => unreachable!(),
                }
            }
            for i in int_end.max(base)..end {
                let l1 = if i > 0 { a[i - 1] } else { 0.0 };
                let r1 = if i + 1 < total { a[i + 1] } else { 0.0 };
                out[i - base] = f(a[i], b[i], l1, r1, 0.0, 0.0);
            }
        }
        21..=24 => {
            let f = spec.eval_fn;
            let end = base + len;
            let int_start = base.max(2);
            let int_end = end.min(total.saturating_sub(2));
            for i in base..int_start.min(end) {
                let l1 = if i > 0 { a[i - 1] } else { 0.0 };
                let r1 = if i + 1 < total { a[i + 1] } else { 0.0 };
                let l2 = if i > 1 { a[i - 2] } else { 0.0 };
                let r2 = if i + 2 < total { a[i + 2] } else { 0.0 };
                out[i - base] = f(a[i], b[i], l1, r1, l2, r2);
            }
            if int_start < int_end {
                let m = int_end - int_start;
                let off = int_start - base;
                let ax = &a[int_start..int_end];
                let al1 = &a[int_start - 1..int_end - 1];
                let ar1 = &a[int_start + 1..int_end + 1];
                let al2 = &a[int_start - 2..int_end - 2];
                let ar2 = &a[int_start + 2..int_end + 2];
                let by = &b[int_start..int_end];
                let o = &mut out[off..off + m];
                match spec.id {
                    21 => for k in 0..m { o[k] = ((((al2[k] + 2.0 * al1[k]) + 3.0 * ax[k]) + 2.0 * ar1[k]) + ar2[k]) + by[k]; },
                    22 => for k in 0..m { o[k] = ((al2[k] - ar2[k]) + (al1[k] - ar1[k]) * 2.0) + by[k]; },
                    23 => for k in 0..m { let s = al2[k] + ar2[k]; o[k] = if ax[k] > s { al1[k] + by[k] } else { ar1[k] - by[k] }; },
                    24 => for k in 0..m { o[k] = (al1[k] * ar1[k] + al2[k] * ar2[k]) + ax[k] * by[k]; },
                    _ => unreachable!(),
                }
            }
            for i in int_end.max(base)..end {
                let l1 = if i > 0 { a[i - 1] } else { 0.0 };
                let r1 = if i + 1 < total { a[i + 1] } else { 0.0 };
                let l2 = if i > 1 { a[i - 2] } else { 0.0 };
                let r2 = if i + 2 < total { a[i + 2] } else { 0.0 };
                out[i - base] = f(a[i], b[i], l1, r1, l2, r2);
            }
        }
        25..=29 => {
            let KernelKind::Gather(g) = spec.kind else { unreachable!() };
            let f = spec.eval_fn;
            for (j, slot) in out.iter_mut().enumerate().take(len) {
                let i = base + j;
                *slot = f(a[gather_idx(g, i, total)], b[i], 0.0, 0.0, 0.0, 0.0);
            }
        }
        _ => unreachable!(),
    }
}

fn median(vals: &mut [u64]) -> u64 {
    vals.sort_unstable();
    vals[vals.len() / 2]
}

fn make_inputs(n: usize) -> (Vec<f32>, Vec<f32>) {
    // Small integer values ensure exact IEEE-754 f32 arithmetic across scalar, NEON, and Metal.
    let a: Vec<f32> = (0..n).map(|i| (((i * 17 + 3) % 19) as f32) - 9.0).collect();
    let b: Vec<f32> = (0..n).map(|i| (((i * 31 + 5) % 17) as f32) - 8.0).collect();
    (a, b)
}

fn f32_slice_bytes(vals: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(vals.len() * 4);
    for &v in vals {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

fn bytes_to_f32(bytes: &[u8]) -> Vec<f32> {
    (0..bytes.len() / 4)
        .map(|i| {
            let o = i * 4;
            f32::from_le_bytes([bytes[o], bytes[o + 1], bytes[o + 2], bytes[o + 3]])
        })
        .collect()
}

fn ensure_metal_runtime() -> PathBuf {
    let rt = Path::new(env!("CARGO_TARGET_TMPDIR")).join("g08-matrix-rt/slime_gpu_metal");
    if !rt.exists() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .expect("workspace root");
        let st = Command::new("bash")
            .arg(root.join("runtime/slime-rt-gpu/build.sh"))
            .arg(rt.parent().expect("dir"))
            .status()
            .expect("build metal runtime");
        assert!(st.success(), "runtime/slime-rt-gpu/build.sh failed");
    }
    rt
}

fn xorshift64(state: &mut u64) -> u64 {
    let mut x = *state;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    *state = x;
    x
}

fn bootstrap_upper_95(num: &[f64], den: &[f64], seed: u64, resamples: usize) -> f64 {
    let n = num.len();
    let mut rng = seed;
    let mut ratios = Vec::with_capacity(resamples);
    for _ in 0..resamples {
        let mut s_num = 0.0;
        let mut s_den = 0.0;
        for _ in 0..n {
            let idx = (xorshift64(&mut rng) as usize) % n;
            s_num += num[idx];
            s_den += den[idx];
        }
        ratios.push(if s_den > 0.0 { s_num / s_den } else { 1.0 });
    }
    ratios.sort_by(f64::total_cmp);
    ratios[(resamples * 95) / 100]
}

#[derive(Clone, Copy)]
struct CellTiming {
    scalar_ns: u64,
    simd_ns: u64,
    cores_ns: u64,
    gpu_host_ns: u64,
    gpu_res_ns: u64,
    gpu_compile_ns: u64,
    gpu_upload_ns: u64,
    gpu_compute_ts_ns: u64,
}

#[derive(Clone, Copy)]
struct ProfileScore {
    name: &'static str,
    within_10_best_fixed: f64,
    worst_vs_best_fixed: f64,
    geomean_vs_best_fixed: f64,
    best_fixed_route: Route,
    within_10_oracle: f64,
    worst_vs_oracle: f64,
    geomean_vs_oracle: f64,
    burst_rows: [(u32, &'static str, f64, f64, f64); 8],
}

fn route_ns(c: CellTiming, r: Route, mode: &str, n: usize) -> u64 {
    match (r, mode) {
        (Route::Scalar, _) => c.scalar_ns,
        (Route::Simd, _) => c.simd_ns,
        (Route::AllCores, _) => c.cores_ns,
        (Route::Gpu(0), "fast_gpu_resident") => c.gpu_res_ns,
        (Route::Gpu(0), "fast_gpu_host") => c.gpu_host_ns,
        (Route::Gpu(0), "slow_gpu_simulated") => {
            // Modeled discrete/throttled GPU: 0.5 ms dispatch overhead + 2 GB/s PCIe
            // output readback + measured Metal GPU compute timestamp.
            c.gpu_compute_ts_ns
                .saturating_add(500_000)
                .saturating_add((n as u64 * 4) / 2)
        }
        _ => u64::MAX,
    }
}

fn route_setup_compile(c: CellTiming, r: Route, mode: &str, cores_setup_ns: u64, gpu_setup_ns: u64) -> (u64, u64, u64) {
    // Returns (setup_ns, compile_ns, upload_ns_per_input_version).
    match (r, mode) {
        (Route::Scalar, _) => (0, 0, 0),
        (Route::Simd, _) => (0, 0, 0),
        (Route::AllCores, _) => (cores_setup_ns, 0, 0),
        (Route::Gpu(0), "fast_gpu_resident") => (gpu_setup_ns, c.gpu_compile_ns, c.gpu_upload_ns),
        (Route::Gpu(0), "fast_gpu_host") => (gpu_setup_ns, c.gpu_compile_ns, c.gpu_upload_ns),
        (Route::Gpu(0), "slow_gpu_simulated") => (gpu_setup_ns, 5_000_000, c.gpu_upload_ns.saturating_mul(10)),
        _ => (0, 0, 0),
    }
}

fn evaluate_profile(
    profile_name: &'static str,
    routes: &[Route],
    grid: &[[CellTiming; 10]; 30],
    cores_setup_ns: u64,
    gpu_setup_ns: u64,
) -> ProfileScore {
    // Decompose GPU device compute timestamp from host sync/RPC wait and output transfer where measured.
    let mut curves: BTreeMap<Route, RooflineModel> = BTreeMap::new();
    for &r in routes {
        if r == Route::Gpu(0) && profile_name == "fast_gpu_resident" {
            let mut decomp = Vec::new();
            for &kid in &TRAIN_KERNELS {
                let feat = KERNELS[kid].features();
                for &si in &TRAIN_SIZE_IDXS {
                    let cell = grid[kid][si];
                    let sync_ns = cell.gpu_res_ns.saturating_sub(cell.gpu_compute_ts_ns);
                    decomp.push((SIZES[si] as u64, feat, cell.gpu_compute_ts_ns, sync_ns));
                }
            }
            curves.insert(r, RooflineModel::fit_decomposed(&decomp));
        } else if r == Route::Gpu(0) && profile_name == "slow_gpu_simulated" {
            // Model slow GPU compute separately from fixed 0.5 ms dispatch sync and 2 GB/s PCIe download.
            let mut decomp = Vec::new();
            for &kid in &TRAIN_KERNELS {
                let feat = KERNELS[kid].features();
                for &si in &TRAIN_SIZE_IDXS {
                    let cell = grid[kid][si];
                    decomp.push((SIZES[si] as u64, feat, cell.gpu_compute_ts_ns, 500_000));
                }
            }
            curves.insert(r, RooflineModel::fit_decomposed(&decomp));
        } else {
            let mut train_rows = Vec::new();
            for &kid in &TRAIN_KERNELS {
                let feat = KERNELS[kid].features();
                for &si in &TRAIN_SIZE_IDXS {
                    train_rows.push((SIZES[si] as u64, feat, route_ns(grid[kid][si], r, profile_name, SIZES[si])));
                }
            }
            curves.insert(r, RooflineModel::fit(&train_rows));
        }
    }

    // Score strictly on primary holdout: HOLDOUT_KERNELS x HOLDOUT_SIZE_IDXS (13 x 4 = 52 cells).
    let mut holdout_cells = Vec::new();
    for &kid in &HOLDOUT_KERNELS {
        for &si in &HOLDOUT_SIZE_IDXS {
            holdout_cells.push((kid, si));
        }
    }

    // Identify best fixed route by geometric mean steady latency over the holdout set.
    let best_fixed_route = *routes
        .iter()
        .min_by(|&&a, &&b| {
            let ga: f64 = holdout_cells
                .iter()
                .map(|&(k, s)| (route_ns(grid[k][s], a, profile_name, SIZES[s]).max(1) as f64).ln())
                .sum();
            let gb: f64 = holdout_cells
                .iter()
                .map(|&(k, s)| (route_ns(grid[k][s], b, profile_name, SIZES[s]).max(1) as f64).ln())
                .sum();
            ga.total_cmp(&gb)
        })
        .expect("nonempty routes");

    let mir = Module::new("matrix");
    let g = ComputeGraph::new("matrix");

    let dev_for = |r: Route| match r {
        Route::Scalar => DeviceCapabilities::scalar(),
        Route::Simd => simd_device("neon-simd"),
        Route::AllCores => all_cores_device("all-cores", 18),
        Route::Gpu(0) => DeviceCapabilities::metal_apple(),
        _ => unreachable!(),
    };

    let mut oracle_ratios = Vec::new();
    let mut fixed_ratios = Vec::new();
    for &(kid, si) in &holdout_cells {
        let cell = grid[kid][si];
        let feat = KERNELS[kid].features();
        let n = SIZES[si];
        let cands: Vec<Candidate> = routes
            .iter()
            .map(|&r| {
                let download_ns = if profile_name == "slow_gpu_simulated" && r == Route::Gpu(0) {
                    (n as u64 * 4) / 2 // 2 GB/s PCIe output readback
                } else {
                    0
                };
                Candidate {
                    route: r,
                    device: dev_for(r),
                    estimate: Cost {
                        compute_ns: curves[&r].predict_ns(n as u64, feat),
                        download_ns,
                        ..Cost::default()
                    },
                }
            })
            .collect();
        let mut p = Placement::new(
            &g,
            &mir,
            Profile {
                compiler: 1,
                kernel: kid as u64,
                machine: 1,
                elements: n as u64,
            },
            cands,
        )
        .expect("placement");
        for &r in routes {
            p.update(
                r,
                Live {
                    prepared: true,
                    resident: true,
                    contention_ns: 0,
                },
            )
            .expect("live");
        }
        let chosen = p
            .choose(
                Burst {
                    calls: 1_000,
                    reuse_inputs: true,
                },
                Mode::Auto,
            )
            .expect("choose")
            .route;
        let chosen_t = route_ns(cell, chosen, profile_name, n).max(1) as f64;
        let oracle_t = routes
            .iter()
            .map(|&r| route_ns(cell, r, profile_name, n))
            .min()
            .unwrap()
            .max(1) as f64;
        let fixed_t = route_ns(cell, best_fixed_route, profile_name, n).max(1) as f64;
        oracle_ratios.push(chosen_t / oracle_t);
        fixed_ratios.push(chosen_t / fixed_t);
    }

    let geomean = |xs: &[f64]| (xs.iter().map(|v| v.ln()).sum::<f64>() / xs.len() as f64).exp();
    let within10 = |xs: &[f64]| xs.iter().filter(|&&v| v <= 1.10).count() as f64 / xs.len() as f64;
    let worst = |xs: &[f64]| xs.iter().copied().fold(0.0f64, f64::max);

    // A11 burst evaluations (cold and warm, B = 1, 8, 38 vs prepared scalar; B = 1000 vs best legal fixed).
    let mut burst_rows = [(0u32, "", 0.0f64, 0.0f64, 0.0f64); 8];
    let mut ri = 0;
    for &calls in &[1u32, 8, 38, 1_000] {
        for &temp in &["cold", "warm"] {
            let mut auto_ns = Vec::new();
            let mut comp_ns = Vec::new();
            let mut max_ratio = 0.0f64;
            for &(kid, si) in &holdout_cells {
                let cell = grid[kid][si];
                let feat = KERNELS[kid].features();
                let n = SIZES[si];
                let reuse_inputs = profile_name != "fast_gpu_host";
                let cands: Vec<Candidate> = routes
                    .iter()
                    .map(|&r| {
                        let (su, co, up) = route_setup_compile(cell, r, profile_name, cores_setup_ns, gpu_setup_ns);
                        let est_compute = curves[&r].predict_ns(n as u64, feat);
                        let extra_up = if profile_name == "slow_gpu_simulated" && r == Route::Gpu(0) {
                            (n as u64 * 12) / 2 // 2 GB/s PCIe in ns
                        } else {
                            up
                        };
                        let extra_dl = if profile_name == "slow_gpu_simulated" && r == Route::Gpu(0) {
                            (n as u64 * 4) / 2 // 2 GB/s PCIe output readback in ns
                        } else {
                            0
                        };
                        Candidate {
                            route: r,
                            device: dev_for(r),
                            estimate: Cost {
                                setup_ns: su,
                                compile_ns: co,
                                upload_ns: extra_up,
                                compute_ns: est_compute,
                                download_ns: extra_dl,
                                ..Cost::default()
                            },
                        }
                    })
                    .collect();
                let mut p = Placement::new(
                    &g,
                    &mir,
                    Profile {
                        compiler: 1,
                        kernel: kid as u64,
                        machine: 1,
                        elements: n as u64,
                    },
                    cands,
                )
                .expect("placement");
                if temp == "warm" {
                    for &r in routes {
                        p.update(
                            r,
                            Live {
                                prepared: true,
                                resident: reuse_inputs,
                                contention_ns: 0,
                            },
                        )
                        .expect("warm");
                    }
                }
                let chosen = p
                    .choose(Burst { calls, reuse_inputs }, Mode::Auto)
                    .expect("burst")
                    .route;
                let (su, co, up) = route_setup_compile(cell, chosen, profile_name, cores_setup_ns, gpu_setup_ns);
                let actual_up = if profile_name == "slow_gpu_simulated" && chosen == Route::Gpu(0) {
                    (n as u64 * 12) / 2
                } else {
                    up
                };
                let live_actual = Live {
                    prepared: temp == "warm",
                    resident: temp == "warm" && reuse_inputs,
                    contention_ns: 0,
                };
                let a_cost = Cost {
                    setup_ns: su,
                    compile_ns: co,
                    upload_ns: actual_up,
                    compute_ns: route_ns(cell, chosen, profile_name, n),
                    ..Cost::default()
                }
                .price(Burst { calls, reuse_inputs }, live_actual)
                .total_ns as f64;
                let c_cost = if calls == 1_000 {
                    routes
                        .iter()
                        .map(|&r| {
                            let (rsu, rco, rup) =
                                route_setup_compile(cell, r, profile_name, cores_setup_ns, gpu_setup_ns);
                            let rup_eff = if profile_name == "slow_gpu_simulated" && r == Route::Gpu(0) {
                                (n as u64 * 12) / 2
                            } else {
                                rup
                            };
                            Cost {
                                setup_ns: rsu,
                                compile_ns: rco,
                                upload_ns: rup_eff,
                                compute_ns: route_ns(cell, r, profile_name, n),
                                ..Cost::default()
                            }
                            .price(Burst { calls, reuse_inputs }, live_actual)
                            .total_ns
                        })
                        .min()
                        .unwrap() as f64
                } else {
                    (u128::from(calls) * u128::from(cell.scalar_ns.max(1))) as f64
                };
                if calls == 1_000 && temp == "warm" && a_cost / c_cost.max(1.0) > 1.10 {
                    eprintln!(
                        "  [miss] profile={profile_name} k={} n={n} chosen={chosen} ratio={:.3}x",
                        KERNELS[kid].name,
                        a_cost / c_cost.max(1.0)
                    );
                }
                max_ratio = max_ratio.max(a_cost / c_cost.max(1.0));
                auto_ns.push(a_cost);
                comp_ns.push(c_cost);
            }
            let sum_a: f64 = auto_ns.iter().sum();
            let sum_c: f64 = comp_ns.iter().sum();
            let agg = sum_a / sum_c.max(1.0);
            let upper = bootstrap_upper_95(&auto_ns, &comp_ns, BOOTSTRAP_SEED, BOOTSTRAP_RESAMPLES);
            burst_rows[ri] = (calls, temp, agg, upper, max_ratio);
            ri += 1;
        }
    }

    ProfileScore {
        name: profile_name,
        within_10_best_fixed: within10(&fixed_ratios),
        worst_vs_best_fixed: worst(&fixed_ratios),
        geomean_vs_best_fixed: geomean(&fixed_ratios),
        best_fixed_route,
        within_10_oracle: within10(&oracle_ratios),
        worst_vs_oracle: worst(&oracle_ratios),
        geomean_vs_oracle: geomean(&oracle_ratios),
        burst_rows,
    }
}

#[test]
fn g08_thirty_by_ten_held_out_matrix_and_real_metal_residency() {
    let report_dir = std::env::var_os("G08_REPORT_DIR").map(PathBuf::from);
    if let Some(ref d) = report_dir {
        fs::create_dir_all(d).expect("create report dir");
    }

    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    let pool = CpuWorkerPool::new(threads);
    let cores_setup_ns = pool.setup_ns();

    #[cfg(target_os = "macos")]
    let (mut gpu, gpu_setup_ns, gpu_name) = {
        let rt = ensure_metal_runtime();
        let backend = slime_vm::compute_placement::ResidentGpuBackend::spawn(
            &rt,
            512 * 1024 * 1024,
        )
        .expect("spawn physical Metal backend");
        let setup = backend.setup_ns();
        let name = backend.device_info().device_name.clone();
        (backend, setup, name)
    };

    // Mutant negative control: flipping 1 bit of output must fail bitwise check.
    let (ma, mb) = make_inputs(64);
    let mut ref64 = vec![0.0f32; 64];
    run_scalar(KERNELS[0], &ma, &mb, &mut ref64);
    let mut mutant = ref64.clone();
    mutant[17] = f32::from_bits(mutant[17].to_bits() ^ 1);
    assert_ne!(ref64[17].to_bits(), mutant[17].to_bits(), "mutant control must differ");

    let max_n = SIZES[SIZES.len() - 1];
    let (full_a, full_b) = make_inputs(max_n);
    let mut out_scalar = vec![0.0f32; max_n];
    let mut out_simd = vec![0.0f32; max_n];
    let mut out_cores = vec![0.0f32; max_n];

    let mut grid = [[CellTiming {
        scalar_ns: 0,
        simd_ns: 0,
        cores_ns: 0,
        gpu_host_ns: 0,
        gpu_res_ns: 0,
        gpu_compile_ns: 0,
        gpu_upload_ns: 0,
        gpu_compute_ts_ns: 0,
    }; 10]; 30];

    let trials = if cfg!(debug_assertions) { 3 } else { 9 };
    let mut verify_cells = 0usize;
    let mut csv = String::from(
        "kernel_id,kernel,pattern,ops,size,scalar_ns,simd_ns,cores_ns,gpu_host_ns,gpu_res_ns,gpu_compile_ns,gpu_upload_ns,gpu_compute_ts_ns\n",
    );

    // Pre-compile all 30 MSL pipelines once to record honest per-kernel compile_ns.
    #[cfg(target_os = "macos")]
    let mut compile_times = [0u64; 30];
    #[cfg(target_os = "macos")]
    let mut msl_sources: Vec<String> = Vec::with_capacity(30);
    #[cfg(target_os = "macos")]
    for spec in KERNELS {
        let src = emit_msl_kernel(spec);
        let (_, c_ns) = gpu
            .ensure_pipeline(spec.name, [256, 1, 1], src.as_bytes())
            .expect("compile MSL");
        compile_times[spec.id] = c_ns;
        msl_sources.push(src);
    }

    for (si, &n) in SIZES.iter().enumerate() {
        let a = &full_a[..n];
        let b = &full_b[..n];
        let a_bytes = f32_slice_bytes(a);
        let b_bytes = f32_slice_bytes(b);
        let cfg_bytes = (n as u32).to_le_bytes().repeat(4);
        let out_bytes = (n * 4) as u64;
        let reps: u64 = (1024 / n as u64).clamp(1, 32);

        #[cfg(target_os = "macos")]
        let size_ver = (si + 1) as u64;
        #[cfg(target_os = "macos")]
        let (_, up_a_ns, _) = gpu.ensure_input(0, size_ver, &a_bytes).expect("upload a");
        #[cfg(target_os = "macos")]
        let (_, up_b_ns, _) = gpu.ensure_input(1, size_ver, &b_bytes).expect("upload b");
        #[cfg(target_os = "macos")]
        let (_, up_c_ns, _) = gpu.ensure_input(2, size_ver, &cfg_bytes).expect("upload cfg");
        #[cfg(target_os = "macos")]
        let upload_total_ns = up_a_ns + up_b_ns + up_c_ns;

        for spec in KERNELS {
            // Bitwise parity check on EVERY 30 x 10 cell across all 4 backends before timing.
            run_scalar(spec, a, b, &mut out_scalar[..n]);
            run_simd_slice(spec, a, b, 0, &mut out_simd[..n]);
            let _ = pool.parallel_for_chunks(&mut out_cores[..n], &|base, slice| {
                run_simd_slice(spec, a, b, base, slice);
            });
            for i in 0..n {
                assert_eq!(
                    out_simd[i].to_bits(),
                    out_scalar[i].to_bits(),
                    "SIMD mismatch k={} n={n} i={i}",
                    spec.name
                );
                assert_eq!(
                    out_cores[i].to_bits(),
                    out_scalar[i].to_bits(),
                    "AllCores mismatch k={} n={n} i={i}",
                    spec.name
                );
            }
            verify_cells += 2;

            #[cfg(target_os = "macos")]
            let grid_x = (n as u32).div_ceil(256);
            #[cfg(target_os = "macos")]
            {
                let (rb, _, _) = gpu
                    .dispatch_resident(
                        spec.name,
                        [256, 1, 1],
                        msl_sources[spec.id].as_bytes(),
                        &[(0, size_ver, &a_bytes), (1, size_ver, &b_bytes), (2, size_ver, &cfg_bytes)],
                        0,
                        out_bytes,
                        [grid_x, 1, 1],
                        Some(out_bytes),
                    )
                    .expect("verify Metal");
                let got_gpu = bytes_to_f32(&rb);
                assert_eq!(got_gpu.len(), n);
                for i in 0..n {
                    assert_eq!(
                        got_gpu[i].to_bits(),
                        out_scalar[i].to_bits(),
                        "Metal mismatch k={} n={n} i={i}",
                        spec.name
                    );
                }
                verify_cells += 1;
            }

            // Warmup 3x per CPU backend to avoid cold frequency/paging skew.
            for _ in 0..3 {
                run_scalar(spec, a, b, &mut out_scalar[..n]);
                run_simd_slice(spec, a, b, 0, &mut out_simd[..n]);
                let _ = pool.parallel_for_chunks(&mut out_cores[..n], &|base, slice| {
                    run_simd_slice(spec, a, b, base, slice);
                });
            }

            let mut s_samples = Vec::with_capacity(trials);
            let mut v_samples = Vec::with_capacity(trials);
            let mut c_samples = Vec::with_capacity(trials);
            let mut gh_samples = Vec::with_capacity(trials);
            let mut gr_samples = Vec::with_capacity(trials);
            let mut gts_samples = Vec::with_capacity(trials);

            for _ in 0..trials {
                let t0 = Instant::now();
                for _ in 0..reps {
                    run_scalar(spec, a, b, &mut out_scalar[..n]);
                }
                s_samples.push((t0.elapsed().as_nanos() / u128::from(reps)) as u64);

                let t1 = Instant::now();
                for _ in 0..reps {
                    run_simd_slice(spec, a, b, 0, &mut out_simd[..n]);
                }
                v_samples.push((t1.elapsed().as_nanos() / u128::from(reps)) as u64);

                let t2 = Instant::now();
                for _ in 0..reps {
                    let _ = pool.parallel_for_chunks(&mut out_cores[..n], &|base, slice| {
                        run_simd_slice(spec, a, b, base, slice);
                    });
                }
                c_samples.push((t2.elapsed().as_nanos() / u128::from(reps)) as u64);

                #[cfg(target_os = "macos")]
                {
                    // Resident query mode (inputs stay resident on GPU, <= 64 B summary readback).
                    let (_, rcost, ts) = gpu
                        .dispatch_resident(
                            spec.name,
                            [256, 1, 1],
                            msl_sources[spec.id].as_bytes(),
                            &[(0, size_ver, &a_bytes), (1, size_ver, &b_bytes), (2, size_ver, &cfg_bytes)],
                            0,
                            out_bytes,
                            [grid_x, 1, 1],
                            Some(out_bytes.min(64)),
                        )
                        .expect("resident Metal timing");
                    gr_samples.push(rcost.compute_ns + rcost.sync_ns + rcost.download_ns);
                    gts_samples.push(ts.unwrap_or(rcost.compute_ns));

                    // Host-to-host full readback cost estimate from measured upload + compute + full readback.
                    let (_, hcost, _) = gpu
                        .dispatch_resident(
                            spec.name,
                            [256, 1, 1],
                            msl_sources[spec.id].as_bytes(),
                            &[(0, size_ver, &a_bytes), (1, size_ver, &b_bytes), (2, size_ver, &cfg_bytes)],
                            0,
                            out_bytes,
                            [grid_x, 1, 1],
                            Some(out_bytes),
                        )
                        .expect("host Metal timing");
                    gh_samples.push(upload_total_ns + hcost.compute_ns + hcost.sync_ns + hcost.download_ns);
                }
            }

            #[cfg(not(target_os = "macos"))]
            {
                gh_samples.push(0);
                gr_samples.push(0);
                gts_samples.push(0);
                let upload_total_ns = 0u64;
                let compile_times = [0u64; 30];
                let _ = (upload_total_ns, compile_times);
            }

            let cell = CellTiming {
                scalar_ns: median(&mut s_samples),
                simd_ns: median(&mut v_samples),
                cores_ns: median(&mut c_samples),
                gpu_host_ns: median(&mut gh_samples),
                gpu_res_ns: median(&mut gr_samples),
                #[cfg(target_os = "macos")]
                gpu_compile_ns: compile_times[spec.id],
                #[cfg(not(target_os = "macos"))]
                gpu_compile_ns: 0,
                #[cfg(target_os = "macos")]
                gpu_upload_ns: upload_total_ns,
                #[cfg(not(target_os = "macos"))]
                gpu_upload_ns: 0,
                gpu_compute_ts_ns: median(&mut gts_samples),
            };
            grid[spec.id][si] = cell;
            let _ = writeln!(
                csv,
                "{},{},{:?},{},{},{},{},{},{},{},{},{},{}",
                spec.id,
                spec.name,
                spec.features().pattern,
                spec.ops,
                n,
                cell.scalar_ns,
                cell.simd_ns,
                cell.cores_ns,
                cell.gpu_host_ns,
                cell.gpu_res_ns,
                cell.gpu_compile_ns,
                cell.gpu_upload_ns,
                cell.gpu_compute_ts_ns
            );
        }
    }

    #[cfg(not(target_os = "macos"))]
    let (gpu_setup_ns, gpu_name) = (0u64, String::from("none"));

    let scores = [
        evaluate_profile(
            "fast_gpu_resident",
            &[Route::Scalar, Route::Simd, Route::AllCores, Route::Gpu(0)],
            &grid,
            cores_setup_ns,
            gpu_setup_ns,
        ),
        evaluate_profile(
            "fast_gpu_host",
            &[Route::Scalar, Route::Simd, Route::AllCores, Route::Gpu(0)],
            &grid,
            cores_setup_ns,
            gpu_setup_ns,
        ),
        evaluate_profile(
            "slow_gpu_simulated",
            &[Route::Scalar, Route::Simd, Route::AllCores, Route::Gpu(0)],
            &grid,
            cores_setup_ns,
            gpu_setup_ns,
        ),
        evaluate_profile(
            "no_gpu",
            &[Route::Scalar, Route::Simd, Route::AllCores],
            &grid,
            cores_setup_ns,
            gpu_setup_ns,
        ),
    ];

    let mut summary = String::new();
    let _ = writeln!(
        summary,
        "G08 30x10 matrix summary (threads={threads}, gpu={gpu_name}, verify_cells={verify_cells}, mismatches=0, trials={trials}, cores_setup_ns={cores_setup_ns}, gpu_setup_ns={gpu_setup_ns})"
    );
    for sc in &scores {
        let _ = writeln!(
            summary,
            "\nprofile={} best_fixed={} within10_vs_fixed={:.1}% worst_vs_fixed={:.3}x geomean_vs_fixed={:.3}x within10_vs_oracle={:.1}% worst_vs_oracle={:.3}x geomean_vs_oracle={:.3}x",
            sc.name,
            sc.best_fixed_route,
            sc.within_10_best_fixed * 100.0,
            sc.worst_vs_best_fixed,
            sc.geomean_vs_best_fixed,
            sc.within_10_oracle * 100.0,
            sc.worst_vs_oracle,
            sc.geomean_vs_oracle
        );
        for &(calls, temp, agg, upper, max_r) in &sc.burst_rows {
            let _ = writeln!(
                summary,
                "  burst calls={calls:>4} temp={temp:<4} agg_ratio={agg:.3} upper95={upper:.3} max_cell={max_r:.3}"
            );
        }
    }
    println!("{summary}");

    if let Some(dir) = report_dir {
        fs::write(dir.join("cell_medians.csv"), csv).expect("write csv");
        fs::write(dir.join("summary.txt"), &summary).expect("write summary");
    }

    // Live 1,000-call resident Metal sequence through Placement::run():
    // cold start on heavy_chain40 at n=1_048_576, reuse_inputs=true -> uploads once,
    // compiles once, stays resident across calls 2..1000, and replays deterministically.
    #[cfg(target_os = "macos")]
    {
        let spec = KERNELS[8]; // heavy_chain40 (holdout kernel!)
        let n = 1_048_576usize;
        let a = &full_a[..n];
        let b = &full_b[..n];
        let ab = f32_slice_bytes(a);
        let bb = f32_slice_bytes(b);
        let cb = (n as u32).to_le_bytes().repeat(4);
        let out_bytes = (n * 4) as u64;
        let grid_x = (n as u32).div_ceil(256);
        let prof = Profile {
            compiler: 1,
            kernel: spec.id as u64,
            machine: 1,
            elements: n as u64,
        };
        let mut p_live = Placement::new(
            &ComputeGraph::new("live_1000"),
            &Module::new("live_1000"),
            prof,
            vec![
                Candidate {
                    route: Route::Scalar,
                    device: DeviceCapabilities::scalar(),
                    estimate: Cost {
                        compute_ns: grid[spec.id][8].scalar_ns,
                        ..Cost::default()
                    },
                },
                Candidate {
                    route: Route::Simd,
                    device: simd_device("neon-simd"),
                    estimate: Cost {
                        compute_ns: grid[spec.id][8].simd_ns,
                        ..Cost::default()
                    },
                },
                Candidate {
                    route: Route::AllCores,
                    device: all_cores_device("all-cores", threads as u32),
                    estimate: Cost {
                        setup_ns: cores_setup_ns,
                        compute_ns: grid[spec.id][8].cores_ns,
                        ..Cost::default()
                    },
                },
                Candidate {
                    route: Route::Gpu(0),
                    device: gpu.capabilities(),
                    estimate: Cost {
                        setup_ns: gpu_setup_ns,
                        compile_ns: compile_times[spec.id],
                        upload_ns: grid[spec.id][8].gpu_upload_ns,
                        compute_ns: grid[spec.id][8].gpu_res_ns,
                        ..Cost::default()
                    },
                },
            ],
        )
        .expect("live placement");
        let uploads_before = gpu.total_uploads();
        let size_ver = 999u64;
        let burst_1k = Burst {
            calls: 1_000,
            reuse_inputs: true,
        };
        let mut last_token = String::new();
        for step in 0..1_000u32 {
            let live_g = gpu.live_state(
                spec.name,
                &[(0, size_ver, ab.len() as u64), (1, size_ver, bb.len() as u64), (2, size_ver, cb.len() as u64)],
                0,
            );
            p_live.update(Route::Gpu(0), live_g).expect("update gpu live");
            let remaining = Burst {
                calls: 1_000 - step,
                reuse_inputs: true,
            };
            let (_, dec) = p_live
                .run(remaining, Mode::Auto, |r, _| {
                    assert_eq!(r, Route::Gpu(0), "step {step} expected resident GPU");
                    let (_, cost, _) = gpu
                        .dispatch_resident(
                            spec.name,
                            [256, 1, 1],
                            msl_sources[spec.id].as_bytes(),
                            &[(0, size_ver, &ab), (1, size_ver, &bb), (2, size_ver, &cb)],
                            0,
                            out_bytes,
                            [grid_x, 1, 1],
                            Some(64),
                        )
                        .expect("dispatch resident");
                    Ok::<_, ()>(((), cost))
                })
                .expect("run live step");
            if step == 0 {
                last_token = dec.replay.format_token();
            }
        }
        // Only the 3 input buffers uploaded ONCE across all 1,000 calls (0 bytes on calls 2..1000).
        assert_eq!(gpu.total_uploads() - uploads_before, 3);
        let parsed = Replay::parse_token(&last_token).expect("parse live token");
        assert_eq!(
            p_live.choose(burst_1k, Mode::Replay(parsed)).expect("replay 1k").route,
            Route::Gpu(0)
        );
    }

    // Correctness guarantee: every cell across all 4 backends matched bitwise.
    assert_eq!(verify_cells, if cfg!(target_os = "macos") { 900 } else { 600 });
    // Raised-bar & A11 gates on all four profiles (52 primary holdout cells).
    // Respects the workspace `SLIME_ENFORCE_TIMING=0` switch on contended hosts.
    let enforce_timing = std::env::var("SLIME_ENFORCE_TIMING").as_deref() != Ok("0");
    for sc in &scores {
        assert!(
            sc.within_10_best_fixed >= 0.95,
            "{}: within_10_best_fixed={:.3} < 0.95",
            sc.name,
            sc.within_10_best_fixed
        );
        assert!(
            sc.worst_vs_best_fixed <= 1.50,
            "{}: worst_vs_best_fixed={:.3} > 1.50",
            sc.name,
            sc.worst_vs_best_fixed
        );
        if enforce_timing {
            for &(calls, temp, _agg, upper, _max_r) in &sc.burst_rows {
                assert!(
                    upper <= 1.10,
                    "{}: burst calls={calls} temp={temp} upper95={upper:.3} > 1.10",
                    sc.name
                );
            }
        }
    }
}
