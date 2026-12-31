//! Blind adversarial review tests for PR #530 (V02 B03 validation for
//! `private_layout`, `smt::is_unsat_under`, and `bisim` assert hoisting).
#![allow(missing_docs)]

use slime_mir::layout::compute_struct_layout;
use slime_mir::opt_verify::smt::{SymArena, SymExpr};
use slime_mir::opt_verify::{
    check_function_equivalence, verify_private_layout_equivalence, VerifyConfig,
};
use slime_mir::passes::proved_opt::{run_proved_passes_checked, ProvedOptConfig};
use slime_mir::{
    AggregateKind, BinOp, ConstValue, FieldDef, Function, LayoutRule, Module, Operand, Place,
    Projection, Rvalue, Span, Statement, StructDef, StructId, Terminator, TrapCode, Type,
};

fn sp() -> Span {
    Span::synthetic()
}

fn make_priv_layout_pair() -> (Module, Module, StructId) {
    let mut before = Module::new("v02_aspen_layout");
    let sid = before.add_struct(StructDef {
        id: StructId(0),
        name: "Priv".into(),
        fields: vec![
            FieldDef { name: "a".into(), ty: Type::Bool, span: sp(), default_value: None },
            FieldDef { name: "b".into(), ty: Type::I64, span: sp(), default_value: None },
            FieldDef { name: "c".into(), ty: Type::Bool, span: sp(), default_value: None },
            FieldDef { name: "d".into(), ty: Type::I32, span: sp(), default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span: sp(),
    });
    let mut f = Function::new("entry", Type::I64, sp());
    f.is_pub = true;
    let s = f.add_local("s", Type::Struct(sid), false, sp());
    let b = f.add_local("b", Type::I64, false, sp());
    let bb = f.add_block();
    f.entry_block = bb;
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(s),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Struct(sid),
            operands: vec![
                Operand::Const(ConstValue::Bool(true)),
                Operand::Const(ConstValue::I64(42)),
                Operand::Const(ConstValue::Bool(false)),
                Operand::Const(ConstValue::I32(7)),
            ],
        },
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(b),
        rvalue: Rvalue::Use(Operand::Copy(Place {
            local: s,
            projections: vec![Projection::Field(1)],
        })),
        span: sp(),
    });
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::copy_local(b),
        span: sp(),
    });
    let fid = before.add_function(f);
    before.entry_points.push(fid);

    // Build `after` with reordered fields [b, d, a, c] (24 B -> 16 B).
    let mut after = before.clone();
    after.structs[0].fields = vec![
        before.structs[0].fields[1].clone(), // 0: b (I64)
        before.structs[0].fields[3].clone(), // 1: d (I32)
        before.structs[0].fields[0].clone(), // 2: a (Bool)
        before.structs[0].fields[2].clone(), // 3: c (Bool)
    ];
    let af = &mut after.functions[0].blocks[0];
    af.stmts[0] = Statement::Assign {
        place: Place::local(s),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Struct(sid),
            operands: vec![
                Operand::Const(ConstValue::I64(42)),
                Operand::Const(ConstValue::I32(7)),
                Operand::Const(ConstValue::Bool(true)),
                Operand::Const(ConstValue::Bool(false)),
            ],
        },
        span: sp(),
    };
    af.stmts[1] = Statement::Assign {
        place: Place::local(b),
        rvalue: Rvalue::Use(Operand::Copy(Place {
            local: s,
            projections: vec![Projection::Field(0)],
        })),
        span: sp(),
    };
    assert_eq!(compute_struct_layout(&before, sid, LayoutRule::Abi).expect("before layout").size, 24);
    assert_eq!(compute_struct_layout(&after, sid, LayoutRule::Abi).expect("after layout").size, 16);
    (before, after, sid)
}

#[test]
fn private_layout_validator_accepts_sound_reorder_and_rejects_all_tamperings() {
    let cfg = VerifyConfig::default();
    let (before, after, sid) = make_priv_layout_pair();

    // 1. Sound private reorder must prove without fuzz fallback.
    let ok = verify_private_layout_equivalence(&before, &after, &cfg);
    assert!(ok.all_ok(), "sound private reorder rejected: {ok:?}");
    assert!(ok.proved_count() >= 1, "expected proved_count >= 1: {ok:?}");
    assert_eq!(ok.fallback_count(), 0, "expected fallback_count == 0: {ok:?}");
    assert_eq!(ok.mismatch_count(), 0);

    // 2. Missed Projection::Field remap (still reads index 1 = d instead of 0 = b).
    let mut bad_proj = after.clone();
    bad_proj.functions[0].blocks[0].stmts[1] = before.functions[0].blocks[0].stmts[1].clone();
    let r_proj = verify_private_layout_equivalence(&before, &bad_proj, &cfg);
    assert!(!r_proj.all_ok() && r_proj.mismatch_count() > 0, "missed remap accepted: {r_proj:?}");

    // 3. Mutated field type (I32 -> U32 on field `d`).
    let mut bad_ty = after.clone();
    bad_ty.structs[0].fields[1].ty = Type::U32;
    let r_ty = verify_private_layout_equivalence(&before, &bad_ty, &cfg);
    assert!(!r_ty.all_ok() && r_ty.mismatch_count() > 0, "mutated field type accepted: {r_ty:?}");

    // 4. Mutated field default_value.
    let mut bad_def = after.clone();
    bad_def.structs[0].fields[0].default_value = Some(ConstValue::I64(99));
    let r_def = verify_private_layout_equivalence(&before, &bad_def, &cfg);
    assert!(!r_def.all_ok() && r_def.mismatch_count() > 0, "mutated default_value accepted: {r_def:?}");

    // 5. Indirectly exposed private struct nested inside a pub function's param struct.
    let (mut exp_before, mut exp_after, _) = make_priv_layout_pair();
    let outer_id = exp_before.add_struct(StructDef {
        id: StructId(1),
        name: "PubOuter".into(),
        fields: vec![FieldDef { name: "inner".into(), ty: Type::Struct(sid), span: sp(), default_value: None }],
        is_copy: true,
        is_world: false,
        span: sp(),
    });
    exp_after.structs.push(exp_before.structs[1].clone());
    let mut pub_f = Function::new("take_outer", Type::Unit, sp());
    pub_f.is_pub = true;
    pub_f.add_param("o", Type::Struct(outer_id), false, sp());
    let pbb = pub_f.add_block();
    pub_f.entry_block = pbb;
    pub_f.block_mut(pbb).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
    exp_before.add_function(pub_f.clone());
    exp_after.add_function(pub_f);
    let r_nested = verify_private_layout_equivalence(&exp_before, &exp_after, &cfg);
    assert!(!r_nested.all_ok() && r_nested.mismatch_count() > 0, "nested exposed struct reorder accepted: {r_nested:?}");

    // 6. Struct exposed via table_types must not be reordered.
    let (mut tbl_before, mut tbl_after, _) = make_priv_layout_pair();
    let tdef = slime_mir::TableTypeDef {
        buffer: None,
        id: slime_mir::ElemTypeId(0),
        name: "T".into(),
        elem_ty: Type::Struct(sid),
    };
    tbl_before.table_types.push(tdef.clone());
    tbl_after.table_types.push(tdef);
    let r_tbl = verify_private_layout_equivalence(&tbl_before, &tbl_after, &cfg);
    assert!(!r_tbl.all_ok() && r_tbl.mismatch_count() > 0, "table_types struct reorder accepted: {r_tbl:?}");

    // 7. Struct exposed via extern_c signature must not be reordered.
    let (mut ext_before, mut ext_after, _) = make_priv_layout_pair();
    let mut ef = Function::new("c_cb", Type::Unit, sp());
    ef.extern_c = Some(slime_mir::ExternFnId(0));
    ef.add_param("p", Type::Struct(sid), false, sp());
    let eb = ef.add_block();
    ef.entry_block = eb;
    ef.block_mut(eb).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
    ext_before.add_function(ef.clone());
    ext_after.add_function(ef);
    let r_ext = verify_private_layout_equivalence(&ext_before, &ext_after, &cfg);
    assert!(!r_ext.all_ok() && r_ext.mismatch_count() > 0, "extern_c struct reorder accepted: {r_ext:?}");

    // 8. End-to-end check: run_proved_passes_checked on make_priv_layout_pair must verify cleanly.
    let (mut m_e2e, _, _) = make_priv_layout_pair();
    let rep = run_proved_passes_checked(&mut m_e2e, &ProvedOptConfig::default(), &cfg);
    assert!(rep.verify_reports.iter().all(|r| r.all_ok()), "e2e verify failed: {rep:?}");
}

#[test]
fn smt_is_unsat_under_respects_float_nan_and_signed_unsigned_boundaries() {
    let mut arena = SymArena::new();
    let t_true = arena.bool_const(true);

    // Floats: NaN breaks trichotomy so !(x < 10.0) && !(x >= 10.0) is SAT (x = NaN)!
    let xf = arena.intern(SymExpr::Param { index: 0, name: "xf".into(), ty_key: "f64".into() });
    let c10f = arena.from_mir_const(&ConstValue::F64(10.0));
    let lt_f = arena.make_binop(BinOp::Lt, "f64", xf, c10f);
    let ge_f = arena.make_binop(BinOp::Ge, "f64", xf, c10f);
    let not_lt_f = arena.make_not(lt_f);
    let not_ge_f = arena.make_not(ge_f);
    assert!(
        !arena.is_unsat_under(not_lt_f, not_ge_f),
        "float NaN falsifies !(x < 10.0) && !(x >= 10.0) unsat claim"
    );
    let eq_ff = arena.make_binop(BinOp::Eq, "f64", xf, xf);
    let ne_ff = arena.make_not(eq_ff);
    assert!(
        !arena.is_unsat_under(t_true, ne_ff),
        "float NaN falsifies !(x == x) unsat claim"
    );

    // Signed i64 boundaries must not overflow i128.
    let xi = arena.intern(SymExpr::Param { index: 1, name: "xi".into(), ty_key: "i64".into() });
    let imax = arena.from_mir_const(&ConstValue::I64(i64::MAX));
    let imin = arena.from_mir_const(&ConstValue::I64(i64::MIN));
    let lt_imax = arena.make_binop(BinOp::Lt, "i64", xi, imax);
    let eq_imax = arena.make_binop(BinOp::Eq, "i64", xi, imax);
    let le_imax = arena.make_binop(BinOp::Le, "i64", xi, imax);
    let eq_imin = arena.make_binop(BinOp::Eq, "i64", xi, imin);
    assert!(arena.is_unsat_under(lt_imax, eq_imax), "x < i64::MAX && x == i64::MAX must be unsat");
    assert!(!arena.is_unsat_under(le_imax, eq_imin), "x <= i64::MAX && x == i64::MIN must be sat");

    // Unsigned u64 boundaries.
    let xu = arena.intern(SymExpr::Param { index: 2, name: "xu".into(), ty_key: "u64".into() });
    let umax = arena.from_mir_const(&ConstValue::U64(u64::MAX));
    let uzero = arena.from_mir_const(&ConstValue::U64(0));
    let ge_umax = arena.make_binop(BinOp::Ge, "u64", xu, umax);
    let lt_umax = arena.make_binop(BinOp::Lt, "u64", xu, umax);
    let ge_uzero = arena.make_binop(BinOp::Ge, "u64", xu, uzero);
    let eq_umax = arena.make_binop(BinOp::Eq, "u64", xu, umax);
    assert!(arena.is_unsat_under(ge_umax, lt_umax), "u64 x >= MAX && x < MAX must be unsat");
    assert!(!arena.is_unsat_under(ge_uzero, eq_umax), "u64 x >= 0 && x == MAX must be sat");

    // Signed BitAnd with negative mask must remain satisfiably negative!
    let neg1 = arena.from_mir_const(&ConstValue::I64(-1));
    let zero_i = arena.from_mir_const(&ConstValue::I64(0));
    let masked_neg = arena.make_binop(BinOp::BitAnd, "i64", xi, neg1);
    let neg_lt_zero = arena.make_binop(BinOp::Lt, "i64", masked_neg, zero_i);
    assert!(
        !arena.is_unsat_under(t_true, neg_lt_zero),
        "(x & -1i64) < 0 must be SAT"
    );

    // Non-negative BitAnd mask: (x & 0xFF) >= 255 is SAT (x=255), >= 256 is UNSAT.
    let c255 = arena.from_mir_const(&ConstValue::I64(0xFF));
    let c256 = arena.from_mir_const(&ConstValue::I64(0x100));
    let masked = arena.make_binop(BinOp::BitAnd, "i64", xi, c255);
    let ge_255 = arena.make_binop(BinOp::Ge, "i64", masked, c255);
    let ge_256 = arena.make_binop(BinOp::Ge, "i64", masked, c256);
    assert!(!arena.is_unsat_under(t_true, ge_255), "(x & 0xFF) >= 255 must be SAT");
    assert!(arena.is_unsat_under(t_true, ge_256), "(x & 0xFF) >= 256 must be UNSAT");
}

#[test]
fn bisim_rejects_assert_hoisted_from_zero_trip_loop_or_past_effect_or_mutation() {
    let cfg = VerifyConfig::default();

    // Build a function with a 0-trip possible loop: while (i < n) { assert(flag); i += 1; }
    // `after` hoists `assert(flag)` before the loop header -> fails when n == 0 && !flag!
    let make_loop = |hoist: bool| -> (Module, slime_mir::FuncId) {
        let mut m = Module::new("v02_aspen_hoist");
        let mut f = Function::new("f", Type::I64, sp());
        let n = f.add_param("n", Type::I64, false, sp());
        let flag = f.add_param("flag", Type::Bool, false, sp());
        let i = f.add_local("i", Type::I64, true, sp());
        let cond = f.add_local("c", Type::Bool, false, sp());
        let entry = f.add_block();
        let hdr = f.add_block();
        let body = f.add_block();
        let exit = f.add_block();
        f.entry_block = entry;
        f.block_mut(entry).push(Statement::Assign {
            place: Place::local(i),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::I64(0))),
            span: sp(),
        });
        if hoist {
            f.block_mut(entry).push(Statement::Assert {
                cond: Operand::copy_local(flag),
                code: TrapCode::Panic,
                span: sp(),
            });
        }
        f.block_mut(entry).set_term(Terminator::Goto(hdr));
        f.block_mut(hdr).push(Statement::Assign {
            place: Place::local(cond),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::Lt,
                lhs: Operand::copy_local(i),
                rhs: Operand::copy_local(n),
            },
            span: sp(),
        });
        f.block_mut(hdr).set_term(Terminator::Branch {
            cond: Operand::copy_local(cond),
            then_block: body,
            else_block: exit,
            span: sp(),
        });
        if !hoist {
            f.block_mut(body).push(Statement::Assert {
                cond: Operand::copy_local(flag),
                code: TrapCode::Panic,
                span: sp(),
            });
        }
        f.block_mut(body).push(Statement::Assign {
            place: Place::local(i),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::WrapAdd,
                lhs: Operand::copy_local(i),
                rhs: Operand::Const(ConstValue::I64(1)),
            },
            span: sp(),
        });
        f.block_mut(body).set_term(Terminator::Goto(hdr));
        f.block_mut(exit).set_term(Terminator::Return {
            value: Operand::copy_local(i),
            span: sp(),
        });
        let fid = m.add_function(f);
        m.entry_points.push(fid);
        (m, fid)
    };
    let (mb, fb) = make_loop(false);
    let (ma, fa) = make_loop(true);
    let rep0 = check_function_equivalence(&mb, &mb.functions[fb.index()], &ma, &ma.functions[fa.index()], &cfg);
    assert!(
        matches!(rep0.status, slime_mir::opt_verify::EquivStatus::Mismatch { .. }),
        "hoisting assert out of 0-trip loop was accepted: {rep0:?}"
    );

    // Case 2: hoisting assert whose condition is mutated in the loop body (x starts 1, decrements).
    let make_mut_loop = |hoist: bool| -> (Module, slime_mir::FuncId) {
        let mut m = Module::new("v02_aspen_mut_hoist");
        let mut f = Function::new("f", Type::I64, sp());
        let n = f.add_param("n", Type::I64, false, sp());
        let x = f.add_local("x", Type::I64, true, sp());
        let c = f.add_local("c", Type::Bool, false, sp());
        let ok = f.add_local("ok", Type::Bool, false, sp());
        let entry = f.add_block();
        let hdr = f.add_block();
        let body = f.add_block();
        let exit = f.add_block();
        f.entry_block = entry;
        f.block_mut(entry).push(Statement::Assign {
            place: Place::local(x),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::I64(1))),
            span: sp(),
        });
        if hoist {
            f.block_mut(entry).push(Statement::Assign {
                place: Place::local(ok),
                rvalue: Rvalue::BinaryOp {
                    op: BinOp::Gt,
                    lhs: Operand::copy_local(x),
                    rhs: Operand::Const(ConstValue::I64(0)),
                },
                span: sp(),
            });
            f.block_mut(entry).push(Statement::Assert {
                cond: Operand::copy_local(ok),
                code: TrapCode::Panic,
                span: sp(),
            });
        }
        f.block_mut(entry).set_term(Terminator::Goto(hdr));
        f.block_mut(hdr).push(Statement::Assign {
            place: Place::local(c),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::Lt,
                lhs: Operand::copy_local(x),
                rhs: Operand::copy_local(n),
            },
            span: sp(),
        });
        f.block_mut(hdr).set_term(Terminator::Branch {
            cond: Operand::copy_local(c),
            then_block: body,
            else_block: exit,
            span: sp(),
        });
        if !hoist {
            f.block_mut(body).push(Statement::Assign {
                place: Place::local(ok),
                rvalue: Rvalue::BinaryOp {
                    op: BinOp::Gt,
                    lhs: Operand::copy_local(x),
                    rhs: Operand::Const(ConstValue::I64(0)),
                },
                span: sp(),
            });
            f.block_mut(body).push(Statement::Assert {
                cond: Operand::copy_local(ok),
                code: TrapCode::Panic,
                span: sp(),
            });
        }
        f.block_mut(body).push(Statement::Assign {
            place: Place::local(x),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::WrapSub,
                lhs: Operand::copy_local(x),
                rhs: Operand::Const(ConstValue::I64(1)),
            },
            span: sp(),
        });
        f.block_mut(body).set_term(Terminator::Goto(hdr));
        f.block_mut(exit).set_term(Terminator::Return {
            value: Operand::copy_local(x),
            span: sp(),
        });
        let fid = m.add_function(f);
        m.entry_points.push(fid);
        (m, fid)
    };
    let (mmb, mfb) = make_mut_loop(false);
    let (mma, mfa) = make_mut_loop(true);
    let rep1 = check_function_equivalence(&mmb, &mmb.functions[mfb.index()], &mma, &mma.functions[mfa.index()], &cfg);
    assert!(
        matches!(rep1.status, slime_mir::opt_verify::EquivStatus::Mismatch { .. }),
        "hoisting mutated-cond assert was accepted: {rep1:?}"
    );

    // Case 3: hoisting header assert past a `Print` in the loop header must be rejected.
    let make_print_hdr_loop = |hoist: bool| -> (Module, slime_mir::FuncId) {
        let mut m = Module::new("v02_aspen_print_hdr_hoist");
        let mut f = Function::new("f", Type::I64, sp());
        let flag = f.add_param("flag", Type::Bool, false, sp());
        let entry = f.add_block();
        let hdr = f.add_block();
        let latch = f.add_block();
        let exit = f.add_block();
        f.entry_block = entry;
        if hoist {
            f.block_mut(entry).push(Statement::Assert {
                cond: Operand::copy_local(flag),
                code: TrapCode::Panic,
                span: sp(),
            });
        }
        f.block_mut(entry).set_term(Terminator::Goto(hdr));
        f.block_mut(hdr).push(Statement::Print {
            format: slime_mir::PrintFormat::Signed,
            value: Some(Operand::Const(ConstValue::I64(1))),
            newline: true,
            span: sp(),
        });
        if !hoist {
            f.block_mut(hdr).push(Statement::Assert {
                cond: Operand::copy_local(flag),
                code: TrapCode::Panic,
                span: sp(),
            });
        }
        f.block_mut(hdr).set_term(Terminator::Branch {
            cond: Operand::copy_local(flag),
            then_block: latch,
            else_block: exit,
            span: sp(),
        });
        f.block_mut(latch).set_term(Terminator::Goto(hdr));
        f.block_mut(exit).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::I64(0)),
            span: sp(),
        });
        let fid = m.add_function(f);
        m.entry_points.push(fid);
        (m, fid)
    };
    let (mpb, mfpb) = make_print_hdr_loop(false);
    let (mpa, mfpa) = make_print_hdr_loop(true);
    let rep2 = check_function_equivalence(&mpb, &mpb.functions[mfpb.index()], &mpa, &mpa.functions[mfpa.index()], &cfg);
    assert!(
        matches!(rep2.status, slime_mir::opt_verify::EquivStatus::Mismatch { .. }),
        "hoisting assert past header Print was accepted: {rep2:?}"
    );
}
