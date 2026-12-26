// Compare two independently built W2 libraries on short repeating patterns.
// Report both times only after checking every surviving field bit.
#define _POSIX_C_SOURCE 200809L
#include "w2_stable_filter.h"
#include <dlfcn.h>
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#ifndef RETIRE_CLOCK
#define RETIRE_CLOCK CLOCK_MONOTONIC
#endif

typedef void (*Filter)(FilterWorld *);
typedef void (*Init)(FilterWorld *, uint32_t, uint32_t, uint32_t, uint32_t);
typedef void (*Free)(FilterWorld *);
typedef uint32_t (*Bits)(FilterWorld *, SlimeMutSlice_U32);
static uint64_t now(void) {
    struct timespec t;
    if (clock_gettime(RETIRE_CLOCK, &t))
        abort();
    return t.tv_sec * 1000000000ull + t.tv_nsec;
}
int main(int argc, char **argv) {
    if (argc != 3)
        return 1;
    enum { N = 50000 };
    Filter filter[2];
    Init init[2];
    Free destroy[2];
    Bits bits[2];
    for (int i = 0; i < 2; i++) {
        void *lib = dlopen(argv[i + 1], RTLD_LOCAL | RTLD_NOW);
        if (!lib)
            return 2;
        filter[i] = dlsym(lib, "w2_filter_only");
        init[i] = dlsym(lib, "w2_init_plain_into");
        destroy[i] = dlsym(lib, "slime_filterworld_destroy");
        bits[i] = dlsym(lib, "w2_field_bits");
        if (!filter[i] || !init[i] || !bits[i] || !destroy[i])
            return 2;
    }
    static uint32_t out[2][N * 5];
    for (int mode = 0; mode < 2; mode++)
        for (int period = 2; period <= 16; period++)
            for (int block = 0; block < 30; block++) {
                uint32_t n[2];
                uint64_t ns[2];
                for (int j = 0; j < 2; j++) {
                    int i = j ^ (block & 1);
                    FilterWorld w = {0};
                    init[i](&w, N, 100, 0, block + 1);
                    void **cols;
                    memcpy(&cols, &w, sizeof cols);
                    float *life = cols[2];
                    for (int k = 0; k < N; k++) {
                        unsigned phase = (k + block) % period;
                        unsigned alive = mode ? (0x5c759e31u >> phase) & 1 : phase % 2;
                        life[k] = alive ? 2.f : 0.05f;
                    }
                    uint64_t t = now();
                    filter[i](&w);
                    ns[i] = now() - t;
                    n[i] = bits[i](&w, (SlimeMutSlice_U32){out[i], N * 5});
                    destroy[i](&w);
                }
                if (n[0] != n[1] || memcmp(out[0], out[1], 4 * n[0]))
                    return 3;
                printf("%d %d %d %" PRIu64 " %" PRIu64 "\n", mode, period, block, ns[0], ns[1]);
            }
}
