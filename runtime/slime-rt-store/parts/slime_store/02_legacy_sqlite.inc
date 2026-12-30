/* ============================================================================
 * Legacy pointer-based SQLite3 wrapper (v0.0.6 compatible)
 * ============================================================================ */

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
    if (!path || !out_db) return SLIME_SQL_ERR_INVALID;
    slime_sqlite_db_t *db = (slime_sqlite_db_t *)slime_store_calloc(1, sizeof(*db));
    if (!db) return SLIME_SQL_ERR;
    if (sqlite3_open(path, &db->raw) != SQLITE_OK) {
        if (db->raw) sqlite3_close(db->raw);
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
    if (!db) return SLIME_SQL_ERR_INVALID;
    if (db->active_stmts > 0u) return SLIME_SQL_ERR_ACTIVE;
    int rc = sqlite3_close(db->raw);
    if (rc != SQLITE_OK) return SLIME_SQL_ERR;
    free(db);
    return SLIME_SQL_OK;
}

int slime_sqlite_exec(slime_sqlite_db_t *db, const char *sql) {
    if (!db || !db->raw || !sql) return SLIME_SQL_ERR_INVALID;
    char *errmsg = NULL;
    int rc = sqlite3_exec(db->raw, sql, NULL, NULL, &errmsg);
    if (errmsg) sqlite3_free(errmsg);
    return rc == SQLITE_OK ? SLIME_SQL_OK : SLIME_SQL_ERR;
}

int slime_sqlite_prepare(slime_sqlite_db_t *db, const char *sql, slime_sqlite_stmt_t **out_stmt) {
    if (!db || !db->raw || !sql || !out_stmt) return SLIME_SQL_ERR_INVALID;
    slime_sqlite_stmt_t *stmt = (slime_sqlite_stmt_t *)slime_store_calloc(1, sizeof(*stmt));
    if (!stmt) return SLIME_SQL_ERR;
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

static bool legacy_stmt_live(const slime_sqlite_stmt_t *stmt) {
    return stmt && !stmt->finalized && stmt->raw;
}

int slime_sqlite_bind_i64(slime_sqlite_stmt_t *stmt, int idx, int64_t val) {
    if (!legacy_stmt_live(stmt)) return SLIME_SQL_ERR_FINALIZED;
    return sqlite3_bind_int64(stmt->raw, idx, (sqlite3_int64)val) == SQLITE_OK ? SLIME_SQL_OK : SLIME_SQL_ERR;
}

int slime_sqlite_bind_f64(slime_sqlite_stmt_t *stmt, int idx, double val) {
    if (!legacy_stmt_live(stmt)) return SLIME_SQL_ERR_FINALIZED;
    return sqlite3_bind_double(stmt->raw, idx, val) == SQLITE_OK ? SLIME_SQL_OK : SLIME_SQL_ERR;
}

int slime_sqlite_bind_text(slime_sqlite_stmt_t *stmt, int idx, const char *text, size_t len) {
    if (!legacy_stmt_live(stmt)) return SLIME_SQL_ERR_FINALIZED;
    if ((!text && len > 0) || len > (size_t)INT_MAX) return SLIME_SQL_ERR_INVALID;
    return sqlite3_bind_text(stmt->raw, idx, text ? text : "", (int)len, SQLITE_TRANSIENT) == SQLITE_OK
        ? SLIME_SQL_OK : SLIME_SQL_ERR;
}

int slime_sqlite_bind_blob(slime_sqlite_stmt_t *stmt, int idx, const uint8_t *data, size_t len) {
    if (!legacy_stmt_live(stmt)) return SLIME_SQL_ERR_FINALIZED;
    if ((!data && len > 0) || len > (size_t)INT_MAX) return SLIME_SQL_ERR_INVALID;
    return sqlite3_bind_blob(stmt->raw, idx, data ? data : (const uint8_t *)"", (int)len, SQLITE_TRANSIENT) == SQLITE_OK
        ? SLIME_SQL_OK : SLIME_SQL_ERR;
}

int slime_sqlite_bind_null(slime_sqlite_stmt_t *stmt, int idx) {
    if (!legacy_stmt_live(stmt)) return SLIME_SQL_ERR_FINALIZED;
    return sqlite3_bind_null(stmt->raw, idx) == SQLITE_OK ? SLIME_SQL_OK : SLIME_SQL_ERR;
}

int slime_sqlite_step(slime_sqlite_stmt_t *stmt) {
    if (!legacy_stmt_live(stmt)) return SLIME_SQL_ERR_FINALIZED;
    int rc = sqlite3_step(stmt->raw);
    if (rc == SQLITE_ROW) return SLIME_SQL_ROW;
    if (rc == SQLITE_DONE) return SLIME_SQL_DONE;
    return SLIME_SQL_ERR;
}

int slime_sqlite_reset(slime_sqlite_stmt_t *stmt) {
    if (!legacy_stmt_live(stmt)) return SLIME_SQL_ERR_FINALIZED;
    return sqlite3_reset(stmt->raw) == SQLITE_OK ? SLIME_SQL_OK : SLIME_SQL_ERR;
}

bool slime_sqlite_col_is_null(const slime_sqlite_stmt_t *stmt, int col) {
    if (!legacy_stmt_live(stmt)) return true;
    return sqlite3_column_type(stmt->raw, col) == SQLITE_NULL;
}

int64_t slime_sqlite_col_i64(const slime_sqlite_stmt_t *stmt, int col) {
    if (!legacy_stmt_live(stmt)) return 0;
    return (int64_t)sqlite3_column_int64(stmt->raw, col);
}

double slime_sqlite_col_f64(const slime_sqlite_stmt_t *stmt, int col) {
    if (!legacy_stmt_live(stmt)) return 0.0;
    return sqlite3_column_double(stmt->raw, col);
}

const char *slime_sqlite_col_text(const slime_sqlite_stmt_t *stmt, int col, size_t *out_len) {
    if (!legacy_stmt_live(stmt)) {
        if (out_len) *out_len = 0;
        return NULL;
    }
    const unsigned char *p = sqlite3_column_text(stmt->raw, col);
    if (out_len) *out_len = (size_t)sqlite3_column_bytes(stmt->raw, col);
    return (const char *)p;
}

const uint8_t *slime_sqlite_col_blob(const slime_sqlite_stmt_t *stmt, int col, size_t *out_len) {
    if (!legacy_stmt_live(stmt)) {
        if (out_len) *out_len = 0;
        return NULL;
    }
    const uint8_t *p = (const uint8_t *)sqlite3_column_blob(stmt->raw, col);
    if (out_len) *out_len = (size_t)sqlite3_column_bytes(stmt->raw, col);
    return p;
}

int slime_sqlite_finalize(slime_sqlite_stmt_t *stmt) {
    if (!stmt) return SLIME_SQL_ERR_INVALID;
    if (stmt->finalized) return SLIME_SQL_ERR_FINALIZED;
    int rc = sqlite3_finalize(stmt->raw);
    stmt->raw = NULL;
    stmt->finalized = true;
    if (stmt->db && stmt->db->active_stmts > 0u) stmt->db->active_stmts -= 1u;
    free(stmt);
    return rc == SQLITE_OK ? SLIME_SQL_OK : SLIME_SQL_ERR;
}

