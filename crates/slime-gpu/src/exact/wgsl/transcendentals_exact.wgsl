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

// --- Fast pure-u32 Q2.61 / Q10.53 fixed-point transcendentals + Ziv rounding filter ---
// Zero f32 arithmetic in range reduction, polynomials, division, sqrt, or rounding:
// 100% immune to fast-math / FMA contraction / algebraic folding across Dawn/Tint,
// WebKit, DXC, SPIR-V, Lavapipe, and Metal while running far faster than f64 software.

// --- Q2.61 constants (scale = 2^61, range [-4, 4)) ---
const SLIME_FX_ONE: vec2<u32> = vec2<u32>(0x00000000u, 0x20000000u);
const SLIME_FX_LN2: vec2<u32> = vec2<u32>(0xfa39ef35u, 0x162e42feu);
const SLIME_FX_INV_LN2: vec2<u32> = vec2<u32>(0x5705fc2fu, 0x2e2a8ecau);
const SLIME_FX_PI: vec2<u32> = vec2<u32>(0x10b4611au, 0x6487ed51u);
const SLIME_FX_PI2: vec2<u32> = vec2<u32>(0x885a308du, 0x3243f6a8u);
const SLIME_FX53_LN2: vec2<u32> = vec2<u32>(0xfefa39efu, 0x00162e42u);
const SLIME_FX53_PI: vec2<u32> = vec2<u32>(0x5110b461u, 0x006487edu);
const SLIME_FX53_PI2: vec2<u32> = vec2<u32>(0xa8885a31u, 0x003243f6u);
const SLIME_FX_PI2_U96: vec3<u32> = vec3<u32>(0x313198a3u, 0x885a308du, 0x3243f6a8u);
const SLIME_FX_LN2_64_U96: vec3<u32> = vec3<u32>(0xd5e4f1dau, 0xfbe8e7bcu, 0x0058b90bu);
const SLIME_FX_TWO_OVER_PI_F: f32 = 0x1.45f306p-1f;
const SLIME_FX_64_OVER_LN2_F: f32 = 92.33248262;
// exp(u) = 1 + u + u^2*(1/2 + u*(1/6 + ... + u/9!))
const SLIME_FX_EXP_C2: vec2<u32> = vec2<u32>(0x00000000u, 0x10000000u);
const SLIME_FX_EXP_C3: vec2<u32> = vec2<u32>(0x55555555u, 0x05555555u);
const SLIME_FX_EXP_C4: vec2<u32> = vec2<u32>(0x55555555u, 0x01555555u);
const SLIME_FX_EXP_C5: vec2<u32> = vec2<u32>(0x44444444u, 0x00444444u);
const SLIME_FX_EXP_C6: vec2<u32> = vec2<u32>(0x0b60b60bu, 0x000b60b6u);
const SLIME_FX_SIN_C3: vec2<u32> = vec2<u32>(0xaaaaaaabu, 0xfaaaaaaau);
const SLIME_FX_SIN_C5: vec2<u32> = vec2<u32>(0x44444444u, 0x00444444u);
const SLIME_FX_COS_C2: vec2<u32> = vec2<u32>(0x00000000u, 0xf0000000u);
const SLIME_FX_COS_C4: vec2<u32> = vec2<u32>(0x55555555u, 0x01555555u);
const SLIME_FX_COS_C6: vec2<u32> = vec2<u32>(0xf49f49f5u, 0xfff49f49u);
const SLIME_FX_PI128: vec2<u32> = vec2<u32>(0xa22168c2u, 0x00c90fdau);
const SLIME_FX_SIN_TBL: array<vec2<u32>, 33> = array<vec2<u32>, 33>(
    vec2<u32>(0x00000000u, 0x00000000u),
    vec2<u32>(0xbd1b33f0u, 0x00c90aafu),
    vec2<u32>(0x10dd813eu, 0x0191f65fu),
    vec2<u32>(0x59c33ebau, 0x025aa412u),
    vec2<u32>(0x8536857cu, 0x0322f4d7u),
    vec2<u32>(0xd52e61c7u, 0x03eac9cau),
    vec2<u32>(0xa3984e89u, 0x04b2041bu),
    vec2<u32>(0x22cff195u, 0x05788511u),
    vec2<u32>(0x1a6982aeu, 0x063e2e0fu),
    vec2<u32>(0x9f93d8bfu, 0x0702e09au),
    vec2<u32>(0xc857c6acu, 0x07c67e5eu),
    vec2<u32>(0x58fb3bb0u, 0x0888e931u),
    vec2<u32>(0x6acf82d4u, 0x094a0317u),
    vec2<u32>(0x0bb300a2u, 0x0a09ae4au),
    vec2<u32>(0xd58fee7fu, 0x0ac7cd3au),
    vec2<u32>(0x7d22cf57u, 0x0b844298u),
    vec2<u32>(0x5754b169u, 0x0c3ef153u),
    vec2<u32>(0xd476c517u, 0x0cf7bca1u),
    vec2<u32>(0xf0ae6016u, 0x0dae8804u),
    vec2<u32>(0x98e22f0bu, 0x0e63374cu),
    vec2<u32>(0x037b1d8fu, 0x0f15ae9cu),
    vec2<u32>(0xfc4d5cfeu, 0x0fc5d26du),
    vec2<u32>(0x22ffed97u, 0x10738799u),
    vec2<u32>(0x1b4b2284u, 0x111eb354u),
    vec2<u32>(0xae68c86du, 0x11c73b39u),
    vec2<u32>(0xdd12dea9u, 0x126d054cu),
    vec2<u32>(0xe17034e1u, 0x130ff7fcu),
    vec2<u32>(0x2050b93cu, 0x13affa29u),
    vec2<u32>(0x091dd618u, 0x144cf325u),
    vec2<u32>(0xe3e5e914u, 0x14e6cabbu),
    vec2<u32>(0x8cec9fa3u, 0x157d6934u),
    vec2<u32>(0x1d2cdedbu, 0x1610b755u),
    vec2<u32>(0x7f3bcc91u, 0x16a09e66u),
);
const SLIME_FX_COS_TBL: array<vec2<u32>, 33> = array<vec2<u32>, 33>(
    vec2<u32>(0x00000000u, 0x20000000u),
    vec2<u32>(0x84cd0cbbu, 0x1ffd8860u),
    vec2<u32>(0x796d7de4u, 0x1ff621e3u),
    vec2<u32>(0x01883a15u, 0x1fe9cdadu),
    vec2<u32>(0xd125259eu, 0x1fd88da3u),
    vec2<u32>(0xe19fd348u, 0x1fc26470u),
    vec2<u32>(0x08a516a1u, 0x1fa7557fu),
    vec2<u32>(0x714ba935u, 0x1f8764fau),
    vec2<u32>(0xf75cb02bu, 0x1f6297cfu),
    vec2<u32>(0x64e588c5u, 0x1f38f3acu),
    vec2<u32>(0x9230d72au, 0x1f0a7efbu),
    vec2<u32>(0x6849633du, 0x1ed740e7u),
    vec2<u32>(0xc62dda5eu, 0x1e9f4156u),
    vec2<u32>(0x48e111efu, 0x1e6288ecu),
    vec2<u32>(0xf686e4c0u, 0x1e212104u),
    vec2<u32>(0xccc23c61u, 0x1ddb13b6u),
    vec2<u32>(0x328d4629u, 0x1d906bcfu),
    vec2<u32>(0x4dc939acu, 0x1d4134d1u),
    vec2<u32>(0x3cc772f1u, 0x1ced7af4u),
    vec2<u32>(0x3411f4f7u, 0x1c954b21u),
    vec2<u32>(0x80bdb0d2u, 0x1c38b2f1u),
    vec2<u32>(0x6f95299fu, 0x1bd7c0acu),
    vec2<u32>(0x196e3d91u, 0x1b728345u),
    vec2<u32>(0x1501ff9bu, 0x1b090a58u),
    vec2<u32>(0x0ea1a303u, 0x1a9b6629u),
    vec2<u32>(0x462781deu, 0x1a29a7a0u),
    vec2<u32>(0xf38740b4u, 0x19b3e047u),
    vec2<u32>(0x9263fb4fu, 0x193a2249u),
    vec2<u32>(0x151740b5u, 0x18bc806bu),
    vec2<u32>(0xff976dd2u, 0x183b0e0bu),
    vec2<u32>(0x6aafaedeu, 0x17b5df22u),
    vec2<u32>(0xefff9643u, 0x172d0837u),
    vec2<u32>(0x7f3bcc91u, 0x16a09e66u),
);
const SLIME_FX_INV_3: vec2<u32> = vec2<u32>(0xaaaaaaabu, 0x0aaaaaaau);
const SLIME_FX_INV_5: vec2<u32> = vec2<u32>(0x66666666u, 0x06666666u);
const SLIME_FX_INV_7: vec2<u32> = vec2<u32>(0x92492492u, 0x04924924u);
const SLIME_FX_INV_9: vec2<u32> = vec2<u32>(0x8e38e38eu, 0x038e38e3u);
const SLIME_FX_INV_11: vec2<u32> = vec2<u32>(0x8ba2e8bau, 0x02e8ba2eu);
const SLIME_FX_INV_13: vec2<u32> = vec2<u32>(0x76276276u, 0x02762762u);
const SLIME_FX_LN_C2: vec2<u32> = vec2<u32>(0x00000000u, 0xf0000000u);
const SLIME_FX_LN_C4: vec2<u32> = vec2<u32>(0x00000000u, 0xf8000000u);
const SLIME_FX_LN_C6: vec2<u32> = vec2<u32>(0xaaaaaaabu, 0xfaaaaaaau);
const SLIME_FX_LN_C8: vec2<u32> = vec2<u32>(0x00000000u, 0xfc000000u);
const SLIME_FX_INV_C: array<vec2<u32>, 64> = array<vec2<u32>, 64>(
    vec2<u32>(0x00000000u, 0x20000000u),
    vec2<u32>(0x81f81f82u, 0x1f81f81fu),
    vec2<u32>(0x7c1f07c2u, 0x1f07c1f0u),
    vec2<u32>(0xf0b7672au, 0x1e9131abu),
    vec2<u32>(0x1e1e1e1eu, 0x1e1e1e1eu),
    vec2<u32>(0xb981dae6u, 0x1dae6076u),
    vec2<u32>(0x41d41d42u, 0x1d41d41du),
    vec2<u32>(0x039b0ad1u, 0x1cd85689u),
    vec2<u32>(0x71c71c72u, 0x1c71c71cu),
    vec2<u32>(0x81c0e070u, 0x1c0e0703u),
    vec2<u32>(0xc1bacf91u, 0x1bacf914u),
    vec2<u32>(0xe81b4e82u, 0x1b4e81b4u),
    vec2<u32>(0xa1af286cu, 0x1af286bcu),
    vec2<u32>(0x6a63bd82u, 0x1a98ef60u),
    vec2<u32>(0x41a41a42u, 0x1a41a41au),
    vec2<u32>(0x1033d91du, 0x19ec8e95u),
    vec2<u32>(0x9999999au, 0x19999999u),
    vec2<u32>(0xd6e9e065u, 0x1948b0fcu),
    vec2<u32>(0x9c18f9c2u, 0x18f9c18fu),
    vec2<u32>(0x6bf3a9a3u, 0x18acb90fu),
    vec2<u32>(0x61861862u, 0x18618618u),
    vec2<u32>(0x18181818u, 0x18181818u),
    vec2<u32>(0x7d05f418u, 0x17d05f41u),
    vec2<u32>(0x78a4c818u, 0x178a4c81u),
    vec2<u32>(0x5d1745d1u, 0x1745d174u),
    vec2<u32>(0x0b81702eu, 0x1702e05cu),
    vec2<u32>(0xc16c16c1u, 0x16c16c16u),
    vec2<u32>(0x81681681u, 0x16816816u),
    vec2<u32>(0x0b21642du, 0x1642c859u),
    vec2<u32>(0x58160581u, 0x16058160u),
    vec2<u32>(0x93105726u, 0x15c9882bu),
    vec2<u32>(0x8158ed23u, 0x158ed230u),
    vec2<u32>(0x55555555u, 0x15555555u),
    vec2<u32>(0xe2f8151du, 0x151d07eau),
    vec2<u32>(0x2f053978u, 0x14e5e0a7u),
    vec2<u32>(0x52bf5a81u, 0x14afd6a0u),
    vec2<u32>(0xae147ae1u, 0x147ae147u),
    vec2<u32>(0x62d9faeeu, 0x1446f865u),
    vec2<u32>(0x14141414u, 0x14141414u),
    vec2<u32>(0xe4a9027cu, 0x13e22cbcu),
    vec2<u32>(0xb13b13b1u, 0x13b13b13u),
    vec2<u32>(0x81381381u, 0x13813813u),
    vec2<u32>(0x2b78c135u, 0x13521cfbu),
    vec2<u32>(0x2b10bf67u, 0x1323e34au),
    vec2<u32>(0xa12f684cu, 0x12f684bdu),
    vec2<u32>(0x812c9fb5u, 0x12c9fb4du),
    vec2<u32>(0xe4129e41u, 0x129e4129u),
    vec2<u32>(0x8127350cu, 0x127350b8u),
    vec2<u32>(0x49249249u, 0x12492492u),
    vec2<u32>(0x21fb7812u, 0x121fb781u),
    vec2<u32>(0xc11f7048u, 0x11f7047du),
    vec2<u32>(0xa2811cf0u, 0x11cf06adu),
    vec2<u32>(0x1a7b9612u, 0x11a7b961u),
    vec2<u32>(0x81181181u, 0x11811811u),
    vec2<u32>(0x75270d04u, 0x115b1e5fu),
    vec2<u32>(0x35c81136u, 0x1135c811u),
    vec2<u32>(0x11111111u, 0x11111111u),
    vec2<u32>(0xe69c8fdeu, 0x10ecf56bu),
    vec2<u32>(0xbcda3ac1u, 0x10c9714fu),
    vec2<u32>(0x6810a681u, 0x10a6810au),
    vec2<u32>(0x42108421u, 0x10842108u),
    vec2<u32>(0xf1a9fbe7u, 0x10624dd2u),
    vec2<u32>(0x41041041u, 0x10410410u),
    vec2<u32>(0x02040810u, 0x10204081u),
);
const SLIME_FX_EXP2_TBL: array<vec2<u32>, 64> = array<vec2<u32>, 64>(
    vec2<u32>(0x00000000u, 0x20000000u),
    vec2<u32>(0xef00c1ddu, 0x2059347cu),
    vec2<u32>(0x2b0ae876u, 0x20b361a6u),
    vec2<u32>(0xeb379012u, 0x210e8a30u),
    vec2<u32>(0xf3121ec5u, 0x216ab0d9u),
    vec2<u32>(0xa7a34404u, 0x21c7d865u),
    vec2<u32>(0x24b6a14au, 0x222603a0u),
    vec2<u32>(0x525bbf67u, 0x2285355du),
    vec2<u32>(0xfaa2f5bau, 0x22e57078u),
    vec2<u32>(0xdf96ea79u, 0x2346b7d6u),
    vec2<u32>(0xd17354f0u, 0x23a90e62u),
    vec2<u32>(0xc519ac77u, 0x240c7710u),
    vec2<u32>(0xeac470ceu, 0x2470f4dcu),
    vec2<u32>(0xc4f9ba4bu, 0x24d68acbu),
    vec2<u32>(0x3fbdc258u, 0x253d3beau),
    vec2<u32>(0xc8061680u, 0x25a50b4du),
    vec2<u32>(0x636e2a5cu, 0x260dfc14u),
    vec2<u32>(0xc82dfe99u, 0x26781164u),
    vec2<u32>(0x7553954eu, 0x26e34e6eu),
    vec2<u32>(0xcb3fedd4u, 0x274fb669u),
    vec2<u32>(0x2468446bu, 0x27bd4c98u),
    vec2<u32>(0xee5c53f1u, 0x282c1443u),
    vec2<u32>(0xc3125a06u, 0x289c10c0u),
    vec2<u32>(0x8279a028u, 0x290d456bu),
    vec2<u32>(0x6c544e3bu, 0x297fb5aau),
    vec2<u32>(0x3a594d5au, 0x29f364edu),
    vec2<u32>(0x3a9f03beu, 0x2a6856adu),
    vec2<u32>(0x6a4fb4ceu, 0x2ade8e6du),
    vec2<u32>(0x90a852b2u, 0x2b560fbau),
    vec2<u32>(0x5a4290ddu, 0x2bcede2bu),
    vec2<u32>(0x74ab0964u, 0x2c48fd60u),
    vec2<u32>(0xaa444922u, 0x2cc47104u),
    vec2<u32>(0xfe779921u, 0x2d413cccu),
    vec2<u32>(0xca345de4u, 0x2dbf6478u),
    vec2<u32>(0xd8bee7bau, 0x2e3eebd1u),
    vec2<u32>(0x84cf917fu, 0x2ebfd6acu),
    vec2<u32>(0xd6030db0u, 0x2f4228e7u),
    vec2<u32>(0x9e9cc421u, 0x2fc5e66du),
    vec2<u32>(0x999c2516u, 0x304b1332u),
    vec2<u32>(0x8925d902u, 0x30d1b336u),
    vec2<u32>(0x5541b6b7u, 0x3159ca84u),
    vec2<u32>(0x2aee6c57u, 0x31e35d32u),
    vec2<u32>(0x9b8bc9e9u, 0x326e6f61u),
    vec2<u32>(0xbc9c9f17u, 0x32fb053fu),
    vec2<u32>(0x47e12039u, 0x33892305u),
    vec2<u32>(0xbbcac965u, 0x3418ccf6u),
    vec2<u32>(0x7c4ab917u, 0x34aa0764u),
    vec2<u32>(0xf3fb7e88u, 0x353cd6aau),
    vec2<u32>(0xb5a75abdu, 0x35d13f32u),
    vec2<u32>(0x9e2bf5edu, 0x36674570u),
    vec2<u32>(0xf6bc8dd5u, 0x36feede5u),
    vec2<u32>(0x9783a449u, 0x37983d20u),
    vec2<u32>(0x0aa53844u, 0x383337bbu),
    vec2<u32>(0xafa29694u, 0x38cfe25cu),
    vec2<u32>(0xdf20d22au, 0x396e41b9u),
    vec2<u32>(0x0f12f71au, 0x3a0e5a94u),
    vec2<u32>(0xf7490e4cu, 0x3ab031b9u),
    vec2<u32>(0xb6650ae1u, 0x3b53cc07u),
    vec2<u32>(0xf736bd73u, 0x3bf92e66u),
    vec2<u32>(0x167fec4eu, 0x3ca05dcfu),
    vec2<u32>(0x4921b30bu, 0x3d495f45u),
    vec2<u32>(0xc2b44eeeu, 0x3df437dcu),
    vec2<u32>(0xdc8a80cfu, 0x3ea0ecb6u),
    vec2<u32>(0x3d21b05du, 0x3f4f8303u),
);
const SLIME_FX53_LN_TBL: array<vec2<u32>, 64> = array<vec2<u32>, 64>(
    vec2<u32>(0x00000000u, 0x00000000u),
    vec2<u32>(0xa2c3f010u, 0x00007f02u),
    vec2<u32>(0xd873c198u, 0x0000fc14u),
    vec2<u32>(0x8f632dd0u, 0x00017745u),
    vec2<u32>(0x0c01162au, 0x0001f0a3u),
    vec2<u32>(0xf2c37a3au, 0x0002683au),
    vec2<u32>(0x515cad69u, 0x0002de1au),
    vec2<u32>(0xa7495aacu, 0x0003524du),
    vec2<u32>(0xedc55e5du, 0x0003c4e0u),
    vec2<u32>(0x9f342396u, 0x000435dfu),
    vec2<u32>(0xbe07fd49u, 0x0004a554u),
    vec2<u32>(0xdb32df48u, 0x0005134au),
    vec2<u32>(0x1c29e4f5u, 0x00057fccu),
    vec2<u32>(0x40843642u, 0x0005eae2u),
    vec2<u32>(0xa73d15adu, 0x00065496u),
    vec2<u32>(0x53a02ffdu, 0x0006bcf2u),
    vec2<u32>(0xf1e6a688u, 0x000723fdu),
    vec2<u32>(0xdb8abcb9u, 0x000789c1u),
    vec2<u32>(0x1b578f8bu, 0x0007ee46u),
    vec2<u32>(0x7139c872u, 0x00085192u),
    vec2<u32>(0x55d5d307u, 0x0008b3aeu),
    vec2<u32>(0xfde7bcb3u, 0x000914a0u),
    vec2<u32>(0x5d708e98u, 0x00097471u),
    vec2<u32>(0x2ab4a2f5u, 0x0009d326u),
    vec2<u32>(0xe10e2f61u, 0x000a30c5u),
    vec2<u32>(0xc396fc17u, 0x000a8d56u),
    vec2<u32>(0xdfac04e5u, 0x000ae8deu),
    vec2<u32>(0x0f4d8a57u, 0x000b4364u),
    vec2<u32>(0xfb5de803u, 0x000b9cebu),
    vec2<u32>(0x1dc157e2u, 0x000bf57cu),
    vec2<u32>(0xc360a12du, 0x000c4d19u),
    vec2<u32>(0x0e108b7du, 0x000ca3cau),
    vec2<u32>(0xf65fcc26u, 0x000cf991u),
    vec2<u32>(0x4d4d0425u, 0x000d4e76u),
    vec2<u32>(0xbde647b1u, 0x000da27bu),
    vec2<u32>(0xced38dbeu, 0x000df5a6u),
    vec2<u32>(0xe3cd4d11u, 0x000e47fbu),
    vec2<u32>(0x3f0075ebu, 0x000e997fu),
    vec2<u32>(0x0260e250u, 0x000eea35u),
    vec2<u32>(0x30eb43c4u, 0x000f3a21u),
    vec2<u32>(0xafd78376u, 0x000f8947u),
    vec2<u32>(0x47bc798fu, 0x000fd7acu),
    vec2<u32>(0xa5a5d0ffu, 0x00102552u),
    vec2<u32>(0x5c1cdf40u, 0x0010723eu),
    vec2<u32>(0xe4252a83u, 0x0010be72u),
    vec2<u32>(0x9e2d4c97u, 0x001109f3u),
    vec2<u32>(0xd2f4d5eau, 0x001154c3u),
    vec2<u32>(0xb467c96fu, 0x00119ee6u),
    vec2<u32>(0x5e7040d0u, 0x0011e85fu),
    vec2<u32>(0xd7bebf43u, 0x00123130u),
    vec2<u32>(0x1289b11bu, 0x0012795eu),
    vec2<u32>(0xed448e8cu, 0x0012c0e9u),
    vec2<u32>(0x334f10beu, 0x001307d7u),
    vec2<u32>(0x9d9ce1d3u, 0x00134e28u),
    vec2<u32>(0xd3562a1au, 0x001393e0u),
    vec2<u32>(0x6a7156fbu, 0x0013d902u),
    vec2<u32>(0xe84672aeu, 0x00141d8fu),
    vec2<u32>(0xc21c5ec2u, 0x0014618bu),
    vec2<u32>(0x5db03ebbu, 0x0014a4f8u),
    vec2<u32>(0x11b75bb1u, 0x0014e7d8u),
    vec2<u32>(0x265bc5abu, 0x00152a2du),
    vec2<u32>(0xd5b3f399u, 0x00156bf9u),
    vec2<u32>(0x4c359f2du, 0x0015ad40u),
    vec2<u32>(0xa9241675u, 0x0015ee02u),
);
const SLIME_FX53_LOG2_TBL: array<vec2<u32>, 64> = array<vec2<u32>, 64>(
    vec2<u32>(0x00000000u, 0x00000000u),
    vec2<u32>(0xb42e1691u, 0x0000b73cu),
    vec2<u32>(0x3758efd8u, 0x00016badu),
    vec2<u32>(0x13f453f3u, 0x00021d67u),
    vec2<u32>(0xdf592263u, 0x0002cc7eu),
    vec2<u32>(0x4815b577u, 0x00037908u),
    vec2<u32>(0x23369e79u, 0x00042316u),
    vec2<u32>(0x789e2b87u, 0x0004cabau),
    vec2<u32>(0x8e7ef5a2u, 0x00057006u),
    vec2<u32>(0xf40bc0edu, 0x0006130au),
    vec2<u32>(0x8b6d3b25u, 0x0006b3d7u),
    vec2<u32>(0x930c965cu, 0x0007527bu),
    vec2<u32>(0xae409a03u, 0x0007ef05u),
    vec2<u32>(0xed6985bbu, 0x00088983u),
    vec2<u32>(0xd587039du, 0x00092203u),
    vec2<u32>(0x675266f6u, 0x0009b892u),
    vec2<u32>(0x25e68dc5u, 0x000a4d3cu),
    vec2<u32>(0x1cfdeb44u, 0x000ae00du),
    vec2<u32>(0xe6ce866fu, 0x000b7110u),
    vec2<u32>(0xb18b0e2au, 0x000c0052u),
    vec2<u32>(0x448f8b84u, 0x000c8dddu),
    vec2<u32>(0x053fb028u, 0x000d19bbu),
    vec2<u32>(0xfb9c4150u, 0x000da3f5u),
    vec2<u32>(0xd694adabu, 0x000e2c97u),
    vec2<u32>(0xf0197507u, 0x000eb3a9u),
    vec2<u32>(0x50f3aa69u, 0x000f3935u),
    vec2<u32>(0xb4658367u, 0x000fbd42u),
    vec2<u32>(0x8b97997fu, 0x00103fdau),
    vec2<u32>(0x00d63aa6u, 0x0010c105u),
    vec2<u32>(0xfaa1e544u, 0x001140c9u),
    vec2<u32>(0x1e95d00eu, 0x0011bf31u),
    vec2<u32>(0xd42727c8u, 0x00123c41u),
    vec2<u32>(0x473f7ad1u, 0x0012b803u),
    vec2<u32>(0x6ab49ca7u, 0x0013327cu),
    vec2<u32>(0xfaa02167u, 0x0013abb3u),
    vec2<u32>(0x7e986aa9u, 0x001423b0u),
    vec2<u32>(0x4bcd1b8bu, 0x00149a78u),
    vec2<u32>(0x8708a8f9u, 0x00151011u),
    vec2<u32>(0x26989d34u, 0x00158482u),
    vec2<u32>(0xf41e09afu, 0x0015f7cfu),
    vec2<u32>(0x8e4788ccu, 0x00166a00u),
    vec2<u32>(0x6a76194au, 0x0016db19u),
    vec2<u32>(0xd64e0754u, 0x00174b1fu),
    vec2<u32>(0xf93502e4u, 0x0017ba18u),
    vec2<u32>(0xd5be7073u, 0x00182809u),
    vec2<u32>(0x4b06ef8bu, 0x001894f7u),
    vec2<u32>(0x160002cdu, 0x001900e6u),
    vec2<u32>(0xd2acb5f6u, 0x00196bdau),
    vec2<u32>(0xfd5010b3u, 0x0019d5d9u),
    vec2<u32>(0xf38e181fu, 0x001a3ee7u),
    vec2<u32>(0xf58014d3u, 0x001aa708u),
    vec2<u32>(0x26bcc86cu, 0x001b0e41u),
    vec2<u32>(0x8f5532dau, 0x001b7494u),
    vec2<u32>(0x1cc67e6eu, 0x001bda07u),
    vec2<u32>(0xa2e1a055u, 0x001c3e9cu),
    vec2<u32>(0xdca93316u, 0x001ca258u),
    vec2<u32>(0x6d260896u, 0x001d053fu),
    vec2<u32>(0xe032ea0fu, 0x001d6753u),
    vec2<u32>(0xab3ff56cu, 0x001dc899u),
    vec2<u32>(0x2e0e0140u, 0x001e2914u),
    vec2<u32>(0xb3626a73u, 0x001e88c6u),
    vec2<u32>(0x71b3a950u, 0x001ee7b4u),
    vec2<u32>(0x8bcf0655u, 0x001f45e0u),
    vec2<u32>(0x1177c233u, 0x001fa34eu),
);
const SLIME_FX_ATAN_TBL: array<vec2<u32>, 9> = array<vec2<u32>, 9>(
    vec2<u32>(0x00000000u, 0x00000000u),
    vec2<u32>(0x5585edb9u, 0x03fab753u),
    vec2<u32>(0x4b203759u, 0x07d6dd7eu),
    vec2<u32>(0xf26f7847u, 0x0b7b0ca0u),
    vec2<u32>(0xb0dda7b4u, 0x0ed63382u),
    vec2<u32>(0xdefeb3f3u, 0x11e00babu),
    vec2<u32>(0x269ee125u, 0x14978fa3u),
    vec2<u32>(0x784633ceu, 0x1700a7c5u),
    vec2<u32>(0x442d1847u, 0x1921fb54u),
);

fn slime_fx_is_strict_normal(x: f32) -> bool {
    let er = bitcast<u32>(x) & 0x7f800000u;
    return er > 0x00800000u && er < 0x7f800000u;
}

fn slime_fx_add(a: vec2<u32>, b: vec2<u32>) -> vec2<u32> {
    let lo = a.x + b.x;
    return vec2<u32>(lo, a.y + b.y + select(0u, 1u, lo < a.x));
}

fn slime_fx_neg(a: vec2<u32>) -> vec2<u32> {
    let lo = ~a.x + 1u;
    return vec2<u32>(lo, ~a.y + select(0u, 1u, lo == 0u));
}

fn slime_fx_sub(a: vec2<u32>, b: vec2<u32>) -> vec2<u32> {
    return slime_fx_add(a, slime_fx_neg(b));
}

fn slime_fx_shr1_s(a: vec2<u32>) -> vec2<u32> {
    return vec2<u32>((a.x >> 1u) | (a.y << 31u), (a.y >> 1u) | (a.y & 0x80000000u));
}

fn slime_fx_shr_s(a: vec2<u32>, n: u32) -> vec2<u32> {
    let inv = 32u - n;
    let fill = select(0u, 0xffffffffu << inv, (a.y & 0x80000000u) != 0u);
    return vec2<u32>((a.x >> n) | (a.y << inv), (a.y >> n) | fill);
}

fn slime_fx_shl(a: vec2<u32>, n: u32) -> vec2<u32> {
    return vec2<u32>(a.x << n, (a.y << n) | (a.x >> (32u - n)));
}

// Unsigned Q2.61 * Q2.61 -> Q2.61 (truncated, skipping p00: error <= 8 * 2^-61 = 2^-58).
fn slime_fx_mul_pos(a: vec2<u32>, b: vec2<u32>) -> vec2<u32> {
    let p01 = slime_u32_mul_wide(a.x, b.y);
    let p10 = slime_u32_mul_wide(a.y, b.x);
    let p11 = slime_u32_mul_wide(a.y, b.y);
    let w1 = p01.x + p10.x;
    let c1 = select(0u, 1u, w1 < p01.x);
    let h0 = p01.y + p10.y;
    let c2a = select(0u, 1u, h0 < p01.y);
    let h1 = h0 + p11.x;
    let c2b = c2a + select(0u, 1u, h1 < h0);
    let w2 = h1 + c1;
    let c2 = c2b + select(0u, 1u, w2 < h1);
    let w3 = p11.y + c2;
    return vec2<u32>((w1 >> 29u) | (w2 << 3u), (w2 >> 29u) | (w3 << 3u));
}

fn slime_fx_mul(a: vec2<u32>, b: vec2<u32>) -> vec2<u32> {
    let sa = (a.y & 0x80000000u) != 0u;
    let sb = (b.y & 0x80000000u) != 0u;
    let am = select(a, slime_fx_neg(a), sa);
    let bm = select(b, slime_fx_neg(b), sb);
    let r = slime_fx_mul_pos(am, bm);
    return select(r, slime_fx_neg(r), sa != sb);
}

fn slime_fx_mul_u32(a: vec2<u32>, k: u32) -> vec2<u32> {
    let p0 = slime_u32_mul_wide(a.x, k);
    let p1 = slime_u32_mul_wide(a.y, k);
    return vec2<u32>(p0.x, p0.y + p1.x);
}

// Convert finite f32 to signed Q.(frac_bits) (returns (0, 0) if |x| == 0 or < 2^(-frac_bits-1)).
// Caller guarantees |x| fits in (63 - frac_bits) integer bits.
fn slime_fx_from_f32(x: f32, frac_bits: i32) -> vec2<u32> {
    let b = bitcast<u32>(x);
    let mag = b & 0x7fffffffu;
    if (mag == 0u) { return vec2<u32>(0u, 0u); }
    let e = i32((mag >> 23u) & 0xffu) - 127;
    if (e == -127) { return vec2<u32>(0u, 0u); }
    let m = (mag & 0x7fffffu) | 0x800000u;
    let sh = e + frac_bits - 23;
    var r = vec2<u32>(0u, 0u);
    if (sh < -23) {
        return r;
    } else if (sh < 0) {
        r = vec2<u32>(m >> u32(-sh), 0u);
    } else if (sh < 32) {
        let su = u32(sh);
        r = vec2<u32>(m << su, select(0u, m >> (32u - su), su > 0u));
    } else {
        r = vec2<u32>(0u, m << u32(sh - 32));
    }
    return select(r, slime_fx_neg(r), (b & 0x80000000u) != 0u);
}

// Exact RN-even packing of unsigned 64-bit `mag * 2^(extra_exp - frac_bits)` to f32 bits.
fn slime_fx_to_f32_rn(mag: vec2<u32>, frac_bits: i32, extra_exp: i32) -> u32 {
    if ((mag.x | mag.y) == 0u) { return 0u; }
    let msb = select(31 - i32(countLeadingZeros(mag.x)), 63 - i32(countLeadingZeros(mag.y)), mag.y != 0u);
    let e = msb - frac_bits + extra_exp;
    if (e > 127) { return 0x7f800000u; }
    if (e < -150) { return 0u; }
    let sh = msb - 23 + max(-126 - e, 0);
    var sig = 0u;
    if (sh <= 0) {
        sig = mag.x << u32(-sh);
    } else if (sh < 32) {
        let su = u32(sh);
        sig = (mag.x >> su) | (mag.y << (32u - su));
        let rem = mag.x & ((1u << su) - 1u);
        let half = 1u << (su - 1u);
        if (rem > half || (rem == half && (sig & 1u) != 0u)) { sig += 1u; }
    } else if (sh < 64) {
        let su = u32(sh - 32);
        sig = mag.y >> su;
        let rem_hi = mag.y & select(0u, (1u << su) - 1u, su > 0u);
        let half_hi = select(0u, 1u << (su - 1u), su > 0u);
        let half_lo = select(0x80000000u, 0u, su > 0u);
        let gt = rem_hi > half_hi || (rem_hi == half_hi && mag.x > half_lo);
        let eq = rem_hi == half_hi && mag.x == half_lo;
        if (gt || (eq && (sig & 1u) != 0u)) { sig += 1u; }
    } else {
        return select(0u, 1u, sh == 64 && (mag.y > 0x80000000u || mag.x != 0u));
    }
    if (e < -126 && sig < 0x800000u) {
        return sig;
    }
    var out_e = max(e, -126);
    if (sig == 0x1000000u) {
        sig >>= 1u;
        out_e += 1;
    }
    if (out_e > 127) { return 0x7f800000u; }
    return (u32(out_e + 127) << 23u) | (sig & 0x7fffffu);
}

// Certified RN-even conversion of [val - err, val + err] * 2^(extra_exp - frac_bits).
// Returns vec2<u32>(f32_bits, ok).
fn slime_fx_ziv_rn(val: vec2<u32>, err: u32, frac_bits: i32, extra_exp: i32) -> vec2<u32> {
    let neg = (val.y & 0x80000000u) != 0u;
    let mag = select(val, slime_fx_neg(val), neg);
    if (mag.y == 0u && mag.x <= err) { return vec2<u32>(0u, 0u); }
    let lo = slime_fx_add(mag, slime_fx_neg(vec2<u32>(err, 0u)));
    let hi = slime_fx_add(mag, vec2<u32>(err, 0u));
    if ((hi.y & 0x80000000u) != 0u) { return vec2<u32>(0u, 0u); }
    let blo = slime_fx_to_f32_rn(lo, frac_bits, extra_exp);
    let bhi = slime_fx_to_f32_rn(hi, frac_bits, extra_exp);
    if (blo == bhi) {
        return vec2<u32>(blo | select(0u, 0x80000000u, neg), 1u);
    }
    return vec2<u32>(0u, 0u);
}

// Pure-u32 96-bit Cody-Waite subtraction: x - j * (c_u96 / 2^93) in Q2.61.
// Precondition: 2^-5 <= |x| < 2^24 and j has the same sign as x (|j| < 2^25).
// Returns vec3<u32>(r.x, r.y, ok) guaranteeing |r_err| <= 2^-60.
fn slime_fx_cw_sub(x_bits: u32, j: i32, c_u96: vec3<u32>) -> vec3<u32> {
    let neg_x = (x_bits & 0x80000000u) != 0u;
    let mag = x_bits & 0x7fffffffu;
    let e = i32((mag >> 23u) & 0xffu) - 127;
    let m = (mag & 0x7fffffu) | 0x800000u;
    let s = u32(e + 6); // in [1, 29]
    let x1 = m << s;
    let x2 = m >> (32u - s);
    let jm = u32(select(j, -j, j < 0));
    let p0 = slime_u32_mul_wide(jm, c_u96.x);
    let p1 = slime_u32_mul_wide(jm, c_u96.y);
    let p2 = slime_u32_mul_wide(jm, c_u96.z);
    let q0 = p0.y + p1.x;
    let c0 = select(0u, 1u, q0 < p0.y);
    let t1 = p1.y + p2.x;
    let c1a = select(0u, 1u, t1 < p1.y);
    let q1 = t1 + c0;
    let c1 = c1a + select(0u, 1u, q1 < t1);
    let q2 = p2.y + c1;
    // Compare (x2:x1:0) vs (q2:q1:q0).
    let x_ge = x2 > q2 || (x2 == q2 && (x1 > q1 || (x1 == q1 && q0 == 0u)));
    var r0 = 0u;
    var r1 = 0u;
    var r2 = 0u;
    if (x_ge) {
        r0 = 0u - q0;
        let br0 = select(0u, 1u, q0 != 0u);
        let t = x1 - q1;
        let br1 = select(0u, 1u, x1 < q1) + select(0u, 1u, t < br0);
        r1 = t - br0;
        r2 = x2 - q2 - br1;
    } else {
        r0 = q0;
        let br0 = select(0u, 1u, q1 < x1);
        r1 = q1 - x1;
        r2 = q2 - x2 - br0;
    }
    if (r2 != 0u || r1 >= 0x40000000u) {
        return vec3<u32>(0u, 0u, 0u);
    }
    var r = vec2<u32>(r0, r1);
    if (neg_x != (!x_ge)) {
        r = slime_fx_neg(r);
    }
    return vec3<u32>(r.x, r.y, 1u);
}

// Self-certified Q2.61 division a / b for |a| < |b| and 0.25 <= |b| < 4.0.
// Seed f32 `1.0 / b` is strictly untrusted; residual check guarantees |a - b*q| <= max_err.
fn slime_fx_div_checked(a: vec2<u32>, b: vec2<u32>, max_err: u32) -> vec3<u32> {
    let sa = (a.y & 0x80000000u) != 0u;
    let sb = (b.y & 0x80000000u) != 0u;
    var an = select(a, slime_fx_neg(a), sa);
    var bn = select(b, slime_fx_neg(b), sb);
    if (bn.y < 0x00200000u || bn.y >= 0x80000000u) { return vec3<u32>(0u, 0u, 0u); }
    if (an.y > bn.y || (an.y == bn.y && an.x >= bn.x)) { return vec3<u32>(0u, 0u, 0u); }
    if (bn.y < 0x10000000u) {
        let sh = countLeadingZeros(bn.y) - 2u;
        an = slime_fx_shl(an, sh);
        bn = slime_fx_shl(bn, sh);
    }
    let r0_f = 1.0 / (f32(bn.y) * 0x1p-29f);
    var r = slime_fx_from_f32(r0_f, 61);
    if ((r.y & 0x80000000u) != 0u || (r.x | r.y) == 0u) { return vec3<u32>(0u, 0u, 0u); }
    // 2 Newton iterations: r = r + r * (1 - bn * r) (~60-bit precision).
    var e = slime_fx_sub(SLIME_FX_ONE, slime_fx_mul_pos(bn, r));
    r = slime_fx_add(r, slime_fx_mul(r, e));
    e = slime_fx_sub(SLIME_FX_ONE, slime_fx_mul_pos(bn, r));
    r = slime_fx_add(r, slime_fx_mul(r, e));
    let q = slime_fx_mul_pos(an, r);
    if ((q.y & 0x80000000u) != 0u) { return vec3<u32>(0u, 0u, 0u); }
    let res = slime_fx_sub(an, slime_fx_mul_pos(bn, q));
    let rmag = select(res, slime_fx_neg(res), (res.y & 0x80000000u) != 0u);
    if (rmag.y == 0u && rmag.x <= max_err) {
        let qs = select(q, slime_fx_neg(q), sa != sb);
        return vec3<u32>(qs.x, qs.y, 1u);
    }
    return vec3<u32>(0u, 0u, 0u);
}

// Self-certified Q2.61 sqrt(a) for 0.125 <= a < 4.0 (residual |a - s^2| <= 2^-52).
fn slime_fx_sqrt_checked(a: vec2<u32>) -> vec3<u32> {
    if (a.y < 0x04000000u || a.y >= 0x80000000u) { return vec3<u32>(0u, 0u, 0u); }
    let y0_f = inverseSqrt(f32(a.y) * 0x1p-29f);
    var y = slime_fx_from_f32(y0_f, 61);
    if ((y.y & 0x80000000u) != 0u || (y.x | y.y) == 0u) { return vec3<u32>(0u, 0u, 0u); }
    var ay = slime_fx_mul_pos(a, y);
    var e = slime_fx_sub(SLIME_FX_ONE, slime_fx_mul_pos(ay, y));
    y = slime_fx_add(y, slime_fx_mul(y, slime_fx_shr1_s(e)));
    ay = slime_fx_mul_pos(a, y);
    e = slime_fx_sub(SLIME_FX_ONE, slime_fx_mul_pos(ay, y));
    y = slime_fx_add(y, slime_fx_mul(y, slime_fx_shr1_s(e)));
    let s = slime_fx_mul_pos(a, y);
    if ((s.y & 0x80000000u) != 0u) { return vec3<u32>(0u, 0u, 0u); }
    let res = slime_fx_sub(a, slime_fx_mul_pos(s, s));
    let rmag = select(res, slime_fx_neg(res), (res.y & 0x80000000u) != 0u);
    if (rmag.y == 0u && rmag.x <= 0x200u) {
        return vec3<u32>(s.x, s.y, 1u);
    }
    return vec3<u32>(0u, 0u, 0u);
}

// 2^(idx/64) * exp(u) in Q2.61 for |u| <= ln(2)/128 = 0.00542; u^7/7! < 0.1 ULP.
fn slime_fx_exp_poly_u(u: vec2<u32>, idx: u32) -> vec2<u32> {
    var p = slime_fx_add(SLIME_FX_EXP_C5, slime_fx_mul(u, SLIME_FX_EXP_C6));
    p = slime_fx_add(SLIME_FX_EXP_C4, slime_fx_mul(u, p));
    p = slime_fx_add(SLIME_FX_EXP_C3, slime_fx_mul(u, p));
    p = slime_fx_add(SLIME_FX_EXP_C2, slime_fx_mul(u, p));
    let um = select(u, slime_fx_neg(u), (u.y & 0x80000000u) != 0u);
    let u2 = slime_fx_mul_pos(um, um);
    let poly = slime_fx_add(slime_fx_add(SLIME_FX_ONE, u), slime_fx_mul_pos(u2, p));
    return slime_fx_mul_pos(SLIME_FX_EXP2_TBL[idx], poly);
}

// Exact unsigned (a * k) >> 3 in Q2.61 for small k in 0..8 (zero truncation loss).
fn slime_fx_mul_u32_shr3(a: vec2<u32>, k: u32) -> vec2<u32> {
    let p0 = slime_u32_mul_wide(a.x, k);
    let p1 = slime_u32_mul_wide(a.y, k);
    let mid = p0.y + p1.x;
    let hi = p1.y + select(0u, 1u, mid < p0.y);
    return vec2<u32>((p0.x >> 3u) | (mid << 29u), (mid >> 3u) | (hi << 29u));
}

// Division-free Q2.61 ln(m / c) for m = 1 + frac / 2^23, idx = round(frac / 2^17) in 0..=64.
// For idx == 64, evaluates ln((m/2) / 1.0) so caller increments exponent e by 1 and uses table[0].
fn slime_fx_ln_m_frac(frac: u32, idx: u32) -> vec2<u32> {
    var q = vec2<u32>(0u, 0u);
    if (idx == 64u) {
        let diff = i32(frac) - 0x800000;
        let mag = u32(-diff);
        q = slime_fx_neg(vec2<u32>(0u, mag << 5u));
    } else {
        let diff = i32(frac) - i32(idx << 17u);
        if (diff == 0) { return vec2<u32>(0u, 0u); }
        let neg = diff < 0;
        let du = u32(select(diff, -diff, neg));
        let inv = SLIME_FX_INV_C[idx];
        let p0 = slime_u32_mul_wide(inv.x, du);
        let p1 = slime_u32_mul_wide(inv.y, du);
        let mid = p0.y + p1.x;
        let hi = p1.y + select(0u, 1u, mid < p0.y);
        let qp = vec2<u32>((p0.x >> 23u) | (mid << 9u), (mid >> 23u) | (hi << 9u));
        q = select(qp, slime_fx_neg(qp), neg);
    }
    var p = slime_fx_add(SLIME_FX_INV_7, slime_fx_mul(q, SLIME_FX_LN_C8));
    p = slime_fx_add(SLIME_FX_LN_C6, slime_fx_mul(q, p));
    p = slime_fx_add(SLIME_FX_INV_5, slime_fx_mul(q, p));
    p = slime_fx_add(SLIME_FX_LN_C4, slime_fx_mul(q, p));
    p = slime_fx_add(SLIME_FX_INV_3, slime_fx_mul(q, p));
    p = slime_fx_add(SLIME_FX_LN_C2, slime_fx_mul(q, p));
    return slime_fx_mul(q, slime_fx_add(SLIME_FX_ONE, slime_fx_mul(q, p)));
}

// Compute ln(m) in Q2.61 for m in [1, 2), |m - c| <= 1/128. Returns (lnm.x, lnm.y, ok).
// Kept for slime_exact_pow so k30_pow does not pull SLIME_FX_INV_C atop LOG2_TBL + EXP2_TBL.
fn slime_fx_ln_m(m_in: f32, idx: u32) -> vec3<u32> {
    let m_fx = slime_fx_from_f32(m_in, 61);
    let c_fx = vec2<u32>(0u, 0x20000000u + (idx << 23u));
    let num = slime_fx_sub(m_fx, c_fx);
    if ((num.x | num.y) == 0u) { return vec3<u32>(0u, 0u, 1u); }
    let den = slime_fx_add(m_fx, c_fx);
    let t = slime_fx_div_checked(num, den, 0x100u);
    if (t.z == 0u) { return vec3<u32>(0u, 0u, 0u); }
    let tv = vec2<u32>(t.x, t.y);
    let tm = select(tv, slime_fx_neg(tv), (tv.y & 0x80000000u) != 0u);
    let t2 = slime_fx_mul_pos(tm, tm);
    let p = slime_fx_add(SLIME_FX_INV_3, slime_fx_mul_pos(t2, SLIME_FX_INV_5));
    let series = slime_fx_add(SLIME_FX_ONE, slime_fx_mul_pos(t2, p));
    let lnm = slime_fx_shl(slime_fx_mul(tv, series), 1u);
    return vec3<u32>(lnm.x, lnm.y, 1u);
}

// Compute log2(x) in Q10.53 for positive normal x using slime_fx_ln_m (avoids SLIME_FX_INV_C).
fn slime_fx_log2_val_pow(x: f32) -> vec3<u32> {
    let bx = bitcast<u32>(x);
    let ea = bx & 0x7f800000u;
    if ((bx & 0x80000000u) != 0u || ea == 0u || ea == 0x7f800000u) {
        return vec3<u32>(0u, 0u, 0u);
    }
    var e = i32(ea >> 23u) - 127;
    var m = bitcast<f32>((bx & 0x007fffffu) | 0x3f800000u);
    var idx = ((bx & 0x007fffffu) + 0x00010000u) >> 17u;
    if (idx == 64u) {
        m = bitcast<f32>(bitcast<u32>(m) - 0x00800000u);
        e += 1;
        idx = 0u;
    }
    let lm = slime_fx_ln_m(m, idx);
    if (lm.z == 0u) { return vec3<u32>(0u, 0u, 0u); }
    let frac = slime_fx_mul(vec2<u32>(lm.x, lm.y), SLIME_FX_INV_LN2);
    let lv = slime_fx_add(
        vec2<u32>(0u, u32(e) << 21u),
        slime_fx_add(SLIME_FX53_LOG2_TBL[idx], slime_fx_shr_s(frac, 8u)),
    );
    return vec3<u32>(lv.x, lv.y, 1u);
}

// Compute log2(x) in Q10.53 for positive normal x. Returns (lv.x, lv.y, ok).
fn slime_fx_log2_val(x: f32) -> vec3<u32> {
    let bx = bitcast<u32>(x);
    let ea = bx & 0x7f800000u;
    if ((bx & 0x80000000u) != 0u || ea == 0u || ea == 0x7f800000u) {
        return vec3<u32>(0u, 0u, 0u);
    }
    let frac = bx & 0x007fffffu;
    let idx = (frac + 0x00010000u) >> 17u;
    let wrap = idx == 64u;
    let e = i32(ea >> 23u) - 127 + select(0, 1, wrap);
    let tbl_idx = select(idx, 0u, wrap);
    let lm = slime_fx_ln_m_frac(frac, idx);
    let fr = slime_fx_mul(lm, SLIME_FX_INV_LN2);
    let lv = slime_fx_add(
        vec2<u32>(0u, u32(e) << 21u),
        slime_fx_add(SLIME_FX53_LOG2_TBL[tbl_idx], slime_fx_shr_s(fr, 8u)),
    );
    return vec3<u32>(lv.x, lv.y, 1u);
}

// Compute (sin(|r|), cos(|r|)) simultaneously in Q2.61 using 33-entry pi/128 table (|u| <= pi/256).
// Zero warp divergence between sin/cos quadrants; error < 2^-53 (0x100u).
fn slime_fx_sincos_mag(r: vec2<u32>) -> vec4<u32> {
    let idx = min(u32(round(f32(r.y) * 7.5890991e-8)), 32u);
    let c = slime_fx_mul_u32(SLIME_FX_PI128, idx);
    let u = slime_fx_sub(r, c);
    let um = select(u, slime_fx_neg(u), (u.y & 0x80000000u) != 0u);
    let u2 = slime_fx_mul_pos(um, um);
    // sin(u) = u * (1 + u^2*(C3 + u^2*C5)), err < 20 ULP in Q2.61.
    let ps = slime_fx_add(SLIME_FX_SIN_C3, slime_fx_mul(u2, SLIME_FX_SIN_C5));
    let su = slime_fx_mul(u, slime_fx_add(SLIME_FX_ONE, slime_fx_mul(u2, ps)));
    // cos(u) = 1 + u^2*(C2 + u^2*(C4 + u^2*C6)), err < 1 ULP in Q2.61.
    var pc = slime_fx_add(SLIME_FX_COS_C4, slime_fx_mul(u2, SLIME_FX_COS_C6));
    pc = slime_fx_add(SLIME_FX_COS_C2, slime_fx_mul(u2, pc));
    let cu = slime_fx_add(SLIME_FX_ONE, slime_fx_mul(u2, pc));
    let si = SLIME_FX_SIN_TBL[idx];
    let ci = SLIME_FX_COS_TBL[idx];
    let sv = slime_fx_add(slime_fx_mul(si, cu), slime_fx_mul(ci, su));
    let cv = slime_fx_sub(slime_fx_mul(ci, cu), slime_fx_mul(si, su));
    return vec4<u32>(sv.x, sv.y, cv.x, cv.y);
}

fn slime_fx_reduce_pio2(x: f32) -> vec4<u32> {
    let bx = bitcast<u32>(x);
    let mag = bx & 0x7fffffffu;
    if (mag <= 0x3f490fdbu) {
        let r = slime_fx_from_f32(x, 61);
        return vec4<u32>(r.x, r.y, 0u, 1u);
    }
    if (mag >= 0x4b800000u) {
        return vec4<u32>(0u, 0u, 0u, 0u);
    }
    let j = i32(round(x * SLIME_FX_TWO_OVER_PI_F));
    let cw = slime_fx_cw_sub(bx, j, SLIME_FX_PI2_U96);
    if (cw.z == 0u) { return vec4<u32>(0u, 0u, 0u, 0u); }
    var r = vec2<u32>(cw.x, cw.y);
    var jq = u32(j);
    var rmag = select(r, slime_fx_neg(r), (r.y & 0x80000000u) != 0u);
    if (rmag.y > 0x19999999u) {
        let r_neg = (r.y & 0x80000000u) != 0u;
        r = select(slime_fx_sub(r, SLIME_FX_PI2), slime_fx_add(r, SLIME_FX_PI2), r_neg);
        jq = select(jq + 1u, jq - 1u, r_neg);
        rmag = select(r, slime_fx_neg(r), (r.y & 0x80000000u) != 0u);
    }
    if (rmag.y <= 0x19999999u) {
        return vec4<u32>(r.x, r.y, jq & 3u, 1u);
    }
    return vec4<u32>(0u, 0u, 0u, 0u);
}

// Single-division Q2.61 atan(num / den) for 0 <= num <= den, 1 <= den < 2.
// Uses atan(num/den) = atan(c) + atan((num - c*den) / (den + c*num)) with c = idx/8.
// Eliminates the redundant pre-division in atan(|x| > 1) and atan2(y, x). Returns (v.x, v.y, ok).
fn slime_fx_atan_ratio(num: vec2<u32>, den: vec2<u32>) -> vec3<u32> {
    let idx = min(u32(round(8.0 * (f32(num.y) / f32(den.y)))), 8u);
    var r_num = num;
    var r_den = den;
    if (idx > 0u) {
        r_num = slime_fx_sub(num, slime_fx_mul_u32_shr3(den, idx));
        r_den = slime_fx_add(den, slime_fx_mul_u32_shr3(num, idx));
    }
    if ((r_num.x | r_num.y) == 0u) {
        let tv = SLIME_FX_ATAN_TBL[idx];
        return vec3<u32>(tv.x, tv.y, 1u);
    }
    let rmag = select(r_num, slime_fx_neg(r_num), (r_num.y & 0x80000000u) != 0u);
    if (r_den.y < 0x10000000u || r_den.y >= 0x80000000u || rmag.y > (r_den.y >> 4u) + 1u) {
        return vec3<u32>(0u, 0u, 0u);
    }
    var t = r_num;
    if (!(idx == 0u && den.y == 0x20000000u && den.x == 0u)) {
        let d = slime_fx_div_checked(r_num, r_den, 0x100u);
        if (d.z == 0u) { return vec3<u32>(0u, 0u, 0u); }
        t = vec2<u32>(d.x, d.y);
    }
    let tm = select(t, slime_fx_neg(t), (t.y & 0x80000000u) != 0u);
    let z = slime_fx_mul_pos(tm, tm);
    var p = slime_fx_sub(SLIME_FX_INV_11, slime_fx_mul_pos(z, SLIME_FX_INV_13));
    p = slime_fx_sub(SLIME_FX_INV_9, slime_fx_mul_pos(z, p));
    p = slime_fx_sub(SLIME_FX_INV_7, slime_fx_mul_pos(z, p));
    p = slime_fx_sub(SLIME_FX_INV_5, slime_fx_mul_pos(z, p));
    p = slime_fx_sub(SLIME_FX_INV_3, slime_fx_mul_pos(z, p));
    let poly = slime_fx_sub(SLIME_FX_ONE, slime_fx_mul_pos(z, p));
    let v = slime_fx_add(SLIME_FX_ATAN_TBL[idx], slime_fx_mul(t, poly));
    return vec3<u32>(v.x, v.y, 1u);
}

// --- Public correctly-rounded binary32 transcendental helpers ---

fn slime_exact_exp(x: f32) -> f32 {
    let bx = bitcast<u32>(x);
    if ((bx & 0x7f800000u) == 0x7f800000u) {
        if ((bx & 0x7fffffu) != 0u) { return slime_tr_f32_from_bits(0x7fc00000u); }
        return select(0.0, slime_tr_f32_from_bits(0x7f800000u), (bx & 0x80000000u) == 0u);
    }
    if ((bx & 0x7fffffffu) == 0u) { return 1.0; }
    if (bx < 0x80000000u && bx >= 0x42b17218u) { return slime_tr_f32_from_bits(0x7f800000u); }
    if (bx >= 0xc2cff1b5u) { return 0.0; }
    let mag = bx & 0x7fffffffu;
    if (mag < 0x33000000u) { return 1.0; }
    if (x > -104.0 && x < 89.0) {
        var u = vec2<u32>(0u, 0u);
        var idx = 0u;
        var k = 0;
        var ok = true;
        if (mag < 0x3d000000u) {
            u = slime_fx_from_f32(x, 61);
        } else {
            let j = i32(round(x * SLIME_FX_64_OVER_LN2_F));
            idx = u32(j & 63);
            k = (j - i32(idx)) / 64;
            let cw = slime_fx_cw_sub(bx, j, SLIME_FX_LN2_64_U96);
            ok = cw.z != 0u;
            u = vec2<u32>(cw.x, cw.y);
            let umag = select(u, slime_fx_neg(u), (u.y & 0x80000000u) != 0u);
            ok = ok && (umag.y <= 0x002d0000u);
        }
        if (ok) {
            let y = slime_fx_exp_poly_u(u, idx);
            let out = slime_fx_ziv_rn(y, 0x100u, 61, k);
            if (out.y != 0u) { return bitcast<f32>(out.x); }
        }
    }
    let xd = slime_f32_to_f64(x);
    let kf = slime_f64_mul(xd, SLIME_F64_INV_LN2_HI);
    let k = slime_f64_to_i32_round(kf);
    let kd = slime_i32_to_f64(k);
    let r = slime_f64_sub(slime_f64_sub(xd, slime_f64_mul(kd, SLIME_F64_LN2_HI)), slime_f64_mul(kd, SLIME_F64_LN2_LO));
    let p = slime_f64_exp_poly(r);
    return slime_f64_to_f32_rn(slime_f64_scale2(p, k));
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
    let mag = bx & 0x7fffffffu;
    if (mag < 0x33000000u) { return 1.0; }
    if (x > -150.0 && x < 128.0) {
        // Exact pure-u32 split x * 64 = j + r*64 (|r| <= 1/128).
        let j = i32(round(x * 64.0));
        let idx = u32(j & 63);
        let k = (j - i32(idx)) / 64;
        let x_q53 = slime_fx_from_f32(x, 53);
        let j_q53 = vec2<u32>(0u, u32(j) << 15u);
        let r_q53 = slime_fx_sub(x_q53, j_q53);
        let rm_q53 = select(r_q53, slime_fx_neg(r_q53), (r_q53.y & 0x80000000u) != 0u);
        if (rm_q53.y <= 0x00004000u) {
            let r_q61 = slime_fx_shl(r_q53, 8u);
            let u = slime_fx_mul(r_q61, SLIME_FX_LN2);
            let y = slime_fx_exp_poly_u(u, idx);
            let out = slime_fx_ziv_rn(y, 0x100u, 61, k);
            if (out.y != 0u) { return bitcast<f32>(out.x); }
        }
    }
    let xd = slime_f32_to_f64(x);
    let k = slime_f64_to_i32_round(xd);
    let fr = slime_f64_sub(xd, slime_i32_to_f64(k));
    let r = slime_f64_add(slime_f64_mul(fr, SLIME_F64_LN2_HI), slime_f64_mul(fr, SLIME_F64_LN2_LO));
    return slime_f64_to_f32_rn(slime_f64_scale2(slime_f64_exp_poly(r), k));
}

fn slime_exact_log(x: f32) -> f32 {
    let bx = bitcast<u32>(x);
    if ((bx & 0x7fffffffu) == 0u) { return slime_tr_f32_from_bits(0xff800000u); }
    if ((bx & 0x80000000u) != 0u) { return slime_tr_f32_from_bits(0x7fc00000u); }
    if (bx == 0x7f800000u) { return x; }
    if (bx > 0x7f800000u) { return slime_tr_f32_from_bits(0x7fc00000u); }
    if (bx == 0x3f800000u) { return 0.0; }
    let ea = bx & 0x7f800000u;
    if (ea != 0u) {
        let frac = bx & 0x007fffffu;
        let idx = (frac + 0x00010000u) >> 17u;
        let wrap = idx == 64u;
        let e = i32(ea >> 23u) - 127 + select(0, 1, wrap);
        let tbl_idx = select(idx, 0u, wrap);
        let lm = slime_fx_ln_m_frac(frac, idx);
        let em = u32(select(e, -e, e < 0));
        let ed0 = slime_fx_mul_u32(SLIME_FX53_LN2, em);
        let ed = select(ed0, slime_fx_neg(ed0), e < 0);
        let y = slime_fx_add(ed, slime_fx_add(SLIME_FX53_LN_TBL[tbl_idx], slime_fx_shr_s(lm, 8u)));
        let out = slime_fx_ziv_rn(y, 0x400u, 53, 0);
        if (out.y != 0u) { return bitcast<f32>(out.x); }
    }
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
    let ea = bx & 0x7f800000u;
    if ((bx & 0x007fffffu) == 0u && ea != 0u) {
        return f32(i32(ea >> 23u) - 127);
    }
    if (ea != 0u) {
        let lv = slime_fx_log2_val(x);
        if (lv.z != 0u) {
            let out = slime_fx_ziv_rn(vec2<u32>(lv.x, lv.y), 0x400u, 53, 0);
            if (out.y != 0u) { return bitcast<f32>(out.x); }
        }
    }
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
    if (mag < 0x39000000u) { return x; }
    let cw = slime_fx_reduce_pio2(x);
    if (cw.w != 0u) {
        let r = vec2<u32>(cw.x, cw.y);
        let rneg = (r.y & 0x80000000u) != 0u;
        let rm = select(r, slime_fx_neg(r), rneg);
        let sc = slime_fx_sincos_mag(rm);
        let sv0 = vec2<u32>(sc.x, sc.y);
        let sv = select(sv0, slime_fx_neg(sv0), rneg);
        let cv = vec2<u32>(sc.z, sc.w);
        let q = cw.z;
        let y0 = select(cv, sv, (q & 1u) == 0u);
        let y = select(y0, slime_fx_neg(y0), (q & 2u) != 0u);
        let out = slime_fx_ziv_rn(y, 0x400u, 61, 0);
        if (out.y != 0u) { return bitcast<f32>(out.x); }
    }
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
    if (mag < 0x39000000u) { return 1.0; }
    let cw = slime_fx_reduce_pio2(x);
    if (cw.w != 0u) {
        let r = vec2<u32>(cw.x, cw.y);
        let rneg = (r.y & 0x80000000u) != 0u;
        let rm = select(r, slime_fx_neg(r), rneg);
        let sc = slime_fx_sincos_mag(rm);
        let sv0 = vec2<u32>(sc.x, sc.y);
        let sv = select(sv0, slime_fx_neg(sv0), rneg);
        let cv = vec2<u32>(sc.z, sc.w);
        let q = (cw.z + 1u) & 3u;
        let y0 = select(cv, sv, (q & 1u) == 0u);
        let y = select(y0, slime_fx_neg(y0), (q & 2u) != 0u);
        let out = slime_fx_ziv_rn(y, 0x400u, 61, 0);
        if (out.y != 0u) { return bitcast<f32>(out.x); }
    }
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
    if (mag < 0x39000000u) { return x; }
    let cw = slime_fx_reduce_pio2(x);
    if (cw.w != 0u) {
        let r = vec2<u32>(cw.x, cw.y);
        let rneg = (r.y & 0x80000000u) != 0u;
        let rm = select(r, slime_fx_neg(r), rneg);
        let sc = slime_fx_sincos_mag(rm);
        let sv0 = vec2<u32>(sc.x, sc.y);
        let s_val = select(sv0, slime_fx_neg(sv0), rneg);
        let c_val = vec2<u32>(sc.z, sc.w);
        let q = cw.z;
        let num = select(slime_fx_neg(c_val), s_val, (q & 1u) == 0u);
        let den = select(s_val, c_val, (q & 1u) == 0u);
        let nm = select(num, slime_fx_neg(num), (num.y & 0x80000000u) != 0u);
        let dm = select(den, slime_fx_neg(den), (den.y & 0x80000000u) != 0u);
        if (dm.y >= 0x00002000u && (nm.x | nm.y) != 0u) {
            let l_sh = max(0, i32(countLeadingZeros(dm.y)) - 2);
            var den_s = den;
            if (l_sh > 0) { den_s = slime_fx_shl(den, u32(l_sh)); }
            let msb_n = select(31 - i32(countLeadingZeros(nm.x)), 63 - i32(countLeadingZeros(nm.y)), nm.y != 0u);
            let msb_d = 63 - i32(countLeadingZeros(dm.y));
            let extra_exp = max(0, msb_n - msb_d + 1);
            let net = l_sh - extra_exp;
            if (net > -32 && net < 32) {
                var num_s = num;
                if (net > 0) { num_s = slime_fx_shl(num, u32(net)); }
                else if (net < 0) { num_s = slime_fx_shr_s(num, u32(-net)); }
                let d = slime_fx_div_checked(num_s, den_s, 0x200u);
                if (d.z != 0u) {
                    let err = (0x180u << u32(l_sh)) + 0x400u;
                    let out = slime_fx_ziv_rn(vec2<u32>(d.x, d.y), err, 61, extra_exp);
                    if (out.y != 0u) { return bitcast<f32>(out.x); }
                }
            }
        }
    }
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
    if (mag < 0x39000000u) { return x; }
    let neg = (bx & 0x80000000u) != 0u;
    if (mag == 0x7f800000u) {
        return slime_f64_to_f32_rn(select(SLIME_F64_PI2_HI, slime_f64_neg(SLIME_F64_PI2_HI), neg));
    }
    if (mag >= 0x4c800000u) {
        return bitcast<f32>(select(0x3fc90fdbu, 0xbfc90fdbu, neg));
    }
    if (mag < 0x4b800000u) {
        let gt1 = mag > 0x3f800000u;
        var num = SLIME_FX_ONE;
        var den = SLIME_FX_ONE;
        if (gt1) {
            let e = i32((mag >> 23u) & 0xffu) - 127;
            let m = (mag & 0x7fffffu) | 0x800000u;
            den = vec2<u32>(0u, m << 6u);
            num = vec2<u32>(0u, 0x20000000u >> u32(min(e, 29)));
        } else {
            num = slime_fx_from_f32(bitcast<f32>(mag), 61);
        }
        let av = slime_fx_atan_ratio(num, den);
        if (av.z != 0u) {
            var v = vec2<u32>(av.x, av.y);
            if (gt1) { v = slime_fx_sub(SLIME_FX_PI2, v); }
            if (neg) { v = slime_fx_neg(v); }
            let out = slime_fx_ziv_rn(v, 0x800u, 61, 0);
            if (out.y != 0u) { return bitcast<f32>(out.x); }
        }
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
    let swap = my > mx;
    let big = select(mx, my, swap);
    let sm = select(my, mx, swap);
    let eb = i32((big >> 23u) & 0xffu);
    let es = i32((sm >> 23u) & 0xffu);
    let ediff = eb - es;
    if (eb > 0 && es > 0 && ediff >= 27) {
        if (swap || sx) {
            // sm/big < 2^-26 < (pi/2 - mid(0x3fc90fda, 0x3fc90fdb)) = 1.589e-8.
            let base = select(0x40490fdbu, 0x3fc90fdbu, swap);
            return bitcast<f32>(select(base, base | 0x80000000u, sy));
        }
        // For u = sm/big < 2^-26, 0 < u - atan(u) < u^3/3 < 2^-53 * u; unless u is an exact
        // f32 midpoint (1 in 2^25+), atan(u) rounds identically to sm/big.
        let qf = slime_tr_exact_div_u32(bitcast<f32>(sm), bitcast<f32>(big));
        let qb = bitcast<u32>(qf);
        let qexp = i32((qb >> 23u) & 0xffu) - 127;
        let qm = (qb & 0x7fffffu) | 0x800000u;
        let ms = (sm & 0x7fffffu) | 0x800000u;
        let mb = (big & 0x7fffffu) | 0x800000u;
        let base_e = -ediff - select(0, 1, ms < mb);
        if (qexp >= -125 && qexp == base_e && qm > 0x800000u) {
            let lhs = slime_u32_mul_wide(ms, select(1u << 24u, 1u << 25u, ms < mb));
            let mid_lo = slime_u32_mul_wide((qm << 1u) - 1u, mb);
            let mid_hi = slime_u32_mul_wide((qm << 1u) + 1u, mb);
            let is_tie = (lhs.x == mid_lo.x && lhs.y == mid_lo.y) || (lhs.x == mid_hi.x && lhs.y == mid_hi.y);
            if (!is_tie) {
                return bitcast<f32>(qb | select(0u, 0x80000000u, sy));
            }
        }
    }
    if (eb > 0 && es > 0 && ediff <= 26) {
        let mb = (big & 0x7fffffu) | 0x800000u;
        let ms = (sm & 0x7fffffu) | 0x800000u;
        let den = vec2<u32>(0u, mb << 6u); // [1, 2) in Q2.61
        let num = vec2<u32>(0u, ms << 6u);
        var num_s = num;
        if (ediff > 0) { num_s = slime_fx_shr_s(num, u32(ediff)); }
        let av = slime_fx_atan_ratio(num_s, den);
        if (av.z != 0u) {
            var v = vec2<u32>(av.x, av.y);
            if (swap) { v = slime_fx_sub(SLIME_FX_PI2, v); }
            if (sx) { v = slime_fx_sub(SLIME_FX_PI, v); }
            if (sy) { v = slime_fx_neg(v); }
            let out = slime_fx_ziv_rn(v, 0x800u, 61, 0);
            if (out.y != 0u) { return bitcast<f32>(out.x); }
        }
        // Only runs when Ziv fails (e.g., ediff=24..26 in quadrant 1/4), avoiding warp divergence on hot path.
        if (!swap && !sx && ediff >= 14) {
            let sh_n = select(0, 1, ms >= mb);
            let num_u = vec2<u32>(0u, ms << u32(6 - sh_n));
            let d = slime_fx_div_checked(num_u, den, 0x100u);
            if (d.z != 0u) {
                let extra_exp = -ediff + sh_n;
                let r = vec2<u32>(d.x, d.y);
                let r2 = slime_fx_mul_pos(r, r);
                let sh2 = u32(-2 * extra_exp);
                var z = vec2<u32>(0u, 0u);
                var poly = SLIME_FX_ONE;
                if (sh2 < 32u) {
                    z = slime_fx_shr_s(r2, sh2);
                    let p = slime_fx_sub(SLIME_FX_INV_3, slime_fx_mul_pos(z, SLIME_FX_INV_5));
                    poly = slime_fx_sub(SLIME_FX_ONE, slime_fx_mul_pos(z, p));
                } else {
                    if (sh2 < 64u) { z = vec2<u32>(r2.y >> (sh2 - 32u), 0u); }
                    poly = slime_fx_sub(SLIME_FX_ONE, slime_fx_mul_pos(z, SLIME_FX_INV_3));
                }
                var v = slime_fx_mul_pos(r, poly);
                if (sy) { v = slime_fx_neg(v); }
                let out = slime_fx_ziv_rn(v, 0x400u, 61, extra_exp);
                if (out.y != 0u) { return bitcast<f32>(out.x); }
            }
        }
    }
    let ay = slime_f64_abs(slime_f32_to_f64(y));
    let ax = slime_f64_abs(slime_f32_to_f64(x));
    let swap64 = slime_f64_gt(ay, ax);
    let ratio64 = select(slime_f64_div(ay, ax), slime_f64_div(ax, ay), swap64);
    var a = slime_f64_atan_unit(ratio64);
    if (a.x == ratio64.x && a.y == ratio64.y && ratio64.y >= 0x36000000u) {
        a = slime_u64_sub(a, vec2<u32>(1u, 0u));
    }
    var v = select(a, slime_f64_sub(slime_f64_add(SLIME_F64_PI2_HI, SLIME_F64_PI2_LO), a), swap64);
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
    if (mag < 0x39000000u) { return x; }
    let neg = (bx & 0x80000000u) != 0u;
    if (mag == 0x3f800000u) {
        return slime_f64_to_f32_rn(select(SLIME_F64_PI2_HI, slime_f64_neg(SLIME_F64_PI2_HI), neg));
    }
    let af = slime_fx_from_f32(bitcast<f32>(mag), 61);
    let one_m = slime_fx_sub(SLIME_FX_ONE, af);
    let one_p = slime_fx_add(SLIME_FX_ONE, af);
    if (mag <= 0x3f400000u) {
        let root = slime_fx_sqrt_checked(slime_fx_mul_pos(one_p, one_m));
        if (root.z != 0u) {
            let rv = vec2<u32>(root.x, root.y);
            let gt1 = af.y > rv.y || (af.y == rv.y && af.x > rv.x);
            var num = select(af, rv, gt1);
            var den = select(rv, af, gt1);
            if (den.y < 0x20000000u) {
                num = slime_fx_shl(num, 1u);
                den = slime_fx_shl(den, 1u);
            }
            let av = slime_fx_atan_ratio(num, den);
            if (av.z != 0u) {
                var v = vec2<u32>(av.x, av.y);
                if (gt1) { v = slime_fx_sub(SLIME_FX_PI2, v); }
                if (neg) { v = slime_fx_neg(v); }
                let out = slime_fx_ziv_rn(v, 0x2000u, 61, 0);
                if (out.y != 0u) { return bitcast<f32>(out.x); }
            }
        }
    } else {
        let q = slime_fx_div_checked(one_m, one_p, 0x100u);
        if (q.z != 0u) {
            let root = slime_fx_sqrt_checked(vec2<u32>(q.x, q.y));
            if (root.z != 0u) {
                let av = slime_fx_atan_ratio(vec2<u32>(root.x, root.y), SLIME_FX_ONE);
                if (av.z != 0u) {
                    var v = slime_fx_sub(SLIME_FX_PI2, slime_fx_shl(vec2<u32>(av.x, av.y), 1u));
                    if (neg) { v = slime_fx_neg(v); }
                    let out = slime_fx_ziv_rn(v, 0x2000u, 61, 0);
                    if (out.y != 0u) { return bitcast<f32>(out.x); }
                }
            }
        }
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
    if (mag >= 0x39000000u) {
        let af = slime_fx_from_f32(bitcast<f32>(mag), 61);
        let one_m = slime_fx_sub(SLIME_FX_ONE, af);
        let one_p = slime_fx_add(SLIME_FX_ONE, af);
        if (mag <= 0x3f400000u) {
            let root = slime_fx_sqrt_checked(slime_fx_mul_pos(one_p, one_m));
            if (root.z != 0u) {
                let rv = vec2<u32>(root.x, root.y);
                let gt1 = af.y > rv.y || (af.y == rv.y && af.x > rv.x);
                var num = select(af, rv, gt1);
                var den = select(rv, af, gt1);
                if (den.y < 0x20000000u) {
                    num = slime_fx_shl(num, 1u);
                    den = slime_fx_shl(den, 1u);
                }
                let av = slime_fx_atan_ratio(num, den);
                if (av.z != 0u) {
                    var as_v = vec2<u32>(av.x, av.y);
                    if (gt1) { as_v = slime_fx_sub(SLIME_FX_PI2, as_v); }
                    let v = select(slime_fx_sub(SLIME_FX_PI2, as_v), slime_fx_add(SLIME_FX_PI2, as_v), neg);
                    let out = slime_fx_ziv_rn(v, 0x2000u, 61, 0);
                    if (out.y != 0u) { return bitcast<f32>(out.x); }
                }
            }
        } else {
            let q = slime_fx_div_checked(one_m, one_p, 0x100u);
            if (q.z != 0u) {
                let root = slime_fx_sqrt_checked(vec2<u32>(q.x, q.y));
                if (root.z != 0u) {
                    let av = slime_fx_atan_ratio(vec2<u32>(root.x, root.y), SLIME_FX_ONE);
                    if (av.z != 0u) {
                        let a2 = slime_fx_shl(vec2<u32>(av.x, av.y), 1u);
                        let v = select(a2, slime_fx_sub(SLIME_FX_PI, a2), neg);
                        let out = slime_fx_ziv_rn(v, 0x2000u, 61, 0);
                        if (out.y != 0u) { return bitcast<f32>(out.x); }
                    }
                }
            }
        }
    }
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

    let out_sign = select(0u, 0x80000000u, x_neg && y_odd);
    let eax = mx & 0x7f800000u;
    let ey = i32((my >> 23u) & 0xffu) - 127;
    if (eax != 0u && ey >= -24 && ey <= 24) {
        let l2 = slime_fx_log2_val_pow(bitcast<f32>(mx));
        if (l2.z != 0u) {
            let lv = vec2<u32>(l2.x, l2.y);
            let lneg = (lv.y & 0x80000000u) != 0u;
            let lm = select(lv, slime_fx_neg(lv), lneg);
            let ym = (my & 0x7fffffu) | 0x800000u;
            let prod = slime_u64_mul_wide(lm, vec2<u32>(ym, 0u)); // 96-bit: weight 2^(ey-23-53)
            let sh = ey - 23; // in [-47, 1]
            var pm = vec2<u32>(0u, 0u);
            var ovf = false;
            if (sh >= 0) {
                let lsh = u32(sh);
                pm = vec2<u32>(
                    prod.x << lsh,
                    select(prod.y, (prod.y << lsh) | (prod.x >> (32u - lsh)), lsh > 0u),
                );
                ovf = prod.z != 0u || (lsh > 0u && (prod.y >> (32u - lsh)) != 0u);
            } else {
                let rsh = u32(-sh);
                if (rsh >= 32u) {
                    let s = rsh - 32u;
                    pm = vec2<u32>(
                        select(prod.y, (prod.y >> s) | (prod.z << (32u - s)), s > 0u),
                        prod.z >> s,
                    );
                } else {
                    pm = vec2<u32>(
                        (prod.x >> rsh) | (prod.y << (32u - rsh)),
                        (prod.y >> rsh) | (prod.z << (32u - rsh)),
                    );
                    ovf = (prod.z >> rsh) != 0u;
                }
            }
            let p_neg = lneg != y_neg;
            // 129.0 in Q10.53 is hi = 0x10200000u; 151.0 is hi = 0x12e00000u.
            if (ovf || pm.y >= select(0x10200000u, 0x12e00000u, p_neg)) {
                return bitcast<f32>(select(0x7f800000u | out_sign, out_sign, p_neg));
            }
            if (pm.y < 0x80000000u) {
                let p = select(pm, slime_fx_neg(pm), p_neg);
                // j = round(p * 64) in Q10.53 (add 2^46 then arithmetic shift right by 47).
                let p_bias = slime_fx_add(p, vec2<u32>(0u, 0x00004000u));
                let j = i32(p_bias.y >> 15u) | select(0, bitcast<i32>(0xfffe0000u), (p_bias.y & 0x80000000u) != 0u);
                let idx = u32(j & 63);
                let k = (j - i32(idx)) / 64;
                let j_q53 = vec2<u32>(0u, u32(j) << 15u);
                let r_q53 = slime_fx_sub(p, j_q53);
                let rm_q53 = select(r_q53, slime_fx_neg(r_q53), (r_q53.y & 0x80000000u) != 0u);
                if (rm_q53.y <= 0x00004000u && ey <= 18) {
                    let u = slime_fx_mul(slime_fx_shl(r_q53, 8u), SLIME_FX_LN2);
                    let val = slime_fx_exp_poly_u(u, idx);
                    let err_scale = u32(max(ey, 0));
                    let err = (0x800u << err_scale) + 0x200u;
                    let out = slime_fx_ziv_rn(val, err, 61, k);
                    if (out.y != 0u) {
                        return bitcast<f32>(out.x | out_sign);
                    }
                }
            }
        }
    }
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
    if (p_abs_hi >= 0x40638000u) {
        let res_mag = select(slime_tr_f32_from_bits(0x7f800000u), 0.0, (p.y & 0x80000000u) != 0u);
        return bitcast<f32>(bitcast<u32>(res_mag) | out_sign);
    }
    let k = slime_f64_to_i32_round(p);
    let fr = slime_f64_sub(p, slime_i32_to_f64(k));
    let r = slime_f64_add(slime_f64_mul(fr, SLIME_F64_LN2_HI), slime_f64_mul(fr, SLIME_F64_LN2_LO));
    let val = slime_f64_scale2(slime_f64_exp_poly(r), k);
    let out_mag = slime_f64_to_f32_rn(val);
    return bitcast<f32>(bitcast<u32>(out_mag) | out_sign);
}

fn slime_tr_mul24(a: u32, b: u32) -> vec2<u32> {
    let ah = a >> 16u;
    let al = a & 0xffffu;
    let bh = b >> 16u;
    let bl = b & 0xffffu;
    let low = al * bl;
    let mid = ah * bl + al * bh;
    let x = mid << 16u;
    let lo = low + x;
    let hi = ah * bh + (mid >> 16u) + select(0u, 1u, lo < low);
    return vec2<u32>(lo, hi);
}

// Returns 0 = exact, 1 = q too big, 2 = q too small, 3 = far off.
fn slime_tr_check_rsqrt_u32(m2: u32, q: u32) -> u32 {
    let q2 = slime_tr_mul24(q, q);
    let p0 = slime_u32_mul_wide(q2.x, m2);
    let p1 = slime_u32_mul_wide(q2.y, m2);
    let mid_lo = p0.y + p1.x;
    let mid_c = select(0u, 1u, mid_lo < p0.y);
    let mid_hi = p1.y + mid_c;
    let b0 = p0.x << 2u;
    let b1 = (mid_lo << 2u) | (p0.x >> 30u);
    let b2 = (mid_hi << 2u) | (mid_lo >> 30u);
    let qm = slime_u32_mul_wide(q, m2);
    let f0 = qm.x << 2u;
    let f1 = (qm.y << 2u) | (qm.x >> 30u);
    let dlo0 = f0 - m2;
    let dlo1 = f1 - select(0u, 1u, f0 < m2);
    let dhi0 = f0 + m2;
    let dhi1 = f1 + select(0u, 1u, dhi0 < f0);
    let br0 = select(0u, 1u, b0 < dlo0);
    let lo1t = b1 - dlo1;
    let br1 = select(0u, 1u, b1 < dlo1) + select(0u, 1u, lo1t < br0);
    let lo2 = b2 - br1;
    let hi0 = b0 + dhi0;
    let hc0 = select(0u, 1u, hi0 < b0);
    let hit1 = b1 + dhi1;
    let hc1 = select(0u, 1u, hit1 < b1) + select(0u, 1u, (hit1 + hc0) < hit1);
    let hi1 = hit1 + hc0;
    let hi2 = b2 + hc1;
    if (lo2 >= 0x200u) { return 1u; }
    if (!(hi2 > 0x200u || (hi2 == 0x200u && (hi1 | hi0) != 0u))) { return 2u; }
    return 0u;
}

// Cold pure-u32 binary search fallback kept out of slime_exact_rsqrt's hot body.
fn slime_tr_rsqrt_bsearch(m2: u32, out_e: i32) -> f32 {
    var lo = 0x800000u;
    var hi = 0xffffffu;
    for (var i = 0; i < 25; i += 1) {
        let mid = (lo + hi) >> 1u;
        let st = slime_tr_check_rsqrt_u32(m2, mid);
        if (st == 0u) {
            return bitcast<f32>((u32(out_e + 127) << 23u) | (mid & 0x7fffffu));
        }
        if (st == 1u) { hi = mid - 1u; } else { lo = mid + 1u; }
    }
    return bitcast<f32>(u32(out_e + 128) << 23u);
}

fn slime_exact_rsqrt(x: f32) -> f32 {
    let bx = bitcast<u32>(x);
    if ((bx & 0x7fffffffu) == 0u) { return bitcast<f32>((bx & 0x80000000u) | 0x7f800000u); }
    if ((bx & 0x80000000u) != 0u) { return slime_tr_f32_from_bits(0x7fc00000u); }
    if (bx == 0x7f800000u) { return 0.0; }
    if (bx > 0x7f800000u) { return slime_tr_f32_from_bits(0x7fc00000u); }
    let ea = bx & 0x7f800000u;
    var m = bx & 0x7fffffu;
    var e = i32(ea >> 23u) - 127;
    if (ea == 0u) {
        // Subnormal: normalize to [2^23, 2^24) so the same 96-bit check handles it.
        let sh = countLeadingZeros(m) - 8u;
        m <<= sh;
        e = -126 - i32(sh);
    } else {
        m |= 0x800000u;
    }
    let odd = (e & 1) != 0;
    let half_e = (e - select(0, 1, odd)) / 2;
    if (m == 0x800000u && !odd) {
        return bitcast<f32>(u32(127 - half_e) << 23u);
    }
    let m2 = select(m, m << 1u, odd);
    let out_e = -half_e - 1;
    if (out_e > -126 && out_e < 128) {
        if (ea != 0u) {
            let hint = bitcast<u32>(inverseSqrt(x));
            let q = (hint & 0x7fffffu) | 0x800000u;
            let st = slime_tr_check_rsqrt_u32(m2, q);
            if (st == 0u) {
                return bitcast<f32>((u32(out_e + 127) << 23u) | (q & 0x7fffffu));
            }
            let q2 = select(q + 1u, q - 1u, st == 1u);
            if (q2 >= 0x800000u && q2 < 0x1000000u) {
                if (slime_tr_check_rsqrt_u32(m2, q2) == 0u) {
                    return bitcast<f32>((u32(out_e + 127) << 23u) | (q2 & 0x7fffffu));
                }
            }
        }
        return slime_tr_rsqrt_bsearch(m2, out_e);
    }
    return slime_tr_f32_from_bits(0x7fc00000u);
}

// Untrusted bit-hack + 3 Newton steps seed (zero hw `sqrt` used in portable normalize).
fn slime_tr_rsqrt_seed(a: f32) -> f32 {
    let ba = bitcast<u32>(a);
    var y = bitcast<f32>(0x5f375a86u - (ba >> 1u));
    let h = 0.5 * a;
    y = y * (1.5 - h * y * y);
    y = y * (1.5 - h * y * y);
    y = y * (1.5 - h * y * y);
    return y;
}

// Self-certifying pure-u32 sqrt for normal positive f32 (zero hw sqrt).
fn slime_tr_exact_sqrt_u32(a: f32) -> f32 {
    let ba = bitcast<u32>(a);
    let ea = ba & 0x7f800000u;
    if ((ba & 0x80000000u) == 0u && ea != 0u && ea != 0x7f800000u) {
        let m = (ba & 0x7fffffu) | 0x800000u;
        let e = i32(ea >> 23u) - 127;
        let odd = (e & 1) != 0;
        let half_e = (e - select(0, 1, odd)) / 2;
        let m_hi = select(m >> 9u, m >> 8u, odd);
        let m_lo = select(m << 23u, m << 24u, odd);
        let hint = bitcast<u32>(a * slime_tr_rsqrt_seed(a));
        let q = (hint & 0x7fffffu) | 0x800000u;
        let sq = slime_tr_mul24(q, q);
        let m_ge_sq = m_hi > sq.y || (m_hi == sq.y && m_lo >= sq.x);
        let d_hi = select(
            sq.y - m_hi - select(0u, 1u, sq.x < m_lo),
            m_hi - sq.y - select(0u, 1u, m_lo < sq.x),
            m_ge_sq,
        );
        let d_lo = select(sq.x - m_lo, m_lo - sq.x, m_ge_sq);
        if (d_hi == 0u && (d_lo < q || (m_ge_sq && d_lo == q))) {
            return bitcast<f32>((u32(half_e + 127) << 23u) | (q & 0x7fffffu));
        }
    }
    return slime_f64_to_f32_rn(slime_f64_sqrt(slime_f32_to_f64(a)));
}

// Self-certifying pure-u32 div for normal f32 (zero trust in hw `/`).
fn slime_tr_exact_div_u32(a: f32, b: f32) -> f32 {
    let ba = bitcast<u32>(a);
    let bb = bitcast<u32>(b);
    let ea = ba & 0x7f800000u;
    let eb = bb & 0x7f800000u;
    if (ea != 0u && eb != 0u && ea != 0x7f800000u && eb != 0x7f800000u) {
        let mx = (ba & 0x7fffffu) | 0x800000u;
        let my = (bb & 0x7fffffu) | 0x800000u;
        let extra = select(0u, 1u, mx < my);
        let exp = i32(ea >> 23u) - i32(eb >> 23u) + 127 - i32(extra);
        if (exp > 1 && exp < 254) {
            let num_hi = mx >> (9u - extra);
            let num_lo = mx << (23u + extra);
            let hint = bitcast<u32>(a / b);
            let q = (hint & 0x7fffffu) | 0x800000u;
            let p = slime_tr_mul24(q, my);
            let num_ge_p = num_hi > p.y || (num_hi == p.y && num_lo >= p.x);
            let d_hi = select(
                p.y - num_hi - select(0u, 1u, p.x < num_lo),
                num_hi - p.y - select(0u, 1u, num_lo < p.x),
                num_ge_p,
            );
            let d_lo = select(p.x - num_lo, num_lo - p.x, num_ge_p);
            if (d_hi == 0u && d_lo < my) {
                let twice = d_lo << 1u;
                if (twice < my || (twice == my && (q & 1u) == 0u)) {
                    let sign = (ba ^ bb) & 0x80000000u;
                    return bitcast<f32>(sign | (u32(exp) << 23u) | (q & 0x7fffffu));
                }
            }
        }
    }
    return slime_f64_to_f32_rn(slime_f64_div(slime_f32_to_f64(a), slime_f32_to_f64(b)));
}

// Returns 0 = exact RN-even, 1 = q too big, 2 = q too small for 74-bit S = (s2:s1:s0).
fn slime_tr_check_hypot_74(s: vec3<u32>, carry: bool, q: u32) -> u32 {
    let w_lo = select((s.x >> 26u) | (s.y << 6u), (s.x >> 28u) | (s.y << 4u), carry);
    let w_hi = select((s.y >> 26u) | (s.z << 6u), (s.y >> 28u) | (s.z << 4u), carry);
    let w_rem = select(s.x & 0x03ffffffu, s.x & 0x0fffffffu, carry);
    let sq = slime_tr_mul24(q, q);
    let w_ge = w_hi > sq.y || (w_hi == sq.y && w_lo >= sq.x);
    let d_hi = select(
        sq.y - w_hi - select(0u, 1u, sq.x < w_lo),
        w_hi - sq.y - select(0u, 1u, w_lo < sq.x),
        w_ge,
    );
    let d_lo = select(sq.x - w_lo, w_lo - sq.x, w_ge);
    let quarter = select(0x01000000u, 0x04000000u, carry);
    let half_ok = select(
        w_rem > quarter || (w_rem == quarter && (q & 1u) == 0u),
        w_rem < quarter || (w_rem == quarter && (q & 1u) == 0u),
        w_ge,
    );
    if (d_hi == 0u && (d_lo < q || (d_lo == q && half_ok))) {
        return 0u;
    }
    return select(1u, 2u, w_ge);
}

fn slime_exact_hypot(x: f32, y: f32) -> f32 {
    let bx = bitcast<u32>(x) & 0x7fffffffu;
    let by = bitcast<u32>(y) & 0x7fffffffu;
    if (bx == 0x7f800000u || by == 0x7f800000u) { return slime_tr_f32_from_bits(0x7f800000u); }
    if (bx > 0x7f800000u || by > 0x7f800000u) { return slime_tr_f32_from_bits(0x7fc00000u); }
    if (bx == 0u) { return bitcast<f32>(by); }
    if (by == 0u) { return bitcast<f32>(bx); }
    let ba = max(bx, by);
    let bb = min(bx, by);
    let ea = ba >> 23u;
    let eb = bb >> 23u;
    if (ea == 0u) {
        let sa = slime_tr_mul24(ba, ba);
        let sb = slime_tr_mul24(bb, bb);
        let s_lo = sa.x + sb.x;
        let s_hi = sa.y + sb.y + select(0u, 1u, s_lo < sa.x);
        var lo = ba;
        var hi = 0x00b504f4u;
        for (var i = 0; i < 24; i += 1) {
            let mid = (lo + hi) >> 1u;
            let sq = slime_tr_mul24(mid, mid);
            let s_ge = s_hi > sq.y || (s_hi == sq.y && s_lo >= sq.x);
            let d_hi = select(
                sq.y - s_hi - select(0u, 1u, sq.x < s_lo),
                s_hi - sq.y - select(0u, 1u, s_lo < sq.x),
                s_ge,
            );
            let d_lo = select(sq.x - s_lo, s_lo - sq.x, s_ge);
            if (d_hi == 0u && (d_lo < mid || (s_ge && d_lo == mid))) {
                return bitcast<f32>(mid);
            }
            if (s_ge) { lo = mid + 1u; } else { hi = mid - 1u; }
        }
        return bitcast<f32>(lo);
    }
    let eb_eff = max(eb, 1u);
    if (ea - eb_eff >= 14u) {
        return bitcast<f32>(ba);
    }
    let ma = (ba & 0x7fffffu) | 0x800000u;
    let mb = select(bb, (bb & 0x7fffffu) | 0x800000u, eb != 0u);
    let d2 = (ea - eb_eff) * 2u; // in [0, 26]
    let sa = slime_tr_mul24(ma, ma);
    let sb = slime_tr_mul24(mb, mb);
    let a0 = sa.x << 26u;
    let a1 = (sa.x >> 6u) | (sa.y << 26u);
    let a2 = sa.y >> 6u;
    let sh = 26u - d2;
    var b0 = sb.x;
    var b1 = sb.y;
    var b2 = 0u;
    if (sh > 0u) {
        let inv = 32u - sh;
        b0 = sb.x << sh;
        b1 = (sb.x >> inv) | (sb.y << sh);
        b2 = sb.y >> inv;
    }
    let s0 = a0 + b0;
    let c0 = select(0u, 1u, s0 < a0);
    let t1 = a1 + b1;
    let c1a = select(0u, 1u, t1 < a1);
    let s1 = t1 + c0;
    let c1 = c1a + select(0u, 1u, s1 < t1);
    let s = vec3<u32>(s0, s1, a2 + b2 + c1);
    let carry = s.z >= 0x400u;
    let er_out = ea + select(0u, 1u, carry);
    if (ea > 40u && ea < 215u) {
        let af = bitcast<f32>(ba);
        let bf = bitcast<f32>(bb);
        let hint = bitcast<u32>(sqrt(af * af + bf * bf));
        let er = hint >> 23u;
        if (er == er_out) {
            let q = (hint & 0x7fffffu) | 0x800000u;
            let st = slime_tr_check_hypot_74(s, carry, q);
            if (st == 0u) {
                return bitcast<f32>(hint);
            }
            let q_adj = select(q + 1u, q - 1u, st == 1u);
            if (q_adj >= 0x800000u && q_adj < 0x1000000u) {
                if (slime_tr_check_hypot_74(s, carry, q_adj) == 0u) {
                    return bitcast<f32>((er_out << 23u) | (q_adj & 0x7fffffu));
                }
            }
        }
    }
    // Pure-u32 exact fallback (zero f64/u64 software engine pulled into k20_hypot).
    if (er_out >= 255u) { return slime_tr_f32_from_bits(0x7f800000u); }
    var lo = 0x800000u;
    var hi = 0xffffffu;
    for (var i = 0; i < 25; i += 1) {
        let mid = (lo + hi) >> 1u;
        let st = slime_tr_check_hypot_74(s, carry, mid);
        if (st == 0u) {
            return bitcast<f32>((er_out << 23u) | (mid & 0x7fffffu));
        }
        if (st == 1u) { hi = mid - 1u; } else { lo = mid + 1u; }
    }
    if (er_out + 1u >= 255u) { return slime_tr_f32_from_bits(0x7f800000u); }
    return bitcast<f32>((er_out + 1u) << 23u);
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

fn slime_tr_safe_sq_add_3(vx: f32, vy: f32, vz: f32) -> bool {
    let ex = bitcast<u32>(vx) & 0x7f800000u;
    let ey = bitcast<u32>(vy) & 0x7f800000u;
    let ez = bitcast<u32>(vz) & 0x7f800000u;
    let mx = bitcast<u32>(vx) & 0x7fffffffu;
    let my = bitcast<u32>(vy) & 0x7fffffffu;
    let mz = bitcast<u32>(vz) & 0x7fffffffu;
    let okx = mx == 0u || (ex >= 0x30000000u && ex < 0x4f000000u);
    let oky = my == 0u || (ey >= 0x30000000u && ey < 0x4f000000u);
    let okz = mz == 0u || (ez >= 0x30000000u && ez < 0x4f000000u);
    return okx && oky && okz && (mx | my | mz) != 0u;
}

fn slime_exact_normalize2(v: vec2<f32>) -> vec2<f32> {
    let ex = bitcast<u32>(v.x) & 0x7f800000u;
    let ey = bitcast<u32>(v.y) & 0x7f800000u;
    let mx = bitcast<u32>(v.x) & 0x7fffffffu;
    let my = bitcast<u32>(v.y) & 0x7fffffffu;
    if ((mx == 0u || (ex >= 0x30000000u && ex < 0x4f000000u))
        && (my == 0u || (ey >= 0x30000000u && ey < 0x4f000000u))
        && (mx | my) != 0u) {
        let sum_f32 = v.x * v.x + v.y * v.y;
        let len_f32 = slime_tr_exact_sqrt_u32(sum_f32);
        return vec2<f32>(slime_tr_exact_div_u32(v.x, len_f32), slime_tr_exact_div_u32(v.y, len_f32));
    }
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
    if (slime_tr_safe_sq_add_3(v.x, v.y, v.z)) {
        let sum_f32 = (v.x * v.x + v.y * v.y) + v.z * v.z;
        let len_f32 = slime_tr_exact_sqrt_u32(sum_f32);
        return vec3<f32>(
            slime_tr_exact_div_u32(v.x, len_f32),
            slime_tr_exact_div_u32(v.y, len_f32),
            slime_tr_exact_div_u32(v.z, len_f32),
        );
    }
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
    let ew = bitcast<u32>(v.w) & 0x7f800000u;
    let mw = bitcast<u32>(v.w) & 0x7fffffffu;
    if (slime_tr_safe_sq_add_3(v.x, v.y, v.z) && (mw == 0u || (ew >= 0x30000000u && ew < 0x4f000000u))) {
        let sum_f32 = ((v.x * v.x + v.y * v.y) + v.z * v.z) + v.w * v.w;
        let len_f32 = slime_tr_exact_sqrt_u32(sum_f32);
        return vec4<f32>(
            slime_tr_exact_div_u32(v.x, len_f32),
            slime_tr_exact_div_u32(v.y, len_f32),
            slime_tr_exact_div_u32(v.z, len_f32),
            slime_tr_exact_div_u32(v.w, len_f32),
        );
    }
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

fn slime_exact_normalize2_native_guarded(v: vec2<f32>) -> vec2<f32> {
    let ex = bitcast<u32>(v.x) & 0x7f800000u;
    let ey = bitcast<u32>(v.y) & 0x7f800000u;
    let mx = bitcast<u32>(v.x) & 0x7fffffffu;
    let my = bitcast<u32>(v.y) & 0x7fffffffu;
    if ((mx == 0u || (ex >= 0x30000000u && ex < 0x4f000000u))
        && (my == 0u || (ey >= 0x30000000u && ey < 0x4f000000u))
        && (mx | my) != 0u) {
        let len = sqrt(v.x * v.x + v.y * v.y);
        let rx = v.x / len;
        let ry = v.y / len;
        if (((mx == 0u) || slime_fx_is_strict_normal(rx))
            && ((my == 0u) || slime_fx_is_strict_normal(ry))) {
            return vec2<f32>(rx, ry);
        }
    }
    return slime_exact_normalize2(v);
}

fn slime_exact_normalize3_native_guarded(v: vec3<f32>) -> vec3<f32> {
    if (slime_tr_safe_sq_add_3(v.x, v.y, v.z)) {
        let len = sqrt((v.x * v.x + v.y * v.y) + v.z * v.z);
        let rx = v.x / len;
        let ry = v.y / len;
        let rz = v.z / len;
        let mx = bitcast<u32>(v.x) & 0x7fffffffu;
        let my = bitcast<u32>(v.y) & 0x7fffffffu;
        let mz = bitcast<u32>(v.z) & 0x7fffffffu;
        if (((mx == 0u) || slime_fx_is_strict_normal(rx))
            && ((my == 0u) || slime_fx_is_strict_normal(ry))
            && ((mz == 0u) || slime_fx_is_strict_normal(rz))) {
            return vec3<f32>(rx, ry, rz);
        }
    }
    return slime_exact_normalize3(v);
}

fn slime_exact_normalize4_native_guarded(v: vec4<f32>) -> vec4<f32> {
    let ew = bitcast<u32>(v.w) & 0x7f800000u;
    let mw = bitcast<u32>(v.w) & 0x7fffffffu;
    if (slime_tr_safe_sq_add_3(v.x, v.y, v.z) && (mw == 0u || (ew >= 0x30000000u && ew < 0x4f000000u))) {
        let len = sqrt(((v.x * v.x + v.y * v.y) + v.z * v.z) + v.w * v.w);
        let rx = v.x / len;
        let ry = v.y / len;
        let rz = v.z / len;
        let rw = v.w / len;
        let mx = bitcast<u32>(v.x) & 0x7fffffffu;
        let my = bitcast<u32>(v.y) & 0x7fffffffu;
        let mz = bitcast<u32>(v.z) & 0x7fffffffu;
        if (((mx == 0u) || slime_fx_is_strict_normal(rx))
            && ((my == 0u) || slime_fx_is_strict_normal(ry))
            && ((mz == 0u) || slime_fx_is_strict_normal(rz))
            && ((mw == 0u) || slime_fx_is_strict_normal(rw))) {
            return vec4<f32>(rx, ry, rz, rw);
        }
    }
    return slime_exact_normalize4(v);
}
