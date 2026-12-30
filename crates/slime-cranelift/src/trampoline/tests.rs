use super::*;

#[test]
fn dispatch_and_slice_guards_reject_invalid_inputs() {
    let dt = DispatchTable::new(2);
    assert_eq!(dt.len(), 2);
    assert!(!dt.is_empty());
    assert_eq!(dt.load(FuncId(0)), 0);
    assert_eq!(dt.load(FuncId(9)), 0);

    let mut ret = [0u8; 4];
    assert_eq!(call_dispatch(ptr::null_mut(), 0, &[], &mut ret), TrapCode::Panic as u32);
    assert!(with_bytes(ptr::null(), 4, |_| ()).is_none());
    assert!(with_bytes(ptr::null(), 0, |b| b.len()) == Some(0));
    assert!(with_bytes_mut(ptr::null_mut(), 4, |_| ()).is_none());
    assert!(with_bytes_mut(ptr::null_mut(), 0, |b| b.len()) == Some(0));
    assert!(with_u32_slice(ptr::null(), 1, |_| ()).is_none());
    assert!(with_u64_slice(ptr::null(), 1, |_| ()).is_none());

    // Deliberately unaligned pointer must be rejected cleanly before slice::from_raw_parts.
    let backing = [0u8; 16];
    // SAFETY: offset +1 stays strictly within `backing`.
    let unaligned_u32 = unsafe { backing.as_ptr().add(1) }.cast::<u32>();
    let unaligned_u64 = unsafe { backing.as_ptr().add(1) }.cast::<u64>();
    assert!(with_u32_slice(unaligned_u32, 1, |_| ()).is_none());
    assert!(with_u64_slice(unaligned_u64, 1, |_| ()).is_none());
}