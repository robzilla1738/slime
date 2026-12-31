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
    int rc = serialize_table_slmp(conn, "a", NULL, "CREATE TABLE a(n)", 17, 1, 0, &buf, &count);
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
    /* Retain the cleared allocation, never its rows. Require a fresh
     * scan even when a competing edit preserves the row count. */
    byte_buf_t reusable = scan(&conn, 0, SQLITE_OK, 700);
    size_t bytes = reusable.len;
    release_snapshot(&conn, &reusable);
    assert(!reusable.data && conn.queries.scratch.cap >= bytes);
    for (size_t i = 0; i < bytes; ++i) assert(!conn.queries.scratch.data[i]);
    for (unsigned i = 0; i < 64; ++i) {
        reusable = scan(&conn, 0, SQLITE_OK, 700);
        assert(!calls && reusable.len == cold.len);
        assert(!memcmp(reusable.data, cold.data, cold.len));
        release_snapshot(&conn, &reusable);
    }
    assert(sqlite3_exec(conn.raw, "UPDATE a SET n=10 WHERE n=5;", NULL, NULL, NULL) == SQLITE_OK);
    reusable = scan(&conn, 0, SQLITE_OK, 700);
    assert(!calls && reusable.len == cold.len && memcmp(reusable.data, cold.data, cold.len));
    release_snapshot(&conn, &reusable);
    /* Revalidate a smaller byte budget before using previously large storage. */
    free(scan(&conn, cold.len - 1, SQLITE_TOOBIG, 0).data);
    assert(!conn.queries.scratch.data);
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
    assert(first.len == second.len && !memcmp(first.data, second.data, first.len));
    release_snapshot(&conn, &second);
    calls = 0;
    capture_tx_commit_snapshot(&conn, &tx, &second);
    assert(!calls);
    same(&first, second);
    free(first.data);

    /* Shrink after a warm scan. The old size exceeds today's entire budget. */
    assert(sqlite3_exec(conn.raw, "DELETE FROM a;", NULL, NULL, NULL) == SQLITE_OK);
    byte_buf_t small = scan(&conn, 64, SQLITE_OK, 0);
    assert(small.len == 59);
    free(small.data);
    byte_buf_t bounded = {0};
    reserve_snapshot(&conn, &bounded, SIZE_MAX);
    assert(!bounded.len && bounded.cap == 16384 && !bounded.truncated);
    release_snapshot(&conn, &bounded);
    reserve_snapshot(&conn, &bounded, 0);
    assert(bounded.cap == RECORD_HINT_MAX);
    assert(buf_reserve(&bounded, RECORD_HINT_MAX + 1));
    release_snapshot(&conn, &bounded);
    assert(!conn.queries.scratch.data);
    reserve_snapshot(&conn, &bounded, 0);
    assert(buf_push(&bounded, "x", 1));
    fail_at = calls + 1;
    assert(!buf_reserve(&bounded, 1024) && !bounded.truncated);
    assert(bounded.len == 1 && bounded.data[0] == 'x');
    fail_at = 0;
    release_snapshot(&conn, &bounded);
    assert(conn.queries.scratch.cap == 128);
    release_record_queries(&conn);
    assert(!conn.queries.scratch.data);
    assert(sqlite3_close(conn.raw) == SQLITE_OK);
    puts("Verified fresh SQLite snapshot bytes, growth, fallback and limits.");
    return 0;
}
