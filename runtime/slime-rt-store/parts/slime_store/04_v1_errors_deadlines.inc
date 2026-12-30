
/* ============================================================================
 * Error mapping, UTF-8 validation, deadlines, and recorder/fault helpers
 * ============================================================================ */

static void copy_cstr_trunc(char *dst, size_t cap, const char *src) {
    if (!dst || cap == 0u) return;
    if (!src || src[0] == '\0') { dst[0] = '\0'; return; }
    size_t n = strlen(src);
    if (n >= cap) n = cap - 1u;
    memcpy(dst, src, n);
    dst[n] = '\0';
}

static void set_conn_err(v1_conn_t *conn, int db_err, int sqlite_ext_err, const char *msg) {
    if (!conn) return;
    conn->last_db_err = db_err;
    conn->last_sqlite_ext_err = sqlite_ext_err;
    copy_cstr_trunc(conn->last_err_msg, SLIME_LAST_ERR_CAP, msg);
}

static void clear_conn_err(v1_conn_t *conn) {
    set_conn_err(conn, SLIME_DB_OK, SQLITE_OK, NULL);
}

static int oom_err(v1_conn_t *conn) {
    set_conn_err(conn, SLIME_DB_ERR_OTHER, SQLITE_NOMEM, "out of memory");
    return SLIME_DB_ERR_OTHER;
}

static int conn_lock(slime_store_handle_t conn_h, v1_conn_t **out_conn) {
    void *p = NULL;
    int rc = handle_acquire(conn_h, HK_CONN, &p);
    if (rc != SLIME_DB_OK) return rc;
    *out_conn = (v1_conn_t *)p;
    pthread_mutex_lock(&(*out_conn)->mu);
    return SLIME_DB_OK;
}

static void conn_unlock(slime_store_handle_t conn_h, v1_conn_t *conn) {
    pthread_mutex_unlock(&conn->mu);
    handle_release(conn_h);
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

static void arm_op_deadline(v1_conn_t *conn, uint64_t op_deadline_ns) {
    conn->op_deadline_ns = op_deadline_ns != 0ULL ? op_deadline_ns : conn->conn_deadline_ns;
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
    for (size_t i = 0u; i < len;) {
        uint8_t b0 = s[i];
        if (b0 < 0x80u) { i += 1u; continue; }
        size_t need = 0u;
        uint8_t lo = 0x80u, hi = 0xbfu;
        if (b0 >= 0xc2u && b0 <= 0xdfu) need = 2u;
        else if (b0 >= 0xe0u && b0 <= 0xefu) {
            need = 3u;
            if (b0 == 0xe0u) lo = 0xa0u;
            else if (b0 == 0xedu) hi = 0x9fu; /* reject UTF-16 surrogates */
        } else if (b0 >= 0xf0u && b0 <= 0xf4u) {
            need = 4u;
            if (b0 == 0xf0u) lo = 0x90u;
            else if (b0 == 0xf4u) hi = 0x8fu;
        } else {
            return false;
        }
        if (len - i < need || s[i + 1u] < lo || s[i + 1u] > hi) return false;
        for (size_t k = 2u; k < need; ++k) {
            if ((s[i + k] & 0xc0u) != 0x80u) return false;
        }
        i += need;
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
