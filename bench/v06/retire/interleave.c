// Same-process W2 comparison. Compile against matching generated C headers.
// Load both libraries locally so calls and destructors stay with their owner.
#define _POSIX_C_SOURCE 200809L
#ifdef RETIRE_COLUMNS
#include "w2_columns_filter.h"
typedef ColumnsWorld World;
#else
#include "w2_stable_filter.h"
typedef FilterWorld World;
#endif
#include <dlfcn.h>
#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>

#ifndef RETIRE_CLOCK
#define RETIRE_CLOCK CLOCK_MONOTONIC
#endif


typedef struct {
    void (*init)(World *, uint32_t, uint32_t, uint32_t, uint32_t);
    void (*filter)(World *);
    int32_t (*checksum)(World *);
    void (*destroy)(World *);
    int32_t (*combined)(uint32_t, uint32_t, uint32_t, uint32_t);
} Api;

static Api load(const char *path) {
    void *lib = dlopen(path, RTLD_NOW | RTLD_LOCAL);
    if (!lib) { fprintf(stderr, "%s\n", dlerror()); exit(1); }
    Api api = {
#ifdef RETIRE_COLUMNS
        dlsym(lib, "w2_columns_init_into"), dlsym(lib, "w2_columns_filter_only"),
        dlsym(lib, "w2_columns_checksum"), dlsym(lib, "slime_columnsworld_destroy"),
        dlsym(lib, "w2_columns_combined")
#else
        dlsym(lib, "w2_init_plain_into"), dlsym(lib, "w2_filter_only"),
        dlsym(lib, "w2_checksum_plain"), dlsym(lib, "slime_filterworld_destroy"),
        dlsym(lib, "w2_combined")
#endif
    };
    if (!api.init || !api.filter || !api.checksum || !api.destroy || !api.combined) {
        fprintf(stderr, "Missing W2 export in %s\n", path);
        exit(1);
    }
    return api;
}

static uint64_t now_ns(void) {
    struct timespec ts;
    if (clock_gettime(RETIRE_CLOCK, &ts)) abort();
    return (uint64_t)ts.tv_sec * 1000000000 + ts.tv_nsec;
}

int main(int argc, char **argv) {
    if (argc != 3) return 1;
    Api libs[] = { load(argv[1]), load(argv[2]) };
    uint32_t n, pct, pattern, seed, first;
    int32_t expected;
    while (scanf("%" SCNu32 " %" SCNu32 " %" SCNu32 " %" SCNu32 " %" SCNu32 " %" SCNd32,
                 &n, &pct, &pattern, &seed, &first, &expected) == 6) {
        if (first > 1) return 1;
        uint64_t filter[2], combined[2];
        for (int i = 0; i < 2; ++i) {
            int k = i ^ first;
            Api api = libs[k];
            World w = {0};
            api.init(&w, n, pct, pattern, seed);
            uint64_t start = now_ns();
            api.filter(&w);
            filter[k] = now_ns() - start;
            if (api.checksum(&w) != expected) return 2;
            api.destroy(&w);
        }
        for (int i = 0; i < 2; ++i) {
            int k = i ^ first;
            uint64_t start = now_ns();
            int32_t result = libs[k].combined(n, pct, pattern, seed);
            combined[k] = now_ns() - start;
            if (result != expected) return 3;
        }
        printf("%" PRIu64 " %" PRIu64 " %" PRIu64 " %" PRIu64 "\n",
               filter[0], filter[1], combined[0], combined[1]);
    }
    return feof(stdin) ? 0 : 1;
}
