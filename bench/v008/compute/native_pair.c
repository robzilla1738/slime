// One process per paired block. The Python runner chooses size and backend order.
#define _POSIX_C_SOURCE 200809L
#include "blend.h"
#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

enum { MAX_N = 1000000 };
typedef uint32_t (*Map)(uint32_t, const float *, const float *, float *);
static float a[MAX_N], b[MAX_N], storage[MAX_N + 2];
static float *const out = storage + 1;
static const float sentinel = -12345.0f;

static void require(int condition, const char *what, uint32_t n) {
    if (!condition) {
        fprintf(stderr, "count=%u: %s\n", n, what);
        exit(1);
    }
}

static uint64_t now_ns(void) {
    struct timespec t;
    require(!clock_gettime(CLOCK_MONOTONIC, &t), "clock_gettime", 0);
    return (uint64_t)t.tv_sec * UINT64_C(1000000000) + (uint64_t)t.tv_nsec;
}

// Deterministic 16-bit intensity pairs. Both implementations read the same
// arrays. Integer numerators stay exact in f32, including 3*x+y and y-x.
static uint32_t x(uint32_t i) { return (i * 40503u + 411u) & 65535u; }
static uint32_t y(uint32_t i) { return ((i ^ (i >> 8)) * 31721u + 17u) & 65535u; }

static uint64_t checksum(uint64_t h, float sample) {
    uint32_t bits;
    memcpy(&bits, &sample, sizeof(bits));
    return (h ^ bits) * UINT64_C(1099511628211);
}

static void reset(uint32_t n) {
    for (uint32_t i = 0; i < n + 2; ++i) storage[i] = sentinel;
}

static int correct(uint32_t n, int written) {
    if (out[-1] != sentinel || out[n] != sentinel) return 0;
    for (uint32_t i = 0; i < n; ++i) {
        if (a[i] != x(i) / 65536.0f || b[i] != y(i) / 65536.0f) return 0;
        const float expected = written ? (3u * x(i) + y(i)) / 262144.0f : sentinel;
        if (memcmp(&out[i], &expected, sizeof(expected))) return 0;
    }
    return 1;
}

static void measure(uint32_t n, uint32_t repetitions, int simd, uint64_t inputs) {
    const Map map = simd ? slime_map_blend_simd : slime_map_blend_scalar;
    const uint32_t expected = simd ? n / 4 : n;
    reset(n);
    require(map(n, a, b, out) == expected && correct(n, expected != 0), "warmup or refusal", n);
    reset(n);
    uint64_t elapsed = 0;
    if (expected) {
        const uint64_t start = now_ns();
        uint32_t mismatch = 0;
        for (uint32_t j = 0; j < repetitions; ++j) mismatch |= map(n, a, b, out) ^ expected;
        elapsed = now_ns() - start;
        require(!mismatch && elapsed, "return count or timer", n);
        require(correct(n, 1), "timed output, guard or input changed", n);
    }
    uint64_t result = 0;
    if (expected) {
        for (uint32_t i = 0; i < n; ++i) result = checksum(result, out[i]);
    }
    printf("%u %s %u %u %" PRIu64 " %016" PRIx64 " %016" PRIx64 "\n",
           n, simd ? "simd" : "scalar", expected, expected ? repetitions : 0,
           elapsed, inputs, result);
}

int main(int argc, char **argv) {
    for (uint32_t i = 0; i < MAX_N; ++i) {
        a[i] = x(i) / 65536.0f;
        b[i] = y(i) / 65536.0f;
    }
    if (argc == 2 && !strcmp(argv[1], "--check")) {
        reset(7);
        require(slime_map_blend_simd(7, a, b, out) == 1 && correct(7, 1), "valid prefix and tail", 7);
        out[3] = sentinel;
        require(!correct(7, 1), "missed corrupt vector lane", 7);
        require(slime_map_blend_scalar(7, a, b, out) == 7 && correct(7, 1), "valid scalar", 7);
        out[6] = sentinel;
        require(!correct(7, 1), "missed corrupt tail", 7);
        reset(3);
        require(!slime_map_blend_simd(3, a, b, out) && correct(3, 0), "invalid short SIMD", 3);
        out[0] = 0;
        require(!correct(3, 0), "missed write after refusal", 3);
        return 0;
    }
    require(argc > 1 && (argc - 1) % 2 == 0, "expected count and first-mode pairs", 0);
    for (int arg = 1; arg < argc; arg += 2) {
        uint32_t n = (uint32_t)strtoul(argv[arg], NULL, 10);
        int first = atoi(argv[arg + 1]);
        require(n <= MAX_N && (first == 0 || first == 1), "invalid case", n);
        uint64_t inputs = 0;
        for (uint32_t i = 0; i < n; ++i) inputs = checksum(checksum(inputs, a[i]), b[i]);
        uint32_t reps = n ? (262144u + n - 1) / n : 0;
        measure(n, reps, first, inputs);
        measure(n, reps, !first, inputs);
    }
}
