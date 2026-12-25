#[test]
fn t() {
    assert_eq!(fnv1a_32([0; 8], 0), 0x811c_9dc5);
    assert_eq!(fnv1a_32([b'a', 0, 0, 0, 0, 0, 0, 0], 1), 0xe40c_292c);
    assert_eq!(fnv1a_32([b'f', b'o', b'o', 0, 0, 0, 0, 0], 3), 0xa9f3_7ed7);
}
