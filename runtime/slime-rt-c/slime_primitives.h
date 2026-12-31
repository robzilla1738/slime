/*
 * Explicit low-level trusted systems primitives interface for Slime (L13).
 *
 * Dual-mode, zero libc in freestanding mode (`-DSLIME_FREESTANDING`), zero
 * process-global mutable state, C11/C++17 clean. Pairs with L11's explicit
 * memory resource header (`slime_rt.h`).
 *
 * Build modes:
 *   - SLIME_PRIM_DEBUG=1 (default when NDEBUG is not defined): inline fast
 *     helpers check stated preconditions and trap (`__builtin_trap()`) on
 *     violation; `SLIME_PRIM_MUST` invokes `sink->fn` if provided, otherwise
 *     traps (`__builtin_trap()`).
 *   - SLIME_PRIM_DEBUG=0 (default when NDEBUG is defined): inline fast helpers
 *     compile down to raw C operations with zero check overhead.
 *   - Checked `slime_prim_*` functions always validate preconditions and
 *     return `SlimePrimStatus` regardless of `SLIME_PRIM_DEBUG`.
 */

#ifndef SLIME_PRIMITIVES_H
#define SLIME_PRIMITIVES_H

#include "slime_rt.h"

#ifdef __cplusplus
extern "C" {
#endif

#ifndef SLIME_PRIM_DEBUG
#ifdef NDEBUG
#define SLIME_PRIM_DEBUG 0
#else
#define SLIME_PRIM_DEBUG 1
#endif
#endif

#if defined(__GNUC__) || defined(__clang__)
#define SLIME_PRIM_INLINE static inline __attribute__((always_inline, unused))
#define SLIME_PRIM_TRAP() __builtin_trap()
#else
#define SLIME_PRIM_INLINE static inline
#define SLIME_PRIM_TRAP() (*(volatile int *)0 = 0)
#endif

/* Status codes returned by all checked trusted-primitive operations. */
typedef enum SlimePrimStatus {
    SLIME_PRIM_OK                 = 0,
    SLIME_PRIM_ERR_INVALID_ARG    = 1,
    SLIME_PRIM_ERR_NULL_PTR       = 2,
    SLIME_PRIM_ERR_INVALID_ALIGN  = 3,
    SLIME_PRIM_ERR_OVERFLOW       = 4,
    SLIME_PRIM_ERR_OOB            = 5,
    SLIME_PRIM_ERR_OOM            = 6,
    SLIME_PRIM_ERR_UNINIT         = 7,
    SLIME_PRIM_ERR_ALREADY_INIT   = 8,
    SLIME_PRIM_ERR_DOUBLE_DROP    = 9,
    SLIME_PRIM_ERR_STALE_PROV     = 10,
    SLIME_PRIM_ERR_ALLOC_MISMATCH = 11,
    SLIME_PRIM_ERR_PINNED         = 12,
    SLIME_PRIM_ERR_BAD_ORDER      = 13,
    SLIME_PRIM_ERR_OVERLAP        = 14,
    SLIME_PRIM_ERR_DMA_BUSY       = 15,
    SLIME_PRIM_ERR_DMA_STATE      = 16,
    SLIME_PRIM_ERR_DMA_STALE_SEQ  = 17,
    SLIME_PRIM_ERR_MMIO_ALIGN     = 18,
    SLIME_PRIM_ERR_BITFIELD_RANGE = 19,
    SLIME_PRIM_ERR_UNION_TAG      = 20,
    SLIME_PRIM_ERR_FULL           = 21,
    SLIME_PRIM_ERR_EMPTY          = 22,
    SLIME_PRIM_ERR_CANCELLED      = 23
} SlimePrimStatus;

const char *slime_prim_status_name(SlimePrimStatus st);
SlimeTrapCode slime_prim_status_trap_code(SlimePrimStatus st);

/* Optional fault callback invoked by debug-mode wrappers (no global state). */
typedef void (*SlimePrimFaultFn)(void *ctx, SlimePrimStatus status, const char *obligation_id);

typedef struct SlimePrimTrapSink {
    SlimePrimFaultFn fn;
    void            *ctx;
} SlimePrimTrapSink;

/* Explicit non-zero allocator identity token. */
typedef struct SlimeAllocId {
    uint64_t value;
} SlimeAllocId;

/* @slime-obligation(id="prim.alloc_id", kind="allocator_id", expr="non-zero distinct allocator identity matched on every free/realloc/dma", witness="test_alloc_id_and_mismatch") */
SLIME_PRIM_INLINE SlimeAllocId slime_prim_alloc_id(uint64_t raw) {
    SlimeAllocId id;
    id.value = raw;
    return id;
}

SLIME_PRIM_INLINE SlimeAllocId slime_prim_alloc_id_from_owner(const void *owner) {
    SlimeAllocId id;
    id.value = (uint64_t)(uintptr_t)owner;
    return id;
}

SLIME_PRIM_INLINE SlimePrimStatus slime_prim_alloc_id_match(SlimeAllocId expected, SlimeAllocId actual) {
    if (expected.value == 0 || actual.value == 0) {
        return SLIME_PRIM_ERR_INVALID_ARG;
    }
    return (expected.value == actual.value) ? SLIME_PRIM_OK : SLIME_PRIM_ERR_ALLOC_MISMATCH;
}

/* ----- Alignment ----- */

/* @slime-obligation(id="prim.align_pow2", kind="alignment", expr="align=1", witness="test_alignment_checks") */
SLIME_PRIM_INLINE int slime_prim_align_is_pow2(size_t align) {
    return align != 0 && (align & (align - 1)) == 0;
}

SLIME_PRIM_INLINE int slime_prim_ptr_is_aligned(const void *ptr, size_t align) {
    return slime_prim_align_is_pow2(align) && (((uintptr_t)ptr & (align - 1)) == 0);
}

SLIME_PRIM_INLINE int slime_prim_addr_overflows(uintptr_t base, size_t len) {
    return len > ((uintptr_t)-1) - base;
}

SlimePrimStatus slime_prim_align_check(const void *ptr, size_t align);
SlimePrimStatus slime_prim_align_up(size_t value, size_t align, size_t *out);

/* ----- Disjoint byte ranges ----- */

typedef struct SlimeByteRange {
    uintptr_t base;
    size_t    len;
} SlimeByteRange;

/* @slime-obligation(id="prim.disjoint_copy", kind="disjoint", expr="a=[0..1],b=[1..2]", witness="test_disjoint_ranges_and_copy") */
SlimePrimStatus slime_prim_range_valid(const void *base, size_t len);
SlimePrimStatus slime_prim_ranges_disjoint(SlimeByteRange a, SlimeByteRange b, int *out_disjoint);
SlimePrimStatus slime_prim_copy_disjoint(void *dst, const void *src, size_t len);
SlimePrimStatus slime_prim_split_range(
    SlimeByteRange src,
    size_t at,
    SlimeByteRange *out_left,
    SlimeByteRange *out_right
);

/* ----- Provenance table & tokens (zero heap, zero global state) ----- */

typedef struct SlimeProvToken {
    uint32_t slot;
    uint32_t gen;
    uint64_t alloc_id;
} SlimeProvToken;

typedef struct SlimeProvEntry {
    uint64_t  alloc_id;
    uintptr_t base;
    size_t    len;
    size_t    align;
    uint32_t  gen;
    uint32_t  parent_slot;
    uint32_t  parent_gen;
    uint32_t  pin_count;
    uint8_t   alive;
    uint8_t   retired;
    uint8_t   has_parent;
    uint8_t   reserved[5];
} SlimeProvEntry;

typedef struct SlimeProvTable {
    SlimeProvEntry *entries;
    size_t          cap;
    size_t          live_count;
} SlimeProvTable;

/* @slime-obligation(id="prim.provenance", kind="provenance", expr="every pointer deref matches live non-retired slot/ancestor generations, alloc_id, bounds, and alignment", witness="test_provenance_sub_pin_revoke_aba") */
/* @slime-obligation(id="prim.pinning", kind="pinning", expr="revoke rejected while slot or any descendant pin_count > 0; revoke reclaims all descendants", witness="test_provenance_sub_pin_revoke_aba") */
SlimePrimStatus slime_prim_prov_table_init(SlimeProvTable *tbl, SlimeProvEntry *backing, size_t cap);
SlimePrimStatus slime_prim_prov_register(
    SlimeProvTable *tbl,
    void *base,
    size_t len,
    size_t align,
    SlimeAllocId alloc_id,
    SlimeProvToken *out_token
);
SlimePrimStatus slime_prim_prov_sub(
    SlimeProvTable *tbl,
    SlimeProvToken parent,
    size_t offset,
    size_t len,
    size_t align,
    SlimeProvToken *out_child
);
SlimePrimStatus slime_prim_prov_pin(SlimeProvTable *tbl, SlimeProvToken token);
SlimePrimStatus slime_prim_prov_unpin(SlimeProvTable *tbl, SlimeProvToken token);
SlimePrimStatus slime_prim_prov_revoke(SlimeProvTable *tbl, SlimeProvToken token);
SlimePrimStatus slime_prim_prov_check(
    const SlimeProvTable *tbl,
    SlimeProvToken token,
    const void *ptr,
    size_t len,
    size_t align,
    SlimeAllocId alloc_id,
    int require_unpinned
);

/* ----- Typed initialization state machine ----- */

typedef enum SlimeInitState {
    SLIME_INIT_UNINIT  = 0,
    SLIME_INIT_VALID   = 1,
    SLIME_INIT_DROPPED = 2,
    SLIME_INIT_FAILED  = 3
} SlimeInitState;

typedef void (*SlimePrimDropFn)(void *ptr, void *ctx);

/* Zero-initialize (`SlimeInitSlot slot = {0};`) before the first `init_begin`. */
typedef struct SlimeInitSlot {
    void    *ptr;
    size_t   size;
    size_t   align;
    uint32_t type_tag;
    uint8_t  state;
    uint8_t  reserved[3];
} SlimeInitSlot;

/* @slime-obligation(id="prim.typed_init", kind="init", expr="read allowed only in VALID with matching type_tag; drop executes at most once and skips UNINIT/FAILED", witness="test_typed_init_and_rollback") */
SlimePrimStatus slime_prim_init_begin(
    SlimeInitSlot *slot,
    void *ptr,
    size_t size,
    size_t align,
    uint32_t type_tag
);
SlimePrimStatus slime_prim_init_write(
    SlimeInitSlot *slot,
    const void *src,
    size_t len,
    uint32_t type_tag
);
SlimePrimStatus slime_prim_init_zero(SlimeInitSlot *slot, uint32_t type_tag);
SlimePrimStatus slime_prim_init_fail(SlimeInitSlot *slot);
SlimePrimStatus slime_prim_init_assume_read(
    const SlimeInitSlot *slot,
    uint32_t type_tag,
    void **out_ptr
);
SlimePrimStatus slime_prim_init_drop(
    SlimeInitSlot *slot,
    SlimePrimDropFn drop_fn,
    void *ctx
);

/* ----- Checked atomic ordering ----- */

typedef enum SlimeMemOrder {
    SLIME_ORDER_RELAXED = 0,
    SLIME_ORDER_ACQUIRE = 1,
    SLIME_ORDER_RELEASE = 2,
    SLIME_ORDER_ACQ_REL = 3,
    SLIME_ORDER_SEQ_CST = 4
} SlimeMemOrder;

/* @slime-obligation(id="prim.atomic_order_load", kind="atomic_ordering", expr="op=load,order=acquire", witness="test_atomic_order_validation") */
/* @slime-obligation(id="prim.atomic_order_store", kind="atomic_ordering", expr="op=store,order=release", witness="test_atomic_order_validation") */
/* @slime-obligation(id="prim.atomic_order_cas", kind="atomic_ordering", expr="op=cas,order=acq_rel,failure=acquire", witness="test_atomic_order_validation") */
int slime_prim_order_valid_load(SlimeMemOrder order);
int slime_prim_order_valid_store(SlimeMemOrder order);
int slime_prim_order_valid_rmw(SlimeMemOrder order);
int slime_prim_order_valid_cas(SlimeMemOrder success, SlimeMemOrder failure);

SlimePrimStatus slime_prim_atomic_load_u32(const uint32_t *ptr, SlimeMemOrder order, uint32_t *out);
SlimePrimStatus slime_prim_atomic_store_u32(uint32_t *ptr, uint32_t val, SlimeMemOrder order);
SlimePrimStatus slime_prim_atomic_fetch_add_u32(uint32_t *ptr, uint32_t delta, SlimeMemOrder order, uint32_t *out_prev);
SlimePrimStatus slime_prim_atomic_cas_u32(
    uint32_t *ptr,
    uint32_t *expected,
    uint32_t desired,
    SlimeMemOrder success,
    SlimeMemOrder failure,
    int *out_ok
);

SlimePrimStatus slime_prim_atomic_load_u64(const uint64_t *ptr, SlimeMemOrder order, uint64_t *out);
SlimePrimStatus slime_prim_atomic_store_u64(uint64_t *ptr, uint64_t val, SlimeMemOrder order);
SlimePrimStatus slime_prim_atomic_fetch_add_u64(uint64_t *ptr, uint64_t delta, SlimeMemOrder order, uint64_t *out_prev);
SlimePrimStatus slime_prim_atomic_cas_u64(
    uint64_t *ptr,
    uint64_t *expected,
    uint64_t desired,
    SlimeMemOrder success,
    SlimeMemOrder failure,
    int *out_ok
);
SlimePrimStatus slime_prim_atomic_thread_fence(SlimeMemOrder order);

SLIME_PRIM_INLINE int slime_prim_order_load_ok(SlimeMemOrder order) {
    return order == SLIME_ORDER_RELAXED || order == SLIME_ORDER_ACQUIRE || order == SLIME_ORDER_SEQ_CST;
}

SLIME_PRIM_INLINE int slime_prim_order_store_ok(SlimeMemOrder order) {
    return order == SLIME_ORDER_RELAXED || order == SLIME_ORDER_RELEASE || order == SLIME_ORDER_SEQ_CST;
}

/* Zero-overhead inline atomic fast paths (checked and trapping when SLIME_PRIM_DEBUG=1). */
#if defined(__GNUC__) || defined(__clang__)
SLIME_PRIM_INLINE int slime_prim_to_builtin_order(SlimeMemOrder order) {
    switch (order) {
        case SLIME_ORDER_RELAXED: return __ATOMIC_RELAXED;
        case SLIME_ORDER_ACQUIRE: return __ATOMIC_ACQUIRE;
        case SLIME_ORDER_RELEASE: return __ATOMIC_RELEASE;
        case SLIME_ORDER_ACQ_REL: return __ATOMIC_ACQ_REL;
        case SLIME_ORDER_SEQ_CST: return __ATOMIC_SEQ_CST;
        default: return -1;
    }
}

SLIME_PRIM_INLINE uint32_t slime_prim_atomic_load_u32_fast(const uint32_t *ptr, SlimeMemOrder order) {
#if SLIME_PRIM_DEBUG
    if (!ptr || !slime_prim_ptr_is_aligned(ptr, sizeof(uint32_t)) || !slime_prim_order_load_ok(order)) {
        SLIME_PRIM_TRAP();
    }
#endif
    return __atomic_load_n(ptr, slime_prim_to_builtin_order(order));
}

SLIME_PRIM_INLINE void slime_prim_atomic_store_u32_fast(uint32_t *ptr, uint32_t val, SlimeMemOrder order) {
#if SLIME_PRIM_DEBUG
    if (!ptr || !slime_prim_ptr_is_aligned(ptr, sizeof(uint32_t)) || !slime_prim_order_store_ok(order)) {
        SLIME_PRIM_TRAP();
    }
#endif
    __atomic_store_n(ptr, val, slime_prim_to_builtin_order(order));
}

SLIME_PRIM_INLINE uint64_t slime_prim_atomic_load_u64_fast(const uint64_t *ptr, SlimeMemOrder order) {
#if SLIME_PRIM_DEBUG
    if (!ptr || !slime_prim_ptr_is_aligned(ptr, sizeof(uint64_t)) || !slime_prim_order_load_ok(order)) {
        SLIME_PRIM_TRAP();
    }
#endif
    return __atomic_load_n(ptr, slime_prim_to_builtin_order(order));
}

SLIME_PRIM_INLINE void slime_prim_atomic_store_u64_fast(uint64_t *ptr, uint64_t val, SlimeMemOrder order) {
#if SLIME_PRIM_DEBUG
    if (!ptr || !slime_prim_ptr_is_aligned(ptr, sizeof(uint64_t)) || !slime_prim_order_store_ok(order)) {
        SLIME_PRIM_TRAP();
    }
#endif
    __atomic_store_n(ptr, val, slime_prim_to_builtin_order(order));
}
#endif

/* ----- DMA handoff state machine ----- */

typedef enum SlimeDmaState {
    SLIME_DMA_IDLE             = 0,
    SLIME_DMA_CPU_OWNED        = 1,
    SLIME_DMA_DEVICE_SUBMITTED = 2,
    SLIME_DMA_DEVICE_COMPLETE  = 3,
    SLIME_DMA_DEVICE_CANCELLED = 4,
    SLIME_DMA_RECLAIMED        = 5
} SlimeDmaState;

typedef enum SlimeDmaDir {
    SLIME_DMA_TO_DEVICE   = 0,
    SLIME_DMA_FROM_DEVICE = 1,
    SLIME_DMA_BIDIR       = 2
} SlimeDmaDir;

/* Zero-initialize (`SlimeDmaDesc d = {0};`) before the first `dma_prepare`.
 * `state` and `bytes_transferred` use atomic acquire/release accesses. */
typedef struct SlimeDmaDesc {
    SlimeProvToken prov;
    SlimeAllocId   alloc_id;
    void          *buf;
    size_t         len;
    size_t         align;
    size_t         bytes_transferred;
    uint64_t       seq;
    uintptr_t      submitted_pin_addr;
    uint8_t        direction;
    uint8_t        state;
    uint8_t        prov_pinned;
    uint8_t        has_external_pin;
    uint8_t        reserved[4];
} SlimeDmaDesc;

/* @slime-obligation(id="prim.dma_submit", kind="dma_handoff", expr="from=CPU_OWNED,to=DEVICE_SUBMITTED", witness="test_dma_handoff_cancel_reclaim") */
/* @slime-obligation(id="prim.dma_complete", kind="dma_handoff", expr="from=DEVICE_SUBMITTED,to=DEVICE_COMPLETE", witness="test_dma_handoff_cancel_reclaim") */
/* @slime-obligation(id="prim.dma_cancel", kind="dma_handoff", expr="from=DEVICE_SUBMITTED,to=DEVICE_CANCELLED", witness="test_dma_handoff_cancel_reclaim") */
/* @slime-obligation(id="prim.dma_reclaim", kind="dma_handoff", expr="from=DEVICE_CANCELLED,to=RECLAIMED", witness="test_dma_handoff_cancel_reclaim") */
SlimePrimStatus slime_prim_dma_prepare(
    SlimeDmaDesc *desc,
    const SlimeProvTable *tbl,
    SlimeProvToken prov,
    void *buf,
    size_t len,
    size_t align,
    SlimeAllocId alloc_id,
    SlimeDmaDir direction,
    uint64_t seq
);
SlimePrimStatus slime_prim_dma_cpu_access(const SlimeDmaDesc *desc, const SlimeProvTable *tbl);
SlimePrimStatus slime_prim_dma_submit(SlimeDmaDesc *desc, SlimeProvTable *tbl, const SlimePin *pin_opt);
SlimePrimStatus slime_prim_dma_complete(
    SlimeDmaDesc *desc,
    const SlimeProvTable *tbl,
    uint64_t expected_seq,
    size_t bytes_transferred
);
SlimePrimStatus slime_prim_dma_cancel(
    SlimeDmaDesc *desc,
    const SlimeProvTable *tbl,
    uint64_t expected_seq
);
SlimePrimStatus slime_prim_dma_reclaim(SlimeDmaDesc *desc, SlimeProvTable *tbl, SlimePin *pin_opt);

/* ----- Volatile MMIO ----- */

typedef struct SlimeMmioRegion {
    volatile uint8_t *base;
    size_t            len;
} SlimeMmioRegion;

/* @slime-obligation(id="prim.mmio_volatile", kind="volatile", expr="offset + width <= region.len and (base + offset) aligned to width with volatile semantics", witness="test_mmio_and_bitfields") */
SlimePrimStatus slime_prim_mmio_init(SlimeMmioRegion *region, volatile void *base, size_t len);
SlimePrimStatus slime_prim_mmio_read_u8(const SlimeMmioRegion *region, size_t offset, uint8_t *out);
SlimePrimStatus slime_prim_mmio_write_u8(SlimeMmioRegion *region, size_t offset, uint8_t val);
SlimePrimStatus slime_prim_mmio_read_u16(const SlimeMmioRegion *region, size_t offset, uint16_t *out);
SlimePrimStatus slime_prim_mmio_write_u16(SlimeMmioRegion *region, size_t offset, uint16_t val);
SlimePrimStatus slime_prim_mmio_read_u32(const SlimeMmioRegion *region, size_t offset, uint32_t *out);
SlimePrimStatus slime_prim_mmio_write_u32(SlimeMmioRegion *region, size_t offset, uint32_t val);
SlimePrimStatus slime_prim_mmio_read_u64(const SlimeMmioRegion *region, size_t offset, uint64_t *out);
SlimePrimStatus slime_prim_mmio_write_u64(SlimeMmioRegion *region, size_t offset, uint64_t val);

/* ----- Checked bit fields ----- */

/* @slime-obligation(id="prim.bitfield_u64", kind="bitfield", expr="shift=0,width=64,bits=64", witness="test_mmio_and_bitfields") */
SlimePrimStatus slime_prim_bitfield_get_u64(uint64_t word, unsigned shift, unsigned width, uint64_t *out);
SlimePrimStatus slime_prim_bitfield_set_u64(
    uint64_t word,
    unsigned shift,
    unsigned width,
    uint64_t value,
    uint64_t *out
);

SLIME_PRIM_INLINE uint64_t slime_prim_bf_get_u64_fast(uint64_t word, unsigned shift, unsigned width) {
#if SLIME_PRIM_DEBUG
    if (width == 0u || width > 64u || shift > 64u - width) {
        SLIME_PRIM_TRAP();
    }
#endif
    uint64_t mask = (width == 64u) ? ~(uint64_t)0 : (((uint64_t)1 << width) - 1u);
    return (word >> shift) & mask;
}

SLIME_PRIM_INLINE uint64_t slime_prim_bf_set_u64_fast(uint64_t word, unsigned shift, unsigned width, uint64_t value) {
#if SLIME_PRIM_DEBUG
    if (width == 0u || width > 64u || shift > 64u - width) {
        SLIME_PRIM_TRAP();
    }
#endif
    uint64_t mask = (width == 64u) ? ~(uint64_t)0 : (((uint64_t)1 << width) - 1u);
#if SLIME_PRIM_DEBUG
    if ((value & ~mask) != 0) {
        SLIME_PRIM_TRAP();
    }
#endif
    return (word & ~(mask << shift)) | ((value & mask) << shift);
}

/* ----- Checked tagged union slot ----- */

typedef struct SlimeUnionSlot {
    void    *storage;
    size_t   cap;
    size_t   active_len;
    uint32_t active_tag;
    uint8_t  has_value;
    uint8_t  reserved[3];
} SlimeUnionSlot;

/* @slime-obligation(id="prim.union_tag", kind="union_tag", expr="tags=1,covered=1", witness="test_union_tag_and_barrier") */
SlimePrimStatus slime_prim_union_init(SlimeUnionSlot *slot, void *storage, size_t cap);
SlimePrimStatus slime_prim_union_write(SlimeUnionSlot *slot, uint32_t tag, const void *src, size_t len);
SlimePrimStatus slime_prim_union_read(const SlimeUnionSlot *slot, uint32_t expected_tag, void *dst, size_t len);

/* ----- Exact layout & inline-asm compiler barrier ----- */

/* @slime-obligation(id="prim.exact_layout_header", kind="exact_layout", expr="size=16,align=8", witness="test_union_tag_and_barrier") */
/* @slime-obligation(id="prim.exact_layout_union_slot", kind="exact_layout", expr="size=32,align=8", witness="test_union_tag_and_barrier") */
#if UINTPTR_MAX == UINT64_MAX && defined(__STDC_VERSION__) && __STDC_VERSION__ >= 201112L && !defined(__cplusplus)
_Static_assert(sizeof(SlimeProvToken) == 16, "SlimeProvToken exact size");
_Static_assert(_Alignof(SlimeProvToken) == 8, "SlimeProvToken exact align");
_Static_assert(sizeof(SlimeUnionSlot) == 32, "SlimeUnionSlot exact size");
_Static_assert(_Alignof(SlimeUnionSlot) == 8, "SlimeUnionSlot exact align");
#elif UINTPTR_MAX == UINT64_MAX && defined(__cplusplus)
static_assert(sizeof(SlimeProvToken) == 16, "SlimeProvToken exact size");
static_assert(alignof(SlimeProvToken) == 8, "SlimeProvToken exact align");
static_assert(sizeof(SlimeUnionSlot) == 32, "SlimeUnionSlot exact size");
static_assert(alignof(SlimeUnionSlot) == 8, "SlimeUnionSlot exact align");
#endif

/* @slime-obligation(id="prim.inline_asm_barrier", kind="inline_asm", expr="compiler memory barrier prevents reordering across MMIO/DMA boundary without modifying registers", witness="test_union_tag_and_barrier") */
SLIME_PRIM_INLINE void slime_prim_compiler_barrier(void) {
#if defined(__GNUC__) || defined(__clang__)
    __asm__ __volatile__("" ::: "memory");
#else
    /* Standard fallback handled by callers via atomic_thread_fence. */
#endif
}

/* ----- Fast inline bump & MMIO helpers (checked & trapping when SLIME_PRIM_DEBUG=1) ----- */

/* Fast bump helper: requires non-null `bump->base` aligned to `align` (checked in debug). */
SLIME_PRIM_INLINE void *slime_prim_bump_alloc_fast(SlimeBump *bump, size_t size, size_t align) {
    size_t eff_align = (align == 0) ? 1u : align;
#if SLIME_PRIM_DEBUG
    if (!bump || !bump->base || !slime_prim_ptr_is_aligned(bump->base, eff_align)
        || slime_prim_addr_overflows((uintptr_t)bump->base, bump->cap)) {
        SLIME_PRIM_TRAP();
    }
#endif
    if (size == 0) {
        return (void *)(uintptr_t)eff_align;
    }
    size_t mask = eff_align - 1u;
    if (bump->offset > ((size_t)-1) - mask) {
        return 0;
    }
    size_t start = (bump->offset + mask) & ~mask;
    if (start > bump->cap || size > bump->cap - start) {
        return 0;
    }
    bump->offset = start + size;
    if (bump->offset > bump->high_water) {
        bump->high_water = bump->offset;
    }
    return bump->base + start;
}

/* Register-local bump reservation avoiding C11 char-aliasing reloads in hot loops. */
SLIME_PRIM_INLINE size_t slime_prim_bump_next_offset(
    size_t cap,
    size_t current_offset,
    size_t size,
    size_t align,
    size_t *out_start
) {
    size_t eff_align = (align == 0) ? 1u : align;
#if SLIME_PRIM_DEBUG
    if (!out_start || !slime_prim_align_is_pow2(eff_align)) {
        SLIME_PRIM_TRAP();
    }
#endif
    size_t mask = eff_align - 1u;
    if (current_offset > ((size_t)-1) - mask) {
        return (size_t)-1;
    }
    size_t start = (current_offset + mask) & ~mask;
    if (start > cap || size > cap - start) {
        return (size_t)-1;
    }
    *out_start = start;
    return start + size;
}

/* Value-passed MMIO helpers avoid reloading `region->base` across volatile byte writes. */
SLIME_PRIM_INLINE uint8_t slime_prim_mmio_read_u8_fast(SlimeMmioRegion region, size_t offset) {
#if SLIME_PRIM_DEBUG
    if (!region.base || offset >= region.len) {
        SLIME_PRIM_TRAP();
    }
#endif
    return *(const volatile uint8_t *)(region.base + offset);
}

SLIME_PRIM_INLINE void slime_prim_mmio_write_u8_fast(SlimeMmioRegion region, size_t offset, uint8_t val) {
#if SLIME_PRIM_DEBUG
    if (!region.base || offset >= region.len) {
        SLIME_PRIM_TRAP();
    }
#endif
    *(volatile uint8_t *)(region.base + offset) = val;
}

/* ----- Remaining trusted operations registry ----- */

typedef struct SlimePrimObligation {
    const char    *id;
    const char    *name;
    const char    *category;
    const char    *precondition;
    const char    *check_mode;
    SlimeTrapCode  trap_code;
} SlimePrimObligation;

size_t slime_prim_obligation_count(void);
const SlimePrimObligation *slime_prim_obligation_at(size_t index);

/* Debug-mode assertion macro routing failures through `sink_ptr` or trapping. */
#if SLIME_PRIM_DEBUG
#define SLIME_PRIM_MUST(sink_ptr, expr, oblig_id) \
    do { \
        SlimePrimStatus _slime_st = (expr); \
        if (_slime_st != SLIME_PRIM_OK) { \
            const SlimePrimTrapSink *_s = (sink_ptr); \
            if (_s && _s->fn) { \
                _s->fn(_s->ctx, _slime_st, (oblig_id)); \
            } else { \
                SLIME_PRIM_TRAP(); \
            } \
        } \
    } while (0)
#else
#define SLIME_PRIM_MUST(sink_ptr, expr, oblig_id) ((void)(sink_ptr), (void)(oblig_id), (void)(expr))
#endif

#ifdef __cplusplus
}
#endif

#endif /* SLIME_PRIMITIVES_H */
