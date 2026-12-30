#define _POSIX_C_SOURCE 200809L

#include "../slime_abi_v1.h"

#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static int g_failures = 0;

#define CHECK(cond, msg)                                                                           \
    do {                                                                                           \
        if (!(cond)) {                                                                             \
            fprintf(stderr, "FAIL [%s:%d]: %s\n", __FILE__, __LINE__, (msg));                      \
            g_failures++;                                                                          \
        }                                                                                          \
    } while (0)

typedef struct CountingAlloc {
    uint64_t alloc_calls;
    uint64_t free_calls;
    uint64_t live_allocs;
    uint64_t live_bytes;
    uint64_t fail_on_call;
    uint64_t op_seq;
    int return_misaligned;
} CountingAlloc;

static void *ca_alloc(void *ctx, size_t size, size_t align) {
    CountingAlloc *ca = (CountingAlloc *)ctx;
    ca->op_seq++;
    if (ca->fail_on_call != 0 && ca->op_seq == ca->fail_on_call) {
        return NULL;
    }
    size_t eff_align = align < sizeof(void *) ? sizeof(void *) : align;
    size_t alloc_sz = size + (ca->return_misaligned ? 1u : 0u);
    if (alloc_sz < eff_align) alloc_sz = eff_align;
    void *raw = NULL;
    if (posix_memalign(&raw, eff_align, alloc_sz) != 0) {
        return NULL;
    }
    ca->alloc_calls++;
    ca->live_allocs++;
    ca->live_bytes += size;
    return ca->return_misaligned ? (uint8_t *)raw + 1 : raw;
}

static void *ca_realloc(void *ctx, void *ptr, size_t old_size, size_t new_size, size_t align) {
    (void)ctx;
    (void)ptr;
    (void)old_size;
    (void)new_size;
    (void)align;
    return NULL;
}

static void ca_dealloc(void *ctx, void *ptr, size_t size, size_t align) {
    CountingAlloc *ca = (CountingAlloc *)ctx;
    (void)align;
    if (!ptr) return;
    ca->free_calls++;
    if (ca->live_allocs > 0) ca->live_allocs--;
    if (ca->live_bytes >= size) ca->live_bytes -= size;
    free(ca->return_misaligned ? (uint8_t *)ptr - 1 : ptr);
}

static const SlimeMemResourceVtable CA_VT_A = { ca_alloc, ca_realloc, ca_dealloc };
static const SlimeMemResourceVtable CA_VT_B = { ca_alloc, ca_realloc, ca_dealloc };

static void test_header_version_and_flags(void) {
    SlimeAbiError err = slime_abi_error_ok();
    SlimeAbiHeader exp = slime_abi_header_init(UINT64_C(0x0123456789abcdef), 0u);
    SlimeAbiHeader act = exp;
    CHECK(slime_abi_header_check(&exp, &act, &err) == SLIME_ABI_OK, "matching header ok");

    act = exp;
    act.struct_size = (uint32_t)(sizeof(SlimeAbiHeader) - 1u);
    CHECK(slime_abi_header_check(&exp, &act, &err) == SLIME_ABI_ERR_LAYOUT_MISMATCH,
        "truncated struct_size rejected");

    act = exp;
    act.version = SLIME_ABI_VERSION_PACK(2u, 0u, 0u);
    CHECK(slime_abi_header_check(&exp, &act, &err) == SLIME_ABI_ERR_VERSION_MISMATCH,
        "major mismatch rejected");

    act = exp;
    act.version = SLIME_ABI_VERSION_PACK(0u, 9u, 0u);
    CHECK(slime_abi_header_check(&exp, &act, &err) == SLIME_ABI_ERR_VERSION_MISMATCH,
        "older major rejected");

    SlimeAbiHeader exp_minor = exp;
    exp_minor.version = SLIME_ABI_VERSION_PACK(1u, 2u, 0u);
    act = exp;
    act.version = SLIME_ABI_VERSION_PACK(1u, 1u, 0u);
    CHECK(slime_abi_header_check(&exp_minor, &act, &err) == SLIME_ABI_ERR_VERSION_MISMATCH,
        "older minor rejected");

    act = exp;
    act.ptr_bytes = (uint32_t)(sizeof(void *) == 8 ? 4 : 8);
    CHECK(slime_abi_header_check(&exp, &act, &err) == SLIME_ABI_ERR_LAYOUT_MISMATCH,
        "ptr_bytes mismatch rejected");

    act = exp;
    act.digest ^= 1u;
    CHECK(slime_abi_header_check(&exp, &act, &err) == SLIME_ABI_ERR_LAYOUT_MISMATCH,
        "digest mismatch rejected");

    /* Unknown/unsupported flags must not silently pass negotiation. */
    act = exp;
    act.flags = UINT32_C(0xdeadbeef);
    CHECK(slime_abi_header_check(&exp, &act, &err) != SLIME_ABI_OK,
        "DEFECT: slime_abi_header_check accepts unknown/unsupported flags");

    /* Caller expecting an extended header struct_size must reject a smaller actual header. */
    SlimeAbiHeader exp_ext = exp;
    exp_ext.struct_size = (uint32_t)(sizeof(SlimeAbiHeader) + 8u);
    act = exp;
    CHECK(slime_abi_header_check(&exp_ext, &act, &err) == SLIME_ABI_ERR_LAYOUT_MISMATCH,
        "DEFECT: slime_abi_header_check ignores expected->struct_size");
}

static void test_slices_and_utf8(void) {
    SlimeAbiError err = slime_abi_error_ok();
    CHECK(slime_slice_validate(NULL, 0, 8, 8, &err) == SLIME_ABI_OK, "empty null slice ok");
    CHECK(slime_slice_validate(NULL, 1, 1, 1, &err) == SLIME_ABI_ERR_NULL_PTR, "null+nonzero rejected");
    CHECK(slime_slice_validate((const void *)(uintptr_t)1u, 0, 4, 4, &err) == SLIME_ABI_ERR_INVALID_ALIGN,
        "empty misaligned rejected");
    CHECK(slime_slice_validate(NULL, 0, 4, 3, &err) == SLIME_ABI_ERR_INVALID_ALIGN,
        "non-pow2 align rejected");

    uint8_t storage[16] = {0};
    CHECK(slime_slice_validate(storage + 1, 1, 4, 4, &err) == SLIME_ABI_ERR_INVALID_ALIGN,
        "misaligned non-empty rejected");
    CHECK(slime_slice_validate(storage, (size_t)-1 / 4u + 1u, 4, 4, &err) == SLIME_ABI_ERR_OVERFLOW,
        "size_t multiply overflow rejected");
    CHECK(slime_slice_validate(storage, (size_t)PTRDIFF_MAX + 1u, 1, 1, &err) == SLIME_ABI_ERR_OVERFLOW,
        "PTRDIFF_MAX+1 rejected");

    const char nul_str[] = { 'a', '\0', 'b', '\0', '\0', 'c' };
    SlimeStr s_nul = { nul_str, sizeof(nul_str) };
    CHECK(slime_str_validate(s_nul, &err) == SLIME_ABI_OK, "embedded NUL string valid");

    const uint8_t valid_utf8[] = {
        'A', 0xc3, 0xa9,                 /* é */
        0xe4, 0xb8, 0xad,                /* 中 */
        0xf0, 0x9f, 0xa6, 0x80,          /* crab */
        0xdf, 0xbf,                      /* U+07FF */
        0xe0, 0xa0, 0x80,                /* U+0800 */
        0xed, 0x9f, 0xbf,                /* U+D7FF */
        0xee, 0x80, 0x80,                /* U+E000 */
        0xf0, 0x90, 0x80, 0x80,          /* U+10000 */
        0xf4, 0x8f, 0xbf, 0xbf           /* U+10FFFF */
    };
    SlimeStr s_utf8 = { (const char *)valid_utf8, sizeof(valid_utf8) };
    CHECK(slime_str_validate(s_utf8, &err) == SLIME_ABI_OK, "valid Unicode boundary scalars ok");

    const uint8_t bad_cases[][4] = {
        { 0x80 },                         /* lone continuation */
        { 0xc0, 0xaf },                   /* overlong 2-byte */
        { 0xc1, 0xbf },                   /* overlong 2-byte max */
        { 0xe0, 0x9f, 0xbf },             /* overlong 3-byte */
        { 0xed, 0xa0, 0x80 },             /* UTF-16 high surrogate */
        { 0xed, 0xbf, 0xbf },             /* UTF-16 low surrogate */
        { 0xf0, 0x8f, 0xbf, 0xbf },       /* overlong 4-byte */
        { 0xf4, 0x90, 0x80, 0x80 },       /* > U+10FFFF */
        { 0xf5, 0x80, 0x80, 0x80 },       /* invalid lead */
        { 0xc3 },                         /* truncated 2-byte */
        { 0xe4, 0xb8 },                   /* truncated 3-byte */
        { 0xf0, 0x9f, 0xa6 },             /* truncated 4-byte */
        { 0xfe },
        { 0xff }
    };
    const size_t bad_lens[] = { 1, 2, 2, 3, 3, 3, 4, 4, 4, 1, 2, 3, 1, 1 };
    for (size_t i = 0; i < sizeof(bad_lens) / sizeof(bad_lens[0]); i++) {
        SlimeStr bs = { (const char *)bad_cases[i], bad_lens[i] };
        CHECK(slime_str_validate(bs, &err) == SLIME_ABI_ERR_INVALID_UTF8,
            "invalid UTF-8 sequence rejected");
    }
}

static void test_caller_buffer_and_provenance(void) {
    SlimeAbiError err = slime_abi_error_ok();
    uint8_t backing[16];
    memset(backing, 0xa5, sizeof(backing));
    SlimeCallerBuffer cb;
    CHECK(slime_caller_buf_init(&cb, NULL, 0, 8, &err) == SLIME_ABI_OK, "query-mode cap=0 init");
    const uint8_t payload[] = { 'h', '\0', 'i', '!', 'X' };
    size_t written = 99;
    CHECK(slime_caller_buf_write(&cb, payload, sizeof(payload), &written, &err) == SLIME_ABI_ERR_BUFFER_TOO_SMALL,
        "cap=0 write reports too small");
    CHECK(err.required_len == sizeof(payload) && written == 0, "required_len exact");

    CHECK(slime_caller_buf_init(&cb, backing, 4, 1, &err) == SLIME_ABI_OK, "init cap=4");
    CHECK(slime_caller_buf_write(&cb, payload, sizeof(payload), &written, &err) == SLIME_ABI_ERR_BUFFER_TOO_SMALL,
        "cap=needed-1 rejected");
    CHECK(backing[0] == 0xa5 && backing[4] == 0xa5 && cb.len == 0, "buffer and canary untouched");

    CHECK(slime_caller_buf_init(&cb, backing, 5, 1, &err) == SLIME_ABI_OK, "init cap=5");
    CHECK(slime_caller_buf_write(&cb, payload, sizeof(payload), &written, &err) == SLIME_ABI_OK,
        "cap=needed ok");
    CHECK(written == 5 && memcmp(backing, payload, 5) == 0 && backing[5] == 0xa5,
        "embedded NUL copied and canary intact");

    CountingAlloc ca_a;
    memset(&ca_a, 0, sizeof(ca_a));
    CountingAlloc ca_b;
    memset(&ca_b, 0, sizeof(ca_b));
    SlimeMemResource res_a = { &ca_a, &CA_VT_A };
    SlimeOwnedBuffer ob;
    CHECK(slime_owned_buf_alloc(&res_a, 101u, 64u, 16u, &ob, &err) == SLIME_ABI_OK, "owned alloc ok");
    CHECK(slime_owned_buf_free(&ob, 202u, &CA_VT_A, &err) == SLIME_ABI_ERR_ALLOC_MISMATCH,
        "wrong owner_id rejected");
    CHECK(slime_owned_buf_free(&ob, 101u, &CA_VT_B, &err) == SLIME_ABI_ERR_ALLOC_MISMATCH,
        "wrong vtable rejected");
    CHECK(ca_a.live_allocs == 1 && ca_b.free_calls == 0, "wrong frees did not release");
    /* Passing NULL expected_vtable must not silently bypass vtable provenance enforcement. */
    CHECK(slime_owned_buf_free(&ob, 101u, NULL, &err) == SLIME_ABI_ERR_ALLOC_MISMATCH,
        "DEFECT: slime_owned_buf_free allows NULL expected_vtable bypass");
    if (ca_a.live_allocs == 1) {
        CHECK(slime_owned_buf_free(&ob, 101u, &CA_VT_A, &err) == SLIME_ABI_OK, "exact owner free ok");
    }
    CHECK(slime_owned_buf_free(&ob, 101u, &CA_VT_A, &err) == SLIME_ABI_ERR_DOUBLE_FREE,
        "double free rejected");
    CHECK(ca_a.alloc_calls == 1 && ca_a.free_calls == 1 && ca_a.live_allocs == 0, "freed once");

    /* Zero-size alloc must not hit backing heap. */
    SlimeOwnedBuffer zb;
    CHECK(slime_owned_buf_alloc(&res_a, 7u, 0u, 16u, &zb, &err) == SLIME_ABI_OK, "zst alloc ok");
    CHECK(((uintptr_t)zb.ptr % 16u) == 0 && ca_a.alloc_calls == 1, "zst aligned and zero heap calls");
    CHECK(slime_owned_buf_free(&zb, 8u, &CA_VT_A, &err) == SLIME_ABI_ERR_ALLOC_MISMATCH,
        "zst wrong owner rejected");
    CHECK(slime_owned_buf_free(&zb, 7u, &CA_VT_A, &err) == SLIME_ABI_OK, "zst right owner ok");
    CHECK(ca_a.free_calls == 1, "zst free zero heap calls");

    /* Misaligned allocator return freed cleanly. */
    CountingAlloc ca_mis;
    memset(&ca_mis, 0, sizeof(ca_mis));
    ca_mis.return_misaligned = 1;
    SlimeMemResource res_mis = { &ca_mis, &CA_VT_A };
    CHECK(slime_owned_buf_alloc(&res_mis, 1u, 32u, 16u, &ob, &err) == SLIME_ABI_ERR_INVALID_ALIGN,
        "misaligned alloc return rejected");
    CHECK(ca_mis.live_allocs == 0, "misaligned alloc freed");

    /* Forged stack buffer with no provenance rejected. */
    SlimeOwnedBuffer forged;
    memset(&forged, 0, sizeof(forged));
    forged.ptr = backing;
    forged.cap = 8;
    CHECK(slime_owned_buf_free(&forged, 1u, &CA_VT_A, &err) == SLIME_ABI_ERR_ALLOC_MISMATCH,
        "forged buffer rejected");

    CHECK(slime_owned_buf_alloc(&res_a, 1u, (size_t)PTRDIFF_MAX + 1u, 8u, &ob, &err) == SLIME_ABI_ERR_OVERFLOW,
        "oversized owned buf rejected");
}

static int g_drops = 0;
static void count_drop(void *ptr) {
    (void)ptr;
    g_drops++;
}

static void raising_drop(void *ptr) {
    int *count = (int *)ptr;
    (*count)++;
    slime_abi_raise(SLIME_ABI_ERR_PANIC, SLIME_TRAP_PANIC, "boom in drop", 12);
}

static void destroy_table_thunk(void *ctx) {
    SlimeAbiError err;
    slime_handle_table_destroy((SlimeHandleTable *)ctx, &err);
}

static void test_handles_and_raise_during_teardown(void) {
    SlimeAbiError err = slime_abi_error_ok();
    CountingAlloc ca;
    memset(&ca, 0, sizeof(ca));
    SlimeMemResource res = { &ca, &CA_VT_A };
    SlimeHandleTable tbl;
    CHECK(slime_handle_table_init(&tbl, res, 2, &err) == SLIME_ABI_OK, "table init");

    int x = 11, y = 22;
    SlimeOpaqueHandle h1, h2;
    g_drops = 0;
    CHECK(slime_handle_insert(&tbl, 1u, &x, count_drop, &h1, &err) == SLIME_ABI_OK, "insert h1");
    CHECK(slime_handle_insert(&tbl, 2u, &y, count_drop, &h2, &err) == SLIME_ABI_OK, "insert h2");
    void *bp = NULL;
    CHECK(slime_handle_borrow(&tbl, 2u, h1, &bp, &err) == SLIME_ABI_ERR_WRONG_HANDLE_TYPE, "wrong type");
    CHECK(slime_handle_destroy(&tbl, 2u, h1, &err) == SLIME_ABI_ERR_WRONG_HANDLE_TYPE, "wrong type dtor");
    CHECK(g_drops == 0, "wrong type destroy did not drop");

    /* Generation exhaustion retires slot instead of wrapping to 0/1. */
    tbl.entries[0].generation = UINT32_MAX;
    h1.generation = UINT32_MAX;
    CHECK(slime_handle_destroy(&tbl, 1u, h1, &err) == SLIME_ABI_OK, "destroy gen max");
    CHECK(tbl.entries[0].retired == 1 && g_drops == 1, "slot retired");
    SlimeOpaqueHandle h3;
    CHECK(slime_handle_insert(&tbl, 1u, &x, count_drop, &h3, &err) == SLIME_ABI_OK, "insert after retire");
    CHECK(h3.id != h1.id, "retired slot never reused");

    /* Fill remaining capacity, then verify OOM during grow preserves existing live handles. */
    SlimeOpaqueHandle h4;
    CHECK(slime_handle_insert(&tbl, 1u, &x, count_drop, &h4, &err) == SLIME_ABI_OK, "fill slot 3");
    ca.fail_on_call = ca.op_seq + 1u;
    SlimeOpaqueHandle h_oom;
    CHECK(slime_handle_insert(&tbl, 1u, &x, count_drop, &h_oom, &err) == SLIME_ABI_ERR_OOM, "grow oom");
    CHECK(slime_handle_borrow(&tbl, 2u, h2, &bp, &err) == SLIME_ABI_OK && bp == &y, "h2 survives oom");
    ca.fail_on_call = 0;

    CHECK(slime_handle_table_destroy(&tbl, &err) == SLIME_ABI_OK, "table destroy");
    CHECK(g_drops == 4, "all 4 handles dropped once");
    CHECK(slime_handle_table_destroy(&tbl, &err) == SLIME_ABI_ERR_DOUBLE_FREE, "table double destroy");
    CHECK(ca.live_allocs == 0, "table backing freed cleanly");

    /* Handle destructor raising inside table_destroy must not leak remaining handles or table storage. */
    CountingAlloc ca2;
    memset(&ca2, 0, sizeof(ca2));
    SlimeMemResource res2 = { &ca2, &CA_VT_A };
    SlimeHandleTable tbl2;
    CHECK(slime_handle_table_init(&tbl2, res2, 2, &err) == SLIME_ABI_OK, "tbl2 init");
    int d1 = 0, d2 = 0;
    SlimeOpaqueHandle rh1, rh2;
    CHECK(slime_handle_insert(&tbl2, 1u, &d1, raising_drop, &rh1, &err) == SLIME_ABI_OK, "insert rh1");
    CHECK(slime_handle_insert(&tbl2, 1u, &d2, raising_drop, &rh2, &err) == SLIME_ABI_OK, "insert rh2");
    CHECK(slime_abi_catch(destroy_table_thunk, &tbl2, &err) == SLIME_ABI_ERR_PANIC, "catch raising drop");
    CHECK(d1 == 1 && d2 == 1 && ca2.live_allocs == 0,
        "DEFECT: panic in handle drop leaks remaining handles and table backing");
}

static int g_cb_complete = 0;
static int g_cb_drop = 0;
static int g_cb_last_code = -99;

static void on_complete_count(void *ud, const SlimeAbiError *err, const uint8_t *ptr, size_t len) {
    (void)ud;
    (void)ptr;
    (void)len;
    g_cb_complete++;
    g_cb_last_code = err ? err->code : -1;
}

static void on_drop_count(void *ud) {
    (void)ud;
    g_cb_drop++;
}

static void on_complete_raise(void *ud, const SlimeAbiError *err, const uint8_t *ptr, size_t len) {
    (void)ud;
    (void)err;
    (void)ptr;
    (void)len;
    g_cb_complete++;
    slime_abi_raise(SLIME_ABI_ERR_PANIC, SLIME_TRAP_PANIC, "boom in completion", 18);
}

static void fire_comp_thunk(void *ctx) {
    SlimeAbiError err;
    slime_completion_fire((SlimeAsyncCompletion *)ctx, NULL, NULL, 0, &err);
}

typedef struct RaceCtx {
    SlimeAsyncCompletion *comp;
    int is_cancel;
    int ok_count;
} RaceCtx;

static int g_race_cb = 0;
static int g_race_drop = 0;

static void race_cb(void *ud, const SlimeAbiError *err, const uint8_t *ptr, size_t len) {
    (void)ud;
    (void)err;
    (void)ptr;
    (void)len;
    __atomic_fetch_add(&g_race_cb, 1, __ATOMIC_RELAXED);
}

static void race_drop(void *ud) {
    (void)ud;
    __atomic_fetch_add(&g_race_drop, 1, __ATOMIC_RELAXED);
}

static void *race_worker(void *arg) {
    RaceCtx *rc = (RaceCtx *)arg;
    SlimeAbiError err;
    int32_t res = rc->is_cancel
        ? slime_completion_cancel(rc->comp, &err)
        : slime_completion_fire(rc->comp, NULL, NULL, 0, &err);
    rc->ok_count = (res == SLIME_ABI_OK) ? 1 : 0;
    return NULL;
}

static void test_callbacks_completion_and_races(void) {
    SlimeAbiError err = slime_abi_error_ok();
    g_cb_drop = 0;
    SlimeCallback cb = { (void *)(uintptr_t)on_drop_count, NULL, on_drop_count, 0, 0 };
    slime_callback_drop(&cb);
    slime_callback_drop(&cb);
    CHECK(g_cb_drop == 1, "callback drop once");

    /* Invalid result_ptr + non-zero result_len should not bypass slice validation. */
    g_cb_complete = 0;
    g_cb_drop = 0;
    SlimeAsyncCompletion bad_res;
    CHECK(slime_completion_init(&bad_res, on_complete_count, NULL, on_drop_count, NULL, &err) == SLIME_ABI_OK,
        "init bad_res comp");
    CHECK(slime_completion_fire(&bad_res, NULL, NULL, 16, &err) == SLIME_ABI_ERR_NULL_PTR
        && g_cb_complete == 0 && g_cb_last_code == -99,
        "DEFECT: slime_completion_fire accepts NULL result_ptr with non-zero len");

    /* Panic inside on_complete must still drop_ctx and finalize state to DONE. */
    g_cb_complete = 0;
    g_cb_drop = 0;
    SlimeAsyncCompletion panic_comp;
    CHECK(slime_completion_init(&panic_comp, on_complete_raise, NULL, on_drop_count, NULL, &err) == SLIME_ABI_OK,
        "init panic comp");
    CHECK(slime_abi_catch(fire_comp_thunk, &panic_comp, &err) == SLIME_ABI_ERR_PANIC,
        "catch panic in completion");
    CHECK(g_cb_complete == 1 && g_cb_drop == 1 && panic_comp.state == SLIME_COMPLETION_DONE,
        "DEFECT: panic in completion skips drop_ctx and leaves state stuck in COMPLETING");

    /* TSan stress: concurrent fire + cancel across 4 threads per round. */
    for (int iter = 0; iter < 500; iter++) {
        SlimeCancelToken tok;
        SlimeAsyncCompletion comp;
        slime_cancel_token_init(&tok);
        g_race_cb = 0;
        g_race_drop = 0;
        CHECK(slime_completion_init(&comp, race_cb, NULL, race_drop, &tok, &err) == SLIME_ABI_OK, "race init");
        pthread_t th[4];
        RaceCtx ctx[4] = {
            { &comp, 0, 0 },
            { &comp, 1, 0 },
            { &comp, 0, 0 },
            { &comp, 1, 0 }
        };
        for (int i = 0; i < 4; i++) pthread_create(&th[i], NULL, race_worker, &ctx[i]);
        for (int i = 0; i < 4; i++) pthread_join(th[i], NULL);
        int wins = ctx[0].ok_count + ctx[1].ok_count + ctx[2].ok_count + ctx[3].ok_count;
        CHECK(wins == 1 && g_race_cb == 1 && g_race_drop == 1 && comp.state == SLIME_COMPLETION_DONE,
            "async completion exactly-once under 4-thread race");
    }
}

static void raise_stack_msg(void *ctx) {
    (void)ctx;
    char local_msg[] = "ephemeral-stack-error-message";
    slime_abi_raise(SLIME_ABI_ERR_PANIC, SLIME_TRAP_PANIC, local_msg, sizeof(local_msg) - 1);
}

static void clobber_stack(void) {
    volatile char junk[256];
    for (size_t i = 0; i < sizeof(junk); i++) junk[i] = 'Z';
}

static void test_panic_stack_msg_lifetime(void) {
    SlimeAbiError err = slime_abi_error_ok();
    CHECK(slime_abi_catch(raise_stack_msg, NULL, &err) == SLIME_ABI_ERR_PANIC, "caught stack raise");
    clobber_stack();
    /* If slime_abi_raise stores the raw stack pointer across longjmp, ASan catches UAR or text is clobbered. */
    const char *expected = "ephemeral-stack-error-message";
    CHECK(err.message.len == strlen(expected)
        && err.message.ptr != NULL
        && memcmp(err.message.ptr, expected, err.message.len) == 0,
        "DEFECT: slime_abi_raise returns dangling stack pointer in out_err->message");
}

int main(void) {
    test_header_version_and_flags();
    test_slices_and_utf8();
    test_caller_buffer_and_provenance();
    test_handles_and_raise_during_teardown();
    test_callbacks_completion_and_races();
    test_panic_stack_msg_lifetime();
    if (g_failures > 0) {
        fprintf(stderr, "FAIL: %d assertions failed\n", g_failures);
        return 1;
    }
    printf("PASS: p04_review_abi_adversarial C11\n");
    return 0;
}
