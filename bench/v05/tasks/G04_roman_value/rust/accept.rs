#[test]
fn t() {
    assert_eq!(roman_to_i32([b'X', b'I', b'V', 0, 0, 0, 0, 0], 3), 14);
    assert_eq!(roman_to_i32([b'M', b'C', b'M', b'X', b'C', b'I', b'V', 0], 7), 1994);
    assert_eq!(roman_to_i32([b'A', 0, 0, 0, 0, 0, 0, 0], 1), -1);
}
