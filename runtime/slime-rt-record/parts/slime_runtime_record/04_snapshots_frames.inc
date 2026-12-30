/* SQLite still supplies a fresh snapshot on every event. Reuse only the
 * already-encoded row prefix whose complete binary column names, types and
 * values match this snapshot. Table metadata is always encoded afresh.
 * The hash only chooses a slot. Never accept a hash as proof of equality.
 * At most four 128 KiB entries, only when no redaction was required. */
typedef struct {
    uint8_t *bytes;
    size_t raw, encoded, raw_cap, encoded_cap;
    uint32_t rows, columns;
} row_prefix;

static row_prefix s_prefixes[4];
static pthread_mutex_t s_prefix_mu = PTHREAD_MUTEX_INITIALIZER;

static void clear_prefixes_locked(void) {
    pthread_mutex_lock(&s_prefix_mu);
    for (size_t i = 0; i < 4; ++i) free(s_prefixes[i].bytes);
    memset(s_prefixes, 0, sizeof(s_prefixes));
    pthread_mutex_unlock(&s_prefix_mu);
}

static void save_prefix_locked(row_prefix *entry, const uint8_t *data, size_t raw,
                               const json_buf *mem, size_t start, uint32_t rows, uint32_t columns,
                               int append) {
    if (mem->failed || rows < 8u || !columns || s_frame_full) return;
    size_t encoded = mem->len - start;
    size_t cap = s_frame_budget / 4;
    if (cap > 128 * 1024) cap = 128 * 1024;
    if (raw > cap || encoded > cap - raw || !encoded) return;
    /* Append only the new suffix of an exactly matched prefix. Reserve
     * separate space for raw and JSON bytes in the same allocation, so a
     * new row need not move all previous rows. Growth stays under cap. */
    size_t old_raw = append ? entry->raw : 0;
    size_t old_encoded = append ? entry->encoded : 0;
    if (raw > entry->raw_cap || encoded > entry->encoded_cap) {
        size_t raw_cap = raw * 2;
        if (raw_cap > cap - encoded) raw_cap = cap - encoded;
        size_t encoded_cap = encoded * 2;
        if (encoded_cap > cap - raw_cap) encoded_cap = cap - raw_cap;
        uint8_t *bytes = realloc(entry->bytes, raw_cap + encoded_cap);
        if (!bytes) return;
        /* A different table may previously have occupied this slot and
         * left spare capacity biased toward either representation. */
        old_raw = old_encoded = 0;
        entry->bytes = bytes;
        entry->raw_cap = raw_cap;
        entry->encoded_cap = encoded_cap;
    }
    memcpy(entry->bytes + old_raw, data + old_raw, raw - old_raw);
    memcpy(entry->bytes + entry->raw_cap + old_encoded,
           mem->data + start + old_encoded, encoded - old_encoded);
    entry->raw = raw;
    entry->encoded = encoded;
    entry->rows = rows;
    entry->columns = columns;
}

static void write_single_slmp_table(
    json_buf *mem, const uint8_t *p, size_t len, rec_notes_t *notes) {
    if (!p || len < 30u || memcmp(p, "SLMP", 4) != 0) {
        mem->failed = JSON_BAD_SNAPSHOT;
        return;
    }
    size_t pos = 4u;
    uint32_t ver = rd_u32_le(p + pos); pos += 4u;
    uint64_t connection = 0;
    uint8_t mode = 0;
    if (ver == 2) {
        if (len < 39u) { mem->failed = JSON_BAD_SNAPSHOT; return; }
        connection = rd_u64_le(p + pos); pos += 8;
        mode = p[pos++];
        if (!connection || mode > 2) { mem->failed = JSON_BAD_SNAPSHOT; return; }
    }
    uint64_t schema_v = rd_u64_le(p + pos); pos += 8u;
    uint64_t user_v = rd_u64_le(p + pos); pos += 8u;
    if ((ver != 1u && ver != 2u) || pos + 2u > len) { mem->failed = JSON_BAD_SNAPSHOT; return; }
    uint16_t tlen = rd_u16_le(p + pos); pos += 2u;
    if (pos + tlen + 4u > len) { mem->failed = JSON_BAD_SNAPSHOT; return; }
    const char *tname = (const char *)(p + pos); pos += tlen;
    uint32_t ddl_len = rd_u32_le(p + pos); pos += 4u;
    if (pos + ddl_len + 8u > len) { mem->failed = JSON_BAD_SNAPSHOT; return; }
    const char *ddl = (const char *)(p + pos);
    pos += ddl_len;
    uint32_t col_count = rd_u32_le(p + pos); pos += 4u;
    uint32_t row_count = rd_u32_le(p + pos); pos += 4u;

    size_t columns_start = pos;
    /* Most tables fit on the stack. Wide tables use one allocation,
     * and a truncated column list can never become a complete prestate. */
    typedef struct { const char *name; size_t len; int redacted; } column_t;
    column_t local[16];
    if (!col_count || col_count > (len - pos) / 2u) {
        mem->failed = JSON_BAD_SNAPSHOT;
        return;
    }
    column_t *cols = col_count <= 16 ? local : malloc(col_count * sizeof(*cols));
    if (!cols) {
        mem->failed = JSON_OOM;
        return;
    }
    uint32_t pk_col_idx = 0u;
    int has_id_col = 0;
    uint32_t parsed_cols = 0u;
    bool private_id = false;
    json_text(mem, "{\"table\":");
    json_escape_append(mem, tname, tlen);
    if (ver == 2) {
        json_text(mem, ",\"delta_version\":1,\"connection\":");
        json_uint(mem, connection);
        json_text(mem, ",\"snapshot\":");
        json_text(mem, mode == 0 ? "\"base\"" : mode == 1 ? "\"ref\"" : "\"changes\"");
    }
    if (ddl_len > 0u) {
        json_text(mem, ",\"ddl\":");
        json_escape_append(mem, ddl, ddl_len);
    }
    json_text(mem, ",\"schema_version\":");
    json_uint(mem, schema_v);
    json_text(mem, ",\"user_version\":");
    json_uint(mem, user_v);
    json_text(mem, ",\"columns\":[");
    for (uint32_t c = 0; c < col_count; c++) {
        if (pos + 2u > len) break;
        uint16_t cl = rd_u16_le(p + pos); pos += 2u;
        if (pos + cl > len) break;
        cols[c].name = (const char *)(p + pos);
        cols[c].len = cl;
        cols[c].redacted = notes ? tls_denied_label(cols[c].name, cl) : denied_label_locked(cols[c].name, cl);
        /* An INTEGER PRIMARY KEY can alias rowid, regardless of its name.
         * Never expose the physical key when a column is private. */
        if (cols[c].redacted) private_id = true;
        if (!has_id_col && ((cl == 2u && memcmp(cols[c].name, "id", 2) == 0)
            || (cl == 9u && memcmp(cols[c].name, "singleton", 9) == 0))) {
            pk_col_idx = c;
            has_id_col = 1;
        }
        if (c > 0u) json_char(mem, ',');
        json_escape_append(mem, cols[c].name, cl);
        pos += cl;
        parsed_cols++;
    }
    if (parsed_cols != col_count) {
        mem->failed = JSON_BAD_SNAPSHOT;
        if (cols != local) free(cols);
        return;
    }
    json_text(mem, "],\"pk_column\":");
    json_escape_append(mem, cols[pk_col_idx].name, cols[pk_col_idx].len);
    json_text(mem, mode ? ",\"delta\":[" : ",\"rows\":[");
    row_prefix *entry = NULL;
    size_t start = mem->len;
    uint32_t reused = 0;
    int cacheable = ver == 1 && !recording_full();
    if (cacheable) {
        pthread_mutex_lock(&s_prefix_mu);
        entry = &s_prefixes[fnv1a64((const uint8_t *)tname, tlen) % 4u];
        if (entry->bytes && entry->columns == col_count && entry->rows <= row_count
            && entry->raw <= len - columns_start
            && !memcmp(entry->bytes, p + columns_start, entry->raw)) {
            json_bytes(mem, (const char *)entry->bytes + entry->raw_cap, entry->encoded);
            pos = columns_start + entry->raw;
            reused = entry->rows;
        }
    }
    for (uint32_t r = reused; r < row_count; r++) {
        if (r > 0u) json_char(mem, ',');
        json_char(mem, '{');
        int64_t rowid = 0;
        if (ver == 2) {
            if (len - pos < 9 || mode == 1) goto invalid;
            uint8_t op = p[pos++];
            if (mode == 0 ? op != 0 : (op != 1 && op != 2)) goto invalid;
            if (op) json_text(mem, op == 1 ? "\"op\":\"remove\"," : "\"op\":\"put\",");
            if (private_id) goto invalid;
            json_text(mem, "\"rowid\":");
            rowid = (int64_t)rd_u64_le(p + pos);
            json_int(mem, rowid);
            json_char(mem, ',');
            pos += 8;
        }
        size_t r_pos = pos;
        char pk_buf[64];
        const char *pk_ptr = NULL;
        size_t pk_len = 0u;
        int pk_redacted = 0;
        for (uint32_t c = 0; c <= pk_col_idx; c++) {
            if (r_pos >= len) break;
            uint8_t tag = p[r_pos++];
            int is_pk = (c == pk_col_idx);
            if (tag == 0u) {
                if (is_pk) { pk_ptr = "null"; pk_len = 4u; }
            } else if (tag == 1u && r_pos + 8u <= len) {
                int64_t iv = (int64_t)rd_u64_le(p + r_pos); r_pos += 8u;
                if (is_pk) {
                    if (cols[c].redacted) pk_redacted = 1;
                    else { int n = snprintf(pk_buf, sizeof(pk_buf), "%lld", (long long)iv); pk_ptr = pk_buf; pk_len = (n > 0) ? (size_t)n : 0u; }
                }
            } else if (tag == 2u && r_pos + 8u <= len) {
                uint64_t bits = rd_u64_le(p + r_pos); r_pos += 8u;
                if (is_pk) {
                    if (cols[c].redacted) pk_redacted = 1;
                    else { int n = snprintf(pk_buf, sizeof(pk_buf), "%llu", (unsigned long long)bits); pk_ptr = pk_buf; pk_len = (n > 0) ? (size_t)n : 0u; }
                }
            } else if ((tag == 3u || tag == 4u) && r_pos + 4u <= len) {
                uint32_t vlen = rd_u32_le(p + r_pos); r_pos += 4u;
                if (r_pos + vlen > len) break;
                if (is_pk) {
                    if (cols[c].redacted || matches_deny_rule((const char *)(p + r_pos), vlen)) pk_redacted = 1;
                    else if (tag == 3u) { pk_ptr = (const char *)(p + r_pos); pk_len = vlen; }
                }
                r_pos += vlen;
            }
        }
        if (pk_redacted) {
            cacheable = 0;
            pk_ptr = "<REDACTED>";
            pk_len = 10u;
        } else if (!pk_ptr) {
            /* BLOB display keys have no textual label. A change's position
             * is unrelated to the row's position in a baseline. Only the
             * legacy full-snapshot format uses a frame-local ordinal. */
            int n = ver == 2 ? snprintf(pk_buf, sizeof(pk_buf), "%lld", (long long)rowid)
                             : snprintf(pk_buf, sizeof(pk_buf), "%u", (unsigned)r);
            pk_ptr = pk_buf;
            pk_len = (n > 0) ? (size_t)n : 0u;
        }
        json_text(mem, "\"pk\":");
        json_escape_append(mem, pk_ptr, pk_len);
        json_text(mem, ",\"version\":1,\"cols\":{");
        for (uint32_t c = 0; c < col_count; c++) {
            if (pos >= len) goto invalid;
            uint8_t tag = p[pos++];
            if (c > 0u) json_char(mem, ',');
            json_escape_append(mem, cols[c].name, cols[c].len);
            json_char(mem, ':');
            if (tag == 0u) {
                json_text(mem, "{\"t\":\"null\"}");
            } else if (tag == 1u && pos + 8u <= len) {
                int64_t iv = (int64_t)rd_u64_le(p + pos); pos += 8u;
                if (cols[c].redacted) {
                    cacheable = 0;
                    if (notes) notes_redact(notes, cols[c].name, cols[c].len);
                    else record_redacted_field_locked(cols[c].name, cols[c].len);
                    json_text(mem, "{\"t\":\"text\",\"v\":\"<REDACTED>\"}");
                } else {
                    json_text(mem, "{\"t\":\"i64\",\"v\":");
                    json_int(mem, iv);
                    json_char(mem, '}');
                }
            } else if (tag == 2u && pos + 8u <= len) {
                uint64_t bits = rd_u64_le(p + pos); pos += 8u;
                if (cols[c].redacted) {
                    cacheable = 0;
                    if (notes) notes_redact(notes, cols[c].name, cols[c].len);
                    else record_redacted_field_locked(cols[c].name, cols[c].len);
                    json_text(mem, "{\"t\":\"text\",\"v\":\"<REDACTED>\"}");
                } else {
                    json_text(mem, "{\"t\":\"f64\",\"v\":");
                    json_uint(mem, bits);
                    json_char(mem, '}');
                }
            } else if ((tag == 3u || tag == 4u) && pos + 4u <= len) {
                uint32_t vlen = rd_u32_le(p + pos); pos += 4u;
                if (vlen > len - pos) goto invalid;
                const char *vp = (const char *)(p + pos);
                pos += vlen;
                if (cols[c].redacted || matches_deny_rule(vp, vlen)) {
                    cacheable = 0;
                    const char *rn = cols[c].redacted ? cols[c].name : "value";
                    size_t rl = cols[c].redacted ? cols[c].len : 5u;
                    if (notes) notes_redact(notes, rn, rl);
                    else record_redacted_field_locked(rn, rl);
                    json_text(mem, "{\"t\":\"text\",\"v\":\"<REDACTED>\"}");
                } else if (tag == 3u) {
                    json_text(mem, "{\"t\":\"text\",\"v\":");
                    json_escape_append(mem, vp, vlen);
                    json_char(mem, '}');
                } else {
                    json_text(mem, "{\"t\":\"blob\",\"v\":\"");
                    size_t vlen_sz = (size_t)vlen;
                    if (vlen_sz <= (SIZE_MAX - 2u) / 2u) {
                        size_t need = vlen_sz * 2u + 2u;
                        if (json_reserve(mem, need)) {
                            static const char hex[] = "0123456789abcdef";
                            char *dst = mem->data + mem->len;
                            for (uint32_t b = 0; b < vlen; b++) {
                                unsigned byte = (unsigned char)vp[b];
                                dst[b * 2u] = hex[byte >> 4];
                                dst[b * 2u + 1u] = hex[byte & 15u];
                            }
                            dst[vlen_sz * 2u] = '"';
                            dst[vlen_sz * 2u + 1u] = '}';
                            mem->len += need;
                        }
                    } else {
                        mem->failed = JSON_OOM;
                    }
                }
            } else {
                goto invalid;
            }
        }
        json_text(mem, "}}");
    }
    if (pos != len) goto invalid;
    if (entry) {
        if (cacheable && reused < row_count)
            save_prefix_locked(entry, p + columns_start, len - columns_start,
                               mem, start, row_count, col_count, reused != 0);
        pthread_mutex_unlock(&s_prefix_mu);
    }
    json_text(mem, "]}");
    if (cols != local) free(cols);
    return;
invalid:
    if (entry) pthread_mutex_unlock(&s_prefix_mu);
    mem->failed = JSON_BAD_SNAPSHOT;
    if (cols != local) free(cols);
}

static void write_prestate_payload_json(
    json_buf *mem, const uint8_t *p, size_t len, const char *fallback_table, rec_notes_t *notes) {
    (void)fallback_table;
    json_text(mem, "\"tables\":[");
    write_single_slmp_table(mem, p, len, notes);
    json_char(mem, ']');
}

static void write_slmb_tables_json(json_buf *mem, const uint8_t *p, size_t len, rec_notes_t *notes) {
    if (!p || len < 8u || memcmp(p, "SLMB", 4) != 0) { mem->failed = JSON_BAD_SNAPSHOT; return; }
    uint32_t count = rd_u32_le(p + 4u);
    size_t pos = 8u;
    json_text(mem, ",\"tables\":[");
    uint32_t emitted = 0u;
    for (uint32_t i = 0u; i < count && pos + 4u <= len; i++) {
        uint32_t tlen = rd_u32_le(p + pos);
        pos += 4u;
        if (pos + tlen > len) break;
        if (emitted > 0u) json_char(mem, ',');
        write_single_slmp_table(mem, p + pos, tlen, notes);
        emitted++;
        pos += tlen;
    }
    if (emitted != count || pos != len) mem->failed = JSON_BAD_SNAPSHOT;
    json_char(mem, ']');
}
#endif

static void push_frame_locked(uint16_t kind, const json_buf *frame) {
    size_t len = frame->len;
    /* Match the portable recorder: payload plus the 22-byte frame header.
     * Once over budget, retain only the contiguous prefix of the history. */
    size_t frame_bytes = len + 22u;
    if (!s_frame_full) {
        const char *reason = NULL;
        if (s_frames_len >= s_event_budget) reason = "ring_overflow";
        else if (frame_bytes > s_frame_budget - s_rec_bytes) reason = "byte_limit_exceeded";
        if (reason) {
            atomic_store_explicit(&s_frame_full, 1, memory_order_release);
            atomic_store_explicit(&slime_record_events_active, 0, memory_order_release);
            atomic_store_explicit(&slime_record_heap_active, 0, memory_order_release);
            s_rec_complete = 0;
            strcpy(s_incomplete_reason, reason);
            int ring = s_frames_len >= s_event_budget;
            if (!ring && s_frame_budget == SLIME_REC_POLICY_MAX_BYTES)
                fprintf(stderr, "slime: recording incomplete, byte limit reached (%zu). "
                        "max_bytes is at its maximum. Start a new recording.\n", s_frame_budget);
            else fprintf(stderr, "slime: recording incomplete, %s limit reached (%zu). "
                    "Raise [limits] %s in --record-policy or SLIME_RECORD_POLICY.\n",
                    ring ? "event" : "byte", ring ? s_event_budget : s_frame_budget,
                    ring ? "max_ring_events" : "max_bytes");
        }
    }
    if (s_frame_full) {
        atomic_fetch_add_explicit(&s_rec_dropped_events, 1u, memory_order_relaxed);
        atomic_fetch_add_explicit(&s_rec_dropped_bytes, (uint64_t)frame_bytes, memory_order_relaxed);
        if (!frame->borrowed) free(frame->data);
        return;
    }
    if (s_frames_len == s_frames_cap) {
        size_t ncap = s_frames_cap ? (s_frames_cap * 2u) : 64u;
        if (ncap > s_event_budget) ncap = s_event_budget;
        rec_frame_t *nf = (rec_frame_t *)realloc(s_frames, ncap * sizeof(rec_frame_t));
        if (!nf) {
            atomic_store_explicit(&s_frame_full, 1, memory_order_release);
            atomic_store_explicit(&slime_record_events_active, 0, memory_order_release);
            atomic_store_explicit(&slime_record_heap_active, 0, memory_order_release);
            s_rec_complete = 0;
            atomic_fetch_add_explicit(&s_rec_dropped_events, 1u, memory_order_relaxed);
            atomic_fetch_add_explicit(&s_rec_dropped_bytes, (uint64_t)frame_bytes, memory_order_relaxed);
            fputs("slime: recording incomplete, recorder allocation failed\n", stderr);
            strncpy(s_incomplete_reason, "recorder_oom", sizeof(s_incomplete_reason) - 1u);
            if (!frame->borrowed) free(frame->data);
            return;
        }
        s_frames = nf;
        s_frames_cap = ncap;
    }
    s_frames[s_frames_len].seq = s_rec_seq++;
    s_frames[s_frames_len].kind = kind;
    s_frames[s_frames_len].json = frame->data;
    s_frames[s_frames_len].borrowed = frame->borrowed;
    /* Include the terminator in the reservation, never in the wire size.
     * Commit the borrowed range only once the frame is accepted. */
    size_t spare = frame->cap - len - 1u;
    if (frame->borrowed || spare > s_tail.cap)
        s_tail = (json_buf){.data = frame->data + len + 1u, .cap = spare, .borrowed = 1};
    s_frames[s_frames_len].len = len;
    s_frames_len++;
    s_rec_bytes += frame_bytes;
}

