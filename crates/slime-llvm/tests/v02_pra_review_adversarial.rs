//! Blind adversarial tests for V02 PR A (PR #205): FP-domain `fcmp uno` NaN
//! canonicalization and integer-domain `emit_canon_nan_bits` sqrt guard.
#![allow(clippy::unwrap_used, missing_docs)]

use std::fs;
use std::process::Command;

use slime_llvm::{compile_native, emit_module, CodegenOptions, OptLevel, Target};
use slime_mir::{
    BinOp, BuildProfile, ConstValue, FuncId, Function, Module, Operand, Place, Projection, Rvalue,
    Span, Statement, Terminator, Type, UnOp,
};

fn sp() -> Span {
    Span::synthetic()
}

fn fn_body<'a>(ir: &'a str, name: &str) -> &'a str {
    let marker = format!("@{name}(");
    let def_start = ir
        .lines()
        .scan(0usize, |pos, line| {
            let start = *pos;
            *pos += line.len() + 1;
            Some((start, line))
        })
        .find(|(_, line)| line.starts_with("define ") && line.contains(&marker))
        .unwrap_or_else(|| panic!("missing definition for @{name} in IR:\n{ir}"))
        .0;
    let body_start = ir[def_start..].find('{').expect("fn body open") + def_start + 1;
    let body_end = ir[body_start..].find("\n}").expect("fn body close") + body_start;
    &ir[body_start..body_end]
}

fn add_bin_store_fn(m: &mut Module, name: &str, ty: Type, op: BinOp) {
    let mut f = Function::new(name, Type::Unit, sp());
    f.is_pub = true;
    let out = f.add_param(
        "out",
        Type::Ref {
            inner: Box::new(ty.clone()),
            mutable: true,
        },
        false,
        sp(),
    );
    let a = f.add_param("a", ty.clone(), false, sp());
    let b = f.add_param("b", ty.clone(), false, sp());
    let t = f.add_local("t", ty, false, sp());
    let bb = f.add_block();
    f.entry_block = bb;
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(t),
        rvalue: Rvalue::BinaryOp {
            op,
            lhs: Operand::copy_local(a),
            rhs: Operand::copy_local(b),
        },
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place {
            local: out,
            projections: vec![Projection::Deref],
        },
        rvalue: Rvalue::Use(Operand::copy_local(t)),
        span: sp(),
    });
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(),
    });
    m.add_function(f);
}

fn add_bin_ret_fn(m: &mut Module, name: &str, ty: Type, op: BinOp) {
    let mut f = Function::new(name, ty.clone(), sp());
    f.is_pub = true;
    let a = f.add_param("a", ty.clone(), false, sp());
    let b = f.add_param("b", ty.clone(), false, sp());
    let t = f.add_local("t", ty, false, sp());
    let bb = f.add_block();
    f.entry_block = bb;
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(t),
        rvalue: Rvalue::BinaryOp {
            op,
            lhs: Operand::copy_local(a),
            rhs: Operand::copy_local(b),
        },
        span: sp(),
    });
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::copy_local(t),
        span: sp(),
    });
    m.add_function(f);
}

fn add_un_store_fn(m: &mut Module, name: &str, ty: Type, op: UnOp, add_zero: bool) {
    let mut f = Function::new(name, Type::Unit, sp());
    f.is_pub = true;
    let out = f.add_param(
        "out",
        Type::Ref {
            inner: Box::new(ty.clone()),
            mutable: true,
        },
        false,
        sp(),
    );
    let a = f.add_param("a", ty.clone(), false, sp());
    let t = f.add_local("t", ty.clone(), false, sp());
    let bb = f.add_block();
    f.entry_block = bb;
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(t),
        rvalue: Rvalue::UnaryOp {
            op,
            operand: Operand::copy_local(a),
        },
        span: sp(),
    });
    let final_local = if add_zero {
        let z = if ty == Type::F32 {
            ConstValue::F32(0.0)
        } else {
            ConstValue::F64(0.0)
        };
        let t2 = f.add_local("t2", ty, false, sp());
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(t2),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::FAdd,
                lhs: Operand::copy_local(t),
                rhs: Operand::Const(z),
            },
            span: sp(),
        });
        t2
    } else {
        t
    };
    f.block_mut(bb).push(Statement::Assign {
        place: Place {
            local: out,
            projections: vec![Projection::Deref],
        },
        rvalue: Rvalue::Use(Operand::copy_local(final_local)),
        span: sp(),
    });
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(),
    });
    m.add_function(f);
}

fn add_un_ret_fn(m: &mut Module, name: &str, ty: Type, op: UnOp) {
    let mut f = Function::new(name, ty.clone(), sp());
    f.is_pub = true;
    let a = f.add_param("a", ty.clone(), false, sp());
    let t = f.add_local("t", ty, false, sp());
    let bb = f.add_block();
    f.entry_block = bb;
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(t),
        rvalue: Rvalue::UnaryOp {
            op,
            operand: Operand::copy_local(a),
        },
        span: sp(),
    });
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::copy_local(t),
        span: sp(),
    });
    m.add_function(f);
}

fn add_sqrt_callee_and_caller(m: &mut Module, callee_name: &str, caller_name: &str, ty: Type) {
    let mut callee = Function::new(callee_name, ty.clone(), sp());
    let cx = callee.add_param("x", ty.clone(), false, sp());
    let cr = callee.add_local("r", ty.clone(), false, sp());
    let cbb = callee.add_block();
    callee.entry_block = cbb;
    callee.block_mut(cbb).push(Statement::Assign {
        place: Place::local(cr),
        rvalue: Rvalue::UnaryOp {
            op: UnOp::FSqrt,
            operand: Operand::copy_local(cx),
        },
        span: sp(),
    });
    callee.block_mut(cbb).set_term(Terminator::Return {
        value: Operand::copy_local(cr),
        span: sp(),
    });
    let callee_id: FuncId = m.add_function(callee);

    let mut caller = Function::new(caller_name, Type::Unit, sp());
    caller.is_pub = true;
    let out = caller.add_param(
        "out",
        Type::Ref {
            inner: Box::new(ty.clone()),
            mutable: true,
        },
        false,
        sp(),
    );
    let x = caller.add_param("x", ty.clone(), false, sp());
    let r = caller.add_local("r", ty, false, sp());
    let b0 = caller.add_block();
    let b1 = caller.add_block();
    caller.entry_block = b0;
    caller.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(callee_id),
        args: vec![Operand::copy_local(x)],
        dst: Some(Place::local(r)),
        next: b1,
        span: sp(),
    });
    caller.block_mut(b1).push(Statement::Assign {
        place: Place {
            local: out,
            projections: vec![Projection::Deref],
        },
        rvalue: Rvalue::Use(Operand::copy_local(r)),
        span: sp(),
    });
    caller.block_mut(b1).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(),
    });
    m.add_function(caller);
}

#[test]
fn fp_domain_and_sqrt_bit_domain_canon_nan_exact_at_o0_and_o3() {
    let mut m = Module::new("v02_pra_adv");
    for (suffix, ty) in [("f32", Type::F32), ("f64", Type::F64)] {
        add_bin_store_fn(&mut m, &format!("s_fadd_{suffix}"), ty.clone(), BinOp::FAdd);
        add_bin_store_fn(&mut m, &format!("s_fsub_{suffix}"), ty.clone(), BinOp::FSub);
        add_bin_store_fn(&mut m, &format!("s_fmul_{suffix}"), ty.clone(), BinOp::FMul);
        add_bin_store_fn(&mut m, &format!("s_fdiv_{suffix}"), ty.clone(), BinOp::FDiv);
        add_bin_store_fn(&mut m, &format!("s_frem_{suffix}"), ty.clone(), BinOp::FRem);
        add_bin_ret_fn(&mut m, &format!("r_fadd_{suffix}"), ty.clone(), BinOp::FAdd);
        add_bin_ret_fn(&mut m, &format!("r_fsub_{suffix}"), ty.clone(), BinOp::FSub);
        add_bin_ret_fn(&mut m, &format!("r_fmul_{suffix}"), ty.clone(), BinOp::FMul);
        add_bin_ret_fn(&mut m, &format!("r_fdiv_{suffix}"), ty.clone(), BinOp::FDiv);
        add_bin_ret_fn(&mut m, &format!("r_frem_{suffix}"), ty.clone(), BinOp::FRem);
        add_un_store_fn(&mut m, &format!("s_sqrt_{suffix}"), ty.clone(), UnOp::FSqrt, false);
        add_un_store_fn(&mut m, &format!("s_sqrt_add0_{suffix}"), ty.clone(), UnOp::FSqrt, true);
        add_un_ret_fn(&mut m, &format!("r_sqrt_{suffix}"), ty.clone(), UnOp::FSqrt);
        add_un_store_fn(&mut m, &format!("s_floor_{suffix}"), ty.clone(), UnOp::FFloor, false);
        add_un_store_fn(&mut m, &format!("s_ceil_{suffix}"), ty.clone(), UnOp::FCeil, false);
        add_sqrt_callee_and_caller(
            &mut m,
            &format!("priv_sqrt_{suffix}"),
            &format!("s_sqrt_inline_{suffix}"),
            ty,
        );
    }
    // VecLen escaping store -> &mut f32 (must use emit_canon_nan_bits via fn_uses_fsqrt).
    let mut vl = Function::new("s_veclen_f32", Type::Unit, sp());
    vl.is_pub = true;
    let out = vl.add_param(
        "out",
        Type::Ref {
            inner: Box::new(Type::F32),
            mutable: true,
        },
        false,
        sp(),
    );
    let v = vl.add_param("v", Type::Vec3, false, sp());
    let l = vl.add_local("l", Type::F32, false, sp());
    let bb = vl.add_block();
    vl.entry_block = bb;
    vl.block_mut(bb).push(Statement::Assign {
        place: Place::local(l),
        rvalue: Rvalue::UnaryOp {
            op: UnOp::VecLen,
            operand: Operand::copy_local(v),
        },
        span: sp(),
    });
    vl.block_mut(bb).push(Statement::Assign {
        place: Place {
            local: out,
            projections: vec![Projection::Deref],
        },
        rvalue: Rvalue::Use(Operand::copy_local(l)),
        span: sp(),
    });
    vl.block_mut(bb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(),
    });
    m.add_function(vl);

    let harness = r#"
#include <stdint.h>
#include <stdio.h>
#include <string.h>

extern void s_fadd_f32(float *out, float a, float b);
extern void s_fsub_f32(float *out, float a, float b);
extern void s_fmul_f32(float *out, float a, float b);
extern void s_fdiv_f32(float *out, float a, float b);
extern void s_frem_f32(float *out, float a, float b);
extern float r_fadd_f32(float a, float b);
extern float r_fsub_f32(float a, float b);
extern float r_fmul_f32(float a, float b);
extern float r_fdiv_f32(float a, float b);
extern float r_frem_f32(float a, float b);
extern void s_sqrt_f32(float *out, float a);
extern void s_sqrt_add0_f32(float *out, float a);
extern float r_sqrt_f32(float a);
extern void s_floor_f32(float *out, float a);
extern void s_ceil_f32(float *out, float a);
extern void s_sqrt_inline_f32(float *out, float a);

extern void s_fadd_f64(double *out, double a, double b);
extern void s_fsub_f64(double *out, double a, double b);
extern void s_fmul_f64(double *out, double a, double b);
extern void s_fdiv_f64(double *out, double a, double b);
extern void s_frem_f64(double *out, double a, double b);
extern double r_fadd_f64(double a, double b);
extern double r_fsub_f64(double a, double b);
extern double r_fmul_f64(double a, double b);
extern double r_fdiv_f64(double a, double b);
extern double r_frem_f64(double a, double b);
extern void s_sqrt_f64(double *out, double a);
extern void s_sqrt_add0_f64(double *out, double a);
extern double r_sqrt_f64(double a);
extern void s_floor_f64(double *out, double a);
extern void s_ceil_f64(double *out, double a);
extern void s_sqrt_inline_f64(double *out, double a);

typedef struct { float x, y, z; } vec3_t;
extern void s_veclen_f32(float *out, vec3_t v);

static uint32_t u32(float x) { uint32_t u; memcpy(&u, &x, 4); return u; }
static float f32(uint32_t u) { float x; memcpy(&x, &u, 4); return x; }
static uint64_t u64(double x) { uint64_t u; memcpy(&u, &x, 8); return u; }
static double f64(uint64_t u) { double x; memcpy(&x, &u, 8); return x; }

#define CF32(lbl, got, exp) do { uint32_t _g = (got), _e = (exp); if (_g != _e) { fprintf(stderr, "FAIL %s: got=0x%08x exp=0x%08x\n", lbl, _g, _e); return 1; } } while (0)
#define CF64(lbl, got, exp) do { uint64_t _g = (got), _e = (exp); if (_g != _e) { fprintf(stderr, "FAIL %s: got=0x%016llx exp=0x%016llx\n", lbl, (unsigned long long)_g, (unsigned long long)_e); return 1; } } while (0)

int main(void) {
    const uint32_t C32 = 0x7fc00000U;
    const uint64_t C64 = 0x7ff8000000000000ULL;
    const uint32_t nans32[] = {0x7f800001U, 0xff800001U, 0x7fc00000U, 0x7fc01234U, 0xffc00000U, 0xffc01234U};
    const uint64_t nans64[] = {0x7ff0000000000001ULL, 0xfff0000000000001ULL, 0x7ff8000000000000ULL, 0x7ff8000000001234ULL, 0xfff8000000000000ULL, 0xfff8000000001234ULL};
    float o32; double o64;

    // Invalid ops producing negative qNaN (0xffc00000 / 0xfff8000000000000) in x86-64 hardware!
    s_fadd_f32(&o32, f32(0x7f800000U), f32(0xff800000U)); CF32("s_fadd_f32_inf", u32(o32), C32);
    CF32("r_fadd_f32_inf", u32(r_fadd_f32(f32(0x7f800000U), f32(0xff800000U))), C32);
    s_fsub_f32(&o32, f32(0x7f800000U), f32(0x7f800000U)); CF32("s_fsub_f32_inf", u32(o32), C32);
    CF32("r_fsub_f32_inf", u32(r_fsub_f32(f32(0x7f800000U), f32(0x7f800000U))), C32);
    s_fmul_f32(&o32, 0.0f, f32(0x7f800000U)); CF32("s_fmul_f32_0inf", u32(o32), C32);
    CF32("r_fmul_f32_0inf", u32(r_fmul_f32(0.0f, f32(0x7f800000U))), C32);
    s_fdiv_f32(&o32, 0.0f, 0.0f); CF32("s_fdiv_f32_00", u32(o32), C32);
    CF32("r_fdiv_f32_00", u32(r_fdiv_f32(0.0f, 0.0f)), C32);
    s_frem_f32(&o32, 1.0f, 0.0f); CF32("s_frem_f32_10", u32(o32), C32);
    CF32("r_frem_f32_10", u32(r_frem_f32(1.0f, 0.0f)), C32);
    s_frem_f32(&o32, f32(0x7f800000U), 1.0f); CF32("s_frem_f32_inf1", u32(o32), C32);
    s_sqrt_f32(&o32, -1.0f); CF32("s_sqrt_f32_m1", u32(o32), C32);
    s_sqrt_add0_f32(&o32, -1.0f); CF32("s_sqrt_add0_f32_m1", u32(o32), C32);
    CF32("r_sqrt_f32_m1", u32(r_sqrt_f32(-1.0f)), C32);
    s_sqrt_inline_f32(&o32, -1.0f); CF32("s_sqrt_inline_f32_m1", u32(o32), C32);
    s_sqrt_f32(&o32, f32(0x80000000U)); CF32("s_sqrt_f32_mz", u32(o32), 0x80000000U);
    s_sqrt_inline_f32(&o32, f32(0x80000000U)); CF32("s_sqrt_inline_f32_mz", u32(o32), 0x80000000U);

    s_fadd_f64(&o64, f64(0x7ff0000000000000ULL), f64(0xfff0000000000000ULL)); CF64("s_fadd_f64_inf", u64(o64), C64);
    CF64("r_fadd_f64_inf", u64(r_fadd_f64(f64(0x7ff0000000000000ULL), f64(0xfff0000000000000ULL))), C64);
    s_fsub_f64(&o64, f64(0x7ff0000000000000ULL), f64(0x7ff0000000000000ULL)); CF64("s_fsub_f64_inf", u64(o64), C64);
    CF64("r_fsub_f64_inf", u64(r_fsub_f64(f64(0x7ff0000000000000ULL), f64(0x7ff0000000000000ULL))), C64);
    s_fmul_f64(&o64, 0.0, f64(0x7ff0000000000000ULL)); CF64("s_fmul_f64_0inf", u64(o64), C64);
    CF64("r_fmul_f64_0inf", u64(r_fmul_f64(0.0, f64(0x7ff0000000000000ULL))), C64);
    s_fdiv_f64(&o64, 0.0, 0.0); CF64("s_fdiv_f64_00", u64(o64), C64);
    CF64("r_fdiv_f64_00", u64(r_fdiv_f64(0.0, 0.0)), C64);
    s_frem_f64(&o64, 1.0, 0.0); CF64("s_frem_f64_10", u64(o64), C64);
    CF64("r_frem_f64_10", u64(r_frem_f64(1.0, 0.0)), C64);
    s_frem_f64(&o64, f64(0x7ff0000000000000ULL), 1.0); CF64("s_frem_f64_inf1", u64(o64), C64);
    s_sqrt_f64(&o64, -1.0); CF64("s_sqrt_f64_m1", u64(o64), C64);
    s_sqrt_add0_f64(&o64, -1.0); CF64("s_sqrt_add0_f64_m1", u64(o64), C64);
    CF64("r_sqrt_f64_m1", u64(r_sqrt_f64(-1.0)), C64);
    s_sqrt_inline_f64(&o64, -1.0); CF64("s_sqrt_inline_f64_m1", u64(o64), C64);
    s_sqrt_f64(&o64, f64(0x8000000000000000ULL)); CF64("s_sqrt_f64_mz", u64(o64), 0x8000000000000000ULL);
    s_sqrt_inline_f64(&o64, f64(0x8000000000000000ULL)); CF64("s_sqrt_inline_f64_mz", u64(o64), 0x8000000000000000ULL);

    for (size_t i = 0; i < 6; i++) {
        float x = f32(nans32[i]);
        s_fadd_f32(&o32, x, 1.0f); CF32("s_fadd_f32_nan", u32(o32), C32);
        CF32("r_fadd_f32_nan", u32(r_fadd_f32(x, 1.0f)), C32);
        s_sqrt_f32(&o32, x); CF32("s_sqrt_f32_nan", u32(o32), C32);
        s_sqrt_inline_f32(&o32, x); CF32("s_sqrt_inline_f32_nan", u32(o32), C32);
        s_floor_f32(&o32, x); CF32("s_floor_f32_nan", u32(o32), C32);
        s_ceil_f32(&o32, x); CF32("s_ceil_f32_nan", u32(o32), C32);
        vec3_t v = {x, 0.0f, 0.0f};
        s_veclen_f32(&o32, v); CF32("s_veclen_f32_nan", u32(o32), C32);

        double d = f64(nans64[i]);
        s_fadd_f64(&o64, d, 1.0); CF64("s_fadd_f64_nan", u64(o64), C64);
        CF64("r_fadd_f64_nan", u64(r_fadd_f64(d, 1.0)), C64);
        s_sqrt_f64(&o64, d); CF64("s_sqrt_f64_nan", u64(o64), C64);
        s_sqrt_inline_f64(&o64, d); CF64("s_sqrt_inline_f64_nan", u64(o64), C64);
        s_floor_f64(&o64, d); CF64("s_floor_f64_nan", u64(o64), C64);
        s_ceil_f64(&o64, d); CF64("s_ceil_f64_nan", u64(o64), C64);
    }
    // Signed zeros, subnormals, infinities preserved bit-exactly.
    s_fdiv_f32(&o32, f32(0x80000000U), 1.0f); CF32("mz_f32", u32(o32), 0x80000000U);
    s_fdiv_f32(&o32, f32(0x00000001U), 1.0f); CF32("sub_f32", u32(o32), 0x00000001U);
    s_fdiv_f32(&o32, 1.0f, 0.0f); CF32("pinf_f32", u32(o32), 0x7f800000U);
    s_fdiv_f32(&o32, -1.0f, 0.0f); CF32("ninf_f32", u32(o32), 0xff800000U);
    s_fdiv_f64(&o64, f64(0x8000000000000000ULL), 1.0); CF64("mz_f64", u64(o64), 0x8000000000000000ULL);
    s_fdiv_f64(&o64, f64(1ULL), 1.0); CF64("sub_f64", u64(o64), 1ULL);
    s_fdiv_f64(&o64, 1.0, 0.0); CF64("pinf_f64", u64(o64), 0x7ff0000000000000ULL);
    s_fdiv_f64(&o64, -1.0, 0.0); CF64("ninf_f64", u64(o64), 0xfff0000000000000ULL);
    s_floor_f32(&o32, f32(0x80000000U)); CF32("floor_mz_f32", u32(o32), 0x80000000U);
    s_ceil_f64(&o64, f64(0x8000000000000000ULL)); CF64("ceil_mz_f64", u64(o64), 0x8000000000000000ULL);
    vec3_t vz = {f32(0x80000000U), 0.0f, 0.0f};
    s_veclen_f32(&o32, vz); CF32("veclen_z", u32(o32), 0x00000000U);
#if defined(_WIN32) || defined(__aarch64__)
    vec3_t v345 = {3.0f, 4.0f, 0.0f};
    s_veclen_f32(&o32, v345); CF32("veclen_345", u32(o32), u32(5.0f));
#else
    // Pre-existing SysV x86-64 ABI bug (tracked for follow-up PR-2): Clang lowers
    // `struct { float x, y, z; }` as `(<2 x float>, float)`, while Slime emits
    // `[3 x float]` (3 scalar xmm regs), dropping `y` (returns 3.0f instead of 5.0f).
#endif
    return 0;
}
"#;

    for (tag, opt_level) in [("O0", OptLevel::O0), ("O3", OptLevel::O3)] {
        let opts = CodegenOptions {
            target: Target::Native,
            opt_level,
            tree_shake: false,
            profile: BuildProfile::Release,
            ..CodegenOptions::default()
        };
        let ir = emit_module(&m, &opts).expect("emit IR").llvm_ir;
        for fname in ["s_fadd_f32", "s_fdiv_f32", "s_frem_f64", "s_sqrt_f32", "s_sqrt_add0_f64", "s_sqrt_inline_f32", "s_veclen_f32", "r_sqrt_f64"] {
            let body = fn_body(&ir, fname);
            for flag in [" fast ", " nnan ", " ninf ", " nsz ", " reassoc ", " contract ", " arcp ", " afn "] {
                assert!(!body.contains(flag), "{tag} {fname}: unexpected fast-math flag `{flag}`:\n{body}");
            }
        }
        // Assert sqrt paths actually emitted integer-domain bit-canon (`icmp ugt`), not bare `fcmp uno`.
        for fname in ["s_sqrt_f32", "s_sqrt_add0_f32", "r_sqrt_f32", "s_sqrt_f64", "s_sqrt_add0_f64", "r_sqrt_f64", "s_veclen_f32"] {
            let body = fn_body(&ir, fname);
            assert!(body.contains("icmp ugt"), "{tag} {fname}: expected bit-domain canon `icmp ugt`:\n{body}");
            assert!(!body.contains("fcmp uno"), "{tag} {fname}: unexpected FP-domain `fcmp uno` on sqrt path:\n{body}");
        }
        let out_dir = std::env::temp_dir().join(format!("v02_pra_adv_{tag}_{}", std::process::id()));
        fs::create_dir_all(&out_dir).expect("mkdir");
        let exe = out_dir.join("test_bin");
        compile_native(&ir, &exe, &opts, Some(harness)).expect("compile native");
        let out = Command::new(&exe).output().expect("run");
        let _ = fs::remove_dir_all(&out_dir);
        assert!(
            out.status.success(),
            "V02 PR A blind NaN-canon test failed at {tag}: status={} stderr={}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
    }
}
