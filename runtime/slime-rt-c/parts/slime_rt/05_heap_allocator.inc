 * Store the original raw allocation pointer just before the aligned user
 * pointer so `slime_alloc` works identically with any alignment > alignof(max_align_t)
 * without platform-specific `aligned_alloc` size-multiple restrictions.
 */
void *slime_alloc(size_t size, size_t align) {
    if (align != 0 && !slime_is_pow2(align)) {
        slime_trap(SLIME_TRAP_ALIGNMENT);
    }
    size_t eff_align = (align < sizeof(void *)) ? sizeof(void *) : align;
    if (size == 0) {
        return 0;
    }
    size_t overhead = eff_align + sizeof(void *);
    if (size > (size_t)-1 - overhead) {
        slime_trap(SLIME_TRAP_OOM);
    }
    uint8_t *raw = (uint8_t *)malloc(size + overhead);
    if (!raw) {
        slime_trap(SLIME_TRAP_OOM);
    }
    size_t base_addr = (size_t)raw + sizeof(void *);
    size_t aligned_addr = slime_align_up(base_addr, eff_align);
    uint8_t *user = (uint8_t *)aligned_addr;
    void **slot = (void **)(user - sizeof(void *));
    *slot = raw;

    g_alloc_count += 1;
    g_live_bytes += (uint64_t)size;
    return user;
}

void *slime_realloc(void *ptr, size_t old_size, size_t new_size, size_t align) {
    if (!ptr) {
        return slime_alloc(new_size, align);
    }
    if (new_size == 0) {
        slime_free(ptr, old_size);
        return 0;
    }
    void *next = slime_alloc(new_size, align);
    size_t copy_len = old_size < new_size ? old_size : new_size;
    if (copy_len > 0) {
        memcpy(next, ptr, copy_len);
    }
    slime_free(ptr, old_size);
    return next;
}

void slime_free(void *ptr, size_t size) {
    if (!ptr) {
        return;
    }
    void **slot = (void **)((uint8_t *)ptr - sizeof(void *));
    void *raw = *slot;
    free(raw);
    if (g_live_bytes >= (uint64_t)size) {
        g_live_bytes -= (uint64_t)size;
    } else {
        g_live_bytes = 0;
    }
}

#else /* SLIME_FREESTANDING */

void *slime_alloc(size_t size, size_t align) {
    (void)size;
    (void)align;
    slime_trap(SLIME_TRAP_OOM);
}

void *slime_realloc(void *ptr, size_t old_size, size_t new_size, size_t align) {
    (void)ptr;
    (void)old_size;
    (void)new_size;
    (void)align;
    slime_trap(SLIME_TRAP_OOM);
}

void slime_free(void *ptr, size_t size) {
    (void)ptr;
    (void)size;
}

#endif /* SLIME_FREESTANDING */

uint64_t slime_alloc_count(void) {
    return g_alloc_count;
}

uint64_t slime_live_bytes(void) {
    return g_live_bytes;
}

void slime_reset_alloc_stats(void) {
    g_alloc_count = 0;
    g_live_bytes = 0;
}
