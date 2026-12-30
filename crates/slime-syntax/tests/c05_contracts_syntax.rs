//! Proof-first tests for C05 `requires` / `ensures` / `invariant` / `decreases` contract syntax.

use slime_diagnostics::FileId;
use slime_syntax::parse;

#[test]
fn control_plain_functions_and_contextual_names_parse() {
    let src = r#"
fn requires(ensures: u64, invariant: u64) -> u64 {
    let decreases = ensures + invariant
    decreases
}

pub fn charge_units(qty: u32, price: u64, balance: u64) -> Option<u64> {
    let room = 18446744073709551615u64 - balance
    if price != 0u64 && qty.to_u64() > room / price { return None }
    Some(qty.to_u64() * price)
}
"#;
    let parsed = parse(FileId(0), src);
    assert!(
        !parsed.diagnostics.has_errors(),
        "control source should parse cleanly: {:?}",
        parsed.diagnostics
    );
    assert_eq!(parsed.module.items.len(), 2);
}

#[test]
fn parses_c05_requires_and_ensures_syntax() {
    let src = r#"
fn split_cents(total: u64, people: u64) -> Vec<u64>
    requires people > 0u64
    ensures |out| out.sum() == total
{
    let mut out: Vec<u64> = Vec.new()
    out
}
"#;
    let parsed = parse(FileId(0), src);
    assert!(
        !parsed.diagnostics.has_errors(),
        "C05 contract syntax should parse without errors: {:?}",
        parsed.diagnostics
    );
    assert_eq!(parsed.module.items.len(), 1);
}
