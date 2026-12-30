//! Arbitrary-precision signed integers (`BigInt`) in pure safe Rust.
//!
//! Representation: sign-magnitude with little-endian `u32` limbs (`base = 2^32`).
//! Invariant: no trailing zero limbs, and zero is always non-negative (`limbs == []`).

use core::cmp::Ordering;
use core::fmt;

/// Arbitrary-precision signed integer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BigInt {
    neg: bool,
    limbs: Vec<u32>,
}

fn trim(limbs: &mut Vec<u32>) {
    while limbs.last() == Some(&0) {
        limbs.pop();
    }
}

fn cmp_mag(a: &[u32], b: &[u32]) -> Ordering {
    a.len().cmp(&b.len()).then_with(|| {
        for i in (0..a.len()).rev() {
            match a[i].cmp(&b[i]) {
                Ordering::Equal => {}
                ord => return ord,
            }
        }
        Ordering::Equal
    })
}

fn add_mag(a: &[u32], b: &[u32]) -> Vec<u32> {
    let n = a.len().max(b.len());
    let mut out = Vec::with_capacity(n + 1);
    let mut carry = 0u64;
    for i in 0..n {
        let s = (*a.get(i).unwrap_or(&0) as u64) + (*b.get(i).unwrap_or(&0) as u64) + carry;
        out.push(s as u32);
        carry = s >> 32;
    }
    if carry != 0 {
        out.push(carry as u32);
    }
    out
}

/// Requires `a >= b` in magnitude.
fn sub_mag(a: &[u32], b: &[u32]) -> Vec<u32> {
    let mut out = Vec::with_capacity(a.len());
    let mut borrow = 0i64;
    for (i, &ai) in a.iter().enumerate() {
        let d = (ai as i64) - (*b.get(i).unwrap_or(&0) as i64) - borrow;
        if d < 0 {
            out.push((d + (1i64 << 32)) as u32);
            borrow = 1;
        } else {
            out.push(d as u32);
            borrow = 0;
        }
    }
    trim(&mut out);
    out
}

fn mul_mag(a: &[u32], b: &[u32]) -> Vec<u32> {
    if a.is_empty() || b.is_empty() {
        return Vec::new();
    }
    let mut out = vec![0u32; a.len() + b.len()];
    for (i, &ai) in a.iter().enumerate() {
        let mut carry = 0u64;
        for (j, &bj) in b.iter().enumerate() {
            let p = (ai as u64) * (bj as u64) + (out[i + j] as u64) + carry;
            out[i + j] = p as u32;
            carry = p >> 32;
        }
        out[i + b.len()] = carry as u32;
    }
    trim(&mut out);
    out
}

fn shl_mag(a: &[u32], shift: usize) -> Vec<u32> {
    if a.is_empty() || shift == 0 {
        return a.to_vec();
    }
    let word_shift = shift / 32;
    let bit_shift = shift % 32;
    let mut out = vec![0u32; word_shift];
    if bit_shift == 0 {
        out.extend_from_slice(a);
        return out;
    }
    let mut carry = 0u32;
    for &limb in a {
        out.push((limb << bit_shift) | carry);
        carry = limb >> (32 - bit_shift);
    }
    if carry != 0 {
        out.push(carry);
    }
    trim(&mut out);
    out
}

fn shr_mag(a: &[u32], shift: usize) -> Vec<u32> {
    let word_shift = shift / 32;
    let bit_shift = shift % 32;
    if word_shift >= a.len() {
        return Vec::new();
    }
    let slice = &a[word_shift..];
    if bit_shift == 0 {
        return slice.to_vec();
    }
    let mut out = Vec::with_capacity(slice.len());
    for i in 0..slice.len() {
        let lo = slice[i] >> bit_shift;
        let hi = slice.get(i + 1).map_or(0, |&v| v << (32 - bit_shift));
        out.push(lo | hi);
    }
    trim(&mut out);
    out
}

fn bit_len_mag(a: &[u32]) -> usize {
    match a.last() {
        None => 0,
        Some(&top) => (a.len() - 1) * 32 + (32 - top.leading_zeros() as usize),
    }
}

fn div_rem_mag(a: &[u32], b: &[u32]) -> (Vec<u32>, Vec<u32>) {
    if cmp_mag(a, b) == Ordering::Less {
        return (Vec::new(), a.to_vec());
    }
    let mut rem = a.to_vec();
    let shift = bit_len_mag(a) - bit_len_mag(b);
    let mut q = vec![0u32; shift / 32 + 1];
    let mut div_shifted = shl_mag(b, shift);
    for bit in (0..=shift).rev() {
        if cmp_mag(&rem, &div_shifted) != Ordering::Less {
            rem = sub_mag(&rem, &div_shifted);
            q[bit / 32] |= 1u32 << (bit % 32);
        }
        div_shifted = shr_mag(&div_shifted, 1);
    }
    trim(&mut q);
    (q, rem)
}

fn div_rem_small(a: &mut [u32], d: u32) -> u32 {
    let mut rem = 0u64;
    let d64 = d as u64;
    for limb in a.iter_mut().rev() {
        let cur = (rem << 32) | (*limb as u64);
        *limb = (cur / d64) as u32;
        rem = cur % d64;
    }
    rem as u32
}

/// Infinite two's-complement limb representation helpers for bitwise ops.
fn to_twos(v: &BigInt, len: usize) -> (Vec<u32>, bool) {
    let mut out = vec![0u32; len];
    for (i, &limb) in v.limbs.iter().enumerate() {
        out[i] = limb;
    }
    if v.neg {
        let mut carry = 1u64;
        for limb in &mut out {
            let s = (!*limb as u64) + carry;
            *limb = s as u32;
            carry = s >> 32;
        }
    }
    (out, v.neg)
}

fn from_twos(mut limbs: Vec<u32>, neg: bool) -> BigInt {
    if neg {
        let mut carry = 1u64;
        for limb in &mut limbs {
            let s = (!*limb as u64) + carry;
            *limb = s as u32;
            carry = s >> 32;
        }
        if carry != 0 {
            limbs.push(carry as u32);
        }
    }
    trim(&mut limbs);
    BigInt::from_parts(neg, limbs)
}

impl BigInt {
    /// Zero value.
    pub fn zero() -> Self {
        Self { neg: false, limbs: Vec::new() }
    }

    fn from_parts(neg: bool, mut limbs: Vec<u32>) -> Self {
        trim(&mut limbs);
        Self { neg: neg && !limbs.is_empty(), limbs }
    }

    /// Creates a `BigInt` from a `u128`.
    pub fn from_u128(mut v: u128) -> Self {
        let mut limbs = Vec::new();
        while v != 0 {
            limbs.push(v as u32);
            v >>= 32;
        }
        Self { neg: false, limbs }
    }

    /// Creates a `BigInt` from an `i128`.
    pub fn from_i128(v: i128) -> Self {
        let mut out = Self::from_u128(v.unsigned_abs());
        out.neg = v < 0;
        out
    }

    /// Converts to `u128` if non-negative and in range.
    pub fn to_u128(&self) -> Option<u128> {
        if self.neg || self.limbs.len() > 4 {
            return None;
        }
        let mut out = 0u128;
        for (i, &limb) in self.limbs.iter().enumerate() {
            out |= (limb as u128) << (i * 32);
        }
        Some(out)
    }

    /// Converts to `i128` if in range.
    pub fn to_i128(&self) -> Option<i128> {
        if self.limbs.len() > 4 {
            return None;
        }
        let mut mag = 0u128;
        for (i, &limb) in self.limbs.iter().enumerate() {
            mag |= (limb as u128) << (i * 32);
        }
        if self.neg {
            if mag > (i128::MAX as u128) + 1 {
                None
            } else if mag == (i128::MAX as u128) + 1 {
                Some(i128::MIN)
            } else {
                Some(-(mag as i128))
            }
        } else if mag > i128::MAX as u128 {
            None
        } else {
            Some(mag as i128)
        }
    }

    /// Returns `true` if the value is zero.
    pub fn is_zero(&self) -> bool {
        self.limbs.is_empty()
    }

    /// Parses a signed integer in base `radix` (`2..=36`).
    pub fn from_str_radix(s: &str, radix: u32) -> Option<Self> {
        if !(2..=36).contains(&radix) || s.is_empty() {
            return None;
        }
        let bytes = s.as_bytes();
        let (neg, rest) = match bytes[0] {
            b'-' => (true, &bytes[1..]),
            b'+' => (false, &bytes[1..]),
            _ => (false, bytes),
        };
        if rest.is_empty() {
            return None;
        }
        let mut limbs = Vec::new();
        for &b in rest {
            let digit = (b as char).to_digit(radix)?;
            let mut carry = digit as u64;
            for limb in &mut limbs {
                let v = (*limb as u64) * (radix as u64) + carry;
                *limb = v as u32;
                carry = v >> 32;
            }
            if carry != 0 {
                limbs.push(carry as u32);
            }
        }
        Some(Self::from_parts(neg, limbs))
    }

    /// Formats in base `radix` (`2..=36`, lowercase digits).
    pub fn to_str_radix(&self, radix: u32) -> Option<String> {
        if !(2..=36).contains(&radix) {
            return None;
        }
        if self.is_zero() {
            return Some("0".to_string());
        }
        let mut mag = self.limbs.clone();
        let mut chars = Vec::new();
        while !mag.is_empty() {
            let d = div_rem_small(&mut mag, radix);
            trim(&mut mag);
            let ch = if d < 10 { (b'0' + d as u8) as char } else { (b'a' + (d - 10) as u8) as char };
            chars.push(ch);
        }
        if self.neg {
            chars.push('-');
        }
        chars.reverse();
        Some(chars.into_iter().collect())
    }

    /// Negates this integer.
    pub fn neg(&self) -> Self {
        Self::from_parts(!self.neg, self.limbs.clone())
    }

    /// Returns the absolute value.
    pub fn abs(&self) -> Self {
        Self { neg: false, limbs: self.limbs.clone() }
    }

    /// Adds two arbitrary-precision integers.
    pub fn add(&self, rhs: &Self) -> Self {
        if self.neg == rhs.neg {
            Self::from_parts(self.neg, add_mag(&self.limbs, &rhs.limbs))
        } else {
            match cmp_mag(&self.limbs, &rhs.limbs) {
                Ordering::Equal => Self::zero(),
                Ordering::Greater => Self::from_parts(self.neg, sub_mag(&self.limbs, &rhs.limbs)),
                Ordering::Less => Self::from_parts(rhs.neg, sub_mag(&rhs.limbs, &self.limbs)),
            }
        }
    }

    /// Subtracts `rhs` from `self`.
    pub fn sub(&self, rhs: &Self) -> Self {
        self.add(&rhs.neg())
    }

    /// Multiplies two arbitrary-precision integers.
    pub fn mul(&self, rhs: &Self) -> Self {
        Self::from_parts(self.neg ^ rhs.neg, mul_mag(&self.limbs, &rhs.limbs))
    }

    /// Truncated-toward-zero division and remainder (returns `None` on zero divisor).
    pub fn div_rem(&self, rhs: &Self) -> Option<(Self, Self)> {
        if rhs.is_zero() {
            return None;
        }
        let (q, r) = div_rem_mag(&self.limbs, &rhs.limbs);
        Some((Self::from_parts(self.neg ^ rhs.neg, q), Self::from_parts(self.neg, r)))
    }

    /// Left-shifts by `shift` bits.
    pub fn shl(&self, shift: usize) -> Self {
        Self::from_parts(self.neg, shl_mag(&self.limbs, shift))
    }

    /// Arithmetic right-shift by `shift` bits (matches two's-complement floor shift).
    pub fn shr(&self, shift: usize) -> Self {
        if !self.neg || shift == 0 {
            return Self::from_parts(self.neg, shr_mag(&self.limbs, shift));
        }
        let mag_shifted = shr_mag(&self.limbs, shift);
        let word_shift = shift / 32;
        let bit_shift = shift % 32;
        let dropped_nonzero = self.limbs.iter().take(word_shift).any(|&w| w != 0)
            || (bit_shift != 0 && self.limbs.get(word_shift).is_some_and(|&w| (w & ((1u32 << bit_shift) - 1)) != 0));
        let mag = if dropped_nonzero { add_mag(&mag_shifted, &[1]) } else { mag_shifted };
        Self::from_parts(true, mag)
    }

    /// Two's-complement bitwise AND.
    pub fn bitand(&self, rhs: &Self) -> Self {
        let len = self.limbs.len().max(rhs.limbs.len()) + 1;
        let (a, an) = to_twos(self, len);
        let (b, bn) = to_twos(rhs, len);
        from_twos(a.into_iter().zip(b).map(|(x, y)| x & y).collect(), an && bn)
    }

    /// Two's-complement bitwise OR.
    pub fn bitor(&self, rhs: &Self) -> Self {
        let len = self.limbs.len().max(rhs.limbs.len()) + 1;
        let (a, an) = to_twos(self, len);
        let (b, bn) = to_twos(rhs, len);
        from_twos(a.into_iter().zip(b).map(|(x, y)| x | y).collect(), an || bn)
    }

    /// Two's-complement bitwise XOR.
    pub fn bitxor(&self, rhs: &Self) -> Self {
        let len = self.limbs.len().max(rhs.limbs.len()) + 1;
        let (a, an) = to_twos(self, len);
        let (b, bn) = to_twos(rhs, len);
        from_twos(a.into_iter().zip(b).map(|(x, y)| x ^ y).collect(), an ^ bn)
    }
}

impl PartialOrd for BigInt {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for BigInt {
    fn cmp(&self, other: &Self) -> Ordering {
        if self.neg != other.neg {
            return if self.neg { Ordering::Less } else { Ordering::Greater };
        }
        let ord = cmp_mag(&self.limbs, &other.limbs);
        if self.neg { ord.reverse() } else { ord }
    }
}

impl fmt::Display for BigInt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_str_radix(10).unwrap_or_default())
    }
}
