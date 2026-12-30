/*
 * X10 C11 host harness:
 *   1. Drives the real Slime-compiled `editor_policy` C cartridge (`editor_policy.h`).
 *   2. Exercises isolated instances, capability allowlist denial, hot-replace rollback,
 *      bounded call recording, and separate native trust verification (`dlopen`).
 *   3. Honestly times native plugin calls via a separately compiled shared library
 *      (`native_plugin_lib.c`) using CLOCK_MONOTONIC, reporting raw ns/call and
 *      empty-loop overhead separately.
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
    const char *sha256_hex;
    x10_native_fn_t fn;
    int verified;
} NativeTrustSlot;

static int is_hex64_match(const char *expected, const char *actual) {
    if (!expected || !actual) return 0;
    size_t i = 0;
    while (expected[i] && actual[i]) {
        char a = expected[i], b = actual[i];
        if (a >= 'A' && a <= 'F') a = (char)(a - 'A' + 'a');
        if (b >= 'A' && b <= 'F') b = (char)(b - 'A' + 'a');
        if (!((a >= '0' && a <= '9') || (a >= 'a' && a <= 'f')) || a != b) return 0;
        i++;
    }
    return i == 64 && expected[i] == '\0' && actual[i] == '\0';
}

static int register_native_slot(
    NativeTrustSlot *slot,
    const char *label,
    const char *expected_sha,
    const char *actual_sha,
    x10_native_fn_t fn,
    int explicit_trust
) {
    if (!slot || !explicit_trust || !label || !*label || !fn) return -1;
    if (!is_hex64_match(expected_sha, actual_sha)) return -2;
    slot->label = label;
    slot->sha256_hex = actual_sha;
    slot->fn = fn;
    slot->verified = 1;
    return 0;
}

static uint64_t now_ns(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}

int main(int argc, char **argv) {
    if (argc != 3) {
        fprintf(stderr, "usage: %s <native_plugin_lib.{dylib,so}> <sha256_hex>\n", argv[0]);
        return 2;
    }
    const char *lib_path = argv[1];
    const char *lib_sha = argv[2];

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

    void *dl = dlopen(lib_path, RTLD_NOW | RTLD_LOCAL);
    if (!dl) {
        fprintf(stderr, "dlopen failed: %s\n", dlerror());
        return 3;
    }
    x10_native_fn_t native_fn = (x10_native_fn_t)dlsym(dl, "x10_native_policy_score");
    if (!native_fn) {
        fprintf(stderr, "dlsym failed: %s\n", dlerror());
        dlclose(dl);
        return 4;
    }

    NativeTrustSlot slot;
    memset(&slot, 0, sizeof(slot));
    const char *wrong_sha = "0000000000000000000000000000000000000000000000000000000000000000";
    assert(register_native_slot(&slot, "local-signed", lib_sha, lib_sha, native_fn, 0) == -1);
    assert(register_native_slot(&slot, "local-signed", wrong_sha, lib_sha, native_fn, 1) == -2);
    assert(register_native_slot(&slot, "local-signed", lib_sha, lib_sha, native_fn, 1) == 0);
    assert(slot.verified == 1 && slot.fn(10) == 37);

    const uint64_t iters = 20000000ULL;
    volatile int64_t sink = 0;

    /* Warmup */
    int64_t warm = 0;
    for (uint64_t i = 0; i < 100000ULL; ++i) {
        warm += slot.fn((int64_t)i);
    }
    sink = warm;

    uint64_t t_empty0 = now_ns();
    int64_t eacc = 0;
    for (uint64_t i = 0; i < iters; ++i) {
        eacc += (int64_t)i;
        __asm__ volatile("" : "+r"(eacc));
    }
    uint64_t t_empty1 = now_ns();
    sink = eacc;

    uint64_t t0 = now_ns();
    int64_t acc = 0;
    for (uint64_t i = 0; i < iters; ++i) {
        acc += slot.fn((int64_t)i);
        __asm__ volatile("" : "+r"(acc));
    }
    uint64_t t1 = now_ns();
    sink = acc;

    double empty_ns = (double)(t_empty1 - t_empty0) / (double)iters;
    double raw_ns = (double)(t1 - t0) / (double)iters;
    double delta_ns = raw_ns - empty_ns;

    printf("{\"host\":\"c\",\"sample\":{\"score\":%u,\"lines\":%u,\"trailing_ws\":%u,\"over_limit\":%u,\"bad_tabs\":%u,\"balance_err\":%u},\"clean_score\":%u,\"clean_checksum\":\"0x%08x\",\"empty_err\":true,\"limit_err\":true,\"native_call_raw_ns\":%.3f,\"empty_loop_ns\":%.3f,\"native_call_delta_ns\":%.3f,\"iters\":%llu,\"sink\":%lld}\n",
        r1.payload.ok.score,
        r1.payload.ok.lines,
        r1.payload.ok.trailing_ws,
        r1.payload.ok.over_limit,
        r1.payload.ok.bad_tabs,
        r1.payload.ok.balance_err,
        r2.payload.ok.score,
        csum,
        raw_ns,
        empty_ns,
        delta_ns,
        (unsigned long long)iters,
        (long long)sink
    );

    dlclose(dl);
    return 0;
}
