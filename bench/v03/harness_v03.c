/* Phase-separated C11 timing harness for Slime v0.3 Frozen Contracts (`v0.3-contract-1`).
 * Compiled once per workload with -DV03_W2 | -DV03_W3 | -DV03_W4.
 *
 * Uses `clock_gettime(CLOCK_MONOTONIC)` + `getrusage(RUSAGE_SELF)` (`peak_rss_kb`).
 * Output (K lines for --repeat K): "<checksum_i64> <elapsed_ns_u64> <peak_rss_kb_u64>\n"
 */
#ifdef __APPLE__
#define _DARWIN_C_SOURCE
#endif
#define _POSIX_C_SOURCE 200809L
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>
#include <time.h>

#if defined(V03_W3)
#include "w3_particles.h"
typedef ParticleWorld SlimeW3World;
extern void w3_init_into(SlimeW3World *w, uint32_t n, uint32_t seed);
extern void w3_reset_in_place(SlimeW3World *w, uint32_t seed);
extern void w3_update(SlimeW3World *w, uint32_t ticks);
extern int32_t w3_checksum(SlimeW3World *w);
extern int32_t w3_combined(uint32_t n, uint32_t ticks, uint32_t seed);
extern int32_t rust_w3_aos_combined(uint32_t n, uint32_t ticks, uint32_t seed);
extern int32_t rust_w3_vec_soa_combined(uint32_t n, uint32_t ticks, uint32_t seed);
extern int32_t rust_w3_scalar_soa_combined(uint32_t n, uint32_t ticks, uint32_t seed);
extern int32_t rust_w3_id_soa_combined(uint32_t n, uint32_t ticks, uint32_t seed);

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
#include "w2_stable_filter.h"
typedef FilterWorld SlimeW2World;
extern void w2_init_into(SlimeW2World *w, uint32_t n, uint32_t pct, uint32_t pat, uint32_t seed);
extern void w2_init_plain_into(SlimeW2World *w, uint32_t n, uint32_t pct, uint32_t pat, uint32_t seed);
extern void w2_filter_only(SlimeW2World *w);
extern int32_t w2_checksum_plain(SlimeW2World *w);
extern int32_t w2_checksum_handles(SlimeW2World *w);
extern int32_t w2_combined(uint32_t n, uint32_t pct, uint32_t pat, uint32_t seed);
extern int32_t rust_w2_aos_combined(uint32_t n, uint32_t pct, uint32_t pat, uint32_t seed);
extern int32_t rust_w2_scalar_soa_combined(uint32_t n, uint32_t pct, uint32_t pat, uint32_t seed);
extern int32_t rust_w2_handle_soa_combined(uint32_t n, uint32_t pct, uint32_t pat, uint32_t seed);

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
#include "w4_order_policy.h"
extern W4Parsed rust_w4_parse_and_decide(SlimeSlice_U8 bytes, SlimeSlice_I64 prior);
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
    uint64_t peak = ru.ru_maxrss > 0 ? (uint64_t)ru.ru_maxrss : 0;
#ifdef __APPLE__
    return (peak + 1023) / 1024;
#else
    return peak;
#endif
}

#if defined(V03_W4)
static void *read_fixture(const char *path, size_t *size) {
    FILE *input = fopen(path, "rb");
    if (!input) return NULL;
    void *data = NULL;
    if (fseek(input, 0, SEEK_END) == 0) {
        long bytes = ftell(input);
        if (bytes >= 0 && fseek(input, 0, SEEK_SET) == 0) {
            *size = (size_t)bytes;
            data = malloc(*size ? *size : 1);
            if (data && fread(data, 1, *size, input) != *size) {
                free(data);
                data = NULL;
            }
        }
    }
    fclose(input);
    return data;
}

static void print_tuple(const int64_t *tuple, const uint64_t *error) {
    printf("{\"tuple\":[");
    for (int i = 0; i < 8; i++) printf("%s\"%lld\"", i ? "," : "", (long long)tuple[i]);
    printf("],\"first_error\":[");
    for (int i = 0; i < 5; i++) printf("%s\"%llu\"", i ? "," : "", (unsigned long long)error[i]);
    puts("]}");
}

static int run_parser(const char *variant, const char *csv, const char *snapshot,
                      uint32_t repeat, int verify) {
    W4Parsed (*parse)(SlimeSlice_U8, SlimeSlice_I64);
    if (strcmp(variant, "slime_native") == 0) parse = w4_parse_and_decide;
    else if (strcmp(variant, "rust_native") == 0) parse = rust_w4_parse_and_decide;
    else return 2;

    size_t bytes = 0, prior_bytes = 0;
    uint8_t *data = read_fixture(csv, &bytes);
    int64_t *prior = read_fixture(snapshot, &prior_bytes);
    if (!data || !prior || prior_bytes % sizeof(int64_t)) {
        fprintf(stderr, "unreadable CSV or invalid i64 snapshot\n");
        free(data);
        free(prior);
        return 2;
    }
    SlimeSlice_U8 orders = {data, bytes};
    SlimeSlice_I64 old = {prior, prior_bytes / sizeof(int64_t)};
#if __BYTE_ORDER__ == __ORDER_BIG_ENDIAN__
    for (size_t i = 0; i < old.len; i++) prior[i] = (int64_t)__builtin_bswap64((uint64_t)prior[i]);
#endif
    for (uint32_t k = 0; k < repeat; k++) {
        uint64_t start = now_ns();
        W4Parsed out = parse(orders, old);
        uint64_t elapsed = now_ns() - start;
        int64_t tuple[] = {out.inserted, out.unchanged, out.rejected, out.conflicts,
                           out.parse_errors, out.overflow_flags, out.total_cents, out.legacy_delta_cents};
        uint64_t error[] = {out.record_num, out.byte_start, out.byte_end, out.field, out.kind};
        if (verify) {
            print_tuple(tuple, error);
        } else {
            uint64_t checksum = 0;
            for (int i = 0; i < 8; i++) checksum = checksum * 31 + (uint64_t)tuple[i];
            for (int i = 0; i < 5; i++) checksum = checksum * 31 + error[i];
            printf("%lld %llu %llu\n", (long long)checksum, (unsigned long long)elapsed,
                   (unsigned long long)peak_rss_kb());
        }
    }
    free(data);
    free(prior);
    return 0;
}
#endif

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
#if defined(V03_W4)
    int verify = strcmp(phase, "verify_parse_tuple") == 0;
    if (verify || strcmp(phase, "parse_and_decide") == 0) {
        if (argc - argi != 4) return 2;
        return run_parser(var, argv[argi + 2], argv[argi + 3], repeat, verify);
    }
#endif
    uint32_t a0 = (uint32_t)strtoul(argv[argi + 2], NULL, 10);
    uint32_t a1 = (uint32_t)strtoul(argv[argi + 3], NULL, 10);
    uint32_t a2 = (argc - argi >= 5) ? (uint32_t)strtoul(argv[argi + 4], NULL, 10) : 0;
    uint32_t a3 = (argc - argi >= 6) ? (uint32_t)strtoul(argv[argi + 5], NULL, 10) : 0;

#if defined(V03_W3)
    (void)a3;
    uint32_t n = a0, ticks = a1, seed = a2;
    if (strcmp(phase, "combined_full") == 0 || strcmp(phase, "combined") == 0) {
        int32_t (*combined)(uint32_t, uint32_t, uint32_t) = NULL;
        if (strcmp(var, "slime_soa") == 0) combined = w3_combined;
        else if (strcmp(var, "rust_aos") == 0) combined = rust_w3_aos_combined;
        else if (strcmp(var, "rust_vec_soa") == 0) combined = rust_w3_vec_soa_combined;
        else if (strcmp(var, "rust_scalar_soa") == 0) combined = rust_w3_scalar_soa_combined;
        else if (strcmp(var, "rust_id_soa") == 0) combined = rust_w3_id_soa_combined;
        else { fprintf(stderr, "unknown w3 variant %s\n", var); return 2; }
        for (uint32_t k = 0; k < repeat; k++) {
            uint64_t t0 = now_ns();
            int32_t chk = combined(n, ticks, seed);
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
            slime_particleworld_destroy(&w);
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
            slime_particleworld_destroy(&w);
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
        int32_t (*combined)(uint32_t, uint32_t, uint32_t, uint32_t) = NULL;
        if (strcmp(var, "slime_soa") == 0) combined = w2_combined;
        else if (strcmp(var, "rust_aos") == 0) combined = rust_w2_aos_combined;
        else if (strcmp(var, "rust_scalar_soa") == 0) combined = rust_w2_scalar_soa_combined;
        else if (strcmp(var, "rust_handle_soa") == 0) combined = rust_w2_handle_soa_combined;
        else { fprintf(stderr, "unknown w2 variant %s\n", var); return 2; }
        for (uint32_t k = 0; k < repeat; k++) {
            uint64_t t0 = now_ns();
            int32_t chk = combined(n, pct, pat, seed);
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
            slime_filterworld_destroy(&w);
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
            slime_filterworld_destroy(&w);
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
            OrderBatch b; memset(&b, 0, sizeof(b));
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
        int64_t (*combined)(uint32_t, uint32_t) = NULL;
        if (strcmp(var, "slime_native") == 0) combined = w4_combined_legacy;
        else if (strcmp(var, "rust_native") == 0) combined = rust_w4_combined_legacy;
        else { fprintf(stderr, "unknown w4 variant %s\n", var); return 2; }
        for (uint32_t k = 0; k < repeat; k++) {
            uint64_t t0 = now_ns();
            int64_t chk = combined(n, seed);
            uint64_t t1 = now_ns();
            printf("%lld %llu %llu\n", (long long)chk, (unsigned long long)(t1 - t0), (unsigned long long)peak_rss_kb());
        }
        return 0;
    }

    fprintf(stderr, "unknown w4 phase %s\n", phase);
    return 2;
#endif
}
