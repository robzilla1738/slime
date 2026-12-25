pub fn tribonacci_ways(n: i32) -> i64 {
    if n <= 1 { return 1; }
    if n == 2 { return 2; }
    let (mut a, mut b, mut c) = (1i64, 1i64, 2i64);
    for _ in 3..=n { let next = a + b + c; a = b; b = c; c = next; }
    c
}
