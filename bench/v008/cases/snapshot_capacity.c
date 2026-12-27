/* White-box allocation controls for SQLite recorder buffers. The production
 * store has no test allocator. Instrument only this translation unit. */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif
#include <stdlib.h>
#include <assert.h>

static size_t calls, fail_at;
static void *counted_realloc(void *p, size_t n) {
    if (++calls == fail_at) return NULL;
    return realloc(p, n);
}

#define realloc counted_realloc
#include "slime_store.c"
#undef realloc

static byte_buf_t scan(v1_conn_t *conn, size_t limit, int expected, uint32_t rows) {
    byte_buf_t buf = {.limit = limit};
    uint32_t count;
    calls = 0;
    int rc = serialize_table_slmp(conn, "a", "CREATE TABLE a(n)", 17, 1, 0, &buf, &count);
    assert(rc == expected && count == rows);
    assert(buf.truncated == (rc == SQLITE_TOOBIG));
    assert(!limit || (buf.len <= limit && buf.cap <= limit));
    return buf;
}

static void same(const byte_buf_t *a, byte_buf_t b) {
    assert(a->len == b.len && !memcmp(a->data, b.data, b.len));
    free(b.data);
}

static void observe(void *ctx, const slime_store_record_event_t *ev) {
    (void)ctx;
    (void)ev;
    assert(0 && "unexpected recorder gap");
}

int main(void) {
    v1_conn_t conn = {.recorder_cb = observe};
    assert(sqlite3_open(":memory:", &conn.raw) == SQLITE_OK);
    assert(sqlite3_exec(conn.raw, "CREATE TABLE a(n); WITH RECURSIVE t(i) AS (VALUES(1) "
        "UNION ALL SELECT i+1 FROM t WHERE i<700) INSERT INTO a SELECT i FROM t;",
        NULL, NULL, NULL) == SQLITE_OK);
    byte_buf_t cold = scan(&conn, 0, SQLITE_OK, 700);
    assert(calls > 1);
    same(&cold, scan(&conn, 0, SQLITE_OK, 700));
    assert(calls == 1);
    same(&cold, scan(&conn, cold.len, SQLITE_OK, 700));
    assert(calls == 1);
    fail_at = 1; /* An unsuccessful reservation must fall back to normal growth. */
    same(&cold, scan(&conn, 0, SQLITE_OK, 700));
    assert(calls > 2);
    fail_at = 0;
    free(scan(&conn, cold.len - 1, SQLITE_TOOBIG, 0).data);
    free(cold.data);

    char *tables[] = {"a"};
    v1_tx_t tx = {.captured_tables = {.items = tables, .count = 1}};
    byte_buf_t first = {0}, second = {0};
    calls = 0;
    capture_tx_commit_snapshot(&conn, &tx, &first);
    assert(calls > 1 && first.len > 6000);
    calls = 0;
    capture_tx_commit_snapshot(&conn, &tx, &second);
    assert(calls == 1);
    same(&first, second);
    free(first.data);

    /* Shrink after a warm scan. The old size exceeds today's entire budget. */
    assert(sqlite3_exec(conn.raw, "DELETE FROM a;", NULL, NULL, NULL) == SQLITE_OK);
    byte_buf_t small = scan(&conn, 64, SQLITE_OK, 0);
    assert(small.len == 59);
    free(small.data);
    byte_buf_t bounded = {0};
    reserve_snapshot(&bounded, SIZE_MAX);
    assert(!bounded.len && bounded.cap == 16384 && !bounded.truncated);
    free(bounded.data);
    release_record_queries(&conn);
    assert(sqlite3_close(conn.raw) == SQLITE_OK);
    puts("Verified fresh SQLite snapshot bytes, growth, fallback and limits.");
    return 0;
}
