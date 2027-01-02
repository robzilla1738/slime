//! Parameter projections and prior owners saved in another view.
#[path = "support/t11_t12_parity.rs"]
pub mod support;

use slime_check::Edition;

const FORMAT: &str = "view struct Caption { text: str, bytes: [u8], offset: usize }";

#[test]
fn two_live_fields_and_one_free_field() {
    let src = format!(
        "{FORMAT}\n{}",
        r#"
fn advance(mut c: Caption) -> i32 {
    let label = c.text
    let image = c.bytes
    c.offset += 1usize
    label.len().to_i32() + image[c.offset].to_i32()
}
pub fn score() -> i32 {
    let data = [7u8,13u8,33u8]
    let mut input = Caption { text: "plane", bytes: data.as_slice(), offset: 0usize }
    advance(mut input)
}
"#
    );
    support::run_4_backends_i32("field_borrow", &src, &[("score", 18)], false);
}

#[test]
fn saved_view_still_prevents_owner_mutation() {
    let src = format!(
        "{FORMAT}\n{}",
        r#"
pub fn bad(mut original: String, alternate: String) -> bool {
    let data = [2u8,3u8]
    let mut c = Caption { text: original.as_str(), bytes: data.as_slice(), offset: 0usize }
    let saved = Caption { text: c.text, bytes: c.bytes, offset: 1usize }
    c.text = alternate.as_str()
    original.clear()
    saved.text == "value"
}
"#
    );
    let errors = support::check_diags(&src, Edition::V05, None, false);
    assert!(support::diag_codes(&errors).iter().any(|c| c == "E0404"), "{errors:?}");
}
