#[test]
fn t() {
    assert_eq!(max_depth([1, 1, -1, 1, -1, -1, 0, 0], 6), 2);
    assert_eq!(max_depth([-1, 1, 0, 0, 0, 0, 0, 0], 2), -1);
    assert_eq!(max_depth([1, 1, -1, 0, 0, 0, 0, 0], 3), -1);
    assert_eq!(max_depth([0; 8], 2), 0);
}
