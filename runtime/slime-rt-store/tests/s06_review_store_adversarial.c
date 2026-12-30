/* Independent blind adversarial C test for S06 (`runtime/slime-rt-store`).
 * Compile with: -DSLIME_STORE_RECORDING -DSLIME_STORE_FAULT_INJECT -lsqlite3 -lpthread
 */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include "../slime_store.h"

#include <assert.h>
#include <pthread.h>
#include <sqlite3.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

extern uint32_t slime_cap_db_open(const uint8_t *path, uint64_t len, uint64_t dl, uint64_t *out_conn);
extern uint32_t slime_cap_db_dbconn_close(uint64_t conn);
void slime_runtime_record_attach_db(uint64_t conn) { (void)conn; }

typedef struct {
    uint64_t intent_count;
    uint64_t last_intent_schema;
    uint64_t last_intent_user;
    uint64_t last_intent_len;
    uint8_t *last_intent_payload;
    uint64_t outcome_count;
    uint8_t last_outcome;
    uint64_t gap_count;
    bool saw_secret;
} rec_state_t;

static uint32_t rd_u32_le(const uint8_t *p) {
    return (uint32_t)p[0] | ((uint32_t)p[1] << 8) | ((uint32_t)p[2] << 16) | ((uint32_t)p[3] << 24);
}

static bool buf_contains(const uint8_t *hay, size_t hlen, const char *needle) {
    size_t nlen = strlen(needle);
    if (nlen == 0 || hlen < nlen) return false;
    for (size_t i = 0; i + nlen <= hlen; ++i) {
        if (memcmp(hay + i, needle, nlen) == 0) return true;
    }
    return false;
}

static void on_rec(void *ctx, const slime_store_record_event_t *ev) {
    rec_state_t *st = (rec_state_t *)ctx;
    if (ev->payload && buf_contains(ev->payload, ev->payload_len, "TOP_SECRET_TOKEN_XYZ")) {
        st->saw_secret = true;
    }
    if (ev->detail && strstr(ev->detail, "TOP_SECRET_TOKEN_XYZ")) {
        st->saw_secret = true;
    }
    if (ev->event_kind == SLIME_STORE_EV_TX_COMMIT_INTENT) {
        st->intent_count++;
        st->last_intent_schema = ev->schema_version;
        st->last_intent_user = ev->user_version;
        free(st->last_intent_payload);
        st->last_intent_payload = NULL;
        st->last_intent_len = ev->payload_len;
        if (ev->payload && ev->payload_len > 0) {
            st->last_intent_payload = (uint8_t *)malloc(ev->payload_len);
            assert(st->last_intent_payload != NULL);
            memcpy(st->last_intent_payload, ev->payload, ev->payload_len);
        }
    } else if (ev->event_kind == SLIME_STORE_EV_TX_OUTCOME) {
        st->outcome_count++;
        st->last_outcome = ev->outcome;
    } else if (ev->event_kind == SLIME_STORE_EV_RECORD_GAP) {
        st->gap_count++;
    }
}

static bool never_full(void) { return false; }
static bool redact_secret_col(const char *col) { return strcmp(col, "secret") != 0; }

static void unlink_db(const char *base) {
    char buf[512];
    unlink(base);
    snprintf(buf, sizeof(buf), "%s-wal", base);
    unlink(buf);
    snprintf(buf, sizeof(buf), "%s-shm", base);
    unlink(buf);
}

static int64_t reader_scalar_i64(const char *path, const char *sql) {
    sqlite3 *db = NULL;
    assert(sqlite3_open_v2(path, &db, SQLITE_OPEN_READONLY, NULL) == SQLITE_OK);
    sqlite3_stmt *s = NULL;
    assert(sqlite3_prepare_v2(db, sql, -1, &s, NULL) == SQLITE_OK);
    int rc = sqlite3_step(s);
    assert(rc == SQLITE_ROW);
    int64_t v = sqlite3_column_int64(s, 0);
    sqlite3_finalize(s);
    sqlite3_close(db);
    return v;
}

static void reader_check_durability(const char *path) {
    sqlite3 *db = NULL;
    assert(sqlite3_open_v2(path, &db, SQLITE_OPEN_READONLY, NULL) == SQLITE_OK);
    sqlite3_stmt *s = NULL;
    assert(sqlite3_prepare_v2(db, "PRAGMA journal_mode;", -1, &s, NULL) == SQLITE_OK);
    assert(sqlite3_step(s) == SQLITE_ROW);
    assert(strcmp((const char *)sqlite3_column_text(s, 0), "wal") == 0);
    sqlite3_finalize(s);
    assert(sqlite3_prepare_v2(db, "PRAGMA integrity_check;", -1, &s, NULL) == SQLITE_OK);
    assert(sqlite3_step(s) == SQLITE_ROW);
    assert(strcmp((const char *)sqlite3_column_text(s, 0), "ok") == 0);
    sqlite3_finalize(s);
    sqlite3_close(db);
}

/* C1: Cancellation vs Commit ordering (deterministic + 200 concurrent races). */
typedef struct {
    slime_store_handle_t conn;
    _Atomic int go;
} cancel_ctx_t;

static void *cancel_thread(void *arg) {
    cancel_ctx_t *c = (cancel_ctx_t *)arg;
    while (!atomic_load(&c->go)) {}
    (void)slime_store_v1_set_cancelled(c->conn, true);
    return NULL;
}

static void test_c1_cancel_vs_commit(const char *path) {
    unlink_db(path);
    slime_store_handle_t conn = 0;
    assert(slime_store_v1_open(path, 0, &conn) == SLIME_DB_OK);
    rec_state_t rec = {0};
    assert(slime_store_v1_set_recorder(conn, on_rec, &rec, 0) == SLIME_DB_OK);
    assert(slime_store_v1_exec_sql(conn, "CREATE TABLE t(id INTEGER PRIMARY KEY, v INTEGER NOT NULL);", 0, NULL) == SLIME_DB_OK);

    /* Expired deadline before commit -> TIMED_OUT, rolled back. */
    slime_store_handle_t tx = 0;
    assert(slime_store_v1_begin_immediate(conn, 0, &tx) == SLIME_DB_OK);
    assert(slime_store_v1_exec_sql(conn, "INSERT INTO t VALUES (1, 10);", 0, NULL) == SLIME_DB_OK);
    assert(slime_store_v1_set_busy_deadline(conn, slime_store_v1_monotonic_now_ns() - 1000ULL) == SLIME_DB_OK);
    int crc = slime_store_v1_commit(tx);
    assert(crc == SLIME_DB_ERR_TIMED_OUT);
    assert(rec.last_outcome == SLIME_DB_OUTCOME_ROLLED_BACK);
    assert(reader_scalar_i64(path, "SELECT COUNT(*) FROM t;") == 0);
    assert(slime_store_v1_set_busy_deadline(conn, 0) == SLIME_DB_OK);

    /* 200 concurrent cancel-vs-commit races. */
    int committed = 0, rolled_back = 0, uncertain = 0;
    for (int i = 0; i < 200; ++i) {
        assert(slime_store_v1_set_cancelled(conn, false) == SLIME_DB_OK);
        assert(slime_store_v1_begin_immediate(conn, 0, &tx) == SLIME_DB_OK);
        char sql[96];
        snprintf(sql, sizeof(sql), "INSERT INTO t VALUES (%d, %d);", 100 + i, i);
        int erc = slime_store_v1_exec_sql(conn, sql, 0, NULL);
        assert(erc == SLIME_DB_OK);

        cancel_ctx_t ctx = { conn, 0 };
        pthread_t th;
        assert(pthread_create(&th, NULL, cancel_thread, &ctx) == 0);
        atomic_store(&ctx.go, 1);
        int rc = slime_store_v1_commit(tx);
        pthread_join(th, NULL);

        snprintf(sql, sizeof(sql), "SELECT COUNT(*) FROM t WHERE id=%d;", 100 + i);
        int64_t present = reader_scalar_i64(path, sql);
        if (rc == SLIME_DB_OK) {
            assert(present == 1);
            committed++;
        } else if (rc == SLIME_DB_ERR_CANCELLED) {
            assert(present == 0);
            rolled_back++;
        } else {
            assert(rc == SLIME_DB_ERR_COMMIT_UNCERTAIN);
            assert(present == 0 || present == 1);
            uncertain++;
        }
    }
    reader_check_durability(path);
    free(rec.last_intent_payload);
    assert(slime_store_v1_close(conn) == SLIME_DB_OK);
    printf("PASS C1 cancel_vs_commit (committed=%d rolled_back=%d uncertain=%d)\n",
           committed, rolled_back, uncertain);
}

/* C2: >8 table SLMB eviction check (attacks RECORD_SCAN_SLOTS=8 bug). */
static void test_c2_multi_table_slmb_no_duplicates(const char *path) {
    unlink_db(path);
    slime_store_handle_t conn = 0;
    assert(slime_store_v1_open(path, 0, &conn) == SLIME_DB_OK);
    rec_state_t rec = {0};
    assert(slime_store_v1_set_native_recorder(conn, on_rec, &rec, 0, never_full, redact_secret_col) == SLIME_DB_OK);
    for (int i = 0; i < 12; ++i) {
        char ddl[128];
        snprintf(ddl, sizeof(ddl), "CREATE TABLE tbl_%02d(id INTEGER PRIMARY KEY, val TEXT);", i);
        assert(slime_store_v1_exec_sql(conn, ddl, 0, NULL) == SLIME_DB_OK);
    }
    slime_store_handle_t tx = 0;
    assert(slime_store_v1_begin_immediate(conn, 0, &tx) == SLIME_DB_OK);
    for (int i = 0; i < 12; ++i) {
        char ins[128];
        snprintf(ins, sizeof(ins), "INSERT INTO tbl_%02d VALUES (1, 'row_%02d');", i, i);
        assert(slime_store_v1_exec_sql(conn, ins, 0, NULL) == SLIME_DB_OK);
    }
    assert(slime_store_v1_commit(tx) == SLIME_DB_OK);
    assert(rec.last_intent_payload != NULL && rec.last_intent_len >= 8);
    assert(memcmp(rec.last_intent_payload, "SLMB", 4) == 0);
    uint32_t tbl_count = rd_u32_le(rec.last_intent_payload + 4);
    printf("[C2 probe] tbl_count=%u (expected 12)\n", tbl_count);
    /* Parse each SLMP inside SLMB and verify exact 12 unique table names. */
    size_t pos = 8;
    char names[32][32];
    int seen = 0;
    int dups = 0;
    for (uint32_t i = 0; i < tbl_count; ++i) {
        assert(pos + 4 <= rec.last_intent_len);
        uint32_t slen = rd_u32_le(rec.last_intent_payload + pos);
        pos += 4;
        assert(pos + slen <= rec.last_intent_len);
        const uint8_t *sp = rec.last_intent_payload + pos;
        assert(slen >= 4 && memcmp(sp, "SLMP", 4) == 0);
        uint32_t ver = rd_u32_le(sp + 4);
        size_t off = (ver == 2u) ? (4 + 4 + 8 + 1 + 8 + 8) : (4 + 4 + 8 + 8);
        assert(off + 2 <= slen);
        uint16_t tlen = (uint16_t)sp[off] | ((uint16_t)sp[off + 1] << 8);
        off += 2;
        assert(off + tlen <= slen && tlen < sizeof(names[0]));
        char tname[32];
        memcpy(tname, sp + off, tlen);
        tname[tlen] = '\0';
        printf("  SLMB[%u]: %s (ver=%u)\n", i, tname, ver);
        for (int j = 0; j < seen; ++j) {
            if (strcmp(names[j], tname) == 0) {
                fprintf(stderr, "DEFECT C2: duplicate table '%s' in SLMB commit batch (tbl_count=%u)\n",
                        tname, tbl_count);
                dups++;
            }
        }
        if (seen < 32) strcpy(names[seen++], tname);
        pos += slen;
    }
    assert(pos == rec.last_intent_len);
    free(rec.last_intent_payload);
    assert(slime_store_v1_close(conn) == SLIME_DB_OK);
    if (tbl_count != 12u || dups > 0) {
        fprintf(stderr, "FAIL C2: tbl_count=%u dups=%d\n", tbl_count, dups);
        exit(1);
    }
    printf("PASS C2 multi_table_slmb_no_duplicates (%u unique tables)\n", tbl_count);
}

/* C3: Standalone CREATE TABLE + PRAGMA user_version intent metadata + byte limit gap. */
static void test_c3_intent_versions_and_byte_limits(const char *path) {
    unlink_db(path);
    slime_store_handle_t conn = 0;
    assert(slime_store_v1_open(path, 0, &conn) == SLIME_DB_OK);
    rec_state_t rec = {0};
    /* Standalone recorder (delta_enabled == false). */
    assert(slime_store_v1_set_recorder(conn, on_rec, &rec, 0) == SLIME_DB_OK);

    slime_store_handle_t tx = 0;
    assert(slime_store_v1_begin_immediate(conn, 0, &tx) == SLIME_DB_OK);
    assert(slime_store_v1_exec_sql(conn, "CREATE TABLE only_ddl(id INTEGER PRIMARY KEY);", 0, NULL) == SLIME_DB_OK);
    assert(slime_store_v1_exec_sql(conn, "PRAGMA user_version = 77;", 0, NULL) == SLIME_DB_OK);
    assert(slime_store_v1_commit(tx) == SLIME_DB_OK);

    uint64_t real_schema = 0, real_user = 0;
    assert(slime_store_v1_schema_version(conn, &real_schema) == SLIME_DB_OK);
    assert(slime_store_v1_user_version(conn, &real_user) == SLIME_DB_OK);
    assert(real_user == 77ULL);
    if (rec.last_intent_schema != real_schema || rec.last_intent_user != real_user) {
        fprintf(stderr,
                "DEFECT C3: standalone DDL+PRAGMA TX_COMMIT_INTENT versions stale: "
                "got schema=%llu user=%llu, expected schema=%llu user=%llu\n",
                (unsigned long long)rec.last_intent_schema,
                (unsigned long long)rec.last_intent_user,
                (unsigned long long)real_schema,
                (unsigned long long)real_user);
        free(rec.last_intent_payload);
        slime_store_v1_close(conn);
        exit(1);
    }

    /* Tight byte limit must emit RecordGap instead of silently omitting commit snapshot. */
    rec_state_t lim = {0};
    assert(slime_store_v1_set_recorder(conn, on_rec, &lim, 16) == SLIME_DB_OK);
    assert(slime_store_v1_begin_immediate(conn, 0, &tx) == SLIME_DB_OK);
    assert(slime_store_v1_exec_sql(conn, "INSERT INTO only_ddl VALUES (1);", 0, NULL) == SLIME_DB_OK);
    assert(slime_store_v1_commit(tx) == SLIME_DB_OK);
    assert(lim.gap_count > 0 && lim.last_intent_len == 0);
    free(rec.last_intent_payload);
    free(lim.last_intent_payload);
    assert(slime_store_v1_close(conn) == SLIME_DB_OK);
    puts("PASS C3 intent_versions_and_byte_limits");
}

/* C4/C5: Wrong-kind/stale handles, faults, FK enforcement, and C/Rust canon JSON parity. */
static void test_c4_c5_handles_faults_and_json(const char *path) {
    unlink_db(path);
    slime_store_handle_t conn = 0;
    assert(slime_store_v1_open(path, 0, &conn) == SLIME_DB_OK);
    assert(slime_store_v1_exec_sql(conn,
        "CREATE TABLE p(id INTEGER PRIMARY KEY);"
        "CREATE TABLE c(id INTEGER PRIMARY KEY, pid INTEGER NOT NULL REFERENCES p(id));", 0, NULL) == SLIME_DB_OK);
    /* FK enforcement check. */
    assert(slime_store_v1_exec_sql(conn, "INSERT INTO c VALUES (1, 999);", 0, NULL) == SLIME_DB_ERR_CONSTRAINT);

    slime_store_handle_t tx = 0;
    assert(slime_store_v1_begin_immediate(conn, 0, &tx) == SLIME_DB_OK);
    assert(slime_store_v1_rows_free(tx) == SLIME_DB_ERR_TX_ALREADY_CLOSED);
    assert(slime_store_v1_set_fault(conn, SLIME_STORE_FAULT_COMMIT_UNCERTAIN_COMMITTED, SLIME_DB_OP_COMMIT, 0, false) == SLIME_DB_OK);
    assert(slime_store_v1_exec_sql(conn, "INSERT INTO p VALUES (1);", 0, NULL) == SLIME_DB_OK);
    assert(slime_store_v1_commit(tx) == SLIME_DB_ERR_COMMIT_UNCERTAIN);
    assert(reader_scalar_i64(path, "SELECT COUNT(*) FROM p;") == 1);

    assert(slime_store_v1_begin_immediate(conn, 0, &tx) == SLIME_DB_OK);
    assert(slime_store_v1_set_fault(conn, SLIME_STORE_FAULT_COMMIT_UNCERTAIN_ROLLED_BACK, SLIME_DB_OP_COMMIT, 0, false) == SLIME_DB_OK);
    assert(slime_store_v1_exec_sql(conn, "INSERT INTO p VALUES (2);", 0, NULL) == SLIME_DB_OK);
    assert(slime_store_v1_commit(tx) == SLIME_DB_ERR_COMMIT_UNCERTAIN);
    assert(reader_scalar_i64(path, "SELECT COUNT(*) FROM p;") == 1);

    char out[256];
    size_t olen = 0;
    assert(slime_store_v1_canon_json("{\"a\":1,\"\\u0061\":2}", 18, out, sizeof(out), &olen) == SLIME_DB_ERR_UNIQUE_CONFLICT);
    assert(slime_store_v1_canon_json("{\"b\":2,\"a\":1}", 13, out, sizeof(out), &olen) == SLIME_DB_OK);
    assert(olen == 13 && memcmp(out, "{\"a\":1,\"b\":2}", 13) == 0);
    assert(slime_store_v1_close(conn) == SLIME_DB_OK);
    puts("PASS C4/C5 handles_faults_and_json");
}

/* C6: slime_cap_db grant boundary checks (incl. dir prefix, symlink, equal-to-dir). */
static void test_c6_cap_db_grants(void) {
    char dir[] = "/tmp/s06_grant_XXXXXX";
    assert(mkdtemp(dir) != NULL);
    char grant[300], ok_db[320], evil_dir[320], evil_db[340], link_db[340];
    snprintf(grant, sizeof(grant), "%s/", dir);
    snprintf(ok_db, sizeof(ok_db), "%s/ok.db", dir);
    snprintf(evil_dir, sizeof(evil_dir), "%s_evil", dir);
    mkdir(evil_dir, 0700);
    snprintf(evil_db, sizeof(evil_db), "%s/bad.db", evil_dir);
    snprintf(link_db, sizeof(link_db), "%s/sym.db", dir);
    assert(symlink(evil_db, link_db) == 0);

    setenv("SLIME_GRANT_DB", grant, 1);
    uint64_t h = 0;
    assert(slime_cap_db_open((const uint8_t *)evil_db, strlen(evil_db), 0, &h) == SLIME_DB_ERR_PERMISSION_DENIED);
    assert(slime_cap_db_open((const uint8_t *)link_db, strlen(link_db), 0, &h) == SLIME_DB_ERR_PERMISSION_DENIED);
    assert(slime_cap_db_open((const uint8_t *)"x\0y", 3, 0, &h) == SLIME_DB_ERR_INVALID_SQL);
    assert(slime_cap_db_open((const uint8_t *)ok_db, SIZE_MAX, 0, &h) == SLIME_DB_ERR_INVALID_SQL);
    assert(slime_cap_db_open((const uint8_t *)ok_db, strlen(ok_db), 0, &h) == SLIME_DB_OK);
    assert(slime_cap_db_dbconn_close(h) == SLIME_DB_OK);

    unlink(link_db);
    unlink_db(ok_db);
    rmdir(evil_dir);
    rmdir(dir);
    puts("PASS C6 cap_db_grants");
}

int main(void) {
    char dir[] = "/tmp/s06_rev_c_XXXXXX";
    assert(mkdtemp(dir) != NULL);
    char p1[300], p2[300], p3[300], p4[300];
    snprintf(p1, sizeof(p1), "%s/c1.db", dir);
    snprintf(p2, sizeof(p2), "%s/c2.db", dir);
    snprintf(p3, sizeof(p3), "%s/c3.db", dir);
    snprintf(p4, sizeof(p4), "%s/c4.db", dir);

    test_c1_cancel_vs_commit(p1);
    test_c2_multi_table_slmb_no_duplicates(p2);
    test_c3_intent_versions_and_byte_limits(p3);
    test_c4_c5_handles_faults_and_json(p4);
    test_c6_cap_db_grants();

    unlink_db(p1);
    unlink_db(p2);
    unlink_db(p3);
    unlink_db(p4);
    rmdir(dir);
    puts("PASS s06_review_store_adversarial");
    return 0;
}
