/*
 * Slime Durable Foreign Boundary ABI v1 implementation (`slime_abi_v1.c`).
 * Zero process-global mutable state; freestanding-safe with `-DSLIME_FREESTANDING`.
 */

#include "slime_abi_v1.h"

#include <limits.h>

#ifndef SLIME_FREESTANDING
#include <setjmp.h>
#include <stdlib.h>
#include <string.h>
#endif

#if defined(__GNUC__) || defined(__clang__)
#define SLIME_ABI_ATOMIC_LOAD(p) __atomic_load_n((p), __ATOMIC_ACQUIRE)
#define SLIME_ABI_ATOMIC_STORE(p, v) __atomic_store_n((p), (v), __ATOMIC_RELEASE)
#define SLIME_ABI_ATOMIC_CAS(p, exp, des) \
    __atomic_compare_exchange_n((p), (exp), (des), 0, __ATOMIC_ACQ_REL, __ATOMIC_ACQUIRE)
#else
#error "slime_abi_v1.c requires Clang/GCC __atomic builtins"
#endif

#if defined(__STDC_VERSION__) && __STDC_VERSION__ >= 201112L && !defined(__STDC_NO_THREADS__)
#define SLIME_ABI_TLS _Thread_local
#elif defined(__GNUC__) || defined(__clang__)
#define SLIME_ABI_TLS __thread
#else
#define SLIME_ABI_TLS
#endif

static int slime_abi_is_pow2(size_t x) {
    return x != 0 && (x & (x - 1)) == 0;
}

static size_t slime_abi_eff_align(size_t align) {
    return align == 0 ? 1 : align;
}

static size_t slime_abi_cstr_len(const char *s) {
    size_t n = 0;
    if (!s) return 0;
    while (s[n] != '\0') n++;
    return n;
}

static void slime_abi_set_err(
    SlimeAbiError *out_err,
    int32_t code,
    int32_t trap_code,
    uint64_t required_len,
    const char *msg) {
    if (!out_err) return;
    out_err->code = code;
    out_err->trap_code = trap_code;
    out_err->domain = 0;
    out_err->reserved = 0;
    out_err->required_len = required_len;
    out_err->message.ptr = msg;
    out_err->message.len = slime_abi_cstr_len(msg);
}

static void slime_abi_memzero(void *ptr, size_t n) {
    uint8_t *p = (uint8_t *)ptr;
    for (size_t i = 0; i < n; i++) p[i] = 0;
}

static void slime_abi_memcopy(uint8_t *dst, const uint8_t *src, size_t n) {
    if (n == 0 || dst == src) return;
#ifndef SLIME_FREESTANDING
    memmove(dst, src, n);
#else
    if (dst < src) {
        for (size_t i = 0; i < n; i++) dst[i] = src[i];
    } else {
        for (size_t i = n; i > 0; i--) dst[i - 1] = src[i - 1];
    }
#endif
}

#ifndef SLIME_FREESTANDING
#define SLIME_ABI_ERR_MSG_CAP 256u

typedef struct SlimeCatchFrame {
    jmp_buf env;
    struct SlimeCatchFrame *prev;
    SlimeAbiError err;
    char msg_buf[SLIME_ABI_ERR_MSG_CAP];
} SlimeCatchFrame;

static SLIME_ABI_TLS SlimeCatchFrame *g_slime_catch_top = 0;
static SLIME_ABI_TLS char g_slime_last_err_msg[SLIME_ABI_ERR_MSG_CAP];

static size_t slime_abi_copy_msg(char dst[SLIME_ABI_ERR_MSG_CAP], const char *src, size_t len) {
    if (!src || len == 0) {
        dst[0] = '\0';
        return 0;
    }
    size_t n = len < (SLIME_ABI_ERR_MSG_CAP - 1u) ? len : (SLIME_ABI_ERR_MSG_CAP - 1u);
    slime_abi_memcopy((uint8_t *)dst, (const uint8_t *)src, n);
    dst[n] = '\0';
    return n;
}
#endif

const char *slime_abi_status_name(int32_t code) {
    switch (code) {
        case SLIME_ABI_OK:                    return "OK";
        case SLIME_ABI_ERR_INVALID_ARG:       return "INVALID_ARG";
        case SLIME_ABI_ERR_NULL_PTR:          return "NULL_PTR";
        case SLIME_ABI_ERR_INVALID_ALIGN:     return "INVALID_ALIGN";
        case SLIME_ABI_ERR_OVERFLOW:          return "OVERFLOW";
        case SLIME_ABI_ERR_BUFFER_TOO_SMALL:  return "BUFFER_TOO_SMALL";
        case SLIME_ABI_ERR_INVALID_UTF8:      return "INVALID_UTF8";
        case SLIME_ABI_ERR_VERSION_MISMATCH:  return "VERSION_MISMATCH";
        case SLIME_ABI_ERR_LAYOUT_MISMATCH:   return "LAYOUT_MISMATCH";
        case SLIME_ABI_ERR_STALE_HANDLE:      return "STALE_HANDLE";
        case SLIME_ABI_ERR_WRONG_HANDLE_TYPE: return "WRONG_HANDLE_TYPE";
        case SLIME_ABI_ERR_ALLOC_MISMATCH:    return "ALLOC_MISMATCH";
        case SLIME_ABI_ERR_DOUBLE_FREE:       return "DOUBLE_FREE";
        case SLIME_ABI_ERR_CANCELLED:         return "CANCELLED";
        case SLIME_ABI_ERR_ALREADY_COMPLETED: return "ALREADY_COMPLETED";
        case SLIME_ABI_ERR_OOM:               return "OOM";
        case SLIME_ABI_ERR_PANIC:             return "PANIC";
        case SLIME_ABI_ERR_REENTRANT:         return "REENTRANT";
        case SLIME_ABI_ERR_USER:              return "USER";
        default:                              return "UNKNOWN";
    }
}

SlimeAbiError slime_abi_error_ok(void) {
    SlimeAbiError e;
    slime_abi_memzero(&e, sizeof(e));
    e.code = SLIME_ABI_OK;
    e.trap_code = SLIME_TRAP_OK;
    return e;
}

SlimeAbiError slime_abi_error_make(
    int32_t code,
    int32_t trap_code,
    uint32_t domain,
    uint64_t required_len,
    const char *msg,
    size_t msg_len) {
    SlimeAbiError e;
    e.code = code;
    e.trap_code = trap_code;
    e.domain = domain;
    e.reserved = 0;
    e.required_len = required_len;
    e.message.ptr = msg;
    e.message.len = msg ? msg_len : 0;
    return e;
}

SlimeAbiHeader slime_abi_header_init(uint64_t digest, uint32_t flags) {
    SlimeAbiHeader h;
    h.struct_size = (uint32_t)sizeof(SlimeAbiHeader);
    h.version = SLIME_ABI_VERSION_CURRENT;
    h.digest = digest;
    h.ptr_bytes = (uint32_t)sizeof(void *);
    h.flags = flags;
    return h;
}

int32_t slime_abi_header_check(
    const SlimeAbiHeader *expected,
    const SlimeAbiHeader *actual,
    SlimeAbiError *out_err) {
    if (!expected || !actual) {
        slime_abi_set_err(out_err, SLIME_ABI_ERR_NULL_PTR, SLIME_TRAP_OK, 0, "null ABI header");
        return SLIME_ABI_ERR_NULL_PTR;
    }
    if (expected->struct_size < sizeof(SlimeAbiHeader)
        || actual->struct_size < expected->struct_size) {
        uint64_t req = expected->struct_size >= sizeof(SlimeAbiHeader)
            ? (uint64_t)expected->struct_size
            : (uint64_t)sizeof(SlimeAbiHeader);
        slime_abi_set_err(out_err, SLIME_ABI_ERR_LAYOUT_MISMATCH, SLIME_TRAP_OK,
            req, "ABI header struct_size smaller than expected");
        return SLIME_ABI_ERR_LAYOUT_MISMATCH;
    }
    if ((actual->flags & ~expected->flags) != 0u) {
        slime_abi_set_err(out_err, SLIME_ABI_ERR_LAYOUT_MISMATCH, SLIME_TRAP_OK, 0,
            "unsupported ABI header flags");
        return SLIME_ABI_ERR_LAYOUT_MISMATCH;
    }
    if (SLIME_ABI_VERSION_MAJOR_OF(actual->version) != SLIME_ABI_VERSION_MAJOR_OF(expected->version)
        || SLIME_ABI_VERSION_MINOR_OF(actual->version) < SLIME_ABI_VERSION_MINOR_OF(expected->version)) {
        slime_abi_set_err(out_err, SLIME_ABI_ERR_VERSION_MISMATCH, SLIME_TRAP_OK, 0,
            "incompatible ABI version");
        return SLIME_ABI_ERR_VERSION_MISMATCH;
    }
    if (actual->ptr_bytes != expected->ptr_bytes) {
        slime_abi_set_err(out_err, SLIME_ABI_ERR_LAYOUT_MISMATCH, SLIME_TRAP_OK, 0,
            "pointer width mismatch");
        return SLIME_ABI_ERR_LAYOUT_MISMATCH;
    }
    if (actual->digest != expected->digest) {
        slime_abi_set_err(out_err, SLIME_ABI_ERR_LAYOUT_MISMATCH, SLIME_TRAP_OK, 0,
            "ABI interface digest mismatch");
        return SLIME_ABI_ERR_LAYOUT_MISMATCH;
    }
    if (out_err) *out_err = slime_abi_error_ok();
    return SLIME_ABI_OK;
}

int32_t slime_slice_validate(
    const void *ptr,
    size_t len,
    size_t elem_size,
    size_t elem_align,
    SlimeAbiError *out_err) {
    size_t align = slime_abi_eff_align(elem_align);
    if (!slime_abi_is_pow2(align)) {
        slime_abi_set_err(out_err, SLIME_ABI_ERR_INVALID_ALIGN, SLIME_TRAP_ALIGNMENT, 0,
            "slice alignment must be a power of two");
        return SLIME_ABI_ERR_INVALID_ALIGN;
    }
    if (len == 0) {
        if (ptr && (((uintptr_t)ptr) & (align - 1)) != 0) {
            slime_abi_set_err(out_err, SLIME_ABI_ERR_INVALID_ALIGN, SLIME_TRAP_ALIGNMENT, 0,
                "empty slice pointer misaligned");
            return SLIME_ABI_ERR_INVALID_ALIGN;
        }
        if (out_err) *out_err = slime_abi_error_ok();
        return SLIME_ABI_OK;
    }
    if (elem_size > 0) {
        if (len > (size_t)-1 / elem_size) {
            slime_abi_set_err(out_err, SLIME_ABI_ERR_OVERFLOW, SLIME_TRAP_OVERFLOW, 0,
                "slice byte length overflows size_t");
            return SLIME_ABI_ERR_OVERFLOW;
        }
        size_t bytes = len * elem_size;
        if (bytes > (size_t)PTRDIFF_MAX) {
            slime_abi_set_err(out_err, SLIME_ABI_ERR_OVERFLOW, SLIME_TRAP_OVERFLOW, 0,
                "slice byte length exceeds PTRDIFF_MAX");
            return SLIME_ABI_ERR_OVERFLOW;
        }
    }
    if (!ptr) {
        slime_abi_set_err(out_err, SLIME_ABI_ERR_NULL_PTR, SLIME_TRAP_BOUNDS, 0,
            "null pointer with non-zero slice length");
        return SLIME_ABI_ERR_NULL_PTR;
    }
    if ((((uintptr_t)ptr) & (align - 1)) != 0) {
        slime_abi_set_err(out_err, SLIME_ABI_ERR_INVALID_ALIGN, SLIME_TRAP_ALIGNMENT, 0,
            "slice pointer misaligned");
        return SLIME_ABI_ERR_INVALID_ALIGN;
    }
    if (out_err) *out_err = slime_abi_error_ok();
    return SLIME_ABI_OK;
}

/* Strict RFC 3629 UTF-8 validator; embedded NUL (0x00) is valid. */
int32_t slime_str_validate(SlimeStr s, SlimeAbiError *out_err) {
    int32_t rc = slime_slice_validate(s.ptr, s.len, 1, 1, out_err);
    if (rc != SLIME_ABI_OK) return rc;
    const uint8_t *p = (const uint8_t *)s.ptr;
    size_t i = 0;
    while (i < s.len) {
        uint8_t b0 = p[i];
        if (b0 < 0x80u) {
            i += 1;
        } else if (b0 >= 0xc2u && b0 <= 0xdfu) {
            if (i + 1 >= s.len || (p[i + 1] & 0xc0u) != 0x80u) goto bad_utf8;
            i += 2;
        } else if (b0 >= 0xe0u && b0 <= 0xefu) {
            if (i + 2 >= s.len) goto bad_utf8;
            uint8_t b1 = p[i + 1], b2 = p[i + 2];
            if ((b1 & 0xc0u) != 0x80u || (b2 & 0xc0u) != 0x80u) goto bad_utf8;
            if (b0 == 0xe0u && b1 < 0xa0u) goto bad_utf8; /* overlong */
            if (b0 == 0xedu && b1 >= 0xa0u) goto bad_utf8; /* UTF-16 surrogate */
            i += 3;
        } else if (b0 >= 0xf0u && b0 <= 0xf4u) {
            if (i + 3 >= s.len) goto bad_utf8;
            uint8_t b1 = p[i + 1], b2 = p[i + 2], b3 = p[i + 3];
            if ((b1 & 0xc0u) != 0x80u || (b2 & 0xc0u) != 0x80u || (b3 & 0xc0u) != 0x80u)
                goto bad_utf8;
            if (b0 == 0xf0u && b1 < 0x90u) goto bad_utf8; /* overlong */
            if (b0 == 0xf4u && b1 >= 0x90u) goto bad_utf8; /* > U+10FFFF */
            i += 4;
        } else {
            goto bad_utf8;
        }
    }
    if (out_err) *out_err = slime_abi_error_ok();
    return SLIME_ABI_OK;
bad_utf8:
    slime_abi_set_err(out_err, SLIME_ABI_ERR_INVALID_UTF8, SLIME_TRAP_INVALID_REFINEMENT, 0,
        "invalid UTF-8 sequence");
    return SLIME_ABI_ERR_INVALID_UTF8;
}

int32_t slime_caller_buf_init(
    SlimeCallerBuffer *buf,
    uint8_t *ptr,
    size_t cap,
    size_t align,
    SlimeAbiError *out_err) {
    if (!buf) {
        slime_abi_set_err(out_err, SLIME_ABI_ERR_NULL_PTR, SLIME_TRAP_OK, 0,
            "null caller buffer descriptor");
        return SLIME_ABI_ERR_NULL_PTR;
    }
    size_t eff = slime_abi_eff_align(align);
    int32_t rc = slime_slice_validate(ptr, cap, 1, eff, out_err);
    if (rc != SLIME_ABI_OK) return rc;
    buf->ptr = ptr;
    buf->cap = cap;
    buf->len = 0;
    buf->align = eff;
    return SLIME_ABI_OK;
}

int32_t slime_caller_buf_write(
    SlimeCallerBuffer *buf,
    const uint8_t *src,
    size_t src_len,
    size_t *out_written,
    SlimeAbiError *out_err) {
    if (!buf) {
        slime_abi_set_err(out_err, SLIME_ABI_ERR_NULL_PTR, SLIME_TRAP_OK, 0,
            "null caller buffer descriptor");
        return SLIME_ABI_ERR_NULL_PTR;
    }
    int32_t rc = slime_slice_validate(buf->ptr, buf->cap, 1, buf->align, out_err);
    if (rc != SLIME_ABI_OK) return rc;
    rc = slime_slice_validate(src, src_len, 1, 1, out_err);
    if (rc != SLIME_ABI_OK) return rc;
    if (src_len > buf->cap) {
        if (out_written) *out_written = 0;
        slime_abi_set_err(out_err, SLIME_ABI_ERR_BUFFER_TOO_SMALL, SLIME_TRAP_BOUNDS,
            (uint64_t)src_len, "caller buffer too small");
        return SLIME_ABI_ERR_BUFFER_TOO_SMALL;
    }
    if (src_len > 0) {
        slime_abi_memcopy(buf->ptr, src, src_len);
    }
    buf->len = src_len;
    if (out_written) *out_written = src_len;
    if (out_err) *out_err = slime_abi_error_ok();
    return SLIME_ABI_OK;
}

int32_t slime_owned_buf_alloc(
    const SlimeMemResource *res,
    uint64_t owner_id,
    size_t size,
    size_t align,
    SlimeOwnedBuffer *out_buf,
    SlimeAbiError *out_err) {
    if (!out_buf || !res || !res->vtable || !res->vtable->alloc || !res->vtable->dealloc) {
        slime_abi_set_err(out_err, SLIME_ABI_ERR_INVALID_ARG, SLIME_TRAP_OK, 0,
            "invalid allocator or output buffer");
        return SLIME_ABI_ERR_INVALID_ARG;
    }
    size_t eff = slime_abi_eff_align(align);
    if (!slime_abi_is_pow2(eff)) {
        slime_abi_set_err(out_err, SLIME_ABI_ERR_INVALID_ALIGN, SLIME_TRAP_ALIGNMENT, 0,
            "buffer alignment must be a power of two");
        return SLIME_ABI_ERR_INVALID_ALIGN;
    }
    if (size > (size_t)PTRDIFF_MAX) {
        slime_abi_set_err(out_err, SLIME_ABI_ERR_OVERFLOW, SLIME_TRAP_OVERFLOW, 0,
            "buffer size exceeds PTRDIFF_MAX");
        return SLIME_ABI_ERR_OVERFLOW;
    }
    slime_abi_memzero(out_buf, sizeof(*out_buf));
    if (size == 0) {
        out_buf->ptr = (uint8_t *)(uintptr_t)eff;
        out_buf->len = 0;
        out_buf->cap = 0;
        out_buf->align = eff;
        out_buf->flags = SLIME_OWNED_BUF_FLAG_ZERO_SIZE;
        out_buf->provenance.owner_id = owner_id;
        out_buf->provenance.vtable = res->vtable;
        out_buf->provenance.ctx = res->ctx;
        if (out_err) *out_err = slime_abi_error_ok();
        return SLIME_ABI_OK;
    }
    void *p = res->vtable->alloc(res->ctx, size, eff);
    if (!p) {
        slime_abi_set_err(out_err, SLIME_ABI_ERR_OOM, SLIME_TRAP_OOM, (uint64_t)size,
            "allocator returned NULL");
        return SLIME_ABI_ERR_OOM;
    }
    if ((((uintptr_t)p) & (eff - 1)) != 0) {
        res->vtable->dealloc(res->ctx, p, size, eff);
        slime_abi_set_err(out_err, SLIME_ABI_ERR_INVALID_ALIGN, SLIME_TRAP_ALIGNMENT, 0,
            "allocator returned misaligned pointer");
        return SLIME_ABI_ERR_INVALID_ALIGN;
    }
    out_buf->ptr = (uint8_t *)p;
    out_buf->len = 0;
    out_buf->cap = size;
    out_buf->align = eff;
    out_buf->flags = 0;
    out_buf->provenance.owner_id = owner_id;
    out_buf->provenance.vtable = res->vtable;
    out_buf->provenance.ctx = res->ctx;
    if (out_err) *out_err = slime_abi_error_ok();
    return SLIME_ABI_OK;
}

int32_t slime_owned_buf_free(
    SlimeOwnedBuffer *buf,
    uint64_t expected_owner_id,
    const SlimeMemResourceVtable *expected_vtable,
    SlimeAbiError *out_err) {
    if (!buf) {
        slime_abi_set_err(out_err, SLIME_ABI_ERR_NULL_PTR, SLIME_TRAP_OK, 0,
            "null owned buffer");
        return SLIME_ABI_ERR_NULL_PTR;
    }
    if ((buf->flags & SLIME_OWNED_BUF_FLAG_FREED) != 0) {
        slime_abi_set_err(out_err, SLIME_ABI_ERR_DOUBLE_FREE, SLIME_TRAP_GENERATION, 0,
            "owned buffer freed more than once");
        return SLIME_ABI_ERR_DOUBLE_FREE;
    }
    if (!buf->provenance.vtable || !buf->provenance.vtable->dealloc) {
        if (!buf->ptr && buf->cap == 0) {
            if (out_err) *out_err = slime_abi_error_ok();
            return SLIME_ABI_OK;
        }
        slime_abi_set_err(out_err, SLIME_ABI_ERR_ALLOC_MISMATCH, SLIME_TRAP_EXCLUSIVITY, 0,
            "owned buffer missing allocator provenance");
        return SLIME_ABI_ERR_ALLOC_MISMATCH;
    }
    if (!expected_vtable || buf->provenance.owner_id != expected_owner_id
        || buf->provenance.vtable != expected_vtable) {
        slime_abi_set_err(out_err, SLIME_ABI_ERR_ALLOC_MISMATCH, SLIME_TRAP_EXCLUSIVITY, 0,
            "allocator provenance mismatch on free");
        return SLIME_ABI_ERR_ALLOC_MISMATCH;
    }
    if ((buf->flags & SLIME_OWNED_BUF_FLAG_ZERO_SIZE) == 0 && buf->cap > 0 && buf->ptr) {
        buf->provenance.vtable->dealloc(buf->provenance.ctx, buf->ptr, buf->cap, buf->align);
    }
    buf->ptr = 0;
    buf->len = 0;
    buf->cap = 0;
    buf->flags = SLIME_OWNED_BUF_FLAG_FREED;
    buf->provenance.owner_id = 0;
    buf->provenance.vtable = 0;
    buf->provenance.ctx = 0;
    if (out_err) *out_err = slime_abi_error_ok();
    return SLIME_ABI_OK;
}

int32_t slime_handle_table_init(
    SlimeHandleTable *table,
    SlimeMemResource backing,
    size_t initial_cap,
    SlimeAbiError *out_err) {
    if (!table || !backing.vtable || !backing.vtable->alloc || !backing.vtable->dealloc) {
        slime_abi_set_err(out_err, SLIME_ABI_ERR_INVALID_ARG, SLIME_TRAP_OK, 0,
            "invalid handle table arguments");
        return SLIME_ABI_ERR_INVALID_ARG;
    }
    slime_abi_memzero(table, sizeof(*table));
    table->backing = backing;
    if (initial_cap > 0) {
        if (initial_cap > (size_t)PTRDIFF_MAX / sizeof(SlimeHandleEntry)) {
            slime_abi_set_err(out_err, SLIME_ABI_ERR_OVERFLOW, SLIME_TRAP_OVERFLOW, 0,
                "handle table capacity overflow");
            return SLIME_ABI_ERR_OVERFLOW;
        }
        size_t bytes = initial_cap * sizeof(SlimeHandleEntry);
        size_t align = SLIME_ABI_ALIGNOF(SlimeHandleEntry);
        SlimeHandleEntry *entries = (SlimeHandleEntry *)backing.vtable->alloc(backing.ctx, bytes, align);
        if (!entries) {
            slime_abi_set_err(out_err, SLIME_ABI_ERR_OOM, SLIME_TRAP_OOM, (uint64_t)bytes,
                "handle table allocation failed");
            return SLIME_ABI_ERR_OOM;
        }
        slime_abi_memzero(entries, bytes);
        table->entries = entries;
        table->cap = initial_cap;
    }
    if (out_err) *out_err = slime_abi_error_ok();
    return SLIME_ABI_OK;
}

static int32_t slime_handle_table_grow(SlimeHandleTable *table, SlimeAbiError *out_err) {
    size_t new_cap = table->cap == 0 ? 8 : table->cap * 2;
    if (new_cap < table->cap || new_cap > (size_t)PTRDIFF_MAX / sizeof(SlimeHandleEntry)) {
        slime_abi_set_err(out_err, SLIME_ABI_ERR_OVERFLOW, SLIME_TRAP_OVERFLOW, 0,
            "handle table growth overflow");
        return SLIME_ABI_ERR_OVERFLOW;
    }
    size_t new_bytes = new_cap * sizeof(SlimeHandleEntry);
    size_t align = SLIME_ABI_ALIGNOF(SlimeHandleEntry);
    SlimeHandleEntry *next = (SlimeHandleEntry *)table->backing.vtable->alloc(
        table->backing.ctx, new_bytes, align);
    if (!next) {
        slime_abi_set_err(out_err, SLIME_ABI_ERR_OOM, SLIME_TRAP_OOM, (uint64_t)new_bytes,
            "handle table growth OOM");
        return SLIME_ABI_ERR_OOM;
    }
    slime_abi_memzero(next, new_bytes);
    if (table->entries && table->cap > 0) {
        size_t old_bytes = table->cap * sizeof(SlimeHandleEntry);
        slime_abi_memcopy((uint8_t *)next, (const uint8_t *)table->entries, old_bytes);
        table->backing.vtable->dealloc(table->backing.ctx, table->entries, old_bytes, align);
    }
    table->entries = next;
    table->cap = new_cap;
    return SLIME_ABI_OK;
}

int32_t slime_handle_insert(
    SlimeHandleTable *table,
    uint32_t type_tag,
    void *ptr,
    SlimeHandleDropFn drop_fn,
    SlimeOpaqueHandle *out_handle,
    SlimeAbiError *out_err) {
    if (!table || !out_handle || type_tag == 0 || !ptr) {
        slime_abi_set_err(out_err, SLIME_ABI_ERR_INVALID_ARG, SLIME_TRAP_OK, 0,
            "invalid handle insert arguments");
        return SLIME_ABI_ERR_INVALID_ARG;
    }
    if (table->destroyed || !table->backing.vtable) {
        slime_abi_set_err(out_err, SLIME_ABI_ERR_STALE_HANDLE, SLIME_TRAP_GENERATION, 0,
            "handle table destroyed");
        return SLIME_ABI_ERR_STALE_HANDLE;
    }
    size_t chosen = table->cap;
    for (size_t i = 0; i < table->cap; i++) {
        if (!table->entries[i].active && !table->entries[i].retired) {
            chosen = i;
            break;
        }
    }
    if (chosen == table->cap) {
        int32_t rc = slime_handle_table_grow(table, out_err);
        if (rc != SLIME_ABI_OK) return rc;
    }
    SlimeHandleEntry *e = &table->entries[chosen];
    if (e->generation == 0) e->generation = 1;
    e->ptr = ptr;
    e->drop_fn = drop_fn;
    e->type_tag = type_tag;
    e->active = 1;
    table->live_count++;
    out_handle->id = (uint64_t)(chosen + 1);
    out_handle->generation = e->generation;
    out_handle->type_tag = type_tag;
    if (out_err) *out_err = slime_abi_error_ok();
    return SLIME_ABI_OK;
}

static int32_t slime_handle_lookup(
    const SlimeHandleTable *table,
    uint32_t expected_type_tag,
    SlimeOpaqueHandle handle,
    size_t *out_idx,
    SlimeAbiError *out_err) {
    if (!table) {
        slime_abi_set_err(out_err, SLIME_ABI_ERR_NULL_PTR, SLIME_TRAP_OK, 0,
            "null handle table");
        return SLIME_ABI_ERR_NULL_PTR;
    }
    if (table->destroyed || handle.id == 0 || handle.generation == 0 || handle.type_tag == 0) {
        slime_abi_set_err(out_err, SLIME_ABI_ERR_STALE_HANDLE, SLIME_TRAP_GENERATION, 0,
            "invalid or stale handle");
        return SLIME_ABI_ERR_STALE_HANDLE;
    }
    if (handle.type_tag != expected_type_tag) {
        slime_abi_set_err(out_err, SLIME_ABI_ERR_WRONG_HANDLE_TYPE, SLIME_TRAP_WRONG_TABLE, 0,
            "handle type tag mismatch");
        return SLIME_ABI_ERR_WRONG_HANDLE_TYPE;
    }
    size_t idx = (size_t)(handle.id - 1);
    if (idx >= table->cap) {
        slime_abi_set_err(out_err, SLIME_ABI_ERR_STALE_HANDLE, SLIME_TRAP_GENERATION, 0,
            "handle index out of range");
        return SLIME_ABI_ERR_STALE_HANDLE;
    }
    const SlimeHandleEntry *e = &table->entries[idx];
    if (!e->active || e->generation != handle.generation) {
        slime_abi_set_err(out_err, SLIME_ABI_ERR_STALE_HANDLE, SLIME_TRAP_GENERATION, 0,
            "handle generation mismatch or destroyed");
        return SLIME_ABI_ERR_STALE_HANDLE;
    }
    if (e->type_tag != expected_type_tag) {
        slime_abi_set_err(out_err, SLIME_ABI_ERR_WRONG_HANDLE_TYPE, SLIME_TRAP_WRONG_TABLE, 0,
            "handle slot type mismatch");
        return SLIME_ABI_ERR_WRONG_HANDLE_TYPE;
    }
    *out_idx = idx;
    return SLIME_ABI_OK;
}

int32_t slime_handle_borrow(
    const SlimeHandleTable *table,
    uint32_t expected_type_tag,
    SlimeOpaqueHandle handle,
    void **out_ptr,
    SlimeAbiError *out_err) {
    if (!out_ptr) {
        slime_abi_set_err(out_err, SLIME_ABI_ERR_NULL_PTR, SLIME_TRAP_OK, 0,
            "null output pointer");
        return SLIME_ABI_ERR_NULL_PTR;
    }
    *out_ptr = 0;
    size_t idx = 0;
    int32_t rc = slime_handle_lookup(table, expected_type_tag, handle, &idx, out_err);
    if (rc != SLIME_ABI_OK) return rc;
    *out_ptr = table->entries[idx].ptr;
    if (out_err) *out_err = slime_abi_error_ok();
    return SLIME_ABI_OK;
}

static void slime_handle_retire_entry(SlimeHandleEntry *e) {
    void *p = e->ptr;
    SlimeHandleDropFn dtor = e->drop_fn;
    e->active = 0;
    e->ptr = 0;
    e->drop_fn = 0;
    e->type_tag = 0;
    if (e->generation == UINT32_MAX) {
        e->retired = 1; /* Never wrap generation back to avoid ABA reuse. */
    } else {
        e->generation++;
    }
    if (dtor && p) dtor(p);
}

int32_t slime_handle_destroy(
    SlimeHandleTable *table,
    uint32_t expected_type_tag,
    SlimeOpaqueHandle handle,
    SlimeAbiError *out_err) {
    size_t idx = 0;
    int32_t rc = slime_handle_lookup(table, expected_type_tag, handle, &idx, out_err);
    if (rc != SLIME_ABI_OK) return rc;
    table->live_count--;
    slime_handle_retire_entry(&table->entries[idx]);
    if (out_err) *out_err = slime_abi_error_ok();
    return SLIME_ABI_OK;
}

typedef struct SlimeDropCallCtx {
    SlimeHandleDropFn dtor;
    void *ptr;
} SlimeDropCallCtx;

static void slime_invoke_handle_drop(void *raw_ctx) {
    SlimeDropCallCtx *c = (SlimeDropCallCtx *)raw_ctx;
    if (c->dtor && c->ptr) c->dtor(c->ptr);
}

int32_t slime_handle_table_destroy(SlimeHandleTable *table, SlimeAbiError *out_err) {
    if (!table) {
        slime_abi_set_err(out_err, SLIME_ABI_ERR_NULL_PTR, SLIME_TRAP_OK, 0,
            "null handle table");
        return SLIME_ABI_ERR_NULL_PTR;
    }
    if (table->destroyed) {
        slime_abi_set_err(out_err, SLIME_ABI_ERR_DOUBLE_FREE, SLIME_TRAP_GENERATION, 0,
            "handle table destroyed more than once");
        return SLIME_ABI_ERR_DOUBLE_FREE;
    }
    table->destroyed = 1;
#ifndef SLIME_FREESTANDING
    int has_err = 0;
    SlimeAbiError first_err = slime_abi_error_ok();
    char first_msg[SLIME_ABI_ERR_MSG_CAP];
    size_t first_msg_len = 0;
    first_msg[0] = '\0';
#endif
    for (size_t i = 0; i < table->cap; i++) {
        if (table->entries[i].active) {
            SlimeHandleEntry *e = &table->entries[i];
            SlimeDropCallCtx call;
            call.dtor = e->drop_fn;
            call.ptr = e->ptr;
            e->active = 0;
            e->ptr = 0;
            e->drop_fn = 0;
            e->type_tag = 0;
            if (e->generation == UINT32_MAX) {
                e->retired = 1;
            } else {
                e->generation++;
            }
            table->live_count--;
            if (call.dtor && call.ptr) {
#ifndef SLIME_FREESTANDING
                SlimeAbiError dtor_err = slime_abi_error_ok();
                if (slime_abi_catch(slime_invoke_handle_drop, &call, &dtor_err) != SLIME_ABI_OK
                    && !has_err) {
                    has_err = 1;
                    first_err = dtor_err;
                    first_msg_len = slime_abi_copy_msg(
                        first_msg, dtor_err.message.ptr, dtor_err.message.len);
                }
#else
                slime_invoke_handle_drop(&call);
#endif
            }
        }
    }
    if (table->entries && table->cap > 0 && table->backing.vtable && table->backing.vtable->dealloc) {
        size_t bytes = table->cap * sizeof(SlimeHandleEntry);
        table->backing.vtable->dealloc(
            table->backing.ctx, table->entries, bytes, SLIME_ABI_ALIGNOF(SlimeHandleEntry));
    }
    table->entries = 0;
    table->cap = 0;
    table->live_count = 0;
#ifndef SLIME_FREESTANDING
    if (has_err) {
        slime_abi_raise(first_err.code, first_err.trap_code,
            first_msg_len > 0 ? first_msg : 0, first_msg_len);
    }
#endif
    if (out_err) *out_err = slime_abi_error_ok();
    return SLIME_ABI_OK;
}

void slime_callback_drop(SlimeCallback *cb) {
    if (!cb) return;
    SlimeContextDropFn drop = cb->drop_ctx;
    void *ctx = cb->user_data;
    cb->fn = 0;
    cb->user_data = 0;
    cb->drop_ctx = 0;
    cb->flags = 0;
    if (drop) drop(ctx);
}

void slime_cancel_token_init(SlimeCancelToken *token) {
    if (!token) return;
    SLIME_ABI_ATOMIC_STORE(&token->cancelled, 0u);
}

void slime_cancel_token_cancel(SlimeCancelToken *token) {
    if (!token) return;
    SLIME_ABI_ATOMIC_STORE(&token->cancelled, 1u);
}

int32_t slime_cancel_token_is_cancelled(const SlimeCancelToken *token) {
    if (!token) return 0;
    return SLIME_ABI_ATOMIC_LOAD(&token->cancelled) != 0u ? 1 : 0;
}

int32_t slime_completion_init(
    SlimeAsyncCompletion *comp,
    SlimeCompletionFn on_complete,
    void *user_data,
    SlimeContextDropFn drop_ctx,
    SlimeCancelToken *cancel,
    SlimeAbiError *out_err) {
    if (!comp || !on_complete) {
        slime_abi_set_err(out_err, SLIME_ABI_ERR_INVALID_ARG, SLIME_TRAP_OK, 0,
            "invalid async completion descriptor");
        return SLIME_ABI_ERR_INVALID_ARG;
    }
    comp->on_complete = on_complete;
    comp->user_data = user_data;
    comp->drop_ctx = drop_ctx;
    SLIME_ABI_ATOMIC_STORE(&comp->cancel, cancel);
    comp->reserved = 0;
    SLIME_ABI_ATOMIC_STORE(&comp->state, SLIME_COMPLETION_PENDING);
    if (out_err) *out_err = slime_abi_error_ok();
    return SLIME_ABI_OK;
}

typedef struct SlimeCompletionCallCtx {
    SlimeCompletionFn fn;
    SlimeContextDropFn drop;
    void *ctx;
    const SlimeAbiError *err;
    const uint8_t *result_ptr;
    size_t result_len;
} SlimeCompletionCallCtx;

static void slime_invoke_completion_fn(void *raw_ctx) {
    SlimeCompletionCallCtx *c = (SlimeCompletionCallCtx *)raw_ctx;
    if (c->fn) c->fn(c->ctx, c->err, c->result_ptr, c->result_len);
}

static void slime_invoke_context_drop(void *raw_ctx) {
    SlimeCompletionCallCtx *c = (SlimeCompletionCallCtx *)raw_ctx;
    if (c->drop) c->drop(c->ctx);
}

int32_t slime_completion_fire(
    SlimeAsyncCompletion *comp,
    const SlimeAbiError *err,
    const uint8_t *result_ptr,
    size_t result_len,
    SlimeAbiError *out_err) {
    if (!comp) {
        slime_abi_set_err(out_err, SLIME_ABI_ERR_NULL_PTR, SLIME_TRAP_OK, 0,
            "null completion");
        return SLIME_ABI_ERR_NULL_PTR;
    }
    int32_t slice_rc = slime_slice_validate(result_ptr, result_len, 1, 1, out_err);
    if (slice_rc != SLIME_ABI_OK) return slice_rc;
    uint32_t expected = SLIME_COMPLETION_PENDING;
    if (!SLIME_ABI_ATOMIC_CAS(&comp->state, &expected, SLIME_COMPLETION_COMPLETING)) {
        slime_abi_set_err(out_err, SLIME_ABI_ERR_ALREADY_COMPLETED, SLIME_TRAP_EXCLUSIVITY, 0,
            "async completion already fired or cancelled");
        return SLIME_ABI_ERR_ALREADY_COMPLETED;
    }
    SlimeCompletionCallCtx call;
    call.fn = comp->on_complete;
    call.ctx = comp->user_data;
    call.drop = comp->drop_ctx;
    SlimeCancelToken *cancel = SLIME_ABI_ATOMIC_LOAD(&comp->cancel);
    comp->on_complete = 0;
    comp->user_data = 0;
    comp->drop_ctx = 0;
    SLIME_ABI_ATOMIC_STORE(&comp->cancel, (SlimeCancelToken *)0);

    SlimeAbiError ok_err = slime_abi_error_ok();
    SlimeAbiError cancel_err;
    slime_abi_set_err(&cancel_err, SLIME_ABI_ERR_CANCELLED, SLIME_TRAP_OK, 0,
        "async operation cancelled");
    const SlimeAbiError *effective = err ? err : &ok_err;
    if (cancel && slime_cancel_token_is_cancelled(cancel) && effective->code == SLIME_ABI_OK) {
        effective = &cancel_err;
        result_ptr = 0;
        result_len = 0;
    }
    call.err = effective;
    call.result_ptr = result_ptr;
    call.result_len = result_len;
#ifndef SLIME_FREESTANDING
    int has_err = 0;
    SlimeAbiError first_err = slime_abi_error_ok();
    char first_msg[SLIME_ABI_ERR_MSG_CAP];
    size_t first_msg_len = 0;
    first_msg[0] = '\0';
    if (call.fn) {
        SlimeAbiError cb_err = slime_abi_error_ok();
        if (slime_abi_catch(slime_invoke_completion_fn, &call, &cb_err) != SLIME_ABI_OK) {
            has_err = 1;
            first_err = cb_err;
            first_msg_len = slime_abi_copy_msg(
                first_msg, cb_err.message.ptr, cb_err.message.len);
        }
    }
    if (call.drop) {
        SlimeAbiError drop_err = slime_abi_error_ok();
        if (slime_abi_catch(slime_invoke_context_drop, &call, &drop_err) != SLIME_ABI_OK
            && !has_err) {
            has_err = 1;
            first_err = drop_err;
            first_msg_len = slime_abi_copy_msg(
                first_msg, drop_err.message.ptr, drop_err.message.len);
        }
    }
    SLIME_ABI_ATOMIC_STORE(&comp->state, SLIME_COMPLETION_DONE);
    if (has_err) {
        slime_abi_raise(first_err.code, first_err.trap_code,
            first_msg_len > 0 ? first_msg : 0, first_msg_len);
    }
#else
    slime_invoke_completion_fn(&call);
    slime_invoke_context_drop(&call);
    SLIME_ABI_ATOMIC_STORE(&comp->state, SLIME_COMPLETION_DONE);
#endif
    if (out_err) *out_err = slime_abi_error_ok();
    return SLIME_ABI_OK;
}

/* Note: caller must ensure any attached SlimeCancelToken outlives this call. */
int32_t slime_completion_cancel(SlimeAsyncCompletion *comp, SlimeAbiError *out_err) {
    if (!comp) {
        slime_abi_set_err(out_err, SLIME_ABI_ERR_NULL_PTR, SLIME_TRAP_OK, 0,
            "null completion");
        return SLIME_ABI_ERR_NULL_PTR;
    }
    SlimeCancelToken *cancel = SLIME_ABI_ATOMIC_LOAD(&comp->cancel);
    if (cancel) {
        slime_cancel_token_cancel(cancel);
    }
    SlimeAbiError cancel_err;
    slime_abi_set_err(&cancel_err, SLIME_ABI_ERR_CANCELLED, SLIME_TRAP_OK, 0,
        "async operation cancelled");
    return slime_completion_fire(comp, &cancel_err, 0, 0, out_err);
}

#ifndef SLIME_FREESTANDING
int32_t slime_abi_catch(SlimeAbiCatchFn fn, void *ctx, SlimeAbiError *out_err) {
    if (!fn) {
        slime_abi_set_err(out_err, SLIME_ABI_ERR_NULL_PTR, SLIME_TRAP_OK, 0,
            "null catch callback");
        return SLIME_ABI_ERR_NULL_PTR;
    }
    SlimeCatchFrame frame;
    slime_abi_memzero(&frame, sizeof(frame));
    frame.prev = g_slime_catch_top;
    frame.err = slime_abi_error_ok();
    g_slime_catch_top = &frame;
    if (setjmp(frame.env) == 0) {
        fn(ctx);
        g_slime_catch_top = frame.prev;
        if (out_err) *out_err = slime_abi_error_ok();
        return SLIME_ABI_OK;
    }
    g_slime_catch_top = frame.prev;
    if (out_err) {
        size_t n = slime_abi_copy_msg(
            g_slime_last_err_msg, frame.err.message.ptr, frame.err.message.len);
        frame.err.message.ptr = n > 0 ? g_slime_last_err_msg : 0;
        frame.err.message.len = n;
        *out_err = frame.err;
    }
    return frame.err.code != SLIME_ABI_OK ? frame.err.code : SLIME_ABI_ERR_PANIC;
}

__attribute__((noreturn))
void slime_abi_raise(int32_t code, int32_t trap_code, const char *msg, size_t msg_len) {
    int32_t status = code != SLIME_ABI_OK ? code : SLIME_ABI_ERR_PANIC;
    if (g_slime_catch_top) {
        size_t n = slime_abi_copy_msg(g_slime_catch_top->msg_buf, msg, msg_len);
        g_slime_catch_top->err = slime_abi_error_make(
            status, trap_code, 0, 0, n > 0 ? g_slime_catch_top->msg_buf : 0, n);
        longjmp(g_slime_catch_top->env, 1);
    }
    abort();
}
#else
int32_t slime_abi_catch(SlimeAbiCatchFn fn, void *ctx, SlimeAbiError *out_err) {
    if (!fn) {
        slime_abi_set_err(out_err, SLIME_ABI_ERR_NULL_PTR, SLIME_TRAP_OK, 0,
            "null catch callback");
        return SLIME_ABI_ERR_NULL_PTR;
    }
    fn(ctx);
    if (out_err) *out_err = slime_abi_error_ok();
    return SLIME_ABI_OK;
}

__attribute__((noreturn))
void slime_abi_raise(int32_t code, int32_t trap_code, const char *msg, size_t msg_len) {
    (void)code;
    (void)trap_code;
    (void)msg;
    (void)msg_len;
    __builtin_trap();
}
#endif
