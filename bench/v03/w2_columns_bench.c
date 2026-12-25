/* W2 benchmark comparing handle-free Slime `columns<Particle>` against `rust_w2_scalar_soa_*`
 * across all 17 survival strata (0/1/10/50/90/99/100% x patterns) with exact checksum parity.
 */
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

typedef struct {
    void *cols;
    uint32_t len;
    uint32_t cap;
} SlimeColumnsWorld;

extern void w2_columns_init_into(SlimeColumnsWorld *w, uint32_t n, uint32_t survival_pct, uint32_t pattern, uint32_t seed);
extern void w2_columns_filter_only(SlimeColumnsWorld *w);
extern int32_t w2_columns_checksum(SlimeColumnsWorld *w);
extern int32_t w2_columns_combined(uint32_t n, uint32_t survival_pct, uint32_t pattern, uint32_t seed);

typedef struct RustW2ScalarSoa RustW2ScalarSoa;
extern RustW2ScalarSoa *rust_w2_scalar_soa_new(uint32_t n, uint32_t survival_pct, uint32_t pattern, uint32_t seed);
extern void rust_w2_scalar_soa_filter(RustW2ScalarSoa *w);
extern int32_t rust_w2_scalar_soa_checksum(const RustW2ScalarSoa *w);
extern void rust_w2_scalar_soa_free(RustW2ScalarSoa *w);

void __slime_trap(int32_t code) {
    fprintf(stderr, "SLIME TRAP %d\n", code);
    _Exit(100 + code);
}

static double now_ns(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (double)ts.tv_sec * 1e9 + (double)ts.tv_nsec;
}

static int cmp_double(const void *a, const void *b) {
    double da = *(const double *)a;
    double db = *(const double *)b;
    return (da > db) - (da < db);
}

static double median(double *vals, int n) {
    qsort(vals, (size_t)n, sizeof(double), cmp_double);
    if (n % 2 == 1) return vals[n / 2];
    return 0.5 * (vals[n / 2 - 1] + vals[n / 2]);
}

typedef struct {
    uint32_t pct;
    uint32_t pattern;
    const char *name;
} Stratum;

static const Stratum STRATA[17] = {
    {0, 0, "0%_all_dead"},
    {1, 0, "1%_alternating"}, {1, 1, "1%_clustered"}, {1, 2, "1%_random"},
    {10, 0, "10%_alternating"}, {10, 1, "10%_clustered"}, {10, 2, "10%_random"},
    {50, 0, "50%_alternating"}, {50, 1, "50%_clustered"}, {50, 2, "50%_random"},
    {90, 0, "90%_alternating"}, {90, 1, "90%_clustered"}, {90, 2, "90%_random"},
    {99, 0, "99%_alternating"}, {99, 1, "99%_clustered"}, {99, 2, "99%_random"},
    {100, 0, "100%_all_alive"},
};

static const uint32_t FRACTIONS[7] = {0, 1, 10, 50, 90, 99, 100};

int main(int argc, char **argv) {
    const uint32_t n = (argc > 1) ? (uint32_t)strtoul(argv[1], NULL, 10) : 50000u;
    const uint32_t seed = (argc > 2) ? (uint32_t)strtoul(argv[2], NULL, 10) : 424242u;
    const int reps = (argc > 3) ? atoi(argv[3]) : 15;
    const int warmup = 5;

    double *sl_samples = (double *)malloc((size_t)reps * sizeof(double));
    double *rs_samples = (double *)malloc((size_t)reps * sizeof(double));
    double *sl_comb = (double *)malloc((size_t)reps * sizeof(double));
    double *rs_comb = (double *)malloc((size_t)reps * sizeof(double));
    if (!sl_samples || !rs_samples || !sl_comb || !rs_comb) {
        fprintf(stderr, "oom\n");
        return 1;
    }

    double filter_ratios[17];
    double comb_ratios[17];
    SlimeColumnsWorld sw = {0, 0, 0};

    printf("stratum,slime_filter_ns_row,rust_filter_ns_row,filter_ratio,slime_comb_ns_row,rust_comb_ns_row,comb_ratio,checksum\n");
    for (int s = 0; s < 17; s++) {
        uint32_t pct = STRATA[s].pct;
        uint32_t pat = STRATA[s].pattern;

        // Warmup + parity check.
        int32_t sc = 0, rc = 0;
        for (int w = 0; w < warmup; w++) {
            w2_columns_init_into(&sw, n, pct, pat, seed);
            w2_columns_filter_only(&sw);
            sc = w2_columns_checksum(&sw);

            RustW2ScalarSoa *rw = rust_w2_scalar_soa_new(n, pct, pat, seed);
            rust_w2_scalar_soa_filter(rw);
            rc = rust_w2_scalar_soa_checksum(rw);
            rust_w2_scalar_soa_free(rw);
            if (sc != rc) {
                fprintf(stderr, "CHECKSUM MISMATCH on %s: slime=%d rust=%d\n", STRATA[s].name, sc, rc);
                return 2;
            }
        }
        int32_t sc_comb = w2_columns_combined(n, pct, pat, seed);
        if (sc_comb != rc) {
            fprintf(stderr, "COMBINED CHECKSUM MISMATCH on %s: slime=%d rust=%d\n", STRATA[s].name, sc_comb, rc);
            return 3;
        }

        // Interleaved measurements for filter-only and combined.
        for (int r = 0; r < reps; r++) {
            if ((r & 1) == 0) {
                w2_columns_init_into(&sw, n, pct, pat, seed);
                double t0 = now_ns();
                w2_columns_filter_only(&sw);
                double t1 = now_ns();
                sl_samples[r] = (t1 - t0) / (double)n;
                volatile int32_t sink = w2_columns_checksum(&sw);
                (void)sink;

                RustW2ScalarSoa *rw = rust_w2_scalar_soa_new(n, pct, pat, seed);
                t0 = now_ns();
                rust_w2_scalar_soa_filter(rw);
                t1 = now_ns();
                rs_samples[r] = (t1 - t0) / (double)n;
                volatile int32_t rsink = rust_w2_scalar_soa_checksum(rw);
                (void)rsink;
                rust_w2_scalar_soa_free(rw);
            } else {
                RustW2ScalarSoa *rw = rust_w2_scalar_soa_new(n, pct, pat, seed);
                double t0 = now_ns();
                rust_w2_scalar_soa_filter(rw);
                double t1 = now_ns();
                rs_samples[r] = (t1 - t0) / (double)n;
                volatile int32_t rsink = rust_w2_scalar_soa_checksum(rw);
                (void)rsink;
                rust_w2_scalar_soa_free(rw);

                w2_columns_init_into(&sw, n, pct, pat, seed);
                t0 = now_ns();
                w2_columns_filter_only(&sw);
                t1 = now_ns();
                sl_samples[r] = (t1 - t0) / (double)n;
                volatile int32_t sink = w2_columns_checksum(&sw);
                (void)sink;
            }

            double c0 = now_ns();
            volatile int32_t cs = w2_columns_combined(n, pct, pat, seed);
            double c1 = now_ns();
            sl_comb[r] = (c1 - c0) / (double)n;
            (void)cs;

            c0 = now_ns();
            RustW2ScalarSoa *rw = rust_w2_scalar_soa_new(n, pct, pat, seed);
            rust_w2_scalar_soa_filter(rw);
            volatile int32_t cr = rust_w2_scalar_soa_checksum(rw);
            rust_w2_scalar_soa_free(rw);
            c1 = now_ns();
            rs_comb[r] = (c1 - c0) / (double)n;
            (void)cr;
        }

        double sf = median(sl_samples, reps);
        double rf = median(rs_samples, reps);
        double scb = median(sl_comb, reps);
        double rcb = median(rs_comb, reps);
        filter_ratios[s] = sf / rf;
        comb_ratios[s] = scb / rcb;
        printf("%s,%.4f,%.4f,%.4f,%.4f,%.4f,%.4f,%d\n",
               STRATA[s].name, sf, rf, filter_ratios[s], scb, rcb, comb_ratios[s], sc);
    }

    // Two-stage equal-survival-fraction geometric mean across the 7 survival fractions.
    double log_sum_f = 0.0;
    double log_sum_c = 0.0;
    for (int f = 0; f < 7; f++) {
        uint32_t pct = FRACTIONS[f];
        double f_log = 0.0, c_log = 0.0;
        int cnt = 0;
        for (int s = 0; s < 17; s++) {
            if (STRATA[s].pct == pct) {
                f_log += log(filter_ratios[s]);
                c_log += log(comb_ratios[s]);
                cnt++;
            }
        }
        log_sum_f += f_log / (double)cnt;
        log_sum_c += c_log / (double)cnt;
    }
    double geo_f = exp(log_sum_f / 7.0);
    double geo_c = exp(log_sum_c / 7.0);
    printf("GEOMEAN_2STAGE,filter_ratio=%.4f,combined_ratio=%.4f,target<=0.9000\n", geo_f, geo_c);

    // Clear the final SlimeColumnsWorld via init(n=0) so heap is clean.
    w2_columns_init_into(&sw, 0u, 0u, 0u, seed);
    free(sl_samples);
    free(rs_samples);
    free(sl_comb);
    free(rs_comb);
    return 0;
}
