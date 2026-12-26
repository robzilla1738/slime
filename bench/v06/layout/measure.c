#ifdef __APPLE__
#define _DARWIN_C_SOURCE
#endif
#define _POSIX_C_SOURCE 200809L
#include "w3_particles.h"
#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>
#include <time.h>

static uint64_t now(void) {
    struct timespec t;
    if (clock_gettime(CLOCK_MONOTONIC, &t)) abort();
    return (uint64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}

#ifdef __linux__
// getrusage can include the forked JS launcher before execve. Keep that
// counter and also report the high-water mark of the benchmark's own mm.
static uint64_t image_peak_bytes(void) {
    FILE *file = fopen("/proc/self/status", "r");
    if (!file) return 0;
    char line[256];
    uint64_t kib = 0;
    while (fgets(line, sizeof line, file)) {
        if (sscanf(line, "VmHWM: %" SCNu64 " kB", &kib) == 1) break;
    }
    fclose(file);
    return kib * 1024;
}
#endif

int main(int argc, char **argv) {
    if (argc != 5) return 2;
    const uint32_t n = strtoul(argv[2], NULL, 10);
    const uint32_t ticks = strtoul(argv[3], NULL, 10);
    const uint32_t seed = strtoul(argv[4], NULL, 10);
    if (strcmp(argv[1], "measure") == 0) {
        uint64_t start = now();
        int32_t checksum = w3_combined(n, ticks, seed);
        uint64_t ns = now() - start;
        struct rusage usage;
        if (getrusage(RUSAGE_SELF, &usage)) return 3;
        uint64_t bytes = usage.ru_maxrss;
#ifndef __APPLE__
        bytes *= 1024;
#endif
        printf("%" PRId32 " %" PRIu64 " %" PRIu64, checksum, ns, bytes);
#ifdef __linux__
        printf(" %" PRIu64, image_peak_bytes());
#endif
        putchar('\n');
        return 0;
    }
    ParticleWorld world = {0};
    w3_init_into(&world, n, seed);
    w3_update(&world, ticks);
    if (strcmp(argv[1], "checksum") == 0) {
        uint64_t start = now();
        int32_t sum = w3_checksum(&world);
        uint64_t ns = now() - start;
        slime_particleworld_destroy(&world);
        printf("%" PRId32 " %" PRIu64 "\n", sum, ns);
        return 0;
    }
    if (strcmp(argv[1], "reset") == 0) {
        w3_reset_in_place(&world, seed);
        w3_update(&world, ticks);
    }
    if (n > UINT32_MAX / 5) return 4;
    const uint32_t words = n * 5;
    uint32_t *out = calloc(words ? words : 1, sizeof(*out));
    if (!out) return 5;
    if (w3_field_bits(&world, (SlimeMutSlice_U32){out, words}) != words) return 6;
    slime_particleworld_destroy(&world);
    if (fwrite(out, sizeof(*out), words, stdout) != words) return 7;
    free(out);
}
