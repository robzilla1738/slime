//! Deterministic 2D physics world (`std/physics2d.slime` + E07) with columnar
//! SoA packing, exact scalar reference, 4-lane cross-world SIMD-friendly CPU
//! executor (with dynamic path grouping and any-lane skips including bounce
//! bounds), multi-core executor, and an FMA-mutant negative control.

use std::time::Instant;

use crate::grouping::ForkPermutation;

/// Bodies per physics world (matching `experiments/v010/e07/world.h`).
pub const BODIES_PER_WORLD: usize = 8;
/// Default ticks per physics world run.
pub const DEFAULT_PHYSICS_TICKS: u32 = 240;
/// Number of `f32` scalars per packed physics world (`gravity_x + 8 * 7`).
pub const PHYSICS_WORDS_PER_WORLD: usize = 1 + BODIES_PER_WORLD * 7;

/// Fixed timestep `1/60` in IEEE-754 binary32.
pub const DT_F32: f32 = 1.0_f32 / 60.0_f32;
/// Velocity damping factor.
pub const DAMPING_F32: f32 = 0.995_f32;
/// Vertical gravity acceleration.
pub const GRAVITY_Y_F32: f32 = -9.8_f32;
/// Arena min bound.
pub const BOUND_MIN_F32: f32 = -8.0_f32;
/// Arena max bound.
pub const BOUND_MAX_F32: f32 = 8.0_f32;

/// One 2D circle body mirroring `std/physics2d.slime::Body2D`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Body2D {
    /// X position.
    pub px: f32,
    /// Y position.
    pub py: f32,
    /// X velocity.
    pub vx: f32,
    /// Y velocity.
    pub vy: f32,
    /// Radius (`> 0`).
    pub radius: f32,
    /// Inverse mass (`0` = static).
    pub inv_mass: f32,
    /// Restitution coefficient (`[0, 1]` clamped on use).
    pub restitution: f32,
}

/// One deterministic 2D physics world snapshot.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PhysicsWorld {
    /// Horizontal gravity override (the per-fork patch field from E07/W03).
    pub gravity_x: f32,
    /// Fixed array of bodies.
    pub bodies: [Body2D; BODIES_PER_WORLD],
}

impl PhysicsWorld {
    /// FNV-1a64 hash over exact IEEE-754 binary32 bit patterns (no epsilon!).
    pub fn state_fnv64(&self) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325_u64;
        h = fnv_u32(h, self.gravity_x.to_bits());
        for b in &self.bodies {
            for v in [b.px, b.py, b.vx, b.vy, b.radius, b.inv_mass, b.restitution] {
                h = fnv_u32(h, v.to_bits());
            }
        }
        h
    }

    /// Count IEEE-754 bit mismatches between two worlds (returns first field detail).
    pub fn diff_bits(&self, other: &Self) -> (usize, Option<(&'static str, usize, u32, u32)>) {
        let mut mismatches = 0usize;
        let mut first = None;
        let mut cmp = |name: &'static str, body: usize, a: f32, b: f32| {
            let ab = a.to_bits();
            let bb = b.to_bits();
            if ab != bb {
                mismatches += 1;
                if first.is_none() {
                    first = Some((name, body, ab, bb));
                }
            }
        };
        cmp("gravity_x", 0, self.gravity_x, other.gravity_x);
        for i in 0..BODIES_PER_WORLD {
            let a = self.bodies[i];
            let b = other.bodies[i];
            cmp("px", i, a.px, b.px);
            cmp("py", i, a.py, b.py);
            cmp("vx", i, a.vx, b.vx);
            cmp("vy", i, a.vy, b.vy);
            cmp("radius", i, a.radius, b.radius);
            cmp("inv_mass", i, a.inv_mass, b.inv_mass);
            cmp("restitution", i, a.restitution, b.restitution);
        }
        (mismatches, first)
    }
}

/// Deterministic xorshift64 PRNG matching `std/sim.slime::SimSeed`.
#[derive(Clone, Copy, Debug)]
pub struct XorShift64 {
    state: u64,
}

impl XorShift64 {
    /// Construct from seed (maps 0 to the canonical non-zero constant).
    pub fn new(seed: u64) -> Self {
        Self {
            state: if seed == 0 {
                0x9e37_79b9_7f4a_7c15_u64
            } else {
                seed
            },
        }
    }

    /// Next raw 64-bit value.
    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        x
    }

    /// Uniform binary32 in `[0, 1)`.
    pub fn rand_unit_f32(&mut self) -> f32 {
        let bits = (self.next_u64() >> 40) as u32;
        (bits as f32) * (1.0_f32 / 16_777_216.0_f32)
    }

    /// Uniform binary32 in `[lo, hi)`.
    pub fn rand_range_f32(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.rand_unit_f32()
    }
}

#[inline]
pub(crate) fn fnv_u32(mut h: u64, v: u32) -> u64 {
    for b in v.to_le_bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3_u64);
    }
    h
}

#[inline]
pub(crate) fn clamp_f32(x: f32, lo: f32, hi: f32) -> f32 {
    if x < lo {
        lo
    } else if x > hi {
        hi
    } else {
        x
    }
}

/// Build the canonical E07/W03 base physics snapshot.
pub fn build_base_physics_world() -> PhysicsWorld {
    let mut rng = XorShift64::new(0x9e37_79b9_7f4a_7c15_u64);
    let mut w = PhysicsWorld {
        gravity_x: 0.0,
        bodies: [Body2D::default(); BODIES_PER_WORLD],
    };
    for (i, body) in w.bodies.iter_mut().enumerate() {
        *body = Body2D {
            px: rng.rand_range_f32(-5.0, 5.0),
            py: rng.rand_range_f32(-2.0, 6.0),
            vx: rng.rand_range_f32(-3.0, 3.0),
            vy: rng.rand_range_f32(-3.0, 3.0),
            radius: rng.rand_range_f32(0.7, 1.4),
            inv_mass: if i >= BODIES_PER_WORLD - 2 {
                0.0
            } else {
                rng.rand_range_f32(1.0, 2.0)
            },
            restitution: rng.rand_range_f32(0.2, 0.9),
        };
    }
    w.bodies[BODIES_PER_WORLD - 2].px = -6.0;
    w.bodies[BODIES_PER_WORLD - 2].py = -6.0;
    w.bodies[BODIES_PER_WORLD - 2].radius = 1.2;
    w.bodies[BODIES_PER_WORLD - 1].px = 6.0;
    w.bodies[BODIES_PER_WORLD - 1].py = 6.0;
    w.bodies[BODIES_PER_WORLD - 1].radius = 1.2;
    w
}

/// Build `count` physics forks sweeping `gravity_x` linearly over `[-3.0, +3.0]`.
pub fn build_physics_forks(count: usize, interleaved: bool) -> Vec<PhysicsWorld> {
    let base = build_base_physics_world();
    let mut out = Vec::with_capacity(count);
    for w in 0..count {
        let src_idx = if interleaved && count > 1 {
            // Permute bijectively for both even and odd counts so neighbouring copies diverge sharply.
            let half = count.div_ceil(2);
            if w % 2 == 0 { w / 2 } else { half + w / 2 }
        } else {
            w
        };
        let mut copy = base;
        if count > 1 {
            let t = (src_idx as f32) / ((count - 1) as f32);
            copy.gravity_x = -3.0_f32 + 6.0_f32 * t;
        }
        out.push(copy);
    }
    out
}

/// Exact single-world scalar reference mirroring `std/physics2d.slime` op order.
pub fn step_physics_world_scalar(world: &mut PhysicsWorld, ticks: u32) {
    let dt = DT_F32;
    let damp = clamp_f32(DAMPING_F32, 0.0, 1.0);
    let gx = world.gravity_x;
    let gy = GRAVITY_Y_F32;
    let gdt_x = gx * dt;
    let gdt_y = gy * dt;

    for _ in 0..ticks {
        for b in &mut world.bodies {
            if b.inv_mass > 0.0 {
                b.vx = (b.vx + gdt_x) * damp;
                b.vy = (b.vy + gdt_y) * damp;
                b.px += b.vx * dt;
                b.py += b.vy * dt;
            }
        }
        for i in 0..BODIES_PER_WORLD {
            for j in (i + 1)..BODIES_PER_WORLD {
                let mut a = world.bodies[i];
                let mut b = world.bodies[j];
                let inv_sum = a.inv_mass + b.inv_mass;
                if inv_sum.is_nan() || inv_sum <= 0.0 {
                    continue;
                }
                let dx = b.px - a.px;
                let dy = b.py - a.py;
                let dist_sq = dx * dx + dy * dy;
                let min_dist = a.radius + b.radius;
                if !(min_dist > 0.0 && dist_sq < min_dist * min_dist) {
                    continue;
                }
                let (nx, ny, dist) = if dist_sq > 0.0 {
                    let d = dist_sq.sqrt();
                    (dx / d, dy / d, d)
                } else {
                    (1.0_f32, 0.0_f32, 0.0_f32)
                };
                let pen = min_dist - dist;
                let s_a = pen * (a.inv_mass / inv_sum);
                let s_b = pen * (b.inv_mass / inv_sum);
                a.px -= nx * s_a;
                a.py -= ny * s_a;
                b.px += nx * s_b;
                b.py += ny * s_b;

                let rvx = b.vx - a.vx;
                let rvy = b.vy - a.vy;
                let vn = rvx * nx + rvy * ny;
                if vn < 0.0 {
                    let min_r = if a.restitution <= b.restitution {
                        a.restitution
                    } else {
                        b.restitution
                    };
                    let e = clamp_f32(min_r, 0.0, 1.0);
                    let jj = -(1.0_f32 + e) * vn / inv_sum;
                    let ix = nx * jj;
                    let iy = ny * jj;
                    a.vx -= ix * a.inv_mass;
                    a.vy -= iy * a.inv_mass;
                    b.vx += ix * b.inv_mass;
                    b.vy += iy * b.inv_mass;
                }
                world.bodies[i] = a;
                world.bodies[j] = b;
            }
        }
        for b in &mut world.bodies {
            if b.inv_mass.is_nan() || b.inv_mass <= 0.0 {
                continue;
            }
            let e = clamp_f32(b.restitution, 0.0, 1.0);
            if b.px - b.radius < BOUND_MIN_F32 {
                b.px = BOUND_MIN_F32 + b.radius;
                if b.vx < 0.0 {
                    b.vx = -b.vx * e;
                }
            } else if b.px + b.radius > BOUND_MAX_F32 {
                b.px = BOUND_MAX_F32 - b.radius;
                if b.vx > 0.0 {
                    b.vx = -b.vx * e;
                }
            }
            if b.py - b.radius < BOUND_MIN_F32 {
                b.py = BOUND_MIN_F32 + b.radius;
                if b.vy < 0.0 {
                    b.vy = -b.vy * e;
                }
            } else if b.py + b.radius > BOUND_MAX_F32 {
                b.py = BOUND_MAX_F32 - b.radius;
                if b.vy > 0.0 {
                    b.vy = -b.vy * e;
                }
            }
        }
    }
}

/// Negative mutant control: contracts `pos += vel * dt` using FMA (`mul_add`).
/// Proven to diverge bit-for-bit from the IEEE-754 non-contracted reference.
pub fn step_physics_world_fma_mutant(world: &mut PhysicsWorld, ticks: u32) {
    let dt = DT_F32;
    let damp = clamp_f32(DAMPING_F32, 0.0, 1.0);
    let gdt_x = world.gravity_x * dt;
    let gdt_y = GRAVITY_Y_F32 * dt;
    for _ in 0..ticks {
        for b in &mut world.bodies {
            if b.inv_mass > 0.0 {
                b.vx = (b.vx + gdt_x) * damp;
                b.vy = (b.vy + gdt_y) * damp;
                b.px = b.vx.mul_add(dt, b.px);
                b.py = b.vy.mul_add(dt, b.py);
            }
        }
    }
}

/// Run all worlds sequentially on one core (baseline).
pub fn run_physics_scalar(worlds: &[PhysicsWorld], ticks: u32) -> Vec<PhysicsWorld> {
    let mut out = worlds.to_vec();
    for w in &mut out {
        step_physics_world_scalar(w, ticks);
    }
    out
}

/// Columnar SoA packing across `count` physics worlds (matches GPU buffer layout).
#[derive(Clone, Debug)]
pub struct PhysicsColumns {
    /// Number of logical worlds.
    pub count: usize,
    /// Flat SoA `f32` buffer: `field * count + world_idx` (`57 * count` floats).
    pub data: Vec<f32>,
}

impl PhysicsColumns {
    /// Pack AoS worlds into copy-major SoA columns.
    pub fn pack(worlds: &[PhysicsWorld]) -> Self {
        let count = worlds.len();
        let mut data = vec![0.0_f32; PHYSICS_WORDS_PER_WORLD * count];
        for (w_idx, w) in worlds.iter().enumerate() {
            data[w_idx] = w.gravity_x;
            for (b_idx, &b) in w.bodies.iter().enumerate() {
                let f = 1 + b_idx * 7;
                data[f * count + w_idx] = b.px;
                data[(f + 1) * count + w_idx] = b.py;
                data[(f + 2) * count + w_idx] = b.vx;
                data[(f + 3) * count + w_idx] = b.vy;
                data[(f + 4) * count + w_idx] = b.radius;
                data[(f + 5) * count + w_idx] = b.inv_mass;
                data[(f + 6) * count + w_idx] = b.restitution;
            }
        }
        Self { count, data }
    }

    /// Unpack SoA columns back into AoS worlds.
    pub fn unpack(&self) -> Vec<PhysicsWorld> {
        let n = self.count;
        let mut out = Vec::with_capacity(n);
        for w_idx in 0..n {
            let mut w = PhysicsWorld {
                gravity_x: self.data[w_idx],
                bodies: [Body2D::default(); BODIES_PER_WORLD],
            };
            for (b_idx, body) in w.bodies.iter_mut().enumerate() {
                let f = 1 + b_idx * 7;
                *body = Body2D {
                    px: self.data[f * n + w_idx],
                    py: self.data[(f + 1) * n + w_idx],
                    vx: self.data[(f + 2) * n + w_idx],
                    vy: self.data[(f + 3) * n + w_idx],
                    radius: self.data[(f + 4) * n + w_idx],
                    inv_mass: self.data[(f + 5) * n + w_idx],
                    restitution: self.data[(f + 6) * n + w_idx],
                };
            }
            out.push(w);
        }
        out
    }

    /// View raw IEEE-754 little-endian bytes for GPU upload.
    pub fn to_le_bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(self.data.len() * 4);
        for &v in &self.data {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        bytes
    }

    /// Restore columnar floats from little-endian GPU readback bytes.
    pub fn from_le_bytes(count: usize, bytes: &[u8]) -> Option<Self> {
        let expected = PHYSICS_WORDS_PER_WORLD.checked_mul(count)?.checked_mul(4)?;
        if bytes.len() != expected {
            return None;
        }
        let mut data = Vec::with_capacity(PHYSICS_WORDS_PER_WORLD * count);
        for chunk in bytes.chunks_exact(4) {
            data.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
        }
        Some(Self { count, data })
    }
}

/// Execution telemetry for packed/grouped runs (including grouping overhead!).
#[derive(Clone, Copy, Debug, Default)]
pub struct PackedStats {
    /// Pair-vector checks skipped because zero lanes were active.
    pub pair_vectors_skipped: u64,
    /// Pair-vector checks executed with at least one active lane.
    pub pair_vectors_active: u64,
    /// Bounce-bound checks skipped because zero lanes crossed any wall.
    pub bounce_vectors_skipped: u64,
    /// Bounce-bound checks executed with at least one active lane.
    pub bounce_vectors_active: u64,
    /// Time spent grouping copies by path key (nanoseconds).
    pub grouping_ns: u64,
    /// Distinct bucket keys created by dynamic grouping.
    pub distinct_buckets: usize,
}

#[inline]
fn step_group4(group: &mut [PhysicsWorld; 4], ticks: u32, stats: &mut PackedStats) {
    let dt = DT_F32;
    let damp = clamp_f32(DAMPING_F32, 0.0, 1.0);
    let mut gdt_x = [0.0_f32; 4];
    for l in 0..4 {
        gdt_x[l] = group[l].gravity_x * dt;
    }
    let gdt_y = GRAVITY_Y_F32 * dt;

    let mut px = [[0.0_f32; 4]; BODIES_PER_WORLD];
    let mut py = [[0.0_f32; 4]; BODIES_PER_WORLD];
    let mut vx = [[0.0_f32; 4]; BODIES_PER_WORLD];
    let mut vy = [[0.0_f32; 4]; BODIES_PER_WORLD];
    let mut rad = [[0.0_f32; 4]; BODIES_PER_WORLD];
    let mut inv_m = [[0.0_f32; 4]; BODIES_PER_WORLD];
    let mut rest = [[0.0_f32; 4]; BODIES_PER_WORLD];

    for i in 0..BODIES_PER_WORLD {
        for l in 0..4 {
            let b = group[l].bodies[i];
            px[i][l] = b.px;
            py[i][l] = b.py;
            vx[i][l] = b.vx;
            vy[i][l] = b.vy;
            rad[i][l] = b.radius;
            inv_m[i][l] = b.inv_mass;
            rest[i][l] = b.restitution;
        }
    }

    for _ in 0..ticks {
        // 1. Integrate bodies (lane-predicated, any-lane skip).
        for i in 0..BODIES_PER_WORLD {
            let dyn_m = [
                inv_m[i][0] > 0.0,
                inv_m[i][1] > 0.0,
                inv_m[i][2] > 0.0,
                inv_m[i][3] > 0.0,
            ];
            if !(dyn_m[0] || dyn_m[1] || dyn_m[2] || dyn_m[3]) {
                continue;
            }
            for l in 0..4 {
                if dyn_m[l] {
                    vx[i][l] = (vx[i][l] + gdt_x[l]) * damp;
                    vy[i][l] = (vy[i][l] + gdt_y) * damp;
                    px[i][l] += vx[i][l] * dt;
                    py[i][l] += vy[i][l] * dt;
                }
            }
        }
        // 2. Circle pair collisions with any-lane skip.
        for i in 0..BODIES_PER_WORLD {
            for j in (i + 1)..BODIES_PER_WORLD {
                let mut active = [false; 4];
                let mut inv_sum = [0.0_f32; 4];
                let mut dx = [0.0_f32; 4];
                let mut dy = [0.0_f32; 4];
                let mut dist_sq = [0.0_f32; 4];
                let mut min_dist = [0.0_f32; 4];
                for l in 0..4 {
                    inv_sum[l] = inv_m[i][l] + inv_m[j][l];
                    dx[l] = px[j][l] - px[i][l];
                    dy[l] = py[j][l] - py[i][l];
                    dist_sq[l] = dx[l] * dx[l] + dy[l] * dy[l];
                    min_dist[l] = rad[i][l] + rad[j][l];
                    active[l] = inv_sum[l] > 0.0
                        && min_dist[l] > 0.0
                        && dist_sq[l] < min_dist[l] * min_dist[l];
                }
                if !(active[0] || active[1] || active[2] || active[3]) {
                    stats.pair_vectors_skipped += 1;
                    continue;
                }
                stats.pair_vectors_active += 1;
                for l in 0..4 {
                    if !active[l] {
                        continue;
                    }
                    let (nx, ny, dist) = if dist_sq[l] > 0.0 {
                        let d = dist_sq[l].sqrt();
                        (dx[l] / d, dy[l] / d, d)
                    } else {
                        (1.0_f32, 0.0_f32, 0.0_f32)
                    };
                    let pen = min_dist[l] - dist;
                    let s_a = pen * (inv_m[i][l] / inv_sum[l]);
                    let s_b = pen * (inv_m[j][l] / inv_sum[l]);
                    px[i][l] -= nx * s_a;
                    py[i][l] -= ny * s_a;
                    px[j][l] += nx * s_b;
                    py[j][l] += ny * s_b;

                    let vn = (vx[j][l] - vx[i][l]) * nx + (vy[j][l] - vy[i][l]) * ny;
                    if vn < 0.0 {
                        let min_r = if rest[i][l] <= rest[j][l] {
                            rest[i][l]
                        } else {
                            rest[j][l]
                        };
                        let e = clamp_f32(min_r, 0.0, 1.0);
                        let jj = -(1.0_f32 + e) * vn / inv_sum[l];
                        let ix = nx * jj;
                        let iy = ny * jj;
                        vx[i][l] -= ix * inv_m[i][l];
                        vy[i][l] -= iy * inv_m[i][l];
                        vx[j][l] += ix * inv_m[j][l];
                        vy[j][l] += iy * inv_m[j][l];
                    }
                }
            }
        }
        // 3. Bounce bounds WITH any-lane early skip (closes E07 gap!).
        for i in 0..BODIES_PER_WORLD {
            let mut hit = [false; 4];
            for l in 0..4 {
                if inv_m[i][l] > 0.0 {
                    let r = rad[i][l];
                    hit[l] = (px[i][l] - r < BOUND_MIN_F32)
                        || (px[i][l] + r > BOUND_MAX_F32)
                        || (py[i][l] - r < BOUND_MIN_F32)
                        || (py[i][l] + r > BOUND_MAX_F32);
                }
            }
            if !(hit[0] || hit[1] || hit[2] || hit[3]) {
                stats.bounce_vectors_skipped += 1;
                continue;
            }
            stats.bounce_vectors_active += 1;
            for l in 0..4 {
                if !hit[l] {
                    continue;
                }
                let e = clamp_f32(rest[i][l], 0.0, 1.0);
                if px[i][l] - rad[i][l] < BOUND_MIN_F32 {
                    px[i][l] = BOUND_MIN_F32 + rad[i][l];
                    if vx[i][l] < 0.0 {
                        vx[i][l] = -vx[i][l] * e;
                    }
                } else if px[i][l] + rad[i][l] > BOUND_MAX_F32 {
                    px[i][l] = BOUND_MAX_F32 - rad[i][l];
                    if vx[i][l] > 0.0 {
                        vx[i][l] = -vx[i][l] * e;
                    }
                }
                if py[i][l] - rad[i][l] < BOUND_MIN_F32 {
                    py[i][l] = BOUND_MIN_F32 + rad[i][l];
                    if vy[i][l] < 0.0 {
                        vy[i][l] = -vy[i][l] * e;
                    }
                } else if py[i][l] + rad[i][l] > BOUND_MAX_F32 {
                    py[i][l] = BOUND_MAX_F32 - rad[i][l];
                    if vy[i][l] > 0.0 {
                        vy[i][l] = -vy[i][l] * e;
                    }
                }
            }
        }
    }

    for i in 0..BODIES_PER_WORLD {
        for l in 0..4 {
            group[l].bodies[i].px = px[i][l];
            group[l].bodies[i].py = py[i][l];
            group[l].bodies[i].vx = vx[i][l];
            group[l].bodies[i].vy = vy[i][l];
        }
    }
}

/// Run `worlds` through 4-wide cross-world packed lanes on one CPU thread.
/// When `group_paths` is true, copies are bucketed online by `gravity_x.to_bits()`
/// ordering so divergent forks don't share lanes; original order is restored.
pub fn run_physics_packed_cpu(
    worlds: &[PhysicsWorld],
    ticks: u32,
    group_paths: bool,
) -> (Vec<PhysicsWorld>, PackedStats) {
    let mut stats = PackedStats::default();
    if worlds.is_empty() {
        return (Vec::new(), stats);
    }
    let perm = if group_paths {
        let t0 = Instant::now();
        // Quantize gravity_x into monotonic IEEE-754 sortable key for grouping.
        let keys: Vec<u32> = worlds
            .iter()
            .map(|w| {
                let bits = w.gravity_x.to_bits();
                if (bits & 0x8000_0000) != 0 {
                    !bits
                } else {
                    bits ^ 0x8000_0000
                }
            })
            .collect();
        let p = ForkPermutation::from_keys(&keys);
        stats.grouping_ns = t0.elapsed().as_nanos() as u64;
        stats.distinct_buckets = p.distinct_buckets;
        p
    } else {
        ForkPermutation::identity(worlds.len())
    };
    let mut packed = perm.gather(worlds);
    let full_groups = packed.len() / 4;
    for g in 0..full_groups {
        let base = g * 4;
        let mut grp = [
            packed[base],
            packed[base + 1],
            packed[base + 2],
            packed[base + 3],
        ];
        step_group4(&mut grp, ticks, &mut stats);
        packed[base..base + 4].copy_from_slice(&grp);
    }
    for w in &mut packed[full_groups * 4..] {
        step_physics_world_scalar(w, ticks);
    }
    let out = perm.scatter(&packed, PhysicsWorld::default());
    (out, stats)
}

/// Run `worlds` across `threads` CPU cores using 4-wide grouped packed lanes.
pub fn run_physics_parallel_cpu(
    worlds: &[PhysicsWorld],
    ticks: u32,
    threads: usize,
) -> Vec<PhysicsWorld> {
    if worlds.is_empty() {
        return Vec::new();
    }
    let nthreads = threads.max(1).min(worlds.len().div_ceil(4).max(1));
    if nthreads == 1 {
        return run_physics_packed_cpu(worlds, ticks, true).0;
    }
    let chunk_groups = worlds.len().div_ceil(4).div_ceil(nthreads);
    let chunk_size = chunk_groups * 4;
    let mut out = worlds.to_vec();
    std::thread::scope(|scope| {
        for chunk in out.chunks_mut(chunk_size) {
            scope.spawn(move || {
                let (done, _) = run_physics_packed_cpu(chunk, ticks, true);
                chunk.copy_from_slice(&done);
            });
        }
    });
    out
}

/// Pull out `sample_count` distinct pseudo-random fork indices deterministically
/// (Fisher-Yates partial shuffle) and verify every single one matches its
/// standalone scalar run bit-for-bit.
pub fn verify_physics_pullout(
    initial: &[PhysicsWorld],
    batch_results: &[PhysicsWorld],
    ticks: u32,
    sample_count: usize,
    seed: u64,
) -> Result<usize, (usize, &'static str, usize, u32, u32)> {
    assert_eq!(initial.len(), batch_results.len());
    let n = initial.len();
    if n == 0 || sample_count == 0 {
        return Ok(0);
    }
    let mut rng = XorShift64::new(seed);
    let take = sample_count.min(n);
    let mut indices: Vec<usize> = (0..n).collect();
    for i in 0..take {
        let j = i + (rng.next_u64() as usize) % (n - i);
        indices.swap(i, j);
        let idx = indices[i];
        let mut alone = initial[idx];
        step_physics_world_scalar(&mut alone, ticks);
        let (mismatches, first) = alone.diff_bits(&batch_results[idx]);
        if mismatches > 0 {
            if let Some((field, body, sb, bb)) = first {
                return Err((idx, field, body, sb, bb));
            }
        }
    }
    Ok(take)
}

/// Hash all worlds in order using FNV-1a64 over exact IEEE-754 bits.
pub fn hash_physics_batch(worlds: &[PhysicsWorld]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325_u64;
    for w in worlds {
        let wh = w.state_fnv64();
        h = fnv_u32(h, (wh & 0xffff_ffff) as u32);
        h = fnv_u32(h, (wh >> 32) as u32);
    }
    h
}
