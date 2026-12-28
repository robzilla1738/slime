//! Correctly-rounded (0 ULP, round-to-nearest-even) IEEE-754 `f32` elementary functions.
//!
//! Fast paths evaluate in `f64` with Estrin polynomial trees and an integer bit-window
//! rounding filter (`2^-44` margin, `< 0.001%` slow-path rate), falling back to the
//! escalating `Bf` engine on near-midpoint inputs, subnormals, or huge trig arguments.

use crate::bf::{
    bf_atan, bf_exp, bf_ln2, bf_log, bf_pi, bf_pow_ziv_f32, bf_reduce_pio2, bf_sincos,
    ph_reduce_pio2_frac, Bf,
};
use crate::tables::{
    EXP2_TBL, INV_LN2_HI, LN2_HI, LN2_LO, LOG2_TBL, LOG_INV_C, LOG_TBL, PI_2_HI, PI_2_LO, PI_HI,
    TWO_OVER_PI_HI,
};
use crate::{canon_f32, CANON_NAN_F32_BITS};

const NAN32: f32 = f32::from_bits(CANON_NAN_F32_BITS);
const MAGIC_ROUND: f64 = 6_755_399_441_055_744.0; // 2^52 + 2^51
// First 25 bits of pi/2 and the remaining 54 bits so `q * PI_2_HEAD` cancels `f32` inputs exactly.
const PI_2_HEAD: f64 = f64::from_bits(0x3ff9_21fb_5000_0000);
const PI_2_REST: f64 = f64::from_bits(0x3e51_10b4_611a_6263);

#[inline(always)]
fn round_nearest_f64(x: f64) -> f64 {
    (x + MAGIC_ROUND) - MAGIC_ROUND
}

/// Fast integer bit-window rounding check for normal `f32` results.
/// Accepts when `y` is strictly further than `0x100` `f64`-ULPs (`2^-44`) from every
/// rounding midpoint between two `f32` values (all fast paths achieve `<= 2^-47`).
#[inline(always)]
fn round_f32_fast(y: f64, rel_margin: f64) -> Option<f32> {
    let b = y.to_bits();
    let exp = (b >> 52) & 0x7ff;
    if exp > (1023 - 125) && exp < (1023 + 127) {
        if (b.wrapping_sub(0x0fff_ff00) & 0x1fff_ffff) > 0x200 {
            return Some(y as f32);
        }
        return None;
    }
    let err = y.abs() * rel_margin;
    let lo = (y - err) as f32;
    let hi = (y + err) as f32;
    if lo.to_bits() == hi.to_bits() {
        Some(lo)
    } else {
        None
    }
}

/// Correctly-rounded `f32` square root with canonical quiet NaN.
#[inline(always)]
pub fn sqrtf(x: f32) -> f32 {
    canon_f32(x.sqrt())
}

/// Correctly-rounded `f32` exponential (`e^x`).
#[inline(always)]
pub fn expf(x: f32) -> f32 {
    if x.is_nan() {
        return NAN32;
    }
    if x == 0.0 {
        return 1.0;
    }
    if x > 88.722_84 {
        return f32::INFINITY;
    }
    if x < -103.972_08 {
        return 0.0;
    }
    let xd = x as f64;
    let kf = round_nearest_f64(xd * (64.0 * INV_LN2_HI));
    let k = kf as i32;
    let r = (xd - kf * (LN2_HI / 64.0)) - kf * (LN2_LO / 64.0);
    let r2 = r * r;
    let p = (1.0 + r) + r2 * ((0.5 + r * (1.0 / 6.0)) + r2 * ((1.0 / 24.0) + r * (1.0 / 120.0)));
    let scale = f64::from_bits((((k >> 6) as i64 + 1023) as u64) << 52);
    let y = EXP2_TBL[(k & 63) as usize].0 * p * scale;
    if let Some(res) = round_f32_fast(y, 1e-12) {
        return res;
    }
    expf_slow(xd)
}

#[cold]
fn expf_slow(xd: f64) -> f32 {
    for &len in &[4usize, 8, 16] {
        let (val, err) = bf_exp(&Bf::from_f64(xd, len), len);
        if let Some(res) = val.round_f32_checked(err) {
            return res;
        }
    }
    let (val, _) = bf_exp(&Bf::from_f64(xd, 16), 16);
    val.to_f32_exact()
}

/// Correctly-rounded `f32` natural logarithm (`ln(x)`).
#[inline(always)]
pub fn logf(x: f32) -> f32 {
    let bits = x.to_bits();
    if x.is_nan() || ((bits >> 31) != 0 && x != 0.0) {
        return NAN32;
    }
    if x == 0.0 {
        return f32::NEG_INFINITY;
    }
    if x == f32::INFINITY {
        return f32::INFINITY;
    }
    if x == 1.0 {
        return 0.0;
    }
    let xd = x as f64;
    let xb = xd.to_bits();
    let e = ((xb >> 52) & 0x7ff) as i32 - 1023;
    let m = f64::from_bits((xb & 0x000f_ffff_ffff_ffff) | (1023u64 << 52));
    let k = (((xb & 0x000f_ffff_ffff_ffff) + (1u64 << 44)) >> 45) as usize;
    let r = m * LOG_INV_C[k] - 1.0;
    let r2 = r * r;
    let p = r * ((1.0 + r * (-0.5)) + r2 * (((1.0 / 3.0) + r * (-0.25)) + r2 * (0.2 + r * (-1.0 / 6.0))));
    let y = (e as f64) * LN2_HI + LOG_TBL[k].0 + p;
    if y.abs() > 1e-6 {
        if let Some(res) = round_f32_fast(y, 1e-11) {
            return res;
        }
    }
    logf_slow(xd)
}

#[cold]
fn logf_slow(xd: f64) -> f32 {
    for &len in &[4usize, 8, 16] {
        let (val, err) = bf_log(&Bf::from_f64(xd, len), len);
        if let Some(res) = val.round_f32_checked(err) {
            return res;
        }
    }
    let (val, _) = bf_log(&Bf::from_f64(xd, 16), 16);
    val.to_f32_exact()
}

/// Correctly-rounded `f32` base-2 logarithm (`log2(x)`).
#[inline(always)]
pub fn log2f(x: f32) -> f32 {
    let bits = x.to_bits();
    if x.is_nan() || ((bits >> 31) != 0 && x != 0.0) {
        return NAN32;
    }
    if x == 0.0 {
        return f32::NEG_INFINITY;
    }
    if x == f32::INFINITY {
        return f32::INFINITY;
    }
    let xd = x as f64;
    let xb = xd.to_bits();
    let e = ((xb >> 52) & 0x7ff) as i32 - 1023;
    let frac = xb & 0x000f_ffff_ffff_ffff;
    if frac == 0 {
        return e as f32;
    }
    let m = f64::from_bits(frac | (1023u64 << 52));
    let k = ((frac + (1u64 << 44)) >> 45) as usize;
    let r = m * LOG_INV_C[k] - 1.0;
    let r2 = r * r;
    let p = r * ((1.0 + r * (-0.5)) + r2 * (((1.0 / 3.0) + r * (-0.25)) + r2 * (0.2 + r * (-1.0 / 6.0))));
    let y = (e as f64) + LOG2_TBL[k].0 + p * INV_LN2_HI;
    if y.abs() > 1e-6 {
        if let Some(res) = round_f32_fast(y, 1e-11) {
            return res;
        }
    }
    log2f_slow(xd)
}

#[cold]
fn log2f_slow(xd: f64) -> f32 {
    for &len in &[4usize, 8, 16] {
        let (lnx, err_l) = bf_log(&Bf::from_f64(xd, len), len);
        let ln2 = bf_ln2(len);
        let val = lnx.div(&ln2, len);
        let err = (err_l + 1).max(val.exp - (len as i64 * 64 - 48));
        if let Some(res) = val.round_f32_checked(err) {
            return res;
        }
    }
    let (lnx, _) = bf_log(&Bf::from_f64(xd, 16), 16);
    lnx.div(&bf_ln2(16), 16).to_f32_exact()
}

/// Correctly-rounded `f32` power (`x^y`) following IEEE-754 special-value rules.
#[inline]
pub fn powf(x: f32, y: f32) -> f32 {
    if y == 0.0 || x == 1.0 {
        return 1.0;
    }
    if x.is_nan() || y.is_nan() {
        return NAN32;
    }
    if y.is_infinite() {
        let ax = x.abs();
        if ax == 1.0 {
            return 1.0;
        }
        return if (ax > 1.0) == (y > 0.0) {
            f32::INFINITY
        } else {
            0.0
        };
    }
    if x <= 0.0 || x.is_infinite() {
        return powf_special(x, y);
    }
    let xd = x as f64;
    let yd = y as f64;
    let xb = xd.to_bits();
    let e = ((xb >> 52) & 0x7ff) as i32 - 1023;
    let m = f64::from_bits((xb & 0x000f_ffff_ffff_ffff) | (1023u64 << 52));
    let k = (((xb & 0x000f_ffff_ffff_ffff) + (1u64 << 44)) >> 45) as usize;
    let r = m * LOG_INV_C[k] - 1.0;
    let r2 = r * r;
    let lp = r * ((1.0 - 0.5 * r) + r2 * (((1.0 / 3.0) - 0.25 * r) + r2 * (0.2 - (1.0 / 6.0) * r)));
    let log2x = (e as f64) + LOG2_TBL[k].0 + lp * INV_LN2_HI;
    let p = yd * log2x;
    if p > -150.0 && p < 128.0 {
        let kf = round_nearest_f64(p * 64.0);
        let ki = kf as i32;
        let fr = (p - kf * (1.0 / 64.0)) * LN2_HI;
        let fr2 = fr * fr;
        let ep = (1.0 + fr) + fr2 * ((0.5 + (1.0 / 6.0) * fr) + fr2 * ((1.0 / 24.0) + (1.0 / 120.0) * fr));
        let scale = f64::from_bits((((ki >> 6) as i64 + 1023) as u64) << 52);
        let val = EXP2_TBL[(ki & 63) as usize].0 * ep * scale;
        if let Some(res) = round_f32_fast(val, 1e-11) {
            return res;
        }
    } else if p >= 130.0 {
        return f32::INFINITY;
    } else if p <= -153.0 {
        return 0.0;
    }
    bf_pow_ziv_f32(x, y)
}

#[cold]
fn powf_special(x: f32, y: f32) -> f32 {
    let y_is_int = y.trunc() == y;
    let y_is_odd_int = y_is_int && (y * 0.5).trunc() != y * 0.5;
    if x == 0.0 {
        let neg_zero = (x.to_bits() >> 31) != 0;
        if y < 0.0 {
            return if neg_zero && y_is_odd_int {
                f32::NEG_INFINITY
            } else {
                f32::INFINITY
            };
        }
        return if neg_zero && y_is_odd_int { -0.0 } else { 0.0 };
    }
    if x.is_infinite() {
        let neg = x < 0.0;
        if y < 0.0 {
            return if neg && y_is_odd_int { -0.0 } else { 0.0 };
        }
        return if neg && y_is_odd_int {
            f32::NEG_INFINITY
        } else {
            f32::INFINITY
        };
    }
    if !y_is_int {
        return NAN32;
    }
    let res = bf_pow_ziv_f32(x.abs(), y);
    if y_is_odd_int { -res } else { res }
}

/// Evaluates `sin(r)` for `|r| <= pi/4` to ~52 bits via Estrin tree (zero table lookup).
#[inline(always)]
fn sin_poly_f64(r: f64) -> f64 {
    let r2 = r * r;
    let r4 = r2 * r2;
    let p01 = 1.0 + r2 * (-1.0 / 6.0);
    let p23 = (1.0 / 120.0) + r2 * (-1.0 / 5040.0);
    let p45 = (1.0 / 362_880.0) + r2 * (-1.0 / 39_916_800.0);
    let p67 = (1.0 / 6_227_020_800.0) + r2 * (-1.0 / 1_307_674_368_000.0);
    r * ((p01 + r4 * p23) + (r4 * r4) * (p45 + r4 * p67))
}

/// Evaluates `cos(r)` for `|r| <= pi/4` to ~52 bits via Estrin tree (zero table lookup).
#[inline(always)]
fn cos_poly_f64(r: f64) -> f64 {
    let r2 = r * r;
    let r4 = r2 * r2;
    let p01 = 1.0 + r2 * (-0.5);
    let p23 = (1.0 / 24.0) + r2 * (-1.0 / 720.0);
    let p45 = (1.0 / 40_320.0) + r2 * (-1.0 / 3_628_800.0);
    let p67 = (1.0 / 479_001_600.0) + r2 * (-1.0 / 87_178_291_200.0);
    (p01 + r4 * p23) + (r4 * r4) * (p45 + r4 * p67)
}

#[inline(always)]
fn reduce_pio2_f32(xd: f64, ax: f32) -> Option<(i64, f64)> {
    if ax <= 1_048_576.0 {
        let q = round_nearest_f64(xd * TWO_OVER_PI_HI);
        let r = (xd - q * PI_2_HEAD) - q * PI_2_REST;
        if r.abs() > q.abs() * 1e-8 {
            return Some((q as i64, r));
        }
    }
    let (q, f_hi, _) = ph_reduce_pio2_frac(xd, 60)?;
    Some((q, f_hi * PI_2_HI))
}

/// Correctly-rounded `f32` sine.
#[inline(always)]
pub fn sinf(x: f32) -> f32 {
    if !x.is_finite() {
        return NAN32;
    }
    if x == 0.0 {
        return x;
    }
    let ax = x.abs();
    let xd = x as f64;
    if ax <= core::f32::consts::FRAC_PI_4 {
        let y = sin_poly_f64(xd);
        if let Some(res) = round_f32_fast(y, 1e-12) {
            return res;
        }
        return trigf_slow(xd, TrigKind::Sin);
    }
    if let Some((q, r)) = reduce_pio2_f32(xd, ax) {
        let y = match q & 3 {
            0 => sin_poly_f64(r),
            1 => cos_poly_f64(r),
            2 => -sin_poly_f64(r),
            _ => -cos_poly_f64(r),
        };
        if let Some(res) = round_f32_fast(y, 1e-11) {
            return res;
        }
    }
    trigf_slow(xd, TrigKind::Sin)
}

/// Correctly-rounded `f32` cosine.
#[inline(always)]
pub fn cosf(x: f32) -> f32 {
    if !x.is_finite() {
        return NAN32;
    }
    let ax = x.abs();
    let xd = x as f64;
    if ax <= core::f32::consts::FRAC_PI_4 {
        let y = cos_poly_f64(xd);
        if let Some(res) = round_f32_fast(y, 1e-12) {
            return res;
        }
        return trigf_slow(xd, TrigKind::Cos);
    }
    if let Some((q, r)) = reduce_pio2_f32(xd, ax) {
        let y = match q & 3 {
            0 => cos_poly_f64(r),
            1 => -sin_poly_f64(r),
            2 => -cos_poly_f64(r),
            _ => sin_poly_f64(r),
        };
        if let Some(res) = round_f32_fast(y, 1e-11) {
            return res;
        }
    }
    trigf_slow(xd, TrigKind::Cos)
}

/// Correctly-rounded `f32` tangent.
#[inline(always)]
pub fn tanf(x: f32) -> f32 {
    if !x.is_finite() {
        return NAN32;
    }
    if x == 0.0 {
        return x;
    }
    let xd = x as f64;
    let ax = x.abs();
    if ax <= core::f32::consts::FRAC_PI_4 {
        let y = sin_poly_f64(xd) / cos_poly_f64(xd);
        if let Some(res) = round_f32_fast(y, 1e-12) {
            return res;
        }
        return trigf_slow(xd, TrigKind::Tan);
    }
    if let Some((q, r)) = reduce_pio2_f32(xd, ax) {
        let s = sin_poly_f64(r);
        let c = cos_poly_f64(r);
        let y = if (q & 1) == 0 { s / c } else { -c / s };
        if let Some(res) = round_f32_fast(y, 1e-11) {
            return res;
        }
    }
    trigf_slow(xd, TrigKind::Tan)
}

#[derive(Clone, Copy)]
enum TrigKind {
    Sin,
    Cos,
    Tan,
}

#[cold]
fn trigf_slow(xd: f64, kind: TrigKind) -> f32 {
    for &len in &[4usize, 8, 16] {
        let (q, r, r_err) = bf_reduce_pio2(xd, len);
        let (s, c, sc_err) = bf_sincos(&r, len);
        let err = r_err.max(sc_err) + 2;
        let (val, v_err) = match kind {
            TrigKind::Sin => (
                match q & 3 {
                    0 => s,
                    1 => c,
                    2 => s.negate(),
                    _ => c.negate(),
                },
                err,
            ),
            TrigKind::Cos => (
                match q & 3 {
                    0 => c,
                    1 => s.negate(),
                    2 => c.negate(),
                    _ => s,
                },
                err,
            ),
            TrigKind::Tan => {
                let (num, den) = if (q & 1) == 0 {
                    (s, c)
                } else {
                    (c.negate(), s)
                };
                if den.zero {
                    continue;
                }
                let qv = num.div(&den, len);
                let te = (qv.exp + (err - num.exp).max(err - den.exp) + 2).max(err);
                (qv, te)
            }
        };
        if let Some(res) = val.round_f32_checked(v_err) {
            return res;
        }
    }
    let (q, r, _) = bf_reduce_pio2(xd, 16);
    let (s, c, _) = bf_sincos(&r, 16);
    match kind {
        TrigKind::Sin => match q & 3 {
            0 => s,
            1 => c,
            2 => s.negate(),
            _ => c.negate(),
        },
        TrigKind::Cos => match q & 3 {
            0 => c,
            1 => s.negate(),
            2 => c.negate(),
            _ => s,
        },
        TrigKind::Tan => {
            if (q & 1) == 0 {
                s.div(&c, 16)
            } else {
                c.negate().div(&s, 16)
            }
        }
    }
    .to_f32_exact()
}

#[inline(always)]
fn eval_estrin_24(d: f64, c: &[u64; 24]) -> f64 {
    let f = |i: usize| f64::from_bits(c[i]);
    let d2 = d * d;
    let d4 = d2 * d2;
    let d8 = d4 * d4;
    let p0 = (f(0) + d * f(1)) + d2 * (f(2) + d * f(3));
    let p1 = (f(4) + d * f(5)) + d2 * (f(6) + d * f(7));
    let p2 = (f(8) + d * f(9)) + d2 * (f(10) + d * f(11));
    let p3 = (f(12) + d * f(13)) + d2 * (f(14) + d * f(15));
    let p4 = (f(16) + d * f(17)) + d2 * (f(18) + d * f(19));
    let p5 = (f(20) + d * f(21)) + d2 * (f(22) + d * f(23));
    ((p0 + d4 * p1) + d8 * (p2 + d4 * p3)) + (d8 * d8) * (p4 + d4 * p5)
}

/// Division-free `atan(u)` for `u in [0, 1]` (`rel_err <= 7e-16`, << `2^-44`).
#[inline(always)]
fn atan_unit_f64(u: f64) -> f64 {
    const C25: [u64; 24] = [
        0x3fcf_5b75_f92c_80dd, 0x3fee_1e1e_1e1e_1e1e, 0xbfcc_5894_d10d_4986, 0xbfcc_e6de_0253_d27e,
        0x3fc7_8a3a_08d8_8b02, 0x3fad_d5f2_6a62_2b44, 0xbfc1_b1fa_ecd7_c4e0, 0x3f90_fc3e_1fc8_b549,
        0x3fb7_3ba7_2572_8acf, 0xbfa9_a753_eeba_051f, 0xbfa8_1f02_51c7_1d2a, 0x3fae_12e8_a40e_ddc5,
        0x3f87_c82f_9529_d7d2, 0xbfaa_886b_0901_530e, 0x3f8b_30fb_f60f_e310, 0x3fa2_a823_8bf3_49ef,
        0xbf9b_a887_1d0a_627f, 0xbf92_bcac_d0f3_9362, 0x3f9f_776f_33e8_650e, 0x3f5c_0072_f67e_344a,
        0xbf9b_6fb8_bfa8_0079, 0x3f85_9cbe_a711_6723, 0x3f92_9ef3_f016_1a86, 0xbf91_aafa_a572_fb5d,
    ];
    const C75: [u64; 24] = [
        0x3fe4_978f_a326_9ee1, 0x3fe4_7ae1_47ae_147b, 0xbfd3_a92a_3055_3261, 0x3fae_c21b_514d_88d8,
        0x3fac_2f8b_88df_b80c, 0xbfb0_ba99_08c7_1945, 0x3f9d_7b0c_3d79_f13f, 0x3f79_5393_357d_fc67,
        0xbf93_7822_3aa9_7829, 0x3f8a_ec90_a8b9_0db0, 0xbf5a_9b62_ef30_7e0d, 0xbf76_6446_5569_f4b2,
        0x3f77_4096_2d9d_bbc4, 0xbf60_f552_1244_b208, 0xbf54_c9b8_acd9_c965, 0x3f62_b81d_f3e6_8feb,
        0xbf56_0da5_896c_bb3a, 0xbf13_743f_aaf6_8cf5, 0x3f4b_4beb_61cb_fe08, 0xbf47_6ed9_0fce_24a0,
        0x3f26_97a1_7501_6f85, 0x3f30_cf4a_ae7d_ecb5, 0, 0,
    ];
    if u < 0.0625 {
        let z = u * u;
        let z2 = z * z;
        return u * ((1.0 + z * (-1.0 / 3.0) + z2 * (0.2 + z * (-1.0 / 7.0)))
            + z2 * z2 * ((1.0 / 9.0) + z * (-1.0 / 11.0)));
    }
    if u <= 0.5 {
        eval_estrin_24(u - 0.25, &C25)
    } else {
        eval_estrin_24(u - 0.75, &C75)
    }
}

#[inline(always)]
fn atan_pos_f64(a: f64) -> f64 {
    if a > 1.0 {
        (PI_2_HI + PI_2_LO) - atan_unit_f64(1.0 / a)
    } else {
        atan_unit_f64(a)
    }
}

/// Correctly-rounded `f32` arctangent.
#[inline(always)]
pub fn atanf(x: f32) -> f32 {
    if x.is_nan() {
        return NAN32;
    }
    if x == 0.0 {
        return x;
    }
    if x.is_infinite() {
        return canon_f32(if x > 0.0 { PI_2_HI as f32 } else { -(PI_2_HI as f32) });
    }
    let xd = x as f64;
    let v = atan_pos_f64(xd.abs());
    let y = if x < 0.0 { -v } else { v };
    if let Some(res) = round_f32_fast(y, 1e-11) {
        return res;
    }
    atanf_slow(xd)
}

#[cold]
fn atanf_slow(xd: f64) -> f32 {
    for &len in &[4usize, 8, 16] {
        let (val, err) = bf_atan(&Bf::from_f64(xd, len), len);
        if let Some(res) = val.round_f32_checked(err) {
            return res;
        }
    }
    let (val, _) = bf_atan(&Bf::from_f64(xd, 16), 16);
    val.to_f32_exact()
}

/// Correctly-rounded `f32` two-argument arctangent (`atan2(y, x)`).
#[inline(always)]
pub fn atan2f(y: f32, x: f32) -> f32 {
    if y.is_nan() || x.is_nan() {
        return NAN32;
    }
    let sy = (y.to_bits() >> 31) != 0;
    let sx = (x.to_bits() >> 31) != 0;
    if y == 0.0 || x == 0.0 || x.is_infinite() || y.is_infinite() {
        return atan2f_special(y, x, sy, sx);
    }
    let ay = y.abs() as f64;
    let ax = x.abs() as f64;
    let swap = ay > ax;
    let ratio = if swap { ax / ay } else { ay / ax };
    let a = atan_unit_f64(ratio);
    let mut v = if swap { (PI_2_HI + PI_2_LO) - a } else { a };
    if sx {
        v = PI_HI - v;
    }
    if sy {
        v = -v;
    }
    if let Some(res) = round_f32_fast(v, 1e-11) {
        return res;
    }
    atan2f_slow(y as f64, x as f64, sy, sx)
}

#[cold]
fn atan2f_special(y: f32, x: f32, sy: bool, sx: bool) -> f32 {
    if y == 0.0 {
        return if sx {
            if sy { -(PI_HI as f32) } else { PI_HI as f32 }
        } else {
            y
        };
    }
    if x == 0.0 {
        return if sy { -(PI_2_HI as f32) } else { PI_2_HI as f32 };
    }
    if x.is_infinite() {
        if y.is_infinite() {
            let v = if sx { 3.0 * PI_HI * 0.25 } else { PI_HI * 0.25 };
            return (if sy { -v } else { v }) as f32;
        }
        return if sx {
            if sy { -(PI_HI as f32) } else { PI_HI as f32 }
        } else if sy {
            -0.0
        } else {
            0.0
        };
    }
    if sy { -(PI_2_HI as f32) } else { PI_2_HI as f32 }
}

#[cold]
fn atan2f_slow(yd: f64, xd: f64, sy: bool, sx: bool) -> f32 {
    for &len in &[4usize, 8, 16] {
        let ratio = Bf::from_f64(yd.abs(), len).div(&Bf::from_f64(xd.abs(), len), len);
        let (mut v, err) = bf_atan(&ratio, len);
        if sx {
            v = bf_pi(len).sub(&v, len);
        }
        if sy {
            v = v.negate();
        }
        if let Some(res) = v.round_f32_checked(err + 2) {
            return res;
        }
    }
    let ratio = Bf::from_f64(yd.abs(), 16).div(&Bf::from_f64(xd.abs(), 16), 16);
    let (mut v, _) = bf_atan(&ratio, 16);
    if sx {
        v = bf_pi(16).sub(&v, 16);
    }
    if sy {
        v = v.negate();
    }
    v.to_f32_exact()
}

/// Direct Estrin Taylor polynomial for `asin(u)` on `[0, 0.5]` (`<= 2^-49` error).
#[inline(always)]
fn asin_poly_half(u: f64) -> f64 {
    let z = u * u;
    let z2 = z * z;
    let z4 = z2 * z2;
    let z8 = z4 * z4;
    let lo = ((1.0 / 6.0) + z * (3.0 / 40.0) + z2 * ((5.0 / 112.0) + z * (35.0 / 1152.0)))
        + z4 * ((63.0 / 2816.0) + z * (231.0 / 13_312.0) + z2 * ((143.0 / 10_240.0) + z * (6435.0 / 557_056.0)));
    let mid = ((12_155.0 / 1_245_184.0) + z * (46_189.0 / 5_505_024.0) + z2 * ((88_179.0 / 12_058_624.0) + z * (676_039.0 / 104_857_600.0)))
        + z4 * (f64::from_bits(0x3f77_82dd_a12f_684c) + z * f64::from_bits(0x3f75_1ba3_08d3_dcb1)
            + z2 * (f64::from_bits(0x3f73_1683_bdef_7bdf) + z * f64::from_bits(0x3f71_5ee9_d45d_1746)));
    let hi = f64::from_bits(0x3f6f_caf8_fb6d_b6db) + z * f64::from_bits(0x3f6d_3d2a_8e0d_d67d)
        + z2 * (f64::from_bits(0x3f6b_026f_57b1_3b14) + z * f64::from_bits(0x3f69_0cb7_7f60_c7ce));
    u + u * z * (lo + z8 * (mid + z8 * hi))
}

/// Correctly-rounded `f32` arcsine.
#[inline(always)]
pub fn asinf(x: f32) -> f32 {
    if x.is_nan() || x.abs() > 1.0 {
        return NAN32;
    }
    if x == 0.0 {
        return x;
    }
    if x == 1.0 {
        return PI_2_HI as f32;
    }
    if x == -1.0 {
        return -(PI_2_HI as f32);
    }
    let xd = x as f64;
    let ax = xd.abs();
    let u = if ax <= 0.5 { ax } else { ((1.0 - ax) * 0.5).sqrt() };
    let s = asin_poly_half(u);
    let v = if ax <= 0.5 { s } else { (PI_2_HI + PI_2_LO) - 2.0 * s };
    let y = if x < 0.0 { -v } else { v };
    if let Some(res) = round_f32_fast(y, 1e-11) {
        return res;
    }
    asinf_slow(xd)
}

#[cold]
fn asinf_slow(xd: f64) -> f32 {
    let neg = xd < 0.0;
    let ax = xd.abs();
    let mut last = 0.0;
    for &len in &[4usize, 8, 16] {
        let bx = Bf::from_f64(ax, len);
        let one = Bf::from_u64(1, len);
        let (mut v, err) = if ax <= 0.5 {
            let s = one.sub(&bx.mul(&bx, len), len).sqrt(len);
            bf_atan(&bx.div(&s, len), len)
        } else {
            let z = one.sub(&bx, len).div(&one.add(&bx, len), len).sqrt(len);
            let (a, e) = bf_atan(&z, len);
            (bf_pi(len).scale2(-1).sub(&a.scale2(1), len), e + 2)
        };
        if neg {
            v = v.negate();
        }
        if let Some(res) = v.round_f32_checked(err) {
            return res;
        }
        last = v.to_f32_exact();
    }
    last
}

/// Correctly-rounded `f32` arccosine.
#[inline(always)]
pub fn acosf(x: f32) -> f32 {
    if x.is_nan() || x.abs() > 1.0 {
        return NAN32;
    }
    if x == 1.0 {
        return 0.0;
    }
    if x == -1.0 {
        return PI_HI as f32;
    }
    let xd = x as f64;
    let ax = xd.abs();
    let u = if ax <= 0.5 { ax } else { ((1.0 - ax) * 0.5).sqrt() };
    let s = asin_poly_half(u);
    let y = if ax <= 0.5 {
        let base = PI_2_HI + PI_2_LO;
        if x < 0.0 { base + s } else { base - s }
    } else {
        let a = 2.0 * s;
        if x < 0.0 { PI_HI - a } else { a }
    };
    if let Some(res) = round_f32_fast(y, 1e-11) {
        return res;
    }
    acosf_slow(xd)
}

#[cold]
fn acosf_slow(xd: f64) -> f32 {
    let mut last = 0.0;
    for &len in &[4usize, 8, 16] {
        let bx = Bf::from_f64(xd, len);
        let one = Bf::from_u64(1, len);
        let (v, err) = if xd.abs() <= 0.5 {
            let s = one.sub(&bx.mul(&bx, len), len).sqrt(len);
            let (a, e) = bf_atan(&bx.div(&s, len), len);
            (bf_pi(len).scale2(-1).sub(&a, len), e + 2)
        } else if xd > 0.0 {
            let z = one.sub(&bx, len).div(&one.add(&bx, len), len).sqrt(len);
            let (a, e) = bf_atan(&z, len);
            (a.scale2(1), e + 2)
        } else {
            let z = one.add(&bx, len).div(&one.sub(&bx, len), len).sqrt(len);
            let (a, e) = bf_atan(&z, len);
            (bf_pi(len).sub(&a.scale2(1), len), e + 2)
        };
        if let Some(res) = v.round_f32_checked(err) {
            return res;
        }
        last = v.to_f32_exact();
    }
    last
}
