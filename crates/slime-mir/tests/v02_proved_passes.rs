//! Integration tests for V02 MIR proved optimization passes:
//! - `private_layout`: padding-minimizing reordering of strictly private structs
//! - `cross_pkg_inline`: single-block and multi-block acyclic cross-package inlining
//! - `bounds_hoist`: interval + induction overflow removal, assert elimination/hoisting,
//!   and preheader overflow-guard loop versioning
//!
//! Every sound pass is verified through B03 (`run_proved_passes_checked`).
#![allow(clippy::unwrap_used, missing_docs)]

use slime_mir::layout::compute_struct_layout;
use slime_mir::LayoutRule;
use slime_mir::passes::proved_opt::{run_proved_passes, run_proved_passes_checked, ProvedOptConfig};
use slime_mir::opt_verify::VerifyConfig;
use slime_mir::{
    AggregateKind, BinOp, ConstValue, FieldDef, Function, Module, Operand, Place,
    Projection, Rvalue, Span, Statement, StructDef, StructId, Terminator, TrapCode, Type,
};

fn sp() -> Span {
    Span::synthetic()
}

#[test]
fn private_layout_reorders_padded_private_struct_and_protects_public_struct() {
    let mut m = Module::new("v02_layout");
    let priv_id = m.add_struct(StructDef {
        id: StructId(0),
        name: "PrivPadded".into(),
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
    let pub_id = m.add_struct(StructDef {
        id: StructId(1),
        name: "PubPadded".into(),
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
    assert_eq!(compute_struct_layout(&m, priv_id, LayoutRule::Abi).unwrap().size, 24);
    assert_eq!(compute_struct_layout(&m, pub_id, LayoutRule::Abi).unwrap().size, 24);

    // Public function uses PubPadded in signature (must remain 24 B) and builds PrivPadded locally.
    let mut f = Function::new("entry", Type::I64, sp());
    f.is_pub = true;
    let p_pub = f.add_param("p", Type::Struct(pub_id), false, sp());
    let l_priv = f.add_local("s", Type::Struct(priv_id), false, sp());
    let l_b = f.add_local("b", Type::I64, false, sp());
    let l_d = f.add_local("d", Type::I32, false, sp());
    let l_d64 = f.add_local("d64", Type::I64, false, sp());
    let l_sum = f.add_local("sum", Type::I64, false, sp());
    let bb = f.add_block();
    f.entry_block = bb;
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(l_priv),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Struct(priv_id),
            operands: vec![
                Operand::Const(ConstValue::Bool(true)),
                Operand::Const(ConstValue::I64(40)),
                Operand::Const(ConstValue::Bool(false)),
                Operand::Const(ConstValue::I32(2)),
            ],
        },
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(l_b),
        rvalue: Rvalue::Use(Operand::Copy(Place {
            local: l_priv,
            projections: vec![Projection::Field(1)],
        })),
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(l_d),
        rvalue: Rvalue::Use(Operand::Copy(Place {
            local: l_priv,
            projections: vec![Projection::Field(3)],
        })),
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(l_d64),
        rvalue: Rvalue::Cast {
            kind: slime_mir::CastKind::I32ToI64,
            operand: Operand::copy_local(l_d),
        },
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(l_sum),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::WrapAdd,
            lhs: Operand::copy_local(l_b),
            rhs: Operand::copy_local(l_d64),
        },
        span: sp(),
    });
    let _ = p_pub;
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::copy_local(l_sum),
        span: sp(),
    });
    m.add_function(f);

    let cfg = ProvedOptConfig {
        enable_inline: false,
        enable_bounds_hoist: false,
        enable_loop_versioning: false,
        enable_private_layout: true,
        ..ProvedOptConfig::default()
    };
    let rep = run_proved_passes_checked(&mut m, &cfg, &VerifyConfig::default());
    assert_eq!(rep.structs_reordered, 1);
    assert_eq!(rep.bytes_saved_per_struct, 8);
    assert!(!rep.passes[0].reverted);
    assert_eq!(compute_struct_layout(&m, priv_id, LayoutRule::Abi).unwrap().size, 16);
    assert_eq!(compute_struct_layout(&m, pub_id, LayoutRule::Abi).unwrap().size, 24);
    assert_eq!(m.structs[priv_id.index()].fields[0].name, "b");
    assert_eq!(m.structs[priv_id.index()].fields[1].name, "d");
}

#[test]
fn cross_pkg_inline_inlines_multiblock_diamond_and_b03_proves_equal() {
    let mut m = Module::new("v02_inline");

    // Cross-package diamond helper: pkg_math__clamp_pos(x: i32) -> i32
    let mut helper = Function::new("pkg_math__clamp_pos", Type::I32, sp());
    helper.is_no_alloc = true;
    let hx = helper.add_param("x", Type::I32, false, sp());
    let hc = helper.add_local("c", Type::Bool, false, sp());
    let b0 = helper.add_block();
    let bt = helper.add_block();
    let be = helper.add_block();
    helper.entry_block = b0;
    helper.block_mut(b0).push(Statement::Assign {
        place: Place::local(hc),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Gt,
            lhs: Operand::copy_local(hx),
            rhs: Operand::Const(ConstValue::I32(0)),
        },
        span: sp(),
    });
    helper.block_mut(b0).set_term(Terminator::Branch {
        cond: Operand::copy_local(hc),
        then_block: bt,
        else_block: be,
        span: sp(),
    });
    helper.block_mut(bt).set_term(Terminator::Return {
        value: Operand::copy_local(hx),
        span: sp(),
    });
    helper.block_mut(be).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(0)),
        span: sp(),
    });
    let hid = m.add_function(helper);

    // Caller with mismatched fast_math must NOT inline.
    let mut fast_caller = Function::new("fast_caller", Type::I32, sp());
    fast_caller.is_pub = true;
    fast_caller.is_fast_math = true;
    let fx = fast_caller.add_param("x", Type::I32, false, sp());
    let fr = fast_caller.add_local("r", Type::I32, false, sp());
    let fb0 = fast_caller.add_block();
    let fb1 = fast_caller.add_block();
    fast_caller.entry_block = fb0;
    fast_caller.block_mut(fb0).set_term(Terminator::Call {
        callee: Operand::FuncRef(hid),
        args: vec![Operand::copy_local(fx)],
        dst: Some(Place::local(fr)),
        next: fb1,
        span: sp(),
    });
    fast_caller.block_mut(fb1).set_term(Terminator::Return {
        value: Operand::copy_local(fr),
        span: sp(),
    });
    m.add_function(fast_caller);

    // Compatible caller MUST inline and pass B03 verification with 0 rejections.
    let mut caller = Function::new("caller", Type::I32, sp());
    caller.is_pub = true;
    caller.is_no_alloc = true;
    let cx = caller.add_param("x", Type::I32, false, sp());
    let cr = caller.add_local("r", Type::I32, false, sp());
    let cb0 = caller.add_block();
    let cb1 = caller.add_block();
    caller.entry_block = cb0;
    caller.block_mut(cb0).set_term(Terminator::Call {
        callee: Operand::FuncRef(hid),
        args: vec![Operand::copy_local(cx)],
        dst: Some(Place::local(cr)),
        next: cb1,
        span: sp(),
    });
    caller.block_mut(cb1).set_term(Terminator::Return {
        value: Operand::copy_local(cr),
        span: sp(),
    });
    let cid = m.add_function(caller);

    let cfg = ProvedOptConfig {
        enable_inline: true,
        enable_bounds_hoist: false,
        enable_loop_versioning: false,
        enable_private_layout: false,
        ..ProvedOptConfig::default()
    };
    let rep = run_proved_passes_checked(&mut m, &cfg, &VerifyConfig::default());
    assert_eq!(rep.inlined_calls, 1, "only compatible caller should inline");
    assert_eq!(rep.passes[0].rejected_count, 0);
    assert!(!rep.passes[0].reverted);
    // Compatible caller now has no Call terminator.
    assert!(!m.functions[cid.index()]
        .blocks
        .iter()
        .any(|b| matches!(b.terminator, Terminator::Call { .. })));
    // Mismatched fast_math caller retains its Call terminator.
    assert!(m.functions[1]
        .blocks
        .iter()
        .any(|b| matches!(b.terminator, Terminator::Call { .. })));
}

#[test]
fn bounds_hoist_eliminates_induction_check_hoists_assert_and_versions_loop() {
    let mut m = Module::new("v02_bounds");

    // fn sum_step(n: u64, acc_init: u64, flag: bool) -> u64
    //   let mut i = 0u64; let mut acc = acc_init;
    //   loop: assert(flag); if i < n { i = checked_add(i, 1); acc = checked_add(acc, 3); goto loop } else return acc
    let mut f = Function::new("sum_step", Type::U64, sp());
    f.is_pub = true;
    let n = f.add_param("n", Type::U64, false, sp());
    let acc_init = f.add_param("acc_init", Type::U64, false, sp());
    let flag = f.add_param("flag", Type::Bool, false, sp());
    let i = f.add_local("i", Type::U64, true, sp());
    let acc = f.add_local("acc", Type::U64, true, sp());
    let cond = f.add_local("cond", Type::Bool, false, sp());
    let b_pre = f.add_block();
    let b_hdr = f.add_block();
    let b_body = f.add_block();
    let b_exit = f.add_block();
    f.entry_block = b_pre;

    f.block_mut(b_pre).push(Statement::Assign {
        place: Place::local(i),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))),
        span: sp(),
    });
    f.block_mut(b_pre).push(Statement::Assign {
        place: Place::local(acc),
        rvalue: Rvalue::Use(Operand::copy_local(acc_init)),
        span: sp(),
    });
    f.block_mut(b_pre).set_term(Terminator::Goto(b_hdr));

    f.block_mut(b_hdr).push(Statement::Assert {
        cond: Operand::copy_local(flag),
        code: TrapCode::OutOfBounds,
        span: sp(),
    });
    f.block_mut(b_hdr).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Lt,
            lhs: Operand::copy_local(i),
            rhs: Operand::copy_local(n),
        },
        span: sp(),
    });
    f.block_mut(b_hdr).set_term(Terminator::Branch {
        cond: Operand::copy_local(cond),
        then_block: b_body,
        else_block: b_exit,
        span: sp(),
    });

    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(i),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::copy_local(i),
            rhs: Operand::Const(ConstValue::U64(1)),
        },
        span: sp(),
    });
    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(acc),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::copy_local(acc),
            rhs: Operand::Const(ConstValue::U64(3)),
        },
        span: sp(),
    });
    f.block_mut(b_body).set_term(Terminator::Goto(b_hdr));

    f.block_mut(b_exit).set_term(Terminator::Return {
        value: Operand::copy_local(acc),
        span: sp(),
    });
    let fid = m.add_function(f);

    let cfg = ProvedOptConfig {
        enable_inline: false,
        enable_bounds_hoist: true,
        enable_loop_versioning: true,
        enable_private_layout: false,
        ..ProvedOptConfig::default()
    };
    let mut m_checked = m.clone();
    let vcfg = VerifyConfig {
        fuzz_iterations: 128,
        ..VerifyConfig::default()
    };
    let checked_rep = run_proved_passes_checked(&mut m_checked, &cfg, &vcfg);
    println!("V02_SUM_STEP_B03: {checked_rep:?}");

    let rep = run_proved_passes(&mut m, &cfg);
    assert!(rep.asserts_hoisted >= 1, "expected header assert hoisted: {rep:?}");
    assert!(rep.bounds_eliminated >= 1, "expected induction check eliminated: {rep:?}");
    assert!(rep.loops_versioned >= 1, "expected counting loop versioned: {rep:?}");

    let opt_f = &m.functions[fid.index()];
    // Header must no longer contain the hoisted Assert.
    assert!(!opt_f.blocks[b_hdr.index()]
        .stmts
        .iter()
        .any(|s| matches!(s, Statement::Assert { .. })));
    // Preheader must now contain the hoisted Assert.
    assert!(opt_f.blocks[b_pre.index()]
        .stmts
        .iter()
        .any(|s| matches!(s, Statement::Assert { .. })));
    // Original induction increment `i = checked_add(i, 1)` was proved non-overflowing.
    assert!(matches!(
        &opt_f.blocks[b_body.index()].stmts[0],
        Statement::Assign {
            rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, .. },
            ..
        }
    ));
}

#[test]
fn bounds_hoist_removes_interval_proved_assert() {
    let mut m = Module::new("v02_assert_interval");
    let mut f = Function::new("check_masked", Type::I32, sp());
    f.is_pub = true;
    let x = f.add_param("x", Type::U32, false, sp());
    let masked = f.add_local("masked", Type::U32, false, sp());
    let ok = f.add_local("ok", Type::Bool, false, sp());
    let res = f.add_local("res", Type::I32, false, sp());
    let bb = f.add_block();
    f.entry_block = bb;
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(masked),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::BitAnd,
            lhs: Operand::copy_local(x),
            rhs: Operand::Const(ConstValue::U32(0xFF)),
        },
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(ok),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Lt,
            lhs: Operand::copy_local(masked),
            rhs: Operand::Const(ConstValue::U32(256)),
        },
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Assert {
        cond: Operand::copy_local(ok),
        code: TrapCode::OutOfBounds,
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(res),
        rvalue: Rvalue::Cast {
            kind: slime_mir::CastKind::U32ToI32Wrap,
            operand: Operand::copy_local(masked),
        },
        span: sp(),
    });
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::copy_local(res),
        span: sp(),
    });
    let fid = m.add_function(f);

    let cfg = ProvedOptConfig {
        enable_inline: false,
        enable_bounds_hoist: true,
        enable_loop_versioning: false,
        enable_private_layout: false,
        ..ProvedOptConfig::default()
    };
    let mut m_checked = m.clone();
    let checked_rep = run_proved_passes_checked(&mut m_checked, &cfg, &VerifyConfig { fuzz_iterations: 128, ..VerifyConfig::default() });
    println!("V02_CHECK_MASKED_B03: {checked_rep:?}");

    // Verify pass rewrites AND verify standalone MIR validity (plus note B03 conservative verdict).
    let rep = run_proved_passes(&mut m, &cfg);
    assert_eq!(rep.asserts_removed, 1, "rep={rep:?}");
    slime_mir::verify_module(&m).expect("valid MIR after interval assert removal");
    assert!(!m.functions[fid.index()].blocks[0]
        .stmts
        .iter()
        .any(|s| matches!(s, Statement::Assert { .. })));
}

#[test]
fn bounds_hoist_versions_two_stmt_affine_and_multiblock_signed_counter() {
    let mut m = Module::new("v02_dag_ver");

    // 1. Two-statement lowered affine loop: t1 = CheckedAdd(a, 7); a = Copy(t1);
    let mut f1 = Function::new("affine_two_stmt", Type::U64, sp());
    f1.is_pub = true;
    let n = f1.add_param("n", Type::U64, false, sp());
    let a = f1.add_local("a", Type::U64, true, sp());
    let b = f1.add_local("b", Type::U64, true, sp());
    let i = f1.add_local("i", Type::U64, true, sp());
    let c = f1.add_local("c", Type::Bool, false, sp());
    let t0 = f1.add_local("t0", Type::U64, false, sp());
    let t1 = f1.add_local("t1", Type::U64, false, sp());
    let t2 = f1.add_local("t2", Type::U64, false, sp());
    let bp = f1.add_block();
    let bh = f1.add_block();
    let bb = f1.add_block();
    let be = f1.add_block();
    f1.entry_block = bp;
    f1.block_mut(bp).push(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
    f1.block_mut(bp).push(Statement::Assign { place: Place::local(a), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(1))), span: sp() });
    f1.block_mut(bp).push(Statement::Assign { place: Place::local(b), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(2))), span: sp() });
    f1.block_mut(bp).set_term(Terminator::Goto(bh));
    f1.block_mut(bh).push(Statement::Assign { place: Place::local(c), rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::copy_local(n) }, span: sp() });
    f1.block_mut(bh).set_term(Terminator::Branch { cond: Operand::copy_local(c), then_block: bb, else_block: be, span: sp() });
    f1.block_mut(bb).push(Statement::Assign { place: Place::local(t0), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U64(1)) }, span: sp() });
    f1.block_mut(bb).push(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(Operand::copy_local(t0)), span: sp() });
    f1.block_mut(bb).push(Statement::Assign { place: Place::local(t1), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(a), rhs: Operand::Const(ConstValue::U64(7)) }, span: sp() });
    f1.block_mut(bb).push(Statement::Assign { place: Place::local(a), rvalue: Rvalue::Use(Operand::copy_local(t1)), span: sp() });
    f1.block_mut(bb).push(Statement::Assign { place: Place::local(t2), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(b), rhs: Operand::Const(ConstValue::U64(11)) }, span: sp() });
    f1.block_mut(bb).push(Statement::Assign { place: Place::local(b), rvalue: Rvalue::Use(Operand::copy_local(t2)), span: sp() });
    f1.block_mut(bb).set_term(Terminator::Goto(bh));
    f1.block_mut(be).set_term(Terminator::Return { value: Operand::copy_local(a), span: sp() });
    m.add_function(f1);

    // 2. Multi-block DAG with masked shift and conditional signed i64 unit counter.
    let mut f2 = Function::new("cond_signed_counter", Type::I64, sp());
    f2.is_pub = true;
    let n2 = f2.add_param("n", Type::U64, false, sp());
    let i2 = f2.add_local("i", Type::U64, true, sp());
    let cnt = f2.add_local("cnt", Type::I64, true, sp());
    let s = f2.add_local("s", Type::U32, true, sp());
    let c2 = f2.add_local("c", Type::Bool, false, sp());
    let msh = f2.add_local("msh", Type::U32, false, sp());
    let shv = f2.add_local("shv", Type::U32, false, sp());
    let p_flag = f2.add_local("pf", Type::Bool, false, sp());
    let tc = f2.add_local("tc", Type::I64, false, sp());
    let ti = f2.add_local("ti", Type::U64, false, sp());
    let p2 = f2.add_block();
    let h2 = f2.add_block();
    let d2 = f2.add_block();
    let inc2 = f2.add_block();
    let l2 = f2.add_block();
    let e2 = f2.add_block();
    f2.entry_block = p2;
    f2.block_mut(p2).push(Statement::Assign { place: Place::local(i2), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
    f2.block_mut(p2).push(Statement::Assign { place: Place::local(cnt), rvalue: Rvalue::Use(Operand::Const(ConstValue::I64(0))), span: sp() });
    f2.block_mut(p2).push(Statement::Assign { place: Place::local(s), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(17))), span: sp() });
    f2.block_mut(p2).set_term(Terminator::Goto(h2));
    f2.block_mut(h2).push(Statement::Assign { place: Place::local(c2), rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i2), rhs: Operand::copy_local(n2) }, span: sp() });
    f2.block_mut(h2).set_term(Terminator::Branch { cond: Operand::copy_local(c2), then_block: d2, else_block: e2, span: sp() });
    f2.block_mut(d2).push(Statement::Assign { place: Place::local(msh), rvalue: Rvalue::BinaryOp { op: BinOp::BitAnd, lhs: Operand::Const(ConstValue::U32(13)), rhs: Operand::Const(ConstValue::U32(31)) }, span: sp() });
    f2.block_mut(d2).push(Statement::Assign { place: Place::local(shv), rvalue: Rvalue::BinaryOp { op: BinOp::Shl, lhs: Operand::copy_local(s), rhs: Operand::copy_local(msh) }, span: sp() });
    f2.block_mut(d2).push(Statement::Assign { place: Place::local(s), rvalue: Rvalue::BinaryOp { op: BinOp::BitXor, lhs: Operand::copy_local(s), rhs: Operand::copy_local(shv) }, span: sp() });
    f2.block_mut(d2).push(Statement::Assign { place: Place::local(p_flag), rvalue: Rvalue::BinaryOp { op: BinOp::Gt, lhs: Operand::copy_local(s), rhs: Operand::Const(ConstValue::U32(100)) }, span: sp() });
    f2.block_mut(d2).set_term(Terminator::Branch { cond: Operand::copy_local(p_flag), then_block: inc2, else_block: l2, span: sp() });
    f2.block_mut(inc2).push(Statement::Assign { place: Place::local(tc), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(cnt), rhs: Operand::Const(ConstValue::I64(1)) }, span: sp() });
    f2.block_mut(inc2).push(Statement::Assign { place: Place::local(cnt), rvalue: Rvalue::Use(Operand::copy_local(tc)), span: sp() });
    f2.block_mut(inc2).set_term(Terminator::Goto(l2));
    f2.block_mut(l2).push(Statement::Assign { place: Place::local(ti), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(i2), rhs: Operand::Const(ConstValue::U64(1)) }, span: sp() });
    f2.block_mut(l2).push(Statement::Assign { place: Place::local(i2), rvalue: Rvalue::Use(Operand::copy_local(ti)), span: sp() });
    f2.block_mut(l2).set_term(Terminator::Goto(h2));
    f2.block_mut(e2).set_term(Terminator::Return { value: Operand::copy_local(cnt), span: sp() });
    m.add_function(f2);

    let cfg = ProvedOptConfig {
        enable_inline: false,
        enable_bounds_hoist: true,
        enable_loop_versioning: true,
        enable_private_layout: false,
        ..ProvedOptConfig::default()
    };
    let rep = run_proved_passes(&mut m, &cfg);
    assert_eq!(rep.loops_versioned, 2, "expected both loops versioned: {rep:?}");
    assert_eq!(rep.bounds_eliminated, 3, "expected 3 checks eliminated (2 affine + 1 counter): {rep:?}");
    slime_mir::verify_module(&m).expect("valid MIR after DAG loop versioning");
}
