#![allow(clippy::unwrap_used, missing_docs)]

mod support;

use std::time::Duration;

use slime_cranelift::{
    CraneliftError, HostArg, JitOptions, LiveSession, VerifyMode, NATIVE_SLICE_ALIGN,
    NATIVE_SLICE_LEN_OFF, NATIVE_SLICE_PTR_OFF, NATIVE_SLICE_SIZE,
};
use slime_mir::*;
use slime_vm::{
    CapabilityProvider, NullCapabilities, ScriptedCapabilities, Value, Vm, VmConfig, VmError,
};

fn sp(s: u32, e: u32) -> Span {
    Span::new(0, s, e)
}

/// Runs a function on BOTH `slime-vm` and `LiveSession` (Cranelift JIT),
/// asserting bit-identical `Value` results or exact `TrapCode` parity.
fn assert_diff(
    module: &Module,
    jit: &mut LiveSession,
    fn_name: &str,
    args: Vec<Value>,
) {
    let mut vm = Vm::new(module);
    let mut vm_caps = NullCapabilities;
    let mut jit_caps = NullCapabilities;
    assert_diff_with_caps(&mut vm, jit, fn_name, args, &mut vm_caps, &mut jit_caps);
}

fn assert_diff_with_caps(
    vm: &mut Vm<'_>,
    jit: &mut LiveSession,
    fn_name: &str,
    args: Vec<Value>,
    vm_caps: &mut dyn CapabilityProvider,
    jit_caps: &mut dyn CapabilityProvider,
) {
    let vm_res = vm.call_by_name_with_caps(fn_name, args.clone(), vm_caps, None);
    let jit_res = jit.call_by_name_with_caps(fn_name, args.clone(), jit_caps);
    match (vm_res, jit_res) {
        (Ok(ref v), Ok(ref j)) => {
            assert!(
                v.bit_eq(j),
                "value mismatch in `{}`({:?}):\n  vm:  {:?}\n  jit: {:?}",
                fn_name,
                args,
                v,
                j
            );
        }
        (Err(VmError::Trap { code: vc, .. }), Err(CraneliftError::Trap { code: jc, .. })) => {
            assert_eq!(
                vc, jc,
                "trap code mismatch in `{}`({:?}): vm={:?} ({}), jit={:?} ({})",
                fn_name, args, vc, vc as u32, jc, jc as u32
            );
        }
        (vr, jr) => panic!(
            "outcome mismatch in `{}`({:?}):\n  vm:  {:?}\n  jit: {:?}",
            fn_name, args, vr, jr
        ),
    }
}

fn assert_trap_code(jit: &mut LiveSession, module: &Module, fn_name: &str, args: Vec<Value>, expected: TrapCode) {
    let mut vm = Vm::new(module);
    let vr = vm.call_by_name(fn_name, args.clone());
    let jr = jit.call_by_name(fn_name, args.clone());
    match vr {
        Err(VmError::Trap { code, .. }) => assert_eq!(code, expected, "VM trap mismatch in `{}`", fn_name),
        other => panic!("expected VM trap {:?} in `{}`({:?}), got {:?}", expected, fn_name, args, other),
    }
    match jr {
        Err(CraneliftError::Trap { code, .. }) => assert_eq!(code, expected, "JIT trap mismatch in `{}`", fn_name),
        other => panic!("expected JIT trap {:?} in `{}`({:?}), got {:?}", expected, fn_name, args, other),
    }
}

fn build_fib_module() -> Module {
    let mut m = Module::new("fib_mod");
    let mut f = Function::new("fib", Type::I32, sp(0, 1));
    f.is_pub = true;
    f.is_no_alloc = true;
    let n = f.add_param("n", Type::I32, false, sp(0, 1));
    let cond = f.add_local("c", Type::Bool, false, sp(0, 1));
    let n1 = f.add_local("n1", Type::I32, false, sp(0, 1));
    let n2 = f.add_local("n2", Type::I32, false, sp(0, 1));
    let r1 = f.add_local("r1", Type::I32, false, sp(0, 1));
    let r2 = f.add_local("r2", Type::I32, false, sp(0, 1));
    let sum = f.add_local("sum", Type::I32, false, sp(0, 1));

    let b0 = f.add_block();
    let b_base = f.add_block();
    let b_c1 = f.add_block();
    let b_c2 = f.add_block();
    let b_sum = f.add_block();

    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Le,
            lhs: Operand::copy_local(n),
            rhs: Operand::Const(ConstValue::I32(1)),
        },
        span: sp(0, 1),
    });
    f.block_mut(b0).set_term(Terminator::Branch {
        cond: Operand::copy_local(cond),
        then_block: b_base,
        else_block: b_c1,
        span: sp(0, 1),
    });
    f.block_mut(b_base).set_term(Terminator::Return {
        value: Operand::copy_local(n),
        span: sp(0, 1),
    });
    f.block_mut(b_c1).push(Statement::Assign {
        place: Place::local(n1),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedSub,
            lhs: Operand::copy_local(n),
            rhs: Operand::Const(ConstValue::I32(1)),
        },
        span: sp(0, 1),
    });
    f.block_mut(b_c1).set_term(Terminator::Call {
        callee: Operand::FuncRef(FuncId(0)),
        args: vec![Operand::copy_local(n1)],
        dst: Some(Place::local(r1)),
        next: b_c2,
        span: sp(0, 1),
    });
    f.block_mut(b_c2).push(Statement::Assign {
        place: Place::local(n2),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedSub,
            lhs: Operand::copy_local(n),
            rhs: Operand::Const(ConstValue::I32(2)),
        },
        span: sp(0, 1),
    });
    f.block_mut(b_c2).set_term(Terminator::Call {
        callee: Operand::FuncRef(FuncId(0)),
        args: vec![Operand::copy_local(n2)],
        dst: Some(Place::local(r2)),
        next: b_sum,
        span: sp(0, 1),
    });
    f.block_mut(b_sum).push(Statement::Assign {
        place: Place::local(sum),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::copy_local(r1),
            rhs: Operand::copy_local(r2),
        },
        span: sp(0, 1),
    });
    f.block_mut(b_sum).set_term(Terminator::Return {
        value: Operand::copy_local(sum),
        span: sp(0, 1),
    });
    let fid = m.add_function(f);
    m.entry_points = vec![fid];
    m
}

fn add_binop_fn(m: &mut Module, name: &str, lty: Type, rty: Type, ret_ty: Type, op: BinOp) {
    let mut f = Function::new(name, ret_ty.clone(), sp(0, 1));
    f.is_pub = true;
    let a = f.add_param("a", lty, false, sp(0, 1));
    let b = f.add_param("b", rty, false, sp(0, 1));
    let r = f.add_local("r", ret_ty, false, sp(0, 1));
    let b0 = f.add_block();
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(r),
        rvalue: Rvalue::BinaryOp {
            op,
            lhs: Operand::copy_local(a),
            rhs: Operand::copy_local(b),
        },
        span: sp(1, 2),
    });
    f.block_mut(b0).set_term(Terminator::Return {
        value: Operand::copy_local(r),
        span: sp(1, 2),
    });
    m.add_function(f);
}

fn add_unop_fn(m: &mut Module, name: &str, ty: Type, ret_ty: Type, op: UnOp) {
    let mut f = Function::new(name, ret_ty.clone(), sp(0, 1));
    f.is_pub = true;
    let a = f.add_param("a", ty, false, sp(0, 1));
    let r = f.add_local("r", ret_ty, false, sp(0, 1));
    let b0 = f.add_block();
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(r),
        rvalue: Rvalue::UnaryOp {
            op,
            operand: Operand::copy_local(a),
        },
        span: sp(1, 2),
    });
    f.block_mut(b0).set_term(Terminator::Return {
        value: Operand::copy_local(r),
        span: sp(1, 2),
    });
    m.add_function(f);
}

fn add_cast_fn(m: &mut Module, name: &str, src_ty: Type, dst_ty: Type, kind: CastKind) {
    let mut f = Function::new(name, dst_ty.clone(), sp(0, 1));
    f.is_pub = true;
    let a = f.add_param("a", src_ty, false, sp(0, 1));
    let r = f.add_local("r", dst_ty, false, sp(0, 1));
    let b0 = f.add_block();
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(r),
        rvalue: Rvalue::Cast {
            kind,
            operand: Operand::copy_local(a),
        },
        span: sp(2, 3),
    });
    f.block_mut(b0).set_term(Terminator::Return {
        value: Operand::copy_local(r),
        span: sp(2, 3),
    });
    m.add_function(f);
}

#[test]
fn diff_fibonacci_and_call_depth() {
    let m = build_fib_module();
    let mut jit = LiveSession::new(m.clone(), JitOptions {
        verify_mode: VerifyMode::Full,
        max_call_depth: 32,
        ..Default::default()
    })
    .unwrap();

    for n in 0..=15 {
        assert_diff(&m, &mut jit, "fib", vec![Value::I32(n)]);
    }

    // Verify call-depth overflow parity (`VmConfig::max_call_depth == 32`).
    let mut vm = Vm::with_config(&m, VmConfig { max_steps: 10_000_000, max_call_depth: 32 });
    let vr = vm.call_by_name("fib", vec![Value::I32(40)]);
    let jr = jit.call_by_name("fib", vec![Value::I32(40)]);
    assert!(matches!(vr, Err(VmError::Trap { code: TrapCode::OutOfMemory, .. })));
    assert!(matches!(jr, Err(CraneliftError::Trap { code: TrapCode::OutOfMemory, .. })));
}

#[test]
fn diff_checked_wrapping_saturating_shifts_and_traps() {
    let mut m = Module::new("arith_all");
    for (suffix, ty) in [
        ("i32", Type::I32),
        ("i64", Type::I64),
        ("u32", Type::U32),
        ("u64", Type::U64),
    ] {
        add_binop_fn(&mut m, &format!("cadd_{suffix}"), ty.clone(), ty.clone(), ty.clone(), BinOp::CheckedAdd);
        add_binop_fn(&mut m, &format!("csub_{suffix}"), ty.clone(), ty.clone(), ty.clone(), BinOp::CheckedSub);
        add_binop_fn(&mut m, &format!("cmul_{suffix}"), ty.clone(), ty.clone(), ty.clone(), BinOp::CheckedMul);
        add_binop_fn(&mut m, &format!("cdiv_{suffix}"), ty.clone(), ty.clone(), ty.clone(), BinOp::CheckedDiv);
        add_binop_fn(&mut m, &format!("crem_{suffix}"), ty.clone(), ty.clone(), ty.clone(), BinOp::CheckedRem);
        add_binop_fn(&mut m, &format!("wadd_{suffix}"), ty.clone(), ty.clone(), ty.clone(), BinOp::WrapAdd);
        add_binop_fn(&mut m, &format!("wsub_{suffix}"), ty.clone(), ty.clone(), ty.clone(), BinOp::WrapSub);
        add_binop_fn(&mut m, &format!("wmul_{suffix}"), ty.clone(), ty.clone(), ty.clone(), BinOp::WrapMul);
        add_binop_fn(&mut m, &format!("sadd_{suffix}"), ty.clone(), ty.clone(), ty.clone(), BinOp::SatAdd);
        add_binop_fn(&mut m, &format!("ssub_{suffix}"), ty.clone(), ty.clone(), ty.clone(), BinOp::SatSub);
        add_binop_fn(&mut m, &format!("smul_{suffix}"), ty.clone(), ty.clone(), ty.clone(), BinOp::SatMul);
        add_binop_fn(&mut m, &format!("shl_{suffix}"), ty.clone(), Type::U32, ty.clone(), BinOp::Shl);
        add_binop_fn(&mut m, &format!("shr_{suffix}"), ty.clone(), Type::U32, ty.clone(), BinOp::Shr);
        add_binop_fn(&mut m, &format!("band_{suffix}"), ty.clone(), ty.clone(), ty.clone(), BinOp::BitAnd);
        add_binop_fn(&mut m, &format!("bor_{suffix}"), ty.clone(), ty.clone(), ty.clone(), BinOp::BitOr);
        add_binop_fn(&mut m, &format!("bxor_{suffix}"), ty.clone(), ty.clone(), ty.clone(), BinOp::BitXor);
        add_unop_fn(&mut m, &format!("bnot_{suffix}"), ty.clone(), ty.clone(), UnOp::BitNot);
        add_unop_fn(&mut m, &format!("wneg_{suffix}"), ty.clone(), ty.clone(), UnOp::WrapNeg);
    }
    add_unop_fn(&mut m, "cneg_i32", Type::I32, Type::I32, UnOp::CheckedNeg);
    add_unop_fn(&mut m, "cneg_i64", Type::I64, Type::I64, UnOp::CheckedNeg);
    add_binop_fn(&mut m, "lt_bool", Type::Bool, Type::Bool, Type::Bool, BinOp::Lt);
    add_binop_fn(&mut m, "gt_bool", Type::Bool, Type::Bool, Type::Bool, BinOp::Gt);

    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).unwrap();

    // Exact i32 traps
    assert_trap_code(&mut jit, &m, "cadd_i32", vec![Value::I32(i32::MAX), Value::I32(1)], TrapCode::IntegerOverflow);
    assert_trap_code(&mut jit, &m, "csub_i32", vec![Value::I32(i32::MIN), Value::I32(1)], TrapCode::IntegerOverflow);
    assert_trap_code(&mut jit, &m, "cmul_i32", vec![Value::I32(i32::MIN), Value::I32(-1)], TrapCode::IntegerOverflow);
    assert_trap_code(&mut jit, &m, "cdiv_i32", vec![Value::I32(10), Value::I32(0)], TrapCode::DivideByZero);
    assert_trap_code(&mut jit, &m, "cdiv_i32", vec![Value::I32(i32::MIN), Value::I32(-1)], TrapCode::IntegerOverflow);
    assert_trap_code(&mut jit, &m, "crem_i32", vec![Value::I32(10), Value::I32(0)], TrapCode::DivideByZero);
    assert_trap_code(&mut jit, &m, "crem_i32", vec![Value::I32(i32::MIN), Value::I32(-1)], TrapCode::IntegerOverflow);
    assert_trap_code(&mut jit, &m, "cneg_i32", vec![Value::I32(i32::MIN)], TrapCode::IntegerOverflow);
    assert_trap_code(&mut jit, &m, "shl_i32", vec![Value::I32(1), Value::U32(32)], TrapCode::IntegerOverflow);
    assert_trap_code(&mut jit, &m, "shr_i32", vec![Value::I32(-8), Value::U32(32)], TrapCode::IntegerOverflow);

    // Exact i64 / u32 / u64 traps
    assert_trap_code(&mut jit, &m, "cadd_i64", vec![Value::I64(i64::MAX), Value::I64(1)], TrapCode::IntegerOverflow);
    assert_trap_code(&mut jit, &m, "csub_i64", vec![Value::I64(i64::MIN), Value::I64(1)], TrapCode::IntegerOverflow);
    assert_trap_code(&mut jit, &m, "cmul_i64", vec![Value::I64(i64::MIN), Value::I64(-1)], TrapCode::IntegerOverflow);
    assert_trap_code(&mut jit, &m, "cdiv_i64", vec![Value::I64(1), Value::I64(0)], TrapCode::DivideByZero);
    assert_trap_code(&mut jit, &m, "cdiv_i64", vec![Value::I64(i64::MIN), Value::I64(-1)], TrapCode::IntegerOverflow);
    assert_trap_code(&mut jit, &m, "crem_i64", vec![Value::I64(i64::MIN), Value::I64(-1)], TrapCode::IntegerOverflow);
    assert_trap_code(&mut jit, &m, "cneg_i64", vec![Value::I64(i64::MIN)], TrapCode::IntegerOverflow);
    assert_trap_code(&mut jit, &m, "shl_i64", vec![Value::I64(1), Value::U32(64)], TrapCode::IntegerOverflow);
    assert_trap_code(&mut jit, &m, "shr_u64", vec![Value::U64(1), Value::U32(64)], TrapCode::IntegerOverflow);
    assert_trap_code(&mut jit, &m, "cadd_u32", vec![Value::U32(u32::MAX), Value::U32(1)], TrapCode::IntegerOverflow);
    assert_trap_code(&mut jit, &m, "csub_u32", vec![Value::U32(0), Value::U32(1)], TrapCode::IntegerOverflow);
    assert_trap_code(&mut jit, &m, "cdiv_u32", vec![Value::U32(5), Value::U32(0)], TrapCode::DivideByZero);
    assert_trap_code(&mut jit, &m, "cadd_u64", vec![Value::U64(u64::MAX), Value::U64(1)], TrapCode::IntegerOverflow);
    assert_trap_code(&mut jit, &m, "csub_u64", vec![Value::U64(0), Value::U64(1)], TrapCode::IntegerOverflow);
    assert_trap_code(&mut jit, &m, "cmul_u64", vec![Value::U64(u64::MAX), Value::U64(2)], TrapCode::IntegerOverflow);

    // Exhaustive matrix over boundary values for i32/u32 wrapping, saturating, shifts, bitwise
    let i32_vals = [i32::MIN, i32::MIN + 1, -17, -1, 0, 1, 17, 1_000_000, i32::MAX - 1, i32::MAX];
    for &a in &i32_vals {
        assert_diff(&m, &mut jit, "cneg_i32", vec![Value::I32(a)]);
        assert_diff(&m, &mut jit, "wneg_i32", vec![Value::I32(a)]);
        assert_diff(&m, &mut jit, "bnot_i32", vec![Value::I32(a)]);
        for sh in [0u32, 1, 7, 31, 32, 99] {
            assert_diff(&m, &mut jit, "shl_i32", vec![Value::I32(a), Value::U32(sh)]);
            assert_diff(&m, &mut jit, "shr_i32", vec![Value::I32(a), Value::U32(sh)]);
        }
        for &b in &i32_vals {
            for op in ["cadd_i32", "csub_i32", "cmul_i32", "cdiv_i32", "crem_i32", "wadd_i32", "wsub_i32", "wmul_i32", "sadd_i32", "ssub_i32", "smul_i32", "band_i32", "bor_i32", "bxor_i32"] {
                assert_diff(&m, &mut jit, op, vec![Value::I32(a), Value::I32(b)]);
            }
        }
    }

    let i64_vals = [i64::MIN, -42, -1, 0, 1, 42, i64::MAX];
    for &a in &i64_vals {
        for &b in &i64_vals {
            for op in ["sadd_i64", "ssub_i64", "smul_i64", "cdiv_i64", "crem_i64"] {
                assert_diff(&m, &mut jit, op, vec![Value::I64(a), Value::I64(b)]);
            }
        }
    }

    let u32_vals = [0u32, 1, 7, i32::MAX as u32, u32::MAX - 1, u32::MAX];
    for &a in &u32_vals {
        for &b in &u32_vals {
            for op in ["sadd_u32", "ssub_u32", "smul_u32", "wadd_u32", "wsub_u32", "wmul_u32", "cdiv_u32", "crem_u32"] {
                assert_diff(&m, &mut jit, op, vec![Value::U32(a), Value::U32(b)]);
            }
        }
    }
    assert_diff(&m, &mut jit, "lt_bool", vec![Value::Bool(false), Value::Bool(true)]);
    assert_diff(&m, &mut jit, "lt_bool", vec![Value::Bool(true), Value::Bool(false)]);
    assert_diff(&m, &mut jit, "gt_bool", vec![Value::Bool(true), Value::Bool(false)]);
}

#[test]
fn diff_floats_casts_vec_and_mat4() {
    let mut m = Module::new("math_diff");
    add_binop_fn(&mut m, "fmin_f32", Type::F32, Type::F32, Type::F32, BinOp::FMin);
    add_binop_fn(&mut m, "fmax_f32", Type::F32, Type::F32, Type::F32, BinOp::FMax);
    add_binop_fn(&mut m, "frem_f32", Type::F32, Type::F32, Type::F32, BinOp::FRem);
    add_binop_fn(&mut m, "fmin_f64", Type::F64, Type::F64, Type::F64, BinOp::FMin);
    add_binop_fn(&mut m, "fmax_f64", Type::F64, Type::F64, Type::F64, BinOp::FMax);
    add_binop_fn(&mut m, "frem_f64", Type::F64, Type::F64, Type::F64, BinOp::FRem);

    add_cast_fn(&mut m, "i32_to_i64", Type::I32, Type::I64, CastKind::I32ToI64);
    add_cast_fn(&mut m, "i64_to_i32_c", Type::I64, Type::I32, CastKind::I64ToI32Checked);
    add_cast_fn(&mut m, "i64_to_i32_t", Type::I64, Type::I32, CastKind::I64ToI32Trunc);
    add_cast_fn(&mut m, "u32_to_u64", Type::U32, Type::U64, CastKind::U32ToU64);
    add_cast_fn(&mut m, "u64_to_u32_c", Type::U64, Type::U32, CastKind::U64ToU32Checked);
    add_cast_fn(&mut m, "i32_to_u32_c", Type::I32, Type::U32, CastKind::I32ToU32Checked);
    add_cast_fn(&mut m, "u32_to_i32_c", Type::U32, Type::I32, CastKind::U32ToI32Checked);
    add_cast_fn(&mut m, "f32_to_i32_c", Type::F32, Type::I32, CastKind::F32ToI32Checked);
    add_cast_fn(&mut m, "f64_to_i64_c", Type::F64, Type::I64, CastKind::F64ToI64Checked);
    add_cast_fn(&mut m, "u32_to_f32", Type::U32, Type::F32, CastKind::U32ToF32);
    add_cast_fn(&mut m, "i64_to_f64", Type::I64, Type::F64, CastKind::I64ToF64);
    add_cast_fn(&mut m, "f32_to_f64", Type::F32, Type::F64, CastKind::F32ToF64);
    add_cast_fn(&mut m, "f64_to_f32", Type::F64, Type::F32, CastKind::F64ToF32);
    add_cast_fn(&mut m, "bool_to_u32", Type::Bool, Type::U32, CastKind::BoolToU32);
    add_cast_fn(&mut m, "u32_to_bool", Type::U32, Type::Bool, CastKind::U32ToBool);

    add_binop_fn(&mut m, "v3_add", Type::Vec3, Type::Vec3, Type::Vec3, BinOp::VecAdd);
    add_binop_fn(&mut m, "v3_dot", Type::Vec3, Type::Vec3, Type::F32, BinOp::VecDot);
    add_binop_fn(&mut m, "v3_cross", Type::Vec3, Type::Vec3, Type::Vec3, BinOp::VecCross);
    add_binop_fn(&mut m, "v3_scale", Type::Vec3, Type::F32, Type::Vec3, BinOp::VecScale);
    add_unop_fn(&mut m, "v3_len", Type::Vec3, Type::F32, UnOp::VecLen);
    add_unop_fn(&mut m, "v3_norm", Type::Vec3, Type::Vec3, UnOp::VecNormalize);
    add_binop_fn(&mut m, "v3_eq", Type::Vec3, Type::Vec3, Type::Bool, BinOp::Eq);
    add_binop_fn(&mut m, "v3_ne", Type::Vec3, Type::Vec3, Type::Bool, BinOp::Ne);
    add_binop_fn(&mut m, "mat_vec", Type::Mat4, Type::Vec4, Type::Vec4, BinOp::MatVecMul);
    add_binop_fn(&mut m, "mat_mul", Type::Mat4, Type::Mat4, Type::Mat4, BinOp::MatMul);

    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).unwrap();

    let f32_cases = [0.0f32, -0.0, 1.5, -2.5, 7.25, f32::INFINITY, f32::NEG_INFINITY, f32::NAN];
    for &a in &f32_cases {
        for &b in &f32_cases {
            assert_diff(&m, &mut jit, "fmin_f32", vec![Value::F32(a), Value::F32(b)]);
            assert_diff(&m, &mut jit, "fmax_f32", vec![Value::F32(a), Value::F32(b)]);
            assert_diff(&m, &mut jit, "frem_f32", vec![Value::F32(a), Value::F32(b)]);
        }
    }
    let f64_cases = [0.0f64, -0.0, 3.25, -1.75, f64::INFINITY, f64::NAN];
    for &a in &f64_cases {
        for &b in &f64_cases {
            assert_diff(&m, &mut jit, "fmin_f64", vec![Value::F64(a), Value::F64(b)]);
            assert_diff(&m, &mut jit, "fmax_f64", vec![Value::F64(a), Value::F64(b)]);
            assert_diff(&m, &mut jit, "frem_f64", vec![Value::F64(a), Value::F64(b)]);
        }
    }

    // Bitwise checks also cover distinct NaN payloads and subnormal ordering.
    for name in ["fmin_f32", "fmax_f32"] {
        let values = [f32::from_bits(1), -0.0, f32::from_bits(0xffc00042), f32::from_bits(0x7fc00015)];
        for a in values {
            for b in values {
                assert_diff(&m, &mut jit, name, vec![Value::F32(a), Value::F32(b)]);
            }
        }
    }
    for name in ["fmin_f64", "fmax_f64"] {
        let values = [f64::from_bits(1), -0.0, f64::from_bits(0xfff8000000000042), f64::from_bits(0x7ff8000000000015)];
        for a in values {
            for b in values {
                assert_diff(&m, &mut jit, name, vec![Value::F64(a), Value::F64(b)]);
            }
        }
    }

    assert_diff(&m, &mut jit, "i64_to_i32_c", vec![Value::I64(i32::MAX as i64)]);
    assert_trap_code(&mut jit, &m, "i64_to_i32_c", vec![Value::I64(i32::MAX as i64 + 1)], TrapCode::IntegerOverflow);
    assert_trap_code(&mut jit, &m, "u64_to_u32_c", vec![Value::U64(u32::MAX as u64 + 1)], TrapCode::IntegerOverflow);
    assert_trap_code(&mut jit, &m, "i32_to_u32_c", vec![Value::I32(-1)], TrapCode::IntegerOverflow);
    assert_trap_code(&mut jit, &m, "u32_to_i32_c", vec![Value::U32(u32::MAX)], TrapCode::IntegerOverflow);
    assert_diff(&m, &mut jit, "f32_to_i32_c", vec![Value::F32(-2147483648.0f32)]);
    assert_diff(&m, &mut jit, "f32_to_i32_c", vec![Value::F32(2147483520.0f32)]);
    assert_trap_code(&mut jit, &m, "f32_to_i32_c", vec![Value::F32(2147483648.0f32)], TrapCode::IntegerOverflow);
    assert_trap_code(&mut jit, &m, "f32_to_i32_c", vec![Value::F32(f32::NAN)], TrapCode::IntegerOverflow);
    assert_diff(&m, &mut jit, "f64_to_i64_c", vec![Value::F64(-9223372036854775808.0f64)]);
    assert_trap_code(&mut jit, &m, "f64_to_i64_c", vec![Value::F64(9223372036854775808.0f64)], TrapCode::IntegerOverflow);
    assert_trap_code(&mut jit, &m, "f64_to_i64_c", vec![Value::F64(f64::INFINITY)], TrapCode::IntegerOverflow);
    assert_diff(&m, &mut jit, "i32_to_i64", vec![Value::I32(-42)]);
    assert_diff(&m, &mut jit, "i64_to_i32_t", vec![Value::I64(0x1_0000_002A)]);
    assert_diff(&m, &mut jit, "u32_to_u64", vec![Value::U32(u32::MAX)]);
    assert_diff(&m, &mut jit, "u32_to_f32", vec![Value::U32(3_000_000_001)]);
    assert_diff(&m, &mut jit, "i64_to_f64", vec![Value::I64(-123456789012345)]);
    assert_diff(&m, &mut jit, "f32_to_f64", vec![Value::F32(std::f32::consts::PI)]);
    assert_diff(&m, &mut jit, "f64_to_f32", vec![Value::F64(std::f64::consts::E)]);
    assert_diff(&m, &mut jit, "bool_to_u32", vec![Value::Bool(true)]);
    assert_diff(&m, &mut jit, "u32_to_bool", vec![Value::U32(42)]);

    let va = Value::Vec3([1.5, -2.0, 3.25]);
    let vb = Value::Vec3([-4.0, 5.5, 1.0]);
    assert_diff(&m, &mut jit, "v3_add", vec![va.clone(), vb.clone()]);
    assert_diff(&m, &mut jit, "v3_dot", vec![va.clone(), vb.clone()]);
    assert_diff(&m, &mut jit, "v3_cross", vec![va.clone(), vb.clone()]);
    assert_diff(&m, &mut jit, "v3_scale", vec![va.clone(), Value::F32(0.25)]);
    assert_diff(&m, &mut jit, "v3_len", vec![va.clone()]);
    assert_diff(&m, &mut jit, "v3_norm", vec![va.clone()]);
    assert_diff(&m, &mut jit, "v3_norm", vec![Value::Vec3([0.0, 0.0, 0.0])]);
    assert_diff(&m, &mut jit, "v3_eq", vec![va.clone(), va.clone()]);
    assert_diff(&m, &mut jit, "v3_eq", vec![Value::Vec3([f32::NAN, 0.0, 0.0]), Value::Vec3([f32::NAN, 0.0, 0.0])]);
    assert_diff(&m, &mut jit, "v3_ne", vec![Value::Vec3([f32::NAN, 0.0, 0.0]), Value::Vec3([f32::NAN, 0.0, 0.0])]);

    let ma = Value::Mat4([
        1.0, 2.0, 3.0, 4.0,
        -1.0, 0.5, 2.5, 0.0,
        4.0, -3.0, 1.0, 2.0,
        0.25, 0.75, -0.5, 1.0,
    ]);
    let mb = Value::Mat4([
        2.0, -1.0, 0.5, 0.0,
        1.0, 3.0, -2.0, 4.0,
        -0.5, 2.0, 1.5, -1.0,
        3.0, 0.0, -1.0, 2.0,
    ]);
    assert_diff(&m, &mut jit, "mat_vec", vec![ma.clone(), Value::Vec4([1.0, -2.0, 3.0, 4.0])]);
    assert_diff(&m, &mut jit, "mat_mul", vec![ma, mb]);
}

#[test]
fn diff_structs_enums_arrays_switch_and_indirect_calls() {
    let mut m = Module::new("agg_diff");
    let mode_id = m.add_enum(EnumDef {
        id: EnumId(0),
        name: "Mode".into(),
        variants: vec![
            VariantDef { name: "Add".into(), payload: vec![Type::I32], span: sp(0, 1) },
            VariantDef { name: "Scale".into(), payload: vec![Type::I32, Type::I64], span: sp(0, 1) },
        ],
        is_copy: true,
        span: sp(0, 1),
    });
    let acc_id = m.add_struct(StructDef {
        id: StructId(0),
        name: "Acc".into(),
        fields: vec![
            FieldDef { name: "val".into(), ty: Type::I32, span: sp(0, 1), default_value: Some(ConstValue::I32(7)) },
            FieldDef { name: "big".into(), ty: Type::I64, span: sp(0, 1), default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span: sp(0, 1),
    });
    let sig_id = m.intern_sig(FuncSig {
        params: vec![Type::I32],
        ret: Type::I32,
    });

    // bad_downcast(m: Mode) -> i32 (reads variant 1 payload unconditionally -> InvalidEnumTag if variant 0)
    let mut bad = Function::new("bad_downcast", Type::I32, sp(0, 1));
    let pm = bad.add_param("m", Type::Enum(mode_id), false, sp(0, 1));
    let b0 = bad.add_block();
    bad.block_mut(b0).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(pm).downcast(1).field(0)),
        span: sp(0, 1),
    });
    m.add_function(bad);

    // array_index(arr: [i32; 4], idx: i32) -> i32
    let mut ai = Function::new("array_index", Type::I32, sp(0, 1));
    let arr = ai.add_param("arr", Type::Array(Box::new(Type::I32), 4), false, sp(0, 1));
    let idx = ai.add_param("idx", Type::I32, false, sp(0, 1));
    let b0 = ai.add_block();
    ai.block_mut(b0).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(arr).index(idx)),
        span: sp(0, 1),
    });
    m.add_function(ai);

    // double_fn(x: i32) -> i32
    let mut dbl = Function::new("double_fn", Type::I32, sp(0, 1));
    let dx = dbl.add_param("x", Type::I32, false, sp(0, 1));
    let dr = dbl.add_local("r", Type::I32, false, sp(0, 1));
    let b0 = dbl.add_block();
    dbl.block_mut(b0).push(Statement::Assign {
        place: Place::local(dr),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedMul,
            lhs: Operand::copy_local(dx),
            rhs: Operand::Const(ConstValue::I32(2)),
        },
        span: sp(0, 1),
    });
    dbl.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(dr), span: sp(0, 1) });
    let dbl_id = m.add_function(dbl);

    // run_indirect(f: fn(i32)->i32, x: i32, mode: Mode) -> Acc
    let mut ri = Function::new("run_indirect", Type::Struct(acc_id), sp(0, 1));
    let pf = ri.add_param("f", Type::Func(sig_id), false, sp(0, 1));
    let px = ri.add_param("x", Type::I32, false, sp(0, 1));
    let pmode = ri.add_param("mode", Type::Enum(mode_id), false, sp(0, 1));
    let called = ri.add_local("called", Type::I32, false, sp(0, 1));
    let tag = ri.add_local("tag", Type::U32, false, sp(0, 1));
    let out = ri.add_local("out", Type::Struct(acc_id), false, sp(0, 1));
    let tmp = ri.add_local("tmp", Type::I32, false, sp(0, 1));
    let b0 = ri.add_block();
    let b_after = ri.add_block();
    let b_v0 = ri.add_block();
    let b_v1 = ri.add_block();
    let b_done = ri.add_block();
    ri.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::copy_local(pf),
        args: vec![Operand::copy_local(px)],
        dst: Some(Place::local(called)),
        next: b_after,
        span: sp(0, 1),
    });
    ri.block_mut(b_after).push(Statement::Assign {
        place: Place::local(tag),
        rvalue: Rvalue::EnumTag(Place::local(pmode)),
        span: sp(0, 1),
    });
    ri.block_mut(b_after).set_term(Terminator::SwitchInt {
        discr: Operand::copy_local(tag),
        targets: vec![(0, b_v0), (1, b_v1)],
        otherwise: b_done,
        span: sp(0, 1),
    });
    ri.block_mut(b_v0).push(Statement::Assign {
        place: Place::local(tmp),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::copy_local(called),
            rhs: Operand::Copy(Place::local(pmode).downcast(0).field(0)),
        },
        span: sp(0, 1),
    });
    ri.block_mut(b_v0).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Struct(acc_id),
            operands: vec![Operand::copy_local(tmp), Operand::Const(ConstValue::I64(100))],
        },
        span: sp(0, 1),
    });
    ri.block_mut(b_v0).set_term(Terminator::Goto(b_done));
    ri.block_mut(b_v1).push(Statement::Assign {
        place: Place::local(tmp),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedMul,
            lhs: Operand::copy_local(called),
            rhs: Operand::Copy(Place::local(pmode).downcast(1).field(0)),
        },
        span: sp(0, 1),
    });
    ri.block_mut(b_v1).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Struct(acc_id),
            operands: vec![
                Operand::copy_local(tmp),
                Operand::Copy(Place::local(pmode).downcast(1).field(1)),
            ],
        },
        span: sp(0, 1),
    });
    ri.block_mut(b_v1).set_term(Terminator::Goto(b_done));
    ri.block_mut(b_done).set_term(Terminator::Return {
        value: Operand::copy_local(out),
        span: sp(0, 1),
    });
    m.add_function(ri);

    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).unwrap();

    let add_mode = Value::Enum { id: mode_id, variant: 0, payload: vec![Value::I32(5)] };
    let mul_mode = Value::Enum { id: mode_id, variant: 1, payload: vec![Value::I32(3), Value::I64(999_999_999_999)] };
    assert_diff(&m, &mut jit, "run_indirect", vec![Value::Func(dbl_id), Value::I32(10), add_mode.clone()]);
    assert_diff(&m, &mut jit, "run_indirect", vec![Value::Func(dbl_id), Value::I32(10), mul_mode]);
    assert_trap_code(&mut jit, &m, "bad_downcast", vec![add_mode], TrapCode::InvalidEnumTag);

    let arr = Value::Array(vec![Value::I32(10), Value::I32(20), Value::I32(30), Value::I32(40)]);
    assert_diff(&m, &mut jit, "array_index", vec![arr.clone(), Value::I32(2)]);
    assert_trap_code(&mut jit, &m, "array_index", vec![arr.clone(), Value::I32(-1)], TrapCode::OutOfBounds);
    assert_trap_code(&mut jit, &m, "array_index", vec![arr, Value::I32(4)], TrapCode::OutOfBounds);
}

#[test]
fn diff_soa_table_particle_sim_and_traps() {
    let mut m = Module::new("particle_soa");
    let pid = m.add_struct(StructDef {
        id: StructId(0),
        name: "Particle".into(),
        fields: vec![
            FieldDef { name: "pos".into(), ty: Type::Vec2, span: sp(0, 1), default_value: None },
            FieldDef { name: "vel".into(), ty: Type::Vec2, span: sp(0, 1), default_value: None },
            FieldDef { name: "life".into(), ty: Type::F32, span: sp(0, 1), default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span: sp(0, 1),
    });
    let etid = m.add_table_type("Particle", Type::Struct(pid));
    let tid = m.add_table("particles", etid);
    let tid2 = m.add_table("other_particles", etid);

    // retain callback: pos += vel * dt; life -= dt; return life > 0.0
    let mut cb = Function::new("integrate", Type::Bool, sp(0, 1));
    cb.is_no_alloc = true;
    let rp = cb.add_param("p", Type::Ref { mutable: true, inner: Box::new(Type::Struct(pid)) }, true, sp(0, 1));
    let dt = cb.add_param("dt", Type::F32, false, sp(0, 1));
    let vel = cb.add_local("vel", Type::Vec2, false, sp(0, 1));
    let dp = cb.add_local("dp", Type::Vec2, false, sp(0, 1));
    let pos = cb.add_local("pos", Type::Vec2, false, sp(0, 1));
    let npos = cb.add_local("npos", Type::Vec2, false, sp(0, 1));
    let life = cb.add_local("life", Type::F32, false, sp(0, 1));
    let nlife = cb.add_local("nlife", Type::F32, false, sp(0, 1));
    let alive = cb.add_local("alive", Type::Bool, false, sp(0, 1));
    let b0 = cb.add_block();
    cb.block_mut(b0).push(Statement::Assign { place: Place::local(vel), rvalue: Rvalue::Use(Operand::Copy(Place::local(rp).deref().field(1))), span: sp(0, 1) });
    cb.block_mut(b0).push(Statement::Assign { place: Place::local(dp), rvalue: Rvalue::BinaryOp { op: BinOp::VecScale, lhs: Operand::copy_local(vel), rhs: Operand::copy_local(dt) }, span: sp(0, 1) });
    cb.block_mut(b0).push(Statement::Assign { place: Place::local(pos), rvalue: Rvalue::Use(Operand::Copy(Place::local(rp).deref().field(0))), span: sp(0, 1) });
    cb.block_mut(b0).push(Statement::Assign { place: Place::local(npos), rvalue: Rvalue::BinaryOp { op: BinOp::VecAdd, lhs: Operand::copy_local(pos), rhs: Operand::copy_local(dp) }, span: sp(0, 1) });
    cb.block_mut(b0).push(Statement::Assign { place: Place::local(rp).deref().field(0), rvalue: Rvalue::Use(Operand::copy_local(npos)), span: sp(0, 1) });
    cb.block_mut(b0).push(Statement::Assign { place: Place::local(life), rvalue: Rvalue::Use(Operand::Copy(Place::local(rp).deref().field(2))), span: sp(0, 1) });
    cb.block_mut(b0).push(Statement::Assign { place: Place::local(nlife), rvalue: Rvalue::BinaryOp { op: BinOp::FSub, lhs: Operand::copy_local(life), rhs: Operand::copy_local(dt) }, span: sp(0, 1) });
    cb.block_mut(b0).push(Statement::Assign { place: Place::local(rp).deref().field(2), rvalue: Rvalue::Use(Operand::copy_local(nlife)), span: sp(0, 1) });
    cb.block_mut(b0).push(Statement::Assign { place: Place::local(alive), rvalue: Rvalue::BinaryOp { op: BinOp::Gt, lhs: Operand::copy_local(nlife), rhs: Operand::Const(ConstValue::F32(0.0)) }, span: sp(0, 1) });
    cb.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(alive), span: sp(0, 1) });
    let cb_id = m.add_function(cb);

    // pair_mut callback: exchange velocities
    let mut pair_cb = Function::new("swap_vel", Type::Unit, sp(0, 1));
    pair_cb.is_no_alloc = true;
    let ra = pair_cb.add_param("a", Type::Ref { mutable: true, inner: Box::new(Type::Struct(pid)) }, true, sp(0, 1));
    let rb = pair_cb.add_param("b", Type::Ref { mutable: true, inner: Box::new(Type::Struct(pid)) }, true, sp(0, 1));
    let va = pair_cb.add_local("va", Type::Vec2, false, sp(0, 1));
    let vb = pair_cb.add_local("vb", Type::Vec2, false, sp(0, 1));
    let b0 = pair_cb.add_block();
    pair_cb.block_mut(b0).push(Statement::Assign { place: Place::local(va), rvalue: Rvalue::Use(Operand::Copy(Place::local(ra).deref().field(1))), span: sp(0, 1) });
    pair_cb.block_mut(b0).push(Statement::Assign { place: Place::local(vb), rvalue: Rvalue::Use(Operand::Copy(Place::local(rb).deref().field(1))), span: sp(0, 1) });
    pair_cb.block_mut(b0).push(Statement::Assign { place: Place::local(ra).deref().field(1), rvalue: Rvalue::Use(Operand::copy_local(vb)), span: sp(0, 1) });
    pair_cb.block_mut(b0).push(Statement::Assign { place: Place::local(rb).deref().field(1), rvalue: Rvalue::Use(Operand::copy_local(va)), span: sp(0, 1) });
    pair_cb.block_mut(b0).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp(0, 1) });
    let pair_id = m.add_function(pair_cb);

    // sim(ticks) -> Particle (returns full struct at index 0 + mutates via TableGetMut!)
    let mut sim = Function::new("sim_particles", Type::Struct(pid), sp(0, 1));
    let ticks = sim.add_param("ticks", Type::I32, false, sp(0, 1));
    let tbl = sim.add_local("tbl", Type::Table(etid), true, sp(0, 1));
    let pt = sim.add_local("pt", Type::Struct(pid), false, sp(0, 1));
    let h0 = sim.add_local("h0", Type::Handle(tid), false, sp(0, 1));
    let h1 = sim.add_local("h1", Type::Handle(tid), false, sp(0, 1));
    let h2 = sim.add_local("h2", Type::Handle(tid), false, sp(0, 1));
    let t = sim.add_local("t", Type::I32, true, sp(0, 1));
    let cond = sim.add_local("cond", Type::Bool, false, sp(0, 1));
    let nt = sim.add_local("nt", Type::I32, false, sp(0, 1));
    let rmut = sim.add_local("rmut", Type::Ref { mutable: true, inner: Box::new(Type::Struct(pid)) }, false, sp(0, 1));
    let res = sim.add_local("res", Type::Struct(pid), false, sp(0, 1));
    let b0 = sim.add_block();
    let bh = sim.add_block();
    let bb = sim.add_block();
    let be = sim.add_block();

    sim.block_mut(b0).push(Statement::Assign {
        place: Place::local(tbl),
        rvalue: Rvalue::TableNew { table_id: tid, capacity: Operand::Const(ConstValue::U32(8)) },
        span: sp(0, 1),
    });
    for (hl, pos, vel, life) in [
        (h0, [0.0, 0.0], [1.0, 2.0], 0.4),
        (h1, [10.0, 20.0], [4.0, -2.0], 10.0),
        (h2, [-4.0, 8.0], [8.0, 6.0], 10.0),
    ] {
        sim.block_mut(b0).push(Statement::Assign {
            place: Place::local(pt),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Struct(pid),
                operands: vec![
                    Operand::Const(ConstValue::Vec2(pos)),
                    Operand::Const(ConstValue::Vec2(vel)),
                    Operand::Const(ConstValue::F32(life)),
                ],
            },
            span: sp(0, 1),
        });
        sim.block_mut(b0).push(Statement::Assign {
            place: Place::local(hl),
            rvalue: Rvalue::TableInsert { table: Place::local(tbl), value: Operand::copy_local(pt) },
            span: sp(0, 1),
        });
    }
    sim.block_mut(b0).push(Statement::TablePairMut {
        table: Place::local(tbl),
        handle_a: Operand::copy_local(h1),
        handle_b: Operand::copy_local(h2),
        callback: pair_id,
        extra_args: vec![],
        span: sp(0, 1),
    });
    sim.block_mut(b0).push(Statement::Assign {
        place: Place::local(t),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::I32(0))),
        span: sp(0, 1),
    });
    sim.block_mut(b0).set_term(Terminator::Goto(bh));
    sim.block_mut(bh).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(t), rhs: Operand::copy_local(ticks) },
        span: sp(0, 1),
    });
    sim.block_mut(bh).set_term(Terminator::Branch {
        cond: Operand::copy_local(cond),
        then_block: bb,
        else_block: be,
        span: sp(0, 1),
    });
    sim.block_mut(bb).push(Statement::TableRetainMut {
        table: Place::local(tbl),
        callback: cb_id,
        extra_args: vec![Operand::Const(ConstValue::F32(0.25))],
        span: sp(0, 1),
    });
    sim.block_mut(bb).push(Statement::Assign {
        place: Place::local(nt),
        rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(t), rhs: Operand::Const(ConstValue::I32(1)) },
        span: sp(0, 1),
    });
    sim.block_mut(bb).push(Statement::Assign {
        place: Place::local(t),
        rvalue: Rvalue::Use(Operand::copy_local(nt)),
        span: sp(0, 1),
    });
    sim.block_mut(bb).set_term(Terminator::Goto(bh));
    // Also exercise TableGetMut writeback before TableGet!
    sim.block_mut(be).push(Statement::Assign {
        place: Place::local(rmut),
        rvalue: Rvalue::TableGetMut { table: Place::local(tbl), handle: Operand::copy_local(h1) },
        span: sp(0, 1),
    });
    sim.block_mut(be).push(Statement::Assign {
        place: Place::local(rmut).deref().field(2),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::F32(77.5))),
        span: sp(0, 1),
    });
    sim.block_mut(be).push(Statement::Assign {
        place: Place::local(res),
        rvalue: Rvalue::TableGet { table: Place::local(tbl), handle: Operand::copy_local(h1) },
        span: sp(0, 1),
    });
    sim.block_mut(be).set_term(Terminator::Return { value: Operand::copy_local(res), span: sp(0, 1) });
    m.add_function(sim);

    // Table trap tests: aliased pair_mut, stale handle after remove, wrong table
    let mut alias = Function::new("alias_trap", Type::Unit, sp(0, 1));
    let tbl = alias.add_local("tbl", Type::Table(etid), true, sp(0, 1));
    let pt = alias.add_local("pt", Type::Struct(pid), false, sp(0, 1));
    let h = alias.add_local("h", Type::Handle(tid), false, sp(0, 1));
    let b0 = alias.add_block();
    alias.block_mut(b0).push(Statement::Assign { place: Place::local(tbl), rvalue: Rvalue::TableNew { table_id: tid, capacity: Operand::Const(ConstValue::U32(2)) }, span: sp(0, 1) });
    alias.block_mut(b0).push(Statement::Assign { place: Place::local(pt), rvalue: Rvalue::Aggregate { kind: AggregateKind::Struct(pid), operands: vec![Operand::Const(ConstValue::Vec2([0.0, 0.0])), Operand::Const(ConstValue::Vec2([0.0, 0.0])), Operand::Const(ConstValue::F32(1.0))] }, span: sp(0, 1) });
    alias.block_mut(b0).push(Statement::Assign { place: Place::local(h), rvalue: Rvalue::TableInsert { table: Place::local(tbl), value: Operand::copy_local(pt) }, span: sp(0, 1) });
    alias.block_mut(b0).push(Statement::TablePairMut { table: Place::local(tbl), handle_a: Operand::copy_local(h), handle_b: Operand::copy_local(h), callback: pair_id, extra_args: vec![], span: sp(0, 1) });
    alias.block_mut(b0).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp(0, 1) });
    m.add_function(alias);

    let mut stale = Function::new("stale_trap", Type::Struct(pid), sp(0, 1));
    let tbl = stale.add_local("tbl", Type::Table(etid), true, sp(0, 1));
    let pt = stale.add_local("pt", Type::Struct(pid), false, sp(0, 1));
    let h = stale.add_local("h", Type::Handle(tid), false, sp(0, 1));
    let rm = stale.add_local("rm", Type::Bool, false, sp(0, 1));
    let out = stale.add_local("out", Type::Struct(pid), false, sp(0, 1));
    let b0 = stale.add_block();
    stale.block_mut(b0).push(Statement::Assign { place: Place::local(tbl), rvalue: Rvalue::TableNew { table_id: tid, capacity: Operand::Const(ConstValue::U32(2)) }, span: sp(0, 1) });
    stale.block_mut(b0).push(Statement::Assign { place: Place::local(pt), rvalue: Rvalue::Aggregate { kind: AggregateKind::Struct(pid), operands: vec![Operand::Const(ConstValue::Vec2([1.0, 2.0])), Operand::Const(ConstValue::Vec2([3.0, 4.0])), Operand::Const(ConstValue::F32(1.0))] }, span: sp(0, 1) });
    stale.block_mut(b0).push(Statement::Assign { place: Place::local(h), rvalue: Rvalue::TableInsert { table: Place::local(tbl), value: Operand::copy_local(pt) }, span: sp(0, 1) });
    stale.block_mut(b0).push(Statement::TableRemove { table: Place::local(tbl), handle: Operand::copy_local(h), dst: Some(Place::local(rm)), span: sp(0, 1) });
    stale.block_mut(b0).push(Statement::Assign { place: Place::local(out), rvalue: Rvalue::TableGet { table: Place::local(tbl), handle: Operand::copy_local(h) }, span: sp(0, 1) });
    stale.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp(0, 1) });
    m.add_function(stale);

    let mut wrong = Function::new("wrong_table_trap", Type::Unit, sp(0, 1));
    let t1 = wrong.add_local("t1", Type::Table(etid), true, sp(0, 1));
    let t2 = wrong.add_local("t2", Type::Table(etid), true, sp(0, 1));
    let pt = wrong.add_local("pt", Type::Struct(pid), false, sp(0, 1));
    let h1 = wrong.add_local("h1", Type::Handle(tid), false, sp(0, 1));
    let b0 = wrong.add_block();
    wrong.block_mut(b0).push(Statement::Assign { place: Place::local(t1), rvalue: Rvalue::TableNew { table_id: tid, capacity: Operand::Const(ConstValue::U32(2)) }, span: sp(0, 1) });
    wrong.block_mut(b0).push(Statement::Assign { place: Place::local(t2), rvalue: Rvalue::TableNew { table_id: tid2, capacity: Operand::Const(ConstValue::U32(2)) }, span: sp(0, 1) });
    wrong.block_mut(b0).push(Statement::Assign { place: Place::local(pt), rvalue: Rvalue::Aggregate { kind: AggregateKind::Struct(pid), operands: vec![Operand::Const(ConstValue::Vec2([0.0, 0.0])), Operand::Const(ConstValue::Vec2([0.0, 0.0])), Operand::Const(ConstValue::F32(1.0))] }, span: sp(0, 1) });
    wrong.block_mut(b0).push(Statement::Assign { place: Place::local(h1), rvalue: Rvalue::TableInsert { table: Place::local(t1), value: Operand::copy_local(pt) }, span: sp(0, 1) });
    wrong.block_mut(b0).push(Statement::TableSet { table: Place::local(t2), handle: Operand::copy_local(h1), value: Operand::copy_local(pt), span: sp(0, 1) });
    wrong.block_mut(b0).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp(0, 1) });
    m.add_function(wrong);

    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).unwrap();
    assert_diff(&m, &mut jit, "sim_particles", vec![Value::I32(4)]);
    assert_trap_code(&mut jit, &m, "alias_trap", vec![], TrapCode::AliasedPairMut);
    assert_trap_code(&mut jit, &m, "stale_trap", vec![], TrapCode::StaleHandle);
    assert_trap_code(&mut jit, &m, "wrong_table_trap", vec![], TrapCode::WrongTable);
}

#[test]
fn diff_globals_alloc_caps_and_assert() {
    let mut m = Module::new("host_bridge");
    let g_acc = m.add_global(GlobalDef {
        id: GlobalId(0),
        name: "acc".into(),
        ty: Type::I32,
        init: ConstValue::I32(10),
        is_param: false,
        is_mut: true,
        span: sp(0, 1),
    });
    let cfg_id = m.add_struct(StructDef {
        id: StructId(0),
        name: "Cfg".into(),
        fields: vec![FieldDef {
            name: "seed".into(),
            ty: Type::I32,
            span: sp(0, 1),
            default_value: Some(ConstValue::I32(42)),
        }],
        is_copy: true,
        is_world: false,
        span: sp(0, 1),
    });

    let mut f = Function::new("tick_with_cap", Type::I32, sp(0, 1));
    f.needs = CapabilitySet::from_names(["Clock"]);
    let delta = f.add_local("delta", Type::I32, false, sp(0, 1));
    let cur = f.add_local("cur", Type::I32, false, sp(0, 1));
    let next = f.add_local("next", Type::I32, false, sp(0, 1));
    let heap = f.add_local("heap", Type::Ref { mutable: true, inner: Box::new(Type::Struct(cfg_id)) }, false, sp(0, 1));
    let seed = f.add_local("seed", Type::I32, false, sp(0, 1));
    let out = f.add_local("out", Type::I32, false, sp(0, 1));
    let ok = f.add_local("ok", Type::Bool, false, sp(0, 1));
    let b0 = f.add_block();
    f.block_mut(b0).push(Statement::CapabilityCall {
        cap: "Clock".into(),
        method: "step".into(),
        args: vec![Operand::Const(ConstValue::I32(5))],
        dst: Some(Place::local(delta)),
        span: sp(0, 1),
    });
    f.block_mut(b0).push(Statement::Assign { place: Place::local(cur), rvalue: Rvalue::ReadGlobal(g_acc), span: sp(0, 1) });
    f.block_mut(b0).push(Statement::Assign { place: Place::local(next), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(cur), rhs: Operand::copy_local(delta) }, span: sp(0, 1) });
    f.block_mut(b0).push(Statement::WriteGlobal { global: g_acc, value: Operand::copy_local(next), span: sp(0, 1) });
    f.block_mut(b0).push(Statement::Assign { place: Place::local(heap), rvalue: Rvalue::Alloc { ty: Type::Struct(cfg_id), count: Operand::Const(ConstValue::U32(1)) }, span: sp(0, 1) });
    f.block_mut(b0).push(Statement::Assign { place: Place::local(seed), rvalue: Rvalue::Use(Operand::Copy(Place::local(heap).deref().field(0))), span: sp(0, 1) });
    f.block_mut(b0).push(Statement::Assign { place: Place::local(out), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(next), rhs: Operand::copy_local(seed) }, span: sp(0, 1) });
    f.block_mut(b0).push(Statement::Assign { place: Place::local(ok), rvalue: Rvalue::BinaryOp { op: BinOp::Gt, lhs: Operand::copy_local(out), rhs: Operand::Const(ConstValue::I32(0)) }, span: sp(0, 1) });
    f.block_mut(b0).push(Statement::Assert { cond: Operand::copy_local(ok), code: TrapCode::AssertFailed, span: sp(0, 1) });
    f.block_mut(b0).push(Statement::Drop { place: Place::local(heap), span: sp(0, 1) });
    f.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp(0, 1) });
    m.add_function(f);

    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).unwrap();
    let mut vm = Vm::new(&m);

    // Missing capability traps identically
    assert_diff(&m, &mut jit, "tick_with_cap", vec![]);

    let mut vm_caps = ScriptedCapabilities::new();
    let mut jit_caps = ScriptedCapabilities::new();
    vm_caps.push_response("Clock", "step", Value::I32(7));
    jit_caps.push_response("Clock", "step", Value::I32(7));
    assert_diff_with_caps(&mut vm, &mut jit, "tick_with_cap", vec![], &mut vm_caps, &mut jit_caps);
    assert_eq!(vm_caps.log, jit_caps.log);
    assert_eq!(jit.read_global(g_acc), Some(Value::I32(17)));
    assert_eq!(jit.alloc_count(), 1);
    assert_eq!(jit.free_count(), 1);
    assert_eq!(jit.drop_count(), 1);
}

#[test]
fn live_hot_swap_latency_state_preservation_and_rollback() {
    let mut m = Module::new("live_dev");
    let g_state = m.add_global(GlobalDef {
        id: GlobalId(0),
        name: "state".into(),
        ty: Type::I32,
        init: ConstValue::I32(100),
        is_param: false,
        is_mut: true,
        span: sp(0, 1),
    });

    let make_helper = |mul_factor: i32| {
        let mut h = Function::new("delta_fn", Type::I32, sp(0, 1));
        h.is_pub = true;
        h.is_no_alloc = true;
        let x = h.add_param("x", Type::I32, false, sp(0, 1));
        let r = h.add_local("r", Type::I32, false, sp(0, 1));
        let b0 = h.add_block();
        h.block_mut(b0).push(Statement::Assign {
            place: Place::local(r),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::CheckedMul,
                lhs: Operand::copy_local(x),
                rhs: Operand::Const(ConstValue::I32(mul_factor)),
            },
            span: sp(0, 1),
        });
        h.block_mut(b0).set_term(Terminator::Return {
            value: Operand::copy_local(r),
            span: sp(0, 1),
        });
        h
    };

    let helper_id = m.add_function(make_helper(2));

    let mut step = Function::new("step", Type::I32, sp(0, 1));
    step.is_pub = true;
    let x = step.add_param("x", Type::I32, false, sp(0, 1));
    let d = step.add_local("d", Type::I32, false, sp(0, 1));
    let cur = step.add_local("cur", Type::I32, false, sp(0, 1));
    let nxt = step.add_local("nxt", Type::I32, false, sp(0, 1));
    let b0 = step.add_block();
    let b1 = step.add_block();
    step.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(helper_id),
        args: vec![Operand::copy_local(x)],
        dst: Some(Place::local(d)),
        next: b1,
        span: sp(0, 1),
    });
    step.block_mut(b1).push(Statement::Assign { place: Place::local(cur), rvalue: Rvalue::ReadGlobal(g_state), span: sp(0, 1) });
    step.block_mut(b1).push(Statement::Assign { place: Place::local(nxt), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(cur), rhs: Operand::copy_local(d) }, span: sp(0, 1) });
    step.block_mut(b1).push(Statement::WriteGlobal { global: g_state, value: Operand::copy_local(nxt), span: sp(0, 1) });
    step.block_mut(b1).set_term(Terminator::Return { value: Operand::copy_local(nxt), span: sp(0, 1) });
    m.add_function(step);

    let mut jit = LiveSession::new(m, JitOptions {
        verify_mode: VerifyMode::Full,
        ..Default::default()
    })
    .unwrap();

    // Advance live state before swapping.
    assert_eq!(jit.call_by_name("step", vec![Value::I32(5)]).unwrap(), Value::I32(110));
    assert_eq!(jit.generation(), 0);

    // Warm up one swap, then benchmark 10 consecutive warm single-function hot-swaps.
    let mut warm_fn = make_helper(3);
    warm_fn.id = helper_id;
    let warm_report = jit.hot_swap_function(warm_fn).unwrap();
    assert_eq!(warm_report.generation, 1);
    assert_eq!(jit.call_by_name("step", vec![Value::I32(5)]).unwrap(), Value::I32(125));

    let mut probe = support::Probe::new();
    let mut reports = Vec::with_capacity(10);
    let mut latencies = Vec::with_capacity(10);
    let mut expected_state = 125i32;
    for factor in 4..=13 {
        let mut cand = make_helper(factor);
        cand.id = helper_id;
        let start = probe.read();
        let report = jit.hot_swap_function(cand).unwrap();
        let scheduling = probe.between(start);
        latencies.push(report.total_time);
        reports.push((report, scheduling));
        expected_state += 5 * factor;
        assert_eq!(
            jit.call_by_name("step", vec![Value::I32(5)]).unwrap(),
            Value::I32(expected_state)
        );
    }
    latencies.sort();
    let min_ms = latencies[0].as_secs_f64() * 1000.0;
    let med_ms = latencies[latencies.len() / 2].as_secs_f64() * 1000.0;
    let max_ms = latencies[latencies.len() - 1].as_secs_f64() * 1000.0;
    eprintln!(
        "warm single-fn hot-swap latency (n={}): min={:.3}ms median={:.3}ms max={:.3}ms",
        latencies.len(),
        min_ms,
        med_ms,
        max_ms
    );

    let gen_before = jit.generation();

    // 1. Transactional reject: signature mismatch
    let mut bad_sig = Function::new("delta_fn", Type::I64, sp(0, 1));
    bad_sig.id = helper_id;
    bad_sig.add_param("x", Type::I32, false, sp(0, 1));
    let bb = bad_sig.add_block();
    bad_sig.block_mut(bb).set_term(Terminator::Return { value: Operand::Const(ConstValue::I64(0)), span: sp(0, 1) });
    assert!(matches!(jit.hot_swap_function(bad_sig), Err(CraneliftError::SignatureMismatch { .. })));

    // 2. Transactional reject: MIR type error (returns Bool where I32 required)
    let mut bad_mir = Function::new("delta_fn", Type::I32, sp(0, 1));
    bad_mir.id = helper_id;
    bad_mir.add_param("x", Type::I32, false, sp(0, 1));
    let bb = bad_mir.add_block();
    bad_mir.block_mut(bb).set_term(Terminator::Return { value: Operand::Const(ConstValue::Bool(true)), span: sp(0, 1) });
    assert!(matches!(jit.hot_swap_function(bad_mir), Err(CraneliftError::Verify(_))));

    // 3. Transactional reject: unknown function name
    let missing = make_helper(99);
    assert!(matches!(jit.hot_swap_by_name("no_such_fn", missing), Err(CraneliftError::FunctionNotFound(_))));

    // State, generation, and active code remain completely intact after rejected swaps.
    assert_eq!(jit.generation(), gen_before);
    assert_eq!(jit.read_global(g_state), Some(Value::I32(expected_state)));
    expected_state += 5 * 13;
    assert_eq!(
        jit.call_by_name("step", vec![Value::I32(5)]).unwrap(),
        Value::I32(expected_state)
    );

    // Check every sample after testing rollback, even on a missed deadline.
    for (report, scheduling) in &reports {
        support::report_swap(report, *scheduling);
    }
    let worst = latencies.last().copied().unwrap();
    assert!(worst < Duration::from_millis(20), "warm hot-swap exceeded 20 ms budget: {worst:?}");
}

#[test]
fn diff_table_ops_extended_and_callback_hot_swap() {
    let mut m = Module::new("table_ext");
    let item_id = m.add_struct(StructDef {
        id: StructId(0),
        name: "Item".into(),
        fields: vec![FieldDef {
            name: "v".into(),
            ty: Type::I32,
            span: sp(0, 1),
            default_value: None,
        }],
        is_copy: true,
        is_world: false,
        span: sp(0, 1),
    });
    let etid = m.add_table_type("Item", Type::Struct(item_id));
    let tid = m.add_table("items", etid);

    // retain callback factory: add `delta` to item.v, keep if item.v > 0
    let make_retain = |delta: i32| {
        let mut cb = Function::new("retain_cb", Type::Bool, sp(0, 1));
        cb.is_no_alloc = true;
        let p = cb.add_param("p", Type::Ref { mutable: true, inner: Box::new(Type::Struct(item_id)) }, true, sp(0, 1));
        let cur = cb.add_local("cur", Type::I32, false, sp(0, 1));
        let nxt = cb.add_local("nxt", Type::I32, false, sp(0, 1));
        let keep = cb.add_local("keep", Type::Bool, false, sp(0, 1));
        let b0 = cb.add_block();
        cb.block_mut(b0).push(Statement::Assign { place: Place::local(cur), rvalue: Rvalue::Use(Operand::Copy(Place::local(p).deref().field(0))), span: sp(0, 1) });
        cb.block_mut(b0).push(Statement::Assign { place: Place::local(nxt), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(cur), rhs: Operand::Const(ConstValue::I32(delta)) }, span: sp(0, 1) });
        cb.block_mut(b0).push(Statement::Assign { place: Place::local(p).deref().field(0), rvalue: Rvalue::Use(Operand::copy_local(nxt)), span: sp(0, 1) });
        cb.block_mut(b0).push(Statement::Assign { place: Place::local(keep), rvalue: Rvalue::BinaryOp { op: BinOp::Gt, lhs: Operand::copy_local(nxt), rhs: Operand::Const(ConstValue::I32(0)) }, span: sp(0, 1) });
        cb.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(keep), span: sp(0, 1) });
        cb
    };
    let retain_id = m.add_function(make_retain(1));

    // for_each_pair_mut callback: a.v += 1; b.v += 2
    let mut fep = Function::new("pair_all_cb", Type::Unit, sp(0, 1));
    fep.is_no_alloc = true;
    let pa = fep.add_param("a", Type::Ref { mutable: true, inner: Box::new(Type::Struct(item_id)) }, true, sp(0, 1));
    let pb = fep.add_param("b", Type::Ref { mutable: true, inner: Box::new(Type::Struct(item_id)) }, true, sp(0, 1));
    let av = fep.add_local("av", Type::I32, false, sp(0, 1));
    let bv = fep.add_local("bv", Type::I32, false, sp(0, 1));
    let b0 = fep.add_block();
    fep.block_mut(b0).push(Statement::Assign { place: Place::local(av), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::Copy(Place::local(pa).deref().field(0)), rhs: Operand::Const(ConstValue::I32(1)) }, span: sp(0, 1) });
    fep.block_mut(b0).push(Statement::Assign { place: Place::local(pa).deref().field(0), rvalue: Rvalue::Use(Operand::copy_local(av)), span: sp(0, 1) });
    fep.block_mut(b0).push(Statement::Assign { place: Place::local(bv), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::Copy(Place::local(pb).deref().field(0)), rhs: Operand::Const(ConstValue::I32(2)) }, span: sp(0, 1) });
    fep.block_mut(b0).push(Statement::Assign { place: Place::local(pb).deref().field(0), rvalue: Rvalue::Use(Operand::copy_local(bv)), span: sp(0, 1) });
    fep.block_mut(b0).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp(0, 1) });
    let fep_id = m.add_function(fep);

    // exercise reserve, insert, swap_remove, handle_at, set_at, for_each_pair_mut, TableGetMut + TableSet coherence, retain_mut
    let mut run = Function::new("run_table_ext", Type::Tuple(vec![Type::U32, Type::I32, Type::I32, Type::Bool]), sp(0, 1));
    let tbl = run.add_local("tbl", Type::Table(etid), true, sp(0, 1));
    let it = run.add_local("it", Type::Struct(item_id), false, sp(0, 1));
    let h0 = run.add_local("h0", Type::Handle(tid), false, sp(0, 1));
    let h1 = run.add_local("h1", Type::Handle(tid), false, sp(0, 1));
    let h2 = run.add_local("h2", Type::Handle(tid), false, sp(0, 1));
    let h_at = run.add_local("h_at", Type::Handle(tid), false, sp(0, 1));
    let rmut = run.add_local("rmut", Type::Ref { mutable: true, inner: Box::new(Type::Struct(item_id)) }, false, sp(0, 1));
    let rm_ok = run.add_local("rm_ok", Type::Bool, false, sp(0, 1));
    let len = run.add_local("len", Type::U32, false, sp(0, 1));
    let g0 = run.add_local("g0", Type::Struct(item_id), false, sp(0, 1));
    let g1 = run.add_local("g1", Type::Struct(item_id), false, sp(0, 1));
    let out = run.add_local("out", Type::Tuple(vec![Type::U32, Type::I32, Type::I32, Type::Bool]), false, sp(0, 1));
    let b0 = run.add_block();

    run.block_mut(b0).push(Statement::Assign { place: Place::local(tbl), rvalue: Rvalue::TableNew { table_id: tid, capacity: Operand::Const(ConstValue::U32(0)) }, span: sp(0, 1) });
    run.block_mut(b0).push(Statement::TableReserve { table: Place::local(tbl), additional: Operand::Const(ConstValue::U32(4)), span: sp(0, 1) });
    for (hl, v) in [(h0, 10), (h1, 20), (h2, 30)] {
        run.block_mut(b0).push(Statement::Assign { place: Place::local(it), rvalue: Rvalue::Aggregate { kind: AggregateKind::Struct(item_id), operands: vec![Operand::Const(ConstValue::I32(v))] }, span: sp(0, 1) });
        run.block_mut(b0).push(Statement::Assign { place: Place::local(hl), rvalue: Rvalue::TableInsert { table: Place::local(tbl), value: Operand::copy_local(it) }, span: sp(0, 1) });
    }
    // Mutate h0 via TableGetMut, then explicitly overwrite h0 with TableSet (coherence regression!)
    run.block_mut(b0).push(Statement::Assign { place: Place::local(rmut), rvalue: Rvalue::TableGetMut { table: Place::local(tbl), handle: Operand::copy_local(h0) }, span: sp(0, 1) });
    run.block_mut(b0).push(Statement::Assign { place: Place::local(rmut).deref().field(0), rvalue: Rvalue::Use(Operand::Const(ConstValue::I32(999))), span: sp(0, 1) });
    run.block_mut(b0).push(Statement::Assign { place: Place::local(it), rvalue: Rvalue::Aggregate { kind: AggregateKind::Struct(item_id), operands: vec![Operand::Const(ConstValue::I32(5))] }, span: sp(0, 1) });
    run.block_mut(b0).push(Statement::TableSet { table: Place::local(tbl), handle: Operand::copy_local(h0), value: Operand::copy_local(it), span: sp(0, 1) });
    // swap_remove middle element (h1 -> replaced by h2)
    run.block_mut(b0).push(Statement::TableSwapRemove { table: Place::local(tbl), handle: Operand::copy_local(h1), dst: Some(Place::local(rm_ok)), span: sp(0, 1) });
    run.block_mut(b0).push(Statement::Assign { place: Place::local(h_at), rvalue: Rvalue::TableHandleAt { table: Place::local(tbl), dense_index: Operand::Const(ConstValue::U32(1)) }, span: sp(0, 1) });
    run.block_mut(b0).push(Statement::Assign { place: Place::local(it), rvalue: Rvalue::Aggregate { kind: AggregateKind::Struct(item_id), operands: vec![Operand::Const(ConstValue::I32(40))] }, span: sp(0, 1) });
    run.block_mut(b0).push(Statement::TableSetAt { table: Place::local(tbl), dense_index: Operand::Const(ConstValue::U32(1)), value: Operand::copy_local(it), span: sp(0, 1) });
    run.block_mut(b0).push(Statement::TableForEachPairMut { table: Place::local(tbl), callback: fep_id, extra_args: vec![], span: sp(0, 1) });
    run.block_mut(b0).push(Statement::TableRetainMut { table: Place::local(tbl), callback: retain_id, extra_args: vec![], span: sp(0, 1) });
    run.block_mut(b0).push(Statement::Assign { place: Place::local(len), rvalue: Rvalue::Len(Place::local(tbl)), span: sp(0, 1) });
    run.block_mut(b0).push(Statement::Assign { place: Place::local(g0), rvalue: Rvalue::TableGet { table: Place::local(tbl), handle: Operand::copy_local(h0) }, span: sp(0, 1) });
    run.block_mut(b0).push(Statement::Assign { place: Place::local(g1), rvalue: Rvalue::TableGet { table: Place::local(tbl), handle: Operand::copy_local(h_at) }, span: sp(0, 1) });
    run.block_mut(b0).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Tuple,
            operands: vec![
                Operand::copy_local(len),
                Operand::Copy(Place::local(g0).field(0)),
                Operand::Copy(Place::local(g1).field(0)),
                Operand::copy_local(rm_ok),
            ],
        },
        span: sp(0, 1),
    });
    run.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp(0, 1) });
    m.add_function(run);

    let mut jit = LiveSession::new(m.clone(), JitOptions {
        verify_mode: VerifyMode::Full,
        ..Default::default()
    })
    .unwrap();
    assert_diff(&m, &mut jit, "run_table_ext", vec![]);

    // Hot-swap the TableRetainMut callback (`+1` -> `+100`) and verify immediately!
    let mut new_cb = make_retain(100);
    new_cb.id = retain_id;
    let mut probe = support::Probe::new();
    let start = probe.read();
    let rep = jit.hot_swap_function(new_cb).unwrap();
    let scheduling = probe.between(start);
    let after = jit.call_by_name("run_table_ext", vec![]).unwrap();
    // h0: 5 + 1 (pair) + 100 (swapped retain) = 106; h2(at 1): 40 + 2 (pair) + 100 (swapped retain) = 142
    assert_eq!(after, Value::Tuple(vec![Value::U32(2), Value::I32(106), Value::I32(142), Value::Bool(true)]));

    // Transactional reject under VerifyMode::Full: @no_alloc violation in candidate callback!
    let mut bad_no_alloc = Function::new("retain_cb", Type::Bool, sp(0, 1));
    bad_no_alloc.id = retain_id;
    bad_no_alloc.is_no_alloc = true;
    bad_no_alloc.add_param("p", Type::Ref { mutable: true, inner: Box::new(Type::Struct(item_id)) }, true, sp(0, 1));
    let _tmp_alloc = bad_no_alloc.add_local("a", Type::Ref { mutable: true, inner: Box::new(Type::I32) }, false, sp(0, 1));
    let bb = bad_no_alloc.add_block();
    bad_no_alloc.block_mut(bb).push(Statement::Assign {
        place: Place::local(_tmp_alloc),
        rvalue: Rvalue::Alloc { ty: Type::I32, count: Operand::Const(ConstValue::U32(1)) },
        span: sp(0, 1),
    });
    bad_no_alloc.block_mut(bb).set_term(Terminator::Return { value: Operand::Const(ConstValue::Bool(true)), span: sp(0, 1) });
    assert!(matches!(jit.hot_swap_function(bad_no_alloc), Err(CraneliftError::Verify(_))));
    assert_eq!(jit.call_by_name("run_table_ext", vec![]).unwrap(), after);
    support::report_swap(&rep, scheduling);
    if std::env::var_os("SLIME_ENFORCE_TIMING").as_deref() != Some("0".as_ref()) {
        assert!(rep.total_time < Duration::from_millis(20), "callback swap too slow: {:?}", rep.total_time);
    }
}

#[test]
fn diff_host_table_arg_nested_struct_and_aligned_alloc() {
    let mut m = Module::new("host_tbl_reg");
    let row_id = m.add_struct(StructDef {
        id: StructId(0),
        name: "Row".into(),
        fields: vec![
            FieldDef { name: "x".into(), ty: Type::F64, span: sp(0, 1), default_value: Some(ConstValue::F64(1.5)) },
            FieldDef { name: "n".into(), ty: Type::I32, span: sp(0, 1), default_value: Some(ConstValue::I32(3)) },
        ],
        is_copy: true,
        is_world: false,
        span: sp(0, 1),
    });
    let etid = m.add_table_type("Row", Type::Struct(row_id));
    let tid = m.add_table("rows", etid);
    let wrap_id = m.add_struct(StructDef {
        id: StructId(1),
        name: "Wrap".into(),
        fields: vec![
            FieldDef { name: "tbl".into(), ty: Type::Table(etid), span: sp(0, 1), default_value: None },
            FieldDef { name: "bias".into(), ty: Type::I32, span: sp(0, 1), default_value: None },
        ],
        is_copy: false,
        is_world: false,
        span: sp(0, 1),
    });

    // host_direct(tbl: table<Row>) -> i32: insert one row, read back row 0.n + len
    let mut hd = Function::new("host_direct", Type::I32, sp(0, 1));
    let pt = hd.add_param("tbl", Type::Table(etid), true, sp(0, 1));
    let r = hd.add_local("r", Type::Struct(row_id), false, sp(0, 1));
    let h = hd.add_local("h", Type::Handle(tid), false, sp(0, 1));
    let g = hd.add_local("g", Type::Struct(row_id), false, sp(0, 1));
    let len = hd.add_local("len", Type::U32, false, sp(0, 1));
    let li = hd.add_local("li", Type::I32, false, sp(0, 1));
    let out = hd.add_local("out", Type::I32, false, sp(0, 1));
    let b0 = hd.add_block();
    hd.block_mut(b0).push(Statement::Assign {
        place: Place::local(r),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Struct(row_id),
            operands: vec![Operand::Const(ConstValue::F64(9.25)), Operand::Const(ConstValue::I32(11))],
        },
        span: sp(0, 1),
    });
    hd.block_mut(b0).push(Statement::Assign { place: Place::local(h), rvalue: Rvalue::TableInsert { table: Place::local(pt), value: Operand::copy_local(r) }, span: sp(0, 1) });
    hd.block_mut(b0).push(Statement::Assign { place: Place::local(g), rvalue: Rvalue::TableGet { table: Place::local(pt), handle: Operand::copy_local(h) }, span: sp(0, 1) });
    hd.block_mut(b0).push(Statement::Assign { place: Place::local(len), rvalue: Rvalue::TableLen { table: Place::local(pt) }, span: sp(0, 1) });
    hd.block_mut(b0).push(Statement::Assign { place: Place::local(li), rvalue: Rvalue::Cast { kind: CastKind::U32ToI32Checked, operand: Operand::copy_local(len) }, span: sp(0, 1) });
    hd.block_mut(b0).push(Statement::Assign { place: Place::local(out), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::Copy(Place::local(g).field(1)), rhs: Operand::copy_local(li) }, span: sp(0, 1) });
    hd.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp(0, 1) });
    m.add_function(hd);

    // host_nested(w: Wrap) -> i32: read row 0.n + bias, then drop nested w.tbl explicitly
    let mut hn = Function::new("host_nested", Type::I32, sp(0, 1));
    let pw = hn.add_param("w", Type::Struct(wrap_id), true, sp(0, 1));
    let row = hn.add_local("row", Type::Struct(row_id), false, sp(0, 1));
    let out = hn.add_local("out", Type::I32, false, sp(0, 1));
    let b0 = hn.add_block();
    hn.block_mut(b0).push(Statement::Assign { place: Place::local(row), rvalue: Rvalue::TableGetAt { table: Place::local(pw).field(0), dense_index: Operand::Const(ConstValue::U32(0)) }, span: sp(0, 1) });
    hn.block_mut(b0).push(Statement::Assign { place: Place::local(out), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::Copy(Place::local(row).field(1)), rhs: Operand::Copy(Place::local(pw).field(1)) }, span: sp(0, 1) });
    hn.block_mut(b0).push(Statement::Drop { place: Place::local(pw).field(0), span: sp(0, 1) });
    hn.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp(0, 1) });
    m.add_function(hn);

    // aligned_heap_f64() -> f64: allocates Row on heap (8-byte aligned f64 field) and reads/writes it
    let mut ah = Function::new("aligned_heap_f64", Type::F64, sp(0, 1));
    let p = ah.add_local("p", Type::Ref { mutable: true, inner: Box::new(Type::Struct(row_id)) }, false, sp(0, 1));
    let cur = ah.add_local("cur", Type::F64, false, sp(0, 1));
    let nxt = ah.add_local("nxt", Type::F64, false, sp(0, 1));
    let b0 = ah.add_block();
    ah.block_mut(b0).push(Statement::Assign { place: Place::local(p), rvalue: Rvalue::Alloc { ty: Type::Struct(row_id), count: Operand::Const(ConstValue::U32(1)) }, span: sp(0, 1) });
    ah.block_mut(b0).push(Statement::Assign { place: Place::local(cur), rvalue: Rvalue::Use(Operand::Copy(Place::local(p).deref().field(0))), span: sp(0, 1) });
    ah.block_mut(b0).push(Statement::Assign { place: Place::local(nxt), rvalue: Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(cur), rhs: Operand::Const(ConstValue::F64(4.25)) }, span: sp(0, 1) });
    ah.block_mut(b0).push(Statement::Assign { place: Place::local(p).deref().field(0), rvalue: Rvalue::Use(Operand::copy_local(nxt)), span: sp(0, 1) });
    ah.block_mut(b0).push(Statement::Drop { place: Place::local(p), span: sp(0, 1) });
    ah.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(nxt), span: sp(0, 1) });
    m.add_function(ah);

    let mut tbl = slime_vm::TableInstance::new(tid.0, Some(row_id), m.soa_columns_for(&Type::Struct(row_id)), 4);
    let _ = tbl.insert(Value::Struct { id: row_id, fields: vec![Value::F64(2.5), Value::I32(20)] }).unwrap();

    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).unwrap();
    assert_diff(&m, &mut jit, "host_direct", vec![Value::Table(tbl.clone())]);
    assert_diff(
        &m,
        &mut jit,
        "host_nested",
        vec![Value::Struct {
            id: wrap_id,
            fields: vec![Value::Table(tbl), Value::I32(7)],
        }],
    );
    assert_eq!(jit.drop_count(), 1);
    assert_eq!(jit.free_count(), 1);
    assert_diff(&m, &mut jit, "aligned_heap_f64", vec![]);
    assert_eq!(jit.drop_count(), 2);
}

#[test]
fn diff_callback_trap_preserves_inner_span_and_depth_span() {
    let mut m = Module::new("span_reg");
    let etid = m.add_table_type("I32", Type::I32);
    let tid = m.add_table("nums", etid);

    let inner_span = sp(111, 222);
    let outer_span = sp(333, 444);
    let fn_span = sp(55, 66);

    let mut cb = Function::new("trap_cb", Type::Bool, fn_span);
    let _p = cb.add_param("p", Type::Ref { mutable: true, inner: Box::new(Type::I32) }, true, sp(0, 1));
    let _tmp = cb.add_local("t", Type::I32, false, sp(0, 1));
    let b0 = cb.add_block();
    cb.block_mut(b0).push(Statement::Assign {
        place: Place::local(_tmp),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::Const(ConstValue::I32(i32::MAX)),
            rhs: Operand::Const(ConstValue::I32(1)),
        },
        span: inner_span,
    });
    cb.block_mut(b0).set_term(Terminator::Return { value: Operand::Const(ConstValue::Bool(true)), span: inner_span });
    let cb_id = m.add_function(cb);

    let mut caller = Function::new("run_retain", Type::Unit, sp(1, 2));
    let tbl = caller.add_local("tbl", Type::Table(etid), true, sp(0, 1));
    let _h = caller.add_local("h", Type::Handle(tid), false, sp(0, 1));
    let b0 = caller.add_block();
    caller.block_mut(b0).push(Statement::Assign { place: Place::local(tbl), rvalue: Rvalue::TableNew { table_id: tid, capacity: Operand::Const(ConstValue::U32(2)) }, span: sp(0, 1) });
    caller.block_mut(b0).push(Statement::Assign { place: Place::local(_h), rvalue: Rvalue::TableInsert { table: Place::local(tbl), value: Operand::Const(ConstValue::I32(1)) }, span: sp(0, 1) });
    caller.block_mut(b0).push(Statement::TableRetainMut { table: Place::local(tbl), callback: cb_id, extra_args: vec![], span: outer_span });
    caller.block_mut(b0).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp(0, 1) });
    m.add_function(caller);

    let mut rec = Function::new("recurse", Type::Unit, fn_span);
    let b0 = rec.add_block();
    let b1 = rec.add_block();
    rec.block_mut(b0).set_term(Terminator::Call { callee: Operand::FuncRef(FuncId(2)), args: vec![], dst: None, next: b1, span: sp(7, 8) });
    rec.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp(7, 8) });
    m.add_function(rec);

    let mut jit = LiveSession::new(m, JitOptions { max_call_depth: 8, ..Default::default() }).unwrap();
    match jit.call_by_name("run_retain", vec![]) {
        Err(CraneliftError::Trap { code, span, .. }) => {
            assert_eq!(code, TrapCode::IntegerOverflow);
            assert_eq!(span, inner_span, "outer retain_mut overwrote inner callback trap span!");
        }
        other => panic!("expected IntegerOverflow trap, got {:?}", other),
    }
    match jit.call_by_name("recurse", vec![]) {
        Err(CraneliftError::Trap { code, span, .. }) => {
            assert_eq!(code, TrapCode::OutOfMemory);
            assert_eq!(span, fn_span, "max_call_depth trap must record function span!");
        }
        other => panic!("expected OutOfMemory trap, got {:?}", other),
    }
}

#[test]
fn diff_struct_containing_enum_containing_table_move_and_drop() {
    let mut m = Module::new("nested_enum_tbl_drop");
    let etid = m.add_table_type("I32", Type::I32);
    let tid = m.add_table("nums", etid);
    let maybe_id = m.add_enum(EnumDef {
        id: EnumId(0),
        name: "MaybeTbl".into(),
        variants: vec![
            VariantDef { name: "Empty".into(), payload: vec![], span: sp(0, 1) },
            VariantDef { name: "Full".into(), payload: vec![Type::Table(etid)], span: sp(0, 1) },
        ],
        is_copy: false,
        span: sp(0, 1),
    });
    let holder_id = m.add_struct(StructDef {
        id: StructId(0),
        name: "Holder".into(),
        fields: vec![
            FieldDef { name: "inner".into(), ty: Type::Enum(maybe_id), span: sp(0, 1), default_value: None },
            FieldDef { name: "bias".into(), ty: Type::I32, span: sp(0, 1), default_value: None },
        ],
        is_copy: false,
        is_world: false,
        span: sp(0, 1),
    });

    // Build Holder{Full(tbl), 9}, move Holder into h2, drop moved-from h1 (must be no-op),
    // read row 0 + bias from h2, drop h2 (must drop exactly once), also test Tuple([Empty]) drop.
    let mut f = Function::new("move_and_drop_nested", Type::I32, sp(0, 1));
    let tbl = f.add_local("tbl", Type::Table(etid), true, sp(0, 1));
    let _h = f.add_local("h", Type::Handle(tid), false, sp(0, 1));
    let en = f.add_local("en", Type::Enum(maybe_id), true, sp(0, 1));
    let h1 = f.add_local("h1", Type::Struct(holder_id), true, sp(0, 1));
    let h2 = f.add_local("h2", Type::Struct(holder_id), true, sp(0, 1));
    let tup = f.add_local("tup", Type::Tuple(vec![Type::Struct(holder_id)]), true, sp(0, 1));
    let empty_en = f.add_local("empty_en", Type::Enum(maybe_id), false, sp(0, 1));
    let empty_h = f.add_local("empty_h", Type::Struct(holder_id), false, sp(0, 1));
    let v = f.add_local("v", Type::I32, false, sp(0, 1));
    let out = f.add_local("out", Type::I32, false, sp(0, 1));
    let b0 = f.add_block();

    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(tbl),
        rvalue: Rvalue::TableNew { table_id: tid, capacity: Operand::Const(ConstValue::U32(2)) },
        span: sp(0, 1),
    });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(_h),
        rvalue: Rvalue::TableInsert { table: Place::local(tbl), value: Operand::Const(ConstValue::I32(42)) },
        span: sp(0, 1),
    });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(en),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Enum { enum_id: maybe_id, variant: 1 },
            operands: vec![Operand::move_local(tbl)],
        },
        span: sp(0, 1),
    });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(h1),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Struct(holder_id),
            operands: vec![Operand::move_local(en), Operand::Const(ConstValue::I32(9))],
        },
        span: sp(0, 1),
    });
    // Move h1 -> h2 -> tup.0; dropping h1 and h2 must NOT drop the live table!
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(h2),
        rvalue: Rvalue::Use(Operand::move_local(h1)),
        span: sp(0, 1),
    });
    f.block_mut(b0).push(Statement::Drop { place: Place::local(h1), span: sp(0, 1) });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(tup),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Tuple,
            operands: vec![Operand::move_local(h2)],
        },
        span: sp(0, 1),
    });
    f.block_mut(b0).push(Statement::Drop { place: Place::local(h2), span: sp(0, 1) });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(v),
        rvalue: Rvalue::TableGetAt {
            table: Place::local(tup).field(0).field(0).downcast(1).field(0),
            dense_index: Operand::Const(ConstValue::U32(0)),
        },
        span: sp(0, 1),
    });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::copy_local(v),
            rhs: Operand::Copy(Place::local(tup).field(0).field(1)),
        },
        span: sp(0, 1),
    });
    // Drop live Tuple(Holder(MaybeTbl::Full(Table))) -> exactly 1 drop/free.
    f.block_mut(b0).push(Statement::Drop { place: Place::local(tup), span: sp(0, 1) });
    // Also drop Holder(MaybeTbl::Empty) -> must remain 1 drop/free.
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(empty_en),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Enum { enum_id: maybe_id, variant: 0 },
            operands: vec![],
        },
        span: sp(0, 1),
    });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(empty_h),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Struct(holder_id),
            operands: vec![Operand::move_local(empty_en), Operand::Const(ConstValue::I32(0))],
        },
        span: sp(0, 1),
    });
    f.block_mut(b0).push(Statement::Drop { place: Place::local(empty_h), span: sp(0, 1) });
    f.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp(0, 1) });
    m.add_function(f);

    let mut vm = Vm::new(&m);
    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).unwrap();
    let mut vm_caps = NullCapabilities;
    let mut jit_caps = NullCapabilities;
    assert_diff_with_caps(&mut vm, &mut jit, "move_and_drop_nested", vec![], &mut vm_caps, &mut jit_caps);
    assert_eq!(jit.drop_count(), 1);
    assert_eq!(jit.free_count(), 1);
    assert_eq!(vm.drop_count, jit.drop_count());
    assert_eq!(vm.free_count, jit.free_count());
}

#[test]
fn diff_table_try_insert_no_alloc_and_reuse() {
    let mut m = Module::new("try_insert_diff");
    let etid = m.add_table_type("I32", Type::I32);
    let tid = m.add_table("items", etid);
    let err_sid = m.add_struct(StructDef {
        id: StructId(0),
        name: "CapErr".into(),
        fields: vec![FieldDef {
            name: "code".into(),
            ty: Type::I32,
            span: sp(0, 1),
            default_value: Some(ConstValue::I32(7)),
        }],
        is_copy: true,
        is_world: false,
        span: sp(0, 1),
    });
    let res_eid = m.add_enum(EnumDef {
        id: EnumId(0),
        name: "InsertResult".into(),
        variants: vec![
            VariantDef { name: "Ok".into(), payload: vec![Type::Handle(tid)], span: sp(0, 1) },
            VariantDef { name: "Err".into(), payload: vec![Type::Struct(err_sid)], span: sp(0, 1) },
        ],
        is_copy: true,
        span: sp(0, 1),
    });

    // @no_alloc helper using TableTryInsert
    let mut helper = Function::new("try_push", Type::Enum(res_eid), sp(0, 1));
    helper.is_no_alloc = true;
    let tbl_ref = helper.add_param("t", Type::Ref { mutable: true, inner: Box::new(Type::Table(etid)) }, true, sp(0, 1));
    let val = helper.add_param("v", Type::I32, false, sp(0, 1));
    let out = helper.add_local("out", Type::Enum(res_eid), false, sp(0, 1));
    let b0 = helper.add_block();
    helper.block_mut(b0).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::TableTryInsert {
            table: Place::local(tbl_ref).deref(),
            value: Operand::copy_local(val),
            result_enum: res_eid,
        },
        span: sp(0, 1),
    });
    helper.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp(0, 1) });
    let helper_id = m.add_function(helper);

    // Driver: cap=2, try_push(10)=Ok, try_push(20)=Ok, try_push(30)=Err(CapErr{7}), remove(h0), try_push(40)=Ok(gen=2)
    let mut driver = Function::new("run_try_insert", Type::Tuple(vec![Type::U32, Type::U32, Type::U32, Type::I32, Type::U32, Type::I32]), sp(0, 1));
    let tbl = driver.add_local("tbl", Type::Table(etid), true, sp(0, 1));
    let rref = driver.add_local("rref", Type::Ref { mutable: true, inner: Box::new(Type::Table(etid)) }, false, sp(0, 1));
    let r0 = driver.add_local("r0", Type::Enum(res_eid), false, sp(0, 1));
    let r1 = driver.add_local("r1", Type::Enum(res_eid), false, sp(0, 1));
    let r2 = driver.add_local("r2", Type::Enum(res_eid), false, sp(0, 1));
    let r3 = driver.add_local("r3", Type::Enum(res_eid), false, sp(0, 1));
    let t0 = driver.add_local("t0", Type::U32, false, sp(0, 1));
    let t1 = driver.add_local("t1", Type::U32, false, sp(0, 1));
    let t2 = driver.add_local("t2", Type::U32, false, sp(0, 1));
    let err_code = driver.add_local("ec", Type::I32, false, sp(0, 1));
    let t3 = driver.add_local("t3", Type::U32, false, sp(0, 1));
    let h0 = driver.add_local("h0", Type::Handle(tid), false, sp(0, 1));
    let h3 = driver.add_local("h3", Type::Handle(tid), false, sp(0, 1));
    let rm = driver.add_local("rm", Type::Bool, false, sp(0, 1));
    let v3 = driver.add_local("v3", Type::I32, false, sp(0, 1));
    let out = driver.add_local("out", Type::Tuple(vec![Type::U32, Type::U32, Type::U32, Type::I32, Type::U32, Type::I32]), false, sp(0, 1));

    let b0 = driver.add_block();
    let b1 = driver.add_block();
    let b2 = driver.add_block();
    let b3 = driver.add_block();
    let b4 = driver.add_block();

    driver.block_mut(b0).push(Statement::Assign {
        place: Place::local(tbl),
        rvalue: Rvalue::TableNew { table_id: tid, capacity: Operand::Const(ConstValue::U32(2)) },
        span: sp(0, 1),
    });
    driver.block_mut(b0).push(Statement::Assign {
        place: Place::local(rref),
        rvalue: Rvalue::Borrow { mutable: true, place: Place::local(tbl) },
        span: sp(0, 1),
    });
    driver.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(helper_id),
        args: vec![Operand::move_local(rref), Operand::Const(ConstValue::I32(10))],
        dst: Some(Place::local(r0)),
        next: b1,
        span: sp(0, 1),
    });
    driver.block_mut(b1).push(Statement::Assign {
        place: Place::local(rref),
        rvalue: Rvalue::Borrow { mutable: true, place: Place::local(tbl) },
        span: sp(0, 1),
    });
    driver.block_mut(b1).set_term(Terminator::Call {
        callee: Operand::FuncRef(helper_id),
        args: vec![Operand::move_local(rref), Operand::Const(ConstValue::I32(20))],
        dst: Some(Place::local(r1)),
        next: b2,
        span: sp(0, 1),
    });
    driver.block_mut(b2).push(Statement::Assign {
        place: Place::local(rref),
        rvalue: Rvalue::Borrow { mutable: true, place: Place::local(tbl) },
        span: sp(0, 1),
    });
    driver.block_mut(b2).set_term(Terminator::Call {
        callee: Operand::FuncRef(helper_id),
        args: vec![Operand::move_local(rref), Operand::Const(ConstValue::I32(30))],
        dst: Some(Place::local(r2)),
        next: b3,
        span: sp(0, 1),
    });
    driver.block_mut(b3).push(Statement::Assign {
        place: Place::local(h0),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(r0).downcast(0).field(0))),
        span: sp(0, 1),
    });
    driver.block_mut(b3).push(Statement::TableRemove {
        table: Place::local(tbl),
        handle: Operand::copy_local(h0),
        dst: Some(Place::local(rm)),
        span: sp(0, 1),
    });
    driver.block_mut(b3).push(Statement::Assign {
        place: Place::local(rref),
        rvalue: Rvalue::Borrow { mutable: true, place: Place::local(tbl) },
        span: sp(0, 1),
    });
    driver.block_mut(b3).set_term(Terminator::Call {
        callee: Operand::FuncRef(helper_id),
        args: vec![Operand::move_local(rref), Operand::Const(ConstValue::I32(40))],
        dst: Some(Place::local(r3)),
        next: b4,
        span: sp(0, 1),
    });
    driver.block_mut(b4).push(Statement::Assign { place: Place::local(t0), rvalue: Rvalue::EnumTag(Place::local(r0)), span: sp(0, 1) });
    driver.block_mut(b4).push(Statement::Assign { place: Place::local(t1), rvalue: Rvalue::EnumTag(Place::local(r1)), span: sp(0, 1) });
    driver.block_mut(b4).push(Statement::Assign { place: Place::local(t2), rvalue: Rvalue::EnumTag(Place::local(r2)), span: sp(0, 1) });
    driver.block_mut(b4).push(Statement::Assign { place: Place::local(err_code), rvalue: Rvalue::Use(Operand::Copy(Place::local(r2).downcast(1).field(0).field(0))), span: sp(0, 1) });
    driver.block_mut(b4).push(Statement::Assign { place: Place::local(t3), rvalue: Rvalue::EnumTag(Place::local(r3)), span: sp(0, 1) });
    driver.block_mut(b4).push(Statement::Assign { place: Place::local(h3), rvalue: Rvalue::Use(Operand::Copy(Place::local(r3).downcast(0).field(0))), span: sp(0, 1) });
    driver.block_mut(b4).push(Statement::Assign { place: Place::local(v3), rvalue: Rvalue::TableGet { table: Place::local(tbl), handle: Operand::copy_local(h3) }, span: sp(0, 1) });
    driver.block_mut(b4).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Tuple,
            operands: vec![
                Operand::copy_local(t0),
                Operand::copy_local(t1),
                Operand::copy_local(t2),
                Operand::copy_local(err_code),
                Operand::copy_local(t3),
                Operand::copy_local(v3),
            ],
        },
        span: sp(0, 1),
    });
    driver.block_mut(b4).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp(0, 1) });
    m.add_function(driver);

    let mut vm = Vm::new(&m);
    let mut jit = LiveSession::new(m.clone(), JitOptions {
        verify_mode: VerifyMode::Full,
        ..Default::default()
    })
    .unwrap();
    let mut vm_caps = NullCapabilities;
    let mut jit_caps = NullCapabilities;
    assert_diff_with_caps(&mut vm, &mut jit, "run_try_insert", vec![], &mut vm_caps, &mut jit_caps);
    // Only the initial TableNew(cap=2) allocates; try_insert never grows.
    assert_eq!(vm.alloc_count, 1);
    assert_eq!(jit.alloc_count(), 1);
}

#[test]
fn ticket02_native_64bit_slice_abi_c11_and_vm_parity() {
    use std::process::Command;

    assert_eq!(NATIVE_SLICE_SIZE, 16);
    assert_eq!(NATIVE_SLICE_ALIGN, 8);
    assert_eq!(NATIVE_SLICE_PTR_OFF, 0);
    assert_eq!(NATIVE_SLICE_LEN_OFF, 8);

    // 1. Verify byte-for-byte layout agreement with C11 (clang) for Slice and nested BufView.
    let mut layout_mod = Module::new("slice_abi_c11");
    let slice_f32 = Type::Slice {
        mutable: false,
        elem: Box::new(Type::F32),
    };
    let view_sid = layout_mod.add_struct(StructDef {
        id: StructId(0),
        name: "BufView".into(),
        fields: vec![
            FieldDef { name: "tag".into(), ty: Type::I32, span: sp(0, 1), default_value: None },
            FieldDef { name: "data".into(), ty: slice_f32.clone(), span: sp(0, 1), default_value: None },
            FieldDef { name: "tail".into(), ty: Type::U64, span: sp(0, 1), default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span: sp(0, 1),
    });
    let (sl_sz, sl_al) = slime_cranelift::layout::type_size_align_abi(&layout_mod, &slice_f32).unwrap();
    assert_eq!((sl_sz, sl_al), (16, 8));
    let view_layout = compute_struct_layout(&layout_mod, view_sid, LayoutRule::Abi).unwrap();
    assert_eq!((view_layout.size, view_layout.align), (32, 8));
    assert_eq!(view_layout.fields[0].offset, 0);
    assert_eq!(view_layout.fields[1].offset, 8);
    assert_eq!(view_layout.fields[2].offset, 24);

    let c_probe = format!(
        r#"#include <stddef.h>
#include <stdint.h>
#include <stdalign.h>
struct SliceF32 {{ const float* ptr; uint64_t len; }};
struct BufView {{ int32_t tag; struct SliceF32 data; uint64_t tail; }};
_Static_assert(sizeof(struct SliceF32) == {sl_sz}, "slice size");
_Static_assert(alignof(struct SliceF32) == {sl_al}, "slice align");
_Static_assert(offsetof(struct SliceF32, ptr) == {p_off}, "slice ptr offset");
_Static_assert(offsetof(struct SliceF32, len) == {l_off}, "slice len offset");
_Static_assert(sizeof(struct BufView) == {v_sz}, "view size");
_Static_assert(alignof(struct BufView) == {v_al}, "view align");
_Static_assert(offsetof(struct BufView, tag) == {f0}, "tag offset");
_Static_assert(offsetof(struct BufView, data) == {f1}, "data offset");
_Static_assert(offsetof(struct BufView, tail) == {f2}, "tail offset");
int main(void) {{ return 0; }}
"#,
        sl_sz = sl_sz,
        sl_al = sl_al,
        p_off = NATIVE_SLICE_PTR_OFF,
        l_off = NATIVE_SLICE_LEN_OFF,
        v_sz = view_layout.size,
        v_al = view_layout.align,
        f0 = view_layout.fields[0].offset,
        f1 = view_layout.fields[1].offset,
        f2 = view_layout.fields[2].offset,
    );
    let tmp_dir = std::env::temp_dir().join(format!("slime_slice_abi_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&tmp_dir);
    let c_path = tmp_dir.join("probe.c");
    let exe_path = tmp_dir.join("probe");
    std::fs::write(&c_path, c_probe).unwrap();
    let cc = Command::new("clang")
        .args(["-std=c11", "-Wall", "-Wextra", "-Werror", "-o"])
        .arg(&exe_path)
        .arg(&c_path)
        .output()
        .expect("clang must be installed");
    assert!(cc.status.success(), "clang C11 slice ABI check failed:\n{}", String::from_utf8_lossy(&cc.stderr));
    let _ = std::fs::remove_dir_all(&tmp_dir);

    // 2. Functional native 64-bit Slice module: by-value callee forwarding, Len, bounds-checked read & mutable writeback.
    let mut m = Module::new("slice_func");
    let ro_i32 = Type::Slice { mutable: false, elem: Box::new(Type::I32) };
    let rw_f32 = Type::Slice { mutable: true, elem: Box::new(Type::F32) };

    // helper slice_len(s: &[i32]) -> u32
    let mut f_len = Function::new("slice_len", Type::U32, sp(0, 1));
    let ps = f_len.add_param("s", ro_i32.clone(), false, sp(0, 1));
    let lout = f_len.add_local("l", Type::U32, false, sp(0, 1));
    let b0 = f_len.add_block();
    f_len.block_mut(b0).push(Statement::Assign {
        place: Place::local(lout),
        rvalue: Rvalue::Len(Place::local(ps)),
        span: sp(0, 1),
    });
    f_len.block_mut(b0).set_term(Terminator::Return {
        value: Operand::copy_local(lout),
        span: sp(0, 1),
    });
    let len_id = m.add_function(f_len);

    // slice_sum_and_len(s: &[i32], idx: i32) -> (u32, i32): forwards `s` by value to `slice_len`
    let mut f_ro = Function::new("slice_sum_and_len", Type::Tuple(vec![Type::U32, Type::I32]), sp(0, 1));
    let ps = f_ro.add_param("s", ro_i32.clone(), false, sp(0, 1));
    let idx = f_ro.add_param("idx", Type::I32, false, sp(0, 1));
    let got_len = f_ro.add_local("gl", Type::U32, false, sp(0, 1));
    let elem = f_ro.add_local("el", Type::I32, false, sp(0, 1));
    let out = f_ro.add_local("out", Type::Tuple(vec![Type::U32, Type::I32]), false, sp(0, 1));
    let b0 = f_ro.add_block();
    let b1 = f_ro.add_block();
    f_ro.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(len_id),
        args: vec![Operand::copy_local(ps)],
        dst: Some(Place::local(got_len)),
        next: b1,
        span: sp(0, 1),
    });
    f_ro.block_mut(b1).push(Statement::Assign {
        place: Place::local(elem),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(ps).index(idx))),
        span: sp(0, 1),
    });
    f_ro.block_mut(b1).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Tuple,
            operands: vec![Operand::copy_local(got_len), Operand::copy_local(elem)],
        },
        span: sp(0, 1),
    });
    f_ro.block_mut(b1).set_term(Terminator::Return {
        value: Operand::copy_local(out),
        span: sp(0, 1),
    });
    let ro_id = m.add_function(f_ro);

    // scale_slice(s: &mut [f32], factor: f32) -> f32: scales every element in place and returns sum
    let mut f_rw = Function::new("scale_slice", Type::F32, sp(0, 1));
    let ps = f_rw.add_param("s", rw_f32.clone(), true, sp(0, 1));
    let factor = f_rw.add_param("factor", Type::F32, false, sp(0, 1));
    let slen = f_rw.add_local("len", Type::U32, false, sp(0, 1));
    let i = f_rw.add_local("i", Type::U32, true, sp(0, 1));
    let cond = f_rw.add_local("cond", Type::Bool, false, sp(0, 1));
    let v = f_rw.add_local("v", Type::F32, false, sp(0, 1));
    let nv = f_rw.add_local("nv", Type::F32, false, sp(0, 1));
    let acc = f_rw.add_local("acc", Type::F32, true, sp(0, 1));
    let ni = f_rw.add_local("ni", Type::U32, false, sp(0, 1));
    let b0 = f_rw.add_block();
    let bh = f_rw.add_block();
    let bb = f_rw.add_block();
    let be = f_rw.add_block();
    f_rw.block_mut(b0).push(Statement::Assign { place: Place::local(slen), rvalue: Rvalue::Len(Place::local(ps)), span: sp(0, 1) });
    f_rw.block_mut(b0).push(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))), span: sp(0, 1) });
    f_rw.block_mut(b0).push(Statement::Assign { place: Place::local(acc), rvalue: Rvalue::Use(Operand::Const(ConstValue::F32(0.0))), span: sp(0, 1) });
    f_rw.block_mut(b0).set_term(Terminator::Goto(bh));
    f_rw.block_mut(bh).push(Statement::Assign { place: Place::local(cond), rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::copy_local(slen) }, span: sp(0, 1) });
    f_rw.block_mut(bh).set_term(Terminator::Branch { cond: Operand::copy_local(cond), then_block: bb, else_block: be, span: sp(0, 1) });
    f_rw.block_mut(bb).push(Statement::Assign { place: Place::local(v), rvalue: Rvalue::Use(Operand::Copy(Place::local(ps).index(i))), span: sp(0, 1) });
    f_rw.block_mut(bb).push(Statement::Assign { place: Place::local(nv), rvalue: Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(v), rhs: Operand::copy_local(factor) }, span: sp(0, 1) });
    f_rw.block_mut(bb).push(Statement::Assign { place: Place::local(ps).index(i), rvalue: Rvalue::Use(Operand::copy_local(nv)), span: sp(0, 1) });
    f_rw.block_mut(bb).push(Statement::Assign { place: Place::local(acc), rvalue: Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(acc), rhs: Operand::copy_local(nv) }, span: sp(0, 1) });
    f_rw.block_mut(bb).push(Statement::Assign { place: Place::local(ni), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32(1)) }, span: sp(0, 1) });
    f_rw.block_mut(bb).push(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(Operand::copy_local(ni)), span: sp(0, 1) });
    f_rw.block_mut(bb).set_term(Terminator::Goto(bh));
    f_rw.block_mut(be).set_term(Terminator::Return { value: Operand::copy_local(acc), span: sp(0, 1) });
    let rw_id = m.add_function(f_rw);

    let mut jit = LiveSession::new(m, JitOptions::default()).unwrap();
    let mut caps = NullCapabilities;

    let mut ro_args = [
        HostArg::Slice {
            elem_ty: Type::I32,
            elems: vec![Value::I32(10), Value::I32(20), Value::I32(30), Value::I32(40)],
        },
        HostArg::Value(Value::I32(2)),
    ];
    assert_eq!(
        jit.call_with_host_args(ro_id, &mut ro_args, &mut caps).unwrap(),
        Value::Tuple(vec![Value::U32(4), Value::I32(30)])
    );

    // Negative and past-end indices must trap OutOfBounds.
    ro_args[1] = HostArg::Value(Value::I32(-1));
    assert!(matches!(
        jit.call_with_host_args(ro_id, &mut ro_args, &mut caps),
        Err(CraneliftError::Trap { code: TrapCode::OutOfBounds, .. })
    ));
    ro_args[1] = HostArg::Value(Value::I32(4));
    assert!(matches!(
        jit.call_with_host_args(ro_id, &mut ro_args, &mut caps),
        Err(CraneliftError::Trap { code: TrapCode::OutOfBounds, .. })
    ));

    // Mutable slice writeback parity against equivalent Array program in slime-vm.
    let mut rw_args = [
        HostArg::Slice {
            elem_ty: Type::F32,
            elems: vec![Value::F32(1.5), Value::F32(-2.0), Value::F32(4.25), Value::F32(0.5)],
        },
        HostArg::Value(Value::F32(2.0)),
    ];
    let jit_sum = jit.call_with_host_args(rw_id, &mut rw_args, &mut caps).unwrap();
    let HostArg::Slice { elems: mutated, .. } = &rw_args[0] else {
        panic!("expected slice arg");
    };
    assert_eq!(mutated, &vec![Value::F32(3.0), Value::F32(-4.0), Value::F32(8.5), Value::F32(1.0)]);

    // Differential check against `slime-vm` executing the exact same loop over `[f32; 4]`.
    let mut vm_mod = Module::new("slice_vm_ref");
    let mut vf = Function::new("scale_arr", Type::F32, sp(0, 1));
    let pa = vf.add_param("a", Type::Array(Box::new(Type::F32), 4), true, sp(0, 1));
    let pf = vf.add_param("factor", Type::F32, false, sp(0, 1));
    let vlen = vf.add_local("len", Type::U32, false, sp(0, 1));
    let vi = vf.add_local("i", Type::U32, true, sp(0, 1));
    let vc = vf.add_local("c", Type::Bool, false, sp(0, 1));
    let vv = vf.add_local("v", Type::F32, false, sp(0, 1));
    let vnv = vf.add_local("nv", Type::F32, false, sp(0, 1));
    let vacc = vf.add_local("acc", Type::F32, true, sp(0, 1));
    let vni = vf.add_local("ni", Type::U32, false, sp(0, 1));
    let b0 = vf.add_block();
    let bh = vf.add_block();
    let bb = vf.add_block();
    let be = vf.add_block();
    vf.block_mut(b0).push(Statement::Assign { place: Place::local(vlen), rvalue: Rvalue::Len(Place::local(pa)), span: sp(0, 1) });
    vf.block_mut(b0).push(Statement::Assign { place: Place::local(vi), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))), span: sp(0, 1) });
    vf.block_mut(b0).push(Statement::Assign { place: Place::local(vacc), rvalue: Rvalue::Use(Operand::Const(ConstValue::F32(0.0))), span: sp(0, 1) });
    vf.block_mut(b0).set_term(Terminator::Goto(bh));
    vf.block_mut(bh).push(Statement::Assign { place: Place::local(vc), rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(vi), rhs: Operand::copy_local(vlen) }, span: sp(0, 1) });
    vf.block_mut(bh).set_term(Terminator::Branch { cond: Operand::copy_local(vc), then_block: bb, else_block: be, span: sp(0, 1) });
    vf.block_mut(bb).push(Statement::Assign { place: Place::local(vv), rvalue: Rvalue::Use(Operand::Copy(Place::local(pa).index(vi))), span: sp(0, 1) });
    vf.block_mut(bb).push(Statement::Assign { place: Place::local(vnv), rvalue: Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(vv), rhs: Operand::copy_local(pf) }, span: sp(0, 1) });
    vf.block_mut(bb).push(Statement::Assign { place: Place::local(pa).index(vi), rvalue: Rvalue::Use(Operand::copy_local(vnv)), span: sp(0, 1) });
    vf.block_mut(bb).push(Statement::Assign { place: Place::local(vacc), rvalue: Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(vacc), rhs: Operand::copy_local(vnv) }, span: sp(0, 1) });
    vf.block_mut(bb).push(Statement::Assign { place: Place::local(vni), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(vi), rhs: Operand::Const(ConstValue::U32(1)) }, span: sp(0, 1) });
    vf.block_mut(bb).push(Statement::Assign { place: Place::local(vi), rvalue: Rvalue::Use(Operand::copy_local(vni)), span: sp(0, 1) });
    vf.block_mut(bb).set_term(Terminator::Goto(bh));
    vf.block_mut(be).set_term(Terminator::Return { value: Operand::copy_local(vacc), span: sp(0, 1) });
    vm_mod.add_function(vf);

    let mut vm = Vm::new(&vm_mod);
    let vm_sum = vm
        .call_by_name(
            "scale_arr",
            vec![
                Value::Array(vec![Value::F32(1.5), Value::F32(-2.0), Value::F32(4.25), Value::F32(0.5)]),
                Value::F32(2.0),
            ],
        )
        .unwrap();
    assert!(vm_sum.bit_eq(&jit_sum), "vm={:?} != jit={:?}", vm_sum, jit_sum);
}

#[test]
fn sec7_epoch_pinning_concurrent_hot_swap_and_failed_swap() {
    use std::sync::{Arc, Barrier};
    use std::thread;

    let make_worker = |mul: i32| {
        let mut f = Function::new("compute", Type::I32, sp(0, 1));
        f.is_pub = true;
        f.is_no_alloc = true;
        let x = f.add_param("x", Type::I32, false, sp(0, 1));
        let r = f.add_local("r", Type::I32, false, sp(0, 1));
        let b0 = f.add_block();
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(r),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::CheckedMul,
                lhs: Operand::copy_local(x),
                rhs: Operand::Const(ConstValue::I32(mul)),
            },
            span: sp(0, 1),
        });
        f.block_mut(b0).set_term(Terminator::Return {
            value: Operand::copy_local(r),
            span: sp(0, 1),
        });
        f
    };

    let mut m = Module::new("epoch_concurrency");
    let worker_id = m.add_function(make_worker(1));
    let mut jit = LiveSession::new(m, JitOptions {
        verify_mode: VerifyMode::Full,
        ..Default::default()
    })
    .unwrap();

    let ep_v1 = jit.pin_epoch();
    let weak_v1 = jit.epoch_module_weak(worker_id).unwrap();
    assert_eq!(ep_v1.generation(), 0);
    assert_eq!(weak_v1.strong_count(), 1);

    let start_barrier = Arc::new(Barrier::new(5));
    let mut handles = Vec::new();
    for _ in 0..4 {
        let ep = ep_v1.clone();
        let bar = Arc::clone(&start_barrier);
        handles.push(thread::spawn(move || {
            bar.wait();
            for i in 1..=200 {
                let res = LiveSession::invoke_stateless_in_epoch(&ep, 64, worker_id, vec![Value::I32(i)])
                    .expect("pinned v1 worker call must succeed");
                assert_eq!(res, Value::I32(i), "worker must observe consistent v1 code");
            }
        }));
    }

    // Release workers and concurrently publish 10 new generations + 3 rejected swaps.
    start_barrier.wait();
    for mul in 2..=11 {
        let mut cand = make_worker(mul);
        cand.id = worker_id;
        let rep = jit.hot_swap_function(cand).unwrap();
        assert_eq!(rep.generation, (mul - 1) as u64);
        assert!(weak_v1.strong_count() >= 1, "v1 code must stay pinned while workers run");
    }

    // Rejected incompatible swaps must preserve v11 cleanly.
    let mut bad_sig = Function::new("compute", Type::I64, sp(0, 1));
    bad_sig.id = worker_id;
    bad_sig.add_param("x", Type::I32, false, sp(0, 1));
    let bb = bad_sig.add_block();
    bad_sig.block_mut(bb).set_term(Terminator::Return { value: Operand::Const(ConstValue::I64(0)), span: sp(0, 1) });
    assert!(matches!(jit.hot_swap_function(bad_sig), Err(CraneliftError::SignatureMismatch { .. })));

    let mut bad_mir = Function::new("compute", Type::I32, sp(0, 1));
    bad_mir.id = worker_id;
    bad_mir.add_param("x", Type::I32, false, sp(0, 1));
    let bb = bad_mir.add_block();
    bad_mir.block_mut(bb).set_term(Terminator::Return { value: Operand::Const(ConstValue::Bool(false)), span: sp(0, 1) });
    assert!(matches!(jit.hot_swap_function(bad_mir), Err(CraneliftError::Verify(_))));

    let mut bad_alloc = Function::new("compute", Type::I32, sp(0, 1));
    bad_alloc.id = worker_id;
    bad_alloc.is_no_alloc = true;
    bad_alloc.add_param("x", Type::I32, false, sp(0, 1));
    let al = bad_alloc.add_local("a", Type::Ref { mutable: true, inner: Box::new(Type::I32) }, false, sp(0, 1));
    let bb = bad_alloc.add_block();
    bad_alloc.block_mut(bb).push(Statement::Assign {
        place: Place::local(al),
        rvalue: Rvalue::Alloc { ty: Type::I32, count: Operand::Const(ConstValue::U32(1)) },
        span: sp(0, 1),
    });
    bad_alloc.block_mut(bb).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp(0, 1) });
    assert!(matches!(jit.hot_swap_function(bad_alloc), Err(CraneliftError::Verify(_))));

    assert_eq!(jit.generation(), 10);
    assert_eq!(jit.call_by_name("compute", vec![Value::I32(7)]).unwrap(), Value::I32(77));

    for h in handles {
        h.join().expect("worker thread panicked");
    }
    // Session still sees v11; old pinned epoch still sees v1 until explicitly dropped.
    let mut caps = NullCapabilities;
    assert_eq!(jit.call_in_epoch(&ep_v1, worker_id, vec![Value::I32(7)], &mut caps).unwrap(), Value::I32(7));
    assert_eq!(weak_v1.strong_count(), 1);
    drop(ep_v1);
    assert_eq!(weak_v1.strong_count(), 0, "v1 code bundle must be reclaimed once all in-flight calls drain");
    assert_eq!(jit.active_module_count(), 1);
}

#[test]
fn cached_float_slices_commit_only_on_success() {
    let span = sp(0, 1);
    let mut m = Module::new("host_frame");
    let mut f = Function::new("replace_and_read", Type::F32, span);
    f.is_no_alloc = true;
    let slice = |mutable| Type::Slice { mutable, elem: Box::new(Type::F32) };
    let dst = f.add_param("dst", slice(true), true, span);
    let src = f.add_param("src", slice(false), false, span);
    let index = f.add_param("index", Type::U32, false, span);
    let zero = f.add_local("zero", Type::U32, false, span);
    let block = f.add_block();
    f.block_mut(block).push(Statement::Assign {
        place: Place::local(zero),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))),
        span,
    });
    f.block_mut(block).push(Statement::Assign {
        place: Place::local(dst).index(zero),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(src).index(zero))),
        span,
    });
    f.block_mut(block).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(src).index(index)),
        span,
    });
    let id = m.add_function(f);
    let mut jit = LiveSession::new(m, JitOptions::default()).unwrap();
    let mut caps = NullCapabilities;
    let floats = |n| HostArg::Slice { elem_ty: Type::F32, elems: vec![Value::F32(n)] };
    let mut args = [floats(1.5), floats(7.0), HostArg::Value(Value::U32(1))];
    assert!(matches!(
        jit.call_with_host_args(id, &mut args, &mut caps),
        Err(CraneliftError::Trap { code: TrapCode::OutOfBounds, .. })
    ));
    let HostArg::Slice { elems, .. } = &args[0] else { unreachable!() };
    assert_eq!(elems, &[Value::F32(1.5)]);
    args[1] = floats(-0.0);
    args[2] = HostArg::Value(Value::U32(0));
    let result = jit.call_with_host_args(id, &mut args, &mut caps).unwrap();
    assert!(result.bit_eq(&Value::F32(-0.0)));
    for arg in &args[..2] {
        let HostArg::Slice { elems, .. } = arg else { unreachable!() };
        assert!(elems[0].bit_eq(&result));
    }
}
