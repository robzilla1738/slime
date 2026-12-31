//! Independent blind adversarial tests for D06 syntax and finite solver.

use slime_diagnostics::FileId;
use slime_syntax::ast::{ExprKind, ItemKind};
use slime_syntax::parse;
use slime_syntax::targets::{
    disjoint, first_counterexample, first_overlap, implies, is_satisfiable, parse_when_attr,
    TargetCond, MAX_SOLVER_FEATURES,
};

fn parse_attr_cond(src: &str) -> TargetCond {
    let parsed = parse(FileId(0), src);
    assert!(
        !parsed.diagnostics.has_errors(),
        "unexpected parse error for `{src}`: {:?}",
        parsed.diagnostics.as_slice()
    );
    let attr = &parsed.module.items[0].attrs[0];
    parse_when_attr(attr).expect("valid condition")
}

#[test]
fn contextual_when_call_in_if_match_and_while_headers() {
    let src = r#"
fn when(flag: bool) -> bool {
    flag
}

pub fn use_in_if(flag: bool) -> i32 {
    if when(flag) { 1 } else { 2 }
}

pub fn use_in_match(flag: bool) -> i32 {
    match when(flag) {
        true => 1,
        false => 2,
    }
}

pub fn use_in_while() -> i32 {
    while when(false) {
        break
    }
    0
}
"#;
    let parsed = parse(FileId(0), src);
    assert!(
        !parsed.diagnostics.has_errors(),
        "calls to user fn `when(...)` in control-flow headers must parse cleanly: {:?}",
        parsed.diagnostics.as_slice()
    );
    let ItemKind::Fn(f) = &parsed.module.items[1].kind else {
        panic!("expected use_in_if fn");
    };
    let tail = f
        .body
        .as_ref()
        .expect("body")
        .tail
        .as_ref()
        .expect("tail");
    let ExprKind::If { cond, .. } = &tail.kind else {
        panic!("expected if expression, got {:?}", tail.kind);
    };
    assert!(
        matches!(cond.kind, ExprKind::Call { .. }),
        "expected call to user `when(flag)`, got {:?}",
        cond.kind
    );
}

#[test]
fn feature_monotonicity_tracks_negation_polarity_through_combinators() {
    let double_neg = parse_attr_cond("@when(!(!feature(\"a\"))) fn f() {}");
    assert!(double_neg.is_feature_monotone());

    let neg_or = parse_attr_cond("@when(!(feature(\"a\") || target.os == \"linux\")) fn f() {}");
    assert!(!neg_or.is_feature_monotone());

    let neg_all = parse_attr_cond("@when(!all(feature(\"a\"), capability.simd)) fn f() {}");
    assert!(!neg_all.is_feature_monotone());
}

#[test]
fn solver_fails_closed_above_max_solver_features() {
    let count = MAX_SOLVER_FEATURES + 1;
    let mut cond = TargetCond::Bool(true);
    for i in 0..count {
        cond = TargetCond::conjoin(cond, TargetCond::Feature(format!("f{i}")));
    }
    let impossible = TargetCond::conjoin(cond.clone(), TargetCond::Feature("f0".to_owned()).negate());
    assert!(is_satisfiable(&impossible, &[]));
    assert!(!disjoint(&cond, &cond.clone().negate(), &[]));
    assert!(first_overlap(&cond, &cond.clone().negate(), &[]).is_some());
    assert!(!implies(&cond, &TargetCond::Feature("f0".to_owned()), &[]));
    assert!(first_counterexample(&cond, &TargetCond::Feature("f0".to_owned()), &[]).is_some());
}
