/* Exact IEEE-754 fma/fmaf and sqrt/sqrtf with canonical NaNs (freestanding C, zero __int128). */
#include "slime_math.h"

typedef struct { uint64_t hi, lo; } u128_t;

static inline u128_t mul64(uint64_t a, uint64_t b) {
    uint64_t al = a & 0xffffffffULL, ah = a >> 32;
    uint64_t bl = b & 0xffffffffULL, bh = b >> 32;
    uint64_t p0 = al * bl, p1 = al * bh, p2 = ah * bl, p3 = ah * bh;
    uint64_t mid = (p0 >> 32) + (p1 & 0xffffffffULL) + (p2 & 0xffffffffULL);
    u128_t r;
    r.lo = (p0 & 0xffffffffULL) | (mid << 32);
    r.hi = p3 + (p1 >> 32) + (p2 >> 32) + (mid >> 32);
    return r;
}

static inline u128_t u128_shl(u128_t a, unsigned sh) {
    if (sh == 0u) return a;
    if (sh >= 128u) return (u128_t){ 0ULL, 0ULL };
    if (sh >= 64u) return (u128_t){ a.lo << (sh - 64u), 0ULL };
    return (u128_t){ (a.hi << sh) | (a.lo >> (64u - sh)), a.lo << sh };
}

static inline u128_t u128_shr_sticky(u128_t a, unsigned sh) {
    if (sh == 0u) return a;
    if (sh >= 128u) return (u128_t){ 0ULL, (a.hi | a.lo) ? 1ULL : 0ULL };
    if (sh >= 64u) {
        unsigned b = sh - 64u;
        uint64_t st = a.lo != 0ULL;
        if (b != 0u && (a.hi & ((1ULL << b) - 1ULL))) st = 1ULL;
        return (u128_t){ 0ULL, (a.hi >> b) | st };
    }
    uint64_t st = (a.lo & ((1ULL << sh) - 1ULL)) ? 1ULL : 0ULL;
    return (u128_t){ a.hi >> sh, (a.lo >> sh) | (a.hi << (64u - sh)) | st };
}

static inline int u128_ge(u128_t a, u128_t b) {
    return (a.hi != b.hi) ? (a.hi > b.hi) : (a.lo >= b.lo);
}

static inline u128_t u128_add(u128_t a, u128_t b) {
    uint64_t lo = a.lo + b.lo;
    uint64_t c = (lo < a.lo) ? 1ULL : 0ULL;
    return (u128_t){ a.hi + b.hi + c, lo };
}

static inline u128_t u128_sub(u128_t a, u128_t b) {
    uint64_t lo = a.lo - b.lo;
    uint64_t br = (a.lo < b.lo) ? 1ULL : 0ULL;
    return (u128_t){ a.hi - b.hi - br, lo };
}

static inline int clz128(u128_t x) {
    if (x.hi != 0ULL) return __builtin_clzll(x.hi);
    return x.lo != 0ULL ? 64 + __builtin_clzll(x.lo) : 128;
}

static void add_signed_u128(
    uint32_t sa, u128_t ma, int32_t ea,
    uint32_t sb, u128_t mb, int32_t eb,
    uint32_t *sr, u128_t *mr, int32_t *er
) {
    uint32_t sh, sl;
    u128_t mh, ml;
    int32_t eh, el;
    if (ea > eb || (ea == eb && u128_ge(ma, mb))) {
        sh = sa; mh = ma; eh = ea; sl = sb; ml = mb; el = eb;
    } else {
        sh = sb; mh = mb; eh = eb; sl = sa; ml = ma; el = ea;
    }
    uint32_t diff = (uint32_t)(eh - el);
    u128_t aligned = (diff >= 127u) ? (u128_t){ 0ULL, 1ULL } : u128_shr_sticky(ml, diff);
    *sr = sh;
    *er = eh;
    *mr = (sh == sl) ? u128_add(mh, aligned) : u128_sub(mh, aligned);
}

static float special_fmaf(float a, float b, float c) {
    if (a != a || b != b || c != c) return slime_u32_to_f32(SLIME_CANON_NAN_F32_BITS);
    if (((slime_f32_to_u32(a) >> 23) & 0xffu) != 0xffu &&
        ((slime_f32_to_u32(b) >> 23) & 0xffu) != 0xffu) {
        return c;
    }
    float p = a * b;
    if (p != p) return slime_u32_to_f32(SLIME_CANON_NAN_F32_BITS);
    return slime_canon_f32(p + c);
}

static double special_fma(double a, double b, double c) {
    if (a != a || b != b || c != c) return slime_u64_to_f64(SLIME_CANON_NAN_F64_BITS);
    if (((slime_f64_to_u64(a) >> 52) & 0x7ffULL) != 0x7ffULL &&
        ((slime_f64_to_u64(b) >> 52) & 0x7ffULL) != 0x7ffULL) {
        return c;
    }
    double p = a * b;
    if (p != p) return slime_u64_to_f64(SLIME_CANON_NAN_F64_BITS);
    return slime_canon_f64(p + c);
}

float __slime_cr_soft_fmaf(float a, float b, float c) {
    uint32_t ab = slime_f32_to_u32(a);
    uint32_t bb = slime_f32_to_u32(b);
    uint32_t cb = slime_f32_to_u32(c);
    uint32_t ea = (ab >> 23) & 0xffu;
    uint32_t eb = (bb >> 23) & 0xffu;
    uint32_t ec = (cb >> 23) & 0xffu;
    if (ea == 0xffu || eb == 0xffu || ec == 0xffu) return special_fmaf(a, b, c);

    uint32_t sa = ab >> 31, sb = bb >> 31, sc = cb >> 31;
    uint32_t ma0 = ab & 0x7fffffu, mb0 = bb & 0x7fffffu, mc0 = cb & 0x7fffffu;
    if ((ea == 0u && ma0 == 0u) || (eb == 0u && mb0 == 0u)) {
        if (ec == 0u && mc0 == 0u) {
            uint32_t ps = sa ^ sb;
            return slime_u32_to_f32(ps == sc ? (ps << 31) : 0u);
        }
        return c;
    }
    if (ec == 0u && mc0 == 0u) return slime_canon_f32(a * b);

    int32_t exp_a = ea ? (int32_t)ea - 127 : -126;
    int32_t exp_b = eb ? (int32_t)eb - 127 : -126;
    int32_t exp_c = ec ? (int32_t)ec - 127 : -126;
    uint32_t ma = ea ? (ma0 | (1u << 23)) : ma0;
    uint32_t mb = eb ? (mb0 | (1u << 23)) : mb0;
    uint32_t mc = ec ? (mc0 | (1u << 23)) : mc0;
    while (!(ma & (1u << 23))) { ma <<= 1; exp_a--; }
    while (!(mb & (1u << 23))) { mb <<= 1; exp_b--; }
    while (!(mc & (1u << 23))) { mc <<= 1; exp_c--; }

    u128_t mp = { 0ULL, (uint64_t)ma * (uint64_t)mb };
    int32_t exp_p = exp_a + exp_b;
    if (mp.lo & (1ULL << 47)) exp_p++;
    else mp.lo <<= 1;
    mp = u128_shl(mp, 53u);
    u128_t mc128 = u128_shl((u128_t){ 0ULL, (uint64_t)mc }, 77u);

    uint32_t r_sign;
    u128_t mr;
    int32_t exp_r;
    add_signed_u128(sa ^ sb, mp, exp_p, sc, mc128, exp_c, &r_sign, &mr, &exp_r);
    if ((mr.hi | mr.lo) == 0ULL) return 0.0f;

    int lz = clz128(mr);
    if (lz > 27) {
        int sh = lz - 27;
        mr = u128_shl(mr, (unsigned)sh);
        exp_r -= sh;
    } else if (lz < 27) {
        int sh = 27 - lz;
        mr = u128_shr_sticky(mr, (unsigned)sh);
        exp_r += sh;
    }
    if (exp_r < -126) {
        int den = -126 - exp_r;
        if (den >= 30) return slime_u32_to_f32(r_sign << 31);
        mr = u128_shr_sticky(mr, (unsigned)den);
        exp_r = -126;
    }
    uint32_t sig = (uint32_t)(mr.hi >> 13);
    uint32_t guard = (uint32_t)((mr.hi >> 12) & 1ULL);
    int sticky = ((mr.hi & 0xfffULL) | mr.lo) != 0ULL;
    uint32_t rounded = sig + (uint32_t)(guard && (sticky || (sig & 1u)));
    if (rounded == (1u << 24)) { rounded >>= 1; exp_r++; }
    if (exp_r > 127) return slime_u32_to_f32((r_sign << 31) | 0x7f800000u);
    if (rounded < (1u << 23)) return slime_u32_to_f32((r_sign << 31) | rounded);
    return slime_u32_to_f32((r_sign << 31) | ((uint32_t)(exp_r + 127) << 23) | (rounded & 0x7fffffu));
}

typedef struct { uint64_t w[3]; } u192_t;

static u192_t shl192(u192_t a, unsigned sh) {
    u192_t z = {{0, 0, 0}};
    if (sh == 0u) return a;
    if (sh >= 192u) return z;
    unsigned ws = sh / 64u, bs = sh % 64u;
    u192_t t = {{0, 0, 0}};
    for (unsigned i = 0; i < 3; i++) if (i + ws < 3) t.w[i] = a.w[i + ws];
    if (bs == 0u) return t;
    z.w[0] = (t.w[0] << bs) | (t.w[1] >> (64u - bs));
    z.w[1] = (t.w[1] << bs) | (t.w[2] >> (64u - bs));
    z.w[2] = t.w[2] << bs;
    return z;
}

static u192_t shr_sticky192(u192_t a, unsigned sh) {
    u192_t out = {{0, 0, 0}};
    if (sh == 0u) return a;
    if (sh >= 192u) {
        out.w[2] = (a.w[0] | a.w[1] | a.w[2]) ? 1ULL : 0ULL;
        return out;
    }
    unsigned ws = sh / 64u, bs = sh % 64u;
    int sticky = 0;
    for (unsigned i = 3u - ws; i < 3u; i++) if (a.w[i]) sticky = 1;
    for (unsigned i = ws; i < 3u; i++) out.w[i] = a.w[i - ws];
    if (bs != 0u) {
        if (out.w[2] & ((1ULL << bs) - 1ULL)) sticky = 1;
        out.w[2] = (out.w[2] >> bs) | (out.w[1] << (64u - bs));
        out.w[1] = (out.w[1] >> bs) | (out.w[0] << (64u - bs));
        out.w[0] >>= bs;
    }
    if (sticky) out.w[2] |= 1ULL;
    return out;
}

static int ge192(u192_t a, u192_t b) {
    if (a.w[0] != b.w[0]) return a.w[0] > b.w[0];
    if (a.w[1] != b.w[1]) return a.w[1] > b.w[1];
    return a.w[2] >= b.w[2];
}

static u192_t add192(u192_t a, u192_t b) {
    uint64_t s2 = a.w[2] + b.w[2];
    uint64_t c2 = (s2 < a.w[2]) ? 1ULL : 0ULL;
    uint64_t t1 = a.w[1] + b.w[1];
    uint64_t c1a = (t1 < a.w[1]) ? 1ULL : 0ULL;
    uint64_t s1 = t1 + c2;
    uint64_t c1b = (s1 < t1) ? 1ULL : 0ULL;
    u192_t r = {{ a.w[0] + b.w[0] + c1a + c1b, s1, s2 }};
    return r;
}

static u192_t sub192(u192_t a, u192_t b) {
    uint64_t d2 = a.w[2] - b.w[2];
    uint64_t b2 = a.w[2] < b.w[2];
    uint64_t t1 = a.w[1] - b.w[1];
    uint64_t b1a = a.w[1] < b.w[1];
    uint64_t d1 = t1 - b2;
    uint64_t b1b = t1 < b2;
    u192_t r = {{ a.w[0] - b.w[0] - (b1a || b1b), d1, d2 }};
    return r;
}

static int lz192(u192_t a) {
    if (a.w[0]) return __builtin_clzll(a.w[0]);
    if (a.w[1]) return 64 + __builtin_clzll(a.w[1]);
    return 128 + __builtin_clzll(a.w[2]);
}

double __slime_cr_soft_fma(double a, double b, double c) {
    uint64_t ab = slime_f64_to_u64(a);
    uint64_t bb = slime_f64_to_u64(b);
    uint64_t cb = slime_f64_to_u64(c);
    uint64_t ea = (ab >> 52) & 0x7ffULL;
    uint64_t eb = (bb >> 52) & 0x7ffULL;
    uint64_t ec = (cb >> 52) & 0x7ffULL;
    if (ea == 0x7ffULL || eb == 0x7ffULL || ec == 0x7ffULL) return special_fma(a, b, c);

    uint32_t sa = (uint32_t)(ab >> 63), sb = (uint32_t)(bb >> 63), sc = (uint32_t)(cb >> 63);
    uint64_t ma0 = ab & 0x000fffffffffffffULL;
    uint64_t mb0 = bb & 0x000fffffffffffffULL;
    uint64_t mc0 = cb & 0x000fffffffffffffULL;
    if ((ea == 0 && ma0 == 0) || (eb == 0 && mb0 == 0)) {
        if (ec == 0 && mc0 == 0) {
            uint32_t ps = sa ^ sb;
            return slime_u64_to_f64(ps == sc ? ((uint64_t)ps << 63) : 0ULL);
        }
        return c;
    }
    if (ec == 0 && mc0 == 0) return slime_canon_f64(a * b);

    int32_t exp_a = ea ? (int32_t)ea - 1023 : -1022;
    int32_t exp_b = eb ? (int32_t)eb - 1023 : -1022;
    int32_t exp_c = ec ? (int32_t)ec - 1023 : -1022;
    uint64_t ma = ea ? (ma0 | (1ULL << 52)) : ma0;
    uint64_t mb = eb ? (mb0 | (1ULL << 52)) : mb0;
    uint64_t mc = ec ? (mc0 | (1ULL << 52)) : mc0;
    while (!(ma & (1ULL << 52))) { ma <<= 1; exp_a--; }
    while (!(mb & (1ULL << 52))) { mb <<= 1; exp_b--; }
    while (!(mc & (1ULL << 52))) { mc <<= 1; exp_c--; }

    u128_t mp = mul64(ma, mb);
    int32_t exp_p = exp_a + exp_b;
    if (mp.hi & (1ULL << 41)) exp_p++;
    else mp = u128_shl(mp, 1u);

    u192_t mp_in = {{ 0, mp.hi, mp.lo }};
    u192_t mc_in = {{ 0, 0, mc }};
    u192_t mp_w = shl192(mp_in, 85u);
    u192_t mc_w = shl192(mc_in, 138u);

    uint32_t ps = sa ^ sb, sh, sl;
    u192_t mh, ml;
    int32_t eh, el;
    if (exp_p > exp_c || (exp_p == exp_c && ge192(mp_w, mc_w))) {
        sh = ps; mh = mp_w; eh = exp_p; sl = sc; ml = mc_w; el = exp_c;
    } else {
        sh = sc; mh = mc_w; eh = exp_c; sl = ps; ml = mp_w; el = exp_p;
    }
    unsigned diff = (unsigned)(eh - el);
    u192_t aligned = (diff >= 191u) ? (u192_t){{0, 0, 1}} : shr_sticky192(ml, diff);
    u192_t rw = (sh == sl) ? add192(mh, aligned) : sub192(mh, aligned);
    if ((rw.w[0] | rw.w[1] | rw.w[2]) == 0ULL) return 0.0;

    int32_t exp_r = eh;
    int lz = lz192(rw);
    if (lz == 0) {
        uint64_t st = rw.w[2] & 1ULL;
        rw = shr_sticky192(rw, 1u);
        rw.w[2] |= st;
        exp_r++;
    } else if (lz > 1) {
        int s = lz - 1;
        rw = shl192(rw, (unsigned)s);
        exp_r -= s;
    }
    if (exp_r < -1022) {
        unsigned den = (unsigned)(-1022 - exp_r);
        if (den >= 60u) return slime_u64_to_f64((uint64_t)sh << 63);
        rw = shr_sticky192(rw, den);
        exp_r = -1022;
    }
    uint64_t sig = rw.w[0] >> 10;
    uint64_t guard = (rw.w[0] >> 9) & 1ULL;
    int sticky = ((rw.w[0] & 0x1ffULL) | rw.w[1] | rw.w[2]) != 0ULL;
    uint64_t rounded = sig + (uint64_t)(guard && (sticky || (sig & 1ULL)));
    if (rounded == (1ULL << 53)) { rounded >>= 1; exp_r++; }
    if (exp_r > 1023) return slime_u64_to_f64(((uint64_t)sh << 63) | 0x7ff0000000000000ULL);
    if (rounded < (1ULL << 52)) return slime_u64_to_f64(((uint64_t)sh << 63) | rounded);
    return slime_u64_to_f64(((uint64_t)sh << 63) | ((uint64_t)(exp_r + 1023) << 52) | (rounded & 0x000fffffffffffffULL));
}

float __slime_cr_fmaf(float a, float b, float c) {
#if defined(__aarch64__) || defined(__FMA__)
    return slime_canon_f32(__builtin_fmaf(a, b, c));
#else
    return __slime_cr_soft_fmaf(a, b, c);
#endif
}

double __slime_cr_fma(double a, double b, double c) {
#if defined(__aarch64__) || defined(__FMA__)
    return slime_canon_f64(__builtin_fma(a, b, c));
#else
    return __slime_cr_soft_fma(a, b, c);
#endif
}

float __slime_cr_sqrtf(float x) {
    if (x != x || x < 0.0f) return slime_u32_to_f32(SLIME_CANON_NAN_F32_BITS);
    return __builtin_sqrtf(x);
}

double __slime_cr_sqrt(double x) {
    if (x != x || x < 0.0) return slime_u64_to_f64(SLIME_CANON_NAN_F64_BITS);
    return __builtin_sqrt(x);
}
