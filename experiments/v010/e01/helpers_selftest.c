// Validate the portable exact helpers against the independent oracle.
#include "corpus.h"
#include "exact_helpers.h"
#include "oracle.h"
#include <stdio.h>
#include <stdlib.h>

static uint32_t host_div(uint32_t a, uint32_t b, void *ctx) {
    (void)ctx;
    float x = ex_b2f(a), y = ex_b2f(b);
    return ex_f2b(x / y);
}
static uint32_t host_mul(uint32_t a, uint32_t b, void *ctx) {
    (void)ctx;
    return ex_f2b(ex_b2f(a) * ex_b2f(b));
}
static uint32_t host_add(uint32_t a, uint32_t b, void *ctx) {
    (void)ctx;
    return ex_f2b(ex_b2f(a) + ex_b2f(b));
}
static uint32_t host_sqrt(uint32_t a, void *ctx) {
    (void)ctx;
    return ex_f2b(__builtin_sqrtf(ex_b2f(a)));
}
static uint32_t host_fma(uint32_t a, uint32_t b, uint32_t c, void *ctx) {
    (void)ctx;
    return ex_f2b(__builtin_fmaf(ex_b2f(a), ex_b2f(b), ex_b2f(c)));
}
static uint32_t host_lt(uint32_t a, uint32_t b, void *ctx) {
    (void)ctx;
    return (ex_b2f(a) < ex_b2f(b)) ? 1u : 0u;
}

static int same(uint32_t a, uint32_t b) {
    if (ex_is_nan(a) && ex_is_nan(b)) return 1;
    return a == b;
}

int main(void) {
    E01Corpus *c = calloc(1, sizeof(E01Corpus));
    uint32_t *exp = calloc((size_t)E01_OPS * E01_PAIRS, sizeof(uint32_t));
    if (!c || !exp) return 2;
    e01_generate(c);
    e01_expected(c, exp);
    E01Device dev = {host_add, host_mul, host_div, host_sqrt, host_fma, host_lt, NULL};
    uint32_t fail[6] = {0};
    for (uint32_t i = 0; i < E01_PAIRS; i++) {
        uint32_t a = c->a[i], b = c->b[i], cc = c->c[i];
        uint32_t got[6];
        got[0] = ex_add(&dev, a, b);
        got[1] = ex_mul(&dev, a, b);
        got[2] = ex_div(&dev, a, b);
        got[3] = ex_sqrt(&dev, a);
        got[4] = ex_fma(&dev, a, b, cc);
        got[5] = ex_lt(&dev, a, b);
        for (int op = 0; op < 6; op++) {
            uint32_t want = exp[(size_t)op * E01_PAIRS + i];
            if (!same(got[op], want)) {
                if (fail[op] < 3)
                    printf("fail op%d i=%u a=%08x b=%08x c=%08x got=%08x want=%08x\n",
                           op, i, a, b, cc, got[op], want);
                fail[op]++;
            }
        }
    }
    printf("helper failures add=%u mul=%u div=%u sqrt=%u fma=%u lt=%u\n",
           fail[0], fail[1], fail[2], fail[3], fail[4], fail[5]);
    free(c);
    free(exp);
    return (fail[0] | fail[1] | fail[2] | fail[3] | fail[4] | fail[5]) != 0;
}
