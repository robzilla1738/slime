#include "slime_store.h"

#include <limits.h>
#include <sqlite3.h>
#include <stdlib.h>
#include <string.h>

static uint32_t crc32c_table[256];
static bool crc32c_ready = false;

static void crc32c_init(void) {
    if (crc32c_ready) {
        return;
    }
    for (uint32_t i = 0; i < 256; ++i) {
        uint32_t c = i;
        for (int j = 0; j < 8; ++j) {
            c = (c & 1u) ? ((c >> 1) ^ 0x82f63b78u) : (c >> 1);
        }
        crc32c_table[i] = c;
    }
    crc32c_ready = true;
}

uint32_t slime_crc32c(const uint8_t *data, size_t len) {
    crc32c_init();
    uint32_t crc = 0xffffffffu;
    for (size_t i = 0; i < len; ++i) {
        crc = crc32c_table[(crc ^ data[i]) & 0xffu] ^ (crc >> 8);
    }
    return ~crc;
}

static void write_u16_le(uint8_t *p, uint16_t v) {
    p[0] = (uint8_t)(v & 0xffu);
    p[1] = (uint8_t)((v >> 8) & 0xffu);
}

static void write_u32_le(uint8_t *p, uint32_t v) {
    p[0] = (uint8_t)(v & 0xffu);
    p[1] = (uint8_t)((v >> 8) & 0xffu);
    p[2] = (uint8_t)((v >> 16) & 0xffu);
    p[3] = (uint8_t)((v >> 24) & 0xffu);
}

static void write_u64_le(uint8_t *p, uint64_t v) {
    for (int i = 0; i < 8; ++i) {
        p[i] = (uint8_t)((v >> (i * 8)) & 0xffu);
    }
}

static uint32_t read_u32_le(const uint8_t *p) {
    return (uint32_t)p[0] | ((uint32_t)p[1] << 8) | ((uint32_t)p[2] << 16) | ((uint32_t)p[3] << 24);
}

static uint64_t read_u64_le(const uint8_t *p) {
    uint64_t v = 0;
    for (int i = 0; i < 8; ++i) {
        v |= ((uint64_t)p[i]) << (i * 8);
    }
    return v;
}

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
) {
    if (!table || (!key && key_len > 0) || (!is_delete && !val && val_len > 0) || !out) {
        return 0;
    }
    size_t tlen = strlen(table);
    if (tlen > 0xffffu || key_len > 0xffffffffu || val_len > 0xffffffffu) {
        return 0;
    }
    uint64_t payload_len64 =
        1ULL + 2ULL + (uint64_t)tlen + 4ULL + (uint64_t)key_len + (is_delete ? 0ULL : (4ULL + (uint64_t)val_len));
    if (payload_len64 > 0xffffffffULL || payload_len64 + 24ULL > (uint64_t)out_cap) {
        return 0;
    }
    uint32_t payload_len = (uint32_t)payload_len64;
    size_t total = 20u + (size_t)payload_len + 4u;
    memcpy(out, "SLMF", 4);
    write_u64_le(out + 4, seq);
    write_u32_le(out + 12, 1u);
    write_u32_le(out + 16, (uint32_t)payload_len);
    size_t pos = 20u;
    out[pos++] = is_delete ? 0x02u : 0x01u;
    write_u16_le(out + pos, (uint16_t)tlen);
    pos += 2u;
    memcpy(out + pos, table, tlen);
    pos += tlen;
    write_u32_le(out + pos, (uint32_t)key_len);
    pos += 4u;
    if (key_len > 0) {
        memcpy(out + pos, key, key_len);
        pos += key_len;
    }
    if (!is_delete) {
        write_u32_le(out + pos, (uint32_t)val_len);
        pos += 4u;
        if (val_len > 0) {
            memcpy(out + pos, val, val_len);
            pos += val_len;
        }
    }
    uint32_t crc = slime_crc32c(out, pos);
    write_u32_le(out + pos, crc);
    return total;
}

bool slime_wal_frame_verify(const uint8_t *buf, size_t len, uint64_t *out_seq, size_t *out_consumed) {
    if (!buf || len < 24u || memcmp(buf, "SLMF", 4) != 0) {
        return false;
    }
    uint64_t seq = read_u64_le(buf + 4);
    uint32_t payload_len = read_u32_le(buf + 16);
    if ((size_t)payload_len > len - 24u) {
        return false;
    }
    size_t body_end = 20u + (size_t)payload_len;
    uint32_t expected_crc = read_u32_le(buf + body_end);
    if (slime_crc32c(buf, body_end) != expected_crc) {
        return false;
    }
    if (out_seq) {
        *out_seq = seq;
    }
    if (out_consumed) {
        *out_consumed = body_end + 4u;
    }
    return true;
}

struct slime_sqlite_db {
    sqlite3 *raw;
    uint32_t active_stmts;
};

struct slime_sqlite_stmt {
    slime_sqlite_db_t *db;
    sqlite3_stmt *raw;
    bool finalized;
};

int slime_sqlite_open(const char *path, slime_sqlite_db_t **out_db) {
    if (!path || !out_db) {
        return SLIME_SQL_ERR_INVALID;
    }
    slime_sqlite_db_t *db = (slime_sqlite_db_t *)calloc(1, sizeof(*db));
    if (!db) {
        return SLIME_SQL_ERR;
    }
    if (sqlite3_open(path, &db->raw) != SQLITE_OK) {
        if (db->raw) {
            sqlite3_close(db->raw);
        }
        free(db);
        return SLIME_SQL_ERR;
    }
    *out_db = db;
    return SLIME_SQL_OK;
}

uint32_t slime_sqlite_active_stmts(const slime_sqlite_db_t *db) {
    return db ? db->active_stmts : 0u;
}

int slime_sqlite_close(slime_sqlite_db_t *db) {
    if (!db) {
        return SLIME_SQL_ERR_INVALID;
    }
    if (db->active_stmts > 0u) {
        return SLIME_SQL_ERR_ACTIVE;
    }
    int rc = sqlite3_close(db->raw);
    if (rc != SQLITE_OK) {
        return SLIME_SQL_ERR;
    }
    free(db);
    return SLIME_SQL_OK;
}

int slime_sqlite_exec(slime_sqlite_db_t *db, const char *sql) {
    if (!db || !db->raw || !sql) {
        return SLIME_SQL_ERR_INVALID;
    }
    char *errmsg = NULL;
    int rc = sqlite3_exec(db->raw, sql, NULL, NULL, &errmsg);
    if (errmsg) {
        sqlite3_free(errmsg);
    }
    return rc == SQLITE_OK ? SLIME_SQL_OK : SLIME_SQL_ERR;
}

int slime_sqlite_prepare(slime_sqlite_db_t *db, const char *sql, slime_sqlite_stmt_t **out_stmt) {
    if (!db || !db->raw || !sql || !out_stmt) {
        return SLIME_SQL_ERR_INVALID;
    }
    slime_sqlite_stmt_t *stmt = (slime_sqlite_stmt_t *)calloc(1, sizeof(*stmt));
    if (!stmt) {
        return SLIME_SQL_ERR;
    }
    if (sqlite3_prepare_v2(db->raw, sql, -1, &stmt->raw, NULL) != SQLITE_OK) {
        free(stmt);
        return SLIME_SQL_ERR;
    }
    stmt->db = db;
    stmt->finalized = false;
    db->active_stmts += 1u;
    *out_stmt = stmt;
    return SLIME_SQL_OK;
}

static bool stmt_live(const slime_sqlite_stmt_t *stmt) {
    return stmt && !stmt->finalized && stmt->raw;
}

int slime_sqlite_bind_i64(slime_sqlite_stmt_t *stmt, int idx, int64_t val) {
    if (!stmt_live(stmt)) {
        return SLIME_SQL_ERR_FINALIZED;
    }
    return sqlite3_bind_int64(stmt->raw, idx, (sqlite3_int64)val) == SQLITE_OK ? SLIME_SQL_OK : SLIME_SQL_ERR;
}

int slime_sqlite_bind_f64(slime_sqlite_stmt_t *stmt, int idx, double val) {
    if (!stmt_live(stmt)) {
        return SLIME_SQL_ERR_FINALIZED;
    }
    return sqlite3_bind_double(stmt->raw, idx, val) == SQLITE_OK ? SLIME_SQL_OK : SLIME_SQL_ERR;
}

int slime_sqlite_bind_text(slime_sqlite_stmt_t *stmt, int idx, const char *text, size_t len) {
    if (!stmt_live(stmt)) {
        return SLIME_SQL_ERR_FINALIZED;
    }
    if ((!text && len > 0) || len > (size_t)INT_MAX) {
        return SLIME_SQL_ERR_INVALID;
    }
    return sqlite3_bind_text(stmt->raw, idx, text ? text : "", (int)len, SQLITE_TRANSIENT) == SQLITE_OK
        ? SLIME_SQL_OK
        : SLIME_SQL_ERR;
}

int slime_sqlite_bind_blob(slime_sqlite_stmt_t *stmt, int idx, const uint8_t *data, size_t len) {
    if (!stmt_live(stmt)) {
        return SLIME_SQL_ERR_FINALIZED;
    }
    if ((!data && len > 0) || len > (size_t)INT_MAX) {
        return SLIME_SQL_ERR_INVALID;
    }
    return sqlite3_bind_blob(stmt->raw, idx, data ? data : (const uint8_t *)"", (int)len, SQLITE_TRANSIENT) == SQLITE_OK
        ? SLIME_SQL_OK
        : SLIME_SQL_ERR;
}

int slime_sqlite_bind_null(slime_sqlite_stmt_t *stmt, int idx) {
    if (!stmt_live(stmt)) {
        return SLIME_SQL_ERR_FINALIZED;
    }
    return sqlite3_bind_null(stmt->raw, idx) == SQLITE_OK ? SLIME_SQL_OK : SLIME_SQL_ERR;
}

int slime_sqlite_step(slime_sqlite_stmt_t *stmt) {
    if (!stmt_live(stmt)) {
        return SLIME_SQL_ERR_FINALIZED;
    }
    int rc = sqlite3_step(stmt->raw);
    if (rc == SQLITE_ROW) {
        return SLIME_SQL_ROW;
    }
    if (rc == SQLITE_DONE) {
        return SLIME_SQL_DONE;
    }
    return SLIME_SQL_ERR;
}

int slime_sqlite_reset(slime_sqlite_stmt_t *stmt) {
    if (!stmt_live(stmt)) {
        return SLIME_SQL_ERR_FINALIZED;
    }
    return sqlite3_reset(stmt->raw) == SQLITE_OK ? SLIME_SQL_OK : SLIME_SQL_ERR;
}

bool slime_sqlite_col_is_null(const slime_sqlite_stmt_t *stmt, int col) {
    if (!stmt_live(stmt)) {
        return true;
    }
    return sqlite3_column_type(stmt->raw, col) == SQLITE_NULL;
}

int64_t slime_sqlite_col_i64(const slime_sqlite_stmt_t *stmt, int col) {
    if (!stmt_live(stmt)) {
        return 0;
    }
    return (int64_t)sqlite3_column_int64(stmt->raw, col);
}

double slime_sqlite_col_f64(const slime_sqlite_stmt_t *stmt, int col) {
    if (!stmt_live(stmt)) {
        return 0.0;
    }
    return sqlite3_column_double(stmt->raw, col);
}

const char *slime_sqlite_col_text(const slime_sqlite_stmt_t *stmt, int col, size_t *out_len) {
    if (!stmt_live(stmt)) {
        if (out_len) *out_len = 0;
        return NULL;
    }
    const unsigned char *p = sqlite3_column_text(stmt->raw, col);
    if (out_len) {
        *out_len = (size_t)sqlite3_column_bytes(stmt->raw, col);
    }
    return (const char *)p;
}

const uint8_t *slime_sqlite_col_blob(const slime_sqlite_stmt_t *stmt, int col, size_t *out_len) {
    if (!stmt_live(stmt)) {
        if (out_len) *out_len = 0;
        return NULL;
    }
    const uint8_t *p = (const uint8_t *)sqlite3_column_blob(stmt->raw, col);
    if (out_len) {
        *out_len = (size_t)sqlite3_column_bytes(stmt->raw, col);
    }
    return p;
}

int slime_sqlite_finalize(slime_sqlite_stmt_t *stmt) {
    if (!stmt) {
        return SLIME_SQL_ERR_INVALID;
    }
    if (stmt->finalized) {
        return SLIME_SQL_ERR_FINALIZED;
    }
    int rc = sqlite3_finalize(stmt->raw);
    stmt->raw = NULL;
    stmt->finalized = true;
    if (stmt->db && stmt->db->active_stmts > 0u) {
        stmt->db->active_stmts -= 1u;
    }
    free(stmt);
    return rc == SQLITE_OK ? SLIME_SQL_OK : SLIME_SQL_ERR;
}
