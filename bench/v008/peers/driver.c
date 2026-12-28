// Identical out-of-line calls for each implementation. No cross-module LTO.
#define _POSIX_C_SOURCE 200809L
#include "dispatch_score.h"
#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>

static uint64_t monotonic_ns(void) {
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts)) exit(3);
    return (uint64_t)ts.tv_sec * 1000000000u + ts.tv_nsec;
}

int main(void) {
    Point *points = calloc(100003, sizeof *points);
    if (!points) return 2;
    uint32_t n, queries;
    while (scanf("%" SCNu32 " %" SCNu32, &n, &queries) == 2) {
        if (n > 100003 || queries > 1000) return 4;
        for (uint32_t i = 0; i < n; i++) {
            Point *p = points + i;
            if (scanf("%" SCNu32 " %" SCNu32 " %" SCNu32 " %" SCNu32 " %" SCNu32,
                      &p->id, &p->x, &p->y, &p->capacity, &p->closed) != 5) return 5;
        }
        for (uint32_t i = 0; i < queries; i++) {
            Query q;
            if (scanf("%" SCNu32 " %" SCNu32 " %" SCNu32,
                      &q.x, &q.y, &q.radiusSquared) != 3) return 6;
            Rank rank = { UINT32_MAX, 0 };
            const uint64_t start = monotonic_ns();
            for (uint32_t j = 0; j < n; j++)
                rank = best(rank, score(points[j], q));
            uint64_t elapsed = monotonic_ns() - start;
            printf("%" PRIu32 " %" PRIu32 " %" PRIu64 "\n", rank.distance, rank.id, elapsed);
        }
    }
    free(points);
    return feof(stdin) ? 0 : 7;
}
