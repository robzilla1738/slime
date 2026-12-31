
/* Reserve for the previous successful snapshot size up front, up to 16 KiB.
 * Keep no snapshot bytes. If the hint cannot be satisfied, incremental
 * growth still gets a chance. A size hint must never trigger truncation. */
enum { RECORD_HINT_MAX = 16 * 1024 };
static void reserve_snapshot(v1_conn_t *conn, byte_buf_t *empty, size_t hint) {
    /* Borrow exactly once, after validating the schema. The connection
     * mutex covers serialization and the synchronous recorder callback.
     * buf_reserve checks the current limit before using spare capacity. */
    empty->data = conn->queries.scratch.data;
    empty->cap = conn->queries.scratch.cap;
    conn->queries.scratch = (byte_buf_t){0};
    if (empty->limit && empty->cap > empty->limit) {
        free(empty->data);
        empty->data = NULL;
        empty->cap = 0;
    }
    if (hint > RECORD_HINT_MAX) hint = RECORD_HINT_MAX;
    if (empty->limit && hint > empty->limit) hint = empty->limit;
    if (hint > 128u) (void)buf_reserve(empty, hint);
}

static void release_snapshot(v1_conn_t *conn, byte_buf_t *buf) {
    /* Never pin a large snapshot or reuse partially serialized data.
     * A later small observation can start again at the normal minimum. */
    if (buf->data && buf->cap <= RECORD_HINT_MAX && !buf->truncated) {
        memset(buf->data, 0, buf->len);
        if (conn->queries.scratch.data && conn->queries.scratch.data != buf->data) {
            free(conn->queries.scratch.data);
        }
        conn->queries.scratch = (byte_buf_t){.data = buf->data, .cap = buf->cap};
    } else {
        free(buf->data);
    }
    *buf = (byte_buf_t){0};
}

/* Only real, ordinary rowid tables are eligible. Hidden/generated columns,
 * shadowed rowids and WITHOUT ROWID schemas keep the original full scan. */
static bool supports_row_changes(v1_conn_t *conn, const char *name) {
    sqlite3 *db = conn->raw;
    sqlite3_stmt *stmt = NULL;
    bool ok = sqlite3_prepare_v2(db,
        "SELECT x.name,x.hidden,x.type,x.pk FROM pragma_table_list t,pragma_table_xinfo(?1,'main') x "
        "WHERE t.schema='main' AND t.name=?1 AND t.type='table' AND t.wr=0",
        -1, &stmt, NULL) == SQLITE_OK &&
        sqlite3_bind_text(stmt, 1, name, -1, SQLITE_STATIC) == SQLITE_OK;
    int step = SQLITE_ERROR;
    bool found = false;
    while (ok && (step = sqlite3_step(stmt)) == SQLITE_ROW) {
        const char *column = (const char *)sqlite3_column_text(stmt, 0);
        const char *type = (const char *)sqlite3_column_text(stmt, 2);
        found = true;
        ok = column && type && !sqlite3_column_int(stmt, 1) && !ascii_eq_ci(column, "rowid") &&
             !(sqlite3_column_int(stmt, 3) && ascii_eq_ci(type, "blob")) &&
             (!conn->public_column || conn->public_column(column));
    }
    ok = ok && found && step == SQLITE_DONE;
    sqlite3_finalize(stmt);
    return ok;
}

static void begin_delta(v1_conn_t *conn, v1_tx_t *tx) {
    record_queries_t *q = &conn->queries;
    uint64_t version = 0;
    /* BEGIN IMMEDIATE already holds the writer lock. data_version changes
     * for commits on other connections, never for our own commits. */
    int rc = query_u64_pragma(conn, "PRAGMA data_version;", &version);
    bool external = q->observed && version != q->data_version;
    bool ddl = q->observed && tx->schema_version != q->schema_version;
    if (external || ddl || rc != SLIME_DB_OK || q->stale) {
        clear_record_scans(q);
        if (external || ddl || rc != SLIME_DB_OK) {
            emit_gap(conn, SLIME_DB_OP_BEGIN_TX, tx->self_h, 0, rc, conn->last_sqlite_ext_err,
                     tx->schema_version, 0,
                     rc != SLIME_DB_OK ? "data_version_unavailable" :
                     external ? "external_database_change" : "schema_changed");
            clear_conn_err(conn);
        }
    }
    q->observed = rc == SLIME_DB_OK;
    q->stale = !q->observed;
    q->data_version = version;
    q->schema_version = tx->schema_version;
    for (size_t i = 0; i < RECORD_SCAN_SLOTS; ++i) {
        q->scans[i].changes.len = 0;
        q->scans[i].changes.truncated = false;
        q->scans[i].entries = 0;
    }
}

static record_scan_t *find_scan_idx(record_queries_t *q, const char *table, size_t *out_idx) {
    for (size_t i = 0; i < RECORD_SCAN_SLOTS; ++i) {
        if (q->scans[i].table && !strcmp(q->scans[i].table, table)) {
            if (out_idx) *out_idx = i;
            return &q->scans[i];
        }
    }
    return NULL;
}

static bool tx_captured_table(const v1_tx_t *tx, const char *table, size_t scan_idx, bool has_scan) {
    return (has_scan && (tx->captured_mask & (uint8_t)(1u << scan_idx))) ||
           str_list_contains(&tx->captured_tables, table);
}

static bool buf_push_num_cell(byte_buf_t *buf, uint8_t tag, uint64_t bits) {
    if (!buf_reserve(buf, 9u)) return false;
    uint8_t *cell = buf->data + buf->len;
    cell[0] = tag;
    write_le(cell + 1, bits, 8);
    buf->len += 9u;
    return true;
}

static bool buf_push_bytes_cell(byte_buf_t *buf, sqlite3 *db, bool text, const void *p, int len) {
    if (len < 0 || (!p && (len || text || sqlite3_errcode(db) == SQLITE_NOMEM)) ||
        !buf_reserve(buf, 5u + (size_t)len)) return false;
    uint8_t *cell = buf->data + buf->len;
    cell[0] = text ? SLIME_DB_VAL_TEXT : SLIME_DB_VAL_BLOB;
    write_le(cell + 1, (uint32_t)len, 4);
    if (len) memcpy(cell + 5, p, (size_t)len);
    buf->len += 5u + (size_t)len;
    return true;
}

static bool buf_push_col_cell(byte_buf_t *buf, sqlite3 *db, sqlite3_stmt *ds, int col) {
    int type = sqlite3_column_type(ds, col);
    if (type == SQLITE_NULL) return buf_push_u8(buf, SLIME_DB_VAL_NULL);
    if (type == SQLITE_INTEGER) return buf_push_num_cell(buf, SLIME_DB_VAL_I64, (uint64_t)sqlite3_column_int64(ds, col));
    if (type == SQLITE_FLOAT) {
        double d = sqlite3_column_double(ds, col);
        uint64_t bits;
        memcpy(&bits, &d, sizeof(bits));
        return buf_push_num_cell(buf, SLIME_DB_VAL_F64, bits);
    }
    bool text = type == SQLITE_TEXT;
    const void *p = text ? (const void *)sqlite3_column_text(ds, col) : sqlite3_column_blob(ds, col);
    return buf_push_bytes_cell(buf, db, text, p, sqlite3_column_bytes(ds, col));
}

#ifdef SLIME_PREUPDATE
/* Only pass protected sqlite3_value* values (e.g. sqlite3_preupdate_old/new). */
static bool buf_push_sqlite_value(byte_buf_t *buf, sqlite3 *db, sqlite3_value *v) {
    if (!v) return false;
    int type = sqlite3_value_type(v);
    if (type == SQLITE_NULL) return buf_push_u8(buf, SLIME_DB_VAL_NULL);
    if (type == SQLITE_INTEGER) return buf_push_num_cell(buf, SLIME_DB_VAL_I64, (uint64_t)sqlite3_value_int64(v));
    if (type == SQLITE_FLOAT) {
        double d = sqlite3_value_double(v);
        uint64_t bits;
        memcpy(&bits, &d, sizeof(bits));
        return buf_push_num_cell(buf, SLIME_DB_VAL_F64, bits);
    }
    bool text = type == SQLITE_TEXT;
    const void *p = text ? (const void *)sqlite3_value_text(v) : sqlite3_value_blob(v);
    return buf_push_bytes_cell(buf, db, text, p, sqlite3_value_bytes(v));
}

static bool record_row(sqlite3 *db, record_scan_t *scan, sqlite3_int64 id, bool old) {
    byte_buf_t *buf = &scan->changes;
    int n = sqlite3_preupdate_count(db);
    if (n != sqlite3_column_count(scan->stmt) - 1 || scan->entries == UINT32_MAX ||
        !buf_reserve(buf, 9u)) return false;
    buf->data[buf->len++] = old ? 1 : 2;
    write_le(buf->data + buf->len, (uint64_t)id, 8);
    buf->len += 8u;
    for (int i = 0; i < n; ++i) {
        sqlite3_value *v = NULL;
        int rc = old ? sqlite3_preupdate_old(db, i, &v) : sqlite3_preupdate_new(db, i, &v);
        if (rc != SQLITE_OK || !buf_push_sqlite_value(buf, db, v)) return false;
    }
    ++scan->entries;
    return true;
}

static void record_change(void *ctx, sqlite3 *db, int op, const char *schema,
                          const char *table, sqlite3_int64 before, sqlite3_int64 after) {
    v1_conn_t *conn = ctx;
    if (conn->record_full() || strcmp(schema, "main") || !strncmp(table, "sqlite_", 7)) return;
    v1_tx_t *tx = conn->active_tx;
    record_queries_t *q = &conn->queries;
    if (!tx) { q->stale = true; return; }
    if (tx->reconcile || q->stale) return;
    size_t scan_idx = 0;
    record_scan_t *scan = find_scan_idx(q, table, &scan_idx);
    if (!tx_captured_table(tx, table, scan_idx, scan != NULL)) {
        tx->untracked_write = true;
        q->stale = true;
        return;
    }
    if (!scan || !scan->baseline) return;
    size_t prev = scan->changes.len;
    if (conn->max_prestate_bytes) {
        if (tx->change_bytes >= conn->max_prestate_bytes) { tx->reconcile = true; return; }
        scan->changes.limit = conn->max_prestate_bytes - tx->change_bytes + prev;
    }
    /* Updates are consecutive remove/put operations, including rowid changes.
     * SQLite may discard statement-local effects later. In that case the
     * commit path reconciles against the database instead of using this log. */
    if ((op != SQLITE_INSERT && !record_row(db, scan, before, true)) ||
        (op != SQLITE_DELETE && !record_row(db, scan, after, false))) tx->reconcile = true;
    tx->change_bytes += scan->changes.len - prev;
}
#endif

static int record_scan(v1_conn_t *conn, const char *table, record_scan_t **out) {
    record_queries_t *q = &conn->queries;
    *out = find_scan_idx(q, table, NULL);
    if (*out) return SQLITE_OK;
    bool rowids = q->delta_enabled && !q->stale && supports_row_changes(conn, table);
    char *sql = sqlite3_mprintf(rowids ? "SELECT rowid,* FROM main.\"%w\" ORDER BY rowid;"
                                      : "SELECT * FROM main.\"%w\";", table);
    if (!sql) return SQLITE_NOMEM;
    sqlite3_stmt *stmt = NULL;
    int rc = sqlite3_prepare_v2(conn->raw, sql, -1, &stmt, NULL);
    sqlite3_free(sql);
    if (rc != SQLITE_OK) return rc;
    char *key = sqlite3_mprintf("%s", table);
    if (!key) {
        sqlite3_finalize(stmt);
        return SQLITE_NOMEM;
    }
    record_scan_t *slot = &q->scans[q->next];
    size_t evicted_idx = q->next;
    q->next = (q->next + 1) % RECORD_SCAN_SLOTS;
    if (conn->active_tx && (conn->active_tx->captured_mask & (uint8_t)(1u << evicted_idx))) {
        if (q->scans[evicted_idx].table &&
            !str_list_add_unique(&conn->active_tx->captured_tables, q->scans[evicted_idx].table)) {
            conn->active_tx->prestate_incomplete = true;
        }
        conn->active_tx->captured_mask &= (uint8_t)~(1u << evicted_idx);
    }
    release_scan(slot);
    *slot = (record_scan_t){.table = key, .stmt = stmt, .rowids = rowids};
    *out = slot;
    return SQLITE_OK;
}

static int serialize_table_slmp(
    v1_conn_t *conn, const char *table, record_scan_t *scan, const char *ddl, size_t ddl_len,
    uint64_t schema_ver, uint64_t user_ver, byte_buf_t *out_buf, uint32_t *out_rows) {
    *out_rows = 0u;
    int prc;
    if (!scan && (prc = record_scan(conn, table, &scan)) != SQLITE_OK) return prc;
    sqlite3_stmt *ds = scan->stmt;
    bool prestate = out_buf->len == 0;
    bool delta = scan->rowids && !conn->queries.stale && !conn->active_tx->reconcile &&
                 schema_ver == conn->queries.schema_version && (prestate || scan->baseline);
    bool scan_rows = !delta || (prestate && !scan->baseline);
    if (!delta) scan->baseline = false;
    /* sqlite3_prepare_v2 statements recompile on the first step after a
     * schema change. Only then are column count and names current, even
     * when a replacement table is empty. */
    int step_rc = scan_rows ? sqlite3_step(ds) : SQLITE_DONE;
    if (step_rc != SQLITE_ROW && step_rc != SQLITE_DONE) {
        sqlite3_reset(ds);
        return step_rc;
    }

    int offset = scan->rowids ? 1 : 0;
    uint32_t col_count = (uint32_t)(sqlite3_column_count(ds) - offset);
    size_t tlen = strlen(table);
    if (tlen > UINT16_MAX || ddl_len > UINT32_MAX) {
        sqlite3_reset(ds);
        return SQLITE_TOOBIG;
    }
    /* Borrow scratch before the ref_tpl fast path so repeated SLMP v2 ref
     * prestates reuse conn->queries.scratch instead of allocating and leaking. */
    if (prestate) reserve_snapshot(conn, out_buf, scan->prestate_hint);
    size_t hdr_start = out_buf->len;
    if (delta && prestate && !scan_rows && scan->ref_tpl.len > 0u &&
        scan->ref_schema_ver == schema_ver && scan->ref_ddl_len == ddl_len) {
        if (!buf_push(out_buf, scan->ref_tpl.data, scan->ref_tpl.len)) {
            return out_buf->truncated ? SQLITE_TOOBIG : SQLITE_NOMEM;
        }
        write_le(out_buf->data + hdr_start + 17u, schema_ver, 8);
        write_le(out_buf->data + hdr_start + 25u, user_ver, 8);
        scan->prestate_hint = out_buf->len;
        scan->baseline = true;
        *out_rows = 0u;
        return SQLITE_OK;
    }
    bool ok = buf_push(out_buf, "SLMP", 4u) && buf_push_le(out_buf, delta ? 2u : 1u, 4);
    if (delta) {
        ok = ok && buf_push_le(out_buf, conn->self_h, 8) &&
             buf_push_u8(out_buf, !prestate ? 2u : scan_rows ? 0u : 1u);
    }
    ok = ok && buf_push_le(out_buf, schema_ver, 8) && buf_push_le(out_buf, user_ver, 8) &&
         buf_push_le(out_buf, tlen, 2) && buf_push(out_buf, table, tlen) &&
         buf_push_le(out_buf, ddl_len, 4);
    if (ddl_len > 0u) ok = ok && buf_push(out_buf, ddl, ddl_len);
    size_t row_count_pos = 0u;
    bool used_cached_cols = delta && !scan_rows && scan->cols_tpl.len >= 8u &&
                            scan->cols_schema_ver == schema_ver;
    if (used_cached_cols) {
        row_count_pos = out_buf->len + 4u;
        ok = ok && buf_push(out_buf, scan->cols_tpl.data, scan->cols_tpl.len);
    } else {
        size_t cols_start = out_buf->len;
        ok = ok && buf_push_le(out_buf, col_count, 4);
        row_count_pos = out_buf->len;
        ok = ok && buf_push_le(out_buf, 0u, 4);
        for (uint32_t c = 0u; ok && c < col_count; ++c) {
            const char *cn = sqlite3_column_name(ds, (int)c + offset);
            size_t cnlen = cn ? strlen(cn) : 0u;
            if (!cn || cnlen > UINT16_MAX) {
                sqlite3_reset(ds);
                return cn ? SQLITE_TOOBIG : SQLITE_NOMEM;
            }
            ok = buf_push_le(out_buf, cnlen, 2) && buf_push(out_buf, cn, cnlen);
        }
        if (ok && delta) {
            buf_replace(&scan->cols_tpl, out_buf->data + cols_start, out_buf->len - cols_start);
            if (scan->cols_tpl.len > 0u) scan->cols_schema_ver = schema_ver;
        }
    }
    if (ok && delta && prestate && !scan_rows &&
        (scan->ref_tpl.len == 0u || scan->ref_schema_ver != schema_ver || scan->ref_ddl_len != ddl_len)) {
        buf_replace(&scan->ref_tpl, out_buf->data + hdr_start, out_buf->len - hdr_start);
        if (scan->ref_tpl.len > 0u) {
            scan->ref_ddl_len = ddl_len;
            scan->ref_schema_ver = schema_ver;
        }
    }

    uint32_t row_count = 0u;
    if (delta && !prestate) {
        row_count = scan->entries;
        ok = ok && buf_push(out_buf, scan->changes.data, scan->changes.len);
    }
    while (ok && step_rc == SQLITE_ROW) {
        if (delta)
            ok = buf_push_u8(out_buf, 0) && buf_push_le(out_buf, (uint64_t)sqlite3_column_int64(ds, 0), 8);
        for (uint32_t c = 0u; ok && c < col_count; ++c) {
            ok = buf_push_col_cell(out_buf, conn->raw, ds, (int)c + offset);
        }
        if (ok) {
            if (row_count == UINT32_MAX) { sqlite3_reset(ds); return SQLITE_TOOBIG; }
            row_count += 1u;
            step_rc = sqlite3_step(ds);
        }
    }
    sqlite3_reset(ds);
    if (!ok) return out_buf->truncated ? SQLITE_TOOBIG : SQLITE_NOMEM;
    if (step_rc != SQLITE_DONE) return step_rc;
    write_le(out_buf->data + row_count_pos, row_count, 4);
    if (prestate) {
        scan->prestate_hint = out_buf->len;
        scan->baseline = delta;
    }
    *out_rows = row_count;
    return SQLITE_OK;
}

static bool version_deny_armed(const v1_conn_t *conn) {
#ifdef SLIME_STORE_FAULT_INJECT
    return conn->deny_version_once != NULL;
#else
    (void)conn;
    return false;
#endif
}

static int read_tx_versions(v1_conn_t *conn, v1_tx_t *tx, uint64_t *out_sv, uint64_t *out_uv) {
    bool deny_armed = version_deny_armed(conn);
    if (!deny_armed && tx->versions_valid && !tx->reconcile && !conn->queries.stale) {
        *out_sv = tx->schema_version;
        *out_uv = tx->user_version;
        return SLIME_DB_OK;
    }
    int err = query_u64_pragma(conn, "PRAGMA schema_version;", out_sv);
    if (err == SLIME_DB_OK) err = query_u64_pragma(conn, "PRAGMA user_version;", out_uv);
    if (err == SLIME_DB_OK && !deny_armed && !tx->reconcile && !conn->queries.stale &&
        *out_sv == tx->schema_version) {
        tx->user_version = *out_uv;
        tx->versions_valid = true;
        conn->queries.user_version = *out_uv;
        conn->queries.user_observed = true;
    }
    return err;
}

static void capture_table_prestate(v1_conn_t *conn, v1_tx_t *tx, const char *table, bool is_ddl) {
    if (!conn->recorder_cb) return;
    size_t scan_idx = 0;
    record_scan_t *cached = find_scan_idx(&conn->queries, table, &scan_idx);
    if (tx_captured_table(tx, table, scan_idx, cached != NULL)) return;

    if (conn->record_full && conn->record_full()) {
        /* Preserve one dropped prestate event per touched table, without
         * running any SQL or copying any cell data. */
        bool added = cached
            ? ((tx->captured_mask |= (uint8_t)(1u << scan_idx)), true)
            : str_list_add_unique(&tx->captured_tables, table);
        if (added) {
            emit_event(conn, SLIME_STORE_EV_TX_PRESTATE, SLIME_DB_OP_EXEC, tx->self_h, 0,
                       SLIME_DB_OK, SQLITE_OK, 0, false, 0, 0, 0, table, NULL, 0);
        }
        return;
    }
    conn->in_prestate = true;
    uint64_t schema_ver = 0ULL, user_ver = 0ULL;
    int err = read_tx_versions(conn, tx, &schema_ver, &user_ver);

    /* Reuse cached DDL when schema_version is unchanged on this connection.
     * Keep fresh sqlite_master lookup after DDL, staleness, or cache miss. */
    sqlite3_stmt *ms = NULL;
    const char *ddl = NULL;
    size_t ddl_len = 0;
    int rc = SQLITE_OK;
    byte_buf_t buf = {0};
    int gap_err = SLIME_DB_OK, gap_ext = SQLITE_OK;
    uint64_t gap_sv = tx->schema_version, gap_uv = 0ULL;
    const char *gap_reason = NULL;
    bool clear_err = false;
    bool using_cached_ddl = cached && cached->ddl && !is_ddl && !tx->reconcile &&
                            !conn->queries.stale && err == SLIME_DB_OK &&
                            cached->ddl_schema_version == schema_ver;
    if (using_cached_ddl) {
        ddl = cached->ddl;
        ddl_len = cached->ddl_len;
    } else {
        sqlite3_stmt **slot = &conn->queries.ddl;
        if (!*slot) {
            rc = sqlite3_prepare_v2(conn->raw,
                "SELECT sql FROM main.sqlite_master WHERE type='table' AND name=?1;", -1, slot, NULL);
        }
        ms = *slot;
        if (rc == SQLITE_OK) rc = sqlite3_bind_text(ms, 1, table, -1, SQLITE_STATIC);
        if (rc == SQLITE_OK) rc = sqlite3_step(ms);
        if (rc == SQLITE_ROW) {
            ddl = (const char *)sqlite3_column_text(ms, 0);
            if (!ddl) rc = SQLITE_NOMEM;
            else ddl_len = (size_t)sqlite3_column_bytes(ms, 0);
        }
    }
    bool skip = !using_cached_ddl && is_ddl && rc == SQLITE_DONE;
    if ((using_cached_ddl || rc == SQLITE_ROW || rc == SQLITE_DONE) && !skip) {
        if (cached) {
            tx->captured_mask |= (uint8_t)(1u << scan_idx);
            rc = SQLITE_OK;
        } else {
            rc = str_list_add_unique(&tx->captured_tables, table) ? SQLITE_OK : SQLITE_NOMEM;
        }
    }
    if (rc != SQLITE_OK) {
        if (skip) goto out;
        gap_err = SLIME_DB_ERR_OTHER;
        gap_ext = rc;
        gap_reason = rc == SQLITE_NOMEM ? "prestate_oom" : "prestate_schema";
        goto gap;
    }
    if (err != SLIME_DB_OK) {
        /* Zero is a valid version. Never serialize it for a failed read. */
        gap_err = err;
        gap_ext = conn->last_sqlite_ext_err;
        gap_sv = schema_ver;
        gap_uv = user_ver;
        gap_reason = "prestate_version_unavailable";
        clear_err = true;
        goto gap;
    }

    if (conn->max_prestate_bytes > 0u) {
        buf.limit = (tx->prestate_bytes_used >= conn->max_prestate_bytes)
            ? 1u : (conn->max_prestate_bytes - tx->prestate_bytes_used);
    }
    uint32_t row_count = 0u;
    int ser_rc = serialize_table_slmp(
        conn, table, cached, ddl, ddl_len, schema_ver, user_ver, &buf, &row_count);
    /* Populate cached DDL on the scan slot after first successful read. */
    if (ser_rc == SQLITE_OK && !using_cached_ddl && ddl && !conn->queries.stale && !tx->reconcile) {
        size_t sidx = 0;
        record_scan_t *scan = find_scan_idx(&conn->queries, table, &sidx);
        if (scan) {
            tx->captured_mask |= (uint8_t)(1u << sidx);
            char *copy = (char *)slime_store_malloc(ddl_len + 1u);
            if (copy) {
                memcpy(copy, ddl, ddl_len);
                copy[ddl_len] = '\0';
                free(scan->ddl);
                scan->ddl = copy;
                scan->ddl_len = ddl_len;
                scan->ddl_schema_version = schema_ver;
            }
        }
    }
    if (ser_rc != SQLITE_OK) {
        gap_err = buf.truncated ? SLIME_DB_ERR_RANGE : SLIME_DB_ERR_IO;
        gap_ext = ser_rc;
        gap_sv = schema_ver;
        gap_uv = user_ver;
        gap_reason = buf.truncated ? "prestate_byte_limit_exceeded" : table;
        goto gap;
    }
    if (ms) { sqlite3_reset(ms); sqlite3_clear_bindings(ms); }
    conn->in_prestate = false;
    conn->queries.has_history = true;
    tx->prestate_bytes_used += buf.len;
    emit_event(conn, SLIME_STORE_EV_TX_PRESTATE, SLIME_DB_OP_EXEC, tx->self_h, 0ULL,
               SLIME_DB_OK, SQLITE_OK, 0u, false, schema_ver, user_ver, row_count,
               table, buf.data, buf.len);
    release_snapshot(conn, &buf);
    return;

gap:
    if (ms) { sqlite3_reset(ms); sqlite3_clear_bindings(ms); ms = NULL; }
    conn->in_prestate = false;
    free(buf.data);
    tx->prestate_incomplete = true;
    emit_gap(conn, 0u, tx->self_h, 0ULL, gap_err, gap_ext, gap_sv, gap_uv, gap_reason);
    if (clear_err) clear_conn_err(conn);
out:
    if (ms) { sqlite3_reset(ms); sqlite3_clear_bindings(ms); }
    conn->in_prestate = false;
}

/* Serialize directly into the bounded SLMB so the header and every table
 * length prefix consume the same budget as the nested SLMP records. */
static int write_commit_batch(v1_conn_t *conn, const v1_tx_t *tx, byte_buf_t *batch,
                              uint64_t schema_ver, uint64_t user_ver) {
    if (!buf_push(batch, "SLMB", 4u) || !buf_push_le(batch, 0u, 4)) {
        return batch->truncated ? SQLITE_TOOBIG : SQLITE_NOMEM;
    }
    /* Snapshot unique table names (zero heap alloc for common <=8-table tx). */
    const char *stk[RECORD_SCAN_SLOTS];
    char bufs[RECORD_SCAN_SLOTS][64];
    size_t ns = 0;
    str_list_t names = {0};
    for (size_t i = 0; i < RECORD_SCAN_SLOTS + tx->captured_tables.count; ++i) {
        bool scan = i < RECORD_SCAN_SLOTS;
        const char *t = scan
            ? ((tx->captured_mask & (uint8_t)(1u << i)) ? conn->queries.scans[i].table : NULL)
            : tx->captured_tables.items[i - RECORD_SCAN_SLOTS];
        if (!t) continue;
        bool dup = str_list_contains(&names, t);
        for (size_t j = 0; !dup && j < ns; ++j) dup = ascii_eq_ci(stk[j], t);
        if (dup) continue;
        size_t tl = strlen(t);
        if (ns < RECORD_SCAN_SLOTS && (!scan || tl < 64u)) {
            stk[ns] = scan ? (memcpy(bufs[ns], t, tl + 1u), bufs[ns]) : t;
            ns++;
        } else if (!str_list_add_unique(&names, t)) {
            str_list_free(&names);
            return SQLITE_NOMEM;
        }
    }
    int rc = SQLITE_OK;
    for (size_t i = 0; i < ns + names.count; ++i) {
        const char *t = i < ns ? stk[i] : names.items[i - ns];
        size_t pos = batch->len;
        if (!buf_push_le(batch, 0, 4)) { rc = batch->truncated ? SQLITE_TOOBIG : SQLITE_NOMEM; break; }
        uint32_t rows;
        rc = serialize_table_slmp(conn, t, NULL, NULL, 0, schema_ver, user_ver, batch, &rows);
        if (rc != SQLITE_OK) break;
        size_t len = batch->len - pos - 4;
        if (len > UINT32_MAX) { rc = SQLITE_TOOBIG; break; }
        write_le(batch->data + pos, len, 4);
    }
    size_t emitted = ns + names.count;
    str_list_free(&names);
    if (rc == SQLITE_OK) write_le(batch->data + 4u, emitted, 4);
    return rc;
}

static void capture_tx_commit_snapshot(v1_conn_t *conn, v1_tx_t *tx, byte_buf_t *batch) {
    if (!conn->recorder_cb) return;
    if (tx->untracked_write)
        emit_gap(conn, SLIME_DB_OP_COMMIT, tx->self_h, 0, SLIME_DB_OK, SQLITE_OK,
                 tx->schema_version, 0, "untracked_table_write");
    if (conn->record_full && conn->record_full()) return;
    if (!tx->captured_tables.count && !tx->captured_mask) {
        /* CREATE TABLE by itself has no prestate. Observe its new cookie
         * before COMMIT, just as for a bootstrap transaction with seeds. */
        if (tx->reconcile || tx->saw_pragma_write) {
            int rc = query_u64_pragma(conn, "PRAGMA schema_version;", &tx->intent_schema);
            if (rc == SLIME_DB_OK) rc = query_u64_pragma(conn, "PRAGMA user_version;", &tx->user_version);
            if (rc != SLIME_DB_OK) {
                emit_gap(conn, SLIME_DB_OP_COMMIT, tx->self_h, 0, rc, conn->last_sqlite_ext_err,
                         tx->schema_version, 0, "commit_snapshot_version_unavailable");
                clear_conn_err(conn);
            }
        }
        return;
    }
    conn->in_prestate = true;
    batch->limit = conn->max_prestate_bytes;
    uint64_t schema_ver = 0, user_ver = 0;
    int err = read_tx_versions(conn, tx, &schema_ver, &user_ver);
    int rc = conn->last_sqlite_ext_err;
    const char *reason = "commit_snapshot_version_unavailable";
    if (err == SLIME_DB_OK) {
        tx->intent_schema = schema_ver;
        tx->user_version = user_ver;
        reserve_snapshot(conn, batch, conn->queries.commit_hint);
        rc = write_commit_batch(conn, tx, batch, schema_ver, user_ver);
        if (rc == SQLITE_OK) conn->queries.commit_hint = batch->len;
        err = map_sqlite_err(rc, false, false);
        if (batch->truncated) { err = SLIME_DB_ERR_RANGE; reason = "commit_snapshot_byte_limit_exceeded"; }
        else if (rc == SQLITE_NOMEM) reason = "commit_snapshot_oom";
        else if (rc == SQLITE_ERROR) reason = "commit_snapshot_table_unavailable";
        else if (rc == SQLITE_TOOBIG) reason = "commit_snapshot_size_overflow";
        else reason = "commit_snapshot_serialization_failed";
    }
    conn->in_prestate = false;
    if (err == SLIME_DB_OK) return;

    /* An omitted table must never look like a complete commit. Report the
     * evidence gap once, then allow SQLite to decide the actual outcome. */
    free(batch->data);
    *batch = (byte_buf_t){0};
    emit_gap(conn, SLIME_DB_OP_COMMIT, tx->self_h, 0, err, rc, schema_ver, user_ver, reason);
    clear_conn_err(conn);
}

static void capture_stmt_prestate(v1_conn_t *conn, v1_stmt_t *stmt) {
    if (!conn->recorder_cb) return;
    if (stmt->saw_pragma_write) conn->queries.user_observed = false;
    if (!conn->active_tx) return;
    if (stmt->saw_pragma_write) {
        conn->active_tx->versions_valid = false;
        conn->active_tx->saw_pragma_write = true;
    }
    if (stmt->tx_control || stmt->saw_ddl) {
        conn->active_tx->reconcile = true;
        conn->active_tx->versions_valid = false;
    }
    if (stmt->destructive_ddl && conn->queries.delta_enabled)
        emit_gap(conn, SLIME_DB_OP_EXEC, conn->active_tx_h, stmt->self_h,
                 SLIME_DB_OK, SQLITE_OK, conn->active_tx->schema_version, 0, "table_schema_changed");
    if (stmt->tables_incomplete) {
        /* Never deny the application's SQL on a recorder allocation failure.
         * Keep collecting any tables that were identified successfully. */
        conn->active_tx->prestate_incomplete = true;
        emit_gap(conn, 0u, conn->active_tx_h, stmt->self_h,
                 SLIME_DB_OK, SQLITE_OK, conn->active_tx->schema_version, 0ULL, "prestate_tables_unavailable");
    }
    for (size_t i = 0u; i < stmt->touched_tables.count; ++i) {
        capture_table_prestate(conn, conn->active_tx, stmt->touched_tables.items[i], stmt->saw_ddl);
    }
}

int slime_store_v1_set_recorder(
    slime_store_handle_t conn_h,
    slime_store_record_cb_t cb,
    void *ctx,
    size_t max_prestate_bytes
) {
    return slime_store_v1_set_native_recorder(conn_h, cb, ctx, max_prestate_bytes, NULL, NULL);
}

int slime_store_v1_set_native_recorder(
    slime_store_handle_t conn_h,
    slime_store_record_cb_t cb,
    void *ctx,
    size_t max_prestate_bytes,
    bool (*full)(void),
    bool (*public_column)(const char *)
) {
    v1_conn_t *conn = NULL;
    int rc = conn_lock(conn_h, &conn);
    if (rc != SLIME_DB_OK) return rc;
    release_record_queries(conn);
#ifdef SLIME_PREUPDATE
    if (sqlite3_preupdate_hook && sqlite3_preupdate_count && sqlite3_preupdate_old && sqlite3_preupdate_new) {
        conn->queries.delta_enabled = cb && full;
        sqlite3_preupdate_hook(conn->raw, conn->queries.delta_enabled ? record_change : NULL, conn);
    }
#endif
#ifdef SLIME_STORE_FAULT_INJECT
    conn->deny_version_once = NULL;
#endif
    conn->record_full = full;
    conn->public_column = public_column;
    conn->recorder_cb = cb;
    conn->recorder_ctx = ctx;
    conn->max_prestate_bytes = max_prestate_bytes;
    sqlite3_set_authorizer(conn->raw, cb ? slime_authorizer_cb : NULL, cb ? conn : NULL);
    conn_unlock(conn_h, conn);
    return SLIME_DB_OK;
}
#else
#define emit_event(...) ((void)0)
#define emit_gap(...) ((void)0)
#define emit_tx_end(...) ((void)0)
#define capture_stmt_prestate(c, s) ((void)0)
#endif

#ifdef SLIME_STORE_FAULT_INJECT
static bool take_fault(v1_conn_t *conn, uint32_t op_code, slime_store_fault_kind_t *out_fault) {
    if (!conn || conn->fault_kind == SLIME_STORE_FAULT_NONE) return false;
    if (conn->fault_target_op != 0u && conn->fault_target_op != op_code) return false;
    if (conn->fault_countdown > 0u) {
        conn->fault_countdown -= 1u;
        return false;
    }
    *out_fault = conn->fault_kind;
    if (!conn->fault_sticky) {
        conn->fault_kind = SLIME_STORE_FAULT_NONE;
        conn->fault_target_op = 0u;
    }
    return true;
}

static int fault_to_err(slime_store_fault_kind_t f, bool hit_deadline, bool is_commit, int *out_ext, const char **out_msg) {
    int err = SLIME_DB_OK, ext = SQLITE_ERROR;
    const char *msg = "injected fault";
    switch (f) {
        case SLIME_STORE_FAULT_BUSY:
            err = (!is_commit && hit_deadline) ? SLIME_DB_ERR_TIMED_OUT : SLIME_DB_ERR_BUSY;
            ext = SQLITE_BUSY; msg = "injected SQLITE_BUSY"; break;
        case SLIME_STORE_FAULT_FULL:
            err = SLIME_DB_ERR_NO_SPACE; ext = SQLITE_FULL; msg = "injected SQLITE_FULL"; break;
        case SLIME_STORE_FAULT_IOERR:
            err = SLIME_DB_ERR_IO; ext = is_commit ? SQLITE_IOERR_FSYNC : SQLITE_IOERR_WRITE;
            msg = "injected SQLITE_IOERR"; break;
        case SLIME_STORE_FAULT_SCHEMA_MISMATCH:
            err = SLIME_DB_ERR_SCHEMA_MISMATCH; ext = SQLITE_SCHEMA; msg = "injected schema mismatch"; break;
        case SLIME_STORE_FAULT_FINALIZE_ERR:
            if (is_commit) return SLIME_DB_OK;
            err = SLIME_DB_ERR_IO; ext = SQLITE_IOERR_CLOSE; msg = "injected finalize error"; break;
        default:
            return SLIME_DB_OK;
    }
    if (out_ext) *out_ext = ext;
    if (out_msg) *out_msg = msg;
    return err;
}

static int apply_non_commit_fault(v1_conn_t *conn, uint32_t op_code) {
    slime_store_fault_kind_t f = SLIME_STORE_FAULT_NONE;
    if (!take_fault(conn, op_code, &f)) return SLIME_DB_OK;
    int ext = SQLITE_ERROR;
    const char *msg = NULL;
    int err = fault_to_err(f, conn->op_hit_deadline, false, &ext, &msg);
    if (err != SLIME_DB_OK) set_conn_err(conn, err, ext, msg);
    return err;
}

static void fire_barrier(v1_conn_t *conn, slime_store_handle_t tx_h, const char *stage) {
    if (conn && conn->barrier_cb && stage) {
        conn->barrier_cb(conn->barrier_ctx, conn->self_h, tx_h, stage);
    }
}

int slime_store_v1_set_fault(
    slime_store_handle_t conn_h,
    slime_store_fault_kind_t fault,
    uint32_t target_op,
    uint32_t after_n,
    bool sticky
) {
    v1_conn_t *conn = NULL;
    int rc = conn_lock(conn_h, &conn);
    if (rc != SLIME_DB_OK) return rc;
    conn->fault_kind = fault;
    conn->fault_target_op = target_op;
    conn->fault_countdown = after_n;
    conn->fault_sticky = sticky;
#ifdef SLIME_STORE_RECORDING
    if (fault == SLIME_STORE_FAULT_NONE) conn->deny_version_once = NULL;
#endif
    conn_unlock(conn_h, conn);
    return SLIME_DB_OK;
}

#ifdef SLIME_STORE_RECORDING
int slime_store_v1_deny_next_version_read(slime_store_handle_t conn_h, bool user_version) {
    v1_conn_t *conn = NULL;
    int rc = conn_lock(conn_h, &conn);
    if (rc != SLIME_DB_OK) return rc;
    if (!conn->recorder_cb) {
        rc = SLIME_DB_ERR_OTHER;
    } else {
        /* Reinstall the same authorizer so SQLite expires cached pragmas.
         * No global extension or access to a raw handle is required. */
        rc = map_sqlite_err(sqlite3_set_authorizer(conn->raw, slime_authorizer_cb, conn), false, false);
        if (rc == SLIME_DB_OK)
            conn->deny_version_once = user_version ? "user_version" : "schema_version";
    }
    conn_unlock(conn_h, conn);
    return rc;
}
#endif

int slime_store_v1_clear_faults(slime_store_handle_t conn_h) {
    return slime_store_v1_set_fault(conn_h, SLIME_STORE_FAULT_NONE, 0u, 0u, false);
}

int slime_store_v1_set_barrier(
    slime_store_handle_t conn_h,
    slime_store_barrier_cb_t cb,
    void *ctx
) {
    v1_conn_t *conn = NULL;
    int rc = conn_lock(conn_h, &conn);
    if (rc != SLIME_DB_OK) return rc;
    conn->barrier_cb = cb;
    conn->barrier_ctx = ctx;
    conn_unlock(conn_h, conn);
    return SLIME_DB_OK;
}

int slime_store_v1_barrier(slime_store_handle_t conn_h, slime_store_handle_t tx_h, const char *stage) {
    if (!stage) return SLIME_DB_ERR_INVALID_SQL;
    v1_conn_t *conn = NULL;
    int rc = conn_lock(conn_h, &conn);
    if (rc != SLIME_DB_OK) return rc;
    slime_store_barrier_cb_t cb = conn->barrier_cb;
    void *ctx = conn->barrier_ctx;
    pthread_mutex_unlock(&conn->mu);
    if (cb) cb(ctx, conn_h, tx_h, stage);
    handle_release(conn_h);
    return SLIME_DB_OK;
}

void slime_store_v1_test_reset_fault_counters(void) {
    atomic_store(&g_test_alloc_serial, 0u);
    atomic_store(&g_test_alloc_fail_at, 0u);
    atomic_store(&g_test_sqlite_serial, 0u);
    atomic_store(&g_test_sqlite_fail_at, 0u);
    atomic_store(&g_test_handle_alloc_fail, false);
}

void slime_store_v1_test_fail_alloc_at(uint32_t call_index) {
    atomic_store(&g_test_alloc_serial, 0u);
    atomic_store(&g_test_alloc_fail_at, call_index);
}

void slime_store_v1_test_fail_sqlite_at(uint32_t call_index) {
    atomic_store(&g_test_sqlite_serial, 0u);
    atomic_store(&g_test_sqlite_fail_at, call_index);
}

void slime_store_v1_test_fail_next_handle_alloc(void) {
    atomic_store(&g_test_handle_alloc_fail, true);
}

uint32_t slime_store_v1_test_alloc_count(void) {
    return atomic_load(&g_test_alloc_serial);
}

uint32_t slime_store_v1_test_sqlite_count(void) {
    return atomic_load(&g_test_sqlite_serial);
}

int slime_store_v1_test_set_slot_gen(slime_store_handle_t handle, uint32_t next_gen) {
    uint32_t slot = handle_slot(handle);
    if (slot == 0u || next_gen == 0u) return SLIME_DB_ERR_STALE_HANDLE;
    pthread_mutex_lock(&g_handles_mu);
    if (slot >= g_slot_cap) {
        pthread_mutex_unlock(&g_handles_mu);
        return SLIME_DB_ERR_STALE_HANDLE;
    }
    g_slots[slot].gen = next_gen;
    pthread_mutex_unlock(&g_handles_mu);
    return SLIME_DB_OK;
}
#else
#define apply_non_commit_fault(c, op) (SLIME_DB_OK)
#define fire_barrier(c, tx, stage) ((void)0)
#endif
