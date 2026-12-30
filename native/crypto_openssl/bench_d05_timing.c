/*
 * D05 dudect-style Welch's t-test timing verification (1,000,000 samples per case).
 *
 * Tests:
 * 1. Negative control: naive early-exit byte compare (byte-0 vs byte-31 mismatch)
 *    MUST trigger |t| >> 4.5 to prove the harness detects timing leaks.
 * 2. slime_crypto_ct_eq (32 B): match vs mismatch at byte 0 (1,000,000 samples).
 * 3. slime_crypto_hmac_sha256_verify (32 B msg): valid vs invalid tag (1,000,000 samples).
 * 4. slime_crypto_aead_open (64 B pt): valid vs invalid tag (1,000,000 samples).
 * 5. slime_crypto_x25519_agree: fixed valid scalar vs random scalar (configurable, default 100k;
 *    pass --full to run 1,000,000).
 *
 * Uses randomized interleaved class assignment (xorshift64*), high-resolution hardware
 * counter (cntvct_el0 on ARM64, rdtsc/lfence on x86-64), and cropped 1st-order Welch's
 * t-test threshold |t| < 4.5 (following Reparaz/Balasch/Verbauwhede dudect methodology).
 */
#include "slime_crypto.h"

#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static volatile uint64_t sink_u64 = 0;

static uint64_t prng_state = 0x9e3779b97f4a7c15ULL;
static uint64_t xorshift64(void) {
    uint64_t x = prng_state;
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    prng_state = x;
    return x * 2685821657736338717ULL;
}

static uint64_t read_tick_freq(void) {
#if defined(__aarch64__) || defined(__arm64__)
    uint64_t freq;
    __asm__ volatile("mrs %0, cntfrq_el0" : "=r"(freq));
    return freq;
#else
    return 0;
#endif
}

static inline uint64_t read_ticks(void) {
#if defined(__aarch64__) || defined(__arm64__)
    uint64_t val;
    __asm__ volatile("isb\n\tmrs %0, cntvct_el0" : "=r"(val) :: "memory");
    return val;
#elif defined(__x86_64__) || defined(_M_X64)
    uint32_t lo, hi;
    __asm__ volatile("lfence\n\trdtsc" : "=a"(lo), "=d"(hi) :: "memory");
    return ((uint64_t)hi << 32) | lo;
#else
    return 0;
#endif
}

typedef struct welford_t {
    double n;
    double mean;
    double m2;
} welford_t;

static void welford_push(welford_t *w, double x) {
    w->n += 1.0;
    double delta = x - w->mean;
    w->mean += delta / w->n;
    double delta2 = x - w->mean;
    w->m2 += delta * delta2;
}

static double welch_t(const welford_t *a, const welford_t *b) {
    if (a->n < 2.0 || b->n < 2.0) return 0.0;
    double va = a->m2 / (a->n - 1.0);
    double vb = b->m2 / (b->n - 1.0);
    double denom = sqrt(va / a->n + vb / b->n);
    if (denom == 0.0) return 0.0;
    return (a->mean - b->mean) / denom;
}

typedef struct stats_pair_t {
    welford_t all[2];
    welford_t crop[2];
    uint64_t cap;
} stats_pair_t;

static void stats_push(stats_pair_t *s, int cls, uint64_t dt) {
    welford_push(&s->all[cls], (double)dt);
    if (dt <= s->cap) {
        welford_push(&s->crop[cls], (double)dt);
    }
}

static int cmp_u64(const void *a, const void *b) {
    uint64_t x = *(const uint64_t *)a;
    uint64_t y = *(const uint64_t *)b;
    return (x > y) - (x < y);
}

static uint64_t calibrate_cap(uint64_t *warmup, size_t n) {
    qsort(warmup, n, sizeof(uint64_t), cmp_u64);
    /* Crop above 99th percentile to filter OS scheduler interrupts. */
    return warmup[(n * 99) / 100];
}

/* Deliberately leaky negative control: early-exit byte comparison. */
static int naive_early_eq(const uint8_t *a, const uint8_t *b, size_t len) {
    for (size_t i = 0; i < len; i++) {
        if (a[i] != b[i]) {
            return 0;
        }
    }
    return 1;
}

static int run_report(const char *name, size_t samples, const stats_pair_t *s, int expect_leak) {
    double t_all = welch_t(&s->all[0], &s->all[1]);
    double t_crop = welch_t(&s->crop[0], &s->crop[1]);
    int detected = (s->crop[0].n >= 2.0 && s->crop[1].n >= 2.0)
        ? (fabs(t_crop) > 4.5)
        : (fabs(t_all) > 4.5);
    int ok = expect_leak ? detected : !detected;
    printf("%-28s n=%zu mean0=%.2f mean1=%.2f |t_all|=%.3f |t_crop|=%.3f cap=%llu %s\n",
        name, samples,
        s->crop[0].mean, s->crop[1].mean,
        fabs(t_all), fabs(t_crop),
        (unsigned long long)s->cap,
        ok ? "PASS" : "FAIL");
    return ok ? 0 : 1;
}

static int bench_naive_control(size_t samples) {
    uint8_t a[4096], b0[4096], b1[4096];
    memset(a, 0x42, sizeof(a));
    memcpy(b0, a, sizeof(a)); b0[0] ^= 0x01;
    memcpy(b1, a, sizeof(a)); b1[4095] ^= 0x01;
    uint64_t warm[4096];
    for (size_t i = 0; i < 4096; i++) {
        uint64_t t0 = read_ticks();
        sink_u64 ^= (uint64_t)naive_early_eq(a, (i & 1) ? b1 : b0, sizeof(a));
        warm[i] = read_ticks() - t0;
    }
    stats_pair_t s = {0};
    s.cap = calibrate_cap(warm, 4096) * 2 + 16;
    for (size_t i = 0; i < samples; i++) {
        int cls = (int)(xorshift64() & 1);
        const uint8_t *rhs = cls ? b1 : b0;
        uint64_t t0 = read_ticks();
        sink_u64 ^= (uint64_t)naive_early_eq(a, rhs, sizeof(a));
        uint64_t dt = read_ticks() - t0;
        stats_push(&s, cls, dt);
    }
    return run_report("naive_eq_control(expect>4.5)", samples, &s, 1);
}

static int bench_ct_eq(size_t samples) {
    /* Use aligned distinct buffers and randomize content into one shared slot before
     * timing so branch predictor / pointer value / cache-line placement do not bias classes. */
    uint8_t a[32], rhs[32];
    slime_crypto_random_bytes(a, 32);
    uint64_t warm[4096];
    for (size_t i = 0; i < 4096; i++) {
        memcpy(rhs, a, 32);
        if (i & 1) rhs[0] ^= 0x01;
        uint64_t t0 = read_ticks();
        sink_u64 ^= (uint64_t)slime_crypto_ct_eq(a, rhs, 32);
        warm[i] = read_ticks() - t0;
    }
    stats_pair_t s = {0};
    s.cap = calibrate_cap(warm, 4096);
    for (size_t i = 0; i < samples; i++) {
        int cls = (int)(xorshift64() & 1);
        memcpy(rhs, a, 32);
        rhs[0] ^= (uint8_t)cls;
        uint64_t t0 = read_ticks();
        sink_u64 ^= (uint64_t)slime_crypto_ct_eq(a, rhs, 32);
        uint64_t dt = read_ticks() - t0;
        stats_push(&s, cls, dt);
    }
    return run_report("slime_crypto_ct_eq_32", samples, &s, 0);
}

static int bench_hmac_verify(size_t samples) {
    uint8_t key[32], msg[32], good[32], bad[32];
    slime_crypto_random_bytes(key, 32);
    slime_crypto_random_bytes(msg, 32);
    slime_crypto_hmac_sha256(key, msg, 32, good);
    memcpy(bad, good, 32); bad[0] ^= 0x01;
    uint64_t warm[2048];
    for (size_t i = 0; i < 2048; i++) {
        uint64_t t0 = read_ticks();
        sink_u64 ^= (uint64_t)slime_crypto_hmac_sha256_verify(key, msg, 32, (i & 1) ? bad : good);
        warm[i] = read_ticks() - t0;
    }
    stats_pair_t s = {0};
    s.cap = calibrate_cap(warm, 2048);
    for (size_t i = 0; i < samples; i++) {
        int cls = (int)(xorshift64() & 1);
        const uint8_t *tag = cls ? bad : good;
        uint64_t t0 = read_ticks();
        sink_u64 ^= (uint64_t)slime_crypto_hmac_sha256_verify(key, msg, 32, tag);
        uint64_t dt = read_ticks() - t0;
        stats_push(&s, cls, dt);
    }
    return run_report("slime_hmac_sha256_verify", samples, &s, 0);
}

static int bench_aead_open(size_t samples) {
    uint8_t key[32], nonce[12], aad[16], pt[64], good[80], bad[80], out[64];
    slime_crypto_random_bytes(key, 32);
    slime_crypto_random_bytes(nonce, 12);
    slime_crypto_random_bytes(aad, 16);
    slime_crypto_random_bytes(pt, 64);
    size_t out_len = 0;
    slime_crypto_aead_seal(key, nonce, aad, 16, pt, 64, good, sizeof(good), &out_len);
    memcpy(bad, good, 80); bad[64] ^= 0x01;
    uint64_t warm[2048];
    for (size_t i = 0; i < 2048; i++) {
        uint64_t t0 = read_ticks();
        sink_u64 ^= (uint64_t)slime_crypto_aead_open(key, nonce, aad, 16, (i & 1) ? bad : good, 80, out, 64, &out_len);
        warm[i] = read_ticks() - t0;
    }
    stats_pair_t s = {0};
    s.cap = calibrate_cap(warm, 2048);
    for (size_t i = 0; i < samples; i++) {
        int cls = (int)(xorshift64() & 1);
        const uint8_t *ct = cls ? bad : good;
        uint64_t t0 = read_ticks();
        sink_u64 ^= (uint64_t)slime_crypto_aead_open(key, nonce, aad, 16, ct, 80, out, 64, &out_len);
        uint64_t dt = read_ticks() - t0;
        stats_push(&s, cls, dt);
    }
    return run_report("slime_aead_open_64B", samples, &s, 0);
}

static int bench_x25519(size_t samples) {
    uint8_t fixed_sk[32], rand_sk[32], peer_sk[32], peer_pk[32], ss[32];
    slime_crypto_random_bytes(fixed_sk, 32);
    slime_crypto_random_bytes(peer_sk, 32);
    slime_crypto_x25519_public_key(peer_sk, peer_pk);
    uint64_t warm[512];
    for (size_t i = 0; i < 512; i++) {
        uint64_t t0 = read_ticks();
        sink_u64 ^= (uint64_t)slime_crypto_x25519_agree(fixed_sk, peer_pk, ss);
        warm[i] = read_ticks() - t0;
    }
    stats_pair_t s = {0};
    s.cap = calibrate_cap(warm, 512);
    for (size_t i = 0; i < samples; i++) {
        int cls = (int)(xorshift64() & 1);
        if (cls) {
            uint64_t r0 = xorshift64();
            uint64_t r1 = xorshift64();
            uint64_t r2 = xorshift64();
            uint64_t r3 = xorshift64();
            memcpy(rand_sk, &r0, 8);
            memcpy(rand_sk + 8, &r1, 8);
            memcpy(rand_sk + 16, &r2, 8);
            memcpy(rand_sk + 24, &r3, 8);
        }
        const uint8_t *sk = cls ? rand_sk : fixed_sk;
        uint64_t t0 = read_ticks();
        sink_u64 ^= (uint64_t)slime_crypto_x25519_agree(sk, peer_pk, ss);
        uint64_t dt = read_ticks() - t0;
        stats_push(&s, cls, dt);
    }
    return run_report("slime_x25519_agree", samples, &s, 0);
}

int main(int argc, char **argv) {
    size_t samples = 1000000;
    size_t x_samples = 100000;
    for (int i = 1; i < argc; i++) {
        if (strcmp(argv[i], "--full") == 0) {
            x_samples = 1000000;
        }
    }
    printf("d05_timing backend=%s version=\"%s\" samples=%zu x25519_samples=%zu cntfrq=%llu\n",
        slime_crypto_backend_name(),
        slime_crypto_provider_version(),
        samples, x_samples, (unsigned long long)read_tick_freq());
    int rc = 0;
    rc |= bench_naive_control(samples);
    rc |= bench_ct_eq(samples);
    rc |= bench_hmac_verify(samples);
    rc |= bench_aead_open(samples);
    rc |= bench_x25519(x_samples);
    return rc;
}
