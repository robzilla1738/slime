
static int acquire_stmt_and_conn(
    slime_store_handle_t stmt_h,
    v1_stmt_t **out_stmt,
    slime_store_handle_t *out_conn_h,
    v1_conn_t **out_conn
) {
    pthread_mutex_lock(&g_handles_mu);
    handle_slot_t *se = NULL;
    int rc = handle_lookup_locked(stmt_h, HK_STMT, &se);
    if (rc != SLIME_DB_OK) { pthread_mutex_unlock(&g_handles_mu); return rc; }
    v1_stmt_t *stmt = (v1_stmt_t *)se->ptr;
    slime_store_handle_t conn_h = stmt->conn_h;
    handle_slot_t *ce = NULL;
    rc = handle_lookup_locked(conn_h, HK_CONN, &ce);
    if (rc != SLIME_DB_OK) { pthread_mutex_unlock(&g_handles_mu); return rc; }
    se->in_flight += 1u;
    ce->in_flight += 1u;
    v1_conn_t *conn = (v1_conn_t *)ce->ptr;
    pthread_mutex_unlock(&g_handles_mu);

    pthread_mutex_lock(&conn->mu);
    if (stmt->closed || !stmt->raw) {
        pthread_mutex_unlock(&conn->mu);
        pthread_mutex_lock(&g_handles_mu);
        handle_release_locked(conn_h);
        handle_release_locked(stmt_h);
        pthread_mutex_unlock(&g_handles_mu);
        return SLIME_DB_ERR_FINALIZED_HANDLE;
    }
    *out_stmt = stmt;
    *out_conn_h = conn_h;
    *out_conn = conn;
    return SLIME_DB_OK;
}

static void release_stmt_and_conn(slime_store_handle_t stmt_h, slime_store_handle_t conn_h, v1_conn_t *conn) {
    pthread_mutex_unlock(&conn->mu);
    pthread_mutex_lock(&g_handles_mu);
    handle_release_locked(conn_h);
    handle_release_locked(stmt_h);
    pthread_mutex_unlock(&g_handles_mu);
}

static int stmt_bind_value(
    slime_store_handle_t stmt_h, int32_t idx, slime_db_val_type_t kind,
    int64_t i64, double f64, const void *ptr, size_t len
) {
    v1_stmt_t *stmt = NULL;
    v1_conn_t *conn = NULL;
    slime_store_handle_t conn_h = 0ULL;
    int rc = acquire_stmt_and_conn(stmt_h, &stmt, &conn_h, &conn);
    if (rc != SLIME_DB_OK) return rc;
    clear_conn_err(conn);
    if (kind == SLIME_DB_VAL_F64 && isnan(f64)) {
        set_conn_err(conn, SLIME_DB_ERR_RANGE, SQLITE_MISMATCH, "NaN float cannot be bound (SQLite coerces NaN to NULL)");
        rc = SLIME_DB_ERR_RANGE;
    } else if ((kind == SLIME_DB_VAL_TEXT || kind == SLIME_DB_VAL_BLOB) &&
               ((!ptr && len > 0u) || len > (size_t)INT_MAX)) {
        set_conn_err(conn, SLIME_DB_ERR_RANGE, SQLITE_TOOBIG,
                     kind == SLIME_DB_VAL_TEXT ? "text bind length invalid or exceeds INT_MAX"
                                               : "blob bind length invalid or exceeds INT_MAX");
        rc = SLIME_DB_ERR_RANGE;
    } else if (kind == SLIME_DB_VAL_TEXT && len > 0u && !valid_utf8((const uint8_t *)ptr, len)) {
        set_conn_err(conn, SLIME_DB_ERR_RANGE, SQLITE_MISMATCH, "text bind is not valid UTF-8");
        rc = SLIME_DB_ERR_RANGE;
    } else if (idx < 1 || idx > sqlite3_bind_parameter_count(stmt->raw)) {
        set_conn_err(conn, SLIME_DB_ERR_RANGE, SQLITE_RANGE, "bind parameter index out of range");
        rc = SLIME_DB_ERR_RANGE;
    } else {
        int brc = SQLITE_ERROR;
        switch (kind) {
            case SLIME_DB_VAL_NULL: brc = sqlite3_bind_null(stmt->raw, (int)idx); break;
            case SLIME_DB_VAL_I64:  brc = sqlite3_bind_int64(stmt->raw, (int)idx, (sqlite3_int64)i64); break;
            case SLIME_DB_VAL_F64:  brc = sqlite3_bind_double(stmt->raw, (int)idx, f64); break;
            case SLIME_DB_VAL_TEXT: brc = sqlite3_bind_text(stmt->raw, (int)idx, ptr ? (const char *)ptr : "", (int)len, SQLITE_TRANSIENT); break;
            case SLIME_DB_VAL_BLOB: brc = sqlite3_bind_blob(stmt->raw, (int)idx, ptr ? ptr : "", (int)len, SQLITE_TRANSIENT); break;
        }
        rc = brc == SQLITE_OK ? SLIME_DB_OK : record_sqlite_err(conn, brc);
    }
    release_stmt_and_conn(stmt_h, conn_h, conn);
    return rc;
}

int slime_store_v1_bind_i64(slime_store_handle_t stmt_h, int32_t idx, int64_t val) {
    return stmt_bind_value(stmt_h, idx, SLIME_DB_VAL_I64, val, 0.0, NULL, 0u);
}
int slime_store_v1_bind_f64(slime_store_handle_t stmt_h, int32_t idx, double val) {
    return stmt_bind_value(stmt_h, idx, SLIME_DB_VAL_F64, 0, val, NULL, 0u);
}
int slime_store_v1_bind_text(slime_store_handle_t stmt_h, int32_t idx, const char *text, size_t len) {
    return stmt_bind_value(stmt_h, idx, SLIME_DB_VAL_TEXT, 0, 0.0, text, len);
}
int slime_store_v1_bind_blob(slime_store_handle_t stmt_h, int32_t idx, const uint8_t *data, size_t len) {
    return stmt_bind_value(stmt_h, idx, SLIME_DB_VAL_BLOB, 0, 0.0, data, len);
}
int slime_store_v1_bind_null(slime_store_handle_t stmt_h, int32_t idx) {
    return stmt_bind_value(stmt_h, idx, SLIME_DB_VAL_NULL, 0, 0.0, NULL, 0u);
}

static int stmt_simple_call(slime_store_handle_t stmt_h, int (*fn)(sqlite3_stmt *)) {
    v1_stmt_t *stmt = NULL;
    v1_conn_t *conn = NULL;
    slime_store_handle_t conn_h = 0ULL;
    int rc = acquire_stmt_and_conn(stmt_h, &stmt, &conn_h, &conn);
    if (rc != SLIME_DB_OK) return rc;
    clear_conn_err(conn);
    int rrc = fn(stmt->raw);
    rc = rrc == SQLITE_OK ? SLIME_DB_OK : record_sqlite_err(conn, rrc);
    release_stmt_and_conn(stmt_h, conn_h, conn);
    return rc;
}

int slime_store_v1_reset(slime_store_handle_t stmt_h) {
    return stmt_simple_call(stmt_h, sqlite3_reset);
}

int slime_store_v1_clear_bindings(slime_store_handle_t stmt_h) {
    return stmt_simple_call(stmt_h, sqlite3_clear_bindings);
}

int slime_store_v1_stmt_exec(slime_store_handle_t stmt_h, uint64_t deadline_ns, uint64_t *out_changes) {
    if (out_changes) *out_changes = 0ULL;
    v1_stmt_t *stmt = NULL;
    v1_conn_t *conn = NULL;
    slime_store_handle_t conn_h = 0ULL;
    int rc = acquire_stmt_and_conn(stmt_h, &stmt, &conn_h, &conn);
    if (rc != SLIME_DB_OK) return rc;

    clear_conn_err(conn);
    arm_op_deadline(conn, deadline_ns);
    rc = check_cancel_or_deadline(conn);
    if (rc == SLIME_DB_OK) rc = apply_non_commit_fault(conn, SLIME_DB_OP_EXEC);
    if (rc != SLIME_DB_OK) {
        release_stmt_and_conn(stmt_h, conn_h, conn);
        return rc;
    }

    capture_stmt_prestate(conn, stmt);
#ifdef SLIME_STORE_RECORDING
    sqlite3_int64 before = changes_before_statement(conn);
#endif

    int step_rc;
    do {
        step_rc = sqlite3_step(stmt->raw);
    } while (step_rc == SQLITE_ROW);

    uint64_t changes = 0ULL;
    if (step_rc == SQLITE_DONE) {
        changes = (uint64_t)sqlite3_changes64(conn->raw);
        int reset_rc = sqlite3_reset(stmt->raw);
        rc = reset_rc == SQLITE_OK ? SLIME_DB_OK : record_sqlite_err(conn, reset_rc);
    } else {
        rc = record_sqlite_err(conn, step_rc);
        sqlite3_reset(stmt->raw);
    }
#ifdef SLIME_STORE_RECORDING
    check_unmanaged_write(conn, stmt, before, step_rc);
    if (rc != SLIME_DB_OK && conn->active_tx) conn->active_tx->reconcile = true;
#endif
    if (rc == SLIME_DB_OK && out_changes) *out_changes = changes;
    emit_event(conn, SLIME_STORE_EV_CAP_CALL, SLIME_DB_OP_EXEC, conn->active_tx_h, stmt_h,
               rc, conn->last_sqlite_ext_err, 0u, false, 0ULL, 0ULL, changes, "stmt_exec", NULL, 0u);
    release_stmt_and_conn(stmt_h, conn_h, conn);
    return rc;
}
