pub fn equilibrium(xs: [i32; 8], len: usize) -> i32 {
    let total: i64 = xs[..len].iter().map(|&v| v as i64).sum();
    let mut left = 0i64;
    for i in 0..len {
        if left == total - left - xs[i] as i64 { return i as i32; }
        left += xs[i] as i64;
    }
    -1
}
