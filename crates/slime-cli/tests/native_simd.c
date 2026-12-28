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
    case 3: return a / b;
    case 4: { volatile float t = a * b; return t + a; }
    case 5: return b - a;
    default: { volatile float t = (b - a) * 0.25f; return a + t; }
    }
}

int main(void) {
    Map maps[] = {slime_map_plus_simd, slime_map_minus_simd,
                  slime_map_times_simd, slime_map_quotient_simd,
                  slime_map_chain_simd, slime_map_reverse_simd, slime_map_blend_simd};
    Map scalar[] = {slime_map_plus_scalar, slime_map_minus_scalar,
                    slime_map_times_scalar, slime_map_quotient_scalar,
                    slime_map_chain_scalar, slime_map_reverse_scalar, slime_map_blend_scalar};
    Map automatic[] = {slime_map_plus_auto, slime_map_minus_auto,
                       slime_map_times_auto, slime_map_quotient_auto,
                       slime_map_chain_auto, slime_map_reverse_auto, slime_map_blend_auto};
    static float selected[1000002];
    const uint32_t sizes[] = {0, 1, 2, 3, 4, 5, 6, 7, 8, 37, 63, 64, 65, 4096, 100003, 1000000};
    static float lhs[1000002], rhs[1000002], result[1000002];
    float *a = lhs + 1, *b = rhs + 1, *out = result + 1;
    for (int i = 0; i < 1000000; ++i) {
        a[i] = (float)(i % 251 - 125) * 0.5f;
        b[i] = (float)(i % 31 + 3);
    }
    /* The first product rounds to -1 before addition. Contracting a*b+a
       into an FMA produces a different bit pattern on this lane. */
    a[0] = 0x1.000002p0f;
    b[0] = -0x1.fffffep-1f;
    a[1] = -0.0f;
    a[2] = 0x1p-145f;
    b[2] = 1.0f;
    assert(product(6, 7) == 42);
    for (int op = 0; op < 7; ++op) {
        Map map = maps[op];
        for (size_t k = 0; k < sizeof sizes / sizeof *sizes; ++k) {
            uint32_t n = sizes[k];
            for (int i = -1; i <= (int)n; ++i) out[i] = 9999;
            assert(scalar[op](n, a, b, out) == n);
            assert(out[-1] == 9999 && out[n] == 9999);
            for (uint32_t i = 0; i < n; ++i) {
                float expected = reference(op, a[i], b[i]);
                assert(memcmp(&out[i], &expected, sizeof expected) == 0);
                out[i] = 9999;
            }
            /* The mutant changes the packed prefix only. This catches an
               auto implementation that always invokes the scalar loop. */
            memset(selected, 0, sizeof(float) * (n + 2));
            selected[0] = selected[n + 1] = 9999;
            assert(automatic[op](n, a, b, selected + 1) == n);
            assert(selected[0] == 9999 && selected[n + 1] == 9999);
            uint32_t groups = map(n, a, b, out);
            assert(groups == n / 4 && out[-1] == 9999 && out[n] == 9999);
            for (uint32_t i = 0; i < n; ++i) {
                float expected = groups ? reference(op, a[i], b[i]) : 9999;
#ifdef MUTATED
                if (i < groups * 4) {
                    if (op < 4) expected = reference(op ^ 1, a[i], b[i]);
                    if (op == 4) expected = a[i] / b[i] - a[i];
                    if (op == 5) expected = b[i] + a[i];
                    if (op == 6) expected = a[i] - (b[i] + a[i]) / 0.25f;
                }
#endif
                assert(memcmp(&out[i], &expected, sizeof expected) == 0);
                float chosen = groups ? expected : reference(op, a[i], b[i]);
                assert(memcmp(&selected[1+i], &chosen, sizeof chosen) == 0);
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
        assert(!scalar[op](1, a, b, a));
        assert(!scalar[op](7, a, b, a + 1));
        assert(!scalar[op](7, b, a + 1, a));
        assert(!scalar[op](1, NULL, b, a));
        assert(!scalar[op](7, a, NULL, out));
        assert(!scalar[op](1, a, b, NULL));
        /* Manufacture an invalid ABI address without dereferencing it. */
        float *bad = (float *)((uintptr_t)out | 1u);
        assert(!scalar[op](1, a, b, bad));
        assert(!map(7, a, b, bad));
        assert(!scalar[op](UINT32_MAX, b, b, a));
        assert(!automatic[op](1, a, b, a));
        assert(!automatic[op](3, NULL, b, a));
        assert(!automatic[op](7, a, b, a + 1));
        assert(!automatic[op](7, b, a + 1, a));
        assert(!automatic[op](7, a, b, bad));
        assert(!automatic[op](UINT32_MAX, b, b, a));
        assert(memcmp(before, a, sizeof before) == 0);
    }
}
