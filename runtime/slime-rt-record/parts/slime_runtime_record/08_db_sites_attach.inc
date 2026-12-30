 * Both names point into constant storage in the candidate executable. */
typedef struct { const char *file, *func; uint32_t line, col; } db_site_t;
static _Thread_local db_site_t s_db_site;

void slime_runtime_db_site(const char *file, const char *func, uint32_t line, uint32_t col) {
    s_db_site = (db_site_t){file, func, line, col};
}

static void write_db_site_val(json_buf *mem, db_site_t site) {
    if (!site.file || !site.func || !site.line || !site.col ||
        denied_label_locked(site.file, strlen(site.file)) ||
        denied_label_locked(site.func, strlen(site.func))) {
        json_text(mem, "null");
        return;
    }
    json_kv_u(mem, "{\"line\":", site.line);
    json_kv_u(mem, ",\"col\":", site.col);
    json_kv_s(mem, ",\"file\":", site.file, strlen(site.file));
    json_kv_s(mem, ",\"func\":", site.func, strlen(site.func));
    json_char(mem, '}');
}

static void enc_store_event(const rec_ev_hdr_t *h, const rec_store_meta_t *meta,
                            const uint8_t *payload, const char *detail) {
    if (!s_rec_enabled) return;
    if (recording_full()) {
        drop_unbuilt_frame_locked();
        return;
    }
    uint8_t outcome = h->flags & 0x0fu;
    int incomplete = (h->flags >> 4) & 1;
    uint16_t event_kind = h->event_kind;
    uint64_t handle = meta->stmt ? meta->stmt : (meta->tx ? meta->tx : meta->conn);
    const char *kname = (event_kind == SLIME_EV_TX_PRESTATE) ? "TxPrestate"
        : (event_kind == SLIME_EV_TX_COMMIT_INTENT) ? "TxCommitIntent"
        : (event_kind == SLIME_EV_TX_OUTCOME) ? "TxOutcome"
        : (event_kind == SLIME_EV_HANDLE_OPEN) ? "HandleOpen"
        : (event_kind == SLIME_EV_HANDLE_CLOSE) ? "HandleClose"
        : (event_kind == SLIME_EV_RECORD_GAP) ? "RecordGap"
        : "CapCall";
    const char *safe_detail = detail ? detail : "";
    size_t dlen = h->len2;
    if (denied_label_locked(safe_detail, dlen)) {
        record_redacted_field_locked("detail", 6u);
        safe_detail = "<REDACTED>";
        dlen = strlen(safe_detail);
    }
    if (event_kind == SLIME_EV_RECORD_GAP || incomplete) {
        add_drops(1u, 0u);
        if (!detail) mark_incomplete_locked("store_record_gap", 1);
        else {
            s_rec_complete = 0;
            snprintf(s_incomplete_reason, sizeof(s_incomplete_reason), "%.*s",
                     (int)(dlen < 127u ? dlen : 127u), safe_detail);
        }
    }
    json_buf frame = {0}, *mem = &frame;
    begin_event(mem, event_kind, kname, handle, handle != 0, h->ns);
    json_char(mem, '{');
    if (event_kind == SLIME_EV_HANDLE_OPEN || event_kind == SLIME_EV_HANDLE_CLOSE) {
        const char *resource = meta->stmt ? "DbStmt" : (meta->tx ? "DbTx" : "DbConn");
        json_text(mem, "\"handle_kind\":\"");
        json_text(mem, resource);
        json_text(mem, "\",");
    }
    if (event_kind == SLIME_EV_TX_PRESTATE) {
        json_text(mem, "\"tables\":[");
        write_single_slmp_table(mem, payload, h->len1);
        json_char(mem, ']');
    } else if (event_kind == SLIME_EV_RECORD_GAP) {
        json_kv_s(mem, "\"gap_kind\":", safe_detail, dlen);
        json_text(mem, ",\"required_field\":\"\"");
    } else {
        json_kv_u(mem, "\"changes\":", meta->changes);
        json_kv_i(mem, ",\"db_err\":", meta->db_err);
        json_kv_s(mem, ",\"detail\":", safe_detail, dlen);
        json_text(mem, incomplete ? ",\"incomplete\":true,\"outcome\":\"" : ",\"incomplete\":false,\"outcome\":\"");
        json_text(mem, outcome_name(outcome));
        json_kv_u(mem, "\",\"schema_version\":", meta->schema_version);
        json_kv_i(mem, ",\"sqlite_ext_err\":", meta->sqlite_ext_err);
        json_kv_u(mem, ",\"stmt\":", meta->stmt);
        json_kv_u(mem, ",\"tx\":", meta->tx);
        json_kv_u(mem, ",\"user_version\":", meta->user_version);
        if (event_kind == SLIME_EV_TX_COMMIT_INTENT && (payload || h->len1))
            write_slmb_tables_json(mem, payload, h->len1);
    }
    if (s_active_requests && !s_sole_request)
        json_text(mem, ",\"request_scope\":\"overlap\"");
    const char *rid = !s_active_requests ? "native" : (s_sole_request ? s_sole_request : "");
    json_kv_s(mem, "},\"request_id\":", rid, strlen(rid));
    json_kv_u(mem, ",\"seq\":", s_rec_seq);
    json_text(mem, ",\"span\":");
    write_db_site_val(mem, (db_site_t){meta->file, meta->func, meta->line, meta->col});
    json_text(mem, ",\"task_id\":0}");
    if (finish_event_locked(mem)) push_frame_locked(event_kind, mem);
}

static void on_store_event(void *ctx, const slime_store_record_event_t *ev) {
    (void)ctx;
    if (!ev || !atomic_load_explicit(&slime_record_enabled, memory_order_relaxed)) return;
    if (ev->db_err != 0 || ev->incomplete || ev->outcome == SLIME_DB_OUTCOME_UNCERTAIN
        || ev->event_kind == SLIME_EV_RECORD_GAP) {
        atomic_store_explicit(&s_rec_failed, 1, memory_order_relaxed);
    }
    if (atomic_load_explicit(&s_frame_full, memory_order_acquire)) {
        drop_unbuilt_frame_fast();
        return;
    }
    const db_site_t site = s_db_site;
    rec_store_meta_t meta = {
        .conn = ev->conn, .tx = ev->tx, .stmt = ev->stmt, .changes = ev->changes,
        .schema_version = ev->schema_version, .user_version = ev->user_version,
        .db_err = ev->db_err, .sqlite_ext_err = ev->sqlite_ext_err,
        .line = site.line, .col = site.col, .file = site.file, .func = site.func,
    };
    size_t plen = (ev->payload && ev->payload_len) ? ev->payload_len : 0u;
    size_t dlen = ev->detail ? strlen(ev->detail) : 0u;
    uint8_t flags = (uint8_t)((ev->outcome & 0x0fu) | (ev->incomplete ? 0x10u : 0u));
    rec_enqueue(REC_OP_STORE, flags, ev->event_kind, 0u, mono_ns(),
                &meta, plen ? ev->payload : NULL, plen, dlen ? ev->detail : NULL, dlen);
}

static bool record_public_column(const char *name) {
    pthread_mutex_lock(&s_pub_mu);
    bool allowed = !s_pub_active || !denied_label_cache(s_public_labels_cold, name, strlen(name));
    pthread_mutex_unlock(&s_pub_mu);
    return allowed;
}

static void enc_attach_db(uint64_t conn, int ok, uint64_t ns) {
    if (!s_rec_enabled) return;
    if (ok) {
        emit_static_event_locked(SLIME_EV_HANDLE_OPEN, "HandleOpen", conn, ns,
                                 "{\"handle_kind\":\"DbConn\"}", "native");
    } else {
        s_rec_complete = 0;
        add_drops(1u, 0u);
    }
}

void slime_runtime_record_attach_db(uint64_t conn) {
    if (!atomic_load_explicit(&slime_record_enabled, memory_order_acquire)) return;
    /* The connection was opened before we could install its callback. */
    int rc = slime_store_v1_set_native_recorder(conn, on_store_event, NULL, 1024u * 1024u,
                                                recording_full, record_public_column);
    rec_enqueue(REC_OP_ATTACH_DB, (uint8_t)(rc == SLIME_DB_OK), 0u, conn, mono_ns(), NULL, NULL, 0u, NULL, 0u);
}
#endif
