/*
 * Paired -O2 microbenchmarks comparing all four L13 raised-bar systems
 * (allocator, lock-free SPSC queue, 4-level page table, MMIO serial driver)
 * built with `slime_primitives.h` (SLIME_PRIM_DEBUG=0) against plain C11.
 */

#define _POSIX_C_SOURCE 200809L
#define SLIME_PRIM_DEBUG 0

#include <stdalign.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#include "slime_primitives.h"

static uint64_t now_ns(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}

static volatile uint64_t g_sink = 0;

/* 1. Allocator: bump arena fast path vs plain C pointer bump */
static uint64_t bench_alloc_plain(uint8_t *buf, size_t cap, int iters) {
    uint64_t sum = 0;
    for (int r = 0; r < iters; r++) {
        size_t off = 0;
        for (int i = 0; i < 64; i++) {
            size_t next = (off + 63u) & ~63u;
            if (next + 64u > cap) {
                break;
            }
            buf[next] = (uint8_t)(i + r);
            sum += buf[next];
            off = next + 64u;
        }
    }
    return sum;
}

static uint64_t bench_alloc_slime(SlimeBump * __restrict bump, int iters) {
    uint64_t sum = 0;
    uint8_t * __restrict base = bump->base;
    size_t cap = bump->cap;
    size_t high_water = bump->high_water;
    size_t last_off = 0;
    for (int r = 0; r < iters; r++) {
        size_t off = 0;
        for (int i = 0; i < 64; i++) {
            size_t start = 0;
            size_t next = slime_prim_bump_next_offset(cap, off, 64u, 64u, &start);
            if (next == (size_t)-1) {
                break;
            }
            base[start] = (uint8_t)(i + r);
            sum += base[start];
            off = next;
        }
        if (off > high_water) {
            high_water = off;
        }
        last_off = off;
    }
    bump->offset = last_off;
    bump->high_water = high_water;
    return sum;
}

/* 2. Lock-free SPSC queue */
typedef struct PlainRing {
    uint64_t slots[1024];
    alignas(64) uint32_t head;
    alignas(64) uint32_t tail;
} PlainRing;

static uint64_t bench_spsc_plain(PlainRing *r, int ops) {
    r->head = 0;
    r->tail = 0;
    uint64_t sum = 0;
    for (int i = 0; i < ops; i++) {
        uint32_t h = __atomic_load_n(&r->head, __ATOMIC_RELAXED);
        r->slots[h & 1023u] = (uint64_t)i;
        __atomic_store_n(&r->head, h + 1u, __ATOMIC_RELEASE);
        uint32_t t = __atomic_load_n(&r->tail, __ATOMIC_RELAXED);
        sum += r->slots[t & 1023u];
        __atomic_store_n(&r->tail, t + 1u, __ATOMIC_RELEASE);
    }
    return sum;
}

static uint64_t bench_spsc_slime(PlainRing *r, int ops) {
    r->head = 0;
    r->tail = 0;
    uint64_t sum = 0;
    for (int i = 0; i < ops; i++) {
        uint32_t h = slime_prim_atomic_load_u32_fast(&r->head, SLIME_ORDER_RELAXED);
        r->slots[h & 1023u] = (uint64_t)i;
        slime_prim_atomic_store_u32_fast(&r->head, h + 1u, SLIME_ORDER_RELEASE);
        uint32_t t = slime_prim_atomic_load_u32_fast(&r->tail, SLIME_ORDER_RELAXED);
        sum += r->slots[t & 1023u];
        slime_prim_atomic_store_u32_fast(&r->tail, t + 1u, SLIME_ORDER_RELEASE);
    }
    return sum;
}

/* 3. 4-level page table walk */
typedef struct PT {
    alignas(4096) uint64_t e[512];
} PT;

static uint64_t bench_pt_plain(const PT *pml4, int iters) {
    uint64_t sum = 0;
    for (int i = 0; i < iters; i++) {
        uint64_t va = 0x400000ULL + ((uint64_t)(i & 63) << 12);
        const PT *c = pml4;
        c = (const PT *)(uintptr_t)((c->e[(va >> 39) & 0x1FFu] >> 12) << 12);
        c = (const PT *)(uintptr_t)((c->e[(va >> 30) & 0x1FFu] >> 12) << 12);
        c = (const PT *)(uintptr_t)((c->e[(va >> 21) & 0x1FFu] >> 12) << 12);
        uint64_t pte = c->e[(va >> 12) & 0x1FFu];
        sum += (pte & 0x000FFFFFFFFFF000ULL) | (va & 0xFFFULL);
    }
    return sum;
}

static uint64_t bench_pt_slime(const PT *pml4, int iters) {
    uint64_t sum = 0;
    for (int i = 0; i < iters; i++) {
        uint64_t va = 0x400000ULL + ((uint64_t)(i & 63) << 12);
        const PT *c = pml4;
        c = (const PT *)(uintptr_t)(slime_prim_bf_get_u64_fast(c->e[(va >> 39) & 0x1FFu], 12, 40) << 12);
        c = (const PT *)(uintptr_t)(slime_prim_bf_get_u64_fast(c->e[(va >> 30) & 0x1FFu], 12, 40) << 12);
        c = (const PT *)(uintptr_t)(slime_prim_bf_get_u64_fast(c->e[(va >> 21) & 0x1FFu], 12, 40) << 12);
        uint64_t pte = c->e[(va >> 12) & 0x1FFu];
        sum += (slime_prim_bf_get_u64_fast(pte, 12, 40) << 12) | (va & 0xFFFULL);
    }
    return sum;
}

/* 4. Serial driver volatile MMIO loop */
static uint64_t bench_uart_plain(volatile uint8_t *regs, int ops) {
    uint64_t sum = 0;
    for (int i = 0; i < ops; i++) {
        regs[0] = (uint8_t)i;
        sum += regs[0];
    }
    return sum;
}

static uint64_t bench_uart_slime(SlimeMmioRegion mm, int ops) {
    uint64_t sum = 0;
    for (int i = 0; i < ops; i++) {
        slime_prim_mmio_write_u8_fast(mm, 0, (uint8_t)i);
        sum += slime_prim_mmio_read_u8_fast(mm, 0);
    }
    return sum;
}

static void report(const char *name, uint64_t plain_ns, uint64_t slime_ns, uint64_t ops, uint64_t c1, uint64_t c2) {
    if (c1 != c2) {
        fprintf(stderr, "CHECKSUM MISMATCH in %s: %llu vs %llu\n",
                name, (unsigned long long)c1, (unsigned long long)c2);
        exit(1);
    }
    double p_op = (double)plain_ns / (double)ops;
    double s_op = (double)slime_ns / (double)ops;
    double ratio = (p_op > 0.0) ? (s_op / p_op) : 1.0;
    printf("%-16s  plain=%6.2f ns/op  slime_prim=%6.2f ns/op  ratio=%.3fx  checksum=%llu\n",
           name, p_op, s_op, ratio, (unsigned long long)c1);
}

int main(void) {
    alignas(64) uint8_t abuf[4096];
    SlimeBump bump;
    slime_bump_init(&bump, abuf, sizeof(abuf));

    int alloc_iters = 50000;
    uint64_t t0 = now_ns();
    uint64_t cp = bench_alloc_plain(abuf, bump.cap, alloc_iters);
    uint64_t t1 = now_ns();
    uint64_t cs = bench_alloc_slime(&bump, alloc_iters);
    uint64_t t2 = now_ns();
    g_sink += cp + cs;
    report("allocator", t1 - t0, t2 - t1, (uint64_t)alloc_iters * 64ULL, cp, cs);

    PlainRing *ring = (PlainRing *)calloc(1, sizeof(PlainRing));
    int qops = 2000000;
    t0 = now_ns();
    cp = bench_spsc_plain(ring, qops);
    t1 = now_ns();
    cs = bench_spsc_slime(ring, qops);
    t2 = now_ns();
    g_sink += cp + cs;
    report("lockfree_spsc", t1 - t0, t2 - t1, (uint64_t)qops, cp, cs);
    free(ring);

    PT *pages = NULL;
    if (posix_memalign((void **)&pages, 4096, 4 * sizeof(PT)) != 0) {
        return 1;
    }
    memset(pages, 0, 4 * sizeof(PT));
    pages[0].e[0] = ((uint64_t)(uintptr_t)&pages[1]) | 3ULL;
    pages[1].e[0] = ((uint64_t)(uintptr_t)&pages[2]) | 3ULL;
    pages[2].e[2] = ((uint64_t)(uintptr_t)&pages[3]) | 3ULL;
    for (int i = 0; i < 64; i++) {
        pages[3].e[i] = (0x800000ULL + ((uint64_t)i << 12)) | 3ULL;
    }
    int pt_iters = 5000000;
    t0 = now_ns();
    cp = bench_pt_plain(&pages[0], pt_iters);
    t1 = now_ns();
    cs = bench_pt_slime(&pages[0], pt_iters);
    t2 = now_ns();
    g_sink += cp + cs;
    report("page_table", t1 - t0, t2 - t1, (uint64_t)pt_iters, cp, cs);
    free(pages);

    alignas(8) volatile uint8_t regs[8] = {0};
    SlimeMmioRegion mm;
    slime_prim_mmio_init(&mm, regs, sizeof(regs));
    int uops = 5000000;
    t0 = now_ns();
    cp = bench_uart_plain(regs, uops);
    t1 = now_ns();
    cs = bench_uart_slime(mm, uops);
    t2 = now_ns();
    g_sink += cp + cs;
    report("serial_mmio", t1 - t0, t2 - t1, (uint64_t)uops, cp, cs);
    return 0;
}
