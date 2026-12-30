
static bool has_tx_stmts_locked(const v1_conn_t *conn, slime_store_handle_t tx_h) {
    for (v1_stmt_t *s = conn->stmts_head; s; s = s->next) {
        if (s->tx_h == tx_h) return true;
    }
    return false;
}

static void end_tx_and_release(
    slime_store_handle_t conn_h, v1_conn_t *conn, slime_store_handle_t tx_h, v1_tx_t *tx,
    uint32_t op, int err, int ext, uint8_t outcome, uint64_t changes, const char *detail
) {
    finish_tx_locked(conn, tx, op, err, ext, outcome, changes, detail);
    pthread_mutex_unlock(&conn->mu);
    handle_finish_close(tx_h);
    free(tx);
    handle_release(conn_h);
}

int slime_store_v1_begin_immediate(slime_store_handle_t conn_h, uint64_t deadline_ns, slime_store_handle_t *out_tx) {
    if (!out_tx) return SLIME_DB_ERR_RANGE;
    *out_tx = SLIME_STORE_HANDLE_INVALID;
    v1_conn_t *conn = NULL;
    int rc = conn_lock(conn_h, &conn);
    if (rc != SLIME_DB_OK) return rc;

    clear_conn_err(conn);
    arm_op_deadline(conn, deadline_ns);
    if (conn->active_tx != NULL || !sqlite3_get_autocommit(conn->raw)) {
        set_conn_err(conn, SLIME_DB_ERR_LOCKED, SQLITE_LOCKED, "transaction already active on connection");
        conn_unlock(conn_h, conn);
        return SLIME_DB_ERR_LOCKED;
    }
    pthread_mutex_unlock(&conn->mu);
    fire_barrier(conn, SLIME_STORE_HANDLE_INVALID, "before_begin");

    pthread_mutex_lock(&conn->mu);
    rc = check_cancel_or_deadline(conn);
    if (rc == SLIME_DB_OK) rc = apply_non_commit_fault(conn, SLIME_DB_OP_BEGIN_TX);
    if (rc == SLIME_DB_OK) rc = check_schema_expectation(conn);
    if (rc == SLIME_DB_OK) rc = exec_pragma_checked(conn, "BEGIN IMMEDIATE;");
    if (rc != SLIME_DB_OK) {
        emit_event(conn, SLIME_STORE_EV_CAP_CALL, SLIME_DB_OP_BEGIN_TX, 0ULL, 0ULL,
                   rc, conn->last_sqlite_ext_err, 0u, false, 0ULL, 0ULL, 0ULL, "begin_err", NULL, 0u);
        conn_unlock(conn_h, conn);
        return rc;
    }

    uint64_t schema_ver = 0ULL;
    int schema_rc = SLIME_DB_OK;
#ifdef SLIME_STORE_RECORDING
    bool rec_full = conn->record_full && conn->record_full();
    if (!conn->recorder_cb || !rec_full) {
        schema_rc = query_u64_pragma(conn, "PRAGMA schema_version;", &schema_ver);
    }
#else
    schema_rc = query_u64_pragma(conn, "PRAGMA schema_version;", &schema_ver);
#endif

    v1_tx_t *tx = (v1_tx_t *)slime_store_calloc(1, sizeof(*tx));
    if (!tx) {
        exec_pragma_checked(conn, "ROLLBACK;");
        rc = oom_err(conn);
        conn_unlock(conn_h, conn);
        return rc;
    }
    tx->conn_h = conn_h;
    tx->schema_version = schema_ver;
    rc = handle_alloc(HK_TX, tx, &tx->self_h);
    if (rc != SLIME_DB_OK) {
        exec_pragma_checked(conn, "ROLLBACK;");
        free(tx);
        set_conn_err(conn, rc, SQLITE_NOMEM, "failed to allocate transaction handle");
        conn_unlock(conn_h, conn);
        return rc;
    }
    conn->active_tx = tx;
    conn->active_tx_h = tx->self_h;
    slime_store_handle_t tx_h = tx->self_h;
    *out_tx = tx_h;
    emit_event(conn, SLIME_STORE_EV_HANDLE_OPEN, SLIME_DB_OP_BEGIN_TX, tx_h, 0ULL,
               SLIME_DB_OK, SQLITE_OK, 0u, false, schema_ver, 0ULL, 0ULL, "begin_immediate", NULL, 0u);
#ifdef SLIME_STORE_RECORDING
    tx->intent_schema = schema_ver;
    rec_full = conn->record_full && conn->record_full();
    if (conn->queries.delta_enabled && !rec_full) begin_delta(conn, tx);
    if (schema_rc == SLIME_DB_OK && conn->recorder_cb && conn->queries.delta_enabled &&
        !rec_full && !version_deny_armed(conn) && conn->queries.user_observed && !conn->queries.stale) {
        tx->user_version = conn->queries.user_version;
        tx->versions_valid = true;
    }
    if (schema_rc != SLIME_DB_OK && conn->recorder_cb) {
        emit_gap(conn, SLIME_DB_OP_BEGIN_TX, tx_h, 0ULL, schema_rc, conn->last_sqlite_ext_err,
                 0ULL, 0ULL, "begin_schema_version_unavailable");
        clear_conn_err(conn);
    }
#else
    (void)schema_rc;
#endif
    pthread_mutex_unlock(&conn->mu);
    fire_barrier(conn, tx_h, "after_begin");
    handle_release(conn_h);
    return SLIME_DB_OK;
}

int slime_store_v1_commit(slime_store_handle_t tx_h) {
    void *tp = NULL;
    slime_store_handle_t conn_h = SLIME_STORE_HANDLE_INVALID;
    v1_conn_t *conn = NULL;
    int rc = handle_begin_close_child(tx_h, HK_TX, &tp, &conn_h, &conn);
    if (rc != SLIME_DB_OK) return rc;
    v1_tx_t *tx = (v1_tx_t *)tp;

    fire_barrier(conn, tx_h, "before_commit");

    pthread_mutex_lock(&conn->mu);
    clear_conn_err(conn);
    arm_op_deadline(conn, 0ULL);

    /* Cancellation or expired deadline before COMMIT triggers guaranteed rollback. */
    int pre_rc = check_cancel_or_deadline(conn);
    if (pre_rc != SLIME_DB_OK) {
        int fin_err = finalize_stmts_locked(conn, true, tx_h, NULL);
        int rrc = sqlite3_get_autocommit(conn->raw) ? SLIME_DB_OK : exec_pragma_checked(conn, "ROLLBACK;");
        uint8_t outcome = rrc == SLIME_DB_OK ? (uint8_t)SLIME_DB_OUTCOME_ROLLED_BACK : (uint8_t)SLIME_DB_OUTCOME_UNCERTAIN;
        end_tx_and_release(conn_h, conn, tx_h, tx, SLIME_DB_OP_COMMIT, pre_rc, conn->last_sqlite_ext_err,
                           outcome, 0, "aborted_before_commit");
        if (rrc != SLIME_DB_OK) return SLIME_DB_ERR_COMMIT_UNCERTAIN;
        return fin_err != SLIME_DB_OK ? fin_err : pre_rc;
    }

    if (has_tx_stmts_locked(conn, tx_h)) {
        set_conn_err(conn, SLIME_DB_ERR_ACTIVE_STMTS, SQLITE_BUSY,
                     "cannot commit transaction with active statements");
        pthread_mutex_unlock(&conn->mu);
        handle_abort_close(tx_h);
        handle_release(conn_h);
        return SLIME_DB_ERR_ACTIVE_STMTS;
    }

    uint64_t changes = 0ULL;
#ifdef SLIME_STORE_RECORDING
    changes = (uint64_t)sqlite3_changes64(conn->raw);
    byte_buf_t commit_snap = {0};
    capture_tx_commit_snapshot(conn, tx, &commit_snap);
    emit_event(conn, SLIME_STORE_EV_TX_COMMIT_INTENT, SLIME_DB_OP_COMMIT, tx_h, 0ULL,
               SLIME_DB_OK, SQLITE_OK, 0u, false, tx->intent_schema, tx->user_version, changes,
               "commit_intent", commit_snap.data, commit_snap.len);
    release_snapshot(conn, &commit_snap);
#endif

#ifdef SLIME_STORE_FAULT_INJECT
    slime_store_fault_kind_t f = SLIME_STORE_FAULT_NONE;
    if (take_fault(conn, SLIME_DB_OP_COMMIT, &f)) {
        if (f == SLIME_STORE_FAULT_COMMIT_UNCERTAIN_COMMITTED ||
            f == SLIME_STORE_FAULT_COMMIT_UNCERTAIN_ROLLED_BACK) {
            bool did_commit = (f == SLIME_STORE_FAULT_COMMIT_UNCERTAIN_COMMITTED);
            (void)exec_pragma_checked(conn, did_commit ? "COMMIT;" : "ROLLBACK;");
            set_conn_err(conn, SLIME_DB_ERR_COMMIT_UNCERTAIN, SQLITE_IOERR_FSYNC,
                         did_commit ? "injected ambiguous commit outcome (committed)"
                                    : "injected ambiguous commit outcome (rolled back)");
            end_tx_and_release(conn_h, conn, tx_h, tx, SLIME_DB_OP_COMMIT,
                               SLIME_DB_ERR_COMMIT_UNCERTAIN, SQLITE_IOERR_FSYNC,
                               SLIME_DB_OUTCOME_UNCERTAIN, changes, "commit_uncertain");
            return SLIME_DB_ERR_COMMIT_UNCERTAIN;
        }
        int fext = SQLITE_ERROR;
        int ferr = fault_to_err(f, false, true, &fext, NULL);
        if (ferr == SLIME_DB_OK) { ferr = SLIME_DB_ERR_OTHER; fext = SQLITE_ERROR; }
        int rrc = sqlite3_get_autocommit(conn->raw) ? SLIME_DB_OK : exec_pragma_checked(conn, "ROLLBACK;");
        if (rrc != SLIME_DB_OK) { ferr = SLIME_DB_ERR_COMMIT_UNCERTAIN; fext = conn->last_sqlite_ext_err; }
        set_conn_err(conn, ferr, fext, "injected commit failure");
        end_tx_and_release(conn_h, conn, tx_h, tx, SLIME_DB_OP_COMMIT, ferr, fext,
                           rrc == SLIME_DB_OK ? SLIME_DB_OUTCOME_ROLLED_BACK : SLIME_DB_OUTCOME_UNCERTAIN,
                           changes, "commit_fault_rollback");
        return ferr;
    }
#endif

    rc = exec_pragma_checked(conn, "COMMIT;");
    uint8_t outcome = SLIME_DB_OUTCOME_COMMITTED;
    if (rc != SLIME_DB_OK) {
        int saved_err = rc, saved_ext = conn->last_sqlite_ext_err;
        if (sqlite3_get_autocommit(conn->raw) || exec_pragma_checked(conn, "ROLLBACK;") != SLIME_DB_OK) {
            /* SQLite ended the transaction on error or rollback failed: durability is ambiguous. */
            outcome = SLIME_DB_OUTCOME_UNCERTAIN;
            rc = SLIME_DB_ERR_COMMIT_UNCERTAIN;
        } else {
            outcome = SLIME_DB_OUTCOME_ROLLED_BACK;
            rc = saved_err;
            conn->last_db_err = saved_err;
            conn->last_sqlite_ext_err = saved_ext;
        }
    }

#ifdef SLIME_STORE_RECORDING
    /* Bootstrap CREATE TABLE and seeding can share a transaction. Such a
     * successful local schema change invalidates cached scans but is not
     * evidence of another writer. Keep the prior version after rollback. */
    if (outcome == SLIME_DB_OUTCOME_COMMITTED && tx->intent_schema != tx->schema_version) {
        conn->queries.schema_version = tx->intent_schema;
        conn->queries.stale = true;
    } else if (outcome != SLIME_DB_OUTCOME_COMMITTED) {
        conn->queries.user_observed = false;
    }
#endif
    finish_tx_locked(conn, tx, SLIME_DB_OP_COMMIT, rc, conn->last_sqlite_ext_err, outcome, changes,
                     outcome == SLIME_DB_OUTCOME_COMMITTED ? "committed" :
                     (outcome == SLIME_DB_OUTCOME_ROLLED_BACK ? "rolled_back" : "uncertain"));
    pthread_mutex_unlock(&conn->mu);
    if (outcome == SLIME_DB_OUTCOME_COMMITTED) fire_barrier(conn, tx_h, "after_commit");
    handle_finish_close(tx_h);
    free(tx);
    handle_release(conn_h);
    return rc;
}

int slime_store_v1_rollback(slime_store_handle_t tx_h) {
    void *tp = NULL;
    slime_store_handle_t conn_h = SLIME_STORE_HANDLE_INVALID;
    v1_conn_t *conn = NULL;
    int rc = handle_begin_close_child(tx_h, HK_TX, &tp, &conn_h, &conn);
    if (rc != SLIME_DB_OK) return rc;
    v1_tx_t *tx = (v1_tx_t *)tp;
    pthread_mutex_lock(&conn->mu);
    clear_conn_err(conn);
    int fin_err = finalize_stmts_locked(conn, true, tx_h, NULL);
    int rrc = sqlite3_get_autocommit(conn->raw) ? SLIME_DB_OK : exec_pragma_checked(conn, "ROLLBACK;");
    uint8_t outcome = rrc == SLIME_DB_OK ? (uint8_t)SLIME_DB_OUTCOME_ROLLED_BACK : (uint8_t)SLIME_DB_OUTCOME_UNCERTAIN;
#ifdef SLIME_STORE_RECORDING
    /* A clean rollback without DDL, pragma writes, or staleness cannot change
     * user_version; external writers still invalidate it via data_version. */
    if (outcome != SLIME_DB_OUTCOME_ROLLED_BACK || tx->reconcile || tx->saw_pragma_write || conn->queries.stale) {
        conn->queries.user_observed = false;
    }
#endif
    end_tx_and_release(conn_h, conn, tx_h, tx, SLIME_DB_OP_ROLLBACK, rrc, conn->last_sqlite_ext_err,
                       outcome, 0, "rollback");
    return rrc != SLIME_DB_OK ? rrc : fin_err;
}
