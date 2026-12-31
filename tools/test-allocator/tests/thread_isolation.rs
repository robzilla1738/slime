use slime_test_allocator::fail_reservation;

#[test]
fn a_fault_is_local_to_one_thread_and_one_layout() {
    const COUNT: usize = 257;
    let mut values = Vec::<u64>::new();
    fail_reservation::<u64, _>(COUNT, || {
        // The same byte count with a different alignment must still succeed.
        let mut bytes = Vec::<u8>::new();
        bytes.try_reserve_exact(COUNT * size_of::<u64>()).unwrap();
        std::thread::spawn(|| Vec::<u64>::new().try_reserve_exact(COUNT))
            .join()
            .unwrap()
            .unwrap();

        assert!(values.try_reserve_exact(COUNT).is_err());
        assert_eq!(values.capacity(), 0);
        values.try_reserve_exact(COUNT).unwrap();
        values.resize(COUNT, 42);
    });
    assert_eq!(values[COUNT - 1], 42);
}
