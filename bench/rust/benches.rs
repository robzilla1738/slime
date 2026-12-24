//! Matched optimized Rust reference kernels for Slime CPU benchmarks.
//! Compiled with: `rustc --crate-type=staticlib -C opt-level=3 -C overflow-checks=on`.

#[inline]
fn xorshift32(mut state: u32) -> u32 {
    state ^= state.wrapping_shl(13);
    state ^= state.wrapping_shr(17);
    state ^= state.wrapping_shl(5);
    state
}

#[inline]
fn unit_f32(state: u32) -> f32 {
    ((state & 65535) as f32) * (1.0f32 / 65536.0f32)
}

#[derive(Clone, Copy)]
struct ParticleAos {
    px: f32,
    py: f32,
    vx: f32,
    vy: f32,
    life: f32,
}

#[no_mangle]
pub extern "C" fn rust_particles_aos(n: u32, ticks: u32, seed: u32) -> i32 {
    let n_usize = n as usize;
    let mut particles = Vec::with_capacity(n_usize);
    let mut rng = if seed == 0 { 2463534242u32 } else { seed };
    for _ in 0..n {
        rng = xorshift32(rng);
        let px = unit_f32(rng) * 1000.0;
        rng = xorshift32(rng);
        let py = unit_f32(rng) * 1000.0;
        rng = xorshift32(rng);
        let vx = (unit_f32(rng) - 0.5) * 120.0;
        rng = xorshift32(rng);
        let vy = (unit_f32(rng) - 0.5) * 120.0;
        particles.push(ParticleAos { px, py, vx, vy, life: 10.0 });
    }

    let dt = 0.016f32;
    let gravity = -9.81f32;
    for _ in 0..ticks {
        for p in &mut particles {
            let mut vx = p.vx;
            let mut vy = p.vy + gravity * dt;
            let mut px = p.px + vx * dt;
            let mut py = p.py + vy * dt;
            if px < 0.0 {
                px = -px;
                vx = -vx;
            }
            if px > 1000.0 {
                px = 2000.0 - px;
                vx = -vx;
            }
            if py < 0.0 {
                py = -py;
                vy = -vy;
            }
            if py > 1000.0 {
                py = 2000.0 - py;
                vy = -vy;
            }
            p.px = px;
            p.py = py;
            p.vx = vx;
            p.vy = vy;
            p.life -= dt;
        }
    }

    let mut checksum = 0i32;
    for p in &particles {
        let qx = (p.px * 16.0) as i32;
        let qy = (p.py * 16.0) as i32;
        checksum = checksum.wrapping_mul(31).wrapping_add(qx).wrapping_add(qy);
    }
    checksum
}

#[no_mangle]
pub extern "C" fn rust_particles_soa(n: u32, ticks: u32, seed: u32) -> i32 {
    let n_usize = n as usize;
    let mut px_col = Vec::with_capacity(n_usize);
    let mut py_col = Vec::with_capacity(n_usize);
    let mut vx_col = Vec::with_capacity(n_usize);
    let mut vy_col = Vec::with_capacity(n_usize);
    let mut life_col = Vec::with_capacity(n_usize);
    let mut rng = if seed == 0 { 2463534242u32 } else { seed };
    for _ in 0..n {
        rng = xorshift32(rng);
        px_col.push(unit_f32(rng) * 1000.0);
        rng = xorshift32(rng);
        py_col.push(unit_f32(rng) * 1000.0);
        rng = xorshift32(rng);
        vx_col.push((unit_f32(rng) - 0.5) * 120.0);
        rng = xorshift32(rng);
        vy_col.push((unit_f32(rng) - 0.5) * 120.0);
        life_col.push(10.0f32);
    }

    let dt = 0.016f32;
    let gravity = -9.81f32;
    for _ in 0..ticks {
        for i in 0..n_usize {
            let mut vx = vx_col[i];
            let mut vy = vy_col[i] + gravity * dt;
            let mut px = px_col[i] + vx * dt;
            let mut py = py_col[i] + vy * dt;
            if px < 0.0 {
                px = -px;
                vx = -vx;
            }
            if px > 1000.0 {
                px = 2000.0 - px;
                vx = -vx;
            }
            if py < 0.0 {
                py = -py;
                vy = -vy;
            }
            if py > 1000.0 {
                py = 2000.0 - py;
                vy = -vy;
            }
            px_col[i] = px;
            py_col[i] = py;
            vx_col[i] = vx;
            vy_col[i] = vy;
            life_col[i] -= dt;
        }
    }

    let mut checksum = 0i32;
    for i in 0..n_usize {
        let qx = (px_col[i] * 16.0) as i32;
        let qy = (py_col[i] * 16.0) as i32;
        checksum = checksum.wrapping_mul(31).wrapping_add(qx).wrapping_add(qy);
    }
    checksum
}

#[no_mangle]
pub extern "C" fn rust_retain_filter_aos(n: u32, seed: u32) -> i32 {
    let mut particles = Vec::with_capacity(n as usize);
    let mut rng = if seed == 0 { 2463534242u32 } else { seed };
    for i in 0..n {
        rng = xorshift32(rng);
        let px = unit_f32(rng) * 100.0;
        rng = xorshift32(rng);
        let py = unit_f32(rng) * 100.0;
        rng = xorshift32(rng);
        let vx = (unit_f32(rng) - 0.5) * 40.0;
        rng = xorshift32(rng);
        let vy = (unit_f32(rng) - 0.5) * 40.0;
        let life = if (i & 1) == 0 { 0.05f32 } else { 2.0f32 };
        particles.push(ParticleAos { px, py, vx, vy, life });
    }

    let dt = 0.25f32;
    particles.retain_mut(|p| {
        p.px += p.vx * dt;
        p.py += p.vy * dt;
        p.life -= dt;
        p.life > 0.0
    });

    let mut checksum = particles.len() as i32;
    for p in &particles {
        let qx = (p.px * 16.0) as i32;
        let qy = (p.py * 16.0) as i32;
        checksum = checksum.wrapping_mul(31).wrapping_add(qx).wrapping_add(qy);
    }
    checksum
}

#[no_mangle]
pub extern "C" fn rust_retain_filter_soa(n: u32, seed: u32) -> i32 {
    let n_usize = n as usize;
    let mut px_col = Vec::with_capacity(n_usize);
    let mut py_col = Vec::with_capacity(n_usize);
    let mut vx_col = Vec::with_capacity(n_usize);
    let mut vy_col = Vec::with_capacity(n_usize);
    let mut life_col = Vec::with_capacity(n_usize);
    let mut rng = if seed == 0 { 2463534242u32 } else { seed };
    for i in 0..n {
        rng = xorshift32(rng);
        px_col.push(unit_f32(rng) * 100.0);
        rng = xorshift32(rng);
        py_col.push(unit_f32(rng) * 100.0);
        rng = xorshift32(rng);
        vx_col.push((unit_f32(rng) - 0.5) * 40.0);
        rng = xorshift32(rng);
        vy_col.push((unit_f32(rng) - 0.5) * 40.0);
        life_col.push(if (i & 1) == 0 { 0.05f32 } else { 2.0f32 });
    }

    let dt = 0.25f32;
    let mut write = 0usize;
    for read in 0..n_usize {
        let npx = px_col[read] + vx_col[read] * dt;
        let npy = py_col[read] + vy_col[read] * dt;
        let nlife = life_col[read] - dt;
        if nlife > 0.0 {
            px_col[write] = npx;
            py_col[write] = npy;
            vx_col[write] = vx_col[read];
            vy_col[write] = vy_col[read];
            life_col[write] = nlife;
            write += 1;
        }
    }
    px_col.truncate(write);
    py_col.truncate(write);
    vx_col.truncate(write);
    vy_col.truncate(write);
    life_col.truncate(write);

    let mut checksum = write as i32;
    for i in 0..write {
        let qx = (px_col[i] * 16.0) as i32;
        let qy = (py_col[i] * 16.0) as i32;
        checksum = checksum.wrapping_mul(31).wrapping_add(qx).wrapping_add(qy);
    }
    checksum
}

#[derive(Clone, Copy)]
struct Voice {
    phase: f32,
    inc: f32,
    env: f32,
    stage: u32,
    lp1: f32,
    lp2: f32,
    amp: f32,
}

#[inline]
fn soft_clip(x: f32) -> f32 {
    let mut c = x;
    if c < -1.0 {
        c = -1.0;
    }
    if c > 1.0 {
        c = 1.0;
    }
    c - (c * c * c) / 3.0
}

#[inline]
fn step_voice(mut v: Voice, cutoff: f32) -> (Voice, f32) {
    let mut ph = v.phase + v.inc;
    if ph >= 1.0 {
        ph -= 1.0;
    }
    let mut env = v.env;
    let mut stg = v.stage;
    if stg == 0 {
        env += 0.002;
        if env >= 1.0 {
            env = 1.0;
            stg = 1;
        }
    } else if stg == 1 {
        env -= 0.0005;
        if env <= 0.65 {
            env = 0.65;
            stg = 2;
        }
    } else if stg == 3 {
        env -= 0.001;
        if env <= 0.0 {
            env = 0.0;
        }
    }
    let saw = ph * 2.0 - 1.0;
    let raw = saw * env * v.amp;
    let lp1 = v.lp1 + (raw - v.lp1) * cutoff;
    let lp2 = v.lp2 + (lp1 - v.lp2) * cutoff;
    v.phase = ph;
    v.env = env;
    v.stage = stg;
    v.lp1 = lp1;
    v.lp2 = lp2;
    (v, lp2)
}

#[no_mangle]
pub extern "C" fn rust_dsp(frames: u32, blocks: u32, base_hz: f32) -> i32 {
    let sr = 48000.0f32;
    let cutoff = 0.18f32;
    let mut v0 = Voice { phase: 0.0, inc: base_hz / sr, env: 0.25, stage: 0, lp1: 0.0, lp2: 0.0, amp: 0.25 };
    let mut v1 = Voice { phase: 0.0, inc: (base_hz * 1.2599) / sr, env: 0.25, stage: 0, lp1: 0.0, lp2: 0.0, amp: 0.25 };
    let mut v2 = Voice { phase: 0.0, inc: (base_hz * 1.4983) / sr, env: 0.25, stage: 0, lp1: 0.0, lp2: 0.0, amp: 0.25 };
    let mut v3 = Voice { phase: 0.0, inc: (base_hz * 2.0) / sr, env: 0.25, stage: 0, lp1: 0.0, lp2: 0.0, amp: 0.25 };

    let mut checksum = 0i32;
    for _ in 0..blocks {
        for _ in 0..frames {
            let (nv0, s0) = step_voice(v0, cutoff);
            let (nv1, s1) = step_voice(v1, cutoff);
            let (nv2, s2) = step_voice(v2, cutoff);
            let (nv3, s3) = step_voice(v3, cutoff);
            v0 = nv0;
            v1 = nv1;
            v2 = nv2;
            v3 = nv3;
            let out = soft_clip(s0 + s1 + s2 + s3);
            let q = (out * 10000.0) as i32;
            checksum = checksum.wrapping_mul(31).wrapping_add(q);
        }
    }
    checksum
}

#[derive(Clone, Copy)]
struct Order {
    _id: u64,
    cents: i64,
}

#[derive(Clone, Copy)]
enum Decision {
    Insert,
    Unchanged,
    RejectNegative,
    ReviewConflict,
}

#[inline]
fn decide(row: Order, has_existing: bool, old_cents: i64) -> Decision {
    if row.cents < 0 {
        return Decision::RejectNegative;
    }
    if !has_existing {
        Decision::Insert
    } else if old_cents == row.cents {
        Decision::Unchanged
    } else {
        Decision::ReviewConflict
    }
}

#[no_mangle]
pub extern "C" fn rust_order_policy(n: u32, seed: u32) -> i64 {
    let mut rng = if seed == 0 { 2463534242u32 } else { seed };
    let mut inserted = 0i64;
    let mut unchanged = 0i64;
    let mut rejected = 0i64;
    let mut conflicts = 0i64;
    let mut total_cents = 0i64;

    for i in 0..n {
        rng = xorshift32(rng);
        let raw = ((rng & 16383) as i32) - 2000;
        let cents = raw as i64;
        let has_existing = (i & 1) == 1;
        let old_cents = if (i & 3) == 3 { cents } else { cents + 25 };
        let row = Order { _id: i as u64, cents };
        match decide(row, has_existing, old_cents) {
            Decision::Insert => {
                inserted += 1;
                total_cents += row.cents;
            }
            Decision::Unchanged => {
                unchanged += 1;
            }
            Decision::RejectNegative => {
                rejected += 1;
            }
            Decision::ReviewConflict => {
                conflicts += 1;
            }
        }
    }

    inserted
        .wrapping_mul(3)
        .wrapping_add(unchanged.wrapping_mul(5))
        .wrapping_add(rejected.wrapping_mul(7))
        .wrapping_add(conflicts.wrapping_mul(11))
        .wrapping_add(total_cents)
}
