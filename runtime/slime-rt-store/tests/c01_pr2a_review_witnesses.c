/* Independent blind adversarial review test for C01 PR-2a (d4eca4d7).
 * Probes edge cases beyond c01_cap_store_proof.c under ASan+LSan+UBSan. */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include "../slime_store.h"

#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

extern uint32_t slime_cap_db_open(const uint8_t *path, uint64_t len, uint64_t dl, uint64_t *out_conn);
extern uint32_t slime_cap_db_dbconn_prepare(uint64_t conn, const uint8_t *sql, uint64_t len, uint64_t *out_stmt);
extern uint32_t slime_cap_db_dbconn_close(uint64_t conn);
extern uint32_t slime_cap_db_dbstmt_query(uint64_t stmt, uint64_t dl, uint64_t *out_rows);
extern uint32_t slime_cap_db_dbstmt_finalize(uint64_t stmt);
extern uint32_t slime_cap_db_dbrows_row_count(uint64_t rows);
extern uint32_t slime_cap_db_dbrows_cell_type(uint64_t rows, uint32_t row, uint32_t col, uint32_t *out_t);
extern uint32_t slime_cap_db_dbrows_cell_i64(uint64_t rows, uint32_t row, uint32_t col, int64_t *out_v);
extern uint32_t slime_cap_db_dbrows_cell_bytes_ptr(uint64_t rows, uint32_t row, uint32_t col, const uint8_t **out_ptr, uint64_t *out_len);
extern uint32_t slime_cap_db_dbrows_free(uint64_t rows);
extern uint32_t slime_cap_db_canon_json(const uint8_t *input, uint64_t len, uint8_t **out_buf, uint64_t *out_len);
extern void slime_cap_db_free_buf(uint8_t *buf);
extern void slime_cap_db_dbconn_last_error_detail(uint64_t conn, uint8_t *buf, uint64_t cap, uint64_t *out_len);

int main(void) {
    assert(setenv("SLIME_GRANT_DB", ":memory:", 1) == 0);

    /* 1. Post-free stale rows handle guards + truncated error buffer NUL termination. */
    uint64_t conn = 0, stmt = 0, rows = 0;
    assert(slime_cap_db_open((const uint8_t *)":memory:", 8, UINT64_MAX, &conn) == SLIME_DB_OK);
    const char *q = "SELECT 42, 'ok'";
    assert(slime_cap_db_dbconn_prepare(conn, (const uint8_t *)q, strlen(q), &stmt) == SLIME_DB_OK);
    assert(slime_cap_db_dbstmt_query(stmt, UINT64_MAX, &rows) == SLIME_DB_OK);
    assert(slime_cap_db_dbrows_free(rows) == SLIME_DB_OK);
    assert(slime_cap_db_dbrows_free(rows) == SLIME_DB_ERR_STALE_HANDLE);
    assert(slime_cap_db_dbrows_row_count(rows) == 0u);
    uint32_t ty = 0;
    int64_t iv = 0;
    const uint8_t *bp = NULL;
    uint64_t bl = 0;
    assert(slime_cap_db_dbrows_cell_type(rows, 0, 0, &ty) == SLIME_DB_ERR_STALE_HANDLE);
    assert(slime_cap_db_dbrows_cell_i64(rows, 0, 0, &iv) == SLIME_DB_ERR_STALE_HANDLE);
    assert(slime_cap_db_dbrows_cell_bytes_ptr(rows, 0, 1, &bp, &bl) == SLIME_DB_ERR_STALE_HANDLE);
    assert(slime_cap_db_dbstmt_finalize(stmt) == SLIME_DB_OK);

    /* Trigger long SQL error and verify cap=4 truncates cleanly without overflow. */
    const char *bad = "SELECT * FROM very_long_missing_table_name_for_truncation_check";
    assert(slime_cap_db_dbconn_prepare(conn, (const uint8_t *)bad, strlen(bad), &stmt) == SLIME_DB_ERR_INVALID_SQL);
    uint8_t tiny[4] = { 0x7f, 0x7f, 0x7f, 0x7f };
    uint64_t elen = 999;
    slime_cap_db_dbconn_last_error_detail(conn, tiny, sizeof(tiny), &elen);
    assert(elen <= sizeof(tiny));
    slime_cap_db_dbconn_last_error_detail(0xDEADBEEFULL, tiny, sizeof(tiny), &elen);
    assert(elen == 0u);

    /* 2. active_tx double-begin guard & close with active tx cleans up without leak. */
    slime_store_handle_t tx1 = 0, tx2 = 0, cur = 0;
    assert(slime_store_v1_begin_immediate(conn, UINT64_MAX, &tx1) == SLIME_DB_OK);
    assert(slime_store_v1_active_tx(conn, &cur) == SLIME_DB_OK && cur == tx1);
    assert(slime_store_v1_begin_immediate(conn, UINT64_MAX, &tx2) != SLIME_DB_OK);
    assert(slime_store_v1_active_tx(conn, &cur) == SLIME_DB_OK && cur == tx1);
    assert(slime_cap_db_dbconn_close(conn) == SLIME_DB_ERR_ACTIVE_STMTS);
    assert(slime_store_v1_active_tx(conn, &cur) == SLIME_DB_OK && cur == tx1);
    assert(slime_store_v1_rollback(tx1) == SLIME_DB_OK);
    assert(slime_store_v1_active_tx(conn, &cur) == SLIME_DB_OK && cur == 0u);
    assert(slime_cap_db_dbconn_close(conn) == SLIME_DB_OK);
    assert(slime_store_v1_active_tx(conn, &cur) == SLIME_DB_ERR_STALE_HANDLE);

    /* 3. canon_json unicode-escape duplicate key + empty/NULL input + invalid UTF-8 / control char. */
    uint8_t *out = NULL;
    uint64_t out_len = 0;
    const char *u_dup = "{\"a\":1,\"\\u0061\":2}";
    assert(slime_cap_db_canon_json((const uint8_t *)u_dup, strlen(u_dup), &out, &out_len) != SLIME_DB_OK);
    assert(slime_cap_db_canon_json(NULL, 0, &out, &out_len) != SLIME_DB_OK);
    assert(slime_cap_db_canon_json((const uint8_t *)"\"\\x01\"", 6, &out, &out_len) != SLIME_DB_OK);
    const char *nested = "{\"z\":[{\"b\":1,\"a\":2}],\"a\":true}";
    assert(slime_cap_db_canon_json((const uint8_t *)nested, strlen(nested), &out, &out_len) == SLIME_DB_OK);
    const char *want = "{\"a\":true,\"z\":[{\"a\":2,\"b\":1}]}";
    assert(out && out_len == strlen(want) && memcmp(out, want, out_len) == 0);
    slime_cap_db_free_buf(out);

    puts("PASS c01_pr2a_review_witnesses");
    return 0;
}
