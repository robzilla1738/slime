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

static int s_mm_fd = -1, s_mm_dirty = 0;
static uint8_t *volatile s_mm_base = NULL;
static uint8_t *s_mm_batch = NULL, *s_mm_cbuf = NULL;
static size_t s_mm_cap = 0u, s_mm_meta_cap = 0u, s_mm_meta_h = 0u, s_mm_meta_n = 0u, s_mm_batch_cap = 0u, s_mm_batch_len = 0u, s_mm_cbuf_cap = 0u;
static uint64_t s_mm_gen = 0u, s_mm_wp = 0u, s_mm_rp = 0u, s_mm_fseq = 0u, s_mm_lseq = 0u, s_mm_uncov = 0u, s_mm_uncov_first = 0u, s_mm_drop_ev = 0u, s_mm_drop_by = 0u, s_mm_bns = 0u, s_mm_bfseq = 0u, s_mm_bseq = 0u, s_mm_bcnt = 0u, s_mm_snap_n = 0u;
static uint16_t s_mm_flags = 2u;
static int s_mm_stopped = 0;
static struct { uint64_t start, end, fseq, seq, cnt; } *s_mm_meta = NULL;
static uint32_t s_lz_pos[16384], s_lz_gen[16384], s_lz_cur_gen = 0u;
#if defined(__unix__) || defined(__APPLE__)
static struct sigaction s_old_segv, s_old_abrt, s_old_bus;
static void mm_write_hdr_raw(uint8_t *base, uint16_t flags, uint64_t gen) {
    uint8_t h[128] = {0};
    memcpy(h, "SLMRNG01", 8); put_u16_le(h + 8, 1u); put_u16_le(h + 10, flags);
    put_u64_le(h + 16, gen); put_u64_le(h + 24, s_mm_cap); put_u64_le(h + 32, s_mm_wp); put_u64_le(h + 40, s_mm_fseq);
    put_u64_le(h + 48, s_mm_lseq); put_u64_le(h + 56, s_mm_drop_ev); put_u64_le(h + 64, s_mm_drop_by);
    put_u64_le(h + 72, s_mm_bns); put_u64_le(h + 80, s_mm_uncov); put_u64_le(h + 88, s_mm_rp);
    put_u64_le(h + 96, s_mm_uncov_first); put_u64_le(h + 120, fnv1a64(h, 120u)); memcpy(base + (size_t)((gen & 1u) * 128u), h, 128u);
}
static void mm_ring_crash_sig(int sig) {
    uint8_t *b = s_mm_base;
    if (b) {
        uint8_t a[128], c[128], out[128];
        memcpy(a, b, 128u); memcpy(c, b + 128u, 128u);
        int ok_a = !memcmp(a, "SLMRNG01", 8) && fnv1a64(a, 120u) == rd_u64_le(a + 120u);
        int ok_c = !memcmp(c, "SLMRNG01", 8) && fnv1a64(c, 120u) == rd_u64_le(c + 120u);
        if (ok_a || ok_c) {
            uint64_t ga = ok_a ? rd_u64_le(a + 16u) : 0u, gc = ok_c ? rd_u64_le(c + 16u) : 0u;
            int pick_c = ok_c && (!ok_a || gc > ga);
            memcpy(out, pick_c ? c : a, 128u);
            uint64_t ng = (pick_c ? gc : ga) + 1u;
            out[10] |= 4u; put_u64_le(out + 16u, ng); put_u64_le(out + 120u, fnv1a64(out, 120u));
            memcpy(b + (size_t)((ng & 1u) * 128u), out, 128u); (void)msync(b, 256u, MS_ASYNC);
        }
    }
    sigaction(sig, sig == SIGSEGV ? &s_old_segv : sig == SIGABRT ? &s_old_abrt : &s_old_bus, NULL); raise(sig);
}
static size_t slmcmp01_compress(const uint8_t *raw, size_t rlen, uint8_t *out, size_t ocap) {
    if (ocap < 28u + rlen) return 0u;
    memcpy(out, "SLMCMP01", 8); put_u64_le(out + 8, rlen); put_u64_le(out + 16, fnv1a64(raw, rlen));
    if (++s_lz_cur_gen == 0u) { memset(s_lz_gen, 0, sizeof(s_lz_gen)); s_lz_cur_gen = 1u; }
    uint32_t gen = s_lz_cur_gen; size_t op = 28u, pos = 0u, ls = 0u;
    while (pos + 4u <= rlen) {
        uint32_t k = ((uint32_t)raw[pos] << 24) | ((uint32_t)raw[pos + 1] << 16) | ((uint32_t)raw[pos + 2] << 8) | raw[pos + 3];
        size_t h = (size_t)((k * 2654435761u) >> 18);
        uint32_t cand = (s_lz_gen[h] == gen) ? s_lz_pos[h] : UINT32_MAX;
        s_lz_gen[h] = gen; s_lz_pos[h] = (uint32_t)pos;
        if (cand != UINT32_MAX && pos - cand <= 65535u) {
            size_t ml = 0u, mx = rlen - pos < 131u ? rlen - pos : 131u;
            while (ml < mx && raw[cand + ml] == raw[pos + ml]) ml++;
            if (ml >= 4u) {
                while (ls < pos) { size_t c = pos - ls < 128u ? pos - ls : 128u; if (op + 1u + c >= ocap) return 0u; out[op++] = (uint8_t)(c - 1u); memcpy(out + op, raw + ls, c); op += c; ls += c; }
                if (op + 3u >= ocap) return 0u;
                out[op++] = (uint8_t)(0x80u | (ml - 4u)); put_u16_le(out + op, (uint16_t)(pos - cand)); op += 2u; pos += ml; ls = pos; continue;
            }
        }
        pos++;
    }
    while (ls < rlen) { size_t c = rlen - ls < 128u ? rlen - ls : 128u; if (op + 1u + c >= ocap) return 0u; out[op++] = (uint8_t)(c - 1u); memcpy(out + op, raw + ls, c); op += c; ls += c; }
    put_u32_le(out + 24, (uint32_t)(op - 28u)); return op < rlen ? op : 0u;
}
static void mm_note_drop(uint64_t ev_cnt, uint64_t bytes, uint64_t fseq, uint64_t lseq, const char *reason) {
    s_mm_drop_ev += ev_cnt; s_mm_drop_by += bytes; s_mm_flags &= (uint16_t)~2u;
    if (fseq && (!s_mm_uncov_first || fseq < s_mm_uncov_first)) s_mm_uncov_first = fseq;
    if (lseq > s_mm_uncov) s_mm_uncov = lseq;
    s_mm_dirty = 1; s_rec_complete = 0; if (!s_incomplete_reason[0]) strncpy(s_incomplete_reason, reason, sizeof(s_incomplete_reason) - 1u);
    atomic_store_explicit(&s_rec_dropped_events, s_mm_drop_ev, memory_order_relaxed);
    atomic_store_explicit(&s_rec_dropped_bytes, s_mm_drop_by, memory_order_relaxed);
}
static void mm_ring_write_rec(uint8_t tag, uint16_t kind, uint64_t fseq, uint64_t seq, uint64_t ev_cnt, const uint8_t *raw, size_t len) {
    if (!s_mm_base || !len) return;
    if (s_mm_backp == 0 && s_mm_stopped) { mm_note_drop(ev_cnt, 16u + len, fseq, seq, "ring_overflow"); return; }
    size_t clen = 0u;
    if (s_compress_content && len >= 64u) {
        size_t need_c = len + 64u;
        if (need_c > s_mm_cbuf_cap) { uint8_t *nc = (uint8_t *)realloc(s_mm_cbuf, need_c); if (nc) { s_mm_cbuf = nc; s_mm_cbuf_cap = need_c; } }
        if (s_mm_cbuf && s_mm_cbuf_cap >= need_c) clen = slmcmp01_compress(raw, len, s_mm_cbuf, s_mm_cbuf_cap);
    }
    const uint8_t *body = clen ? s_mm_cbuf : raw;
    size_t blen = clen ? clen : len, rlen = 16u + blen;
    if (rlen > s_mm_cap) { if (s_mm_backp == 0) s_mm_stopped = 1; mm_note_drop(ev_cnt, rlen, fseq, seq, "ring_oversized"); return; }
    if (s_mm_meta_n == s_mm_meta_cap) {
        size_t nc = s_mm_meta_cap ? s_mm_meta_cap * 2u : 128u, tail = s_mm_meta_cap - s_mm_meta_h, first = s_mm_meta_n < tail ? s_mm_meta_n : tail;
        void *nm = malloc(nc * sizeof(*s_mm_meta)); if (!nm) { if (s_mm_backp == 0) s_mm_stopped = 1; mm_note_drop(ev_cnt, rlen, fseq, seq, "recorder_oom"); return; }
        if (first) memcpy(nm, s_mm_meta + s_mm_meta_h, first * sizeof(*s_mm_meta));
        if (s_mm_meta_n > first) memcpy((uint8_t *)nm + first * sizeof(*s_mm_meta), s_mm_meta, (s_mm_meta_n - first) * sizeof(*s_mm_meta));
        free(s_mm_meta); s_mm_meta = nm; s_mm_meta_cap = nc; s_mm_meta_h = 0u;
    }
    size_t phys = (size_t)(s_mm_wp % s_mm_cap), rem = s_mm_cap - phys;
    uint64_t wskip = rlen > rem ? rem : 0u, need = wskip + rlen;
    if (s_mm_wp + need - s_mm_rp > s_mm_cap && s_mm_backp == 0) { s_mm_stopped = 1; mm_note_drop(ev_cnt, rlen, fseq, seq, "ring_overflow"); return; }
    int evicted = 0;
    while (s_mm_wp + need - s_mm_rp > s_mm_cap && s_mm_meta_n > 0u) {
        s_mm_drop_ev += s_mm_meta[s_mm_meta_h].cnt; s_mm_drop_by += s_mm_meta[s_mm_meta_h].end - s_mm_meta[s_mm_meta_h].start;
        if (s_mm_meta[s_mm_meta_h].fseq && (!s_mm_uncov_first || s_mm_meta[s_mm_meta_h].fseq < s_mm_uncov_first)) s_mm_uncov_first = s_mm_meta[s_mm_meta_h].fseq;
        if (s_mm_meta[s_mm_meta_h].seq > s_mm_uncov) s_mm_uncov = s_mm_meta[s_mm_meta_h].seq;
        s_mm_flags = (uint16_t)((s_mm_flags | 1u) & ~2u); s_mm_meta_h = (s_mm_meta_h + 1u) % s_mm_meta_cap; s_mm_meta_n--;
        s_mm_rp = s_mm_meta_n ? s_mm_meta[s_mm_meta_h].start : s_mm_wp + wskip; evicted = 1;
    }
    if (evicted) {
        if (!s_mm_meta_n && wskip) {
            if (wskip >= 4u) put_u32_le(s_mm_base + 256u + phys, UINT32_MAX); else memset(s_mm_base + 256u + phys, 0, (size_t)wskip);
            s_mm_wp += wskip; wskip = 0u;
        }
        s_mm_fseq = s_mm_meta_n ? s_mm_meta[s_mm_meta_h].fseq : 0u;
        atomic_thread_fence(memory_order_release); mm_write_hdr_raw(s_mm_base, s_mm_flags, ++s_mm_gen); (void)msync(s_mm_base, 256u, MS_SYNC);
    }
    if (wskip >= 4u) put_u32_le(s_mm_base + 256u + phys, UINT32_MAX); else if (wskip) memset(s_mm_base + 256u + phys, 0, (size_t)wskip);
    s_mm_wp += wskip; uint8_t *dst = s_mm_base + 256u + (size_t)(s_mm_wp % s_mm_cap);
    uint8_t rh[16]; put_u32_le(rh, (uint32_t)blen); rh[4] = tag; rh[5] = clen ? 1u : 0u; put_u16_le(rh + 6, kind);
    put_u64_le(rh + 8, fnv1a64_update(fnv1a64(rh, 8u), body, blen));
    memcpy(dst, rh, 16u); memcpy(dst + 16u, body, blen);
    uint64_t start = s_mm_wp; s_mm_wp += rlen;
    if (s_mm_meta_n < s_mm_meta_cap) { size_t ti = (s_mm_meta_h + s_mm_meta_n++) % s_mm_meta_cap; s_mm_meta[ti].start = start; s_mm_meta[ti].end = s_mm_wp; s_mm_meta[ti].fseq = fseq; s_mm_meta[ti].seq = seq; s_mm_meta[ti].cnt = ev_cnt; }
    if (s_mm_meta_n == 1u && s_mm_rp < start) s_mm_rp = start;
    s_mm_fseq = s_mm_meta_n ? s_mm_meta[s_mm_meta_h].fseq : 0u; if (seq > s_mm_lseq) s_mm_lseq = seq; s_mm_dirty = 1;
}
static void mm_ring_flush(void) {
    if (!s_mm_base) return;
    if (s_mm_batch_len > 0u) { mm_ring_write_rec(3u, 0u, s_mm_bfseq, s_mm_bseq, s_mm_bcnt, s_mm_batch, s_mm_batch_len); s_mm_batch_len = 0u; s_mm_bfseq = 0u; s_mm_bcnt = 0u; }
    if (s_mm_dirty) { atomic_thread_fence(memory_order_release); mm_write_hdr_raw(s_mm_base, s_mm_flags, ++s_mm_gen); s_mm_dirty = 0; }
}
static void mm_ring_append_json(uint16_t kind, uint64_t seq, const char *json, size_t len) {
    if (!s_mm_base || !len) return;
    size_t ent = 14u + len;
    if (!s_mm_batch || ent > s_mm_batch_cap) { mm_ring_flush(); mm_ring_write_rec(2u, kind, seq, seq, 1u, (const uint8_t *)json, len); return; }
    if (s_mm_batch_len + ent > s_mm_batch_cap) mm_ring_flush();
    uint8_t *d = s_mm_batch + s_mm_batch_len; put_u16_le(d, kind); put_u64_le(d + 2, seq); put_u32_le(d + 10, (uint32_t)len);
    memcpy(d + 14u, json, len); s_mm_batch_len += ent; if (!s_mm_bcnt) s_mm_bfseq = seq; s_mm_bseq = seq; s_mm_bcnt++;
}
static void mm_ring_close(void) {
    if (s_mm_base) {
        mm_ring_flush(); sigaction(SIGSEGV, &s_old_segv, NULL); sigaction(SIGABRT, &s_old_abrt, NULL); sigaction(SIGBUS, &s_old_bus, NULL);
        (void)msync(s_mm_base, 256u + s_mm_cap, MS_SYNC); (void)munmap(s_mm_base, 256u + s_mm_cap); s_mm_base = NULL;
    }
    if (s_mm_fd >= 0) { close(s_mm_fd); s_mm_fd = -1; }
    free(s_mm_meta); free(s_mm_batch); free(s_mm_cbuf); s_mm_meta = NULL; s_mm_batch = NULL; s_mm_cbuf = NULL;
    s_mm_meta_cap = s_mm_meta_h = s_mm_meta_n = s_mm_batch_cap = s_mm_batch_len = s_mm_cbuf_cap = 0u; s_mm_dirty = 0;
}
static int mm_ring_open(const char *path, size_t cap) {
    mm_ring_close(); if (cap < 4096u) cap = 4096u;
    int fd = open(path, O_RDWR | O_CREAT | O_TRUNC | O_CLOEXEC, 0600);
    if (fd < 0 || ftruncate(fd, (off_t)(256u + cap)) != 0) { if (fd >= 0) close(fd); return 0; }
    void *m = mmap(NULL, 256u + cap, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    if (m == MAP_FAILED) { close(fd); return 0; }
    size_t bcap = cap / 4u; if (bcap > 32768u) bcap = 32768u; if (bcap < 512u) bcap = 512u;
    s_mm_batch = (uint8_t *)malloc(bcap); s_mm_batch_cap = s_mm_batch ? bcap : 0u; s_mm_batch_len = 0u;
    s_mm_fd = fd; s_mm_base = (uint8_t *)m; s_mm_cap = cap; s_mm_gen = 0u; s_mm_flags = (s_rec_tier == 2) ? 0u : 2u; s_mm_dirty = 0; s_mm_stopped = 0;
    s_mm_wp = s_mm_rp = s_mm_fseq = s_mm_lseq = s_mm_uncov = s_mm_uncov_first = s_mm_drop_ev = s_mm_drop_by = s_mm_bfseq = s_mm_bseq = s_mm_bcnt = s_mm_snap_n = 0u;
    s_mm_bns = mono_ns(); mm_write_hdr_raw(s_mm_base, s_mm_flags, 0u);
    struct sigaction sa; memset(&sa, 0, sizeof(sa)); sa.sa_handler = mm_ring_crash_sig;
    sigaction(SIGSEGV, &sa, &s_old_segv); sigaction(SIGABRT, &sa, &s_old_abrt); sigaction(SIGBUS, &sa, &s_old_bus); return 1;
}
#else
static void mm_note_drop(uint64_t ev_cnt, uint64_t bytes, uint64_t fseq, uint64_t lseq, const char *reason) { (void)ev_cnt; (void)bytes; (void)fseq; (void)lseq; (void)reason; }
static void mm_ring_close(void) {}
static void mm_ring_flush(void) {}
static int mm_ring_open(const char *path, size_t cap) { (void)path; (void)cap; return 0; }
static void mm_ring_append_json(uint16_t kind, uint64_t seq, const char *json, size_t len) { (void)kind; (void)seq; (void)json; (void)len; }
#endif

static void push_frame_locked(uint16_t kind, const json_buf *frame) {
    size_t len = frame->len;
    size_t frame_bytes = len + 22u;
    if (s_rec_tier == 2) {
        s_ring_ev_seen++;
        uint64_t sq = s_rec_seq++;
        if (s_mm_base) {
            mm_note_drop(1u, frame_bytes, sq, sq, "counters_only");
            atomic_store_explicit(&s_rec_dropped_events, s_mm_drop_ev, memory_order_relaxed);
            atomic_store_explicit(&s_rec_dropped_bytes, s_mm_drop_by, memory_order_relaxed);
        } else {
            atomic_fetch_add_explicit(&s_rec_dropped_events, 1u, memory_order_relaxed);
            atomic_fetch_add_explicit(&s_rec_dropped_bytes, (uint64_t)frame_bytes, memory_order_relaxed);
        }
        s_rec_complete = 0; if (!s_incomplete_reason[0]) strcpy(s_incomplete_reason, "counters_only");
        if (!frame->borrowed) free(frame->data);
        return;
    }
    if (s_mm_base) {
        uint64_t sq = s_rec_seq++;
        if (s_sample_every > 1u && (s_ring_ev_seen++ % s_sample_every) != 0u) {
            mm_note_drop(1u, frame_bytes, sq, sq, "sampled");
            atomic_store_explicit(&s_rec_dropped_events, s_mm_drop_ev, memory_order_relaxed);
            atomic_store_explicit(&s_rec_dropped_bytes, s_mm_drop_by, memory_order_relaxed);
            if (!frame->borrowed) free(frame->data);
            return;
        }
        mm_ring_append_json(kind, sq, frame->data, len);
        atomic_store_explicit(&s_rec_dropped_events, s_mm_drop_ev, memory_order_relaxed);
        atomic_store_explicit(&s_rec_dropped_bytes, s_mm_drop_by, memory_order_relaxed);
        if (s_mm_uncov) { s_rec_complete = 0; if (!s_incomplete_reason[0]) strcpy(s_incomplete_reason, "ring_wrap"); }
        if (!frame->borrowed) free(frame->data);
        return;
    }
    /* Match the portable recorder: payload plus the 22-byte frame header.
     * Once over budget, retain only the contiguous prefix of the history. */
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
