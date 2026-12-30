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
