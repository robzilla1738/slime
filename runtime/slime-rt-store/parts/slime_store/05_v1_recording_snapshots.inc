
#ifdef SLIME_STORE_RECORDING
static void release_scan(record_scan_t *scan) {
    sqlite3_finalize(scan->stmt);
    sqlite3_free(scan->table);
    free(scan->ddl);
    free(scan->changes.data);
    free(scan->ref_tpl.data);
    free(scan->cols_tpl.data);
    *scan = (record_scan_t){0};
}

static void clear_record_scans(record_queries_t *q) {
    for (size_t i = 0; i < RECORD_SCAN_SLOTS; ++i) release_scan(&q->scans[i]);
    q->next = 0;
    q->user_observed = false;
}

static void release_record_queries(v1_conn_t *conn) {
    record_queries_t *q = &conn->queries;
    free(q->scratch.data);
    sqlite3_finalize(q->schema);
    sqlite3_finalize(q->user);
    sqlite3_finalize(q->ddl);
    sqlite3_finalize(q->data);
    clear_record_scans(q);
    memset(q, 0, sizeof(*q));
}
#else
#define release_record_queries(c) ((void)0)
#endif

static int query_u64_pragma(v1_conn_t *conn, const char *sql, uint64_t *out_val) {
    sqlite3_stmt *temporary = NULL;
    sqlite3_stmt **slot = &temporary;
#ifdef SLIME_STORE_RECORDING
    if (conn->recorder_cb) {
        if (strcmp(sql, "PRAGMA data_version;") == 0) slot = &conn->queries.data;
        if (strcmp(sql, "PRAGMA schema_version;") == 0) slot = &conn->queries.schema;
        if (strcmp(sql, "PRAGMA user_version;") == 0) slot = &conn->queries.user;
    }
#endif
    if (!*slot) {
        int rc = sqlite3_prepare_v2(conn->raw, sql, -1, slot, NULL);
        if (rc != SQLITE_OK) return record_sqlite_err(conn, rc);
    }
    int rc = sqlite3_step(*slot);
    if (rc != SQLITE_ROW) {
        int mapped = rc == SQLITE_DONE ? SLIME_DB_ERR_IO : record_sqlite_err(conn, rc);
        sqlite3_finalize(*slot);
        *slot = NULL;
        return mapped;
    }
    int64_t v = sqlite3_column_int64(*slot, 0);
    int frc = temporary ? sqlite3_finalize(temporary) : sqlite3_reset(*slot);
    if (frc != SQLITE_OK) return record_sqlite_err(conn, frc);
    *out_val = (uint64_t)v;
    return SLIME_DB_OK;
}

static int check_schema_expectation(v1_conn_t *conn) {
    if (!conn->expect_schema_ver) return SLIME_DB_OK;
    uint64_t ver = 0ULL;
    int rc = query_u64_pragma(conn, "PRAGMA user_version;", &ver);
    if (rc != SLIME_DB_OK) return rc;
    if (ver != conn->expected_schema_ver) {
        char msg[96];
        snprintf(msg, sizeof(msg), "schema version mismatch: expected %llu, got %llu",
                 (unsigned long long)conn->expected_schema_ver, (unsigned long long)ver);
        set_conn_err(conn, SLIME_DB_ERR_SCHEMA_MISMATCH, SQLITE_SCHEMA, msg);
        return SLIME_DB_ERR_SCHEMA_MISMATCH;
    }
    return SLIME_DB_OK;
}

static bool buf_reserve(byte_buf_t *b, size_t extra) {
#ifdef SLIME_STORE_RECORDING
    if (b->limit && extra > b->limit - b->len) {
        b->truncated = true;
        return false;
    }
#endif
    if (extra > SIZE_MAX - b->len) return false;
    size_t need = b->len + extra;
    if (need <= b->cap) return true;
    size_t next = b->cap == 0u ? 128u : b->cap * 2u;
    while (next < need) {
        if (next > SIZE_MAX / 2u) {
            next = need;
            break;
        }
        next *= 2u;
    }
#ifdef SLIME_STORE_RECORDING
    if (b->limit && next > b->limit) next = b->limit;
#endif
    uint8_t *p = (uint8_t *)slime_store_realloc(b->data, next);
    if (!p) return false;
    b->data = p;
    b->cap = next;
    return true;
}

static bool buf_push(byte_buf_t *b, const void *src, size_t n) {
    if (!buf_reserve(b, n)) return false;
    if (n > 0u) memcpy(b->data + b->len, src, n);
    b->len += n;
    return true;
}

static bool buf_push_u8(byte_buf_t *b, uint8_t v) { return buf_push(b, &v, 1u); }

#ifdef SLIME_STORE_RECORDING
static bool buf_push_le(byte_buf_t *b, uint64_t v, size_t n) {
    uint8_t t[8];
    write_le(t, v, n);
    return buf_push(b, t, n);
}

static void buf_replace(byte_buf_t *dst, const void *src, size_t len) {
    dst->len = 0u;
    if (!buf_push(dst, src, len)) {
        free(dst->data);
        *dst = (byte_buf_t){0};
    }
}

static void str_list_free(str_list_t *list) {
    for (size_t i = 0u; i < list->count; ++i) free(list->items[i]);
    free(list->items);
    *list = (str_list_t){0};
}

static bool str_list_contains(const str_list_t *list, const char *s) {
    for (size_t i = 0u; i < list->count; ++i) {
        if (ascii_eq_ci(list->items[i], s)) return true;
    }
    return false;
}

static bool str_list_add_unique(str_list_t *list, const char *s) {
    if (!s || s[0] == '\0') return false;
    if (str_list_contains(list, s)) return true;
    if (list->count == list->cap) {
        size_t next = list->cap == 0u ? 4u : list->cap * 2u;
        char **grown = (char **)slime_store_realloc(list->items, next * sizeof(char *));
        if (!grown) return false;
        list->items = grown;
        list->cap = next;
    }
    size_t n = strlen(s);
    char *copy = (char *)slime_store_malloc(n + 1u);
    if (!copy) return false;
    memcpy(copy, s, n + 1u);
    list->items[list->count++] = copy;
    return true;
}

static void emit_event(
    v1_conn_t *conn,
    uint16_t event_kind,
    uint32_t op_code,
    slime_store_handle_t tx_h,
    slime_store_handle_t stmt_h,
    int32_t db_err,
    int32_t sqlite_ext_err,
    uint8_t outcome,
    bool incomplete,
    uint64_t schema_version,
    uint64_t user_version,
    uint64_t changes,
    const char *detail,
    const uint8_t *payload,
    size_t payload_len
) {
    if (!conn || !conn->recorder_cb) return;
    if (incomplete || outcome == SLIME_DB_OUTCOME_UNCERTAIN)
        conn->queries.stale = true;
    slime_store_record_event_t ev = {
        .seq = ++conn->event_seq,
        .event_kind = event_kind,
        .cap_id = (uint16_t)SLIME_CAP_DB,
        .op_code = op_code,
        .conn = conn->self_h,
        .tx = tx_h,
        .stmt = stmt_h,
        .db_err = db_err,
        .sqlite_ext_err = sqlite_ext_err,
        .outcome = outcome,
        .incomplete = incomplete,
        .schema_version = schema_version,
        .user_version = user_version,
        .changes = changes,
        .detail = detail,
        .payload = payload,
        .payload_len = payload_len,
    };
    conn->recorder_cb(conn->recorder_ctx, &ev);
}

static void emit_gap(
    v1_conn_t *conn, uint32_t op, slime_store_handle_t tx_h, slime_store_handle_t stmt_h,
    int err, int ext, uint64_t sv, uint64_t uv, const char *detail
) {
    emit_event(conn, SLIME_STORE_EV_RECORD_GAP, op, tx_h, stmt_h, err, ext, 0u, true, sv, uv, 0ULL, detail, NULL, 0u);
}

/* Each terminal outcome consumes its handle, including cancellations,
 * injected faults and forced cleanup. Failed attempts that leave a handle
 * open (for example, an active statement) never reach this function. */
static void emit_tx_end(v1_conn_t *conn, v1_tx_t *tx, uint32_t op, int err, int ext,
                        uint8_t outcome, uint64_t changes, const char *detail) {
    emit_event(conn, SLIME_STORE_EV_TX_OUTCOME, op, tx->self_h, 0, err, ext, outcome,
               outcome == SLIME_DB_OUTCOME_UNCERTAIN, tx->schema_version, 0, changes,
               detail, NULL, 0);
    emit_event(conn, SLIME_STORE_EV_HANDLE_CLOSE, op, tx->self_h, 0, err, ext, outcome,
               false, tx->schema_version, 0, 0, "tx", NULL, 0);
}

/* Bootstrap writes precede the first table baseline. After that, any
 * mutation outside a managed transaction can invalidate rewind, even
 * when there is no later BEGIN. Count actual changes, including triggers,
 * rather than reporting maintenance PRAGMAs or a no-op UPDATE as a gap. */
static sqlite3_int64 changes_before_statement(v1_conn_t *conn) {
    return !conn->active_tx && conn->record_full && conn->queries.has_history &&
           !conn->record_full() ? sqlite3_total_changes64(conn->raw) : -1;
}

static void check_unmanaged_write(v1_conn_t *conn, const v1_stmt_t *stmt,
                                  sqlite3_int64 before, int step_rc) {
    if (before < 0) return;
    bool ddl = stmt->destructive_ddl && step_rc == SQLITE_DONE;
    if (ddl || sqlite3_total_changes64(conn->raw) != before) {
        emit_gap(conn, SLIME_DB_OP_EXEC, 0, stmt->self_h, SLIME_DB_OK, SQLITE_OK, 0, 0,
                 ddl ? "schema_changed" : "untracked_table_write");
        /* The gap invalidates cached scans. Do not report it a second time
         * as a different writer on the next BEGIN. */
        conn->queries.observed = false;
        conn->queries.has_history = false;
        clear_record_scans(&conn->queries);
    }
}

static int slime_authorizer_cb(
    void *ctx,
    int action,
    const char *arg1,
    const char *arg2,
    const char *db_name,
    const char *trigger
) {
    (void)arg2;
    (void)trigger;
    v1_conn_t *conn = (v1_conn_t *)ctx;
#ifdef SLIME_STORE_FAULT_INJECT
    if (conn && conn->deny_version_once && action == SQLITE_PRAGMA && !arg2 &&
        arg1 && ascii_eq_ci(arg1, conn->deny_version_once)) {
        conn->deny_version_once = NULL;
        return SQLITE_DENY;
    }
#endif
    if (!conn || conn->in_prestate || !conn->preparing_stmt) return SQLITE_OK;
    /* A SAVEPOINT or RELEASE inside BEGIN IMMEDIATE does not undo any
     * preupdate callbacks. Only a rollback can discard earlier row changes.
     * Unknown controls and failed statements still require reconciliation. */
    if (action == SQLITE_TRANSACTION ||
        (action == SQLITE_SAVEPOINT &&
         (!arg1 || (!ascii_eq_ci(arg1, "BEGIN") && !ascii_eq_ci(arg1, "RELEASE")))))
        conn->preparing_stmt->tx_control = true;
    if (action == SQLITE_READ || action == SQLITE_INSERT || action == SQLITE_UPDATE || action == SQLITE_DELETE) {
        if (arg1 && strncmp(arg1, "sqlite_", 7) != 0 && (!db_name || strcmp(db_name, "main") == 0)) {
            if (!str_list_add_unique(&conn->preparing_stmt->touched_tables, arg1))
                conn->preparing_stmt->tables_incomplete = true;
        }
    } else if (action == SQLITE_PRAGMA && arg2 != NULL) {
        /* A write PRAGMA (e.g. user_version=N) can mutate header metadata
         * without bumping schema_version; invalidate cached versions. */
        conn->preparing_stmt->saw_pragma_write = true;
    } else if (action == SQLITE_CREATE_TABLE || action == SQLITE_DROP_TABLE || action == SQLITE_ALTER_TABLE ||
               action == SQLITE_CREATE_INDEX || action == SQLITE_DROP_INDEX ||
               action == SQLITE_CREATE_TRIGGER || action == SQLITE_DROP_TRIGGER) {
        conn->preparing_stmt->saw_ddl = true;
        if (action == SQLITE_DROP_TABLE || action == SQLITE_ALTER_TABLE)
            conn->preparing_stmt->destructive_ddl = true;
    }
    return SQLITE_OK;
}
