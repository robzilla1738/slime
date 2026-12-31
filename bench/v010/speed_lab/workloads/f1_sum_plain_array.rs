use std::env;
use std::time::Instant;

fn main() {
    let n: usize = env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(80_000);
    let t0 = Instant::now();
    let mut xs = Vec::with_capacity(n);
    let mut rng: u32 = 2_463_534_242;
    for _ in 0..n {
        rng ^= rng.wrapping_shl(13);
        rng ^= rng.wrapping_shr(17);
        rng ^= rng.wrapping_shl(5);
        xs.push((rng & 65535) as i64 - 32768);
    }
    let setup_ns = t0.elapsed().as_nanos() as u64;
    let t1 = Instant::now();
    let mut acc: i64 = 0;
    let slice = xs.as_slice();
    for rep in 0u32..64 {
        let mut s: i64 = 0;
        for i in 0..slice.len() {
            s = s.wrapping_add(slice[i]);
        }
        acc = acc.wrapping_mul(31).wrapping_add(s).wrapping_add(rep as i64);
    }
    let steady_ns = t1.elapsed().as_nanos() as u64;
    println!("{acc},{setup_ns},{steady_ns}");
}
