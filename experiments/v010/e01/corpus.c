#include "corpus.h"
#include "oracle.h"
#include <string.h>

const E01Stratum E01_STRATA[] = {
    {"moderate_normal", 0, 200000},
    {"wide_normal", 200000, 400000},
    {"tiny_finite", 400000, 550000},
    {"large_finite", 550000, 650000},
    {"cancel_align", 650000, 750000},
    {"rounding_ties", 750000, 850000},
    {"special_values", 850000, 900000},
    {"subnormal_results", 900000, 950000},
    {"tiny_both", 950000, 1000000},
};
const int E01_STRATUM_COUNT = (int)(sizeof(E01_STRATA) / sizeof(E01_STRATA[0]));

static const char *OP_NAMES[E01_OPS] = {"add", "mul", "div", "sqrt", "fma", "lt"};
const char *e01_op_name(unsigned op) { return OP_NAMES[op]; }

static uint64_t state = 0xE01E01C0FFEEULL;
static uint32_t rnd(void) {
    uint64_t z = (state += 0x9e3779b97f4a7c15ULL);
    z = (z ^ (z >> 30)) * 0xbf58476d1ce4e5b9ULL;
    z = (z ^ (z >> 27)) * 0x94d049bb133111ebULL;
    z ^= z >> 31;
    return (uint32_t)z;
}
static uint32_t rnd_sign(void) { return rnd() & 1u ? 0x80000000u : 0u; }
static uint32_t mk(uint32_t sign, int ef, uint32_t mant) {
    if (ef < 0) ef = 0;
    if (ef > 255) ef = 255;
    return (sign & 0x80000000u) | ((uint32_t)ef << 23) | (mant & 0x7fffffu);
}
static int ef_of(uint32_t bits) { return (int)((bits >> 23) & 0xffu); }

static uint32_t normal(uint32_t sign, int ef_lo, int ef_hi) {
    int ef = ef_lo + (int)(rnd() % (uint32_t)(ef_hi - ef_lo + 1));
    return mk(sign, ef, rnd());
}
static uint32_t product_anchor_c(uint32_t a, uint32_t b, int spread) {
    int p = ef_of(a) + ef_of(b) - 127 + (int)(rnd() % 2u);
    int off = spread ? (int)(rnd() % (uint32_t)(2 * spread + 1)) - spread : 0;
    int ef = p + off;
    if (ef < 0) ef = 0;
    if (ef > 254) ef = 254;
    return mk(rnd_sign(), ef, rnd());
}
static uint32_t pick_special(void) {
    static const uint32_t specials[] = {
        0x00000000u, 0x80000000u, 0x00000001u, 0x80000001u,
        0x00000002u, 0x007fffffu, 0x807fffffu, 0x00800000u,
        0x80800000u, 0x00800001u, 0x3f800000u, 0xbf800000u,
        0x3f7fffffu, 0x3f800001u, 0x40000000u, 0xc0000000u,
        0x3f000000u, 0xbf000000u, 0x7f7fffffu, 0xff7fffffu,
        0x7f800000u, 0xff800000u, 0x7fc00000u, 0xffc00000u,
        0x7f800001u, 0x7fffffffu, 0x4b000000u, 0xcb000000u,
        0x33800000u, 0x34000000u, 0x0d800000u, 0x0da00000u,
        0x3dccccccu, 0x3dcccccdu,
    };
    return specials[rnd() % (uint32_t)(sizeof(specials) / sizeof(specials[0]))];
}

void e01_generate(E01Corpus *c) {
    state = 0xE01E01C0FFEEULL;
    for (uint32_t i = 0; i < E01_PAIRS; i++) {
        uint32_t a = 0, b = 0, cc = 0;
        if (i < 200000) {
            a = normal(rnd_sign(), 120, 134);
            b = normal(rnd_sign(), 120, 134);
            cc = product_anchor_c(a, b, 3);
        } else if (i < 400000) {
            a = normal(rnd_sign(), 1, 254);
            b = normal(rnd_sign(), 1, 254);
            cc = product_anchor_c(a, b, 8);
        } else if (i < 550000) {
            if (rnd() % 5u < 2u) {
                a = mk(rnd_sign(), 0, rnd());
                b = mk(rnd_sign(), 0, rnd());
            } else {
                a = normal(rnd_sign(), 1, 30);
                b = normal(rnd_sign(), 1, 30);
            }
            cc = normal(rnd_sign(), 0, 30);
        } else if (i < 650000) {
            a = normal(rnd_sign(), 230, 254);
            b = normal(rnd_sign(), 230, 254);
            cc = product_anchor_c(a, b, 4);
        } else if (i < 750000) {
            if (rnd() % 2u == 0) {
                // Nearly equal opposite-sign addends: cancellation.
                a = normal(rnd_sign(), 110, 140);
                int32_t m = (int32_t)(a & 0x7fffffu) + (int32_t)(rnd() % 7u) - 3;
                uint32_t sign = (a ^ 0x80000000u) & 0x80000000u;
                b = (sign | ((a & 0x7f800000u)) | ((uint32_t)m & 0x7fffffu));
                if (ef_of(a) == 0) b = a ^ 0x80000000u;
            } else {
                // Very different exponents: add alignment, fma alignment.
                a = normal(rnd_sign(), 150, 250);
                int k = 10 + (int)(rnd() % 71u);
                int ef_b = ef_of(a) - k;
                if (ef_b < 1) {
                    a = normal(rnd_sign(), 100, 160);
                    b = normal(rnd_sign(), 60, 90);
                } else {
                    b = mk(rnd_sign(), ef_b, rnd());
                }
            }
            if (rnd() % 4u == 0) {
                cc = e01_mul(a, b) ^ 0x80000000u;
            } else {
                cc = product_anchor_c(a, b, 12);
            }
        } else if (i < 850000) {
            // Rounding-boundary / exact tie material.
            static const uint32_t small_ints[] = {
                1u, 2u, 3u, 5u, 7u, 11u, 33u, 41u, 61u, 141u, 165u, 237u, 245u,
                255u, 257u, 1023u, 2049u, 4097u
            };
            if (rnd() % 4u == 0) {
                uint32_t ai = small_ints[rnd() % (uint32_t)(sizeof(small_ints) / sizeof(small_ints[0]))];
                uint32_t bi = small_ints[rnd() % (uint32_t)(sizeof(small_ints) / sizeof(small_ints[0]))];
                int e1 = 120 + (int)(rnd() % 15u);
                int e2 = 120 + (int)(rnd() % 15u);
                a = mk(rnd_sign(), e1, (ai & 0x7fffffu) | (rnd() & 0x7f0000u));
                b = mk(rnd_sign(), e2, (bi & 0x7fffffu) | (rnd() & 0x7f0000u));
            } else {
                uint32_t shift = rnd() % 9u;
                uint32_t ma = (rnd() & 0x7fffffu) & ~((1u << shift) - 1u);
                uint32_t mb = (rnd() & 0x7fffffu) & ~((1u << (8u - shift)) - 1u);
                a = mk(rnd_sign(), 120 + (int)(rnd() % 20u), ma);
                b = mk(rnd_sign(), 120 + (int)(rnd() % 20u), mb);
            }
            cc = product_anchor_c(a, b, 2);
        } else if (i < 900000) {
            a = pick_special();
            b = pick_special();
            cc = (rnd() % 3u == 0) ? pick_special() : product_anchor_c(a, b, 4);
        } else if (i < 950000) {
            if (rnd() % 2u == 0) {
                // Product lands in the subnormal / underflow range.
                a = normal(rnd_sign(), 58, 78);
                b = normal(rnd_sign(), 58, 78);
                cc = normal(rnd_sign(), 0, 20);
            } else {
                // Quotient tiny: tiny numerator / near-one denominator.
                a = mk(rnd_sign(), (int)(rnd() % 25u), rnd());
                b = mk(rnd_sign(), 126 + (int)(rnd() % 3u), rnd());
                cc = mk(rnd_sign(), (int)(rnd() % 25u), rnd());
            }
        } else {
            // Both operands subnormal or very small normal.
            a = mk(rnd_sign(), (int)(rnd() % 11u), rnd());
            b = mk(rnd_sign(), (int)(rnd() % 11u), rnd());
            cc = mk(rnd_sign(), (int)(rnd() % 11u), rnd());
        }
        c->a[i] = a;
        c->b[i] = b;
        c->c[i] = cc;
    }
}

void e01_expected(const E01Corpus *c, uint32_t *out) {
    uint32_t *add = out + 0 * E01_PAIRS;
    uint32_t *mul = out + 1 * E01_PAIRS;
    uint32_t *div = out + 2 * E01_PAIRS;
    uint32_t *sqrt = out + 3 * E01_PAIRS;
    uint32_t *fma = out + 4 * E01_PAIRS;
    uint32_t *lt = out + 5 * E01_PAIRS;
    for (uint32_t i = 0; i < E01_PAIRS; i++) {
        uint32_t a = c->a[i], b = c->b[i], cc = c->c[i];
        add[i] = e01_add(a, b);
        mul[i] = e01_mul(a, b);
        div[i] = e01_div(a, b);
        sqrt[i] = e01_sqrt(a);
        fma[i] = e01_fma(a, b, cc);
        lt[i] = e01_lt(a, b);
    }
}
