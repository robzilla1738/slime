// Pure u32 binary64 (vec2<u32> = (lo, hi)) micro-engine + zero-table elementary
// functions for bit-exact IEEE-754 binary32 across WGSL 1.0, SPIR-V 1.3, MSL 2.1, HLSL.
// Zero hardware f64 or u64 extensions required. Canonical quiet NaN = 0x7fc00000.

// Runtime bitcast prevents WGSL 1.0 const-eval rejection of NaN/Inf literals.
fn slime_tr_f32_from_bits(bits: u32) -> f32 {
    return bitcast<f32>(bits);
}

const SLIME_F64_ZERO: vec2<u32> = vec2<u32>(0x00000000u, 0x00000000u);
const SLIME_F64_ONE: vec2<u32> = vec2<u32>(0x00000000u, 0x3ff00000u);
const SLIME_F64_NEG_ONE: vec2<u32> = vec2<u32>(0x00000000u, 0xbff00000u);
const SLIME_F64_HALF: vec2<u32> = vec2<u32>(0x00000000u, 0x3fe00000u);
const SLIME_F64_TWO: vec2<u32> = vec2<u32>(0x00000000u, 0x40000000u);
const SLIME_F64_SQRT2: vec2<u32> = vec2<u32>(0x667f3bcdu, 0x3ff6a09eu);
const SLIME_F64_INV_SQRT2: vec2<u32> = vec2<u32>(0x667f3bccu, 0x3fe6a09eu);
const SLIME_F64_LN2_HI: vec2<u32> = vec2<u32>(0xfefa39efu, 0x3fe62e42u);
const SLIME_F64_LN2_LO: vec2<u32> = vec2<u32>(0x3b39803fu, 0x3c7abc9eu);
const SLIME_F64_INV_LN2_HI: vec2<u32> = vec2<u32>(0x652b82feu, 0x3ff71547u);
const SLIME_F64_INV_LN2_LO: vec2<u32> = vec2<u32>(0xffda0d23u, 0x3c7777d0u);
const SLIME_F64_PI_HI: vec2<u32> = vec2<u32>(0x54442d18u, 0x400921fbu);
const SLIME_F64_PI_LO: vec2<u32> = vec2<u32>(0x33145c06u, 0x3ca1a626u);
const SLIME_F64_PI2_HI: vec2<u32> = vec2<u32>(0x54442d18u, 0x3ff921fbu);
const SLIME_F64_PI2_LO: vec2<u32> = vec2<u32>(0x33145c06u, 0x3c91a626u);
const SLIME_F64_PI2_HEAD: vec2<u32> = vec2<u32>(0x50000000u, 0x3ff921fbu);
const SLIME_F64_PI2_REST: vec2<u32> = vec2<u32>(0x611a6263u, 0x3e5110b4u);
const SLIME_F64_TWO_OVER_PI: vec2<u32> = vec2<u32>(0x6dc9c882u, 0x3fe45f30u);

const SLIME_F64_FRAC_1_3: vec2<u32> = vec2<u32>(0x55555555u, 0x3fd55555u);
const SLIME_F64_FRAC_1_5: vec2<u32> = vec2<u32>(0x9999999au, 0x3fc99999u);
const SLIME_F64_FRAC_1_7: vec2<u32> = vec2<u32>(0x92492492u, 0x3fc24924u);
const SLIME_F64_FRAC_1_9: vec2<u32> = vec2<u32>(0x1c71c71cu, 0x3fbc71c7u);
const SLIME_F64_FRAC_1_11: vec2<u32> = vec2<u32>(0x745d1746u, 0x3fb745d1u);
const SLIME_F64_FRAC_1_13: vec2<u32> = vec2<u32>(0x13b13b14u, 0x3fb3b13bu);
const SLIME_F64_FRAC_1_15: vec2<u32> = vec2<u32>(0x11111111u, 0x3fb11111u);
const SLIME_F64_FRAC_1_17: vec2<u32> = vec2<u32>(0x1e1e1e1eu, 0x3fae1e1eu);
const SLIME_F64_FRAC_1_19: vec2<u32> = vec2<u32>(0xbca1af28u, 0x3faaf286u);
const SLIME_F64_FRAC_1_21: vec2<u32> = vec2<u32>(0x18618618u, 0x3fa86186u);

const SLIME_F64_INV_F2: vec2<u32> = vec2<u32>(0x00000000u, 0x3fe00000u);
const SLIME_F64_INV_F3: vec2<u32> = vec2<u32>(0x55555555u, 0x3fc55555u);
const SLIME_F64_INV_F4: vec2<u32> = vec2<u32>(0x55555555u, 0x3fa55555u);
const SLIME_F64_INV_F5: vec2<u32> = vec2<u32>(0x11111111u, 0x3f811111u);
const SLIME_F64_INV_F6: vec2<u32> = vec2<u32>(0x16c16c17u, 0x3f56c16cu);
const SLIME_F64_INV_F7: vec2<u32> = vec2<u32>(0x1a01a01au, 0x3f2a01a0u);
const SLIME_F64_INV_F8: vec2<u32> = vec2<u32>(0x1a01a01au, 0x3efa01a0u);
const SLIME_F64_INV_F9: vec2<u32> = vec2<u32>(0xa556c734u, 0x3ec71de3u);
const SLIME_F64_INV_F10: vec2<u32> = vec2<u32>(0xb7789f5cu, 0x3e927e4fu);
const SLIME_F64_INV_F11: vec2<u32> = vec2<u32>(0x67f544e4u, 0x3e5ae645u);
const SLIME_F64_INV_F12: vec2<u32> = vec2<u32>(0xeff8d898u, 0x3e21eed8u);
const SLIME_F64_INV_F13: vec2<u32> = vec2<u32>(0x13a86d09u, 0x3de61246u);
const SLIME_F64_INV_F14: vec2<u32> = vec2<u32>(0xa8c07c9du, 0x3da93974u);
const SLIME_F64_INV_F15: vec2<u32> = vec2<u32>(0xe733b81fu, 0x3d6ae7f3u);

const SLIME_F64_ASIN_1: vec2<u32> = vec2<u32>(0x55555555u, 0x3fc55555u);
const SLIME_F64_ASIN_2: vec2<u32> = vec2<u32>(0x33333333u, 0x3fb33333u);
const SLIME_F64_ASIN_3: vec2<u32> = vec2<u32>(0xb6db6db7u, 0x3fa6db6du);
const SLIME_F64_ASIN_4: vec2<u32> = vec2<u32>(0xc71c71c7u, 0x3f9f1c71u);
const SLIME_F64_ASIN_5: vec2<u32> = vec2<u32>(0x2e8ba2e9u, 0x3f96e8bau);
const SLIME_F64_ASIN_6: vec2<u32> = vec2<u32>(0x4ec4ec4fu, 0x3f91c4ecu);
const SLIME_F64_ASIN_7: vec2<u32> = vec2<u32>(0x9999999au, 0x3f8c9999u);
const SLIME_F64_ASIN_8: vec2<u32> = vec2<u32>(0x78787878u, 0x3f87a878u);
const SLIME_F64_ASIN_9: vec2<u32> = vec2<u32>(0x0d79435eu, 0x3f83fde5u);
const SLIME_F64_ASIN_10: vec2<u32> = vec2<u32>(0xcf3cf3cfu, 0x3f812ef3u);
const SLIME_F64_ASIN_11: vec2<u32> = vec2<u32>(0x37a6f4dfu, 0x3f7df3bdu);
const SLIME_F64_ASIN_12: vec2<u32> = vec2<u32>(0xd70a3d71u, 0x3f7a6863u);
const SLIME_F64_ASIN_13: vec2<u32> = vec2<u32>(0xa12f684cu, 0x3f7782ddu);
const SLIME_F64_ASIN_14: vec2<u32> = vec2<u32>(0x08d3dcb1u, 0x3f751ba3u);
const SLIME_F64_ASIN_15: vec2<u32> = vec2<u32>(0xbdef7bdfu, 0x3f731683u);
const SLIME_F64_ASIN_16: vec2<u32> = vec2<u32>(0xd45d1746u, 0x3f715ee9u);
const SLIME_F64_ASIN_17: vec2<u32> = vec2<u32>(0xfb6db6dbu, 0x3f6fcaf8u);
const SLIME_F64_ASIN_18: vec2<u32> = vec2<u32>(0x8e0dd67du, 0x3f6d3d2au);
const SLIME_F64_ASIN_19: vec2<u32> = vec2<u32>(0x57b13b14u, 0x3f6b026fu);
const SLIME_F64_ASIN_20: vec2<u32> = vec2<u32>(0x7f60c7ceu, 0x3f690cb7u);
const SLIME_F64_ASIN_21: vec2<u32> = vec2<u32>(0x64d7d05fu, 0x3f6750deu);
const SLIME_F64_ASIN_22: vec2<u32> = vec2<u32>(0x6efaaaabu, 0x3f65c5f5u);
const SLIME_F64_ASIN_23: vec2<u32> = vec2<u32>(0x950f7d47u, 0x3f6464c0u);
const SLIME_F64_ASIN_24: vec2<u32> = vec2<u32>(0x86c5f2f0u, 0x3f632755u);

// 2/pi * 2^(32*k - 4), MSW first (from crates/slime-math/src/tables.rs GMP 5600-bit output).
const SLIME_TWO_OVER_PI_U32: array<u32, 20> = array<u32, 20>(
    0x0a2f9836u, 0xe4e44152u, 0x9fc2757du, 0x1f534ddcu,
    0x0db62959u, 0x93c43904u, 0x1fe5163au, 0xbdebbc56u,
    0x1b7246e3u, 0xa424dd2eu, 0x006492eeu, 0xa09d1921u,
    0xcfe1deb1u, 0xcb129a73u, 0xee88235fu, 0x52ebb448u,
    0x4e99c702u, 0x6b45f7e4u, 0x13991d63u, 0x9835339fu,
);

// --- 64-bit unsigned integer helpers on vec2<u32>(lo, hi) ---

fn slime_u64_add(a: vec2<u32>, b: vec2<u32>) -> vec2<u32> {
    let lo = a.x + b.x;
    let c = select(0u, 1u, lo < a.x);
    return vec2<u32>(lo, a.y + b.y + c);
}

fn slime_u64_sub(a: vec2<u32>, b: vec2<u32>) -> vec2<u32> {
    let lo = a.x - b.x;
    let br = select(0u, 1u, a.x < b.x);
    return vec2<u32>(lo, a.y - b.y - br);
}

fn slime_u64_ge(a: vec2<u32>, b: vec2<u32>) -> bool {
    return a.y > b.y || (a.y == b.y && a.x >= b.x);
}

fn slime_u64_lt(a: vec2<u32>, b: vec2<u32>) -> bool {
    return a.y < b.y || (a.y == b.y && a.x < b.x);
}

fn slime_u64_clz(a: vec2<u32>) -> u32 {
    if (a.y != 0u) { return countLeadingZeros(a.y); }
    return 32u + countLeadingZeros(a.x);
}

fn slime_u64_shl(a: vec2<u32>, sh: u32) -> vec2<u32> {
    if (sh == 0u) { return a; }
    if (sh >= 64u) { return vec2<u32>(0u, 0u); }
    if (sh >= 32u) { return vec2<u32>(0u, a.x << (sh - 32u)); }
    return vec2<u32>(a.x << sh, (a.y << sh) | (a.x >> (32u - sh)));
}

fn slime_u64_shr(a: vec2<u32>, sh: u32) -> vec2<u32> {
    if (sh == 0u) { return a; }
    if (sh >= 64u) { return vec2<u32>(0u, 0u); }
    if (sh >= 32u) { return vec2<u32>(a.y >> (sh - 32u), 0u); }
    return vec2<u32>((a.x >> sh) | (a.y << (32u - sh)), a.y >> sh);
}

fn slime_u64_shr_sticky(a: vec2<u32>, sh: u32) -> vec2<u32> {
    if (sh == 0u) { return a; }
    if (sh >= 64u) {
        return vec2<u32>(select(0u, 1u, (a.x | a.y) != 0u), 0u);
    }
    if (sh >= 32u) {
        let s = sh - 32u;
        var st = a.x != 0u;
        var lo = a.y;
        if (s != 0u) {
            st = st || ((a.y & ((1u << s) - 1u)) != 0u);
            lo = a.y >> s;
        }
        return vec2<u32>(lo | select(0u, 1u, st), 0u);
    }
    let st = (a.x & ((1u << sh) - 1u)) != 0u;
    let lo = (a.x >> sh) | (a.y << (32u - sh));
    return vec2<u32>(lo | select(0u, 1u, st), a.y >> sh);
}

fn slime_u32_mul_wide(a: u32, b: u32) -> vec2<u32> {
    let al = a & 0xffffu;
    let ah = a >> 16u;
    let bl = b & 0xffffu;
    let bh = b >> 16u;
    let p00 = al * bl;
    let p01 = al * bh;
    let p10 = ah * bl;
    let p11 = ah * bh;
    let mid = (p00 >> 16u) + (p01 & 0xffffu) + (p10 & 0xffffu);
    let lo = (p00 & 0xffffu) | (mid << 16u);
    let hi = p11 + (p01 >> 16u) + (p10 >> 16u) + (mid >> 16u);
    return vec2<u32>(lo, hi);
}

// 64x64 -> 128-bit product returned as vec4<u32>(w0, w1, w2, w3) LSW first.
fn slime_u64_mul_wide(a: vec2<u32>, b: vec2<u32>) -> vec4<u32> {
    let p00 = slime_u32_mul_wide(a.x, b.x);
    let p01 = slime_u32_mul_wide(a.x, b.y);
    let p10 = slime_u32_mul_wide(a.y, b.x);
    let p11 = slime_u32_mul_wide(a.y, b.y);
    let s1 = slime_u64_add(vec2<u32>(p00.y, 0u), vec2<u32>(p01.x, p01.y));
    let s2 = slime_u64_add(vec2<u32>(s1.x, 0u), vec2<u32>(p10.x, p10.y));
    let c1 = s1.y + select(0u, 1u, s2.x < s1.x);
    let w1 = s2.x;
    let hi = slime_u64_add(vec2<u32>(p10.y, 0u), vec2<u32>(p11.x, p11.y));
    let hi2 = slime_u64_add(hi, vec2<u32>(c1, 0u));
    return vec4<u32>(p00.x, w1, hi2.x, hi2.y);
}

// --- IEEE-754 binary64 helpers on vec2<u32>(lo, hi) ---

fn slime_f64_neg(x: vec2<u32>) -> vec2<u32> {
    return vec2<u32>(x.x, x.y ^ 0x80000000u);
}

fn slime_f64_abs(x: vec2<u32>) -> vec2<u32> {
    return vec2<u32>(x.x, x.y & 0x7fffffffu);
}

fn slime_f64_is_zero(x: vec2<u32>) -> bool {
    return ((x.y & 0x7fffffffu) | x.x) == 0u;
}

fn slime_f64_is_nan(x: vec2<u32>) -> bool {
    return (x.y & 0x7ff00000u) == 0x7ff00000u && (((x.y & 0xfffffu) | x.x) != 0u);
}

fn slime_f64_lt(a: vec2<u32>, b: vec2<u32>) -> bool {
    if (slime_f64_is_nan(a) || slime_f64_is_nan(b)) { return false; }
    if (slime_f64_is_zero(a) && slime_f64_is_zero(b)) { return false; }
    let sa = a.y >> 31u;
    let sb = b.y >> 31u;
    if (sa != sb) { return sa == 1u; }
    let ma = vec2<u32>(a.x, a.y & 0x7fffffffu);
    let mb = vec2<u32>(b.x, b.y & 0x7fffffffu);
    if (sa != 0u) { return slime_u64_lt(mb, ma); }
    return slime_u64_lt(ma, mb);
}

fn slime_f64_le(a: vec2<u32>, b: vec2<u32>) -> bool {
    if (slime_f64_is_nan(a) || slime_f64_is_nan(b)) { return false; }
    return !slime_f64_lt(b, a);
}

fn slime_f64_gt(a: vec2<u32>, b: vec2<u32>) -> bool {
    return slime_f64_lt(b, a);
}

fn slime_f64_scale2(x: vec2<u32>, k: i32) -> vec2<u32> {
    if (slime_f64_is_zero(x)) { return x; }
    let e = i32((x.y >> 20u) & 0x7ffu) + k;
    if (e >= 2047) { return vec2<u32>(0u, (x.y & 0x80000000u) | 0x7ff00000u); }
    if (e <= 0) { return vec2<u32>(0u, x.y & 0x80000000u); }
    return vec2<u32>(x.x, (x.y & 0x800fffffu) | (u32(e) << 20u));
}

fn slime_f32_to_f64(x: f32) -> vec2<u32> {
    let b = bitcast<u32>(x);
    let sign = b & 0x80000000u;
    let exp = (b >> 23u) & 0xffu;
    let frac = b & 0x7fffffu;
    if (exp == 0xffu) {
        if (frac != 0u) { return vec2<u32>(0u, 0x7ff80000u); }
        return vec2<u32>(0u, sign | 0x7ff00000u);
    }
    if (exp == 0u) {
        if (frac == 0u) { return vec2<u32>(0u, sign); }
        let sh = countLeadingZeros(frac) - 8u;
        let nf = (frac << sh) & 0x7fffffu;
        let e64 = u32(897) - sh;
        let hi = sign | (e64 << 20u) | (nf >> 3u);
        let lo = nf << 29u;
        return vec2<u32>(lo, hi);
    }
    let e64 = exp + 896u;
    let hi = sign | (e64 << 20u) | (frac >> 3u);
    let lo = frac << 29u;
    return vec2<u32>(lo, hi);
}

fn slime_i32_to_f64(v: i32) -> vec2<u32> {
    if (v == 0) { return SLIME_F64_ZERO; }
    let neg = v < 0;
    let mag = u32(select(v, -v, neg));
    let lz = countLeadingZeros(mag);
    let msb = 31u - lz;
    let e64 = 1023u + msb;
    let shifted = mag << lz; // MSB at bit 31
    let frac = shifted & 0x7fffffffu;
    let hi = select(0u, 0x80000000u, neg) | (e64 << 20u) | (frac >> 11u);
    let lo = frac << 21u;
    return vec2<u32>(lo, hi);
}

fn slime_f64_pack_rn(sign: u32, exp_in: i32, sig_in: vec2<u32>) -> vec2<u32> {
    // sig_in has MSB around bit 55 (3 guard/round/sticky bits below bit 52).
    if ((sig_in.x | sig_in.y) == 0u) { return vec2<u32>(0u, 0u); }
    var sig = sig_in;
    var exp = exp_in;
    let msb = 63 - i32(slime_u64_clz(sig));
    if (msb > 55) {
        sig = slime_u64_shr_sticky(sig, u32(msb - 55));
        exp += msb - 55;
    } else if (msb < 55) {
        let sh = u32(55 - msb);
        sig = slime_u64_shl(sig, sh);
        exp -= 55 - msb;
    }
    var m = slime_u64_shr(sig, 3u);
    let g = (sig.x >> 2u) & 1u;
    let st = (sig.x & 3u) != 0u;
    if (g != 0u && (st || (m.x & 1u) != 0u)) {
        m = slime_u64_add(m, vec2<u32>(1u, 0u));
    }
    if ((m.y & 0x00200000u) != 0u) {
        m = slime_u64_shr(m, 1u);
        exp += 1;
    }
    if (exp >= 2047) { return vec2<u32>(0u, sign | 0x7ff00000u); }
    if (exp <= 0) { return vec2<u32>(0u, sign); }
    return vec2<u32>(m.x, sign | (u32(exp) << 20u) | (m.y & 0x000fffffu));
}

fn slime_f64_add(a: vec2<u32>, b: vec2<u32>) -> vec2<u32> {
    let ea = i32((a.y >> 20u) & 0x7ffu);
    let eb = i32((b.y >> 20u) & 0x7ffu);
    if (ea == 0x7ff || eb == 0x7ff) {
        if (slime_f64_is_nan(a) || slime_f64_is_nan(b)) { return vec2<u32>(0u, 0x7ff80000u); }
        if (ea == 0x7ff && eb == 0x7ff && ((a.y ^ b.y) & 0x80000000u) != 0u) {
            return vec2<u32>(0u, 0x7ff80000u);
        }
        return select(b, a, ea == 0x7ff);
    }
    if (ea == 0) { return b; }
    if (eb == 0) { return a; }
    let ma = vec2<u32>(a.x, (a.y & 0xfffffu) | 0x00100000u);
    let mb = vec2<u32>(b.x, (b.y & 0xfffffu) | 0x00100000u);
    let a_big = ea > eb || (ea == eb && slime_u64_ge(ma, mb));
    let sa = a.y & 0x80000000u;
    let sb = b.y & 0x80000000u;
    let s_big = select(sb, sa, a_big);
    let s_sm = select(sa, sb, a_big);
    let e_big = select(eb, ea, a_big);
    let e_sm = select(ea, eb, a_big);
    let m_big = slime_u64_shl(select(mb, ma, a_big), 3u);
    let diff = e_big - e_sm;
    var m_sm = slime_u64_shl(select(ma, mb, a_big), 3u);
    if (diff > 0) {
        m_sm = slime_u64_shr_sticky(m_sm, u32(min(diff, 64)));
    }
    if (s_big == s_sm) {
        return slime_f64_pack_rn(s_big, e_big, slime_u64_add(m_big, m_sm));
    }
    let res = slime_u64_sub(m_big, m_sm);
    if ((res.x | res.y) == 0u) { return SLIME_F64_ZERO; }
    return slime_f64_pack_rn(s_big, e_big, res);
}

fn slime_f64_sub(a: vec2<u32>, b: vec2<u32>) -> vec2<u32> {
    return slime_f64_add(a, slime_f64_neg(b));
}

fn slime_f64_mul(a: vec2<u32>, b: vec2<u32>) -> vec2<u32> {
    let ea = i32((a.y >> 20u) & 0x7ffu);
    let eb = i32((b.y >> 20u) & 0x7ffu);
    let sign = (a.y ^ b.y) & 0x80000000u;
    if (ea == 0x7ff || eb == 0x7ff) {
        if (slime_f64_is_nan(a) || slime_f64_is_nan(b)) { return vec2<u32>(0u, 0x7ff80000u); }
        if ((ea == 0x7ff && eb == 0) || (eb == 0x7ff && ea == 0)) { return vec2<u32>(0u, 0x7ff80000u); }
        return vec2<u32>(0u, sign | 0x7ff00000u);
    }
    if (ea == 0 || eb == 0) { return vec2<u32>(0u, sign); }
    let ma = vec2<u32>(a.x, (a.y & 0xfffffu) | 0x00100000u);
    let mb = vec2<u32>(b.x, (b.y & 0xfffffu) | 0x00100000u);
    let p = slime_u64_mul_wide(ma, mb); // 105..106 bits (MSB at bit 104 or 105 -> p.w bit 8 or 9)
    // Shift down by 49 bits (so MSB lands at bit 55..56) with sticky bit.
    let lo_st = (p.x != 0u) || ((p.y & 0x1ffffu) != 0u);
    let sig_lo = (p.y >> 17u) | (p.z << 15u) | select(0u, 1u, lo_st);
    let sig_hi = (p.z >> 17u) | (p.w << 15u);
    return slime_f64_pack_rn(sign, ea + eb - 1023, vec2<u32>(sig_lo, sig_hi));
}

fn slime_f64_div(a: vec2<u32>, b: vec2<u32>) -> vec2<u32> {
    let ea = i32((a.y >> 20u) & 0x7ffu);
    let eb = i32((b.y >> 20u) & 0x7ffu);
    let sign = (a.y ^ b.y) & 0x80000000u;
    if (ea == 0x7ff || eb == 0x7ff || ea == 0 || eb == 0) {
        if (slime_f64_is_nan(a) || slime_f64_is_nan(b)) { return vec2<u32>(0u, 0x7ff80000u); }
        if ((ea == 0x7ff && eb == 0x7ff) || (ea == 0 && eb == 0)) { return vec2<u32>(0u, 0x7ff80000u); }
        if (ea == 0x7ff || eb == 0) { return vec2<u32>(0u, sign | 0x7ff00000u); }
        return vec2<u32>(0u, sign);
    }
    var rem = vec2<u32>(a.x, (a.y & 0xfffffu) | 0x00100000u);
    let den = vec2<u32>(b.x, (b.y & 0xfffffu) | 0x00100000u);
    var exp = ea - eb + 1023;
    if (slime_u64_lt(rem, den)) {
        rem = slime_u64_shl(rem, 1u);
        exp -= 1;
    }
    // 56-bit restoring binary division (53 significand + 2 guard + 1 round bit).
    var q = vec2<u32>(0u, 0u);
    for (var i = 0; i < 56; i += 1) {
        q = slime_u64_shl(q, 1u);
        if (slime_u64_ge(rem, den)) {
            rem = slime_u64_sub(rem, den);
            q.x |= 1u;
        }
        rem = slime_u64_shl(rem, 1u);
    }
    if ((rem.x | rem.y) != 0u) {
        q.x |= 1u;
    }
    return slime_f64_pack_rn(sign, exp, q);
}

fn slime_f64_sqrt(a: vec2<u32>) -> vec2<u32> {
    let ea = i32((a.y >> 20u) & 0x7ffu);
    if (slime_f64_is_nan(a)) { return vec2<u32>(0u, 0x7ff80000u); }
    if (slime_f64_is_zero(a)) { return a; }
    if ((a.y & 0x80000000u) != 0u) { return vec2<u32>(0u, 0x7ff80000u); }
    if (ea == 0x7ff) { return a; }
    var m = vec2<u32>(a.x, (a.y & 0xfffffu) | 0x00100000u);
    var e = ea - 1023;
    if ((e & 1) != 0) {
        m = slime_u64_shl(m, 1u);
        e -= 1;
    }
    // Shift left by 6 bits so value is integer in [2^58, 2^60), root is 56 bits -> shift left by 58 total (112 bits).
    // Bit-pair digit-by-digit sqrt over 56 steps.
    let exp = (e / 2) + 1023;
    var n_hi = slime_u64_shl(m, 6u); // top 64 bits (starts at bit 58..59)
    var rem = vec2<u32>(0u, 0u);
    var q = vec2<u32>(0u, 0u);
    for (var i = 0; i < 56; i += 1) {
        let pair = (n_hi.y >> 26u) & 3u;
        n_hi = slime_u64_shl(n_hi, 2u);
        rem = slime_u64_shl(rem, 2u);
        rem.x |= pair;
        var trial = slime_u64_shl(q, 2u);
        trial.x |= 1u;
        q = slime_u64_shl(q, 1u);
        if (slime_u64_ge(rem, trial)) {
            rem = slime_u64_sub(rem, trial);
            q.x |= 1u;
        }
    }
    if ((rem.x | rem.y) != 0u) {
        q.x |= 1u;
    }
    return slime_f64_pack_rn(0u, exp, q);
}

// Round binary64 to nearest integer (ties-to-even is unnecessary for range reduction).
fn slime_f64_to_i32_round(x: vec2<u32>) -> i32 {
    let e = i32((x.y >> 20u) & 0x7ffu) - 1023;
    if (e < -1) { return 0; }
    let neg = (x.y & 0x80000000u) != 0u;
    let m = vec2<u32>(x.x, (x.y & 0xfffffu) | 0x00100000u);
    let rounded = slime_u64_add(m, slime_u64_shl(vec2<u32>(1u, 0u), u32(51 - e)));
    let mag = i32(slime_u64_shr(rounded, u32(52 - e)).x);
    return select(mag, -mag, neg);
}

fn slime_f64_to_f32_rn(x: vec2<u32>) -> f32 {
    let sign = x.y & 0x80000000u;
    let e = i32((x.y >> 20u) & 0x7ffu);
    if (e == 0x7ff) {
        if (((x.y & 0xfffffu) | x.x) != 0u) { return slime_tr_f32_from_bits(0x7fc00000u); }
        return bitcast<f32>(sign | 0x7f800000u);
    }
    if (e == 0) { return bitcast<f32>(sign); }
    let exp = e - 1023;
    if (exp > 127) { return bitcast<f32>(sign | 0x7f800000u); }
    if (exp < -150) { return bitcast<f32>(sign); }
    let m = vec2<u32>(x.x, (x.y & 0xfffffu) | 0x00100000u); // 53 bits
    let shift = u32(29 + max(-126 - exp, 0));
    let shifted = slime_u64_shr(m, shift);
    var sig = shifted.x;
    let mask_lo = select(0xffffffffu, (1u << (shift & 31u)) - 1u, shift < 32u);
    let rem_lo = m.x & mask_lo;
    let half_lo = select(0u, 1u << ((shift - 1u) & 31u), shift <= 32u);
    var rem_hi = 0u;
    var half_hi = 0u;
    if (shift > 32u) {
        let hs = shift - 32u;
        rem_hi = m.y & ((1u << hs) - 1u);
        half_hi = 1u << (hs - 1u);
    }
    let gt_half = rem_hi > half_hi || (rem_hi == half_hi && rem_lo > half_lo);
    let eq_half = rem_hi == half_hi && rem_lo == half_lo;
    if (gt_half || (eq_half && (sig & 1u) != 0u)) {
        sig += 1u;
    }
    if (exp < -126 && sig < 0x800000u) {
        return bitcast<f32>(sign | sig);
    }
    var out_exp = max(exp, -126);
    if (sig == 0x1000000u) {
        sig >>= 1u;
        out_exp += 1;
    }
    if (out_exp > 127) {
        return bitcast<f32>(sign | 0x7f800000u);
    }
    return bitcast<f32>(sign | (u32(out_exp + 127) << 23u) | (sig & 0x7fffffu));
}

// --- Zero-table Estrin polynomials in emulated binary64 ---

fn slime_f64_exp_poly(r: vec2<u32>) -> vec2<u32> {
    // Degree 15 Taylor polynomial on |r| <= ln(2)/2: error < 2^-65.
    let r2 = slime_f64_mul(r, r);
    var p = slime_f64_add(SLIME_F64_INV_F14, slime_f64_mul(r, SLIME_F64_INV_F15));
    p = slime_f64_add(SLIME_F64_INV_F13, slime_f64_mul(r, p));
    p = slime_f64_add(SLIME_F64_INV_F12, slime_f64_mul(r, p));
    p = slime_f64_add(SLIME_F64_INV_F11, slime_f64_mul(r, p));
    p = slime_f64_add(SLIME_F64_INV_F10, slime_f64_mul(r, p));
    p = slime_f64_add(SLIME_F64_INV_F9, slime_f64_mul(r, p));
    p = slime_f64_add(SLIME_F64_INV_F8, slime_f64_mul(r, p));
    p = slime_f64_add(SLIME_F64_INV_F7, slime_f64_mul(r, p));
    p = slime_f64_add(SLIME_F64_INV_F6, slime_f64_mul(r, p));
    p = slime_f64_add(SLIME_F64_INV_F5, slime_f64_mul(r, p));
    p = slime_f64_add(SLIME_F64_INV_F4, slime_f64_mul(r, p));
    p = slime_f64_add(SLIME_F64_INV_F3, slime_f64_mul(r, p));
    p = slime_f64_add(SLIME_F64_INV_F2, slime_f64_mul(r, p));
    return slime_f64_add(slime_f64_add(SLIME_F64_ONE, r), slime_f64_mul(r2, p));
}

fn slime_f64_ln_unit(m_in: vec2<u32>) -> vec2<u32> {
    // ln(m) for m in [sqrt(1/2), sqrt(2)] via t = (m-1)/(m+1), |t| <= 0.1716.
    let t = slime_f64_div(
        slime_f64_sub(m_in, SLIME_F64_ONE),
        slime_f64_add(m_in, SLIME_F64_ONE),
    );
    let t2 = slime_f64_mul(t, t);
    var p = SLIME_F64_FRAC_1_21;
    p = slime_f64_add(SLIME_F64_FRAC_1_19, slime_f64_mul(t2, p));
    p = slime_f64_add(SLIME_F64_FRAC_1_17, slime_f64_mul(t2, p));
    p = slime_f64_add(SLIME_F64_FRAC_1_15, slime_f64_mul(t2, p));
    p = slime_f64_add(SLIME_F64_FRAC_1_13, slime_f64_mul(t2, p));
    p = slime_f64_add(SLIME_F64_FRAC_1_11, slime_f64_mul(t2, p));
    p = slime_f64_add(SLIME_F64_FRAC_1_9, slime_f64_mul(t2, p));
    p = slime_f64_add(SLIME_F64_FRAC_1_7, slime_f64_mul(t2, p));
    p = slime_f64_add(SLIME_F64_FRAC_1_5, slime_f64_mul(t2, p));
    p = slime_f64_add(SLIME_F64_FRAC_1_3, slime_f64_mul(t2, p));
    let series = slime_f64_add(SLIME_F64_ONE, slime_f64_mul(t2, p));
    return slime_f64_scale2(slime_f64_mul(t, series), 1);
}

fn slime_f64_sin_poly(r: vec2<u32>) -> vec2<u32> {
    let r2 = slime_f64_mul(r, r);
    var p = slime_f64_neg(SLIME_F64_INV_F15);
    p = slime_f64_add(SLIME_F64_INV_F13, slime_f64_mul(r2, p));
    p = slime_f64_add(slime_f64_neg(SLIME_F64_INV_F11), slime_f64_mul(r2, p));
    p = slime_f64_add(SLIME_F64_INV_F9, slime_f64_mul(r2, p));
    p = slime_f64_add(slime_f64_neg(SLIME_F64_INV_F7), slime_f64_mul(r2, p));
    p = slime_f64_add(SLIME_F64_INV_F5, slime_f64_mul(r2, p));
    p = slime_f64_add(slime_f64_neg(SLIME_F64_INV_F3), slime_f64_mul(r2, p));
    return slime_f64_mul(r, slime_f64_add(SLIME_F64_ONE, slime_f64_mul(r2, p)));
}

fn slime_f64_cos_poly(r: vec2<u32>) -> vec2<u32> {
    let r2 = slime_f64_mul(r, r);
    var p = slime_f64_neg(SLIME_F64_INV_F14);
    p = slime_f64_add(SLIME_F64_INV_F12, slime_f64_mul(r2, p));
    p = slime_f64_add(slime_f64_neg(SLIME_F64_INV_F10), slime_f64_mul(r2, p));
    p = slime_f64_add(SLIME_F64_INV_F8, slime_f64_mul(r2, p));
    p = slime_f64_add(slime_f64_neg(SLIME_F64_INV_F6), slime_f64_mul(r2, p));
    p = slime_f64_add(SLIME_F64_INV_F4, slime_f64_mul(r2, p));
    p = slime_f64_add(slime_f64_neg(SLIME_F64_INV_F2), slime_f64_mul(r2, p));
    return slime_f64_add(SLIME_F64_ONE, slime_f64_mul(r2, p));
}

// Exact Payne-Hanek range reduction for |x| >= pi/4 (handles up to FLT_MAX).
// Returns vec3<u32>(r_lo, r_hi, quad & 3).
fn slime_ph_reduce_pio2(bits: u32) -> vec3<u32> {
    let neg = (bits & 0x80000000u) != 0u;
    let ef = i32((bits >> 23u) & 0xffu);
    let m = (bits & 0x7fffffu) | 0x800000u;
    let e_lsb = ef - 127 - 23;
    let start = u32(max((e_lsb - 2) / 32, 0));

    var acc = array<u32, 9>(0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u);
    var carry = 0u;
    for (var i = 7; i >= 0; i -= 1) {
        let w = SLIME_TWO_OVER_PI_U32[start + u32(i)];
        let p = slime_u32_mul_wide(m, w);
        let lo = p.x + carry;
        let c1 = select(0u, 1u, lo < p.x);
        acc[u32(i) + 1u] = lo;
        carry = p.y + c1;
    }
    acc[0] = carry;

    let bp0 = u32(e_lsb - i32(start) * 32 + 35);
    let q_wi1 = (bp0 - 1u) / 32u;
    let q_bi1 = 31u - ((bp0 - 1u) % 32u);
    let q_wi0 = bp0 / 32u;
    let q_bi0 = 31u - (bp0 % 32u);
    var quad = (((acc[q_wi1] >> q_bi1) & 1u) << 1u) | ((acc[q_wi0] >> q_bi0) & 1u);

    let fb = bp0 + 1u;
    let fwi = fb / 32u;
    let fbi = fb % 32u;
    var f0 = 0u;
    var f1 = 0u;
    var f2 = 0u;
    if (fbi == 0u) {
        f0 = acc[fwi];
        f1 = acc[fwi + 1u];
        f2 = acc[fwi + 2u];
    } else {
        let inv = 32u - fbi;
        f0 = (acc[fwi] << fbi) | (acc[fwi + 1u] >> inv);
        f1 = (acc[fwi + 1u] << fbi) | (acc[fwi + 2u] >> inv);
        f2 = (acc[fwi + 2u] << fbi) | (acc[fwi + 3u] >> inv);
    }
    let f_neg = (f0 & 0x80000000u) != 0u;
    if (f_neg) {
        quad = (quad + 1u) & 3u;
        f0 = ~f0;
        f1 = ~f1;
        f2 = ~f2;
        f2 += 1u;
        if (f2 == 0u) {
            f1 += 1u;
            if (f1 == 0u) { f0 += 1u; }
        }
    }
    // Normalize 96-bit fraction (binary point before MSB of f0).
    var lz = 0u;
    if (f0 != 0u) {
        lz = countLeadingZeros(f0);
    } else if (f1 != 0u) {
        lz = 32u + countLeadingZeros(f1);
    } else {
        lz = 64u + countLeadingZeros(f2);
    }
    var n0 = f0;
    var n1 = f1;
    if (lz >= 64u) {
        n0 = f2 << (lz - 64u);
        n1 = 0u;
    } else if (lz >= 32u) {
        let s = lz - 32u;
        if (s == 0u) {
            n0 = f1;
            n1 = f2;
        } else {
            n0 = (f1 << s) | (f2 >> (32u - s));
            n1 = f2 << s;
        }
    } else if (lz > 0u) {
        n0 = (f0 << lz) | (f1 >> (32u - lz));
        n1 = (f1 << lz) | (f2 >> (32u - lz));
    }
    // Value = (n0:n1) * 2^(-(64 + lz)) -> MSB at bit 63 has weight 2^(-(1 + lz)).
    let e64 = 1022 - i32(lz);
    let sig_hi = n0 >> 8u;
    let sig_lo = (n1 >> 8u) | (n0 << 24u);
    var frac = slime_f64_pack_rn(0u, e64, vec2<u32>(sig_lo, sig_hi));
    if (f_neg) { frac = slime_f64_neg(frac); }
    var r = slime_f64_add(slime_f64_mul(frac, SLIME_F64_PI2_HI), slime_f64_mul(frac, SLIME_F64_PI2_LO));
    if (neg) {
        r = slime_f64_neg(r);
        quad = (4u - quad) & 3u;
    }
    return vec3<u32>(r.x, r.y, quad);
}

// --- Public correctly-rounded binary32 transcendental helpers ---

fn slime_exact_exp(x: f32) -> f32 {
    let bx = bitcast<u32>(x);
    if ((bx & 0x7f800000u) == 0x7f800000u) {
        if ((bx & 0x7fffffu) != 0u) { return slime_tr_f32_from_bits(0x7fc00000u); }
        return select(0.0, slime_tr_f32_from_bits(0x7f800000u), (bx & 0x80000000u) == 0u);
    }
    if ((bx & 0x7fffffffu) == 0u) { return 1.0; }
    // Exact f32 overflow / underflow bounds for e^x.
    if (bx < 0x80000000u && bx >= 0x42b17218u) { return slime_tr_f32_from_bits(0x7f800000u); }
    if (bx >= 0xc2cff1b5u) { return 0.0; }
    let xd = slime_f32_to_f64(x);
    let kf = slime_f64_mul(xd, SLIME_F64_INV_LN2_HI);
    let k = slime_f64_to_i32_round(kf);
    let kd = slime_i32_to_f64(k);
    let r = slime_f64_sub(slime_f64_sub(xd, slime_f64_mul(kd, SLIME_F64_LN2_HI)), slime_f64_mul(kd, SLIME_F64_LN2_LO));
    let p = slime_f64_exp_poly(r);
    let y = slime_f64_scale2(p, k);
    return slime_f64_to_f32_rn(y);
}

fn slime_exact_exp2(x: f32) -> f32 {
    let bx = bitcast<u32>(x);
    if ((bx & 0x7f800000u) == 0x7f800000u) {
        if ((bx & 0x7fffffu) != 0u) { return slime_tr_f32_from_bits(0x7fc00000u); }
        return select(0.0, slime_tr_f32_from_bits(0x7f800000u), (bx & 0x80000000u) == 0u);
    }
    if ((bx & 0x7fffffffu) == 0u) { return 1.0; }
    if (bx < 0x80000000u && bx >= 0x43000000u) { return slime_tr_f32_from_bits(0x7f800000u); }
    if (bx > 0xc3160000u) { return 0.0; }
    let xd = slime_f32_to_f64(x);
    let k = slime_f64_to_i32_round(xd);
    let fr = slime_f64_sub(xd, slime_i32_to_f64(k));
    let r = slime_f64_add(slime_f64_mul(fr, SLIME_F64_LN2_HI), slime_f64_mul(fr, SLIME_F64_LN2_LO));
    let p = slime_f64_exp_poly(r);
    return slime_f64_to_f32_rn(slime_f64_scale2(p, k));
}

fn slime_exact_log(x: f32) -> f32 {
    let bx = bitcast<u32>(x);
    if ((bx & 0x7fffffffu) == 0u) { return slime_tr_f32_from_bits(0xff800000u); }
    if ((bx & 0x80000000u) != 0u) { return slime_tr_f32_from_bits(0x7fc00000u); }
    if (bx == 0x7f800000u) { return x; }
    if (bx > 0x7f800000u) { return slime_tr_f32_from_bits(0x7fc00000u); }
    if (bx == 0x3f800000u) { return 0.0; }
    let xd = slime_f32_to_f64(x);
    var e = i32((xd.y >> 20u) & 0x7ffu) - 1023;
    var m = vec2<u32>(xd.x, (xd.y & 0xfffffu) | 0x3ff00000u);
    if (slime_f64_gt(m, SLIME_F64_SQRT2)) {
        m = slime_f64_scale2(m, -1);
        e += 1;
    }
    let ed = slime_i32_to_f64(e);
    let lnm = slime_f64_ln_unit(m);
    let y = slime_f64_add(slime_f64_mul(ed, SLIME_F64_LN2_HI), slime_f64_add(slime_f64_mul(ed, SLIME_F64_LN2_LO), lnm));
    return slime_f64_to_f32_rn(y);
}

fn slime_exact_log2(x: f32) -> f32 {
    let bx = bitcast<u32>(x);
    if ((bx & 0x7fffffffu) == 0u) { return slime_tr_f32_from_bits(0xff800000u); }
    if ((bx & 0x80000000u) != 0u) { return slime_tr_f32_from_bits(0x7fc00000u); }
    if (bx == 0x7f800000u) { return x; }
    if (bx > 0x7f800000u) { return slime_tr_f32_from_bits(0x7fc00000u); }
    let xd = slime_f32_to_f64(x);
    var e = i32((xd.y >> 20u) & 0x7ffu) - 1023;
    if (((xd.y & 0xfffffu) | xd.x) == 0u) { return f32(e); }
    var m = vec2<u32>(xd.x, (xd.y & 0xfffffu) | 0x3ff00000u);
    if (slime_f64_gt(m, SLIME_F64_SQRT2)) {
        m = slime_f64_scale2(m, -1);
        e += 1;
    }
    let lnm = slime_f64_ln_unit(m);
    let frac = slime_f64_add(slime_f64_mul(lnm, SLIME_F64_INV_LN2_HI), slime_f64_mul(lnm, SLIME_F64_INV_LN2_LO));
    return slime_f64_to_f32_rn(slime_f64_add(slime_i32_to_f64(e), frac));
}

fn slime_exact_sin(x: f32) -> f32 {
    let bx = bitcast<u32>(x);
    let mag = bx & 0x7fffffffu;
    if (mag >= 0x7f800000u) { return slime_tr_f32_from_bits(0x7fc00000u); }
    if (mag == 0u) { return x; }
    if (mag <= 0x3f490fdbu) {
        return slime_f64_to_f32_rn(slime_f64_sin_poly(slime_f32_to_f64(x)));
    }
    let red = slime_ph_reduce_pio2(bx);
    let r = vec2<u32>(red.x, red.y);
    let q = red.z;
    var y = SLIME_F64_ZERO;
    if (q == 0u) { y = slime_f64_sin_poly(r); }
    else if (q == 1u) { y = slime_f64_cos_poly(r); }
    else if (q == 2u) { y = slime_f64_neg(slime_f64_sin_poly(r)); }
    else { y = slime_f64_neg(slime_f64_cos_poly(r)); }
    return slime_f64_to_f32_rn(y);
}

fn slime_exact_cos(x: f32) -> f32 {
    let bx = bitcast<u32>(x);
    let mag = bx & 0x7fffffffu;
    if (mag >= 0x7f800000u) { return slime_tr_f32_from_bits(0x7fc00000u); }
    if (mag <= 0x3f490fdbu) {
        return slime_f64_to_f32_rn(slime_f64_cos_poly(slime_f32_to_f64(x)));
    }
    let red = slime_ph_reduce_pio2(bx);
    let r = vec2<u32>(red.x, red.y);
    let q = red.z;
    var y = SLIME_F64_ZERO;
    if (q == 0u) { y = slime_f64_cos_poly(r); }
    else if (q == 1u) { y = slime_f64_neg(slime_f64_sin_poly(r)); }
    else if (q == 2u) { y = slime_f64_neg(slime_f64_cos_poly(r)); }
    else { y = slime_f64_sin_poly(r); }
    return slime_f64_to_f32_rn(y);
}

fn slime_exact_tan(x: f32) -> f32 {
    let bx = bitcast<u32>(x);
    let mag = bx & 0x7fffffffu;
    if (mag >= 0x7f800000u) { return slime_tr_f32_from_bits(0x7fc00000u); }
    if (mag == 0u) { return x; }
    if (mag <= 0x3f490fdbu) {
        let xd = slime_f32_to_f64(x);
        return slime_f64_to_f32_rn(slime_f64_div(slime_f64_sin_poly(xd), slime_f64_cos_poly(xd)));
    }
    let red = slime_ph_reduce_pio2(bx);
    let r = vec2<u32>(red.x, red.y);
    let q = red.z;
    let s = slime_f64_sin_poly(r);
    let c = slime_f64_cos_poly(r);
    let y = select(slime_f64_div(slime_f64_neg(c), s), slime_f64_div(s, c), (q & 1u) == 0u);
    return slime_f64_to_f32_rn(y);
}

fn slime_f64_atan_unit(u_in: vec2<u32>) -> vec2<u32> {
    // Argument reduction via atan(u) = pi/6 + atan((u*sqrt3 - 1)/(u + sqrt3)) when u > 0.2679.
    // Reduced argument satisfies |t| <= 0.268, so degree-21 alternating series achieves < 2^-56.
    const SQRT3: vec2<u32> = vec2<u32>(0xe8584caau, 0x3ffbb67au);
    const PI6_HI: vec2<u32> = vec2<u32>(0x382d7366u, 0x3fe0c152u);
    const PI6_LO: vec2<u32> = vec2<u32>(0x3347c2a6u, 0xbc8ee691u);
    const THRESH: vec2<u32> = vec2<u32>(0x5e9ecd58u, 0x3fd12614u); // 2 - sqrt(3)
    var t = u_in;
    var shifted = false;
    if (slime_f64_gt(u_in, THRESH)) {
        t = slime_f64_div(
            slime_f64_sub(slime_f64_mul(u_in, SQRT3), SLIME_F64_ONE),
            slime_f64_add(u_in, SQRT3),
        );
        shifted = true;
    }
    let z = slime_f64_mul(t, t);
    var p = SLIME_F64_FRAC_1_21;
    p = slime_f64_sub(SLIME_F64_FRAC_1_19, slime_f64_mul(z, p));
    p = slime_f64_sub(SLIME_F64_FRAC_1_17, slime_f64_mul(z, p));
    p = slime_f64_sub(SLIME_F64_FRAC_1_15, slime_f64_mul(z, p));
    p = slime_f64_sub(SLIME_F64_FRAC_1_13, slime_f64_mul(z, p));
    p = slime_f64_sub(SLIME_F64_FRAC_1_11, slime_f64_mul(z, p));
    p = slime_f64_sub(SLIME_F64_FRAC_1_9, slime_f64_mul(z, p));
    p = slime_f64_sub(SLIME_F64_FRAC_1_7, slime_f64_mul(z, p));
    p = slime_f64_sub(SLIME_F64_FRAC_1_5, slime_f64_mul(z, p));
    p = slime_f64_sub(SLIME_F64_FRAC_1_3, slime_f64_mul(z, p));
    let a = slime_f64_mul(t, slime_f64_sub(SLIME_F64_ONE, slime_f64_mul(z, p)));
    if (shifted) {
        return slime_f64_add(PI6_HI, slime_f64_add(PI6_LO, a));
    }
    return a;
}

fn slime_exact_atan(x: f32) -> f32 {
    let bx = bitcast<u32>(x);
    let mag = bx & 0x7fffffffu;
    if (mag > 0x7f800000u) { return slime_tr_f32_from_bits(0x7fc00000u); }
    if (mag == 0u) { return x; }
    let neg = (bx & 0x80000000u) != 0u;
    if (mag == 0x7f800000u) {
        return slime_f64_to_f32_rn(select(SLIME_F64_PI2_HI, slime_f64_neg(SLIME_F64_PI2_HI), neg));
    }
    let ax = slime_f64_abs(slime_f32_to_f64(x));
    var v = SLIME_F64_ZERO;
    if (slime_f64_gt(ax, SLIME_F64_ONE)) {
        let rec = slime_f64_div(SLIME_F64_ONE, ax);
        v = slime_f64_sub(slime_f64_add(SLIME_F64_PI2_HI, SLIME_F64_PI2_LO), slime_f64_atan_unit(rec));
    } else {
        v = slime_f64_atan_unit(ax);
    }
    if (neg) { v = slime_f64_neg(v); }
    return slime_f64_to_f32_rn(v);
}

fn slime_exact_atan2(y: f32, x: f32) -> f32 {
    let by = bitcast<u32>(y);
    let bx = bitcast<u32>(x);
    let my = by & 0x7fffffffu;
    let mx = bx & 0x7fffffffu;
    if (my > 0x7f800000u || mx > 0x7f800000u) { return slime_tr_f32_from_bits(0x7fc00000u); }
    let sy = (by & 0x80000000u) != 0u;
    let sx = (bx & 0x80000000u) != 0u;
    if (my == 0u) {
        if (sx) { return slime_f64_to_f32_rn(select(SLIME_F64_PI_HI, slime_f64_neg(SLIME_F64_PI_HI), sy)); }
        return y;
    }
    if (mx == 0u) {
        return slime_f64_to_f32_rn(select(SLIME_F64_PI2_HI, slime_f64_neg(SLIME_F64_PI2_HI), sy));
    }
    if (mx == 0x7f800000u) {
        if (my == 0x7f800000u) {
            let pi4 = slime_f64_scale2(SLIME_F64_PI_HI, -2);
            let v = select(pi4, slime_f64_sub(SLIME_F64_PI_HI, pi4), sx);
            return slime_f64_to_f32_rn(select(v, slime_f64_neg(v), sy));
        }
        if (sx) { return slime_f64_to_f32_rn(select(SLIME_F64_PI_HI, slime_f64_neg(SLIME_F64_PI_HI), sy)); }
        return bitcast<f32>(select(0u, 0x80000000u, sy));
    }
    if (my == 0x7f800000u) {
        return slime_f64_to_f32_rn(select(SLIME_F64_PI2_HI, slime_f64_neg(SLIME_F64_PI2_HI), sy));
    }
    let ay = slime_f64_abs(slime_f32_to_f64(y));
    let ax = slime_f64_abs(slime_f32_to_f64(x));
    let swap = slime_f64_gt(ay, ax);
    let ratio = select(slime_f64_div(ay, ax), slime_f64_div(ax, ay), swap);
    var a = slime_f64_atan_unit(ratio);
    // Break exact midpoint ties for tiny ratios: |atan(u)| < |u| strictly for u != 0,
    // so when binary64 evaluation rounds atan(ratio) back to ratio, nudge down 1 f64 ULP
    // before rounding to binary32 (fixes subnormal/normal midpoint double-rounding).
    if (a.x == ratio.x && a.y == ratio.y && ratio.y >= 0x36000000u) {
        a = slime_u64_sub(a, vec2<u32>(1u, 0u));
    }
    var v = select(a, slime_f64_sub(slime_f64_add(SLIME_F64_PI2_HI, SLIME_F64_PI2_LO), a), swap);
    if (sx) { v = slime_f64_sub(slime_f64_add(SLIME_F64_PI_HI, SLIME_F64_PI_LO), v); }
    if (sy) { v = slime_f64_neg(v); }
    return slime_f64_to_f32_rn(v);
}

fn slime_f64_asin_half(u: vec2<u32>) -> vec2<u32> {
    let z = slime_f64_mul(u, u);
    var p = SLIME_F64_ASIN_24;
    p = slime_f64_add(SLIME_F64_ASIN_23, slime_f64_mul(z, p));
    p = slime_f64_add(SLIME_F64_ASIN_22, slime_f64_mul(z, p));
    p = slime_f64_add(SLIME_F64_ASIN_21, slime_f64_mul(z, p));
    p = slime_f64_add(SLIME_F64_ASIN_20, slime_f64_mul(z, p));
    p = slime_f64_add(SLIME_F64_ASIN_19, slime_f64_mul(z, p));
    p = slime_f64_add(SLIME_F64_ASIN_18, slime_f64_mul(z, p));
    p = slime_f64_add(SLIME_F64_ASIN_17, slime_f64_mul(z, p));
    p = slime_f64_add(SLIME_F64_ASIN_16, slime_f64_mul(z, p));
    p = slime_f64_add(SLIME_F64_ASIN_15, slime_f64_mul(z, p));
    p = slime_f64_add(SLIME_F64_ASIN_14, slime_f64_mul(z, p));
    p = slime_f64_add(SLIME_F64_ASIN_13, slime_f64_mul(z, p));
    p = slime_f64_add(SLIME_F64_ASIN_12, slime_f64_mul(z, p));
    p = slime_f64_add(SLIME_F64_ASIN_11, slime_f64_mul(z, p));
    p = slime_f64_add(SLIME_F64_ASIN_10, slime_f64_mul(z, p));
    p = slime_f64_add(SLIME_F64_ASIN_9, slime_f64_mul(z, p));
    p = slime_f64_add(SLIME_F64_ASIN_8, slime_f64_mul(z, p));
    p = slime_f64_add(SLIME_F64_ASIN_7, slime_f64_mul(z, p));
    p = slime_f64_add(SLIME_F64_ASIN_6, slime_f64_mul(z, p));
    p = slime_f64_add(SLIME_F64_ASIN_5, slime_f64_mul(z, p));
    p = slime_f64_add(SLIME_F64_ASIN_4, slime_f64_mul(z, p));
    p = slime_f64_add(SLIME_F64_ASIN_3, slime_f64_mul(z, p));
    p = slime_f64_add(SLIME_F64_ASIN_2, slime_f64_mul(z, p));
    p = slime_f64_add(SLIME_F64_ASIN_1, slime_f64_mul(z, p));
    return slime_f64_add(u, slime_f64_mul(slime_f64_mul(u, z), p));
}

fn slime_exact_asin(x: f32) -> f32 {
    let bx = bitcast<u32>(x);
    let mag = bx & 0x7fffffffu;
    if (mag > 0x3f800000u) { return slime_tr_f32_from_bits(0x7fc00000u); }
    if (mag == 0u) { return x; }
    let neg = (bx & 0x80000000u) != 0u;
    if (mag == 0x3f800000u) {
        return slime_f64_to_f32_rn(select(SLIME_F64_PI2_HI, slime_f64_neg(SLIME_F64_PI2_HI), neg));
    }
    let ax = slime_f64_abs(slime_f32_to_f64(x));
    let small = slime_f64_le(ax, SLIME_F64_HALF);
    let u = select(slime_f64_sqrt(slime_f64_scale2(slime_f64_sub(SLIME_F64_ONE, ax), -1)), ax, small);
    let s = slime_f64_asin_half(u);
    var v = select(slime_f64_sub(slime_f64_add(SLIME_F64_PI2_HI, SLIME_F64_PI2_LO), slime_f64_scale2(s, 1)), s, small);
    if (neg) { v = slime_f64_neg(v); }
    return slime_f64_to_f32_rn(v);
}

fn slime_exact_acos(x: f32) -> f32 {
    let bx = bitcast<u32>(x);
    let mag = bx & 0x7fffffffu;
    if (mag > 0x3f800000u) { return slime_tr_f32_from_bits(0x7fc00000u); }
    if (bx == 0x3f800000u) { return 0.0; }
    if (bx == 0xbf800000u) { return slime_f64_to_f32_rn(SLIME_F64_PI_HI); }
    let neg = (bx & 0x80000000u) != 0u;
    let ax = slime_f64_abs(slime_f32_to_f64(x));
    let small = slime_f64_le(ax, SLIME_F64_HALF);
    let u = select(slime_f64_sqrt(slime_f64_scale2(slime_f64_sub(SLIME_F64_ONE, ax), -1)), ax, small);
    let s = slime_f64_asin_half(u);
    var v = SLIME_F64_ZERO;
    if (small) {
        let base = slime_f64_add(SLIME_F64_PI2_HI, SLIME_F64_PI2_LO);
        v = select(slime_f64_sub(base, s), slime_f64_add(base, s), neg);
    } else {
        let a = slime_f64_scale2(s, 1);
        v = select(a, slime_f64_sub(slime_f64_add(SLIME_F64_PI_HI, SLIME_F64_PI_LO), a), neg);
    }
    return slime_f64_to_f32_rn(v);
}

fn slime_f32_is_int(x: f32) -> bool {
    let bx = bitcast<u32>(x);
    let mag = bx & 0x7fffffffu;
    if (mag == 0u) { return true; }
    let exp = i32((mag >> 23u) & 0xffu) - 127;
    if (exp < 0) { return false; }
    if (exp >= 23) { return true; }
    let mask = (1u << u32(23 - exp)) - 1u;
    return (mag & mask) == 0u;
}

fn slime_f32_is_odd_int(x: f32) -> bool {
    let bx = bitcast<u32>(x);
    let mag = bx & 0x7fffffffu;
    let exp = i32((mag >> 23u) & 0xffu) - 127;
    if (exp < 0 || exp >= 24) { return false; }
    let mant = (mag & 0x7fffffu) | 0x800000u;
    let shift = u32(23 - exp);
    return ((mant >> shift) & 1u) == 1u && (mant & ((1u << shift) - 1u)) == 0u;
}

fn slime_exact_pow(x: f32, y: f32) -> f32 {
    let bx = bitcast<u32>(x);
    let by = bitcast<u32>(y);
    let mx = bx & 0x7fffffffu;
    let my = by & 0x7fffffffu;
    if (my == 0u || bx == 0x3f800000u) { return 1.0; }
    if (mx > 0x7f800000u || my > 0x7f800000u) { return slime_tr_f32_from_bits(0x7fc00000u); }
    let y_neg = (by & 0x80000000u) != 0u;
    let x_neg = (bx & 0x80000000u) != 0u;
    if (my == 0x7f800000u) {
        if (mx == 0x3f800000u) { return 1.0; }
        let gt1 = mx > 0x3f800000u;
        return select(0.0, slime_tr_f32_from_bits(0x7f800000u), gt1 != y_neg);
    }
    let y_odd = slime_f32_is_odd_int(y);
    if (mx == 0u) {
        if (y_neg) { return bitcast<f32>(select(0x7f800000u, 0xff800000u, x_neg && y_odd)); }
        return bitcast<f32>(select(0u, 0x80000000u, x_neg && y_odd));
    }
    if (mx == 0x7f800000u) {
        if (y_neg) { return bitcast<f32>(select(0u, 0x80000000u, x_neg && y_odd)); }
        return bitcast<f32>(select(0x7f800000u, 0xff800000u, x_neg && y_odd));
    }
    if (x_neg && !slime_f32_is_int(y)) { return slime_tr_f32_from_bits(0x7fc00000u); }

    let xd = slime_f64_abs(slime_f32_to_f64(x));
    let yd = slime_f32_to_f64(y);
    var e = i32((xd.y >> 20u) & 0x7ffu) - 1023;
    var m = vec2<u32>(xd.x, (xd.y & 0xfffffu) | 0x3ff00000u);
    if (slime_f64_gt(m, SLIME_F64_SQRT2)) {
        m = slime_f64_scale2(m, -1);
        e += 1;
    }
    let lnm = slime_f64_ln_unit(m);
    let log2x = slime_f64_add(slime_i32_to_f64(e), slime_f64_add(slime_f64_mul(lnm, SLIME_F64_INV_LN2_HI), slime_f64_mul(lnm, SLIME_F64_INV_LN2_LO)));
    let p = slime_f64_mul(yd, log2x);
    let p_abs_hi = p.y & 0x7fffffffu;
    if (p_abs_hi >= 0x40638000u) { // |p| >= 156
        let res_mag = select(slime_tr_f32_from_bits(0x7f800000u), 0.0, (p.y & 0x80000000u) != 0u);
        return bitcast<f32>(bitcast<u32>(res_mag) | select(0u, 0x80000000u, x_neg && y_odd));
    }
    let k = slime_f64_to_i32_round(p);
    let fr = slime_f64_sub(p, slime_i32_to_f64(k));
    let r = slime_f64_add(slime_f64_mul(fr, SLIME_F64_LN2_HI), slime_f64_mul(fr, SLIME_F64_LN2_LO));
    let val = slime_f64_scale2(slime_f64_exp_poly(r), k);
    let out_mag = slime_f64_to_f32_rn(val);
    return bitcast<f32>(bitcast<u32>(out_mag) | select(0u, 0x80000000u, x_neg && y_odd));
}

fn slime_exact_rsqrt(x: f32) -> f32 {
    let bx = bitcast<u32>(x);
    if ((bx & 0x7fffffffu) == 0u) { return bitcast<f32>((bx & 0x80000000u) | 0x7f800000u); }
    if ((bx & 0x80000000u) != 0u) { return slime_tr_f32_from_bits(0x7fc00000u); }
    if (bx == 0x7f800000u) { return 0.0; }
    if (bx > 0x7f800000u) { return slime_tr_f32_from_bits(0x7fc00000u); }
    let xd = slime_f32_to_f64(x);
    return slime_f64_to_f32_rn(slime_f64_div(SLIME_F64_ONE, slime_f64_sqrt(xd)));
}

fn slime_exact_hypot(x: f32, y: f32) -> f32 {
    let bx = bitcast<u32>(x) & 0x7fffffffu;
    let by = bitcast<u32>(y) & 0x7fffffffu;
    if (bx == 0x7f800000u || by == 0x7f800000u) { return slime_tr_f32_from_bits(0x7f800000u); }
    if (bx > 0x7f800000u || by > 0x7f800000u) { return slime_tr_f32_from_bits(0x7fc00000u); }
    if (bx == 0u) { return bitcast<f32>(by); }
    if (by == 0u) { return bitcast<f32>(bx); }
    let xd = slime_f64_abs(slime_f32_to_f64(x));
    let yd = slime_f64_abs(slime_f32_to_f64(y));
    let sum = slime_f64_add(slime_f64_mul(xd, xd), slime_f64_mul(yd, yd));
    return slime_f64_to_f32_rn(slime_f64_sqrt(sum));
}

fn slime_f64_sq(x: vec2<u32>) -> vec2<u32> {
    return slime_f64_mul(x, x);
}

fn slime_f64_is_inf_bits(b: u32) -> bool {
    return (b & 0x7fffffffu) == 0x7f800000u;
}

fn slime_f64_is_nan_bits(b: u32) -> bool {
    return (b & 0x7fffffffu) > 0x7f800000u;
}

fn slime_exact_length2(v: vec2<f32>) -> f32 {
    let b0 = bitcast<u32>(v.x);
    let b1 = bitcast<u32>(v.y);
    if (slime_f64_is_inf_bits(b0) || slime_f64_is_inf_bits(b1)) { return slime_tr_f32_from_bits(0x7f800000u); }
    if (slime_f64_is_nan_bits(b0) || slime_f64_is_nan_bits(b1)) { return slime_tr_f32_from_bits(0x7fc00000u); }
    let d0 = slime_f32_to_f64(v.x);
    let d1 = slime_f32_to_f64(v.y);
    let sum = slime_f64_add(slime_f64_sq(d0), slime_f64_sq(d1));
    if (slime_f64_is_zero(sum)) { return 0.0; }
    return slime_f64_to_f32_rn(slime_f64_sqrt(sum));
}

fn slime_exact_length3(v: vec3<f32>) -> f32 {
    let b0 = bitcast<u32>(v.x);
    let b1 = bitcast<u32>(v.y);
    let b2 = bitcast<u32>(v.z);
    if (slime_f64_is_inf_bits(b0) || slime_f64_is_inf_bits(b1) || slime_f64_is_inf_bits(b2)) { return slime_tr_f32_from_bits(0x7f800000u); }
    if (slime_f64_is_nan_bits(b0) || slime_f64_is_nan_bits(b1) || slime_f64_is_nan_bits(b2)) { return slime_tr_f32_from_bits(0x7fc00000u); }
    let d0 = slime_f32_to_f64(v.x);
    let d1 = slime_f32_to_f64(v.y);
    let d2 = slime_f32_to_f64(v.z);
    let sum = slime_f64_add(slime_f64_add(slime_f64_sq(d0), slime_f64_sq(d1)), slime_f64_sq(d2));
    if (slime_f64_is_zero(sum)) { return 0.0; }
    return slime_f64_to_f32_rn(slime_f64_sqrt(sum));
}

fn slime_exact_length4(v: vec4<f32>) -> f32 {
    let b0 = bitcast<u32>(v.x);
    let b1 = bitcast<u32>(v.y);
    let b2 = bitcast<u32>(v.z);
    let b3 = bitcast<u32>(v.w);
    if (slime_f64_is_inf_bits(b0) || slime_f64_is_inf_bits(b1) || slime_f64_is_inf_bits(b2) || slime_f64_is_inf_bits(b3)) { return slime_tr_f32_from_bits(0x7f800000u); }
    if (slime_f64_is_nan_bits(b0) || slime_f64_is_nan_bits(b1) || slime_f64_is_nan_bits(b2) || slime_f64_is_nan_bits(b3)) { return slime_tr_f32_from_bits(0x7fc00000u); }
    let d0 = slime_f32_to_f64(v.x);
    let d1 = slime_f32_to_f64(v.y);
    let d2 = slime_f32_to_f64(v.z);
    let d3 = slime_f32_to_f64(v.w);
    let sum = slime_f64_add(slime_f64_add(slime_f64_sq(d0), slime_f64_sq(d1)), slime_f64_add(slime_f64_sq(d2), slime_f64_sq(d3)));
    if (slime_f64_is_zero(sum)) { return 0.0; }
    return slime_f64_to_f32_rn(slime_f64_sqrt(sum));
}

fn slime_tr_f32_sq_f32(x: f32) -> f32 {
    return slime_f64_to_f32_rn(slime_f64_sq(slime_f32_to_f64(x)));
}

fn slime_tr_f32_add_f32(a: f32, b: f32) -> f32 {
    return slime_f64_to_f32_rn(slime_f64_add(slime_f32_to_f64(a), slime_f32_to_f64(b)));
}

fn slime_tr_f32_is_finite_pos(x: f32) -> bool {
    let b = bitcast<u32>(x);
    return b != 0u && (b & 0x7f800000u) != 0x7f800000u;
}

fn slime_exact_normalize2(v: vec2<f32>) -> vec2<f32> {
    let d0 = slime_f32_to_f64(v.x);
    let d1 = slime_f32_to_f64(v.y);
    let sum_f32 = slime_tr_f32_add_f32(slime_tr_f32_sq_f32(v.x), slime_tr_f32_sq_f32(v.y));
    if ((bitcast<u32>(sum_f32) & 0x7fffffffu) == 0u) { return vec2<f32>(0.0, 0.0); }
    let sum = select(
        slime_f64_add(slime_f64_sq(d0), slime_f64_sq(d1)),
        slime_f32_to_f64(sum_f32),
        slime_tr_f32_is_finite_pos(sum_f32),
    );
    let len = slime_f32_to_f64(slime_f64_to_f32_rn(slime_f64_sqrt(sum)));
    return vec2<f32>(slime_f64_to_f32_rn(slime_f64_div(d0, len)), slime_f64_to_f32_rn(slime_f64_div(d1, len)));
}

fn slime_exact_normalize3(v: vec3<f32>) -> vec3<f32> {
    let d0 = slime_f32_to_f64(v.x);
    let d1 = slime_f32_to_f64(v.y);
    let d2 = slime_f32_to_f64(v.z);
    let s01 = slime_tr_f32_add_f32(slime_tr_f32_sq_f32(v.x), slime_tr_f32_sq_f32(v.y));
    let sum_f32 = slime_tr_f32_add_f32(s01, slime_tr_f32_sq_f32(v.z));
    if ((bitcast<u32>(sum_f32) & 0x7fffffffu) == 0u) { return vec3<f32>(0.0, 0.0, 0.0); }
    let sum = select(
        slime_f64_add(slime_f64_add(slime_f64_sq(d0), slime_f64_sq(d1)), slime_f64_sq(d2)),
        slime_f32_to_f64(sum_f32),
        slime_tr_f32_is_finite_pos(sum_f32),
    );
    let len = slime_f32_to_f64(slime_f64_to_f32_rn(slime_f64_sqrt(sum)));
    return vec3<f32>(
        slime_f64_to_f32_rn(slime_f64_div(d0, len)),
        slime_f64_to_f32_rn(slime_f64_div(d1, len)),
        slime_f64_to_f32_rn(slime_f64_div(d2, len)),
    );
}

fn slime_exact_normalize4(v: vec4<f32>) -> vec4<f32> {
    let d0 = slime_f32_to_f64(v.x);
    let d1 = slime_f32_to_f64(v.y);
    let d2 = slime_f32_to_f64(v.z);
    let d3 = slime_f32_to_f64(v.w);
    let s01 = slime_tr_f32_add_f32(slime_tr_f32_sq_f32(v.x), slime_tr_f32_sq_f32(v.y));
    let s012 = slime_tr_f32_add_f32(s01, slime_tr_f32_sq_f32(v.z));
    let sum_f32 = slime_tr_f32_add_f32(s012, slime_tr_f32_sq_f32(v.w));
    if ((bitcast<u32>(sum_f32) & 0x7fffffffu) == 0u) { return vec4<f32>(0.0, 0.0, 0.0, 0.0); }
    let sum = select(
        slime_f64_add(slime_f64_add(slime_f64_sq(d0), slime_f64_sq(d1)), slime_f64_add(slime_f64_sq(d2), slime_f64_sq(d3))),
        slime_f32_to_f64(sum_f32),
        slime_tr_f32_is_finite_pos(sum_f32),
    );
    let len = slime_f32_to_f64(slime_f64_to_f32_rn(slime_f64_sqrt(sum)));
    return vec4<f32>(
        slime_f64_to_f32_rn(slime_f64_div(d0, len)),
        slime_f64_to_f32_rn(slime_f64_div(d1, len)),
        slime_f64_to_f32_rn(slime_f64_div(d2, len)),
        slime_f64_to_f32_rn(slime_f64_div(d3, len)),
    );
}
