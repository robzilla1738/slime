/* Minimal C11 timing harness calling one Slime (-O3) workload and its matched
 * Rust (-C opt-level=3 -C overflow-checks=on) reference through the exact same
 * `CLOCK_MONOTONIC` timer + `getrusage(RUSAGE_SELF)` peak RSS (KiB).
 *
 * Compiled once per workload with -DWL_PARTICLES | -DWL_RETAIN | -DWL_DSP | -DWL_ORDER_POLICY.
 * Usage: harness [--repeat K] <variant> <a0> <a1> [a2]
 * Output (K lines): "<checksum_i64> <elapsed_ns_u64> <peak_rss_kb_u64>\n"
 */
#define _POSIX_C_SOURCE 200809L
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>
#include <time.h>

#if defined(WL_PARTICLES)
extern int32_t bench_particles(uint32_t n, uint32_t ticks, uint32_t seed);
extern int32_t rust_particles_aos(uint32_t n, uint32_t ticks, uint32_t seed);
extern int32_t rust_particles_soa(uint32_t n, uint32_t ticks, uint32_t seed);
#elif defined(WL_RETAIN)
extern int32_t bench_retain_filter(uint32_t n, uint32_t seed);
extern int32_t rust_retain_filter_aos(uint32_t n, uint32_t seed);
extern int32_t rust_retain_filter_soa(uint32_t n, uint32_t seed);
#elif defined(WL_DSP)
extern int32_t bench_dsp(uint32_t frames, uint32_t blocks, float base_hz);
extern int32_t rust_dsp(uint32_t frames, uint32_t blocks, float base_hz);
#elif defined(WL_ORDER_POLICY)
extern int64_t bench_order_policy(uint32_t n, uint32_t seed);
extern int64_t rust_order_policy(uint32_t n, uint32_t seed);
#else
#error "define one of WL_PARTICLES, WL_RETAIN, WL_DSP, WL_ORDER_POLICY"
#endif

static uint64_t now_ns(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}

static uint64_t peak_rss_kb(void) {
    struct rusage ru;
    if (getrusage(RUSAGE_SELF, &ru) != 0) {
        return 0;
    }
    return ru.ru_maxrss > 0 ? (uint64_t)ru.ru_maxrss : 0;
}

int main(int argc, char **argv) {
    int argi = 1;
    uint32_t repeat = 1;
    if (argi + 1 < argc && strcmp(argv[argi], "--repeat") == 0) {
        unsigned long rep = strtoul(argv[argi + 1], NULL, 10);
        if (rep == 0 || rep > 100000) {
            fprintf(stderr, "invalid --repeat count\n");
            return 2;
        }
        repeat = (uint32_t)rep;
        argi += 2;
    }
    if (argc - argi < 3) {
        fprintf(stderr, "usage: %s [--repeat K] <variant> <a0> <a1> [a2]\n", argv[0]);
        return 2;
    }
    const char *var = argv[argi];
    uint32_t a0 = (uint32_t)strtoul(argv[argi + 1], NULL, 10);
    uint32_t a1 = (uint32_t)strtoul(argv[argi + 2], NULL, 10);
    uint32_t a2 = (argc - argi >= 4) ? (uint32_t)strtoul(argv[argi + 3], NULL, 10) : 0;

    for (uint32_t iter = 0; iter < repeat; iter++) {
        volatile int64_t sink = 0;
        uint64_t t0 = 0, t1 = 0;

#if defined(WL_PARTICLES)
        int32_t r = 0;
        t0 = now_ns();
        if (strcmp(var, "slime_soa") == 0) r = bench_particles(a0, a1, a2);
        else if (strcmp(var, "rust_aos") == 0) r = rust_particles_aos(a0, a1, a2);
        else if (strcmp(var, "rust_soa") == 0) r = rust_particles_soa(a0, a1, a2);
        else { fprintf(stderr, "unknown variant %s\n", var); return 2; }
        t1 = now_ns();
        sink = r;
#elif defined(WL_RETAIN)
        (void)a2;
        int32_t r = 0;
        t0 = now_ns();
        if (strcmp(var, "slime_soa") == 0) r = bench_retain_filter(a0, a1);
        else if (strcmp(var, "rust_aos") == 0) r = rust_retain_filter_aos(a0, a1);
        else if (strcmp(var, "rust_soa") == 0) r = rust_retain_filter_soa(a0, a1);
        else { fprintf(stderr, "unknown variant %s\n", var); return 2; }
        t1 = now_ns();
        sink = r;
#elif defined(WL_DSP)
        float hz = (float)a2;
        int32_t r = 0;
        t0 = now_ns();
        if (strcmp(var, "slime_native") == 0) r = bench_dsp(a0, a1, hz);
        else if (strcmp(var, "rust_native") == 0) r = rust_dsp(a0, a1, hz);
        else { fprintf(stderr, "unknown variant %s\n", var); return 2; }
        t1 = now_ns();
        sink = r;
#elif defined(WL_ORDER_POLICY)
        (void)a2;
        int64_t r = 0;
        t0 = now_ns();
        if (strcmp(var, "slime_native") == 0) r = bench_order_policy(a0, a1);
        else if (strcmp(var, "rust_native") == 0) r = rust_order_policy(a0, a1);
        else { fprintf(stderr, "unknown variant %s\n", var); return 2; }
        t1 = now_ns();
        sink = r;
#endif

        printf("%lld %llu %llu\n",
               (long long)sink,
               (unsigned long long)(t1 - t0),
               (unsigned long long)peak_rss_kb());
    }
    return 0;
}
