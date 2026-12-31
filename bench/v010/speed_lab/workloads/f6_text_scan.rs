use std::env;
use std::time::Instant;

fn main() {
    let n: usize = env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(128_000);
    let t0 = Instant::now();
    let mut buf = Vec::with_capacity(n);
    let mut rng: u32 = 55_667_788;
    for i in 0..n {
        rng ^= rng.wrapping_shl(13);
        rng ^= rng.wrapping_shr(17);
        rng ^= rng.wrapping_shl(5);
        let b = if (i & 31) == 31 {
            b'\n'
        } else if (i & 7) == 7 {
            b','
        } else {
            b'0' + (rng % 10) as u8
        };
        buf.push(b);
    }
    let setup_ns = t0.elapsed().as_nanos() as u64;
    let t1 = Instant::now();
    let data = buf.as_slice();
    let mut chk: u64 = 0;
    for _ in 0..32 {
        let mut cur: u64 = 0;
        let mut sum: u64 = 0;
        let mut lines: u64 = 0;
        for &ch in data {
            if ch >= b'0' && ch <= b'9' {
                cur = cur.wrapping_mul(10).wrapping_add((ch - b'0') as u64);
            } else {
                sum = sum.wrapping_add(cur);
                cur = 0;
                if ch == b'\n' {
                    lines += 1;
                }
            }
        }
        sum = sum.wrapping_add(cur);
        chk = chk.wrapping_mul(31).wrapping_add(sum).wrapping_add(lines);
    }
    let steady_ns = t1.elapsed().as_nanos() as u64;
    println!("{chk},{setup_ns},{steady_ns}");
}
