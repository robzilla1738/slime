//! Blind adversarial review tests for V03 (`slime-cranelift` SIMD & `@lanes`).
#![deny(unsafe_code)]

use cranelift_codegen::ir::Type as ClType;
use cranelift_codegen::isa;
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::FunctionBuilderContext;
use cranelift_jit::{JITBuilder, JITModule};
use slime_cranelift::simd::{
    compile_lanes_kernel, compile_vec_binop_kernel, compile_vec_shuffle_kernel, CraneliftSimdElem,
    CraneliftSimdTy, LanesVecBinOp,
};
use slime_cranelift::trampoline::call_simd_kernel;
use slime_mir::{
    BinOp, CastKind, ConstValue, Function, Operand, Place, Rvalue, Span, Statement, Terminator,
    TrapCode, Type,
};

fn sp() -> Span {
    Span::synthetic()
}

fn new_jit() -> JITModule {
    let mut flag_builder = settings::builder();
    flag_builder.set("opt_level", "speed").expect("opt_level");
    let isa_builder = cranelift_native::builder().expect("native isa");
    let isa = isa_builder
        .finish(settings::Flags::new(flag_builder))
        .expect("finish isa");
    let _ = ClType::bytes;
    let _ = isa::CallConv::SystemV;
    let builder = JITBuilder::with_isa(isa, cranelift_module::default_libcall_names());
    JITModule::new(builder)
}

/// Defect probe 1: Cranelift `compile_lanes_kernel` hardcodes `TrapCode::IntegerOverflow`
/// even for `Terminator::Trap { code: TrapCode::DivideByZero }` or `TrapCode::Panic`.
#[test]
fn review_cranelift_lanes_must_preserve_trap_code() {
    let mut f = Function::new("trap_dz", Type::I32, sp());
    let x = f.add_param("x", Type::I32, false, sp());
    let c = f.add_local("c", Type::Bool, false, sp());
    let b0 = f.add_block();
    let b_t = f.add_block();
    let b_ok = f.add_block();
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(c),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Eq,
            lhs: Operand::copy_local(x),
            rhs: Operand::Const(ConstValue::I32(0)),
        },
        span: sp(),
    });
    f.block_mut(b0).set_term(Terminator::Branch {
        cond: Operand::copy_local(c),
        then_block: b_t,
        else_block: b_ok,
        span: sp(),
    });
    f.block_mut(b_t).set_term(Terminator::Trap {
        code: TrapCode::DivideByZero,
        span: sp(),
    });
    f.block_mut(b_ok).set_term(Terminator::Return {
        value: Operand::copy_local(x),
        span: sp(),
    });

    let mut jit = new_jit();
    let mut fb = FunctionBuilderContext::new();
    let fid = compile_lanes_kernel(&mut jit, &mut fb, "trap_dz", &f).expect("compile");
    jit.finalize_definitions().expect("finalize");

    let inp = [10i32, 20, 0, 30, 40];
    let mut out = [99i32; 5];
    let args = [
        inp.len() as u64,
        inp.as_ptr() as u64,
        out.as_mut_ptr() as u64,
    ];
    let code = call_simd_kernel(&jit, fid, &args);
    assert_eq!(
        code,
        TrapCode::DivideByZero as u32,
        "expected DivideByZero ({}), got {code}",
        TrapCode::DivideByZero as u32
    );
}

/// Defect probe 2: Cranelift `compile_lanes_kernel` silently truncates `count: u64`
/// to `i32` (`ireduce`), turning `1u64 << 32` into `0` (silent no-op success) and
/// `(1u64 << 32) | 4` into `4`.
#[test]
fn review_cranelift_lanes_must_not_truncate_u64_count() {
    let mut f = Function::new("id_i32", Type::I32, sp());
    let x = f.add_param("x", Type::I32, false, sp());
    let b0 = f.add_block();
    f.block_mut(b0).set_term(Terminator::Return {
        value: Operand::copy_local(x),
        span: sp(),
    });

    let mut jit = new_jit();
    let mut fb = FunctionBuilderContext::new();
    let fid = compile_lanes_kernel(&mut jit, &mut fb, "id_i32", &f).expect("compile");
    jit.finalize_definitions().expect("finalize");

    let inp = [1i32, 2, 3, 4];
    let mut out = [99i32; 4];
    let bogus_count = (1u64 << 32) | 4;
    let args = [
        bogus_count,
        inp.as_ptr() as u64,
        out.as_mut_ptr() as u64,
    ];
    let code = call_simd_kernel(&jit, fid, &args);
    assert_eq!(code, 0);
    assert_eq!(
        out, [99, 99, 99, 99],
        "count=0x{bogus_count:x} was silently truncated and wrote {out:?}"
    );
}

/// Defect probe 3: Cranelift `Branch { then_block == else_block }` overwrites
/// `edge_mask` and silently drops lanes.
#[test]
fn review_cranelift_branch_same_target_must_preserve_all_lanes() {
    let mut f = Function::new("same_tgt", Type::I32, sp());
    let x = f.add_param("x", Type::I32, false, sp());
    let c = f.add_local("c", Type::Bool, false, sp());
    let b0 = f.add_block();
    let b1 = f.add_block();
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(c),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Gt,
            lhs: Operand::copy_local(x),
            rhs: Operand::Const(ConstValue::I32(0)),
        },
        span: sp(),
    });
    f.block_mut(b0).set_term(Terminator::Branch {
        cond: Operand::copy_local(c),
        then_block: b1,
        else_block: b1,
        span: sp(),
    });
    f.block_mut(b1).set_term(Terminator::Return {
        value: Operand::copy_local(x),
        span: sp(),
    });

    let mut jit = new_jit();
    let mut fb = FunctionBuilderContext::new();
    let fid = compile_lanes_kernel(&mut jit, &mut fb, "same_tgt", &f).expect("compile");
    jit.finalize_definitions().expect("finalize");

    let inp = [5i32, -3, 7, -1, 11, 0, 13];
    let mut out = [99i32; 7];
    let args = [
        inp.len() as u64,
        inp.as_ptr() as u64,
        out.as_mut_ptr() as u64,
    ];
    let code = call_simd_kernel(&jit, fid, &args);
    assert_eq!(code, 0);
    assert_eq!(out, inp, "Branch with same target dropped lanes!");
}

/// Defect probe 4: `compile_vec_shuffle_kernel` with `a_ptr == out_ptr` (in-place
/// reverse) overwrites input lanes before reading them.
#[test]
fn review_cranelift_shuffle_inplace_alias_must_not_corrupt() {
    let vty = CraneliftSimdTy::new(CraneliftSimdElem::I32, 4).expect("vty");
    let mut jit = new_jit();
    let mut fb = FunctionBuilderContext::new();
    let fid = compile_vec_shuffle_kernel(&mut jit, &mut fb, "rev4", vty, &[3, 2, 1, 0], false)
        .expect("compile");
    jit.finalize_definitions().expect("finalize");

    let mut buf = [10i32, 20, 30, 40];
    let args = [buf.as_ptr() as u64, buf.as_ptr() as u64, buf.as_mut_ptr() as u64];
    let code = call_simd_kernel(&jit, fid, &args);
    assert_eq!(code, 0);
    assert_eq!(
        buf,
        [40, 30, 20, 10],
        "in-place shuffle corrupted output: {buf:?}"
    );
}

/// Defect probe 5: Cranelift `compile_lanes_kernel` does not canonicalize NaN
/// outputs, diverging from LLVM `strict_nan = true` on `0.0 / 0.0` or payload NaNs.
#[test]
fn review_cranelift_lanes_nan_canonicalization_matches_llvm_contract() {
    let mut f = Function::new("nan_div", Type::F32, sp());
    let a = f.add_param("a", Type::F32, false, sp());
    let b = f.add_param("b", Type::F32, false, sp());
    let r = f.add_local("r", Type::F32, false, sp());
    let b0 = f.add_block();
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(r),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::FDiv,
            lhs: Operand::copy_local(a),
            rhs: Operand::copy_local(b),
        },
        span: sp(),
    });
    f.block_mut(b0).set_term(Terminator::Return {
        value: Operand::copy_local(r),
        span: sp(),
    });

    let mut jit = new_jit();
    let mut fb = FunctionBuilderContext::new();
    let fid = compile_lanes_kernel(&mut jit, &mut fb, "nan_div", &f).expect("compile");
    jit.finalize_definitions().expect("finalize");

    let a_in = [f32::from_bits(0x7fc0_1234), 0.0f32, 1.0, 2.0, f32::from_bits(0xffc0_9999)];
    let b_in = [1.0f32, 0.0f32, 1.0, 1.0, 1.0];
    let mut out = [0.0f32; 5];
    let args = [
        5u64,
        a_in.as_ptr() as u64,
        b_in.as_ptr() as u64,
        out.as_mut_ptr() as u64,
    ];
    let code = call_simd_kernel(&jit, fid, &args);
    assert_eq!(code, 0);
    for (idx, val) in [(0, out[0]), (1, out[1]), (4, out[4])] {
        assert_eq!(
            val.to_bits(),
            0x7fc0_0000,
            "lane {idx}: expected canonical qNaN 0x7fc00000, got 0x{:08x}",
            val.to_bits()
        );
    }
}

/// Defect probe 6: Cranelift `@lanes` feature parity vs LLVM (`SwitchInt`, `CheckedDiv`,
/// `I32ToI64`, `F32ToI32Checked`).
#[test]
fn review_cranelift_lanes_feature_parity() {
    let mut errs = Vec::new();
    let mut jit = new_jit();

    // SwitchInt
    let mut f_sw = Function::new("cl_sw", Type::I32, sp());
    let x = f_sw.add_param("x", Type::I32, false, sp());
    let b0 = f_sw.add_block();
    let b1 = f_sw.add_block();
    let b2 = f_sw.add_block();
    f_sw.block_mut(b0).set_term(Terminator::SwitchInt {
        discr: Operand::copy_local(x),
        targets: vec![(1, b1)],
        otherwise: b2,
        span: sp(),
    });
    f_sw.block_mut(b1).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(1)),
        span: sp(),
    });
    f_sw.block_mut(b2).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(2)),
        span: sp(),
    });
    if let Err(e) = compile_lanes_kernel(&mut jit, &mut FunctionBuilderContext::new(), "cl_sw", &f_sw) {
        errs.push(format!("SwitchInt: {e}"));
    }

    // CheckedDiv
    let mut f_d = Function::new("cl_div", Type::I32, sp());
    let a = f_d.add_param("a", Type::I32, false, sp());
    let b = f_d.add_param("b", Type::I32, false, sp());
    let r = f_d.add_local("r", Type::I32, false, sp());
    let d0 = f_d.add_block();
    f_d.block_mut(d0).push(Statement::Assign {
        place: Place::local(r),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedDiv,
            lhs: Operand::copy_local(a),
            rhs: Operand::copy_local(b),
        },
        span: sp(),
    });
    f_d.block_mut(d0).set_term(Terminator::Return {
        value: Operand::copy_local(r),
        span: sp(),
    });
    if let Err(e) = compile_lanes_kernel(&mut jit, &mut FunctionBuilderContext::new(), "cl_div", &f_d) {
        errs.push(format!("CheckedDiv: {e}"));
    }

    // F32ToI32Checked
    let mut f_c = Function::new("cl_f2i", Type::I32, sp());
    let fa = f_c.add_param("a", Type::F32, false, sp());
    let fr = f_c.add_local("r", Type::I32, false, sp());
    let c0 = f_c.add_block();
    f_c.block_mut(c0).push(Statement::Assign {
        place: Place::local(fr),
        rvalue: Rvalue::Cast {
            kind: CastKind::F32ToI32Checked,
            operand: Operand::copy_local(fa),
        },
        span: sp(),
    });
    f_c.block_mut(c0).set_term(Terminator::Return {
        value: Operand::copy_local(fr),
        span: sp(),
    });
    if let Err(e) = compile_lanes_kernel(&mut jit, &mut FunctionBuilderContext::new(), "cl_f2i", &f_c) {
        errs.push(format!("F32ToI32Checked: {e}"));
    }

    assert!(
        errs.is_empty(),
        "Cranelift `@lanes` unsupported ops (accepted by LLVM):\n{}",
        errs.join("\n")
    );
}

/// Control & edge-case sweep across Cranelift vec binop (i8..f64, odd lanes,
/// sNaN/qNaN/-0.0/+0.0/subnormals, signed/unsigned min/max).
#[test]
fn review_cranelift_vec_binop_edge_parity() {
    let mut jit = new_jit();
    let mut fb = FunctionBuilderContext::new();
    let fmin32 = compile_vec_binop_kernel(
        &mut jit,
        &mut fb,
        "cl_fmin32_7",
        CraneliftSimdTy::new(CraneliftSimdElem::F32, 7).expect("vty"),
        LanesVecBinOp::Min,
    )
    .expect("fmin32");
    let fmax64 = compile_vec_binop_kernel(
        &mut jit,
        &mut fb,
        "cl_fmax64_3",
        CraneliftSimdTy::new(CraneliftSimdElem::F64, 3).expect("vty"),
        LanesVecBinOp::Max,
    )
    .expect("fmax64");
    let umin8 = compile_vec_binop_kernel(
        &mut jit,
        &mut fb,
        "cl_umin8_19",
        CraneliftSimdTy::new(CraneliftSimdElem::U8, 19).expect("vty"),
        LanesVecBinOp::Min,
    )
    .expect("umin8");
    let smin8 = compile_vec_binop_kernel(
        &mut jit,
        &mut fb,
        "cl_smin8_19",
        CraneliftSimdTy::new(CraneliftSimdElem::I8, 19).expect("vty"),
        LanesVecBinOp::Min,
    )
    .expect("smin8");
    jit.finalize_definitions().expect("finalize");

    let a32 = [
        f32::from_bits(0x8000_0000),
        0.0f32,
        f32::from_bits(0x7fc0_1234),
        f32::from_bits(0x7f80_0001),
        f32::from_bits(0x0000_0001),
        f32::NEG_INFINITY,
        f32::from_bits(0x7fc0_1111),
    ];
    let b32 = [
        0.0f32,
        f32::from_bits(0x8000_0000),
        f32::from_bits(0x7fc0_5678),
        2.5f32,
        f32::from_bits(0x8000_0001),
        f32::INFINITY,
        3.0f32,
    ];
    let mut o32 = [0.0f32; 7];
    let args32 = [a32.as_ptr() as u64, b32.as_ptr() as u64, o32.as_mut_ptr() as u64];
    assert_eq!(call_simd_kernel(&jit, fmin32, &args32), 0);
    assert_eq!(o32[0].to_bits(), 0x8000_0000);
    assert_eq!(o32[1].to_bits(), 0x8000_0000);
    assert_eq!(o32[2].to_bits(), 0x7fc0_0000);
    assert_eq!(o32[3].to_bits(), 2.5f32.to_bits());
    assert_eq!(o32[4].to_bits(), 0x8000_0001);
    assert_eq!(o32[5].to_bits(), f32::NEG_INFINITY.to_bits());
    assert_eq!(o32[6].to_bits(), 3.0f32.to_bits());

    let a64 = [-0.0f64, f64::from_bits(0x7ff8_0000_0000_1234), f64::from_bits(0x7ff0_0000_0000_0001)];
    let b64 = [0.0f64, f64::from_bits(0x7ff8_0000_0000_5678), -5.0f64];
    let mut o64 = [0.0f64; 3];
    let args64 = [a64.as_ptr() as u64, b64.as_ptr() as u64, o64.as_mut_ptr() as u64];
    assert_eq!(call_simd_kernel(&jit, fmax64, &args64), 0);
    assert_eq!(o64[0].to_bits(), 0x0000_0000_0000_0000);
    assert_eq!(o64[1].to_bits(), 0x7ff8_0000_0000_0000);
    assert_eq!(o64[2].to_bits(), (-5.0f64).to_bits());

    let ua: [u8; 19] = core::array::from_fn(|i| if i % 2 == 0 { 255 } else { 1 });
    let ub: [u8; 19] = core::array::from_fn(|i| if i % 2 == 0 { 1 } else { 255 });
    let mut uo = [0u8; 19];
    assert_eq!(
        call_simd_kernel(&jit, umin8, &[ua.as_ptr() as u64, ub.as_ptr() as u64, uo.as_mut_ptr() as u64]),
        0
    );
    assert_eq!(uo, [1u8; 19]);

    let mut so = [0u8; 19];
    assert_eq!(
        call_simd_kernel(&jit, smin8, &[ua.as_ptr() as u64, ub.as_ptr() as u64, so.as_mut_ptr() as u64]),
        0
    );
    assert_eq!(so, [255u8; 19]); // -1i8 < 1i8
}

/// Defect probe 7: Returning `Err` from `compile_lanes_kernel` leaves the caller's
/// `FunctionBuilderContext` dirty, causing the next compile call to panic.
#[test]
fn review_cranelift_error_must_leave_fb_ctx_reusable() {
    let mut jit = new_jit();
    let mut fb = FunctionBuilderContext::new();
    let mut f_bad = Function::new("cl_bad_cast", Type::I32, sp());
    let x = f_bad.add_param("x", Type::I32, false, sp());
    let r = f_bad.add_local("r", Type::I32, false, sp());
    let b0 = f_bad.add_block();
    // Unsupported unary op inside FunctionBuilder (FAbs on I32) must not poison fb_ctx.
    f_bad.block_mut(b0).push(Statement::Assign {
        place: Place::local(r),
        rvalue: Rvalue::UnaryOp {
            op: slime_mir::UnOp::FAbs,
            operand: Operand::copy_local(x),
        },
        span: sp(),
    });
    f_bad.block_mut(b0).set_term(Terminator::Return {
        value: Operand::copy_local(r),
        span: sp(),
    });
    assert!(compile_lanes_kernel(&mut jit, &mut fb, "cl_bad_cast", &f_bad).is_err());

    let mut f_ok = Function::new("cl_ok", Type::I32, sp());
    let ox = f_ok.add_param("x", Type::I32, false, sp());
    let ob0 = f_ok.add_block();
    f_ok.block_mut(ob0).set_term(Terminator::Return {
        value: Operand::copy_local(ox),
        span: sp(),
    });
    compile_lanes_kernel(&mut jit, &mut fb, "cl_ok", &f_ok)
        .expect("reusing fb_ctx after Err must not panic");
}

/// Round 2 deep execution sweep on newly added Cranelift `@lanes` ops:
/// SwitchInt (duplicate targets), CheckedDiv (masked & active), Shr (signed & >=bits),
/// SatAdd/SatSub (signed & unsigned), CountOnes/LeadingZeros/TrailingZeros,
/// F32ToI32Checked, F32ToU32Checked, BoolToU32, and F32ToBits NaN canonicalization.
#[test]
fn review_cranelift_round2_new_ops_execution_parity() {
    let mut jit = new_jit();
    let mut fb = FunctionBuilderContext::new();

    // 1. SwitchInt with duplicate targets
    let mut f_sw = Function::new("r2_sw", Type::I32, sp());
    let x = f_sw.add_param("x", Type::I32, false, sp());
    let b0 = f_sw.add_block();
    let bh = f_sw.add_block();
    let bo = f_sw.add_block();
    f_sw.block_mut(b0).set_term(Terminator::SwitchInt {
        discr: Operand::copy_local(x),
        targets: vec![(1, bh), (2, bh), (3, bo)],
        otherwise: bo,
        span: sp(),
    });
    f_sw.block_mut(bh).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(100)),
        span: sp(),
    });
    f_sw.block_mut(bo).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(200)),
        span: sp(),
    });
    let id_sw = compile_lanes_kernel(&mut jit, &mut fb, "r2_sw", &f_sw).expect("sw");

    // 2. Masked CheckedDiv (0 divisor suppressed in inactive branch; active fires DivideByZero=2; MIN/-1 fires Overflow=1)
    let mut f_div = Function::new("r2_div", Type::I32, sp());
    let a = f_div.add_param("a", Type::I32, false, sp());
    let b = f_div.add_param("b", Type::I32, false, sp());
    let c = f_div.add_local("c", Type::Bool, false, sp());
    let q = f_div.add_local("q", Type::I32, false, sp());
    let d0 = f_div.add_block();
    let dt = f_div.add_block();
    let de = f_div.add_block();
    f_div.block_mut(d0).push(Statement::Assign {
        place: Place::local(c),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Ne,
            lhs: Operand::copy_local(b),
            rhs: Operand::Const(ConstValue::I32(0)),
        },
        span: sp(),
    });
    f_div.block_mut(d0).set_term(Terminator::Branch {
        cond: Operand::copy_local(c),
        then_block: dt,
        else_block: de,
        span: sp(),
    });
    f_div.block_mut(dt).push(Statement::Assign {
        place: Place::local(q),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedDiv,
            lhs: Operand::copy_local(a),
            rhs: Operand::copy_local(b),
        },
        span: sp(),
    });
    f_div.block_mut(dt).set_term(Terminator::Return {
        value: Operand::copy_local(q),
        span: sp(),
    });
    f_div.block_mut(de).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(-1)),
        span: sp(),
    });
    let id_mdiv = compile_lanes_kernel(&mut jit, &mut fb, "r2_mdiv", &f_div).expect("mdiv");

    let mut f_rdiv = Function::new("r2_rdiv", Type::I32, sp());
    let ra = f_rdiv.add_param("a", Type::I32, false, sp());
    let rb = f_rdiv.add_param("b", Type::I32, false, sp());
    let rq = f_rdiv.add_local("q", Type::I32, false, sp());
    let r0 = f_rdiv.add_block();
    f_rdiv.block_mut(r0).push(Statement::Assign {
        place: Place::local(rq),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedDiv,
            lhs: Operand::copy_local(ra),
            rhs: Operand::copy_local(rb),
        },
        span: sp(),
    });
    f_rdiv.block_mut(r0).set_term(Terminator::Return {
        value: Operand::copy_local(rq),
        span: sp(),
    });
    let id_rdiv = compile_lanes_kernel(&mut jit, &mut fb, "r2_rdiv", &f_rdiv).expect("rdiv");

    // 3. SatAdd signed i32 + SatSub unsigned u32 + LeadingZeros i32
    let mut f_sat = Function::new("r2_sat", Type::I32, sp());
    let sa = f_sat.add_param("a", Type::I32, false, sp());
    let sb = f_sat.add_param("b", Type::I32, false, sp());
    let sr = f_sat.add_local("r", Type::I32, false, sp());
    let s0 = f_sat.add_block();
    f_sat.block_mut(s0).push(Statement::Assign {
        place: Place::local(sr),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::SatAdd,
            lhs: Operand::copy_local(sa),
            rhs: Operand::copy_local(sb),
        },
        span: sp(),
    });
    f_sat.block_mut(s0).set_term(Terminator::Return {
        value: Operand::copy_local(sr),
        span: sp(),
    });
    let id_sat = compile_lanes_kernel(&mut jit, &mut fb, "r2_sat", &f_sat).expect("sat");

    let mut f_usat = Function::new("r2_usat", Type::U32, sp());
    let ua = f_usat.add_param("a", Type::U32, false, sp());
    let ub = f_usat.add_param("b", Type::U32, false, sp());
    let ur = f_usat.add_local("r", Type::U32, false, sp());
    let u0 = f_usat.add_block();
    f_usat.block_mut(u0).push(Statement::Assign {
        place: Place::local(ur),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::SatSub,
            lhs: Operand::copy_local(ua),
            rhs: Operand::copy_local(ub),
        },
        span: sp(),
    });
    f_usat.block_mut(u0).set_term(Terminator::Return {
        value: Operand::copy_local(ur),
        span: sp(),
    });
    let id_usat = compile_lanes_kernel(&mut jit, &mut fb, "r2_usat", &f_usat).expect("usat");

    let mut f_clz = Function::new("r2_clz", Type::I32, sp());
    let ca = f_clz.add_param("a", Type::I32, false, sp());
    let cr = f_clz.add_local("r", Type::I32, false, sp());
    let c0 = f_clz.add_block();
    f_clz.block_mut(c0).push(Statement::Assign {
        place: Place::local(cr),
        rvalue: Rvalue::UnaryOp {
            op: slime_mir::UnOp::LeadingZeros,
            operand: Operand::copy_local(ca),
        },
        span: sp(),
    });
    f_clz.block_mut(c0).set_term(Terminator::Return {
        value: Operand::copy_local(cr),
        span: sp(),
    });
    let id_clz = compile_lanes_kernel(&mut jit, &mut fb, "r2_clz", &f_clz).expect("clz");

    // 4. F32ToI32Checked + F32ToU32Checked + F32ToBits(fadd(qNaN, 1.0))
    let mut f_f2i = Function::new("r2_f2i", Type::I32, sp());
    let fa = f_f2i.add_param("a", Type::F32, false, sp());
    let fr = f_f2i.add_local("r", Type::I32, false, sp());
    let f0 = f_f2i.add_block();
    f_f2i.block_mut(f0).push(Statement::Assign {
        place: Place::local(fr),
        rvalue: Rvalue::Cast {
            kind: CastKind::F32ToI32Checked,
            operand: Operand::copy_local(fa),
        },
        span: sp(),
    });
    f_f2i.block_mut(f0).set_term(Terminator::Return {
        value: Operand::copy_local(fr),
        span: sp(),
    });
    let id_f2i = compile_lanes_kernel(&mut jit, &mut fb, "r2_f2i", &f_f2i).expect("f2i");

    let mut f_f2u = Function::new("r2_f2u", Type::U32, sp());
    let fua = f_f2u.add_param("a", Type::F32, false, sp());
    let fur = f_f2u.add_local("r", Type::U32, false, sp());
    let fu0 = f_f2u.add_block();
    f_f2u.block_mut(fu0).push(Statement::Assign {
        place: Place::local(fur),
        rvalue: Rvalue::Cast {
            kind: CastKind::F32ToU32Checked,
            operand: Operand::copy_local(fua),
        },
        span: sp(),
    });
    f_f2u.block_mut(fu0).set_term(Terminator::Return {
        value: Operand::copy_local(fur),
        span: sp(),
    });
    let id_f2u = compile_lanes_kernel(&mut jit, &mut fb, "r2_f2u", &f_f2u).expect("f2u");

    let mut f_nb = Function::new("r2_nb", Type::U32, sp());
    let na = f_nb.add_param("a", Type::F32, false, sp());
    let nr = f_nb.add_local("r", Type::U32, false, sp());
    let n0 = f_nb.add_block();
    f_nb.block_mut(n0).push(Statement::Assign {
        place: Place::local(nr),
        rvalue: Rvalue::Cast {
            kind: CastKind::F32ToBits,
            operand: Operand::copy_local(na),
        },
        span: sp(),
    });
    f_nb.block_mut(n0).set_term(Terminator::Return {
        value: Operand::copy_local(nr),
        span: sp(),
    });
    let id_nb = compile_lanes_kernel(&mut jit, &mut fb, "r2_nb", &f_nb).expect("nb");

    jit.finalize_definitions().expect("finalize");

    let sw_in = [1i32, 2, 3, 4, 1, 2, 0];
    let mut sw_out = [0i32; 7];
    assert_eq!(call_simd_kernel(&jit, id_sw, &[7, sw_in.as_ptr() as u64, sw_out.as_mut_ptr() as u64]), 0);
    assert_eq!(sw_out, [100, 100, 200, 200, 100, 100, 200]);

    let da = [10i32, 20, 30, 40, 50];
    let db = [2i32, 0, 5, 0, 10];
    let mut do_ = [0i32; 5];
    assert_eq!(call_simd_kernel(&jit, id_mdiv, &[5, da.as_ptr() as u64, db.as_ptr() as u64, do_.as_mut_ptr() as u64]), 0);
    assert_eq!(do_, [5, -1, 6, -1, 5]);

    assert_eq!(call_simd_kernel(&jit, id_rdiv, &[5, da.as_ptr() as u64, db.as_ptr() as u64, do_.as_mut_ptr() as u64]), TrapCode::DivideByZero as u32);
    let ma = [10i32, i32::MIN, 3, 4, 5];
    let mb = [2i32, -1, 1, 1, 1];
    assert_eq!(call_simd_kernel(&jit, id_rdiv, &[5, ma.as_ptr() as u64, mb.as_ptr() as u64, do_.as_mut_ptr() as u64]), TrapCode::IntegerOverflow as u32);

    let sat_a = [i32::MAX, i32::MIN, 10, -5, i32::MAX];
    let sat_b = [1i32, -1, 20, 3, 100];
    let mut sat_o = [0i32; 5];
    assert_eq!(call_simd_kernel(&jit, id_sat, &[5, sat_a.as_ptr() as u64, sat_b.as_ptr() as u64, sat_o.as_mut_ptr() as u64]), 0);
    assert_eq!(sat_o, [i32::MAX, i32::MIN, 30, -2, i32::MAX]);

    let ua = [0u32, 5, 100, 1, 0];
    let ub = [1u32, 10, 40, 1, 9];
    let mut uo = [0u32; 5];
    assert_eq!(call_simd_kernel(&jit, id_usat, &[5, ua.as_ptr() as u64, ub.as_ptr() as u64, uo.as_mut_ptr() as u64]), 0);
    assert_eq!(uo, [0, 0, 60, 0, 0]);

    let clz_in = [0i32, 1, -1, 1 << 30, 0x00ff_0000];
    let mut clz_o = [0i32; 5];
    assert_eq!(call_simd_kernel(&jit, id_clz, &[5, clz_in.as_ptr() as u64, clz_o.as_mut_ptr() as u64]), 0);
    assert_eq!(clz_o, [32, 31, 0, 1, 8]);

    let f_ok = [-2147483648.0f32, f32::from_bits(0x4eff_ffff), -0.0, 0.5, -0.5];
    let mut fi_o = [0i32; 5];
    assert_eq!(call_simd_kernel(&jit, id_f2i, &[5, f_ok.as_ptr() as u64, fi_o.as_mut_ptr() as u64]), 0);
    assert_eq!(fi_o, [i32::MIN, 2147483520, 0, 0, 0]);
    let f_bad = [1.0f32, 2.0, 3.0, 2147483648.0, 4.0];
    assert_eq!(call_simd_kernel(&jit, id_f2i, &[5, f_bad.as_ptr() as u64, fi_o.as_mut_ptr() as u64]), TrapCode::IntegerOverflow as u32);
    let fu_bad = [1.0f32, 2.0, 3.0, 4.0, -0.5];
    let mut fu_o = [0u32; 5];
    assert_eq!(call_simd_kernel(&jit, id_f2u, &[5, fu_bad.as_ptr() as u64, fu_o.as_mut_ptr() as u64]), TrapCode::IntegerOverflow as u32);

    let nan_in = [f32::from_bits(0x7fc0_1234), 1.0, f32::from_bits(0xffc0_5678), 2.0, f32::from_bits(0x7f80_0001)];
    let mut nb_o = [0u32; 5];
    assert_eq!(call_simd_kernel(&jit, id_nb, &[5, nan_in.as_ptr() as u64, nb_o.as_mut_ptr() as u64]), 0);
    assert_eq!(nb_o[0], 0x7fc0_0000);
    assert_eq!(nb_o[2], 0x7fc0_0000);
    assert_eq!(nb_o[4], 0x7fc0_0000);
}
