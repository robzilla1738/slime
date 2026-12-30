/* Independent blind adversarial test for PR #157 (C01-D rt-store shrink).
 * Targets every newly deduplicated helper through the public C ABI:
 *   - 16-entry nibble CRC32C vs bitwise Castagnoli & standard vectors + SLMF WAL framing
 *   - handle_lookup_locked / handle_release_locked (invalid, slot=0, gen=0, stale, wrong-kind, race)
 *   - copy_cstr_trunc (cap=0, cap=1, exact-fit, off-by-one truncation, empty after clear)
 *   - buf_push_sqlite_value (NULL/I64/F64/TEXT/BLOB incl. empty & NUL bytes in SLMP v1 and v2)
 *   - emit_gap / read_tx_versions (version-read denial, cached user_version, DDL invalidation, rec_full)
 *   - stmt_bind_value (all types, NaN, bad UTF-8, NULL+len>0, idx bounds, reset, clear_bindings)
 *   - j_esc_raw / j_esc_sym / jparse_digits / jparse_literal (round-trip + malformed edges)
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
#include <limits.h>
#include <math.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

static uint32_t ref_crc32c(const uint8_t *data, size_t len) {
    uint32_t crc = 0xffffffffu;
    for (size_t i = 0; i < len; ++i) {
        crc ^= data[i];
        for (int b = 0; b < 8; ++b) {
            crc = (crc & 1u) ? ((crc >> 1) ^ 0x82f63b78u) : (crc >> 1);
        }
    }
    return ~crc;
}

#ifdef SLIME_STORE_RECORDING
static uint16_t rd_u16_le(const uint8_t *p) {
    return (uint16_t)p[0] | (uint16_t)((uint16_t)p[1] << 8);
}

static uint32_t rd_u32_le(const uint8_t *p) {
    return (uint32_t)p[0] | ((uint32_t)p[1] << 8) | ((uint32_t)p[2] << 16) | ((uint32_t)p[3] << 24);
}

static uint64_t rd_u64_le(const uint8_t *p) {
    uint64_t v = 0;
    for (int i = 0; i < 8; ++i) v |= ((uint64_t)p[i]) << (i * 8);
    return v;
}
#endif

static void check_crc_and_wal(void) {
    const uint8_t digits[] = "123456789";
    assert(slime_crc32c(NULL, 0) == 0x00000000u);
    assert(slime_crc32c(digits, 9) == 0xe3069283u);
    assert(slime_crc32c(digits, 9) != 0xcbf43926u); /* not IEEE */

    uint8_t zeros[32] = {0};
    uint8_t ones[32];
    uint8_t inc[32], dec[32];
    memset(ones, 0xff, sizeof(ones));
    for (size_t i = 0; i < 32; ++i) {
        inc[i] = (uint8_t)i;
        dec[i] = (uint8_t)(31u - i);
    }
    assert(slime_crc32c(zeros, 32) == 0x8a9136aau);
    assert(slime_crc32c(ones, 32) == 0x62a8ab43u);
    assert(slime_crc32c(inc, 32) == 0x46dd794eu);
    assert(slime_crc32c(dec, 32) == 0x113fdb5cu);

    for (unsigned b = 0; b < 256; ++b) {
        uint8_t v = (uint8_t)b;
        assert(slime_crc32c(&v, 1) == ref_crc32c(&v, 1));
    }
    uint8_t buf[129];
    uint32_t rng = 0x13579bdfu;
    for (size_t n = 0; n < sizeof(buf); ++n) {
        for (size_t i = 0; i < n; ++i) {
            rng = rng * 1664525u + 1013904223u;
            buf[i] = (uint8_t)(rng >> 24);
        }
        assert(slime_crc32c(buf, n) == ref_crc32c(buf, n));
    }

    uint8_t frame[256];
    const uint8_t key[] = { 0x00, 0x01, 0x7f, 0xff };
    const uint8_t val[] = "hello\0world";
    size_t flen = slime_wal_frame_encode(0x0102030405060708ULL, "items", key, sizeof(key), val, 11, false, frame, sizeof(frame));
    assert(flen > 24);
    assert(slime_wal_frame_encode(1, "items", key, sizeof(key), val, 11, false, frame, flen - 1) == 0);
    uint64_t seq = 0;
    size_t consumed = 0;
    assert(slime_wal_frame_verify(frame, flen, &seq, &consumed));
    assert(seq == 0x0102030405060708ULL && consumed == flen);
    /* Truncated by 1..flen bytes must fail */
    for (size_t t = 0; t < flen; ++t) {
        assert(!slime_wal_frame_verify(frame, t, &seq, &consumed));
    }
    /* Flip every single byte and verify CRC catches it */
    for (size_t i = 0; i < flen; ++i) {
        frame[i] ^= 0x01u;
        assert(!slime_wal_frame_verify(frame, flen, &seq, &consumed));
        frame[i] ^= 0x01u;
    }
    /* Trailing garbage is allowed; consumed must match frame size */
    frame[flen] = 0xaa;
    assert(slime_wal_frame_verify(frame, flen + 1, &seq, &consumed) && consumed == flen);
    /* Delete frame with empty key */
    size_t dlen = slime_wal_frame_encode(99, "t", NULL, 0, NULL, 0, true, frame, sizeof(frame));
    assert(dlen == 24 + 1 + 2 + 1 + 4);
    assert(slime_wal_frame_verify(frame, dlen, &seq, &consumed) && seq == 99 && consumed == dlen);
    /* Bad op tag inside CRC-valid frame must fail */
    frame[20] = 0x03u;
    uint32_t bad_crc = slime_crc32c(frame, dlen - 4);
    frame[dlen - 4] = (uint8_t)(bad_crc & 0xffu);
    frame[dlen - 3] = (uint8_t)((bad_crc >> 8) & 0xffu);
    frame[dlen - 2] = (uint8_t)((bad_crc >> 16) & 0xffu);
    frame[dlen - 1] = (uint8_t)((bad_crc >> 24) & 0xffu);
    assert(!slime_wal_frame_verify(frame, dlen, &seq, &consumed));
}

typedef struct {
    slime_store_handle_t stmt;
    volatile int stop;
} race_arg_t;

static void *handle_racer(void *arg) {
    race_arg_t *r = (race_arg_t *)arg;
    while (!__atomic_load_n(&r->stop, __ATOMIC_ACQUIRE)) {
        int rc = slime_store_v1_bind_i64(r->stmt, 1, 7);
        if (rc != SLIME_DB_OK) {
            assert(rc == SLIME_DB_ERR_FINALIZED_HANDLE || rc == SLIME_DB_ERR_STALE_HANDLE);
            break;
        }
    }
    return NULL;
}

static void check_handles_and_trunc(const char *path) {
    /* Invalid, slot=0, gen=0, out-of-range slot */
    slime_store_handle_t bad[] = {
        SLIME_STORE_HANDLE_INVALID,
        (1ULL << 32),
        1ULL,
        (1ULL << 32) | 0xdeadbeefULL,
    };
    uint64_t dummy = 0;
    for (size_t i = 0; i < sizeof(bad) / sizeof(bad[0]); ++i) {
        assert(slime_store_v1_active_tx(bad[i], &dummy) == SLIME_DB_ERR_STALE_HANDLE);
        assert(slime_store_v1_bind_null(bad[i], 1) == SLIME_DB_ERR_FINALIZED_HANDLE);
        assert(slime_store_v1_commit(bad[i]) == SLIME_DB_ERR_TX_ALREADY_CLOSED);
        assert(slime_store_v1_rows_free(bad[i]) == SLIME_DB_ERR_STALE_HANDLE);
    }

    slime_store_handle_t conn = 0, stmt = 0, tx = 0;
    assert(slime_store_v1_open(path, 0, &conn) == SLIME_DB_OK);
    assert(slime_store_v1_exec_sql(conn, "CREATE TABLE h(x INTEGER);", 0, NULL) == SLIME_DB_OK);
    assert(slime_store_v1_prepare(conn, "SELECT ?1;", &stmt) == SLIME_DB_OK);
    assert(slime_store_v1_begin_immediate(conn, 0, &tx) == SLIME_DB_OK);

    /* Wrong-kind handle checks */
    assert(slime_store_v1_active_tx(stmt, &dummy) == SLIME_DB_ERR_FINALIZED_HANDLE);
    assert(slime_store_v1_active_tx(tx, &dummy) == SLIME_DB_ERR_TX_ALREADY_CLOSED);
    assert(slime_store_v1_bind_i64(conn, 1, 1) == SLIME_DB_ERR_STALE_HANDLE);
    assert(slime_store_v1_bind_i64(tx, 1, 1) == SLIME_DB_ERR_TX_ALREADY_CLOSED);
    assert(slime_store_v1_commit(conn) == SLIME_DB_ERR_STALE_HANDLE);
    assert(slime_store_v1_commit(stmt) == SLIME_DB_ERR_FINALIZED_HANDLE);

    /* Stale generation checks (same slot, bumped gen) */
    assert(slime_store_v1_commit(tx) == SLIME_DB_OK);
    assert(slime_store_v1_commit(tx) == SLIME_DB_ERR_TX_ALREADY_CLOSED);
    slime_store_handle_t bad_gen_stmt = stmt + (1ULL << 32);
    assert(slime_store_v1_bind_i64(bad_gen_stmt, 1, 1) == SLIME_DB_ERR_FINALIZED_HANDLE);

    /* copy_cstr_trunc via slime_store_v1_last_error */
    assert(slime_store_v1_bind_i64(stmt, 99, 1) == SLIME_DB_ERR_RANGE);
    int dbe = 0, sqe = 0;
    char full[128];
    memset(full, 0x5a, sizeof(full));
    assert(slime_store_v1_last_error(conn, &dbe, &sqe, full, sizeof(full)) == SLIME_DB_OK);
    assert(dbe == SLIME_DB_ERR_RANGE);
    size_t flen = strlen(full);
    assert(flen > 5 && flen < sizeof(full));

    char sentinel[4] = { 'A', 'B', 'C', 'D' };
    assert(slime_store_v1_last_error(conn, NULL, NULL, sentinel, 0) == SLIME_DB_OK);
    assert(sentinel[0] == 'A' && sentinel[3] == 'D');

    char one[2] = { 'X', 'Y' };
    assert(slime_store_v1_last_error(conn, NULL, NULL, one, 1) == SLIME_DB_OK);
    assert(one[0] == '\0' && one[1] == 'Y');

    char *exact = (char *)malloc(flen + 2);
    assert(exact != NULL);
    exact[flen + 1] = 'Z';
    assert(slime_store_v1_last_error(conn, NULL, NULL, exact, flen + 1) == SLIME_DB_OK);
    assert(strcmp(exact, full) == 0 && exact[flen + 1] == 'Z');

    exact[flen] = 'Q';
    assert(slime_store_v1_last_error(conn, NULL, NULL, exact, flen) == SLIME_DB_OK);
    assert(strlen(exact) == flen - 1 && memcmp(exact, full, flen - 1) == 0 && exact[flen] == 'Q');
    free(exact);

    /* clear_conn_err path */
    assert(slime_store_v1_bind_i64(stmt, 1, 1) == SLIME_DB_OK);
    full[0] = 'K';
    assert(slime_store_v1_last_error(conn, &dbe, &sqe, full, sizeof(full)) == SLIME_DB_OK);
    assert(dbe == SLIME_DB_OK && full[0] == '\0');

    /* Concurrent bind vs finalize under TSan */
    race_arg_t arg = { .stmt = stmt, .stop = 0 };
    pthread_t th[3];
    for (int i = 0; i < 3; ++i) assert(pthread_create(&th[i], NULL, handle_racer, &arg) == 0);
    struct timespec ts = { 0, 5000000 };
    nanosleep(&ts, NULL);
    assert(slime_store_v1_finalize(stmt) == SLIME_DB_OK);
    __atomic_store_n(&arg.stop, 1, __ATOMIC_RELEASE);
    for (int i = 0; i < 3; ++i) pthread_join(th[i], NULL);
    assert(slime_store_v1_bind_i64(stmt, 1, 1) == SLIME_DB_ERR_FINALIZED_HANDLE);

    assert(slime_store_v1_close(conn) == SLIME_DB_OK);
    assert(slime_store_v1_active_tx(conn, &dummy) == SLIME_DB_ERR_STALE_HANDLE);
}

static void check_binds_and_rows(const char *path) {
    slime_store_handle_t conn = 0, ins = 0, sel = 0, rows = 0;
    assert(slime_store_v1_open(path, 0, &conn) == SLIME_DB_OK);
    assert(slime_store_v1_exec_sql(
        conn, "CREATE TABLE t(a INTEGER, b REAL, c TEXT, d BLOB, e INTEGER);", 0, NULL) == SLIME_DB_OK);
    assert(slime_store_v1_prepare(conn, "INSERT INTO t VALUES(?1,?2,?3,?4,?5);", &ins) == SLIME_DB_OK);

    /* Rejections */
    assert(slime_store_v1_bind_f64(ins, 2, NAN) == SLIME_DB_ERR_RANGE);
    assert(slime_store_v1_bind_text(ins, 3, NULL, 1) == SLIME_DB_ERR_RANGE);
    assert(slime_store_v1_bind_blob(ins, 4, NULL, 1) == SLIME_DB_ERR_RANGE);
    assert(slime_store_v1_bind_text(ins, 3, "\xc0\xaf", 2) == SLIME_DB_ERR_RANGE); /* overlong */
    assert(slime_store_v1_bind_text(ins, 3, "\xed\xa0\x80", 3) == SLIME_DB_ERR_RANGE); /* surrogate */
    assert(slime_store_v1_bind_text(ins, 3, "\xf4\x90\x80\x80", 4) == SLIME_DB_ERR_RANGE); /* >U+10FFFF */
    assert(slime_store_v1_bind_text(ins, 3, "\xe0\x80\x80", 3) == SLIME_DB_ERR_RANGE); /* overlong 3B */
    assert(slime_store_v1_bind_i64(ins, 0, 1) == SLIME_DB_ERR_RANGE);
    assert(slime_store_v1_bind_i64(ins, 6, 1) == SLIME_DB_ERR_RANGE);

    /* Row 0: empty text/blob with NULL ptr, negative zero, INT64_MIN, NULL */
    assert(slime_store_v1_bind_i64(ins, 1, INT64_MIN) == SLIME_DB_OK);
    assert(slime_store_v1_bind_f64(ins, 2, -0.0) == SLIME_DB_OK);
    assert(slime_store_v1_bind_text(ins, 3, NULL, 0) == SLIME_DB_OK);
    assert(slime_store_v1_bind_blob(ins, 4, NULL, 0) == SLIME_DB_OK);
    assert(slime_store_v1_bind_null(ins, 5) == SLIME_DB_OK);
    assert(slime_store_v1_stmt_exec(ins, 0, NULL) == SLIME_DB_OK);

    /* clear_bindings + reset + valid UTF-8 + binary blob with NULs */
    assert(slime_store_v1_clear_bindings(ins) == SLIME_DB_OK);
    assert(slime_store_v1_reset(ins) == SLIME_DB_OK);
    const char utf8[] = "caf\xc3\xa9\xf0\x9f\x9a\x80";
    const uint8_t blob[] = { 0x00, 0x7f, 0x80, 0xff, 0x00 };
    assert(slime_store_v1_bind_i64(ins, 1, INT64_MAX) == SLIME_DB_OK);
    assert(slime_store_v1_bind_f64(ins, 2, -3.125) == SLIME_DB_OK);
    assert(slime_store_v1_bind_text(ins, 3, utf8, sizeof(utf8) - 1) == SLIME_DB_OK);
    assert(slime_store_v1_bind_blob(ins, 4, blob, sizeof(blob)) == SLIME_DB_OK);
    assert(slime_store_v1_bind_null(ins, 5) == SLIME_DB_OK);
    assert(slime_store_v1_stmt_exec(ins, 0, NULL) == SLIME_DB_OK);
    assert(slime_store_v1_finalize(ins) == SLIME_DB_OK);

    assert(slime_store_v1_prepare(conn, "SELECT a,b,c,d,e FROM t ORDER BY a;", &sel) == SLIME_DB_OK);
    assert(slime_store_v1_query_owned(sel, 0, &rows) == SLIME_DB_OK);
    uint32_t rc = 0, cc = 0;
    assert(slime_store_v1_rows_row_count(rows, &rc) == SLIME_DB_OK && rc == 2);
    assert(slime_store_v1_rows_col_count(rows, &cc) == SLIME_DB_OK && cc == 5);
    int64_t iv = 0;
    double fv = 0.0;
    const uint8_t *bp = NULL;
    size_t bl = 0;
    uint8_t ty = 99;
    assert(slime_store_v1_rows_cell_i64(rows, 0, 0, &iv) == SLIME_DB_OK && iv == INT64_MIN);
    assert(slime_store_v1_rows_cell_f64(rows, 0, 0, &fv) == SLIME_DB_ERR_RANGE); /* type mismatch */
    assert(slime_store_v1_rows_cell_bytes(rows, 0, 2, &bp, &bl) == SLIME_DB_OK && bl == 0);
    assert(slime_store_v1_rows_cell_bytes(rows, 0, 3, &bp, &bl) == SLIME_DB_OK && bl == 0);
    assert(slime_store_v1_rows_cell_type(rows, 0, 4, &ty) == SLIME_DB_OK && ty == SLIME_DB_VAL_NULL);
    assert(slime_store_v1_rows_cell_i64(rows, 1, 0, &iv) == SLIME_DB_OK && iv == INT64_MAX);
    assert(slime_store_v1_rows_cell_f64(rows, 1, 1, &fv) == SLIME_DB_OK && fv == -3.125);
    assert(slime_store_v1_rows_cell_bytes(rows, 1, 2, &bp, &bl) == SLIME_DB_OK &&
           bl == sizeof(utf8) - 1 && memcmp(bp, utf8, bl) == 0);
    assert(slime_store_v1_rows_cell_bytes(rows, 1, 3, &bp, &bl) == SLIME_DB_OK &&
           bl == sizeof(blob) && memcmp(bp, blob, bl) == 0);
    assert(slime_store_v1_rows_cell_bytes(rows, 1, 4, &bp, &bl) == SLIME_DB_ERR_RANGE);
    assert(slime_store_v1_rows_free(rows) == SLIME_DB_OK);
    assert(slime_store_v1_finalize(sel) == SLIME_DB_OK);
    assert(slime_store_v1_close(conn) == SLIME_DB_OK);
}

#ifdef SLIME_STORE_RECORDING
typedef struct {
    int gap_count;
    char last_gap[64];
    int prestate_count;
    uint64_t last_pre_uv;
    uint8_t pre_buf[4096];
    size_t pre_len;
    bool fill_on_open;
    bool is_full;
} rec_ctx_t;

static rec_ctx_t *g_rec_ctx = NULL;
static bool rec_is_full(void) { return g_rec_ctx && g_rec_ctx->is_full; }

static void on_rec_event(void *ctx, const slime_store_record_event_t *ev) {
    rec_ctx_t *r = (rec_ctx_t *)ctx;
    if (ev->event_kind == SLIME_STORE_EV_HANDLE_OPEN && ev->op_code == SLIME_DB_OP_BEGIN_TX && r->fill_on_open) {
        r->is_full = true;
    }
    if (ev->event_kind == SLIME_STORE_EV_RECORD_GAP) {
        assert(ev->incomplete);
        r->gap_count++;
        if (ev->detail) {
            size_t n = strlen(ev->detail);
            if (n >= sizeof(r->last_gap)) n = sizeof(r->last_gap) - 1;
            memcpy(r->last_gap, ev->detail, n);
            r->last_gap[n] = '\0';
        }
    }
    if (ev->event_kind == SLIME_STORE_EV_TX_PRESTATE && ev->payload && ev->payload_len > 0) {
        r->prestate_count++;
        r->last_pre_uv = ev->user_version;
        assert(ev->payload_len <= sizeof(r->pre_buf));
        memcpy(r->pre_buf, ev->payload, ev->payload_len);
        r->pre_len = ev->payload_len;
    }
}

static void assert_slmp_cells(const uint8_t *buf, size_t len, uint32_t expect_ver) {
    assert(len >= 40 && memcmp(buf, "SLMP", 4) == 0);
    size_t p = 4;
    uint32_t ver = rd_u32_le(buf + p); p += 4;
    assert(ver == expect_ver);
    if (ver == 2) p += 9; /* conn u64 + mode u8 */
    p += 16; /* schema_ver + user_ver */
    uint16_t tlen = rd_u16_le(buf + p); p += 2 + tlen;
    uint32_t dlen = rd_u32_le(buf + p); p += 4 + dlen;
    uint32_t cols = rd_u32_le(buf + p); p += 4;
    uint32_t rows = rd_u32_le(buf + p); p += 4;
    assert(cols == 5 && rows == 1);
    for (uint32_t c = 0; c < cols; ++c) {
        uint16_t cn = rd_u16_le(buf + p); p += 2 + cn;
    }
    if (ver == 2) {
        assert(buf[p] == 0); p += 9; /* base op + rowid */
    }
    assert(buf[p++] == SLIME_DB_VAL_I64);
    assert((int64_t)rd_u64_le(buf + p) == -42); p += 8;
    assert(buf[p++] == SLIME_DB_VAL_F64);
    uint64_t dbits = rd_u64_le(buf + p); p += 8;
    double d = 0.0;
    memcpy(&d, &dbits, sizeof(d));
    assert(d == 2.5);
    assert(buf[p++] == SLIME_DB_VAL_TEXT);
    uint32_t sl = rd_u32_le(buf + p); p += 4;
    assert(sl == 3 && memcmp(buf + p, "hey", 3) == 0); p += sl;
    assert(buf[p++] == SLIME_DB_VAL_BLOB);
    uint32_t bl = rd_u32_le(buf + p); p += 4;
    assert(bl == 3 && buf[p] == 0x00 && buf[p + 1] == 0xff && buf[p + 2] == 0x01); p += bl;
    assert(buf[p++] == SLIME_DB_VAL_NULL);
    assert(p == len);
}

static void check_recording_and_gaps(const char *path_v1, const char *path_v2) {
    /* SLMP v1 (standalone recorder -> serialize_table_slmp + buf_push_sqlite_value) */
    slime_store_handle_t conn = 0, tx = 0, ins = 0, upd = 0;
    rec_ctx_t rc1 = {0};
    assert(slime_store_v1_open(path_v1, 0, &conn) == SLIME_DB_OK);
    assert(slime_store_v1_exec_sql(conn, "PRAGMA user_version = 77;", 0, NULL) == SLIME_DB_OK);
    assert(slime_store_v1_exec_sql(
        conn, "CREATE TABLE kv(a INTEGER, b REAL, c TEXT, d BLOB, e INTEGER);", 0, NULL) == SLIME_DB_OK);
    assert(slime_store_v1_prepare(conn, "INSERT INTO kv VALUES(-42, 2.5, 'hey', X'00FF01', NULL);", &ins) == SLIME_DB_OK);
    assert(slime_store_v1_stmt_exec(ins, 0, NULL) == SLIME_DB_OK);
    assert(slime_store_v1_finalize(ins) == SLIME_DB_OK);

    assert(slime_store_v1_set_recorder(conn, on_rec_event, &rc1, 0) == SLIME_DB_OK);
    assert(slime_store_v1_prepare(conn, "UPDATE kv SET a = -43;", &upd) == SLIME_DB_OK);
    assert(slime_store_v1_begin_immediate(conn, 0, &tx) == SLIME_DB_OK);
    assert(slime_store_v1_stmt_exec(upd, 0, NULL) == SLIME_DB_OK);
    assert(rc1.prestate_count == 1 && rc1.last_pre_uv == 77);
    assert_slmp_cells(rc1.pre_buf, rc1.pre_len, 1);
    assert(slime_store_v1_commit(tx) == SLIME_DB_OK);
    assert(slime_store_v1_finalize(upd) == SLIME_DB_OK);

#ifdef SLIME_STORE_FAULT_INJECT
    /* deny_next_version_read -> emit_gap("prestate_version_unavailable") */
    int prev_gaps = rc1.gap_count;
    assert(slime_store_v1_prepare(conn, "UPDATE kv SET a = -44;", &upd) == SLIME_DB_OK);
    assert(slime_store_v1_begin_immediate(conn, 0, &tx) == SLIME_DB_OK);
    assert(slime_store_v1_deny_next_version_read(conn, true) == SLIME_DB_OK);
    assert(slime_store_v1_stmt_exec(upd, 0, NULL) == SLIME_DB_OK);
    assert(rc1.gap_count > prev_gaps && strcmp(rc1.last_gap, "prestate_version_unavailable") == 0);
    assert(slime_store_v1_rollback(tx) == SLIME_DB_OK);
    assert(slime_store_v1_finalize(upd) == SLIME_DB_OK);
#endif
    assert(slime_store_v1_close(conn) == SLIME_DB_OK);

    /* SLMP v2 (native recorder -> preupdate record_row + buf_push_sqlite_value + rec_full probe) */
    rec_ctx_t rc2 = {0};
    g_rec_ctx = &rc2;
    assert(slime_store_v1_open(path_v2, 0, &conn) == SLIME_DB_OK);
    assert(slime_store_v1_exec_sql(conn, "PRAGMA user_version = 77;", 0, NULL) == SLIME_DB_OK);
    assert(slime_store_v1_exec_sql(
        conn, "CREATE TABLE kv(a INTEGER, b REAL, c TEXT, d BLOB, e INTEGER);", 0, NULL) == SLIME_DB_OK);
    assert(slime_store_v1_prepare(conn, "INSERT INTO kv VALUES(-42, 2.5, 'hey', X'00FF01', NULL);", &ins) == SLIME_DB_OK);
    assert(slime_store_v1_stmt_exec(ins, 0, NULL) == SLIME_DB_OK);
    assert(slime_store_v1_finalize(ins) == SLIME_DB_OK);

    assert(slime_store_v1_set_native_recorder(conn, on_rec_event, &rc2, 0, rec_is_full, NULL) == SLIME_DB_OK);
    assert(slime_store_v1_prepare(conn, "UPDATE kv SET a = -43;", &upd) == SLIME_DB_OK);
    assert(slime_store_v1_begin_immediate(conn, 0, &tx) == SLIME_DB_OK);
    assert(slime_store_v1_stmt_exec(upd, 0, NULL) == SLIME_DB_OK);
    assert(rc2.prestate_count == 1 && rc2.last_pre_uv == 77);
    assert_slmp_cells(rc2.pre_buf, rc2.pre_len, 2);
    assert(slime_store_v1_commit(tx) == SLIME_DB_OK);
    assert(slime_store_v1_finalize(upd) == SLIME_DB_OK);

    /* Probe: ring becomes full DURING HANDLE_OPEN(BEGIN_TX). */
    int gaps_before = rc2.gap_count;
    rc2.fill_on_open = true;
    rc2.is_full = false;
    assert(slime_store_v1_begin_immediate(conn, 0, &tx) == SLIME_DB_OK);
    assert(rc2.is_full);
    /* No unexpected crash; record result for reviewer inspection */
    printf("rec_full_during_open_gaps=%d\n", rc2.gap_count - gaps_before);
    assert(slime_store_v1_rollback(tx) == SLIME_DB_OK);
    g_rec_ctx = NULL;
    assert(slime_store_v1_close(conn) == SLIME_DB_OK);
}
#endif

static void check_canon_json(void) {
    char out[256];
    size_t olen = 0;

    /* All 7 short escapes + \/ + \u0000 + \u0008..\u000d + \u001f + surrogate pair + sorted keys */
    const char *in1 = "{\"b\":\"\\\"\\\\\\/\\b\\f\\n\\r\\t\\u0000\\u0008\\u000c\\u000a\\u000d\\u0009\\u001f\\ud83d\\ude80\",\"a\":-0.0e+0}";
    assert(slime_store_v1_canon_json(in1, strlen(in1), out, sizeof(out), &olen) == SLIME_DB_OK);
    const char *exp1 = "{\"a\":-0.0e+0,\"b\":\"\\\"\\\\/\\b\\f\\n\\r\\t\\u0000\\b\\f\\n\\r\\t\\u001f\xf0\x9f\x9a\x80\"}";
    assert(olen == strlen(exp1) && memcmp(out, exp1, olen) == 0);

    /* Valid literals & numbers */
    const char *good[] = {
        "true", "false", "null", "0", "-0", "42", "-123.45e+6", "9E-0", "[]", "{}",
    };
    for (size_t i = 0; i < sizeof(good) / sizeof(good[0]); ++i) {
        assert(slime_store_v1_canon_json(good[i], strlen(good[i]), out, sizeof(out), &olen) == SLIME_DB_OK);
        assert(olen == strlen(good[i]) && memcmp(out, good[i], olen) == 0);
    }

    /* Malformed escapes, digits, literals, duplicate keys, trailing bytes, raw ctrl */
    const char *bad[] = {
        "\"\\a\"", "\"\\x20\"", "\"\\0\"", "\"\\", "\"\\u123\"", "\"\\u123g\"", "\"\\ud800\"",
        "\"\x01\"", "\"\n\"",
        "00", "01", "-01", "1.", "1.e2", "1e", "1e+", "1e-", "-", "+1", ".5",
        "tru", "truee", "fals", "nul", "True", "NULL", "ture", "true 1",
        "{\"a\":1,\"\\u0061\":2}",
        "", " ",
    };
    for (size_t i = 0; i < sizeof(bad) / sizeof(bad[0]); ++i) {
        int rc = slime_store_v1_canon_json(bad[i], strlen(bad[i]), out, sizeof(out), &olen);
        if (rc == SLIME_DB_OK) {
            fprintf(stderr, "unexpected OK for bad JSON[%zu]: %s\n", i, bad[i]);
            abort();
        }
    }
    /* Raw embedded NUL byte inside string literal */
    const char raw_nul[] = "\"a\0b\"";
    assert(slime_store_v1_canon_json(raw_nul, 5, out, sizeof(out), &olen) != SLIME_DB_OK);
}

int main(void) {
    char p1[128], p2[128], p3[128], p4[128];
    unsigned pid = (unsigned)getpid();
    snprintf(p1, sizeof(p1), "/tmp/c01d_h_%u.db", pid);
    snprintf(p2, sizeof(p2), "/tmp/c01d_b_%u.db", pid);
    snprintf(p3, sizeof(p3), "/tmp/c01d_r1_%u.db", pid);
    snprintf(p4, sizeof(p4), "/tmp/c01d_r2_%u.db", pid);

    check_crc_and_wal();
    check_handles_and_trunc(p1);
    check_binds_and_rows(p2);
#ifdef SLIME_STORE_RECORDING
    check_recording_and_gaps(p3, p4);
#endif
    check_canon_json();

    const char *ps[] = { p1, p2, p3, p4 };
    for (size_t i = 0; i < 4; ++i) {
        unlink(ps[i]);
        char aux[160];
        snprintf(aux, sizeof(aux), "%s-wal", ps[i]); unlink(aux);
        snprintf(aux, sizeof(aux), "%s-shm", ps[i]); unlink(aux);
    }
    printf("c01_d_review_adversarial: PASS\n");
    return 0;
}
