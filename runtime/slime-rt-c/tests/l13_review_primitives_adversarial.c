/*
 * Independent blind adversarial tests for L13 (`runtime/slime-rt-c/slime_primitives.{h,c}`).
 * Authored by l13-reviewer against the L13 brief and public header contracts.
 */

#define _POSIX_C_SOURCE 200809L

#include <pthread.h>
#include <stdalign.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#include <unistd.h>

#include "slime_primitives.h"

static int g_failures = 0;

#define CHECK_EQ_INT(name, got, want) \
    do { \
        int _g = (int)(got); \
        int _w = (int)(want); \
        if (_g != _w) { \
            fprintf(stderr, "FAIL [%s]: got %d, want %d\n", (name), _g, _w); \
            g_failures++; \
        } \
    } while (0)

#define CHECK_TRUE(name, cond) \
    do { \
        if (!(cond)) { \
            fprintf(stderr, "FAIL [%s]: condition false: %s\n", (name), #cond); \
            g_failures++; \
        } \
    } while (0)

typedef struct FaultRec {
    int             calls;
    SlimePrimStatus last_status;
    const char     *last_id;
} FaultRec;

static void record_fault(void *ctx, SlimePrimStatus st, const char *id) {
    FaultRec *r = (FaultRec *)ctx;
    r->calls++;
    r->last_status = st;
    r->last_id = id;
}

#if SLIME_PRIM_DEBUG
static void expect_child_trap(const char *name, void (*fn)(void)) {
    pid_t pid = fork();
    if (pid < 0) {
        fprintf(stderr, "FAIL [%s]: fork failed\n", name);
        g_failures++;
        return;
    }
    if (pid == 0) {
        fn();
        _exit(0);
    }
    int status = 0;
    if (waitpid(pid, &status, 0) < 0) {
        fprintf(stderr, "FAIL [%s]: waitpid failed\n", name);
        g_failures++;
        return;
    }
    if (!WIFSIGNALED(status)) {
        fprintf(stderr, "FAIL [%s]: expected trap signal in debug mode, exited %d\n",
                name, WEXITSTATUS(status));
        g_failures++;
    }
}

static void trap_bump_null_base(void) {
    SlimeBump bad_bump;
    bad_bump.base = NULL;
    bad_bump.cap = 128;
    bad_bump.offset = 16;
    bad_bump.high_water = 16;
    (void)slime_prim_bump_alloc_fast(&bad_bump, 8, 1);
}

static void trap_mmio_oob(void) {
    uint8_t mmbuf[2] = { 0x11, 0x22 };
    SlimeMmioRegion mm;
    (void)slime_prim_mmio_init(&mm, mmbuf, 1);
    (void)slime_prim_mmio_read_u8_fast(mm, 1);
}

static void trap_bf_oob(void) {
    (void)slime_prim_bf_get_u64_fast(0xFFULL, 60, 8);
}

static void trap_atomic_bad_order(void) {
    alignas(4) uint32_t cell = 1;
    volatile SlimeMemOrder bad = SLIME_ORDER_RELEASE;
    (void)slime_prim_atomic_load_u32_fast(&cell, bad);
}

static void trap_must_null_sink(void) {
    SLIME_PRIM_MUST(NULL, slime_prim_align_check((const void *)1, 8), "align.null_sink");
}
#endif

/* 1. Provenance hierarchy & slot reclamation (including out-of-order slots). */
static void test_prov_grandchild_and_slot_leak(void) {
    SlimeProvEntry backing[4];
    SlimeProvTable tbl;
    CHECK_EQ_INT("prov_init", slime_prim_prov_table_init(&tbl, backing, 4), SLIME_PRIM_OK);

    alignas(16) uint8_t buf[64];
    memset(buf, 0xAB, sizeof(buf));
    SlimeAllocId aid = slime_prim_alloc_id(101);
    SlimeProvToken root, c1, c2;

    CHECK_EQ_INT("prov_reg", slime_prim_prov_register(&tbl, buf, 64, 16, aid, &root), SLIME_PRIM_OK);
    CHECK_EQ_INT("prov_sub_c1", slime_prim_prov_sub(&tbl, root, 0, 32, 16, &c1), SLIME_PRIM_OK);
    CHECK_EQ_INT("prov_sub_c2", slime_prim_prov_sub(&tbl, c1, 0, 16, 16, &c2), SLIME_PRIM_OK);
    CHECK_EQ_INT("prov_pin_c2", slime_prim_prov_pin(&tbl, c2), SLIME_PRIM_OK);

    CHECK_EQ_INT("prov_revoke_c1_pinned", slime_prim_prov_revoke(&tbl, c1), SLIME_PRIM_ERR_PINNED);
    CHECK_EQ_INT("prov_revoke_root_pinned", slime_prim_prov_revoke(&tbl, root), SLIME_PRIM_ERR_PINNED);
    CHECK_EQ_INT("prov_unpin_c2", slime_prim_prov_unpin(&tbl, c2), SLIME_PRIM_OK);
    CHECK_EQ_INT("prov_revoke_root", slime_prim_prov_revoke(&tbl, root), SLIME_PRIM_OK);

    CHECK_EQ_INT("prov_c2_stale",
                 slime_prim_prov_check(&tbl, c2, buf, 16, 16, aid, 0),
                 SLIME_PRIM_ERR_STALE_PROV);
    CHECK_EQ_INT("prov_live_zero", (int)tbl.live_count, 0);

    SlimeProvToken fresh[4];
    for (int i = 0; i < 4; i++) {
        CHECK_EQ_INT("prov_fresh_reg",
                     slime_prim_prov_register(&tbl, buf, 16, 16, aid, &fresh[i]),
                     SLIME_PRIM_OK);
    }
    for (int i = 0; i < 4; i++) {
        CHECK_EQ_INT("prov_fresh_rev", slime_prim_prov_revoke(&tbl, fresh[i]), SLIME_PRIM_OK);
    }
    CHECK_EQ_INT("prov_live_zero_end", (int)tbl.live_count, 0);
}

/* 2. Debug-mode inline fast helpers and SLIME_PRIM_MUST contract. */
static void test_debug_fast_helpers(void) {
#if SLIME_PRIM_DEBUG
    expect_child_trap("trap_bump_null_base", trap_bump_null_base);
    expect_child_trap("trap_mmio_oob", trap_mmio_oob);
    expect_child_trap("trap_bf_oob", trap_bf_oob);
    expect_child_trap("trap_atomic_bad_order", trap_atomic_bad_order);
    expect_child_trap("trap_must_null_sink", trap_must_null_sink);

    alignas(4) uint32_t cell = 42;
    CHECK_EQ_INT("atomic_load_valid", slime_prim_atomic_load_u32_fast(&cell, SLIME_ORDER_ACQUIRE), 42);
    CHECK_EQ_INT("bf_full_64",
                 slime_prim_bf_get_u64_fast(0x123456789ABCDEF0ULL, 0, 64) == 0x123456789ABCDEF0ULL,
                 1);
#endif
    alignas(8) uint32_t u32 = 7;
    uint32_t out32 = 0;
    CHECK_EQ_INT("load_release_bad", slime_prim_atomic_load_u32(&u32, SLIME_ORDER_RELEASE, &out32), SLIME_PRIM_ERR_BAD_ORDER);
    CHECK_EQ_INT("load_acqrel_bad", slime_prim_atomic_load_u32(&u32, SLIME_ORDER_ACQ_REL, &out32), SLIME_PRIM_ERR_BAD_ORDER);
    CHECK_EQ_INT("store_acquire_bad", slime_prim_atomic_store_u32(&u32, 1, SLIME_ORDER_ACQUIRE), SLIME_PRIM_ERR_BAD_ORDER);
    CHECK_EQ_INT("store_acqrel_bad", slime_prim_atomic_store_u32(&u32, 1, SLIME_ORDER_ACQ_REL), SLIME_PRIM_ERR_BAD_ORDER);
    uint32_t exp = 7;
    int ok = 0;
    CHECK_EQ_INT("cas_rel_acq_bad",
                 slime_prim_atomic_cas_u32(&u32, &exp, 9, SLIME_ORDER_RELEASE, SLIME_ORDER_ACQUIRE, &ok),
                 SLIME_PRIM_ERR_BAD_ORDER);
    CHECK_EQ_INT("cas_rlx_acq_bad",
                 slime_prim_atomic_cas_u32(&u32, &exp, 9, SLIME_ORDER_RELAXED, SLIME_ORDER_ACQUIRE, &ok),
                 SLIME_PRIM_ERR_BAD_ORDER);

    uint64_t out64 = 0;
    CHECK_EQ_INT("bf_w0", slime_prim_bitfield_get_u64(0, 0, 0, &out64), SLIME_PRIM_ERR_BITFIELD_RANGE);
    CHECK_EQ_INT("bf_w65", slime_prim_bitfield_get_u64(0, 0, 65, &out64), SLIME_PRIM_ERR_BITFIELD_RANGE);
    CHECK_EQ_INT("bf_shift_ovf", slime_prim_bitfield_get_u64(0, 60, 5, &out64), SLIME_PRIM_ERR_BITFIELD_RANGE);
    CHECK_EQ_INT("bf_val_ovf", slime_prim_bitfield_set_u64(0, 4, 3, 8, &out64), SLIME_PRIM_ERR_BITFIELD_RANGE);
    CHECK_EQ_INT("bf_full_w64_set", slime_prim_bitfield_set_u64(0, 0, 64, ~0ULL, &out64), SLIME_PRIM_OK);
    CHECK_TRUE("bf_full_w64_val", out64 == ~0ULL);

    FaultRec rec = {0, SLIME_PRIM_OK, NULL};
    SlimePrimTrapSink sink = { record_fault, &rec };
    SLIME_PRIM_MUST(&sink, slime_prim_align_check((const void *)1, 8), "test.align");
#if SLIME_PRIM_DEBUG
    CHECK_EQ_INT("must_invokes_sink", rec.calls, 1);
    CHECK_EQ_INT("must_status", rec.last_status, SLIME_PRIM_ERR_INVALID_ALIGN);
#endif
}

/* 3. DMA handoff adversarial transitions & pin identity. */
static void test_dma_prepare_overwrite_and_foreign_pin(void) {
    SlimeProvEntry backing[4];
    SlimeProvTable tbl;
    CHECK_EQ_INT("dma_prov_init", slime_prim_prov_table_init(&tbl, backing, 4), SLIME_PRIM_OK);

    alignas(64) uint8_t buf[64];
    memset(buf, 0, sizeof(buf));
    SlimeAllocId aid = slime_prim_alloc_id(202);
    SlimeProvToken tok;
    CHECK_EQ_INT("dma_prov_reg", slime_prim_prov_register(&tbl, buf, 64, 64, aid, &tok), SLIME_PRIM_OK);

    SlimeDmaDesc desc;
    memset(&desc, 0, sizeof(desc));
    CHECK_EQ_INT("dma_prep",
                 slime_prim_dma_prepare(&desc, &tbl, tok, buf, 64, 64, aid, SLIME_DMA_TO_DEVICE, 1),
                 SLIME_PRIM_OK);
    CHECK_EQ_INT("dma_submit", slime_prim_dma_submit(&desc, &tbl, NULL), SLIME_PRIM_OK);
    CHECK_EQ_INT("dma_cpu_busy", slime_prim_dma_cpu_access(&desc, &tbl), SLIME_PRIM_ERR_DMA_BUSY);

    CHECK_EQ_INT("dma_prepare_inflight_busy",
                 slime_prim_dma_prepare(&desc, &tbl, tok, buf, 64, 64, aid, SLIME_DMA_TO_DEVICE, 2),
                 SLIME_PRIM_ERR_DMA_BUSY);
    CHECK_EQ_INT("dma_cancel", slime_prim_dma_cancel(&desc, &tbl, 1), SLIME_PRIM_OK);
    CHECK_EQ_INT("dma_reclaim", slime_prim_dma_reclaim(&desc, &tbl, NULL), SLIME_PRIM_OK);

    uint32_t owner_pins = 1;
    SlimePin foreign_pin;
    memset(&foreign_pin, 0, sizeof(foreign_pin));
    foreign_pin.owner_pins = &owner_pins;
    foreign_pin.ptr = buf;
    foreign_pin.len = 64;
    foreign_pin.active = 1;

    SlimeDmaDesc d2;
    memset(&d2, 0, sizeof(d2));
    CHECK_EQ_INT("dma2_prep",
                 slime_prim_dma_prepare(&d2, &tbl, tok, buf, 64, 64, aid, SLIME_DMA_FROM_DEVICE, 10),
                 SLIME_PRIM_OK);
    CHECK_EQ_INT("dma2_submit_no_pin", slime_prim_dma_submit(&d2, &tbl, NULL), SLIME_PRIM_OK);
    CHECK_EQ_INT("dma2_complete", slime_prim_dma_complete(&d2, &tbl, 10, 32), SLIME_PRIM_OK);
    CHECK_EQ_INT("dma2_reclaim_foreign_rejected",
                 slime_prim_dma_reclaim(&d2, &tbl, &foreign_pin),
                 SLIME_PRIM_ERR_INVALID_ARG);
    CHECK_EQ_INT("foreign_pin_still_active", foreign_pin.active, 1);
    CHECK_EQ_INT("foreign_owner_pins_intact", (int)owner_pins, 1);
    CHECK_EQ_INT("dma2_reclaim_clean", slime_prim_dma_reclaim(&d2, &tbl, NULL), SLIME_PRIM_OK);
    CHECK_EQ_INT("dma_prov_revoke", slime_prim_prov_revoke(&tbl, tok), SLIME_PRIM_OK);
}

/* 4. Typed init & union edge cases. */
static int g_drops = 0;
static void count_drop(void *ptr, void *ctx) {
    (void)ptr;
    (void)ctx;
    g_drops++;
}

static void test_init_and_union_boundaries(void) {
    alignas(8) uint8_t buf[16];
    uint64_t val = 0x1122334455667788ULL;
    SlimeInitSlot slot;
    memset(&slot, 0, sizeof(slot));
    g_drops = 0;

    CHECK_EQ_INT("init_begin", slime_prim_init_begin(&slot, buf, sizeof(val), 8, 1), SLIME_PRIM_OK);
    CHECK_EQ_INT("init_write", slime_prim_init_write(&slot, &val, sizeof(val), 1), SLIME_PRIM_OK);
    CHECK_EQ_INT("init_begin_overwrites_valid_rejected",
                 slime_prim_init_begin(&slot, buf, sizeof(val), 8, 1),
                 SLIME_PRIM_ERR_ALREADY_INIT);

    /* Drop cleanly before reusing slot. */
    CHECK_EQ_INT("init_drop1", slime_prim_init_drop(&slot, count_drop, NULL), SLIME_PRIM_OK);
    CHECK_EQ_INT("init_begin2", slime_prim_init_begin(&slot, buf, sizeof(val), 8, 2), SLIME_PRIM_OK);
    CHECK_EQ_INT("init_write2", slime_prim_init_write(&slot, &val, sizeof(val), 2), SLIME_PRIM_OK);
    CHECK_EQ_INT("init_drop2", slime_prim_init_drop(&slot, count_drop, NULL), SLIME_PRIM_OK);
    CHECK_EQ_INT("init_double_drop", slime_prim_init_drop(&slot, count_drop, NULL), SLIME_PRIM_ERR_DOUBLE_DROP);
    CHECK_EQ_INT("drop_count_2", g_drops, 2);
    CHECK_EQ_INT("init_fail_after_drop_rejected",
                 slime_prim_init_fail(&slot),
                 SLIME_PRIM_ERR_DOUBLE_DROP);

    void *high = (void *)(uintptr_t)(~(uintptr_t)0 - 7u);
    SlimeInitSlot ovf_slot;
    memset(&ovf_slot, 0, sizeof(ovf_slot));
    CHECK_EQ_INT("init_begin_range_overflow",
                 slime_prim_init_begin(&ovf_slot, high, 16, 1, 3),
                 SLIME_PRIM_ERR_OVERFLOW);
    SlimeUnionSlot uslot;
    CHECK_EQ_INT("union_init_range_overflow",
                 slime_prim_union_init(&uslot, high, 16),
                 SLIME_PRIM_ERR_OVERFLOW);
}

/* 5. Disjoint ranges & overflow checks. */
static void test_disjoint_and_align_controls(void) {
    size_t out = 0;
    CHECK_EQ_INT("align_up_0", slime_prim_align_up(0, 16, &out), SLIME_PRIM_OK);
    CHECK_TRUE("align_up_0_val", out == 0);
    CHECK_EQ_INT("align_up_bad3", slime_prim_align_up(1, 3, &out), SLIME_PRIM_ERR_INVALID_ALIGN);
    CHECK_EQ_INT("align_up_ovf", slime_prim_align_up((size_t)-1, 16, &out), SLIME_PRIM_ERR_OVERFLOW);

    int disj = 0;
    SlimeByteRange a = { 100, 8 };
    SlimeByteRange b = { 108, 8 };
    CHECK_EQ_INT("adj_ok", slime_prim_ranges_disjoint(a, b, &disj), SLIME_PRIM_OK);
    CHECK_EQ_INT("adj_disj", disj, 1);

    SlimeByteRange c = { 107, 8 };
    CHECK_EQ_INT("ovl_ok", slime_prim_ranges_disjoint(a, c, &disj), SLIME_PRIM_OK);
    CHECK_EQ_INT("ovl_not_disj", disj, 0);

    SlimeByteRange ovf = { (uintptr_t)-4, 16 };
    CHECK_EQ_INT("rng_ovf", slime_prim_ranges_disjoint(ovf, a, &disj), SLIME_PRIM_ERR_OVERFLOW);

    uint8_t buf[16];
    memset(buf, 0x55, sizeof(buf));
    CHECK_EQ_INT("copy_ovl", slime_prim_copy_disjoint(buf + 1, buf, 8), SLIME_PRIM_ERR_OVERLAP);
    CHECK_EQ_INT("copy_adj", slime_prim_copy_disjoint(buf + 8, buf, 8), SLIME_PRIM_OK);
}

/* 6. DMA cross-thread state visibility (TSan clean). */
typedef struct DmaRaceCtx {
    SlimeDmaDesc *desc;
    uint64_t      seq;
} DmaRaceCtx;

static void *dma_device_thread(void *arg) {
    DmaRaceCtx *ctx = (DmaRaceCtx *)arg;
    (void)slime_prim_dma_complete(ctx->desc, NULL, ctx->seq, 16);
    return NULL;
}

static void test_dma_concurrent_complete_tsan(void) {
    alignas(64) uint8_t buf[64];
    memset(buf, 0, sizeof(buf));
    SlimeAllocId aid = slime_prim_alloc_id(303);
    SlimeProvToken tok = { 0, 1, 303 };
    SlimeDmaDesc desc;
    memset(&desc, 0, sizeof(desc));
    CHECK_EQ_INT("dma_race_prep",
                 slime_prim_dma_prepare(&desc, NULL, tok, buf, 64, 64, aid, SLIME_DMA_FROM_DEVICE, 77),
                 SLIME_PRIM_OK);
    CHECK_EQ_INT("dma_race_submit", slime_prim_dma_submit(&desc, NULL, NULL), SLIME_PRIM_OK);

    DmaRaceCtx ctx = { &desc, 77 };
    pthread_t th;
    if (pthread_create(&th, NULL, dma_device_thread, &ctx) != 0) {
        fprintf(stderr, "FAIL [pthread_create]\n");
        g_failures++;
        return;
    }
    for (int i = 0; i < 10000; i++) {
        if (slime_prim_dma_cpu_access(&desc, NULL) == SLIME_PRIM_OK) {
            break;
        }
    }
    pthread_join(th, NULL);
    CHECK_EQ_INT("dma_race_reclaim", slime_prim_dma_reclaim(&desc, NULL, NULL), SLIME_PRIM_OK);
}

int main(void) {
    test_prov_grandchild_and_slot_leak();
    test_debug_fast_helpers();
    test_dma_prepare_overwrite_and_foreign_pin();
    test_init_and_union_boundaries();
    test_disjoint_and_align_controls();
    test_dma_concurrent_complete_tsan();
    if (g_failures > 0) {
        fprintf(stderr, "L13 review adversarial C suite: %d failure(s)\n", g_failures);
        return 1;
    }
    printf("L13 review adversarial C suite: PASS\n");
    return 0;
}
