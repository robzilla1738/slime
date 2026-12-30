//! Proof-first tests for L11: fallible growth, overflow checking, atomic
//! staging, and zero-sized element handling in `slime-vm`.

use slime_mir::{StructId, TrapCode, Type};
use slime_vm::{ColumnsInstance, TableInstance, Value};

#[test]
fn control_columns_reserve_rejects_u32_overflow() {
    let mut cols = ColumnsInstance::new(None, vec![("x".into(), Type::I32)], 0);
    cols.push(Value::I32(7)).expect("push");
    let err = cols.reserve(u32::MAX).expect_err("must reject overflow");
    assert_eq!(err, TrapCode::IntegerOverflow);
    assert_eq!(cols.len(), 1);
    assert_eq!(cols.get_at(0).expect("get"), Value::I32(7));
}

#[test]
fn l11_table_reserve_does_not_silently_saturate_on_u32_overflow() {
    let mut tbl = TableInstance::new(1, None, vec![("x".into(), Type::I32)], 0);
    tbl.insert(Value::I32(9)).expect("insert");
    let old_cap = tbl.capacity;
    let err = tbl
        .reserve(u32::MAX)
        .expect_err("Table::reserve must reject u32 overflow");
    assert_eq!(err, TrapCode::IntegerOverflow);
    assert_eq!(tbl.capacity, old_cap);
    assert_eq!(tbl.len(), 1);
    assert_eq!(tbl.try_reserve(u32::MAX), Err(TrapCode::IntegerOverflow));
    assert_eq!(tbl.capacity, old_cap);
}

#[test]
fn l11_table_insert_does_not_mutate_capacity_when_row_shape_is_invalid() {
    let mut tbl = TableInstance::new(
        1,
        Some(StructId(0)),
        vec![("a".into(), Type::I32), ("b".into(), Type::I32)],
        0,
    );
    assert_eq!(tbl.capacity, 0);
    let err = tbl.insert(Value::I32(42)).expect_err("bad row shape must fail");
    assert_eq!(err, TrapCode::Panic);
    assert_eq!(tbl.capacity, 0, "capacity must remain unchanged on failed insert");
    assert_eq!(tbl.alloc_events, 0, "alloc_events must remain unchanged on failed insert");
    assert_eq!(tbl.len(), 0);
}

#[test]
fn l11_zst_columns_push_does_not_report_heap_allocation() {
    let mut cols = ColumnsInstance::new(None, vec![("u".into(), Type::Unit)], 0);
    let did_alloc = cols.push(Value::Unit).expect("push unit");
    assert!(!did_alloc, "ZST columns must not report heap allocation");
    assert_eq!(cols.len(), 1);
    assert_eq!(cols.get_at(0).expect("get"), Value::Unit);
}
