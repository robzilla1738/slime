pub fn max_sum(xs: [i32; 4]) -> i32 { let (mut cur, mut best) = (xs[0], xs[0]); for &v in &xs[1..] { cur = (cur + v).max(v); best = best.max(cur); } best }
