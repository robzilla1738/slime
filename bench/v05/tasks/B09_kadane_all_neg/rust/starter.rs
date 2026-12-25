pub fn max_sum(xs: [i32; 4]) -> i32 { let (mut cur, mut best) = (0, 0); for &v in &xs { cur = (cur + v).max(v); best = best.max(cur); } best }
