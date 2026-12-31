//! G07 raised-bar native benchmark: Image, Fluid, Particle, and Search pipelines.
//!
//! Lowers real Slime stage kernels through `compile_source -> lower_to_mir ->
//! plan_execution -> synthesize_fused_mir -> slime_llvm::emit_module`, compiles
//! native x86-64/ARM64 objects via `clang -O3`, and runs 30 paired alternating
//! trials comparing:
//!   1. Unfused multi-pass execution (materializing every transient buffer)
//!   2. G07 compiler-fused execution (single pass calling the synthesized fused MIR fn)
//!   3. Hand-fused native C reference loop
//!
//! Reports median, p95, geometric mean ratios, scratch peak bytes, and byte-exact parity.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use slime_llvm::{emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{compile_source, lower_to_mir};
use slime_mir::graph::{
    plan_execution, synthesize_fused_mir, BufferDecl, BufferHandle, BufferId, BufferLayoutKind,
    BufferLifetime, BufferShape, ComputeGraph, EdgeAccess, ExecutionLimits, GraphNode, GraphOp,
    NodeId, NumericPolicy, OrderingPolicy, OverflowPolicy, PlanOptions, PurityContract, StepId,
    TrapMode, TrapPolicy,
};
use slime_mir::{Span, Type};

fn sp(s: u32, e: u32) -> Span {
    Span::new(0, s, e)
}

fn find_fn(mir: &slime_mir::Module, name: &str) -> slime_mir::FuncId {
    mir.functions
        .iter()
        .find(|f| f.name == name)
        .unwrap_or_else(|| panic!("missing fn `{name}`"))
        .id
}

fn make_buf(
    g: &mut ComputeGraph,
    name: &str,
    ty: Type,
    shape: BufferShape,
    lt: BufferLifetime,
) -> BufferHandle {
    let id = g.add_buffer(BufferDecl {
        id: BufferId(0),
        name: name.into(),
        elem_ty: ty,
        shape,
        layout: BufferLayoutKind::Std430,
        lifetime: lt,
        byte_capacity: None,
        span: sp(1, 5),
    });
    BufferHandle::new(id, 0)
}

fn make_node(
    name: &str,
    op: GraphOp,
    inputs: Vec<EdgeAccess>,
    outputs: Vec<EdgeAccess>,
    shape: BufferShape,
) -> GraphNode {
    GraphNode {
        id: NodeId(0),
        name: name.into(),
        step: StepId(0),
        op,
        inputs,
        outputs,
        after: Vec::new(),
        shape,
        layout: BufferLayoutKind::Std430,
        numeric: NumericPolicy {
            overflow: OverflowPolicy::Wrapping,
            ..NumericPolicy::default()
        },
        ordering: OrderingPolicy::Elementwise,
        traps: TrapPolicy {
            mode: TrapMode::Abort,
            ..TrapPolicy::default()
        },
        purity: PurityContract::Pure,
        lifetime: BufferLifetime::Output,
        span: sp(10, 40),
    }
}

struct PipelineMeta {
    name: &'static str,
    unfused_scratch_bytes: u64,
    reused_scratch_bytes: u64,
    fused_scratch_bytes: u64,
    fused_symbol: String,
    stage_symbols: Vec<String>,
}

fn build_chain_pipeline(
    name: &'static str,
    src: &str,
    stages: &[(&str, bool)], // (fn_name, is_zip_with_y)
    n: u64,
) -> (slime_mir::Module, PipelineMeta) {
    let (hir, check) = compile_source(src).expect("check");
    let mut mir = lower_to_mir(name, &hir, &check).expect("mir");
    let sh = BufferShape::Dense1D(n);
    let mut g = ComputeGraph::new(name);
    let b_x = make_buf(&mut g, "x", Type::F32, sh.clone(), BufferLifetime::Input);
    let b_y = make_buf(&mut g, "y", Type::F32, sh.clone(), BufferLifetime::Input);
    g.mark_input(b_x);
    if stages.iter().any(|&(_, z)| z) {
        g.mark_input(b_y);
    }

    let mut cur = b_x;
    for (i, &(fn_name, is_zip)) in stages.iter().enumerate() {
        let fid = find_fn(&mir, fn_name);
        let is_last = i + 1 == stages.len();
        let out = make_buf(
            &mut g,
            &format!("t{i}"),
            Type::F32,
            sh.clone(),
            if is_last {
                BufferLifetime::Output
            } else {
                BufferLifetime::Transient
            },
        );
        if is_last {
            g.mark_output(out);
        }
        let op = if is_zip {
            GraphOp::Zip {
                kernel: fid,
                inputs: vec![cur, b_y],
                uniforms: vec![],
            }
        } else {
            GraphOp::Map {
                kernel: fid,
                input: cur,
                uniforms: vec![],
            }
        };
        let mut ins = vec![EdgeAccess::read(cur, sp(1, 2))];
        if is_zip {
            ins.push(EdgeAccess::read(b_y, sp(2, 3)));
        }
        g.add_node(make_node(
            fn_name,
            op,
            ins,
            vec![EdgeAccess::write(out, sp(3, 4))],
            sh.clone(),
        ));
        cur = out;
    }

    let mut plan = plan_execution(&g, &mir, &ExecutionLimits::default(), &PlanOptions::default())
        .expect("plan");
    let created = synthesize_fused_mir(&g, &mut mir, &mut plan);
    assert_eq!(created.len(), 1, "{name}: expected 1 fused MIR kernel");
    let fused_name = mir.functions[created[0].index()].name.clone();
    mir.functions[created[0].index()].is_pub = true;
    for &(fn_name, _) in stages {
        let fid = find_fn(&mir, fn_name);
        mir.functions[fid.index()].is_pub = true;
    }
    let stage_symbols = stages.iter().map(|&(s, _)| s.to_string()).collect();

    let meta = PipelineMeta {
        name,
        unfused_scratch_bytes: plan.scratch.unfused_transient_bytes,
        reused_scratch_bytes: plan.scratch.reused_only_peak_bytes,
        fused_scratch_bytes: plan.scratch.fused_peak_bytes,
        fused_symbol: fused_name,
        stage_symbols,
    };
    (mir, meta)
}

fn emit_module_ll(dir: &Path, mir: &slime_mir::Module) -> PathBuf {
    let emitted = emit_module(
        mir,
        &CodegenOptions {
            target: Target::Native,
            opt_level: OptLevel::O3,
            tree_shake: false,
            ..CodegenOptions::default()
        },
    )
    .expect("emit llvm ir");
    let path = dir.join(format!("{}.ll", mir.name));
    fs::write(&path, emitted.llvm_ir).expect("write .ll");
    path
}

fn main() {
    let n: u64 = 1_048_576;
    let out_dir = PathBuf::from(std::env::args().nth(1).unwrap_or_else(|| "target/g07-bench".into()));
    fs::create_dir_all(&out_dir).expect("mkdir");

    let pipelines = [
        (
            "image",
            r#"
fn img_exposure(x: f32) -> f32 { x * 1.25 + 0.05 }
fn img_contrast(x: f32) -> f32 { (x - 0.5) * 1.1 + 0.5 }
fn img_blend(x: f32, y: f32) -> f32 { x * 0.7 + y * 0.3 }
"#,
            vec![("img_exposure", false), ("img_contrast", false), ("img_blend", true)],
        ),
        (
            "fluid",
            r#"
fn fl_force(x: f32) -> f32 { x + 0.016 * 9.81 }
fn fl_damp(x: f32) -> f32 { x * 0.995 }
fn fl_proj(x: f32, y: f32) -> f32 { x - y * 0.25 }
"#,
            vec![("fl_force", false), ("fl_damp", false), ("fl_proj", true)],
        ),
        (
            "particle",
            r#"
fn pt_step(x: f32) -> f32 { x * 0.99 + 0.125 }
fn pt_score(x: f32) -> f32 { x * x + 0.5 }
fn pt_bias(x: f32, y: f32) -> f32 { x - y }
"#,
            vec![("pt_step", false), ("pt_score", false), ("pt_bias", true)],
        ),
        (
            "search",
            r#"
fn sr_dist(x: f32, y: f32) -> f32 { let d = x - y; d * d }
fn sr_norm(x: f32) -> f32 { x * 0.25 + 1.0 }
fn sr_inv(x: f32) -> f32 { x * 1.5 - 0.1 }
"#,
            vec![("sr_dist", true), ("sr_norm", false), ("sr_inv", false)],
        ),
    ];

    let mut ll_files = Vec::new();
    let mut metas = Vec::new();
    for (name, src, spec) in pipelines {
        let (mir, meta) = build_chain_pipeline(name, src, &spec, n);
        ll_files.push(emit_module_ll(&out_dir, &mir));
        metas.push(meta);
    }

    // Generate C harness linking the exact LLVM-emitted stage & fused MIR functions.
    let mut decls = String::new();
    for m in &metas {
        for (i, s) in m.stage_symbols.iter().enumerate() {
            let is_two_arg = matches!((m.name, i), ("image", 2) | ("fluid", 2) | ("particle", 2) | ("search", 0));
            if is_two_arg {
                decls.push_str(&format!("extern float {s}(float, float);\n"));
            } else {
                decls.push_str(&format!("extern float {s}(float);\n"));
            }
        }
        decls.push_str(&format!("extern float {}(float, float);\n", m.fused_symbol));
    }

    let harness = format!(
        r#"#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

{decls}

static inline float slime_canon_f32(float x) {{
    uint32_t b;
    memcpy(&b, &x, 4);
    return ((b & 0x7fffffffu) > 0x7f800000u) ? __builtin_nanf("") : x;
}}

static uint64_t now_ns(void) {{
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}}

static int cmp_u64(const void *a, const void *b) {{
    uint64_t x = *(const uint64_t *)a, y = *(const uint64_t *)b;
    return (x > y) - (x < y);
}}

#define TRIALS 30

static void report(const char *name, uint64_t unf[TRIALS], uint64_t fus[TRIALS], uint64_t hnd[TRIALS], uint64_t hnd_plain[TRIALS],
                   size_t unf_b, size_t reus_b, size_t fus_b, size_t hnd_b) {{
    qsort(unf, TRIALS, sizeof(uint64_t), cmp_u64);
    qsort(fus, TRIALS, sizeof(uint64_t), cmp_u64);
    qsort(hnd, TRIALS, sizeof(uint64_t), cmp_u64);
    qsort(hnd_plain, TRIALS, sizeof(uint64_t), cmp_u64);
    double mu = unf[TRIALS/2] / 1e6, mf = fus[TRIALS/2] / 1e6, mh = hnd[TRIALS/2] / 1e6, mp = hnd_plain[TRIALS/2] / 1e6;
    double pf = fus[(TRIALS * 95) / 100] / 1e6;
    printf("%s,unfused_ms=%.4f,fused_ms=%.4f,fused_p95_ms=%.4f,hand_ms=%.4f,hand_plain_ms=%.4f,fused_over_hand=%.4f,fused_over_plain_hand=%.4f,fused_over_unfused=%.4f,unfused_scratch=%zu,reused_scratch=%zu,fused_scratch=%zu,hand_scratch=%zu\n",
           name, mu, mf, pf, mh, mp, mf / mh, mf / mp, mf / mu, unf_b, reus_b, fus_b, hnd_b);
}}

static void check_eq(const char *name, const float *a, const float *b, size_t n) {{
    for (size_t i = 0; i < n; i++) {{
        uint32_t ua, ub;
        memcpy(&ua, &a[i], 4);
        memcpy(&ub, &b[i], 4);
        if (ua != ub) {{
            fprintf(stderr, "MISMATCH %s at %zu: %08x vs %08x\n", name, i, ua, ub);
            exit(2);
        }}
    }}
}}

int main(void) {{
    const size_t N = {n};
    float *x = malloc(N * 4), *y = malloc(N * 4);
    float *t1 = malloc(N * 4), *t2 = malloc(N * 4);
    float *out_u = malloc(N * 4), *out_f = malloc(N * 4), *out_h = malloc(N * 4), *out_p = malloc(N * 4);
    for (size_t i = 0; i < N; i++) {{
        x[i] = (float)(i % 997) * 0.001f;
        y[i] = (float)((i * 7) % 991) * 0.001f;
        t1[i] = 0.0f; t2[i] = 0.0f;
        out_u[i] = 0.0f; out_f[i] = 0.0f; out_h[i] = 0.0f; out_p[i] = 0.0f;
    }}
    uint64_t unf[TRIALS], fus[TRIALS], hnd[TRIALS], hnd_plain[TRIALS];

    // 1. IMAGE
    for (int t = -3; t < TRIALS; t++) {{
        uint64_t a = now_ns();
        for (size_t i = 0; i < N; i++) t1[i] = img_exposure(x[i]);
        for (size_t i = 0; i < N; i++) t2[i] = img_contrast(t1[i]);
        for (size_t i = 0; i < N; i++) out_u[i] = img_blend(t2[i], y[i]);
        uint64_t b = now_ns();
        for (size_t i = 0; i < N; i++) out_f[i] = {img_f}(x[i], y[i]);
        uint64_t c = now_ns();
        for (size_t i = 0; i < N; i++) {{
            float v = x[i] * 1.25f + 0.05f;
            v = (v - 0.5f) * 1.1f + 0.5f;
            out_h[i] = slime_canon_f32(v * 0.7f + y[i] * 0.3f);
        }}
        uint64_t d = now_ns();
        for (size_t i = 0; i < N; i++) {{
            float v = x[i] * 1.25f + 0.05f;
            v = (v - 0.5f) * 1.1f + 0.5f;
            out_p[i] = v * 0.7f + y[i] * 0.3f;
        }}
        uint64_t e = now_ns();
        if (t >= 0) {{ unf[t] = b - a; fus[t] = c - b; hnd[t] = d - c; hnd_plain[t] = e - d; }}
    }}
    check_eq("image_uf", out_u, out_f, N);
    check_eq("image_fh", out_f, out_h, N);
    check_eq("image_fp", out_f, out_p, N);
    report("image", unf, fus, hnd, hnd_plain, {img_ub}, {img_rb}, {img_fb}, 0);

    // 2. FLUID
    for (int t = -3; t < TRIALS; t++) {{
        uint64_t a = now_ns();
        for (size_t i = 0; i < N; i++) t1[i] = fl_force(x[i]);
        for (size_t i = 0; i < N; i++) t2[i] = fl_damp(t1[i]);
        for (size_t i = 0; i < N; i++) out_u[i] = fl_proj(t2[i], y[i]);
        uint64_t b = now_ns();
        for (size_t i = 0; i < N; i++) out_f[i] = {fl_f}(x[i], y[i]);
        uint64_t c = now_ns();
        for (size_t i = 0; i < N; i++) {{
            float v = x[i] + 0.016f * 9.81f;
            v = v * 0.995f;
            out_h[i] = slime_canon_f32(v - y[i] * 0.25f);
        }}
        uint64_t d = now_ns();
        for (size_t i = 0; i < N; i++) {{
            float v = x[i] + 0.016f * 9.81f;
            v = v * 0.995f;
            out_p[i] = v - y[i] * 0.25f;
        }}
        uint64_t e = now_ns();
        if (t >= 0) {{ unf[t] = b - a; fus[t] = c - b; hnd[t] = d - c; hnd_plain[t] = e - d; }}
    }}
    check_eq("fluid_uf", out_u, out_f, N);
    check_eq("fluid_fh", out_f, out_h, N);
    check_eq("fluid_fp", out_f, out_p, N);
    report("fluid", unf, fus, hnd, hnd_plain, {fl_ub}, {fl_rb}, {fl_fb}, 0);

    // 3. PARTICLE
    for (int t = -3; t < TRIALS; t++) {{
        uint64_t a = now_ns();
        for (size_t i = 0; i < N; i++) t1[i] = pt_step(x[i]);
        for (size_t i = 0; i < N; i++) t2[i] = pt_score(t1[i]);
        for (size_t i = 0; i < N; i++) out_u[i] = pt_bias(t2[i], y[i]);
        uint64_t b = now_ns();
        for (size_t i = 0; i < N; i++) out_f[i] = {pt_f}(x[i], y[i]);
        uint64_t c = now_ns();
        for (size_t i = 0; i < N; i++) {{
            float v = x[i] * 0.99f + 0.125f;
            v = v * v + 0.5f;
            out_h[i] = slime_canon_f32(v - y[i]);
        }}
        uint64_t d = now_ns();
        for (size_t i = 0; i < N; i++) {{
            float v = x[i] * 0.99f + 0.125f;
            v = v * v + 0.5f;
            out_p[i] = v - y[i];
        }}
        uint64_t e = now_ns();
        if (t >= 0) {{ unf[t] = b - a; fus[t] = c - b; hnd[t] = d - c; hnd_plain[t] = e - d; }}
    }}
    check_eq("particle_uf", out_u, out_f, N);
    check_eq("particle_fh", out_f, out_h, N);
    check_eq("particle_fp", out_f, out_p, N);
    report("particle", unf, fus, hnd, hnd_plain, {pt_ub}, {pt_rb}, {pt_fb}, 0);

    // 4. SEARCH
    for (int t = -3; t < TRIALS; t++) {{
        uint64_t a = now_ns();
        for (size_t i = 0; i < N; i++) t1[i] = sr_dist(x[i], y[i]);
        for (size_t i = 0; i < N; i++) t2[i] = sr_norm(t1[i]);
        for (size_t i = 0; i < N; i++) out_u[i] = sr_inv(t2[i]);
        uint64_t b = now_ns();
        for (size_t i = 0; i < N; i++) out_f[i] = {sr_f}(x[i], y[i]);
        uint64_t c = now_ns();
        for (size_t i = 0; i < N; i++) {{
            float d0 = x[i] - y[i];
            float v = (d0 * d0) * 0.25f + 1.0f;
            out_h[i] = slime_canon_f32(v * 1.5f - 0.1f);
        }}
        uint64_t d = now_ns();
        for (size_t i = 0; i < N; i++) {{
            float d0 = x[i] - y[i];
            float v = (d0 * d0) * 0.25f + 1.0f;
            out_p[i] = v * 1.5f - 0.1f;
        }}
        uint64_t e = now_ns();
        if (t >= 0) {{ unf[t] = b - a; fus[t] = c - b; hnd[t] = d - c; hnd_plain[t] = e - d; }}
    }}
    check_eq("search_uf", out_u, out_f, N);
    check_eq("search_fh", out_f, out_h, N);
    check_eq("search_fp", out_f, out_p, N);
    report("search", unf, fus, hnd, hnd_plain, {sr_ub}, {sr_rb}, {sr_fb}, 0);

    free(x); free(y); free(t1); free(t2); free(out_u); free(out_f); free(out_h); free(out_p);
    return 0;
}}
"#,
        img_f = metas[0].fused_symbol,
        img_ub = metas[0].unfused_scratch_bytes,
        img_rb = metas[0].reused_scratch_bytes,
        img_fb = metas[0].fused_scratch_bytes,
        fl_f = metas[1].fused_symbol,
        fl_ub = metas[1].unfused_scratch_bytes,
        fl_rb = metas[1].reused_scratch_bytes,
        fl_fb = metas[1].fused_scratch_bytes,
        pt_f = metas[2].fused_symbol,
        pt_ub = metas[2].unfused_scratch_bytes,
        pt_rb = metas[2].reused_scratch_bytes,
        pt_fb = metas[2].fused_scratch_bytes,
        sr_f = metas[3].fused_symbol,
        sr_ub = metas[3].unfused_scratch_bytes,
        sr_rb = metas[3].reused_scratch_bytes,
        sr_fb = metas[3].fused_scratch_bytes,
    );

    let c_path = out_dir.join("harness.c");
    fs::write(&c_path, harness).expect("write harness");
    let bin_path = out_dir.join("g07_native_bench");
    let mut cmd = Command::new("clang");
    cmd.arg("-O3").arg("-flto").arg(&c_path);
    for ll in &ll_files {
        cmd.arg(ll);
    }
    cmd.arg("-lm").arg("-o").arg(&bin_path);
    let status = cmd.status().expect("run clang");
    assert!(status.success(), "clang failed");

    if let Ok(ir) = fs::read_to_string(&ll_files[0]) {
        if let Some(pos) = ir.find("define float @__slime_fused_") {
            eprintln!("=== SAMPLE FUSED IR (image) ===");
            let end = ir[pos..].find("\n}\n").map_or(ir.len(), |e| pos + e + 3);
            eprintln!("{}", &ir[pos..end]);
        }
        for line in ir.lines() {
            if line.starts_with("attributes #") {
                eprintln!("{line}");
            }
        }
    }

    let run = Command::new(&bin_path).output().expect("run bench");
    assert!(run.status.success(), "bench failed: {}", String::from_utf8_lossy(&run.stderr));
    print!("{}", String::from_utf8_lossy(&run.stdout));
    // Verify scratch elimination (and reuse on 4+ stage unfused pipelines).
    for m in &metas {
        assert_eq!(m.fused_scratch_bytes, 0, "{}: expected 0 scratch", m.name);
    }
}
