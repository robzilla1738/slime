use std::env;
use std::time::Instant;

#[derive(Clone, Copy)]
struct Rec {
    id: u32,
    score: i64,
    keep_flag: u32,
}

fn main() {
    let n: usize = env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(32_000);
    let t0 = Instant::now();
    let mut src = Vec::with_capacity(n);
    let mut rng: u32 = 123_456_789;
    for i in 0..n {
        rng ^= rng.wrapping_shl(13);
        rng ^= rng.wrapping_shr(17);
        rng ^= rng.wrapping_shl(5);
        let keep = if (rng % 10) < 5 { 1 } else { 0 };
        src.push(Rec { id: i as u32, score: (rng & 1023) as i64, keep_flag: keep });
    }
    let mut out = Vec::with_capacity(n);
    let setup_ns = t0.elapsed().as_nanos() as u64;
    let t1 = Instant::now();
    let mut acc: i64 = 0;
    for _ in 0..16 {
        out.clear();
        for i in 0..src.len() {
            let r = src[i];
            if r.keep_flag == 1 {
                out.push(r);
            }
        }
        for j in 0..out.len() {
            let r = out[j];
            acc = acc.wrapping_mul(31).wrapping_add(r.id as i64).wrapping_add(r.score);
        }
    }
    let steady_ns = t1.elapsed().as_nanos() as u64;
    println!("{acc},{setup_ns},{steady_ns}");
}
