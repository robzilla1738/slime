//! Exact base-10 fixed/scaled `Decimal` (`i128` mantissa, scale `0..=38`).
//!
//! Designed for financial and monetary values with zero binary floating-point
//! intermediates: `add`, `sub`, and `mul` are exact (returning `None` on overflow
//! rather than silently rounding or truncating); `div` requires an explicit
//! target scale and [`RoundMode`].

use core::cmp::Ordering;
use core::fmt;

/// Maximum decimal fractional scale supported by [`Decimal`].
pub const MAX_DECIMAL_SCALE: u8 = 38;

/// Rounding mode used for explicit rounding and [`Decimal::checked_div`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoundMode {
    /// Round to nearest; exact ties go to the even last retained digit.
    HalfEven,
    /// Round to nearest; exact ties go away from zero.
    HalfUp,
    /// Truncate toward zero.
    Trunc,
}

/// Exact signed decimal value equal to `mantissa * 10^(-scale)`.
#[derive(Clone, Copy, Debug)]
pub struct Decimal {
    mantissa: i128,
    scale: u8,
}

const POW10_U128: [u128; 39] = build_pow10();

const fn build_pow10() -> [u128; 39] {
    let mut t = [1u128; 39];
    let mut i = 1;
    while i < 39 {
        t[i] = t[i - 1] * 10;
        i += 1;
    }
    t
}

/// Minimal unsigned 256-bit integer (little-endian `u64` limbs) for exact
/// intermediate `Decimal` multiplication and division.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct U256([u64; 4]);

impl U256 {
    #[inline]
    fn from_u128(v: u128) -> Self {
        Self([v as u64, (v >> 64) as u64, 0, 0])
    }

    #[inline]
    fn mul_u128(a: u128, b: u128) -> Self {
        let al = [a as u64, (a >> 64) as u64];
        let bl = [b as u64, (b >> 64) as u64];
        let mut out = [0u64; 4];
        for i in 0..2 {
            let mut carry = 0u128;
            for j in 0..2 {
                let p = (al[i] as u128) * (bl[j] as u128) + (out[i + j] as u128) + carry;
                out[i + j] = p as u64;
                carry = p >> 64;
            }
            out[i + 2] = carry as u64;
        }
        Self(out)
    }

    fn mul_pow10(mut self, exp: u32) -> Option<Self> {
        for _ in 0..exp {
            let mut carry = 0u128;
            for limb in &mut self.0 {
                let p = (*limb as u128) * 10 + carry;
                *limb = p as u64;
                carry = p >> 64;
            }
            if carry != 0 {
                return None;
            }
        }
        Some(self)
    }

    fn div_rem_u64(self, d: u64) -> (Self, u64) {
        let mut q = [0u64; 4];
        let mut rem = 0u128;
        let d128 = d as u128;
        for i in (0..4).rev() {
            let cur = (rem << 64) | (self.0[i] as u128);
            q[i] = (cur / d128) as u64;
            rem = cur % d128;
        }
        (Self(q), rem as u64)
    }

    fn div_rem_u128(self, d: u128) -> (Self, u128) {
        let mut q = [0u64; 4];
        let mut rem = 0u128;
        let mut rem_hi = 0u64;
        for bit in (0..256).rev() {
            let carry_top = rem >> 127;
            rem = (rem << 1) | (((self.0[bit / 64] >> (bit % 64)) & 1) as u128);
            rem_hi = ((rem_hi << 1) | (carry_top as u64)) & 1;
            if rem_hi != 0 || rem >= d {
                rem = rem.wrapping_sub(d);
                rem_hi = 0;
                q[bit / 64] |= 1u64 << (bit % 64);
            }
        }
        (Self(q), rem)
    }

    fn to_u128(self) -> Option<u128> {
        if self.0[2] != 0 || self.0[3] != 0 {
            None
        } else {
            Some((self.0[0] as u128) | ((self.0[1] as u128) << 64))
        }
    }
}

fn finish_signed(neg: bool, mag: u128, scale: u8) -> Option<Decimal> {
    if scale > MAX_DECIMAL_SCALE {
        return None;
    }
    if mag == 0 {
        return Some(Decimal { mantissa: 0, scale });
    }
    if neg {
        if mag > (i128::MAX as u128) + 1 {
            None
        } else if mag == (i128::MAX as u128) + 1 {
            Some(Decimal { mantissa: i128::MIN, scale })
        } else {
            Some(Decimal { mantissa: -(mag as i128), scale })
        }
    } else if mag > i128::MAX as u128 {
        None
    } else {
        Some(Decimal { mantissa: mag as i128, scale })
    }
}

fn should_round_up(mode: RoundMode, rem: u128, div: u128, q_is_odd: bool) -> bool {
    if rem == 0 {
        return false;
    }
    match mode {
        RoundMode::Trunc => false,
        RoundMode::HalfUp => {
            // Compare 2 * rem vs div without overflow.
            let half = div / 2;
            let odd = div & 1;
            rem > half || (odd == 0 && rem == half)
        }
        RoundMode::HalfEven => {
            let half = div / 2;
            let odd = div & 1;
            rem > half || (odd == 0 && rem == half && q_is_odd)
        }
    }
}

impl Decimal {
    /// Zero with scale `0`.
    pub const ZERO: Self = Self { mantissa: 0, scale: 0 };

    /// Constructs a `Decimal` from an `i128` mantissa and scale `0..=38`.
    #[inline]
    pub const fn new(mantissa: i128, scale: u8) -> Option<Self> {
        if scale > MAX_DECIMAL_SCALE {
            None
        } else {
            Some(Self { mantissa, scale })
        }
    }

    /// Constructs a `Decimal` with scale `0` from an `i128`.
    #[inline]
    pub const fn from_i128(v: i128) -> Self {
        Self { mantissa: v, scale: 0 }
    }

    /// Returns the raw signed mantissa.
    #[inline]
    pub const fn mantissa(self) -> i128 {
        self.mantissa
    }

    /// Returns the fractional decimal scale (`0..=38`).
    #[inline]
    pub const fn scale(self) -> u8 {
        self.scale
    }

    /// Strips trailing fractional zeros; normalizes zero to scale `0`.
    pub fn normalize(mut self) -> Self {
        if self.mantissa == 0 {
            return Self::ZERO;
        }
        while self.scale > 0 && self.mantissa % 10 == 0 {
            self.mantissa /= 10;
            self.scale -= 1;
        }
        self
    }

    /// Parses an exact base-10 decimal string (optional `+`/`-`, digits, optional `.digits`).
    /// Rejects scientific notation, whitespace, and values exceeding `i128` / scale `38`.
    pub fn parse_str(s: &str) -> Option<Self> {
        let bytes = s.as_bytes();
        if bytes.is_empty() {
            return None;
        }
        let (neg, rest) = match bytes[0] {
            b'-' => (true, &bytes[1..]),
            b'+' => (false, &bytes[1..]),
            _ => (false, bytes),
        };
        if rest.is_empty() {
            return None;
        }
        let mut mag = 0u128;
        let mut scale = 0u8;
        let mut seen_dot = false;
        let mut seen_digit = false;
        for &b in rest {
            match b {
                b'.' if !seen_dot => seen_dot = true,
                b'0'..=b'9' => {
                    seen_digit = true;
                    if seen_dot {
                        scale = scale.checked_add(1)?;
                    }
                    mag = mag.checked_mul(10)?.checked_add((b - b'0') as u128)?;
                }
                _ => return None,
            }
        }
        if !seen_digit {
            return None;
        }
        finish_signed(neg, mag, scale)
    }

    /// Exact addition; returns `None` if the exact sum cannot fit in `i128` with scale `<= 38`.
    pub fn checked_add(self, rhs: Self) -> Option<Self> {
        if let Some(res) = Self::try_add_scaled(self, rhs) {
            return Some(res);
        }
        Self::try_add_scaled(self.normalize(), rhs.normalize())
    }

    fn try_add_scaled(a: Self, b: Self) -> Option<Self> {
        let (am, bm, scale) = if a.scale >= b.scale {
            let factor = POW10_U128[(a.scale - b.scale) as usize] as i128;
            (a.mantissa, b.mantissa.checked_mul(factor)?, a.scale)
        } else {
            let factor = POW10_U128[(b.scale - a.scale) as usize] as i128;
            (a.mantissa.checked_mul(factor)?, b.mantissa, b.scale)
        };
        Some(Self { mantissa: am.checked_add(bm)?, scale })
    }

    /// Exact subtraction; returns `None` on overflow.
    pub fn checked_sub(self, rhs: Self) -> Option<Self> {
        let neg_rhs = Self {
            mantissa: rhs.mantissa.checked_neg()?,
            scale: rhs.scale,
        };
        self.checked_add(neg_rhs)
    }

    /// Exact multiplication; strips only exact trailing zeros to fit scale `<= 38` and `i128`.
    /// Never rounds or drops non-zero digits.
    pub fn checked_mul(self, rhs: Self) -> Option<Self> {
        if self.mantissa == 0 || rhs.mantissa == 0 {
            return Some(Self::ZERO);
        }
        let neg = (self.mantissa < 0) ^ (rhs.mantissa < 0);
        let max_mag = if neg { (i128::MAX as u128) + 1 } else { i128::MAX as u128 };
        let mut prod = U256::mul_u128(self.mantissa.unsigned_abs(), rhs.mantissa.unsigned_abs());
        let mut scale = (self.scale as u16) + (rhs.scale as u16);
        let mag = loop {
            if scale <= MAX_DECIMAL_SCALE as u16 {
                if let Some(m) = prod.to_u128() {
                    if m <= max_mag {
                        break m;
                    }
                }
            }
            if scale == 0 {
                return None;
            }
            let (q, r) = prod.div_rem_u64(10);
            if r != 0 {
                return None;
            }
            prod = q;
            scale -= 1;
        };
        finish_signed(neg, mag, scale as u8)
    }

    /// Division rounded to `target_scale` (`0..=38`) using explicit `mode`.
    /// Returns `None` on divide-by-zero, invalid scale, or overflow.
    pub fn checked_div(self, rhs: Self, target_scale: u8, mode: RoundMode) -> Option<Self> {
        if rhs.mantissa == 0 || target_scale > MAX_DECIMAL_SCALE {
            return None;
        }
        if self.mantissa == 0 {
            return Some(Self { mantissa: 0, scale: target_scale });
        }
        let neg = (self.mantissa < 0) ^ (rhs.mantissa < 0);
        let num_base = U256::from_u128(self.mantissa.unsigned_abs());
        let den = rhs.mantissa.unsigned_abs();
        let shift = (target_scale as i32) + (rhs.scale as i32) - (self.scale as i32);
        let (q, rem, eff_den) = if shift >= 0 {
            let num = num_base.mul_pow10(shift as u32)?;
            let (q, r) = num.div_rem_u128(den);
            (q, r, den)
        } else {
            // Divide by 10^(-shift) * den cleanly in two exact steps (floor + combined rem).
            let mut cur = num_base;
            let mut rem_acc = 0u128;
            let mut step_div = 1u128;
            for _ in 0..(-shift) {
                let (nq, nr) = cur.div_rem_u64(10);
                rem_acc += (nr as u128) * step_div;
                step_div = step_div.checked_mul(10)?;
                cur = nq;
            }
            let (q, r) = cur.div_rem_u128(den);
            let total_den = step_div.checked_mul(den)?;
            let total_rem = r.checked_mul(step_div)?.checked_add(rem_acc)?;
            (q, total_rem, total_den)
        };
        let mut mag = q.to_u128()?;
        if should_round_up(mode, rem, eff_den, (mag & 1) != 0) {
            mag = mag.checked_add(1)?;
        }
        finish_signed(neg, mag, target_scale)
    }

    /// Rounds this decimal to `target_scale` (`0..=38`) using explicit `mode`.
    pub fn round_to(self, target_scale: u8, mode: RoundMode) -> Option<Self> {
        if target_scale > MAX_DECIMAL_SCALE {
            return None;
        }
        if target_scale >= self.scale {
            let factor = POW10_U128[(target_scale - self.scale) as usize] as i128;
            return Some(Self {
                mantissa: self.mantissa.checked_mul(factor)?,
                scale: target_scale,
            });
        }
        let neg = self.mantissa < 0;
        let div = POW10_U128[(self.scale - target_scale) as usize];
        let abs = self.mantissa.unsigned_abs();
        let mut q = abs / div;
        let r = abs % div;
        if should_round_up(mode, r, div, (q & 1) != 0) {
            q = q.checked_add(1)?;
        }
        finish_signed(neg, q, target_scale)
    }

    fn int_and_frac(self) -> (bool, u128, u128, u8) {
        let n = self.normalize();
        let neg = n.mantissa < 0;
        let abs = n.mantissa.unsigned_abs();
        let p = POW10_U128[n.scale as usize];
        (neg, abs / p, abs % p, n.scale)
    }
}

impl PartialEq for Decimal {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for Decimal {}

impl PartialOrd for Decimal {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Decimal {
    fn cmp(&self, other: &Self) -> Ordering {
        let (an, ai, af, asc) = self.int_and_frac();
        let (bn, bi, bf, bsc) = other.int_and_frac();
        if an != bn {
            return if an { Ordering::Less } else { Ordering::Greater };
        }
        let mag_ord = ai.cmp(&bi).then_with(|| {
            if asc == bsc {
                af.cmp(&bf)
            } else if asc > bsc {
                let f = U256::mul_u128(bf, POW10_U128[(asc - bsc) as usize]);
                match (U256::from_u128(af).to_u128(), f.to_u128()) {
                    (Some(a), Some(b)) => a.cmp(&b),
                    (Some(_), None) => Ordering::Less,
                    _ => unreachable!("normalized fractional part fits in u128"),
                }
            } else {
                let f = U256::mul_u128(af, POW10_U128[(bsc - asc) as usize]);
                match (f.to_u128(), U256::from_u128(bf).to_u128()) {
                    (Some(a), Some(b)) => a.cmp(&b),
                    (None, Some(_)) => Ordering::Greater,
                    _ => unreachable!("normalized fractional part fits in u128"),
                }
            }
        });
        if an { mag_ord.reverse() } else { mag_ord }
    }
}

impl fmt::Display for Decimal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.mantissa < 0 {
            f.write_str("-")?;
        }
        let abs = self.mantissa.unsigned_abs();
        if self.scale == 0 {
            return write!(f, "{abs}");
        }
        let p = POW10_U128[self.scale as usize];
        write!(f, "{}.{:0width$}", abs / p, abs % p, width = self.scale as usize)
    }
}
