pub fn maj(xs: [i32; 5]) -> Option<i32> { let (mut c, mut n) = (0, 0); for &v in &xs { if n == 0 { c = v; n = 1; } else if v == c { n += 1; } else { n -= 1; } } Some(c) }
