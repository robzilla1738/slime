/*
 * Minimal freestanding C / native runtime header for compiled Slime programs.
 *
 * Dual-mode:
 *   - Default (hosted): links cleanly with standard libc for deterministic
 *     diagnostics, exit codes, and tracked heap allocation.
 *   - Freestanding (`-DSLIME_FREESTANDING`): zero libc dependency; caller may
 *     override `slime_trap_handler` or link against `slime_rt.c`.
 */

#ifndef SLIME_RT_H
#define SLIME_RT_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Deterministic trap and exit codes (keep in sync with slime_host.mjs). */
typedef enum SlimeTrapCode {
    SLIME_TRAP_OK           = 0,
    SLIME_TRAP_OVERFLOW     = 1,
    SLIME_TRAP_DIV_ZERO     = 2,
    SLIME_TRAP_BOUNDS       = 3,
    SLIME_TRAP_GENERATION   = 4,
    SLIME_TRAP_PANIC        = 5,
    SLIME_TRAP_ASSERT       = 6,
    SLIME_TRAP_OOM          = 7,
    SLIME_TRAP_UNREACHABLE  = 8,
    SLIME_TRAP_EXCLUSIVITY  = 9,
    SLIME_TRAP_ALIGNMENT    = 10,
    SLIME_TRAP_WRONG_TABLE = 11,
    SLIME_TRAP_GENERATION_EXHAUSTED = 12,
    SLIME_TRAP_INVALID_ENUM_TAG = 13,
    SLIME_TRAP_MISSING_CAPABILITY = 14,
    SLIME_TRAP_INVALID_REFINEMENT = 15,
    SLIME_TRAP_ALLOCATION_IN_NO_ALLOC = 16,
    SLIME_TRAP_WORLD_CONSTRAINT = 17
} SlimeTrapCode;

/* Core Slime C-ABI value types. */
typedef struct SlimeId {
    uint32_t index;
    uint32_t generation;
} SlimeId;

typedef struct SlimeSlice {
    void  *ptr;
    size_t len;
} SlimeSlice;

typedef struct SlimeVec2 {
    float x;
    float y;
} SlimeVec2;

typedef struct SlimeVec3 {
    float x;
    float y;
    float z;
} SlimeVec3;

typedef struct SlimeVec4 {
    float x;
    float y;
    float z;
    float w;
} SlimeVec4;

typedef struct SlimeMat4 {
    float cols[16]; /* Column-major layout matching WGSL / Naga std140/std430. */
} SlimeMat4;

/* Deterministic bump/arena allocator (usable in @no_alloc and freestanding mode). */
typedef struct SlimeBump {
    uint8_t *base;
    size_t   cap;
    size_t   offset;
    size_t   high_water;
} SlimeBump;

/* Optional custom trap callback for freestanding hosts / embedders. */
typedef void (*SlimeTrapFn)(int32_t code, const char *msg, const char *file, uint32_t line);

#if defined(__GNUC__) || defined(__clang__)
#define SLIME_NORETURN __attribute__((noreturn))
#else
#define SLIME_NORETURN
#endif

/* Trap / panic / assertion entrypoints. */
const char *slime_trap_name(int32_t code);
void slime_set_trap_handler(SlimeTrapFn fn);
void slime_set_trap_table_json(const char *json);
int  slime_load_trap_table(const char *path);
uint32_t slime_frame_push(uint32_t func_id);
void     slime_frame_set_site(uint32_t depth, uint32_t site_id);
void     slime_frame_restore(uint32_t depth);
void     slime_set_trap_site_id(uint32_t site_id);
SLIME_NORETURN void slime_trap_site(int32_t code, uint32_t site_id, uint64_t val0, uint64_t val1);
SLIME_NORETURN void slime_trap(int32_t code);
SLIME_NORETURN void slime_panic(int32_t code, const char *msg, const char *file, uint32_t line);
void slime_assert(int32_t cond, const char *msg, const char *file, uint32_t line);

/* Bump allocator (zero libc required). */
void   slime_bump_init(SlimeBump *bump, void *backing, size_t cap);
void  *slime_bump_alloc(SlimeBump *bump, size_t size, size_t align);
void   slime_bump_reset(SlimeBump *bump, size_t mark);
size_t slime_bump_used(const SlimeBump *bump);
size_t slime_bump_high_water(const SlimeBump *bump);

/* Tracked heap allocator shim (returns NULL or traps on OOM in freestanding mode). */
void    *slime_alloc(size_t size, size_t align);
void    *slime_realloc(void *ptr, size_t old_size, size_t new_size, size_t align);
void     slime_free(void *ptr, size_t size);
uint64_t slime_alloc_count(void);
uint64_t slime_live_bytes(void);
void     slime_reset_alloc_stats(void);

#ifdef __cplusplus
}
#endif

#endif /* SLIME_RT_H */
