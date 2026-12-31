//! Verification tests proving B03 translation validation accepts sound V02
//! `bounds_hoist` (`check_masked`, `sum_step`) and `private_layout` passes
//! while rejecting broken layout permutations, exposed struct reordering, and
//! unsound assert hoisting.
#![allow(clippy::unwrap_used, missing_docs)]

use slime_mir::opt_verify::{verify_pass_equivalence, verify_private_layout_equivalence, EquivStatus, ProofMethod, VerifyConfig};
use slime_mir::opt::PassId;
use slime_mir::passes::proved_opt::{run_proved_passes_checked, ProvedOptConfig};
use slime_mir::{
    AggregateKind, BinOp, CastKind, ConstValue, FieldDef, Function, Module, Operand, Place,
    Projection, Rvalue, Span, Statement, StructDef, StructId, Terminator, TrapCode, Type,
};

fn sp() -> Span {
    Span::synthetic()
}

#[test]
fn b03_proves_check_masked_without_rollback() {
    let mut m = Module::new("v02_b03_check_masked");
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
            kind: CastKind::U32ToI32Wrap,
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
    let rep = run_proved_passes_checked(&mut m, &cfg, &VerifyConfig { fuzz_iterations: 128, ..VerifyConfig::default() });
    assert_eq!(rep.asserts_removed, 1, "check_masked must not roll back: {rep:?}");
    assert_eq!(rep.passes[0].proved_count, 1, "expected SMT proof: {rep:?}");
    assert_eq!(rep.passes[0].rejected_count, 0, "rep={rep:?}");
    assert!(!rep.passes[0].reverted, "rep={rep:?}");
    assert!(!m.functions[fid.index()].blocks[0]
        .stmts
        .iter()
        .any(|s| matches!(s, Statement::Assert { .. })));
}

#[test]
fn b03_validates_sum_step_without_trap_order_rollback_and_rejects_bad_hoist() {
    let mut m = Module::new("v02_b03_sum_step");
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

    f.block_mut(b_pre).push(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
    f.block_mut(b_pre).push(Statement::Assign { place: Place::local(acc), rvalue: Rvalue::Use(Operand::copy_local(acc_init)), span: sp() });
    f.block_mut(b_pre).set_term(Terminator::Goto(b_hdr));

    f.block_mut(b_hdr).push(Statement::Assert { cond: Operand::copy_local(flag), code: TrapCode::OutOfBounds, span: sp() });
    f.block_mut(b_hdr).push(Statement::Assign { place: Place::local(cond), rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::copy_local(n) }, span: sp() });
    f.block_mut(b_hdr).set_term(Terminator::Branch { cond: Operand::copy_local(cond), then_block: b_body, else_block: b_exit, span: sp() });

    f.block_mut(b_body).push(Statement::Assign { place: Place::local(i), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U64(1)) }, span: sp() });
    f.block_mut(b_body).push(Statement::Assign { place: Place::local(acc), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(acc), rhs: Operand::Const(ConstValue::U64(3)) }, span: sp() });
    f.block_mut(b_body).set_term(Terminator::Goto(b_hdr));
    f.block_mut(b_exit).set_term(Terminator::Return { value: Operand::copy_local(acc), span: sp() });
    let fid = m.add_function(f);

    let cfg = ProvedOptConfig {
        enable_inline: false,
        enable_bounds_hoist: true,
        enable_loop_versioning: true,
        enable_private_layout: false,
        ..ProvedOptConfig::default()
    };
    let mut m_checked = m.clone();
    let rep = run_proved_passes_checked(&mut m_checked, &cfg, &VerifyConfig { fuzz_iterations: 256, ..VerifyConfig::default() });
    assert!(!rep.passes[0].reverted, "sum_step must not roll back: {rep:?}");
    assert_eq!(rep.passes[0].rejected_count, 0, "sum_step had false mismatch: {rep:?}");
    assert!(rep.asserts_hoisted >= 1, "expected hoisted assert: {rep:?}");
    assert!(rep.bounds_eliminated >= 1, "expected induction check eliminated: {rep:?}");
    assert!(rep.loops_versioned >= 1, "expected loop versioned: {rep:?}");

    // Negative control: hoisting Assert past a Print in the header MUST be rejected by B03.
    let mut bad_before = m.clone();
    bad_before.functions[fid.index()].blocks[b_hdr.index()].stmts.insert(
        0,
        Statement::Print { format: slime_mir::PrintFormat::Empty, value: None, newline: true, span: sp() },
    );
    let mut bad_after = bad_before.clone();
    let moved = bad_after.functions[fid.index()].blocks[b_hdr.index()].stmts.remove(1);
    bad_after.functions[fid.index()].blocks[b_pre.index()].stmts.push(moved);
    let bad_vr = verify_pass_equivalence(&bad_before, &bad_after, PassId::BoundsElim, &VerifyConfig { fuzz_iterations: 128, ..VerifyConfig::default() });
    assert!(bad_vr.mismatch_count() > 0, "hoisting assert past Print must be rejected: {bad_vr:?}");
}

#[test]
fn b03_proves_private_layout_and_rejects_broken_or_exposed_permutations() {
    let mut m = Module::new("v02_b03_layout");
    let priv_id = m.add_struct(StructDef {
        id: StructId(0),
        name: "Priv".into(),
        fields: vec![
            FieldDef { name: "a".into(), ty: Type::Bool, span: sp(), default_value: None },
            FieldDef { name: "b".into(), ty: Type::I64, span: sp(), default_value: None },
            FieldDef { name: "c".into(), ty: Type::I32, span: sp(), default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span: sp(),
    });
    let mut f = Function::new("entry", Type::I64, sp());
    f.is_pub = true;
    let s = f.add_local("s", Type::Struct(priv_id), false, sp());
    let b = f.add_local("b", Type::I64, false, sp());
    let bb = f.add_block();
    f.entry_block = bb;
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(s),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Struct(priv_id),
            operands: vec![
                Operand::Const(ConstValue::Bool(true)),
                Operand::Const(ConstValue::I64(42)),
                Operand::Const(ConstValue::I32(7)),
            ],
        },
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(b),
        rvalue: Rvalue::Use(Operand::Copy(Place { local: s, projections: vec![Projection::Field(1)] })),
        span: sp(),
    });
    f.block_mut(bb).set_term(Terminator::Return { value: Operand::copy_local(b), span: sp() });
    let fid = m.add_function(f);

    let before = m.clone();
    let cfg = ProvedOptConfig {
        enable_inline: false,
        enable_bounds_hoist: false,
        enable_loop_versioning: false,
        enable_private_layout: true,
        ..ProvedOptConfig::default()
    };
    let rep = run_proved_passes_checked(&mut m, &cfg, &VerifyConfig::default());
    assert_eq!(rep.structs_reordered, 1, "rep={rep:?}");
    assert_eq!(rep.passes[0].proved_count, 1, "expected B03 structural proof: {rep:?}");
    assert_eq!(rep.passes[0].fallback_count, 0, "must no longer bypass B03: {rep:?}");
    assert_eq!(rep.passes[0].rejected_count, 0, "rep={rep:?}");
    assert!(matches!(
        rep.verify_reports[0].functions[0].status,
        EquivStatus::Proved { method: ProofMethod::StructuralIdentical, .. }
    ));

    // Negative control 1: mis-remapped Projection::Field in `after` MUST fail B03.
    let mut bad_proj = m.clone();
    if let Statement::Assign { rvalue: Rvalue::Use(Operand::Copy(p)), .. } =
        &mut bad_proj.functions[fid.index()].blocks[0].stmts[1]
    {
        p.projections = vec![Projection::Field(2)];
    }
    let vr_proj = verify_private_layout_equivalence(&before, &bad_proj, &VerifyConfig::default());
    assert!(vr_proj.mismatch_count() > 0, "broken field projection must fail B03: {vr_proj:?}");

    // Negative control 2: reordering an exposed struct (returned by pub fn) MUST fail B03.
    let mut exp_before = before.clone();
    exp_before.functions[fid.index()].ret_ty = Type::Struct(priv_id);
    let mut exp_after = m.clone();
    exp_after.functions[fid.index()].ret_ty = Type::Struct(priv_id);
    let vr_exp = verify_private_layout_equivalence(&exp_before, &exp_after, &VerifyConfig::default());
    assert!(vr_exp.mismatch_count() > 0, "exposed struct reorder must fail B03: {vr_exp:?}");
}
