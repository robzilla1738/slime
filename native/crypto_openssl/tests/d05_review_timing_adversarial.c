/*
 * Independent blind adversarial Welch's t-test timing harness for D05.
 * Tests secret-scalar timing (x25519, ed25519_sign) and byte/tag position
 * differences (ct_eq, hmac_sha256_verify, aead_open) with 1,000,000 samples.
 */
#include "../slime_crypto.h"

#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#if defined(__aarch64__) && defined(__APPLE__)
#include <mach/mach_time.h>
static inline uint64_t ticks(void) {
    uint64_t t;
    __asm__ volatile("isb\nmrs %0, cntvct_el0" : "=r"(t) :: "memory");
    return t;
}
#elif defined(__x86_64__)
static inline uint64_t ticks(void) {
    unsigned hi, lo;
    __asm__ volatile("lfence\nrdtsc\nlfence" : "=a"(lo), "=d"(hi) :: "memory");
    return ((uint64_t)hi << 32) | lo;
}
#else
#include <time.h>
static inline uint64_t ticks(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}
#endif

static uint64_t rng_state = 0x9e3779b97f4a7c15ULL;
static inline uint64_t xorshift64(void) {
    uint64_t x = rng_state;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    rng_state = x;
    return x;
}

typedef struct {
    double n, mean, m2;
} Welford;

static inline void welford_add(Welford *w, double x) {
    w->n += 1.0;
    double d = x - w->mean;
    w->mean += d / w->n;
    w->m2 += d * (x - w->mean);
}

static double welch_t(const Welford *a, const Welford *b) {
    double va = a->m2 / (a->n - 1.0);
    double vb = b->m2 / (b->n - 1.0);
    double se = sqrt(va / a->n + vb / b->n);
    return se > 0.0 ? fabs(a->mean - b->mean) / se : 0.0;
}

static int cmp_u64(const void *a, const void *b) {
    uint64_t x = *(const uint64_t *)a, y = *(const uint64_t *)b;
    return (x > y) - (x < y);
}

static volatile uint64_t sink = 0;

__attribute__((noinline))
static int naive_eq_1024(const uint8_t *a, const uint8_t *b) {
    for (size_t i = 0; i < 1024; i++) {
        if (a[i] != b[i]) return 0;
    }
    return 1;
}

static int run_bench(const char *name, size_t n, uint64_t (*fn)(int cls), int expect_leak) {
    uint64_t *t0 = (uint64_t *)malloc(n * sizeof(uint64_t));
    uint64_t *t1 = (uint64_t *)malloc(n * sizeof(uint64_t));
    uint64_t *all = (uint64_t *)malloc(2 * n * sizeof(uint64_t));
    if (!t0 || !t1 || !all) abort();

    for (size_t w = 0; w < 2000; w++) sink += fn((int)(w & 1));

    size_t c0 = 0, c1 = 0;
    while (c0 < n || c1 < n) {
        int cls = (int)(xorshift64() & 1);
        if (cls == 0 && c0 >= n) cls = 1;
        if (cls == 1 && c1 >= n) cls = 0;
        uint64_t dt = fn(cls);
        if (cls == 0) t0[c0++] = dt;
        else t1[c1++] = dt;
    }

    memcpy(all, t0, n * sizeof(uint64_t));
    memcpy(all + n, t1, n * sizeof(uint64_t));
    qsort(all, 2 * n, sizeof(uint64_t), cmp_u64);
    uint64_t cap = all[(size_t)((double)(2 * n) * 0.99)];

    Welford wa = {0}, wb = {0}, ca = {0}, cb = {0};
    for (size_t i = 0; i < n; i++) {
        welford_add(&wa, (double)t0[i]);
        welford_add(&wb, (double)t1[i]);
        if (t0[i] <= cap) welford_add(&ca, (double)t0[i]);
        if (t1[i] <= cap) welford_add(&cb, (double)t1[i]);
    }
    double ta = welch_t(&wa, &wb);
    double tc = welch_t(&ca, &cb);
    int ok = expect_leak ? (tc > 4.5) : (tc < 4.5);
    printf("%-30s n=%zu mean0=%.2f mean1=%.2f |t_all|=%.3f |t_crop|=%.3f %s\n",
           name, n, ca.mean, cb.mean, ta, tc, ok ? "PASS" : "FAIL");
    free(t0); free(t1); free(all);
    return ok ? 0 : 1;
}

static uint8_t g_big_a[1024], g_big_b[1024];
static uint8_t g_key[32], g_nonce[12], g_msg[64], g_tag[32], g_sealed[80], g_out[64];
static uint8_t g_eq_a[32], g_eq_b[32];
static uint8_t g_peer_pk[32], g_sk0[32], g_sk1[32], g_ss[32], g_sig[64];

static uint64_t fn_naive_ctrl(int cls) {
    g_big_b[0] = (uint8_t)cls;
    uint64_t a = ticks();
    int r = naive_eq_1024(g_big_a, g_big_b);
    uint64_t b = ticks();
    sink += (uint64_t)r;
    return b - a;
}

static uint64_t fn_ct_eq_first_vs_last(int cls) {
    /* cls=0: differ at byte 0; cls=1: differ at byte 31 */
    uint8_t m0 = (uint8_t)(0U - (uint32_t)(1 - cls));
    uint8_t m1 = (uint8_t)(0U - (uint32_t)cls);
    g_eq_b[0] ^= (uint8_t)(m0 & 0xffU);
    g_eq_b[31] ^= (uint8_t)(m1 & 0xffU);
    uint64_t a = ticks();
    int r = slime_crypto_ct_eq(g_eq_a, g_eq_b, 32);
    uint64_t b = ticks();
    g_eq_b[0] ^= (uint8_t)(m0 & 0xffU);
    g_eq_b[31] ^= (uint8_t)(m1 & 0xffU);
    sink += (uint64_t)r;
    return b - a;
}

static uint64_t fn_hmac_first_vs_valid(int cls) {
    g_tag[0] ^= (uint8_t)cls;
    uint64_t a = ticks();
    int r = slime_crypto_hmac_sha256_verify(g_key, g_msg, 64, g_tag);
    uint64_t b = ticks();
    g_tag[0] ^= (uint8_t)cls;
    sink += (uint64_t)r;
    return b - a;
}

static uint64_t fn_aead_tag0_vs_valid(int cls) {
    g_sealed[64] ^= (uint8_t)cls;
    size_t out_len = 0;
    uint64_t a = ticks();
    int r = slime_crypto_aead_open(g_key, g_nonce, g_msg, 12, g_sealed, 80, g_out, 64, &out_len);
    uint64_t b = ticks();
    g_sealed[64] ^= (uint8_t)cls;
    sink += (uint64_t)(r ^ (int)out_len);
    return b - a;
}

static uint64_t fn_x25519_scalar_hamming(int cls) {
    const uint8_t *sk = cls ? g_sk1 : g_sk0;
    uint64_t a = ticks();
    int r = slime_crypto_x25519_agree(sk, g_peer_pk, g_ss);
    uint64_t b = ticks();
    sink += (uint64_t)(r ^ g_ss[0]);
    return b - a;
}

static uint64_t fn_ed25519_sign_seed(int cls) {
    const uint8_t *sd = cls ? g_sk1 : g_sk0;
    uint64_t a = ticks();
    int r = slime_crypto_ed25519_sign(sd, g_msg, 64, g_sig);
    uint64_t b = ticks();
    sink += (uint64_t)(r ^ g_sig[0]);
    return b - a;
}

int main(int argc, char **argv) {
    size_t n = 1000000;
    size_t asym_n = (argc > 1 && strcmp(argv[1], "--full") == 0) ? 1000000 : 100000;
    memset(g_big_a, 0, sizeof(g_big_a));
    memset(g_big_b, 0, sizeof(g_big_b));
    memset(g_key, 0x33, sizeof(g_key));
    memset(g_nonce, 0x11, sizeof(g_nonce));
    memset(g_msg, 0x55, sizeof(g_msg));
    memset(g_eq_a, 0x42, sizeof(g_eq_a));
    memset(g_eq_b, 0x42, sizeof(g_eq_b));
    memset(g_sk0, 0x00, sizeof(g_sk0)); /* low Hamming weight */
    memset(g_sk1, 0xFF, sizeof(g_sk1)); /* high Hamming weight */
    slime_crypto_x25519_public_key(g_key, g_peer_pk);
    slime_crypto_hmac_sha256(g_key, g_msg, 64, g_tag);
    size_t slen = 0;
    slime_crypto_aead_seal(g_key, g_nonce, g_msg, 12, g_msg, 64, g_sealed, sizeof(g_sealed), &slen);

    int rc = 0;
    printf("d05_review_timing backend=%s version=\"%s\" n=%zu asym_n=%zu\n",
           slime_crypto_backend_name(), slime_crypto_provider_version(), n, asym_n);
    rc |= run_bench("naive_eq_1024_ctrl", n, fn_naive_ctrl, 1);
    rc |= run_bench("ct_eq_32_first_vs_last", n, fn_ct_eq_first_vs_last, 0);
    rc |= run_bench("hmac_sha256_tag0_vs_valid", n, fn_hmac_first_vs_valid, 0);
    rc |= run_bench("aead_open_64B_tag0_vs_valid", n, fn_aead_tag0_vs_valid, 0);
    rc |= run_bench("x25519_agree_00_vs_ff_sk", asym_n, fn_x25519_scalar_hamming, 0);
    rc |= run_bench("ed25519_sign_00_vs_ff_seed", asym_n, fn_ed25519_sign_seed, 0);
    return rc;
}
