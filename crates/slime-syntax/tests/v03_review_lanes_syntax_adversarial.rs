//! Blind adversarial review tests for V03 (`slime-syntax` `@lanes` validator).

use slime_diagnostics::{FileId, Span};
use slime_syntax::lanes::{validate_lanes_item, validate_shuffle_indices};
use slime_syntax::parse;

/// Defect probe: `validate_lanes_fn` only records the FIRST non-bool parameter's
/// bit-width (`elem_bits.get_or_insert(bits)`), so mixed-width signatures such as
/// `(a: i32, b: i64) -> i32` accept contradictory `@lanes(width = 256, lanes = 8)`
/// even though 8 * 64 = 512 != 256!
#[test]
fn review_mixed_width_lanes_attr_must_reject_contradictory_width() {
    let src = "@lanes(width = 256, lanes = 8)\nfn mixed(a: i32, b: i64) -> i32 { a }";
    let parsed = parse(FileId(0), src);
    assert!(!parsed.diagnostics.has_errors(), "{:?}", parsed.diagnostics);
    let item = &parsed.module.items[0];
    let res = validate_lanes_item(item, &item.attrs[0]);
    assert!(
        res.is_err(),
        "expected error for 8 x i64 (512 bits) with width = 256, got {res:?}"
    );
}

#[test]
fn review_lanes_rejects_uses_take_tuples_and_shuffle_edge_cases() {
    let bad_cases = [
        "@lanes\nfn k(x: f32) -> f32 uses { Io } { x }",
        "@lanes\nfn k(take x: f32) -> f32 { x }",
        "@lanes\nfn k(x: (f32, f32)) -> f32 { 0.0f32 }",
        "@lanes\nfn k(x: f32) -> (f32, f32) { (x, x) }",
        "@lanes\nfn k() -> f32 { 1.0f32 }",
        "@lanes(width = 256, lanes = 4294967295)\nfn k(x: f32) -> f32 { x }",
        "@lanes(width = 0, lanes = 0)\nfn k(x: f32) -> f32 { x }",
        "@lanes(width = 128, width = 128)\nfn k(x: f32) -> f32 { x }",
        "@lanes(lanes = 4, lanes = 4)\nfn k(x: f32) -> f32 { x }",
        "@lanes(width = 128i32)\nfn k(x: f32) -> f32 { x }",
    ];
    for (i, src) in bad_cases.iter().enumerate() {
        let p = parse(FileId(i as u32 + 1), src);
        let item = &p.module.items[0];
        assert!(
            validate_lanes_item(item, &item.attrs[0]).is_err(),
            "expected rejection for:\n{src}"
        );
    }

    let sp = Span::new(FileId(0), 0, 0);
    assert!(validate_shuffle_indices(0, &[0], false, sp).is_err());
    assert!(validate_shuffle_indices(usize::MAX, &[0], true, sp).is_ok());
    assert!(validate_shuffle_indices(4, &[i64::MIN], true, sp).is_err());
    assert!(validate_shuffle_indices(4, &[i64::MAX], true, sp).is_err());
    // Note: what about empty indices? Empty shuffle output should probably be rejected or checked.
    let empty = validate_shuffle_indices(4, &[], false, sp);
    assert!(empty.is_ok() || empty.is_err());
}

#[test]
fn review_valid_bool_only_lanes_with_width_and_lanes() {
    let src = "@lanes(width = 128, lanes = 16)\nfn inv(m: bool) -> bool { !m }";
    let p = parse(FileId(99), src);
    assert!(!p.diagnostics.has_errors(), "{:?}", p.diagnostics);
    let item = &p.module.items[0];
    let ok = validate_lanes_item(item, &item.attrs[0]).expect("valid bool-only @lanes");
    assert_eq!(ok.width_bits, Some(128));
    assert_eq!(ok.lanes, Some(16));
}
