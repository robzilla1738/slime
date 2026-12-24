/*
 * Minimal freestanding C / native runtime implementation for Slime.
 * Compiles cleanly with `-Wall -Wextra -Werror -pedantic -std=c11` in both
 * hosted mode and `-DSLIME_FREESTANDING -ffreestanding` mode.
 */

#include "slime_rt.h"

#ifndef SLIME_FREESTANDING
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#endif

static SlimeTrapFn g_trap_handler = 0;
static uint64_t g_alloc_count = 0;
static uint64_t g_live_bytes = 0;

static size_t slime_align_up(size_t value, size_t align) {
    if (align <= 1) {
        return value;
    }
    size_t mask = align - 1;
    if (value > (size_t)-1 - mask) {
        return 0; /* Signal overflow cleanly to caller. */
    }
    return (value + mask) & ~mask;
}

static int slime_is_pow2(size_t x) {
    return x != 0 && (x & (x - 1)) == 0;
}

const char *slime_trap_name(int32_t code) {
    switch (code) {
        case SLIME_TRAP_OK:          return "OK";
        case SLIME_TRAP_OVERFLOW:    return "OVERFLOW";
        case SLIME_TRAP_DIV_ZERO:    return "DIV_ZERO";
        case SLIME_TRAP_BOUNDS:      return "BOUNDS";
        case SLIME_TRAP_GENERATION:  return "GENERATION";
        case SLIME_TRAP_PANIC:       return "PANIC";
        case SLIME_TRAP_ASSERT:      return "ASSERT";
        case SLIME_TRAP_OOM:         return "OOM";
        case SLIME_TRAP_UNREACHABLE: return "UNREACHABLE";
        case SLIME_TRAP_EXCLUSIVITY: return "EXCLUSIVITY";
        case SLIME_TRAP_ALIGNMENT:   return "ALIGNMENT";
        case SLIME_TRAP_WRONG_TABLE: return "WRONG_TABLE";
        case SLIME_TRAP_GENERATION_EXHAUSTED: return "GENERATION_EXHAUSTED";
        case SLIME_TRAP_INVALID_ENUM_TAG: return "INVALID_ENUM_TAG";
        case SLIME_TRAP_MISSING_CAPABILITY: return "MISSING_CAPABILITY";
        case SLIME_TRAP_INVALID_REFINEMENT: return "INVALID_REFINEMENT";
        case SLIME_TRAP_ALLOCATION_IN_NO_ALLOC: return "ALLOCATION_IN_NO_ALLOC";
        case SLIME_TRAP_WORLD_CONSTRAINT: return "WORLD_CONSTRAINT";
        default:                     return "UNKNOWN";
    }
}

void slime_set_trap_handler(SlimeTrapFn fn) {
    g_trap_handler = fn;
}

SLIME_NORETURN void slime_panic(int32_t code, const char *msg, const char *file, uint32_t line) {
    int32_t exit_code = (code > 0 && code < 126) ? code : SLIME_TRAP_PANIC;
    if (g_trap_handler) {
        g_trap_handler(exit_code, msg, file, line);
    }
#ifndef SLIME_FREESTANDING
    fprintf(stderr, "slime trap [%d] %s", (int)exit_code, slime_trap_name(exit_code));
    if (msg && msg[0] != '\0') {
        fprintf(stderr, ": %s", msg);
    }
    if (file && file[0] != '\0') {
        fprintf(stderr, " (%s:%u)", file, (unsigned)line);
    }
    fputc('\n', stderr);
    fflush(stderr);
    exit((int)exit_code);
#else
    (void)exit_code;
#if defined(__GNUC__) || defined(__clang__)
    __builtin_trap();
#else
    for (;;) {}
#endif
#endif
}

SLIME_NORETURN void slime_trap(int32_t code) {
    slime_panic(code, 0, 0, 0);
}

void slime_assert(int32_t cond, const char *msg, const char *file, uint32_t line) {
    if (!cond) {
        slime_panic(SLIME_TRAP_ASSERT, msg ? msg : "assertion failed", file, line);
    }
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
    if (!bump || !bump->base) {
        slime_trap(SLIME_TRAP_PANIC);
    }
    size_t eff_align = (align == 0) ? 1 : align;
    if (!slime_is_pow2(eff_align)) {
        slime_trap(SLIME_TRAP_ALIGNMENT);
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
    if (!bump || mark > bump->cap) {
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
