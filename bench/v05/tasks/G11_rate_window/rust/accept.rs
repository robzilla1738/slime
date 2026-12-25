#[test]
fn t() {
    let w0 = Window { start: 0, size: 10, used: 0, limit: 2 };
    let (w1, ok1) = allow_hit(w0, 1);
    let (w2, ok2) = allow_hit(w1, 5);
    let (w3, ok3) = allow_hit(w2, 9);
    let (w4, ok4) = allow_hit(w3, 10);
    assert!(ok1 && ok2 && !ok3 && ok4 && w4.used == 1 && w4.start == 10);
}
