//! Reading borrowed vector elements through a tuple of arrays keeps the original owners live.
#[path = "support/t11_t12_parity.rs"]
pub mod support;

#[test]
fn nested_row_projection_preserves_owner_and_index() {
    support::run_4_backends_i32(
        "aggregate_rows_redwood",
        include_str!("review_projection_redwood.slime"),
        &[("aggregate_rows", 0)],
        false,
    );
}
