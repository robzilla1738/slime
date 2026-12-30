#![allow(clippy::unwrap_used, missing_docs)]

use slime_mir::opt::{
    run_pipeline_checked, run_single_pass, OptMode, PassId, ProfileData,
};
use slime_mir::opt_verify::{
    check_function_equivalence, smt::SymArena, verify_pass_equivalence, EquivStatus,
    ProofMethod, VerifyConfig,
};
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

fn make_inline_module() -> Module {
    let mut m = Module::new("b03_inline");
    let mut add1 = Function::new("add1", Type::I32, sp());
    let x = add1.add_param("x", Type::I32, false, sp());
    let r = add1.add_local("r", Type::I32, false, sp());
    let b = add1.add_block();
    add1.block_mut(b).push(assign(
        r,
        Rvalue::BinaryOp {
            op: BinOp::WrapAdd,
            lhs: Operand::copy_local(x),
            rhs: Operand::Const(ConstValue::I32(1)),
        },
    ));
    add1.block_mut(b).set_term(Terminator::Return {
        value: Operand::copy_local(r),
        span: sp(),
    });
    let add1_id = m.add_function(add1);

    let mut caller = Function::new("caller", Type::I32, sp());
    caller.is_pub = true;
    let a = caller.add_param("a", Type::I32, false, sp());
    let out = caller.add_local("out", Type::I32, false, sp());
    let b0 = caller.add_block();
    let b1 = caller.add_block();
    caller.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(add1_id),
        args: vec![Operand::copy_local(a)],
        dst: Some(Place::local(out)),
        next: b1,
        span: sp(),
    });
    caller.block_mut(b1).set_term(Terminator::Return {
        value: Operand::copy_local(out),
        span: sp(),
    });
    m.add_function(caller);
    m
}

#[test]
fn inline_pass_transforms_and_proves_equal() {
    let before = make_inline_module();
    let mut after = before.clone();
    let metrics = run_single_pass(&mut after, PassId::Inline, &OptMode::Speed);
    assert!(metrics.funcs_changed >= 1, "inline should rewrite caller");
    let v = verify_pass_equivalence(&before, &after, PassId::Inline, &VerifyConfig::default());
    assert!(v.all_ok(), "{v:?}");
    let caller = v.functions.iter().find(|f| f.name == "caller").unwrap();
    assert!(
        matches!(caller.status, EquivStatus::Proved { .. }),
        "expected proved inline equivalence, got {:?}",
        caller.status
    );
}

#[test]
fn specialize_pass_preserves_signed_zero_distinction() {
    let mut m = Module::new("b03_spec_zero");
    let mut helper = Function::new("scale", Type::F32, sp());
    let k = helper.add_param("k", Type::F32, false, sp());
    let x = helper.add_param("x", Type::F32, false, sp());
    let t = helper.add_local("t", Type::F32, false, sp());
    let o = helper.add_local("o", Type::F32, false, sp());
    let hb = helper.add_block();
    helper.block_mut(hb).push(assign(t, Rvalue::Use(Operand::copy_local(k))));
    helper.block_mut(hb).push(assign(
        o,
        Rvalue::BinaryOp {
            op: BinOp::FAdd,
            lhs: Operand::copy_local(x),
            rhs: Operand::copy_local(t),
        },
    ));
    helper.block_mut(hb).set_term(Terminator::Return {
        value: Operand::copy_local(o),
        span: sp(),
    });
    let hid = m.add_function(helper);

    let mut caller = Function::new("entry", Type::F32, sp());
    caller.is_pub = true;
    let flag = caller.add_param("flag", Type::Bool, false, sp());
    let x = caller.add_param("x", Type::F32, false, sp());
    let r = caller.add_local("r", Type::F32, false, sp());
    let b0 = caller.add_block();
    let b1 = caller.add_block();
    let b2 = caller.add_block();
    let b3 = caller.add_block();
    caller.block_mut(b0).set_term(Terminator::Branch {
        cond: Operand::copy_local(flag),
        then_block: b1,
        else_block: b2,
        span: sp(),
    });
    caller.block_mut(b1).set_term(Terminator::Call {
        callee: Operand::FuncRef(hid),
        args: vec![Operand::Const(ConstValue::F32(0.0)), Operand::copy_local(x)],
        dst: Some(Place::local(r)),
        next: b3,
        span: sp(),
    });
    caller.block_mut(b2).set_term(Terminator::Call {
        callee: Operand::FuncRef(hid),
        args: vec![Operand::Const(ConstValue::F32(-0.0)), Operand::copy_local(x)],
        dst: Some(Place::local(r)),
        next: b3,
        span: sp(),
    });
    caller.block_mut(b3).set_term(Terminator::Return {
        value: Operand::copy_local(r),
        span: sp(),
    });
    m.add_function(caller);

    let before = m.clone();
    let metrics = run_single_pass(&mut m, PassId::Specialize, &OptMode::Speed);
    assert!(metrics.funcs_changed >= 2, "must create distinct +0.0 and -0.0 specs");
    let specs: Vec<_> = m.functions.iter().filter(|f| f.name.contains("__spec_")).collect();
    assert_eq!(specs.len(), 2, "+0.0 and -0.0 must never collide into one specialization");
    let v = verify_pass_equivalence(&before, &m, PassId::Specialize, &VerifyConfig::default());
    assert!(v.all_ok(), "{v:?}");
}

#[test]
fn dead_store_and_copy_removal_keep_traps_and_events() {
    let mut m = Module::new("b03_dse_copy");
    let mut f = Function::new("compute", Type::I32, sp());
    let a = f.add_param("a", Type::I32, false, sp());
    let b = f.add_param("b", Type::I32, false, sp());
    let dead = f.add_local("dead", Type::I32, false, sp());
    let trap_dead = f.add_local("trap_dead", Type::I32, false, sp());
    let cp = f.add_local("cp", Type::I32, false, sp());
    let b0 = f.add_block();
    f.block_mut(b0).push(assign(
        dead,
        Rvalue::BinaryOp {
            op: BinOp::WrapAdd,
            lhs: Operand::copy_local(a),
            rhs: Operand::Const(ConstValue::I32(99)),
        },
    ));
    f.block_mut(b0).push(assign(
        trap_dead,
        Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::copy_local(a),
            rhs: Operand::copy_local(b),
        },
    ));
    f.block_mut(b0).push(Statement::Print {
        format: PrintFormat::Signed,
        value: Some(Operand::copy_local(a)),
        newline: true,
        span: sp(),
    });
    f.block_mut(b0).push(assign(cp, Rvalue::Use(Operand::copy_local(a))));
    f.block_mut(b0).push(assign(cp, Rvalue::Use(Operand::copy_local(cp))));
    f.block_mut(b0).set_term(Terminator::Return {
        value: Operand::copy_local(cp),
        span: sp(),
    });
    m.add_function(f);

    let report = run_pipeline_checked(&mut m, &OptMode::Speed, &VerifyConfig::default())
        .expect("sound pipeline must verify");
    let stmts = &m.functions[0].blocks[0].stmts;
    assert!(stmts.iter().any(|s| matches!(
        s,
        Statement::Assign { rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, .. }, .. }
    )), "trapping dead store must be preserved");
    assert!(stmts.iter().any(|s| matches!(s, Statement::Print { .. })), "print must be preserved");
    assert!(!stmts.iter().any(|s| matches!(
        s,
        Statement::Assign { place, .. } if place.local == dead
    )), "pure dead store must be eliminated");
    let md = report.to_markdown();
    let json = report.to_json();
    assert!(md.contains("dead_store_elim") && md.contains("copy_removal"));
    assert!(json.contains("\"passes\":[") && json.contains("\"growth_ratio\""));
}

#[test]
fn bounds_elim_rewrites_proven_interval_and_proves_equal() {
    let mut m = Module::new("b03_bounds");
    let mut f = Function::new("bounded_inc", Type::I32, sp());
    let x = f.add_param("x", Type::I32, false, sp());
    let m8 = f.add_local("m8", Type::I32, false, sp());
    let res = f.add_local("res", Type::I32, false, sp());
    let b0 = f.add_block();
    f.block_mut(b0).push(assign(
        m8,
        Rvalue::BinaryOp {
            op: BinOp::BitAnd,
            lhs: Operand::copy_local(x),
            rhs: Operand::Const(ConstValue::I32(255)),
        },
    ));
    f.block_mut(b0).push(Statement::Assert {
        cond: Operand::Const(ConstValue::Bool(true)),
        code: TrapCode::AssertFailed,
        span: sp(),
    });
    f.block_mut(b0).push(assign(
        res,
        Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::copy_local(m8),
            rhs: Operand::Const(ConstValue::I32(1)),
        },
    ));
    f.block_mut(b0).set_term(Terminator::Return {
        value: Operand::copy_local(res),
        span: sp(),
    });
    m.add_function(f);

    let before = m.clone();
    let metrics = run_single_pass(&mut m, PassId::BoundsElim, &OptMode::Speed);
    assert_eq!(metrics.funcs_changed, 1);
    assert!(matches!(
        m.functions[0].blocks[0].stmts[1],
        Statement::Assign { rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, .. }, .. }
    ));
    let v = verify_pass_equivalence(&before, &m, PassId::BoundsElim, &VerifyConfig::default());
    assert!(v.all_ok(), "{v:?}");
    assert!(matches!(
        v.functions[0].status,
        EquivStatus::Proved { method: ProofMethod::NativeSmtBitVec, .. }
    ));
}

#[test]
fn vectorize_packs_independent_f32_lanes_and_preserves_semantics() {
    let mut m = Module::new("b03_vec");
    let mut f = Function::new("lanes", Type::F32, sp());
    let a0 = f.add_param("a0", Type::F32, false, sp());
    let a1 = f.add_param("a1", Type::F32, false, sp());
    let b0 = f.add_param("b0", Type::F32, false, sp());
    let b1 = f.add_param("b1", Type::F32, false, sp());
    let c0 = f.add_local("c0", Type::F32, false, sp());
    let c1 = f.add_local("c1", Type::F32, false, sp());
    let sum = f.add_local("sum", Type::F32, false, sp());
    let bb = f.add_block();
    f.block_mut(bb).push(assign(
        c0,
        Rvalue::BinaryOp {
            op: BinOp::FAdd,
            lhs: Operand::copy_local(a0),
            rhs: Operand::copy_local(b0),
        },
    ));
    f.block_mut(bb).push(assign(
        c1,
        Rvalue::BinaryOp {
            op: BinOp::FAdd,
            lhs: Operand::copy_local(a1),
            rhs: Operand::copy_local(b1),
        },
    ));
    f.block_mut(bb).push(assign(
        sum,
        Rvalue::BinaryOp {
            op: BinOp::FMul,
            lhs: Operand::copy_local(c0),
            rhs: Operand::copy_local(c1),
        },
    ));
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::copy_local(sum),
        span: sp(),
    });
    m.add_function(f);

    let before = m.clone();
    let metrics_size = run_single_pass(&mut m.clone(), PassId::Vectorize, &OptMode::Size);
    assert_eq!(metrics_size.funcs_changed, 0, "Size mode skips vectorization");

    let metrics_speed = run_single_pass(&mut m, PassId::Vectorize, &OptMode::Speed);
    assert_eq!(metrics_speed.funcs_changed, 1);
    let v = verify_pass_equivalence(&before, &m, PassId::Vectorize, &VerifyConfig::default());
    assert!(v.all_ok(), "{v:?}");
    assert!(matches!(
        v.functions[0].status,
        EquivStatus::Proved { method: ProofMethod::NativeSmtBitVec, .. }
    ));
}

#[test]
fn fixed_size_alloc_and_cold_outline_verify_equal() {
    let mut m = Module::new("b03_alloc_outline");
    let mut f = Function::new("check_and_box", Type::I32, sp());
    let x = f.add_param("x", Type::I32, false, sp());
    let cond = f.add_local("cond", Type::Bool, false, sp());
    let ptr = f.add_local(
        "ptr",
        Type::Ref { mutable: true, inner: Box::new(Type::I32) },
        false,
        sp(),
    );
    let out = f.add_local("out", Type::I32, false, sp());
    let b0 = f.add_block();
    let b_ok = f.add_block();
    let b_cold = f.add_block();
    f.block_mut(b0).push(assign(
        cond,
        Rvalue::BinaryOp {
            op: BinOp::Ge,
            lhs: Operand::copy_local(x),
            rhs: Operand::Const(ConstValue::I32(0)),
        },
    ));
    f.block_mut(b0).set_term(Terminator::Branch {
        cond: Operand::copy_local(cond),
        then_block: b_ok,
        else_block: b_cold,
        span: sp(),
    });
    f.block_mut(b_ok).push(assign(
        ptr,
        Rvalue::Alloc {
            ty: Type::I32,
            count: Operand::Const(ConstValue::U32(1)),
        },
    ));
    f.block_mut(b_ok).push(Statement::Assign {
        place: Place::local(ptr).deref(),
        rvalue: Rvalue::Use(Operand::copy_local(x)),
        span: sp(),
    });
    f.block_mut(b_ok).push(assign(out, Rvalue::Use(Operand::Copy(Place::local(ptr).deref()))));
    f.block_mut(b_ok).set_term(Terminator::Return {
        value: Operand::copy_local(out),
        span: sp(),
    });
    f.block_mut(b_cold).push(Statement::Print {
        format: PrintFormat::Signed,
        value: Some(Operand::copy_local(x)),
        newline: true,
        span: sp(),
    });
    f.block_mut(b_cold).set_term(Terminator::Trap {
        code: TrapCode::AssertFailed,
        span: sp(),
    });
    m.add_function(f);

    let mut p = ProfileData::new("x86_64-unknown-linux-gnu", "0.1.0");
    p.record_func("check_and_box", 100);
    p.record_block("check_and_box", b_cold.0, 0);

    let before_alloc = m.clone();
    let ma = run_single_pass(&mut m, PassId::FixedSizeAlloc, &OptMode::ProfileGuided(p.clone()));
    assert_eq!(ma.funcs_changed, 1);
    let va = verify_pass_equivalence(&before_alloc, &m, PassId::FixedSizeAlloc, &VerifyConfig::default());
    assert!(va.all_ok(), "{va:?}");
    assert!(matches!(va.functions[0].status, EquivStatus::Proved { .. }));

    let before_cold = m.clone();
    let mc = run_single_pass(&mut m, PassId::ColdOutline, &OptMode::ProfileGuided(p));
    assert_eq!(mc.funcs_changed, 1);
    assert!(m.functions.iter().any(|fn_| fn_.name.starts_with("__cold_outline_")));
    let vc = verify_pass_equivalence(&before_cold, &m, PassId::ColdOutline, &VerifyConfig::default());
    assert!(vc.all_ok(), "{vc:?}");
    assert!(matches!(vc.functions[0].status, EquivStatus::Proved { .. }));
}

#[test]
fn smt2_query_emission_and_unsound_float_identity_not_proved() {
    let mut arena = SymArena::new();
    let x = arena.intern(slime_mir::opt_verify::smt::SymExpr::Param {
        index: 0,
        name: "x".into(),
        ty_key: "f32".into(),
    });
    let pz = arena.from_mir_const(&ConstValue::F32(0.0));
    let xpz = arena.make_binop(BinOp::FAdd, "f32", x, pz);
    assert_ne!(x, xpz, "x + 0.0 must NEVER simplify to x for IEEE-754 floats");
    let eq_self = arena.make_binop(BinOp::Eq, "f32", x, x);
    assert_ne!(eq_self, arena.bool_const(true), "x == x must NEVER simplify to true for floats (NaN)");

    // Integer SMT-LIB2 rendering must produce valid check-sat query.
    let a = arena.intern(slime_mir::opt_verify::smt::SymExpr::Param {
        index: 0,
        name: "a".into(),
        ty_key: "i32".into(),
    });
    let b = arena.intern(slime_mir::opt_verify::smt::SymExpr::Param {
        index: 1,
        name: "b".into(),
        ty_key: "i32".into(),
    });
    let sum = arena.make_binop(BinOp::WrapAdd, "i32", a, b);
    let tr = arena.bool_const(true);
    let q = arena
        .render_smt2_equiv_query(tr, sum, a)
        .expect("bitvec smt2 query");
    assert!(q.contains("(set-logic ALL)") && q.contains("bvadd") && q.contains("(check-sat)"));

    // Verify independent single-fixture unsound check via check_function_equivalence.
    let mut m = Module::new("single_unsound");
    let mut f = Function::new("f", Type::I32, sp());
    let p = f.add_param("p", Type::I32, false, sp());
    let r = f.add_local("r", Type::I32, false, sp());
    let bb = f.add_block();
    f.block_mut(bb).push(assign(
        r,
        Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::copy_local(p),
            rhs: Operand::Const(ConstValue::I32(1)),
        },
    ));
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::copy_local(r),
        span: sp(),
    });
    m.add_function(f);

    let mut bad = m.clone();
    bad.functions[0].blocks[0].stmts[0] = assign(
        r,
        Rvalue::BinaryOp {
            op: BinOp::WrapAdd,
            lhs: Operand::copy_local(p),
            rhs: Operand::Const(ConstValue::I32(1)),
        },
    );
    let rep = check_function_equivalence(&m, &m.functions[0], &bad, &bad.functions[0], &VerifyConfig::default());
    assert!(matches!(rep.status, EquivStatus::Mismatch { .. }), "{rep:?}");
}

#[test]
fn round2_verifier_rejects_ref_aliasing_collection_operands_and_callee_epochs() {
    use slime_mir::opt_verify::bisim::{check_cfg_bisimulation, BisimResult};
    use slime_mir::types::ElemTypeId;

    let deref = |l: LocalId| Place {
        local: l,
        projections: vec![Projection::Deref],
    };
    let not_proved = |status: &EquivStatus, label: &str| {
        assert!(!matches!(status, EquivStatus::Proved { .. }), "{label} falsely proved: {status:?}");
    };

    // #1: bisim cross-block &mut ref deref store (999 vs 0) must NOT prove equal.
    let make_xblock_ref = |val: i32| {
        let mut m = Module::new("xbref");
        let mut f = Function::new("f", Type::I32, sp());
        let a = f.add_local("a", Type::I32, true, sp());
        let r = f.add_local("r", Type::Ref { inner: Box::new(Type::I32), mutable: true }, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        f.block_mut(b0).push(assign(a, Rvalue::Use(Operand::Const(ConstValue::I32(1)))));
        f.block_mut(b0).push(assign(r, Rvalue::Borrow { mutable: true, place: Place::local(a) }));
        f.block_mut(b0).set_term(Terminator::Goto(b1));
        f.block_mut(b1).push(Statement::Assign {
            place: deref(r),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::I32(val))),
            span: sp(),
        });
        f.block_mut(b1).set_term(Terminator::Return { value: Operand::copy_local(a), span: sp() });
        m.add_function(f);
        m
    };
    let b1 = make_xblock_ref(999);
    let a1 = make_xblock_ref(0);
    assert!(!matches!(check_cfg_bisimulation(&b1, &b1.functions[0], &a1, &a1.functions[0]), BisimResult::Proved { .. }));
    let rep1 = check_function_equivalence(&b1, &b1.functions[0], &a1, &a1.functions[0], &VerifyConfig::default());
    not_proved(&rep1.status, "#1 cross-block mut ref");

    // #2: sym copied &mut ref store (999 vs 0) must NOT prove equal.
    let make_copied_ref = |val: i32| {
        let mut m = Module::new("cpref");
        let mut f = Function::new("f", Type::I32, sp());
        let a = f.add_local("a", Type::I32, true, sp());
        let r1 = f.add_local("r1", Type::Ref { inner: Box::new(Type::I32), mutable: true }, false, sp());
        let r2 = f.add_local("r2", Type::Ref { inner: Box::new(Type::I32), mutable: true }, false, sp());
        let bb = f.add_block();
        f.block_mut(bb).push(assign(a, Rvalue::Use(Operand::Const(ConstValue::I32(1)))));
        f.block_mut(bb).push(assign(r1, Rvalue::Borrow { mutable: true, place: Place::local(a) }));
        f.block_mut(bb).push(assign(r2, Rvalue::Use(Operand::copy_local(r1))));
        f.block_mut(bb).push(Statement::Assign {
            place: deref(r2),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::I32(val))),
            span: sp(),
        });
        f.block_mut(bb).set_term(Terminator::Return { value: Operand::copy_local(a), span: sp() });
        m.add_function(f);
        m
    };
    let rep2 = check_function_equivalence(
        &make_copied_ref(999),
        &make_copied_ref(999).functions[0],
        &make_copied_ref(0),
        &make_copied_ref(0).functions[0],
        &VerifyConfig::default(),
    );
    not_proved(&rep2.status, "#2 copied mut ref");

    // #3: sym stale borrow arg reordered across call must NOT prove equal.
    let make_stale_borrow = |store_before: bool| {
        let mut m = Module::new("sbor");
        let mut ext = Function::new("ext_read", Type::I32, sp());
        ext.extern_c = Some(slime_mir::types::ExternFnId(0));
        ext.add_param("p", Type::Ref { inner: Box::new(Type::I32), mutable: false }, false, sp());
        let eb = ext.add_block();
        ext.block_mut(eb).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        let eid = m.add_function(ext);

        let mut f = Function::new("f", Type::I32, sp());
        let a = f.add_local("a", Type::I32, true, sp());
        let r = f.add_local("r", Type::Ref { inner: Box::new(Type::I32), mutable: false }, false, sp());
        let ret = f.add_local("ret", Type::I32, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        f.block_mut(b0).push(assign(a, Rvalue::Use(Operand::Const(ConstValue::I32(1)))));
        f.block_mut(b0).push(assign(r, Rvalue::Borrow { mutable: false, place: Place::local(a) }));
        if store_before {
            f.block_mut(b0).push(assign(a, Rvalue::Use(Operand::Const(ConstValue::I32(2)))));
        }
        f.block_mut(b0).set_term(Terminator::Call {
            callee: Operand::FuncRef(eid),
            args: vec![Operand::copy_local(r)],
            dst: Some(Place::local(ret)),
            next: b1,
            span: sp(),
        });
        if !store_before {
            f.block_mut(b1).push(assign(a, Rvalue::Use(Operand::Const(ConstValue::I32(2)))));
        }
        f.block_mut(b1).set_term(Terminator::Return { value: Operand::copy_local(ret), span: sp() });
        m.add_function(f);
        m
    };
    let sb_b = make_stale_borrow(true);
    let sb_a = make_stale_borrow(false);
    let rep3 = check_function_equivalence(&sb_b, &sb_b.functions[1], &sb_a, &sb_a.functions[1], &VerifyConfig::default());
    not_proved(&rep3.status, "#3 stale borrow arg");

    // #4 & #5: bisim/sym must encode ALL collection/alloc operands.
    let make_cols = |cap: u64, push_val: i32, rem_idx: u64, alloc_cnt: u64| {
        let mut m = Module::new("cols");
        let mut f = Function::new("f", Type::I32, sp());
        let c = f.add_local("c", Type::Columns(ElemTypeId(0)), true, sp());
        let x = f.add_local("x", Type::I32, false, sp());
        let al = f.add_local("al", Type::Ref { inner: Box::new(Type::I32), mutable: true }, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        f.block_mut(b0).push(assign(c, Rvalue::ColumnsNew { elem_type: ElemTypeId(0), capacity: Operand::Const(ConstValue::U64(cap)) }));
        f.block_mut(b0).push(Statement::ColumnsPush { columns: Place::local(c), value: Operand::Const(ConstValue::I32(push_val)), span: sp() });
        f.block_mut(b0).push(Statement::ColumnsRemove { columns: Place::local(c), index: Operand::Const(ConstValue::U64(rem_idx)), dst: Some(Place::local(x)), span: sp() });
        f.block_mut(b0).push(assign(al, Rvalue::Alloc { ty: Type::I32, count: Operand::Const(ConstValue::U64(alloc_cnt)) }));
        f.block_mut(b0).set_term(Terminator::Goto(b1));
        f.block_mut(b1).set_term(Terminator::Return { value: Operand::copy_local(x), span: sp() });
        m.add_function(f);
        m
    };
    let c_base = make_cols(16, 42, 0, 4);
    for (label, other) in [
        ("cap", make_cols(0, 42, 0, 4)),
        ("push", make_cols(16, 999, 0, 4)),
        ("rem_idx", make_cols(16, 42, 1, 4)),
        ("alloc", make_cols(16, 42, 0, 99999)),
    ] {
        assert!(!matches!(check_cfg_bisimulation(&c_base, &c_base.functions[0], &other, &other.functions[0]), BisimResult::Proved { .. }), "#4 bisim {label}");
        let rep = check_function_equivalence(&c_base, &c_base.functions[0], &other, &other.functions[0], &VerifyConfig::default());
        not_proved(&rep.status, label);
    }

    // #6: callee global_epoch must propagate back to caller.
    let make_g_epoch = |write_first: bool| {
        let mut m = Module::new("gep");
        let gid = slime_mir::types::GlobalId(0);
        m.globals.push(slime_mir::GlobalDef {
            id: gid,
            name: "g".into(),
            ty: Type::I32,
            init: ConstValue::I32(0),
            is_param: false,
            is_mut: true,
            span: sp(),
        });
        let mut wg = Function::new("write_g_1", Type::Unit, sp());
        let wb = wg.add_block();
        wg.block_mut(wb).push(Statement::WriteGlobal { global: gid, value: Operand::Const(ConstValue::I32(1)), span: sp() });
        wg.block_mut(wb).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
        let wid = m.add_function(wg);

        let mut f = Function::new("f", Type::I32, sp());
        let x = f.add_local("x", Type::I32, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        if !write_first {
            f.block_mut(b0).push(assign(x, Rvalue::ReadGlobal(gid)));
        }
        f.block_mut(b0).set_term(Terminator::Call {
            callee: Operand::FuncRef(wid),
            args: Vec::new(),
            dst: None,
            next: b1,
            span: sp(),
        });
        if write_first {
            f.block_mut(b1).push(assign(x, Rvalue::ReadGlobal(gid)));
        }
        f.block_mut(b1).set_term(Terminator::Return { value: Operand::copy_local(x), span: sp() });
        m.add_function(f);
        m
    };
    let ge_b = make_g_epoch(false);
    let ge_a = make_g_epoch(true);
    let rep6 = check_function_equivalence(&ge_b, &ge_b.functions[1], &ge_a, &ge_a.functions[1], &VerifyConfig::default());
    not_proved(&rep6.status, "#6 callee global_epoch");

    // #7: callee effect_epoch must propagate so two clock.now calls do not collide.
    let mut ep_m = Module::new("eep");
    let mut clk = Function::new("read_clk", Type::I32, sp());
    let ck = clk.add_local("ck", Type::I32, false, sp());
    let cb = clk.add_block();
    clk.block_mut(cb).push(Statement::CapabilityCall {
        cap: "clock".into(),
        method: "now".into(),
        args: Vec::new(),
        dst: Some(Place::local(ck)),
        span: sp(),
    });
    clk.block_mut(cb).set_term(Terminator::Return { value: Operand::copy_local(ck), span: sp() });
    let cid = ep_m.add_function(clk);
    let mut ep_b_fn = Function::new("f", Type::I32, sp());
    let a = ep_b_fn.add_local("a", Type::I32, false, sp());
    let b = ep_b_fn.add_local("b", Type::I32, false, sp());
    let r = ep_b_fn.add_local("r", Type::I32, false, sp());
    let e0 = ep_b_fn.add_block();
    let e1 = ep_b_fn.add_block();
    let e2 = ep_b_fn.add_block();
    ep_b_fn.block_mut(e0).set_term(Terminator::Call { callee: Operand::FuncRef(cid), args: Vec::new(), dst: Some(Place::local(a)), next: e1, span: sp() });
    ep_b_fn.block_mut(e1).set_term(Terminator::Call { callee: Operand::FuncRef(cid), args: Vec::new(), dst: Some(Place::local(b)), next: e2, span: sp() });
    ep_b_fn.block_mut(e2).push(assign(r, Rvalue::BinaryOp { op: BinOp::BitXor, lhs: Operand::copy_local(a), rhs: Operand::copy_local(b) }));
    ep_b_fn.block_mut(e2).set_term(Terminator::Return { value: Operand::copy_local(r), span: sp() });
    ep_m.add_function(ep_b_fn);
    let mut ep_a_m = ep_m.clone();
    ep_a_m.functions[1].blocks[2].stmts[0] = assign(r, Rvalue::Use(Operand::Const(ConstValue::I32(0))));
    let rep7 = check_function_equivalence(&ep_m, &ep_m.functions[1], &ep_a_m, &ep_a_m.functions[1], &VerifyConfig::default());
    not_proved(&rep7.status, "#7 callee effect_epoch");

    // #8: proven bisim mismatch must NOT downgrade to EquivalentByFuzz on fuzz NoDiff.
    let make_rare_loop = |drop_assert: bool| {
        let mut m = Module::new("rare");
        let mut f = Function::new("f", Type::I32, sp());
        let x = f.add_param("x", Type::I32, false, sp());
        let cond = f.add_local("cond", Type::Bool, false, sp());
        let ok = f.add_local("ok", Type::Bool, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        let b2 = f.add_block();
        f.block_mut(b0).push(assign(cond, Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(x), rhs: Operand::Const(ConstValue::I32(0)) }));
        f.block_mut(b0).set_term(Terminator::Branch { cond: Operand::copy_local(cond), then_block: b1, else_block: b2, span: sp() });
        f.block_mut(b1).set_term(Terminator::Goto(b0));
        if !drop_assert {
            f.block_mut(b2).push(assign(ok, Rvalue::BinaryOp { op: BinOp::Ne, lhs: Operand::copy_local(x), rhs: Operand::Const(ConstValue::I32(0x1357_2468)) }));
            f.block_mut(b2).push(Statement::Assert { cond: Operand::copy_local(ok), code: TrapCode::OutOfBounds, span: sp() });
        }
        f.block_mut(b2).set_term(Terminator::Return { value: Operand::copy_local(x), span: sp() });
        m.add_function(f);
        m
    };
    let rl_b = make_rare_loop(false);
    let rl_a = make_rare_loop(true);
    let rep8 = check_function_equivalence(&rl_b, &rl_b.functions[0], &rl_a, &rl_a.functions[0], &VerifyConfig::default());
    assert!(matches!(rep8.status, EquivStatus::Mismatch { .. }), "#8 downgraded bisim mismatch: {rep8:?}");

    // #12: verify_pass_equivalence rejects duplicate fn names, cleared entry_points, and flipped is_pub.
    let mut base12 = Module::new("mod12");
    let mut f12 = Function::new("f", Type::I32, sp());
    let b = f12.add_block();
    f12.block_mut(b).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(1)), span: sp() });
    let fid12 = base12.add_function(f12);
    base12.entry_points.push(fid12);

    let mut dup_m = base12.clone();
    let mut dup_f = base12.functions[0].clone();
    dup_f.blocks[0].set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(2)), span: sp() });
    dup_m.add_function(dup_f);
    assert!(!verify_pass_equivalence(&base12, &dup_m, PassId::DeadStoreElim, &VerifyConfig::default()).all_ok(), "#12 dup fn");

    let mut ep_clr = base12.clone();
    ep_clr.entry_points.clear();
    assert!(!verify_pass_equivalence(&base12, &ep_clr, PassId::DeadStoreElim, &VerifyConfig::default()).all_ok(), "#12 entry_points");

    let mut pub_flip = base12.clone();
    pub_flip.functions[0].is_pub = true;
    assert!(!verify_pass_equivalence(&base12, &pub_flip, PassId::DeadStoreElim, &VerifyConfig::default()).all_ok(), "#12 is_pub");
}

#[test]
fn round2_optimizer_passes_preserve_effects_and_z3_uses_portable_overflow() {
    use slime_mir::opt_verify::smt::{run_z3_query, SymExpr, Z3Verdict};
    use slime_mir::types::ElemTypeId;

    // #10: portable SMT-LIB2 overflow encoding (zero non-standard bvsaddo/bvssubo/bvsmulo).
    let mut arena = SymArena::new();
    let x = arena.intern(SymExpr::Param { index: 0, name: "x".into(), ty_key: "i32".into() });
    let y = arena.intern(SymExpr::Param { index: 1, name: "y".into(), ty_key: "i32".into() });
    for op in [BinOp::CheckedAdd, BinOp::CheckedSub, BinOp::CheckedMul] {
        let ov = arena.make_overflow(op, "i32", x, y);
        let tr = arena.bool_const(true);
        let fl = arena.bool_const(false);
        let q = arena.render_smt2_equiv_query(tr, ov, fl).expect("overflow smt2");
        for banned in ["bvsaddo", "bvuaddo", "bvssubo", "bvusubo", "bvsmulo", "bvumulo"] {
            assert!(!q.contains(banned), "non-portable SMT op `{banned}` in query: {q}");
        }
        if let Some(z3) = slime_mir::opt_verify::smt::resolve_z3_bin(None) {
            let v = run_z3_query(Some(&z3), &q, 2_000);
            assert_eq!(v, Z3Verdict::Sat, "Z3 must find overflow witness for {op:?}: {q}");
        }
    }

    // #14: bounds_elim clears proved_asserts on ColumnsPop/TableRemove/etc.
    let mut m14 = Module::new("b14");
    let mut f14 = Function::new("f", Type::I32, sp());
    let cols = f14.add_param("cols", Type::Columns(ElemTypeId(0)), true, sp());
    let c = f14.add_param("c", Type::Bool, false, sp());
    let bb = f14.add_block();
    f14.block_mut(bb).push(Statement::Assert { cond: Operand::copy_local(c), code: TrapCode::OutOfBounds, span: sp() });
    f14.block_mut(bb).push(Statement::ColumnsPop { columns: Place::local(cols), dst: None, span: sp() });
    f14.block_mut(bb).push(Statement::Assert { cond: Operand::copy_local(c), code: TrapCode::OutOfBounds, span: sp() });
    f14.block_mut(bb).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
    m14.add_function(f14);
    run_single_pass(&mut m14, PassId::BoundsElim, &OptMode::Speed);
    let asserts = m14.functions[0].blocks[0].stmts.iter().filter(|s| matches!(s, Statement::Assert { .. })).count();
    assert_eq!(asserts, 2, "#14 bounds_elim must keep second Assert after ColumnsPop");

    // #15: specialize must not specialize a parameter overwritten by CapabilityCall dst.
    let mut m15 = Module::new("s15");
    let mut h = Function::new("h", Type::I32, sp());
    let p = h.add_param("p", Type::I32, true, sp());
    let r = h.add_local("r", Type::I32, false, sp());
    let hb = h.add_block();
    h.block_mut(hb).push(Statement::CapabilityCall {
        cap: "clock".into(),
        method: "now".into(),
        args: Vec::new(),
        dst: Some(Place::local(p)),
        span: sp(),
    });
    h.block_mut(hb).push(assign(r, Rvalue::Use(Operand::copy_local(p))));
    h.block_mut(hb).set_term(Terminator::Return { value: Operand::copy_local(r), span: sp() });
    let hid = m15.add_function(h);
    let mut c15 = Function::new("caller", Type::I32, sp());
    let out = c15.add_local("out", Type::I32, false, sp());
    let cb0 = c15.add_block();
    let cb1 = c15.add_block();
    c15.block_mut(cb0).set_term(Terminator::Call {
        callee: Operand::FuncRef(hid),
        args: vec![Operand::Const(ConstValue::I32(7))],
        dst: Some(Place::local(out)),
        next: cb1,
        span: sp(),
    });
    c15.block_mut(cb1).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp() });
    m15.add_function(c15);
    let rep15 = run_pipeline_checked(&mut m15, &OptMode::Speed, &VerifyConfig::default()).expect("verified");
    assert!(rep15.passes.iter().all(|pm| pm.rejected_count == 0));
    if let Some(spec) = m15.functions.iter().find(|f| f.name.contains("__spec_")) {
        let uses_const_7 = spec.blocks[0].stmts.iter().any(|s| {
            matches!(s, Statement::Assign { rvalue: Rvalue::Use(Operand::Const(ConstValue::I32(7))), .. })
        });
        assert!(!uses_const_7, "#15 specialized param overwritten by CapabilityCall");
    }

    // #16: inline must reject may_park callee inside real_time non-parking caller.
    let mut m16 = Module::new("i16");
    let mut park = Function::new("parker", Type::I32, sp());
    park.is_may_park = true;
    let pb = park.add_block();
    park.block_mut(pb).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(1)), span: sp() });
    let pid = m16.add_function(park);
    let mut rt = Function::new("rt_fn", Type::I32, sp());
    rt.is_real_time = true;
    rt.is_may_park = false;
    let rr = rt.add_local("rr", Type::I32, false, sp());
    let rb0 = rt.add_block();
    let rb1 = rt.add_block();
    rt.block_mut(rb0).set_term(Terminator::Call {
        callee: Operand::FuncRef(pid),
        args: Vec::new(),
        dst: Some(Place::local(rr)),
        next: rb1,
        span: sp(),
    });
    rt.block_mut(rb1).set_term(Terminator::Return { value: Operand::copy_local(rr), span: sp() });
    m16.add_function(rt);
    let pm16 = run_single_pass(&mut m16, PassId::Inline, &OptMode::Speed);
    assert_eq!(pm16.funcs_changed, 0, "#16 must not inline is_may_park into is_real_time caller");

    // #17: dead_store must keep store read by trap_cleanup block.
    let mut m17 = Module::new("d17");
    let mut f17 = Function::new("f", Type::I32, sp());
    let d = f17.add_param("d", Type::I32, false, sp());
    let x = f17.add_local("x", Type::I32, true, sp());
    let q = f17.add_local("q", Type::I32, false, sp());
    let b0 = f17.add_block();
    let b_clean = f17.add_block();
    f17.trap_cleanup.insert(b0, b_clean);
    f17.block_mut(b0).push(assign(x, Rvalue::Use(Operand::Const(ConstValue::I32(1)))));
    f17.block_mut(b0).push(assign(q, Rvalue::BinaryOp {
        op: BinOp::CheckedDiv,
        lhs: Operand::Const(ConstValue::I32(10)),
        rhs: Operand::copy_local(d),
    }));
    f17.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(q), span: sp() });
    f17.block_mut(b_clean).push(Statement::Print {
        format: slime_mir::PrintFormat::Signed,
        value: Some(Operand::copy_local(x)),
        newline: true,
        span: sp(),
    });
    f17.block_mut(b_clean).set_term(Terminator::Trap { code: TrapCode::DivideByZero, span: sp() });
    m17.add_function(f17);
    run_single_pass(&mut m17, PassId::DeadStoreElim, &OptMode::Speed);
    let kept_x = m17.functions[0].blocks[0].stmts.iter().any(|s| {
        matches!(s, Statement::Assign { place, .. } if place.local == x)
    });
    assert!(kept_x, "#17 dead_store must keep x = 1 read by trap_cleanup");
}

#[test]
fn round2_pipeline_never_erases_fallback_behind_later_proved_pass() {
    use slime_mir::opt::FunctionProofOutcome;
    // Construct a looping caller of a constant-arg callee (so `specialize` rewrites it
    // and falls back on loop+__spec_ expansion), plus a redundant copy in the caller so
    // `copy_removal` later modifies and bisim-proves it. Final report must KEEP FallbackTested.
    let mut m = Module::new("fb_keep");
    let mut h = Function::new("h", Type::I32, sp());
    let p = h.add_param("p", Type::I32, false, sp());
    let r = h.add_local("r", Type::I32, false, sp());
    let hb = h.add_block();
    h.block_mut(hb).push(assign(
        r,
        Rvalue::BinaryOp {
            op: BinOp::WrapAdd,
            lhs: Operand::copy_local(p),
            rhs: Operand::Const(ConstValue::I32(1)),
        },
    ));
    h.block_mut(hb).set_term(Terminator::Return { value: Operand::copy_local(r), span: sp() });
    let hid = m.add_function(h);

    let mut caller = Function::new("loop_caller", Type::I32, sp());
    let n = caller.add_param("n", Type::I32, false, sp());
    let acc = caller.add_local("acc", Type::I32, true, sp());
    let tmp = caller.add_local("tmp", Type::I32, true, sp());
    let cond = caller.add_local("cond", Type::Bool, false, sp());
    let b0 = caller.add_block();
    let b1 = caller.add_block();
    let b2 = caller.add_block();
    let b3 = caller.add_block();
    caller.block_mut(b0).push(assign(tmp, Rvalue::Use(Operand::copy_local(n))));
    caller.block_mut(b0).push(assign(tmp, Rvalue::Use(Operand::copy_local(tmp))));
    caller.block_mut(b0).push(assign(cond, Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(tmp), rhs: Operand::Const(ConstValue::I32(0)) }));
    caller.block_mut(b0).set_term(Terminator::Branch { cond: Operand::copy_local(cond), then_block: b1, else_block: b3, span: sp() });
    caller.block_mut(b1).set_term(Terminator::Call {
        callee: Operand::FuncRef(hid),
        args: vec![Operand::Const(ConstValue::I32(7))],
        dst: Some(Place::local(acc)),
        next: b2,
        span: sp(),
    });
    caller.block_mut(b2).set_term(Terminator::Goto(b0));
    caller.block_mut(b3).set_term(Terminator::Return { value: Operand::copy_local(acc), span: sp() });
    m.add_function(caller);

    let rep = run_pipeline_checked(&mut m, &OptMode::Speed, &VerifyConfig::default()).expect("ok");
    let spec_pm = rep.passes.iter().find(|p| p.pass == PassId::Specialize).expect("spec pass");
    if spec_pm.fallback_functions.iter().any(|(name, _)| name == "loop_caller") {
        assert!(
            matches!(
                rep.function_outcomes.get("loop_caller"),
                Some(FunctionProofOutcome::FallbackTested { .. })
            ),
            "later proved pass erased FallbackTested: {:?}",
            rep.function_outcomes.get("loop_caller")
        );
    }
}
