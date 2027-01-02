//! Independent adversarial tests for `helium-m02-c05` (`b0d1d8c9`):
//! tuple `FieldSet`, `old()` `FieldSet` guard/scope hygiene, and hoisted `While` conditions.

use slime_verify::{
    eval::render_slime_test,
    ir::{VBinOp, VExpr, VExprKind, VStmt},
    lower_source, FailureKind, PointerBits, Ty, Value,
};

fn u64_val(n: u64) -> Value {
    Value::int(false, 64, i128::from(n), false).expect("u64")
}

fn u64_lit(n: u64) -> VExpr {
    VExpr::new(VExprKind::Lit(u64_val(n)), Ty::uint(64))
}

#[test]
fn tuple_fieldset_and_hoisted_while_cond_with_mutation_and_continue() {
    let src = "\
fn bad_t3(t: (u64, u64, u64)) -> u64
    ensures |out| out == t.0
{
    0u64
}
";
    let mut prog = lower_source(src, "bad_t3", PointerBits::W64, None).expect("lowers");
    let t3 = Ty::Tuple(vec![Ty::uint(64), Ty::uint(64), Ty::uint(64)]);
    let t_var = VExpr::new(VExprKind::Var("t".to_owned()), t3.clone());
    let i_var = VExpr::new(VExprKind::Var("i".to_owned()), Ty::uint(64));
    let out_var = VExpr::new(VExprKind::Var("out".to_owned()), Ty::uint(64));

    // Nested tuple FieldSet inside a While condition + continue in loop body.
    let updated_mid = VExpr::new(
        VExprKind::FieldSet {
            base: Box::new(t_var),
            name: "1".to_owned(),
            value: Box::new(u64_lit(9)),
        },
        t3.clone(),
    );
    let updated_tail = VExpr::new(
        VExprKind::FieldSet {
            base: Box::new(updated_mid),
            name: "2".to_owned(),
            value: Box::new(i_var.clone()),
        },
        t3,
    );
    let while_cond = VExpr::new(
        VExprKind::Binary {
            op: VBinOp::Lt,
            lhs: Box::new(VExpr::new(
                VExprKind::Field {
                    base: Box::new(updated_tail),
                    name: "2".to_owned(),
                },
                Ty::uint(64),
            )),
            rhs: Box::new(u64_lit(3)),
        },
        Ty::Bool,
    );
    let blk = VExpr::new(
        VExprKind::Block {
            stmts: vec![
                VStmt::Let {
                    name: "i".to_owned(),
                    ty: Ty::uint(64),
                    init: u64_lit(0),
                },
                VStmt::While {
                    cond: while_cond,
                    body: vec![
                        VStmt::Assign {
                            target: slime_verify::ir::AssignTarget::Var("i".to_owned()),
                            value: VExpr::new(
                                VExprKind::Binary {
                                    op: VBinOp::Add,
                                    lhs: Box::new(i_var.clone()),
                                    rhs: Box::new(u64_lit(1)),
                                },
                                Ty::uint(64),
                            ),
                        },
                        VStmt::If {
                            cond: VExpr::new(
                                VExprKind::Binary {
                                    op: VBinOp::Eq,
                                    lhs: Box::new(i_var.clone()),
                                    rhs: Box::new(u64_lit(2)),
                                },
                                Ty::Bool,
                            ),
                            then_body: vec![VStmt::Continue],
                            else_body: vec![],
                        },
                    ],
                    invariants: vec![],
                    decreases: None,
                },
            ],
            tail: Some(Box::new(VExpr::new(
                VExprKind::Binary {
                    op: VBinOp::Eq,
                    lhs: Box::new(out_var),
                    rhs: Box::new(i_var),
                },
                Ty::Bool,
            ))),
        },
        Ty::Bool,
    );
    prog.target.contract.ensures = vec![blk];
    prog.target.contract.ensures_binders = vec!["out".to_owned()];
    let witness = [(
        "t".to_owned(),
        Value::Tuple(vec![u64_val(1), u64_val(2), u64_val(3)]),
    )];
    let rendered = render_slime_test(
        &prog,
        &witness,
        FailureKind::PostconditionViolated,
        "mismatch",
        PointerBits::W64,
    );
    assert!(!rendered.contains("cannot be rendered"), "{rendered}");
    assert!(rendered.contains("while true {"), "{rendered}");
    assert!(rendered.contains("if !("), "{rendered}");
    assert!(rendered.contains("break"), "{rendered}");
    assert!(rendered.contains(".0"), "{rendered}");
    assert!(rendered.contains(".2"), "{rendered}");

    // Out-of-range tuple index and numeric field on non-tuple must still return unrenderable.
    let bad_idx = VExpr::new(
        VExprKind::FieldSet {
            base: Box::new(VExpr::new(
                VExprKind::Var("t".to_owned()),
                Ty::Tuple(vec![Ty::uint(64), Ty::uint(64)]),
            )),
            name: "2".to_owned(),
            value: Box::new(u64_lit(1)),
        },
        Ty::Tuple(vec![Ty::uint(64), Ty::uint(64)]),
    );
    prog.target.contract.ensures = vec![VExpr::new(
        VExprKind::Binary {
            op: VBinOp::Eq,
            lhs: Box::new(VExpr::new(
                VExprKind::Field {
                    base: Box::new(bad_idx),
                    name: "0".to_owned(),
                },
                Ty::uint(64),
            )),
            rhs: Box::new(u64_lit(0)),
        },
        Ty::Bool,
    )];
    let bad_rendered = render_slime_test(
        &prog,
        &witness,
        FailureKind::PostconditionViolated,
        "mismatch",
        PointerBits::W64,
    );
    assert!(bad_rendered.contains("cannot be rendered"), "{bad_rendered}");
}

#[test]
fn old_fieldset_inside_short_circuit_guard_must_not_bypass_guard() {
    let src = "\
fn guarded_old(t: (u64, u64), d: u64) -> bool
    ensures |out| out == true
{
    false
}
";
    let mut prog = lower_source(src, "guarded_old", PointerBits::W64, None).expect("lowers");
    let t2 = Ty::Tuple(vec![Ty::uint(64), Ty::uint(64)]);
    let div_expr = VExpr::new(
        VExprKind::Binary {
            op: VBinOp::Div,
            lhs: Box::new(u64_lit(10)),
            rhs: Box::new(VExpr::new(VExprKind::Var("d".to_owned()), Ty::uint(64))),
        },
        Ty::uint(64),
    );
    let fs = VExpr::new(
        VExprKind::FieldSet {
            base: Box::new(VExpr::new(VExprKind::Var("t".to_owned()), t2.clone())),
            name: "0".to_owned(),
            value: Box::new(div_expr),
        },
        t2,
    );
    let rhs = VExpr::new(
        VExprKind::Binary {
            op: VBinOp::Eq,
            lhs: Box::new(VExpr::new(
                VExprKind::Field {
                    base: Box::new(fs),
                    name: "0".to_owned(),
                },
                Ty::uint(64),
            )),
            rhs: Box::new(u64_lit(2)),
        },
        Ty::Bool,
    );
    let guarded = VExpr::new(
        VExprKind::Binary {
            op: VBinOp::And,
            lhs: Box::new(VExpr::new(
                VExprKind::Binary {
                    op: VBinOp::Ne,
                    lhs: Box::new(VExpr::new(VExprKind::Var("d".to_owned()), Ty::uint(64))),
                    rhs: Box::new(u64_lit(0)),
                },
                Ty::Bool,
            )),
            rhs: Box::new(rhs),
        },
        Ty::Bool,
    );
    prog.target.contract.ensures = vec![VExpr::new(
        VExprKind::Binary {
            op: VBinOp::Eq,
            lhs: Box::new(VExpr::new(VExprKind::Var("out".to_owned()), Ty::Bool)),
            rhs: Box::new(VExpr::new(VExprKind::Old(Box::new(guarded)), Ty::Bool)),
        },
        Ty::Bool,
    )];
    prog.target.contract.ensures_binders = vec!["out".to_owned()];
    let witness = [
        ("t".to_owned(), Value::Tuple(vec![u64_val(1), u64_val(2)])),
        ("d".to_owned(), u64_val(0)),
    ];
    let rendered = render_slime_test(
        &prog,
        &witness,
        FailureKind::PostconditionViolated,
        "mismatch",
        PointerBits::W64,
    );
    assert!(!rendered.contains("cannot be rendered"), "{rendered}");
    let div_pos = rendered.find("10u64").expect("division literal present");
    let guard_pos = rendered
        .find("if (")
        .unwrap_or_else(|| panic!("expected `if (` guarding `10u64 / d`:\n{rendered}"));
    assert!(
        div_pos > guard_pos,
        "FieldSet inside old(d != 0 && ...) bypassed short-circuit guard (10u64 at {div_pos}, `if (` at {guard_pos}):\n{rendered}"
    );
}

#[test]
fn old_fieldset_inside_block_must_not_leak_block_local_into_pre_stmts() {
    let src = "\
struct Boxed { x: u64 }
fn old_block_fs(b: Boxed) -> bool
    ensures |out| out == true
{
    false
}
";
    let mut prog = lower_source(src, "old_block_fs", PointerBits::W64, None).expect("lowers");
    let b_ty = Ty::Struct("Boxed".to_owned());
    let fs = VExpr::new(
        VExprKind::FieldSet {
            base: Box::new(VExpr::new(VExprKind::Var("b".to_owned()), b_ty.clone())),
            name: "x".to_owned(),
            value: Box::new(VExpr::new(VExprKind::Var("k".to_owned()), Ty::uint(64))),
        },
        b_ty,
    );
    let blk = VExpr::new(
        VExprKind::Block {
            stmts: vec![VStmt::Let {
                name: "k".to_owned(),
                ty: Ty::uint(64),
                init: u64_lit(7),
            }],
            tail: Some(Box::new(VExpr::new(
                VExprKind::Binary {
                    op: VBinOp::Eq,
                    lhs: Box::new(VExpr::new(
                        VExprKind::Field {
                            base: Box::new(fs),
                            name: "x".to_owned(),
                        },
                        Ty::uint(64),
                    )),
                    rhs: Box::new(u64_lit(7)),
                },
                Ty::Bool,
            ))),
        },
        Ty::Bool,
    );
    prog.target.contract.ensures = vec![VExpr::new(
        VExprKind::Binary {
            op: VBinOp::Eq,
            lhs: Box::new(VExpr::new(VExprKind::Var("out".to_owned()), Ty::Bool)),
            rhs: Box::new(VExpr::new(VExprKind::Old(Box::new(blk)), Ty::Bool)),
        },
        Ty::Bool,
    )];
    prog.target.contract.ensures_binders = vec!["out".to_owned()];
    let witness = [(
        "b".to_owned(),
        Value::Struct {
            name: "Boxed".to_owned(),
            fields: vec![("x".to_owned(), u64_val(1))],
        },
    )];
    let rendered = render_slime_test(
        &prog,
        &witness,
        FailureKind::PostconditionViolated,
        "mismatch",
        PointerBits::W64,
    );
    assert!(!rendered.contains("cannot be rendered"), "{rendered}");
    let def_pos = rendered
        .find("let mut k = 7u64")
        .unwrap_or_else(|| panic!("expected block-local `k` binding:\n{rendered}"));
    let use_pos = rendered
        .find(".x = k")
        .unwrap_or_else(|| panic!("expected `.x = k` assignment:\n{rendered}"));
    assert!(
        use_pos > def_pos,
        "FieldSet inside old({{ let k = 7u64; b.x = k }}) leaked out before `k` was declared (use at {use_pos}, def at {def_pos}):\n{rendered}"
    );
}
