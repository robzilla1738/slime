//! Prove the host can satisfy the same reservation outside the injected fault.

#[test]
fn reject_only_one_matching_request() {
    let mut values = Vec::<u64>::new();
    const COUNT: usize = 4097;
    slime_test_allocator::fail_reservation::<u64, _>(COUNT, || {
        let mut bytes = Vec::<u8>::new();
        bytes.try_reserve_exact(COUNT).expect("different layout");
        assert!(values.try_reserve_exact(COUNT).is_err());
        assert_eq!(values.capacity(), 0);
        values.try_reserve_exact(COUNT).expect("retry");
    });
}
