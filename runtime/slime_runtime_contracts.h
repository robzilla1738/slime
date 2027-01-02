/* Slime C runtime contract header.
 *
 * One shared, machine-readable contract for every exported runtime function:
 * pointer ownership, error meaning and thread rule.  This file is validated by
 * runtime/contracts/check_contracts.py against every runtime translation unit
 * and is the sole source for runtime/slime-rt-bindings/src/lib.slime.
 *
 * Contract conventions:
 *   ownership:
 *     value               scalar/handle/enum passed or returned by value
 *     borrowed_in         caller-owned read-only pointer valid for the call
 *     borrowed_out        caller-owned storage written during the call
 *     borrowed_mut        caller-owned mutable storage/buffer for the call
 *     borrowed_opaque     caller-owned opaque object borrowed for the call
 *     borrowed_static     process/static storage valid for process lifetime
 *     borrowed_callee     object-owned storage valid until mutation/destroy
 *     owned_ret           callee-allocated object returned; caller releases it
 *     owned_out_transfer  callee writes an owned object/handle through out pointer
 *     callback            function pointer; retained/borrowed scope stated inline
 *   errors:
 *     SLIME_TRAP_*        deterministic trap codes in slime_rt.h (exit 100+code)
 *     slime_io_err_t      SLIME_IO_OK=0; errors 1..17 and 255 in slime_io.h
 *     slime_db_err_t      SLIME_DB_OK=0; errors 1..18 and 255 in slime_store.h
 *     slime_http_v1_*     SLIME_HTTP_V1_OK=0; negative errors in slime_http_v1.h
 *     SLIME_TLS_*         0 success; negative SLIME_TLS_ERR_* in slime_tls.h
 *   threads:
 *     any_thread          safe from multiple threads subject to pointer ownership
 *     single_thread_*     caller must serialize/use one owner thread/object
 *     main_thread_only    UI/SDL/AppKit/accessibility owner thread only
 *     owning_task         only the owning task/fiber thread may call
 *
 * Include with SLIME_RT_EMIT_DECLARATIONS defined (after the public headers)
 * to emit the C prototypes for syntax checking.  Without it this header is
 * metadata only and compiles to nothing.
 */
#ifndef SLIME_RUNTIME_CONTRACTS_H
#define SLIME_RUNTIME_CONTRACTS_H

#define SLIME_RUNTIME_CONTRACT_VERSION 1u

#ifdef SLIME_RT_EMIT_DECLARATIONS
#define SLIME_RT_CONTRACT(service, ret, name, params, ownership, errors, threads) ret name params;
#else
#define SLIME_RT_CONTRACT(service, ret, name, params, ownership, errors, threads)
#endif

/* ===== service: slime-rt-c (57 exported functions) ===== */
SLIME_RT_CONTRACT(
    "slime-rt-c",
    void *,
    slime_alloc,
    (size_t size, size_t align),
    "return=owned_caller (release via slime_free)",
    "allocation failure or bad alignment traps SLIME_TRAP_OOM/ALIGNMENT (NULL only in freestanding/no-alloc mode as documented); never unwinds",
    "any thread (libc allocator is thread-safe); alloc stat counters are unsynchronized"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    uint64_t,
    slime_alloc_count,
    (void),
    "no pointer parameters or return; all values passed by value",
    "returns counter value only; no error path; never unwinds",
    "single-thread/process-global counter (not synchronized)"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    void *,
    slime_arena_alloc,
    (SlimeArena *arena, size_t size, size_t align, SlimeAllocStatus *out_status),
    "return=borrowed_callee (owned by arena until scope leave/reset/destroy); arena=borrowed_opaque (caller-owned SlimeArena borrowed for this call; callee does not free); out_status=borrowed_out (optional status written when non-NULL)",
    "returns NULL with SLIME_ALLOC_* status on invalid arg, bad align, overflow, or OOM; size==0 returns aligned non-NULL sentinel without allocating; never unwinds",
    "any thread per distinct SlimeArena; caller must serialize access to same arena"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    SlimeAllocStatus,
    slime_arena_defer,
    (SlimeArena *arena, SlimeDropFn fn, void *ctx),
    "arena=borrowed_opaque (caller-owned SlimeArena borrowed for this call; callee does not free); fn=callback (invoked once in LIFO order on scope leave/reset/destroy); ctx=borrowed_opaque_ctx (passed to fn; caller owns target lifetime)",
    "returns SLIME_ALLOC_OK or SLIME_ALLOC_INVALID_ARG/OOM/OVERFLOW; never unwinds",
    "any thread per distinct SlimeArena; caller must serialize access to same arena"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    SlimeAllocStatus,
    slime_arena_destroy,
    (SlimeArena *arena),
    "arena=borrowed_struct_released (runs remaining destructors and frees chained blocks via backing resource; caller owns struct storage)",
    "returns SLIME_ALLOC_PINNED without freeing if any pin is active, SLIME_ALLOC_INVALID_ARG on NULL, else SLIME_ALLOC_OK; never unwinds",
    "owner thread only; caller must serialize access to same arena"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    SlimeAllocStatus,
    slime_arena_init,
    (SlimeArena *arena, SlimeMemResource backing, size_t default_block_size),
    "arena=borrowed_out (caller-owned SlimeArena initialized in place)",
    "returns SLIME_ALLOC_OK or SLIME_ALLOC_INVALID_ARG; lazy block allocation; never unwinds",
    "any thread per distinct SlimeArena; zero process-global state"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    SlimeAllocStatus,
    slime_arena_init_fixed,
    (SlimeArena *arena, void *backing, size_t cap),
    "arena=borrowed_out (caller-owned SlimeArena initialized in place); backing=borrowed_mut (caller-owned buffer used for arena storage; caller frees)",
    "returns SLIME_ALLOC_OK or SLIME_ALLOC_INVALID_ARG; zero heap allocation; never unwinds",
    "any thread per distinct SlimeArena; zero process-global state"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    SlimeAllocStatus,
    slime_arena_reset,
    (SlimeArena *arena),
    "arena=borrowed_opaque (runs remaining destructors and resets arena storage for reuse)",
    "returns SLIME_ALLOC_PINNED without resetting if any pin is active, SLIME_ALLOC_INVALID_ARG on NULL, else SLIME_ALLOC_OK; never unwinds",
    "any thread per distinct SlimeArena; caller must serialize access to same arena"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    SlimeArenaScope,
    slime_arena_scope_enter,
    (SlimeArena *arena),
    "arena=borrowed_opaque (captures current block, offset, dtor head, and pin floor)",
    "no error return; returns empty scope on NULL arena; never unwinds",
    "any thread per distinct SlimeArena; caller must serialize access to same arena"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    SlimeAllocStatus,
    slime_arena_scope_leave,
    (SlimeArena *arena, SlimeArenaScope scope),
    "arena=borrowed_opaque (runs scope destructors LIFO and rewinds blocks)",
    "returns SLIME_ALLOC_PINNED without unwinding if a pin created in this scope is still active, SLIME_ALLOC_INVALID_ARG on NULL, else SLIME_ALLOC_OK; never unwinds",
    "any thread per distinct SlimeArena; caller must serialize access to same arena"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    SlimeAllocStatus,
    slime_buf_drop,
    (SlimeGrowBuf *buf),
    "buf=borrowed_struct_released (frees backing buffer via stored SlimeMemResource; caller owns struct storage)",
    "returns SLIME_ALLOC_PINNED without freeing if pinned, SLIME_ALLOC_INVALID_ARG on NULL, else SLIME_ALLOC_OK; never unwinds",
    "any thread per distinct SlimeGrowBuf; caller must serialize access"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    SlimeAllocStatus,
    slime_buf_init,
    (SlimeGrowBuf *buf, SlimeMemResource res, size_t elem_size, size_t elem_align),
    "buf=borrowed_out (caller-owned SlimeGrowBuf initialized in place)",
    "returns SLIME_ALLOC_OK or SLIME_ALLOC_INVALID_ARG/INVALID_ALIGN; zero allocation on init; never unwinds",
    "any thread per distinct SlimeGrowBuf; zero process-global state"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    SlimeAllocStatus,
    slime_buf_try_push,
    (SlimeGrowBuf *buf, const void *elem),
    "buf=borrowed_opaque (caller-owned SlimeGrowBuf borrowed for this call); elem=borrowed_bytes_in (elem_size bytes copied on success; unused when elem_size==0)",
    "returns SLIME_ALLOC_OK on append, or SLIME_ALLOC_OOM/OVERFLOW/PINNED/INVALID_ARG preserving prior elements and len; never unwinds",
    "any thread per distinct SlimeGrowBuf; caller must serialize access"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    SlimeAllocStatus,
    slime_buf_try_reserve,
    (SlimeGrowBuf *buf, size_t additional),
    "buf=borrowed_opaque (caller-owned SlimeGrowBuf borrowed for this call)",
    "returns SLIME_ALLOC_OK on success (zero allocations for elem_size==0), or SLIME_ALLOC_OOM/OVERFLOW/PINNED/INVALID_ARG preserving prior data, len, and cap; never unwinds",
    "any thread per distinct SlimeGrowBuf; caller must serialize access"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    void,
    slime_counting_init,
    (SlimeCountingAlloc *ca, SlimeMemResource inner),
    "ca=borrowed_out (caller-owned SlimeCountingAlloc initialized in place)",
    "no error return; NULL pointer ignored; zero process-global state; never unwinds",
    "any thread per distinct SlimeCountingAlloc; caller must serialize access"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    SlimeMemResource,
    slime_counting_resource,
    (SlimeCountingAlloc *ca),
    "ca=borrowed_opaque_ctx (returned resource stores pointer to ca; caller keeps ca alive)",
    "no error return; returns resource handle; never unwinds",
    "any thread per distinct SlimeCountingAlloc; caller must serialize access"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    void,
    slime_counting_set_fail_on,
    (SlimeCountingAlloc *ca, uint64_t call_index),
    "ca=borrowed_opaque (sets 1-based fault-injection index, or 0 to disable)",
    "no error return; NULL pointer ignored; never unwinds",
    "any thread per distinct SlimeCountingAlloc; caller must serialize access"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    SlimeMemResource,
    slime_default_allocator,
    (void),
    "no pointer parameters or return; all values passed by value",
    "no error return; hosted mode only; stateless malloc/free wrapper; never unwinds",
    "any thread (libc allocator is thread-safe); zero process-global counters"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    void,
    slime_fixed_init,
    (SlimeFixedBuffer *fb, void *backing, size_t cap),
    "fb=borrowed_out (caller-owned SlimeFixedBuffer initialized in place); backing=borrowed_mut (caller-owned writable storage; caller frees)",
    "no error return; NULL fb ignored; zero heap allocation; never unwinds",
    "any thread per distinct SlimeFixedBuffer; caller must serialize access"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    void,
    slime_fixed_reset,
    (SlimeFixedBuffer *fb),
    "fb=borrowed_opaque (resets offset and live allocation count)",
    "no error return; NULL fb ignored; never unwinds",
    "any thread per distinct SlimeFixedBuffer; caller must serialize access"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    SlimeMemResource,
    slime_fixed_resource,
    (SlimeFixedBuffer *fb),
    "fb=borrowed_opaque_ctx (returned resource stores pointer to fb; caller keeps fb alive)",
    "no error return; returns resource handle; never unwinds",
    "any thread per distinct SlimeFixedBuffer; caller must serialize access"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    SlimeAllocStatus,
    slime_pin_arena,
    (SlimeArena *arena, void *ptr, size_t len, size_t align, SlimePin *out_pin),
    "arena=borrowed_opaque (increments arena pin_count); ptr=borrowed_in (address verified for alignment when len>0); out_pin=borrowed_out (caller must release once via slime_unpin)",
    "returns SLIME_ALLOC_OK or SLIME_ALLOC_INVALID_ARG/INVALID_ALIGN; never unwinds",
    "any thread per distinct SlimeArena; caller must serialize access"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    SlimeAllocStatus,
    slime_pin_buf,
    (SlimeGrowBuf *buf, SlimePin *out_pin),
    "buf=borrowed_opaque (increments buf pin_count preventing moving growth/drop); out_pin=borrowed_out (caller must release once via slime_unpin)",
    "returns SLIME_ALLOC_OK or SLIME_ALLOC_INVALID_ARG; never unwinds",
    "any thread per distinct SlimeGrowBuf; caller must serialize access"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    SlimeAllocStatus,
    slime_pin_pool_slot,
    (SlimePool *pool, void *slot, SlimePin *out_pin),
    "pool=borrowed_opaque (increments pool pin_count preventing pool destroy); slot=borrowed_in (must be live pool slot); out_pin=borrowed_out (caller must release once via slime_unpin)",
    "returns SLIME_ALLOC_OK or SLIME_ALLOC_INVALID_ARG; never unwinds",
    "any thread per distinct SlimePool; caller must serialize access"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    void *,
    slime_pool_alloc,
    (SlimePool *pool, SlimeAllocStatus *out_status),
    "return=borrowed_callee (owned by pool until slime_pool_free or slime_pool_destroy); pool=borrowed_opaque (caller-owned SlimePool); out_status=borrowed_out (optional status written when non-NULL)",
    "returns NULL with SLIME_ALLOC_OOM/INVALID_ARG when full or invalid; slot_size==0 returns aligned non-NULL sentinel; never unwinds",
    "any thread per distinct SlimePool; caller must serialize access"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    SlimeAllocStatus,
    slime_pool_destroy,
    (SlimePool *pool),
    "pool=borrowed_struct_released (frees pool storage via backing resource when owned; caller owns struct storage)",
    "returns SLIME_ALLOC_PINNED without freeing if any pin is active, SLIME_ALLOC_INVALID_ARG on NULL, else SLIME_ALLOC_OK; never unwinds",
    "owner thread only; caller must serialize access"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    SlimeAllocStatus,
    slime_pool_free,
    (SlimePool *pool, void *ptr),
    "pool=borrowed_opaque (returns slot to freelist); ptr=consumed_in (must be live slot from pool)",
    "returns SLIME_ALLOC_OK, SLIME_ALLOC_INVALID_ARG, or SLIME_ALLOC_DOUBLE_FREE; never unwinds",
    "any thread per distinct SlimePool; caller must serialize access"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    SlimeAllocStatus,
    slime_pool_init,
    (SlimePool *pool, SlimeMemResource backing, size_t slot_count, size_t slot_size, size_t slot_align),
    "pool=borrowed_out (caller-owned SlimePool initialized in place)",
    "returns SLIME_ALLOC_OK or SLIME_ALLOC_INVALID_ARG/INVALID_ALIGN/OVERFLOW/OOM (rolls back partial slab alloc on metadata OOM); slot_size==0 allocates nothing; never unwinds",
    "any thread per distinct SlimePool; zero process-global state"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    SlimeAllocStatus,
    slime_pool_init_fixed,
    (SlimePool *pool, void *backing, size_t cap, size_t slot_count, size_t slot_size, size_t slot_align),
    "pool=borrowed_out (caller-owned SlimePool initialized in place); backing=borrowed_mut (caller-owned storage; caller frees)",
    "returns SLIME_ALLOC_OK or SLIME_ALLOC_INVALID_ARG/INVALID_ALIGN/OVERFLOW/OOM; zero heap allocation; slot_size==0 touches no backing bytes; never unwinds",
    "any thread per distinct SlimePool; zero process-global state"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    void *,
    slime_res_alloc,
    (const SlimeMemResource *res, size_t size, size_t align, SlimeAllocStatus *out_status),
    "return=owned_caller (release via slime_res_free with same res/size/align); res=borrowed_in (read-only memory resource handle); out_status=borrowed_out (optional status written when non-NULL)",
    "returns NULL with SLIME_ALLOC_* status on invalid arg, bad align, or OOM; size==0 returns aligned non-NULL sentinel with zero backing calls; never unwinds",
    "any thread if res->vtable is thread-safe; zero process-global state"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    void,
    slime_res_free,
    (const SlimeMemResource *res, void *ptr, size_t size, size_t align),
    "res=borrowed_in (read-only memory resource handle); ptr=owned_consumed (callee releases; no-op for NULL or size==0)",
    "no error return; NULL ptr or size==0 no-op; never unwinds",
    "any thread if res->vtable is thread-safe; zero process-global state"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    void *,
    slime_res_realloc,
    (const SlimeMemResource *res, void *ptr, size_t old_size, size_t new_size, size_t align, SlimeAllocStatus *out_status),
    "return=owned_caller (release via slime_res_free); res=borrowed_in (read-only memory resource handle); ptr=borrowed_mut (preserved untouched on NULL return; consumed on non-NULL return); out_status=borrowed_out (optional status written when non-NULL)",
    "returns NULL with SLIME_ALLOC_* status on failure while preserving old ptr and bytes; zero-size transitions never pass sentinel to vtable; never unwinds",
    "any thread if res->vtable is thread-safe; zero process-global state"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    void *,
    slime_try_alloc,
    (size_t size, size_t align),
    "return=owned_caller (release via slime_free)",
    "returns NULL on bad align, overflow, OOM, or freestanding non-zero alloc; size==0 returns aligned non-NULL sentinel; never traps or unwinds",
    "any thread (libc allocator is thread-safe); alloc stat counters are unsynchronized"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    void *,
    slime_try_realloc,
    (void *ptr, size_t old_size, size_t new_size, size_t align),
    "return=owned_caller (release via slime_free); ptr=borrowed_mut (preserved untouched on NULL return; consumed on non-NULL return)",
    "returns NULL on bad align, overflow, OOM, or freestanding non-zero alloc while preserving old ptr and bytes; never traps or unwinds",
    "any thread (libc allocator is thread-safe); alloc stat counters are unsynchronized"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    SlimeAllocStatus,
    slime_unpin,
    (SlimePin *pin),
    "pin=borrowed_struct_released (decrements owner pin_count once and clears pin; double-unpin rejected)",
    "returns SLIME_ALLOC_OK on first unpin, SLIME_ALLOC_INVALID_ARG on NULL/already-unpinned; never unwinds",
    "any thread per distinct owner; caller must serialize access"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    void,
    slime_assert,
    (int32_t cond, const char *msg, const char *file, uint32_t line),
    "msg=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership); file=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership)",
    "if cond==0 traps with SLIME_TRAP_ASSERT (exit 100+6); otherwise returns; no error code",
    "any thread; traps on false; reads process-global handler"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    void *,
    slime_bump_alloc,
    (SlimeBump *bump, size_t size, size_t align),
    "return=owned_caller (release via slime_bump_reset/arena lifetime); bump=borrowed_opaque (caller-owned SlimeBump borrowed for this call; callee does not free)",
    "returns NULL on NULL/unaligned-state/OOM (after trapping SLIME_TRAP_ALIGNMENT for non-power-of-two align); never unwinds",
    "any thread per distinct SlimeBump; caller must not share one bump across threads"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    size_t,
    slime_bump_high_water,
    (const SlimeBump *bump),
    "bump=borrowed_in (read-only pointer to SlimeBump; caller retains ownership for the call)",
    "no error return; NULL bump returns/ignores safely and out-of-range reset mark is ignored; never unwinds",
    "any thread per distinct SlimeBump if no concurrent mutation"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    void,
    slime_bump_init,
    (SlimeBump *bump, void *backing, size_t cap),
    "bump=borrowed_opaque (caller-owned SlimeBump borrowed for this call; callee does not free); backing=borrowed_mut (caller-owned writable buffer/storage for this call; callee does not free)",
    "no error return; NULL bump returns/ignores safely and out-of-range reset mark is ignored; never unwinds",
    "any thread per distinct SlimeBump; caller must not share one bump across threads"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    void,
    slime_bump_reset,
    (SlimeBump *bump, size_t mark),
    "bump=borrowed_opaque (caller-owned SlimeBump borrowed for this call; callee does not free)",
    "no error return; NULL bump returns/ignores safely and out-of-range reset mark is ignored; never unwinds",
    "any thread per distinct SlimeBump; caller must serialize access to same bump"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    size_t,
    slime_bump_used,
    (const SlimeBump *bump),
    "bump=borrowed_in (read-only pointer to SlimeBump; caller retains ownership for the call)",
    "no error return; NULL bump returns/ignores safely and out-of-range reset mark is ignored; never unwinds",
    "any thread per distinct SlimeBump if no concurrent mutation"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    uint32_t,
    slime_frame_push,
    (uint32_t func_id),
    "no pointer parameters or return; all values passed by value",
    "returns new frame depth (capped at 512); no error code, never unwinds",
    "process-global frame stack (not thread-local): caller must serialize or use one thread"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    void,
    slime_frame_restore,
    (uint32_t depth),
    "no pointer parameters or return; all values passed by value",
    "no error return; void operation; invalid arguments are ignored or trap only where documented; never unwinds",
    "process-global frame stack (not thread-local): caller must serialize"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    void,
    slime_frame_set_site,
    (uint32_t depth, uint32_t site_id),
    "no pointer parameters or return; all values passed by value",
    "no error return; void operation; invalid arguments are ignored or trap only where documented; never unwinds",
    "process-global frame stack (not thread-local): caller must serialize"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    void,
    slime_free,
    (void *ptr, size_t size),
    "ptr=owned_consumed (callee frees/releases; caller must not use pointer after)",
    "no error return; NULL ptr no-op; never unwinds",
    "any thread (libc allocator is thread-safe); alloc stat counters are unsynchronized"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    uint64_t,
    slime_live_bytes,
    (void),
    "no pointer parameters or return; all values passed by value",
    "returns counter value only; no error path; never unwinds",
    "single-thread/process-global counter (not synchronized)"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    int,
    slime_load_trap_table,
    (const char *path),
    "path=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership)",
    "returns 1 when trap table JSON loaded, 0 on NULL/empty path, missing/malformed file or allocation failure; never unwinds",
    "process-global: call at startup or externally serialize; reads file into trap table"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    void,
    slime_panic,
    (int32_t code, const char *msg, const char *file, uint32_t line),
    "msg=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership); file=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership)",
    "noreturn; reports SLIME_TRAP_* code and exits process with 100+code (or invokes installed handler); no recovery",
    "any thread terminating trap; reads process-global handler"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    void *,
    slime_realloc,
    (void *ptr, size_t old_size, size_t new_size, size_t align),
    "return=owned_caller (release via slime_free); ptr=consumed_in (ownership transferred; old pointer invalid after call)",
    "allocation failure or bad alignment traps SLIME_TRAP_OOM/ALIGNMENT (NULL only in freestanding/no-alloc mode as documented); never unwinds",
    "any thread (libc allocator is thread-safe); alloc stat counters are unsynchronized"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    void,
    slime_reset_alloc_stats,
    (void),
    "no pointer parameters or return; all values passed by value",
    "no error return; resets counters; never unwinds",
    "process-global counters (not synchronized); call at startup or serialize"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    void,
    slime_set_trap_handler,
    (SlimeTrapFn fn),
    "no pointer parameters or return; all values passed by value",
    "no error return; void operation; invalid arguments are ignored or trap only where documented; never unwinds",
    "process-global: call at startup or externally serialize; handler read by trap paths"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    void,
    slime_set_trap_site_id,
    (uint32_t site_id),
    "no pointer parameters or return; all values passed by value",
    "no error return; void operation; invalid arguments are ignored or trap only where documented; never unwinds",
    "process-global: caller must serialize or use one thread"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    void,
    slime_set_trap_table_json,
    (const char *json),
    "json=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership)",
    "no error return; void operation; invalid arguments are ignored or trap only where documented; never unwinds",
    "process-global: call at startup or externally serialize; replaces trap table"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    void,
    slime_trap,
    (int32_t code),
    "no pointer parameters or return; all values passed by value",
    "noreturn; reports SLIME_TRAP_* code and exits process with 100+code (or invokes installed handler); no recovery",
    "any thread terminating trap; reads process-global handler"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    const char *,
    slime_trap_name,
    (int32_t code),
    "return=borrowed_static (valid for process lifetime; do not free)",
    "no error; unknown trap code returns process-static name string (never NULL)",
    "any thread; reads immutable trap-name table"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    void,
    slime_trap_site,
    (int32_t code, uint32_t site_id, uint64_t val0, uint64_t val1),
    "no pointer parameters or return; all values passed by value",
    "noreturn; reports SLIME_TRAP_* code and exits process with 100+code (or invokes installed handler); no recovery",
    "any thread terminating trap; reads process-global handler/frame state"
)
SLIME_RT_CONTRACT(
    "slime-rt-c",
    void,
    slime_rt_swap_frame_tls,
    (void **save_to, void **load_from),
    "save_to=borrowed_mut (nullable slot updated with heap-saved SlimeFrameSave or freed when depth==0); load_from=borrowed_mut (nullable slot restored into TLS frame stack; freed without saving when save_to==NULL)",
    "no error return; OOM leaves previous slot untouched; never unwinds",
    "any thread (swaps current thread TLS frame state with per-fiber storage)"
)


/* ===== service: slime-rt-tasks (69 exported functions) ===== */
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    bool,
    slime_chan_cancel_recv_waiter,
    (slime_chan_t *chan, slime_task_id_t task_id, void *out_item),
    "chan=borrowed_opaque (caller-owned channel/wait context borrowed for this call; callee does not free; channel operations lock internally); out_item=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns true on success/valid state, false on invalid argument, capacity/limit failure or unavailable state; no error code; never unwinds",
    "any thread (channel internal mutex); channel lifetime managed by caller"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    void,
    slime_chan_close,
    (slime_chan_t *chan, slime_task_id_t by_task),
    "chan=borrowed_opaque (caller-owned channel/wait context borrowed for this call; callee does not free; channel operations lock internally)",
    "no error return; invalid arguments are ignored or handled per header; never unwinds",
    "any thread (channel internal mutex); channel lifetime managed by caller"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    slime_chan_t *,
    slime_chan_create,
    (slime_task_pool_t *pool, size_t capacity, size_t elem_size, const char *label),
    "return=owned_caller (release via slime_chan_destroy); pool=borrowed_opaque (caller-owned slime_task_pool_t borrowed for this call; callee does not free); label=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership)",
    "returns NULL/0 on invalid args or allocation failure; spawn rejection returns 0 and leaves task_ctx with submitter (guarded spawn discards exactly once after admission); never unwinds",
    "any thread (channel internal mutex); channel lifetime managed by caller"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    slime_chan_t *,
    slime_chan_create_rendezvous,
    (slime_task_pool_t *pool, size_t elem_size, const char *label),
    "return=owned_caller (release via slime_chan_destroy); pool=borrowed_opaque (caller-owned slime_task_pool_t borrowed for this call; callee does not free); label=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership)",
    "returns NULL/0 on invalid args or allocation failure; spawn rejection returns 0 and leaves task_ctx with submitter (guarded spawn discards exactly once after admission); never unwinds",
    "any thread (channel internal mutex); channel lifetime managed by caller"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    void,
    slime_chan_destroy,
    (slime_chan_t *chan),
    "chan=owned_consumed (callee frees/releases; caller must not use pointer after)",
    "no error return; invalid arguments are ignored or handled per header; never unwinds",
    "any thread (channel internal mutex); channel lifetime managed by caller"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    size_t,
    slime_chan_expire_waiters,
    (slime_chan_t *chan, uint64_t now_ns),
    "chan=borrowed_opaque (caller-owned channel/wait context borrowed for this call; callee does not free; channel operations lock internally)",
    "returns count/value only (0 when empty/invalid); no error code; never unwinds",
    "any thread (channel internal mutex); channel lifetime managed by caller"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    void,
    slime_chan_get_stats,
    (slime_chan_t *chan, slime_chan_stats_t *out_stats),
    "chan=borrowed_opaque (caller-owned channel/wait context borrowed for this call; callee does not free; channel operations lock internally); out_stats=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "no error return; invalid arguments are ignored or handled per header; never unwinds",
    "any thread (channel internal mutex); channel lifetime managed by caller"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    int,
    slime_chan_poll_recv,
    (slime_chan_t *chan, slime_task_id_t task_id, void *out_item),
    "chan=borrowed_opaque (caller-owned channel/wait context borrowed for this call; callee does not free; channel operations lock internally); out_item=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns 1 ok/available, 0 pending/empty/full, -1 closed, -2 timed out, -3 cancelled, SLIME_CHAN_NO_MEMORY(-4) before parking; invalid args return negative; never unwinds",
    "any thread (channel internal mutex); channel lifetime managed by caller"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    int,
    slime_chan_poll_select,
    (slime_chan_t *const *chans, size_t count, slime_task_id_t task_id, bool has_deadline, uint64_t deadline_ns, uint64_t now_ns, bool cancelled),
    "chans=borrowed_in (read-only array of caller-owned channel pointers valid for this call; callee does not free)",
    "returns ready index (>=0), -1 all closed/empty, -2 timed out, -3 cancelled, SLIME_CHAN_NO_MEMORY(-4) before parking, or SLIME_CHAN_PENDING(-5); never unwinds",
    "any thread (channel internal mutex); channel lifetimes managed by caller"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    void,
    slime_chan_select_disarm,
    (slime_chan_t *const *chans, size_t count, slime_task_id_t task_id),
    "chans=borrowed_in (read-only array of caller-owned channel pointers valid for this call; callee does not free)",
    "no error return; removes any select registrations for task_id; never unwinds",
    "any thread (channel internal mutex); channel lifetimes managed by caller"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    int,
    slime_chan_poll_recv_wait,
    (slime_chan_t *chan, slime_task_id_t task_id, bool has_deadline, uint64_t deadline_ns, uint64_t now_ns, bool cancelled, void *out_item),
    "chan=borrowed_opaque (caller-owned channel/wait context borrowed for this call; callee does not free; channel operations lock internally); out_item=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns 1 ok/available, 0 pending/empty/full, -1 closed, -2 timed out, -3 cancelled, SLIME_CHAN_NO_MEMORY(-4) before parking; invalid args return negative; never unwinds",
    "any thread (channel internal mutex); channel lifetime managed by caller"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    int,
    slime_chan_poll_recv_wait_seq,
    (slime_chan_t *chan, slime_task_id_t task_id, bool has_deadline, uint64_t deadline_ns, uint64_t now_ns, bool cancelled, void *out_item, uint64_t *out_deq_seq),
    "chan=borrowed_opaque (caller-owned channel/wait context borrowed for this call; callee does not free; channel operations lock internally); out_item=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_deq_seq=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns 1 ok/available, 0 pending/empty/full, -1 closed, -2 timed out, -3 cancelled, SLIME_CHAN_NO_MEMORY(-4) before parking; invalid args return negative; never unwinds",
    "any thread (channel internal mutex); channel lifetime managed by caller"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    int,
    slime_chan_poll_send,
    (slime_chan_t *chan, slime_task_id_t task_id, const void *item),
    "chan=borrowed_opaque (caller-owned channel/wait context borrowed for this call; callee does not free; channel operations lock internally); item=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership)",
    "returns 1 ok/available, 0 pending/empty/full, -1 closed, -2 timed out, -3 cancelled, SLIME_CHAN_NO_MEMORY(-4) before parking; invalid args return negative; never unwinds",
    "any thread (channel internal mutex); channel lifetime managed by caller"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    int,
    slime_chan_poll_send_wait,
    (slime_chan_t *chan, slime_task_id_t task_id, const void *item, bool has_deadline, uint64_t deadline_ns, uint64_t now_ns, bool cancelled, void *out_rejected),
    "chan=borrowed_opaque (caller-owned channel/wait context borrowed for this call; callee does not free; channel operations lock internally); item=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out_rejected=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns 1 ok/available, 0 pending/empty/full, -1 closed, -2 timed out, -3 cancelled, SLIME_CHAN_NO_MEMORY(-4) before parking; invalid args return negative; never unwinds",
    "any thread (channel internal mutex); channel lifetime managed by caller"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    int,
    slime_chan_recv_state,
    (slime_chan_t *chan, void *out_item),
    "chan=borrowed_opaque (caller-owned channel/wait context borrowed for this call; callee does not free; channel operations lock internally); out_item=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns 1 Item copied to out_item, 0 Empty, -1 Closed after drain; never parks; never unwinds",
    "any thread (channel internal mutex); channel lifetime managed by caller"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    int,
    slime_chan_recv_wait_blocking,
    (slime_chan_t *chan, uint64_t deadline_ns, void *out_item),
    "chan=borrowed_opaque (caller-owned channel/wait context borrowed for this call; callee does not free; channel operations lock internally); out_item=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns 1 ok/available, 0 pending/empty/full, -1 closed, -2 timed out, -3 cancelled, SLIME_CHAN_NO_MEMORY(-4) before parking; invalid args return negative; never unwinds",
    "any thread (channel internal mutex); channel lifetime managed by caller"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    int,
    slime_chan_send_wait_blocking,
    (slime_chan_t *chan, const void *item, uint64_t deadline_ns, void *out_rejected),
    "chan=borrowed_opaque (caller-owned channel/wait context borrowed for this call; callee does not free; channel operations lock internally); item=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out_rejected=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns 1 ok/available, 0 pending/empty/full, -1 closed, -2 timed out, -3 cancelled, SLIME_CHAN_NO_MEMORY(-4) before parking; invalid args return negative; never unwinds",
    "any thread (channel internal mutex); channel lifetime managed by caller"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    int,
    slime_chan_take_send_result,
    (slime_chan_t *chan, slime_task_id_t task_id),
    "chan=borrowed_opaque (caller-owned channel/wait context borrowed for this call; callee does not free; channel operations lock internally)",
    "returns 1 ok/available, 0 pending/empty/full, -1 closed, -2 timed out, -3 cancelled, SLIME_CHAN_NO_MEMORY(-4) before parking; invalid args return negative; never unwinds",
    "any thread (channel internal mutex); channel lifetime managed by caller"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    int,
    slime_chan_take_send_wait_result,
    (slime_chan_t *chan, slime_task_id_t task_id, void *out_rejected),
    "chan=borrowed_opaque (caller-owned channel/wait context borrowed for this call; callee does not free; channel operations lock internally); out_rejected=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns 1 ok/available, 0 pending/empty/full, -1 closed, -2 timed out, -3 cancelled, SLIME_CHAN_NO_MEMORY(-4) before parking; invalid args return negative; never unwinds",
    "any thread (channel internal mutex); channel lifetime managed by caller"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    int,
    slime_chan_try_recv,
    (slime_chan_t *chan, void *out_item),
    "chan=borrowed_opaque (caller-owned channel/wait context borrowed for this call; callee does not free; channel operations lock internally); out_item=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns 1 ok, 0 full/empty, -1 closed; never allocates or parks; never unwinds",
    "any thread (channel internal mutex); channel lifetime managed by caller"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    int,
    slime_chan_try_send,
    (slime_chan_t *chan, const void *item),
    "chan=borrowed_opaque (caller-owned channel/wait context borrowed for this call; callee does not free; channel operations lock internally); item=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership)",
    "returns 1 ok, 0 full/empty, -1 closed; never allocates or parks; never unwinds",
    "any thread (channel internal mutex); channel lifetime managed by caller"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    int,
    slime_chan_try_send_owned,
    (slime_chan_t *chan, const void *item, void *out_rejected),
    "chan=borrowed_opaque (caller-owned channel/wait context borrowed for this call; callee does not free; channel operations lock internally); item=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out_rejected=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns 1 ok, 0 full (rejected copied to out_rejected), -1 closed (rejected copied); never parks; never unwinds",
    "any thread (channel internal mutex); channel lifetime managed by caller"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    size_t,
    slime_chan_waiter_count,
    (slime_chan_t *chan),
    "chan=borrowed_opaque (caller-owned channel/wait context borrowed for this call; callee does not free; channel operations lock internally)",
    "returns count/value only (0 when empty/invalid); no error code; never unwinds",
    "any thread (channel internal mutex); channel lifetime managed by caller"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    void,
    slime_chan_wake_arm,
    (slime_chan_t *chan),
    "chan=borrowed_opaque (caller-owned channel/wait context borrowed for this call; callee does not free; channel operations lock internally)",
    "no error return; invalid arguments are ignored or handled per header; never unwinds",
    "any thread (channel internal mutex); channel lifetime managed by caller"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    void,
    slime_chan_wake_disarm,
    (slime_chan_t *chan),
    "chan=borrowed_opaque (caller-owned channel/wait context borrowed for this call; callee does not free; channel operations lock internally)",
    "no error return; invalid arguments are ignored or handled per header; never unwinds",
    "any thread (channel internal mutex); channel lifetime managed by caller"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    int,
    slime_chan_wake_fd,
    (slime_chan_t *chan),
    "chan=borrowed_opaque (caller-owned channel/wait context borrowed for this call; callee does not free; channel operations lock internally)",
    "no error return; invalid arguments are ignored or handled per header; never unwinds",
    "any thread (channel internal mutex); channel lifetime managed by caller"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    void,
    slime_deadlock_report_free,
    (slime_deadlock_report_t *report),
    "report=borrowed_struct_released (callee releases internal resources; caller owns struct storage; do not reuse without init)",
    "no error return; invalid arguments are ignored or handled per header; never unwinds",
    "any thread for caller-owned report after detect_deadlock"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    bool,
    slime_frame_disarm_on_cancel,
    (slime_task_frame_t *frame, uint32_t resource_slot),
    "frame=borrowed_opaque (caller-owned slime_task_frame_t borrowed for this call; callee does not free)",
    "returns true on success/valid state, false on invalid argument, capacity/limit failure or unavailable state; no error code; never unwinds",
    "owning task/fiber thread only (frame is not shared)"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    void,
    slime_frame_set_step_on_cancel,
    (slime_task_frame_t *frame, bool enabled),
    "frame=borrowed_opaque (scheduler-owned slime_task_frame_t passed to step; callee does not free)",
    "no error return; NULL frame is ignored; never unwinds",
    "owning task/fiber thread only (frame is not shared)"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    bool,
    slime_frame_read_bytes,
    (const slime_task_frame_t *frame, uint32_t offset, void *dst, size_t len),
    "frame=borrowed_in (read-only pointer to slime_task_frame_t; caller retains ownership for the call); dst=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns true on success/valid state, false on invalid argument, capacity/limit failure or unavailable state; no error code; never unwinds",
    "owning task/fiber thread only (frame bytes not shared)"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    bool,
    slime_frame_register_on_cancel,
    (slime_task_frame_t *frame, uint32_t resource_slot, const char *label, slime_on_cancel_fn fn, void *ctx),
    "frame=borrowed_opaque (caller-owned slime_task_frame_t borrowed for this call; callee does not free); label=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership); ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees)",
    "returns true on success/valid state, false on invalid argument, capacity/limit failure or unavailable state; no error code; never unwinds",
    "owning task/fiber thread only (frame is not shared); callback runs on task thread"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    bool,
    slime_frame_write_bytes,
    (slime_task_frame_t *frame, uint32_t offset, const void *src, size_t len),
    "frame=borrowed_opaque (caller-owned slime_task_frame_t borrowed for this call; callee does not free); src=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership)",
    "returns true on success/valid state, false on invalid argument, capacity/limit failure or unavailable state; no error code; never unwinds",
    "owning task/fiber thread only (frame bytes not shared)"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    slime_task_id_t,
    slime_lock_acquire_blocking,
    (slime_lock_t *lock),
    "lock=borrowed_opaque (caller-owned slime_lock_t borrowed for this call; callee does not free)",
    "returns nonzero task id on admission, 0 on rejection/invalid scope; no error code; never unwinds",
    "any thread (lock internal state); acquire/release pairing per task"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    slime_lock_t *,
    slime_lock_create,
    (slime_task_pool_t *pool, const char *label),
    "return=owned_caller (release via slime_lock_destroy); pool=borrowed_opaque (caller-owned slime_task_pool_t borrowed for this call; callee does not free); label=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership)",
    "returns NULL/0 on invalid args or allocation failure; spawn rejection returns 0 and leaves task_ctx with submitter (guarded spawn discards exactly once after admission); never unwinds",
    "any thread (lock internal state); acquire/release pairing per task"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    void,
    slime_lock_destroy,
    (slime_lock_t *lock),
    "lock=owned_consumed (callee frees/releases; caller must not use pointer after)",
    "no error return; invalid arguments are ignored or handled per header; never unwinds",
    "any thread (lock internal state); acquire/release pairing per task"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    bool,
    slime_lock_poll_acquire,
    (slime_lock_t *lock, slime_task_id_t task_id),
    "lock=borrowed_opaque (caller-owned slime_lock_t borrowed for this call; callee does not free)",
    "returns true on success/valid state, false on invalid argument, capacity/limit failure or unavailable state; no error code; never unwinds",
    "any thread (lock internal state); acquire/release pairing per task"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    bool,
    slime_lock_release,
    (slime_lock_t *lock, slime_task_id_t task_id),
    "lock=borrowed_opaque (caller-owned slime_lock_t borrowed for this call; callee does not free)",
    "returns true on success/valid state, false on invalid argument, capacity/limit failure or unavailable state; no error code; never unwinds",
    "any thread (lock internal state); acquire/release pairing per task"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    uint64_t,
    slime_monotonic_now_ns,
    (void),
    "no pointer parameters or return; all values passed by value",
    "returns count/value only (0 when empty/invalid); no error code; never unwinds",
    "any thread; monotonic clock read"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    bool,
    slime_par_for_reduce,
    (size_t threads, size_t len, size_t leaf_size, size_t accum_size, void *out_result, const void *identity, slime_reduce_leaf_fn map_leaf, slime_reduce_merge_fn merge, void *user_ctx),
    "out_result=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership); identity=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); user_ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees)",
    "returns true on success/valid state, false on invalid argument, capacity/limit failure or unavailable state; no error code; never unwinds",
    "any thread; spawns internal worker threads and invokes callbacks on them"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    size_t,
    slime_task_pool_approx_bytes,
    (slime_task_pool_t *pool),
    "pool=borrowed_opaque (caller-owned slime_task_pool_t borrowed for this call; callee does not free)",
    "returns count/value only (0 when empty/invalid); no error code; never unwinds",
    "any thread (pool internal lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    bool,
    slime_task_pool_configure_fiber_cache,
    (slime_task_pool_t *pool, size_t max_per_worker),
    "pool=borrowed_opaque (caller-owned slime_task_pool_t borrowed for this call; callee does not free)",
    "returns true when updated, false on NULL pool; excess cached fibers are freed immediately; never unwinds",
    "any thread (pool/worker cache synchronization)"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    slime_task_pool_t *,
    slime_task_pool_create,
    (size_t threads, slime_event_fn hook, void *hook_ctx),
    "return=owned_caller (release via slime_task_pool_destroy); hook_ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees)",
    "returns NULL/0 on invalid args or allocation failure; spawn rejection returns 0 and leaves task_ctx with submitter (guarded spawn discards exactly once after admission); never unwinds",
    "any thread (returns new pool; pool has internal locks; destroy on owner)"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    slime_task_pool_t *,
    slime_task_pool_create_default,
    (void),
    "return=owned_caller (release via slime_task_pool_destroy)",
    "returns NULL/0 on invalid args or allocation failure; spawn rejection returns 0 and leaves task_ctx with submitter (guarded spawn discards exactly once after admission); never unwinds",
    "any thread (reads process environment once; pool has internal locks)"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    void,
    slime_task_pool_destroy,
    (slime_task_pool_t *pool),
    "pool=owned_consumed (callee frees/releases; caller must not use pointer after)",
    "no error return; invalid arguments are ignored or handled per header; never unwinds",
    "owner thread only after all scopes are joined; calls from pool workers are ignored"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    bool,
    slime_task_pool_detect_deadlock,
    (slime_task_pool_t *pool, slime_deadlock_report_t *out),
    "pool=borrowed_opaque (caller-owned slime_task_pool_t borrowed for this call; callee does not free); out=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns true on success/valid state, false on invalid argument, capacity/limit failure or unavailable state; no error code; never unwinds",
    "any thread (pool internal lock; report allocated for caller)"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    void,
    slime_task_pool_fire_expired_timers,
    (slime_task_pool_t *pool, uint64_t now_ns),
    "pool=borrowed_opaque (caller-owned slime_task_pool_t borrowed for this call; callee does not free)",
    "no error return; invalid arguments are ignored or handled per header; never unwinds",
    "any thread (pool/scope internal mutex); destroy/join on owner thread after no concurrent calls"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    size_t,
    slime_task_pool_parked_count,
    (slime_task_pool_t *pool),
    "pool=borrowed_opaque (caller-owned slime_task_pool_t borrowed for this call; callee does not free)",
    "returns count/value only (0 when empty/invalid); no error code; never unwinds",
    "any thread (pool internal lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    bool,
    slime_task_pool_set_mcr,
    (slime_task_pool_t *pool, slime_mcr_fn fn, void *ctx),
    "pool=borrowed_opaque (caller-owned slime_task_pool_t borrowed for this call; callee does not free); fn=callback (optional per-core SLMMCR01 sync sink invoked under resource lock or leaf external mutex); ctx=borrowed_opaque_ctx (caller-owned opaque context retained while pool lives; callee neither inspects nor frees)",
    "returns true when attached before any task/lock/channel is created, false on NULL pool or after pool activity; never unwinds",
    "single thread before spawning tasks or creating locks/channels (internal pool mutex)"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    bool,
    slime_task_pool_set_stack_size,
    (slime_task_pool_t *pool, size_t stack_bytes),
    "pool=borrowed_opaque (caller-owned slime_task_pool_t borrowed for this call; callee does not free)",
    "returns true when updated, false on NULL pool or invalid/zero size; clamps to page-aligned minimum; never unwinds",
    "any thread (atomic config store; applies to newly allocated fibers)"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    bool,
    slime_task_pool_step_specific,
    (slime_task_pool_t *pool, slime_task_id_t task_id),
    "pool=borrowed_opaque (caller-owned slime_task_pool_t borrowed for this call; callee does not free)",
    "returns true on success/valid state, false on invalid argument, capacity/limit failure or unavailable state; no error code; never unwinds",
    "single driver/owner thread only (deterministic embedding)"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    void,
    slime_task_scope_cancel_all,
    (slime_task_scope_t *scope),
    "scope=borrowed_opaque (caller-owned slime_task_scope_t borrowed for this call; callee does not free)",
    "no error return; invalid arguments are ignored or handled per header; never unwinds",
    "any thread (pool/scope internal mutex); destroy/join on owner thread after no concurrent calls"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    slime_task_scope_t *,
    slime_task_scope_create,
    (slime_task_pool_t *pool),
    "return=owned_caller (release via slime_task_scope_destroy); pool=borrowed_opaque (caller-owned slime_task_pool_t borrowed for this call; callee does not free)",
    "returns NULL/0 on invalid args or allocation failure; spawn rejection returns 0 and leaves task_ctx with submitter (guarded spawn discards exactly once after admission); never unwinds",
    "any thread (pool/scope internal mutex); destroy/join on owner thread after no concurrent calls"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    slime_task_scope_t *,
    slime_task_scope_create_closed,
    (slime_task_pool_t *pool),
    "return=owned_caller (release via slime_task_scope_destroy); pool=borrowed_opaque (caller-owned slime_task_pool_t borrowed for this call; callee does not free)",
    "returns NULL/0 on invalid args or allocation failure; spawn rejection returns 0 and leaves task_ctx with submitter (guarded spawn discards exactly once after admission); never unwinds",
    "any thread (pool/scope internal mutex); destroy/join on owner thread after no concurrent calls"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    void,
    slime_task_scope_destroy,
    (slime_task_scope_t *scope),
    "scope=owned_consumed (callee frees/releases; caller must not use pointer after)",
    "no error return; invalid arguments are ignored or handled per header; never unwinds",
    "owner thread only after join_all; no concurrent calls on scope"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    bool,
    slime_task_scope_arm_deadline,
    (slime_task_scope_t *scope, uint64_t deadline_ns),
    "scope=borrowed_opaque (caller-owned slime_task_scope_t borrowed for this call; callee does not free)",
    "returns true when armed or expired immediately, false on invalid scope, duplicate deadline, zero deadline, or poller init failure; never unwinds",
    "any thread (pool internal mutex); destroy scope only after join_all or poll_join >= 0"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    int,
    slime_task_scope_poll_spawn,
    (slime_task_scope_t *scope, slime_task_id_t waiter_tid, uint32_t frame_bytes, const char *call_site, slime_task_step_fn step, void *task_ctx, void (*discard)(void *), bool use_fiber, slime_task_id_t *out_tid),
    "scope=borrowed_opaque (caller-owned slime_task_scope_t borrowed for this call; callee does not free); call_site=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership); task_ctx=owned_to_callback_on_admission (on rejection or pending ownership stays with submitter; once admitted step or discard owns task_ctx exactly once); discard=callback/context retained until task completes or is discarded; out_tid=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns 1 admitted (*out_tid set), 0 rejected/cancelled (*out_tid=0), SLIME_SCOPE_PENDING(-1) while waiting on submitters, or -4 on OOM; never unwinds",
    "any thread (pool mutex); destroy/join on owner thread after no concurrent calls"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    int,
    slime_task_poll_fds,
    (slime_task_id_t tid, const int *fds, const short *events, short *out_revents, size_t count, uint64_t deadline_ns),
    "fds=borrowed_in (read-only array of count descriptors); events=borrowed_in (read-only array of count event masks); out_revents=borrowed_out (optional caller-owned array of count revents)",
    "returns 0 ready, SLIME_IO_PENDING(-5) armed, -2 timed out/cancelled, -3 descriptor cancelled, -1 error, or 1 unsupported platform/deterministic pool; never unwinds",
    "owning task/fiber thread only (pool mutex then io_mu)"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    void,
    slime_task_poll_fds_cancel,
    (slime_task_id_t tid),
    "no pointer parameters or return; all values passed by value",
    "no error return; disarms and frees any pending async fd wait for tid; never unwinds",
    "owning task/fiber thread only (pool mutex then io_mu)"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    int,
    slime_task_scope_poll_join,
    (slime_task_scope_t *scope, slime_task_id_t waiter_tid, slime_task_id_t *out_trap_task, const char **out_trap_msg),
    "scope=borrowed_opaque (caller-owned slime_task_scope_t borrowed for this call; callee does not free); out_trap_task=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_trap_msg=owned_out_transfer (callee allocates/writes; caller owns and releases via matching free/destroy API)",
    "returns slime_scope_status_t (0..3), SLIME_SCOPE_PENDING(-1) while waiting, or -4 on allocation failure; never unwinds",
    "any thread (pool mutex); destroy scope only after status >= 0"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    slime_scope_status_t,
    slime_task_scope_join_all,
    (slime_task_scope_t *scope, slime_task_id_t *out_trap_task, const char **out_trap_msg, slime_deadlock_report_t *out_deadlock),
    "scope=borrowed_opaque (caller-owned slime_task_scope_t borrowed for this call; callee does not free); out_trap_task=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_trap_msg=owned_out_transfer (callee allocates/writes; caller owns and releases via matching free/destroy API); out_deadlock=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns slime_scope_status_t: OK(0), TRAPPED(1 with out_trap_task/out_trap_msg), DEADLOCK(2 with out_deadlock), ERR(3 pending external input); never unwinds",
    "owner thread/driver thread only; joins all scope tasks before return"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    void,
    slime_task_scope_set_dl,
    (slime_task_scope_t *scope, uint64_t dl, bool to),
    "scope=borrowed_opaque (caller-owned slime_task_scope_t borrowed for this call; callee does not free)",
    "no error return; invalid arguments are ignored or handled per header; never unwinds",
    "any thread (pool/scope internal mutex); destroy/join on owner thread after no concurrent calls"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    void,
    slime_task_scope_set_limit,
    (slime_task_scope_t *scope, size_t max_in_flight),
    "scope=borrowed_opaque (caller-owned slime_task_scope_t borrowed for this call; callee does not free)",
    "no error return; invalid arguments are ignored or handled per header; never unwinds",
    "any thread (pool/scope internal mutex); destroy/join on owner thread after no concurrent calls"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    bool,
    slime_task_scope_set_running_limit,
    (slime_task_scope_t *scope, size_t limit),
    "scope=borrowed_opaque (caller-owned slime_task_scope_t borrowed for this call; callee does not free)",
    "returns true on success/valid state, false on invalid argument, capacity/limit failure or unavailable state; no error code; never unwinds",
    "any thread (pool/scope internal mutex); destroy/join on owner thread after no concurrent calls"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    uint64_t,
    slime_task_scope_stat,
    (slime_task_scope_t *scope, uint64_t field),
    "scope=borrowed_opaque (caller-owned slime_task_scope_t borrowed for this call; callee does not free)",
    "no error return; invalid arguments are ignored or handled per header; never unwinds",
    "any thread (pool/scope internal mutex); destroy/join on owner thread after no concurrent calls"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    slime_task_id_t,
    slime_task_scope_spawn,
    (slime_task_scope_t *scope, uint32_t frame_bytes, const char *call_site, slime_task_step_fn step, void *task_ctx),
    "scope=borrowed_opaque (caller-owned slime_task_scope_t borrowed for this call; callee does not free); call_site=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership); task_ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees)",
    "returns NULL/0 on invalid args or allocation failure; spawn rejection returns 0 and leaves task_ctx with submitter (guarded spawn discards exactly once after admission); never unwinds",
    "any thread (pool/scope internal mutex); destroy/join on owner thread after no concurrent calls"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    slime_task_id_t,
    slime_task_scope_spawn_guarded,
    (slime_task_scope_t *scope, uint32_t frame_bytes, const char *call_site, slime_task_step_fn step, void *task_ctx, void (*discard)(void *)),
    "scope=borrowed_opaque (caller-owned slime_task_scope_t borrowed for this call; callee does not free); call_site=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership); task_ctx=owned_to_callback_on_admission (on rejection ownership stays with submitter; once admitted step or discard owns task_ctx exactly once); discard=callback/context retained until task completes or is discarded; guarded spawn transfers task_ctx ownership on admission",
    "returns NULL/0 on invalid args or allocation failure; spawn rejection returns 0 and leaves task_ctx with submitter (guarded spawn discards exactly once after admission); never unwinds",
    "any thread (pool/scope internal mutex); destroy/join on owner thread after no concurrent calls"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    slime_task_id_t,
    slime_task_scope_spawn_fiber,
    (slime_task_scope_t *scope, uint32_t frame_bytes, const char *call_site, slime_task_step_fn step, void *task_ctx),
    "scope=borrowed_opaque (caller-owned slime_task_scope_t borrowed for this call; callee does not free); call_site=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership); task_ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees)",
    "returns NULL/0 on invalid args or allocation failure; spawn rejection returns 0 and leaves task_ctx with submitter (guarded spawn discards exactly once after admission); never unwinds",
    "any thread (pool/scope internal mutex); destroy/join on owner thread after no concurrent calls"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    slime_task_id_t,
    slime_task_scope_spawn_fiber_guarded,
    (slime_task_scope_t *scope, uint32_t frame_bytes, const char *call_site, slime_task_step_fn step, void *task_ctx, void (*discard)(void *)),
    "scope=borrowed_opaque (caller-owned slime_task_scope_t borrowed for this call; callee does not free); call_site=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership); task_ctx=owned_to_callback_on_admission (on rejection ownership stays with submitter; once admitted step or discard owns task_ctx exactly once); discard=callback/context retained until task completes or is discarded; guarded spawn transfers task_ctx ownership on admission",
    "returns NULL/0 on invalid args or allocation failure; spawn rejection returns 0 and leaves task_ctx with submitter (guarded spawn discards exactly once after admission); never unwinds",
    "any thread (pool/scope internal mutex); destroy/join on owner thread after no concurrent calls"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    int,
    slime_task_wait_fd,
    (int fd, short events, uint64_t deadline_ns, short *out_revents),
    "out_revents=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns 0 ready, -2 timed out/cancelled, -1 error, 1 caller not on a threaded fiber; invalid args -1; never unwinds",
    "any thread (task runtime synchronizes shared state internally)"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    int,
    slime_task_wait_fds,
    (const int *fds, const short *events, short *out_revents, size_t count, uint64_t deadline_ns),
    "fds=borrowed_in (read-only pointer to int; caller retains ownership for the call); events=borrowed_in (read-only pointer to short; caller retains ownership for the call); out_revents=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns 0 ready, -2 timed out/cancelled, -1 error, 1 caller not on a threaded fiber; invalid args -1; never unwinds",
    "any thread (task runtime synchronizes shared state internally)"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    void,
    slime_task_cancel_fd,
    (int fd),
    "no pointer parameters or return; all values passed by value",
    "no error return; wakes all fibers parked on fd with result -3; never unwinds",
    "any thread (synchronized via reactor lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    int,
    slime_task_io_read_owned,
    (int fd, uint8_t *dst, size_t cap, uint64_t deadline_ns, size_t *out_n, int *out_errno),
    "dst=borrowed_out (caller-owned buffer filled by read on helper/worker); out_n=borrowed_out (optional byte count written); out_errno=borrowed_out (optional errno written on error)",
    "returns 0 ok, -2 timed out/cancelled, -3 descriptor cancelled, -1 error (*out_errno set), 1 caller not on a threaded fiber",
    "owning task/fiber thread only (uses active fiber pool)"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    int,
    slime_task_io_write_owned,
    (int fd, const uint8_t *src, size_t len, uint64_t deadline_ns, size_t *out_n, int *out_errno),
    "src=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out_n=borrowed_out (optional byte count written); out_errno=borrowed_out (optional errno written on error)",
    "returns 0 ok, -2 timed out/cancelled, -3 descriptor cancelled, -1 error (*out_errno set), 1 caller not on a threaded fiber",
    "owning task/fiber thread only (uses active fiber pool)"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    bool,
    slime_task_pool_configure_admission,
    (slime_task_pool_t *pool, size_t max_admission, size_t max_helpers, size_t max_queue),
    "pool=borrowed_opaque (caller-owned slime_task_pool_t borrowed for this call; callee does not free)",
    "returns true on success, false on NULL pool or invalid/locked configuration; never unwinds",
    "single thread before workers run (or caller serializes pool setup)"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    void,
    slime_task_pool_get_stats,
    (slime_task_pool_t *pool, slime_task_pool_stats_t *out),
    "pool=borrowed_opaque (caller-owned slime_task_pool_t borrowed for this call; callee does not free); out=borrowed_out (caller-owned stats struct written for this call)",
    "no error return; NULL args no-op; never unwinds",
    "any thread (reads atomic/locked pool counters)"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    const char *,
    slime_task_pool_io_driver,
    (slime_task_pool_t *pool),
    "return=borrowed_static (static driver name string); pool=borrowed_opaque (caller-owned slime_task_pool_t borrowed for this call; callee does not free)",
    "returns static driver name string (never NULL for valid driver); never unwinds",
    "any thread (reads configured driver tag)"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    bool,
    slime_task_pool_set_io_driver,
    (slime_task_pool_t *pool, slime_io_driver_t driver),
    "pool=borrowed_opaque (caller-owned slime_task_pool_t borrowed for this call; callee does not free)",
    "returns true when driver selected, false on NULL pool or unsupported driver; never unwinds",
    "single thread before pool starts"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    int,
    slime_task_run_blocking,
    (slime_task_pool_t *pool, slime_blocking_fn fn, void *ctx, slime_blocking_destroy_fn destroy, uint64_t deadline_ns, int *out_rc),
    "pool=borrowed_opaque (caller-owned slime_task_pool_t borrowed for this call; callee does not free); fn=callback (invoked on blocking helper thread); ctx=owned_to_callback_on_admission (released via destroy after fn returns); destroy=callback (optional cleanup called after fn completes or on rejection); out_rc=borrowed_out (optional fn return code)",
    "returns 0 ok, -2 timed out/cancelled, -3 queue full, -1 error; never unwinds",
    "any thread with pool handle (may park calling fiber)"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    int,
    slime_task_run_blocking_current,
    (slime_blocking_fn fn, void *ctx, slime_blocking_destroy_fn destroy, uint64_t deadline_ns, int *out_rc),
    "fn=callback (invoked on blocking helper thread); ctx=owned_to_callback_on_admission (released via destroy after fn returns); destroy=callback (optional cleanup called after fn completes or on rejection); out_rc=borrowed_out (optional fn return code)",
    "returns 0 ok, -2 timed out/cancelled, -3 queue full, -1 error; never unwinds",
    "owning task/fiber thread only (uses current active pool)"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    int,
    slime_task_wait_fd_closing,
    (int fd, short events, uint64_t deadline_ns, short *out_revents, const void *closing),
    "out_revents=borrowed_out (optional poll revents written on readiness); closing=borrowed_in (optional atomic flag checked under reactor lock against concurrent close)",
    "returns 0 ready, -2 timed out/cancelled, -3 cancelled via slime_task_cancel_fd or closing!=0, -1 error, 1 caller not on a fiber",
    "owning task/fiber thread only (checks *closing under reactor lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-tasks",
    int,
    slime_task_wait_fds_closing,
    (const int *fds, const short *events, short *out_revents, size_t count, uint64_t deadline_ns, const void *closing),
    "fds=borrowed_in (caller-owned array of count descriptors); events=borrowed_in (caller-owned array of count event masks); out_revents=borrowed_out (caller-owned array of count revents); closing=borrowed_in (optional atomic flag checked under reactor lock against concurrent close)",
    "returns 0 ready, -2 timed out/cancelled, -3 cancelled via slime_task_cancel_fd or closing!=0, -1 error, 1 caller not on a fiber",
    "owning task/fiber thread only (checks *closing under reactor lock)"
)


/* ===== service: slime-rt-io (203 exported functions) ===== */
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint64_t,
    slime_cap_clock_deadline_after_ns,
    (uint64_t duration_ns),
    "no pointer parameters or return; all values passed by value",
    "returns time/deadline/expiry value only; no error code; never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    float,
    slime_cap_clock_delta_secs,
    (void),
    "no pointer parameters or return; all values passed by value",
    "returns time/deadline/expiry value only; no error code; never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint8_t,
    slime_cap_clock_is_expired,
    (uint64_t deadline_ns),
    "no pointer parameters or return; all values passed by value",
    "returns time/deadline/expiry value only; no error code; never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint64_t,
    slime_cap_clock_now_ns,
    (void),
    "no pointer parameters or return; all values passed by value",
    "returns time/deadline/expiry value only; no error code; never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint64_t,
    slime_cap_clock_poll_ready_timers,
    (void),
    "no pointer parameters or return; all values passed by value",
    "returns time/deadline/expiry value only; no error code; never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint64_t,
    slime_cap_clock_sleep_until_ns,
    (uint64_t deadline_ns),
    "no pointer parameters or return; all values passed by value",
    "returns time/deadline/expiry value only; no error code; never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint64_t,
    slime_cap_clock_unix_ms,
    (void),
    "no pointer parameters or return; all values passed by value",
    "returns time/deadline/expiry value only; no error code; never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_fs_exists,
    (const uint8_t *path, uint64_t len, uint32_t *out),
    "path=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns uint32_t cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_fs_file_close,
    (uint64_t h),
    "no pointer parameters or return; all values passed by value",
    "returns uint32_t cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_fs_file_read,
    (uint64_t h, uint8_t *buf, uint64_t cap, uint64_t *out_n),
    "buf=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_n=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns uint32_t cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (shared rooted fs is serialized internally); stream handle must not be used concurrently"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_fs_file_sync,
    (uint64_t h),
    "no pointer parameters or return; all values passed by value",
    "returns uint32_t cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_fs_file_write,
    (uint64_t h, const uint8_t *buf, uint64_t len, uint64_t *out_n),
    "buf=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_n=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns uint32_t cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (shared rooted fs is serialized internally); stream handle must not be used concurrently"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    void,
    slime_cap_fs_free_buf,
    (uint8_t *data),
    "data=owned_consumed (callee frees/releases; caller must not use pointer after)",
    "no error return; invalid arguments no-op or trap only as header documents; never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    void,
    slime_cap_fs_free_names,
    (char **names, uint64_t count),
    "names=owned_consumed (callee frees/releases; caller must not use pointer after)",
    "no error return; invalid arguments no-op or trap only as header documents; never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_fs_mkdir_all,
    (const uint8_t *path, uint64_t len),
    "path=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership)",
    "returns uint32_t cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_fs_open,
    (const uint8_t *path, uint64_t len, uint32_t mode, uint64_t *out_h),
    "path=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out_h=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns uint32_t cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_fs_read_bytes,
    (const uint8_t *path, uint64_t len, uint8_t **out, uint64_t *out_len),
    "path=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out=owned_out_transfer (callee allocates buffer; release with slime_cap_fs_free_buf); out_len=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns uint32_t cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_fs_read_dir,
    (const uint8_t *path, uint64_t len, char ***out_names, uint64_t *out_count),
    "path=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out_names=owned_out_transfer (callee allocates names array; release with slime_cap_fs_free_names); out_count=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns uint32_t cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_fs_remove,
    (const uint8_t *path, uint64_t len),
    "path=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership)",
    "returns uint32_t cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_fs_rename,
    (const uint8_t *from, uint64_t from_len, const uint8_t *to, uint64_t to_len),
    "from=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); to=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership)",
    "returns uint32_t cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_fs_stat,
    (const uint8_t *path, uint64_t len, uint64_t out_meta[4]),
    "path=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out_meta=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns uint32_t cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_fs_sync_dir,
    (const uint8_t *path, uint64_t len),
    "path=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership)",
    "returns uint32_t cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_fs_write_atomic,
    (const uint8_t *path, uint64_t len, const uint8_t *data, uint64_t size),
    "path=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); data=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership)",
    "returns uint32_t cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    int32_t,
    slime_cap_http_encode_response,
    (uint32_t status, const uint8_t *reason, uint64_t reason_len, const uint8_t *content_type, uint64_t ct_len, const uint8_t *extra_headers, uint64_t eh_len, const uint8_t *body, uint64_t body_len, uint8_t keep_alive, uint8_t **out_buf, uint64_t *out_len),
    "reason=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); content_type=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); extra_headers=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); body=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out_buf=owned_out_transfer (callee allocates/writes; caller owns and releases via matching free/destroy API); out_len=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "void getter; invalid/NULL handle yields zero/empty output or no-op; no error code; never unwinds",
    "any thread; pure request/response helpers or mutex-protected handle table"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    void,
    slime_cap_http_free_buf,
    (uint8_t *buf),
    "buf=owned_consumed (callee frees/releases; caller must not use pointer after)",
    "void getter; invalid/NULL handle yields zero/empty output or no-op; no error code; never unwinds",
    "any thread; pure request/response helpers or mutex-protected handle table"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    void,
    slime_cap_http_httpreq_body,
    (uint64_t h, const uint8_t **out_ptr, uint64_t *out_len),
    "out_ptr=borrowed_out_transfer (points to request-owned bytes valid until httpreq_free; do not free); out_len=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "void getter; invalid/NULL handle yields zero/empty output or no-op; no error code; never unwinds",
    "any thread; pure request/response helpers or mutex-protected handle table"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint64_t,
    slime_cap_http_httpreq_body_offset,
    (uint64_t h),
    "no pointer parameters or return; all values passed by value",
    "void getter; invalid/NULL handle yields zero/empty output or no-op; no error code; never unwinds",
    "any thread; pure request/response helpers or mutex-protected handle table"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint8_t,
    slime_cap_http_httpreq_chunked,
    (uint64_t h),
    "no pointer parameters or return; all values passed by value",
    "void getter; invalid/NULL handle yields zero/empty output or no-op; no error code; never unwinds",
    "any thread; pure request/response helpers or mutex-protected handle table"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint64_t,
    slime_cap_http_httpreq_consumed,
    (uint64_t h),
    "no pointer parameters or return; all values passed by value",
    "void getter; invalid/NULL handle yields zero/empty output or no-op; no error code; never unwinds",
    "any thread; pure request/response helpers or mutex-protected handle table"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint64_t,
    slime_cap_http_httpreq_content_length,
    (uint64_t h),
    "no pointer parameters or return; all values passed by value",
    "void getter; invalid/NULL handle yields zero/empty output or no-op; no error code; never unwinds",
    "any thread; pure request/response helpers or mutex-protected handle table"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    int32_t,
    slime_cap_http_httpreq_free,
    (uint64_t h),
    "no pointer parameters or return; all values passed by value",
    "void getter; invalid/NULL handle yields zero/empty output or no-op; no error code; never unwinds",
    "any thread; pure request/response helpers or mutex-protected handle table"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_http_httpreq_header,
    (uint64_t h, const uint8_t *name, uint64_t name_len, const uint8_t **out_ptr, uint64_t *out_len),
    "name=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out_ptr=borrowed_out_transfer (points to request-owned bytes valid until httpreq_free; do not free); out_len=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns status/handle/value; error statuses use SLIME_HTTP_V1_* negative codes as int32_t or 0 on success where documented; never unwinds",
    "any thread; pure request/response helpers or mutex-protected handle table"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint8_t,
    slime_cap_http_httpreq_keep_alive,
    (uint64_t h),
    "no pointer parameters or return; all values passed by value",
    "void getter; invalid/NULL handle yields zero/empty output or no-op; no error code; never unwinds",
    "any thread; pure request/response helpers or mutex-protected handle table"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    void,
    slime_cap_http_httpreq_method,
    (uint64_t h, const uint8_t **out_ptr, uint64_t *out_len),
    "out_ptr=borrowed_out_transfer (points to request-owned bytes valid until httpreq_free; do not free); out_len=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "void getter; invalid/NULL handle yields zero/empty output or no-op; no error code; never unwinds",
    "any thread; pure request/response helpers or mutex-protected handle table"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    void,
    slime_cap_http_httpreq_path,
    (uint64_t h, const uint8_t **out_ptr, uint64_t *out_len),
    "out_ptr=borrowed_out_transfer (points to request-owned bytes valid until httpreq_free; do not free); out_len=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "void getter; invalid/NULL handle yields zero/empty output or no-op; no error code; never unwinds",
    "any thread; pure request/response helpers or mutex-protected handle table"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_http_httpreq_status,
    (uint64_t h),
    "no pointer parameters or return; all values passed by value",
    "returns status/handle/value; error statuses use SLIME_HTTP_V1_* negative codes as int32_t or 0 on success where documented; never unwinds",
    "any thread; pure request/response helpers or mutex-protected handle table"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    int32_t,
    slime_cap_http_parse_request,
    (const uint8_t *raw, uint64_t raw_len, uint32_t max_headers, uint32_t max_header_bytes, uint32_t max_body_bytes, uint64_t *out_h),
    "raw=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out_h=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "void getter; invalid/NULL handle yields zero/empty output or no-op; no error code; never unwinds",
    "any thread; pure request/response helpers or mutex-protected handle table"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    int32_t,
    slime_cap_http_parse_response,
    (const uint8_t *raw, uint64_t raw_len, uint32_t max_headers, uint32_t max_header_bytes, uint32_t max_body_bytes, uint64_t *out_h),
    "raw=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out_h=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "void getter; invalid/NULL handle yields zero/empty output or no-op; no error code; never unwinds",
    "any thread; pure request/response helpers or mutex-protected handle table"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    int32_t,
    slime_cap_http_parse_response_eof,
    (const uint8_t *raw, uint64_t raw_len, uint32_t max_headers, uint32_t max_header_bytes, uint32_t max_body_bytes, uint64_t *out_h),
    "raw=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out_h=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "void getter; invalid/NULL handle yields zero/empty output or no-op; no error code; never unwinds",
    "any thread; pure request/response helpers or mutex-protected handle table"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    int,
    slime_cap_net_internal_stream_fd,
    (uint64_t h),
    "no pointer parameters or return; all values passed by value",
    "returns value or SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_net_tcp_connect,
    (uint32_t ip_be, uint32_t port, uint64_t dl, uint64_t *out_h),
    "out_h=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns uint32_t cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_net_tcp_connect_host,
    (const uint8_t *host, uint64_t host_len, uint32_t port, uint64_t dl, uint64_t *out_h),
    "host=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out_h=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns uint32_t cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_net_tcp_connect_host_phased,
    (const uint8_t *host, uint64_t host_len, uint32_t port, uint64_t dns_dl, uint64_t conn_timeout_ns, uint64_t *out_h),
    "host=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out_h=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns uint32_t cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_net_tcp_listen,
    (uint32_t ip_be, uint32_t port, uint64_t *out_h),
    "out_h=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns uint32_t cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_net_tcp_listen_addr,
    (const uint8_t *addr, uint64_t len, uint64_t *out_h),
    "addr=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out_h=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns uint32_t cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_net_tcplistener_accept,
    (uint64_t h, uint64_t dl, uint64_t *out_stream, uint32_t out_addr[2]),
    "out_stream=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership); out_addr=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns uint32_t cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_net_tcplistener_close,
    (uint64_t h),
    "no pointer parameters or return; all values passed by value",
    "returns uint32_t cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_net_tcplistener_local_addr,
    (uint64_t h, uint32_t out_addr[2]),
    "out_addr=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns uint32_t cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_net_tcpstream_peer_addr,
    (uint64_t h, uint32_t out_addr[2]),
    "out_addr=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns uint32_t cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_net_resolve_host,
    (const uint8_t *host, uint64_t host_len, uint32_t out_addr[2]),
    "host=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out_addr=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns uint32_t cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_net_tcpstream_close,
    (uint64_t h),
    "no pointer parameters or return; all values passed by value",
    "returns uint32_t cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_net_tcpstream_poll_ready,
    (uint64_t h, uint32_t interest, uint64_t dl, uint32_t *out_events),
    "out_events=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns uint32_t cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_net_tcpstream_read,
    (uint64_t h, uint8_t *buf, uint64_t cap, uint64_t dl, uint64_t *out_n),
    "buf=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_n=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns uint32_t cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_net_tcpstream_shutdown_write,
    (uint64_t h),
    "no pointer parameters or return; all values passed by value",
    "returns uint32_t cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_net_tcpstream_write,
    (uint64_t h, const uint8_t *buf, uint64_t len, uint64_t dl, uint64_t *out_n),
    "buf=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_n=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns uint32_t cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_net_wait_probe,
    (uint64_t listener, const uint64_t *conns, uint64_t conn_count, uint32_t *out_kind, uint64_t *out_stream, uint64_t *out_ready_indices, uint64_t ready_cap, uint64_t *out_ready_count, int *out_fds, short *out_events, uint64_t fds_cap, uint64_t *out_fd_count, int *out_ready_flag),
    "conns=borrowed_in (read-only pointer to uint64_t; caller retains ownership for the call); out_kind=borrowed_out (caller-owned scalar written for this call; caller keeps ownership); out_stream=borrowed_out (caller-owned scalar written for this call; caller keeps ownership); out_ready_indices=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_ready_count=borrowed_out (caller-owned scalar written for this call; caller keeps ownership); out_fds=borrowed_out (optional caller-owned array of descriptors); out_events=borrowed_out (optional caller-owned array of event masks); out_fd_count=borrowed_out (optional caller-owned scalar); out_ready_flag=borrowed_out (caller-owned scalar written for this call; caller keeps ownership)",
    "returns SLIME_IO_OK(0) or SLIME_IO_ERR_* code (invalid input, stale handle, closed, io error); never unwinds",
    "any thread (acquires slot locks internally and releases before return)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_net_wait,
    (uint64_t listener, const uint64_t *conns, uint64_t conn_count, void *chan, int (*chan_wake_fd)(void *), void (*chan_wake_arm)(void *), void (*chan_wake_disarm)(void *), int (*chan_try_recv)(void *, void *), uint64_t deadline_ns, uint32_t *out_kind, uint64_t *out_stream, uint64_t *out_ready_indices, uint64_t ready_cap, uint64_t *out_ready_count, void *out_msg),
    "conns=borrowed_in (read-only pointer to uint64_t; caller retains ownership for the call); chan=borrowed_opaque (caller-owned channel/wait context borrowed for this call; callee does not free; channel operations lock internally); chan_wake_fd=callback invoked only during this call; context borrowed_caller_opaque; chan_wake_arm=callback invoked only during this call; context borrowed_caller_opaque; chan_wake_disarm=callback invoked only during this call; context borrowed_caller_opaque; chan_try_recv=callback invoked only during this call; context borrowed_caller_opaque; out_kind=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership); out_stream=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership); out_ready_indices=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_ready_count=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership); out_msg=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns uint32_t cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_process_arg,
    (uint32_t idx, const uint8_t **out_ptr, uint64_t *out_len),
    "out_ptr=borrowed_out_transfer (points to process argv-owned bytes for process lifetime); out_len=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns uint32_t cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_process_arg_count,
    (void),
    "no pointer parameters or return; all values passed by value",
    "returns uint32_t cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_process_current_dir,
    (uint8_t **out_ptr, uint64_t *out_len),
    "out_ptr=owned_out_transfer (callee allocates buffer; release with slime_cap_process_free_buf); out_len=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns uint32_t cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_process_env,
    (const uint8_t *name, uint64_t len, const uint8_t **out_ptr, uint64_t *out_len),
    "name=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out_ptr=borrowed_out_transfer (points to process env-owned bytes for process lifetime); out_len=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns uint32_t cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    void,
    slime_cap_process_exit,
    (int32_t code),
    "no pointer parameters or return; all values passed by value",
    "no error return; invalid arguments no-op or trap only as header documents; never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_process_flush,
    (void),
    "no pointer parameters or return; all values passed by value",
    "returns uint32_t cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    void,
    slime_cap_process_free_buf,
    (uint8_t *buf),
    "buf=owned_consumed (callee frees/releases; caller must not use pointer after)",
    "no error return; invalid arguments no-op or trap only as header documents; never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    void,
    slime_cap_process_init,
    (int argc, char **argv),
    "argv=borrowed_in (OS argv array valid for process lifetime; read-only)",
    "no error return; invalid arguments no-op or trap only as header documents; never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    void,
    slime_cap_process_install_shutdown_signals,
    (void),
    "no pointer parameters or return; all values passed by value",
    "no error return; invalid arguments no-op or trap only as header documents; never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_process_read_bytes,
    (uint64_t limit, uint8_t **data, uint64_t *len),
    "data=owned_out_transfer (callee allocates buffer; release with slime_cap_process_free_buf); len=borrowed_opaque (caller-owned uint64_t borrowed for this call; callee does not free)",
    "returns uint32_t cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint8_t,
    slime_cap_process_shutdown_requested,
    (void),
    "no pointer parameters or return; all values passed by value",
    "returns value/count/length only (0 or documented sentinel when absent); no error code; never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_process_stdin_readline,
    (uint8_t **out_ptr, uint64_t *out_len),
    "out_ptr=owned_out_transfer (callee allocates buffer; release with slime_cap_process_free_buf); out_len=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns uint32_t cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_process_write_bytes,
    (const uint8_t *data, uint64_t len),
    "data=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership)",
    "returns uint32_t cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (capability provider uses pthread_once and internal locks; process startup state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    int32_t,
    slime_cap_ws_accept_key,
    (const uint8_t *key, uint64_t key_len, uint8_t **out_buf, uint64_t *out_len),
    "key=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out_buf=owned_out_transfer (callee allocates/writes; caller owns and releases via matching free/destroy API); out_len=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "void getter; invalid/NULL handle yields zero/empty output or no-op; no error code; never unwinds",
    "any thread; pure request/response helpers or mutex-protected handle table"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    int32_t,
    slime_cap_ws_decode_frame,
    (const uint8_t *in_buf, uint64_t in_len, uint8_t is_server, uint32_t max_msg_bytes, uint64_t *out_h),
    "in_buf=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out_h=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "void getter; invalid/NULL handle yields zero/empty output or no-op; no error code; never unwinds",
    "any thread; pure request/response helpers or mutex-protected handle table"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    int32_t,
    slime_cap_ws_encode_frame,
    (uint8_t fin, uint32_t opcode, const uint8_t *payload, uint64_t payload_len, uint8_t has_mask, uint32_t mask_key, uint8_t **out_buf, uint64_t *out_len),
    "payload=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out_buf=owned_out_transfer (callee allocates/writes; caller owns and releases via matching free/destroy API); out_len=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "void getter; invalid/NULL handle yields zero/empty output or no-op; no error code; never unwinds",
    "any thread; pure request/response helpers or mutex-protected handle table"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    void,
    slime_cap_ws_free_buf,
    (uint8_t *buf),
    "buf=owned_consumed (callee frees/releases; caller must not use pointer after)",
    "void getter; invalid/NULL handle yields zero/empty output or no-op; no error code; never unwinds",
    "any thread; pure request/response helpers or mutex-protected handle table"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    int32_t,
    slime_cap_ws_server_upgrade,
    (const uint8_t *req, uint64_t req_len, uint32_t max_hdr, uint8_t **out_buf, uint64_t *out_len),
    "req=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out_buf=owned_out_transfer (callee allocates/writes; caller owns and releases via matching free/destroy API); out_len=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "void getter; invalid/NULL handle yields zero/empty output or no-op; no error code; never unwinds",
    "any thread; pure request/response helpers or mutex-protected handle table"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    int32_t,
    slime_cap_ws_session_open,
    (uint32_t max_msg, uint32_t max_queued, uint64_t *out_h),
    "out_h=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "void getter; invalid/NULL handle yields zero/empty output or no-op; no error code; never unwinds",
    "any thread; pure request/response helpers or mutex-protected handle table"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    int32_t,
    slime_cap_ws_verify_client_upgrade,
    (const uint8_t *resp, uint64_t resp_len, const uint8_t *key, uint64_t key_len, uint32_t max_hdr, uint64_t *out_consumed),
    "resp=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); key=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out_consumed=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "void getter; invalid/NULL handle yields zero/empty output or no-op; no error code; never unwinds",
    "any thread; pure request/response helpers or mutex-protected handle table"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_ws_wsframe_close_code,
    (uint64_t h),
    "no pointer parameters or return; all values passed by value",
    "returns status/handle/value; error statuses use SLIME_HTTP_V1_* negative codes as int32_t or 0 on success where documented; never unwinds",
    "any thread; pure request/response helpers or mutex-protected handle table"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint64_t,
    slime_cap_ws_wsframe_consumed,
    (uint64_t h),
    "no pointer parameters or return; all values passed by value",
    "void getter; invalid/NULL handle yields zero/empty output or no-op; no error code; never unwinds",
    "any thread; pure request/response helpers or mutex-protected handle table"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint8_t,
    slime_cap_ws_wsframe_fin,
    (uint64_t h),
    "no pointer parameters or return; all values passed by value",
    "void getter; invalid/NULL handle yields zero/empty output or no-op; no error code; never unwinds",
    "any thread; pure request/response helpers or mutex-protected handle table"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    int32_t,
    slime_cap_ws_wsframe_free,
    (uint64_t h),
    "no pointer parameters or return; all values passed by value",
    "void getter; invalid/NULL handle yields zero/empty output or no-op; no error code; never unwinds",
    "any thread; pure request/response helpers or mutex-protected handle table"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_ws_wsframe_opcode,
    (uint64_t h),
    "no pointer parameters or return; all values passed by value",
    "returns status/handle/value; error statuses use SLIME_HTTP_V1_* negative codes as int32_t or 0 on success where documented; never unwinds",
    "any thread; pure request/response helpers or mutex-protected handle table"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    void,
    slime_cap_ws_wsframe_payload,
    (uint64_t h, const uint8_t **out_ptr, uint64_t *out_len),
    "out_ptr=owned_out_transfer (callee allocates/writes; caller owns and releases via matching free/destroy API); out_len=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "void getter; invalid/NULL handle yields zero/empty output or no-op; no error code; never unwinds",
    "any thread; pure request/response helpers or mutex-protected handle table"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    int32_t,
    slime_cap_ws_wssession_close,
    (uint64_t h),
    "no pointer parameters or return; all values passed by value",
    "void getter; invalid/NULL handle yields zero/empty output or no-op; no error code; never unwinds",
    "any thread; pure request/response helpers or mutex-protected handle table"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    int32_t,
    slime_cap_ws_wssession_close_frame,
    (uint64_t h, uint32_t code, uint8_t **out_buf, uint64_t *out_len),
    "out_buf=owned_out_transfer (callee allocates/writes; caller owns and releases via matching free/destroy API); out_len=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "void getter; invalid/NULL handle yields zero/empty output or no-op; no error code; never unwinds",
    "any thread; pure request/response helpers or mutex-protected handle table"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint64_t,
    slime_fnv1a64,
    (const void *data, size_t len),
    "data=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership)",
    "returns value/count/length only (0 or documented sentinel when absent); no error code; never unwinds",
    "any thread; pure or process/static data"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_http_v1_abi_version,
    (void),
    "no pointer parameters or return; all values passed by value",
    "returns SLIME_HTTP_V1_OK(0) or negative code (-1 INCOMPLETE,-2 MALFORMED,-3 HEADER_LIMIT,-4 BODY_LIMIT,-5 DEADLINE,-6 BUFFER_SMALL,-7 INVALID_ARG,-8 STALE_HANDLE,-9 PROTOCOL,-10 INVALID_UTF8,-11 LIMIT,-255 PANIC); never unwinds",
    "any thread unless sharing provider/context; see pointer ownership"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    slime_http_config_v1_t,
    slime_http_v1_config_default,
    (void),
    "no pointer parameters or return; all values passed by value",
    "returns SLIME_HTTP_V1_OK(0) or negative code (-1 INCOMPLETE,-2 MALFORMED,-3 HEADER_LIMIT,-4 BODY_LIMIT,-5 DEADLINE,-6 BUFFER_SMALL,-7 INVALID_ARG,-8 STALE_HANDLE,-9 PROTOCOL,-10 INVALID_UTF8,-11 LIMIT,-255 PANIC); never unwinds",
    "any thread unless sharing provider/context; see pointer ownership"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    int32_t,
    slime_http_v1_encode_response,
    (uint16_t status, const uint8_t *reason_ptr, size_t reason_len, const slime_http_header_kv_t *headers_ptr, size_t header_count, const uint8_t *body_ptr, size_t body_len, uint32_t flags, uint8_t *out_buf, size_t out_cap, size_t *out_written),
    "reason_ptr=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); headers_ptr=borrowed_in (read-only pointer to slime_http_header_kv_t; caller retains ownership for the call); body_ptr=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out_buf=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_written=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns SLIME_HTTP_V1_OK(0) or negative code (-1 INCOMPLETE,-2 MALFORMED,-3 HEADER_LIMIT,-4 BODY_LIMIT,-5 DEADLINE,-6 BUFFER_SMALL,-7 INVALID_ARG,-8 STALE_HANDLE,-9 PROTOCOL,-10 INVALID_UTF8,-11 LIMIT,-255 PANIC); never unwinds",
    "any thread unless sharing provider/context; see pointer ownership"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    int32_t,
    slime_http_v1_parse_request,
    (const slime_http_config_v1_t *cfg, const uint8_t *in_buf, size_t in_len, uint64_t elapsed_ns, slime_http_req_meta_v1_t *out_meta, slime_http_header_span_v1_t *out_headers, size_t max_headers_out, uint8_t *out_body, size_t body_cap),
    "cfg=borrowed_in (read-only pointer to slime_http_config_v1_t; caller retains ownership for the call); in_buf=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out_meta=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership); out_headers=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_body=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns SLIME_HTTP_V1_OK(0) or negative code (-1 INCOMPLETE,-2 MALFORMED,-3 HEADER_LIMIT,-4 BODY_LIMIT,-5 DEADLINE,-6 BUFFER_SMALL,-7 INVALID_ARG,-8 STALE_HANDLE,-9 PROTOCOL,-10 INVALID_UTF8,-11 LIMIT,-255 PANIC); never unwinds",
    "any thread unless sharing provider/context; see pointer ownership"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    int32_t,
    slime_http_v1_parse_response,
    (const slime_http_config_v1_t *cfg, const uint8_t *in_buf, size_t in_len, uint16_t *out_status, uint32_t *out_flags, size_t *out_consumed, slime_http_header_span_v1_t *out_headers, size_t max_headers_out, size_t *out_header_count, uint8_t *out_body, size_t body_cap, size_t *out_body_len),
    "cfg=borrowed_in (read-only pointer to slime_http_config_v1_t; caller retains ownership for the call); in_buf=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out_status=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_flags=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_consumed=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_headers=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_header_count=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_body=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_body_len=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns SLIME_HTTP_V1_OK(0) or negative code (-1 INCOMPLETE,-2 MALFORMED,-3 HEADER_LIMIT,-4 BODY_LIMIT,-5 DEADLINE,-6 BUFFER_SMALL,-7 INVALID_ARG,-8 STALE_HANDLE,-9 PROTOCOL,-10 INVALID_UTF8,-11 LIMIT,-255 PANIC); never unwinds",
    "any thread unless sharing provider/context; see pointer ownership"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    int32_t,
    slime_http_v1_parse_response_eof,
    (const slime_http_config_v1_t *cfg, const uint8_t *in_buf, size_t in_len, uint16_t *out_status, uint32_t *out_flags, size_t *out_consumed, slime_http_header_span_v1_t *out_headers, size_t max_headers_out, size_t *out_header_count, uint8_t *out_body, size_t body_cap, size_t *out_body_len),
    "cfg=borrowed_in (read-only pointer to slime_http_config_v1_t; caller retains ownership for the call); in_buf=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out_status=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_flags=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_consumed=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_headers=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_header_count=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_body=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_body_len=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns SLIME_HTTP_V1_OK(0) or negative code (-1 INCOMPLETE,-2 MALFORMED,-3 HEADER_LIMIT,-4 BODY_LIMIT,-5 DEADLINE,-6 BUFFER_SMALL,-7 INVALID_ARG,-8 STALE_HANDLE,-9 PROTOCOL,-10 INVALID_UTF8,-11 LIMIT,-255 PANIC); never unwinds",
    "any thread unless sharing provider/context; see pointer ownership"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    void,
    slime_io_destroy,
    (slime_io_t *io),
    "io=borrowed_struct_released (callee releases internal resources; caller owns struct storage; do not reuse without init)",
    "no error return; invalid arguments no-op or trap only as header documents; never unwinds",
    "caller thread after all provider users stop"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    void,
    slime_io_free_buf,
    (uint8_t *buf),
    "buf=owned_consumed (callee frees/releases; caller must not use pointer after)",
    "no error return; invalid arguments no-op or trap only as header documents; never unwinds",
    "any thread; frees buffer allocated by provider"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    void,
    slime_io_free_names,
    (char **names, size_t count),
    "names=owned_consumed (callee frees/releases; caller must not use pointer after)",
    "no error return; invalid arguments no-op or trap only as header documents; never unwinds",
    "any thread; frees names array returned by provider"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    slime_io_err_t,
    slime_io_os_init,
    (slime_io_t *io),
    "io=borrowed_opaque (caller-owned slime_io_t borrowed for this call; callee does not free)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "caller thread; returns new io provider context, not shared without external locking"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    const char *,
    slime_io_os_reactor_name,
    (const slime_io_t *io),
    "return=borrowed_static (valid for process lifetime; do not free); io=borrowed_in (read-only pointer to slime_io_t; caller retains ownership for the call)",
    "returns value or SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread; pure or process/static data"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint64_t,
    slime_io_v1_clock_deadline_after_ns,
    (uint64_t now_ns, uint64_t duration_ns),
    "no pointer parameters or return; all values passed by value",
    "returns time/deadline/expiry value only; no error code; never unwinds",
    "caller-synchronized per slime_io_t (provider state is not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    int,
    slime_io_v1_clock_is_expired,
    (uint64_t now_ns, uint64_t deadline_ns),
    "no pointer parameters or return; all values passed by value",
    "returns time/deadline/expiry value only; no error code; never unwinds",
    "caller-synchronized per slime_io_t (provider state is not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint64_t,
    slime_io_v1_clock_now_ns,
    (void),
    "no pointer parameters or return; all values passed by value",
    "returns time/deadline/expiry value only; no error code; never unwinds",
    "caller-synchronized per slime_io_t (provider state is not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    slime_io_err_t,
    slime_io_v1_fs_create_denied,
    (slime_io_v1_fs_t **out_fs),
    "out_fs=owned_out_transfer (callee allocates/writes; caller owns and releases via matching free/destroy API)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (returns new fs context; destroy after users stop)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    slime_io_err_t,
    slime_io_v1_fs_create_rooted,
    (const char *root_dir, int readonly, size_t max_open_handles, slime_io_v1_fs_t **out_fs),
    "root_dir=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership); out_fs=owned_out_transfer (callee allocates/writes; caller owns and releases via matching free/destroy API)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (returns new fs context; destroy after users stop)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    void,
    slime_io_v1_fs_destroy,
    (slime_io_v1_fs_t *fs),
    "fs=owned_consumed (callee frees/releases; caller must not use pointer after)",
    "no error return; invalid arguments no-op or trap only as header documents; never unwinds",
    "caller thread after all fs users stop"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    slime_io_err_t,
    slime_io_v1_fs_file_close,
    (slime_io_v1_fs_t *fs, uint64_t handle),
    "fs=borrowed_opaque (caller-owned slime_io_v1_fs_t borrowed for this call; callee does not free)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (fs object internal mutex); destroy only after concurrent calls stop"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    slime_io_err_t,
    slime_io_v1_fs_file_read,
    (slime_io_v1_fs_t *fs, uint64_t handle, uint8_t *buf, size_t cap, size_t *out_read),
    "fs=borrowed_opaque (caller-owned slime_io_v1_fs_t borrowed for this call; callee does not free); buf=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_read=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (fs object internal mutex); destroy only after concurrent calls stop"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    slime_io_err_t,
    slime_io_v1_fs_file_sync,
    (slime_io_v1_fs_t *fs, uint64_t handle),
    "fs=borrowed_opaque (caller-owned slime_io_v1_fs_t borrowed for this call; callee does not free)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (fs object internal mutex); destroy only after concurrent calls stop"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    slime_io_err_t,
    slime_io_v1_fs_file_write,
    (slime_io_v1_fs_t *fs, uint64_t handle, const uint8_t *data, size_t len, size_t *out_written),
    "fs=borrowed_opaque (caller-owned slime_io_v1_fs_t borrowed for this call; callee does not free); data=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out_written=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (fs object internal mutex); destroy only after concurrent calls stop"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    size_t,
    slime_io_v1_fs_live_handles,
    (const slime_io_v1_fs_t *fs),
    "fs=borrowed_in (read-only pointer to slime_io_v1_fs_t; caller retains ownership for the call)",
    "returns value/count/length only (0 or documented sentinel when absent); no error code; never unwinds",
    "any thread (fs internal mutex)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    slime_io_err_t,
    slime_io_v1_fs_mkdir_all,
    (slime_io_v1_fs_t *fs, const char *rel_dir),
    "fs=borrowed_opaque (caller-owned slime_io_v1_fs_t borrowed for this call; callee does not free); rel_dir=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (fs object internal mutex); destroy only after concurrent calls stop"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    slime_io_err_t,
    slime_io_v1_fs_open,
    (slime_io_v1_fs_t *fs, const char *rel_path, uint32_t mode_flags, uint64_t *out_handle),
    "fs=borrowed_opaque (caller-owned slime_io_v1_fs_t borrowed for this call; callee does not free); rel_path=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership); out_handle=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (fs object internal mutex); destroy only after concurrent calls stop"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    slime_io_err_t,
    slime_io_v1_fs_read_dir,
    (slime_io_v1_fs_t *fs, const char *rel_dir, char ***out_names, size_t *out_count),
    "fs=borrowed_opaque (caller-owned slime_io_v1_fs_t borrowed for this call; callee does not free); rel_dir=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership); out_names=owned_out_transfer (callee allocates names array; release with slime_io_free_names); out_count=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (fs object internal mutex); destroy only after concurrent calls stop"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    slime_io_err_t,
    slime_io_v1_fs_remove,
    (slime_io_v1_fs_t *fs, const char *rel_path),
    "fs=borrowed_opaque (caller-owned slime_io_v1_fs_t borrowed for this call; callee does not free); rel_path=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (fs object internal mutex); destroy only after concurrent calls stop"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    slime_io_err_t,
    slime_io_v1_fs_rename,
    (slime_io_v1_fs_t *fs, const char *from_rel, const char *to_rel),
    "fs=borrowed_opaque (caller-owned slime_io_v1_fs_t borrowed for this call; callee does not free); from_rel=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership); to_rel=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (fs object internal mutex); destroy only after concurrent calls stop"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    slime_io_err_t,
    slime_io_v1_fs_stat,
    (slime_io_v1_fs_t *fs, const char *rel_path, slime_fs_meta_t *out_meta),
    "fs=borrowed_opaque (caller-owned slime_io_v1_fs_t borrowed for this call; callee does not free); rel_path=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership); out_meta=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (fs object internal mutex); destroy only after concurrent calls stop"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    slime_io_err_t,
    slime_io_v1_fs_sync_dir,
    (slime_io_v1_fs_t *fs, const char *rel_dir),
    "fs=borrowed_opaque (caller-owned slime_io_v1_fs_t borrowed for this call; callee does not free); rel_dir=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (fs object internal mutex); destroy only after concurrent calls stop"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    slime_io_err_t,
    slime_io_v1_fs_write_atomic,
    (slime_io_v1_fs_t *fs, const char *rel_path, const uint8_t *data, uint64_t len),
    "fs=borrowed_opaque (caller-owned slime_io_v1_fs_t borrowed for this call; callee does not free); rel_path=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership); data=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (fs object internal mutex); destroy only after concurrent calls stop"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    slime_io_err_t,
    slime_net_v1_create_denied,
    (slime_net_v1_t **out_net),
    "out_net=owned_out_transfer (callee allocates/writes; caller owns and releases via matching free/destroy API)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (returns new net context; destroy after users stop)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    slime_io_err_t,
    slime_net_v1_create_loopback,
    (size_t max_connections, slime_net_v1_t **out_net),
    "out_net=owned_out_transfer (callee allocates/writes; caller owns and releases via matching free/destroy API)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (returns new net context; destroy after users stop)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    slime_io_err_t,
    slime_net_v1_create_with_grant,
    (const char *grant_spec, size_t max_connections, slime_net_v1_t **out_net),
    "grant_spec=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership); out_net=owned_out_transfer (callee allocates/writes; caller owns and releases via matching free/destroy API)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (returns new net context; destroy after users stop)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    slime_io_err_t,
    slime_net_v1_create_with_grant_dynamic,
    (const char *grant_spec, size_t initial_cap, size_t hard_cap, slime_net_v1_t **out_net),
    "grant_spec=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership); out_net=owned_out_transfer (callee allocates/writes; caller owns and releases via matching free/destroy API)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (returns new net context; destroy after users stop)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    void,
    slime_net_v1_destroy,
    (slime_net_v1_t *net),
    "net=owned_consumed (callee frees/releases; caller must not use pointer after)",
    "no error return; invalid arguments no-op or trap only as header documents; never unwinds",
    "caller thread after all net users stop"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    int,
    slime_net_v1_internal_stream_fd,
    (slime_net_v1_t *net, uint64_t stream),
    "net=borrowed_opaque (caller-owned slime_net_v1_t borrowed for this call; callee does not free)",
    "returns value or SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (net/listener/stream internal mutex); destroy only after concurrent calls stop"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    slime_io_err_t,
    slime_net_v1_listener_close,
    (slime_net_v1_t *net, uint64_t listener),
    "net=borrowed_opaque (caller-owned slime_net_v1_t borrowed for this call; callee does not free)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (net/listener/stream internal mutex); destroy only after concurrent calls stop"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    size_t,
    slime_net_v1_live_listeners,
    (const slime_net_v1_t *net),
    "net=borrowed_in (read-only pointer to slime_net_v1_t; caller retains ownership for the call)",
    "returns value/count/length only (0 or documented sentinel when absent); no error code; never unwinds",
    "any thread (net/listener/stream internal mutex); destroy only after concurrent calls stop"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    size_t,
    slime_net_v1_live_streams,
    (const slime_net_v1_t *net),
    "net=borrowed_in (read-only pointer to slime_net_v1_t; caller retains ownership for the call)",
    "returns value/count/length only (0 or documented sentinel when absent); no error code; never unwinds",
    "any thread (net/listener/stream internal mutex); destroy only after concurrent calls stop"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    void,
    slime_net_v1_set_signal_wake_hook,
    (slime_net_signal_wake_fn hook),
    "no pointer parameters or return; all values passed by value",
    "no error return; invalid arguments no-op or trap only as header documents; never unwinds",
    "any thread (atomic global hook update)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    void,
    slime_net_v1_set_wait_hook,
    (slime_net_wait_fn hook),
    "no pointer parameters or return; all values passed by value",
    "no error return; invalid arguments no-op or trap only as header documents; never unwinds",
    "any thread (atomic global hook update)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    void,
    slime_net_v1_set_wait_many_hook,
    (slime_net_wait_many_fn hook),
    "no pointer parameters or return; all values passed by value",
    "no error return; invalid arguments no-op or trap only as header documents; never unwinds",
    "any thread (atomic global hook update)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    size_t,
    slime_net_v1_stream_capacity,
    (const slime_net_v1_t *net),
    "net=borrowed_in (read-only pointer to slime_net_v1_t; caller retains ownership for the call)",
    "returns value/count/length only (0 when net is NULL); no error code; never unwinds",
    "any thread (atomic slot capacity load)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    slime_io_err_t,
    slime_net_v1_tcp_accept,
    (slime_net_v1_t *net, uint64_t listener, uint64_t deadline_ns, uint64_t *out_stream, slime_sockaddr_t *out_peer),
    "net=borrowed_opaque (caller-owned slime_net_v1_t borrowed for this call; callee does not free); out_stream=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership); out_peer=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (net/listener/stream internal mutex); destroy only after concurrent calls stop"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    slime_io_err_t,
    slime_net_v1_tcp_close,
    (slime_net_v1_t *net, uint64_t stream),
    "net=borrowed_opaque (caller-owned slime_net_v1_t borrowed for this call; callee does not free)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (net/listener/stream internal mutex); destroy only after concurrent calls stop"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    slime_io_err_t,
    slime_net_v1_tcp_connect,
    (slime_net_v1_t *net, slime_sockaddr_t addr, uint64_t deadline_ns, uint64_t *out_stream),
    "net=borrowed_opaque (caller-owned slime_net_v1_t borrowed for this call; callee does not free); out_stream=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (net/listener/stream internal mutex); destroy only after concurrent calls stop"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    slime_io_err_t,
    slime_net_v1_tcp_connect_host,
    (slime_net_v1_t *net, const char *host, size_t host_len, uint32_t port, uint64_t deadline_ns, uint64_t *out_stream),
    "net=borrowed_opaque (caller-owned slime_net_v1_t borrowed for this call; callee does not free); host=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership); out_stream=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (net/listener/stream internal mutex); destroy only after concurrent calls stop"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    slime_io_err_t,
    slime_net_v1_tcp_connect_host_phased,
    (slime_net_v1_t *net, const char *host, size_t host_len, uint32_t port, uint64_t dns_deadline_ns, uint64_t connect_timeout_ns, uint64_t *out_stream),
    "net=borrowed_opaque (caller-owned slime_net_v1_t borrowed for this call; callee does not free); host=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership); out_stream=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (net/listener/stream internal mutex); destroy only after concurrent calls stop"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    slime_io_err_t,
    slime_net_v1_resolve_host,
    (slime_net_v1_t *net, const char *host, size_t host_len, slime_sockaddr_t *out_addr),
    "net=borrowed_opaque (caller-owned slime_net_v1_t borrowed for this call; callee does not free); host=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out_addr=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (net/listener/stream internal mutex); destroy only after concurrent calls stop"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    slime_io_err_t,
    slime_net_v1_tcp_connect_host_with_addrs,
    (slime_net_v1_t *net, const char *host, size_t host_len, uint32_t port, const struct sockaddr_storage *addrs, size_t addr_count, uint64_t deadline_ns, uint64_t *out_stream),
    "net=borrowed_opaque (caller-owned slime_net_v1_t borrowed for this call; callee does not free); host=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership); addrs=borrowed_in (read-only pointer to sockaddr_storage; caller retains ownership for the call); out_stream=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (net/listener/stream internal mutex); destroy only after concurrent calls stop"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    slime_io_err_t,
    slime_net_v1_tcp_listen,
    (slime_net_v1_t *net, slime_sockaddr_t addr, uint64_t *out_listener, slime_sockaddr_t *out_bound),
    "net=borrowed_opaque (caller-owned slime_net_v1_t borrowed for this call; callee does not free); out_listener=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership); out_bound=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (net/listener/stream internal mutex); destroy only after concurrent calls stop"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    slime_io_err_t,
    slime_net_v1_tcp_listen_addr,
    (slime_net_v1_t *net, const char *addr_str, size_t addr_len, uint64_t *out_listener, slime_sockaddr_t *out_bound),
    "net=borrowed_opaque (caller-owned slime_net_v1_t borrowed for this call; callee does not free); addr_str=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership); out_listener=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership); out_bound=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (net/listener/stream internal mutex); destroy only after concurrent calls stop"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    slime_io_err_t,
    slime_net_v1_tcp_local_addr,
    (const slime_net_v1_t *net, uint64_t listener, slime_sockaddr_t *out_addr),
    "net=borrowed_in (read-only pointer to slime_net_v1_t; caller retains ownership for the call); out_addr=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (net/listener/stream internal mutex); destroy only after concurrent calls stop"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    slime_io_err_t,
    slime_net_v1_tcp_peer_addr,
    (const slime_net_v1_t *net, uint64_t stream, slime_sockaddr_t *out_addr),
    "net=borrowed_in (read-only pointer to slime_net_v1_t; caller retains ownership for the call); out_addr=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (net/listener/stream internal mutex); destroy only after concurrent calls stop"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    slime_io_err_t,
    slime_net_v1_tcp_poll_ready,
    (slime_net_v1_t *net, uint64_t stream, uint32_t interest, uint64_t deadline_ns, uint32_t *out_events),
    "net=borrowed_opaque (caller-owned slime_net_v1_t borrowed for this call; callee does not free); out_events=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (net/listener/stream internal mutex); destroy only after concurrent calls stop"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    slime_io_err_t,
    slime_net_v1_tcp_read,
    (slime_net_v1_t *net, uint64_t stream, uint8_t *buf, size_t cap, uint64_t deadline_ns, size_t *out_read),
    "net=borrowed_opaque (caller-owned slime_net_v1_t borrowed for this call; callee does not free); buf=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_read=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (net/listener/stream internal mutex); destroy only after concurrent calls stop"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    slime_io_err_t,
    slime_net_v1_tcp_reset,
    (slime_net_v1_t *net, uint64_t stream),
    "net=borrowed_opaque (caller-owned slime_net_v1_t borrowed for this call; callee does not free)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (net/listener/stream internal mutex); destroy only after concurrent calls stop"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    slime_io_err_t,
    slime_net_v1_tcp_shutdown_write,
    (slime_net_v1_t *net, uint64_t stream),
    "net=borrowed_opaque (caller-owned slime_net_v1_t borrowed for this call; callee does not free)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (net/listener/stream internal mutex); destroy only after concurrent calls stop"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    slime_io_err_t,
    slime_net_v1_tcp_write,
    (slime_net_v1_t *net, uint64_t stream, const uint8_t *buf, size_t len, uint64_t deadline_ns, size_t *out_written),
    "net=borrowed_opaque (caller-owned slime_net_v1_t borrowed for this call; callee does not free); buf=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_written=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (net/listener/stream internal mutex); destroy only after concurrent calls stop"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    slime_io_err_t,
    slime_net_v1_wait_probe,
    (slime_net_v1_t *net, uint64_t listener, const uint64_t *conns, size_t conn_count, uint32_t *out_kind, uint64_t *out_stream, uint64_t *out_ready_indices, size_t ready_cap, size_t *out_ready_count, int *out_fds, short *out_events, size_t fds_cap, size_t *out_fd_count, int *out_ready_flag),
    "net=borrowed_opaque (caller-owned slime_net_v1_t borrowed for this call; callee does not free); conns=borrowed_in (read-only pointer to uint64_t; caller retains ownership for the call); out_kind=borrowed_out (caller-owned scalar written for this call; caller keeps ownership); out_stream=borrowed_out (caller-owned scalar written for this call; caller keeps ownership); out_ready_indices=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_ready_count=borrowed_out (caller-owned scalar written for this call; caller keeps ownership); out_fds=borrowed_out (optional caller-owned array of descriptors); out_events=borrowed_out (optional caller-owned array of event masks); out_fd_count=borrowed_out (optional caller-owned scalar); out_ready_flag=borrowed_out (caller-owned scalar written for this call; caller keeps ownership)",
    "returns SLIME_IO_OK(0) or SLIME_IO_ERR_* code (invalid input, stale handle, closed, io error); never unwinds",
    "any thread (acquires slot locks internally and releases before return)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    slime_io_err_t,
    slime_net_v1_wait,
    (slime_net_v1_t *net, uint64_t listener, const uint64_t *conns, size_t conn_count, const slime_wait_chan_t *chan, uint64_t deadline_ns, uint32_t *out_kind, uint64_t *out_stream, uint64_t *out_ready_indices, size_t ready_cap, size_t *out_ready_count, void *out_msg),
    "net=borrowed_opaque (caller-owned slime_net_v1_t borrowed for this call; callee does not free); conns=borrowed_in (read-only pointer to uint64_t; caller retains ownership for the call); chan=borrowed_in (read-only pointer to slime_wait_chan_t; caller retains ownership for the call); out_kind=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership); out_stream=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership); out_ready_indices=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_ready_count=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership); out_msg=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (net internal locks; parks caller fiber when task hook active)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    double,
    slime_rng_next_f64,
    (slime_rng_t *rng),
    "rng=borrowed_opaque (caller-owned slime_rng_t borrowed for this call; callee does not free)",
    "returns value/count/length only (0 or documented sentinel when absent); no error code; never unwinds",
    "single thread per slime_rng_t (caller-owned mutable state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint64_t,
    slime_rng_next_u64,
    (slime_rng_t *rng),
    "rng=borrowed_opaque (caller-owned slime_rng_t borrowed for this call; callee does not free)",
    "returns value/count/length only (0 or documented sentinel when absent); no error code; never unwinds",
    "single thread per slime_rng_t (caller-owned mutable state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    void,
    slime_rng_seed,
    (slime_rng_t *rng, uint64_t seed),
    "rng=borrowed_opaque (caller-owned slime_rng_t borrowed for this call; callee does not free)",
    "no error return; invalid arguments no-op or trap only as header documents; never unwinds",
    "single thread per slime_rng_t (caller-owned mutable state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    int32_t,
    slime_ws_v1_accept_key,
    (const uint8_t *key_ptr, size_t key_len, uint8_t *out_buf, size_t out_cap, size_t *out_written),
    "key_ptr=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out_buf=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_written=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns SLIME_HTTP_V1_OK(0) or negative code (-1 INCOMPLETE,-2 MALFORMED,-3 HEADER_LIMIT,-4 BODY_LIMIT,-5 DEADLINE,-6 BUFFER_SMALL,-7 INVALID_ARG,-8 STALE_HANDLE,-9 PROTOCOL,-10 INVALID_UTF8,-11 LIMIT,-255 PANIC); never unwinds",
    "any thread unless sharing provider/context; see pointer ownership"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    int32_t,
    slime_ws_v1_decode_frame,
    (const uint8_t *in_buf, size_t in_len, uint8_t is_server, size_t max_msg_bytes, slime_ws_frame_meta_v1_t *out_meta, uint8_t *out_payload, size_t payload_cap),
    "in_buf=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out_meta=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership); out_payload=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns SLIME_HTTP_V1_OK(0) or negative code (-1 INCOMPLETE,-2 MALFORMED,-3 HEADER_LIMIT,-4 BODY_LIMIT,-5 DEADLINE,-6 BUFFER_SMALL,-7 INVALID_ARG,-8 STALE_HANDLE,-9 PROTOCOL,-10 INVALID_UTF8,-11 LIMIT,-255 PANIC); never unwinds",
    "any thread unless sharing provider/context; see pointer ownership"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    int32_t,
    slime_ws_v1_encode_frame,
    (uint8_t fin, uint8_t opcode, const uint8_t *payload_ptr, size_t payload_len, uint8_t has_mask, const uint8_t *mask_key, uint8_t *out_buf, size_t out_cap, size_t *out_written),
    "payload_ptr=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); mask_key=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out_buf=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_written=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns SLIME_HTTP_V1_OK(0) or negative code (-1 INCOMPLETE,-2 MALFORMED,-3 HEADER_LIMIT,-4 BODY_LIMIT,-5 DEADLINE,-6 BUFFER_SMALL,-7 INVALID_ARG,-8 STALE_HANDLE,-9 PROTOCOL,-10 INVALID_UTF8,-11 LIMIT,-255 PANIC); never unwinds",
    "any thread unless sharing provider/context; see pointer ownership"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    int32_t,
    slime_ws_v1_server_upgrade,
    (const uint8_t *req_ptr, size_t req_len, size_t max_header_bytes, uint8_t *out_resp, size_t out_cap, size_t *out_written, size_t *out_consumed),
    "req_ptr=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out_resp=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_written=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership); out_consumed=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns SLIME_HTTP_V1_OK(0) or negative code (-1 INCOMPLETE,-2 MALFORMED,-3 HEADER_LIMIT,-4 BODY_LIMIT,-5 DEADLINE,-6 BUFFER_SMALL,-7 INVALID_ARG,-8 STALE_HANDLE,-9 PROTOCOL,-10 INVALID_UTF8,-11 LIMIT,-255 PANIC); never unwinds",
    "any thread unless sharing provider/context; see pointer ownership"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    int32_t,
    slime_ws_v1_session_close_frame,
    (uint64_t handle, uint16_t code, uint8_t *out_buf, size_t out_cap, size_t *out_written),
    "out_buf=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_written=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns SLIME_HTTP_V1_OK(0) or negative code (-1 INCOMPLETE,-2 MALFORMED,-3 HEADER_LIMIT,-4 BODY_LIMIT,-5 DEADLINE,-6 BUFFER_SMALL,-7 INVALID_ARG,-8 STALE_HANDLE,-9 PROTOCOL,-10 INVALID_UTF8,-11 LIMIT,-255 PANIC); never unwinds",
    "any thread unless sharing provider/context; see pointer ownership"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    int32_t,
    slime_ws_v1_session_destroy,
    (uint64_t handle),
    "no pointer parameters or return; all values passed by value",
    "returns SLIME_HTTP_V1_OK(0) or negative code (-1 INCOMPLETE,-2 MALFORMED,-3 HEADER_LIMIT,-4 BODY_LIMIT,-5 DEADLINE,-6 BUFFER_SMALL,-7 INVALID_ARG,-8 STALE_HANDLE,-9 PROTOCOL,-10 INVALID_UTF8,-11 LIMIT,-255 PANIC); never unwinds",
    "any thread unless sharing provider/context; see pointer ownership"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    int32_t,
    slime_ws_v1_session_open,
    (size_t max_msg_bytes, size_t max_queued_bytes, uint64_t *out_handle),
    "out_handle=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns SLIME_HTTP_V1_OK(0) or negative code (-1 INCOMPLETE,-2 MALFORMED,-3 HEADER_LIMIT,-4 BODY_LIMIT,-5 DEADLINE,-6 BUFFER_SMALL,-7 INVALID_ARG,-8 STALE_HANDLE,-9 PROTOCOL,-10 INVALID_UTF8,-11 LIMIT,-255 PANIC); never unwinds",
    "any thread unless sharing provider/context; see pointer ownership"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    int32_t,
    slime_ws_v1_verify_client_upgrade,
    (const uint8_t *resp_ptr, size_t resp_len, const uint8_t *key_ptr, size_t key_len, size_t max_header_bytes, size_t *out_consumed),
    "resp_ptr=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); key_ptr=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out_consumed=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns SLIME_HTTP_V1_OK(0) or negative code (-1 INCOMPLETE,-2 MALFORMED,-3 HEADER_LIMIT,-4 BODY_LIMIT,-5 DEADLINE,-6 BUFFER_SMALL,-7 INVALID_ARG,-8 STALE_HANDLE,-9 PROTOCOL,-10 INVALID_UTF8,-11 LIMIT,-255 PANIC); never unwinds",
    "any thread unless sharing provider/context; see pointer ownership"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_process_child_kill,
    (uint64_t scope_h, uint64_t child_h, uint64_t grace_ms),
    "no pointer parameters or return; all values passed by value",
    "returns SLIME_CHILD_OK(0) or SLIME_CHILD_ERR_* (NOT_FOUND/INVALID/IO/TIMED_OUT); never unwinds",
    "any thread (synchronized via scope table lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_process_child_scope_close,
    (uint64_t scope_h, uint64_t grace_ms),
    "no pointer parameters or return; all values passed by value",
    "returns SLIME_CHILD_OK(0) or SLIME_CHILD_ERR_NOT_FOUND(1); terminates all children before closing; never unwinds",
    "any thread (synchronized via scope table lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_process_child_scope_open,
    (uint64_t *out_h),
    "out_h=borrowed_out (caller-owned generational scope handle output)",
    "returns SLIME_CHILD_OK(0), SLIME_CHILD_ERR_INVALID(9) on NULL, or 14 (LimitExceeded); never unwinds",
    "any thread (synchronized via scope table lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_process_child_spawn,
    (uint64_t scope_h, const uint8_t *cmd, uint64_t cmd_len, const uint8_t *args_nul, uint64_t args_len, uint64_t *out_child_h),
    "cmd=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); args_nul=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out_child_h=borrowed_out (caller-owned 1-based child ID output)",
    "returns SLIME_CHILD_OK(0) or SLIME_CHILD_ERR_INVALID(9)/IO(8)/NOT_FOUND(1)/CLOSED(15); rejects NUL in cmd; never unwinds",
    "any thread (synchronized via scope table lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    int32_t,
    slime_cap_process_child_pipe_exit_code,
    (uint64_t h),
    "no pointer parameters or return; all values passed by value",
    "returns child exit code or -1 if pipe handle is invalid/freed; never unwinds",
    "any thread (synchronized via pipe table lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_process_child_pipe_free,
    (uint64_t h),
    "no pointer parameters or return; all values passed by value",
    "returns SLIME_CHILD_OK(0) or SLIME_CHILD_ERR_NOT_FOUND(1); never unwinds",
    "any thread (synchronized via pipe table lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    void,
    slime_cap_process_child_pipe_stderr,
    (uint64_t h, const uint8_t **out_ptr, uint64_t *out_len),
    "out_ptr=owned_out_transfer (callee mallocs copy of stderr bytes or sets NULL; release with slime_cap_process_free_buf); out_len=borrowed_out (caller-owned byte count output)",
    "no error return; NULL out_ptr/out_len no-op, invalid handle writes NULL/0; never unwinds",
    "any thread (synchronized via pipe table lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    void,
    slime_cap_process_child_pipe_stdout,
    (uint64_t h, const uint8_t **out_ptr, uint64_t *out_len),
    "out_ptr=owned_out_transfer (callee mallocs copy of stdout bytes or sets NULL; release with slime_cap_process_free_buf); out_len=borrowed_out (caller-owned byte count output)",
    "no error return; NULL out_ptr/out_len no-op, invalid handle writes NULL/0; never unwinds",
    "any thread (synchronized via pipe table lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_process_child_run_piped,
    (uint64_t scope_h, const uint8_t *cmd, uint64_t cmd_len, const uint8_t *args_nul, uint64_t args_len, const uint8_t *stdin_ptr, uint64_t stdin_len, uint64_t timeout_ms, uint64_t max_bytes, uint64_t *out_pipe_h),
    "cmd=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); args_nul=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); stdin_ptr=borrowed_bytes_in (optional read-only bytes valid for this call when stdin_len > 0); out_pipe_h=borrowed_out (caller-owned generational pipe handle output)",
    "returns SLIME_CHILD_OK(0), 10 (NotSupported on Win32), 14 (LimitExceeded), or SLIME_CHILD_ERR_INVALID(9)/NOT_FOUND(1)/TIMED_OUT(11)/IO(8); never unwinds",
    "any thread (synchronized via scope and pipe table locks)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_process_child_wait,
    (uint64_t scope_h, uint64_t child_h, uint64_t timeout_ms, int32_t *out_code),
    "out_code=borrowed_out (caller-owned exit code output)",
    "returns SLIME_CHILD_OK(0) or SLIME_CHILD_ERR_NOT_FOUND(1)/TIMED_OUT(11)/INVALID(9)/IO(8); never unwinds",
    "any thread (synchronized via scope table lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    void,
    slime_cap_process_install_signals,
    (uint32_t opts),
    "no pointer parameters or return; all values passed by value",
    "no error return; installs lifecycle handlers and optional net/record hooks; never unwinds",
    "process startup/main thread recommended (delegates to slime_lifecycle_install)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    void,
    slime_cap_process_mark_stopped,
    (uint32_t reason, int32_t exit_code, uint8_t timed_out, uint64_t completed, uint64_t cancelled),
    "no pointer parameters or return; all values passed by value",
    "no error return; records final shutdown state; never unwinds",
    "any thread (delegates to slime_lifecycle_mark_stopped)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_process_poll_signal,
    (void),
    "no pointer parameters or return; all values passed by value",
    "returns typed slime_signal_kind_t or SLIME_SIG_NONE(0); no error path",
    "any thread (lock-free/synchronized lifecycle queue)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    void,
    slime_cap_process_set_shutdown_phase,
    (uint32_t phase),
    "no pointer parameters or return; all values passed by value",
    "no error return; updates phase atomic; never unwinds",
    "any thread (atomic lifecycle phase)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_process_shutdown_count,
    (void),
    "no pointer parameters or return; all values passed by value",
    "returns count of shutdown signals observed; no error path",
    "any thread (atomic lifecycle counter)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint8_t,
    slime_cap_process_shutdown_escalated,
    (void),
    "no pointer parameters or return; all values passed by value",
    "returns 1 if shutdown escalated by repeated signal, 0 otherwise; no error path",
    "any thread (atomic lifecycle state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_process_shutdown_phase,
    (void),
    "no pointer parameters or return; all values passed by value",
    "returns current slime_shutdown_phase_t; no error path",
    "any thread (atomic lifecycle state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_process_shutdown_reason,
    (void),
    "no pointer parameters or return; all values passed by value",
    "returns current slime_exit_reason_t with timed_out=0; no error path",
    "any thread (atomic lifecycle state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_process_signal_count,
    (uint32_t sig),
    "no pointer parameters or return; all values passed by value",
    "returns count of observed signals matching sig (0 if unknown); no error path",
    "any thread (atomic lifecycle counter)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    int32_t,
    slime_cap_process_signal_wake_fd,
    (void),
    "no pointer parameters or return; all values passed by value",
    "returns non-blocking wake fd or -1 when unavailable; never unwinds",
    "any thread (atomic wake fd read)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_cap_process_wait_signal,
    (uint64_t timeout_ms),
    "no pointer parameters or return; all values passed by value",
    "returns typed slime_signal_kind_t or SLIME_SIG_NONE(0) on timeout; never unwinds",
    "any thread (blocks on lifecycle wake pipe/event)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    void,
    slime_child_scope_cancel_all,
    (slime_child_scope_t *scope, uint64_t grace_ms),
    "scope=borrowed_opaque (caller-owned slime_child_scope_t borrowed for this call; callee does not free)",
    "no error return; NULL scope no-op; never unwinds",
    "any thread (internally synchronized scope)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_child_scope_create,
    (slime_child_scope_t **out_scope),
    "out_scope=owned_out_transfer (callee writes newly allocated scope released via slime_child_scope_destroy)",
    "returns SLIME_CHILD_OK(0), SLIME_CHILD_ERR_INVALID(9) on NULL, or SLIME_CHILD_ERR_IO(8); never unwinds",
    "any thread (returns fresh isolated scope)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    void,
    slime_child_scope_destroy,
    (slime_child_scope_t *scope, uint64_t grace_ms),
    "scope=owned_consumed (terminates live children and frees scope; NULL safe)",
    "no error return; NULL safe; never unwinds",
    "single thread after all other callers stop using scope"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_child_scope_kill,
    (slime_child_scope_t *scope, uint64_t child_id, uint64_t grace_ms),
    "scope=borrowed_opaque (caller-owned slime_child_scope_t borrowed for this call; callee does not free)",
    "returns SLIME_CHILD_OK(0) or SLIME_CHILD_ERR_INVALID(9)/NOT_FOUND(1)/IO(8)/TIMED_OUT(11); never unwinds",
    "any thread (internally synchronized scope)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    int,
    slime_child_scope_make_pipe,
    (int fds[2], int nonblock),
    "fds=borrowed_out (caller-owned two-element fd pair output; caller closes both descriptors on success)",
    "returns 0 on success or -1 on OS pipe failure; never unwinds",
    "any thread (process-global pipe creation)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint64_t,
    slime_child_scope_now_ms,
    (void),
    "no pointer parameters or return; all values passed by value",
    "returns monotonic clock in milliseconds or 0 if unsupported; never unwinds",
    "any thread"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint64_t,
    slime_child_scope_pid,
    (slime_child_scope_t *scope, uint64_t child_id),
    "scope=borrowed_opaque (caller-owned slime_child_scope_t borrowed for this call; callee does not free)",
    "returns OS PID or 0 if invalid/reaped; never unwinds",
    "any thread (internally synchronized scope)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_child_scope_spawn,
    (slime_child_scope_t *scope, char *const argv[], char *const envp[], int in_fd, int out_fd, int err_fd, uint64_t *out_child_id),
    "scope=borrowed_opaque (caller-owned slime_child_scope_t borrowed for this call; callee does not free); argv=borrowed_in (NULL-terminated array of NUL-terminated UTF-8 strings); envp=borrowed_in (optional NULL-terminated environment array); out_child_id=borrowed_out (caller-owned 1-based child ID output)",
    "returns SLIME_CHILD_OK(0) or SLIME_CHILD_ERR_INVALID(9)/CLOSED(15)/IO(8); never unwinds",
    "any thread (internally synchronized scope)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_child_scope_wait,
    (slime_child_scope_t *scope, uint64_t child_id, uint64_t timeout_ms, int32_t *out_exit_code),
    "scope=borrowed_opaque (caller-owned slime_child_scope_t borrowed for this call; callee does not free); out_exit_code=borrowed_out (caller-owned exit status or 128+sig output)",
    "returns SLIME_CHILD_OK(0) or SLIME_CHILD_ERR_INVALID(9)/NOT_FOUND(1)/TIMED_OUT(11)/IO(8); never unwinds",
    "any thread (internally synchronized scope)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    void,
    slime_lifecycle_drain_wake,
    (void),
    "no pointer parameters or return; all values passed by value",
    "no error return; drains self-pipe/event; never unwinds",
    "any thread"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    int32_t,
    slime_lifecycle_exit_code,
    (uint32_t reason, int graceful_zero),
    "no pointer parameters or return; all values passed by value",
    "returns process exit code (0/124/137/128+sig); no error path",
    "any thread (pure mapping)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_lifecycle_exit_reason,
    (uint8_t timed_out),
    "no pointer parameters or return; all values passed by value",
    "returns slime_exit_reason_t derived from observed signals and timed_out; no error path",
    "any thread (atomic state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_lifecycle_first_shutdown_signal,
    (void),
    "no pointer parameters or return; all values passed by value",
    "returns first shutdown slime_signal_kind_t or SLIME_SIG_NONE(0); no error path",
    "any thread (atomic state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint8_t,
    slime_lifecycle_has_wake_signal,
    (void),
    "no pointer parameters or return; all values passed by value",
    "returns 1 if a wake signal is pending, 0 otherwise; no error path",
    "any thread (atomic state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    int,
    slime_lifecycle_install,
    (uint32_t opts),
    "no pointer parameters or return; all values passed by value",
    "returns 0 on success or negative errno/status on self-pipe/handler failure; never unwinds",
    "process startup/main thread only"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    void,
    slime_lifecycle_mark_stopped,
    (uint32_t reason, int32_t exit_code, uint8_t timed_out, uint64_t completed_tasks, uint64_t cancelled_tasks),
    "no pointer parameters or return; all values passed by value",
    "no error return; records stop report and unblocks close waiters; never unwinds",
    "any thread"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    void,
    slime_lifecycle_notify,
    (uint32_t sig),
    "no pointer parameters or return; all values passed by value",
    "no error return; records signal and wakes self-pipe; never unwinds",
    "any thread (async-signal-safe path)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint64_t,
    slime_lifecycle_now_ns,
    (void),
    "no pointer parameters or return; all values passed by value",
    "returns monotonic timestamp in nanoseconds (0 on clock failure); never unwinds",
    "any thread"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_lifecycle_phase,
    (void),
    "no pointer parameters or return; all values passed by value",
    "returns current slime_shutdown_phase_t; no error path",
    "any thread (atomic state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_lifecycle_poll_signal,
    (void),
    "no pointer parameters or return; all values passed by value",
    "returns next queued slime_signal_kind_t or SLIME_SIG_NONE(0); no error path",
    "any thread"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    const char *,
    slime_lifecycle_reason_name,
    (uint32_t reason),
    "return=borrowed_static (canonical static C string name)",
    "returns non-NULL static reason name; never unwinds",
    "any thread (pure lookup)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    void,
    slime_lifecycle_reset,
    (void),
    "no pointer parameters or return; all values passed by value",
    "no error return; restores handlers and clears state; never unwinds",
    "test-only single thread"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    int,
    slime_lifecycle_run_shutdown,
    (uint64_t limit_ns, int graceful_zero, const slime_shutdown_hooks_t *hooks, slime_shutdown_report_t *out_report),
    "hooks=borrowed_in (optional shutdown callback table; borrowed for duration of call); out_report=borrowed_out (optional report written on completion)",
    "returns final process exit code (0/124/137/128+sig); never unwinds",
    "main thread / shutdown coordinator only"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    void,
    slime_lifecycle_set_console_close_budget_ms,
    (uint32_t ms),
    "no pointer parameters or return; all values passed by value",
    "no error return; stores Windows console close wait budget; never unwinds",
    "process startup / any thread"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    void,
    slime_lifecycle_set_phase,
    (uint32_t phase),
    "no pointer parameters or return; all values passed by value",
    "no error return; stores phase atomic; never unwinds",
    "any thread"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    void,
    slime_lifecycle_set_record_hook,
    (slime_lifecycle_record_fn fn),
    "fn=callback (optional process-global recorder hook stored atomically; NULL clears)",
    "no error return; never unwinds",
    "process startup / any thread (atomic store)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_lifecycle_shutdown_count,
    (void),
    "no pointer parameters or return; all values passed by value",
    "returns count of shutdown signals received; no error path",
    "any thread (atomic state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint8_t,
    slime_lifecycle_shutdown_escalated,
    (void),
    "no pointer parameters or return; all values passed by value",
    "returns 1 if escalated by repeated signal, 0 otherwise; no error path",
    "any thread (atomic state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint8_t,
    slime_lifecycle_shutdown_requested,
    (void),
    "no pointer parameters or return; all values passed by value",
    "returns 1 if shutdown requested, 0 otherwise; no error path",
    "any thread (atomic state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_lifecycle_signal_count,
    (uint32_t sig),
    "no pointer parameters or return; all values passed by value",
    "returns count of signals observed for sig (0 if unknown); no error path",
    "any thread (atomic state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    const char *,
    slime_lifecycle_signal_name,
    (uint32_t sig),
    "return=borrowed_static (canonical static C string name)",
    "returns non-NULL static signal name; never unwinds",
    "any thread (pure lookup)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    void,
    slime_lifecycle_snapshot,
    (slime_shutdown_report_t *out_report, int graceful_zero),
    "out_report=borrowed_out (caller-owned report struct populated from atomic state)",
    "no error return; NULL out_report no-op; never unwinds",
    "any thread"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    uint32_t,
    slime_lifecycle_wait_signal,
    (uint64_t timeout_ms),
    "no pointer parameters or return; all values passed by value",
    "returns typed slime_signal_kind_t or SLIME_SIG_NONE(0) on timeout; never unwinds",
    "any thread"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    int,
    slime_lifecycle_wake_fd,
    (void),
    "no pointer parameters or return; all values passed by value",
    "returns non-blocking POSIX self-pipe read fd or -1 when unavailable; never unwinds",
    "any thread"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    void,
    slime_net_v1_set_blocking_hook,
    (slime_net_blocking_fn hook),
    "hook=callback (optional process-global blocking adapter hook; NULL clears)",
    "no error return; never unwinds",
    "process startup / any thread (atomic store)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    void,
    slime_net_v1_set_cancel_fd_hook,
    (slime_net_cancel_fd_fn hook),
    "hook=callback (optional process-global fd-cancel hook; NULL clears)",
    "no error return; never unwinds",
    "process startup / any thread (atomic store)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    void,
    slime_net_v1_set_dns_hook,
    (slime_net_dns_fn hook),
    "hook=callback (optional process-global async DNS hook; NULL clears)",
    "no error return; never unwinds",
    "process startup / any thread (atomic store)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    void,
    slime_net_v1_set_signal_wake_fd,
    (int fd),
    "no pointer parameters or return; all values passed by value",
    "no error return; stores fd (-1 clears); never unwinds",
    "process startup / any thread (atomic store)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    void,
    slime_net_v1_set_wait_closing_hook,
    (slime_net_wait_closing_fn hook),
    "hook=callback (optional process-global close-safe wait hook; NULL clears)",
    "no error return; never unwinds",
    "process startup / any thread (atomic store)"
)
SLIME_RT_CONTRACT(
    "slime-rt-io",
    void,
    slime_net_v1_set_wait_many_closing_hook,
    (slime_net_wait_many_closing_fn hook),
    "hook=callback (optional process-global close-safe multi-fd wait hook; NULL clears)",
    "no error return; never unwinds",
    "process startup / any thread (atomic store)"
)


/* ===== service: slime-rt-store (101 exported functions) ===== */
SLIME_RT_CONTRACT(
    "slime-rt-store",
    uint32_t,
    slime_cap_db_barrier,
    (const uint8_t *name, uint64_t len),
    "name=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership)",
    "returns uint32_t cast of SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds",
    "any thread (global handle table and store connections have internal mutexes)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    uint32_t,
    slime_cap_db_canon_json,
    (const uint8_t *input, uint64_t len, uint8_t **out_buf, uint64_t *out_len),
    "input=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out_buf=owned_out_transfer (callee allocates/writes; caller owns and releases via matching free/destroy API); out_len=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns uint32_t cast of SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds",
    "any thread (global handle table and store connections have internal mutexes)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    uint32_t,
    slime_cap_db_dbconn_begin_tx,
    (uint64_t conn, uint64_t dl, uint64_t *out_tx),
    "out_tx=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns uint32_t cast of SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds",
    "any thread (global handle table and store connections have internal mutexes)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    uint32_t,
    slime_cap_db_dbconn_close,
    (uint64_t conn),
    "no pointer parameters or return; all values passed by value",
    "returns uint32_t cast of SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds",
    "any thread (global handle table and store connections have internal mutexes)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    void,
    slime_cap_db_dbconn_last_error_detail,
    (uint64_t conn, uint8_t *buf, uint64_t cap, uint64_t *out_len),
    "buf=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_len=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns uint32_t cast of SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds",
    "any thread (global handle table and store connections have internal mutexes)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    uint32_t,
    slime_cap_db_dbconn_prepare,
    (uint64_t conn, const uint8_t *sql, uint64_t len, uint64_t *out_stmt),
    "sql=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out_stmt=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns uint32_t cast of SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds",
    "any thread (global handle table and store connections have internal mutexes)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    uint32_t,
    slime_cap_db_dbconn_schema_version,
    (uint64_t conn, uint64_t *out_ver),
    "out_ver=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns uint32_t cast of SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds",
    "any thread (global handle table and store connections have internal mutexes)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    uint32_t,
    slime_cap_db_dbconn_set_busy_deadline,
    (uint64_t conn, uint64_t dl),
    "no pointer parameters or return; all values passed by value",
    "returns uint32_t cast of SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds",
    "any thread (global handle table and store connections have internal mutexes)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    uint32_t,
    slime_cap_db_dbrows_cell_bytes_ptr,
    (uint64_t rows, uint32_t row, uint32_t col, const uint8_t **out_ptr, uint64_t *out_len),
    "out_ptr=owned_out_transfer (callee allocates/writes; caller owns and releases via matching free/destroy API); out_len=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns uint32_t cast of SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds",
    "any thread (global handle table and store connections have internal mutexes)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    uint32_t,
    slime_cap_db_dbrows_cell_f64,
    (uint64_t rows, uint32_t row, uint32_t col, double *out_v),
    "out_v=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns uint32_t cast of SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds",
    "any thread (global handle table and store connections have internal mutexes)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    uint32_t,
    slime_cap_db_dbrows_cell_i64,
    (uint64_t rows, uint32_t row, uint32_t col, int64_t *out_v),
    "out_v=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns uint32_t cast of SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds",
    "any thread (global handle table and store connections have internal mutexes)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    uint32_t,
    slime_cap_db_dbrows_cell_type,
    (uint64_t rows, uint32_t row, uint32_t col, uint32_t *out_t),
    "out_t=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns uint32_t cast of SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds",
    "any thread (global handle table and store connections have internal mutexes)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    uint32_t,
    slime_cap_db_dbrows_col_count,
    (uint64_t rows),
    "no pointer parameters or return; all values passed by value",
    "returns uint32_t cast of SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds",
    "any thread (global handle table and store connections have internal mutexes)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    uint32_t,
    slime_cap_db_dbrows_col_name_ptr,
    (uint64_t rows, uint32_t col, const uint8_t **out_ptr, uint64_t *out_len),
    "out_ptr=owned_out_transfer (callee allocates/writes; caller owns and releases via matching free/destroy API); out_len=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns uint32_t cast of SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds",
    "any thread (global handle table and store connections have internal mutexes)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    uint32_t,
    slime_cap_db_dbrows_free,
    (uint64_t rows),
    "no pointer parameters or return; all values passed by value",
    "returns uint32_t cast of SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds",
    "any thread (global handle table and store connections have internal mutexes)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    uint32_t,
    slime_cap_db_dbrows_row_count,
    (uint64_t rows),
    "no pointer parameters or return; all values passed by value",
    "returns uint32_t cast of SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds",
    "any thread (global handle table and store connections have internal mutexes)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    uint32_t,
    slime_cap_db_dbstmt_bind_blob,
    (uint64_t stmt, int32_t idx, const uint8_t *data, uint64_t len),
    "data=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership)",
    "returns uint32_t cast of SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds",
    "any thread (global handle table and store connections have internal mutexes)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    uint32_t,
    slime_cap_db_dbstmt_bind_f64,
    (uint64_t stmt, int32_t idx, double val),
    "no pointer parameters or return; all values passed by value",
    "returns uint32_t cast of SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds",
    "any thread (global handle table and store connections have internal mutexes)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    uint32_t,
    slime_cap_db_dbstmt_bind_i64,
    (uint64_t stmt, int32_t idx, int64_t val),
    "no pointer parameters or return; all values passed by value",
    "returns uint32_t cast of SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds",
    "any thread (global handle table and store connections have internal mutexes)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    uint32_t,
    slime_cap_db_dbstmt_bind_null,
    (uint64_t stmt, int32_t idx),
    "no pointer parameters or return; all values passed by value",
    "returns uint32_t cast of SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds",
    "any thread (global handle table and store connections have internal mutexes)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    uint32_t,
    slime_cap_db_dbstmt_bind_text,
    (uint64_t stmt, int32_t idx, const uint8_t *text, uint64_t len),
    "text=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership)",
    "returns uint32_t cast of SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds",
    "any thread (global handle table and store connections have internal mutexes)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    uint32_t,
    slime_cap_db_dbstmt_exec,
    (uint64_t stmt, uint64_t dl, uint64_t *out_changes),
    "out_changes=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns uint32_t cast of SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds",
    "any thread (global handle table and store connections have internal mutexes)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    uint32_t,
    slime_cap_db_dbstmt_finalize,
    (uint64_t stmt),
    "no pointer parameters or return; all values passed by value",
    "returns uint32_t cast of SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds",
    "any thread (global handle table and store connections have internal mutexes)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    uint32_t,
    slime_cap_db_dbstmt_query,
    (uint64_t stmt, uint64_t dl, uint64_t *out_rows),
    "out_rows=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns uint32_t cast of SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds",
    "any thread (global handle table and store connections have internal mutexes)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    uint32_t,
    slime_cap_db_dbtx_commit,
    (uint64_t tx),
    "no pointer parameters or return; all values passed by value",
    "returns uint32_t cast of SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds",
    "any thread (global handle table and store connections have internal mutexes)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    uint32_t,
    slime_cap_db_dbtx_rollback,
    (uint64_t tx),
    "no pointer parameters or return; all values passed by value",
    "returns uint32_t cast of SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds",
    "any thread (global handle table and store connections have internal mutexes)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    void,
    slime_cap_db_free_buf,
    (uint8_t *buf),
    "buf=owned_consumed (callee frees/releases; caller must not use pointer after)",
    "returns uint32_t cast of SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds",
    "any thread (global handle table and store connections have internal mutexes)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    uint32_t,
    slime_cap_db_open,
    (const uint8_t *path, uint64_t len, uint64_t dl, uint64_t *out_conn),
    "path=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out_conn=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns uint32_t cast of SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds",
    "any thread (global handle table and store connections have internal mutexes)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    uint32_t,
    slime_crc32c,
    (const uint8_t *data, size_t len),
    "data=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership)",
    "returns CRC32C value; no error path",
    "any thread; pure value/buffer function with caller-owned storage"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    uint32_t,
    slime_sqlite_active_stmts,
    (const slime_sqlite_db_t *db),
    "db=borrowed_in (read-only pointer to slime_sqlite_db_t; caller retains ownership for the call)",
    "returns SLIME_SQL_OK(0), ROW(1), DONE(2) or negative SLIME_SQL_ERR_* (-1 ERR,-2 ERR_ACTIVE,-3 ERR_FINALIZED,-4 ERR_INVALID); NULL/finalized handle -> ERR_INVALID/ERR_FINALIZED; no unwind",
    "single thread per db/stmt (caller serializes sqlite3 handles; no internal lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_sqlite_bind_blob,
    (slime_sqlite_stmt_t *stmt, int idx, const uint8_t *data, size_t len),
    "stmt=borrowed_opaque (caller-owned slime_sqlite_stmt_t borrowed for this call; callee does not free); data=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership)",
    "returns SLIME_SQL_OK(0), ROW(1), DONE(2) or negative SLIME_SQL_ERR_* (-1 ERR,-2 ERR_ACTIVE,-3 ERR_FINALIZED,-4 ERR_INVALID); NULL/finalized handle -> ERR_INVALID/ERR_FINALIZED; no unwind",
    "single thread per db/stmt (caller serializes sqlite3 handles; no internal lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_sqlite_bind_f64,
    (slime_sqlite_stmt_t *stmt, int idx, double val),
    "stmt=borrowed_opaque (caller-owned slime_sqlite_stmt_t borrowed for this call; callee does not free)",
    "returns SLIME_SQL_OK(0), ROW(1), DONE(2) or negative SLIME_SQL_ERR_* (-1 ERR,-2 ERR_ACTIVE,-3 ERR_FINALIZED,-4 ERR_INVALID); NULL/finalized handle -> ERR_INVALID/ERR_FINALIZED; no unwind",
    "single thread per db/stmt (caller serializes sqlite3 handles; no internal lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_sqlite_bind_i64,
    (slime_sqlite_stmt_t *stmt, int idx, int64_t val),
    "stmt=borrowed_opaque (caller-owned slime_sqlite_stmt_t borrowed for this call; callee does not free)",
    "returns SLIME_SQL_OK(0), ROW(1), DONE(2) or negative SLIME_SQL_ERR_* (-1 ERR,-2 ERR_ACTIVE,-3 ERR_FINALIZED,-4 ERR_INVALID); NULL/finalized handle -> ERR_INVALID/ERR_FINALIZED; no unwind",
    "single thread per db/stmt (caller serializes sqlite3 handles; no internal lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_sqlite_bind_null,
    (slime_sqlite_stmt_t *stmt, int idx),
    "stmt=borrowed_opaque (caller-owned slime_sqlite_stmt_t borrowed for this call; callee does not free)",
    "returns SLIME_SQL_OK(0), ROW(1), DONE(2) or negative SLIME_SQL_ERR_* (-1 ERR,-2 ERR_ACTIVE,-3 ERR_FINALIZED,-4 ERR_INVALID); NULL/finalized handle -> ERR_INVALID/ERR_FINALIZED; no unwind",
    "single thread per db/stmt (caller serializes sqlite3 handles; no internal lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_sqlite_bind_text,
    (slime_sqlite_stmt_t *stmt, int idx, const char *text, size_t len),
    "stmt=borrowed_opaque (caller-owned slime_sqlite_stmt_t borrowed for this call; callee does not free); text=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership)",
    "returns SLIME_SQL_OK(0), ROW(1), DONE(2) or negative SLIME_SQL_ERR_* (-1 ERR,-2 ERR_ACTIVE,-3 ERR_FINALIZED,-4 ERR_INVALID); NULL/finalized handle -> ERR_INVALID/ERR_FINALIZED; no unwind",
    "single thread per db/stmt (caller serializes sqlite3 handles; no internal lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_sqlite_close,
    (slime_sqlite_db_t *db),
    "db=owned_consumed (callee frees/releases; caller must not use pointer after)",
    "returns SLIME_SQL_OK(0), ROW(1), DONE(2) or negative SLIME_SQL_ERR_* (-1 ERR,-2 ERR_ACTIVE,-3 ERR_FINALIZED,-4 ERR_INVALID); NULL/finalized handle -> ERR_INVALID/ERR_FINALIZED; no unwind",
    "single thread per db/stmt (caller serializes sqlite3 handles; no internal lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    const uint8_t *,
    slime_sqlite_col_blob,
    (const slime_sqlite_stmt_t *stmt, int col, size_t *out_len),
    "return=borrowed_callee (owned by object; valid until next mutation/finalize/destroy; do not free); stmt=borrowed_in (read-only pointer to slime_sqlite_stmt_t; caller retains ownership for the call); out_len=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns SLIME_SQL_OK(0), ROW(1), DONE(2) or negative SLIME_SQL_ERR_* (-1 ERR,-2 ERR_ACTIVE,-3 ERR_FINALIZED,-4 ERR_INVALID); NULL/finalized handle -> ERR_INVALID/ERR_FINALIZED; no unwind",
    "single thread per db/stmt (caller serializes sqlite3 handles; no internal lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    double,
    slime_sqlite_col_f64,
    (const slime_sqlite_stmt_t *stmt, int col),
    "stmt=borrowed_in (read-only pointer to slime_sqlite_stmt_t; caller retains ownership for the call)",
    "returns SLIME_SQL_OK(0), ROW(1), DONE(2) or negative SLIME_SQL_ERR_* (-1 ERR,-2 ERR_ACTIVE,-3 ERR_FINALIZED,-4 ERR_INVALID); NULL/finalized handle -> ERR_INVALID/ERR_FINALIZED; no unwind",
    "single thread per db/stmt (caller serializes sqlite3 handles; no internal lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int64_t,
    slime_sqlite_col_i64,
    (const slime_sqlite_stmt_t *stmt, int col),
    "stmt=borrowed_in (read-only pointer to slime_sqlite_stmt_t; caller retains ownership for the call)",
    "returns SLIME_SQL_OK(0), ROW(1), DONE(2) or negative SLIME_SQL_ERR_* (-1 ERR,-2 ERR_ACTIVE,-3 ERR_FINALIZED,-4 ERR_INVALID); NULL/finalized handle -> ERR_INVALID/ERR_FINALIZED; no unwind",
    "single thread per db/stmt (caller serializes sqlite3 handles; no internal lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    bool,
    slime_sqlite_col_is_null,
    (const slime_sqlite_stmt_t *stmt, int col),
    "stmt=borrowed_in (read-only pointer to slime_sqlite_stmt_t; caller retains ownership for the call)",
    "returns SLIME_SQL_OK(0), ROW(1), DONE(2) or negative SLIME_SQL_ERR_* (-1 ERR,-2 ERR_ACTIVE,-3 ERR_FINALIZED,-4 ERR_INVALID); NULL/finalized handle -> ERR_INVALID/ERR_FINALIZED; no unwind",
    "single thread per db/stmt (caller serializes sqlite3 handles; no internal lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    const char *,
    slime_sqlite_col_text,
    (const slime_sqlite_stmt_t *stmt, int col, size_t *out_len),
    "return=borrowed_callee (owned by object; valid until next mutation/finalize/destroy; do not free); stmt=borrowed_in (read-only pointer to slime_sqlite_stmt_t; caller retains ownership for the call); out_len=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns SLIME_SQL_OK(0), ROW(1), DONE(2) or negative SLIME_SQL_ERR_* (-1 ERR,-2 ERR_ACTIVE,-3 ERR_FINALIZED,-4 ERR_INVALID); NULL/finalized handle -> ERR_INVALID/ERR_FINALIZED; no unwind",
    "single thread per db/stmt (caller serializes sqlite3 handles; no internal lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_sqlite_exec,
    (slime_sqlite_db_t *db, const char *sql),
    "db=borrowed_opaque (caller-owned slime_sqlite_db_t borrowed for this call; callee does not free); sql=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership)",
    "returns SLIME_SQL_OK(0), ROW(1), DONE(2) or negative SLIME_SQL_ERR_* (-1 ERR,-2 ERR_ACTIVE,-3 ERR_FINALIZED,-4 ERR_INVALID); NULL/finalized handle -> ERR_INVALID/ERR_FINALIZED; no unwind",
    "single thread per db/stmt (caller serializes sqlite3 handles; no internal lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_sqlite_finalize,
    (slime_sqlite_stmt_t *stmt),
    "stmt=owned_consumed (callee frees/releases; caller must not use pointer after)",
    "returns SLIME_SQL_OK(0), ROW(1), DONE(2) or negative SLIME_SQL_ERR_* (-1 ERR,-2 ERR_ACTIVE,-3 ERR_FINALIZED,-4 ERR_INVALID); NULL/finalized handle -> ERR_INVALID/ERR_FINALIZED; no unwind",
    "single thread per db/stmt (caller serializes sqlite3 handles; no internal lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_sqlite_open,
    (const char *path, slime_sqlite_db_t **out_db),
    "path=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership); out_db=owned_out_transfer (callee allocates/writes; caller owns and releases via matching free/destroy API)",
    "returns SLIME_SQL_OK(0), ROW(1), DONE(2) or negative SLIME_SQL_ERR_* (-1 ERR,-2 ERR_ACTIVE,-3 ERR_FINALIZED,-4 ERR_INVALID); NULL/finalized handle -> ERR_INVALID/ERR_FINALIZED; no unwind",
    "single thread per db/stmt (caller serializes sqlite3 handles; no internal lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_sqlite_prepare,
    (slime_sqlite_db_t *db, const char *sql, slime_sqlite_stmt_t **out_stmt),
    "db=borrowed_opaque (caller-owned slime_sqlite_db_t borrowed for this call; callee does not free); sql=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership); out_stmt=owned_out_transfer (callee allocates/writes; caller owns and releases via matching free/destroy API)",
    "returns SLIME_SQL_OK(0), ROW(1), DONE(2) or negative SLIME_SQL_ERR_* (-1 ERR,-2 ERR_ACTIVE,-3 ERR_FINALIZED,-4 ERR_INVALID); NULL/finalized handle -> ERR_INVALID/ERR_FINALIZED; no unwind",
    "single thread per db/stmt (caller serializes sqlite3 handles; no internal lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_sqlite_reset,
    (slime_sqlite_stmt_t *stmt),
    "stmt=borrowed_opaque (caller-owned slime_sqlite_stmt_t borrowed for this call; callee does not free)",
    "returns SLIME_SQL_OK(0), ROW(1), DONE(2) or negative SLIME_SQL_ERR_* (-1 ERR,-2 ERR_ACTIVE,-3 ERR_FINALIZED,-4 ERR_INVALID); NULL/finalized handle -> ERR_INVALID/ERR_FINALIZED; no unwind",
    "single thread per db/stmt (caller serializes sqlite3 handles; no internal lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_sqlite_step,
    (slime_sqlite_stmt_t *stmt),
    "stmt=borrowed_opaque (caller-owned slime_sqlite_stmt_t borrowed for this call; callee does not free)",
    "returns SLIME_SQL_OK(0), ROW(1), DONE(2) or negative SLIME_SQL_ERR_* (-1 ERR,-2 ERR_ACTIVE,-3 ERR_FINALIZED,-4 ERR_INVALID); NULL/finalized handle -> ERR_INVALID/ERR_FINALIZED; no unwind",
    "single thread per db/stmt (caller serializes sqlite3 handles; no internal lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_store_v1_active_stmts,
    (slime_store_handle_t conn, uint32_t *out_count),
    "out_count=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds; last_error on connection records db/ext/message on failure",
    "any thread (global handle table and per-connection locks); handles must not be used after close"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_store_v1_active_tx,
    (slime_store_handle_t conn, slime_store_handle_t *out_tx),
    "out_tx=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds; last_error on connection records db/ext/message on failure",
    "any thread (global handle table and per-connection locks); handles must not be used after close"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_store_v1_barrier,
    (slime_store_handle_t conn, slime_store_handle_t tx, const char *stage),
    "stage=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership)",
    "returns SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds; last_error on connection records db/ext/message on failure",
    "any thread (connection lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_store_v1_begin_immediate,
    (slime_store_handle_t conn, uint64_t deadline_ns, slime_store_handle_t *out_tx),
    "out_tx=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds; last_error on connection records db/ext/message on failure",
    "any thread (global handle table and per-connection locks); handles must not be used after close"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_store_v1_bind_blob,
    (slime_store_handle_t stmt, int32_t idx, const uint8_t *data, size_t len),
    "data=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership)",
    "returns SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds; last_error on connection records db/ext/message on failure",
    "any thread (global handle table and per-connection locks); handles must not be used after close"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_store_v1_bind_f64,
    (slime_store_handle_t stmt, int32_t idx, double val),
    "no pointer parameters or return; all values passed by value",
    "returns SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds; last_error on connection records db/ext/message on failure",
    "any thread (global handle table and per-connection locks); handles must not be used after close"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_store_v1_bind_i64,
    (slime_store_handle_t stmt, int32_t idx, int64_t val),
    "no pointer parameters or return; all values passed by value",
    "returns SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds; last_error on connection records db/ext/message on failure",
    "any thread (global handle table and per-connection locks); handles must not be used after close"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_store_v1_bind_null,
    (slime_store_handle_t stmt, int32_t idx),
    "no pointer parameters or return; all values passed by value",
    "returns SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds; last_error on connection records db/ext/message on failure",
    "any thread (global handle table and per-connection locks); handles must not be used after close"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_store_v1_bind_text,
    (slime_store_handle_t stmt, int32_t idx, const char *text, size_t len),
    "text=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership)",
    "returns SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds; last_error on connection records db/ext/message on failure",
    "any thread (global handle table and per-connection locks); handles must not be used after close"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_store_v1_canon_json,
    (const char *input, size_t input_len, char *out_buf, size_t out_cap, size_t *out_len),
    "input=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership); out_buf=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_len=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns SLIME_DB_OK(0) or positive slime_db_err_t (INVALID_SQL=11 for invalid UTF-8/JSON/trailing, UNIQUE_CONFLICT=4 duplicate key, RANGE=6 output too small/NULL out_len); never unwinds",
    "any thread; pure value/buffer function with caller-owned storage"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_store_v1_clear_bindings,
    (slime_store_handle_t stmt),
    "no pointer parameters or return; all values passed by value",
    "returns SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds; last_error on connection records db/ext/message on failure",
    "any thread (global handle table and per-connection locks); handles must not be used after close"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_store_v1_clear_faults,
    (slime_store_handle_t conn),
    "no pointer parameters or return; all values passed by value",
    "returns SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds; last_error on connection records db/ext/message on failure",
    "any thread (global handle table and per-connection locks); handles must not be used after close"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_store_v1_close,
    (slime_store_handle_t conn),
    "no pointer parameters or return; all values passed by value",
    "returns SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds; last_error on connection records db/ext/message on failure",
    "any thread; close consumes handle and frees resources (caller ensures no concurrent use)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_store_v1_close_cleanup,
    (slime_store_handle_t conn, uint32_t *out_finalized_stmts, bool *out_rolled_back_tx),
    "out_finalized_stmts=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_rolled_back_tx=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds; last_error on connection records db/ext/message on failure",
    "any thread; close consumes handle and finalizes attached stmts/rolls back tx"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_store_v1_commit,
    (slime_store_handle_t tx),
    "no pointer parameters or return; all values passed by value",
    "returns SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds; last_error on connection records db/ext/message on failure",
    "any thread (global handle table and per-connection locks); handles must not be used after close"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_store_v1_deny_next_version_read,
    (slime_store_handle_t conn, bool user_version),
    "no pointer parameters or return; all values passed by value",
    "returns SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds; last_error on connection records db/ext/message on failure",
    "any thread (global handle table and per-connection locks); handles must not be used after close"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_store_v1_exec_sql,
    (slime_store_handle_t conn, const char *sql, uint64_t deadline_ns, uint64_t *out_changes),
    "sql=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership); out_changes=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds; last_error on connection records db/ext/message on failure",
    "any thread (global handle table and per-connection locks); handles must not be used after close"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_store_v1_finalize,
    (slime_store_handle_t stmt),
    "no pointer parameters or return; all values passed by value",
    "returns SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds; last_error on connection records db/ext/message on failure",
    "any thread (global handle table and per-connection locks); handles must not be used after close"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_store_v1_last_error,
    (slime_store_handle_t conn, int *out_db_err, int *out_sqlite_ext_err, char *out_msg, size_t msg_cap),
    "out_db_err=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_sqlite_ext_err=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_msg=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds; last_error on connection records db/ext/message on failure",
    "any thread (global handle table and per-connection locks); handles must not be used after close"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_store_v1_last_trap_code,
    (void),
    "no pointer parameters or return; all values passed by value",
    "returns thread-local trap code (0 none, 12 SLIME_STORE_TRAP_GENERATION_EXHAUSTED); no error",
    "any thread (global handle table and per-connection locks); handles must not be used after close"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    uint64_t,
    slime_store_v1_monotonic_now_ns,
    (void),
    "no pointer parameters or return; all values passed by value",
    "returns monotonic nanoseconds only; no error",
    "any thread (global handle table and per-connection locks); handles must not be used after close"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_store_v1_open,
    (const char *path, uint64_t busy_deadline_ns, slime_store_handle_t *out_conn),
    "path=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership); out_conn=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds; last_error on connection records db/ext/message on failure",
    "any thread (global handle table mutex); returns owned connection handle"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_store_v1_prepare,
    (slime_store_handle_t conn, const char *sql, slime_store_handle_t *out_stmt),
    "sql=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership); out_stmt=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds; last_error on connection records db/ext/message on failure",
    "any thread (global handle table and per-connection locks); handles must not be used after close"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_store_v1_query_owned,
    (slime_store_handle_t stmt, uint64_t deadline_ns, slime_store_handle_t *out_rows),
    "out_rows=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds; last_error on connection records db/ext/message on failure",
    "any thread (global handle table and per-connection locks); handles must not be used after close"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_store_v1_reset,
    (slime_store_handle_t stmt),
    "no pointer parameters or return; all values passed by value",
    "returns SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds; last_error on connection records db/ext/message on failure",
    "any thread (global handle table and per-connection locks); handles must not be used after close"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_store_v1_rollback,
    (slime_store_handle_t tx),
    "no pointer parameters or return; all values passed by value",
    "returns SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds; last_error on connection records db/ext/message on failure",
    "any thread (global handle table and per-connection locks); handles must not be used after close"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_store_v1_rows_cell_bytes,
    (slime_store_handle_t rows, uint32_t row, uint32_t col, const uint8_t **out_ptr, size_t *out_len),
    "out_ptr=borrowed_out_transfer (points to rows-owned bytes valid until rows_free; do not free); out_len=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds; last_error on connection records db/ext/message on failure",
    "any thread (global handle table and per-connection locks); handles must not be used after close"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_store_v1_rows_cell_f64,
    (slime_store_handle_t rows, uint32_t row, uint32_t col, double *out_val),
    "out_val=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds; last_error on connection records db/ext/message on failure",
    "any thread (global handle table and per-connection locks); handles must not be used after close"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_store_v1_rows_cell_i64,
    (slime_store_handle_t rows, uint32_t row, uint32_t col, int64_t *out_val),
    "out_val=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds; last_error on connection records db/ext/message on failure",
    "any thread (global handle table and per-connection locks); handles must not be used after close"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_store_v1_rows_cell_type,
    (slime_store_handle_t rows, uint32_t row, uint32_t col, uint8_t *out_type),
    "out_type=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds; last_error on connection records db/ext/message on failure",
    "any thread (global handle table and per-connection locks); handles must not be used after close"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_store_v1_rows_col_count,
    (slime_store_handle_t rows, uint32_t *out_cols),
    "out_cols=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds; last_error on connection records db/ext/message on failure",
    "any thread (global handle table and per-connection locks); handles must not be used after close"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_store_v1_rows_col_name,
    (slime_store_handle_t rows, uint32_t col, const char **out_name, size_t *out_len),
    "out_name=owned_out_transfer (callee allocates/writes; caller owns and releases via matching free/destroy API); out_len=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds; last_error on connection records db/ext/message on failure",
    "any thread (global handle table and per-connection locks); handles must not be used after close"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_store_v1_rows_free,
    (slime_store_handle_t rows),
    "no pointer parameters or return; all values passed by value",
    "returns SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds; last_error on connection records db/ext/message on failure",
    "any thread (global handle table and per-connection locks); handles must not be used after close"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_store_v1_rows_row_count,
    (slime_store_handle_t rows, uint32_t *out_rows),
    "out_rows=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds; last_error on connection records db/ext/message on failure",
    "any thread (global handle table and per-connection locks); handles must not be used after close"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_store_v1_schema_version,
    (slime_store_handle_t conn, uint64_t *out_version),
    "out_version=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds; last_error on connection records db/ext/message on failure",
    "any thread (global handle table and per-connection locks); handles must not be used after close"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_store_v1_set_barrier,
    (slime_store_handle_t conn, slime_store_barrier_cb_t cb, void *ctx),
    "ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees)",
    "returns SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds; last_error on connection records db/ext/message on failure",
    "any thread (connection lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_store_v1_set_busy_deadline,
    (slime_store_handle_t conn, uint64_t deadline_ns),
    "no pointer parameters or return; all values passed by value",
    "returns SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds; last_error on connection records db/ext/message on failure",
    "any thread (global handle table and per-connection locks); handles must not be used after close"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_store_v1_set_busy_timeout_ms,
    (slime_store_handle_t conn, uint32_t timeout_ms),
    "no pointer parameters or return; all values passed by value",
    "returns SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds; last_error on connection records db/ext/message on failure",
    "any thread (global handle table and per-connection locks); handles must not be used after close"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_store_v1_set_cancelled,
    (slime_store_handle_t conn, bool cancelled),
    "no pointer parameters or return; all values passed by value",
    "returns SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds; last_error on connection records db/ext/message on failure",
    "any thread (global handle table and per-connection locks); handles must not be used after close"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_store_v1_set_expected_schema_version,
    (slime_store_handle_t conn, bool enabled, uint64_t expected),
    "no pointer parameters or return; all values passed by value",
    "returns SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds; last_error on connection records db/ext/message on failure",
    "any thread (global handle table and per-connection locks); handles must not be used after close"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_store_v1_set_fault,
    (slime_store_handle_t conn, slime_store_fault_kind_t fault, uint32_t target_op, uint32_t after_n, bool sticky),
    "no pointer parameters or return; all values passed by value",
    "returns SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds; last_error on connection records db/ext/message on failure",
    "any thread (connection lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_store_v1_set_native_recorder,
    (slime_store_handle_t conn_h, slime_store_record_cb_t cb, void *ctx, size_t max_prestate_bytes, bool (*full)(void), bool (*public_column)(const char *)),
    "ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees); full=callback retained until replaced/cleared/destroyed; caller keeps associated context valid; public_column=callback retained until replaced/cleared/destroyed; caller keeps associated context valid",
    "returns SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds; last_error on connection records db/ext/message on failure",
    "any thread (connection lock); callbacks retained until cleared/close"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_store_v1_set_recorder,
    (slime_store_handle_t conn, slime_store_record_cb_t cb, void *ctx, size_t max_prestate_bytes),
    "ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees)",
    "returns SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds; last_error on connection records db/ext/message on failure",
    "any thread (connection lock); recorder callback retained until cleared/close"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_store_v1_stmt_exec,
    (slime_store_handle_t stmt, uint64_t deadline_ns, uint64_t *out_changes),
    "out_changes=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds; last_error on connection records db/ext/message on failure",
    "any thread (global handle table and per-connection locks); handles must not be used after close"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    uint32_t,
    slime_store_v1_test_alloc_count,
    (void),
    "no pointer parameters or return; all values passed by value",
    "returns value/length/reference only (NULL/0 when absent); no error code; never unwinds",
    "test-only; reads process-global counter (serialize with other test hooks)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    void,
    slime_store_v1_test_fail_alloc_at,
    (uint32_t call_index),
    "no pointer parameters or return; all values passed by value",
    "no error return; invalid handles are ignored or no-op; never unwinds",
    "test-only; call before operation under test (process-global config)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    void,
    slime_store_v1_test_fail_next_handle_alloc,
    (void),
    "no pointer parameters or return; all values passed by value",
    "no error return; invalid handles are ignored or no-op; never unwinds",
    "test-only; call before operation under test (process-global config)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    void,
    slime_store_v1_test_fail_sqlite_at,
    (uint32_t call_index),
    "no pointer parameters or return; all values passed by value",
    "no error return; invalid handles are ignored or no-op; never unwinds",
    "test-only; call before operation under test (process-global config)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    void,
    slime_store_v1_test_reset_fault_counters,
    (void),
    "no pointer parameters or return; all values passed by value",
    "no error return; invalid handles are ignored or no-op; never unwinds",
    "test-only; call when no store operations are concurrent (process-global counters)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_store_v1_test_set_slot_gen,
    (slime_store_handle_t handle, uint32_t next_gen),
    "no pointer parameters or return; all values passed by value",
    "returns SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds; last_error on connection records db/ext/message on failure",
    "test-only; mutates handle slot generation (no concurrent use of that handle)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    uint32_t,
    slime_store_v1_test_sqlite_count,
    (void),
    "no pointer parameters or return; all values passed by value",
    "returns value/length/reference only (NULL/0 when absent); no error code; never unwinds",
    "test-only; reads process-global counter (serialize with other test hooks)"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    int,
    slime_store_v1_user_version,
    (slime_store_handle_t conn, uint64_t *out_version),
    "out_version=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns SLIME_DB_OK(0) or slime_db_err_t (1 BUSY,2 LOCKED,3 CONSTRAINT,4 UNIQUE_CONFLICT,5 NULL_VIOLATION,6 RANGE,7 NO_SPACE,8 IO,9 COMMIT_UNCERTAIN,10 SCHEMA_MISMATCH,11 INVALID_SQL,12 ACTIVE_STMTS,13 FINALIZED_HANDLE,14 STALE_HANDLE,15 TX_ALREADY_CLOSED,16 CANCELLED,17 TIMED_OUT,18 PERMISSION_DENIED,255 OTHER); never unwinds; last_error on connection records db/ext/message on failure",
    "any thread (global handle table and per-connection locks); handles must not be used after close"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    size_t,
    slime_wal_frame_encode,
    (uint64_t seq, const char *table, const uint8_t *key, size_t key_len, const uint8_t *val, size_t val_len, bool is_delete, uint8_t *out, size_t out_cap),
    "table=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership); key=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); val=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns bytes written, or 0 if out buffer too small or args invalid; no unwinding",
    "any thread; pure value/buffer function with caller-owned storage"
)
SLIME_RT_CONTRACT(
    "slime-rt-store",
    bool,
    slime_wal_frame_verify,
    (const uint8_t *buf, size_t len, uint64_t *out_seq, size_t *out_consumed),
    "buf=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_seq=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_consumed=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns true on valid SLMF frame with CRC/length, false on malformed/truncated/bad CRC; writes out_seq/out_consumed only on success",
    "any thread; pure value/buffer function with caller-owned storage"
)

/* ===== service: slime-rt-record (29 exported functions) ===== */
SLIME_RT_CONTRACT(
    "slime-rt-record",
    uint64_t,
    slime_handle_pack,
    (uint32_t generation, uint32_t slot),
    "no pointer parameters or return; all values passed by value",
    "returns packed handle or 0 if generation==0 or slot==0; no error code",
    "any thread; pure arithmetic"
)
SLIME_RT_CONTRACT(
    "slime-rt-record",
    int,
    slime_handle_unpack,
    (uint64_t raw, uint32_t *out_generation, uint32_t *out_slot),
    "out_generation=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_slot=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns 1 and writes generation/slot when valid, 0 for invalid handle; no error code",
    "any thread; writes only caller-owned out pointers"
)
SLIME_RT_CONTRACT(
    "slime-rt-record",
    void,
    slime_mcr_destroy,
    (slime_mcr_t *m),
    "m=borrowed_struct_released (callee releases internal per-core buffers; caller owns struct storage; do not reuse without init)",
    "no error return; NULL/invalid args no-op; never unwinds",
    "single thread after pool workers stop"
)
SLIME_RT_CONTRACT(
    "slime-rt-record",
    int,
    slime_mcr_encode_raw,
    (const slime_mcr_t *m, uint8_t **out_buf, size_t *out_len),
    "m=borrowed_in (read-only pointer to slime_mcr_t; caller retains ownership for the call); out_buf=owned_out_transfer (callee allocates/writes SLMMCRR1 buffer; caller owns and frees with free); out_len=borrowed_out (caller-owned byte count written for this call)",
    "returns 1 on success, 0 on invalid args, overflow, or allocation failure; never unwinds",
    "single thread after pool workers stop"
)
SLIME_RT_CONTRACT(
    "slime-rt-record",
    int,
    slime_mcr_init,
    (slime_mcr_t *m, uint32_t core_count, size_t cap_per_core),
    "m=borrowed_opaque (caller-owned slime_mcr_t initialized for this call; callee does not free)",
    "returns 1 on success, 0 on NULL, core_count==0 or >1024, overflow, or allocation failure; never unwinds",
    "single thread before publishing to pool workers"
)
SLIME_RT_CONTRACT(
    "slime-rt-record",
    void,
    slime_mcr_record,
    (slime_mcr_t *m, uint32_t core_id, uint64_t resource_seq, uint32_t task_id, uint32_t resource_id, uint8_t kind, uint8_t outcome_tag, uint64_t outcome_data, uint64_t msg_id, uint64_t value, int has_dep, uint32_t dep_core, uint64_t dep_seq, uint32_t trusted_sym_id, uint64_t *out_core_seq),
    "m=borrowed_opaque (caller-owned slime_mcr_t borrowed for this call; callee does not free); out_core_seq=borrowed_out (optional caller-owned sequence number written for this call; 0 if dropped)",
    "no error return; out-of-range core_id increments dropped_overflow and full ring increments core dropped; never unwinds",
    "single writer per core_id (external callers serialized by caller mutex)"
)
SLIME_RT_CONTRACT(
    "slime-rt-record",
    void,
    slime_record_cap,
    (slime_task_ring_t *r, uint16_t kind, uint32_t target_id, uint64_t seq, uint64_t arg_hash, uint64_t value),
    "r=borrowed_opaque (caller-owned slime_task_ring_t borrowed for this call; callee does not free)",
    "no error return; NULL/invalid args no-op; never unwinds",
    "single thread per ring (one producer; no internal lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-record",
    void,
    slime_record_flush,
    (slime_task_ring_t *r),
    "r=borrowed_opaque (caller-owned slime_task_ring_t borrowed for this call; callee does not free)",
    "no error return; NULL/invalid args no-op; never unwinds",
    "single thread per ring (one producer; no internal lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-record",
    void,
    slime_record_scrub_secret,
    (uint8_t *buf, size_t buf_len, size_t offset, size_t span_len),
    "buf=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "no error return; NULL/invalid args no-op; never unwinds",
    "any thread on caller-owned buffer; caller must exclude concurrent readers"
)
SLIME_RT_CONTRACT(
    "slime-rt-record",
    void,
    slime_record_sync_batched,
    (slime_task_ring_t *r, uint16_t kind, uint32_t target_id, uint64_t seq),
    "r=borrowed_opaque (caller-owned slime_task_ring_t borrowed for this call; callee does not free)",
    "no error return; NULL/invalid args no-op; never unwinds",
    "single thread per ring (one producer; no internal lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-record",
    int,
    slime_record_verify_no_leak,
    (const uint8_t *archive, size_t archive_len, const uint8_t *secret, size_t secret_len),
    "archive=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); secret=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership)",
    "returns 1 when secret does not appear in archive, 0 when found or args invalid; no unwinding",
    "any thread; read-only buffers"
)
SLIME_RT_CONTRACT(
    "slime-rt-record",
    void,
    slime_runtime_db_site,
    (const char *file, const char *func, uint32_t line, uint32_t col),
    "file=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership); func=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership)",
    "no error return; NULL/invalid args no-op; never unwinds",
    "any thread (thread-local site storage)"
)
SLIME_RT_CONTRACT(
    "slime-rt-record",
    void,
    slime_runtime_record_alloc,
    (const void *ptr, uint64_t bytes),
    "ptr=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership)",
    "void hook; failures mark recording incomplete internally and never unwind; invalid args no-op",
    "any thread (uses thread-local batches synchronized with global queue)"
)
SLIME_RT_CONTRACT(
    "slime-rt-record",
    void,
    slime_runtime_record_attach_db,
    (uint64_t conn),
    "no pointer parameters or return; all values passed by value",
    "void hook; failures mark recording incomplete internally and never unwind; invalid args no-op",
    "any thread (recorder internal lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-record",
    void,
    slime_runtime_record_finish,
    (int failed),
    "no pointer parameters or return; all values passed by value",
    "void hook; failures mark recording incomplete internally and never unwind; invalid args no-op",
    "process shutdown/main thread only (flushes global recorder)"
)
SLIME_RT_CONTRACT(
    "slime-rt-record",
    void,
    slime_runtime_record_free,
    (const void *ptr),
    "ptr=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership)",
    "void hook; failures mark recording incomplete internally and never unwind; invalid args no-op",
    "any thread (uses thread-local batches synchronized with global queue)"
)
SLIME_RT_CONTRACT(
    "slime-rt-record",
    void,
    slime_runtime_record_free_release,
    (void *ptr),
    "ptr=borrowed_mut (caller-owned writable buffer/storage for this call; callee does not free)",
    "void hook; failures mark recording incomplete internally and never unwind; invalid args no-op",
    "any thread (releases deferred free list outside queue lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-record",
    void,
    slime_runtime_record_http_copy,
    (uint64_t bytes),
    "no pointer parameters or return; all values passed by value",
    "void hook; failures mark recording incomplete internally and never unwind; invalid args no-op",
    "any thread (recorder internal lock + TLS)"
)
SLIME_RT_CONTRACT(
    "slime-rt-record",
    void,
    slime_runtime_record_http_copy_batch,
    (uint64_t ops, uint64_t bytes),
    "no pointer parameters or return; all values passed by value",
    "void hook; failures mark recording incomplete internally and never unwind; invalid args no-op",
    "any thread (recorder internal lock + TLS)"
)
SLIME_RT_CONTRACT(
    "slime-rt-record",
    void,
    slime_runtime_record_init,
    (int argc, char **argv),
    "argv=borrowed_in (OS argv array valid for process lifetime; read-only)",
    "void hook; failures mark recording incomplete internally and never unwind; invalid args no-op",
    "process startup/main thread only (initializes global recorder and atexit)"
)
SLIME_RT_CONTRACT(
    "slime-rt-record",
    void,
    slime_runtime_record_net_accept,
    (uint64_t handle),
    "no pointer parameters or return; all values passed by value",
    "void hook; failures mark recording incomplete internally and never unwind; invalid args no-op",
    "any thread (recorder internal lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-record",
    void,
    slime_runtime_record_net_close,
    (uint64_t handle),
    "no pointer parameters or return; all values passed by value",
    "void hook; failures mark recording incomplete internally and never unwind; invalid args no-op",
    "any thread (recorder internal lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-record",
    void,
    slime_runtime_record_net_read,
    (uint64_t handle, const uint8_t *buf, size_t n),
    "buf=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "void hook; failures mark recording incomplete internally and never unwind; invalid args no-op",
    "any thread (recorder internal lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-record",
    void,
    slime_runtime_record_net_write,
    (uint64_t handle, const uint8_t *buf, size_t n),
    "buf=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "void hook; failures mark recording incomplete internally and never unwind; invalid args no-op",
    "any thread (recorder internal lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-record",
    void,
    slime_runtime_record_note_exit,
    (int code),
    "no pointer parameters or return; all values passed by value",
    "void hook; failures mark recording incomplete internally and never unwind; invalid args no-op",
    "any thread (records atomic exit note under recorder lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-record",
    int,
    slime_runtime_record_replay_peer,
    (uint16_t port),
    "no pointer parameters or return; all values passed by value",
    "returns 1 when supplied port matches recorded peer file, 0 mismatch, -1 when recording path/peer file invalid/unavailable; no unwinding",
    "process startup/main thread only (binds proof loopback channel)"
)
SLIME_RT_CONTRACT(
    "slime-rt-record",
    void,
    slime_runtime_record_tls_flush,
    (void),
    "no pointer parameters or return; all values passed by value",
    "void hook; failures mark recording incomplete internally and never unwind; invalid args no-op",
    "any thread (flushes calling thread TLS into global queue)"
)
SLIME_RT_CONTRACT(
    "slime-rt-record",
    int,
    slime_slimerun_encode,
    (const slime_slimerun_header_t *hdr, const slime_run_event_t *events, size_t event_count, uint8_t **out_buf, size_t *out_len),
    "hdr=borrowed_in (read-only pointer to slime_slimerun_header_t; caller retains ownership for the call); events=borrowed_in (read-only pointer to slime_run_event_t; caller retains ownership for the call); out_buf=owned_out_transfer (callee allocates/writes; caller owns and releases via matching free/destroy API); out_len=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns 1 on success, 0 on invalid args/allocation failure/malformed input; never unwinds",
    "any thread; reads caller-owned header/events and returns malloc buffer"
)
SLIME_RT_CONTRACT(
    "slime-rt-record",
    int,
    slime_slimerun_verify_checksum,
    (const uint8_t *buf, size_t len),
    "buf=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns 1 for valid magic/version/length/CRC, 0 for malformed/truncated/bad checksum; no unwinding",
    "any thread; read-only buffer"
)
SLIME_RT_CONTRACT(
    "slime-rt-record",
    int,
    slime_task_ring_decode,
    (const slime_task_ring_t *r, slime_run_event_t **out_events, size_t *out_count),
    "r=borrowed_in (read-only pointer to slime_task_ring_t; caller retains ownership for the call); out_events=owned_out_transfer (callee allocates/writes; caller owns and releases via matching free/destroy API); out_count=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns 1 on success, 0 on invalid args/allocation failure/malformed input; never unwinds",
    "single thread per ring after producers stop"
)
SLIME_RT_CONTRACT(
    "slime-rt-record",
    void,
    slime_task_ring_destroy,
    (slime_task_ring_t *r),
    "r=borrowed_struct_released (callee releases internal resources; caller owns struct storage; do not reuse without init)",
    "no error return; NULL/invalid args no-op; never unwinds",
    "single thread per ring after producers stop"
)
SLIME_RT_CONTRACT(
    "slime-rt-record",
    int,
    slime_task_ring_init,
    (slime_task_ring_t *r, uint32_t task_id, size_t word_cap),
    "r=borrowed_opaque (caller-owned slime_task_ring_t borrowed for this call; callee does not free)",
    "returns 1 on success, 0 on invalid args/allocation failure/malformed input; never unwinds",
    "single thread per ring (caller initializes before publishing)"
)
SLIME_RT_CONTRACT(
    "slime-rt-record",
    void,
    slime_runtime_record_note_lifecycle,
    (const char *reason, const char *signal, int exit_code, uint32_t signal_count, uint32_t reload_count, int timed_out, uint64_t elapsed_ms, uint64_t limit_ms, uint64_t completed_tasks, uint64_t cancelled_tasks),
    "reason=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership); signal=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership)",
    "no error return; NULL strings safely replaced/clamped; never unwinds",
    "any thread (synchronized via internal shutdown mutex)"
)


/* ===== service: slime-rt-checkpoint (9 exported functions) ===== */
SLIME_RT_CONTRACT(
    "slime-rt-checkpoint",
    size_t,
    slime_ckpt_count,
    (const slime_ckpt_ring_t *ring),
    "ring=borrowed_in (read-only pointer to slime_ckpt_ring_t; caller retains ownership for the call)",
    "returns count/value only; no error code; never unwinds",
    "single thread per ring if concurrent mutation possible"
)
SLIME_RT_CONTRACT(
    "slime-rt-checkpoint",
    size_t,
    slime_ckpt_dirty_pages_last,
    (const slime_ckpt_ring_t *ring),
    "ring=borrowed_in (read-only pointer to slime_ckpt_ring_t; caller retains ownership for the call)",
    "returns count/value only; no error code; never unwinds",
    "single thread per ring if concurrent mutation possible"
)
SLIME_RT_CONTRACT(
    "slime-rt-checkpoint",
    bool,
    slime_ckpt_find_last_write,
    (const slime_ckpt_ring_t *ring, size_t watch_addr, size_t watch_len, uint64_t at_step, slime_ckpt_provenance_t *out),
    "ring=borrowed_in (read-only pointer to slime_ckpt_ring_t; caller retains ownership for the call); out=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns false for NULL ring, out-of-range address/step, invalid loc/args, no matching snapshot/write or OOM; true on success; no error code; never unwinds",
    "single thread per ring if concurrent writes possible (caller serializes)"
)
SLIME_RT_CONTRACT(
    "slime-rt-checkpoint",
    bool,
    slime_ckpt_read,
    (const slime_ckpt_ring_t *ring, size_t addr, void *out, size_t len),
    "ring=borrowed_in (read-only pointer to slime_ckpt_ring_t; caller retains ownership for the call); out=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns false for NULL ring, out-of-range address/step, invalid loc/args, no matching snapshot/write or OOM; true on success; no error code; never unwinds",
    "single thread per ring if concurrent write/snapshot possible (caller serializes)"
)
SLIME_RT_CONTRACT(
    "slime-rt-checkpoint",
    bool,
    slime_ckpt_restore_for_step,
    (slime_ckpt_ring_t *ring, uint64_t target_step, uint64_t *out_step),
    "ring=borrowed_opaque (caller-owned slime_ckpt_ring_t borrowed for this call; callee does not free); out_step=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns false for NULL ring, out-of-range address/step, invalid loc/args, no matching snapshot/write or OOM; true on success; no error code; never unwinds",
    "single thread per ring (caller serializes)"
)
SLIME_RT_CONTRACT(
    "slime-rt-checkpoint",
    slime_ckpt_ring_t *,
    slime_ckpt_ring_create,
    (size_t mem_len, size_t max_checkpoints),
    "return=owned_caller (release via slime_ckpt_ring_destroy)",
    "returns owned ring pointer or NULL on invalid size/limit/OOM; no error code",
    "any thread (returns new ring; caller owns)"
)
SLIME_RT_CONTRACT(
    "slime-rt-checkpoint",
    void,
    slime_ckpt_ring_destroy,
    (slime_ckpt_ring_t *ring),
    "ring=owned_consumed (callee frees/releases; caller must not use pointer after)",
    "no error return; NULL ring no-op",
    "caller thread after all ring users stop (no internal lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-checkpoint",
    bool,
    slime_ckpt_snapshot,
    (slime_ckpt_ring_t *ring, uint64_t step),
    "ring=borrowed_opaque (caller-owned slime_ckpt_ring_t borrowed for this call; callee does not free)",
    "returns false for NULL ring, out-of-range address/step, invalid loc/args, no matching snapshot/write or OOM; true on success; no error code; never unwinds",
    "single thread per ring (caller serializes)"
)
SLIME_RT_CONTRACT(
    "slime-rt-checkpoint",
    bool,
    slime_ckpt_write,
    (slime_ckpt_ring_t *ring, uint64_t step, uint32_t task_id, size_t addr, const void *data, size_t len, slime_ckpt_loc_t loc),
    "ring=borrowed_opaque (caller-owned slime_ckpt_ring_t borrowed for this call; callee does not free); data=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership)",
    "returns false for NULL ring, out-of-range address/step, invalid loc/args, no matching snapshot/write or OOM; true on success; no error code; never unwinds",
    "single thread per ring (no internal lock; caller serializes)"
)

/* ===== service: slime-rt-app (13 exported functions) ===== */
SLIME_RT_CONTRACT(
    "slime-rt-app",
    const char *,
    slime_app_platform_name,
    (void),
    "return=borrowed_static (valid for process lifetime; do not free)",
    "returns borrowed process/context static string (never NULL); no error code",
    "any thread; returns immutable process-static string"
)
SLIME_RT_CONTRACT(
    "slime-rt-app",
    void,
    slime_app_shell_destroy,
    (slime_app_shell_t *s),
    "s=borrowed_struct_released (callee releases internal resources; caller owns struct storage; do not reuse without init)",
    "no error return; invalid args no-op or return 0; never unwinds",
    "single/main thread owner only"
)
SLIME_RT_CONTRACT(
    "slime-rt-app",
    const char *,
    slime_app_shell_get_clipboard,
    (const slime_app_shell_t *s),
    "return=borrowed_callee (read-only; valid until object mutation/destroy; do not free); s=borrowed_in (read-only pointer to slime_app_shell_t; caller retains ownership for the call)",
    "returns borrowed process/context static string (never NULL); no error code",
    "single/main thread owner only; returned pointer borrowed from shell"
)
SLIME_RT_CONTRACT(
    "slime-rt-app",
    int,
    slime_app_shell_init,
    (slime_app_shell_t *s, const char *title, uint32_t w, uint32_t h, float dpi, size_t audio_frames, size_t event_cap),
    "s=borrowed_opaque (caller-owned slime_app_shell_t borrowed for this call; callee does not free); title=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership)",
    "returns 1 on success, 0 on NULL/invalid size/alignment/OOM; no error code",
    "single/main thread owner only (shell has no internal lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-app",
    int,
    slime_app_shell_open_dialog,
    (slime_app_shell_t *s, char *out_buf, size_t out_cap),
    "s=borrowed_opaque (caller-owned slime_app_shell_t borrowed for this call; callee does not free); out_buf=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns 1 and writes pending path when queued, 0 when none/small buffer/NULL args; no error code",
    "single/main thread owner only"
)
SLIME_RT_CONTRACT(
    "slime-rt-app",
    void,
    slime_app_shell_queue_open_path,
    (slime_app_shell_t *s, const char *path),
    "s=borrowed_opaque (caller-owned slime_app_shell_t borrowed for this call; callee does not free); path=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership)",
    "no error return; invalid args no-op or return 0; never unwinds",
    "single/main thread owner only"
)
SLIME_RT_CONTRACT(
    "slime-rt-app",
    void,
    slime_app_shell_resize,
    (slime_app_shell_t *s, uint32_t w, uint32_t h, float dpi),
    "s=borrowed_opaque (caller-owned slime_app_shell_t borrowed for this call; callee does not free)",
    "no error return; invalid args no-op or return 0; never unwinds",
    "single/main thread owner only"
)
SLIME_RT_CONTRACT(
    "slime-rt-app",
    void,
    slime_app_shell_set_clipboard,
    (slime_app_shell_t *s, const char *text),
    "s=borrowed_opaque (caller-owned slime_app_shell_t borrowed for this call; callee does not free); text=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership)",
    "no error return; invalid args no-op or return 0; never unwinds",
    "single/main thread owner only"
)
SLIME_RT_CONTRACT(
    "slime-rt-app",
    void,
    slime_app_shell_tick,
    (slime_app_shell_t *s, uint64_t dt_ns),
    "s=borrowed_opaque (caller-owned slime_app_shell_t borrowed for this call; callee does not free)",
    "no error return; invalid args no-op or return 0; never unwinds",
    "single/main thread owner only"
)
SLIME_RT_CONTRACT(
    "slime-rt-app",
    void,
    slime_audio_ring_destroy,
    (slime_audio_ring_t *ring),
    "ring=borrowed_struct_released (callee releases internal resources; caller owns struct storage; do not reuse without init)",
    "no error return; invalid args no-op or return 0; never unwinds",
    "single thread after producer/consumer stop"
)
SLIME_RT_CONTRACT(
    "slime-rt-app",
    int,
    slime_audio_ring_init,
    (slime_audio_ring_t *ring, size_t frame_cap, uint16_t channels),
    "ring=borrowed_opaque (caller-owned slime_audio_ring_t borrowed for this call; callee does not free)",
    "returns 1 on success, 0 on NULL/invalid size/alignment/OOM; no error code",
    "single thread before producer/consumer start"
)
SLIME_RT_CONTRACT(
    "slime-rt-app",
    size_t,
    slime_audio_ring_pop,
    (slime_audio_ring_t *ring, float *dst, size_t sample_count),
    "ring=borrowed_opaque (caller-owned slime_audio_ring_t borrowed for this call; callee does not free); dst=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns number of samples transferred (0 on full/empty/NULL ring); no error code",
    "SPSC: exactly one consumer thread calls pop; one producer calls push; do not call concurrently from multiple consumers"
)
SLIME_RT_CONTRACT(
    "slime-rt-app",
    size_t,
    slime_audio_ring_push,
    (slime_audio_ring_t *ring, const float *src, size_t sample_count),
    "ring=borrowed_opaque (caller-owned slime_audio_ring_t borrowed for this call; callee does not free); src=borrowed_in (read-only pointer to float; caller retains ownership for the call)",
    "returns number of samples transferred (0 on full/empty/NULL ring); no error code",
    "SPSC: exactly one producer thread calls push; one consumer calls pop; do not call concurrently from multiple producers"
)

/* ===== service: slime-rt-desktop (114 exported functions) ===== */
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_a11y_attach_linux,
    (slime_a11y_v1_t *a11y),
    "a11y=borrowed_opaque (caller-owned slime_a11y_v1_t borrowed for this call; callee does not free)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only for platform adapter attachment"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_a11y_attach_macos_view,
    (slime_a11y_v1_t *a11y, void *ns_view),
    "a11y=borrowed_opaque (caller-owned slime_a11y_v1_t borrowed for this call; callee does not free); ns_view=borrowed_mut (caller-owned writable buffer/storage for this call; callee does not free)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only for platform adapter attachment"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_a11y_attach_macos_window,
    (slime_a11y_v1_t *a11y, void *ns_window, const char *window_class_name),
    "a11y=borrowed_opaque (caller-owned slime_a11y_v1_t borrowed for this call; callee does not free); ns_window=borrowed_mut (caller-owned writable buffer/storage for this call; callee does not free); window_class_name=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only for platform adapter attachment"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_a11y_attach_windows_hwnd,
    (slime_a11y_v1_t *a11y, void *hwnd),
    "a11y=borrowed_opaque (caller-owned slime_a11y_v1_t borrowed for this call; callee does not free); hwnd=borrowed_mut (caller-owned writable buffer/storage for this call; callee does not free)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only for platform adapter attachment"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_a11y_commit,
    (slime_a11y_v1_t *a11y, const slime_desktop_a11y_node_t *nodes, size_t count, uint64_t focus_id),
    "a11y=borrowed_opaque (caller-owned slime_a11y_v1_t borrowed for this call; callee does not free); nodes=borrowed_in (read-only pointer to slime_desktop_a11y_node_t; caller retains ownership for the call)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only for platform adapter update; tree is mutex-protected internally"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_a11y_count,
    (const slime_a11y_v1_t *a11y, size_t *out_count),
    "a11y=borrowed_in (read-only pointer to slime_a11y_v1_t; caller retains ownership for the call); out_count=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_a11y_create,
    (slime_a11y_v1_t **out_a11y),
    "out_a11y=owned_out_transfer (callee allocates/writes; caller owns and releases via matching free/destroy API)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "any thread (returns isolated a11y context with internal mutex)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    void,
    slime_a11y_destroy,
    (slime_a11y_v1_t *a11y),
    "a11y=owned_consumed (callee frees/releases; caller must not use pointer after)",
    "no error return; invalid handle/args no-op; never unwinds",
    "caller thread after other a11y users stop"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_a11y_dispatch_action,
    (slime_a11y_v1_t *a11y, uint64_t node_id, slime_desktop_a11y_action_t action, const char *value_utf8),
    "a11y=borrowed_opaque (caller-owned slime_a11y_v1_t borrowed for this call; callee does not free); value_utf8=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_a11y_find_and_action,
    (slime_a11y_v1_t *a11y, const char *name_utf8, uint32_t role_or_zero, slime_desktop_a11y_action_t action, const char *value_utf8),
    "a11y=borrowed_opaque (caller-owned slime_a11y_v1_t borrowed for this call; callee does not free); name_utf8=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership); value_utf8=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_a11y_find_by_name,
    (const slime_a11y_v1_t *a11y, const char *name_utf8, uint32_t role_or_zero, uint64_t *out_id),
    "a11y=borrowed_in (read-only pointer to slime_a11y_v1_t; caller retains ownership for the call); name_utf8=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership); out_id=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_a11y_get_node,
    (const slime_a11y_v1_t *a11y, uint64_t id, slime_desktop_a11y_node_t *out_node, char *name_buf, size_t name_cap, char *value_buf, size_t value_cap),
    "a11y=borrowed_in (read-only pointer to slime_a11y_v1_t; caller retains ownership for the call); out_node=borrowed_out (caller-owned storage written for this call; caller keeps ownership); name_buf=borrowed_mut (caller-owned writable buffer/storage for this call; callee does not free); value_buf=borrowed_mut (caller-owned writable buffer/storage for this call; callee does not free)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    int,
    slime_a11y_has_platform_adapter,
    (const slime_a11y_v1_t *a11y),
    "a11y=borrowed_in (read-only pointer to slime_a11y_v1_t; caller retains ownership for the call)",
    "returns boolean/enum/int status: 0 or 1 where documented (e.g. pop_action 1 event popped, 0 empty), invalid args return 0; no error code; never unwinds",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    const char *,
    slime_a11y_last_error,
    (const slime_a11y_v1_t *a11y),
    "return=borrowed_callee (owned by object; valid until next mutation/finalize/destroy; do not free); a11y=borrowed_in (read-only pointer to slime_a11y_v1_t; caller retains ownership for the call)",
    "returns value or borrowed static/context string (empty/0 for absent); no error code; never unwinds",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    int,
    slime_a11y_pop_action,
    (slime_a11y_v1_t *a11y, slime_desktop_event_t *out_ev),
    "a11y=borrowed_opaque (caller-owned slime_a11y_v1_t borrowed for this call; callee does not free); out_ev=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns boolean/enum/int status: 0 or 1 where documented (e.g. pop_action 1 event popped, 0 empty), invalid args return 0; no error code; never unwinds",
    "any thread for queue access (per-object mutex); UI thread drains events"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_a11y_set_focus_state,
    (slime_a11y_v1_t *a11y, int is_focused),
    "a11y=borrowed_opaque (caller-owned slime_a11y_v1_t borrowed for this call; callee does not free)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_a11y_set_root_bounds,
    (slime_a11y_v1_t *a11y, double x, double y, double w, double h),
    "a11y=borrowed_opaque (caller-owned slime_a11y_v1_t borrowed for this call; callee does not free)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_a11y_set_window_title,
    (slime_a11y_v1_t *a11y, const char *title_utf8),
    "a11y=borrowed_opaque (caller-owned slime_a11y_v1_t borrowed for this call; callee does not free); title_utf8=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    void,
    slime_cap_desktop_a11y_begin,
    (uint64_t win),
    "no pointer parameters or return; all values passed by value",
    "no error return; invalid handle/args no-op; never unwinds",
    "main/UI thread only (accessibility staging)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    int32_t,
    slime_cap_desktop_a11y_commit,
    (uint64_t win, uint64_t focus_id),
    "no pointer parameters or return; all values passed by value",
    "returns uint32/int32 cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "main/UI thread only (accessibility commit)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    void,
    slime_cap_desktop_a11y_push,
    (uint64_t win, uint64_t id, uint64_t parent_id, uint32_t role, uint32_t flags, const uint8_t *name_ptr, uint64_t name_len, const uint8_t *val_ptr, uint64_t val_len, float x, float y, float w, float h, int32_t sel_start, int32_t sel_end),
    "name_ptr=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); val_ptr=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership)",
    "no error return; invalid handle/args no-op; never unwinds",
    "main/UI thread only (accessibility staging)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    int32_t,
    slime_cap_desktop_begin_frame,
    (uint64_t win, uint64_t *out_dt_ns),
    "out_dt_ns=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns uint32/int32 cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "main/UI thread only"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    int32_t,
    slime_cap_desktop_clear,
    (uint64_t win, uint32_t color),
    "no pointer parameters or return; all values passed by value",
    "returns uint32/int32 cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "main/UI thread only"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    int32_t,
    slime_cap_desktop_clipboard_get,
    (uint64_t win, uint8_t **out_ptr, uint64_t *out_len),
    "out_ptr=owned_out_transfer (callee allocates/writes; caller owns and releases via matching free/destroy API); out_len=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns uint32/int32 cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "main/UI thread only"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    int32_t,
    slime_cap_desktop_clipboard_set,
    (uint64_t win, const uint8_t *ptr, uint64_t len),
    "ptr=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership)",
    "returns uint32/int32 cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "main/UI thread only"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    int32_t,
    slime_cap_desktop_close,
    (uint64_t win),
    "no pointer parameters or return; all values passed by value",
    "returns uint32/int32 cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "main/UI thread only (desktop/window lifecycle)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    int32_t,
    slime_cap_desktop_draw_line,
    (uint64_t win, float x0, float y0, float x1, float y1, float thickness, uint32_t color),
    "no pointer parameters or return; all values passed by value",
    "returns uint32/int32 cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "main/UI thread only"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    int32_t,
    slime_cap_desktop_draw_text,
    (uint64_t win, const uint8_t *ptr, uint64_t len, float x, float y, float font_px, uint32_t color, uint32_t flags),
    "ptr=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership)",
    "returns uint32/int32 cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "main/UI thread only"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    int32_t,
    slime_cap_desktop_end_frame,
    (uint64_t win),
    "no pointer parameters or return; all values passed by value",
    "returns uint32/int32 cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "main/UI thread only"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    float,
    slime_cap_desktop_event_f32,
    (uint64_t win, uint32_t field),
    "no pointer parameters or return; all values passed by value",
    "returns value or borrowed static/context string (empty/0 for absent); no error code; never unwinds",
    "any thread (bridge handle tables and desktop state are mutex-protected)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    int32_t,
    slime_cap_desktop_event_text,
    (uint64_t win, uint8_t **out_ptr, uint64_t *out_len),
    "out_ptr=owned_out_transfer (callee allocates/writes; caller owns and releases via matching free/destroy API); out_len=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns uint32/int32 cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (bridge handle tables and desktop state are mutex-protected)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    uint32_t,
    slime_cap_desktop_event_u32,
    (uint64_t win, uint32_t field),
    "no pointer parameters or return; all values passed by value",
    "returns value or borrowed static/context string (empty/0 for absent); no error code; never unwinds",
    "any thread (bridge handle tables and desktop state are mutex-protected)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    int32_t,
    slime_cap_desktop_file_close,
    (uint64_t fh),
    "no pointer parameters or return; all values passed by value",
    "returns uint32/int32 cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (bridge handle tables and desktop state are mutex-protected)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    int32_t,
    slime_cap_desktop_file_read,
    (uint64_t fh, uint64_t offset, uint64_t limit, uint8_t **out_ptr, uint64_t *out_len),
    "out_ptr=owned_out_transfer (callee allocates/writes; caller owns and releases via matching free/destroy API); out_len=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns uint32/int32 cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (bridge handle tables and desktop state are mutex-protected); file handle must not be used after close"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    int32_t,
    slime_cap_desktop_file_display_name,
    (uint64_t fh, uint8_t **out_ptr, uint64_t *out_len),
    "out_ptr=owned_out_transfer (callee allocates/writes; caller owns and releases via slime_cap_desktop_free_buf); out_len=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns uint32/int32 cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (bridge handle tables and desktop state are mutex-protected); file handle must not be used after close"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    int32_t,
    slime_cap_desktop_file_write,
    (uint64_t fh, const uint8_t *ptr, uint64_t len, uint64_t *out_written),
    "ptr=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out_written=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns uint32/int32 cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (bridge handle tables and desktop state are mutex-protected); file grant table shared; use owner thread"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    int32_t,
    slime_cap_desktop_fill_circle,
    (uint64_t win, float cx, float cy, float radius, uint32_t color),
    "no pointer parameters or return; all values passed by value",
    "returns uint32/int32 cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "main/UI thread only"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    int32_t,
    slime_cap_desktop_fill_rect,
    (uint64_t win, float x, float y, float w, float h, float radius, uint32_t color),
    "no pointer parameters or return; all values passed by value",
    "returns uint32/int32 cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "main/UI thread only"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    void,
    slime_cap_desktop_free_buf,
    (void *p),
    "p=owned_consumed (callee frees/releases; caller must not use pointer after)",
    "no error return; invalid handle/args no-op; never unwinds",
    "any thread; frees buffer returned by bridge"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    int32_t,
    slime_cap_desktop_get_size,
    (uint64_t win, uint64_t *out_wh_packed),
    "out_wh_packed=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns uint32/int32 cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "any thread (desktop state protected by mutex); SDL window operations require main/UI thread"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    void,
    slime_cap_desktop_menu_begin,
    (uint64_t win),
    "no pointer parameters or return; all values passed by value",
    "no error return; invalid handle/args no-op; never unwinds",
    "main/UI thread only (menu staging)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    int32_t,
    slime_cap_desktop_menu_commit,
    (uint64_t win),
    "no pointer parameters or return; all values passed by value",
    "returns uint32/int32 cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "main/UI thread only (menu commit)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    void,
    slime_cap_desktop_menu_push,
    (uint64_t win, uint64_t id, uint64_t parent_id, const uint8_t *lbl_ptr, uint64_t lbl_len, const uint8_t *sc_ptr, uint64_t sc_len, uint32_t flags),
    "lbl_ptr=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); sc_ptr=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership)",
    "no error return; invalid handle/args no-op; never unwinds",
    "main/UI thread only (menu staging)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    int32_t,
    slime_cap_desktop_next_event,
    (uint64_t win, int32_t timeout_ms, uint32_t *out_kind),
    "out_kind=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns uint32/int32 cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "main/UI thread only (SDL event queue)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    int32_t,
    slime_cap_desktop_open,
    (const uint8_t *title_ptr, uint64_t title_len, uint32_t width, uint32_t height, uint64_t *out_win),
    "title_ptr=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out_win=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns uint32/int32 cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "main/UI thread only"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    int32_t,
    slime_cap_desktop_open_file_dialog,
    (uint64_t win, const uint8_t *np, uint64_t nl, const uint8_t *fp, uint64_t fl, uint64_t *out_file),
    "np=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); fp=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out_file=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns uint32/int32 cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "main/UI thread only"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    int32_t,
    slime_cap_desktop_pop_clip,
    (uint64_t win),
    "no pointer parameters or return; all values passed by value",
    "returns uint32/int32 cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "main/UI thread only"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    int32_t,
    slime_cap_desktop_push_clip,
    (uint64_t win, float x, float y, float w, float h),
    "no pointer parameters or return; all values passed by value",
    "returns uint32/int32 cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "main/UI thread only"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    int32_t,
    slime_cap_desktop_save_file_dialog,
    (uint64_t win, const uint8_t *np, uint64_t nl, const uint8_t *fp, uint64_t fl, uint64_t *out_file),
    "np=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); fp=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out_file=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns uint32/int32 cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "main/UI thread only"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    int32_t,
    slime_cap_desktop_stroke_rect,
    (uint64_t win, float x, float y, float w, float h, float thickness, float radius, uint32_t color),
    "no pointer parameters or return; all values passed by value",
    "returns uint32/int32 cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "main/UI thread only"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    int32_t,
    slime_cap_desktop_text_input_start,
    (uint64_t win, float x, float y, float w, float h),
    "no pointer parameters or return; all values passed by value",
    "returns uint32/int32 cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "main/UI thread only"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    int32_t,
    slime_cap_desktop_text_input_stop,
    (uint64_t win),
    "no pointer parameters or return; all values passed by value",
    "returns uint32/int32 cast of SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds",
    "main/UI thread only"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    float,
    slime_cap_desktop_text_width,
    (uint64_t win, const uint8_t *ptr, uint64_t len, float font_px, uint32_t flags),
    "ptr=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership)",
    "returns value or borrowed static/context string (empty/0 for absent); no error code; never unwinds",
    "main/UI thread only"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_desktop_a11y_commit,
    (slime_desktop_v1_t *ctx, uint64_t win, const slime_desktop_a11y_node_t *nodes, size_t count, uint64_t focus_id),
    "ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees); nodes=borrowed_in (read-only pointer to slime_desktop_a11y_node_t; caller retains ownership for the call)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context and accessibility adapters are not thread-safe)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_desktop_backend_t,
    slime_desktop_backend_kind,
    (const slime_desktop_v1_t *ctx),
    "ctx=borrowed_in (read-only pointer to slime_desktop_v1_t; caller retains ownership for the call)",
    "returns backend enum value; never fails",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    const char *,
    slime_desktop_backend_name,
    (const slime_desktop_v1_t *ctx),
    "return=borrowed_static (valid for process lifetime; do not free); ctx=borrowed_in (read-only pointer to slime_desktop_v1_t; caller retains ownership for the call)",
    "returns value or borrowed static/context string (empty/0 for absent); no error code; never unwinds",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_desktop_begin_frame,
    (slime_desktop_v1_t *ctx, uint64_t win, uint64_t *out_dt_ns),
    "ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees); out_dt_ns=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_desktop_capture_rgba,
    (slime_desktop_v1_t *ctx, uint64_t win, uint32_t *out_pixel_w, uint32_t *out_pixel_h, uint8_t *dst_rgba, size_t dst_cap, size_t *out_needed),
    "ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees); out_pixel_w=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_pixel_h=borrowed_out (caller-owned storage written for this call; caller keeps ownership); dst_rgba=borrowed_mut (caller-owned writable buffer/storage for this call; callee does not free); out_needed=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_desktop_clear,
    (slime_desktop_v1_t *ctx, uint64_t win, slime_rgba_t color),
    "ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_desktop_clipboard_get,
    (slime_desktop_v1_t *ctx, uint64_t win, char *dst_utf8, size_t dst_cap, size_t *out_len),
    "ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees); dst_utf8=borrowed_mut (caller-owned writable buffer/storage for this call; callee does not free); out_len=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_desktop_clipboard_set,
    (slime_desktop_v1_t *ctx, uint64_t win, const char *text_utf8, size_t text_len),
    "ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees); text_utf8=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_desktop_close,
    (slime_desktop_v1_t *ctx, uint64_t win),
    "ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_desktop_create_denied,
    (slime_desktop_v1_t **out_ctx),
    "out_ctx=owned_out_transfer (callee allocates/writes; caller owns and releases via matching free/destroy API)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "any thread (returns isolated denied context)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_desktop_create_headless,
    (uint32_t options, slime_desktop_v1_t **out_ctx),
    "out_ctx=owned_out_transfer (callee allocates/writes; caller owns and releases via matching free/destroy API)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "any thread (returns isolated headless context; UI calls on its owner thread)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_desktop_create_replay,
    (const uint8_t *record_bytes, size_t record_len, slime_desktop_v1_t **out_ctx),
    "record_bytes=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out_ctx=owned_out_transfer (callee allocates/writes; caller owns and releases via matching free/destroy API)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "any thread (returns isolated replay context; UI calls on its owner thread)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_desktop_create_sdl,
    (uint32_t options, slime_desktop_v1_t **out_ctx),
    "out_ctx=owned_out_transfer (callee allocates/writes; caller owns and releases via matching free/destroy API)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (SDL/AppKit windowing)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    void,
    slime_desktop_destroy,
    (slime_desktop_v1_t *ctx),
    "ctx=owned_consumed (callee frees/releases; caller must not use pointer after)",
    "no error return; invalid handle/args no-op; never unwinds",
    "main/UI thread only after all windows/files closed"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_desktop_draw_image,
    (slime_desktop_v1_t *ctx, uint64_t win, uint64_t image, float dx, float dy, float dw, float dh),
    "ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_desktop_draw_line,
    (slime_desktop_v1_t *ctx, uint64_t win, float x0, float y0, float x1, float y1, float thickness, slime_rgba_t color),
    "ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_desktop_draw_text,
    (slime_desktop_v1_t *ctx, uint64_t win, const char *text_utf8, size_t text_len, float x, float y, float font_px, slime_rgba_t color, uint32_t flags),
    "ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees); text_utf8=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_desktop_end_frame,
    (slime_desktop_v1_t *ctx, uint64_t win),
    "ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_desktop_file_close,
    (slime_desktop_v1_t *ctx, uint64_t file_handle),
    "ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_desktop_file_display_name,
    (const slime_desktop_v1_t *ctx, uint64_t file_handle, const char **out_name, size_t *out_len),
    "ctx=borrowed_in (read-only pointer to slime_desktop_v1_t; caller retains ownership for the call); out_name=owned_out_transfer (callee allocates/writes; caller owns and releases via matching free/destroy API); out_len=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_desktop_file_read,
    (slime_desktop_v1_t *ctx, uint64_t file_handle, uint64_t offset, uint8_t *dst, size_t cap, size_t *out_read),
    "ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees); dst=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_read=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_desktop_file_write,
    (slime_desktop_v1_t *ctx, uint64_t file_handle, const uint8_t *src, size_t len, size_t *out_written),
    "ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees); src=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out_written=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_desktop_fill_circle,
    (slime_desktop_v1_t *ctx, uint64_t win, float cx, float cy, float radius, slime_rgba_t color),
    "ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_desktop_fill_rect,
    (slime_desktop_v1_t *ctx, uint64_t win, float x, float y, float w, float h, float radius, slime_rgba_t color),
    "ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_desktop_fill_triangle,
    (slime_desktop_v1_t *ctx, uint64_t win, float x0, float y0, float x1, float y1, float x2, float y2, slime_rgba_t color),
    "ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    float,
    slime_desktop_get_refresh_hz,
    (const slime_desktop_v1_t *ctx, uint64_t win),
    "ctx=borrowed_in (read-only pointer to slime_desktop_v1_t; caller retains ownership for the call)",
    "returns value or borrowed static/context string (empty/0 for absent); no error code; never unwinds",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_desktop_get_size,
    (const slime_desktop_v1_t *ctx, uint64_t win, uint32_t *out_logical_w, uint32_t *out_logical_h, uint32_t *out_pixel_w, uint32_t *out_pixel_h, float *out_scale),
    "ctx=borrowed_in (read-only pointer to slime_desktop_v1_t; caller retains ownership for the call); out_logical_w=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_logical_h=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_pixel_w=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_pixel_h=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_scale=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_desktop_get_stats,
    (const slime_desktop_v1_t *ctx, uint64_t win, slime_desktop_stats_t *out_stats),
    "ctx=borrowed_in (read-only pointer to slime_desktop_v1_t; caller retains ownership for the call); out_stats=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_desktop_image_create,
    (slime_desktop_v1_t *ctx, uint64_t win, const uint8_t *rgba_pixels, uint32_t width, uint32_t height, uint64_t *out_image),
    "ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees); rgba_pixels=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out_image=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_desktop_image_destroy,
    (slime_desktop_v1_t *ctx, uint64_t win, uint64_t image),
    "ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    int,
    slime_desktop_is_software,
    (const slime_desktop_v1_t *ctx, uint64_t win),
    "ctx=borrowed_in (read-only pointer to slime_desktop_v1_t; caller retains ownership for the call)",
    "returns boolean/enum/int status: 0 or 1 where documented (e.g. pop_action 1 event popped, 0 empty), invalid args return 0; no error code; never unwinds",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_desktop_load_font_memory,
    (slime_desktop_v1_t *ctx, const uint8_t *ttf_bytes, size_t len),
    "ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees); ttf_bytes=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_desktop_measure_text,
    (slime_desktop_v1_t *ctx, uint64_t win, const char *text_utf8, size_t text_len, float font_px, uint32_t flags, float *out_w, float *out_h),
    "ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees); text_utf8=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership); out_w=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_h=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_desktop_menu_set,
    (slime_desktop_v1_t *ctx, uint64_t win, const slime_desktop_menu_item_t *items, size_t count),
    "ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees); items=borrowed_in (read-only pointer to slime_desktop_menu_item_t; caller retains ownership for the call)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_desktop_next_event,
    (slime_desktop_v1_t *ctx, uint64_t win, int32_t timeout_ms, slime_desktop_event_t *out_ev),
    "ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees); out_ev=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_desktop_open,
    (slime_desktop_v1_t *ctx, const char *title_utf8, uint32_t width, uint32_t height, uint32_t flags, uint64_t *out_win),
    "ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees); title_utf8=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership); out_win=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_desktop_open_file_dialog,
    (slime_desktop_v1_t *ctx, uint64_t win, const char *default_name, const char *filter_spec, uint64_t *out_file, char *name_buf, size_t name_cap, size_t *out_name_len),
    "ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees); default_name=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership); filter_spec=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership); out_file=borrowed_out (caller-owned storage written for this call; caller keeps ownership); name_buf=borrowed_mut (caller-owned writable buffer/storage for this call; callee does not free); out_name_len=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_desktop_pop_clip,
    (slime_desktop_v1_t *ctx, uint64_t win),
    "ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_desktop_push_clip,
    (slime_desktop_v1_t *ctx, uint64_t win, float x, float y, float w, float h),
    "ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_desktop_record_bytes,
    (const slime_desktop_v1_t *ctx, const uint8_t **out_ptr, size_t *out_len),
    "ctx=borrowed_in (read-only pointer to slime_desktop_v1_t; caller retains ownership for the call); out_ptr=owned_out_transfer (callee allocates/writes; caller owns and releases via matching free/destroy API); out_len=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_desktop_record_start,
    (slime_desktop_v1_t *ctx),
    "ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_desktop_record_stop,
    (slime_desktop_v1_t *ctx),
    "ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_desktop_replay_last_saved,
    (const slime_desktop_v1_t *ctx, const uint8_t **out_ptr, size_t *out_len),
    "ctx=borrowed_in (read-only pointer to slime_desktop_v1_t; caller retains ownership for the call); out_ptr=owned_out_transfer (callee allocates/writes; caller owns and releases via matching free/destroy API); out_len=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_desktop_replay_push_event,
    (slime_desktop_v1_t *ctx, const slime_desktop_event_t *ev),
    "ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees); ev=borrowed_in (read-only pointer to slime_desktop_event_t; caller retains ownership for the call)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context is not thread-safe)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_desktop_replay_queue_open_file,
    (slime_desktop_v1_t *ctx, const char *display_name, const uint8_t *data, size_t len),
    "ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees); display_name=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership); data=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context is not thread-safe)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_desktop_replay_queue_save_file,
    (slime_desktop_v1_t *ctx, const char *display_name),
    "ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees); display_name=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context is not thread-safe)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_desktop_save_file_dialog,
    (slime_desktop_v1_t *ctx, uint64_t win, const char *default_name, const char *filter_spec, uint64_t *out_file, char *name_buf, size_t name_cap, size_t *out_name_len),
    "ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees); default_name=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership); filter_spec=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership); out_file=borrowed_out (caller-owned storage written for this call; caller keeps ownership); name_buf=borrowed_mut (caller-owned writable buffer/storage for this call; callee does not free); out_name_len=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_desktop_set_scale,
    (slime_desktop_v1_t *ctx, uint64_t win, float scale),
    "ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_desktop_set_title,
    (slime_desktop_v1_t *ctx, uint64_t win, const char *title_utf8),
    "ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees); title_utf8=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_desktop_stroke_rect,
    (slime_desktop_v1_t *ctx, uint64_t win, float x, float y, float w, float h, float thickness, float radius, slime_rgba_t color),
    "ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_desktop_test_grant_path,
    (slime_desktop_v1_t *ctx, uint64_t win, int is_save, const char *path, uint64_t *out_file, char *name_buf, size_t name_cap, size_t *out_name_len),
    "ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees); path=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership); out_file=borrowed_out (caller-owned storage written for this call; caller keeps ownership); name_buf=borrowed_mut (caller-owned writable buffer/storage for this call; callee does not free); out_name_len=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_desktop_text_input_start,
    (slime_desktop_v1_t *ctx, uint64_t win, float x, float y, float w, float h),
    "ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_desktop_text_input_stop,
    (slime_desktop_v1_t *ctx, uint64_t win),
    "ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (desktop context and SDL/AppKit state are single-threaded)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    const char *,
    slime_macos_window_class_if_needs_forwarder,
    (void *ns_window),
    "return=borrowed_static (valid for process lifetime; do not free); ns_window=borrowed_mut (caller-owned writable buffer/storage for this call; callee does not free)",
    "returns value or borrowed static/context string (empty/0 for absent); no error code; never unwinds",
    "main/UI thread only (AppKit class registration)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    void,
    slime_menu_macos_clear,
    (void),
    "no pointer parameters or return; all values passed by value",
    "no error return; invalid handle/args no-op; never unwinds",
    "main/UI thread only (AppKit NSMenu)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    slime_io_err_t,
    slime_menu_macos_set,
    (const slime_desktop_menu_item_t *items, size_t count, slime_menu_macos_action_cb cb, void *userdata),
    "items=borrowed_in (read-only pointer to slime_desktop_menu_item_t; caller retains ownership for the call); userdata=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees)",
    "returns SLIME_IO_OK(0) or slime_io_err_t (1 NOT_FOUND,2 ALREADY_EXISTS,3 PERMISSION_DENIED,4 WOULD_BLOCK,5 CONN_REFUSED,6 CONN_RESET,7 NO_SPACE,8 IO,9 INVALID_INPUT,10 NOT_SUPPORTED,11 TIMED_OUT,12 CANCELLED,13 EOF,14 LIMIT_EXCEEDED,15 CLOSED,16 STALE_HANDLE,17 PATH_ESCAPE,255 OTHER); never unwinds; stale window/file/image handles -> STALE_HANDLE; invalid args -> INVALID_INPUT; ungranted -> PERMISSION_DENIED",
    "main/UI thread only (AppKit NSMenu)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    const char *,
    slime_win_backend,
    (void),
    "return=borrowed_static (valid for process lifetime; do not free)",
    "returns value or borrowed static/context string (empty/0 for absent); no error code; never unwinds",
    "any thread; returns static backend name"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    void,
    slime_win_close,
    (SlimeWindow *w),
    "w=owned_consumed (callee frees/releases; caller must not use pointer after)",
    "no error return; invalid handle/args no-op; never unwinds",
    "main/UI thread only (SDL3 window)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    void,
    slime_win_get_stats,
    (const SlimeWindow *w, SlimeWindowStats *out),
    "w=borrowed_in (read-only pointer to SlimeWindow; caller retains ownership for the call); out=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "no error return; invalid handle/args no-op; never unwinds",
    "main/UI thread only (reads SDL window state)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    SlimeWindow *,
    slime_win_open,
    (const char *title, uint32_t width, uint32_t height),
    "return=owned_caller (release via slime_win_close); title=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership)",
    "no error return; invalid handle/args no-op; never unwinds",
    "main/UI thread only (SDL3 window)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    int,
    slime_win_poll_events,
    (SlimeWindow *w, SlimeInput *input, SlimeFrameBuffer *fb),
    "w=borrowed_opaque (caller-owned SlimeWindow borrowed for this call; callee does not free); input=borrowed_opaque (caller-owned SlimeInput borrowed for this call; callee does not free); fb=borrowed_opaque (caller-owned SlimeFrameBuffer borrowed for this call; callee does not free)",
    "returns boolean/enum/int status: 0 or 1 where documented (e.g. pop_action 1 event popped, 0 empty), invalid args return 0; no error code; never unwinds",
    "main/UI thread only (SDL3 events)"
)
SLIME_RT_CONTRACT(
    "slime-rt-desktop",
    int,
    slime_win_present,
    (SlimeWindow *w, const SlimeFrameBuffer *fb),
    "w=borrowed_opaque (caller-owned SlimeWindow borrowed for this call; callee does not free); fb=borrowed_in (read-only pointer to SlimeFrameBuffer; caller retains ownership for the call)",
    "returns boolean/enum/int status: 0 or 1 where documented (e.g. pop_action 1 event popped, 0 empty), invalid args return 0; no error code; never unwinds",
    "main/UI thread only (SDL3 present)"
)

/* ===== service: slime-rt-tls (33 exported functions) ===== */
SLIME_RT_CONTRACT(
    "slime-rt-tls",
    int,
    main,
    (int argc, char **argv),
    "argv=borrowed_in (OS argv array valid for process lifetime; read-only)",
    "returns process exit status 0 on success or nonzero on failed assertion/setup; diagnostics on stderr; no unwind across entry",
    "process main thread only; argv strings borrowed from OS for process lifetime"
)
SLIME_RT_CONTRACT(
    "slime-rt-tls",
    int32_t,
    slime_cap_tls_client_ctx,
    (const uint8_t *ca, uint64_t ca_len, uint8_t use_system_roots, uint32_t min_version, const uint8_t *alpn_csv, uint64_t alpn_len, uint64_t *out_h),
    "ca=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); alpn_csv=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out_h=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns SLIME_TLS_OK(0) or negative SLIME_TLS_ERR_* (-1 INVAL,-2 BAD_RECORD,-3 VERIFY,-4 IO,-5 UNSUPPORTED,-6 TIMEOUT); never unwinds; invalid args -> INVAL; NULL/stale handles -> INVAL; verify failures -> VERIFY with out_verify_code where present",
    "any thread (handle table mutex)"
)
SLIME_RT_CONTRACT(
    "slime-rt-tls",
    int32_t,
    slime_cap_tls_server_ctx,
    (const uint8_t *cert, uint64_t cert_len, const uint8_t *key, uint64_t key_len, uint32_t min_version, const uint8_t *alpn_csv, uint64_t alpn_len, uint64_t *out_h),
    "cert=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); key=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); alpn_csv=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out_h=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns SLIME_TLS_OK(0) or negative SLIME_TLS_ERR_* (-1 INVAL,-2 BAD_RECORD,-3 VERIFY,-4 IO,-5 UNSUPPORTED,-6 TIMEOUT); never unwinds; invalid args -> INVAL; NULL/stale handles -> INVAL; verify failures -> VERIFY with out_verify_code where present",
    "any thread (global TLS handle table is mutex-protected)"
)
SLIME_RT_CONTRACT(
    "slime-rt-tls",
    int32_t,
    slime_cap_tls_tlsclientctx_connect,
    (uint64_t ctx_h, uint64_t net_stream, const uint8_t *server_name, uint64_t sni_len, uint32_t timeout_ms, uint64_t *out_h),
    "server_name=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); out_h=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns SLIME_TLS_OK(0) or negative SLIME_TLS_ERR_* (-1 INVAL,-2 BAD_RECORD,-3 VERIFY,-4 IO,-5 UNSUPPORTED,-6 TIMEOUT); never unwinds; invalid args -> INVAL; NULL/stale handles -> INVAL; verify failures -> VERIFY with out_verify_code where present",
    "any thread (handle table mutex)"
)
SLIME_RT_CONTRACT(
    "slime-rt-tls",
    int32_t,
    slime_cap_tls_tlsclientctx_free,
    (uint64_t h),
    "no pointer parameters or return; all values passed by value",
    "returns SLIME_TLS_OK(0) or negative SLIME_TLS_ERR_* (-1 INVAL,-2 BAD_RECORD,-3 VERIFY,-4 IO,-5 UNSUPPORTED,-6 TIMEOUT); never unwinds; invalid args -> INVAL; NULL/stale handles -> INVAL; verify failures -> VERIFY with out_verify_code where present",
    "any thread (handle table mutex)"
)
SLIME_RT_CONTRACT(
    "slime-rt-tls",
    int32_t,
    slime_cap_tls_tlsserverctx_accept,
    (uint64_t ctx_h, uint64_t net_stream, uint32_t timeout_ms, uint64_t *out_h),
    "out_h=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns SLIME_TLS_OK(0) or negative SLIME_TLS_ERR_* (-1 INVAL,-2 BAD_RECORD,-3 VERIFY,-4 IO,-5 UNSUPPORTED,-6 TIMEOUT); never unwinds; invalid args -> INVAL; NULL/stale handles -> INVAL; verify failures -> VERIFY with out_verify_code where present",
    "any thread (handle table lookup; accepted stream handle returned)"
)
SLIME_RT_CONTRACT(
    "slime-rt-tls",
    uint64_t,
    slime_cap_tls_tlsserverctx_epoch,
    (uint64_t h),
    "no pointer parameters or return; all values passed by value",
    "returns value/epoch/version only (0 on invalid handle); no error code; never unwinds",
    "any thread (global TLS handle table lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-tls",
    int32_t,
    slime_cap_tls_tlsserverctx_free,
    (uint64_t h),
    "no pointer parameters or return; all values passed by value",
    "returns SLIME_TLS_OK(0) or negative SLIME_TLS_ERR_* (-1 INVAL,-2 BAD_RECORD,-3 VERIFY,-4 IO,-5 UNSUPPORTED,-6 TIMEOUT); never unwinds; invalid args -> INVAL; NULL/stale handles -> INVAL; verify failures -> VERIFY with out_verify_code where present",
    "any thread (handle table mutex)"
)
SLIME_RT_CONTRACT(
    "slime-rt-tls",
    int32_t,
    slime_cap_tls_tlsserverctx_rotate,
    (uint64_t h, const uint8_t *cert, uint64_t cert_len, const uint8_t *key, uint64_t key_len),
    "cert=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership); key=borrowed_bytes_in (read-only bytes valid for this call; caller retains ownership)",
    "returns SLIME_TLS_OK(0) or negative SLIME_TLS_ERR_* (-1 INVAL,-2 BAD_RECORD,-3 VERIFY,-4 IO,-5 UNSUPPORTED,-6 TIMEOUT); never unwinds; invalid args -> INVAL; NULL/stale handles -> INVAL; verify failures -> VERIFY with out_verify_code where present",
    "any thread (global TLS handle table and server context lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-tls",
    void,
    slime_cap_tls_tlsstream_alpn,
    (uint64_t h, const uint8_t **out_ptr, uint64_t *out_len),
    "out_ptr=owned_out_transfer (callee allocates/writes; caller owns and releases via matching free/destroy API); out_len=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "no error return; NULL handle no-op; never unwinds",
    "any thread (handle table lookup; copies metadata)"
)
SLIME_RT_CONTRACT(
    "slime-rt-tls",
    int32_t,
    slime_cap_tls_tlsstream_close,
    (uint64_t h),
    "no pointer parameters or return; all values passed by value",
    "returns SLIME_TLS_OK(0) or negative SLIME_TLS_ERR_* (-1 INVAL,-2 BAD_RECORD,-3 VERIFY,-4 IO,-5 UNSUPPORTED,-6 TIMEOUT); never unwinds; invalid args -> INVAL; NULL/stale handles -> INVAL; verify failures -> VERIFY with out_verify_code where present",
    "any thread (handle table mutex; closes stream once)"
)
SLIME_RT_CONTRACT(
    "slime-rt-tls",
    int32_t,
    slime_cap_tls_tlsstream_poll_ready,
    (uint64_t h, uint32_t interest, uint64_t deadline_ns, uint32_t *out_events),
    "out_events=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns SLIME_TLS_OK(0) or negative SLIME_TLS_ERR_* (-1 INVAL,-2 BAD_RECORD,-3 VERIFY,-4 IO,-5 UNSUPPORTED,-6 TIMEOUT); never unwinds; invalid args -> INVAL; NULL/stale handles -> INVAL; verify failures -> VERIFY with out_verify_code where present",
    "single thread per tls stream handle (caller serializes same stream)"
)
SLIME_RT_CONTRACT(
    "slime-rt-tls",
    int32_t,
    slime_cap_tls_tlsstream_read,
    (uint64_t h, uint8_t *buf, uint64_t cap, uint64_t *out_n),
    "buf=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_n=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns SLIME_TLS_OK(0) or negative SLIME_TLS_ERR_* (-1 INVAL,-2 BAD_RECORD,-3 VERIFY,-4 IO,-5 UNSUPPORTED,-6 TIMEOUT); never unwinds; invalid args -> INVAL; NULL/stale handles -> INVAL; verify failures -> VERIFY with out_verify_code where present",
    "single thread per tls stream handle (caller serializes same stream)"
)
SLIME_RT_CONTRACT(
    "slime-rt-tls",
    int32_t,
    slime_cap_tls_tlsstream_set_timeout,
    (uint64_t h, uint32_t read_ms, uint32_t write_ms),
    "no pointer parameters or return; all values passed by value",
    "returns SLIME_TLS_OK(0) or negative SLIME_TLS_ERR_* (-1 INVAL,-2 BAD_RECORD,-3 VERIFY,-4 IO,-5 UNSUPPORTED,-6 TIMEOUT); never unwinds; invalid args -> INVAL; NULL/stale handles -> INVAL; verify failures -> VERIFY with out_verify_code where present",
    "single thread per tls stream handle (caller serializes same stream)"
)
SLIME_RT_CONTRACT(
    "slime-rt-tls",
    int32_t,
    slime_cap_tls_tlsstream_shutdown,
    (uint64_t h),
    "no pointer parameters or return; all values passed by value",
    "returns SLIME_TLS_OK(0) or negative SLIME_TLS_ERR_* (-1 INVAL,-2 BAD_RECORD,-3 VERIFY,-4 IO,-5 UNSUPPORTED,-6 TIMEOUT); never unwinds; invalid args -> INVAL; NULL/stale handles -> INVAL; verify failures -> VERIFY with out_verify_code where present",
    "single thread per tls stream handle (caller serializes same stream)"
)
SLIME_RT_CONTRACT(
    "slime-rt-tls",
    uint32_t,
    slime_cap_tls_tlsstream_version,
    (uint64_t h),
    "no pointer parameters or return; all values passed by value",
    "returns value/epoch/version only (0 on invalid handle); no error code; never unwinds",
    "any thread (handle table lookup; reads connection metadata)"
)
SLIME_RT_CONTRACT(
    "slime-rt-tls",
    int32_t,
    slime_cap_tls_tlsstream_write,
    (uint64_t h, const uint8_t *buf, uint64_t len, uint64_t *out_n),
    "buf=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_n=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns SLIME_TLS_OK(0) or negative SLIME_TLS_ERR_* (-1 INVAL,-2 BAD_RECORD,-3 VERIFY,-4 IO,-5 UNSUPPORTED,-6 TIMEOUT); never unwinds; invalid args -> INVAL; NULL/stale handles -> INVAL; verify failures -> VERIFY with out_verify_code where present",
    "single thread per tls stream handle (caller serializes same stream)"
)
SLIME_RT_CONTRACT(
    "slime-rt-tls",
    int,
    slime_tls_accept_fd,
    (slime_tls_server_ctx_t *ctx, int fd, uint32_t timeout_ms, slime_tls_conn_t **out_conn),
    "ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees); out_conn=owned_out_transfer (callee allocates/writes; caller owns and releases via matching free/destroy API)",
    "returns SLIME_TLS_OK(0) or negative SLIME_TLS_ERR_* (-1 INVAL,-2 BAD_RECORD,-3 VERIFY,-4 IO,-5 UNSUPPORTED,-6 TIMEOUT); never unwinds; invalid args -> INVAL; NULL/stale handles -> INVAL; verify failures -> VERIFY with out_verify_code where present",
    "single thread per server context/fd stream; returns owned connection"
)
SLIME_RT_CONTRACT(
    "slime-rt-tls",
    int,
    slime_tls_client_ctx_create,
    (const char *ca_pem_path, bool use_system_roots, uint16_t min_version, const char *alpn_csv, slime_tls_client_ctx_t **out_ctx),
    "ca_pem_path=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership); alpn_csv=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership); out_ctx=owned_out_transfer (callee allocates/writes; caller owns and releases via matching free/destroy API)",
    "returns SLIME_TLS_OK(0) or negative SLIME_TLS_ERR_* (-1 INVAL,-2 BAD_RECORD,-3 VERIFY,-4 IO,-5 UNSUPPORTED,-6 TIMEOUT); never unwinds; invalid args -> INVAL; NULL/stale handles -> INVAL; verify failures -> VERIFY with out_verify_code where present",
    "any thread (returns new client context; immutable after create)"
)
SLIME_RT_CONTRACT(
    "slime-rt-tls",
    void,
    slime_tls_client_ctx_destroy,
    (slime_tls_client_ctx_t *ctx),
    "ctx=owned_consumed (callee frees/releases; caller must not use pointer after)",
    "no error return; NULL handle no-op; never unwinds",
    "caller thread after all connections using context finish"
)
SLIME_RT_CONTRACT(
    "slime-rt-tls",
    int,
    slime_tls_conn_alpn,
    (const slime_tls_conn_t *conn, char *buf, size_t cap),
    "conn=borrowed_in (read-only pointer to slime_tls_conn_t; caller retains ownership for the call); buf=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns SLIME_TLS_OK(0) or negative SLIME_TLS_ERR_* (-1 INVAL,-2 BAD_RECORD,-3 VERIFY,-4 IO,-5 UNSUPPORTED,-6 TIMEOUT); never unwinds; invalid args -> INVAL; NULL/stale handles -> INVAL; verify failures -> VERIFY with out_verify_code where present",
    "single thread per connection if concurrent mutation"
)
SLIME_RT_CONTRACT(
    "slime-rt-tls",
    void,
    slime_tls_conn_destroy,
    (slime_tls_conn_t *conn),
    "conn=owned_consumed (callee frees/releases; caller must not use pointer after)",
    "no error return; NULL handle no-op; never unwinds",
    "caller thread after all connection operations stop"
)
SLIME_RT_CONTRACT(
    "slime-rt-tls",
    int,
    slime_tls_conn_peer_cert_serial_hex,
    (const slime_tls_conn_t *conn, char *buf, size_t cap),
    "conn=borrowed_in (read-only pointer to slime_tls_conn_t; caller retains ownership for the call); buf=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns SLIME_TLS_OK(0) or negative SLIME_TLS_ERR_* (-1 INVAL,-2 BAD_RECORD,-3 VERIFY,-4 IO,-5 UNSUPPORTED,-6 TIMEOUT); never unwinds; invalid args -> INVAL; NULL/stale handles -> INVAL; verify failures -> VERIFY with out_verify_code where present",
    "single thread per connection if concurrent mutation"
)
SLIME_RT_CONTRACT(
    "slime-rt-tls",
    int,
    slime_tls_conn_poll_ready,
    (slime_tls_conn_t *conn, uint32_t interest, uint64_t deadline_ns, uint32_t *out_events),
    "conn=borrowed_opaque (caller-owned slime_tls_conn_t borrowed for this call; callee does not free); out_events=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns SLIME_TLS_OK(0) or negative SLIME_TLS_ERR_* (-1 INVAL,-2 BAD_RECORD,-3 VERIFY,-4 IO,-5 UNSUPPORTED,-6 TIMEOUT); never unwinds; invalid args -> INVAL; NULL/stale handles -> INVAL; verify failures -> VERIFY with out_verify_code where present",
    "single thread per connection (no internal lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-tls",
    int,
    slime_tls_conn_read,
    (slime_tls_conn_t *conn, uint8_t *buf, size_t cap, size_t *out_read),
    "conn=borrowed_opaque (caller-owned slime_tls_conn_t borrowed for this call; callee does not free); buf=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_read=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns SLIME_TLS_OK(0) or negative SLIME_TLS_ERR_* (-1 INVAL,-2 BAD_RECORD,-3 VERIFY,-4 IO,-5 UNSUPPORTED,-6 TIMEOUT); never unwinds; invalid args -> INVAL; NULL/stale handles -> INVAL; verify failures -> VERIFY with out_verify_code where present",
    "single thread per connection (no internal lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-tls",
    int,
    slime_tls_conn_set_timeouts,
    (slime_tls_conn_t *conn, uint32_t read_timeout_ms, uint32_t write_timeout_ms),
    "conn=borrowed_opaque (caller-owned slime_tls_conn_t borrowed for this call; callee does not free)",
    "returns SLIME_TLS_OK(0) or negative SLIME_TLS_ERR_* (-1 INVAL,-2 BAD_RECORD,-3 VERIFY,-4 IO,-5 UNSUPPORTED,-6 TIMEOUT); never unwinds; invalid args -> INVAL; NULL/stale handles -> INVAL; verify failures -> VERIFY with out_verify_code where present",
    "single thread per connection (no internal lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-tls",
    int,
    slime_tls_conn_shutdown,
    (slime_tls_conn_t *conn),
    "conn=borrowed_opaque (caller-owned slime_tls_conn_t borrowed for this call; callee does not free)",
    "returns SLIME_TLS_OK(0) or negative SLIME_TLS_ERR_* (-1 INVAL,-2 BAD_RECORD,-3 VERIFY,-4 IO,-5 UNSUPPORTED,-6 TIMEOUT); never unwinds; invalid args -> INVAL; NULL/stale handles -> INVAL; verify failures -> VERIFY with out_verify_code where present",
    "single thread per connection (no internal lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-tls",
    uint16_t,
    slime_tls_conn_version,
    (const slime_tls_conn_t *conn),
    "conn=borrowed_in (read-only pointer to slime_tls_conn_t; caller retains ownership for the call)",
    "returns value/epoch/version only (0 on invalid handle); no error code; never unwinds",
    "single thread per connection if concurrent read/write"
)
SLIME_RT_CONTRACT(
    "slime-rt-tls",
    int,
    slime_tls_conn_write,
    (slime_tls_conn_t *conn, const uint8_t *buf, size_t len, size_t *out_written),
    "conn=borrowed_opaque (caller-owned slime_tls_conn_t borrowed for this call; callee does not free); buf=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_written=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns SLIME_TLS_OK(0) or negative SLIME_TLS_ERR_* (-1 INVAL,-2 BAD_RECORD,-3 VERIFY,-4 IO,-5 UNSUPPORTED,-6 TIMEOUT); never unwinds; invalid args -> INVAL; NULL/stale handles -> INVAL; verify failures -> VERIFY with out_verify_code where present",
    "single thread per connection (no internal lock)"
)
SLIME_RT_CONTRACT(
    "slime-rt-tls",
    int,
    slime_tls_connect_fd,
    (slime_tls_client_ctx_t *ctx, int fd, const char *server_name, uint32_t timeout_ms, slime_tls_conn_t **out_conn, long *out_verify_code),
    "ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees); server_name=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership); out_conn=owned_out_transfer (callee allocates/writes; caller owns and releases via matching free/destroy API); out_verify_code=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns SLIME_TLS_OK(0) or negative SLIME_TLS_ERR_* (-1 INVAL,-2 BAD_RECORD,-3 VERIFY,-4 IO,-5 UNSUPPORTED,-6 TIMEOUT); never unwinds; invalid args -> INVAL; NULL/stale handles -> INVAL; verify failures -> VERIFY with out_verify_code where present",
    "caller thread; connection not shared"
)
SLIME_RT_CONTRACT(
    "slime-rt-tls",
    int,
    slime_tls_server_ctx_create,
    (const char *cert_pem_path, const char *key_pem_path, uint16_t min_version, const char *alpn_csv, slime_tls_server_ctx_t **out_ctx),
    "cert_pem_path=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership); key_pem_path=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership); alpn_csv=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership); out_ctx=owned_out_transfer (callee allocates/writes; caller owns and releases via matching free/destroy API)",
    "returns SLIME_TLS_OK(0) or negative SLIME_TLS_ERR_* (-1 INVAL,-2 BAD_RECORD,-3 VERIFY,-4 IO,-5 UNSUPPORTED,-6 TIMEOUT); never unwinds; invalid args -> INVAL; NULL/stale handles -> INVAL; verify failures -> VERIFY with out_verify_code where present",
    "any thread (returns new context; server context uses rwlock internally)"
)
SLIME_RT_CONTRACT(
    "slime-rt-tls",
    void,
    slime_tls_server_ctx_destroy,
    (slime_tls_server_ctx_t *ctx),
    "ctx=owned_consumed (callee frees/releases; caller must not use pointer after)",
    "no error return; NULL handle no-op; never unwinds",
    "caller thread after all connections using context finish"
)
SLIME_RT_CONTRACT(
    "slime-rt-tls",
    uint64_t,
    slime_tls_server_ctx_epoch,
    (const slime_tls_server_ctx_t *ctx),
    "ctx=borrowed_in (read-only pointer to slime_tls_server_ctx_t; caller retains ownership for the call)",
    "returns value/epoch/version only (0 on invalid handle); no error code; never unwinds",
    "any thread; epoch read synchronized by server context rwlock"
)
SLIME_RT_CONTRACT(
    "slime-rt-tls",
    int,
    slime_tls_server_ctx_rotate,
    (slime_tls_server_ctx_t *ctx, const char *cert_pem_path, const char *key_pem_path),
    "ctx=borrowed_opaque_ctx (caller-owned opaque context; callee neither inspects nor frees); cert_pem_path=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership); key_pem_path=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership)",
    "returns SLIME_TLS_OK(0) or negative SLIME_TLS_ERR_* (-1 INVAL,-2 BAD_RECORD,-3 VERIFY,-4 IO,-5 UNSUPPORTED,-6 TIMEOUT); never unwinds; invalid args -> INVAL; NULL/stale handles -> INVAL; verify failures -> VERIFY with out_verify_code where present",
    "any thread; rotate synchronized by server context rwlock"
)
SLIME_RT_CONTRACT(
    "slime-rt-tls",
    void,
    slime_tls_set_wait_hook,
    (slime_tls_wait_fn hook),
    "hook=callback (optional process-global cooperative fd wait hook; NULL clears)",
    "no error return; never unwinds",
    "process startup / any thread (atomic store)"
)


/* ===== service: slime-rt-native (57 exported functions) ===== */
SLIME_RT_CONTRACT(
    "slime-rt-native",
    int,
    main,
    (int argc, char **argv),
    "argv=borrowed_in (OS argv array valid for process lifetime; read-only)",
    "returns process exit status 0 on success or nonzero on failed assertion/setup; diagnostics on stderr; no unwind across entry",
    "process main thread only; argv strings borrowed from OS for process lifetime"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    void,
    slime_audio_clear,
    (SlimeAudio *audio),
    "audio=borrowed_opaque (caller-owned SlimeAudio borrowed for this call; callee does not free)",
    "no error return; invalid/NULL args are ignored or return 0/-1 where documented; never unwinds",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    void,
    slime_audio_free,
    (SlimeAudio *audio),
    "audio=borrowed_struct_released (callee releases internal resources; caller owns struct storage; do not reuse without init)",
    "no error return; invalid/NULL args are ignored or return 0/-1 where documented; never unwinds",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    uint64_t,
    slime_audio_hash_fnv1a,
    (const SlimeAudio *audio),
    "audio=borrowed_in (read-only pointer to SlimeAudio; caller retains ownership for the call)",
    "returns computed value (0 for invalid/NULL object); no error code",
    "any thread if no concurrent mutation of the object; read-only computation"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    int,
    slime_audio_init,
    (SlimeAudio *audio, uint32_t sample_rate, uint16_t channels, size_t cap_frames),
    "audio=borrowed_opaque (caller-owned SlimeAudio borrowed for this call; callee does not free)",
    "returns 0 on success, -1 on invalid args/OOM; no error code beyond return; never unwinds",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    void,
    slime_audio_init_borrowed,
    (SlimeAudio *audio, float *buf, uint32_t sample_rate, uint16_t channels, size_t cap_frames),
    "audio=borrowed_opaque (caller-owned SlimeAudio borrowed for this call; callee does not free); buf=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "no error return; invalid/NULL args are ignored or return 0/-1 where documented; never unwinds",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    float,
    slime_audio_peak,
    (const SlimeAudio *audio),
    "audio=borrowed_in (read-only pointer to SlimeAudio; caller retains ownership for the call)",
    "returns computed value (0 for invalid/NULL object); no error code",
    "any thread if no concurrent mutation of the object; read-only computation"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    int,
    slime_audio_push_frame,
    (SlimeAudio *audio, const float *frame_samples),
    "audio=borrowed_opaque (caller-owned SlimeAudio borrowed for this call; callee does not free); frame_samples=borrowed_in (read-only pointer to float; caller retains ownership for the call)",
    "returns 0 on success, -1 on invalid args/OOM; no error code beyond return; never unwinds",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    double,
    slime_audio_rms,
    (const SlimeAudio *audio),
    "audio=borrowed_in (read-only pointer to SlimeAudio; caller retains ownership for the call)",
    "returns computed value (0 for invalid/NULL object); no error code",
    "any thread if no concurrent mutation of the object; read-only computation"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    int,
    slime_audio_write_wav,
    (const SlimeAudio *audio, const char *path),
    "audio=borrowed_in (read-only pointer to SlimeAudio; caller retains ownership for the call); path=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership)",
    "returns 0 on success, -1 on invalid args/open/write failure (sets errno where applicable); never unwinds",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    void,
    slime_clock_init,
    (SlimeClock *clock, double fixed_dt, uint32_t max_substeps),
    "clock=borrowed_opaque (caller-owned SlimeClock borrowed for this call; callee does not free)",
    "no error return; invalid/NULL args are ignored or return 0/-1 where documented; never unwinds",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    uint32_t,
    slime_clock_step,
    (SlimeClock *clock, double delta_sec),
    "clock=borrowed_opaque (caller-owned SlimeClock borrowed for this call; callee does not free)",
    "returns number of fixed substeps executed (0..max_substeps); no error code",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    int,
    slime_directory_close,
    (SlimeDirectory *directory),
    "directory=borrowed_opaque (caller-owned SlimeDirectory borrowed for this call; callee does not free)",
    "returns value/status or void; invalid args return 0/-1 as documented; never unwinds",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    int,
    slime_directory_next,
    (SlimeDirectory *directory, SlimeBytes *name),
    "directory=borrowed_opaque (caller-owned SlimeDirectory borrowed for this call; callee does not free); name=borrowed_opaque (caller-owned SlimeBytes borrowed for this call; callee does not free)",
    "returns value/status or void; invalid args return 0/-1 as documented; never unwinds",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    int,
    slime_directory_open,
    (SlimeDirectory *out, const char *path),
    "out=borrowed_out (caller-owned storage written for this call; caller keeps ownership); path=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership)",
    "returns value/status or void; invalid args return 0/-1 as documented; never unwinds",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    int,
    slime_environment_read,
    (const char *name, uint8_t *dst, size_t capacity, size_t *len),
    "name=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership); dst=borrowed_out (caller-owned storage written for this call; caller keeps ownership); len=borrowed_opaque (caller-owned size_t borrowed for this call; callee does not free)",
    "returns value/status or void; invalid args return 0/-1 as documented; never unwinds",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    void,
    slime_fb_blend_pixel,
    (SlimeFrameBuffer *fb, int32_t x, int32_t y, uint8_t r, uint8_t g, uint8_t b, uint8_t a),
    "fb=borrowed_opaque (caller-owned SlimeFrameBuffer borrowed for this call; callee does not free)",
    "no error return; invalid/NULL args are ignored or return 0/-1 where documented; never unwinds",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    void,
    slime_fb_clear,
    (SlimeFrameBuffer *fb, uint8_t r, uint8_t g, uint8_t b, uint8_t a),
    "fb=borrowed_opaque (caller-owned SlimeFrameBuffer borrowed for this call; callee does not free)",
    "no error return; invalid/NULL args are ignored or return 0/-1 where documented; never unwinds",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    void,
    slime_fb_draw_circle,
    (SlimeFrameBuffer *fb, float cx, float cy, float radius, uint8_t r, uint8_t g, uint8_t b, uint8_t a),
    "fb=borrowed_opaque (caller-owned SlimeFrameBuffer borrowed for this call; callee does not free)",
    "no error return; invalid/NULL args are ignored or return 0/-1 where documented; never unwinds",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    void,
    slime_fb_draw_soa_particles,
    (SlimeFrameBuffer *fb, const float *pos_xy, const float *life, const float *color_rgba, size_t count, float radius),
    "fb=borrowed_opaque (caller-owned SlimeFrameBuffer borrowed for this call; callee does not free); pos_xy=borrowed_in (read-only pointer to float; caller retains ownership for the call); life=borrowed_in (read-only pointer to float; caller retains ownership for the call); color_rgba=borrowed_in (read-only pointer to float; caller retains ownership for the call)",
    "no error return; invalid/NULL args are ignored or return 0/-1 where documented; never unwinds",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    void,
    slime_fb_draw_text,
    (SlimeFrameBuffer *fb, int32_t x, int32_t y, const char *text, uint32_t scale, uint8_t r, uint8_t g, uint8_t b, uint8_t a),
    "fb=borrowed_opaque (caller-owned SlimeFrameBuffer borrowed for this call; callee does not free); text=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership)",
    "no error return; invalid/NULL args are ignored or return 0/-1 where documented; never unwinds",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    void,
    slime_fb_fill_rect,
    (SlimeFrameBuffer *fb, int32_t x, int32_t y, int32_t w, int32_t h, uint8_t r, uint8_t g, uint8_t b, uint8_t a),
    "fb=borrowed_opaque (caller-owned SlimeFrameBuffer borrowed for this call; callee does not free)",
    "no error return; invalid/NULL args are ignored or return 0/-1 where documented; never unwinds",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    void,
    slime_fb_fill_triangle,
    (SlimeFrameBuffer *fb, float x0, float y0, float x1, float y1, float x2, float y2, uint8_t r, uint8_t g, uint8_t b, uint8_t a),
    "fb=borrowed_opaque (caller-owned SlimeFrameBuffer borrowed for this call; callee does not free)",
    "no error return; invalid/NULL args are ignored or return 0/-1 where documented; never unwinds",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    void,
    slime_fb_free,
    (SlimeFrameBuffer *fb),
    "fb=borrowed_struct_released (callee releases internal resources; caller owns struct storage; do not reuse without init)",
    "no error return; invalid/NULL args are ignored or return 0/-1 where documented; never unwinds",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    uint64_t,
    slime_fb_hash_fnv1a,
    (const SlimeFrameBuffer *fb),
    "fb=borrowed_in (read-only pointer to SlimeFrameBuffer; caller retains ownership for the call)",
    "returns computed value (0 for invalid/NULL object); no error code",
    "any thread if no concurrent mutation of the object; read-only computation"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    int,
    slime_fb_init,
    (SlimeFrameBuffer *fb, uint32_t width, uint32_t height),
    "fb=borrowed_opaque (caller-owned SlimeFrameBuffer borrowed for this call; callee does not free)",
    "returns 0 on success, -1 on invalid args/OOM; no error code beyond return; never unwinds",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    int,
    slime_fb_write_png,
    (const SlimeFrameBuffer *fb, const char *path),
    "fb=borrowed_in (read-only pointer to SlimeFrameBuffer; caller retains ownership for the call); path=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership)",
    "returns 0 on success, -1 on invalid args/open/write failure (sets errno where applicable); never unwinds",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    int,
    slime_fb_write_ppm,
    (const SlimeFrameBuffer *fb, const char *path),
    "fb=borrowed_in (read-only pointer to SlimeFrameBuffer; caller retains ownership for the call); path=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership)",
    "returns 0 on success, -1 on invalid args/open/write failure (sets errno where applicable); never unwinds",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    void,
    slime_input_end_frame,
    (SlimeInput *input),
    "input=borrowed_opaque (caller-owned SlimeInput borrowed for this call; callee does not free)",
    "no error return; invalid/NULL args are ignored or return 0/-1 where documented; never unwinds",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    void,
    slime_input_init,
    (SlimeInput *input),
    "input=borrowed_opaque (caller-owned SlimeInput borrowed for this call; callee does not free)",
    "no error return; invalid/NULL args are ignored or return 0/-1 where documented; never unwinds",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    int,
    slime_input_is_down,
    (const SlimeInput *input, uint32_t key_id),
    "input=borrowed_in (read-only pointer to SlimeInput; caller retains ownership for the call)",
    "returns 1 when true, 0 when false/invalid input; no error code",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    void,
    slime_input_set_key,
    (SlimeInput *input, uint32_t key_id, int down),
    "input=borrowed_opaque (caller-owned SlimeInput borrowed for this call; callee does not free)",
    "no error return; invalid/NULL args are ignored or return 0/-1 where documented; never unwinds",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    void,
    slime_input_set_pointer,
    (SlimeInput *input, float x, float y, int down, uint32_t buttons),
    "input=borrowed_opaque (caller-owned SlimeInput borrowed for this call; callee does not free)",
    "no error return; invalid/NULL args are ignored or return 0/-1 where documented; never unwinds",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    int,
    slime_input_was_pressed,
    (const SlimeInput *input, uint32_t key_id),
    "input=borrowed_in (read-only pointer to SlimeInput; caller retains ownership for the call)",
    "returns 1 when true, 0 when false/invalid input; no error code",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    int,
    slime_input_was_released,
    (const SlimeInput *input, uint32_t key_id),
    "input=borrowed_in (read-only pointer to SlimeInput; caller retains ownership for the call)",
    "returns 1 when true, 0 when false/invalid input; no error code",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    int,
    slime_line_reader_init,
    (SlimeLineReader *r, SlimeStream *stream, uint8_t *chunk_buf, size_t chunk_cap, uint8_t *line_buf, size_t line_cap),
    "r=borrowed_opaque (caller-owned SlimeLineReader borrowed for this call; callee does not free); stream=borrowed_opaque (caller-owned SlimeStream borrowed for this call; callee does not free); chunk_buf=borrowed_mut (caller-owned writable buffer/storage for this call; callee does not free); line_buf=borrowed_mut (caller-owned writable buffer/storage for this call; callee does not free)",
    "returns value/status or void; invalid args return 0/-1 as documented; never unwinds",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    int,
    slime_line_reader_next,
    (SlimeLineReader *r, SlimeLineView *out),
    "r=borrowed_opaque (caller-owned SlimeLineReader borrowed for this call; callee does not free); out=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns value/status or void; invalid args return 0/-1 as documented; never unwinds",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    int,
    slime_monotonic_ns,
    (uint64_t *out),
    "out=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns value/status or void; invalid args return 0/-1 as documented; never unwinds",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    int,
    slime_process_argument,
    (int argc, char *const argv[], size_t index, SlimeBytes *arg),
    "argv=borrowed_in (OS argv array valid for process lifetime; read-only); arg=borrowed_opaque (caller-owned SlimeBytes borrowed for this call; callee does not free)",
    "returns value/status or void; invalid args return 0/-1 as documented; never unwinds",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    uint64_t,
    slime_process_peak_rss_bytes,
    (void),
    "no pointer parameters or return; all values passed by value",
    "returns value/status or void; invalid args return 0/-1 as documented; never unwinds",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    int,
    slime_stream_cancel_and_close,
    (SlimeStream *s),
    "s=borrowed_opaque (caller-owned SlimeStream borrowed for this call; callee does not free)",
    "returns value/status or void; invalid args return 0/-1 as documented; never unwinds",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    int,
    slime_stream_cleanup_errno,
    (const SlimeStream *s),
    "s=borrowed_in (read-only pointer to SlimeStream; caller retains ownership for the call)",
    "returns value/status or void; invalid args return 0/-1 as documented; never unwinds",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    int,
    slime_stream_close,
    (SlimeStream *s),
    "s=borrowed_opaque (caller-owned SlimeStream borrowed for this call; callee does not free)",
    "returns value/status or void; invalid args return 0/-1 as documented; never unwinds",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    int,
    slime_stream_commit_and_close,
    (SlimeStream *s, int do_fsync),
    "s=borrowed_opaque (caller-owned SlimeStream borrowed for this call; callee does not free)",
    "returns value/status or void; invalid args return 0/-1 as documented; never unwinds",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    int,
    slime_stream_ignore_sigpipe,
    (void),
    "no pointer parameters or return; all values passed by value",
    "returns value/status or void; invalid args return 0/-1 as documented; never unwinds",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    int,
    slime_stream_last_errno,
    (const SlimeStream *s),
    "s=borrowed_in (read-only pointer to SlimeStream; caller retains ownership for the call)",
    "returns value/status or void; invalid args return 0/-1 as documented; never unwinds",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    int,
    slime_stream_open_fd,
    (SlimeStream *out, int fd, int owns_fd),
    "out=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns value/status or void; invalid args return 0/-1 as documented; never unwinds",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    int,
    slime_stream_open_fd_read,
    (SlimeStream *out, int fd, int owns_fd),
    "out=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns value/status or void; invalid args return 0/-1 as documented; never unwinds",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    int,
    slime_stream_open_read,
    (SlimeStream *out, const char *path),
    "out=borrowed_out (caller-owned storage written for this call; caller keeps ownership); path=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership)",
    "returns value/status or void; invalid args return 0/-1 as documented; never unwinds",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    int,
    slime_stream_open_stderr,
    (SlimeStream *out),
    "out=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns value/status or void; invalid args return 0/-1 as documented; never unwinds",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    int,
    slime_stream_open_stdin,
    (SlimeStream *out),
    "out=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns value/status or void; invalid args return 0/-1 as documented; never unwinds",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    int,
    slime_stream_open_stdout,
    (SlimeStream *out),
    "out=borrowed_out (caller-owned storage written for this call; caller keeps ownership)",
    "returns value/status or void; invalid args return 0/-1 as documented; never unwinds",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    int,
    slime_stream_open_temp_write,
    (SlimeStream *out, const char *final_path),
    "out=borrowed_out (caller-owned storage written for this call; caller keeps ownership); final_path=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership)",
    "returns value/status or void; invalid args return 0/-1 as documented; never unwinds",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    int,
    slime_stream_read_chunk,
    (SlimeStream *s, uint8_t *buf, size_t cap, size_t *out_read),
    "s=borrowed_opaque (caller-owned SlimeStream borrowed for this call; callee does not free); buf=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_read=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns value/status or void; invalid args return 0/-1 as documented; never unwinds",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    const char *,
    slime_stream_status_str,
    (int status),
    "return=borrowed_static (valid for process lifetime; do not free)",
    "returns value/status or void; invalid args return 0/-1 as documented; never unwinds",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    int,
    slime_stream_unlink_errno,
    (const SlimeStream *s),
    "s=borrowed_in (read-only pointer to SlimeStream; caller retains ownership for the call)",
    "returns value/status or void; invalid args return 0/-1 as documented; never unwinds",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)
SLIME_RT_CONTRACT(
    "slime-rt-native",
    int,
    slime_stream_write_all,
    (SlimeStream *s, const uint8_t *buf, size_t len, size_t *out_written),
    "s=borrowed_opaque (caller-owned SlimeStream borrowed for this call; callee does not free); buf=borrowed_out (caller-owned storage written for this call; caller keeps ownership); out_written=borrowed_out (caller-owned scalar/storage written for this call; caller keeps ownership)",
    "returns value/status or void; invalid args return 0/-1 as documented; never unwinds",
    "single thread per object (clock/input/audio/framebuffer owned by caller; not internally locked)"
)

/* ===== service: slime-rt-clap (1 exported functions) ===== */
SLIME_RT_CONTRACT(
    "slime-rt-clap",
    void,
    __slime_trap,
    (int32_t code),
    "no pointer parameters or return; all values passed by value",
    "noreturn; stores atomic trap code and calls abort(); no recovery",
    "any thread; atomic store + abort()"
)

#endif /* SLIME_RUNTIME_CONTRACTS_H */
