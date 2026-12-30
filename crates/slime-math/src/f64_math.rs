//! Correctly-rounded (0 ULP, round-to-nearest-even) IEEE-754 `f64` elementary functions.
//!
//! Three-stage CORE-MATH architecture:
//! - Stage 1: minimal-latency table/polynomial fast path (`~60–65` bits) with rigorous
//!   outward rounding interval (`> 99%` hit rate).
//! - Stage 2: exact non-contraction double-double path (`~85–104` bits, `> 99.999999%`).
//! - Stage 3: stack-allocated escalating `Bf` Ziv loop (`256..4096` bits) guaranteeing
//!   exact round-to-nearest-even everywhere including huge trig arguments and `pow` ties.

use crate::bf::{
    bf_atan, bf_exp, bf_ln2, bf_log, bf_pi, bf_pow_ziv_f64, bf_reduce_pio2, bf_sincos,
    exact_pow_int_f64, ph_reduce_pio2_frac, Bf,
};
use crate::dd::{dd_add, dd_add_d, dd_mul, dd_mul_d, dd_sqrt, fast_two_sum, two_prod, two_sum, Dd};
use crate::fma::fma;
use crate::tables::{
    ATAN_TBL, COS_TBL, EXP2_TBL, INV_LN2_HI, INV_LN2_LO, LOG2_TBL, LOG_INV_C, LOG_TBL, PI_2_HI,
    PI_2_LO, PI_2_TAIL, PI_HI, PI_LO, SIN_TBL, TWO_OVER_PI_HI,
};
use crate::canon_f64;
use crate::CANON_NAN_F64_BITS;

const NAN64: f64 = f64::from_bits(CANON_NAN_F64_BITS);

// Exact Cody-Waite splits (error < 6e-46): `kf * LN2_64_HI` and `ef * LN2_EX_HI` are exact.
const LN2_64_HI: f64 = f64::from_bits(0x3f86_2e42_fef8_0000);
const LN2_64_LO: f64 = f64::from_bits(0x3d51_cf79_abc9_e3b4);
const LN2_64_TAIL: f64 = f64::from_bits(0xb9f9_ff03_4254_2fc3);
const LN2_EX_HI: f64 = f64::from_bits(0x3fe6_2e42_fefa_0000);
const LN2_EX_LO: f64 = f64::from_bits(0x3d7c_f79a_bc9e_3b3a);
const LN2_EX_TAIL: f64 = f64::from_bits(0xba1f_f034_2542_fc33);

// Exact `asin` Taylor coefficients (1..=28) for `u^2 <= 0.25` (residual < 2^-65 at u = 0.5).
const ASIN_C: [f64; 28] = [
    f64::from_bits(0x3fc5_5555_5555_5555),
    f64::from_bits(0x3fb3_3333_3333_3333),
    f64::from_bits(0x3fa6_db6d_b6db_6db7),
    f64::from_bits(0x3f9f_1c71_c71c_71c7),
    f64::from_bits(0x3f96_e8ba_2e8b_a2e9),
    f64::from_bits(0x3f91_c4ec_4ec4_ec4f),
    f64::from_bits(0x3f8c_9999_9999_999a),
    f64::from_bits(0x3f87_a878_7878_7878),
    f64::from_bits(0x3f83_fde5_0d79_435e),
    f64::from_bits(0x3f81_2ef3_cf3c_f3cf),
    f64::from_bits(0x3f7d_f3bd_37a6_f4df),
    f64::from_bits(0x3f7a_6863_d70a_3d71),
    f64::from_bits(0x3f77_82dd_a12f_684c),
    f64::from_bits(0x3f75_1ba3_08d3_dcb1),
    f64::from_bits(0x3f73_1683_bdef_7bdf),
    f64::from_bits(0x3f71_5ee9_d45d_1746),
    f64::from_bits(0x3f6f_caf8_fb6d_b6db),
    f64::from_bits(0x3f6d_3d2a_8e0d_d67d),
    f64::from_bits(0x3f6b_026f_57b1_3b14),
    f64::from_bits(0x3f69_0cb7_7f60_c7ce),
    f64::from_bits(0x3f67_50de_64d7_d05f),
    f64::from_bits(0x3f65_c5f5_6efa_aaab),
    f64::from_bits(0x3f64_64c0_950f_7d47),
    f64::from_bits(0x3f63_2755_86c5_f2f0),
    f64::from_bits(0x3f62_08d3_570a_e5a6),
    f64::from_bits(0x3f61_052b_c5fa_960a),
    f64::from_bits(0x3f60_18f9_63c2_29bf),
    f64::from_bits(0x3f5e_82be_60d9_127e),
];

#[inline(always)]
fn round_nearest(x: f64) -> f64 {
    const MAGIC: f64 = 6_755_399_441_055_744.0;
    (x + MAGIC) - MAGIC
}

#[inline(always)]
fn round_f64_fast(hi: f64, lo: f64, err: f64) -> Option<f64> {
    let left = hi + (lo - err);
    let right = hi + (lo + err);
    if left.to_bits() == right.to_bits() {
        Some(left)
    } else {
        None
    }
}

/// Correctly-rounded `f64` square root with canonical quiet NaN.
#[inline(always)]
pub fn sqrt(x: f64) -> f64 {
    canon_f64(x.sqrt())
}

/// Stage-2 accurate `exp` (~85 bits) returning `(hi, lo, scale_exp)`.
#[inline(always)]
fn exp_accurate_dd(x: f64) -> (f64, f64, i32) {
    let kf = round_nearest(x * (64.0 * INV_LN2_HI));
    let k = kf as i32;
    let r1 = x - kf * LN2_64_HI;
    let (r_hi, r_lo) = two_sum(r1, -kf * LN2_64_LO);
    let r_lo = r_lo - kf * LN2_64_TAIL;
    let r2 = r_hi * r_hi;
    let p_tail = r2
        * ((0.5 + r_hi * (1.0 / 6.0))
            + r2 * (((1.0 / 24.0) + r_hi * (1.0 / 120.0))
                + r2 * ((1.0 / 720.0) + r_hi * (1.0 / 5040.0))));
    let (t_hi, t_lo) = EXP2_TBL[(k & 63) as usize];
    let (pr_hi, pr_lo) = two_prod(t_hi, r_hi);
    let (h1, e1) = two_sum(t_hi, pr_hi);
    let rem = e1 + t_lo + pr_lo + t_lo * r_hi + t_hi * (r_lo + p_tail);
    let (hi, lo) = fast_two_sum(h1, rem);
    (hi, lo, k >> 6)
}

/// Correctly-rounded `f64` exponential (`e^x`).
#[inline(always)]
pub fn exp(x: f64) -> f64 {
    if x.is_nan() {
        return NAN64;
    }
    if x == 0.0 {
        return 1.0;
    }
    if x > 709.782_712_893_384 {
        return f64::INFINITY;
    }
    if x < -745.133_219_101_941_2 {
        return 0.0;
    }
    if x > -707.0 && x < 708.0 {
        // Stage 1: zero two_prod/two_sum (~63 bits, > 99.3% hit rate).
        let kf = round_nearest(x * (64.0 * INV_LN2_HI));
        let k = kf as i32;
        let r = (x - kf * LN2_64_HI) - kf * LN2_64_LO;
        let r2 = r * r;
        let p = (r + r2 * 0.5)
            + r2 * r * ((1.0 / 6.0) + r * (1.0 / 24.0) + r2 * ((1.0 / 120.0) + r * (1.0 / 720.0)));
        let (t_hi, t_lo) = EXP2_TBL[(k & 63) as usize];
        let scale = f64::from_bits((((k >> 6) as i64 + 1023) as u64) << 52);
        // Check rounding unscaled in [1, 2) so the error margin never underflows near 2^-1020.
        if let Some(res) = round_f64_fast(t_hi, t_lo + t_hi * p, t_hi * 8e-18) {
            return res * scale;
        }
        // Stage 2: accurate double-double.
        let (ah, al, n) = exp_accurate_dd(x);
        let sc = f64::from_bits(((n as i64 + 1023) as u64) << 52);
        if let Some(res) = round_f64_fast(ah, al, ah * 1e-20) {
            return res * sc;
        }
    }
    exp_slow(x)
}

#[cold]
fn exp_slow(x: f64) -> f64 {
    for &len in &[4usize, 8, 16, 32, 64] {
        let (val, err) = bf_exp(&Bf::from_f64(x, len), len);
        if let Some(res) = val.round_f64_checked(err) {
            return res;
        }
    }
    let (val, _) = bf_exp(&Bf::from_f64(x, 64), 64);
    val.to_f64_exact()
}

/// Stage-2 accurate `ln(x)` (~85 bits) for positive finite `x`.
#[inline(always)]
fn log_accurate_dd(x: f64) -> (f64, f64) {
    let mut xb = x.to_bits();
    let mut e = ((xb >> 52) & 0x7ff) as i32 - 1023;
    if e == -1023 {
        let xn = x * f64::from_bits((1023u64 + 54) << 52);
        xb = xn.to_bits();
        e = ((xb >> 52) & 0x7ff) as i32 - 1023 - 54;
    }
    let frac = xb & 0x000f_ffff_ffff_ffff;
    let m = f64::from_bits(frac | (1023u64 << 52));
    let k = ((frac + (1u64 << 44)) >> 45) as usize;
    let inv = LOG_INV_C[k];
    let (p_hi, p_lo) = two_prod(m, inv);
    let r_hi = p_hi - 1.0;
    let r_lo = p_lo;
    let (sq_hi, sq_lo) = two_prod(r_hi, -0.5 * r_hi);
    let r2 = r_hi * r_hi;
    let r3 = r2 * r_hi;
    let poly_hi_rem = r3
        * (((1.0 / 3.0) + r_hi * (-0.25))
            + r2 * ((0.2 + r_hi * (-1.0 / 6.0))
                + r2 * ((1.0 / 7.0) + r_hi * (-0.125 + r_hi * (1.0 / 9.0)))));
    let (l_hi, l_lo) = LOG_TBL[k];
    let ef = e as f64;
    let (s1, e1) = two_sum(ef * LN2_EX_HI, l_hi);
    let (s2, e2) = two_sum(s1, r_hi);
    let (s3, e3) = two_sum(s2, sq_hi);
    let lo = (e1 + e2 + e3)
        + (ef * LN2_EX_LO + ef * LN2_EX_TAIL + l_lo)
        + (r_lo * (1.0 - r_hi) + sq_lo + poly_hi_rem);
    two_sum(s3, lo)
}

/// Correctly-rounded `f64` natural logarithm (`ln(x)`).
#[inline(always)]
pub fn log(x: f64) -> f64 {
    let bits = x.to_bits();
    if x.is_nan() || ((bits >> 63) != 0 && x != 0.0) {
        return NAN64;
    }
    if x == 0.0 {
        return f64::NEG_INFINITY;
    }
    if x == f64::INFINITY {
        return f64::INFINITY;
    }
    if x == 1.0 {
        return 0.0;
    }
    let e_raw = (bits >> 52) & 0x7ff;
    if e_raw != 0 && (x - 1.0).abs() > 1e-4 {
        // Stage 1: single FMA residual + Estrin degree-6 (~63 bits, zero two_sum chains).
        let e = e_raw as i32 - 1023;
        let frac = bits & 0x000f_ffff_ffff_ffff;
        let m = f64::from_bits(frac | (1023u64 << 52));
        let k = ((frac + (1u64 << 44)) >> 45) as usize;
        let r = fma(m, LOG_INV_C[k], -1.0);
        let r2 = r * r;
        let p = r * (-0.5 + r * ((1.0 / 3.0) + r * (-0.25) + r2 * (0.2 + r * (-1.0 / 6.0))));
        let (l_hi, l_lo) = LOG_TBL[k];
        let ef = e as f64;
        let (s1, e1) = two_sum(ef * LN2_EX_HI, l_hi);
        let (hi, e2) = two_sum(s1, r);
        let lo = (e1 + e2) + (ef * LN2_EX_LO + l_lo) + r * p;
        let scale = (ef * LN2_EX_HI).abs() + l_hi.abs() + r.abs();
        let err = scale.max(hi.abs()) * 4e-18 + r2 * r2 * r2 * r.abs();
        if let Some(res) = round_f64_fast(hi, lo, err) {
            return res;
        }
        let (ah, al) = log_accurate_dd(x);
        let err2 = ah.abs() * 1e-21 + (ef.abs() + 1.0) * 2e-23;
        if let Some(res) = round_f64_fast(ah, al, err2) {
            return res;
        }
    }
    log_slow(x)
}

#[cold]
fn log_slow(x: f64) -> f64 {
    for &len in &[4usize, 8, 16, 32, 64] {
        let (val, err) = bf_log(&Bf::from_f64(x, len), len);
        if let Some(res) = val.round_f64_checked(err) {
            return res;
        }
    }
    let (val, _) = bf_log(&Bf::from_f64(x, 64), 64);
    val.to_f64_exact()
}

/// Correctly-rounded `f64` base-2 logarithm (`log2(x)`).
#[inline(always)]
pub fn log2(x: f64) -> f64 {
    let bits = x.to_bits();
    if x.is_nan() || ((bits >> 63) != 0 && x != 0.0) {
        return NAN64;
    }
    if x == 0.0 {
        return f64::NEG_INFINITY;
    }
    if x == f64::INFINITY {
        return f64::INFINITY;
    }
    let e_raw = (bits >> 52) & 0x7ff;
    let frac = bits & 0x000f_ffff_ffff_ffff;
    if e_raw != 0 && frac == 0 {
        return (e_raw as i32 - 1023) as f64;
    }
    if e_raw != 0 && (x - 1.0).abs() > 1e-4 {
        let e = e_raw as i32 - 1023;
        let m = f64::from_bits(frac | (1023u64 << 52));
        let k = ((frac + (1u64 << 44)) >> 45) as usize;
        let r = fma(m, LOG_INV_C[k], -1.0);
        let r2 = r * r;
        let p_tail = r * (-0.5 + r * ((1.0 / 3.0) + r * (-0.25) + r2 * (0.2 + r * (-1.0 / 6.0))));
        let (rh, rl) = two_prod(r, INV_LN2_HI);
        let (l_hi, l_lo) = LOG2_TBL[k];
        let ef = e as f64;
        let (s1, e1) = two_sum(ef, l_hi);
        let (hi, e2) = two_sum(s1, rh);
        let lo = (e1 + e2) + l_lo + rl + r * INV_LN2_LO + (r * p_tail) * INV_LN2_HI;
        let scale = ef.abs() + l_hi.abs() + rh.abs();
        let err = scale.max(hi.abs()) * 4e-18 + r2 * r2 * r2 * r.abs() * 0.5;
        if let Some(res) = round_f64_fast(hi, lo, err) {
            return res;
        }
        let (lh, ll) = log_accurate_dd(x);
        let prod = dd_mul(Dd::new(lh, ll), Dd::new(INV_LN2_HI, INV_LN2_LO));
        let err2 = prod.hi.abs() * 1e-21 + (ef.abs() + 1.0) * 3e-23;
        if let Some(res) = round_f64_fast(prod.hi, prod.lo, err2) {
            return res;
        }
    }
    log2_slow(x)
}

#[cold]
fn log2_slow(x: f64) -> f64 {
    for &len in &[4usize, 8, 16, 32, 64] {
        let (lnx, err_l) = bf_log(&Bf::from_f64(x, len), len);
        let val = lnx.div(&bf_ln2(len), len);
        let err = (err_l + 1).max(val.exp - (len as i64 * 64 - 48));
        if let Some(res) = val.round_f64_checked(err) {
            return res;
        }
    }
    let (lnx, _) = bf_log(&Bf::from_f64(x, 64), 64);
    lnx.div(&bf_ln2(64), 64).to_f64_exact()
}

/// Correctly-rounded `f64` power (`x^y`) following IEEE-754 special-value rules.
#[inline]
pub fn pow(x: f64, y: f64) -> f64 {
    if y == 0.0 || x == 1.0 {
        return 1.0;
    }
    if x.is_nan() || y.is_nan() {
        return NAN64;
    }
    if y.is_infinite() {
        let ax = x.abs();
        if ax == 1.0 {
            return 1.0;
        }
        return if (ax > 1.0) == (y > 0.0) {
            f64::INFINITY
        } else {
            0.0
        };
    }
    if x <= 0.0 || x.is_infinite() {
        return pow_special(x, y);
    }
    let y_is_int = y.trunc() == y;
    if y_is_int && y.abs() < (1u64 << 53) as f64 {
        return exact_pow_int_f64(false, x, y.abs() as u64, y < 0.0);
    }
    if x > 1e-290 && x < 1e290 && y.abs() < 1e15 {
        // Stage 1: minimal-latency log (1 fma + table) -> mul -> exp.
        let bits = x.to_bits();
        let e = ((bits >> 52) & 0x7ff) as i32 - 1023;
        let frac = bits & 0x000f_ffff_ffff_ffff;
        let m = f64::from_bits(frac | (1023u64 << 52));
        let lk = ((frac + (1u64 << 44)) >> 45) as usize;
        let lr = fma(m, LOG_INV_C[lk], -1.0);
        let lr2 = lr * lr;
        let lp = lr * (-0.5 + lr * ((1.0 / 3.0) + lr * (-0.25) + lr2 * (0.2 + lr * (-1.0 / 6.0))));
        let (ll_hi, ll_lo) = LOG_TBL[lk];
        let ef = e as f64;
        let (l_hi, le1) = two_sum(ef * LN2_EX_HI, ll_hi);
        let l_lo = (le1 + ef * LN2_EX_LO + ll_lo) + (lr + lr * lp);
        let prod = dd_mul_d(Dd::new(l_hi, l_lo), y);
        if prod.hi > -707.0 && prod.hi < 708.0 && prod.lo.abs() < 1e-10 {
            let kf = round_nearest(prod.hi * (64.0 * INV_LN2_HI));
            let k = kf as i32;
            let r = (prod.hi - kf * LN2_64_HI) - kf * LN2_64_LO;
            let r2 = r * r;
            let p = (r + r2 * 0.5)
                + r2 * r * ((1.0 / 6.0) + r * (1.0 / 24.0) + r2 * ((1.0 / 120.0) + r * (1.0 / 720.0)));
            let (t_hi, t_lo) = EXP2_TBL[(k & 63) as usize];
            let scale = f64::from_bits((((k >> 6) as i64 + 1023) as u64) << 52);
            let rel = 1.6e-17 * (1.0 + prod.hi.abs() * 0.5) + y.abs() * 2e-18;
            if let Some(res) = round_f64_fast(t_hi, t_lo + t_hi * (p + prod.lo), t_hi * rel) {
                return res * scale;
            }
            // Stage 2: accurate log + exp.
            let (ah_l, al_l) = log_accurate_dd(x);
            let prod2 = dd_mul_d(Dd::new(ah_l, al_l), y);
            let (eh, el, n) = exp_accurate_dd(prod2.hi);
            let sc = f64::from_bits(((n as i64 + 1023) as u64) << 52);
            let (ah, al) = fast_two_sum(eh, el + eh * prod2.lo);
            let rel2 = 2e-20 + (prod2.hi.abs() + y.abs()) * 1e-22;
            if let Some(res) = round_f64_fast(ah, al, ah * rel2) {
                return res * sc;
            }
        } else if prod.hi >= 712.0 {
            return f64::INFINITY;
        } else if prod.hi <= -747.0 {
            return 0.0;
        }
    }
    bf_pow_ziv_f64(x, y)
}

#[cold]
fn pow_special(x: f64, y: f64) -> f64 {
    let y_is_int = y.trunc() == y;
    let y_is_odd_int = y_is_int && (y * 0.5).trunc() != y * 0.5;
    if x == 0.0 {
        let neg_zero = (x.to_bits() >> 63) != 0;
        if y < 0.0 {
            return if neg_zero && y_is_odd_int {
                f64::NEG_INFINITY
            } else {
                f64::INFINITY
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
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        };
    }
    if !y_is_int {
        return NAN64;
    }
    let ay = y.abs();
    if ay >= 18446744073709551616.0 {
        let ax = x.abs();
        if ax == 1.0 {
            return 1.0;
        }
        return if (ax > 1.0) == (y > 0.0) {
            f64::INFINITY
        } else {
            0.0
        };
    }
    exact_pow_int_f64(y_is_odd_int, x.abs(), ay as u64, y < 0.0)
}

/// Fast Stage-1 `sin(r)` for `|r| <= pi/4` (~70-bit accurate via 1 `fma` error term).
#[inline(always)]
fn sin_poly_stage1(r: f64) -> (f64, f64) {
    let (r2, r2_lo) = two_prod(r, r);
    let r4 = r2 * r2;
    let p23 = (-1.0 / 5040.0) + r2 * (1.0 / 362_880.0);
    let p45 = (-1.0 / 39_916_800.0) + r2 * (1.0 / 6_227_020_800.0);
    let p67 = (-1.0 / 1_307_674_368_000.0) + r2 * (1.0 / 355_687_428_096_000.0);
    const C3_HI: f64 = -1.0 / 6.0;
    const C3_LO: f64 = f64::from_bits(0xbc65_5555_5555_5555);
    let r3 = r * r2;
    let r3_lo = fma(r, r2, -r3) + r * r2_lo;
    let (t3, t3_e) = two_prod(r3, C3_HI);
    let tail = r3 * (r2 * (1.0 / 120.0) + r4 * (p23 + r4 * (p45 + r4 * p67))) + t3_e + r3 * C3_LO + r3_lo * C3_HI;
    let (hi, e1) = fast_two_sum(r, t3);
    fast_two_sum(hi, e1 + tail)
}

/// Fast Stage-1 `cos(r)` for `|r| <= pi/4` (~70-bit accurate via 1 `fma` error term).
#[inline(always)]
fn cos_poly_stage1(r: f64) -> (f64, f64) {
    let (r2, r2_lo) = two_prod(r, r);
    let r4 = r2 * r2;
    let p23 = (1.0 / 24.0) + r2 * (-1.0 / 720.0);
    let p45 = (1.0 / 40_320.0) + r2 * (-1.0 / 3_628_800.0);
    let p67 = (1.0 / 479_001_600.0) + r2 * (-1.0 / 87_178_291_200.0);
    let (t2, t2_e) = two_prod(r2, -0.5);
    let p89 = (1.0 / 20_922_789_888_000.0) + r2 * (-1.0 / 6_402_373_705_728_000.0);
    let tail = r4 * (p23 + r4 * (p45 + r4 * (p67 + r4 * p89))) + t2_e - 0.5 * r2_lo;
    let (hi, e1) = fast_two_sum(1.0, t2);
    fast_two_sum(hi, e1 + tail)
}

/// Fast Cody-Waite reduction for `|x| <= 65536.0` and fixed-size Payne-Hanek for `|x| > 65536.0`.
#[inline(always)]
fn reduce_pio2_f64(x: f64, ax: f64) -> Option<(i64, Dd)> {
    if ax <= 65_536.0 {
        let q = round_nearest(x * TWO_OVER_PI_HI);
        let (p1_hi, p1_lo) = two_prod(q, PI_2_HI);
        let r1 = x - p1_hi;
        let (p2_hi, p2_lo) = two_prod(q, PI_2_LO);
        let (s, e) = two_sum(r1, -p2_hi);
        let lo = e - p1_lo - p2_lo - q * PI_2_TAIL;
        let (r_hi, r_lo) = two_sum(s, lo);
        return Some((q as i64, Dd::new(r_hi, r_lo)));
    }
    let (q, f_hi, f_lo) = ph_reduce_pio2_frac(x, 20)?;
    let (p1_hi, p1_lo) = two_prod(f_hi, PI_2_HI);
    let (r_hi, r_lo) = two_sum(p1_hi, p1_lo + f_hi * PI_2_LO + f_lo * PI_2_HI);
    Some((q, Dd::new(r_hi, r_lo)))
}

#[inline(always)]
fn sincos_reduced_dd(r: Dd) -> (Dd, Dd) {
    let neg = r.hi < 0.0;
    let (rh, rl) = if neg { (-r.hi, -r.lo) } else { (r.hi, r.lo) };
    let k = (rh * (128.0 / PI_HI) + 0.5) as usize;
    let kf = k as f64;
    let (k1_hi, k1_lo) = two_prod(kf, PI_HI / 128.0);
    let (s, e) = two_sum(rh, -k1_hi);
    let (dh, dl) = two_sum(s, (e - k1_lo) - kf * (PI_LO / 128.0) + rl);
    let d2 = dh * dh;
    let sd_tail = dh * d2 * (-1.0 / 6.0 + d2 * (1.0 / 120.0 + d2 * (-1.0 / 5040.0)));
    let cd_tail = d2 * (-0.5 + d2 * (1.0 / 24.0 + d2 * (-1.0 / 720.0 + d2 / 40320.0)));
    let (sh, sl) = SIN_TBL[k];
    let (ch, cl) = COS_TBL[k];
    let (cdh_hi, cdh_lo) = two_prod(ch, dh);
    let (s_hi, s_lo) = two_sum(sh, cdh_hi);
    let (s_h, s_l) = fast_two_sum(s_hi, s_lo + sl + cdh_lo + cl * dh + sh * cd_tail + ch * (dl + sd_tail));
    let (sdh_hi, sdh_lo) = two_prod(sh, dh);
    let (c_hi, c_lo) = two_sum(ch, -sdh_hi);
    let (c_h, c_l) = fast_two_sum(c_hi, c_lo + cl - sdh_lo - sl * dh + ch * cd_tail - sh * (dl + sd_tail));
    if neg {
        (Dd::new(-s_h, -s_l), Dd::new(c_h, c_l))
    } else {
        (Dd::new(s_h, s_l), Dd::new(c_h, c_l))
    }
}

/// Correctly-rounded `f64` sine.
#[inline(always)]
pub fn sin(x: f64) -> f64 {
    if !x.is_finite() {
        return NAN64;
    }
    if x == 0.0 {
        return x;
    }
    let ax = x.abs();
    if ax <= core::f64::consts::FRAC_PI_4 {
        let (hi, lo) = sin_poly_stage1(x);
        if let Some(res) = round_f64_fast(hi, lo, ax * 1e-17) {
            return res;
        }
        let (s, _) = sincos_reduced_dd(Dd::from_f64(x));
        if s.hi.abs() > 1e-5 {
            if let Some(res) = round_f64_fast(s.hi, s.lo, s.hi.abs() * 1e-19) {
                return res;
            }
        }
        return trig_slow(x, TrigKind::Sin);
    }
    if ax <= core::f64::consts::FRAC_PI_2 {
        let (rh, rl) = two_sum(PI_2_HI, -ax);
        let (ch, cl) = cos_poly_stage1(rh);
        let s_approx = rh * (1.0 - rh * rh * (1.0 / 6.0));
        let lo = cl - s_approx * (rl + PI_2_LO);
        let (hi, rlo) = if x < 0.0 { (-ch, -lo) } else { (ch, lo) };
        if let Some(res) = round_f64_fast(hi, rlo, hi.abs() * 1e-17) {
            return res;
        }
    }
    if let Some((q, r)) = reduce_pio2_f64(x, ax) {
        if r.hi.abs() > 1e-6 {
            let neg_q = (q & 2) != 0;
            let (sh, sl) = if (q & 1) == 0 {
                let (h, l) = sin_poly_stage1(r.hi);
                let l = l + (1.0 - 0.5 * r.hi * r.hi) * r.lo;
                if neg_q { (-h, -l) } else { (h, l) }
            } else {
                let (h, l) = cos_poly_stage1(r.hi);
                let l = l - r.hi * (1.0 - r.hi * r.hi * (1.0 / 6.0)) * r.lo;
                if neg_q { (-h, -l) } else { (h, l) }
            };
            if sh.abs() > 1e-5 {
                if let Some(res) = round_f64_fast(sh, sl, sh.abs() * 2e-17) {
                    return res;
                }
            }
            let (s, c) = sincos_reduced_dd(r);
            let v = match q & 3 {
                0 => s,
                1 => c,
                2 => Dd::new(-s.hi, -s.lo),
                _ => Dd::new(-c.hi, -c.lo),
            };
            if v.hi.abs() > 1e-5 {
                if let Some(res) = round_f64_fast(v.hi, v.lo, v.hi.abs() * 1e-19) {
                    return res;
                }
            }
        }
    }
    trig_slow(x, TrigKind::Sin)
}

/// Correctly-rounded `f64` cosine.
#[inline(always)]
pub fn cos(x: f64) -> f64 {
    if !x.is_finite() {
        return NAN64;
    }
    let ax = x.abs();
    if ax <= core::f64::consts::FRAC_PI_4 {
        let (hi, lo) = cos_poly_stage1(x);
        if let Some(res) = round_f64_fast(hi, lo, 1e-17) {
            return res;
        }
        let (_, c) = sincos_reduced_dd(Dd::from_f64(x));
        if c.hi.abs() > 1e-5 {
            if let Some(res) = round_f64_fast(c.hi, c.lo, c.hi.abs() * 1e-19) {
                return res;
            }
        }
        return trig_slow(x, TrigKind::Cos);
    }
    if ax <= core::f64::consts::FRAC_PI_2 {
        let (rh, rl) = two_sum(PI_2_HI, -ax);
        let (sh, sl) = sin_poly_stage1(rh);
        let c_approx = 1.0 - 0.5 * rh * rh;
        if sh.abs() > 1e-5 {
            if let Some(res) = round_f64_fast(sh, sl + c_approx * (rl + PI_2_LO), sh.abs() * 2e-17) {
                return res;
            }
        }
    }
    if let Some((q, r)) = reduce_pio2_f64(x, ax) {
        let (s, c) = sincos_reduced_dd(r);
        let v = match q & 3 {
            0 => c,
            1 => Dd::new(-s.hi, -s.lo),
            2 => Dd::new(-c.hi, -c.lo),
            _ => s,
        };
        if v.hi.abs() > 1e-5 {
            if let Some(res) = round_f64_fast(v.hi, v.lo, v.hi.abs() * 1e-19) {
                return res;
            }
        }
    }
    trig_slow(x, TrigKind::Cos)
}

#[inline(always)]
fn dd_div_fast(num: Dd, den: Dd) -> Dd {
    let q = num.hi / den.hi;
    let (pq_hi, pq_lo) = two_prod(den.hi, q);
    let r = (num.hi - pq_hi) + (num.lo - pq_lo - den.lo * q);
    let (hi, lo) = fast_two_sum(q, r / den.hi);
    Dd::new(hi, lo)
}

/// Correctly-rounded `f64` tangent.
#[inline(always)]
pub fn tan(x: f64) -> f64 {
    if !x.is_finite() {
        return NAN64;
    }
    if x == 0.0 {
        return x;
    }
    let ax = x.abs();
    if ax <= core::f64::consts::FRAC_PI_4 {
        let (sh, sl) = sin_poly_stage1(x);
        let (ch, cl) = cos_poly_stage1(x);
        let v = dd_div_fast(Dd::new(sh, sl), Dd::new(ch, cl));
        if let Some(res) = round_f64_fast(v.hi, v.lo, v.hi.abs() * 1e-17) {
            return res;
        }
        let (s2, c2) = sincos_reduced_dd(Dd::from_f64(x));
        if s2.hi.abs() > 1e-5 && c2.hi.abs() > 1e-5 {
            let v2 = dd_div_fast(s2, c2);
            if let Some(res) = round_f64_fast(v2.hi, v2.lo, v2.hi.abs() * 2e-19) {
                return res;
            }
        }
        return trig_slow(x, TrigKind::Tan);
    }
    if ax <= core::f64::consts::FRAC_PI_2 {
        let (rh, rl) = two_sum(PI_2_HI, -ax);
        if rh > 1e-5 {
            let (sh, sl) = sin_poly_stage1(rh);
            let (ch, cl) = cos_poly_stage1(rh);
            let v = dd_div_fast(Dd::new(ch, cl), Dd::new(sh, sl));
            // d/dr cot(r) = -1/sin^2(r)
            let d_r = -(PI_2_LO + rl) / (sh * sh);
            let (hi, lo) = if x < 0.0 { (-v.hi, -(v.lo + d_r)) } else { (v.hi, v.lo + d_r) };
            if let Some(res) = round_f64_fast(hi, lo, hi.abs() * 2e-17) {
                return res;
            }
        }
    }
    if let Some((q, r)) = reduce_pio2_f64(x, ax) {
        let (s, c) = sincos_reduced_dd(r);
        let (num, den) = if (q & 1) == 0 {
            (s, c)
        } else {
            (Dd::new(-c.hi, -c.lo), s)
        };
        if num.hi.abs() > 1e-5 && den.hi.abs() > 1e-5 {
            let v = dd_div_fast(num, den);
            if let Some(res) = round_f64_fast(v.hi, v.lo, v.hi.abs() * 2e-19) {
                return res;
            }
        }
    }
    trig_slow(x, TrigKind::Tan)
}

#[derive(Clone, Copy)]
enum TrigKind {
    Sin,
    Cos,
    Tan,
}

#[cold]
fn trig_slow(x: f64, kind: TrigKind) -> f64 {
    for &len in &[4usize, 8, 16, 32, 64] {
        let (q, r, r_err) = bf_reduce_pio2(x, len);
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
        if let Some(res) = val.round_f64_checked(v_err) {
            return res;
        }
    }
    let (q, r, _) = bf_reduce_pio2(x, 64);
    let (s, c, _) = bf_sincos(&r, 64);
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
                s.div(&c, 64)
            } else {
                c.negate().div(&s, 64)
            }
        }
    }
    .to_f64_exact()
}

/// Fast Stage-1 `atan(a)` for `0 <= a < inf` (~64+ bits, using `fma` error term).
#[inline(always)]
fn atan_pos_stage1(a: f64) -> (f64, f64) {
    let inv = a > 1.0;
    let (u, u_lo) = if inv {
        let q = 1.0 / a;
        (q, fma(-q, a, 1.0) * q)
    } else {
        (a, 0.0)
    };
    let k = (u * 32.0 + 0.5) as usize;
    let c = (k as f64) * (1.0 / 32.0);
    let num = u - c;
    let den = fma(u, c, 1.0);
    let inv_den = 1.0 / den;
    let t = num * inv_den;
    let den_lo = fma(u, c, 1.0 - den);
    let t_lo = (fma(-t, den, num) + u_lo - t * den_lo) * inv_den;
    let t2 = t * t;
    let p_tail = t * t2 * ((-1.0 / 3.0 + t2 * 0.2) + (t2 * t2) * (-1.0 / 7.0 + t2 / 9.0));
    let (ah, al) = ATAN_TBL[k];
    if inv {
        let (sh, e1) = two_sum(PI_2_HI, -ah);
        let (hi, e2) = two_sum(sh, -t);
        let lo = (e1 + e2) + (PI_2_LO - al) - (t_lo + p_tail);
        (hi, lo)
    } else if ah == 0.0 {
        fast_two_sum(t, t_lo + p_tail)
    } else {
        let (hi, e1) = two_sum(ah, t);
        (hi, e1 + al + t_lo + p_tail)
    }
}

#[inline(always)]
fn atan_plus_tail_dd(t: Dd) -> Dd {
    const C3_HI: f64 = -1.0 / 3.0;
    const C3_LO: f64 = f64::from_bits(0xbc75_5555_5555_5555);
    let (t2_hi, t2_lo) = two_prod(t.hi, t.hi);
    let (t3_hi, t3_lo) = two_prod(t.hi, t2_hi);
    let (c3_hi, c3_lo) = two_prod(t3_hi, C3_HI);
    let rest = t3_hi
        * (t2_hi
            * (0.2
                + t2_hi
                    * (-1.0 / 7.0
                        + t2_hi * (1.0 / 9.0 + t2_hi * (-1.0 / 11.0 + t2_hi * (1.0 / 13.0 - t2_hi / 15.0))))));
    let tail_lo = c3_lo + t3_hi * C3_LO + C3_HI * (t3_lo + t.hi * t2_lo + t.lo * t2_hi) + rest;
    dd_add(t, Dd::new(c3_hi, tail_lo))
}

/// Stage-2 accurate double-double `atan(a)` for `a >= 0`.
#[inline(always)]
fn atan_pos_dd(a: Dd) -> Dd {
    let inv = a.hi > 1.0;
    let u = if inv { dd_div_fast(Dd::from_f64(1.0), a) } else { a };
    let k = (u.hi * 32.0 + 0.5) as usize;
    let c = (k as f64) * (1.0 / 32.0);
    let num = dd_add_d(u, -c);
    let den = dd_add_d(dd_mul_d(u, c), 1.0);
    let t = dd_div_fast(num, den);
    let (ah, al) = ATAN_TBL[k];
    let v = dd_add(Dd::new(ah, al), atan_plus_tail_dd(t));
    if inv {
        dd_add(Dd::new(PI_2_HI, PI_2_LO), Dd::new(-v.hi, -v.lo))
    } else {
        v
    }
}

/// Direct double-double `atan(y / x)` for positive finite `y, x` using a single `dd_div_fast`.
#[inline(always)]
fn atan2_pos_dd(ay: f64, ax: f64) -> Dd {
    let swap = ay > ax;
    let (num, den) = if swap { (ax, ay) } else { (ay, ax) };
    let r = num / den;
    let k = (r * 32.0 + 0.5) as usize;
    let c = (k as f64) * (1.0 / 32.0);
    let (cx_hi, cx_lo) = two_prod(c, den);
    let (cy_hi, cy_lo) = two_prod(c, num);
    let (n_hi, n_e) = two_sum(num, -cx_hi);
    let (d_hi, d_e) = two_sum(den, cy_hi);
    let t = dd_div_fast(Dd::new(n_hi, n_e - cx_lo), Dd::new(d_hi, d_e + cy_lo));
    let (ah, al) = ATAN_TBL[k];
    let v = dd_add(Dd::new(ah, al), atan_plus_tail_dd(t));
    if swap {
        dd_add(Dd::new(PI_2_HI, PI_2_LO), Dd::new(-v.hi, -v.lo))
    } else {
        v
    }
}

/// Correctly-rounded `f64` arctangent.
#[inline(always)]
pub fn atan(x: f64) -> f64 {
    if x.is_nan() {
        return NAN64;
    }
    if x == 0.0 {
        return x;
    }
    if x.is_infinite() {
        return if x > 0.0 { PI_2_HI } else { -PI_2_HI };
    }
    let ax = x.abs();
    if ax < 1e-4 {
        let x2 = x * x;
        let lo = x * x2 * (-1.0 / 3.0 + x2 * 0.2);
        if let Some(res) = round_f64_fast(x, lo, ax * 1e-20) {
            return res;
        }
    } else if ax < 1e290 {
        let (h0, l0) = atan_pos_stage1(ax);
        let (hi, lo) = if x < 0.0 { (-h0, -l0) } else { (h0, l0) };
        if let Some(res) = round_f64_fast(hi, lo, hi.abs() * 1e-18) {
            return res;
        }
        let v = atan_pos_dd(Dd::from_f64(ax));
        let (vh, vl) = if x < 0.0 { (-v.hi, -v.lo) } else { (v.hi, v.lo) };
        if let Some(res) = round_f64_fast(vh, vl, vh.abs() * 2e-20) {
            return res;
        }
    }
    atan_slow(x)
}

#[cold]
fn atan_slow(x: f64) -> f64 {
    for &len in &[4usize, 8, 16, 32, 64] {
        let (val, err) = bf_atan(&Bf::from_f64(x, len), len);
        if let Some(res) = val.round_f64_checked(err) {
            return res;
        }
    }
    let (val, _) = bf_atan(&Bf::from_f64(x, 64), 64);
    val.to_f64_exact()
}

/// Correctly-rounded `f64` two-argument arctangent (`atan2(y, x)`).
#[inline(always)]
pub fn atan2(y: f64, x: f64) -> f64 {
    if y.is_nan() || x.is_nan() {
        return NAN64;
    }
    let sy = (y.to_bits() >> 63) != 0;
    let sx = (x.to_bits() >> 63) != 0;
    if y == 0.0 || x == 0.0 || x.is_infinite() || y.is_infinite() {
        return atan2_special(y, x, sy, sx);
    }
    let ay = y.abs();
    let ax = x.abs();
    if ay > 1e-290 && ax > 1e-290 && ay < 1e290 && ax < 1e290 {
        let swap = ay > ax;
        let (num, den) = if swap { (ax, ay) } else { (ay, ax) };
        let k = ((num / den) * 32.0 + 0.5) as usize;
        let c = (k as f64) * (1.0 / 32.0);
        let (np_hi, np_lo) = two_prod(-c, den);
        let (nh, nh_e) = two_sum(num, np_hi);
        let nh_lo = nh_e + np_lo;
        let (dp_hi, dp_lo) = two_prod(c, num);
        let (dh, dh_e) = two_sum(den, dp_hi);
        let dh_lo = dh_e + dp_lo;
        let inv_dh = 1.0 / dh;
        let t = nh * inv_dh;
        let t_lo = (fma(-t, dh, nh) + nh_lo - t * dh_lo) * inv_dh;
        let (ah, al) = ATAN_TBL[k];
        let t2 = t * t;
        let p_tail = t * t2 * ((-1.0 / 3.0 + t2 * 0.2) + (t2 * t2) * (-1.0 / 7.0 + t2 / 9.0));
        let (h0, l0) = if swap {
            let (sh, se) = two_sum(PI_2_HI, -ah);
            let (h, e2) = two_sum(sh, -t);
            (h, (se + e2) + (PI_2_LO - al) - (t_lo + p_tail))
        } else if ah == 0.0 {
            fast_two_sum(t, t_lo + p_tail)
        } else {
            let (sh, se) = two_sum(ah, t);
            (sh, se + al + t_lo + p_tail)
        };
        let (h1, l1) = if sx {
            let (sh, se) = two_sum(PI_HI, -h0);
            (sh, se + PI_LO - l0)
        } else {
            (h0, l0)
        };
        let (hi, lo) = if sy { (-h1, -l1) } else { (h1, l1) };
        if hi.abs() > 1e-290 {
            if let Some(res) = round_f64_fast(hi, lo, hi.abs() * 2e-18) {
                return res;
            }
        }
        let mut v = atan2_pos_dd(ay, ax);
        if sx {
            v = dd_add(Dd::new(PI_HI, PI_LO), Dd::new(-v.hi, -v.lo));
        }
        let (vh, vl) = if sy { (-v.hi, -v.lo) } else { (v.hi, v.lo) };
        if vh.abs() > 1e-290 {
            if let Some(res) = round_f64_fast(vh, vl, vh.abs() * 3e-20) {
                return res;
            }
        }
    }
    atan2_slow(y, x, sy, sx)
}

#[cold]
fn atan2_special(y: f64, x: f64, sy: bool, sx: bool) -> f64 {
    if y == 0.0 {
        return if sx {
            if sy { -PI_HI } else { PI_HI }
        } else {
            y
        };
    }
    if x == 0.0 {
        return if sy { -PI_2_HI } else { PI_2_HI };
    }
    if x.is_infinite() {
        if y.is_infinite() {
            let v = if sx { 3.0 * PI_HI * 0.25 } else { PI_HI * 0.25 };
            return if sy { -v } else { v };
        }
        return if sx {
            if sy { -PI_HI } else { PI_HI }
        } else if sy {
            -0.0
        } else {
            0.0
        };
    }
    if sy { -PI_2_HI } else { PI_2_HI }
}

#[cold]
fn atan2_slow(y: f64, x: f64, sy: bool, sx: bool) -> f64 {
    for &len in &[4usize, 8, 16, 32, 64] {
        let ratio = Bf::from_f64(y.abs(), len).div(&Bf::from_f64(x.abs(), len), len);
        let (mut v, err) = bf_atan(&ratio, len);
        if sx {
            v = bf_pi(len).sub(&v, len);
        }
        if sy {
            v = v.negate();
        }
        if let Some(res) = v.round_f64_checked(err + 2) {
            return res;
        }
    }
    let ratio = Bf::from_f64(y.abs(), 64).div(&Bf::from_f64(x.abs(), 64), 64);
    let (mut v, _) = bf_atan(&ratio, 64);
    if sx {
        v = bf_pi(64).sub(&v, 64);
    }
    if sy {
        v = v.negate();
    }
    v.to_f64_exact()
}

#[inline(always)]
fn asin_tail_dd(u: f64) -> Dd {
    const C0_LO: f64 = f64::from_bits(0x3c65_5555_5555_5555);
    let (z, z_lo) = two_prod(u, u);
    let z2 = z * z;
    let z4 = z2 * z2;
    let z8 = z4 * z4;
    let lo = ((ASIN_C[1] + z * ASIN_C[2]) + z2 * (ASIN_C[3] + z * ASIN_C[4]))
        + z4 * ((ASIN_C[5] + z * ASIN_C[6]) + z2 * (ASIN_C[7] + z * ASIN_C[8]));
    let mid = ((ASIN_C[9] + z * ASIN_C[10]) + z2 * (ASIN_C[11] + z * ASIN_C[12]))
        + z4 * ((ASIN_C[13] + z * ASIN_C[14]) + z2 * (ASIN_C[15] + z * ASIN_C[16]));
    let hi0 = ((ASIN_C[17] + z * ASIN_C[18]) + z2 * (ASIN_C[19] + z * ASIN_C[20]))
        + z4 * ((ASIN_C[21] + z * ASIN_C[22]) + z2 * (ASIN_C[23] + z * ASIN_C[24]));
    let hi1 = (ASIN_C[25] + z * ASIN_C[26]) + z2 * ASIN_C[27];
    let rest = z * ((lo + z8 * mid) + (z8 * z8) * (hi0 + z8 * hi1));
    let (c0z_hi, c0z_lo) = two_prod(ASIN_C[0], z);
    let (t_hi, t_lo) = two_prod(u, c0z_hi);
    let (r_hi, r_lo) = two_prod(u, z * rest);
    let (h, e) = two_sum(t_hi, r_hi);
    let rem = e + t_lo + r_lo + u * (c0z_lo + C0_LO * z + ASIN_C[0] * z_lo);
    let (fh, fl) = fast_two_sum(h, rem);
    Dd::new(fh, fl)
}

#[inline(always)]
fn atan2_dd(y: Dd, x: Dd) -> Dd {
    let r = y.hi / x.hi;
    let k = (r * 32.0 + 0.5) as usize;
    let c = (k as f64) * (1.0 / 32.0);
    let xc = dd_mul_d(x, c);
    let num = dd_add(y, Dd::new(-xc.hi, -xc.lo));
    let den = dd_add(x, dd_mul_d(y, c));
    let t = dd_div_fast(num, den);
    let (ah, al) = ATAN_TBL[k];
    dd_add(Dd::new(ah, al), atan_plus_tail_dd(t))
}

/// Correctly-rounded `f64` arcsine.
#[inline(always)]
pub fn asin(x: f64) -> f64 {
    if x.is_nan() || x.abs() > 1.0 {
        return NAN64;
    }
    if x == 0.0 {
        return x;
    }
    if x == 1.0 {
        return PI_2_HI;
    }
    if x == -1.0 {
        return -PI_2_HI;
    }
    let ax = x.abs();
    // Stage 1: direct Estrin poly (zero div/atan).
    let (h0, l0) = if ax <= 0.5 {
        let t = asin_tail_dd(ax);
        let (h, e) = fast_two_sum(ax, t.hi);
        (h, e + t.lo)
    } else {
        let w = (1.0 - ax) * 0.5;
        let u = w.sqrt();
        let u2 = u * u;
        let u_lo = fma(-u, u, w) / (2.0 * u);
        let du = u_lo * (1.0 + u2 * (0.5 + u2 * (0.375 + u2 * 0.3125)));
        let t = asin_tail_dd(u);
        let (h, e1) = two_sum(PI_2_HI, -2.0 * u);
        let (h2, e2) = two_sum(h, -2.0 * t.hi);
        (h2, (e1 + e2) + PI_2_LO - 2.0 * (du + t.lo))
    };
    let (hi, lo) = if x < 0.0 { (-h0, -l0) } else { (h0, l0) };
    if let Some(res) = round_f64_fast(hi, lo, hi.abs() * 3e-18) {
        return res;
    }
    // Stage 2: accurate double-double.
    let v = if ax <= 0.5 {
        let x2 = two_prod(ax, ax);
        let omx2 = dd_add_d(Dd::new(-x2.0, -x2.1), 1.0);
        atan2_dd(Dd::from_f64(ax), dd_sqrt(omx2))
    } else {
        let (nh, nl) = two_sum(1.0, -ax);
        let (dh, dl) = two_sum(1.0, ax);
        let z = dd_sqrt(dd_div_fast(Dd::new(nh, nl), Dd::new(dh, dl)));
        let a = atan_pos_dd(z);
        dd_add(Dd::new(PI_2_HI, PI_2_LO), Dd::new(-2.0 * a.hi, -2.0 * a.lo))
    };
    let (vh, vl) = if x < 0.0 { (-v.hi, -v.lo) } else { (v.hi, v.lo) };
    if let Some(res) = round_f64_fast(vh, vl, vh.abs() * 3e-20) {
        return res;
    }
    asin_slow(x)
}

#[cold]
fn asin_slow(x: f64) -> f64 {
    let neg = x < 0.0;
    let ax = x.abs();
    let mut last = 0.0;
    for &len in &[4usize, 8, 16, 32, 64] {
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
        if let Some(res) = v.round_f64_checked(err) {
            return res;
        }
        last = v.to_f64_exact();
    }
    last
}

/// Correctly-rounded `f64` arccosine.
#[inline(always)]
pub fn acos(x: f64) -> f64 {
    if x.is_nan() || x.abs() > 1.0 {
        return NAN64;
    }
    if x == 1.0 {
        return 0.0;
    }
    if x == -1.0 {
        return PI_HI;
    }
    let ax = x.abs();
    // Stage 1: direct Estrin poly (zero div/atan).
    let (hi, lo) = if ax <= 0.5 {
        let t = asin_tail_dd(ax);
        if x < 0.0 {
            let (h, e1) = two_sum(PI_2_HI, ax);
            let (h2, e2) = two_sum(h, t.hi);
            (h2, (e1 + e2) + PI_2_LO + t.lo)
        } else {
            let (h, e1) = two_sum(PI_2_HI, -ax);
            let (h2, e2) = two_sum(h, -t.hi);
            (h2, (e1 + e2) + PI_2_LO - t.lo)
        }
    } else {
        let w = (1.0 - ax) * 0.5;
        let u = w.sqrt();
        let u2 = u * u;
        let u_lo = fma(-u, u, w) / (2.0 * u);
        let du = u_lo * (1.0 + u2 * (0.5 + u2 * (0.375 + u2 * 0.3125)));
        let t = asin_tail_dd(u);
        if x < 0.0 {
            let (h, e1) = two_sum(PI_HI, -2.0 * u);
            let (h2, e2) = two_sum(h, -2.0 * t.hi);
            (h2, (e1 + e2) + PI_LO - 2.0 * (du + t.lo))
        } else {
            let (h, e) = fast_two_sum(2.0 * u, 2.0 * t.hi);
            (h, e + 2.0 * (du + t.lo))
        }
    };
    if let Some(res) = round_f64_fast(hi, lo, hi.abs() * 3e-18) {
        return res;
    }
    // Stage 2: accurate double-double.
    let v = if ax <= 0.5 {
        let x2 = two_prod(ax, ax);
        let omx2 = dd_add_d(Dd::new(-x2.0, -x2.1), 1.0);
        let s = atan2_dd(Dd::from_f64(ax), dd_sqrt(omx2));
        if x < 0.0 {
            dd_add(Dd::new(PI_2_HI, PI_2_LO), s)
        } else {
            dd_add(Dd::new(PI_2_HI, PI_2_LO), Dd::new(-s.hi, -s.lo))
        }
    } else {
        let (nh, nl) = two_sum(1.0, -ax);
        let (dh, dl) = two_sum(1.0, ax);
        let z = dd_sqrt(dd_div_fast(Dd::new(nh, nl), Dd::new(dh, dl)));
        let a = atan_pos_dd(z);
        let two_a = Dd::new(2.0 * a.hi, 2.0 * a.lo);
        if x < 0.0 {
            dd_add(Dd::new(PI_HI, PI_LO), Dd::new(-two_a.hi, -two_a.lo))
        } else {
            two_a
        }
    };
    if let Some(res) = round_f64_fast(v.hi, v.lo, v.hi.abs() * 3e-20) {
        return res;
    }
    acos_slow(x)
}

#[cold]
fn acos_slow(x: f64) -> f64 {
    let mut last = 0.0;
    for &len in &[4usize, 8, 16, 32, 64] {
        let bx = Bf::from_f64(x, len);
        let one = Bf::from_u64(1, len);
        let (v, err) = if x.abs() <= 0.5 {
            let s = one.sub(&bx.mul(&bx, len), len).sqrt(len);
            let (a, e) = bf_atan(&bx.div(&s, len), len);
            (bf_pi(len).scale2(-1).sub(&a, len), e + 2)
        } else if x > 0.0 {
            let z = one.sub(&bx, len).div(&one.add(&bx, len), len).sqrt(len);
            let (a, e) = bf_atan(&z, len);
            (a.scale2(1), e + 2)
        } else {
            let z = one.add(&bx, len).div(&one.sub(&bx, len), len).sqrt(len);
            let (a, e) = bf_atan(&z, len);
            (bf_pi(len).sub(&a.scale2(1), len), e + 2)
        };
        if let Some(res) = v.round_f64_checked(err) {
            return res;
        }
        last = v.to_f64_exact();
    }
    last
}
