/* Phase-separated C11 timing harness for Slime v0.3 Frozen Contracts (`v0.3-contract-1`).
 * Compiled once per workload with -DV03_W2 | -DV03_W3 | -DV03_W4.
 *
 * Uses `clock_gettime(CLOCK_MONOTONIC)` + `getrusage(RUSAGE_SELF)` (`peak_rss_kb`).
 * Output (K lines for --repeat K): "<checksum_i64> <elapsed_ns_u64> <peak_rss_kb_u64>\n"
 */
#define _POSIX_C_SOURCE 200809L
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>
#include <time.h>

typedef struct { uint64_t words[9]; } SlimeTable72;
typedef struct { SlimeTable72 t0; } SlimeW3World;
typedef struct { SlimeTable72 t0; SlimeTable72 t1; } SlimeW2World;
typedef struct { SlimeTable72 t0; } SlimeW4Batch;

#if defined(V03_W3)
extern void w3_init_into(SlimeW3World *w, uint32_t n, uint32_t seed);
extern void w3_reset_in_place(SlimeW3World *w, uint32_t seed);
extern void w3_update(SlimeW3World *w, uint32_t ticks);
extern int32_t w3_checksum(SlimeW3World *w);
extern int32_t w3_combined(uint32_t n, uint32_t ticks, uint32_t seed);

extern void *rust_w3_aos_new(uint32_t n, uint32_t seed);
extern void rust_w3_aos_reset(void *w, uint32_t seed);
extern void rust_w3_aos_update(void *w, uint32_t ticks);
extern int32_t rust_w3_aos_checksum(const void *w);
extern void rust_w3_aos_free(void *w);

extern void *rust_w3_vec_soa_new(uint32_t n, uint32_t seed);
extern void rust_w3_vec_soa_reset(void *w, uint32_t seed);
extern void rust_w3_vec_soa_update(void *w, uint32_t ticks);
extern int32_t rust_w3_vec_soa_checksum(const void *w);
extern void rust_w3_vec_soa_free(void *w);

extern void *rust_w3_scalar_soa_new(uint32_t n, uint32_t seed);
extern void rust_w3_scalar_soa_reset(void *w, uint32_t seed);
extern void rust_w3_scalar_soa_update(void *w, uint32_t ticks);
extern int32_t rust_w3_scalar_soa_checksum(const void *w);
extern void rust_w3_scalar_soa_free(void *w);

extern void *rust_w3_id_soa_new(uint32_t n, uint32_t seed);
extern void rust_w3_id_soa_reset(void *w, uint32_t seed);
extern void rust_w3_id_soa_update(void *w, uint32_t ticks);
extern int32_t rust_w3_id_soa_checksum(const void *w);
extern void rust_w3_id_soa_free(void *w);
#elif defined(V03_W2)
extern void w2_init_into(SlimeW2World *w, uint32_t n, uint32_t pct, uint32_t pat, uint32_t seed);
extern void w2_init_plain_into(SlimeW2World *w, uint32_t n, uint32_t pct, uint32_t pat, uint32_t seed);
extern void w2_filter_only(SlimeW2World *w);
extern int32_t w2_checksum_plain(SlimeW2World *w);
extern int32_t w2_checksum_handles(SlimeW2World *w);
extern int32_t w2_combined(uint32_t n, uint32_t pct, uint32_t pat, uint32_t seed);

extern void *rust_w2_aos_new(uint32_t n, uint32_t pct, uint32_t pat, uint32_t seed);
extern void rust_w2_aos_filter(void *w);
extern int32_t rust_w2_aos_checksum(const void *w);
extern void rust_w2_aos_free(void *w);

extern void *rust_w2_scalar_soa_new(uint32_t n, uint32_t pct, uint32_t pat, uint32_t seed);
extern void rust_w2_scalar_soa_filter(void *w);
extern int32_t rust_w2_scalar_soa_checksum(const void *w);
extern void rust_w2_scalar_soa_free(void *w);

extern void *rust_w2_handle_soa_new(uint32_t n, uint32_t pct, uint32_t pat, uint32_t seed, uint32_t record_probes);
extern void rust_w2_handle_soa_filter(void *w);
extern int32_t rust_w2_handle_soa_checksum_plain(const void *w);
extern int32_t rust_w2_handle_soa_checksum_handles(const void *w);
extern void rust_w2_handle_soa_free(void *w);
#elif defined(V03_W4)
extern void w4_generate_into(SlimeW4Batch *b, uint32_t n, uint32_t skewed, uint32_t seed);
extern int64_t w4_decide_only(SlimeW4Batch *b);
extern int64_t w4_combined_legacy(uint32_t n, uint32_t seed);

extern void *rust_w4_generate(uint32_t n, uint32_t skewed, uint32_t seed);
extern int64_t rust_w4_decide_only(const void *b);
extern void rust_w4_free(void *b);
extern int64_t rust_w4_combined_legacy(uint32_t n, uint32_t seed);
#else
#error "define one of V03_W2, V03_W3, V03_W4"
#endif

static uint64_t now_ns(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}

static uint64_t peak_rss_kb(void) {
    struct rusage ru;
    if (getrusage(RUSAGE_SELF, &ru) != 0) return 0;
    return ru.ru_maxrss > 0 ? (uint64_t)ru.ru_maxrss : 0;
}

int main(int argc, char **argv) {
    int argi = 1;
    uint32_t repeat = 1;
    if (argi + 1 < argc && strcmp(argv[argi], "--repeat") == 0) {
        unsigned long rep = strtoul(argv[argi + 1], NULL, 10);
        if (rep == 0 || rep > 10000) {
            fprintf(stderr, "invalid --repeat\n");
            return 2;
        }
        repeat = (uint32_t)rep;
        argi += 2;
    }
    if (argc - argi < 4) {
        fprintf(stderr, "usage: %s [--repeat K] <phase> <variant> <a0> <a1> [a2] [a3]\n", argv[0]);
        return 2;
    }
    const char *phase = argv[argi];
    const char *var = argv[argi + 1];
    uint32_t a0 = (uint32_t)strtoul(argv[argi + 2], NULL, 10);
    uint32_t a1 = (uint32_t)strtoul(argv[argi + 3], NULL, 10);
    uint32_t a2 = (argc - argi >= 5) ? (uint32_t)strtoul(argv[argi + 4], NULL, 10) : 0;
    uint32_t a3 = (argc - argi >= 6) ? (uint32_t)strtoul(argv[argi + 5], NULL, 10) : 0;

#if defined(V03_W3)
    (void)a3;
    uint32_t n = a0, ticks = a1, seed = a2;
    if (strcmp(phase, "combined_full") == 0 || strcmp(phase, "combined") == 0) {
        for (uint32_t k = 0; k < repeat; k++) {
            uint64_t t0 = now_ns();
            int32_t chk = 0;
            if (strcmp(var, "slime_soa") == 0) {
                chk = w3_combined(n, ticks, seed);
            } else if (strcmp(var, "rust_aos") == 0) {
                void *w = rust_w3_aos_new(n, seed);
                rust_w3_aos_update(w, ticks);
                chk = rust_w3_aos_checksum(w);
                rust_w3_aos_free(w);
            } else if (strcmp(var, "rust_vec_soa") == 0) {
                void *w = rust_w3_vec_soa_new(n, seed);
                rust_w3_vec_soa_update(w, ticks);
                chk = rust_w3_vec_soa_checksum(w);
                rust_w3_vec_soa_free(w);
            } else if (strcmp(var, "rust_scalar_soa") == 0) {
                void *w = rust_w3_scalar_soa_new(n, seed);
                rust_w3_scalar_soa_update(w, ticks);
                chk = rust_w3_scalar_soa_checksum(w);
                rust_w3_scalar_soa_free(w);
            } else if (strcmp(var, "rust_id_soa") == 0) {
                void *w = rust_w3_id_soa_new(n, seed);
                rust_w3_id_soa_update(w, ticks);
                chk = rust_w3_id_soa_checksum(w);
                rust_w3_id_soa_free(w);
            } else {
                fprintf(stderr, "unknown w3 variant %s\n", var);
                return 2;
            }
            uint64_t t1 = now_ns();
            printf("%lld %llu %llu\n", (long long)chk, (unsigned long long)(t1 - t0), (unsigned long long)peak_rss_kb());
        }
        return 0;
    }

    if (strcmp(phase, "update_only") == 0 || strcmp(phase, "checksum_only") == 0) {
        int is_update = (strcmp(phase, "update_only") == 0);
        if (strcmp(var, "slime_soa") == 0) {
            SlimeW3World w; memset(&w, 0, sizeof(w));
            w3_init_into(&w, n, seed);
            if (!is_update) w3_update(&w, ticks);
            for (uint32_t k = 0; k < repeat; k++) {
                if (is_update) {
                    if (k > 0) w3_reset_in_place(&w, seed);
                    uint64_t t0 = now_ns();
                    w3_update(&w, ticks);
                    uint64_t t1 = now_ns();
                    int32_t chk = w3_checksum(&w);
                    printf("%lld %llu %llu\n", (long long)chk, (unsigned long long)(t1 - t0), (unsigned long long)peak_rss_kb());
                } else {
                    uint64_t t0 = now_ns();
                    int32_t chk = w3_checksum(&w);
                    uint64_t t1 = now_ns();
                    printf("%lld %llu %llu\n", (long long)chk, (unsigned long long)(t1 - t0), (unsigned long long)peak_rss_kb());
                }
            }
        } else if (strcmp(var, "rust_aos") == 0) {
            void *w = rust_w3_aos_new(n, seed);
            if (!is_update) rust_w3_aos_update(w, ticks);
            for (uint32_t k = 0; k < repeat; k++) {
                if (is_update) {
                    if (k > 0) rust_w3_aos_reset(w, seed);
                    uint64_t t0 = now_ns();
                    rust_w3_aos_update(w, ticks);
                    uint64_t t1 = now_ns();
                    int32_t chk = rust_w3_aos_checksum(w);
                    printf("%lld %llu %llu\n", (long long)chk, (unsigned long long)(t1 - t0), (unsigned long long)peak_rss_kb());
                } else {
                    uint64_t t0 = now_ns();
                    int32_t chk = rust_w3_aos_checksum(w);
                    uint64_t t1 = now_ns();
                    printf("%lld %llu %llu\n", (long long)chk, (unsigned long long)(t1 - t0), (unsigned long long)peak_rss_kb());
                }
            }
            rust_w3_aos_free(w);
        } else if (strcmp(var, "rust_vec_soa") == 0) {
            void *w = rust_w3_vec_soa_new(n, seed);
            if (!is_update) rust_w3_vec_soa_update(w, ticks);
            for (uint32_t k = 0; k < repeat; k++) {
                if (is_update) {
                    if (k > 0) rust_w3_vec_soa_reset(w, seed);
                    uint64_t t0 = now_ns();
                    rust_w3_vec_soa_update(w, ticks);
                    uint64_t t1 = now_ns();
                    int32_t chk = rust_w3_vec_soa_checksum(w);
                    printf("%lld %llu %llu\n", (long long)chk, (unsigned long long)(t1 - t0), (unsigned long long)peak_rss_kb());
                } else {
                    uint64_t t0 = now_ns();
                    int32_t chk = rust_w3_vec_soa_checksum(w);
                    uint64_t t1 = now_ns();
                    printf("%lld %llu %llu\n", (long long)chk, (unsigned long long)(t1 - t0), (unsigned long long)peak_rss_kb());
                }
            }
            rust_w3_vec_soa_free(w);
        } else if (strcmp(var, "rust_scalar_soa") == 0) {
            void *w = rust_w3_scalar_soa_new(n, seed);
            if (!is_update) rust_w3_scalar_soa_update(w, ticks);
            for (uint32_t k = 0; k < repeat; k++) {
                if (is_update) {
                    if (k > 0) rust_w3_scalar_soa_reset(w, seed);
                    uint64_t t0 = now_ns();
                    rust_w3_scalar_soa_update(w, ticks);
                    uint64_t t1 = now_ns();
                    int32_t chk = rust_w3_scalar_soa_checksum(w);
                    printf("%lld %llu %llu\n", (long long)chk, (unsigned long long)(t1 - t0), (unsigned long long)peak_rss_kb());
                } else {
                    uint64_t t0 = now_ns();
                    int32_t chk = rust_w3_scalar_soa_checksum(w);
                    uint64_t t1 = now_ns();
                    printf("%lld %llu %llu\n", (long long)chk, (unsigned long long)(t1 - t0), (unsigned long long)peak_rss_kb());
                }
            }
            rust_w3_scalar_soa_free(w);
        } else if (strcmp(var, "rust_id_soa") == 0) {
            void *w = rust_w3_id_soa_new(n, seed);
            if (!is_update) rust_w3_id_soa_update(w, ticks);
            for (uint32_t k = 0; k < repeat; k++) {
                if (is_update) {
                    if (k > 0) rust_w3_id_soa_reset(w, seed);
                    uint64_t t0 = now_ns();
                    rust_w3_id_soa_update(w, ticks);
                    uint64_t t1 = now_ns();
                    int32_t chk = rust_w3_id_soa_checksum(w);
                    printf("%lld %llu %llu\n", (long long)chk, (unsigned long long)(t1 - t0), (unsigned long long)peak_rss_kb());
                } else {
                    uint64_t t0 = now_ns();
                    int32_t chk = rust_w3_id_soa_checksum(w);
                    uint64_t t1 = now_ns();
                    printf("%lld %llu %llu\n", (long long)chk, (unsigned long long)(t1 - t0), (unsigned long long)peak_rss_kb());
                }
            }
            rust_w3_id_soa_free(w);
        } else {
            fprintf(stderr, "unknown w3 variant %s\n", var);
            return 2;
        }
        return 0;
    }

    if (strcmp(phase, "construction_only") == 0) {
        if (strcmp(var, "slime_soa") == 0) {
            SlimeW3World w; memset(&w, 0, sizeof(w));
            uint64_t t0 = now_ns();
            w3_init_into(&w, n, seed);
            uint64_t t1 = now_ns();
            int32_t chk = w3_checksum(&w);
            printf("%lld %llu %llu\n", (long long)chk, (unsigned long long)(t1 - t0), (unsigned long long)peak_rss_kb());
        } else if (strcmp(var, "rust_aos") == 0) {
            uint64_t t0 = now_ns();
            void *w = rust_w3_aos_new(n, seed);
            uint64_t t1 = now_ns();
            int32_t chk = rust_w3_aos_checksum(w);
            rust_w3_aos_free(w);
            printf("%lld %llu %llu\n", (long long)chk, (unsigned long long)(t1 - t0), (unsigned long long)peak_rss_kb());
        } else if (strcmp(var, "rust_vec_soa") == 0) {
            uint64_t t0 = now_ns();
            void *w = rust_w3_vec_soa_new(n, seed);
            uint64_t t1 = now_ns();
            int32_t chk = rust_w3_vec_soa_checksum(w);
            rust_w3_vec_soa_free(w);
            printf("%lld %llu %llu\n", (long long)chk, (unsigned long long)(t1 - t0), (unsigned long long)peak_rss_kb());
        } else if (strcmp(var, "rust_scalar_soa") == 0) {
            uint64_t t0 = now_ns();
            void *w = rust_w3_scalar_soa_new(n, seed);
            uint64_t t1 = now_ns();
            int32_t chk = rust_w3_scalar_soa_checksum(w);
            rust_w3_scalar_soa_free(w);
            printf("%lld %llu %llu\n", (long long)chk, (unsigned long long)(t1 - t0), (unsigned long long)peak_rss_kb());
        } else if (strcmp(var, "rust_id_soa") == 0) {
            uint64_t t0 = now_ns();
            void *w = rust_w3_id_soa_new(n, seed);
            uint64_t t1 = now_ns();
            int32_t chk = rust_w3_id_soa_checksum(w);
            rust_w3_id_soa_free(w);
            printf("%lld %llu %llu\n", (long long)chk, (unsigned long long)(t1 - t0), (unsigned long long)peak_rss_kb());
        } else {
            fprintf(stderr, "unknown w3 variant %s\n", var);
            return 2;
        }
        return 0;
    }

    fprintf(stderr, "unknown w3 phase %s\n", phase);
    return 2;

#elif defined(V03_W2)
    uint32_t n = a0, pct = a1, pat = a2, seed = a3;
    if (strcmp(phase, "combined") == 0) {
        for (uint32_t k = 0; k < repeat; k++) {
            uint64_t t0 = now_ns();
            int32_t chk = 0;
            if (strcmp(var, "slime_soa") == 0) {
                chk = w2_combined(n, pct, pat, seed);
            } else if (strcmp(var, "rust_aos") == 0) {
                void *w = rust_w2_aos_new(n, pct, pat, seed);
                rust_w2_aos_filter(w);
                chk = rust_w2_aos_checksum(w);
                rust_w2_aos_free(w);
            } else if (strcmp(var, "rust_scalar_soa") == 0) {
                void *w = rust_w2_scalar_soa_new(n, pct, pat, seed);
                rust_w2_scalar_soa_filter(w);
                chk = rust_w2_scalar_soa_checksum(w);
                rust_w2_scalar_soa_free(w);
            } else if (strcmp(var, "rust_handle_soa") == 0) {
                void *w = rust_w2_handle_soa_new(n, pct, pat, seed, 0);
                rust_w2_handle_soa_filter(w);
                chk = rust_w2_handle_soa_checksum_plain(w);
                rust_w2_handle_soa_free(w);
            } else {
                fprintf(stderr, "unknown w2 variant %s\n", var);
                return 2;
            }
            uint64_t t1 = now_ns();
            printf("%lld %llu %llu\n", (long long)chk, (unsigned long long)(t1 - t0), (unsigned long long)peak_rss_kb());
        }
        return 0;
    }

    if (strcmp(phase, "predicate_and_compact") == 0 || strcmp(phase, "verify_handles") == 0) {
        int check_handles = (strcmp(phase, "verify_handles") == 0);
        if (strcmp(var, "slime_soa") == 0) {
            SlimeW2World w; memset(&w, 0, sizeof(w));
            if (check_handles) w2_init_into(&w, n, pct, pat, seed);
            else w2_init_plain_into(&w, n, pct, pat, seed);
            uint64_t t0 = now_ns();
            w2_filter_only(&w);
            uint64_t t1 = now_ns();
            int32_t chk = check_handles ? w2_checksum_handles(&w) : w2_checksum_plain(&w);
            printf("%lld %llu %llu\n", (long long)chk, (unsigned long long)(t1 - t0), (unsigned long long)peak_rss_kb());
        } else if (strcmp(var, "rust_aos") == 0 && !check_handles) {
            void *w = rust_w2_aos_new(n, pct, pat, seed);
            uint64_t t0 = now_ns();
            rust_w2_aos_filter(w);
            uint64_t t1 = now_ns();
            int32_t chk = rust_w2_aos_checksum(w);
            rust_w2_aos_free(w);
            printf("%lld %llu %llu\n", (long long)chk, (unsigned long long)(t1 - t0), (unsigned long long)peak_rss_kb());
        } else if (strcmp(var, "rust_scalar_soa") == 0 && !check_handles) {
            void *w = rust_w2_scalar_soa_new(n, pct, pat, seed);
            uint64_t t0 = now_ns();
            rust_w2_scalar_soa_filter(w);
            uint64_t t1 = now_ns();
            int32_t chk = rust_w2_scalar_soa_checksum(w);
            rust_w2_scalar_soa_free(w);
            printf("%lld %llu %llu\n", (long long)chk, (unsigned long long)(t1 - t0), (unsigned long long)peak_rss_kb());
        } else if (strcmp(var, "rust_handle_soa") == 0) {
            void *w = rust_w2_handle_soa_new(n, pct, pat, seed, check_handles ? 1 : 0);
            uint64_t t0 = now_ns();
            rust_w2_handle_soa_filter(w);
            uint64_t t1 = now_ns();
            int32_t chk = check_handles
                ? rust_w2_handle_soa_checksum_handles(w)
                : rust_w2_handle_soa_checksum_plain(w);
            rust_w2_handle_soa_free(w);
            printf("%lld %llu %llu\n", (long long)chk, (unsigned long long)(t1 - t0), (unsigned long long)peak_rss_kb());
        } else {
            fprintf(stderr, "unsupported w2 phase/variant %s/%s\n", phase, var);
            return 2;
        }
        return 0;
    }

    if (strcmp(phase, "setup") == 0) {
        if (strcmp(var, "slime_soa") == 0) {
            SlimeW2World w; memset(&w, 0, sizeof(w));
            uint64_t t0 = now_ns();
            w2_init_plain_into(&w, n, pct, pat, seed);
            uint64_t t1 = now_ns();
            int32_t chk = w2_checksum_plain(&w);
            printf("%lld %llu %llu\n", (long long)chk, (unsigned long long)(t1 - t0), (unsigned long long)peak_rss_kb());
        } else if (strcmp(var, "rust_aos") == 0) {
            uint64_t t0 = now_ns();
            void *w = rust_w2_aos_new(n, pct, pat, seed);
            uint64_t t1 = now_ns();
            int32_t chk = rust_w2_aos_checksum(w);
            rust_w2_aos_free(w);
            printf("%lld %llu %llu\n", (long long)chk, (unsigned long long)(t1 - t0), (unsigned long long)peak_rss_kb());
        } else if (strcmp(var, "rust_scalar_soa") == 0) {
            uint64_t t0 = now_ns();
            void *w = rust_w2_scalar_soa_new(n, pct, pat, seed);
            uint64_t t1 = now_ns();
            int32_t chk = rust_w2_scalar_soa_checksum(w);
            rust_w2_scalar_soa_free(w);
            printf("%lld %llu %llu\n", (long long)chk, (unsigned long long)(t1 - t0), (unsigned long long)peak_rss_kb());
        } else if (strcmp(var, "rust_handle_soa") == 0) {
            uint64_t t0 = now_ns();
            void *w = rust_w2_handle_soa_new(n, pct, pat, seed, 0);
            uint64_t t1 = now_ns();
            int32_t chk = rust_w2_handle_soa_checksum_plain(w);
            rust_w2_handle_soa_free(w);
            printf("%lld %llu %llu\n", (long long)chk, (unsigned long long)(t1 - t0), (unsigned long long)peak_rss_kb());
        } else {
            fprintf(stderr, "unknown w2 variant %s\n", var);
            return 2;
        }
        return 0;
    }

    fprintf(stderr, "unknown w2 phase %s\n", phase);
    return 2;

#elif defined(V03_W4)
    (void)a3;
    uint32_t n = a0, skewed = a1, seed = a2;
    if (strcmp(phase, "decision_kernel_only") == 0) {
        if (strcmp(var, "slime_native") == 0) {
            SlimeW4Batch b; memset(&b, 0, sizeof(b));
            w4_generate_into(&b, n, skewed, seed);
            for (uint32_t k = 0; k < repeat; k++) {
                uint64_t t0 = now_ns();
                int64_t chk = w4_decide_only(&b);
                uint64_t t1 = now_ns();
                printf("%lld %llu %llu\n", (long long)chk, (unsigned long long)(t1 - t0), (unsigned long long)peak_rss_kb());
            }
        } else if (strcmp(var, "rust_native") == 0) {
            void *b = rust_w4_generate(n, skewed, seed);
            for (uint32_t k = 0; k < repeat; k++) {
                uint64_t t0 = now_ns();
                int64_t chk = rust_w4_decide_only(b);
                uint64_t t1 = now_ns();
                printf("%lld %llu %llu\n", (long long)chk, (unsigned long long)(t1 - t0), (unsigned long long)peak_rss_kb());
            }
            rust_w4_free(b);
        } else {
            fprintf(stderr, "unknown w4 variant %s\n", var);
            return 2;
        }
        return 0;
    }

    if (strcmp(phase, "combined_legacy") == 0) {
        for (uint32_t k = 0; k < repeat; k++) {
            uint64_t t0 = now_ns();
            int64_t chk = 0;
            if (strcmp(var, "slime_native") == 0) chk = w4_combined_legacy(n, seed);
            else if (strcmp(var, "rust_native") == 0) chk = rust_w4_combined_legacy(n, seed);
            else { fprintf(stderr, "unknown w4 variant %s\n", var); return 2; }
            uint64_t t1 = now_ns();
            printf("%lld %llu %llu\n", (long long)chk, (unsigned long long)(t1 - t0), (unsigned long long)peak_rss_kb());
        }
        return 0;
    }

    fprintf(stderr, "unknown w4 phase %s\n", phase);
    return 2;
#endif
}
