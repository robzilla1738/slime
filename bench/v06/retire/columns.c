// W2 without handles. Compare every surviving float before timing the same
// inputs. The three combined calls use each language's original owned storage.
#define _POSIX_C_SOURCE 200809L
#include "w2_columns_filter.h"
#include "blood_w2_stable_filter.h"
#include <assert.h>
#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#ifdef NDEBUG
#error "This comparison requires assertions"
#endif

extern void *rust_w2_scalar_soa_new(uint32_t, uint32_t, uint32_t, uint32_t);
extern void rust_w2_scalar_soa_filter(void *);
extern int32_t rust_w2_scalar_soa_checksum(const void *);
extern void rust_w2_scalar_soa_free(void *);
extern uint32_t rust_w2_scalar_soa_field_bits(const void *, uint32_t *, uint32_t);
extern int32_t rust_w2_scalar_soa_combined(uint32_t, uint32_t, uint32_t, uint32_t);

typedef struct { uint32_t n, pct, pattern, seed, live; int32_t checksum; } Input;
typedef struct { void **fields; uint32_t len, capacity; } Layout;
_Static_assert(sizeof(Layout) == sizeof(ColumnsWorld), "check Slime column layout");
enum { SLIME, RUST, BLOOD, N = 50000 };

static uint64_t now(void) {
    struct timespec t;
    assert(clock_gettime(CLOCK_MONOTONIC_RAW, &t) == 0);
    return (uint64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}

static uint32_t word(const void *base, size_t index) {
    uint32_t bits;
    memcpy(&bits, (const char *)base + index * sizeof bits, sizeof bits);
    return bits;
}

static uint64_t filter(Input in, int variant, uint32_t *bits) {
    const uint32_t n = in.n;
    if (variant == SLIME) {
        ColumnsWorld w = {0};
        w2_columns_init_into(&w, n, in.pct, in.pattern, in.seed);
        uint64_t start = now();
        w2_columns_filter_only(&w);
        uint64_t elapsed = now() - start;
        assert(w2_columns_checksum(&w) == in.checksum);
        Layout layout;
        memcpy(&layout, &w, sizeof layout);
        assert(layout.len == in.live && layout.capacity >= n);
        if (bits) {
            for (size_t i = 0; i < in.live; i++) {
                for (size_t j = 0; j < 4; j++)
                    bits[5*i+j] = word(layout.fields[j/2], 2*i + j%2);
                bits[5*i+4] = word(layout.fields[2], i);
            }
        }
        slime_columnsworld_destroy(&w);
        return elapsed;
    }
    if (variant == RUST) {
        void *w = rust_w2_scalar_soa_new(n, in.pct, in.pattern, in.seed);
        assert(w);
        uint64_t start = now();
        rust_w2_scalar_soa_filter(w);
        uint64_t elapsed = now() - start;
        assert(rust_w2_scalar_soa_checksum(w) == in.checksum);
        if (bits) assert(rust_w2_scalar_soa_field_bits(w, bits, 5*n) == 5*in.live);
        rust_w2_scalar_soa_free(w);
        return elapsed;
    }
    assert(variant == BLOOD);
    float *a[5];
    for (size_t j = 0; j < 5; j++) {
        a[j] = malloc(n * sizeof(float));
        assert(a[j]);
    }
#define SLICES a[0], n, a[1], n, a[2], n, a[3], n, a[4], n
    blood_w2_scalar_soa_init(SLICES, in.pct, in.pattern, in.seed);
    assert(!blood_last_trap_code());
    uint64_t start = now();
    uint32_t live = blood_w2_scalar_soa_filter(SLICES);
    uint64_t elapsed = now() - start;
    assert(!blood_last_trap_code() && live == in.live);
    assert(blood_w2_scalar_soa_checksum(SLICES, live) == in.checksum);
    assert(!blood_last_trap_code());
#undef SLICES
    if (bits) {
        for (size_t i = 0; i < live; i++)
            for (size_t j = 0; j < 5; j++) bits[5*i+j] = word(a[j], i);
    }
    for (size_t j = 0; j < 5; j++) free(a[j]);
    return elapsed;
}

static uint64_t combined(Input in, int variant) {
    static int32_t (*const run[])(uint32_t, uint32_t, uint32_t, uint32_t) = {
        w2_columns_combined, rust_w2_scalar_soa_combined, blood_w2_scalar_soa_combined
    };
    uint64_t start = now();
    int32_t value = run[variant](in.n, in.pct, in.pattern, in.seed);
    uint64_t elapsed = now() - start;
    assert(value == in.checksum && !blood_last_trap_code());
    return elapsed;
}

int main(void) {
    static const int orders[][3] = {
        {SLIME,RUST,BLOOD}, {SLIME,BLOOD,RUST}, {RUST,SLIME,BLOOD},
        {RUST,BLOOD,SLIME}, {BLOOD,SLIME,RUST}, {BLOOD,RUST,SLIME},
    };
    static uint32_t reference[5*N], actual[5*N];
    Input in;
    assert(blood_thread_enter() == 0);
    for (unsigned block = 0;; block++) {
        int fields = scanf("%" SCNu32 " %" SCNu32 " %" SCNu32 " %" SCNu32 " %" SCNu32 " %" SCNd32,
                           &in.n, &in.pct, &in.pattern, &in.seed, &in.live, &in.checksum);
        if (fields == EOF) break;
        assert(fields == 6 && in.n == N && in.live <= in.n);
        filter(in, RUST, reference);
        for (int v = SLIME; v <= BLOOD; v++) {
            if (v != RUST) {
                filter(in, v, actual);
                assert(!memcmp(reference, actual, in.live * 5 * sizeof(uint32_t)));
            }
            combined(in, v);
        }
        for (unsigned k = 0; k < 6; k++) {
            unsigned order = (block + k) % 6;
            uint64_t times[2][3];
            for (int j = 0; j < 2; j++) {
                int phase = (block + k + j) % 2;
                for (int i = 0; i < 3; i++) {
                    int v = orders[order][i];
                    times[phase][v] = phase ? combined(in, v) : filter(in, v, NULL);
                }
            }
            printf("%u %u", block, order);
            for (int j = 0; j < 2; j++)
                for (int v = 0; v < 3; v++) printf(" %" PRIu64, times[j][v]);
            putchar('\n');
        }
    }
    blood_thread_leave();
}
