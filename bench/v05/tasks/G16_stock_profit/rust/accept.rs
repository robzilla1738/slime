#[test]
fn t() {
    assert_eq!(max_profit([7, 1, 5, 3, 6, 4, 0, 0], 6), 5);
    assert_eq!(max_profit([7, 6, 4, 3, 1, 0, 0, 0], 5), 0);
    assert_eq!(max_profit([5, 0, 0, 0, 0, 0, 0, 0], 1), 0);
}
