pub fn max_subarray(xs: [i32; 8], len: usize) -> i32 {
    let (mut cur, mut best) = (xs[0], xs[0]);
    for &v in &xs[1..len] {
        cur = (cur + v).max(v);
        best = best.max(cur);
    }
    best
}
