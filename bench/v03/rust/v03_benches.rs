//! Matched optimized Rust reference kernels for Slime v0.3 Frozen Contracts (`v0.3-contract-1`):
//! - W3 · Dense Particles (`rust_aos`, `rust_vec_soa`, `rust_scalar_soa`, `rust_id_soa`)
//! - W2 · Stable Table Filtering (`rust_aos`, `rust_scalar_soa`, `rust_handle_soa`)
//! - W4 · Split Order Policy (decision kernel, legacy, CSV parser)
//!
//! Compiled strictly with: `rustc --crate-type=staticlib -C opt-level=3 -C overflow-checks=on`
//! (zero redundant `-O`, matching Slime's checked integer arithmetic & IEEE-754 float semantics).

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

#[inline]
fn fold_particle_checksum(mut checksum: i32, px: f32, py: f32, vx: f32, vy: f32, life: f32) -> i32 {
    let qpx = (px * 16.0) as i32;
    let qpy = (py * 16.0) as i32;
    let qvx = (vx * 16.0) as i32;
    let qvy = (vy * 16.0) as i32;
    let qlf = (life * 256.0) as i32;
    checksum = checksum.wrapping_mul(31).wrapping_add(qpx);
    checksum = checksum.wrapping_mul(31).wrapping_add(qpy);
    checksum = checksum.wrapping_mul(31).wrapping_add(qvx);
    checksum = checksum.wrapping_mul(31).wrapping_add(qvy);
    checksum = checksum.wrapping_mul(31).wrapping_add(qlf);
    checksum
}

// ============================================================================
// W3 · Dense Particles (4 matched Rust layout arms, phase-separated + combined)
// ============================================================================

#[derive(Clone, Copy)]
struct ParticleAos {
    px: f32,
    py: f32,
    vx: f32,
    vy: f32,
    life: f32,
}

#[derive(Clone, Copy)]
struct SlotEntry {
    dense_idx: u32,
    gen_id: u32,
    alive: bool,
}

#[derive(Clone, Copy)]
struct GenHandle {
    slot: u32,
    gen_id: u32,
}

pub struct RustW3Aos {
    rows: Vec<ParticleAos>,
}

pub struct RustW3VecSoa {
    pos: Vec<[f32; 2]>,
    vel: Vec<[f32; 2]>,
    life: Vec<f32>,
}

pub struct RustW3ScalarSoa {
    px: Vec<f32>,
    py: Vec<f32>,
    vx: Vec<f32>,
    vy: Vec<f32>,
    life: Vec<f32>,
}

pub struct RustW3IdSoa {
    pos: Vec<[f32; 2]>,
    vel: Vec<[f32; 2]>,
    life: Vec<f32>,
    slots: Vec<SlotEntry>,
    dense_to_slot: Vec<u32>,
}

#[no_mangle]
pub extern "C" fn rust_w3_aos_new(n: u32, seed: u32) -> *mut RustW3Aos {
    let n_u = n as usize;
    let mut rows = Vec::with_capacity(n_u);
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
        rows.push(ParticleAos { px, py, vx, vy, life: 10.0 });
    }
    Box::into_raw(Box::new(RustW3Aos { rows }))
}

#[no_mangle]
pub unsafe extern "C" fn rust_w3_aos_reset(w: *mut RustW3Aos, seed: u32) {
    let w = &mut *w;
    let mut rng = if seed == 0 { 2463534242u32 } else { seed };
    for p in &mut w.rows {
        rng = xorshift32(rng);
        p.px = unit_f32(rng) * 1000.0;
        rng = xorshift32(rng);
        p.py = unit_f32(rng) * 1000.0;
        rng = xorshift32(rng);
        p.vx = (unit_f32(rng) - 0.5) * 120.0;
        rng = xorshift32(rng);
        p.vy = (unit_f32(rng) - 0.5) * 120.0;
        p.life = 10.0;
    }
}

#[no_mangle]
pub unsafe extern "C" fn rust_w3_aos_update(w: *mut RustW3Aos, ticks: u32) {
    let w = &mut *w;
    let dt = 0.016f32;
    let gravity = -9.81f32;
    for _ in 0..ticks {
        for p in &mut w.rows {
            let mut vx = p.vx;
            let mut vy = p.vy + gravity * dt;
            let mut px = p.px + vx * dt;
            let mut py = p.py + vy * dt;
            if px < 0.0 { px = -px; vx = -vx; }
            if px > 1000.0 { px = 2000.0 - px; vx = -vx; }
            if py < 0.0 { py = -py; vy = -vy; }
            if py > 1000.0 { py = 2000.0 - py; vy = -vy; }
            p.px = px;
            p.py = py;
            p.vx = vx;
            p.vy = vy;
            p.life -= dt;
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn rust_w3_aos_checksum(w: *const RustW3Aos) -> i32 {
    let w = &*w;
    let mut checksum = 0i32;
    for p in &w.rows {
        checksum = fold_particle_checksum(checksum, p.px, p.py, p.vx, p.vy, p.life);
    }
    checksum
}

#[no_mangle]
pub unsafe extern "C" fn rust_w3_aos_free(w: *mut RustW3Aos) {
    if !w.is_null() {
        drop(Box::from_raw(w));
    }
}

#[no_mangle]
pub extern "C" fn rust_w3_vec_soa_new(n: u32, seed: u32) -> *mut RustW3VecSoa {
    let n_u = n as usize;
    let mut pos = Vec::with_capacity(n_u);
    let mut vel = Vec::with_capacity(n_u);
    let mut life = Vec::with_capacity(n_u);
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
        pos.push([px, py]);
        vel.push([vx, vy]);
        life.push(10.0);
    }
    Box::into_raw(Box::new(RustW3VecSoa { pos, vel, life }))
}

#[no_mangle]
pub unsafe extern "C" fn rust_w3_vec_soa_reset(w: *mut RustW3VecSoa, seed: u32) {
    let w = &mut *w;
    let mut rng = if seed == 0 { 2463534242u32 } else { seed };
    for i in 0..w.pos.len() {
        rng = xorshift32(rng);
        let px = unit_f32(rng) * 1000.0;
        rng = xorshift32(rng);
        let py = unit_f32(rng) * 1000.0;
        rng = xorshift32(rng);
        let vx = (unit_f32(rng) - 0.5) * 120.0;
        rng = xorshift32(rng);
        let vy = (unit_f32(rng) - 0.5) * 120.0;
        w.pos[i] = [px, py];
        w.vel[i] = [vx, vy];
        w.life[i] = 10.0;
    }
}

#[no_mangle]
pub unsafe extern "C" fn rust_w3_vec_soa_update(w: *mut RustW3VecSoa, ticks: u32) {
    let w = &mut *w;
    let dt = 0.016f32;
    let gravity = -9.81f32;
    let n = w.pos.len();
    for _ in 0..ticks {
        for i in 0..n {
            let mut vx = w.vel[i][0];
            let mut vy = w.vel[i][1] + gravity * dt;
            let mut px = w.pos[i][0] + vx * dt;
            let mut py = w.pos[i][1] + vy * dt;
            if px < 0.0 { px = -px; vx = -vx; }
            if px > 1000.0 { px = 2000.0 - px; vx = -vx; }
            if py < 0.0 { py = -py; vy = -vy; }
            if py > 1000.0 { py = 2000.0 - py; vy = -vy; }
            w.pos[i] = [px, py];
            w.vel[i] = [vx, vy];
            w.life[i] -= dt;
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn rust_w3_vec_soa_checksum(w: *const RustW3VecSoa) -> i32 {
    let w = &*w;
    let mut checksum = 0i32;
    for i in 0..w.pos.len() {
        checksum = fold_particle_checksum(
            checksum,
            w.pos[i][0],
            w.pos[i][1],
            w.vel[i][0],
            w.vel[i][1],
            w.life[i],
        );
    }
    checksum
}

#[no_mangle]
pub unsafe extern "C" fn rust_w3_vec_soa_free(w: *mut RustW3VecSoa) {
    if !w.is_null() {
        drop(Box::from_raw(w));
    }
}

#[no_mangle]
pub extern "C" fn rust_w3_scalar_soa_new(n: u32, seed: u32) -> *mut RustW3ScalarSoa {
    let n_u = n as usize;
    let mut px = Vec::with_capacity(n_u);
    let mut py = Vec::with_capacity(n_u);
    let mut vx = Vec::with_capacity(n_u);
    let mut vy = Vec::with_capacity(n_u);
    let mut life = Vec::with_capacity(n_u);
    let mut rng = if seed == 0 { 2463534242u32 } else { seed };
    for _ in 0..n {
        rng = xorshift32(rng);
        px.push(unit_f32(rng) * 1000.0);
        rng = xorshift32(rng);
        py.push(unit_f32(rng) * 1000.0);
        rng = xorshift32(rng);
        vx.push((unit_f32(rng) - 0.5) * 120.0);
        rng = xorshift32(rng);
        vy.push((unit_f32(rng) - 0.5) * 120.0);
        life.push(10.0);
    }
    Box::into_raw(Box::new(RustW3ScalarSoa { px, py, vx, vy, life }))
}

#[no_mangle]
pub unsafe extern "C" fn rust_w3_scalar_soa_reset(w: *mut RustW3ScalarSoa, seed: u32) {
    let w = &mut *w;
    let mut rng = if seed == 0 { 2463534242u32 } else { seed };
    for i in 0..w.px.len() {
        rng = xorshift32(rng);
        w.px[i] = unit_f32(rng) * 1000.0;
        rng = xorshift32(rng);
        w.py[i] = unit_f32(rng) * 1000.0;
        rng = xorshift32(rng);
        w.vx[i] = (unit_f32(rng) - 0.5) * 120.0;
        rng = xorshift32(rng);
        w.vy[i] = (unit_f32(rng) - 0.5) * 120.0;
        w.life[i] = 10.0;
    }
}

#[no_mangle]
pub unsafe extern "C" fn rust_w3_scalar_soa_update(w: *mut RustW3ScalarSoa, ticks: u32) {
    let w = &mut *w;
    let dt = 0.016f32;
    let gravity = -9.81f32;
    let n = w.px.len();
    for _ in 0..ticks {
        for i in 0..n {
            let mut vx = w.vx[i];
            let mut vy = w.vy[i] + gravity * dt;
            let mut px = w.px[i] + vx * dt;
            let mut py = w.py[i] + vy * dt;
            if px < 0.0 { px = -px; vx = -vx; }
            if px > 1000.0 { px = 2000.0 - px; vx = -vx; }
            if py < 0.0 { py = -py; vy = -vy; }
            if py > 1000.0 { py = 2000.0 - py; vy = -vy; }
            w.px[i] = px;
            w.py[i] = py;
            w.vx[i] = vx;
            w.vy[i] = vy;
            w.life[i] -= dt;
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn rust_w3_scalar_soa_checksum(w: *const RustW3ScalarSoa) -> i32 {
    let w = &*w;
    let mut checksum = 0i32;
    for i in 0..w.px.len() {
        checksum = fold_particle_checksum(checksum, w.px[i], w.py[i], w.vx[i], w.vy[i], w.life[i]);
    }
    checksum
}

#[no_mangle]
pub unsafe extern "C" fn rust_w3_scalar_soa_free(w: *mut RustW3ScalarSoa) {
    if !w.is_null() {
        drop(Box::from_raw(w));
    }
}

#[no_mangle]
pub extern "C" fn rust_w3_id_soa_new(n: u32, seed: u32) -> *mut RustW3IdSoa {
    let n_u = n as usize;
    let mut pos = Vec::with_capacity(n_u);
    let mut vel = Vec::with_capacity(n_u);
    let mut life = Vec::with_capacity(n_u);
    let mut slots = Vec::with_capacity(n_u);
    let mut dense_to_slot = Vec::with_capacity(n_u);
    let mut rng = if seed == 0 { 2463534242u32 } else { seed };
    for i in 0..n {
        rng = xorshift32(rng);
        let px = unit_f32(rng) * 1000.0;
        rng = xorshift32(rng);
        let py = unit_f32(rng) * 1000.0;
        rng = xorshift32(rng);
        let vx = (unit_f32(rng) - 0.5) * 120.0;
        rng = xorshift32(rng);
        let vy = (unit_f32(rng) - 0.5) * 120.0;
        pos.push([px, py]);
        vel.push([vx, vy]);
        life.push(10.0);
        slots.push(SlotEntry { dense_idx: i, gen_id: 1, alive: true });
        dense_to_slot.push(i);
    }
    Box::into_raw(Box::new(RustW3IdSoa { pos, vel, life, slots, dense_to_slot }))
}

#[no_mangle]
pub unsafe extern "C" fn rust_w3_id_soa_reset(w: *mut RustW3IdSoa, seed: u32) {
    let w = &mut *w;
    let mut rng = if seed == 0 { 2463534242u32 } else { seed };
    for i in 0..w.pos.len() {
        rng = xorshift32(rng);
        let px = unit_f32(rng) * 1000.0;
        rng = xorshift32(rng);
        let py = unit_f32(rng) * 1000.0;
        rng = xorshift32(rng);
        let vx = (unit_f32(rng) - 0.5) * 120.0;
        rng = xorshift32(rng);
        let vy = (unit_f32(rng) - 0.5) * 120.0;
        w.pos[i] = [px, py];
        w.vel[i] = [vx, vy];
        w.life[i] = 10.0;
    }
}

#[no_mangle]
pub unsafe extern "C" fn rust_w3_id_soa_update(w: *mut RustW3IdSoa, ticks: u32) {
    let w = &mut *w;
    let dt = 0.016f32;
    let gravity = -9.81f32;
    let n = w.pos.len();
    for _ in 0..ticks {
        for i in 0..n {
            let _slot = w.dense_to_slot[i];
            let mut vx = w.vel[i][0];
            let mut vy = w.vel[i][1] + gravity * dt;
            let mut px = w.pos[i][0] + vx * dt;
            let mut py = w.pos[i][1] + vy * dt;
            if px < 0.0 { px = -px; vx = -vx; }
            if px > 1000.0 { px = 2000.0 - px; vx = -vx; }
            if py < 0.0 { py = -py; vy = -vy; }
            if py > 1000.0 { py = 2000.0 - py; vy = -vy; }
            w.pos[i] = [px, py];
            w.vel[i] = [vx, vy];
            w.life[i] -= dt;
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn rust_w3_id_soa_checksum(w: *const RustW3IdSoa) -> i32 {
    let w = &*w;
    let mut checksum = 0i32;
    for i in 0..w.pos.len() {
        let _ = w.slots[w.dense_to_slot[i] as usize].alive;
        checksum = fold_particle_checksum(
            checksum,
            w.pos[i][0],
            w.pos[i][1],
            w.vel[i][0],
            w.vel[i][1],
            w.life[i],
        );
    }
    checksum
}

#[no_mangle]
pub unsafe extern "C" fn rust_w3_id_soa_free(w: *mut RustW3IdSoa) {
    if !w.is_null() {
        drop(Box::from_raw(w));
    }
}

// ============================================================================
// W2 · Stable Table Filtering (plain AoS, plain Scalar-SoA, handle-preserving SoA)
// ============================================================================

#[inline]
fn should_survive(i: u32, survival_pct: u32, pattern: u32, draw: u32) -> bool {
    if survival_pct == 0 {
        return false;
    }
    if survival_pct >= 100 {
        return true;
    }
    if pattern == 0 {
        let cur = (i + 1) * survival_pct / 100;
        let prev = i * survival_pct / 100;
        return cur > prev;
    }
    if pattern == 1 {
        return (i % 100) < survival_pct;
    }
    (draw % 100) < survival_pct
}

pub struct RustW2Aos {
    rows: Vec<ParticleAos>,
}

pub struct RustW2ScalarSoa {
    px: Vec<f32>,
    py: Vec<f32>,
    vx: Vec<f32>,
    vy: Vec<f32>,
    life: Vec<f32>,
}

pub struct RustW2HandleSoa {
    pos: Vec<[f32; 2]>,
    vel: Vec<[f32; 2]>,
    life: Vec<f32>,
    slots: Vec<SlotEntry>,
    dense_to_slot: Vec<u32>,
    free_list: Vec<u32>,
    probes: Vec<(GenHandle, bool)>,
}

#[no_mangle]
pub extern "C" fn rust_w2_aos_new(n: u32, survival_pct: u32, pattern: u32, seed: u32) -> *mut RustW2Aos {
    let mut rows = Vec::with_capacity(n as usize);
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
        rng = xorshift32(rng);
        let alive = should_survive(i, survival_pct, pattern, rng);
        rows.push(ParticleAos { px, py, vx, vy, life: if alive { 2.0 } else { 0.05 } });
    }
    Box::into_raw(Box::new(RustW2Aos { rows }))
}

#[no_mangle]
pub unsafe extern "C" fn rust_w2_aos_filter(w: *mut RustW2Aos) {
    let w = &mut *w;
    let dt = 0.25f32;
    w.rows.retain_mut(|p| {
        p.px += p.vx * dt;
        p.py += p.vy * dt;
        p.life -= dt;
        p.life > 0.0
    });
}

#[no_mangle]
pub unsafe extern "C" fn rust_w2_aos_checksum(w: *const RustW2Aos) -> i32 {
    let w = &*w;
    let mut checksum = w.rows.len() as i32;
    for p in &w.rows {
        checksum = fold_particle_checksum(checksum, p.px, p.py, p.vx, p.vy, p.life);
    }
    checksum
}

#[no_mangle]
pub unsafe extern "C" fn rust_w2_aos_free(w: *mut RustW2Aos) {
    if !w.is_null() {
        drop(Box::from_raw(w));
    }
}

#[no_mangle]
pub extern "C" fn rust_w2_scalar_soa_new(
    n: u32,
    survival_pct: u32,
    pattern: u32,
    seed: u32,
) -> *mut RustW2ScalarSoa {
    let n_u = n as usize;
    let mut px = Vec::with_capacity(n_u);
    let mut py = Vec::with_capacity(n_u);
    let mut vx = Vec::with_capacity(n_u);
    let mut vy = Vec::with_capacity(n_u);
    let mut life = Vec::with_capacity(n_u);
    let mut rng = if seed == 0 { 2463534242u32 } else { seed };
    for i in 0..n {
        rng = xorshift32(rng);
        px.push(unit_f32(rng) * 100.0);
        rng = xorshift32(rng);
        py.push(unit_f32(rng) * 100.0);
        rng = xorshift32(rng);
        vx.push((unit_f32(rng) - 0.5) * 40.0);
        rng = xorshift32(rng);
        vy.push((unit_f32(rng) - 0.5) * 40.0);
        rng = xorshift32(rng);
        let alive = should_survive(i, survival_pct, pattern, rng);
        life.push(if alive { 2.0 } else { 0.05 });
    }
    Box::into_raw(Box::new(RustW2ScalarSoa { px, py, vx, vy, life }))
}

#[no_mangle]
pub unsafe extern "C" fn rust_w2_scalar_soa_filter(w: *mut RustW2ScalarSoa) {
    let w = &mut *w;
    let dt = 0.25f32;
    let n = w.px.len();
    let mut write = 0usize;
    for read in 0..n {
        let npx = w.px[read] + w.vx[read] * dt;
        let npy = w.py[read] + w.vy[read] * dt;
        let nlife = w.life[read] - dt;
        if nlife > 0.0 {
            if write != read {
                w.vx[write] = w.vx[read];
                w.vy[write] = w.vy[read];
            }
            w.px[write] = npx;
            w.py[write] = npy;
            w.life[write] = nlife;
            write += 1;
        }
    }
    w.px.truncate(write);
    w.py.truncate(write);
    w.vx.truncate(write);
    w.vy.truncate(write);
    w.life.truncate(write);
}

#[no_mangle]
pub unsafe extern "C" fn rust_w2_scalar_soa_checksum(w: *const RustW2ScalarSoa) -> i32 {
    let w = &*w;
    let mut checksum = w.px.len() as i32;
    for i in 0..w.px.len() {
        checksum = fold_particle_checksum(checksum, w.px[i], w.py[i], w.vx[i], w.vy[i], w.life[i]);
    }
    checksum
}

#[no_mangle]
pub unsafe extern "C" fn rust_w2_scalar_soa_free(w: *mut RustW2ScalarSoa) {
    if !w.is_null() {
        drop(Box::from_raw(w));
    }
}

#[no_mangle]
pub extern "C" fn rust_w2_handle_soa_new(
    n: u32,
    survival_pct: u32,
    pattern: u32,
    seed: u32,
    record_probes: u32,
) -> *mut RustW2HandleSoa {
    let n_u = n as usize;
    let mut pos = Vec::with_capacity(n_u);
    let mut vel = Vec::with_capacity(n_u);
    let mut life = Vec::with_capacity(n_u);
    let mut slots = Vec::with_capacity(n_u);
    let mut dense_to_slot = Vec::with_capacity(n_u);
    let free_list = Vec::with_capacity(n_u);
    let mut probes = Vec::with_capacity(if record_probes != 0 { n_u } else { 0 });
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
        rng = xorshift32(rng);
        let alive = should_survive(i, survival_pct, pattern, rng);
        pos.push([px, py]);
        vel.push([vx, vy]);
        life.push(if alive { 2.0 } else { 0.05 });
        slots.push(SlotEntry { dense_idx: i, gen_id: 1, alive: true });
        dense_to_slot.push(i);
        if record_probes != 0 {
            probes.push((GenHandle { slot: i, gen_id: 1 }, alive));
        }
    }
    Box::into_raw(Box::new(RustW2HandleSoa {
        pos,
        vel,
        life,
        slots,
        dense_to_slot,
        free_list,
        probes,
    }))
}

#[no_mangle]
pub unsafe extern "C" fn rust_w2_handle_soa_filter(w: *mut RustW2HandleSoa) {
    let w = &mut *w;
    let dt = 0.25f32;
    let n = w.pos.len();
    let mut write = 0usize;
    for read in 0..n {
        let npx = w.pos[read][0] + w.vel[read][0] * dt;
        let npy = w.pos[read][1] + w.vel[read][1] * dt;
        let nlife = w.life[read] - dt;
        let slot_idx = w.dense_to_slot[read];
        if nlife > 0.0 {
            if write != read {
                w.vel[write] = w.vel[read];
                w.dense_to_slot[write] = slot_idx;
                w.slots[slot_idx as usize].dense_idx = write as u32;
            }
            w.pos[write] = [npx, npy];
            w.life[write] = nlife;
            write += 1;
        } else {
            let slot = &mut w.slots[slot_idx as usize];
            slot.alive = false;
            slot.gen_id = slot.gen_id.wrapping_add(1);
            w.free_list.push(slot_idx);
        }
    }
    w.pos.truncate(write);
    w.vel.truncate(write);
    w.life.truncate(write);
    w.dense_to_slot.truncate(write);
}

#[no_mangle]
pub unsafe extern "C" fn rust_w2_handle_soa_checksum_plain(w: *const RustW2HandleSoa) -> i32 {
    let w = &*w;
    let mut checksum = w.pos.len() as i32;
    for i in 0..w.pos.len() {
        checksum = fold_particle_checksum(
            checksum,
            w.pos[i][0],
            w.pos[i][1],
            w.vel[i][0],
            w.vel[i][1],
            w.life[i],
        );
    }
    checksum
}

#[no_mangle]
pub unsafe extern "C" fn rust_w2_handle_soa_checksum_handles(w: *const RustW2HandleSoa) -> i32 {
    let w = &*w;
    let mut checksum = rust_w2_handle_soa_checksum_plain(w);
    let mut live_ok = 0i32;
    let mut stale_ok = 0i32;
    for &(h, expected_alive) in &w.probes {
        let s = w.slots.get(h.slot as usize);
        let present = s.is_some_and(|e| e.alive && e.gen_id == h.gen_id);
        if expected_alive {
            if present {
                let d = w.slots[h.slot as usize].dense_idx as usize;
                let qx = (w.pos[d][0] * 16.0) as i32;
                live_ok = live_ok.wrapping_add(1);
                checksum = checksum.wrapping_mul(31).wrapping_add(qx);
            } else {
                checksum = checksum.wrapping_add(1000003);
            }
        } else if !present {
            stale_ok = stale_ok.wrapping_add(1);
        } else {
            checksum = checksum.wrapping_add(2000003);
        }
    }
    checksum.wrapping_mul(31).wrapping_add(live_ok).wrapping_mul(31).wrapping_add(stale_ok)
}

#[no_mangle]
pub unsafe extern "C" fn rust_w2_handle_soa_free(w: *mut RustW2HandleSoa) {
    if !w.is_null() {
        drop(Box::from_raw(w));
    }
}

// ============================================================================
// W4 · Split Order Policy (pre-generated decision kernel + legacy combined)
// ============================================================================

#[derive(Clone, Copy)]
struct Order {
    _id: u64,
    cents: i64,
}

#[derive(Clone, Copy)]
enum DecisionV03 {
    Insert,
    Unchanged,
    RejectNegative,
    ReviewConflict,
    RejectMalformed,
}

#[derive(Clone, Copy)]
struct OrderInput {
    id: u64,
    cents: i64,
    old_cents: i64,
    flags: u32,
}

pub struct RustW4Batch {
    rows: Vec<OrderInput>,
}

#[inline]
fn decide_v03(row: Order, flags: u32, old_cents: i64) -> DecisionV03 {
    if (flags & 2) != 0 {
        return DecisionV03::RejectMalformed;
    }
    if row.cents < 0 {
        return DecisionV03::RejectNegative;
    }
    let has_existing = (flags & 1) != 0;
    if !has_existing {
        DecisionV03::Insert
    } else if old_cents == row.cents {
        DecisionV03::Unchanged
    } else {
        DecisionV03::ReviewConflict
    }
}

#[no_mangle]
pub extern "C" fn rust_w4_generate(n: u32, skewed: u32, seed: u32) -> *mut RustW4Batch {
    let mut rows = Vec::with_capacity(n as usize);
    let mut rng = if seed == 0 { 2463534242u32 } else { seed };
    for i in 0..n {
        rng = xorshift32(rng);
        let bucket = rng % 100;
        rng = xorshift32(rng);
        let mag = ((rng & 16383) as i32) as i64;
        let mut cents = mag;
        let mut old_cents = 0i64;
        let flags;
        if skewed == 1 {
            if bucket < 70 {
                flags = 0;
            } else if bucket < 90 {
                flags = 1;
                old_cents = cents;
            } else if bucket < 94 {
                flags = 1;
                old_cents = cents + 25;
            } else if bucket < 98 {
                flags = 0;
                cents = -(mag + 1);
            } else {
                flags = 2;
            }
        } else if bucket < 30 {
            flags = 0;
        } else if bucket < 50 {
            flags = 1;
            old_cents = cents;
        } else if bucket < 70 {
            flags = 1;
            old_cents = cents + 25;
        } else if bucket < 90 {
            flags = 0;
            cents = -(mag + 1);
        } else {
            flags = 2;
        }
        rows.push(OrderInput { id: i as u64, cents, old_cents, flags });
    }
    Box::into_raw(Box::new(RustW4Batch { rows }))
}

#[no_mangle]
pub unsafe extern "C" fn rust_w4_decide_only(batch: *const RustW4Batch) -> i64 {
    let batch = &*batch;
    let mut inserted = 0i64;
    let mut unchanged = 0i64;
    let mut rejected = 0i64;
    let mut conflicts = 0i64;
    let mut malformed = 0i64;
    let mut total_cents = 0i64;
    let mut legacy_delta_cents = 0i64;

    for inp in &batch.rows {
        let row = Order { _id: inp.id, cents: inp.cents };
        match decide_v03(row, inp.flags, inp.old_cents) {
            DecisionV03::Insert => {
                inserted += 1;
                total_cents += row.cents;
            }
            DecisionV03::Unchanged => {
                unchanged += 1;
            }
            DecisionV03::RejectNegative => {
                rejected += 1;
            }
            DecisionV03::ReviewConflict => {
                conflicts += 1;
                legacy_delta_cents += inp.old_cents - row.cents;
            }
            DecisionV03::RejectMalformed => {
                malformed += 1;
            }
        }
    }

    inserted
        .wrapping_mul(3)
        .wrapping_add(unchanged.wrapping_mul(5))
        .wrapping_add(rejected.wrapping_mul(7))
        .wrapping_add(conflicts.wrapping_mul(11))
        .wrapping_add(malformed.wrapping_mul(13))
        .wrapping_add(total_cents)
        .wrapping_add(legacy_delta_cents.wrapping_mul(17))
}

#[no_mangle]
pub unsafe extern "C" fn rust_w4_free(batch: *mut RustW4Batch) {
    if !batch.is_null() {
        drop(Box::from_raw(batch));
    }
}

#[no_mangle]
pub extern "C" fn rust_w4_combined_legacy(n: u32, seed: u32) -> i64 {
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
        let flags = if (i & 1) == 1 { 1 } else { 0 };
        let old_cents = if (i & 3) == 3 { cents } else { cents + 25 };
        let row = Order { _id: i as u64, cents };
        match decide_v03(row, flags, old_cents) {
            DecisionV03::Insert => {
                inserted += 1;
                total_cents += row.cents;
            }
            DecisionV03::Unchanged => {
                unchanged += 1;
            }
            DecisionV03::RejectNegative => {
                rejected += 1;
            }
            DecisionV03::ReviewConflict => {
                conflicts += 1;
            }
            DecisionV03::RejectMalformed => {}
        }
    }

    inserted
        .wrapping_mul(3)
        .wrapping_add(unchanged.wrapping_mul(5))
        .wrapping_add(rejected.wrapping_mul(7))
        .wrapping_add(conflicts.wrapping_mul(11))
        .wrapping_add(total_cents)
}

// Match Slime's combined entry boundary. Each C trial calls one exported
// function that owns construction, update/filter, checksum and teardown.
macro_rules! combined_w3 {
    ($name:ident, $new:ident, $update:ident, $checksum:ident, $free:ident) => {
        #[no_mangle]
        pub extern "C" fn $name(n: u32, ticks: u32, seed: u32) -> i32 {
            let world = $new(n, seed);
            unsafe {
                $update(world, ticks);
                let checksum = $checksum(world);
                $free(world);
                checksum
            }
        }
    };
}

combined_w3!(rust_w3_aos_combined, rust_w3_aos_new, rust_w3_aos_update, rust_w3_aos_checksum, rust_w3_aos_free);
combined_w3!(rust_w3_vec_soa_combined, rust_w3_vec_soa_new, rust_w3_vec_soa_update, rust_w3_vec_soa_checksum, rust_w3_vec_soa_free);
combined_w3!(rust_w3_scalar_soa_combined, rust_w3_scalar_soa_new, rust_w3_scalar_soa_update, rust_w3_scalar_soa_checksum, rust_w3_scalar_soa_free);
combined_w3!(rust_w3_id_soa_combined, rust_w3_id_soa_new, rust_w3_id_soa_update, rust_w3_id_soa_checksum, rust_w3_id_soa_free);

macro_rules! combined_w2 {
    ($name:ident, $new:ident, $filter:ident, $checksum:ident, $free:ident) => {
        #[no_mangle]
        pub extern "C" fn $name(n: u32, pct: u32, pattern: u32, seed: u32) -> i32 {
            let world = $new(n, pct, pattern, seed);
            unsafe {
                $filter(world);
                let checksum = $checksum(world);
                $free(world);
                checksum
            }
        }
    };
}

combined_w2!(rust_w2_aos_combined, rust_w2_aos_new, rust_w2_aos_filter, rust_w2_aos_checksum, rust_w2_aos_free);
combined_w2!(rust_w2_scalar_soa_combined, rust_w2_scalar_soa_new, rust_w2_scalar_soa_filter, rust_w2_scalar_soa_checksum, rust_w2_scalar_soa_free);

#[no_mangle]
pub extern "C" fn rust_w2_handle_soa_combined(n: u32, pct: u32, pattern: u32, seed: u32) -> i32 {
    let world = rust_w2_handle_soa_new(n, pct, pattern, seed, 0);
    unsafe {
        rust_w2_handle_soa_filter(world);
        let checksum = rust_w2_handle_soa_checksum_plain(world);
        rust_w2_handle_soa_free(world);
        checksum
    }
}

// Verification exports are outside every timed phase. They expose the exact
// five f32 words per live row, preserving dense iteration order across layouts.
fn write_field_bits(rows: impl Iterator<Item = [f32; 5]>, out: *mut u32, capacity: u32) -> u32 {
    let mut written = 0usize;
    for row in rows {
        assert!(written + 5 <= capacity as usize);
        for value in row {
            unsafe { *out.add(written) = value.to_bits(); }
            written += 1;
        }
    }
    written as u32
}

#[no_mangle]
pub unsafe extern "C" fn rust_w3_aos_field_bits(w: *const RustW3Aos, out: *mut u32, capacity: u32) -> u32 {
    write_field_bits((*w).rows.iter().map(|p| [p.px, p.py, p.vx, p.vy, p.life]), out, capacity)
}

#[no_mangle]
pub unsafe extern "C" fn rust_w3_vec_soa_field_bits(w: *const RustW3VecSoa, out: *mut u32, capacity: u32) -> u32 {
    let w = &*w;
    write_field_bits((0..w.life.len()).map(|i| [w.pos[i][0], w.pos[i][1], w.vel[i][0], w.vel[i][1], w.life[i]]), out, capacity)
}

#[no_mangle]
pub unsafe extern "C" fn rust_w3_scalar_soa_field_bits(w: *const RustW3ScalarSoa, out: *mut u32, capacity: u32) -> u32 {
    let w = &*w;
    write_field_bits((0..w.life.len()).map(|i| [w.px[i], w.py[i], w.vx[i], w.vy[i], w.life[i]]), out, capacity)
}

#[no_mangle]
pub unsafe extern "C" fn rust_w3_id_soa_field_bits(w: *const RustW3IdSoa, out: *mut u32, capacity: u32) -> u32 {
    let w = &*w;
    assert_eq!(w.pos.len(), w.dense_to_slot.len());
    assert_eq!(w.pos.len(), w.slots.len());
    for (dense, &slot_index) in w.dense_to_slot.iter().enumerate() {
        // W3 never removes or reorders particles: each original ID must still
        // resolve to the same dense row after reset and every update.
        assert_eq!(slot_index as usize, dense);
        let slot = &w.slots[slot_index as usize];
        assert!(slot.alive);
        assert_eq!(slot.gen_id, 1);
        assert_eq!(slot.dense_idx as usize, dense);
    }
    write_field_bits((0..w.life.len()).map(|i| [w.pos[i][0], w.pos[i][1], w.vel[i][0], w.vel[i][1], w.life[i]]), out, capacity)
}

#[no_mangle]
pub unsafe extern "C" fn rust_w2_aos_field_bits(w: *const RustW2Aos, out: *mut u32, capacity: u32) -> u32 {
    write_field_bits((*w).rows.iter().map(|p| [p.px, p.py, p.vx, p.vy, p.life]), out, capacity)
}

#[no_mangle]
pub unsafe extern "C" fn rust_w2_scalar_soa_field_bits(w: *const RustW2ScalarSoa, out: *mut u32, capacity: u32) -> u32 {
    let w = &*w;
    write_field_bits((0..w.life.len()).map(|i| [w.px[i], w.py[i], w.vx[i], w.vy[i], w.life[i]]), out, capacity)
}

#[no_mangle]
pub unsafe extern "C" fn rust_w2_handle_soa_field_bits(w: *const RustW2HandleSoa, out: *mut u32, capacity: u32) -> u32 {
    let w = &*w;
    write_field_bits((0..w.life.len()).map(|i| [w.pos[i][0], w.pos[i][1], w.vel[i][0], w.vel[i][1], w.life[i]]), out, capacity)
}

#[no_mangle]
pub unsafe extern "C" fn rust_w2_handle_soa_probe_bits(w: *const RustW2HandleSoa, out: *mut u32, capacity: u32) -> u32 {
    let w = &*w;
    assert!(capacity as usize >= w.probes.len() * 7);
    let words = std::slice::from_raw_parts_mut(out, capacity as usize);
    for (i, &(handle, expected_alive)) in w.probes.iter().enumerate() {
        let base = i * 7;
        words[base] = u32::from(expected_alive);
        let slot = &w.slots[handle.slot as usize];
        let present = slot.alive && slot.gen_id == handle.gen_id;
        words[base + 1] = u32::from(present);
        if present {
            let row = slot.dense_idx as usize;
            words[base + 2] = w.pos[row][0].to_bits();
            words[base + 3] = w.pos[row][1].to_bits();
            words[base + 4] = w.vel[row][0].to_bits();
            words[base + 5] = w.vel[row][1].to_bits();
            words[base + 6] = w.life[row].to_bits();
        } else {
            words[base + 2..base + 7].fill(0);
        }
    }
    (w.probes.len() * 7) as u32
}

#[repr(C)]
pub struct W4Slice<T> {
    data: *const T,
    len: usize,
}

#[repr(C)]
#[derive(Default)]
pub struct W4Parsed {
    inserted: i64,
    unchanged: i64,
    rejected: i64,
    conflicts: i64,
    parse_errors: i64,
    overflow_flags: i64,
    total_cents: i64,
    legacy_delta_cents: i64,
    record_num: u64,
    byte_start: u64,
    byte_end: u64,
    field: u64,
    kind: u64,
}

struct CsvError {
    range: std::ops::Range<usize>,
    field: u64,
    kind: u64,
}

fn magnitude(bytes: &[u8], start: usize, field: u64, limit: u64) -> Result<u64, CsvError> {
    let range = start..start + bytes.len();
    if bytes.is_empty() {
        return Err(CsvError { range, field, kind: 1 });
    }
    let mut value = 0u64;
    for (i, &byte) in bytes.iter().enumerate() {
        if !byte.is_ascii_digit() {
            return Err(CsvError { range: start+i..start+i+1, field, kind: 4 });
        }
        let digit = u64::from(byte - b'0');
        if value > (limit - digit) / 10 {
            return Err(CsvError { range, field, kind: 5 });
        }
        value = value * 10 + digit;
    }
    Ok(value)
}

fn parse_order(line: &[u8]) -> Result<Order, CsvError> {
    let record_error = |kind, start| CsvError { range: start..line.len(), field: 0, kind };
    if line.is_empty() {
        return Err(record_error(1, 0));
    }
    if line.len() > 64 {
        return Err(record_error(6, 0));
    }
    let mut commas = line.iter().enumerate().filter(|(_, byte)| **byte == b',');
    let (comma, _) = commas.next().ok_or_else(|| record_error(2, 0))?;
    if let Some((second, _)) = commas.next() {
        return Err(record_error(3, second));
    }
    let id = magnitude(&line[..comma], 0, 1, u64::MAX)?;
    let amount = &line[comma + 1..];
    let cents = if let Some(digits) = amount.strip_prefix(b"-") {
        if digits.is_empty() {
            return Err(CsvError { range: comma + 1..line.len(), field: 2, kind: 4 });
        }
        let value = magnitude(digits, comma + 2, 2, i64::MIN.unsigned_abs())?;
        (value as i64).wrapping_neg()
    } else {
        magnitude(amount, comma + 1, 2, i64::MAX as u64)? as i64
    };
    Ok(Order { _id: id, cents })
}

fn accumulate(sum: &mut i64, value: i64, flags: &mut i64, bit: i64) {
    if *flags & bit == 0 {
        match sum.checked_add(value) {
            Some(next) => *sum = next,
            None => *flags |= bit,
        }
    }
}

/// # Safety
/// Both slices must be valid, aligned and readable for the duration of the call.
#[no_mangle]
pub unsafe extern "C" fn rust_w4_parse_and_decide(
    bytes: W4Slice<u8>,
    prior: W4Slice<i64>,
) -> W4Parsed {
    let bytes = std::slice::from_raw_parts(bytes.data, bytes.len);
    let prior = std::slice::from_raw_parts(prior.data, prior.len);
    let mut out = W4Parsed::default();
    let mut start = 0;
    for (index, raw) in bytes.split_inclusive(|&b| b == b'\n').enumerate() {
        let line = raw.strip_suffix(b"\r\n").or_else(|| raw.strip_suffix(b"\n")).unwrap_or(raw);
        match parse_order(line) {
            Ok(row) => {
                let old = if row._id < prior.len() as u64 {
                    prior[row._id as usize]
                } else {
                    -1
                };
                let cents = row.cents;
                match decide_v03(row, u32::from(old >= 0), old) {
                    DecisionV03::Insert => {
                        out.inserted += 1;
                        accumulate(&mut out.total_cents, cents, &mut out.overflow_flags, 1);
                    }
                    DecisionV03::Unchanged => out.unchanged += 1,
                    DecisionV03::RejectNegative => out.rejected += 1,
                    DecisionV03::ReviewConflict => {
                        out.conflicts += 1;
                        accumulate(&mut out.legacy_delta_cents, old - cents, &mut out.overflow_flags, 2);
                    }
                    DecisionV03::RejectMalformed => out.parse_errors += 1,
                }
            }
            Err(err) => {
                out.parse_errors += 1;
                if out.record_num == 0 {
                    out.record_num = index as u64 + 1;
                    out.byte_start = (start + err.range.start) as u64;
                    out.byte_end = (start + err.range.end) as u64;
                    out.field = err.field;
                    out.kind = err.kind;
                }
            }
        }
        start += raw.len();
    }
    out
}
