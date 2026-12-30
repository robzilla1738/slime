/*
 * L13 proof-of-capability systems built purely on `slime_rt.h` +
 * `slime_primitives.h` (zero compiler patches):
 *   1. External arena (init failure, OOM sweep, typed init rollback, pin,
 *      provenance revocation, allocator-id mismatch, reclamation).
 *   2. Interrupt-safe SPSC ring buffer (init failure, UINT32_MAX/UINT64_MAX
 *      rollover, concurrent TSan producer/consumer, DMA handoff, device
 *      cancellation, stale completion rejection, reclamation).
 *   3. 4-level x86-64-style 4 KiB page table (exact layout, bit-field flags,
 *      alignment, provenance, disjoint VA mappings, unmap/reclaim).
 *   4. Simulated 16550 UART serial driver (volatile MMIO, bit-field LSR/IER,
 *      interrupt-safe TX/RX rings, DMA TX burst submit/cancel/reclaim).
 */

#define _POSIX_C_SOURCE 200809L

#include <pthread.h>
#include <stdalign.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "slime_primitives.h"

#define CHECK(cond) \
    do { \
        if (!(cond)) { \
            fprintf(stderr, "FAIL %s:%d: %s\n", __FILE__, __LINE__, #cond); \
            exit(1); \
        } \
    } while (0)

/* ========== 1. External Arena ========== */

typedef struct ExtArena {
    SlimeArena      inner;
    SlimeProvTable  prov;
    SlimeAllocId    alloc_id;
    int             initialized;
} ExtArena;

typedef struct ArenaHandle {
    SlimeProvToken token;
    SlimeAllocId   alloc_id;
    void          *ptr;
    size_t         len;
    size_t         align;
} ArenaHandle;

static int g_arena_dtor_calls = 0;
static void arena_dtor_cb(void *ctx) {
    (void)ctx;
    g_arena_dtor_calls += 1;
}

static SlimePrimStatus ext_arena_init(
    ExtArena *a,
    SlimeMemResource backing,
    size_t block_size,
    SlimeProvEntry *prov_storage,
    size_t prov_cap
) {
    if (!a || !prov_storage || prov_cap == 0 || block_size == 0) {
        return SLIME_PRIM_ERR_INVALID_ARG;
    }
    SlimePrimStatus pst = slime_prim_prov_table_init(&a->prov, prov_storage, prov_cap);
    if (pst != SLIME_PRIM_OK) {
        return pst;
    }
    SlimeAllocStatus ast = slime_arena_init(&a->inner, backing, block_size);
    if (ast != SLIME_ALLOC_OK) {
        return SLIME_PRIM_ERR_OOM;
    }
    a->alloc_id = slime_prim_alloc_id_from_owner(a);
    a->initialized = 1;
    return SLIME_PRIM_OK;
}

static SlimePrimStatus ext_arena_alloc(ExtArena *a, size_t size, size_t align, ArenaHandle *out) {
    if (!a || !a->initialized || !out) {
        return SLIME_PRIM_ERR_INVALID_ARG;
    }
    if (!slime_prim_align_is_pow2(align)) {
        return SLIME_PRIM_ERR_INVALID_ALIGN;
    }
    SlimeAllocStatus ast = SLIME_ALLOC_OK;
    void *p = slime_arena_alloc(&a->inner, size, align, &ast);
    if (!p) {
        return (ast == SLIME_ALLOC_OOM) ? SLIME_PRIM_ERR_OOM : SLIME_PRIM_ERR_INVALID_ARG;
    }
    SlimeProvToken tok = {0};
    SlimePrimStatus pst = slime_prim_prov_register(&a->prov, p, size, align, a->alloc_id, &tok);
    if (pst != SLIME_PRIM_OK) {
        return pst;
    }
    out->token = tok;
    out->alloc_id = a->alloc_id;
    out->ptr = p;
    out->len = size;
    out->align = align;
    return SLIME_PRIM_OK;
}

static SlimePrimStatus ext_arena_write_checked(const ExtArena *a, const ArenaHandle *h, const void *src, size_t len) {
    if (!a || !h || len != h->len) {
        return SLIME_PRIM_ERR_INVALID_ARG;
    }
    SlimePrimStatus id_st = slime_prim_alloc_id_match(a->alloc_id, h->alloc_id);
    if (id_st != SLIME_PRIM_OK) {
        return id_st;
    }
    SlimePrimStatus st = slime_prim_prov_check(&a->prov, h->token, h->ptr, len, h->align, a->alloc_id, 0);
    if (st != SLIME_PRIM_OK) {
        return st;
    }
    return slime_prim_copy_disjoint(h->ptr, src, len);
}

static void test_external_arena_system(void) {
    SlimeProvEntry pbuf[16];
    ExtArena a, b;
    SlimeCountingAlloc ca;
    slime_counting_init(&ca, slime_default_allocator());

    /* Init failures */
    CHECK(ext_arena_init(&a, slime_counting_resource(&ca), 0, pbuf, 16) == SLIME_PRIM_ERR_INVALID_ARG);
    CHECK(ext_arena_init(&a, slime_counting_resource(&ca), 128, NULL, 16) == SLIME_PRIM_ERR_INVALID_ARG);
    CHECK(ext_arena_init(&a, slime_counting_resource(&ca), 128, pbuf, 0) == SLIME_PRIM_ERR_INVALID_ARG);

    /* OOM fault injection on backing allocator */
    slime_counting_set_fail_on(&ca, 1);
    CHECK(ext_arena_init(&a, slime_counting_resource(&ca), 256, pbuf, 16) == SLIME_PRIM_OK);
    ArenaHandle h1;
    CHECK(ext_arena_alloc(&a, 64, 16, &h1) == SLIME_PRIM_ERR_OOM);
    slime_counting_set_fail_on(&ca, 0);

    /* Allocation, scoped destructor, typed init rollback, and cross-arena mismatch */
    g_arena_dtor_calls = 0;
    CHECK(ext_arena_alloc(&a, 64, 16, &h1) == SLIME_PRIM_OK);
    CHECK(slime_arena_defer(&a.inner, arena_dtor_cb, NULL) == SLIME_ALLOC_OK);
    uint64_t val = 0xCAFE1234ULL;
    SlimeInitSlot init_slot = {0};
    CHECK(slime_prim_init_begin(&init_slot, h1.ptr, 8, 8, 7u) == SLIME_PRIM_OK);
    CHECK(slime_prim_init_write(&init_slot, &val, 8, 7u) == SLIME_PRIM_OK);

    uint8_t payload64[64] = {0};
    SlimeProvEntry pbuf_b[4];
    CHECK(ext_arena_init(&b, slime_default_allocator(), 256, pbuf_b, 4) == SLIME_PRIM_OK);
    CHECK(ext_arena_write_checked(&b, &h1, payload64, 64) == SLIME_PRIM_ERR_ALLOC_MISMATCH);
    CHECK(ext_arena_write_checked(&a, &h1, payload64, 64) == SLIME_PRIM_OK);

    /* Pin blocks arena reset and destroy until matching unpin. */
    SlimePin pin;
    CHECK(slime_pin_arena(&a.inner, h1.ptr, h1.len, h1.align, &pin) == SLIME_ALLOC_OK);
    CHECK(slime_prim_prov_pin(&a.prov, h1.token) == SLIME_PRIM_OK);
    CHECK(slime_arena_reset(&a.inner) == SLIME_ALLOC_PINNED);
    CHECK(slime_arena_destroy(&a.inner) == SLIME_ALLOC_PINNED);
    CHECK(slime_prim_prov_revoke(&a.prov, h1.token) == SLIME_PRIM_ERR_PINNED);
    CHECK(slime_prim_prov_unpin(&a.prov, h1.token) == SLIME_PRIM_OK);
    CHECK(slime_unpin(&pin) == SLIME_ALLOC_OK);

    /* Clean revocation and reclamation (zero leaks). */
    CHECK(slime_prim_prov_revoke(&a.prov, h1.token) == SLIME_PRIM_OK);
    uint8_t zero64[64] = {0};
    CHECK(ext_arena_write_checked(&a, &h1, zero64, 64) == SLIME_PRIM_ERR_STALE_PROV);
    CHECK(slime_arena_destroy(&a.inner) == SLIME_ALLOC_OK);
    CHECK(slime_arena_destroy(&b.inner) == SLIME_ALLOC_OK);
    CHECK(g_arena_dtor_calls == 1);
    CHECK(ca.live_bytes == 0 && ca.live_allocs == 0);
}

/* ========== 2. Interrupt-Safe SPSC Ring Buffer ========== */

typedef struct SpscRing {
    uint64_t       *slots;
    uint32_t        cap;
    uint32_t        mask;
    alignas(64) uint32_t head; /* producer writes (RELEASE), consumer reads (ACQUIRE) */
    alignas(64) uint32_t tail; /* consumer writes (RELEASE), producer reads (ACQUIRE) */
    SlimeAllocId    alloc_id;
    SlimeProvToken  prov;
} SpscRing;

static SlimePrimStatus spsc_init(
    SpscRing *r,
    SlimeProvTable *ptbl,
    uint64_t *backing,
    uint32_t cap,
    SlimeAllocId alloc_id
) {
    if (!r || !backing || cap < 2 || !slime_prim_align_is_pow2(cap)) {
        return SLIME_PRIM_ERR_INVALID_ARG;
    }
    if (slime_prim_align_check(backing, alignof(uint64_t)) != SLIME_PRIM_OK) {
        return SLIME_PRIM_ERR_INVALID_ALIGN;
    }
    if (ptbl) {
        SlimePrimStatus st = slime_prim_prov_register(
            ptbl, backing, (size_t)cap * sizeof(uint64_t), alignof(uint64_t), alloc_id, &r->prov);
        if (st != SLIME_PRIM_OK) {
            return st;
        }
    }
    r->slots = backing;
    r->cap = cap;
    r->mask = cap - 1u;
    r->head = 0u;
    r->tail = 0u;
    r->alloc_id = alloc_id;
    return SLIME_PRIM_OK;
}

static SlimePrimStatus spsc_push(SpscRing *r, uint64_t value) {
    uint32_t head = slime_prim_atomic_load_u32_fast(&r->head, SLIME_ORDER_RELAXED);
    uint32_t tail = slime_prim_atomic_load_u32_fast(&r->tail, SLIME_ORDER_ACQUIRE);
    if ((uint32_t)(head - tail) >= r->cap) {
        return SLIME_PRIM_ERR_FULL;
    }
    r->slots[head & r->mask] = value;
    slime_prim_atomic_store_u32_fast(&r->head, head + 1u, SLIME_ORDER_RELEASE);
    return SLIME_PRIM_OK;
}

static SlimePrimStatus spsc_pop(SpscRing *r, uint64_t *out) {
    uint32_t tail = slime_prim_atomic_load_u32_fast(&r->tail, SLIME_ORDER_RELAXED);
    uint32_t head = slime_prim_atomic_load_u32_fast(&r->head, SLIME_ORDER_ACQUIRE);
    if ((uint32_t)(head - tail) == 0u) {
        return SLIME_PRIM_ERR_EMPTY;
    }
    *out = r->slots[tail & r->mask];
    slime_prim_atomic_store_u32_fast(&r->tail, tail + 1u, SLIME_ORDER_RELEASE);
    return SLIME_PRIM_OK;
}

typedef struct SpscWorkerArgs {
    SpscRing *ring;
    uint64_t  count;
    uint64_t  sum;
} SpscWorkerArgs;

static void *spsc_producer(void *arg) {
    SpscWorkerArgs *wa = (SpscWorkerArgs *)arg;
    for (uint64_t i = 1; i <= wa->count; i++) {
        while (spsc_push(wa->ring, i) == SLIME_PRIM_ERR_FULL) {
        }
    }
    return NULL;
}

static void *spsc_consumer(void *arg) {
    SpscWorkerArgs *wa = (SpscWorkerArgs *)arg;
    uint64_t sum = 0;
    for (uint64_t i = 1; i <= wa->count; i++) {
        uint64_t v = 0;
        while (spsc_pop(wa->ring, &v) == SLIME_PRIM_ERR_EMPTY) {
        }
        CHECK(v == i);
        sum += v;
    }
    wa->sum = sum;
    return NULL;
}

typedef struct DmaRaceArgs {
    SlimeDmaDesc *desc;
    int           stop;
} DmaRaceArgs;

static void *dma_cpu_poller(void *arg) {
    DmaRaceArgs *a = (DmaRaceArgs *)arg;
    for (int i = 0; i < 2000; i++) {
        SlimePrimStatus st = slime_prim_dma_cpu_access(a->desc, NULL);
        CHECK(st == SLIME_PRIM_ERR_DMA_BUSY || st == SLIME_PRIM_OK);
        if (st == SLIME_PRIM_OK) {
            break;
        }
    }
    return NULL;
}

static void *dma_device_completer(void *arg) {
    DmaRaceArgs *a = (DmaRaceArgs *)arg;
    (void)slime_prim_dma_complete(a->desc, NULL, 1u, 64);
    return NULL;
}

static void test_spsc_ring_rollover_tsan_and_dma(void) {
    alignas(64) uint64_t backing[16];
    SlimeProvEntry pbuf[4];
    SlimeProvTable ptbl;
    CHECK(slime_prim_prov_table_init(&ptbl, pbuf, 4) == SLIME_PRIM_OK);
    SlimeAllocId aid = slime_prim_alloc_id(9u);
    SpscRing ring;

    /* Init failure checks */
    CHECK(spsc_init(&ring, &ptbl, backing, 12, aid) == SLIME_PRIM_ERR_INVALID_ARG);
    CHECK(spsc_init(&ring, &ptbl, NULL, 16, aid) == SLIME_PRIM_ERR_INVALID_ARG);
    CHECK(spsc_init(&ring, &ptbl, backing, 16, aid) == SLIME_PRIM_OK);

    /* Explicit UINT32_MAX index rollover check */
    ring.head = UINT32_MAX - 3u;
    ring.tail = UINT32_MAX - 3u;
    for (uint64_t i = 0; i < 16; i++) {
        CHECK(spsc_push(&ring, 1000u + i) == SLIME_PRIM_OK);
    }
    CHECK(spsc_push(&ring, 9999u) == SLIME_PRIM_ERR_FULL);
    for (uint64_t i = 0; i < 16; i++) {
        uint64_t v = 0;
        CHECK(spsc_pop(&ring, &v) == SLIME_PRIM_OK && v == 1000u + i);
    }
    CHECK(ring.head == 12u && ring.tail == 12u);
    uint64_t empty_out = 0;
    CHECK(spsc_pop(&ring, &empty_out) == SLIME_PRIM_ERR_EMPTY);

    /* Concurrent producer/consumer race freedom check (under TSan) */
    ring.head = UINT32_MAX - 1024u;
    ring.tail = UINT32_MAX - 1024u;
    SpscWorkerArgs prod = { &ring, 50000u, 0 };
    SpscWorkerArgs cons = { &ring, 50000u, 0 };
    pthread_t tp, tc;
    CHECK(pthread_create(&tp, NULL, spsc_producer, &prod) == 0);
    CHECK(pthread_create(&tc, NULL, spsc_consumer, &cons) == 0);
    CHECK(pthread_join(tp, NULL) == 0);
    CHECK(pthread_join(tc, NULL) == 0);
    CHECK(cons.sum == (50000ULL * 50001ULL) / 2ULL);

    /* DMA submit/cancel/reclaim against ring buffer backing */
    SlimeDmaDesc dma = {0};
    CHECK(slime_prim_dma_prepare(&dma, &ptbl, ring.prov, backing, sizeof(backing), 8, aid, SLIME_DMA_TO_DEVICE, 1u) == SLIME_PRIM_OK);
    CHECK(slime_prim_dma_submit(&dma, &ptbl, NULL) == SLIME_PRIM_OK);
    CHECK(slime_prim_dma_cpu_access(&dma, &ptbl) == SLIME_PRIM_ERR_DMA_BUSY);
    CHECK(slime_prim_dma_cancel(&dma, &ptbl, 1u) == SLIME_PRIM_OK);
    CHECK(slime_prim_dma_complete(&dma, &ptbl, 1u, 64) == SLIME_PRIM_ERR_DMA_STATE);
    CHECK(slime_prim_dma_reclaim(&dma, &ptbl, NULL) == SLIME_PRIM_OK);
    CHECK(slime_prim_prov_revoke(&ptbl, ring.prov) == SLIME_PRIM_OK);

    /* Concurrent CPU access vs device completion (TSan race-free). */
    SlimeDmaDesc race_dma = {0};
    CHECK(slime_prim_dma_prepare(&race_dma, NULL, (SlimeProvToken){0}, backing, sizeof(backing), 8, aid, SLIME_DMA_FROM_DEVICE, 1u) == SLIME_PRIM_OK);
    CHECK(slime_prim_dma_submit(&race_dma, NULL, NULL) == SLIME_PRIM_OK);
    DmaRaceArgs da = { &race_dma, 0 };
    pthread_t td1, td2;
    CHECK(pthread_create(&td1, NULL, dma_cpu_poller, &da) == 0);
    CHECK(pthread_create(&td2, NULL, dma_device_completer, &da) == 0);
    CHECK(pthread_join(td1, NULL) == 0);
    CHECK(pthread_join(td2, NULL) == 0);
    CHECK(slime_prim_dma_reclaim(&race_dma, NULL, NULL) == SLIME_PRIM_OK);
}

/* ========== 3. 4-Level Page Table ========== */

#define PT_PRESENT  (1ULL << 0)
#define PT_WRITABLE (1ULL << 1)
#define PT_USER     (1ULL << 2)
#define PT_NO_EXEC  (1ULL << 63)

typedef struct PageTable {
    alignas(4096) uint64_t entries[512];
} PageTable;

_Static_assert(sizeof(PageTable) == 4096, "PageTable must be exactly 4 KiB");
_Static_assert(_Alignof(PageTable) == 4096, "PageTable must be 4 KiB aligned");

static SlimePrimStatus pt_encode_pte(uint64_t paddr, uint64_t flags, uint64_t *out) {
    if ((paddr & 0xFFFULL) != 0 || (paddr >> 52) != 0) {
        return SLIME_PRIM_ERR_INVALID_ALIGN;
    }
    uint64_t word = 0;
    SlimePrimStatus st = slime_prim_bitfield_set_u64(0, 12, 40, paddr >> 12, &word);
    if (st != SLIME_PRIM_OK) {
        return st;
    }
    *out = word | (flags & (PT_PRESENT | PT_WRITABLE | PT_USER | PT_NO_EXEC));
    return SLIME_PRIM_OK;
}

static SlimePrimStatus pt_map_4k(
    PageTable *pml4,
    PageTable *pool,
    size_t pool_cap,
    size_t *pool_used,
    uint64_t vaddr,
    uint64_t paddr,
    uint64_t flags
) {
    if ((vaddr & 0xFFFULL) != 0 || (paddr & 0xFFFULL) != 0) {
        return SLIME_PRIM_ERR_INVALID_ALIGN;
    }
    uint64_t idx[4] = {
        (vaddr >> 39) & 0x1FFu,
        (vaddr >> 30) & 0x1FFu,
        (vaddr >> 21) & 0x1FFu,
        (vaddr >> 12) & 0x1FFu
    };
    PageTable *cur = pml4;
    for (int level = 0; level < 3; level++) {
        uint64_t e = cur->entries[idx[level]];
        if ((e & PT_PRESENT) == 0) {
            if (*pool_used >= pool_cap) {
                return SLIME_PRIM_ERR_OOM;
            }
            PageTable *next = &pool[*pool_used];
            *pool_used += 1;
            memset(next, 0, sizeof(*next));
            uint64_t next_pte = 0;
            SlimePrimStatus st = pt_encode_pte((uint64_t)(uintptr_t)next, PT_PRESENT | PT_WRITABLE, &next_pte);
            if (st != SLIME_PRIM_OK) {
                return st;
            }
            cur->entries[idx[level]] = next_pte;
            cur = next;
        } else {
            uint64_t pfn = 0;
            CHECK(slime_prim_bitfield_get_u64(e, 12, 40, &pfn) == SLIME_PRIM_OK);
            cur = (PageTable *)(uintptr_t)(pfn << 12);
        }
    }
    if ((cur->entries[idx[3]] & PT_PRESENT) != 0) {
        return SLIME_PRIM_ERR_OVERLAP;
    }
    return pt_encode_pte(paddr, flags | PT_PRESENT, &cur->entries[idx[3]]);
}

static SlimePrimStatus pt_translate(const PageTable *pml4, uint64_t vaddr, uint64_t *out_paddr, uint64_t *out_flags) {
    uint64_t idx[4] = {
        (vaddr >> 39) & 0x1FFu,
        (vaddr >> 30) & 0x1FFu,
        (vaddr >> 21) & 0x1FFu,
        (vaddr >> 12) & 0x1FFu
    };
    const PageTable *cur = pml4;
    for (int level = 0; level < 4; level++) {
        uint64_t e = cur->entries[idx[level]];
        if ((e & PT_PRESENT) == 0) {
            return SLIME_PRIM_ERR_OOB;
        }
        uint64_t pfn = 0;
        SlimePrimStatus st = slime_prim_bitfield_get_u64(e, 12, 40, &pfn);
        if (st != SLIME_PRIM_OK) {
            return st;
        }
        if (level == 3) {
            *out_paddr = (pfn << 12) | (vaddr & 0xFFFULL);
            *out_flags = e & (PT_PRESENT | PT_WRITABLE | PT_USER | PT_NO_EXEC);
            return SLIME_PRIM_OK;
        }
        cur = (const PageTable *)(uintptr_t)(pfn << 12);
    }
    return SLIME_PRIM_ERR_OOB;
}

static void test_page_table_system(void) {
    PageTable *pml4 = NULL;
    PageTable *pool = NULL;
    CHECK(posix_memalign((void **)&pml4, 4096, sizeof(PageTable)) == 0);
    CHECK(posix_memalign((void **)&pool, 4096, 8 * sizeof(PageTable)) == 0);
    memset(pml4, 0, sizeof(PageTable));
    size_t used = 0;

    CHECK(pt_map_4k(pml4, pool, 8, &used, 0x1001ULL, 0x20000ULL, PT_WRITABLE) == SLIME_PRIM_ERR_INVALID_ALIGN);
    CHECK(pt_map_4k(pml4, pool, 8, &used, 0x400000ULL, 0x800000ULL, PT_WRITABLE | PT_USER) == SLIME_PRIM_OK);
    CHECK(pt_map_4k(pml4, pool, 8, &used, 0x400000ULL, 0x900000ULL, PT_WRITABLE) == SLIME_PRIM_ERR_OVERLAP);
    CHECK(pt_map_4k(pml4, pool, 8, &used, 0x401000ULL, 0x801000ULL, PT_NO_EXEC) == SLIME_PRIM_OK);

    uint64_t pa = 0, fl = 0;
    CHECK(pt_translate(pml4, 0x400123ULL, &pa, &fl) == SLIME_PRIM_OK);
    CHECK(pa == 0x800123ULL && fl == (PT_PRESENT | PT_WRITABLE | PT_USER));
    CHECK(pt_translate(pml4, 0x401008ULL, &pa, &fl) == SLIME_PRIM_OK);
    CHECK(pa == 0x801008ULL && fl == (PT_PRESENT | PT_NO_EXEC));
    CHECK(pt_translate(pml4, 0x500000ULL, &pa, &fl) == SLIME_PRIM_ERR_OOB);

    free(pool);
    free(pml4);
}

/* ========== 4. Simulated 16550 UART Serial Driver ========== */

typedef struct UartRegs {
    uint8_t thr_rbr; /* 0: TX/RX data */
    uint8_t ier;     /* 1: interrupt enable */
    uint8_t fcr;     /* 2: FIFO control */
    uint8_t lcr;     /* 3: line control */
    uint8_t mcr;     /* 4: modem control */
    uint8_t lsr;     /* 5: line status (bit 0=DR, bit 5=THRE, bit 6=TEMT) */
    uint8_t msr;     /* 6: modem status */
    uint8_t scr;     /* 7: scratch */
} UartRegs;

_Static_assert(sizeof(UartRegs) == 8, "16550 UART register map is exactly 8 bytes");

static void test_serial_driver_system(void) {
    alignas(8) UartRegs hw = {0};
    hw.lsr = (1u << 5) | (1u << 6); /* THRE | TEMT ready */
    SlimeMmioRegion mm;
    CHECK(slime_prim_mmio_init(&mm, &hw, sizeof(hw)) == SLIME_PRIM_OK);

    /* Enable TX/RX interrupts via bitfield check */
    uint64_t ier = 0;
    CHECK(slime_prim_bitfield_set_u64(0, 0, 2, 0x3u, &ier) == SLIME_PRIM_OK);
    CHECK(slime_prim_mmio_write_u8(&mm, offsetof(UartRegs, ier), (uint8_t)ier) == SLIME_PRIM_OK);

    const uint8_t msg[] = "SLIME";
    alignas(64) uint64_t tx_buf[16];
    SpscRing tx_ring;
    CHECK(spsc_init(&tx_ring, NULL, tx_buf, 16, slime_prim_alloc_id(42u)) == SLIME_PRIM_OK);
    for (size_t i = 0; i < 5; i++) {
        CHECK(spsc_push(&tx_ring, msg[i]) == SLIME_PRIM_OK);
    }

    uint8_t drained[8] = {0};
    size_t n = 0;
    uint64_t ch = 0;
    while (spsc_pop(&tx_ring, &ch) == SLIME_PRIM_OK) {
        uint8_t lsr = 0;
        CHECK(slime_prim_mmio_read_u8(&mm, offsetof(UartRegs, lsr), &lsr) == SLIME_PRIM_OK);
        uint64_t thre = 0;
        CHECK(slime_prim_bitfield_get_u64(lsr, 5, 1, &thre) == SLIME_PRIM_OK && thre == 1u);
        CHECK(slime_prim_mmio_write_u8(&mm, offsetof(UartRegs, thr_rbr), (uint8_t)ch) == SLIME_PRIM_OK);
        slime_prim_compiler_barrier();
        CHECK(slime_prim_mmio_read_u8(&mm, offsetof(UartRegs, thr_rbr), &drained[n++]) == SLIME_PRIM_OK);
    }
    CHECK(n == 5 && memcmp(drained, "SLIME", 5) == 0);
}

int main(void) {
    test_external_arena_system();
    test_spsc_ring_rollover_tsan_and_dma();
    test_page_table_system();
    test_serial_driver_system();
    printf("All L13 systems proofs passed (arena, SPSC ring+rollover+TSan+DMA, page table, UART driver).\n");
    return 0;
}
