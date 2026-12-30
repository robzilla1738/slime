
static void *slime_zst_ptr(size_t eff_align) {
    return (void *)(uintptr_t)eff_align;
}

void slime_bump_init(SlimeBump *bump, void *backing, size_t cap) {
    if (!bump) {
        slime_trap(SLIME_TRAP_PANIC);
    }
    bump->base = (uint8_t *)backing;
    bump->cap = cap;
    bump->offset = 0;
    bump->high_water = 0;
}

void *slime_bump_alloc(SlimeBump *bump, size_t size, size_t align) {
    if (!bump) {
        slime_trap(SLIME_TRAP_PANIC);
    }
    size_t eff_align = (align == 0) ? 1 : align;
    if (!slime_is_pow2(eff_align)) {
        slime_trap(SLIME_TRAP_ALIGNMENT);
    }
    if (size == 0) {
        return slime_zst_ptr(eff_align);
    }
    if (!bump->base) {
        slime_trap(SLIME_TRAP_PANIC);
    }
    size_t addr = (size_t)bump->base + bump->offset;
    size_t aligned_addr = slime_align_up(addr, eff_align);
    if (aligned_addr == 0 && addr != 0) {
        slime_trap(SLIME_TRAP_OOM);
    }
    size_t pad = aligned_addr - addr;
    if (pad > bump->cap - bump->offset) {
        return 0;
    }
    size_t start = bump->offset + pad;
    if (size > bump->cap - start) {
        return 0;
    }
    bump->offset = start + size;
    if (bump->offset > bump->high_water) {
        bump->high_water = bump->offset;
    }
    return bump->base + start;
}

void slime_bump_reset(SlimeBump *bump, size_t mark) {
    if (!bump || mark > bump->offset || mark > bump->cap) {
        slime_trap(SLIME_TRAP_BOUNDS);
    }
    bump->offset = mark;
}

size_t slime_bump_used(const SlimeBump *bump) {
    return bump ? bump->offset : 0;
}

size_t slime_bump_high_water(const SlimeBump *bump) {
    return bump ? bump->high_water : 0;
}

#ifndef SLIME_FREESTANDING

/*
