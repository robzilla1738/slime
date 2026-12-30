
/*
 * Explicit memory resources, fixed buffers, counting/fault-injecting wrapper,
 * scoped arenas, fixed-size pools, pinning, and fallible growable buffers.
 *
 * Zero process-global mutable state and zero libc dependencies in freestanding
 * builds (`-DSLIME_FREESTANDING`).
 */

static void slime_set_status(SlimeAllocStatus *out_status, SlimeAllocStatus st) {
    if (out_status) {
        *out_status = st;
    }
}

static void slime_copy_bytes(void *dst, const void *src, size_t len) {
    if (len == 0) {
        return;
    }
#ifndef SLIME_FREESTANDING
    memcpy(dst, src, len);
#else
    volatile uint8_t *d = (volatile uint8_t *)dst;
    const uint8_t *s = (const uint8_t *)src;
    for (size_t i = 0; i < len; i++) {
        d[i] = s[i];
    }
#endif
}

static void slime_zero_bytes(void *dst, size_t len) {
    if (len == 0) {
        return;
    }
#ifndef SLIME_FREESTANDING
    memset(dst, 0, len);
#else
    volatile uint8_t *d = (volatile uint8_t *)dst;
    for (size_t i = 0; i < len; i++) {
        d[i] = 0;
    }
#endif
}

static int slime_mul_size(size_t a, size_t b, size_t *out) {
    if (a != 0 && b > (size_t)-1 / a) {
        return 0;
    }
    *out = a * b;
    return 1;
}

static int slime_add_size(size_t a, size_t b, size_t *out) {
    if (a > (size_t)-1 - b) {
        return 0;
    }
    *out = a + b;
    return 1;
}

#ifndef SLIME_FREESTANDING
static void *slime_default_vt_alloc(void *ctx, size_t size, size_t align) {
    (void)ctx;
    return slime_heap_try_alloc_raw(size, align);
}

static void slime_default_vt_dealloc(void *ctx, void *ptr, size_t size, size_t align) {
    (void)ctx;
    (void)align;
    slime_heap_free_raw(ptr, size);
}

static const SlimeMemResourceVtable g_slime_default_vtable = {
    slime_default_vt_alloc,
    0,
    slime_default_vt_dealloc
};

SlimeMemResource slime_default_allocator(void) {
    SlimeMemResource res;
    res.ctx = 0;
    res.vtable = &g_slime_default_vtable;
    return res;
}
#endif /* SLIME_FREESTANDING */

void *slime_res_alloc(const SlimeMemResource *res, size_t size, size_t align, SlimeAllocStatus *out_status) {
    size_t eff_align = (align == 0) ? 1 : align;
    if (!slime_is_pow2(eff_align)) {
        slime_set_status(out_status, SLIME_ALLOC_INVALID_ALIGN);
        return 0;
    }
    if (size == 0) {
        slime_set_status(out_status, SLIME_ALLOC_OK);
        return slime_zst_ptr(eff_align);
    }
    if (!res || !res->vtable || !res->vtable->alloc) {
        slime_set_status(out_status, SLIME_ALLOC_INVALID_ARG);
        return 0;
    }
    void *p = res->vtable->alloc(res->ctx, size, eff_align);
    if (!p) {
        slime_set_status(out_status, SLIME_ALLOC_OOM);
        return 0;
    }
    if (((uintptr_t)p & (eff_align - 1)) != 0) {
        if (res->vtable->dealloc) {
            res->vtable->dealloc(res->ctx, p, size, eff_align);
        }
        slime_set_status(out_status, SLIME_ALLOC_INVALID_ALIGN);
        return 0;
    }
    slime_set_status(out_status, SLIME_ALLOC_OK);
    return p;
}

static const SlimeMemResourceVtable g_slime_counting_vtable;
static void *slime_counting_vt_realloc_impl(
    SlimeCountingAlloc *ca,
    void *ptr,
    size_t old_size,
    size_t new_size,
    size_t align,
    SlimeAllocStatus *out_status
);

void *slime_res_realloc(
    const SlimeMemResource *res,
    void *ptr,
    size_t old_size,
    size_t new_size,
    size_t align,
    SlimeAllocStatus *out_status
) {
    size_t eff_align = (align == 0) ? 1 : align;
    if (!slime_is_pow2(eff_align)) {
        slime_set_status(out_status, SLIME_ALLOC_INVALID_ALIGN);
        return 0;
    }
    if (old_size == 0 && new_size == 0) {
        slime_set_status(out_status, SLIME_ALLOC_OK);
        return slime_zst_ptr(eff_align);
    }
    if (!ptr || old_size == 0) {
        return slime_res_alloc(res, new_size, eff_align, out_status);
    }
    if (new_size == 0) {
        slime_res_free(res, ptr, old_size, eff_align);
        slime_set_status(out_status, SLIME_ALLOC_OK);
        return slime_zst_ptr(eff_align);
    }
    if (!res || !res->vtable || !res->vtable->alloc) {
        slime_set_status(out_status, SLIME_ALLOC_INVALID_ARG);
        return 0;
    }
    if (res->vtable == &g_slime_counting_vtable) {
        return slime_counting_vt_realloc_impl(
            (SlimeCountingAlloc *)res->ctx, ptr, old_size, new_size, eff_align, out_status
        );
    }
    if (res->vtable->realloc) {
        void *next = res->vtable->realloc(res->ctx, ptr, old_size, new_size, eff_align);
        if (!next) {
            slime_set_status(out_status, SLIME_ALLOC_OOM);
            return 0;
        }
        if (((uintptr_t)next & (eff_align - 1)) != 0) {
            if (next != ptr && res->vtable->dealloc) {
                res->vtable->dealloc(res->ctx, next, new_size, eff_align);
            }
            slime_set_status(out_status, SLIME_ALLOC_INVALID_ALIGN);
            return 0;
        }
        slime_set_status(out_status, SLIME_ALLOC_OK);
        return next;
    }
    void *next = slime_res_alloc(res, new_size, eff_align, out_status);
    if (!next) {
        return 0;
    }
    size_t copy_len = old_size < new_size ? old_size : new_size;
    slime_copy_bytes(next, ptr, copy_len);
    slime_res_free(res, ptr, old_size, eff_align);
    return next;
}

void slime_res_free(const SlimeMemResource *res, void *ptr, size_t size, size_t align) {
    if (!ptr || size == 0 || !res || !res->vtable || !res->vtable->dealloc) {
        return;
    }
    size_t eff_align = (align == 0) ? 1 : align;
    res->vtable->dealloc(res->ctx, ptr, size, eff_align);
}

/* ----- Fixed-buffer allocator resource ----- */

static void *slime_fixed_vt_alloc(void *ctx, size_t size, size_t align) {
    SlimeFixedBuffer *fb = (SlimeFixedBuffer *)ctx;
    if (!fb || !fb->base) {
        return 0;
    }
    size_t addr = (size_t)fb->base + fb->offset;
    size_t aligned_addr = slime_align_up(addr, align);
    if (aligned_addr == 0 && addr != 0) {
        return 0;
    }
    size_t pad = aligned_addr - addr;
    if (pad > fb->cap - fb->offset) {
        return 0;
    }
    size_t start = fb->offset + pad;
    if (size > fb->cap - start) {
        return 0;
    }
    fb->last_prev_offset = fb->offset;
    fb->offset = start + size;
    if (fb->offset > fb->high_water) {
        fb->high_water = fb->offset;
    }
    fb->live_allocs += 1;
    fb->last_ptr = fb->base + start;
    return fb->last_ptr;
}

static void *slime_fixed_vt_realloc(void *ctx, void *ptr, size_t old_size, size_t new_size, size_t align) {
    SlimeFixedBuffer *fb = (SlimeFixedBuffer *)ctx;
    if (!fb || !fb->base) {
        return 0;
    }
    size_t eff_align = (align == 0) ? 1 : align;
    if (ptr && ptr == fb->last_ptr && ((uintptr_t)ptr & (eff_align - 1)) == 0) {
        size_t start = (size_t)((uint8_t *)ptr - fb->base);
        if (start <= fb->cap && new_size <= fb->cap - start) {
            fb->offset = start + new_size;
            if (fb->offset > fb->high_water) {
                fb->high_water = fb->offset;
            }
            return ptr;
        }
        return 0;
    }
    void *next = slime_fixed_vt_alloc(ctx, new_size, eff_align);
    if (!next) {
        return 0;
    }
    size_t copy_len = old_size < new_size ? old_size : new_size;
    slime_copy_bytes(next, ptr, copy_len);
    if (fb->live_allocs > 0) {
        fb->live_allocs -= 1;
    }
    return next;
}

static void slime_fixed_vt_dealloc(void *ctx, void *ptr, size_t size, size_t align) {
    SlimeFixedBuffer *fb = (SlimeFixedBuffer *)ctx;
    (void)size;
    (void)align;
    if (!fb || !ptr) {
        return;
    }
    if (ptr == fb->last_ptr) {
        fb->offset = fb->last_prev_offset;
        fb->last_ptr = 0;
        if (fb->live_allocs > 0) {
            fb->live_allocs -= 1;
        }
    }
}

static const SlimeMemResourceVtable g_slime_fixed_vtable = {
    slime_fixed_vt_alloc,
    slime_fixed_vt_realloc,
    slime_fixed_vt_dealloc
};

void slime_fixed_init(SlimeFixedBuffer *fb, void *backing, size_t cap) {
    if (!fb) {
        return;
    }
    fb->base = (uint8_t *)backing;
    fb->cap = cap;
    fb->offset = 0;
    fb->high_water = 0;
    fb->live_allocs = 0;
    fb->last_ptr = 0;
    fb->last_prev_offset = 0;
}

SlimeMemResource slime_fixed_resource(SlimeFixedBuffer *fb) {
    SlimeMemResource res;
    res.ctx = fb;
    res.vtable = &g_slime_fixed_vtable;
    return res;
}

void slime_fixed_reset(SlimeFixedBuffer *fb) {
    if (!fb) {
        return;
    }
    fb->offset = 0;
    fb->live_allocs = 0;
    fb->last_ptr = 0;
    fb->last_prev_offset = 0;
}

/* ----- Counting + fault-injecting allocator resource ----- */

static int slime_counting_should_fail(SlimeCountingAlloc *ca) {
    ca->op_seq += 1;
    if (ca->fail_on_call != 0 && ca->op_seq == ca->fail_on_call) {
        ca->failed_calls += 1;
        return 1;
    }
    return 0;
}

static void *slime_counting_vt_alloc(void *ctx, size_t size, size_t align) {
    SlimeCountingAlloc *ca = (SlimeCountingAlloc *)ctx;
    if (!ca || !ca->inner.vtable || !ca->inner.vtable->alloc) {
        return 0;
    }
    if (slime_counting_should_fail(ca)) {
        return 0;
    }
    void *p = ca->inner.vtable->alloc(ca->inner.ctx, size, align);
    if (!p) {
        ca->failed_calls += 1;
        return 0;
    }
    ca->alloc_calls += 1;
    ca->live_allocs += 1;
    ca->live_bytes += (uint64_t)size;
    if (ca->live_bytes > ca->peak_bytes) {
        ca->peak_bytes = ca->live_bytes;
    }
    return p;
}

static void *slime_counting_vt_realloc_impl(
    SlimeCountingAlloc *ca,
    void *ptr,
    size_t old_size,
    size_t new_size,
    size_t align,
    SlimeAllocStatus *out_status
) {
    if (!ca || !ca->inner.vtable || !ca->inner.vtable->alloc) {
        slime_set_status(out_status, SLIME_ALLOC_INVALID_ARG);
        return 0;
    }
    size_t eff_align = (align == 0) ? 1 : align;
    if (!slime_is_pow2(eff_align)) {
        slime_set_status(out_status, SLIME_ALLOC_INVALID_ALIGN);
        return 0;
    }
    if (slime_counting_should_fail(ca)) {
        slime_set_status(out_status, SLIME_ALLOC_OOM);
        return 0;
    }
    SlimeAllocStatus st = SLIME_ALLOC_OK;
    void *next = slime_res_realloc(&ca->inner, ptr, old_size, new_size, eff_align, &st);
    if (!next) {
        ca->failed_calls += 1;
        slime_set_status(out_status, st);
        return 0;
    }
    ca->realloc_calls += 1;
    if (new_size >= old_size) {
        ca->live_bytes += (uint64_t)(new_size - old_size);
    } else {
        uint64_t delta = (uint64_t)(old_size - new_size);
        ca->live_bytes = ca->live_bytes >= delta ? ca->live_bytes - delta : 0;
    }
    if (ca->live_bytes > ca->peak_bytes) {
        ca->peak_bytes = ca->live_bytes;
    }
    slime_set_status(out_status, SLIME_ALLOC_OK);
    return next;
}

static void *slime_counting_vt_realloc(void *ctx, void *ptr, size_t old_size, size_t new_size, size_t align) {
    return slime_counting_vt_realloc_impl((SlimeCountingAlloc *)ctx, ptr, old_size, new_size, align, 0);
}

static void slime_counting_vt_dealloc(void *ctx, void *ptr, size_t size, size_t align) {
    SlimeCountingAlloc *ca = (SlimeCountingAlloc *)ctx;
    if (!ca || !ca->inner.vtable || !ca->inner.vtable->dealloc) {
        return;
    }
    ca->inner.vtable->dealloc(ca->inner.ctx, ptr, size, align);
    ca->free_calls += 1;
    if (ca->live_allocs > 0) {
        ca->live_allocs -= 1;
    }
    if (ca->live_bytes >= (uint64_t)size) {
        ca->live_bytes -= (uint64_t)size;
    } else {
        ca->live_bytes = 0;
    }
}

static const SlimeMemResourceVtable g_slime_counting_vtable = {
    slime_counting_vt_alloc,
    slime_counting_vt_realloc,
    slime_counting_vt_dealloc
};

void slime_counting_init(SlimeCountingAlloc *ca, SlimeMemResource inner) {
    if (!ca) {
        return;
    }
    ca->inner = inner;
    ca->alloc_calls = 0;
    ca->realloc_calls = 0;
    ca->free_calls = 0;
    ca->live_allocs = 0;
    ca->live_bytes = 0;
    ca->peak_bytes = 0;
    ca->failed_calls = 0;
    ca->fail_on_call = 0;
    ca->op_seq = 0;
}

void slime_counting_set_fail_on(SlimeCountingAlloc *ca, uint64_t call_index) {
    if (ca) {
        ca->fail_on_call = call_index;
    }
}

SlimeMemResource slime_counting_resource(SlimeCountingAlloc *ca) {
    SlimeMemResource res;
    res.ctx = ca;
    res.vtable = &g_slime_counting_vtable;
    return res;
}

/* ----- Scoped arena with LIFO destructors and pin protection ----- */

static void slime_arena_run_dtors(SlimeArena *arena, SlimeArenaDtor *stop_at) {
    while (arena->dtor_head != stop_at) {
        SlimeArenaDtor *node = arena->dtor_head;
        arena->dtor_head = node->prev;
        if (node->fn) {
            node->fn(node->ctx);
        }
    }
}

SlimeAllocStatus slime_arena_init(SlimeArena *arena, SlimeMemResource backing, size_t default_block_size) {
    if (!arena || !backing.vtable || !backing.vtable->alloc) {
        return SLIME_ALLOC_INVALID_ARG;
    }
    arena->backing = backing;
    arena->current = 0;
    slime_zero_bytes(&arena->fixed_block, sizeof(arena->fixed_block));
    arena->dtor_head = 0;
    arena->default_block_size = default_block_size > 0 ? default_block_size : 4096;
    arena->high_water = 0;
    arena->pin_count = 0;
    arena->is_fixed = 0;
    return SLIME_ALLOC_OK;
}

SlimeAllocStatus slime_arena_init_fixed(SlimeArena *arena, void *backing, size_t cap) {
    if (!arena || (!backing && cap > 0)) {
        return SLIME_ALLOC_INVALID_ARG;
    }
    arena->backing.ctx = 0;
    arena->backing.vtable = 0;
    arena->fixed_block.prev = 0;
    arena->fixed_block.alloc_ptr = 0;
    arena->fixed_block.alloc_size = 0;
    arena->fixed_block.alloc_align = 1;
    arena->fixed_block.data = (uint8_t *)backing;
    arena->fixed_block.cap = cap;
    arena->fixed_block.used = 0;
    arena->current = &arena->fixed_block;
    arena->dtor_head = 0;
    arena->default_block_size = cap;
    arena->high_water = 0;
    arena->pin_count = 0;
    arena->is_fixed = 1;
    return SLIME_ALLOC_OK;
}

static void *slime_arena_try_alloc_in_block(SlimeArenaBlock *blk, size_t size, size_t eff_align) {
    if (!blk || !blk->data) {
        return 0;
    }
    size_t addr = (size_t)blk->data + blk->used;
    size_t aligned_addr = slime_align_up(addr, eff_align);
    if (aligned_addr == 0 && addr != 0) {
        return 0;
    }
    size_t pad = aligned_addr - addr;
    if (pad > blk->cap - blk->used) {
        return 0;
    }
    size_t start = blk->used + pad;
    if (size > blk->cap - start) {
        return 0;
    }
    blk->used = start + size;
    return blk->data + start;
}

void *slime_arena_alloc(SlimeArena *arena, size_t size, size_t align, SlimeAllocStatus *out_status) {
    if (!arena) {
        slime_set_status(out_status, SLIME_ALLOC_INVALID_ARG);
        return 0;
    }
    if (arena->is_fixed ? !arena->current : (!arena->backing.vtable || !arena->backing.vtable->alloc)) {
        slime_set_status(out_status, SLIME_ALLOC_INVALID_ARG);
        return 0;
    }
    size_t eff_align = (align == 0) ? 1 : align;
    if (!slime_is_pow2(eff_align)) {
        slime_set_status(out_status, SLIME_ALLOC_INVALID_ALIGN);
        return 0;
    }
    if (size == 0) {
        slime_set_status(out_status, SLIME_ALLOC_OK);
        return slime_zst_ptr(eff_align);
    }
    void *p = slime_arena_try_alloc_in_block(arena->current, size, eff_align);
    if (p) {
        if (arena->current->used > arena->high_water) {
            arena->high_water = arena->current->used;
        }
        slime_set_status(out_status, SLIME_ALLOC_OK);
        return p;
    }
    if (arena->is_fixed) {
        slime_set_status(out_status, SLIME_ALLOC_OOM);
        return 0;
    }
    size_t hdr_align = eff_align > sizeof(void *) ? eff_align : sizeof(void *);
    size_t data_off = slime_align_up(sizeof(SlimeArenaBlock), hdr_align);
    if (data_off == 0) {
        slime_set_status(out_status, SLIME_ALLOC_OVERFLOW);
        return 0;
    }
    size_t payload_cap = size > arena->default_block_size ? size : arena->default_block_size;
    size_t total = 0;
    if (!slime_add_size(data_off, payload_cap, &total)) {
        slime_set_status(out_status, SLIME_ALLOC_OVERFLOW);
        return 0;
    }
    SlimeAllocStatus st = SLIME_ALLOC_OK;
    uint8_t *raw = (uint8_t *)slime_res_alloc(&arena->backing, total, hdr_align, &st);
    if (!raw) {
        slime_set_status(out_status, st);
        return 0;
    }
    SlimeArenaBlock *blk = (SlimeArenaBlock *)raw;
    blk->prev = arena->current;
    blk->alloc_ptr = raw;
    blk->alloc_size = total;
    blk->alloc_align = hdr_align;
    blk->data = raw + data_off;
    blk->cap = payload_cap;
    blk->used = size;
    arena->current = blk;
    if (blk->used > arena->high_water) {
        arena->high_water = blk->used;
    }
    slime_set_status(out_status, SLIME_ALLOC_OK);
    return blk->data;
}

SlimeAllocStatus slime_arena_defer(SlimeArena *arena, SlimeDropFn fn, void *ctx) {
    if (!arena || !fn) {
        return SLIME_ALLOC_INVALID_ARG;
    }
    SlimeAllocStatus st = SLIME_ALLOC_OK;
    SlimeArenaDtor *node = (SlimeArenaDtor *)slime_arena_alloc(
        arena, sizeof(SlimeArenaDtor), sizeof(void *), &st
    );
    if (!node) {
        return st;
    }
    node->prev = arena->dtor_head;
    node->fn = fn;
    node->ctx = ctx;
    arena->dtor_head = node;
    return SLIME_ALLOC_OK;
}

SlimeArenaScope slime_arena_scope_enter(SlimeArena *arena) {
    SlimeArenaScope scope;
    scope.block = arena ? arena->current : 0;
    scope.used = (arena && arena->current) ? arena->current->used : 0;
    scope.dtor_head = arena ? arena->dtor_head : 0;
    scope.pin_floor = arena ? arena->pin_count : 0;
    return scope;
}

static void slime_arena_free_blocks_until(SlimeArena *arena, SlimeArenaBlock *stop_at) {
    if (arena->is_fixed) {
        return;
    }
    while (arena->current != stop_at) {
        SlimeArenaBlock *blk = arena->current;
        arena->current = blk->prev;
        slime_res_free(&arena->backing, blk->alloc_ptr, blk->alloc_size, blk->alloc_align);
    }
}

SlimeAllocStatus slime_arena_scope_leave(SlimeArena *arena, SlimeArenaScope scope) {
    if (!arena) {
        return SLIME_ALLOC_INVALID_ARG;
    }
    if (arena->pin_count > scope.pin_floor) {
        return SLIME_ALLOC_PINNED;
    }
    slime_arena_run_dtors(arena, scope.dtor_head);
    slime_arena_free_blocks_until(arena, scope.block);
    if (arena->current) {
        arena->current->used = scope.used;
    }
    return SLIME_ALLOC_OK;
}

SlimeAllocStatus slime_arena_reset(SlimeArena *arena) {
    if (!arena) {
        return SLIME_ALLOC_INVALID_ARG;
    }
    if (arena->pin_count > 0) {
        return SLIME_ALLOC_PINNED;
    }
    slime_arena_run_dtors(arena, 0);
    if (arena->is_fixed) {
        arena->fixed_block.used = 0;
        arena->current = &arena->fixed_block;
    } else {
        slime_arena_free_blocks_until(arena, 0);
    }
    return SLIME_ALLOC_OK;
}

SlimeAllocStatus slime_arena_destroy(SlimeArena *arena) {
    SlimeAllocStatus st = slime_arena_reset(arena);
    if (st != SLIME_ALLOC_OK) {
        return st;
    }
    arena->backing.ctx = 0;
    arena->backing.vtable = 0;
    arena->current = 0;
    arena->fixed_block.data = 0;
    arena->fixed_block.cap = 0;
    arena->fixed_block.used = 0;
    arena->default_block_size = 0;
    arena->is_fixed = 0;
    return SLIME_ALLOC_OK;
}

/* ----- Fixed-size aligned slot pool ----- */

static int slime_pool_compute_layout(
    size_t slot_count,
    size_t slot_size,
    size_t slot_align,
    size_t *out_eff_align,
    size_t *out_stride,
    size_t *out_slab_bytes,
    size_t *out_bits_bytes,
    size_t *out_pins_bytes,
    size_t *out_stack_bytes
) {
    size_t eff_align = (slot_align == 0) ? 1 : slot_align;
    if (!slime_is_pow2(eff_align)) {
        return SLIME_ALLOC_INVALID_ALIGN;
    }
    *out_eff_align = eff_align;
    if (slot_size == 0) {
        *out_stride = 0;
        *out_slab_bytes = 0;
        *out_bits_bytes = 0;
        *out_pins_bytes = 0;
        *out_stack_bytes = 0;
        return SLIME_ALLOC_OK;
    }
    size_t stride = slime_align_up(slot_size, eff_align);
    if (stride == 0) {
        return SLIME_ALLOC_OVERFLOW;
    }
    size_t slab_bytes = 0;
    size_t pins_bytes = 0;
    size_t stack_bytes = 0;
    if (!slime_mul_size(slot_count, stride, &slab_bytes) ||
        !slime_mul_size(slot_count, sizeof(uint32_t), &pins_bytes) ||
        !slime_mul_size(slot_count, sizeof(size_t), &stack_bytes)) {
        return SLIME_ALLOC_OVERFLOW;
    }
    size_t bits_bytes = (slot_count + 7u) / 8u;
    *out_stride = stride;
    *out_slab_bytes = slab_bytes;
    *out_bits_bytes = bits_bytes;
    *out_pins_bytes = pins_bytes;
    *out_stack_bytes = stack_bytes;
    return SLIME_ALLOC_OK;
}

static void slime_pool_reset_freelist(SlimePool *pool) {
    if (pool->slot_size > 0 && pool->slot_count > 0) {
        size_t bits_bytes = (pool->slot_count + 7u) / 8u;
        slime_zero_bytes(pool->used_bits, bits_bytes);
        slime_zero_bytes(pool->slot_pins, pool->slot_count * sizeof(uint32_t));
        for (size_t i = 0; i < pool->slot_count; i++) {
            pool->free_stack[i] = pool->slot_count - 1u - i;
        }
        pool->free_top = pool->slot_count;
    } else {
        pool->free_top = 0;
    }
    pool->live_count = 0;
    pool->high_water = 0;
    pool->pin_count = 0;
}

SlimeAllocStatus slime_pool_init(
    SlimePool *pool,
    SlimeMemResource backing,
    size_t slot_count,
    size_t slot_size,
    size_t slot_align
) {
    if (!pool) {
        return SLIME_ALLOC_INVALID_ARG;
    }
    slime_zero_bytes(pool, sizeof(*pool));
    size_t eff_align = 1, stride = 0, slab_bytes = 0, bits_bytes = 0, pins_bytes = 0, stack_bytes = 0;
    int layout_rc = slime_pool_compute_layout(
        slot_count, slot_size, slot_align,
        &eff_align, &stride, &slab_bytes, &bits_bytes, &pins_bytes, &stack_bytes
    );
    if (layout_rc != SLIME_ALLOC_OK) {
        return (SlimeAllocStatus)layout_rc;
    }
    pool->backing = backing;
    pool->slot_size = slot_size;
    pool->slot_align = eff_align;
    pool->stride = stride;
    pool->slot_count = slot_count;
    if (slot_size == 0 || slot_count == 0) {
        return SLIME_ALLOC_OK;
    }
    size_t pins_off = slime_align_up(stack_bytes, sizeof(uint32_t));
    size_t bits_off = 0;
    size_t meta_bytes = 0;
    if ((pins_off == 0 && stack_bytes != 0) ||
        !slime_add_size(pins_off, pins_bytes, &bits_off) ||
        !slime_add_size(bits_off, bits_bytes, &meta_bytes)) {
        return SLIME_ALLOC_OVERFLOW;
    }
    SlimeAllocStatus st = SLIME_ALLOC_OK;
    uint8_t *slab = (uint8_t *)slime_res_alloc(&backing, slab_bytes, eff_align, &st);
    if (!slab) {
        return st;
    }
    uint8_t *meta = (uint8_t *)slime_res_alloc(&backing, meta_bytes, sizeof(size_t), &st);
    if (!meta) {
        slime_res_free(&backing, slab, slab_bytes, eff_align);
        return st;
    }
    pool->slab = slab;
    pool->free_stack = (size_t *)meta;
    pool->slot_pins = (uint32_t *)(meta + pins_off);
    pool->used_bits = meta + bits_off;
    pool->slab_alloc_size = slab_bytes;
    pool->slab_alloc_align = eff_align;
    pool->meta_alloc_size = meta_bytes;
    pool->meta_alloc_align = sizeof(size_t);
    pool->owns_memory = 1;
    slime_pool_reset_freelist(pool);
    return SLIME_ALLOC_OK;
}

SlimeAllocStatus slime_pool_init_fixed(
    SlimePool *pool,
    void *backing,
    size_t cap,
    size_t slot_count,
    size_t slot_size,
    size_t slot_align
) {
    if (!pool) {
        return SLIME_ALLOC_INVALID_ARG;
    }
    slime_zero_bytes(pool, sizeof(*pool));
    size_t eff_align = 1, stride = 0, slab_bytes = 0, bits_bytes = 0, pins_bytes = 0, stack_bytes = 0;
    int layout_rc = slime_pool_compute_layout(
        slot_count, slot_size, slot_align,
        &eff_align, &stride, &slab_bytes, &bits_bytes, &pins_bytes, &stack_bytes
    );
    if (layout_rc != SLIME_ALLOC_OK) {
        return (SlimeAllocStatus)layout_rc;
    }
    pool->slot_size = slot_size;
    pool->slot_align = eff_align;
    pool->stride = stride;
    pool->slot_count = slot_count;
    if (slot_size == 0 || slot_count == 0) {
        return SLIME_ALLOC_OK;
    }
    if (!backing) {
        return SLIME_ALLOC_INVALID_ARG;
    }
    size_t base = (size_t)backing;
    size_t stack_addr = slime_align_up(base, sizeof(size_t));
    if (stack_addr == 0 && base != 0) {
        return SLIME_ALLOC_OVERFLOW;
    }
    size_t off = stack_addr - base;
    if (off > cap || stack_bytes > cap - off) {
        return SLIME_ALLOC_OOM;
    }
    size_t pins_base_addr = base + off + stack_bytes;
    size_t pins_addr = slime_align_up(pins_base_addr, sizeof(uint32_t));
    if (pins_addr == 0 && pins_base_addr != 0) {
        return SLIME_ALLOC_OVERFLOW;
    }
    size_t pins_off = pins_addr - base;
    if (pins_off > cap || pins_bytes > cap - pins_off) {
        return SLIME_ALLOC_OOM;
    }
    size_t bits_off = pins_off + pins_bytes;
    if (bits_bytes > cap - bits_off) {
        return SLIME_ALLOC_OOM;
    }
    size_t slab_base_addr = base + bits_off + bits_bytes;
    size_t slab_addr = slime_align_up(slab_base_addr, eff_align);
    if (slab_addr == 0 && slab_base_addr != 0) {
        return SLIME_ALLOC_OVERFLOW;
    }
    size_t slab_off = slab_addr - base;
    if (slab_off > cap || slab_bytes > cap - slab_off) {
        return SLIME_ALLOC_OOM;
    }
    pool->free_stack = (size_t *)((uint8_t *)backing + off);
    pool->slot_pins = (uint32_t *)((uint8_t *)backing + pins_off);
    pool->used_bits = (uint8_t *)backing + bits_off;
    pool->slab = (uint8_t *)backing + slab_off;
    pool->owns_memory = 0;
    slime_pool_reset_freelist(pool);
    return SLIME_ALLOC_OK;
}

static int slime_pool_slot_index(const SlimePool *pool, const void *ptr, size_t *out_idx) {
    if (!pool->slab || !ptr) {
        return 0;
    }
    uintptr_t p = (uintptr_t)ptr;
    uintptr_t b = (uintptr_t)pool->slab;
    if (p < b) {
        return 0;
    }
    size_t off = (size_t)(p - b);
    if (off >= pool->slab_alloc_size && pool->owns_memory) {
        return 0;
    }
    size_t idx = off / pool->stride;
    if (idx >= pool->slot_count || (off % pool->stride) != 0) {
        return 0;
    }
    *out_idx = idx;
    return 1;
}

void *slime_pool_alloc(SlimePool *pool, SlimeAllocStatus *out_status) {
    if (!pool) {
        slime_set_status(out_status, SLIME_ALLOC_INVALID_ARG);
        return 0;
    }
    if (pool->slot_size == 0) {
        if (pool->live_count >= pool->slot_count) {
            slime_set_status(out_status, SLIME_ALLOC_OOM);
            return 0;
        }
        pool->live_count += 1;
        if (pool->live_count > pool->high_water) {
            pool->high_water = pool->live_count;
        }
        slime_set_status(out_status, SLIME_ALLOC_OK);
        return slime_zst_ptr(pool->slot_align);
    }
    if (pool->free_top == 0) {
        slime_set_status(out_status, SLIME_ALLOC_OOM);
        return 0;
    }
    size_t idx = pool->free_stack[--pool->free_top];
    pool->used_bits[idx / 8u] |= (uint8_t)(1u << (idx % 8u));
    pool->live_count += 1;
    if (pool->live_count > pool->high_water) {
        pool->high_water = pool->live_count;
    }
    slime_set_status(out_status, SLIME_ALLOC_OK);
    return pool->slab + idx * pool->stride;
}

SlimeAllocStatus slime_pool_free(SlimePool *pool, void *ptr) {
    if (!pool || !ptr) {
        return SLIME_ALLOC_INVALID_ARG;
    }
    if (pool->slot_size == 0) {
        if (ptr != slime_zst_ptr(pool->slot_align)) {
            return SLIME_ALLOC_INVALID_ARG;
        }
        if (pool->live_count == 0) {
            return SLIME_ALLOC_DOUBLE_FREE;
        }
        if (pool->live_count <= pool->pin_count) {
            return SLIME_ALLOC_PINNED;
        }
        pool->live_count -= 1;
        return SLIME_ALLOC_OK;
    }
    size_t idx = 0;
    if (!slime_pool_slot_index(pool, ptr, &idx)) {
        return SLIME_ALLOC_INVALID_ARG;
    }
    uint8_t mask = (uint8_t)(1u << (idx % 8u));
    if ((pool->used_bits[idx / 8u] & mask) == 0) {
        return SLIME_ALLOC_DOUBLE_FREE;
    }
    if (pool->slot_pins && pool->slot_pins[idx] > 0) {
        return SLIME_ALLOC_PINNED;
    }
    pool->used_bits[idx / 8u] &= (uint8_t)~mask;
    pool->free_stack[pool->free_top++] = idx;
    pool->live_count -= 1;
    return SLIME_ALLOC_OK;
}

SlimeAllocStatus slime_pool_destroy(SlimePool *pool) {
    if (!pool) {
        return SLIME_ALLOC_INVALID_ARG;
    }
    if (pool->pin_count > 0) {
        return SLIME_ALLOC_PINNED;
    }
    if (pool->owns_memory) {
        slime_res_free(&pool->backing, pool->free_stack, pool->meta_alloc_size, pool->meta_alloc_align);
        slime_res_free(&pool->backing, pool->slab, pool->slab_alloc_size, pool->slab_alloc_align);
    }
    slime_zero_bytes(pool, sizeof(*pool));
    return SLIME_ALLOC_OK;
}

/* ----- Fallible growable buffer ----- */

SlimeAllocStatus slime_buf_init(
    SlimeGrowBuf *buf,
    SlimeMemResource res,
    size_t elem_size,
    size_t elem_align
) {
    if (!buf) {
        return SLIME_ALLOC_INVALID_ARG;
    }
    size_t eff_align = (elem_align == 0) ? 1 : elem_align;
    if (!slime_is_pow2(eff_align)) {
        return SLIME_ALLOC_INVALID_ALIGN;
    }
    buf->res = res;
    buf->data = (elem_size == 0) ? (uint8_t *)slime_zst_ptr(eff_align) : 0;
    buf->len = 0;
    buf->cap = 0;
    buf->elem_size = elem_size;
    buf->elem_align = eff_align;
    buf->pin_count = 0;
    return SLIME_ALLOC_OK;
}

SlimeAllocStatus slime_buf_try_reserve(SlimeGrowBuf *buf, size_t additional) {
    if (!buf) {
        return SLIME_ALLOC_INVALID_ARG;
    }
    if (additional == 0) {
        return SLIME_ALLOC_OK;
    }
    size_t needed = 0;
    if (!slime_add_size(buf->len, additional, &needed)) {
        return SLIME_ALLOC_OVERFLOW;
    }
    if (needed <= buf->cap) {
        return SLIME_ALLOC_OK;
    }
    if (buf->elem_size == 0) {
        buf->cap = needed;
        buf->data = (uint8_t *)slime_zst_ptr(buf->elem_align);
        return SLIME_ALLOC_OK;
    }
    if (buf->pin_count > 0) {
        return SLIME_ALLOC_PINNED;
    }
    size_t grown = 4;
    if (buf->cap > 0) {
        if (!slime_mul_size(buf->cap, 2, &grown)) {
            grown = needed;
        }
    }
    size_t new_cap = grown > needed ? grown : needed;
    size_t old_bytes = 0, new_bytes = 0;
    if (!slime_mul_size(buf->cap, buf->elem_size, &old_bytes) ||
        !slime_mul_size(new_cap, buf->elem_size, &new_bytes)) {
        return SLIME_ALLOC_OVERFLOW;
    }
    SlimeAllocStatus st = SLIME_ALLOC_OK;
    uint8_t *next = (uint8_t *)slime_res_realloc(
        &buf->res,
        old_bytes > 0 ? buf->data : 0,
        old_bytes,
        new_bytes,
        buf->elem_align,
        &st
    );
    if (!next) {
        return st;
    }
    buf->data = next;
    buf->cap = new_cap;
    return SLIME_ALLOC_OK;
}

SlimeAllocStatus slime_buf_try_push(SlimeGrowBuf *buf, const void *elem) {
    if (!buf || (buf->elem_size > 0 && !elem)) {
        return SLIME_ALLOC_INVALID_ARG;
    }
    SlimeAllocStatus st = slime_buf_try_reserve(buf, 1);
    if (st != SLIME_ALLOC_OK) {
        return st;
    }
    if (buf->elem_size > 0) {
        slime_copy_bytes(buf->data + buf->len * buf->elem_size, elem, buf->elem_size);
    }
    buf->len += 1;
    return SLIME_ALLOC_OK;
}

SlimeAllocStatus slime_buf_drop(SlimeGrowBuf *buf) {
    if (!buf) {
        return SLIME_ALLOC_INVALID_ARG;
    }
    if (buf->pin_count > 0) {
        return SLIME_ALLOC_PINNED;
    }
    if (buf->elem_size > 0 && buf->cap > 0 && buf->data) {
        size_t old_bytes = buf->cap * buf->elem_size;
        slime_res_free(&buf->res, buf->data, old_bytes, buf->elem_align);
    }
    buf->data = 0;
    buf->len = 0;
    buf->cap = 0;
    return SLIME_ALLOC_OK;
}

/* ----- Explicit pin guards for external consumers ----- */

SlimeAllocStatus slime_pin_buf(SlimeGrowBuf *buf, SlimePin *out_pin) {
    if (!buf || !out_pin) {
        return SLIME_ALLOC_INVALID_ARG;
    }
    buf->pin_count += 1;
    out_pin->ptr = buf->data;
    out_pin->len = buf->len * buf->elem_size;
    out_pin->align = buf->elem_align;
    out_pin->owner_pins = &buf->pin_count;
    out_pin->slot_pins = 0;
    out_pin->active = 1;
    return SLIME_ALLOC_OK;
}

SlimeAllocStatus slime_pin_arena(SlimeArena *arena, void *ptr, size_t len, size_t align, SlimePin *out_pin) {
    if (!arena || !out_pin) {
        return SLIME_ALLOC_INVALID_ARG;
    }
    size_t eff_align = (align == 0) ? 1 : align;
    if (!slime_is_pow2(eff_align)) {
        return SLIME_ALLOC_INVALID_ALIGN;
    }
    if (len > 0 && (!ptr || ((uintptr_t)ptr & (eff_align - 1)) != 0)) {
        return SLIME_ALLOC_INVALID_ALIGN;
    }
    arena->pin_count += 1;
    out_pin->ptr = ptr;
    out_pin->len = len;
    out_pin->align = eff_align;
    out_pin->owner_pins = &arena->pin_count;
    out_pin->slot_pins = 0;
    out_pin->active = 1;
    return SLIME_ALLOC_OK;
}

SlimeAllocStatus slime_pin_pool_slot(SlimePool *pool, void *slot, SlimePin *out_pin) {
    if (!pool || !slot || !out_pin) {
        return SLIME_ALLOC_INVALID_ARG;
    }
    uint32_t *slot_pin = 0;
    if (pool->slot_size == 0) {
        if (slot != slime_zst_ptr(pool->slot_align) || pool->live_count == 0) {
            return SLIME_ALLOC_INVALID_ARG;
        }
    } else {
        size_t idx = 0;
        if (!slime_pool_slot_index(pool, slot, &idx)) {
            return SLIME_ALLOC_INVALID_ARG;
        }
        uint8_t mask = (uint8_t)(1u << (idx % 8u));
        if ((pool->used_bits[idx / 8u] & mask) == 0) {
            return SLIME_ALLOC_INVALID_ARG;
        }
        slot_pin = &pool->slot_pins[idx];
    }
    pool->pin_count += 1;
    if (slot_pin) {
        *slot_pin += 1;
    }
    out_pin->ptr = slot;
    out_pin->len = pool->slot_size;
    out_pin->align = pool->slot_align;
    out_pin->owner_pins = &pool->pin_count;
    out_pin->slot_pins = slot_pin;
    out_pin->active = 1;
    return SLIME_ALLOC_OK;
}

SlimeAllocStatus slime_unpin(SlimePin *pin) {
    if (!pin || !pin->active || !pin->owner_pins || *pin->owner_pins == 0) {
        return SLIME_ALLOC_INVALID_ARG;
    }
    if (pin->slot_pins && *pin->slot_pins == 0) {
        return SLIME_ALLOC_INVALID_ARG;
    }
    *pin->owner_pins -= 1;
    if (pin->slot_pins) {
        *pin->slot_pins -= 1;
        pin->slot_pins = 0;
    }
    pin->ptr = 0;
    pin->len = 0;
    pin->owner_pins = 0;
    pin->active = 0;
    return SLIME_ALLOC_OK;
}
