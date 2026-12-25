#[test]
fn t() {
    let b0 = Bucket { tokens: 5, cap: 10, last_tick: 0, rate: 2 };
    let (b1, ok1) = bucket_take(b0, 10, 8);
    assert!(ok1 && b1.tokens == 2 && b1.last_tick == 10);
    let (b2, ok2) = bucket_take(b1, 10, 5);
    assert!(!ok2 && b2.tokens == 2);
    let (b3, ok3) = bucket_take(b2, 12, 6);
    assert!(ok3 && b3.tokens == 0);
}
