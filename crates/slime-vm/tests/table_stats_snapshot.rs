//! Growth is observable after resuming a world. Legacy tag 17 has no history.
use slime_mir::{TableMetric, Type};
use slime_vm::{restore_world, snapshot_world, TableInstance, Value};

#[test]
fn growth_survives_world_resume_and_continues() {
    let mut t = TableInstance::new(2, None, vec![("value".into(), Type::I32)], 0);
    t.reserve(8).expect("first allocation");
    t.reserve(12).expect("second growth");
    let snapshot = snapshot_world(&Value::Table(t)).expect("serialize");
    let Value::Table(mut resumed) = restore_world(&snapshot).expect("restore") else {
        panic!("table lost its type");
    };
    assert_eq!(resumed.metric(TableMetric::Growth), 2);
    resumed.reserve(16).expect("growth after restore");
    assert_eq!(resumed.metric(TableMetric::Growth), 3);
    assert_eq!(resumed.metric(TableMetric::Retired), 0);
}

#[test]
fn initial_table_retains_legacy_wire_format() {
    let t = TableInstance::new(2, None, vec![("value".into(), Type::I32)], 4);
    let snapshot = snapshot_world(&Value::Table(t)).expect("serialize");
    assert_eq!(snapshot.bytes[8], 17);
    let Value::Table(mut resumed) = restore_world(&snapshot).expect("restore") else {
        panic!("expected table");
    };
    assert_eq!(resumed.metric(TableMetric::Growth), 0);
    resumed.reserve(5).expect("growth after restore");
    assert_eq!(resumed.metric(TableMetric::Growth), 1);
}
