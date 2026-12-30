
/* ============================================================================
 * Error mapping, UTF-8 validation, deadlines, and recorder/fault helpers
 * ============================================================================ */

static void set_conn_err(v1_conn_t *conn, int db_err, int sqlite_ext_err, const char *msg) {
    if (!conn) return;
    conn->last_db_err = db_err;
    conn->last_sqlite_ext_err = sqlite_ext_err;
    if (msg && msg[0] != '\0') {
        size_t n = strlen(msg);
        if (n >= SLIME_LAST_ERR_CAP) n = SLIME_LAST_ERR_CAP - 1u;
        memcpy(conn->last_err_msg, msg, n);
        conn->last_err_msg[n] = '\0';
    } else {
        conn->last_err_msg[0] = '\0';
    }
}

static void clear_conn_err(v1_conn_t *conn) {
    if (!conn) return;
    conn->last_db_err = SLIME_DB_OK;
    conn->last_sqlite_ext_err = SQLITE_OK;
    conn->last_err_msg[0] = '\0';
}

static int map_sqlite_err(int ext_rc, bool hit_deadline, bool cancelled) {
    if (cancelled || ext_rc == SQLITE_INTERRUPT) {
        return SLIME_DB_ERR_CANCELLED;
    }
    int base = ext_rc & 0xff;
    switch (base) {
        case SQLITE_OK:
        case SQLITE_ROW:
        case SQLITE_DONE:
            return SLIME_DB_OK;
        case SQLITE_BUSY:
            return hit_deadline ? SLIME_DB_ERR_TIMED_OUT : SLIME_DB_ERR_BUSY;
        case SQLITE_LOCKED:
            return hit_deadline ? SLIME_DB_ERR_TIMED_OUT : SLIME_DB_ERR_LOCKED;
        case SQLITE_FULL:
            return SLIME_DB_ERR_NO_SPACE;
        case SQLITE_IOERR:
        case SQLITE_CORRUPT:
        case SQLITE_NOTADB:
            return SLIME_DB_ERR_IO;
        case SQLITE_CONSTRAINT:
            if (ext_rc == SQLITE_CONSTRAINT_UNIQUE || ext_rc == SQLITE_CONSTRAINT_PRIMARYKEY) {
                return SLIME_DB_ERR_UNIQUE_CONFLICT;
            }
            if (ext_rc == SQLITE_CONSTRAINT_NOTNULL) {
                return SLIME_DB_ERR_NULL_VIOLATION;
            }
            return SLIME_DB_ERR_CONSTRAINT;
        case SQLITE_RANGE:
        case SQLITE_MISMATCH:
            return SLIME_DB_ERR_RANGE;
        case SQLITE_SCHEMA:
            return SLIME_DB_ERR_SCHEMA_MISMATCH;
        case SQLITE_PERM:
        case SQLITE_READONLY:
        case SQLITE_AUTH:
        case SQLITE_CANTOPEN:
            return SLIME_DB_ERR_PERMISSION_DENIED;
        case SQLITE_ERROR:
            return SLIME_DB_ERR_INVALID_SQL;
        default:
            return SLIME_DB_ERR_OTHER;
    }
}

static int record_sqlite_err(v1_conn_t *conn, int fallback_rc) {
    int ext_rc = conn->raw ? sqlite3_extended_errcode(conn->raw) : fallback_rc;
    if (ext_rc == SQLITE_OK) ext_rc = fallback_rc;
    bool cancelled = atomic_load(&conn->cancelled);
    int mapped = map_sqlite_err(ext_rc, conn->op_hit_deadline, cancelled);
    const char *msg = conn->raw ? sqlite3_errmsg(conn->raw) : "sqlite error";
    set_conn_err(conn, mapped, ext_rc, msg);
    return mapped;
}

static uint64_t effective_deadline_ns(const v1_conn_t *conn, uint64_t op_deadline_ns) {
    uint64_t d = op_deadline_ns != 0ULL ? op_deadline_ns : conn->conn_deadline_ns;
    if (d == 0ULL) {
        return 0ULL;
    }
    return d;
}

static void arm_op_deadline(v1_conn_t *conn, uint64_t op_deadline_ns) {
    conn->op_deadline_ns = effective_deadline_ns(conn, op_deadline_ns);
    conn->op_hit_deadline = false;
    uint64_t now = slime_store_v1_monotonic_now_ns();
    if (conn->busy_timeout_ms > 0u) {
        uint64_t delta = (uint64_t)conn->busy_timeout_ms * 1000000ULL;
        conn->op_timeout_end_ns = (UINT64_MAX - now < delta) ? UINT64_MAX : now + delta;
    } else {
        conn->op_timeout_end_ns = now;
    }
}

static int check_cancel_or_deadline(v1_conn_t *conn) {
    if (atomic_load(&conn->cancelled)) {
        set_conn_err(conn, SLIME_DB_ERR_CANCELLED, SQLITE_INTERRUPT, "operation cancelled");
        return SLIME_DB_ERR_CANCELLED;
    }
    if (conn->op_deadline_ns != 0ULL && slime_store_v1_monotonic_now_ns() >= conn->op_deadline_ns) {
        conn->op_hit_deadline = true;
        set_conn_err(conn, SLIME_DB_ERR_TIMED_OUT, SQLITE_BUSY, "monotonic deadline exceeded");
        return SLIME_DB_ERR_TIMED_OUT;
    }
    return SLIME_DB_OK;
}

static int slime_busy_cb(void *ctx, int count) {
    v1_conn_t *conn = (v1_conn_t *)ctx;
    if (!conn || atomic_load(&conn->cancelled)) {
        return 0;
    }
    uint64_t now = slime_store_v1_monotonic_now_ns();
    uint64_t limit = conn->op_timeout_end_ns;
    if (conn->op_deadline_ns != 0ULL && conn->op_deadline_ns < limit) {
        limit = conn->op_deadline_ns;
    }
    if (now >= limit) {
        conn->op_hit_deadline = true;
        return 0;
    }
    uint64_t remaining = limit - now;
    uint64_t backoff_ns = count < 4 ? 500000ULL : (count < 16 ? 2000000ULL : 8000000ULL);
    if (backoff_ns > remaining) backoff_ns = remaining;
    sleep_ns(backoff_ns);
    return 1;
}

static int slime_progress_cb(void *ctx) {
    v1_conn_t *conn = (v1_conn_t *)ctx;
    if (!conn) return 0;
    if (atomic_load(&conn->cancelled)) return 1;
    if (conn->op_deadline_ns != 0ULL && slime_store_v1_monotonic_now_ns() >= conn->op_deadline_ns) {
        conn->op_hit_deadline = true;
        return 1;
    }
    return 0;
}

static bool valid_utf8(const uint8_t *s, size_t len) {
    size_t i = 0u;
    while (i < len) {
        uint8_t b0 = s[i];
        if (b0 < 0x80u) {
            i += 1u;
        } else if ((b0 & 0xe0u) == 0xc0u) {
            if (i + 1u >= len || b0 < 0xc2u || (s[i + 1u] & 0xc0u) != 0x80u) return false;
            i += 2u;
        } else if ((b0 & 0xf0u) == 0xe0u) {
            if (i + 2u >= len) return false;
            uint8_t b1 = s[i + 1u], b2 = s[i + 2u];
            if ((b1 & 0xc0u) != 0x80u || (b2 & 0xc0u) != 0x80u) return false;
            if (b0 == 0xe0u && b1 < 0xa0u) return false;
            if (b0 == 0xedu && b1 >= 0xa0u) return false; /* surrogate */
            i += 3u;
        } else if ((b0 & 0xf8u) == 0xf0u) {
            if (i + 3u >= len) return false;
            uint8_t b1 = s[i + 1u], b2 = s[i + 2u], b3 = s[i + 3u];
            if ((b1 & 0xc0u) != 0x80u || (b2 & 0xc0u) != 0x80u || (b3 & 0xc0u) != 0x80u) return false;
            if (b0 == 0xf0u && b1 < 0x90u) return false;
            if (b0 == 0xf4u && b1 >= 0x90u) return false;
            if (b0 > 0xf4u) return false;
            i += 4u;
        } else {
            return false;
        }
    }
    return true;
}

static bool ascii_eq_ci(const char *a, const char *b) {
    if (!a || !b) return false;
    while (*a && *b) {
        unsigned char ca = (unsigned char)*a++;
        unsigned char cb = (unsigned char)*b++;
        if (ca >= 'A' && ca <= 'Z') ca = (unsigned char)(ca + ('a' - 'A'));
        if (cb >= 'A' && cb <= 'Z') cb = (unsigned char)(cb + ('a' - 'A'));
        if (ca != cb) return false;
    }
    return *a == '\0' && *b == '\0';
}

static bool sql_tail_is_empty(const char *tail) {
    if (!tail) return true;
    const unsigned char *p = (const unsigned char *)tail;
    while (*p) {
        if (*p == ' ' || *p == '\t' || *p == '\r' || *p == '\n' || *p == ';') {
            p++;
        } else if (p[0] == '-' && p[1] == '-') {
            p += 2;
            while (*p && *p != '\n') p++;
        } else if (p[0] == '/' && p[1] == '*') {
            p += 2;
            while (*p && !(p[0] == '*' && p[1] == '/')) p++;
            if (*p) p += 2;
        } else {
            return false;
        }
    }
    return true;
}
