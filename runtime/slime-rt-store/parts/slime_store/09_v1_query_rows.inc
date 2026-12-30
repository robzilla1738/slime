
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

static int query_sqlite_column_count(v1_conn_t *conn, sqlite3_stmt *raw, uint32_t *out_count) {
    if (query_inject_sqlite(conn)) return SLIME_DB_ERR_OTHER;
    int count = sqlite3_column_count(raw);
    if (count < 0) {
        set_conn_err(conn, SLIME_DB_ERR_OTHER, SQLITE_NOMEM, "invalid column count");
        return SLIME_DB_ERR_OTHER;
    }
    *out_count = (uint32_t)count;
    return SLIME_DB_OK;
}

static int query_sqlite_column_name(
    v1_conn_t *conn, sqlite3_stmt *raw, uint32_t col, const char **out_name
) {
    if (query_inject_sqlite(conn)) return SLIME_DB_ERR_OTHER;
    const char *name = sqlite3_column_name(raw, (int)col);
    if (!name) {
        set_conn_err(conn, SLIME_DB_ERR_OTHER, SQLITE_NOMEM, "column name unavailable");
        return SLIME_DB_ERR_OTHER;
    }
    *out_name = name;
    return SLIME_DB_OK;
}

static int query_sqlite_step(v1_conn_t *conn, sqlite3_stmt *raw, int *out_step) {
    if (query_inject_sqlite(conn)) {
        *out_step = SQLITE_NOMEM;
        return SLIME_DB_ERR_OTHER;
    }
    *out_step = sqlite3_step(raw);
    return SLIME_DB_OK;
}

static int query_sqlite_reset(v1_conn_t *conn, sqlite3_stmt *raw) {
#ifdef SLIME_STORE_FAULT_INJECT
    if (query_inject_sqlite(conn)) {
        (void)sqlite3_reset(raw);
        return SLIME_DB_ERR_OTHER;
    }
#endif
    int reset_rc = sqlite3_reset(raw);
    if (reset_rc != SQLITE_OK) return record_sqlite_err(conn, reset_rc);
    return SLIME_DB_OK;
}

static int query_sqlite_cell_type(v1_conn_t *conn, sqlite3_stmt *raw, uint32_t col, int *out_type) {
    if (query_inject_sqlite(conn)) return SLIME_DB_ERR_OTHER;
    *out_type = sqlite3_column_type(raw, (int)col);
    return SLIME_DB_OK;
}

static int query_sqlite_cell_i64(v1_conn_t *conn, sqlite3_stmt *raw, uint32_t col, int64_t *out_val) {
    if (query_inject_sqlite(conn)) return SLIME_DB_ERR_OTHER;
    *out_val = (int64_t)sqlite3_column_int64(raw, (int)col);
    return SLIME_DB_OK;
}

static int query_sqlite_cell_f64(v1_conn_t *conn, sqlite3_stmt *raw, uint32_t col, double *out_val) {
    if (query_inject_sqlite(conn)) return SLIME_DB_ERR_OTHER;
    *out_val = sqlite3_column_double(raw, (int)col);
    return SLIME_DB_OK;
}

static int query_sqlite_cell_text(
    v1_conn_t *conn, sqlite3_stmt *raw, uint32_t col, const uint8_t **out_ptr
) {
    if (query_inject_sqlite(conn)) return SLIME_DB_ERR_OTHER;
    const unsigned char *p = sqlite3_column_text(raw, (int)col);
    if (!p && sqlite3_errcode(conn->raw) == SQLITE_NOMEM) {
        set_conn_err(conn, SLIME_DB_ERR_OTHER, SQLITE_NOMEM, "out of memory reading text column");
        return SLIME_DB_ERR_OTHER;
    }
    *out_ptr = (const uint8_t *)p;
    return SLIME_DB_OK;
}

static int query_sqlite_cell_blob(
    v1_conn_t *conn, sqlite3_stmt *raw, uint32_t col, const uint8_t **out_ptr
) {
    if (query_inject_sqlite(conn)) return SLIME_DB_ERR_OTHER;
    const void *p = sqlite3_column_blob(raw, (int)col);
    if (!p && sqlite3_errcode(conn->raw) == SQLITE_NOMEM) {
        set_conn_err(conn, SLIME_DB_ERR_OTHER, SQLITE_NOMEM, "out of memory reading blob column");
        return SLIME_DB_ERR_OTHER;
    }
    *out_ptr = (const uint8_t *)p;
    return SLIME_DB_OK;
}

static int query_sqlite_cell_bytes(
    v1_conn_t *conn, sqlite3_stmt *raw, uint32_t col, size_t *out_len
) {
    if (query_inject_sqlite(conn)) return SLIME_DB_ERR_OTHER;
    int bytes = sqlite3_column_bytes(raw, (int)col);
    if (bytes < 0) {
        set_conn_err(conn, SLIME_DB_ERR_OTHER, SQLITE_NOMEM, "invalid column byte count");
        return SLIME_DB_ERR_OTHER;
    }
    *out_len = (size_t)bytes;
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
    slime_store_handle_t rows_h = SLIME_STORE_HANDLE_INVALID;
    uint32_t col_count = 0u;
    uint32_t row_count = 0u;
    int step_rc = SQLITE_OK;
    int rc = SLIME_DB_OK;
    bool emit_query_error = false;
#ifdef SLIME_STORE_RECORDING
    sqlite3_int64 before = -1;
#endif

    rc = acquire_stmt_and_conn(stmt_h, &stmt, &conn_h, &conn);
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

    rc = query_sqlite_column_count(conn, stmt->raw, &col_count);
    if (rc != SLIME_DB_OK) goto cleanup;

    res = (v1_rows_t *)slime_store_calloc(1u, sizeof(*res));
    if (!res) {
        rc = SLIME_DB_ERR_OTHER;
        set_conn_err(conn, rc, SQLITE_NOMEM, "out of memory");
        goto cleanup;
    }
    res->col_count = col_count;
    res->row_count = 0u;
    res->row_cap = 0u;
    res->total_bytes = 0u;
    row_cells_init(res->inline_cells, SLIME_ROWS_INLINE_COLS);

    if (col_count > 0u) {
        meta = stmt->col_meta;
        bool match = meta && meta->col_count == col_count;
        if (match) {
            for (uint32_t c = 0u; c < col_count; ++c) {
                const char *name = NULL;
                rc = query_sqlite_column_name(conn, stmt->raw, c, &name);
                if (rc != SLIME_DB_OK) goto cleanup;
                size_t n = strlen(name);
                if (n != meta->lens[c] || (n > 0u && memcmp(name, meta->names[c], n) != 0)) {
                    match = false;
                    break;
                }
            }
        }
        if (!match) {
            meta = (v1_col_meta_t *)slime_store_calloc(1u, sizeof(*meta));
            if (!meta) {
                rc = SLIME_DB_ERR_OTHER;
                set_conn_err(conn, rc, SQLITE_NOMEM, "out of memory");
                goto cleanup;
            }
            meta_owned = true;
            atomic_init(&meta->refs, 1u);
            meta->col_count = col_count;
            meta->names = (char **)slime_store_calloc(col_count, sizeof(char *));
            meta->lens = (size_t *)slime_store_calloc(col_count, sizeof(size_t));
            if (!meta->names || !meta->lens) {
                rc = SLIME_DB_ERR_OTHER;
                set_conn_err(conn, rc, SQLITE_NOMEM, "out of memory");
                goto cleanup;
            }
            for (uint32_t c = 0u; c < col_count; ++c) {
                const char *name = NULL;
                rc = query_sqlite_column_name(conn, stmt->raw, c, &name);
                if (rc != SLIME_DB_OK) goto cleanup;
                size_t n = strlen(name);
                meta->names[c] = (char *)slime_store_malloc(n + 1u);
                if (!meta->names[c]) {
                    rc = SLIME_DB_ERR_OTHER;
                    set_conn_err(conn, rc, SQLITE_NOMEM, "out of memory");
                    goto cleanup;
                }
                if (n > 0u) memcpy(meta->names[c], name, n);
                meta->names[c][n] = '\0';
                meta->lens[c] = n;
            }
            col_meta_release(stmt->col_meta);
            stmt->col_meta = meta;
            meta_owned = false;
        }
        atomic_fetch_add_explicit(&meta->refs, 1u, memory_order_relaxed);
        res->col_meta = meta;
        for (uint32_t c = 0u; c < col_count; ++c) {
            res->total_bytes += meta->lens[c];
        }
        meta = NULL;
    }

    while (true) {
        rc = query_sqlite_step(conn, stmt->raw, &step_rc);
        if (rc != SLIME_DB_OK) break;
        if (step_rc != SQLITE_ROW) break;
        if (row_count >= SLIME_MAX_RESULT_ROWS) {
            rc = SLIME_DB_ERR_RANGE;
            set_conn_err(conn, rc, SQLITE_TOOBIG, "result row count exceeded limit");
            break;
        }

        row_inline = (row_count == 0u && col_count <= SLIME_ROWS_INLINE_COLS);
        if (row_inline) {
            row = col_count > 0u ? res->inline_cells : NULL;
            row_cells_init(row, col_count);
        } else {
            if (row_count == res->row_cap) {
                uint32_t next_cap = res->row_cap <= 1u ? 16u : res->row_cap * 2u;
                owned_cell_t **grown = NULL;
                if (res->rows == res->inline_rows) {
                    grown = (owned_cell_t **)slime_store_malloc((size_t)next_cap * sizeof(owned_cell_t *));
                    if (grown) grown[0] = res->inline_rows[0];
                } else {
                    grown = (owned_cell_t **)slime_store_realloc(res->rows, (size_t)next_cap * sizeof(owned_cell_t *));
                }
                if (!grown) {
                    rc = SLIME_DB_ERR_OTHER;
                    set_conn_err(conn, rc, SQLITE_NOMEM, "out of memory");
                    break;
                }
                res->rows = grown;
                res->row_cap = next_cap;
            }
            row = NULL;
            if (col_count > 0u) {
                row = (owned_cell_t *)slime_store_malloc((size_t)col_count * sizeof(*row));
                if (!row) {
                    rc = SLIME_DB_ERR_OTHER;
                    set_conn_err(conn, rc, SQLITE_NOMEM, "out of memory");
                    break;
                }
                row_cells_init(row, col_count);
            }
        }

        for (uint32_t c = 0u; c < col_count; ++c) {
            int ct = SQLITE_NULL;
            rc = query_sqlite_cell_type(conn, stmt->raw, c, &ct);
            if (rc != SLIME_DB_OK) break;
            if (ct == SQLITE_NULL) {
                row[c].type = (uint8_t)SLIME_DB_VAL_NULL;
            } else if (ct == SQLITE_INTEGER) {
                int64_t v = 0;
                rc = query_sqlite_cell_i64(conn, stmt->raw, c, &v);
                if (rc != SLIME_DB_OK) break;
                row[c].type = (uint8_t)SLIME_DB_VAL_I64;
                row[c].v.i64 = v;
            } else if (ct == SQLITE_FLOAT) {
                double v = 0.0;
                rc = query_sqlite_cell_f64(conn, stmt->raw, c, &v);
                if (rc != SLIME_DB_OK) break;
                row[c].type = (uint8_t)SLIME_DB_VAL_F64;
                row[c].v.f64 = v;
            } else if (ct == SQLITE_TEXT || ct == SQLITE_BLOB) {
                const uint8_t *src = NULL;
                if (ct == SQLITE_TEXT) {
                    rc = query_sqlite_cell_text(conn, stmt->raw, c, &src);
                } else {
                    rc = query_sqlite_cell_blob(conn, stmt->raw, c, &src);
                }
                if (rc != SLIME_DB_OK) break;
                size_t len = 0u;
                rc = query_sqlite_cell_bytes(conn, stmt->raw, c, &len);
                if (rc != SLIME_DB_OK) break;
                if (!src && len > 0u) {
                    rc = SLIME_DB_ERR_OTHER;
                    set_conn_err(conn, rc, SQLITE_NOMEM, "sqlite column value unavailable");
                    break;
                }
                if (len > SLIME_MAX_RESULT_BYTES || len > SLIME_MAX_RESULT_BYTES - res->total_bytes) {
                    rc = SLIME_DB_ERR_RANGE;
                    set_conn_err(conn, rc, SQLITE_TOOBIG, "result byte limit exceeded");
                    break;
                }
                uint8_t *copy = (uint8_t *)slime_store_malloc(len + 1u);
                if (!copy) {
                    rc = SLIME_DB_ERR_OTHER;
                    set_conn_err(conn, rc, SQLITE_NOMEM, "out of memory");
                    break;
                }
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

        /* Check every exit before publishing the fully built row. */
        if (row_inline) {
            res->rows = res->inline_rows;
            res->row_cap = 1u;
            res->inline_rows[0] = row;
        } else {
            res->rows[row_count] = row;
        }
        row_count += 1u;
        res->row_count = row_count;
        row = NULL;
        row_inline = false;
    }

    int reset_rc = query_sqlite_reset(conn, stmt->raw);
    if (rc == SLIME_DB_OK) {
        if (step_rc != SQLITE_DONE) {
            rc = record_sqlite_err(conn, step_rc);
        } else if (reset_rc != SLIME_DB_OK) {
            rc = reset_rc;
        }
    }
#ifdef SLIME_STORE_RECORDING
    check_unmanaged_write(conn, stmt, before, step_rc);
    if (rc != SLIME_DB_OK && conn->active_tx) conn->active_tx->reconcile = true;
#endif
    if (rc != SLIME_DB_OK) {
        emit_query_error = true;
        goto cleanup;
    }

    rows_h = SLIME_STORE_HANDLE_INVALID;
    int alloc_rc = handle_alloc(HK_ROWS, res, &rows_h);
    if (alloc_rc != SLIME_DB_OK) {
        rc = alloc_rc;
        set_conn_err(conn, rc, SQLITE_NOMEM, "failed to allocate result handle");
        goto cleanup;
    }
    *out_rows = rows_h;
    res = NULL; /* the handle now owns the rows and every cell buffer */
    emit_event(conn, SLIME_STORE_EV_CAP_CALL, SLIME_DB_OP_QUERY, conn->active_tx_h, stmt_h,
               SLIME_DB_OK, SQLITE_OK, 0u, false, 0ULL, 0ULL, row_count, "query_ok", NULL, 0u);
    rc = SLIME_DB_OK;
    goto cleanup;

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

int slime_store_v1_rows_cell_type(slime_store_handle_t rows_h, uint32_t row, uint32_t col, uint8_t *out_type) {
    if (!out_type) return SLIME_DB_ERR_RANGE;
    v1_rows_t *r = NULL;
    int rc = acquire_rows(rows_h, &r);
    if (rc != SLIME_DB_OK) return rc;
    if (row >= r->row_count || col >= r->col_count) {
        handle_release(rows_h);
        return SLIME_DB_ERR_RANGE;
    }
    *out_type = r->rows[row][col].type;
    handle_release(rows_h);
    return SLIME_DB_OK;
}

int slime_store_v1_rows_cell_i64(slime_store_handle_t rows_h, uint32_t row, uint32_t col, int64_t *out_val) {
    if (!out_val) return SLIME_DB_ERR_RANGE;
    v1_rows_t *r = NULL;
    int rc = acquire_rows(rows_h, &r);
    if (rc != SLIME_DB_OK) return rc;
    if (row >= r->row_count || col >= r->col_count || r->rows[row][col].type != SLIME_DB_VAL_I64) {
        handle_release(rows_h);
        return SLIME_DB_ERR_RANGE;
    }
    *out_val = r->rows[row][col].v.i64;
    handle_release(rows_h);
    return SLIME_DB_OK;
}

int slime_store_v1_rows_cell_f64(slime_store_handle_t rows_h, uint32_t row, uint32_t col, double *out_val) {
    if (!out_val) return SLIME_DB_ERR_RANGE;
    v1_rows_t *r = NULL;
    int rc = acquire_rows(rows_h, &r);
    if (rc != SLIME_DB_OK) return rc;
    if (row >= r->row_count || col >= r->col_count || r->rows[row][col].type != SLIME_DB_VAL_F64) {
        handle_release(rows_h);
        return SLIME_DB_ERR_RANGE;
    }
    *out_val = r->rows[row][col].v.f64;
    handle_release(rows_h);
    return SLIME_DB_OK;
}

int slime_store_v1_rows_cell_bytes(
    slime_store_handle_t rows_h,
    uint32_t row,
    uint32_t col,
    const uint8_t **out_ptr,
    size_t *out_len
) {
    if (!out_ptr || !out_len) return SLIME_DB_ERR_RANGE;
    v1_rows_t *r = NULL;
    int rc = acquire_rows(rows_h, &r);
    if (rc != SLIME_DB_OK) return rc;
    if (row >= r->row_count || col >= r->col_count) {
        handle_release(rows_h);
        return SLIME_DB_ERR_RANGE;
    }
    uint8_t t = r->rows[row][col].type;
    if (t != SLIME_DB_VAL_TEXT && t != SLIME_DB_VAL_BLOB) {
        handle_release(rows_h);
        return SLIME_DB_ERR_RANGE;
    }
    *out_ptr = r->rows[row][col].v.bytes.ptr;
    *out_len = r->rows[row][col].v.bytes.len;
    handle_release(rows_h);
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
