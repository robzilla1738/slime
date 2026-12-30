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

