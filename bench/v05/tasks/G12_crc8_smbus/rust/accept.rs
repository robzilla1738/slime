#[test]
fn t() {
    assert_eq!(crc8(*b"123456789", 9), 0xf4);
    assert_eq!(crc8([0; 9], 0), 0);
}
