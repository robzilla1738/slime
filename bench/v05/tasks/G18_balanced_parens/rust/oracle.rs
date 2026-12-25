pub fn max_depth(toks: [i32; 8], len: usize) -> i32 {
    let (mut d, mut best) = (0, 0);
    for &t in &toks[..len] {
        if t == 1 { d += 1; best = best.max(d); }
        else if t == -1 { d -= 1; if d < 0 { return -1; } }
    }
    if d == 0 { best } else { -1 }
}
