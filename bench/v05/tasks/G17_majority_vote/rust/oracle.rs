pub fn majority(xs: [i32; 8], len: usize) -> Option<i32> {
    if len == 0 { return None; }
    let (mut cand, mut count) = (xs[0], 0);
    for &v in &xs[..len] {
        if count == 0 { cand = v; count = 1; }
        else if v == cand { count += 1; }
        else { count -= 1; }
    }
    if xs[..len].iter().filter(|&&v| v == cand).count() * 2 > len { Some(cand) } else { None }
}
