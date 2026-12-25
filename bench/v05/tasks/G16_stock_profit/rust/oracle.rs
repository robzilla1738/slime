pub fn max_profit(prices: [i32; 8], len: usize) -> i32 {
    if len < 2 { return 0; }
    let (mut min_p, mut best) = (prices[0], 0);
    for &p in &prices[1..len] {
        min_p = min_p.min(p);
        best = best.max(p - min_p);
    }
    best
}
