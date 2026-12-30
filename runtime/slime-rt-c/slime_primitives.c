/*
 * Freestanding C11 implementation of Slime's explicit low-level trusted
 * systems primitives interface (`slime_primitives.h`).
 *
 * Zero libc imports under `-DSLIME_FREESTANDING -ffreestanding` and zero
 * process-global mutable state.
 */

#include "slime_primitives.h"

static void slime_prim_copy_bytes(void *dst, const void *src, size_t len) {
    uint8_t *d = (uint8_t *)dst;
    const uint8_t *s = (const uint8_t *)src;
    for (size_t i = 0; i < len; i++) {
#ifdef SLIME_FREESTANDING
        /* Prevent freestanding -O2 from lowering this loop into a libc memcpy call. */
        *((volatile uint8_t *)&d[i]) = s[i];
#else
        d[i] = s[i];
#endif
    }
}

static void slime_prim_zero_bytes(void *dst, size_t len) {
    uint8_t *d = (uint8_t *)dst;
    for (size_t i = 0; i < len; i++) {
#ifdef SLIME_FREESTANDING
        *((volatile uint8_t *)&d[i]) = 0;
#else
        d[i] = 0;
#endif
    }
}

static int slime_prim_range_overflows(uintptr_t base, size_t len) {
    return len > ((uintptr_t)-1) - base;
}

const char *slime_prim_status_name(SlimePrimStatus st) {
    switch (st) {
        case SLIME_PRIM_OK:                 return "OK";
        case SLIME_PRIM_ERR_INVALID_ARG:    return "INVALID_ARG";
        case SLIME_PRIM_ERR_NULL_PTR:       return "NULL_PTR";
        case SLIME_PRIM_ERR_INVALID_ALIGN:  return "INVALID_ALIGN";
        case SLIME_PRIM_ERR_OVERFLOW:       return "OVERFLOW";
        case SLIME_PRIM_ERR_OOB:            return "OOB";
        case SLIME_PRIM_ERR_OOM:            return "OOM";
        case SLIME_PRIM_ERR_UNINIT:         return "UNINIT";
        case SLIME_PRIM_ERR_ALREADY_INIT:   return "ALREADY_INIT";
        case SLIME_PRIM_ERR_DOUBLE_DROP:    return "DOUBLE_DROP";
        case SLIME_PRIM_ERR_STALE_PROV:     return "STALE_PROV";
        case SLIME_PRIM_ERR_ALLOC_MISMATCH: return "ALLOC_MISMATCH";
        case SLIME_PRIM_ERR_PINNED:         return "PINNED";
        case SLIME_PRIM_ERR_BAD_ORDER:      return "BAD_ORDER";
        case SLIME_PRIM_ERR_OVERLAP:        return "OVERLAP";
        case SLIME_PRIM_ERR_DMA_BUSY:       return "DMA_BUSY";
        case SLIME_PRIM_ERR_DMA_STATE:      return "DMA_STATE";
        case SLIME_PRIM_ERR_DMA_STALE_SEQ:  return "DMA_STALE_SEQ";
        case SLIME_PRIM_ERR_MMIO_ALIGN:     return "MMIO_ALIGN";
        case SLIME_PRIM_ERR_BITFIELD_RANGE: return "BITFIELD_RANGE";
        case SLIME_PRIM_ERR_UNION_TAG:      return "UNION_TAG";
        case SLIME_PRIM_ERR_FULL:           return "FULL";
        case SLIME_PRIM_ERR_EMPTY:          return "EMPTY";
        case SLIME_PRIM_ERR_CANCELLED:      return "CANCELLED";
        default:                            return "UNKNOWN";
    }
}

SlimeTrapCode slime_prim_status_trap_code(SlimePrimStatus st) {
    switch (st) {
        case SLIME_PRIM_OK:                 return SLIME_TRAP_OK;
        case SLIME_PRIM_ERR_INVALID_ALIGN:
        case SLIME_PRIM_ERR_MMIO_ALIGN:     return SLIME_TRAP_ALIGNMENT;
        case SLIME_PRIM_ERR_OVERFLOW:       return SLIME_TRAP_OVERFLOW;
        case SLIME_PRIM_ERR_OOB:
        case SLIME_PRIM_ERR_BITFIELD_RANGE: return SLIME_TRAP_BOUNDS;
        case SLIME_PRIM_ERR_OOM:            return SLIME_TRAP_OOM;
        case SLIME_PRIM_ERR_STALE_PROV:
        case SLIME_PRIM_ERR_DMA_STALE_SEQ:  return SLIME_TRAP_GENERATION;
        case SLIME_PRIM_ERR_ALLOC_MISMATCH: return SLIME_TRAP_WRONG_TABLE;
        case SLIME_PRIM_ERR_OVERLAP:
        case SLIME_PRIM_ERR_PINNED:
        case SLIME_PRIM_ERR_DMA_BUSY:       return SLIME_TRAP_EXCLUSIVITY;
        case SLIME_PRIM_ERR_UNION_TAG:      return SLIME_TRAP_INVALID_ENUM_TAG;
        default:                            return SLIME_TRAP_ASSERT;
    }
}

/* ----- Alignment ----- */

SlimePrimStatus slime_prim_align_check(const void *ptr, size_t align) {
    if (!slime_prim_align_is_pow2(align)) {
        return SLIME_PRIM_ERR_INVALID_ALIGN;
    }
    if (!ptr) {
        return SLIME_PRIM_ERR_NULL_PTR;
    }
    if ((((uintptr_t)ptr) & (align - 1)) != 0) {
        return SLIME_PRIM_ERR_INVALID_ALIGN;
    }
    return SLIME_PRIM_OK;
}

SlimePrimStatus slime_prim_align_up(size_t value, size_t align, size_t *out) {
    if (!out) {
        return SLIME_PRIM_ERR_NULL_PTR;
    }
    if (!slime_prim_align_is_pow2(align)) {
        return SLIME_PRIM_ERR_INVALID_ALIGN;
    }
    size_t mask = align - 1;
    if (value > ((size_t)-1) - mask) {
        return SLIME_PRIM_ERR_OVERFLOW;
    }
    *out = (value + mask) & ~mask;
    return SLIME_PRIM_OK;
}

/* ----- Disjoint byte ranges ----- */

SlimePrimStatus slime_prim_range_valid(const void *base, size_t len) {
    if (len == 0) {
        return SLIME_PRIM_OK;
    }
    if (!base) {
        return SLIME_PRIM_ERR_NULL_PTR;
    }
    if (slime_prim_range_overflows((uintptr_t)base, len)) {
        return SLIME_PRIM_ERR_OVERFLOW;
    }
    return SLIME_PRIM_OK;
}

SlimePrimStatus slime_prim_ranges_disjoint(SlimeByteRange a, SlimeByteRange b, int *out_disjoint) {
    if (!out_disjoint) {
        return SLIME_PRIM_ERR_NULL_PTR;
    }
    if (slime_prim_range_overflows(a.base, a.len) || slime_prim_range_overflows(b.base, b.len)) {
        return SLIME_PRIM_ERR_OVERFLOW;
    }
    if (a.len == 0 || b.len == 0) {
        *out_disjoint = 1;
        return SLIME_PRIM_OK;
    }
    uintptr_t a_end = a.base + a.len;
    uintptr_t b_end = b.base + b.len;
    *out_disjoint = (a_end <= b.base || b_end <= a.base) ? 1 : 0;
    return SLIME_PRIM_OK;
}

SlimePrimStatus slime_prim_copy_disjoint(void *dst, const void *src, size_t len) {
    if (len == 0) {
        return SLIME_PRIM_OK;
    }
    if (!dst || !src) {
        return SLIME_PRIM_ERR_NULL_PTR;
    }
    SlimeByteRange a = { (uintptr_t)dst, len };
    SlimeByteRange b = { (uintptr_t)src, len };
    int disjoint = 0;
    SlimePrimStatus st = slime_prim_ranges_disjoint(a, b, &disjoint);
    if (st != SLIME_PRIM_OK) {
        return st;
    }
    if (!disjoint) {
        return SLIME_PRIM_ERR_OVERLAP;
    }
    slime_prim_copy_bytes(dst, src, len);
    return SLIME_PRIM_OK;
}

SlimePrimStatus slime_prim_split_range(
    SlimeByteRange src,
    size_t at,
    SlimeByteRange *out_left,
    SlimeByteRange *out_right
) {
    if (!out_left || !out_right) {
        return SLIME_PRIM_ERR_NULL_PTR;
    }
    if (slime_prim_range_overflows(src.base, src.len)) {
        return SLIME_PRIM_ERR_OVERFLOW;
    }
    if (at > src.len) {
        return SLIME_PRIM_ERR_OOB;
    }
    out_left->base = src.base;
    out_left->len = at;
    out_right->base = src.base + at;
    out_right->len = src.len - at;
    return SLIME_PRIM_OK;
}

/* ----- Provenance table & tokens ----- */

static const SlimeProvEntry *slime_prim_resolve_prov(
    const SlimeProvTable *tbl,
    SlimeProvToken token,
    SlimePrimStatus *out_err
) {
    if (!tbl || !tbl->entries || tbl->cap == 0) {
        *out_err = SLIME_PRIM_ERR_INVALID_ARG;
        return 0;
    }
    if (token.alloc_id == 0) {
        *out_err = SLIME_PRIM_ERR_INVALID_ARG;
        return 0;
    }
    if ((size_t)token.slot >= tbl->cap) {
        *out_err = SLIME_PRIM_ERR_STALE_PROV;
        return 0;
    }
    const SlimeProvEntry *e = &tbl->entries[token.slot];
    if (!e->alive || e->retired || e->gen != token.gen) {
        *out_err = SLIME_PRIM_ERR_STALE_PROV;
        return 0;
    }
    if (e->alloc_id != token.alloc_id) {
        *out_err = SLIME_PRIM_ERR_ALLOC_MISMATCH;
        return 0;
    }
    if ((size_t)e->root_slot >= tbl->cap) {
        *out_err = SLIME_PRIM_ERR_STALE_PROV;
        return 0;
    }
    const SlimeProvEntry *root = &tbl->entries[e->root_slot];
    if (!root->alive || root->retired || root->gen != e->root_gen) {
        *out_err = SLIME_PRIM_ERR_STALE_PROV;
        return 0;
    }
    *out_err = SLIME_PRIM_OK;
    return e;
}

SlimePrimStatus slime_prim_prov_table_init(SlimeProvTable *tbl, SlimeProvEntry *backing, size_t cap) {
    if (!tbl || (!backing && cap > 0)) {
        return SLIME_PRIM_ERR_NULL_PTR;
    }
    if (cap > (size_t)UINT32_MAX) {
        return SLIME_PRIM_ERR_OVERFLOW;
    }
    if (cap > 0) {
        slime_prim_zero_bytes(backing, cap * sizeof(SlimeProvEntry));
    }
    tbl->entries = backing;
    tbl->cap = cap;
    tbl->live_count = 0;
    return SLIME_PRIM_OK;
}

SlimePrimStatus slime_prim_prov_register(
    SlimeProvTable *tbl,
    void *base,
    size_t len,
    size_t align,
    SlimeAllocId alloc_id,
    SlimeProvToken *out_token
) {
    if (!tbl || !tbl->entries || !out_token) {
        return SLIME_PRIM_ERR_NULL_PTR;
    }
    if (alloc_id.value == 0) {
        return SLIME_PRIM_ERR_INVALID_ARG;
    }
    if (!slime_prim_align_is_pow2(align)) {
        return SLIME_PRIM_ERR_INVALID_ALIGN;
    }
    if (len > 0 && !base) {
        return SLIME_PRIM_ERR_NULL_PTR;
    }
    if (base && (((uintptr_t)base & (align - 1)) != 0)) {
        return SLIME_PRIM_ERR_INVALID_ALIGN;
    }
    if (slime_prim_range_overflows((uintptr_t)base, len)) {
        return SLIME_PRIM_ERR_OVERFLOW;
    }
    for (size_t i = 0; i < tbl->cap; i++) {
        SlimeProvEntry *e = &tbl->entries[i];
        if (!e->alive && !e->retired) {
            uint32_t next_gen = (e->gen == 0) ? 1u : e->gen;
            e->alloc_id = alloc_id.value;
            e->base = (uintptr_t)base;
            e->len = len;
            e->align = align;
            e->gen = next_gen;
            e->root_slot = (uint32_t)i;
            e->root_gen = next_gen;
            e->pin_count = 0;
            e->alive = 1;
            tbl->live_count += 1;
            out_token->slot = (uint32_t)i;
            out_token->gen = next_gen;
            out_token->alloc_id = alloc_id.value;
            return SLIME_PRIM_OK;
        }
    }
    return SLIME_PRIM_ERR_OOM;
}

SlimePrimStatus slime_prim_prov_sub(
    SlimeProvTable *tbl,
    SlimeProvToken parent,
    size_t offset,
    size_t len,
    size_t align,
    SlimeProvToken *out_child
) {
    if (!tbl || !out_child) {
        return SLIME_PRIM_ERR_NULL_PTR;
    }
    if (!slime_prim_align_is_pow2(align)) {
        return SLIME_PRIM_ERR_INVALID_ALIGN;
    }
    SlimePrimStatus st = SLIME_PRIM_OK;
    const SlimeProvEntry *pe = slime_prim_resolve_prov(tbl, parent, &st);
    if (!pe) {
        return st;
    }
    if (offset > pe->len || len > pe->len - offset) {
        return SLIME_PRIM_ERR_OOB;
    }
    if (slime_prim_range_overflows(pe->base, offset)) {
        return SLIME_PRIM_ERR_OVERFLOW;
    }
    uintptr_t child_base = pe->base + offset;
    if ((child_base & (align - 1)) != 0) {
        return SLIME_PRIM_ERR_INVALID_ALIGN;
    }
    uint32_t root_slot = pe->root_slot;
    uint32_t root_gen = pe->root_gen;
    uint64_t alloc_id = pe->alloc_id;
    for (size_t i = 0; i < tbl->cap; i++) {
        SlimeProvEntry *e = &tbl->entries[i];
        if (!e->alive && !e->retired) {
            uint32_t next_gen = (e->gen == 0) ? 1u : e->gen;
            e->alloc_id = alloc_id;
            e->base = child_base;
            e->len = len;
            e->align = align;
            e->gen = next_gen;
            e->root_slot = root_slot;
            e->root_gen = root_gen;
            e->pin_count = 0;
            e->alive = 1;
            tbl->live_count += 1;
            out_child->slot = (uint32_t)i;
            out_child->gen = next_gen;
            out_child->alloc_id = alloc_id;
            return SLIME_PRIM_OK;
        }
    }
    return SLIME_PRIM_ERR_OOM;
}

SlimePrimStatus slime_prim_prov_pin(SlimeProvTable *tbl, SlimeProvToken token) {
    SlimePrimStatus st = SLIME_PRIM_OK;
    if (!slime_prim_resolve_prov(tbl, token, &st)) {
        return st;
    }
    SlimeProvEntry *e = &tbl->entries[token.slot];
    SlimeProvEntry *root = &tbl->entries[e->root_slot];
    if (e->pin_count == UINT32_MAX || (e != root && root->pin_count == UINT32_MAX)) {
        return SLIME_PRIM_ERR_OVERFLOW;
    }
    e->pin_count += 1;
    if (e != root) {
        root->pin_count += 1;
    }
    return SLIME_PRIM_OK;
}

SlimePrimStatus slime_prim_prov_unpin(SlimeProvTable *tbl, SlimeProvToken token) {
    SlimePrimStatus st = SLIME_PRIM_OK;
    if (!slime_prim_resolve_prov(tbl, token, &st)) {
        return st;
    }
    SlimeProvEntry *e = &tbl->entries[token.slot];
    SlimeProvEntry *root = &tbl->entries[e->root_slot];
    if (e->pin_count == 0 || (e != root && root->pin_count == 0)) {
        return SLIME_PRIM_ERR_INVALID_ARG;
    }
    e->pin_count -= 1;
    if (e != root) {
        root->pin_count -= 1;
    }
    return SLIME_PRIM_OK;
}

SlimePrimStatus slime_prim_prov_revoke(SlimeProvTable *tbl, SlimeProvToken token) {
    SlimePrimStatus st = SLIME_PRIM_OK;
    if (!slime_prim_resolve_prov(tbl, token, &st)) {
        return st;
    }
    SlimeProvEntry *e = &tbl->entries[token.slot];
    if (e->pin_count > 0) {
        return SLIME_PRIM_ERR_PINNED;
    }
    e->alive = 0;
    if (tbl->live_count > 0) {
        tbl->live_count -= 1;
    }
    if (e->gen == UINT32_MAX) {
        e->retired = 1;
    } else {
        e->gen += 1;
    }
    return SLIME_PRIM_OK;
}

SlimePrimStatus slime_prim_prov_check(
    const SlimeProvTable *tbl,
    SlimeProvToken token,
    const void *ptr,
    size_t len,
    size_t align,
    SlimeAllocId alloc_id,
    int require_unpinned
) {
    if (!slime_prim_align_is_pow2(align)) {
        return SLIME_PRIM_ERR_INVALID_ALIGN;
    }
    if (alloc_id.value == 0) {
        return SLIME_PRIM_ERR_INVALID_ARG;
    }
    SlimePrimStatus st = SLIME_PRIM_OK;
    const SlimeProvEntry *e = slime_prim_resolve_prov(tbl, token, &st);
    if (!e) {
        return st;
    }
    if (e->alloc_id != alloc_id.value) {
        return SLIME_PRIM_ERR_ALLOC_MISMATCH;
    }
    uintptr_t addr = (uintptr_t)ptr;
    if ((addr & (align - 1)) != 0) {
        return SLIME_PRIM_ERR_INVALID_ALIGN;
    }
    if (slime_prim_range_overflows(addr, len)) {
        return SLIME_PRIM_ERR_OVERFLOW;
    }
    if (addr < e->base) {
        return SLIME_PRIM_ERR_OOB;
    }
    size_t off = (size_t)(addr - e->base);
    if (off > e->len || len > e->len - off) {
        return SLIME_PRIM_ERR_OOB;
    }
    if (require_unpinned) {
        const SlimeProvEntry *root = &tbl->entries[e->root_slot];
        if (e->pin_count > 0 || root->pin_count > 0) {
            return SLIME_PRIM_ERR_PINNED;
        }
    }
    return SLIME_PRIM_OK;
}

/* ----- Typed initialization state machine ----- */

SlimePrimStatus slime_prim_init_begin(
    SlimeInitSlot *slot,
    void *ptr,
    size_t size,
    size_t align,
    uint32_t type_tag
) {
    if (!slot) {
        return SLIME_PRIM_ERR_NULL_PTR;
    }
    if (type_tag == 0) {
        return SLIME_PRIM_ERR_INVALID_ARG;
    }
    if (!slime_prim_align_is_pow2(align)) {
        return SLIME_PRIM_ERR_INVALID_ALIGN;
    }
    if (size > 0 && !ptr) {
        return SLIME_PRIM_ERR_NULL_PTR;
    }
    if (ptr && (((uintptr_t)ptr & (align - 1)) != 0)) {
        return SLIME_PRIM_ERR_INVALID_ALIGN;
    }
    slot->ptr = ptr;
    slot->size = size;
    slot->align = align;
    slot->type_tag = type_tag;
    slot->state = SLIME_INIT_UNINIT;
    return SLIME_PRIM_OK;
}

SlimePrimStatus slime_prim_init_write(
    SlimeInitSlot *slot,
    const void *src,
    size_t len,
    uint32_t type_tag
) {
    if (!slot || (len > 0 && !src)) {
        return SLIME_PRIM_ERR_NULL_PTR;
    }
    if (slot->type_tag == 0 || slot->type_tag != type_tag) {
        return SLIME_PRIM_ERR_INVALID_ARG;
    }
    if (slot->state == SLIME_INIT_VALID) {
        return SLIME_PRIM_ERR_ALREADY_INIT;
    }
    if (slot->state != SLIME_INIT_UNINIT) {
        return SLIME_PRIM_ERR_INVALID_ARG;
    }
    if (len != slot->size) {
        return SLIME_PRIM_ERR_OOB;
    }
    if (len > 0) {
        SlimePrimStatus st = slime_prim_copy_disjoint(slot->ptr, src, len);
        if (st != SLIME_PRIM_OK) {
            return st;
        }
    }
    slot->state = SLIME_INIT_VALID;
    return SLIME_PRIM_OK;
}

SlimePrimStatus slime_prim_init_zero(SlimeInitSlot *slot, uint32_t type_tag) {
    if (!slot) {
        return SLIME_PRIM_ERR_NULL_PTR;
    }
    if (slot->type_tag == 0 || slot->type_tag != type_tag) {
        return SLIME_PRIM_ERR_INVALID_ARG;
    }
    if (slot->state == SLIME_INIT_VALID) {
        return SLIME_PRIM_ERR_ALREADY_INIT;
    }
    if (slot->state != SLIME_INIT_UNINIT) {
        return SLIME_PRIM_ERR_INVALID_ARG;
    }
    if (slot->size > 0) {
        if (!slot->ptr) {
            return SLIME_PRIM_ERR_NULL_PTR;
        }
        slime_prim_zero_bytes(slot->ptr, slot->size);
    }
    slot->state = SLIME_INIT_VALID;
    return SLIME_PRIM_OK;
}

SlimePrimStatus slime_prim_init_fail(SlimeInitSlot *slot) {
    if (!slot) {
        return SLIME_PRIM_ERR_NULL_PTR;
    }
    if (slot->state == SLIME_INIT_VALID) {
        return SLIME_PRIM_ERR_ALREADY_INIT;
    }
    slot->state = SLIME_INIT_FAILED;
    return SLIME_PRIM_OK;
}

SlimePrimStatus slime_prim_init_assume_read(
    const SlimeInitSlot *slot,
    uint32_t type_tag,
    void **out_ptr
) {
    if (!slot || !out_ptr) {
        return SLIME_PRIM_ERR_NULL_PTR;
    }
    if (slot->type_tag == 0 || slot->type_tag != type_tag) {
        return SLIME_PRIM_ERR_INVALID_ARG;
    }
    if (slot->state != SLIME_INIT_VALID) {
        return SLIME_PRIM_ERR_UNINIT;
    }
    *out_ptr = slot->ptr;
    return SLIME_PRIM_OK;
}

SlimePrimStatus slime_prim_init_drop(
    SlimeInitSlot *slot,
    SlimePrimDropFn drop_fn,
    void *ctx
) {
    if (!slot) {
        return SLIME_PRIM_ERR_NULL_PTR;
    }
    if (slot->state == SLIME_INIT_DROPPED) {
        return SLIME_PRIM_ERR_DOUBLE_DROP;
    }
    if (slot->state != SLIME_INIT_VALID) {
        return SLIME_PRIM_ERR_UNINIT;
    }
    slot->state = SLIME_INIT_DROPPED;
    if (drop_fn) {
        drop_fn(slot->ptr, ctx);
    }
    return SLIME_PRIM_OK;
}

/* ----- Atomic ordering validation & freestanding atomics ----- */

int slime_prim_order_valid_load(SlimeMemOrder order) {
    return order == SLIME_ORDER_RELAXED || order == SLIME_ORDER_ACQUIRE || order == SLIME_ORDER_SEQ_CST;
}

int slime_prim_order_valid_store(SlimeMemOrder order) {
    return order == SLIME_ORDER_RELAXED || order == SLIME_ORDER_RELEASE || order == SLIME_ORDER_SEQ_CST;
}

int slime_prim_order_valid_rmw(SlimeMemOrder order) {
    return order == SLIME_ORDER_RELAXED
        || order == SLIME_ORDER_ACQUIRE
        || order == SLIME_ORDER_RELEASE
        || order == SLIME_ORDER_ACQ_REL
        || order == SLIME_ORDER_SEQ_CST;
}

static unsigned slime_prim_order_rank(SlimeMemOrder order) {
    switch (order) {
        case SLIME_ORDER_RELAXED: return 0u;
        case SLIME_ORDER_ACQUIRE: return 1u;
        case SLIME_ORDER_RELEASE: return 1u;
        case SLIME_ORDER_ACQ_REL: return 2u;
        case SLIME_ORDER_SEQ_CST: return 3u;
        default:                  return 99u;
    }
}

int slime_prim_order_valid_cas(SlimeMemOrder success, SlimeMemOrder failure) {
    if (!slime_prim_order_valid_rmw(success) || !slime_prim_order_valid_load(failure)) {
        return 0;
    }
    if (success == SLIME_ORDER_RELEASE && failure == SLIME_ORDER_ACQUIRE) {
        return 0;
    }
    return slime_prim_order_rank(failure) <= slime_prim_order_rank(success);
}

#if defined(__GNUC__) || defined(__clang__)
SlimePrimStatus slime_prim_atomic_load_u32(const uint32_t *ptr, SlimeMemOrder order, uint32_t *out) {
    if (!ptr || !out) {
        return SLIME_PRIM_ERR_NULL_PTR;
    }
    if ((((uintptr_t)ptr) & (sizeof(uint32_t) - 1)) != 0) {
        return SLIME_PRIM_ERR_INVALID_ALIGN;
    }
    if (!slime_prim_order_valid_load(order)) {
        return SLIME_PRIM_ERR_BAD_ORDER;
    }
    *out = __atomic_load_n(ptr, slime_prim_to_builtin_order(order));
    return SLIME_PRIM_OK;
}

SlimePrimStatus slime_prim_atomic_store_u32(uint32_t *ptr, uint32_t val, SlimeMemOrder order) {
    if (!ptr) {
        return SLIME_PRIM_ERR_NULL_PTR;
    }
    if ((((uintptr_t)ptr) & (sizeof(uint32_t) - 1)) != 0) {
        return SLIME_PRIM_ERR_INVALID_ALIGN;
    }
    if (!slime_prim_order_valid_store(order)) {
        return SLIME_PRIM_ERR_BAD_ORDER;
    }
    __atomic_store_n(ptr, val, slime_prim_to_builtin_order(order));
    return SLIME_PRIM_OK;
}

SlimePrimStatus slime_prim_atomic_fetch_add_u32(uint32_t *ptr, uint32_t delta, SlimeMemOrder order, uint32_t *out_prev) {
    if (!ptr || !out_prev) {
        return SLIME_PRIM_ERR_NULL_PTR;
    }
    if ((((uintptr_t)ptr) & (sizeof(uint32_t) - 1)) != 0) {
        return SLIME_PRIM_ERR_INVALID_ALIGN;
    }
    if (!slime_prim_order_valid_rmw(order)) {
        return SLIME_PRIM_ERR_BAD_ORDER;
    }
    *out_prev = __atomic_fetch_add(ptr, delta, slime_prim_to_builtin_order(order));
    return SLIME_PRIM_OK;
}

SlimePrimStatus slime_prim_atomic_cas_u32(
    uint32_t *ptr,
    uint32_t *expected,
    uint32_t desired,
    SlimeMemOrder success,
    SlimeMemOrder failure,
    int *out_ok
) {
    if (!ptr || !expected || !out_ok) {
        return SLIME_PRIM_ERR_NULL_PTR;
    }
    if ((((uintptr_t)ptr) & (sizeof(uint32_t) - 1)) != 0) {
        return SLIME_PRIM_ERR_INVALID_ALIGN;
    }
    if (!slime_prim_order_valid_cas(success, failure)) {
        return SLIME_PRIM_ERR_BAD_ORDER;
    }
    *out_ok = __atomic_compare_exchange_n(
        ptr,
        expected,
        desired,
        0,
        slime_prim_to_builtin_order(success),
        slime_prim_to_builtin_order(failure)
    ) ? 1 : 0;
    return SLIME_PRIM_OK;
}

SlimePrimStatus slime_prim_atomic_load_u64(const uint64_t *ptr, SlimeMemOrder order, uint64_t *out) {
    if (!ptr || !out) {
        return SLIME_PRIM_ERR_NULL_PTR;
    }
    if ((((uintptr_t)ptr) & (sizeof(uint64_t) - 1)) != 0) {
        return SLIME_PRIM_ERR_INVALID_ALIGN;
    }
    if (!slime_prim_order_valid_load(order)) {
        return SLIME_PRIM_ERR_BAD_ORDER;
    }
    *out = __atomic_load_n(ptr, slime_prim_to_builtin_order(order));
    return SLIME_PRIM_OK;
}

SlimePrimStatus slime_prim_atomic_store_u64(uint64_t *ptr, uint64_t val, SlimeMemOrder order) {
    if (!ptr) {
        return SLIME_PRIM_ERR_NULL_PTR;
    }
    if ((((uintptr_t)ptr) & (sizeof(uint64_t) - 1)) != 0) {
        return SLIME_PRIM_ERR_INVALID_ALIGN;
    }
    if (!slime_prim_order_valid_store(order)) {
        return SLIME_PRIM_ERR_BAD_ORDER;
    }
    __atomic_store_n(ptr, val, slime_prim_to_builtin_order(order));
    return SLIME_PRIM_OK;
}

SlimePrimStatus slime_prim_atomic_fetch_add_u64(uint64_t *ptr, uint64_t delta, SlimeMemOrder order, uint64_t *out_prev) {
    if (!ptr || !out_prev) {
        return SLIME_PRIM_ERR_NULL_PTR;
    }
    if ((((uintptr_t)ptr) & (sizeof(uint64_t) - 1)) != 0) {
        return SLIME_PRIM_ERR_INVALID_ALIGN;
    }
    if (!slime_prim_order_valid_rmw(order)) {
        return SLIME_PRIM_ERR_BAD_ORDER;
    }
    *out_prev = __atomic_fetch_add(ptr, delta, slime_prim_to_builtin_order(order));
    return SLIME_PRIM_OK;
}

SlimePrimStatus slime_prim_atomic_cas_u64(
    uint64_t *ptr,
    uint64_t *expected,
    uint64_t desired,
    SlimeMemOrder success,
    SlimeMemOrder failure,
    int *out_ok
) {
    if (!ptr || !expected || !out_ok) {
        return SLIME_PRIM_ERR_NULL_PTR;
    }
    if ((((uintptr_t)ptr) & (sizeof(uint64_t) - 1)) != 0) {
        return SLIME_PRIM_ERR_INVALID_ALIGN;
    }
    if (!slime_prim_order_valid_cas(success, failure)) {
        return SLIME_PRIM_ERR_BAD_ORDER;
    }
    *out_ok = __atomic_compare_exchange_n(
        ptr,
        expected,
        desired,
        0,
        slime_prim_to_builtin_order(success),
        slime_prim_to_builtin_order(failure)
    ) ? 1 : 0;
    return SLIME_PRIM_OK;
}

SlimePrimStatus slime_prim_atomic_thread_fence(SlimeMemOrder order) {
    if (!slime_prim_order_valid_rmw(order)) {
        return SLIME_PRIM_ERR_BAD_ORDER;
    }
    __atomic_thread_fence(slime_prim_to_builtin_order(order));
    return SLIME_PRIM_OK;
}
#endif

/* ----- DMA handoff state machine ----- */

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
) {
    if (!desc || (len > 0 && !buf)) {
        return SLIME_PRIM_ERR_NULL_PTR;
    }
    if (alloc_id.value == 0 || seq == 0) {
        return SLIME_PRIM_ERR_INVALID_ARG;
    }
    if (direction != SLIME_DMA_TO_DEVICE && direction != SLIME_DMA_FROM_DEVICE && direction != SLIME_DMA_BIDIR) {
        return SLIME_PRIM_ERR_INVALID_ARG;
    }
    if (!slime_prim_align_is_pow2(align)) {
        return SLIME_PRIM_ERR_INVALID_ALIGN;
    }
    if (buf && (((uintptr_t)buf & (align - 1)) != 0)) {
        return SLIME_PRIM_ERR_INVALID_ALIGN;
    }
    if (slime_prim_range_overflows((uintptr_t)buf, len)) {
        return SLIME_PRIM_ERR_OVERFLOW;
    }
    if (tbl) {
        SlimePrimStatus st = slime_prim_prov_check(tbl, prov, buf, len, align, alloc_id, 0);
        if (st != SLIME_PRIM_OK) {
            return st;
        }
    }
    desc->prov = prov;
    desc->alloc_id = alloc_id;
    desc->buf = buf;
    desc->len = len;
    desc->align = align;
    desc->bytes_transferred = 0;
    desc->seq = seq;
    desc->direction = (uint8_t)direction;
    desc->state = (uint8_t)SLIME_DMA_CPU_OWNED;
    desc->prov_pinned = 0;
    slime_prim_zero_bytes(desc->reserved, sizeof(desc->reserved));
    return SLIME_PRIM_OK;
}

SlimePrimStatus slime_prim_dma_cpu_access(const SlimeDmaDesc *desc, const SlimeProvTable *tbl) {
    if (!desc) {
        return SLIME_PRIM_ERR_NULL_PTR;
    }
    if (desc->state == SLIME_DMA_DEVICE_SUBMITTED) {
        return SLIME_PRIM_ERR_DMA_BUSY;
    }
    if (desc->state == SLIME_DMA_DEVICE_CANCELLED) {
        return SLIME_PRIM_ERR_CANCELLED;
    }
    if (desc->state != SLIME_DMA_CPU_OWNED && desc->state != SLIME_DMA_DEVICE_COMPLETE) {
        return SLIME_PRIM_ERR_DMA_STATE;
    }
    if (tbl) {
        return slime_prim_prov_check(tbl, desc->prov, desc->buf, desc->len, desc->align, desc->alloc_id, 0);
    }
    return SLIME_PRIM_OK;
}

SlimePrimStatus slime_prim_dma_submit(SlimeDmaDesc *desc, SlimeProvTable *tbl, const SlimePin *pin_opt) {
    if (!desc) {
        return SLIME_PRIM_ERR_NULL_PTR;
    }
    if (desc->state == SLIME_DMA_DEVICE_SUBMITTED) {
        return SLIME_PRIM_ERR_DMA_BUSY;
    }
    if (desc->state != SLIME_DMA_CPU_OWNED) {
        return SLIME_PRIM_ERR_DMA_STATE;
    }
    if (pin_opt) {
        if (!pin_opt->active || pin_opt->ptr != desc->buf || pin_opt->len < desc->len) {
            return SLIME_PRIM_ERR_INVALID_ARG;
        }
    }
    if (tbl) {
        SlimePrimStatus st = slime_prim_prov_check(tbl, desc->prov, desc->buf, desc->len, desc->align, desc->alloc_id, 0);
        if (st != SLIME_PRIM_OK) {
            return st;
        }
        st = slime_prim_prov_pin(tbl, desc->prov);
        if (st != SLIME_PRIM_OK) {
            return st;
        }
        desc->prov_pinned = 1;
    }
    (void)slime_prim_atomic_thread_fence(SLIME_ORDER_RELEASE);
    desc->state = (uint8_t)SLIME_DMA_DEVICE_SUBMITTED;
    return SLIME_PRIM_OK;
}

SlimePrimStatus slime_prim_dma_complete(
    SlimeDmaDesc *desc,
    const SlimeProvTable *tbl,
    uint64_t expected_seq,
    size_t bytes_transferred
) {
    if (!desc) {
        return SLIME_PRIM_ERR_NULL_PTR;
    }
    if (desc->state != SLIME_DMA_DEVICE_SUBMITTED) {
        return (expected_seq != desc->seq) ? SLIME_PRIM_ERR_DMA_STALE_SEQ : SLIME_PRIM_ERR_DMA_STATE;
    }
    if (expected_seq != desc->seq) {
        return SLIME_PRIM_ERR_DMA_STALE_SEQ;
    }
    if (bytes_transferred > desc->len) {
        return SLIME_PRIM_ERR_OOB;
    }
    if (tbl) {
        SlimePrimStatus st = slime_prim_prov_check(tbl, desc->prov, desc->buf, desc->len, desc->align, desc->alloc_id, 0);
        if (st != SLIME_PRIM_OK) {
            return st;
        }
    }
    (void)slime_prim_atomic_thread_fence(SLIME_ORDER_ACQUIRE);
    desc->bytes_transferred = bytes_transferred;
    desc->state = (uint8_t)SLIME_DMA_DEVICE_COMPLETE;
    return SLIME_PRIM_OK;
}

SlimePrimStatus slime_prim_dma_cancel(
    SlimeDmaDesc *desc,
    const SlimeProvTable *tbl,
    uint64_t expected_seq
) {
    if (!desc) {
        return SLIME_PRIM_ERR_NULL_PTR;
    }
    if (desc->state != SLIME_DMA_DEVICE_SUBMITTED) {
        return (expected_seq != desc->seq) ? SLIME_PRIM_ERR_DMA_STALE_SEQ : SLIME_PRIM_ERR_DMA_STATE;
    }
    if (expected_seq != desc->seq) {
        return SLIME_PRIM_ERR_DMA_STALE_SEQ;
    }
    if (tbl) {
        SlimePrimStatus st = slime_prim_prov_check(tbl, desc->prov, desc->buf, desc->len, desc->align, desc->alloc_id, 0);
        if (st != SLIME_PRIM_OK) {
            return st;
        }
    }
    (void)slime_prim_atomic_thread_fence(SLIME_ORDER_ACQUIRE);
    desc->bytes_transferred = 0;
    desc->state = (uint8_t)SLIME_DMA_DEVICE_CANCELLED;
    return SLIME_PRIM_OK;
}

SlimePrimStatus slime_prim_dma_reclaim(SlimeDmaDesc *desc, SlimeProvTable *tbl, SlimePin *pin_opt) {
    if (!desc) {
        return SLIME_PRIM_ERR_NULL_PTR;
    }
    if (desc->state == SLIME_DMA_DEVICE_SUBMITTED) {
        return SLIME_PRIM_ERR_DMA_BUSY;
    }
    if (desc->state != SLIME_DMA_CPU_OWNED
        && desc->state != SLIME_DMA_DEVICE_COMPLETE
        && desc->state != SLIME_DMA_DEVICE_CANCELLED) {
        return SLIME_PRIM_ERR_DMA_STATE;
    }
    if (desc->prov_pinned) {
        if (!tbl) {
            return SLIME_PRIM_ERR_INVALID_ARG;
        }
        SlimePrimStatus st = slime_prim_prov_unpin(tbl, desc->prov);
        if (st != SLIME_PRIM_OK) {
            return st;
        }
        desc->prov_pinned = 0;
    }
    if (pin_opt && pin_opt->active) {
        if (pin_opt->ptr != desc->buf || !pin_opt->owner_pins || *pin_opt->owner_pins == 0) {
            return SLIME_PRIM_ERR_INVALID_ARG;
        }
        if (pin_opt->slot_pins && *pin_opt->slot_pins == 0) {
            return SLIME_PRIM_ERR_INVALID_ARG;
        }
        *pin_opt->owner_pins -= 1;
        if (pin_opt->slot_pins) {
            *pin_opt->slot_pins -= 1;
        }
        pin_opt->active = 0;
    }
    desc->state = (uint8_t)SLIME_DMA_RECLAIMED;
    return SLIME_PRIM_OK;
}

/* ----- Volatile MMIO ----- */

static SlimePrimStatus slime_prim_mmio_check(const SlimeMmioRegion *region, size_t offset, size_t width) {
    if (!region || !region->base) {
        return SLIME_PRIM_ERR_NULL_PTR;
    }
    if (offset > region->len || width > region->len - offset) {
        return SLIME_PRIM_ERR_OOB;
    }
    uintptr_t addr = (uintptr_t)region->base + offset;
    if ((addr & (width - 1)) != 0) {
        return SLIME_PRIM_ERR_MMIO_ALIGN;
    }
    return SLIME_PRIM_OK;
}

SlimePrimStatus slime_prim_mmio_init(SlimeMmioRegion *region, volatile void *base, size_t len) {
    if (!region || (len > 0 && !base)) {
        return SLIME_PRIM_ERR_NULL_PTR;
    }
    if (slime_prim_range_overflows((uintptr_t)base, len)) {
        return SLIME_PRIM_ERR_OVERFLOW;
    }
    region->base = (volatile uint8_t *)base;
    region->len = len;
    return SLIME_PRIM_OK;
}

SlimePrimStatus slime_prim_mmio_read_u8(const SlimeMmioRegion *region, size_t offset, uint8_t *out) {
    if (!out) {
        return SLIME_PRIM_ERR_NULL_PTR;
    }
    SlimePrimStatus st = slime_prim_mmio_check(region, offset, sizeof(uint8_t));
    if (st != SLIME_PRIM_OK) {
        return st;
    }
    *out = *(const volatile uint8_t *)(region->base + offset);
    return SLIME_PRIM_OK;
}

SlimePrimStatus slime_prim_mmio_write_u8(SlimeMmioRegion *region, size_t offset, uint8_t val) {
    SlimePrimStatus st = slime_prim_mmio_check(region, offset, sizeof(uint8_t));
    if (st != SLIME_PRIM_OK) {
        return st;
    }
    *(volatile uint8_t *)(region->base + offset) = val;
    return SLIME_PRIM_OK;
}

SlimePrimStatus slime_prim_mmio_read_u16(const SlimeMmioRegion *region, size_t offset, uint16_t *out) {
    if (!out) {
        return SLIME_PRIM_ERR_NULL_PTR;
    }
    SlimePrimStatus st = slime_prim_mmio_check(region, offset, sizeof(uint16_t));
    if (st != SLIME_PRIM_OK) {
        return st;
    }
    *out = *(const volatile uint16_t *)(const void *)(region->base + offset);
    return SLIME_PRIM_OK;
}

SlimePrimStatus slime_prim_mmio_write_u16(SlimeMmioRegion *region, size_t offset, uint16_t val) {
    SlimePrimStatus st = slime_prim_mmio_check(region, offset, sizeof(uint16_t));
    if (st != SLIME_PRIM_OK) {
        return st;
    }
    *(volatile uint16_t *)(void *)(region->base + offset) = val;
    return SLIME_PRIM_OK;
}

SlimePrimStatus slime_prim_mmio_read_u32(const SlimeMmioRegion *region, size_t offset, uint32_t *out) {
    if (!out) {
        return SLIME_PRIM_ERR_NULL_PTR;
    }
    SlimePrimStatus st = slime_prim_mmio_check(region, offset, sizeof(uint32_t));
    if (st != SLIME_PRIM_OK) {
        return st;
    }
    *out = *(const volatile uint32_t *)(const void *)(region->base + offset);
    return SLIME_PRIM_OK;
}

SlimePrimStatus slime_prim_mmio_write_u32(SlimeMmioRegion *region, size_t offset, uint32_t val) {
    SlimePrimStatus st = slime_prim_mmio_check(region, offset, sizeof(uint32_t));
    if (st != SLIME_PRIM_OK) {
        return st;
    }
    *(volatile uint32_t *)(void *)(region->base + offset) = val;
    return SLIME_PRIM_OK;
}

SlimePrimStatus slime_prim_mmio_read_u64(const SlimeMmioRegion *region, size_t offset, uint64_t *out) {
    if (!out) {
        return SLIME_PRIM_ERR_NULL_PTR;
    }
    SlimePrimStatus st = slime_prim_mmio_check(region, offset, sizeof(uint64_t));
    if (st != SLIME_PRIM_OK) {
        return st;
    }
    *out = *(const volatile uint64_t *)(const void *)(region->base + offset);
    return SLIME_PRIM_OK;
}

SlimePrimStatus slime_prim_mmio_write_u64(SlimeMmioRegion *region, size_t offset, uint64_t val) {
    SlimePrimStatus st = slime_prim_mmio_check(region, offset, sizeof(uint64_t));
    if (st != SLIME_PRIM_OK) {
        return st;
    }
    *(volatile uint64_t *)(void *)(region->base + offset) = val;
    return SLIME_PRIM_OK;
}

/* ----- Checked bit fields ----- */

SlimePrimStatus slime_prim_bitfield_get_u64(uint64_t word, unsigned shift, unsigned width, uint64_t *out) {
    if (!out) {
        return SLIME_PRIM_ERR_NULL_PTR;
    }
    if (width == 0u || width > 64u || shift > 64u - width) {
        return SLIME_PRIM_ERR_BITFIELD_RANGE;
    }
    *out = slime_prim_bf_get_u64_fast(word, shift, width);
    return SLIME_PRIM_OK;
}

SlimePrimStatus slime_prim_bitfield_set_u64(
    uint64_t word,
    unsigned shift,
    unsigned width,
    uint64_t value,
    uint64_t *out
) {
    if (!out) {
        return SLIME_PRIM_ERR_NULL_PTR;
    }
    if (width == 0u || width > 64u || shift > 64u - width) {
        return SLIME_PRIM_ERR_BITFIELD_RANGE;
    }
    uint64_t mask = (width == 64u) ? ~(uint64_t)0 : (((uint64_t)1 << width) - 1u);
    if ((value & ~mask) != 0) {
        return SLIME_PRIM_ERR_BITFIELD_RANGE;
    }
    *out = slime_prim_bf_set_u64_fast(word, shift, width, value);
    return SLIME_PRIM_OK;
}

/* ----- Checked tagged union slot ----- */

SlimePrimStatus slime_prim_union_init(SlimeUnionSlot *slot, void *storage, size_t cap) {
    if (!slot || (cap > 0 && !storage)) {
        return SLIME_PRIM_ERR_NULL_PTR;
    }
    slot->storage = storage;
    slot->cap = cap;
    slot->active_len = 0;
    slot->active_tag = 0;
    slot->has_value = 0;
    slime_prim_zero_bytes(slot->reserved, sizeof(slot->reserved));
    return SLIME_PRIM_OK;
}

SlimePrimStatus slime_prim_union_write(SlimeUnionSlot *slot, uint32_t tag, const void *src, size_t len) {
    if (!slot || (len > 0 && !src)) {
        return SLIME_PRIM_ERR_NULL_PTR;
    }
    if (len > slot->cap) {
        return SLIME_PRIM_ERR_OOB;
    }
    if (len > 0) {
        SlimePrimStatus st = slime_prim_copy_disjoint(slot->storage, src, len);
        if (st != SLIME_PRIM_OK) {
            return st;
        }
    }
    slot->active_tag = tag;
    slot->active_len = len;
    slot->has_value = 1;
    return SLIME_PRIM_OK;
}

SlimePrimStatus slime_prim_union_read(const SlimeUnionSlot *slot, uint32_t expected_tag, void *dst, size_t len) {
    if (!slot || (len > 0 && !dst)) {
        return SLIME_PRIM_ERR_NULL_PTR;
    }
    if (!slot->has_value || slot->active_tag != expected_tag) {
        return SLIME_PRIM_ERR_UNION_TAG;
    }
    if (len != slot->active_len) {
        return SLIME_PRIM_ERR_OOB;
    }
    if (len > 0) {
        return slime_prim_copy_disjoint(dst, slot->storage, len);
    }
    return SLIME_PRIM_OK;
}

/* ----- Remaining trusted operations registry ----- */

static const SlimePrimObligation g_slime_prim_obligations[] = {
    { "prim.alloc_id", "slime_prim_alloc_id_match", "allocator_id", "non-zero distinct allocator id matching owning resource", "checked_runtime", SLIME_TRAP_WRONG_TABLE },
    { "prim.align_pow2", "slime_prim_align_check", "alignment", "power-of-two align and ptr % align == 0", "checked_runtime", SLIME_TRAP_ALIGNMENT },
    { "prim.disjoint_copy", "slime_prim_copy_disjoint", "disjoint", "non-overflowing half-open [base, base+len) ranges do not overlap", "checked_runtime", SLIME_TRAP_EXCLUSIVITY },
    { "prim.provenance", "slime_prim_prov_check", "provenance", "live non-retired slot/root generation, matching alloc_id, bounds, alignment", "checked_runtime", SLIME_TRAP_GENERATION },
    { "prim.pinning", "slime_prim_prov_revoke", "pinning", "slot and root pin_count must be zero before revoke or relocation", "checked_runtime", SLIME_TRAP_EXCLUSIVITY },
    { "prim.typed_init", "slime_prim_init_assume_read/drop", "init", "VALID state with matching type_tag; drop runs at most once", "checked_runtime", SLIME_TRAP_ASSERT },
    { "prim.atomic_order_load", "slime_prim_atomic_load_u32/u64", "atomic_ordering", "aligned pointer and RELAXED/ACQUIRE/SEQ_CST order", "checked_runtime", SLIME_TRAP_ASSERT },
    { "prim.atomic_order_store", "slime_prim_atomic_store_u32/u64", "atomic_ordering", "aligned pointer and RELAXED/RELEASE/SEQ_CST order", "checked_runtime", SLIME_TRAP_ASSERT },
    { "prim.atomic_order_cas", "slime_prim_atomic_cas_u32/u64", "atomic_ordering", "aligned pointer, valid RMW success order, load failure order <= success", "checked_runtime", SLIME_TRAP_ASSERT },
    { "prim.dma_submit", "slime_prim_dma_submit", "dma_handoff", "CPU_OWNED -> DEVICE_SUBMITTED with live provenance/pin and release fence", "checked_runtime", SLIME_TRAP_EXCLUSIVITY },
    { "prim.dma_complete", "slime_prim_dma_complete", "dma_handoff", "DEVICE_SUBMITTED with exact seq and bytes <= len, acquire fence", "checked_runtime", SLIME_TRAP_GENERATION },
    { "prim.dma_cancel", "slime_prim_dma_cancel", "dma_handoff", "DEVICE_SUBMITTED with exact seq, acquire fence -> DEVICE_CANCELLED", "checked_runtime", SLIME_TRAP_GENERATION },
    { "prim.dma_reclaim", "slime_prim_dma_reclaim", "dma_handoff", "not DEVICE_SUBMITTED; unpins provenance and SlimePin once -> RECLAIMED", "checked_runtime", SLIME_TRAP_EXCLUSIVITY },
    { "prim.mmio_volatile", "slime_prim_mmio_read/write_*", "volatile", "offset + width <= len, natural alignment, volatile load/store", "checked_runtime", SLIME_TRAP_ALIGNMENT },
    { "prim.bitfield_u64", "slime_prim_bitfield_get/set_u64", "bitfield", "1 <= width <= 64, shift + width <= 64, value fits width", "checked_runtime", SLIME_TRAP_BOUNDS },
    { "prim.union_tag", "slime_prim_union_read/write", "union_tag", "active_tag matches expected_tag and len == active_len", "checked_runtime", SLIME_TRAP_INVALID_ENUM_TAG },
    { "prim.exact_layout_header", "SlimeProvToken/SlimeUnionSlot", "exact_layout", "compile-time _Static_assert sizeof checks match ABI", "proven_static", SLIME_TRAP_ASSERT },
    { "prim.inline_asm_barrier", "slime_prim_compiler_barrier", "inline_asm", "compiler memory clobber only; no register or stack side effects", "runtime_checked", SLIME_TRAP_ASSERT }
};

size_t slime_prim_obligation_count(void) {
    return sizeof(g_slime_prim_obligations) / sizeof(g_slime_prim_obligations[0]);
}

const SlimePrimObligation *slime_prim_obligation_at(size_t index) {
    if (index >= slime_prim_obligation_count()) {
        return 0;
    }
    return &g_slime_prim_obligations[index];
}
