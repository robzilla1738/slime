
void slime_runtime_record_note_exit(int code) {
    pthread_mutex_lock(&s_shutdown_mu);
    s_exit_code = code;
    if (code != 0) {
        atomic_store_explicit(&s_rec_failed, 1, memory_order_relaxed);
        if (!s_shutdown_noted) {
            strcpy(s_shutdown_reason, "exit_nonzero");
        }
    }
    pthread_mutex_unlock(&s_shutdown_mu);
}

void slime_runtime_record_note_lifecycle(
    const char *reason,
    const char *signal,
    int exit_code,
    uint32_t signal_count,
    uint32_t reload_count,
    int timed_out,
    uint64_t elapsed_ms,
    uint64_t limit_ms,
    uint64_t completed_tasks,
    uint64_t cancelled_tasks) {
    pthread_mutex_lock(&s_shutdown_mu);
    if (reason && reason[0] != '\0') {
        snprintf(s_shutdown_reason, sizeof(s_shutdown_reason), "%s", reason);
    }
    if (signal && signal[0] != '\0') {
        snprintf(s_shutdown_signal, sizeof(s_shutdown_signal), "%s", signal);
    }
    s_exit_code = exit_code;
    s_signal_count = signal_count;
    s_reload_count = reload_count;
    s_shutdown_timed_out = timed_out ? 1u : 0u;
    s_shutdown_elapsed_ms = elapsed_ms;
    s_shutdown_limit_ms = limit_ms;
    s_shutdown_completed = completed_tasks;
    s_shutdown_cancelled = cancelled_tasks;
    s_shutdown_noted = 1u;
    pthread_mutex_unlock(&s_shutdown_mu);
    if (timed_out || (reason && strstr(reason, "_twice") != NULL)) {
        atomic_store_explicit(&s_rec_failed, 1, memory_order_relaxed);
    }
}

void slime_runtime_record_finish(int failed) {
    if (failed) atomic_store_explicit(&s_rec_failed, 1, memory_order_relaxed);
    pthread_mutex_lock(&s_life_mu);
    if (s_enc_running) {
        rec_enqueue(REC_OP_FINISH, 0u, 0u, 0u, 0u, NULL, NULL, 0u, NULL, 0u);
        rec_drain_encoder();
    } else {
        flush_archive_locked();
    }
    pthread_mutex_unlock(&s_life_mu);
}

static pthread_once_t s_mu_once = PTHREAD_ONCE_INIT;
static void init_recorder_mutexes(void) {
#if defined(__linux__) && defined(PTHREAD_MUTEX_ADAPTIVE_NP)
    init_adaptive_mutex(&s_q_mu);
#ifdef SLIME_RECORD_HEAP
    init_adaptive_mutex(&s_heap_mu);
#endif
#ifdef SLIME_CAP_DB_ACTIVE
    init_adaptive_mutex(&s_prefix_mu);
#endif
#endif
}

void slime_runtime_record_init(int argc, char **argv) {
    const char *policy = getenv("SLIME_RECORD_POLICY");
    const char *out = getenv("SLIME_RECORD_OUT");
    int has_policy = 0, has_out = 0;
    for (int i = 1; i < argc; i++) {
        if (strcmp(argv[i], "--") == 0) break;
        int is_policy = strcmp(argv[i], "--record-policy") == 0;
        if (!is_policy && strcmp(argv[i], "--record-out") != 0) continue;
        if (i + 1 >= argc || !argv[i + 1][0] || !strncmp(argv[i + 1], "--", 2)
            || (is_policy ? has_policy : has_out)) {
            fputs("slime: recording disabled, invalid recorder arguments\n", stderr);
            return;
        }
        if (is_policy) { policy = argv[++i]; has_policy = 1; }
        else { out = argv[++i]; has_out = 1; }
    }
    if (!out || out[0] == '\0') return;
    pthread_once(&s_mu_once, init_recorder_mutexes);
    pthread_once(&s_deny_once, init_deny_matcher_once);
    pthread_mutex_lock(&s_life_mu);
    if (s_enc_running || s_rec_enabled) {
        pthread_mutex_unlock(&s_life_mu);
        return;
    }
    s_frame_budget = SLIME_REC_MAX_BYTES;
    s_event_budget = SIZE_MAX;
    s_rec_tier = 0; s_ring_bytes = 0u; s_sample_every = 1u; s_compress_content = 1; s_ring_ev_seen = 0u;
    pthread_mutex_lock(&s_pub_mu);
    memset(s_public_labels, 0, sizeof(s_public_labels));
    memset(s_public_labels_cold, 0, sizeof(s_public_labels_cold));
    s_retention_enabled = 0;
    atomic_store_explicit(&s_frame_full, 0, memory_order_release);
    s_rec_mode = 2; /* default all when --record-out supplied */
    if (policy) parse_policy_file(policy);
    else rebuild_deny_matcher();
    if (s_rec_mode == 0 || strlen(out) >= sizeof(s_out_path)) {
        clear_strings(&s_extra_deny, &s_extra_deny_len, &s_extra_deny_cap);
        pthread_mutex_unlock(&s_pub_mu);
        pthread_mutex_unlock(&s_life_mu);
        if (strlen(out) >= sizeof(s_out_path))
            fputs("slime: recording disabled, output path too long\n", stderr);
        return;
    }
#ifdef SLIME_CAP_DB_ACTIVE
    s_pub_active = 1;
#endif
    pthread_mutex_unlock(&s_pub_mu);

    memcpy(s_out_path, out, strlen(out) + 1u);
    s_rec_enabled = 1;
#ifdef SLIME_RECORD_HEAP
    s_heap_epoch = s_heap_live = 0;
    s_global_alloc_count = 0u;
    s_global_alloc_bytes = (rec_u128_t){0u, 0u};
    s_global_copy_ops = (rec_u128_t){0u, 0u};
    s_global_copy_bytes = (rec_u128_t){0u, 0u};
    s_heap_invalid = 0;
    s_window_count = 0;
#endif
    s_rec_flushed = 0;
    s_rec_failed = 0;
    s_rec_complete = 1;
    s_rec_dropped_events = 0u;
    s_rec_dropped_bytes = 0u;
    s_rec_bytes = 0u;
    s_incomplete_reason[0] = '\0';
    pthread_mutex_lock(&s_shutdown_mu);
    strcpy(s_shutdown_reason, "normal");
    strcpy(s_shutdown_signal, "none");
    s_exit_code = 0;
    s_signal_count = 0u;
    s_reload_count = 0u;
    s_shutdown_timed_out = 0u;
    s_shutdown_elapsed_ms = 0u;
    s_shutdown_limit_ms = 0u;
    s_shutdown_completed = 0u;
    s_shutdown_cancelled = 0u;
    s_shutdown_noted = 0u;
    pthread_mutex_unlock(&s_shutdown_mu);
    s_active_requests = 0;
    sync_active_requests_locked();
    s_sole_request = NULL;
    s_saw_http = 0;
    s_http_req_counter = 0u;
    memset(s_conns, 0, sizeof(s_conns));
    memset(s_pending, 0, sizeof(s_pending));

    rec_sync_queue_limits(s_frame_budget);
    size_t out_len = strlen(out);
    int want_ring = s_rec_tier == 1 || s_ring_bytes > 0u ||
        (out_len >= 10u && !strcasecmp(out + out_len - 10u, ".slimering"));
    if (want_ring && !mm_ring_open(out, s_ring_bytes ? s_ring_bytes : (32u * 1024u * 1024u))) {
        s_rec_enabled = 0;
        fputs("slime: recording disabled, mmap ring open failed\n", stderr);
        pthread_mutex_unlock(&s_life_mu);
        return;
    }
    pthread_mutex_lock(&s_q_mu);
    if (s_mm_base) s_q_watermark_bytes = REC_SLAB_BYTES;
    s_q_free = NULL;
    s_q_cur = NULL;
    s_q_head = s_q_tail = NULL;
    s_q_alloc_slabs = 0u;
    s_q_queued_bytes = 0u;
    s_q_woken = 0;
    s_q_stop = 0;
    s_q_flush_req = s_q_flush_done = 0u;
    s_q_active = 1;
    atomic_fetch_add_explicit(&s_q_epoch, 1u, memory_order_release);
    init_live_archive_locked();
    if (pthread_create(&s_enc_thread, NULL, encoder_main, NULL) != 0) {
        mm_ring_close();
        close_live_archive(1);
        s_q_active = 0;
        pthread_mutex_unlock(&s_q_mu);
        pthread_mutex_lock(&s_pub_mu);
#ifdef SLIME_CAP_DB_ACTIVE
        s_pub_active = 0;
#endif
        clear_strings_raw(&s_extra_deny, &s_extra_deny_len, &s_extra_deny_cap);
        clear_deny_matcher(&s_deny_matcher);
        pthread_mutex_unlock(&s_pub_mu);
        s_rec_enabled = 0;
        fputs("slime: recording disabled, encoder thread creation failed\n", stderr);
        pthread_mutex_unlock(&s_life_mu);
        return;
    }
    s_enc_running = 1;
    pthread_mutex_unlock(&s_q_mu);

    atomic_store_explicit(&slime_record_enabled, 1, memory_order_seq_cst);
    atomic_store_explicit(&slime_record_events_active, 1, memory_order_seq_cst);
    sync_heap_active_locked(s_rec_tier == 0, 0, 0);
    pthread_once(&s_atexit_once, register_atexit_once);
    pthread_mutex_unlock(&s_life_mu);
}

static rec_conn_t *find_or_alloc_conn_locked(uint64_t h, int create) {
    /* O(1) hit path indexed by packed 1-based socket slot ID. On miss, scan
     * so mixed synthetic handle IDs can never allocate duplicate entries. */
    uint32_t slot = (uint32_t)(h & 0xffffffffu);
    rec_conn_t *preferred = (slot >= 1u && slot <= SLIME_REC_MAX_CONNS) ? &s_conns[slot - 1u] : NULL;
    if (preferred && preferred->used && preferred->handle == h) return preferred;
    rec_conn_t *free_slot = (preferred && !preferred->used) ? preferred : NULL;
    for (size_t i = 0; i < SLIME_REC_MAX_CONNS; i++) {
        if (s_conns[i].used && s_conns[i].handle == h) return &s_conns[i];
        if (!s_conns[i].used && !free_slot) free_slot = &s_conns[i];
    }
    if (create && free_slot) {
        memset(free_slot, 0, sizeof(*free_slot));
        free_slot->used = 1;
        free_slot->handle = h;
        return free_slot;
    }
    return NULL;
}

static void conn_append_buf_locked(
    uint8_t **buf, size_t *len, size_t *cap, int *overflow, const uint8_t *src, size_t n) {
    if (*overflow || n == 0u) return;
    if (n > SLIME_REC_HTTP_CAP - *len) {
        *overflow = 1;
        return;
    }
    if (*len + n > *cap) {
        size_t ncap = (*cap) ? (*cap * 2u) : 1024u;
        while (ncap < *len + n) ncap *= 2u;
        if (ncap > SLIME_REC_HTTP_CAP) ncap = SLIME_REC_HTTP_CAP;
        uint8_t *nb = (uint8_t *)realloc(*buf, ncap);
        if (!nb) {
            *overflow = 1;
            return;
        }
        *buf = nb;
        *cap = ncap;
    }
    memcpy(*buf + *len, src, n);
    *len += n;
}

static const uint8_t *find_hdr_end(const uint8_t *buf, size_t len) {
    if (len < 4u) return NULL;
    const uint8_t *p = buf;
    const uint8_t *end = buf + len - 3u;
    while (p < end) {
        const uint8_t *r = (const uint8_t *)memchr(p, '\r', (size_t)(end - p));
        if (!r) return NULL;
        if (r[1] == '\n' && r[2] == '\r' && r[3] == '\n') return r + 4u;
        p = r + 1u;
    }
    return NULL;
}

/* Keep the historical body's first Content-Length for replay. A heap
 * interval additionally needs unambiguous framing, never a chunked prefix. */
static long parse_content_length(const uint8_t *buf, size_t hdr_len, int response, int *exact) {
    int found = 0;
    long length = 0;
    *exact = 1;
    size_t i = 0u;
    while (i < hdr_len && buf[i] != '\n') i++;
    if (i < hdr_len) i++;
    while (i < hdr_len) {
        size_t ls = i;
        while (i < hdr_len && buf[i] != '\n') i++;
        size_t le = i;
        if (le > ls && buf[le - 1u] == '\r') le--;
        if (i < hdr_len) i++;
        /* Reject folded or malformed fields instead of interpreting
         * their trailing bytes as the start of another exchange. */
        if (le > ls) {
            size_t key = ls;
            while (key < le && buf[key] != ':') {
                if (buf[key] <= ' ' || buf[key] >= 127) *exact = 0;
                key++;
            }
            if (key == ls || key == le) *exact = 0;
        }
        if (le - ls >= 18u && strncasecmp((const char *)(buf + ls), "Transfer-Encoding:", 18u) == 0)
            *exact = 0;
        if (le - ls >= 15u && strncasecmp((const char *)(buf + ls), "Content-Length:", 15u) == 0) {
            size_t p = ls + 15u;
            while (p < le && (buf[p] == ' ' || buf[p] == '\t')) p++;
            char tmp[32];
            size_t tl = (le - p < 31u) ? (le - p) : 31u;
            memcpy(tmp, buf + p, tl);
            tmp[tl] = '\0';
            char *end = NULL;
            long v = strtol(tmp, &end, 10);
            if (found || p == le || !isdigit(buf[p]) || le - p != tl || v > SLIME_REC_HTTP_CAP)
                *exact = 0;
            if (!found && end != tmp && v >= 0) {
                found = 1;
                length = v;
            }
            while (*end == ' ' || *end == '\t') ++end;
            if (end != tmp + tl) *exact = 0;
        }
    }
    if (response && !found) *exact = 0;
    return length;
}

/* Borrow callback bytes only for a single, exactly framed message with
 * no buffered or overlapping exchange. Keep the same size limit as the
 * assembly buffers. Partial messages and pipelines still use their FIFO. */
static size_t whole_http_header(const rec_conn_t *c, const uint8_t *buf, size_t n, int response) {
    if (n > SLIME_REC_HTTP_CAP || c->rx_len || c->tx_len || c->rx_overflow || c->tx_overflow ||
        c->next || c->pipelined || c->overlapping_tail || c->req_emitted != response ||
        (response && !c->reusable)) return 0;
    const uint8_t *end = find_hdr_end(buf, n);
    if (!end) return 0;
    size_t hlen = (size_t)(end - buf);
    int exact;
    size_t clen = (size_t)parse_content_length(buf, hlen, response, &exact);
    return exact && clen == n - hlen ? hlen : 0;
}

static char *finish_event_locked(json_buf *mem) {
    char *json = json_finish(mem);
    if (!json) {
        s_rec_complete = 0;
        atomic_fetch_add_explicit(&s_rec_dropped_events, 1u, memory_order_relaxed);
        strcpy(s_incomplete_reason, mem->failed == JSON_BAD_SNAPSHOT ? "invalid_store_snapshot" : "recorder_oom");
    }
    return json;
}

static void begin_event(json_buf *mem, uint16_t kind, const char *name,
                        uint64_t handle, int present, uint64_t ns) {
    /* A failed reservation is only a missed optimization. The ordinary
     * builder still gets to try its smaller initial allocation. */
    enum { BLOCK = 65536 };
    if (s_tail.cap >= 512u) {
        *mem = s_tail;
    } else if (!s_frame_full && s_frames_len < s_event_budget &&
               s_frame_budget >= s_rec_bytes + BLOCK && s_event_budget - s_frames_len >= 16u) {
        mem->data = malloc(BLOCK);
        if (mem->data) mem->cap = BLOCK;
    } else if (!s_frame_full && s_frames_len < s_event_budget &&
               s_frame_budget >= s_rec_bytes + 16384u && s_event_budget - s_frames_len >= 16u) {
        mem->data = malloc(16384u);
        if (mem->data) mem->cap = 16384u;
    }
    json_text(mem, "{\"callers\":[],\"handle\":");
    if (present) {
        json_text(mem, "{\"gen\":");
        json_uint(mem, handle >> 32);
        json_text(mem, ",\"packed\":");
        json_uint(mem, handle);
        json_text(mem, ",\"slot\":");
        json_uint(mem, (uint32_t)handle);
        json_char(mem, '}');
    } else {
        json_text(mem, "null");
    }
    json_text(mem, ",\"kind\":");
    json_uint(mem, kind);
    json_text(mem, ",\"kind_name\":\"");
    json_text(mem, name);
    json_text(mem, "\",\"monotonic_ns\":");
    json_uint(mem, ns);
    json_text(mem, ",\"payload\":");
}

static void finish_handle_event_locked(json_buf *mem, uint16_t kind, const char *req_id) {
    json_text(mem, ",\"request_id\":");
    json_escape_append(mem, req_id ? req_id : "", req_id ? strlen(req_id) : 0u);
    json_text(mem, ",\"seq\":");
    json_uint(mem, s_rec_seq);
    json_text(mem, ",\"span\":null,\"task_id\":0}");
    if (finish_event_locked(mem)) push_frame_locked(kind, mem);
}

/* Once full, preserve the number of omitted events without allocating or
 * serializing discarded frames. Only their header size is known. */
static void drop_unbuilt_frame_locked(void) {
    atomic_fetch_add_explicit(&s_rec_dropped_events, 1u, memory_order_relaxed);
    atomic_fetch_add_explicit(&s_rec_dropped_bytes, 22u, memory_order_relaxed);
}

static inline void drop_unbuilt_frame_fast(void) {
    rec_tls_t *t = s_tls_ptr;
    if (__builtin_expect(t != NULL, 1)) {
        uint64_t epoch = atomic_load_explicit(&s_q_epoch, memory_order_acquire);
        if (__builtin_expect(t->epoch != epoch, 0)) t = rec_tls_ensure(epoch);
        if (__builtin_expect(t != NULL, 1)) {
            t->drop_ev += 1u;
            t->drop_by += 22u;
            if (__builtin_expect(t->drop_ev >= REC_TLS_DROP_BATCH, 0)) rec_flush_drops_tls(t);
            return;
        }
    }
    drop_unbuilt_frame_locked();
}

/* Decode escapes only for matching field names. Keep original spelling in
 * the captured JSON. Decoded UTF-8 never exceeds the encoded key length. */
static int decode_json_key(const uint8_t *key, size_t len, char *decoded, size_t *written) {
    size_t n = 0;
    uint32_t high = 0;
    for (size_t i = 0; i < len; i++) {
        if (high && (key[i] != '\\' || i + 1 >= len || key[i + 1] != 'u')) return 0;
        if (key[i] != '\\') {
            if (key[i] < 0x20) return 0;
            decoded[n++] = (char)key[i];
            continue;
        }
        if (++i == len) return 0;
        if (key[i] != 'u') {
            static const char codes[] = "\"\\/bfnrt";
            const char *code = strchr(codes, key[i]);
            if (!key[i] || !code) return 0;
            decoded[n++] = "\"\\/\b\f\n\r\t"[code - codes];
            continue;
        }
        if (len - i < 5u) return 0;
        uint32_t cp = 0;
        for (int digit = 0; digit < 4; digit++) {
            int c = tolower(key[++i]);
            if (!isxdigit(c)) return 0;
            cp = 16u * cp + (unsigned)(c <= '9' ? c - '0' : c - 'a' + 10);
        }
        if (high) {
            if (cp < 0xdc00u || cp > 0xdfffu) return 0;
            cp = 0x10000u + ((high - 0xd800u) << 10) + (cp - 0xdc00u);
            high = 0;
        } else if (cp >= 0xd800u && cp <= 0xdbffu) {
            high = cp;
            continue;
        } else if (!cp || (cp >= 0xdc00u && cp <= 0xdfffu)) {
            return 0;
        }
        if (cp <= 0x7fu) {
            decoded[n++] = (char)cp;
            continue;
        }
        if (cp <= 0x7ffu) {
            decoded[n++] = (char)(0xc0u | (cp >> 6));
        } else {
            if (cp <= 0xffffu) {
                decoded[n++] = (char)(0xe0u | (cp >> 12));
            } else {
                decoded[n++] = (char)(0xf0u | (cp >> 18));
                decoded[n++] = (char)(0x80u | ((cp >> 12) & 63u));
            }
            decoded[n++] = (char)(0x80u | ((cp >> 6) & 63u));
        }
        decoded[n++] = (char)(0x80u | (cp & 63u));
    }
    *written = n;
    return !high;
}

static int redact_key_ex(const uint8_t *key, size_t len, rec_notes_t *notes) {
    const char *name = (const char *)key;
    char *decoded = NULL;
    if (memchr(key, '\\', len) || memchr(key, 0, len)) {
        decoded = malloc(len);
        if (!decoded || !decode_json_key(key, len, decoded, &len)) {
            free(decoded);
            if (notes) notes_redact(notes, "escaped_key", 11u);
            else record_redacted_field_locked("escaped_key", 11u);
            return 1;
        }
        name = decoded;
    }
    int denied = notes ? tls_denied_label(name, len) : denied_label_locked(name, len);
    if (denied) {
        if (notes) notes_redact(notes, name, len);
        else record_redacted_field_locked(name, len);
    }
    free(decoded);
    return denied;
}

/* Return the offset after the closing quote, or len for a truncated string. */
static size_t string_end(const uint8_t *body, size_t len, size_t i) {
    for (i++; i < len; i++) {
        if (body[i] == '"') return i + 1;
        if (body[i] == '\\' && i + 1 < len) i++;
    }
    return len;
}

/* A denied key covers its entire value, including all container children.
 * Strings may contain punctuation, so only count structural delimiters. */
static size_t redacted_value_end(const uint8_t *body, size_t len, size_t i) {
    size_t depth = 0;
    while (i < len) {
        uint8_t c = body[i];
        if (c == '"') {
            i = string_end(body, len, i);
            continue;
        }
        if (!depth && (c == ',' || c == '}' || c == ']')) break;
        if (c == '{' || c == '[') depth++;
        if (c == '}' || c == ']') depth--;
        i++;
    }
    return i;
}

/* Decode names only. A malformed or ambiguous escape cannot establish
 * that a field is public. Never persist fragments of a sensitive query. */
static int private_query_ex(const char *text, size_t len, rec_notes_t *notes) {
    const char *query = memchr(text, '?', len);
    if (!query) return 0;
    if (denies_field("query")) return 1;
    const char *end = text + len;
    char name[256];
    const char *p = query + 1;
    while (p < end) {
        size_t n = 0;
        while (p < end && *p != '=' && *p != '&' && *p != ';') {
            unsigned char c = (unsigned char)*p++;
            if (c == '%') {
                if (end - p < 2 || !isxdigit((unsigned char)p[0]) || !isxdigit((unsigned char)p[1])) return 1;
                char hex[] = {p[0], p[1], 0};
                c = (unsigned char)strtoul(hex, NULL, 16);
                if (!c || strchr("%&;=?", c)) return 1;
                p += 2;
            } else if (c == '+') {
                c = ' ';
            }
            if (n == sizeof(name)) return 1;
            name[n++] = (char)c;
        }
        if (notes ? tls_denied_label(name, n) : denied_label_locked(name, n)) return 1;
        while (p < end && *p != '&' && *p != ';') p++;
        if (p < end) p++;
    }
    return 0;
}

static void write_redacted_body_ex(
    json_buf *mem, const uint8_t *body, size_t body_len, int hide, rec_notes_t *notes) {
    if (body_len == 0u) {
        json_text(mem, "\"\"");
        return;
    }
    if (hide || denies_field("raw_body")) {
        if (notes) {
            notes_redact(notes, "raw_body", 8u);
            if (!notes->incomplete) strcpy(notes->reason, "redacted_body");
            notes->incomplete = 1;
        } else {
            record_redacted_field_locked("raw_body", 8u);
            if (s_rec_complete) strcpy(s_incomplete_reason, "redacted_body");
            s_rec_complete = 0;
        }
        json_text(mem, "\"<REDACTED>\"");
        return;
    }
    if (!memchr(body, '"', body_len)) {
        json_char(mem, '"');
        json_string_content(mem, (const char *)body, body_len);
        json_char(mem, '"');
        return;
    }
    /* Stream only approved spans, escaping once for the containing frame. */
    json_char(mem, '"');
    size_t i = 0u, copy_from = 0u;
    while (i < body_len) {
        if (body[i] != '"') { i++; continue; }
        size_t key = i + 1;
        i = string_end(body, body_len, i);
        size_t colon = i;
        while (colon < body_len && isspace(body[colon])) colon++;
        if (colon == body_len || body[colon] != ':' || !redact_key_ex(body + key, i - key - 1, notes)) continue;
        i = colon + 1;
        while (i < body_len && isspace(body[i])) i++;
        json_string_content(mem, (const char *)body + copy_from, i - copy_from);
        json_text(mem, "\\\"<REDACTED>\\\"");
        i = redacted_value_end(body, body_len, i);
        copy_from = i;
    }
    json_string_content(mem, (const char *)body + copy_from, body_len - copy_from);
    json_char(mem, '"');
}

static void write_redacted_body_locked(json_buf *mem, const uint8_t *body, size_t body_len, int hide) {
    write_redacted_body_ex(mem, body, body_len, hide, NULL);
}

static void end_request_locked(rec_conn_t *c) {
    if (!c->active) return;
#ifdef SLIME_RECORD_HEAP
    pthread_mutex_lock(&s_heap_mu);
    retire_window_locked(c);
    pthread_mutex_unlock(&s_heap_mu);
#endif
    c->active = 0;
    --s_active_requests;
    sync_active_requests_locked();
    if (s_sole_request == c->req_id) s_sole_request = NULL;
}

static void http_gap_locked(const char *reason) {
    if (s_rec_complete) snprintf(s_incomplete_reason, sizeof(s_incomplete_reason), "%s", reason);
    s_rec_complete = 0;
    atomic_fetch_add_explicit(&s_rec_dropped_events, 1u, memory_order_relaxed);
}

/* Reset message identity, privacy flags, EOF and per-request heap counters.
 * The socket and the two bounded buffer allocations survive keep-alive. */
static void next_request_locked(rec_conn_t *c) {
    *c = (rec_conn_t){
        .used = 1, .handle = c->handle,
        .rx = c->rx, .rx_cap = c->rx_cap, .rx_len = c->rx_len,
        .overlapping_tail = c->overlapping_tail,
        .tx = c->tx, .tx_cap = c->tx_cap,
    };
}

static void enc_net_accept(uint64_t handle, uint64_t ns) {
    if (!s_rec_enabled) return;
    if (!find_or_alloc_conn_locked(handle, 1)) http_gap_locked("connection_limit_exceeded");
    if (recording_full()) { drop_unbuilt_frame_locked(); return; }
    json_buf frame = {0};
    begin_event(&frame, SLIME_EV_HANDLE_OPEN, "HandleOpen", handle, 1, ns);
    json_text(&frame, "{\"handle_kind\":\"NetConn\"}");
    finish_handle_event_locked(&frame, SLIME_EV_HANDLE_OPEN, "");
}

/* The proof driver binds its client before connect and publishes that port
 * in network byte order next to its private recording. Keep this control
 * channel out of both application HTTP bytes and the public Net ABI. */
int slime_runtime_record_replay_peer(uint16_t port) {
    const char *recording = getenv("SLIME_RECORD_OUT");
    if (!recording || strlen(recording) >= sizeof(s_out_path)) return -1;
    char path[sizeof(s_out_path) + sizeof(".peer")];
    snprintf(path, sizeof(path), "%s.peer", recording);
    int fd = open(path, O_RDONLY | O_NONBLOCK | O_NOFOLLOW | O_CLOEXEC);
    if (fd < 0) return -1;
    uint8_t bytes[2];
    struct stat st;
    int valid = fstat(fd, &st) == 0 && S_ISREG(st.st_mode)
        && read(fd, bytes, sizeof(bytes)) == (ssize_t)sizeof(bytes);
    close(fd);
    if (!valid) return -1;
    return port == ((uint16_t)bytes[0] << 8 | bytes[1]);
}

void slime_runtime_record_net_accept(uint64_t handle) {
    if (!atomic_load_explicit(&slime_record_enabled, memory_order_relaxed)) return;
    if (rec_full_quiesced()) { drop_unbuilt_frame_fast(); return; }
    rec_enqueue(REC_OP_NET_ACCEPT, 0u, 0u, handle, mono_ns(), NULL, NULL, 0u, NULL, 0u);
}

/* Serialize RequestStart payload from immutable message bytes. When notes != NULL,
 * runs completely outside s_rec_mu using the thread-local label cache. */
static void build_request_payload(
    json_buf *mem, const uint8_t *rx, size_t hlen, size_t clen, int exact,
    char req_id_out[128], int *pipeline_ok_out, int *private_target_out, rec_notes_t *notes) {
    size_t rl_end = 0u;
    while (rl_end < hlen && rx[rl_end] != '\r' && rx[rl_end] != '\n') rl_end++;
    const char *m_ptr = (const char *)rx;
    size_t m_len = 0u;
    while (m_len < rl_end && rx[m_len] != ' ') m_len++;
    size_t p_start = (m_len < rl_end) ? (m_len + 1u) : rl_end;
    size_t p_end = p_start;
    while (p_end < rl_end && rx[p_end] != ' ') p_end++;

    *pipeline_ok_out = exact && m_len && p_end > p_start && rl_end - p_end == 9u
        && !memcmp(rx + p_end, " HTTP/1.1", 9u)
        && !(m_len == 4 && !memcmp(rx, "HEAD", 4))
        && !(m_len == 7 && !memcmp(rx, "CONNECT", 7));
    req_id_out[0] = '\0';
    int priv = 0;

    json_text(mem, "{\"method\":");
    json_escape_append(mem, m_ptr, m_len);
    json_text(mem, ",\"path\":");
    const char *path = (const char *)rx + p_start;
    size_t path_len = p_end - p_start;
    int hide_path = denies_field("path");
    if (hide_path) {
        priv = 1;
        if (notes) {
            notes->force_reason = 1;
            notes->incomplete = 1;
            strcpy(notes->reason, "redacted_path");
            notes_redact(notes, "path", 4u);
            notes_redact(notes, "headers", 7u);
        } else {
            s_rec_complete = 0;
            strcpy(s_incomplete_reason, "redacted_path");
            record_redacted_field_locked("path", 4u);
            record_redacted_field_locked("headers", 7u);
        }
        json_text(mem, "\"<REDACTED>\"");
    } else if (private_query_ex(path, path_len, notes)) {
        priv = 1;
        if (notes) {
            notes->force_reason = 1;
            notes->incomplete = 1;
            strcpy(notes->reason, "redacted_query");
            notes_redact(notes, "query", 5u);
        } else {
            s_rec_complete = 0;
            strcpy(s_incomplete_reason, "redacted_query");
            record_redacted_field_locked("query", 5u);
        }
        json_text(mem, "\"<REDACTED>\"");
    } else {
        json_escape_append(mem, path, path_len);
    }
    json_text(mem, ",\"headers\":{");
    size_t hi = (rl_end < hlen && rx[rl_end] == '\r') ? rl_end + 2u : rl_end + 1u;
    int first_h = 1;
    while (!hide_path && hi < hlen) {
        size_t ls = hi;
        while (hi < hlen && rx[hi] != '\n') hi++;
        size_t le = hi;
        if (le > ls && rx[le - 1u] == '\r') le--;
        if (hi < hlen) hi++;
        if (le == ls) break;
        size_t col = ls;
        while (col < le && rx[col] != ':') col++;
        if (col == le) continue;
        const char *hn = (const char *)(rx + ls);
        size_t hnl = col - ls;
        size_t vs = col + 1u;
        while (vs < le && (rx[vs] == ' ' || rx[vs] == '\t')) vs++;
        const char *hv = (const char *)(rx + vs);
        size_t hvl = le - vs;
        int hide_url = private_query_ex(hv, hvl, notes);
        if (hide_url) {
            priv = 1;
            if (notes) {
                notes->force_reason = 1;
                notes->incomplete = 1;
                strcpy(notes->reason, "redacted_query");
                notes_redact(notes, "query", 5u);
            } else {
                s_rec_complete = 0;
                strcpy(s_incomplete_reason, "redacted_query");
                record_redacted_field_locked("query", 5u);
            }
        }
        int denied = hide_url || (notes ? tls_denied_label(hn, hnl) : denied_label_locked(hn, hnl));
        int identity = hnl == 12u && strncasecmp(hn, "X-Request-Id", 12u) == 0 && hvl > 0u;
        if (identity && (req_id_out[0] || hvl >= 128u || memchr(hv, 0, hvl))) {
            *pipeline_ok_out = 0;
            if (notes) notes->ambiguous_id = 1;
            else http_gap_locked("ambiguous_request_identity");
        }
        if (identity && denied) {
            if (notes) {
                notes->force_reason = 1;
                notes->incomplete = 1;
                strcpy(notes->reason, "redacted_request_id");
            } else {
                s_rec_complete = 0;
                strcpy(s_incomplete_reason, "redacted_request_id");
            }
        } else if (identity) {
            size_t copy = (hvl < 127u) ? hvl : 127u;
            memcpy(req_id_out, hv, copy);
            req_id_out[copy] = '\0';
        }
        if (!first_h) json_char(mem, ',');
        first_h = 0;
        json_escape_append(mem, hn, hnl);
        json_char(mem, ':');
        if (denied) {
            if (notes) notes_redact(notes, hn, hnl);
            else record_redacted_field_locked(hn, hnl);
            json_text(mem, "\"<REDACTED>\"");
        } else {
            json_escape_append(mem, hv, hvl);
        }
    }
    json_text(mem, "},\"body\":");
    write_redacted_body_ex(mem, rx + hlen, clen, priv, notes);
    json_text(mem, ",\"raw_len\":");
    json_uint(mem, hlen + clen);
    json_char(mem, '}');
    *private_target_out = priv;
}
