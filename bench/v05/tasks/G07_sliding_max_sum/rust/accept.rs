#[test]
fn t() {
    assert_eq!(max_subarray([-2, 1, -3, 4, -1, 2, 1, -5], 8), 6);
    assert_eq!(max_subarray([-8, -3, -6, -2, -5, -4, 0, 0], 6), -2);
    assert_eq!(max_subarray([7, 0, 0, 0, 0, 0, 0, 0], 1), 7);
}
