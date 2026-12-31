// Timing and heap snapshots are taken by both native audio verifiers.
#pragma once
#include <stdint.h>
#include <stdatomic.h>
#ifndef _WIN32
#include <sched.h>
#endif
#include <stdio.h>
#include <stdlib.h>
#include <time.h>
#if defined(__APPLE__)
#include <malloc/malloc.h>
#elif defined(_WIN32)
#include <windows.h>
#else
#include <malloc.h>
#endif

static inline uint64_t now_ns(void) {
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) {
        perror("clock_gettime");
        exit(1);
    }
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}

static inline int64_t alloc_bytes_in_use(void) {
#if defined(__APPLE__)
    malloc_statistics_t st = { 0 };
    malloc_zone_statistics(NULL, &st);
    return (int64_t)st.blocks_in_use;
#elif defined(_WIN32)
    // The CRT uses the process heap. Walk it only outside the timed loop.
    HANDLE heap = GetProcessHeap();
    if (!heap || !HeapLock(heap)) {
        fputs("cannot lock the process heap for audio allocation checks\n", stderr);
        exit(1);
    }
    PROCESS_HEAP_ENTRY entry = {0};
    int64_t used = 0;
    while (HeapWalk(heap, &entry)) {
        if (entry.wFlags & PROCESS_HEAP_ENTRY_BUSY) used += entry.cbData;
    }
    DWORD status = GetLastError();
    if (!HeapUnlock(heap) || status != ERROR_NO_MORE_ITEMS) {
        fputs("cannot enumerate the process heap for audio allocation checks\n", stderr);
        exit(1);
    }
    return used;
#elif defined(__GLIBC__) && (__GLIBC__ > 2 || (__GLIBC__ == 2 && __GLIBC_MINOR__ >= 33))
    struct mallinfo2 mi = mallinfo2();
    return (int64_t)mi.uordblks;
#else
    return 0;
#endif
}

// Start heap accounting only once all thread creation and initialization is complete.
static inline void wait_for_workers(_Atomic uint32_t *running, uint32_t expected) {
    while (atomic_load_explicit(running, memory_order_acquire) != expected) {
#ifdef _WIN32
        Sleep(1);
#else
        sched_yield();
#endif
    }
}

// Formatting a diagnostic can itself allocate. Use the original block order
// after the final heap snapshot and before sorting the timings for percentiles.
static inline uint32_t report_underruns(const char *host, const char *kind, const uint64_t *lat_ns,
                                        uint32_t blocks, uint64_t period_ns) {
    uint32_t count = 0;
    for (uint32_t b = 0; b < blocks; b++) {
        if (lat_ns[b] < period_ns) continue;
        if (++count <= 10u) {
            fprintf(stderr, "[%s:%s] GLITCH block=%u dt=%.3fus period=%.3fus\n", host, kind, b,
                    (double)lat_ns[b] / 1000.0, (double)period_ns / 1000.0);
        }
    }
    return count;
}
