//! Make sure a live shared view survives movement of its independent cursor.
#[path = "support/t11_t12_parity.rs"]
pub mod support;

#[test]
fn two_reads_with_shared_backing() {
    support::run_4_backends_i32(
        "view_cursor",
        include_str!("view_cursor.slime"),
        &[("check_reader", 0)],
        true,
    );
}
