/*
 * Comprehensive P04 ABI v1 test harness (C11, ASan+UBSan, TSan, 32-bit & 64-bit).
 */
#define _POSIX_C_SOURCE 200809L
#include "../slime_abi_v1.h"

#include <assert.h>
#include <limits.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef struct TestAlloc {
    uint64_t alloc_calls;
    uint64_t free_calls;
    uint64_t live_allocs;
    uint64_t live_bytes;
    uint64_t fail_on_call;
    uint64_t op_seq;
    int return_misaligned;
} TestAlloc;

static void *test_alloc_fn(void *ctx, size_t size, size_t align) {
    TestAlloc *a = (TestAlloc *)ctx;
    a->op_seq++;
    if (a->fail_on_call != 0 && a->op_seq == a->fail_on_call) {
        return NULL;
    }
    if (a->return_misaligned) {
        uint8_t *raw = (uint8_t *)malloc(size + align + 1);
        assert(raw != NULL);
        a->alloc_calls++;
        a->live_allocs++;
        a->live_bytes += size;
        return raw + 1;
    }
    size_t eff = align < sizeof(void *) ? sizeof(void *) : align;
    size_t padded = (size + eff - 1) & ~(eff - 1);
    void *p = NULL;
    if (posix_memalign(&p, eff, padded) != 0) return NULL;
    a->alloc_calls++;
    a->live_allocs++;
    a->live_bytes += size;
    return p;
}

static void *test_realloc_fn(void *ctx, void *ptr, size_t old_size, size_t new_size, size_t align) {
    (void)ctx; (void)ptr; (void)old_size; (void)new_size; (void)align;
    return NULL;
}

static void test_dealloc_fn(void *ctx, void *ptr, size_t size, size_t align) {
    TestAlloc *a = (TestAlloc *)ctx;
    (void)align;
    if (a->return_misaligned) {
        free(((uint8_t *)ptr) - 1);
    } else {
        free(ptr);
    }
    a->free_calls++;
    assert(a->live_allocs > 0);
    a->live_allocs--;
    assert(a->live_bytes >= size);
    a->live_bytes -= size;
}

static const SlimeMemResourceVtable TEST_VT = {
    test_alloc_fn,
    test_realloc_fn,
    test_dealloc_fn,
};

static const SlimeMemResourceVtable OTHER_VT = {
    test_alloc_fn,
    test_realloc_fn,
    test_dealloc_fn,
};

typedef struct DtorCounter {
    int count;
    int value;
} DtorCounter;

static void count_dtor(void *ptr) {
    DtorCounter *c = (DtorCounter *)ptr;
    c->count++;
}

static int g_cb_drops = 0;
static void cb_drop(void *ctx) {
    (void)ctx;
    g_cb_drops++;
}

typedef struct CompletionProbe {
    uint32_t complete_calls;
    uint32_t drop_calls;
    int32_t last_code;
    size_t last_len;
} CompletionProbe;

static void on_done(void *user_data, const SlimeAbiError *err, const uint8_t *res, size_t res_len) {
    (void)res;
    CompletionProbe *p = (CompletionProbe *)user_data;
    __atomic_fetch_add(&p->complete_calls, 1u, __ATOMIC_SEQ_CST);
    p->last_code = err ? err->code : -1;
    p->last_len = res_len;
}

static void drop_probe(void *user_data) {
    CompletionProbe *p = (CompletionProbe *)user_data;
    __atomic_fetch_add(&p->drop_calls, 1u, __ATOMIC_SEQ_CST);
}

typedef struct RaceArgs {
    SlimeAsyncCompletion *comp;
    int is_cancel;
} RaceArgs;

static void *race_worker(void *arg) {
    RaceArgs *r = (RaceArgs *)arg;
    SlimeAbiError err;
    uint8_t payload[2] = { 1, 2 };
    if (r->is_cancel) {
        (void)slime_completion_cancel(r->comp, &err);
    } else {
        (void)slime_completion_fire(r->comp, NULL, payload, sizeof(payload), &err);
    }
    return NULL;
}

typedef struct CatchCtx {
    int level;
    int inner_caught;
    int inner_code;
} CatchCtx;

static void inner_raise(void *ctx) {
    (void)ctx;
    slime_abi_raise(SLIME_ABI_ERR_PANIC, SLIME_TRAP_PANIC, "inner boom", 10);
}

static void outer_nested(void *ctx) {
    CatchCtx *c = (CatchCtx *)ctx;
    SlimeAbiError inner_err;
    int32_t rc = slime_abi_catch(inner_raise, NULL, &inner_err);
    c->inner_caught = (rc == SLIME_ABI_ERR_PANIC);
    c->inner_code = inner_err.trap_code;
    if (c->level == 2) {
        slime_abi_raise(SLIME_ABI_ERR_USER, SLIME_TRAP_ASSERT, "outer boom", 10);
    }
}

static void *tls_catch_worker(void *arg) {
    int id = *(int *)arg;
    for (int i = 0; i < 200; i++) {
        CatchCtx c = { (id & 1) ? 2 : 1, 0, 0 };
        SlimeAbiError err;
        int32_t rc = slime_abi_catch(outer_nested, &c, &err);
        assert(c.inner_caught == 1 && c.inner_code == SLIME_TRAP_PANIC);
        if (c.level == 2) {
            assert(rc == SLIME_ABI_ERR_USER && err.trap_code == SLIME_TRAP_ASSERT);
        } else {
            assert(rc == SLIME_ABI_OK);
        }
    }
    return NULL;
}

static void test_version_handshake(void) {
    SlimeAbiHeader exp = slime_abi_header_init(0x123456789abcdef0ULL, 0);
    SlimeAbiHeader act = exp;
    SlimeAbiError err;
    assert(slime_abi_header_check(&exp, &act, &err) == SLIME_ABI_OK);

    assert(slime_abi_header_check(NULL, &act, &err) == SLIME_ABI_ERR_NULL_PTR);

    act = exp;
    act.struct_size = 8;
    assert(slime_abi_header_check(&exp, &act, &err) == SLIME_ABI_ERR_LAYOUT_MISMATCH);

    act = exp;
    act.version = SLIME_ABI_VERSION_PACK(2, 0, 0);
    assert(slime_abi_header_check(&exp, &act, &err) == SLIME_ABI_ERR_VERSION_MISMATCH);

    exp.version = SLIME_ABI_VERSION_PACK(1, 2, 0);
    act = exp;
    act.version = SLIME_ABI_VERSION_PACK(1, 1, 9);
    assert(slime_abi_header_check(&exp, &act, &err) == SLIME_ABI_ERR_VERSION_MISMATCH);
    act.version = SLIME_ABI_VERSION_PACK(1, 3, 0);
    assert(slime_abi_header_check(&exp, &act, &err) == SLIME_ABI_OK);
    exp.version = SLIME_ABI_VERSION_CURRENT;

    act = exp;
    act.ptr_bytes = exp.ptr_bytes == 8 ? 4 : 8;
    assert(slime_abi_header_check(&exp, &act, &err) == SLIME_ABI_ERR_LAYOUT_MISMATCH);

    act = exp;
    act.digest ^= 1ULL;
    assert(slime_abi_header_check(&exp, &act, &err) == SLIME_ABI_ERR_LAYOUT_MISMATCH);

    /* Round 1 regression #1: unsupported flags rejected. */
    act = exp;
    act.flags = 0xdeadbeefu;
    assert(slime_abi_header_check(&exp, &act, &err) == SLIME_ABI_ERR_LAYOUT_MISMATCH);
    exp.flags = 0x3u;
    act = exp;
    act.flags = 0x1u;
    assert(slime_abi_header_check(&exp, &act, &err) == SLIME_ABI_OK);
    act.flags = 0x5u;
    assert(slime_abi_header_check(&exp, &act, &err) == SLIME_ABI_ERR_LAYOUT_MISMATCH);
    exp.flags = 0u;

    /* Round 1 regression #2: expected->struct_size larger than actual rejected. */
    exp.struct_size = (uint32_t)(sizeof(SlimeAbiHeader) + 8u);
    act = exp;
    act.struct_size = (uint32_t)sizeof(SlimeAbiHeader);
    assert(slime_abi_header_check(&exp, &act, &err) == SLIME_ABI_ERR_LAYOUT_MISMATCH);
    assert(err.required_len == (uint64_t)(sizeof(SlimeAbiHeader) + 8u));
}

static void test_slices_and_utf8(void) {
    SlimeAbiError err;
    assert(slime_slice_validate(NULL, 0, 8, 8, &err) == SLIME_ABI_OK);
    assert(slime_slice_validate((const void *)(uintptr_t)8, 0, 8, 8, &err) == SLIME_ABI_OK);
    assert(slime_slice_validate(NULL, 1, 8, 8, &err) == SLIME_ABI_ERR_NULL_PTR);
    assert(slime_slice_validate((const void *)(uintptr_t)9, 0, 8, 8, &err) == SLIME_ABI_ERR_INVALID_ALIGN);
    assert(slime_slice_validate((const void *)(uintptr_t)9, 1, 8, 8, &err) == SLIME_ABI_ERR_INVALID_ALIGN);
    assert(slime_slice_validate((const void *)(uintptr_t)8, 1, 8, 3, &err) == SLIME_ABI_ERR_INVALID_ALIGN);
    assert(slime_slice_validate((const void *)(uintptr_t)8, SIZE_MAX, 8, 8, &err) == SLIME_ABI_ERR_OVERFLOW);
    assert(slime_slice_validate((const void *)(uintptr_t)8, (size_t)PTRDIFF_MAX + 1, 1, 1, &err) == SLIME_ABI_ERR_OVERFLOW);

    /* Empty, embedded NUL, and multi-byte UTF-8 */
    SlimeStr empty = { NULL, 0 };
    assert(slime_str_validate(empty, &err) == SLIME_ABI_OK);
    const char nul_bytes[5] = { 'a', '\0', 'b', '\0', 'c' };
    SlimeStr nul_s = { nul_bytes, 5 };
    assert(slime_str_validate(nul_s, &err) == SLIME_ABI_OK);
    const char utf8_ok[] = "\xc3\xa9\xe4\xb8\xad\xf0\x9f\x98\x80";
    SlimeStr u_s = { utf8_ok, sizeof(utf8_ok) - 1 };
    assert(slime_str_validate(u_s, &err) == SLIME_ABI_OK);

    /* Reject overlong, surrogate, >U+10FFFF, truncated, lone continuation */
    const unsigned char bad1[] = { 0xc0, 0xaf };
    const unsigned char bad2[] = { 0xed, 0xa0, 0x80 };
    const unsigned char bad3[] = { 0xf4, 0x90, 0x80, 0x80 };
    const unsigned char bad4[] = { 0xe4, 0xb8 };
    const unsigned char bad5[] = { 0x80 };
    assert(slime_str_validate((SlimeStr){ (const char *)bad1, sizeof(bad1) }, &err) == SLIME_ABI_ERR_INVALID_UTF8);
    assert(slime_str_validate((SlimeStr){ (const char *)bad2, sizeof(bad2) }, &err) == SLIME_ABI_ERR_INVALID_UTF8);
    assert(slime_str_validate((SlimeStr){ (const char *)bad3, sizeof(bad3) }, &err) == SLIME_ABI_ERR_INVALID_UTF8);
    assert(slime_str_validate((SlimeStr){ (const char *)bad4, sizeof(bad4) }, &err) == SLIME_ABI_ERR_INVALID_UTF8);
    assert(slime_str_validate((SlimeStr){ (const char *)bad5, sizeof(bad5) }, &err) == SLIME_ABI_ERR_INVALID_UTF8);
}

static void test_caller_and_owned_buffers(void) {
    _Alignas(16) uint8_t storage[8];
    memset(storage, 0x5a, sizeof(storage));
    SlimeCallerBuffer cb;
    SlimeAbiError err;
    assert(slime_caller_buf_init(&cb, storage + 1, 4, 8, &err) == SLIME_ABI_ERR_INVALID_ALIGN);
    assert(slime_caller_buf_init(&cb, storage, sizeof(storage), 8, &err) == SLIME_ABI_OK);

    const uint8_t big[10] = { 0 };
    size_t written = 99;
    assert(slime_caller_buf_write(&cb, big, sizeof(big), &written, &err) == SLIME_ABI_ERR_BUFFER_TOO_SMALL);
    assert(err.required_len == 10 && written == 0 && storage[0] == 0x5a);

    const uint8_t msg[5] = { 'h', '\0', 'i', '!', '\0' };
    assert(slime_caller_buf_write(&cb, msg, sizeof(msg), &written, &err) == SLIME_ABI_OK);
    assert(written == 5 && cb.len == 5 && memcmp(storage, msg, 5) == 0);
    assert(slime_caller_buf_write(&cb, NULL, 0, &written, &err) == SLIME_ABI_OK && written == 0);

    TestAlloc ta;
    memset(&ta, 0, sizeof(ta));
    SlimeMemResource res = { &ta, &TEST_VT };

    /* Zero-sized alloc avoids backing allocation and still enforces provenance + single free */
    SlimeOwnedBuffer zb;
    assert(slime_owned_buf_alloc(&res, 77, 0, 16, &zb, &err) == SLIME_ABI_OK);
    assert(ta.alloc_calls == 0 && (((uintptr_t)zb.ptr) & 15u) == 0);
    assert(slime_owned_buf_free(&zb, 88, &TEST_VT, &err) == SLIME_ABI_ERR_ALLOC_MISMATCH);
    assert(slime_owned_buf_free(&zb, 77, &OTHER_VT, &err) == SLIME_ABI_ERR_ALLOC_MISMATCH);
    assert(slime_owned_buf_free(&zb, 77, &TEST_VT, &err) == SLIME_ABI_OK);
    assert(slime_owned_buf_free(&zb, 77, &TEST_VT, &err) == SLIME_ABI_ERR_DOUBLE_FREE);

    /* Sized alloc + OOM injection + exact-owner free */
    ta.fail_on_call = 1;
    SlimeOwnedBuffer ob;
    assert(slime_owned_buf_alloc(&res, 77, 64, 16, &ob, &err) == SLIME_ABI_ERR_OOM);
    assert(ta.live_allocs == 0);

    ta.fail_on_call = 0;
    assert(slime_owned_buf_alloc(&res, 77, 64, 16, &ob, &err) == SLIME_ABI_OK);
    assert((((uintptr_t)ob.ptr) & 15u) == 0 && ta.live_allocs == 1);
    assert(slime_owned_buf_free(&ob, 99, &TEST_VT, &err) == SLIME_ABI_ERR_ALLOC_MISMATCH);
    /* Round 1 regression #3: NULL expected_vtable must NOT bypass provenance check. */
    assert(slime_owned_buf_free(&ob, 77, NULL, &err) == SLIME_ABI_ERR_ALLOC_MISMATCH);
    assert(ta.live_allocs == 1);
    assert(slime_owned_buf_free(&ob, 77, &TEST_VT, &err) == SLIME_ABI_OK);
    assert(ta.live_allocs == 0 && ta.live_bytes == 0 && ta.alloc_calls == ta.free_calls);
    assert(slime_owned_buf_free(&ob, 77, &TEST_VT, &err) == SLIME_ABI_ERR_DOUBLE_FREE);

    /* Misaligned allocator return is freed back cleanly and rejected */
    ta.return_misaligned = 1;
    assert(slime_owned_buf_alloc(&res, 77, 32, 16, &ob, &err) == SLIME_ABI_ERR_INVALID_ALIGN);
    assert(ta.live_allocs == 0 && ta.live_bytes == 0);
}

static void test_opaque_handles(void) {
    TestAlloc ta;
    memset(&ta, 0, sizeof(ta));
    SlimeMemResource res = { &ta, &TEST_VT };
    SlimeHandleTable tbl;
    SlimeAbiError err;
    assert(slime_handle_table_init(&tbl, res, 2, &err) == SLIME_ABI_OK);

    DtorCounter objs[20];
    SlimeOpaqueHandle hs[20];
    for (int i = 0; i < 20; i++) {
        objs[i].count = 0;
        objs[i].value = i + 100;
        assert(slime_handle_insert(&tbl, 42, &objs[i], count_dtor, &hs[i], &err) == SLIME_ABI_OK);
    }

    void *borrowed = NULL;
    SlimeOpaqueHandle zero = { 0, 0, 0 };
    assert(slime_handle_borrow(&tbl, 42, zero, &borrowed, &err) == SLIME_ABI_ERR_STALE_HANDLE);
    assert(slime_handle_borrow(&tbl, 99, hs[0], &borrowed, &err) == SLIME_ABI_ERR_WRONG_HANDLE_TYPE);
    assert(slime_handle_borrow(&tbl, 42, hs[0], &borrowed, &err) == SLIME_ABI_OK);
    assert(((DtorCounter *)borrowed)->value == 100);

    assert(slime_handle_destroy(&tbl, 99, hs[0], &err) == SLIME_ABI_ERR_WRONG_HANDLE_TYPE);
    assert(objs[0].count == 0);
    assert(slime_handle_destroy(&tbl, 42, hs[0], &err) == SLIME_ABI_OK);
    assert(objs[0].count == 1);
    assert(slime_handle_borrow(&tbl, 42, hs[0], &borrowed, &err) == SLIME_ABI_ERR_STALE_HANDLE);
    assert(slime_handle_destroy(&tbl, 42, hs[0], &err) == SLIME_ABI_ERR_STALE_HANDLE);
    assert(objs[0].count == 1);

    /* Table destroy cleans remaining 19 handles exactly once and frees table storage */
    assert(slime_handle_table_destroy(&tbl, &err) == SLIME_ABI_OK);
    for (int i = 0; i < 20; i++) assert(objs[i].count == 1);
    assert(ta.live_allocs == 0 && ta.live_bytes == 0);
    assert(slime_handle_table_destroy(&tbl, &err) == SLIME_ABI_ERR_DOUBLE_FREE);
}

static void test_callbacks_and_async_completion(void) {
    g_cb_drops = 0;
    SlimeCallback cb = { (void *)(uintptr_t)1, (void *)(uintptr_t)2, cb_drop, SLIME_CB_FLAG_THREAD_SAFE, 0 };
    slime_callback_drop(&cb);
    slime_callback_drop(&cb);
    assert(g_cb_drops == 1 && cb.fn == NULL && cb.drop_ctx == NULL);

    /* Cancel before fire turns OK into CANCELLED */
    SlimeCancelToken tok;
    slime_cancel_token_init(&tok);
    CompletionProbe probe;
    memset(&probe, 0, sizeof(probe));
    SlimeAsyncCompletion comp;
    SlimeAbiError err;
    assert(slime_completion_init(&comp, on_done, &probe, drop_probe, &tok, &err) == SLIME_ABI_OK);
    slime_cancel_token_cancel(&tok);
    uint8_t data[3] = { 9, 8, 7 };
    assert(slime_completion_fire(&comp, NULL, data, 3, &err) == SLIME_ABI_OK);
    assert(probe.complete_calls == 1 && probe.drop_calls == 1);
    assert(probe.last_code == SLIME_ABI_ERR_CANCELLED && probe.last_len == 0);
    assert(slime_completion_fire(&comp, NULL, data, 3, &err) == SLIME_ABI_ERR_ALREADY_COMPLETED);
    assert(probe.complete_calls == 1 && probe.drop_calls == 1);

    /* Multi-threaded exactly-once completion race (8 threads x 500 rounds) */
    for (int round = 0; round < 500; round++) {
        slime_cancel_token_init(&tok);
        memset(&probe, 0, sizeof(probe));
        assert(slime_completion_init(&comp, on_done, &probe, drop_probe, &tok, &err) == SLIME_ABI_OK);
        pthread_t threads[8];
        RaceArgs args[8];
        for (int t = 0; t < 8; t++) {
            args[t].comp = &comp;
            args[t].is_cancel = (t % 2 == 0);
            assert(pthread_create(&threads[t], NULL, race_worker, &args[t]) == 0);
        }
        for (int t = 0; t < 8; t++) assert(pthread_join(threads[t], NULL) == 0);
        assert(probe.complete_calls == 1 && probe.drop_calls == 1);
    }
}

static int g_r1_d1 = 0;
static int g_r1_d2 = 0;
static void r1_raising_dtor(void *p) {
    (void)p;
    g_r1_d1++;
    slime_abi_raise(SLIME_ABI_ERR_PANIC, SLIME_TRAP_PANIC, "dtor boom", 9);
}
static void r1_second_dtor(void *p) {
    (void)p;
    g_r1_d2++;
}
static void r1_destroy_table_call(void *p) {
    SlimeHandleTable *t = (SlimeHandleTable *)p;
    SlimeAbiError e;
    (void)slime_handle_table_destroy(t, &e);
}

static int g_r1_cb_dropped = 0;
static void r1_raising_completion(void *ctx, const SlimeAbiError *err, const uint8_t *ptr, size_t len) {
    (void)ctx; (void)err; (void)ptr; (void)len;
    slime_abi_raise(SLIME_ABI_ERR_PANIC, SLIME_TRAP_PANIC, "cb boom", 7);
}
static void r1_drop_ctx(void *ctx) {
    (void)ctx;
    g_r1_cb_dropped++;
}
static void r1_fire_completion_call(void *p) {
    SlimeAsyncCompletion *c = (SlimeAsyncCompletion *)p;
    SlimeAbiError e;
    (void)slime_completion_fire(c, NULL, NULL, 0, &e);
}

static void r1_raise_from_local_stack(void *ctx) {
    (void)ctx;
    char local_msg[] = "stack_local_error_msg";
    slime_abi_raise(SLIME_ABI_ERR_USER, SLIME_TRAP_PANIC, local_msg, sizeof(local_msg) - 1);
}
static void r1_clobber_stack(void) {
    volatile char junk[2048];
    for (size_t i = 0; i < sizeof(junk); i++) junk[i] = (char)0xaa;
    (void)junk[0];
}

static void test_round1_regressions(void) {
    /* #4: panic in handle destructor still drains remaining handles & frees table entries */
    TestAlloc ta;
    memset(&ta, 0, sizeof(ta));
    SlimeMemResource res = { &ta, &TEST_VT };
    SlimeHandleTable tbl;
    SlimeAbiError err;
    assert(slime_handle_table_init(&tbl, res, 4, &err) == SLIME_ABI_OK);
    int obj1 = 1, obj2 = 2;
    SlimeOpaqueHandle h1, h2;
    assert(slime_handle_insert(&tbl, 1, &obj1, r1_raising_dtor, &h1, &err) == SLIME_ABI_OK);
    assert(slime_handle_insert(&tbl, 1, &obj2, r1_second_dtor, &h2, &err) == SLIME_ABI_OK);
    g_r1_d1 = 0; g_r1_d2 = 0;
    assert(slime_abi_catch(r1_destroy_table_call, &tbl, &err) == SLIME_ABI_ERR_PANIC);
    assert(g_r1_d1 == 1 && g_r1_d2 == 1 && ta.live_allocs == 0);
    assert(err.message.len == 9 && memcmp(err.message.ptr, "dtor boom", 9) == 0);

    /* #5: completion_fire rejects invalid (NULL, 16) slice before mutating state */
    SlimeAsyncCompletion comp;
    g_r1_cb_dropped = 0;
    assert(slime_completion_init(&comp, r1_raising_completion, NULL, r1_drop_ctx, NULL, &err) == SLIME_ABI_OK);
    assert(slime_completion_fire(&comp, NULL, NULL, 16, &err) == SLIME_ABI_ERR_NULL_PTR);
    assert(comp.state == SLIME_COMPLETION_PENDING && g_r1_cb_dropped == 0);

    /* #6: panic inside on_complete still calls drop_ctx once & transitions state to DONE */
    assert(slime_abi_catch(r1_fire_completion_call, &comp, &err) == SLIME_ABI_ERR_PANIC);
    assert(g_r1_cb_dropped == 1 && comp.state == SLIME_COMPLETION_DONE);
    assert(err.message.len == 7 && memcmp(err.message.ptr, "cb boom", 7) == 0);

    /* #7: slime_abi_raise copies message so caller stack clobber never invalidates it */
    assert(slime_abi_catch(r1_raise_from_local_stack, NULL, &err) == SLIME_ABI_ERR_USER);
    r1_clobber_stack();
    assert(err.message.len == 21 && memcmp(err.message.ptr, "stack_local_error_msg", 21) == 0);
}

static void test_panic_containment(void) {
    pthread_t threads[4];
    int ids[4] = { 1, 2, 3, 4 };
    for (int i = 0; i < 4; i++) assert(pthread_create(&threads[i], NULL, tls_catch_worker, &ids[i]) == 0);
    for (int i = 0; i < 4; i++) assert(pthread_join(threads[i], NULL) == 0);
}

int main(void) {
    test_version_handshake();
    test_slices_and_utf8();
    test_caller_and_owned_buffers();
    test_opaque_handles();
    test_callbacks_and_async_completion();
    test_panic_containment();
    test_round1_regressions();
    printf("PASS: P04 ABI v1 C11 suite\n");
    return 0;
}
