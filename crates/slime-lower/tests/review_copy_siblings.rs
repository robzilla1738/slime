//! Copy belongs to the bound parameter even with a second, unbounded sibling.
#[path = "support/t11_t12_parity.rs"]
pub mod support;

use slime_check::Edition;

#[test]
fn typed_copy_alongside_an_unbounded_parameter() {
    let source = r#"
fn spread<A: Copy, B>(take digit: A, take middle: B) -> (A, B, A) {
    let local: A = digit
    let next = local
    (next, middle, digit)
}
pub fn decode() -> i32 {
    let values = spread(1i32, 4i32)
    values.1 * 10i32 + values.0 + values.2
}
"#;
    support::run_4_backends_i32("review_copy_siblings", source, &[("decode", 42)], false);
}

#[test]
fn constraint_does_not_spill_to_a_sibling() {
    let source = r#"
fn duplicate<A: Copy, B>(take digit: A, take middle: B) -> (A, B, B) {
    let local: B = middle
    (digit, local, middle)
}
"#;
    let diagnostics = support::check_diags(source, Edition::V05, None, false);
    assert!(
        support::diag_codes(&diagnostics)
            .iter()
            .any(|code| code == "E0407"),
        "{diagnostics:?}"
    );
}
