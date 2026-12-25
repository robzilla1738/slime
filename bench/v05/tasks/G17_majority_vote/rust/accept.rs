#[test]
fn t() {
    assert_eq!(majority([2, 2, 1, 2, 3, 2, 2, 0], 7), Some(2));
    assert_eq!(majority([1, 2, 3, 4, 1, 2, 0, 0], 6), None);
    assert_eq!(majority([1, 1, 2, 2, 0, 0, 0, 0], 4), None);
}
