//! Exact IEEE-754 binary floating-point remainder (`fmod` / `fmodf`) with canonical quiet NaNs.
//!
//! Pure bit-exact binary long reduction (zero division, zero rounding error, zero dependencies,
//! `#![forbid(unsafe_code)]`), matching IEEE-754 / C `fmod` on every finite, subnormal, signed-zero,
//! infinity, and NaN input while normalizing any NaN output to the canonical quiet NaN.

use crate::{CANON_NAN_F32_BITS, CANON_NAN_F64_BITS};

/// Exact IEEE-754 binary remainder for `f32` (`x - trunc(x / y) * y` computed with infinite precision).
#[inline]
pub fn fmodf(x: f32, y: f32) -> f32 {
    let mut ux = x.to_bits();
    let uy = y.to_bits();
    let sx = ux & 0x8000_0000;
    let ax = ux & 0x7fff_ffff;
    let ay = uy & 0x7fff_ffff;

    if ax >= 0x7f80_0000 || ay > 0x7f80_0000 || ay == 0 {
        return f32::from_bits(CANON_NAN_F32_BITS);
    }
    if ax <= ay {
        if ax == ay {
            return f32::from_bits(sx);
        }
        return x;
    }

    let mut ex = (ax >> 23) as i32;
    let mut mx = ax & 0x007f_ffff;
    if ex == 0 {
        let shift = mx.leading_zeros() - 8;
        mx <<= shift;
        ex = 1 - shift as i32;
    } else {
        mx |= 0x0080_0000;
    }

    let mut ey = (ay >> 23) as i32;
    let mut my = ay & 0x007f_ffff;
    if ey == 0 {
        let shift = my.leading_zeros() - 8;
        my <<= shift;
        ey = 1 - shift as i32;
    } else {
        my |= 0x0080_0000;
    }

    while ex > ey {
        if mx >= my {
            mx -= my;
            if mx == 0 {
                return f32::from_bits(sx);
            }
        }
        mx <<= 1;
        ex -= 1;
    }
    if mx >= my {
        mx -= my;
        if mx == 0 {
            return f32::from_bits(sx);
        }
    }

    let shift = mx.leading_zeros() - 8;
    mx <<= shift;
    ex -= shift as i32;
    ux = if ex > 0 {
        ((ex as u32) << 23) | (mx & 0x007f_ffff)
    } else {
        mx >> ((1 - ex) as u32)
    };
    f32::from_bits(sx | ux)
}

/// Exact IEEE-754 binary remainder for `f64` (`x - trunc(x / y) * y` computed with infinite precision).
#[inline]
pub fn fmod(x: f64, y: f64) -> f64 {
    let mut ux = x.to_bits();
    let uy = y.to_bits();
    let sx = ux & 0x8000_0000_0000_0000;
    let ax = ux & 0x7fff_ffff_ffff_ffff;
    let ay = uy & 0x7fff_ffff_ffff_ffff;

    if ax >= 0x7ff0_0000_0000_0000 || ay > 0x7ff0_0000_0000_0000 || ay == 0 {
        return f64::from_bits(CANON_NAN_F64_BITS);
    }
    if ax <= ay {
        if ax == ay {
            return f64::from_bits(sx);
        }
        return x;
    }

    let mut ex = (ax >> 52) as i32;
    let mut mx = ax & 0x000f_ffff_ffff_ffff;
    if ex == 0 {
        let shift = mx.leading_zeros() - 11;
        mx <<= shift;
        ex = 1 - shift as i32;
    } else {
        mx |= 0x0010_0000_0000_0000;
    }

    let mut ey = (ay >> 52) as i32;
    let mut my = ay & 0x000f_ffff_ffff_ffff;
    if ey == 0 {
        let shift = my.leading_zeros() - 11;
        my <<= shift;
        ey = 1 - shift as i32;
    } else {
        my |= 0x0010_0000_0000_0000;
    }

    while ex > ey {
        if mx >= my {
            mx -= my;
            if mx == 0 {
                return f64::from_bits(sx);
            }
        }
        mx <<= 1;
        ex -= 1;
    }
    if mx >= my {
        mx -= my;
        if mx == 0 {
            return f64::from_bits(sx);
        }
    }

    let shift = mx.leading_zeros() - 11;
    mx <<= shift;
    ex -= shift as i32;
    ux = if ex > 0 {
        ((ex as u64) << 52) | (mx & 0x000f_ffff_ffff_ffff)
    } else {
        mx >> ((1 - ex) as u32)
    };
    f64::from_bits(sx | ux)
}
