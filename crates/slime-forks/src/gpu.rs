//! Native GPU execution backend for columnar `PhysicsColumns` using
//! `slime_gpu::NativeGpuDriver` (zero `unsafe`, zero silent CPU fallback).
//!
//! Uses pure-`u32`/`u64` IEEE-754 binary32 round-to-nearest-even arithmetic in
//! MSL (`slime_fadd_rn`, `slime_fmul_rn`, `slime_fdiv_rn`, `slime_fsqrt_rn`) so
//! results match scalar CPU bit-for-bit across ALL GPU drivers — even when the
//! driver compiles with fast-math enabled (zero FMA contraction, zero FTZ, zero
//! approximate `sqrt`/`rcp`). Also keeps an explicit FMA-mutant negative control.

use std::path::Path;
use std::time::Instant;

use slime_gpu::{
    BufferDesc, BufferUsage, DispatchMode, GpuBackendDriver, GpuDeviceInfo, GpuError, MemoryKind,
    NativeGpuDriver, QueueId,
};

use crate::physics::{PhysicsColumns, PhysicsWorld, PHYSICS_WORDS_PER_WORLD};

/// MSL compute shader executing `count` columnar `PhysicsWorld`s with
/// pure-integer IEEE-754 binary32 arithmetic immune to driver fast-math.
pub const PHYSICS_MSL_SOURCE: &str = r#"
#include <metal_stdlib>
using namespace metal;

constant uint BODIES = 8;
constant uint DT_BITS = 0x3c888889u;        // 1.0f / 60.0f
constant uint DAMP_BITS = 0x3f7eb852u;      // 0.995f
constant uint GRAVITY_Y_BITS = 0xc11ccccdu; // -9.8f
constant uint BOUND_MIN_BITS = 0xc1000000u; // -8.0f
constant uint BOUND_MAX_BITS = 0x41000000u; // +8.0f
constant uint ZERO_BITS = 0x00000000u;
constant uint ONE_BITS = 0x3f800000u;
constant uint NEG_ONE_BITS = 0xbf800000u;

static inline uint fneg(uint a) { return a ^ 0x80000000u; }
static inline bool fisnan(uint a) { return (a & 0x7fffffffu) > 0x7f800000u; }
static inline uint fkey(uint a) {
    if ((a & 0x7fffffffu) == 0u) return 0x80000000u;
    return ((a & 0x80000000u) != 0u) ? ~a : (a | 0x80000000u);
}
static inline bool fgt(uint a, uint b) { return !fisnan(a) && !fisnan(b) && fkey(a) > fkey(b); }
static inline bool flt(uint a, uint b) { return !fisnan(a) && !fisnan(b) && fkey(a) < fkey(b); }
static inline bool fle(uint a, uint b) { return !fisnan(a) && !fisnan(b) && fkey(a) <= fkey(b); }
static inline bool fge(uint a, uint b) { return !fisnan(a) && !fisnan(b) && fkey(a) >= fkey(b); }

static inline uint clamp_b(uint x, uint lo, uint hi) {
    if (flt(x, lo)) return lo;
    if (fgt(x, hi)) return hi;
    return x;
}

static inline uint fadd_rn(uint a, uint b) {
    uint sa = a & 0x80000000u;
    uint sb = b & 0x80000000u;
    uint xa = a & 0x7fffffffu;
    uint xb = b & 0x7fffffffu;
    if (xa > 0x7f800000u || xb > 0x7f800000u) return 0x7fc00000u;
    if (xa == 0x7f800000u || xb == 0x7f800000u) {
        if (xa == 0x7f800000u && xb == 0x7f800000u && sa != sb) return 0x7fc00000u;
        return (xa == 0x7f800000u) ? a : b;
    }
    if (xa == 0u && xb == 0u) return sa & sb;
    if (xa == 0u) return b;
    if (xb == 0u) return a;
    if (xb > xa) {
        uint tx = xa; xa = xb; xb = tx;
        uint ts = sa; sa = sb; sb = ts;
    }
    int ea = int(xa >> 23u);
    int eb = int(xb >> 23u);
    uint ma = (xa & 0x7fffffu) | ((ea != 0) ? 0x800000u : 0u);
    uint mb = (xb & 0x7fffffu) | ((eb != 0) ? 0x800000u : 0u);
    if (ea == 0) ea = 1;
    if (eb == 0) eb = 1;
    ma <<= 3u;
    mb <<= 3u;
    uint diff = uint(ea - eb);
    if (diff > 27u) {
        mb = (mb != 0u) ? 1u : 0u;
    } else if (diff > 0u) {
        uint mask = (1u << diff) - 1u;
        uint st = ((mb & mask) != 0u) ? 1u : 0u;
        mb = (mb >> diff) | st;
    }
    uint sum;
    int er = ea;
    if (sa == sb) {
        sum = ma + mb;
        if (sum >= (1u << 27u)) {
            uint st = sum & 1u;
            sum = (sum >> 1u) | st;
            er += 1;
        }
    } else {
        sum = ma - mb;
        if (sum == 0u) return 0u;
        if (sum < (1u << 26u)) {
            uint lz = clz(sum);
            uint need = (lz > 5u) ? (lz - 5u) : 0u;
            uint max_sh = uint(er - 1);
            uint sh = (need < max_sh) ? need : max_sh;
            sum <<= sh;
            er -= int(sh);
        }
    }
    uint is_sub = (sum < (1u << 26u)) ? 1u : 0u;
    if (is_sub != 0u) er = 0;
    uint grs = sum & 7u;
    uint mant = sum >> 3u;
    if (grs > 4u || (grs == 4u && (mant & 1u) != 0u)) {
        mant += 1u;
        if (is_sub != 0u && mant >= 0x800000u) {
            er = 1;
        } else if (mant >= 0x1000000u) {
            mant >>= 1u;
            er += 1;
        }
    }
    if (er >= 255) return sa | 0x7f800000u;
    if (er == 0) return sa | mant;
    return sa | (uint(er) << 23u) | (mant & 0x7fffffu);
}

static inline uint fsub_rn(uint a, uint b) { return fadd_rn(a, fneg(b)); }

static inline uint fmul_rn(uint a, uint b) {
    uint sign = (a ^ b) & 0x80000000u;
    uint xa = a & 0x7fffffffu;
    uint xb = b & 0x7fffffffu;
    if (xa > 0x7f800000u || xb > 0x7f800000u) return 0x7fc00000u;
    if ((xa == 0x7f800000u && xb == 0u) || (xb == 0x7f800000u && xa == 0u)) return 0x7fc00000u;
    if (xa == 0x7f800000u || xb == 0x7f800000u) return sign | 0x7f800000u;
    if (xa == 0u || xb == 0u) return sign;
    int ea = int(xa >> 23u);
    int eb = int(xb >> 23u);
    uint ma = xa & 0x7fffffu;
    uint mb = xb & 0x7fffffu;
    if (ea == 0) {
        uint lz = clz(ma) - 8u;
        ma <<= lz;
        ea = 1 - int(lz);
    } else {
        ma |= 0x800000u;
    }
    if (eb == 0) {
        uint lz = clz(mb) - 8u;
        mb <<= lz;
        eb = 1 - int(lz);
    } else {
        mb |= 0x800000u;
    }
    ulong p = ulong(ma) * ulong(mb);
    uint hi = (p >= (1UL << 47u)) ? 1u : 0u;
    int er = ea + eb - 127 + int(hi);
    int sh = 23 + int(hi);
    if (er <= 0) {
        int sub = 1 - er;
        if (sub > 26) return sign;
        sh += sub;
        er = 0;
    }
    if (er >= 255) return sign | 0x7f800000u;
    uint mant = uint(p >> uint(sh));
    ulong rem = p & ((1UL << uint(sh)) - 1UL);
    ulong half_bit = 1UL << uint(sh - 1);
    if (rem > half_bit || (rem == half_bit && (mant & 1u) != 0u)) {
        mant += 1u;
        if (er == 0 && mant >= 0x800000u) {
            er = 1;
        } else if (mant >= 0x1000000u) {
            mant >>= 1u;
            er += 1;
            if (er >= 255) return sign | 0x7f800000u;
        }
    }
    if (er == 0) return sign | mant;
    return sign | (uint(er) << 23u) | (mant & 0x7fffffu);
}

static inline uint fdiv_rn(uint a, uint b) {
    uint sign = (a ^ b) & 0x80000000u;
    uint xa = a & 0x7fffffffu;
    uint xb = b & 0x7fffffffu;
    if (xa > 0x7f800000u || xb > 0x7f800000u) return 0x7fc00000u;
    if ((xa == 0x7f800000u && xb == 0x7f800000u) || (xa == 0u && xb == 0u)) return 0x7fc00000u;
    if (xa == 0x7f800000u || xb == 0u) return sign | 0x7f800000u;
    if (xa == 0u || xb == 0x7f800000u) return sign;
    int ea = int(xa >> 23u);
    int eb = int(xb >> 23u);
    uint ma = xa & 0x7fffffu;
    uint mb = xb & 0x7fffffu;
    if (ea == 0) { uint lz = clz(ma) - 8u; ma <<= lz; ea = 1 - int(lz); } else { ma |= 0x800000u; }
    if (eb == 0) { uint lz = clz(mb) - 8u; mb <<= lz; eb = 1 - int(lz); } else { mb |= 0x800000u; }
    int er = ea - eb + 127;
    ulong num = ulong(ma) << 24u;
    if (ma < mb) { num <<= 1u; er -= 1; }
    if (er >= 255) return sign | 0x7f800000u;
    if (er < -24) return sign;
    uint q = uint(num / ulong(mb));
    ulong rem = num - ulong(q) * ulong(mb);
    uint st = (rem != 0UL) ? 1u : 0u;
    if (er <= 0) {
        int sub = 1 - er;
        uint qmask = (1u << uint(sub)) - 1u;
        st |= ((q & qmask) != 0u) ? 1u : 0u;
        q >>= uint(sub);
        er = 0;
    }
    uint mant = q >> 1u;
    if ((q & 1u) != 0u && (st != 0u || (mant & 1u) != 0u)) {
        mant += 1u;
        if (er == 0 && mant >= 0x800000u) {
            er = 1;
        } else if (mant >= 0x1000000u) {
            mant >>= 1u;
            er += 1;
            if (er >= 255) return sign | 0x7f800000u;
        }
    }
    if (er == 0) return sign | mant;
    return sign | (uint(er) << 23u) | (mant & 0x7fffffu);
}

static inline uint fsqrt_rn(uint a) {
    if (a == 0u || a == 0x80000000u) return a;
    if ((a & 0x7fffffffu) > 0x7f800000u) return 0x7fc00000u;
    if ((a & 0x80000000u) != 0u) return 0x7fc00000u;
    if (a == 0x7f800000u) return a;
    int e = int(a >> 23u);
    uint m = a & 0x7fffffu;
    if (e == 0) { uint lz = clz(m) - 8u; m <<= lz; e = 1 - int(lz); } else { m |= 0x800000u; }
    int eu = e - 127;
    if ((eu & 1) != 0) { m <<= 1u; eu -= 1; }
    int er = (eu >> 1) + 127;
    ulong n = ulong(m) << 25u;
    // Exact integer square root via bit-by-bit restoring algorithm (25 iterations).
    ulong res = 0UL;
    ulong rem = n;
    ulong bit = 1UL << 48u;
    while (bit != 0UL) {
        if (rem >= res + bit) {
            rem -= res + bit;
            res = (res >> 1u) + bit;
        } else {
            res >>= 1u;
        }
        bit >>= 2u;
    }
    uint q = uint(res);
    uint mant = q >> 1u;
    if ((q & 1u) != 0u && (rem != 0UL || (mant & 1u) != 0u)) {
        mant += 1u;
        if (mant >= 0x1000000u) {
            mant >>= 1u;
            er += 1;
        }
    }
    return (uint(er) << 23u) | (mant & 0x7fffffu);
}

kernel void slime_forks_physics(
    device const uint *in_cols [[buffer(0)]],
    device uint *out_cols [[buffer(1)]],
    constant uint4 *params [[buffer(2)]],
    uint gid [[thread_position_in_grid]]
) {
    uint count = params[0].x;
    uint ticks = params[0].y;
    if (gid >= count) return;

    uint gx = in_cols[gid];
    uint gdt_x = fmul_rn(gx, DT_BITS);
    uint gdt_y = fmul_rn(GRAVITY_Y_BITS, DT_BITS);
    uint damp = clamp_b(DAMP_BITS, ZERO_BITS, ONE_BITS);

    uint px[BODIES], py[BODIES], vx[BODIES], vy[BODIES];
    uint rad[BODIES], inv_m[BODIES], rest[BODIES];
    for (uint i = 0; i < BODIES; i++) {
        uint f = 1u + i * 7u;
        px[i] = in_cols[f * count + gid];
        py[i] = in_cols[(f + 1u) * count + gid];
        vx[i] = in_cols[(f + 2u) * count + gid];
        vy[i] = in_cols[(f + 3u) * count + gid];
        rad[i] = in_cols[(f + 4u) * count + gid];
        inv_m[i] = in_cols[(f + 5u) * count + gid];
        rest[i] = in_cols[(f + 6u) * count + gid];
    }

    for (uint t = 0; t < ticks; t++) {
        for (uint i = 0; i < BODIES; i++) {
            if (fgt(inv_m[i], ZERO_BITS)) {
                vx[i] = fmul_rn(fadd_rn(vx[i], gdt_x), damp);
                vy[i] = fmul_rn(fadd_rn(vy[i], gdt_y), damp);
                px[i] = fadd_rn(px[i], fmul_rn(vx[i], DT_BITS));
                py[i] = fadd_rn(py[i], fmul_rn(vy[i], DT_BITS));
            }
        }
        for (uint i = 0; i < BODIES; i++) {
            for (uint j = i + 1u; j < BODIES; j++) {
                uint inv_sum = fadd_rn(inv_m[i], inv_m[j]);
                if (!fgt(inv_sum, ZERO_BITS)) continue;
                uint dx = fsub_rn(px[j], px[i]);
                uint dy = fsub_rn(py[j], py[i]);
                uint dist_sq = fadd_rn(fmul_rn(dx, dx), fmul_rn(dy, dy));
                uint min_dist = fadd_rn(rad[i], rad[j]);
                if (!fgt(min_dist, ZERO_BITS) || !flt(dist_sq, fmul_rn(min_dist, min_dist))) continue;
                uint nx = ONE_BITS;
                uint ny = ZERO_BITS;
                uint dist = ZERO_BITS;
                if (fgt(dist_sq, ZERO_BITS)) {
                    dist = fsqrt_rn(dist_sq);
                    nx = fdiv_rn(dx, dist);
                    ny = fdiv_rn(dy, dist);
                }
                uint pen = fsub_rn(min_dist, dist);
                uint s_a = fmul_rn(pen, fdiv_rn(inv_m[i], inv_sum));
                uint s_b = fmul_rn(pen, fdiv_rn(inv_m[j], inv_sum));
                px[i] = fsub_rn(px[i], fmul_rn(nx, s_a));
                py[i] = fsub_rn(py[i], fmul_rn(ny, s_a));
                px[j] = fadd_rn(px[j], fmul_rn(nx, s_b));
                py[j] = fadd_rn(py[j], fmul_rn(ny, s_b));

                uint rvx = fsub_rn(vx[j], vx[i]);
                uint rvy = fsub_rn(vy[j], vy[i]);
                uint vn = fadd_rn(fmul_rn(rvx, nx), fmul_rn(rvy, ny));
                if (flt(vn, ZERO_BITS)) {
                    uint min_r = fle(rest[i], rest[j]) ? rest[i] : rest[j];
                    uint e = clamp_b(min_r, ZERO_BITS, ONE_BITS);
                    uint jj = fdiv_rn(fmul_rn(fneg(fadd_rn(ONE_BITS, e)), vn), inv_sum);
                    uint ix = fmul_rn(nx, jj);
                    uint iy = fmul_rn(ny, jj);
                    vx[i] = fsub_rn(vx[i], fmul_rn(ix, inv_m[i]));
                    vy[i] = fsub_rn(vy[i], fmul_rn(iy, inv_m[i]));
                    vx[j] = fadd_rn(vx[j], fmul_rn(ix, inv_m[j]));
                    vy[j] = fadd_rn(vy[j], fmul_rn(iy, inv_m[j]));
                }
            }
        }
        for (uint i = 0; i < BODIES; i++) {
            if (!fgt(inv_m[i], ZERO_BITS)) continue;
            uint e = clamp_b(rest[i], ZERO_BITS, ONE_BITS);
            if (flt(fsub_rn(px[i], rad[i]), BOUND_MIN_BITS)) {
                px[i] = fadd_rn(BOUND_MIN_BITS, rad[i]);
                if (flt(vx[i], ZERO_BITS)) vx[i] = fmul_rn(fneg(vx[i]), e);
            } else if (fgt(fadd_rn(px[i], rad[i]), BOUND_MAX_BITS)) {
                px[i] = fsub_rn(BOUND_MAX_BITS, rad[i]);
                if (fgt(vx[i], ZERO_BITS)) vx[i] = fmul_rn(fneg(vx[i]), e);
            }
            if (flt(fsub_rn(py[i], rad[i]), BOUND_MIN_BITS)) {
                py[i] = fadd_rn(BOUND_MIN_BITS, rad[i]);
                if (flt(vy[i], ZERO_BITS)) vy[i] = fmul_rn(fneg(vy[i]), e);
            } else if (fgt(fadd_rn(py[i], rad[i]), BOUND_MAX_BITS)) {
                py[i] = fsub_rn(BOUND_MAX_BITS, rad[i]);
                if (fgt(vy[i], ZERO_BITS)) vy[i] = fmul_rn(fneg(vy[i]), e);
            }
        }
    }

    out_cols[gid] = gx;
    for (uint i = 0; i < BODIES; i++) {
        uint f = 1u + i * 7u;
        out_cols[f * count + gid] = px[i];
        out_cols[(f + 1u) * count + gid] = py[i];
        out_cols[(f + 2u) * count + gid] = vx[i];
        out_cols[(f + 3u) * count + gid] = vy[i];
        out_cols[(f + 4u) * count + gid] = rad[i];
        out_cols[(f + 5u) * count + gid] = inv_m[i];
        out_cols[(f + 6u) * count + gid] = rest[i];
    }
}
"#;

/// FMA-contracted negative-control shader proving bit-exact comparison detects drift.
pub const PHYSICS_MSL_FMA_MUTANT: &str = r#"
#include <metal_stdlib>
using namespace metal;
constant uint BODIES = 8;
constant float DT = 1.0f / 60.0f;
constant float DAMP = 0.995f;
constant float GRAVITY_Y = -9.8f;

kernel void slime_forks_physics_mutant(
    device const float *in_cols [[buffer(0)]],
    device float *out_cols [[buffer(1)]],
    constant uint4 *params [[buffer(2)]],
    uint gid [[thread_position_in_grid]]
) {
    uint count = params[0].x;
    uint ticks = params[0].y;
    if (gid >= count) return;
    float gx = in_cols[gid];
    float gdt_x = gx * DT;
    float gdt_y = GRAVITY_Y * DT;
    float px[BODIES], py[BODIES], vx[BODIES], vy[BODIES];
    float rad[BODIES], inv_m[BODIES], rest[BODIES];
    for (uint i = 0; i < BODIES; i++) {
        uint f = 1u + i * 7u;
        px[i] = in_cols[f * count + gid];
        py[i] = in_cols[(f + 1u) * count + gid];
        vx[i] = in_cols[(f + 2u) * count + gid];
        vy[i] = in_cols[(f + 3u) * count + gid];
        rad[i] = in_cols[(f + 4u) * count + gid];
        inv_m[i] = in_cols[(f + 5u) * count + gid];
        rest[i] = in_cols[(f + 6u) * count + gid];
    }
    for (uint t = 0; t < ticks; t++) {
        for (uint i = 0; i < BODIES; i++) {
            if (inv_m[i] > 0.0f) {
                vx[i] = (vx[i] + gdt_x) * DAMP;
                vy[i] = (vy[i] + gdt_y) * DAMP;
                px[i] = fma(vx[i], DT, px[i]);
                py[i] = fma(vy[i], DT, py[i]);
            }
        }
    }
    out_cols[gid] = gx;
    for (uint i = 0; i < BODIES; i++) {
        uint f = 1u + i * 7u;
        out_cols[f * count + gid] = px[i];
        out_cols[(f + 1u) * count + gid] = py[i];
        out_cols[(f + 2u) * count + gid] = vx[i];
        out_cols[(f + 3u) * count + gid] = vy[i];
        out_cols[(f + 4u) * count + gid] = rad[i];
        out_cols[(f + 5u) * count + gid] = inv_m[i];
        out_cols[(f + 6u) * count + gid] = rest[i];
    }
}
"#;

/// Measured physical GPU run summary.
#[derive(Clone, Debug)]
pub struct GpuForkRun {
    /// Hardware device metadata from the native runtime probe.
    pub device: GpuDeviceInfo,
    /// Number of worlds simulated.
    pub count: usize,
    /// Ticks per world.
    pub ticks: u32,
    /// Hardware kernel execution time (`cb.GPUEndTime - cb.GPUStartTime`).
    pub gpu_kernel_ns: Option<u64>,
    /// Total host wall-clock time including upload, dispatch, wait, and readback.
    pub total_wall_ns: u64,
    /// Total bytes uploaded + read back.
    pub transfer_bytes: u64,
    /// Unpacked final world states.
    pub worlds: Vec<PhysicsWorld>,
}

/// Run `worlds` through `slime_gpu_metal` using either exact or mutant MSL.
/// Never falls back to CPU on error.
pub fn run_physics_metal_gpu(
    runtime_binary: &Path,
    worlds: &[PhysicsWorld],
    ticks: u32,
    entry_name: &str,
    shader_source: &str,
) -> Result<GpuForkRun, GpuError> {
    let mut driver = NativeGpuDriver::spawn(runtime_binary)?;
    let device = driver.device_info().clone();
    let count = worlds.len();
    let count_u32 = u32::try_from(count).map_err(|_| {
        GpuError::new(
            slime_gpu::GpuErrorKind::Validation,
            format!("fork count {count} exceeds u32::MAX"),
        )
    })?;
    driver.compile_pipeline(1, entry_name, [256, 1, 1], shader_source.as_bytes())?;
    if count == 0 {
        return Ok(GpuForkRun {
            device,
            count: 0,
            ticks,
            gpu_kernel_ns: Some(0),
            total_wall_ns: 0,
            transfer_bytes: 0,
            worlds: Vec::new(),
        });
    }

    let cols = PhysicsColumns::pack(worlds);
    let in_bytes = cols.to_le_bytes();
    let buf_bytes = (PHYSICS_WORDS_PER_WORLD
        .checked_mul(count)
        .and_then(|w| w.checked_mul(4))
        .ok_or_else(|| GpuError::new(slime_gpu::GpuErrorKind::Validation, "fork buffer size overflow"))?) as u64;
    let mut param_bytes = [0u8; 16];
    param_bytes[0..4].copy_from_slice(&count_u32.to_le_bytes());
    param_bytes[4..8].copy_from_slice(&ticks.to_le_bytes());

    let usage = BufferUsage::STORAGE
        .union(BufferUsage::COPY_DST)
        .union(BufferUsage::COPY_SRC);
    driver.alloc_buffer(
        1,
        &BufferDesc {
            label: "forks_in".into(),
            byte_size: buf_bytes,
            usage,
            memory: MemoryKind::DeviceLocal,
        },
    )?;
    driver.alloc_buffer(
        2,
        &BufferDesc {
            label: "forks_out".into(),
            byte_size: buf_bytes,
            usage,
            memory: MemoryKind::DeviceLocal,
        },
    )?;
    driver.alloc_buffer(
        3,
        &BufferDesc {
            label: "forks_params".into(),
            byte_size: 16,
            usage: BufferUsage::UNIFORM.union(BufferUsage::COPY_DST),
            memory: MemoryKind::DeviceLocal,
        },
    )?;

    let wall_start = Instant::now();
    driver.write_buffer(1, 0, &in_bytes)?;
    driver.write_buffer(3, 0, &param_bytes)?;
    let groups = count_u32.div_ceil(256);
    let (_fence, gpu_kernel_ns) = driver.submit_dispatch(
        QueueId(0),
        1,
        DispatchMode::Direct([groups, 1, 1]),
        &[(1, 0), (2, 0), (3, 0)],
        &[],
        true,
        false,
    )?;
    let out_bytes = driver.read_buffer(2, 0, buf_bytes)?;
    let total_wall_ns = wall_start.elapsed().as_nanos() as u64;

    let _ = driver.release_buffer(1);
    let _ = driver.release_buffer(2);
    let _ = driver.release_buffer(3);

    let out_cols = PhysicsColumns::from_le_bytes(count, &out_bytes).ok_or_else(|| {
        GpuError::new(
            slime_gpu::GpuErrorKind::Validation,
            format!("unexpected GPU readback length {} for {} worlds", out_bytes.len(), count),
        )
    })?;

    Ok(GpuForkRun {
        device,
        count,
        ticks,
        gpu_kernel_ns,
        total_wall_ns,
        transfer_bytes: (in_bytes.len() + param_bytes.len() + out_bytes.len()) as u64,
        worlds: out_cols.unpack(),
    })
}
