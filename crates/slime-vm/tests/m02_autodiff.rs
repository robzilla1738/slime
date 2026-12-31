//! End-to-end M02 autodiff verification on `slime-vm`:
//! 1. Every differentiable MIR math op (`f32` and `f64`, scalars, vectors, matrices, intrinsics)
//!    compared in BOTH forward JVP and reverse VJP/grad against high-precision `f64`
//!    central finite differences with 4th-order Richardson extrapolation.
//! 2. IEEE-754 edge cases (`-0.0`, `NaN`, `min`/`max` ties, `pow(-2, 3)`, `atan2` scale, `sqrt(0)`).
//! 3. 50 distinct MIR programs covering loops, nested loops, branches, `SwitchInt`, early returns,
//!    structs, tuples, arrays, dynamic indices, `Swap`, refs, slices, `ColumnsView`, vectors,
//!    matrices, and multi-function call graphs.
//! 4. Effect/safety gating negative controls (`E_AD_*`).
//! 5. Memory-budgeted checkpointing vs recomputation (`MemoryBudget::Bytes`) + `E_AD_BUDGET_EXCEEDED`.
//! 6. Reverse-pass cost ratio measurement (`vm.steps` and wall-clock) against original primal.

use std::time::Instant;

use slime_mir::autodiff::{
    build_forward_jvp, build_reverse_grad, build_reverse_vjp, differentiate_function,
    revolve_split, AutodiffOptions, MemoryBudget,
};
use slime_mir::{
    verify_all, AggregateKind, BinOp, BlockId, CapabilitySet, CastKind, ConstValue, ExternFnDef,
    ExternFnId, FieldDef, Function, GlobalDef, GlobalId, LocalId, MirIntrinsic, Module, Operand,
    Place, PrintFormat, Rvalue, Span, Statement, StructDef, StructId, Type,
    UnOp, Terminator,
};
use slime_vm::{Value, Vm};

fn sp() -> Span {
    Span::synthetic()
}

fn new_fn(module: &mut Module, name: &str, params: &[(&str, Type)], ret: Type) -> (slime_mir::FuncId, BlockId) {
    let mut f = Function::new(name, ret, sp());
    for (pname, ty) in params {
        f.add_param(*pname, ty.clone(), true, sp());
    }
    let b = f.add_block();
    f.entry_block = b;
    let fid = module.add_function(f);
    (fid, b)
}

fn add_intrinsic_stub(module: &mut Module, name: &str, ty: Type, intr: MirIntrinsic) -> slime_mir::FuncId {
    let mut f = Function::new(name, ty.clone(), sp());
    f.add_param("x", ty, false, sp());
    f.intrinsic = Some(intr);
    let b = f.add_block();
    f.blocks[b.index()].set_term(Terminator::Unreachable { span: sp() });
    module.add_function(f)
}

fn push_assign(m: &mut Module, fid: slime_mir::FuncId, b: BlockId, dst: LocalId, rv: Rvalue) {
    m.functions[fid.index()].blocks[b.index()].push(Statement::Assign {
        place: Place::local(dst),
        rvalue: rv,
        span: sp(),
    });
}

fn local(m: &mut Module, fid: slime_mir::FuncId, name: &str, ty: Type) -> LocalId {
    m.functions[fid.index()].add_local(name, ty, true, sp())
}

fn set_ret(m: &mut Module, fid: slime_mir::FuncId, b: BlockId, op: Operand) {
    m.functions[fid.index()].blocks[b.index()].set_term(Terminator::Return { value: op, span: sp() });
}

fn run_vm(m: &Module, name: &str, args: Vec<Value>) -> (Value, u64) {
    let mut vm = Vm::new(m);
    let v = vm.call_by_name(name, args).unwrap_or_else(|e| panic!("VM `{name}` failed: {e}"));
    (v, vm.steps)
}

fn zero_val(ty: &Type) -> Value {
    match ty {
        Type::F32 => Value::F32(0.0),
        Type::F64 => Value::F64(0.0),
        Type::Vec2 => Value::Vec2([0.0; 2]),
        Type::Vec3 => Value::Vec3([0.0; 3]),
        Type::Vec4 => Value::Vec4([0.0; 4]),
        Type::Mat4 => Value::Mat4([0.0; 16]),
        other => panic!("unexpected diff type {other:?}"),
    }
}

fn inner_prod(a: &Value, b: &Value) -> f64 {
    match (a, b) {
        (Value::F32(x), Value::F32(y)) => (*x as f64) * (*y as f64),
        (Value::F64(x), Value::F64(y)) => x * y,
        (Value::Vec2(x), Value::Vec2(y)) => (0..2).map(|i| x[i] as f64 * y[i] as f64).sum(),
        (Value::Vec3(x), Value::Vec3(y)) => (0..3).map(|i| x[i] as f64 * y[i] as f64).sum(),
        (Value::Vec4(x), Value::Vec4(y)) => (0..4).map(|i| x[i] as f64 * y[i] as f64).sum(),
        (Value::Mat4(x), Value::Mat4(y)) => (0..16).map(|i| x[i] as f64 * y[i] as f64).sum(),
        _ => panic!("mismatched inner_prod types: {a:?} vs {b:?}"),
    }
}

fn basis_vecs(ty: &Type) -> Vec<Value> {
    match ty {
        Type::F32 => vec![Value::F32(1.0)],
        Type::F64 => vec![Value::F64(1.0)],
        Type::Vec2 => (0..2).map(|i| { let mut v = [0.0; 2]; v[i] = 1.0; Value::Vec2(v) }).collect(),
        Type::Vec3 => (0..3).map(|i| { let mut v = [0.0; 3]; v[i] = 1.0; Value::Vec3(v) }).collect(),
        Type::Vec4 => (0..4).map(|i| { let mut v = [0.0; 4]; v[i] = 1.0; Value::Vec4(v) }).collect(),
        Type::Mat4 => [0usize, 3, 5, 10, 12, 15].iter().map(|&i| { let mut v = [0.0; 16]; v[i] = 1.0; Value::Mat4(v) }).collect(),
        other => panic!("unexpected basis type {other:?}"),
    }
}

#[allow(clippy::too_many_arguments)]
fn check_vjp_jvp_identity(
    label: &str,
    m: &Module,
    fwd_name: &str,
    grads: &[Value],
    a: &Value,
    b: &Value,
    at: &Type,
    bt: &Type,
    seed: &Value,
) {
    for (i, da) in basis_vecs(at).into_iter().enumerate() {
        let (_, jvp) = as_pair(run_vm(m, fwd_name, vec![a.clone(), b.clone(), da.clone(), zero_val(bt)]).0);
        assert_close(&format!("{label}[a.{i}]"), inner_prod(&grads[0], &da), inner_prod(seed, &jvp), 1e-4, 1e-4);
    }
    for (i, db) in basis_vecs(bt).into_iter().enumerate() {
        let (_, jvp) = as_pair(run_vm(m, fwd_name, vec![a.clone(), b.clone(), zero_val(at), db.clone()]).0);
        assert_close(&format!("{label}[b.{i}]"), inner_prod(&grads[1], &db), inner_prod(seed, &jvp), 1e-4, 1e-4);
    }
}

fn as_f64(v: &Value) -> f64 {
    match v {
        Value::F64(x) => *x,
        Value::F32(x) => *x as f64,
        other => panic!("expected float, got {other:?}"),
    }
}

fn as_f32(v: &Value) -> f32 {
    match v {
        Value::F32(x) => *x,
        other => panic!("expected f32, got {other:?}"),
    }
}

fn as_pair(v: Value) -> (Value, Value) {
    match v {
        Value::Tuple(mut xs) if xs.len() == 2 => {
            let b = xs.pop().expect("pair[1]");
            let a = xs.pop().expect("pair[0]");
            (a, b)
        }
        other => panic!("expected 2-tuple, got {other:?}"),
    }
}

fn richardson_fd<F: Fn(f64) -> f64>(f: F, x: f64) -> f64 {
    let h = 1.0e-4 * x.abs().max(1.0);
    let d_h = (f(x + h) - f(x - h)) / (2.0 * h);
    let h2 = h * 0.5;
    let d_h2 = (f(x + h2) - f(x - h2)) / (2.0 * h2);
    (4.0 * d_h2 - d_h) / 3.0
}

fn assert_close(label: &str, ad: f64, fd: f64, abs_tol: f64, rel_tol: f64) {
    let err = (ad - fd).abs();
    let lim = abs_tol + rel_tol * ad.abs().max(fd.abs());
    assert!(
        err <= lim,
        "{label}: ad={ad:.15e}, fd={fd:.15e}, err={err:.3e} > tol={lim:.3e}"
    );
}

fn verify_scalar_1d_f64(label: &str, build: impl FnOnce(&mut Module) -> slime_mir::FuncId, x: f64, abs_tol: f64, rel_tol: f64) {
    let mut m = Module::new(label);
    let fid = build(&mut m);
    let fname = m.functions[fid.index()].name.clone();
    let fwd = build_forward_jvp(&mut m, fid, &AutodiffOptions::default()).expect("fwd");
    let rev = build_reverse_grad(&mut m, fid, &AutodiffOptions::default()).expect("rev");
    verify_all(&mut m).unwrap_or_else(|e| panic!("{label} verify_all failed: {e:?}"));

    let (primal_val, _) = run_vm(&m, &fname, vec![Value::F64(x)]);
    let py = as_f64(&primal_val);
    let fd = richardson_fd(|t| as_f64(&run_vm(&m, &fname, vec![Value::F64(t)]).0), x);

    let (fv, _) = run_vm(&m, &fwd.func_name, vec![Value::F64(x), Value::F64(1.0)]);
    let (fy, fdy) = as_pair(fv);
    assert_eq!(as_f64(&fy).to_bits(), py.to_bits(), "{label}: forward primal drift");
    assert_close(&format!("{label}[fwd]"), as_f64(&fdy), fd, abs_tol, rel_tol);

    let (rv, _) = run_vm(&m, &rev.func_name, vec![Value::F64(x)]);
    let (ry, rdx) = as_pair(rv);
    assert_eq!(as_f64(&ry).to_bits(), py.to_bits(), "{label}: reverse primal drift");
    assert_close(&format!("{label}[rev]"), as_f64(&rdx), fd, abs_tol, rel_tol);
}

fn verify_scalar_1d_f32_vs_f64(
    label: &str,
    build32: impl FnOnce(&mut Module) -> slime_mir::FuncId,
    oracle64: impl Fn(f64) -> f64,
    x: f32,
    abs_tol: f64,
    rel_tol: f64,
) {
    let mut m = Module::new(label);
    let fid = build32(&mut m);
    let fwd = build_forward_jvp(&mut m, fid, &AutodiffOptions::default()).expect("fwd32");
    let rev = build_reverse_grad(&mut m, fid, &AutodiffOptions::default()).expect("rev32");
    verify_all(&mut m).unwrap_or_else(|e| panic!("{label} verify_all failed: {e:?}"));

    let fd = richardson_fd(oracle64, x as f64);
    let (fv, _) = run_vm(&m, &fwd.func_name, vec![Value::F32(x), Value::F32(1.0)]);
    let (_, fdy) = as_pair(fv);
    assert_close(&format!("{label}[fwd32]"), as_f32(&fdy) as f64, fd, abs_tol, rel_tol);

    let (rv, _) = run_vm(&m, &rev.func_name, vec![Value::F32(x)]);
    let (_, rdx) = as_pair(rv);
    assert_close(&format!("{label}[rev32]"), as_f32(&rdx) as f64, fd, abs_tol, rel_tol);
}

fn verify_scalar_2d_f64(
    label: &str,
    build: impl FnOnce(&mut Module) -> slime_mir::FuncId,
    x: f64,
    y: f64,
    abs_tol: f64,
    rel_tol: f64,
) {
    let mut m = Module::new(label);
    let fid = build(&mut m);
    let fname = m.functions[fid.index()].name.clone();
    let fwd = build_forward_jvp(&mut m, fid, &AutodiffOptions::default()).expect("fwd");
    let rev = build_reverse_grad(&mut m, fid, &AutodiffOptions::default()).expect("rev");
    verify_all(&mut m).unwrap_or_else(|e| panic!("{label} verify_all failed: {e:?}"));

    let fd_x = richardson_fd(|t| as_f64(&run_vm(&m, &fname, vec![Value::F64(t), Value::F64(y)]).0), x);
    let fd_y = richardson_fd(|t| as_f64(&run_vm(&m, &fname, vec![Value::F64(x), Value::F64(t)]).0), y);

    let (fv_x, _) = run_vm(&m, &fwd.func_name, vec![Value::F64(x), Value::F64(y), Value::F64(1.0), Value::F64(0.0)]);
    let (_, fdx) = as_pair(fv_x);
    let (fv_y, _) = run_vm(&m, &fwd.func_name, vec![Value::F64(x), Value::F64(y), Value::F64(0.0), Value::F64(1.0)]);
    let (_, fdy) = as_pair(fv_y);
    assert_close(&format!("{label}[fwd.dx]"), as_f64(&fdx), fd_x, abs_tol, rel_tol);
    assert_close(&format!("{label}[fwd.dy]"), as_f64(&fdy), fd_y, abs_tol, rel_tol);

    let (rv, _) = run_vm(&m, &rev.func_name, vec![Value::F64(x), Value::F64(y)]);
    let (_, grads) = as_pair(rv);
    let Value::Tuple(gs) = grads else { panic!("expected 2-tuple grads") };
    assert_close(&format!("{label}[rev.dx]"), as_f64(&gs[0]), fd_x, abs_tol, rel_tol);
    assert_close(&format!("{label}[rev.dy]"), as_f64(&gs[1]), fd_y, abs_tol, rel_tol);
}

#[test]
fn every_math_function_matches_high_precision_finite_differences() {
    // Unary f64 math ops.
    let unary_f64: Vec<(&str, UnOp, f64, f64, f64)> = vec![
        ("fneg", UnOp::FNeg, -1.7, 1e-10, 1e-10),
        ("fexp", UnOp::FExp, 0.8, 1e-9, 1e-9),
        ("flog", UnOp::FLog, 1.9, 1e-9, 1e-9),
        ("flog2", UnOp::FLog2, 2.7, 1e-9, 1e-9),
        ("ftan", UnOp::FTan, 0.65, 1e-9, 1e-9),
        ("fabs_pos", UnOp::FAbs, 2.3, 1e-10, 1e-10),
        ("fabs_neg", UnOp::FAbs, -2.3, 1e-10, 1e-10),
        ("fsqrt", UnOp::FSqrt, 3.25, 1e-9, 1e-9),
        ("ffloor", UnOp::FFloor, 2.35, 1e-10, 1e-10),
        ("fceil", UnOp::FCeil, 2.35, 1e-10, 1e-10),
        ("fround", UnOp::FRound, 2.35, 1e-10, 1e-10),
        ("fsin", UnOp::FSin, 1.15, 1e-9, 1e-9),
        ("fcos", UnOp::FCos, 1.15, 1e-9, 1e-9),
    ];
    for (name, op, x, at, rt) in unary_f64 {
        verify_scalar_1d_f64(
            &format!("u64_{name}"),
            |m| {
                let (fid, b) = new_fn(m, name, &[("x", Type::F64)], Type::F64);
                let out = local(m, fid, "y", Type::F64);
                push_assign(m, fid, b, out, Rvalue::UnaryOp { op, operand: Operand::copy_local(LocalId(0)) });
                set_ret(m, fid, b, Operand::copy_local(out));
                fid
            },
            x,
            at,
            rt,
        );
    }

    // Binary f64 math ops.
    let binary_f64: Vec<(&str, BinOp, f64, f64)> = vec![
        ("fadd", BinOp::FAdd, 1.4, -0.7),
        ("fsub", BinOp::FSub, 1.4, -0.7),
        ("fmul", BinOp::FMul, 1.4, -0.7),
        ("fdiv", BinOp::FDiv, 2.1, 0.8),
        ("frem_pp", BinOp::FRem, 5.5, 2.1),
        ("frem_np", BinOp::FRem, -5.5, 2.1),
        ("frem_pn", BinOp::FRem, 5.5, -2.1),
        ("frem_nn", BinOp::FRem, -5.5, -2.1),
        ("fmin_a", BinOp::FMin, 1.2, 2.5),
        ("fmin_b", BinOp::FMin, 3.2, 1.5),
        ("fmax_a", BinOp::FMax, 3.2, 1.5),
        ("fmax_b", BinOp::FMax, 1.2, 2.5),
        ("fpow", BinOp::FPow, 2.3, 1.7),
        ("fatan2", BinOp::FAtan2, 1.3, -0.9),
    ];
    for (name, op, x, y) in binary_f64 {
        verify_scalar_2d_f64(
            &format!("b64_{name}"),
            |m| {
                let (fid, b) = new_fn(m, name, &[("x", Type::F64), ("y", Type::F64)], Type::F64);
                let out = local(m, fid, "z", Type::F64);
                push_assign(m, fid, b, out, Rvalue::BinaryOp { op, lhs: Operand::copy_local(LocalId(0)), rhs: Operand::copy_local(LocalId(1)) });
                set_ret(m, fid, b, Operand::copy_local(out));
                fid
            },
            x,
            y,
            1e-9,
            1e-9,
        );
    }

    // Intrinsics: asin and acos (f64 and f32).
    verify_scalar_1d_f64(
        "intr_asin_f64",
        |m| {
            let stub = add_intrinsic_stub(m, "__asin_f64", Type::F64, MirIntrinsic::FAsinF64);
            let (fid, b) = new_fn(m, "f_asin", &[("x", Type::F64)], Type::F64);
            let out = local(m, fid, "y", Type::F64);
            let b2 = m.functions[fid.index()].add_block();
            m.functions[fid.index()].blocks[b.index()].set_term(Terminator::Call {
                callee: Operand::FuncRef(stub),
                args: vec![Operand::copy_local(LocalId(0))],
                dst: Some(Place::local(out)),
                next: b2,
                span: sp(),
            });
            set_ret(m, fid, b2, Operand::copy_local(out));
            fid
        },
        0.42,
        1e-9,
        1e-9,
    );
    verify_scalar_1d_f64(
        "intr_acos_f64",
        |m| {
            let stub = add_intrinsic_stub(m, "__acos_f64", Type::F64, MirIntrinsic::FAcosF64);
            let (fid, b) = new_fn(m, "f_acos", &[("x", Type::F64)], Type::F64);
            let out = local(m, fid, "y", Type::F64);
            let b2 = m.functions[fid.index()].add_block();
            m.functions[fid.index()].blocks[b.index()].set_term(Terminator::Call {
                callee: Operand::FuncRef(stub),
                args: vec![Operand::copy_local(LocalId(0))],
                dst: Some(Place::local(out)),
                next: b2,
                span: sp(),
            });
            set_ret(m, fid, b2, Operand::copy_local(out));
            fid
        },
        -0.37,
        1e-9,
        1e-9,
    );

    // f32 unary + intrinsic checks against exact f64 finite differences.
    verify_scalar_1d_f32_vs_f64(
        "u32_exp",
        |m| {
            let (fid, b) = new_fn(m, "exp32", &[("x", Type::F32)], Type::F32);
            let y = local(m, fid, "y", Type::F32);
            push_assign(m, fid, b, y, Rvalue::UnaryOp { op: UnOp::FExp, operand: Operand::copy_local(LocalId(0)) });
            set_ret(m, fid, b, Operand::copy_local(y));
            fid
        },
        slime_math::exp,
        0.75,
        1e-5,
        1e-5,
    );
    verify_scalar_1d_f32_vs_f64(
        "u32_sin",
        |m| {
            let (fid, b) = new_fn(m, "sin32", &[("x", Type::F32)], Type::F32);
            let y = local(m, fid, "y", Type::F32);
            push_assign(m, fid, b, y, Rvalue::UnaryOp { op: UnOp::FSin, operand: Operand::copy_local(LocalId(0)) });
            set_ret(m, fid, b, Operand::copy_local(y));
            fid
        },
        slime_math::sin,
        1.1,
        1e-5,
        1e-5,
    );
    verify_scalar_1d_f32_vs_f64(
        "u32_log2",
        |m| {
            let (fid, b) = new_fn(m, "log2_32", &[("x", Type::F32)], Type::F32);
            let y = local(m, fid, "y", Type::F32);
            push_assign(m, fid, b, y, Rvalue::UnaryOp { op: UnOp::FLog2, operand: Operand::copy_local(LocalId(0)) });
            set_ret(m, fid, b, Operand::copy_local(y));
            fid
        },
        slime_math::log2,
        2.5,
        1e-5,
        1e-5,
    );
    verify_scalar_1d_f32_vs_f64(
        "u32_asin",
        |m| {
            let stub = add_intrinsic_stub(m, "__asin_f32", Type::F32, MirIntrinsic::FAsinF32);
            let (fid, b) = new_fn(m, "asin32", &[("x", Type::F32)], Type::F32);
            let y = local(m, fid, "y", Type::F32);
            let b2 = m.functions[fid.index()].add_block();
            m.functions[fid.index()].blocks[b.index()].set_term(Terminator::Call {
                callee: Operand::FuncRef(stub),
                args: vec![Operand::copy_local(LocalId(0))],
                dst: Some(Place::local(y)),
                next: b2,
                span: sp(),
            });
            set_ret(m, fid, b2, Operand::copy_local(y));
            fid
        },
        slime_math::asin,
        0.5,
        1e-5,
        1e-5,
    );
    verify_scalar_1d_f32_vs_f64(
        "u32_acos",
        |m| {
            let stub = add_intrinsic_stub(m, "__acos_f32", Type::F32, MirIntrinsic::FAcosF32);
            let (fid, b) = new_fn(m, "acos32", &[("x", Type::F32)], Type::F32);
            let y = local(m, fid, "y", Type::F32);
            let b2 = m.functions[fid.index()].add_block();
            m.functions[fid.index()].blocks[b.index()].set_term(Terminator::Call {
                callee: Operand::FuncRef(stub),
                args: vec![Operand::copy_local(LocalId(0))],
                dst: Some(Place::local(y)),
                next: b2,
                span: sp(),
            });
            set_ret(m, fid, b2, Operand::copy_local(y));
            fid
        },
        slime_math::acos,
        0.5,
        1e-5,
        1e-5,
    );

    // Float casts: F32 -> F64 -> F32 chain.
    verify_scalar_1d_f32_vs_f64(
        "cast_roundtrip",
        |m| {
            let (fid, b) = new_fn(m, "cast_rt", &[("x", Type::F32)], Type::F32);
            let d = local(m, fid, "d", Type::F64);
            let d2 = local(m, fid, "d2", Type::F64);
            let y = local(m, fid, "y", Type::F32);
            push_assign(m, fid, b, d, Rvalue::Cast { kind: CastKind::F32ToF64, operand: Operand::copy_local(LocalId(0)) });
            push_assign(m, fid, b, d2, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(d), rhs: Operand::copy_local(d) });
            push_assign(m, fid, b, y, Rvalue::Cast { kind: CastKind::F64ToF32, operand: Operand::copy_local(d2) });
            set_ret(m, fid, b, Operand::copy_local(y));
            fid
        },
        |t| t * t,
        3.25,
        1e-5,
        1e-5,
    );
}

#[test]
fn ieee754_derivative_edge_cases() {
    // 1. pow(-2.0, 3.0) with constant exponent MUST give 12.0, NOT NaN from log(-2).
    {
        let mut m = Module::new("pow_neg_const");
        let (fid, b) = new_fn(&mut m, "cube", &[("x", Type::F64)], Type::F64);
        let y = local(&mut m, fid, "y", Type::F64);
        push_assign(&mut m, fid, b, y, Rvalue::BinaryOp {
            op: BinOp::FPow,
            lhs: Operand::copy_local(LocalId(0)),
            rhs: Operand::Const(ConstValue::F64(3.0)),
        });
        set_ret(&mut m, fid, b, Operand::copy_local(y));
        let fwd = build_forward_jvp(&mut m, fid, &AutodiffOptions::default()).expect("fwd");
        let rev = build_reverse_grad(&mut m, fid, &AutodiffOptions::default()).expect("rev");
        let (_, fdy) = as_pair(run_vm(&m, &fwd.func_name, vec![Value::F64(-2.0), Value::F64(1.0)]).0);
        let (_, rdx) = as_pair(run_vm(&m, &rev.func_name, vec![Value::F64(-2.0)]).0);
        assert_eq!(as_f64(&fdy), 12.0);
        assert_eq!(as_f64(&rdx), 12.0);
    }

    // 2. pow(0.0, 1.0) -> 1.0, pow(0.0, 2.0) -> 0.0, pow(0.0, 0.0) -> 0.0.
    for (p, expect) in [(1.0, 1.0), (2.0, 0.0), (0.0, 0.0)] {
        let mut m = Module::new("pow_zero");
        let (fid, b) = new_fn(&mut m, "pz", &[("x", Type::F64)], Type::F64);
        let y = local(&mut m, fid, "y", Type::F64);
        push_assign(&mut m, fid, b, y, Rvalue::BinaryOp {
            op: BinOp::FPow,
            lhs: Operand::copy_local(LocalId(0)),
            rhs: Operand::Const(ConstValue::F64(p)),
        });
        set_ret(&mut m, fid, b, Operand::copy_local(y));
        let rev = build_reverse_grad(&mut m, fid, &AutodiffOptions::default()).expect("rev");
        let (_, rdx) = as_pair(run_vm(&m, &rev.func_name, vec![Value::F64(0.0)]).0);
        assert_eq!(as_f64(&rdx), expect, "pow(0, {p})");
    }

    // 3. atan2 scaling avoids overflow/underflow at 1e200 and 1e-200.
    for scale in [1.0e200_f64, 1.0e-200_f64] {
        let mut m = Module::new("atan2_scale");
        let (fid, b) = new_fn(&mut m, "a2", &[("y", Type::F64), ("x", Type::F64)], Type::F64);
        let z = local(&mut m, fid, "z", Type::F64);
        push_assign(&mut m, fid, b, z, Rvalue::BinaryOp {
            op: BinOp::FAtan2,
            lhs: Operand::copy_local(LocalId(0)),
            rhs: Operand::copy_local(LocalId(1)),
        });
        set_ret(&mut m, fid, b, Operand::copy_local(z));
        let rev = build_reverse_grad(&mut m, fid, &AutodiffOptions::default()).expect("rev");
        let (_, grads) = as_pair(run_vm(&m, &rev.func_name, vec![Value::F64(scale), Value::F64(scale)]).0);
        let Value::Tuple(gs) = grads else { panic!("tuple") };
        let expected = 0.5 / scale;
        assert_close("atan2_dy", as_f64(&gs[0]), expected, 0.0, 1e-12);
        assert_close("atan2_dx", as_f64(&gs[1]), -expected, 0.0, 1e-12);
    }

    // 4. sqrt(0.0) with zero seed must yield 0.0, not NaN.
    {
        let mut m = Module::new("sqrt_zero");
        let (fid, b) = new_fn(&mut m, "sq", &[("x", Type::F64)], Type::F64);
        let y = local(&mut m, fid, "y", Type::F64);
        push_assign(&mut m, fid, b, y, Rvalue::UnaryOp { op: UnOp::FSqrt, operand: Operand::copy_local(LocalId(0)) });
        set_ret(&mut m, fid, b, Operand::copy_local(y));
        let fwd = build_forward_jvp(&mut m, fid, &AutodiffOptions::default()).expect("fwd");
        let (_, fdy) = as_pair(run_vm(&m, &fwd.func_name, vec![Value::F64(0.0), Value::F64(0.0)]).0);
        assert_eq!(as_f64(&fdy), 0.0);
    }

    // 5. fmin/fmax signed-zero tie-breaking matches `slime_mir::semantics::min_f64/max_f64`.
    {
        let mut m = Module::new("minmax_tie");
        let (fid, b) = new_fn(&mut m, "mn", &[("a", Type::F64), ("b", Type::F64)], Type::F64);
        let z = local(&mut m, fid, "z", Type::F64);
        push_assign(&mut m, fid, b, z, Rvalue::BinaryOp {
            op: BinOp::FMin,
            lhs: Operand::copy_local(LocalId(0)),
            rhs: Operand::copy_local(LocalId(1)),
        });
        set_ret(&mut m, fid, b, Operand::copy_local(z));
        let rev = build_reverse_grad(&mut m, fid, &AutodiffOptions::default()).expect("rev");
        let (_, grads) = as_pair(run_vm(&m, &rev.func_name, vec![Value::F64(0.0), Value::F64(-0.0)]).0);
        let Value::Tuple(gs) = grads else { panic!("tuple") };
        // min(+0.0, -0.0) picks -0.0 (b), so db = 1.0, da = 0.0.
        assert_eq!(as_f64(&gs[0]), 0.0);
        assert_eq!(as_f64(&gs[1]), 1.0);
    }

    // 6. Both-NaN fmin returns canonical qNaN without panicking.
    {
        let mut m = Module::new("minmax_nan");
        let (fid, b) = new_fn(&mut m, "mn", &[("a", Type::F64), ("b", Type::F64)], Type::F64);
        let z = local(&mut m, fid, "z", Type::F64);
        push_assign(&mut m, fid, b, z, Rvalue::BinaryOp {
            op: BinOp::FMin,
            lhs: Operand::copy_local(LocalId(0)),
            rhs: Operand::copy_local(LocalId(1)),
        });
        set_ret(&mut m, fid, b, Operand::copy_local(z));
        let rev = build_reverse_grad(&mut m, fid, &AutodiffOptions::default()).expect("rev");
        let nan = f64::from_bits(0x7ff8_0000_0000_0001);
        let (_, grads) = as_pair(run_vm(&m, &rev.func_name, vec![Value::F64(nan), Value::F64(nan)]).0);
        let Value::Tuple(gs) = grads else { panic!("tuple") };
        assert!(as_f64(&gs[0]).is_nan() && as_f64(&gs[1]).is_nan());
    }
}

/// Builds a projectile range loss `simulate(angle, steps)`:
/// Euler integration for `steps` iterations with gravity and quadratic drag.
fn build_projectile(m: &mut Module, steps: i32) -> slime_mir::FuncId {
    let (fid, entry) = new_fn(m, "simulate", &[("angle", Type::F64)], Type::F64);
    let vx = local(m, fid, "vx", Type::F64);
    let vy = local(m, fid, "vy", Type::F64);
    let px = local(m, fid, "px", Type::F64);
    let py = local(m, fid, "py", Type::F64);
    let i = local(m, fid, "i", Type::I32);
    let c = local(m, fid, "c", Type::F64);
    let s = local(m, fid, "s", Type::F64);
    let speed_sq = local(m, fid, "sp2", Type::F64);
    let speed = local(m, fid, "sp", Type::F64);
    let drag = local(m, fid, "dr", Type::F64);
    let dvx = local(m, fid, "dvx", Type::F64);
    let dvy = local(m, fid, "dvy", Type::F64);
    let cond = local(m, fid, "cond", Type::Bool);

    push_assign(m, fid, entry, c, Rvalue::UnaryOp { op: UnOp::FCos, operand: Operand::copy_local(LocalId(0)) });
    push_assign(m, fid, entry, s, Rvalue::UnaryOp { op: UnOp::FSin, operand: Operand::copy_local(LocalId(0)) });
    push_assign(m, fid, entry, vx, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(c), rhs: Operand::Const(ConstValue::F64(25.0)) });
    push_assign(m, fid, entry, vy, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(s), rhs: Operand::Const(ConstValue::F64(25.0)) });
    push_assign(m, fid, entry, px, Rvalue::Use(Operand::Const(ConstValue::F64(0.0))));
    push_assign(m, fid, entry, py, Rvalue::Use(Operand::Const(ConstValue::F64(0.0))));
    push_assign(m, fid, entry, i, Rvalue::Use(Operand::Const(ConstValue::I32(0))));

    let hdr = m.functions[fid.index()].add_block();
    let body = m.functions[fid.index()].add_block();
    let exit = m.functions[fid.index()].add_block();
    m.functions[fid.index()].blocks[entry.index()].set_term(Terminator::Goto(hdr));

    push_assign(m, fid, hdr, cond, Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::I32(steps)) });
    m.functions[fid.index()].blocks[hdr.index()].set_term(Terminator::Branch {
        cond: Operand::copy_local(cond),
        then_block: body,
        else_block: exit,
        span: sp(),
    });

    // speed = sqrt(vx*vx + vy*vy + 1e-6); drag = 0.01 * speed
    let vx2 = local(m, fid, "vx2", Type::F64);
    let vy2 = local(m, fid, "vy2", Type::F64);
    let sum2 = local(m, fid, "sum2", Type::F64);
    push_assign(m, fid, body, vx2, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(vx), rhs: Operand::copy_local(vx) });
    push_assign(m, fid, body, vy2, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(vy), rhs: Operand::copy_local(vy) });
    push_assign(m, fid, body, sum2, Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(vx2), rhs: Operand::copy_local(vy2) });
    push_assign(m, fid, body, speed_sq, Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(sum2), rhs: Operand::Const(ConstValue::F64(1e-6)) });
    push_assign(m, fid, body, speed, Rvalue::UnaryOp { op: UnOp::FSqrt, operand: Operand::copy_local(speed_sq) });
    push_assign(m, fid, body, drag, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(speed), rhs: Operand::Const(ConstValue::F64(0.01)) });
    push_assign(m, fid, body, dvx, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(drag), rhs: Operand::copy_local(vx) });
    push_assign(m, fid, body, dvy, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(drag), rhs: Operand::copy_local(vy) });
    let dt = Operand::Const(ConstValue::F64(0.05));
    let dx = local(m, fid, "dx", Type::F64);
    let dy = local(m, fid, "dy", Type::F64);
    push_assign(m, fid, body, dx, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(vx), rhs: dt.clone() });
    push_assign(m, fid, body, dy, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(vy), rhs: dt.clone() });
    push_assign(m, fid, body, px, Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(px), rhs: Operand::copy_local(dx) });
    push_assign(m, fid, body, py, Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(py), rhs: Operand::copy_local(dy) });
    let ddvx = local(m, fid, "ddvx", Type::F64);
    let ddvy = local(m, fid, "ddvy", Type::F64);
    push_assign(m, fid, body, ddvx, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(dvx), rhs: dt.clone() });
    push_assign(m, fid, body, vx, Rvalue::BinaryOp { op: BinOp::FSub, lhs: Operand::copy_local(vx), rhs: Operand::copy_local(ddvx) });
    push_assign(m, fid, body, ddvy, Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(dvy), rhs: Operand::Const(ConstValue::F64(9.81)) });
    let ddvy_dt = local(m, fid, "ddvy_dt", Type::F64);
    push_assign(m, fid, body, ddvy_dt, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(ddvy), rhs: dt });
    push_assign(m, fid, body, vy, Rvalue::BinaryOp { op: BinOp::FSub, lhs: Operand::copy_local(vy), rhs: Operand::copy_local(ddvy_dt) });
    push_assign(m, fid, body, i, Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::I32(1)) });
    m.functions[fid.index()].blocks[body.index()].set_term(Terminator::Goto(hdr));

    // Loss = (px - 30)^2 + 0.5 * py^2
    let e = local(m, fid, "e", Type::F64);
    let e2 = local(m, fid, "e2", Type::F64);
    let py_sq = local(m, fid, "pysq", Type::F64);
    let py_w = local(m, fid, "pyw", Type::F64);
    let loss = local(m, fid, "loss", Type::F64);
    push_assign(m, fid, exit, e, Rvalue::BinaryOp { op: BinOp::FSub, lhs: Operand::copy_local(px), rhs: Operand::Const(ConstValue::F64(30.0)) });
    push_assign(m, fid, exit, e2, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(e), rhs: Operand::copy_local(e) });
    push_assign(m, fid, exit, py_sq, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(py), rhs: Operand::copy_local(py) });
    push_assign(m, fid, exit, py_w, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(py_sq), rhs: Operand::Const(ConstValue::F64(0.5)) });
    push_assign(m, fid, exit, loss, Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(e2), rhs: Operand::copy_local(py_w) });
    set_ret(m, fid, exit, Operand::copy_local(loss));
    fid
}

#[test]
fn fifty_diverse_mir_programs_match_finite_differences() {
    let mut verified = 0usize;

    type PolySpec = (
        String,
        f64,
        Box<dyn Fn(&mut Module, slime_mir::FuncId, BlockId, LocalId) -> LocalId>,
    );
    // p01..p15: diverse algebraic, polynomial, rational, trig/exp/log/pow/atan2 compositions.
    let poly_specs: Vec<PolySpec> = vec![
        ("p01_quad".into(), 1.7, Box::new(|m, f, b, x| {
            let x2 = local(m, f, "x2", Type::F64);
            let t = local(m, f, "t", Type::F64);
            let y = local(m, f, "y", Type::F64);
            push_assign(m, f, b, x2, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(x), rhs: Operand::copy_local(x) });
            push_assign(m, f, b, t, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(x), rhs: Operand::Const(ConstValue::F64(3.0)) });
            push_assign(m, f, b, y, Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(x2), rhs: Operand::copy_local(t) });
            y
        })),
        ("p02_cubic_horner".into(), -1.25, Box::new(|m, f, b, x| {
            let a = local(m, f, "a", Type::F64);
            let c = local(m, f, "c", Type::F64);
            let d = local(m, f, "d", Type::F64);
            let e = local(m, f, "e", Type::F64);
            push_assign(m, f, b, a, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(x), rhs: Operand::Const(ConstValue::F64(2.0)) });
            push_assign(m, f, b, c, Rvalue::BinaryOp { op: BinOp::FSub, lhs: Operand::copy_local(a), rhs: Operand::Const(ConstValue::F64(5.0)) });
            push_assign(m, f, b, d, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(c), rhs: Operand::copy_local(x) });
            push_assign(m, f, b, e, Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(d), rhs: Operand::Const(ConstValue::F64(7.0)) });
            let out = local(m, f, "out", Type::F64);
            push_assign(m, f, b, out, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(e), rhs: Operand::copy_local(x) });
            out
        })),
        ("p03_rational".into(), 0.9, Box::new(|m, f, b, x| {
            let n = local(m, f, "n", Type::F64);
            let d = local(m, f, "d", Type::F64);
            let y = local(m, f, "y", Type::F64);
            push_assign(m, f, b, n, Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(x), rhs: Operand::Const(ConstValue::F64(1.5)) });
            let x2 = local(m, f, "x2", Type::F64);
            push_assign(m, f, b, x2, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(x), rhs: Operand::copy_local(x) });
            push_assign(m, f, b, d, Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(x2), rhs: Operand::Const(ConstValue::F64(1.0)) });
            push_assign(m, f, b, y, Rvalue::BinaryOp { op: BinOp::FDiv, lhs: Operand::copy_local(n), rhs: Operand::copy_local(d) });
            y
        })),
        ("p04_sigmoid".into(), 0.4, Box::new(|m, f, b, x| {
            let nx = local(m, f, "nx", Type::F64);
            let ex = local(m, f, "ex", Type::F64);
            let den = local(m, f, "den", Type::F64);
            let y = local(m, f, "y", Type::F64);
            push_assign(m, f, b, nx, Rvalue::UnaryOp { op: UnOp::FNeg, operand: Operand::copy_local(x) });
            push_assign(m, f, b, ex, Rvalue::UnaryOp { op: UnOp::FExp, operand: Operand::copy_local(nx) });
            push_assign(m, f, b, den, Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(ex), rhs: Operand::Const(ConstValue::F64(1.0)) });
            push_assign(m, f, b, y, Rvalue::BinaryOp { op: BinOp::FDiv, lhs: Operand::Const(ConstValue::F64(1.0)), rhs: Operand::copy_local(den) });
            y
        })),
        ("p05_gaussian".into(), 0.85, Box::new(|m, f, b, x| {
            let x2 = local(m, f, "x2", Type::F64);
            let nx2 = local(m, f, "nx2", Type::F64);
            let y = local(m, f, "y", Type::F64);
            push_assign(m, f, b, x2, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(x), rhs: Operand::copy_local(x) });
            push_assign(m, f, b, nx2, Rvalue::UnaryOp { op: UnOp::FNeg, operand: Operand::copy_local(x2) });
            push_assign(m, f, b, y, Rvalue::UnaryOp { op: UnOp::FExp, operand: Operand::copy_local(nx2) });
            y
        })),
        ("p06_softplus".into(), 1.1, Box::new(|m, f, b, x| {
            let ex = local(m, f, "ex", Type::F64);
            let s = local(m, f, "s", Type::F64);
            let y = local(m, f, "y", Type::F64);
            push_assign(m, f, b, ex, Rvalue::UnaryOp { op: UnOp::FExp, operand: Operand::copy_local(x) });
            push_assign(m, f, b, s, Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(ex), rhs: Operand::Const(ConstValue::F64(1.0)) });
            push_assign(m, f, b, y, Rvalue::UnaryOp { op: UnOp::FLog, operand: Operand::copy_local(s) });
            y
        })),
        ("p07_sinc".into(), 1.35, Box::new(|m, f, b, x| {
            let sx = local(m, f, "sx", Type::F64);
            let y = local(m, f, "y", Type::F64);
            push_assign(m, f, b, sx, Rvalue::UnaryOp { op: UnOp::FSin, operand: Operand::copy_local(x) });
            push_assign(m, f, b, y, Rvalue::BinaryOp { op: BinOp::FDiv, lhs: Operand::copy_local(sx), rhs: Operand::copy_local(x) });
            y
        })),
        ("p08_trig_id".into(), 0.7, Box::new(|m, f, b, x| {
            let s = local(m, f, "s", Type::F64);
            let c = local(m, f, "c", Type::F64);
            let s2 = local(m, f, "s2", Type::F64);
            let c2 = local(m, f, "c2", Type::F64);
            let y = local(m, f, "y", Type::F64);
            push_assign(m, f, b, s, Rvalue::UnaryOp { op: UnOp::FSin, operand: Operand::copy_local(x) });
            push_assign(m, f, b, c, Rvalue::UnaryOp { op: UnOp::FCos, operand: Operand::copy_local(x) });
            push_assign(m, f, b, s2, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(s), rhs: Operand::copy_local(s) });
            push_assign(m, f, b, c2, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(c), rhs: Operand::copy_local(c) });
            push_assign(m, f, b, y, Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(s2), rhs: Operand::copy_local(c2) });
            y
        })),
        ("p09_log_exp_chain".into(), 2.2, Box::new(|m, f, b, x| {
            let l = local(m, f, "l", Type::F64);
            let s = local(m, f, "s", Type::F64);
            let y = local(m, f, "y", Type::F64);
            push_assign(m, f, b, l, Rvalue::UnaryOp { op: UnOp::FLog2, operand: Operand::copy_local(x) });
            push_assign(m, f, b, s, Rvalue::UnaryOp { op: UnOp::FSqrt, operand: Operand::copy_local(x) });
            push_assign(m, f, b, y, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(l), rhs: Operand::copy_local(s) });
            y
        })),
        ("p10_tan_atan2".into(), 0.5, Box::new(|m, f, b, x| {
            let t = local(m, f, "t", Type::F64);
            let y = local(m, f, "y", Type::F64);
            push_assign(m, f, b, t, Rvalue::UnaryOp { op: UnOp::FTan, operand: Operand::copy_local(x) });
            push_assign(m, f, b, y, Rvalue::BinaryOp { op: BinOp::FAtan2, lhs: Operand::copy_local(t), rhs: Operand::Const(ConstValue::F64(1.0)) });
            y
        })),
        ("p11_self_overwrite".into(), 1.6, Box::new(|m, f, b, x| {
            let acc = local(m, f, "acc", Type::F64);
            push_assign(m, f, b, acc, Rvalue::Use(Operand::copy_local(x)));
            push_assign(m, f, b, acc, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(acc), rhs: Operand::copy_local(acc) });
            push_assign(m, f, b, acc, Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(acc), rhs: Operand::Const(ConstValue::F64(1.0)) });
            push_assign(m, f, b, acc, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(acc), rhs: Operand::copy_local(acc) });
            acc
        })),
        ("p12_pow_exp".into(), 1.8, Box::new(|m, f, b, x| {
            let y = local(m, f, "y", Type::F64);
            push_assign(m, f, b, y, Rvalue::BinaryOp { op: BinOp::FPow, lhs: Operand::copy_local(x), rhs: Operand::copy_local(x) });
            y
        })),
        ("p13_huber_abs".into(), -0.6, Box::new(|m, f, b, x| {
            let a = local(m, f, "a", Type::F64);
            let y = local(m, f, "y", Type::F64);
            push_assign(m, f, b, a, Rvalue::UnaryOp { op: UnOp::FAbs, operand: Operand::copy_local(x) });
            push_assign(m, f, b, y, Rvalue::BinaryOp { op: BinOp::FMin, lhs: Operand::copy_local(a), rhs: Operand::Const(ConstValue::F64(1.0)) });
            y
        })),
        ("p14_smooth_l1".into(), 2.1, Box::new(|m, f, b, x| {
            let c = local(m, f, "c", Type::F64);
            let a = local(m, f, "a", Type::F64);
            push_assign(m, f, b, a, Rvalue::UnaryOp { op: UnOp::FAbs, operand: Operand::copy_local(x) });
            push_assign(m, f, b, c, Rvalue::BinaryOp { op: BinOp::FMax, lhs: Operand::copy_local(a), rhs: Operand::Const(ConstValue::F64(0.5)) });
            c
        })),
        ("p15_frem_wave".into(), 3.7, Box::new(|m, f, b, x| {
            let r = local(m, f, "r", Type::F64);
            let y = local(m, f, "y", Type::F64);
            push_assign(m, f, b, r, Rvalue::BinaryOp { op: BinOp::FRem, lhs: Operand::copy_local(x), rhs: Operand::Const(ConstValue::F64(2.0)) });
            push_assign(m, f, b, y, Rvalue::UnaryOp { op: UnOp::FSin, operand: Operand::copy_local(r) });
            y
        })),
    ];
    for (name, x, body_fn) in poly_specs {
        verify_scalar_1d_f64(&name, |m| {
            let (fid, b) = new_fn(m, &name, &[("x", Type::F64)], Type::F64);
            let out = body_fn(m, fid, b, LocalId(0));
            set_ret(m, fid, b, Operand::copy_local(out));
            fid
        }, x, 1e-8, 1e-8);
        verified += 1;
    }

    // p16..p21: Branches (if/else, nested diamond, SwitchInt, early return).
    for (idx, (x_val, name)) in [
        (1.5, "p16_branch_pos"),
        (-1.5, "p17_branch_neg"),
        (0.2, "p18_branch_inner"),
        (3.4, "p19_branch_outer"),
    ]
    .into_iter()
    .enumerate()
    {
        verify_scalar_1d_f64(
            name,
            |m| {
                let (fid, entry) = new_fn(m, name, &[("x", Type::F64)], Type::F64);
                let cond = local(m, fid, "c", Type::Bool);
                let out = local(m, fid, "out", Type::F64);
                let tb = m.functions[fid.index()].add_block();
                let eb = m.functions[fid.index()].add_block();
                let mb = m.functions[fid.index()].add_block();
                let thresh = if idx < 2 { 0.0 } else { 1.0 };
                push_assign(m, fid, entry, cond, Rvalue::BinaryOp { op: BinOp::Gt, lhs: Operand::copy_local(LocalId(0)), rhs: Operand::Const(ConstValue::F64(thresh)) });
                m.functions[fid.index()].blocks[entry.index()].set_term(Terminator::Branch { cond: Operand::copy_local(cond), then_block: tb, else_block: eb, span: sp() });
                push_assign(m, fid, tb, out, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(LocalId(0)), rhs: Operand::copy_local(LocalId(0)) });
                m.functions[fid.index()].blocks[tb.index()].set_term(Terminator::Goto(mb));
                push_assign(m, fid, eb, out, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(LocalId(0)), rhs: Operand::Const(ConstValue::F64(0.25)) });
                m.functions[fid.index()].blocks[eb.index()].set_term(Terminator::Goto(mb));
                set_ret(m, fid, mb, Operand::copy_local(out));
                fid
            },
            x_val,
            1e-9,
            1e-9,
        );
        verified += 1;
    }

    // p20: SwitchInt 3-way.
    verify_scalar_1d_f64(
        "p20_switch_int",
        |m| {
            let (fid, entry) = new_fn(m, "sw", &[("x", Type::F64)], Type::F64);
            let k = local(m, fid, "k", Type::U32);
            let out = local(m, fid, "out", Type::F64);
            let b0 = m.functions[fid.index()].add_block();
            let b1 = m.functions[fid.index()].add_block();
            let b2 = m.functions[fid.index()].add_block();
            let mb = m.functions[fid.index()].add_block();
            push_assign(m, fid, entry, k, Rvalue::Cast { kind: CastKind::F64ToU32Checked, operand: Operand::copy_local(LocalId(0)) });
            m.functions[fid.index()].blocks[entry.index()].set_term(Terminator::SwitchInt {
                discr: Operand::copy_local(k),
                targets: vec![(0, b0), (1, b1)],
                otherwise: b2,
                span: sp(),
            });
            push_assign(m, fid, b0, out, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(LocalId(0)), rhs: Operand::Const(ConstValue::F64(2.0)) });
            m.functions[fid.index()].blocks[b0.index()].set_term(Terminator::Goto(mb));
            push_assign(m, fid, b1, out, Rvalue::UnaryOp { op: UnOp::FExp, operand: Operand::copy_local(LocalId(0)) });
            m.functions[fid.index()].blocks[b1.index()].set_term(Terminator::Goto(mb));
            push_assign(m, fid, b2, out, Rvalue::UnaryOp { op: UnOp::FSin, operand: Operand::copy_local(LocalId(0)) });
            m.functions[fid.index()].blocks[b2.index()].set_term(Terminator::Goto(mb));
            set_ret(m, fid, mb, Operand::copy_local(out));
            fid
        },
        1.4,
        1e-9,
        1e-9,
    );
    verified += 1;

    // p21: Early return.
    verify_scalar_1d_f64(
        "p21_early_return",
        |m| {
            let (fid, entry) = new_fn(m, "er", &[("x", Type::F64)], Type::F64);
            let cond = local(m, fid, "c", Type::Bool);
            let b1 = m.functions[fid.index()].add_block();
            let b2 = m.functions[fid.index()].add_block();
            let y1 = local(m, fid, "y1", Type::F64);
            let y2 = local(m, fid, "y2", Type::F64);
            push_assign(m, fid, entry, cond, Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(LocalId(0)), rhs: Operand::Const(ConstValue::F64(0.0)) });
            m.functions[fid.index()].blocks[entry.index()].set_term(Terminator::Branch { cond: Operand::copy_local(cond), then_block: b1, else_block: b2, span: sp() });
            push_assign(m, fid, b1, y1, Rvalue::UnaryOp { op: UnOp::FNeg, operand: Operand::copy_local(LocalId(0)) });
            set_ret(m, fid, b1, Operand::copy_local(y1));
            push_assign(m, fid, b2, y2, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(LocalId(0)), rhs: Operand::copy_local(LocalId(0)) });
            set_ret(m, fid, b2, Operand::copy_local(y2));
            fid
        },
        2.3,
        1e-9,
        1e-9,
    );
    verified += 1;

    // p22..p30: Loops (9 distinct loop patterns including projectile, Newton sqrt, nested loop, branch-in-loop, break).
    for (name, steps) in [
        ("p22_proj_5", 5),
        ("p23_proj_15", 15),
        ("p24_proj_30", 30),
    ] {
        verify_scalar_1d_f64(name, |m| build_projectile(m, steps), 0.72, 1e-6, 1e-6);
        verified += 1;
    }

    // p25: Logistic map iteration loop `x = r * x * (1 - x)`.
    for (name, iters) in [("p25_logistic_4", 4), ("p26_logistic_8", 8)] {
        verify_scalar_1d_f64(
            name,
            |m| {
                let (fid, entry) = new_fn(m, name, &[("x", Type::F64)], Type::F64);
                let acc = local(m, fid, "acc", Type::F64);
                let i = local(m, fid, "i", Type::I32);
                let cond = local(m, fid, "c", Type::Bool);
                let one_m = local(m, fid, "om", Type::F64);
                let p = local(m, fid, "p", Type::F64);
                push_assign(m, fid, entry, acc, Rvalue::Use(Operand::copy_local(LocalId(0))));
                push_assign(m, fid, entry, i, Rvalue::Use(Operand::Const(ConstValue::I32(0))));
                let hdr = m.functions[fid.index()].add_block();
                let body = m.functions[fid.index()].add_block();
                let exit = m.functions[fid.index()].add_block();
                m.functions[fid.index()].blocks[entry.index()].set_term(Terminator::Goto(hdr));
                push_assign(m, fid, hdr, cond, Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::I32(iters)) });
                m.functions[fid.index()].blocks[hdr.index()].set_term(Terminator::Branch { cond: Operand::copy_local(cond), then_block: body, else_block: exit, span: sp() });
                push_assign(m, fid, body, one_m, Rvalue::BinaryOp { op: BinOp::FSub, lhs: Operand::Const(ConstValue::F64(1.0)), rhs: Operand::copy_local(acc) });
                push_assign(m, fid, body, p, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(acc), rhs: Operand::copy_local(one_m) });
                push_assign(m, fid, body, acc, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(p), rhs: Operand::Const(ConstValue::F64(2.1)) });
                push_assign(m, fid, body, i, Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::I32(1)) });
                m.functions[fid.index()].blocks[body.index()].set_term(Terminator::Goto(hdr));
                set_ret(m, fid, exit, Operand::copy_local(acc));
                fid
            },
            0.31,
            1e-8,
            1e-8,
        );
        verified += 1;
    }

    // p27: Newton-Raphson sqrt loop.
    verify_scalar_1d_f64(
        "p27_newton_sqrt",
        |m| {
            let (fid, entry) = new_fn(m, "nsqrt", &[("a", Type::F64)], Type::F64);
            let y = local(m, fid, "y", Type::F64);
            let i = local(m, fid, "i", Type::I32);
            let c = local(m, fid, "c", Type::Bool);
            let q = local(m, fid, "q", Type::F64);
            let s = local(m, fid, "s", Type::F64);
            push_assign(m, fid, entry, y, Rvalue::Use(Operand::Const(ConstValue::F64(2.0))));
            push_assign(m, fid, entry, i, Rvalue::Use(Operand::Const(ConstValue::I32(0))));
            let hdr = m.functions[fid.index()].add_block();
            let body = m.functions[fid.index()].add_block();
            let exit = m.functions[fid.index()].add_block();
            m.functions[fid.index()].blocks[entry.index()].set_term(Terminator::Goto(hdr));
            push_assign(m, fid, hdr, c, Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::I32(6)) });
            m.functions[fid.index()].blocks[hdr.index()].set_term(Terminator::Branch { cond: Operand::copy_local(c), then_block: body, else_block: exit, span: sp() });
            push_assign(m, fid, body, q, Rvalue::BinaryOp { op: BinOp::FDiv, lhs: Operand::copy_local(LocalId(0)), rhs: Operand::copy_local(y) });
            push_assign(m, fid, body, s, Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(y), rhs: Operand::copy_local(q) });
            push_assign(m, fid, body, y, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(s), rhs: Operand::Const(ConstValue::F64(0.5)) });
            push_assign(m, fid, body, i, Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::I32(1)) });
            m.functions[fid.index()].blocks[body.index()].set_term(Terminator::Goto(hdr));
            set_ret(m, fid, exit, Operand::copy_local(y));
            fid
        },
        7.5,
        1e-9,
        1e-9,
    );
    verified += 1;

    // p28: Loop with internal if/else branch.
    verify_scalar_1d_f64(
        "p28_loop_branch",
        |m| {
            let (fid, entry) = new_fn(m, "lb", &[("x", Type::F64)], Type::F64);
            let acc = local(m, fid, "acc", Type::F64);
            let i = local(m, fid, "i", Type::I32);
            let c = local(m, fid, "c", Type::Bool);
            let is_big = local(m, fid, "big", Type::Bool);
            let hdr = m.functions[fid.index()].add_block();
            let body = m.functions[fid.index()].add_block();
            let tb = m.functions[fid.index()].add_block();
            let eb = m.functions[fid.index()].add_block();
            let latch = m.functions[fid.index()].add_block();
            let exit = m.functions[fid.index()].add_block();
            push_assign(m, fid, entry, acc, Rvalue::Use(Operand::copy_local(LocalId(0))));
            push_assign(m, fid, entry, i, Rvalue::Use(Operand::Const(ConstValue::I32(0))));
            m.functions[fid.index()].blocks[entry.index()].set_term(Terminator::Goto(hdr));
            push_assign(m, fid, hdr, c, Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::I32(8)) });
            m.functions[fid.index()].blocks[hdr.index()].set_term(Terminator::Branch { cond: Operand::copy_local(c), then_block: body, else_block: exit, span: sp() });
            push_assign(m, fid, body, is_big, Rvalue::BinaryOp { op: BinOp::Gt, lhs: Operand::copy_local(acc), rhs: Operand::Const(ConstValue::F64(1.0)) });
            m.functions[fid.index()].blocks[body.index()].set_term(Terminator::Branch { cond: Operand::copy_local(is_big), then_block: tb, else_block: eb, span: sp() });
            push_assign(m, fid, tb, acc, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(acc), rhs: Operand::Const(ConstValue::F64(0.6)) });
            m.functions[fid.index()].blocks[tb.index()].set_term(Terminator::Goto(latch));
            push_assign(m, fid, eb, acc, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(acc), rhs: Operand::Const(ConstValue::F64(1.4)) });
            m.functions[fid.index()].blocks[eb.index()].set_term(Terminator::Goto(latch));
            push_assign(m, fid, latch, i, Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::I32(1)) });
            m.functions[fid.index()].blocks[latch.index()].set_term(Terminator::Goto(hdr));
            set_ret(m, fid, exit, Operand::copy_local(acc));
            fid
        },
        0.55,
        1e-8,
        1e-8,
    );
    verified += 1;

    // p29: Nested double loop (`Unlimited` reverse + forward).
    verify_scalar_1d_f64(
        "p29_nested_loop",
        |m| {
            let (fid, entry) = new_fn(m, "nl", &[("x", Type::F64)], Type::F64);
            let acc = local(m, fid, "acc", Type::F64);
            let i = local(m, fid, "i", Type::I32);
            let j = local(m, fid, "j", Type::I32);
            let ci = local(m, fid, "ci", Type::Bool);
            let cj = local(m, fid, "cj", Type::Bool);
            let ohdr = m.functions[fid.index()].add_block();
            let obody = m.functions[fid.index()].add_block();
            let ihdr = m.functions[fid.index()].add_block();
            let ibody = m.functions[fid.index()].add_block();
            let olatch = m.functions[fid.index()].add_block();
            let exit = m.functions[fid.index()].add_block();
            push_assign(m, fid, entry, acc, Rvalue::Use(Operand::copy_local(LocalId(0))));
            push_assign(m, fid, entry, i, Rvalue::Use(Operand::Const(ConstValue::I32(0))));
            m.functions[fid.index()].blocks[entry.index()].set_term(Terminator::Goto(ohdr));
            push_assign(m, fid, ohdr, ci, Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::I32(3)) });
            m.functions[fid.index()].blocks[ohdr.index()].set_term(Terminator::Branch { cond: Operand::copy_local(ci), then_block: obody, else_block: exit, span: sp() });
            push_assign(m, fid, obody, j, Rvalue::Use(Operand::Const(ConstValue::I32(0))));
            m.functions[fid.index()].blocks[obody.index()].set_term(Terminator::Goto(ihdr));
            push_assign(m, fid, ihdr, cj, Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(j), rhs: Operand::Const(ConstValue::I32(4)) });
            m.functions[fid.index()].blocks[ihdr.index()].set_term(Terminator::Branch { cond: Operand::copy_local(cj), then_block: ibody, else_block: olatch, span: sp() });
            let t = local(m, fid, "t", Type::F64);
            push_assign(m, fid, ibody, t, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(acc), rhs: Operand::Const(ConstValue::F64(0.95)) });
            push_assign(m, fid, ibody, acc, Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(t), rhs: Operand::Const(ConstValue::F64(0.1)) });
            push_assign(m, fid, ibody, j, Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(j), rhs: Operand::Const(ConstValue::I32(1)) });
            m.functions[fid.index()].blocks[ibody.index()].set_term(Terminator::Goto(ihdr));
            push_assign(m, fid, olatch, i, Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::I32(1)) });
            m.functions[fid.index()].blocks[olatch.index()].set_term(Terminator::Goto(ohdr));
            set_ret(m, fid, exit, Operand::copy_local(acc));
            fid
        },
        1.2,
        1e-9,
        1e-9,
    );
    verified += 1;

    // p30: Loop with early break.
    verify_scalar_1d_f64(
        "p30_loop_break",
        |m| {
            let (fid, entry) = new_fn(m, "lbk", &[("x", Type::F64)], Type::F64);
            let acc = local(m, fid, "acc", Type::F64);
            let i = local(m, fid, "i", Type::I32);
            let c = local(m, fid, "c", Type::Bool);
            let brk = local(m, fid, "brk", Type::Bool);
            let hdr = m.functions[fid.index()].add_block();
            let body = m.functions[fid.index()].add_block();
            let cont = m.functions[fid.index()].add_block();
            let exit = m.functions[fid.index()].add_block();
            push_assign(m, fid, entry, acc, Rvalue::Use(Operand::copy_local(LocalId(0))));
            push_assign(m, fid, entry, i, Rvalue::Use(Operand::Const(ConstValue::I32(0))));
            m.functions[fid.index()].blocks[entry.index()].set_term(Terminator::Goto(hdr));
            push_assign(m, fid, hdr, c, Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::I32(20)) });
            m.functions[fid.index()].blocks[hdr.index()].set_term(Terminator::Branch { cond: Operand::copy_local(c), then_block: body, else_block: exit, span: sp() });
            push_assign(m, fid, body, acc, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(acc), rhs: Operand::Const(ConstValue::F64(1.3)) });
            push_assign(m, fid, body, brk, Rvalue::BinaryOp { op: BinOp::Gt, lhs: Operand::copy_local(acc), rhs: Operand::Const(ConstValue::F64(4.0)) });
            m.functions[fid.index()].blocks[body.index()].set_term(Terminator::Branch { cond: Operand::copy_local(brk), then_block: exit, else_block: cont, span: sp() });
            push_assign(m, fid, cont, i, Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::I32(1)) });
            m.functions[fid.index()].blocks[cont.index()].set_term(Terminator::Goto(hdr));
            set_ret(m, fid, exit, Operand::copy_local(acc));
            fid
        },
        1.1,
        1e-9,
        1e-9,
    );
    verified += 1;

    // p31..p36: Structs, mixed int+float struct fields, nested structs, tuples, Swap.
    for case in 0..6 {
        let name = format!("p{}_agg_{case}", 31 + case);
        verify_scalar_1d_f64(
            &name,
            |m| {
                let s_id = m.add_struct(StructDef {
                    id: StructId(0),
                    name: "State".into(),
                    fields: vec![
                        FieldDef { name: "x".into(), ty: Type::F64, span: sp(), default_value: None },
                        FieldDef { name: "tag".into(), ty: Type::I32, span: sp(), default_value: None },
                        FieldDef { name: "v".into(), ty: Type::F64, span: sp(), default_value: None },
                    ],
                    is_copy: true,
                    is_world: false,
                    span: sp(),
                });
                let (fid, b) = new_fn(m, &name, &[("x", Type::F64)], Type::F64);
                let s = local(m, fid, "s", Type::Struct(s_id));
                let s2 = local(m, fid, "s2", Type::F64);
                let v = local(m, fid, "v", Type::F64);
                push_assign(m, fid, b, v, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(LocalId(0)), rhs: Operand::Const(ConstValue::F64((case + 2) as f64)) });
                push_assign(m, fid, b, s, Rvalue::Aggregate {
                    kind: AggregateKind::Struct(s_id),
                    operands: vec![Operand::copy_local(LocalId(0)), Operand::Const(ConstValue::I32(case)), Operand::copy_local(v)],
                });
                if case == 4 {
                    m.functions[fid.index()].blocks[b.index()].push(Statement::Swap {
                        a: Place::local(s).field(0),
                        b: Place::local(s).field(2),
                        span: sp(),
                    });
                }
                if case == 5 {
                    let tup = local(m, fid, "tup", Type::Tuple(vec![Type::I32, Type::F64]));
                    push_assign(m, fid, b, tup, Rvalue::Aggregate {
                        kind: AggregateKind::Tuple,
                        operands: vec![Operand::Const(ConstValue::I32(9)), Operand::Copy(Place::local(s).field(2))],
                    });
                    push_assign(m, fid, b, s2, Rvalue::BinaryOp {
                        op: BinOp::FMul,
                        lhs: Operand::Copy(Place::local(s).field(0)),
                        rhs: Operand::Copy(Place::local(tup).field(1)),
                    });
                } else {
                    push_assign(m, fid, b, s2, Rvalue::BinaryOp {
                        op: BinOp::FMul,
                        lhs: Operand::Copy(Place::local(s).field(0)),
                        rhs: Operand::Copy(Place::local(s).field(2)),
                    });
                }
                set_ret(m, fid, b, Operand::copy_local(s2));
                fid
            },
            1.4 + case as f64 * 0.1,
            1e-9,
            1e-9,
        );
        verified += 1;
    }

    // p37..p41: Arrays, dynamic index, refs, slices, ColumnsView (immutable).
    verify_scalar_1d_f64(
        "p37_array_dyn_idx",
        |m| {
            let (fid, b) = new_fn(m, "arr_dyn", &[("x", Type::F64)], Type::F64);
            let arr = local(m, fid, "arr", Type::Array(Box::new(Type::F64), 4));
            let i1 = local(m, fid, "i1", Type::U32);
            let x2 = local(m, fid, "x2", Type::F64);
            push_assign(m, fid, b, x2, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(LocalId(0)), rhs: Operand::copy_local(LocalId(0)) });
            push_assign(m, fid, b, arr, Rvalue::Aggregate {
                kind: AggregateKind::Array(Type::F64),
                operands: vec![Operand::copy_local(LocalId(0)), Operand::copy_local(x2), Operand::Const(ConstValue::F64(3.0)), Operand::copy_local(LocalId(0))],
            });
            push_assign(m, fid, b, i1, Rvalue::Use(Operand::Const(ConstValue::U32(1))));
            let out = local(m, fid, "out", Type::F64);
            push_assign(m, fid, b, out, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::Copy(Place::local(arr).index(i1)), rhs: Operand::copy_local(LocalId(0)) });
            set_ret(m, fid, b, Operand::copy_local(out));
            fid
        },
        1.5,
        1e-9,
        1e-9,
    );
    verified += 1;

    verify_scalar_1d_f64(
        "p38_array_loop_mut",
        |m| {
            let (fid, entry) = new_fn(m, "arr_lp", &[("x", Type::F64)], Type::F64);
            let arr = local(m, fid, "arr", Type::Array(Box::new(Type::F64), 4));
            let i = local(m, fid, "i", Type::U32);
            let c = local(m, fid, "c", Type::Bool);
            let sum = local(m, fid, "sum", Type::F64);
            push_assign(m, fid, entry, arr, Rvalue::Aggregate {
                kind: AggregateKind::Array(Type::F64),
                operands: vec![Operand::copy_local(LocalId(0)), Operand::Const(ConstValue::F64(1.0)), Operand::Const(ConstValue::F64(2.0)), Operand::Const(ConstValue::F64(3.0))],
            });
            push_assign(m, fid, entry, i, Rvalue::Use(Operand::Const(ConstValue::U32(1))));
            push_assign(m, fid, entry, sum, Rvalue::Use(Operand::Const(ConstValue::F64(0.0))));
            let hdr = m.functions[fid.index()].add_block();
            let body = m.functions[fid.index()].add_block();
            let exit = m.functions[fid.index()].add_block();
            m.functions[fid.index()].blocks[entry.index()].set_term(Terminator::Goto(hdr));
            push_assign(m, fid, hdr, c, Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32(4)) });
            m.functions[fid.index()].blocks[hdr.index()].set_term(Terminator::Branch { cond: Operand::copy_local(c), then_block: body, else_block: exit, span: sp() });
            let prev = local(m, fid, "prev", Type::F64);
            let im1 = local(m, fid, "im1", Type::U32);
            push_assign(m, fid, body, im1, Rvalue::BinaryOp { op: BinOp::CheckedSub, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32(1)) });
            push_assign(m, fid, body, prev, Rvalue::Use(Operand::Copy(Place::local(arr).index(im1))));
            let prod = local(m, fid, "prod", Type::F64);
            push_assign(m, fid, body, prod, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(prev), rhs: Operand::Copy(Place::local(arr).index(i)) });
            m.functions[fid.index()].blocks[body.index()].push(Statement::Assign {
                place: Place::local(arr).index(i),
                rvalue: Rvalue::Use(Operand::copy_local(prod)),
                span: sp(),
            });
            push_assign(m, fid, body, sum, Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(sum), rhs: Operand::copy_local(prod) });
            push_assign(m, fid, body, i, Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32(1)) });
            m.functions[fid.index()].blocks[body.index()].set_term(Terminator::Goto(hdr));
            set_ret(m, fid, exit, Operand::copy_local(sum));
            fid
        },
        1.25,
        1e-9,
        1e-9,
    );
    verified += 1;

    // p39: Mutable borrow ref inside function.
    verify_scalar_1d_f64(
        "p39_local_mut_ref",
        |m| {
            let (fid, b) = new_fn(m, "lref", &[("x", Type::F64)], Type::F64);
            let r = local(m, fid, "r", Type::Ref { mutable: true, inner: Box::new(Type::F64) });
            let y = local(m, fid, "y", Type::F64);
            push_assign(m, fid, b, r, Rvalue::Borrow { mutable: true, place: Place::local(LocalId(0)) });
            push_assign(m, fid, b, y, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::Copy(Place::local(r).deref()), rhs: Operand::Copy(Place::local(r).deref()) });
            m.functions[fid.index()].blocks[b.index()].push(Statement::Assign {
                place: Place::local(r).deref(),
                rvalue: Rvalue::Use(Operand::copy_local(y)),
                span: sp(),
            });
            set_ret(m, fid, b, Operand::copy_local(LocalId(0)));
            fid
        },
        2.4,
        1e-9,
        1e-9,
    );
    verified += 1;

    // p40: Immutable Ref parameter in forward + reverse, executed in VM.
    {
        let mut m = Module::new("p40_ref_param");
        let (fid, b) = new_fn(&mut m, "sq_ref", &[("p", Type::Ref { mutable: false, inner: Box::new(Type::F64) })], Type::F64);
        let y = local(&mut m, fid, "y", Type::F64);
        push_assign(&mut m, fid, b, y, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::Copy(Place::local(LocalId(0)).deref()), rhs: Operand::Copy(Place::local(LocalId(0)).deref()) });
        set_ret(&mut m, fid, b, Operand::copy_local(y));
        let fwd = build_forward_jvp(&mut m, fid, &AutodiffOptions::default()).expect("fwd");
        let rev = build_reverse_grad(&mut m, fid, &AutodiffOptions::default()).expect("rev");
        assert_eq!(m.functions[fwd.func_id.index()].param_count, 2);
        assert_eq!(m.functions[rev.func_id.index()].param_count, 2);

        let f_ref_ty = Type::Ref { mutable: false, inner: Box::new(Type::F64) };
        let m_ref_ty = Type::Ref { mutable: true, inner: Box::new(Type::F64) };
        let (w_fwd, wb) = new_fn(&mut m, "run_p40_fwd", &[("x", Type::F64), ("dx", Type::F64)], Type::Tuple(vec![Type::F64, Type::F64]));
        let pr = local(&mut m, w_fwd, "pr", f_ref_ty.clone());
        let dpr = local(&mut m, w_fwd, "dpr", f_ref_ty.clone());
        let fout = local(&mut m, w_fwd, "fout", Type::Tuple(vec![Type::F64, Type::F64]));
        let wb2 = m.functions[w_fwd.index()].add_block();
        push_assign(&mut m, w_fwd, wb, pr, Rvalue::Borrow { mutable: false, place: Place::local(LocalId(0)) });
        push_assign(&mut m, w_fwd, wb, dpr, Rvalue::Borrow { mutable: false, place: Place::local(LocalId(1)) });
        m.functions[w_fwd.index()].blocks[wb.index()].set_term(Terminator::Call {
            callee: Operand::FuncRef(fwd.func_id),
            args: vec![Operand::copy_local(pr), Operand::copy_local(dpr)],
            dst: Some(Place::local(fout)),
            next: wb2,
            span: sp(),
        });
        set_ret(&mut m, w_fwd, wb2, Operand::copy_local(fout));

        let (w_rev, rb) = new_fn(&mut m, "run_p40_rev", &[("x", Type::F64)], Type::Tuple(vec![Type::F64, Type::F64]));
        let dx_slot = local(&mut m, w_rev, "dx_slot", Type::F64);
        let r_pr = local(&mut m, w_rev, "r_pr", f_ref_ty);
        let r_adj = local(&mut m, w_rev, "r_adj", m_ref_ty);
        let rout = local(&mut m, w_rev, "rout", Type::Tuple(vec![Type::F64, Type::Unit]));
        let rpair = local(&mut m, w_rev, "rpair", Type::Tuple(vec![Type::F64, Type::F64]));
        let rb2 = m.functions[w_rev.index()].add_block();
        push_assign(&mut m, w_rev, rb, dx_slot, Rvalue::Use(Operand::Const(ConstValue::F64(0.0))));
        push_assign(&mut m, w_rev, rb, r_pr, Rvalue::Borrow { mutable: false, place: Place::local(LocalId(0)) });
        push_assign(&mut m, w_rev, rb, r_adj, Rvalue::Borrow { mutable: true, place: Place::local(dx_slot) });
        m.functions[w_rev.index()].blocks[rb.index()].set_term(Terminator::Call {
            callee: Operand::FuncRef(rev.func_id),
            args: vec![Operand::copy_local(r_pr), Operand::Move(Place::local(r_adj))],
            dst: Some(Place::local(rout)),
            next: rb2,
            span: sp(),
        });
        push_assign(&mut m, w_rev, rb2, rpair, Rvalue::Aggregate {
            kind: AggregateKind::Tuple,
            operands: vec![Operand::Copy(Place::local(rout).field(0)), Operand::copy_local(dx_slot)],
        });
        set_ret(&mut m, w_rev, rb2, Operand::copy_local(rpair));

        verify_all(&mut m).expect("verify ref param");
        let x = 2.75_f64;
        let (fy, fdy) = as_pair(run_vm(&m, "run_p40_fwd", vec![Value::F64(x), Value::F64(1.0)]).0);
        let (ry, rdx) = as_pair(run_vm(&m, "run_p40_rev", vec![Value::F64(x)]).0);
        assert_eq!(as_f64(&fy).to_bits(), (x * x).to_bits());
        assert_eq!(as_f64(&ry).to_bits(), (x * x).to_bits());
        assert_close("p40_ref_param[fwd]", as_f64(&fdy), 2.0 * x, 1e-12, 1e-12);
        assert_close("p40_ref_param[rev]", as_f64(&rdx), 2.0 * x, 1e-12, 1e-12);
        verified += 1;
    }

    // p41: Immutable ColumnsView projection parameter verified in VM for both forward and reverse.
    {
        let mut m = Module::new("p41_columns_view");
        let row = m.add_struct(StructDef {
            id: StructId(0),
            name: "Particle".into(),
            fields: vec![
                FieldDef { name: "x".into(), ty: Type::F64, span: sp(), default_value: None },
                FieldDef { name: "id".into(), ty: Type::U32, span: sp(), default_value: None },
            ],
            is_copy: true,
            is_world: false,
            span: sp(),
        });
        let etid = m.add_table_type("Particle", Type::Struct(row));
        let cv_ty = Type::ColumnsView { mutable: false, elem_type: etid, fields: vec![0] };
        let (fid, b) = new_fn(&mut m, "cv_fn", &[("view", cv_ty.clone())], Type::F64);
        let col = local(&mut m, fid, "col", Type::Slice { mutable: false, elem: Box::new(Type::F64) });
        let i0 = local(&mut m, fid, "i0", Type::U32);
        let y = local(&mut m, fid, "y", Type::F64);
        push_assign(&mut m, fid, b, col, Rvalue::ColumnsViewField { view: Place::local(LocalId(0)), field_pos: 0 });
        push_assign(&mut m, fid, b, i0, Rvalue::Use(Operand::Const(ConstValue::U32(0))));
        push_assign(&mut m, fid, b, y, Rvalue::BinaryOp {
            op: BinOp::FMul,
            lhs: Operand::Copy(Place::local(col).index(i0)),
            rhs: Operand::Copy(Place::local(col).index(i0)),
        });
        set_ret(&mut m, fid, b, Operand::copy_local(y));
        let fwd = build_forward_jvp(&mut m, fid, &AutodiffOptions::default()).expect("fwd cv");
        let rev = build_reverse_grad(&mut m, fid, &AutodiffOptions::default()).expect("rev cv");

        let f_slice_ty = Type::Slice { mutable: false, elem: Box::new(Type::F64) };
        let m_slice_ty = Type::Slice { mutable: true, elem: Box::new(Type::F64) };
        let arr1_ty = Type::Array(Box::new(Type::F64), 1);

        let (w_fwd, wb) = new_fn(&mut m, "run_p41_fwd", &[("x0", Type::F64), ("dx0", Type::F64)], Type::Tuple(vec![Type::F64, Type::F64]));
        let cols_f = local(&mut m, w_fwd, "cols", Type::Columns(etid));
        let pt_f = local(&mut m, w_fwd, "pt", Type::Struct(row));
        let view_f = local(&mut m, w_fwd, "view", cv_ty.clone());
        let darr_f = local(&mut m, w_fwd, "darr", arr1_ty.clone());
        let dsl_f = local(&mut m, w_fwd, "dsl", f_slice_ty);
        let fout = local(&mut m, w_fwd, "fout", Type::Tuple(vec![Type::F64, Type::F64]));
        let wb2 = m.functions[w_fwd.index()].add_block();
        push_assign(&mut m, w_fwd, wb, cols_f, Rvalue::ColumnsNew { elem_type: etid, capacity: Operand::Const(ConstValue::U32(1)) });
        push_assign(&mut m, w_fwd, wb, pt_f, Rvalue::Aggregate { kind: AggregateKind::Struct(row), operands: vec![Operand::copy_local(LocalId(0)), Operand::Const(ConstValue::U32(7))] });
        m.functions[w_fwd.index()].blocks[wb.index()].push(Statement::ColumnsPush { columns: Place::local(cols_f), value: Operand::copy_local(pt_f), span: sp() });
        push_assign(&mut m, w_fwd, wb, view_f, Rvalue::ColumnsProject { columns: Place::local(cols_f), fields: vec![0], mutable: false });
        push_assign(&mut m, w_fwd, wb, darr_f, Rvalue::Aggregate { kind: AggregateKind::Array(Type::F64), operands: vec![Operand::copy_local(LocalId(1))] });
        push_assign(&mut m, w_fwd, wb, dsl_f, Rvalue::Subslice { place: Place::local(darr_f), start: Operand::Const(ConstValue::U64(0)), end: Operand::Const(ConstValue::U64(1)), mutable: false });
        m.functions[w_fwd.index()].blocks[wb.index()].set_term(Terminator::Call {
            callee: Operand::FuncRef(fwd.func_id),
            args: vec![Operand::copy_local(view_f), Operand::copy_local(dsl_f)],
            dst: Some(Place::local(fout)),
            next: wb2,
            span: sp(),
        });
        m.functions[w_fwd.index()].blocks[wb2.index()].push(Statement::Drop { place: Place::local(cols_f), span: sp() });
        set_ret(&mut m, w_fwd, wb2, Operand::copy_local(fout));

        let (w_rev, rb) = new_fn(&mut m, "run_p41_rev", &[("x0", Type::F64)], Type::Tuple(vec![Type::F64, Type::F64]));
        let cols_r = local(&mut m, w_rev, "cols", Type::Columns(etid));
        let pt_r = local(&mut m, w_rev, "pt", Type::Struct(row));
        let view_r = local(&mut m, w_rev, "view", cv_ty);
        let darr_r = local(&mut m, w_rev, "darr", arr1_ty);
        let dsl_r = local(&mut m, w_rev, "dsl", m_slice_ty);
        let ri0 = local(&mut m, w_rev, "i0", Type::U32);
        let rout = local(&mut m, w_rev, "rout", Type::Tuple(vec![Type::F64, Type::Unit]));
        let rpair = local(&mut m, w_rev, "rpair", Type::Tuple(vec![Type::F64, Type::F64]));
        let rb2 = m.functions[w_rev.index()].add_block();
        push_assign(&mut m, w_rev, rb, cols_r, Rvalue::ColumnsNew { elem_type: etid, capacity: Operand::Const(ConstValue::U32(1)) });
        push_assign(&mut m, w_rev, rb, pt_r, Rvalue::Aggregate { kind: AggregateKind::Struct(row), operands: vec![Operand::copy_local(LocalId(0)), Operand::Const(ConstValue::U32(7))] });
        m.functions[w_rev.index()].blocks[rb.index()].push(Statement::ColumnsPush { columns: Place::local(cols_r), value: Operand::copy_local(pt_r), span: sp() });
        push_assign(&mut m, w_rev, rb, view_r, Rvalue::ColumnsProject { columns: Place::local(cols_r), fields: vec![0], mutable: false });
        push_assign(&mut m, w_rev, rb, darr_r, Rvalue::Aggregate { kind: AggregateKind::Array(Type::F64), operands: vec![Operand::Const(ConstValue::F64(0.0))] });
        push_assign(&mut m, w_rev, rb, dsl_r, Rvalue::Subslice { place: Place::local(darr_r), start: Operand::Const(ConstValue::U64(0)), end: Operand::Const(ConstValue::U64(1)), mutable: true });
        m.functions[w_rev.index()].blocks[rb.index()].set_term(Terminator::Call {
            callee: Operand::FuncRef(rev.func_id),
            args: vec![Operand::copy_local(view_r), Operand::Move(Place::local(dsl_r))],
            dst: Some(Place::local(rout)),
            next: rb2,
            span: sp(),
        });
        push_assign(&mut m, w_rev, rb2, ri0, Rvalue::Use(Operand::Const(ConstValue::U32(0))));
        push_assign(&mut m, w_rev, rb2, rpair, Rvalue::Aggregate {
            kind: AggregateKind::Tuple,
            operands: vec![Operand::Copy(Place::local(rout).field(0)), Operand::Copy(Place::local(darr_r).index(ri0))],
        });
        m.functions[w_rev.index()].blocks[rb2.index()].push(Statement::Drop { place: Place::local(cols_r), span: sp() });
        set_ret(&mut m, w_rev, rb2, Operand::copy_local(rpair));

        verify_all(&mut m).expect("verify cv");
        let x0 = 3.25_f64;
        let (fy, fdy) = as_pair(run_vm(&m, "run_p41_fwd", vec![Value::F64(x0), Value::F64(1.0)]).0);
        let (ry, rdx) = as_pair(run_vm(&m, "run_p41_rev", vec![Value::F64(x0)]).0);
        assert_eq!(as_f64(&fy).to_bits(), (x0 * x0).to_bits());
        assert_eq!(as_f64(&ry).to_bits(), (x0 * x0).to_bits());
        assert_close("p41_columns_view[fwd]", as_f64(&fdy), 2.0 * x0, 1e-12, 1e-12);
        assert_close("p41_columns_view[rev]", as_f64(&rdx), 2.0 * x0, 1e-12, 1e-12);
        verified += 1;
    }

    // p42..p47: Vec2 / Vec3 / Vec4 / Mat4 physics & graphics ops (forward + reverse VJP!).
    let vec_tests: Vec<(&str, BinOp, Type, Type, Value, Value)> = vec![
        ("p42_vec2_dot", BinOp::VecDot, Type::Vec2, Type::Vec2, Value::Vec2([1.2, -0.8]), Value::Vec2([0.5, 2.1])),
        ("p43_vec3_dot", BinOp::VecDot, Type::Vec3, Type::Vec3, Value::Vec3([1.0, 2.0, -3.0]), Value::Vec3([0.4, -1.5, 2.2])),
        ("p44_vec3_cross", BinOp::VecCross, Type::Vec3, Type::Vec3, Value::Vec3([1.0, 2.0, 3.0]), Value::Vec3([4.0, -5.0, 6.0])),
        ("p45_vec4_mul", BinOp::VecMul, Type::Vec4, Type::Vec4, Value::Vec4([1.0, -2.0, 0.5, 3.0]), Value::Vec4([2.0, 0.25, -4.0, 1.5])),
        ("p46_vec3_scale", BinOp::VecScale, Type::Vec3, Type::F32, Value::Vec3([1.5, -2.5, 0.75]), Value::F32(1.8)),
        ("p47_mat4_vec4", BinOp::MatVecMul, Type::Mat4, Type::Vec4,
            Value::Mat4([1.0, 0.2, -0.1, 0.0,  0.3, 1.1, 0.4, 0.0,  -0.2, 0.1, 0.9, 0.0,  0.5, -0.3, 0.2, 1.0]),
            Value::Vec4([0.8, -1.2, 0.5, 1.0])),
    ];
    for (name, op, lt, rt, lv, rv) in vec_tests {
        let mut m = Module::new(name);
        let ret_ty = match op {
            BinOp::VecDot => Type::F32,
            BinOp::MatVecMul => Type::Vec4,
            _ => lt.clone(),
        };
        let (fid, b) = new_fn(&mut m, name, &[("a", lt.clone()), ("b", rt.clone())], ret_ty.clone());
        let out = local(&mut m, fid, "out", ret_ty.clone());
        push_assign(&mut m, fid, b, out, Rvalue::BinaryOp { op, lhs: Operand::copy_local(LocalId(0)), rhs: Operand::copy_local(LocalId(1)) });
        set_ret(&mut m, fid, b, Operand::copy_local(out));
        let rev = build_reverse_vjp(&mut m, fid, &AutodiffOptions::default()).expect("rev vjp");
        let fwd = build_forward_jvp(&mut m, fid, &AutodiffOptions::default()).expect("fwd jvp");
        verify_all(&mut m).expect("verify vec");
        let seed = match &ret_ty {
            Type::F32 => Value::F32(1.0),
            Type::Vec2 => Value::Vec2([0.3, -0.7]),
            Type::Vec3 => Value::Vec3([0.3, -0.7, 1.1]),
            Type::Vec4 => Value::Vec4([0.3, -0.7, 1.1, -0.2]),
            _ => unreachable!(),
        };
        let (_, grads) = as_pair(run_vm(&m, &rev.func_name, vec![lv.clone(), rv.clone(), seed.clone()]).0);
        let Value::Tuple(gs) = grads else { panic!("tuple") };
        let (fv, _) = run_vm(&m, &fwd.func_name, vec![lv.clone(), rv.clone(), zero_val(&lt), zero_val(&rt)]);
        let _ = fv;
        // Adjoint identity: <seed, JVP(f)(x, dx)> == <VJP(f)(x, seed), dx> for every basis direction.
        check_vjp_jvp_identity(name, &m, &fwd.func_name, &gs, &lv, &rv, &lt, &rt, &seed);
        verified += 1;
    }

    // Extra coverage for remaining vector/matrix ops: VecAdd, VecSub, VecDiv, VecNeg, VecLen, MatMul.
    verify_scalar_1d_f32_vs_f64(
        "vec_add_sub_div_neg_len",
        |m| {
            let (fid, b) = new_fn(m, "vall", &[("x", Type::F32)], Type::F32);
            let a = local(m, fid, "a", Type::Vec3);
            let c = local(m, fid, "c", Type::Vec3);
            let s1 = local(m, fid, "s1", Type::Vec3);
            let s2 = local(m, fid, "s2", Type::Vec3);
            let s3 = local(m, fid, "s3", Type::Vec3);
            let s4 = local(m, fid, "s4", Type::Vec3);
            let out = local(m, fid, "out", Type::F32);
            push_assign(m, fid, b, a, Rvalue::Aggregate { kind: AggregateKind::Vec3, operands: vec![Operand::copy_local(LocalId(0)), Operand::Const(ConstValue::F32(2.0)), Operand::Const(ConstValue::F32(-1.0))] });
            push_assign(m, fid, b, c, Rvalue::Aggregate { kind: AggregateKind::Vec3, operands: vec![Operand::Const(ConstValue::F32(1.0)), Operand::copy_local(LocalId(0)), Operand::Const(ConstValue::F32(3.0))] });
            push_assign(m, fid, b, s1, Rvalue::BinaryOp { op: BinOp::VecAdd, lhs: Operand::copy_local(a), rhs: Operand::copy_local(c) });
            push_assign(m, fid, b, s2, Rvalue::BinaryOp { op: BinOp::VecSub, lhs: Operand::copy_local(s1), rhs: Operand::Const(ConstValue::Vec3([0.5, 0.25, -0.5])) });
            push_assign(m, fid, b, s3, Rvalue::BinaryOp { op: BinOp::VecDiv, lhs: Operand::copy_local(s2), rhs: Operand::Const(ConstValue::Vec3([2.0, 1.5, 4.0])) });
            push_assign(m, fid, b, s4, Rvalue::UnaryOp { op: UnOp::VecNeg, operand: Operand::copy_local(s3) });
            push_assign(m, fid, b, out, Rvalue::UnaryOp { op: UnOp::VecLen, operand: Operand::copy_local(s4) });
            set_ret(m, fid, b, Operand::copy_local(out));
            fid
        },
        |t| {
            let x = -(t + 0.5) / 2.0;
            let y = -(2.0 + t - 0.25) / 1.5;
            let z = -(2.5) / 4.0;
            (x * x + y * y + z * z).sqrt()
        },
        1.25,
        1e-4,
        1e-4,
    );
    {
        let mut m = Module::new("mat4_matmul_id");
        let (fid, b) = new_fn(&mut m, "mm", &[("a", Type::Mat4), ("b", Type::Mat4)], Type::Mat4);
        let out = local(&mut m, fid, "out", Type::Mat4);
        push_assign(&mut m, fid, b, out, Rvalue::BinaryOp { op: BinOp::MatMul, lhs: Operand::copy_local(LocalId(0)), rhs: Operand::copy_local(LocalId(1)) });
        set_ret(&mut m, fid, b, Operand::copy_local(out));
        let rev = build_reverse_vjp(&mut m, fid, &AutodiffOptions::default()).expect("mm rev");
        let fwd = build_forward_jvp(&mut m, fid, &AutodiffOptions::default()).expect("mm fwd");
        verify_all(&mut m).expect("mm verify");
        let a = Value::Mat4([1.0, 0.2, -0.1, 0.0, 0.3, 1.1, 0.4, 0.1, -0.2, 0.1, 0.9, 0.0, 0.5, -0.3, 0.2, 1.0]);
        let bm = Value::Mat4([0.9, -0.1, 0.2, 0.0, 0.4, 1.2, -0.3, 0.0, 0.1, 0.2, 0.8, 0.1, -0.2, 0.5, 0.1, 1.0]);
        let seed = Value::Mat4([0.1, 0.2, -0.3, 0.4, -0.5, 0.6, 0.7, -0.8, 0.9, -0.1, 0.2, 0.3, -0.4, 0.5, -0.6, 0.7]);
        let (_, grads) = as_pair(run_vm(&m, &rev.func_name, vec![a.clone(), bm.clone(), seed.clone()]).0);
        let Value::Tuple(gs) = grads else { panic!("tuple") };
        check_vjp_jvp_identity("mat4_matmul", &m, &fwd.func_name, &gs, &a, &bm, &Type::Mat4, &Type::Mat4, &seed);
    }

    // p48: Vec3 normalize + length dot loss.
    verify_scalar_1d_f32_vs_f64(
        "p48_vec_norm_len",
        |m| {
            let (fid, b) = new_fn(m, "vnl", &[("x", Type::F32)], Type::F32);
            let v = local(m, fid, "v", Type::Vec3);
            let n = local(m, fid, "n", Type::Vec3);
            let l = local(m, fid, "l", Type::F32);
            push_assign(m, fid, b, v, Rvalue::Aggregate {
                kind: AggregateKind::Vec3,
                operands: vec![Operand::copy_local(LocalId(0)), Operand::Const(ConstValue::F32(2.0)), Operand::Const(ConstValue::F32(-1.0))],
            });
            push_assign(m, fid, b, n, Rvalue::UnaryOp { op: UnOp::VecNormalize, operand: Operand::copy_local(v) });
            push_assign(m, fid, b, l, Rvalue::BinaryOp { op: BinOp::VecDot, lhs: Operand::copy_local(n), rhs: Operand::Const(ConstValue::Vec3([0.5, 1.0, -0.3])) });
            set_ret(m, fid, b, Operand::copy_local(l));
            fid
        },
        |t| {
            let len = (t * t + 4.0 + 1.0).sqrt();
            (t * 0.5 + 2.0 * 1.0 + (-1.0) * (-0.3)) / len
        },
        1.5,
        1e-4,
        1e-4,
    );
    verified += 1;

    // p49: Multi-function call graph `f -> g -> h`.
    verify_scalar_1d_f64(
        "p49_call_chain",
        |m| {
            let (h, hb) = new_fn(m, "h_fn", &[("u", Type::F64)], Type::F64);
            let hu = local(m, h, "hu", Type::F64);
            push_assign(m, h, hb, hu, Rvalue::UnaryOp { op: UnOp::FSin, operand: Operand::copy_local(LocalId(0)) });
            set_ret(m, h, hb, Operand::copy_local(hu));

            let (g, gb) = new_fn(m, "g_fn", &[("v", Type::F64)], Type::F64);
            let gt = local(m, g, "gt", Type::F64);
            let gb2 = m.functions[g.index()].add_block();
            let go = local(m, g, "go", Type::F64);
            m.functions[g.index()].blocks[gb.index()].set_term(Terminator::Call {
                callee: Operand::FuncRef(h),
                args: vec![Operand::copy_local(LocalId(0))],
                dst: Some(Place::local(gt)),
                next: gb2,
                span: sp(),
            });
            push_assign(m, g, gb2, go, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(gt), rhs: Operand::copy_local(gt) });
            set_ret(m, g, gb2, Operand::copy_local(go));

            let (f, fb) = new_fn(m, "f_fn", &[("x", Type::F64)], Type::F64);
            let ft = local(m, f, "ft", Type::F64);
            let fb2 = m.functions[f.index()].add_block();
            let fo = local(m, f, "fo", Type::F64);
            m.functions[f.index()].blocks[fb.index()].set_term(Terminator::Call {
                callee: Operand::FuncRef(g),
                args: vec![Operand::copy_local(LocalId(0))],
                dst: Some(Place::local(ft)),
                next: fb2,
                span: sp(),
            });
            push_assign(m, f, fb2, fo, Rvalue::UnaryOp { op: UnOp::FExp, operand: Operand::copy_local(ft) });
            set_ret(m, f, fb2, Operand::copy_local(fo));
            f
        },
        0.9,
        1e-9,
        1e-9,
    );
    verified += 1;

    // p50: Rosenbrock 2D optimization objective `f(x, y) = (1 - x)^2 + 100*(y - x^2)^2`.
    verify_scalar_2d_f64(
        "p50_rosenbrock",
        |m| {
            let (fid, b) = new_fn(m, "rosenbrock", &[("x", Type::F64), ("y", Type::F64)], Type::F64);
            let t1 = local(m, fid, "t1", Type::F64);
            let t1s = local(m, fid, "t1s", Type::F64);
            let x2 = local(m, fid, "x2", Type::F64);
            let t2 = local(m, fid, "t2", Type::F64);
            let t2s = local(m, fid, "t2s", Type::F64);
            let p2 = local(m, fid, "p2", Type::F64);
            let out = local(m, fid, "out", Type::F64);
            push_assign(m, fid, b, t1, Rvalue::BinaryOp { op: BinOp::FSub, lhs: Operand::Const(ConstValue::F64(1.0)), rhs: Operand::copy_local(LocalId(0)) });
            push_assign(m, fid, b, t1s, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(t1), rhs: Operand::copy_local(t1) });
            push_assign(m, fid, b, x2, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(LocalId(0)), rhs: Operand::copy_local(LocalId(0)) });
            push_assign(m, fid, b, t2, Rvalue::BinaryOp { op: BinOp::FSub, lhs: Operand::copy_local(LocalId(1)), rhs: Operand::copy_local(x2) });
            push_assign(m, fid, b, t2s, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(t2), rhs: Operand::copy_local(t2) });
            push_assign(m, fid, b, p2, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::Const(ConstValue::F64(100.0)), rhs: Operand::copy_local(t2s) });
            push_assign(m, fid, b, out, Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(t1s), rhs: Operand::copy_local(p2) });
            set_ret(m, fid, b, Operand::copy_local(out));
            fid
        },
        -0.8,
        0.9,
        1e-6,
        1e-6,
    );
    verified += 1;

    assert_eq!(verified, 50, "expected exactly 50 verified programs");
}

#[test]
fn effect_and_safety_gating_rejects_unsafe_functions() {
    // 1. Capability call.
    {
        let mut m = Module::new("eff_cap");
        let (fid, b) = new_fn(&mut m, "bad", &[("x", Type::F64)], Type::F64);
        m.functions[fid.index()].needs = CapabilitySet::from_names(["Fs"]);
        m.functions[fid.index()].blocks[b.index()].push(Statement::CapabilityCall {
            cap: "Fs".into(),
            method: "read".into(),
            args: Vec::new(),
            dst: None,
            span: sp(),
        });
        set_ret(&mut m, fid, b, Operand::copy_local(LocalId(0)));
        let err = differentiate_function(&mut m, fid, &AutodiffOptions::default()).expect_err("expected AD error");
        assert_eq!(err.code, "E_AD_EFFECTFUL");
    }
    // 2. Print I/O.
    {
        let mut m = Module::new("eff_print");
        let (fid, b) = new_fn(&mut m, "bad", &[("x", Type::F64)], Type::F64);
        m.functions[fid.index()].blocks[b.index()].push(Statement::Print {
            format: PrintFormat::Empty,
            value: None,
            newline: true,
            span: sp(),
        });
        set_ret(&mut m, fid, b, Operand::copy_local(LocalId(0)));
        let err = differentiate_function(&mut m, fid, &AutodiffOptions::default()).expect_err("expected AD error");
        assert_eq!(err.code, "E_AD_EFFECTFUL");
    }
    // 3. Mutable global write & read.
    {
        let mut m = Module::new("eff_global");
        let g = m.add_global(GlobalDef { id: GlobalId(0), name: "g".into(), ty: Type::F64, init: ConstValue::F64(1.0), is_param: false, is_mut: true, span: sp() });
        let (fid, b) = new_fn(&mut m, "bad", &[("x", Type::F64)], Type::F64);
        let t = local(&mut m, fid, "t", Type::F64);
        push_assign(&mut m, fid, b, t, Rvalue::ReadGlobal(g));
        set_ret(&mut m, fid, b, Operand::copy_local(t));
        let err = differentiate_function(&mut m, fid, &AutodiffOptions::default()).expect_err("expected AD error");
        assert_eq!(err.code, "E_AD_EFFECTFUL");
    }
    // 4. @fast_math rejected in strict IEEE mode.
    {
        let mut m = Module::new("eff_fastmath");
        let (fid, b) = new_fn(&mut m, "bad", &[("x", Type::F64)], Type::F64);
        m.functions[fid.index()].is_fast_math = true;
        set_ret(&mut m, fid, b, Operand::copy_local(LocalId(0)));
        let err = differentiate_function(&mut m, fid, &AutodiffOptions::default()).expect_err("expected AD error");
        assert_eq!(err.code, "E_AD_FAST_MATH");
    }
    // 5. Foreign extern "c".
    {
        let mut m = Module::new("eff_extern");
        let ex = m.add_extern_fn(ExternFnDef { id: ExternFnId(0), symbol: "c_fn".into(), library: None, params: vec![Type::F64], param_is_mut_ptr: vec![false], ret: Type::F64 });
        let (fid, b) = new_fn(&mut m, "bad", &[("x", Type::F64)], Type::F64);
        m.functions[fid.index()].extern_c = Some(ex);
        set_ret(&mut m, fid, b, Operand::copy_local(LocalId(0)));
        let err = differentiate_function(&mut m, fid, &AutodiffOptions::default()).expect_err("expected AD error");
        assert_eq!(err.code, "E_AD_EFFECTFUL");
    }
    // 6. Direct recursion.
    {
        let mut m = Module::new("eff_rec");
        let (fid, b) = new_fn(&mut m, "rec", &[("x", Type::F64)], Type::F64);
        let b2 = m.functions[fid.index()].add_block();
        let t = local(&mut m, fid, "t", Type::F64);
        m.functions[fid.index()].blocks[b.index()].set_term(Terminator::Call {
            callee: Operand::FuncRef(fid),
            args: vec![Operand::copy_local(LocalId(0))],
            dst: Some(Place::local(t)),
            next: b2,
            span: sp(),
        });
        set_ret(&mut m, fid, b2, Operand::copy_local(t));
        let err = differentiate_function(&mut m, fid, &AutodiffOptions::default()).expect_err("expected AD error");
        assert_eq!(err.code, "E_AD_RECURSION");
    }
    // 7. Active float bitcast.
    {
        let mut m = Module::new("eff_bitcast");
        let (fid, b) = new_fn(&mut m, "bc", &[("x", Type::F64)], Type::F64);
        let bits = local(&mut m, fid, "bits", Type::U64);
        push_assign(&mut m, fid, b, bits, Rvalue::Cast { kind: CastKind::F64ToBits, operand: Operand::copy_local(LocalId(0)) });
        set_ret(&mut m, fid, b, Operand::copy_local(LocalId(0)));
        let err = differentiate_function(&mut m, fid, &AutodiffOptions::default()).expect_err("expected AD error");
        assert_eq!(err.code, "E_AD_NON_DIFF_OP");
    }
    // 8. Piecewise op rejected when allow_piecewise = false.
    {
        let mut m = Module::new("eff_pw");
        let (fid, b) = new_fn(&mut m, "pw", &[("x", Type::F64)], Type::F64);
        let y = local(&mut m, fid, "y", Type::F64);
        push_assign(&mut m, fid, b, y, Rvalue::UnaryOp { op: UnOp::FAbs, operand: Operand::copy_local(LocalId(0)) });
        set_ret(&mut m, fid, b, Operand::copy_local(y));
        let opts = AutodiffOptions { allow_piecewise: false, ..Default::default() };
        let err = differentiate_function(&mut m, fid, &opts).expect_err("expected AD error");
        assert_eq!(err.code, "E_AD_NON_DIFF_OP");
    }
    // 9. ReverseGrad rejects non-scalar return.
    {
        let mut m = Module::new("eff_vec_grad");
        let (fid, b) = new_fn(&mut m, "vg", &[("v", Type::Vec3)], Type::Vec3);
        set_ret(&mut m, fid, b, Operand::copy_local(LocalId(0)));
        let err = build_reverse_grad(&mut m, fid, &AutodiffOptions::default()).expect_err("expected AD error");
        assert_eq!(err.code, "E_AD_UNSUPPORTED_TYPE");
    }
    // 10. Mutable ColumnsView rejected.
    {
        let mut m = Module::new("eff_mut_cv");
        let etid = m.add_table_type("F64Row", Type::F64);
        let cv = Type::ColumnsView { mutable: true, elem_type: etid, fields: vec![0] };
        let (fid, b) = new_fn(&mut m, "mcv", &[("v", cv)], Type::F64);
        set_ret(&mut m, fid, b, Operand::Const(ConstValue::F64(0.0)));
        let err = differentiate_function(&mut m, fid, &AutodiffOptions::default()).expect_err("expected AD error");
        assert_eq!(err.code, "E_AD_ALIASED_VIEW");
    }
}

#[test]
fn memory_budget_checkpointing_matches_unlimited_exactly() {
    assert_eq!(revolve_split(1, 3), 0);
    assert!(revolve_split(100, 4) >= 1 && revolve_split(100, 4) < 100);

    for steps in [5, 20, 60] {
        let mut m = Module::new("cp_proj");
        let fid = build_projectile(&mut m, steps);
        let unlim = build_reverse_grad(
            &mut m,
            fid,
            &AutodiffOptions { memory_budget: MemoryBudget::Unlimited, generated_name: Some("grad_unlim".into()), ..Default::default() },
        )
        .expect("unlimited");
        let (uv, _) = run_vm(&m, &unlim.func_name, vec![Value::F64(0.68)]);
        let (uy, udx) = as_pair(uv);

        // Tight budget forcing multiple online checkpoint compactions + small replay window.
        for budget in [512usize, 1024usize, 2048usize] {
            let mut bm = Module::new("cp_proj_b");
            let bfid = build_projectile(&mut bm, steps);
            let opts = AutodiffOptions {
                memory_budget: MemoryBudget::Bytes(budget),
                generated_name: Some("grad_cp".into()),
                ..Default::default()
            };
            let bounded = build_reverse_grad(&mut bm, bfid, &opts).expect("checkpointed");
            verify_all(&mut bm).expect("verify checkpointed");
            assert_eq!(bounded.stats.checkpointed_loops, 1);
            assert!(bounded.stats.tape_is_stack_only);
            let f = &bm.functions[bounded.func_id.index()];
            // Replay must also preserve the forward return value while the
            // checkpointed loop executes again. Charge that snapshot too.
            let actual_locals_bytes: usize = [
                "__ad_cp_buf", "__ad_win_buf", "__ad_cur_fr", "__ad_exit_fr", "__ad_ret_sv",
            ]
                .into_iter()
                .map(|nm| {
                    let l = f.locals.iter().find(|l| l.name == nm).expect(nm);
                    slime_mir::layout::type_size_align(&bm, &l.ty, slime_mir::LayoutRule::Abi)
                        .expect("layout")
                        .0 as usize
                })
                .sum();
            assert_eq!(
                bounded.stats.estimated_tape_bytes, actual_locals_bytes,
                "steps={steps} budget={budget}: estimated_tape_bytes must include cp_buf + win_buf + iter_frame + exit_frame + saved return"
            );
            assert!(
                actual_locals_bytes <= budget,
                "actual {actual_locals_bytes} > budget {budget}"
            );
            let (bv, _) = run_vm(&bm, &bounded.func_name, vec![Value::F64(0.68)]);
            let (by, bdx) = as_pair(bv);
            assert_eq!(as_f64(&by).to_bits(), as_f64(&uy).to_bits(), "steps={steps} budget={budget}: primal drift");
            assert_close(
                &format!("steps={steps} budget={budget}"),
                as_f64(&bdx),
                as_f64(&udx),
                1e-12,
                1e-12,
            );
        }

        // Impossibly tiny budget must fail honestly with E_AD_BUDGET_EXCEEDED.
        let mut tm = Module::new("cp_tiny");
        let tfid = build_projectile(&mut tm, steps);
        let err = build_reverse_grad(
            &mut tm,
            tfid,
            &AutodiffOptions { memory_budget: MemoryBudget::Bytes(8), ..Default::default() },
        )
        .expect_err("expected budget exceeded");
        assert_eq!(err.code, "E_AD_BUDGET_EXCEEDED");
    }
}

#[test]
fn reverse_pass_cost_ratio_report_and_budget() {
    type CostCase = (&'static str, Box<dyn Fn(&mut Module) -> slime_mir::FuncId>, f64);
    let cases: Vec<CostCase> = vec![
        ("poly_deg6", Box::new(|m| {
            let (fid, b) = new_fn(m, "poly", &[("x", Type::F64)], Type::F64);
            let mut acc = LocalId(0);
            for k in 1..=6 {
                let t = local(m, fid, &format!("t{k}"), Type::F64);
                let s = local(m, fid, &format!("s{k}"), Type::F64);
                push_assign(m, fid, b, t, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(acc), rhs: Operand::copy_local(LocalId(0)) });
                push_assign(m, fid, b, s, Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(t), rhs: Operand::Const(ConstValue::F64(k as f64)) });
                acc = s;
            }
            set_ret(m, fid, b, Operand::copy_local(acc));
            fid
        }), 1.3),
        ("projectile_50", Box::new(|m| build_projectile(m, 50)), 0.72),
        ("projectile_100", Box::new(|m| build_projectile(m, 100)), 0.72),
    ];

    for (name, builder, x) in cases {
        let mut m = Module::new(name);
        let fid = builder(&mut m);
        let fname = m.functions[fid.index()].name.clone();
        let rev = build_reverse_grad(&mut m, fid, &AutodiffOptions::default()).expect("rev");
        verify_all(&mut m).expect("verify");

        let (_, primal_steps) = run_vm(&m, &fname, vec![Value::F64(x)]);
        let (_, rev_steps) = run_vm(&m, &rev.func_name, vec![Value::F64(x)]);
        let step_ratio = rev_steps as f64 / primal_steps as f64;

        let t0 = Instant::now();
        for _ in 0..200 {
            let _ = run_vm(&m, &fname, vec![Value::F64(x)]);
        }
        let primal_ns = t0.elapsed().as_nanos() as f64;

        let t1 = Instant::now();
        for _ in 0..200 {
            let _ = run_vm(&m, &rev.func_name, vec![Value::F64(x)]);
        }
        let rev_ns = t1.elapsed().as_nanos() as f64;
        let wall_ratio = rev_ns / primal_ns.max(1.0);

        eprintln!("M02_COST {name}: primal_steps={primal_steps} rev_steps={rev_steps} step_ratio={step_ratio:.2}x wall_ratio={wall_ratio:.2}x");
        assert!(rev_steps > 0 && primal_steps > 0);
        assert!(
            step_ratio <= 3.0 + 1e-9,
            "{name}: reverse step ratio {step_ratio:.2}x exceeded 3.00x budget"
        );
    }
}

#[test]
fn r2_review_defect_regressions() {
    // 1. Same-block `y = x * x; x = asin(x)` must save pre-call `x` even via reused slot.
    verify_scalar_1d_f64(
        "r2_asin_reused_slot",
        |m| {
            let stub = add_intrinsic_stub(m, "__asin_f64", Type::F64, MirIntrinsic::FAsinF64);
            let (fid, b) = new_fn(m, "asin_ov", &[("x", Type::F64)], Type::F64);
            let y = local(m, fid, "y", Type::F64);
            let out = local(m, fid, "out", Type::F64);
            let b2 = m.functions[fid.index()].add_block();
            push_assign(m, fid, b, y, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(LocalId(0)), rhs: Operand::copy_local(LocalId(0)) });
            m.functions[fid.index()].blocks[b.index()].set_term(Terminator::Call {
                callee: Operand::FuncRef(stub),
                args: vec![Operand::copy_local(LocalId(0))],
                dst: Some(Place::local(LocalId(0))),
                next: b2,
                span: sp(),
            });
            push_assign(m, fid, b2, out, Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(y), rhs: Operand::copy_local(LocalId(0)) });
            set_ret(m, fid, b2, Operand::copy_local(out));
            fid
        },
        0.4,
        1e-9,
        1e-9,
    );

    // 2. Mutable subslice backward activity: `s = &mut arr[0..2]; s[0] = x; return arr[0]`.
    verify_scalar_1d_f64(
        "r2_subslice_back_act",
        |m| {
            let (fid, b) = new_fn(m, "sub_act", &[("x", Type::F64)], Type::F64);
            let arr = local(m, fid, "arr", Type::Array(Box::new(Type::F64), 2));
            let s = local(m, fid, "s", Type::Slice { mutable: true, elem: Box::new(Type::F64) });
            let i0 = local(m, fid, "i0", Type::U32);
            let y = local(m, fid, "y", Type::F64);
            push_assign(m, fid, b, arr, Rvalue::Aggregate { kind: AggregateKind::Array(Type::F64), operands: vec![Operand::Const(ConstValue::F64(0.0)), Operand::Const(ConstValue::F64(1.0))] });
            push_assign(m, fid, b, i0, Rvalue::Use(Operand::Const(ConstValue::U32(0))));
            push_assign(m, fid, b, s, Rvalue::Subslice { place: Place::local(arr), start: Operand::Const(ConstValue::U64(0)), end: Operand::Const(ConstValue::U64(2)), mutable: true });
            m.functions[fid.index()].blocks[b.index()].push(Statement::Assign {
                place: Place::local(s).index(i0),
                rvalue: Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(LocalId(0)), rhs: Operand::Const(ConstValue::F64(3.0)) },
                span: sp(),
            });
            push_assign(m, fid, b, y, Rvalue::Use(Operand::Copy(Place::local(arr).index(i0))));
            set_ret(m, fid, b, Operand::copy_local(y));
            fid
        },
        1.5,
        1e-9,
        1e-9,
    );

    // 3. Mixed-tuple borrow `t: (i32, f64); p = &mut t.1; *p = x * 2.0; return t.1`.
    verify_scalar_1d_f64(
        "r2_mixed_tuple_borrow",
        |m| {
            let (fid, b) = new_fn(m, "mtb", &[("x", Type::F64)], Type::F64);
            let t = local(m, fid, "t", Type::Tuple(vec![Type::I32, Type::F64]));
            let p = local(m, fid, "p", Type::Ref { mutable: true, inner: Box::new(Type::F64) });
            let out = local(m, fid, "out", Type::F64);
            push_assign(m, fid, b, t, Rvalue::Aggregate { kind: AggregateKind::Tuple, operands: vec![Operand::Const(ConstValue::I32(7)), Operand::Const(ConstValue::F64(0.0))] });
            push_assign(m, fid, b, p, Rvalue::Borrow { mutable: true, place: Place::local(t).field(1) });
            m.functions[fid.index()].blocks[b.index()].push(Statement::Assign {
                place: Place::local(p).deref(),
                rvalue: Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(LocalId(0)), rhs: Operand::Const(ConstValue::F64(2.5)) },
                span: sp(),
            });
            push_assign(m, fid, b, out, Rvalue::Use(Operand::Copy(Place::local(t).field(1))));
            set_ret(m, fid, b, Operand::copy_local(out));
            fid
        },
        1.3,
        1e-9,
        1e-9,
    );

    // 4. Bypass branch around a checkpointed loop preserves both primal return and bypass gradient.
    {
        let mut m = Module::new("r2_cp_bypass");
        let (fid, entry) = new_fn(&mut m, "bp", &[("x", Type::F64), ("run_loop", Type::Bool)], Type::F64);
        let sum = local(&mut m, fid, "sum", Type::F64);
        let i = local(&mut m, fid, "i", Type::I32);
        let c = local(&mut m, fid, "c", Type::Bool);
        let hdr = m.functions[fid.index()].add_block();
        let body = m.functions[fid.index()].add_block();
        let bypass = m.functions[fid.index()].add_block();
        let merge = m.functions[fid.index()].add_block();
        push_assign(&mut m, fid, entry, sum, Rvalue::Use(Operand::copy_local(LocalId(0))));
        push_assign(&mut m, fid, entry, i, Rvalue::Use(Operand::Const(ConstValue::I32(0))));
        m.functions[fid.index()].blocks[entry.index()].set_term(Terminator::Branch {
            cond: Operand::copy_local(LocalId(1)),
            then_block: hdr,
            else_block: bypass,
            span: sp(),
        });
        push_assign(&mut m, fid, hdr, c, Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::I32(12)) });
        m.functions[fid.index()].blocks[hdr.index()].set_term(Terminator::Branch { cond: Operand::copy_local(c), then_block: body, else_block: merge, span: sp() });
        push_assign(&mut m, fid, body, sum, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(sum), rhs: Operand::Const(ConstValue::F64(1.1)) });
        push_assign(&mut m, fid, body, i, Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::I32(1)) });
        m.functions[fid.index()].blocks[body.index()].set_term(Terminator::Goto(hdr));
        push_assign(&mut m, fid, bypass, sum, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(LocalId(0)), rhs: Operand::Const(ConstValue::F64(5.0)) });
        m.functions[fid.index()].blocks[bypass.index()].set_term(Terminator::Goto(merge));
        set_ret(&mut m, fid, merge, Operand::copy_local(sum));

        let unlim = build_reverse_grad(&mut m, fid, &AutodiffOptions { generated_name: Some("bp_unlim".into()), ..Default::default() }).expect("unlim");
        let bounded = build_reverse_grad(
            &mut m,
            fid,
            &AutodiffOptions {
                memory_budget: MemoryBudget::Bytes(512),
                generated_name: Some("bp_cp".into()),
                ..Default::default()
            },
        )
        .expect("cp");
        verify_all(&mut m).expect("verify bypass");
        assert!(bounded.stats.estimated_tape_bytes <= 512);
        for run_loop in [true, false] {
            let (uy, ud) = as_pair(run_vm(&m, &unlim.func_name, vec![Value::F64(1.2), Value::Bool(run_loop)]).0);
            let (by, bd) = as_pair(run_vm(&m, &bounded.func_name, vec![Value::F64(1.2), Value::Bool(run_loop)]).0);
            assert_eq!(as_f64(&by).to_bits(), as_f64(&uy).to_bits(), "run_loop={run_loop}");
            assert_close(&format!("bp_run_{run_loop}"), as_f64(&bd), as_f64(&ud), 1e-12, 1e-12);
        }
    }

    // 5. Inactive mutable ColumnsView param & TableGetMut rejected cleanly.
    {
        let mut m = Module::new("r2_inactive_mut_cv");
        let etid = m.add_table_type("F64Row", Type::F64);
        let cv = Type::ColumnsView { mutable: true, elem_type: etid, fields: vec![0] };
        let (fid, b) = new_fn(&mut m, "imcv", &[("x", Type::F64), ("v", cv)], Type::F64);
        set_ret(&mut m, fid, b, Operand::copy_local(LocalId(0)));
        let opts = AutodiffOptions { active_params: Some(vec![0]), ..Default::default() };
        let err = differentiate_function(&mut m, fid, &opts).expect_err("expected E_AD_ALIASED_VIEW");
        assert_eq!(err.code, "E_AD_ALIASED_VIEW");
    }
    {
        let mut m = Module::new("r2_table_get_mut");
        let etid = m.add_table_type("Row", Type::F64);
        let (fid, b) = new_fn(&mut m, "tgm", &[("t", Type::Table(etid)), ("h", Type::Handle(slime_mir::TableId(etid.0)))], Type::F64);
        let r = local(&mut m, fid, "r", Type::Ref { mutable: true, inner: Box::new(Type::F64) });
        push_assign(&mut m, fid, b, r, Rvalue::TableGetMut { table: Place::local(LocalId(0)), handle: Operand::copy_local(LocalId(1)) });
        set_ret(&mut m, fid, b, Operand::Const(ConstValue::F64(0.0)));
        let err = differentiate_function(&mut m, fid, &AutodiffOptions::default()).expect_err("expected E_AD_EFFECTFUL");
        assert_eq!(err.code, "E_AD_EFFECTFUL");
    }
    // 6. Loop-internal Subslice rejected cleanly with E_AD_ALIASED_VIEW.
    {
        let mut m = Module::new("r2_loop_subslice");
        let (fid, entry) = new_fn(&mut m, "ls", &[("x", Type::F64)], Type::F64);
        let arr = local(&mut m, fid, "arr", Type::Array(Box::new(Type::F64), 4));
        let i = local(&mut m, fid, "i", Type::U64);
        let c = local(&mut m, fid, "c", Type::Bool);
        let s = local(&mut m, fid, "s", Type::Slice { mutable: true, elem: Box::new(Type::F64) });
        let hdr = m.functions[fid.index()].add_block();
        let body = m.functions[fid.index()].add_block();
        let exit = m.functions[fid.index()].add_block();
        push_assign(&mut m, fid, entry, arr, Rvalue::Aggregate { kind: AggregateKind::Array(Type::F64), operands: vec![Operand::copy_local(LocalId(0)); 4] });
        push_assign(&mut m, fid, entry, i, Rvalue::Use(Operand::Const(ConstValue::U64(0))));
        m.functions[fid.index()].blocks[entry.index()].set_term(Terminator::Goto(hdr));
        push_assign(&mut m, fid, hdr, c, Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U64(2)) });
        m.functions[fid.index()].blocks[hdr.index()].set_term(Terminator::Branch { cond: Operand::copy_local(c), then_block: body, else_block: exit, span: sp() });
        push_assign(&mut m, fid, body, s, Rvalue::Subslice { place: Place::local(arr), start: Operand::copy_local(i), end: Operand::Const(ConstValue::U64(4)), mutable: true });
        push_assign(&mut m, fid, body, i, Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U64(1)) });
        m.functions[fid.index()].blocks[body.index()].set_term(Terminator::Goto(hdr));
        set_ret(&mut m, fid, exit, Operand::copy_local(LocalId(0)));
        let err = build_reverse_grad(&mut m, fid, &AutodiffOptions::default()).expect_err("expected E_AD_ALIASED_VIEW");
        assert_eq!(err.code, "E_AD_ALIASED_VIEW");
    }
    // 7. Multi-column immutable ColumnsView forwarded to a callee keeps exact per-column slice arity.
    {
        let mut m = Module::new("r2_fwd_multicol_cv");
        let row = m.add_struct(StructDef {
            id: StructId(0),
            name: "Pair".into(),
            fields: vec![
                FieldDef { name: "x".into(), ty: Type::F64, span: sp(), default_value: None },
                FieldDef { name: "y".into(), ty: Type::F64, span: sp(), default_value: None },
            ],
            is_copy: true,
            is_world: false,
            span: sp(),
        });
        let etid = m.add_table_type("Pair", Type::Struct(row));
        let cv_ty = Type::ColumnsView { mutable: false, elem_type: etid, fields: vec![0, 1] };
        let (callee, cb) = new_fn(&mut m, "cv_dot0", &[("v", cv_ty.clone())], Type::F64);
        let c0 = local(&mut m, callee, "c0", Type::Slice { mutable: false, elem: Box::new(Type::F64) });
        let c1 = local(&mut m, callee, "c1", Type::Slice { mutable: false, elem: Box::new(Type::F64) });
        let i0 = local(&mut m, callee, "i0", Type::U32);
        let prod = local(&mut m, callee, "prod", Type::F64);
        push_assign(&mut m, callee, cb, c0, Rvalue::ColumnsViewField { view: Place::local(LocalId(0)), field_pos: 0 });
        push_assign(&mut m, callee, cb, c1, Rvalue::ColumnsViewField { view: Place::local(LocalId(0)), field_pos: 1 });
        push_assign(&mut m, callee, cb, i0, Rvalue::Use(Operand::Const(ConstValue::U32(0))));
        push_assign(&mut m, callee, cb, prod, Rvalue::BinaryOp {
            op: BinOp::FMul,
            lhs: Operand::Copy(Place::local(c0).index(i0)),
            rhs: Operand::Copy(Place::local(c1).index(i0)),
        });
        set_ret(&mut m, callee, cb, Operand::copy_local(prod));

        let (root, rb) = new_fn(&mut m, "cv_root", &[("v", cv_ty)], Type::F64);
        let out = local(&mut m, root, "out", Type::F64);
        let rb2 = m.functions[root.index()].add_block();
        m.functions[root.index()].blocks[rb.index()].set_term(Terminator::Call {
            callee: Operand::FuncRef(callee),
            args: vec![Operand::copy_local(LocalId(0))],
            dst: Some(Place::local(out)),
            next: rb2,
            span: sp(),
        });
        set_ret(&mut m, root, rb2, Operand::copy_local(out));
        let fwd = build_forward_jvp(&mut m, root, &AutodiffOptions::default()).expect("fwd multicol cv");
        assert_eq!(m.functions[fwd.func_id.index()].param_count, 3);
        verify_all(&mut m).expect("verify multicol cv callee");
    }
}

#[test]
fn closure_regressions_terminator_shadow_and_budget_frames() {
    // 1. Live single-block borrow whose ONLY use is in `bb.terminator` (`asin(*r)`).
    verify_scalar_1d_f64(
        "term_only_borrow_shadow",
        |m| {
            let stub = add_intrinsic_stub(m, "__asin_f64", Type::F64, MirIntrinsic::FAsinF64);
            let (fid, b) = new_fn(m, "asin_ref", &[("x", Type::F64)], Type::F64);
            let r = local(m, fid, "r", Type::Ref { mutable: true, inner: Box::new(Type::F64) });
            let y = local(m, fid, "y", Type::F64);
            let b2 = m.functions[fid.index()].add_block();
            push_assign(m, fid, b, r, Rvalue::Borrow { mutable: true, place: Place::local(LocalId(0)) });
            m.functions[fid.index()].blocks[b.index()].set_term(Terminator::Call {
                callee: Operand::FuncRef(stub),
                args: vec![Operand::Copy(Place::local(r).deref())],
                dst: Some(Place::local(y)),
                next: b2,
                span: sp(),
            });
            set_ret(m, fid, b2, Operand::copy_local(y));
            fid
        },
        0.35,
        1e-9,
        1e-9,
    );

    // 2. Chained reborrow whose last use is in `bb.terminator`: `r1 = &mut x; r2 = &mut *r1; asin(*r2)`.
    verify_scalar_1d_f64(
        "term_chained_reborrow_shadow",
        |m| {
            let stub = add_intrinsic_stub(m, "__asin_f64", Type::F64, MirIntrinsic::FAsinF64);
            let (fid, b) = new_fn(m, "asin_reref", &[("x", Type::F64)], Type::F64);
            let rty = Type::Ref { mutable: true, inner: Box::new(Type::F64) };
            let r1 = local(m, fid, "r1", rty.clone());
            let r2 = local(m, fid, "r2", rty);
            let y = local(m, fid, "y", Type::F64);
            let b2 = m.functions[fid.index()].add_block();
            push_assign(m, fid, b, r1, Rvalue::Borrow { mutable: true, place: Place::local(LocalId(0)) });
            push_assign(m, fid, b, r2, Rvalue::Borrow { mutable: true, place: Place::local(r1).deref() });
            m.functions[fid.index()].blocks[b.index()].set_term(Terminator::Call {
                callee: Operand::FuncRef(stub),
                args: vec![Operand::Copy(Place::local(r2).deref())],
                dst: Some(Place::local(y)),
                next: b2,
                span: sp(),
            });
            set_ret(m, fid, b2, Operand::copy_local(y));
            fid
        },
        0.45,
        1e-9,
        1e-9,
    );

    // 3. `plan_loop_budget` reserves 2 * frame_bytes for scalar `iter_frame` + `exit_frame`.
    let err = slime_mir::autodiff::budget::plan_loop_budget(
        MemoryBudget::Bytes(10 + 16 * 3 - 1),
        16,
        10,
        true,
        "tiny",
        sp(),
    )
    .expect_err("budget must include iter_frame + exit_frame");
    assert_eq!(err.code, "E_AD_BUDGET_EXCEEDED");
    let ok = slime_mir::autodiff::budget::plan_loop_budget(
        MemoryBudget::Bytes(10 + 16 * 3),
        16,
        10,
        true,
        "exact_min",
        sp(),
    )
    .expect("exact minimum budget fits");
    assert_eq!(ok.checkpoint_slots, 1);
    assert_eq!(ok.window_iters, 1);
    assert_eq!(ok.peak_bytes, 10 + 16 * 3);

    // 4. Multi-loop CFG under `MemoryBudget::Bytes` succeeds when feasible and fails honestly when tiny.
    {
        let mut m = Module::new("multi_loop_budget");
        let (fid, entry) = new_fn(&mut m, "two_loops", &[("x", Type::F64)], Type::F64);
        let acc = local(&mut m, fid, "acc", Type::F64);
        let i = local(&mut m, fid, "i", Type::I32);
        let c = local(&mut m, fid, "c", Type::Bool);
        let h1 = m.functions[fid.index()].add_block();
        let b1 = m.functions[fid.index()].add_block();
        let h2 = m.functions[fid.index()].add_block();
        let b2 = m.functions[fid.index()].add_block();
        let exit = m.functions[fid.index()].add_block();
        push_assign(&mut m, fid, entry, acc, Rvalue::Use(Operand::copy_local(LocalId(0))));
        push_assign(&mut m, fid, entry, i, Rvalue::Use(Operand::Const(ConstValue::I32(0))));
        m.functions[fid.index()].blocks[entry.index()].set_term(Terminator::Goto(h1));
        push_assign(&mut m, fid, h1, c, Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::I32(4)) });
        m.functions[fid.index()].blocks[h1.index()].set_term(Terminator::Branch { cond: Operand::copy_local(c), then_block: b1, else_block: h2, span: sp() });
        push_assign(&mut m, fid, b1, acc, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(acc), rhs: Operand::copy_local(LocalId(0)) });
        push_assign(&mut m, fid, b1, i, Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::I32(1)) });
        m.functions[fid.index()].blocks[b1.index()].set_term(Terminator::Goto(h1));
        push_assign(&mut m, fid, h2, c, Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::I32(8)) });
        m.functions[fid.index()].blocks[h2.index()].set_term(Terminator::Branch { cond: Operand::copy_local(c), then_block: b2, else_block: exit, span: sp() });
        push_assign(&mut m, fid, b2, acc, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(acc), rhs: Operand::copy_local(LocalId(0)) });
        push_assign(&mut m, fid, b2, i, Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::I32(1)) });
        m.functions[fid.index()].blocks[b2.index()].set_term(Terminator::Goto(h2));
        set_ret(&mut m, fid, exit, Operand::copy_local(acc));

        let unlim = build_reverse_grad(&mut m, fid, &AutodiffOptions { generated_name: Some("tl_unlim".into()), ..Default::default() }).expect("unlim");
        let bounded = build_reverse_grad(
            &mut m,
            fid,
            &AutodiffOptions {
                memory_budget: MemoryBudget::Bytes(1024),
                generated_name: Some("tl_bounded".into()),
                ..Default::default()
            },
        )
        .expect("multi-loop checkpointed");
        verify_all(&mut m).expect("verify multi-loop");
        assert_eq!(bounded.stats.checkpointed_loops, 2);
        assert!(bounded.stats.tape_is_stack_only);
        assert!(bounded.stats.estimated_tape_bytes <= 1024);
        let (uy, ud) = as_pair(run_vm(&m, &unlim.func_name, vec![Value::F64(1.15)]).0);
        let (by, bd) = as_pair(run_vm(&m, &bounded.func_name, vec![Value::F64(1.15)]).0);
        assert_eq!(as_f64(&by).to_bits(), as_f64(&uy).to_bits());
        assert_close("two_loops_bounded", as_f64(&bd), as_f64(&ud), 1e-12, 1e-12);

        let err = build_reverse_grad(
            &mut m,
            fid,
            &AutodiffOptions { memory_budget: MemoryBudget::Bytes(64), ..Default::default() },
        )
        .expect_err("tiny multi-loop budget exceeded");
        assert_eq!(err.code, "E_AD_BUDGET_EXCEEDED");
        assert!(err.message.contains("2 loops"), "unexpected message: {}", err.message);
        assert!(err.message.contains("iter_frame/exit_frame"), "unexpected message: {}", err.message);
        assert!(!err.message.contains("state=0 B"), "state bytes must be nonzero: {}", err.message);
    }

    // 4b. Nested 2-loop, branched loop, immutable ColumnsView loop, and block-local borrow loop
    //     all succeed strictly within `MemoryBudget::Bytes` and match `Unlimited`.
    {
        // Nested 2-loop: `acc = x; for i in 0..4 { for j in 0..3 { acc = acc * x + 0.1 * (i+1); } }`
        let mut m = Module::new("nested_loop_budget");
        let (fid, entry) = new_fn(&mut m, "nested", &[("x", Type::F64)], Type::F64);
        let acc = local(&mut m, fid, "acc", Type::F64);
        let i = local(&mut m, fid, "i", Type::I32);
        let j = local(&mut m, fid, "j", Type::I32);
        let ci = local(&mut m, fid, "ci", Type::Bool);
        let cj = local(&mut m, fid, "cj", Type::Bool);
        let p = local(&mut m, fid, "p", Type::F64);
        let oh = m.functions[fid.index()].add_block();
        let ob = m.functions[fid.index()].add_block();
        let ih = m.functions[fid.index()].add_block();
        let ib = m.functions[fid.index()].add_block();
        let ol = m.functions[fid.index()].add_block();
        let exit = m.functions[fid.index()].add_block();
        push_assign(&mut m, fid, entry, acc, Rvalue::Use(Operand::copy_local(LocalId(0))));
        push_assign(&mut m, fid, entry, i, Rvalue::Use(Operand::Const(ConstValue::I32(0))));
        m.functions[fid.index()].blocks[entry.index()].set_term(Terminator::Goto(oh));
        push_assign(&mut m, fid, oh, ci, Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::I32(4)) });
        m.functions[fid.index()].blocks[oh.index()].set_term(Terminator::Branch { cond: Operand::copy_local(ci), then_block: ob, else_block: exit, span: sp() });
        push_assign(&mut m, fid, ob, j, Rvalue::Use(Operand::Const(ConstValue::I32(0))));
        m.functions[fid.index()].blocks[ob.index()].set_term(Terminator::Goto(ih));
        push_assign(&mut m, fid, ih, cj, Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(j), rhs: Operand::Const(ConstValue::I32(3)) });
        m.functions[fid.index()].blocks[ih.index()].set_term(Terminator::Branch { cond: Operand::copy_local(cj), then_block: ib, else_block: ol, span: sp() });
        push_assign(&mut m, fid, ib, p, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(acc), rhs: Operand::copy_local(LocalId(0)) });
        push_assign(&mut m, fid, ib, acc, Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(p), rhs: Operand::Const(ConstValue::F64(0.25)) });
        push_assign(&mut m, fid, ib, j, Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(j), rhs: Operand::Const(ConstValue::I32(1)) });
        m.functions[fid.index()].blocks[ib.index()].set_term(Terminator::Goto(ih));
        push_assign(&mut m, fid, ol, i, Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::I32(1)) });
        m.functions[fid.index()].blocks[ol.index()].set_term(Terminator::Goto(oh));
        set_ret(&mut m, fid, exit, Operand::copy_local(acc));

        let unlim = build_reverse_grad(&mut m, fid, &AutodiffOptions { generated_name: Some("nest_u".into()), ..Default::default() }).expect("unlim nested");
        let bounded = build_reverse_grad(&mut m, fid, &AutodiffOptions { memory_budget: MemoryBudget::Bytes(1536), generated_name: Some("nest_b".into()), ..Default::default() }).expect("bounded nested");
        verify_all(&mut m).expect("verify nested");
        assert_eq!(bounded.stats.checkpointed_loops, 2);
        assert!(bounded.stats.tape_is_stack_only);
        assert!(bounded.stats.estimated_tape_bytes <= 1536);
        let (uy, ud) = as_pair(run_vm(&m, &unlim.func_name, vec![Value::F64(1.08)]).0);
        let (by, bd) = as_pair(run_vm(&m, &bounded.func_name, vec![Value::F64(1.08)]).0);
        assert_eq!(as_f64(&by).to_bits(), as_f64(&uy).to_bits());
        assert_close("nested_bounded", as_f64(&bd), as_f64(&ud), 1e-12, 1e-12);
    }
    {
        // Loop with non-escaping block-local `&mut` + `&` borrows under `MemoryBudget::Bytes`.
        let mut m = Module::new("borrow_loop_budget");
        let (fid, entry) = new_fn(&mut m, "bloop", &[("x", Type::F64)], Type::F64);
        let acc = local(&mut m, fid, "acc", Type::F64);
        let i = local(&mut m, fid, "i", Type::I32);
        let c = local(&mut m, fid, "c", Type::Bool);
        let rm = local(&mut m, fid, "rm", Type::Ref { mutable: true, inner: Box::new(Type::F64) });
        let ri = local(&mut m, fid, "ri", Type::Ref { mutable: false, inner: Box::new(Type::F64) });
        let t = local(&mut m, fid, "t", Type::F64);
        let hdr = m.functions[fid.index()].add_block();
        let body = m.functions[fid.index()].add_block();
        let exit = m.functions[fid.index()].add_block();
        push_assign(&mut m, fid, entry, acc, Rvalue::Use(Operand::copy_local(LocalId(0))));
        push_assign(&mut m, fid, entry, i, Rvalue::Use(Operand::Const(ConstValue::I32(0))));
        m.functions[fid.index()].blocks[entry.index()].set_term(Terminator::Goto(hdr));
        push_assign(&mut m, fid, hdr, c, Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::I32(5)) });
        m.functions[fid.index()].blocks[hdr.index()].set_term(Terminator::Branch { cond: Operand::copy_local(c), then_block: body, else_block: exit, span: sp() });
        push_assign(&mut m, fid, body, rm, Rvalue::Borrow { mutable: true, place: Place::local(acc) });
        push_assign(&mut m, fid, body, ri, Rvalue::Borrow { mutable: false, place: Place::local(LocalId(0)) });
        push_assign(&mut m, fid, body, t, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::Copy(Place::local(rm).deref()), rhs: Operand::Copy(Place::local(ri).deref()) });
        m.functions[fid.index()].blocks[body.index()].push(Statement::Assign { place: Place::local(rm).deref(), rvalue: Rvalue::Use(Operand::copy_local(t)), span: sp() });
        push_assign(&mut m, fid, body, i, Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::I32(1)) });
        m.functions[fid.index()].blocks[body.index()].set_term(Terminator::Goto(hdr));
        set_ret(&mut m, fid, exit, Operand::copy_local(acc));

        let unlim = build_reverse_grad(&mut m, fid, &AutodiffOptions { generated_name: Some("bl_u".into()), ..Default::default() }).expect("unlim bloop");
        let bounded = build_reverse_grad(&mut m, fid, &AutodiffOptions { memory_budget: MemoryBudget::Bytes(1024), generated_name: Some("bl_b".into()), ..Default::default() }).expect("bounded bloop");
        verify_all(&mut m).expect("verify bloop");
        assert_eq!(bounded.stats.checkpointed_loops, 1);
        assert!(bounded.stats.estimated_tape_bytes <= 1024);
        let (uy, ud) = as_pair(run_vm(&m, &unlim.func_name, vec![Value::F64(1.2)]).0);
        let (by, bd) = as_pair(run_vm(&m, &bounded.func_name, vec![Value::F64(1.2)]).0);
        assert_eq!(as_f64(&by).to_bits(), as_f64(&uy).to_bits());
        assert_close("borrow_loop_bounded", as_f64(&bd), as_f64(&ud), 1e-12, 1e-12);
    }
    // 4c. Pre-loop cross-block `&mut` borrows fail closed cleanly with `E_AD_BUDGET_EXCEEDED`
    //     (zero `E_USE_UNINIT`), and straight-line chained `&mut` reborrows verify & match `Unlimited`.
    for (name, use_in_b0) in [("preloop_xblk_mut", false), ("preloop_xblk_both", true)] {
        let mut m = Module::new(name);
        let (fid, b0) = new_fn(&mut m, name, &[("x", Type::F64)], Type::F64);
        let a = local(&mut m, fid, "a", Type::F64);
        let rm = local(&mut m, fid, "rm", Type::Ref { mutable: true, inner: Box::new(Type::F64) });
        let t = local(&mut m, fid, "t", Type::F64);
        let i = local(&mut m, fid, "i", Type::I32);
        let c = local(&mut m, fid, "c", Type::Bool);
        let b1 = m.functions[fid.index()].add_block();
        let hdr = m.functions[fid.index()].add_block();
        let body = m.functions[fid.index()].add_block();
        let exit = m.functions[fid.index()].add_block();
        push_assign(&mut m, fid, b0, a, Rvalue::Use(Operand::copy_local(LocalId(0))));
        push_assign(&mut m, fid, b0, rm, Rvalue::Borrow { mutable: true, place: Place::local(a) });
        if use_in_b0 {
            push_assign(&mut m, fid, b0, t, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::Copy(Place::local(rm).deref()), rhs: Operand::Const(ConstValue::F64(2.0)) });
            m.functions[fid.index()].blocks[b0.index()].push(Statement::Assign { place: Place::local(rm).deref(), rvalue: Rvalue::Use(Operand::copy_local(t)), span: sp() });
        }
        m.functions[fid.index()].blocks[b0.index()].set_term(Terminator::Goto(b1));
        push_assign(&mut m, fid, b1, t, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::Copy(Place::local(rm).deref()), rhs: Operand::Const(ConstValue::F64(3.0)) });
        m.functions[fid.index()].blocks[b1.index()].push(Statement::Assign { place: Place::local(rm).deref(), rvalue: Rvalue::Use(Operand::copy_local(t)), span: sp() });
        push_assign(&mut m, fid, b1, i, Rvalue::Use(Operand::Const(ConstValue::I32(0))));
        m.functions[fid.index()].blocks[b1.index()].set_term(Terminator::Goto(hdr));
        push_assign(&mut m, fid, hdr, c, Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::I32(3)) });
        m.functions[fid.index()].blocks[hdr.index()].set_term(Terminator::Branch { cond: Operand::copy_local(c), then_block: body, else_block: exit, span: sp() });
        push_assign(&mut m, fid, body, a, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(a), rhs: Operand::copy_local(LocalId(0)) });
        push_assign(&mut m, fid, body, i, Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::I32(1)) });
        m.functions[fid.index()].blocks[body.index()].set_term(Terminator::Goto(hdr));
        set_ret(&mut m, fid, exit, Operand::copy_local(a));

        let err = build_reverse_grad(&mut m, fid, &AutodiffOptions { memory_budget: MemoryBudget::Bytes(1024), ..Default::default() })
            .expect_err("cross-block pre-loop borrow must fail closed");
        assert_eq!(err.code, "E_AD_BUDGET_EXCEEDED", "{name}");
    }
    {
        let mut m = Module::new("preloop_chained_mut_borrow");
        let (fid, b0) = new_fn(&mut m, "chloop", &[("x", Type::F64)], Type::F64);
        let a = local(&mut m, fid, "a", Type::F64);
        let rty = Type::Ref { mutable: true, inner: Box::new(Type::F64) };
        let rm1 = local(&mut m, fid, "rm1", rty.clone());
        let rm2 = local(&mut m, fid, "rm2", rty);
        let t = local(&mut m, fid, "t", Type::F64);
        let i = local(&mut m, fid, "i", Type::I32);
        let c = local(&mut m, fid, "c", Type::Bool);
        let hdr = m.functions[fid.index()].add_block();
        let body = m.functions[fid.index()].add_block();
        let exit = m.functions[fid.index()].add_block();
        push_assign(&mut m, fid, b0, a, Rvalue::Use(Operand::copy_local(LocalId(0))));
        push_assign(&mut m, fid, b0, rm1, Rvalue::Borrow { mutable: true, place: Place::local(a) });
        push_assign(&mut m, fid, b0, rm2, Rvalue::Borrow { mutable: true, place: Place::local(rm1).deref() });
        push_assign(&mut m, fid, b0, t, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::Copy(Place::local(rm2).deref()), rhs: Operand::Const(ConstValue::F64(3.0)) });
        m.functions[fid.index()].blocks[b0.index()].push(Statement::Assign { place: Place::local(rm2).deref(), rvalue: Rvalue::Use(Operand::copy_local(t)), span: sp() });
        push_assign(&mut m, fid, b0, i, Rvalue::Use(Operand::Const(ConstValue::I32(0))));
        m.functions[fid.index()].blocks[b0.index()].set_term(Terminator::Goto(hdr));
        push_assign(&mut m, fid, hdr, c, Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::I32(4)) });
        m.functions[fid.index()].blocks[hdr.index()].set_term(Terminator::Branch { cond: Operand::copy_local(c), then_block: body, else_block: exit, span: sp() });
        push_assign(&mut m, fid, body, a, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(a), rhs: Operand::copy_local(LocalId(0)) });
        push_assign(&mut m, fid, body, i, Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::I32(1)) });
        m.functions[fid.index()].blocks[body.index()].set_term(Terminator::Goto(hdr));
        set_ret(&mut m, fid, exit, Operand::copy_local(a));

        let unlim = build_reverse_grad(&mut m, fid, &AutodiffOptions { generated_name: Some("ch_u".into()), ..Default::default() }).expect("unlim chloop");
        let bounded = build_reverse_grad(&mut m, fid, &AutodiffOptions { memory_budget: MemoryBudget::Bytes(1024), generated_name: Some("ch_b".into()), ..Default::default() }).expect("bounded chloop");
        verify_all(&mut m).expect("verify chloop");
        assert_eq!(bounded.stats.checkpointed_loops, 1);
        assert!(bounded.stats.estimated_tape_bytes <= 1024);
        let (uy, ud) = as_pair(run_vm(&m, &unlim.func_name, vec![Value::F64(1.15)]).0);
        let (by, bd) = as_pair(run_vm(&m, &bounded.func_name, vec![Value::F64(1.15)]).0);
        assert_eq!(as_f64(&by).to_bits(), as_f64(&uy).to_bits());
        assert_close("preloop_chained_mut_borrow", as_f64(&bd), as_f64(&ud), 1e-12, 1e-12);
    }
    // 4d. Move/copy aliases escaping their defining block must also fail closed with `E_AD_BUDGET_EXCEEDED`.
    for (name, is_mut) in [("move_alias_escape_mut", true), ("move_alias_escape_imm", false)] {
        let mut m = Module::new(name);
        let (fid, b0) = new_fn(&mut m, name, &[("x", Type::F64)], Type::F64);
        let a = local(&mut m, fid, "a", Type::F64);
        let rty = Type::Ref { mutable: is_mut, inner: Box::new(Type::F64) };
        let r1 = local(&mut m, fid, "r1", rty.clone());
        let r2 = local(&mut m, fid, "r2", rty);
        let t = local(&mut m, fid, "t", Type::F64);
        let i = local(&mut m, fid, "i", Type::I32);
        let c = local(&mut m, fid, "c", Type::Bool);
        let b1 = m.functions[fid.index()].add_block();
        let hdr = m.functions[fid.index()].add_block();
        let body = m.functions[fid.index()].add_block();
        let exit = m.functions[fid.index()].add_block();
        push_assign(&mut m, fid, b0, a, Rvalue::Use(Operand::copy_local(LocalId(0))));
        push_assign(&mut m, fid, b0, r1, Rvalue::Borrow { mutable: is_mut, place: Place::local(a) });
        push_assign(&mut m, fid, b0, r2, Rvalue::Use(Operand::Move(Place::local(r1))));
        m.functions[fid.index()].blocks[b0.index()].set_term(Terminator::Goto(b1));
        push_assign(&mut m, fid, b1, t, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::Copy(Place::local(r2).deref()), rhs: Operand::Const(ConstValue::F64(3.0)) });
        if is_mut {
            m.functions[fid.index()].blocks[b1.index()].push(Statement::Assign { place: Place::local(r2).deref(), rvalue: Rvalue::Use(Operand::copy_local(t)), span: sp() });
        } else {
            push_assign(&mut m, fid, b1, a, Rvalue::Use(Operand::copy_local(t)));
        }
        push_assign(&mut m, fid, b1, i, Rvalue::Use(Operand::Const(ConstValue::I32(0))));
        m.functions[fid.index()].blocks[b1.index()].set_term(Terminator::Goto(hdr));
        push_assign(&mut m, fid, hdr, c, Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::I32(3)) });
        m.functions[fid.index()].blocks[hdr.index()].set_term(Terminator::Branch { cond: Operand::copy_local(c), then_block: body, else_block: exit, span: sp() });
        push_assign(&mut m, fid, body, a, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(a), rhs: Operand::copy_local(LocalId(0)) });
        push_assign(&mut m, fid, body, i, Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::I32(1)) });
        m.functions[fid.index()].blocks[body.index()].set_term(Terminator::Goto(hdr));
        set_ret(&mut m, fid, exit, Operand::copy_local(a));

        let err = build_reverse_grad(&mut m, fid, &AutodiffOptions { memory_budget: MemoryBudget::Bytes(1024), ..Default::default() })
            .expect_err("move-alias cross-block escape must fail closed");
        assert_eq!(err.code, "E_AD_BUDGET_EXCEEDED", "{name}");
    }
    {
        // In-loop move-alias escaping across loop exit: `hdr -> body(r1=&mut a; r2=move r1; exit) -> exit(*r2)`.
        let mut m = Module::new("move_alias_escape_in_loop");
        let (fid, entry) = new_fn(&mut m, "loop_esc", &[("x", Type::F64)], Type::F64);
        let a = local(&mut m, fid, "a", Type::F64);
        let rty = Type::Ref { mutable: true, inner: Box::new(Type::F64) };
        let r1 = local(&mut m, fid, "r1", rty.clone());
        let r2 = local(&mut m, fid, "r2", rty);
        let t = local(&mut m, fid, "t", Type::F64);
        let i = local(&mut m, fid, "i", Type::I32);
        let c = local(&mut m, fid, "c", Type::Bool);
        let hdr = m.functions[fid.index()].add_block();
        let body = m.functions[fid.index()].add_block();
        let exit = m.functions[fid.index()].add_block();
        push_assign(&mut m, fid, entry, a, Rvalue::Use(Operand::copy_local(LocalId(0))));
        push_assign(&mut m, fid, entry, i, Rvalue::Use(Operand::Const(ConstValue::I32(0))));
        m.functions[fid.index()].blocks[entry.index()].set_term(Terminator::Goto(hdr));
        push_assign(&mut m, fid, hdr, c, Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::I32(1)) });
        m.functions[fid.index()].blocks[hdr.index()].set_term(Terminator::Branch { cond: Operand::copy_local(c), then_block: body, else_block: exit, span: sp() });
        push_assign(&mut m, fid, body, r1, Rvalue::Borrow { mutable: true, place: Place::local(a) });
        push_assign(&mut m, fid, body, r2, Rvalue::Use(Operand::Move(Place::local(r1))));
        push_assign(&mut m, fid, body, i, Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::I32(1)) });
        m.functions[fid.index()].blocks[body.index()].set_term(Terminator::Branch { cond: Operand::copy_local(c), then_block: exit, else_block: hdr, span: sp() });
        push_assign(&mut m, fid, exit, t, Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::Copy(Place::local(r2).deref()), rhs: Operand::Const(ConstValue::F64(3.0)) });
        set_ret(&mut m, fid, exit, Operand::copy_local(t));
        let err = build_reverse_grad(&mut m, fid, &AutodiffOptions { memory_budget: MemoryBudget::Bytes(1024), ..Default::default() })
            .expect_err("in-loop move-alias escape must fail closed");
        assert_eq!(err.code, "E_AD_BUDGET_EXCEEDED", "move_alias_escape_in_loop");
    }

    // 5. Overwritten borrow index before terminator use: `arr=[x,0.2]; i=0; r=&mut arr[i]; i=1; y=asin(*r)`.
    verify_scalar_1d_f64(
        "term_borrow_index_overwritten",
        |m| {
            let stub = add_intrinsic_stub(m, "__asin_f64", Type::F64, MirIntrinsic::FAsinF64);
            let (fid, b) = new_fn(m, "idx_ov", &[("x", Type::F64)], Type::F64);
            let arr = local(m, fid, "arr", Type::Array(Box::new(Type::F64), 2));
            let i = local(m, fid, "i", Type::U64);
            let r = local(m, fid, "r", Type::Ref { mutable: true, inner: Box::new(Type::F64) });
            let y = local(m, fid, "y", Type::F64);
            let b2 = m.functions[fid.index()].add_block();
            push_assign(m, fid, b, arr, Rvalue::Aggregate { kind: AggregateKind::Array(Type::F64), operands: vec![Operand::copy_local(LocalId(0)), Operand::Const(ConstValue::F64(0.2))] });
            push_assign(m, fid, b, i, Rvalue::Use(Operand::Const(ConstValue::U64(0))));
            push_assign(m, fid, b, r, Rvalue::Borrow { mutable: true, place: Place::local(arr).index(i) });
            push_assign(m, fid, b, i, Rvalue::Use(Operand::Const(ConstValue::U64(1))));
            m.functions[fid.index()].blocks[b.index()].set_term(Terminator::Call {
                callee: Operand::FuncRef(stub),
                args: vec![Operand::Copy(Place::local(r).deref())],
                dst: Some(Place::local(y)),
                next: b2,
                span: sp(),
            });
            set_ret(m, fid, b2, Operand::copy_local(y));
            fid
        },
        0.4,
        1e-9,
        1e-9,
    );

    // 6. Overwritten subslice start before terminator use: `arr=[x,0.2,0.3]; s0=0; s=arr[s0..3]; s0=1; y=asin(s[0])`.
    verify_scalar_1d_f64(
        "term_subslice_start_overwritten",
        |m| {
            let stub = add_intrinsic_stub(m, "__asin_f64", Type::F64, MirIntrinsic::FAsinF64);
            let (fid, b) = new_fn(m, "sub_ov", &[("x", Type::F64)], Type::F64);
            let arr = local(m, fid, "arr", Type::Array(Box::new(Type::F64), 3));
            let s0 = local(m, fid, "s0", Type::U64);
            let i0 = local(m, fid, "i0", Type::U64);
            let s = local(m, fid, "s", Type::Slice { mutable: true, elem: Box::new(Type::F64) });
            let y = local(m, fid, "y", Type::F64);
            let b2 = m.functions[fid.index()].add_block();
            push_assign(m, fid, b, arr, Rvalue::Aggregate { kind: AggregateKind::Array(Type::F64), operands: vec![Operand::copy_local(LocalId(0)), Operand::Const(ConstValue::F64(0.2)), Operand::Const(ConstValue::F64(0.3))] });
            push_assign(m, fid, b, s0, Rvalue::Use(Operand::Const(ConstValue::U64(0))));
            push_assign(m, fid, b, i0, Rvalue::Use(Operand::Const(ConstValue::U64(0))));
            push_assign(m, fid, b, s, Rvalue::Subslice { place: Place::local(arr), start: Operand::copy_local(s0), end: Operand::Const(ConstValue::U64(3)), mutable: true });
            push_assign(m, fid, b, s0, Rvalue::Use(Operand::Const(ConstValue::U64(1))));
            m.functions[fid.index()].blocks[b.index()].set_term(Terminator::Call {
                callee: Operand::FuncRef(stub),
                args: vec![Operand::Copy(Place::local(s).index(i0))],
                dst: Some(Place::local(y)),
                next: b2,
                span: sp(),
            });
            set_ret(m, fid, b2, Operand::copy_local(y));
            fid
        },
        0.35,
        1e-9,
        1e-9,
    );

    // 7. Local immutable `&T` borrows must upgrade their reverse shadow adjoint ref to `mutable: true`.
    verify_scalar_1d_f64(
        "term_two_imm_aliases",
        |m| {
            let stub = add_intrinsic_stub(m, "__asin_f64", Type::F64, MirIntrinsic::FAsinF64);
            let (fid, b) = new_fn(m, "imm_refs", &[("x", Type::F64)], Type::F64);
            let rty = Type::Ref { mutable: false, inner: Box::new(Type::F64) };
            let r1 = local(m, fid, "r1", rty.clone());
            let r2 = local(m, fid, "r2", rty);
            let y = local(m, fid, "y", Type::F64);
            let z = local(m, fid, "z", Type::F64);
            let b2 = m.functions[fid.index()].add_block();
            push_assign(m, fid, b, r1, Rvalue::Borrow { mutable: false, place: Place::local(LocalId(0)) });
            push_assign(m, fid, b, r2, Rvalue::Borrow { mutable: false, place: Place::local(LocalId(0)) });
            m.functions[fid.index()].blocks[b.index()].set_term(Terminator::Call {
                callee: Operand::FuncRef(stub),
                args: vec![Operand::Copy(Place::local(r1).deref())],
                dst: Some(Place::local(y)),
                next: b2,
                span: sp(),
            });
            push_assign(m, fid, b2, z, Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(y), rhs: Operand::Copy(Place::local(r2).deref()) });
            set_ret(m, fid, b2, Operand::copy_local(z));
            fid
        },
        0.3,
        1e-9,
        1e-9,
    );

    // 8. `plan_loop_budget` handles `usize::MAX` without overflow or underflow.
    let huge = slime_mir::autodiff::budget::plan_loop_budget(
        MemoryBudget::Bytes(usize::MAX),
        16,
        16,
        true,
        "huge_limit",
        sp(),
    )
    .expect("usize::MAX budget with small frames succeeds without overflow");
    assert_eq!(huge.checkpoint_slots, 16);
    assert_eq!(huge.window_iters, 256);
    assert_eq!(huge.peak_bytes, 16 * 16 + 256 * 16 + 32);

    for (label, frame, state) in [
        ("huge_frame_half", usize::MAX / 2, 16usize),
        ("huge_state_max", 16usize, usize::MAX),
        ("huge_frame_max", usize::MAX, 16usize),
    ] {
        let e = slime_mir::autodiff::budget::plan_loop_budget(
            MemoryBudget::Bytes(usize::MAX),
            frame,
            state,
            true,
            label,
            sp(),
        )
        .expect_err("overflowing min_required must fail with E_AD_BUDGET_EXCEEDED");
        assert_eq!(e.code, "E_AD_BUDGET_EXCEEDED", "{label}");
    }
}

#[test]
fn immutable_overlapping_aliases_and_reassigned_borrow_adjoints() {
    // 1. Simultaneously live immutable aliases of the same local (`#1951` item 1):
    //    `r1 = &x; r2 = &x; t = *r1 + *r2; y = asin(*r1); ret t + y`
    verify_scalar_1d_f64(
        "imm_two_overlapping_aliases_same_block",
        |m| {
            let stub = add_intrinsic_stub(m, "__asin_f64", Type::F64, MirIntrinsic::FAsinF64);
            let (fid, b) = new_fn(m, "imm_ov", &[("x", Type::F64)], Type::F64);
            let rty = Type::Ref { mutable: false, inner: Box::new(Type::F64) };
            let r1 = local(m, fid, "r1", rty.clone());
            let r2 = local(m, fid, "r2", rty);
            let t = local(m, fid, "t", Type::F64);
            let y = local(m, fid, "y", Type::F64);
            let out = local(m, fid, "out", Type::F64);
            let b2 = m.functions[fid.index()].add_block();
            push_assign(m, fid, b, r1, Rvalue::Borrow { mutable: false, place: Place::local(LocalId(0)) });
            push_assign(m, fid, b, r2, Rvalue::Borrow { mutable: false, place: Place::local(LocalId(0)) });
            push_assign(m, fid, b, t, Rvalue::BinaryOp {
                op: BinOp::FAdd,
                lhs: Operand::Copy(Place::local(r1).deref()),
                rhs: Operand::Copy(Place::local(r2).deref()),
            });
            m.functions[fid.index()].blocks[b.index()].set_term(Terminator::Call {
                callee: Operand::FuncRef(stub),
                args: vec![Operand::Copy(Place::local(r1).deref())],
                dst: Some(Place::local(y)),
                next: b2,
                span: sp(),
            });
            push_assign(m, fid, b2, out, Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(t), rhs: Operand::copy_local(y) });
            set_ret(m, fid, b2, Operand::copy_local(out));
            fid
        },
        0.35,
        1e-9,
        1e-9,
    );

    // 2. Reassigned mutable borrow local (`#1951` item 2):
    //    `r = &mut x; t = *r * 3.0; r = &mut w; y = asin(*r); ret t + y`
    verify_scalar_2d_f64(
        "reassigned_mut_borrow_distinct_targets",
        |m| {
            let stub = add_intrinsic_stub(m, "__asin_f64", Type::F64, MirIntrinsic::FAsinF64);
            let (fid, b) = new_fn(m, "rb", &[("x", Type::F64), ("w", Type::F64)], Type::F64);
            let r = local(m, fid, "r", Type::Ref { mutable: true, inner: Box::new(Type::F64) });
            let t = local(m, fid, "t", Type::F64);
            let y = local(m, fid, "y", Type::F64);
            let out = local(m, fid, "out", Type::F64);
            let b2 = m.functions[fid.index()].add_block();
            push_assign(m, fid, b, r, Rvalue::Borrow { mutable: true, place: Place::local(LocalId(0)) });
            push_assign(m, fid, b, t, Rvalue::BinaryOp {
                op: BinOp::FMul,
                lhs: Operand::Copy(Place::local(r).deref()),
                rhs: Operand::Const(ConstValue::F64(3.0)),
            });
            push_assign(m, fid, b, r, Rvalue::Borrow { mutable: true, place: Place::local(LocalId(1)) });
            m.functions[fid.index()].blocks[b.index()].set_term(Terminator::Call {
                callee: Operand::FuncRef(stub),
                args: vec![Operand::Copy(Place::local(r).deref())],
                dst: Some(Place::local(y)),
                next: b2,
                span: sp(),
            });
            push_assign(m, fid, b2, out, Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(t), rhs: Operand::copy_local(y) });
            set_ret(m, fid, b2, Operand::copy_local(out));
            fid
        },
        0.7,
        0.4,
        1e-9,
        1e-9,
    );

    // 3. Reassigned mutable borrow back to the same target `x`.
    verify_scalar_1d_f64(
        "reassigned_mut_borrow_same_target",
        |m| {
            let stub = add_intrinsic_stub(m, "__asin_f64", Type::F64, MirIntrinsic::FAsinF64);
            let (fid, b) = new_fn(m, "rbs", &[("x", Type::F64)], Type::F64);
            let r = local(m, fid, "r", Type::Ref { mutable: true, inner: Box::new(Type::F64) });
            let t = local(m, fid, "t", Type::F64);
            let y = local(m, fid, "y", Type::F64);
            let out = local(m, fid, "out", Type::F64);
            let b2 = m.functions[fid.index()].add_block();
            push_assign(m, fid, b, r, Rvalue::Borrow { mutable: true, place: Place::local(LocalId(0)) });
            push_assign(m, fid, b, t, Rvalue::BinaryOp {
                op: BinOp::FMul,
                lhs: Operand::Copy(Place::local(r).deref()),
                rhs: Operand::Const(ConstValue::F64(3.0)),
            });
            push_assign(m, fid, b, r, Rvalue::Borrow { mutable: true, place: Place::local(LocalId(0)) });
            m.functions[fid.index()].blocks[b.index()].set_term(Terminator::Call {
                callee: Operand::FuncRef(stub),
                args: vec![Operand::Copy(Place::local(r).deref())],
                dst: Some(Place::local(y)),
                next: b2,
                span: sp(),
            });
            push_assign(m, fid, b2, out, Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(t), rhs: Operand::copy_local(y) });
            set_ret(m, fid, b2, Operand::copy_local(out));
            fid
        },
        0.4,
        1e-9,
        1e-9,
    );

    // 4. Copy before reassign: `r = &mut x; r2 = r; r = &mut w; t = *r2 * 3.0; y = asin(*r)`.
    verify_scalar_2d_f64(
        "copy_before_reassign_mut_borrow",
        |m| {
            let stub = add_intrinsic_stub(m, "__asin_f64", Type::F64, MirIntrinsic::FAsinF64);
            let (fid, b) = new_fn(m, "cbr", &[("x", Type::F64), ("w", Type::F64)], Type::F64);
            let rty = Type::Ref { mutable: true, inner: Box::new(Type::F64) };
            let r = local(m, fid, "r", rty.clone());
            let r2 = local(m, fid, "r2", rty);
            let t = local(m, fid, "t", Type::F64);
            let y = local(m, fid, "y", Type::F64);
            let out = local(m, fid, "out", Type::F64);
            let b2 = m.functions[fid.index()].add_block();
            push_assign(m, fid, b, r, Rvalue::Borrow { mutable: true, place: Place::local(LocalId(0)) });
            push_assign(m, fid, b, r2, Rvalue::Use(Operand::Move(Place::local(r))));
            push_assign(m, fid, b, r, Rvalue::Borrow { mutable: true, place: Place::local(LocalId(1)) });
            push_assign(m, fid, b, t, Rvalue::BinaryOp {
                op: BinOp::FMul,
                lhs: Operand::Copy(Place::local(r2).deref()),
                rhs: Operand::Const(ConstValue::F64(3.0)),
            });
            m.functions[fid.index()].blocks[b.index()].set_term(Terminator::Call {
                callee: Operand::FuncRef(stub),
                args: vec![Operand::Copy(Place::local(r).deref())],
                dst: Some(Place::local(y)),
                next: b2,
                span: sp(),
            });
            push_assign(m, fid, b2, out, Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(t), rhs: Operand::copy_local(y) });
            set_ret(m, fid, b2, Operand::copy_local(out));
            fid
        },
        0.65,
        0.3,
        1e-9,
        1e-9,
    );

    // 5. Immutable overlapping array-index aliases with index overwritten + reborrow chain.
    verify_scalar_1d_f64(
        "imm_index_aliases_overwritten_and_reborrow",
        |m| {
            let stub = add_intrinsic_stub(m, "__asin_f64", Type::F64, MirIntrinsic::FAsinF64);
            let (fid, b) = new_fn(m, "iia", &[("x", Type::F64)], Type::F64);
            let arr = local(m, fid, "arr", Type::Array(Box::new(Type::F64), 2));
            let i = local(m, fid, "i", Type::U64);
            let rty = Type::Ref { mutable: false, inner: Box::new(Type::F64) };
            let r1 = local(m, fid, "r1", rty.clone());
            let r2 = local(m, fid, "r2", rty.clone());
            let r3 = local(m, fid, "r3", rty);
            let t = local(m, fid, "t", Type::F64);
            let u = local(m, fid, "u", Type::F64);
            let y = local(m, fid, "y", Type::F64);
            let out = local(m, fid, "out", Type::F64);
            let b2 = m.functions[fid.index()].add_block();
            push_assign(m, fid, b, arr, Rvalue::Aggregate {
                kind: AggregateKind::Array(Type::F64),
                operands: vec![Operand::copy_local(LocalId(0)), Operand::Const(ConstValue::F64(0.2))],
            });
            push_assign(m, fid, b, i, Rvalue::Use(Operand::Const(ConstValue::U64(0))));
            push_assign(m, fid, b, r1, Rvalue::Borrow { mutable: false, place: Place::local(arr).index(i) });
            push_assign(m, fid, b, r2, Rvalue::Borrow { mutable: false, place: Place::local(arr).index(i) });
            push_assign(m, fid, b, r3, Rvalue::Borrow { mutable: false, place: Place::local(r1).deref() });
            push_assign(m, fid, b, i, Rvalue::Use(Operand::Const(ConstValue::U64(1))));
            push_assign(m, fid, b, t, Rvalue::BinaryOp {
                op: BinOp::FAdd,
                lhs: Operand::Copy(Place::local(r1).deref()),
                rhs: Operand::Copy(Place::local(r2).deref()),
            });
            push_assign(m, fid, b, u, Rvalue::BinaryOp {
                op: BinOp::FMul,
                lhs: Operand::Copy(Place::local(r3).deref()),
                rhs: Operand::Const(ConstValue::F64(2.5)),
            });
            m.functions[fid.index()].blocks[b.index()].set_term(Terminator::Call {
                callee: Operand::FuncRef(stub),
                args: vec![Operand::Copy(Place::local(r2).deref())],
                dst: Some(Place::local(y)),
                next: b2,
                span: sp(),
            });
            let tu = local(m, fid, "tu", Type::F64);
            push_assign(m, fid, b2, tu, Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(t), rhs: Operand::copy_local(u) });
            push_assign(m, fid, b2, out, Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(tu), rhs: Operand::copy_local(y) });
            set_ret(m, fid, b2, Operand::copy_local(out));
            fid
        },
        0.32,
        1e-9,
        1e-9,
    );

    // 6. Mutable borrow reborrowed immutably, then reassigned to a different local.
    verify_scalar_2d_f64(
        "mut_to_imm_reborrow_then_reassign",
        |m| {
            let stub = add_intrinsic_stub(m, "__asin_f64", Type::F64, MirIntrinsic::FAsinF64);
            let (fid, b) = new_fn(m, "mir", &[("x", Type::F64), ("w", Type::F64)], Type::F64);
            let r1 = local(m, fid, "r1", Type::Ref { mutable: true, inner: Box::new(Type::F64) });
            let r2 = local(m, fid, "r2", Type::Ref { mutable: false, inner: Box::new(Type::F64) });
            let t = local(m, fid, "t", Type::F64);
            let y = local(m, fid, "y", Type::F64);
            let out = local(m, fid, "out", Type::F64);
            let b2 = m.functions[fid.index()].add_block();
            push_assign(m, fid, b, r1, Rvalue::Borrow { mutable: true, place: Place::local(LocalId(0)) });
            push_assign(m, fid, b, r2, Rvalue::Borrow { mutable: false, place: Place::local(r1).deref() });
            push_assign(m, fid, b, t, Rvalue::BinaryOp {
                op: BinOp::FMul,
                lhs: Operand::Copy(Place::local(r2).deref()),
                rhs: Operand::Const(ConstValue::F64(4.0)),
            });
            push_assign(m, fid, b, r1, Rvalue::Borrow { mutable: true, place: Place::local(LocalId(1)) });
            m.functions[fid.index()].blocks[b.index()].set_term(Terminator::Call {
                callee: Operand::FuncRef(stub),
                args: vec![Operand::Copy(Place::local(r1).deref())],
                dst: Some(Place::local(y)),
                next: b2,
                span: sp(),
            });
            push_assign(m, fid, b2, out, Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(t), rhs: Operand::copy_local(y) });
            set_ret(m, fid, b2, Operand::copy_local(out));
            fid
        },
        0.5,
        0.25,
        1e-9,
        1e-9,
    );

    // 7. Cross-block reassigned mutable borrow with distinct targets.
    verify_scalar_2d_f64(
        "cross_block_reassigned_mut_borrow",
        |m| {
            let stub = add_intrinsic_stub(m, "__asin_f64", Type::F64, MirIntrinsic::FAsinF64);
            let (fid, b0) = new_fn(m, "xb", &[("x", Type::F64), ("w", Type::F64)], Type::F64);
            let r = local(m, fid, "r", Type::Ref { mutable: true, inner: Box::new(Type::F64) });
            let t = local(m, fid, "t", Type::F64);
            let y = local(m, fid, "y", Type::F64);
            let out = local(m, fid, "out", Type::F64);
            let b1 = m.functions[fid.index()].add_block();
            let b2 = m.functions[fid.index()].add_block();
            push_assign(m, fid, b0, r, Rvalue::Borrow { mutable: true, place: Place::local(LocalId(0)) });
            push_assign(m, fid, b0, t, Rvalue::BinaryOp {
                op: BinOp::FMul,
                lhs: Operand::Copy(Place::local(r).deref()),
                rhs: Operand::Const(ConstValue::F64(3.0)),
            });
            m.functions[fid.index()].blocks[b0.index()].set_term(Terminator::Goto(b1));
            push_assign(m, fid, b1, r, Rvalue::Borrow { mutable: true, place: Place::local(LocalId(1)) });
            m.functions[fid.index()].blocks[b1.index()].set_term(Terminator::Call {
                callee: Operand::FuncRef(stub),
                args: vec![Operand::Copy(Place::local(r).deref())],
                dst: Some(Place::local(y)),
                next: b2,
                span: sp(),
            });
            push_assign(m, fid, b2, out, Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(t), rhs: Operand::copy_local(y) });
            set_ret(m, fid, b2, Operand::copy_local(out));
            fid
        },
        0.7,
        0.4,
        1e-9,
        1e-9,
    );

    // 8. Branch-merged reassigned borrow read after join fails honestly with E_AD_ALIASED_VIEW.
    {
        let mut m = Module::new("branch_merged_borrow");
        let (fid, entry) = new_fn(&mut m, "bm", &[("x", Type::F64), ("w", Type::F64), ("c", Type::Bool)], Type::F64);
        let r = local(&mut m, fid, "r", Type::Ref { mutable: true, inner: Box::new(Type::F64) });
        let out = local(&mut m, fid, "out", Type::F64);
        let bt = m.functions[fid.index()].add_block();
        let bf = m.functions[fid.index()].add_block();
        let bm = m.functions[fid.index()].add_block();
        m.functions[fid.index()].blocks[entry.index()].set_term(Terminator::Branch {
            cond: Operand::copy_local(LocalId(2)),
            then_block: bt,
            else_block: bf,
            span: sp(),
        });
        push_assign(&mut m, fid, bt, r, Rvalue::Borrow { mutable: true, place: Place::local(LocalId(0)) });
        m.functions[fid.index()].blocks[bt.index()].set_term(Terminator::Goto(bm));
        push_assign(&mut m, fid, bf, r, Rvalue::Borrow { mutable: true, place: Place::local(LocalId(1)) });
        m.functions[fid.index()].blocks[bf.index()].set_term(Terminator::Goto(bm));
        push_assign(&mut m, fid, bm, out, Rvalue::BinaryOp {
            op: BinOp::FMul,
            lhs: Operand::Copy(Place::local(r).deref()),
            rhs: Operand::Const(ConstValue::F64(2.0)),
        });
        set_ret(&mut m, fid, bm, Operand::copy_local(out));
        let err = build_reverse_grad(&mut m, fid, &AutodiffOptions::default())
            .expect_err("ambiguous branch-merged borrow must fail honestly");
        assert_eq!(err.code, "E_AD_ALIASED_VIEW");
    }

    // 9. Branch-merged borrow overwritten before use succeeds cleanly.
    {
        let mut m = Module::new("branch_merged_dead_borrow");
        let (fid, entry) = new_fn(&mut m, "bmd", &[("x", Type::F64), ("w", Type::F64), ("c", Type::Bool)], Type::F64);
        let r = local(&mut m, fid, "r", Type::Ref { mutable: true, inner: Box::new(Type::F64) });
        let out = local(&mut m, fid, "out", Type::F64);
        let bt = m.functions[fid.index()].add_block();
        let bf = m.functions[fid.index()].add_block();
        let bm = m.functions[fid.index()].add_block();
        m.functions[fid.index()].blocks[entry.index()].set_term(Terminator::Branch {
            cond: Operand::copy_local(LocalId(2)),
            then_block: bt,
            else_block: bf,
            span: sp(),
        });
        push_assign(&mut m, fid, bt, r, Rvalue::Borrow { mutable: true, place: Place::local(LocalId(0)) });
        m.functions[fid.index()].blocks[bt.index()].set_term(Terminator::Goto(bm));
        push_assign(&mut m, fid, bf, r, Rvalue::Borrow { mutable: true, place: Place::local(LocalId(1)) });
        m.functions[fid.index()].blocks[bf.index()].set_term(Terminator::Goto(bm));
        push_assign(&mut m, fid, bm, r, Rvalue::Borrow { mutable: true, place: Place::local(LocalId(0)) });
        push_assign(&mut m, fid, bm, out, Rvalue::BinaryOp {
            op: BinOp::FMul,
            lhs: Operand::Copy(Place::local(r).deref()),
            rhs: Operand::Const(ConstValue::F64(2.0)),
        });
        set_ret(&mut m, fid, bm, Operand::copy_local(out));
        let rev = build_reverse_grad(&mut m, fid, &AutodiffOptions::default()).expect("overwritten dead merge succeeds");
        verify_all(&mut m).expect("verify dead merge");
        let (rv, _) = run_vm(&m, &rev.func_name, vec![Value::F64(1.5), Value::F64(2.5), Value::Bool(false)]);
        let (y, grads) = as_pair(rv);
        let Value::Tuple(gs) = grads else { panic!("expected 2-tuple grads") };
        assert_close("dead_merge_y", as_f64(&y), 3.0, 1e-12, 1e-12);
        assert_close("dead_merge_dx", as_f64(&gs[0]), 2.0, 1e-12, 1e-12);
        assert_close("dead_merge_dw", as_f64(&gs[1]), 0.0, 1e-12, 1e-12);
    }

    // 10. Out-of-order CFG blocks (`[b0=entry, b1=use, b2=def]`, `b0 -> b2 -> b1`):
    //     direct read and reborrow must resolve `def` in RPO instead of dropping to `dx = 0`.
    verify_scalar_1d_f64(
        "ooo_cfg_borrow_read",
        |m| {
            let (fid, b0) = new_fn(m, "ooo_read", &[("x", Type::F64)], Type::F64);
            let r = local(m, fid, "r", Type::Ref { mutable: true, inner: Box::new(Type::F64) });
            let out = local(m, fid, "out", Type::F64);
            let b1 = m.functions[fid.index()].add_block();
            let b2 = m.functions[fid.index()].add_block();
            m.functions[fid.index()].blocks[b0.index()].set_term(Terminator::Goto(b2));
            push_assign(m, fid, b2, r, Rvalue::Borrow { mutable: true, place: Place::local(LocalId(0)) });
            m.functions[fid.index()].blocks[b2.index()].set_term(Terminator::Goto(b1));
            push_assign(m, fid, b1, out, Rvalue::BinaryOp {
                op: BinOp::FMul,
                lhs: Operand::Copy(Place::local(r).deref()),
                rhs: Operand::Const(ConstValue::F64(5.0)),
            });
            set_ret(m, fid, b1, Operand::copy_local(out));
            fid
        },
        2.0,
        1e-9,
        1e-9,
    );
    verify_scalar_1d_f64(
        "ooo_cfg_borrow_reborrow",
        |m| {
            let (fid, b0) = new_fn(m, "ooo_reborrow", &[("x", Type::F64)], Type::F64);
            let r1 = local(m, fid, "r1", Type::Ref { mutable: true, inner: Box::new(Type::F64) });
            let r2 = local(m, fid, "r2", Type::Ref { mutable: false, inner: Box::new(Type::F64) });
            let out = local(m, fid, "out", Type::F64);
            let b1 = m.functions[fid.index()].add_block();
            let b2 = m.functions[fid.index()].add_block();
            m.functions[fid.index()].blocks[b0.index()].set_term(Terminator::Goto(b2));
            push_assign(m, fid, b2, r1, Rvalue::Borrow { mutable: true, place: Place::local(LocalId(0)) });
            m.functions[fid.index()].blocks[b2.index()].set_term(Terminator::Goto(b1));
            push_assign(m, fid, b1, r2, Rvalue::Borrow { mutable: false, place: Place::local(r1).deref() });
            push_assign(m, fid, b1, out, Rvalue::BinaryOp {
                op: BinOp::FMul,
                lhs: Operand::Copy(Place::local(r2).deref()),
                rhs: Operand::Const(ConstValue::F64(7.0)),
            });
            set_ret(m, fid, b1, Operand::copy_local(out));
            fid
        },
        2.0,
        1e-9,
        1e-9,
    );
    verify_scalar_1d_f64(
        "ooo_cfg_imm_two_aliases",
        |m| {
            let (fid, b0) = new_fn(m, "ooo_imm", &[("x", Type::F64)], Type::F64);
            let rty = Type::Ref { mutable: false, inner: Box::new(Type::F64) };
            let r1 = local(m, fid, "r1", rty.clone());
            let r2 = local(m, fid, "r2", rty);
            let out = local(m, fid, "out", Type::F64);
            let b1 = m.functions[fid.index()].add_block();
            let b2 = m.functions[fid.index()].add_block();
            m.functions[fid.index()].blocks[b0.index()].set_term(Terminator::Goto(b2));
            push_assign(m, fid, b2, r1, Rvalue::Borrow { mutable: false, place: Place::local(LocalId(0)) });
            push_assign(m, fid, b2, r2, Rvalue::Borrow { mutable: false, place: Place::local(LocalId(0)) });
            m.functions[fid.index()].blocks[b2.index()].set_term(Terminator::Goto(b1));
            push_assign(m, fid, b1, out, Rvalue::BinaryOp {
                op: BinOp::FMul,
                lhs: Operand::Copy(Place::local(r1).deref()),
                rhs: Operand::Copy(Place::local(r2).deref()),
            });
            set_ret(m, fid, b1, Operand::copy_local(out));
            fid
        },
        3.0,
        1e-9,
        1e-9,
    );
}
