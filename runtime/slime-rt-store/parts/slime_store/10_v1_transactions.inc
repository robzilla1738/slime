
/* Finalizes any statements attached to `tx_h` while `conn->mu` is held. */
static int finalize_tx_stmts_locked(v1_conn_t *conn, slime_store_handle_t tx_h) {
    int first_err = SLIME_DB_OK;
    while (true) {
        v1_stmt_t *victim = NULL;
        for (v1_stmt_t *s = conn->stmts_head; s; s = s->next) {
            if (s->tx_h == tx_h) {
                victim = s;
                break;
            }
        }
        if (!victim) break;
        slime_store_handle_t sh = victim->self_h;
        pthread_mutex_unlock(&conn->mu);
        void *sp = NULL;
        int brc = handle_begin_close(sh, HK_STMT, &sp);
        pthread_mutex_lock(&conn->mu);
        if (brc == SLIME_DB_OK) {
            int frc = cleanup_stmt_locked(conn, (v1_stmt_t *)sp);
            if (frc != SLIME_DB_OK && first_err == SLIME_DB_OK) first_err = frc;
            handle_finish_close(sh);
            free(sp);
        } else {
            break;
        }
    }
    return first_err;
}

static bool has_tx_stmts_locked(const v1_conn_t *conn, slime_store_handle_t tx_h) {
    for (v1_stmt_t *s = conn->stmts_head; s; s = s->next) {
        if (s->tx_h == tx_h) return true;
    }
    return false;
}

int slime_store_v1_begin_immediate(slime_store_handle_t conn_h, uint64_t deadline_ns, slime_store_handle_t *out_tx) {
    if (!out_tx) return SLIME_DB_ERR_RANGE;
    *out_tx = SLIME_STORE_HANDLE_INVALID;

    void *p = NULL;
    int rc = handle_acquire(conn_h, HK_CONN, &p);
    if (rc != SLIME_DB_OK) return rc;
    v1_conn_t *conn = (v1_conn_t *)p;

    pthread_mutex_lock(&conn->mu);
    clear_conn_err(conn);
    arm_op_deadline(conn, deadline_ns);
    if (conn->active_tx != NULL || !sqlite3_get_autocommit(conn->raw)) {
        set_conn_err(conn, SLIME_DB_ERR_LOCKED, SQLITE_LOCKED, "transaction already active on connection");
        pthread_mutex_unlock(&conn->mu);
        handle_release(conn_h);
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
        pthread_mutex_unlock(&conn->mu);
        handle_release(conn_h);
        return rc;
    }

    uint64_t schema_ver = 0ULL;
    int schema_rc = SLIME_DB_OK;
#ifdef SLIME_STORE_RECORDING
    if (!conn->recorder_cb || !(conn->record_full && conn->record_full())) {
        schema_rc = query_u64_pragma(conn, "PRAGMA schema_version;", &schema_ver);
    }
#else
    schema_rc = query_u64_pragma(conn, "PRAGMA schema_version;", &schema_ver);
#endif

    v1_tx_t *tx = (v1_tx_t *)slime_store_calloc(1, sizeof(*tx));
    if (!tx) {
        exec_pragma_checked(conn, "ROLLBACK;");
        set_conn_err(conn, SLIME_DB_ERR_OTHER, SQLITE_NOMEM, "out of memory");
        pthread_mutex_unlock(&conn->mu);
        handle_release(conn_h);
        return SLIME_DB_ERR_OTHER;
    }
    tx->conn_h = conn_h;
    tx->schema_version = schema_ver;
    rc = handle_alloc(HK_TX, tx, &tx->self_h);
    if (rc != SLIME_DB_OK) {
        exec_pragma_checked(conn, "ROLLBACK;");
        free(tx);
        set_conn_err(conn, rc, SQLITE_NOMEM, "failed to allocate transaction handle");
        pthread_mutex_unlock(&conn->mu);
        handle_release(conn_h);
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
    tx->intent_user = 0ULL;
    if (conn->queries.delta_enabled && !conn->record_full()) begin_delta(conn, tx);
    if (schema_rc == SLIME_DB_OK && conn->recorder_cb && conn->queries.delta_enabled &&
        !(conn->record_full && conn->record_full()) &&
        !version_deny_armed(conn) && conn->queries.user_observed && !conn->queries.stale) {
        tx->user_version = conn->queries.user_version;
        tx->versions_valid = true;
    }
    if (schema_rc != SLIME_DB_OK && conn->recorder_cb) {
        emit_event(conn, SLIME_STORE_EV_RECORD_GAP, SLIME_DB_OP_BEGIN_TX, tx_h, 0ULL,
                   schema_rc, conn->last_sqlite_ext_err, 0u, true, 0ULL, 0ULL, 0ULL,
                   "begin_schema_version_unavailable", NULL, 0u);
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
        int fin_err = finalize_tx_stmts_locked(conn, tx_h);
        int rrc = sqlite3_get_autocommit(conn->raw) ? SLIME_DB_OK : exec_pragma_checked(conn, "ROLLBACK;");
#ifdef SLIME_STORE_RECORDING
        uint8_t outcome = rrc == SLIME_DB_OK ? (uint8_t)SLIME_DB_OUTCOME_ROLLED_BACK : (uint8_t)SLIME_DB_OUTCOME_UNCERTAIN;
        emit_tx_end(conn, tx, SLIME_DB_OP_COMMIT, pre_rc, conn->last_sqlite_ext_err,
                    outcome, 0, "aborted_before_commit");
#endif
        conn->active_tx = NULL;
        conn->active_tx_h = SLIME_STORE_HANDLE_INVALID;
        tx->closed = true;
#ifdef SLIME_STORE_RECORDING
        str_list_free(&tx->captured_tables);
#endif
        pthread_mutex_unlock(&conn->mu);
        handle_finish_close(tx_h);
        free(tx);
        handle_release(conn_h);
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

#ifdef SLIME_STORE_RECORDING
    uint64_t changes = (uint64_t)sqlite3_changes64(conn->raw);
    byte_buf_t commit_snap = {0};
    capture_tx_commit_snapshot(conn, tx, &commit_snap);
    emit_event(conn, SLIME_STORE_EV_TX_COMMIT_INTENT, SLIME_DB_OP_COMMIT, tx_h, 0ULL,
               SLIME_DB_OK, SQLITE_OK, 0u, false, tx->intent_schema, tx->intent_user, changes,
               "commit_intent", commit_snap.data, commit_snap.len);
    release_snapshot(conn, &commit_snap);
#endif

#ifdef SLIME_STORE_FAULT_INJECT
    slime_store_fault_kind_t f = SLIME_STORE_FAULT_NONE;
    if (take_fault(conn, SLIME_DB_OP_COMMIT, &f)) {
        if (f == SLIME_STORE_FAULT_COMMIT_UNCERTAIN_COMMITTED) {
            int crc = exec_pragma_checked(conn, "COMMIT;");
            (void)crc;
            set_conn_err(conn, SLIME_DB_ERR_COMMIT_UNCERTAIN, SQLITE_IOERR_FSYNC,
                         "injected ambiguous commit outcome (committed)");
            emit_tx_end(conn, tx, SLIME_DB_OP_COMMIT, SLIME_DB_ERR_COMMIT_UNCERTAIN,
                        SQLITE_IOERR_FSYNC, SLIME_DB_OUTCOME_UNCERTAIN, changes, "commit_uncertain");
            conn->active_tx = NULL;
            conn->active_tx_h = SLIME_STORE_HANDLE_INVALID;
            tx->closed = true;
#ifdef SLIME_STORE_RECORDING
            str_list_free(&tx->captured_tables);
#endif
            pthread_mutex_unlock(&conn->mu);
            handle_finish_close(tx_h);
            free(tx);
            handle_release(conn_h);
            return SLIME_DB_ERR_COMMIT_UNCERTAIN;
        }
        if (f == SLIME_STORE_FAULT_COMMIT_UNCERTAIN_ROLLED_BACK) {
            (void)exec_pragma_checked(conn, "ROLLBACK;");
            set_conn_err(conn, SLIME_DB_ERR_COMMIT_UNCERTAIN, SQLITE_IOERR_FSYNC,
                         "injected ambiguous commit outcome (rolled back)");
            emit_tx_end(conn, tx, SLIME_DB_OP_COMMIT, SLIME_DB_ERR_COMMIT_UNCERTAIN,
                        SQLITE_IOERR_FSYNC, SLIME_DB_OUTCOME_UNCERTAIN, changes, "commit_uncertain");
            conn->active_tx = NULL;
            conn->active_tx_h = SLIME_STORE_HANDLE_INVALID;
            tx->closed = true;
#ifdef SLIME_STORE_RECORDING
            str_list_free(&tx->captured_tables);
#endif
            pthread_mutex_unlock(&conn->mu);
            handle_finish_close(tx_h);
            free(tx);
            handle_release(conn_h);
            return SLIME_DB_ERR_COMMIT_UNCERTAIN;
        }
        /* Re-arm non-uncertain fault via direct mapping and roll back cleanly. */
        int ferr = SLIME_DB_ERR_OTHER;
        int fext = SQLITE_ERROR;
        if (f == SLIME_STORE_FAULT_BUSY) { ferr = SLIME_DB_ERR_BUSY; fext = SQLITE_BUSY; }
        else if (f == SLIME_STORE_FAULT_FULL) { ferr = SLIME_DB_ERR_NO_SPACE; fext = SQLITE_FULL; }
        else if (f == SLIME_STORE_FAULT_IOERR) { ferr = SLIME_DB_ERR_IO; fext = SQLITE_IOERR_FSYNC; }
        else if (f == SLIME_STORE_FAULT_SCHEMA_MISMATCH) { ferr = SLIME_DB_ERR_SCHEMA_MISMATCH; fext = SQLITE_SCHEMA; }
        int rrc = sqlite3_get_autocommit(conn->raw) ? SLIME_DB_OK : exec_pragma_checked(conn, "ROLLBACK;");
        if (rrc != SLIME_DB_OK) {
            ferr = SLIME_DB_ERR_COMMIT_UNCERTAIN;
            fext = conn->last_sqlite_ext_err;
        }
        set_conn_err(conn, ferr, fext, "injected commit failure");
        emit_tx_end(conn, tx, SLIME_DB_OP_COMMIT, ferr, fext,
                    rrc == SLIME_DB_OK ? SLIME_DB_OUTCOME_ROLLED_BACK : SLIME_DB_OUTCOME_UNCERTAIN,
                    changes, "commit_fault_rollback");
        conn->active_tx = NULL;
        conn->active_tx_h = SLIME_STORE_HANDLE_INVALID;
        tx->closed = true;
#ifdef SLIME_STORE_RECORDING
        str_list_free(&tx->captured_tables);
#endif
        pthread_mutex_unlock(&conn->mu);
        handle_finish_close(tx_h);
        free(tx);
        handle_release(conn_h);
        return ferr;
    }
#endif

    rc = exec_pragma_checked(conn, "COMMIT;");
    uint8_t outcome = SLIME_DB_OUTCOME_COMMITTED;
    if (rc != SLIME_DB_OK) {
        int saved_err = rc;
        int saved_ext = conn->last_sqlite_ext_err;
        if (sqlite3_get_autocommit(conn->raw)) {
            /* SQLite ended the transaction on error (e.g. IOERR/FULL): durability is ambiguous. */
            outcome = SLIME_DB_OUTCOME_UNCERTAIN;
            rc = SLIME_DB_ERR_COMMIT_UNCERTAIN;
        } else {
            int rrc = exec_pragma_checked(conn, "ROLLBACK;");
            if (rrc != SLIME_DB_OK) {
                outcome = SLIME_DB_OUTCOME_UNCERTAIN;
                rc = SLIME_DB_ERR_COMMIT_UNCERTAIN;
            } else {
                outcome = SLIME_DB_OUTCOME_ROLLED_BACK;
                rc = saved_err;
                conn->last_db_err = saved_err;
                conn->last_sqlite_ext_err = saved_ext;
            }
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
    emit_tx_end(conn, tx, SLIME_DB_OP_COMMIT, rc, conn->last_sqlite_ext_err, outcome, changes,
                outcome == SLIME_DB_OUTCOME_COMMITTED ? "committed" :
                (outcome == SLIME_DB_OUTCOME_ROLLED_BACK ? "rolled_back" : "uncertain"));

    conn->active_tx = NULL;
    conn->active_tx_h = SLIME_STORE_HANDLE_INVALID;
    tx->closed = true;
#ifdef SLIME_STORE_RECORDING
    str_list_free(&tx->captured_tables);
#endif
    pthread_mutex_unlock(&conn->mu);

    if (outcome == SLIME_DB_OUTCOME_COMMITTED) {
        fire_barrier(conn, tx_h, "after_commit");
    }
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
    int fin_err = finalize_tx_stmts_locked(conn, tx_h);
    int rrc = sqlite3_get_autocommit(conn->raw) ? SLIME_DB_OK : exec_pragma_checked(conn, "ROLLBACK;");
#ifdef SLIME_STORE_RECORDING
    uint8_t outcome = rrc == SLIME_DB_OK ? (uint8_t)SLIME_DB_OUTCOME_ROLLED_BACK : (uint8_t)SLIME_DB_OUTCOME_UNCERTAIN;
    /* A clean rollback without DDL, pragma writes, or staleness cannot change
     * user_version; external writers still invalidate it via data_version. */
    if (outcome != SLIME_DB_OUTCOME_ROLLED_BACK || tx->reconcile || tx->saw_pragma_write || conn->queries.stale) {
        conn->queries.user_observed = false;
    }
    emit_tx_end(conn, tx, SLIME_DB_OP_ROLLBACK, rrc, conn->last_sqlite_ext_err,
                outcome, 0, "rollback");
#endif
    conn->active_tx = NULL;
    conn->active_tx_h = SLIME_STORE_HANDLE_INVALID;
    tx->closed = true;
#ifdef SLIME_STORE_RECORDING
    str_list_free(&tx->captured_tables);
#endif
    pthread_mutex_unlock(&conn->mu);
    handle_finish_close(tx_h);
    free(tx);
    handle_release(conn_h);
    return rrc != SLIME_DB_OK ? rrc : fin_err;
}
