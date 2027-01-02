/* Probe both archive JSON and the heap snapshot writer above 32 and 53 bits. */
#include "../slime_runtime_record.c"
#include <assert.h>

static void test_limits(void) {
    size_t n = 0;
    add_drops(UINT64_C(4294967295), UINT64_C(9007199254740992));
    add_drops(2u, 1u);
    char *live = build_slmrun02_header(1, &n);
    assert(live && n && strstr(live, "\"dropped_bytes\":0,\"dropped_events\":0,"));
    free(live);
    char *final = build_slmrun02_header(0, &n);
    assert(final && n && strstr(final,
           "\"dropped_bytes\":9007199254740993,\"dropped_events\":4294967297,"));
    free(final);
}

static void test_flags(void) {
    heap_snap_t snap = {
        .has_copy = 1, .copy_ops = UINT64_C(4294967298),
        .copy_bytes = UINT64_MAX, .count = UINT64_C(9223372036854775808),
    };
    json_buf output = {0};
    write_heap_snap(&output, &snap);
    const char copy[] = ",\"http_copies\":{\"operations\":4294967298,\"bytes\":18446744073709551615}";
    assert(output.len == sizeof(copy) - 1);
    assert(memcmp(output.data, copy, output.len) == 0);
    output.len = 0;
    snap.has_copy = 0;
    snap.has_heap = 1;
    write_heap_snap(&output, &snap);
    const char heap[] = ",\"slime_heap\":{\"allocations\":9223372036854775808,";
    assert(output.len >= sizeof(heap) - 1);
    assert(memcmp(output.data, heap, sizeof(heap) - 1) == 0);
    free(output.data);
}

/* All low words wrap, each with a different high word. */
static void test_window_carry(void) {
    rec_conn_t c = {.reusable = 1};
    s_global_alloc_bytes = (rec_u128_t){7u, UINT64_MAX - 10u};
    s_global_copy_bytes = (rec_u128_t){8u, UINT64_MAX - 7u};
    s_global_copy_ops = (rec_u128_t){5u, UINT64_MAX};
    start_heap_window_locked(&c);
    s_global_alloc_bytes = (rec_u128_t){8u, 9u};
    s_global_copy_bytes = (rec_u128_t){9u, 6u};
    s_global_copy_ops = (rec_u128_t){6u, 2u};
    heap_snap_t snap = conn_heap_snap_locked(&c);
    assert(snap.has_copy && snap.has_heap);
    assert(snap.copy_ops == 3 && snap.copy_bytes == 14 && snap.bytes == 20);
    ++s_global_copy_bytes.hi;
    snap = conn_heap_snap_locked(&c);
    assert(!snap.has_copy && snap.has_heap);
    ++s_global_alloc_bytes.hi;
    snap = conn_heap_snap_locked(&c);
    assert(!snap.has_copy && !snap.has_heap);
    retire_window_locked(&c);
}

int main(void) {
    test_window_carry();
    test_limits();
    test_flags();
    return 0;
}
