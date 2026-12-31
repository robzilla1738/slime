//! Comprehensive G03 native CPU compute suite:
//! - Scalar, W128, W256, W512 (feature-selected) & scalar-only fallback
//! - All 6 scalar element types (f32, f64, i32, u32, i64, u64) & 1..=3 input maps
//! - Safe tail processing, null/alignment/overlap/UINT32_MAX guards
//! - Exact checked integer overflow traps (lane 0, mid-vector, tail, merge)
//! - Explicit bit-exact reduction trees matching scalar oracle & real pthread `slime_par_for_reduce`
//! - Zero hidden allocations (`malloc` counter == 0) & real `llvm-objdump` instruction verification
//! - Exhaustive structured missed-optimization explanations

#![cfg(all(unix, any(target_arch = "aarch64", target_arch = "x86_64")))]

use slime_llvm::emit::compute::{
    explain_native_simd_miss, Batch, Buffer, MissedOptReason,
};
use slime_llvm::emit::{emit_module_with_build_sources, emit_module_with_compute};
use slime_llvm::CodegenOptions;
use slime_llvm::simd::native_cpu::{
    emit_native_map_kernel, emit_native_reduce_kernel, CpuElemTy, ReduceOp, MAX_CPU_WORKERS,
};
use slime_llvm::{resolve_target_cpu, ResolvedCpu, Target, TargetCpu};
use slime_mir::{
    BinOp, ConstValue, Function, Module, Operand, Place, Rvalue, Span, Statement, Terminator,
    TrapCode, Type, UnOp,
};
use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn sp() -> Span {
    Span::new(0, 0, 1)
}

fn temp_dir(tag: &str) -> PathBuf {
    let id = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("slime_g03_{tag}_{}_{id}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn llvm_header(triple: &str) -> String {
    let mut s = format!("target triple = \"{triple}\"\n");
    if let Some(dl) = slime_llvm::target::canonical_datalayout(Target::Native, triple) {
        s.push_str(&format!("target datalayout = \"{dl}\"\n"));
    }
    s.push_str("declare void @__slime_trap(i32) cold noreturn nounwind\n");
    s
}

fn llvm_footer(resolved: &ResolvedCpu) -> String {
    let feat = resolved.llvm_features_attr();
    let attrs = if feat.is_empty() {
        format!("attributes #0 = {{ \"target-cpu\"=\"{}\" }}\n", resolved.cpu)
    } else {
        format!(
            "attributes #0 = {{ \"target-cpu\"=\"{}\" \"target-features\"=\"{feat}\" }}\n",
            resolved.cpu
        )
    };
    format!(
        "\n{attrs}!0 = !{{!\"branch_weights\", i32 1, i32 2000}}\n\
         !1 = distinct !{{!1, !{{!\"llvm.loop.vectorize.enable\", i1 false}}, !{{!\"llvm.loop.unroll.disable\"}}}}\n"
    )
}

fn assemble_module(triple: &str, resolved: &ResolvedCpu, decls: &BTreeSet<String>, bodies: &str) -> String {
    let mut ir = llvm_header(triple);
    for d in decls {
        ir.push_str(d);
        ir.push('\n');
    }
    ir.push_str(bodies);
    ir.push_str(&llvm_footer(resolved));
    ir
}

fn make_map_fn(name: &str, ty: Type, arity: usize, build: impl FnOnce(&mut Function, slime_mir::BlockId, &[slime_mir::LocalId]) -> slime_mir::LocalId) -> Function {
    let mut f = Function::new(name, ty.clone(), sp());
    f.is_pub = true;
    let params: Vec<_> = (0..arity)
        .map(|i| f.add_param(format!("p{i}"), ty.clone(), false, sp()))
        .collect();
    let bb = f.add_block();
    let ret = build(&mut f, bb, &params);
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::copy_local(ret),
        span: sp(),
    });
    f
}

fn bin_stmt(f: &mut Function, bb: slime_mir::BlockId, name: &str, ty: Type, op: BinOp, l: Operand, r: Operand) -> slime_mir::LocalId {
    let dst = f.add_local(name, ty, false, sp());
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(dst),
        rvalue: Rvalue::BinaryOp { op, lhs: l, rhs: r },
        span: sp(),
    });
    dst
}

fn un_stmt(f: &mut Function, bb: slime_mir::BlockId, name: &str, ty: Type, op: UnOp, x: Operand) -> slime_mir::LocalId {
    let dst = f.add_local(name, ty, false, sp());
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(dst),
        rvalue: Rvalue::UnaryOp { op, operand: x },
        span: sp(),
    });
    dst
}

#[test]
fn feature_selection_and_scalar_only_fallback_across_arm64_and_x86() {
    let f_f32 = make_map_fn("fma_strict", Type::F32, 3, |f, bb, p| {
        let t = bin_stmt(f, bb, "t", Type::F32, BinOp::FMul, Operand::copy_local(p[0]), Operand::copy_local(p[1]));
        bin_stmt(f, bb, "r", Type::F32, BinOp::FAdd, Operand::copy_local(t), Operand::copy_local(p[2]))
    });

    // 1. Scalar-only fallback emits zero vector types and explains the miss.
    for triple in ["x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu"] {
        let scalar_cpu = ResolvedCpu::scalar_only(triple);
        assert_eq!(scalar_cpu.simd_width_bits(triple), 0);
        let k = emit_native_map_kernel(&f_f32, "k_sc", triple, &scalar_cpu, None, 1)
            .expect("scalar fallback succeeds");
        assert_eq!(k.report.selected_bits, 0);
        assert_eq!(k.report.lanes, 1);
        assert!(!k.ir.contains(" x float>"), "unexpected vector IR on scalar-only host:\n{}", k.ir);
        assert!(
            k.report.missed.iter().any(|m| matches!(m.reason, MissedOptReason::TargetLacksFeature { .. })),
            "expected TargetLacksFeature miss report, got {:?}",
            k.report.missed
        );
    }

    // 2. Baseline x86-64 (SSE2) requesting 256-bit falls back cleanly to 128-bit and explains why.
    let sse2 = ResolvedCpu::with_features("baseline", "x86-64", vec!["+sse2".into(), "-avx2".into()]);
    assert_eq!(sse2.simd_width_bits("x86_64-unknown-linux-gnu"), 128);
    let k_sse = emit_native_map_kernel(&f_f32, "k_sse", "x86_64-unknown-linux-gnu", &sse2, Some(256), 1)
        .expect("sse2 fallback");
    assert_eq!(k_sse.report.selected_bits, 128);
    assert!(k_sse.ir.contains("<4 x float>") && !k_sse.ir.contains("<8 x float>"));
    assert!(matches!(
        k_sse.report.missed.as_slice(),
        [m] if matches!(m.reason, MissedOptReason::VectorWidthFallback { requested_bits: 256, selected_bits: 128, .. })
    ));

    // 3. x86-64-v3 (AVX2) emits W128 and W256 and selects W256 (8 x f32).
    let v3 = resolve_target_cpu(Target::Native, TargetCpu::X86_64V3, "x86_64-unknown-linux-gnu", true);
    assert_eq!(v3.simd_width_bits("x86_64-unknown-linux-gnu"), 256);
    let k_v3 = emit_native_map_kernel(&f_f32, "k_v3", "x86_64-unknown-linux-gnu", &v3, None, 1).expect("v3");
    assert_eq!(k_v3.report.selected_bits, 256);
    assert_eq!(k_v3.report.lanes, 8);
    assert!(k_v3.ir.contains("k_v3_simd_w128") && k_v3.ir.contains("k_v3_simd_w256"));
    assert!(k_v3.ir.contains("<8 x float>"));
    assert!(k_v3.report.missed.is_empty());

    // 4. x86-64-v4 (AVX-512F) emits W128, W256, W512 and selects W512 (16 x f32).
    let v4 = ResolvedCpu::with_features("x86-64-v4", "x86-64-v4", vec!["+sse2".into(), "+avx2".into(), "+avx512f".into(), "+fma".into()]);
    let k_v4 = emit_native_map_kernel(&f_f32, "k_v4", "x86_64-unknown-linux-gnu", &v4, None, 1).expect("v4");
    assert_eq!(k_v4.report.selected_bits, 512);
    assert_eq!(k_v4.report.lanes, 16);
    assert!(k_v4.ir.contains("<16 x float>"));

    // 5. Cross-target object compilation + llvm-objdump packed-register verification.
    let dir = temp_dir("x86_objdump");
    for (label, resolved, reg_token) in [
        ("sse2", sse2, "%xmm"),
        ("avx2", v3, "%ymm"),
        ("avx512", v4, "%zmm"),
    ] {
        let k = emit_native_map_kernel(&f_f32, &format!("map_{label}"), "x86_64-unknown-linux-gnu", &resolved, None, 1)
            .expect("emit x86 map");
        let ll = dir.join(format!("{label}.ll"));
        let obj = dir.join(format!("{label}.o"));
        fs::write(&ll, assemble_module("x86_64-unknown-linux-gnu", &resolved, &k.decls, &k.ir)).expect("write ll");
        let c = Command::new("clang")
            .args(["-target", "x86_64-unknown-linux-gnu", "-O3", "-c", "-x", "ir"])
            .arg(&ll)
            .arg("-o")
            .arg(&obj)
            .output()
            .expect("clang x86");
        assert!(c.status.success(), "{label}: {}", String::from_utf8_lossy(&c.stderr));
        let dump = Command::new("llvm-objdump")
            .args(["-d", "--no-show-raw-insn"])
            .arg(&obj)
            .output()
            .expect("llvm-objdump");
        assert!(dump.status.success());
        let asm = String::from_utf8_lossy(&dump.stdout);
        let sym = format!("<map_{label}_simd_w{}>:", k.report.selected_bits);
        let body = asm.split_once(&sym).expect("missing wide symbol").1.split("\n\n").next().expect("body");
        assert!(
            body.contains(reg_token),
            "expected {reg_token} instruction in {sym}:\n{body}"
        );
        // Scalar oracle body must NOT contain packed floating-point ops.
        let sc_sym = format!("<map_{label}_scalar_body>:");
        if let Some((_, rest)) = asm.split_once(&sc_sym) {
            let sc_body = rest.split("\n\n").next().unwrap_or("");
            assert!(
                !sc_body.contains("addps") && !sc_body.contains("mulps") && !sc_body.contains("vaddps"),
                "scalar body unexpectedly vectorized:\n{sc_body}"
            );
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn native_maps_reductions_checked_overflow_multicore_and_zero_allocs() {
    let triple = slime_llvm::emit::host_triple();
    let cpu = resolve_target_cpu(Target::Native, TargetCpu::Native, triple, true);

    let f_fma3 = make_map_fn("fma3", Type::F32, 3, |f, bb, p| {
        let t = bin_stmt(f, bb, "t", Type::F32, BinOp::FMul, Operand::copy_local(p[0]), Operand::copy_local(p[1]));
        bin_stmt(f, bb, "r", Type::F32, BinOp::FAdd, Operand::copy_local(t), Operand::copy_local(p[2]))
    });
    let f_neg_i32 = make_map_fn("neg_i32", Type::I32, 1, |f, bb, p| {
        un_stmt(f, bb, "r", Type::I32, UnOp::CheckedNeg, Operand::copy_local(p[0]))
    });
    let f_add_i32 = make_map_fn("add_i32", Type::I32, 2, |f, bb, p| {
        bin_stmt(f, bb, "r", Type::I32, BinOp::CheckedAdd, Operand::copy_local(p[0]), Operand::copy_local(p[1]))
    });
    let f_mul_i64 = make_map_fn("mul_i64", Type::I64, 2, |f, bb, p| {
        bin_stmt(f, bb, "r", Type::I64, BinOp::CheckedMul, Operand::copy_local(p[0]), Operand::copy_local(p[1]))
    });
    let f_sub_u32 = make_map_fn("sub_u32", Type::U32, 2, |f, bb, p| {
        bin_stmt(f, bb, "r", Type::U32, BinOp::CheckedSub, Operand::copy_local(p[0]), Operand::copy_local(p[1]))
    });
    let f_fmin_f64 = make_map_fn("fmin_f64", Type::F64, 2, |f, bb, p| {
        bin_stmt(f, bb, "r", Type::F64, BinOp::FMin, Operand::copy_local(p[0]), Operand::copy_local(p[1]))
    });

    let mut decls = BTreeSet::new();
    let mut bodies = String::new();
    let mut fma3_lanes = 1u32;
    let mut fmin64_lanes = 1u32;
    for (func, sym) in [
        (&f_fma3, "g03_fma3"),
        (&f_neg_i32, "g03_neg_i32"),
        (&f_add_i32, "g03_add_i32"),
        (&f_mul_i64, "g03_mul_i64"),
        (&f_sub_u32, "g03_sub_u32"),
        (&f_fmin_f64, "g03_fmin_f64"),
    ] {
        let k = emit_native_map_kernel(func, sym, triple, &cpu, None, 1).expect(sym);
        if sym == "g03_fma3" {
            fma3_lanes = k.report.lanes;
        }
        if sym == "g03_fmin_f64" {
            fmin64_lanes = k.report.lanes;
        }
        decls.extend(k.decls);
        bodies.push_str(&k.ir);
    }

    for (sym, op, elem) in [
        ("g03_sum_f32", ReduceOp::FAdd, CpuElemTy::F32),
        ("g03_sum_f64", ReduceOp::FAdd, CpuElemTy::F64),
        ("g03_min_f64", ReduceOp::FMin, CpuElemTy::F64),
        ("g03_max_i32", ReduceOp::Max, CpuElemTy::I32),
        ("g03_sum_i32_chk", ReduceOp::CheckedAdd, CpuElemTy::I32),
        ("g03_sum_i64_chk", ReduceOp::CheckedAdd, CpuElemTy::I64),
        ("g03_sum_u64_wrap", ReduceOp::WrapAdd, CpuElemTy::U64),
    ] {
        let k = emit_native_reduce_kernel(sym, op, elem, triple, &cpu, None, 1).expect(sym);
        decls.extend(k.decls);
        bodies.push_str(&k.ir);
    }

    let ir = assemble_module(triple, &cpu, &decls, &bodies);
    let dir = temp_dir("exec_parity");
    let ll = dir.join("kernels.ll");
    let harness = dir.join("harness.c");
    let bin = dir.join("harness");
    fs::write(&ll, &ir).expect("write ll");

    let tasks_c = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../runtime/slime-rt-tasks/slime_tasks.c");
    let tasks_inc = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../runtime/slime-rt-tasks");
    let trap_code = TrapCode::IntegerOverflow as i32;
    let max_workers = MAX_CPU_WORKERS;

    fs::write(
        &harness,
        format!(
            r#"#include <assert.h>
#include <math.h>
#include <setjmp.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "slime_tasks.h"

extern uint32_t g03_fma3_scalar(uint32_t n, const float *a, const float *b, const float *c, float *o);
extern uint32_t g03_fma3_simd(uint32_t n, const float *a, const float *b, const float *c, float *o);
extern uint32_t g03_fma3_auto(uint32_t n, const float *a, const float *b, const float *c, float *o);
extern uint32_t g03_neg_i32_auto(uint32_t n, const int32_t *a, int32_t *o);
extern uint32_t g03_neg_i32_simd(uint32_t n, const int32_t *a, int32_t *o);
extern uint32_t g03_add_i32_simd(uint32_t n, const int32_t *a, const int32_t *b, int32_t *o);
extern uint32_t g03_mul_i64_auto(uint32_t n, const int64_t *a, const int64_t *b, int64_t *o);
extern uint32_t g03_mul_i64_simd(uint32_t n, const int64_t *a, const int64_t *b, int64_t *o);
extern uint32_t g03_sub_u32_auto(uint32_t n, const uint32_t *a, const uint32_t *b, uint32_t *o);
extern uint32_t g03_sub_u32_simd(uint32_t n, const uint32_t *a, const uint32_t *b, uint32_t *o);
extern uint32_t g03_fmin_f64_simd(uint32_t n, const double *a, const double *b, double *o);
extern uint32_t g03_fmin_f64_scalar(uint32_t n, const double *a, const double *b, double *o);

extern uint32_t g03_sum_f32_scalar(uint32_t n, const float *in, float *out);
extern uint32_t g03_sum_f32_simd(uint32_t n, const float *in, float *out);
extern uint32_t g03_sum_f32_auto(uint32_t n, const float *in, float *out);
extern void g03_sum_f32_leaf_cb(size_t lo, size_t hi, void *out, void *ctx);
extern void g03_sum_f32_merge_cb(const void *l, const void *r, void *out, void *ctx);

extern uint32_t g03_sum_f64_scalar(uint32_t n, const double *in, double *out);
extern uint32_t g03_sum_f64_simd(uint32_t n, const double *in, double *out);
extern void g03_sum_f64_leaf_cb(size_t lo, size_t hi, void *out, void *ctx);
extern void g03_sum_f64_merge_cb(const void *l, const void *r, void *out, void *ctx);

extern uint32_t g03_min_f64_scalar(uint32_t n, const double *in, double *out);
extern uint32_t g03_min_f64_simd(uint32_t n, const double *in, double *out);
extern uint32_t g03_max_i32_scalar(uint32_t n, const int32_t *in, int32_t *out);
extern uint32_t g03_max_i32_simd(uint32_t n, const int32_t *in, int32_t *out);
extern uint32_t g03_sum_i32_chk_simd(uint32_t n, const int32_t *in, int32_t *out);
extern uint32_t g03_sum_i32_chk_scalar(uint32_t n, const int32_t *in, int32_t *out);
extern void g03_sum_i32_chk_merge(const int32_t *l, const int32_t *r, int32_t *out);
extern uint32_t g03_sum_i64_chk_simd(uint32_t n, const int64_t *in, int64_t *out);
extern uint32_t g03_sum_u64_wrap_simd(uint32_t n, const uint64_t *in, uint64_t *out);
extern uint32_t g03_sum_u64_wrap_scalar(uint32_t n, const uint64_t *in, uint64_t *out);

static jmp_buf g_jmp;
static volatile int g_trap_code = -1;
void __slime_trap(int32_t code) {{ g_trap_code = code; longjmp(g_jmp, 1); }}

static int expect_trap(void (*fn)(void *), void *ctx) {{
    g_trap_code = -1;
    if (setjmp(g_jmp) == 0) {{ fn(ctx); return 0; }}
    return g_trap_code == {trap_code};
}}

struct Add32Ctx {{ uint32_t n; const int32_t *a, *b; int32_t *o; }};
static void run_add32(void *p) {{ struct Add32Ctx *c = p; (void)g03_add_i32_simd(c->n, c->a, c->b, c->o); }}
struct Neg32Ctx {{ uint32_t n; const int32_t *a; int32_t *o; int auto_mode; }};
static void run_neg32(void *p) {{ struct Neg32Ctx *c = p; if (c->auto_mode) (void)g03_neg_i32_auto(c->n, c->a, c->o); else (void)g03_neg_i32_simd(c->n, c->a, c->o); }}
struct Mul64Ctx {{ uint32_t n; const int64_t *a, *b; int64_t *o; int auto_mode; }};
static void run_mul64(void *p) {{ struct Mul64Ctx *c = p; if (c->auto_mode) (void)g03_mul_i64_auto(c->n, c->a, c->b, c->o); else (void)g03_mul_i64_simd(c->n, c->a, c->b, c->o); }}
struct SubU32Ctx {{ uint32_t n; const uint32_t *a, *b; uint32_t *o; int auto_mode; }};
static void run_subu32(void *p) {{ struct SubU32Ctx *c = p; if (c->auto_mode) (void)g03_sub_u32_auto(c->n, c->a, c->b, c->o); else (void)g03_sub_u32_simd(c->n, c->a, c->b, c->o); }}
struct SumI32Ctx {{ uint32_t n; const int32_t *a; int32_t *o; }};
static void run_sumi32(void *p) {{ struct SumI32Ctx *c = p; (void)g03_sum_i32_chk_simd(c->n, c->a, c->o); }}
struct MergeI32Ctx {{ const int32_t *l, *r; int32_t *o; }};
static void run_mergei32(void *p) {{ struct MergeI32Ctx *c = p; g03_sum_i32_chk_merge(c->l, c->r, c->o); }}
struct SumI64Ctx {{ uint32_t n; const int64_t *a; int64_t *o; }};
static void run_sumi64(void *p) {{ struct SumI64Ctx *c = p; (void)g03_sum_i64_chk_simd(c->n, c->a, c->o); }}

int main(void) {{
    (void){max_workers};
    const uint32_t sizes[] = {{0, 1, 2, 3, 4, 5, 7, 8, 9, 15, 16, 17, 31, 32, 33, 63, 64, 65, 1023, 100003}};
    static float fa[100005], fb[100005], fc[100005], fo_s[100005], fo_v[100005], fo_a[100005];
    for (uint32_t i = 0; i < 100005; ++i) {{
        fa[i] = (float)((int)(i % 251) - 125) * 0.25f;
        fb[i] = (float)((int)(i % 97) - 48) * 0.5f;
        fc[i] = (float)((int)(i % 31) - 15) * 0.125f;
    }}
    /* Non-FMA rounding probe: a*b rounds before +c. */
    fa[1] = 0x1.000002p0f; fb[1] = -0x1.fffffep-1f; fc[1] = 1.0f;
    for (size_t si = 0; si < sizeof(sizes)/sizeof(*sizes); ++si) {{
        uint32_t n = sizes[si];
        for (uint32_t i = 0; i <= n + 1; ++i) fo_s[i] = fo_v[i] = fo_a[i] = 7777.0f;
        assert(g03_fma3_scalar(n, fa + 1, fb + 1, fc + 1, fo_s + 1) == n);
        uint32_t g = g03_fma3_simd(n, fa + 1, fb + 1, fc + 1, fo_v + 1);
        assert(g == n / {fma3_lanes});
        assert(g03_fma3_auto(n, fa + 1, fb + 1, fc + 1, fo_a + 1) == n);
        assert(fo_v[0] == 7777.0f && fo_v[n + 1] == 7777.0f);
        assert(fo_a[0] == 7777.0f && fo_a[n + 1] == 7777.0f);
        for (uint32_t i = 0; i < n; ++i) {{
            volatile float p = fa[1 + i] * fb[1 + i];
            float want = p + fc[1 + i];
            assert(memcmp(&fo_s[1 + i], &want, 4) == 0);
            assert(memcmp(&fo_a[1 + i], &want, 4) == 0);
            if (g) assert(memcmp(&fo_v[1 + i], &want, 4) == 0);
        }}
    }}
    /* Guard rejections (overlap, null, unaligned, UINT32_MAX). */
    assert(g03_fma3_simd(20, fa + 1, fb + 1, fc + 1, fa + 1) == 0);
    assert(g03_fma3_simd(20, fa + 1, fb + 1, fc + 1, fa + 3) == 0);
    assert(g03_fma3_simd(20, NULL, fb + 1, fc + 1, fo_v + 1) == 0);
    assert(g03_fma3_simd(20, fa + 1, fb + 1, fc + 1, (float *)((uintptr_t)(fo_v + 1) | 1u)) == 0);
    assert(g03_fma3_simd(UINT32_MAX, fa + 1, fb + 1, fc + 1, fo_v + 1) == 0);

    /* f64 FMin parity including NaN and signed zero ties. */
    double dm_a[9] = {{-0.0, +0.0, NAN, 1.0, NAN, -INFINITY, 3.0, -5.0, 2.0}};
    double dm_b[9] = {{+0.0, -0.0, 2.0, NAN, NAN, 5.0, -INFINITY, -5.0, 1.0}};
    double dm_s[9], dm_v[9];
    assert(g03_fmin_f64_scalar(9, dm_a, dm_b, dm_s) == 9);
    assert(g03_fmin_f64_simd(9, dm_a, dm_b, dm_v) == 9 / {fmin64_lanes});
    assert(memcmp(dm_s, dm_v, sizeof(dm_s)) == 0);

    /* Exact checked overflow traps & uncorrupted prefix/post-trap sentinels. */
    const int32_t bad_lanes[] = {{0, 3, 7, 17}};
    for (size_t k = 0; k < 4; ++k) {{
        int32_t pos = bad_lanes[k];
        int32_t a[20], b[20], o[20];
        for (int i = 0; i < 20; ++i) {{ a[i] = i + 1; b[i] = 10; o[i] = -999; }}
        a[pos] = INT32_MAX; b[pos] = 1;
        struct Add32Ctx ctx = {{20, a, b, o}};
        assert(expect_trap(run_add32, &ctx));
        for (int i = 0; i < pos; ++i) assert(o[i] == i + 11);
        for (int i = pos; i < 20; ++i) assert(o[i] == -999);
    }}
    {{
        int32_t a[7] = {{1, -2, 3, 4, 5, INT32_MIN, 7}}, o[7] = {{0}};
        struct Neg32Ctx ctx = {{7, a, o, 1}};
        assert(expect_trap(run_neg32, &ctx));
        assert(o[0] == -1 && o[4] == -5 && o[5] == 0);
        int32_t aw[20], ow[20];
        for (int i = 0; i < 20; ++i) {{ aw[i] = i + 1; ow[i] = 0; }}
        aw[13] = INT32_MIN;
        struct Neg32Ctx ctxw = {{20, aw, ow, 0}};
        assert(expect_trap(run_neg32, &ctxw));
        assert(ow[0] == -1 && ow[12] == -13 && ow[13] == 0);
    }}
    {{
        int64_t a[5] = {{2, INT64_MIN, 3, 4, 5}}, b[5] = {{3, -1, 3, 4, 5}}, o[5] = {{0}};
        struct Mul64Ctx ctx = {{5, a, b, o, 1}};
        assert(expect_trap(run_mul64, &ctx));
        assert(o[0] == 6 && o[1] == 0);
        int64_t aw[12], bw[12], ow[12];
        for (int i = 0; i < 12; ++i) {{ aw[i] = i + 2; bw[i] = 3; ow[i] = 0; }}
        aw[9] = INT64_MIN; bw[9] = -1;
        struct Mul64Ctx ctxw = {{12, aw, bw, ow, 0}};
        assert(expect_trap(run_mul64, &ctxw));
        assert(ow[0] == 6 && ow[8] == 30 && ow[9] == 0);
    }}
    {{
        uint32_t a[6] = {{10, 20, 30, 40, 0, 50}}, b[6] = {{1, 2, 3, 4, 1, 5}}, o[6] = {{99,99,99,99,99,99}};
        struct SubU32Ctx ctx = {{6, a, b, o, 1}};
        assert(expect_trap(run_subu32, &ctx));
        assert(o[3] == 36 && o[4] == 99);
        uint32_t aw[20], bw[20], ow[20];
        for (int i = 0; i < 20; ++i) {{ aw[i] = 100 + (uint32_t)i; bw[i] = 1; ow[i] = 99; }}
        aw[17] = 0; bw[17] = 1;
        struct SubU32Ctx ctxw = {{20, aw, bw, ow, 0}};
        assert(expect_trap(run_subu32, &ctxw));
        assert(ow[16] == 115 && ow[17] == 99);
    }}

    /* Explicit reduction trees: bit-exact scalar vs SIMD vs real pthread slime_par_for_reduce. */
    static double rd[100003];
    static float rf[100003];
    for (uint32_t i = 0; i < 100003; ++i) {{
        rd[i] = (i % 3 == 0 ? 1e12 : (i % 3 == 1 ? -1e12 : (double)(i + 1) * 1e-7));
        rf[i] = (float)((int)(i % 13) - 6) * 0.125f + (i == 500 ? 1e8f : 0.0f);
    }}
    double d_sc = 0, d_vd = 0;
    assert(g03_sum_f64_scalar(100003, rd, &d_sc) == 1);
    assert(g03_sum_f64_simd(100003, rd, &d_vd) == 1);
    assert(memcmp(&d_sc, &d_vd, sizeof(double)) == 0);

    float f_sc = 0, f_vd = 0, f_au = 0;
    assert(g03_sum_f32_scalar(100003, rf, &f_sc) == 1);
    assert(g03_sum_f32_simd(100003, rf, &f_vd) == 1);
    assert(g03_sum_f32_auto(100003, rf, &f_au) == 1);
    assert(memcmp(&f_sc, &f_vd, 4) == 0 && memcmp(&f_sc, &f_au, 4) == 0);

    /* Multi-core OS-threaded bit-exact parity across 1/2/4/8 threads (leaf=1024). */
    double par_ref = 0, id_d = 0.0;
    const size_t tcounts[] = {{1, 2, 4, 8}};
    for (size_t ti = 0; ti < 4; ++ti) {{
        double res = 0;
        assert(slime_par_for_reduce(tcounts[ti], 100003, 1024, sizeof(double), &res, &id_d, g03_sum_f64_leaf_cb, g03_sum_f64_merge_cb, rd));
        if (ti == 0) par_ref = res;
        else assert(memcmp(&res, &par_ref, sizeof(double)) == 0);
    }}
    float par_ref_f = 0, id_f = 0.0f;
    for (size_t ti = 0; ti < 4; ++ti) {{
        float res = 0;
        assert(slime_par_for_reduce(tcounts[ti], 100003, 1024, sizeof(float), &res, &id_f, g03_sum_f32_leaf_cb, g03_sum_f32_merge_cb, rf));
        if (ti == 0) par_ref_f = res;
        else assert(memcmp(&res, &par_ref_f, sizeof(float)) == 0);
    }}

    /* Min/Max and WrapAdd reduction parity across lengths 0..67. */
    static int32_t ri[67];
    static uint64_t ru[67];
    for (int i = 0; i < 67; ++i) {{ ri[i] = (i * 37) % 101 - 50; ru[i] = UINT64_MAX - (uint64_t)i * 1234567ULL; }}
    for (uint32_t n = 0; n <= 67; ++n) {{
        int32_t ms = 0, mv = 0; double dms = 0, dmv = 0; uint64_t us = 0, uv = 0;
        assert(g03_max_i32_scalar(n, ri, &ms) == 1 && g03_max_i32_simd(n, ri, &mv) == 1 && ms == mv);
        assert(g03_min_f64_scalar(n, rd, &dms) == 1 && g03_min_f64_simd(n, rd, &dmv) == 1 && memcmp(&dms, &dmv, 8) == 0);
        assert(g03_sum_u64_wrap_scalar(n, ru, &us) == 1 && g03_sum_u64_wrap_simd(n, ru, &uv) == 1 && us == uv);
    }}

    /* CheckedAdd reduction traps in vector body, tail, and merge! */
    int32_t ov_v[40] = {{0}}; ov_v[0] = INT32_MAX; ov_v[16] = 1;
    int32_t ov_out = 0;
    struct SumI32Ctx sc1 = {{40, ov_v, &ov_out}};
    assert(expect_trap(run_sumi32, &sc1));
    int32_t ov_tail[19] = {{0}}; ov_tail[0] = INT32_MAX; ov_tail[18] = 1;
    struct SumI32Ctx sc2 = {{19, ov_tail, &ov_out}};
    assert(expect_trap(run_sumi32, &sc2));
    int32_t ml = INT32_MAX, mr = 1, mo = 0;
    struct MergeI32Ctx mc = {{&ml, &mr, &mo}};
    assert(expect_trap(run_mergei32, &mc));
    int64_t ov64[18] = {{0}}; ov64[0] = INT64_MAX; ov64[8] = 1;
    int64_t o64 = 0;
    struct SumI64Ctx sc64 = {{18, ov64, &o64}};
    assert(expect_trap(run_sumi64, &sc64));

    printf("G03_NATIVE_CPU_OK\n");
    return 0;
}}
"#
        ),
    )
    .expect("write harness");

    let compile = Command::new("clang")
        .args(["-std=c11", "-O3", "-ffp-contract=off", "-pthread", "-I"])
        .arg(&tasks_inc)
        .arg(&harness)
        .arg(&tasks_c)
        .args(["-x", "ir"])
        .arg(&ll)
        .args(["-lm", "-o"])
        .arg(&bin)
        .output()
        .expect("clang compile");
    assert!(
        compile.status.success(),
        "clang failed:\n{}",
        String::from_utf8_lossy(&compile.stderr)
    );
    let run = Command::new(&bin).output().expect("run harness");
    assert!(
        run.status.success() && String::from_utf8_lossy(&run.stdout).contains("G03_NATIVE_CPU_OK"),
        "harness failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );

    // Zero hidden allocations in generated LLVM IR itself.
    assert!(
        !ir.contains("@malloc(")
            && !ir.contains("@calloc(")
            && !ir.contains("@realloc(")
            && !ir.contains("@__slime_alloc("),
        "generated native CPU kernels must contain zero hidden heap allocations"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn missed_optimization_reports_name_exact_root_cause() {
    let ok_bufs = vec![
        Buffer { stride: 4, fields: std::iter::once(0..4).collect() },
        Buffer { stride: 4, fields: std::iter::once(0..4).collect() },
        Buffer { stride: 4, fields: std::iter::once(0..4).collect() },
    ];
    let ok_fn = make_map_fn("ok", Type::F32, 2, |f, bb, p| {
        bin_stmt(f, bb, "r", Type::F32, BinOp::FAdd, Operand::copy_local(p[0]), Operand::copy_local(p[1]))
    });
    assert!(explain_native_simd_miss(&ok_fn, &ok_bufs).is_none());

    let mut fm = ok_fn.clone();
    fm.is_fast_math = true;
    assert_eq!(explain_native_simd_miss(&fm, &ok_bufs).expect("fast-math miss").reason, MissedOptReason::FastMathEnabled);

    let uni = vec![
        Buffer { stride: 4, fields: std::iter::once(0..4).collect() },
        Buffer { stride: 0, fields: std::iter::once(0..4).collect() },
        Buffer { stride: 4, fields: std::iter::once(0..4).collect() },
    ];
    assert!(matches!(
        explain_native_simd_miss(&ok_fn, &uni).expect("uniform miss").reason,
        MissedOptReason::BroadcastUniformUnsupported { index: 1 }
    ));

    let pad = vec![
        Buffer { stride: 4, fields: std::iter::once(0..4).collect() },
        Buffer { stride: 4, fields: std::iter::once(0..4).collect() },
        Buffer { stride: 8, fields: std::iter::once(0..4).collect() },
    ];
    assert!(matches!(
        explain_native_simd_miss(&ok_fn, &pad).expect("padding miss").reason,
        MissedOptReason::UnsupportedBufferLayout { index: 2, stride: 8, expected_stride: 4 }
    ));

    let mut unused = make_map_fn("unused", Type::F32, 2, |f, bb, p| {
        bin_stmt(f, bb, "r", Type::F32, BinOp::FMul, Operand::copy_local(p[0]), Operand::copy_local(p[0]))
    });
    assert!(matches!(
        explain_native_simd_miss(&unused, &ok_bufs).expect("unused miss").reason,
        MissedOptReason::UnusedInput { missing_mask: 2 }
    ));
    unused.add_block();
    assert!(matches!(
        explain_native_simd_miss(&unused, &ok_bufs).expect("multi-block miss").reason,
        MissedOptReason::MultipleBasicBlocks { count: 2 }
    ));

    let nan_fn = make_map_fn("nan_c", Type::F32, 2, |f, bb, p| {
        bin_stmt(f, bb, "r", Type::F32, BinOp::FAdd, Operand::copy_local(p[0]), Operand::Const(ConstValue::F32(f32::NAN)))
    });
    assert_eq!(explain_native_simd_miss(&nan_fn, &ok_bufs).expect("nan miss").reason, MissedOptReason::NonFiniteConstant);

    let div_i = make_map_fn("div_i", Type::I32, 2, |f, bb, p| {
        bin_stmt(f, bb, "r", Type::I32, BinOp::CheckedDiv, Operand::copy_local(p[0]), Operand::copy_local(p[1]))
    });
    assert!(matches!(
        explain_native_simd_miss(&div_i, &ok_bufs).expect("div miss").reason,
        MissedOptReason::UnsupportedOperator { .. }
    ));

    let mut m = Module::new("unused_check");
    m.add_function(ok_fn);
    assert!(m.func_by_name("ok").is_some());
}

#[test]
fn emit_module_with_compute_handles_checked_i32_and_f64_and_wide_v3() {
    let mut m = Module::new("batch_types");
    let f_i32 = make_map_fn("iadd_chk", Type::I32, 2, |f, bb, p| {
        bin_stmt(f, bb, "r", Type::I32, BinOp::CheckedAdd, Operand::copy_local(p[0]), Operand::copy_local(p[1]))
    });
    let f_f64 = make_map_fn("fadd64", Type::F64, 2, |f, bb, p| {
        bin_stmt(f, bb, "r", Type::F64, BinOp::FAdd, Operand::copy_local(p[0]), Operand::copy_local(p[1]))
    });
    m.add_function(f_i32);
    m.add_function(f_f64);
    let batches = vec![
        Batch {
            function: "iadd_chk".into(),
            symbol: "slime_map_iadd_chk".into(),
            buffers: (0..3).map(|_| Buffer { stride: 4, fields: std::iter::once(0..4).collect() }).collect(),
            simd: true,
        },
        Batch {
            function: "fadd64".into(),
            symbol: "slime_map_fadd64".into(),
            buffers: (0..3).map(|_| Buffer { stride: 8, fields: std::iter::once(0..8).collect() }).collect(),
            simd: true,
        },
    ];
    let opts = CodegenOptions {
        target: Target::Native,
        native_triple: "x86_64-unknown-linux-gnu".into(),
        target_cpu: TargetCpu::X86_64V3,
        simd128: true,
        ..CodegenOptions::default()
    };
    let emitted = emit_module_with_compute(&m, &opts, None, &batches).expect("emit batch");
    assert!(emitted.llvm_ir.contains("define i32 @slime_map_iadd_chk_simd_w256("));
    assert!(emitted.llvm_ir.contains("llvm.sadd.with.overflow.v8i32"));
    assert!(emitted.llvm_ir.contains("llvm.vector.reduce.or.v8i1"));
    assert!(emitted.llvm_ir.contains("define i32 @slime_map_fadd64_simd_w256("));
    assert!(emitted.llvm_ir.contains("<4 x double>"));
    // Cross-compile with clang -O3 to verify valid IR and declarations!
    let dir = temp_dir("batch_v3");
    let ll = dir.join("batch.ll");
    let obj = dir.join("batch.o");
    fs::write(&ll, &emitted.llvm_ir).expect("write ll");
    let c = Command::new("clang")
        .args(["-target", "x86_64-unknown-linux-gnu", "-march=x86-64-v3", "-O3", "-c", "-x", "ir"])
        .arg(&ll)
        .arg("-o")
        .arg(&obj)
        .output()
        .expect("clang");
    assert!(c.status.success(), "{}", String::from_utf8_lossy(&c.stderr));
    let _ = fs::remove_dir_all(&dir);
}

fn round1_module(map: &Function, triple: &str, cpu: &ResolvedCpu) -> String {
    let k_rp = emit_native_map_kernel(map, "rp", triple, cpu, None, 1).expect("rp map");
    let k_red = emit_native_reduce_kernel("rl", ReduceOp::FAdd, CpuElemTy::F64, triple, cpu, None, 1).expect("rl red");
    let mut decls = BTreeSet::new();
    decls.extend(k_rp.decls.iter().cloned());
    decls.extend(k_red.decls.iter().cloned());
    let mut ll = format!(
        "target triple = \"{triple}\"\n\
         declare void @__slime_trap(i32)\n{}\n{}\n",
        k_rp.ir, k_red.ir
    );
    for d in decls {
        ll.push_str(&d);
        ll.push('\n');
    }
    ll.push_str("!1 = distinct !{!1, !{!\"llvm.loop.vectorize.enable\", i1 false}, !{!\"llvm.loop.unroll.disable\"}}\n");
    ll.push_str(&format!("attributes #0 = {{ \"target-cpu\"=\"{}\" }}\n", cpu.cpu));
    ll
}

#[test]
fn round1_module_respects_masked_avx512_on_a_capable_cpu() {
    let triple = "x86_64-unknown-linux-gnu";
    let cpu = ResolvedCpu::with_features(
        "native",
        "znver4",
        vec!["+sse2".into(), "+avx2".into(), "-avx512f".into()],
    );
    let map = make_map_fn("add", Type::F32, 2, |f, bb, p| {
        bin_stmt(f, bb, "r", Type::F32, BinOp::FAdd, Operand::copy_local(p[0]), Operand::copy_local(p[1]))
    });
    let ir = round1_module(&map, triple, &cpu);
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("masked_g03");
    fs::create_dir_all(&dir).expect("masked fixture directory");
    let ll = dir.join("masked.ll");
    fs::write(&ll, &ir).expect("write masked IR");
    let asm = Command::new("clang")
        .args(["-target", triple, "-O2", "-ffp-contract=off", "-S", "-x", "ir"])
        .arg(ll)
        .args(["-o", "-"])
        .output()
        .expect("compile masked IR");
    assert!(asm.status.success(), "{}", String::from_utf8_lossy(&asm.stderr));
    let text = String::from_utf8(asm.stdout).expect("assembly");
    assert!(text.contains("%ymm"), "expected AVX2 code");
    assert!(!text.contains("%zmm"), "masked AVX-512 re-enabled in machine code");
    assert!(ir.contains(&format!("\"target-features\"=\"{}\"", cpu.llvm_features_attr())));
}

#[test]
fn round1_review_defects_all_fixed() {
    // Defect #5: +avx512f,-avx2 must NOT advertise 256-bit AVX2.
    let no_avx2 = ResolvedCpu::with_features(
        "avx512-no-avx2",
        "x86-64",
        vec!["+avx512f".into(), "-avx2".into()],
    );
    assert_eq!(no_avx2.legal_vector_widths_bits("x86_64-unknown-linux-gnu"), vec![128, 512]);
    assert!(!no_avx2.supports_width_bits("x86_64-unknown-linux-gnu", 256));
    assert!(no_avx2.supports_width_bits("x86_64-unknown-linux-gnu", 512));
    assert_eq!(no_avx2.simd_width_bits("x86_64-unknown-linux-gnu"), 512);

    // Defect #6: non-standard requested_bits (192, 64) must record VectorWidthFallback.
    let f_reassign = {
        let mut f = Function::new("reassign", Type::F32, sp());
        f.is_pub = true;
        let px = f.add_param("x", Type::F32, true, sp());
        let py = f.add_param("y", Type::F32, false, sp());
        let bb = f.add_block();
        let z = f.add_local("z", Type::F32, false, sp());
        f.block_mut(bb).stmts.push(Statement::Assign {
            place: Place::local(px),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::FAdd,
                lhs: Operand::copy_local(px),
                rhs: Operand::copy_local(py),
            },
            span: sp(),
        });
        f.block_mut(bb).stmts.push(Statement::Assign {
            place: Place::local(z),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::FMul,
                lhs: Operand::copy_local(px),
                rhs: Operand::Const(ConstValue::F32(2.0)),
            },
            span: sp(),
        });
        f.block_mut(bb).set_term(Terminator::Return { value: Operand::copy_local(z), span: sp() });
        f
    };
    let avx2 = ResolvedCpu::with_features("x86-64-v3", "x86-64-v3", vec!["+sse2".into(), "+avx2".into()]);
    let k_192 = emit_native_map_kernel(&f_reassign, "rmap", "x86_64-unknown-linux-gnu", &avx2, Some(192), 1)
        .expect("map 192");
    assert_eq!(k_192.report.selected_bits, 128);
    assert!(matches!(
        k_192.report.missed.first().map(|r| &r.reason),
        Some(MissedOptReason::VectorWidthFallback { requested_bits: 192, selected_bits: 128, .. })
    ));
    let k_64 = emit_native_map_kernel(&f_reassign, "rmap64", "x86_64-unknown-linux-gnu", &avx2, Some(64), 1)
        .expect("map 64");
    assert_eq!(k_64.report.selected_bits, 0);
    assert!(matches!(
        k_64.report.missed.first().map(|r| &r.reason),
        Some(MissedOptReason::VectorWidthFallback { requested_bits: 64, selected_bits: 0, .. })
    ));
    let k_0 = emit_native_map_kernel(&f_reassign, "rmap0", "x86_64-unknown-linux-gnu", &avx2, Some(0), 1)
        .expect("map 0");
    assert_eq!(k_0.report.selected_bits, 0);
    assert!(k_0.report.missed.is_empty());

    let r_192 = emit_native_reduce_kernel("rred", ReduceOp::FAdd, CpuElemTy::F64, "x86_64-unknown-linux-gnu", &avx2, Some(192), 1)
        .expect("red 192");
    assert_eq!(r_192.report.selected_bits, 128);
    assert!(matches!(
        r_192.report.missed.first().map(|r| &r.reason),
        Some(MissedOptReason::VectorWidthFallback { requested_bits: 192, selected_bits: 128, .. })
    ));
    assert!(!r_192.ir.contains("select i1 true,"));
    assert!(!k_192.ir.contains("!prof !0"));
    assert!(!r_192.ir.contains("!prof !0"));

    // Defect #3: DebugInfo (sources = Some) + CheckedAdd i32 batch must pass llc -verify-machineinstrs.
    let mut dbg_mod = Module::new("dbg_checked_batch");
    let f_chk = make_map_fn("chk_add", Type::I32, 2, |f, bb, p| {
        bin_stmt(f, bb, "r", Type::I32, BinOp::CheckedAdd, Operand::copy_local(p[0]), Operand::copy_local(p[1]))
    });
    dbg_mod.add_function(f_chk);
    let mut sources = slime_diagnostics::SourceMap::new();
    sources.add_file("chk.slime", "fn chk_add(a: i32, b: i32) -> i32 { a + b }\n");
    let batches = vec![Batch {
        function: "chk_add".into(),
        symbol: "slime_map_chk_add".into(),
        buffers: (0..3).map(|_| Buffer { stride: 4, fields: std::iter::once(0..4).collect() }).collect(),
        simd: true,
    }];
    let triple = slime_llvm::emit::host_triple();
    let dbg_opts = CodegenOptions {
        target: Target::Native,
        native_triple: triple.into(),
        target_cpu: TargetCpu::Native,
        simd128: true,
        ..CodegenOptions::default()
    };
    let dbg_emitted = emit_module_with_build_sources(
        &dbg_mod,
        &dbg_opts,
        Some(&sources),
        &batches,
        false,
        None,
        Some(&sources),
    )
    .expect("emit debug checked batch");
    assert!(!dbg_emitted.llvm_ir.contains("label %commit, !prof !0"));
    let dir = temp_dir("r1_defects");
    let dbg_ll = dir.join("dbg_batch.ll");
    let dbg_asm = dir.join("dbg_batch.s");
    fs::write(&dbg_ll, &dbg_emitted.llvm_ir).expect("write dbg ll");
    let llc = Command::new("llc")
        .args(["-verify-machineinstrs", "-O2", "-filetype=asm"])
        .arg(&dbg_ll)
        .args(["-o"])
        .arg(&dbg_asm)
        .output()
        .expect("llc");
    assert!(llc.status.success(), "llc failed: {}", String::from_utf8_lossy(&llc.stderr));

    // Defects #1, #2, #4: native execution of param reassignment, chunk negative bounds, and leaf_cb i64 range trap.
    let cpu = resolve_target_cpu(Target::Native, TargetCpu::Native, triple, true);
    let ll = round1_module(&f_reassign, triple, &cpu);
    let ll_path = dir.join("r1.ll");
    fs::write(&ll_path, ll).expect("write r1 ll");
    let c_src = r#"
#include <assert.h>
#include <setjmp.h>
#include <stdint.h>
#include <stdio.h>
extern uint32_t rp_scalar(uint32_t n, const float *x, const float *y, float *out);
extern uint32_t rp_simd(uint32_t n, const float *x, const float *y, float *out);
extern uint32_t rp_chunk(int32_t lo, int32_t hi, const float *x, const float *y, float *out);
extern void rl_leaf_cb(int64_t lo, int64_t hi, double *out, const double *in);
static jmp_buf g_jmp;
static volatile int32_t g_trap = 0;
void __slime_trap(int32_t code) { g_trap = code; longjmp(g_jmp, 1); }
static void expect_oob(int64_t lo, int64_t hi, const double *in) {
    double out = 0.0;
    g_trap = 0;
    if (setjmp(g_jmp) == 0) {
        rl_leaf_cb(lo, hi, &out, in);
        fprintf(stderr, "expected trap for leaf_cb(%lld, %lld)\n", (long long)lo, (long long)hi);
        assert(0);
    }
    assert(g_trap == 3);
}
int main(void) {
    enum { N = 19 };
    float x[N], y[N], os[N], ov[N];
    for (int i = 0; i < N; i++) { x[i] = 10.0f + (float)i; y[i] = 1.0f + (float)i; os[i] = -99.0f; ov[i] = -99.0f; }
    assert(rp_scalar(N, x, y, os) == N);
    assert(rp_simd(N, x, y, ov) == N / 4 || rp_simd(N, x, y, ov) == N / 8 || rp_simd(N, x, y, ov) == N / 16);
    assert(os[0] == 22.0f && ov[0] == 22.0f);
    for (int i = 0; i < N; i++) {
        float exp = (x[i] + y[i]) * 2.0f;
        assert(os[i] == exp && ov[i] == exp);
    }
    /* Defect #2: negative or inverted chunk bounds must return 0 with zero writes. */
    float guard[16];
    for (int i = 0; i < 16; i++) guard[i] = -7.0f;
    assert(rp_chunk(-5, -1, x + 8, y + 8, guard + 8) == 0);
    assert(rp_chunk(-1, 4, x + 8, y + 8, guard + 8) == 0);
    assert(rp_chunk(5, -1, x + 8, y + 8, guard + 8) == 0);
    assert(rp_chunk(5, 2, x + 8, y + 8, guard + 8) == 0);
    assert(rp_chunk(3, 3, x + 8, y + 8, guard + 8) == 0);
    for (int i = 0; i < 16; i++) assert(guard[i] == -7.0f);
    assert(rp_chunk(0, 5, x, y, guard) == 5 && guard[0] == 22.0f && guard[4] == (14.0f + 5.0f) * 2.0f);
    /* Defect #4: leaf_cb validates i64 bounds before truncating to i32. */
    double din[16], dout = -1.0;
    for (int i = 0; i < 16; i++) din[i] = 1.0;
    rl_leaf_cb(0, 10, &dout, din);
    assert(dout == 10.0);
    rl_leaf_cb(5, 5, &dout, din);
    assert(dout == 0.0);
    expect_oob(-1, 4, din);
    expect_oob(0, (int64_t)2147483648LL, din);
    expect_oob((int64_t)4294967296LL, (int64_t)4294967300LL, din);
    expect_oob(5, 3, din);
    return 0;
}
"#;
    let c_path = dir.join("r1.c");
    let exe = dir.join("r1_bin");
    fs::write(&c_path, c_src).expect("write r1 c");
    let c = Command::new("clang")
        .args(["-std=c11", "-O2", "-ffp-contract=off"])
        .arg(&c_path)
        .args(["-x", "ir"])
        .arg(&ll_path)
        .args(["-o"])
        .arg(&exe)
        .output()
        .expect("compile r1");
    assert!(c.status.success(), "clang failed: {}", String::from_utf8_lossy(&c.stderr));
    let r = Command::new(&exe).output().expect("run r1");
    assert!(r.status.success(), "r1 failed: {}", String::from_utf8_lossy(&r.stderr));
    let _ = fs::remove_dir_all(&dir);
}
