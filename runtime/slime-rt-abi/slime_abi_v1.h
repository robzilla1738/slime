/*
 * Slime Durable Foreign Boundary ABI v1 (`slime_abi_v1.h`).
 *
 * Dual-mode C11 / C++17 header:
 *   - Standalone: defines core trap/alloc/memory-resource types guarded by
 *     `#ifndef SLIME_RT_H` so callers may include either order or alone.
 *   - Freestanding (`-DSLIME_FREESTANDING`): zero libc dependency.
 *
 * Ownership, alignment, threading, aliasing, panic containment, and teardown
 * contracts are documented in `docs/spec/05-interop-and-budgets.md`.
 */

#ifndef SLIME_ABI_V1_H
#define SLIME_ABI_V1_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define SLIME_ABI_VERSION_MAJOR 1u
#define SLIME_ABI_VERSION_MINOR 0u
#define SLIME_ABI_VERSION_PATCH 0u
#define SLIME_ABI_VERSION_PACK(maj, min, pat) \
    ((((uint32_t)(maj) & 0x3ffu) << 22) | (((uint32_t)(min) & 0x3ffu) << 12) | ((uint32_t)(pat) & 0xfffu))
#define SLIME_ABI_VERSION_CURRENT \
    SLIME_ABI_VERSION_PACK(SLIME_ABI_VERSION_MAJOR, SLIME_ABI_VERSION_MINOR, SLIME_ABI_VERSION_PATCH)
#define SLIME_ABI_VERSION_MAJOR_OF(v) (((uint32_t)(v) >> 22) & 0x3ffu)
#define SLIME_ABI_VERSION_MINOR_OF(v) (((uint32_t)(v) >> 12) & 0x3ffu)
#define SLIME_ABI_VERSION_PATCH_OF(v) ((uint32_t)(v) & 0xfffu)

#ifndef SLIME_ABI_STATIC_ASSERT
#if defined(__cplusplus)
#define SLIME_ABI_STATIC_ASSERT(cond, msg) static_assert(cond, msg)
#define SLIME_ABI_ALIGNOF(T) alignof(T)
#elif defined(__STDC_VERSION__) && __STDC_VERSION__ >= 201112L
#define SLIME_ABI_STATIC_ASSERT(cond, msg) _Static_assert(cond, msg)
#define SLIME_ABI_ALIGNOF(T) _Alignof(T)
#else
#define SLIME_ABI_STATIC_ASSERT(cond, msg)
#define SLIME_ABI_ALIGNOF(T) 1
#endif
#endif

/* Core definitions shared verbatim with `runtime/slime-rt-c/slime_rt.h`. */
#ifndef SLIME_RT_H

#ifndef SLIME_CORE_TYPES_DEFINED
#define SLIME_CORE_TYPES_DEFINED
typedef enum SlimeTrapCode {
    SLIME_TRAP_OK = 0,
    SLIME_TRAP_OVERFLOW = 1,
    SLIME_TRAP_DIV_ZERO = 2,
    SLIME_TRAP_BOUNDS = 3,
    SLIME_TRAP_GENERATION = 4,
    SLIME_TRAP_PANIC = 5,
    SLIME_TRAP_ASSERT = 6,
    SLIME_TRAP_OOM = 7,
    SLIME_TRAP_UNREACHABLE = 8,
    SLIME_TRAP_EXCLUSIVITY = 9,
    SLIME_TRAP_ALIGNMENT = 10,
    SLIME_TRAP_WRONG_TABLE = 11,
    SLIME_TRAP_GENERATION_EXHAUSTED = 12,
    SLIME_TRAP_INVALID_ENUM_TAG = 13,
    SLIME_TRAP_MISSING_CAPABILITY = 14,
    SLIME_TRAP_INVALID_REFINEMENT = 15,
    SLIME_TRAP_ALLOCATION_IN_NO_ALLOC = 16,
    SLIME_TRAP_WORLD_CONSTRAINT = 17
} SlimeTrapCode;

typedef struct SlimeVec2 { float x; float y; } SlimeVec2;
typedef struct SlimeVec3 { float x; float y; float z; } SlimeVec3;
typedef struct SlimeVec4 { float x; float y; float z; float w; } SlimeVec4;
typedef struct SlimeMat4 { float cols[16]; } SlimeMat4;
#endif /* SLIME_CORE_TYPES_DEFINED */

#ifndef SLIME_ALLOC_TYPES_DEFINED
#define SLIME_ALLOC_TYPES_DEFINED
typedef enum SlimeAllocStatus {
    SLIME_ALLOC_OK            = 0,
    SLIME_ALLOC_OOM           = 1,
    SLIME_ALLOC_INVALID_ARG   = 2,
    SLIME_ALLOC_INVALID_ALIGN = 3,
    SLIME_ALLOC_OVERFLOW      = 4,
    SLIME_ALLOC_PINNED        = 5,
    SLIME_ALLOC_DOUBLE_FREE   = 6
} SlimeAllocStatus;

typedef struct SlimeMemResourceVtable {
    void *(*alloc)(void *ctx, size_t size, size_t align);
    void *(*realloc)(void *ctx, void *ptr, size_t old_size, size_t new_size, size_t align);
    void  (*dealloc)(void *ctx, void *ptr, size_t size, size_t align);
} SlimeMemResourceVtable;

typedef struct SlimeMemResource {
    void *ctx;
    const SlimeMemResourceVtable *vtable;
} SlimeMemResource;
#endif /* SLIME_ALLOC_TYPES_DEFINED */

#endif /* SLIME_RT_H */

/* Borrowed UTF-8 string slice (embedded NUL allowed; not guaranteed NUL-terminated). */
#ifndef SLIME_STR_DEFINED
#define SLIME_STR_DEFINED
typedef struct SlimeStr {
    const char *ptr;
    size_t len;
} SlimeStr;
#endif

/* Borrowed raw byte slices. */
typedef struct SlimeBytes {
    const uint8_t *ptr;
    size_t len;
} SlimeBytes;

typedef struct SlimeMutBytes {
    uint8_t *ptr;
    size_t len;
} SlimeMutBytes;

/* Standardized versioned foreign-boundary status codes. */
#ifndef SLIME_ABI_STATUS_DEFINED
#define SLIME_ABI_STATUS_DEFINED
typedef enum SlimeAbiStatus {
    SLIME_ABI_OK                  = 0,
    SLIME_ABI_ERR_INVALID_ARG     = 1,
    SLIME_ABI_ERR_NULL_PTR        = 2,
    SLIME_ABI_ERR_INVALID_ALIGN   = 3,
    SLIME_ABI_ERR_OVERFLOW        = 4,
    SLIME_ABI_ERR_BUFFER_TOO_SMALL = 5,
    SLIME_ABI_ERR_INVALID_UTF8    = 6,
    SLIME_ABI_ERR_VERSION_MISMATCH = 7,
    SLIME_ABI_ERR_LAYOUT_MISMATCH = 8,
    SLIME_ABI_ERR_STALE_HANDLE    = 9,
    SLIME_ABI_ERR_WRONG_HANDLE_TYPE = 10,
    SLIME_ABI_ERR_ALLOC_MISMATCH  = 11,
    SLIME_ABI_ERR_DOUBLE_FREE     = 12,
    SLIME_ABI_ERR_CANCELLED       = 13,
    SLIME_ABI_ERR_ALREADY_COMPLETED = 14,
    SLIME_ABI_ERR_OOM             = 15,
    SLIME_ABI_ERR_PANIC           = 16,
    SLIME_ABI_ERR_REENTRANT       = 17,
    SLIME_ABI_ERR_USER            = 18
} SlimeAbiStatus;
#endif /* SLIME_ABI_STATUS_DEFINED */

/* Versioned compatibility handshake header exchanged across C/C++ boundaries. */
typedef struct SlimeAbiHeader {
    uint32_t struct_size;
    uint32_t version;
    uint64_t digest;
    uint32_t ptr_bytes;
    uint32_t flags;
} SlimeAbiHeader;

/* Structured error envelope crossing the foreign boundary without unwinding. */
#ifndef SLIME_ABI_ERROR_DEFINED
#define SLIME_ABI_ERROR_DEFINED
typedef struct SlimeAbiError {
    int32_t  code;
    int32_t  trap_code;
    uint32_t domain;
    uint32_t reserved;
    uint64_t required_len;
    SlimeStr message;
} SlimeAbiError;
#endif /* SLIME_ABI_ERROR_DEFINED */

/* Caller-owned writable buffer passed into callee; callee writes [0..len) <= cap. */
#ifndef SLIME_CALLER_BUFFER_DEFINED
#define SLIME_CALLER_BUFFER_DEFINED
typedef struct SlimeCallerBuffer {
    uint8_t *ptr;
    size_t   cap;
    size_t   len;
    size_t   align;
} SlimeCallerBuffer;
#endif /* SLIME_CALLER_BUFFER_DEFINED */

#define SLIME_OWNED_BUF_FLAG_FREED     (1u << 0)
#define SLIME_OWNED_BUF_FLAG_ZERO_SIZE (1u << 1)

/* Allocator provenance + owned heap buffer for exact-owner single teardown. */
#ifndef SLIME_OWNED_BUFFER_DEFINED
#define SLIME_OWNED_BUFFER_DEFINED
typedef struct SlimeAllocProvenance {
    uint64_t owner_id;
    const SlimeMemResourceVtable *vtable;
    void *ctx;
} SlimeAllocProvenance;

typedef struct SlimeOwnedBuffer {
    uint8_t *ptr;
    size_t   len;
    size_t   cap;
    size_t   align;
    uint32_t flags;
    uint32_t reserved;
    SlimeAllocProvenance provenance;
} SlimeOwnedBuffer;
#endif /* SLIME_OWNED_BUFFER_DEFINED */

/* Generational, type-tagged opaque handle token (zero token is always invalid). */
typedef struct SlimeOpaqueHandle {
    uint64_t id;
    uint32_t generation;
    uint32_t type_tag;
} SlimeOpaqueHandle;

typedef void (*SlimeHandleDropFn)(void *ptr);

typedef struct SlimeHandleEntry {
    void *ptr;
    SlimeHandleDropFn drop_fn;
    uint32_t generation;
    uint32_t type_tag;
    uint32_t active;
    uint32_t retired;
} SlimeHandleEntry;

/* Instance-owned opaque handle table (zero process globals).
 * Caller must synchronize concurrent access to the same table instance. */
typedef struct SlimeHandleTable {
    SlimeMemResource backing;
    SlimeHandleEntry *entries;
    size_t cap;
    size_t live_count;
    uint32_t destroyed;
    uint32_t reserved;
} SlimeHandleTable;

#define SLIME_CB_FLAG_THREAD_SAFE       (1u << 0)
#define SLIME_CB_FLAG_REENTRANT_ALLOWED (1u << 1)

typedef void (*SlimeContextDropFn)(void *user_data);

/* Type-erased C callback closure with optional single-shot context teardown. */
typedef struct SlimeCallback {
    void *fn;
    void *user_data;
    SlimeContextDropFn drop_ctx;
    uint32_t flags;
    uint32_t reserved;
} SlimeCallback;

/* Atomic cancellation token (plain uint32_t for identical C11/C++17 struct layout;
 * accessed via __atomic builtins). */
#ifndef SLIME_CANCEL_TOKEN_DEFINED
#define SLIME_CANCEL_TOKEN_DEFINED
typedef struct SlimeCancelToken {
    uint32_t cancelled;
} SlimeCancelToken;
#endif /* SLIME_CANCEL_TOKEN_DEFINED */

typedef void (*SlimeCompletionFn)(
    void *user_data,
    const SlimeAbiError *err,
    const uint8_t *result_ptr,
    size_t result_len);

#define SLIME_COMPLETION_PENDING    0u
#define SLIME_COMPLETION_COMPLETING 1u
#define SLIME_COMPLETION_DONE       2u

/* Exactly-once async completion record with optional cancellation and teardown. */
typedef struct SlimeAsyncCompletion {
    SlimeCompletionFn on_complete;
    void *user_data;
    SlimeContextDropFn drop_ctx;
    SlimeCancelToken *cancel;
    uint32_t state;
    uint32_t reserved;
} SlimeAsyncCompletion;

typedef void (*SlimeAbiCatchFn)(void *ctx);

/* Compile-time ABI layout invariants shared across C11 and C++17 (32- and 64-bit). */
SLIME_ABI_STATIC_ASSERT(sizeof(SlimeAbiHeader) == 24, "SlimeAbiHeader size mismatch");
SLIME_ABI_STATIC_ASSERT(offsetof(SlimeAbiHeader, digest) == 8, "SlimeAbiHeader::digest offset");
SLIME_ABI_STATIC_ASSERT(offsetof(SlimeAbiHeader, ptr_bytes) == 16, "SlimeAbiHeader::ptr_bytes offset");
SLIME_ABI_STATIC_ASSERT(sizeof(SlimeOpaqueHandle) == 16, "SlimeOpaqueHandle size mismatch");
SLIME_ABI_STATIC_ASSERT(offsetof(SlimeOpaqueHandle, generation) == 8, "SlimeOpaqueHandle::generation offset");
SLIME_ABI_STATIC_ASSERT(offsetof(SlimeOpaqueHandle, type_tag) == 12, "SlimeOpaqueHandle::type_tag offset");
SLIME_ABI_STATIC_ASSERT(sizeof(SlimeStr) == sizeof(void *) * 2, "SlimeStr size mismatch");
SLIME_ABI_STATIC_ASSERT(offsetof(SlimeStr, len) == sizeof(void *), "SlimeStr::len offset");
SLIME_ABI_STATIC_ASSERT(sizeof(SlimeCancelToken) == 4, "SlimeCancelToken size mismatch");

/* Status & error helpers. */
const char   *slime_abi_status_name(int32_t code);
SlimeAbiError slime_abi_error_ok(void);
SlimeAbiError slime_abi_error_make(
    int32_t code,
    int32_t trap_code,
    uint32_t domain,
    uint64_t required_len,
    const char *msg,
    size_t msg_len);

/* Versioning & declaration compatibility check. */
SlimeAbiHeader slime_abi_header_init(uint64_t digest, uint32_t flags);
int32_t slime_abi_header_check(
    const SlimeAbiHeader *expected,
    const SlimeAbiHeader *actual,
    SlimeAbiError *out_err);

/* Slice & UTF-8 validation (embedded NUL permitted; rejects NULL+nonzero, misalignment, overflow). */
int32_t slime_slice_validate(
    const void *ptr,
    size_t len,
    size_t elem_size,
    size_t elem_align,
    SlimeAbiError *out_err);
int32_t slime_str_validate(SlimeStr s, SlimeAbiError *out_err);

/* Caller-owned buffer operations. */
int32_t slime_caller_buf_init(
    SlimeCallerBuffer *buf,
    uint8_t *ptr,
    size_t cap,
    size_t align,
    SlimeAbiError *out_err);
int32_t slime_caller_buf_write(
    SlimeCallerBuffer *buf,
    const uint8_t *src,
    size_t src_len,
    size_t *out_written,
    SlimeAbiError *out_err);

/* Allocator-provenance owned buffer operations (exact-owner single free).
 * `expected_vtable` must be non-NULL and match `buf->provenance.vtable`;
 * use distinct `owner_id` values when multiple allocator instances share a vtable. */
int32_t slime_owned_buf_alloc(
    const SlimeMemResource *res,
    uint64_t owner_id,
    size_t size,
    size_t align,
    SlimeOwnedBuffer *out_buf,
    SlimeAbiError *out_err);
int32_t slime_owned_buf_free(
    SlimeOwnedBuffer *buf,
    uint64_t expected_owner_id,
    const SlimeMemResourceVtable *expected_vtable,
    SlimeAbiError *out_err);

/* Generational, type-tagged opaque handle table (idempotent teardown). */
int32_t slime_handle_table_init(
    SlimeHandleTable *table,
    SlimeMemResource backing,
    size_t initial_cap,
    SlimeAbiError *out_err);
int32_t slime_handle_insert(
    SlimeHandleTable *table,
    uint32_t type_tag,
    void *ptr,
    SlimeHandleDropFn drop_fn,
    SlimeOpaqueHandle *out_handle,
    SlimeAbiError *out_err);
int32_t slime_handle_borrow(
    const SlimeHandleTable *table,
    uint32_t expected_type_tag,
    SlimeOpaqueHandle handle,
    void **out_ptr,
    SlimeAbiError *out_err);
int32_t slime_handle_destroy(
    SlimeHandleTable *table,
    uint32_t expected_type_tag,
    SlimeOpaqueHandle handle,
    SlimeAbiError *out_err);
int32_t slime_handle_table_destroy(
    SlimeHandleTable *table,
    SlimeAbiError *out_err);

/* Callback teardown (idempotent, invokes drop_ctx at most once). */
void slime_callback_drop(SlimeCallback *cb);

/* Cancellation & exactly-once async completion.
 * Lifetime: any attached `SlimeCancelToken` must outlive all concurrent
 * `slime_completion_cancel` and `slime_completion_fire` calls (do not free it
 * inside `drop_ctx`). */
void    slime_cancel_token_init(SlimeCancelToken *token);
void    slime_cancel_token_cancel(SlimeCancelToken *token);
int32_t slime_cancel_token_is_cancelled(const SlimeCancelToken *token);
int32_t slime_completion_init(
    SlimeAsyncCompletion *comp,
    SlimeCompletionFn on_complete,
    void *user_data,
    SlimeContextDropFn drop_ctx,
    SlimeCancelToken *cancel,
    SlimeAbiError *out_err);
int32_t slime_completion_fire(
    SlimeAsyncCompletion *comp,
    const SlimeAbiError *err,
    const uint8_t *result_ptr,
    size_t result_len,
    SlimeAbiError *out_err);
int32_t slime_completion_cancel(
    SlimeAsyncCompletion *comp,
    SlimeAbiError *out_err);

/* Thread-local panic containment across the C boundary.
 * Hosted mode catches `slime_abi_raise` via thread-local setjmp/longjmp.
 * Freestanding mode executes `fn` directly and traps on `slime_abi_raise`. */
int32_t slime_abi_catch(
    SlimeAbiCatchFn fn,
    void *ctx,
    SlimeAbiError *out_err);
#if defined(__GNUC__) || defined(__clang__)
__attribute__((noreturn))
#endif
void slime_abi_raise(int32_t code, int32_t trap_code, const char *msg, size_t msg_len);

#ifdef __cplusplus
} /* extern "C" */
#endif

#endif /* SLIME_ABI_V1_H */
