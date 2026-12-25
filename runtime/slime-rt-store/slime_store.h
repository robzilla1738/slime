#ifndef SLIME_STORE_H
#define SLIME_STORE_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Status codes shared by CRC32C WAL and linear-handle SQLite3 runtime. */
#define SLIME_SQL_OK             0
#define SLIME_SQL_ROW            1
#define SLIME_SQL_DONE           2
#define SLIME_SQL_ERR           (-1)
#define SLIME_SQL_ERR_ACTIVE    (-2) /* Attempted close with live unfinalized statements. */
#define SLIME_SQL_ERR_FINALIZED (-3) /* Attempted use of finalized statement handle. */
#define SLIME_SQL_ERR_INVALID   (-4)

/* CRC32C (Castagnoli 0x82f63b78), matching Rust `slime_store::crc32c`. */
uint32_t slime_crc32c(const uint8_t *data, size_t len);

/* Encodes/decodes a single `SLMF` CRC32C-framed WAL commit record matching Rust `wal.rs`. */
size_t slime_wal_frame_encode(
    uint64_t seq,
    const char *table,
    const uint8_t *key,
    size_t key_len,
    const uint8_t *val,
    size_t val_len,
    bool is_delete,
    uint8_t *out,
    size_t out_cap
);

bool slime_wal_frame_verify(const uint8_t *buf, size_t len, uint64_t *out_seq, size_t *out_consumed);

/* Linear-handle SQLite3 wrapper enforcing finalize-before-close. */
typedef struct slime_sqlite_db slime_sqlite_db_t;
typedef struct slime_sqlite_stmt slime_sqlite_stmt_t;

int slime_sqlite_open(const char *path, slime_sqlite_db_t **out_db);
int slime_sqlite_close(slime_sqlite_db_t *db);
uint32_t slime_sqlite_active_stmts(const slime_sqlite_db_t *db);
int slime_sqlite_exec(slime_sqlite_db_t *db, const char *sql);

int slime_sqlite_prepare(slime_sqlite_db_t *db, const char *sql, slime_sqlite_stmt_t **out_stmt);
int slime_sqlite_bind_i64(slime_sqlite_stmt_t *stmt, int idx, int64_t val);
int slime_sqlite_bind_f64(slime_sqlite_stmt_t *stmt, int idx, double val);
int slime_sqlite_bind_text(slime_sqlite_stmt_t *stmt, int idx, const char *text, size_t len);
int slime_sqlite_bind_blob(slime_sqlite_stmt_t *stmt, int idx, const uint8_t *data, size_t len);
int slime_sqlite_bind_null(slime_sqlite_stmt_t *stmt, int idx);

int slime_sqlite_step(slime_sqlite_stmt_t *stmt);
int slime_sqlite_reset(slime_sqlite_stmt_t *stmt);
bool slime_sqlite_col_is_null(const slime_sqlite_stmt_t *stmt, int col);
int64_t slime_sqlite_col_i64(const slime_sqlite_stmt_t *stmt, int col);
double slime_sqlite_col_f64(const slime_sqlite_stmt_t *stmt, int col);
const char *slime_sqlite_col_text(const slime_sqlite_stmt_t *stmt, int col, size_t *out_len);
const uint8_t *slime_sqlite_col_blob(const slime_sqlite_stmt_t *stmt, int col, size_t *out_len);
/* Linear consume: frees `stmt`; callers must not pass `stmt` again after finalize. */
int slime_sqlite_finalize(slime_sqlite_stmt_t *stmt);

#ifdef __cplusplus
}
#endif

#endif /* SLIME_STORE_H */
