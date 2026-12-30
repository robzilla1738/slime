
static void start_heap_window_locked(rec_conn_t *c) {
#ifdef SLIME_RECORD_HEAP
    pthread_mutex_lock(&s_heap_mu);
    if (c->reusable) {
        uint64_t start_epoch = s_heap_epoch;
        if (s_heap_epoch == UINT64_MAX) {
            s_heap_invalid = 1;
            sync_heap_active_locked(s_rec_enabled, recording_full(), 1);
        } else {
            start_epoch = ++s_heap_epoch;
        }
        size_t idx = s_window_count++;
        s_heap_windows[idx] = c;
        s_win_state[idx] = (heap_win_t){
            .new_live = 0u, .new_peak = 0u, .peak = s_heap_live, .start_epoch = start_epoch,
        };
        c->heap_index = idx + 1u;
    }
    c->heap_start = s_heap_live;
    c->heap_count_start = s_global_alloc_count;
    c->heap_bytes_start_hi = s_global_alloc_bytes.hi;
    c->heap_bytes_start_lo = s_global_alloc_bytes.lo;
    c->copy_ops_start_hi = s_global_copy_ops.hi;
    c->copy_ops_start_lo = s_global_copy_ops.lo;
    c->copy_bytes_start_hi = s_global_copy_bytes.hi;
    c->copy_bytes_start_lo = s_global_copy_bytes.lo;
    c->heap_overflow = 0;
    c->has_retired_snap = 0;
    pthread_mutex_unlock(&s_heap_mu);
#else
    (void)c;
#endif
}

static int record_request_locked(rec_conn_t *head, rec_conn_t *c,
                                 const uint8_t *rx, size_t hlen, size_t clen, int exact, uint64_t ns) {
    if (recording_full()) {
        /* Keep HTTP message boundaries for partial reads and pipelining.
         * There will be no more retained frames needing request IDs. */
        s_saw_http = 1;
        c->req_emitted = 1;
        c->reusable = exact && !c->resp_emitted;
        if (!c->reusable) http_gap_locked("ambiguous_request_framing");
        drop_unbuilt_frame_locked();
        return 1;
    }
    uint64_t handle = head->handle;
    json_buf frame = {0};
    begin_event(&frame, SLIME_EV_REQUEST_START, "RequestStart", handle, 1, ns);
    int pipeline_ok = 0, priv = 0;
    build_request_payload(&frame, rx, hlen, clen, exact, c->req_id, &pipeline_ok, &priv, NULL);
    c->pipeline_ok = pipeline_ok;
    c->private_target = priv;
    if (!c->req_id[0]) c->pipeline_ok = 0;
    if (c != head) {
        for (rec_conn_t *prev = head; prev; prev = prev->next) {
            if (!prev->pipeline_ok || !c->pipeline_ok || !strcmp(prev->req_id, c->req_id)) {
                if (!frame.borrowed) free(frame.data);
                return 0;
            }
        }
    }
    if (c->req_id[0] == '\0') {
        s_http_req_counter++;
        snprintf(c->req_id, sizeof(c->req_id), "req_%llu", (unsigned long long)s_http_req_counter);
    }
    c->req_emitted = 1;
    s_saw_http = 1;
    c->reusable = exact && !c->resp_emitted;
    if (!c->reusable) http_gap_locked("ambiguous_request_framing");
    c->active = 1;
    s_sole_request = ++s_active_requests == 1 ? c->req_id : NULL;
    sync_active_requests_locked();
    start_heap_window_locked(c);
    finish_handle_event_locked(&frame, SLIME_EV_REQUEST_START, c->req_id);
    return 1;
}

/* Parse only complete messages. Keep partial bytes on the socket even
 * when the previous response finishes between two receive callbacks. */
static void consume_requests_locked(rec_conn_t *head, uint64_t ns) {
    rec_conn_t *last = head;
    while (last->next) last = last->next;
    size_t pos = 0;
    while (pos < head->rx_len) {
        const uint8_t *rx = head->rx + pos;
        size_t left = head->rx_len - pos;
        if (last->req_emitted) head->overlapping_tail = 1;
        const uint8_t *hend = find_hdr_end(rx, left);
        if (!hend) break;
        size_t hlen = (size_t)(hend - rx);
        int exact;
        size_t clen = (size_t)parse_content_length(rx, hlen, 0, &exact);
        if (clen > left - hlen) {
            if (!exact) http_gap_locked("ambiguous_request_framing");
            break;
        }

        rec_conn_t *c = head;
        if (last->req_emitted) {
            size_t i = 0;
            while (i < SLIME_REC_MAX_PENDING && s_pending[i].used) i++;
            if (i == SLIME_REC_MAX_PENDING) {
                http_gap_locked("http_pipeline_limit_exceeded");
                head->reusable = head->overlapping_tail = 0;
                return;
            }
            c = &s_pending[i];
            *c = (rec_conn_t){.handle = head->handle, .used = 1};
        }
        if (!record_request_locked(head, c, rx, hlen, clen, exact, ns)) {
            c->used = 0;
            http_gap_locked("unsupported_http_overlap");
            head->reusable = head->overlapping_tail = 0;
            return;
        }
        if (c != head) {
            head->pipelined = c->pipelined = 1;
            last->next = c;
        }
        last = c;
        head->overlapping_tail = 0;
        pos += hlen + clen;
        if (!exact) return;
    }
    head->rx_len -= pos;
    if (pos && head->rx_len) memmove(head->rx, head->rx + pos, head->rx_len);
}

static void enc_net_read(uint64_t handle, const uint8_t *buf, size_t n, uint64_t ns) {
    if (!s_rec_enabled) return;
    rec_conn_t *c = find_or_alloc_conn_locked(handle, n > 0u);
    if (n == 0u) {
        if (c && c->next) http_gap_locked("ambiguous_pipeline_disconnect");
        if (c && c->req_emitted && !c->resp_emitted && !c->peer_eof) {
            c->peer_eof = 1;
            if (recording_full()) { drop_unbuilt_frame_locked(); return; }
            json_buf frame = {0};
            begin_event(&frame, SLIME_EV_CLIENT_DISCONNECT, "ClientDisconnect", handle, 1, ns);
            json_text(&frame, "{\"reason\":\"peer_write_eof\"}");
            finish_handle_event_locked(&frame, SLIME_EV_CLIENT_DISCONNECT, c->req_id);
        }
        return;
    }
    if (!c || (c->req_emitted && !c->reusable)) {
        http_gap_locked(c ? "unsupported_http_overlap" : "connection_limit_exceeded");
        return;
    }
    if (c->resp_emitted) next_request_locked(c);
    size_t hlen = whole_http_header(c, buf, n, 0);
    if (hlen) {
        record_request_locked(c, c, buf, hlen, n - hlen, 1, ns);
        return;
    }
    conn_append_buf_locked(&c->rx, &c->rx_len, &c->rx_cap, &c->rx_overflow, buf, n);
    if (c->rx_overflow) {
        c->req_emitted = 1;
        c->reusable = 0;
        s_rec_complete = 0;
        atomic_fetch_add_explicit(&s_rec_dropped_events, 1u, memory_order_relaxed);
        strncpy(s_incomplete_reason, "http_rx_limit_exceeded", sizeof(s_incomplete_reason) - 1u);
        if (recording_full()) { drop_unbuilt_frame_locked(); return; }
        json_buf frame = {0};
        begin_event(&frame, SLIME_EV_RECORD_GAP, "RecordGap", handle, 1, ns);
        json_text(&frame, "{\"gap_kind\":\"http_rx_limit_exceeded\",\"required_field\":\"body\"}");
        finish_handle_event_locked(&frame, SLIME_EV_RECORD_GAP, "");
        return;
    }
    consume_requests_locked(c, ns);
}

void slime_runtime_record_net_read(uint64_t handle, const uint8_t *buf, size_t n) {
    if (!buf || !atomic_load_explicit(&slime_record_enabled, memory_order_relaxed)) return;
    if (rec_full_quiesced()) { if (n > 0u) drop_unbuilt_frame_fast(); return; }
    size_t copy_n = n > (SLIME_REC_HTTP_CAP + 1u) ? (SLIME_REC_HTTP_CAP + 1u) : n;
    rec_enqueue(REC_OP_NET_READ, 0u, 0u, handle, mono_ns(), NULL, copy_n ? buf : NULL, copy_n, NULL, 0u);
}

static void record_response_locked(rec_conn_t *c, const uint8_t *tx,
                                   size_t hlen, size_t clen, int exact,
                                   const json_buf *pre_body, rec_notes_t *pre_notes, uint64_t ns) {
    uint64_t handle = c->handle;
    int status = 0;
    const uint8_t *sp = memchr(tx, ' ', hlen);
    if (sp && hlen - (size_t)(sp - tx) >= 5 && isdigit(sp[1]) && isdigit(sp[2])
        && isdigit(sp[3]) && (sp[4] == ' ' || sp[4] == '\r')) {
        status = 100 * (sp[1] - '0') + 10 * (sp[2] - '0') + (sp[3] - '0');
    }
    int full = recording_full();
    /* Snapshot and retire the heap window in one tiny s_heap_mu hold so
     * worker threads never stall during response JSON serialization. */
#ifdef SLIME_RECORD_HEAP
    heap_snap_t snap = {0};
    if (c->active) {
        pthread_mutex_lock(&s_heap_mu);
        if (!full && exact && status >= 200 && status <= 599) {
            snap = conn_heap_snap_locked(c);
            save_retired_snap_locked(c, &snap);
        }
        retire_window_locked(c);
        pthread_mutex_unlock(&s_heap_mu);
    }
#endif
    json_buf frame = {0};
    if (full) {
        drop_unbuilt_frame_locked();
    } else {
        begin_event(&frame, SLIME_EV_RESPONSE_SENT, "ResponseSent", handle, 1, ns);
        json_buf *mem = &frame;
        json_text(mem, "{\"status\":");
        json_int(mem, status);
        json_text(mem, ",\"body\":");
        int hide = c->private_target || denies_field("path");
        if (pre_body && !hide) {
            if (pre_notes) notes_commit_locked(pre_notes);
            json_bytes(mem, pre_body->data, pre_body->len);
        } else {
            write_redacted_body_locked(mem, tx + hlen, clen, hide);
        }
#ifdef SLIME_RECORD_HEAP
        if (exact && status >= 200 && status <= 599)
            write_heap_snap(mem, &snap);
#endif
        json_char(mem, '}');
    }
    c->resp_emitted = 1;
    if (!exact || status < 200 || status > 599 || !c->req_emitted) {
        c->reusable = 0;
        http_gap_locked("ambiguous_response_framing");
    }
    if (c->active) {
        c->active = 0;
        --s_active_requests;
        sync_active_requests_locked();
        if (s_sole_request == c->req_id) s_sole_request = NULL;
    }
    if (!full) finish_handle_event_locked(&frame, SLIME_EV_RESPONSE_SENT, c->req_id);
}

/* Advance after a final response, repairing the dense heap-window index
 * after moving the pending exchange. DB ownership stays ambiguous until
 * all overlapping requests have retired. */
static void advance_response_locked(rec_conn_t *head) {
    rec_conn_t *next = head->next;
#ifdef SLIME_RECORD_HEAP
    pthread_mutex_lock(&s_heap_mu);
#endif
    next->rx = head->rx;
    next->rx_cap = head->rx_cap;
    next->rx_len = head->rx_len;
    next->overlapping_tail = head->overlapping_tail;
    next->tx = head->tx;
    next->tx_cap = head->tx_cap;
    next->tx_len = head->tx_len;
    *head = *next;
    *next = (rec_conn_t){0};
#ifdef SLIME_RECORD_HEAP
    if (head->heap_index) s_heap_windows[head->heap_index - 1] = head;
    pthread_mutex_unlock(&s_heap_mu);
#endif
}

static void consume_responses_locked(rec_conn_t *head, uint64_t ns) {
    size_t pos = 0;
    while (pos < head->tx_len) {
        const uint8_t *tx = head->tx + pos;
        size_t left = head->tx_len - pos;
        const uint8_t *hend = find_hdr_end(tx, left);
        if (!hend) break;
        size_t hlen = (size_t)(hend - tx);
        int exact;
        size_t clen = (size_t)parse_content_length(tx, hlen, 1, &exact);
        if (clen > left - hlen) {
            if (!exact) http_gap_locked("ambiguous_response_framing");
            break;
        }
        pos += hlen + clen;
        if (!head->next && pos < head->tx_len) exact = 0;
        if (head->pipelined && (hlen < 9 || memcmp(tx, "HTTP/1.1 ", 9))) exact = 0;
        record_response_locked(head, tx, hlen, clen, exact, NULL, NULL, ns);
        if (!head->reusable || !head->next) break;
        advance_response_locked(head);
    }
    head->tx_len -= pos;
    if (pos && head->tx_len) memmove(head->tx, head->tx + pos, head->tx_len);
}

static void enc_net_write(uint64_t handle, const uint8_t *buf, size_t n, uint64_t ns) {
    if (!s_rec_enabled) return;
    rec_conn_t *c = find_or_alloc_conn_locked(handle, 1);
    if (!c || c->resp_emitted) {
        http_gap_locked(c ? "unsupported_response_overlap" : "connection_limit_exceeded");
        return;
    }
    size_t hlen = whole_http_header(c, buf, n, 1);
    if (hlen) {
        record_response_locked(c, buf, hlen, n - hlen, 1, NULL, NULL, ns);
        return;
    }
    conn_append_buf_locked(&c->tx, &c->tx_len, &c->tx_cap, &c->tx_overflow, buf, n);
    if (c->tx_overflow) {
        c->resp_emitted = 1;
        c->reusable = 0;
        end_request_locked(c);
        s_rec_complete = 0;
        atomic_fetch_add_explicit(&s_rec_dropped_events, 1u, memory_order_relaxed);
        strncpy(s_incomplete_reason, "http_tx_limit_exceeded", sizeof(s_incomplete_reason) - 1u);
        return;
    }
    consume_responses_locked(c, ns);
}

void slime_runtime_record_net_write(uint64_t handle, const uint8_t *buf, size_t n) {
    if (n == 0u || !buf || !atomic_load_explicit(&slime_record_enabled, memory_order_relaxed)) return;
    if (rec_full_quiesced()) { drop_unbuilt_frame_fast(); return; }
    size_t copy_n = n > (SLIME_REC_HTTP_CAP + 1u) ? (SLIME_REC_HTTP_CAP + 1u) : n;
    rec_enqueue(REC_OP_NET_WRITE, 0u, 0u, handle, mono_ns(), NULL, buf, copy_n, NULL, 0u);
}

static void enc_net_close(uint64_t handle, uint64_t ns) {
    if (!s_rec_enabled) return;
    rec_conn_t *c = find_or_alloc_conn_locked(handle, 0);
    const char *rid = c ? c->req_id : "";
    if (c && (c->overlapping_tail || (c->pipelined && c->active)))
        http_gap_locked("incomplete_http_pipeline");
    if (c && c->req_emitted && !c->resp_emitted) {
        if (recording_full()) drop_unbuilt_frame_locked();
        else {
            json_buf frame = {0};
            begin_event(&frame, SLIME_EV_CLIENT_DISCONNECT, "ClientDisconnect", handle, 1, ns);
            json_text(&frame, "{\"reason\":\"close_before_response\"}");
            finish_handle_event_locked(&frame, SLIME_EV_CLIENT_DISCONNECT, rid);
        }
    }
    if (recording_full()) drop_unbuilt_frame_locked();
    else {
        json_buf frame = {0};
        begin_event(&frame, SLIME_EV_HANDLE_CLOSE, "HandleClose", handle, 1, ns);
        json_text(&frame, "{\"handle_kind\":\"NetConn\"}");
        finish_handle_event_locked(&frame, SLIME_EV_HANDLE_CLOSE, rid);
    }
    if (c) {
        end_request_locked(c);
        while (c->next) {
            rec_conn_t *next = c->next;
            c->next = next->next;
            end_request_locked(next);
            *next = (rec_conn_t){0};
        }
        free(c->rx);
        free(c->tx);
        memset(c, 0, sizeof(*c));
    }
}

void slime_runtime_record_net_close(uint64_t handle) {
    if (!atomic_load_explicit(&slime_record_enabled, memory_order_relaxed)) return;
    if (rec_full_quiesced()) { drop_unbuilt_frame_fast(); return; }
    rec_enqueue(REC_OP_NET_CLOSE, 0u, 0u, handle, mono_ns(), NULL, NULL, 0u, NULL, 0u);
}

#ifdef SLIME_CAP_DB_ACTIVE
static const char *outcome_name(uint8_t o) {
    switch (o) {
        case SLIME_DB_OUTCOME_COMMITTED: return "committed";
        case SLIME_DB_OUTCOME_ROLLED_BACK: return "rolled_back";
        case SLIME_DB_OUTCOME_UNCERTAIN: return "uncertain";
        default: return "none";
    }
}

/* Generated code sets this only across one synchronous DB entry point.
