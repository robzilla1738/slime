#include "slime_store.h"

#include <assert.h>
#include <stdio.h>
#include <string.h>

int main(void) {
    /* 1. Verify CRC32C against standard Castagnoli test vector "123456789" -> 0xe3069283. */
    const uint8_t vec[] = "123456789";
    assert(slime_crc32c(vec, 9) == 0xe3069283u);

    /* 2. Encode, verify, and detect corruption in a WAL `SLMF` frame. */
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

    /* 3. Live SQLite3 `@linear` statement lifecycle + close-while-active guard. */
    slime_sqlite_db_t *db = NULL;
    assert(slime_sqlite_open(":memory:", &db) == SLIME_SQL_OK);
    assert(slime_sqlite_exec(db, "CREATE TABLE orders (id INTEGER PRIMARY KEY, price REAL, note TEXT, raw BLOB);") == SLIME_SQL_OK);

    slime_sqlite_stmt_t *ins = NULL;
    assert(slime_sqlite_prepare(db, "INSERT INTO orders (id, price, note, raw) VALUES (?1, ?2, ?3, ?4);", &ins) == SLIME_SQL_OK);
    assert(slime_sqlite_active_stmts(db) == 1u);
    /* Closing while a statement is still live must fail deterministically. */
    assert(slime_sqlite_close(db) == SLIME_SQL_ERR_ACTIVE);

    const uint8_t blob[] = { 0xde, 0xad, 0xbe, 0xef };
    assert(slime_sqlite_bind_i64(ins, 1, 42) == SLIME_SQL_OK);
    assert(slime_sqlite_bind_f64(ins, 2, 19.5) == SLIME_SQL_OK);
    assert(slime_sqlite_bind_text(ins, 3, "mug", 3) == SLIME_SQL_OK);
    assert(slime_sqlite_bind_blob(ins, 4, blob, 4) == SLIME_SQL_OK);
    assert(slime_sqlite_step(ins) == SLIME_SQL_DONE);
    assert(slime_sqlite_reset(ins) == SLIME_SQL_OK);
    assert(slime_sqlite_bind_i64(ins, 1, 43) == SLIME_SQL_OK);
    assert(slime_sqlite_bind_null(ins, 3) == SLIME_SQL_OK);
    assert(slime_sqlite_step(ins) == SLIME_SQL_DONE);
    assert(slime_sqlite_finalize(ins) == SLIME_SQL_OK);
    assert(slime_sqlite_active_stmts(db) == 0u);

    slime_sqlite_stmt_t *sel = NULL;
    assert(slime_sqlite_prepare(db, "SELECT id, price, note, raw FROM orders ORDER BY id;", &sel) == SLIME_SQL_OK);
    assert(slime_sqlite_step(sel) == SLIME_SQL_ROW);
    assert(slime_sqlite_col_i64(sel, 0) == 42);
    assert(slime_sqlite_col_f64(sel, 1) == 19.5);
    size_t tlen = 0, blen = 0;
    const char *txt = slime_sqlite_col_text(sel, 2, &tlen);
    assert(tlen == 3 && memcmp(txt, "mug", 3) == 0);
    const uint8_t *got_blob = slime_sqlite_col_blob(sel, 3, &blen);
    assert(blen == 4 && memcmp(got_blob, blob, 4) == 0);
    assert(slime_sqlite_step(sel) == SLIME_SQL_ROW);
    assert(slime_sqlite_col_i64(sel, 0) == 43);
    assert(slime_sqlite_col_is_null(sel, 2));
    assert(slime_sqlite_step(sel) == SLIME_SQL_DONE);
    assert(slime_sqlite_finalize(sel) == SLIME_SQL_OK);

    assert(slime_sqlite_close(db) == SLIME_SQL_OK);
    printf("slime-rt-store C11 + live SQLite3 tests PASS\n");
    return 0;
}
