// Cross-check the integer oracle against arm64 hardware IEEE-754 operations.
// Compile with -ffp-contract=off -fno-fast-math so every host operation is
// a separate correctly rounded arm64 fadd/fmul/fdiv/fsqrt/fma.
#include "oracle.h"
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

static uint64_t rng_state = 0x9e3779b97f4a7c15ull;
static uint32_t rnd(void) {
    uint64_t z = (rng_state += 0x9e3779b97f4a7c15ull);
    z = (z ^ (z >> 30)) * 0xbf58476d1ce4e5b9ull;
    z = (z ^ (z >> 27)) * 0x94d049bb133111ebull;
    z ^= z >> 31;
    return (uint32_t)z;
}

static float from_bits(uint32_t b) {
    float f;
    memcpy(&f, &b, sizeof(f));
    return f;
}
static uint32_t to_bits(float f) {
    uint32_t b;
    memcpy(&b, &f, sizeof(b));
    return b;
}

static int same(uint32_t got, uint32_t want) {
    if (e01_is_nan(got) && e01_is_nan(want)) return 1;
    return got == want;
}

__attribute__((noinline)) static uint32_t host_add(uint32_t a, uint32_t b) {
    return to_bits(from_bits(a) + from_bits(b));
}
__attribute__((noinline)) static uint32_t host_mul(uint32_t a, uint32_t b) {
    return to_bits(from_bits(a) * from_bits(b));
}
__attribute__((noinline)) static uint32_t host_div(uint32_t a, uint32_t b) {
    return to_bits(from_bits(a) / from_bits(b));
}
__attribute__((noinline)) static uint32_t host_sqrt(uint32_t a) {
    return to_bits(sqrtf(from_bits(a)));
}
__attribute__((noinline)) static uint32_t host_fma(uint32_t a, uint32_t b, uint32_t c) {
    return to_bits(fmaf(from_bits(a), from_bits(b), from_bits(c)));
}
__attribute__((noinline)) static uint32_t host_lt(uint32_t a, uint32_t b) {
    return from_bits(a) < from_bits(b);
}

static uint32_t edge_bits[256];
static int edge_count;

static void add_edge(uint32_t b) {
    if (edge_count < (int)(sizeof(edge_bits) / sizeof(edge_bits[0])))
        edge_bits[edge_count++] = b;
}

static void build_edges(void) {
    add_edge(0x00000000u); add_edge(0x80000000u);
    add_edge(0x00000001u); add_edge(0x80000001u);
    add_edge(0x00000002u); add_edge(0x007fffffu); add_edge(0x807fffffu);
    add_edge(0x00800000u); add_edge(0x80800000u);
    add_edge(0x00800001u); add_edge(0x00ffffffu); add_edge(0x01000000u);
    add_edge(0x3f800000u); add_edge(0xbf800000u);
    add_edge(0x3f7fffffu); add_edge(0x3f800001u);
    add_edge(0x3fffff80u); add_edge(0x40000000u);
    add_edge(0x34000000u); add_edge(0x33800000u);
    add_edge(0x7f7fffffu); add_edge(0xff7fffffu);
    add_edge(0x7f800000u); add_edge(0xff800000u);
    add_edge(0x7fc00000u); add_edge(0xffc00000u);
    add_edge(0x7f800001u); add_edge(0x7fffffffu);
    add_edge(0x4b000000u); add_edge(0x4b800000u);
    add_edge(0x4f000000u); add_edge(0x5f000000u);
    // Values with short trailing-bit patterns for halfway cases.
    for (int i = 0; i < 48; i++) {
        uint32_t sign = (i & 1) ? 0x80000000u : 0u;
        uint32_t exp = (uint32_t)(1 + (i * 5) % 254) << 23;
        uint32_t mant = (uint32_t)((i * 131) & 0x7fffff);
        if (i % 3 == 0) mant &= 0x7f0000u;
        if (i % 3 == 1) mant |= 1u;
        add_edge(sign | exp | mant);
    }
}

int main(void) {
    build_edges();
    uint64_t fail_add = 0, fail_mul = 0, fail_div = 0, fail_sqrt = 0, fail_fma = 0, fail_lt = 0;
    const uint64_t N = 1500000;
    for (uint64_t i = 0; i < N; i++) {
        uint32_t a = (i < 100000) ? edge_bits[i % edge_count] : rnd();
        uint32_t b = (i < 100000) ? edge_bits[(i * 7 + 3) % edge_count] : rnd();
        // Finite-only half, full bit-pattern half.
        if (i >= N / 2 && i < N / 2 + 500000) {
            // Keep exponents finite but include subnormals.
            b = (b & 0xfeffffffu); // subnormal or normal, sign random
            if ((b & 0x7f800000u) == 0x7f800000u) b &= ~0x00800000u;
        }
        uint32_t c = rnd();
        if ((c & 0x7f800000u) == 0x7f800000u && (c & 0x7fffff) == 0) c ^= 0x3f800000u;
        uint32_t g, w;
        g = e01_add(a, b); w = host_add(a, b);
        if (!same(g, w)) { if (fail_add < 5) printf("add %08x %08x got %08x want %08x\n", a, b, g, w); fail_add++; }
        g = e01_mul(a, b); w = host_mul(a, b);
        if (!same(g, w)) { if (fail_mul < 5) printf("mul %08x %08x got %08x want %08x\n", a, b, g, w); fail_mul++; }
        g = e01_div(a, b); w = host_div(a, b);
        if (!same(g, w)) { if (fail_div < 5) printf("div %08x %08x got %08x want %08x\n", a, b, g, w); fail_div++; }
        g = e01_sqrt(a); w = host_sqrt(a);
        if (!same(g, w)) { if (fail_sqrt < 5) printf("sqrt %08x got %08x want %08x\n", a, g, w); fail_sqrt++; }
        g = e01_fma(a, b, c); w = host_fma(a, b, c);
        if (!same(g, w)) { if (fail_fma < 5) printf("fma %08x %08x %08x got %08x want %08x\n", a, b, c, g, w); fail_fma++; }
        g = e01_lt(a, b); w = host_lt(a, b);
        if (g != w) { if (fail_lt < 5) printf("lt %08x %08x got %u want %u\n", a, b, g, w); fail_lt++; }
    }
    // All edge pairs.
    for (int i = 0; i < edge_count; i++) {
        for (int j = 0; j < edge_count; j++) {
            uint32_t a = edge_bits[i], b = edge_bits[j], c = edge_bits[(i * 17 + j * 31) % edge_count];
            if (!same(e01_add(a, b), host_add(a, b))) fail_add++;
            if (!same(e01_mul(a, b), host_mul(a, b))) fail_mul++;
            if (!same(e01_div(a, b), host_div(a, b))) fail_div++;
            if (!same(e01_sqrt(a), host_sqrt(a))) fail_sqrt++;
            if (!same(e01_fma(a, b, c), host_fma(a, b, c))) fail_fma++;
            if (e01_lt(a, b) != host_lt(a, b)) fail_lt++;
        }
    }
    // All edge triples for fma, including cancellation of exact products.
    for (int i = 0; i < edge_count; i++) {
        for (int j = 0; j < edge_count; j++) {
            uint32_t p = e01_mul(edge_bits[i], edge_bits[j]);
            uint32_t pn = p ^ 0x80000000u;
            if (!same(e01_fma(edge_bits[i], edge_bits[j], pn), host_fma(edge_bits[i], edge_bits[j], pn))) fail_fma++;
        }
    }
    printf("oracle_selftest N=%llu edges=%d\n", (unsigned long long)N, edge_count);
    printf("failures add=%llu mul=%llu div=%llu sqrt=%llu fma=%llu lt=%llu\n",
           (unsigned long long)fail_add, (unsigned long long)fail_mul,
           (unsigned long long)fail_div, (unsigned long long)fail_sqrt,
           (unsigned long long)fail_fma, (unsigned long long)fail_lt);
    return (fail_add | fail_mul | fail_div | fail_sqrt | fail_fma | fail_lt) != 0;
}
