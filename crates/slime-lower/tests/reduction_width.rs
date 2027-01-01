//! Narrow integer sums need source-width wrapping after tree merges.
#[path = "support/t11_t12_parity.rs"]
pub mod support;

#[test]
fn wide_control() {
    support::run_4_backends_i32(
        "parallel_control",
        "pub fn wide() -> i32 { par for x in [127i32,2i32] { x } }",
        &[("wide", 129)],
        true,
    );
}

#[test]
fn narrow_range_and_sequence() {
    support::run_4_backends_i32(
        "parallel_width",
        r#"
pub fn signed_byte() -> i32 {
    let sum = par for x in [127i8,2i8] { x }
    sum.to_i32()
}
pub fn unsigned_byte() -> i32 {
    let sum = par for i in 0usize..513usize { 255u8 }
    sum.to_i32()
}
pub fn signed_word() -> i32 {
    let sum = par for i in 0usize..=1usize { -32767i16 }
    sum.to_i32()
}
pub fn unsigned_word() -> i32 {
    let data = [65535u16, 25u16]
    let sum = par for v in data.as_slice() { v }
    sum.to_i32()
}"#,
        &[
            ("signed_byte", -127),
            ("unsigned_byte", 255),
            ("signed_word", 2),
            ("unsigned_word", 24),
        ],
        true,
    );
}
