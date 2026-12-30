// E01 software device: models WebGPU-class float behavior (FTZ/DAZ input and
// output, division and sqrt up to 2.5 ULP off, optional split FMA) and runs
// the exact helper method from exact_helpers.h against the independent oracle.
//
// Usage: software_device [--json]
#include "corpus.h"
#include "exact_helpers.h"
#include "oracle.h"
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

typedef struct {
    int ftz;
    int div_ulp;
    int sqrt_ulp;
    int split_fma;
    uint32_t seed;
} Model;

static inline float b2f(uint32_t b) { return ex_b2f(b); }
static inline uint32_t f2b(float f) { return ex_f2b(f); }
static inline uint32_t ftz_in(uint32_t b) {
    return ex_is_subnormal(b) ? (b & 0x80000000u) : b;
}
static inline uint32_t ftz_out(uint32_t b) {
    return ex_is_subnormal(b) ? (b & 0x80000000u) : b;
}
static inline uint32_t mix32(uint32_t x) {
    x ^= x >> 16; x *= 0x7feb352du; x ^= x >> 15; x *= 0x846ca68bu; x ^= x >> 16;
    return x;
}
static uint32_t perturb_ulp(uint32_t bits, int delta) {
    if (delta == 0) return bits;
    uint32_t sign = bits & 0x80000000u;
    uint32_t mag = bits & 0x7fffffffu;
    // Only normal finite results are perturbed.
    if (mag < 0x00800000u || mag >= 0x7f800000u) return bits;
    int32_t next = (int32_t)mag + delta;
    if (next < 0x00800000) next = 0x00800000;
    if (next >= 0x7f800000) next = 0x7f7fffff;
    return sign | (uint32_t)next;
}

__attribute__((noinline)) static uint32_t raw_add_host(uint32_t a, uint32_t b) {
    volatile float x = b2f(a), y = b2f(b);
    volatile float r = x + y;
    return f2b(r);
}
__attribute__((noinline)) static uint32_t raw_mul_host(uint32_t a, uint32_t b) {
    volatile float x = b2f(a), y = b2f(b);
    volatile float r = x * y;
    return f2b(r);
}
__attribute__((noinline)) static uint32_t raw_div_host(uint32_t a, uint32_t b) {
    volatile float x = b2f(a), y = b2f(b);
    volatile float r = x / y;
    return f2b(r);
}
__attribute__((noinline)) static uint32_t raw_sqrt_host(uint32_t a) {
    volatile float x = b2f(a);
    volatile float r = __builtin_sqrtf(x);
    return f2b(r);
}
__attribute__((noinline)) static uint32_t raw_fma_host(uint32_t a, uint32_t b, uint32_t c) {
    volatile float x = b2f(a), y = b2f(b), z = b2f(c);
    volatile float r = __builtin_fmaf(x, y, z);
    return f2b(r);
}
__attribute__((noinline)) static uint32_t raw_lt_host(uint32_t a, uint32_t b) {
    volatile float x = b2f(a), y = b2f(b);
    return (x < y) ? 1u : 0u;
}

static uint32_t dev_add(uint32_t a, uint32_t b, void *ctx) {
    Model *m = (Model *)ctx;
    if (m->ftz) { a = ftz_in(a); b = ftz_in(b); }
    uint32_t r = raw_add_host(a, b);
    return m->ftz ? ftz_out(r) : r;
}
static uint32_t dev_mul(uint32_t a, uint32_t b, void *ctx) {
    Model *m = (Model *)ctx;
    if (m->ftz) { a = ftz_in(a); b = ftz_in(b); }
    uint32_t r = raw_mul_host(a, b);
    return m->ftz ? ftz_out(r) : r;
}
static uint32_t dev_div(uint32_t a, uint32_t b, void *ctx) {
    Model *m = (Model *)ctx;
    if (m->ftz) { a = ftz_in(a); b = ftz_in(b); }
    uint32_t r = raw_div_host(a, b);
    if (m->ftz) r = ftz_out(r);
    if (m->div_ulp) {
        uint32_t h = mix32(a ^ (b * 0x9e3779b9u) ^ m->seed);
        int delta = (int)(h % (uint32_t)(2 * m->div_ulp + 1)) - m->div_ulp;
        r = perturb_ulp(r, delta);
    }
    return r;
}
static uint32_t dev_sqrt(uint32_t a, void *ctx) {
    Model *m = (Model *)ctx;
    if (m->ftz) a = ftz_in(a);
    uint32_t r = raw_sqrt_host(a);
    if (m->ftz) r = ftz_out(r);
    if (m->sqrt_ulp) {
        uint32_t h = mix32(a ^ m->seed ^ 0x51ed270bu);
        int delta = (int)(h % (uint32_t)(2 * m->sqrt_ulp + 1)) - m->sqrt_ulp;
        r = perturb_ulp(r, delta);
    }
    return r;
}
static uint32_t dev_fma(uint32_t a, uint32_t b, uint32_t c, void *ctx) {
    Model *m = (Model *)ctx;
    if (m->ftz) { a = ftz_in(a); b = ftz_in(b); c = ftz_in(c); }
    uint32_t r;
    if (m->split_fma) {
        uint32_t p = raw_mul_host(a, b);
        if (m->ftz) p = ftz_out(p);
        r = raw_add_host(p, c);
    } else {
        r = raw_fma_host(a, b, c);
    }
    return m->ftz ? ftz_out(r) : r;
}
static uint32_t dev_lt(uint32_t a, uint32_t b, void *ctx) {
    Model *m = (Model *)ctx;
    if (m->ftz) { a = ftz_in(a); b = ftz_in(b); }
    return raw_lt_host(a, b);
}

static int same(uint32_t a, uint32_t b) {
    if (ex_is_nan(a) && ex_is_nan(b)) return 1;
    return a == b;
}

static void make_device(Model *m, E01Device *dev) {
    dev->add = dev_add;
    dev->mul = dev_mul;
    dev->div = dev_div;
    dev->sqrt = dev_sqrt;
    dev->fma = dev_fma;
    dev->lt = dev_lt;
    dev->ctx = m;
}

static const char *opname(int op) {
    static const char *names[6] = {"add", "mul", "div", "sqrt", "fma", "lt"};
    return names[op];
}

int main(int argc, char **argv) {
    int json = (argc > 1 && strcmp(argv[1], "--json") == 0);
    E01Corpus *c = calloc(1, sizeof(E01Corpus));
    uint32_t *exp = calloc((size_t)E01_OPS * E01_PAIRS, sizeof(uint32_t));
    if (!c || !exp) return 2;
    e01_generate(c);
    e01_expected(c, exp);

    Model model = {.ftz = 1, .div_ulp = 2, .sqrt_ulp = 2, .split_fma = 0, .seed = 0xE01u};
    E01Device dev;
    make_device(&model, &dev);

    if (!json) {
        printf("# software device model: FTZ/DAZ inputs and outputs, div +-2 ulp, sqrt +-2 ulp, fused RN fma\n");
        printf("# corpus: %u pairs, seed 0xE01E01C0FFEE\n", E01_PAIRS);
    }
    // Difference counts raw vs corrected, overall and by stratum.
    uint32_t raw_diff[6] = {0}, exact_diff[6] = {0};
    for (uint32_t i = 0; i < E01_PAIRS; i++) {
        uint32_t a = c->a[i], b = c->b[i], cc = c->c[i];
        uint32_t raw[6] = {
            dev_add(a, b, &model), dev_mul(a, b, &model), dev_div(a, b, &model),
            dev_sqrt(a, &model), dev_fma(a, b, cc, &model), dev_lt(a, b, &model)
        };
        uint32_t exact[6] = {
            ex_add(&dev, a, b), ex_mul(&dev, a, b), ex_div(&dev, a, b),
            ex_sqrt(&dev, a), ex_fma(&dev, a, b, cc), ex_lt(&dev, a, b)
        };
        for (int op = 0; op < 6; op++) {
            uint32_t want = exp[(size_t)op * E01_PAIRS + i];
            if (!same(raw[op], want)) raw_diff[op]++;
            if (!same(exact[op], want)) exact_diff[op]++;
        }
    }
    for (int op = 0; op < 6; op++) {
        if (!json)
            printf("differences %-4s raw=%u exact=%u\n", opname(op),
                   raw_diff[op], exact_diff[op]);
        else
            printf("{\"kind\":\"differences\",\"op\":\"%s\",\"raw\":%u,\"exact\":%u}\n",
                   opname(op), raw_diff[op], exact_diff[op]);
    }

    // Split-FMA control: modeling compiler contraction off gives raw differences
    // that the full integer FMA helper fixes when used as the path.
    Model split = model;
    split.split_fma = 1;
    uint32_t split_diff = 0, split_exact_int_diff = 0;
    for (uint32_t i = 0; i < E01_PAIRS; i++) {
        uint32_t a = c->a[i], b = c->b[i], cc = c->c[i];
        uint32_t want = exp[(size_t)E01_OP_FMA * E01_PAIRS + i];
        if (!same(dev_fma(a, b, cc, &split), want)) split_diff++;
        if (!same(ex_fma_int(a, b, cc), want)) split_exact_int_diff++;
    }
    if (!json)
        printf("split_fma_control raw=%u exact_integer=%u\n", split_diff, split_exact_int_diff);
    else
        printf("{\"kind\":\"split_fma_control\",\"raw\":%u,\"exact_integer\":%u}\n",
               split_diff, split_exact_int_diff);

    // Reassociation control: (a+b)+c vs a+(b+c), left-to-right model.
    uint32_t reassoc_diff = 0;
    uint64_t st = 0x123456789abcdefULL;
    for (uint32_t i = 0; i < 1000000; i++) {
        uint32_t vals[3];
        for (int k = 0; k < 3; k++) {
            st = st * 6364136223846793005ULL + 1442695040888963407ULL;
            // finite normals around 1, plus mixed exponents
            uint32_t bits = (uint32_t)(st >> 32);
            int ef = 120 + (int)(bits % 15u);
            vals[k] = ((bits & 0x80000000u) ? 0 : 0x80000000u) ^ ((uint32_t)ef << 23) ^ (bits & 0x7fffffu);
        }
        uint32_t left = dev_add(dev_add(vals[0], vals[1], &model), vals[2], &model);
        uint32_t right = dev_add(vals[0], dev_add(vals[1], vals[2], &model), &model);
        if (!same(left, right)) reassoc_diff++;
    }
    if (!json)
        printf("reassociation_control triple_differences=%u\n", reassoc_diff);
    else
        printf("{\"kind\":\"reassociation_control\",\"differences\":%u}\n", reassoc_diff);

    free(c);
    free(exp);
    return 0;
}
