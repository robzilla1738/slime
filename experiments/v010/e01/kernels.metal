// E01 shader kernels: raw chip ops and portable exact helpers.
// The exact helpers mirror exact_helpers.h; they use 32-bit float and
// integer operations only, so the same method ports to WGSL.
#include <metal_stdlib>
using namespace metal;

constant uint E01_QNAN = 0x7fc00000u;

inline int e01_is_nan(uint b) { return (b & 0x7f800000u) == 0x7f800000u && (b & 0x7fffffu) != 0; }
inline int e01_is_zero(uint b) { return (b & 0x7fffffffu) == 0; }
inline int e01_is_subnormal(uint b) { return (b & 0x7f800000u) == 0 && (b & 0x7fffffu) != 0; }
inline uint e01_clz(uint x) { return clz(x); }

inline void e01_unpack(uint bits, thread uint &m_out, thread int &e_out) {
    uint ef = (bits >> 23) & 0xffu;
    uint frac = bits & 0x7fffffu;
    if (ef == 0) {
        int sh = int(e01_clz(frac)) - 8;
        m_out = frac << sh;
        e_out = -126 - sh;
    } else {
        m_out = frac | 0x800000u;
        e_out = int(ef) - 127;
    }
}

// ---- portable exact helpers -------------------------------------------------

inline uint e01_add_int(uint a, uint b) {
    if (e01_is_nan(a) || e01_is_nan(b)) return E01_QNAN;
    int sa = int(a >> 31), sb = int(b >> 31);
    uint eaf = (a >> 23) & 0xffu, ebf = (b >> 23) & 0xffu;
    uint fa = a & 0x7fffffu, fb = b & 0x7fffffu;
    if (eaf == 0xffu || ebf == 0xffu) {
        if (eaf == 0xffu && ebf == 0xffu) {
            if (sa != sb) return E01_QNAN;
            return a;
        }
        return eaf == 0xffu ? a : b;
    }
    int za = (eaf == 0 && fa == 0);
    int zb = (ebf == 0 && fb == 0);
    if (za && zb) return uint(sa == sb ? sa : 0) << 31;
    if (za) return b;
    if (zb) return a;

    uint ma, mb;
    int ea, eb;
    e01_unpack(a, ma, ea);
    e01_unpack(b, mb, eb);

    int s_big, s_small, e_big, e_small;
    uint m_big, m_small;
    if (ea > eb || (ea == eb && ma >= mb)) {
        s_big = sa; m_big = ma; e_big = ea;
        s_small = sb; m_small = mb; e_small = eb;
    } else {
        s_big = sb; m_big = mb; e_big = eb;
        s_small = sa; m_small = ma; e_small = ea;
    }
    uint mh = m_big << 3;
    int diff = e_big - e_small;
    uint aligned;
    if (diff <= 3) {
        aligned = m_small << (3 - diff);
    } else {
        int sh = diff - 3;
        if (sh >= 32) {
            aligned = 1;
        } else {
            uint mask = (1u << sh) - 1u;
            uint sticky = (m_small & mask) != 0 ? 1u : 0u;
            aligned = (m_small >> sh) | sticky;
        }
    }
    uint s = (s_big == s_small) ? (mh + aligned) : (mh - aligned);
    if (s == 0) return 0;
    int E = e_big;
    int p = 31 - int(e01_clz(s));
    if (p > 26) {
        uint sticky = s & 1u;
        s = (s >> 1) | sticky;
        E += 1;
    } else if (p < 26) {
        int sh = 26 - p;
        s <<= sh;
        E -= sh;
    }
    int sub = 0;
    if (E < -126) {
        int d = -126 - E;
        if (d >= 32) return uint(s_big) << 31;
        uint mask = (1u << d) - 1u;
        uint sticky = (s & mask) != 0 ? 1u : 0u;
        s = (s >> d) | sticky;
        E = -126;
        sub = 1;
    }
    uint sig = s >> 3;
    uint guard = (s >> 2) & 1u;
    uint sticky = (s & 3u) != 0 ? 1u : 0u;
    if (guard != 0u && (sticky != 0u || (sig & 1u) != 0u)) sig += 1u;
    if (sub != 0 && sig < 0x800000u) return (uint(s_big) << 31) | sig;
    if (sig == 0x1000000u) {
        sig >>= 1;
        E += 1;
    }
    if (E > 127) return (uint(s_big) << 31) | 0x7f800000u;
    uint biased = uint(E + 127);
    return (uint(s_big) << 31) | (biased << 23) | (sig & 0x7fffffu);
}

inline void e01_mul24(uint a, uint b, thread uint &hi, thread uint &lo) {
    uint ah = a >> 16, al = a & 0xffffu;
    uint bh = b >> 16, bl = b & 0xffffu;
    uint low = al * bl;
    uint mid = ah * bl + al * bh;
    uint x = mid << 16;
    uint carry = (low + x < low) ? 1u : 0u;
    lo = low + x;
    hi = ah * bh + (mid >> 16) + carry;
}

inline uint e01_mul_int(uint a, uint b) {
    if (e01_is_nan(a) || e01_is_nan(b)) return E01_QNAN;
    int sign = int((a ^ b) >> 31);
    uint eaf = (a >> 23) & 0xffu, ebf = (b >> 23) & 0xffu;
    uint fa = a & 0x7fffffu, fb = b & 0x7fffffu;
    if (eaf == 0xffu || ebf == 0xffu) {
        int za = (eaf == 0 && fa == 0);
        int zb = (ebf == 0 && fb == 0);
        if ((eaf == 0xffu && zb) || (ebf == 0xffu && za)) return E01_QNAN;
        return (uint(sign) << 31) | 0x7f800000u;
    }
    if ((eaf == 0 && fa == 0) || (ebf == 0 && fb == 0)) return uint(sign) << 31;
    uint ma, mb;
    int ea, eb;
    e01_unpack(a, ma, ea);
    e01_unpack(b, mb, eb);
    uint hi, lo;
    e01_mul24(ma, mb, hi, lo);
    int E;
    if ((hi & 0x8000u) != 0u) {
        E = ea + eb + 1;
    } else {
        hi = (hi << 1) | (lo >> 31);
        lo <<= 1;
        E = ea + eb;
    }
    int sub = 0;
    if (E < -126) {
        int d = -126 - E;
        if (d > 24) return uint(sign) << 31;
        uint sticky = (lo & ((1u << d) - 1u)) != 0 ? 1u : 0u;
        uint new_lo = (lo >> d) | (hi << (32 - d));
        uint new_hi = hi >> d;
        if (sticky != 0u) new_lo |= 1u;
        hi = new_hi;
        lo = new_lo;
        E = -126;
        sub = 1;
    }
    uint sig = (hi << 8) | (lo >> 24);
    uint guard = (lo >> 23) & 1u;
    uint sticky = (lo & 0x7fffffu) != 0 ? 1u : 0u;
    if (guard != 0u && (sticky != 0u || (sig & 1u) != 0u)) sig += 1u;
    if (sub != 0 && sig < 0x800000u) return (uint(sign) << 31) | sig;
    if (sig == 0x1000000u) {
        sig >>= 1;
        E += 1;
    }
    if (E > 127) return (uint(sign) << 31) | 0x7f800000u;
    uint biased = uint(E + 127);
    return (uint(sign) << 31) | (biased << 23) | (sig & 0x7fffffu);
}

inline void e01_shr_sticky64(thread uint &hi, thread uint &lo, int d) {
    if (d <= 0) return;
    uint h = hi, l = lo;
    if (d >= 64) {
        hi = 0;
        lo = 1;
        return;
    }
    if (d >= 32) {
        int sh = d - 32;
        uint sticky = (l != 0) ? 1u : 0u;
        uint nl;
        if (sh == 0) {
            nl = h;
        } else {
            sticky = sticky | (((h & ((1u << sh) - 1u)) != 0) ? 1u : 0u);
            nl = h >> sh;
        }
        if (sticky != 0u) nl |= 1u;
        hi = 0;
        lo = nl;
    } else {
        uint sticky = (l & ((1u << d) - 1u)) != 0 ? 1u : 0u;
        uint nl = (l >> d) | (h << (32 - d));
        uint nh = h >> d;
        if (sticky != 0u) nl |= 1u;
        hi = nh;
        lo = nl;
    }
}

inline void e01_shl64(thread uint &hi, thread uint &lo, int sh) {
    if (sh <= 0) return;
    uint h = hi, l = lo;
    if (sh >= 64) {
        hi = 0;
        lo = 0;
    } else if (sh >= 32) {
        hi = l << (sh - 32);
        lo = 0;
    } else {
        hi = (h << sh) | (l >> (32 - sh));
        lo = l << sh;
    }
}

inline uint e01_fma_int(uint a, uint b, uint c) {
    if (e01_is_nan(a) || e01_is_nan(b) || e01_is_nan(c)) return E01_QNAN;
    int sa = int(a >> 31), sb = int(b >> 31), sc = int(c >> 31);
    uint eaf = (a >> 23) & 0xffu, ebf = (b >> 23) & 0xffu, ecf = (c >> 23) & 0xffu;
    uint fa = a & 0x7fffffu, fb = b & 0x7fffffu, fc = c & 0x7fffffu;
    if (eaf == 0xffu || ebf == 0xffu) {
        int za = (eaf == 0 && fa == 0);
        int zb = (ebf == 0 && fb == 0);
        if ((eaf == 0xffu && zb) || (ebf == 0xffu && za)) return E01_QNAN;
        int psign = sa ^ sb;
        if (ecf == 0xffu) {
            if (sc != psign) return E01_QNAN;
            return (uint(psign) << 31) | 0x7f800000u;
        }
        return (uint(psign) << 31) | 0x7f800000u;
    }
    if (ecf == 0xffu) return c;
    int za = (eaf == 0 && fa == 0);
    int zb = (ebf == 0 && fb == 0);
    int zc = (ecf == 0 && fc == 0);
    if (za != 0 || zb != 0) {
        if (zc != 0) {
            int ps = sa ^ sb;
            return uint(ps == sc ? ps : 0) << 31;
        }
        return c;
    }
    if (zc != 0) return e01_mul_int(a, b);

    uint ma, mb, mc;
    int ea, eb, ec;
    e01_unpack(a, ma, ea);
    e01_unpack(b, mb, eb);
    e01_unpack(c, mc, ec);
    int psign = sa ^ sb;

    uint ph, pl;
    e01_mul24(ma, mb, ph, pl);
    int ep;
    if ((ph & 0x8000u) != 0u) {
        ep = ea + eb + 1;
    } else {
        ph = (ph << 1) | (pl >> 31);
        pl <<= 1;
        ep = ea + eb;
    }
    uint xph = (ph << 16) | (pl >> 16);
    uint xpl = pl << 16;
    uint xch = mc << 8;
    uint xcl = 0;

    int c_bigger = (ec > ep) ? 1 : 0;
    if (ec == ep) {
        if (xch > xph || (xch == xph && xcl > xpl)) c_bigger = 1;
    }
    int s_big, s_small, E_big, E_small;
    uint bh, bl, sh, sl;
    if (c_bigger != 0) {
        s_big = sc; E_big = ec; bh = xch; bl = xcl;
        s_small = psign; E_small = ep; sh = xph; sl = xpl;
    } else {
        s_big = psign; E_big = ep; bh = xph; bl = xpl;
        s_small = sc; E_small = ec; sh = xch; sl = xcl;
    }
    if (s_big != s_small && E_big == E_small && bh == sh && bl == sl) {
        return 0;
    }
    e01_shr_sticky64(sh, sl, E_big - E_small);
    uint rh, rl;
    int E = E_big;
    if (s_big == s_small) {
        uint lo_sum = bl + sl;
        uint carry1 = (lo_sum < bl) ? 1u : 0u;
        uint hi0 = bh + sh;
        uint ov1 = (hi0 < bh) ? 1u : 0u;
        uint hi_sum = hi0 + carry1;
        uint ov2 = (hi_sum < hi0) ? 1u : 0u;
        int carryout = int(ov1 | ov2);
        rh = hi_sum;
        rl = lo_sum;
        if (carryout != 0) {
            uint dropped = rl & 1u;
            uint new_lo = (rl >> 1) | (rh << 31);
            uint new_hi = (rh >> 1) | 0x80000000u;
            if (dropped != 0u) new_lo |= 1u;
            rh = new_hi;
            rl = new_lo;
            E += 1;
        }
    } else {
        uint borrow = (bl < sl) ? 1u : 0u;
        rl = bl - sl;
        rh = bh - sh - borrow;
    }
    if (rh == 0 && rl == 0) return 0;
    int p = (rh != 0) ? (63 - int(e01_clz(rh))) : (31 - int(e01_clz(rl)));
    if (p < 63) {
        int shl = 63 - p;
        e01_shl64(rh, rl, shl);
        E -= shl;
    }
    int sub = 0;
    if (E < -126) {
        int d = -126 - E;
        if (d >= 25) return uint(s_big) << 31;
        e01_shr_sticky64(rh, rl, d);
        E = -126;
        sub = 1;
    }
    uint sig = rh >> 8;
    uint guard = (rh >> 7) & 1u;
    uint sticky = ((rh & 0x7fu) != 0 || rl != 0) ? 1u : 0u;
    if (guard != 0u && (sticky != 0u || (sig & 1u) != 0u)) sig += 1u;
    if (sub != 0 && sig < 0x800000u) return (uint(s_big) << 31) | sig;
    if (sig == 0x1000000u) {
        sig >>= 1;
        E += 1;
    }
    if (E > 127) return (uint(s_big) << 31) | 0x7f800000u;
    uint biased = uint(E + 127);
    return (uint(s_big) << 31) | (biased << 23) | (sig & 0x7fffffu);
}

inline uint e01_sqrt_int(uint a) {
    if (e01_is_nan(a)) return E01_QNAN;
    if (e01_is_zero(a)) return a;
    if ((a >> 31) != 0u) return E01_QNAN;
    uint eaf = (a >> 23) & 0xffu;
    if (eaf == 0xffu) return a;
    uint frac = a & 0x7fffffu;
    uint m;
    int e;
    if (eaf == 0u) {
        int sh = int(e01_clz(frac)) - 8;
        m = frac << sh;
        e = -126 - sh;
    } else {
        m = frac | 0x800000u;
        e = int(eaf) - 127;
    }
    int E = e - 23;
    uint m2 = m;
    if ((E & 1) != 0) {
        m2 = m << 1;
        E -= 1;
    }
    int H = E / 2;
    uint n_hi = m2 >> 6;
    uint n_lo = m2 << 26;
    uint rem = 0, q = 0;
    for (int i = 25; i >= 0; i--) {
        int sh = 2 * i;
        uint pair = (sh >= 32) ? ((n_hi >> (sh - 32)) & 3u) : ((n_lo >> sh) & 3u);
        rem = (rem << 2) | pair;
        uint trial = (q << 2) | 1u;
        q <<= 1;
        if (rem >= trial) {
            rem -= trial;
            q |= 1u;
        }
    }
    int k = 31 - int(e01_clz(q));
    int eout = k + (H - 13);
    int shift = k - 23;
    uint sig = q >> shift;
    uint guard = (q >> (shift - 1)) & 1u;
    uint sticky = (((q & ((1u << (shift - 1)) - 1u)) != 0) || (rem != 0)) ? 1u : 0u;
    if (guard != 0u && (sticky != 0u || (sig & 1u) != 0u)) sig += 1u;
    if (sig == 0x1000000u) {
        sig >>= 1;
        eout += 1;
    }
    uint biased = uint(eout + 127);
    return (biased << 23) | (sig & 0x7fffffu);
}

inline uint e01_lt_int(uint a, uint b) {
    if (e01_is_nan(a) || e01_is_nan(b)) return 0;
    if (e01_is_zero(a) && e01_is_zero(b)) return 0;
    int sa = int(a >> 31), sb = int(b >> 31);
    if (sa != sb) return uint(sa == 1);
    uint ma = a & 0x7fffffffu, mb = b & 0x7fffffffu;
    return uint(sa != 0 ? (ma > mb) : (ma < mb));
}

// Raw device operations used by the fast paths and by exact division's
// reciprocal estimate.
inline uint e01_dev_div(uint a, uint b) {
    return as_type<uint>(as_type<float>(a) / as_type<float>(b));
}
inline uint e01_dev_mul(uint a, uint b) {
    return as_type<uint>(as_type<float>(a) * as_type<float>(b));
}

inline uint e01_div(uint a, uint b) {
    if (e01_is_nan(a) || e01_is_nan(b)) return E01_QNAN;
    uint x = a & 0x7fffffffu;
    uint y = b & 0x7fffffffu;
    uint sign = (a ^ b) & 0x80000000u;
    uint inf = 0x7f800000u;
    if (x > inf || y > inf || (x == y && (x == 0u || x == inf))) {
        return sign | 0x7fc00000u;
    }
    if (x == inf || y == 0u) return sign | inf;
    if (x == 0u || y == inf) return sign;

    uint hidden = 0x800000u;
    uint sx = (x < hidden) ? (e01_clz(x) - 8u) : 0u;
    uint sy = (y < hidden) ? (e01_clz(y) - 8u) : 0u;
    uint mx = ((x << sx) & 0x7fffffu) | hidden;
    uint my = ((y << sy) & 0x7fffffu) | hidden;
    uint extra = (mx < my) ? 1u : 0u;
    int efield_x = int(x >> 23);
    int efield_y = int(y >> 23);
    int exp_hi_x = efield_x > 1 ? efield_x : 1;
    int exp_hi_y = efield_y > 1 ? efield_y : 1;
    int exponent = exp_hi_x - exp_hi_y + 127 - int(sx) + int(sy) - int(extra);
    if (exponent > 254) return sign | inf;
    if (exponent < -23) return sign;

    uint numerator = mx << extra;
    uint my_f_bits = as_type<uint>(float(my));
    uint recip_bits = e01_dev_div(0x3f800000u, my_f_bits);
    uint scale_bits = 0x4b000000u; // 8388608.0f
    uint num_f_bits = as_type<uint>(float(numerator));
    uint scaled_bits = e01_dev_mul(num_f_bits, scale_bits);
    uint prod_bits = e01_dev_mul(scaled_bits, recip_bits);
    uint estimate = uint(as_type<float>(prod_bits));
    uint residual = (numerator << 23u) - estimate * my;
    int residual_i = int(residual);
    uint res_bits = as_type<uint>(float(residual_i));
    uint corr_prod_bits = e01_dev_mul(res_bits, recip_bits);
    float corr_f = as_type<float>(corr_prod_bits);
    int correction = int(corr_f >= 0.0f ? (corr_f + 0.5f) : (corr_f - 0.5f));
    int rest = residual_i - correction * int(my);
    int q = int(estimate) + correction - (rest < 0 ? 1 : 0);
    int r = (rest < 0) ? (rest + int(my)) : rest;

    uint shift = uint((1 - exponent) > 0 ? (1 - exponent) : 0);
    uint kept = uint(q) >> shift;
    uint lost = uint(q) & ((1u << shift) - 1u);
    uint halfway = 1u << shift;
    uint twice = (shift != 0u) ? (lost * 2u) : (uint(r) * 2u);
    uint limit = (shift != 0u) ? halfway : my;
    uint sticky = (shift != 0u) && (r != 0) ? 1u : 0u;
    uint up = (twice > limit || (twice == limit && (sticky != 0u || (kept & 1u) != 0u))) ? 1u : 0u;
    uint base = uint(exponent - 1 > 0 ? exponent - 1 : 0) << 23u;
    return sign | (base + kept + up);
}

inline uint e01_add(uint a, uint b) {
    if (e01_is_subnormal(a) || e01_is_subnormal(b)) return e01_add_int(a, b);
    uint r = as_type<uint>(as_type<float>(a) + as_type<float>(b));
    if ((r & 0x7f800000u) <= 0x00800000u) return e01_add_int(a, b);
    return r;
}
inline uint e01_mul(uint a, uint b) {
    if (e01_is_subnormal(a) || e01_is_subnormal(b)) return e01_mul_int(a, b);
    uint r = as_type<uint>(as_type<float>(a) * as_type<float>(b));
    if ((r & 0x7f800000u) <= 0x00800000u) return e01_mul_int(a, b);
    return r;
}
inline uint e01_fma(uint a, uint b, uint c) {
    if (e01_is_subnormal(a) || e01_is_subnormal(b) || e01_is_subnormal(c))
        return e01_fma_int(a, b, c);
    uint r = as_type<uint>(fma(as_type<float>(a), as_type<float>(b), as_type<float>(c)));
    if ((r & 0x7f800000u) <= 0x00800000u) return e01_fma_int(a, b, c);
    return r;
}
inline uint e01_sqrt(uint a) { return e01_sqrt_int(a); }
inline uint e01_lt(uint a, uint b) {
    if (e01_is_subnormal(a) || e01_is_subnormal(b)) return e01_lt_int(a, b);
    return (as_type<float>(a) < as_type<float>(b)) ? 1u : 0u;
}

// Chip-native exact paths for Apple Metal: safe `/` and precise sqrt are
// correctly rounded for normal inputs (measured), so only subnormal cases
// take the portable fallback. native_div requires safe math mode.
inline uint e01_native_div(uint a, uint b) {
    if (e01_is_subnormal(a) || e01_is_subnormal(b)) return e01_div(a, b);
    uint r = as_type<uint>(as_type<float>(a) / as_type<float>(b));
    if ((r & 0x7f800000u) <= 0x00800000u) return e01_div(a, b);
    return r;
}
inline uint e01_native_sqrt(uint a) {
    if (e01_is_subnormal(a)) return e01_sqrt_int(a);
    return as_type<uint>(metal::precise::sqrt(as_type<float>(a)));
}

// ---- verification kernels ---------------------------------------------------

#define K_BINARY(name, expr) \
kernel void name(device const uint *a [[buffer(0)]], device const uint *b [[buffer(1)]], \
                 device uint *o [[buffer(2)]], uint gid [[thread_position_in_grid]]) { \
    o[gid] = (expr); \
}

K_BINARY(raw_add, as_type<uint>(as_type<float>(a[gid]) + as_type<float>(b[gid])))
K_BINARY(raw_mul, as_type<uint>(as_type<float>(a[gid]) * as_type<float>(b[gid])))
K_BINARY(raw_div, as_type<uint>(as_type<float>(a[gid]) / as_type<float>(b[gid])))
K_BINARY(raw_lt, (as_type<float>(a[gid]) < as_type<float>(b[gid])) ? 1u : 0u)
K_BINARY(exact_add, e01_add(a[gid], b[gid]))
K_BINARY(exact_mul, e01_mul(a[gid], b[gid]))
K_BINARY(exact_div, e01_div(a[gid], b[gid]))
K_BINARY(exact_lt, e01_lt(a[gid], b[gid]))

kernel void raw_sqrt(device const uint *a [[buffer(0)]], device uint *o [[buffer(2)]],
                     uint gid [[thread_position_in_grid]]) {
    o[gid] = as_type<uint>(sqrt(as_type<float>(a[gid])));
}
kernel void raw_sqrt_precise(device const uint *a [[buffer(0)]], device uint *o [[buffer(2)]],
                             uint gid [[thread_position_in_grid]]) {
    o[gid] = as_type<uint>(metal::precise::sqrt(as_type<float>(a[gid])));
}
kernel void exact_sqrt(device const uint *a [[buffer(0)]], device uint *o [[buffer(2)]],
                       uint gid [[thread_position_in_grid]]) {
    o[gid] = e01_sqrt(a[gid]);
}
kernel void native_div(device const uint *a [[buffer(0)]], device const uint *b [[buffer(1)]],
                       device uint *o [[buffer(2)]], uint gid [[thread_position_in_grid]]) {
    o[gid] = e01_native_div(a[gid], b[gid]);
}
kernel void native_sqrt(device const uint *a [[buffer(0)]], device uint *o [[buffer(2)]],
                        uint gid [[thread_position_in_grid]]) {
    o[gid] = e01_native_sqrt(a[gid]);
}
kernel void raw_fma(device const uint *a [[buffer(0)]], device const uint *b [[buffer(1)]],
                    device const uint *c [[buffer(2)]], device uint *o [[buffer(3)]],
                    uint gid [[thread_position_in_grid]]) {
    o[gid] = as_type<uint>(fma(as_type<float>(a[gid]), as_type<float>(b[gid]), as_type<float>(c[gid])));
}
kernel void exact_fma(device const uint *a [[buffer(0)]], device const uint *b [[buffer(1)]],
                      device const uint *c [[buffer(2)]], device uint *o [[buffer(3)]],
                      uint gid [[thread_position_in_grid]]) {
    o[gid] = e01_fma(a[gid], b[gid], c[gid]);
}
kernel void raw_sum_left(device const uint *a [[buffer(0)]], device const uint *b [[buffer(1)]],
                         device const uint *c [[buffer(2)]], device uint *o [[buffer(3)]],
                         uint gid [[thread_position_in_grid]]) {
    float x = as_type<float>(a[gid]);
    float y = as_type<float>(b[gid]);
    float z = as_type<float>(c[gid]);
    o[gid] = as_type<uint>((x + y) + z);
}
kernel void raw_sum_right(device const uint *a [[buffer(0)]], device const uint *b [[buffer(1)]],
                          device const uint *c [[buffer(2)]], device uint *o [[buffer(3)]],
                          uint gid [[thread_position_in_grid]]) {
    float x = as_type<float>(a[gid]);
    float y = as_type<float>(b[gid]);
    float z = as_type<float>(c[gid]);
    o[gid] = as_type<uint>(x + (y + z));
}

// ---- throughput loop kernels ------------------------------------------------

kernel void loop_raw_add(device const uint *a [[buffer(0)]], device const uint *b [[buffer(1)]],
                         device uint *o [[buffer(2)]], constant uint &reps [[buffer(3)]],
                         uint gid [[thread_position_in_grid]]) {
    uint xb = (a[gid] & 0x007fffffu) | 0x3f800000u;
    uint yb = (b[gid] & 0x007fffffu) | (117u << 23u);
    for (uint k = 0; k < reps; k++) {
        xb = as_type<uint>(as_type<float>(xb) + as_type<float>(yb));
    }
    o[gid] = xb;
}
kernel void loop_exact_add(device const uint *a [[buffer(0)]], device const uint *b [[buffer(1)]],
                           device uint *o [[buffer(2)]], constant uint &reps [[buffer(3)]],
                           uint gid [[thread_position_in_grid]]) {
    uint xb = (a[gid] & 0x007fffffu) | 0x3f800000u;
    uint yb = (b[gid] & 0x007fffffu) | (117u << 23u);
    for (uint k = 0; k < reps; k++) {
        xb = e01_add(xb, yb);
    }
    o[gid] = xb;
}
kernel void loop_raw_mul(device const uint *a [[buffer(0)]], device const uint *b [[buffer(1)]],
                         device uint *o [[buffer(2)]], constant uint &reps [[buffer(3)]],
                         uint gid [[thread_position_in_grid]]) {
    uint xb = (a[gid] & 0x007fffffu) | 0x3f800000u;
    uint yb = (b[gid] & 0x000fffffu) | 0x3f800000u;
    for (uint k = 0; k < reps; k++) {
        xb = as_type<uint>(as_type<float>(xb) * as_type<float>(yb));
    }
    o[gid] = xb;
}
kernel void loop_exact_mul(device const uint *a [[buffer(0)]], device const uint *b [[buffer(1)]],
                           device uint *o [[buffer(2)]], constant uint &reps [[buffer(3)]],
                           uint gid [[thread_position_in_grid]]) {
    uint xb = (a[gid] & 0x007fffffu) | 0x3f800000u;
    uint yb = (b[gid] & 0x000fffffu) | 0x3f800000u;
    for (uint k = 0; k < reps; k++) {
        xb = e01_mul(xb, yb);
    }
    o[gid] = xb;
}
kernel void loop_raw_div(device const uint *a [[buffer(0)]], device const uint *b [[buffer(1)]],
                         device uint *o [[buffer(2)]], constant uint &reps [[buffer(3)]],
                         uint gid [[thread_position_in_grid]]) {
    uint xb = (a[gid] & 0x007fffffu) | 0x3f800000u;
    uint yb = (b[gid] & 0x000fffffu) | 0x3f800000u;
    for (uint k = 0; k < reps; k++) {
        xb = as_type<uint>(as_type<float>(xb) / as_type<float>(yb));
    }
    o[gid] = xb;
}
kernel void loop_exact_div(device const uint *a [[buffer(0)]], device const uint *b [[buffer(1)]],
                           device uint *o [[buffer(2)]], constant uint &reps [[buffer(3)]],
                           uint gid [[thread_position_in_grid]]) {
    uint xb = (a[gid] & 0x007fffffu) | 0x3f800000u;
    uint yb = (b[gid] & 0x000fffffu) | 0x3f800000u;
    for (uint k = 0; k < reps; k++) {
        xb = e01_div(xb, yb);
    }
    o[gid] = xb;
}
kernel void loop_raw_sqrt(device const uint *a [[buffer(0)]], device uint *o [[buffer(2)]],
                          constant uint &reps [[buffer(3)]], uint gid [[thread_position_in_grid]]) {
    uint xb = (a[gid] & 0x007fffffu) | 0x3f800000u;
    for (uint k = 0; k < reps; k++) {
        xb = as_type<uint>(sqrt(as_type<float>(xb)));
    }
    o[gid] = xb;
}
kernel void loop_exact_sqrt(device const uint *a [[buffer(0)]], device uint *o [[buffer(2)]],
                            constant uint &reps [[buffer(3)]], uint gid [[thread_position_in_grid]]) {
    uint xb = (a[gid] & 0x007fffffu) | 0x3f800000u;
    for (uint k = 0; k < reps; k++) {
        xb = e01_sqrt(xb);
    }
    o[gid] = xb;
}
kernel void loop_raw_fma(device const uint *a [[buffer(0)]], device const uint *b [[buffer(1)]],
                         device const uint *c [[buffer(2)]], device uint *o [[buffer(3)]],
                         constant uint &reps [[buffer(4)]], uint gid [[thread_position_in_grid]]) {
    uint xb = (a[gid] & 0x007fffffu) | 0x3f800000u;
    uint yb = (b[gid] & 0x00000fffu) | 0x3f7ff000u;
    uint zb = (b[gid] & 0x80000000u) | (115u << 23u) | (b[gid] & 0x7fffffu);
    for (uint k = 0; k < reps; k++) {
        xb = as_type<uint>(fma(as_type<float>(xb), as_type<float>(yb), as_type<float>(zb)));
    }
    o[gid] = xb;
}
kernel void loop_exact_fma(device const uint *a [[buffer(0)]], device const uint *b [[buffer(1)]],
                           device const uint *c [[buffer(2)]], device uint *o [[buffer(3)]],
                           constant uint &reps [[buffer(4)]], uint gid [[thread_position_in_grid]]) {
    uint xb = (a[gid] & 0x007fffffu) | 0x3f800000u;
    uint yb = (b[gid] & 0x00000fffu) | 0x3f7ff000u;
    uint zb = (b[gid] & 0x80000000u) | (115u << 23u) | (b[gid] & 0x7fffffu);
    for (uint k = 0; k < reps; k++) {
        xb = e01_fma(xb, yb, zb);
    }
    o[gid] = xb;
}
kernel void loop_native_div(device const uint *a [[buffer(0)]], device const uint *b [[buffer(1)]],
                            device uint *o [[buffer(2)]], constant uint &reps [[buffer(3)]],
                            uint gid [[thread_position_in_grid]]) {
    uint xb = (a[gid] & 0x007fffffu) | 0x3f800000u;
    uint yb = (b[gid] & 0x000fffffu) | 0x3f800000u;
    for (uint k = 0; k < reps; k++) {
        xb = e01_native_div(xb, yb);
    }
    o[gid] = xb;
}
kernel void loop_native_sqrt(device const uint *a [[buffer(0)]], device uint *o [[buffer(2)]],
                             constant uint &reps [[buffer(3)]], uint gid [[thread_position_in_grid]]) {
    uint xb = (a[gid] & 0x007fffffu) | 0x3f800000u;
    for (uint k = 0; k < reps; k++) {
        xb = e01_native_sqrt(xb);
    }
    o[gid] = xb;
}
