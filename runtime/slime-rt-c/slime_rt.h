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

/* Explicit fallible allocation status codes (no trap / no global state). */
typedef enum SlimeAllocStatus {
    SLIME_ALLOC_OK            = 0,
    SLIME_ALLOC_OOM           = 1,
    SLIME_ALLOC_INVALID_ARG   = 2,
    SLIME_ALLOC_INVALID_ALIGN = 3,
    SLIME_ALLOC_OVERFLOW      = 4,
    SLIME_ALLOC_PINNED        = 5,
    SLIME_ALLOC_DOUBLE_FREE   = 6
} SlimeAllocStatus;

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

/* Host-supplied memory resource interface (zero process-global dependency). */
typedef struct SlimeMemResourceVtable {
    void *(*alloc)(void *ctx, size_t size, size_t align);
    void *(*realloc)(void *ctx, void *ptr, size_t old_size, size_t new_size, size_t align);
    void  (*dealloc)(void *ctx, void *ptr, size_t size, size_t align);
} SlimeMemResourceVtable;

typedef struct SlimeMemResource {
    void *ctx;
    const SlimeMemResourceVtable *vtable;
} SlimeMemResource;

/* Caller-backed fixed-buffer bump allocator (zero heap, zero globals).
 * Tracks and reclaims only the top allocation (`last_ptr`); non-top deallocs
 * are no-ops until `slime_fixed_reset`. */
typedef struct SlimeFixedBuffer {
    uint8_t *base;
    size_t   cap;
    size_t   offset;
    size_t   high_water;
    size_t   live_allocs;
    void    *last_ptr;
    size_t   last_prev_offset;
} SlimeFixedBuffer;

/* Counting + fault-injecting wrapper around any SlimeMemResource (zero globals). */
typedef struct SlimeCountingAlloc {
    SlimeMemResource inner;
    uint64_t alloc_calls;
    uint64_t realloc_calls;
    uint64_t free_calls;
    uint64_t live_allocs;
    uint64_t live_bytes;
    uint64_t peak_bytes;
    uint64_t failed_calls;
    uint64_t fail_on_call; /* 0 = disabled; k >= 1 fails the k-th backing op. */
    uint64_t op_seq;
} SlimeCountingAlloc;

/* Scoped arena block & destructor node (internal intrusive layout). */
typedef struct SlimeArenaBlock {
    struct SlimeArenaBlock *prev;
    uint8_t *alloc_ptr;
    size_t   alloc_size;
    size_t   alloc_align;
    uint8_t *data;
    size_t   cap;
    size_t   used;
} SlimeArenaBlock;

typedef void (*SlimeDropFn)(void *ctx);

typedef struct SlimeArenaDtor {
    struct SlimeArenaDtor *prev;
    SlimeDropFn fn;
    void *ctx;
} SlimeArenaDtor;

typedef struct SlimeArenaScope {
    SlimeArenaBlock *block;
    size_t           used;
    SlimeArenaDtor  *dtor_head;
    uint32_t         pin_floor;
} SlimeArenaScope;

typedef struct SlimeArena {
    SlimeMemResource backing;
    SlimeArenaBlock *current;
    SlimeArenaBlock  fixed_block;
    SlimeArenaDtor  *dtor_head;
    size_t           default_block_size;
    size_t           high_water;
    uint32_t         pin_count;
    int              is_fixed;
} SlimeArena;

/* Fixed-size aligned slot pool (O(1) alloc/free, ZST-safe, zero globals). */
typedef struct SlimePool {
    SlimeMemResource backing;
    uint8_t  *slab;
    uint8_t  *used_bits;
    uint32_t *slot_pins;
    size_t   *free_stack;
    size_t    slab_alloc_size;
    size_t    slab_alloc_align;
    size_t    meta_alloc_size;
    size_t    meta_alloc_align;
    size_t    slot_size;
    size_t    slot_align;
    size_t    stride;
    size_t    slot_count;
    size_t    free_top;
    size_t    live_count;
    size_t    high_water;
    uint32_t  pin_count;
    int       owns_memory;
} SlimePool;

/* Fallible growable buffer parameterized by SlimeMemResource. */
typedef struct SlimeGrowBuf {
    SlimeMemResource res;
    uint8_t *data;
    size_t   len;
    size_t   cap;
    size_t   elem_size;
    size_t   elem_align;
    uint32_t pin_count;
} SlimeGrowBuf;

/* Explicit pin guard for external consumers (DMA, C FFI, GPU uploads). */
typedef struct SlimePin {
    void     *ptr;
    size_t    len;
    size_t    align;
    uint32_t *owner_pins;
    uint32_t *slot_pins;
    uint32_t  active;
} SlimePin;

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
void    *slime_try_alloc(size_t size, size_t align);
void    *slime_realloc(void *ptr, size_t old_size, size_t new_size, size_t align);
void    *slime_try_realloc(void *ptr, size_t old_size, size_t new_size, size_t align);
void     slime_free(void *ptr, size_t size);
uint64_t slime_alloc_count(void);
uint64_t slime_live_bytes(void);
void     slime_reset_alloc_stats(void);

/* Explicit memory resource parameters (zero process-global dependency). */
#ifndef SLIME_FREESTANDING
SlimeMemResource slime_default_allocator(void);
#endif
void *slime_res_alloc(const SlimeMemResource *res, size_t size, size_t align, SlimeAllocStatus *out_status);
void *slime_res_realloc(const SlimeMemResource *res, void *ptr, size_t old_size, size_t new_size, size_t align, SlimeAllocStatus *out_status);
void  slime_res_free(const SlimeMemResource *res, void *ptr, size_t size, size_t align);

void             slime_fixed_init(SlimeFixedBuffer *fb, void *backing, size_t cap);
SlimeMemResource slime_fixed_resource(SlimeFixedBuffer *fb);
void             slime_fixed_reset(SlimeFixedBuffer *fb);

void             slime_counting_init(SlimeCountingAlloc *ca, SlimeMemResource inner);
void             slime_counting_set_fail_on(SlimeCountingAlloc *ca, uint64_t call_index);
SlimeMemResource slime_counting_resource(SlimeCountingAlloc *ca);

/* Scoped arena with LIFO destructors and pin protection. */
SlimeAllocStatus slime_arena_init(SlimeArena *arena, SlimeMemResource backing, size_t default_block_size);
SlimeAllocStatus slime_arena_init_fixed(SlimeArena *arena, void *backing, size_t cap);
void            *slime_arena_alloc(SlimeArena *arena, size_t size, size_t align, SlimeAllocStatus *out_status);
SlimeAllocStatus slime_arena_defer(SlimeArena *arena, SlimeDropFn fn, void *ctx);
SlimeArenaScope  slime_arena_scope_enter(SlimeArena *arena);
SlimeAllocStatus slime_arena_scope_leave(SlimeArena *arena, SlimeArenaScope scope);
SlimeAllocStatus slime_arena_reset(SlimeArena *arena);
SlimeAllocStatus slime_arena_destroy(SlimeArena *arena);

/* Fixed-size aligned slot pool (O(1) alloc/free, ZST-safe). */
SlimeAllocStatus slime_pool_init(SlimePool *pool, SlimeMemResource backing, size_t slot_count, size_t slot_size, size_t slot_align);
SlimeAllocStatus slime_pool_init_fixed(SlimePool *pool, void *backing, size_t cap, size_t slot_count, size_t slot_size, size_t slot_align);
void            *slime_pool_alloc(SlimePool *pool, SlimeAllocStatus *out_status);
SlimeAllocStatus slime_pool_free(SlimePool *pool, void *ptr);
SlimeAllocStatus slime_pool_destroy(SlimePool *pool);

/* Fallible growable buffer (preserves prior values on failed growth). */
SlimeAllocStatus slime_buf_init(SlimeGrowBuf *buf, SlimeMemResource res, size_t elem_size, size_t elem_align);
SlimeAllocStatus slime_buf_try_reserve(SlimeGrowBuf *buf, size_t additional);
SlimeAllocStatus slime_buf_try_push(SlimeGrowBuf *buf, const void *elem);
SlimeAllocStatus slime_buf_drop(SlimeGrowBuf *buf);

/* Explicit pinning for external consumers. */
SlimeAllocStatus slime_pin_buf(SlimeGrowBuf *buf, SlimePin *out_pin);
SlimeAllocStatus slime_pin_arena(SlimeArena *arena, void *ptr, size_t len, size_t align, SlimePin *out_pin);
SlimeAllocStatus slime_pin_pool_slot(SlimePool *pool, void *slot, SlimePin *out_pin);
SlimeAllocStatus slime_unpin(SlimePin *pin);

#ifdef __cplusplus
}
#endif

#endif /* SLIME_RT_H */
