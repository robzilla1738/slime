//! Exact IEEE-754 binary16 (`f16`) conversions and arithmetic.
//!
//! All rounding is round-to-nearest-even with canonical quiet NaN `0x7e00`.
//! Conversions avoid double rounding; arithmetic operates in exact `f64`
//! (53-bit significand, >= 2 * 11 + 2 = 24 bits and exponent range far wider
//! than binary16) with subnormal-aware round-to-nearest-even back to binary16.

/// Canonical quiet NaN bit pattern for `f16`.
pub const CANON_NAN_F16_BITS: u16 = 0x7e00;

/// Converts an `f16` bit pattern to `f32` losslessly (canonicalizing NaN).
#[inline]
pub fn f16_to_f32(bits: u16) -> f32 {
    let sign = ((bits & 0x8000) as u32) << 16;
    let exp = (bits >> 10) & 0x1f;
    let mant = (bits & 0x03ff) as u32;
    let out = match exp {
        0 => {
            if mant == 0 {
                sign
            } else {
                let lz = mant.leading_zeros() - 21; // mant is 10-bit
                let m = (mant << lz) & 0x03ff;
                let e = (127 - 15 + 1 - lz) << 23;
                sign | e | (m << 13)
            }
        }
        0x1f => {
            if mant == 0 {
                sign | 0x7f80_0000
            } else {
                crate::CANON_NAN_F32_BITS
            }
        }
        _ => sign | (((exp as u32) + (127 - 15)) << 23) | (mant << 13),
    };
    f32::from_bits(out)
}

/// Converts an `f16` bit pattern to `f64` losslessly (canonicalizing NaN).
#[inline]
pub fn f16_to_f64(bits: u16) -> f64 {
    let f = f16_to_f32(bits);
    if f.is_nan() {
        f64::from_bits(crate::CANON_NAN_F64_BITS)
    } else {
        f as f64
    }
}

/// Converts `f64` to `f16` bits using exact round-to-nearest-even (handles subnormals, ties, overflow).
#[inline]
pub fn f64_to_f16(x: f64) -> u16 {
    let bits = x.to_bits();
    let sign = ((bits >> 48) & 0x8000) as u16;
    let abs = bits & 0x7fff_ffff_ffff_ffff;
    if abs > 0x7ff0_0000_0000_0000 {
        return CANON_NAN_F16_BITS;
    }
    if abs == 0x7ff0_0000_0000_0000 {
        return sign | 0x7c00;
    }
    if abs == 0 {
        return sign;
    }
    let exp = ((abs >> 52) as i32) - 1023;
    let mant = (abs & 0x000f_ffff_ffff_ffff) | 0x0010_0000_0000_0000; // 53 bits

    if exp > 15 {
        return sign | 0x7c00;
    }
    if exp >= -14 {
        // Normal f16: keep top 11 bits (1 implicit + 10 frac), drop 42 bits.
        let shift = 42u32;
        let base = mant >> shift;
        let rem = mant & ((1u64 << shift) - 1);
        let half = 1u64 << (shift - 1);
        let round_up = rem > half || (rem == half && (base & 1) != 0);
        let rounded = base + (round_up as u64);
        let (e_out, m_out) = if rounded >= 0x800 {
            (exp + 1, 0u64)
        } else {
            (exp, rounded & 0x03ff)
        };
        if e_out > 15 {
            return sign | 0x7c00;
        }
        return sign | (((e_out + 15) as u16) << 10) | (m_out as u16);
    }
    // Subnormal or underflow: shift = -14 - exp + 42 = 28 - exp.
    let shift = 28 - exp;
    if shift > 53 {
        return sign;
    }
    let shift_u = shift as u32;
    let base = mant >> shift_u;
    let rem = mant & ((1u64 << shift_u) - 1);
    let half = 1u64 << (shift_u - 1);
    let round_up = rem > half || (rem == half && (base & 1) != 0);
    let rounded = base + (round_up as u64);
    sign | (rounded as u16) // rounded == 0x400 naturally encodes smallest normal 0x0400
}

/// Converts `f32` to `f16` bits using exact round-to-nearest-even (no double rounding).
#[inline]
pub fn f32_to_f16(x: f32) -> u16 {
    if x.is_nan() {
        CANON_NAN_F16_BITS
    } else {
        f64_to_f16(x as f64)
    }
}

/// Adds two `f16` bit patterns using exact binary16 round-to-nearest-even.
#[inline]
pub fn f16_add(a: u16, b: u16) -> u16 {
    f64_to_f16(f16_to_f64(a) + f16_to_f64(b))
}

/// Subtracts two `f16` bit patterns using exact binary16 round-to-nearest-even.
#[inline]
pub fn f16_sub(a: u16, b: u16) -> u16 {
    f64_to_f16(f16_to_f64(a) - f16_to_f64(b))
}

/// Multiplies two `f16` bit patterns using exact binary16 round-to-nearest-even.
#[inline]
pub fn f16_mul(a: u16, b: u16) -> u16 {
    f64_to_f16(f16_to_f64(a) * f16_to_f64(b))
}

/// Divides two `f16` bit patterns using exact binary16 round-to-nearest-even.
#[inline]
pub fn f16_div(a: u16, b: u16) -> u16 {
    // Exact in f64: for 11-bit significands, any non-midpoint residual exceeds
    // 2^-23 >> 2^-53, so f64 division cannot double-round into f16.
    f64_to_f16(f16_to_f64(a) / f16_to_f64(b))
}

/// Exact IEEE-754 `fmod` on `f16` bit patterns.
#[inline]
pub fn f16_rem(a: u16, b: u16) -> u16 {
    f64_to_f16(crate::fmod(f16_to_f64(a), f16_to_f64(b)))
}

/// Exact IEEE-754 square root on `f16` bit patterns.
#[inline]
pub fn f16_sqrt(a: u16) -> u16 {
    f64_to_f16(crate::sqrt(f16_to_f64(a)))
}

/// Negates an `f16` bit pattern (canonicalizing NaN).
#[inline]
pub fn f16_neg(a: u16) -> u16 {
    if (a & 0x7fff) > 0x7c00 {
        CANON_NAN_F16_BITS
    } else {
        a ^ 0x8000
    }
}

/// Clears the sign bit of an `f16` bit pattern.
#[inline]
pub fn f16_abs(a: u16) -> u16 {
    a & 0x7fff
}

/// Deterministic `f16` min (number preferred to NaN, `-0.0 < +0.0`, canonical NaN).
#[inline]
pub fn f16_min(a: u16, b: u16) -> u16 {
    let an = (a & 0x7fff) > 0x7c00;
    let bn = (b & 0x7fff) > 0x7c00;
    if an && bn {
        return CANON_NAN_F16_BITS;
    }
    if an {
        return b;
    }
    if bn {
        return a;
    }
    let fa = f16_to_f64(a);
    let fb = f16_to_f64(b);
    if fa == fb {
        a | b
    } else if fa < fb {
        a
    } else {
        b
    }
}

/// Deterministic `f16` max (number preferred to NaN, `-0.0 < +0.0`, canonical NaN).
#[inline]
pub fn f16_max(a: u16, b: u16) -> u16 {
    let an = (a & 0x7fff) > 0x7c00;
    let bn = (b & 0x7fff) > 0x7c00;
    if an && bn {
        return CANON_NAN_F16_BITS;
    }
    if an {
        return b;
    }
    if bn {
        return a;
    }
    let fa = f16_to_f64(a);
    let fb = f16_to_f64(b);
    if fa == fb {
        a & b
    } else if fa > fb {
        a
    } else {
        b
    }
}
