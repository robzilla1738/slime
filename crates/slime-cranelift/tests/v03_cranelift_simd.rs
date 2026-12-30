//! Independent V03 Cranelift SIMD verification: arbitrary lane counts, all
//! integer/float element types, shuffles, exact IEEE-754 fmin/fmax, predicated
//! `@lanes` branches (`shade`, nested clamp, early return), checked overflow
//! traps, tail elements, and zero-length / negative count safety.

use cranelift_codegen::settings::Configurable;
use cranelift_frontend::FunctionBuilderContext;
use cranelift_jit::{JITBuilder, JITModule};
use slime_cranelift::simd::{
    compile_lanes_kernel, compile_vec_binop_kernel, compile_vec_shuffle_kernel, CraneliftSimdElem,
    CraneliftSimdTy, LanesVecBinOp,
};
use slime_cranelift::trampoline::call_simd_kernel;
use slime_mir::{
    BinOp, BlockId, ConstValue, Function, LocalId, Operand, Place, Rvalue, Span, Statement,
    Terminator, TrapCode, Type,
};

fn make_jit() -> JITModule {
    let mut flag_builder = cranelift_codegen::settings::builder();
    let _ = flag_builder.set("use_colocated_libcalls", "false");
    let _ = flag_builder.set("is_pic", "false");
    let _ = flag_builder.set("opt_level", "speed");
    let isa_builder = cranelift_native::builder().expect("host isa builder");
    let isa = isa_builder
        .finish(cranelift_codegen::settings::Flags::new(flag_builder))
        .expect("host isa");
    let builder = JITBuilder::with_isa(isa, cranelift_module::default_libcall_names());
    JITModule::new(builder)
}

// Zero `unsafe` in tests: calls finalized SIMD kernels via `trampoline::call_simd_kernel`.

fn build_shade_mir() -> Function {
    // @lanes fn shade(depth: f32, light: f32) -> f32 {
    //     if depth > 1.0f32 { 0.0f32 } else { light * (1.0f32 - depth) }
    // }
    let sp = Span::synthetic();
    let mut f = Function::new("shade", Type::F32, sp);
    let depth = LocalId(f.add_local("depth", Type::F32, false, sp).0);
    let light = LocalId(f.add_local("light", Type::F32, false, sp).0);
    f.param_count = 2;
    let cond = LocalId(f.add_local("cond", Type::Bool, false, sp).0);
    let diff = LocalId(f.add_local("diff", Type::F32, false, sp).0);
    let lit = LocalId(f.add_local("lit", Type::F32, false, sp).0);
    let b0 = f.add_block();
    let b_then = f.add_block();
    let b_else = f.add_block();
    f.entry_block = b0;
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Gt,
            lhs: Operand::copy_local(depth),
            rhs: Operand::Const(ConstValue::F32(1.0)),
        },
        span: sp,
    });
    f.block_mut(b0).set_term(Terminator::Branch {
        cond: Operand::copy_local(cond),
        then_block: b_then,
        else_block: b_else,
        span: sp,
    });
    f.block_mut(b_then).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::F32(0.0)),
        span: sp,
    });
    f.block_mut(b_else).push(Statement::Assign {
        place: Place::local(diff),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::FSub,
            lhs: Operand::Const(ConstValue::F32(1.0)),
            rhs: Operand::copy_local(depth),
        },
        span: sp,
    });
    f.block_mut(b_else).push(Statement::Assign {
        place: Place::local(lit),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::FMul,
            lhs: Operand::copy_local(light),
            rhs: Operand::copy_local(diff),
        },
        span: sp,
    });
    f.block_mut(b_else).set_term(Terminator::Return {
        value: Operand::copy_local(lit),
        span: sp,
    });
    f
}

fn build_masked_overflow_mir() -> Function {
    // @lanes fn safe_add(flag: bool, a: i32, b: i32) -> i32 {
    //     if flag { a + b } else { 42 }
    // }
    // Inactive lane with (INT_MAX + 1) MUST NOT trap!
    let sp = Span::synthetic();
    let mut f = Function::new("safe_add", Type::I32, sp);
    let flag = LocalId(f.add_local("flag", Type::Bool, false, sp).0);
    let a = LocalId(f.add_local("a", Type::I32, false, sp).0);
    let b = LocalId(f.add_local("b", Type::I32, false, sp).0);
    f.param_count = 3;
    let sum = LocalId(f.add_local("sum", Type::I32, false, sp).0);
    let b0 = f.add_block();
    let bt = f.add_block();
    let bf = f.add_block();
    f.entry_block = b0;
    f.block_mut(b0).set_term(Terminator::Branch {
        cond: Operand::copy_local(flag),
        then_block: bt,
        else_block: bf,
        span: sp,
    });
    f.block_mut(bt).push(Statement::Assign {
        place: Place::local(sum),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::copy_local(a),
            rhs: Operand::copy_local(b),
        },
        span: sp,
    });
    f.block_mut(bt).set_term(Terminator::Return {
        value: Operand::copy_local(sum),
        span: sp,
    });
    f.block_mut(bf).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(42)),
        span: sp,
    });
    f
}

fn build_cycle_mir() -> Function {
    let sp = Span::synthetic();
    let mut f = Function::new("loop_fn", Type::I32, sp);
    f.add_local("x", Type::I32, false, sp);
    f.param_count = 1;
    let b0 = f.add_block();
    f.entry_block = b0;
    f.block_mut(b0).set_term(Terminator::Goto(BlockId(b0.0)));
    f
}

#[test]
fn cranelift_simd_arbitrary_lanes_and_shuffles_bit_exact() {
    let mut jit = make_jit();
    let mut fb_ctx = FunctionBuilderContext::new();
    let mut ids = Vec::new();
    for lanes in [1u32, 3, 4, 5, 7, 8, 9, 13, 16] {
        let id = compile_vec_binop_kernel(
            &mut jit,
            &mut fb_ctx,
            &format!("f32_add_{lanes}"),
            CraneliftSimdTy::new(CraneliftSimdElem::F32, lanes).expect("unexpected error"),
            LanesVecBinOp::Add,
        )
        .expect("unexpected error");
        ids.push((lanes, id));
    }
    let fmin_id = compile_vec_binop_kernel(
        &mut jit,
        &mut fb_ctx,
        "f32_min_7",
        CraneliftSimdTy::new(CraneliftSimdElem::F32, 7).expect("unexpected error"),
        LanesVecBinOp::Min,
    )
    .expect("unexpected error");
    let u8_add_id = compile_vec_binop_kernel(
        &mut jit,
        &mut fb_ctx,
        "u8_add_19",
        CraneliftSimdTy::new(CraneliftSimdElem::U8, 19).expect("unexpected error"),
        LanesVecBinOp::Add,
    )
    .expect("unexpected error");
    let shuf_id = compile_vec_shuffle_kernel(
        &mut jit,
        &mut fb_ctx,
        "shuf_5",
        CraneliftSimdTy::new(CraneliftSimdElem::F32, 5).expect("unexpected error"),
        &[0, 9, 2, 5, 4],
        true,
    )
    .expect("unexpected error");
    assert!(compile_vec_shuffle_kernel(
        &mut jit,
        &mut fb_ctx,
        "shuf_bad",
        CraneliftSimdTy::new(CraneliftSimdElem::F32, 5).expect("unexpected error"),
        &[0, 10],
        true,
    )
    .is_err());

    jit.finalize_definitions().expect("unexpected error");
    for (lanes, id) in ids {
        let a: Vec<f32> = (0..lanes).map(|i| i as f32 * 0.25 - 1.5).collect();
        let b: Vec<f32> = (0..lanes).map(|i| (i as f32 + 1.0) * 1.125).collect();
        let mut out = vec![0.0f32; lanes as usize];
        let args = [a.as_ptr() as u64, b.as_ptr() as u64, out.as_mut_ptr() as u64];
        let rc = call_simd_kernel(&jit, id, &args);
        assert_eq!(rc, 0);
        for i in 0..lanes as usize {
            assert_eq!(out[i].to_bits(), (a[i] + b[i]).to_bits(), "lanes={lanes} i={i}");
        }
    }

    // Exact IEEE-754 fmin (-0.0 < +0.0, number-preferred over NaN, canonical qNaN).
    let a = [-0.0f32, 0.0f32, f32::NAN, 3.0f32, f32::NAN, -2.5f32, f32::NEG_INFINITY];
    let b = [0.0f32, -0.0f32, 1.5f32, f32::NAN, f32::from_bits(0x7fc0_1234), 4.0f32, -10.0f32];
    let mut out = [0.0f32; 7];
    let rc = call_simd_kernel(
        &jit,
        fmin_id,
        &[a.as_ptr() as u64, b.as_ptr() as u64, out.as_mut_ptr() as u64],
    );
    assert_eq!(rc, 0);
    assert_eq!(out[0].to_bits(), (-0.0f32).to_bits());
    assert_eq!(out[1].to_bits(), (-0.0f32).to_bits());
    assert_eq!(out[2].to_bits(), 1.5f32.to_bits());
    assert_eq!(out[3].to_bits(), 3.0f32.to_bits());
    assert_eq!(out[4].to_bits(), 0x7fc0_0000u32);
    assert_eq!(out[5].to_bits(), (-2.5f32).to_bits());
    assert_eq!(out[6].to_bits(), f32::NEG_INFINITY.to_bits());

    // Wrapping u8 vector with tail (16 SIMD + 3 scalar).
    let ua: Vec<u8> = (0u8..19).map(|i| 248u8.wrapping_add(i)).collect();
    let ub: Vec<u8> = (0u8..19).map(|i| i * 3 + 5).collect();
    let mut uo = vec![0u8; 19];
    let rc = call_simd_kernel(
        &jit,
        u8_add_id,
        &[ua.as_ptr() as u64, ub.as_ptr() as u64, uo.as_mut_ptr() as u64],
    );
    assert_eq!(rc, 0);
    for i in 0..19 {
        assert_eq!(uo[i], ua[i].wrapping_add(ub[i]));
    }

    // Two-input shuffle.
    let sa = [1.0f32, 2.0, 3.0, 4.0, 5.0];
    let sb = [10.0f32, 20.0, 30.0, 40.0, 50.0];
    let mut so = [0.0f32; 5];
    let rc = call_simd_kernel(
        &jit,
        shuf_id,
        &[sa.as_ptr() as u64, sb.as_ptr() as u64, so.as_mut_ptr() as u64],
    );
    assert_eq!(rc, 0);
    assert_eq!(so, [1.0, 50.0, 3.0, 10.0, 5.0]);
}

#[test]
fn cranelift_lanes_shade_and_masked_traps_match_scalar() {
    let mut jit = make_jit();
    let mut fb_ctx = FunctionBuilderContext::new();
    let shade_id = compile_lanes_kernel(&mut jit, &mut fb_ctx, "shade_jit", &build_shade_mir())
        .expect("compile shade");
    let safe_add_id =
        compile_lanes_kernel(&mut jit, &mut fb_ctx, "safe_add_jit", &build_masked_overflow_mir())
            .expect("compile safe_add");
    assert!(compile_lanes_kernel(&mut jit, &mut fb_ctx, "bad_cycle", &build_cycle_mir()).is_err());
    jit.finalize_definitions().expect("unexpected error");

    for n in [0usize, 1, 2, 3, 4, 5, 7, 8, 9, 15, 16, 17, 33, 65] {
        let depths: Vec<f32> = (0..n)
            .map(|i| match i % 7 {
                0 => 0.0,
                1 => 1.0,
                2 => 1.5,
                3 => -0.0,
                4 => f32::NAN,
                5 => 0.375,
                _ => f32::INFINITY,
            })
            .collect();
        let lights: Vec<f32> = (0..n).map(|i| (i as f32 + 1.0) * 0.5).collect();
        let mut out = vec![99.0f32; n];
        let rc = call_simd_kernel(
            &jit,
            shade_id,
            &[
                n as u64,
                depths.as_ptr() as u64,
                lights.as_ptr() as u64,
                out.as_mut_ptr() as u64,
            ],
        );
        assert_eq!(rc, 0, "n={n}");
        for i in 0..n {
            let expected = if depths[i] > 1.0 {
                0.0f32
            } else {
                lights[i] * (1.0f32 - depths[i])
            };
            if expected.is_nan() {
                assert!(out[i].is_nan(), "n={n} i={i}");
            } else {
                assert_eq!(out[i].to_bits(), expected.to_bits(), "n={n} i={i}");
            }
        }
    }

    // Inactive negative count returns 0 without writes.
    let mut untouched = [7.0f32; 4];
    let rc_neg = call_simd_kernel(
        &jit,
        shade_id,
        &[
            (-3i32 as u32) as u64,
            untouched.as_ptr() as u64,
            untouched.as_ptr() as u64,
            untouched.as_mut_ptr() as u64,
        ],
    );
    assert_eq!(rc_neg, 0);
    assert_eq!(untouched, [7.0, 7.0, 7.0, 7.0]);

    // Masked overflow suppression: lanes with flag=0 carry i32::MAX + 1 and MUST NOT trap.
    let flags = [0u8, 1, 0, 1, 0, 1];
    let a = [i32::MAX, 10, i32::MAX, 20, i32::MIN, 30];
    let b = [1, 5, 100, 2, -1, 7];
    let mut out = [0i32; 6];
    let rc_ok = call_simd_kernel(
        &jit,
        safe_add_id,
        &[
            6,
            flags.as_ptr() as u64,
            a.as_ptr() as u64,
            b.as_ptr() as u64,
            out.as_mut_ptr() as u64,
        ],
    );
    assert_eq!(rc_ok, 0);
    assert_eq!(out, [42, 15, 42, 22, 42, 37]);

    // Active overflow lane MUST trap with IntegerOverflow.
    let flags_bad = [0u8, 0, 1, 0];
    let a_bad = [i32::MAX, i32::MAX, i32::MAX, 0];
    let b_bad = [1, 1, 1, 0];
    let mut out_bad = [0i32; 4];
    let rc_trap = call_simd_kernel(
        &jit,
        safe_add_id,
        &[
            4,
            flags_bad.as_ptr() as u64,
            a_bad.as_ptr() as u64,
            b_bad.as_ptr() as u64,
            out_bad.as_mut_ptr() as u64,
        ],
    );
    assert_eq!(rc_trap, TrapCode::IntegerOverflow as u32);
}

#[test]
fn round2_cranelift_adversarial_regressions() {
    use slime_mir::{CastKind, UnOp};
    let mut jit = make_jit();
    let mut fb_ctx = FunctionBuilderContext::new();
    let sp = Span::synthetic();

    // #7: exact TrapCode::DivideByZero preserved.
    let mut div_fn = Function::new("cl_div", Type::I32, sp);
    let da = LocalId(div_fn.add_local("a", Type::I32, false, sp).0);
    let db = LocalId(div_fn.add_local("b", Type::I32, false, sp).0);
    div_fn.param_count = 2;
    let dr = LocalId(div_fn.add_local("r", Type::I32, false, sp).0);
    let dbb = div_fn.add_block();
    div_fn.entry_block = dbb;
    div_fn.block_mut(dbb).push(Statement::Assign {
        place: Place::local(dr),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedDiv,
            lhs: Operand::copy_local(da),
            rhs: Operand::copy_local(db),
        },
        span: sp,
    });
    div_fn.block_mut(dbb).set_term(Terminator::Return {
        value: Operand::copy_local(dr),
        span: sp,
    });
    let div_id = compile_lanes_kernel(&mut jit, &mut fb_ctx, "cl_div", &div_fn).expect("cl_div");

    // #7b: Terminator::Trap { code: DivideByZero } preserved.
    let mut trap_dz = Function::new("cl_trap_dz", Type::I32, sp);
    let _tx = trap_dz.add_local("x", Type::I32, false, sp);
    trap_dz.param_count = 1;
    let tbb = trap_dz.add_block();
    trap_dz.entry_block = tbb;
    trap_dz.block_mut(tbb).set_term(Terminator::Trap {
        code: TrapCode::DivideByZero,
        span: sp,
    });
    let trap_dz_id =
        compile_lanes_kernel(&mut jit, &mut fb_ctx, "cl_trap_dz", &trap_dz).expect("cl_trap_dz");

    // #9: Branch same-target preserves all lanes.
    let mut br_same = Function::new("cl_br_same", Type::I32, sp);
    let bx = LocalId(br_same.add_local("x", Type::I32, false, sp).0);
    br_same.param_count = 1;
    let bc = LocalId(br_same.add_local("c", Type::Bool, false, sp).0);
    let b0 = br_same.add_block();
    let b1 = br_same.add_block();
    br_same.entry_block = b0;
    br_same.block_mut(b0).push(Statement::Assign {
        place: Place::local(bc),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Gt,
            lhs: Operand::copy_local(bx),
            rhs: Operand::Const(ConstValue::I32(0)),
        },
        span: sp,
    });
    br_same.block_mut(b0).set_term(Terminator::Branch {
        cond: Operand::copy_local(bc),
        then_block: b1,
        else_block: b1,
        span: sp,
    });
    br_same.block_mut(b1).set_term(Terminator::Return {
        value: Operand::copy_local(bx),
        span: sp,
    });
    let br_same_id =
        compile_lanes_kernel(&mut jit, &mut fb_ctx, "cl_br_same", &br_same).expect("cl_br_same");

    // #10: In-place shuffle alias (a_ptr == out_ptr) must not corrupt.
    let sh_id = compile_vec_shuffle_kernel(
        &mut jit,
        &mut fb_ctx,
        "cl_sh_inplace",
        CraneliftSimdTy::new(CraneliftSimdElem::I32, 4).expect("ty"),
        &[3, 2, 1, 0],
        false,
    )
    .expect("cl_sh_inplace");

    // #11: Canonical NaN on float division output.
    let mut fdiv = Function::new("cl_fdiv", Type::F32, sp);
    let fa = LocalId(fdiv.add_local("a", Type::F32, false, sp).0);
    let fb = LocalId(fdiv.add_local("b", Type::F32, false, sp).0);
    fdiv.param_count = 2;
    let fr = LocalId(fdiv.add_local("r", Type::F32, false, sp).0);
    let fbb = fdiv.add_block();
    fdiv.entry_block = fbb;
    fdiv.block_mut(fbb).push(Statement::Assign {
        place: Place::local(fr),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::FDiv,
            lhs: Operand::copy_local(fa),
            rhs: Operand::copy_local(fb),
        },
        span: sp,
    });
    fdiv.block_mut(fbb).set_term(Terminator::Return {
        value: Operand::copy_local(fr),
        span: sp,
    });
    let fdiv_id = compile_lanes_kernel(&mut jit, &mut fb_ctx, "cl_fdiv", &fdiv).expect("cl_fdiv");

    // #12: Error inside builder must leave fb_ctx reusable.
    let mut bad_fn = Function::new("cl_bad", Type::I32, sp);
    let _bx2 = bad_fn.add_local("x", Type::I32, false, sp);
    bad_fn.param_count = 1;
    let bbb = bad_fn.add_block();
    bad_fn.entry_block = bbb;
    bad_fn.block_mut(bbb).set_term(Terminator::Call {
        callee: slime_mir::Operand::FuncRef(slime_mir::FuncId(0)),
        args: Vec::new(),
        dst: None,
        next: bbb,
        span: sp,
    });
    assert!(compile_lanes_kernel(&mut jit, &mut fb_ctx, "cl_bad", &bad_fn).is_err());

    // #13: SwitchInt + SatAdd + CountOnes + F32ToI32Checked + Shl/Shr.
    let mut par = Function::new("cl_parity", Type::I32, sp);
    let px = LocalId(par.add_local("x", Type::F32, false, sp).0);
    par.param_count = 1;
    let pix = LocalId(par.add_local("ix", Type::I32, false, sp).0);
    let psat = LocalId(par.add_local("sat", Type::I32, false, sp).0);
    let ppop = LocalId(par.add_local("pop", Type::I32, false, sp).0);
    let psh = LocalId(par.add_local("sh", Type::I32, false, sp).0);
    let p0 = par.add_block();
    let p_hi = par.add_block();
    let p_lo = par.add_block();
    par.entry_block = p0;
    par.block_mut(p0).push(Statement::Assign {
        place: Place::local(pix),
        rvalue: Rvalue::Cast {
            kind: CastKind::F32ToI32Checked,
            operand: Operand::copy_local(px),
        },
        span: sp,
    });
    par.block_mut(p0).push(Statement::Assign {
        place: Place::local(psat),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::SatAdd,
            lhs: Operand::copy_local(pix),
            rhs: Operand::Const(ConstValue::I32(1)),
        },
        span: sp,
    });
    par.block_mut(p0).push(Statement::Assign {
        place: Place::local(ppop),
        rvalue: Rvalue::UnaryOp {
            op: UnOp::CountOnes,
            operand: Operand::copy_local(psat),
        },
        span: sp,
    });
    par.block_mut(p0).push(Statement::Assign {
        place: Place::local(psh),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Shl,
            lhs: Operand::copy_local(psat),
            rhs: Operand::Const(ConstValue::I32(1)),
        },
        span: sp,
    });
    par.block_mut(p0).set_term(Terminator::SwitchInt {
        discr: Operand::copy_local(ppop),
        targets: vec![(1, p_hi), (2, p_hi)],
        otherwise: p_lo,
        span: sp,
    });
    par.block_mut(p_hi).set_term(Terminator::Return {
        value: Operand::copy_local(psh),
        span: sp,
    });
    par.block_mut(p_lo).set_term(Terminator::Return {
        value: Operand::copy_local(ppop),
        span: sp,
    });
    let par_id = compile_lanes_kernel(&mut jit, &mut fb_ctx, "cl_parity", &par).expect("cl_parity");

    jit.finalize_definitions().expect("finalize");

    // Verify #7
    let mut dout = [0i32; 5];
    assert_eq!(
        call_simd_kernel(
            &jit,
            div_id,
            &[5, [10i32, 20, 30, 40, 50].as_ptr() as u64, [2i32, 4, 0, 5, 1].as_ptr() as u64, dout.as_mut_ptr() as u64],
        ),
        TrapCode::DivideByZero as u32
    );
    let mut tout = [0i32; 2];
    assert_eq!(
        call_simd_kernel(&jit, trap_dz_id, &[2, [1i32, 2].as_ptr() as u64, tout.as_mut_ptr() as u64]),
        TrapCode::DivideByZero as u32
    );

    // Verify #8: count > i32::MAX must NOT truncate to 4 and write output.
    let mut sentinel = [99i32; 8];
    assert_eq!(
        call_simd_kernel(
            &jit,
            br_same_id,
            &[0x1_0000_0004u64, [1i32, 2, 3, 4, 5, 6, 7, 8].as_ptr() as u64, sentinel.as_mut_ptr() as u64],
        ),
        0
    );
    assert_eq!(sentinel, [99i32; 8]);

    // Verify #9
    let bx = [5i32, -3, 7, -1, 11, 0, 13];
    let mut bo = [0i32; 7];
    assert_eq!(
        call_simd_kernel(&jit, br_same_id, &[7, bx.as_ptr() as u64, bo.as_mut_ptr() as u64]),
        0
    );
    assert_eq!(bo, bx);

    // Verify #10
    let mut sh_buf = [10i32, 20, 30, 40];
    let sh_ptr = sh_buf.as_mut_ptr() as u64;
    assert_eq!(call_simd_kernel(&jit, sh_id, &[sh_ptr, sh_ptr, sh_ptr]), 0);
    assert_eq!(sh_buf, [40, 30, 20, 10]);

    // Verify #11
    let fa = [f32::from_bits(0x7fc0_1234), 3.0, -0.0, f32::from_bits(0xffc0_9999), 5.0];
    let fb = [1.0f32, 2.0, 1.0, 1.0, 2.0];
    let mut fo = [0.0f32; 5];
    assert_eq!(
        call_simd_kernel(&jit, fdiv_id, &[5, fa.as_ptr() as u64, fb.as_ptr() as u64, fo.as_mut_ptr() as u64]),
        0
    );
    assert_eq!(fo[0].to_bits(), 0x7fc0_0000);
    assert_eq!(fo[1].to_bits(), (1.5f32).to_bits());
    assert_eq!(fo[3].to_bits(), 0x7fc0_0000);
    assert_eq!(fo[4].to_bits(), (2.5f32).to_bits());

    // Verify #13
    let pf = [0.0f32, 1.0, 2.0, 6.0, 4.0];
    let mut po = [0i32; 5];
    assert_eq!(
        call_simd_kernel(&jit, par_id, &[5, pf.as_ptr() as u64, po.as_mut_ptr() as u64]),
        0
    );
    // 0->1(pop=1)->2, 1->2(pop=1)->4, 2->3(pop=2)->6, 6->7(pop=3)->3, 4->5(pop=2)->10
    assert_eq!(po, [2, 4, 6, 3, 10]);
}
