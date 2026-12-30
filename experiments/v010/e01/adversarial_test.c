// Independent adversarial E01 test corpus + oracle/hardware/helper check.
// Uses a new seed, exhaustive edge-value pairs, FMA cancellation triples and
// subnormal/min-normal boundaries instead of the author's corpus generator.
// Usage: adversarial_test <output-dir>   (writes corpus.bin and expected.bin)
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "oracle.h"
#include "exact_helpers.h"

#define N 1000000u
#define OPS 6u

static uint64_t rng_state = 0x0BADC0DE5EED1234ULL;
static uint64_t next64(void) {
    uint64_t z = (rng_state += 0x9e3779b97f4a7c15ULL);
    z = (z ^ (z >> 30)) * 0xbf58476d1ce4e5b9ULL;
    z = (z ^ (z >> 27)) * 0x94d049bb133111ebULL;
    return z ^ (z >> 31);
}
static uint32_t rnd32(void) { return (uint32_t)(next64() >> 32); }
static uint32_t sign_bit(void) { return (rnd32() & 1u) ? 0x80000000u : 0u; }
static float u2f(uint32_t b) { float f; memcpy(&f, &b, 4); return f; }
static uint32_t f2u(float f) { uint32_t b; memcpy(&b, &f, 4); return b; }
static int nan_bits(uint32_t b) { return (b & 0x7f800000u) == 0x7f800000u && (b & 0x7fffffu) != 0; }
static int same_bits(uint32_t a, uint32_t b) { return a == b || (nan_bits(a) && nan_bits(b)); }
static int is_sub(uint32_t b) { return (b & 0x7f800000u) == 0u && (b & 0x7fffffu) != 0u; }

static uint32_t hw_add(uint32_t a, uint32_t b) { volatile float x = u2f(a), y = u2f(b); volatile float r = x + y; return f2u(r); }
static uint32_t hw_mul(uint32_t a, uint32_t b) { volatile float x = u2f(a), y = u2f(b); volatile float r = x * y; return f2u(r); }
static uint32_t hw_div(uint32_t a, uint32_t b) { volatile float x = u2f(a), y = u2f(b); volatile float r = x / y; return f2u(r); }
static uint32_t hw_sqrt(uint32_t a) { volatile float x = u2f(a); volatile float r = __builtin_sqrtf(x); return f2u(r); }
static uint32_t hw_fma(uint32_t a, uint32_t b, uint32_t c) { volatile float x = u2f(a), y = u2f(b), z = u2f(c); volatile float r = __builtin_fmaf(x, y, z); return f2u(r); }
static uint32_t hw_lt(uint32_t a, uint32_t b) { volatile float x = u2f(a), y = u2f(b); return (x < y) ? 1u : 0u; }

static uint32_t mix32(uint32_t x) {
    x ^= x >> 16; x *= 0x7feb352du; x ^= x >> 15; x *= 0x846ca68bu; x ^= x >> 16;
    return x;
}
static uint32_t model_ftz_in(uint32_t b) { return is_sub(b) ? (b & 0x80000000u) : b; }
static uint32_t model_ftz_out(uint32_t b) { return is_sub(b) ? (b & 0x80000000u) : b; }
static uint32_t model_perturb(uint32_t bits, int delta) {
    if (!delta) return bits;
    uint32_t mag = bits & 0x7fffffffu;
    if (mag < 0x00800000u || mag >= 0x7f800000u) return bits;
    int32_t n = (int32_t)mag + delta;
    if (n < 0x00800000) n = 0x00800000;
    if (n >= 0x7f800000) n = 0x7f7fffff;
    return (bits & 0x80000000u) | (uint32_t)n;
}

typedef struct { int split_fma; uint32_t seed; } Model;
static uint32_t md_add(uint32_t a, uint32_t b, void *ctx) {
    (void)ctx;
    a = model_ftz_in(a); b = model_ftz_in(b);
    // simple volatile hardware op (Apple host rounding)
    return model_ftz_out(hw_add(a, b));
}
static uint32_t md_mul(uint32_t a, uint32_t b, void *ctx) {
    (void)ctx;
    a = model_ftz_in(a); b = model_ftz_in(b);
    return model_ftz_out(hw_mul(a, b));
}
static uint32_t md_div(uint32_t a, uint32_t b, void *ctx) {
    Model *m = (Model *)ctx;
    a = model_ftz_in(a); b = model_ftz_in(b);
    uint32_t r = model_ftz_out(hw_div(a, b));
    int delta = (int)(mix32(a ^ (b * 0x9e3779b9u) ^ m->seed) % 5u) - 2;
    return model_perturb(r, delta);
}
static uint32_t md_sqrt(uint32_t a, void *ctx) {
    Model *m = (Model *)ctx;
    a = model_ftz_in(a);
    uint32_t r = model_ftz_out(hw_sqrt(a));
    int delta = (int)(mix32(a ^ m->seed ^ 0x51ed270bu) % 5u) - 2;
    return model_perturb(r, delta);
}
static uint32_t md_fma(uint32_t a, uint32_t b, uint32_t c, void *ctx) {
    Model *m = (Model *)ctx;
    a = model_ftz_in(a); b = model_ftz_in(b); c = model_ftz_in(c);
    uint32_t r;
    if (m->split_fma) {
        uint32_t p = model_ftz_out(hw_mul(a, b));
        r = hw_add(p, c);
    } else {
        r = hw_fma(a, b, c);
    }
    return model_ftz_out(r);
}
static uint32_t md_lt(uint32_t a, uint32_t b, void *ctx) {
    (void)ctx;
    a = model_ftz_in(a); b = model_ftz_in(b);
    return hw_lt(a, b);
}
static void make_model(Model *m, E01Device *dev) {
    dev->add = md_add; dev->mul = md_mul; dev->div = md_div; dev->sqrt = md_sqrt;
    dev->fma = md_fma; dev->lt = md_lt; dev->ctx = m;
}

static uint32_t *A, *B, *C, *EXP;

static void put(uint32_t i, uint32_t a, uint32_t b, uint32_t c) {
    A[i] = a; B[i] = b; C[i] = c;
}

static int cmp_u32(const void *a, const void *b) {
    uint32_t x = *(const uint32_t *)a, y = *(const uint32_t *)b;
    return (x > y) - (x < y);
}

static uint32_t *build_edges(size_t *count_out) {
    static uint32_t e[512];
    size_t n = 0;
    #define AD(x) do { if (n < 512) e[n++] = (uint32_t)(x); } while (0)
    static const uint32_t specials[] = {
        0x00000000u, 0x80000000u, 0x00000001u, 0x80000001u, 0x00000002u,
        0x007fffffu, 0x807fffffu, 0x00800000u, 0x80800000u, 0x00800001u,
        0x3f800000u, 0xbf800000u, 0x3f7fffffu, 0xbf7fffffu, 0x3f800001u,
        0xbf800001u, 0x40000000u, 0xc0000000u, 0x3f000000u, 0xbf000000u,
        0x7f7fffffu, 0xff7fffffu, 0x7f800000u, 0xff800000u, 0x7fc00000u,
        0xffc00000u, 0x7f800001u, 0x7fffffffu, 0x4b000000u, 0xcb000000u,
        0x4b7fffffu, 0x33800000u, 0x34000000u, 0x0d800000u, 0x0da00000u,
        0x3dccccccu, 0x3dcccccdu, 0x01000000u, 0x7e800000u
    };
    for (size_t i = 0; i < sizeof(specials)/sizeof(specials[0]); i++) AD(specials[i]);
    // Near powers of two, both signs, with selected mantissas.
    static const int exps[] = {1, 2, 3, 10, 30, 60, 126, 127, 128, 150, 230, 253, 254};
    static const uint32_t mans[] = {0x000000u, 0x000001u, 0x000002u, 0x400000u, 0x555555u, 0x7fffffu};
    for (size_t ei = 0; ei < sizeof(exps)/sizeof(exps[0]); ei++) {
        for (size_t mi = 0; mi < sizeof(mans)/sizeof(mans[0]); mi++) {
            uint32_t bits = ((uint32_t)exps[ei] << 23) | mans[mi];
            AD(bits); AD(bits | 0x80000000u);
        }
    }
    qsort(e, n, sizeof(uint32_t), cmp_u32);
    size_t u = 0;
    for (size_t i = 0; i < n; i++) if (i == 0 || e[i] != e[i-1]) e[u++] = e[i];
    *count_out = u;
    return e;
}

static uint32_t random_normal(int elo, int ehi) {
    int ef = elo + (int)(rnd32() % (uint32_t)(ehi - elo + 1));
    return sign_bit() | ((uint32_t)ef << 23) | (rnd32() & 0x7fffffu);
}

int main(int argc, char **argv) {
    if (argc != 2) { fprintf(stderr, "usage: %s outdir\n", argv[0]); return 2; }
    const char *outdir = argv[1];
    A = calloc(N, 4); B = calloc(N, 4); C = calloc(N, 4);
    EXP = calloc((size_t)OPS * N, 4);
    if (!A || !B || !C || !EXP) return 3;

    size_t M = 0;
    uint32_t *edges = build_edges(&M);
    uint32_t i = 0;
    // 1) Exhaustive ordered edge pairs (M*M <= N).
    for (size_t x = 0; x < M && i < N; x++) {
        for (size_t y = 0; y < M && i < N; y++) {
            uint32_t a = edges[x], b = edges[y];
            uint32_t c = edges[(x * 7 + y * 13 + 3) % M];
            put(i++, a, b, c);
        }
    }
    uint32_t edge_end = i;
    // 2) Targeted FMA cancellation triples with normal operands and normal/subnormal result.
    for (uint32_t k = 0; k < 60000 && i < N; k++) {
        uint32_t a = random_normal(118, 135);
        uint32_t b = random_normal(118, 135);
        if (k & 1) { a &= 0x807fffffu; a |= (127u << 23); }
        double prod = (double)u2f(a) * (double)u2f(b);
        volatile float pf = (float)prod;
        uint32_t pb = f2u(pf);
        if (k % 3 == 0) pb ^= 0x80000000u;            // exact cancellation near 0
        else if (k % 3 == 1) { pb ^= 0x80000000u; pb += (k & 1) ? 1u : 0u; } // +/-1 ulp near cancel
        else pb ^= 0x80000000u;                        // exact
        if ((k & 7) == 0) { // add alignment cancellation too
            uint32_t c = a ^ 0x80000000u;
            c = (c & 0xff800000u) | ((c + (k % 7) - 3) & 0x7fffffu);
            put(i++, a, b, c);
        } else {
            put(i++, a, b, pb);
        }
    }
    // 3) Subnormal and min-normal boundary mixtures.
    for (uint32_t k = 0; k < 100000 && i < N; k++) {
        uint32_t a, b, c;
        int mode = (int)(rnd32() % 4u);
        if (mode == 0) {
            a = sign_bit() | (rnd32() & 0x7fffffu);
            b = sign_bit() | (rnd32() & 0x7fffffu);
            c = sign_bit() | (rnd32() & 0x7fffffu);
        } else if (mode == 1) {
            a = random_normal(1, 12); b = random_normal(115, 135); c = random_normal(1, 12);
        } else if (mode == 2) {
            a = random_normal(115, 125); b = random_normal(115, 125); c = random_normal(1, 12);
        } else {
            a = (sign_bit() | ((uint32_t)(rnd32() % 4u) << 23) | (rnd32() & 0x7fffffu));
            b = (sign_bit() | ((uint32_t)(rnd32() % 4u) << 23) | (rnd32() & 0x7fffffu));
            c = random_normal(120, 132);
        }
        put(i++, a, b, c);
    }
    // 4) Division and sqrt near exponents and random mantissas.
    for (uint32_t k = 0; k < 200000 && i < N; k++) {
        uint32_t a = sign_bit() | ((uint32_t)(1 + rnd32() % 254u) << 23) | (rnd32() & 0x7fffffu);
        uint32_t b = sign_bit() | ((uint32_t)(1 + rnd32() % 254u) << 23) | (rnd32() & 0x7fffffu);
        if (k % 3 == 0) b = (b & 0x807fffffu) | (127u << 23);
        if (k % 3 == 1) a = (a & 0x807fffffu) | ((uint32_t)(1 + (k % 2) * 253u) << 23);
        uint32_t c = random_normal(1, 254);
        put(i++, a, b, c);
    }
    // 5) Remaining random new-seed mixture covering all exponents/specials.
    while (i < N) {
        uint32_t mode = rnd32() % 10u;
        uint32_t a, b, c;
        if (mode == 0) a = rnd32();
        else if (mode == 1) a = random_normal(1, 30);
        else if (mode == 2) a = random_normal(225, 254);
        else if (mode == 3) a = random_normal(125, 130);
        else if (mode == 4) a = sign_bit() | (rnd32() % 2u ? (rnd32() & 0x7fffffu) : ((127u << 23) | (rnd32() & 0x7fffffu)));
        else if (mode == 5) a = edges[rnd32() % M];
        else a = random_normal(1, 254);
        mode = rnd32() % 10u;
        if (mode == 0) b = rnd32();
        else if (mode == 1) b = random_normal(1, 30);
        else if (mode == 2) b = random_normal(225, 254);
        else if (mode == 3) b = random_normal(125, 130);
        else if (mode == 4) b = sign_bit() | (rnd32() % 2u ? (rnd32() & 0x7fffffu) : ((127u << 23) | (rnd32() & 0x7fffffu)));
        else if (mode == 5) b = edges[rnd32() % M];
        else b = random_normal(1, 254);
        mode = rnd32() % 8u;
        if (mode == 0) c = rnd32();
        else if (mode <= 2) {
            double prod = (double)u2f(a) * (double)u2f(b);
            volatile float pf = (float)prod;
            uint32_t pb = f2u(pf);
            if (mode == 1) pb ^= 0x80000000u;
            c = (pb + (int32_t)(rnd32() % 5u) - 2);
        } else if (mode == 3) c = edges[rnd32() % M];
        else c = random_normal(1, 254);
        put(i++, a, b, c);
    }
    fprintf(stderr, "generated adversarial corpus N=%u edges=%u (edge_end=%u)\n", N, (unsigned)M, edge_end);

    // Oracle expectations.
    uint32_t *ea = EXP, *em = EXP + N, *ed = EXP + 2*N, *es = EXP + 3*N, *ef = EXP + 4*N, *el = EXP + 5*N;
    for (uint32_t k = 0; k < N; k++) {
        ea[k] = e01_add(A[k], B[k]);
        em[k] = e01_mul(A[k], B[k]);
        ed[k] = e01_div(A[k], B[k]);
        es[k] = e01_sqrt(A[k]);
        ef[k] = e01_fma(A[k], B[k], C[k]);
        el[k] = e01_lt(A[k], B[k]);
    }

    // Check oracle against arm64 hardware IEEE.
    uint32_t hw_diff[6] = {0};
    for (uint32_t k = 0; k < N; k++) {
        if (!same_bits(ea[k], hw_add(A[k], B[k]))) hw_diff[0]++;
        if (!same_bits(em[k], hw_mul(A[k], B[k]))) hw_diff[1]++;
        if (!same_bits(ed[k], hw_div(A[k], B[k]))) hw_diff[2]++;
        if (!same_bits(es[k], hw_sqrt(A[k]))) hw_diff[3]++;
        if (!same_bits(ef[k], hw_fma(A[k], B[k], C[k]))) hw_diff[4]++;
        if (el[k] != hw_lt(A[k], B[k])) hw_diff[5]++;
    }
    printf("oracle_vs_hw: add=%u mul=%u div=%u sqrt=%u fma=%u lt=%u\n",
           hw_diff[0], hw_diff[1], hw_diff[2], hw_diff[3], hw_diff[4], hw_diff[5]);

    // Check integer helpers against oracle.
    uint32_t int_diff[6] = {0};
    for (uint32_t k = 0; k < N; k++) {
        if (!same_bits(ex_add_int(A[k], B[k]), ea[k])) int_diff[0]++;
        if (!same_bits(ex_mul_int(A[k], B[k]), em[k])) int_diff[1]++;
        if (!same_bits(ex_fma_int(A[k], B[k], C[k]), ef[k])) int_diff[4]++;
        if (ex_sqrt_int(A[k]) != es[k]) int_diff[3]++;
        if (ex_lt_int(A[k], B[k]) != el[k]) int_diff[5]++;
    }
    printf("int_helpers_vs_oracle: add=%u mul=%u fma=%u sqrt=%u lt=%u\n",
           int_diff[0], int_diff[1], int_diff[4], int_diff[3], int_diff[5]);

    // Check portable wrappers under modeled device (FTZ/DAZ, +-2 ULP div/sqrt).
    Model model = {.split_fma = 0, .seed = 0x0BAD5EEDu};
    E01Device dev; make_model(&model, &dev);
    uint32_t wrap_diff[6] = {0};
    for (uint32_t k = 0; k < N; k++) {
        if (!same_bits(ex_add(&dev, A[k], B[k]), ea[k])) wrap_diff[0]++;
        if (!same_bits(ex_mul(&dev, A[k], B[k]), em[k])) wrap_diff[1]++;
        if (!same_bits(ex_div(&dev, A[k], B[k]), ed[k])) wrap_diff[2]++;
        if (ex_sqrt(&dev, A[k]) != es[k]) wrap_diff[3]++;
        if (!same_bits(ex_fma(&dev, A[k], B[k], C[k]), ef[k])) wrap_diff[4]++;
        if (ex_lt(&dev, A[k], B[k]) != el[k]) wrap_diff[5]++;
    }
    printf("wrappers_vs_oracle_model: add=%u mul=%u div=%u sqrt=%u fma=%u lt=%u\n",
           wrap_diff[0], wrap_diff[1], wrap_diff[2], wrap_diff[3], wrap_diff[4], wrap_diff[5]);

    // Check raw model differences and split-FMA behavior of wrapper vs integer path.
    uint32_t raw_diff[6] = {0}, split_wrap_diff = 0, split_int_diff = 0;
    Model split = {.split_fma = 1, .seed = 0x0BAD5EEDu};
    E01Device sdev; make_model(&split, &sdev);
    for (uint32_t k = 0; k < N; k++) {
        if (!same_bits(md_add(A[k], B[k], &model), ea[k])) raw_diff[0]++;
        if (!same_bits(md_mul(A[k], B[k], &model), em[k])) raw_diff[1]++;
        if (!same_bits(md_div(A[k], B[k], &model), ed[k])) raw_diff[2]++;
        if (md_sqrt(A[k], &model) != es[k]) raw_diff[3]++;
        if (!same_bits(md_fma(A[k], B[k], C[k], &model), ef[k])) raw_diff[4]++;
        if (md_lt(A[k], B[k], &model) != el[k]) raw_diff[5]++;
        if (!same_bits(ex_fma(&sdev, A[k], B[k], C[k]), ef[k])) split_wrap_diff++;
        if (!same_bits(ex_fma_int(A[k], B[k], C[k]), ef[k])) split_int_diff++;
    }
    printf("raw_model_vs_oracle: add=%u mul=%u div=%u sqrt=%u fma=%u lt=%u\n",
           raw_diff[0], raw_diff[1], raw_diff[2], raw_diff[3], raw_diff[4], raw_diff[5]);
    printf("split_fma_wrapper_vs_oracle=%u split_fma_integer_vs_oracle=%u\n",
           split_wrap_diff, split_int_diff);

    // Write corpus + expected for GPU runners.
    char path[4096];
    snprintf(path, sizeof(path), "%s/corpus.bin", outdir);
    FILE *f = fopen(path, "wb");
    if (!f) { perror(path); return 4; }
    fwrite(A, 4, N, f); fwrite(B, 4, N, f); fwrite(C, 4, N, f); fclose(f);
    snprintf(path, sizeof(path), "%s/expected.bin", outdir);
    f = fopen(path, "wb");
    if (!f) { perror(path); return 5; }
    fwrite(EXP, 4, (size_t)OPS * N, f); fclose(f);

    int fail = 0;
    for (int j = 0; j < 6; j++) {
        if (hw_diff[j] || int_diff[j] || wrap_diff[j]) fail = 1;
    }
    for (int j = 0; j < 6; j++) {
        if (raw_diff[j] == 0) fail = 1;
    }
    if (split_int_diff != 0) fail = 1;
    free(A); free(B); free(C); free(EXP);
    return fail;
}
