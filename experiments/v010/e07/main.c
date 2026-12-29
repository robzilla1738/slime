// E07 harness: verify 1,000 packed worlds match lone scalar runs bit for bit,
// then measure alternating paired speedups (scalar all copies vs packed all).
#include "world.h"

#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

static uint32_t f32_bits(float x) {
    uint32_t bits;
    memcpy(&bits, &x, sizeof(bits));
    return bits;
}

static uint64_t fnv1a64_bytes(const void *data, size_t len) {
    const unsigned char *p = (const unsigned char *)data;
    uint64_t hash = 0xcbf29ce484222325ULL;
    for (size_t i = 0; i < len; i++) {
        hash ^= (uint64_t)p[i];
        hash *= 0x100000001b3ULL;
    }
    return hash;
}

static int64_t now_ns(void) {
    // Single-threaded process CPU time excludes preemption by other agents on
    // the shared host; wall-clock samples are recorded separately if needed.
    struct timespec ts;
    clock_gettime(CLOCK_PROCESS_CPUTIME_ID, &ts);
    return (int64_t)ts.tv_sec * 1000000000LL + (int64_t)ts.tv_nsec;
}

typedef struct {
    long mismatch_worlds;
    long mismatch_fields;
    int first_world;
    int first_body;
    const char *first_field;
    uint32_t first_scalar;
    uint32_t first_packed;
} Compare;

static Compare compare_worlds(const World *a, const World *b, int count) {
    Compare r = {0, 0, -1, -1, "", 0, 0};
    for (int w = 0; w < count; w++) {
        int world_bad = 0;
        if (f32_bits(a[w].gravity_x) != f32_bits(b[w].gravity_x)) {
            world_bad = 1;
            r.mismatch_fields++;
            if (r.first_world < 0) {
                r.first_world = w;
                r.first_body = -1;
                r.first_field = "gravity_x";
                r.first_scalar = f32_bits(a[w].gravity_x);
                r.first_packed = f32_bits(b[w].gravity_x);
            }
        }
        for (int i = 0; i < E07_BODIES; i++) {
            const struct { const char *name; float va; float vb; } fields[] = {
                {"px", a[w].bodies[i].px, b[w].bodies[i].px},
                {"py", a[w].bodies[i].py, b[w].bodies[i].py},
                {"vx", a[w].bodies[i].vx, b[w].bodies[i].vx},
                {"vy", a[w].bodies[i].vy, b[w].bodies[i].vy},
                {"radius", a[w].bodies[i].radius, b[w].bodies[i].radius},
                {"inv_mass", a[w].bodies[i].inv_mass, b[w].bodies[i].inv_mass},
                {"restitution", a[w].bodies[i].restitution, b[w].bodies[i].restitution},
            };
            for (size_t f = 0; f < sizeof(fields) / sizeof(fields[0]); f++) {
                if (f32_bits(fields[f].va) != f32_bits(fields[f].vb)) {
                    world_bad = 1;
                    r.mismatch_fields++;
                    if (r.first_world < 0) {
                        r.first_world = w;
                        r.first_body = i;
                        r.first_field = fields[f].name;
                        r.first_scalar = f32_bits(fields[f].va);
                        r.first_packed = f32_bits(fields[f].vb);
                    }
                }
            }
        }
        if (world_bad) r.mismatch_worlds++;
    }
    return r;
}

static void print_compare(FILE *out, const Compare *c, int count) {
    long matched = count - c->mismatch_worlds;
    fprintf(out, "matched_worlds=%ld/%d mismatch_worlds=%ld mismatch_fields=%ld\n",
            matched, count, c->mismatch_worlds, c->mismatch_fields);
    if (c->first_world >= 0) {
        fprintf(out,
                "first_mismatch_world=%d body=%d field=%s scalar_bits=0x%08" PRIx32
                " packed_bits=0x%08" PRIx32 "\n",
                c->first_world, c->first_body, c->first_field, c->first_scalar,
                c->first_packed);
    }
}

int main(int argc, char **argv) {
    int copies = E07_DEFAULT_COPIES;
    int ticks = E07_DEFAULT_TICKS;
    int trials = 30;
    int warmup = 3;
    int csv = 0;
    int verify_only = 0;
    int mutant_expect_fail = 0;
    const char *layout = "sorted";

    for (int i = 1; i < argc; i++) {
        if (strcmp(argv[i], "--copies") == 0 && i + 1 < argc) {
            copies = atoi(argv[++i]);
        } else if (strcmp(argv[i], "--ticks") == 0 && i + 1 < argc) {
            ticks = atoi(argv[++i]);
        } else if (strcmp(argv[i], "--trials") == 0 && i + 1 < argc) {
            trials = atoi(argv[++i]);
        } else if (strcmp(argv[i], "--warmup") == 0 && i + 1 < argc) {
            warmup = atoi(argv[++i]);
        } else if (strcmp(argv[i], "--layout") == 0 && i + 1 < argc) {
            layout = argv[++i];
        } else if (strcmp(argv[i], "--csv") == 0) {
            csv = 1;
        } else if (strcmp(argv[i], "--verify-only") == 0) {
            verify_only = 1;
        } else if (strcmp(argv[i], "--mutant-expect-fail") == 0) {
            mutant_expect_fail = 1;
        } else {
            fprintf(stderr, "unknown argument: %s\n", argv[i]);
            return 2;
        }
    }
    if (strcmp(layout, "sorted") != 0 && strcmp(layout, "interleaved") != 0) {
        fprintf(stderr, "unknown layout: %s\n", layout);
        return 2;
    }
    if (strcmp(layout, "interleaved") == 0 && copies % 4 != 0) {
        fprintf(stderr, "interleaved layout requires multiple of 4 copies\n");
        return 2;
    }
    if (copies <= 0 || ticks <= 0 || trials < 0 || warmup < 0) {
        fprintf(stderr, "bad numeric argument\n");
        return 2;
    }

    World *init = (World *)malloc((size_t)copies * sizeof(World));
    World *scalar_ref = (World *)malloc((size_t)copies * sizeof(World));
    World *packed_out = (World *)malloc((size_t)copies * sizeof(World));
    World *scalar_out = (World *)malloc((size_t)copies * sizeof(World));
    if (!init || !scalar_ref || !packed_out || !scalar_out) {
        fprintf(stderr, "allocation failed\n");
        return 2;
    }
    build_worlds(init, copies);
    if (strcmp(layout, "interleaved") == 0) {
        // Same 1,000 copies, but each 4-lane group mixes four distant
        // gravity_x classes (-3..+3) instead of four neighbouring values.
        World *permuted = (World *)malloc((size_t)copies * sizeof(World));
        if (!permuted) {
            fprintf(stderr, "allocation failed\n");
            return 2;
        }
        int quarter = copies / 4;
        for (int i = 0; i < copies; i++) {
            int lane = i % 4;
            int group = i / 4;
            permuted[i] = init[lane * quarter + group];
        }
        memcpy(init, permuted, (size_t)copies * sizeof(World));
        free(permuted);
        // Rebuild sorted source checksum? Not needed: the multiset of worlds
        // is unchanged and scalar/packed both read this exact order.
    }

    scalar_run_all(init, copies, ticks, scalar_ref);
    // Passing control: scalar rerun is deterministic.
    scalar_run_all(init, copies, ticks, scalar_out);
    Compare self = compare_worlds(scalar_ref, scalar_out, copies);
    if (self.mismatch_worlds != 0) {
        fprintf(stderr, "CONTROL FAILED: scalar rerun differed\n");
        print_compare(stderr, &self, copies);
        return 1;
    }

    packed_run_all(init, copies, ticks, packed_out);
    Compare cmp = compare_worlds(scalar_ref, packed_out, copies);
    FILE *info = csv ? stderr : stdout;
    print_compare(info, &cmp, copies);
    fprintf(info, "layout=%s scalar_state_fnv64=0x%016" PRIx64 "\n", layout,
            fnv1a64_bytes(scalar_ref, (size_t)copies * sizeof(World)));
    if (mutant_expect_fail) {
        if (cmp.mismatch_worlds == 0) {
            fprintf(stderr, "CONTROL FAILED: mutant produced no mismatches\n");
            return 1;
        }
        fprintf(stderr, "CONTROL PASSED: mutant detected with %ld mismatched worlds\n",
                cmp.mismatch_worlds);
        return 0;
    }
    if (cmp.mismatch_worlds != 0) {
        fprintf(stderr, "VERIFY FAILED: packed output differs from scalar\n");
        return 1;
    }
    if (verify_only) {
        printf("VERIFY PASSED: %d/%d copies bit-exact, ticks=%d layout=%s\n", copies,
               copies, ticks, layout);
#ifdef E07_STATS
        packed_stats_print();
#endif
        return 0;
    }

    // Warmup (alternating order), then paired trials with balanced order.
    for (int w = 0; w < warmup; w++) {
        if (w % 2 == 0) {
            scalar_run_all(init, copies, ticks, scalar_out);
            packed_run_all(init, copies, ticks, packed_out);
        } else {
            packed_run_all(init, copies, ticks, packed_out);
            scalar_run_all(init, copies, ticks, scalar_out);
        }
        if (compare_worlds(scalar_out, packed_out, copies).mismatch_worlds != 0) {
            fprintf(stderr, "VERIFY FAILED during warmup\n");
            return 1;
        }
    }

    if (csv) {
        printf("trial,order,scalar_ns,packed_ns,speedup\n");
    }
    int64_t *scalar_samples = (int64_t *)malloc((size_t)trials * sizeof(int64_t));
    int64_t *packed_samples = (int64_t *)malloc((size_t)trials * sizeof(int64_t));
    if (!scalar_samples || !packed_samples) {
        fprintf(stderr, "allocation failed\n");
        return 2;
    }
    for (int t = 0; t < trials; t++) {
        int scalar_first = (t % 2 == 0);
        int64_t t0;
        int64_t t1;
        int64_t t2;
        if (scalar_first) {
            t0 = now_ns();
            scalar_run_all(init, copies, ticks, scalar_out);
            t1 = now_ns();
            packed_run_all(init, copies, ticks, packed_out);
            t2 = now_ns();
        } else {
            t0 = now_ns();
            packed_run_all(init, copies, ticks, packed_out);
            t1 = now_ns();
            scalar_run_all(init, copies, ticks, scalar_out);
            t2 = now_ns();
        }
        int64_t scalar_ns = scalar_first ? (t1 - t0) : (t2 - t1);
        int64_t packed_ns = scalar_first ? (t2 - t1) : (t1 - t0);
        scalar_samples[t] = scalar_ns;
        packed_samples[t] = packed_ns;
        if (compare_worlds(scalar_out, packed_out, copies).mismatch_worlds != 0) {
            fprintf(stderr, "VERIFY FAILED during trial %d\n", t);
            return 1;
        }
        if (csv) {
            printf("%d,%s,%" PRId64 ",%" PRId64 ",%.6f\n", t,
                   scalar_first ? "scalar_first" : "packed_first", scalar_ns,
                   packed_ns, (double)scalar_ns / (double)packed_ns);
        }
    }

    if (!csv) {
        printf("trials=%d warmup=%d copies=%d ticks=%d layout=%s\n", trials, warmup,
               copies, ticks, layout);
        for (int t = 0; t < trials; t++) {
            printf("sample,%d,%" PRId64 ",%" PRId64 ",%.6f\n", t,
                   scalar_samples[t], packed_samples[t],
                   (double)scalar_samples[t] / (double)packed_samples[t]);
        }
    }
    free(scalar_samples);
    free(packed_samples);
    free(init);
    free(scalar_ref);
    free(packed_out);
    free(scalar_out);
    return 0;
}
