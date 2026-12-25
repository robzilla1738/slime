#[test]
fn t() {
    let xs = [1, 3, 3, 5, 8, 12, 0, 0];
    assert_eq!(lower_bound(xs, 6, 0), 0);
    assert_eq!(lower_bound(xs, 6, 3), 1);
    assert_eq!(lower_bound(xs, 6, 4), 3);
    assert_eq!(lower_bound(xs, 6, 12), 5);
    assert_eq!(lower_bound(xs, 6, 99), 6);
}
