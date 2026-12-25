//! Exact IEEE-754 fused multiply-add (`fma` / `fmaf`) with canonical NaNs.
//!
//! Pure integer `soft_fma` / `soft_fmaf` guarantee bit-identical single rounding
//! on targets lacking hardware FMA (baseline x86-64 SSE2, freestanding wasm32).

use crate::{canon_f32, canon_f64, CANON_NAN_F32_BITS, CANON_NAN_F64_BITS};

/// Exact IEEE-754 `f32` fused multiply-add with canonical quiet NaN output.
#[inline(always)]
pub fn fmaf(a: f32, b: f32, c: f32) -> f32 {
    #[cfg(any(target_arch = "aarch64", target_feature = "fma"))]
    {
        canon_f32(a.mul_add(b, c))
    }
    #[cfg(not(any(target_arch = "aarch64", target_feature = "fma")))]
    {
        soft_fmaf(a, b, c)
    }
}

/// Exact IEEE-754 `f64` fused multiply-add with canonical quiet NaN output.
#[inline(always)]
pub fn fma(a: f64, b: f64, c: f64) -> f64 {
    #[cfg(any(target_arch = "aarch64", target_feature = "fma"))]
    {
        canon_f64(a.mul_add(b, c))
    }
    #[cfg(not(any(target_arch = "aarch64", target_feature = "fma")))]
    {
        soft_fma(a, b, c)
    }
}

/// Software-only exact IEEE-754 `f32` fused multiply-add (zero hardware FMA needed).
pub fn soft_fmaf(a: f32, b: f32, c: f32) -> f32 {
    let ab = a.to_bits();
    let bb = b.to_bits();
    let cb = c.to_bits();
    let ea = (ab >> 23) & 0xff;
    let eb = (bb >> 23) & 0xff;
    let ec = (cb >> 23) & 0xff;

    if ea == 0xff || eb == 0xff || ec == 0xff {
        return special_fmaf(a, b, c);
    }
    let sa = ab >> 31;
    let sb = bb >> 31;
    let sc = cb >> 31;
    let ma0 = ab & 0x7f_ffff;
    let mb0 = bb & 0x7f_ffff;
    let mc0 = cb & 0x7f_ffff;
    if (ea == 0 && ma0 == 0) || (eb == 0 && mb0 == 0) {
        if ec == 0 && mc0 == 0 {
            let p_sign = sa ^ sb;
            // In round-to-nearest-even, +0 + (-0) = +0, (-0) + (-0) = -0.
            return f32::from_bits(if p_sign == sc { p_sign << 31 } else { 0 });
        }
        return c;
    }
    if ec == 0 && mc0 == 0 {
        return canon_f32(a * b);
    }

    // Unpack exact finite significands as 24-bit integers with unbiased exponents.
    let (mut exp_a, mut ma) = if ea == 0 { (-126i32, ma0) } else { (ea as i32 - 127, ma0 | (1 << 23)) };
    let (mut exp_b, mut mb) = if eb == 0 { (-126i32, mb0) } else { (eb as i32 - 127, mb0 | (1 << 23)) };
    let (mut exp_c, mut mc) = if ec == 0 { (-126i32, mc0) } else { (ec as i32 - 127, mc0 | (1 << 23)) };
    while (ma & (1 << 23)) == 0 { ma <<= 1; exp_a -= 1; }
    while (mb & (1 << 23)) == 0 { mb <<= 1; exp_b -= 1; }
    while (mc & (1 << 23)) == 0 { mc <<= 1; exp_c -= 1; }

    // Product fits in 48 bits inside u128; shift both operands to share bit 100 scale.
    let p_sign = sa ^ sb;
    let mut mp = (ma as u128) * (mb as u128); // in [2^46, 2^48)
    let mut exp_p = exp_a + exp_b;
    if (mp & (1u128 << 47)) != 0 {
        exp_p += 1;
    } else {
        mp <<= 1;
    }
    // Now mp has MSB at bit 47 representing 2^exp_p. Put MSB at bit 100.
    mp <<= 53;
    let mc128 = (mc as u128) << 77; // MSB at bit 100 representing 2^exp_c.

    let (r_sign, mut mr, mut exp_r) = add_signed_u128(p_sign, mp, exp_p, sc, mc128, exp_c);
    if mr == 0 {
        return 0.0;
    }
    // Normalize so MSB is at bit 100.
    let lz = mr.leading_zeros();
    let target_lz = 127 - 100;
    if lz > target_lz {
        let shift = lz - target_lz;
        mr <<= shift;
        exp_r -= shift as i32;
    } else if lz < target_lz {
        let shift = target_lz - lz;
        let sticky = (mr & ((1u128 << shift) - 1)) != 0;
        mr = (mr >> shift) | u128::from(sticky);
        exp_r += shift as i32;
    }

    // Round MSB@100 to 24-bit IEEE-754 f32 (LSB at bit 77, guard at bit 76, sticky below).
    if exp_r < -126 {
        let denorm = (-126 - exp_r) as u32;
        if denorm >= 30 {
            return f32::from_bits(r_sign << 31);
        }
        let sticky = (mr & ((1u128 << denorm) - 1)) != 0;
        mr = (mr >> denorm) | u128::from(sticky);
        exp_r = -126;
    }
    let sig = (mr >> 77) as u32;
    let guard = (mr >> 76) & 1;
    let sticky = (mr & ((1u128 << 76) - 1)) != 0;
    let mut rounded = sig + u32::from(guard == 1 && (sticky || (sig & 1) == 1));
    if rounded == (1 << 24) {
        rounded >>= 1;
        exp_r += 1;
    }
    if exp_r > 127 {
        return f32::from_bits((r_sign << 31) | 0x7f80_0000);
    }
    if rounded < (1 << 23) {
        return f32::from_bits((r_sign << 31) | rounded);
    }
    let biased = (exp_r + 127) as u32;
    f32::from_bits((r_sign << 31) | (biased << 23) | (rounded & 0x7f_ffff))
}

/// Software-only exact IEEE-754 `f64` fused multiply-add using 192-bit integer alignment.
pub fn soft_fma(a: f64, b: f64, c: f64) -> f64 {
    let ab = a.to_bits();
    let bb = b.to_bits();
    let cb = c.to_bits();
    let ea = (ab >> 52) & 0x7ff;
    let eb = (bb >> 52) & 0x7ff;
    let ec = (cb >> 52) & 0x7ff;

    if ea == 0x7ff || eb == 0x7ff || ec == 0x7ff {
        return special_fma(a, b, c);
    }
    let sa = (ab >> 63) as u32;
    let sb = (bb >> 63) as u32;
    let sc = (cb >> 63) as u32;
    let ma0 = ab & 0x000f_ffff_ffff_ffff;
    let mb0 = bb & 0x000f_ffff_ffff_ffff;
    let mc0 = cb & 0x000f_ffff_ffff_ffff;

    if (ea == 0 && ma0 == 0) || (eb == 0 && mb0 == 0) {
        if ec == 0 && mc0 == 0 {
            let p_sign = sa ^ sb;
            return f64::from_bits(if p_sign == sc { (p_sign as u64) << 63 } else { 0 });
        }
        return c;
    }
    if ec == 0 && mc0 == 0 {
        return canon_f64(a * b);
    }

    let (mut exp_a, mut ma) = if ea == 0 { (-1022i32, ma0) } else { (ea as i32 - 1023, ma0 | (1u64 << 52)) };
    let (mut exp_b, mut mb) = if eb == 0 { (-1022i32, mb0) } else { (eb as i32 - 1023, mb0 | (1u64 << 52)) };
    let (mut exp_c, mut mc) = if ec == 0 { (-1022i32, mc0) } else { (ec as i32 - 1023, mc0 | (1u64 << 52)) };
    while (ma & (1u64 << 52)) == 0 { ma <<= 1; exp_a -= 1; }
    while (mb & (1u64 << 52)) == 0 { mb <<= 1; exp_b -= 1; }
    while (mc & (1u64 << 52)) == 0 { mc <<= 1; exp_c -= 1; }

    let p_sign = sa ^ sb;
    let mut mp = (ma as u128) * (mb as u128); // in [2^104, 2^106)
    let mut exp_p = exp_a + exp_b;
    if (mp & (1u128 << 105)) != 0 {
        exp_p += 1;
    } else {
        mp <<= 1;
    }
    // Place MSB of mp and mc at bit 190 of a 192-bit integer (hi: u64, mid: u64, lo: u64).
    // Bit 190 is bit 62 of `hi`.
    let mp_w = shift_left_192(mp, 85); // 105 + 85 = 190
    let mc_w = shift_left_192(mc as u128, 138); // 52 + 138 = 190

    let (r_sign, mut r_w, mut exp_r) = add_signed_192(p_sign, mp_w, exp_p, sc, mc_w, exp_c);
    if r_w == [0, 0, 0] {
        return 0.0;
    }

    // Normalize so MSB is at bit 190 (hi bit 62).
    let lz = lz_192(r_w);
    if lz == 0 {
        let sticky = (r_w[2] & 1) != 0;
        r_w = shr1_192(r_w);
        r_w[2] |= u64::from(sticky);
        exp_r += 1;
    } else if lz > 1 {
        let sh = lz - 1;
        r_w = shl_192(r_w, sh);
        exp_r -= sh as i32;
    }

    if exp_r < -1022 {
        let denorm = (-1022 - exp_r) as u32;
        if denorm >= 60 {
            return f64::from_bits((r_sign as u64) << 63);
        }
        r_w = shr_sticky_192(r_w, denorm);
        exp_r = -1022;
    }

    // LSB of 53-bit significand is at bit 190 - 52 = 138 (bit 10 of `hi`).
    // Guard is at bit 137 (bit 9 of `hi`). Sticky is bits 0..136.
    let sig = r_w[0] >> 10;
    let guard = (r_w[0] >> 9) & 1;
    let sticky = (r_w[0] & 0x1ff) != 0 || r_w[1] != 0 || r_w[2] != 0;
    let mut rounded = sig + u64::from(guard == 1 && (sticky || (sig & 1) == 1));
    if rounded == (1u64 << 53) {
        rounded >>= 1;
        exp_r += 1;
    }
    if exp_r > 1023 {
        return f64::from_bits(((r_sign as u64) << 63) | 0x7ff0_0000_0000_0000);
    }
    if rounded < (1u64 << 52) {
        return f64::from_bits(((r_sign as u64) << 63) | rounded);
    }
    let biased = (exp_r + 1023) as u64;
    f64::from_bits(((r_sign as u64) << 63) | (biased << 52) | (rounded & 0x000f_ffff_ffff_ffff))
}

fn special_fmaf(a: f32, b: f32, c: f32) -> f32 {
    if a.is_nan() || b.is_nan() || c.is_nan() {
        return f32::from_bits(CANON_NAN_F32_BITS);
    }
    if a.is_finite() && b.is_finite() {
        return c;
    }
    let p = a * b;
    if p.is_nan() {
        return f32::from_bits(CANON_NAN_F32_BITS);
    }
    canon_f32(p + c)
}

fn special_fma(a: f64, b: f64, c: f64) -> f64 {
    if a.is_nan() || b.is_nan() || c.is_nan() {
        return f64::from_bits(CANON_NAN_F64_BITS);
    }
    if a.is_finite() && b.is_finite() {
        return c;
    }
    let p = a * b;
    if p.is_nan() {
        return f64::from_bits(CANON_NAN_F64_BITS);
    }
    canon_f64(p + c)
}

fn add_signed_u128(
    sa: u32,
    ma: u128,
    ea: i32,
    sb: u32,
    mb: u128,
    eb: i32,
) -> (u32, u128, i32) {
    let (sh, mh, eh, sl, ml, el) = if ea > eb || (ea == eb && ma >= mb) {
        (sa, ma, ea, sb, mb, eb)
    } else {
        (sb, mb, eb, sa, ma, ea)
    };
    let diff = (eh - el) as u32;
    let aligned = if diff >= 127 {
        1u128
    } else if diff == 0 {
        ml
    } else {
        let sticky = (ml & ((1u128 << diff) - 1)) != 0;
        (ml >> diff) | u128::from(sticky)
    };
    if sh == sl {
        (sh, mh + aligned, eh)
    } else {
        (sh, mh - aligned, eh)
    }
}

fn shift_left_192(v: u128, shift: u32) -> [u64; 3] {
    let w0 = v as u64;
    let w1 = (v >> 64) as u64;
    shl_192([0, w1, w0], shift)
}

fn shl_192(w: [u64; 3], shift: u32) -> [u64; 3] {
    if shift == 0 {
        return w;
    }
    if shift >= 192 {
        return [0, 0, 0];
    }
    let words = (shift / 64) as usize;
    let bits = shift % 64;
    let mut tmp = [0u64; 3];
    for i in 0..3 {
        if i + words < 3 {
            tmp[i] = w[i + words];
        }
    }
    if bits == 0 {
        return tmp;
    }
    [
        (tmp[0] << bits) | (tmp[1] >> (64 - bits)),
        (tmp[1] << bits) | (tmp[2] >> (64 - bits)),
        tmp[2] << bits,
    ]
}

fn shr1_192(w: [u64; 3]) -> [u64; 3] {
    [w[0] >> 1, (w[1] >> 1) | (w[0] << 63), (w[2] >> 1) | (w[1] << 63)]
}

fn shr_sticky_192(w: [u64; 3], shift: u32) -> [u64; 3] {
    if shift == 0 {
        return w;
    }
    if shift >= 192 {
        let any = (w[0] | w[1] | w[2]) != 0;
        return [0, 0, u64::from(any)];
    }
    let words = (shift / 64) as usize;
    let bits = shift % 64;
    let mut sticky = w.iter().skip(3 - words).any(|&v| v != 0);
    let mut out = [0u64; 3];
    out[words..3].copy_from_slice(&w[..(3 - words)]);
    if bits != 0 {
        sticky |= (out[2] & ((1u64 << bits) - 1)) != 0;
        out[2] = (out[2] >> bits) | (out[1] << (64 - bits));
        out[1] = (out[1] >> bits) | (out[0] << (64 - bits));
        out[0] >>= bits;
    }
    if sticky {
        out[2] |= 1;
    }
    out
}

fn lz_192(w: [u64; 3]) -> u32 {
    if w[0] != 0 {
        w[0].leading_zeros()
    } else if w[1] != 0 {
        64 + w[1].leading_zeros()
    } else {
        128 + w[2].leading_zeros()
    }
}

fn add_192(a: [u64; 3], b: [u64; 3]) -> [u64; 3] {
    let (s2, c2) = a[2].overflowing_add(b[2]);
    let (t1, c1a) = a[1].overflowing_add(b[1]);
    let (s1, c1b) = t1.overflowing_add(u64::from(c2));
    let s0 = a[0].wrapping_add(b[0]).wrapping_add(u64::from(c1a || c1b));
    [s0, s1, s2]
}

fn sub_192(a: [u64; 3], b: [u64; 3]) -> [u64; 3] {
    let (d2, b2) = a[2].overflowing_sub(b[2]);
    let (t1, b1a) = a[1].overflowing_sub(b[1]);
    let (d1, b1b) = t1.overflowing_sub(u64::from(b2));
    let d0 = a[0].wrapping_sub(b[0]).wrapping_sub(u64::from(b1a || b1b));
    [d0, d1, d2]
}

fn add_signed_192(
    sa: u32,
    ma: [u64; 3],
    ea: i32,
    sb: u32,
    mb: [u64; 3],
    eb: i32,
) -> (u32, [u64; 3], i32) {
    let a_ge_b = ea > eb || (ea == eb && ma >= mb);
    let (sh, mh, eh, sl, ml, el) = if a_ge_b {
        (sa, ma, ea, sb, mb, eb)
    } else {
        (sb, mb, eb, sa, ma, ea)
    };
    let diff = (eh - el) as u32;
    let aligned = if diff >= 191 {
        [0, 0, 1]
    } else {
        shr_sticky_192(ml, diff)
    };
    if sh == sl {
        (sh, add_192(mh, aligned), eh)
    } else {
        (sh, sub_192(mh, aligned), eh)
    }
}
