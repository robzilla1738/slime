// E01 WGSL kernels: raw WebGPU ops and portable exact helpers.
// The exact helpers mirror exact_helpers.h / kernels.metal with u32/f32 only.
const E01_QNAN: u32 = 0x7fc00000u;
const E01_INF: u32 = 0x7f800000u;

struct Unpacked { m: u32, e: i32 };
struct Pair32 { hi: u32, lo: u32 };
struct Params { reps: u32 };

@group(0) @binding(0) var<storage, read> A: array<u32>;
@group(0) @binding(1) var<storage, read> B: array<u32>;
@group(0) @binding(2) var<storage, read> C: array<u32>;
@group(0) @binding(3) var<storage, read_write> O: array<u32>;
@group(0) @binding(4) var<uniform> params: Params;

fn e01_is_nan(b: u32) -> bool {
    return (b & 0x7f800000u) == 0x7f800000u && (b & 0x7fffffu) != 0u;
}
fn e01_is_zero(b: u32) -> bool { return (b & 0x7fffffffu) == 0u; }
fn e01_is_subnormal(b: u32) -> bool {
    return (b & 0x7f800000u) == 0u && (b & 0x7fffffu) != 0u;
}
fn e01_unpack(bits: u32) -> Unpacked {
    let ef = (bits >> 23u) & 0xffu;
    let frac = bits & 0x7fffffu;
    if (ef == 0u) {
        let sh = i32(countLeadingZeros(frac)) - 8;
        return Unpacked(frac << u32(sh), -126 - sh);
    }
    return Unpacked(frac | 0x800000u, i32(ef) - 127);
}

fn e01_add_int(a_in: u32, b_in: u32) -> u32 {
    if (e01_is_nan(a_in) || e01_is_nan(b_in)) { return E01_QNAN; }
    let sa = a_in >> 31u;
    let sb = b_in >> 31u;
    let eaf = (a_in >> 23u) & 0xffu;
    let ebf = (b_in >> 23u) & 0xffu;
    let fa = a_in & 0x7fffffu;
    let fb = b_in & 0x7fffffu;
    if (eaf == 0xffu || ebf == 0xffu) {
        if (eaf == 0xffu && ebf == 0xffu) {
            if (sa != sb) { return E01_QNAN; }
            return a_in;
        }
        if (eaf == 0xffu) { return a_in; }
        return b_in;
    }
    let za = eaf == 0u && fa == 0u;
    let zb = ebf == 0u && fb == 0u;
    if (za && zb) {
        var s = 0u;
        if (sa == sb) { s = sa; }
        return s << 31u;
    }
    if (za) { return b_in; }
    if (zb) { return a_in; }

    let ua = e01_unpack(a_in);
    let ub = e01_unpack(b_in);
    var s_big = sa;
    var s_small = sb;
    var m_big = ua.m;
    var m_small = ub.m;
    var e_big = ua.e;
    var e_small = ub.e;
    if (!(ua.e > ub.e || (ua.e == ub.e && ua.m >= ub.m))) {
        s_big = sb; m_big = ub.m; e_big = ub.e;
        s_small = sa; m_small = ua.m; e_small = ua.e;
    }
    let mh = m_big << 3u;
    let diff = e_big - e_small;
    var aligned: u32;
    if (diff <= 3) {
        aligned = m_small << u32(3 - diff);
    } else {
        let sh = diff - 3;
        if (sh >= 32) {
            aligned = 1u;
        } else {
            let mask = (1u << u32(sh)) - 1u;
            var sticky = 0u;
            if ((m_small & mask) != 0u) { sticky = 1u; }
            aligned = (m_small >> u32(sh)) | sticky;
        }
    }
    var s: u32;
    if (s_big == s_small) { s = mh + aligned; } else { s = mh - aligned; }
    if (s == 0u) { return 0u; }
    var E = e_big;
    let p = 31 - i32(countLeadingZeros(s));
    if (p > 26) {
        let sticky = s & 1u;
        s = (s >> 1u) | sticky;
        E = E + 1;
    } else if (p < 26) {
        let sh = 26 - p;
        s = s << u32(sh);
        E = E - sh;
    }
    var sub = false;
    if (E < -126) {
        let d = -126 - E;
        if (d >= 32) { return s_big << 31u; }
        let mask = (1u << u32(d)) - 1u;
        var sticky = 0u;
        if ((s & mask) != 0u) { sticky = 1u; }
        s = (s >> u32(d)) | sticky;
        E = -126;
        sub = true;
    }
    var sig = s >> 3u;
    let guard = (s >> 2u) & 1u;
    var sticky = false;
    if ((s & 3u) != 0u) { sticky = true; }
    if (guard != 0u && (sticky || (sig & 1u) != 0u)) { sig = sig + 1u; }
    if (sub && sig < 0x800000u) { return (s_big << 31u) | sig; }
    if (sig == 0x1000000u) {
        sig = sig >> 1u;
        E = E + 1;
    }
    if (E > 127) { return (s_big << 31u) | E01_INF; }
    let biased = u32(E + 127);
    return (s_big << 31u) | (biased << 23u) | (sig & 0x7fffffu);
}

fn e01_mul24(a: u32, b: u32) -> Pair32 {
    let ah = a >> 16u;
    let al = a & 0xffffu;
    let bh = b >> 16u;
    let bl = b & 0xffffu;
    let low = al * bl;
    let mid = ah * bl + al * bh;
    let x = mid << 16u;
    var carry = 0u;
    if (low + x < low) { carry = 1u; }
    return Pair32(ah * bh + (mid >> 16u) + carry, low + x);
}

fn e01_mul_int(a_in: u32, b_in: u32) -> u32 {
    if (e01_is_nan(a_in) || e01_is_nan(b_in)) { return E01_QNAN; }
    let sign = (a_in ^ b_in) >> 31u;
    let eaf = (a_in >> 23u) & 0xffu;
    let ebf = (b_in >> 23u) & 0xffu;
    let fa = a_in & 0x7fffffu;
    let fb = b_in & 0x7fffffu;
    if (eaf == 0xffu || ebf == 0xffu) {
        let za = eaf == 0u && fa == 0u;
        let zb = ebf == 0u && fb == 0u;
        if ((eaf == 0xffu && zb) || (ebf == 0xffu && za)) { return E01_QNAN; }
        return (sign << 31u) | E01_INF;
    }
    if ((eaf == 0u && fa == 0u) || (ebf == 0u && fb == 0u)) { return sign << 31u; }
    let ua = e01_unpack(a_in);
    let ub = e01_unpack(b_in);
    var prod = e01_mul24(ua.m, ub.m);
    var hi = prod.hi;
    var lo = prod.lo;
    var E: i32;
    if ((hi & 0x8000u) != 0u) {
        E = ua.e + ub.e + 1;
    } else {
        hi = (hi << 1u) | (lo >> 31u);
        lo = lo << 1u;
        E = ua.e + ub.e;
    }
    var sub = false;
    if (E < -126) {
        let d = -126 - E;
        if (d > 24) { return sign << 31u; }
        var sticky = 0u;
        if ((lo & ((1u << u32(d)) - 1u)) != 0u) { sticky = 1u; }
        let new_lo = (lo >> u32(d)) | (hi << u32(32 - d));
        let new_hi = hi >> u32(d);
        hi = new_hi;
        lo = new_lo;
        if (sticky != 0u) { lo = lo | 1u; }
        E = -126;
        sub = true;
    }
    var sig = (hi << 8u) | (lo >> 24u);
    let guard = (lo >> 23u) & 1u;
    var sticky = false;
    if ((lo & 0x7fffffu) != 0u) { sticky = true; }
    if (guard != 0u && (sticky || (sig & 1u) != 0u)) { sig = sig + 1u; }
    if (sub && sig < 0x800000u) { return (sign << 31u) | sig; }
    if (sig == 0x1000000u) {
        sig = sig >> 1u;
        E = E + 1;
    }
    if (E > 127) { return (sign << 31u) | E01_INF; }
    let biased = u32(E + 127);
    return (sign << 31u) | (biased << 23u) | (sig & 0x7fffffu);
}

fn e01_shr_sticky64(hi: u32, lo: u32, d: i32) -> Pair32 {
    if (d <= 0) { return Pair32(hi, lo); }
    let h = hi;
    let l = lo;
    if (d >= 64) { return Pair32(0u, 1u); }
    if (d >= 32) {
        let sh = d - 32;
        var sticky = 0u;
        if (l != 0u) { sticky = 1u; }
        var nl: u32;
        if (sh == 0) {
            nl = h;
        } else {
            if ((h & ((1u << u32(sh)) - 1u)) != 0u) { sticky = 1u; }
            nl = h >> u32(sh);
        }
        if (sticky != 0u) { nl = nl | 1u; }
        return Pair32(0u, nl);
    }
    var sticky = 0u;
    if ((l & ((1u << u32(d)) - 1u)) != 0u) { sticky = 1u; }
    var nl = (l >> u32(d)) | (h << u32(32 - d));
    let nh = h >> u32(d);
    if (sticky != 0u) { nl = nl | 1u; }
    return Pair32(nh, nl);
}

fn e01_shl64(hi: u32, lo: u32, sh: i32) -> Pair32 {
    if (sh <= 0) { return Pair32(hi, lo); }
    if (sh >= 64) { return Pair32(0u, 0u); }
    if (sh >= 32) { return Pair32(lo << u32(sh - 32), 0u); }
    return Pair32((hi << u32(sh)) | (lo >> u32(32 - sh)), lo << u32(sh));
}

fn e01_fma_int(a_in: u32, b_in: u32, c_in: u32) -> u32 {
    if (e01_is_nan(a_in) || e01_is_nan(b_in) || e01_is_nan(c_in)) { return E01_QNAN; }
    let sa = a_in >> 31u;
    let sb = b_in >> 31u;
    let sc = c_in >> 31u;
    let eaf = (a_in >> 23u) & 0xffu;
    let ebf = (b_in >> 23u) & 0xffu;
    let ecf = (c_in >> 23u) & 0xffu;
    let fa = a_in & 0x7fffffu;
    let fb = b_in & 0x7fffffu;
    let fc = c_in & 0x7fffffu;
    if (eaf == 0xffu || ebf == 0xffu) {
        let za = eaf == 0u && fa == 0u;
        let zb = ebf == 0u && fb == 0u;
        if ((eaf == 0xffu && zb) || (ebf == 0xffu && za)) { return E01_QNAN; }
        let psign = sa ^ sb;
        if (ecf == 0xffu) {
            if (sc != psign) { return E01_QNAN; }
            return (psign << 31u) | E01_INF;
        }
        return (psign << 31u) | E01_INF;
    }
    if (ecf == 0xffu) { return c_in; }
    let za = eaf == 0u && fa == 0u;
    let zb = ebf == 0u && fb == 0u;
    let zc = ecf == 0u && fc == 0u;
    if (za || zb) {
        if (zc) {
            let ps = sa ^ sb;
            var s = 0u;
            if (ps == sc) { s = ps; }
            return s << 31u;
        }
        return c_in;
    }
    if (zc) { return e01_mul_int(a_in, b_in); }

    let ua = e01_unpack(a_in);
    let ub = e01_unpack(b_in);
    let uc = e01_unpack(c_in);
    let psign = sa ^ sb;

    let prod = e01_mul24(ua.m, ub.m);
    var ph = prod.hi;
    var pl = prod.lo;
    var ep: i32;
    if ((ph & 0x8000u) != 0u) {
        ep = ua.e + ub.e + 1;
    } else {
        ph = (ph << 1u) | (pl >> 31u);
        pl = pl << 1u;
        ep = ua.e + ub.e;
    }
    let xph = (ph << 16u) | (pl >> 16u);
    let xpl = pl << 16u;
    let xch = uc.m << 8u;
    let xcl = 0u;

    var c_bigger = uc.e > ep;
    if (uc.e == ep) {
        if (xch > xph || (xch == xph && xcl > xpl)) { c_bigger = true; }
    }
    var s_big = psign;
    var s_small = sc;
    var E_big = ep;
    var E_small = uc.e;
    var bh = xph;
    var bl = xpl;
    var sh = xch;
    var sl = xcl;
    if (c_bigger) {
        s_big = sc; E_big = uc.e; bh = xch; bl = xcl;
        s_small = psign; E_small = ep; sh = xph; sl = xpl;
    }
    if (s_big != s_small && E_big == E_small && bh == sh && bl == sl) { return 0u; }
    let shifted = e01_shr_sticky64(sh, sl, E_big - E_small);
    sh = shifted.hi;
    sl = shifted.lo;
    var rh: u32;
    var rl: u32;
    var E = E_big;
    if (s_big == s_small) {
        let lo_sum = bl + sl;
        var carry1 = 0u;
        if (lo_sum < bl) { carry1 = 1u; }
        let hi0 = bh + sh;
        var ov1 = 0u;
        if (hi0 < bh) { ov1 = 1u; }
        let hi_sum = hi0 + carry1;
        var ov2 = 0u;
        if (hi_sum < hi0) { ov2 = 1u; }
        let carryout = (ov1 | ov2) != 0u;
        rh = hi_sum;
        rl = lo_sum;
        if (carryout) {
            let dropped = rl & 1u;
            var new_lo = (rl >> 1u) | (rh << 31u);
            let new_hi = (rh >> 1u) | 0x80000000u;
            if (dropped != 0u) { new_lo = new_lo | 1u; }
            rh = new_hi;
            rl = new_lo;
            E = E + 1;
        }
    } else {
        var borrow = 0u;
        if (bl < sl) { borrow = 1u; }
        rl = bl - sl;
        rh = bh - sh - borrow;
    }
    if (rh == 0u && rl == 0u) { return 0u; }
    var p: i32;
    if (rh != 0u) { p = 63 - i32(countLeadingZeros(rh)); }
    else { p = 31 - i32(countLeadingZeros(rl)); }
    if (p < 63) {
        let shl = 63 - p;
        let moved = e01_shl64(rh, rl, shl);
        rh = moved.hi;
        rl = moved.lo;
        E = E - shl;
    }
    var sub = false;
    if (E < -126) {
        let d = -126 - E;
        if (d >= 25) { return s_big << 31u; }
        let shifted2 = e01_shr_sticky64(rh, rl, d);
        rh = shifted2.hi;
        rl = shifted2.lo;
        E = -126;
        sub = true;
    }
    var sig = rh >> 8u;
    let guard = (rh >> 7u) & 1u;
    var sticky = false;
    if ((rh & 0x7fu) != 0u || rl != 0u) { sticky = true; }
    if (guard != 0u && (sticky || (sig & 1u) != 0u)) { sig = sig + 1u; }
    if (sub && sig < 0x800000u) { return (s_big << 31u) | sig; }
    if (sig == 0x1000000u) {
        sig = sig >> 1u;
        E = E + 1;
    }
    if (E > 127) { return (s_big << 31u) | E01_INF; }
    let biased = u32(E + 127);
    return (s_big << 31u) | (biased << 23u) | (sig & 0x7fffffu);
}

fn e01_sqrt_int(a: u32) -> u32 {
    if (e01_is_nan(a)) { return E01_QNAN; }
    if (e01_is_zero(a)) { return a; }
    if ((a >> 31u) != 0u) { return E01_QNAN; }
    let eaf = (a >> 23u) & 0xffu;
    if (eaf == 0xffu) { return a; }
    let frac = a & 0x7fffffu;
    var m: u32;
    var e: i32;
    if (eaf == 0u) {
        let sh = i32(countLeadingZeros(frac)) - 8;
        m = frac << u32(sh);
        e = -126 - sh;
    } else {
        m = frac | 0x800000u;
        e = i32(eaf) - 127;
    }
    var E = e - 23;
    var m2 = m;
    if ((E & 1) != 0) {
        m2 = m << 1u;
        E = E - 1;
    }
    let H = E / 2;
    let n_hi = m2 >> 6u;
    let n_lo = m2 << 26u;
    var rem = 0u;
    var q = 0u;
    for (var i: i32 = 25; i >= 0; i = i - 1) {
        let sh = 2 * i;
        var pair: u32;
        if (sh >= 32) {
            pair = (n_hi >> u32(sh - 32)) & 3u;
        } else {
            pair = (n_lo >> u32(sh)) & 3u;
        }
        rem = (rem << 2u) | pair;
        let trial = (q << 2u) | 1u;
        q = q << 1u;
        if (rem >= trial) {
            rem = rem - trial;
            q = q | 1u;
        }
    }
    let k = 31 - i32(countLeadingZeros(q));
    let eout0 = k + (H - 13);
    let shift = k - 23;
    var sig = q >> u32(shift);
    let guard = (q >> u32(shift - 1)) & 1u;
    var sticky = false;
    if ((q & ((1u << u32(shift - 1)) - 1u)) != 0u || rem != 0u) { sticky = true; }
    if (guard != 0u && (sticky || (sig & 1u) != 0u)) { sig = sig + 1u; }
    var eout = eout0;
    if (sig == 0x1000000u) {
        sig = sig >> 1u;
        eout = eout + 1;
    }
    let biased = u32(eout + 127);
    return (biased << 23u) | (sig & 0x7fffffu);
}

fn e01_lt_int(a: u32, b: u32) -> u32 {
    if (e01_is_nan(a) || e01_is_nan(b)) { return 0u; }
    if (e01_is_zero(a) && e01_is_zero(b)) { return 0u; }
    let sa = a >> 31u;
    let sb = b >> 31u;
    if (sa != sb) {
        if (sa == 1u) { return 1u; }
        return 0u;
    }
    let ma = a & 0x7fffffffu;
    let mb = b & 0x7fffffffu;
    if (sa != 0u) {
        if (ma > mb) { return 1u; }
        return 0u;
    }
    if (ma < mb) { return 1u; }
    return 0u;
}

fn e01_dev_mul(a: u32, b: u32) -> u32 {
    return bitcast<u32>(bitcast<f32>(a) * bitcast<f32>(b));
}

fn e01_div(a_in: u32, b_in: u32) -> u32 {
    if (e01_is_nan(a_in) || e01_is_nan(b_in)) { return E01_QNAN; }
    let x = a_in & 0x7fffffffu;
    let y = b_in & 0x7fffffffu;
    let sign = (a_in ^ b_in) & 0x80000000u;
    if (x > E01_INF || y > E01_INF || (x == y && (x == 0u || x == E01_INF))) {
        return sign | 0x7fc00000u;
    }
    if (x == E01_INF || y == 0u) { return sign | E01_INF; }
    if (x == 0u || y == E01_INF) { return sign; }

    let hidden = 0x800000u;
    var sx = 0u;
    if (x < hidden) { sx = countLeadingZeros(x) - 8u; }
    var sy = 0u;
    if (y < hidden) { sy = countLeadingZeros(y) - 8u; }
    let mx = ((x << sx) & 0x7fffffu) | hidden;
    let my = ((y << sy) & 0x7fffffu) | hidden;
    var extra = 0u;
    if (mx < my) { extra = 1u; }
    let efield_x = i32(x >> 23u);
    let efield_y = i32(y >> 23u);
    var exp_hi_x = efield_x;
    if (exp_hi_x <= 1) { exp_hi_x = 1; }
    var exp_hi_y = efield_y;
    if (exp_hi_y <= 1) { exp_hi_y = 1; }
    let exponent = exp_hi_x - exp_hi_y + 127 - i32(sx) + i32(sy) - i32(extra);
    if (exponent > 254) { return sign | E01_INF; }
    if (exponent < -23) { return sign; }

    let numerator = mx << extra;
    let my_f_bits = bitcast<u32>(f32(my));
    let recip_bits = bitcast<u32>(1.0 / bitcast<f32>(my_f_bits));
    let num_f_bits = bitcast<u32>(f32(numerator));
    let scaled_bits = e01_dev_mul(num_f_bits, 0x4b000000u);
    let prod_bits = e01_dev_mul(scaled_bits, recip_bits);
    let estimate = u32(bitcast<f32>(prod_bits));
    let residual = (numerator << 23u) - estimate * my;
    let residual_i = i32(residual);
    let res_bits = bitcast<u32>(f32(residual_i));
    let corr_prod_bits = e01_dev_mul(res_bits, recip_bits);
    let corr_f = bitcast<f32>(corr_prod_bits);
    var corr_round = corr_f - 0.5;
    if (corr_f >= 0.0) { corr_round = corr_f + 0.5; }
    let correction = i32(corr_round);
    let rest = residual_i - correction * i32(my);
    var q = i32(estimate) + correction;
    if (rest < 0) { q = q - 1; }
    var r = rest;
    if (rest < 0) { r = rest + i32(my); }

    var sh_i = 1 - exponent;
    if (sh_i < 0) { sh_i = 0; }
    let shift = u32(sh_i);
    let kept = u32(q) >> shift;
    let lost = u32(q) & ((1u << shift) - 1u);
    let halfway = 1u << shift;
    var twice = u32(r) * 2u;
    if (shift != 0u) { twice = lost * 2u; }
    var limit = my;
    if (shift != 0u) { limit = halfway; }
    var sticky = false;
    if (shift != 0u && r != 0) { sticky = true; }
    var up = false;
    if (twice > limit || (twice == limit && (sticky || (kept & 1u) != 0u))) { up = true; }
    var base_exp = exponent - 1;
    if (base_exp < 0) { base_exp = 0; }
    let base = u32(base_exp) << 23u;
    var inc = 0u;
    if (up) { inc = 1u; }
    return sign | (base + kept + inc);
}

fn e01_add(a_in: u32, b_in: u32) -> u32 {
    if (e01_is_subnormal(a_in) || e01_is_subnormal(b_in)) { return e01_add_int(a_in, b_in); }
    let r = bitcast<u32>(bitcast<f32>(a_in) + bitcast<f32>(b_in));
    if ((r & 0x7f800000u) <= 0x00800000u) { return e01_add_int(a_in, b_in); }
    return r;
}
fn e01_mul(a_in: u32, b_in: u32) -> u32 {
    if (e01_is_subnormal(a_in) || e01_is_subnormal(b_in)) { return e01_mul_int(a_in, b_in); }
    let r = bitcast<u32>(bitcast<f32>(a_in) * bitcast<f32>(b_in));
    if ((r & 0x7f800000u) <= 0x00800000u) { return e01_mul_int(a_in, b_in); }
    return r;
}
fn e01_fma(a_in: u32, b_in: u32, c_in: u32) -> u32 {
    if (e01_is_subnormal(a_in) || e01_is_subnormal(b_in) || e01_is_subnormal(c_in)) {
        return e01_fma_int(a_in, b_in, c_in);
    }
    let r = bitcast<u32>(fma(bitcast<f32>(a_in), bitcast<f32>(b_in), bitcast<f32>(c_in)));
    if ((r & 0x7f800000u) <= 0x00800000u) { return e01_fma_int(a_in, b_in, c_in); }
    return r;
}
fn e01_sqrt(a_in: u32) -> u32 { return e01_sqrt_int(a_in); }
fn e01_lt(a_in: u32, b_in: u32) -> u32 {
    if (e01_is_subnormal(a_in) || e01_is_subnormal(b_in)) { return e01_lt_int(a_in, b_in); }
    if (bitcast<f32>(a_in) < bitcast<f32>(b_in)) { return 1u; }
    return 0u;
}

@compute @workgroup_size(64)
fn raw_add(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    O[i] = bitcast<u32>(bitcast<f32>(A[i]) + bitcast<f32>(B[i]));
}
@compute @workgroup_size(64)
fn raw_mul(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    O[i] = bitcast<u32>(bitcast<f32>(A[i]) * bitcast<f32>(B[i]));
}
@compute @workgroup_size(64)
fn raw_div(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    O[i] = bitcast<u32>(bitcast<f32>(A[i]) / bitcast<f32>(B[i]));
}
@compute @workgroup_size(64)
fn raw_sqrt(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    O[i] = bitcast<u32>(sqrt(bitcast<f32>(A[i])));
}
@compute @workgroup_size(64)
fn raw_fma(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    O[i] = bitcast<u32>(fma(bitcast<f32>(A[i]), bitcast<f32>(B[i]), bitcast<f32>(C[i])));
}
@compute @workgroup_size(64)
fn raw_lt(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (bitcast<f32>(A[i]) < bitcast<f32>(B[i])) { O[i] = 1u; } else { O[i] = 0u; }
}
@compute @workgroup_size(64)
fn exact_add(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x; O[i] = e01_add(A[i], B[i]);
}
@compute @workgroup_size(64)
fn exact_mul(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x; O[i] = e01_mul(A[i], B[i]);
}
@compute @workgroup_size(64)
fn exact_div(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x; O[i] = e01_div(A[i], B[i]);
}
@compute @workgroup_size(64)
fn exact_sqrt(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x; O[i] = e01_sqrt(A[i]);
}
@compute @workgroup_size(64)
fn exact_fma(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x; O[i] = e01_fma(A[i], B[i], C[i]);
}
@compute @workgroup_size(64)
fn exact_lt(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x; O[i] = e01_lt(A[i], B[i]);
}

@compute @workgroup_size(64)
fn loop_raw_add(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    var xb = (A[i] & 0x007fffffu) | 0x3f800000u;
    let yb = (B[i] & 0x007fffffu) | (117u << 23u);
    for (var k: u32 = 0u; k < params.reps; k = k + 1u) {
        xb = bitcast<u32>(bitcast<f32>(xb) + bitcast<f32>(yb));
    }
    O[i] = xb;
}
@compute @workgroup_size(64)
fn loop_exact_add(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    var xb = (A[i] & 0x007fffffu) | 0x3f800000u;
    let yb = (B[i] & 0x007fffffu) | (117u << 23u);
    for (var k: u32 = 0u; k < params.reps; k = k + 1u) {
        xb = e01_add(xb, yb);
    }
    O[i] = xb;
}
@compute @workgroup_size(64)
fn loop_raw_mul(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    var xb = (A[i] & 0x007fffffu) | 0x3f800000u;
    let yb = (B[i] & 0x000fffffu) | 0x3f800000u;
    for (var k: u32 = 0u; k < params.reps; k = k + 1u) {
        xb = bitcast<u32>(bitcast<f32>(xb) * bitcast<f32>(yb));
    }
    O[i] = xb;
}
@compute @workgroup_size(64)
fn loop_exact_mul(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    var xb = (A[i] & 0x007fffffu) | 0x3f800000u;
    let yb = (B[i] & 0x000fffffu) | 0x3f800000u;
    for (var k: u32 = 0u; k < params.reps; k = k + 1u) {
        xb = e01_mul(xb, yb);
    }
    O[i] = xb;
}
@compute @workgroup_size(64)
fn loop_raw_div(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    var xb = (A[i] & 0x007fffffu) | 0x3f800000u;
    let yb = (B[i] & 0x000fffffu) | 0x3f800000u;
    for (var k: u32 = 0u; k < params.reps; k = k + 1u) {
        xb = bitcast<u32>(bitcast<f32>(xb) / bitcast<f32>(yb));
    }
    O[i] = xb;
}
@compute @workgroup_size(64)
fn loop_exact_div(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    var xb = (A[i] & 0x007fffffu) | 0x3f800000u;
    let yb = (B[i] & 0x000fffffu) | 0x3f800000u;
    for (var k: u32 = 0u; k < params.reps; k = k + 1u) {
        xb = e01_div(xb, yb);
    }
    O[i] = xb;
}
@compute @workgroup_size(64)
fn loop_raw_sqrt(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    var xb = (A[i] & 0x007fffffu) | 0x3f800000u;
    for (var k: u32 = 0u; k < params.reps; k = k + 1u) {
        xb = bitcast<u32>(sqrt(bitcast<f32>(xb)));
    }
    O[i] = xb;
}
@compute @workgroup_size(64)
fn loop_exact_sqrt(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    var xb = (A[i] & 0x007fffffu) | 0x3f800000u;
    for (var k: u32 = 0u; k < params.reps; k = k + 1u) {
        xb = e01_sqrt(xb);
    }
    O[i] = xb;
}
@compute @workgroup_size(64)
fn loop_raw_fma(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    var xb = (A[i] & 0x007fffffu) | 0x3f800000u;
    let yb = (B[i] & 0x00000fffu) | 0x3f7ff000u;
    let zb = (B[i] & 0x80000000u) | (115u << 23u) | (B[i] & 0x7fffffu);
    for (var k: u32 = 0u; k < params.reps; k = k + 1u) {
        xb = bitcast<u32>(fma(bitcast<f32>(xb), bitcast<f32>(yb), bitcast<f32>(zb)));
    }
    O[i] = xb;
}
@compute @workgroup_size(64)
fn loop_exact_fma(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    var xb = (A[i] & 0x007fffffu) | 0x3f800000u;
    let yb = (B[i] & 0x00000fffu) | 0x3f7ff000u;
    let zb = (B[i] & 0x80000000u) | (115u << 23u) | (B[i] & 0x7fffffu);
    for (var k: u32 = 0u; k < params.reps; k = k + 1u) {
        xb = e01_fma(xb, yb, zb);
    }
    O[i] = xb;
}
