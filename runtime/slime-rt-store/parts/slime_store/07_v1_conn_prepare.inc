
/* ============================================================================
 * Connection, Statement, ResultSet, and Transaction operations
 * ============================================================================ */

static int exec_pragma_checked(v1_conn_t *conn, const char *sql) {
    char *errmsg = NULL;
    int rc = sqlite3_exec(conn->raw, sql, NULL, NULL, &errmsg);
    if (rc != SQLITE_OK) {
        int mapped = map_sqlite_err(sqlite3_extended_errcode(conn->raw), conn->op_hit_deadline,
                                    atomic_load(&conn->cancelled));
        set_conn_err(conn, mapped, sqlite3_extended_errcode(conn->raw), errmsg ? errmsg : sqlite3_errmsg(conn->raw));
        if (errmsg) sqlite3_free(errmsg);
        return mapped;
    }
    if (errmsg) sqlite3_free(errmsg);
    return SLIME_DB_OK;
}

static int verify_journal_mode(v1_conn_t *conn) {
    sqlite3_stmt *s = NULL;
    int rc = sqlite3_prepare_v2(conn->raw, "PRAGMA journal_mode=WAL;", -1, &s, NULL);
    if (rc != SQLITE_OK) return record_sqlite_err(conn, rc);
    rc = sqlite3_step(s);
    if (rc != SQLITE_ROW) {
        int mapped = record_sqlite_err(conn, rc);
        sqlite3_finalize(s);
        return mapped;
    }
    const char *mode = (const char *)sqlite3_column_text(s, 0);
    bool ok = conn->is_memory ? ascii_eq_ci(mode, "memory") : ascii_eq_ci(mode, "wal");
    int frc = sqlite3_finalize(s);
    if (frc != SQLITE_OK) return record_sqlite_err(conn, frc);
    if (!ok) {
        set_conn_err(conn, SLIME_DB_ERR_IO, SQLITE_IOERR, "failed to enable WAL journal mode");
        return SLIME_DB_ERR_IO;
    }
    return SLIME_DB_OK;
}

static void stmt_list_add(v1_conn_t *conn, v1_stmt_t *stmt) {
    stmt->prev = NULL;
    stmt->next = conn->stmts_head;
    if (conn->stmts_head) conn->stmts_head->prev = stmt;
    conn->stmts_head = stmt;
    conn->active_stmts += 1u;
}

static void stmt_list_remove(v1_conn_t *conn, v1_stmt_t *stmt) {
    if (stmt->prev) stmt->prev->next = stmt->next;
    else if (conn->stmts_head == stmt) conn->stmts_head = stmt->next;
    if (stmt->next) stmt->next->prev = stmt->prev;
    stmt->prev = NULL;
    stmt->next = NULL;
    if (conn->active_stmts > 0u) conn->active_stmts -= 1u;
}

static int finalize_stmt_inner(v1_conn_t *conn, v1_stmt_t *stmt) {
    int rc = SLIME_DB_OK;
    if (stmt->raw) {
        int src = sqlite3_finalize(stmt->raw);
        stmt->raw = NULL;
        if (src != SQLITE_OK) {
            rc = record_sqlite_err(conn, src);
        }
    }
    stmt->closed = true;
    col_meta_release(stmt->col_meta);
    stmt->col_meta = NULL;
    stmt_list_remove(conn, stmt);
#ifdef SLIME_STORE_RECORDING
    str_list_free(&stmt->touched_tables);
#endif
    return rc;
}

static int cleanup_stmt_locked(v1_conn_t *conn, v1_stmt_t *stmt) {
    int rc = finalize_stmt_inner(conn, stmt);
    emit_event(conn, SLIME_STORE_EV_HANDLE_CLOSE, SLIME_DB_OP_FINALIZE, stmt->tx_h, stmt->self_h,
               rc, conn->last_sqlite_ext_err, 0, false, 0, 0, 0, "stmt", NULL, 0);
    return rc;
}

/* Every cell is initialized before cleanup can observe it. Destroying a row
 * frees only buffers recorded as TEXT/BLOB in that cell and then clears the
 * cell, so a second cleanup pass cannot double-free it. This handles both the
 * inline cell storage and a heap-allocated row. */
static void row_cells_init(owned_cell_t *row, uint32_t col_count) {
    if (row && col_count > 0u) memset(row, 0, (size_t)col_count * sizeof(*row));
}

static void row_cells_destroy(owned_cell_t *row, uint32_t col_count) {
    if (!row) return;
    for (uint32_t c = 0u; c < col_count; ++c) {
        if (row[c].type == SLIME_DB_VAL_TEXT || row[c].type == SLIME_DB_VAL_BLOB) {
            free(row[c].v.bytes.ptr);
        }
        row[c] = (owned_cell_t){0};
    }
}

/* Partial-row destruction for inline and allocated storage. The cell struct
 * records ownership of each TEXT/BLOB buffer, so freeing is exactly once. */
static void row_destroy(owned_cell_t *row, uint32_t col_count, bool inline_storage) {
    if (!row) return;
    row_cells_destroy(row, col_count);
    if (!inline_storage) free(row);
}

static void rows_free_inner(v1_rows_t *r) {
    if (!r) return;
    if (r->rows) {
        for (uint32_t i = 0u; i < r->row_count; ++i) {
            owned_cell_t *row = r->rows[i];
            row_destroy(row, r->col_count, row == r->inline_cells);
        }
        if (r->rows != r->inline_rows) free(r->rows);
    }
    col_meta_release(r->col_meta);
    free(r);
}

int slime_store_v1_open(const char *path, uint64_t busy_deadline_ns, slime_store_handle_t *out_conn) {
    if (!path || path[0] == '\0' || !out_conn) return SLIME_DB_ERR_INVALID_SQL;
    *out_conn = SLIME_STORE_HANDLE_INVALID;

    v1_conn_t *conn = (v1_conn_t *)slime_store_calloc(1, sizeof(*conn));
    if (!conn) return SLIME_DB_ERR_OTHER;
    if (pthread_mutex_init(&conn->mu, NULL) != 0) {
        free(conn);
        return SLIME_DB_ERR_OTHER;
    }
    conn->is_memory = strcmp(path, ":memory:") == 0;
    conn->busy_timeout_ms = SLIME_DEFAULT_BUSY_TIMEOUT_MS;
    conn->conn_deadline_ns = busy_deadline_ns;
    atomic_init(&conn->cancelled, false);
    arm_op_deadline(conn, busy_deadline_ns);

    int rc = sqlite3_open_v2(
        path,
        &conn->raw,
        SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE | SQLITE_OPEN_NOMUTEX,
        NULL
    );
    if (rc != SQLITE_OK) {
        int mapped = map_sqlite_err(conn->raw ? sqlite3_extended_errcode(conn->raw) : rc, false, false);
        if (conn->raw) sqlite3_close(conn->raw);
        pthread_mutex_destroy(&conn->mu);
        free(conn);
        return mapped;
    }

    sqlite3_extended_result_codes(conn->raw, 1);
    atomic_init(&conn->raw_atomic, conn->raw);
    sqlite3_busy_handler(conn->raw, slime_busy_cb, conn);
    sqlite3_progress_handler(conn->raw, 1000, slime_progress_cb, conn);

    if ((rc = verify_journal_mode(conn)) != SLIME_DB_OK ||
        (rc = exec_pragma_checked(conn, "PRAGMA synchronous = FULL;")) != SLIME_DB_OK ||
        (rc = exec_pragma_checked(conn, "PRAGMA foreign_keys = ON;")) != SLIME_DB_OK) {
        sqlite3_close(conn->raw);
        pthread_mutex_destroy(&conn->mu);
        free(conn);
        return rc;
    }

    uint64_t sync_mode = 0ULL, fk_mode = 0ULL;
    if ((rc = query_u64_pragma(conn, "PRAGMA synchronous;", &sync_mode)) != SLIME_DB_OK ||
        (rc = query_u64_pragma(conn, "PRAGMA foreign_keys;", &fk_mode)) != SLIME_DB_OK ||
        sync_mode != 2ULL || fk_mode != 1ULL) {
        sqlite3_close(conn->raw);
        pthread_mutex_destroy(&conn->mu);
        free(conn);
        return rc != SLIME_DB_OK ? rc : SLIME_DB_ERR_IO;
    }

    rc = handle_alloc(HK_CONN, conn, &conn->self_h);
    if (rc != SLIME_DB_OK) {
        sqlite3_close(conn->raw);
        pthread_mutex_destroy(&conn->mu);
        free(conn);
        return rc;
    }
    *out_conn = conn->self_h;
    emit_event(conn, SLIME_STORE_EV_HANDLE_OPEN, SLIME_DB_OP_OPEN, 0ULL, 0ULL,
               SLIME_DB_OK, SQLITE_OK, 0u, false, 0ULL, 0ULL, 0ULL, "conn", NULL, 0u);
    return SLIME_DB_OK;
}

int slime_store_v1_close(slime_store_handle_t conn_h) {
    void *p = NULL;
    int rc = handle_begin_close(conn_h, HK_CONN, &p);
    if (rc != SLIME_DB_OK) return rc;
    v1_conn_t *conn = (v1_conn_t *)p;
    pthread_mutex_lock(&conn->mu);
    if (conn->active_stmts > 0u || conn->active_tx != NULL) {
        set_conn_err(conn, SLIME_DB_ERR_ACTIVE_STMTS, SQLITE_BUSY,
                     "cannot close connection with active statements or transaction");
        pthread_mutex_unlock(&conn->mu);
        handle_abort_close(conn_h);
        return SLIME_DB_ERR_ACTIVE_STMTS;
    }
    release_record_queries(conn);
    int crc = sqlite3_close(conn->raw);
    if (crc != SQLITE_OK) {
        int mapped = record_sqlite_err(conn, crc);
        pthread_mutex_unlock(&conn->mu);
        handle_abort_close(conn_h);
        return mapped;
    }
    conn->raw = NULL;
    atomic_store(&conn->raw_atomic, NULL);
    emit_event(conn, SLIME_STORE_EV_HANDLE_CLOSE, SLIME_DB_OP_CLOSE, 0ULL, 0ULL,
               SLIME_DB_OK, SQLITE_OK, 0u, false, 0ULL, 0ULL, 0ULL, "conn", NULL, 0u);
    pthread_mutex_unlock(&conn->mu);
    pthread_mutex_destroy(&conn->mu);
    handle_finish_close(conn_h);
    free(conn);
    return SLIME_DB_OK;
}

int slime_store_v1_close_cleanup(
    slime_store_handle_t conn_h,
    uint32_t *out_finalized_stmts,
    bool *out_rolled_back_tx
) {
    if (out_finalized_stmts) *out_finalized_stmts = 0u;
    if (out_rolled_back_tx) *out_rolled_back_tx = false;

    void *p = NULL;
    int rc = handle_begin_close(conn_h, HK_CONN, &p);
    if (rc != SLIME_DB_OK) return rc;
    v1_conn_t *conn = (v1_conn_t *)p;

    int first_err = SLIME_DB_OK;
    uint32_t fin_count = 0u;
    bool did_rollback = false;

    /* Finalize all remaining statements belonging to this connection. */
    while (true) {
        pthread_mutex_lock(&conn->mu);
        v1_stmt_t *s = conn->stmts_head;
        slime_store_handle_t sh = s ? s->self_h : SLIME_STORE_HANDLE_INVALID;
        pthread_mutex_unlock(&conn->mu);
        if (!s) break;
        void *sp = NULL;
        if (handle_begin_close(sh, HK_STMT, &sp) == SLIME_DB_OK) {
            pthread_mutex_lock(&conn->mu);
            int frc = cleanup_stmt_locked(conn, (v1_stmt_t *)sp);
            if (frc != SLIME_DB_OK && first_err == SLIME_DB_OK) first_err = frc;
            fin_count += 1u;
            pthread_mutex_unlock(&conn->mu);
            handle_finish_close(sh);
            free(sp);
        }
    }

    /* Roll back any uncommitted active transaction. */
    pthread_mutex_lock(&conn->mu);
    slime_store_handle_t tx_h = conn->active_tx_h;
    pthread_mutex_unlock(&conn->mu);
    if (tx_h != SLIME_STORE_HANDLE_INVALID) {
        void *tp = NULL;
        if (handle_begin_close(tx_h, HK_TX, &tp) == SLIME_DB_OK) {
            v1_tx_t *tx = (v1_tx_t *)tp;
            pthread_mutex_lock(&conn->mu);
            int rrc = SLIME_DB_OK;
            if (conn->raw && !sqlite3_get_autocommit(conn->raw)) {
                rrc = exec_pragma_checked(conn, "ROLLBACK;");
                did_rollback = (rrc == SLIME_DB_OK);
                if (rrc != SLIME_DB_OK && first_err == SLIME_DB_OK) first_err = rrc;
            }
            emit_tx_end(conn, tx, SLIME_DB_OP_ROLLBACK, rrc, conn->last_sqlite_ext_err,
                        did_rollback ? SLIME_DB_OUTCOME_ROLLED_BACK : SLIME_DB_OUTCOME_UNCERTAIN,
                        0, "cleanup_rollback");
            conn->active_tx = NULL;
            conn->active_tx_h = SLIME_STORE_HANDLE_INVALID;
            tx->closed = true;
#ifdef SLIME_STORE_RECORDING
            str_list_free(&tx->captured_tables);
#endif
            pthread_mutex_unlock(&conn->mu);
            handle_finish_close(tx_h);
            free(tx);
        }
    }

    pthread_mutex_lock(&conn->mu);
    if (conn->raw) {
        release_record_queries(conn);
        int crc = sqlite3_close(conn->raw);
        if (crc != SQLITE_OK) {
            int mapped = record_sqlite_err(conn, crc);
            if (first_err == SLIME_DB_OK) first_err = mapped;
            /* Release handle unconditionally only if SQLite freed cleanly; otherwise v2 prevents leak. */
            sqlite3_close_v2(conn->raw);
        }
        conn->raw = NULL;
        atomic_store(&conn->raw_atomic, NULL);
    }
    emit_event(conn, SLIME_STORE_EV_HANDLE_CLOSE, SLIME_DB_OP_CLOSE, 0ULL, 0ULL,
               first_err, conn->last_sqlite_ext_err, 0u, false, 0ULL, 0ULL, 0ULL, "conn_cleanup", NULL, 0u);
    pthread_mutex_unlock(&conn->mu);
    pthread_mutex_destroy(&conn->mu);
    handle_finish_close(conn_h);
    free(conn);

    if (out_finalized_stmts) *out_finalized_stmts = fin_count;
    if (out_rolled_back_tx) *out_rolled_back_tx = did_rollback;
    return first_err;
}

int slime_store_v1_set_busy_deadline(slime_store_handle_t conn_h, uint64_t deadline_ns) {
    void *p = NULL;
    int rc = handle_acquire(conn_h, HK_CONN, &p);
    if (rc != SLIME_DB_OK) return rc;
    v1_conn_t *conn = (v1_conn_t *)p;
    pthread_mutex_lock(&conn->mu);
    conn->conn_deadline_ns = deadline_ns;
    clear_conn_err(conn);
    emit_event(conn, SLIME_STORE_EV_CAP_CALL, SLIME_DB_OP_SET_BUSY_DEADLINE, conn->active_tx_h, 0ULL,
               SLIME_DB_OK, SQLITE_OK, 0u, false, 0ULL, 0ULL, deadline_ns, "set_busy_deadline", NULL, 0u);
    pthread_mutex_unlock(&conn->mu);
    handle_release(conn_h);
    return SLIME_DB_OK;
}

int slime_store_v1_set_busy_timeout_ms(slime_store_handle_t conn_h, uint32_t timeout_ms) {
    void *p = NULL;
    int rc = handle_acquire(conn_h, HK_CONN, &p);
    if (rc != SLIME_DB_OK) return rc;
    v1_conn_t *conn = (v1_conn_t *)p;
    pthread_mutex_lock(&conn->mu);
    conn->busy_timeout_ms = timeout_ms;
    pthread_mutex_unlock(&conn->mu);
    handle_release(conn_h);
    return SLIME_DB_OK;
}

int slime_store_v1_set_cancelled(slime_store_handle_t conn_h, bool cancelled) {
    void *p = NULL;
    int rc = handle_acquire(conn_h, HK_CONN, &p);
    if (rc != SLIME_DB_OK) return rc;
    v1_conn_t *conn = (v1_conn_t *)p;
    atomic_store(&conn->cancelled, cancelled);
    if (cancelled) {
        /* Interrupt immediately without blocking on conn->mu; handle_acquire guarantees conn->raw stays open. */
        sqlite3 *raw = atomic_load(&conn->raw_atomic);
        if (raw) sqlite3_interrupt(raw);
#ifdef SLIME_STORE_RECORDING
        pthread_mutex_lock(&conn->mu);
        emit_event(conn, SLIME_STORE_EV_CANCEL, 0u, conn->active_tx_h, 0ULL,
                   SLIME_DB_ERR_CANCELLED, SQLITE_INTERRUPT, 0u, false, 0ULL, 0ULL, 0ULL, "cancel", NULL, 0u);
        pthread_mutex_unlock(&conn->mu);
#endif
    }
    handle_release(conn_h);
    return SLIME_DB_OK;
}

int slime_store_v1_schema_version(slime_store_handle_t conn_h, uint64_t *out_version) {
    if (!out_version) return SLIME_DB_ERR_RANGE;
    void *p = NULL;
    int rc = handle_acquire(conn_h, HK_CONN, &p);
    if (rc != SLIME_DB_OK) return rc;
    v1_conn_t *conn = (v1_conn_t *)p;
    pthread_mutex_lock(&conn->mu);
    clear_conn_err(conn);
    rc = apply_non_commit_fault(conn, SLIME_DB_OP_SCHEMA_VERSION);
    if (rc == SLIME_DB_OK) {
        rc = query_u64_pragma(conn, "PRAGMA schema_version;", out_version);
    }
    emit_event(conn, SLIME_STORE_EV_CAP_CALL, SLIME_DB_OP_SCHEMA_VERSION, conn->active_tx_h, 0ULL,
               rc, conn->last_sqlite_ext_err, 0u, false, rc == SLIME_DB_OK ? *out_version : 0ULL, 0ULL, 0ULL,
               "schema_version", NULL, 0u);
    pthread_mutex_unlock(&conn->mu);
    handle_release(conn_h);
    return rc;
}

int slime_store_v1_user_version(slime_store_handle_t conn_h, uint64_t *out_version) {
    if (!out_version) return SLIME_DB_ERR_RANGE;
    void *p = NULL;
    int rc = handle_acquire(conn_h, HK_CONN, &p);
    if (rc != SLIME_DB_OK) return rc;
    v1_conn_t *conn = (v1_conn_t *)p;
    pthread_mutex_lock(&conn->mu);
    clear_conn_err(conn);
    rc = query_u64_pragma(conn, "PRAGMA user_version;", out_version);
    pthread_mutex_unlock(&conn->mu);
    handle_release(conn_h);
    return rc;
}

int slime_store_v1_set_expected_schema_version(slime_store_handle_t conn_h, bool enabled, uint64_t expected) {
    void *p = NULL;
    int rc = handle_acquire(conn_h, HK_CONN, &p);
    if (rc != SLIME_DB_OK) return rc;
    v1_conn_t *conn = (v1_conn_t *)p;
    pthread_mutex_lock(&conn->mu);
    conn->expect_schema_ver = enabled;
    conn->expected_schema_ver = expected;
    pthread_mutex_unlock(&conn->mu);
    handle_release(conn_h);
    return SLIME_DB_OK;
}

int slime_store_v1_active_stmts(slime_store_handle_t conn_h, uint32_t *out_count) {
    if (!out_count) return SLIME_DB_ERR_RANGE;
    void *p = NULL;
    int rc = handle_acquire(conn_h, HK_CONN, &p);
    if (rc != SLIME_DB_OK) return rc;
    v1_conn_t *conn = (v1_conn_t *)p;
    pthread_mutex_lock(&conn->mu);
    *out_count = conn->active_stmts;
    pthread_mutex_unlock(&conn->mu);
    handle_release(conn_h);
    return SLIME_DB_OK;
}

int slime_store_v1_active_tx(slime_store_handle_t conn_h, slime_store_handle_t *out_tx) {
    if (!out_tx) return SLIME_DB_ERR_RANGE;
    void *p = NULL;
    int rc = handle_acquire(conn_h, HK_CONN, &p);
    if (rc != SLIME_DB_OK) return rc;
    v1_conn_t *conn = (v1_conn_t *)p;
    pthread_mutex_lock(&conn->mu);
    *out_tx = conn->active_tx_h;
    pthread_mutex_unlock(&conn->mu);
    handle_release(conn_h);
    return SLIME_DB_OK;
}

int slime_store_v1_last_error(
    slime_store_handle_t conn_h,
    int *out_db_err,
    int *out_sqlite_ext_err,
    char *out_msg,
    size_t msg_cap
) {
    void *p = NULL;
    int rc = handle_acquire(conn_h, HK_CONN, &p);
    if (rc != SLIME_DB_OK) return rc;
    v1_conn_t *conn = (v1_conn_t *)p;
    pthread_mutex_lock(&conn->mu);
    if (out_db_err) *out_db_err = conn->last_db_err;
    if (out_sqlite_ext_err) *out_sqlite_ext_err = conn->last_sqlite_ext_err;
    if (out_msg && msg_cap > 0u) {
        size_t n = strlen(conn->last_err_msg);
        if (n >= msg_cap) n = msg_cap - 1u;
        memcpy(out_msg, conn->last_err_msg, n);
        out_msg[n] = '\0';
    }
    pthread_mutex_unlock(&conn->mu);
    handle_release(conn_h);
    return SLIME_DB_OK;
}

#ifdef SLIME_STORE_RECORDING
static int exec_sql_recorded_locked(v1_conn_t *conn, const char *sql, uint64_t *out_changes) {
    const char *cursor = sql;
    uint64_t total_changes = 0ULL;
    while (cursor && !sql_tail_is_empty(cursor)) {
        v1_stmt_t tmp;
        memset(&tmp, 0, sizeof(tmp));
        conn->preparing_stmt = &tmp;
        const char *tail = NULL;
        int prc = sqlite3_prepare_v2(conn->raw, cursor, -1, &tmp.raw, &tail);
        conn->preparing_stmt = NULL;
        if (prc != SQLITE_OK) {
            int mapped = record_sqlite_err(conn, prc);
            if (conn->active_tx) {
                conn->active_tx->prestate_incomplete = true;
                emit_event(conn, SLIME_STORE_EV_RECORD_GAP, SLIME_DB_OP_EXEC, conn->active_tx_h, 0ULL,
                           mapped, conn->last_sqlite_ext_err, 0u, true, conn->active_tx->schema_version,
                           0ULL, 0ULL, "exec_sql_prepare_failed", NULL, 0u);
            }
            str_list_free(&tmp.touched_tables);
            return mapped;
        }
        if (!tmp.raw) {
            str_list_free(&tmp.touched_tables);
            break;
        }
        if (conn->active_tx) {
            if (tmp.saw_ddl) {
                conn->active_tx->reconcile = true;
                conn->active_tx->prestate_incomplete = true;
                emit_event(conn, SLIME_STORE_EV_RECORD_GAP, SLIME_DB_OP_EXEC, conn->active_tx_h, 0ULL,
                           SLIME_DB_OK, SQLITE_OK, 0u, true, conn->active_tx->schema_version,
                           0ULL, 0ULL, "exec_sql_ddl_in_tx", NULL, 0u);
            } else {
                capture_stmt_prestate(conn, &tmp);
            }
        } else if (tmp.saw_pragma_write) {
            conn->queries.user_observed = false;
        }
        if (conn->active_tx && tmp.saw_pragma_write) {
            conn->active_tx->saw_pragma_write = true;
        }
        bool is_ro = sqlite3_stmt_readonly(tmp.raw) != 0;
        sqlite3_int64 before = changes_before_statement(conn);
        int src;
        do {
            src = sqlite3_step(tmp.raw);
        } while (src == SQLITE_ROW);
        check_unmanaged_write(conn, &tmp, before, src);
        int frc = sqlite3_finalize(tmp.raw);
        tmp.raw = NULL;
        str_list_free(&tmp.touched_tables);
        if (src != SQLITE_DONE) {
            if (conn->active_tx) conn->active_tx->reconcile = true;
            return record_sqlite_err(conn, src);
        }
        if (frc != SQLITE_OK) {
            return record_sqlite_err(conn, frc);
        }
        if (!is_ro) {
            total_changes += (uint64_t)sqlite3_changes64(conn->raw);
        }
        cursor = tail;
    }
    if (out_changes) *out_changes = total_changes;
    return SLIME_DB_OK;
}
#endif

int slime_store_v1_exec_sql(
    slime_store_handle_t conn_h,
    const char *sql,
    uint64_t deadline_ns,
    uint64_t *out_changes
) {
    if (!sql || sql[0] == '\0') return SLIME_DB_ERR_INVALID_SQL;
    if (out_changes) *out_changes = 0ULL;
    void *p = NULL;
    int rc = handle_acquire(conn_h, HK_CONN, &p);
    if (rc != SLIME_DB_OK) return rc;
    v1_conn_t *conn = (v1_conn_t *)p;
    pthread_mutex_lock(&conn->mu);
    clear_conn_err(conn);
    arm_op_deadline(conn, deadline_ns);
    rc = check_cancel_or_deadline(conn);
    if (rc == SLIME_DB_OK) rc = apply_non_commit_fault(conn, SLIME_DB_OP_EXEC);
    uint64_t changes = 0ULL;
    if (rc == SLIME_DB_OK) {
#ifdef SLIME_STORE_RECORDING
        if (conn->recorder_cb) {
            rc = exec_sql_recorded_locked(conn, sql, &changes);
        } else {
            rc = exec_pragma_checked(conn, sql);
            if (rc == SLIME_DB_OK) changes = (uint64_t)sqlite3_changes64(conn->raw);
        }
        emit_event(conn, SLIME_STORE_EV_CAP_CALL, SLIME_DB_OP_EXEC, conn->active_tx_h, 0ULL,
                   rc, conn->last_sqlite_ext_err, 0u, false, 0ULL, 0ULL, changes, sql, NULL, 0u);
#else
        rc = exec_pragma_checked(conn, sql);
        if (rc == SLIME_DB_OK) changes = (uint64_t)sqlite3_changes64(conn->raw);
#endif
        if (rc == SLIME_DB_OK && out_changes) *out_changes = changes;
    }
    pthread_mutex_unlock(&conn->mu);
    handle_release(conn_h);
    return rc;
}

int slime_store_v1_prepare(slime_store_handle_t conn_h, const char *sql, slime_store_handle_t *out_stmt) {
    if (!sql || sql[0] == '\0' || !out_stmt) return SLIME_DB_ERR_INVALID_SQL;
    *out_stmt = SLIME_STORE_HANDLE_INVALID;

    void *p = NULL;
    int rc = handle_acquire(conn_h, HK_CONN, &p);
    if (rc != SLIME_DB_OK) return rc;
    v1_conn_t *conn = (v1_conn_t *)p;

    pthread_mutex_lock(&conn->mu);
    clear_conn_err(conn);
    arm_op_deadline(conn, 0ULL);
    rc = check_cancel_or_deadline(conn);
    if (rc == SLIME_DB_OK) rc = apply_non_commit_fault(conn, SLIME_DB_OP_PREPARE);
    if (rc != SLIME_DB_OK) {
        pthread_mutex_unlock(&conn->mu);
        handle_release(conn_h);
        return rc;
    }

    v1_stmt_t *stmt = (v1_stmt_t *)slime_store_calloc(1, sizeof(*stmt));
    if (!stmt) {
        set_conn_err(conn, SLIME_DB_ERR_OTHER, SQLITE_NOMEM, "out of memory");
        pthread_mutex_unlock(&conn->mu);
        handle_release(conn_h);
        return SLIME_DB_ERR_OTHER;
    }
    stmt->conn_h = conn_h;
    stmt->tx_h = conn->active_tx_h;
#ifdef SLIME_STORE_RECORDING
    /* The authorizer only observes tables at prepare time. A statement
     * prepared before recording can outlive attachment of the recorder. */
    stmt->tables_incomplete = !conn->recorder_cb;
    conn->preparing_stmt = stmt;
#endif
    const char *tail = NULL;
    int prc = sqlite3_prepare_v2(conn->raw, sql, -1, &stmt->raw, &tail);
#ifdef SLIME_STORE_RECORDING
    conn->preparing_stmt = NULL;
#endif
    if (prc != SQLITE_OK) {
        int mapped = record_sqlite_err(conn, prc);
#ifdef SLIME_STORE_RECORDING
        str_list_free(&stmt->touched_tables);
#endif
        free(stmt);
        pthread_mutex_unlock(&conn->mu);
        handle_release(conn_h);
        return mapped;
    }
    if (!stmt->raw || !sql_tail_is_empty(tail)) {
        bool was_empty = (stmt->raw == NULL);
        if (stmt->raw) sqlite3_finalize(stmt->raw);
#ifdef SLIME_STORE_RECORDING
        str_list_free(&stmt->touched_tables);
#endif
        free(stmt);
        set_conn_err(conn, SLIME_DB_ERR_INVALID_SQL, SQLITE_ERROR,
                     was_empty ? "empty SQL statement" : "multiple SQL statements not allowed in prepare");
        pthread_mutex_unlock(&conn->mu);
        handle_release(conn_h);
        return SLIME_DB_ERR_INVALID_SQL;
    }

    rc = handle_alloc(HK_STMT, stmt, &stmt->self_h);
    if (rc != SLIME_DB_OK) {
        sqlite3_finalize(stmt->raw);
#ifdef SLIME_STORE_RECORDING
        str_list_free(&stmt->touched_tables);
#endif
        free(stmt);
        pthread_mutex_unlock(&conn->mu);
        handle_release(conn_h);
        return rc;
    }
    stmt_list_add(conn, stmt);
    *out_stmt = stmt->self_h;
    emit_event(conn, SLIME_STORE_EV_HANDLE_OPEN, SLIME_DB_OP_PREPARE, stmt->tx_h, stmt->self_h,
               SLIME_DB_OK, SQLITE_OK, 0u, false, 0ULL, 0ULL, 0ULL, sql, NULL, 0u);
    pthread_mutex_unlock(&conn->mu);
    handle_release(conn_h);
    return SLIME_DB_OK;
}
