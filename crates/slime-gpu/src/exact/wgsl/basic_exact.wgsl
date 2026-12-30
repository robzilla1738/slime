// Pure u32/i32/f32 IEEE-754 binary32 exact helpers (round-to-nearest ties-to-even,
// canonical quiet NaN 0x7fc00000, signed zeros and subnormals preserved).
// Zero f64/u64 extensions required — valid WGSL 1.0, SPIR-V 1.3, MSL 2.1, HLSL SM 5.1.

// Runtime bitcast prevents WGSL 1.0 const-eval rejection of NaN/Inf literals.
fn slime_ex_f32_from_bits(bits: u32) -> f32 {
    return bitcast<f32>(bits);
}

fn slime_ex_unpack_sig(bits: u32) -> u32 {
    let ef = (bits >> 23u) & 0xffu;
    let frac = bits & 0x7fffffu;
    if (ef == 0u) {
        let sh = countLeadingZeros(frac) - 8u;
        return frac << sh;
    }
    return frac | 0x800000u;
}

fn slime_ex_unpack_exp(bits: u32) -> i32 {
    let ef = (bits >> 23u) & 0xffu;
    let frac = bits & 0x7fffffu;
    if (ef == 0u) {
        let sh = i32(countLeadingZeros(frac)) - 8;
        return -126 - sh;
    }
    return i32(ef) - 127;
}

fn slime_ex_shr_sticky32(x: u32, d: i32) -> u32 {
    if (d <= 0) { return x; }
    if (d >= 32) { return select(0u, 1u, x != 0u); }
    let du = u32(d);
    let sticky = (x & ((1u << du) - 1u)) != 0u;
    return (x >> du) | select(0u, 1u, sticky);
}

fn slime_ex_shr_sticky64(hi_in: u32, lo_in: u32, d: i32) -> vec2<u32> {
    if (d <= 0) { return vec2<u32>(lo_in, hi_in); }
    if (d >= 64) { return vec2<u32>(select(0u, 1u, (hi_in | lo_in) != 0u), 0u); }
    if (d >= 32) {
        let sh = u32(d - 32);
        var sticky = lo_in != 0u;
        var nl = hi_in;
        if (sh != 0u) {
            sticky = sticky || ((hi_in & ((1u << sh) - 1u)) != 0u);
            nl = hi_in >> sh;
        }
        return vec2<u32>(nl | select(0u, 1u, sticky), 0u);
    }
    let sh = u32(d);
    let sticky = (lo_in & ((1u << sh) - 1u)) != 0u;
    let nl = (lo_in >> sh) | (hi_in << (32u - sh));
    let nh = hi_in >> sh;
    return vec2<u32>(nl | select(0u, 1u, sticky), nh);
}

fn slime_ex_mul24(a: u32, b: u32) -> vec2<u32> {
    let ah = a >> 16u;
    let al = a & 0xffffu;
    let bh = b >> 16u;
    let bl = b & 0xffffu;
    let low = al * bl;
    let mid = ah * bl + al * bh;
    let x = mid << 16u;
    let lo = low + x;
    let carry = select(0u, 1u, lo < low);
    let hi = ah * bh + (mid >> 16u) + carry;
    return vec2<u32>(lo, hi);
}

fn slime_ex_add_int(a: u32, b: u32) -> u32 {
    let ea_m = a & 0x7f800000u;
    let eb_m = b & 0x7f800000u;
    if ((ea_m == 0x7f800000u && (a & 0x7fffffu) != 0u) || (eb_m == 0x7f800000u && (b & 0x7fffffu) != 0u)) {
        return 0x7fc00000u;
    }
    let sa = a >> 31u;
    let sb = b >> 31u;
    if (ea_m == 0x7f800000u || eb_m == 0x7f800000u) {
        if (ea_m == 0x7f800000u && eb_m == 0x7f800000u && sa != sb) {
            return 0x7fc00000u;
        }
        return select(b, a, ea_m == 0x7f800000u);
    }
    let za = (a & 0x7fffffffu) == 0u;
    let zb = (b & 0x7fffffffu) == 0u;
    if (za && zb) { return select(0u, sa << 31u, sa == sb); }
    if (za) { return b; }
    if (zb) { return a; }

    let ma = slime_ex_unpack_sig(a);
    let ea = slime_ex_unpack_exp(a);
    let mb = slime_ex_unpack_sig(b);
    let eb = slime_ex_unpack_exp(b);
    let a_big = ea > eb || (ea == eb && ma >= mb);
    let s_big = select(sb, sa, a_big);
    let m_big = select(mb, ma, a_big);
    let e_big = select(eb, ea, a_big);
    let s_sm = select(sa, sb, a_big);
    let m_sm = select(ma, mb, a_big);
    let e_sm = select(ea, eb, a_big);

    let mh = m_big << 3u;
    let diff = e_big - e_sm;
    var aligned = 0u;
    if (diff <= 3) {
        aligned = m_sm << u32(3 - diff);
    } else {
        aligned = slime_ex_shr_sticky32(m_sm, diff - 3);
    }
    var s = select(mh - aligned, mh + aligned, s_big == s_sm);
    if (s == 0u) { return 0u; }
    var exp = e_big;
    let p = 31 - i32(countLeadingZeros(s));
    if (p > 26) {
        s = (s >> 1u) | (s & 1u);
        exp += 1;
    } else if (p < 26) {
        let sh = u32(26 - p);
        s <<= sh;
        exp -= 26 - p;
    }
    var sub = false;
    if (exp < -126) {
        let d = -126 - exp;
        if (d >= 32) { return s_big << 31u; }
        s = slime_ex_shr_sticky32(s, d);
        exp = -126;
        sub = true;
    }
    var sig = s >> 3u;
    let guard = (s >> 2u) & 1u;
    let sticky = (s & 3u) != 0u;
    if (guard != 0u && (sticky || (sig & 1u) != 0u)) {
        sig += 1u;
    }
    if (sub && sig < 0x800000u) {
        return (s_big << 31u) | sig;
    }
    if (sig == 0x1000000u) {
        sig >>= 1u;
        exp += 1;
    }
    if (exp > 127) {
        return (s_big << 31u) | 0x7f800000u;
    }
    return (s_big << 31u) | (u32(exp + 127) << 23u) | (sig & 0x7fffffu);
}

fn slime_exact_add(a: f32, b: f32) -> f32 {
    let ba = bitcast<u32>(a);
    let bb = bitcast<u32>(b);
    let ea = ba & 0x7f800000u;
    let eb = bb & 0x7f800000u;
    // Safe band: at least one operand in [2^-96, 2^120) and both < 2^120 (zero/subnormal safe under FTZ).
    if (ea < 0x7b800000u && eb < 0x7b800000u && (ea >= 0x0f800000u || eb >= 0x0f800000u)) {
        return a + b;
    }
    if ((ba & 0x7fffffffu) == 0u && eb != 0u && eb != 0x7f800000u) {
        return b;
    }
    if ((bb & 0x7fffffffu) == 0u && ea != 0u && ea != 0x7f800000u) {
        return a;
    }
    if (ea != 0u && eb != 0u && ea != 0x7f800000u && eb != 0x7f800000u) {
        let r = a + b;
        let er = bitcast<u32>(r) & 0x7f800000u;
        if (er > 0x00800000u && er < 0x7f800000u) {
            return r;
        }
    }
    return bitcast<f32>(slime_ex_add_int(ba, bb));
}

fn slime_exact_sub(a: f32, b: f32) -> f32 {
    let ba = bitcast<u32>(a);
    let bb = bitcast<u32>(b);
    let ea = ba & 0x7f800000u;
    let eb = bb & 0x7f800000u;
    // Safe band: at least one operand in [2^-96, 2^120) and both < 2^120 (zero/subnormal safe under FTZ).
    if (ea < 0x7b800000u && eb < 0x7b800000u && (ea >= 0x0f800000u || eb >= 0x0f800000u)) {
        return a - b;
    }
    if ((ba & 0x7fffffffu) == 0u && eb != 0u && eb != 0x7f800000u) {
        return bitcast<f32>(bb ^ 0x80000000u);
    }
    if ((bb & 0x7fffffffu) == 0u && ea != 0u && ea != 0x7f800000u) {
        return a;
    }
    if (ea != 0u && eb != 0u && ea != 0x7f800000u && eb != 0x7f800000u) {
        let r = a - b;
        let er = bitcast<u32>(r) & 0x7f800000u;
        if (er > 0x00800000u && er < 0x7f800000u) {
            return r;
        }
    }
    return bitcast<f32>(slime_ex_add_int(ba, bb ^ 0x80000000u));
}

fn slime_ex_mul_int(a: u32, b: u32) -> u32 {
    let ea_m = a & 0x7f800000u;
    let eb_m = b & 0x7f800000u;
    if ((ea_m == 0x7f800000u && (a & 0x7fffffu) != 0u) || (eb_m == 0x7f800000u && (b & 0x7fffffu) != 0u)) {
        return 0x7fc00000u;
    }
    let sign = (a ^ b) & 0x80000000u;
    let za = (a & 0x7fffffffu) == 0u;
    let zb = (b & 0x7fffffffu) == 0u;
    if (ea_m == 0x7f800000u || eb_m == 0x7f800000u) {
        if ((ea_m == 0x7f800000u && zb) || (eb_m == 0x7f800000u && za)) {
            return 0x7fc00000u;
        }
        return sign | 0x7f800000u;
    }
    if (za || zb) { return sign; }

    let ma = slime_ex_unpack_sig(a);
    let ea = slime_ex_unpack_exp(a);
    let mb = slime_ex_unpack_sig(b);
    let eb = slime_ex_unpack_exp(b);
    let prod = slime_ex_mul24(ma, mb);
    var lo = prod.x;
    var hi = prod.y;
    var exp = ea + eb;
    if ((hi & 0x8000u) != 0u) {
        exp += 1;
    } else {
        hi = (hi << 1u) | (lo >> 31u);
        lo <<= 1u;
    }
    var sub = false;
    if (exp < -126) {
        let d = -126 - exp;
        if (d > 24) { return sign; }
        let sh = slime_ex_shr_sticky64(hi, lo, d);
        lo = sh.x;
        hi = sh.y;
        exp = -126;
        sub = true;
    }
    var sig = (hi << 8u) | (lo >> 24u);
    let guard = (lo >> 23u) & 1u;
    let sticky = (lo & 0x7fffffu) != 0u;
    if (guard != 0u && (sticky || (sig & 1u) != 0u)) {
        sig += 1u;
    }
    if (sub && sig < 0x800000u) {
        return sign | sig;
    }
    if (sig == 0x1000000u) {
        sig >>= 1u;
        exp += 1;
    }
    if (exp > 127) {
        return sign | 0x7f800000u;
    }
    return sign | (u32(exp + 127) << 23u) | (sig & 0x7fffffu);
}

fn slime_exact_mul(a: f32, b: f32) -> f32 {
    let ba = bitcast<u32>(a);
    let bb = bitcast<u32>(b);
    let ea = ba & 0x7f800000u;
    let eb = bb & 0x7f800000u;
    // Safe band [2^-62, 2^62): product is strictly inside [2^-124, 2^124).
    if (ea >= 0x20800000u && ea < 0x5e800000u && eb >= 0x20800000u && eb < 0x5e800000u) {
        return a * b;
    }
    if ((ba & 0x7fffffffu) == 0u && eb != 0x7f800000u) {
        return bitcast<f32>((ba ^ bb) & 0x80000000u);
    }
    if ((bb & 0x7fffffffu) == 0u && ea != 0x7f800000u) {
        return bitcast<f32>((ba ^ bb) & 0x80000000u);
    }
    if (ea != 0u && eb != 0u && ea != 0x7f800000u && eb != 0x7f800000u) {
        let r = a * b;
        let er = bitcast<u32>(r) & 0x7f800000u;
        if (er > 0x00800000u && er < 0x7f800000u) {
            return r;
        }
    }
    return bitcast<f32>(slime_ex_mul_int(ba, bb));
}

fn slime_exact_div(a: f32, b: f32) -> f32 {
    let ba = bitcast<u32>(a);
    let bb = bitcast<u32>(b);
    let ea = ba & 0x7f800000u;
    let eb = bb & 0x7f800000u;
    if ((ba & 0x7fffffffu) == 0u && eb != 0u && eb != 0x7f800000u) {
        return bitcast<f32>((ba ^ bb) & 0x80000000u);
    }
    // Self-certifying fast path: hardware quotient is only an untrusted hint;
    // exact 48-bit u32 residual check proves IEEE-754 RN-even bit-for-bit.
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
            let p = slime_ex_mul24(q, my);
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
    let x = ba & 0x7fffffffu;
    let y = bb & 0x7fffffffu;
    let sign = (ba ^ bb) & 0x80000000u;
    let inf = 0x7f800000u;
    if (x > inf || y > inf || (x == y && (x == 0u || x == inf))) {
        return slime_ex_f32_from_bits(0x7fc00000u);
    }
    if (x == inf || y == 0u) { return bitcast<f32>(sign | inf); }
    if (x == 0u || y == inf) { return bitcast<f32>(sign); }

    let hidden = 0x800000u;
    let sx = select(0u, countLeadingZeros(x) - 8u, x < hidden);
    let sy = select(0u, countLeadingZeros(y) - 8u, y < hidden);
    let mx = ((x << sx) & 0x7fffffu) | hidden;
    let my = ((y << sy) & 0x7fffffu) | hidden;
    let extra = select(0u, 1u, mx < my);
    let exponent = i32(max(x >> 23u, 1u)) - i32(max(y >> 23u, 1u))
                 + 127 - i32(sx) + i32(sy) - i32(extra);
    if (exponent > 254) { return bitcast<f32>(sign | inf); }
    if (exponent < -23) { return bitcast<f32>(sign); }

    let numerator = mx << extra;
    let reciprocal = 1.0 / f32(my);
    let estimate = u32((f32(numerator) * 8388608.0) * reciprocal);
    let residual = bitcast<i32>((numerator << 23u) - estimate * my);
    let correction = i32(round(f32(residual) * reciprocal));
    var rest = residual - correction * i32(my);
    var qi = i32(estimate) + correction;
    let imy = i32(my);
    loop {
        if (rest >= 0) { break; }
        qi -= 1;
        rest += imy;
    }
    loop {
        if (rest < imy) { break; }
        qi += 1;
        rest -= imy;
    }
    let q = u32(qi);
    let r = u32(rest);

    let shift = u32(max(1 - exponent, 0));
    let kept = q >> shift;
    let lost = q & ((1u << shift) - 1u);
    let halfway = 1u << shift;
    let twice = select(r * 2u, lost * 2u, shift != 0u);
    let limit = select(my, halfway, shift != 0u);
    let sticky = shift != 0u && r != 0u;
    let up = twice > limit || (twice == limit && (sticky || (kept & 1u) != 0u));
    let base = u32(max(exponent - 1, 0)) << 23u;
    return bitcast<f32>(sign | (base + kept + select(0u, 1u, up)));
}

fn slime_ex_sqrt_int(a: u32) -> u32 {
    if ((a & 0x7f800000u) == 0x7f800000u && (a & 0x7fffffu) != 0u) {
        return 0x7fc00000u;
    }
    if ((a & 0x7fffffffu) == 0u) { return a; }
    if ((a & 0x80000000u) != 0u) { return 0x7fc00000u; }
    if ((a & 0x7f800000u) == 0x7f800000u) { return a; }

    let m = slime_ex_unpack_sig(a);
    let e = slime_ex_unpack_exp(a);
    var big_e = e - 23;
    var m2 = m;
    if ((big_e & 1) != 0) {
        m2 <<= 1u;
        big_e -= 1;
    }
    let half_e = big_e / 2;
    let n_hi = m2 >> 6u;
    let n_lo = m2 << 26u;
    var rem = 0u;
    var q = 0u;
    for (var i = 25; i >= 0; i -= 1) {
        let sh = u32(2 * i);
        let pair = select((n_lo >> sh) & 3u, (n_hi >> (sh - 32u)) & 3u, sh >= 32u);
        rem = (rem << 2u) | pair;
        let trial = (q << 2u) | 1u;
        q <<= 1u;
        if (rem >= trial) {
            rem -= trial;
            q |= 1u;
        }
    }
    let k = 31 - i32(countLeadingZeros(q));
    var eout = k + (half_e - 13);
    let shift = u32(k - 23);
    var sig = q >> shift;
    let guard = (q >> (shift - 1u)) & 1u;
    let sticky = (q & ((1u << (shift - 1u)) - 1u)) != 0u || rem != 0u;
    if (guard != 0u && (sticky || (sig & 1u) != 0u)) {
        sig += 1u;
    }
    if (sig == 0x1000000u) {
        sig >>= 1u;
        eout += 1;
    }
    return (u32(eout + 127) << 23u) | (sig & 0x7fffffu);
}

fn slime_exact_sqrt(a: f32) -> f32 {
    let ba = bitcast<u32>(a);
    let ea = ba & 0x7f800000u;
    // Self-certifying fast path: hardware sqrt is only an untrusted hint;
    // exact 48-bit u32 check q^2 - q < M <= q^2 + q proves RN-even bit-for-bit.
    if ((ba & 0x80000000u) == 0u && (ea - 0x00800000u) < 0x7f000000u) {
        let m = (ba & 0x7fffffu) | 0x800000u;
        let e = i32(ea >> 23u) - 127;
        let odd = (e & 1) != 0;
        let half_e = (e - select(0, 1, odd)) / 2;
        let m_hi = select(m >> 9u, m >> 8u, odd);
        let m_lo = select(m << 23u, m << 24u, odd);
        let hint = bitcast<u32>(sqrt(a));
        let q = (hint & 0x7fffffu) | 0x800000u;
        let sq = slime_ex_mul24(q, q);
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
    if ((ba & 0x7fffffffu) == 0u) {
        return a;
    }
    if ((ba & 0x80000000u) != 0u) {
        return slime_ex_f32_from_bits(0x7fc00000u);
    }
    return bitcast<f32>(slime_ex_sqrt_int(ba));
}

fn slime_ex_fma_int(a: u32, b: u32, c: u32) -> u32 {
    let ea_m = a & 0x7f800000u;
    let eb_m = b & 0x7f800000u;
    let ec_m = c & 0x7f800000u;
    if ((ea_m == 0x7f800000u && (a & 0x7fffffu) != 0u)
        || (eb_m == 0x7f800000u && (b & 0x7fffffu) != 0u)
        || (ec_m == 0x7f800000u && (c & 0x7fffffu) != 0u)) {
        return 0x7fc00000u;
    }
    let psign = (a ^ b) >> 31u;
    let sc = c >> 31u;
    let za = (a & 0x7fffffffu) == 0u;
    let zb = (b & 0x7fffffffu) == 0u;
    let zc = (c & 0x7fffffffu) == 0u;
    if (ea_m == 0x7f800000u || eb_m == 0x7f800000u) {
        if ((ea_m == 0x7f800000u && zb) || (eb_m == 0x7f800000u && za)) {
            return 0x7fc00000u;
        }
        if (ec_m == 0x7f800000u && sc != psign) {
            return 0x7fc00000u;
        }
        return (psign << 31u) | 0x7f800000u;
    }
    if (ec_m == 0x7f800000u) { return c; }
    if (za || zb) {
        if (zc) { return select(0u, psign << 31u, psign == sc); }
        return c;
    }
    if (zc) { return slime_ex_mul_int(a, b); }

    let ma = slime_ex_unpack_sig(a);
    let ea = slime_ex_unpack_exp(a);
    let mb = slime_ex_unpack_sig(b);
    let eb = slime_ex_unpack_exp(b);
    let mc = slime_ex_unpack_sig(c);
    let ec = slime_ex_unpack_exp(c);
    let prod = slime_ex_mul24(ma, mb);
    var pl = prod.x;
    var ph = prod.y;
    var ep = ea + eb;
    if ((ph & 0x8000u) != 0u) {
        ep += 1;
    } else {
        ph = (ph << 1u) | (pl >> 31u);
        pl <<= 1u;
    }
    let xph = (ph << 16u) | (pl >> 16u);
    let xpl = pl << 16u;
    let xch = mc << 8u;
    let c_big = ec > ep || (ec == ep && (xch > xph || (xch == xph && xpl == 0u)));
    let s_big = select(psign, sc, c_big);
    let e_big = select(ep, ec, c_big);
    let bh = select(xph, xch, c_big);
    let bl = select(xpl, 0u, c_big);
    let s_sm = select(sc, psign, c_big);
    let e_sm = select(ec, ep, c_big);
    var sh = select(xch, xph, c_big);
    var sl = select(0u, xpl, c_big);

    if (s_big != s_sm && e_big == e_sm && bh == sh && bl == sl) {
        return 0u;
    }
    let aligned = slime_ex_shr_sticky64(sh, sl, e_big - e_sm);
    sl = aligned.x;
    sh = aligned.y;
    var rh = 0u;
    var rl = 0u;
    var exp = e_big;
    if (s_big == s_sm) {
        rl = bl + sl;
        let carry1 = select(0u, 1u, rl < bl);
        let hi0 = bh + sh;
        let ov1 = select(0u, 1u, hi0 < bh);
        rh = hi0 + carry1;
        let ov2 = select(0u, 1u, rh < hi0);
        if ((ov1 | ov2) != 0u) {
            let dropped = rl & 1u;
            rl = (rl >> 1u) | (rh << 31u) | dropped;
            rh = (rh >> 1u) | 0x80000000u;
            exp += 1;
        }
    } else {
        let borrow = select(0u, 1u, bl < sl);
        rl = bl - sl;
        rh = bh - sh - borrow;
    }
    if (rh == 0u && rl == 0u) { return 0u; }
    let p = select(31 - i32(countLeadingZeros(rl)), 63 - i32(countLeadingZeros(rh)), rh != 0u);
    if (p < 63) {
        let shl = 63 - p;
        if (shl >= 32) {
            rh = rl << u32(shl - 32);
            rl = 0u;
        } else {
            let su = u32(shl);
            rh = (rh << su) | (rl >> (32u - su));
            rl <<= su;
        }
        exp -= shl;
    }
    var sub = false;
    if (exp < -126) {
        let d = -126 - exp;
        if (d >= 25) { return s_big << 31u; }
        let shifted = slime_ex_shr_sticky64(rh, rl, d);
        rl = shifted.x;
        rh = shifted.y;
        exp = -126;
        sub = true;
    }
    var sig = rh >> 8u;
    let guard = (rh >> 7u) & 1u;
    let sticky = ((rh & 0x7fu) != 0u) || (rl != 0u);
    if (guard != 0u && (sticky || (sig & 1u) != 0u)) {
        sig += 1u;
    }
    if (sub && sig < 0x800000u) {
        return (s_big << 31u) | sig;
    }
    if (sig == 0x1000000u) {
        sig >>= 1u;
        exp += 1;
    }
    if (exp > 127) {
        return (s_big << 31u) | 0x7f800000u;
    }
    return (s_big << 31u) | (u32(exp + 127) << 23u) | (sig & 0x7fffffu);
}

fn slime_exact_fma(a: f32, b: f32, c: f32) -> f32 {
    // Portable exact mode never trusts uncertified hardware `fma(...)`
    // (drivers may split it into `a * b + c` even on normal inputs).
    return bitcast<f32>(slime_ex_fma_int(bitcast<u32>(a), bitcast<u32>(b), bitcast<u32>(c)));
}

fn slime_exact_fma_native_guarded(a: f32, b: f32, c: f32) -> f32 {
    let ba = bitcast<u32>(a);
    let bb = bitcast<u32>(b);
    let bc = bitcast<u32>(c);
    let ea = ba & 0x7f800000u;
    let eb = bb & 0x7f800000u;
    let ec = bc & 0x7f800000u;
    if (ea != 0u && eb != 0u && ec != 0u
        && ea != 0x7f800000u && eb != 0x7f800000u && ec != 0x7f800000u) {
        let r = fma(a, b, c);
        let er = bitcast<u32>(r) & 0x7f800000u;
        if (er > 0x00800000u && er < 0x7f800000u) {
            return r;
        }
    }
    return bitcast<f32>(slime_ex_fma_int(ba, bb, bc));
}

fn slime_exact_lt(a: f32, b: f32) -> bool {
    let ba = bitcast<u32>(a);
    let bb = bitcast<u32>(b);
    let ma = ba & 0x7fffffffu;
    let mb = bb & 0x7fffffffu;
    if (ma > 0x7f800000u || mb > 0x7f800000u) { return false; }
    if (ma == 0u && mb == 0u) { return false; }
    let sa = ba >> 31u;
    let sb = bb >> 31u;
    if (sa != sb) { return sa == 1u; }
    return select(ma < mb, ma > mb, sa != 0u);
}

fn slime_exact_le(a: f32, b: f32) -> bool {
    let ba = bitcast<u32>(a);
    let bb = bitcast<u32>(b);
    let ma = ba & 0x7fffffffu;
    let mb = bb & 0x7fffffffu;
    if (ma > 0x7f800000u || mb > 0x7f800000u) { return false; }
    if (ma == 0u && mb == 0u) { return true; }
    let sa = ba >> 31u;
    let sb = bb >> 31u;
    if (sa != sb) { return sa == 1u; }
    return select(ma <= mb, ma >= mb, sa != 0u);
}

fn slime_exact_gt(a: f32, b: f32) -> bool {
    return slime_exact_lt(b, a);
}

fn slime_exact_ge(a: f32, b: f32) -> bool {
    return slime_exact_le(b, a);
}

fn slime_exact_eq(a: f32, b: f32) -> bool {
    let ba = bitcast<u32>(a);
    let bb = bitcast<u32>(b);
    let ma = ba & 0x7fffffffu;
    let mb = bb & 0x7fffffffu;
    if (ma > 0x7f800000u || mb > 0x7f800000u) { return false; }
    if (ma == 0u && mb == 0u) { return true; }
    return ba == bb;
}

fn slime_exact_ne(a: f32, b: f32) -> bool {
    return !slime_exact_eq(a, b);
}

fn slime_exact_div_native_guarded(a: f32, b: f32) -> f32 {
    let ba = bitcast<u32>(a);
    let bb = bitcast<u32>(b);
    let ea = ba & 0x7f800000u;
    let eb = bb & 0x7f800000u;
    if ((ba & 0x7fffffffu) == 0u && eb != 0u && eb != 0x7f800000u) {
        return bitcast<f32>((ba ^ bb) & 0x80000000u);
    }
    if (ea != 0u && eb != 0u && ea != 0x7f800000u && eb != 0x7f800000u) {
        let r = a / b;
        let er = bitcast<u32>(r) & 0x7f800000u;
        if (er > 0x00800000u && er < 0x7f800000u) {
            return r;
        }
    }
    return slime_exact_div(a, b);
}

fn slime_exact_sqrt_native_guarded(a: f32) -> f32 {
    let ba = bitcast<u32>(a);
    let ea = ba & 0x7f800000u;
    // Positive normal inputs always have sqrt in [2^-63, 2^64) (strictly normal).
    if ((ba & 0x80000000u) == 0u && ea != 0u && ea != 0x7f800000u) {
        return sqrt(a);
    }
    if ((ba & 0x7fffffffu) == 0u) {
        return a;
    }
    if ((ba & 0x80000000u) != 0u) {
        return slime_ex_f32_from_bits(0x7fc00000u);
    }
    return bitcast<f32>(slime_ex_sqrt_int(ba));
}
