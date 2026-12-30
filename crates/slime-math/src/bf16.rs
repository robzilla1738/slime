//! Exact `bfloat16` (`bf16`) conversions and arithmetic.
//!
//! All rounding is round-to-nearest-even with canonical quiet NaN `0x7fc0`.
//! `bf16` shares the exponent range of `f32` (`[-126, 127]` normal, down to
//! `2^-133` subnormal) with 8 significand bits, so `f64` (53-bit significand)
//! computes `+ - * / fmod sqrt` with zero double rounding.

/// Canonical quiet NaN bit pattern for `bf16`.
pub const CANON_NAN_BF16_BITS: u16 = 0x7fc0;

/// Converts a `bf16` bit pattern to `f32` losslessly (canonicalizing NaN).
#[inline]
pub fn bf16_to_f32(bits: u16) -> f32 {
    if (bits & 0x7fff) > 0x7f80 {
        f32::from_bits(crate::CANON_NAN_F32_BITS)
    } else {
        f32::from_bits((bits as u32) << 16)
    }
}

/// Converts a `bf16` bit pattern to `f64` losslessly (canonicalizing NaN).
#[inline]
pub fn bf16_to_f64(bits: u16) -> f64 {
    if (bits & 0x7fff) > 0x7f80 {
        f64::from_bits(crate::CANON_NAN_F64_BITS)
    } else {
        f32::from_bits((bits as u32) << 16) as f64
    }
}

/// Converts `f32` to `bf16` bits using exact round-to-nearest-even.
#[inline]
pub fn f32_to_bf16(x: f32) -> u16 {
    let bits = x.to_bits();
    if (bits & 0x7fff_ffff) > 0x7f80_0000 {
        return CANON_NAN_BF16_BITS;
    }
    let lsb = (bits >> 16) & 1;
    let rounded = bits.wrapping_add(0x7fff + lsb);
    (rounded >> 16) as u16
}

/// Converts `f64` to `bf16` bits using exact round-to-nearest-even (no double rounding).
#[inline]
pub fn f64_to_bf16(x: f64) -> u16 {
    let bits = x.to_bits();
    let sign = ((bits >> 48) & 0x8000) as u16;
    let abs = bits & 0x7fff_ffff_ffff_ffff;
    if abs > 0x7ff0_0000_0000_0000 {
        return CANON_NAN_BF16_BITS;
    }
    if abs == 0x7ff0_0000_0000_0000 {
        return sign | 0x7f80;
    }
    if abs == 0 {
        return sign;
    }
    let exp = ((abs >> 52) as i32) - 1023;
    let mant = (abs & 0x000f_ffff_ffff_ffff) | 0x0010_0000_0000_0000;
    if exp > 127 {
        return sign | 0x7f80;
    }
    if exp >= -126 {
        // Keep top 8 bits (1 implicit + 7 frac), drop 45 bits.
        let shift = 45u32;
        let base = mant >> shift;
        let rem = mant & ((1u64 << shift) - 1);
        let half = 1u64 << (shift - 1);
        let round_up = rem > half || (rem == half && (base & 1) != 0);
        let rounded = base + (round_up as u64);
        let (e_out, m_out) = if rounded >= 0x100 {
            (exp + 1, 0u64)
        } else {
            (exp, rounded & 0x7f)
        };
        if e_out > 127 {
            return sign | 0x7f80;
        }
        return sign | (((e_out + 127) as u16) << 7) | (m_out as u16);
    }
    // Subnormal or underflow: shift = -126 - exp + 45 = -81 - exp.
    let shift = -81 - exp;
    if shift > 53 {
        return sign;
    }
    let shift_u = shift as u32;
    let base = mant >> shift_u;
    let rem = mant & ((1u64 << shift_u) - 1);
    let half = 1u64 << (shift_u - 1);
    let round_up = rem > half || (rem == half && (base & 1) != 0);
    sign | ((base + (round_up as u64)) as u16)
}

/// Adds two `bf16` bit patterns using exact round-to-nearest-even.
#[inline]
pub fn bf16_add(a: u16, b: u16) -> u16 {
    f64_to_bf16(bf16_to_f64(a) + bf16_to_f64(b))
}

/// Subtracts two `bf16` bit patterns using exact round-to-nearest-even.
#[inline]
pub fn bf16_sub(a: u16, b: u16) -> u16 {
    f64_to_bf16(bf16_to_f64(a) - bf16_to_f64(b))
}

/// Multiplies two `bf16` bit patterns using exact round-to-nearest-even.
#[inline]
pub fn bf16_mul(a: u16, b: u16) -> u16 {
    f64_to_bf16(bf16_to_f64(a) * bf16_to_f64(b))
}

/// Divides two `bf16` bit patterns using exact round-to-nearest-even.
#[inline]
pub fn bf16_div(a: u16, b: u16) -> u16 {
    f64_to_bf16(bf16_to_f64(a) / bf16_to_f64(b))
}

/// Exact IEEE-754 `fmod` on `bf16` bit patterns.
#[inline]
pub fn bf16_rem(a: u16, b: u16) -> u16 {
    f64_to_bf16(crate::fmod(bf16_to_f64(a), bf16_to_f64(b)))
}

/// Exact square root on `bf16` bit patterns.
#[inline]
pub fn bf16_sqrt(a: u16) -> u16 {
    f64_to_bf16(crate::sqrt(bf16_to_f64(a)))
}

/// Negates a `bf16` bit pattern (canonicalizing NaN).
#[inline]
pub fn bf16_neg(a: u16) -> u16 {
    if (a & 0x7fff) > 0x7f80 {
        CANON_NAN_BF16_BITS
    } else {
        a ^ 0x8000
    }
}

/// Clears the sign bit of a `bf16` bit pattern.
#[inline]
pub fn bf16_abs(a: u16) -> u16 {
    a & 0x7fff
}

/// Deterministic `bf16` min (number preferred to NaN, `-0.0 < +0.0`, canonical NaN).
#[inline]
pub fn bf16_min(a: u16, b: u16) -> u16 {
    let an = (a & 0x7fff) > 0x7f80;
    let bn = (b & 0x7fff) > 0x7f80;
    if an && bn {
        return CANON_NAN_BF16_BITS;
    }
    if an {
        return b;
    }
    if bn {
        return a;
    }
    let fa = bf16_to_f64(a);
    let fb = bf16_to_f64(b);
    if fa == fb {
        a | b
    } else if fa < fb {
        a
    } else {
        b
    }
}

/// Deterministic `bf16` max (number preferred to NaN, `-0.0 < +0.0`, canonical NaN).
#[inline]
pub fn bf16_max(a: u16, b: u16) -> u16 {
    let an = (a & 0x7fff) > 0x7f80;
    let bn = (b & 0x7fff) > 0x7f80;
    if an && bn {
        return CANON_NAN_BF16_BITS;
    }
    if an {
        return b;
    }
    if bn {
        return a;
    }
    let fa = bf16_to_f64(a);
    let fb = bf16_to_f64(b);
    if fa == fb {
        a & b
    } else if fa > fb {
        a
    } else {
        b
    }
}
