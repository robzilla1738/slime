#[test]
fn t() {
    assert_eq!(gcd(48, 18), 6);
    assert_eq!(gcd(-12, 8), 4);
    assert_eq!(lcm(12, 18), 36);
    assert_eq!(lcm(0, 9), 0);
    assert!(is_coprime(14, 15));
    assert!(!is_coprime(14, 21));
}
