//! Stack-allocated arbitrary-precision binary floating-point (256..4096 bits)
//! used solely on Ziv slow-path midpoints so every `f32`/`f64` function rounds
//! exactly to nearest-even with zero heap allocation and zero external dependencies.

use crate::tables::{LN2_WORDS, PI_WORDS, TWO_OVER_PI_WORDS};

pub(crate) const MAX_WORDS: usize = 64;

/// Big-endian normalized binary float:
/// `value = (-1)^neg * sum(limbs[i] * 2^(exp - 64*i))` with MSB of `limbs[0]` set (when `!zero`).
/// Active precision is `len` words (4..=64, i.e., 256..=4096 bits).
#[derive(Clone, Copy)]
pub(crate) struct Bf {
    pub(crate) neg: bool,
    pub(crate) zero: bool,
    pub(crate) exp: i64,
    pub(crate) len: usize,
    pub(crate) limbs: [u64; MAX_WORDS],
}

impl Bf {
    #[inline]
    pub(crate) const fn zero(len: usize) -> Self {
        Self {
            neg: false,
            zero: true,
            exp: 0,
            len,
            limbs: [0u64; MAX_WORDS],
        }
    }

    pub(crate) fn from_u64(val: u64, len: usize) -> Self {
        if val == 0 {
            return Self::zero(len);
        }
        let lz = val.leading_zeros();
        let mut limbs = [0u64; MAX_WORDS];
        limbs[0] = val << lz;
        Self {
            neg: false,
            zero: false,
            exp: 63 - i64::from(lz),
            len,
            limbs,
        }
    }

    pub(crate) fn from_i64(val: i64, len: usize) -> Self {
        let mut r = Self::from_u64(val.unsigned_abs(), len);
        if val < 0 && !r.zero {
            r.neg = true;
        }
        r
    }

    pub(crate) fn from_f64(x: f64, len: usize) -> Self {
        let bits = x.to_bits();
        let neg = (bits >> 63) != 0;
        let exp_raw = ((bits >> 52) & 0x7ff) as i64;
        let frac = bits & 0x000f_ffff_ffff_ffff;
        if exp_raw == 0 && frac == 0 {
            return Self::zero(len);
        }
        let (mut exp, mant) = if exp_raw == 0 {
            (-1022i64, frac)
        } else {
            (exp_raw - 1023, frac | (1u64 << 52))
        };
        let lz = mant.leading_zeros();
        exp -= i64::from(lz) - 11;
        let mut limbs = [0u64; MAX_WORDS];
        limbs[0] = mant << lz;
        Self {
            neg,
            zero: false,
            exp,
            len,
            limbs,
        }
    }

    pub(crate) fn from_fixed_be(src: &[u64], int_bits: i64, len: usize) -> Self {
        // `src[0]` has MSB at weight `2^(int_bits - 1)`.
        let mut first = 0usize;
        while first < src.len() && src[first] == 0 {
            first += 1;
        }
        if first == src.len() {
            return Self::zero(len);
        }
        let lz = src[first].leading_zeros();
        let exp = (int_bits - 1) - (first as i64) * 64 - i64::from(lz);
        let mut limbs = [0u64; MAX_WORDS];
        let take = len.min(src.len() - first);
        if lz == 0 {
            limbs[..take].copy_from_slice(&src[first..first + take]);
        } else {
            for i in 0..take {
                let hi = src[first + i] << lz;
                let lo = if first + i + 1 < src.len() {
                    src[first + i + 1] >> (64 - lz)
                } else {
                    0
                };
                limbs[i] = hi | lo;
            }
        }
        Self {
            neg: false,
            zero: false,
            exp,
            len,
            limbs,
        }
    }

    #[inline]
    pub(crate) fn negate(mut self) -> Self {
        if !self.zero {
            self.neg = !self.neg;
        }
        self
    }

    #[inline]
    pub(crate) fn abs(mut self) -> Self {
        self.neg = false;
        self
    }

    #[inline]
    pub(crate) fn scale2(mut self, k: i64) -> Self {
        if !self.zero {
            self.exp += k;
        }
        self
    }

    pub(crate) fn cmp_abs(&self, other: &Self) -> core::cmp::Ordering {
        use core::cmp::Ordering;
        match (self.zero, other.zero) {
            (true, true) => return Ordering::Equal,
            (true, false) => return Ordering::Less,
            (false, true) => return Ordering::Greater,
            (false, false) => {}
        }
        if self.exp != other.exp {
            return self.exp.cmp(&other.exp);
        }
        let n = self.len.max(other.len);
        for i in 0..n {
            let a = if i < self.len { self.limbs[i] } else { 0 };
            let b = if i < other.len { other.limbs[i] } else { 0 };
            if a != b {
                return a.cmp(&b);
            }
        }
        Ordering::Equal
    }

    pub(crate) fn add(&self, other: &Self, len: usize) -> Self {
        if self.zero {
            let mut r = *other;
            r.len = len;
            return r;
        }
        if other.zero {
            let mut r = *self;
            r.len = len;
            return r;
        }
        use core::cmp::Ordering;
        let (hi, lo) = match self.cmp_abs(other) {
            Ordering::Less => (other, self),
            _ => (self, other),
        };
        let shift = hi.exp - lo.exp;
        let work = len + 1;
        let mut a = [0u64; MAX_WORDS + 2];
        let mut b = [0u64; MAX_WORDS + 2];
        let copy_hi = work.min(hi.len);
        a[..copy_hi].copy_from_slice(&hi.limbs[..copy_hi]);
        if shift < (work as i64) * 64 {
            let ws = (shift / 64) as usize;
            let bs = (shift % 64) as u32;
            for (i, &limb) in lo.limbs.iter().enumerate().take(lo.len) {
                let dst = i + ws;
                if dst > work {
                    break;
                }
                if bs == 0 {
                    b[dst] |= limb;
                } else {
                    b[dst] |= limb >> bs;
                    if dst < work {
                        b[dst + 1] |= limb << (64 - bs);
                    }
                }
            }
        } else if hi.neg != lo.neg {
            // Tiny subtraction affects at most 1 bit past `work`.
            b[work] = 1;
        }
        if hi.neg == lo.neg {
            let mut carry = 0u128;
            for i in (0..=work).rev() {
                let sum = u128::from(a[i]) + u128::from(b[i]) + carry;
                a[i] = sum as u64;
                carry = sum >> 64;
            }
            if carry != 0 {
                let mut out = [0u64; MAX_WORDS];
                out[0] = (1u64 << 63) | (a[0] >> 1);
                for i in 1..len {
                    out[i] = (a[i] >> 1) | (a[i - 1] << 63);
                }
                Self {
                    neg: hi.neg,
                    zero: false,
                    exp: hi.exp + 1,
                    len,
                    limbs: out,
                }
            } else {
                normalize_slice(&a[..=work], hi.neg, hi.exp, len)
            }
        } else {
            let mut borrow = 0i128;
            for i in (0..=work).rev() {
                let diff = i128::from(a[i]) - i128::from(b[i]) - borrow;
                if diff < 0 {
                    a[i] = (diff + (1i128 << 64)) as u64;
                    borrow = 1;
                } else {
                    a[i] = diff as u64;
                    borrow = 0;
                }
            }
            normalize_slice(&a[..=work], hi.neg, hi.exp, len)
        }
    }

    #[inline]
    pub(crate) fn sub(&self, other: &Self, len: usize) -> Self {
        self.add(&other.negate(), len)
    }

    pub(crate) fn mul(&self, other: &Self, len: usize) -> Self {
        if self.zero || other.zero {
            return Self::zero(len);
        }
        let n = len + 1;
        let na = self.len.min(n);
        let nb = other.len.min(n);
        let mut prod = [0u64; MAX_WORDS * 2 + 4];
        for i in (0..na).rev() {
            let ai = u128::from(self.limbs[i]);
            if ai == 0 {
                continue;
            }
            let mut carry = 0u128;
            let limit = nb.min(n + 1 - i.min(n));
            for j in (0..limit).rev() {
                let idx = i + j + 1;
                let cur = u128::from(prod[idx]) + ai * u128::from(other.limbs[j]) + carry;
                prod[idx] = cur as u64;
                carry = cur >> 64;
            }
            let mut k = i;
            while carry != 0 {
                let cur = u128::from(prod[k]) + carry;
                prod[k] = cur as u64;
                carry = cur >> 64;
                if k == 0 {
                    break;
                }
                k -= 1;
            }
        }
        // MSB of a is at 2^exp_a, MSB of b is at 2^exp_b -> product MSB is at either bit 0 or 1
        // of prod[0] with weight 2^(exp_a + exp_b + 1) at prod[0] bit 63.
        normalize_slice(&prod[..n + 2], self.neg ^ other.neg, self.exp + other.exp + 1, len)
    }

    pub(crate) fn div_u64(&self, d: u64, len: usize) -> Self {
        if self.zero {
            return Self::zero(len);
        }
        let du = u128::from(d);
        let mut rem = 0u128;
        let mut q = [0u64; MAX_WORDS + 2];
        for i in 0..=len {
            let cur = (rem << 64) | u128::from(if i < self.len { self.limbs[i] } else { 0 });
            q[i] = (cur / du) as u64;
            rem = cur % du;
        }
        normalize_slice(&q[..=len], self.neg, self.exp, len)
    }

    pub(crate) fn recip(&self, len: usize) -> Self {
        // Compute 1 / |self| via Newton iteration r_{k+1} = r_k * (2 - a * r_k).
        let a = self.abs();
        let shift = a.exp;
        let a_norm = a.scale2(-shift); // in [1, 2)
        let seed_f64 = 1.0 / ((a_norm.limbs[0] as f64) * 1.084_202_172_485_504_4e-19);
        let two = Self::from_u64(2, len);
        let mut r = Self::from_f64(seed_f64, len);
        let mut w = 2usize;
        loop {
            w = (w * 2).min(len);
            let mut aw = a_norm;
            aw.len = w;
            let ar = aw.mul(&r, w);
            let diff = two.sub(&ar, w);
            r = r.mul(&diff, w);
            if w == len {
                break;
            }
        }
        // One final polish step at full precision.
        let ar = a_norm.mul(&r, len);
        r = r.mul(&two.sub(&ar, len), len);
        r.neg = self.neg;
        r.scale2(-shift)
    }

    pub(crate) fn div(&self, other: &Self, len: usize) -> Self {
        if self.zero {
            return Self::zero(len);
        }
        let inv = other.recip(len);
        self.mul(&inv, len)
    }

    pub(crate) fn sqrt(&self, len: usize) -> Self {
        if self.zero {
            return Self::zero(len);
        }
        // Compute sqrt(|self|) via Newton iteration for 1/sqrt(a): r = r * (3 - a*r^2) / 2.
        let shift = self.exp & !1;
        let a_norm = self.abs().scale2(-shift); // in [1, 4)
        let a_d = (a_norm.limbs[0] as f64) * 1.084_202_172_485_504_4e-19 * if (self.exp & 1) != 0 { 2.0 } else { 1.0 };
        let three = Self::from_u64(3, len);
        let mut r = Self::from_f64(1.0 / a_d.sqrt(), len);
        let mut w = 2usize;
        loop {
            w = (w * 2).min(len);
            let mut aw = a_norm;
            aw.len = w;
            let r2 = r.mul(&r, w);
            let ar2 = aw.mul(&r2, w);
            let diff = three.sub(&ar2, w);
            r = r.mul(&diff, w).scale2(-1);
            if w == len {
                break;
            }
        }
        let r2 = r.mul(&r, len);
        r = r.mul(&three.sub(&a_norm.mul(&r2, len), len), len).scale2(-1);
        a_norm.mul(&r, len).scale2(shift / 2)
    }

    /// Rounds `self` to exact IEEE-754 `f64` (round-to-nearest-even) assuming `self` is exact.
    pub(crate) fn to_f64_exact(self) -> f64 {
        if self.zero {
            return if self.neg { -0.0 } else { 0.0 };
        }
        let sign = if self.neg { 1u64 << 63 } else { 0 };
        if self.exp > 1023 {
            return f64::from_bits(sign | 0x7ff0_0000_0000_0000);
        }
        if self.exp < -1075 {
            return f64::from_bits(sign);
        }
        let rest_nonzero = self.limbs[1..self.len].iter().any(|&w| w != 0);
        if self.exp >= -1022 {
            let sig = self.limbs[0] >> 11;
            let guard = (self.limbs[0] >> 10) & 1;
            let sticky = (self.limbs[0] & 0x3ff) != 0 || rest_nonzero;
            let mut rounded = sig + u64::from(guard == 1 && (sticky || (sig & 1) == 1));
            let mut exp = self.exp;
            if rounded == (1u64 << 53) {
                rounded >>= 1;
                exp += 1;
            }
            if exp > 1023 {
                return f64::from_bits(sign | 0x7ff0_0000_0000_0000);
            }
            let biased = (exp + 1023) as u64;
            f64::from_bits(sign | (biased << 52) | (rounded & 0x000f_ffff_ffff_ffff))
        } else {
            // Subnormal: MSB at self.exp sits at bit position (self.exp + 1074) of f64.
            // Shift limbs[0] right by (-1022 - self.exp + 11).
            let sh = (-1022 - self.exp + 11) as u32;
            if sh >= 65 {
                // Strictly below 0.5 * subnormal_min unless exp == -1075 and > half.
                let half = sh == 65 && (self.limbs[0] > (1u64 << 63) || rest_nonzero);
                return f64::from_bits(sign | u64::from(half));
            }
            let sig = if sh == 64 { 0 } else { self.limbs[0] >> sh };
            let guard = if sh == 64 {
                self.limbs[0] >> 63
            } else {
                (self.limbs[0] >> (sh - 1)) & 1
            };
            let mask = if sh == 64 {
                (1u64 << 63) - 1
            } else {
                (1u64 << (sh - 1)) - 1
            };
            let sticky = (self.limbs[0] & mask) != 0 || rest_nonzero;
            let rounded = sig + u64::from(guard == 1 && (sticky || (sig & 1) == 1));
            f64::from_bits(sign | rounded)
        }
    }

    /// Rounds `self` to exact IEEE-754 `f32` (round-to-nearest-even) assuming `self` is exact.
    pub(crate) fn to_f32_exact(self) -> f32 {
        if self.zero {
            return if self.neg { -0.0 } else { 0.0 };
        }
        let sign = if self.neg { 1u32 << 31 } else { 0 };
        if self.exp > 127 {
            return f32::from_bits(sign | 0x7f80_0000);
        }
        if self.exp < -150 {
            return f32::from_bits(sign);
        }
        let rest_nonzero = self.limbs[1..self.len].iter().any(|&w| w != 0);
        if self.exp >= -126 {
            let sig = (self.limbs[0] >> 40) as u32;
            let guard = (self.limbs[0] >> 39) & 1;
            let sticky = (self.limbs[0] & ((1u64 << 39) - 1)) != 0 || rest_nonzero;
            let mut rounded = sig + u32::from(guard == 1 && (sticky || (sig & 1) == 1));
            let mut exp = self.exp;
            if rounded == (1 << 24) {
                rounded >>= 1;
                exp += 1;
            }
            if exp > 127 {
                return f32::from_bits(sign | 0x7f80_0000);
            }
            let biased = (exp + 127) as u32;
            f32::from_bits(sign | (biased << 23) | (rounded & 0x7f_ffff))
        } else {
            let sh = (-126 - self.exp + 40) as u32;
            if sh >= 65 {
                let half = sh == 65 && (self.limbs[0] > (1u64 << 63) || rest_nonzero);
                return f32::from_bits(sign | u32::from(half));
            }
            let sig = if sh == 64 { 0 } else { (self.limbs[0] >> sh) as u32 };
            let guard = if sh == 64 {
                self.limbs[0] >> 63
            } else {
                (self.limbs[0] >> (sh - 1)) & 1
            };
            let mask = if sh == 64 {
                (1u64 << 63) - 1
            } else {
                (1u64 << (sh - 1)) - 1
            };
            let sticky = (self.limbs[0] & mask) != 0 || rest_nonzero;
            let rounded = sig + u32::from(guard == 1 && (sticky || (sig & 1) == 1));
            f32::from_bits(sign | rounded)
        }
    }

    /// Returns `Some(f64)` iff every value in `[self - 2^err_exp, self + 2^err_exp]` rounds identically.
    pub(crate) fn round_f64_checked(&self, err_exp: i64) -> Option<f64> {
        let mut eps = Self::from_u64(1, self.len);
        eps.exp = err_exp;
        let lo = self.sub(&eps, self.len).to_f64_exact();
        let hi = self.add(&eps, self.len).to_f64_exact();
        if lo.to_bits() == hi.to_bits() {
            Some(lo)
        } else {
            None
        }
    }

    /// Returns `Some(f32)` iff every value in `[self - 2^err_exp, self + 2^err_exp]` rounds identically.
    pub(crate) fn round_f32_checked(&self, err_exp: i64) -> Option<f32> {
        let mut eps = Self::from_u64(1, self.len);
        eps.exp = err_exp;
        let lo = self.sub(&eps, self.len).to_f32_exact();
        let hi = self.add(&eps, self.len).to_f32_exact();
        if lo.to_bits() == hi.to_bits() {
            Some(lo)
        } else {
            None
        }
    }

    /// Rounds `self` to the nearest integer (as `i64` for moderate values), returning `(k, self - k)`.
    fn nearest_int_and_frac(&self, len: usize) -> (i64, Self) {
        if self.zero || self.exp < -1 {
            return (0, *self);
        }
        let int_bits = self.exp + 1;
        let mut k = if int_bits <= 0 || int_bits >= 63 {
            0
        } else {
            (self.limbs[0] >> (64 - int_bits)) as i64
        };
        let frac_bit = if int_bits < 64 {
            (self.limbs[0] >> (63 - int_bits)) & 1
        } else {
            0
        };
        if frac_bit != 0 {
            k += 1;
        }
        if self.neg {
            k = -k;
        }
        let kf = Self::from_i64(k, len);
        (k, self.sub(&kf, len))
    }
}

fn normalize_slice(raw: &[u64], neg: bool, top_exp: i64, len: usize) -> Bf {
    let mut first = 0usize;
    while first < raw.len() && raw[first] == 0 {
        first += 1;
    }
    if first == raw.len() {
        return Bf::zero(len);
    }
    let lz = raw[first].leading_zeros();
    let exp = top_exp - (first as i64) * 64 - i64::from(lz);
    let mut limbs = [0u64; MAX_WORDS];
    let avail = raw.len() - first;
    let take = len.min(avail);
    if lz == 0 {
        limbs[..take].copy_from_slice(&raw[first..first + take]);
    } else {
        for i in 0..take {
            let hi = raw[first + i] << lz;
            let lo = if first + i + 1 < raw.len() {
                raw[first + i + 1] >> (64 - lz)
            } else {
                0
            };
            limbs[i] = hi | lo;
        }
    }
    Bf {
        neg,
        zero: false,
        exp,
        len,
        limbs,
    }
}

#[inline]
pub(crate) fn bf_pi(len: usize) -> Bf {
    Bf::from_fixed_be(&PI_WORDS, 4, len)
}

#[inline]
pub(crate) fn bf_ln2(len: usize) -> Bf {
    Bf::from_fixed_be(&LN2_WORDS, 4, len)
}

/// Fast fixed-size Payne-Hanek reduction modulo `pi/2` for `|x| > 1024.0` (or near-multiples).
/// Returns `(quadrant & 3, f_hi, f_lo)` where `x = (4*m + quadrant + f_hi + f_lo) * pi/2`
/// and `|f_hi + f_lo| <= 0.5`, retaining at least `128 - max_lz` exact bits of the fraction.
#[inline]
pub(crate) fn ph_reduce_pio2_frac(x: f64, max_lz: u32) -> Option<(i64, f64, f64)> {
    let bits = x.abs().to_bits();
    let e_raw = ((bits >> 52) & 0x7ff) as i64;
    let frac = bits & 0x000f_ffff_ffff_ffff;
    let e_lsb = e_raw - 1023 - 52;
    let mant = frac | (1u64 << 52);
    let start = if e_lsb >= 62 { ((e_lsb + 2) / 64) as usize } else { 0 };
    let mut acc = [0u64; 5];
    let mut carry = 0u128;
    for i in (0..4).rev() {
        let p = u128::from(mant) * u128::from(TWO_OVER_PI_WORDS[start + i]) + carry;
        acc[i + 1] = p as u64;
        carry = p >> 64;
    }
    acc[0] = carry as u64;
    let bit_pos_0 = (e_lsb + 67 - 64 * (start as i64)) as usize;
    let q_wi1 = (bit_pos_0 - 1) / 64;
    let q_bi1 = 63 - ((bit_pos_0 - 1) % 64);
    let q_wi0 = bit_pos_0 / 64;
    let q_bi0 = 63 - (bit_pos_0 % 64);
    let mut quad = ((((acc[q_wi1] >> q_bi1) & 1) << 1) | ((acc[q_wi0] >> q_bi0) & 1)) as i64;
    let fb = bit_pos_0 + 1;
    let fwi = fb / 64;
    let fbi = fb % 64;
    let (f0, f1) = if fbi == 0 {
        (acc[fwi], acc[fwi + 1])
    } else {
        (
            (acc[fwi] << fbi) | (acc[fwi + 1] >> (64 - fbi)),
            (acc[fwi + 1] << fbi) | (acc[fwi + 2] >> (64 - fbi)),
        )
    };
    let mut f128 = (u128::from(f0) << 64) | u128::from(f1);
    let f_neg = (f0 >> 63) != 0;
    if f_neg {
        quad = (quad + 1) & 3;
        f128 = f128.wrapping_neg();
    }
    if f128 == 0 {
        return None;
    }
    let lz = f128.leading_zeros();
    if lz > max_lz {
        return None;
    }
    let norm = f128 << lz;
    let top = (norm >> 64) as u64;
    let bot = norm as u64;
    let hi = ((top >> 11) as f64) * f64::from_bits(((1023i64 - 53 - lz as i64) as u64) << 52);
    let lo_u64 = ((top & 0x7ff) << 42) | (bot >> 22);
    let lo = (lo_u64 as f64) * f64::from_bits(((1023i64 - 106 - lz as i64) as u64) << 52);
    let neg_r = f_neg ^ (x < 0.0);
    if x < 0.0 {
        quad = (-quad) & 3;
    }
    if neg_r {
        Some((quad, -hi, -lo))
    } else {
        Some((quad, hi, lo))
    }
}

/// Exact Payne-Hanek range reduction modulo `pi/2` using 5,372-bit `TWO_OVER_PI_WORDS`.
/// Returns `(quadrant & 3, r, r_err_exp)` where `x = (4*m + quadrant) * pi/2 + r`, `|r| <= pi/4`.
pub(crate) fn bf_reduce_pio2(x: f64, len: usize) -> (u8, Bf, i64) {
    let abs_x = x.abs();
    let bx = Bf::from_f64(abs_x, len);
    let pi2 = bf_pi(len).scale2(-1);
    if bx.exp < 0 {
        let r = if x < 0.0 { bx.negate() } else { bx };
        return (0, r, r.exp - (len as i64 * 64 - 16));
    }
    // Extract exact integer `m` bits of `abs_x` * `2/pi` modulo 4 (need >= 3 integer bits + frac bits).
    // `abs_x` = mant * 2^e_lsb where mant is 53-bit integer.
    let bits = abs_x.to_bits();
    let e_raw = ((bits >> 52) & 0x7ff) as i64;
    let frac = bits & 0x000f_ffff_ffff_ffff;
    let (e_lsb, mant) = if e_raw == 0 {
        (-1074i64, frac)
    } else {
        (e_raw - 1023 - 52, frac | (1u64 << 52))
    };
    // Multiply `mant` by exact window of `TWO_OVER_PI_WORDS` (4 int bits -> MSB weight 2^3).
    // We want bit positions representing weights `<= 2^1` down to `2^(-(len*64 + 64))`.
    // In TWO_OVER_PI_WORDS, bit `k` from MSB (0-indexed) has weight `2^(3 - k)`.
    // Product term `mant * 2^e_lsb * bit_weight` contributes weight `2^(e_lsb + 3 - k)`.
    let work_words = len + 3;
    // Choose start bit index such that we capture down to weight 2^(-(len*64+64)) and mod 4 above.
    // Top weight we care about is 2^2 (since mod 4 keeps 2^1 and 2^0).
    let mut start_word = 0usize;
    let max_k = e_lsb + 53 + 2; // highest k where e_lsb + 52 + 3 - k >= 2
    if max_k > 64 * 2 {
        start_word = ((max_k - 64) / 64) as usize;
    }
    let slice_len = (work_words + 2).min(TWO_OVER_PI_WORDS.len() - start_word);
    // Compute exact product of `mant` (u64) with `TWO_OVER_PI_WORDS[start_word..start_word+slice_len]`.
    let mut acc = [0u64; MAX_WORDS + 8];
    let mut carry = 0u128;
    for i in (0..slice_len).rev() {
        let p = u128::from(mant) * u128::from(TWO_OVER_PI_WORDS[start_word + i]) + carry;
        acc[i + 1] = p as u64;
        carry = p >> 64;
    }
    acc[0] = carry as u64;
    // Bit 63 of `acc[1]` (i.e. MSB of TWO_OVER_PI_WORDS[start_word]) has weight:
    // `2^(e_lsb + 3 - 64 * start_word)`.
    // Thus bit 63 of `acc[0]` has weight `2^(e_lsb + 3 - 64 * start_word + 64)`.
    let top_weight = e_lsb + 3 - 64 * (start_word as i64) + 64;
    // Split `acc` into integer part (mod 4) and fractional part `f in [0, 1)`.
    // Integer bit 0 has weight `2^0`, so it sits at offset `top_weight` bits from MSB of `acc[0]`.
    let int_offset = top_weight; // >= 0
    let mut quad: i64 = 0;
    let mut frac_words = [0u64; MAX_WORDS + 4];
    if int_offset >= 0 {
        let bit_pos_0 = int_offset as usize;
        let get_bit = |bp: isize| -> u64 {
            if bp < 0 {
                return 0;
            }
            let wi = (bp as usize) / 64;
            let bi = 63 - ((bp as usize) % 64);
            if wi < slice_len + 1 {
                (acc[wi] >> bi) & 1
            } else {
                0
            }
        };
        quad = ((get_bit(bit_pos_0 as isize - 1) << 1) | get_bit(bit_pos_0 as isize)) as i64;
        // Fractional bits start at `bit_pos_0 + 1`.
        let fb = bit_pos_0 + 1;
        let fwi = fb / 64;
        let fbi = fb % 64;
        for (dst, item) in frac_words.iter_mut().take(len + 2).enumerate() {
            let src = fwi + dst;
            let hi = if src < slice_len + 1 { acc[src] } else { 0 };
            let lo = if src + 1 < slice_len + 1 { acc[src + 1] } else { 0 };
            *item = if fbi == 0 {
                hi
            } else {
                (hi << fbi) | (lo >> (64 - fbi))
            };
        }
    } else {
        // Shift right by `-int_offset`.
        let rsh = (-int_offset) as usize;
        let rwi = rsh / 64;
        let rbi = rsh % 64;
        for (dst, item) in frac_words.iter_mut().enumerate().take(len + 2) {
            let val = if dst < rwi {
                0
            } else {
                let s = dst - rwi;
                let lo = if s < slice_len + 1 { acc[s] } else { 0 };
                let hi = if s > 0 && s - 1 < slice_len + 1 { acc[s - 1] } else { 0 };
                if rbi == 0 { lo } else { (lo >> rbi) | (hi << (64 - rbi)) }
            };
            *item = val;
        }
    }
    let mut f = Bf::from_fixed_be(&frac_words[..len + 2], 0, len);
    if !f.zero && f.exp >= -1 {
        // f >= 0.5 -> round up quadrant and make f in [-0.5, 0).
        quad = (quad + 1) & 3;
        f = f.sub(&Bf::from_u64(1, len), len);
    }
    let r = f.mul(&pi2, len);
    let q_signed = if x < 0.0 { (-quad) & 3 } else { quad & 3 } as u8;
    let r_signed = if x < 0.0 { r.negate() } else { r };
    // Precision lost only if r is tiny; err is strictly bounded by 2^(-(len*64 - 96)).
    let err_exp = -(len as i64 * 64 - 96);
    (q_signed, r_signed, err_exp)
}

/// Evaluates `exp(x)` at `len` words returning `(value, abs_err_exp)`.
pub(crate) fn bf_exp(x: &Bf, len: usize) -> (Bf, i64) {
    if x.zero {
        return (Bf::from_u64(1, len), -(len as i64 * 64));
    }
    let ln2 = bf_ln2(len);
    let inv_ln2 = ln2.recip(len);
    let k_bf = x.mul(&inv_ln2, len);
    let (k, _) = k_bf.nearest_int_and_frac(len);
    let r = x.sub(&ln2.mul(&Bf::from_i64(k, len), len), len);
    // Halve `r` by `2^s` so `|r| <= 2^-16`.
    let s = if r.zero { 0 } else { (r.exp + 17).max(0) as usize };
    let t = r.scale2(-(s as i64));
    let mut sum = Bf::from_u64(1, len);
    let mut term = Bf::from_u64(1, len);
    let stop_exp = -(len as i64 * 64) - 8;
    for n in 1u64..1000 {
        term = term.mul(&t, len).div_u64(n, len);
        sum = sum.add(&term, len);
        if term.zero || term.exp < stop_exp {
            break;
        }
    }
    for _ in 0..s {
        sum = sum.mul(&sum, len);
    }
    let val = sum.scale2(k);
    let err_exp = val.exp - (len as i64 * 64 - 48 - s as i64 - 8);
    (val, err_exp)
}

/// Evaluates `ln(x)` for `x > 0` at `len` words returning `(value, abs_err_exp)`.
pub(crate) fn bf_log(x: &Bf, len: usize) -> (Bf, i64) {
    let one = Bf::from_u64(1, len);
    let mut m = *x;
    let e = m.exp;
    // Normalize m into [1, 2) by dividing out 2^e.
    m = m.scale2(-e);
    let mut s = 0usize;
    let close_to_one = m.sub(&one, len);
    if e == 0 && !close_to_one.zero && close_to_one.exp < -16 {
        // Already close to 1: skip square roots to avoid cancellation!
    } else {
        // Take `s` square roots until `|m - 1| < 2^-16`.
        while s < 18 {
            let d = m.sub(&one, len);
            if d.zero || d.exp < -16 {
                break;
            }
            m = m.sqrt(len);
            s += 1;
        }
    }
    // ln(m) = 2 * atanh((m - 1) / (m + 1)).
    let num = m.sub(&one, len);
    let den = m.add(&one, len);
    let u = num.div(&den, len);
    let u2 = u.mul(&u, len);
    let mut term = u;
    let mut sum = u;
    let stop_exp = if sum.zero {
        -(len as i64 * 64)
    } else {
        sum.exp - (len as i64 * 64) - 8
    };
    for n in 1u64..1000 {
        term = term.mul(&u2, len);
        let add = term.div_u64(2 * n + 1, len);
        sum = sum.add(&add, len);
        if add.zero || add.exp < stop_exp {
            break;
        }
    }
    let ln_m = sum.scale2(1 + s as i64);
    let val = if e == 0 {
        ln_m
    } else {
        ln_m.add(&bf_ln2(len).mul(&Bf::from_i64(e, len), len), len)
    };
    let top = if e == 0 {
        val.exp
    } else {
        val.exp
            .max(e.unsigned_abs().checked_ilog2().unwrap_or(0) as i64 + 1)
    };
    let err_exp = top - (len as i64 * 64 - 48 - s as i64);
    (val, err_exp)
}

/// Evaluates `sin(r)` and `cos(r)` for `|r| <= pi/4` returning `(sin, cos, err_exp)`.
pub(crate) fn bf_sincos(r: &Bf, len: usize) -> (Bf, Bf, i64) {
    if r.zero {
        return (Bf::zero(len), Bf::from_u64(1, len), -(len as i64 * 64));
    }
    // Halve `r` by `2^s` so `|t| < 2^-12`, then reconstruct via double-angle formula.
    let s = (r.exp + 13).max(0) as usize;
    let t = r.scale2(-(s as i64));
    let t2 = t.mul(&t, len);
    let one = Bf::from_u64(1, len);
    let mut sin_v = t;
    let mut cos_v = one;
    let mut term_s = t;
    let mut term_c = one;
    let stop_exp = -(len as i64 * 64) - 8;
    for k in 1u64..1000 {
        term_c = term_c.mul(&t2, len).div_u64((2 * k - 1) * (2 * k), len).negate();
        cos_v = cos_v.add(&term_c, len);
        term_s = term_s.mul(&t2, len).div_u64((2 * k) * (2 * k + 1), len).negate();
        sin_v = sin_v.add(&term_s, len);
        if (term_s.zero || term_s.exp < stop_exp) && (term_c.zero || term_c.exp < stop_exp) {
            break;
        }
    }
    for _ in 0..s {
        // sin(2u) = 2 sin(u) cos(u), cos(2u) = 2 cos^2(u) - 1
        let next_s = sin_v.mul(&cos_v, len).scale2(1);
        let next_c = cos_v.mul(&cos_v, len).scale2(1).sub(&one, len);
        sin_v = next_s;
        cos_v = next_c;
    }
    let err_exp = -(len as i64 * 64 - 48 - s as i64);
    (sin_v, cos_v, err_exp)
}

/// Evaluates `atan(x)` at `len` words returning `(value, abs_err_exp)`.
pub(crate) fn bf_atan(x: &Bf, len: usize) -> (Bf, i64) {
    if x.zero {
        return (Bf::zero(len), -(len as i64 * 64));
    }
    let neg = x.neg;
    let mut a = x.abs();
    let one = Bf::from_u64(1, len);
    let recip_mode = a.exp >= 0;
    if recip_mode {
        a = a.recip(len);
    }
    let mut s = 0usize;
    while s < 18 && !a.zero && a.exp > -14 {
        // atan(a) = 2 * atan(a / (1 + sqrt(1 + a^2)))
        let d = one.add(&a.mul(&a, len), len).sqrt(len).add(&one, len);
        a = a.div(&d, len);
        s += 1;
    }
    let a2 = a.mul(&a, len);
    let mut term = a;
    let mut sum = a;
    let stop_exp = sum.exp - (len as i64 * 64) - 8;
    for k in 1u64..1000 {
        term = term.mul(&a2, len).negate();
        let add = term.div_u64(2 * k + 1, len);
        sum = sum.add(&add, len);
        if add.zero || add.exp < stop_exp {
            break;
        }
    }
    let mut val = sum.scale2(s as i64);
    if recip_mode {
        val = bf_pi(len).scale2(-1).sub(&val, len);
    }
    if neg {
        val = val.negate();
    }
    let err_exp = val.exp.max(0) - (len as i64 * 64 - 48 - s as i64);
    (val, err_exp)
}

/// Checks if positive finite `x = sig_odd * 2^e_min` is an exact `(1 << k)`-th binary rational power.
/// Returns `Some((root_odd, root_exp))` when exact so `pow(x, m / 2^k)` terminates without Ziv.
pub(crate) fn exact_pow2_root(sig_odd: u64, e_min: i64, k: u32) -> Option<(u64, i64)> {
    let denom = 1i64.checked_shl(k)?;
    if e_min.rem_euclid(denom) != 0 {
        return None;
    }
    let mut r = sig_odd;
    for _ in 0..k {
        let s = isqrt_u64(r);
        if s.checked_mul(s)? != r {
            return None;
        }
        r = s;
    }
    Some((r, e_min / denom))
}

fn isqrt_u64(n: u64) -> u64 {
    if n < 2 {
        return n;
    }
    let mut x = 1u64 << (32 - n.leading_zeros() / 2);
    loop {
        let next = (x + n / x) >> 1;
        if next >= x {
            return x;
        }
        x = next;
    }
}

/// Exact integer binary exponentiation of `(base_odd, base_exp)^exp_abs` when result fits in `f64` range.
/// Returns `Some(f64)` if exact or provably overflowing/underflowing, `None` if needs BigFloat.
pub(crate) fn exact_pow_int_f64(neg_result: bool, x: f64, y_abs: u64, y_neg: bool) -> f64 {
    // Check magnitude quickly using log2 approximation so huge powers return immediately.
    let log2_x = x.abs().to_bits();
    let e_raw = ((log2_x >> 52) & 0x7ff) as i64;
    let frac = log2_x & 0x000f_ffff_ffff_ffff;
    let (mut e_min, mut mant) = if e_raw == 0 {
        (-1074i64, frac)
    } else {
        (e_raw - 1023 - 52, frac | (1u64 << 52))
    };
    let tz = mant.trailing_zeros();
    mant >>= tz;
    e_min += i64::from(tz);

    if mant == 1 {
        // Exact power of two: (2^e_min)^y.
        let total_e = if y_neg {
            e_min.saturating_mul(-(y_abs as i128).min(i64::MAX as i128) as i64)
        } else {
            e_min.saturating_mul(y_abs.min(i64::MAX as u64) as i64)
        };
        let sign = if neg_result { 1u64 << 63 } else { 0 };
        if total_e > 1023 {
            return f64::from_bits(sign | 0x7ff0_0000_0000_0000);
        }
        if total_e < -1075 {
            return f64::from_bits(sign);
        }
        let mut r = Bf::from_u64(1, 4);
        r.exp = total_e;
        r.neg = neg_result;
        return r.to_f64_exact();
    }

    // For non-power-of-two exact integer powers with large exponent, compute in escalating Bf.
    if !y_neg && y_abs <= 128 {
        let mut acc = Bf::from_u64(1, 64);
        let mut base = Bf::from_f64(x.abs(), 64);
        let mut e = y_abs;
        let mut exact = true;
        // Track exact bit length: if mant_bits * y_abs <= 4096, result is completely exact!
        let sig_bits = 64 - mant.leading_zeros() as usize;
        if sig_bits * (y_abs as usize) <= 4096 {
            while e > 0 {
                if (e & 1) != 0 {
                    acc = acc.mul(&base, 64);
                }
                e >>= 1;
                if e > 0 {
                    base = base.mul(&base, 64);
                }
            }
            acc.neg = neg_result;
            return acc.to_f64_exact();
        }
        let _ = exact;
        exact = false;
        let _ = exact;
    }

    // Fall through to escalating Bf exp(y * ln(|x|)).
    let y_signed = if y_neg { -(y_abs as f64) } else { y_abs as f64 };
    let r = bf_pow_ziv_f64(x.abs(), y_signed);
    if neg_result { -r } else { r }
}

/// Evaluates `x^y` for positive finite `x` and finite `y` using escalating `Bf` precision.
pub(crate) fn bf_pow_ziv_f64(x: f64, y: f64) -> f64 {
    // Handle exact dyadic rational exponents y = m / 2^k where x is an exact 2^k-th power.
    let yb = y.to_bits();
    let ye_raw = ((yb >> 52) & 0x7ff) as i64;
    let y_frac = yb & 0x000f_ffff_ffff_ffff;
    if ye_raw != 0 || y_frac != 0 {
        let (mut ye_min, mut ym) = if ye_raw == 0 {
            (-1074i64, y_frac)
        } else {
            (ye_raw - 1023 - 52, y_frac | (1u64 << 52))
        };
        let ytz = ym.trailing_zeros();
        ym >>= ytz;
        ye_min += i64::from(ytz);
        if (-5..0).contains(&ye_min) {
            let k = (-ye_min) as u32;
            let xb = x.to_bits();
            let xe_raw = ((xb >> 52) & 0x7ff) as i64;
            let x_frac = xb & 0x000f_ffff_ffff_ffff;
            let (mut xe_min, mut xm) = if xe_raw == 0 {
                (-1074i64, x_frac)
            } else {
                (xe_raw - 1023 - 52, x_frac | (1u64 << 52))
            };
            let xtz = xm.trailing_zeros();
            xm >>= xtz;
            xe_min += i64::from(xtz);
            if let Some((root_odd, root_exp)) = exact_pow2_root(xm, xe_min, k) {
                if y > 0.0 && ym <= 64 {
                    let sig_bits = 64 - root_odd.leading_zeros() as usize;
                    if sig_bits * (ym as usize) <= 4096 {
                        let mut acc = Bf::from_u64(1, 64);
                        let mut base = Bf::from_u64(root_odd, 64).scale2(root_exp);
                        let mut e = ym;
                        while e > 0 {
                            if (e & 1) != 0 {
                                acc = acc.mul(&base, 64);
                            }
                            e >>= 1;
                            if e > 0 {
                                base = base.mul(&base, 64);
                            }
                        }
                        return acc.to_f64_exact();
                    }
                }
            }
        }
    }

    for &len in &[4usize, 8, 16, 32, 64] {
        let bx = Bf::from_f64(x, len);
        let by = Bf::from_f64(y, len);
        let (lnx, lnx_err) = bf_log(&bx, len);
        let prod = by.mul(&lnx, len);
        let prod_err = lnx_err + by.exp + 2;
        if !prod.zero && prod.exp >= 10 {
            // Check guaranteed overflow/underflow (> 800 or < -800).
            if prod.exp >= 11 || prod.limbs[0] > (800u64 << (64 - 11)) {
                return if prod.neg { 0.0 } else { f64::INFINITY };
            }
        }
        let (val, exp_err) = bf_exp(&prod, len);
        let total_err = (val.exp + prod_err + 2).max(exp_err) + 2;
        if let Some(res) = val.round_f64_checked(total_err) {
            return res;
        }
    }
    // At 4096 bits, no known IEEE-754 f64 pow input remains unresolved.
    let bx = Bf::from_f64(x, 64);
    let by = Bf::from_f64(y, 64);
    let (lnx, _) = bf_log(&bx, 64);
    let (val, _) = bf_exp(&by.mul(&lnx, 64), 64);
    val.to_f64_exact()
}

/// Evaluates `x^y` for positive finite `x` and finite `y` rounded strictly to `f32`.
pub(crate) fn bf_pow_ziv_f32(x: f32, y: f32) -> f32 {
    let xd = x as f64;
    let yd = y as f64;
    // Check exact integer/dyadic power in f64 range first.
    let yb = y.to_bits();
    let ye_raw = ((yb >> 23) & 0xff) as i64;
    let y_frac = yb & 0x7f_ffff;
    if ye_raw != 0 || y_frac != 0 {
        let (mut ye_min, mut ym) = if ye_raw == 0 {
            (-149i64, y_frac as u64)
        } else {
            (ye_raw - 127 - 23, (y_frac | (1 << 23)) as u64)
        };
        let ytz = ym.trailing_zeros();
        ym >>= ytz;
        ye_min += i64::from(ytz);
        if ye_min >= 0 && y > 0.0 && ye_min == 0 && ym <= 64 {
            let mut acc = Bf::from_u64(1, 32);
            let mut base = Bf::from_f64(xd, 32);
            let mut e = ym;
            while e > 0 {
                if (e & 1) != 0 { acc = acc.mul(&base, 32); }
                e >>= 1;
                if e > 0 { base = base.mul(&base, 32); }
            }
            return acc.to_f32_exact();
        }
        if (-4..0).contains(&ye_min) && y > 0.0 && ym <= 64 {
            let k = (-ye_min) as u32;
            let xb = x.to_bits();
            let xe_raw = ((xb >> 23) & 0xff) as i64;
            let x_frac = xb & 0x7f_ffff;
            let (mut xe_min, mut xm) = if xe_raw == 0 {
                (-149i64, x_frac as u64)
            } else {
                (xe_raw - 127 - 23, (x_frac | (1 << 23)) as u64)
            };
            let xtz = xm.trailing_zeros();
            xm >>= xtz;
            xe_min += i64::from(xtz);
            if let Some((root_odd, root_exp)) = exact_pow2_root(xm, xe_min, k) {
                let mut acc = Bf::from_u64(1, 32);
                let mut base = Bf::from_u64(root_odd, 32).scale2(root_exp);
                let mut e = ym;
                while e > 0 {
                    if (e & 1) != 0 { acc = acc.mul(&base, 32); }
                    e >>= 1;
                    if e > 0 { base = base.mul(&base, 32); }
                }
                return acc.to_f32_exact();
            }
        }
    }
    for &len in &[4usize, 8, 16, 32] {
        let bx = Bf::from_f64(xd, len);
        let by = Bf::from_f64(yd, len);
        let (lnx, lnx_err) = bf_log(&bx, len);
        let prod = by.mul(&lnx, len);
        let prod_err = lnx_err + by.exp + 2;
        if !prod.zero && prod.exp >= 8 {
            return if prod.neg { 0.0 } else { f32::INFINITY };
        }
        let (val, exp_err) = bf_exp(&prod, len);
        let total_err = (val.exp + prod_err + 2).max(exp_err) + 2;
        if let Some(res) = val.round_f32_checked(total_err) {
            return res;
        }
    }
    let bx = Bf::from_f64(xd, 32);
    let by = Bf::from_f64(yd, 32);
    let (lnx, _) = bf_log(&bx, 32);
    let (val, _) = bf_exp(&by.mul(&lnx, 32), 32);
    val.to_f32_exact()
}
