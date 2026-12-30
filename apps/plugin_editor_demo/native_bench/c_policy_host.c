/*
 * X10 C11 host harness:
 *   1. Drives the real Slime-compiled `editor_policy` C cartridge (`editor_policy.h`).
 *   2. Verifies FIPS 180-4 SHA-256 of the native plugin file bytes on disk BEFORE
 *      calling `dlopen()`, so untrusted/tampered binaries never execute constructors.
 *   3. Honestly times native plugin calls via a separately compiled shared library
 *      (`native_plugin_lib.c`) using CLOCK_MONOTONIC, reporting pipelined throughput,
 *      serial dependency-chained latency, and empty-loop overhead separately.
 */
#define _POSIX_C_SOURCE 200809L

#include "editor_policy.h"

#include <assert.h>
#include <dlfcn.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

typedef int64_t (*x10_native_fn_t)(int64_t);

typedef struct NativeTrustSlot {
    const char *label;
    char sha256_hex[65];
    x10_native_fn_t fn;
    int verified;
} NativeTrustSlot;

/* Minimal FIPS 180-4 SHA-256 so verification completes BEFORE dlopen(). */
typedef struct Sha256Ctx {
    uint32_t state[8];
    uint64_t bitlen;
    uint8_t buf[64];
    size_t buflen;
} Sha256Ctx;

static const uint32_t SHA256_K[64] = {
    0x428a2f98u,0x71374491u,0xb5c0fbcfu,0xe9b5dba5u,0x3956c25bu,0x59f111f1u,0x923f82a4u,0xab1c5ed5u,
    0xd807aa98u,0x12835b01u,0x243185beu,0x550c7dc3u,0x72be5d74u,0x80deb1feu,0x9bdc06a7u,0xc19bf174u,
    0xe49b69c1u,0xefbe4786u,0x0fc19dc6u,0x240ca1ccu,0x2de92c6fu,0x4a7484aau,0x5cb0a9dcu,0x76f988dau,
    0x983e5152u,0xa831c66du,0xb00327c8u,0xbf597fc7u,0xc6e00bf3u,0xd5a79147u,0x06ca6351u,0x14292967u,
    0x27b70a85u,0x2e1b2138u,0x4d2c6dfcu,0x53380d13u,0x650a7354u,0x766a0abbu,0x81c2c92eu,0x92722c85u,
    0xa2bfe8a1u,0xa81a664bu,0xc24b8b70u,0xc76c51a3u,0xd192e819u,0xd6990624u,0xf40e3585u,0x106aa070u,
    0x19a4c116u,0x1e376c08u,0x2748774cu,0x34b0bcb5u,0x391c0cb3u,0x4ed8aa4au,0x5b9cca4fu,0x682e6ff3u,
    0x748f82eeu,0x78a5636fu,0x84c87814u,0x8cc70208u,0x90befffau,0xa4506cebu,0xbef9a3f7u,0xc67178f2u
};

static inline uint32_t rotr32(uint32_t x, uint32_t n) { return (x >> n) | (x << (32u - n)); }

static void sha256_transform(Sha256Ctx *ctx, const uint8_t block[64]) {
    uint32_t w[64];
    for (size_t i = 0; i < 16; ++i) {
        w[i] = ((uint32_t)block[i * 4] << 24) | ((uint32_t)block[i * 4 + 1] << 16)
             | ((uint32_t)block[i * 4 + 2] << 8) | (uint32_t)block[i * 4 + 3];
    }
    for (size_t i = 16; i < 64; ++i) {
        uint32_t s0 = rotr32(w[i - 15], 7) ^ rotr32(w[i - 15], 18) ^ (w[i - 15] >> 3);
        uint32_t s1 = rotr32(w[i - 2], 17) ^ rotr32(w[i - 2], 19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16] + s0 + w[i - 7] + s1;
    }
    uint32_t a = ctx->state[0], b = ctx->state[1], c = ctx->state[2], d = ctx->state[3];
    uint32_t e = ctx->state[4], f = ctx->state[5], g = ctx->state[6], h = ctx->state[7];
    for (size_t i = 0; i < 64; ++i) {
        uint32_t S1 = rotr32(e, 6) ^ rotr32(e, 11) ^ rotr32(e, 25);
        uint32_t ch = (e & f) ^ ((~e) & g);
        uint32_t t1 = h + S1 + ch + SHA256_K[i] + w[i];
        uint32_t S0 = rotr32(a, 2) ^ rotr32(a, 13) ^ rotr32(a, 22);
        uint32_t maj = (a & b) ^ (a & c) ^ (b & c);
        uint32_t t2 = S0 + maj;
        h = g; g = f; f = e; e = d + t1;
        d = c; c = b; b = a; a = t1 + t2;
    }
    ctx->state[0] += a; ctx->state[1] += b; ctx->state[2] += c; ctx->state[3] += d;
    ctx->state[4] += e; ctx->state[5] += f; ctx->state[6] += g; ctx->state[7] += h;
}

static int sha256_file_hex(const char *path, char out_hex[65]) {
    FILE *fp = fopen(path, "rb");
    if (!fp) return -1;
    Sha256Ctx ctx = {
        { 0x6a09e667u,0xbb67ae85u,0x3c6ef372u,0xa54ff53au,0x510e527fu,0x9b05688cu,0x1f83d9abu,0x5be0cd19u },
        0, {0}, 0
    };
    uint8_t chunk[4096];
    size_t n;
    while ((n = fread(chunk, 1, sizeof(chunk), fp)) > 0) {
        ctx.bitlen += (uint64_t)n * 8ULL;
        for (size_t i = 0; i < n; ++i) {
            ctx.buf[ctx.buflen++] = chunk[i];
            if (ctx.buflen == 64) {
                sha256_transform(&ctx, ctx.buf);
                ctx.buflen = 0;
            }
        }
    }
    int ferr = ferror(fp);
    fclose(fp);
    if (ferr) return -1;
    ctx.buf[ctx.buflen++] = 0x80;
    if (ctx.buflen > 56) {
        while (ctx.buflen < 64) ctx.buf[ctx.buflen++] = 0;
        sha256_transform(&ctx, ctx.buf);
        ctx.buflen = 0;
    }
    while (ctx.buflen < 56) ctx.buf[ctx.buflen++] = 0;
    for (int i = 7; i >= 0; --i) ctx.buf[ctx.buflen++] = (uint8_t)(ctx.bitlen >> (i * 8));
    sha256_transform(&ctx, ctx.buf);
    static const char HEX[] = "0123456789abcdef";
    for (size_t i = 0; i < 8; ++i) {
        for (int j = 3; j >= 0; --j) {
            uint8_t byte = (uint8_t)(ctx.state[i] >> (j * 8));
            out_hex[i * 8 + (3 - j) * 2] = HEX[byte >> 4];
            out_hex[i * 8 + (3 - j) * 2 + 1] = HEX[byte & 0x0f];
        }
    }
    out_hex[64] = '\0';
    return 0;
}

static int hex64_eq(const char *a, const char *b) {
    if (!a || !b) return 0;
    size_t i = 0;
    while (a[i] && b[i] && i < 64) {
        char ca = a[i], cb = b[i];
        if (ca >= 'A' && ca <= 'F') ca = (char)(ca - 'A' + 'a');
        if (cb >= 'A' && cb <= 'F') cb = (char)(cb - 'A' + 'a');
        if (!((ca >= '0' && ca <= '9') || (ca >= 'a' && ca <= 'f')) || ca != cb) return 0;
        i++;
    }
    return i == 64 && a[i] == '\0' && b[i] == '\0';
}

static int verify_and_open_native(
    NativeTrustSlot *slot,
    const char *path,
    const char *symbol,
    const char *label,
    const char *expected_sha,
    int explicit_trust,
    void **out_dl
) {
    if (!slot || !explicit_trust || !label || !*label || !path || !symbol || !out_dl) return -1;
    char actual_sha[65];
    if (sha256_file_hex(path, actual_sha) != 0) return -3;
    /* Verify artifact file digest strictly BEFORE dlopen() runs any constructor. */
    if (!hex64_eq(expected_sha, actual_sha)) return -2;
    void *dl = dlopen(path, RTLD_NOW | RTLD_LOCAL);
    if (!dl) return -4;
    x10_native_fn_t fn = (x10_native_fn_t)dlsym(dl, symbol);
    if (!fn) {
        dlclose(dl);
        return -5;
    }
    slot->label = label;
    memcpy(slot->sha256_hex, actual_sha, 65);
    slot->fn = fn;
    slot->verified = 1;
    *out_dl = dl;
    return 0;
}

static uint64_t now_ns(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}

int main(int argc, char **argv) {
    if (argc != 3) {
        fprintf(stderr, "usage: %s <native_plugin_lib.{dylib,so}> <expected_sha256_hex>\n", argv[0]);
        return 2;
    }
    const char *lib_path = argv[1];
    const char *expected_sha = argv[2];

    const char *sample = "fn a() {\n\tlet x = (1 + 2 \n}\n";
    SlimeResult_PolicyReport_PolicyError r1 = evaluate_policy(
        (SlimeSlice_U8){ (const uint8_t *)sample, strlen(sample) }, 10u);
    assert(r1.is_ok);
    assert(r1.payload.ok.lines == 3u);
    assert(r1.payload.ok.trailing_ws == 1u);
    assert(r1.payload.ok.over_limit == 1u);
    assert(r1.payload.ok.bad_tabs == 1u);
    assert(r1.payload.ok.balance_err == 1u);
    assert(r1.payload.ok.score == 47u);

    const char *clean = "hello";
    SlimeResult_PolicyReport_PolicyError r2 = evaluate_policy(
        (SlimeSlice_U8){ (const uint8_t *)clean, strlen(clean) }, 80u);
    assert(r2.is_ok && r2.payload.ok.lines == 1u && r2.payload.ok.score == 10u);
    uint32_t csum = policy_checksum((SlimeSlice_U8){ (const uint8_t *)clean, strlen(clean) });
    assert(csum == 0x4f9f2cabu);

    SlimeResult_PolicyReport_PolicyError r_empty = evaluate_policy((SlimeSlice_U8){ NULL, 0u }, 10u);
    assert(!r_empty.is_ok && r_empty.payload.err == PolicyError_EmptyInput);
    SlimeResult_PolicyReport_PolicyError r_lim = evaluate_policy(
        (SlimeSlice_U8){ (const uint8_t *)clean, strlen(clean) }, 0u);
    assert(!r_lim.is_ok && r_lim.payload.err == PolicyError_LimitTooSmall);

    NativeTrustSlot slot;
    memset(&slot, 0, sizeof(slot));
    void *dl = NULL;
    const char *wrong_sha = "0000000000000000000000000000000000000000000000000000000000000000";
    /* Must refuse untrusted and mismatched SHA-256 without invoking dlopen(). */
    assert(verify_and_open_native(&slot, lib_path, "x10_native_policy_score", "local-signed", expected_sha, 0, &dl) == -1);
    assert(dl == NULL);
    assert(verify_and_open_native(&slot, lib_path, "x10_native_policy_score", "local-signed", wrong_sha, 1, &dl) == -2);
    assert(dl == NULL);
    assert(verify_and_open_native(&slot, lib_path, "x10_native_policy_score", "local-signed", expected_sha, 1, &dl) == 0);
    assert(slot.verified == 1 && dl != NULL && slot.fn(10) == 37);

    const uint64_t iters = 20000000ULL;
    volatile int64_t sink = 0;

    int64_t warm = 0;
    for (uint64_t i = 0; i < 100000ULL; ++i) warm += slot.fn((int64_t)i);
    sink = warm;

    uint64_t t_empty0 = now_ns();
    int64_t eacc = 0;
    for (uint64_t i = 0; i < iters; ++i) {
        eacc += (int64_t)i;
        __asm__ volatile("" : "+r"(eacc));
    }
    uint64_t t_empty1 = now_ns();
    sink = eacc;

    /* Pipelined throughput loop (independent index arg). */
    uint64_t t_pipe0 = now_ns();
    int64_t pacc = 0;
    for (uint64_t i = 0; i < iters; ++i) {
        pacc += slot.fn((int64_t)i);
        __asm__ volatile("" : "+r"(pacc));
    }
    uint64_t t_pipe1 = now_ns();
    sink = pacc;

    /* Serial dependency-chained latency loop (each call depends on prior return). */
    uint64_t t_ser0 = now_ns();
    int64_t x = 1;
    for (uint64_t i = 0; i < iters; ++i) {
        x = slot.fn(x);
        __asm__ volatile("" : "+r"(x));
    }
    uint64_t t_ser1 = now_ns();
    sink = x;

    double empty_ns = (double)(t_empty1 - t_empty0) / (double)iters;
    double pipe_ns = (double)(t_pipe1 - t_pipe0) / (double)iters;
    double serial_ns = (double)(t_ser1 - t_ser0) / (double)iters;

    printf("{\"host\":\"c\",\"sample\":{\"score\":%u,\"lines\":%u,\"trailing_ws\":%u,\"over_limit\":%u,\"bad_tabs\":%u,\"balance_err\":%u},\"clean_score\":%u,\"clean_checksum\":\"0x%08x\",\"empty_err\":true,\"limit_err\":true,\"native_call_raw_ns\":%.3f,\"native_call_serial_ns\":%.3f,\"empty_loop_ns\":%.3f,\"native_call_delta_ns\":%.3f,\"iters\":%llu,\"sink\":%lld}\n",
        r1.payload.ok.score,
        r1.payload.ok.lines,
        r1.payload.ok.trailing_ws,
        r1.payload.ok.over_limit,
        r1.payload.ok.bad_tabs,
        r1.payload.ok.balance_err,
        r2.payload.ok.score,
        csum,
        pipe_ns,
        serial_ns,
        empty_ns,
        pipe_ns - empty_ns,
        (unsigned long long)iters,
        (long long)sink
    );

    dlclose(dl);
    return 0;
}
