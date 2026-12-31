/* Native reduction companion to s07_speedup_bench.rs, same work and median. */
#include "../slime_tasks.h"
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

enum { N = 262144, SAMPLES = 7 };

static uint64_t mix(uint64_t x) {
    x += UINT64_C(0x9e3779b97f4a7c15);
    for (size_t round = 0; round < 128; round++) {
        x = (x ^ (x >> 30)) * UINT64_C(0xbf58476d1ce4e5b9);
        x = (x ^ (x >> 27)) * UINT64_C(0x94d049bb133111eb);
        x ^= x >> 31;
    }
    return x;
}

static void map(size_t lo, size_t hi, void *out, void *buffer) {
    uint64_t *values = buffer;
    uint64_t total = 0;
    for (size_t i = lo; i < hi; i++) {
        values[i] = mix(i);
        total += values[i];
    }
    *(uint64_t *)out = total;
}

static void merge(const void *l, const void *r, void *out, void *unused) {
    (void)unused;
    *(uint64_t *)out = *(const uint64_t *)l + *(const uint64_t *)r;
}

static int compare(const void *l, const void *r) {
    uint64_t a = *(const uint64_t *)l, b = *(const uint64_t *)r;
    return (a > b) - (a < b);
}

int main(int argc, char **argv) {
    /* Instrumented runs verify every result. The 3.6x timing gate is for
     * the release binary, matching the Rust S07 benchmark. */
    bool verify = argc == 2 && strcmp(argv[1], "--verify-results") == 0;
    if (argc != 1 && !verify) return EXIT_FAILURE;
    static uint64_t expected[N], values[N];
    uint64_t samples[2][SAMPLES], total = 0, id = 0;
    map(0, N, &total, expected);
    for (int run = 0; run <= SAMPLES; ++run) {
        for (int mode = 0; mode < 2; ++mode) {
            memset(values, 0, sizeof(values));
            uint64_t sum = 0, start = slime_monotonic_now_ns();
            bool ok = slime_par_for_reduce(mode ? 4 : 1, N, 0, sizeof(sum), &sum, &id,
                                           map, merge, values);
            uint64_t elapsed = slime_monotonic_now_ns() - start;
            assert(ok && sum == total && memcmp(expected, values, sizeof(values)) == 0);
            if (run) samples[mode][run - 1] = elapsed;
        }
    }
    for (int mode = 0; mode < 2; ++mode)
        qsort(samples[mode], SAMPLES, sizeof(uint64_t), compare);
    double one = samples[0][SAMPLES / 2] / 1.0e6;
    double four = samples[1][SAMPLES / 2] / 1.0e6;
    printf("S07 native reduce 1c=%.3f ms 4c=%.3f ms speedup=%.3fx\n", one, four, one / four);
    if (verify) return EXIT_SUCCESS;
    return one / four >= 3.6 ? EXIT_SUCCESS : EXIT_FAILURE;
}
