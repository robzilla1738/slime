//! Reproducible 20-kernel V03 SIMD benchmark comparing:
//! 1. Slime scalar oracle (`-O3`, non-vectorized)
//! 2. V03 generated `@lanes` / `native_cpu` SIMD kernels (multi-version dispatched)
//! 3. Hand-tuned C intrinsic baselines (`<arm_neon.h>` on ARM64, `<immintrin.h>`
//!    AVX-512F on x86-64 with AVX-512F, SSE2 otherwise)
//!
//! Asserts 0 bit differences vs scalar across all 20 kernels (with non-power-of-two
//! count `65543`) and reports paired median + min-max timings and `hand_tuned / v03`.

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use slime_llvm::simd::lanes_ifconv::LanesOptions;
use slime_llvm::simd::multiversion::{default_tiers_for_triple, emit_multiversion_lanes};
use slime_llvm::simd::native_cpu::{emit_native_reduce_kernel, CpuElemTy, ReduceOp};
use slime_llvm::ResolvedCpu;
use slime_mir::{
    BinOp, ConstValue, Function, LocalId, Operand, Place, Rvalue, Span, Statement, Terminator,
    Type, UnOp,
};

fn host_triple() -> &'static str {
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "arm64-apple-darwin"
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        "x86_64-unknown-linux-gnu"
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        "aarch64-unknown-linux-gnu"
    } else {
        "x86_64-unknown-linux-gnu"
    }
}

fn llvm_tool(name: &str) -> PathBuf {
    let brew = PathBuf::from("/opt/homebrew/opt/llvm/bin").join(name);
    if brew.exists() {
        brew
    } else {
        PathBuf::from(name)
    }
}

fn mk_bin(name: &str, ty: Type, op: BinOp) -> Function {
    let sp = Span::synthetic();
    let mut f = Function::new(name, ty.clone(), sp);
    let a = LocalId(f.add_local("a", ty.clone(), false, sp).0);
    let b = LocalId(f.add_local("b", ty.clone(), false, sp).0);
    f.param_count = 2;
    let r = LocalId(f.add_local("r", ty, false, sp).0);
    let bb = f.add_block();
    f.entry_block = bb;
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(r),
        rvalue: Rvalue::BinaryOp {
            op,
            lhs: Operand::copy_local(a),
            rhs: Operand::copy_local(b),
        },
        span: sp,
    });
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::copy_local(r),
        span: sp,
    });
    f
}

fn build_20_kernels() -> Vec<Function> {
    let sp = Span::synthetic();
    let mut out = Vec::new();

    // 1. shade_f32: if depth > 1.0 { 0.0 } else { light * (1.0 - depth) }
    {
        let mut f = Function::new("k01_shade_f32", Type::F32, sp);
        let d = LocalId(f.add_local("d", Type::F32, false, sp).0);
        let l = LocalId(f.add_local("l", Type::F32, false, sp).0);
        f.param_count = 2;
        let c = LocalId(f.add_local("c", Type::Bool, false, sp).0);
        let s = LocalId(f.add_local("s", Type::F32, false, sp).0);
        let p = LocalId(f.add_local("p", Type::F32, false, sp).0);
        let b0 = f.add_block();
        let bt = f.add_block();
        let be = f.add_block();
        f.entry_block = b0;
        f.block_mut(b0).push(Statement::Assign { place: Place::local(c), rvalue: Rvalue::BinaryOp { op: BinOp::Gt, lhs: Operand::copy_local(d), rhs: Operand::Const(ConstValue::F32(1.0)) }, span: sp });
        f.block_mut(b0).set_term(Terminator::Branch { cond: Operand::copy_local(c), then_block: bt, else_block: be, span: sp });
        f.block_mut(bt).set_term(Terminator::Return { value: Operand::Const(ConstValue::F32(0.0)), span: sp });
        f.block_mut(be).push(Statement::Assign { place: Place::local(s), rvalue: Rvalue::BinaryOp { op: BinOp::FSub, lhs: Operand::Const(ConstValue::F32(1.0)), rhs: Operand::copy_local(d) }, span: sp });
        f.block_mut(be).push(Statement::Assign { place: Place::local(p), rvalue: Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(l), rhs: Operand::copy_local(s) }, span: sp });
        f.block_mut(be).set_term(Terminator::Return { value: Operand::copy_local(p), span: sp });
        out.push(f);
    }
    // 2. axpy_f32: a * b + 2.5f32
    {
        let mut f = Function::new("k02_axpy_f32", Type::F32, sp);
        let a = LocalId(f.add_local("a", Type::F32, false, sp).0);
        let b = LocalId(f.add_local("b", Type::F32, false, sp).0);
        f.param_count = 2;
        let t = LocalId(f.add_local("t", Type::F32, false, sp).0);
        let r = LocalId(f.add_local("r", Type::F32, false, sp).0);
        let bb = f.add_block();
        f.entry_block = bb;
        f.block_mut(bb).push(Statement::Assign { place: Place::local(t), rvalue: Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(a), rhs: Operand::copy_local(b) }, span: sp });
        f.block_mut(bb).push(Statement::Assign { place: Place::local(r), rvalue: Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(t), rhs: Operand::Const(ConstValue::F32(2.5)) }, span: sp });
        f.block_mut(bb).set_term(Terminator::Return { value: Operand::copy_local(r), span: sp });
        out.push(f);
    }
    // 3. relu_f32: if a > 0.0 { a } else { 0.0 }
    {
        let mut f = Function::new("k03_relu_f32", Type::F32, sp);
        let a = LocalId(f.add_local("a", Type::F32, false, sp).0);
        let _b = LocalId(f.add_local("b", Type::F32, false, sp).0);
        f.param_count = 2;
        let c = LocalId(f.add_local("c", Type::Bool, false, sp).0);
        let b0 = f.add_block();
        let bt = f.add_block();
        let be = f.add_block();
        f.entry_block = b0;
        f.block_mut(b0).push(Statement::Assign { place: Place::local(c), rvalue: Rvalue::BinaryOp { op: BinOp::Gt, lhs: Operand::copy_local(a), rhs: Operand::Const(ConstValue::F32(0.0)) }, span: sp });
        f.block_mut(b0).set_term(Terminator::Branch { cond: Operand::copy_local(c), then_block: bt, else_block: be, span: sp });
        f.block_mut(bt).set_term(Terminator::Return { value: Operand::copy_local(a), span: sp });
        f.block_mut(be).set_term(Terminator::Return { value: Operand::Const(ConstValue::F32(0.0)), span: sp });
        out.push(f);
    }
    // 4. leaky_relu_f32: if a > 0.0 { a } else { a * 0.01f32 }
    {
        let mut f = Function::new("k04_leaky_f32", Type::F32, sp);
        let a = LocalId(f.add_local("a", Type::F32, false, sp).0);
        let _b = LocalId(f.add_local("b", Type::F32, false, sp).0);
        f.param_count = 2;
        let c = LocalId(f.add_local("c", Type::Bool, false, sp).0);
        let s = LocalId(f.add_local("s", Type::F32, false, sp).0);
        let b0 = f.add_block();
        let bt = f.add_block();
        let be = f.add_block();
        f.entry_block = b0;
        f.block_mut(b0).push(Statement::Assign { place: Place::local(c), rvalue: Rvalue::BinaryOp { op: BinOp::Gt, lhs: Operand::copy_local(a), rhs: Operand::Const(ConstValue::F32(0.0)) }, span: sp });
        f.block_mut(b0).set_term(Terminator::Branch { cond: Operand::copy_local(c), then_block: bt, else_block: be, span: sp });
        f.block_mut(bt).set_term(Terminator::Return { value: Operand::copy_local(a), span: sp });
        f.block_mut(be).push(Statement::Assign { place: Place::local(s), rvalue: Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(a), rhs: Operand::Const(ConstValue::F32(0.01)) }, span: sp });
        f.block_mut(be).set_term(Terminator::Return { value: Operand::copy_local(s), span: sp });
        out.push(f);
    }
    // 5. clamp01_f32
    {
        let mut f = Function::new("k05_clamp_f32", Type::F32, sp);
        let a = LocalId(f.add_local("a", Type::F32, false, sp).0);
        let _b = LocalId(f.add_local("b", Type::F32, false, sp).0);
        f.param_count = 2;
        let c0 = LocalId(f.add_local("c0", Type::Bool, false, sp).0);
        let c1 = LocalId(f.add_local("c1", Type::Bool, false, sp).0);
        let b0 = f.add_block();
        let b_lt = f.add_block();
        let b_mid = f.add_block();
        let b_gt = f.add_block();
        let b_ok = f.add_block();
        f.entry_block = b0;
        f.block_mut(b0).push(Statement::Assign { place: Place::local(c0), rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(a), rhs: Operand::Const(ConstValue::F32(0.0)) }, span: sp });
        f.block_mut(b0).set_term(Terminator::Branch { cond: Operand::copy_local(c0), then_block: b_lt, else_block: b_mid, span: sp });
        f.block_mut(b_lt).set_term(Terminator::Return { value: Operand::Const(ConstValue::F32(0.0)), span: sp });
        f.block_mut(b_mid).push(Statement::Assign { place: Place::local(c1), rvalue: Rvalue::BinaryOp { op: BinOp::Gt, lhs: Operand::copy_local(a), rhs: Operand::Const(ConstValue::F32(1.0)) }, span: sp });
        f.block_mut(b_mid).set_term(Terminator::Branch { cond: Operand::copy_local(c1), then_block: b_gt, else_block: b_ok, span: sp });
        f.block_mut(b_gt).set_term(Terminator::Return { value: Operand::Const(ConstValue::F32(1.0)), span: sp });
        f.block_mut(b_ok).set_term(Terminator::Return { value: Operand::copy_local(a), span: sp });
        out.push(f);
    }
    // 6. abs_diff_f32
    {
        let mut f = Function::new("k06_absdiff_f32", Type::F32, sp);
        let a = LocalId(f.add_local("a", Type::F32, false, sp).0);
        let b = LocalId(f.add_local("b", Type::F32, false, sp).0);
        f.param_count = 2;
        let c = LocalId(f.add_local("c", Type::Bool, false, sp).0);
        let d1 = LocalId(f.add_local("d1", Type::F32, false, sp).0);
        let d2 = LocalId(f.add_local("d2", Type::F32, false, sp).0);
        let b0 = f.add_block();
        let bt = f.add_block();
        let be = f.add_block();
        f.entry_block = b0;
        f.block_mut(b0).push(Statement::Assign { place: Place::local(c), rvalue: Rvalue::BinaryOp { op: BinOp::Gt, lhs: Operand::copy_local(a), rhs: Operand::copy_local(b) }, span: sp });
        f.block_mut(b0).set_term(Terminator::Branch { cond: Operand::copy_local(c), then_block: bt, else_block: be, span: sp });
        f.block_mut(bt).push(Statement::Assign { place: Place::local(d1), rvalue: Rvalue::BinaryOp { op: BinOp::FSub, lhs: Operand::copy_local(a), rhs: Operand::copy_local(b) }, span: sp });
        f.block_mut(bt).set_term(Terminator::Return { value: Operand::copy_local(d1), span: sp });
        f.block_mut(be).push(Statement::Assign { place: Place::local(d2), rvalue: Rvalue::BinaryOp { op: BinOp::FSub, lhs: Operand::copy_local(b), rhs: Operand::copy_local(a) }, span: sp });
        f.block_mut(be).set_term(Terminator::Return { value: Operand::copy_local(d2), span: sp });
        out.push(f);
    }
    // 7. lerp_f32: a + (b - a) * 0.25f32
    {
        let mut f = Function::new("k07_lerp_f32", Type::F32, sp);
        let a = LocalId(f.add_local("a", Type::F32, false, sp).0);
        let b = LocalId(f.add_local("b", Type::F32, false, sp).0);
        f.param_count = 2;
        let d = LocalId(f.add_local("d", Type::F32, false, sp).0);
        let w = LocalId(f.add_local("w", Type::F32, false, sp).0);
        let r = LocalId(f.add_local("r", Type::F32, false, sp).0);
        let bb = f.add_block();
        f.entry_block = bb;
        f.block_mut(bb).push(Statement::Assign { place: Place::local(d), rvalue: Rvalue::BinaryOp { op: BinOp::FSub, lhs: Operand::copy_local(b), rhs: Operand::copy_local(a) }, span: sp });
        f.block_mut(bb).push(Statement::Assign { place: Place::local(w), rvalue: Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(d), rhs: Operand::Const(ConstValue::F32(0.25)) }, span: sp });
        f.block_mut(bb).push(Statement::Assign { place: Place::local(r), rvalue: Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(a), rhs: Operand::copy_local(w) }, span: sp });
        f.block_mut(bb).set_term(Terminator::Return { value: Operand::copy_local(r), span: sp });
        out.push(f);
    }
    // 8. smoothstep_unit_f32
    {
        let mut f = Function::new("k08_smooth_f32", Type::F32, sp);
        let a = LocalId(f.add_local("a", Type::F32, false, sp).0);
        let _b = LocalId(f.add_local("b", Type::F32, false, sp).0);
        f.param_count = 2;
        let c0 = LocalId(f.add_local("c0", Type::Bool, false, sp).0);
        let c1 = LocalId(f.add_local("c1", Type::Bool, false, sp).0);
        let t = LocalId(f.add_local("t", Type::F32, false, sp).0);
        let t2 = LocalId(f.add_local("t2", Type::F32, false, sp).0);
        let k = LocalId(f.add_local("k", Type::F32, false, sp).0);
        let s = LocalId(f.add_local("s", Type::F32, false, sp).0);
        let r = LocalId(f.add_local("r", Type::F32, false, sp).0);
        let b0 = f.add_block();
        let bl = f.add_block();
        let bm = f.add_block();
        let bg = f.add_block();
        let bo = f.add_block();
        let bd = f.add_block();
        f.entry_block = b0;
        f.block_mut(b0).push(Statement::Assign { place: Place::local(c0), rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(a), rhs: Operand::Const(ConstValue::F32(0.0)) }, span: sp });
        f.block_mut(b0).set_term(Terminator::Branch { cond: Operand::copy_local(c0), then_block: bl, else_block: bm, span: sp });
        f.block_mut(bl).push(Statement::Assign { place: Place::local(t), rvalue: Rvalue::Use(Operand::Const(ConstValue::F32(0.0))), span: sp });
        f.block_mut(bl).set_term(Terminator::Goto(bd));
        f.block_mut(bm).push(Statement::Assign { place: Place::local(c1), rvalue: Rvalue::BinaryOp { op: BinOp::Gt, lhs: Operand::copy_local(a), rhs: Operand::Const(ConstValue::F32(1.0)) }, span: sp });
        f.block_mut(bm).set_term(Terminator::Branch { cond: Operand::copy_local(c1), then_block: bg, else_block: bo, span: sp });
        f.block_mut(bg).push(Statement::Assign { place: Place::local(t), rvalue: Rvalue::Use(Operand::Const(ConstValue::F32(1.0))), span: sp });
        f.block_mut(bg).set_term(Terminator::Goto(bd));
        f.block_mut(bo).push(Statement::Assign { place: Place::local(t), rvalue: Rvalue::Use(Operand::copy_local(a)), span: sp });
        f.block_mut(bo).set_term(Terminator::Goto(bd));
        f.block_mut(bd).push(Statement::Assign { place: Place::local(t2), rvalue: Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(t), rhs: Operand::copy_local(t) }, span: sp });
        f.block_mut(bd).push(Statement::Assign { place: Place::local(k), rvalue: Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::Const(ConstValue::F32(2.0)), rhs: Operand::copy_local(t) }, span: sp });
        f.block_mut(bd).push(Statement::Assign { place: Place::local(s), rvalue: Rvalue::BinaryOp { op: BinOp::FSub, lhs: Operand::Const(ConstValue::F32(3.0)), rhs: Operand::copy_local(k) }, span: sp });
        f.block_mut(bd).push(Statement::Assign { place: Place::local(r), rvalue: Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(t2), rhs: Operand::copy_local(s) }, span: sp });
        f.block_mut(bd).set_term(Terminator::Return { value: Operand::copy_local(r), span: sp });
        out.push(f);
    }
    // 9. fmin_f32
    out.push(mk_bin("k09_fmin_f32", Type::F32, BinOp::FMin));
    // 10. fmax_f32
    out.push(mk_bin("k10_fmax_f32", Type::F32, BinOp::FMax));
    // 11. safe_div_f32: if b != 0.0 { a / b } else { 0.0 }
    {
        let mut f = Function::new("k11_sdiv_f32", Type::F32, sp);
        let a = LocalId(f.add_local("a", Type::F32, false, sp).0);
        let b = LocalId(f.add_local("b", Type::F32, false, sp).0);
        f.param_count = 2;
        let c = LocalId(f.add_local("c", Type::Bool, false, sp).0);
        let q = LocalId(f.add_local("q", Type::F32, false, sp).0);
        let b0 = f.add_block();
        let bt = f.add_block();
        let be = f.add_block();
        f.entry_block = b0;
        f.block_mut(b0).push(Statement::Assign { place: Place::local(c), rvalue: Rvalue::BinaryOp { op: BinOp::Ne, lhs: Operand::copy_local(b), rhs: Operand::Const(ConstValue::F32(0.0)) }, span: sp });
        f.block_mut(b0).set_term(Terminator::Branch { cond: Operand::copy_local(c), then_block: bt, else_block: be, span: sp });
        f.block_mut(bt).push(Statement::Assign { place: Place::local(q), rvalue: Rvalue::BinaryOp { op: BinOp::FDiv, lhs: Operand::copy_local(a), rhs: Operand::copy_local(b) }, span: sp });
        f.block_mut(bt).set_term(Terminator::Return { value: Operand::copy_local(q), span: sp });
        f.block_mut(be).set_term(Terminator::Return { value: Operand::Const(ConstValue::F32(0.0)), span: sp });
        out.push(f);
    }
    // 12. fog_falloff_f32: if a > 10.0 { 0.0 } else { b * (1.0 - a * 0.1) }
    {
        let mut f = Function::new("k12_fog_f32", Type::F32, sp);
        let a = LocalId(f.add_local("a", Type::F32, false, sp).0);
        let b = LocalId(f.add_local("b", Type::F32, false, sp).0);
        f.param_count = 2;
        let c = LocalId(f.add_local("c", Type::Bool, false, sp).0);
        let s = LocalId(f.add_local("s", Type::F32, false, sp).0);
        let d = LocalId(f.add_local("d", Type::F32, false, sp).0);
        let p = LocalId(f.add_local("p", Type::F32, false, sp).0);
        let b0 = f.add_block();
        let bt = f.add_block();
        let be = f.add_block();
        f.entry_block = b0;
        f.block_mut(b0).push(Statement::Assign { place: Place::local(c), rvalue: Rvalue::BinaryOp { op: BinOp::Gt, lhs: Operand::copy_local(a), rhs: Operand::Const(ConstValue::F32(10.0)) }, span: sp });
        f.block_mut(b0).set_term(Terminator::Branch { cond: Operand::copy_local(c), then_block: bt, else_block: be, span: sp });
        f.block_mut(bt).set_term(Terminator::Return { value: Operand::Const(ConstValue::F32(0.0)), span: sp });
        f.block_mut(be).push(Statement::Assign { place: Place::local(s), rvalue: Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(a), rhs: Operand::Const(ConstValue::F32(0.1)) }, span: sp });
        f.block_mut(be).push(Statement::Assign { place: Place::local(d), rvalue: Rvalue::BinaryOp { op: BinOp::FSub, lhs: Operand::Const(ConstValue::F32(1.0)), rhs: Operand::copy_local(s) }, span: sp });
        f.block_mut(be).push(Statement::Assign { place: Place::local(p), rvalue: Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(b), rhs: Operand::copy_local(d) }, span: sp });
        f.block_mut(be).set_term(Terminator::Return { value: Operand::copy_local(p), span: sp });
        out.push(f);
    }
    // 13. scale_bias_f64
    {
        let mut f = Function::new("k13_axpy_f64", Type::F64, sp);
        let a = LocalId(f.add_local("a", Type::F64, false, sp).0);
        let b = LocalId(f.add_local("b", Type::F64, false, sp).0);
        f.param_count = 2;
        let t = LocalId(f.add_local("t", Type::F64, false, sp).0);
        let r = LocalId(f.add_local("r", Type::F64, false, sp).0);
        let bb = f.add_block();
        f.entry_block = bb;
        f.block_mut(bb).push(Statement::Assign { place: Place::local(t), rvalue: Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(a), rhs: Operand::copy_local(b) }, span: sp });
        f.block_mut(bb).push(Statement::Assign { place: Place::local(r), rvalue: Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(t), rhs: Operand::Const(ConstValue::F64(1.5)) }, span: sp });
        f.block_mut(bb).set_term(Terminator::Return { value: Operand::copy_local(r), span: sp });
        out.push(f);
    }
    // 14. abs_branch_f64
    {
        let mut f = Function::new("k14_abs_f64", Type::F64, sp);
        let a = LocalId(f.add_local("a", Type::F64, false, sp).0);
        let _b = LocalId(f.add_local("b", Type::F64, false, sp).0);
        f.param_count = 2;
        let c = LocalId(f.add_local("c", Type::Bool, false, sp).0);
        let neg = LocalId(f.add_local("neg", Type::F64, false, sp).0);
        let b0 = f.add_block();
        let bt = f.add_block();
        let be = f.add_block();
        f.entry_block = b0;
        f.block_mut(b0).push(Statement::Assign { place: Place::local(c), rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(a), rhs: Operand::Const(ConstValue::F64(0.0)) }, span: sp });
        f.block_mut(b0).set_term(Terminator::Branch { cond: Operand::copy_local(c), then_block: bt, else_block: be, span: sp });
        f.block_mut(bt).push(Statement::Assign { place: Place::local(neg), rvalue: Rvalue::UnaryOp { op: UnOp::FNeg, operand: Operand::copy_local(a) }, span: sp });
        f.block_mut(bt).set_term(Terminator::Return { value: Operand::copy_local(neg), span: sp });
        f.block_mut(be).set_term(Terminator::Return { value: Operand::copy_local(a), span: sp });
        out.push(f);
    }
    // 15. add_wrap_i32
    out.push(mk_bin("k15_wadd_i32", Type::I32, BinOp::WrapAdd));
    // 16. relu_i32
    {
        let mut f = Function::new("k16_relu_i32", Type::I32, sp);
        let a = LocalId(f.add_local("a", Type::I32, false, sp).0);
        let _b = LocalId(f.add_local("b", Type::I32, false, sp).0);
        f.param_count = 2;
        let c = LocalId(f.add_local("c", Type::Bool, false, sp).0);
        let b0 = f.add_block();
        let bt = f.add_block();
        let be = f.add_block();
        f.entry_block = b0;
        f.block_mut(b0).push(Statement::Assign { place: Place::local(c), rvalue: Rvalue::BinaryOp { op: BinOp::Gt, lhs: Operand::copy_local(a), rhs: Operand::Const(ConstValue::I32(0)) }, span: sp });
        f.block_mut(b0).set_term(Terminator::Branch { cond: Operand::copy_local(c), then_block: bt, else_block: be, span: sp });
        f.block_mut(bt).set_term(Terminator::Return { value: Operand::copy_local(a), span: sp });
        f.block_mut(be).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp });
        out.push(f);
    }
    // 17. saxpy_checked_i32: a * b + a
    {
        let mut f = Function::new("k17_caxpy_i32", Type::I32, sp);
        let a = LocalId(f.add_local("a", Type::I32, false, sp).0);
        let b = LocalId(f.add_local("b", Type::I32, false, sp).0);
        f.param_count = 2;
        let p = LocalId(f.add_local("p", Type::I32, false, sp).0);
        let r = LocalId(f.add_local("r", Type::I32, false, sp).0);
        let bb = f.add_block();
        f.entry_block = bb;
        f.block_mut(bb).push(Statement::Assign { place: Place::local(p), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedMul, lhs: Operand::copy_local(a), rhs: Operand::copy_local(b) }, span: sp });
        f.block_mut(bb).push(Statement::Assign { place: Place::local(r), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(p), rhs: Operand::copy_local(a) }, span: sp });
        f.block_mut(bb).set_term(Terminator::Return { value: Operand::copy_local(r), span: sp });
        out.push(f);
    }
    // 18. bitmix_u32: (a ^ b) & (a | 0x55aa55aa)
    {
        let mut f = Function::new("k18_bitmix_u32", Type::U32, sp);
        let a = LocalId(f.add_local("a", Type::U32, false, sp).0);
        let b = LocalId(f.add_local("b", Type::U32, false, sp).0);
        f.param_count = 2;
        let x = LocalId(f.add_local("x", Type::U32, false, sp).0);
        let o = LocalId(f.add_local("o", Type::U32, false, sp).0);
        let r = LocalId(f.add_local("r", Type::U32, false, sp).0);
        let bb = f.add_block();
        f.entry_block = bb;
        f.block_mut(bb).push(Statement::Assign { place: Place::local(x), rvalue: Rvalue::BinaryOp { op: BinOp::BitXor, lhs: Operand::copy_local(a), rhs: Operand::copy_local(b) }, span: sp });
        f.block_mut(bb).push(Statement::Assign { place: Place::local(o), rvalue: Rvalue::BinaryOp { op: BinOp::BitOr, lhs: Operand::copy_local(a), rhs: Operand::Const(ConstValue::U32(0x55aa_55aa)) }, span: sp });
        f.block_mut(bb).push(Statement::Assign { place: Place::local(r), rvalue: Rvalue::BinaryOp { op: BinOp::BitAnd, lhs: Operand::copy_local(x), rhs: Operand::copy_local(o) }, span: sp });
        f.block_mut(bb).set_term(Terminator::Return { value: Operand::copy_local(r), span: sp });
        out.push(f);
    }
    // 19. sub_clamp_i32: let d = a.wrapping_sub(b); if d < 0 { 0 } else { d }
    {
        let mut f = Function::new("k19_subclamp_i32", Type::I32, sp);
        let a = LocalId(f.add_local("a", Type::I32, false, sp).0);
        let b = LocalId(f.add_local("b", Type::I32, false, sp).0);
        f.param_count = 2;
        let d = LocalId(f.add_local("d", Type::I32, false, sp).0);
        let c = LocalId(f.add_local("c", Type::Bool, false, sp).0);
        let b0 = f.add_block();
        let bt = f.add_block();
        let be = f.add_block();
        f.entry_block = b0;
        f.block_mut(b0).push(Statement::Assign { place: Place::local(d), rvalue: Rvalue::BinaryOp { op: BinOp::WrapSub, lhs: Operand::copy_local(a), rhs: Operand::copy_local(b) }, span: sp });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(c), rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(d), rhs: Operand::Const(ConstValue::I32(0)) }, span: sp });
        f.block_mut(b0).set_term(Terminator::Branch { cond: Operand::copy_local(c), then_block: bt, else_block: be, span: sp });
        f.block_mut(bt).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp });
        f.block_mut(be).set_term(Terminator::Return { value: Operand::copy_local(d), span: sp });
        out.push(f);
    }
    out
}

fn main() {
    let strict_nan = std::env::args().any(|a| a == "--strict-nan");
    let triple = host_triple();
    let tiers = default_tiers_for_triple(triple, false);
    let funcs = build_20_kernels();
    let mut decls = BTreeSet::new();
    let mut attrs = Vec::new();
    let mut body = String::new();
    let mut ctors = Vec::new();
    let opts = LanesOptions {
        strict_nan,
        explicit_lanes: None,
        scalar_loop_md: 0,
        cold_true_md: None,
    };
    let mut next_attr = 1usize;
    for f in &funcs {
        let mv = emit_multiversion_lanes(f, &f.name, triple, &tiers, opts, next_attr)
            .unwrap_or_else(|e| panic!("emit {}: {e}", f.name));
        next_attr += mv.attr_groups.len();
        decls.extend(mv.decls);
        attrs.extend(mv.attr_groups);
        for line in mv.ir.lines() {
            if !line.starts_with("@llvm.global_ctors") {
                body.push_str(line);
                body.push('\n');
            }
        }
        if !triple.starts_with("wasm32") {
            ctors.push(format!(
                "{{ i32, ptr, ptr }} {{ i32 65535, ptr @{}_startup_init, ptr null }}",
                f.name
            ));
        }
    }

    // Kernel 20: deterministic 16-lane tree sum reduction (`f32`) via native_cpu.
    let resolved = if triple.starts_with("x86_64") {
        ResolvedCpu::with_features("x86-64-v4", "x86-64", vec!["+sse2".into(), "+avx2".into(), "+avx512f".into()])
    } else {
        ResolvedCpu::with_features("apple-m1", "apple-m1", vec!["+neon".into()])
    };
    let red = emit_native_reduce_kernel("k20_sum_f32", ReduceOp::FAdd, CpuElemTy::F32, triple, &resolved, None, 0)
        .expect("emit reduce");
    decls.extend(red.decls);
    body.push_str(&red.ir);

    let mut ir = format!("target triple = \"{triple}\"\ndeclare void @__slime_trap(i32) cold noreturn nounwind\n");
    for d in decls {
        ir.push_str(&d);
        ir.push('\n');
    }
    ir.push_str(&body);
    ir.push_str(&format!(
        "\n@llvm.global_ctors = appending global [{} x {{ i32, ptr, ptr }}] [{}]\n\
         !0 = distinct !{{!0, !1}}\n!1 = !{{!\"llvm.loop.vectorize.enable\", i1 false}}\n",
        ctors.len(),
        ctors.join(", ")
    ));
    let feat_str = resolved.features.join(",");
    ir.push_str(&format!("attributes #0 = {{ \"target-cpu\"=\"{}\" \"target-features\"=\"{feat_str}\" }}\n", resolved.cpu));
    for a in attrs {
        ir.push_str(&a);
        ir.push('\n');
    }

    let dir = std::env::temp_dir().join(format!("slime-v03-bench20-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create bench dir");
    let ll = dir.join("bench20.ll");
    let c_path = dir.join("bench20.c");
    let exe = dir.join("bench20");
    fs::write(&ll, &ir).expect("write bench20.ll");
    fs::write(&c_path, BENCH_C).expect("write bench20.c");

    let clang = llvm_tool("clang");
    let clang_bin = if clang.exists() { clang } else { PathBuf::from("clang") };
    let mut cmd = Command::new(&clang_bin);
    cmd.args(["-O3", "-ffp-contract=off"]);
    if cfg!(target_arch = "x86_64") {
        cmd.args(["-mavx512f", "-mavx512dq", "-mavx512bw", "-mavx512vl"]);
    }
    cmd.args(["-x", "ir"]).arg(&ll).args(["-x", "c"]).arg(&c_path).args(["-o"]).arg(&exe);
    let out = cmd.output().expect("compile bench20");
    assert!(out.status.success(), "compile failed:\n{}", String::from_utf8_lossy(&out.stderr));

    let run = Command::new(&exe).output().expect("run bench20");
    println!("{}", String::from_utf8_lossy(&run.stdout));
    eprint!("{}", String::from_utf8_lossy(&run.stderr));
    let _ = fs::remove_dir_all(&dir);
    assert!(run.status.success(), "bench20 exited {:?}", run.status);
}

const BENCH_C: &str = r#"
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#if defined(__aarch64__)
#include <arm_neon.h>
#elif defined(__x86_64__)
#include <immintrin.h>
#endif

void __slime_trap(int32_t code) { fprintf(stderr, "TRAP %d\n", code); abort(); }

#define N 65543
#define ROUNDS 15
#define ITERS 64

static double now_ns(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (double)ts.tv_sec * 1e9 + (double)ts.tv_nsec;
}
static int cmp_dbl(const void *a, const void *b) {
    double x = *(const double *)a, y = *(const double *)b;
    return (x > y) - (x < y);
}
static uint32_t f32b(float v) { uint32_t u; memcpy(&u, &v, 4); return u; }
static uint64_t f64b(double v) { uint64_t u; memcpy(&u, &v, 8); return u; }
static float scalar_fmin_f32(float x, float y) {
    int xn = (x != x), yn = (y != y);
    if (xn && yn) { float q; uint32_t b = 0x7fc00000u; memcpy(&q, &b, 4); return q; }
    if (xn) return y;
    if (yn) return x;
    if (x == y) { uint32_t r = f32b(x) | f32b(y); float f; memcpy(&f, &r, 4); return f; }
    return (x < y) ? x : y;
}
static float scalar_fmax_f32(float x, float y) {
    int xn = (x != x), yn = (y != y);
    if (xn && yn) { float q; uint32_t b = 0x7fc00000u; memcpy(&q, &b, 4); return q; }
    if (xn) return y;
    if (yn) return x;
    if (x == y) { uint32_t r = f32b(x) & f32b(y); float f; memcpy(&f, &r, 4); return f; }
    return (x > y) ? x : y;
}

extern int32_t k01_shade_f32_selected_tier(void);
#define DECL_MAP(name, ty) \
    extern int32_t name##_scalar(int32_t, const ty*, const ty*, ty*); \
    extern int32_t name##_dispatch(int32_t, const ty*, const ty*, ty*);

DECL_MAP(k01_shade_f32, float)
DECL_MAP(k02_axpy_f32, float)
DECL_MAP(k03_relu_f32, float)
DECL_MAP(k04_leaky_f32, float)
DECL_MAP(k05_clamp_f32, float)
DECL_MAP(k06_absdiff_f32, float)
DECL_MAP(k07_lerp_f32, float)
DECL_MAP(k08_smooth_f32, float)
DECL_MAP(k09_fmin_f32, float)
DECL_MAP(k10_fmax_f32, float)
DECL_MAP(k11_sdiv_f32, float)
DECL_MAP(k12_fog_f32, float)
DECL_MAP(k13_axpy_f64, double)
DECL_MAP(k14_abs_f64, double)
DECL_MAP(k15_wadd_i32, int32_t)
DECL_MAP(k16_relu_i32, int32_t)
DECL_MAP(k17_caxpy_i32, int32_t)
DECL_MAP(k18_bitmix_u32, uint32_t)
DECL_MAP(k19_subclamp_i32, int32_t)
extern int32_t k20_sum_f32_scalar(int32_t, const float*, float*);
extern int32_t k20_sum_f32_simd(int32_t, const float*, float*);

/* Hand-tuned reference SIMD kernels */
#if defined(__aarch64__)
static void ht_k01_shade_f32(int n, const float *a, const float *b, float *o) {
    float32x4_t one = vdupq_n_f32(1.0f), zero = vdupq_n_f32(0.0f);
    int i = 0; for (; i + 4 <= n; i += 4) {
        float32x4_t d = vld1q_f32(a + i), l = vld1q_f32(b + i);
        vst1q_f32(o + i, vbslq_f32(vcgtq_f32(d, one), zero, vmulq_f32(l, vsubq_f32(one, d))));
    } for (; i < n; i++) o[i] = a[i] > 1.0f ? 0.0f : b[i] * (1.0f - a[i]);
}
static void ht_k02_axpy_f32(int n, const float *a, const float *b, float *o) {
    float32x4_t c = vdupq_n_f32(2.5f);
    int i = 0; for (; i + 4 <= n; i += 4) vst1q_f32(o + i, vaddq_f32(vmulq_f32(vld1q_f32(a + i), vld1q_f32(b + i)), c));
    for (; i < n; i++) o[i] = a[i] * b[i] + 2.5f;
}
static void ht_k03_relu_f32(int n, const float *a, const float *b, float *o) {
    (void)b; float32x4_t z = vdupq_n_f32(0.0f);
    int i = 0; for (; i + 4 <= n; i += 4) { float32x4_t x = vld1q_f32(a + i); vst1q_f32(o + i, vbslq_f32(vcgtq_f32(x, z), x, z)); }
    for (; i < n; i++) o[i] = a[i] > 0.0f ? a[i] : 0.0f;
}
static void ht_k04_leaky_f32(int n, const float *a, const float *b, float *o) {
    (void)b; float32x4_t z = vdupq_n_f32(0.0f), k = vdupq_n_f32(0.01f);
    int i = 0; for (; i + 4 <= n; i += 4) { float32x4_t x = vld1q_f32(a + i); vst1q_f32(o + i, vbslq_f32(vcgtq_f32(x, z), x, vmulq_f32(x, k))); }
    for (; i < n; i++) o[i] = a[i] > 0.0f ? a[i] : a[i] * 0.01f;
}
static void ht_k05_clamp_f32(int n, const float *a, const float *b, float *o) {
    (void)b; float32x4_t z = vdupq_n_f32(0.0f), one = vdupq_n_f32(1.0f);
    int i = 0; for (; i + 4 <= n; i += 4) {
        float32x4_t x = vld1q_f32(a + i);
        float32x4_t hi = vbslq_f32(vcgtq_f32(x, one), one, x);
        vst1q_f32(o + i, vbslq_f32(vcltq_f32(x, z), z, hi));
    } for (; i < n; i++) o[i] = a[i] < 0.0f ? 0.0f : (a[i] > 1.0f ? 1.0f : a[i]);
}
static void ht_k06_absdiff_f32(int n, const float *a, const float *b, float *o) {
    int i = 0; for (; i + 4 <= n; i += 4) {
        float32x4_t x = vld1q_f32(a + i), y = vld1q_f32(b + i);
        vst1q_f32(o + i, vbslq_f32(vcgtq_f32(x, y), vsubq_f32(x, y), vsubq_f32(y, x)));
    } for (; i < n; i++) o[i] = a[i] > b[i] ? a[i] - b[i] : b[i] - a[i];
}
static void ht_k07_lerp_f32(int n, const float *a, const float *b, float *o) {
    float32x4_t t = vdupq_n_f32(0.25f);
    int i = 0; for (; i + 4 <= n; i += 4) {
        float32x4_t x = vld1q_f32(a + i), y = vld1q_f32(b + i);
        vst1q_f32(o + i, vaddq_f32(x, vmulq_f32(vsubq_f32(y, x), t)));
    } for (; i < n; i++) o[i] = a[i] + (b[i] - a[i]) * 0.25f;
}
static void ht_k08_smooth_f32(int n, const float *a, const float *b, float *o) {
    (void)b; float32x4_t z = vdupq_n_f32(0.0f), one = vdupq_n_f32(1.0f), two = vdupq_n_f32(2.0f), three = vdupq_n_f32(3.0f);
    int i = 0; for (; i + 4 <= n; i += 4) {
        float32x4_t x = vld1q_f32(a + i);
        float32x4_t t = vbslq_f32(vcltq_f32(x, z), z, vbslq_f32(vcgtq_f32(x, one), one, x));
        vst1q_f32(o + i, vmulq_f32(vmulq_f32(t, t), vsubq_f32(three, vmulq_f32(two, t))));
    } for (; i < n; i++) { float t = a[i] < 0.0f ? 0.0f : (a[i] > 1.0f ? 1.0f : a[i]); o[i] = (t * t) * (3.0f - 2.0f * t); }
}
static void ht_k09_fmin_f32(int n, const float *a, const float *b, float *o) {
    /* Exact IEEE-754 fmin (-0.0 < +0.0, number-preferred incl. sNaN, canonical qNaN). */
    uint32x4_t qnan = vdupq_n_u32(0x7fc00000u);
    int i = 0; for (; i + 4 <= n; i += 4) {
        float32x4_t x = vld1q_f32(a + i), y = vld1q_f32(b + i);
        uint32x4_t an = vmvnq_u32(vceqq_f32(x, x));
        uint32x4_t bn = vmvnq_u32(vceqq_f32(y, y));
        uint32x4_t both = vandq_u32(an, bn);
        uint32x4_t lt = vcltq_f32(x, y);
        uint32x4_t eq = vceqq_f32(x, y);
        uint32x4_t xi = vreinterpretq_u32_f32(x), yi = vreinterpretq_u32_f32(y);
        uint32x4_t s = vbslq_u32(lt, xi, yi);
        s = vbslq_u32(eq, vorrq_u32(xi, yi), s);
        s = vbslq_u32(an, yi, s);
        s = vbslq_u32(bn, xi, s);
        vst1q_f32(o + i, vreinterpretq_f32_u32(vbslq_u32(both, qnan, s)));
    } for (; i < n; i++) o[i] = scalar_fmin_f32(a[i], b[i]);
}
static void ht_k10_fmax_f32(int n, const float *a, const float *b, float *o) {
    /* Exact IEEE-754 fmax (-0.0 < +0.0, number-preferred incl. sNaN, canonical qNaN). */
    uint32x4_t qnan = vdupq_n_u32(0x7fc00000u);
    int i = 0; for (; i + 4 <= n; i += 4) {
        float32x4_t x = vld1q_f32(a + i), y = vld1q_f32(b + i);
        uint32x4_t an = vmvnq_u32(vceqq_f32(x, x));
        uint32x4_t bn = vmvnq_u32(vceqq_f32(y, y));
        uint32x4_t both = vandq_u32(an, bn);
        uint32x4_t gt = vcgtq_f32(x, y);
        uint32x4_t eq = vceqq_f32(x, y);
        uint32x4_t xi = vreinterpretq_u32_f32(x), yi = vreinterpretq_u32_f32(y);
        uint32x4_t s = vbslq_u32(gt, xi, yi);
        s = vbslq_u32(eq, vandq_u32(xi, yi), s);
        s = vbslq_u32(an, yi, s);
        s = vbslq_u32(bn, xi, s);
        vst1q_f32(o + i, vreinterpretq_f32_u32(vbslq_u32(both, qnan, s)));
    } for (; i < n; i++) o[i] = scalar_fmax_f32(a[i], b[i]);
}
static void ht_k11_sdiv_f32(int n, const float *a, const float *b, float *o) {
    float32x4_t z = vdupq_n_f32(0.0f);
    int i = 0; for (; i + 4 <= n; i += 4) {
        float32x4_t x = vld1q_f32(a + i), y = vld1q_f32(b + i);
        vst1q_f32(o + i, vbslq_f32(vceqq_f32(y, z), z, vdivq_f32(x, y)));
    } for (; i < n; i++) o[i] = b[i] != 0.0f ? a[i] / b[i] : 0.0f;
}
static void ht_k12_fog_f32(int n, const float *a, const float *b, float *o) {
    float32x4_t ten = vdupq_n_f32(10.0f), z = vdupq_n_f32(0.0f), one = vdupq_n_f32(1.0f), pt1 = vdupq_n_f32(0.1f);
    int i = 0; for (; i + 4 <= n; i += 4) {
        float32x4_t x = vld1q_f32(a + i), y = vld1q_f32(b + i);
        vst1q_f32(o + i, vbslq_f32(vcgtq_f32(x, ten), z, vmulq_f32(y, vsubq_f32(one, vmulq_f32(x, pt1)))));
    } for (; i < n; i++) o[i] = a[i] > 10.0f ? 0.0f : b[i] * (1.0f - a[i] * 0.1f);
}
static void ht_k13_axpy_f64(int n, const double *a, const double *b, double *o) {
    float64x2_t c = vdupq_n_f64(1.5);
    int i = 0; for (; i + 2 <= n; i += 2) vst1q_f64(o + i, vaddq_f64(vmulq_f64(vld1q_f64(a + i), vld1q_f64(b + i)), c));
    for (; i < n; i++) o[i] = a[i] * b[i] + 1.5;
}
static void ht_k14_abs_f64(int n, const double *a, const double *b, double *o) {
    (void)b; float64x2_t z = vdupq_n_f64(0.0);
    int i = 0; for (; i + 2 <= n; i += 2) { float64x2_t x = vld1q_f64(a + i); vst1q_f64(o + i, vbslq_f64(vcltq_f64(x, z), vnegq_f64(x), x)); }
    for (; i < n; i++) o[i] = a[i] < 0.0 ? -a[i] : a[i];
}
static void ht_k15_wadd_i32(int n, const int32_t *a, const int32_t *b, int32_t *o) {
    int i = 0; for (; i + 4 <= n; i += 4) vst1q_s32(o + i, vaddq_s32(vld1q_s32(a + i), vld1q_s32(b + i)));
    for (; i < n; i++) o[i] = (int32_t)((uint32_t)a[i] + (uint32_t)b[i]);
}
static void ht_k16_relu_i32(int n, const int32_t *a, const int32_t *b, int32_t *o) {
    (void)b; int32x4_t z = vdupq_n_s32(0);
    int i = 0; for (; i + 4 <= n; i += 4) vst1q_s32(o + i, vmaxq_s32(vld1q_s32(a + i), z));
    for (; i < n; i++) o[i] = a[i] > 0 ? a[i] : 0;
}
static void ht_k17_caxpy_i32(int n, const int32_t *a, const int32_t *b, int32_t *o) {
    /* Apples-to-apples checked i32 overflow (per A33). */
    int i = 0; for (; i + 4 <= n; i += 4) {
        int32x4_t x = vld1q_s32(a + i), y = vld1q_s32(b + i);
        int64x2_t pl = vmull_s32(vget_low_s32(x), vget_low_s32(y));
        int64x2_t ph = vmull_high_s32(x, y);
        int32x4_t p = vmulq_s32(x, y);
        int32x4_t hi = vuzp2q_s32(vreinterpretq_s32_s64(pl), vreinterpretq_s32_s64(ph));
        uint32x4_t mo = vmvnq_u32(vceqq_s32(hi, vshrq_n_s32(p, 31)));
        int32x4_t s = vaddq_s32(p, x);
        uint32x4_t so = vmvnq_u32(vceqq_s32(s, vqaddq_s32(p, x)));
        if (vmaxvq_u32(vorrq_u32(mo, so))) __slime_trap(1);
        vst1q_s32(o + i, s);
    }
    for (; i < n; i++) {
        int32_t p, r;
        if (__builtin_mul_overflow(a[i], b[i], &p) || __builtin_add_overflow(p, a[i], &r)) __slime_trap(1);
        o[i] = r;
    }
}
static void ht_k18_bitmix_u32(int n, const uint32_t *a, const uint32_t *b, uint32_t *o) {
    uint32x4_t m = vdupq_n_u32(0x55aa55aau);
    int i = 0; for (; i + 4 <= n; i += 4) { uint32x4_t x = vld1q_u32(a + i), y = vld1q_u32(b + i); vst1q_u32(o + i, vandq_u32(veorq_u32(x, y), vorrq_u32(x, m))); }
    for (; i < n; i++) o[i] = (a[i] ^ b[i]) & (a[i] | 0x55aa55aau);
}
static void ht_k19_subclamp_i32(int n, const int32_t *a, const int32_t *b, int32_t *o) {
    int32x4_t z = vdupq_n_s32(0);
    int i = 0; for (; i + 4 <= n; i += 4) vst1q_s32(o + i, vmaxq_s32(vsubq_s32(vld1q_s32(a + i), vld1q_s32(b + i)), z));
    for (; i < n; i++) { int32_t d = (int32_t)((uint32_t)a[i] - (uint32_t)b[i]); o[i] = d < 0 ? 0 : d; }
}
static float ht_k20_sum_f32(int n, const float *a) {
    float32x4_t v0 = vdupq_n_f32(0), v1 = v0, v2 = v0, v3 = v0;
    int i = 0; for (; i + 16 <= n; i += 16) {
        v0 = vaddq_f32(v0, vld1q_f32(a + i)); v1 = vaddq_f32(v1, vld1q_f32(a + i + 4));
        v2 = vaddq_f32(v2, vld1q_f32(a + i + 8)); v3 = vaddq_f32(v3, vld1q_f32(a + i + 12));
    }
    float lanes[16]; vst1q_f32(lanes, v0); vst1q_f32(lanes + 4, v1); vst1q_f32(lanes + 8, v2); vst1q_f32(lanes + 12, v3);
    for (; i < n; i++) lanes[i & 15] += a[i];
    for (int s = 8; s > 0; s >>= 1) for (int k = 0; k < s; k++) lanes[k] = lanes[k*2] + lanes[k*2+1];
    return lanes[0];
}
#elif defined(__x86_64__)
static void ht_k01_shade_f32(int n, const float *a, const float *b, float *o) {
    __m512 one = _mm512_set1_ps(1.0f), zero = _mm512_setzero_ps();
    int i = 0; for (; i + 16 <= n; i += 16) {
        __m512 d = _mm512_loadu_ps(a + i), l = _mm512_loadu_ps(b + i);
        __mmask16 m = _mm512_cmp_ps_mask(d, one, _CMP_GT_OQ);
        _mm512_storeu_ps(o + i, _mm512_mask_blend_ps(m, _mm512_mul_ps(l, _mm512_sub_ps(one, d)), zero));
    } for (; i < n; i++) o[i] = a[i] > 1.0f ? 0.0f : b[i] * (1.0f - a[i]);
}
static void ht_k02_axpy_f32(int n, const float *a, const float *b, float *o) {
    __m512 c = _mm512_set1_ps(2.5f);
    int i = 0; for (; i + 16 <= n; i += 16) _mm512_storeu_ps(o + i, _mm512_add_ps(_mm512_mul_ps(_mm512_loadu_ps(a + i), _mm512_loadu_ps(b + i)), c));
    for (; i < n; i++) o[i] = a[i] * b[i] + 2.5f;
}
static void ht_k03_relu_f32(int n, const float *a, const float *b, float *o) {
    (void)b; __m512 z = _mm512_setzero_ps();
    int i = 0; for (; i + 16 <= n; i += 16) { __m512 x = _mm512_loadu_ps(a + i); _mm512_storeu_ps(o + i, _mm512_mask_blend_ps(_mm512_cmp_ps_mask(x, z, _CMP_GT_OQ), z, x)); }
    for (; i < n; i++) o[i] = a[i] > 0.0f ? a[i] : 0.0f;
}
static void ht_k04_leaky_f32(int n, const float *a, const float *b, float *o) {
    (void)b; __m512 z = _mm512_setzero_ps(), k = _mm512_set1_ps(0.01f);
    int i = 0; for (; i + 16 <= n; i += 16) { __m512 x = _mm512_loadu_ps(a + i); _mm512_storeu_ps(o + i, _mm512_mask_blend_ps(_mm512_cmp_ps_mask(x, z, _CMP_GT_OQ), _mm512_mul_ps(x, k), x)); }
    for (; i < n; i++) o[i] = a[i] > 0.0f ? a[i] : a[i] * 0.01f;
}
static void ht_k05_clamp_f32(int n, const float *a, const float *b, float *o) {
    (void)b; __m512 z = _mm512_setzero_ps(), one = _mm512_set1_ps(1.0f);
    int i = 0; for (; i + 16 <= n; i += 16) {
        __m512 x = _mm512_loadu_ps(a + i);
        __m512 hi = _mm512_mask_blend_ps(_mm512_cmp_ps_mask(x, one, _CMP_GT_OQ), x, one);
        _mm512_storeu_ps(o + i, _mm512_mask_blend_ps(_mm512_cmp_ps_mask(x, z, _CMP_LT_OQ), hi, z));
    } for (; i < n; i++) o[i] = a[i] < 0.0f ? 0.0f : (a[i] > 1.0f ? 1.0f : a[i]);
}
static void ht_k06_absdiff_f32(int n, const float *a, const float *b, float *o) {
    int i = 0; for (; i + 16 <= n; i += 16) {
        __m512 x = _mm512_loadu_ps(a + i), y = _mm512_loadu_ps(b + i);
        _mm512_storeu_ps(o + i, _mm512_mask_blend_ps(_mm512_cmp_ps_mask(x, y, _CMP_GT_OQ), _mm512_sub_ps(y, x), _mm512_sub_ps(x, y)));
    } for (; i < n; i++) o[i] = a[i] > b[i] ? a[i] - b[i] : b[i] - a[i];
}
static void ht_k07_lerp_f32(int n, const float *a, const float *b, float *o) {
    __m512 t = _mm512_set1_ps(0.25f);
    int i = 0; for (; i + 16 <= n; i += 16) { __m512 x = _mm512_loadu_ps(a + i), y = _mm512_loadu_ps(b + i); _mm512_storeu_ps(o + i, _mm512_add_ps(x, _mm512_mul_ps(_mm512_sub_ps(y, x), t))); }
    for (; i < n; i++) o[i] = a[i] + (b[i] - a[i]) * 0.25f;
}
static void ht_k08_smooth_f32(int n, const float *a, const float *b, float *o) {
    (void)b; __m512 z = _mm512_setzero_ps(), one = _mm512_set1_ps(1.0f), two = _mm512_set1_ps(2.0f), three = _mm512_set1_ps(3.0f);
    int i = 0; for (; i + 16 <= n; i += 16) {
        __m512 x = _mm512_loadu_ps(a + i);
        __m512 t = _mm512_mask_blend_ps(_mm512_cmp_ps_mask(x, z, _CMP_LT_OQ), _mm512_mask_blend_ps(_mm512_cmp_ps_mask(x, one, _CMP_GT_OQ), x, one), z);
        _mm512_storeu_ps(o + i, _mm512_mul_ps(_mm512_mul_ps(t, t), _mm512_sub_ps(three, _mm512_mul_ps(two, t))));
    } for (; i < n; i++) { float t = a[i] < 0.0f ? 0.0f : (a[i] > 1.0f ? 1.0f : a[i]); o[i] = (t * t) * (3.0f - 2.0f * t); }
}
static void ht_k09_fmin_f32(int n, const float *a, const float *b, float *o) {
    /* Exact IEEE-754 fmin (-0.0 < +0.0, number-preferred, canonical qNaN). */
    __m512i qnan = _mm512_set1_epi32(0x7fc00000);
    int i = 0; for (; i + 16 <= n; i += 16) {
        __m512 x = _mm512_loadu_ps(a + i), y = _mm512_loadu_ps(b + i);
        __mmask16 an = _mm512_cmp_ps_mask(x, x, _CMP_UNORD_Q);
        __mmask16 bn = _mm512_cmp_ps_mask(y, y, _CMP_UNORD_Q);
        __mmask16 lt = _mm512_cmp_ps_mask(x, y, _CMP_LT_OQ);
        __mmask16 eq = _mm512_cmp_ps_mask(x, y, _CMP_EQ_OQ);
        __m512 tie = _mm512_castsi512_ps(_mm512_or_si512(_mm512_castps_si512(x), _mm512_castps_si512(y)));
        __m512 r = _mm512_mask_blend_ps(lt, y, x);
        r = _mm512_mask_blend_ps(eq, r, tie);
        r = _mm512_mask_blend_ps(an, r, y);
        r = _mm512_mask_blend_ps(bn, r, x);
        r = _mm512_mask_blend_ps(an & bn, r, _mm512_castsi512_ps(qnan));
        _mm512_storeu_ps(o + i, r);
    } for (; i < n; i++) o[i] = scalar_fmin_f32(a[i], b[i]);
}
static void ht_k10_fmax_f32(int n, const float *a, const float *b, float *o) {
    /* Exact IEEE-754 fmax (-0.0 < +0.0, number-preferred, canonical qNaN). */
    __m512i qnan = _mm512_set1_epi32(0x7fc00000);
    int i = 0; for (; i + 16 <= n; i += 16) {
        __m512 x = _mm512_loadu_ps(a + i), y = _mm512_loadu_ps(b + i);
        __mmask16 an = _mm512_cmp_ps_mask(x, x, _CMP_UNORD_Q);
        __mmask16 bn = _mm512_cmp_ps_mask(y, y, _CMP_UNORD_Q);
        __mmask16 gt = _mm512_cmp_ps_mask(x, y, _CMP_GT_OQ);
        __mmask16 eq = _mm512_cmp_ps_mask(x, y, _CMP_EQ_OQ);
        __m512 tie = _mm512_castsi512_ps(_mm512_and_si512(_mm512_castps_si512(x), _mm512_castps_si512(y)));
        __m512 r = _mm512_mask_blend_ps(gt, y, x);
        r = _mm512_mask_blend_ps(eq, r, tie);
        r = _mm512_mask_blend_ps(an, r, y);
        r = _mm512_mask_blend_ps(bn, r, x);
        r = _mm512_mask_blend_ps(an & bn, r, _mm512_castsi512_ps(qnan));
        _mm512_storeu_ps(o + i, r);
    } for (; i < n; i++) o[i] = scalar_fmax_f32(a[i], b[i]);
}
static void ht_k11_sdiv_f32(int n, const float *a, const float *b, float *o) {
    __m512 z = _mm512_setzero_ps();
    int i = 0; for (; i + 16 <= n; i += 16) { __m512 x = _mm512_loadu_ps(a + i), y = _mm512_loadu_ps(b + i); _mm512_storeu_ps(o + i, _mm512_mask_blend_ps(_mm512_cmp_ps_mask(y, z, _CMP_NEQ_UQ), z, _mm512_div_ps(x, y))); }
    for (; i < n; i++) o[i] = b[i] != 0.0f ? a[i] / b[i] : 0.0f;
}
static void ht_k12_fog_f32(int n, const float *a, const float *b, float *o) {
    __m512 ten = _mm512_set1_ps(10.0f), z = _mm512_setzero_ps(), one = _mm512_set1_ps(1.0f), pt1 = _mm512_set1_ps(0.1f);
    int i = 0; for (; i + 16 <= n; i += 16) { __m512 x = _mm512_loadu_ps(a + i), y = _mm512_loadu_ps(b + i); _mm512_storeu_ps(o + i, _mm512_mask_blend_ps(_mm512_cmp_ps_mask(x, ten, _CMP_GT_OQ), _mm512_mul_ps(y, _mm512_sub_ps(one, _mm512_mul_ps(x, pt1))), z)); }
    for (; i < n; i++) o[i] = a[i] > 10.0f ? 0.0f : b[i] * (1.0f - a[i] * 0.1f);
}
static void ht_k13_axpy_f64(int n, const double *a, const double *b, double *o) {
    __m512d c = _mm512_set1_pd(1.5);
    int i = 0; for (; i + 8 <= n; i += 8) _mm512_storeu_pd(o + i, _mm512_add_pd(_mm512_mul_pd(_mm512_loadu_pd(a + i), _mm512_loadu_pd(b + i)), c));
    for (; i < n; i++) o[i] = a[i] * b[i] + 1.5;
}
static void ht_k14_abs_f64(int n, const double *a, const double *b, double *o) {
    (void)b; __m512d z = _mm512_setzero_pd();
    int i = 0; for (; i + 8 <= n; i += 8) { __m512d x = _mm512_loadu_pd(a + i); _mm512_storeu_pd(o + i, _mm512_mask_blend_pd(_mm512_cmp_pd_mask(x, z, _CMP_LT_OQ), x, _mm512_sub_pd(z, x))); }
    for (; i < n; i++) o[i] = a[i] < 0.0 ? -a[i] : a[i];
}
static void ht_k15_wadd_i32(int n, const int32_t *a, const int32_t *b, int32_t *o) {
    int i = 0; for (; i + 16 <= n; i += 16) _mm512_storeu_si512(o + i, _mm512_add_epi32(_mm512_loadu_si512(a + i), _mm512_loadu_si512(b + i)));
    for (; i < n; i++) o[i] = (int32_t)((uint32_t)a[i] + (uint32_t)b[i]);
}
static void ht_k16_relu_i32(int n, const int32_t *a, const int32_t *b, int32_t *o) {
    (void)b; __m512i z = _mm512_setzero_si512();
    int i = 0; for (; i + 16 <= n; i += 16) _mm512_storeu_si512(o + i, _mm512_max_epi32(_mm512_loadu_si512(a + i), z));
    for (; i < n; i++) o[i] = a[i] > 0 ? a[i] : 0;
}
static void ht_k17_caxpy_i32(int n, const int32_t *a, const int32_t *b, int32_t *o) {
    /* Apples-to-apples checked i32 overflow (per A33). */
    int i = 0; for (; i + 16 <= n; i += 16) {
        __m512i x = _mm512_loadu_si512(a + i), y = _mm512_loadu_si512(b + i);
        __m512i p = _mm512_mullo_epi32(x, y);
        __m512i pl = _mm512_mul_epi32(x, y);
        __m512i ph = _mm512_mul_epi32(_mm512_srli_epi64(x, 32), _mm512_srli_epi64(y, 32));
        __m512i se_lo = _mm512_srai_epi32(p, 31);
        __m512i hi_lo = _mm512_srli_epi64(pl, 32);
        __m512i hi_hi = _mm512_srli_epi64(ph, 32);
        __m512i hi = _mm512_mask_blend_epi32(0xaaaa, hi_lo, _mm512_slli_epi64(hi_hi, 32));
        __mmask16 mo = _mm512_cmpneq_epi32_mask(hi, se_lo);
        __m512i s = _mm512_add_epi32(p, x);
        __m512i sx = _mm512_and_si512(_mm512_xor_si512(s, p), _mm512_xor_si512(s, x));
        __mmask16 so = _mm512_cmplt_epi32_mask(sx, _mm512_setzero_si512());
        if (mo | so) __slime_trap(1);
        _mm512_storeu_si512(o + i, s);
    }
    for (; i < n; i++) {
        int32_t p, r;
        if (__builtin_mul_overflow(a[i], b[i], &p) || __builtin_add_overflow(p, a[i], &r)) __slime_trap(1);
        o[i] = r;
    }
}
static void ht_k18_bitmix_u32(int n, const uint32_t *a, const uint32_t *b, uint32_t *o) {
    __m512i m = _mm512_set1_epi32((int32_t)0x55aa55aau);
    int i = 0; for (; i + 16 <= n; i += 16) { __m512i x = _mm512_loadu_si512(a + i), y = _mm512_loadu_si512(b + i); _mm512_storeu_si512(o + i, _mm512_and_si512(_mm512_xor_si512(x, y), _mm512_or_si512(x, m))); }
    for (; i < n; i++) o[i] = (a[i] ^ b[i]) & (a[i] | 0x55aa55aau);
}
static void ht_k19_subclamp_i32(int n, const int32_t *a, const int32_t *b, int32_t *o) {
    __m512i z = _mm512_setzero_si512();
    int i = 0; for (; i + 16 <= n; i += 16) _mm512_storeu_si512(o + i, _mm512_max_epi32(_mm512_sub_epi32(_mm512_loadu_si512(a + i), _mm512_loadu_si512(b + i)), z));
    for (; i < n; i++) { int32_t d = (int32_t)((uint32_t)a[i] - (uint32_t)b[i]); o[i] = d < 0 ? 0 : d; }
}
static float ht_k20_sum_f32(int n, const float *a) {
    __m512 v = _mm512_setzero_ps();
    int i = 0; for (; i + 16 <= n; i += 16) v = _mm512_add_ps(v, _mm512_loadu_ps(a + i));
    float lanes[16]; _mm512_storeu_ps(lanes, v);
    for (; i < n; i++) lanes[i & 15] += a[i];
    for (int s = 8; s > 0; s >>= 1) for (int k = 0; k < s; k++) lanes[k] = lanes[k*2] + lanes[k*2+1];
    return lanes[0];
}
#endif

static volatile float g_sink_f;
static volatile double g_sink_d;
static volatile uint32_t g_sink_u;

#define RUN_MAP(name, ty, cmp_fn, sink, a_arr, b_arr, os, ov, oh) do { \
    double ts[ROUNDS], tv[ROUNDS], th[ROUNDS]; \
    name##_scalar(N, a_arr, b_arr, os); name##_dispatch(N, a_arr, b_arr, ov); ht_##name(N, a_arr, b_arr, oh); \
    for (int i = 0; i < N; i++) { \
        if (cmp_fn(os[i]) != cmp_fn(ov[i]) || cmp_fn(os[i]) != cmp_fn(oh[i])) { \
            fprintf(stderr, "BIT MISMATCH %s i=%d s=%08x v=%08x h=%08x\n", #name, i, (unsigned)cmp_fn(os[i]), (unsigned)cmp_fn(ov[i]), (unsigned)cmp_fn(oh[i])); \
            return 2; \
        } \
    } \
    for (int r = 0; r < ROUNDS; r++) { \
        double t0 = now_ns(); for (int it = 0; it < ITERS; it++) { name##_scalar(N, a_arr, b_arr, os); } ts[r] = (now_ns() - t0) / ITERS; \
        t0 = now_ns(); for (int it = 0; it < ITERS; it++) { name##_dispatch(N, a_arr, b_arr, ov); } tv[r] = (now_ns() - t0) / ITERS; \
        t0 = now_ns(); for (int it = 0; it < ITERS; it++) { ht_##name(N, a_arr, b_arr, oh); } th[r] = (now_ns() - t0) / ITERS; \
        sink = os[r] + ov[r] + oh[r]; \
    } \
    qsort(ts, ROUNDS, sizeof(double), cmp_dbl); \
    qsort(tv, ROUNDS, sizeof(double), cmp_dbl); \
    qsort(th, ROUNDS, sizeof(double), cmp_dbl); \
    double ms = ts[ROUNDS/2], mv = tv[ROUNDS/2], mh = th[ROUNDS/2]; \
    double ratio = mh / mv; \
    if (ratio >= 0.80) pass80++; \
    printf("%-18s scalar=%8.1fns  v03=%8.1fns  ht=%8.1fns  v03/ht=%5.1f%%  vs_scalar=%4.2fx\n", \
           #name, ms, mv, mh, ratio * 100.0, ms / mv); \
} while (0)

static uint32_t i32b(int32_t v) { return (uint32_t)v; }
static uint32_t u32b(uint32_t v) { return v; }

int main(void) {
    float *fa = malloc(N*4), *fb = malloc(N*4), *fos = malloc(N*4), *fov = malloc(N*4), *foh = malloc(N*4);
    double *da = malloc(N*8), *db = malloc(N*8), *dos = malloc(N*8), *dov = malloc(N*8), *doh = malloc(N*8);
    int32_t *ia = malloc(N*4), *ib = malloc(N*4), *ios = malloc(N*4), *iov = malloc(N*4), *ioh = malloc(N*4);
    uint32_t *ua = malloc(N*4), *ub = malloc(N*4), *uos = malloc(N*4), *uov = malloc(N*4), *uoh = malloc(N*4);
    for (int i = 0; i < N; i++) {
        fa[i] = ((float)(i % 1000) - 500.0f) * 0.01f;
        fb[i] = ((float)((i * 7) % 1000) + 1.0f) * 0.02f;
        da[i] = ((double)(i % 1000) - 500.0) * 0.01;
        db[i] = ((double)((i * 7) % 1000) + 1.0) * 0.02;
        ia[i] = (i % 200) - 100;
        ib[i] = ((i * 3) % 200) - 100;
        ua[i] = (uint32_t)(i * 2654435761u);
        ub[i] = (uint32_t)(i * 2246822519u);
    }
    printf("tier=%d N=%d rounds=%d iters=%d\n", k01_shade_f32_selected_tier(), N, ROUNDS, ITERS);
    int pass80 = 0;
    RUN_MAP(k01_shade_f32, float, f32b, g_sink_f, fa, fb, fos, fov, foh);
    RUN_MAP(k02_axpy_f32, float, f32b, g_sink_f, fa, fb, fos, fov, foh);
    RUN_MAP(k03_relu_f32, float, f32b, g_sink_f, fa, fb, fos, fov, foh);
    RUN_MAP(k04_leaky_f32, float, f32b, g_sink_f, fa, fb, fos, fov, foh);
    RUN_MAP(k05_clamp_f32, float, f32b, g_sink_f, fa, fb, fos, fov, foh);
    RUN_MAP(k06_absdiff_f32, float, f32b, g_sink_f, fa, fb, fos, fov, foh);
    RUN_MAP(k07_lerp_f32, float, f32b, g_sink_f, fa, fb, fos, fov, foh);
    RUN_MAP(k08_smooth_f32, float, f32b, g_sink_f, fa, fb, fos, fov, foh);
    RUN_MAP(k09_fmin_f32, float, f32b, g_sink_f, fa, fb, fos, fov, foh);
    RUN_MAP(k10_fmax_f32, float, f32b, g_sink_f, fa, fb, fos, fov, foh);
    RUN_MAP(k11_sdiv_f32, float, f32b, g_sink_f, fa, fb, fos, fov, foh);
    RUN_MAP(k12_fog_f32, float, f32b, g_sink_f, fa, fb, fos, fov, foh);
    RUN_MAP(k13_axpy_f64, double, f64b, g_sink_d, da, db, dos, dov, doh);
    RUN_MAP(k14_abs_f64, double, f64b, g_sink_d, da, db, dos, dov, doh);
    RUN_MAP(k15_wadd_i32, int32_t, i32b, g_sink_u, ia, ib, ios, iov, ioh);
    RUN_MAP(k16_relu_i32, int32_t, i32b, g_sink_u, ia, ib, ios, iov, ioh);
    RUN_MAP(k17_caxpy_i32, int32_t, i32b, g_sink_u, ia, ib, ios, iov, ioh);
    RUN_MAP(k18_bitmix_u32, uint32_t, u32b, g_sink_u, ua, ub, uos, uov, uoh);
    RUN_MAP(k19_subclamp_i32, int32_t, i32b, g_sink_u, ia, ib, ios, iov, ioh);

    /* Kernel 20: deterministic 16-lane tree sum reduction */
    float rs = 0, rv = 0, rh = 0;
    k20_sum_f32_scalar(N, fa, &rs); k20_sum_f32_simd(N, fa, &rv); rh = ht_k20_sum_f32(N, fa);
    if (f32b(rs) != f32b(rv) || f32b(rs) != f32b(rh)) {
        fprintf(stderr, "BIT MISMATCH k20 s=%08x v=%08x h=%08x\n", f32b(rs), f32b(rv), f32b(rh));
        return 3;
    }
    double ts[ROUNDS], tv[ROUNDS], th[ROUNDS];
    for (int r = 0; r < ROUNDS; r++) {
        const float *fa_blk = fa;
        double t0 = now_ns(); for (int it = 0; it < ITERS; it++) { __asm__ volatile("" : "+r"(fa_blk)); k20_sum_f32_scalar(N, fa_blk, &rs); } ts[r] = (now_ns() - t0) / ITERS;
        t0 = now_ns(); for (int it = 0; it < ITERS; it++) { __asm__ volatile("" : "+r"(fa_blk)); k20_sum_f32_simd(N, fa_blk, &rv); } tv[r] = (now_ns() - t0) / ITERS;
        t0 = now_ns(); for (int it = 0; it < ITERS; it++) { __asm__ volatile("" : "+r"(fa_blk)); volatile float tmp = ht_k20_sum_f32(N, fa_blk); (void)tmp; } th[r] = (now_ns() - t0) / ITERS;
    }
    qsort(ts, ROUNDS, sizeof(double), cmp_dbl);
    qsort(tv, ROUNDS, sizeof(double), cmp_dbl);
    qsort(th, ROUNDS, sizeof(double), cmp_dbl);
    double ms = ts[ROUNDS/2], mv = tv[ROUNDS/2], mh = th[ROUNDS/2], ratio = mh / mv;
    if (ratio >= 0.80) pass80++;
    printf("%-18s scalar=%8.1fns  v03=%8.1fns  ht=%8.1fns  v03/ht=%5.1f%%  vs_scalar=%4.2fx\n",
           "k20_sum_f32", ms, mv, mh, ratio * 100.0, ms / mv);
    printf("SUMMARY: 20/20 bit-exact, %d/20 >= 80%% of hand-tuned\n", pass80);
    return 0;
}
"#;
