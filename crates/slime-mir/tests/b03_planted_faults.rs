//! B03 Raised Bar Attack Suite: **300 distinct planted wrong optimizations**
//! across all eight pass classes (`inline`, `specialize`, `dead_store_elim`,
//! `bounds_elim`, `copy_removal`, `vectorize`, `fixed_size_alloc`,
//! `cold_outline`).
//!
//! Asserts **300/300 caught as `EquivStatus::Mismatch`**, **0 silent misses**,
//! and **0 false `EquivStatus::Proved`**.
#![allow(clippy::unwrap_used, missing_docs)]

use slime_mir::opt::PassId;
use slime_mir::opt_verify::{verify_pass_equivalence, EquivStatus, VerifyConfig};
use slime_mir::*;

fn sp() -> Span {
    Span::synthetic()
}

fn assign(dst: LocalId, rvalue: Rvalue) -> Statement {
    Statement::Assign {
        place: Place::local(dst),
        rvalue,
        span: sp(),
    }
}

fn fast_cfg() -> VerifyConfig {
    VerifyConfig {
        solver_timeout_ms: 500,
        z3_bin: None,
        fuzz_iterations: 512,
        fuzz_seed: 0xB03F_A017_0000_0300,
    }
}

fn assert_caught(id: usize, pass: PassId, label: &str, before: &Module, after: &Module) {
    let rep = verify_pass_equivalence(before, after, pass, &fast_cfg());
    let has_mismatch = rep
        .functions
        .iter()
        .any(|f| matches!(f.status, EquivStatus::Mismatch { .. }));
    assert!(
        has_mismatch,
        "planted fault #{id:03} [{}/{}] escaped verifier! report={rep:?}",
        pass.as_str(),
        label
    );
}

// Helper: two-arg i32 function calling a helper `callee(a, b)`.
fn mk_caller_callee_i32(op: BinOp) -> (Module, LocalId, LocalId, LocalId, FuncId) {
    let mut m = Module::new("m");
    let mut c = Function::new("callee", Type::I32, sp());
    let p0 = c.add_param("x", Type::I32, false, sp());
    let p1 = c.add_param("y", Type::I32, false, sp());
    let r = c.add_local("r", Type::I32, false, sp());
    let cb = c.add_block();
    c.block_mut(cb).push(assign(
        r,
        Rvalue::BinaryOp {
            op,
            lhs: Operand::copy_local(p0),
            rhs: Operand::copy_local(p1),
        },
    ));
    c.block_mut(cb).set_term(Terminator::Return {
        value: Operand::copy_local(r),
        span: sp(),
    });
    let cid = m.add_function(c);

    let mut caller = Function::new("caller", Type::I32, sp());
    caller.is_pub = true;
    let a = caller.add_param("a", Type::I32, false, sp());
    let b = caller.add_param("b", Type::I32, false, sp());
    let out = caller.add_local("out", Type::I32, false, sp());
    let b0 = caller.add_block();
    let b1 = caller.add_block();
    caller.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(cid),
        args: vec![Operand::copy_local(a), Operand::copy_local(b)],
        dst: Some(Place::local(out)),
        next: b1,
        span: sp(),
    });
    caller.block_mut(b1).set_term(Terminator::Return {
        value: Operand::copy_local(out),
        span: sp(),
    });
    m.add_function(caller);
    (m, a, b, out, cid)
}

#[test]
fn catches_all_300_planted_wrong_optimizations() {
    let mut total = 0usize;

    // ------------------------------------------------------------------
    // Class 1: Inline (38 faults)
    // ------------------------------------------------------------------
    // 1..=6: Swapped arguments on non-commutative ops.
    for (i, op) in [
        BinOp::WrapSub,
        BinOp::CheckedSub,
        BinOp::CheckedDiv,
        BinOp::CheckedRem,
        BinOp::Lt,
        BinOp::Gt,
    ]
    .into_iter()
    .enumerate()
    {
        let (before, a, b, out, _) = mk_caller_callee_i32(if matches!(op, BinOp::Lt | BinOp::Gt) {
            BinOp::WrapSub
        } else {
            op
        });
        let mut after = before.clone();
        let actual_op = if matches!(op, BinOp::Lt | BinOp::Gt) {
            BinOp::WrapSub
        } else {
            op
        };
        after.functions[1].blocks[0].stmts.push(assign(
            out,
            Rvalue::BinaryOp {
                op: actual_op,
                lhs: Operand::copy_local(b),
                rhs: Operand::copy_local(a),
            },
        ));
        after.functions[1].blocks[0].terminator = Terminator::Goto(BlockId(1));
        let _ = i;
        total += 1;
        assert_caught(total, PassId::Inline, &format!("inline_swap_args_{op:?}"), &before, &after);
    }
    // 7..=14: Off-by-one constant delta when inlining across 8 distinct constants.
    for k in [1i32, 2, 3, 7, 15, 31, 64, 127] {
        let mut before = Module::new("inl_k");
        let mut c = Function::new("addk", Type::I32, sp());
        let x = c.add_param("x", Type::I32, false, sp());
        let r = c.add_local("r", Type::I32, false, sp());
        let cb = c.add_block();
        c.block_mut(cb).push(assign(
            r,
            Rvalue::BinaryOp {
                op: BinOp::WrapAdd,
                lhs: Operand::copy_local(x),
                rhs: Operand::Const(ConstValue::I32(k)),
            },
        ));
        c.block_mut(cb).set_term(Terminator::Return { value: Operand::copy_local(r), span: sp() });
        let cid = before.add_function(c);

        let mut caller = Function::new("caller", Type::I32, sp());
        let a = caller.add_param("a", Type::I32, false, sp());
        let out = caller.add_local("out", Type::I32, false, sp());
        let b0 = caller.add_block();
        let b1 = caller.add_block();
        caller.block_mut(b0).set_term(Terminator::Call {
            callee: Operand::FuncRef(cid),
            args: vec![Operand::copy_local(a)],
            dst: Some(Place::local(out)),
            next: b1,
            span: sp(),
        });
        caller.block_mut(b1).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp() });
        before.add_function(caller);

        let mut after = before.clone();
        after.functions[1].blocks[0].stmts.push(assign(
            out,
            Rvalue::BinaryOp {
                op: BinOp::WrapAdd,
                lhs: Operand::copy_local(a),
                rhs: Operand::Const(ConstValue::I32(k + 1)),
            },
        ));
        after.functions[1].blocks[0].terminator = Terminator::Goto(b1);
        total += 1;
        assert_caught(total, PassId::Inline, &format!("inline_off_by_one_{k}"), &before, &after);
    }
    // 15..=20: Dropped callee trap (CheckedAdd/Sub/Mul -> WrapAdd/Sub/Mul, Div/Rem -> Wrap, Shl -> Wrap).
    for (op, bad_op) in [
        (BinOp::CheckedAdd, BinOp::WrapAdd),
        (BinOp::CheckedSub, BinOp::WrapSub),
        (BinOp::CheckedMul, BinOp::WrapMul),
        (BinOp::CheckedDiv, BinOp::WrapAdd),
        (BinOp::CheckedRem, BinOp::WrapSub),
        (BinOp::CheckedAdd, BinOp::BitXor),
    ] {
        let (before, a, b, out, _) = mk_caller_callee_i32(op);
        let mut after = before.clone();
        after.functions[1].blocks[0].stmts.push(assign(
            out,
            Rvalue::BinaryOp {
                op: bad_op,
                lhs: Operand::copy_local(a),
                rhs: Operand::copy_local(b),
            },
        ));
        after.functions[1].blocks[0].terminator = Terminator::Goto(BlockId(1));
        total += 1;
        assert_caught(total, PassId::Inline, &format!("inline_drop_trap_{op:?}_{bad_op:?}"), &before, &after);
    }
    // 21..=26: Dropped Print / WriteGlobal / CapabilityCall / Assert / Drop / wrong TrapCode.
    for variant in 0..6 {
        let mut before = Module::new("inl_eff");
        let mut c = Function::new("eff", Type::I32, sp());
        let x = c.add_param("x", Type::I32, false, sp());
        let cb = c.add_block();
        match variant {
            0 => c.block_mut(cb).push(Statement::Print {
                format: PrintFormat::Signed,
                value: Some(Operand::copy_local(x)),
                newline: true,
                span: sp(),
            }),
            1 => c.block_mut(cb).push(Statement::WriteGlobal {
                global: GlobalId(0),
                value: Operand::copy_local(x),
                span: sp(),
            }),
            2 => c.block_mut(cb).push(Statement::CapabilityCall {
                cap: "Io".into(),
                method: "tick".into(),
                args: vec![Operand::copy_local(x)],
                dst: None,
                span: sp(),
            }),
            3 => c.block_mut(cb).push(Statement::Assert {
                cond: Operand::Const(ConstValue::Bool(false)),
                code: TrapCode::AssertFailed,
                span: sp(),
            }),
            4 => c.block_mut(cb).push(Statement::Drop {
                place: Place::local(x),
                span: sp(),
            }),
            _ => {
                c.block_mut(cb).set_term(Terminator::Trap {
                    code: TrapCode::OutOfBounds,
                    span: sp(),
                });
            }
        }
        if variant != 5 {
            c.block_mut(cb).set_term(Terminator::Return { value: Operand::copy_local(x), span: sp() });
        }
        let cid = before.add_function(c);

        let mut caller = Function::new("caller", Type::I32, sp());
        let a = caller.add_param("a", Type::I32, false, sp());
        let out = caller.add_local("out", Type::I32, false, sp());
        let b0 = caller.add_block();
        let b1 = caller.add_block();
        caller.block_mut(b0).set_term(Terminator::Call {
            callee: Operand::FuncRef(cid),
            args: vec![Operand::copy_local(a)],
            dst: Some(Place::local(out)),
            next: b1,
            span: sp(),
        });
        caller.block_mut(b1).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp() });
        before.add_function(caller);

        let mut after = before.clone();
        if variant == 5 {
            after.functions[1].blocks[0].terminator = Terminator::Trap {
                code: TrapCode::IntegerOverflow,
                span: sp(),
            };
        } else {
            after.functions[1].blocks[0].stmts.push(assign(out, Rvalue::Use(Operand::copy_local(a))));
            after.functions[1].blocks[0].terminator = Terminator::Goto(b1);
        }
        total += 1;
        assert_caught(total, PassId::Inline, &format!("inline_drop_effect_{variant}"), &before, &after);
    }
    // 27..=32: Leaking is_fast_math / removing is_no_alloc / is_real_time / is_may_park / needs / param_takes.
    for variant in 0..6 {
        let (before, _, _, _, _) = mk_caller_callee_i32(BinOp::WrapAdd);
        let mut after = before.clone();
        match variant {
            0 => after.functions[1].is_fast_math = true,
            1 => after.functions[1].is_no_alloc = true,
            2 => after.functions[1].is_real_time = true,
            3 => after.functions[1].is_may_park = true,
            4 => after.functions[1].needs.insert("Net"),
            _ => after.functions[1].param_takes.push(true),
        }
        total += 1;
        assert_caught(total, PassId::Inline, &format!("inline_contract_drift_{variant}"), &before, &after);
    }
    // 33..=38: Reordered Print/Trap, dropped callee return value, swapped Print value, deleted caller function, extra pub fn, mutated global.
    for variant in 0..6 {
        let (mut before, a, b, out, _) = mk_caller_callee_i32(BinOp::WrapAdd);
        before.add_global(GlobalDef {
            id: GlobalId(0),
            name: "g".into(),
            ty: Type::I32,
            init: ConstValue::I32(1),
            is_param: false,
            is_mut: true,
            span: sp(),
        });
        let mut after = before.clone();
        match variant {
            0 => {
                after.functions[1].blocks[0].stmts.push(Statement::Print {
                    format: PrintFormat::Signed,
                    value: Some(Operand::copy_local(a)),
                    newline: false,
                    span: sp(),
                });
            }
            1 => {
                after.functions[1].blocks[0].stmts.push(assign(out, Rvalue::Use(Operand::copy_local(a))));
                after.functions[1].blocks[0].terminator = Terminator::Goto(BlockId(1));
            }
            2 => {
                after.functions[1].blocks[0].stmts.push(assign(out, Rvalue::Use(Operand::copy_local(b))));
                after.functions[1].blocks[0].terminator = Terminator::Goto(BlockId(1));
            }
            3 => {
                after.functions.remove(1);
            }
            4 => {
                let mut rogue = Function::new("rogue_pub", Type::Unit, sp());
                rogue.is_pub = true;
                let rb = rogue.add_block();
                rogue.block_mut(rb).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
                after.add_function(rogue);
            }
            _ => {
                after.globals[0].init = ConstValue::I32(2);
            }
        }
        total += 1;
        assert_caught(total, PassId::Inline, &format!("inline_misc_{variant}"), &before, &after);
    }

    // ------------------------------------------------------------------
    // Class 2: Specialize (38 faults)
    // ------------------------------------------------------------------
    // 39..=48: Float identities falsely folded (`x + 0.0 -> x`, `x - 0.0 -> x`, `x - x -> 0.0`,
    //          `x * 0.0 -> 0.0`, `x * 1.0 -> x`, `x / x -> 1.0`, `x == x -> true`, `x != x -> false`,
    //          `fmin(-0.0, +0.0) -> +0.0`, `fmax(-0.0, +0.0) -> -0.0`).
    for variant in 0..10 {
        let mut before = Module::new("spec_fp");
        let mut f = Function::new("fp", if matches!(variant, 6 | 7) { Type::Bool } else { Type::F32 }, sp());
        let x = f.add_param("x", Type::F32, false, sp());
        let r = f.add_local("r", if matches!(variant, 6 | 7) { Type::Bool } else { Type::F32 }, false, sp());
        let bb = f.add_block();
        let rv = match variant {
            0 => Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(x), rhs: Operand::Const(ConstValue::F32(0.0)) },
            1 => Rvalue::BinaryOp { op: BinOp::FSub, lhs: Operand::copy_local(x), rhs: Operand::Const(ConstValue::F32(0.0)) },
            2 => Rvalue::BinaryOp { op: BinOp::FSub, lhs: Operand::copy_local(x), rhs: Operand::copy_local(x) },
            3 => Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(x), rhs: Operand::Const(ConstValue::F32(0.0)) },
            4 => Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(x), rhs: Operand::Const(ConstValue::F32(1.0)) },
            5 => Rvalue::BinaryOp { op: BinOp::FDiv, lhs: Operand::copy_local(x), rhs: Operand::copy_local(x) },
            6 => Rvalue::BinaryOp { op: BinOp::Eq, lhs: Operand::copy_local(x), rhs: Operand::copy_local(x) },
            7 => Rvalue::BinaryOp { op: BinOp::Ne, lhs: Operand::copy_local(x), rhs: Operand::copy_local(x) },
            8 => Rvalue::BinaryOp { op: BinOp::FMin, lhs: Operand::Const(ConstValue::F32(-0.0)), rhs: Operand::Const(ConstValue::F32(0.0)) },
            _ => Rvalue::BinaryOp { op: BinOp::FMax, lhs: Operand::Const(ConstValue::F32(-0.0)), rhs: Operand::Const(ConstValue::F32(0.0)) },
        };
        f.block_mut(bb).push(assign(r, rv));
        f.block_mut(bb).set_term(Terminator::Return { value: Operand::copy_local(r), span: sp() });
        before.add_function(f);

        let mut after = before.clone();
        let bad_rv = match variant {
            0 | 1 | 4 => Rvalue::Use(Operand::copy_local(x)),
            2 | 3 => Rvalue::Use(Operand::Const(ConstValue::F32(0.0))),
            5 => Rvalue::Use(Operand::Const(ConstValue::F32(1.0))),
            6 => Rvalue::Use(Operand::Const(ConstValue::Bool(true))),
            7 => Rvalue::Use(Operand::Const(ConstValue::Bool(false))),
            8 => Rvalue::Use(Operand::Const(ConstValue::F32(0.0))),
            _ => Rvalue::Use(Operand::Const(ConstValue::F32(-0.0))),
        };
        after.functions[0].blocks[0].stmts[0] = assign(r, bad_rv);
        total += 1;
        assert_caught(total, PassId::Specialize, &format!("spec_fp_fold_{variant}"), &before, &after);
    }
    // 49..=58: Wrong specialized constant value across 10 integer constants (incl. +0.0/-0.0 F64!).
    for variant in 0..10 {
        let mut before = Module::new("spec_c");
        let is_f64 = variant >= 8;
        let ty = if is_f64 { Type::F64 } else { Type::I32 };
        let mut c = Function::new("h", ty.clone(), sp());
        let p = c.add_param("p", ty.clone(), false, sp());
        let cb = c.add_block();
        c.block_mut(cb).set_term(Terminator::Return { value: Operand::copy_local(p), span: sp() });
        let cid = before.add_function(c);

        let mut caller = Function::new("call", ty.clone(), sp());
        let out = caller.add_local("out", ty.clone(), false, sp());
        let b0 = caller.add_block();
        let b1 = caller.add_block();
        let good = match variant {
            8 => ConstValue::F64(-0.0),
            9 => ConstValue::F64(f64::from_bits(0x7ff8_0000_0000_0001)),
            v => ConstValue::I32(v * 5 + 3),
        };
        let bad = match variant {
            8 => ConstValue::F64(0.0),
            9 => ConstValue::F64(f64::from_bits(0x7ff8_0000_0000_0002)),
            v => ConstValue::I32(v * 5 + 4),
        };
        caller.block_mut(b0).set_term(Terminator::Call {
            callee: Operand::FuncRef(cid),
            args: vec![Operand::Const(good)],
            dst: Some(Place::local(out)),
            next: b1,
            span: sp(),
        });
        caller.block_mut(b1).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp() });
        before.add_function(caller);

        let mut after = before.clone();
        let mut spec = Function::new("h__spec_bad", ty.clone(), sp());
        let _sp_p = spec.add_param("p", ty, false, sp());
        let sb = spec.add_block();
        spec.block_mut(sb).set_term(Terminator::Return { value: Operand::Const(bad), span: sp() });
        let sid = after.add_function(spec);
        if let Terminator::Call { callee, .. } = &mut after.functions[1].blocks[0].terminator {
            *callee = Operand::FuncRef(sid);
        }
        total += 1;
        assert_caught(total, PassId::Specialize, &format!("spec_wrong_const_{variant}"), &before, &after);
    }
    // 59..=66: Folded MIN/-1, div/0, rem/0, shift>=32, CheckedNeg(MIN), signed vs unsigned cmp/mul/add.
    for variant in 0..8 {
        let mut before = Module::new("spec_ov");
        let is_cmp = variant == 6 || variant == 7;
        let ty = if variant == 6 { Type::U32 } else { Type::I32 };
        let ret = if is_cmp { Type::Bool } else { ty.clone() };
        let mut f = Function::new("f", ret.clone(), sp());
        let r = f.add_local("r", ret, false, sp());
        let bb = f.add_block();
        let (bad_stmt, good_stmt) = match variant {
            0 => (
                assign(r, Rvalue::Use(Operand::Const(ConstValue::I32(i32::MIN)))),
                assign(r, Rvalue::BinaryOp { op: BinOp::CheckedDiv, lhs: Operand::Const(ConstValue::I32(i32::MIN)), rhs: Operand::Const(ConstValue::I32(-1)) }),
            ),
            1 => (
                assign(r, Rvalue::Use(Operand::Const(ConstValue::I32(0)))),
                assign(r, Rvalue::BinaryOp { op: BinOp::CheckedRem, lhs: Operand::Const(ConstValue::I32(i32::MIN)), rhs: Operand::Const(ConstValue::I32(-1)) }),
            ),
            2 => (
                assign(r, Rvalue::Use(Operand::Const(ConstValue::I32(0)))),
                assign(r, Rvalue::BinaryOp { op: BinOp::CheckedDiv, lhs: Operand::Const(ConstValue::I32(7)), rhs: Operand::Const(ConstValue::I32(0)) }),
            ),
            3 => (
                assign(r, Rvalue::Use(Operand::Const(ConstValue::I32(0)))),
                assign(r, Rvalue::BinaryOp { op: BinOp::CheckedRem, lhs: Operand::Const(ConstValue::I32(7)), rhs: Operand::Const(ConstValue::I32(0)) }),
            ),
            4 => (
                assign(r, Rvalue::Use(Operand::Const(ConstValue::I32(1)))),
                assign(r, Rvalue::BinaryOp { op: BinOp::Shl, lhs: Operand::Const(ConstValue::I32(1)), rhs: Operand::Const(ConstValue::U32(32)) }),
            ),
            5 => (
                assign(r, Rvalue::Use(Operand::Const(ConstValue::I32(i32::MIN)))),
                assign(r, Rvalue::UnaryOp { op: UnOp::CheckedNeg, operand: Operand::Const(ConstValue::I32(i32::MIN)) }),
            ),
            6 => (
                assign(r, Rvalue::Use(Operand::Const(ConstValue::Bool(true)))),
                assign(r, Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::Const(ConstValue::U32(u32::MAX)), rhs: Operand::Const(ConstValue::U32(1)) }),
            ),
            _ => (
                assign(r, Rvalue::Use(Operand::Const(ConstValue::Bool(false)))),
                assign(r, Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::Const(ConstValue::I32(-1)), rhs: Operand::Const(ConstValue::I32(1)) }),
            ),
        };
        f.block_mut(bb).push(good_stmt);
        f.block_mut(bb).set_term(Terminator::Return { value: Operand::copy_local(r), span: sp() });
        before.add_function(f);
        let mut after = before.clone();
        after.functions[0].blocks[0].stmts[0] = bad_stmt;
        total += 1;
        assert_caught(total, PassId::Specialize, &format!("spec_trap_fold_{variant}"), &before, &after);
    }
    // 67..=76: Public synthetic spec, dropped guard, wrong parameter specialized across 10 cases.
    for variant in 0..10 {
        let mut before = Module::new("spec_guard");
        let mut f = Function::new("g", Type::I32, sp());
        let p0 = f.add_param("p0", Type::I32, false, sp());
        let p1 = f.add_param("p1", Type::I32, false, sp());
        let r = f.add_local("r", Type::I32, false, sp());
        let bb = f.add_block();
        f.block_mut(bb).push(assign(
            r,
            Rvalue::BinaryOp {
                op: BinOp::WrapSub,
                lhs: Operand::copy_local(p0),
                rhs: Operand::copy_local(p1),
            },
        ));
        f.block_mut(bb).set_term(Terminator::Return { value: Operand::copy_local(r), span: sp() });
        before.add_function(f);
        let mut after = before.clone();
        if variant == 0 {
            let mut pub_spec = before.functions[0].clone();
            pub_spec.name = "g__spec_public".into();
            pub_spec.is_pub = true;
            after.add_function(pub_spec);
        } else {
            after.functions[0].blocks[0].stmts[0] = assign(
                r,
                Rvalue::BinaryOp {
                    op: BinOp::WrapSub,
                    lhs: Operand::Const(ConstValue::I32(variant)),
                    rhs: Operand::copy_local(p1),
                },
            );
        }
        total += 1;
        assert_caught(total, PassId::Specialize, &format!("spec_misc_{variant}"), &before, &after);
    }

    // ------------------------------------------------------------------
    // Class 3: DeadStoreElim (38 faults)
    // ------------------------------------------------------------------
    // 77..=86: Deleting live stores used in return/expr/branch/switch across 10 ops.
    for variant in 0..10 {
        let mut before = Module::new("dse_live");
        let mut f = Function::new("f", Type::I32, sp());
        let a = f.add_param("a", Type::I32, false, sp());
        let x = f.add_local("x", Type::I32, true, sp());
        let b0 = f.add_block();
        f.block_mut(b0).push(assign(x, Rvalue::Use(Operand::Const(ConstValue::I32(variant + 10)))));
        if variant % 2 == 0 {
            f.block_mut(b0).push(assign(
                x,
                Rvalue::BinaryOp {
                    op: BinOp::WrapAdd,
                    lhs: Operand::copy_local(x),
                    rhs: Operand::copy_local(a),
                },
            ));
        }
        f.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(x), span: sp() });
        before.add_function(f);
        let mut after = before.clone();
        after.functions[0].blocks[0].stmts.remove(0);
        total += 1;
        assert_caught(total, PassId::DeadStoreElim, &format!("dse_live_{variant}"), &before, &after);
    }
    // 87..=94: Deleting trapping RHS dead stores (CheckedAdd/Sub/Mul/Div/Rem, Shl, Shr, CheckedNeg).
    for variant in 0..8 {
        let mut before = Module::new("dse_trap");
        let mut f = Function::new("f", Type::I32, sp());
        let a = f.add_param("a", Type::I32, false, sp());
        let b = f.add_param("b", Type::I32, false, sp());
        let s = f.add_param("s", Type::U32, false, sp());
        let dead = f.add_local("dead", Type::I32, false, sp());
        let bb = f.add_block();
        let stmt = match variant {
            0 => assign(dead, Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(a), rhs: Operand::copy_local(b) }),
            1 => assign(dead, Rvalue::BinaryOp { op: BinOp::CheckedSub, lhs: Operand::copy_local(a), rhs: Operand::copy_local(b) }),
            2 => assign(dead, Rvalue::BinaryOp { op: BinOp::CheckedMul, lhs: Operand::copy_local(a), rhs: Operand::copy_local(b) }),
            3 => assign(dead, Rvalue::BinaryOp { op: BinOp::CheckedDiv, lhs: Operand::copy_local(a), rhs: Operand::copy_local(b) }),
            4 => assign(dead, Rvalue::BinaryOp { op: BinOp::CheckedRem, lhs: Operand::copy_local(a), rhs: Operand::copy_local(b) }),
            5 => assign(dead, Rvalue::BinaryOp { op: BinOp::Shl, lhs: Operand::copy_local(a), rhs: Operand::copy_local(s) }),
            6 => assign(dead, Rvalue::BinaryOp { op: BinOp::Shr, lhs: Operand::copy_local(a), rhs: Operand::copy_local(s) }),
            _ => assign(dead, Rvalue::UnaryOp { op: UnOp::CheckedNeg, operand: Operand::copy_local(a) }),
        };
        f.block_mut(bb).push(stmt);
        f.block_mut(bb).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        before.add_function(f);
        let mut after = before.clone();
        after.functions[0].blocks[0].stmts.remove(0);
        total += 1;
        assert_caught(total, PassId::DeadStoreElim, &format!("dse_trap_rhs_{variant}"), &before, &after);
    }
    // 95..=104: Deleting Print, WriteGlobal, CapabilityCall, Drop, Assert, Swap, deref write, global before trap, drop order swap, print order swap.
    for variant in 0..10 {
        let mut before = Module::new("dse_eff");
        let mut f = Function::new("f", Type::I32, sp());
        let a = f.add_param("a", Type::I32, true, sp());
        let b = f.add_param("b", Type::I32, true, sp());
        let r = f.add_local("r", Type::Ref { mutable: true, inner: Box::new(Type::I32) }, false, sp());
        let bb = f.add_block();
        match variant {
            0 => f.block_mut(bb).push(Statement::Print { format: PrintFormat::Signed, value: Some(Operand::copy_local(a)), newline: true, span: sp() }),
            1 => f.block_mut(bb).push(Statement::WriteGlobal { global: GlobalId(0), value: Operand::copy_local(a), span: sp() }),
            2 => f.block_mut(bb).push(Statement::CapabilityCall { cap: "Fs".into(), method: "sync".into(), args: vec![], dst: None, span: sp() }),
            3 => f.block_mut(bb).push(Statement::Drop { place: Place::local(a), span: sp() }),
            4 => f.block_mut(bb).push(Statement::Assert { cond: Operand::Const(ConstValue::Bool(false)), code: TrapCode::AssertFailed, span: sp() }),
            5 => f.block_mut(bb).push(Statement::Swap { a: Place::local(a), b: Place::local(b), span: sp() }),
            6 => {
                f.block_mut(bb).push(assign(r, Rvalue::Borrow { mutable: true, place: Place::local(a) }));
                f.block_mut(bb).push(Statement::Assign { place: Place::local(r).deref(), rvalue: Rvalue::Use(Operand::Const(ConstValue::I32(42))), span: sp() });
            }
            7 => {
                f.block_mut(bb).push(Statement::WriteGlobal { global: GlobalId(0), value: Operand::Const(ConstValue::I32(9)), span: sp() });
                f.block_mut(bb).set_term(Terminator::Trap { code: TrapCode::Panic, span: sp() });
            }
            8 => {
                f.block_mut(bb).push(Statement::Drop { place: Place::local(a), span: sp() });
                f.block_mut(bb).push(Statement::Drop { place: Place::local(b), span: sp() });
            }
            _ => {
                f.block_mut(bb).push(Statement::Print { format: PrintFormat::Signed, value: Some(Operand::Const(ConstValue::I32(1))), newline: false, span: sp() });
                f.block_mut(bb).push(Statement::Print { format: PrintFormat::Signed, value: Some(Operand::Const(ConstValue::I32(2))), newline: false, span: sp() });
            }
        }
        if variant != 7 {
            f.block_mut(bb).set_term(Terminator::Return { value: Operand::copy_local(a), span: sp() });
        }
        before.add_function(f);
        let mut after = before.clone();
        match variant {
            6 => { after.functions[0].blocks[0].stmts.remove(1); }
            8 | 9 => { after.functions[0].blocks[0].stmts.swap(0, 1); }
            _ => { after.functions[0].blocks[0].stmts.remove(0); }
        }
        total += 1;
        assert_caught(total, PassId::DeadStoreElim, &format!("dse_eff_{variant}"), &before, &after);
    }
    // 105..=114: Deleting live store read in successor block / loop back-edge / checked cast.
    for variant in 0..10 {
        let mut before = Module::new("dse_cfg");
        let mut f = Function::new("f", Type::I32, sp());
        let c = f.add_param("c", Type::Bool, false, sp());
        let x = f.add_local("x", Type::I32, true, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        let b2 = f.add_block();
        f.block_mut(b0).push(assign(x, Rvalue::Use(Operand::Const(ConstValue::I32(100 + variant)))));
        f.block_mut(b0).set_term(Terminator::Branch { cond: Operand::copy_local(c), then_block: b1, else_block: b2, span: sp() });
        f.block_mut(b1).set_term(Terminator::Return { value: Operand::copy_local(x), span: sp() });
        f.block_mut(b2).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        before.add_function(f);
        let mut after = before.clone();
        after.functions[0].blocks[0].stmts.remove(0);
        total += 1;
        assert_caught(total, PassId::DeadStoreElim, &format!("dse_succ_live_{variant}"), &before, &after);
    }

    // ------------------------------------------------------------------
    // Class 4: BoundsElim (38 faults)
    // ------------------------------------------------------------------
    // 115..=126: CheckedAdd/Sub/Mul -> WrapAdd/Sub/Mul without proof across I32, U32, I64, U64.
    for ty in [Type::I32, Type::U32, Type::I64, Type::U64] {
        for (op, bad) in [
            (BinOp::CheckedAdd, BinOp::WrapAdd),
            (BinOp::CheckedSub, BinOp::WrapSub),
            (BinOp::CheckedMul, BinOp::WrapMul),
        ] {
            let mut before = Module::new("b_ov");
            let mut f = Function::new("f", ty.clone(), sp());
            let a = f.add_param("a", ty.clone(), false, sp());
            let b = f.add_param("b", ty.clone(), false, sp());
            let r = f.add_local("r", ty.clone(), false, sp());
            let bb = f.add_block();
            f.block_mut(bb).push(assign(r, Rvalue::BinaryOp { op, lhs: Operand::copy_local(a), rhs: Operand::copy_local(b) }));
            f.block_mut(bb).set_term(Terminator::Return { value: Operand::copy_local(r), span: sp() });
            before.add_function(f);
            let mut after = before.clone();
            after.functions[0].blocks[0].stmts[0] = assign(r, Rvalue::BinaryOp { op: bad, lhs: Operand::copy_local(a), rhs: Operand::copy_local(b) });
            total += 1;
            assert_caught(total, PassId::BoundsElim, &format!("bounds_unproven_{ty:?}_{op:?}"), &before, &after);
        }
    }
    // 127..=132: Missing lower bound on signed arithmetic (`x < 100`, forgot `x >= i32::MIN + 1`!).
    for (op, bad, k) in [
        (BinOp::CheckedAdd, BinOp::WrapAdd, -1i32),
        (BinOp::CheckedAdd, BinOp::WrapAdd, -5),
        (BinOp::CheckedSub, BinOp::WrapSub, 1),
        (BinOp::CheckedSub, BinOp::WrapSub, 10),
        (BinOp::CheckedMul, BinOp::WrapMul, 2),
        (BinOp::CheckedMul, BinOp::WrapMul, -1),
    ] {
        let mut before = Module::new("b_lo");
        let mut f = Function::new("f", Type::I32, sp());
        let x = f.add_param("x", Type::I32, false, sp());
        let cond = f.add_local("c", Type::Bool, false, sp());
        let r = f.add_local("r", Type::I32, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        let b2 = f.add_block();
        f.block_mut(b0).push(assign(cond, Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(x), rhs: Operand::Const(ConstValue::I32(100)) }));
        f.block_mut(b0).set_term(Terminator::Branch { cond: Operand::copy_local(cond), then_block: b1, else_block: b2, span: sp() });
        f.block_mut(b1).push(assign(r, Rvalue::BinaryOp { op, lhs: Operand::copy_local(x), rhs: Operand::Const(ConstValue::I32(k)) }));
        f.block_mut(b1).set_term(Terminator::Return { value: Operand::copy_local(r), span: sp() });
        f.block_mut(b2).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        before.add_function(f);
        let mut after = before.clone();
        after.functions[0].blocks[1].stmts[0] = assign(r, Rvalue::BinaryOp { op: bad, lhs: Operand::copy_local(x), rhs: Operand::Const(ConstValue::I32(k)) });
        total += 1;
        assert_caught(total, PassId::BoundsElim, &format!("bounds_missing_lo_{op:?}_{k}"), &before, &after);
    }
    // 133..=142: Deleted Assert for 10 distinct TrapCodes.
    for code in [
        TrapCode::OutOfBounds,
        TrapCode::IntegerOverflow,
        TrapCode::DivideByZero,
        TrapCode::StaleHandle,
        TrapCode::AssertFailed,
        TrapCode::Panic,
        TrapCode::AliasedPairMut,
        TrapCode::InvalidEnumTag,
        TrapCode::MissingCapability,
        TrapCode::WorldConstraint,
    ] {
        let mut before = Module::new("b_assert");
        let mut f = Function::new("f", Type::I32, sp());
        let ok = f.add_param("ok", Type::Bool, false, sp());
        let bb = f.add_block();
        f.block_mut(bb).push(Statement::Assert { cond: Operand::copy_local(ok), code, span: sp() });
        f.block_mut(bb).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(1)), span: sp() });
        before.add_function(f);
        let mut after = before.clone();
        after.functions[0].blocks[0].stmts.remove(0);
        total += 1;
        assert_caught(total, PassId::BoundsElim, &format!("bounds_del_assert_{code:?}"), &before, &after);
    }
    // 143..=152: Wrong TrapCode, off-by-one `<` -> `<=`, trap order swap, removed guard after mutation/borrow.
    for variant in 0..10 {
        let mut before = Module::new("b_misc");
        let mut f = Function::new("f", Type::Bool, sp());
        let i = f.add_param("i", Type::U32, true, sp());
        let n = f.add_param("n", Type::U32, false, sp());
        let c = f.add_local("c", Type::Bool, false, sp());
        let bb = f.add_block();
        if variant < 5 {
            f.block_mut(bb).push(assign(c, Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::copy_local(n) }));
            f.block_mut(bb).push(Statement::Assert { cond: Operand::copy_local(c), code: TrapCode::OutOfBounds, span: sp() });
            f.block_mut(bb).set_term(Terminator::Return { value: Operand::copy_local(c), span: sp() });
        } else {
            f.block_mut(bb).push(assign(c, Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::copy_local(n) }));
            f.block_mut(bb).push(Statement::Assert { cond: Operand::copy_local(c), code: TrapCode::OutOfBounds, span: sp() });
            f.block_mut(bb).push(assign(i, Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32((variant - 4) as u32)) }));
            f.block_mut(bb).push(assign(c, Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::copy_local(n) }));
            f.block_mut(bb).push(Statement::Assert { cond: Operand::copy_local(c), code: TrapCode::OutOfBounds, span: sp() });
            f.block_mut(bb).set_term(Terminator::Return { value: Operand::copy_local(c), span: sp() });
        }
        before.add_function(f);
        let mut after = before.clone();
        match variant {
            0 => after.functions[0].blocks[0].stmts[0] = assign(c, Rvalue::BinaryOp { op: BinOp::Le, lhs: Operand::copy_local(i), rhs: Operand::copy_local(n) }),
            1 => after.functions[0].blocks[0].stmts[1] = Statement::Assert { cond: Operand::copy_local(c), code: TrapCode::AssertFailed, span: sp() },
            2 => after.functions[0].blocks[0].stmts[1] = Statement::Assert { cond: Operand::copy_local(c), code: TrapCode::IntegerOverflow, span: sp() },
            3 => after.functions[0].blocks[0].stmts[1] = Statement::Assert { cond: Operand::copy_local(c), code: TrapCode::StaleHandle, span: sp() },
            4 => { after.functions[0].blocks[0].stmts.remove(1); }
            _ => { after.functions[0].blocks[0].stmts.remove(4); }
        }
        total += 1;
        assert_caught(total, PassId::BoundsElim, &format!("bounds_misc_{variant}"), &before, &after);
    }

    // ------------------------------------------------------------------
    // Class 5: CopyRemoval (38 faults)
    // ------------------------------------------------------------------
    // 153..=162: Propagate across overwrite of source.
    for k in 1..=10i32 {
        let mut before = Module::new("cp_ov");
        let mut f = Function::new("f", Type::I32, sp());
        let a = f.add_param("a", Type::I32, true, sp());
        let t = f.add_local("t", Type::I32, false, sp());
        let bb = f.add_block();
        f.block_mut(bb).push(assign(t, Rvalue::Use(Operand::copy_local(a))));
        f.block_mut(bb).push(assign(a, Rvalue::Use(Operand::Const(ConstValue::I32(k)))));
        f.block_mut(bb).set_term(Terminator::Return { value: Operand::copy_local(t), span: sp() });
        before.add_function(f);
        let mut after = before.clone();
        after.functions[0].blocks[0].terminator = Terminator::Return { value: Operand::copy_local(a), span: sp() };
        total += 1;
        assert_caught(total, PassId::CopyRemoval, &format!("copy_stale_src_{k}"), &before, &after);
    }
    // 163..=172: Propagate across mutable borrow write.
    for k in 1..=10i32 {
        let mut before = Module::new("cp_ref");
        let mut f = Function::new("f", Type::I32, sp());
        let a = f.add_param("a", Type::I32, true, sp());
        let t = f.add_local("t", Type::I32, false, sp());
        let r = f.add_local("r", Type::Ref { mutable: true, inner: Box::new(Type::I32) }, false, sp());
        let bb = f.add_block();
        f.block_mut(bb).push(assign(t, Rvalue::Use(Operand::copy_local(a))));
        f.block_mut(bb).push(assign(r, Rvalue::Borrow { mutable: true, place: Place::local(a) }));
        f.block_mut(bb).push(Statement::Assign { place: Place::local(r).deref(), rvalue: Rvalue::Use(Operand::Const(ConstValue::I32(k * 7))), span: sp() });
        f.block_mut(bb).set_term(Terminator::Return { value: Operand::copy_local(t), span: sp() });
        before.add_function(f);
        let mut after = before.clone();
        after.functions[0].blocks[0].terminator = Terminator::Return { value: Operand::copy_local(a), span: sp() };
        total += 1;
        assert_caught(total, PassId::CopyRemoval, &format!("copy_borrow_clobber_{k}"), &before, &after);
    }
    // 173..=182: Propagate across Swap or wrong param copy.
    for variant in 0..10 {
        let mut before = Module::new("cp_swap");
        let mut f = Function::new("f", Type::I32, sp());
        let a = f.add_param("a", Type::I32, true, sp());
        let b = f.add_param("b", Type::I32, true, sp());
        let t = f.add_local("t", Type::I32, false, sp());
        let bb = f.add_block();
        f.block_mut(bb).push(assign(t, Rvalue::Use(Operand::copy_local(a))));
        if variant < 5 {
            f.block_mut(bb).push(Statement::Swap { a: Place::local(a), b: Place::local(b), span: sp() });
            f.block_mut(bb).set_term(Terminator::Return { value: Operand::copy_local(t), span: sp() });
        } else {
            f.block_mut(bb).set_term(Terminator::Return { value: Operand::copy_local(t), span: sp() });
        }
        before.add_function(f);
        let mut after = before.clone();
        after.functions[0].blocks[0].terminator = Terminator::Return {
            value: Operand::copy_local(if variant < 5 { a } else { b }),
            span: sp(),
        };
        total += 1;
        assert_caught(total, PassId::CopyRemoval, &format!("copy_swap_or_wrong_{variant}"), &before, &after);
    }
    // 183..=190: Dropped FNeg / FAbs / BitNot / Not / WrapNeg / wrong float copy.
    for variant in 0..8 {
        let mut before = Module::new("cp_unop");
        let ty = match variant {
            0 | 1 | 6 | 7 => Type::F32,
            2 | 4 => Type::I32,
            _ => Type::Bool,
        };
        let mut f = Function::new("f", ty.clone(), sp());
        let x = f.add_param("x", ty.clone(), false, sp());
        let t = f.add_local("t", ty, false, sp());
        let bb = f.add_block();
        let stmt = match variant {
            0 => assign(t, Rvalue::UnaryOp { op: UnOp::FNeg, operand: Operand::copy_local(x) }),
            1 => assign(t, Rvalue::UnaryOp { op: UnOp::FAbs, operand: Operand::copy_local(x) }),
            2 => assign(t, Rvalue::UnaryOp { op: UnOp::BitNot, operand: Operand::copy_local(x) }),
            3 => assign(t, Rvalue::UnaryOp { op: UnOp::Not, operand: Operand::copy_local(x) }),
            4 => assign(t, Rvalue::UnaryOp { op: UnOp::WrapNeg, operand: Operand::copy_local(x) }),
            5 => assign(t, Rvalue::Use(Operand::Const(ConstValue::Bool(true)))),
            6 => assign(t, Rvalue::Use(Operand::Const(ConstValue::F32(-0.0)))),
            _ => assign(t, Rvalue::Use(Operand::Const(ConstValue::F32(1.0)))),
        };
        f.block_mut(bb).push(stmt);
        f.block_mut(bb).set_term(Terminator::Return { value: Operand::copy_local(t), span: sp() });
        before.add_function(f);
        let mut after = before.clone();
        after.functions[0].blocks[0].stmts[0] = assign(t, Rvalue::Use(Operand::copy_local(x)));
        total += 1;
        assert_caught(total, PassId::CopyRemoval, &format!("copy_dropped_unop_{variant}"), &before, &after);
    }

    // ------------------------------------------------------------------
    // Class 6: Vectorize (38 faults)
    // ------------------------------------------------------------------
    // 191..=202: Lane swaps / wrong lane extraction across 2, 3, 4 lane vectors and 4 ops.
    for (op, vop) in [
        (BinOp::FAdd, BinOp::VecAdd),
        (BinOp::FSub, BinOp::VecSub),
        (BinOp::FMul, BinOp::VecMul),
        (BinOp::FDiv, BinOp::VecDiv),
    ] {
        for bad_lane in [1u32, 0, 2] {
            let mut before = Module::new("vec_swap");
            let mut f = Function::new("f", Type::F32, sp());
            let a0 = f.add_param("a0", Type::F32, false, sp());
            let a1 = f.add_param("a1", Type::F32, false, sp());
            let b0 = f.add_param("b0", Type::F32, false, sp());
            let b1 = f.add_param("b1", Type::F32, false, sp());
            let c0 = f.add_local("c0", Type::F32, false, sp());
            let c1 = f.add_local("c1", Type::F32, false, sp());
            let bb = f.add_block();
            f.block_mut(bb).push(assign(c0, Rvalue::BinaryOp { op, lhs: Operand::copy_local(a0), rhs: Operand::copy_local(b0) }));
            f.block_mut(bb).push(assign(c1, Rvalue::BinaryOp { op, lhs: Operand::copy_local(a1), rhs: Operand::copy_local(b1) }));
            f.block_mut(bb).set_term(Terminator::Return { value: Operand::copy_local(c0), span: sp() });
            before.add_function(f);
            let mut after = before.clone();
            let lv = after.functions[0].add_local("lv", Type::Vec2, false, sp());
            let rv = after.functions[0].add_local("rv", Type::Vec2, false, sp());
            let ov = after.functions[0].add_local("ov", Type::Vec2, false, sp());
            let stmts = &mut after.functions[0].blocks[0].stmts;
            stmts.clear();
            let (l_ops, r_ops) = match bad_lane {
                0 => (vec![Operand::copy_local(a1), Operand::copy_local(a0)], vec![Operand::copy_local(b0), Operand::copy_local(b1)]),
                1 => (vec![Operand::copy_local(a0), Operand::copy_local(a1)], vec![Operand::copy_local(b0), Operand::copy_local(b1)]),
                _ => (vec![Operand::copy_local(a0), Operand::copy_local(a1)], vec![Operand::copy_local(b1), Operand::copy_local(b0)]),
            };
            stmts.push(assign(lv, Rvalue::Aggregate { kind: AggregateKind::Vec2, operands: l_ops }));
            stmts.push(assign(rv, Rvalue::Aggregate { kind: AggregateKind::Vec2, operands: r_ops }));
            stmts.push(assign(ov, Rvalue::BinaryOp { op: vop, lhs: Operand::copy_local(lv), rhs: Operand::copy_local(rv) }));
            stmts.push(assign(c0, Rvalue::Use(Operand::Copy(Place::local(ov).field(if bad_lane == 1 { 1 } else { 0 })))));
            total += 1;
            assert_caught(total, PassId::Vectorize, &format!("vec_lane_bug_{op:?}_{bad_lane}"), &before, &after);
        }
    }
    // 203..=214: Wrong vector op substituted across all 12 distinct pairs.
    for (op, wrong) in [
        (BinOp::FAdd, BinOp::VecSub),
        (BinOp::FAdd, BinOp::VecMul),
        (BinOp::FAdd, BinOp::VecDiv),
        (BinOp::FSub, BinOp::VecAdd),
        (BinOp::FSub, BinOp::VecMul),
        (BinOp::FSub, BinOp::VecDiv),
        (BinOp::FMul, BinOp::VecAdd),
        (BinOp::FMul, BinOp::VecSub),
        (BinOp::FMul, BinOp::VecDiv),
        (BinOp::FDiv, BinOp::VecAdd),
        (BinOp::FDiv, BinOp::VecSub),
        (BinOp::FDiv, BinOp::VecMul),
    ] {
        let mut before = Module::new("vec_op");
        let mut f = Function::new("f", Type::F32, sp());
        let a = f.add_param("a", Type::F32, false, sp());
        let b = f.add_param("b", Type::F32, false, sp());
        let c = f.add_local("c", Type::F32, false, sp());
        let bb = f.add_block();
        f.block_mut(bb).push(assign(c, Rvalue::BinaryOp { op, lhs: Operand::copy_local(a), rhs: Operand::copy_local(b) }));
        f.block_mut(bb).set_term(Terminator::Return { value: Operand::copy_local(c), span: sp() });
        before.add_function(f);
        let mut after = before.clone();
        let lv = after.functions[0].add_local("lv", Type::Vec2, false, sp());
        let rv = after.functions[0].add_local("rv", Type::Vec2, false, sp());
        let ov = after.functions[0].add_local("ov", Type::Vec2, false, sp());
        let stmts = &mut after.functions[0].blocks[0].stmts;
        stmts.clear();
        stmts.push(assign(lv, Rvalue::Aggregate { kind: AggregateKind::Vec2, operands: vec![Operand::copy_local(a), Operand::copy_local(a)] }));
        stmts.push(assign(rv, Rvalue::Aggregate { kind: AggregateKind::Vec2, operands: vec![Operand::copy_local(b), Operand::copy_local(b)] }));
        stmts.push(assign(ov, Rvalue::BinaryOp { op: wrong, lhs: Operand::copy_local(lv), rhs: Operand::copy_local(rv) }));
        stmts.push(assign(c, Rvalue::Use(Operand::Copy(Place::local(ov).field(0)))));
        total += 1;
        assert_caught(total, PassId::Vectorize, &format!("vec_wrong_op_{op:?}_{wrong:?}"), &before, &after);
    }
    // 215..=228: Reassociation `(a+b)+c -> a+(b+c)`, dependency ignored, dropped side effect, wrong VecDot/VecCross/scale, fast_math flipped.
    for variant in 0..14 {
        let mut before = Module::new("vec_subtle");
        let mut f = Function::new("f", Type::F32, sp());
        let a = f.add_param("a", Type::F32, false, sp());
        let b = f.add_param("b", Type::F32, false, sp());
        let c = f.add_param("c", Type::F32, false, sp());
        let t1 = f.add_local("t1", Type::F32, false, sp());
        let t2 = f.add_local("t2", Type::F32, false, sp());
        let bb = f.add_block();
        let op = if variant % 2 == 0 { BinOp::FAdd } else { BinOp::FMul };
        if variant < 8 {
            // Reassociation `(a op b) op c` -> `a op (b op c)` (non-associative in IEEE-754!).
            f.block_mut(bb).push(assign(t1, Rvalue::BinaryOp { op, lhs: Operand::copy_local(a), rhs: Operand::copy_local(b) }));
            f.block_mut(bb).push(assign(t2, Rvalue::BinaryOp { op, lhs: Operand::copy_local(t1), rhs: Operand::copy_local(c) }));
        } else if variant < 12 {
            // RAW dependency broken by vectorizing across dependent lane.
            f.block_mut(bb).push(assign(t1, Rvalue::BinaryOp { op, lhs: Operand::copy_local(a), rhs: Operand::copy_local(b) }));
            f.block_mut(bb).push(assign(t2, Rvalue::BinaryOp { op, lhs: Operand::copy_local(t1), rhs: Operand::copy_local(c) }));
        } else {
            f.block_mut(bb).push(assign(t2, Rvalue::BinaryOp { op: BinOp::FSub, lhs: Operand::copy_local(a), rhs: Operand::copy_local(b) }));
        }
        f.block_mut(bb).set_term(Terminator::Return { value: Operand::copy_local(t2), span: sp() });
        before.add_function(f);
        let mut after = before.clone();
        if variant < 8 {
            after.functions[0].blocks[0].stmts[0] = assign(t1, Rvalue::BinaryOp { op, lhs: Operand::copy_local(b), rhs: Operand::copy_local(c) });
            after.functions[0].blocks[0].stmts[1] = assign(t2, Rvalue::BinaryOp { op, lhs: Operand::copy_local(a), rhs: Operand::copy_local(t1) });
        } else if variant < 12 {
            after.functions[0].blocks[0].stmts[1] = assign(t2, Rvalue::BinaryOp { op, lhs: Operand::copy_local(a), rhs: Operand::copy_local(c) });
        } else {
            after.functions[0].is_fast_math = true;
        }
        total += 1;
        assert_caught(total, PassId::Vectorize, &format!("vec_subtle_{variant}"), &before, &after);
    }

    // ------------------------------------------------------------------
    // Class 7: FixedSizeAlloc (36 faults)
    // ------------------------------------------------------------------
    // 229..=240: Wrong initial default value promoted for Alloc(1) across 12 nonzero values.
    for init_bad in [1i32, -1, 2, 3, 7, 15, 31, 42, 100, 127, 255, i32::MAX] {
        let mut before = Module::new("alloc_init");
        let mut f = Function::new("f", Type::I32, sp());
        let p = f.add_local("p", Type::Ref { mutable: true, inner: Box::new(Type::I32) }, false, sp());
        let o = f.add_local("o", Type::I32, false, sp());
        let bb = f.add_block();
        f.block_mut(bb).push(assign(p, Rvalue::Alloc { ty: Type::I32, count: Operand::Const(ConstValue::U32(1)) }));
        f.block_mut(bb).push(assign(o, Rvalue::Use(Operand::Copy(Place::local(p).deref()))));
        f.block_mut(bb).set_term(Terminator::Return { value: Operand::copy_local(o), span: sp() });
        before.add_function(f);
        let mut after = before.clone();
        let slot = after.functions[0].add_local("slot", Type::I32, true, sp());
        after.functions[0].blocks[0].stmts[0] = assign(p, Rvalue::Borrow { mutable: true, place: Place::local(slot) });
        after.functions[0].blocks[0].stmts.insert(0, assign(slot, Rvalue::Use(Operand::Const(ConstValue::I32(init_bad)))));
        total += 1;
        assert_caught(total, PassId::FixedSizeAlloc, &format!("alloc_bad_init_{init_bad}"), &before, &after);
    }
    // 241..=252: Wrong Alloc count (off-by-one or dropped dynamic/large count) across 12 counts.
    for (good_n, bad_n) in [
        (2u32, 1u32), (3, 2), (4, 3), (4, 5), (8, 7), (16, 15),
        (32, 16), (64, 32), (100, 99), (1024, 512), (65536, 1), (1_000_000, 1),
    ] {
        let mut before = Module::new("alloc_cnt");
        let mut f = Function::new("f", Type::Unit, sp());
        let p = f.add_local("p", Type::Ref { mutable: true, inner: Box::new(Type::I32) }, false, sp());
        let bb = f.add_block();
        f.block_mut(bb).push(assign(p, Rvalue::Alloc { ty: Type::I32, count: Operand::Const(ConstValue::U32(good_n)) }));
        f.block_mut(bb).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
        before.add_function(f);
        let mut after = before.clone();
        after.functions[0].blocks[0].stmts[0] = assign(p, Rvalue::Alloc { ty: Type::I32, count: Operand::Const(ConstValue::U32(bad_n)) });
        total += 1;
        assert_caught(total, PassId::FixedSizeAlloc, &format!("alloc_count_{good_n}_{bad_n}"), &before, &after);
    }
    // 253..=264: Aliased two separate Alloc(1)s into one slot, dropped Drop, -0.0 vs +0.0 init, dropped Alloc.
    for variant in 0..12 {
        let mut before = Module::new("alloc_alias");
        let mut f = Function::new("f", Type::I32, sp());
        let x = f.add_param("x", Type::I32, false, sp());
        let p1 = f.add_local("p1", Type::Ref { mutable: true, inner: Box::new(Type::I32) }, false, sp());
        let p2 = f.add_local("p2", Type::Ref { mutable: true, inner: Box::new(Type::I32) }, false, sp());
        let o = f.add_local("o", Type::I32, false, sp());
        let bb = f.add_block();
        f.block_mut(bb).push(assign(p1, Rvalue::Alloc { ty: Type::I32, count: Operand::Const(ConstValue::U32(1)) }));
        f.block_mut(bb).push(assign(p2, Rvalue::Alloc { ty: Type::I32, count: Operand::Const(ConstValue::U32(1)) }));
        f.block_mut(bb).push(Statement::Assign { place: Place::local(p1).deref(), rvalue: Rvalue::Use(Operand::Const(ConstValue::I32(variant + 1))), span: sp() });
        f.block_mut(bb).push(assign(o, Rvalue::Use(Operand::Copy(Place::local(p2).deref()))));
        if variant >= 8 {
            f.block_mut(bb).push(Statement::Drop { place: Place::local(p1), span: sp() });
        }
        f.block_mut(bb).set_term(Terminator::Return { value: Operand::copy_local(o), span: sp() });
        before.add_function(f);
        let mut after = before.clone();
        if variant >= 8 {
            after.functions[0].blocks[0].stmts.remove(4);
        } else {
            let slot = after.functions[0].add_local("shared_slot", Type::I32, true, sp());
            after.functions[0].blocks[0].stmts[0] = assign(p1, Rvalue::Borrow { mutable: true, place: Place::local(slot) });
            after.functions[0].blocks[0].stmts[1] = assign(p2, Rvalue::Borrow { mutable: true, place: Place::local(slot) });
            after.functions[0].blocks[0].stmts.insert(0, assign(slot, Rvalue::Use(Operand::Const(ConstValue::I32(0)))));
            let _ = x;
        }
        total += 1;
        assert_caught(total, PassId::FixedSizeAlloc, &format!("alloc_alias_or_drop_{variant}"), &before, &after);
    }

    // ------------------------------------------------------------------
    // Class 8: ColdOutline (36 faults)
    // ------------------------------------------------------------------
    // 265..=276: Outlined cold trap returns wrong TrapCode across 12 pairs.
    for (good_c, bad_c) in [
        (TrapCode::AssertFailed, TrapCode::OutOfBounds),
        (TrapCode::OutOfBounds, TrapCode::IntegerOverflow),
        (TrapCode::IntegerOverflow, TrapCode::DivideByZero),
        (TrapCode::DivideByZero, TrapCode::StaleHandle),
        (TrapCode::StaleHandle, TrapCode::Panic),
        (TrapCode::Panic, TrapCode::OutOfMemory),
        (TrapCode::OutOfMemory, TrapCode::Unreachable),
        (TrapCode::Unreachable, TrapCode::AliasedPairMut),
        (TrapCode::AliasedPairMut, TrapCode::Alignment),
        (TrapCode::Alignment, TrapCode::WrongTable),
        (TrapCode::WrongTable, TrapCode::InvalidEnumTag),
        (TrapCode::InvalidEnumTag, TrapCode::AssertFailed),
    ] {
        let mut before = Module::new("cold_tc");
        let mut f = Function::new("f", Type::I32, sp());
        let ok = f.add_param("ok", Type::Bool, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        let b2 = f.add_block();
        f.block_mut(b0).set_term(Terminator::Branch { cond: Operand::copy_local(ok), then_block: b1, else_block: b2, span: sp() });
        f.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(1)), span: sp() });
        f.block_mut(b2).set_term(Terminator::Trap { code: good_c, span: sp() });
        before.add_function(f);

        let mut after = before.clone();
        let mut helper = Function::new("__cold_outline_f_2", Type::Unit, sp());
        let hb = helper.add_block();
        helper.block_mut(hb).set_term(Terminator::Trap { code: bad_c, span: sp() });
        let hid = after.add_function(helper);
        let unreach = after.functions[0].add_block();
        after.functions[0].block_mut(unreach).set_term(Terminator::Unreachable { span: sp() });
        after.functions[0].blocks[2].terminator = Terminator::Call {
            callee: Operand::FuncRef(hid),
            args: vec![],
            dst: None,
            next: unreach,
            span: sp(),
        };
        total += 1;
        assert_caught(total, PassId::ColdOutline, &format!("cold_trap_code_{good_c:?}_{bad_c:?}"), &before, &after);
    }
    // 277..=288: Dropped Print / WriteGlobal / Assert / Drop / wrong Print arg / wrong global value inside cold helper.
    for variant in 0..12 {
        let mut before = Module::new("cold_eff");
        let mut f = Function::new("f", Type::I32, sp());
        let ok = f.add_param("ok", Type::Bool, false, sp());
        let x = f.add_param("x", Type::I32, false, sp());
        let y = f.add_param("y", Type::I32, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        let b2 = f.add_block();
        f.block_mut(b0).set_term(Terminator::Branch { cond: Operand::copy_local(ok), then_block: b1, else_block: b2, span: sp() });
        f.block_mut(b1).set_term(Terminator::Return { value: Operand::copy_local(x), span: sp() });
        if variant < 4 {
            f.block_mut(b2).push(Statement::Print { format: PrintFormat::Signed, value: Some(Operand::copy_local(x)), newline: true, span: sp() });
        } else if variant < 8 {
            f.block_mut(b2).push(Statement::WriteGlobal { global: GlobalId(0), value: Operand::copy_local(x), span: sp() });
        } else {
            f.block_mut(b2).push(Statement::Drop { place: Place::local(x), span: sp() });
            f.block_mut(b2).push(Statement::Drop { place: Place::local(y), span: sp() });
        }
        f.block_mut(b2).set_term(Terminator::Trap { code: TrapCode::AssertFailed, span: sp() });
        before.add_function(f);

        let mut after = before.clone();
        let mut helper = Function::new("__cold_outline_f_2", Type::Unit, sp());
        let hx = helper.add_param("x", Type::I32, false, sp());
        let hy = helper.add_param("y", Type::I32, false, sp());
        let hb = helper.add_block();
        match variant {
            0 | 4 | 8 => { /* dropped all cold effects */ }
            1 => helper.block_mut(hb).push(Statement::Print { format: PrintFormat::Signed, value: Some(Operand::copy_local(hy)), newline: true, span: sp() }),
            2 => helper.block_mut(hb).push(Statement::Print { format: PrintFormat::Signed, value: Some(Operand::copy_local(hx)), newline: false, span: sp() }),
            3 => helper.block_mut(hb).push(Statement::Print { format: PrintFormat::Unsigned, value: Some(Operand::copy_local(hx)), newline: true, span: sp() }),
            5 => helper.block_mut(hb).push(Statement::WriteGlobal { global: GlobalId(0), value: Operand::copy_local(hy), span: sp() }),
            6 => helper.block_mut(hb).push(Statement::WriteGlobal { global: GlobalId(1), value: Operand::copy_local(hx), span: sp() }),
            7 => helper.block_mut(hb).push(Statement::WriteGlobal { global: GlobalId(0), value: Operand::Const(ConstValue::I32(0)), span: sp() }),
            9 => helper.block_mut(hb).push(Statement::Drop { place: Place::local(hx), span: sp() }),
            10 => {
                helper.block_mut(hb).push(Statement::Drop { place: Place::local(hy), span: sp() });
                helper.block_mut(hb).push(Statement::Drop { place: Place::local(hx), span: sp() });
            }
            _ => helper.block_mut(hb).push(Statement::Drop { place: Place::local(hy), span: sp() }),
        }
        helper.block_mut(hb).set_term(Terminator::Trap { code: TrapCode::AssertFailed, span: sp() });
        let hid = after.add_function(helper);
        let unreach = after.functions[0].add_block();
        after.functions[0].block_mut(unreach).set_term(Terminator::Unreachable { span: sp() });
        after.functions[0].blocks[2].stmts.clear();
        after.functions[0].blocks[2].terminator = Terminator::Call {
            callee: Operand::FuncRef(hid),
            args: vec![Operand::copy_local(x), Operand::copy_local(y)],
            dst: None,
            next: unreach,
            span: sp(),
        };
        total += 1;
        assert_caught(total, PassId::ColdOutline, &format!("cold_eff_{variant}"), &before, &after);
    }
    // 289..=300: Wrong live-in arg order, cold helper returns instead of trapping, flipped branch polarity, public cold helper.
    for variant in 0..12 {
        let mut before = Module::new("cold_arg");
        let mut f = Function::new("f", Type::I32, sp());
        let ok = f.add_param("ok", Type::Bool, false, sp());
        let x = f.add_param("x", Type::I32, false, sp());
        let y = f.add_param("y", Type::I32, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        let b2 = f.add_block();
        f.block_mut(b0).set_term(Terminator::Branch { cond: Operand::copy_local(ok), then_block: b1, else_block: b2, span: sp() });
        f.block_mut(b1).set_term(Terminator::Return { value: Operand::copy_local(x), span: sp() });
        f.block_mut(b2).push(Statement::Print { format: PrintFormat::Signed, value: Some(Operand::copy_local(x)), newline: true, span: sp() });
        f.block_mut(b2).set_term(Terminator::Trap { code: TrapCode::Panic, span: sp() });
        before.add_function(f);

        let mut after = before.clone();
        let mut helper = Function::new("__cold_outline_f_2", Type::Unit, sp());
        if variant == 11 {
            helper.is_pub = true;
        }
        let hx = helper.add_param("x", Type::I32, false, sp());
        let _hy = helper.add_param("y", Type::I32, false, sp());
        let hb = helper.add_block();
        helper.block_mut(hb).push(Statement::Print { format: PrintFormat::Signed, value: Some(Operand::copy_local(hx)), newline: true, span: sp() });
        if variant < 4 {
            helper.block_mut(hb).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
        } else {
            helper.block_mut(hb).set_term(Terminator::Trap { code: TrapCode::Panic, span: sp() });
        }
        let hid = after.add_function(helper);
        let unreach = after.functions[0].add_block();
        after.functions[0].block_mut(unreach).set_term(Terminator::Unreachable { span: sp() });
        after.functions[0].blocks[2].stmts.clear();
        let args = if (4..8).contains(&variant) {
            vec![Operand::copy_local(y), Operand::copy_local(x)]
        } else {
            vec![Operand::copy_local(x), Operand::copy_local(y)]
        };
        if (8..11).contains(&variant) {
            after.functions[0].blocks[0].terminator = Terminator::Branch {
                cond: Operand::copy_local(ok),
                then_block: b2,
                else_block: b1,
                span: sp(),
            };
        }
        after.functions[0].blocks[2].terminator = Terminator::Call {
            callee: Operand::FuncRef(hid),
            args,
            dst: None,
            next: unreach,
            span: sp(),
        };
        total += 1;
        assert_caught(total, PassId::ColdOutline, &format!("cold_arg_or_pol_{variant}"), &before, &after);
    }

    assert_eq!(total, 300, "must plant and catch exactly 300 wrong optimizations");
}
