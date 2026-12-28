/* Correctly-rounded f32 math in freestanding C, mirroring f32_math.rs. */
#include "slime_math.h"
#include "slime_math_bf.h"
#include "slime_math_tables.h"

#define NAN32 slime_u32_to_f32(SLIME_CANON_NAN_F32_BITS)
#define INF32 slime_u32_to_f32(0x7f800000u)
#define NINF32 slime_u32_to_f32(0xff800000u)
#define FRAC_PI_4_F 0.7853981633974483f
#define MAGIC_ROUND 6755399441055744.0
/* First 25 bits of pi/2 and the rest, so q * PI_2_HEAD cancels f32 inputs exactly. */
#define PI_2_HEAD 0x1.921fb50000000p+0
#define PI_2_REST 0x1.110b4611a6263p-26

static inline double round_nearest_f64(double x) {
    return (x + MAGIC_ROUND) - MAGIC_ROUND;
}

static inline int round_f32_fast(double y, double rel_margin, float *out) {
    uint64_t b = slime_f64_to_u64(y);
    uint64_t exp = (b >> 52) & 0x7ffULL;
    if (exp > (1023 - 125) && exp < (1023 + 127)) {
        if (((b - 0x0fffff00ULL) & 0x1fffffffULL) > 0x200ULL) {
            *out = (float)y;
            return 1;
        }
        return 0;
    }
    double err = __builtin_fabs(y) * rel_margin;
    float lo = (float)(y - err);
    float hi = (float)(y + err);
    if (slime_f32_to_u32(lo) == slime_f32_to_u32(hi)) { *out = lo; return 1; }
    return 0;
}

static float expf_slow(double xd) {
    static const int lens[3] = { 4, 8, 16 };
    slime_bf_t bx, val; int64_t err; float res;
    for (int i = 0; i < 3; i++) {
        slime_bf_from_f64(&bx, xd, lens[i]);
        slime_bf_exp(&val, &err, &bx, lens[i]);
        if (slime_bf_round_f32_checked(&val, err, &res)) return res;
    }
    return slime_bf_to_f32_exact(&val);
}

float __slime_cr_expf(float x) {
    if (x != x) return NAN32;
    if (x == 0.0f) return 1.0f;
    if (x > 88.72284f) return INF32;
    if (x < -103.97208f) return 0.0f;
    double xd = (double)x;
    double kf = round_nearest_f64(xd * (64.0 * INV_LN2_HI));
    int32_t k = (int32_t)kf;
    double r = (xd - kf * (LN2_HI / 64.0)) - kf * (LN2_LO / 64.0);
    double r2 = r * r;
    double p = (1.0 + r) + r2 * ((0.5 + r * (1.0 / 6.0)) + r2 * ((1.0 / 24.0) + r * (1.0 / 120.0)));
    double scale = slime_u64_to_f64((uint64_t)((int64_t)(k >> 6) + 1023) << 52);
    double y = EXP2_TBL[k & 63][0] * p * scale;
    float res;
    if (round_f32_fast(y, 1e-12, &res)) return res;
    return expf_slow(xd);
}

static float logf_slow(double xd) {
    static const int lens[3] = { 4, 8, 16 };
    slime_bf_t bx, val; int64_t err; float res;
    for (int i = 0; i < 3; i++) {
        slime_bf_from_f64(&bx, xd, lens[i]);
        slime_bf_log(&val, &err, &bx, lens[i]);
        if (slime_bf_round_f32_checked(&val, err, &res)) return res;
    }
    return slime_bf_to_f32_exact(&val);
}

float __slime_cr_logf(float x) {
    uint32_t bits = slime_f32_to_u32(x);
    if (x != x || ((bits >> 31) != 0u && x != 0.0f)) return NAN32;
    if (x == 0.0f) return NINF32;
    if (x == INF32) return INF32;
    if (x == 1.0f) return 0.0f;
    double xd = (double)x;
    uint64_t xb = slime_f64_to_u64(xd);
    int32_t e = (int32_t)((xb >> 52) & 0x7ffULL) - 1023;
    uint64_t frac = xb & 0x000fffffffffffffULL;
    double m = slime_u64_to_f64(frac | (1023ULL << 52));
    uint64_t k = (frac + (1ULL << 44)) >> 45;
    double r = m * LOG_INV_C[k] - 1.0;
    double r2 = r * r;
    double p = r * ((1.0 + r * (-0.5)) + r2 * (((1.0 / 3.0) + r * (-0.25)) + r2 * (0.2 + r * (-1.0 / 6.0))));
    double y = (double)e * LN2_HI + LOG_TBL[k][0] + p;
    float res;
    if (__builtin_fabs(y) > 1e-6 && round_f32_fast(y, 1e-11, &res)) return res;
    return logf_slow(xd);
}

static float log2f_slow(double xd) {
    static const int lens[3] = { 4, 8, 16 };
    slime_bf_t bx, lnx, ln2, val; int64_t err_l; float res;
    for (int i = 0; i < 3; i++) {
        int len = lens[i];
        slime_bf_from_f64(&bx, xd, len);
        slime_bf_log(&lnx, &err_l, &bx, len);
        slime_bf_ln2(&ln2, len);
        slime_bf_div(&val, &lnx, &ln2, len);
        int64_t err = (err_l + 1 > val.exp - ((int64_t)len * 64 - 48)) ? (err_l + 1) : (val.exp - ((int64_t)len * 64 - 48));
        if (slime_bf_round_f32_checked(&val, err, &res)) return res;
    }
    return slime_bf_to_f32_exact(&val);
}

float __slime_cr_log2f(float x) {
    uint32_t bits = slime_f32_to_u32(x);
    if (x != x || ((bits >> 31) != 0u && x != 0.0f)) return NAN32;
    if (x == 0.0f) return NINF32;
    if (x == INF32) return INF32;
    double xd = (double)x;
    uint64_t xb = slime_f64_to_u64(xd);
    int32_t e = (int32_t)((xb >> 52) & 0x7ffULL) - 1023;
    uint64_t frac = xb & 0x000fffffffffffffULL;
    if (frac == 0ULL) return (float)e;
    double m = slime_u64_to_f64(frac | (1023ULL << 52));
    uint64_t k = (frac + (1ULL << 44)) >> 45;
    double r = m * LOG_INV_C[k] - 1.0;
    double r2 = r * r;
    double p = r * ((1.0 + r * (-0.5)) + r2 * (((1.0 / 3.0) + r * (-0.25)) + r2 * (0.2 + r * (-1.0 / 6.0))));
    double y = (double)e + LOG2_TBL[k][0] + p * INV_LN2_HI;
    float res;
    if (__builtin_fabs(y) > 1e-6 && round_f32_fast(y, 1e-11, &res)) return res;
    return log2f_slow(xd);
}

static float powf_special(float x, float y) {
    int y_is_int = __builtin_truncf(y) == y;
    int y_is_odd = y_is_int && (__builtin_truncf(y * 0.5f) != y * 0.5f);
    if (x == 0.0f) {
        int nz = (slime_f32_to_u32(x) >> 31) != 0u;
        if (y < 0.0f) return (nz && y_is_odd) ? NINF32 : INF32;
        return (nz && y_is_odd) ? -0.0f : 0.0f;
    }
    if (x == INF32 || x == NINF32) {
        int neg = x < 0.0f;
        if (y < 0.0f) return (neg && y_is_odd) ? -0.0f : 0.0f;
        return (neg && y_is_odd) ? NINF32 : INF32;
    }
    if (!y_is_int) return NAN32;
    float r = slime_bf_pow_ziv_f32(__builtin_fabsf(x), y);
    return y_is_odd ? -r : r;
}

float __slime_cr_powf(float x, float y) {
    if (y == 0.0f || x == 1.0f) return 1.0f;
    if (x != x || y != y) return NAN32;
    if (y == INF32 || y == NINF32) {
        float ax = __builtin_fabsf(x);
        if (ax == 1.0f) return 1.0f;
        return ((ax > 1.0f) == (y > 0.0f)) ? INF32 : 0.0f;
    }
    if (x <= 0.0f || x == INF32 || x == NINF32) return powf_special(x, y);
    double xd = (double)x, yd = (double)y;
    uint64_t xb = slime_f64_to_u64(xd);
    int32_t e = (int32_t)((xb >> 52) & 0x7ffULL) - 1023;
    uint64_t frac = xb & 0x000fffffffffffffULL;
    double m = slime_u64_to_f64(frac | (1023ULL << 52));
    uint64_t k = (frac + (1ULL << 44)) >> 45;
    double r = m * LOG_INV_C[k] - 1.0;
    double r2 = r * r;
    double lp = r * ((1.0 - 0.5 * r) + r2 * (((1.0 / 3.0) - 0.25 * r) + r2 * (0.2 - (1.0 / 6.0) * r)));
    double log2x = (double)e + LOG2_TBL[k][0] + lp * INV_LN2_HI;
    double p = yd * log2x;
    if (p > -150.0 && p < 128.0) {
        double kf = round_nearest_f64(p * 64.0);
        int32_t ki = (int32_t)kf;
        double fr = (p - kf * (1.0 / 64.0)) * LN2_HI;
        double fr2 = fr * fr;
        double ep = (1.0 + fr) + fr2 * ((0.5 + (1.0 / 6.0) * fr) + fr2 * ((1.0 / 24.0) + (1.0 / 120.0) * fr));
        double scale = slime_u64_to_f64((uint64_t)((int64_t)(ki >> 6) + 1023) << 52);
        double val = EXP2_TBL[ki & 63][0] * ep * scale;
        float res;
        if (round_f32_fast(val, 1e-11, &res)) return res;
    } else if (p >= 130.0) return INF32;
    else if (p <= -153.0) return 0.0f;
    return slime_bf_pow_ziv_f32(x, y);
}

static inline double sin_poly_f64(double r) {
    double r2 = r * r, r4 = r2 * r2;
    double p01 = 1.0 + r2 * (-1.0 / 6.0);
    double p23 = (1.0 / 120.0) + r2 * (-1.0 / 5040.0);
    double p45 = (1.0 / 362880.0) + r2 * (-1.0 / 39916800.0);
    double p67 = (1.0 / 6227020800.0) + r2 * (-1.0 / 1307674368000.0);
    return r * ((p01 + r4 * p23) + (r4 * r4) * (p45 + r4 * p67));
}

static inline double cos_poly_f64(double r) {
    double r2 = r * r, r4 = r2 * r2;
    double p01 = 1.0 + r2 * (-0.5);
    double p23 = (1.0 / 24.0) + r2 * (-1.0 / 720.0);
    double p45 = (1.0 / 40320.0) + r2 * (-1.0 / 3628800.0);
    double p67 = (1.0 / 479001600.0) + r2 * (-1.0 / 87178291200.0);
    return (p01 + r4 * p23) + (r4 * r4) * (p45 + r4 * p67);
}

static inline void ph_mul64(uint64_t a, uint64_t b, uint64_t *hi_out, uint64_t *lo_out) {
    uint64_t al = a & 0xffffffffULL, ah = a >> 32;
    uint64_t bl = b & 0xffffffffULL, bh = b >> 32;
    uint64_t p0 = al * bl, p1 = al * bh, p2 = ah * bl, p3 = ah * bh;
    uint64_t mid = (p0 >> 32) + (p1 & 0xffffffffULL) + (p2 & 0xffffffffULL);
    *lo_out = (p0 & 0xffffffffULL) | (mid << 32);
    *hi_out = p3 + (p1 >> 32) + (p2 >> 32) + (mid >> 32);
}

static inline int reduce_pio2_f32(double xd, float ax, int64_t *q_out, double *r_out) {
    if (ax <= 1048576.0f) {
        double n = round_nearest_f64(xd * TWO_OVER_PI_HI);
        double r = (xd - n * PI_2_HEAD) - n * PI_2_REST;
        if (__builtin_fabs(r) > __builtin_fabs(n) * 1e-8) {
            *q_out = (int64_t)n;
            *r_out = r;
            return 1;
        }
    }
    uint64_t bits = slime_f64_to_u64(__builtin_fabs(xd));
    int64_t e_raw = (int64_t)((bits >> 52) & 0x7ffULL);
    int64_t e_lsb = e_raw - 1023 - 52;
    uint64_t mant = (bits & 0x000fffffffffffffULL) | (1ULL << 52);
    int start = (e_lsb >= 62) ? (int)((e_lsb + 2) / 64) : 0;
    uint64_t acc[5];
    uint64_t carry = 0ULL;
    for (int i = 3; i >= 0; i--) {
        uint64_t hi, lo;
        ph_mul64(mant, TWO_OVER_PI_WORDS[start + i], &hi, &lo);
        uint64_t s = lo + carry;
        acc[i + 1] = s;
        carry = hi + (s < lo ? 1ULL : 0ULL);
    }
    acc[0] = carry;
    int bit_pos_0 = (int)(e_lsb + 67 - 64 * (int64_t)start);
    int q_wi1 = (bit_pos_0 - 1) / 64, q_bi1 = 63 - ((bit_pos_0 - 1) % 64);
    int q_wi0 = bit_pos_0 / 64, q_bi0 = 63 - (bit_pos_0 % 64);
    int64_t quad = (int64_t)((((acc[q_wi1] >> q_bi1) & 1ULL) << 1) | ((acc[q_wi0] >> q_bi0) & 1ULL));
    int fb = bit_pos_0 + 1;
    int fwi = fb / 64, fbi = fb % 64;
    uint64_t f0, f1;
    if (fbi == 0) {
        f0 = acc[fwi];
        f1 = acc[fwi + 1];
    } else {
        f0 = (acc[fwi] << fbi) | (acc[fwi + 1] >> (64 - fbi));
        f1 = (acc[fwi + 1] << fbi) | (acc[fwi + 2] >> (64 - fbi));
    }
    int f_neg = (int)(f0 >> 63);
    if (f_neg) {
        quad = (quad + 1) & 3;
        f1 = (~f1) + 1ULL;
        f0 = (~f0) + (f1 == 0ULL ? 1ULL : 0ULL);
    }
    if (f0 == 0ULL && f1 == 0ULL) return 0;
    int lz = (f0 != 0ULL) ? __builtin_clzll(f0) : (64 + __builtin_clzll(f1));
    if (lz > 60) return 0;
    uint64_t top = (lz == 0) ? f0 : ((f0 << lz) | (f1 >> (64 - lz)));
    double mag = (double)(top >> 11) * slime_u64_to_f64((uint64_t)(1023 - 53 - lz) << 52);
    int neg_r = f_neg ^ (xd < 0.0);
    if (xd < 0.0) quad = (-quad) & 3;
    *q_out = quad;
    *r_out = (neg_r ? -mag : mag) * PI_2_HI;
    return 1;
}

static float trigf_slow(double xd, int kind) {
    static const int lens[3] = { 4, 8, 16 };
    slime_bf_t r, s, c, val, num, den;
    int q; int64_t r_err, sc_err; float res;
    for (int i = 0; i < 3; i++) {
        int len = lens[i];
        slime_bf_reduce_pio2(xd, len, &q, &r, &r_err);
        slime_bf_sincos(&s, &c, &sc_err, &r, len);
        int64_t err = ((r_err > sc_err) ? r_err : sc_err) + 2;
        int64_t v_err = err;
        if (kind == 0) {
            switch (q & 3) {
                case 0: slime_bf_copy(&val, &s); break;
                case 1: slime_bf_copy(&val, &c); break;
                case 2: slime_bf_copy(&val, &s); slime_bf_neg(&val); break;
                default: slime_bf_copy(&val, &c); slime_bf_neg(&val); break;
            }
        } else if (kind == 1) {
            switch (q & 3) {
                case 0: slime_bf_copy(&val, &c); break;
                case 1: slime_bf_copy(&val, &s); slime_bf_neg(&val); break;
                case 2: slime_bf_copy(&val, &c); slime_bf_neg(&val); break;
                default: slime_bf_copy(&val, &s); break;
            }
        } else {
            if ((q & 1) == 0) { slime_bf_copy(&num, &s); slime_bf_copy(&den, &c); }
            else { slime_bf_copy(&num, &c); slime_bf_neg(&num); slime_bf_copy(&den, &s); }
            if (den.zero) continue;
            slime_bf_div(&val, &num, &den, len);
            int64_t d1 = err - num.exp, d2 = err - den.exp;
            int64_t te = val.exp + (d1 > d2 ? d1 : d2) + 2;
            v_err = (te > err) ? te : err;
        }
        if (slime_bf_round_f32_checked(&val, v_err, &res)) return res;
    }
    return slime_bf_to_f32_exact(&val);
}

float __slime_cr_sinf(float x) {
    if (x != x || x == INF32 || x == NINF32) return NAN32;
    if (x == 0.0f) return x;
    float ax = __builtin_fabsf(x);
    double xd = (double)x;
    float res;
    if (ax <= FRAC_PI_4_F) {
        if (round_f32_fast(sin_poly_f64(xd), 1e-12, &res)) return res;
        return trigf_slow(xd, 0);
    }
    int64_t q; double r;
    if (reduce_pio2_f32(xd, ax, &q, &r)) {
        double y;
        switch (q & 3) {
            case 0: y = sin_poly_f64(r); break;
            case 1: y = cos_poly_f64(r); break;
            case 2: y = -sin_poly_f64(r); break;
            default: y = -cos_poly_f64(r); break;
        }
        if (round_f32_fast(y, 1e-11, &res)) return res;
    }
    return trigf_slow(xd, 0);
}

float __slime_cr_cosf(float x) {
    if (x != x || x == INF32 || x == NINF32) return NAN32;
    float ax = __builtin_fabsf(x);
    double xd = (double)x;
    float res;
    if (ax <= FRAC_PI_4_F) {
        if (round_f32_fast(cos_poly_f64(xd), 1e-12, &res)) return res;
        return trigf_slow(xd, 1);
    }
    int64_t q; double r;
    if (reduce_pio2_f32(xd, ax, &q, &r)) {
        double y;
        switch (q & 3) {
            case 0: y = cos_poly_f64(r); break;
            case 1: y = -sin_poly_f64(r); break;
            case 2: y = -cos_poly_f64(r); break;
            default: y = sin_poly_f64(r); break;
        }
        if (round_f32_fast(y, 1e-11, &res)) return res;
    }
    return trigf_slow(xd, 1);
}

float __slime_cr_tanf(float x) {
    if (x != x || x == INF32 || x == NINF32) return NAN32;
    if (x == 0.0f) return x;
    float ax = __builtin_fabsf(x);
    double xd = (double)x;
    float res;
    if (ax <= FRAC_PI_4_F) {
        double y = sin_poly_f64(xd) / cos_poly_f64(xd);
        if (round_f32_fast(y, 1e-12, &res)) return res;
        return trigf_slow(xd, 2);
    }
    int64_t q; double r;
    if (reduce_pio2_f32(xd, ax, &q, &r)) {
        double s = sin_poly_f64(r), c = cos_poly_f64(r);
        double y = ((q & 1) == 0) ? (s / c) : (-c / s);
        if (round_f32_fast(y, 1e-11, &res)) return res;
    }
    return trigf_slow(xd, 2);
}

static inline double eval_estrin_24(double d, const uint64_t c[24]) {
    double d2 = d * d, d4 = d2 * d2, d8 = d4 * d4;
    double p0 = (slime_u64_to_f64(c[0]) + d * slime_u64_to_f64(c[1])) + d2 * (slime_u64_to_f64(c[2]) + d * slime_u64_to_f64(c[3]));
    double p1 = (slime_u64_to_f64(c[4]) + d * slime_u64_to_f64(c[5])) + d2 * (slime_u64_to_f64(c[6]) + d * slime_u64_to_f64(c[7]));
    double p2 = (slime_u64_to_f64(c[8]) + d * slime_u64_to_f64(c[9])) + d2 * (slime_u64_to_f64(c[10]) + d * slime_u64_to_f64(c[11]));
    double p3 = (slime_u64_to_f64(c[12]) + d * slime_u64_to_f64(c[13])) + d2 * (slime_u64_to_f64(c[14]) + d * slime_u64_to_f64(c[15]));
    double p4 = (slime_u64_to_f64(c[16]) + d * slime_u64_to_f64(c[17])) + d2 * (slime_u64_to_f64(c[18]) + d * slime_u64_to_f64(c[19]));
    double p5 = (slime_u64_to_f64(c[20]) + d * slime_u64_to_f64(c[21])) + d2 * (slime_u64_to_f64(c[22]) + d * slime_u64_to_f64(c[23]));
    return ((p0 + d4 * p1) + d8 * (p2 + d4 * p3)) + (d8 * d8) * (p4 + d4 * p5);
}

static inline double atan_unit_f64(double u) {
    static const uint64_t C25[24] = {
        0x3fcf5b75f92c80ddULL, 0x3fee1e1e1e1e1e1eULL, 0xbfcc5894d10d4986ULL, 0xbfcce6de0253d27eULL,
        0x3fc78a3a08d88b02ULL, 0x3fadd5f26a622b44ULL, 0xbfc1b1faecd7c4e0ULL, 0x3f90fc3e1fc8b549ULL,
        0x3fb73ba725728acfULL, 0xbfa9a753eeba051fULL, 0xbfa81f0251c71d2aULL, 0x3fae12e8a40eddc5ULL,
        0x3f87c82f9529d7d2ULL, 0xbfaa886b0901530eULL, 0x3f8b30fbf60fe310ULL, 0x3fa2a8238bf349efULL,
        0xbf9ba8871d0a627fULL, 0xbf92bcacd0f39362ULL, 0x3f9f776f33e8650eULL, 0x3f5c0072f67e344aULL,
        0xbf9b6fb8bfa80079ULL, 0x3f859cbea7116723ULL, 0x3f929ef3f0161a86ULL, 0xbf91aafaa572fb5dULL,
    };
    static const uint64_t C75[24] = {
        0x3fe4978fa3269ee1ULL, 0x3fe47ae147ae147bULL, 0xbfd3a92a30553261ULL, 0x3faec21b514d88d8ULL,
        0x3fac2f8b88dfb80cULL, 0xbfb0ba9908c71945ULL, 0x3f9d7b0c3d79f13fULL, 0x3f795393357dfc67ULL,
        0xbf9378223aa97829ULL, 0x3f8aec90a8b90db0ULL, 0xbf5a9b62ef307e0dULL, 0xbf7664465569f4b2ULL,
        0x3f7740962d9dbbc4ULL, 0xbf60f5521244b208ULL, 0xbf54c9b8acd9c965ULL, 0x3f62b81df3e68febULL,
        0xbf560da5896cbb3aULL, 0xbf13743faaf68cf5ULL, 0x3f4b4beb61cbfe08ULL, 0xbf476ed90fce24a0ULL,
        0x3f2697a175016f85ULL, 0x3f30cf4aae7decb5ULL, 0ULL, 0ULL,
    };
    if (u < 0.0625) {
        double z = u * u, z2 = z * z;
        return u * ((1.0 + z * (-1.0 / 3.0) + z2 * (0.2 + z * (-1.0 / 7.0)))
            + z2 * z2 * ((1.0 / 9.0) + z * (-1.0 / 11.0)));
    }
    return (u <= 0.5) ? eval_estrin_24(u - 0.25, C25) : eval_estrin_24(u - 0.75, C75);
}

static inline double atan_pos_f64(double a) {
    return (a > 1.0) ? ((PI_2_HI + PI_2_LO) - atan_unit_f64(1.0 / a)) : atan_unit_f64(a);
}

float __slime_cr_atanf(float x) {
    if (x != x) return NAN32;
    if (x == 0.0f) return x;
    if (x == INF32) return (float)PI_2_HI;
    if (x == NINF32) return -(float)PI_2_HI;
    double xd = (double)x;
    double v = atan_pos_f64(__builtin_fabs(xd));
    double y = (x < 0.0f) ? -v : v;
    float res;
    if (round_f32_fast(y, 1e-11, &res)) return res;
    static const int lens[3] = { 4, 8, 16 };
    slime_bf_t bx, val; int64_t err;
    for (int i = 0; i < 3; i++) {
        slime_bf_from_f64(&bx, xd, lens[i]);
        slime_bf_atan(&val, &err, &bx, lens[i]);
        if (slime_bf_round_f32_checked(&val, err, &res)) return res;
    }
    return slime_bf_to_f32_exact(&val);
}

static float atan2f_special(float y, float x, int sy, int sx) {
    if (y == 0.0f) return sx ? (sy ? -(float)PI_HI : (float)PI_HI) : y;
    if (x == 0.0f) return sy ? -(float)PI_2_HI : (float)PI_2_HI;
    if (x == INF32 || x == NINF32) {
        if (y == INF32 || y == NINF32) {
            double v = sx ? (3.0 * PI_HI * 0.25) : (PI_HI * 0.25);
            return (float)(sy ? -v : v);
        }
        return sx ? (sy ? -(float)PI_HI : (float)PI_HI) : (sy ? -0.0f : 0.0f);
    }
    return sy ? -(float)PI_2_HI : (float)PI_2_HI;
}

float __slime_cr_atan2f(float y, float x) {
    if (y != y || x != x) return NAN32;
    int sy = (slime_f32_to_u32(y) >> 31) != 0u;
    int sx = (slime_f32_to_u32(x) >> 31) != 0u;
    if (y == 0.0f || x == 0.0f || x == INF32 || x == NINF32 || y == INF32 || y == NINF32)
        return atan2f_special(y, x, sy, sx);
    double ay = __builtin_fabs((double)y), ax = __builtin_fabs((double)x);
    int swap = ay > ax;
    double a = atan_unit_f64(swap ? (ax / ay) : (ay / ax));
    double v = swap ? ((PI_2_HI + PI_2_LO) - a) : a;
    if (sx) v = PI_HI - v;
    if (sy) v = -v;
    float res;
    if (round_f32_fast(v, 1e-11, &res)) return res;
    static const int lens[3] = { 4, 8, 16 };
    slime_bf_t by, bx, ratio, val, pi, tmp; int64_t err;
    for (int i = 0; i < 3; i++) {
        int len = lens[i];
        slime_bf_from_f64(&by, __builtin_fabs((double)y), len);
        slime_bf_from_f64(&bx, __builtin_fabs((double)x), len);
        slime_bf_div(&ratio, &by, &bx, len);
        slime_bf_atan(&val, &err, &ratio, len);
        if (sx) { slime_bf_pi(&pi, len); slime_bf_sub(&tmp, &pi, &val, len); slime_bf_copy(&val, &tmp); }
        if (sy) slime_bf_neg(&val);
        if (slime_bf_round_f32_checked(&val, err + 2, &res)) return res;
    }
    return slime_bf_to_f32_exact(&val);
}

static inline double asin_poly_half(double u) {
    double z = u * u, z2 = z * z, z4 = z2 * z2, z8 = z4 * z4;
    double lo = ((1.0 / 6.0) + z * (3.0 / 40.0) + z2 * ((5.0 / 112.0) + z * (35.0 / 1152.0)))
        + z4 * ((63.0 / 2816.0) + z * (231.0 / 13312.0) + z2 * ((143.0 / 10240.0) + z * (6435.0 / 557056.0)));
    double mid = ((12155.0 / 1245184.0) + z * (46189.0 / 5505024.0) + z2 * ((88179.0 / 12058624.0) + z * (676039.0 / 104857600.0)))
        + z4 * (slime_u64_to_f64(0x3f7782dda12f684cULL) + z * slime_u64_to_f64(0x3f751ba308d3dcb1ULL)
            + z2 * (slime_u64_to_f64(0x3f731683bdef7bdfULL) + z * slime_u64_to_f64(0x3f715ee9d45d1746ULL)));
    double hi = slime_u64_to_f64(0x3f6fcaf8fb6db6dbULL) + z * slime_u64_to_f64(0x3f6d3d2a8e0dd67dULL)
        + z2 * (slime_u64_to_f64(0x3f6b026f57b13b14ULL) + z * slime_u64_to_f64(0x3f690cb77f60c7ceULL));
    return u + u * z * (lo + z8 * (mid + z8 * hi));
}

float __slime_cr_asinf(float x) {
    if (x != x || __builtin_fabsf(x) > 1.0f) return NAN32;
    if (x == 0.0f) return x;
    if (x == 1.0f) return (float)PI_2_HI;
    if (x == -1.0f) return -(float)PI_2_HI;
    double xd = (double)x, ax = __builtin_fabs(xd);
    double u = (ax <= 0.5) ? ax : __builtin_sqrt((1.0 - ax) * 0.5);
    double s = asin_poly_half(u);
    double v = (ax <= 0.5) ? s : ((PI_2_HI + PI_2_LO) - 2.0 * s);
    double y = (x < 0.0f) ? -v : v;
    float res;
    if (round_f32_fast(y, 1e-11, &res)) return res;
    static const int lens[3] = { 4, 8, 16 };
    slime_bf_t bx, one, b2, om, sq, ratio, a, pi2, val; int64_t err;
    for (int i = 0; i < 3; i++) {
        int len = lens[i];
        slime_bf_from_f64(&bx, ax, len);
        slime_bf_from_u64(&one, 1ULL, len);
        if (ax <= 0.5) {
            slime_bf_mul(&b2, &bx, &bx, len);
            slime_bf_sub(&om, &one, &b2, len);
            slime_bf_sqrt(&sq, &om, len);
            slime_bf_div(&ratio, &bx, &sq, len);
            slime_bf_atan(&val, &err, &ratio, len);
        } else {
            slime_bf_sub(&b2, &one, &bx, len);
            slime_bf_add(&om, &one, &bx, len);
            slime_bf_div(&ratio, &b2, &om, len);
            slime_bf_sqrt(&sq, &ratio, len);
            slime_bf_atan(&a, &err, &sq, len);
            slime_bf_scale2(&a, 1);
            slime_bf_pi(&pi2, len);
            slime_bf_scale2(&pi2, -1);
            slime_bf_sub(&val, &pi2, &a, len);
            err += 2;
        }
        if (x < 0.0f) slime_bf_neg(&val);
        if (slime_bf_round_f32_checked(&val, err, &res)) return res;
    }
    return slime_bf_to_f32_exact(&val);
}

float __slime_cr_acosf(float x) {
    if (x != x || __builtin_fabsf(x) > 1.0f) return NAN32;
    if (x == 1.0f) return 0.0f;
    if (x == -1.0f) return (float)PI_HI;
    double xd = (double)x, ax = __builtin_fabs(xd);
    double u = (ax <= 0.5) ? ax : __builtin_sqrt((1.0 - ax) * 0.5);
    double s = asin_poly_half(u);
    double y;
    if (ax <= 0.5) {
        double base = PI_2_HI + PI_2_LO;
        y = (x < 0.0f) ? (base + s) : (base - s);
    } else {
        double a = 2.0 * s;
        y = (x < 0.0f) ? (PI_HI - a) : a;
    }
    float res;
    if (round_f32_fast(y, 1e-11, &res)) return res;
    static const int lens[3] = { 4, 8, 16 };
    slime_bf_t bx, one, b2, om, sq, ratio, a, pi, val; int64_t err;
    for (int i = 0; i < 3; i++) {
        int len = lens[i];
        slime_bf_from_f64(&bx, xd, len);
        slime_bf_from_u64(&one, 1ULL, len);
        if (ax <= 0.5) {
            slime_bf_mul(&b2, &bx, &bx, len);
            slime_bf_sub(&om, &one, &b2, len);
            slime_bf_sqrt(&sq, &om, len);
            slime_bf_div(&ratio, &bx, &sq, len);
            slime_bf_atan(&a, &err, &ratio, len);
            slime_bf_pi(&pi, len); slime_bf_scale2(&pi, -1);
            slime_bf_sub(&val, &pi, &a, len);
        } else if (xd > 0.0) {
            slime_bf_sub(&b2, &one, &bx, len);
            slime_bf_add(&om, &one, &bx, len);
            slime_bf_div(&ratio, &b2, &om, len);
            slime_bf_sqrt(&sq, &ratio, len);
            slime_bf_atan(&val, &err, &sq, len);
            slime_bf_scale2(&val, 1);
        } else {
            slime_bf_add(&b2, &one, &bx, len);
            slime_bf_sub(&om, &one, &bx, len);
            slime_bf_div(&ratio, &b2, &om, len);
            slime_bf_sqrt(&sq, &ratio, len);
            slime_bf_atan(&a, &err, &sq, len);
            slime_bf_scale2(&a, 1);
            slime_bf_pi(&pi, len);
            slime_bf_sub(&val, &pi, &a, len);
        }
        err += 2;
        if (slime_bf_round_f32_checked(&val, err, &res)) return res;
    }
    return slime_bf_to_f32_exact(&val);
}
