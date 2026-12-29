#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include "slime_store.h"

#include <assert.h>
#include <pthread.h>
#include <spawn.h>
#include <sqlite3.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#include <unistd.h>

static uint16_t rd_u16_le(const uint8_t *p) { return (uint16_t)p[0] | ((uint16_t)p[1] << 8); }
static uint32_t rd_u32_le(const uint8_t *p) {
    return (uint32_t)p[0] | ((uint32_t)p[1] << 8) | ((uint32_t)p[2] << 16) | ((uint32_t)p[3] << 24);
}
static uint64_t rd_u64_le(const uint8_t *p) {
    uint64_t v = 0;
    for (int i = 0; i < 8; ++i) v |= ((uint64_t)p[i]) << (i * 8);
    return v;
}

typedef struct {
    size_t count;
    uint64_t last_seq;
    uint16_t kinds[64];
    uint8_t outcomes[64];
    bool saw_prestate;
    bool saw_record_gap;
    bool saw_cap_call;
    size_t commit_intent_idx;
    size_t commit_outcome_idx;
    uint64_t prestate_schema_ver;
    uint64_t prestate_user_ver;
    uint32_t prestate_rows;
    uint8_t prestate_payload[2048];
    size_t prestate_len;
} rec_log_t;

static void on_record(void *ctx, const slime_store_record_event_t *ev) {
    rec_log_t *log = (rec_log_t *)ctx;
    /* Verify zero raw pointers / sequential logical handles only. */
    assert(ev->cap_id == SLIME_CAP_DB);
    assert(ev->seq > log->last_seq);
    log->last_seq = ev->seq;
    if (log->count < 64u) {
        log->kinds[log->count] = ev->event_kind;
        log->outcomes[log->count] = ev->outcome;
    }
    if (ev->event_kind == SLIME_STORE_EV_TX_PRESTATE && ev->payload && ev->payload_len > 0u) {
        log->saw_prestate = true;
        log->prestate_schema_ver = ev->schema_version;
        log->prestate_user_ver = ev->user_version;
        assert(ev->payload_len <= sizeof(log->prestate_payload));
        memcpy(log->prestate_payload, ev->payload, ev->payload_len);
        log->prestate_len = ev->payload_len;
    }
    if (ev->event_kind == SLIME_STORE_EV_RECORD_GAP) {
        log->saw_record_gap = true;
    }
    if (ev->event_kind == SLIME_STORE_EV_CAP_CALL) {
        log->saw_cap_call = true;
    }
    if (ev->event_kind == SLIME_STORE_EV_TX_COMMIT_INTENT) {
        log->commit_intent_idx = log->count;
    }
    if (ev->event_kind == SLIME_STORE_EV_TX_OUTCOME) {
        log->commit_outcome_idx = log->count;
    }
    log->count += 1u;
}

static void verify_prestate_decoding(const rec_log_t *log) {
    assert(log->saw_prestate);
    const uint8_t *p = log->prestate_payload;
    assert(log->prestate_len > 30u);
    assert(memcmp(p, "SLMP", 4) == 0);
    assert(rd_u32_le(p + 4) == 1u);
    uint64_t sver = rd_u64_le(p + 8);
    uint64_t uver = rd_u64_le(p + 16);
    assert(sver == log->prestate_schema_ver && uver == 3u);
    size_t pos = 24u;
    uint16_t tlen = rd_u16_le(p + pos);
    pos += 2u;
    assert(tlen == strlen("balance") && memcmp(p + pos, "balance", tlen) == 0);
    pos += tlen;
    uint32_t ddl_len = rd_u32_le(p + pos);
    pos += 4u;
    assert(ddl_len > 10u);
    pos += ddl_len;
    uint32_t cols = rd_u32_le(p + pos);
    pos += 4u;
    uint32_t rows = rd_u32_le(p + pos);
    pos += 4u;
    assert(cols == 4u && rows == 1u);
    for (uint32_t c = 0u; c < cols; ++c) {
        uint16_t clen = rd_u16_le(p + pos);
        pos += 2u + clen;
    }
    /* Row 0: (1, 10, 0, 0) */
    assert(p[pos++] == SLIME_DB_VAL_I64);
    assert((int64_t)rd_u64_le(p + pos) == 1); pos += 8u;
    assert(p[pos++] == SLIME_DB_VAL_I64);
    assert((int64_t)rd_u64_le(p + pos) == 10); pos += 8u;
    assert(p[pos++] == SLIME_DB_VAL_I64);
    assert((int64_t)rd_u64_le(p + pos) == 0); pos += 8u;
    assert(p[pos++] == SLIME_DB_VAL_I64);
    assert((int64_t)rd_u64_le(p + pos) == 0); pos += 8u;
    assert(pos == log->prestate_len);
}

static void test_prestate_and_fault_matrix(void) {
    char path[256];
    snprintf(path, sizeof(path), "/tmp/slime_store_faults_%ld.db", (long)getpid());
    unlink(path);

    slime_store_handle_t conn = 0;
    assert(slime_store_v1_open(path, 0, &conn) == SLIME_DB_OK);
    assert(slime_store_v1_exec_sql(
        conn,
        "CREATE TABLE balance(id INTEGER PRIMARY KEY, stock INTEGER, reserved INTEGER, ledger INTEGER);"
        "INSERT INTO balance VALUES(1, 10, 0, 0);"
        "CREATE TABLE receipts(id INTEGER PRIMARY KEY, payload TEXT);"
        "PRAGMA user_version = 3;",
        0, NULL
    ) == SLIME_DB_OK);

    rec_log_t log;
    memset(&log, 0, sizeof(log));
    assert(slime_store_v1_set_recorder(conn, on_record, &log, 4096u) == SLIME_DB_OK);

    /* Prepare statement BEFORE begin_tx to confirm prestate still captures on execute inside tx. */
    slime_store_handle_t upd = 0;
    assert(slime_store_v1_prepare(conn, "UPDATE balance SET stock = 7, ledger = 4500 WHERE id = 1;", &upd) == SLIME_DB_OK);

    slime_store_handle_t tx = 0;
    assert(slime_store_v1_begin_immediate(conn, 0, &tx) == SLIME_DB_OK);
    assert(slime_store_v1_stmt_exec(upd, 0, NULL) == SLIME_DB_OK);
    assert(slime_store_v1_finalize(upd) == SLIME_DB_OK);
    assert(slime_store_v1_commit(tx) == SLIME_DB_OK);

    verify_prestate_decoding(&log);
    assert(log.commit_intent_idx < log.commit_outcome_idx);
    assert(log.outcomes[log.commit_outcome_idx] == SLIME_DB_OUTCOME_COMMITTED);

    /* Verify all 5 typed prestate tags (NULL, I64, F64 bits, TEXT, BLOB). */
    assert(slime_store_v1_exec_sql(
        conn,
        "CREATE TABLE mixed(id INTEGER PRIMARY KEY, score REAL, note TEXT, raw BLOB, opt TEXT);"
        "INSERT INTO mixed VALUES(5, 12.25, 'mug', X'deadbeef', NULL);",
        0, NULL
    ) == SLIME_DB_OK);
    memset(&log, 0, sizeof(log));
    assert(slime_store_v1_set_recorder(conn, on_record, &log, 4096u) == SLIME_DB_OK);
    assert(slime_store_v1_begin_immediate(conn, 0, &tx) == SLIME_DB_OK);
    slime_store_handle_t mu = 0;
    assert(slime_store_v1_prepare(conn, "UPDATE mixed SET note = 'cup' WHERE id = 5;", &mu) == SLIME_DB_OK);
    assert(slime_store_v1_stmt_exec(mu, 0, NULL) == SLIME_DB_OK);
    assert(slime_store_v1_finalize(mu) == SLIME_DB_OK);
    assert(slime_store_v1_commit(tx) == SLIME_DB_OK);
    assert(log.saw_prestate);
    {
        const uint8_t *p = log.prestate_payload;
        assert(memcmp(p, "SLMP", 4) == 0);
        size_t pos = 24u;
        uint16_t tlen = rd_u16_le(p + pos); pos += 2u + tlen;
        uint32_t dlen = rd_u32_le(p + pos); pos += 4u + dlen;
        uint32_t cols = rd_u32_le(p + pos); pos += 4u;
        uint32_t rows_n = rd_u32_le(p + pos); pos += 4u;
        assert(cols == 5u && rows_n == 1u);
        for (uint32_t c = 0u; c < cols; ++c) { pos += 2u + rd_u16_le(p + pos); }
        assert(p[pos++] == SLIME_DB_VAL_I64 && (int64_t)rd_u64_le(p + pos) == 5); pos += 8u;
        assert(p[pos++] == SLIME_DB_VAL_F64);
        double got_f = 0.0; uint64_t fb = rd_u64_le(p + pos); memcpy(&got_f, &fb, 8u); pos += 8u;
        assert(got_f == 12.25);
        assert(p[pos++] == SLIME_DB_VAL_TEXT);
        uint32_t sl = rd_u32_le(p + pos); pos += 4u;
        assert(sl == 3u && memcmp(p + pos, "mug", 3u) == 0); pos += sl;
        assert(p[pos++] == SLIME_DB_VAL_BLOB);
        uint32_t bl = rd_u32_le(p + pos); pos += 4u;
        const uint8_t exp_b[4] = { 0xde, 0xad, 0xbe, 0xef };
        assert(bl == 4u && memcmp(p + pos, exp_b, 4u) == 0); pos += bl;
        assert(p[pos++] == SLIME_DB_VAL_NULL);
        assert(pos == log.prestate_len);
    }

    /* Tiny prestate byte cap emits explicit RecordGap instead of silently truncating. */
    memset(&log, 0, sizeof(log));
    assert(slime_store_v1_set_recorder(conn, on_record, &log, 8u) == SLIME_DB_OK);
    assert(slime_store_v1_begin_immediate(conn, 0, &tx) == SLIME_DB_OK);
    slime_store_handle_t sel = 0, rows = 0;
    assert(slime_store_v1_prepare(conn, "SELECT stock FROM balance;", &sel) == SLIME_DB_OK);
    assert(slime_store_v1_query_owned(sel, 0, &rows) == SLIME_DB_OK);
    assert(slime_store_v1_rows_free(rows) == SLIME_DB_OK);
    assert(slime_store_v1_finalize(sel) == SLIME_DB_OK);
    assert(slime_store_v1_rollback(tx) == SLIME_DB_OK);
    assert(log.saw_record_gap);

    /* Fault matrix: BUSY, FULL, IOERR, SCHEMA_MISMATCH, FINALIZE_ERR */
    assert(slime_store_v1_set_fault(conn, SLIME_STORE_FAULT_BUSY, SLIME_DB_OP_BEGIN_TX, 0, false) == SLIME_DB_OK);
    assert(slime_store_v1_begin_immediate(conn, 0, &tx) == SLIME_DB_ERR_BUSY);

    assert(slime_store_v1_set_fault(conn, SLIME_STORE_FAULT_FULL, SLIME_DB_OP_COMMIT, 0, false) == SLIME_DB_OK);
    assert(slime_store_v1_begin_immediate(conn, 0, &tx) == SLIME_DB_OK);
    assert(slime_store_v1_exec_sql(conn, "INSERT INTO receipts VALUES(100, 'full');", 0, NULL) == SLIME_DB_OK);
    assert(slime_store_v1_commit(tx) == SLIME_DB_ERR_NO_SPACE);

    assert(slime_store_v1_set_fault(conn, SLIME_STORE_FAULT_IOERR, SLIME_DB_OP_EXEC, 0, false) == SLIME_DB_OK);
    assert(slime_store_v1_exec_sql(conn, "INSERT INTO receipts VALUES(101, 'ioerr');", 0, NULL) == SLIME_DB_ERR_IO);

    assert(slime_store_v1_set_fault(conn, SLIME_STORE_FAULT_SCHEMA_MISMATCH, SLIME_DB_OP_BEGIN_TX, 0, false) == SLIME_DB_OK);
    assert(slime_store_v1_begin_immediate(conn, 0, &tx) == SLIME_DB_ERR_SCHEMA_MISMATCH);

    slime_store_handle_t fin_st = 0;
    assert(slime_store_v1_prepare(conn, "SELECT 1;", &fin_st) == SLIME_DB_OK);
    assert(slime_store_v1_set_fault(conn, SLIME_STORE_FAULT_FINALIZE_ERR, SLIME_DB_OP_FINALIZE, 0, false) == SLIME_DB_OK);
    assert(slime_store_v1_finalize(fin_st) == SLIME_DB_ERR_IO);
    uint32_t active = 99;
    assert(slime_store_v1_active_stmts(conn, &active) == SLIME_DB_OK && active == 0u);

    /* Ambiguous commit: COMMIT_UNCERTAIN_COMMITTED actually commits, caller reconciles by ID */
    memset(&log, 0, sizeof(log));
    assert(slime_store_v1_set_recorder(conn, on_record, &log, 4096u) == SLIME_DB_OK);
    assert(slime_store_v1_set_fault(conn, SLIME_STORE_FAULT_COMMIT_UNCERTAIN_COMMITTED, SLIME_DB_OP_COMMIT, 0, false) == SLIME_DB_OK);
    assert(slime_store_v1_begin_immediate(conn, 0, &tx) == SLIME_DB_OK);
    assert(slime_store_v1_exec_sql(conn, "INSERT INTO receipts VALUES(201, 'ambig-ok');", 0, NULL) == SLIME_DB_OK);
    assert(slime_store_v1_commit(tx) == SLIME_DB_ERR_COMMIT_UNCERTAIN);
    assert(log.outcomes[log.commit_outcome_idx] == SLIME_DB_OUTCOME_UNCERTAIN);

    /* Ambiguous commit: COMMIT_UNCERTAIN_ROLLED_BACK actually rolled back */
    assert(slime_store_v1_set_fault(conn, SLIME_STORE_FAULT_COMMIT_UNCERTAIN_ROLLED_BACK, SLIME_DB_OP_COMMIT, 0, false) == SLIME_DB_OK);
    assert(slime_store_v1_begin_immediate(conn, 0, &tx) == SLIME_DB_OK);
    assert(slime_store_v1_exec_sql(conn, "INSERT INTO receipts VALUES(202, 'ambig-rb');", 0, NULL) == SLIME_DB_OK);
    assert(slime_store_v1_commit(tx) == SLIME_DB_ERR_COMMIT_UNCERTAIN);

    /* Reconcile by durable ID */
    int64_t c201 = 0, c202 = 0, c100 = 0;
    assert(slime_store_v1_prepare(conn, "SELECT COUNT(*) FROM receipts WHERE id=201;", &sel) == SLIME_DB_OK);
    assert(slime_store_v1_query_owned(sel, 0, &rows) == SLIME_DB_OK);
    assert(slime_store_v1_finalize(sel) == SLIME_DB_OK);
    assert(slime_store_v1_rows_cell_i64(rows, 0, 0, &c201) == SLIME_DB_OK && c201 == 1);
    assert(slime_store_v1_rows_free(rows) == SLIME_DB_OK);

    assert(slime_store_v1_prepare(conn, "SELECT COUNT(*) FROM receipts WHERE id=202;", &sel) == SLIME_DB_OK);
    assert(slime_store_v1_query_owned(sel, 0, &rows) == SLIME_DB_OK);
    assert(slime_store_v1_finalize(sel) == SLIME_DB_OK);
    assert(slime_store_v1_rows_cell_i64(rows, 0, 0, &c202) == SLIME_DB_OK && c202 == 0);
    assert(slime_store_v1_rows_free(rows) == SLIME_DB_OK);

    assert(slime_store_v1_prepare(conn, "SELECT COUNT(*) FROM receipts WHERE id=100;", &sel) == SLIME_DB_OK);
    assert(slime_store_v1_query_owned(sel, 0, &rows) == SLIME_DB_OK);
    assert(slime_store_v1_finalize(sel) == SLIME_DB_OK);
    assert(slime_store_v1_rows_cell_i64(rows, 0, 0, &c100) == SLIME_DB_OK && c100 == 0);
    assert(slime_store_v1_rows_free(rows) == SLIME_DB_OK);

    /* Generation exhaustion retires slot cleanly without wraparound reuse. */
    slime_store_handle_t st_gen = 0;
    assert(slime_store_v1_prepare(conn, "SELECT 1;", &st_gen) == SLIME_DB_OK);
    assert(slime_store_v1_test_set_slot_gen(st_gen, UINT32_MAX) == SLIME_DB_OK);
    slime_store_handle_t max_h = ((uint64_t)UINT32_MAX << 32) | (st_gen & 0xffffffffULL);
    uint32_t retired_slot = (uint32_t)(st_gen & 0xffffffffULL);
    assert(slime_store_v1_finalize(max_h) == SLIME_DB_OK);
    slime_store_handle_t st_next = 0;
    assert(slime_store_v1_prepare(conn, "SELECT 2;", &st_next) == SLIME_DB_OK);
    assert((uint32_t)(st_next & 0xffffffffULL) != retired_slot);
    assert(slime_store_v1_finalize(st_next) == SLIME_DB_OK);

    assert(slime_store_v1_close(conn) == SLIME_DB_OK);
    unlink(path);
    char aux[512];
    snprintf(aux, sizeof(aux), "%s-wal", path); unlink(aux);
    snprintf(aux, sizeof(aux), "%s-shm", path); unlink(aux);
}

/* A cached statement may retain a query plan, never a result or layout. */
typedef struct {
    uint64_t schema, user, value;
    const char *ddl;
    uint32_t columns, rows, snapshots;
} snapshot_case_t;

static void check_snapshot(void *ctx, const slime_store_record_event_t *ev) {
    snapshot_case_t *expected = ctx;
    assert(ev->event_kind != SLIME_STORE_EV_RECORD_GAP);
    bool after = ev->event_kind == SLIME_STORE_EV_TX_COMMIT_INTENT;
    if (!after && ev->event_kind != SLIME_STORE_EV_TX_PRESTATE) return;
    assert(expected->snapshots++ == (after ? 1u : 0u));
    const uint8_t *p = ev->payload;
    size_t len = ev->payload_len;
    if (after) {
        assert(len >= 12 && !memcmp(p, "SLMB", 4) && rd_u32_le(p+4) == 1);
        assert(rd_u32_le(p+8) == len-12);
        p += 12;
        len -= 12;
    }
    size_t ddl_len = after ? 0 : strlen(expected->ddl);
    /* SLMP header + 3-byte name + DDL + one-byte column names + integer cells. */
    assert(len == 41 + ddl_len + expected->columns * (3 + 9 * expected->rows));
    assert(!memcmp(p, "SLMP", 4) && rd_u32_le(p+4) == 1);
    assert(rd_u64_le(p+8) == expected->schema && rd_u64_le(p+16) == expected->user);
    assert(rd_u16_le(p+24) == 3 && !memcmp(p+26, "q\"n", 3));
    assert(rd_u32_le(p+29) == ddl_len && !memcmp(p+33, expected->ddl, ddl_len));
    p += 33 + ddl_len;
    assert(rd_u32_le(p) == expected->columns && rd_u32_le(p+4) == expected->rows);
    p += 8;
    for (uint32_t i = 0; i < expected->columns; ++i, p += 3) {
        assert(rd_u16_le(p) == 1 && p[2] == (uint8_t)"nk"[i]);
    }
    if (expected->rows) {
        assert(p[0] == SLIME_DB_VAL_I64 && rd_u64_le(p+1) == expected->value + after);
        if (expected->columns == 2) assert(p[9] == SLIME_DB_VAL_I64 && rd_u64_le(p+10) == 7);
    }
}

static void test_fresh_snapshots(void) {
    slime_store_handle_t conn = 0, tx = 0;
    assert(slime_store_v1_open(":memory:", 0, &conn) == SLIME_DB_OK);
    snapshot_case_t sample = {0};
    assert(slime_store_v1_set_recorder(conn, check_snapshot, &sample, 4096) == SLIME_DB_OK);
    const char *setup[] = {
        "CREATE TABLE [q\"n](n INTEGER); INSERT INTO [q\"n] VALUES(10);",
        "PRAGMA user_version=3;",
        "ALTER TABLE [q\"n] ADD COLUMN k INTEGER DEFAULT 7;",
        "DROP TABLE [q\"n]; CREATE TABLE [q\"n](n INT);",
        "INSERT INTO [q\"n] VALUES(90); CREATE TEMP TABLE [q\"n](other INTEGER);"
    };
    for (unsigned i = 0; i < sizeof(setup)/sizeof(*setup); ++i) {
        assert(slime_store_v1_exec_sql(conn, setup[i], 0, NULL) == SLIME_DB_OK);
        uint64_t prior = sample.schema;
        assert(slime_store_v1_schema_version(conn, &sample.schema) == SLIME_DB_OK);
        if (i == 0 || i == 2 || i == 3) assert(sample.schema > prior);
        else assert(sample.schema == prior);
        sample.user = i ? 3 : 0;
        sample.value = i == 4 ? 90 : 10 + i;
        sample.ddl = i < 2 ? "CREATE TABLE [q\"n](n INTEGER)" :
                     i == 2 ? "CREATE TABLE [q\"n](n INTEGER, k INTEGER DEFAULT 7)" :
                              "CREATE TABLE [q\"n](n INT)";
        sample.columns = i == 2 ? 2 : 1;
        sample.rows = i == 3 ? 0 : 1;
        sample.snapshots = 0;
        assert(slime_store_v1_begin_immediate(conn, 0, &tx) == SLIME_DB_OK);
        assert(slime_store_v1_exec_sql(conn, "UPDATE main.[q\"n] SET n=n+1;", 0, NULL) == SLIME_DB_OK);
        assert(slime_store_v1_commit(tx) == SLIME_DB_OK);
        assert(sample.snapshots == 2);
    }
    assert(slime_store_v1_close_cleanup(conn, NULL, NULL) == SLIME_DB_OK);
}

typedef struct {
    unsigned gaps, prestates, intents, outcomes;
    const char *reason;
    uint64_t before;
} version_log_t;

static void on_version_event(void *ctx, const slime_store_record_event_t *ev) {
    version_log_t *log = ctx;
    if (ev->event_kind == SLIME_STORE_EV_RECORD_GAP) {
        assert(log->reason && !strcmp(ev->detail, log->reason));
        assert(ev->incomplete && ev->db_err != SLIME_DB_OK && ev->sqlite_ext_err == SQLITE_AUTH);
        log->gaps++;
        return;
    }
    assert(ev->db_err == SLIME_DB_OK && ev->sqlite_ext_err == SQLITE_OK);
    if (ev->event_kind == SLIME_STORE_EV_TX_OUTCOME) {
        assert(ev->outcome == SLIME_DB_OUTCOME_COMMITTED);
        log->outcomes++;
    }
    bool after = ev->event_kind == SLIME_STORE_EV_TX_COMMIT_INTENT;
    if (!after && ev->event_kind != SLIME_STORE_EV_TX_PRESTATE) return;
    const uint8_t *p = ev->payload;
    size_t len = ev->payload_len;
    if (after) {
        log->intents++;
        assert(len > 12 && !memcmp(p, "SLMB", 4) && rd_u32_le(p+4) == 1 && rd_u32_le(p+8) == len-12);
        p += 12;
        len -= 12;
    } else log->prestates++;
    assert(len >= 33 && !memcmp(p, "SLMP", 4));
    assert(rd_u64_le(p+8) == 1 && rd_u64_le(p+16) == 3);
    assert(p[len-9] == SLIME_DB_VAL_I64 && rd_u64_le(p+len-8) == log->before + after);
}

static void test_version_read_failure(void) {
    slime_store_handle_t conn = 0, tx = 0, stmt = 0;
    assert(slime_store_v1_open(":memory:", 0, &conn) == SLIME_DB_OK);
    assert(slime_store_v1_exec_sql(conn,
        "CREATE TABLE a(n); INSERT INTO a VALUES(0); PRAGMA user_version=3;", 0, NULL) == SLIME_DB_OK);
    version_log_t log = {0};
    assert(slime_store_v1_deny_next_version_read(conn, false) == SLIME_DB_ERR_OTHER);
    assert(slime_store_v1_set_recorder(conn, on_version_event, &log, 4096) == SLIME_DB_OK);
    /* Let the real authorizer capture touched tables before installing the
     * one-shot denial. Force reprepare even if SQLite cached this pragma. */
    assert(slime_store_v1_prepare(conn, "UPDATE a SET n=n+1;", &stmt) == SLIME_DB_OK);
    for (unsigned i = 0; i < 4; ++i) {
        log = (version_log_t){.before = i};
        if (i == 0) {
            log.reason = "begin_schema_version_unavailable";
            assert(slime_store_v1_deny_next_version_read(conn, false) == SLIME_DB_OK);
        } else if (i == 3) {
            assert(slime_store_v1_deny_next_version_read(conn, true) == SLIME_DB_OK);
            assert(slime_store_v1_clear_faults(conn) == SLIME_DB_OK);
        }
        assert(slime_store_v1_begin_immediate(conn, 0, &tx) == SLIME_DB_OK);
        if (i == 1 || i == 2) {
            log.reason = "prestate_version_unavailable";
            assert(slime_store_v1_deny_next_version_read(conn, i == 2) == SLIME_DB_OK);
        }
        uint64_t changes;
        assert(slime_store_v1_stmt_exec(stmt, 0, &changes) == SLIME_DB_OK && changes == 1);
        assert(log.gaps == (i < 3) && log.prestates == (i == 0 || i == 3));
        assert(slime_store_v1_commit(tx) == SLIME_DB_OK);
        assert(log.intents == 1 && log.outcomes == 1 && log.gaps == (i < 3));
    }
    assert(slime_store_v1_finalize(stmt) == SLIME_DB_OK);
    assert(slime_store_v1_close(conn) == SLIME_DB_OK);
}

/* Independent SLMP wire bytes for all cell types, including empty and
 * embedded-NUL values. No truncated prefix may become a prestate. */
static void test_cell_encoding(void) {
    static const uint8_t cells[] = {
        0,
        1, 0, 0, 0, 0, 0, 0, 0, 0x80,
        2, 0, 0, 0, 0, 0, 0, 0xf8, 0xbf,
        3, 4, 0, 0, 0, 'a', 0, 0xc3, 0xa9,
        4, 3, 0, 0, 0, 0xff, 0, 0x41,
        3, 0, 0, 0, 0,
        4, 0, 0, 0, 0
    };
    slime_store_handle_t conn = 0, tx = 0;
    assert(slime_store_v1_open(":memory:", 0, &conn) == SLIME_DB_OK);
    const char *ddl = "CREATE TABLE a(v)";
    assert(slime_store_v1_exec_sql(conn, ddl, 0, NULL) == SLIME_DB_OK);
    assert(slime_store_v1_exec_sql(conn,
        "INSERT INTO a VALUES(NULL),(-9223372036854775808),(-1.5),"
        "(CAST(x'6100c3a9' AS TEXT)),(x'ff0041'),(''),(x'');", 0, NULL) == SLIME_DB_OK);
    size_t header = 42 + strlen(ddl);
    for (size_t available = 0; available <= sizeof(cells); ++available) {
        rec_log_t log = {0};
        assert(slime_store_v1_set_recorder(conn, on_record, &log, header + available) == SLIME_DB_OK);
        assert(slime_store_v1_begin_immediate(conn, 0, &tx) == SLIME_DB_OK);
        assert(slime_store_v1_exec_sql(conn, "DELETE FROM a;", 0, NULL) == SLIME_DB_OK);
        assert(slime_store_v1_rollback(tx) == SLIME_DB_OK);
        bool complete = available == sizeof(cells);
        assert(log.saw_record_gap == !complete && log.saw_prestate == complete);
        assert(log.prestate_len == (complete ? header + sizeof(cells) : 0));
        if (complete) assert(!memcmp(log.prestate_payload + header, cells, sizeof(cells)));
    }
    assert(slime_store_v1_set_recorder(conn, NULL, NULL, 0) == SLIME_DB_OK);
    assert(slime_store_v1_close(conn) == SLIME_DB_OK);
}

static void test_empty_table_budget(void) {
    slime_store_handle_t conn = 0, tx = 0;
    assert(slime_store_v1_open(":memory:", 0, &conn) == SLIME_DB_OK);
    const char *ddl = "CREATE TABLE a(v BLOB)";
    assert(slime_store_v1_exec_sql(conn, ddl, 0, NULL) == SLIME_DB_OK);
    size_t bytes = 42 + strlen(ddl);
    for (size_t limit = bytes - 1; limit <= bytes; ++limit) {
        rec_log_t log = {0};
        assert(slime_store_v1_set_recorder(conn, on_record, &log, limit) == SLIME_DB_OK);
        assert(slime_store_v1_begin_immediate(conn, 0, &tx) == SLIME_DB_OK);
        assert(slime_store_v1_exec_sql(conn, "DELETE FROM a;", 0, NULL) == SLIME_DB_OK);
        assert(slime_store_v1_rollback(tx) == SLIME_DB_OK);
        assert(log.saw_record_gap == (limit < bytes));
        assert(log.prestate_len == (limit < bytes ? 0 : bytes));
    }
    assert(slime_store_v1_set_recorder(conn, NULL, NULL, 0) == SLIME_DB_OK);
    assert(slime_store_v1_close(conn) == SLIME_DB_OK);
}

/* Two empty tables fit the prestate budget. The second post-write BLOB
 * may not fit the separately bounded commit evidence. */
typedef struct {
    const char *expected_gap;
    unsigned prestates, gaps, intents, outcomes;
} commit_log_t;

static void check_commit_batch(void *ctx, const slime_store_record_event_t *ev) {
    commit_log_t *log = ctx;
    if (ev->event_kind == SLIME_STORE_EV_TX_PRESTATE) log->prestates++;
    if (ev->event_kind == SLIME_STORE_EV_RECORD_GAP && ev->op_code == SLIME_DB_OP_COMMIT) {
        assert(ev->incomplete && log->expected_gap && !strcmp(ev->detail, log->expected_gap));
        assert(!log->intents && !log->outcomes);
        log->gaps++;
    }
    if (ev->event_kind == SLIME_STORE_EV_TX_COMMIT_INTENT) {
        log->intents++;
        if (log->expected_gap) {
            assert(log->gaps == 1 && !ev->payload && !ev->payload_len);
        } else {
            const uint8_t *p = ev->payload;
            assert(ev->payload_len == 238 && !memcmp(p, "SLMB", 4) && rd_u32_le(p + 4) == 2);
            assert(rd_u32_le(p + 8) == 79 && rd_u32_le(p + 91) == 143);
            assert(p[12 + 26] == 'a' && p[95 + 26] == 'b');
        }
    }
    if (ev->event_kind == SLIME_STORE_EV_TX_OUTCOME) {
        assert(log->intents == 1 && ev->outcome == SLIME_DB_OUTCOME_COMMITTED);
        assert(!ev->incomplete && ev->db_err == SLIME_DB_OK);
        log->outcomes++;
    }
}

static void test_commit_evidence(size_t limit, bool drop) {
    slime_store_handle_t conn = 0, tx = 0, stmt = 0, rows = 0;
    assert(slime_store_v1_open(":memory:", 0, &conn) == SLIME_DB_OK);
    assert(slime_store_v1_exec_sql(conn, "CREATE TABLE a(v BLOB); CREATE TABLE b(v BLOB);",
                                   0, NULL) == SLIME_DB_OK);
    commit_log_t log = {0};
    if (drop) log.expected_gap = "commit_snapshot_table_unavailable";
    else if (limit && limit < 238) log.expected_gap = "commit_snapshot_byte_limit_exceeded";
    assert(slime_store_v1_set_recorder(conn, check_commit_batch, &log, limit) == SLIME_DB_OK);
    assert(slime_store_v1_begin_immediate(conn, 0, &tx) == SLIME_DB_OK);
    assert(slime_store_v1_exec_sql(conn,
        "INSERT INTO a VALUES(zeroblob(32)); INSERT INTO b VALUES(zeroblob(96));",
        0, NULL) == SLIME_DB_OK);
    if (drop) assert(slime_store_v1_exec_sql(conn, "DROP TABLE b;", 0, NULL) == SLIME_DB_OK);
    assert(slime_store_v1_commit(tx) == SLIME_DB_OK);
    assert(log.prestates == 2 && log.intents == 1 && log.outcomes == 1);
    const char *sql = drop
        ? "SELECT length(v) + (SELECT count(*) FROM sqlite_master WHERE name='b') FROM a;"
        : "SELECT length(a.v) + length(b.v) FROM a, b;";
    int64_t value = 0;
    assert(slime_store_v1_prepare(conn, sql, &stmt) == SLIME_DB_OK);
    assert(slime_store_v1_query_owned(stmt, 0, &rows) == SLIME_DB_OK);
    assert(slime_store_v1_rows_cell_i64(rows, 0, 0, &value) == SLIME_DB_OK);
    assert(value == (drop ? 32 : 128));
    assert(slime_store_v1_rows_free(rows) == SLIME_DB_OK);
    assert(slime_store_v1_finalize(stmt) == SLIME_DB_OK);
    assert(slime_store_v1_close(conn) == SLIME_DB_OK);
}

static void check_table_discovery(void *ctx, const slime_store_record_event_t *ev) {
    if (ev->event_kind == SLIME_STORE_EV_RECORD_GAP) {
        assert(ev->incomplete && !strcmp(ev->detail, "prestate_tables_unavailable"));
    }
    if (ev->event_kind == SLIME_STORE_EV_TX_PRESTATE) assert(!strcmp(ev->detail, "a"));
    on_record(ctx, ev);
}

static void test_table_discovery(void) {
    slime_store_handle_t conn = 0, tx = 0, old = 0, current = 0, rows = 0;
    assert(slime_store_v1_open(":memory:", 0, &conn) == SLIME_DB_OK);
    assert(slime_store_v1_exec_sql(conn,
        "CREATE TABLE a(n); CREATE TABLE \"\"(n); INSERT INTO \"\" VALUES(7);", 0, NULL) == SLIME_DB_OK);
    const char *sql = "INSERT INTO a VALUES(1);";
    assert(slime_store_v1_prepare(conn, sql, &old) == SLIME_DB_OK);
    rec_log_t log = {0};
    assert(slime_store_v1_set_recorder(conn, check_table_discovery, &log, 4096) == SLIME_DB_OK);
    assert(slime_store_v1_prepare(conn, sql, &current) == SLIME_DB_OK);
    for (unsigned i = 0; i < 4; ++i) {
        log = (rec_log_t){0};
        assert(slime_store_v1_begin_immediate(conn, 0, &tx) == SLIME_DB_OK);
        if (i == 2) {
            /* SQLite permits an empty table name. Its failed list insertion
             * must leave a gap without losing the other table's evidence. */
            assert(slime_store_v1_exec_sql(conn,
                "INSERT INTO a SELECT n FROM \"\";", 0, NULL) == SLIME_DB_OK);
        } else {
            assert(slime_store_v1_stmt_exec(i == 3 ? current : old, 0, NULL) == SLIME_DB_OK);
        }
        assert(slime_store_v1_commit(tx) == SLIME_DB_OK);
        assert(log.saw_record_gap == (i < 3) && log.saw_prestate == (i >= 2));
        assert(log.outcomes[log.commit_outcome_idx] == SLIME_DB_OUTCOME_COMMITTED);
    }
    assert(slime_store_v1_finalize(old) == SLIME_DB_OK);
    assert(slime_store_v1_finalize(current) == SLIME_DB_OK);
    assert(slime_store_v1_prepare(conn, "SELECT sum(n) FROM a;", &current) == SLIME_DB_OK);
    assert(slime_store_v1_query_owned(current, 0, &rows) == SLIME_DB_OK);
    int64_t value;
    assert(slime_store_v1_rows_cell_i64(rows, 0, 0, &value) == SLIME_DB_OK && value == 10);
    assert(slime_store_v1_rows_free(rows) == SLIME_DB_OK);
    assert(slime_store_v1_finalize(current) == SLIME_DB_OK);
    assert(slime_store_v1_close(conn) == SLIME_DB_OK);
}

static void test_exec_sql_recording_and_gap(void) {
    slime_store_handle_t conn = 0, tx = 0;
    assert(slime_store_v1_open(":memory:", 0, &conn) == SLIME_DB_OK);
    assert(slime_store_v1_exec_sql(conn, "CREATE TABLE kv(id INTEGER PRIMARY KEY, val TEXT); INSERT INTO kv VALUES(1, 'init');", 0, NULL) == SLIME_DB_OK);

    rec_log_t log;
    memset(&log, 0, sizeof(log));
    assert(slime_store_v1_set_recorder(conn, on_record, &log, 4096u) == SLIME_DB_OK);
    assert(slime_store_v1_begin_immediate(conn, 0, &tx) == SLIME_DB_OK);
    uint64_t changes = 0;
    assert(slime_store_v1_exec_sql(conn, "UPDATE kv SET val = 'after' WHERE id = 1;", 0, &changes) == SLIME_DB_OK);
    assert(changes == 1ULL);
    assert(slime_store_v1_commit(tx) == SLIME_DB_OK);
    assert(log.saw_prestate);
    assert(log.saw_cap_call);
    assert(!log.saw_record_gap);

    /* DDL inside active recorded tx emits explicit RecordGap. */
    memset(&log, 0, sizeof(log));
    assert(slime_store_v1_begin_immediate(conn, 0, &tx) == SLIME_DB_OK);
    assert(slime_store_v1_exec_sql(conn, "CREATE TABLE extra(id INTEGER);", 0, NULL) == SLIME_DB_OK);
    assert(slime_store_v1_rollback(tx) == SLIME_DB_OK);
    assert(log.saw_record_gap);
    assert(slime_store_v1_close(conn) == SLIME_DB_OK);
}

typedef struct {
    slime_store_handle_t conn;
    slime_store_handle_t stmt;
    slime_store_handle_t tx;
    int rc;
} race_arg_t;

static void *race_close_cleanup(void *arg) {
    race_arg_t *r = (race_arg_t *)arg;
    uint32_t fin = 0;
    bool rb = false;
    (void)slime_store_v1_close_cleanup(r->conn, &fin, &rb);
    return NULL;
}

static void *race_finalize(void *arg) {
    race_arg_t *r = (race_arg_t *)arg;
    (void)slime_store_v1_finalize(r->stmt);
    return NULL;
}

static void *race_rollback(void *arg) {
    race_arg_t *r = (race_arg_t *)arg;
    (void)slime_store_v1_rollback(r->tx);
    return NULL;
}

static void *race_slow_query(void *arg) {
    race_arg_t *r = (race_arg_t *)arg;
    slime_store_handle_t rows = 0;
    r->rc = slime_store_v1_query_owned(r->stmt, 0, &rows);
    if (r->rc == SLIME_DB_OK) {
        (void)slime_store_v1_rows_free(rows);
    }
    return NULL;
}

static void test_concurrent_close_cleanup_and_cancel_interrupt(void) {
    /* 1. Race close_cleanup against concurrent finalize and rollback (no UAF, no spin, no leak). */
    for (int iter = 0; iter < 500; ++iter) {
        slime_store_handle_t conn = 0, tx = 0, st = 0;
        assert(slime_store_v1_open(":memory:", 0, &conn) == SLIME_DB_OK);
        assert(slime_store_v1_begin_immediate(conn, 0, &tx) == SLIME_DB_OK);
        assert(slime_store_v1_prepare(conn, "SELECT 1;", &st) == SLIME_DB_OK);
        race_arg_t arg = { conn, st, tx, 0 };
        pthread_t t_close, t_fin, t_rb;
        assert(pthread_create(&t_close, NULL, race_close_cleanup, &arg) == 0);
        assert(pthread_create(&t_fin, NULL, race_finalize, &arg) == 0);
        assert(pthread_create(&t_rb, NULL, race_rollback, &arg) == 0);
        pthread_join(t_close, NULL);
        pthread_join(t_fin, NULL);
        pthread_join(t_rb, NULL);
    }

    /* 2. set_cancelled interrupts an in-flight slow query immediately without blocking on conn->mu. */
    slime_store_handle_t conn = 0, st = 0;
    assert(slime_store_v1_open(":memory:", 0, &conn) == SLIME_DB_OK);
    assert(slime_store_v1_prepare(
        conn,
        "WITH RECURSIVE cnt(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM cnt WHERE x < 20000000) SELECT SUM(x) FROM cnt;",
        &st
    ) == SLIME_DB_OK);
    race_arg_t qarg = { conn, st, 0, 0 };
    pthread_t t_q;
    assert(pthread_create(&t_q, NULL, race_slow_query, &qarg) == 0);
    usleep(10000);
    uint64_t t0 = slime_store_v1_monotonic_now_ns();
    assert(slime_store_v1_set_cancelled(conn, true) == SLIME_DB_OK);
    uint64_t cancel_ms = (slime_store_v1_monotonic_now_ns() - t0) / 1000000ULL;
    pthread_join(t_q, NULL);
    assert(qarg.rc == SLIME_DB_ERR_CANCELLED);
    assert(cancel_ms < 200ULL);
    assert(slime_store_v1_finalize(st) == SLIME_DB_OK);
    assert(slime_store_v1_close(conn) == SLIME_DB_OK);
}

static const char *g_kill_stage = NULL;

static void kill_barrier_cb(void *ctx, slime_store_handle_t conn, slime_store_handle_t tx, const char *stage) {
    (void)ctx; (void)conn; (void)tx;
    if (g_kill_stage && strcmp(stage, g_kill_stage) == 0) {
        _exit(99);
    }
}

/* Generic transaction runner driven via `slime_store_v1_*` + `slime_store_v1_barrier`. */
static int run_order(
    const char *db_path,
    int64_t id,
    int64_t sku,
    int64_t qty,
    const char *kill_at,
    char *out_buf,
    size_t out_cap
) {
    slime_store_handle_t conn = 0, tx = 0, st = 0, rows = 0;
    assert(slime_store_v1_open(db_path, 0, &conn) == SLIME_DB_OK);
    g_kill_stage = kill_at;
    assert(slime_store_v1_set_barrier(conn, kill_barrier_cb, NULL) == SLIME_DB_OK);

    assert(slime_store_v1_begin_immediate(conn, 0, &tx) == SLIME_DB_OK);

    assert(slime_store_v1_prepare(conn, "SELECT sku, qty, response FROM receipts WHERE id=?1;", &st) == SLIME_DB_OK);
    assert(slime_store_v1_bind_i64(st, 1, id) == SLIME_DB_OK);
    assert(slime_store_v1_query_owned(st, 0, &rows) == SLIME_DB_OK);
    assert(slime_store_v1_finalize(st) == SLIME_DB_OK);
    uint32_t rc_n = 0;
    assert(slime_store_v1_rows_row_count(rows, &rc_n) == SLIME_DB_OK);
    if (rc_n == 1u) {
        int64_t psku = 0, pqty = 0;
        const uint8_t *resp = NULL;
        size_t rlen = 0;
        assert(slime_store_v1_rows_cell_i64(rows, 0, 0, &psku) == SLIME_DB_OK);
        assert(slime_store_v1_rows_cell_i64(rows, 0, 1, &pqty) == SLIME_DB_OK);
        assert(slime_store_v1_rows_cell_bytes(rows, 0, 2, &resp, &rlen) == SLIME_DB_OK);
        int status = (psku == sku && pqty == qty) ? 201 : 409;
        if (status == 201) {
            assert(rlen < out_cap);
            memcpy(out_buf, resp, rlen);
            out_buf[rlen] = '\0';
        }
        assert(slime_store_v1_rows_free(rows) == SLIME_DB_OK);
        assert(slime_store_v1_rollback(tx) == SLIME_DB_OK);
        assert(slime_store_v1_close(conn) == SLIME_DB_OK);
        return status;
    }
    assert(slime_store_v1_rows_free(rows) == SLIME_DB_OK);

    int64_t stock = 0, reserved = 0, ledger = 0;
    assert(slime_store_v1_prepare(conn, "SELECT stock, reserved, ledger FROM balance WHERE id=1;", &st) == SLIME_DB_OK);
    assert(slime_store_v1_query_owned(st, 0, &rows) == SLIME_DB_OK);
    assert(slime_store_v1_finalize(st) == SLIME_DB_OK);
    assert(slime_store_v1_rows_cell_i64(rows, 0, 0, &stock) == SLIME_DB_OK);
    assert(slime_store_v1_rows_cell_i64(rows, 0, 1, &reserved) == SLIME_DB_OK);
    assert(slime_store_v1_rows_cell_i64(rows, 0, 2, &ledger) == SLIME_DB_OK);
    assert(slime_store_v1_rows_free(rows) == SLIME_DB_OK);
    if (sku != 101 || qty <= 0 || qty > stock) {
        assert(slime_store_v1_rollback(tx) == SLIME_DB_OK);
        assert(slime_store_v1_close(conn) == SLIME_DB_OK);
        return 409;
    }

    int64_t new_stock = stock - qty;
    int64_t new_ledger = ledger + qty * 1500;
    int n = snprintf(out_buf, out_cap,
        "{\"order\":{\"id\":%lld,\"sku\":%lld,\"qty\":%lld},\"amount\":%lld,\"balance\":{\"stock\":%lld,\"reserved\":%lld,\"ledger\":%lld}}",
        (long long)id, (long long)sku, (long long)qty, (long long)(qty * 1500),
        (long long)new_stock, (long long)reserved, (long long)new_ledger);
    assert(n > 0 && (size_t)n < out_cap);

    assert(slime_store_v1_prepare(conn, "INSERT INTO receipts VALUES(?1, ?2, ?3, ?4);", &st) == SLIME_DB_OK);
    assert(slime_store_v1_bind_i64(st, 1, id) == SLIME_DB_OK);
    assert(slime_store_v1_bind_i64(st, 2, sku) == SLIME_DB_OK);
    assert(slime_store_v1_bind_i64(st, 3, qty) == SLIME_DB_OK);
    assert(slime_store_v1_bind_blob(st, 4, (const uint8_t *)out_buf, (size_t)n) == SLIME_DB_OK);
    assert(slime_store_v1_stmt_exec(st, 0, NULL) == SLIME_DB_OK);
    assert(slime_store_v1_finalize(st) == SLIME_DB_OK);

    assert(slime_store_v1_barrier(conn, tx, "after_receipt") == SLIME_DB_OK);

    assert(slime_store_v1_prepare(conn, "UPDATE balance SET stock=?1, reserved=?2, ledger=?3 WHERE id=1;", &st) == SLIME_DB_OK);
    assert(slime_store_v1_bind_i64(st, 1, new_stock) == SLIME_DB_OK);
    assert(slime_store_v1_bind_i64(st, 2, reserved) == SLIME_DB_OK);
    assert(slime_store_v1_bind_i64(st, 3, new_ledger) == SLIME_DB_OK);
    assert(slime_store_v1_stmt_exec(st, 0, NULL) == SLIME_DB_OK);
    assert(slime_store_v1_finalize(st) == SLIME_DB_OK);

    assert(slime_store_v1_commit(tx) == SLIME_DB_OK);
    assert(slime_store_v1_close(conn) == SLIME_DB_OK);
    return 201;
}

static void verify_db_state(const char *db_path, int64_t exp_stock, int64_t exp_reserved, int64_t exp_ledger, int64_t exp_receipts) {
    slime_store_handle_t conn = 0, st = 0, rows = 0;
    assert(slime_store_v1_open(db_path, 0, &conn) == SLIME_DB_OK);
    assert(slime_store_v1_prepare(conn, "SELECT stock, reserved, ledger FROM balance WHERE id=1;", &st) == SLIME_DB_OK);
    assert(slime_store_v1_query_owned(st, 0, &rows) == SLIME_DB_OK);
    assert(slime_store_v1_finalize(st) == SLIME_DB_OK);
    int64_t s = 0, r = 0, l = 0, rc = 0;
    assert(slime_store_v1_rows_cell_i64(rows, 0, 0, &s) == SLIME_DB_OK);
    assert(slime_store_v1_rows_cell_i64(rows, 0, 1, &r) == SLIME_DB_OK);
    assert(slime_store_v1_rows_cell_i64(rows, 0, 2, &l) == SLIME_DB_OK);
    assert(slime_store_v1_rows_free(rows) == SLIME_DB_OK);
    assert(s == exp_stock && r == exp_reserved && l == exp_ledger);

    assert(slime_store_v1_prepare(conn, "SELECT COUNT(*) FROM receipts;", &st) == SLIME_DB_OK);
    assert(slime_store_v1_query_owned(st, 0, &rows) == SLIME_DB_OK);
    assert(slime_store_v1_finalize(st) == SLIME_DB_OK);
    assert(slime_store_v1_rows_cell_i64(rows, 0, 0, &rc) == SLIME_DB_OK);
    assert(slime_store_v1_rows_free(rows) == SLIME_DB_OK);
    assert(rc == exp_receipts);
    assert(slime_store_v1_close(conn) == SLIME_DB_OK);
}

extern char **environ;

static void test_five_barrier_crash_reopen(char *program) {
    const char *barriers[] = { "before_begin", "after_begin", "after_receipt", "before_commit", "after_commit" };
    const char *exp_a = "{\"order\":{\"id\":1,\"sku\":101,\"qty\":3},\"amount\":4500,\"balance\":{\"stock\":7,\"reserved\":0,\"ledger\":4500}}";
    for (int i = 0; i < 5; ++i) {
        char path[256];
        snprintf(path, sizeof(path), "/tmp/slime_store_barrier_%s_%ld.db", barriers[i], (long)getpid());
        unlink(path);
        slime_store_handle_t conn = 0;
        assert(slime_store_v1_open(path, 0, &conn) == SLIME_DB_OK);
        assert(slime_store_v1_exec_sql(
            conn,
            "CREATE TABLE balance(id INTEGER PRIMARY KEY, stock INTEGER NOT NULL, reserved INTEGER NOT NULL, ledger INTEGER NOT NULL);"
            "INSERT INTO balance VALUES(1, 10, 0, 0);"
            "CREATE TABLE receipts(id INTEGER PRIMARY KEY, sku INTEGER NOT NULL, qty INTEGER NOT NULL, response BLOB NOT NULL);",
            0, NULL
        ) == SLIME_DB_OK);
        assert(slime_store_v1_close(conn) == SLIME_DB_OK);

        /* SQLite may enter OS logging when it opens a database. Run the
         * order in a fresh process, never between fork and exec. */
        char *args[] = {program, "--crash-order", path, (char *)barriers[i], NULL};
        pid_t pid;
        assert(posix_spawnp(&pid, program, NULL, NULL, args, environ) == 0);
        int status = 0;
        assert(waitpid(pid, &status, 0) == pid);
        if (!WIFEXITED(status) || WEXITSTATUS(status) != 99) {
            fprintf(stderr, "crash barrier %s: child %ld status=%d\n", barriers[i], (long)pid, status);
            abort();
        }

        bool committed_a = strcmp(barriers[i], "after_commit") == 0;
        verify_db_state(path, committed_a ? 7 : 10, 0, committed_a ? 4500 : 0, committed_a ? 1 : 0);

        char buf[256];
        if (!committed_a) {
            assert(run_order(path, 1, 101, 3, NULL, buf, sizeof(buf)) == 201);
            assert(strcmp(buf, exp_a) == 0);
        }
        assert(run_order(path, 2, 101, 2, NULL, buf, sizeof(buf)) == 201);
        assert(run_order(path, 1, 101, 3, NULL, buf, sizeof(buf)) == 201);
        assert(strcmp(buf, exp_a) == 0); /* Original receipt showing stock 7 */
        assert(run_order(path, 1, 101, 4, NULL, buf, sizeof(buf)) == 409);
        verify_db_state(path, 5, 0, 7500, 2);

        unlink(path);
        char aux[512];
        snprintf(aux, sizeof(aux), "%s-wal", path); unlink(aux);
        snprintf(aux, sizeof(aux), "%s-shm", path); unlink(aux);
    }
}

static bool never_full(void) { return false; }
static bool all_public_col(const char *name) { (void)name; return true; }

static void test_user_version_rollback_invalidates_cache(void) {
    char path[256];
    snprintf(path, sizeof(path), "/tmp/slime_store_uver_rb_%ld.db", (long)getpid());
    unlink(path);
    slime_store_handle_t conn = 0, tx = 0;
    assert(slime_store_v1_open(path, 0, &conn) == SLIME_DB_OK);
    assert(slime_store_v1_exec_sql(
        conn, "CREATE TABLE items(id INTEGER PRIMARY KEY, val TEXT); INSERT INTO items VALUES(1, 'seed');",
        0, NULL) == SLIME_DB_OK);
    rec_log_t log = {0};
    assert(slime_store_v1_set_native_recorder(conn, on_record, &log, 4096u, never_full, all_public_col) == SLIME_DB_OK);

    /* Uncommitted PRAGMA user_version=7 is observed inside tx1, then rolled back. */
    assert(slime_store_v1_begin_immediate(conn, 0, &tx) == SLIME_DB_OK);
    assert(slime_store_v1_exec_sql(conn, "PRAGMA user_version = 7;", 0, NULL) == SLIME_DB_OK);
    assert(slime_store_v1_exec_sql(conn, "INSERT INTO items VALUES(2, 'tmp');", 0, NULL) == SLIME_DB_OK);
    assert(log.saw_prestate && log.prestate_user_ver == 7u);
    assert(slime_store_v1_rollback(tx) == SLIME_DB_OK);

    /* tx2 must not inherit the rolled-back uncommitted user_version=7. */
    log.saw_prestate = false;
    log.prestate_user_ver = 999u;
    assert(slime_store_v1_begin_immediate(conn, 0, &tx) == SLIME_DB_OK);
    assert(slime_store_v1_exec_sql(conn, "INSERT INTO items VALUES(3, 'real');", 0, NULL) == SLIME_DB_OK);
    assert(log.saw_prestate && log.prestate_user_ver == 0u);
    assert(slime_store_v1_commit(tx) == SLIME_DB_OK);

    /* Autocommit PRAGMA user_version=42 must invalidate the cached user_version. */
    assert(slime_store_v1_exec_sql(conn, "PRAGMA user_version = 42;", 0, NULL) == SLIME_DB_OK);
    log.saw_prestate = false;
    log.prestate_user_ver = 999u;
    assert(slime_store_v1_begin_immediate(conn, 0, &tx) == SLIME_DB_OK);
    assert(slime_store_v1_exec_sql(conn, "INSERT INTO items VALUES(4, 'auto');", 0, NULL) == SLIME_DB_OK);
    assert(log.saw_prestate && log.prestate_user_ver == 42u);
    assert(slime_store_v1_commit(tx) == SLIME_DB_OK);

    /* Repeated SLMP v2 ref prestates must reuse scratch with zero leaks. */
    slime_store_handle_t sel = 0;
    assert(slime_store_v1_prepare(conn, "SELECT val FROM items WHERE id=1;", &sel) == SLIME_DB_OK);
    for (int i = 0; i < 16; i++) {
        slime_store_handle_t rows = 0;
        log.saw_prestate = false;
        log.prestate_user_ver = 999u;
        assert(slime_store_v1_begin_immediate(conn, 0, &tx) == SLIME_DB_OK);
        assert(slime_store_v1_query_owned(sel, 0, &rows) == SLIME_DB_OK);
        assert(slime_store_v1_rows_free(rows) == SLIME_DB_OK);
        assert(log.saw_prestate && log.prestate_user_ver == 42u);
        assert(slime_store_v1_rollback(tx) == SLIME_DB_OK);
    }
    assert(slime_store_v1_finalize(sel) == SLIME_DB_OK);

    assert(slime_store_v1_close(conn) == SLIME_DB_OK);
    unlink(path);
    char aux[512];
    snprintf(aux, sizeof(aux), "%s-wal", path); unlink(aux);
    snprintf(aux, sizeof(aux), "%s-shm", path); unlink(aux);
}

static const char *SWEEP_SQL_INLINE =
    "SELECT 1 AS a, 2.5 AS b, 'text' AS c, x'0102' AS d "
    "UNION ALL SELECT 2, 3.5, 'more', NULL ORDER BY a;";
static const char *SWEEP_SQL_ALLOC =
    "SELECT 1 AS a, 'two' AS b, x'03' AS c, 4.5 AS d, NULL AS e "
    "UNION ALL SELECT 2, 'six', x'0708', 8.5, 'nine' ORDER BY a;";

static void verify_sweep_rows(slime_store_handle_t rows, uint32_t cols) {
    uint32_t rc = 0u, cc = 0u;
    assert(slime_store_v1_rows_row_count(rows, &rc) == SLIME_DB_OK && rc == 2u);
    assert(slime_store_v1_rows_col_count(rows, &cc) == SLIME_DB_OK && cc == cols);
    int64_t a0 = 0, a1 = 0;
    assert(slime_store_v1_rows_cell_i64(rows, 0u, 0u, &a0) == SLIME_DB_OK && a0 == 1);
    assert(slime_store_v1_rows_cell_i64(rows, 1u, 0u, &a1) == SLIME_DB_OK && a1 == 2);
    if (cols == 4u) {
        double b0 = 0.0, b1 = 0.0;
        uint8_t t = 0;
        const uint8_t *p = NULL;
        size_t len = 0u;
        assert(slime_store_v1_rows_cell_f64(rows, 0u, 1u, &b0) == SLIME_DB_OK && b0 == 2.5);
        assert(slime_store_v1_rows_cell_f64(rows, 1u, 1u, &b1) == SLIME_DB_OK && b1 == 3.5);
        assert(slime_store_v1_rows_cell_bytes(rows, 0u, 2u, &p, &len) == SLIME_DB_OK);
        assert(len == 4u && memcmp(p, "text", 4u) == 0);
        assert(slime_store_v1_rows_cell_bytes(rows, 0u, 3u, &p, &len) == SLIME_DB_OK);
        assert(len == 2u && p[0] == 1u && p[1] == 2u);
        assert(slime_store_v1_rows_cell_type(rows, 1u, 3u, &t) == SLIME_DB_OK);
        assert(t == SLIME_DB_VAL_NULL);
    } else {
        const uint8_t *p = NULL;
        size_t len = 0u;
        uint8_t t = 0;
        assert(slime_store_v1_rows_cell_bytes(rows, 0u, 1u, &p, &len) == SLIME_DB_OK);
        assert(len == 3u && memcmp(p, "two", 3u) == 0);
        assert(slime_store_v1_rows_cell_bytes(rows, 1u, 1u, &p, &len) == SLIME_DB_OK);
        assert(len == 3u && memcmp(p, "six", 3u) == 0);
        assert(slime_store_v1_rows_cell_bytes(rows, 1u, 4u, &p, &len) == SLIME_DB_OK);
        assert(len == 4u && memcmp(p, "nine", 4u) == 0);
        assert(slime_store_v1_rows_cell_type(rows, 0u, 4u, &t) == SLIME_DB_OK);
        assert(t == SLIME_DB_VAL_NULL);
    }
}

static slime_store_handle_t open_sweep_query(const char *sql, slime_store_handle_t *out_stmt) {
    slime_store_handle_t conn = 0;
    assert(slime_store_v1_open(":memory:", 0, &conn) == SLIME_DB_OK);
    assert(slime_store_v1_prepare(conn, sql, out_stmt) == SLIME_DB_OK);
    return conn;
}

static void sweep_alloc_failures(const char *sql, uint32_t cols, bool cache_meta) {
    uint32_t baseline = 0u;
    {
        slime_store_handle_t stmt = 0;
        slime_store_handle_t conn = open_sweep_query(sql, &stmt);
        if (cache_meta) {
            slime_store_handle_t rows = 0;
            assert(slime_store_v1_query_owned(stmt, 0, &rows) == SLIME_DB_OK);
            assert(slime_store_v1_rows_free(rows) == SLIME_DB_OK);
        }
        slime_store_v1_test_reset_fault_counters();
        slime_store_handle_t rows = 0;
        assert(slime_store_v1_query_owned(stmt, 0, &rows) == SLIME_DB_OK);
        baseline = slime_store_v1_test_alloc_count();
        assert(baseline > 0u);
        verify_sweep_rows(rows, cols);
        assert(slime_store_v1_rows_free(rows) == SLIME_DB_OK);
        slime_store_v1_test_reset_fault_counters();
        assert(slime_store_v1_finalize(stmt) == SLIME_DB_OK);
        assert(slime_store_v1_close(conn) == SLIME_DB_OK);
    }
    for (uint32_t n = 1u; n <= baseline; ++n) {
        slime_store_handle_t stmt = 0;
        slime_store_handle_t conn = open_sweep_query(sql, &stmt);
        if (cache_meta) {
            slime_store_handle_t rows = 0;
            assert(slime_store_v1_query_owned(stmt, 0, &rows) == SLIME_DB_OK);
            assert(slime_store_v1_rows_free(rows) == SLIME_DB_OK);
        }
        slime_store_handle_t rows = 0x12345678ULL;
        slime_store_v1_test_fail_alloc_at(n);
        int rc = slime_store_v1_query_owned(stmt, 0, &rows);
        uint32_t seen = slime_store_v1_test_alloc_count();
        slime_store_v1_test_reset_fault_counters();
        assert(seen >= n);
        assert(rc != SLIME_DB_OK);
        assert(rows == SLIME_STORE_HANDLE_INVALID);
        int db_err = SLIME_DB_OK, ext_err = 0;
        char msg[256];
        assert(slime_store_v1_last_error(conn, &db_err, &ext_err, msg, sizeof(msg)) == SLIME_DB_OK);
        assert(db_err == SLIME_DB_ERR_OTHER && ext_err == SQLITE_NOMEM);

        rows = 0;
        assert(slime_store_v1_query_owned(stmt, 0, &rows) == SLIME_DB_OK);
        verify_sweep_rows(rows, cols);
        assert(slime_store_v1_rows_free(rows) == SLIME_DB_OK);
        assert(slime_store_v1_finalize(stmt) == SLIME_DB_OK);
        assert(slime_store_v1_close(conn) == SLIME_DB_OK);
    }
}

static void sweep_sqlite_failures(const char *sql, uint32_t cols, bool cache_meta) {
    uint32_t baseline = 0u;
    {
        slime_store_handle_t stmt = 0;
        slime_store_handle_t conn = open_sweep_query(sql, &stmt);
        if (cache_meta) {
            slime_store_handle_t rows = 0;
            assert(slime_store_v1_query_owned(stmt, 0, &rows) == SLIME_DB_OK);
            assert(slime_store_v1_rows_free(rows) == SLIME_DB_OK);
        }
        slime_store_v1_test_reset_fault_counters();
        slime_store_handle_t rows = 0;
        assert(slime_store_v1_query_owned(stmt, 0, &rows) == SLIME_DB_OK);
        baseline = slime_store_v1_test_sqlite_count();
        assert(baseline > 0u);
        verify_sweep_rows(rows, cols);
        assert(slime_store_v1_rows_free(rows) == SLIME_DB_OK);
        slime_store_v1_test_reset_fault_counters();
        assert(slime_store_v1_finalize(stmt) == SLIME_DB_OK);
        assert(slime_store_v1_close(conn) == SLIME_DB_OK);
    }
    for (uint32_t n = 1u; n <= baseline; ++n) {
        slime_store_handle_t stmt = 0;
        slime_store_handle_t conn = open_sweep_query(sql, &stmt);
        if (cache_meta) {
            slime_store_handle_t rows = 0;
            assert(slime_store_v1_query_owned(stmt, 0, &rows) == SLIME_DB_OK);
            assert(slime_store_v1_rows_free(rows) == SLIME_DB_OK);
        }
        slime_store_handle_t rows = 0x12345678ULL;
        slime_store_v1_test_fail_sqlite_at(n);
        int rc = slime_store_v1_query_owned(stmt, 0, &rows);
        uint32_t seen = slime_store_v1_test_sqlite_count();
        slime_store_v1_test_reset_fault_counters();
        assert(seen >= n);
        assert(rc != SLIME_DB_OK);
        assert(rows == SLIME_STORE_HANDLE_INVALID);
        int db_err = SLIME_DB_OK, ext_err = 0;
        char msg[256];
        assert(slime_store_v1_last_error(conn, &db_err, &ext_err, msg, sizeof(msg)) == SLIME_DB_OK);
        assert(db_err != SLIME_DB_OK);

        rows = 0;
        assert(slime_store_v1_query_owned(stmt, 0, &rows) == SLIME_DB_OK);
        verify_sweep_rows(rows, cols);
        assert(slime_store_v1_rows_free(rows) == SLIME_DB_OK);
        assert(slime_store_v1_finalize(stmt) == SLIME_DB_OK);
        assert(slime_store_v1_close(conn) == SLIME_DB_OK);
    }
}

static void test_query_row_fault_sweep(void) {
    const char *queries[] = { SWEEP_SQL_INLINE, SWEEP_SQL_ALLOC };
    const uint32_t cols[] = { 4u, 5u };
    for (size_t i = 0u; i < 2u; ++i) {
        sweep_alloc_failures(queries[i], cols[i], false);
        sweep_alloc_failures(queries[i], cols[i], true);
        sweep_sqlite_failures(queries[i], cols[i], false);
        sweep_sqlite_failures(queries[i], cols[i], true);
    }

    slime_store_handle_t stmt = 0;
    slime_store_handle_t conn = open_sweep_query(SWEEP_SQL_INLINE, &stmt);
    slime_store_v1_test_reset_fault_counters();
    slime_store_v1_test_fail_next_handle_alloc();
    slime_store_handle_t rows = 0x12345678ULL;
    assert(slime_store_v1_query_owned(stmt, 0, &rows) == SLIME_DB_ERR_OTHER);
    assert(rows == SLIME_STORE_HANDLE_INVALID);
    int db_err = SLIME_DB_OK, ext_err = 0;
    char msg[256];
    assert(slime_store_v1_last_error(conn, &db_err, &ext_err, msg, sizeof(msg)) == SLIME_DB_OK);
    assert(db_err == SLIME_DB_ERR_OTHER && ext_err == SQLITE_NOMEM);
    slime_store_v1_test_reset_fault_counters();
    rows = 0;
    assert(slime_store_v1_query_owned(stmt, 0, &rows) == SLIME_DB_OK);
    verify_sweep_rows(rows, 4u);
    assert(slime_store_v1_rows_free(rows) == SLIME_DB_OK);
    assert(slime_store_v1_finalize(stmt) == SLIME_DB_OK);
    assert(slime_store_v1_close(conn) == SLIME_DB_OK);
}

static const char *SWEEP20_SQL =
    "WITH RECURSIVE t(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM t WHERE i<20) "
    "SELECT 'r' || i AS a, zeroblob(2) AS b, i AS c FROM t ORDER BY i;";

static void verify_sweep20_rows(slime_store_handle_t rows) {
    uint32_t rc = 0u, cc = 0u;
    assert(slime_store_v1_rows_row_count(rows, &rc) == SLIME_DB_OK && rc == 20u);
    assert(slime_store_v1_rows_col_count(rows, &cc) == SLIME_DB_OK && cc == 3u);
    const uint8_t *p = NULL;
    size_t n = 0u;
    assert(slime_store_v1_rows_cell_bytes(rows, 19u, 0u, &p, &n) == SLIME_DB_OK);
    assert(n == 3u && memcmp(p, "r20", 3u) == 0);
    int64_t c = 0;
    assert(slime_store_v1_rows_cell_i64(rows, 19u, 2u, &c) == SLIME_DB_OK && c == 20);
}

static void test_query_row_multirow_fault_sweep(void) {
    uint32_t alloc_base = 0u, sqlite_base = 0u;
    {
        slime_store_handle_t conn = 0, stmt = 0, rows = 0;
        assert(slime_store_v1_open(":memory:", 0, &conn) == SLIME_DB_OK);
        assert(slime_store_v1_prepare(conn, SWEEP20_SQL, &stmt) == SLIME_DB_OK);
        slime_store_v1_test_reset_fault_counters();
        assert(slime_store_v1_query_owned(stmt, 0, &rows) == SLIME_DB_OK);
        alloc_base = slime_store_v1_test_alloc_count();
        verify_sweep20_rows(rows);
        assert(slime_store_v1_rows_free(rows) == SLIME_DB_OK);
        slime_store_v1_test_reset_fault_counters();
        assert(slime_store_v1_query_owned(stmt, 0, &rows) == SLIME_DB_OK);
        sqlite_base = slime_store_v1_test_sqlite_count();
        assert(slime_store_v1_rows_free(rows) == SLIME_DB_OK);
        slime_store_v1_test_reset_fault_counters();
        assert(slime_store_v1_finalize(stmt) == SLIME_DB_OK);
        assert(slime_store_v1_close(conn) == SLIME_DB_OK);
    }
    assert(alloc_base >= 40u && sqlite_base >= 100u);
    for (unsigned mode = 0u; mode < 2u; ++mode) {
        uint32_t base = mode == 0u ? alloc_base : sqlite_base;
        for (uint32_t n = 1u; n <= base; ++n) {
            slime_store_handle_t conn = 0, stmt = 0, rows = 0x12345678ULL;
            assert(slime_store_v1_open(":memory:", 0, &conn) == SLIME_DB_OK);
            assert(slime_store_v1_prepare(conn, SWEEP20_SQL, &stmt) == SLIME_DB_OK);
            if (mode == 0u) slime_store_v1_test_fail_alloc_at(n);
            else slime_store_v1_test_fail_sqlite_at(n);
            int rc = slime_store_v1_query_owned(stmt, 0, &rows);
            slime_store_v1_test_reset_fault_counters();
            assert(rc == SLIME_DB_ERR_OTHER);
            assert(rows == SLIME_STORE_HANDLE_INVALID);
            int db_err = SLIME_DB_OK, ext_err = 0;
            char msg[256];
            assert(slime_store_v1_last_error(conn, &db_err, &ext_err, msg, sizeof(msg)) == SLIME_DB_OK);
            assert(db_err == SLIME_DB_ERR_OTHER && ext_err == SQLITE_NOMEM);
            rows = 0;
            assert(slime_store_v1_query_owned(stmt, 0, &rows) == SLIME_DB_OK);
            verify_sweep20_rows(rows);
            assert(slime_store_v1_rows_free(rows) == SLIME_DB_OK);
            assert(slime_store_v1_finalize(stmt) == SLIME_DB_OK);
            assert(slime_store_v1_close(conn) == SLIME_DB_OK);
        }
    }
    {
        slime_store_handle_t stmt = 0;
        slime_store_handle_t conn = open_sweep_query(SWEEP20_SQL, &stmt);
        slime_store_v1_test_reset_fault_counters();
        slime_store_v1_test_fail_next_handle_alloc();
        slime_store_handle_t rows = 0x12345678ULL;
        assert(slime_store_v1_query_owned(stmt, 0, &rows) == SLIME_DB_ERR_OTHER);
        assert(rows == SLIME_STORE_HANDLE_INVALID);
        int db_err = SLIME_DB_OK, ext_err = 0;
        char msg[256];
        assert(slime_store_v1_last_error(conn, &db_err, &ext_err, msg, sizeof(msg)) == SLIME_DB_OK);
        assert(db_err == SLIME_DB_ERR_OTHER && ext_err == SQLITE_NOMEM);
        slime_store_v1_test_reset_fault_counters();
        rows = 0;
        assert(slime_store_v1_query_owned(stmt, 0, &rows) == SLIME_DB_OK);
        verify_sweep20_rows(rows);
        assert(slime_store_v1_rows_free(rows) == SLIME_DB_OK);
        assert(slime_store_v1_finalize(stmt) == SLIME_DB_OK);
        assert(slime_store_v1_close(conn) == SLIME_DB_OK);
    }
}

int main(int argc, char **argv) {
    if (argc == 4 && !strcmp(argv[1], "--crash-order")) {
        char tmp[256];
        (void)run_order(argv[2], 1, 101, 3, argv[3], tmp, sizeof(tmp));
        return 1; /* Only the barrier callback may exit with 99. */
    }
    assert(argc == 1);
    test_prestate_and_fault_matrix();
    test_fresh_snapshots();
    test_version_read_failure();
    test_cell_encoding();
    test_empty_table_budget();
    test_commit_evidence(237, false);
    test_commit_evidence(238, false);
    test_commit_evidence(239, false);
    test_commit_evidence(160, false);
    test_commit_evidence(0, false);
    test_commit_evidence(0, true);
    test_table_discovery();
    test_exec_sql_recording_and_gap();
    test_user_version_rollback_invalidates_cache();
    test_concurrent_close_cleanup_and_cancel_interrupt();
    test_five_barrier_crash_reopen(argv[0]);
    test_query_row_fault_sweep();
    test_query_row_multirow_fault_sweep();
    printf("slime-rt-store recording/prestate + fault matrix + 5-barrier crash-reopen tests PASS\n");
    return 0;
}
