//! Slot reservation includes IDs that cannot be reused after generation exhaustion.
use slime_mir::Type;
use slime_vm::{TableInstance, Value};

#[test]
fn reserve_accounts_for_retired_slots_and_preserves_fifo() {
    let mut t = TableInstance::new(4, None, vec![("n".into(), Type::I32)], 2);
    let (mut first, _) = t.insert(Value::I32(5)).expect("initial insert");
    let (second, _) = t.insert(Value::I32(7)).expect("second insert");
    t.set_slot_generation_for_test(first.slot, u32::MAX);
    first.gen = u32::MAX;
    assert_eq!(t.remove_stable(first), Ok(true));
    assert_eq!(t.remove_stable(second), Ok(true));
    assert_eq!(t.reserve(2), Ok(true));
    let slots = t.slots.capacity();
    let a = t.try_insert(Value::I32(8)).expect("reused").expect("recycled");
    let b = t.try_insert(Value::I32(9)).expect("fresh").expect("reserved");
    assert_eq!(a.slot, second.slot);
    assert_ne!(b.slot, first.slot);
    assert_eq!(t.slots.capacity(), slots);
    assert_eq!(t.try_insert(Value::I32(10)), Ok(None));
}

#[test]
fn automatic_growth_reserves_metadata_for_all_advertised_rows() {
    let mut t = TableInstance::new(4, None, vec![("n".into(), Type::I32)], 4);
    for i in 0..9 {
        t.insert(Value::I32(i)).expect("automatic growth");
    }
    t.reserve(65).expect("explicit growth");
    let slots = t.slots.capacity();
    assert!(slots >= t.capacity as usize);
    for i in 0..65 {
        assert!(t.try_insert(Value::I32(i)).expect("insert").is_some());
    }
    assert_eq!(t.slots.capacity(), slots);
}
