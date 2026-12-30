//! Matched idiomatic Rust implementations for V02 / A33 60-kernel suite.
//! Compiled twice with zero nerfs:
//!   1. `-C opt-level=3 -C overflow-checks=on`  (symbol prefix `r_k` or `ro_k`)
//!   2. `-C opt-level=3 -C overflow-checks=off` (symbol prefix `rr_k`)
//! Uses exact same arithmetic/overflow semantics as `kernels.slime`.

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SlimeSliceF32 {
    pub ptr: *const f32,
    pub len: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SlimeSliceF32Mut {
    pub ptr: *mut f32,
    pub len: u64,
}

#[derive(Clone, Copy)]
struct Body {
    x: f64, y: f64, z: f64,
    vx: f64, vy: f64, vz: f64,
    m: f64,
}

#[derive(Clone, Copy)]
struct Particle { px: f32, py: f32, vx: f32, vy: f32, life: f32 }

#[derive(Clone, Copy)]
struct PrivPaddedA { flag0: bool, val0: i64, flag1: bool, tag: i32 }

#[derive(Clone, Copy)]
struct PrivPaddedB { a: bool, b: u64, c: bool, d: u32, e: bool, f: u64 }

#[inline]
fn xs64(mut s: u64) -> u64 {
    if s == 0 { s = 88172645463325252; }
    s ^= s.wrapping_shl(13);
    s ^= s.wrapping_shr(7);
    s ^= s.wrapping_shl(17);
    s
}

#[inline]
fn xs32(mut s: u32) -> u32 {
    if s == 0 { s = 2463534242; }
    s ^= s.wrapping_shl(13);
    s ^= s.wrapping_shr(17);
    s ^= s.wrapping_shl(5);
    s
}

#[inline] fn u32_unit(s: u32) -> f32 { ((s & 65535) as f32) * (1.0f32 / 65536.0f32) }
#[inline] fn u64_unit(s: u64) -> f64 { ((s & 1048575) as f64) * (1.0f64 / 1048576.0f64) }
#[inline] fn pkg_clamp_i32(x: i32, lo: i32, hi: i32) -> i32 { if x < lo { lo } else if x > hi { hi } else { x } }
#[inline] fn pkg_clamp_f32(x: f32, lo: f32, hi: f32) -> f32 { if x < lo { lo } else if x > hi { hi } else { x } }
#[inline] fn pkg_softclip_f32(x: f32) -> f32 { let c = pkg_clamp_f32(x, -1.0, 1.0); c - (c * c * c) / 3.0 }
#[inline] fn pkg_pure_mix(a: u64, b: u64) -> u64 {
    let mut x = a.wrapping_add(b.wrapping_mul(2654435761));
    x ^= x.wrapping_shr(16);
    x = x.wrapping_mul(2246822507);
    x ^ x.wrapping_shr(13)
}
#[inline] fn pkg_diamond_weight(x: i64) -> i64 {
    if x < 10 { x.wrapping_mul(3).wrapping_add(1) }
    else if x < 100 { x.wrapping_mul(2).wrapping_add(7) }
    else { x.wrapping_add(50) }
}
#[inline] fn pkg_tax_bracket(cents: i64) -> i64 {
    if cents <= 1000 { cents / 10 }
    else if cents <= 5000 { 100i64.wrapping_add((cents - 1000) / 5) }
    else { 900i64.wrapping_add((cents - 5000) / 3) }
}
#[inline] fn pkg_leaky_i32(x: i32) -> i32 { if x > 0 { x } else { x / 4 } }
#[inline] fn pkg_abs_f32(x: f32) -> f32 { if x < 0.0 { -x } else { x } }
#[inline] fn pkg_sat_mix_u32(a: u32, b: u32) -> u32 { let s = a.wrapping_add(b); if s < a { u32::MAX } else { s } }
#[inline] fn pkg_horner_f64(x: f64) -> f64 { (((x * 0.25 + 0.5) * x - 0.125) * x + 1.0) * x + 0.75 }
#[inline] fn pkg_tonemap_f32(x: f32) -> f32 { let p = pkg_clamp_f32(x, 0.0, 100.0); p / (1.0 + p) }

macro_rules! pair_step {
    ($a:expr, $b:expr, $dt:expr) => {{
        let dx = $a.x - $b.x;
        let dy = $a.y - $b.y;
        let dz = $a.z - $b.z;
        let d2 = dx * dx + dy * dy + dz * dz + 0.0001f64;
        let mag = $dt / (d2 * d2.sqrt());
        $a.vx -= dx * $b.m * mag;
        $a.vy -= dy * $b.m * mag;
        $a.vz -= dz * $b.m * mag;
        $b.vx += dx * $a.m * mag;
        $b.vy += dy * $a.m * mag;
        $b.vz += dz * $a.m * mag;
    }};
}

// Family 1
#[no_mangle] pub extern "C" fn PREFIX_k01_planets_nbody(n: u64, seed: u64) -> i64 {
    let mut b0 = Body { x: 0.0, y: 0.0, z: 0.0, vx: 0.0, vy: 0.0, vz: 0.0, m: 39.4784176 };
    let mut b1 = Body { x: 4.8414314, y: -1.1603200, z: -0.1036220, vx: 0.606326, vy: 2.811986, vz: -0.025218, m: 0.03769 };
    let mut b2 = Body { x: 8.3433667, y: 4.1247985, z: -0.4035234, vx: -1.010774, vy: 1.825662, vz: 0.008415, m: 0.01128 };
    let mut b3 = Body { x: 12.8943695, y: -15.1111514, z: -0.2233075, vx: 1.082791, vy: 0.868713, vz: -0.010832, m: 0.00172 };
    let mut b4 = Body { x: 15.3796971, y: -25.9193146, z: 0.1792587, vx: 0.979090, vy: 0.594698, vz: -0.034755, m: 0.00203 };
    let dt = 0.01f64 + ((seed & 7) as f64) * 0.0001f64;
    for _ in 0..n {
        pair_step!(b0, b1, dt); pair_step!(b0, b2, dt); pair_step!(b0, b3, dt); pair_step!(b0, b4, dt);
        pair_step!(b1, b2, dt); pair_step!(b1, b3, dt); pair_step!(b1, b4, dt);
        pair_step!(b2, b3, dt); pair_step!(b2, b4, dt); pair_step!(b3, b4, dt);
        b0.x += dt * b0.vx; b0.y += dt * b0.vy; b0.z += dt * b0.vz;
        b1.x += dt * b1.vx; b1.y += dt * b1.vy; b1.z += dt * b1.vz;
        b2.x += dt * b2.vx; b2.y += dt * b2.vy; b2.z += dt * b2.vz;
        b3.x += dt * b3.vx; b3.y += dt * b3.vy; b3.z += dt * b3.vz;
        b4.x += dt * b4.vx; b4.y += dt * b4.vy; b4.z += dt * b4.vz;
    }
    ((b0.x + b1.x + b2.y + b3.z + b4.vx) * 1000000.0f64) as i64
}
#[no_mangle] pub extern "C" fn PREFIX_k02_planets_soa(n: u64, seed: u64) -> i64 {
    let mut x = 1.5f64 + ((seed & 15) as f64) * 0.1f64;
    let mut y = -2.0f64; let mut vx = 0.25f64; let mut vy = 0.75f64; let dt = 0.005f64;
    for _ in 0..n {
        let r2 = x * x + y * y + 0.01f64;
        let inv = 1.0f64 / (r2 * r2.sqrt());
        vx -= x * inv * dt; vy -= y * inv * dt; x += vx * dt; y += vy * dt;
    }
    ((x + y + vx - vy) * 1000000.0f64) as i64
}
#[no_mangle] pub extern "C" fn PREFIX_k03_particle_step(n: u64, seed: u64) -> i64 {
    let mut p = Particle { px: u32_unit((seed & 0xFFFF_FFFF) as u32) * 100.0, py: 50.0, vx: 12.5, vy: -3.25, life: 100.0 };
    let dt = 0.016f32;
    for _ in 0..n {
        p.vy -= 9.81 * dt; p.px += p.vx * dt; p.py += p.vy * dt;
        if p.px < 0.0 { p.px = -p.px; p.vx = -p.vx; }
        if p.px > 1000.0 { p.px = 2000.0 - p.px; p.vx = -p.vx; }
        if p.py < 0.0 { p.py = -p.py; p.vy = -p.vy; }
        if p.py > 1000.0 { p.py = 2000.0 - p.py; p.vy = -p.vy; }
        p.life -= 0.001;
    }
    (((p.px + p.py + p.vx + p.vy + p.life) * 1024.0) as i32) as i64
}
#[no_mangle] pub extern "C" fn PREFIX_k04_particle_bounce(n: u64, seed: u64) -> i64 {
    let mut px = 10.0f32 + ((seed & 31) as f32); let mut vx = 17.0f32;
    for _ in 0..n {
        px += vx * 0.02;
        if px > 100.0 { px = 200.0 - px; vx = -vx * 0.99; }
        if px < 0.0 { px = -px; vx = -vx * 0.99; }
    }
    (((px + vx) * 10000.0) as i32) as i64
}
#[no_mangle] pub extern "C" fn PREFIX_k05_particle_drag(n: u64, seed: u64) -> i64 {
    let mut vx = 100.0f32 + ((seed & 63) as f32); let mut vy = 50.0f32; let mut px = 0.0f32; let mut py = 0.0f32;
    for _ in 0..n { vx = vx * 0.9999 - 0.001; vy = vy * 0.9999 - 0.002; px += vx * 0.01; py += vy * 0.01; }
    (((px + py) * 100.0) as i32) as i64
}
#[no_mangle] pub extern "C" fn PREFIX_k06_spring_hooke(n: u64, seed: u64) -> i64 {
    let mut x = 1.0f64 + ((seed & 7) as f64) * 0.25f64; let mut v = 0.0f64; let dt = 0.001f64;
    for _ in 0..n { let a = -4.0 * x - 0.1 * v; v += a * dt; x += v * dt; }
    ((x * 1000000.0) + (v * 10000.0)) as i64
}
#[no_mangle] pub extern "C" fn PREFIX_k07_verlet_step(n: u64, seed: u64) -> i64 {
    let mut x = 1.0f64 + ((seed & 3) as f64) * 0.5f64; let mut prev = x - 0.001f64;
    for _ in 0..n { let a = -x * 2.0; let next = 2.0 * x - prev + a * 0.000001; prev = x; x = next; }
    (x * 10000000.0) as i64
}
#[no_mangle] pub extern "C" fn PREFIX_k08_kepler_iter(n: u64, seed: u64) -> i64 {
    let m = 0.5f64 + ((seed & 15) as f64) * 0.05f64; let ecc = 0.2f64; let mut e = m;
    for _ in 0..n { let f = e - ecc * e * 0.5 - m; let fp = 1.0 - ecc * e; e -= f / (fp + 1.0); e = e * 0.99999 + m * 0.00001; }
    (e * 1000000000.0) as i64
}
#[no_mangle] pub extern "C" fn PREFIX_k09_gravity_pot(n: u64, seed: u64) -> i64 {
    let mut acc = 0.0f64; let mut s = seed ^ 99112233;
    for _ in 0..n { s = xs64(s); let dx = u64_unit(s) + 0.5; s = xs64(s); let dy = u64_unit(s) + 0.5; acc += 1.0 / (dx * dx + dy * dy).sqrt(); }
    (acc * 1000.0) as i64
}
#[no_mangle] pub extern "C" fn PREFIX_k10_momentum_sum(n: u64, seed: u64) -> i64 {
    let mut px = 0.0f64; let mut py = 0.0f64; let mut s = seed ^ 42;
    for _ in 0..n {
        s = xs64(s); let m = u64_unit(s) + 0.1;
        let vx = u64_unit(s.wrapping_shr(11)) - 0.5;
        let vy = u64_unit(s.wrapping_shr(23)) - 0.5;
        px += m * vx; py += m * vy;
    }
    ((px + py) * 10000.0) as i64
}

// Family 2 — exact checked arithmetic matching Slime
#[no_mangle] pub extern "C" fn PREFIX_k11_sum_u64_checked(n: u64, seed: u64) -> i64 {
    let mut i = 0u64; let mut acc = seed & 255;
    while i < n { i += 1; acc += 1; }
    (acc & 0x7FFF_FFFF_FFFF_FFFF) as i64
}
#[no_mangle] pub extern "C" fn PREFIX_k12_sum_step3_u64(n: u64, seed: u64) -> i64 {
    let mut i = 0u64; let mut acc = seed & 255;
    while i < n { i += 1; acc += 3; }
    (acc & 0x7FFF_FFFF_FFFF_FFFF) as i64
}
#[no_mangle] pub extern "C" fn PREFIX_k13_affine_loop_u64(n: u64, seed: u64) -> i64 {
    let mut i = 0u64; let mut a = seed & 15; let mut b = (seed.wrapping_shr(4)) & 15;
    while i < n { i += 1; a += 7; b += 11; }
    (a.wrapping_add(b) & 0x7FFF_FFFF_FFFF_FFFF) as i64
}
#[no_mangle] pub extern "C" fn PREFIX_k14_tri_sum_u64(n: u64, seed: u64) -> i64 {
    let mut i = 0u64; let mut acc = seed & 7;
    while i < n { acc = acc.wrapping_add(i); i += 1; }
    (acc & 0x7FFF_FFFF_FFFF_FFFF) as i64
}
#[no_mangle] pub extern "C" fn PREFIX_k15_collatz_steps(n: u64, seed: u64) -> i64 {
    let mut total = 0u64; let lim = n.max(1);
    for k in 1..lim {
        let mut v = k.wrapping_add(seed & 127); if v == 0 { v = 1; }
        let mut steps = 0u64;
        while v > 1 { if (v & 1) == 0 { v /= 2; } else { v = v.wrapping_mul(3).wrapping_add(1); } steps = steps.wrapping_add(1); }
        total = total.wrapping_add(steps);
    }
    (total & 0x7FFF_FFFF_FFFF_FFFF) as i64
}
#[no_mangle] pub extern "C" fn PREFIX_k16_gcd_euclid(n: u64, seed: u64) -> i64 {
    let mut acc = 0u64; let mut s = seed ^ 12345;
    for _ in 0..n {
        s = xs64(s);
        let mut a = (s & 1048575) + 1;
        let mut b = ((s.wrapping_shr(20)) & 1048575) + 1;
        while b != 0 { let t = a % b; a = b; b = t; }
        acc = acc.wrapping_add(a);
    }
    (acc & 0x7FFF_FFFF_FFFF_FFFF) as i64
}
#[no_mangle] pub extern "C" fn PREFIX_k17_fib_checked_u64(n: u64, seed: u64) -> i64 {
    let mut acc = 0u64;
    for k in 0..n {
        let mut a = 0u64; let mut b = 1u64; let it = ((k.wrapping_add(seed)) & 31) + 1;
        let mut j = 0u64;
        while j < it { let c = a.wrapping_add(b); a = b; b = c; j += 1; }
        acc = acc.wrapping_add(a);
    }
    (acc & 0x7FFF_FFFF_FFFF_FFFF) as i64
}
#[no_mangle] pub extern "C" fn PREFIX_k18_prefix_acc_u64(n: u64, seed: u64) -> i64 {
    let mut i = 0u64; let mut acc = seed & 31; let mut acc2 = 0u64;
    while i < n { i += 1; acc += 5; acc2 = acc2.wrapping_add(acc); }
    (acc2 & 0x7FFF_FFFF_FFFF_FFFF) as i64
}
#[no_mangle] pub extern "C" fn PREFIX_k19_stride_sum_u64(n: u64, seed: u64) -> i64 {
    let mut i = 0u64; let mut acc = seed & 15;
    while i < n { i += 1; acc += 17; }
    (acc & 0x7FFF_FFFF_FFFF_FFFF) as i64
}
#[no_mangle] pub extern "C" fn PREFIX_k20_countdown_u64(n: u64, seed: u64) -> i64 {
    let mut i = n; let mut acc = seed & 63;
    while i > 0 { i -= 1; acc = acc.wrapping_add(i & 255); }
    (acc & 0x7FFF_FFFF_FFFF_FFFF) as i64
}

// Family 3 — safe slices matching Slime's bounds-checked slice semantics
unsafe fn mut_slice<'a>(s: SlimeSliceF32Mut) -> &'a mut [f32] {
    std::slice::from_raw_parts_mut(s.ptr, s.len as usize)
}
unsafe fn ref_slice<'a>(s: SlimeSliceF32) -> &'a [f32] {
    std::slice::from_raw_parts(s.ptr, s.len as usize)
}

#[no_mangle] pub unsafe extern "C" fn PREFIX_k21_saxpy_f32(out: SlimeSliceF32Mut, a: SlimeSliceF32, b: SlimeSliceF32) -> i64 {
    let (out, a, b) = (mut_slice(out), ref_slice(a), ref_slice(b));
    let len = out.len();
    let mut i = 0usize;
    while i < len { out[i] = a[i] * 2.5 + b[i]; i += 1; }
    ((out[0] * 1000.0 + out[len - 1] * 1000.0) as i32) as i64
}
#[no_mangle] pub unsafe extern "C" fn PREFIX_k22_dot_f32(_out: SlimeSliceF32Mut, a: SlimeSliceF32, b: SlimeSliceF32) -> i64 {
    let (a, b) = (ref_slice(a), ref_slice(b));
    let len = a.len(); let mut acc = 0.0f32; let mut i = 0usize;
    while i < len { acc += a[i] * b[i]; i += 1; }
    ((acc * 100.0) as i32) as i64
}
#[no_mangle] pub unsafe extern "C" fn PREFIX_k23_axpby_f32(out: SlimeSliceF32Mut, a: SlimeSliceF32, b: SlimeSliceF32) -> i64 {
    let (out, a, b) = (mut_slice(out), ref_slice(a), ref_slice(b));
    let len = out.len(); let mut i = 0usize;
    while i < len { out[i] = a[i] * 0.75 + b[i] * 0.25; i += 1; }
    ((out[0] * 1000.0 + out[len - 1] * 1000.0) as i32) as i64
}
#[no_mangle] pub unsafe extern "C" fn PREFIX_k24_vscale_add_f32(out: SlimeSliceF32Mut, a: SlimeSliceF32, b: SlimeSliceF32) -> i64 {
    let (out, a, b) = (mut_slice(out), ref_slice(a), ref_slice(b));
    let len = out.len(); let mut i = 0usize; let mut acc = 0.0f32;
    while i < len { let v = (a[i] + b[i]) * 1.125; out[i] = v; acc += v; i += 1; }
    ((acc * 100.0) as i32) as i64
}
#[no_mangle] pub unsafe extern "C" fn PREFIX_k25_lerp_buf_f32(out: SlimeSliceF32Mut, a: SlimeSliceF32, b: SlimeSliceF32) -> i64 {
    let (out, a, b) = (mut_slice(out), ref_slice(a), ref_slice(b));
    let len = out.len(); let mut i = 0usize;
    while i < len { out[i] = a[i] + (b[i] - a[i]) * 0.375; i += 1; }
    ((out[len / 2] * 10000.0) as i32) as i64
}
#[no_mangle] pub unsafe extern "C" fn PREFIX_k26_clamp_buf_f32(out: SlimeSliceF32Mut, a: SlimeSliceF32, b: SlimeSliceF32) -> i64 {
    let (out, a, b) = (mut_slice(out), ref_slice(a), ref_slice(b));
    let len = out.len(); let mut i = 0usize;
    while i < len { out[i] = pkg_clamp_f32(a[i] - b[i], -1.0, 1.0); i += 1; }
    ((out[0] * 10000.0 + out[len - 1] * 10000.0) as i32) as i64
}
#[no_mangle] pub unsafe extern "C" fn PREFIX_k27_absdiff_sum_f32(_out: SlimeSliceF32Mut, a: SlimeSliceF32, b: SlimeSliceF32) -> i64 {
    let (a, b) = (ref_slice(a), ref_slice(b));
    let len = a.len(); let mut acc = 0.0f32; let mut i = 0usize;
    while i < len { acc += pkg_abs_f32(a[i] - b[i]); i += 1; }
    ((acc * 100.0) as i32) as i64
}
#[no_mangle] pub unsafe extern "C" fn PREFIX_k28_stencil3_f32(out: SlimeSliceF32Mut, a: SlimeSliceF32, _b: SlimeSliceF32) -> i64 {
    let (out, a) = (mut_slice(out), ref_slice(a));
    let len = out.len(); if len < 3 { return 0; }
    let lim = len - 1; let mut i = 1usize;
    while i < lim { out[i] = a[i - 1] * 0.25 + a[i] * 0.5 + a[i + 1] * 0.25; i += 1; }
    ((out[len / 2] * 10000.0) as i32) as i64
}
#[no_mangle] pub unsafe extern "C" fn PREFIX_k29_fma_chain_f32(out: SlimeSliceF32Mut, a: SlimeSliceF32, b: SlimeSliceF32) -> i64 {
    let (out, a, b) = (mut_slice(out), ref_slice(a), ref_slice(b));
    let len = out.len(); let mut i = 0usize;
    while i < len { let x = a[i]; let y = b[i]; out[i] = x * y + x * 0.5 - y * 0.25; i += 1; }
    ((out[len - 1] * 10000.0) as i32) as i64
}
#[no_mangle] pub unsafe extern "C" fn PREFIX_k30_norm_sq_f32(_out: SlimeSliceF32Mut, a: SlimeSliceF32, b: SlimeSliceF32) -> i64 {
    let (a, b) = (ref_slice(a), ref_slice(b));
    let len = a.len(); let mut acc = 0.0f32; let mut i = 0usize;
    while i < len { let d = a[i] - b[i]; acc += d * d; i += 1; }
    ((acc * 100.0) as i32) as i64
}

// Family 4
#[no_mangle] pub extern "C" fn PREFIX_k31_inv_pure_mul(n: u64, seed: u64) -> i64 {
    let mut acc = 0u64; let mut i = 0u64;
    while i < n { let k = pkg_pure_mix(seed, 997); acc = acc.wrapping_add(i.wrapping_mul(k)); i += 1; }
    (acc & 0x7FFF_FFFF_FFFF_FFFF) as i64
}
#[no_mangle] pub extern "C" fn PREFIX_k32_diamond_clamp_i32(n: u64, seed: u64) -> i64 {
    let mut acc = 0i64; let mut s = (seed & 0xFFFF_FFFF) as u32; let mut i = 0u64;
    while i < n { s = xs32(s); let x = ((s & 511) as i32) - 256; acc = acc.wrapping_add(pkg_clamp_i32(x, -100, 100) as i64); i += 1; }
    acc
}
#[no_mangle] pub extern "C" fn PREFIX_k33_leaky_relu_i32(n: u64, seed: u64) -> i64 {
    let mut acc = 0i64; let mut s = (seed & 0xFFFF_FFFF) as u32; let mut i = 0u64;
    while i < n { s = xs32(s); let x = ((s & 1023) as i32) - 512; acc = acc.wrapping_add(pkg_leaky_i32(x) as i64); i += 1; }
    acc
}
#[no_mangle] pub extern "C" fn PREFIX_k34_smooth_poly_f32(n: u64, seed: u64) -> i64 {
    let mut acc = 0.0f32; let mut s = (seed & 0xFFFF_FFFF) as u32; let mut i = 0u64;
    while i < n { s = xs32(s); let t = pkg_clamp_f32(u32_unit(s) * 1.5 - 0.25, 0.0, 1.0); acc += t * t * (3.0 - 2.0 * t); i += 1; }
    ((acc * 100.0) as i32) as i64
}
#[no_mangle] pub extern "C" fn PREFIX_k35_branch_weight_i64(n: u64, seed: u64) -> i64 {
    let mut acc = 0i64; let mut i = 0u64;
    while i < n { let x = (i.wrapping_add(seed) & 255) as i64; acc = acc.wrapping_add(pkg_diamond_weight(x)); i += 1; }
    acc
}
#[no_mangle] pub extern "C" fn PREFIX_k36_piecewise_tax_i64(n: u64, seed: u64) -> i64 {
    let mut acc = 0i64; let mut i = 0u64;
    while i < n { let cents = (i.wrapping_mul(37).wrapping_add(seed) & 16383) as i64; acc = acc.wrapping_add(pkg_tax_bracket(cents)); i += 1; }
    acc
}
#[no_mangle] pub extern "C" fn PREFIX_k37_color_tonemap_f32(n: u64, seed: u64) -> i64 {
    let mut acc = 0.0f32; let mut s = (seed & 0xFFFF_FFFF) as u32; let mut i = 0u64;
    while i < n { s = xs32(s); acc += pkg_tonemap_f32(u32_unit(s) * 8.0); i += 1; }
    ((acc * 100.0) as i32) as i64
}
#[no_mangle] pub extern "C" fn PREFIX_k38_saturating_mix_u32(n: u64, seed: u64) -> i64 {
    let mut acc = 0u32; let mut i = 0u64; let base = (seed & 0xFFFF_FFFF) as u32;
    while i < n { acc = pkg_sat_mix_u32(acc.wrapping_shr(1), base.wrapping_add(i as u32)); i += 1; }
    acc as i64
}
#[no_mangle] pub extern "C" fn PREFIX_k39_hash_round_u64(n: u64, seed: u64) -> i64 {
    let mut h = seed; let mut i = 0u64;
    while i < n { h = pkg_pure_mix(h, i); i += 1; }
    (h & 0x7FFF_FFFF_FFFF_FFFF) as i64
}
#[no_mangle] pub extern "C" fn PREFIX_k40_poly_horner_f64(n: u64, seed: u64) -> i64 {
    let mut acc = 0.0f64; let mut i = 0u64; let off = ((seed & 15) as f64) * 0.01f64;
    while i < n { let x = ((i & 127) as f64) * 0.0078125f64 + off; acc += pkg_horner_f64(x); i += 1; }
    (acc * 1000.0f64) as i64
}

// Family 5
#[no_mangle] pub extern "C" fn PREFIX_k41_onepole_lp_f32(n: u64, seed: u64) -> i64 {
    let mut y = 0.0f32; let mut s = (seed & 0xFFFF_FFFF) as u32; let mut i = 0u64;
    while i < n { s = xs32(s); let x = u32_unit(s) * 2.0 - 1.0; y += (x - y) * 0.125; i += 1; }
    ((y * 1000000.0) as i32) as i64
}
#[no_mangle] pub extern "C" fn PREFIX_k42_biquad_f32(n: u64, seed: u64) -> i64 {
    let (mut x1, mut x2, mut y1, mut y2) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    let mut s = (seed & 0xFFFF_FFFF) as u32; let mut i = 0u64;
    while i < n {
        s = xs32(s); let x0 = u32_unit(s) * 2.0 - 1.0;
        let y0 = 0.2 * x0 + 0.4 * x1 + 0.2 * x2 + 0.3 * y1 - 0.1 * y2;
        x2 = x1; x1 = x0; y2 = y1; y1 = y0; i += 1;
    }
    ((y1 * 1000000.0) as i32) as i64
}
#[no_mangle] pub extern "C" fn PREFIX_k43_softclip_f32(n: u64, seed: u64) -> i64 {
    let mut acc = 0.0f32; let mut s = (seed & 0xFFFF_FFFF) as u32; let mut i = 0u64;
    while i < n { s = xs32(s); acc += pkg_softclip_f32(u32_unit(s) * 3.0 - 1.5); i += 1; }
    ((acc * 1000.0) as i32) as i64
}
#[no_mangle] pub extern "C" fn PREFIX_k44_gain_ramp_f32(n: u64, seed: u64) -> i64 {
    let mut gain = 0.0f32; let step = if n == 0 { 0.0 } else { 1.0 / (n as f32) };
    let mut acc = 0.0f32; let mut s = (seed & 0xFFFF_FFFF) as u32; let mut i = 0u64;
    while i < n { s = xs32(s); acc += (u32_unit(s) - 0.5) * gain; gain += step; i += 1; }
    ((acc * 1000.0) as i32) as i64
}
#[no_mangle] pub extern "C" fn PREFIX_k45_pan_mix_f32(n: u64, seed: u64) -> i64 {
    let mut l_acc = 0.0f32; let mut r_acc = 0.0f32; let mut s = (seed & 0xFFFF_FFFF) as u32; let mut i = 0u64;
    while i < n { s = xs32(s); let x = u32_unit(s) * 2.0 - 1.0; l_acc += x * 0.70710678; r_acc += x * 0.70710678; i += 1; }
    (((l_acc - r_acc) * 10000.0 + l_acc * 100.0) as i32) as i64
}
#[no_mangle] pub extern "C" fn PREFIX_k46_rms_f32(n: u64, seed: u64) -> i64 {
    let mut sq = 0.0f32; let mut s = (seed & 0xFFFF_FFFF) as u32; let mut i = 0u64;
    while i < n { s = xs32(s); let x = u32_unit(s) * 2.0 - 1.0; sq += x * x; i += 1; }
    if n == 0 { return 0; }
    (((sq / (n as f32)).sqrt() * 1000000.0) as i32) as i64
}
#[no_mangle] pub extern "C" fn PREFIX_k47_zero_cross_i32(n: u64, seed: u64) -> i64 {
    let mut crossings = 0i64; let mut prev = 0.0f32; let mut s = (seed & 0xFFFF_FFFF) as u32; let mut i = 0u64;
    while i < n {
        s = xs32(s); let cur = u32_unit(s) - 0.5;
        if (prev < 0.0 && cur >= 0.0) || (prev >= 0.0 && cur < 0.0) { crossings += 1; }
        prev = cur; i += 1;
    }
    crossings
}
#[no_mangle] pub extern "C" fn PREFIX_k48_env_follow_f32(n: u64, seed: u64) -> i64 {
    let mut env = 0.0f32; let mut s = (seed & 0xFFFF_FFFF) as u32; let mut i = 0u64;
    while i < n {
        s = xs32(s); let a = pkg_abs_f32(u32_unit(s) * 2.0 - 1.0);
        if a > env { env += (a - env) * 0.25; } else { env += (a - env) * 0.01; }
        i += 1;
    }
    ((env * 1000000.0) as i32) as i64
}
#[no_mangle] pub extern "C" fn PREFIX_k49_waveshape_f32(n: u64, seed: u64) -> i64 {
    let mut acc = 0.0f32; let mut s = (seed & 0xFFFF_FFFF) as u32; let mut i = 0u64;
    while i < n { s = xs32(s); let x = u32_unit(s) * 2.0 - 1.0; acc += x / (1.0 + pkg_abs_f32(x)); i += 1; }
    ((acc * 1000.0) as i32) as i64
}
#[no_mangle] pub extern "C" fn PREFIX_k50_dc_block_f32(n: u64, seed: u64) -> i64 {
    let mut x1 = 0.0f32; let mut y1 = 0.0f32; let mut s = (seed & 0xFFFF_FFFF) as u32; let mut i = 0u64;
    while i < n { s = xs32(s); let x0 = u32_unit(s) * 2.0 - 0.5; let y0 = x0 - x1 + 0.995 * y1; x1 = x0; y1 = y0; i += 1; }
    ((y1 * 1000000.0) as i32) as i64
}

// Family 6
#[no_mangle] pub extern "C" fn PREFIX_k51_fnv1a_u64(n: u64, seed: u64) -> i64 {
    let mut h = 14695981039346656037u64 ^ seed; let mut i = 0u64;
    while i < n { h = (h ^ (i & 255)).wrapping_mul(1099511628211); i += 1; }
    (h & 0x7FFF_FFFF_FFFF_FFFF) as i64
}
#[no_mangle] pub extern "C" fn PREFIX_k52_xorshift_sum_u32(n: u64, seed: u64) -> i64 {
    let mut s = (seed & 0xFFFF_FFFF) as u32; let mut acc = 0u64; let mut i = 0u64;
    while i < n { s = xs32(s); acc = acc.wrapping_add(s as u64); i += 1; }
    (acc & 0x7FFF_FFFF_FFFF_FFFF) as i64
}
#[no_mangle] pub extern "C" fn PREFIX_k53_bitmix_u64(n: u64, seed: u64) -> i64 {
    let mut h = seed; let mut i = 0u64;
    while i < n {
        h = h.wrapping_add(i);
        h = (h ^ h.wrapping_shr(30)).wrapping_mul(13787848793156543929);
        h = (h ^ h.wrapping_shr(27)).wrapping_mul(10723151780598845931);
        h ^= h.wrapping_shr(31);
        i += 1;
    }
    (h & 0x7FFF_FFFF_FFFF_FFFF) as i64
}
#[no_mangle] pub extern "C" fn PREFIX_k54_crc_step_u32(n: u64, seed: u64) -> i64 {
    let mut crc = ((seed & 0xFFFF_FFFF) as u32) ^ 0xFFFF_FFFF; let mut i = 0u64;
    while i < n {
        crc ^= (i & 255) as u32;
        for _ in 0..8u32 { let mask = (crc & 1).wrapping_neg(); crc = crc.wrapping_shr(1) ^ (0xEDB8_8320 & mask); }
        i += 1;
    }
    (crc ^ 0xFFFF_FFFF) as i64
}
#[no_mangle] pub extern "C" fn PREFIX_k55_lcg_checksum_u64(n: u64, seed: u64) -> i64 {
    let mut s = seed; let mut acc = 0u64; let mut i = 0u64;
    while i < n { s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); acc ^= s.wrapping_shr(32); i += 1; }
    (acc & 0x7FFF_FFFF_FFFF_FFFF) as i64
}
#[no_mangle] pub extern "C" fn PREFIX_k56_bit_interleave_u32(n: u64, seed: u64) -> i64 {
    let mut acc = 0u64; let mut i = 0u64;
    while i < n {
        let mut x = (i.wrapping_add(seed) & 65535) as u32;
        x = (x | x.wrapping_shl(8)) & 16711935;
        x = (x | x.wrapping_shl(4)) & 252645135;
        x = (x | x.wrapping_shl(2)) & 858993459;
        x = (x | x.wrapping_shl(1)) & 1431655765;
        acc = acc.wrapping_add(x as u64);
        i += 1;
    }
    (acc & 0x7FFF_FFFF_FFFF_FFFF) as i64
}
#[no_mangle] pub extern "C" fn PREFIX_k57_count_gt_i32(n: u64, seed: u64) -> i64 {
    let mut cnt = 0i64; let mut s = (seed & 0xFFFF_FFFF) as u32; let mut i = 0u64;
    while i < n { s = xs32(s); if (s & 1023) > 700 { cnt += 1; } i += 1; }
    cnt
}
#[no_mangle] pub extern "C" fn PREFIX_k58_find_max_i64(n: u64, seed: u64) -> i64 {
    let mut best = 0i64; let mut s = seed ^ 777; let mut i = 0u64;
    while i < n { s = xs64(s); let v = (s & 1073741823) as i64; if v > best { best = v; } i += 1; }
    best
}
#[no_mangle] pub extern "C" fn PREFIX_k59_private_padded_sum_i64(n: u64, seed: u64) -> i64 {
    let mut acc = 0i64; let mut i = 0u64;
    while i < n {
        let rec = PrivPaddedA { flag0: (i & 1) == 0, val0: (i.wrapping_add(seed) & 0x7FFF_FFFF_FFFF_FFFF) as i64, flag1: (i & 2) == 0, tag: (i & 63) as i32 };
        if rec.flag0 { acc = acc.wrapping_add(rec.val0); } else { acc = acc.wrapping_add(rec.tag as i64); }
        if rec.flag1 { acc = acc.wrapping_add(1); }
        i += 1;
    }
    acc
}
#[no_mangle] pub extern "C" fn PREFIX_k60_private_record_step_u64(n: u64, seed: u64) -> i64 {
    let mut rec = PrivPaddedB { a: true, b: seed, c: false, d: 3, e: true, f: 1 };
    let mut i = 0u64;
    while i < n {
        rec = PrivPaddedB {
            a: (rec.b & 1) == 0,
            b: rec.b.wrapping_add(rec.f).wrapping_add(rec.d as u64),
            c: (i & 3) == 0,
            d: rec.d.wrapping_add(1),
            e: !rec.e,
            f: rec.f ^ (i & 7),
        };
        i += 1;
    }
    (rec.b.wrapping_add(rec.f) & 0x7FFF_FFFF_FFFF_FFFF) as i64
}
