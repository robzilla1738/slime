/* C01 PR-2a proof test covering all previously contract-only slime-rt-store exports.
 * Exercises both nominal round-trips and contract-breaking/error paths under ASan+LSan+UBSan. */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include "../slime_store.h"

#include <assert.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

extern uint32_t slime_cap_db_open(const uint8_t *path, uint64_t len, uint64_t dl, uint64_t *out_conn);
extern uint32_t slime_cap_db_dbconn_set_busy_deadline(uint64_t conn, uint64_t dl);
extern uint32_t slime_cap_db_dbconn_schema_version(uint64_t conn, uint64_t *out_ver);
extern uint32_t slime_cap_db_dbconn_prepare(uint64_t conn, const uint8_t *sql, uint64_t len, uint64_t *out_stmt);
extern uint32_t slime_cap_db_dbconn_close(uint64_t conn);
extern uint32_t slime_cap_db_dbstmt_bind_i64(uint64_t stmt, int32_t idx, int64_t val);
extern uint32_t slime_cap_db_dbstmt_bind_f64(uint64_t stmt, int32_t idx, double val);
extern uint32_t slime_cap_db_dbstmt_bind_text(uint64_t stmt, int32_t idx, const uint8_t *text, uint64_t len);
extern uint32_t slime_cap_db_dbstmt_bind_blob(uint64_t stmt, int32_t idx, const uint8_t *data, uint64_t len);
extern uint32_t slime_cap_db_dbstmt_bind_null(uint64_t stmt, int32_t idx);
extern uint32_t slime_cap_db_dbstmt_exec(uint64_t stmt, uint64_t dl, uint64_t *out_changes);
extern uint32_t slime_cap_db_dbstmt_query(uint64_t stmt, uint64_t dl, uint64_t *out_rows);
extern uint32_t slime_cap_db_dbstmt_finalize(uint64_t stmt);
extern uint32_t slime_cap_db_dbrows_col_count(uint64_t rows);
extern uint32_t slime_cap_db_dbrows_row_count(uint64_t rows);
extern uint32_t slime_cap_db_dbrows_col_name_ptr(uint64_t rows, uint32_t col, const uint8_t **out_ptr, uint64_t *out_len);
extern uint32_t slime_cap_db_dbrows_cell_type(uint64_t rows, uint32_t row, uint32_t col, uint32_t *out_t);
extern uint32_t slime_cap_db_dbrows_cell_i64(uint64_t rows, uint32_t row, uint32_t col, int64_t *out_v);
extern uint32_t slime_cap_db_dbrows_cell_f64(uint64_t rows, uint32_t row, uint32_t col, double *out_v);
extern uint32_t slime_cap_db_dbrows_cell_bytes_ptr(uint64_t rows, uint32_t row, uint32_t col, const uint8_t **out_ptr, uint64_t *out_len);
extern uint32_t slime_cap_db_dbrows_free(uint64_t rows);
extern uint32_t slime_cap_db_canon_json(const uint8_t *input, uint64_t len, uint8_t **out_buf, uint64_t *out_len);
extern void slime_cap_db_free_buf(uint8_t *buf);
extern void slime_cap_db_dbconn_last_error_detail(uint64_t conn, uint8_t *buf, uint64_t cap, uint64_t *out_len);

static void test_raw_sqlite_helpers(void) {
    assert(slime_sqlite_bind_null(NULL, 1) != 0);
    assert(slime_sqlite_reset(NULL) != 0);
    assert(slime_sqlite_col_is_null(NULL, 0));
    assert(slime_sqlite_col_i64(NULL, 0) == 0);
    assert(slime_sqlite_col_f64(NULL, 0) == 0.0);
    size_t len = 99u;
    assert(slime_sqlite_col_text(NULL, 0, &len) == NULL && len == 0u);
    len = 99u;
    assert(slime_sqlite_col_blob(NULL, 0, &len) == NULL && len == 0u);

    slime_sqlite_db_t *db = NULL;
    assert(slime_sqlite_open(":memory:", &db) == 0 && db != NULL);
    assert(slime_sqlite_exec(db, "CREATE TABLE kv(i INTEGER, f REAL, t TEXT, b BLOB, n TEXT);") == 0);

    slime_sqlite_stmt_t *ins = NULL;
    assert(slime_sqlite_prepare(db, "INSERT INTO kv VALUES(?,?,?,?,?);", &ins) == 0);
    const uint8_t raw_blob[4] = { 0xDE, 0xAD, 0x00, 0xEF };
    assert(slime_sqlite_bind_i64(ins, 1, -42) == 0);
    assert(slime_sqlite_bind_f64(ins, 2, 3.25) == 0);
    assert(slime_sqlite_bind_text(ins, 3, "hello", 5) == 0);
    assert(slime_sqlite_bind_blob(ins, 4, raw_blob, sizeof(raw_blob)) == 0);
    assert(slime_sqlite_bind_null(ins, 5) == 0);
    assert(slime_sqlite_step(ins) == SLIME_SQL_DONE);
    assert(slime_sqlite_reset(ins) == SLIME_SQL_OK);
    assert(slime_sqlite_bind_i64(ins, 1, 7) == SLIME_SQL_OK);
    assert(slime_sqlite_bind_null(ins, 2) == SLIME_SQL_OK);
    assert(slime_sqlite_step(ins) == SLIME_SQL_DONE);
    assert(slime_sqlite_finalize(ins) == SLIME_SQL_OK);

    slime_sqlite_stmt_t *sel = NULL;
    assert(slime_sqlite_prepare(db, "SELECT i, f, t, b, n FROM kv ORDER BY i ASC;", &sel) == SLIME_SQL_OK);
    assert(slime_sqlite_step(sel) == SLIME_SQL_ROW);
    assert(!slime_sqlite_col_is_null(sel, 0));
    assert(slime_sqlite_col_i64(sel, 0) == -42);
    assert(fabs(slime_sqlite_col_f64(sel, 1) - 3.25) < 1e-12);
    size_t tlen = 0, blen = 0;
    const char *txt = slime_sqlite_col_text(sel, 2, &tlen);
    assert(txt && tlen == 5 && memcmp(txt, "hello", 5) == 0);
    const uint8_t *blob = slime_sqlite_col_blob(sel, 3, &blen);
    assert(blob && blen == sizeof(raw_blob) && memcmp(blob, raw_blob, sizeof(raw_blob)) == 0);
    assert(slime_sqlite_col_is_null(sel, 4));
    assert(slime_sqlite_reset(sel) == SLIME_SQL_OK);
    assert(slime_sqlite_step(sel) == SLIME_SQL_ROW);
    assert(slime_sqlite_col_i64(sel, 0) == -42);
    assert(slime_sqlite_step(sel) == SLIME_SQL_ROW);
    assert(slime_sqlite_col_i64(sel, 0) == 7);
    assert(slime_sqlite_col_is_null(sel, 1));
    assert(slime_sqlite_finalize(sel) == 0);
    assert(slime_sqlite_close(db) == 0);
}

static void test_store_v1_and_cap_db_exports(void) {
    assert(setenv("SLIME_GRANT_DB", ":memory:", 1) == 0);
    assert(slime_store_v1_last_trap_code() == 0);

    uint64_t conn = 0;
    const char *mem = ":memory:";
    assert(slime_cap_db_open((const uint8_t *)mem, strlen(mem), UINT64_MAX, &conn) == SLIME_DB_OK);
    assert(slime_cap_db_dbconn_set_busy_deadline(conn, 0) == SLIME_DB_OK);
    assert(slime_cap_db_dbconn_set_busy_deadline(0xDEADBEEFULL, 0) == SLIME_DB_ERR_STALE_HANDLE);

    uint64_t ver = 999;
    assert(slime_cap_db_dbconn_schema_version(conn, &ver) == SLIME_DB_OK);
    assert(slime_cap_db_dbconn_schema_version(0xDEADBEEFULL, &ver) == SLIME_DB_ERR_STALE_HANDLE);

    const char *bad_sql = "SELECT * FROM does_not_exist";
    uint64_t stmt = 0;
    assert(slime_cap_db_dbconn_prepare(conn, (const uint8_t *)bad_sql, strlen(bad_sql), &stmt) == SLIME_DB_ERR_INVALID_SQL);
    uint8_t err_buf[128];
    uint64_t err_len = 99;
    slime_cap_db_dbconn_last_error_detail(conn, NULL, 0, &err_len);
    assert(err_len == 0);
    slime_cap_db_dbconn_last_error_detail(conn, err_buf, sizeof(err_buf), &err_len);
    assert(err_len > 0 && strstr((const char *)err_buf, "does_not_exist") != NULL);

    const char *ddl = "CREATE TABLE items(id INTEGER, score REAL, label TEXT, data BLOB, opt TEXT)";
    assert(slime_cap_db_dbconn_prepare(conn, (const uint8_t *)ddl, strlen(ddl), &stmt) == SLIME_DB_OK);
    uint64_t changes = 0;
    assert(slime_cap_db_dbstmt_exec(stmt, UINT64_MAX, &changes) == SLIME_DB_OK);
    assert(slime_cap_db_dbstmt_finalize(stmt) == SLIME_DB_OK);
    uint64_t ver_after = 0;
    assert(slime_cap_db_dbconn_schema_version(conn, &ver_after) == SLIME_DB_OK && ver_after > ver);

    /* slime_store_v1_active_tx: NULL guard, idle (0), active tx after begin_immediate, 0 after commit & rollback. */
    slime_store_handle_t cur_tx = 999u, tx = 0;
    assert(slime_store_v1_active_tx(conn, NULL) == SLIME_DB_ERR_RANGE);
    assert(slime_store_v1_active_tx(conn, &cur_tx) == SLIME_DB_OK && cur_tx == 0u);
    assert(slime_store_v1_begin_immediate(conn, UINT64_MAX, &tx) == SLIME_DB_OK && tx != 0u);
    assert(slime_store_v1_active_tx(conn, &cur_tx) == SLIME_DB_OK && cur_tx == tx);
    assert(slime_store_v1_commit(tx) == SLIME_DB_OK);
    assert(slime_store_v1_active_tx(conn, &cur_tx) == SLIME_DB_OK && cur_tx == 0u);
    assert(slime_store_v1_begin_immediate(conn, UINT64_MAX, &tx) == SLIME_DB_OK && tx != 0u);
    assert(slime_store_v1_active_tx(conn, &cur_tx) == SLIME_DB_OK && cur_tx == tx);
    assert(slime_store_v1_rollback(tx) == SLIME_DB_OK);
    assert(slime_store_v1_active_tx(conn, &cur_tx) == SLIME_DB_OK && cur_tx == 0u);

    const char *ins_sql = "INSERT INTO items VALUES(?,?,?,?,?)";
    assert(slime_cap_db_dbconn_prepare(conn, (const uint8_t *)ins_sql, strlen(ins_sql), &stmt) == SLIME_DB_OK);
    const uint8_t payload[3] = { 0x01, 0x00, 0xFE };
    assert(slime_cap_db_dbstmt_bind_i64(stmt, 1, 99) == SLIME_DB_OK);
    assert(slime_cap_db_dbstmt_bind_f64(stmt, 2, 12.5) == SLIME_DB_OK);
    assert(slime_cap_db_dbstmt_bind_text(stmt, 3, (const uint8_t *)"alpha", 5) == SLIME_DB_OK);
    assert(slime_cap_db_dbstmt_bind_blob(stmt, 4, payload, sizeof(payload)) == SLIME_DB_OK);
    assert(slime_cap_db_dbstmt_bind_null(stmt, 5) == SLIME_DB_OK);
    assert(slime_cap_db_dbstmt_bind_f64(0xDEADBEEFULL, 2, 1.0) == SLIME_DB_ERR_FINALIZED_HANDLE);
    assert(slime_cap_db_dbstmt_bind_text(stmt, 99, (const uint8_t *)"x", 1) == SLIME_DB_ERR_RANGE);
    assert(slime_cap_db_dbstmt_bind_blob(stmt, 99, payload, 1) == SLIME_DB_ERR_RANGE);
    assert(slime_cap_db_dbstmt_bind_null(stmt, 99) == SLIME_DB_ERR_RANGE);
    assert(slime_cap_db_dbstmt_exec(stmt, UINT64_MAX, &changes) == SLIME_DB_OK && changes == 1);
    assert(slime_cap_db_dbstmt_finalize(stmt) == SLIME_DB_OK);

    const char *sel_sql = "SELECT id, score, label, data, opt FROM items";
    assert(slime_cap_db_dbconn_prepare(conn, (const uint8_t *)sel_sql, strlen(sel_sql), &stmt) == SLIME_DB_OK);
    uint64_t rows = 0;
    assert(slime_cap_db_dbstmt_query(stmt, UINT64_MAX, &rows) == SLIME_DB_OK);
    assert(slime_cap_db_dbrows_row_count(rows) == 1u);
    assert(slime_cap_db_dbrows_col_count(rows) == 5u);
    assert(slime_cap_db_dbrows_col_count(0xDEADBEEFULL) == 0u);

    const char *cname = NULL;
    size_t clen = 0;
    assert(slime_store_v1_rows_col_name(rows, 1, &cname, &clen) == SLIME_DB_OK);
    assert(cname && clen == 5 && memcmp(cname, "score", 5) == 0);
    assert(slime_store_v1_rows_col_name(rows, 5, &cname, &clen) == SLIME_DB_ERR_RANGE);
    assert(slime_store_v1_rows_col_name(0xDEADBEEFULL, 0, &cname, &clen) == SLIME_DB_ERR_STALE_HANDLE);

    const uint8_t *cname_p = NULL;
    uint64_t cname_l = 0;
    assert(slime_cap_db_dbrows_col_name_ptr(rows, 2, &cname_p, &cname_l) == SLIME_DB_OK);
    assert(cname_p && cname_l == 5 && memcmp(cname_p, "label", 5) == 0);
    assert(slime_cap_db_dbrows_col_name_ptr(rows, 9, &cname_p, &cname_l) == SLIME_DB_ERR_RANGE);

    uint32_t ty = 0;
    int64_t iv = 0;
    double fv = 0.0;
    const uint8_t *bp = NULL;
    uint64_t bl = 0;
    assert(slime_cap_db_dbrows_cell_type(rows, 0, 0, &ty) == SLIME_DB_OK && ty == SLIME_DB_VAL_I64);
    assert(slime_cap_db_dbrows_cell_i64(rows, 0, 0, &iv) == SLIME_DB_OK && iv == 99);
    assert(slime_cap_db_dbrows_cell_type(rows, 0, 1, &ty) == SLIME_DB_OK && ty == SLIME_DB_VAL_F64);
    assert(slime_cap_db_dbrows_cell_f64(rows, 0, 1, &fv) == SLIME_DB_OK && fabs(fv - 12.5) < 1e-12);
    assert(slime_cap_db_dbrows_cell_type(rows, 0, 2, &ty) == SLIME_DB_OK && ty == SLIME_DB_VAL_TEXT);
    assert(slime_cap_db_dbrows_cell_bytes_ptr(rows, 0, 2, &bp, &bl) == SLIME_DB_OK && bl == 5 && memcmp(bp, "alpha", 5) == 0);
    assert(slime_cap_db_dbrows_cell_type(rows, 0, 3, &ty) == SLIME_DB_OK && ty == SLIME_DB_VAL_BLOB);
    assert(slime_cap_db_dbrows_cell_bytes_ptr(rows, 0, 3, &bp, &bl) == SLIME_DB_OK && bl == 3 && memcmp(bp, payload, 3) == 0);
    assert(slime_cap_db_dbrows_cell_type(rows, 0, 4, &ty) == SLIME_DB_OK && ty == SLIME_DB_VAL_NULL);
    assert(slime_cap_db_dbrows_cell_type(rows, 1, 0, &ty) == SLIME_DB_ERR_RANGE);
    assert(slime_cap_db_dbrows_cell_i64(rows, 0, 2, &iv) == SLIME_DB_ERR_RANGE);
    assert(slime_cap_db_dbrows_cell_f64(rows, 0, 2, &fv) == SLIME_DB_ERR_RANGE);
    assert(slime_cap_db_dbrows_cell_bytes_ptr(rows, 0, 0, &bp, &bl) == SLIME_DB_ERR_RANGE);

    assert(slime_cap_db_dbrows_free(rows) == SLIME_DB_OK);
    assert(slime_cap_db_dbstmt_finalize(stmt) == SLIME_DB_OK);
    assert(slime_cap_db_dbconn_set_busy_deadline(conn, 1u) == SLIME_DB_OK);
    assert(slime_cap_db_dbconn_prepare(conn, (const uint8_t *)sel_sql, strlen(sel_sql), &stmt) == SLIME_DB_ERR_TIMED_OUT);
    assert(slime_cap_db_dbconn_set_busy_deadline(conn, 0u) == SLIME_DB_OK);
    assert(slime_cap_db_dbconn_close(conn) == SLIME_DB_OK);

    /* canon_json + free_buf: nominal reorder, dup-key rejection, NULL/overflow guards. */
    const char *raw_json = "{\"b\":1,\"a\":2}";
    uint8_t *out_j = NULL;
    uint64_t out_jlen = 0;
    assert(slime_cap_db_canon_json((const uint8_t *)raw_json, strlen(raw_json), &out_j, &out_jlen) == SLIME_DB_OK);
    assert(out_j && out_jlen == strlen("{\"a\":2,\"b\":1}") && memcmp(out_j, "{\"a\":2,\"b\":1}", out_jlen) == 0);
    slime_cap_db_free_buf(out_j);
    slime_cap_db_free_buf(NULL);
    const char *dup_json = "{\"a\":1,\"a\":2}";
    assert(slime_cap_db_canon_json((const uint8_t *)dup_json, strlen(dup_json), &out_j, &out_jlen) != SLIME_DB_OK);
    assert(slime_cap_db_canon_json((const uint8_t *)raw_json, strlen(raw_json), NULL, &out_jlen) == SLIME_DB_ERR_RANGE);
    assert(slime_cap_db_canon_json((const uint8_t *)raw_json, UINT64_MAX, &out_j, &out_jlen) == SLIME_DB_ERR_RANGE);
}

int main(void) {
    test_raw_sqlite_helpers();
    test_store_v1_and_cap_db_exports();
    printf("ALL c01_cap_store_proof checks passed.\n");
    return 0;
}
