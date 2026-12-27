#include "maps.h"
#include <assert.h>
#include <stdio.h>
#include <string.h>

typedef uint32_t (*Map)(uint32_t, const float *, const float *, float *);

static float reference(int op, float a, float b) {
    switch (op) {
    case 0: return a + b;
    case 1: return a - b;
    case 2: return a * b;
    default: return a / b;
    }
}

int main(void) {
    Map maps[] = {slime_map_plus_simd, slime_map_minus_simd,
                  slime_map_times_simd, slime_map_quotient_simd};
    const uint32_t sizes[] = {0, 1, 2, 3, 4, 5, 6, 7, 8, 37, 63, 64, 65, 4096, 100003, 1000000};
    static float lhs[1000002], rhs[1000002], result[1000002];
    float *a = lhs + 1, *b = rhs + 1, *out = result + 1;
    for (int i = 0; i < 1000000; ++i) {
        a[i] = (float)(i % 251 - 125) * 0.5f;
        b[i] = (float)(i % 31 + 3);
    }
    assert(product(6, 7) == 42);
    for (int op = 0; op < 4; ++op) {
        Map map = maps[op];
        for (size_t k = 0; k < sizeof sizes / sizeof *sizes; ++k) {
            uint32_t n = sizes[k];
            for (int i = -1; i <= (int)n; ++i) out[i] = 9999;
            uint32_t groups = map(n, a, b, out);
            assert(groups == n / 4 && out[-1] == 9999 && out[n] == 9999);
            for (uint32_t i = 0; i < n; ++i) {
                int expected_op = op;
#ifdef MUTATED
                if (i < groups * 4) expected_op ^= 1;
#endif
                float expected = groups ? reference(expected_op, a[i], b[i]) : 9999;
                assert(memcmp(&out[i], &expected, sizeof expected) == 0);
            }
            if (n == 100003) printf("operation=%d groups=%u tail=%u\n", op, groups, n % 4);
        }
        assert(map(7, a, a, out) == 1);
        float before[16];
        memcpy(before, a, sizeof before);
        assert(!map(7, a, b, a));
        assert(!map(7, a, b, a + 1));
        assert(!map(7, b, a + 1, a));
        assert(!map(7, NULL, b, a));
        assert(!map(UINT32_MAX, b, b, a));
        assert(memcmp(before, a, sizeof before) == 0);
    }
}
