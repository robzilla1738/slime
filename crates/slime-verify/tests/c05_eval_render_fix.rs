//! Regressions for C05 postcondition counterexample rendering without `assert(false)` fallback.

use slime_verify::{
    eval::render_slime_test,
    ir::{VExpr, VExprKind, VStmt},
    lower_source, verify_function_source, FailureKind, LadderConfig, PointerBits, Ty, Value,
    Verdict,
};

#[test]
fn old_slice_inside_forall_snapshots_value_and_keeps_loop_local() {
    let clause = "forall(i, 0usize, s.len(), s[i] == old(s)[i])";
    let src = format!(
        "fn bump(mut s: [u64]) requires s.len() >= 1usize && s[0usize] < 10u64 ensures {clause} {{ s[0usize] = s[0usize] + 1u64 }}"
    );
    let rep = verify_function_source(&src, "bump", None, None, &LadderConfig::default())
        .expect("lowers");
    let Verdict::Counterexample {
        kind,
        replay_confirmed,
        emitted_test,
        ..
    } = rep.verdict
    else {
        panic!("{clause}: expected Counterexample, got {:?}", rep.verdict);
    };
    assert_eq!(kind, FailureKind::PostconditionViolated, "{clause}");
    assert!(replay_confirmed, "{clause}");
    assert!(!emitted_test.contains("assert(false"), "{clause}:\n{emitted_test}");
    assert!(!emitted_test.contains("assert false"), "{clause}:\n{emitted_test}");
    assert!(emitted_test.contains("let __old_1 = ["), "{clause}:\n{emitted_test}");
    assert!(emitted_test.contains("(__old_1)[i]"), "{clause}:\n{emitted_test}");
    assert!(emitted_test.contains("for i in "), "{clause}:\n{emitted_test}");
}

#[test]
fn helper_call_and_block_expr_in_ensures_render_runnable_assertions() {
    let src = "\
fn double(x: u64) -> u64 { x * 2u64 }
fn bad_double(x: u64) -> u64
    requires x < 100u64
    ensures |out| out == double(x) && out == { let y = x; y + x }
{
    x
}
";
    let rep = verify_function_source(src, "bad_double", None, None, &LadderConfig::default())
        .expect("lowers");
    let Verdict::Counterexample {
        kind,
        replay_confirmed,
        emitted_test,
        ..
    } = rep.verdict
    else {
        panic!("expected Counterexample, got {:?}", rep.verdict);
    };
    assert_eq!(kind, FailureKind::PostconditionViolated);
    assert!(replay_confirmed);
    assert!(!emitted_test.contains("assert(false"), "{emitted_test}");
    assert!(emitted_test.contains("double(arg_x)"), "{emitted_test}");
    assert!(emitted_test.contains("let __blk_"), "{emitted_test}");
}

#[test]
fn fieldset_indexset_and_vecpush_render_without_fallback() {
    let src = "\
struct Pair { a: u64, b: u64 }
fn bad_pair(p: Pair, xs: [u64]) -> u64
    requires xs.len() >= 1usize
    ensures |out| out == p.a
{
    0u64
}
";
    let mut prog = lower_source(src, "bad_pair", PointerBits::W64, None).expect("lowers");
    let p_var = VExpr::new(VExprKind::Var("p".to_owned()), Ty::Struct("Pair".to_owned()));
    let xs_var = VExpr::new(
        VExprKind::Var("xs".to_owned()),
        Ty::Slice(Box::new(Ty::uint(64))),
    );
    let zero_idx = VExpr::new(
        VExprKind::Lit(Value::int(false, 64, 0, true).expect("v")),
        Ty::uint(64),
    );
    let one_u64 = VExpr::new(
        VExprKind::Lit(Value::int(false, 64, 1, false).expect("v")),
        Ty::uint(64),
    );
    let out_var = VExpr::new(VExprKind::Var("out".to_owned()), Ty::uint(64));

    let fs = VExpr::new(
        VExprKind::FieldSet {
            base: Box::new(p_var),
            name: "a".to_owned(),
            value: Box::new(one_u64.clone()),
        },
        Ty::Struct("Pair".to_owned()),
    );
    let is = VExpr::new(
        VExprKind::IndexSet {
            base: Box::new(xs_var.clone()),
            index: Box::new(zero_idx.clone()),
            value: Box::new(one_u64.clone()),
        },
        Ty::Slice(Box::new(Ty::uint(64))),
    );
    let vp = VExpr::new(
        VExprKind::VecPush {
            base: Box::new(xs_var),
            value: Box::new(one_u64),
        },
        Ty::Slice(Box::new(Ty::uint(64))),
    );
    prog.target.contract.ensures = vec![
        VExpr::new(
            VExprKind::Binary {
                op: slime_verify::ir::VBinOp::Eq,
                lhs: Box::new(out_var.clone()),
                rhs: Box::new(VExpr::new(
                    VExprKind::Field {
                        base: Box::new(fs),
                        name: "a".to_owned(),
                    },
                    Ty::uint(64),
                )),
            },
            Ty::Bool,
        ),
        VExpr::new(
            VExprKind::Binary {
                op: slime_verify::ir::VBinOp::Eq,
                lhs: Box::new(out_var.clone()),
                rhs: Box::new(VExpr::new(
                    VExprKind::Index {
                        base: Box::new(is),
                        index: Box::new(zero_idx),
                    },
                    Ty::uint(64),
                )),
            },
            Ty::Bool,
        ),
        VExpr::new(
            VExprKind::Binary {
                op: slime_verify::ir::VBinOp::Eq,
                lhs: Box::new(out_var),
                rhs: Box::new(VExpr::new(VExprKind::Len(Box::new(vp)), Ty::uint(64))),
            },
            Ty::Bool,
        ),
    ];
    prog.target.contract.ensures_binders = vec!["out".to_owned(); 3];
    let witness = [
        (
            "p".to_owned(),
            Value::Struct {
                name: "Pair".to_owned(),
                fields: vec![
                    ("a".to_owned(), Value::int(false, 64, 0, false).expect("v")),
                    ("b".to_owned(), Value::int(false, 64, 0, false).expect("v")),
                ],
            },
        ),
        (
            "xs".to_owned(),
            Value::Slice(vec![Value::int(false, 64, 0, false).expect("v")]),
        ),
    ];
    let emitted = render_slime_test(
        &prog,
        &witness,
        FailureKind::PostconditionViolated,
        "mismatch",
        PointerBits::W64,
    );
    assert!(!emitted.contains("assert(false"), "{emitted}");
    assert!(emitted.contains("let mut __fs_"), "{emitted}");
    assert!(emitted.contains("let mut __is_"), "{emitted}");
    assert!(emitted.contains("let mut __vp_"), "{emitted}");

    // Also prove an unrenderable tuple FieldSet emits honest comments only (no fake assert(false)).
    let unrenderable = VExpr::new(
        VExprKind::Block {
            stmts: vec![VStmt::Return(None)],
            tail: None,
        },
        Ty::Bool,
    );
    prog.target.contract.ensures = vec![unrenderable];
    prog.target.contract.ensures_binders = vec!["out".to_owned()];
    let fallback = render_slime_test(
        &prog,
        &witness,
        FailureKind::PostconditionViolated,
        "mismatch",
        PointerBits::W64,
    );
    assert!(!fallback.contains("assert(false"), "{fallback}");
    assert!(!fallback.contains("test \""), "{fallback}");
    assert!(fallback.contains("cannot be rendered"), "{fallback}");
}

#[test]
fn tuple_fieldset_and_hoisted_while_cond_render_runnable_assertions() {
    let src = "\
fn bad_tuple(t: (u64, u64)) -> u64
    ensures |out| out == t.0
{
    0u64
}
";
    let mut prog = lower_source(src, "bad_tuple", PointerBits::W64, None).expect("lowers");
    let t_ty = Ty::Tuple(vec![Ty::uint(64), Ty::uint(64)]);
    let t_var = VExpr::new(VExprKind::Var("t".to_owned()), t_ty.clone());
    let nine = VExpr::new(
        VExprKind::Lit(Value::int(false, 64, 9, false).expect("v")),
        Ty::uint(64),
    );
    let out_var = VExpr::new(VExprKind::Var("out".to_owned()), Ty::uint(64));
    let tup_set = VExpr::new(
        VExprKind::FieldSet {
            base: Box::new(t_var),
            name: "0".to_owned(),
            value: Box::new(nine),
        },
        t_ty,
    );
    let blk = VExpr::new(
        VExprKind::Block {
            stmts: vec![VStmt::While {
                cond: VExpr::new(
                    VExprKind::Binary {
                        op: slime_verify::ir::VBinOp::Lt,
                        lhs: Box::new(VExpr::new(
                            VExprKind::Len(Box::new(VExpr::new(
                                VExprKind::VecPush {
                                    base: Box::new(VExpr::new(VExprKind::VecNew, Ty::Slice(Box::new(Ty::uint(64))))),
                                    value: Box::new(VExpr::new(
                                        VExprKind::Lit(Value::int(false, 64, 1, false).expect("v")),
                                        Ty::uint(64),
                                    )),
                                },
                                Ty::Slice(Box::new(Ty::uint(64))),
                            ))),
                            Ty::uint(64),
                        )),
                        rhs: Box::new(VExpr::new(
                            VExprKind::Lit(Value::int(false, 64, 0, false).expect("v")),
                            Ty::uint(64),
                        )),
                    },
                    Ty::Bool,
                ),
                body: vec![],
                invariants: vec![],
                decreases: None,
            }],
            tail: Some(Box::new(VExpr::new(
                VExprKind::Binary {
                    op: slime_verify::ir::VBinOp::Eq,
                    lhs: Box::new(out_var),
                    rhs: Box::new(VExpr::new(
                        VExprKind::Field {
                            base: Box::new(tup_set),
                            name: "0".to_owned(),
                        },
                        Ty::uint(64),
                    )),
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
        Value::Tuple(vec![
            Value::int(false, 64, 0, false).expect("v"),
            Value::int(false, 64, 5, false).expect("v"),
        ]),
    )];
    let emitted = render_slime_test(
        &prog,
        &witness,
        FailureKind::PostconditionViolated,
        "mismatch",
        PointerBits::W64,
    );
    assert!(!emitted.contains("cannot be rendered"), "{emitted}");
    assert!(emitted.contains("while true"), "{emitted}");
    assert!(emitted.contains(".1"), "{emitted}");
    assert!(emitted.contains("assert "), "{emitted}");
}
