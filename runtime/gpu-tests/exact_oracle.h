/*
 * Pure-integer IEEE-754 binary32 reference oracle for Slime M01 GPU verification.
 * Mirrors crates/slime-gpu/src/exact/oracle.rs and E01's oracle.c.
 * Zero host floating-point reliance; canonical quiet NaN = 0x7fc00000u.
 */
#ifndef SLIME_M01_EXACT_ORACLE_H
#define SLIME_M01_EXACT_ORACLE_H

#include <stdint.h>

#define SLIME_QNAN_F32 0x7fc00000u
#define SLIME_SIGN_MASK 0x80000000u
#define SLIME_EXP_MASK  0x7f800000u
#define SLIME_FRAC_MASK 0x007fffffu

static inline int sm01_is_nan(uint32_t b) {
    return (b & SLIME_EXP_MASK) == SLIME_EXP_MASK && (b & SLIME_FRAC_MASK) != 0u;
}
static inline int sm01_is_inf(uint32_t b) {
    return (b & 0x7fffffffu) == SLIME_EXP_MASK;
}
static inline int sm01_is_zero(uint32_t b) {
    return (b & 0x7fffffffu) == 0u;
}
static inline int sm01_is_subnormal(uint32_t b) {
    return (b & SLIME_EXP_MASK) == 0u && (b & SLIME_FRAC_MASK) != 0u;
}
static inline int sm01_eq_exact(uint32_t a, uint32_t b) {
    return (sm01_is_nan(a) && sm01_is_nan(b)) || a == b;
}
static inline uint32_t sm01_clz(uint32_t x) {
    return x ? (uint32_t)__builtin_clz(x) : 32u;
}
static inline uint32_t sm01_clz64(uint64_t x) {
    return x ? (uint32_t)__builtin_clzll(x) : 64u;
}
static inline uint32_t sm01_ulp_diff(uint32_t a, uint32_t b) {
    int na = sm01_is_nan(a), nb = sm01_is_nan(b);
    if (na && nb) return 0u;
    if (na || nb) return 0xffffffffu;
    if (a == b) return 0u;
    uint32_t oa = (a & SLIME_SIGN_MASK) ? ~a : (a ^ SLIME_SIGN_MASK);
    uint32_t ob = (b & SLIME_SIGN_MASK) ? ~b : (b ^ SLIME_SIGN_MASK);
    return oa >= ob ? (oa - ob) : (ob - oa);
}
static inline void sm01_unpack(uint32_t bits, uint32_t *m_out, int *e_out) {
    uint32_t ef = (bits >> 23) & 0xffu;
    uint32_t frac = bits & SLIME_FRAC_MASK;
    if (ef == 0u) {
        int sh = (int)sm01_clz(frac) - 8;
        *m_out = frac << sh;
        *e_out = -126 - sh;
    } else {
        *m_out = frac | 0x00800000u;
        *e_out = (int)ef - 127;
    }
}
static inline uint32_t sm01_shr_st32(uint32_t x, int d) {
    if (d <= 0) return x;
    if (d >= 32) return x != 0u ? 1u : 0u;
    uint32_t sticky = (x & ((1u << d) - 1u)) != 0u ? 1u : 0u;
    return (x >> d) | sticky;
}
static inline uint64_t sm01_shr_st64(uint64_t x, int d) {
    if (d <= 0) return x;
    if (d >= 64) return x != 0u ? 1u : 0u;
    uint64_t sticky = (x & ((1ULL << d) - 1ULL)) != 0ULL ? 1ULL : 0ULL;
    return (x >> d) | sticky;
}

static inline uint32_t sm01_add_f32(uint32_t a, uint32_t b) {
    if (sm01_is_nan(a) || sm01_is_nan(b)) return SLIME_QNAN_F32;
    uint32_t sa = a >> 31, sb = b >> 31;
    uint32_t eaf = (a >> 23) & 0xffu, ebf = (b >> 23) & 0xffu;
    if (eaf == 0xffu || ebf == 0xffu) {
        if (eaf == 0xffu && ebf == 0xffu && sa != sb) return SLIME_QNAN_F32;
        return eaf == 0xffu ? a : b;
    }
    int za = sm01_is_zero(a), zb = sm01_is_zero(b);
    if (za && zb) return (sa == sb ? sa : 0u) << 31;
    if (za) return b;
    if (zb) return a;
    uint32_t ma, mb; int ea, eb;
    sm01_unpack(a, &ma, &ea);
    sm01_unpack(b, &mb, &eb);
    uint32_t s_big, s_sm, m_big, m_sm; int e_big, e_sm;
    if (ea > eb || (ea == eb && ma >= mb)) {
        s_big = sa; m_big = ma; e_big = ea; s_sm = sb; m_sm = mb; e_sm = eb;
    } else {
        s_big = sb; m_big = mb; e_big = eb; s_sm = sa; m_sm = ma; e_sm = ea;
    }
    uint32_t mh = m_big << 3;
    int diff = e_big - e_sm;
    uint32_t aligned = diff <= 3 ? (m_sm << (3 - diff)) : sm01_shr_st32(m_sm, diff - 3);
    uint32_t s = s_big == s_sm ? (mh + aligned) : (mh - aligned);
    if (s == 0u) return 0u;
    int exp = e_big;
    int p = 31 - (int)sm01_clz(s);
    if (p > 26) { s = (s >> 1) | (s & 1u); exp += 1; }
    else if (p < 26) { s <<= (26 - p); exp -= (26 - p); }
    int sub = 0;
    if (exp < -126) {
        int d = -126 - exp;
        if (d >= 32) return s_big << 31;
        s = sm01_shr_st32(s, d);
        exp = -126;
        sub = 1;
    }
    uint32_t sig = s >> 3;
    uint32_t guard = (s >> 2) & 1u;
    uint32_t sticky = (s & 3u) != 0u;
    if (guard && (sticky || (sig & 1u))) sig += 1u;
    if (sub && sig < 0x00800000u) return (s_big << 31) | sig;
    if (sig == 0x01000000u) { sig >>= 1; exp += 1; }
    if (exp > 127) return (s_big << 31) | SLIME_EXP_MASK;
    return (s_big << 31) | ((uint32_t)(exp + 127) << 23) | (sig & SLIME_FRAC_MASK);
}

static inline uint32_t sm01_sub_f32(uint32_t a, uint32_t b) {
    if (sm01_is_nan(a) || sm01_is_nan(b)) return SLIME_QNAN_F32;
    return sm01_add_f32(a, b ^ SLIME_SIGN_MASK);
}

static inline uint32_t sm01_mul_f32(uint32_t a, uint32_t b) {
    if (sm01_is_nan(a) || sm01_is_nan(b)) return SLIME_QNAN_F32;
    uint32_t sign = (a ^ b) & SLIME_SIGN_MASK;
    uint32_t eaf = (a >> 23) & 0xffu, ebf = (b >> 23) & 0xffu;
    int za = sm01_is_zero(a), zb = sm01_is_zero(b);
    if (eaf == 0xffu || ebf == 0xffu) {
        if ((eaf == 0xffu && zb) || (ebf == 0xffu && za)) return SLIME_QNAN_F32;
        return sign | SLIME_EXP_MASK;
    }
    if (za || zb) return sign;
    uint32_t ma, mb; int ea, eb;
    sm01_unpack(a, &ma, &ea);
    sm01_unpack(b, &mb, &eb);
    uint64_t prod = (uint64_t)ma * (uint64_t)mb;
    int exp = ea + eb;
    if (prod & (1ULL << 47)) exp += 1; else prod <<= 1;
    int sub = 0;
    if (exp < -126) {
        int d = -126 - exp;
        if (d > 24) return sign;
        prod = sm01_shr_st64(prod, d);
        exp = -126;
        sub = 1;
    }
    uint32_t sig = (uint32_t)(prod >> 24);
    uint32_t guard = (uint32_t)((prod >> 23) & 1ULL);
    uint32_t sticky = (prod & 0x007fffffULL) != 0ULL;
    if (guard && (sticky || (sig & 1u))) sig += 1u;
    if (sub && sig < 0x00800000u) return sign | sig;
    if (sig == 0x01000000u) { sig >>= 1; exp += 1; }
    if (exp > 127) return sign | SLIME_EXP_MASK;
    return sign | ((uint32_t)(exp + 127) << 23) | (sig & SLIME_FRAC_MASK);
}

static inline uint32_t sm01_div_f32(uint32_t a, uint32_t b) {
    if (sm01_is_nan(a) || sm01_is_nan(b)) return SLIME_QNAN_F32;
    uint32_t x = a & 0x7fffffffu, y = b & 0x7fffffffu;
    uint32_t sign = (a ^ b) & SLIME_SIGN_MASK;
    if (x == y && (x == 0u || x == SLIME_EXP_MASK)) return SLIME_QNAN_F32;
    if (x == SLIME_EXP_MASK || y == 0u) return sign | SLIME_EXP_MASK;
    if (x == 0u || y == SLIME_EXP_MASK) return sign;
    uint32_t ma, mb; int ea, eb;
    sm01_unpack(a, &ma, &ea);
    sm01_unpack(b, &mb, &eb);
    uint32_t extra = ma < mb ? 1u : 0u;
    int exp = ea - eb - (int)extra;
    if (exp > 127) return sign | SLIME_EXP_MASK;
    if (exp < -150) return sign;
    uint64_t num = ((uint64_t)ma << extra) << 23;
    uint64_t den = (uint64_t)mb;
    uint32_t q = (uint32_t)(num / den);
    uint64_t r = num % den;
    uint32_t shift = (uint32_t)((-126 - exp) > 0 ? (-126 - exp) : 0);
    uint32_t kept = q >> shift;
    uint32_t lost = q & ((1u << shift) - 1u);
    uint64_t twice = shift != 0u ? ((uint64_t)lost * 2ULL) : (r * 2ULL);
    uint64_t limit = shift != 0u ? (1ULL << shift) : den;
    int sticky = shift != 0u && r != 0ULL;
    uint32_t up = (twice > limit || (twice == limit && (sticky || (kept & 1u)))) ? 1u : 0u;
    uint32_t base = (exp + 126 > 0 && shift == 0u) ? ((uint32_t)(exp + 126) << 23) : 0u;
    return sign | (base + kept + up);
}

static inline uint32_t sm01_sqrt_f32(uint32_t a) {
    if (sm01_is_nan(a)) return SLIME_QNAN_F32;
    if (sm01_is_zero(a)) return a;
    if (a & SLIME_SIGN_MASK) return SLIME_QNAN_F32;
    if (sm01_is_inf(a)) return a;
    uint32_t m; int e;
    sm01_unpack(a, &m, &e);
    int big_e = e - 23;
    uint64_t m2 = (uint64_t)m;
    if (big_e & 1) { m2 <<= 1; big_e -= 1; }
    int half_e = big_e / 2;
    uint64_t n = m2 << 26;
    uint64_t rem = 0ULL, q = 0ULL;
    for (int i = 25; i >= 0; i--) {
        uint64_t pair = (n >> (2 * i)) & 3ULL;
        rem = (rem << 2) | pair;
        uint64_t trial = (q << 2) | 1ULL;
        q <<= 1;
        if (rem >= trial) { rem -= trial; q |= 1ULL; }
    }
    int k = 63 - (int)sm01_clz64(q);
    int eout = k + (half_e - 13);
    int shift = k - 23;
    uint32_t sig = (uint32_t)(q >> shift);
    uint32_t guard = (uint32_t)((q >> (shift - 1)) & 1ULL);
    int sticky = ((q & ((1ULL << (shift - 1)) - 1ULL)) != 0ULL) || rem != 0ULL;
    if (guard && (sticky || (sig & 1u))) sig += 1u;
    if (sig == 0x01000000u) { sig >>= 1; eout += 1; }
    return ((uint32_t)(eout + 127) << 23) | (sig & SLIME_FRAC_MASK);
}

static inline uint32_t sm01_fma_f32(uint32_t a, uint32_t b, uint32_t c) {
    if (sm01_is_nan(a) || sm01_is_nan(b) || sm01_is_nan(c)) return SLIME_QNAN_F32;
    uint32_t sa = a >> 31, sb = b >> 31, sc = c >> 31;
    uint32_t psign = sa ^ sb;
    uint32_t eaf = (a >> 23) & 0xffu, ebf = (b >> 23) & 0xffu, ecf = (c >> 23) & 0xffu;
    int za = sm01_is_zero(a), zb = sm01_is_zero(b), zc = sm01_is_zero(c);
    if (eaf == 0xffu || ebf == 0xffu) {
        if ((eaf == 0xffu && zb) || (ebf == 0xffu && za)) return SLIME_QNAN_F32;
        if (ecf == 0xffu && sc != psign) return SLIME_QNAN_F32;
        return (psign << 31) | SLIME_EXP_MASK;
    }
    if (ecf == 0xffu) return c;
    if (za || zb) return zc ? ((psign == sc ? psign : 0u) << 31) : c;
    if (zc) return sm01_mul_f32(a, b);
    uint32_t ma, mb, mc; int ea, eb, ec;
    sm01_unpack(a, &ma, &ea);
    sm01_unpack(b, &mb, &eb);
    sm01_unpack(c, &mc, &ec);
    uint64_t prod = (uint64_t)ma * (uint64_t)mb;
    int ep = ea + eb;
    if (prod & (1ULL << 47)) ep += 1; else prod <<= 1;
    uint64_t xp = prod << 16;
    uint64_t xc = (uint64_t)mc << 40;
    int c_big = (ec > ep) || (ec == ep && xc > xp);
    uint32_t s_big = c_big ? sc : psign, s_sm = c_big ? psign : sc;
    int e_big = c_big ? ec : ep, e_sm = c_big ? ep : ec;
    uint64_t big = c_big ? xc : xp, small = c_big ? xp : xc;
    if (s_big != s_sm && e_big == e_sm && big == small) return 0u;
    uint64_t aligned = sm01_shr_st64(small, e_big - e_sm);
    int exp = e_big;
    uint64_t res;
    if (s_big == s_sm) {
        uint64_t sum = big + aligned;
        if (sum < big) {
            res = (sum >> 1) | (1ULL << 63) | (sum & 1ULL);
            exp += 1;
        } else {
            res = sum;
        }
    } else {
        res = big - aligned;
    }
    if (res == 0ULL) return 0u;
    int p = 63 - (int)sm01_clz64(res);
    if (p < 63) { res <<= (63 - p); exp -= (63 - p); }
    int sub = 0;
    if (exp < -126) {
        int d = -126 - exp;
        if (d >= 25) return s_big << 31;
        res = sm01_shr_st64(res, d);
        exp = -126;
        sub = 1;
    }
    uint32_t sig = (uint32_t)(res >> 40);
    uint32_t guard = (uint32_t)((res >> 39) & 1ULL);
    int sticky = (res & 0x007fffffffffULL) != 0ULL;
    if (guard && (sticky || (sig & 1u))) sig += 1u;
    if (sub && sig < 0x00800000u) return (s_big << 31) | sig;
    if (sig == 0x01000000u) { sig >>= 1; exp += 1; }
    if (exp > 127) return (s_big << 31) | SLIME_EXP_MASK;
    return (s_big << 31) | ((uint32_t)(exp + 127) << 23) | (sig & SLIME_FRAC_MASK);
}

static inline uint32_t sm01_lt_f32(uint32_t a, uint32_t b) {
    if (sm01_is_nan(a) || sm01_is_nan(b)) return 0u;
    if (sm01_is_zero(a) && sm01_is_zero(b)) return 0u;
    uint32_t sa = a >> 31, sb = b >> 31;
    if (sa != sb) return sa == 1u ? 1u : 0u;
    uint32_t ma = a & 0x7fffffffu, mb = b & 0x7fffffffu;
    return (sa ? (ma > mb) : (ma < mb)) ? 1u : 0u;
}

#endif /* SLIME_M01_EXACT_ORACLE_H */
