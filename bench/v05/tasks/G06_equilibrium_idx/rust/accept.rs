#[test]
fn t() {
    assert_eq!(equilibrium([1, 7, 3, 6, 5, 6, 0, 0], 6), 3);
    assert_eq!(equilibrium([1, 2, 3, 0, 0, 0, 0, 0], 3), -1);
    assert_eq!(equilibrium([2, 1, -1, 0, 0, 0, 0, 0], 3), 0);
}
