static void handle_release_locked(slime_store_handle_t h) {
    uint32_t slot = handle_slot(h);
    if (slot > 0u && slot < g_slot_cap && g_slots[slot].in_flight > 0u) {
        g_slots[slot].in_flight -= 1u;
        if (g_slots[slot].closing && g_slots[slot].in_flight == 0u) {
            pthread_cond_broadcast(&g_handles_cond);
        }
    }
}

static int acquire_stmt_and_conn(
    slime_store_handle_t stmt_h,
    v1_stmt_t **out_stmt,
    slime_store_handle_t *out_conn_h,
    v1_conn_t **out_conn
) {
    uint32_t sslot = handle_slot(stmt_h);
    uint32_t sgen = handle_gen(stmt_h);
    if (stmt_h == SLIME_STORE_HANDLE_INVALID || sslot == 0u || sgen == 0u) {
        return stale_err_for_kind((uint8_t)HK_STMT);
    }
    pthread_mutex_lock(&g_handles_mu);
    if (sslot >= g_slot_cap) {
        pthread_mutex_unlock(&g_handles_mu);
        return stale_err_for_kind((uint8_t)HK_STMT);
    }
    handle_slot_t *se = &g_slots[sslot];
    if (se->kind != (uint8_t)HK_STMT || se->gen != sgen || se->closing || !se->ptr) {
        uint8_t lk = se->kind != HK_NONE ? se->kind : se->last_kind;
        pthread_mutex_unlock(&g_handles_mu);
        return stale_err_for_kind(lk != HK_NONE ? lk : (uint8_t)HK_STMT);
    }
    v1_stmt_t *stmt = (v1_stmt_t *)se->ptr;
    slime_store_handle_t conn_h = stmt->conn_h;
    uint32_t cslot = handle_slot(conn_h);
    uint32_t cgen = handle_gen(conn_h);
    if (conn_h == SLIME_STORE_HANDLE_INVALID || cslot == 0u || cgen == 0u || cslot >= g_slot_cap) {
        pthread_mutex_unlock(&g_handles_mu);
        return stale_err_for_kind((uint8_t)HK_CONN);
    }
    handle_slot_t *ce = &g_slots[cslot];
    if (ce->kind != (uint8_t)HK_CONN || ce->gen != cgen || ce->closing || !ce->ptr) {
        uint8_t lk = ce->kind != HK_NONE ? ce->kind : ce->last_kind;
        pthread_mutex_unlock(&g_handles_mu);
        return stale_err_for_kind(lk != HK_NONE ? lk : (uint8_t)HK_CONN);
    }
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

static int check_bind_index(v1_conn_t *conn, v1_stmt_t *stmt, int32_t idx) {
    int max = sqlite3_bind_parameter_count(stmt->raw);
    if (idx < 1 || idx > max) {
        set_conn_err(conn, SLIME_DB_ERR_RANGE, SQLITE_RANGE, "bind parameter index out of range");
        return SLIME_DB_ERR_RANGE;
    }
    return SLIME_DB_OK;
}

int slime_store_v1_bind_i64(slime_store_handle_t stmt_h, int32_t idx, int64_t val) {
    v1_stmt_t *stmt = NULL;
    v1_conn_t *conn = NULL;
    slime_store_handle_t conn_h = 0ULL;
    int rc = acquire_stmt_and_conn(stmt_h, &stmt, &conn_h, &conn);
    if (rc != SLIME_DB_OK) return rc;
    clear_conn_err(conn);
    rc = check_bind_index(conn, stmt, idx);
    if (rc == SLIME_DB_OK) {
        int brc = sqlite3_bind_int64(stmt->raw, (int)idx, (sqlite3_int64)val);
        rc = brc == SQLITE_OK ? SLIME_DB_OK : record_sqlite_err(conn, brc);
    }
    release_stmt_and_conn(stmt_h, conn_h, conn);
    return rc;
}

int slime_store_v1_bind_f64(slime_store_handle_t stmt_h, int32_t idx, double val) {
    v1_stmt_t *stmt = NULL;
    v1_conn_t *conn = NULL;
    slime_store_handle_t conn_h = 0ULL;
    int rc = acquire_stmt_and_conn(stmt_h, &stmt, &conn_h, &conn);
    if (rc != SLIME_DB_OK) return rc;
    clear_conn_err(conn);
    if (isnan(val)) {
        set_conn_err(conn, SLIME_DB_ERR_RANGE, SQLITE_MISMATCH, "NaN float cannot be bound (SQLite coerces NaN to NULL)");
        rc = SLIME_DB_ERR_RANGE;
    } else {
        rc = check_bind_index(conn, stmt, idx);
        if (rc == SLIME_DB_OK) {
            int brc = sqlite3_bind_double(stmt->raw, (int)idx, val);
            rc = brc == SQLITE_OK ? SLIME_DB_OK : record_sqlite_err(conn, brc);
        }
    }
    release_stmt_and_conn(stmt_h, conn_h, conn);
    return rc;
}

int slime_store_v1_bind_text(slime_store_handle_t stmt_h, int32_t idx, const char *text, size_t len) {
    v1_stmt_t *stmt = NULL;
    v1_conn_t *conn = NULL;
    slime_store_handle_t conn_h = 0ULL;
    int rc = acquire_stmt_and_conn(stmt_h, &stmt, &conn_h, &conn);
    if (rc != SLIME_DB_OK) return rc;
    clear_conn_err(conn);
    if ((!text && len > 0u) || len > (size_t)INT_MAX) {
        set_conn_err(conn, SLIME_DB_ERR_RANGE, SQLITE_TOOBIG, "text bind length invalid or exceeds INT_MAX");
        rc = SLIME_DB_ERR_RANGE;
    } else if (len > 0u && !valid_utf8((const uint8_t *)text, len)) {
        set_conn_err(conn, SLIME_DB_ERR_RANGE, SQLITE_MISMATCH, "text bind is not valid UTF-8");
        rc = SLIME_DB_ERR_RANGE;
    } else {
        rc = check_bind_index(conn, stmt, idx);
        if (rc == SLIME_DB_OK) {
            int brc = sqlite3_bind_text(stmt->raw, (int)idx, text ? text : "", (int)len, SQLITE_TRANSIENT);
            rc = brc == SQLITE_OK ? SLIME_DB_OK : record_sqlite_err(conn, brc);
        }
    }
    release_stmt_and_conn(stmt_h, conn_h, conn);
    return rc;
}

int slime_store_v1_bind_blob(slime_store_handle_t stmt_h, int32_t idx, const uint8_t *data, size_t len) {
    v1_stmt_t *stmt = NULL;
    v1_conn_t *conn = NULL;
    slime_store_handle_t conn_h = 0ULL;
    int rc = acquire_stmt_and_conn(stmt_h, &stmt, &conn_h, &conn);
    if (rc != SLIME_DB_OK) return rc;
    clear_conn_err(conn);
    if ((!data && len > 0u) || len > (size_t)INT_MAX) {
        set_conn_err(conn, SLIME_DB_ERR_RANGE, SQLITE_TOOBIG, "blob bind length invalid or exceeds INT_MAX");
        rc = SLIME_DB_ERR_RANGE;
    } else {
        rc = check_bind_index(conn, stmt, idx);
        if (rc == SLIME_DB_OK) {
            int brc = sqlite3_bind_blob(stmt->raw, (int)idx, data ? data : (const uint8_t *)"", (int)len, SQLITE_TRANSIENT);
            rc = brc == SQLITE_OK ? SLIME_DB_OK : record_sqlite_err(conn, brc);
        }
    }
    release_stmt_and_conn(stmt_h, conn_h, conn);
    return rc;
}

int slime_store_v1_bind_null(slime_store_handle_t stmt_h, int32_t idx) {
    v1_stmt_t *stmt = NULL;
    v1_conn_t *conn = NULL;
    slime_store_handle_t conn_h = 0ULL;
    int rc = acquire_stmt_and_conn(stmt_h, &stmt, &conn_h, &conn);
    if (rc != SLIME_DB_OK) return rc;
    clear_conn_err(conn);
    rc = check_bind_index(conn, stmt, idx);
    if (rc == SLIME_DB_OK) {
        int brc = sqlite3_bind_null(stmt->raw, (int)idx);
        rc = brc == SQLITE_OK ? SLIME_DB_OK : record_sqlite_err(conn, brc);
    }
    release_stmt_and_conn(stmt_h, conn_h, conn);
    return rc;
}

int slime_store_v1_reset(slime_store_handle_t stmt_h) {
    v1_stmt_t *stmt = NULL;
    v1_conn_t *conn = NULL;
    slime_store_handle_t conn_h = 0ULL;
    int rc = acquire_stmt_and_conn(stmt_h, &stmt, &conn_h, &conn);
    if (rc != SLIME_DB_OK) return rc;
    clear_conn_err(conn);
    int rrc = sqlite3_reset(stmt->raw);
    rc = rrc == SQLITE_OK ? SLIME_DB_OK : record_sqlite_err(conn, rrc);
    release_stmt_and_conn(stmt_h, conn_h, conn);
    return rc;
}

int slime_store_v1_clear_bindings(slime_store_handle_t stmt_h) {
    v1_stmt_t *stmt = NULL;
    v1_conn_t *conn = NULL;
    slime_store_handle_t conn_h = 0ULL;
    int rc = acquire_stmt_and_conn(stmt_h, &stmt, &conn_h, &conn);
    if (rc != SLIME_DB_OK) return rc;
    clear_conn_err(conn);
    int rrc = sqlite3_clear_bindings(stmt->raw);
    rc = rrc == SQLITE_OK ? SLIME_DB_OK : record_sqlite_err(conn, rrc);
    release_stmt_and_conn(stmt_h, conn_h, conn);
    return rc;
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

