//! Independent blind adversarial tests for L11 VM fallible growth and ZST layouts.
use slime_mir::{TrapCode, Type};
use slime_vm::value::{ColumnData, ColumnsInstance, TableInstance, Value};

#[test]
fn columns_try_reserve_matches_llvm_near_u32_max() {
    let mut cols = ColumnsInstance::new(None, vec![("x".into(), Type::Bool)], 0);
    let half = (u32::MAX / 2) + 1;
    cols.capacity = half;
    cols.len = half;
    let res = cols.try_reserve(1);
    assert_eq!(res, Ok(true));
    assert_eq!(
        cols.capacity,
        half + 1,
        "ColumnsInstance::try_reserve must fall back to `needed` on doubling overflow"
    );
}

#[test]
fn zst_table_and_columns_reserve_overflow_and_preservation() {
    let mut cols = ColumnsInstance::new(None, vec![("u".into(), Type::Unit)], 0);
    assert_eq!(cols.try_reserve(10), Ok(false), "all-ZST columns reports no heap alloc");
    assert_eq!(cols.capacity, 10);
    assert_eq!(cols.push(Value::Unit), Ok(false));
    assert_eq!(cols.len, 1);
    assert_eq!(cols.try_reserve(u32::MAX), Err(TrapCode::IntegerOverflow));
    assert_eq!(cols.len, 1);
    assert_eq!(cols.capacity, 10);

    let mut tbl = TableInstance::new(7, None, vec![("u".into(), Type::Unit)], 2);
    let (h, _) = tbl.insert(Value::Unit).expect("insert ZST");
    assert_eq!(h.table_id, 7);
    assert_eq!(tbl.reserve(u32::MAX), Err(TrapCode::IntegerOverflow));
    assert_eq!(tbl.len(), 1);
    assert_eq!(tbl.capacity, 2);
    assert!(ColumnData::new_for_type(&Type::Unit).is_zst());
}
