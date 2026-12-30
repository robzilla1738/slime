/* Stack-allocated arbitrary-precision binary float (256..4096 bits), mirroring bf.rs. */
#include "slime_math_bf.h"
#include "slime_math.h"
#include "slime_math_tables.h"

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

static inline uint64_t div128_64(uint64_t hi, uint64_t lo, uint64_t d, uint64_t *rem_out) {
    /* Binary long division for precondition hi < d (zero __udivti3 dependency). */
    uint64_t r = hi;
    uint64_t q = 0ULL;
    for (int i = 63; i >= 0; i--) {
        uint64_t bit = (lo >> i) & 1ULL;
        int ovf = (r >> 63) != 0ULL;
        r = (r << 1) | bit;
        if (ovf || r >= d) {
            r -= d;
            q |= 1ULL << i;
        }
    }
    *rem_out = r;
    return q;
}

void slime_bf_zero(slime_bf_t *out, int len) {
    out->neg = 0;
    out->zero = 1;
    out->exp = 0;
    out->len = len;
    for (int i = 0; i < SLIME_BF_MAX_WORDS; i++) out->limbs[i] = 0ULL;
}

void slime_bf_copy(slime_bf_t *dst, const slime_bf_t *src) {
    dst->neg = src->neg;
    dst->zero = src->zero;
    dst->exp = src->exp;
    dst->len = src->len;
    for (int i = 0; i < src->len; i++) dst->limbs[i] = src->limbs[i];
    for (int i = src->len; i < SLIME_BF_MAX_WORDS; i++) dst->limbs[i] = 0ULL;
}

static void normalize_slice(slime_bf_t *out, const uint64_t *raw, int raw_len, int neg, int64_t top_exp, int len) {
    int first = 0;
    while (first < raw_len && raw[first] == 0ULL) first++;
    if (first == raw_len) {
        slime_bf_zero(out, len);
        return;
    }
    int lz = __builtin_clzll(raw[first]);
    out->neg = neg;
    out->zero = 0;
    out->exp = top_exp - (int64_t)first * 64 - (int64_t)lz;
    out->len = len;
    int avail = raw_len - first;
    int take = (len < avail) ? len : avail;
    if (lz == 0) {
        for (int i = 0; i < take; i++) out->limbs[i] = raw[first + i];
    } else {
        for (int i = 0; i < take; i++) {
            uint64_t hi = raw[first + i] << lz;
            uint64_t lo = (first + i + 1 < raw_len) ? (raw[first + i + 1] >> (64 - lz)) : 0ULL;
            out->limbs[i] = hi | lo;
        }
    }
    for (int i = take; i < SLIME_BF_MAX_WORDS; i++) out->limbs[i] = 0ULL;
}

void slime_bf_from_u64(slime_bf_t *out, uint64_t val, int len) {
    slime_bf_zero(out, len);
    if (val == 0ULL) return;
    int lz = __builtin_clzll(val);
    out->zero = 0;
    out->exp = 63 - (int64_t)lz;
    out->limbs[0] = val << lz;
}

void slime_bf_from_i64(slime_bf_t *out, int64_t val, int len) {
    uint64_t mag = (val < 0) ? (0ULL - (uint64_t)val) : (uint64_t)val;
    slime_bf_from_u64(out, mag, len);
    if (val < 0 && !out->zero) out->neg = 1;
}

void slime_bf_from_f64(slime_bf_t *out, double x, int len) {
    slime_bf_zero(out, len);
    uint64_t bits = slime_f64_to_u64(x);
    int neg = (bits >> 63) != 0ULL;
    int64_t e_raw = (int64_t)((bits >> 52) & 0x7ffULL);
    uint64_t frac = bits & 0x000fffffffffffffULL;
    if (e_raw == 0 && frac == 0ULL) return;
    int64_t exp = (e_raw == 0) ? -1022 : (e_raw - 1023);
    uint64_t mant = (e_raw == 0) ? frac : (frac | (1ULL << 52));
    int lz = __builtin_clzll(mant);
    out->neg = neg;
    out->zero = 0;
    out->exp = exp - ((int64_t)lz - 11);
    out->limbs[0] = mant << lz;
}

static void from_fixed_be(slime_bf_t *out, const uint64_t *src, int src_len, int64_t int_bits, int len) {
    normalize_slice(out, src, src_len, 0, int_bits - 1, len);
}

void slime_bf_pi(slime_bf_t *out, int len) { from_fixed_be(out, PI_WORDS, 68, 4, len); }
void slime_bf_ln2(slime_bf_t *out, int len) { from_fixed_be(out, LN2_WORDS, 68, 4, len); }
void slime_bf_neg(slime_bf_t *x) { if (!x->zero) x->neg = !x->neg; }
void slime_bf_scale2(slime_bf_t *x, int64_t k) { if (!x->zero) x->exp += k; }

static int cmp_abs(const slime_bf_t *a, const slime_bf_t *b) {
    if (a->zero && b->zero) return 0;
    if (a->zero) return -1;
    if (b->zero) return 1;
    if (a->exp != b->exp) return (a->exp < b->exp) ? -1 : 1;
    int n = (a->len > b->len) ? a->len : b->len;
    for (int i = 0; i < n; i++) {
        uint64_t av = (i < a->len) ? a->limbs[i] : 0ULL;
        uint64_t bv = (i < b->len) ? b->limbs[i] : 0ULL;
        if (av != bv) return (av < bv) ? -1 : 1;
    }
    return 0;
}

void slime_bf_add(slime_bf_t *out, const slime_bf_t *x, const slime_bf_t *y, int len) {
    if (x->zero) { slime_bf_copy(out, y); out->len = len; return; }
    if (y->zero) { slime_bf_copy(out, x); out->len = len; return; }
    const slime_bf_t *hi = x, *lo = y;
    if (cmp_abs(x, y) < 0) { hi = y; lo = x; }
    int64_t shift = hi->exp - lo->exp;
    int work = len + 1;
    uint64_t a[SLIME_BF_MAX_WORDS + 2];
    uint64_t b[SLIME_BF_MAX_WORDS + 2];
    for (int i = 0; i <= work; i++) { a[i] = 0ULL; b[i] = 0ULL; }
    int copy_hi = (work < hi->len) ? work : hi->len;
    for (int i = 0; i < copy_hi; i++) a[i] = hi->limbs[i];
    if (shift < (int64_t)work * 64) {
        int ws = (int)(shift / 64);
        int bs = (int)(shift % 64);
        for (int i = 0; i < lo->len; i++) {
            int dst = i + ws;
            if (dst > work) break;
            if (bs == 0) {
                b[dst] |= lo->limbs[i];
            } else {
                b[dst] |= lo->limbs[i] >> bs;
                if (dst < work) b[dst + 1] |= lo->limbs[i] << (64 - bs);
            }
        }
    } else if (hi->neg != lo->neg) {
        b[work] = 1ULL;
    }
    if (hi->neg == lo->neg) {
        uint64_t carry = 0ULL;
        for (int i = work; i >= 0; i--) {
            uint64_t s1 = a[i] + b[i];
            uint64_t c1 = (s1 < a[i]) ? 1ULL : 0ULL;
            uint64_t s2 = s1 + carry;
            uint64_t c2 = (s2 < s1) ? 1ULL : 0ULL;
            a[i] = s2;
            carry = c1 + c2;
        }
        if (carry) {
            out->neg = hi->neg;
            out->zero = 0;
            out->exp = hi->exp + 1;
            out->len = len;
            out->limbs[0] = (1ULL << 63) | (a[0] >> 1);
            for (int i = 1; i < len; i++) out->limbs[i] = (a[i] >> 1) | (a[i - 1] << 63);
            for (int i = len; i < SLIME_BF_MAX_WORDS; i++) out->limbs[i] = 0ULL;
        } else {
            normalize_slice(out, a, work + 1, hi->neg, hi->exp, len);
        }
    } else {
        uint64_t borrow = 0ULL;
        for (int i = work; i >= 0; i--) {
            uint64_t t1 = a[i] - b[i];
            uint64_t b1 = (a[i] < b[i]) ? 1ULL : 0ULL;
            uint64_t t2 = t1 - borrow;
            uint64_t b2 = (t1 < borrow) ? 1ULL : 0ULL;
            a[i] = t2;
            borrow = b1 + b2;
        }
        normalize_slice(out, a, work + 1, hi->neg, hi->exp, len);
    }
}

void slime_bf_sub(slime_bf_t *out, const slime_bf_t *a, const slime_bf_t *b, int len) {
    slime_bf_t nb;
    slime_bf_copy(&nb, b);
    slime_bf_neg(&nb);
    slime_bf_add(out, a, &nb, len);
}

void slime_bf_mul(slime_bf_t *out, const slime_bf_t *a, const slime_bf_t *b, int len) {
    if (a->zero || b->zero) { slime_bf_zero(out, len); return; }
    int n = len + 1;
    int na = (a->len < n) ? a->len : n;
    int nb = (b->len < n) ? b->len : n;
    uint64_t prod[SLIME_BF_MAX_WORDS * 2 + 4];
    for (int i = 0; i < n + 2; i++) prod[i] = 0ULL;
    for (int i = na - 1; i >= 0; i--) {
        uint64_t ai = a->limbs[i];
        if (!ai) continue;
        uint64_t carry = 0ULL;
        int lim = (nb < n + 1 - i) ? nb : (n + 1 - i);
        for (int j = lim - 1; j >= 0; j--) {
            int idx = i + j + 1;
            u128_t p = mul64(ai, b->limbs[j]);
            uint64_t s1 = p.lo + prod[idx];
            uint64_t c1 = (s1 < p.lo) ? 1ULL : 0ULL;
            uint64_t s2 = s1 + carry;
            uint64_t c2 = (s2 < s1) ? 1ULL : 0ULL;
            prod[idx] = s2;
            carry = p.hi + c1 + c2;
        }
        int k = i;
        while (carry) {
            uint64_t s = prod[k] + carry;
            carry = (s < prod[k]) ? 1ULL : 0ULL;
            prod[k] = s;
            if (k == 0) break;
            k--;
        }
    }
    normalize_slice(out, prod, n + 2, a->neg ^ b->neg, a->exp + b->exp + 1, len);
}

void slime_bf_div_u64(slime_bf_t *out, const slime_bf_t *a, uint64_t d, int len) {
    if (a->zero) { slime_bf_zero(out, len); return; }
    uint64_t rem = 0ULL;
    uint64_t q[SLIME_BF_MAX_WORDS + 2];
    for (int i = 0; i <= len; i++) {
        uint64_t limb = (i < a->len) ? a->limbs[i] : 0ULL;
        q[i] = div128_64(rem, limb, d, &rem);
    }
    normalize_slice(out, q, len + 1, a->neg, a->exp, len);
}

void slime_bf_recip(slime_bf_t *out, const slime_bf_t *a, int len) {
    slime_bf_t an, two, r, aw, ar, diff, nr;
    slime_bf_copy(&an, a);
    an.neg = 0;
    int64_t shift = an.exp;
    an.exp = 0;
    double seed = 1.0 / ((double)an.limbs[0] * 1.0842021724855044e-19);
    slime_bf_from_u64(&two, 2ULL, len);
    slime_bf_from_f64(&r, seed, len);
    int w = 2;
    for (;;) {
        w = (w * 2 < len) ? w * 2 : len;
        slime_bf_copy(&aw, &an);
        aw.len = w;
        slime_bf_mul(&ar, &aw, &r, w);
        slime_bf_sub(&diff, &two, &ar, w);
        slime_bf_mul(&nr, &r, &diff, w);
        slime_bf_copy(&r, &nr);
        if (w == len) break;
    }
    slime_bf_mul(&ar, &an, &r, len);
    slime_bf_sub(&diff, &two, &ar, len);
    slime_bf_mul(out, &r, &diff, len);
    out->neg = a->neg;
    out->exp -= shift;
}

void slime_bf_div(slime_bf_t *out, const slime_bf_t *a, const slime_bf_t *b, int len) {
    if (a->zero) { slime_bf_zero(out, len); return; }
    slime_bf_t inv;
    slime_bf_recip(&inv, b, len);
    slime_bf_mul(out, a, &inv, len);
}

void slime_bf_sqrt(slime_bf_t *out, const slime_bf_t *a, int len) {
    if (a->zero) { slime_bf_zero(out, len); return; }
    slime_bf_t an, three, r, aw, r2, ar2, diff, nr;
    slime_bf_copy(&an, a);
    an.neg = 0;
    int64_t shift = an.exp & ~(int64_t)1;
    an.exp -= shift;
    double ad = (double)an.limbs[0] * 1.0842021724855044e-19 * ((a->exp & 1) ? 2.0 : 1.0);
    slime_bf_from_u64(&three, 3ULL, len);
    slime_bf_from_f64(&r, 1.0 / __builtin_sqrt(ad), len);
    int w = 2;
    for (;;) {
        w = (w * 2 < len) ? w * 2 : len;
        slime_bf_copy(&aw, &an);
        aw.len = w;
        slime_bf_mul(&r2, &r, &r, w);
        slime_bf_mul(&ar2, &aw, &r2, w);
        slime_bf_sub(&diff, &three, &ar2, w);
        slime_bf_mul(&nr, &r, &diff, w);
        slime_bf_scale2(&nr, -1);
        slime_bf_copy(&r, &nr);
        if (w == len) break;
    }
    slime_bf_mul(&r2, &r, &r, len);
    slime_bf_mul(&ar2, &an, &r2, len);
    slime_bf_sub(&diff, &three, &ar2, len);
    slime_bf_mul(&nr, &r, &diff, len);
    slime_bf_scale2(&nr, -1);
    slime_bf_mul(out, &an, &nr, len);
    slime_bf_scale2(out, shift / 2);
}

double slime_bf_to_f64_exact(const slime_bf_t *a) {
    if (a->zero) return a->neg ? -0.0 : 0.0;
    uint64_t sign = a->neg ? (1ULL << 63) : 0ULL;
    if (a->exp > 1023) return slime_u64_to_f64(sign | 0x7ff0000000000000ULL);
    if (a->exp < -1075) return slime_u64_to_f64(sign);
    int rest = 0;
    for (int i = 1; i < a->len; i++) if (a->limbs[i]) { rest = 1; break; }
    if (a->exp >= -1022) {
        uint64_t sig = a->limbs[0] >> 11;
        uint64_t guard = (a->limbs[0] >> 10) & 1ULL;
        int sticky = ((a->limbs[0] & 0x3ffULL) != 0ULL) || rest;
        uint64_t rounded = sig + (uint64_t)(guard && (sticky || (sig & 1ULL)));
        int64_t exp = a->exp;
        if (rounded == (1ULL << 53)) { rounded >>= 1; exp++; }
        if (exp > 1023) return slime_u64_to_f64(sign | 0x7ff0000000000000ULL);
        return slime_u64_to_f64(sign | ((uint64_t)(exp + 1023) << 52) | (rounded & 0x000fffffffffffffULL));
    }
    int sh = (int)(-1022 - a->exp + 11);
    if (sh >= 65) {
        int half = (sh == 65) && (a->limbs[0] > (1ULL << 63) || rest);
        return slime_u64_to_f64(sign | (uint64_t)half);
    }
    uint64_t sig = (sh == 64) ? 0ULL : (a->limbs[0] >> sh);
    uint64_t guard = (sh == 64) ? (a->limbs[0] >> 63) : ((a->limbs[0] >> (sh - 1)) & 1ULL);
    uint64_t mask = (sh == 64) ? ((1ULL << 63) - 1ULL) : ((1ULL << (sh - 1)) - 1ULL);
    int sticky = ((a->limbs[0] & mask) != 0ULL) || rest;
    return slime_u64_to_f64(sign | (sig + (uint64_t)(guard && (sticky || (sig & 1ULL)))));
}

float slime_bf_to_f32_exact(const slime_bf_t *a) {
    if (a->zero) return a->neg ? -0.0f : 0.0f;
    uint32_t sign = a->neg ? (1u << 31) : 0u;
    if (a->exp > 127) return slime_u32_to_f32(sign | 0x7f800000u);
    if (a->exp < -150) return slime_u32_to_f32(sign);
    int rest = 0;
    for (int i = 1; i < a->len; i++) if (a->limbs[i]) { rest = 1; break; }
    if (a->exp >= -126) {
        uint32_t sig = (uint32_t)(a->limbs[0] >> 40);
        uint32_t guard = (uint32_t)((a->limbs[0] >> 39) & 1ULL);
        int sticky = ((a->limbs[0] & ((1ULL << 39) - 1ULL)) != 0ULL) || rest;
        uint32_t rounded = sig + (uint32_t)(guard && (sticky || (sig & 1u)));
        int64_t exp = a->exp;
        if (rounded == (1u << 24)) { rounded >>= 1; exp++; }
        if (exp > 127) return slime_u32_to_f32(sign | 0x7f800000u);
        return slime_u32_to_f32(sign | ((uint32_t)(exp + 127) << 23) | (rounded & 0x7fffffu));
    }
    int sh = (int)(-126 - a->exp + 40);
    if (sh >= 65) {
        int half = (sh == 65) && (a->limbs[0] > (1ULL << 63) || rest);
        return slime_u32_to_f32(sign | (uint32_t)half);
    }
    uint32_t sig = (sh == 64) ? 0u : (uint32_t)(a->limbs[0] >> sh);
    uint32_t guard = (sh == 64) ? (uint32_t)(a->limbs[0] >> 63) : (uint32_t)((a->limbs[0] >> (sh - 1)) & 1ULL);
    uint64_t mask = (sh == 64) ? ((1ULL << 63) - 1ULL) : ((1ULL << (sh - 1)) - 1ULL);
    int sticky = ((a->limbs[0] & mask) != 0ULL) || rest;
    return slime_u32_to_f32(sign | (sig + (uint32_t)(guard && (sticky || (sig & 1u)))));
}

int slime_bf_round_f64_checked(const slime_bf_t *a, int64_t err_exp, double *out) {
    slime_bf_t eps, lo_b, hi_b;
    slime_bf_from_u64(&eps, 1ULL, a->len);
    eps.exp = err_exp;
    slime_bf_sub(&lo_b, a, &eps, a->len);
    slime_bf_add(&hi_b, a, &eps, a->len);
    double lo = slime_bf_to_f64_exact(&lo_b);
    double hi = slime_bf_to_f64_exact(&hi_b);
    if (slime_f64_to_u64(lo) == slime_f64_to_u64(hi)) { *out = lo; return 1; }
    return 0;
}

int slime_bf_round_f32_checked(const slime_bf_t *a, int64_t err_exp, float *out) {
    slime_bf_t eps, lo_b, hi_b;
    slime_bf_from_u64(&eps, 1ULL, a->len);
    eps.exp = err_exp;
    slime_bf_sub(&lo_b, a, &eps, a->len);
    slime_bf_add(&hi_b, a, &eps, a->len);
    float lo = slime_bf_to_f32_exact(&lo_b);
    float hi = slime_bf_to_f32_exact(&hi_b);
    if (slime_f32_to_u32(lo) == slime_f32_to_u32(hi)) { *out = lo; return 1; }
    return 0;
}

static int64_t nearest_int(const slime_bf_t *x) {
    if (x->zero || x->exp < -1) return 0;
    int64_t int_bits = x->exp + 1;
    int64_t k = (int_bits <= 0 || int_bits >= 63) ? 0 : (int64_t)(x->limbs[0] >> (64 - int_bits));
    int64_t frac = (int_bits < 64) ? (int64_t)((x->limbs[0] >> (63 - int_bits)) & 1ULL) : 0;
    if (frac) k++;
    return x->neg ? -k : k;
}

void slime_bf_reduce_pio2(double x, int len, int *quad_out, slime_bf_t *r_out, int64_t *err_out) {
    double abs_x = __builtin_fabs(x);
    slime_bf_t bx, pi2, f, one, nf;
    slime_bf_from_f64(&bx, abs_x, len);
    slime_bf_pi(&pi2, len);
    slime_bf_scale2(&pi2, -1);
    if (bx.exp < 0) {
        if (x < 0.0) slime_bf_neg(&bx);
        slime_bf_copy(r_out, &bx);
        *quad_out = 0;
        *err_out = r_out->exp - ((int64_t)len * 64 - 16);
        return;
    }
    uint64_t bits = slime_f64_to_u64(abs_x);
    int64_t e_raw = (int64_t)((bits >> 52) & 0x7ffULL);
    uint64_t frac = bits & 0x000fffffffffffffULL;
    int64_t e_lsb = (e_raw == 0) ? -1074 : (e_raw - 1023 - 52);
    uint64_t mant = (e_raw == 0) ? frac : (frac | (1ULL << 52));
    int work_words = len + 3;
    int start_word = 0;
    int64_t max_k = e_lsb + 55;
    if (max_k > 128) start_word = (int)((max_k - 64) / 64);
    int avail = 84 - start_word;
    int slice_len = (work_words + 2 < avail) ? (work_words + 2) : avail;
    uint64_t acc[SLIME_BF_MAX_WORDS + 8];
    for (int i = 0; i < SLIME_BF_MAX_WORDS + 8; i++) acc[i] = 0ULL;
    uint64_t carry = 0ULL;
    for (int i = slice_len - 1; i >= 0; i--) {
        u128_t p = mul64(mant, TWO_OVER_PI_WORDS[start_word + i]);
        uint64_t s = p.lo + carry;
        uint64_t c = (s < p.lo) ? 1ULL : 0ULL;
        acc[i + 1] = s;
        carry = p.hi + c;
    }
    acc[0] = carry;
    int64_t top_weight = e_lsb + 3 - 64 * (int64_t)start_word + 64;
    int64_t quad = 0;
    uint64_t frac_words[SLIME_BF_MAX_WORDS + 4];
    for (int i = 0; i < len + 2; i++) frac_words[i] = 0ULL;
    if (top_weight >= 0) {
        int bp0 = (int)top_weight;
        int wi1 = (bp0 - 1) / 64, bi1 = 63 - ((bp0 - 1) % 64);
        int wi0 = bp0 / 64, bi0 = 63 - (bp0 % 64);
        uint64_t b1 = (bp0 > 0 && wi1 < slice_len + 1) ? ((acc[wi1] >> bi1) & 1ULL) : 0ULL;
        uint64_t b0 = (wi0 < slice_len + 1) ? ((acc[wi0] >> bi0) & 1ULL) : 0ULL;
        quad = (int64_t)((b1 << 1) | b0);
        int fb = bp0 + 1;
        int fwi = fb / 64, fbi = fb % 64;
        for (int dst = 0; dst < len + 2; dst++) {
            int src = fwi + dst;
            uint64_t hi = (src < slice_len + 1) ? acc[src] : 0ULL;
            uint64_t lo = (src + 1 < slice_len + 1) ? acc[src + 1] : 0ULL;
            frac_words[dst] = (fbi == 0) ? hi : ((hi << fbi) | (lo >> (64 - fbi)));
        }
    } else {
        int rsh = (int)(-top_weight);
        int rwi = rsh / 64, rbi = rsh % 64;
        for (int dst = 0; dst < len + 2; dst++) {
            if (dst >= rwi) {
                int s = dst - rwi;
                uint64_t lo = (s < slice_len + 1) ? acc[s] : 0ULL;
                uint64_t hi = (s > 0 && s - 1 < slice_len + 1) ? acc[s - 1] : 0ULL;
                frac_words[dst] = (rbi == 0) ? lo : ((lo >> rbi) | (hi << (64 - rbi)));
            }
        }
    }
    from_fixed_be(&f, frac_words, len + 2, 0, len);
    if (!f.zero && f.exp >= -1) {
        quad = (quad + 1) & 3;
        slime_bf_from_u64(&one, 1ULL, len);
        slime_bf_sub(&nf, &f, &one, len);
        slime_bf_copy(&f, &nf);
    }
    slime_bf_mul(r_out, &f, &pi2, len);
    *quad_out = (int)((x < 0.0) ? ((-quad) & 3) : (quad & 3));
    if (x < 0.0) slime_bf_neg(r_out);
    *err_out = -((int64_t)len * 64 - 96);
}

void slime_bf_exp(slime_bf_t *out, int64_t *err_out, const slime_bf_t *x, int len) {
    if (x->zero) { slime_bf_from_u64(out, 1ULL, len); *err_out = -(int64_t)len * 64; return; }
    slime_bf_t ln2, inv_ln2, kb, ki, kl, r, t, sum, term, nt;
    slime_bf_ln2(&ln2, len);
    slime_bf_recip(&inv_ln2, &ln2, len);
    slime_bf_mul(&kb, x, &inv_ln2, len);
    int64_t k = nearest_int(&kb);
    slime_bf_from_i64(&ki, k, len);
    slime_bf_mul(&kl, &ln2, &ki, len);
    slime_bf_sub(&r, x, &kl, len);
    int s = r.zero ? 0 : (int)((r.exp + 17 > 0) ? (r.exp + 17) : 0);
    slime_bf_copy(&t, &r);
    slime_bf_scale2(&t, -s);
    slime_bf_from_u64(&sum, 1ULL, len);
    slime_bf_from_u64(&term, 1ULL, len);
    int64_t stop = -(int64_t)len * 64 - 8;
    for (uint64_t n = 1; n < 1000; n++) {
        slime_bf_mul(&nt, &term, &t, len);
        slime_bf_div_u64(&term, &nt, n, len);
        slime_bf_add(&nt, &sum, &term, len);
        slime_bf_copy(&sum, &nt);
        if (term.zero || term.exp < stop) break;
    }
    for (int i = 0; i < s; i++) {
        slime_bf_mul(&nt, &sum, &sum, len);
        slime_bf_copy(&sum, &nt);
    }
    slime_bf_scale2(&sum, k);
    slime_bf_copy(out, &sum);
    *err_out = out->exp - ((int64_t)len * 64 - 48 - s - 8);
}

void slime_bf_log(slime_bf_t *out, int64_t *err_out, const slime_bf_t *x, int len) {
    slime_bf_t one, m, d, num, den, u, u2, term, sum, add, nt, ln2, eln;
    slime_bf_from_u64(&one, 1ULL, len);
    slime_bf_copy(&m, x);
    int64_t e = m.exp;
    m.exp = 0;
    int s = 0;
    slime_bf_sub(&d, &m, &one, len);
    if (!(e == 0 && !d.zero && d.exp < -16)) {
        while (s < 18) {
            slime_bf_sub(&d, &m, &one, len);
            if (d.zero || d.exp < -16) break;
            slime_bf_sqrt(&nt, &m, len);
            slime_bf_copy(&m, &nt);
            s++;
        }
    }
    slime_bf_sub(&num, &m, &one, len);
    slime_bf_add(&den, &m, &one, len);
    slime_bf_div(&u, &num, &den, len);
    slime_bf_mul(&u2, &u, &u, len);
    slime_bf_copy(&term, &u);
    slime_bf_copy(&sum, &u);
    int64_t stop = sum.zero ? -(int64_t)len * 64 : (sum.exp - (int64_t)len * 64 - 8);
    for (uint64_t n = 1; n < 1000; n++) {
        slime_bf_mul(&nt, &term, &u2, len);
        slime_bf_copy(&term, &nt);
        slime_bf_div_u64(&add, &term, 2 * n + 1, len);
        slime_bf_add(&nt, &sum, &add, len);
        slime_bf_copy(&sum, &nt);
        if (add.zero || add.exp < stop) break;
    }
    slime_bf_scale2(&sum, 1 + s);
    if (e == 0) {
        slime_bf_copy(out, &sum);
    } else {
        slime_bf_ln2(&ln2, len);
        slime_bf_from_i64(&nt, e, len);
        slime_bf_mul(&eln, &ln2, &nt, len);
        slime_bf_add(out, &sum, &eln, len);
    }
    int64_t top = out->exp;
    if (e != 0) {
        uint64_t ae = (e < 0) ? (0ULL - (uint64_t)e) : (uint64_t)e;
        int64_t elog = 63 - __builtin_clzll(ae) + 1;
        if (elog > top) top = elog;
    }
    *err_out = top - ((int64_t)len * 64 - 48 - s);
}

void slime_bf_sincos(slime_bf_t *s_out, slime_bf_t *c_out, int64_t *err_out, const slime_bf_t *r, int len) {
    if (r->zero) {
        slime_bf_zero(s_out, len);
        slime_bf_from_u64(c_out, 1ULL, len);
        *err_out = -(int64_t)len * 64;
        return;
    }
    int s = (int)((r->exp + 13 > 0) ? (r->exp + 13) : 0);
    slime_bf_t t, t2, one, sv, cv, ts, tc, ns, nc, tmp;
    slime_bf_copy(&t, r);
    slime_bf_scale2(&t, -s);
    slime_bf_mul(&t2, &t, &t, len);
    slime_bf_from_u64(&one, 1ULL, len);
    slime_bf_copy(&sv, &t);
    slime_bf_copy(&cv, &one);
    slime_bf_copy(&ts, &t);
    slime_bf_copy(&tc, &one);
    int64_t stop = -(int64_t)len * 64 - 8;
    for (uint64_t k = 1; k < 1000; k++) {
        slime_bf_mul(&tmp, &tc, &t2, len);
        slime_bf_div_u64(&tc, &tmp, (2 * k - 1) * (2 * k), len);
        slime_bf_neg(&tc);
        slime_bf_add(&tmp, &cv, &tc, len);
        slime_bf_copy(&cv, &tmp);

        slime_bf_mul(&tmp, &ts, &t2, len);
        slime_bf_div_u64(&ts, &tmp, (2 * k) * (2 * k + 1), len);
        slime_bf_neg(&ts);
        slime_bf_add(&tmp, &sv, &ts, len);
        slime_bf_copy(&sv, &tmp);
        if ((ts.zero || ts.exp < stop) && (tc.zero || tc.exp < stop)) break;
    }
    for (int i = 0; i < s; i++) {
        slime_bf_mul(&ns, &sv, &cv, len);
        slime_bf_scale2(&ns, 1);
        slime_bf_mul(&tmp, &cv, &cv, len);
        slime_bf_scale2(&tmp, 1);
        slime_bf_sub(&nc, &tmp, &one, len);
        slime_bf_copy(&sv, &ns);
        slime_bf_copy(&cv, &nc);
    }
    slime_bf_copy(s_out, &sv);
    slime_bf_copy(c_out, &cv);
    *err_out = -((int64_t)len * 64 - 48 - s);
}

void slime_bf_atan(slime_bf_t *out, int64_t *err_out, const slime_bf_t *x, int len) {
    if (x->zero) { slime_bf_zero(out, len); *err_out = -(int64_t)len * 64; return; }
    int neg = x->neg;
    slime_bf_t a, one, a2, d, term, sum, add, nt, pi2;
    slime_bf_copy(&a, x);
    a.neg = 0;
    slime_bf_from_u64(&one, 1ULL, len);
    int recip = a.exp >= 0;
    if (recip) { slime_bf_recip(&nt, &a, len); slime_bf_copy(&a, &nt); }
    int s = 0;
    while (s < 18 && !a.zero && a.exp > -14) {
        slime_bf_mul(&a2, &a, &a, len);
        slime_bf_add(&d, &one, &a2, len);
        slime_bf_sqrt(&nt, &d, len);
        slime_bf_add(&d, &nt, &one, len);
        slime_bf_div(&nt, &a, &d, len);
        slime_bf_copy(&a, &nt);
        s++;
    }
    slime_bf_mul(&a2, &a, &a, len);
    slime_bf_copy(&term, &a);
    slime_bf_copy(&sum, &a);
    int64_t stop = sum.exp - (int64_t)len * 64 - 8;
    for (uint64_t k = 1; k < 1000; k++) {
        slime_bf_mul(&nt, &term, &a2, len);
        slime_bf_neg(&nt);
        slime_bf_copy(&term, &nt);
        slime_bf_div_u64(&add, &term, 2 * k + 1, len);
        slime_bf_add(&nt, &sum, &add, len);
        slime_bf_copy(&sum, &nt);
        if (add.zero || add.exp < stop) break;
    }
    slime_bf_scale2(&sum, s);
    if (recip) {
        slime_bf_pi(&pi2, len);
        slime_bf_scale2(&pi2, -1);
        slime_bf_sub(out, &pi2, &sum, len);
    } else {
        slime_bf_copy(out, &sum);
    }
    if (neg) slime_bf_neg(out);
    int64_t top = (out->exp > 0) ? out->exp : 0;
    *err_out = top - ((int64_t)len * 64 - 48 - s);
}

static uint64_t isqrt_u64(uint64_t n) {
    if (n < 2ULL) return n;
    uint64_t x = 1ULL << (32 - __builtin_clzll(n) / 2);
    for (;;) {
        uint64_t nx = (x + n / x) >> 1;
        if (nx >= x) return x;
        x = nx;
    }
}

static int exact_pow2_root(uint64_t sig_odd, int64_t e_min, int k, uint64_t *r_out, int64_t *e_out) {
    if (k <= 0 || k > 5) return 0;
    int64_t denom = 1LL << k;
    int64_t rem = e_min % denom;
    if (rem != 0) return 0;
    uint64_t r = sig_odd;
    for (int i = 0; i < k; i++) {
        uint64_t s = isqrt_u64(r);
        if (s * s != r) return 0;
        r = s;
    }
    *r_out = r;
    *e_out = e_min / denom;
    return 1;
}

double slime_bf_pow_ziv_f64(double x, double y) {
    uint64_t yb = slime_f64_to_u64(y);
    int64_t ye_raw = (int64_t)((yb >> 52) & 0x7ffULL);
    uint64_t yf = yb & 0x000fffffffffffffULL;
    if (ye_raw != 0 || yf != 0ULL) {
        int64_t ye_min = (ye_raw == 0) ? -1074 : (ye_raw - 1023 - 52);
        uint64_t ym = (ye_raw == 0) ? yf : (yf | (1ULL << 52));
        int ytz = __builtin_ctzll(ym);
        ym >>= ytz; ye_min += ytz;
        if (ye_min < 0 && ye_min >= -5) {
            uint64_t xb = slime_f64_to_u64(x);
            int64_t xe_raw = (int64_t)((xb >> 52) & 0x7ffULL);
            uint64_t xf = xb & 0x000fffffffffffffULL;
            int64_t xe_min = (xe_raw == 0) ? -1074 : (xe_raw - 1023 - 52);
            uint64_t xm = (xe_raw == 0) ? xf : (xf | (1ULL << 52));
            int xtz = __builtin_ctzll(xm);
            xm >>= xtz; xe_min += xtz;
            uint64_t ro; int64_t re;
            if (exact_pow2_root(xm, xe_min, (int)(-ye_min), &ro, &re) && y > 0.0 && ym <= 64ULL) {
                int sig_bits = 64 - __builtin_clzll(ro);
                if (sig_bits * (int)ym <= 4096) {
                    slime_bf_t acc, base, tmp;
                    slime_bf_from_u64(&acc, 1ULL, 64);
                    slime_bf_from_u64(&base, ro, 64);
                    slime_bf_scale2(&base, re);
                    uint64_t e = ym;
                    while (e) {
                        if (e & 1ULL) { slime_bf_mul(&tmp, &acc, &base, 64); slime_bf_copy(&acc, &tmp); }
                        e >>= 1;
                        if (e) { slime_bf_mul(&tmp, &base, &base, 64); slime_bf_copy(&base, &tmp); }
                    }
                    return slime_bf_to_f64_exact(&acc);
                }
            }
        }
    }
    static const int lens[5] = { 4, 8, 16, 32, 64 };
    slime_bf_t bx, by, lnx, prod, val;
    for (int i = 0; i < 5; i++) {
        int len = lens[i];
        int64_t le, ee;
        slime_bf_from_f64(&bx, x, len);
        slime_bf_from_f64(&by, y, len);
        slime_bf_log(&lnx, &le, &bx, len);
        slime_bf_mul(&prod, &by, &lnx, len);
        int64_t pe = le + by.exp + 2;
        if (!prod.zero && prod.exp >= 10) {
            if (prod.exp >= 11 || prod.limbs[0] > (800ULL << (64 - 11)))
                return prod.neg ? 0.0 : slime_u64_to_f64(0x7ff0000000000000ULL);
        }
        slime_bf_exp(&val, &ee, &prod, len);
        int64_t te = (val.exp + pe + 2 > ee ? val.exp + pe + 2 : ee) + 2;
        double res;
        if (slime_bf_round_f64_checked(&val, te, &res)) return res;
    }
    return slime_bf_to_f64_exact(&val);
}

double slime_bf_pow_int_f64(int neg_res, double x, uint64_t y_abs, int y_neg) {
    uint64_t xb = slime_f64_to_u64(__builtin_fabs(x));
    int64_t e_raw = (int64_t)((xb >> 52) & 0x7ffULL);
    uint64_t xf = xb & 0x000fffffffffffffULL;
    int64_t e_min = (e_raw == 0) ? -1074 : (e_raw - 1023 - 52);
    uint64_t mant = (e_raw == 0) ? xf : (xf | (1ULL << 52));
    int tz = __builtin_ctzll(mant);
    mant >>= tz; e_min += tz;
    if (mant == 1ULL) {
        uint64_t sign = neg_res ? (1ULL << 63) : 0ULL;
        if (e_min == 0) return slime_u64_to_f64(sign | 0x3ff0000000000000ULL);
        uint64_t e_abs = (e_min < 0) ? (0ULL - (uint64_t)e_min) : (uint64_t)e_min;
        int tot_neg = (e_min < 0) ^ y_neg;
        if (y_abs > 2100ULL || e_abs > 2100ULL / y_abs) {
            return tot_neg ? slime_u64_to_f64(sign) : slime_u64_to_f64(sign | 0x7ff0000000000000ULL);
        }
        int64_t mag = (int64_t)(e_abs * y_abs);
        int64_t tot = tot_neg ? -mag : mag;
        if (tot > 1023) return slime_u64_to_f64(sign | 0x7ff0000000000000ULL);
        if (tot < -1075) return slime_u64_to_f64(sign);
        slime_bf_t r;
        slime_bf_from_u64(&r, 1ULL, 4);
        r.exp = tot;
        r.neg = neg_res;
        return slime_bf_to_f64_exact(&r);
    }
    if (!y_neg && y_abs <= 128ULL) {
        int sig_bits = 64 - __builtin_clzll(mant);
        if (sig_bits * (int)y_abs <= 4096) {
            slime_bf_t acc, base, tmp;
            slime_bf_from_u64(&acc, 1ULL, 64);
            slime_bf_from_f64(&base, __builtin_fabs(x), 64);
            uint64_t e = y_abs;
            while (e) {
                if (e & 1ULL) { slime_bf_mul(&tmp, &acc, &base, 64); slime_bf_copy(&acc, &tmp); }
                e >>= 1;
                if (e) { slime_bf_mul(&tmp, &base, &base, 64); slime_bf_copy(&base, &tmp); }
            }
            acc.neg = neg_res;
            return slime_bf_to_f64_exact(&acc);
        }
    }
    double r = slime_bf_pow_ziv_f64(__builtin_fabs(x), y_neg ? -(double)y_abs : (double)y_abs);
    return neg_res ? -r : r;
}

float slime_bf_pow_ziv_f32(float x, float y) {
    double xd = (double)x, yd = (double)y;
    uint32_t yb = slime_f32_to_u32(y);
    int64_t ye_raw = (int64_t)((yb >> 23) & 0xffu);
    uint32_t yf = yb & 0x7fffffu;
    if (ye_raw != 0 || yf != 0u) {
        int64_t ye_min = (ye_raw == 0) ? -149 : (ye_raw - 127 - 23);
        uint64_t ym = (ye_raw == 0) ? (uint64_t)yf : (uint64_t)(yf | (1u << 23));
        int ytz = __builtin_ctzll(ym);
        ym >>= ytz; ye_min += ytz;
        if (ye_min == 0 && y > 0.0f && ym <= 64ULL) {
            slime_bf_t acc, base, tmp;
            slime_bf_from_u64(&acc, 1ULL, 32);
            slime_bf_from_f64(&base, xd, 32);
            uint64_t e = ym;
            while (e) {
                if (e & 1ULL) { slime_bf_mul(&tmp, &acc, &base, 32); slime_bf_copy(&acc, &tmp); }
                e >>= 1;
                if (e) { slime_bf_mul(&tmp, &base, &base, 32); slime_bf_copy(&base, &tmp); }
            }
            return slime_bf_to_f32_exact(&acc);
        }
        if (ye_min < 0 && ye_min >= -4 && y > 0.0f && ym <= 64ULL) {
            uint32_t xb = slime_f32_to_u32(x);
            int64_t xe_raw = (int64_t)((xb >> 23) & 0xffu);
            uint32_t xf = xb & 0x7fffffu;
            int64_t xe_min = (xe_raw == 0) ? -149 : (xe_raw - 127 - 23);
            uint64_t xm = (xe_raw == 0) ? (uint64_t)xf : (uint64_t)(xf | (1u << 23));
            int xtz = __builtin_ctzll(xm);
            xm >>= xtz; xe_min += xtz;
            uint64_t ro; int64_t re;
            if (exact_pow2_root(xm, xe_min, (int)(-ye_min), &ro, &re)) {
                slime_bf_t acc, base, tmp;
                slime_bf_from_u64(&acc, 1ULL, 32);
                slime_bf_from_u64(&base, ro, 32);
                slime_bf_scale2(&base, re);
                uint64_t e = ym;
                while (e) {
                    if (e & 1ULL) { slime_bf_mul(&tmp, &acc, &base, 32); slime_bf_copy(&acc, &tmp); }
                    e >>= 1;
                    if (e) { slime_bf_mul(&tmp, &base, &base, 32); slime_bf_copy(&base, &tmp); }
                }
                return slime_bf_to_f32_exact(&acc);
            }
        }
    }
    static const int lens[4] = { 4, 8, 16, 32 };
    slime_bf_t bx, by, lnx, prod, val;
    for (int i = 0; i < 4; i++) {
        int len = lens[i];
        int64_t le, ee;
        slime_bf_from_f64(&bx, xd, len);
        slime_bf_from_f64(&by, yd, len);
        slime_bf_log(&lnx, &le, &bx, len);
        slime_bf_mul(&prod, &by, &lnx, len);
        int64_t pe = le + by.exp + 2;
        if (!prod.zero && prod.exp >= 8)
            return prod.neg ? 0.0f : slime_u32_to_f32(0x7f800000u);
        slime_bf_exp(&val, &ee, &prod, len);
        int64_t te = (val.exp + pe + 2 > ee ? val.exp + pe + 2 : ee) + 2;
        float res;
        if (slime_bf_round_f32_checked(&val, te, &res)) return res;
    }
    return slime_bf_to_f32_exact(&val);
}
