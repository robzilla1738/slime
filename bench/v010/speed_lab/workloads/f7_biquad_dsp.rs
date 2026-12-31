use std::env;
use std::time::Instant;

fn main() {
    let n: usize = env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(128_000);
    let t0 = Instant::now();
    let mut samples = Vec::with_capacity(n);
    let mut rng: u32 = 135_792_468;
    for _ in 0..n {
        rng ^= rng.wrapping_shl(13);
        rng ^= rng.wrapping_shr(17);
        rng ^= rng.wrapping_shl(5);
        samples.push(((rng & 65535) as f64 - 32768.0) * 0.000030517578125);
    }
    let setup_ns = t0.elapsed().as_nanos() as u64;
    let t1 = Instant::now();
    let b0 = 0.0674552738890719f64;
    let b1 = 0.1349105477781438f64;
    let b2 = 0.0674552738890719f64;
    let a1 = -1.1429805025399011f64;
    let a2 = 0.41280159809618877f64;
    let mut chk: i64 = 0;
    for _ in 0..16 {
        let (mut x1, mut x2, mut y1, mut y2) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
        let mut s: i64 = 0;
        for &x in &samples {
            let y = b0 * x + b1 * x1 + b2 * x2 - a1 * y1 - a2 * y2;
            x2 = x1;
            x1 = x;
            y2 = y1;
            y1 = y;
            s = s.wrapping_add((y * 1024.0) as i64);
        }
        chk = chk.wrapping_mul(31).wrapping_add(s);
    }
    let steady_ns = t1.elapsed().as_nanos() as u64;
    println!("{chk},{setup_ns},{steady_ns}");
}
