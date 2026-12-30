//! Pure-integer IEEE-754 binary32 reference oracle (zero host floating-point reliance).
//!
//! Guarantees identical bit-level reference results across every CPU architecture
//! (`x86_64`, `arm64`, `wasm32`) and matches E01's `oracle.c` and `slime-math` conventions:
//! - Canonical quiet NaN: `0x7fc0_0000`.
//! - Exact signed zeros (`+0.0` vs `-0.0`).
//! - Exact gradual underflow / subnormals (no FTZ/DAZ).
//! - Round-to-nearest, ties-to-even (except `round_away` which matches Slime's `round`).

/// Canonical quiet NaN bit pattern for IEEE-754 binary32.
pub const CANON_NAN_F32_BITS: u32 = 0x7fc0_0000;

/// Sign-bit mask for binary32.
pub const F32_SIGN_MASK: u32 = 0x8000_0000;

/// Exponent-field mask for binary32.
pub const F32_EXP_MASK: u32 = 0x7f80_0000;

/// Fraction-field mask for binary32.
pub const F32_FRAC_MASK: u32 = 0x007f_ffff;

/// Returns `true` if `b` encodes any IEEE-754 binary32 NaN.
#[inline]
pub const fn is_nan_bits(b: u32) -> bool {
    (b & F32_EXP_MASK) == F32_EXP_MASK && (b & F32_FRAC_MASK) != 0
}

/// Returns `true` if `b` encodes `+Inf` or `-Inf`.
#[inline]
pub const fn is_inf_bits(b: u32) -> bool {
    (b & 0x7fff_ffff) == F32_EXP_MASK
}

/// Returns `true` if `b` encodes `+0.0` or `-0.0`.
#[inline]
pub const fn is_zero_bits(b: u32) -> bool {
    (b & 0x7fff_ffff) == 0
}

/// Returns `true` if `b` encodes a nonzero binary32 subnormal value.
#[inline]
pub const fn is_subnormal_bits(b: u32) -> bool {
    (b & F32_EXP_MASK) == 0 && (b & F32_FRAC_MASK) != 0
}

/// Normalizes any NaN bit pattern to [`CANON_NAN_F32_BITS`], leaving all other bits intact.
#[inline]
pub const fn canon_nan_bits(b: u32) -> u32 {
    if is_nan_bits(b) {
        CANON_NAN_F32_BITS
    } else {
        b
    }
}

/// Normalize a finite nonzero binary32 value into `(significand_24bit, unbiased_exp)`
/// such that `value = significand_24bit * 2^(unbiased_exp - 23)`.
#[inline]
const fn unpack_finite_nonzero(bits: u32) -> (u32, i32) {
    let ef = (bits >> 23) & 0xff;
    let frac = bits & F32_FRAC_MASK;
    if ef == 0 {
        let sh = frac.leading_zeros() as i32 - 8;
        (frac << sh, -126 - sh)
    } else {
        (frac | 0x0080_0000, ef as i32 - 127)
    }
}

#[inline]
const fn shr_sticky32(x: u32, d: i32) -> u32 {
    if d <= 0 {
        x
    } else if d >= 32 {
        if x != 0 { 1 } else { 0 }
    } else {
        let sticky = (x & ((1u32 << d) - 1)) != 0;
        (x >> d) | if sticky { 1 } else { 0 }
    }
}

#[inline]
const fn shr_sticky64(x: u64, d: i32) -> u64 {
    if d <= 0 {
        x
    } else if d >= 64 {
        if x != 0 { 1 } else { 0 }
    } else {
        let sticky = (x & ((1u64 << d) - 1)) != 0;
        (x >> d) | if sticky { 1 } else { 0 }
    }
}

/// Exact round-to-nearest-even binary32 addition on raw IEEE-754 bit patterns.
pub const fn add_f32_bits(a: u32, b: u32) -> u32 {
    if is_nan_bits(a) || is_nan_bits(b) {
        return CANON_NAN_F32_BITS;
    }
    let sa = a >> 31;
    let sb = b >> 31;
    let eaf = (a >> 23) & 0xff;
    let ebf = (b >> 23) & 0xff;
    if eaf == 0xff || ebf == 0xff {
        if eaf == 0xff && ebf == 0xff && sa != sb {
            return CANON_NAN_F32_BITS;
        }
        return if eaf == 0xff { a } else { b };
    }
    let za = is_zero_bits(a);
    let zb = is_zero_bits(b);
    if za && zb {
        return if sa == sb { sa << 31 } else { 0 };
    }
    if za {
        return b;
    }
    if zb {
        return a;
    }
    let (ma, ea) = unpack_finite_nonzero(a);
    let (mb, eb) = unpack_finite_nonzero(b);
    let (s_big, m_big, e_big, s_small, m_small, e_small) = if ea > eb || (ea == eb && ma >= mb) {
        (sa, ma, ea, sb, mb, eb)
    } else {
        (sb, mb, eb, sa, ma, ea)
    };
    let mh = m_big << 3;
    let diff = e_big - e_small;
    let aligned = if diff <= 3 {
        m_small << (3 - diff)
    } else {
        shr_sticky32(m_small, diff - 3)
    };
    let mut s = if s_big == s_small {
        mh + aligned
    } else {
        mh - aligned
    };
    if s == 0 {
        return 0; // exact cancellation -> +0.0
    }
    let mut exp = e_big;
    let p = 31 - s.leading_zeros() as i32;
    if p > 26 {
        s = (s >> 1) | (s & 1);
        exp += 1;
    } else if p < 26 {
        let sh = 26 - p;
        s <<= sh;
        exp -= sh;
    }
    let mut sub = false;
    if exp < -126 {
        let d = -126 - exp;
        if d >= 32 {
            return s_big << 31;
        }
        s = shr_sticky32(s, d);
        exp = -126;
        sub = true;
    }
    let mut sig = s >> 3;
    let guard = (s >> 2) & 1;
    let sticky = (s & 3) != 0;
    if guard != 0 && (sticky || (sig & 1) != 0) {
        sig += 1;
    }
    if sub && sig < 0x0080_0000 {
        return (s_big << 31) | sig;
    }
    if sig == 0x0100_0000 {
        sig >>= 1;
        exp += 1;
    }
    if exp > 127 {
        return (s_big << 31) | F32_EXP_MASK;
    }
    (s_big << 31) | (((exp + 127) as u32) << 23) | (sig & F32_FRAC_MASK)
}

/// Exact round-to-nearest-even binary32 subtraction on raw IEEE-754 bit patterns.
#[inline]
pub const fn sub_f32_bits(a: u32, b: u32) -> u32 {
    if is_nan_bits(a) || is_nan_bits(b) {
        return CANON_NAN_F32_BITS;
    }
    add_f32_bits(a, b ^ F32_SIGN_MASK)
}

/// Exact round-to-nearest-even binary32 multiplication on raw IEEE-754 bit patterns.
pub const fn mul_f32_bits(a: u32, b: u32) -> u32 {
    if is_nan_bits(a) || is_nan_bits(b) {
        return CANON_NAN_F32_BITS;
    }
    let sign = (a ^ b) & F32_SIGN_MASK;
    let eaf = (a >> 23) & 0xff;
    let ebf = (b >> 23) & 0xff;
    let za = is_zero_bits(a);
    let zb = is_zero_bits(b);
    if eaf == 0xff || ebf == 0xff {
        if (eaf == 0xff && zb) || (ebf == 0xff && za) {
            return CANON_NAN_F32_BITS;
        }
        return sign | F32_EXP_MASK;
    }
    if za || zb {
        return sign;
    }
    let (ma, ea) = unpack_finite_nonzero(a);
    let (mb, eb) = unpack_finite_nonzero(b);
    let mut prod = (ma as u64) * (mb as u64); // 46..48 bits
    let mut exp = ea + eb;
    if (prod & (1u64 << 47)) != 0 {
        exp += 1;
    } else {
        prod <<= 1;
    }
    let mut sub = false;
    if exp < -126 {
        let d = -126 - exp;
        if d > 24 {
            return sign;
        }
        prod = shr_sticky64(prod, d);
        exp = -126;
        sub = true;
    }
    let mut sig = (prod >> 24) as u32;
    let guard = (prod >> 23) & 1;
    let sticky = (prod & 0x007f_ffff) != 0;
    if guard != 0 && (sticky || (sig & 1) != 0) {
        sig += 1;
    }
    if sub && sig < 0x0080_0000 {
        return sign | sig;
    }
    if sig == 0x0100_0000 {
        sig >>= 1;
        exp += 1;
    }
    if exp > 127 {
        return sign | F32_EXP_MASK;
    }
    sign | (((exp + 127) as u32) << 23) | (sig & F32_FRAC_MASK)
}

/// Exact round-to-nearest-even binary32 division on raw IEEE-754 bit patterns.
pub const fn div_f32_bits(a: u32, b: u32) -> u32 {
    if is_nan_bits(a) || is_nan_bits(b) {
        return CANON_NAN_F32_BITS;
    }
    let x = a & 0x7fff_ffff;
    let y = b & 0x7fff_ffff;
    let sign = (a ^ b) & F32_SIGN_MASK;
    if x == y && (x == 0 || x == F32_EXP_MASK) {
        return CANON_NAN_F32_BITS;
    }
    if x == F32_EXP_MASK || y == 0 {
        return sign | F32_EXP_MASK;
    }
    if x == 0 || y == F32_EXP_MASK {
        return sign;
    }
    let (ma, ea) = unpack_finite_nonzero(a);
    let (mb, eb) = unpack_finite_nonzero(b);
    let extra = if ma < mb { 1 } else { 0 };
    let exp = ea - eb - extra; // value = (num / mb) * 2^exp, where num / mb in [1, 2)
    if exp > 127 {
        return sign | F32_EXP_MASK;
    }
    if exp < -150 {
        return sign;
    }
    let num = ((ma as u64) << extra) << 23;
    let den = mb as u64;
    let q = (num / den) as u32; // in [2^23, 2^24)
    let r = num % den;
    let shift = if -126 - exp > 0 {
        (-126 - exp) as u32
    } else {
        0
    };
    let kept = q >> shift;
    let lost = q & ((1u32 << shift) - 1);
    let halfway = 1u32 << shift;
    let twice = if shift != 0 {
        (lost as u64) * 2
    } else {
        r * 2
    };
    let limit = if shift != 0 { halfway as u64 } else { den };
    let sticky = shift != 0 && r != 0;
    let up = twice > limit || (twice == limit && (sticky || (kept & 1) != 0));
    let base = if exp + 126 > 0 && shift == 0 {
        ((exp + 126) as u32) << 23
    } else {
        0
    };
    sign | (base + kept + if up { 1 } else { 0 })
}

/// Exact round-to-nearest-even binary32 square root on raw IEEE-754 bit patterns.
pub const fn sqrt_f32_bits(a: u32) -> u32 {
    if is_nan_bits(a) {
        return CANON_NAN_F32_BITS;
    }
    if is_zero_bits(a) {
        return a;
    }
    if (a & F32_SIGN_MASK) != 0 {
        return CANON_NAN_F32_BITS;
    }
    if is_inf_bits(a) {
        return a;
    }
    let (m, e) = unpack_finite_nonzero(a);
    let mut big_e = e - 23;
    let mut m2 = m as u64;
    if (big_e & 1) != 0 {
        m2 <<= 1;
        big_e -= 1;
    }
    let half_e = big_e / 2;
    let n = m2 << 26;
    let mut rem: u64 = 0;
    let mut q: u64 = 0;
    let mut i: i32 = 25;
    while i >= 0 {
        let pair = (n >> (2 * i)) & 3;
        rem = (rem << 2) | pair;
        let trial = (q << 2) | 1;
        q <<= 1;
        if rem >= trial {
            rem -= trial;
            q |= 1;
        }
        i -= 1;
    }
    let k = 63 - q.leading_zeros() as i32;
    let mut eout = k + (half_e - 13);
    let shift = k - 23;
    let mut sig = (q >> shift) as u32;
    let guard = (q >> (shift - 1)) & 1;
    let sticky = (q & ((1u64 << (shift - 1)) - 1)) != 0 || rem != 0;
    if guard != 0 && (sticky || (sig & 1) != 0) {
        sig += 1;
    }
    if sig == 0x0100_0000 {
        sig >>= 1;
        eout += 1;
    }
    (((eout + 127) as u32) << 23) | (sig & F32_FRAC_MASK)
}

/// Exact single-rounding fused multiply-add (`a * b + c`) on raw IEEE-754 bit patterns.
pub const fn fma_f32_bits(a: u32, b: u32, c: u32) -> u32 {
    if is_nan_bits(a) || is_nan_bits(b) || is_nan_bits(c) {
        return CANON_NAN_F32_BITS;
    }
    let sa = a >> 31;
    let sb = b >> 31;
    let sc = c >> 31;
    let psign = sa ^ sb;
    let eaf = (a >> 23) & 0xff;
    let ebf = (b >> 23) & 0xff;
    let ecf = (c >> 23) & 0xff;
    let za = is_zero_bits(a);
    let zb = is_zero_bits(b);
    let zc = is_zero_bits(c);
    if eaf == 0xff || ebf == 0xff {
        if (eaf == 0xff && zb) || (ebf == 0xff && za) {
            return CANON_NAN_F32_BITS;
        }
        if ecf == 0xff && sc != psign {
            return CANON_NAN_F32_BITS;
        }
        return (psign << 31) | F32_EXP_MASK;
    }
    if ecf == 0xff {
        return c;
    }
    if za || zb {
        if zc {
            return if psign == sc { psign << 31 } else { 0 };
        }
        return c;
    }
    if zc {
        return mul_f32_bits(a, b);
    }
    let (ma, ea) = unpack_finite_nonzero(a);
    let (mb, eb) = unpack_finite_nonzero(b);
    let (mc, ec) = unpack_finite_nonzero(c);
    let mut prod = (ma as u64) * (mb as u64);
    let mut ep = ea + eb;
    if (prod & (1u64 << 47)) != 0 {
        ep += 1;
    } else {
        prod <<= 1;
    }
    let xp = prod << 16; // MSB at bit 63
    let xc = (mc as u64) << 40; // MSB at bit 63
    let c_bigger = ec > ep || (ec == ep && xc > xp);
    let (s_big, e_big, big, s_small, e_small, small) = if c_bigger {
        (sc, ec, xc, psign, ep, xp)
    } else {
        (psign, ep, xp, sc, ec, xc)
    };
    if s_big != s_small && e_big == e_small && big == small {
        return 0;
    }
    let aligned = shr_sticky64(small, e_big - e_small);
    let mut exp = e_big;
    let mut res = if s_big == s_small {
        let (sum, carry) = big.overflowing_add(aligned);
        if carry {
            exp += 1;
            ((sum >> 1) | (1u64 << 63)) | (sum & 1)
        } else {
            sum
        }
    } else {
        big - aligned
    };
    if res == 0 {
        return 0;
    }
    let p = 63 - res.leading_zeros() as i32;
    if p < 63 {
        let shl = 63 - p;
        res <<= shl;
        exp -= shl;
    }
    let mut sub = false;
    if exp < -126 {
        let d = -126 - exp;
        if d >= 25 {
            return s_big << 31;
        }
        res = shr_sticky64(res, d);
        exp = -126;
        sub = true;
    }
    let mut sig = (res >> 40) as u32;
    let guard = (res >> 39) & 1;
    let sticky = (res & 0x007f_ffff_ffff) != 0;
    if guard != 0 && (sticky || (sig & 1) != 0) {
        sig += 1;
    }
    if sub && sig < 0x0080_0000 {
        return (s_big << 31) | sig;
    }
    if sig == 0x0100_0000 {
        sig >>= 1;
        exp += 1;
    }
    if exp > 127 {
        return (s_big << 31) | F32_EXP_MASK;
    }
    (s_big << 31) | (((exp + 127) as u32) << 23) | (sig & F32_FRAC_MASK)
}

/// Exact IEEE-754 `<` comparison (returns `1` or `0`, handles `-0.0 == +0.0` and subnormals).
#[inline]
pub const fn lt_f32_bits(a: u32, b: u32) -> u32 {
    if is_nan_bits(a) || is_nan_bits(b) {
        return 0;
    }
    if is_zero_bits(a) && is_zero_bits(b) {
        return 0;
    }
    let sa = a >> 31;
    let sb = b >> 31;
    if sa != sb {
        return if sa == 1 { 1 } else { 0 };
    }
    let ma = a & 0x7fff_ffff;
    let mb = b & 0x7fff_ffff;
    if sa != 0 {
        if ma > mb { 1 } else { 0 }
    } else if ma < mb {
        1
    } else {
        0
    }
}

/// Exact IEEE-754 `==` comparison (returns `1` or `0`, `-0.0 == +0.0`, `NaN != NaN`).
#[inline]
pub const fn eq_f32_bits(a: u32, b: u32) -> u32 {
    if is_nan_bits(a) || is_nan_bits(b) {
        return 0;
    }
    if is_zero_bits(a) && is_zero_bits(b) {
        return 1;
    }
    if a == b { 1 } else { 0 }
}

/// Exact monotonic ULP distance between two binary32 bit patterns.
/// Returns `0` when bit-identical or both NaN; returns `u32::MAX` when one is NaN.
#[inline]
pub const fn ulp_diff_f32_bits(a: u32, b: u32) -> u32 {
    let na = is_nan_bits(a);
    let nb = is_nan_bits(b);
    if na && nb {
        return 0;
    }
    if na || nb {
        return u32::MAX;
    }
    if a == b {
        return 0;
    }
    let oa = if (a & F32_SIGN_MASK) != 0 {
        !a
    } else {
        a ^ F32_SIGN_MASK
    };
    let ob = if (b & F32_SIGN_MASK) != 0 {
        !b
    } else {
        b ^ F32_SIGN_MASK
    };
    oa.abs_diff(ob)
}

/// Strict bit equality treating any two NaNs as equal (distinguishing `+0.0` vs `-0.0`).
#[inline]
pub const fn eq_exact_ignoring_nan_payload(a: u32, b: u32) -> bool {
    (is_nan_bits(a) && is_nan_bits(b)) || a == b
}
