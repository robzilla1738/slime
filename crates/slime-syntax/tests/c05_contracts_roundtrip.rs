//! Round-trip formatting and negative diagnostic tests for C05 contract syntax.

use slime_diagnostics::FileId;
use slime_syntax::{format_source, parse, ContractKind};

#[test]
fn contract_clauses_round_trip_and_format_idempotently() {
    let src = r#"
fn split_cents(total: u64, people: u64) -> Vec<u64>
    requires people > 0u64
    ensures |out| out.sum() == total
{
    let mut out: Vec<u64> = Vec.new()
    out
}

fn sum_to(n: u64) -> u64
    requires n <= 1000u64
    invariant n <= 1000u64
    decreases n
    ensures |res| res >= 0u64
{
    n
}
"#;
    let p1 = parse(FileId(0), src);
    assert!(!p1.diagnostics.has_errors(), "{:?}", p1.diagnostics);
    let slime_syntax::ast::ItemKind::Fn(f0) = &p1.module.items[0].kind else {
        panic!("expected fn");
    };
    assert_eq!(f0.contracts.len(), 2);
    assert_eq!(f0.contracts[0].kind, ContractKind::Requires);
    assert!(f0.contracts[0].binder.is_none());
    assert_eq!(f0.contracts[1].kind, ContractKind::Ensures);
    assert_eq!(f0.contracts[1].binder.as_ref().map(|b| b.name.as_str()), Some("out"));

    let fmt1 = format_source(src).expect("format once");
    let fmt2 = format_source(&fmt1).expect("format twice");
    assert_eq!(fmt1, fmt2, "contract formatting must be idempotent");
}

#[test]
fn malformed_contract_clauses_emit_diagnostics_without_panicking() {
    let bad_cases = [
        "fn f(x: u64) -> u64 requires |x| x > 0u64 { x }",
        "fn f(x: u64) -> u64 ensures || x > 0u64 { x }",
        "fn f(x: u64) -> u64 ensures |a, b| a == b { x }",
        "fn f(x: u64) -> u64 requires { x }",
        "fn f(x: u64) -> u64 ensures |out| { x }",
        "fn f(x: u64) -> u64 invariant |x| x > 0u64 { x }",
    ];
    for bad in bad_cases {
        let p = parse(FileId(0), bad);
        assert!(
            p.diagnostics.has_errors(),
            "expected parse error for:\n{bad}"
        );
    }
}

#[test]
fn contextual_contract_keywords_work_as_first_expr_token() {
    let src = r#"
fn requires(ensures: i32, invariant: i32) -> i32
    requires ensures >= 0
    requires invariant >= 0
    ensures |out| out >= 0
{
    ensures + invariant
}
"#;
    let p = parse(FileId(0), src);
    assert!(
        !p.diagnostics.has_errors(),
        "contextual contract keyword as expr failed: {:?}",
        p.diagnostics
    );
    let slime_syntax::ast::ItemKind::Fn(f) = &p.module.items[0].kind else {
        panic!("expected fn");
    };
    assert_eq!(f.contracts.len(), 3);
}
