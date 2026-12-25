#[test]
fn t() {
    assert!(!luhn_valid([7, 9, 9, 2, 7, 3, 9, 8], 0));
    assert!(luhn_valid([4, 2, 4, 2, 4, 2, 4, 2], 8));
    assert!(!luhn_valid([4, 2, 4, 2, 4, 2, 4, 3], 8));
    assert!(luhn_valid([1, 8, 0, 0, 0, 0, 0, 0], 2));
}
