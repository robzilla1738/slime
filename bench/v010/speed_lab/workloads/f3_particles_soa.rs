use std::env;
use std::time::Instant;

fn main() {
    let cap: usize = env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(64_000);
    let t0 = Instant::now();
    let mut px = Vec::with_capacity(cap);
    let mut py = Vec::with_capacity(cap);
    let mut vx = Vec::with_capacity(cap);
    let mut vy = Vec::with_capacity(cap);
    let mut rng: u32 = 987_654_321;
    let mut next = || {
        rng ^= rng.wrapping_shl(13);
        rng ^= rng.wrapping_shr(17);
        rng ^= rng.wrapping_shl(5);
        rng
    };
    for _ in 0..cap {
        px.push((next() & 65535) as f32 * 0.015625f32);
        py.push((next() & 65535) as f32 * 0.015625f32);
        vx.push(((next() & 255) as f32 - 128.0f32) * 0.0625f32);
        vy.push(((next() & 255) as f32 - 128.0f32) * 0.0625f32);
    }
    let setup_ns = t0.elapsed().as_nanos() as u64;
    let t1 = Instant::now();
    let dt = 0.015625f32;
    let grav = -0.25f32;
    for _ in 0..16 {
        for i in 0..cap {
            vy[i] += grav * dt;
            px[i] += vx[i] * dt;
            py[i] += vy[i] * dt;
        }
    }
    let mut chk: i64 = 0;
    for i in 0..cap {
        let qx = (px[i] * 16.0f32) as f64 as i64;
        let qy = (py[i] * 16.0f32) as f64 as i64;
        chk = chk.wrapping_mul(31).wrapping_add(qx).wrapping_add(qy);
    }
    let steady_ns = t1.elapsed().as_nanos() as u64;
    println!("{chk},{setup_ns},{steady_ns}");
}
