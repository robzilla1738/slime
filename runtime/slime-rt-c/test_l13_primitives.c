/*
 * Unit, negative precondition, ABA, and debug trap tests for every trusted
 * operation declared in `slime_primitives.h`.
 */

#define _POSIX_C_SOURCE 200809L

#include <stdalign.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#include <unistd.h>

#include "slime_primitives.h"

#define CHECK(cond) \
    do { \
        if (!(cond)) { \
            fprintf(stderr, "FAIL %s:%d: %s\n", __FILE__, __LINE__, #cond); \
            exit(1); \
        } \
    } while (0)

typedef struct FaultCapture {
    int count;
    SlimePrimStatus last_status;
    const char *last_id;
} FaultCapture;

static void capture_fault(void *ctx, SlimePrimStatus st, const char *id) {
    FaultCapture *fc = (FaultCapture *)ctx;
    fc->count += 1;
    fc->last_status = st;
    fc->last_id = id;
}

static void drop_counter(void *ptr, void *ctx) {
    (void)ptr;
    int *drops = (int *)ctx;
    *drops += 1;
}

static void test_alloc_id_and_mismatch(void) {
    SlimeAllocId a = slime_prim_alloc_id(1u);
    SlimeAllocId b = slime_prim_alloc_id(2u);
    SlimeAllocId z = slime_prim_alloc_id(0u);
    CHECK(slime_prim_alloc_id_match(a, a) == SLIME_PRIM_OK);
    CHECK(slime_prim_alloc_id_match(a, b) == SLIME_PRIM_ERR_ALLOC_MISMATCH);
    CHECK(slime_prim_alloc_id_match(z, a) == SLIME_PRIM_ERR_INVALID_ARG);
    CHECK(slime_prim_alloc_id_from_owner(&a).value != slime_prim_alloc_id_from_owner(&b).value);
}

static void test_alignment_checks(void) {
    alignas(64) uint8_t buf[128];
    CHECK(slime_prim_align_is_pow2(64));
    CHECK(!slime_prim_align_is_pow2(0));
    CHECK(!slime_prim_align_is_pow2(12));
    CHECK(slime_prim_align_check(buf, 64) == SLIME_PRIM_OK);
    CHECK(slime_prim_align_check(buf + 1, 64) == SLIME_PRIM_ERR_INVALID_ALIGN);
    CHECK(slime_prim_align_check(NULL, 8) == SLIME_PRIM_ERR_NULL_PTR);
    CHECK(slime_prim_align_check(buf, 3) == SLIME_PRIM_ERR_INVALID_ALIGN);
    size_t out = 0;
    CHECK(slime_prim_align_up(17, 16, &out) == SLIME_PRIM_OK && out == 32);
    CHECK(slime_prim_align_up((size_t)-1, 16, &out) == SLIME_PRIM_ERR_OVERFLOW);
    CHECK(slime_prim_align_up(16, 6, &out) == SLIME_PRIM_ERR_INVALID_ALIGN);
}

static void test_disjoint_ranges_and_copy(void) {
    uint8_t buf[64];
    for (size_t i = 0; i < sizeof(buf); i++) {
        buf[i] = (uint8_t)i;
    }
    SlimeByteRange full = { (uintptr_t)buf, 32 };
    SlimeByteRange left = {0}, right = {0};
    CHECK(slime_prim_split_range(full, 16, &left, &right) == SLIME_PRIM_OK);
    int disj = 0;
    CHECK(slime_prim_ranges_disjoint(left, right, &disj) == SLIME_PRIM_OK && disj == 1);
    SlimeByteRange ov = { (uintptr_t)(buf + 8), 16 };
    CHECK(slime_prim_ranges_disjoint(left, ov, &disj) == SLIME_PRIM_OK && disj == 0);
    SlimeByteRange wrap = { (uintptr_t)-4, 8 };
    CHECK(slime_prim_ranges_disjoint(left, wrap, &disj) == SLIME_PRIM_ERR_OVERFLOW);
    CHECK(slime_prim_split_range(full, 33, &left, &right) == SLIME_PRIM_ERR_OOB);
    CHECK(slime_prim_copy_disjoint(buf + 16, buf, 16) == SLIME_PRIM_OK);
    CHECK(memcmp(buf + 16, buf, 16) == 0);
    CHECK(slime_prim_copy_disjoint(buf + 4, buf, 16) == SLIME_PRIM_ERR_OVERLAP);
    CHECK(slime_prim_range_valid(NULL, 4) == SLIME_PRIM_ERR_NULL_PTR);
    CHECK(slime_prim_range_valid(NULL, 0) == SLIME_PRIM_OK);
}

static void test_provenance_sub_pin_revoke_aba(void) {
    alignas(64) uint8_t mem[128];
    SlimeProvEntry entries[8];
    SlimeProvTable tbl;
    CHECK(slime_prim_prov_table_init(&tbl, entries, 8) == SLIME_PRIM_OK);
    SlimeAllocId aid = slime_prim_alloc_id(101u);
    SlimeAllocId other = slime_prim_alloc_id(202u);

    SlimeProvToken root = {0};
    CHECK(slime_prim_prov_register(&tbl, mem, 128, 64, aid, &root) == SLIME_PRIM_OK);
    SlimeProvToken child = {0};
    CHECK(slime_prim_prov_sub(&tbl, root, 16, 32, 16, &child) == SLIME_PRIM_OK);
    CHECK(slime_prim_prov_sub(&tbl, root, 120, 16, 8, &child) == SLIME_PRIM_ERR_OOB);
    CHECK(slime_prim_prov_sub(&tbl, root, 1, 16, 16, &child) == SLIME_PRIM_ERR_INVALID_ALIGN);

    CHECK(slime_prim_prov_check(&tbl, child, mem + 16, 32, 16, aid, 1) == SLIME_PRIM_OK);
    CHECK(slime_prim_prov_check(&tbl, child, mem + 16, 33, 16, aid, 0) == SLIME_PRIM_ERR_OOB);
    CHECK(slime_prim_prov_check(&tbl, child, mem + 16, 16, 16, other, 0) == SLIME_PRIM_ERR_ALLOC_MISMATCH);

    /* Pinning child blocks root revocation and require_unpinned checks. */
    CHECK(slime_prim_prov_pin(&tbl, child) == SLIME_PRIM_OK);
    CHECK(slime_prim_prov_check(&tbl, root, mem, 16, 16, aid, 1) == SLIME_PRIM_ERR_PINNED);
    CHECK(slime_prim_prov_revoke(&tbl, root) == SLIME_PRIM_ERR_PINNED);
    CHECK(slime_prim_prov_unpin(&tbl, child) == SLIME_PRIM_OK);
    CHECK(slime_prim_prov_unpin(&tbl, child) == SLIME_PRIM_ERR_INVALID_ARG);

    /* Revoking root invalidates derived child immediately. */
    CHECK(slime_prim_prov_revoke(&tbl, root) == SLIME_PRIM_OK);
    CHECK(slime_prim_prov_check(&tbl, root, mem, 16, 16, aid, 0) == SLIME_PRIM_ERR_STALE_PROV);
    CHECK(slime_prim_prov_check(&tbl, child, mem + 16, 16, 16, aid, 0) == SLIME_PRIM_ERR_STALE_PROV);

    /* Grandchild pin blocks intermediate parent revocation AND root revocation. */
    SlimeProvToken p_root = {0}, p_mid = {0}, p_leaf = {0};
    CHECK(slime_prim_prov_register(&tbl, mem, 128, 64, aid, &p_root) == SLIME_PRIM_OK);
    CHECK(slime_prim_prov_sub(&tbl, p_root, 0, 64, 16, &p_mid) == SLIME_PRIM_OK);
    CHECK(slime_prim_prov_sub(&tbl, p_mid, 16, 32, 16, &p_leaf) == SLIME_PRIM_OK);
    CHECK(slime_prim_prov_pin(&tbl, p_leaf) == SLIME_PRIM_OK);
    CHECK(slime_prim_prov_revoke(&tbl, p_mid) == SLIME_PRIM_ERR_PINNED);
    CHECK(slime_prim_prov_revoke(&tbl, p_root) == SLIME_PRIM_ERR_PINNED);
    CHECK(slime_prim_prov_unpin(&tbl, p_leaf) == SLIME_PRIM_OK);

    /* Revoking root reclaims all descendants (live_count returns to 0, no slot leak). */
    size_t live_before = tbl.live_count;
    CHECK(live_before == 3);
    CHECK(slime_prim_prov_revoke(&tbl, p_root) == SLIME_PRIM_OK);
    CHECK(tbl.live_count == 0);
    CHECK(slime_prim_prov_check(&tbl, p_mid, mem, 16, 16, aid, 0) == SLIME_PRIM_ERR_STALE_PROV);
    CHECK(slime_prim_prov_check(&tbl, p_leaf, mem + 16, 16, 16, aid, 0) == SLIME_PRIM_ERR_STALE_PROV);

    /* Exhausted generation permanently retires slot (prevents ABA). */
    tbl.entries[0].gen = UINT32_MAX;
    tbl.entries[0].alive = 0;
    tbl.entries[0].retired = 0;
    SlimeProvToken last = {0};
    CHECK(slime_prim_prov_register(&tbl, mem, 16, 16, aid, &last) == SLIME_PRIM_OK);
    CHECK(last.slot == 0 && last.gen == UINT32_MAX);
    CHECK(slime_prim_prov_revoke(&tbl, last) == SLIME_PRIM_OK);
    CHECK(tbl.entries[0].retired == 1);
    SlimeProvToken next = {0};
    CHECK(slime_prim_prov_register(&tbl, mem, 16, 16, aid, &next) == SLIME_PRIM_OK);
    CHECK(next.slot != 0);
}

static void test_typed_init_and_rollback(void) {
    alignas(8) uint64_t storage = 0;
    uint64_t val = 0xDEADBEEFCAFEBABEULL;
    SlimeInitSlot slot = {0};
    void *out = NULL;
    int drops = 0;

    CHECK(slime_prim_init_begin(&slot, &storage, sizeof(storage), 8, 1u) == SLIME_PRIM_OK);
    CHECK(slime_prim_init_begin(&slot, (void *)(uintptr_t)~(uintptr_t)7, 16, 8, 1u) == SLIME_PRIM_ERR_OVERFLOW);
    CHECK(slime_prim_init_assume_read(&slot, 1u, &out) == SLIME_PRIM_ERR_UNINIT);
    CHECK(slime_prim_init_drop(&slot, drop_counter, &drops) == SLIME_PRIM_ERR_UNINIT);
    CHECK(drops == 0);

    CHECK(slime_prim_init_write(&slot, &val, sizeof(val), 2u) == SLIME_PRIM_ERR_INVALID_ARG);
    CHECK(slime_prim_init_write(&slot, &val, 4, 1u) == SLIME_PRIM_ERR_OOB);
    CHECK(slime_prim_init_write(&slot, &val, sizeof(val), 1u) == SLIME_PRIM_OK);
    CHECK(slime_prim_init_begin(&slot, &storage, sizeof(storage), 8, 1u) == SLIME_PRIM_ERR_ALREADY_INIT);
    CHECK(slime_prim_init_write(&slot, &val, sizeof(val), 1u) == SLIME_PRIM_ERR_ALREADY_INIT);
    CHECK(slime_prim_init_assume_read(&slot, 2u, &out) == SLIME_PRIM_ERR_INVALID_ARG);
    CHECK(slime_prim_init_assume_read(&slot, 1u, &out) == SLIME_PRIM_OK);
    CHECK(*(uint64_t *)out == val);
    CHECK(slime_prim_init_drop(&slot, drop_counter, &drops) == SLIME_PRIM_OK && drops == 1);
    CHECK(slime_prim_init_fail(&slot) == SLIME_PRIM_ERR_DOUBLE_DROP);
    CHECK(slime_prim_init_drop(&slot, drop_counter, &drops) == SLIME_PRIM_ERR_DOUBLE_DROP && drops == 1);
    CHECK(slime_prim_init_assume_read(&slot, 1u, &out) == SLIME_PRIM_ERR_UNINIT);

    /* Failed initialization skips destructor cleanly. */
    CHECK(slime_prim_init_begin(&slot, &storage, sizeof(storage), 8, 1u) == SLIME_PRIM_OK);
    CHECK(slime_prim_init_fail(&slot) == SLIME_PRIM_OK);
    CHECK(slime_prim_init_assume_read(&slot, 1u, &out) == SLIME_PRIM_ERR_UNINIT);
    CHECK(slime_prim_init_drop(&slot, drop_counter, &drops) == SLIME_PRIM_ERR_UNINIT && drops == 1);
}

static void test_atomic_order_validation(void) {
    alignas(8) uint64_t a64 = 10;
    alignas(4) uint32_t a32 = 1;
    uint64_t out64 = 0, exp64 = 10;
    uint32_t out32 = 0, exp32 = 1;
    int ok = 0;

    CHECK(slime_prim_atomic_load_u32(&a32, SLIME_ORDER_RELEASE, &out32) == SLIME_PRIM_ERR_BAD_ORDER);
    CHECK(slime_prim_atomic_load_u32(&a32, SLIME_ORDER_ACQ_REL, &out32) == SLIME_PRIM_ERR_BAD_ORDER);
    CHECK(slime_prim_atomic_store_u32(&a32, 2, SLIME_ORDER_ACQUIRE) == SLIME_PRIM_ERR_BAD_ORDER);
    CHECK(slime_prim_atomic_store_u32(&a32, 2, SLIME_ORDER_ACQ_REL) == SLIME_PRIM_ERR_BAD_ORDER);
    CHECK(slime_prim_atomic_cas_u32(&a32, &exp32, 5, SLIME_ORDER_RELEASE, SLIME_ORDER_ACQUIRE, &ok) == SLIME_PRIM_ERR_BAD_ORDER);
    CHECK(slime_prim_atomic_cas_u32(&a32, &exp32, 5, SLIME_ORDER_ACQUIRE, SLIME_ORDER_SEQ_CST, &ok) == SLIME_PRIM_ERR_BAD_ORDER);
    CHECK(slime_prim_atomic_cas_u32(&a32, &exp32, 5, SLIME_ORDER_ACQ_REL, SLIME_ORDER_RELEASE, &ok) == SLIME_PRIM_ERR_BAD_ORDER);

    CHECK(slime_prim_atomic_cas_u32(&a32, &exp32, 5, SLIME_ORDER_ACQ_REL, SLIME_ORDER_ACQUIRE, &ok) == SLIME_PRIM_OK && ok == 1);
    CHECK(slime_prim_atomic_fetch_add_u32(&a32, 7, SLIME_ORDER_ACQ_REL, &out32) == SLIME_PRIM_OK && out32 == 5);
    CHECK(slime_prim_atomic_load_u32(&a32, SLIME_ORDER_ACQUIRE, &out32) == SLIME_PRIM_OK && out32 == 12);

    CHECK(slime_prim_atomic_cas_u64(&a64, &exp64, 99, SLIME_ORDER_SEQ_CST, SLIME_ORDER_ACQUIRE, &ok) == SLIME_PRIM_OK && ok == 1);
    CHECK(slime_prim_atomic_load_u64(&a64, SLIME_ORDER_ACQUIRE, &out64) == SLIME_PRIM_OK && out64 == 99);
    CHECK(slime_prim_atomic_load_u64((const uint64_t *)(((uintptr_t)&a64) | 1), SLIME_ORDER_RELAXED, &out64) == SLIME_PRIM_ERR_INVALID_ALIGN);
    CHECK(slime_prim_atomic_thread_fence(SLIME_ORDER_RELEASE) == SLIME_PRIM_OK);
}

static void test_dma_handoff_cancel_reclaim(void) {
    alignas(64) uint8_t dma_buf[64];
    SlimeProvEntry entries[4];
    SlimeProvTable tbl;
    CHECK(slime_prim_prov_table_init(&tbl, entries, 4) == SLIME_PRIM_OK);
    SlimeAllocId aid = slime_prim_alloc_id(7u);
    SlimeProvToken tok = {0};
    CHECK(slime_prim_prov_register(&tbl, dma_buf, sizeof(dma_buf), 64, aid, &tok) == SLIME_PRIM_OK);

    SlimeDmaDesc d = {0};
    CHECK(slime_prim_dma_prepare(&d, &tbl, tok, dma_buf, 64, 64, aid, SLIME_DMA_TO_DEVICE, 11u) == SLIME_PRIM_OK);
    CHECK(slime_prim_dma_cpu_access(&d, &tbl) == SLIME_PRIM_OK);
    CHECK(slime_prim_dma_submit(&d, &tbl, NULL) == SLIME_PRIM_OK);
    /* In-flight descriptor cannot be overwritten by prepare. */
    CHECK(slime_prim_dma_prepare(&d, &tbl, tok, dma_buf, 64, 64, aid, SLIME_DMA_TO_DEVICE, 99u) == SLIME_PRIM_ERR_DMA_BUSY);
    CHECK(slime_prim_dma_cpu_access(&d, &tbl) == SLIME_PRIM_ERR_DMA_BUSY);
    CHECK(slime_prim_dma_submit(&d, &tbl, NULL) == SLIME_PRIM_ERR_DMA_BUSY);
    CHECK(slime_prim_dma_reclaim(&d, &tbl, NULL) == SLIME_PRIM_ERR_DMA_BUSY);
    CHECK(slime_prim_prov_revoke(&tbl, tok) == SLIME_PRIM_ERR_PINNED);

    /* Stale sequence completion and oversized transfer rejected. */
    CHECK(slime_prim_dma_complete(&d, &tbl, 10u, 32) == SLIME_PRIM_ERR_DMA_STALE_SEQ);
    CHECK(slime_prim_dma_complete(&d, &tbl, 11u, 65) == SLIME_PRIM_ERR_OOB);

    /* Device cancellation blocks CPU reads until reclaim and blocks late completion. */
    CHECK(slime_prim_dma_cancel(&d, &tbl, 11u) == SLIME_PRIM_OK);
    CHECK(slime_prim_dma_complete(&d, &tbl, 11u, 16) == SLIME_PRIM_ERR_DMA_STATE);
    CHECK(slime_prim_dma_cpu_access(&d, &tbl) == SLIME_PRIM_ERR_CANCELLED);
    CHECK(slime_prim_dma_reclaim(&d, &tbl, NULL) == SLIME_PRIM_OK);
    CHECK(slime_prim_dma_reclaim(&d, &tbl, NULL) == SLIME_PRIM_ERR_DMA_STATE);

    /* Integration with L11 SlimeGrowBuf + SlimePin, rejecting foreign pin on reclaim. */
    SlimeFixedBuffer fb;
    uint8_t backing[256];
    slime_fixed_init(&fb, backing, sizeof(backing));
    SlimeGrowBuf gb;
    CHECK(slime_buf_init(&gb, slime_fixed_resource(&fb), 1, 1) == SLIME_ALLOC_OK);
    uint8_t byte = 0x5A;
    CHECK(slime_buf_try_push(&gb, &byte) == SLIME_ALLOC_OK);
    SlimePin pin, foreign_pin;
    CHECK(slime_pin_buf(&gb, &pin) == SLIME_ALLOC_OK);
    CHECK(slime_pin_buf(&gb, &foreign_pin) == SLIME_ALLOC_OK);
    SlimeProvToken gtok = {0};
    CHECK(slime_prim_prov_register(&tbl, gb.data, gb.len, 1, aid, &gtok) == SLIME_PRIM_OK);
    CHECK(slime_prim_dma_prepare(&d, &tbl, gtok, gb.data, gb.len, 1, aid, SLIME_DMA_FROM_DEVICE, 12u) == SLIME_PRIM_OK);
    CHECK(slime_prim_dma_submit(&d, &tbl, &pin) == SLIME_PRIM_OK);
    CHECK(slime_buf_try_reserve(&gb, 64) == SLIME_ALLOC_PINNED);
    CHECK(slime_prim_dma_complete(&d, &tbl, 12u, 1) == SLIME_PRIM_OK);
    CHECK(slime_prim_dma_cpu_access(&d, &tbl) == SLIME_PRIM_OK);
    CHECK(slime_prim_dma_reclaim(&d, &tbl, NULL) == SLIME_PRIM_ERR_PINNED);
    CHECK(slime_prim_dma_reclaim(&d, &tbl, &foreign_pin) == SLIME_PRIM_ERR_INVALID_ARG);
    CHECK(foreign_pin.active && gb.pin_count == 2);
    CHECK(slime_prim_dma_reclaim(&d, &tbl, &pin) == SLIME_PRIM_OK);
    CHECK(!pin.active && foreign_pin.active && gb.pin_count == 1);
    CHECK(slime_unpin(&foreign_pin) == SLIME_ALLOC_OK);
    CHECK(gb.pin_count == 0);
    CHECK(slime_prim_prov_revoke(&tbl, gtok) == SLIME_PRIM_OK);
    CHECK(slime_buf_drop(&gb) == SLIME_ALLOC_OK);
}

static void test_mmio_and_bitfields(void) {
    alignas(8) uint8_t regs[16] = {0};
    SlimeMmioRegion mm;
    CHECK(slime_prim_mmio_init(&mm, regs, sizeof(regs)) == SLIME_PRIM_OK);
    uint32_t v32 = 0;
    uint8_t v8 = 0;
    CHECK(slime_prim_mmio_write_u32(&mm, 4, 0x12345678u) == SLIME_PRIM_OK);
    CHECK(slime_prim_mmio_read_u32(&mm, 4, &v32) == SLIME_PRIM_OK && v32 == 0x12345678u);
    CHECK(slime_prim_mmio_read_u32(&mm, 2, &v32) == SLIME_PRIM_ERR_MMIO_ALIGN);
    CHECK(slime_prim_mmio_read_u32(&mm, 14, &v32) == SLIME_PRIM_ERR_OOB);
    CHECK(slime_prim_mmio_write_u8(&mm, 15, 0xA5u) == SLIME_PRIM_OK);
    CHECK(slime_prim_mmio_read_u8(&mm, 15, &v8) == SLIME_PRIM_OK && v8 == 0xA5u);

    uint64_t word = 0, field = 0;
    CHECK(slime_prim_bitfield_set_u64(0, 12, 40, 0x123456789ULL, &word) == SLIME_PRIM_OK);
    CHECK(slime_prim_bitfield_get_u64(word, 12, 40, &field) == SLIME_PRIM_OK && field == 0x123456789ULL);
    CHECK(slime_prim_bitfield_get_u64(word, 60, 8, &field) == SLIME_PRIM_ERR_BITFIELD_RANGE);
    CHECK(slime_prim_bitfield_get_u64(word, 0, 0, &field) == SLIME_PRIM_ERR_BITFIELD_RANGE);
    CHECK(slime_prim_bitfield_set_u64(word, 0, 4, 16u, &word) == SLIME_PRIM_ERR_BITFIELD_RANGE);
    CHECK(slime_prim_bitfield_set_u64(0, 0, 64, UINT64_MAX, &word) == SLIME_PRIM_OK && word == UINT64_MAX);
}

static void test_union_tag_and_barrier(void) {
    alignas(8) uint8_t raw[16] = {0};
    SlimeUnionSlot u;
    CHECK(slime_prim_union_init(&u, (void *)(uintptr_t)~(uintptr_t)7, 16) == SLIME_PRIM_ERR_OVERFLOW);
    CHECK(slime_prim_union_init(&u, raw, sizeof(raw)) == SLIME_PRIM_OK);
    uint64_t x = 42, y = 0;
    CHECK(slime_prim_union_read(&u, 1u, &y, sizeof(y)) == SLIME_PRIM_ERR_UNION_TAG);
    CHECK(slime_prim_union_write(&u, 1u, &x, sizeof(x)) == SLIME_PRIM_OK);
    CHECK(slime_prim_union_read(&u, 2u, &y, sizeof(y)) == SLIME_PRIM_ERR_UNION_TAG);
    CHECK(slime_prim_union_read(&u, 1u, &y, 4) == SLIME_PRIM_ERR_OOB);
    CHECK(slime_prim_union_read(&u, 1u, &y, sizeof(y)) == SLIME_PRIM_OK && y == 42);
    slime_prim_compiler_barrier();
}

#if SLIME_PRIM_DEBUG
static void expect_debug_trap(void (*fn)(void)) {
    pid_t pid = fork();
    CHECK(pid >= 0);
    if (pid == 0) {
        fn();
        _exit(0);
    }
    int status = 0;
    CHECK(waitpid(pid, &status, 0) == pid);
    CHECK(WIFSIGNALED(status));
}

static void trap_null_bump(void) {
    SlimeBump b = { NULL, 64, 16, 16 };
    (void)slime_prim_bump_alloc_fast(&b, 8, 1);
}

static void trap_mmio_oob(void) {
    uint8_t byte = 0x11;
    SlimeMmioRegion r = { &byte, 1 };
    (void)slime_prim_mmio_read_u8_fast(r, 1);
}

static void trap_bf_oob(void) {
    (void)slime_prim_bf_get_u64_fast(0, 60, 8);
}

static void trap_must_null_sink(void) {
    SLIME_PRIM_MUST(NULL, slime_prim_align_check((const void *)1, 8), "prim.align_pow2");
}
#endif

static void test_obligation_registry_and_debug_sink(void) {
    size_t n = slime_prim_obligation_count();
    CHECK(n == 19);
    for (size_t i = 0; i < n; i++) {
        const SlimePrimObligation *ob = slime_prim_obligation_at(i);
        CHECK(ob && ob->id && ob->name && ob->category && ob->precondition && ob->check_mode);
        CHECK(strlen(ob->precondition) > 8);
        for (size_t j = i + 1; j < n; j++) {
            CHECK(strcmp(ob->id, slime_prim_obligation_at(j)->id) != 0);
        }
    }
    CHECK(slime_prim_obligation_at(n) == NULL);

    FaultCapture fc = {0};
    SlimePrimTrapSink sink = { capture_fault, &fc };
    SLIME_PRIM_MUST(&sink, slime_prim_align_check((const void *)1, 8), "prim.align_pow2");
#if SLIME_PRIM_DEBUG
    CHECK(fc.count == 1 && fc.last_status == SLIME_PRIM_ERR_INVALID_ALIGN);
    CHECK(slime_prim_status_trap_code(fc.last_status) == SLIME_TRAP_ALIGNMENT);
    expect_debug_trap(trap_null_bump);
    expect_debug_trap(trap_mmio_oob);
    expect_debug_trap(trap_bf_oob);
    expect_debug_trap(trap_must_null_sink);
#else
    CHECK(fc.count == 0);
#endif
}

int main(void) {
    test_alloc_id_and_mismatch();
    test_alignment_checks();
    test_disjoint_ranges_and_copy();
    test_provenance_sub_pin_revoke_aba();
    test_typed_init_and_rollback();
    test_atomic_order_validation();
    test_dma_handoff_cancel_reclaim();
    test_mmio_and_bitfields();
    test_union_tag_and_barrier();
    test_obligation_registry_and_debug_sink();
    printf("All L13 trusted primitive tests passed (%zu obligations registered, SLIME_PRIM_DEBUG=%d).\n",
           slime_prim_obligation_count(), SLIME_PRIM_DEBUG);
    return 0;
}
