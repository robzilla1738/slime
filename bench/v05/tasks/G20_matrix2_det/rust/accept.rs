#[test]
fn t() {
    let fib = Mat2 { a: 1, b: 1, c: 1, d: 0 };
    let f2 = mat2_mul(fib, fib);
    let f4 = mat2_mul(f2, f2);
    assert_eq!(mat2_det(fib), -1);
    assert_eq!(mat2_det(f4), 1);
    assert_eq!(mat2_trace(f4), 7);
    assert_eq!(f4.b, 3);
}
