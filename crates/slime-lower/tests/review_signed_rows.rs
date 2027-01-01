//! Independent signed reductions and strided writes over interior windows.
#[path = "support/t11_t12_parity.rs"]
pub mod support;

#[test]
fn signed_windows() {
    support::run_4_backends_i32(
        "review_signed",
        include_str!("review_signed_rows.slime"),
        &[("signed_rows", 0)],
        true,
    );
}
