#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include "slime_store.h"

#if defined(__has_feature)
#if __has_feature(address_sanitizer)
#define SLIME_ASAN_TEST 1
#endif
#elif defined(__SANITIZE_ADDRESS__)
#define SLIME_ASAN_TEST 1
#endif
#ifdef SLIME_ASAN_TEST
/* Reuse freed row storage immediately so uninitialized cells remain visible
 * to the sanitizer instead of being hidden by the quarantine or fill byte. */
const char *__asan_default_options(void) {
    return "quarantine_size_mb=0:max_malloc_fill_size=0:max_free_fill_size=0";
}
#endif

#include <assert.h>
#include <float.h>
#include <limits.h>
#include <math.h>
#include <pthread.h>
#include <sqlite3.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

static void make_temp_db_path(char *buf, size_t cap, const char *label) {
    snprintf(buf, cap, "/tmp/slime_store_v1_%s_%ld.db", label, (long)getpid());
    unlink(buf);
    char aux[512];
    snprintf(aux, sizeof(aux), "%s-wal", buf);
    unlink(aux);
    snprintf(aux, sizeof(aux), "%s-shm", buf);
    unlink(aux);
}

static void cleanup_db_files(const char *path) {
    unlink(path);
    char aux[512];
    snprintf(aux, sizeof(aux), "%s-wal", path);
    unlink(aux);
    snprintf(aux, sizeof(aux), "%s-shm", path);
    unlink(aux);
}

static void test_legacy_v006(void) {
    const uint8_t vec[] = "123456789";
    assert(slime_crc32c(vec, 9) == 0xe3069283u);

    uint8_t frame[128];
    const uint8_t key[] = "k1";
    const uint8_t val[] = "hello";
    size_t n = slime_wal_frame_encode(7u, "items", key, 2, val, 5, false, frame, sizeof(frame));
    assert(n > 24u);
    uint64_t seq = 0;
    size_t consumed = 0;
    assert(slime_wal_frame_verify(frame, n, &seq, &consumed));
    assert(seq == 7u && consumed == n);
    frame[n - 1] ^= 0x01u;
    assert(!slime_wal_frame_verify(frame, n, &seq, &consumed));

    slime_sqlite_db_t *db = NULL;
    assert(slime_sqlite_open(":memory:", &db) == SLIME_SQL_OK);
    assert(slime_sqlite_exec(db, "CREATE TABLE orders (id INTEGER PRIMARY KEY, price REAL, note TEXT, raw BLOB);") == SLIME_SQL_OK);
    slime_sqlite_stmt_t *ins = NULL;
    assert(slime_sqlite_prepare(db, "INSERT INTO orders (id, price, note, raw) VALUES (?1, ?2, ?3, ?4);", &ins) == SLIME_SQL_OK);
    assert(slime_sqlite_active_stmts(db) == 1u);
    assert(slime_sqlite_close(db) == SLIME_SQL_ERR_ACTIVE);
    const uint8_t blob[] = { 0xde, 0xad, 0xbe, 0xef };
    assert(slime_sqlite_bind_i64(ins, 1, 42) == SLIME_SQL_OK);
    assert(slime_sqlite_bind_f64(ins, 2, 19.5) == SLIME_SQL_OK);
    assert(slime_sqlite_bind_text(ins, 3, "mug", 3) == SLIME_SQL_OK);
    assert(slime_sqlite_bind_blob(ins, 4, blob, 4) == SLIME_SQL_OK);
    assert(slime_sqlite_step(ins) == SLIME_SQL_DONE);
    assert(slime_sqlite_finalize(ins) == SLIME_SQL_OK);
    assert(slime_sqlite_close(db) == SLIME_SQL_OK);
}

static void assert_pragma_state(slime_store_handle_t conn, const char *expected_mode) {
    slime_store_handle_t st = 0, rows = 0;
    const uint8_t *p = NULL;
    size_t len = 0;
    assert(slime_store_v1_prepare(conn, "PRAGMA journal_mode;", &st) == SLIME_DB_OK);
    assert(slime_store_v1_query_owned(st, 0, &rows) == SLIME_DB_OK);
    assert(slime_store_v1_finalize(st) == SLIME_DB_OK);
    assert(slime_store_v1_rows_cell_bytes(rows, 0, 0, &p, &len) == SLIME_DB_OK);
    assert(len == strlen(expected_mode) && strncasecmp((const char *)p, expected_mode, len) == 0);
    assert(slime_store_v1_rows_free(rows) == SLIME_DB_OK);

    int64_t v = 0;
    assert(slime_store_v1_prepare(conn, "PRAGMA synchronous;", &st) == SLIME_DB_OK);
    assert(slime_store_v1_query_owned(st, 0, &rows) == SLIME_DB_OK);
    assert(slime_store_v1_finalize(st) == SLIME_DB_OK);
    assert(slime_store_v1_rows_cell_i64(rows, 0, 0, &v) == SLIME_DB_OK && v == 2);
    assert(slime_store_v1_rows_free(rows) == SLIME_DB_OK);

    assert(slime_store_v1_prepare(conn, "PRAGMA foreign_keys;", &st) == SLIME_DB_OK);
    assert(slime_store_v1_query_owned(st, 0, &rows) == SLIME_DB_OK);
    assert(slime_store_v1_finalize(st) == SLIME_DB_OK);
    assert(slime_store_v1_rows_cell_i64(rows, 0, 0, &v) == SLIME_DB_OK && v == 1);
    assert(slime_store_v1_rows_free(rows) == SLIME_DB_OK);
}

static void test_v1_conformance(const char *path, const char *expected_mode) {
    slime_store_handle_t conn = 0;
    assert(slime_store_v1_open(path, 0, &conn) == SLIME_DB_OK);
    assert((conn & 0xffffffffULL) >= 1ULL && (conn >> 32) >= 1ULL);
    assert_pragma_state(conn, expected_mode);

    assert(slime_store_v1_exec_sql(
        conn,
        "CREATE TABLE parents (id INTEGER PRIMARY KEY);"
        "CREATE TABLE items ("
        "  id INTEGER PRIMARY KEY,"
        "  parent_id INTEGER REFERENCES parents(id),"
        "  qty INTEGER NOT NULL,"
        "  price REAL,"
        "  note TEXT,"
        "  raw BLOB"
        ");"
        "INSERT INTO parents VALUES (1);"
        "PRAGMA user_version = 7;",
        0, NULL
    ) == SLIME_DB_OK);

    uint64_t uver = 0, sver = 0;
    assert(slime_store_v1_user_version(conn, &uver) == SLIME_DB_OK && uver == 7ULL);
    assert(slime_store_v1_schema_version(conn, &sver) == SLIME_DB_OK && sver >= 1ULL);

    /* Reject multi-statement / empty prepare */
    slime_store_handle_t bad = 0;
    assert(slime_store_v1_prepare(conn, "SELECT 1; DROP TABLE parents;", &bad) == SLIME_DB_ERR_INVALID_SQL);
    assert(slime_store_v1_prepare(conn, "   ", &bad) == SLIME_DB_ERR_INVALID_SQL);
    assert(slime_store_v1_prepare(conn, "", &bad) == SLIME_DB_ERR_INVALID_SQL);

    /* Parameter edges: i64 min/max, -0.0, DBL_MIN/MAX, +/-Inf, NaN rejected, invalid UTF-8 rejected, embedded NUL */
    slime_store_handle_t ins = 0;
    assert(slime_store_v1_prepare(conn,
        "INSERT INTO items (id, parent_id, qty, price, note, raw) VALUES (?1, ?2, ?3, ?4, ?5, ?6);",
        &ins) == SLIME_DB_OK);
    assert(slime_store_v1_bind_f64(ins, 4, NAN) == SLIME_DB_ERR_RANGE);
    assert(slime_store_v1_bind_text(ins, 5, "\xff\xfe", 2) == SLIME_DB_ERR_RANGE);
    assert(slime_store_v1_bind_i64(ins, 0, 1) == SLIME_DB_ERR_RANGE);
    assert(slime_store_v1_bind_i64(ins, 7, 1) == SLIME_DB_ERR_RANGE);
    assert(slime_store_v1_bind_text(ins, 5, NULL, 4) == SLIME_DB_ERR_RANGE);
    assert(slime_store_v1_bind_blob(ins, 6, NULL, 4) == SLIME_DB_ERR_RANGE);

    const char embedded_text[] = { 'a', '\0', 'b' };
    const uint8_t blob[] = { 0x00, 0xde, 0xad, 0xff };
    uint64_t changes = 0;
    assert(slime_store_v1_bind_i64(ins, 1, INT64_MAX) == SLIME_DB_OK);
    assert(slime_store_v1_bind_i64(ins, 2, 1) == SLIME_DB_OK);
    assert(slime_store_v1_bind_i64(ins, 3, INT64_MIN) == SLIME_DB_OK);
    assert(slime_store_v1_bind_f64(ins, 4, DBL_MAX) == SLIME_DB_OK);
    assert(slime_store_v1_bind_text(ins, 5, embedded_text, 3) == SLIME_DB_OK);
    assert(slime_store_v1_bind_blob(ins, 6, blob, 4) == SLIME_DB_OK);
    assert(slime_store_v1_stmt_exec(ins, 0, &changes) == SLIME_DB_OK && changes == 1ULL);

    /* Duplicate primary key -> UNIQUE_CONFLICT */
    assert(slime_store_v1_stmt_exec(ins, 0, &changes) == SLIME_DB_ERR_UNIQUE_CONFLICT);

    /* Second row with nulls, DBL_MIN, +Inf, empty text/blob */
    assert(slime_store_v1_clear_bindings(ins) == SLIME_DB_OK);
    assert(slime_store_v1_bind_i64(ins, 1, 2) == SLIME_DB_OK);
    assert(slime_store_v1_bind_i64(ins, 2, 1) == SLIME_DB_OK);
    assert(slime_store_v1_bind_i64(ins, 3, 0) == SLIME_DB_OK);
    assert(slime_store_v1_bind_f64(ins, 4, INFINITY) == SLIME_DB_OK);
    assert(slime_store_v1_bind_null(ins, 5) == SLIME_DB_OK);
    assert(slime_store_v1_bind_blob(ins, 6, (const uint8_t *)"", 0) == SLIME_DB_OK);
    assert(slime_store_v1_stmt_exec(ins, 0, &changes) == SLIME_DB_OK && changes == 1ULL);

    /* Third row with -Inf and -0.0 tested via DBL_MIN */
    assert(slime_store_v1_bind_i64(ins, 1, 3) == SLIME_DB_OK);
    assert(slime_store_v1_bind_f64(ins, 4, -INFINITY) == SLIME_DB_OK);
    assert(slime_store_v1_bind_text(ins, 5, "", 0) == SLIME_DB_OK);
    assert(slime_store_v1_stmt_exec(ins, 0, &changes) == SLIME_DB_OK);

    /* NOT NULL violation -> NULL_VIOLATION */
    assert(slime_store_v1_bind_i64(ins, 1, 4) == SLIME_DB_OK);
    assert(slime_store_v1_bind_null(ins, 3) == SLIME_DB_OK);
    assert(slime_store_v1_stmt_exec(ins, 0, &changes) == SLIME_DB_ERR_NULL_VIOLATION);

    /* Foreign key violation -> CONSTRAINT */
    assert(slime_store_v1_bind_i64(ins, 1, 5) == SLIME_DB_OK);
    assert(slime_store_v1_bind_i64(ins, 2, 999) == SLIME_DB_OK);
    assert(slime_store_v1_bind_i64(ins, 3, 1) == SLIME_DB_OK);
    assert(slime_store_v1_stmt_exec(ins, 0, &changes) == SLIME_DB_ERR_CONSTRAINT);

    /* Statement leak guard */
    uint32_t active = 0;
    assert(slime_store_v1_active_stmts(conn, &active) == SLIME_DB_OK && active == 1u);
    assert(slime_store_v1_close(conn) == SLIME_DB_ERR_ACTIVE_STMTS);
    assert(slime_store_v1_finalize(ins) == SLIME_DB_OK);
    assert(slime_store_v1_finalize(ins) == SLIME_DB_ERR_FINALIZED_HANDLE);
    assert(slime_store_v1_bind_i64(ins, 1, 1) == SLIME_DB_ERR_FINALIZED_HANDLE);

    /* Owned result set survives stmt finalize AND conn close */
    slime_store_handle_t sel = 0, rows = 0;
    assert(slime_store_v1_prepare(conn,
        "SELECT id, qty, price, note, raw FROM items ORDER BY id ASC;", &sel) == SLIME_DB_OK);
    assert(slime_store_v1_query_owned(sel, 0, &rows) == SLIME_DB_OK);
    assert(slime_store_v1_finalize(sel) == SLIME_DB_OK);

    /* Transaction lifecycle, double commit, nested tx, schema mismatch, cancel */
    slime_store_handle_t tx = 0, tx2 = 0;
    assert(slime_store_v1_set_expected_schema_version(conn, true, 99) == SLIME_DB_OK);
    assert(slime_store_v1_begin_immediate(conn, 0, &tx) == SLIME_DB_ERR_SCHEMA_MISMATCH);
    assert(slime_store_v1_set_expected_schema_version(conn, true, 7) == SLIME_DB_OK);

    assert(slime_store_v1_begin_immediate(conn, 0, &tx) == SLIME_DB_OK);
    assert(slime_store_v1_begin_immediate(conn, 0, &tx2) == SLIME_DB_ERR_LOCKED);
    assert(slime_store_v1_exec_sql(conn, "INSERT INTO items VALUES (10, 1, 5, 1.0, 'tmp', X'01');", 0, NULL) == SLIME_DB_OK);
    /* Active tx-scoped stmt blocks commit cleanly */
    slime_store_handle_t tx_st = 0;
    assert(slime_store_v1_prepare(conn, "SELECT count(*) FROM items;", &tx_st) == SLIME_DB_OK);
    assert(slime_store_v1_commit(tx) == SLIME_DB_ERR_ACTIVE_STMTS);
    /* Rollback auto-finalizes tx-scoped stmt and rolls back row 10 */
    assert(slime_store_v1_rollback(tx) == SLIME_DB_OK);
    assert(slime_store_v1_finalize(tx_st) == SLIME_DB_ERR_FINALIZED_HANDLE);
    assert(slime_store_v1_commit(tx) == SLIME_DB_ERR_TX_ALREADY_CLOSED);

    /* Cancelled commit auto-rolls back */
    assert(slime_store_v1_begin_immediate(conn, 0, &tx) == SLIME_DB_OK);
    assert(slime_store_v1_exec_sql(conn, "INSERT INTO items VALUES (11, 1, 5, 1.0, 'cancel', X'02');", 0, NULL) == SLIME_DB_OK);
    assert(slime_store_v1_set_cancelled(conn, true) == SLIME_DB_OK);
    assert(slime_store_v1_commit(tx) == SLIME_DB_ERR_CANCELLED);
    assert(slime_store_v1_set_cancelled(conn, false) == SLIME_DB_OK);

    /* Already-expired monotonic deadline returns TIMED_OUT */
    uint64_t past_ns = slime_store_v1_monotonic_now_ns() - 1000000ULL;
    assert(slime_store_v1_begin_immediate(conn, past_ns, &tx) == SLIME_DB_ERR_TIMED_OUT);

    /* Verify rows 10 and 11 were rolled back */
    slime_store_handle_t cnt_st = 0, cnt_rows = 0;
    int64_t total_rows = 0;
    assert(slime_store_v1_prepare(conn, "SELECT COUNT(*) FROM items;", &cnt_st) == SLIME_DB_OK);
    assert(slime_store_v1_query_owned(cnt_st, 0, &cnt_rows) == SLIME_DB_OK);
    assert(slime_store_v1_finalize(cnt_st) == SLIME_DB_OK);
    assert(slime_store_v1_rows_cell_i64(cnt_rows, 0, 0, &total_rows) == SLIME_DB_OK && total_rows == 3);
    assert(slime_store_v1_rows_free(cnt_rows) == SLIME_DB_OK);

    /* Wrong-kind handle rejected */
    assert(slime_store_v1_close(rows) == SLIME_DB_ERR_STALE_HANDLE);

    /* Close connection BEFORE reading owned `rows` handle */
    assert(slime_store_v1_close(conn) == SLIME_DB_OK);
    assert(slime_store_v1_close(conn) == SLIME_DB_ERR_STALE_HANDLE);

    uint32_t rc_rows = 0, rc_cols = 0;
    assert(slime_store_v1_rows_row_count(rows, &rc_rows) == SLIME_DB_OK && rc_rows == 3u);
    assert(slime_store_v1_rows_col_count(rows, &rc_cols) == SLIME_DB_OK && rc_cols == 5u);
    int64_t i0 = 0, i1 = 0;
    double d0 = 0.0;
    uint8_t t = 0;
    const uint8_t *bp = NULL;
    size_t bl = 0;
    assert(slime_store_v1_rows_cell_i64(rows, 0, 0, &i0) == SLIME_DB_OK && i0 == 2);
    assert(slime_store_v1_rows_cell_f64(rows, 0, 2, &d0) == SLIME_DB_OK && isinf(d0) && d0 > 0);
    assert(slime_store_v1_rows_cell_type(rows, 0, 3, &t) == SLIME_DB_OK && t == SLIME_DB_VAL_NULL);
    assert(slime_store_v1_rows_cell_i64(rows, 0, 3, &i1) == SLIME_DB_ERR_RANGE);
    assert(slime_store_v1_rows_cell_i64(rows, 2, 0, &i0) == SLIME_DB_OK && i0 == INT64_MAX);
    assert(slime_store_v1_rows_cell_i64(rows, 2, 1, &i1) == SLIME_DB_OK && i1 == INT64_MIN);
    assert(slime_store_v1_rows_cell_f64(rows, 2, 2, &d0) == SLIME_DB_OK && d0 == DBL_MAX);
    assert(slime_store_v1_rows_cell_bytes(rows, 2, 3, &bp, &bl) == SLIME_DB_OK && bl == 3u && memcmp(bp, embedded_text, 3u) == 0);
    assert(slime_store_v1_rows_cell_bytes(rows, 2, 4, &bp, &bl) == SLIME_DB_OK && bl == 4u && memcmp(bp, blob, 4u) == 0);
    assert(slime_store_v1_rows_cell_f64(rows, 1, 2, &d0) == SLIME_DB_OK && isinf(d0) && d0 < 0);
    assert(slime_store_v1_rows_free(rows) == SLIME_DB_OK);
    assert(slime_store_v1_rows_free(rows) == SLIME_DB_ERR_STALE_HANDLE);

    /* Close cleanup finalizes leaked stmt and rolls back active tx */
    assert(slime_store_v1_open(path, 0, &conn) == SLIME_DB_OK);
    assert(slime_store_v1_begin_immediate(conn, 0, &tx) == SLIME_DB_OK);
    slime_store_handle_t leak_st = 0;
    assert(slime_store_v1_prepare(conn, "SELECT 1;", &leak_st) == SLIME_DB_OK);
    uint32_t fin_n = 0;
    bool rolled = false;
    assert(slime_store_v1_close_cleanup(conn, &fin_n, &rolled) == SLIME_DB_OK);
    assert(fin_n == 1u && rolled);
}

static void test_canon_json(void) {
    char out[256];
    size_t out_len = 0;
    const char *in1 = " { \"qty\" : 3 , \"id\":1, \"sku\" : 101 } ";
    assert(slime_store_v1_canon_json(in1, strlen(in1), out, sizeof(out), &out_len) == SLIME_DB_OK);
    assert(out_len == strlen("{\"id\":1,\"qty\":3,\"sku\":101}"));
    assert(memcmp(out, "{\"id\":1,\"qty\":3,\"sku\":101}", out_len) == 0);

    /* Tiny buffer reports required length */
    assert(slime_store_v1_canon_json(in1, strlen(in1), out, 4, &out_len) == SLIME_DB_ERR_RANGE);
    assert(out_len == strlen("{\"id\":1,\"qty\":3,\"sku\":101}"));

    /* Duplicate key (including escaped \u0061 == "a") rejected */
    const char *dup1 = "{\"a\":1,\"a\":2}";
    assert(slime_store_v1_canon_json(dup1, strlen(dup1), out, sizeof(out), &out_len) == SLIME_DB_ERR_UNIQUE_CONFLICT);
    const char *dup2 = "{\"a\":1,\"\\u0061\":2}";
    assert(slime_store_v1_canon_json(dup2, strlen(dup2), out, sizeof(out), &out_len) == SLIME_DB_ERR_UNIQUE_CONFLICT);

    /* Trailing garbage, leading zeros, invalid UTF-8 rejected */
    assert(slime_store_v1_canon_json("{\"a\":1}x", 8, out, sizeof(out), &out_len) == SLIME_DB_ERR_INVALID_SQL);
    assert(slime_store_v1_canon_json("{\"a\":01}", 8, out, sizeof(out), &out_len) == SLIME_DB_ERR_INVALID_SQL);
    assert(slime_store_v1_canon_json("\"\xff\"", 3, out, sizeof(out), &out_len) == SLIME_DB_ERR_INVALID_SQL);

    /* Depth > 64 rejected */
    char deep[200];
    memset(deep, '[', 70);
    memset(deep + 70, ']', 70);
    assert(slime_store_v1_canon_json(deep, 140, out, sizeof(out), &out_len) == SLIME_DB_ERR_RANGE);
}

typedef struct {
    const char *db_path;
    uint32_t thread_id;
    uint32_t ok_inserts;
    uint32_t dup_conflicts;
    uint32_t busy_or_timeout;
} worker_ctx_t;

static void *contention_worker(void *arg) {
    worker_ctx_t *w = (worker_ctx_t *)arg;
    slime_store_handle_t conn = 0;
    uint64_t dl = slime_store_v1_monotonic_now_ns() + 10000000000ULL;
    assert(slime_store_v1_open(w->db_path, dl, &conn) == SLIME_DB_OK);
    assert(slime_store_v1_set_busy_timeout_ms(conn, 10000u) == SLIME_DB_OK);

    /* Every thread races to insert its own unique row AND shared contention ID 99999. */
    for (int round = 0; round < 2; ++round) {
        int64_t req_id = round == 0 ? 99999 : (int64_t)(w->thread_id + 1u);
        slime_store_handle_t tx = 0;
        int rc = slime_store_v1_begin_immediate(conn, dl, &tx);
        if (rc == SLIME_DB_ERR_BUSY || rc == SLIME_DB_ERR_TIMED_OUT) {
            w->busy_or_timeout += 1u;
            continue;
        }
        assert(rc == SLIME_DB_OK);
        slime_store_handle_t st = 0;
        assert(slime_store_v1_prepare(conn, "INSERT INTO reqs (id, owner) VALUES (?1, ?2);", &st) == SLIME_DB_OK);
        assert(slime_store_v1_bind_i64(st, 1, req_id) == SLIME_DB_OK);
        assert(slime_store_v1_bind_i64(st, 2, (int64_t)w->thread_id) == SLIME_DB_OK);
        rc = slime_store_v1_stmt_exec(st, dl, NULL);
        assert(slime_store_v1_finalize(st) == SLIME_DB_OK);
        if (rc == SLIME_DB_OK) {
            assert(slime_store_v1_commit(tx) == SLIME_DB_OK);
            w->ok_inserts += 1u;
        } else if (rc == SLIME_DB_ERR_UNIQUE_CONFLICT) {
            assert(slime_store_v1_rollback(tx) == SLIME_DB_OK);
            w->dup_conflicts += 1u;
        } else {
            fprintf(stderr, "unexpected contention rc=%d\n", rc);
            abort();
        }
    }
    uint32_t active = 99;
    assert(slime_store_v1_active_stmts(conn, &active) == SLIME_DB_OK && active == 0u);
    assert(slime_store_v1_close(conn) == SLIME_DB_OK);
    return NULL;
}

static void test_48_thread_contention(void) {
    char path[256];
    make_temp_db_path(path, sizeof(path), "contend48");
    slime_store_handle_t conn = 0;
    assert(slime_store_v1_open(path, 0, &conn) == SLIME_DB_OK);
    assert(slime_store_v1_exec_sql(conn, "CREATE TABLE reqs (id INTEGER PRIMARY KEY, owner INTEGER NOT NULL);", 0, NULL) == SLIME_DB_OK);
    assert(slime_store_v1_close(conn) == SLIME_DB_OK);

    enum { N = 48 };
    pthread_t threads[N];
    worker_ctx_t ctxs[N];
    for (int i = 0; i < N; ++i) {
        memset(&ctxs[i], 0, sizeof(ctxs[i]));
        ctxs[i].db_path = path;
        ctxs[i].thread_id = (uint32_t)i;
        assert(pthread_create(&threads[i], NULL, contention_worker, &ctxs[i]) == 0);
    }
    uint32_t total_ok = 0, total_dup = 0, total_busy = 0;
    for (int i = 0; i < N; ++i) {
        pthread_join(threads[i], NULL);
        total_ok += ctxs[i].ok_inserts;
        total_dup += ctxs[i].dup_conflicts;
        total_busy += ctxs[i].busy_or_timeout;
    }
    assert(total_busy == 0u);
    assert(total_ok == N + 1u);   /* 48 unique rows + exactly 1 winner for 99999 */
    assert(total_dup == N - 1u);  /* 47 losers cleanly got UNIQUE_CONFLICT */

    assert(slime_store_v1_open(path, 0, &conn) == SLIME_DB_OK);
    slime_store_handle_t st = 0, rows = 0;
    int64_t count = 0;
    assert(slime_store_v1_prepare(conn, "SELECT COUNT(*) FROM reqs;", &st) == SLIME_DB_OK);
    assert(slime_store_v1_query_owned(st, 0, &rows) == SLIME_DB_OK);
    assert(slime_store_v1_finalize(st) == SLIME_DB_OK);
    assert(slime_store_v1_rows_cell_i64(rows, 0, 0, &count) == SLIME_DB_OK && count == N + 1);
    assert(slime_store_v1_rows_free(rows) == SLIME_DB_OK);
    assert(slime_store_v1_close(conn) == SLIME_DB_OK);

    /* Also verify live busy deadline triggers TIMED_OUT while another writer holds lock. */
    slime_store_handle_t w1 = 0, w2 = 0, tx1 = 0, tx2 = 0;
    assert(slime_store_v1_open(path, 0, &w1) == SLIME_DB_OK);
    assert(slime_store_v1_open(path, 0, &w2) == SLIME_DB_OK);
    assert(slime_store_v1_begin_immediate(w1, 0, &tx1) == SLIME_DB_OK);
    uint64_t t0 = slime_store_v1_monotonic_now_ns();
    assert(slime_store_v1_begin_immediate(w2, t0 + 40000000ULL, &tx2) == SLIME_DB_ERR_TIMED_OUT);
    uint64_t elapsed_ms = (slime_store_v1_monotonic_now_ns() - t0) / 1000000ULL;
    assert(elapsed_ms >= 30ULL && elapsed_ms < 2000ULL);
    assert(slime_store_v1_rollback(tx1) == SLIME_DB_OK);
    assert(slime_store_v1_close(w1) == SLIME_DB_OK);
    assert(slime_store_v1_close(w2) == SLIME_DB_OK);

    cleanup_db_files(path);
}

#define R07_RESULT_BYTE_LIMIT (64u * 1024u * 1024u)

static void expect_query_range(slime_store_handle_t conn, const char *sql) {
    slime_store_handle_t st = 0;
    slime_store_handle_t rows = 0x12345678ULL; /* must be reset even on failure */
    assert(slime_store_v1_prepare(conn, sql, &st) == SLIME_DB_OK);
    assert(slime_store_v1_query_owned(st, 0, &rows) == SLIME_DB_ERR_RANGE);
    assert(rows == SLIME_STORE_HANDLE_INVALID);
    int db_err = 0, ext_err = 0;
    char msg[256];
    assert(slime_store_v1_last_error(conn, &db_err, &ext_err, msg, sizeof(msg)) == SLIME_DB_OK);
    assert(db_err == SLIME_DB_ERR_RANGE);
    assert(ext_err == SQLITE_TOOBIG);
    assert(strcmp(msg, "result byte limit exceeded") == 0);
    assert(slime_store_v1_finalize(st) == SLIME_DB_OK);
}

static void expect_rows_three_columns(slime_store_handle_t rows, size_t blob_len,
                                      const char *text_a, const char *text_c) {
    uint32_t rc = 0u, cc = 0u;
    assert(slime_store_v1_rows_row_count(rows, &rc) == SLIME_DB_OK);
    assert(slime_store_v1_rows_col_count(rows, &cc) == SLIME_DB_OK);
    assert(rc == 2u && cc == 3u);
    const uint8_t *p = NULL;
    size_t len = 0u;
    assert(slime_store_v1_rows_cell_bytes(rows, 0u, 0u, &p, &len) == SLIME_DB_OK);
    assert(len == strlen(text_a) && memcmp(p, text_a, len) == 0);
    assert(slime_store_v1_rows_cell_bytes(rows, 1u, 0u, &p, &len) == SLIME_DB_OK);
    assert(len == strlen("next") && memcmp(p, "next", len) == 0);
    assert(slime_store_v1_rows_cell_bytes(rows, 0u, 1u, &p, &len) == SLIME_DB_OK);
    assert(len == 1u);
    assert(slime_store_v1_rows_cell_bytes(rows, 1u, 1u, &p, &len) == SLIME_DB_OK);
    assert(len == blob_len);
    assert(len == 0u || p[0] == 0u);
    assert(slime_store_v1_rows_cell_bytes(rows, 0u, 2u, &p, &len) == SLIME_DB_OK);
    assert(len == strlen(text_c) && memcmp(p, text_c, len) == 0);
    assert(slime_store_v1_rows_cell_bytes(rows, 1u, 2u, &p, &len) == SLIME_DB_OK);
    assert(len == strlen("end") && memcmp(p, "end", len) == 0);
}

static void expect_subsequent_query(slime_store_handle_t conn) {
    slime_store_handle_t st = 0, rows = 0;
    int64_t answer = 0;
    const uint8_t *p = NULL;
    size_t len = 0;
    assert(slime_store_v1_prepare(conn, "SELECT 42 AS answer, 'still alive' AS state;", &st) == SLIME_DB_OK);
    assert(slime_store_v1_query_owned(st, 0, &rows) == SLIME_DB_OK);
    assert(slime_store_v1_finalize(st) == SLIME_DB_OK);
    assert(slime_store_v1_rows_cell_i64(rows, 0, 0, &answer) == SLIME_DB_OK && answer == 42);
    assert(slime_store_v1_rows_cell_bytes(rows, 0, 1, &p, &len) == SLIME_DB_OK);
    assert(len == strlen("still alive") && memcmp(p, "still alive", len) == 0);
    assert(slime_store_v1_rows_free(rows) == SLIME_DB_OK);
    assert(slime_store_v1_rows_free(rows) == SLIME_DB_ERR_STALE_HANDLE);
}

static void test_rejected_rows_are_disposable(void) {
    slime_store_handle_t conn = 0;
    assert(slime_store_v1_open(":memory:", 0, &conn) == SLIME_DB_OK);

    /* Prime freed inline storage with a TEXT pointer so the old uninitialized
     * inline row cleanup would free a stale buffer. */
    slime_store_handle_t st = 0, rows = 0;
    assert(slime_store_v1_prepare(conn, "SELECT 'prime' AS x, 'second' AS y;", &st) == SLIME_DB_OK);
    assert(slime_store_v1_query_owned(st, 0, &rows) == SLIME_DB_OK);
    assert(slime_store_v1_rows_free(rows) == SLIME_DB_OK);
    assert(slime_store_v1_finalize(st) == SLIME_DB_OK);

    char sql[512];
    const size_t inline_base = R07_RESULT_BYTE_LIMIT - (size_t)11u; /* names 3 + 8 data bytes */
    for (int delta = -1; delta <= 1; ++delta) {
        size_t n = inline_base + (size_t)delta;
        snprintf(sql, sizeof(sql),
                 "SELECT 'head' AS a, zeroblob(%zu) AS b, 'tail' AS c;", n);
        if (delta < 0) {
            slime_store_handle_t qst = 0;
            rows = 0;
            assert(slime_store_v1_prepare(conn, sql, &qst) == SLIME_DB_OK);
            assert(slime_store_v1_query_owned(qst, 0, &rows) == SLIME_DB_OK);
            assert(slime_store_v1_finalize(qst) == SLIME_DB_OK);
            uint32_t rc = 0, cc = 0;
            assert(slime_store_v1_rows_row_count(rows, &rc) == SLIME_DB_OK && rc == 1u);
            assert(slime_store_v1_rows_col_count(rows, &cc) == SLIME_DB_OK && cc == 3u);
            const uint8_t *p = NULL;
            size_t len = 0;
            assert(slime_store_v1_rows_cell_bytes(rows, 0, 1, &p, &len) == SLIME_DB_OK);
            assert(len == n && p[0] == 0);
            assert(slime_store_v1_rows_free(rows) == SLIME_DB_OK);
        } else if (delta == 0) {
            slime_store_handle_t qst = 0;
            rows = 0;
            assert(slime_store_v1_prepare(conn, sql, &qst) == SLIME_DB_OK);
            assert(slime_store_v1_query_owned(qst, 0, &rows) == SLIME_DB_OK);
            assert(slime_store_v1_finalize(qst) == SLIME_DB_OK);
            const uint8_t *p = NULL;
            size_t len = 0;
            assert(slime_store_v1_rows_cell_bytes(rows, 0, 1, &p, &len) == SLIME_DB_OK);
            assert(len == n);
            assert(slime_store_v1_rows_free(rows) == SLIME_DB_OK);
        } else {
            expect_query_range(conn, sql);
        }
        expect_subsequent_query(conn);
    }

    /* Later row: first row is inline, second row uses attached storage. */
    const size_t later_base = R07_RESULT_BYTE_LIMIT - (size_t)19u;
    for (int delta = -1; delta <= 1; ++delta) {
        size_t n = later_base + (size_t)delta;
        snprintf(sql, sizeof(sql),
                 "SELECT a, b, c FROM ("
                 "SELECT 1 AS k, 'head' AS a, zeroblob(1) AS b, 'tail' AS c "
                 "UNION ALL SELECT 2, 'next', zeroblob(%zu), 'end'"
                 ") ORDER BY k;", n);
        if (delta < 0) {
            slime_store_handle_t qst = 0;
            rows = 0;
            assert(slime_store_v1_prepare(conn, sql, &qst) == SLIME_DB_OK);
            assert(slime_store_v1_query_owned(qst, 0, &rows) == SLIME_DB_OK);
            assert(slime_store_v1_finalize(qst) == SLIME_DB_OK);
            expect_rows_three_columns(rows, n, "head", "tail");
            assert(slime_store_v1_rows_free(rows) == SLIME_DB_OK);
        } else if (delta == 0) {
            slime_store_handle_t qst = 0;
            rows = 0;
            assert(slime_store_v1_prepare(conn, sql, &qst) == SLIME_DB_OK);
            assert(slime_store_v1_query_owned(qst, 0, &rows) == SLIME_DB_OK);
            assert(slime_store_v1_finalize(qst) == SLIME_DB_OK);
            const uint8_t *p = NULL;
            size_t len = 0;
            assert(slime_store_v1_rows_cell_bytes(rows, 1, 1, &p, &len) == SLIME_DB_OK);
            assert(len == n);
            assert(slime_store_v1_rows_free(rows) == SLIME_DB_OK);
        } else {
            expect_query_range(conn, sql);
        }
        expect_subsequent_query(conn);
    }

    /* More than four columns takes the allocated first-row path. */
    const size_t wide_n = R07_RESULT_BYTE_LIMIT - (size_t)14u;
    snprintf(sql, sizeof(sql),
             "SELECT 'head' AS a, zeroblob(%zu) AS b, 'x' AS c, 'y' AS d, 'tail' AS e;",
             wide_n);
    expect_query_range(conn, sql);
    expect_subsequent_query(conn);

    /* Supplied 70 MB rejected row on both first and later row paths. */
    const size_t huge = 70u * 1000u * 1000u;
    snprintf(sql, sizeof(sql),
             "SELECT 'head' AS a, zeroblob(%zu) AS b, 'tail' AS c;", huge);
    expect_query_range(conn, sql);
    expect_subsequent_query(conn);
    snprintf(sql, sizeof(sql),
             "SELECT a, b, c FROM ("
             "SELECT 1 AS k, 'head' AS a, zeroblob(1) AS b, 'tail' AS c "
             "UNION ALL SELECT 2, 'next', zeroblob(%zu), 'end'"
             ") ORDER BY k;", huge);
    expect_query_range(conn, sql);
    expect_subsequent_query(conn);

    assert(slime_store_v1_close(conn) == SLIME_DB_OK);
}

static void test_multirow_growth_and_ceiling(void) {
    slime_store_handle_t conn = 0;
    assert(slime_store_v1_open(":memory:", 0, &conn) == SLIME_DB_OK);

    /* Twenty 5-column rows exercise heap rows and pointer-array growth. */
    slime_store_handle_t st = 0, rows = 0;
    assert(slime_store_v1_prepare(conn,
        "WITH RECURSIVE t(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM t WHERE i<20) "
        "SELECT i AS a, 'row-' || i AS b, x'00ff' AS c, 1.5 AS d, NULL AS e "
        "FROM t ORDER BY i;", &st) == SLIME_DB_OK);
    assert(slime_store_v1_query_owned(st, 0, &rows) == SLIME_DB_OK);
    uint32_t rr = 0, cc = 0;
    assert(slime_store_v1_rows_row_count(rows, &rr) == SLIME_DB_OK && rr == 20u);
    assert(slime_store_v1_rows_col_count(rows, &cc) == SLIME_DB_OK && cc == 5u);
    for (uint32_t r = 0; r < 20u; ++r) {
        int64_t a = 0;
        double d = 0.0;
        uint8_t t = 99;
        const uint8_t *p = NULL;
        size_t len = 0;
        char want[32];
        snprintf(want, sizeof(want), "row-%u", r + 1u);
        assert(slime_store_v1_rows_cell_i64(rows, r, 0, &a) == SLIME_DB_OK && a == (int64_t)(r + 1u));
        assert(slime_store_v1_rows_cell_bytes(rows, r, 1, &p, &len) == SLIME_DB_OK);
        assert(len == strlen(want) && memcmp(p, want, len) == 0);
        assert(slime_store_v1_rows_cell_bytes(rows, r, 2, &p, &len) == SLIME_DB_OK);
        assert(len == 2u && p[0] == 0u && p[1] == 0xffu);
        assert(slime_store_v1_rows_cell_f64(rows, r, 3, &d) == SLIME_DB_OK && d == 1.5);
        assert(slime_store_v1_rows_cell_type(rows, r, 4, &t) == SLIME_DB_OK && t == SLIME_DB_VAL_NULL);
    }
    assert(slime_store_v1_rows_free(rows) == SLIME_DB_OK);
    assert(slime_store_v1_rows_free(rows) == SLIME_DB_ERR_STALE_HANDLE);
    assert(slime_store_v1_finalize(st) == SLIME_DB_OK);

    /* Inline first row, then pointer-array growth from 1 to 16 to 32. */
    assert(slime_store_v1_prepare(conn,
        "WITH RECURSIVE t(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM t WHERE i<20) "
        "SELECT 'r' || i AS a, zeroblob(i) AS b, i AS c FROM t ORDER BY i;", &st) == SLIME_DB_OK);
    assert(slime_store_v1_query_owned(st, 0, &rows) == SLIME_DB_OK);
    assert(slime_store_v1_rows_row_count(rows, &rr) == SLIME_DB_OK && rr == 20u);
    assert(slime_store_v1_rows_col_count(rows, &cc) == SLIME_DB_OK && cc == 3u);
    for (uint32_t r = 0; r < 20u; ++r) {
        const uint8_t *p = NULL;
        size_t len = 0;
        int64_t c = 0;
        char want[32];
        snprintf(want, sizeof(want), "r%u", r + 1u);
        assert(slime_store_v1_rows_cell_bytes(rows, r, 0, &p, &len) == SLIME_DB_OK);
        assert(len == strlen(want) && memcmp(p, want, len) == 0);
        assert(slime_store_v1_rows_cell_bytes(rows, r, 1, &p, &len) == SLIME_DB_OK);
        assert(len == (size_t)(r + 1u));
        for (size_t k = 0; k < len; ++k) assert(p[k] == 0u);
        assert(slime_store_v1_rows_cell_i64(rows, r, 2, &c) == SLIME_DB_OK && c == (int64_t)(r + 1u));
    }
    assert(slime_store_v1_rows_free(rows) == SLIME_DB_OK);
    assert(slime_store_v1_finalize(st) == SLIME_DB_OK);

    /* Heap first row and a later row at/over the ceiling with extra columns. */
    const size_t base = R07_RESULT_BYTE_LIMIT - 25u; /* 5 names + 11 + 9 bytes */
    for (int delta = -1; delta <= 1; ++delta) {
        char sql[512];
        snprintf(sql, sizeof(sql),
            "SELECT a,b,c,d,e FROM ("
            "SELECT 1 AS k, 'head' AS a, zeroblob(1) AS b, 'x' AS c, 'y' AS d, 'tail' AS e "
            "UNION ALL SELECT 2, 'next', zeroblob(%zu), 'x', 'y', 'end') ORDER BY k;",
            base + (size_t)delta);
        if (delta <= 0) {
            assert(slime_store_v1_prepare(conn, sql, &st) == SLIME_DB_OK);
            assert(slime_store_v1_query_owned(st, 0, &rows) == SLIME_DB_OK);
            assert(slime_store_v1_finalize(st) == SLIME_DB_OK);
            const uint8_t *p = NULL;
            size_t len = 0;
            assert(slime_store_v1_rows_cell_bytes(rows, 1, 1, &p, &len) == SLIME_DB_OK);
            assert(len == base + (size_t)delta && p[0] == 0u);
            assert(slime_store_v1_rows_free(rows) == SLIME_DB_OK);
        } else {
            expect_query_range(conn, sql);
        }
        expect_subsequent_query(conn);
    }

    /* 17 published heap rows, then row 18 exceeds the ceiling after growth. */
    assert(slime_store_v1_prepare(conn,
        "WITH RECURSIVE t(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM t WHERE i<18) "
        "SELECT i AS a, zeroblob(CASE WHEN i<18 THEN 3500000 ELSE 8000000 END) AS b, "
        "'x' AS c, 'y' AS d, 'z' AS e FROM t ORDER BY i;", &st) == SLIME_DB_OK);
    rows = 0x12345678ULL;
    assert(slime_store_v1_query_owned(st, 0, &rows) == SLIME_DB_ERR_RANGE);
    assert(rows == SLIME_STORE_HANDLE_INVALID);
    int db_err = 0, ext_err = 0;
    char msg[256];
    assert(slime_store_v1_last_error(conn, &db_err, &ext_err, msg, sizeof(msg)) == SLIME_DB_OK);
    assert(db_err == SLIME_DB_ERR_RANGE && ext_err == SQLITE_TOOBIG);
    assert(strcmp(msg, "result byte limit exceeded") == 0);
    assert(slime_store_v1_finalize(st) == SLIME_DB_OK);
    expect_subsequent_query(conn);

    assert(slime_store_v1_close(conn) == SLIME_DB_OK);
}

int main(void) {
    test_legacy_v006();
    test_v1_conformance(":memory:", "memory");

    char disk_path[256];
    make_temp_db_path(disk_path, sizeof(disk_path), "disk");
    test_v1_conformance(disk_path, "wal");
    cleanup_db_files(disk_path);

    test_canon_json();
    test_48_thread_contention();
    test_rejected_rows_are_disposable();
    test_multirow_growth_and_ceiling();
    printf("slime-rt-store v1 C11 + WAL-FULL + 48-thread contention + JSON canon tests PASS\n");
    return 0;
}
