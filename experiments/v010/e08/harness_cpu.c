/* Portable C11 E08 CPU benchmark harness (scalar, SIMD, all-core pool).
 * Used on Linux/non-macOS hosts or when E08_CPU_ONLY=1 is set in build.sh.
 */
#if !defined(__APPLE__)
#define _POSIX_C_SOURCE 200809L
#endif

#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>
#include "kernels.h"

static uint64_t now_ns(void) {
    struct timespec ts;
#if defined(CLOCK_MONOTONIC_RAW)
    clock_gettime(CLOCK_MONOTONIC_RAW, &ts);
#else
    clock_gettime(CLOCK_MONOTONIC, &ts);
#endif
    return (uint64_t)ts.tv_sec * 1000000000ull + (uint64_t)ts.tv_nsec;
}

enum { B_SCALAR = 0, B_SIMD = 1, B_CORES = 2, B_COUNT = 3 };
static const char *backend_names[B_COUNT] = {"scalar", "simd", "cores"};

#define MAX_THREADS 128
typedef struct {
    pthread_mutex_t mu;
    pthread_cond_t cv_work;
    pthread_cond_t cv_done;
    int nthreads, gen, shutdown, done, kid, n;
    const float *a, *b;
    float *out;
    int chunks[MAX_THREADS][2];
    pthread_t tids[MAX_THREADS];
} ThreadPool;

static ThreadPool g_pool;
static uint64_t g_pool_spawn_ns = 0;
static int g_pool_ready = 0;

static void *pool_worker(void *arg) {
    int idx = (int)(intptr_t)arg, last = 0;
    for (;;) {
        pthread_mutex_lock(&g_pool.mu);
        while (!g_pool.shutdown && g_pool.gen == last) pthread_cond_wait(&g_pool.cv_work, &g_pool.mu);
        if (g_pool.shutdown) { pthread_mutex_unlock(&g_pool.mu); break; }
        last = g_pool.gen;
        const float *a = g_pool.a, *b = g_pool.b;
        float *out = g_pool.out;
        int kid = g_pool.kid, n = g_pool.n, s = g_pool.chunks[idx][0], e = g_pool.chunks[idx][1];
        pthread_mutex_unlock(&g_pool.mu);
        if (s < e) simd_kernel_table[kid](a, b, out, s, e, n);
        pthread_mutex_lock(&g_pool.mu);
        if (++g_pool.done == g_pool.nthreads - 1) pthread_cond_signal(&g_pool.cv_done);
        pthread_mutex_unlock(&g_pool.mu);
    }
    return NULL;
}

static void pool_init(void) {
    if (g_pool_ready) return;
    long ncpu = sysconf(_SC_NPROCESSORS_ONLN);
    if (ncpu < 1) ncpu = 1;
    if (ncpu > MAX_THREADS) ncpu = MAX_THREADS;
    memset(&g_pool, 0, sizeof(g_pool));
    pthread_mutex_init(&g_pool.mu, NULL);
    pthread_cond_init(&g_pool.cv_work, NULL);
    pthread_cond_init(&g_pool.cv_done, NULL);
    g_pool.nthreads = (int)ncpu;
    uint64_t t0 = now_ns();
    for (int i = 1; i < g_pool.nthreads; i++) {
        if (pthread_create(&g_pool.tids[i], NULL, pool_worker, (void *)(intptr_t)i) != 0) {
            fprintf(stderr, "pthread_create failed for worker %d\n", i);
            exit(2);
        }
    }
    g_pool_spawn_ns = now_ns() - t0;
    g_pool_ready = 1;
}

static void pool_shutdown(void) {
    if (!g_pool_ready) return;
    pthread_mutex_lock(&g_pool.mu);
    g_pool.shutdown = 1;
    pthread_cond_broadcast(&g_pool.cv_work);
    pthread_mutex_unlock(&g_pool.mu);
    for (int i = 1; i < g_pool.nthreads; i++) pthread_join(g_pool.tids[i], NULL);
    pthread_mutex_destroy(&g_pool.mu);
    pthread_cond_destroy(&g_pool.cv_work);
    pthread_cond_destroy(&g_pool.cv_done);
    g_pool_ready = 0;
}

static void pool_run(int kid, const float *a, const float *b, float *out, int n) {
    int nt = g_pool.nthreads;
    int chunk = (((n + nt - 1) / nt) + 3) & ~3;
    if (chunk < 4) chunk = 4;
    for (int i = 0; i < nt; i++) {
        int s = i * chunk, e = s + chunk;
        g_pool.chunks[i][0] = s > n ? n : s;
        g_pool.chunks[i][1] = e > n ? n : e;
    }
    pthread_mutex_lock(&g_pool.mu);
    g_pool.a = a; g_pool.b = b; g_pool.out = out; g_pool.kid = kid; g_pool.n = n;
    g_pool.done = 0; g_pool.gen++;
    pthread_cond_broadcast(&g_pool.cv_work);
    pthread_mutex_unlock(&g_pool.mu);
    if (g_pool.chunks[0][0] < g_pool.chunks[0][1]) {
        simd_kernel_table[kid](a, b, out, g_pool.chunks[0][0], g_pool.chunks[0][1], n);
    }
    pthread_mutex_lock(&g_pool.mu);
    while (g_pool.done < nt - 1) pthread_cond_wait(&g_pool.cv_done, &g_pool.mu);
    pthread_mutex_unlock(&g_pool.mu);
}

static void fill_inputs(int kid, int n, float *a, float *b) {
    uint64_t state = 0x9E3779B97F4A7C15ull ^ ((uint64_t)(kid + 1) * 0xD1B54A32D192ED03ull) ^ (uint64_t)n;
    for (int i = 0; i < n; i++) {
        state = state * 6364136223846793005ull + 1442695040888963407ull;
        a[i] = (float)((int)((state >> 33) % 17) - 8);
        state = state * 6364136223846793005ull + 1442695040888963407ull;
        b[i] = (float)((int)((state >> 33) % 17) - 8);
    }
}

static int compare_bits(const float *ref, const float *got, int n, int *first_idx) {
    if (memcmp(ref, got, (size_t)n * sizeof(float)) == 0) return 0;
    for (int i = 0; i < n; i++) {
        uint32_t rb, gb;
        memcpy(&rb, &ref[i], 4);
        memcpy(&gb, &got[i], 4);
        if (rb != gb) { if (first_idx) *first_idx = i; return 1; }
    }
    return 1;
}

static uint64_t run_backend_batch(int backend, int kid, const float *a, const float *b, float *out, int n, int reps) {
    uint64_t t0 = now_ns();
    for (int r = 0; r < reps; r++) {
        if (backend == B_SCALAR) scalar_kernel_table[kid](a, b, out, 0, n, n);
        else if (backend == B_SIMD) simd_kernel_table[kid](a, b, out, 0, n, n);
        else pool_run(kid, a, b, out, n);
    }
    return now_ns() - t0;
}

static uint64_t rng_next(uint64_t *s) {
    uint64_t x = *s;
    x ^= x << 13; x ^= x >> 7; x ^= x << 17;
    return (*s = x);
}

static void int_list(const char *text, int *out, int *count, int max_count) {
    int n = 0;
    const char *p = text;
    while (*p && n < max_count) {
        char *end = NULL;
        long v = strtol(p, &end, 10);
        if (end == p) break;
        out[n++] = (int)v;
        p = (*end == ',') ? end + 1 : end;
    }
    *count = n;
}

static void parse_backends(const char *text, int *out, int *count) {
    int n = 0;
    const char *p = text;
    while (*p && n < B_COUNT) {
        const char *comma = strchr(p, ',');
        size_t len = comma ? (size_t)(comma - p) : strlen(p);
        int found = 0;
        for (int b = 0; b < B_COUNT; b++) {
            if (strlen(backend_names[b]) == len && strncmp(p, backend_names[b], len) == 0) {
                out[n++] = b; found = 1; break;
            }
        }
        if (!found) {
            fprintf(stderr, "CPU harness: unsupported backend '%.*s'\n", (int)len, p);
            exit(2);
        }
        if (!comma) break;
        p = comma + 1;
    }
    *count = n;
}

int main(int argc, char **argv) {
    int kernels[E08_NUM_KERNELS], sizes[E08_NUM_SIZES], backends[B_COUNT] = {0, 1, 2};
    for (int i = 0; i < E08_NUM_KERNELS; i++) kernels[i] = i;
    for (int i = 0; i < E08_NUM_SIZES; i++) sizes[i] = e08_default_sizes[i];
    int nkernels = E08_NUM_KERNELS, nsizes = E08_NUM_SIZES, nbackends = B_COUNT;
    int trials = 15, warmup = 2, verify = 0, dump = 0, dump_size = 64;
    uint64_t seed = 1;
    const char *dump_path = NULL, *csv_path = NULL, *setup_path = NULL;
    const char *build_id = "unknown", *host = "unknown";

    for (int i = 1; i < argc; i++) {
        const char *a = argv[i];
        if (strcmp(a, "--verify") == 0) verify = 1;
        else if (strcmp(a, "--dump") == 0 && i + 2 < argc) { dump = 1; dump_size = atoi(argv[++i]); dump_path = argv[++i]; }
        else if (strcmp(a, "--bench") == 0 && i + 1 < argc) csv_path = argv[++i];
        else if (strcmp(a, "--setup-json") == 0 && i + 1 < argc) setup_path = argv[++i];
        else if (strcmp(a, "--kernels") == 0 && i + 1 < argc) int_list(argv[++i], kernels, &nkernels, E08_NUM_KERNELS);
        else if (strcmp(a, "--sizes") == 0 && i + 1 < argc) int_list(argv[++i], sizes, &nsizes, E08_NUM_SIZES);
        else if (strcmp(a, "--backends") == 0 && i + 1 < argc) parse_backends(argv[++i], backends, &nbackends);
        else if (strcmp(a, "--trials") == 0 && i + 1 < argc) trials = atoi(argv[++i]);
        else if (strcmp(a, "--warmup") == 0 && i + 1 < argc) warmup = atoi(argv[++i]);
        else if (strcmp(a, "--seed") == 0 && i + 1 < argc) seed = strtoull(argv[++i], NULL, 0);
        else if (strcmp(a, "--build-id") == 0 && i + 1 < argc) build_id = argv[++i];
        else if (strcmp(a, "--host") == 0 && i + 1 < argc) host = argv[++i];
        else if (strcmp(a, "--metal") == 0 && i + 1 < argc) { (void)argv[++i]; }
        else { fprintf(stderr, "unknown or incomplete argument: %s\n", a); return 2; }
    }

    int max_n = 0;
    for (int i = 0; i < nsizes; i++) if (sizes[i] > max_n) max_n = sizes[i];
    pool_init();

    if (setup_path) {
        FILE *sf = fopen(setup_path, "w");
        if (!sf) { pool_shutdown(); return 2; }
        fprintf(sf, "{\n  \"pool_spawn_ns\": %llu,\n  \"pool_threads\": %d,\n  \"gpu_available\": false,\n  \"sizes\": \"see kernels.h\"\n}\n",
                (unsigned long long)g_pool_spawn_ns, g_pool.nthreads);
        fclose(sf);
        pool_shutdown();
        return 0;
    }

    if (dump) {
        size_t bytes = (size_t)dump_size * sizeof(float);
        float *a = malloc(bytes), *b = malloc(bytes), *ref = malloc(bytes);
        FILE *f = (a && b && ref) ? fopen(dump_path, "w") : NULL;
        if (!f) { free(a); free(b); free(ref); pool_shutdown(); return 2; }
        for (int ki = 0; ki < nkernels; ki++) {
            int kid = kernels[ki];
            fill_inputs(kid, dump_size, a, b);
            scalar_kernel_table[kid](a, b, ref, 0, dump_size, dump_size);
            fprintf(f, "%d", kid);
            for (int i = 0; i < dump_size; i++) {
                uint32_t bits;
                memcpy(&bits, &ref[i], 4);
                fprintf(f, " %08x", bits);
            }
            fprintf(f, "\n");
        }
        fclose(f); free(a); free(b); free(ref); pool_shutdown();
        return 0;
    }

    size_t max_bytes = (size_t)max_n * sizeof(float);
    float *a = malloc(max_bytes), *b = malloc(max_bytes), *out = malloc(max_bytes), *ref = malloc(max_bytes);
    if (!a || !b || !out || !ref) { free(a); free(b); free(out); free(ref); pool_shutdown(); return 2; }

    int rc = 0;
    if (verify) {
        long checked = 0, bad = 0;
        for (int si = 0; si < nsizes; si++) {
            int n = sizes[si];
            for (int ki = 0; ki < nkernels; ki++) {
                int kid = kernels[ki];
                fill_inputs(kid, n, a, b);
                scalar_kernel_table[kid](a, b, ref, 0, n, n);
                scalar_kernel_table[kid](a, b, out, 0, n, n);
                int idx = -1;
                if (compare_bits(ref, out, n, &idx)) {
                    printf("MISMATCH backend=scalar-rerun kernel=%d(%s) size=%d index=%d\n", kid, e08_kernel_names[kid], n, idx);
                    bad++;
                }
                checked++;
                for (int bi = 0; bi < nbackends; bi++) {
                    int be = backends[bi];
                    if (be == B_SCALAR) continue;
                    memset(out, 0, (size_t)n * sizeof(float));
                    run_backend_batch(be, kid, a, b, out, n, 1);
                    idx = -1;
                    if (compare_bits(ref, out, n, &idx)) {
                        printf("MISMATCH backend=%s kernel=%d(%s) size=%d index=%d\n", backend_names[be], kid, e08_kernel_names[kid], n, idx);
                        bad++;
                    }
                    checked++;
                }
            }
        }
        printf("verify cells_checked=%ld mismatches=%ld kernels=%d sizes=%d\n", checked, bad, nkernels, nsizes);
        rc = (bad == 0) ? 0 : 1;
    } else if (csv_path) {
        FILE *csv = fopen(csv_path, "w");
        if (!csv) { rc = 2; }
        else {
            fprintf(csv, "build_id,host,backend,kernel_id,kernel_name,category,size,trial,reps,total_ns,ns_per_call,verified\n");
            for (int si = 0; si < nsizes; si++) {
                int n = sizes[si];
                int reps = 1024 / n;
                if (reps < 1) reps = 1;
                if (reps > 64) reps = 64;
                for (int ki = 0; ki < nkernels; ki++) {
                    int kid = kernels[ki];
                    fill_inputs(kid, n, a, b);
                    scalar_kernel_table[kid](a, b, ref, 0, n, n);
                    for (int bi = 0; bi < nbackends; bi++) {
                        int be = backends[bi];
                        memset(out, 0, (size_t)n * sizeof(float));
                        run_backend_batch(be, kid, a, b, out, n, 1);
                        int idx = -1;
                        if (compare_bits(ref, out, n, &idx)) {
                            fprintf(stderr, "bench validation failed backend=%s kernel=%d size=%d index=%d\n", backend_names[be], kid, n, idx);
                            fclose(csv); free(a); free(b); free(out); free(ref); pool_shutdown();
                            return 1;
                        }
                    }
                    for (int w = 0; w < warmup; w++) {
                        for (int bi = 0; bi < nbackends; bi++) run_backend_batch(backends[bi], kid, a, b, out, n, 1);
                    }
                    for (int t = 0; t < trials; t++) {
                        int order[B_COUNT];
                        for (int i = 0; i < nbackends; i++) order[i] = backends[i];
                        uint64_t rs = seed ^ ((uint64_t)(kid + 1) * 0x9E3779B97F4A7C15ull) ^
                                      ((uint64_t)(n + 1) * 0xBF58476D1CE4E5B9ull) ^ (uint64_t)(t + 1);
                        if (rs == 0) rs = 0x123456789abcdefull;
                        for (int i = nbackends - 1; i > 0; i--) {
                            int j = (int)(rng_next(&rs) % (uint64_t)(i + 1));
                            int tmp = order[i]; order[i] = order[j]; order[j] = tmp;
                        }
                        for (int oi = 0; oi < nbackends; oi++) {
                            int be = order[oi];
                            uint64_t total = run_backend_batch(be, kid, a, b, out, n, reps);
                            fprintf(csv, "%s,%s,%s,%d,%s,%s,%d,%d,%d,%llu,%.3f,1\n",
                                    build_id, host, backend_names[be], kid,
                                    e08_kernel_names[kid], e08_kernel_categories[kid], n, t, reps,
                                    (unsigned long long)total, (double)total / (double)reps);
                        }
                    }
                }
            }
            fclose(csv);
        }
    } else {
        fprintf(stderr, "nothing to do; pass --verify, --bench CSV, --dump N PATH or --setup-json PATH\n");
        rc = 2;
    }

    free(a); free(b); free(out); free(ref);
    pool_shutdown();
    return rc;
}
