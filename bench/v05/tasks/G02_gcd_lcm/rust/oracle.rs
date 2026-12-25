pub fn gcd(a: i32, b: i32) -> i32 {
    let (mut x, mut y) = (a.abs(), b.abs());
    while y != 0 { let t = x % y; x = y; y = t; }
    x
}
pub fn lcm(a: i32, b: i32) -> i32 {
    if a == 0 || b == 0 { return 0; }
    (a.abs() / gcd(a, b)) * b.abs()
}
pub fn is_coprime(a: i32, b: i32) -> bool { gcd(a, b) == 1 }
