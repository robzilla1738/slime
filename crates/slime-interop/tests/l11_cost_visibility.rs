//! Proof-first tests for L11: copying, aliasing, shared ownership, and ZST
//! layout cost visibility in `slime-interop::cost_report`.

use slime_interop::cost_report::{
    format_allocation_report_json, suggested_alternative_for, AllocationReport,
    COST_REPORT_SCHEMA_VERSION,
};

#[test]
fn control_allocation_report_json_has_schema_version() {
    let rep = AllocationReport {
        schema_version: COST_REPORT_SCHEMA_VERSION,
        source_file: "a.slime".into(),
        target_fn: Some("f".into()),
        allocation_free: true,
        chains: vec![],
    };
    let json = format_allocation_report_json(&rep);
    assert!(json.contains("\"schema_version\":1"));
}

#[test]
fn l11_table_insert_suggestion_matches_capacity_error_contract() {
    let hint = suggested_alternative_for("TableInsert");
    assert!(
        hint.contains("Result<Id<T>, CapacityError>"),
        "expected CapacityError contract in suggestion, got: {hint}"
    );
}
