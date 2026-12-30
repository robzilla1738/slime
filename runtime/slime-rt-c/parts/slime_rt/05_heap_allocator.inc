 * Store the original raw allocation pointer just before the aligned user
 * pointer so `slime_alloc` works identically with any alignment > alignof(max_align_t)
 * without platform-specific `aligned_alloc` size-multiple restrictions.
 */
static void *slime_heap_try_alloc_raw(size_t size, size_t align) {
    if (align != 0 && !slime_is_pow2(align)) {
        return 0;
    }
    if (size == 0) {
        return slime_zst_ptr(align == 0 ? 1 : align);
    }
    size_t eff_align = (align < sizeof(void *)) ? sizeof(void *) : align;
    size_t overhead = eff_align + sizeof(void *);
    if (size > (size_t)-1 - overhead) {
        return 0;
    }
    uint8_t *raw = (uint8_t *)malloc(size + overhead);
    if (!raw) {
        return 0;
    }
    size_t base_addr = (size_t)raw + sizeof(void *);
    size_t aligned_addr = slime_align_up(base_addr, eff_align);
    uint8_t *user = (uint8_t *)aligned_addr;
    void **slot = (void **)(user - sizeof(void *));
    *slot = raw;
    return user;
}

static void slime_heap_free_raw(void *ptr, size_t size) {
    if (!ptr || size == 0) {
        return;
    }
    void **slot = (void **)((uint8_t *)ptr - sizeof(void *));
    free(*slot);
}

void *slime_try_alloc(size_t size, size_t align) {
    if (align != 0 && !slime_is_pow2(align)) {
        return 0;
    }
    if (size == 0) {
        return slime_zst_ptr(align == 0 ? 1 : align);
    }
    void *user = slime_heap_try_alloc_raw(size, align);
    if (!user) {
        return 0;
    }
    g_alloc_count += 1;
    g_live_bytes += (uint64_t)size;
    return user;
}

void *slime_alloc(size_t size, size_t align) {
    if (align != 0 && !slime_is_pow2(align)) {
        slime_trap(SLIME_TRAP_ALIGNMENT);
    }
    if (size == 0) {
        return 0;
    }
    void *user = slime_try_alloc(size, align);
    if (!user) {
        slime_trap(SLIME_TRAP_OOM);
    }
    return user;
}

void *slime_try_realloc(void *ptr, size_t old_size, size_t new_size, size_t align) {
    if (align != 0 && !slime_is_pow2(align)) {
        return 0;
    }
    size_t eff_align = (align == 0) ? 1 : align;
    if (old_size == 0 && new_size == 0) {
        return slime_zst_ptr(eff_align);
    }
    if (!ptr || old_size == 0) {
        return slime_try_alloc(new_size, align);
    }
    if (new_size == 0) {
        slime_free(ptr, old_size);
        return slime_zst_ptr(eff_align);
    }
    void *next = slime_try_alloc(new_size, align);
    if (!next) {
        return 0;
    }
    size_t copy_len = old_size < new_size ? old_size : new_size;
    memcpy(next, ptr, copy_len);
    slime_free(ptr, old_size);
    return next;
}

void *slime_realloc(void *ptr, size_t old_size, size_t new_size, size_t align) {
    if (align != 0 && !slime_is_pow2(align)) {
        slime_trap(SLIME_TRAP_ALIGNMENT);
    }
    if (!ptr) {
        return slime_alloc(new_size, align);
    }
    if (new_size == 0) {
        slime_free(ptr, old_size);
        return 0;
    }
    void *next = slime_try_realloc(ptr, old_size, new_size, align);
    if (!next) {
        slime_trap(SLIME_TRAP_OOM);
    }
    return next;
}

void slime_free(void *ptr, size_t size) {
    if (!ptr || size == 0) {
        return;
    }
    slime_heap_free_raw(ptr, size);
    if (g_live_bytes >= (uint64_t)size) {
        g_live_bytes -= (uint64_t)size;
    } else {
        g_live_bytes = 0;
    }
}

#else /* SLIME_FREESTANDING */

void *slime_try_alloc(size_t size, size_t align) {
    if (align != 0 && !slime_is_pow2(align)) {
        return 0;
    }
    if (size == 0) {
        return slime_zst_ptr(align == 0 ? 1 : align);
    }
    return 0;
}

void *slime_alloc(size_t size, size_t align) {
    (void)size;
    (void)align;
    slime_trap(SLIME_TRAP_OOM);
}

void *slime_try_realloc(void *ptr, size_t old_size, size_t new_size, size_t align) {
    if (align != 0 && !slime_is_pow2(align)) {
        return 0;
    }
    if (old_size == 0 && new_size == 0) {
        return slime_zst_ptr(align == 0 ? 1 : align);
    }
    (void)ptr;
    return 0;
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
