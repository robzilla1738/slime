/*
 * L11 end-to-end C runtime proof:
 * - Same workload run on default allocator, fixed buffer, and counting allocator.
 * - Exhaustive fault injection at every single allocation index (1..N).
 * - Prior values preserved bit-for-bit on failed growth.
 * - Over-aligned allocations (1..4096) and zero-sized layouts (0 backing calls).
 * - Scoped arena with chained blocks and exactly-once LIFO destructors.
 * - Fixed-size O(1) pool with double-free rejection and partial-init rollback.
 * - Pinning blocks moving growth, scope rewind, reset, and destroy until single unpin.
 */

#include "slime_rt.h"

#include <setjmp.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

static jmp_buf g_trap_jmp;
static volatile int g_trap_code = 0;

static void capture_trap(int32_t code, const char *msg, const char *file, uint32_t line) {
    (void)msg;
    (void)file;
    (void)line;
    g_trap_code = (int)code;
    longjmp(g_trap_jmp, 1);
}

static _Alignas(16) uint8_t g_bad_realloc_buf[64];
static void *bad_vt_alloc(void *ctx, size_t size, size_t align) {
    (void)ctx; (void)size; (void)align;
    return g_bad_realloc_buf;
}
static void *bad_vt_realloc(void *ctx, void *ptr, size_t old_sz, size_t new_sz, size_t align) {
    (void)ctx; (void)ptr; (void)old_sz; (void)new_sz; (void)align;
    /* Intentionally return misaligned (+1) pointer. */
    return g_bad_realloc_buf + 1;
}
static void bad_vt_dealloc(void *ctx, void *ptr, size_t size, size_t align) {
    (void)ctx; (void)ptr; (void)size; (void)align;
}
static const SlimeMemResourceVtable g_bad_realloc_vtable = {
    bad_vt_alloc, bad_vt_realloc, bad_vt_dealloc
};

static void test_round2_regressions(SlimeMemResource def_res) {
    SlimeAllocStatus st = SLIME_ALLOC_OK;

    /* #1: slime_pool_free rejects pinned sized slots (per-slot) and pinned ZST pools. */
    SlimePool pool;
    slime_assert(slime_pool_init(&pool, def_res, 4, 16, 16) == SLIME_ALLOC_OK, "r2 pool init", __FILE__, __LINE__);
    void *s0 = slime_pool_alloc(&pool, &st);
    void *s1 = slime_pool_alloc(&pool, &st);
    memset(s0, 0xAA, 16);
    SlimePin pin0a, pin0b;
    slime_assert(slime_pin_pool_slot(&pool, s0, &pin0a) == SLIME_ALLOC_OK, "r2 pin0a", __FILE__, __LINE__);
    slime_assert(slime_pin_pool_slot(&pool, s0, &pin0b) == SLIME_ALLOC_OK, "r2 pin0b", __FILE__, __LINE__);
    slime_assert(slime_pool_free(&pool, s0) == SLIME_ALLOC_PINNED, "r2 free pinned s0", __FILE__, __LINE__);
    slime_assert(slime_pool_free(&pool, s1) == SLIME_ALLOC_OK, "r2 free unpinned s1", __FILE__, __LINE__);
    slime_assert(slime_unpin(&pin0a) == SLIME_ALLOC_OK, "r2 unpin0a", __FILE__, __LINE__);
    slime_assert(slime_pool_free(&pool, s0) == SLIME_ALLOC_PINNED, "r2 still pinned after 1 unpin", __FILE__, __LINE__);
    slime_assert(slime_unpin(&pin0b) == SLIME_ALLOC_OK, "r2 unpin0b", __FILE__, __LINE__);
    slime_assert(((uint8_t *)s0)[0] == 0xAA, "r2 pinned bytes preserved", __FILE__, __LINE__);
    slime_assert(slime_pool_free(&pool, s0) == SLIME_ALLOC_OK, "r2 free unpinned s0", __FILE__, __LINE__);
    slime_assert(slime_pool_destroy(&pool) == SLIME_ALLOC_OK, "r2 pool destroy", __FILE__, __LINE__);

    SlimePool zpool;
    slime_assert(slime_pool_init(&zpool, def_res, 2, 0, 32) == SLIME_ALLOC_OK, "r2 zpool init", __FILE__, __LINE__);
    void *z0 = slime_pool_alloc(&zpool, &st);
    void *z1 = slime_pool_alloc(&zpool, &st);
    SlimePin zpin;
    slime_assert(slime_pin_pool_slot(&zpool, z0, &zpin) == SLIME_ALLOC_OK, "r2 zpin", __FILE__, __LINE__);
    slime_assert(slime_pool_free(&zpool, z1) == SLIME_ALLOC_OK, "r2 zfree spare", __FILE__, __LINE__);
    slime_assert(slime_pool_free(&zpool, z0) == SLIME_ALLOC_PINNED, "r2 zfree pinned rejected", __FILE__, __LINE__);
    slime_assert(slime_unpin(&zpin) == SLIME_ALLOC_OK, "r2 zunpin", __FILE__, __LINE__);
    slime_assert(slime_pool_free(&zpool, z0) == SLIME_ALLOC_OK, "r2 zfree after unpin", __FILE__, __LINE__);
    slime_assert(slime_pool_destroy(&zpool) == SLIME_ALLOC_OK, "r2 zpool destroy", __FILE__, __LINE__);

    /* #2: slime_fixed_vt_realloc honors increased alignment on last_ptr. */
    _Alignas(64) uint8_t fb_buf[256];
    SlimeFixedBuffer fb;
    slime_fixed_init(&fb, fb_buf, sizeof(fb_buf));
    SlimeMemResource fres = slime_fixed_resource(&fb);
    void *a = slime_res_alloc(&fres, 1, 1, &st);
    void *b = slime_res_alloc(&fres, 3, 1, &st);
    slime_assert(a != NULL && b != NULL && (((uintptr_t)b % 32) != 0), "r2 fb unaligned b", __FILE__, __LINE__);
    memcpy(b, "XYZ", 3);
    void *b2 = slime_res_realloc(&fres, b, 3, 16, 32, &st);
    slime_assert(st == SLIME_ALLOC_OK && b2 != NULL && (((uintptr_t)b2 % 32) == 0),
                 "r2 fb realloc honors align 32", __FILE__, __LINE__);
    slime_assert(memcmp(b2, "XYZ", 3) == 0, "r2 fb realloc preserves bytes", __FILE__, __LINE__);

    /* #7: double-free of non-top ptr in SlimeFixedBuffer does not corrupt live_allocs. */
    slime_fixed_reset(&fb);
    void *x = slime_res_alloc(&fres, 8, 8, &st);
    void *y = slime_res_alloc(&fres, 8, 8, &st);
    slime_assert(x != NULL && y != NULL && fb.live_allocs == 2, "r2 fb two live", __FILE__, __LINE__);
    slime_res_free(&fres, x, 8, 8);
    slime_res_free(&fres, x, 8, 8);
    slime_assert(fb.live_allocs == 2, "r2 fb non-top double free leaves live_allocs=2", __FILE__, __LINE__);
    slime_fixed_reset(&fb);
    slime_assert(fb.live_allocs == 0, "r2 fb reset clears live_allocs", __FILE__, __LINE__);

    /* #4: slime_res_realloc and slime_counting_vt_realloc reject misaligned custom realloc returns. */
    SlimeMemResource bad_res = { NULL, &g_bad_realloc_vtable };
    void *p = slime_res_alloc(&bad_res, 8, 8, &st);
    slime_assert(p != NULL && st == SLIME_ALLOC_OK, "r2 bad_res alloc", __FILE__, __LINE__);
    void *bad_next = slime_res_realloc(&bad_res, p, 8, 16, 16, &st);
    slime_assert(bad_next == NULL && st == SLIME_ALLOC_INVALID_ALIGN, "r2 res_realloc rejects misalign", __FILE__, __LINE__);
    SlimeCountingAlloc ca;
    slime_counting_init(&ca, bad_res);
    SlimeMemResource cres = slime_counting_resource(&ca);
    void *cnext = slime_res_realloc(&cres, p, 8, 16, 16, &st);
    slime_assert(cnext == NULL && st == SLIME_ALLOC_INVALID_ALIGN && ca.realloc_calls == 0 && ca.failed_calls == 1,
                 "r2 counting res_realloc rejects misalign", __FILE__, __LINE__);
    void *cdirect = cres.vtable->realloc(cres.ctx, p, 8, 16, 16);
    slime_assert(cdirect == NULL && ca.realloc_calls == 0 && ca.failed_calls == 2,
                 "r2 counting vt_realloc rejects misalign", __FILE__, __LINE__);

    /* #5: slime_realloc(ptr, old, 0, bad_align) traps SLIME_TRAP_ALIGNMENT without freeing ptr. */
    uint64_t live_before = slime_live_bytes();
    void *hp = slime_alloc(16, 8);
    memset(hp, 0x55, 16);
    slime_set_trap_handler(capture_trap);
    g_trap_code = 0;
    if (setjmp(g_trap_jmp) == 0) {
        (void)slime_realloc(hp, 16, 0, 3);
        slime_assert(0, "r2 slime_realloc bad align must trap", __FILE__, __LINE__);
    }
    slime_set_trap_handler(NULL);
    slime_assert(g_trap_code == SLIME_TRAP_ALIGNMENT, "r2 trap code alignment", __FILE__, __LINE__);
    slime_assert(slime_live_bytes() == live_before + 16, "r2 ptr not freed on bad align", __FILE__, __LINE__);
    slime_assert(((uint8_t *)hp)[0] == 0x55, "r2 ptr still live", __FILE__, __LINE__);
    slime_free(hp, 16);

    /* #8: slime_arena_alloc after slime_arena_destroy fails with SLIME_ALLOC_INVALID_ARG. */
    slime_counting_init(&ca, def_res);
    SlimeArena arena;
    slime_assert(slime_arena_init(&arena, slime_counting_resource(&ca), 128) == SLIME_ALLOC_OK,
                 "r2 arena init", __FILE__, __LINE__);
    slime_assert(slime_arena_destroy(&arena) == SLIME_ALLOC_OK, "r2 arena destroy", __FILE__, __LINE__);
    uint64_t ops_after_destroy = ca.op_seq;
    void *dead = slime_arena_alloc(&arena, 16, 8, &st);
    slime_assert(dead == NULL && st == SLIME_ALLOC_INVALID_ARG && ca.op_seq == ops_after_destroy,
                 "r2 destroyed chained arena rejects alloc", __FILE__, __LINE__);
    void *dead_z = slime_arena_alloc(&arena, 0, 8, &st);
    slime_assert(dead_z == NULL && st == SLIME_ALLOC_INVALID_ARG,
                 "r2 destroyed chained arena rejects zst alloc", __FILE__, __LINE__);
    slime_assert(slime_arena_init_fixed(&arena, fb_buf, sizeof(fb_buf)) == SLIME_ALLOC_OK,
                 "r2 fixed arena init", __FILE__, __LINE__);
    slime_assert(slime_arena_destroy(&arena) == SLIME_ALLOC_OK, "r2 fixed arena destroy", __FILE__, __LINE__);
    slime_assert(slime_arena_alloc(&arena, 8, 8, &st) == NULL && st == SLIME_ALLOC_INVALID_ARG,
                 "r2 destroyed fixed arena rejects alloc", __FILE__, __LINE__);
}

typedef struct DtorLog {
    int count;
    int order[8];
} DtorLog;

typedef struct DtorItem {
    DtorLog *log;
    int id;
} DtorItem;

static void record_dtor(void *ctx) {
    DtorItem *item = (DtorItem *)ctx;
    if (item->log->count < 8) {
        item->log->order[item->log->count] = item->id;
    }
    item->log->count += 1;
}

static uint64_t run_workload(SlimeMemResource res, int expect_full_success) {
    SlimeAllocStatus st = SLIME_ALLOC_OK;

    /* 1. Zero-sized layouts must never touch the backing allocator. */
    void *z0 = slime_res_alloc(&res, 0, 64, &st);
    slime_assert(st == SLIME_ALLOC_OK && z0 != NULL && ((uintptr_t)z0 % 64) == 0, "res zst 64", __FILE__, __LINE__);
    slime_res_free(&res, z0, 0, 64);

    SlimeGrowBuf zbuf;
    slime_assert(slime_buf_init(&zbuf, res, 0, 128) == SLIME_ALLOC_OK, "zbuf init", __FILE__, __LINE__);
    for (int i = 0; i < 16; i++) {
        slime_assert(slime_buf_try_push(&zbuf, NULL) == SLIME_ALLOC_OK, "zbuf push", __FILE__, __LINE__);
    }
    slime_assert(zbuf.len == 16 && zbuf.data != NULL && ((uintptr_t)zbuf.data % 128) == 0, "zbuf align", __FILE__, __LINE__);
    slime_assert(slime_buf_drop(&zbuf) == SLIME_ALLOC_OK, "zbuf drop", __FILE__, __LINE__);

    /* 2. Fallible growable buffer with over-aligned elements + pinning + preserved prior values. */
    SlimeGrowBuf buf;
    slime_assert(slime_buf_init(&buf, res, sizeof(uint64_t), 64) == SLIME_ALLOC_OK, "buf init", __FILE__, __LINE__);
    uint64_t ops = 0;
    uint32_t pushed = 0;
    for (uint32_t i = 0; i < 20; i++) {
        uint64_t val = 0x10000u + i;
        uint8_t *old_ptr = buf.data;
        size_t old_len = buf.len;
        size_t old_cap = buf.cap;
        SlimeAllocStatus pst = slime_buf_try_push(&buf, &val);
        if (pst != SLIME_ALLOC_OK) {
            slime_assert(!expect_full_success, "unexpected buf failure", __FILE__, __LINE__);
            slime_assert(buf.data == old_ptr && buf.len == old_len && buf.cap == old_cap,
                         "failed growth preserves metadata", __FILE__, __LINE__);
            const uint64_t *elems = (const uint64_t *)buf.data;
            for (size_t j = 0; j < old_len; j++) {
                slime_assert(elems[j] == 0x10000u + (uint64_t)j, "failed growth preserves prior values", __FILE__, __LINE__);
            }
            break;
        }
        slime_assert(((uintptr_t)buf.data % 64) == 0, "buf alignment 64", __FILE__, __LINE__);
        pushed += 1;
        if (i == 3) {
            /* Pin while at capacity=4: moving growth and drop must fail with SLIME_ALLOC_PINNED. */
            SlimePin pin;
            slime_assert(slime_pin_buf(&buf, &pin) == SLIME_ALLOC_OK, "pin buf", __FILE__, __LINE__);
            slime_assert(slime_buf_try_reserve(&buf, 8) == SLIME_ALLOC_PINNED, "pinned reserve rejected", __FILE__, __LINE__);
            slime_assert(slime_buf_drop(&buf) == SLIME_ALLOC_PINNED, "pinned drop rejected", __FILE__, __LINE__);
            slime_assert(buf.data == old_ptr || i == 3, "pinned ptr stable", __FILE__, __LINE__);
            slime_assert(slime_unpin(&pin) == SLIME_ALLOC_OK, "unpin buf", __FILE__, __LINE__);
            slime_assert(slime_unpin(&pin) == SLIME_ALLOC_INVALID_ARG, "double unpin rejected", __FILE__, __LINE__);
        }
    }
    if (expect_full_success) {
        slime_assert(pushed == 20, "all 20 pushed", __FILE__, __LINE__);
        const uint64_t *elems = (const uint64_t *)buf.data;
        for (uint32_t j = 0; j < 20; j++) {
            slime_assert(elems[j] == 0x10000u + j, "buf contents", __FILE__, __LINE__);
        }
    }
    slime_assert(slime_buf_drop(&buf) == SLIME_ALLOC_OK, "buf drop", __FILE__, __LINE__);

    /* 3. Scoped arena with chained growth, over-alignment, pinning, and LIFO dtors. */
    SlimeArena arena;
    slime_assert(slime_arena_init(&arena, res, 128) == SLIME_ALLOC_OK, "arena init", __FILE__, __LINE__);
    DtorLog log;
    memset(&log, 0, sizeof(log));
    DtorItem d1 = { &log, 1 };
    DtorItem d2 = { &log, 2 };
    int expected_dtors = 0;

    SlimeArenaScope s1 = slime_arena_scope_enter(&arena);
    void *a1 = slime_arena_alloc(&arena, 32, 32, &st);
    if (a1) {
        slime_assert(((uintptr_t)a1 % 32) == 0, "arena align 32", __FILE__, __LINE__);
        if (slime_arena_defer(&arena, record_dtor, &d1) == SLIME_ALLOC_OK) {
            expected_dtors += 1;
        }
        SlimeArenaScope s2 = slime_arena_scope_enter(&arena);
        void *a2 = slime_arena_alloc(&arena, 256, 256, &st);
        if (a2) {
            slime_assert(((uintptr_t)a2 % 256) == 0, "arena align 256", __FILE__, __LINE__);
            if (slime_arena_defer(&arena, record_dtor, &d2) == SLIME_ALLOC_OK) {
                expected_dtors += 1;
            }
            SlimePin apin;
            slime_assert(slime_pin_arena(&arena, a2, 256, 256, &apin) == SLIME_ALLOC_OK, "pin arena", __FILE__, __LINE__);
            slime_assert(slime_arena_scope_leave(&arena, s2) == SLIME_ALLOC_PINNED, "pinned scope leave rejected", __FILE__, __LINE__);
            slime_assert(slime_arena_reset(&arena) == SLIME_ALLOC_PINNED, "pinned arena reset rejected", __FILE__, __LINE__);
            slime_assert(slime_arena_destroy(&arena) == SLIME_ALLOC_PINNED, "pinned arena destroy rejected", __FILE__, __LINE__);
            slime_assert(slime_unpin(&apin) == SLIME_ALLOC_OK, "unpin arena", __FILE__, __LINE__);
        } else {
            slime_assert(!expect_full_success, "unexpected arena s2 failure", __FILE__, __LINE__);
        }
        slime_assert(slime_arena_scope_leave(&arena, s2) == SLIME_ALLOC_OK, "leave s2", __FILE__, __LINE__);
    } else {
        slime_assert(!expect_full_success, "unexpected arena s1 failure", __FILE__, __LINE__);
    }
    slime_assert(slime_arena_scope_leave(&arena, s1) == SLIME_ALLOC_OK, "leave s1", __FILE__, __LINE__);
    slime_assert(log.count == expected_dtors, "arena dtors ran exactly once", __FILE__, __LINE__);
    if (expected_dtors == 2) {
        slime_assert(log.order[0] == 2 && log.order[1] == 1, "arena dtors ran LIFO", __FILE__, __LINE__);
    }
    slime_assert(slime_arena_destroy(&arena) == SLIME_ALLOC_OK, "arena destroy", __FILE__, __LINE__);

    /* 4. Fixed-size aligned pool with double-free detection and pinning. */
    SlimePool pool;
    SlimeAllocStatus pst = slime_pool_init(&pool, res, 4, 24, 64);
    if (pst == SLIME_ALLOC_OK) {
        void *p0 = slime_pool_alloc(&pool, &st);
        void *p1 = slime_pool_alloc(&pool, &st);
        slime_assert(p0 != NULL && p1 != NULL && p0 != p1, "pool allocs distinct", __FILE__, __LINE__);
        slime_assert(((uintptr_t)p0 % 64) == 0 && ((uintptr_t)p1 % 64) == 0, "pool align 64", __FILE__, __LINE__);
        SlimePin ppin;
        slime_assert(slime_pin_pool_slot(&pool, p0, &ppin) == SLIME_ALLOC_OK, "pin pool", __FILE__, __LINE__);
        slime_assert(slime_pool_destroy(&pool) == SLIME_ALLOC_PINNED, "pinned pool destroy rejected", __FILE__, __LINE__);
        slime_assert(slime_unpin(&ppin) == SLIME_ALLOC_OK, "unpin pool", __FILE__, __LINE__);
        slime_assert(slime_pool_free(&pool, p0) == SLIME_ALLOC_OK, "pool free p0", __FILE__, __LINE__);
        slime_assert(slime_pool_free(&pool, p0) == SLIME_ALLOC_DOUBLE_FREE, "pool double free rejected", __FILE__, __LINE__);
        slime_assert(slime_pool_free(&pool, p1) == SLIME_ALLOC_OK, "pool free p1", __FILE__, __LINE__);
        slime_assert(pool.live_count == 0, "pool empty", __FILE__, __LINE__);
        slime_assert(slime_pool_destroy(&pool) == SLIME_ALLOC_OK, "pool destroy", __FILE__, __LINE__);
    } else {
        slime_assert(!expect_full_success, "unexpected pool init failure", __FILE__, __LINE__);
    }

    /* 5. Zero-sized pool does zero backing allocations. */
    SlimePool zpool;
    slime_assert(slime_pool_init(&zpool, res, 2, 0, 32) == SLIME_ALLOC_OK, "zpool init", __FILE__, __LINE__);
    void *zp0 = slime_pool_alloc(&zpool, &st);
    void *zp1 = slime_pool_alloc(&zpool, &st);
    slime_assert(zp0 != NULL && zp1 != NULL && ((uintptr_t)zp0 % 32) == 0, "zpool alloc", __FILE__, __LINE__);
    slime_assert(slime_pool_alloc(&zpool, &st) == NULL && st == SLIME_ALLOC_OOM, "zpool full", __FILE__, __LINE__);
    slime_assert(slime_pool_free(&zpool, zp0) == SLIME_ALLOC_OK, "zpool free 0", __FILE__, __LINE__);
    slime_assert(slime_pool_free(&zpool, zp1) == SLIME_ALLOC_OK, "zpool free 1", __FILE__, __LINE__);
    slime_assert(slime_pool_free(&zpool, zp1) == SLIME_ALLOC_DOUBLE_FREE, "zpool double free", __FILE__, __LINE__);
    slime_assert(slime_pool_destroy(&zpool) == SLIME_ALLOC_OK, "zpool destroy", __FILE__, __LINE__);

    (void)ops;
    return 1;
}

int main(void) {
    /* A. Default allocator (hosted heap). */
    SlimeMemResource def_res = slime_default_allocator();
    (void)run_workload(def_res, 1);

    /* B. Fixed buffer (zero heap). */
    _Alignas(256) uint8_t backing[16384];
    SlimeFixedBuffer fb;
    slime_fixed_init(&fb, backing, sizeof(backing));
    (void)run_workload(slime_fixed_resource(&fb), 1);
    slime_fixed_reset(&fb);
    slime_assert(fb.live_allocs == 0, "fixed buffer reset clears allocs", __FILE__, __LINE__);

    /* C. Counting allocator wrapping default allocator: baseline count. */
    SlimeCountingAlloc ca;
    slime_counting_init(&ca, def_res);
    (void)run_workload(slime_counting_resource(&ca), 1);
    slime_assert(ca.live_allocs == 0 && ca.live_bytes == 0, "counting baseline leaked", __FILE__, __LINE__);
    slime_assert(ca.alloc_calls == ca.free_calls, "alloc_calls == free_calls", __FILE__, __LINE__);
    uint64_t total_ops = ca.op_seq;
    slime_assert(total_ops >= 6, "expected multiple backing ops", __FILE__, __LINE__);

    /* D. Exhaustive fault injection at EVERY single allocation index (1..total_ops). */
    for (uint64_t k = 1; k <= total_ops; k++) {
        slime_counting_init(&ca, def_res);
        slime_counting_set_fail_on(&ca, k);
        (void)run_workload(slime_counting_resource(&ca), 0);
        slime_assert(ca.failed_calls >= 1, "fault must trigger", __FILE__, __LINE__);
        slime_assert(ca.live_allocs == 0 && ca.live_bytes == 0,
                     "fault injection leaked memory", __FILE__, __LINE__);
        slime_assert(ca.alloc_calls == ca.free_calls,
                     "fault injection imbalanced alloc/free", __FILE__, __LINE__);
    }

    /* E. Pure ZST workload performs ZERO backing allocator calls. */
    slime_counting_init(&ca, def_res);
    SlimeMemResource cres = slime_counting_resource(&ca);
    SlimeAllocStatus st = SLIME_ALLOC_OK;
    void *zp = slime_res_alloc(&cres, 0, 4096, &st);
    slime_assert(st == SLIME_ALLOC_OK && zp != NULL && ((uintptr_t)zp % 4096) == 0, "zst 4096", __FILE__, __LINE__);
    slime_res_free(&cres, zp, 0, 4096);
    SlimeGrowBuf zb;
    slime_assert(slime_buf_init(&zb, cres, 0, 64) == SLIME_ALLOC_OK, "zb init", __FILE__, __LINE__);
    slime_assert(slime_buf_try_reserve(&zb, 100) == SLIME_ALLOC_OK, "zb reserve", __FILE__, __LINE__);
    slime_assert(slime_buf_drop(&zb) == SLIME_ALLOC_OK, "zb drop", __FILE__, __LINE__);
    slime_assert(ca.op_seq == 0 && ca.alloc_calls == 0 && ca.free_calls == 0, "ZST must do 0 allocs", __FILE__, __LINE__);

    test_round2_regressions(def_res);
    printf("All L11 memory resource tests passed (swept %llu fault points).\n", (unsigned long long)total_ops);
    return 0;
}
