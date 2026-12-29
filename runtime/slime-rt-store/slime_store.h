#ifndef SLIME_STORE_H
#define SLIME_STORE_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* ============================================================================
 * Legacy v0.0.6 status codes, CRC32C, WAL framing, and pointer-based SQLite3 API
 * (retained for backwards compatibility with existing callers).
 * ============================================================================ */

#define SLIME_SQL_OK             0
#define SLIME_SQL_ROW            1
#define SLIME_SQL_DONE           2
#define SLIME_SQL_ERR           (-1)
#define SLIME_SQL_ERR_ACTIVE    (-2)
#define SLIME_SQL_ERR_FINALIZED (-3)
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
int slime_sqlite_finalize(slime_sqlite_stmt_t *stmt);

/* ============================================================================
 * Versioned v0.0.7 C ABI (`slime_store_v1_*`) aligned with `contracts/v007_ops.toml`.
 *
 * - Handle encoding: `uint64_t((generation_u32 << 32) | slot_u32)`, slot >= 1, gen >= 1.
 * - Zero raw pointers or OS FDs exposed in handles or recorder events.
 * - Zero unwinding across FFI.
 * - Enforces WAL mode (on-disk), PRAGMA synchronous=FULL, foreign_keys=ON,
 *   and monotonic absolute-ns busy deadlines.
 * - Recording and fault-injection hooks compile out completely unless built
 *   with `-DSLIME_STORE_RECORDING` / `-DSLIME_STORE_FAULT_INJECT`.
 * ============================================================================ */

typedef uint64_t slime_store_handle_t;
#define SLIME_STORE_HANDLE_INVALID 0ULL

/* Capability kind (`contracts/v007_ops.toml [cap_kinds]`). */
#define SLIME_CAP_DB 9u

/* Trap code on handle generation exhaustion (`contracts/v007_ops.toml [trap_codes]`). */
#define SLIME_STORE_TRAP_GENERATION_EXHAUSTED 12

/* Canonical DbError codes (`contracts/v007_ops.toml [db_errors]`). */
typedef enum {
    SLIME_DB_OK = 0,
    SLIME_DB_ERR_BUSY = 1,
    SLIME_DB_ERR_LOCKED = 2,
    SLIME_DB_ERR_CONSTRAINT = 3,
    SLIME_DB_ERR_UNIQUE_CONFLICT = 4,
    SLIME_DB_ERR_NULL_VIOLATION = 5,
    SLIME_DB_ERR_RANGE = 6,
    SLIME_DB_ERR_NO_SPACE = 7,
    SLIME_DB_ERR_IO = 8,
    SLIME_DB_ERR_COMMIT_UNCERTAIN = 9,
    SLIME_DB_ERR_SCHEMA_MISMATCH = 10,
    SLIME_DB_ERR_INVALID_SQL = 11,
    SLIME_DB_ERR_ACTIVE_STMTS = 12,
    SLIME_DB_ERR_FINALIZED_HANDLE = 13,
    SLIME_DB_ERR_STALE_HANDLE = 14,
    SLIME_DB_ERR_TX_ALREADY_CLOSED = 15,
    SLIME_DB_ERR_CANCELLED = 16,
    SLIME_DB_ERR_TIMED_OUT = 17,
    SLIME_DB_ERR_PERMISSION_DENIED = 18,
    SLIME_DB_ERR_OTHER = 255
} slime_db_err_t;

/* Db op IDs (`contracts/v007_ops.toml [[ops]]`). */
#define SLIME_DB_OP_OPEN               301u
#define SLIME_DB_OP_CLOSE              302u
#define SLIME_DB_OP_PREPARE            303u
#define SLIME_DB_OP_BIND_I64           304u
#define SLIME_DB_OP_BIND_F64           305u
#define SLIME_DB_OP_BIND_TEXT          306u
#define SLIME_DB_OP_BIND_BLOB          307u
#define SLIME_DB_OP_BIND_NULL          308u
#define SLIME_DB_OP_QUERY              309u
#define SLIME_DB_OP_EXEC               310u
#define SLIME_DB_OP_FINALIZE           311u
#define SLIME_DB_OP_BEGIN_TX           317u
#define SLIME_DB_OP_COMMIT             318u
#define SLIME_DB_OP_ROLLBACK           319u
#define SLIME_DB_OP_SET_BUSY_DEADLINE  322u
#define SLIME_DB_OP_SCHEMA_VERSION     323u

/* RunEventKind constants (`contracts/v007_ops.toml [run_event_kinds]`). */
#define SLIME_STORE_EV_CAP_CALL         1u
#define SLIME_STORE_EV_CANCEL           3u
#define SLIME_STORE_EV_TX_PRESTATE      5u
#define SLIME_STORE_EV_TX_COMMIT_INTENT 6u
#define SLIME_STORE_EV_TX_OUTCOME       7u
#define SLIME_STORE_EV_RECORD_GAP      10u
#define SLIME_STORE_EV_HANDLE_OPEN     11u
#define SLIME_STORE_EV_HANDLE_CLOSE    12u

/* Owned DbValue type tags. */
typedef enum {
    SLIME_DB_VAL_NULL = 0,
    SLIME_DB_VAL_I64 = 1,
    SLIME_DB_VAL_F64 = 2,
    SLIME_DB_VAL_TEXT = 3,
    SLIME_DB_VAL_BLOB = 4
} slime_db_val_type_t;

/* Durable transaction outcome recorded on `SLIME_STORE_EV_TX_OUTCOME`. */
typedef enum {
    SLIME_DB_OUTCOME_NONE = 0,
    SLIME_DB_OUTCOME_COMMITTED = 1,
    SLIME_DB_OUTCOME_ROLLED_BACK = 2,
    SLIME_DB_OUTCOME_UNCERTAIN = 3
} slime_db_outcome_t;

/* Monotonic absolute nanoseconds (`CLOCK_MONOTONIC`). */
uint64_t slime_store_v1_monotonic_now_ns(void);

/* Thread-local trap code (0 when none; 12 on handle generation exhaustion). */
int slime_store_v1_last_trap_code(void);

/* Connection lifecycle and configuration. */
int slime_store_v1_open(const char *path, uint64_t busy_deadline_ns, slime_store_handle_t *out_conn);
int slime_store_v1_close(slime_store_handle_t conn);
int slime_store_v1_close_cleanup(
    slime_store_handle_t conn,
    uint32_t *out_finalized_stmts,
    bool *out_rolled_back_tx
);
int slime_store_v1_set_busy_deadline(slime_store_handle_t conn, uint64_t deadline_ns);
int slime_store_v1_set_busy_timeout_ms(slime_store_handle_t conn, uint32_t timeout_ms);
int slime_store_v1_set_cancelled(slime_store_handle_t conn, bool cancelled);
int slime_store_v1_schema_version(slime_store_handle_t conn, uint64_t *out_version);
int slime_store_v1_user_version(slime_store_handle_t conn, uint64_t *out_version);
int slime_store_v1_set_expected_schema_version(slime_store_handle_t conn, bool enabled, uint64_t expected);
int slime_store_v1_active_stmts(slime_store_handle_t conn, uint32_t *out_count);
int slime_store_v1_active_tx(slime_store_handle_t conn, slime_store_handle_t *out_tx);
int slime_store_v1_last_error(
    slime_store_handle_t conn,
    int *out_db_err,
    int *out_sqlite_ext_err,
    char *out_msg,
    size_t msg_cap
);

/* Direct single/multi-statement DDL or maintenance SQL execution. */
int slime_store_v1_exec_sql(
    slime_store_handle_t conn,
    const char *sql,
    uint64_t deadline_ns,
    uint64_t *out_changes
);

/* Prepared statements & safe typed parameter binding. */
int slime_store_v1_prepare(slime_store_handle_t conn, const char *sql, slime_store_handle_t *out_stmt);
int slime_store_v1_bind_i64(slime_store_handle_t stmt, int32_t idx, int64_t val);
int slime_store_v1_bind_f64(slime_store_handle_t stmt, int32_t idx, double val);
int slime_store_v1_bind_text(slime_store_handle_t stmt, int32_t idx, const char *text, size_t len);
int slime_store_v1_bind_blob(slime_store_handle_t stmt, int32_t idx, const uint8_t *data, size_t len);
int slime_store_v1_bind_null(slime_store_handle_t stmt, int32_t idx);
int slime_store_v1_reset(slime_store_handle_t stmt);
int slime_store_v1_clear_bindings(slime_store_handle_t stmt);
int slime_store_v1_stmt_exec(slime_store_handle_t stmt, uint64_t deadline_ns, uint64_t *out_changes);
int slime_store_v1_query_owned(slime_store_handle_t stmt, uint64_t deadline_ns, slime_store_handle_t *out_rows);
int slime_store_v1_finalize(slime_store_handle_t stmt);

/* Owned result-set handle accessors (decoupled from SQLite statement lifetimes). */
int slime_store_v1_rows_col_count(slime_store_handle_t rows, uint32_t *out_cols);
int slime_store_v1_rows_row_count(slime_store_handle_t rows, uint32_t *out_rows);
int slime_store_v1_rows_col_name(slime_store_handle_t rows, uint32_t col, const char **out_name, size_t *out_len);
int slime_store_v1_rows_cell_type(slime_store_handle_t rows, uint32_t row, uint32_t col, uint8_t *out_type);
int slime_store_v1_rows_cell_i64(slime_store_handle_t rows, uint32_t row, uint32_t col, int64_t *out_val);
int slime_store_v1_rows_cell_f64(slime_store_handle_t rows, uint32_t row, uint32_t col, double *out_val);
int slime_store_v1_rows_cell_bytes(
    slime_store_handle_t rows,
    uint32_t row,
    uint32_t col,
    const uint8_t **out_ptr,
    size_t *out_len
);
int slime_store_v1_rows_free(slime_store_handle_t rows);

/* Explicit transaction boundaries (`BEGIN IMMEDIATE`, `COMMIT`, `ROLLBACK`). */
int slime_store_v1_begin_immediate(slime_store_handle_t conn, uint64_t deadline_ns, slime_store_handle_t *out_tx);
int slime_store_v1_commit(slime_store_handle_t tx);
int slime_store_v1_rollback(slime_store_handle_t tx);

/* Strict RFC 8259 canonical JSON helper (rejects duplicate keys, invalid UTF-8, trailing bytes). */
int slime_store_v1_canon_json(
    const char *input,
    size_t input_len,
    char *out_buf,
    size_t out_cap,
    size_t *out_len
);

/* ============================================================================
 * Opt-in recording hooks (compiled out completely unless `-DSLIME_STORE_RECORDING`).
 *
 * max_prestate_bytes independently bounds the sum of prestate payloads
 * and the complete commit-intent batch in a transaction. Zero is unlimited.
 * The commit batch is "SLMB", u32 LE table count, then one u32 LE length
 * and SLMP payload (without DDL) per captured table. If any table is
 * unavailable or the complete batch cannot be written, a commit RecordGap
 * precedes an intent with no payload. TxOutcome still reports SQLite's result.
 *
 * A statement prepared without an attached recorder remains executable.
 * Using it in a recorded transaction emits a RecordGap because its tables
 * were not observed at prepare time. Reprepare it to collect its prestate.
 *
 * Prestate binary format (`SLIME_STORE_EV_TX_PRESTATE` payload):
 *   magic "SLMP" (4B)
 *   version u32 LE (1)
 *   schema_version u64 LE
 *   user_version u64 LE
 *   table_name_len u16 LE, table_name bytes
 *   ddl_len u32 LE, ddl_sql bytes
 *   col_count u32 LE
 *   row_count u32 LE
 *   for each col: name_len u16 LE, name bytes
 *   for each row:
 *     for each col: tag u8 (0=NULL, 1=I64, 2=F64, 3=TEXT, 4=BLOB)
 *       if 1: int64 LE (8B)
 *       if 2: IEEE-754 double LE bits (8B)
 *       if 3 or 4: len u32 LE, raw bytes
 * ============================================================================ */
#ifdef SLIME_STORE_RECORDING
typedef struct {
    uint64_t seq;
    uint16_t event_kind;
    uint16_t cap_id;
    uint32_t op_code;
    slime_store_handle_t conn;
    slime_store_handle_t tx;
    slime_store_handle_t stmt;
    int32_t db_err;
    int32_t sqlite_ext_err;
    uint8_t outcome;
    bool incomplete;
    uint64_t schema_version;
    uint64_t user_version;
    uint64_t changes;
    const char *detail;
    const uint8_t *payload;
    size_t payload_len;
} slime_store_record_event_t;

typedef void (*slime_store_record_cb_t)(void *ctx, const slime_store_record_event_t *event);

/* Native bridge opts into versioned row changes and a nonblocking budget probe.
 * Standalone callback consumers continue to receive full SLMP v1 snapshots.
 * SLMP v2 inserts a u64 connection and u8 mode (base, ref, changes) after
 * version. Each row starts with a u8 operation (base, remove, put) and an
 * i64 SQLite rowid. All other fields use the same encoding as v1. */
int slime_store_v1_set_native_recorder(
    slime_store_handle_t conn_h,
    slime_store_record_cb_t cb,
    void *ctx,
    size_t max_prestate_bytes,
    bool (*full)(void),
    bool (*public_column)(const char *)
);
int slime_store_v1_set_recorder(
    slime_store_handle_t conn,
    slime_store_record_cb_t cb,
    void *ctx,
    size_t max_prestate_bytes
);
#endif

/* ============================================================================
 * Test fault-injection & named kill-barrier hooks
 * (compiled out completely unless `-DSLIME_STORE_FAULT_INJECT`).
 * ============================================================================ */
#ifdef SLIME_STORE_FAULT_INJECT
typedef enum {
    SLIME_STORE_FAULT_NONE = 0,
    SLIME_STORE_FAULT_BUSY = 1,
    SLIME_STORE_FAULT_FULL = 2,
    SLIME_STORE_FAULT_IOERR = 3,
    SLIME_STORE_FAULT_COMMIT_UNCERTAIN_COMMITTED = 4,
    SLIME_STORE_FAULT_COMMIT_UNCERTAIN_ROLLED_BACK = 5,
    SLIME_STORE_FAULT_SCHEMA_MISMATCH = 6,
    SLIME_STORE_FAULT_FINALIZE_ERR = 7
} slime_store_fault_kind_t;

typedef void (*slime_store_barrier_cb_t)(
    void *ctx,
    slime_store_handle_t conn,
    slime_store_handle_t tx,
    const char *stage
);

int slime_store_v1_set_fault(
    slime_store_handle_t conn,
    slime_store_fault_kind_t fault,
    uint32_t target_op, /* 0 = any op, else SLIME_DB_OP_* */
    uint32_t after_n,
    bool sticky
);
int slime_store_v1_clear_faults(slime_store_handle_t conn);
#ifdef SLIME_STORE_RECORDING
/* Deny the next schema_version (false) or user_version (true) read through
 * the SQLite authorizer on this recording connection only. */
int slime_store_v1_deny_next_version_read(slime_store_handle_t conn, bool user_version);
#endif
int slime_store_v1_set_barrier(
    slime_store_handle_t conn,
    slime_store_barrier_cb_t cb,
    void *ctx
);
int slime_store_v1_barrier(
    slime_store_handle_t conn,
    slime_store_handle_t tx,
    const char *stage
);
/* Test helper to exercise trap 12 (`GenerationExhausted`) on a handle slot. */
int slime_store_v1_test_set_slot_gen(slime_store_handle_t handle, uint32_t next_gen);
/* Deterministic result-row fault sweep controls. Zero disables a fault.
 * Counters reset when arming a fault; reset_fault_counters disables all. */
void slime_store_v1_test_reset_fault_counters(void);
void slime_store_v1_test_fail_alloc_at(uint32_t call_index);
void slime_store_v1_test_fail_sqlite_at(uint32_t call_index);
void slime_store_v1_test_fail_next_handle_alloc(void);
uint32_t slime_store_v1_test_alloc_count(void);
uint32_t slime_store_v1_test_sqlite_count(void);
#endif

#ifdef __cplusplus
}
#endif

#endif /* SLIME_STORE_H */
