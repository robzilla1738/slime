//! L11 cost visibility tests: copying, aliasing, shared ownership, and ZST
//! layout reporting in `slime-interop::cost_report`.

use slime_interop::{
    build_struct_layout_report, format_allocation_report_human, format_allocation_report_json,
    format_type_layout_human, format_type_layout_json, suggested_alternative_for, AbiStruct,
    AllocationReport, ExportModule, InspectTarget, OwnershipCostEntry, OwnershipCostKind,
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
        ownership_costs: vec![],
    };
    let json = format_allocation_report_json(&rep);
    assert!(json.contains("\"schema_version\":1"));
    assert!(json.contains("\"ownership_costs\":[]"));
}

#[test]
fn l11_table_insert_suggestion_matches_capacity_error_contract() {
    let hint = suggested_alternative_for("TableInsert");
    assert!(
        hint.contains("Result<Id<T>, CapacityError>"),
        "expected CapacityError contract in suggestion, got: {hint}"
    );
}

#[test]
fn l11_empty_struct_layout_marks_zst() {
    let mut m = ExportModule::new("zst");
    let sid = m.add_struct(AbiStruct {
        name: "Unit".into(),
        fields: vec![],
        doc: None,
    });
    let rep = build_struct_layout_report(
        &m,
        sid,
        InspectTarget::Native,
        "zst",
        "zst.slime",
        (0, 10),
        None,
    )
    .expect("layout");
    assert_eq!(rep.cpu_size_bytes, 0);
    assert!(rep.is_zst, "zero-byte struct must report is_zst=true");
    assert!(format_type_layout_json(&rep).contains("\"is_zst\":true"));
    assert!(format_type_layout_human(&rep).contains("Zero-sized layout (ZST)"));
}

#[test]
fn l11_allocation_report_surfaces_copy_alias_and_shared_costs() {
    let rep = AllocationReport {
        schema_version: COST_REPORT_SCHEMA_VERSION,
        source_file: "costs.slime".into(),
        target_fn: Some("step".into()),
        allocation_free: true,
        chains: vec![],
        ownership_costs: vec![
            OwnershipCostEntry {
                func_name: "step".into(),
                kind: OwnershipCostKind::LargeCopy,
                op: "LargeValueCopy".into(),
                estimated_bytes: Some(128),
                allocates: false,
                atomic: false,
                note: "Copies >64 bytes by value.".into(),
                file: "costs.slime".into(),
                line: 4,
                col: 5,
                span: (40, 60),
            },
            OwnershipCostEntry {
                func_name: "step".into(),
                kind: OwnershipCostKind::RuntimeAliasCheck,
                op: "TablePairMut".into(),
                estimated_bytes: Some(0),
                allocates: false,
                atomic: false,
                note: "Runtime exclusivity check verifying a != b.".into(),
                file: "costs.slime".into(),
                line: 5,
                col: 5,
                span: (61, 80),
            },
            OwnershipCostEntry {
                func_name: "step".into(),
                kind: OwnershipCostKind::SharedAtomic,
                op: "SharedClone".into(),
                estimated_bytes: Some(0),
                allocates: false,
                atomic: true,
                note: "Atomic fetch_add refcount increment.".into(),
                file: "costs.slime".into(),
                line: 6,
                col: 5,
                span: (81, 100),
            },
        ],
    };
    let human = format_allocation_report_human(&rep);
    assert!(human.contains("[large_copy] step::LargeValueCopy (128 B"));
    assert!(human.contains("[runtime_alias_check] step::TablePairMut"));
    assert!(human.contains("[shared_atomic] step::SharedClone (0 B, alloc=false, atomic=true)"));
    let json = format_allocation_report_json(&rep);
    assert!(json.contains("\"kind\":\"large_copy\""));
    assert!(json.contains("\"kind\":\"runtime_alias_check\""));
    assert!(json.contains("\"kind\":\"shared_atomic\""));
    assert!(json.contains("\"atomic\":true"));
}
