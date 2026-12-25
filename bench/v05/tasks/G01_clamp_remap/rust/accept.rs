#[test]
fn t() {
    assert_eq!(clamp_i32(-5, 0, 10), 0);
    assert_eq!(clamp_i32(15, 0, 10), 10);
    assert_eq!(clamp_i32(4, 0, 10), 4);
    assert_eq!(remap_i32(5, 0, 10, 100, 200), 150);
    assert_eq!(remap_i32(-2, 0, 10, 100, 200), 100);
    assert_eq!(remap_i32(5, 4, 4, 7, 9), 7);
}
