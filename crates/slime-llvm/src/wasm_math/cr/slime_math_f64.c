/* Correctly-rounded f64 math in freestanding C, mirroring f64_math.rs. */
#include "slime_math.h"
#include "slime_math_bf.h"
#include "slime_math_tables.h"

#define NAN64 slime_u64_to_f64(SLIME_CANON_NAN_F64_BITS)
#define INF64 slime_u64_to_f64(0x7ff0000000000000ULL)
#define NINF64 slime_u64_to_f64(0xfff0000000000000ULL)
#define FRAC_PI_4_D 0.785398163397448309616
#define FRAC_PI_2_D 1.570796326794896619231
#define LN2_64_HI slime_u64_to_f64(0x3f862e42fef80000ULL)
#define LN2_64_LO slime_u64_to_f64(0x3d51cf79abc9e3b4ULL)
#define LN2_64_TAIL slime_u64_to_f64(0xb9f9ff0342542fc3ULL)
#define LN2_EX_HI slime_u64_to_f64(0x3fe62e42fefa0000ULL)
#define LN2_EX_LO slime_u64_to_f64(0x3d7cf79abc9e3b3aULL)
#define LN2_EX_TAIL slime_u64_to_f64(0xba1ff0342542fc33ULL)
#define MAGIC_ROUND 6755399441055744.0

typedef struct { double hi, lo; } dd_t;

static inline dd_t two_sum(double a, double b) {
    double s = a + b, bb = s - a;
    return (dd_t){ s, (a - (s - bb)) + (b - bb) };
}

static inline dd_t fast_two_sum(double a, double b) {
    double s = a + b;
    return (dd_t){ s, b - (s - a) };
}

static inline dd_t two_prod(double a, double b) {
    double p = a * b;
#if defined(__aarch64__) || defined(__FMA__)
    return (dd_t){ p, __builtin_fma(a, b, -p) };
#else
    double c = 134217729.0;
    double ta = c * a, ah = ta - (ta - a), al = a - ah;
    double tb = c * b, bh = tb - (tb - b), bl = b - bh;
    return (dd_t){ p, ((ah * bh - p) + ah * bl + al * bh) + al * bl };
#endif
}

static inline dd_t dd_add(dd_t a, dd_t b) {
    dd_t s = two_sum(a.hi, b.hi);
    return fast_two_sum(s.hi, a.lo + b.lo + s.lo);
}

static inline dd_t dd_add_d(dd_t a, double b) {
    dd_t s = two_sum(a.hi, b);
    return fast_two_sum(s.hi, a.lo + s.lo);
}

static inline dd_t dd_mul_d(dd_t a, double b) {
    dd_t p = two_prod(a.hi, b);
    return fast_two_sum(p.hi, a.lo * b + p.lo);
}

static inline dd_t dd_mul(dd_t a, dd_t b) {
    dd_t p = two_prod(a.hi, b.hi);
    return fast_two_sum(p.hi, a.hi * b.lo + a.lo * b.hi + p.lo);
}

static inline dd_t dd_div_fast(dd_t num, dd_t den) {
    double q = num.hi / den.hi;
    dd_t pq = two_prod(den.hi, q);
    double r = (num.hi - pq.hi) + (num.lo - pq.lo - den.lo * q);
    return fast_two_sum(q, r / den.hi);
}

static inline dd_t dd_sqrt(dd_t a) {
    double s = __builtin_sqrt(a.hi);
    if (s == 0.0) return (dd_t){ 0.0, 0.0 };
    dd_t sq = two_prod(s, s);
    double corr = ((a.hi - sq.hi) + (a.lo - sq.lo)) / (2.0 * s);
    return fast_two_sum(s, corr);
}

static inline double round_nearest(double x) {
    return (x + MAGIC_ROUND) - MAGIC_ROUND;
}

static inline int round_f64_fast(double hi, double lo, double err, double *out) {
    double l = hi + (lo - err);
    double r = hi + (lo + err);
    if (slime_f64_to_u64(l) == slime_f64_to_u64(r)) { *out = l; return 1; }
    return 0;
}

static const uint64_t ASIN_C_BITS[28] = {
    0x3fc5555555555555ULL, 0x3fb3333333333333ULL, 0x3fa6db6db6db6db7ULL, 0x3f9f1c71c71c71c7ULL,
    0x3f96e8ba2e8ba2e9ULL, 0x3f91c4ec4ec4ec4fULL, 0x3f8c99999999999aULL, 0x3f87a87878787878ULL,
    0x3f83fde50d79435eULL, 0x3f812ef3cf3cf3cfULL, 0x3f7df3bd37a6f4dfULL, 0x3f7a6863d70a3d71ULL,
    0x3f7782dda12f684cULL, 0x3f751ba308d3dcb1ULL, 0x3f731683bdef7bdfULL, 0x3f715ee9d45d1746ULL,
    0x3f6fcaf8fb6db6dbULL, 0x3f6d3d2a8e0dd67dULL, 0x3f6b026f57b13b14ULL, 0x3f690cb77f60c7ceULL,
    0x3f6750de64d7d05fULL, 0x3f65c5f56efaaaabULL, 0x3f6464c0950f7d47ULL, 0x3f63275586c5f2f0ULL,
    0x3f6208d3570ae5a6ULL, 0x3f61052bc5fa960aULL, 0x3f6018f963c229bfULL, 0x3f5e82be60d9127eULL,
};

#define AC(i) slime_u64_to_f64(ASIN_C_BITS[i])

static void exp_accurate_dd(double x, double *hi, double *lo, int32_t *n) {
    double kf = round_nearest(x * (64.0 * INV_LN2_HI));
    int32_t k = (int32_t)kf;
    dd_t r = two_sum(x - kf * LN2_64_HI, -kf * LN2_64_LO);
    r.lo -= kf * LN2_64_TAIL;
    double r2 = r.hi * r.hi;
    double p_tail = r2 * ((0.5 + r.hi * (1.0 / 6.0))
        + r2 * (((1.0 / 24.0) + r.hi * (1.0 / 120.0)) + r2 * ((1.0 / 720.0) + r.hi * (1.0 / 5040.0))));
    double th = EXP2_TBL[k & 63][0], tl = EXP2_TBL[k & 63][1];
    dd_t pr = two_prod(th, r.hi);
    dd_t h1 = two_sum(th, pr.hi);
    dd_t res = fast_two_sum(h1.hi, h1.lo + tl + pr.lo + tl * r.hi + th * (r.lo + p_tail));
    *hi = res.hi; *lo = res.lo; *n = k >> 6;
}

static double exp_slow(double x) {
    static const int lens[5] = { 4, 8, 16, 32, 64 };
    slime_bf_t bx, val; int64_t err; double res;
    for (int i = 0; i < 5; i++) {
        slime_bf_from_f64(&bx, x, lens[i]);
        slime_bf_exp(&val, &err, &bx, lens[i]);
        if (slime_bf_round_f64_checked(&val, err, &res)) return res;
    }
    return slime_bf_to_f64_exact(&val);
}

double __slime_cr_exp(double x) {
    if (x != x) return NAN64;
    if (x == 0.0) return 1.0;
    if (x > 709.782712893384) return INF64;
    if (x < -745.1332191019412) return 0.0;
    double res;
    if (x > -707.0 && x < 708.0) {
        double kf = round_nearest(x * (64.0 * INV_LN2_HI));
        int32_t k = (int32_t)kf;
        double r = (x - kf * LN2_64_HI) - kf * LN2_64_LO;
        double r2 = r * r;
        double p = (r + r2 * 0.5)
            + r2 * r * ((1.0 / 6.0) + r * (1.0 / 24.0) + r2 * ((1.0 / 120.0) + r * (1.0 / 720.0)));
        double th = EXP2_TBL[k & 63][0], tl = EXP2_TBL[k & 63][1];
        double scale = slime_u64_to_f64((uint64_t)((int64_t)(k >> 6) + 1023) << 52);
        if (round_f64_fast(th, tl + th * p, th * 8e-18, &res)) return res * scale;
        double ah, al; int32_t n;
        exp_accurate_dd(x, &ah, &al, &n);
        double sc = slime_u64_to_f64((uint64_t)((int64_t)n + 1023) << 52);
        if (round_f64_fast(ah, al, ah * 1e-20, &res)) return res * sc;
    }
    return exp_slow(x);
}

static dd_t log_accurate_dd(double x) {
    uint64_t xb = slime_f64_to_u64(x);
    int32_t e = (int32_t)((xb >> 52) & 0x7ffULL) - 1023;
    if (e == -1023) {
        double xn = x * slime_u64_to_f64((1023ULL + 54) << 52);
        xb = slime_f64_to_u64(xn);
        e = (int32_t)((xb >> 52) & 0x7ffULL) - 1023 - 54;
    }
    uint64_t frac = xb & 0x000fffffffffffffULL;
    double m = slime_u64_to_f64(frac | (1023ULL << 52));
    uint64_t k = (frac + (1ULL << 44)) >> 45;
    dd_t p = two_prod(m, LOG_INV_C[k]);
    double r_hi = p.hi - 1.0, r_lo = p.lo;
    dd_t sq = two_prod(r_hi, -0.5 * r_hi);
    double r2 = r_hi * r_hi, r3 = r2 * r_hi;
    double poly = r3 * (((1.0 / 3.0) + r_hi * (-0.25))
        + r2 * ((0.2 + r_hi * (-1.0 / 6.0)) + r2 * ((1.0 / 7.0) + r_hi * (-0.125 + r_hi * (1.0 / 9.0)))));
    double ef = (double)e;
    dd_t s1 = two_sum(ef * LN2_EX_HI, LOG_TBL[k][0]);
    dd_t s2 = two_sum(s1.hi, r_hi);
    dd_t s3 = two_sum(s2.hi, sq.hi);
    double lo = (s1.lo + s2.lo + s3.lo) + (ef * LN2_EX_LO + ef * LN2_EX_TAIL + LOG_TBL[k][1])
        + (r_lo * (1.0 - r_hi) + sq.lo + poly);
    return two_sum(s3.hi, lo);
}

static double log_slow(double x) {
    static const int lens[5] = { 4, 8, 16, 32, 64 };
    slime_bf_t bx, val; int64_t err; double res;
    for (int i = 0; i < 5; i++) {
        slime_bf_from_f64(&bx, x, lens[i]);
        slime_bf_log(&val, &err, &bx, lens[i]);
        if (slime_bf_round_f64_checked(&val, err, &res)) return res;
    }
    return slime_bf_to_f64_exact(&val);
}

double __slime_cr_log(double x) {
    uint64_t bits = slime_f64_to_u64(x);
    if (x != x || ((bits >> 63) != 0ULL && x != 0.0)) return NAN64;
    if (x == 0.0) return NINF64;
    if (x == INF64) return INF64;
    if (x == 1.0) return 0.0;
    uint64_t e_raw = (bits >> 52) & 0x7ffULL;
    double res;
    if (e_raw != 0ULL && __builtin_fabs(x - 1.0) > 1e-4) {
        int32_t e = (int32_t)e_raw - 1023;
        uint64_t frac = bits & 0x000fffffffffffffULL;
        double m = slime_u64_to_f64(frac | (1023ULL << 52));
        uint64_t k = (frac + (1ULL << 44)) >> 45;
        double r = __slime_cr_fma(m, LOG_INV_C[k], -1.0);
        double r2 = r * r;
        double p = r * (-0.5 + r * ((1.0 / 3.0) + r * (-0.25) + r2 * (0.2 + r * (-1.0 / 6.0))));
        double ef = (double)e;
        dd_t s1 = two_sum(ef * LN2_EX_HI, LOG_TBL[k][0]);
        dd_t s2 = two_sum(s1.hi, r);
        double lo = (s1.lo + s2.lo) + (ef * LN2_EX_LO + LOG_TBL[k][1]) + r * p;
        double scale = __builtin_fabs(ef * LN2_EX_HI) + __builtin_fabs(LOG_TBL[k][0]) + __builtin_fabs(r);
        double mag = (scale > __builtin_fabs(s2.hi)) ? scale : __builtin_fabs(s2.hi);
        double err = mag * 4e-18 + r2 * r2 * r2 * __builtin_fabs(r);
        if (round_f64_fast(s2.hi, lo, err, &res)) return res;
        dd_t a = log_accurate_dd(x);
        double err2 = __builtin_fabs(a.hi) * 1e-21 + (__builtin_fabs(ef) + 1.0) * 2e-23;
        if (round_f64_fast(a.hi, a.lo, err2, &res)) return res;
    }
    return log_slow(x);
}

static double log2_slow(double x) {
    static const int lens[5] = { 4, 8, 16, 32, 64 };
    slime_bf_t bx, lnx, ln2, val; int64_t err_l; double res;
    for (int i = 0; i < 5; i++) {
        int len = lens[i];
        slime_bf_from_f64(&bx, x, len);
        slime_bf_log(&lnx, &err_l, &bx, len);
        slime_bf_ln2(&ln2, len);
        slime_bf_div(&val, &lnx, &ln2, len);
        int64_t err = (err_l + 1 > val.exp - ((int64_t)len * 64 - 48)) ? (err_l + 1) : (val.exp - ((int64_t)len * 64 - 48));
        if (slime_bf_round_f64_checked(&val, err, &res)) return res;
    }
    return slime_bf_to_f64_exact(&val);
}

double __slime_cr_log2(double x) {
    uint64_t bits = slime_f64_to_u64(x);
    if (x != x || ((bits >> 63) != 0ULL && x != 0.0)) return NAN64;
    if (x == 0.0) return NINF64;
    if (x == INF64) return INF64;
    uint64_t e_raw = (bits >> 52) & 0x7ffULL;
    uint64_t frac = bits & 0x000fffffffffffffULL;
    if (e_raw != 0ULL && frac == 0ULL) return (double)((int32_t)e_raw - 1023);
    double res;
    if (e_raw != 0ULL && __builtin_fabs(x - 1.0) > 1e-4) {
        int32_t e = (int32_t)e_raw - 1023;
        double m = slime_u64_to_f64(frac | (1023ULL << 52));
        uint64_t k = (frac + (1ULL << 44)) >> 45;
        double r = __slime_cr_fma(m, LOG_INV_C[k], -1.0);
        double r2 = r * r;
        double p_tail = r * (-0.5 + r * ((1.0 / 3.0) + r * (-0.25) + r2 * (0.2 + r * (-1.0 / 6.0))));
        dd_t rd = two_prod(r, INV_LN2_HI);
        double ef = (double)e;
        dd_t s1 = two_sum(ef, LOG2_TBL[k][0]);
        dd_t s2 = two_sum(s1.hi, rd.hi);
        double lo = (s1.lo + s2.lo) + LOG2_TBL[k][1] + rd.lo + r * INV_LN2_LO + (r * p_tail) * INV_LN2_HI;
        double scale = __builtin_fabs(ef) + __builtin_fabs(LOG2_TBL[k][0]) + __builtin_fabs(rd.hi);
        double mag = (scale > __builtin_fabs(s2.hi)) ? scale : __builtin_fabs(s2.hi);
        double err = mag * 4e-18 + r2 * r2 * r2 * __builtin_fabs(r) * 0.5;
        if (round_f64_fast(s2.hi, lo, err, &res)) return res;
        dd_t l = log_accurate_dd(x);
        dd_t prod = dd_mul(l, (dd_t){ INV_LN2_HI, INV_LN2_LO });
        double err2 = __builtin_fabs(prod.hi) * 1e-21 + (__builtin_fabs(ef) + 1.0) * 3e-23;
        if (round_f64_fast(prod.hi, prod.lo, err2, &res)) return res;
    }
    return log2_slow(x);
}

static double pow_special(double x, double y) {
    int y_is_int = __builtin_trunc(y) == y;
    int y_is_odd = y_is_int && (__builtin_trunc(y * 0.5) != y * 0.5);
    if (x == 0.0) {
        int nz = (slime_f64_to_u64(x) >> 63) != 0ULL;
        if (y < 0.0) return (nz && y_is_odd) ? NINF64 : INF64;
        return (nz && y_is_odd) ? -0.0 : 0.0;
    }
    if (x == INF64 || x == NINF64) {
        int neg = x < 0.0;
        if (y < 0.0) return (neg && y_is_odd) ? -0.0 : 0.0;
        return (neg && y_is_odd) ? NINF64 : INF64;
    }
    if (!y_is_int) return NAN64;
    double ay = __builtin_fabs(y);
    if (ay >= 18446744073709551616.0) {
        double ax = __builtin_fabs(x);
        if (ax == 1.0) return 1.0;
        return ((ax > 1.0) == (y > 0.0)) ? INF64 : 0.0;
    }
    return slime_bf_pow_int_f64(y_is_odd, __builtin_fabs(x), (uint64_t)ay, y < 0.0);
}

double __slime_cr_pow(double x, double y) {
    if (y == 0.0 || x == 1.0) return 1.0;
    if (x != x || y != y) return NAN64;
    if (y == INF64 || y == NINF64) {
        double ax = __builtin_fabs(x);
        if (ax == 1.0) return 1.0;
        return ((ax > 1.0) == (y > 0.0)) ? INF64 : 0.0;
    }
    if (x <= 0.0 || x == INF64 || x == NINF64) return pow_special(x, y);
    if (__builtin_trunc(y) == y && __builtin_fabs(y) < 9007199254740992.0)
        return slime_bf_pow_int_f64(0, x, (uint64_t)__builtin_fabs(y), y < 0.0);
    if (x > 1e-290 && x < 1e290 && __builtin_fabs(y) < 1e15) {
        uint64_t bits = slime_f64_to_u64(x);
        int32_t e = (int32_t)((bits >> 52) & 0x7ffULL) - 1023;
        uint64_t frac = bits & 0x000fffffffffffffULL;
        double m = slime_u64_to_f64(frac | (1023ULL << 52));
        uint64_t lk = (frac + (1ULL << 44)) >> 45;
        double lr = __slime_cr_fma(m, LOG_INV_C[lk], -1.0);
        double lr2 = lr * lr;
        double lp = lr * (-0.5 + lr * ((1.0 / 3.0) + lr * (-0.25) + lr2 * (0.2 + lr * (-1.0 / 6.0))));
        double ef = (double)e;
        dd_t ls = two_sum(ef * LN2_EX_HI, LOG_TBL[lk][0]);
        double l_lo = (ls.lo + ef * LN2_EX_LO + LOG_TBL[lk][1]) + (lr + lr * lp);
        dd_t prod = dd_mul_d((dd_t){ ls.hi, l_lo }, y);
        if (prod.hi > -707.0 && prod.hi < 708.0 && __builtin_fabs(prod.lo) < 1e-10) {
            double kf = round_nearest(prod.hi * (64.0 * INV_LN2_HI));
            int32_t k = (int32_t)kf;
            double r = (prod.hi - kf * LN2_64_HI) - kf * LN2_64_LO;
            double r2 = r * r;
            double p = (r + r2 * 0.5)
                + r2 * r * ((1.0 / 6.0) + r * (1.0 / 24.0) + r2 * ((1.0 / 120.0) + r * (1.0 / 720.0)));
            double th = EXP2_TBL[k & 63][0], tl = EXP2_TBL[k & 63][1];
            double scale = slime_u64_to_f64((uint64_t)((int64_t)(k >> 6) + 1023) << 52);
            double rel = 1.6e-17 * (1.0 + __builtin_fabs(prod.hi) * 0.5) + __builtin_fabs(y) * 2e-18;
            double res;
            if (round_f64_fast(th, tl + th * (p + prod.lo), th * rel, &res)) return res * scale;
            dd_t al = log_accurate_dd(x);
            dd_t p2 = dd_mul_d(al, y);
            double eh, el; int32_t n;
            exp_accurate_dd(p2.hi, &eh, &el, &n);
            double sc = slime_u64_to_f64((uint64_t)((int64_t)n + 1023) << 52);
            dd_t ah = fast_two_sum(eh, el + eh * p2.lo);
            double rel2 = 2e-20 + (__builtin_fabs(p2.hi) + __builtin_fabs(y)) * 1e-22;
            if (round_f64_fast(ah.hi, ah.lo, ah.hi * rel2, &res)) return res * sc;
        } else if (prod.hi >= 712.0) return INF64;
        else if (prod.hi <= -747.0) return 0.0;
    }
    return slime_bf_pow_ziv_f64(x, y);
}

static inline dd_t sin_poly_stage1(double r) {
    dd_t r2d = two_prod(r, r);
    double r2 = r2d.hi, r4 = r2 * r2;
    double p23 = (-1.0 / 5040.0) + r2 * (1.0 / 362880.0);
    double p45 = (-1.0 / 39916800.0) + r2 * (1.0 / 6227020800.0);
    double p67 = (-1.0 / 1307674368000.0) + r2 * (1.0 / 355687428096000.0);
    double c3_hi = -1.0 / 6.0, c3_lo = slime_u64_to_f64(0xbc65555555555555ULL);
    double r3 = r * r2;
    double r3_lo = __slime_cr_fma(r, r2, -r3) + r * r2d.lo;
    dd_t t3 = two_prod(r3, c3_hi);
    double tail = r3 * (r2 * (1.0 / 120.0) + r4 * (p23 + r4 * (p45 + r4 * p67))) + t3.lo + r3 * c3_lo + r3_lo * c3_hi;
    dd_t h = fast_two_sum(r, t3.hi);
    return fast_two_sum(h.hi, h.lo + tail);
}

static inline dd_t cos_poly_stage1(double r) {
    dd_t r2d = two_prod(r, r);
    double r2 = r2d.hi, r4 = r2 * r2;
    double p23 = (1.0 / 24.0) + r2 * (-1.0 / 720.0);
    double p45 = (1.0 / 40320.0) + r2 * (-1.0 / 3628800.0);
    double p67 = (1.0 / 479001600.0) + r2 * (-1.0 / 87178291200.0);
    double p89 = (1.0 / 20922789888000.0) + r2 * (-1.0 / 6402373705728000.0);
    dd_t t2 = two_prod(r2, -0.5);
    double tail = r4 * (p23 + r4 * (p45 + r4 * (p67 + r4 * p89))) + t2.lo - 0.5 * r2d.lo;
    dd_t h = fast_two_sum(1.0, t2.hi);
    return fast_two_sum(h.hi, h.lo + tail);
}

static inline void ph_mul64(uint64_t a, uint64_t b, uint64_t *hi_out, uint64_t *lo_out) {
    uint64_t al = a & 0xffffffffULL, ah = a >> 32;
    uint64_t bl = b & 0xffffffffULL, bh = b >> 32;
    uint64_t p0 = al * bl, p1 = al * bh, p2 = ah * bl, p3 = ah * bh;
    uint64_t mid = (p0 >> 32) + (p1 & 0xffffffffULL) + (p2 & 0xffffffffULL);
    *lo_out = (p0 & 0xffffffffULL) | (mid << 32);
    *hi_out = p3 + (p1 >> 32) + (p2 >> 32) + (mid >> 32);
}

static inline int reduce_pio2_f64(double x, double ax, int64_t *q_out, dd_t *r_out) {
    if (ax <= 65536.0) {
        double q = round_nearest(x * TWO_OVER_PI_HI);
        dd_t p1 = two_prod(q, PI_2_HI);
        dd_t p2 = two_prod(q, PI_2_LO);
        dd_t s = two_sum(x - p1.hi, -p2.hi);
        *q_out = (int64_t)q;
        *r_out = two_sum(s.hi, s.lo - p1.lo - p2.lo - q * PI_2_TAIL);
        return 1;
    }
    uint64_t bits = slime_f64_to_u64(ax);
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
    if (lz > 20) return 0;
    uint64_t top = (lz == 0) ? f0 : ((f0 << lz) | (f1 >> (64 - lz)));
    uint64_t bot = (lz == 0) ? f1 : (f1 << lz);
    double f_hi = (double)(top >> 11) * slime_u64_to_f64((uint64_t)(1023 - 53 - lz) << 52);
    uint64_t lo_u64 = ((top & 0x7ffULL) << 42) | (bot >> 22);
    double f_lo = (double)lo_u64 * slime_u64_to_f64((uint64_t)(1023 - 106 - lz) << 52);
    if (f_neg ^ (x < 0.0)) { f_hi = -f_hi; f_lo = -f_lo; }
    if (x < 0.0) quad = (-quad) & 3;
    dd_t p1 = two_prod(f_hi, PI_2_HI);
    *q_out = quad;
    *r_out = two_sum(p1.hi, p1.lo + f_hi * PI_2_LO + f_lo * PI_2_HI);
    return 1;
}

static void sincos_reduced_dd(dd_t r, dd_t *s_out, dd_t *c_out) {
    int neg = r.hi < 0.0;
    double rh = neg ? -r.hi : r.hi, rl = neg ? -r.lo : r.lo;
    int k = (int)(rh * (128.0 / PI_HI) + 0.5);
    double kf = (double)k;
    dd_t k1 = two_prod(kf, PI_HI / 128.0);
    dd_t s = two_sum(rh, -k1.hi);
    dd_t d = two_sum(s.hi, (s.lo - k1.lo) - kf * (PI_LO / 128.0) + rl);
    double d2 = d.hi * d.hi;
    double sd_t = d.hi * d2 * (-1.0 / 6.0 + d2 * (1.0 / 120.0 + d2 * (-1.0 / 5040.0)));
    double cd_t = d2 * (-0.5 + d2 * (1.0 / 24.0 + d2 * (-1.0 / 720.0 + d2 / 40320.0)));
    double sh = SIN_TBL[k][0], sl = SIN_TBL[k][1], ch = COS_TBL[k][0], cl = COS_TBL[k][1];
    dd_t cdh = two_prod(ch, d.hi);
    dd_t si = two_sum(sh, cdh.hi);
    dd_t sv = fast_two_sum(si.hi, si.lo + sl + cdh.lo + cl * d.hi + sh * cd_t + ch * (d.lo + sd_t));
    dd_t sdh = two_prod(sh, d.hi);
    dd_t ci = two_sum(ch, -sdh.hi);
    dd_t cv = fast_two_sum(ci.hi, ci.lo + cl - sdh.lo - sl * d.hi + ch * cd_t - sh * (d.lo + sd_t));
    if (neg) { sv.hi = -sv.hi; sv.lo = -sv.lo; }
    *s_out = sv; *c_out = cv;
}

static double trig_slow(double x, int kind) {
    static const int lens[5] = { 4, 8, 16, 32, 64 };
    slime_bf_t r, s, c, val, num, den;
    int q; int64_t r_err, sc_err; double res;
    for (int i = 0; i < 5; i++) {
        int len = lens[i];
        slime_bf_reduce_pio2(x, len, &q, &r, &r_err);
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
        if (slime_bf_round_f64_checked(&val, v_err, &res)) return res;
    }
    return slime_bf_to_f64_exact(&val);
}

double __slime_cr_sin(double x) {
    if (x != x || x == INF64 || x == NINF64) return NAN64;
    if (x == 0.0) return x;
    double ax = __builtin_fabs(x), res;
    if (ax <= FRAC_PI_4_D) {
        dd_t s = sin_poly_stage1(x);
        if (round_f64_fast(s.hi, s.lo, ax * 1e-17, &res)) return res;
        dd_t ss, cc; sincos_reduced_dd((dd_t){ x, 0.0 }, &ss, &cc);
        if (__builtin_fabs(ss.hi) > 1e-5 && round_f64_fast(ss.hi, ss.lo, __builtin_fabs(ss.hi) * 1e-19, &res)) return res;
        return trig_slow(x, 0);
    }
    if (ax <= FRAC_PI_2_D) {
        dd_t r = two_sum(PI_2_HI, -ax);
        dd_t c = cos_poly_stage1(r.hi);
        double lo = c.lo - r.hi * (1.0 - r.hi * r.hi * (1.0 / 6.0)) * (r.lo + PI_2_LO);
        double hi = (x < 0.0) ? -c.hi : c.hi, rlo = (x < 0.0) ? -lo : lo;
        if (round_f64_fast(hi, rlo, __builtin_fabs(hi) * 1e-17, &res)) return res;
    }
    int64_t q; dd_t r;
    if (reduce_pio2_f64(x, ax, &q, &r)) {
        if (__builtin_fabs(r.hi) > 1e-6) {
            dd_t v1;
            if ((q & 1) == 0) {
                v1 = sin_poly_stage1(r.hi);
                v1.lo += (1.0 - 0.5 * r.hi * r.hi) * r.lo;
            } else {
                v1 = cos_poly_stage1(r.hi);
                v1.lo -= r.hi * (1.0 - r.hi * r.hi * (1.0 / 6.0)) * r.lo;
            }
            if ((q & 2) != 0) { v1.hi = -v1.hi; v1.lo = -v1.lo; }
            if (__builtin_fabs(v1.hi) > 1e-5 && round_f64_fast(v1.hi, v1.lo, __builtin_fabs(v1.hi) * 2e-17, &res)) return res;
            dd_t s, c; sincos_reduced_dd(r, &s, &c);
            dd_t v;
            switch (q & 3) {
                case 0: v = s; break;
                case 1: v = c; break;
                case 2: v = (dd_t){ -s.hi, -s.lo }; break;
                default: v = (dd_t){ -c.hi, -c.lo }; break;
            }
            if (__builtin_fabs(v.hi) > 1e-5 && round_f64_fast(v.hi, v.lo, __builtin_fabs(v.hi) * 1e-19, &res)) return res;
        }
    }
    return trig_slow(x, 0);
}

double __slime_cr_cos(double x) {
    if (x != x || x == INF64 || x == NINF64) return NAN64;
    double ax = __builtin_fabs(x), res;
    if (ax <= FRAC_PI_4_D) {
        dd_t c = cos_poly_stage1(x);
        if (round_f64_fast(c.hi, c.lo, 1e-17, &res)) return res;
        dd_t ss, cc; sincos_reduced_dd((dd_t){ x, 0.0 }, &ss, &cc);
        if (__builtin_fabs(cc.hi) > 1e-5 && round_f64_fast(cc.hi, cc.lo, __builtin_fabs(cc.hi) * 1e-19, &res)) return res;
        return trig_slow(x, 1);
    }
    if (ax <= FRAC_PI_2_D) {
        dd_t r = two_sum(PI_2_HI, -ax);
        dd_t s = sin_poly_stage1(r.hi);
        if (__builtin_fabs(s.hi) > 1e-5 && round_f64_fast(s.hi, s.lo + (1.0 - 0.5 * r.hi * r.hi) * (r.lo + PI_2_LO), __builtin_fabs(s.hi) * 2e-17, &res)) return res;
    }
    int64_t q; dd_t r;
    if (reduce_pio2_f64(x, ax, &q, &r)) {
        dd_t s, c; sincos_reduced_dd(r, &s, &c);
        dd_t v;
        switch (q & 3) {
            case 0: v = c; break;
            case 1: v = (dd_t){ -s.hi, -s.lo }; break;
            case 2: v = (dd_t){ -c.hi, -c.lo }; break;
            default: v = s; break;
        }
        if (__builtin_fabs(v.hi) > 1e-5 && round_f64_fast(v.hi, v.lo, __builtin_fabs(v.hi) * 1e-19, &res)) return res;
    }
    return trig_slow(x, 1);
}

double __slime_cr_tan(double x) {
    if (x != x || x == INF64 || x == NINF64) return NAN64;
    if (x == 0.0) return x;
    double ax = __builtin_fabs(x), res;
    if (ax <= FRAC_PI_4_D) {
        dd_t v = dd_div_fast(sin_poly_stage1(x), cos_poly_stage1(x));
        if (round_f64_fast(v.hi, v.lo, __builtin_fabs(v.hi) * 1e-17, &res)) return res;
        dd_t s2, c2; sincos_reduced_dd((dd_t){ x, 0.0 }, &s2, &c2);
        if (__builtin_fabs(s2.hi) > 1e-5 && __builtin_fabs(c2.hi) > 1e-5) {
            dd_t v2 = dd_div_fast(s2, c2);
            if (round_f64_fast(v2.hi, v2.lo, __builtin_fabs(v2.hi) * 2e-19, &res)) return res;
        }
        return trig_slow(x, 2);
    }
    if (ax <= FRAC_PI_2_D) {
        dd_t r = two_sum(PI_2_HI, -ax);
        if (r.hi > 1e-5) {
            dd_t s = sin_poly_stage1(r.hi), c = cos_poly_stage1(r.hi);
            dd_t v = dd_div_fast(c, s);
            double dr = -(PI_2_LO + r.lo) / (s.hi * s.hi);
            double hi = (x < 0.0) ? -v.hi : v.hi, lo = (x < 0.0) ? -(v.lo + dr) : (v.lo + dr);
            if (round_f64_fast(hi, lo, __builtin_fabs(hi) * 2e-17, &res)) return res;
        }
    }
    int64_t q; dd_t r;
    if (reduce_pio2_f64(x, ax, &q, &r)) {
        dd_t s, c; sincos_reduced_dd(r, &s, &c);
        dd_t num = ((q & 1) == 0) ? s : (dd_t){ -c.hi, -c.lo };
        dd_t den = ((q & 1) == 0) ? c : s;
        if (__builtin_fabs(num.hi) > 1e-5 && __builtin_fabs(den.hi) > 1e-5) {
            dd_t v = dd_div_fast(num, den);
            if (round_f64_fast(v.hi, v.lo, __builtin_fabs(v.hi) * 2e-19, &res)) return res;
        }
    }
    return trig_slow(x, 2);
}

static dd_t atan_pos_stage1(double a) {
    int inv = a > 1.0;
    double u, u_lo;
    if (inv) { double q = 1.0 / a; u = q; u_lo = __slime_cr_fma(-q, a, 1.0) * q; }
    else { u = a; u_lo = 0.0; }
    int k = (int)(u * 32.0 + 0.5);
    double c = (double)k * (1.0 / 32.0);
    double num = u - c, den = __slime_cr_fma(u, c, 1.0), inv_den = 1.0 / den;
    double t = num * inv_den;
    double den_lo = __slime_cr_fma(u, c, 1.0 - den);
    double t_lo = (__slime_cr_fma(-t, den, num) + u_lo - t * den_lo) * inv_den;
    double t2 = t * t;
    double p_tail = t * t2 * ((-1.0 / 3.0 + t2 * 0.2) + (t2 * t2) * (-1.0 / 7.0 + t2 / 9.0));
    double ah = ATAN_TBL[k][0], al = ATAN_TBL[k][1];
    if (inv) {
        dd_t s1 = two_sum(PI_2_HI, -ah);
        dd_t s2 = two_sum(s1.hi, -t);
        return (dd_t){ s2.hi, (s1.lo + s2.lo) + (PI_2_LO - al) - (t_lo + p_tail) };
    }
    if (ah == 0.0) return fast_two_sum(t, t_lo + p_tail);
    dd_t s = two_sum(ah, t);
    return (dd_t){ s.hi, s.lo + al + t_lo + p_tail };
}

static inline dd_t atan_plus_tail_dd(dd_t t) {
    const double c3_hi = -1.0 / 3.0;
    const double c3_lo = slime_u64_to_f64(0xbc75555555555555ULL);
    dd_t t2 = two_prod(t.hi, t.hi);
    dd_t t3 = two_prod(t.hi, t2.hi);
    dd_t c3 = two_prod(t3.hi, c3_hi);
    double rest = t3.hi * (t2.hi * (0.2 + t2.hi * (-1.0 / 7.0
        + t2.hi * (1.0 / 9.0 + t2.hi * (-1.0 / 11.0 + t2.hi * (1.0 / 13.0 - t2.hi / 15.0))))));
    double tail_lo = c3.lo + t3.hi * c3_lo + c3_hi * (t3.lo + t.hi * t2.lo + t.lo * t2.hi) + rest;
    return dd_add(t, (dd_t){ c3.hi, tail_lo });
}

static dd_t atan_pos_dd(dd_t a) {
    int inv = a.hi > 1.0;
    dd_t u = inv ? dd_div_fast((dd_t){ 1.0, 0.0 }, a) : a;
    int k = (int)(u.hi * 32.0 + 0.5);
    double c = (double)k * (1.0 / 32.0);
    dd_t t = dd_div_fast(dd_add_d(u, -c), dd_add_d(dd_mul_d(u, c), 1.0));
    dd_t v = dd_add((dd_t){ ATAN_TBL[k][0], ATAN_TBL[k][1] }, atan_plus_tail_dd(t));
    return inv ? dd_add((dd_t){ PI_2_HI, PI_2_LO }, (dd_t){ -v.hi, -v.lo }) : v;
}

static dd_t atan2_dd(dd_t y, dd_t x) {
    int k = (int)((y.hi / x.hi) * 32.0 + 0.5);
    double c = (double)k * (1.0 / 32.0);
    dd_t xc = dd_mul_d(x, c);
    dd_t t = dd_div_fast(dd_add(y, (dd_t){ -xc.hi, -xc.lo }), dd_add(x, dd_mul_d(y, c)));
    return dd_add((dd_t){ ATAN_TBL[k][0], ATAN_TBL[k][1] }, atan_plus_tail_dd(t));
}

static dd_t atan2_pos_dd(double ay, double ax) {
    int swap = ay > ax;
    double num = swap ? ax : ay, den = swap ? ay : ax;
    int k = (int)((num / den) * 32.0 + 0.5);
    double c = (double)k * (1.0 / 32.0);
    dd_t cx = two_prod(c, den), cy = two_prod(c, num);
    dd_t n = two_sum(num, -cx.hi), d = two_sum(den, cy.hi);
    dd_t t = dd_div_fast((dd_t){ n.hi, n.lo - cx.lo }, (dd_t){ d.hi, d.lo + cy.lo });
    dd_t v = dd_add((dd_t){ ATAN_TBL[k][0], ATAN_TBL[k][1] }, atan_plus_tail_dd(t));
    return swap ? dd_add((dd_t){ PI_2_HI, PI_2_LO }, (dd_t){ -v.hi, -v.lo }) : v;
}

double __slime_cr_atan(double x) {
    if (x != x) return NAN64;
    if (x == 0.0) return x;
    if (x == INF64) return PI_2_HI;
    if (x == NINF64) return -PI_2_HI;
    double ax = __builtin_fabs(x), res;
    if (ax < 1e-4) {
        double x2 = x * x;
        if (round_f64_fast(x, x * x2 * (-1.0 / 3.0 + x2 * 0.2), ax * 1e-20, &res)) return res;
    } else if (ax < 1e290) {
        dd_t v1 = atan_pos_stage1(ax);
        double hi = (x < 0.0) ? -v1.hi : v1.hi, lo = (x < 0.0) ? -v1.lo : v1.lo;
        if (round_f64_fast(hi, lo, __builtin_fabs(hi) * 1e-18, &res)) return res;
        dd_t v2 = atan_pos_dd((dd_t){ ax, 0.0 });
        double vh = (x < 0.0) ? -v2.hi : v2.hi, vl = (x < 0.0) ? -v2.lo : v2.lo;
        if (round_f64_fast(vh, vl, __builtin_fabs(vh) * 2e-20, &res)) return res;
    }
    static const int lens[5] = { 4, 8, 16, 32, 64 };
    slime_bf_t bx, val; int64_t err;
    for (int i = 0; i < 5; i++) {
        slime_bf_from_f64(&bx, x, lens[i]);
        slime_bf_atan(&val, &err, &bx, lens[i]);
        if (slime_bf_round_f64_checked(&val, err, &res)) return res;
    }
    return slime_bf_to_f64_exact(&val);
}

static double atan2_special(double y, double x, int sy, int sx) {
    if (y == 0.0) return sx ? (sy ? -PI_HI : PI_HI) : y;
    if (x == 0.0) return sy ? -PI_2_HI : PI_2_HI;
    if (x == INF64 || x == NINF64) {
        if (y == INF64 || y == NINF64) {
            double v = sx ? (3.0 * PI_HI * 0.25) : (PI_HI * 0.25);
            return sy ? -v : v;
        }
        return sx ? (sy ? -PI_HI : PI_HI) : (sy ? -0.0 : 0.0);
    }
    return sy ? -PI_2_HI : PI_2_HI;
}

double __slime_cr_atan2(double y, double x) {
    if (y != y || x != x) return NAN64;
    int sy = (slime_f64_to_u64(y) >> 63) != 0ULL;
    int sx = (slime_f64_to_u64(x) >> 63) != 0ULL;
    if (y == 0.0 || x == 0.0 || x == INF64 || x == NINF64 || y == INF64 || y == NINF64)
        return atan2_special(y, x, sy, sx);
    double ay = __builtin_fabs(y), ax = __builtin_fabs(x), res;
    if (ay > 1e-290 && ax > 1e-290 && ay < 1e290 && ax < 1e290) {
        int swap = ay > ax;
        double num = swap ? ax : ay, den = swap ? ay : ax;
        int k = (int)((num / den) * 32.0 + 0.5);
        double c = (double)k * (1.0 / 32.0);
        dd_t np = two_prod(-c, den), ns = two_sum(num, np.hi);
        double nh_lo = ns.lo + np.lo;
        dd_t dp = two_prod(c, num), ds = two_sum(den, dp.hi);
        double dh_lo = ds.lo + dp.lo;
        double inv_dh = 1.0 / ds.hi;
        double t = ns.hi * inv_dh;
        double t_lo = (__slime_cr_fma(-t, ds.hi, ns.hi) + nh_lo - t * dh_lo) * inv_dh;
        double ah = ATAN_TBL[k][0], al = ATAN_TBL[k][1];
        double t2 = t * t;
        double p_tail = t * t2 * ((-1.0 / 3.0 + t2 * 0.2) + (t2 * t2) * (-1.0 / 7.0 + t2 / 9.0));
        dd_t r0;
        if (swap) {
            dd_t s1 = two_sum(PI_2_HI, -ah);
            dd_t s2 = two_sum(s1.hi, -t);
            r0 = (dd_t){ s2.hi, (s1.lo + s2.lo) + (PI_2_LO - al) - (t_lo + p_tail) };
        }
        else if (ah == 0.0) { r0 = fast_two_sum(t, t_lo + p_tail); }
        else { dd_t s = two_sum(ah, t); r0 = (dd_t){ s.hi, s.lo + al + t_lo + p_tail }; }
        dd_t r1 = r0;
        if (sx) {
            dd_t s = two_sum(PI_HI, -r0.hi);
            r1 = (dd_t){ s.hi, s.lo + PI_LO - r0.lo };
        }
        double hi = sy ? -r1.hi : r1.hi, lo = sy ? -r1.lo : r1.lo;
        if (__builtin_fabs(hi) > 1e-290 && round_f64_fast(hi, lo, __builtin_fabs(hi) * 2e-18, &res)) return res;
        dd_t v = atan2_pos_dd(ay, ax);
        if (sx) v = dd_add((dd_t){ PI_HI, PI_LO }, (dd_t){ -v.hi, -v.lo });
        double vh = sy ? -v.hi : v.hi, vl = sy ? -v.lo : v.lo;
        if (__builtin_fabs(vh) > 1e-290 && round_f64_fast(vh, vl, __builtin_fabs(vh) * 3e-20, &res)) return res;
    }
    static const int lens[5] = { 4, 8, 16, 32, 64 };
    slime_bf_t by, bx, ratio, val, pi, tmp; int64_t err;
    for (int i = 0; i < 5; i++) {
        int len = lens[i];
        slime_bf_from_f64(&by, ay, len);
        slime_bf_from_f64(&bx, ax, len);
        slime_bf_div(&ratio, &by, &bx, len);
        slime_bf_atan(&val, &err, &ratio, len);
        if (sx) { slime_bf_pi(&pi, len); slime_bf_sub(&tmp, &pi, &val, len); slime_bf_copy(&val, &tmp); }
        if (sy) slime_bf_neg(&val);
        if (slime_bf_round_f64_checked(&val, err + 2, &res)) return res;
    }
    return slime_bf_to_f64_exact(&val);
}

static inline dd_t asin_tail_dd(double u) {
    double c0_lo = slime_u64_to_f64(0x3c65555555555555ULL);
    dd_t zd = two_prod(u, u);
    double z = zd.hi, z2 = z * z, z4 = z2 * z2, z8 = z4 * z4;
    double lo = ((AC(1) + z * AC(2)) + z2 * (AC(3) + z * AC(4)))
        + z4 * ((AC(5) + z * AC(6)) + z2 * (AC(7) + z * AC(8)));
    double mid = ((AC(9) + z * AC(10)) + z2 * (AC(11) + z * AC(12)))
        + z4 * ((AC(13) + z * AC(14)) + z2 * (AC(15) + z * AC(16)));
    double hi0 = ((AC(17) + z * AC(18)) + z2 * (AC(19) + z * AC(20)))
        + z4 * ((AC(21) + z * AC(22)) + z2 * (AC(23) + z * AC(24)));
    double hi1 = (AC(25) + z * AC(26)) + z2 * AC(27);
    double rest = z * ((lo + z8 * mid) + (z8 * z8) * (hi0 + z8 * hi1));
    dd_t c0z = two_prod(AC(0), z);
    dd_t t = two_prod(u, c0z.hi);
    dd_t r = two_prod(u, z * rest);
    dd_t h = two_sum(t.hi, r.hi);
    double rem = h.lo + t.lo + r.lo + u * (c0z.lo + c0_lo * z + AC(0) * zd.lo);
    return fast_two_sum(h.hi, rem);
}

double __slime_cr_asin(double x) {
    if (x != x || __builtin_fabs(x) > 1.0) return NAN64;
    if (x == 0.0) return x;
    if (x == 1.0) return PI_2_HI;
    if (x == -1.0) return -PI_2_HI;
    double ax = __builtin_fabs(x), res;
    dd_t r0;
    if (ax <= 0.5) {
        dd_t t = asin_tail_dd(ax);
        dd_t h = fast_two_sum(ax, t.hi);
        r0 = (dd_t){ h.hi, h.lo + t.lo };
    } else {
        double w = (1.0 - ax) * 0.5, u = __builtin_sqrt(w), u2 = u * u;
        double u_lo = __slime_cr_fma(-u, u, w) / (2.0 * u);
        double du = u_lo * (1.0 + u2 * (0.5 + u2 * (0.375 + u2 * 0.3125)));
        dd_t t = asin_tail_dd(u);
        dd_t h1 = two_sum(PI_2_HI, -2.0 * u);
        dd_t h2 = two_sum(h1.hi, -2.0 * t.hi);
        r0 = (dd_t){ h2.hi, (h1.lo + h2.lo) + PI_2_LO - 2.0 * (du + t.lo) };
    }
    double hi = (x < 0.0) ? -r0.hi : r0.hi, lo = (x < 0.0) ? -r0.lo : r0.lo;
    if (round_f64_fast(hi, lo, __builtin_fabs(hi) * 3e-18, &res)) return res;
    dd_t v;
    if (ax <= 0.5) {
        dd_t x2 = two_prod(ax, ax);
        v = atan2_dd((dd_t){ ax, 0.0 }, dd_sqrt(dd_add_d((dd_t){ -x2.hi, -x2.lo }, 1.0)));
    } else {
        dd_t num = two_sum(1.0, -ax), den = two_sum(1.0, ax);
        dd_t a = atan_pos_dd(dd_sqrt(dd_div_fast(num, den)));
        v = dd_add((dd_t){ PI_2_HI, PI_2_LO }, (dd_t){ -2.0 * a.hi, -2.0 * a.lo });
    }
    double vh = (x < 0.0) ? -v.hi : v.hi, vl = (x < 0.0) ? -v.lo : v.lo;
    if (round_f64_fast(vh, vl, __builtin_fabs(vh) * 3e-20, &res)) return res;
    static const int lens[5] = { 4, 8, 16, 32, 64 };
    slime_bf_t bx, one, b2, om, sq, ratio, a, pi2, val; int64_t err;
    for (int i = 0; i < 5; i++) {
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
            slime_bf_pi(&pi2, len); slime_bf_scale2(&pi2, -1);
            slime_bf_sub(&val, &pi2, &a, len);
            err += 2;
        }
        if (x < 0.0) slime_bf_neg(&val);
        if (slime_bf_round_f64_checked(&val, err, &res)) return res;
    }
    return slime_bf_to_f64_exact(&val);
}

double __slime_cr_acos(double x) {
    if (x != x || __builtin_fabs(x) > 1.0) return NAN64;
    if (x == 1.0) return 0.0;
    if (x == -1.0) return PI_HI;
    double ax = __builtin_fabs(x), res;
    dd_t r0;
    if (ax <= 0.5) {
        dd_t t = asin_tail_dd(ax);
        if (x < 0.0) {
            dd_t h1 = two_sum(PI_2_HI, ax), h2 = two_sum(h1.hi, t.hi);
            r0 = (dd_t){ h2.hi, (h1.lo + h2.lo) + PI_2_LO + t.lo };
        } else {
            dd_t h1 = two_sum(PI_2_HI, -ax), h2 = two_sum(h1.hi, -t.hi);
            r0 = (dd_t){ h2.hi, (h1.lo + h2.lo) + PI_2_LO - t.lo };
        }
    } else {
        double w = (1.0 - ax) * 0.5, u = __builtin_sqrt(w), u2 = u * u;
        double u_lo = __slime_cr_fma(-u, u, w) / (2.0 * u);
        double du = u_lo * (1.0 + u2 * (0.5 + u2 * (0.375 + u2 * 0.3125)));
        dd_t t = asin_tail_dd(u);
        if (x < 0.0) {
            dd_t h1 = two_sum(PI_HI, -2.0 * u), h2 = two_sum(h1.hi, -2.0 * t.hi);
            r0 = (dd_t){ h2.hi, (h1.lo + h2.lo) + PI_LO - 2.0 * (du + t.lo) };
        } else {
            dd_t h = fast_two_sum(2.0 * u, 2.0 * t.hi);
            r0 = (dd_t){ h.hi, h.lo + 2.0 * (du + t.lo) };
        }
    }
    if (round_f64_fast(r0.hi, r0.lo, __builtin_fabs(r0.hi) * 3e-18, &res)) return res;
    dd_t v;
    if (ax <= 0.5) {
        dd_t x2 = two_prod(ax, ax);
        dd_t s = atan2_dd((dd_t){ ax, 0.0 }, dd_sqrt(dd_add_d((dd_t){ -x2.hi, -x2.lo }, 1.0)));
        v = (x < 0.0) ? dd_add((dd_t){ PI_2_HI, PI_2_LO }, s) : dd_add((dd_t){ PI_2_HI, PI_2_LO }, (dd_t){ -s.hi, -s.lo });
    } else {
        dd_t num = two_sum(1.0, -ax), den = two_sum(1.0, ax);
        dd_t a = atan_pos_dd(dd_sqrt(dd_div_fast(num, den)));
        dd_t ta = (dd_t){ 2.0 * a.hi, 2.0 * a.lo };
        v = (x < 0.0) ? dd_add((dd_t){ PI_HI, PI_LO }, (dd_t){ -ta.hi, -ta.lo }) : ta;
    }
    if (round_f64_fast(v.hi, v.lo, __builtin_fabs(v.hi) * 3e-20, &res)) return res;
    static const int lens[5] = { 4, 8, 16, 32, 64 };
    slime_bf_t bx, one, b2, om, sq, ratio, a, pi, val; int64_t err;
    for (int i = 0; i < 5; i++) {
        int len = lens[i];
        slime_bf_from_f64(&bx, x, len);
        slime_bf_from_u64(&one, 1ULL, len);
        if (ax <= 0.5) {
            slime_bf_mul(&b2, &bx, &bx, len);
            slime_bf_sub(&om, &one, &b2, len);
            slime_bf_sqrt(&sq, &om, len);
            slime_bf_div(&ratio, &bx, &sq, len);
            slime_bf_atan(&a, &err, &ratio, len);
            slime_bf_pi(&pi, len); slime_bf_scale2(&pi, -1);
            slime_bf_sub(&val, &pi, &a, len);
        } else if (x > 0.0) {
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
        if (slime_bf_round_f64_checked(&val, err, &res)) return res;
    }
    return slime_bf_to_f64_exact(&val);
}
