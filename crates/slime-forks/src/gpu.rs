//! Native GPU execution backend for columnar `PhysicsColumns` using
//! `slime_gpu::NativeGpuDriver` (Metal & Vulkan) and headless Chrome WebGPU
//! (WGSL) — zero `unsafe`, zero silent CPU fallback.
//!
//! Uses pure-`u32`/`u64` IEEE-754 binary32 round-to-nearest-even arithmetic in
//! MSL and pure-`u32` (two-word `vec2<u32>` 64-bit) arithmetic in WGSL so
//! results match scalar CPU bit-for-bit across ALL GPU drivers — even when the
//! driver compiles with fast-math enabled (zero FMA contraction, zero FTZ, zero
//! approximate `sqrt`/`rcp`). Also keeps explicit FMA-mutant negative controls.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use slime_gpu::{
    BufferDesc, BufferUsage, CompiledGpuBundle, DispatchMode, GpuBackendDriver, GpuBackendKind,
    GpuDeviceClass, GpuDeviceInfo, GpuDeviceLimits, GpuError, GpuErrorKind, GpuFeatureFlags,
    MemoryKind, NativeGpuDriver, QueueId,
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

/// WGSL compute shader executing `count` columnar `PhysicsWorld`s with
/// pure-`u32` (two-word `vec2<u32>` 64-bit) IEEE-754 binary32 round-to-nearest-even
/// arithmetic — zero `f64`, zero `u64` extensions, immune to driver fast-math.
pub const PHYSICS_WGSL_SOURCE: &str = r#"
const BODIES: u32 = 8u;
const DT_BITS: u32 = 0x3c888889u;        // 1.0f / 60.0f
const DAMP_BITS: u32 = 0x3f7eb852u;      // 0.995f
const GRAVITY_Y_BITS: u32 = 0xc11ccccdu; // -9.8f
const BOUND_MIN_BITS: u32 = 0xc1000000u; // -8.0f
const BOUND_MAX_BITS: u32 = 0x41000000u; // +8.0f
const ZERO_BITS: u32 = 0x00000000u;
const ONE_BITS: u32 = 0x3f800000u;

fn fneg(a: u32) -> u32 { return a ^ 0x80000000u; }
fn fisnan(a: u32) -> bool { return (a & 0x7fffffffu) > 0x7f800000u; }
fn fkey(a: u32) -> u32 {
    if ((a & 0x7fffffffu) == 0u) { return 0x80000000u; }
    if ((a & 0x80000000u) != 0u) { return ~a; }
    return a | 0x80000000u;
}
fn fgt(a: u32, b: u32) -> bool { return !fisnan(a) && !fisnan(b) && fkey(a) > fkey(b); }
fn flt(a: u32, b: u32) -> bool { return !fisnan(a) && !fisnan(b) && fkey(a) < fkey(b); }
fn fle(a: u32, b: u32) -> bool { return !fisnan(a) && !fisnan(b) && fkey(a) <= fkey(b); }

fn clamp_b(x: u32, lo: u32, hi: u32) -> u32 {
    if (flt(x, lo)) { return lo; }
    if (fgt(x, hi)) { return hi; }
    return x;
}

// Unsigned 64-bit helpers encoded as vec2<u32>(lo, hi).
fn u64_mul32(a: u32, b: u32) -> vec2<u32> {
    let a0 = a & 0xffffu;
    let a1 = a >> 16u;
    let b0 = b & 0xffffu;
    let b1 = b >> 16u;
    let p00 = a0 * b0;
    let p01 = a0 * b1;
    let p10 = a1 * b0;
    let p11 = a1 * b1;
    let mid = (p00 >> 16u) + (p01 & 0xffffu) + (p10 & 0xffffu);
    let lo = (p00 & 0xffffu) | ((mid & 0xffffu) << 16u);
    let hi = p11 + (p01 >> 16u) + (p10 >> 16u) + (mid >> 16u);
    return vec2<u32>(lo, hi);
}

fn u64_ge(a: vec2<u32>, b: vec2<u32>) -> bool {
    return a.y > b.y || (a.y == b.y && a.x >= b.x);
}

fn u64_add(a: vec2<u32>, b: vec2<u32>) -> vec2<u32> {
    let lo = a.x + b.x;
    let carry = select(0u, 1u, lo < a.x);
    return vec2<u32>(lo, a.y + b.y + carry);
}

fn u64_sub(a: vec2<u32>, b: vec2<u32>) -> vec2<u32> {
    let borrow = select(0u, 1u, a.x < b.x);
    return vec2<u32>(a.x - b.x, a.y - b.y - borrow);
}

fn u64_shr1(a: vec2<u32>) -> vec2<u32> {
    return vec2<u32>((a.x >> 1u) | (a.y << 31u), a.y >> 1u);
}

fn u64_shr2(a: vec2<u32>) -> vec2<u32> {
    return vec2<u32>((a.x >> 2u) | (a.y << 30u), a.y >> 2u);
}

fn u64_shr_u32(a: vec2<u32>, sh: u32) -> u32 {
    if (sh == 0u) { return a.x; }
    if (sh < 32u) { return (a.x >> sh) | (a.y << (32u - sh)); }
    if (sh == 32u) { return a.y; }
    if (sh < 64u) { return a.y >> (sh - 32u); }
    return 0u;
}

fn u64_rem_nonzero(a: vec2<u32>, sh: u32) -> bool {
    if (sh == 0u) { return false; }
    if (sh < 32u) { return (a.x & ((1u << sh) - 1u)) != 0u; }
    if (sh == 32u) { return a.x != 0u; }
    if (sh < 64u) {
        let hi_mask = (1u << (sh - 32u)) - 1u;
        return a.x != 0u || (a.y & hi_mask) != 0u;
    }
    return a.x != 0u || a.y != 0u;
}

fn u64_bit(a: vec2<u32>, idx: u32) -> bool {
    if (idx < 32u) { return ((a.x >> idx) & 1u) != 0u; }
    if (idx < 64u) { return ((a.y >> (idx - 32u)) & 1u) != 0u; }
    return false;
}

fn fadd_rn(a_in: u32, b_in: u32) -> u32 {
    var sa = a_in & 0x80000000u;
    var sb = b_in & 0x80000000u;
    var xa = a_in & 0x7fffffffu;
    var xb = b_in & 0x7fffffffu;
    if (xa > 0x7f800000u || xb > 0x7f800000u) { return 0x7fc00000u; }
    if (xa == 0x7f800000u || xb == 0x7f800000u) {
        if (xa == 0x7f800000u && xb == 0x7f800000u && sa != sb) { return 0x7fc00000u; }
        return select(b_in, a_in, xa == 0x7f800000u);
    }
    if (xa == 0u && xb == 0u) { return sa & sb; }
    if (xa == 0u) { return b_in; }
    if (xb == 0u) { return a_in; }
    if (xb > xa) {
        let tx = xa; xa = xb; xb = tx;
        let ts = sa; sa = sb; sb = ts;
    }
    var ea = i32(xa >> 23u);
    var eb = i32(xb >> 23u);
    var ma = (xa & 0x7fffffu) | select(0u, 0x800000u, ea != 0);
    var mb = (xb & 0x7fffffu) | select(0u, 0x800000u, eb != 0);
    if (ea == 0) { ea = 1; }
    if (eb == 0) { eb = 1; }
    ma = ma << 3u;
    mb = mb << 3u;
    let diff = u32(ea - eb);
    if (diff > 27u) {
        mb = select(0u, 1u, mb != 0u);
    } else if (diff > 0u) {
        let mask = (1u << diff) - 1u;
        let st = select(0u, 1u, (mb & mask) != 0u);
        mb = (mb >> diff) | st;
    }
    var sum: u32 = 0u;
    var er = ea;
    if (sa == sb) {
        sum = ma + mb;
        if (sum >= (1u << 27u)) {
            let st = sum & 1u;
            sum = (sum >> 1u) | st;
            er = er + 1;
        }
    } else {
        sum = ma - mb;
        if (sum == 0u) { return 0u; }
        if (sum < (1u << 26u)) {
            let lz = countLeadingZeros(sum);
            let need = select(0u, lz - 5u, lz > 5u);
            let max_sh = u32(er - 1);
            let sh = min(need, max_sh);
            sum = sum << sh;
            er = er - i32(sh);
        }
    }
    let is_sub = sum < (1u << 26u);
    if (is_sub) { er = 0; }
    let grs = sum & 7u;
    var mant = sum >> 3u;
    if (grs > 4u || (grs == 4u && (mant & 1u) != 0u)) {
        mant = mant + 1u;
        if (is_sub && mant >= 0x800000u) {
            er = 1;
        } else if (mant >= 0x1000000u) {
            mant = mant >> 1u;
            er = er + 1;
        }
    }
    if (er >= 255) { return sa | 0x7f800000u; }
    if (er == 0) { return sa | mant; }
    return sa | (u32(er) << 23u) | (mant & 0x7fffffu);
}

fn fsub_rn(a: u32, b: u32) -> u32 { return fadd_rn(a, fneg(b)); }

fn fmul_rn(a: u32, b: u32) -> u32 {
    let sign = (a ^ b) & 0x80000000u;
    let xa = a & 0x7fffffffu;
    let xb = b & 0x7fffffffu;
    if (xa > 0x7f800000u || xb > 0x7f800000u) { return 0x7fc00000u; }
    if ((xa == 0x7f800000u && xb == 0u) || (xb == 0x7f800000u && xa == 0u)) { return 0x7fc00000u; }
    if (xa == 0x7f800000u || xb == 0x7f800000u) { return sign | 0x7f800000u; }
    if (xa == 0u || xb == 0u) { return sign; }
    var ea = i32(xa >> 23u);
    var eb = i32(xb >> 23u);
    var ma = xa & 0x7fffffu;
    var mb = xb & 0x7fffffu;
    if (ea == 0) {
        let lz = countLeadingZeros(ma) - 8u;
        ma = ma << lz;
        ea = 1 - i32(lz);
    } else {
        ma = ma | 0x800000u;
    }
    if (eb == 0) {
        let lz = countLeadingZeros(mb) - 8u;
        mb = mb << lz;
        eb = 1 - i32(lz);
    } else {
        mb = mb | 0x800000u;
    }
    let p = u64_mul32(ma, mb);
    let hi = select(0u, 1u, (p.y & 0x8000u) != 0u);
    var er = ea + eb - 127 + i32(hi);
    var sh = 23 + i32(hi);
    if (er <= 0) {
        let sub = 1 - er;
        if (sub > 26) { return sign; }
        sh = sh + sub;
        er = 0;
    }
    if (er >= 255) { return sign | 0x7f800000u; }
    let shu = u32(sh);
    var mant = u64_shr_u32(p, shu);
    let half_set = u64_bit(p, shu - 1u);
    let low_nz = u64_rem_nonzero(p, shu - 1u);
    if (half_set && (low_nz || (mant & 1u) != 0u)) {
        mant = mant + 1u;
        if (er == 0 && mant >= 0x800000u) {
            er = 1;
        } else if (mant >= 0x1000000u) {
            mant = mant >> 1u;
            er = er + 1;
            if (er >= 255) { return sign | 0x7f800000u; }
        }
    }
    if (er == 0) { return sign | mant; }
    return sign | (u32(er) << 23u) | (mant & 0x7fffffu);
}

fn fdiv_rn(a: u32, b: u32) -> u32 {
    let sign = (a ^ b) & 0x80000000u;
    let xa = a & 0x7fffffffu;
    let xb = b & 0x7fffffffu;
    if (xa > 0x7f800000u || xb > 0x7f800000u) { return 0x7fc00000u; }
    if ((xa == 0x7f800000u && xb == 0x7f800000u) || (xa == 0u && xb == 0u)) { return 0x7fc00000u; }
    if (xa == 0x7f800000u || xb == 0u) { return sign | 0x7f800000u; }
    if (xa == 0u || xb == 0x7f800000u) { return sign; }
    var ea = i32(xa >> 23u);
    var eb = i32(xb >> 23u);
    var ma = xa & 0x7fffffu;
    var mb = xb & 0x7fffffu;
    if (ea == 0) { let lz = countLeadingZeros(ma) - 8u; ma = ma << lz; ea = 1 - i32(lz); } else { ma = ma | 0x800000u; }
    if (eb == 0) { let lz = countLeadingZeros(mb) - 8u; mb = mb << lz; eb = 1 - i32(lz); } else { mb = mb | 0x800000u; }
    var er = ea - eb + 127;
    var rem = ma;
    if (ma < mb) {
        rem = rem << 1u;
        er = er - 1;
    }
    if (er >= 255) { return sign | 0x7f800000u; }
    if (er < -24) { return sign; }
    var q: u32 = 1u << 24u;
    rem = rem - mb;
    for (var i: u32 = 0u; i < 24u; i = i + 1u) {
        rem = rem << 1u;
        if (rem >= mb) {
            rem = rem - mb;
            q = q | (1u << (23u - i));
        }
    }
    var st = select(0u, 1u, rem != 0u);
    if (er <= 0) {
        let sub = u32(1 - er);
        let qmask = (1u << sub) - 1u;
        st = st | select(0u, 1u, (q & qmask) != 0u);
        q = q >> sub;
        er = 0;
    }
    var mant = q >> 1u;
    if ((q & 1u) != 0u && (st != 0u || (mant & 1u) != 0u)) {
        mant = mant + 1u;
        if (er == 0 && mant >= 0x800000u) {
            er = 1;
        } else if (mant >= 0x1000000u) {
            mant = mant >> 1u;
            er = er + 1;
            if (er >= 255) { return sign | 0x7f800000u; }
        }
    }
    if (er == 0) { return sign | mant; }
    return sign | (u32(er) << 23u) | (mant & 0x7fffffu);
}

fn fsqrt_rn(a: u32) -> u32 {
    if (a == 0u || a == 0x80000000u) { return a; }
    if ((a & 0x7fffffffu) > 0x7f800000u) { return 0x7fc00000u; }
    if ((a & 0x80000000u) != 0u) { return 0x7fc00000u; }
    if (a == 0x7f800000u) { return a; }
    var e = i32(a >> 23u);
    var m = a & 0x7fffffu;
    if (e == 0) { let lz = countLeadingZeros(m) - 8u; m = m << lz; e = 1 - i32(lz); } else { m = m | 0x800000u; }
    var eu = e - 127;
    if ((eu & 1) != 0) { m = m << 1u; eu = eu - 1; }
    var er = (eu >> 1u) + 127;
    var rem = vec2<u32>(m << 25u, m >> 7u);
    var res = vec2<u32>(0u, 0u);
    var bit = vec2<u32>(0u, 1u << 16u);
    while (bit.x != 0u || bit.y != 0u) {
        let rb = u64_add(res, bit);
        if (u64_ge(rem, rb)) {
            rem = u64_sub(rem, rb);
            res = u64_add(u64_shr1(res), bit);
        } else {
            res = u64_shr1(res);
        }
        bit = u64_shr2(bit);
    }
    let q = res.x;
    var mant = q >> 1u;
    if ((q & 1u) != 0u && ((rem.x | rem.y) != 0u || (mant & 1u) != 0u)) {
        mant = mant + 1u;
        if (mant >= 0x1000000u) {
            mant = mant >> 1u;
            er = er + 1;
        }
    }
    return (u32(er) << 23u) | (mant & 0x7fffffu);
}

@group(0) @binding(0) var<storage, read> in_cols: array<u32>;
@group(0) @binding(1) var<storage, read_write> out_cols: array<u32>;
@group(0) @binding(2) var<uniform> params: vec4<u32>;

@compute @workgroup_size(256, 1, 1)
fn slime_forks_physics(@builtin(global_invocation_id) gid3: vec3<u32>) {
    let gid = gid3.x;
    let count = params.x;
    let ticks = params.y;
    if (gid >= count) { return; }

    let gx = in_cols[gid];
    let gdt_x = fmul_rn(gx, DT_BITS);
    let gdt_y = fmul_rn(GRAVITY_Y_BITS, DT_BITS);
    let damp = clamp_b(DAMP_BITS, ZERO_BITS, ONE_BITS);

    var px: array<u32, 8>;
    var py: array<u32, 8>;
    var vx: array<u32, 8>;
    var vy: array<u32, 8>;
    var rad: array<u32, 8>;
    var inv_m: array<u32, 8>;
    var rest: array<u32, 8>;
    for (var i: u32 = 0u; i < BODIES; i = i + 1u) {
        let f = 1u + i * 7u;
        px[i] = in_cols[f * count + gid];
        py[i] = in_cols[(f + 1u) * count + gid];
        vx[i] = in_cols[(f + 2u) * count + gid];
        vy[i] = in_cols[(f + 3u) * count + gid];
        rad[i] = in_cols[(f + 4u) * count + gid];
        inv_m[i] = in_cols[(f + 5u) * count + gid];
        rest[i] = in_cols[(f + 6u) * count + gid];
    }

    for (var t: u32 = 0u; t < ticks; t = t + 1u) {
        for (var i: u32 = 0u; i < BODIES; i = i + 1u) {
            if (fgt(inv_m[i], ZERO_BITS)) {
                vx[i] = fmul_rn(fadd_rn(vx[i], gdt_x), damp);
                vy[i] = fmul_rn(fadd_rn(vy[i], gdt_y), damp);
                px[i] = fadd_rn(px[i], fmul_rn(vx[i], DT_BITS));
                py[i] = fadd_rn(py[i], fmul_rn(vy[i], DT_BITS));
            }
        }
        for (var i: u32 = 0u; i < BODIES; i = i + 1u) {
            for (var j: u32 = i + 1u; j < BODIES; j = j + 1u) {
                let inv_sum = fadd_rn(inv_m[i], inv_m[j]);
                if (!fgt(inv_sum, ZERO_BITS)) { continue; }
                let dx = fsub_rn(px[j], px[i]);
                let dy = fsub_rn(py[j], py[i]);
                let dist_sq = fadd_rn(fmul_rn(dx, dx), fmul_rn(dy, dy));
                let min_dist = fadd_rn(rad[i], rad[j]);
                if (!fgt(min_dist, ZERO_BITS) || !flt(dist_sq, fmul_rn(min_dist, min_dist))) { continue; }
                var nx = ONE_BITS;
                var ny = ZERO_BITS;
                var dist = ZERO_BITS;
                if (fgt(dist_sq, ZERO_BITS)) {
                    dist = fsqrt_rn(dist_sq);
                    nx = fdiv_rn(dx, dist);
                    ny = fdiv_rn(dy, dist);
                }
                let pen = fsub_rn(min_dist, dist);
                let s_a = fmul_rn(pen, fdiv_rn(inv_m[i], inv_sum));
                let s_b = fmul_rn(pen, fdiv_rn(inv_m[j], inv_sum));
                px[i] = fsub_rn(px[i], fmul_rn(nx, s_a));
                py[i] = fsub_rn(py[i], fmul_rn(ny, s_a));
                px[j] = fadd_rn(px[j], fmul_rn(nx, s_b));
                py[j] = fadd_rn(py[j], fmul_rn(ny, s_b));

                let rvx = fsub_rn(vx[j], vx[i]);
                let rvy = fsub_rn(vy[j], vy[i]);
                let vn = fadd_rn(fmul_rn(rvx, nx), fmul_rn(rvy, ny));
                if (flt(vn, ZERO_BITS)) {
                    let min_r = select(rest[j], rest[i], fle(rest[i], rest[j]));
                    let e = clamp_b(min_r, ZERO_BITS, ONE_BITS);
                    let jj = fdiv_rn(fmul_rn(fneg(fadd_rn(ONE_BITS, e)), vn), inv_sum);
                    let ix = fmul_rn(nx, jj);
                    let iy = fmul_rn(ny, jj);
                    vx[i] = fsub_rn(vx[i], fmul_rn(ix, inv_m[i]));
                    vy[i] = fsub_rn(vy[i], fmul_rn(iy, inv_m[i]));
                    vx[j] = fadd_rn(vx[j], fmul_rn(ix, inv_m[j]));
                    vy[j] = fadd_rn(vy[j], fmul_rn(iy, inv_m[j]));
                }
            }
        }
        for (var i: u32 = 0u; i < BODIES; i = i + 1u) {
            if (!fgt(inv_m[i], ZERO_BITS)) { continue; }
            let e = clamp_b(rest[i], ZERO_BITS, ONE_BITS);
            if (flt(fsub_rn(px[i], rad[i]), BOUND_MIN_BITS)) {
                px[i] = fadd_rn(BOUND_MIN_BITS, rad[i]);
                if (flt(vx[i], ZERO_BITS)) { vx[i] = fmul_rn(fneg(vx[i]), e); }
            } else if (fgt(fadd_rn(px[i], rad[i]), BOUND_MAX_BITS)) {
                px[i] = fsub_rn(BOUND_MAX_BITS, rad[i]);
                if (fgt(vx[i], ZERO_BITS)) { vx[i] = fmul_rn(fneg(vx[i]), e); }
            }
            if (flt(fsub_rn(py[i], rad[i]), BOUND_MIN_BITS)) {
                py[i] = fadd_rn(BOUND_MIN_BITS, rad[i]);
                if (flt(vy[i], ZERO_BITS)) { vy[i] = fmul_rn(fneg(vy[i]), e); }
            } else if (fgt(fadd_rn(py[i], rad[i]), BOUND_MAX_BITS)) {
                py[i] = fsub_rn(BOUND_MAX_BITS, rad[i]);
                if (fgt(vy[i], ZERO_BITS)) { vy[i] = fmul_rn(fneg(vy[i]), e); }
            }
        }
    }

    out_cols[gid] = gx;
    for (var i: u32 = 0u; i < BODIES; i = i + 1u) {
        let f = 1u + i * 7u;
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

/// FMA-contracted WGSL negative-control shader proving bit-exact comparison detects drift.
pub const PHYSICS_WGSL_FMA_MUTANT: &str = r#"
const BODIES: u32 = 8u;
const DT: f32 = 1.0 / 60.0;
const DAMP: f32 = 0.995;
const GRAVITY_Y: f32 = -9.8;

@group(0) @binding(0) var<storage, read> in_cols: array<f32>;
@group(0) @binding(1) var<storage, read_write> out_cols: array<f32>;
@group(0) @binding(2) var<uniform> params: vec4<u32>;

@compute @workgroup_size(256, 1, 1)
fn slime_forks_physics_mutant(@builtin(global_invocation_id) gid3: vec3<u32>) {
    let gid = gid3.x;
    let count = params.x;
    let ticks = params.y;
    if (gid >= count) { return; }
    let gx = in_cols[gid];
    let gdt_x = gx * DT;
    let gdt_y = GRAVITY_Y * DT;
    var px: array<f32, 8>;
    var py: array<f32, 8>;
    var vx: array<f32, 8>;
    var vy: array<f32, 8>;
    var rad: array<f32, 8>;
    var inv_m: array<f32, 8>;
    var rest: array<f32, 8>;
    for (var i: u32 = 0u; i < BODIES; i = i + 1u) {
        let f = 1u + i * 7u;
        px[i] = in_cols[f * count + gid];
        py[i] = in_cols[(f + 1u) * count + gid];
        vx[i] = in_cols[(f + 2u) * count + gid];
        vy[i] = in_cols[(f + 3u) * count + gid];
        rad[i] = in_cols[(f + 4u) * count + gid];
        inv_m[i] = in_cols[(f + 5u) * count + gid];
        rest[i] = in_cols[(f + 6u) * count + gid];
    }
    for (var t: u32 = 0u; t < ticks; t = t + 1u) {
        for (var i: u32 = 0u; i < BODIES; i = i + 1u) {
            if (inv_m[i] > 0.0) {
                vx[i] = (vx[i] + gdt_x) * DAMP;
                vy[i] = (vy[i] + gdt_y) * DAMP;
                px[i] = fma(vx[i], DT, px[i]);
                py[i] = fma(vy[i], DT, py[i]);
            }
        }
    }
    out_cols[gid] = gx;
    for (var i: u32 = 0u; i < BODIES; i = i + 1u) {
        let f = 1u + i * 7u;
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
    /// Hardware device metadata from the native runtime or WebGPU adapter probe.
    pub device: GpuDeviceInfo,
    /// Number of worlds simulated.
    pub count: usize,
    /// Ticks per world.
    pub ticks: u32,
    /// Hardware kernel execution time (`cb.GPUEndTime - cb.GPUStartTime` when available).
    pub gpu_kernel_ns: Option<u64>,
    /// Total host wall-clock time including upload, dispatch, wait, and readback.
    pub total_wall_ns: u64,
    /// Total bytes uploaded + read back.
    pub transfer_bytes: u64,
    /// Unpacked final world states.
    pub worlds: Vec<PhysicsWorld>,
}

/// Opt-in Metal shader math compilation mode mapped to `slime_gpu_metal`'s
/// `MATH_MODE` command (`default` preserves exact pure-`u32` shaders untouched;
/// `safe` enables `MTLMathModeSafe` + `MTLMathFloatingPointFunctionsPrecise`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MetalMathMode {
    /// Leave `MTLCompileOptions` unset (`nil`).
    #[default]
    Default,
    /// Non-contracted hardware floating point (`MTLMathModeSafe` +
    /// `#pragma clang fp contract(off)`). Note: Apple Silicon GPU hardware
    /// still flushes subnormal `f32` results to zero (FTZ) on native `float`
    /// `+`/`-`/`*`; use [`PHYSICS_MSL_SOURCE`] (pure-`u32` soft-float) when
    /// subnormal-exact IEEE-754 parity is required.
    Safe,
    /// Driver fast math (explicit opt-in only; never used for exact parity).
    Fast,
}

impl MetalMathMode {
    /// Protocol mode string passed to `NativeGpuDriver::set_math_mode`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Safe => "safe",
            Self::Fast => "fast",
        }
    }
}

/// Hybrid hardware `f32` physics compute shader for opt-in
/// [`MetalMathMode::Safe`]: disables FMA contraction via
/// `#pragma clang fp contract(off)` (because Metal 4 `MTLMathModeSafe` alone
/// still contracts `a * b + c` on Apple Silicon!), runs `+`, `-`, `*`, and
/// comparisons on native hardware `float` (**FTZ on subnormals** on Apple GPUs —
/// `MTLCompileOptions` exposes no denorm-preserve flag), and computes `sqrt`
/// and `/` via exact round-to-nearest-even `fsqrt_exact`/`fdiv_exact`.
/// [`PHYSICS_MSL_SOURCE`] (pure-`u32` soft-float) remains the sole
/// subnormal-exact, fast-math-immune default.
pub const PHYSICS_MSL_NATIVE_F32_SOURCE: &str = r#"#pragma clang fp contract(off)
#include <metal_stdlib>
using namespace metal;

constant uint BODIES = 8;
constant float DT = 1.0f / 60.0f;
constant float DAMP = 0.995f;
constant float GRAVITY_Y = -9.8f;
constant float BOUND_MIN = -8.0f;
constant float BOUND_MAX = 8.0f;

static inline float clamp_b(float x, float lo, float hi) {
    if (x < lo) return lo;
    if (x > hi) return hi;
    return x;
}

static inline float fdiv_exact(float af, float bf) {
    uint a = as_type<uint>(af);
    uint b = as_type<uint>(bf);
    uint sign = (a ^ b) & 0x80000000u;
    uint xa = a & 0x7fffffffu;
    uint xb = b & 0x7fffffffu;
    if (xa > 0x7f800000u || xb > 0x7f800000u) return as_type<float>(0x7fc00000u);
    if ((xa == 0x7f800000u && xb == 0x7f800000u) || (xa == 0u && xb == 0u)) return as_type<float>(0x7fc00000u);
    if (xa == 0x7f800000u || xb == 0u) return as_type<float>(sign | 0x7f800000u);
    if (xa == 0u || xb == 0x7f800000u) return as_type<float>(sign);
    int ea = int(xa >> 23u);
    int eb = int(xb >> 23u);
    uint ma = xa & 0x7fffffu;
    uint mb = xb & 0x7fffffu;
    if (ea == 0) { uint lz = clz(ma) - 8u; ma <<= lz; ea = 1 - int(lz); } else { ma |= 0x800000u; }
    if (eb == 0) { uint lz = clz(mb) - 8u; mb <<= lz; eb = 1 - int(lz); } else { mb |= 0x800000u; }
    int er = ea - eb + 127;
    ulong num = ulong(ma);
    ulong den = ulong(mb);
    ulong q = 0UL;
    if (num >= den) {
        q = 1UL;
        num -= den;
    } else {
        er -= 1;
        num <<= 1u;
        q = 1UL;
        num -= den;
    }
    for (uint k = 0; k < 25u; k++) {
        num <<= 1u;
        q <<= 1u;
        if (num >= den) {
            q |= 1UL;
            num -= den;
        }
    }
    if (num != 0UL) q |= 1UL;
    if (er <= 0) {
        int sub = 1 - er;
        if (sub > 27) return as_type<float>(sign);
        ulong mask = (1UL << uint(sub)) - 1UL;
        ulong st = ((q & mask) != 0UL) ? 1UL : 0UL;
        q = (q >> uint(sub)) | st;
        er = 0;
    }
    if (er >= 255) return as_type<float>(sign | 0x7f800000u);
    uint gr = uint(q & 3UL);
    uint mant = uint(q >> 2u);
    if (gr > 2u || (gr == 2u && (mant & 1u) != 0u)) {
        mant += 1u;
        if (er == 0 && mant >= 0x800000u) {
            er = 1;
        } else if (mant >= 0x1000000u) {
            mant >>= 1u;
            er += 1;
            if (er >= 255) return as_type<float>(sign | 0x7f800000u);
        }
    }
    if (er == 0) return as_type<float>(sign | mant);
    return as_type<float>(sign | (uint(er) << 23u) | (mant & 0x7fffffu));
}

static inline float fsqrt_exact(float af) {
    uint a = as_type<uint>(af);
    if (a == 0u || a == 0x80000000u) return af;
    uint xa = a & 0x7fffffffu;
    if ((a & 0x80000000u) != 0u || xa > 0x7f800000u) return as_type<float>(0x7fc00000u);
    if (xa == 0x7f800000u) return af;
    int e = int(xa >> 23u);
    uint m = xa & 0x7fffffu;
    if (e == 0) {
        uint lz = clz(m) - 8u;
        m <<= lz;
        e = 1 - int(lz);
    } else {
        m |= 0x800000u;
    }
    int eu = e - 127;
    if ((eu & 1) != 0) {
        m <<= 1u;
        eu -= 1;
    }
    int er = (eu >> 1) + 127;
    ulong n = ulong(m) << 27u;
    ulong r = 0UL;
    ulong bit = 1UL << 50u;
    while (bit > n) bit >>= 2u;
    while (bit != 0UL) {
        if (n >= r + bit) {
            n -= r + bit;
            r = (r >> 1u) + bit;
        } else {
            r >>= 1u;
        }
        bit >>= 2u;
    }
    if (n != 0UL) r |= 1UL;
    uint gr = uint(r & 3UL);
    uint mant = uint(r >> 2u);
    if (gr > 2u || (gr == 2u && (mant & 1u) != 0u)) {
        mant += 1u;
        if (mant >= 0x1000000u) {
            mant >>= 1u;
            er += 1;
        }
    }
    return as_type<float>((uint(er) << 23u) | (mant & 0x7fffffu));
}

kernel void slime_forks_physics_native_f32(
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
                px[i] = px[i] + vx[i] * DT;
                py[i] = py[i] + vy[i] * DT;
            }
        }
        for (uint i = 0; i < BODIES; i++) {
            for (uint j = i + 1u; j < BODIES; j++) {
                float inv_sum = inv_m[i] + inv_m[j];
                if (!(inv_sum > 0.0f)) continue;
                float dx = px[j] - px[i];
                float dy = py[j] - py[i];
                float dist_sq = dx * dx + dy * dy;
                float min_dist = rad[i] + rad[j];
                if (!(min_dist > 0.0f && dist_sq < min_dist * min_dist)) continue;
                float nx = 1.0f;
                float ny = 0.0f;
                float dist = 0.0f;
                if (dist_sq > 0.0f) {
                    dist = fsqrt_exact(dist_sq);
                    nx = fdiv_exact(dx, dist);
                    ny = fdiv_exact(dy, dist);
                }
                float pen = min_dist - dist;
                float s_a = pen * fdiv_exact(inv_m[i], inv_sum);
                float s_b = pen * fdiv_exact(inv_m[j], inv_sum);
                px[i] = px[i] - nx * s_a;
                py[i] = py[i] - ny * s_a;
                px[j] = px[j] + nx * s_b;
                py[j] = py[j] + ny * s_b;

                float rvx = vx[j] - vx[i];
                float rvy = vy[j] - vy[i];
                float vn = rvx * nx + rvy * ny;
                if (vn < 0.0f) {
                    float min_r = (rest[i] <= rest[j]) ? rest[i] : rest[j];
                    float e = clamp_b(min_r, 0.0f, 1.0f);
                    float jj = fdiv_exact(-(1.0f + e) * vn, inv_sum);
                    float ix = nx * jj;
                    float iy = ny * jj;
                    vx[i] = vx[i] - ix * inv_m[i];
                    vy[i] = vy[i] - iy * inv_m[i];
                    vx[j] = vx[j] + ix * inv_m[j];
                    vy[j] = vy[j] + iy * inv_m[j];
                }
            }
        }
        for (uint i = 0; i < BODIES; i++) {
            if (!(inv_m[i] > 0.0f)) continue;
            float e = clamp_b(rest[i], 0.0f, 1.0f);
            if ((px[i] - rad[i]) < BOUND_MIN) {
                px[i] = BOUND_MIN + rad[i];
                if (vx[i] < 0.0f) vx[i] = (-vx[i]) * e;
            } else if ((px[i] + rad[i]) > BOUND_MAX) {
                px[i] = BOUND_MAX - rad[i];
                if (vx[i] > 0.0f) vx[i] = (-vx[i]) * e;
            }
            if ((py[i] - rad[i]) < BOUND_MIN) {
                py[i] = BOUND_MIN + rad[i];
                if (vy[i] < 0.0f) vy[i] = (-vy[i]) * e;
            } else if ((py[i] + rad[i]) > BOUND_MAX) {
                py[i] = BOUND_MAX - rad[i];
                if (vy[i] > 0.0f) vy[i] = (-vy[i]) * e;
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

/// Measured output from executing a compiler-lowered [`CompiledGpuBundle`] on Metal.
#[derive(Clone, Debug)]
pub struct CompiledGpuForkRun {
    /// Hardware device metadata from the native Metal runtime probe.
    pub device: GpuDeviceInfo,
    /// Number of fork lanes dispatched.
    pub count: u32,
    /// Hardware kernel execution time (`cb.GPUEndTime - cb.GPUStartTime` when available).
    pub gpu_kernel_ns: Option<u64>,
    /// Total host wall-clock time including upload, dispatch, wait, and readback.
    pub total_wall_ns: u64,
    /// Total bytes uploaded + read back.
    pub transfer_bytes: u64,
    /// Raw little-endian output column bytes read back from the GPU.
    pub output_bytes: Vec<u8>,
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
    run_physics_metal_gpu_with_math_mode(
        runtime_binary,
        worlds,
        ticks,
        entry_name,
        shader_source,
        MetalMathMode::Default,
    )
}

/// Run `worlds` through `slime_gpu_metal` with an explicit [`MetalMathMode`].
/// Never falls back to CPU on error.
pub fn run_physics_metal_gpu_with_math_mode(
    runtime_binary: &Path,
    worlds: &[PhysicsWorld],
    ticks: u32,
    entry_name: &str,
    shader_source: &str,
    math_mode: MetalMathMode,
) -> Result<GpuForkRun, GpuError> {
    run_physics_native_gpu(
        runtime_binary,
        GpuBackendKind::Metal,
        worlds,
        ticks,
        entry_name,
        shader_source.as_bytes(),
        Some(math_mode),
    )
}

/// Dispatch a compiler-lowered pointwise [`CompiledGpuBundle`] (for example from
/// surface `forks(...)` -> `lower_mir_fn_to_gpu` -> `compile_gpu_module`) on a
/// live Apple Metal runtime. Always compiles/validates the pipeline even when
/// `count == 0`, and never falls back to CPU on error.
pub fn dispatch_compiled_fork_metal(
    runtime_binary: &Path,
    bundle: &CompiledGpuBundle,
    inputs: &[&[u8]],
    count: u32,
    output_byte_size: u64,
    math_mode: MetalMathMode,
) -> Result<CompiledGpuForkRun, GpuError> {
    let entry = bundle.manifest.entry_points.first().ok_or_else(|| {
        GpuError::new(
            GpuErrorKind::ShaderInvalid,
            "compiled GPU bundle has no entry points",
        )
    })?;
    let expected_inputs = entry
        .pointwise
        .as_ref()
        .map(|pw| pw.inputs.len())
        .unwrap_or(inputs.len());
    if inputs.len() != expected_inputs {
        return Err(GpuError::new(
            GpuErrorKind::Validation,
            format!(
                "fork GPU kernel `{}` expects {expected_inputs} input buffers, got {}",
                entry.source_name,
                inputs.len()
            ),
        ));
    }
    if inputs.len() + 2 > 30 {
        return Err(GpuError::new(
            GpuErrorKind::Validation,
            format!(
                "fork GPU kernel `{}` requires {} Metal buffer slots (max 30)",
                entry.source_name,
                inputs.len() + 2
            ),
        ));
    }
    let width = entry
        .pointwise
        .as_ref()
        .map(|pw| pw.width)
        .unwrap_or(64)
        .max(1);
    let mut driver = NativeGpuDriver::spawn(runtime_binary)?;
    let device = driver.device_info().clone();
    if device.backend != GpuBackendKind::Metal {
        return Err(GpuError::new(
            GpuErrorKind::Validation,
            format!(
                "expected Metal backend from {}, got {:?}",
                runtime_binary.display(),
                device.backend
            ),
        ));
    }
    driver.set_math_mode(math_mode.as_str())?;
    let msl_src = if math_mode == MetalMathMode::Safe
        && !bundle.shaders.msl.starts_with("#pragma clang fp contract(off)")
    {
        format!("#pragma clang fp contract(off)\n{}", bundle.shaders.msl)
    } else {
        bundle.shaders.msl.clone()
    };
    driver.compile_pipeline(
        1,
        &entry.msl_name,
        [width, 1, 1],
        msl_src.as_bytes(),
    )?;
    if count == 0 {
        return Ok(CompiledGpuForkRun {
            device,
            count: 0,
            gpu_kernel_ns: Some(0),
            total_wall_ns: 0,
            transfer_bytes: 0,
            output_bytes: Vec::new(),
        });
    }
    let usage = BufferUsage::STORAGE
        .union(BufferUsage::COPY_DST)
        .union(BufferUsage::COPY_SRC);
    let wall_start = Instant::now();
    let mut bindings = Vec::with_capacity(inputs.len() + 2);
    let mut transfer_bytes = 0u64;
    for (idx, bytes) in inputs.iter().enumerate() {
        if bytes.is_empty() {
            return Err(GpuError::new(
                GpuErrorKind::Validation,
                format!("input buffer {idx} is empty for count={count}"),
            ));
        }
        let bid = (idx + 1) as u32;
        driver.alloc_buffer(
            bid,
            &BufferDesc {
                label: format!("fork_in_{idx}"),
                byte_size: bytes.len() as u64,
                usage,
                memory: MemoryKind::DeviceLocal,
            },
        )?;
        driver.write_buffer(bid, 0, bytes)?;
        transfer_bytes += bytes.len() as u64;
        bindings.push((bid, 0));
    }
    let out_id = (inputs.len() + 1) as u32;
    driver.alloc_buffer(
        out_id,
        &BufferDesc {
            label: "fork_out".into(),
            byte_size: output_byte_size.max(4),
            usage,
            memory: MemoryKind::DeviceLocal,
        },
    )?;
    bindings.push((out_id, 0));
    let cnt_id = out_id + 1;
    let mut cnt_bytes = [0u8; 16];
    cnt_bytes[0..4].copy_from_slice(&count.to_le_bytes());
    driver.alloc_buffer(
        cnt_id,
        &BufferDesc {
            label: "fork_count".into(),
            byte_size: 16,
            usage: BufferUsage::UNIFORM.union(BufferUsage::COPY_DST),
            memory: MemoryKind::DeviceLocal,
        },
    )?;
    driver.write_buffer(cnt_id, 0, &cnt_bytes)?;
    transfer_bytes += cnt_bytes.len() as u64;
    bindings.push((cnt_id, 0));
    let (_fence, gpu_kernel_ns) = driver.submit_dispatch(
        QueueId(0),
        1,
        DispatchMode::Direct([count.div_ceil(width), 1, 1]),
        &bindings,
        &[],
        true,
        false,
    )?;
    let output_bytes = driver.read_buffer(out_id, 0, output_byte_size)?;
    transfer_bytes += output_bytes.len() as u64;
    let total_wall_ns = wall_start.elapsed().as_nanos() as u64;
    for bid in 1..=cnt_id {
        let _ = driver.release_buffer(bid);
    }
    Ok(CompiledGpuForkRun {
        device,
        count,
        gpu_kernel_ns,
        total_wall_ns,
        transfer_bytes,
        output_bytes,
    })
}

/// Run `worlds` through `slime_gpu_vulkan` using validated SPIR-V compute bytes.
/// Enforces Vulkan backend identity and SPIR-V magic/alignment; never falls back to CPU.
pub fn run_physics_vulkan_gpu(
    runtime_binary: &Path,
    worlds: &[PhysicsWorld],
    ticks: u32,
    entry_name: &str,
    spirv_bytes: &[u8],
) -> Result<GpuForkRun, GpuError> {
    validate_spirv_bytes(spirv_bytes)?;
    run_physics_native_gpu(
        runtime_binary,
        GpuBackendKind::Vulkan,
        worlds,
        ticks,
        entry_name,
        spirv_bytes,
        None,
    )
}

fn validate_spirv_bytes(spirv: &[u8]) -> Result<(), GpuError> {
    if spirv.len() < 20 || spirv.len() % 4 != 0 {
        return Err(GpuError::new(
            GpuErrorKind::ShaderInvalid,
            format!("invalid SPIR-V byte length {} (must be >= 20 and multiple of 4)", spirv.len()),
        ));
    }
    let magic = u32::from_le_bytes([spirv[0], spirv[1], spirv[2], spirv[3]]);
    if magic != 0x0723_0203 {
        return Err(GpuError::new(
            GpuErrorKind::ShaderInvalid,
            format!("invalid SPIR-V magic 0x{magic:08x} (expected 0x07230203)"),
        ));
    }
    Ok(())
}

fn run_physics_native_gpu(
    runtime_binary: &Path,
    expected_backend: GpuBackendKind,
    worlds: &[PhysicsWorld],
    ticks: u32,
    entry_name: &str,
    shader_bytes: &[u8],
    math_mode: Option<MetalMathMode>,
) -> Result<GpuForkRun, GpuError> {
    let mut driver = NativeGpuDriver::spawn(runtime_binary)?;
    let device = driver.device_info().clone();
    if device.backend != expected_backend {
        return Err(GpuError::new(
            GpuErrorKind::Validation,
            format!(
                "expected {:?} backend from {}, got {:?}",
                expected_backend,
                runtime_binary.display(),
                device.backend
            ),
        ));
    }
    if let Some(mode) = math_mode {
        driver.set_math_mode(mode.as_str())?;
    }
    let count = worlds.len();
    let count_u32 = u32::try_from(count).map_err(|_| {
        GpuError::new(
            GpuErrorKind::Validation,
            format!("fork count {count} exceeds u32::MAX"),
        )
    })?;
    driver.compile_pipeline(1, entry_name, [256, 1, 1], shader_bytes)?;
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
        .ok_or_else(|| GpuError::new(GpuErrorKind::Validation, "fork buffer size overflow"))?)
        as u64;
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
            GpuErrorKind::Validation,
            format!(
                "unexpected GPU readback length {} for {} worlds",
                out_bytes.len(),
                count
            ),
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

/// Locate a local Chrome/Chromium executable for headless WebGPU execution.
pub fn find_chrome_executable() -> Option<PathBuf> {
    if let Ok(p) = env::var("CHROME") {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return Some(pb);
        }
    }
    for cand in [
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/usr/bin/google-chrome",
        "/usr/bin/chromium",
        "/usr/bin/chromium-browser",
    ] {
        let pb = PathBuf::from(cand);
        if pb.is_file() {
            return Some(pb);
        }
    }
    None
}

struct TempDirGuard(PathBuf);
impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Run `worlds` through headless Chrome WebGPU (`navigator.gpu`) using WGSL.
/// Validates shader compilation info even when `worlds` is empty; never falls back to CPU.
pub fn run_physics_webgpu_chrome(
    worlds: &[PhysicsWorld],
    ticks: u32,
    entry_name: &str,
    wgsl_source: &str,
) -> Result<GpuForkRun, GpuError> {
    let chrome = find_chrome_executable().ok_or_else(|| {
        GpuError::new(
            GpuErrorKind::Unsupported,
            "Chrome/Chromium executable not found (set CHROME)",
        )
    })?;
    let count = worlds.len();
    let count_u32 = u32::try_from(count).map_err(|_| {
        GpuError::new(
            GpuErrorKind::Validation,
            format!("fork count {count} exceeds u32::MAX"),
        )
    })?;
    let buf_bytes = (PHYSICS_WORDS_PER_WORLD
        .checked_mul(count)
        .and_then(|w| w.checked_mul(4))
        .ok_or_else(|| GpuError::new(GpuErrorKind::Validation, "fork buffer size overflow"))?)
        as u64;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = env::temp_dir().join(format!("slime_forks_wgpu_{}_{}", std::process::id(), stamp));
    fs::create_dir_all(&dir).map_err(|e| {
        GpuError::new(GpuErrorKind::QueueFault, format!("failed creating temp dir: {e}"))
    })?;
    let _guard = TempDirGuard(dir.clone());

    let in_bytes = if count == 0 {
        Vec::new()
    } else {
        PhysicsColumns::pack(worlds).to_le_bytes()
    };
    let in_path = dir.join("in_cols.bin");
    let out_path = dir.join("out_cols.bin");
    let wgsl_path = dir.join("shader.wgsl");
    let meta_path = dir.join("meta.json");
    let runner_path = dir.join("runner.mjs");
    fs::write(&in_path, &in_bytes)
        .and_then(|()| fs::write(&wgsl_path, wgsl_source.as_bytes()))
        .and_then(|()| fs::write(&runner_path, WEBGPU_CHROME_RUNNER_MJS))
        .map_err(|e| {
            GpuError::new(GpuErrorKind::QueueFault, format!("failed writing WebGPU inputs: {e}"))
        })?;

    let wall_start = Instant::now();
    let output = Command::new("node")
        .arg(&runner_path)
        .arg(&chrome)
        .arg(&wgsl_path)
        .arg(entry_name)
        .arg(&in_path)
        .arg(&out_path)
        .arg(&meta_path)
        .arg(count_u32.to_string())
        .arg(ticks.to_string())
        .arg(buf_bytes.to_string())
        .output()
        .map_err(|e| GpuError::new(GpuErrorKind::Unsupported, format!("failed running node: {e}")))?;
    let total_wall_ns = wall_start.elapsed().as_nanos() as u64;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let kind = if stderr.contains("SHADER_INVALID") {
            GpuErrorKind::ShaderInvalid
        } else if stderr.contains("WEBGPU_UNAVAILABLE") {
            GpuErrorKind::Unsupported
        } else {
            GpuErrorKind::QueueFault
        };
        return Err(GpuError::new(
            kind,
            format!("WebGPU Chrome run failed: {}", stderr.trim()),
        ));
    }

    let meta = fs::read_to_string(&meta_path).unwrap_or_default();
    let get_meta = |key: &str| -> String {
        let needle = format!("\"{key}\":\"");
        meta.split(&needle)
            .nth(1)
            .and_then(|s| s.split('"').next())
            .unwrap_or("")
            .to_owned()
    };
    let device = GpuDeviceInfo {
        backend: GpuBackendKind::WebGpu,
        device_name: get_meta("device"),
        vendor: get_meta("vendor"),
        vendor_id: 0,
        device_id: 0,
        architecture: get_meta("architecture"),
        driver_version: "chrome-webgpu".into(),
        device_class: GpuDeviceClass::Unknown,
        limits: GpuDeviceLimits::default(),
        features: GpuFeatureFlags::NONE,
    };
    if count == 0 {
        return Ok(GpuForkRun {
            device,
            count: 0,
            ticks,
            gpu_kernel_ns: None,
            total_wall_ns,
            transfer_bytes: 0,
            worlds: Vec::new(),
        });
    }
    let out_bytes = fs::read(&out_path).map_err(|e| {
        GpuError::new(GpuErrorKind::QueueFault, format!("failed reading WebGPU output: {e}"))
    })?;
    let out_cols = PhysicsColumns::from_le_bytes(count, &out_bytes).ok_or_else(|| {
        GpuError::new(
            GpuErrorKind::Validation,
            format!(
                "unexpected WebGPU readback length {} for {} worlds",
                out_bytes.len(),
                count
            ),
        )
    })?;
    Ok(GpuForkRun {
        device,
        count,
        ticks,
        gpu_kernel_ns: None,
        total_wall_ns,
        transfer_bytes: (in_bytes.len() + 16 + out_bytes.len()) as u64,
        worlds: out_cols.unpack(),
    })
}

const WEBGPU_CHROME_RUNNER_MJS: &str = r#"
import { spawn } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";

const [chrome, wgslPath, entryName, inPath, outPath, metaPath, countStr, ticksStr, bufBytesStr] = process.argv.slice(2);
const count = Number(countStr);
const ticks = Number(ticksStr);
const bufBytes = Number(bufBytesStr);
const wgsl = readFileSync(wgslPath, "utf8");
const inB64 = readFileSync(inPath).toString("base64");
const userDir = mkdtempSync(join(tmpdir(), "slime-wgpu-"));
// Serve a loopback page so Chrome exposes navigator.gpu in a secure context.
const server = createServer((_req, res) => {
  res.writeHead(200, { "content-type": "text/html; charset=utf-8" });
  res.end("<!doctype html><meta charset=utf-8><title>slime-wgpu</title>");
});
await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
const pageUrl = `http://127.0.0.1:${server.address().port}/`;

const flags = ["--headless=new", "--no-first-run", "--no-default-browser-check", "--enable-unsafe-webgpu", "--remote-debugging-pipe", `--user-data-dir=${userDir}`];
if (process.platform === "darwin") flags.push("--use-angle=metal");
if (process.platform === "linux") flags.push("--no-sandbox");
const browser = spawn(chrome, flags, { stdio: ["ignore", "ignore", "ignore", "pipe", "pipe"] });

let seq = 0, buf = "", sessionId;
const pending = new Map();
browser.stdio[4].setEncoding("utf8").on("data", chunk => {
  buf += chunk;
  const parts = buf.split("\0");
  buf = parts.pop();
  for (const raw of parts) {
    if (!raw) continue;
    const msg = JSON.parse(raw);
    const job = pending.get(msg.id);
    if (!job) continue;
    clearTimeout(job.timer);
    pending.delete(msg.id);
    if (msg.error) job.reject(new Error(msg.error.message));
    else job.resolve(msg.result);
  }
});
function send(method, params = {}) {
  const id = ++seq;
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error(`timeout ${method}`)), 30000);
    pending.set(id, { resolve, reject, timer });
    browser.stdio[3].write(JSON.stringify({ id, method, params, sessionId }) + "\0");
  });
}

try {
  const { targetId } = await send("Target.createTarget", { url: "about:blank" });
  ({ sessionId } = await send("Target.attachToTarget", { targetId, flatten: true }));
  await send("Runtime.enable");
  await send("Page.enable");
  await send("Page.navigate", { url: pageUrl });
  await send("Runtime.evaluate", {
    expression: "new Promise(r => (function p(){ document.readyState === 'complete' ? r(true) : setTimeout(p, 15); })())",
    returnByValue: true,
    awaitPromise: true,
  });
  const expr = `(async () => {
    if (!navigator.gpu) return { ok: false, kind: "WEBGPU_UNAVAILABLE", error: "navigator.gpu missing" };
    const adapter = await navigator.gpu.requestAdapter();
    if (!adapter) return { ok: false, kind: "WEBGPU_UNAVAILABLE", error: "no WebGPU adapter" };
    const device = await adapter.requestDevice();
    const info = adapter.info || {};
    const module = device.createShaderModule({ code: ${JSON.stringify(wgsl)} });
    const ci = await module.getCompilationInfo();
    const errs = ci.messages.filter(m => m.type === "error");
    if (errs.length > 0) return { ok: false, kind: "SHADER_INVALID", error: errs.map(e => e.message).join("; ") };
    let pipeline;
    try {
      pipeline = await device.createComputePipelineAsync({
        layout: "auto",
        compute: { module, entryPoint: ${JSON.stringify(entryName)} },
      });
    } catch (e) {
      return { ok: false, kind: "SHADER_INVALID", error: String(e) };
    }
    const meta = { vendor: String(info.vendor || ""), architecture: String(info.architecture || ""), device: String(info.device || "") };
    if (${count} === 0) return { ok: true, meta, outB64: "" };
    const bin = Uint8Array.from(atob(${JSON.stringify(inB64)}), c => c.charCodeAt(0));
    const inBuf = device.createBuffer({ size: ${bufBytes}, usage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_DST });
    const outBuf = device.createBuffer({ size: ${bufBytes}, usage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_SRC });
    const readBuf = device.createBuffer({ size: ${bufBytes}, usage: GPUBufferUsage.MAP_READ | GPUBufferUsage.COPY_DST });
    const paramBuf = device.createBuffer({ size: 16, usage: GPUBufferUsage.UNIFORM | GPUBufferUsage.COPY_DST });
    device.queue.writeBuffer(inBuf, 0, bin);
    device.queue.writeBuffer(paramBuf, 0, new Uint32Array([${count}, ${ticks}, 0, 0]));
    const bg = device.createBindGroup({
      layout: pipeline.getBindGroupLayout(0),
      entries: [
        { binding: 0, resource: { buffer: inBuf } },
        { binding: 1, resource: { buffer: outBuf } },
        { binding: 2, resource: { buffer: paramBuf } },
      ],
    });
    const enc = device.createCommandEncoder();
    const pass = enc.beginComputePass();
    pass.setPipeline(pipeline);
    pass.setBindGroup(0, bg);
    pass.dispatchWorkgroups(Math.ceil(${count} / 256));
    pass.end();
    enc.copyBufferToBuffer(outBuf, 0, readBuf, 0, ${bufBytes});
    device.queue.submit([enc.finish()]);
    await readBuf.mapAsync(GPUMapMode.READ);
    const out = new Uint8Array(readBuf.getMappedRange()).slice();
    readBuf.unmap();
    let s = "";
    for (let i = 0; i < out.length; i += 8192) s += String.fromCharCode(...out.subarray(i, i + 8192));
    return { ok: true, meta, outB64: btoa(s) };
  })()`;
  const res = await send("Runtime.evaluate", { expression: expr, returnByValue: true, awaitPromise: true });
  if (res.exceptionDetails) throw new Error(res.exceptionDetails.exception?.description || "eval failed");
  const val = res.result.value;
  if (!val || !val.ok) {
    console.error(`${val?.kind || "QUEUE_FAULT"}: ${val?.error || "unknown error"}`);
    process.exit(2);
  }
  writeFileSync(metaPath, JSON.stringify(val.meta));
  writeFileSync(outPath, Buffer.from(val.outB64 || "", "base64"));
} finally {
  server.close();
  await new Promise(resolve => {
    if (browser.exitCode !== null || browser.signalCode !== null) return resolve();
    const timer = setTimeout(resolve, 2000);
    browser.once("exit", () => { clearTimeout(timer); resolve(); });
    browser.kill();
  });
  try {
    rmSync(userDir, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 });
  } catch {}
}
"#;
