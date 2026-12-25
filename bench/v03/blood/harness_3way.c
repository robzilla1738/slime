/* Three-way C11 timing & parity harness for Slime v0.4 Ticket 12 (Slime vs Rust vs Blood).
 * Compiled once per workload with -DV04_W2 | -DV04_W3 | -DV04_W4 | -DV04_W6 | -DV04_W10.
 * Leaves existing v0.3 two-way `bench/v03/harness_v03.c` untouched.
 *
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

#if defined(V04_W3)
#include "w3_particles.h"
#include "blood_w3_particles.h"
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
#elif defined(V04_W2)
#include "w2_stable_filter.h"
#include "blood_w2_stable_filter.h"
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
#elif defined(V04_W4)
#include "w4_order_policy.h"
#include "blood_w4_order_policy.h"
_Static_assert(sizeof(W4Parsed) == sizeof(bench_w4_W4Parsed), "W4Parsed size mismatch");
extern W4Parsed rust_w4_parse_and_decide(SlimeSlice_U8 bytes, SlimeSlice_I64 prior);
extern void *rust_w4_generate(uint32_t n, uint32_t skewed, uint32_t seed);
extern int64_t rust_w4_decide_only(const void *b);
extern void rust_w4_free(void *b);
extern int64_t rust_w4_combined_legacy(uint32_t n, uint32_t seed);
#elif defined(V04_W6)
#include "blood_w6_graph_pq.h"
#elif defined(V04_W10)
#include "dsp.h"
#include "blood_w10_dsp.h"
extern int32_t rust_dsp(uint32_t frames, uint32_t blocks, float base_hz);
#else
#error "define one of V04_W2, V04_W3, V04_W4, V04_W6, V04_W10"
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

static void check_blood_trap(const char *label) {
    int32_t code = blood_last_trap_code();
    if (code != 0) {
        fprintf(stderr, "blood trap in %s: code=%d msg=%s\n", label, code, blood_last_trap_msg());
        blood_thread_leave();
        exit(4);
    }
}

static void *xmalloc(size_t bytes) {
    void *p = malloc(bytes ? bytes : 1);
    if (!p) {
        fprintf(stderr, "out of memory allocating %zu bytes\n", bytes);
        exit(5);
    }
    return p;
}

#if defined(V04_W4) || defined(V04_W6)
static void *read_fixture(const char *path, size_t *size) {
    FILE *input = fopen(path, "rb");
    if (!input) return NULL;
    void *data = NULL;
    if (fseek(input, 0, SEEK_END) == 0) {
        long bytes = ftell(input);
        if (bytes >= 0 && fseek(input, 0, SEEK_SET) == 0) {
            *size = (size_t)bytes;
            data = malloc(*size ? *size : 1);
            if (data && *size > 0 && fread(data, 1, *size, input) != *size) {
                free(data);
                data = NULL;
            }
        }
    }
    fclose(input);
    return data;
}
#endif

#if defined(V04_W4)
static void print_tuple(const int64_t *tuple, const uint64_t *error) {
    printf("{\"tuple\":[");
    for (int i = 0; i < 8; i++) printf("%s\"%lld\"", i ? "," : "", (long long)tuple[i]);
    printf("],\"first_error\":[");
    for (int i = 0; i < 5; i++) printf("%s\"%llu\"", i ? "," : "", (unsigned long long)error[i]);
    puts("]}");
}

static int run_parser(const char *variant, const char *csv, const char *snapshot,
                      uint32_t repeat, int verify) {
    size_t bytes = 0, prior_bytes = 0;
    uint8_t *data = read_fixture(csv, &bytes);
    int64_t *prior = read_fixture(snapshot, &prior_bytes);
    if (!data || !prior || prior_bytes % sizeof(int64_t)) {
        fprintf(stderr, "unreadable CSV or invalid i64 snapshot\n");
        free(data);
        free(prior);
        return 2;
    }
    size_t prior_len = prior_bytes / sizeof(int64_t);
#if __BYTE_ORDER__ == __ORDER_BIG_ENDIAN__
    for (size_t i = 0; i < prior_len; i++) prior[i] = (int64_t)__builtin_bswap64((uint64_t)prior[i]);
#endif
    int is_slime = strcmp(variant, "slime_native") == 0;
    int is_rust = strcmp(variant, "rust_native") == 0;
    int is_blood = strcmp(variant, "blood_native") == 0;
    if (!is_slime && !is_rust && !is_blood) {
        free(data);
        free(prior);
        return 2;
    }
    for (uint32_t k = 0; k < repeat; k++) {
        int64_t tuple[8];
        uint64_t error[5];
        uint64_t elapsed = 0;
        if (is_blood) {
            uint64_t t0 = now_ns();
            bench_w4_W4Parsed out = blood_w4_parse_and_decide(data, bytes, prior, prior_len);
            elapsed = now_ns() - t0;
            check_blood_trap("blood_w4_parse_and_decide");
            tuple[0] = out.inserted; tuple[1] = out.unchanged; tuple[2] = out.rejected; tuple[3] = out.conflicts;
            tuple[4] = out.parse_errors; tuple[5] = out.overflow_flags; tuple[6] = out.total_cents; tuple[7] = out.legacy_delta_cents;
            error[0] = out.record_num; error[1] = out.byte_start; error[2] = out.byte_end; error[3] = out.field; error[4] = out.kind;
        } else {
            SlimeSlice_U8 orders = {data, bytes};
            SlimeSlice_I64 old = {prior, prior_len};
            uint64_t t0 = now_ns();
            W4Parsed out = is_slime ? w4_parse_and_decide(orders, old) : rust_w4_parse_and_decide(orders, old);
            elapsed = now_ns() - t0;
            tuple[0] = out.inserted; tuple[1] = out.unchanged; tuple[2] = out.rejected; tuple[3] = out.conflicts;
            tuple[4] = out.parse_errors; tuple[5] = out.overflow_flags; tuple[6] = out.total_cents; tuple[7] = out.legacy_delta_cents;
            error[0] = out.record_num; error[1] = out.byte_start; error[2] = out.byte_end; error[3] = out.field; error[4] = out.kind;
        }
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

static int dispatch_main(int argc, char **argv) {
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

#if defined(V04_W6)
    if (argc - argi != 2) {
        fprintf(stderr, "usage: %s [--repeat K] <solve|verify_solve> <graph.bin>\n", argv[0]);
        return 2;
    }
    int verify = strcmp(argv[argi], "verify_solve") == 0;
    if (!verify && strcmp(argv[argi], "solve") != 0) return 2;
    size_t size = 0;
    uint8_t *buf = read_fixture(argv[argi + 1], &size);
    if (!buf || size < 12) {
        free(buf);
        return 2;
    }
    uint32_t v_count = 0, source = 0, e_count = 0;
    memcpy(&v_count, buf, 4);
    memcpy(&source, buf + 4, 4);
    memcpy(&e_count, buf + 8, 4);
    size_t expected_size = 12 + (size_t)e_count * 16;
    if (size != expected_size) {
        free(buf);
        return 2;
    }
    uint32_t *eu = xmalloc((size_t)e_count * sizeof(uint32_t));
    uint32_t *ev = xmalloc((size_t)e_count * sizeof(uint32_t));
    int64_t *ew = xmalloc((size_t)e_count * sizeof(int64_t));
    for (uint32_t i = 0; i < e_count; i++) {
        size_t off = 12 + (size_t)i * 16;
        memcpy(&eu[i], buf + off, 4);
        memcpy(&ev[i], buf + off + 4, 4);
        memcpy(&ew[i], buf + off + 8, 8);
    }
    free(buf);
    for (uint32_t k = 0; k < repeat; k++) {
        uint64_t t0 = now_ns();
        bench_w6_W6Result r = blood_w6_solve(v_count, source, eu, e_count, ev, e_count, ew, e_count);
        uint64_t t1 = now_ns();
        check_blood_trap("blood_w6_solve");
        if (verify) {
            printf("{\"reachable\":%llu,\"unreachable\":%llu,\"overflow_detected\":%s,\"checksum\":\"%lld\",\"elapsed_ns\":%llu}\n",
                   (unsigned long long)r.reachable,
                   (unsigned long long)r.unreachable_1,
                   r.overflow_detected ? "true" : "false",
                   (long long)r.checksum,
                   (unsigned long long)(t1 - t0));
        } else {
            printf("%lld %llu %llu\n", (long long)r.checksum, (unsigned long long)(t1 - t0),
                   (unsigned long long)peak_rss_kb());
        }
    }
    free(eu); free(ev); free(ew);
    return 0;
#else
    if (argc - argi < 4) {
        fprintf(stderr, "usage: %s [--repeat K] <phase> <variant> <a0> <a1> [a2] [a3]\n", argv[0]);
        return 2;
    }
    const char *phase = argv[argi];
    const char *var = argv[argi + 1];

#if defined(V04_W4)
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

#if defined(V04_W3)
    (void)a3;
    uint32_t n = a0, ticks = a1, seed = a2;
    if (strcmp(phase, "field_bits") == 0) {
        if (strcmp(var, "blood_soa") != 0) return 2;
        size_t words = (size_t)n * 5;
        uint32_t *out = xmalloc(words * sizeof(uint32_t));
        uint32_t written = blood_w3_soa_field_bits(n, ticks, seed, out, words);
        check_blood_trap("blood_w3_soa_field_bits");
        if (written != (uint32_t)words) { free(out); return 3; }
        fwrite(out, sizeof(uint32_t), words, stdout);
        free(out);
        return 0;
    }
    if (strcmp(phase, "combined_full") == 0) {
        int32_t (*combined)(uint32_t, uint32_t, uint32_t) = NULL;
        int is_blood = 0;
        if (strcmp(var, "slime_soa") == 0) combined = w3_combined;
        else if (strcmp(var, "rust_aos") == 0) combined = rust_w3_aos_combined;
        else if (strcmp(var, "rust_vec_soa") == 0) combined = rust_w3_vec_soa_combined;
        else if (strcmp(var, "rust_scalar_soa") == 0) combined = rust_w3_scalar_soa_combined;
        else if (strcmp(var, "rust_id_soa") == 0) combined = rust_w3_id_soa_combined;
        else if (strcmp(var, "blood_aos") == 0) { combined = blood_w3_aos_combined; is_blood = 1; }
        else if (strcmp(var, "blood_soa") == 0) { combined = blood_w3_soa_combined; is_blood = 1; }
        else if (strcmp(var, "blood_id_soa") == 0) { combined = blood_w3_id_soa_combined; is_blood = 1; }
        else { fprintf(stderr, "unknown w3 variant %s\n", var); return 2; }
        for (uint32_t k = 0; k < repeat; k++) {
            uint64_t t0 = now_ns();
            int32_t chk = combined(n, ticks, seed);
            uint64_t t1 = now_ns();
            if (is_blood) check_blood_trap(var);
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
                    uint64_t t0 = now_ns(); w3_update(&w, ticks); uint64_t t1 = now_ns();
                    printf("%lld %llu %llu\n", (long long)w3_checksum(&w), (unsigned long long)(t1 - t0), (unsigned long long)peak_rss_kb());
                } else {
                    uint64_t t0 = now_ns(); int32_t chk = w3_checksum(&w); uint64_t t1 = now_ns();
                    printf("%lld %llu %llu\n", (long long)chk, (unsigned long long)(t1 - t0), (unsigned long long)peak_rss_kb());
                }
            }
            slime_particleworld_destroy(&w);
        } else if (strcmp(var, "rust_aos") == 0 || strcmp(var, "rust_scalar_soa") == 0 || strcmp(var, "rust_id_soa") == 0) {
            void *w = strcmp(var, "rust_aos") == 0 ? rust_w3_aos_new(n, seed)
                : strcmp(var, "rust_scalar_soa") == 0 ? rust_w3_scalar_soa_new(n, seed)
                : rust_w3_id_soa_new(n, seed);
            void (*reset_fn)(void *, uint32_t) = strcmp(var, "rust_aos") == 0 ? rust_w3_aos_reset
                : strcmp(var, "rust_scalar_soa") == 0 ? rust_w3_scalar_soa_reset
                : rust_w3_id_soa_reset;
            void (*upd_fn)(void *, uint32_t) = strcmp(var, "rust_aos") == 0 ? rust_w3_aos_update
                : strcmp(var, "rust_scalar_soa") == 0 ? rust_w3_scalar_soa_update
                : rust_w3_id_soa_update;
            int32_t (*chk_fn)(const void *) = strcmp(var, "rust_aos") == 0 ? rust_w3_aos_checksum
                : strcmp(var, "rust_scalar_soa") == 0 ? rust_w3_scalar_soa_checksum
                : rust_w3_id_soa_checksum;
            void (*free_fn)(void *) = strcmp(var, "rust_aos") == 0 ? rust_w3_aos_free
                : strcmp(var, "rust_scalar_soa") == 0 ? rust_w3_scalar_soa_free
                : rust_w3_id_soa_free;
            if (!is_update) upd_fn(w, ticks);
            for (uint32_t k = 0; k < repeat; k++) {
                if (is_update) {
                    if (k > 0) reset_fn(w, seed);
                    uint64_t t0 = now_ns(); upd_fn(w, ticks); uint64_t t1 = now_ns();
                    printf("%lld %llu %llu\n", (long long)chk_fn(w), (unsigned long long)(t1 - t0), (unsigned long long)peak_rss_kb());
                } else {
                    uint64_t t0 = now_ns(); int32_t chk = chk_fn(w); uint64_t t1 = now_ns();
                    printf("%lld %llu %llu\n", (long long)chk, (unsigned long long)(t1 - t0), (unsigned long long)peak_rss_kb());
                }
            }
            free_fn(w);
        } else if (strcmp(var, "blood_soa") == 0) {
            float *px = xmalloc((size_t)n * sizeof(float));
            float *py = xmalloc((size_t)n * sizeof(float));
            float *vx = xmalloc((size_t)n * sizeof(float));
            float *vy = xmalloc((size_t)n * sizeof(float));
            float *lf = xmalloc((size_t)n * sizeof(float));
            blood_w3_scalar_soa_init(px, n, py, n, vx, n, vy, n, lf, n, seed);
            check_blood_trap("blood_w3_scalar_soa_init");
            if (!is_update) {
                blood_w3_scalar_soa_update(px, n, py, n, vx, n, vy, n, lf, n, ticks);
                check_blood_trap("blood_w3_scalar_soa_update");
            }
            for (uint32_t k = 0; k < repeat; k++) {
                if (is_update) {
                    if (k > 0) blood_w3_scalar_soa_init(px, n, py, n, vx, n, vy, n, lf, n, seed);
                    uint64_t t0 = now_ns();
                    blood_w3_scalar_soa_update(px, n, py, n, vx, n, vy, n, lf, n, ticks);
                    uint64_t t1 = now_ns();
                    check_blood_trap("blood_w3_scalar_soa_update");
                    int32_t chk = blood_w3_scalar_soa_checksum(px, n, py, n, vx, n, vy, n, lf, n);
                    check_blood_trap("blood_w3_scalar_soa_checksum");
                    printf("%lld %llu %llu\n", (long long)chk, (unsigned long long)(t1 - t0), (unsigned long long)peak_rss_kb());
                } else {
                    uint64_t t0 = now_ns();
                    int32_t chk = blood_w3_scalar_soa_checksum(px, n, py, n, vx, n, vy, n, lf, n);
                    uint64_t t1 = now_ns();
                    check_blood_trap("blood_w3_scalar_soa_checksum");
                    printf("%lld %llu %llu\n", (long long)chk, (unsigned long long)(t1 - t0), (unsigned long long)peak_rss_kb());
                }
            }
            free(px); free(py); free(vx); free(vy); free(lf);
        } else if (strcmp(var, "blood_aos") == 0) {
            bench_w3_Particle *rows = xmalloc((size_t)n * sizeof(bench_w3_Particle));
            blood_w3_aos_init(rows, n, seed);
            check_blood_trap("blood_w3_aos_init");
            if (!is_update) {
                blood_w3_aos_update(rows, n, ticks);
                check_blood_trap("blood_w3_aos_update");
            }
            for (uint32_t k = 0; k < repeat; k++) {
                if (is_update) {
                    if (k > 0) blood_w3_aos_init(rows, n, seed);
                    uint64_t t0 = now_ns();
                    blood_w3_aos_update(rows, n, ticks);
                    uint64_t t1 = now_ns();
                    check_blood_trap("blood_w3_aos_update");
                    int32_t chk = blood_w3_aos_checksum(rows, n);
                    check_blood_trap("blood_w3_aos_checksum");
                    printf("%lld %llu %llu\n", (long long)chk, (unsigned long long)(t1 - t0), (unsigned long long)peak_rss_kb());
                } else {
                    uint64_t t0 = now_ns();
                    int32_t chk = blood_w3_aos_checksum(rows, n);
                    uint64_t t1 = now_ns();
                    check_blood_trap("blood_w3_aos_checksum");
                    printf("%lld %llu %llu\n", (long long)chk, (unsigned long long)(t1 - t0), (unsigned long long)peak_rss_kb());
                }
            }
            free(rows);
        } else {
            fprintf(stderr, "unknown w3 variant %s\n", var);
            return 2;
        }
        return 0;
    }
    return 2;

#elif defined(V04_W2)
    uint32_t n = a0, pct = a1, pat = a2, seed = a3;
    if (strcmp(phase, "combined") == 0) {
        int32_t (*combined)(uint32_t, uint32_t, uint32_t, uint32_t) = NULL;
        int is_blood = 0;
        if (strcmp(var, "slime_soa") == 0) combined = w2_combined;
        else if (strcmp(var, "rust_aos") == 0) combined = rust_w2_aos_combined;
        else if (strcmp(var, "rust_scalar_soa") == 0) combined = rust_w2_scalar_soa_combined;
        else if (strcmp(var, "rust_handle_soa") == 0) combined = rust_w2_handle_soa_combined;
        else if (strcmp(var, "blood_aos") == 0) { combined = blood_w2_aos_combined; is_blood = 1; }
        else if (strcmp(var, "blood_scalar_soa") == 0) { combined = blood_w2_scalar_soa_combined; is_blood = 1; }
        else if (strcmp(var, "blood_handle_soa") == 0) { combined = blood_w2_handle_soa_combined; is_blood = 1; }
        else { fprintf(stderr, "unknown w2 variant %s\n", var); return 2; }
        for (uint32_t k = 0; k < repeat; k++) {
            uint64_t t0 = now_ns();
            int32_t chk = combined(n, pct, pat, seed);
            uint64_t t1 = now_ns();
            if (is_blood) check_blood_trap(var);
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
            uint64_t t0 = now_ns(); w2_filter_only(&w); uint64_t t1 = now_ns();
            int32_t chk = check_handles ? w2_checksum_handles(&w) : w2_checksum_plain(&w);
            printf("%lld %llu %llu\n", (long long)chk, (unsigned long long)(t1 - t0), (unsigned long long)peak_rss_kb());
            slime_filterworld_destroy(&w);
        } else if (strcmp(var, "rust_aos") == 0 && !check_handles) {
            void *w = rust_w2_aos_new(n, pct, pat, seed);
            uint64_t t0 = now_ns(); rust_w2_aos_filter(w); uint64_t t1 = now_ns();
            int32_t chk = rust_w2_aos_checksum(w);
            rust_w2_aos_free(w);
            printf("%lld %llu %llu\n", (long long)chk, (unsigned long long)(t1 - t0), (unsigned long long)peak_rss_kb());
        } else if (strcmp(var, "rust_scalar_soa") == 0 && !check_handles) {
            void *w = rust_w2_scalar_soa_new(n, pct, pat, seed);
            uint64_t t0 = now_ns(); rust_w2_scalar_soa_filter(w); uint64_t t1 = now_ns();
            int32_t chk = rust_w2_scalar_soa_checksum(w);
            rust_w2_scalar_soa_free(w);
            printf("%lld %llu %llu\n", (long long)chk, (unsigned long long)(t1 - t0), (unsigned long long)peak_rss_kb());
        } else if (strcmp(var, "rust_handle_soa") == 0) {
            void *w = rust_w2_handle_soa_new(n, pct, pat, seed, check_handles ? 1 : 0);
            uint64_t t0 = now_ns(); rust_w2_handle_soa_filter(w); uint64_t t1 = now_ns();
            int32_t chk = check_handles ? rust_w2_handle_soa_checksum_handles(w) : rust_w2_handle_soa_checksum_plain(w);
            rust_w2_handle_soa_free(w);
            printf("%lld %llu %llu\n", (long long)chk, (unsigned long long)(t1 - t0), (unsigned long long)peak_rss_kb());
        } else if (strcmp(var, "blood_aos") == 0 && !check_handles) {
            bench_w2_Particle *rows = xmalloc((size_t)n * sizeof(bench_w2_Particle));
            blood_w2_aos_init(rows, n, pct, pat, seed);
            check_blood_trap("blood_w2_aos_init");
            uint64_t t0 = now_ns();
            uint32_t alive = blood_w2_aos_filter(rows, n);
            uint64_t t1 = now_ns();
            check_blood_trap("blood_w2_aos_filter");
            int32_t chk = blood_w2_aos_checksum(rows, n, alive);
            check_blood_trap("blood_w2_aos_checksum");
            free(rows);
            printf("%lld %llu %llu\n", (long long)chk, (unsigned long long)(t1 - t0), (unsigned long long)peak_rss_kb());
        } else if (strcmp(var, "blood_scalar_soa") == 0 && !check_handles) {
            float *px = xmalloc((size_t)n * sizeof(float));
            float *py = xmalloc((size_t)n * sizeof(float));
            float *vx = xmalloc((size_t)n * sizeof(float));
            float *vy = xmalloc((size_t)n * sizeof(float));
            float *lf = xmalloc((size_t)n * sizeof(float));
            blood_w2_scalar_soa_init(px, n, py, n, vx, n, vy, n, lf, n, pct, pat, seed);
            check_blood_trap("blood_w2_scalar_soa_init");
            uint64_t t0 = now_ns();
            uint32_t alive = blood_w2_scalar_soa_filter(px, n, py, n, vx, n, vy, n, lf, n);
            uint64_t t1 = now_ns();
            check_blood_trap("blood_w2_scalar_soa_filter");
            int32_t chk = blood_w2_scalar_soa_checksum(px, n, py, n, vx, n, vy, n, lf, n, alive);
            check_blood_trap("blood_w2_scalar_soa_checksum");
            free(px); free(py); free(vx); free(vy); free(lf);
            printf("%lld %llu %llu\n", (long long)chk, (unsigned long long)(t1 - t0), (unsigned long long)peak_rss_kb());
        } else if (strcmp(var, "blood_handle_soa") == 0) {
            float *px = xmalloc((size_t)n * sizeof(float));
            float *py = xmalloc((size_t)n * sizeof(float));
            float *vx = xmalloc((size_t)n * sizeof(float));
            float *vy = xmalloc((size_t)n * sizeof(float));
            float *lf = xmalloc((size_t)n * sizeof(float));
            bench_w2_SlotEntry *slots = xmalloc((size_t)n * sizeof(bench_w2_SlotEntry));
            uint32_t *d2s = xmalloc((size_t)n * sizeof(uint32_t));
            uint32_t *free_list = xmalloc((size_t)n * sizeof(uint32_t));
            bench_w2_Probe *probes = xmalloc((check_handles ? (size_t)n : 1) * sizeof(bench_w2_Probe));
            blood_w2_handle_soa_init(px, n, py, n, vx, n, vy, n, lf, n, slots, n, d2s, n,
                                     probes, check_handles ? n : 0, pct, pat, seed, check_handles ? 1 : 0);
            check_blood_trap("blood_w2_handle_soa_init");
            uint64_t t0 = now_ns();
            uint32_t alive = blood_w2_handle_soa_filter(px, n, py, n, vx, n, vy, n, lf, n,
                                                        slots, n, d2s, n, free_list, n);
            uint64_t t1 = now_ns();
            check_blood_trap("blood_w2_handle_soa_filter");
            int32_t chk = check_handles
                ? blood_w2_handle_soa_checksum_handles(px, n, py, n, vx, n, vy, n, lf, n, slots, n, probes, n, alive)
                : blood_w2_scalar_soa_checksum(px, n, py, n, vx, n, vy, n, lf, n, alive);
            check_blood_trap("blood_w2_handle_soa_checksum");
            free(px); free(py); free(vx); free(vy); free(lf);
            free(slots); free(d2s); free(free_list); free(probes);
            printf("%lld %llu %llu\n", (long long)chk, (unsigned long long)(t1 - t0), (unsigned long long)peak_rss_kb());
        } else {
            return 2;
        }
        return 0;
    }
    return 2;

#elif defined(V04_W4)
    (void)a3;
    uint32_t n = a0, skewed = a1, seed = a2;
    if (strcmp(phase, "decision_kernel_only") == 0) {
        if (strcmp(var, "slime_native") == 0) {
            OrderBatch b; memset(&b, 0, sizeof(b));
            w4_generate_into(&b, n, skewed, seed);
            for (uint32_t k = 0; k < repeat; k++) {
                uint64_t t0 = now_ns(); int64_t chk = w4_decide_only(&b); uint64_t t1 = now_ns();
                printf("%lld %llu %llu\n", (long long)chk, (unsigned long long)(t1 - t0), (unsigned long long)peak_rss_kb());
            }
        } else if (strcmp(var, "rust_native") == 0) {
            void *b = rust_w4_generate(n, skewed, seed);
            for (uint32_t k = 0; k < repeat; k++) {
                uint64_t t0 = now_ns(); int64_t chk = rust_w4_decide_only(b); uint64_t t1 = now_ns();
                printf("%lld %llu %llu\n", (long long)chk, (unsigned long long)(t1 - t0), (unsigned long long)peak_rss_kb());
            }
            rust_w4_free(b);
        } else if (strcmp(var, "blood_native") == 0) {
            bench_w4_OrderInput *rows = xmalloc((size_t)n * sizeof(bench_w4_OrderInput));
            blood_w4_generate(rows, n, skewed, seed);
            check_blood_trap("blood_w4_generate");
            for (uint32_t k = 0; k < repeat; k++) {
                uint64_t t0 = now_ns();
                int64_t chk = blood_w4_decide_only(rows, n);
                uint64_t t1 = now_ns();
                check_blood_trap("blood_w4_decide_only");
                printf("%lld %llu %llu\n", (long long)chk, (unsigned long long)(t1 - t0), (unsigned long long)peak_rss_kb());
            }
            free(rows);
        } else {
            return 2;
        }
        return 0;
    }
    if (strcmp(phase, "combined_legacy") == 0) {
        int64_t (*combined)(uint32_t, uint32_t) = NULL;
        int is_blood = 0;
        if (strcmp(var, "slime_native") == 0) combined = w4_combined_legacy;
        else if (strcmp(var, "rust_native") == 0) combined = rust_w4_combined_legacy;
        else if (strcmp(var, "blood_native") == 0) { combined = blood_w4_combined_legacy; is_blood = 1; }
        else return 2;
        for (uint32_t k = 0; k < repeat; k++) {
            uint64_t t0 = now_ns(); int64_t chk = combined(n, seed); uint64_t t1 = now_ns();
            if (is_blood) check_blood_trap("blood_w4_combined_legacy");
            printf("%lld %llu %llu\n", (long long)chk, (unsigned long long)(t1 - t0), (unsigned long long)peak_rss_kb());
        }
        return 0;
    }
    return 2;

#elif defined(V04_W10)
    (void)a3;
    uint32_t frames = a0, blocks = a1;
    float base_hz = (float)a2;
    if (strcmp(phase, "verify_zero_alloc") == 0) {
        float *out = xmalloc((size_t)frames * sizeof(float));
        /* Warm once so TLS/runtime init is outside the callback check. */
        (void)blood_w10_dsp_render(out, frames, base_hz);
        uint64_t allocs = blood_w10_dsp_render(out, frames, base_hz);
        check_blood_trap("blood_w10_dsp_render");
        free(out);
        printf("%llu\n", (unsigned long long)allocs);
        return allocs == 0 ? 0 : 3;
    }
    if (strcmp(phase, "dsp") == 0) {
        int32_t (*fn)(uint32_t, uint32_t, float) = NULL;
        int is_blood = 0;
        if (strcmp(var, "slime_native") == 0) fn = bench_dsp;
        else if (strcmp(var, "rust_native") == 0) fn = rust_dsp;
        else if (strcmp(var, "blood_native") == 0) { fn = blood_w10_dsp; is_blood = 1; }
        else return 2;
        for (uint32_t k = 0; k < repeat; k++) {
            uint64_t t0 = now_ns(); int32_t chk = fn(frames, blocks, base_hz); uint64_t t1 = now_ns();
            if (is_blood) check_blood_trap("blood_w10_dsp");
            printf("%lld %llu %llu\n", (long long)chk, (unsigned long long)(t1 - t0), (unsigned long long)peak_rss_kb());
        }
        return 0;
    }
    return 2;
#endif
#endif
}

int main(int argc, char **argv) {
    if (blood_thread_enter() != 0) {
        fprintf(stderr, "blood_thread_enter failed\n");
        return 4;
    }
    int rc = dispatch_main(argc, argv);
    blood_thread_leave();
    return rc;
}
