// E01 portable exact binary32 helpers (u32/f32 operations only).
//
// These mirror the shader helpers in kernels.metal and (optionally) WGSL.
// They use no 64-bit integers and no host floating point, so the same method
// runs on a WebGPU-class device. The software device in software_device.c
// runs these helpers against modeled GPU primitives.
#ifndef E01_EXACT_HELPERS_H
#define E01_EXACT_HELPERS_H

#include <stdint.h>

#define EX_QNAN 0x7fc00000u

typedef struct E01Device {
    uint32_t (*add)(uint32_t, uint32_t, void *);
    uint32_t (*mul)(uint32_t, uint32_t, void *);
    uint32_t (*div)(uint32_t, uint32_t, void *);
    uint32_t (*sqrt)(uint32_t, void *);
    uint32_t (*fma)(uint32_t, uint32_t, uint32_t, void *);
    uint32_t (*lt)(uint32_t, uint32_t, void *);
    void *ctx;
} E01Device;

static inline uint32_t ex_f2b(float f) {
    uint32_t b;
    __builtin_memcpy(&b, &f, sizeof(b));
    return b;
}
static inline float ex_b2f(uint32_t b) {
    float f;
    __builtin_memcpy(&f, &b, sizeof(f));
    return f;
}
static inline int ex_is_nan(uint32_t b) {
    return (b & 0x7f800000u) == 0x7f800000u && (b & 0x7fffffu) != 0;
}
static inline int ex_is_inf(uint32_t b) {
    return (b & 0x7fffffffu) == 0x7f800000u;
}
static inline int ex_is_zero(uint32_t b) { return (b & 0x7fffffffu) == 0; }
static inline int ex_is_subnormal(uint32_t b) {
    return (b & 0x7f800000u) == 0 && (b & 0x7fffffu) != 0;
}
static inline uint32_t ex_clz(uint32_t x) {
    return x ? (uint32_t)__builtin_clz(x) : 32u;
}

// Normalize a finite nonzero value into 24-bit significand m and unbiased
// leading-bit exponent e (value = m * 2^(e-23)).
static inline void ex_unpack(uint32_t bits, uint32_t *m_out, int *e_out) {
    uint32_t ef = (bits >> 23) & 0xffu;
    uint32_t frac = bits & 0x7fffffu;
    if (ef == 0) {
        int sh = (int)ex_clz(frac) - 8;
        *m_out = frac << sh;
        *e_out = -126 - sh;
    } else {
        *m_out = frac | 0x800000u;
        *e_out = (int)ef - 127;
    }
}

// Exact RN addition for all binary32 inputs (u32 arithmetic only).
static inline uint32_t ex_add_int(uint32_t a, uint32_t b) {
    if (ex_is_nan(a) || ex_is_nan(b)) return EX_QNAN;
    int sa = (int)(a >> 31), sb = (int)(b >> 31);
    uint32_t eaf = (a >> 23) & 0xffu, ebf = (b >> 23) & 0xffu;
    uint32_t fa = a & 0x7fffffu, fb = b & 0x7fffffu;
    if (eaf == 0xffu || ebf == 0xffu) {
        if (eaf == 0xffu && ebf == 0xffu) {
            if (sa != sb) return EX_QNAN;
            return a;
        }
        return eaf == 0xffu ? a : b;
    }
    int za = eaf == 0 && fa == 0;
    int zb = ebf == 0 && fb == 0;
    if (za && zb) return (uint32_t)(sa == sb ? sa : 0) << 31;
    if (za) return b;
    if (zb) return a;

    uint32_t ma, mb;
    int ea, eb;
    ex_unpack(a, &ma, &ea);
    ex_unpack(b, &mb, &eb);

    int s_big, s_small, e_big, e_small;
    uint32_t m_big, m_small;
    if (ea > eb || (ea == eb && ma >= mb)) {
        s_big = sa; m_big = ma; e_big = ea;
        s_small = sb; m_small = mb; e_small = eb;
    } else {
        s_big = sb; m_big = mb; e_big = eb;
        s_small = sa; m_small = ma; e_small = ea;
    }
    uint32_t mh = m_big << 3;
    int diff = e_big - e_small;
    uint32_t aligned;
    if (diff <= 3) {
        aligned = m_small << (3 - diff);
    } else {
        int sh = diff - 3;
        if (sh >= 32) {
            aligned = 1;
        } else {
            uint32_t mask = (1u << sh) - 1u;
            uint32_t sticky = (m_small & mask) != 0;
            aligned = (m_small >> sh) | sticky;
        }
    }
    uint32_t s = (s_big == s_small) ? (mh + aligned) : (mh - aligned);
    if (s == 0) return 0; // exact cancellation -> +0
    int E = e_big;
    int p = 31 - (int)ex_clz(s);
    if (p > 26) {
        uint32_t sticky = s & 1u;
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
        if (d >= 32) return (uint32_t)s_big << 31;
        uint32_t mask = (1u << d) - 1u;
        uint32_t sticky = (s & mask) != 0;
        s = (s >> d) | sticky;
        E = -126;
        sub = 1;
    }
    uint32_t sig = s >> 3;
    uint32_t guard = (s >> 2) & 1u;
    uint32_t sticky = (s & 3u) != 0;
    if (guard && (sticky || (sig & 1u))) sig += 1u;
    if (sub && sig < 0x800000u) return ((uint32_t)s_big << 31) | sig;
    if (sig == 0x1000000u) {
        sig >>= 1;
        E += 1;
    }
    if (E > 127) return ((uint32_t)s_big << 31) | 0x7f800000u;
    uint32_t biased = (uint32_t)(E + 127);
    return ((uint32_t)s_big << 31) | (biased << 23) | (sig & 0x7fffffu);
}

// 24x24 -> 48-bit product in hi (16 bits) : lo (32 bits).
static inline void ex_mul24(uint32_t a, uint32_t b, uint32_t *hi, uint32_t *lo) {
    uint32_t ah = a >> 16, al = a & 0xffffu;
    uint32_t bh = b >> 16, bl = b & 0xffffu;
    uint32_t low = al * bl;
    uint32_t mid = ah * bl + al * bh;
    uint32_t x = mid << 16;
    uint32_t carry = (low + x < low) ? 1u : 0u;
    *lo = low + x;
    *hi = ah * bh + (mid >> 16) + carry;
}

static inline uint32_t ex_mul_int(uint32_t a, uint32_t b) {
    if (ex_is_nan(a) || ex_is_nan(b)) return EX_QNAN;
    int sign = (int)((a ^ b) >> 31);
    uint32_t eaf = (a >> 23) & 0xffu, ebf = (b >> 23) & 0xffu;
    uint32_t fa = a & 0x7fffffu, fb = b & 0x7fffffu;
    if (eaf == 0xffu || ebf == 0xffu) {
        int za = eaf == 0 && fa == 0;
        int zb = ebf == 0 && fb == 0;
        if ((eaf == 0xffu && zb) || (ebf == 0xffu && za)) return EX_QNAN;
        return ((uint32_t)sign << 31) | 0x7f800000u;
    }
    if ((eaf == 0 && fa == 0) || (ebf == 0 && fb == 0)) return (uint32_t)sign << 31;
    uint32_t ma, mb;
    int ea, eb;
    ex_unpack(a, &ma, &ea);
    ex_unpack(b, &mb, &eb);
    uint32_t hi, lo;
    ex_mul24(ma, mb, &hi, &lo);
    int E;
    if (hi & 0x8000u) {
        E = ea + eb + 1;
    } else {
        hi = (hi << 1) | (lo >> 31);
        lo <<= 1;
        E = ea + eb;
    }
    int sub = 0;
    if (E < -126) {
        int d = -126 - E;
        if (d > 24) return (uint32_t)sign << 31;
        uint32_t sticky = (lo & ((1u << d) - 1u)) != 0;
        uint32_t new_lo = (lo >> d) | (hi << (32 - d));
        uint32_t new_hi = hi >> d;
        if (sticky) new_lo |= 1u;
        hi = new_hi;
        lo = new_lo;
        E = -126;
        sub = 1;
    }
    uint32_t sig = (hi << 8) | (lo >> 24);
    uint32_t guard = (lo >> 23) & 1u;
    uint32_t sticky = (lo & 0x7fffffu) != 0;
    if (guard && (sticky || (sig & 1u))) sig += 1u;
    if (sub && sig < 0x800000u) return ((uint32_t)sign << 31) | sig;
    if (sig == 0x1000000u) {
        sig >>= 1;
        E += 1;
    }
    if (E > 127) return ((uint32_t)sign << 31) | 0x7f800000u;
    uint32_t biased = (uint32_t)(E + 127);
    return ((uint32_t)sign << 31) | (biased << 23) | (sig & 0x7fffffu);
}

static inline void ex_shr_sticky64(uint32_t *hi, uint32_t *lo, int d) {
    if (d <= 0) return;
    uint32_t h = *hi, l = *lo;
    if (d >= 64) {
        *hi = 0;
        *lo = 1;
        return;
    }
    if (d >= 32) {
        int sh = d - 32;
        uint32_t sticky = (l != 0);
        uint32_t nl;
        if (sh == 0) {
            nl = h;
        } else {
            sticky = sticky || ((h & ((1u << sh) - 1u)) != 0);
            nl = h >> sh;
        }
        if (sticky) nl |= 1u;
        *hi = 0;
        *lo = nl;
    } else {
        uint32_t sticky = (l & ((1u << d) - 1u)) != 0;
        uint32_t nl = (l >> d) | (h << (32 - d));
        uint32_t nh = h >> d;
        if (sticky) nl |= 1u;
        *hi = nh;
        *lo = nl;
    }
}

static inline void ex_shl64(uint32_t *hi, uint32_t *lo, int sh) {
    if (sh <= 0) return;
    uint32_t h = *hi, l = *lo;
    if (sh >= 64) {
        *hi = 0;
        *lo = 0;
    } else if (sh >= 32) {
        *hi = l << (sh - 32);
        *lo = 0;
    } else {
        *hi = (h << sh) | (l >> (32 - sh));
        *lo = l << sh;
    }
}

static inline uint32_t ex_fma_int(uint32_t a, uint32_t b, uint32_t c) {
    if (ex_is_nan(a) || ex_is_nan(b) || ex_is_nan(c)) return EX_QNAN;
    int sa = (int)(a >> 31), sb = (int)(b >> 31), sc = (int)(c >> 31);
    uint32_t eaf = (a >> 23) & 0xffu, ebf = (b >> 23) & 0xffu, ecf = (c >> 23) & 0xffu;
    uint32_t fa = a & 0x7fffffu, fb = b & 0x7fffffu, fc = c & 0x7fffffu;
    if (eaf == 0xffu || ebf == 0xffu) {
        int za = eaf == 0 && fa == 0;
        int zb = ebf == 0 && fb == 0;
        if ((eaf == 0xffu && zb) || (ebf == 0xffu && za)) return EX_QNAN;
        int psign = sa ^ sb;
        if (ecf == 0xffu) {
            if (sc != psign) return EX_QNAN;
            return ((uint32_t)psign << 31) | 0x7f800000u;
        }
        return ((uint32_t)psign << 31) | 0x7f800000u;
    }
    if (ecf == 0xffu) return c;
    int za = eaf == 0 && fa == 0;
    int zb = ebf == 0 && fb == 0;
    int zc = ecf == 0 && fc == 0;
    if (za || zb) {
        if (zc) {
            int ps = sa ^ sb;
            return (uint32_t)(ps == sc ? ps : 0) << 31;
        }
        return c;
    }
    if (zc) return ex_mul_int(a, b);

    uint32_t ma, mb, mc;
    int ea, eb, ec;
    ex_unpack(a, &ma, &ea);
    ex_unpack(b, &mb, &eb);
    ex_unpack(c, &mc, &ec);
    int psign = sa ^ sb;

    uint32_t ph, pl;
    ex_mul24(ma, mb, &ph, &pl);
    int ep;
    if (ph & 0x8000u) {
        ep = ea + eb + 1;
    } else {
        ph = (ph << 1) | (pl >> 31);
        pl <<= 1;
        ep = ea + eb;
    }
    uint32_t xph = (ph << 16) | (pl >> 16);
    uint32_t xpl = pl << 16;
    uint32_t xch = mc << 8;
    uint32_t xcl = 0;

    int c_bigger = (ec > ep);
    if (ec == ep) {
        if (xch > xph || (xch == xph && xcl > xpl)) c_bigger = 1;
    }
    int s_big, s_small, E_big, E_small;
    uint32_t bh, bl, sh, sl;
    if (c_bigger) {
        s_big = sc; E_big = ec; bh = xch; bl = xcl;
        s_small = psign; E_small = ep; sh = xph; sl = xpl;
    } else {
        s_big = psign; E_big = ep; bh = xph; bl = xpl;
        s_small = sc; E_small = ec; sh = xch; sl = xcl;
    }
    if (s_big != s_small && E_big == E_small && bh == sh && bl == sl) {
        return 0;
    }
    ex_shr_sticky64(&sh, &sl, E_big - E_small);
    uint32_t rh, rl;
    int E = E_big;
    if (s_big == s_small) {
        uint32_t lo_sum = bl + sl;
        uint32_t carry1 = (lo_sum < bl) ? 1u : 0u;
        uint32_t hi0 = bh + sh;
        uint32_t ov1 = (hi0 < bh) ? 1u : 0u;
        uint32_t hi_sum = hi0 + carry1;
        uint32_t ov2 = (hi_sum < hi0) ? 1u : 0u;
        int carryout = (int)(ov1 | ov2);
        rh = hi_sum;
        rl = lo_sum;
        if (carryout) {
            uint32_t dropped = rl & 1u;
            uint32_t new_lo = (rl >> 1) | (rh << 31);
            uint32_t new_hi = (rh >> 1) | 0x80000000u;
            if (dropped) new_lo |= 1u;
            rh = new_hi;
            rl = new_lo;
            E += 1;
        }
    } else {
        uint32_t borrow = (bl < sl) ? 1u : 0u;
        rl = bl - sl;
        rh = bh - sh - borrow;
    }
    if (rh == 0 && rl == 0) return 0;
    int p = (rh != 0) ? (63 - (int)ex_clz(rh)) : (31 - (int)ex_clz(rl));
    if (p < 63) {
        int shl = 63 - p;
        ex_shl64(&rh, &rl, shl);
        E -= shl;
    }
    int sub = 0;
    if (E < -126) {
        int d = -126 - E;
        if (d >= 25) return ((uint32_t)s_big << 31);
        ex_shr_sticky64(&rh, &rl, d);
        E = -126;
        sub = 1;
    }
    uint32_t sig = rh >> 8;
    uint32_t guard = (rh >> 7) & 1u;
    uint32_t sticky = ((rh & 0x7fu) != 0) || (rl != 0);
    if (guard && (sticky || (sig & 1u))) sig += 1u;
    if (sub && sig < 0x800000u) return ((uint32_t)s_big << 31) | sig;
    if (sig == 0x1000000u) {
        sig >>= 1;
        E += 1;
    }
    if (E > 127) return ((uint32_t)s_big << 31) | 0x7f800000u;
    uint32_t biased = (uint32_t)(E + 127);
    return ((uint32_t)s_big << 31) | (biased << 23) | (sig & 0x7fffffu);
}

static inline uint32_t ex_sqrt_int(uint32_t a) {
    if (ex_is_nan(a)) return EX_QNAN;
    if (ex_is_zero(a)) return a;
    if (a >> 31) return EX_QNAN;
    uint32_t eaf = (a >> 23) & 0xffu;
    if (eaf == 0xffu) return a;
    uint32_t frac = a & 0x7fffffu;
    uint32_t m;
    int e;
    if (eaf == 0) {
        int sh = (int)ex_clz(frac) - 8;
        m = frac << sh;
        e = -126 - sh;
    } else {
        m = frac | 0x800000u;
        e = (int)eaf - 127;
    }
    int E = e - 23;
    uint32_t m2 = m;
    if (E & 1) {
        m2 = m << 1;
        E -= 1;
    }
    int H = E / 2;
    uint32_t n_hi = m2 >> 6;
    uint32_t n_lo = m2 << 26;
    uint32_t rem = 0, q = 0;
    for (int i = 25; i >= 0; i--) {
        int sh = 2 * i;
        uint32_t pair = (sh >= 32) ? ((n_hi >> (sh - 32)) & 3u)
                                   : ((n_lo >> sh) & 3u);
        rem = (rem << 2) | pair;
        uint32_t trial = (q << 2) | 1u;
        q <<= 1;
        if (rem >= trial) {
            rem -= trial;
            q |= 1u;
        }
    }
    int k = 31 - (int)ex_clz(q);
    int eout = k + (H - 13);
    int shift = k - 23;
    uint32_t sig = q >> shift;
    uint32_t guard = (q >> (shift - 1)) & 1u;
    uint32_t sticky = (((q & ((1u << (shift - 1)) - 1u)) != 0) || (rem != 0));
    if (guard && (sticky || (sig & 1u))) sig += 1u;
    if (sig == 0x1000000u) {
        sig >>= 1;
        eout += 1;
    }
    uint32_t biased = (uint32_t)(eout + 127);
    return (biased << 23) | (sig & 0x7fffffu);
}

static inline uint32_t ex_lt_int(uint32_t a, uint32_t b) {
    if (ex_is_nan(a) || ex_is_nan(b)) return 0;
    if (ex_is_zero(a) && ex_is_zero(b)) return 0;
    int sa = (int)(a >> 31), sb = (int)(b >> 31);
    if (sa != sb) return (uint32_t)(sa == 1);
    uint32_t ma = a & 0x7fffffffu, mb = b & 0x7fffffffu;
    return (uint32_t)(sa ? (ma > mb) : (ma < mb));
}

// Exact division with a device-estimated reciprocal. Mirrors div_rn.wgsl:
// the estimate only needs to be within 128 significand units.
static inline uint32_t ex_div(const E01Device *dev, uint32_t a, uint32_t b) {
    if (ex_is_nan(a) || ex_is_nan(b)) return EX_QNAN;
    uint32_t x = a & 0x7fffffffu;
    uint32_t y = b & 0x7fffffffu;
    uint32_t sign = (a ^ b) & 0x80000000u;
    uint32_t inf = 0x7f800000u;
    if (x > inf || y > inf || (x == y && (x == 0u || x == inf))) {
        return sign | 0x7fc00000u;
    }
    if (x == inf || y == 0u) return sign | inf;
    if (x == 0u || y == inf) return sign;

    uint32_t hidden = 0x800000u;
    uint32_t sx = (x < hidden) ? (ex_clz(x) - 8u) : 0u;
    uint32_t sy = (y < hidden) ? (ex_clz(y) - 8u) : 0u;
    uint32_t mx = ((x << sx) & 0x7fffffu) | hidden;
    uint32_t my = ((y << sy) & 0x7fffffu) | hidden;
    uint32_t extra = (mx < my) ? 1u : 0u;
    int efield_x = (int)(x >> 23);
    int efield_y = (int)(y >> 23);
    int exp_hi_x = efield_x > 1 ? efield_x : 1;
    int exp_hi_y = efield_y > 1 ? efield_y : 1;
    int exponent = exp_hi_x - exp_hi_y + 127 - (int)sx + (int)sy - (int)extra;
    if (exponent > 254) return sign | inf;
    if (exponent < -23) return sign;

    uint32_t numerator = mx << extra;
    uint32_t my_f_bits = ex_f2b((float)my);
    uint32_t recip_bits = dev->div(0x3f800000u, my_f_bits, dev->ctx);
    uint32_t scale_bits = 0x4b000000u; // 8388608.0f
    uint32_t num_f_bits = ex_f2b((float)numerator);
    uint32_t scaled_bits = dev->mul(num_f_bits, scale_bits, dev->ctx);
    uint32_t prod_bits = dev->mul(scaled_bits, recip_bits, dev->ctx);
    uint32_t estimate = (uint32_t)ex_b2f(prod_bits);
    uint32_t residual = (numerator << 23u) - estimate * my;
    int32_t residual_i = (int32_t)residual;
    uint32_t res_bits = ex_f2b((float)residual_i);
    uint32_t corr_prod_bits = dev->mul(res_bits, recip_bits, dev->ctx);
    float corr_f = ex_b2f(corr_prod_bits);
    // Any nearest integer works; the exact rest fixes the final floor.
    int32_t correction = (int32_t)(corr_f >= 0.0f ? (corr_f + 0.5f) : (corr_f - 0.5f));
    int32_t rest = residual_i - correction * (int32_t)my;
    int32_t q = (int32_t)estimate + correction - (rest < 0 ? 1 : 0);
    int32_t r = (rest < 0) ? (rest + (int32_t)my) : rest;

    uint32_t shift = (uint32_t)((1 - exponent) > 0 ? (1 - exponent) : 0);
    uint32_t kept = (uint32_t)q >> shift;
    uint32_t lost = (uint32_t)q & ((1u << shift) - 1u);
    uint32_t halfway = 1u << shift;
    uint32_t twice = (shift != 0u) ? (lost * 2u) : ((uint32_t)r * 2u);
    uint32_t limit = (shift != 0u) ? halfway : (uint32_t)my;
    uint32_t sticky = (shift != 0u) && ((uint32_t)r != 0u);
    uint32_t up = (twice > limit) || (twice == limit && (sticky || (kept & 1u) != 0u));
    uint32_t base = (uint32_t)(exponent - 1 > 0 ? exponent - 1 : 0) << 23u;
    return sign | (base + kept + (up ? 1u : 0u));
}

// Portable exact operations with a raw-device fast path for normal results.
static inline uint32_t ex_add(const E01Device *dev, uint32_t a, uint32_t b) {
    if (ex_is_subnormal(a) || ex_is_subnormal(b)) return ex_add_int(a, b);
    uint32_t r = dev->add(a, b, dev->ctx);
    if ((r & 0x7f800000u) <= 0x00800000u) return ex_add_int(a, b);
    return r;
}
static inline uint32_t ex_mul(const E01Device *dev, uint32_t a, uint32_t b) {
    if (ex_is_subnormal(a) || ex_is_subnormal(b)) return ex_mul_int(a, b);
    uint32_t r = dev->mul(a, b, dev->ctx);
    if ((r & 0x7f800000u) <= 0x00800000u) return ex_mul_int(a, b);
    return r;
}
static inline uint32_t ex_fma(const E01Device *dev, uint32_t a, uint32_t b, uint32_t c) {
    if (ex_is_subnormal(a) || ex_is_subnormal(b) || ex_is_subnormal(c))
        return ex_fma_int(a, b, c);
    uint32_t r = dev->fma(a, b, c, dev->ctx);
    if ((r & 0x7f800000u) <= 0x00800000u) return ex_fma_int(a, b, c);
    return r;
}
static inline uint32_t ex_sqrt(const E01Device *dev, uint32_t a) {
    (void)dev;
    return ex_sqrt_int(a);
}
static inline uint32_t ex_lt(const E01Device *dev, uint32_t a, uint32_t b) {
    if (ex_is_subnormal(a) || ex_is_subnormal(b)) return ex_lt_int(a, b);
    return dev->lt(a, b, dev->ctx);
}

#endif
