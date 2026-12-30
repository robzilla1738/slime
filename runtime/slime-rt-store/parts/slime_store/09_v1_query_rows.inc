
static bool query_inject_sqlite(v1_conn_t *conn) {
#ifdef SLIME_STORE_FAULT_INJECT
    if (test_fault_serial(&g_test_sqlite_serial, &g_test_sqlite_fail_at)) {
        set_conn_err(conn, SLIME_DB_ERR_OTHER, SQLITE_NOMEM, "injected SQLite call failure");
        return true;
    }
#else
    (void)conn;
#endif
    return false;
}

static int query_col_name(v1_conn_t *conn, sqlite3_stmt *raw, uint32_t col, const char **out_name) {
    if (query_inject_sqlite(conn)) return SLIME_DB_ERR_OTHER;
    const char *name = sqlite3_column_name(raw, (int)col);
    if (!name) {
        set_conn_err(conn, SLIME_DB_ERR_OTHER, SQLITE_NOMEM, "column name unavailable");
        return SLIME_DB_ERR_OTHER;
    }
    *out_name = name;
    return SLIME_DB_OK;
}

static int query_col_meta(
    v1_conn_t *conn, v1_stmt_t *stmt, uint32_t col_count, v1_col_meta_t **out_meta, bool *out_owned
) {
    v1_col_meta_t *meta = stmt->col_meta;
    bool match = meta && meta->col_count == col_count;
    for (uint32_t c = 0u; match && c < col_count; ++c) {
        const char *name = NULL;
        int rc = query_col_name(conn, stmt->raw, c, &name);
        if (rc != SLIME_DB_OK) return rc;
        size_t n = strlen(name);
        if (n != meta->lens[c] || (n > 0u && memcmp(name, meta->names[c], n) != 0)) match = false;
    }
    if (!match) {
        meta = (v1_col_meta_t *)slime_store_calloc(1u, sizeof(*meta));
        if (!meta) return oom_err(conn);
        *out_meta = meta;
        *out_owned = true;
        atomic_init(&meta->refs, 1u);
        meta->col_count = col_count;
        meta->names = (char **)slime_store_calloc(col_count, sizeof(char *));
        meta->lens = (size_t *)slime_store_calloc(col_count, sizeof(size_t));
        if (!meta->names || !meta->lens) return oom_err(conn);
        for (uint32_t c = 0u; c < col_count; ++c) {
            const char *name = NULL;
            int rc = query_col_name(conn, stmt->raw, c, &name);
            if (rc != SLIME_DB_OK) return rc;
            size_t n = strlen(name);
            meta->names[c] = (char *)slime_store_malloc(n + 1u);
            if (!meta->names[c]) return oom_err(conn);
            if (n > 0u) memcpy(meta->names[c], name, n);
            meta->names[c][n] = '\0';
            meta->lens[c] = n;
        }
        col_meta_release(stmt->col_meta);
        stmt->col_meta = meta;
        *out_owned = false;
    }
    atomic_fetch_add_explicit(&meta->refs, 1u, memory_order_relaxed);
    *out_meta = meta;
    return SLIME_DB_OK;
}

int slime_store_v1_query_owned(slime_store_handle_t stmt_h, uint64_t deadline_ns, slime_store_handle_t *out_rows) {
    if (!out_rows) return SLIME_DB_ERR_RANGE;
    *out_rows = SLIME_STORE_HANDLE_INVALID;

    v1_stmt_t *stmt = NULL;
    v1_conn_t *conn = NULL;
    slime_store_handle_t conn_h = SLIME_STORE_HANDLE_INVALID;
    v1_rows_t *res = NULL;
    v1_col_meta_t *meta = NULL;
    bool meta_owned = false;
    owned_cell_t *row = NULL;
    bool row_inline = false;
    uint32_t col_count = 0u, row_count = 0u;
    int step_rc = SQLITE_OK;
    int rc = acquire_stmt_and_conn(stmt_h, &stmt, &conn_h, &conn);
    bool emit_query_error = false;
#ifdef SLIME_STORE_RECORDING
    sqlite3_int64 before = -1;
#endif
    if (rc != SLIME_DB_OK) return rc;

    clear_conn_err(conn);
    arm_op_deadline(conn, deadline_ns);
    rc = check_cancel_or_deadline(conn);
    if (rc == SLIME_DB_OK) rc = apply_non_commit_fault(conn, SLIME_DB_OP_QUERY);
    if (rc != SLIME_DB_OK) goto cleanup;

    capture_stmt_prestate(conn, stmt);
#ifdef SLIME_STORE_RECORDING
    before = changes_before_statement(conn);
#endif

    if (query_inject_sqlite(conn)) { rc = SLIME_DB_ERR_OTHER; goto cleanup; }
    int raw_cols = sqlite3_column_count(stmt->raw);
    if (raw_cols < 0) {
        set_conn_err(conn, SLIME_DB_ERR_OTHER, SQLITE_NOMEM, "invalid column count");
        rc = SLIME_DB_ERR_OTHER;
        goto cleanup;
    }
    col_count = (uint32_t)raw_cols;

    res = (v1_rows_t *)slime_store_calloc(1u, sizeof(*res));
    if (!res) { rc = oom_err(conn); goto cleanup; }
    res->col_count = col_count;

    if (col_count > 0u) {
        rc = query_col_meta(conn, stmt, col_count, &meta, &meta_owned);
        if (rc != SLIME_DB_OK) goto cleanup;
        res->col_meta = meta;
        for (uint32_t c = 0u; c < col_count; ++c) res->total_bytes += meta->lens[c];
        meta = NULL;
    }

    while (true) {
        if (query_inject_sqlite(conn)) { step_rc = SQLITE_NOMEM; rc = SLIME_DB_ERR_OTHER; break; }
        step_rc = sqlite3_step(stmt->raw);
        if (step_rc != SQLITE_ROW) break;
        if (row_count >= SLIME_MAX_RESULT_ROWS) {
            rc = SLIME_DB_ERR_RANGE;
            set_conn_err(conn, rc, SQLITE_TOOBIG, "result row count exceeded limit");
            break;
        }

        row_inline = (row_count == 0u && col_count <= SLIME_ROWS_INLINE_COLS);
        if (row_inline) {
            row = col_count > 0u ? res->inline_cells : NULL;
            if (row) memset(row, 0, (size_t)col_count * sizeof(*row));
        } else {
            if (row_count == res->row_cap) {
                uint32_t next_cap = res->row_cap <= 1u ? 16u : res->row_cap * 2u;
                owned_cell_t **grown = (res->rows == res->inline_rows)
                    ? (owned_cell_t **)slime_store_malloc((size_t)next_cap * sizeof(*grown))
                    : (owned_cell_t **)slime_store_realloc(res->rows, (size_t)next_cap * sizeof(*grown));
                if (!grown) { rc = oom_err(conn); break; }
                if (res->rows == res->inline_rows) grown[0] = res->inline_rows[0];
                res->rows = grown;
                res->row_cap = next_cap;
            }
            row = col_count > 0u ? (owned_cell_t *)slime_store_malloc((size_t)col_count * sizeof(*row)) : NULL;
            if (col_count > 0u && !row) { rc = oom_err(conn); break; }
            if (row) memset(row, 0, (size_t)col_count * sizeof(*row));
        }

        for (uint32_t c = 0u; c < col_count; ++c) {
            if (query_inject_sqlite(conn)) { rc = SLIME_DB_ERR_OTHER; break; }
            int ct = sqlite3_column_type(stmt->raw, (int)c);
            if (ct == SQLITE_INTEGER) {
                if (query_inject_sqlite(conn)) { rc = SLIME_DB_ERR_OTHER; break; }
                row[c].type = (uint8_t)SLIME_DB_VAL_I64;
                row[c].v.i64 = (int64_t)sqlite3_column_int64(stmt->raw, (int)c);
            } else if (ct == SQLITE_FLOAT) {
                if (query_inject_sqlite(conn)) { rc = SLIME_DB_ERR_OTHER; break; }
                row[c].type = (uint8_t)SLIME_DB_VAL_F64;
                row[c].v.f64 = sqlite3_column_double(stmt->raw, (int)c);
            } else if (ct == SQLITE_TEXT || ct == SQLITE_BLOB) {
                if (query_inject_sqlite(conn)) { rc = SLIME_DB_ERR_OTHER; break; }
                const uint8_t *src = ct == SQLITE_TEXT
                    ? (const uint8_t *)sqlite3_column_text(stmt->raw, (int)c)
                    : (const uint8_t *)sqlite3_column_blob(stmt->raw, (int)c);
                if (!src && sqlite3_errcode(conn->raw) == SQLITE_NOMEM) {
                    rc = oom_err(conn);
                    break;
                }
                if (query_inject_sqlite(conn)) { rc = SLIME_DB_ERR_OTHER; break; }
                int bytes = sqlite3_column_bytes(stmt->raw, (int)c);
                if (bytes < 0) {
                    set_conn_err(conn, SLIME_DB_ERR_OTHER, SQLITE_NOMEM, "invalid column byte count");
                    rc = SLIME_DB_ERR_OTHER;
                    break;
                }
                size_t len = (size_t)bytes;
                if (!src && len > 0u) {
                    set_conn_err(conn, SLIME_DB_ERR_OTHER, SQLITE_NOMEM, "sqlite column value unavailable");
                    rc = SLIME_DB_ERR_OTHER;
                    break;
                }
                if (len > SLIME_MAX_RESULT_BYTES || len > SLIME_MAX_RESULT_BYTES - res->total_bytes) {
                    rc = SLIME_DB_ERR_RANGE;
                    set_conn_err(conn, rc, SQLITE_TOOBIG, "result byte limit exceeded");
                    break;
                }
                uint8_t *copy = (uint8_t *)slime_store_malloc(len + 1u);
                if (!copy) { rc = oom_err(conn); break; }
                /* Record ownership in the cell before any further work. */
                row[c].type = ct == SQLITE_TEXT
                    ? (uint8_t)SLIME_DB_VAL_TEXT : (uint8_t)SLIME_DB_VAL_BLOB;
                row[c].v.bytes.ptr = copy;
                row[c].v.bytes.len = len;
                if (len > 0u) memcpy(copy, src, len);
                copy[len] = 0u;
                res->total_bytes += len;
            } else {
                row[c].type = (uint8_t)SLIME_DB_VAL_NULL;
            }
        }
        if (rc != SLIME_DB_OK) break;

        if (row_inline) {
            res->rows = res->inline_rows;
            res->row_cap = 1u;
            res->inline_rows[0] = row;
        } else {
            res->rows[row_count] = row;
        }
        res->row_count = ++row_count;
        row = NULL;
        row_inline = false;
    }

    int reset_rc;
#ifdef SLIME_STORE_FAULT_INJECT
    if (query_inject_sqlite(conn)) {
        (void)sqlite3_reset(stmt->raw);
        reset_rc = SLIME_DB_ERR_OTHER;
    } else
#endif
    {
        int raw_reset = sqlite3_reset(stmt->raw);
        reset_rc = raw_reset == SQLITE_OK ? SLIME_DB_OK : record_sqlite_err(conn, raw_reset);
    }
    if (rc == SLIME_DB_OK) {
        if (step_rc != SQLITE_DONE) rc = record_sqlite_err(conn, step_rc);
        else if (reset_rc != SLIME_DB_OK) rc = reset_rc;
    }
#ifdef SLIME_STORE_RECORDING
    check_unmanaged_write(conn, stmt, before, step_rc);
    if (rc != SLIME_DB_OK && conn->active_tx) conn->active_tx->reconcile = true;
#endif
    if (rc != SLIME_DB_OK) { emit_query_error = true; goto cleanup; }

    slime_store_handle_t rows_h = SLIME_STORE_HANDLE_INVALID;
    rc = handle_alloc(HK_ROWS, res, &rows_h);
    if (rc != SLIME_DB_OK) {
        set_conn_err(conn, rc, SQLITE_NOMEM, "failed to allocate result handle");
        goto cleanup;
    }
    *out_rows = rows_h;
    res = NULL; /* the handle now owns the rows and every cell buffer */
    emit_event(conn, SLIME_STORE_EV_CAP_CALL, SLIME_DB_OP_QUERY, conn->active_tx_h, stmt_h,
               SLIME_DB_OK, SQLITE_OK, 0u, false, 0ULL, 0ULL, row_count, "query_ok", NULL, 0u);

cleanup:
    if (meta_owned) col_meta_release(meta);
    if (row) row_destroy(row, col_count, row_inline);
    if (res) rows_free_inner(res);
    if (emit_query_error) {
        emit_event(conn, SLIME_STORE_EV_CAP_CALL, SLIME_DB_OP_QUERY, conn->active_tx_h, stmt_h,
                   rc, conn->last_sqlite_ext_err, 0u, false, 0ULL, 0ULL, 0ULL, "query_err", NULL, 0u);
    }
    release_stmt_and_conn(stmt_h, conn_h, conn);
    return rc;
}

int slime_store_v1_finalize(slime_store_handle_t stmt_h) {
    void *sp = NULL;
    slime_store_handle_t conn_h = SLIME_STORE_HANDLE_INVALID;
    v1_conn_t *conn = NULL;
    int rc = handle_begin_close_child(stmt_h, HK_STMT, &sp, &conn_h, &conn);
    if (rc != SLIME_DB_OK) return rc;
    v1_stmt_t *stmt = (v1_stmt_t *)sp;
    pthread_mutex_lock(&conn->mu);
    clear_conn_err(conn);
    int frc = finalize_stmt_inner(conn, stmt);
    int inj = apply_non_commit_fault(conn, SLIME_DB_OP_FINALIZE);
    if (frc == SLIME_DB_OK && inj != SLIME_DB_OK) frc = inj;
    emit_event(conn, SLIME_STORE_EV_HANDLE_CLOSE, SLIME_DB_OP_FINALIZE, stmt->tx_h, stmt_h,
               frc, conn->last_sqlite_ext_err, 0u, false, 0ULL, 0ULL, 0ULL, "stmt", NULL, 0u);
    pthread_mutex_unlock(&conn->mu);
    handle_finish_close(stmt_h);
    free(stmt);
    handle_release(conn_h);
    return frc;
}

static int acquire_rows(slime_store_handle_t h, v1_rows_t **out_r) {
    void *p = NULL;
    int rc = handle_acquire(h, HK_ROWS, &p);
    if (rc != SLIME_DB_OK) return rc;
    *out_r = (v1_rows_t *)p;
    return SLIME_DB_OK;
}

int slime_store_v1_rows_col_count(slime_store_handle_t rows_h, uint32_t *out_cols) {
    if (!out_cols) return SLIME_DB_ERR_RANGE;
    v1_rows_t *r = NULL;
    int rc = acquire_rows(rows_h, &r);
    if (rc != SLIME_DB_OK) return rc;
    *out_cols = r->col_count;
    handle_release(rows_h);
    return SLIME_DB_OK;
}

int slime_store_v1_rows_row_count(slime_store_handle_t rows_h, uint32_t *out_rows) {
    if (!out_rows) return SLIME_DB_ERR_RANGE;
    v1_rows_t *r = NULL;
    int rc = acquire_rows(rows_h, &r);
    if (rc != SLIME_DB_OK) return rc;
    *out_rows = r->row_count;
    handle_release(rows_h);
    return SLIME_DB_OK;
}

int slime_store_v1_rows_col_name(slime_store_handle_t rows_h, uint32_t col, const char **out_name, size_t *out_len) {
    if (!out_name) return SLIME_DB_ERR_RANGE;
    v1_rows_t *r = NULL;
    int rc = acquire_rows(rows_h, &r);
    if (rc != SLIME_DB_OK) return rc;
    if (col >= r->col_count) {
        handle_release(rows_h);
        return SLIME_DB_ERR_RANGE;
    }
    *out_name = r->col_meta->names[col];
    if (out_len) *out_len = r->col_meta->lens[col];
    handle_release(rows_h);
    return SLIME_DB_OK;
}

static int rows_read_cell(slime_store_handle_t rows_h, uint32_t row, uint32_t col, owned_cell_t *out) {
    v1_rows_t *r = NULL;
    int rc = acquire_rows(rows_h, &r);
    if (rc != SLIME_DB_OK) return rc;
    if (row >= r->row_count || col >= r->col_count) {
        handle_release(rows_h);
        return SLIME_DB_ERR_RANGE;
    }
    *out = r->rows[row][col];
    handle_release(rows_h);
    return SLIME_DB_OK;
}

int slime_store_v1_rows_cell_type(slime_store_handle_t rows_h, uint32_t row, uint32_t col, uint8_t *out_type) {
    if (!out_type) return SLIME_DB_ERR_RANGE;
    owned_cell_t cell;
    int rc = rows_read_cell(rows_h, row, col, &cell);
    if (rc == SLIME_DB_OK) *out_type = cell.type;
    return rc;
}

int slime_store_v1_rows_cell_i64(slime_store_handle_t rows_h, uint32_t row, uint32_t col, int64_t *out_val) {
    if (!out_val) return SLIME_DB_ERR_RANGE;
    owned_cell_t cell;
    int rc = rows_read_cell(rows_h, row, col, &cell);
    if (rc != SLIME_DB_OK) return rc;
    if (cell.type != SLIME_DB_VAL_I64) return SLIME_DB_ERR_RANGE;
    *out_val = cell.v.i64;
    return SLIME_DB_OK;
}

int slime_store_v1_rows_cell_f64(slime_store_handle_t rows_h, uint32_t row, uint32_t col, double *out_val) {
    if (!out_val) return SLIME_DB_ERR_RANGE;
    owned_cell_t cell;
    int rc = rows_read_cell(rows_h, row, col, &cell);
    if (rc != SLIME_DB_OK) return rc;
    if (cell.type != SLIME_DB_VAL_F64) return SLIME_DB_ERR_RANGE;
    *out_val = cell.v.f64;
    return SLIME_DB_OK;
}

int slime_store_v1_rows_cell_bytes(
    slime_store_handle_t rows_h, uint32_t row, uint32_t col, const uint8_t **out_ptr, size_t *out_len
) {
    if (!out_ptr || !out_len) return SLIME_DB_ERR_RANGE;
    owned_cell_t cell;
    int rc = rows_read_cell(rows_h, row, col, &cell);
    if (rc != SLIME_DB_OK) return rc;
    if (cell.type != SLIME_DB_VAL_TEXT && cell.type != SLIME_DB_VAL_BLOB) return SLIME_DB_ERR_RANGE;
    *out_ptr = cell.v.bytes.ptr;
    *out_len = cell.v.bytes.len;
    return SLIME_DB_OK;
}

int slime_store_v1_rows_free(slime_store_handle_t rows_h) {
    void *p = NULL;
    int rc = handle_begin_close(rows_h, HK_ROWS, &p);
    if (rc != SLIME_DB_OK) return rc;
    handle_finish_close(rows_h);
    rows_free_inner((v1_rows_t *)p);
    return SLIME_DB_OK;
}
