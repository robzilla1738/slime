#include "oracle.h"

typedef unsigned __int128 u128;

static int clz128(u128 x) {
    uint64_t hi = (uint64_t)(x >> 64);
    if (hi) return __builtin_clzll(hi);
    uint64_t lo = (uint64_t)x;
    return lo ? 64 + __builtin_clzll(lo) : 128;
}

typedef struct {
    int sign;
    uint32_t m;
    int e;
} Unpacked;

// Nonzero finite input. Result value is (double)m * 2^(e - 23), m in [2^23, 2^24).
static Unpacked unpack_finite(uint32_t bits) {
    Unpacked u;
    u.sign = (int)(bits >> 31);
    int ef = (int)((bits >> 23) & 0xffu);
    uint32_t frac = bits & 0x7fffffu;
    if (ef == 0) {
        u.m = frac;
        u.e = -126;
        while ((u.m & 0x800000u) == 0) {
            u.m <<= 1;
            u.e -= 1;
        }
    } else {
        u.m = frac | 0x800000u;
        u.e = ef - 127;
    }
    return u;
}

// Add two signed fixed-point magnitudes whose leading bit sits at bit 100.
// exp is the unbiased exponent of bit 100. Shifts beyond 126 collapse to a
// jam bit at bit 0; all rounding decisions use only guard and sticky bits.
static void add_signed_fixed(int sa, u128 ma, int ea, int sb, u128 mb, int eb,
                             int *rs, u128 *rm, int *re) {
    int sh, sl, eh, el;
    u128 mh, ml;
    if (ea > eb || (ea == eb && ma >= mb)) {
        sh = sa; mh = ma; eh = ea;
        sl = sb; ml = mb; el = eb;
    } else {
        sh = sb; mh = mb; eh = eb;
        sl = sa; ml = ma; el = ea;
    }
    int diff = eh - el;
    u128 aligned;
    if (diff >= 127) {
        aligned = 1;
    } else if (diff == 0) {
        aligned = ml;
    } else {
        u128 mask = (((u128)1) << diff) - 1;
        int sticky = (ml & mask) != 0;
        aligned = (ml >> diff) | (sticky ? 1 : 0);
    }
    if (sh == sl) {
        *rm = mh + aligned;
    } else {
        *rm = mh - aligned;
    }
    *rs = sh;
    *re = eh;
}

// Normalize a fixed-point magnitude with leading-bit exponent exp and round
// to binary32 (nearest, ties to even). Value is mr * 2^(exp - 100).
static uint32_t finish_fixed(int sign, u128 mr, int exp_r) {
    if (mr == 0) return 0;
    int lz = clz128(mr);
    int target = 127 - 100;
    if (lz > target) {
        int sh = lz - target;
        mr <<= sh;
        exp_r -= sh;
    } else if (lz < target) {
        int sh = target - lz;
        int sticky = (mr & ((((u128)1) << sh) - 1)) != 0;
        mr = (mr >> sh) | (sticky ? (u128)1 : (u128)0);
        exp_r += sh;
    }
    if (exp_r < -126) {
        int denorm = -126 - exp_r;
        if (denorm >= 30) {
            return (uint32_t)sign << 31;
        }
        int sticky = (mr & ((((u128)1) << denorm) - 1)) != 0;
        mr = (mr >> denorm) | (sticky ? (u128)1 : (u128)0);
        exp_r = -126;
    }
    uint32_t sig = (uint32_t)(mr >> 77);
    uint32_t guard = (uint32_t)((mr >> 76) & 1);
    int sticky = (mr & ((((u128)1) << 76) - 1)) != 0;
    uint32_t rounded = sig + (guard && (sticky || (sig & 1)));
    if (rounded == (1u << 24)) {
        rounded >>= 1;
        exp_r += 1;
    }
    if (exp_r > 127) {
        return ((uint32_t)sign << 31) | 0x7f800000u;
    }
    if (rounded < (1u << 23)) {
        return ((uint32_t)sign << 31) | rounded;
    }
    uint32_t biased = (uint32_t)(exp_r + 127);
    return ((uint32_t)sign << 31) | (biased << 23) | (rounded & 0x7fffffu);
}

uint32_t e01_add(uint32_t a, uint32_t b) {
    if (e01_is_nan(a) || e01_is_nan(b)) return E01_QNAN;
    int sa = (int)(a >> 31), sb = (int)(b >> 31);
    if (e01_is_inf(a) || e01_is_inf(b)) {
        if (e01_is_inf(a) && e01_is_inf(b)) {
            if (sa != sb) return E01_QNAN;
            return a;
        }
        return e01_is_inf(a) ? a : b;
    }
    int za = e01_is_zero(a), zb = e01_is_zero(b);
    if (za && zb) {
        return (uint32_t)(sa == sb ? sa : 0) << 31;
    }
    if (za) return b;
    if (zb) return a;
    Unpacked ua = unpack_finite(a);
    Unpacked ub = unpack_finite(b);
    int rs, re;
    u128 rm;
    add_signed_fixed(ua.sign, (u128)ua.m << 77, ua.e,
                     ub.sign, (u128)ub.m << 77, ub.e, &rs, &rm, &re);
    if (rm == 0) return 0; // exact cancellation gives +0 in round-to-nearest
    return finish_fixed(rs, rm, re);
}

uint32_t e01_mul(uint32_t a, uint32_t b) {
    if (e01_is_nan(a) || e01_is_nan(b)) return E01_QNAN;
    int sign = (int)((a ^ b) >> 31);
    if (e01_is_inf(a) || e01_is_inf(b)) {
        if (e01_is_zero(a) || e01_is_zero(b)) return E01_QNAN;
        return ((uint32_t)sign << 31) | 0x7f800000u;
    }
    if (e01_is_zero(a) || e01_is_zero(b)) {
        return (uint32_t)sign << 31;
    }
    Unpacked ua = unpack_finite(a);
    Unpacked ub = unpack_finite(b);
    u128 mp = (u128)ua.m * (u128)ub.m;
    int ep = ua.e + ub.e;
    if (mp & ((u128)1 << 47)) {
        ep += 1;
    } else {
        mp <<= 1;
    }
    u128 placed = mp << 53;
    return finish_fixed(sign, placed, ep);
}

// Round exact positive value (q + frac) * 2^E, 0 <= frac < 1, to binary32.
// q must have at least 24 significant bits (its MSB index k >= 23).
static uint32_t round_ratio(int sign, u128 q, int E, int frac_nz) {
    int k = 127 - clz128(q);
    int e = k + E;
    if (e > 127) return ((uint32_t)sign << 31) | 0x7f800000u;
    int qexp = (e >= -126) ? (e - 23) : -149;
    int shift = qexp - E;
    uint32_t kept;
    int guard = 0;
    int sticky = frac_nz;
    if (shift <= 0) {
        // Not reached for the 65-bit and 61-bit quotients used here.
        u128 kk = q << (-shift);
        if (kk >> 32) return ((uint32_t)sign << 31) | 0x7f800000u;
        kept = (uint32_t)kk;
    } else if (shift > 127) {
        int half_bit = shift - 1;
        if (half_bit > k) {
            kept = 0;
            guard = 0;
            sticky = 1;
        } else if (half_bit == k) {
            kept = 0;
            guard = 1;
            u128 lower = q - ((u128)1 << k);
            if (lower != 0) sticky = 1;
        } else {
            // Impossible while k <= 127 and shift > 127.
            kept = 0;
            guard = 1;
            sticky = 1;
        }
    } else if (shift == 0) {
        kept = (uint32_t)q;
    } else {
        kept = (uint32_t)(q >> shift);
        guard = (int)((q >> (shift - 1)) & 1);
        u128 lower_mask = (((u128)1) << (shift - 1)) - 1;
        if ((q & lower_mask) != 0) sticky = 1;
    }
    if (guard && (sticky || (kept & 1))) kept += 1;
    if (qexp == -149) {
        return ((uint32_t)sign << 31) | kept;
    }
    int out_e = e;
    if (kept == 0x1000000u) {
        kept >>= 1;
        out_e += 1;
        if (out_e > 127) return ((uint32_t)sign << 31) | 0x7f800000u;
    }
    if (kept < 0x800000u || kept > 0xffffffu) {
        return ((uint32_t)sign << 31) | 0x7f800000u;
    }
    uint32_t biased = (uint32_t)(out_e + 127);
    return ((uint32_t)sign << 31) | (biased << 23) | (kept & 0x7fffffu);
}

uint32_t e01_div(uint32_t a, uint32_t b) {
    if (e01_is_nan(a) || e01_is_nan(b)) return E01_QNAN;
    int sign = (int)((a ^ b) >> 31);
    if (e01_is_inf(a)) {
        if (e01_is_inf(b)) return E01_QNAN;
        return ((uint32_t)sign << 31) | 0x7f800000u;
    }
    if (e01_is_inf(b)) {
        return (uint32_t)sign << 31;
    }
    if (e01_is_zero(b)) {
        if (e01_is_zero(a)) return E01_QNAN;
        return ((uint32_t)sign << 31) | 0x7f800000u;
    }
    if (e01_is_zero(a)) {
        return (uint32_t)sign << 31;
    }
    Unpacked ua = unpack_finite(a);
    Unpacked ub = unpack_finite(b);
    uint32_t ma2 = ua.m;
    int adj = 0;
    if (ma2 < ub.m) {
        ma2 <<= 1;
        adj = 1;
    }
    u128 num = (u128)ma2 << 64;
    u128 q = num / ub.m;
    u128 r = num % ub.m;
    int E = ua.e - ub.e - adj - 64;
    return round_ratio(sign, q, E, r != 0);
}

static u128 isqrt128(u128 n) {
    if (n == 0) return 0;
    int bits = 128 - clz128(n);
    u128 x = ((u128)1) << ((bits + 1) / 2);
    for (;;) {
        u128 y = (x + n / x) >> 1;
        if (y >= x) return x;
        x = y;
    }
}

uint32_t e01_sqrt(uint32_t a) {
    if (e01_is_nan(a)) return E01_QNAN;
    if (e01_is_zero(a)) return a; // sqrt(-0) = -0
    if (a >> 31) return E01_QNAN;
    if (e01_is_inf(a)) return a;
    Unpacked ua = unpack_finite(a);
    int E = ua.e - 23;
    uint32_t m2 = ua.m;
    if (E & 1) {
        m2 <<= 1;
        E -= 1;
    }
    int H = E / 2;
    u128 N = (u128)m2 << 96;
    u128 q = isqrt128(N);
    u128 rem = N - q * q;
    return round_ratio(0, q, H - 48, rem != 0);
}

uint32_t e01_fma(uint32_t a, uint32_t b, uint32_t c) {
    if (e01_is_nan(a) || e01_is_nan(b) || e01_is_nan(c)) return E01_QNAN;
    int sa = (int)(a >> 31), sb = (int)(b >> 31), sc = (int)(c >> 31);
    if (e01_is_inf(a) || e01_is_inf(b)) {
        if ((e01_is_inf(a) && e01_is_zero(b)) ||
            (e01_is_inf(b) && e01_is_zero(a))) {
            return E01_QNAN;
        }
        int psign = sa ^ sb;
        if (e01_is_inf(c)) {
            if (sc != psign) return E01_QNAN;
            return ((uint32_t)psign << 31) | 0x7f800000u;
        }
        return ((uint32_t)psign << 31) | 0x7f800000u;
    }
    if (e01_is_inf(c)) return c;
    if (e01_is_zero(a) || e01_is_zero(b)) {
        if (e01_is_zero(c)) {
            int psign = sa ^ sb;
            return (uint32_t)(psign == sc ? psign : 0) << 31;
        }
        return c;
    }
    if (e01_is_zero(c)) return e01_mul(a, b);
    Unpacked ua = unpack_finite(a);
    Unpacked ub = unpack_finite(b);
    Unpacked uc = unpack_finite(c);
    int psign = sa ^ sb;
    u128 mp = (u128)ua.m * (u128)ub.m;
    int ep = ua.e + ub.e;
    if (mp & ((u128)1 << 47)) {
        ep += 1;
    } else {
        mp <<= 1;
    }
    u128 placed_p = mp << 53;
    u128 placed_c = (u128)uc.m << 77;
    int rs, re;
    u128 rm;
    add_signed_fixed(psign, placed_p, ep, uc.sign, placed_c, uc.e, &rs, &rm, &re);
    if (rm == 0) return 0;
    return finish_fixed(rs, rm, re);
}

// Ordered less-than on binary32. Any NaN or either operand NaN yields false;
// -0 < +0 is false; infinities order normally.
uint32_t e01_lt(uint32_t a, uint32_t b) {
    if (e01_is_nan(a) || e01_is_nan(b)) return 0;
    int sa = (int)(a >> 31), sb = (int)(b >> 31);
    if (e01_is_zero(a) && e01_is_zero(b)) return 0;
    if (sa != sb) return (uint32_t)(sa == 1);
    uint32_t mag_a = a & 0x7fffffffu, mag_b = b & 0x7fffffffu;
    return (uint32_t)(sa ? mag_a > mag_b : mag_a < mag_b);
}
