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

typedef struct {
    uint8_t tag;
    uint64_t u64;
    const uint8_t *ptr;
    uint32_t vlen;
} slmp_val_t;

static int slmp_read_val(const uint8_t *p, size_t len, size_t *pos, slmp_val_t *out) {
    if (*pos >= len) return 0;
    uint8_t tag = p[(*pos)++];
    out->tag = tag;
    if (tag == 0u) return 1;
    if ((tag == 1u || tag == 2u) && *pos + 8u <= len) {
        out->u64 = rd_u64_le(p + *pos);
        *pos += 8u;
        return 1;
    }
    if ((tag == 3u || tag == 4u) && *pos + 4u <= len) {
        uint32_t vlen = rd_u32_le(p + *pos);
        *pos += 4u;
        if (vlen > len - *pos) return 0;
        out->ptr = p + *pos;
        out->vlen = vlen;
        *pos += vlen;
        return 1;
    }
    return 0;
}

static void write_single_slmp_table(json_buf *mem, const uint8_t *p, size_t len) {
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
    uint32_t pk_col_idx = 0u, parsed_cols = 0u;
    int has_id_col = 0;
    bool private_id = false;
    json_kv_s(mem, "{\"table\":", tname, tlen);
    if (ver == 2) {
        json_kv_u(mem, ",\"delta_version\":1,\"connection\":", connection);
        json_text(mem, mode == 0 ? ",\"snapshot\":\"base\"" : mode == 1 ? ",\"snapshot\":\"ref\"" : ",\"snapshot\":\"changes\"");
    }
    if (ddl_len > 0u) json_kv_s(mem, ",\"ddl\":", ddl, ddl_len);
    json_kv_u(mem, ",\"schema_version\":", schema_v);
    json_kv_u(mem, ",\"user_version\":", user_v);
    json_text(mem, ",\"columns\":[");
    for (uint32_t c = 0; c < col_count; c++) {
        if (pos + 2u > len) break;
        uint16_t cl = rd_u16_le(p + pos); pos += 2u;
        if (pos + cl > len) break;
        cols[c].name = (const char *)(p + pos);
        cols[c].len = cl;
        cols[c].redacted = denied_label_locked(cols[c].name, cl);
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
    json_kv_s(mem, "],\"pk_column\":", cols[pk_col_idx].name, cols[pk_col_idx].len);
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
            rowid = (int64_t)rd_u64_le(p + pos);
            json_kv_i(mem, "\"rowid\":", rowid);
            json_char(mem, ',');
            pos += 8;
        }
        size_t r_pos = pos;
        slmp_val_t pk = {0};
        int have_pk = 0;
        for (uint32_t c = 0; c <= pk_col_idx && slmp_read_val(p, len, &r_pos, &pk); c++)
            if (c == pk_col_idx) have_pk = 1;
        json_text(mem, "\"pk\":\"");
        if (have_pk && (cols[pk_col_idx].redacted
            || ((pk.tag == 3u || pk.tag == 4u) && matches_deny_rule((const char *)pk.ptr, pk.vlen)))) {
            cacheable = 0;
            json_text(mem, "<REDACTED>");
        } else if (have_pk && pk.tag == 0u) {
            json_text(mem, "null");
        } else if (have_pk && pk.tag == 1u) {
            json_int(mem, (int64_t)pk.u64);
        } else if (have_pk && pk.tag == 2u) {
            json_uint(mem, pk.u64);
        } else if (have_pk && pk.tag == 3u) {
            json_string_content(mem, (const char *)pk.ptr, pk.vlen);
        } else if (ver == 2) {
            /* BLOB display keys have no textual label. Changes use rowid;
             * legacy full snapshots use frame-local ordinal. */
            json_int(mem, rowid);
        } else {
            json_uint(mem, r);
        }
        json_text(mem, "\",\"version\":1,\"cols\":{");
        for (uint32_t c = 0; c < col_count; c++) {
            slmp_val_t v;
            if (!slmp_read_val(p, len, &pos, &v)) goto invalid;
            if (c > 0u) json_char(mem, ',');
            json_escape_append(mem, cols[c].name, cols[c].len);
            json_char(mem, ':');
            if (v.tag == 0u) { json_text(mem, "{\"t\":\"null\"}"); continue; }
            int val_denied = (v.tag == 3u || v.tag == 4u) && matches_deny_rule((const char *)v.ptr, v.vlen);
            if (cols[c].redacted || val_denied) {
                cacheable = 0;
                record_redacted_field_locked(cols[c].redacted ? cols[c].name : "value",
                                             cols[c].redacted ? cols[c].len : 5u);
                json_text(mem, "{\"t\":\"text\",\"v\":\"<REDACTED>\"}");
            } else if (v.tag == 1u) {
                json_kv_i(mem, "{\"t\":\"i64\",\"v\":", (int64_t)v.u64);
                json_char(mem, '}');
            } else if (v.tag == 2u) {
                json_kv_u(mem, "{\"t\":\"f64\",\"v\":", v.u64);
                json_char(mem, '}');
            } else if (v.tag == 3u) {
                json_kv_s(mem, "{\"t\":\"text\",\"v\":", (const char *)v.ptr, v.vlen);
                json_char(mem, '}');
            } else {
                json_text(mem, "{\"t\":\"blob\",\"v\":\"");
                size_t vlen_sz = (size_t)v.vlen;
                if (vlen_sz <= (SIZE_MAX - 2u) / 2u) {
                    size_t need = vlen_sz * 2u + 2u;
                    if (json_reserve(mem, need)) {
                        static const char hex[] = "0123456789abcdef";
                        char *dst = mem->data + mem->len;
                        for (uint32_t b = 0; b < v.vlen; b++) {
                            unsigned byte = v.ptr[b];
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

static void write_slmb_tables_json(json_buf *mem, const uint8_t *p, size_t len) {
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
        write_single_slmp_table(mem, p + pos, tlen);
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
static int s_mm_stopped = 0, s_mm_has_meta = 0;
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
static inline void sync_mm_drops(void) {
    atomic_store_explicit(&s_rec_dropped_events, s_mm_drop_ev, memory_order_relaxed);
    atomic_store_explicit(&s_rec_dropped_bytes, s_mm_drop_by, memory_order_relaxed);
}
static int slmcmp01_emit_lits(const uint8_t *raw, size_t ls, size_t end, uint8_t *out, size_t *op, size_t ocap) {
    while (ls < end) {
        size_t c = end - ls < 128u ? end - ls : 128u;
        if (*op + 1u + c >= ocap) return 0;
        out[(*op)++] = (uint8_t)(c - 1u);
        memcpy(out + *op, raw + ls, c);
        *op += c;
        ls += c;
    }
    return 1;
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
                if (!slmcmp01_emit_lits(raw, ls, pos, out, &op, ocap) || op + 3u >= ocap) return 0u;
                out[op++] = (uint8_t)(0x80u | (ml - 4u)); put_u16_le(out + op, (uint16_t)(pos - cand)); op += 2u; pos += ml; ls = pos; continue;
            }
        }
        pos++;
    }
    if (!slmcmp01_emit_lits(raw, ls, rlen, out, &op, ocap)) return 0u;
    put_u32_le(out + 24, (uint32_t)(op - 28u)); return op < rlen ? op : 0u;
}
static void mm_write_skip(size_t phys, uint64_t wskip) {
    if (wskip >= 4u) put_u32_le(s_mm_base + 256u + phys, UINT32_MAX);
    else if (wskip) memset(s_mm_base + 256u + phys, 0, (size_t)wskip);
}
static void mm_note_drop(uint64_t ev_cnt, uint64_t bytes, uint64_t fseq, uint64_t lseq, const char *reason) {
    s_mm_drop_ev += ev_cnt; s_mm_drop_by += bytes; s_mm_flags &= (uint16_t)~2u;
    if (fseq && (!s_mm_uncov_first || fseq < s_mm_uncov_first)) s_mm_uncov_first = fseq;
    if (lseq > s_mm_uncov) s_mm_uncov = lseq;
    s_mm_dirty = 1; mark_incomplete_locked(reason, 0); sync_mm_drops();
}
static uint64_t mm_first_fseq(void) {
    for (size_t i = 0; i < s_mm_meta_n; i++) { uint64_t q = s_mm_meta[(s_mm_meta_h + i) % s_mm_meta_cap].fseq; if (q) return q; }
    return 0u;
}
static void mm_ring_write_rec(uint8_t tag, uint16_t kind, uint64_t fseq, uint64_t seq, uint64_t ev_cnt, const uint8_t *raw, size_t len);
static void mm_ring_emit_meta(void) {
#ifdef SLIME_TARGET_TRIPLE
    size_t tlen = strlen(SLIME_TARGET_TRIPLE);
    if (!s_mm_base || s_mm_has_meta || !tlen || tlen > 256u || (s_mm_backp == 0 && s_mm_stopped)) return;
    json_buf jb = {0}; json_text(&jb, "{\"target_triple\":"); json_escape_append(&jb, SLIME_TARGET_TRIPLE, tlen); json_char(&jb, '}');
    if (!jb.failed && jb.data && jb.len && 16u + jb.len <= s_mm_cap) { mm_ring_write_rec(4u, 0u, 0u, 0u, 0u, (const uint8_t *)jb.data, jb.len); s_mm_has_meta = 1; }
    free(jb.data);
#endif
}
static void mm_ring_write_rec(uint8_t tag, uint16_t kind, uint64_t fseq, uint64_t seq, uint64_t ev_cnt, const uint8_t *raw, size_t len) {
    if (!s_mm_base || !len) return;
    if (s_mm_backp == 0 && s_mm_stopped) { mm_note_drop(ev_cnt, 16u + len, fseq, seq, "ring_overflow"); return; }
    size_t clen = 0u;
    if (s_compress_content && tag != 4u && len >= 64u) {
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
        if (s_mm_meta[s_mm_meta_h].cnt == 0u) s_mm_has_meta = 0;
        s_mm_drop_ev += s_mm_meta[s_mm_meta_h].cnt; s_mm_drop_by += s_mm_meta[s_mm_meta_h].end - s_mm_meta[s_mm_meta_h].start;
        if (s_mm_meta[s_mm_meta_h].fseq && (!s_mm_uncov_first || s_mm_meta[s_mm_meta_h].fseq < s_mm_uncov_first)) s_mm_uncov_first = s_mm_meta[s_mm_meta_h].fseq;
        if (s_mm_meta[s_mm_meta_h].seq > s_mm_uncov) s_mm_uncov = s_mm_meta[s_mm_meta_h].seq;
        s_mm_flags = (uint16_t)((s_mm_flags | 1u) & ~2u); s_mm_meta_h = (s_mm_meta_h + 1u) % s_mm_meta_cap; s_mm_meta_n--;
        s_mm_rp = s_mm_meta_n ? s_mm_meta[s_mm_meta_h].start : s_mm_wp + wskip; evicted = 1;
    }
    if (evicted) {
        if (!s_mm_meta_n && wskip) { mm_write_skip(phys, wskip); s_mm_wp += wskip; wskip = 0u; }
        s_mm_fseq = mm_first_fseq();
        atomic_thread_fence(memory_order_release); mm_write_hdr_raw(s_mm_base, s_mm_flags, ++s_mm_gen); (void)msync(s_mm_base, 256u, MS_SYNC);
    }
    mm_write_skip(phys, wskip);
    s_mm_wp += wskip; uint8_t *dst = s_mm_base + 256u + (size_t)(s_mm_wp % s_mm_cap);
    uint8_t rh[16]; put_u32_le(rh, (uint32_t)blen); rh[4] = tag; rh[5] = clen ? 1u : 0u; put_u16_le(rh + 6, kind);
    put_u64_le(rh + 8, fnv1a64_update(fnv1a64(rh, 8u), body, blen));
    memcpy(dst, rh, 16u); memcpy(dst + 16u, body, blen);
    uint64_t start = s_mm_wp; s_mm_wp += rlen;
    if (s_mm_meta_n < s_mm_meta_cap) { size_t ti = (s_mm_meta_h + s_mm_meta_n++) % s_mm_meta_cap; s_mm_meta[ti].start = start; s_mm_meta[ti].end = s_mm_wp; s_mm_meta[ti].fseq = fseq; s_mm_meta[ti].seq = seq; s_mm_meta[ti].cnt = ev_cnt; }
    if (s_mm_meta_n == 1u && s_mm_rp < start) s_mm_rp = start;
    s_mm_fseq = mm_first_fseq(); if (seq > s_mm_lseq) s_mm_lseq = seq; s_mm_dirty = 1;
}
typedef struct { uint64_t h; uint32_t off, len, id; } cb_dict_t;
typedef struct { uint64_t h; uint32_t off, n, id; } cb_sch_t;
typedef struct { uint64_t key, val; uint8_t used; } cb_num_t;
typedef struct {
    json_buf meta, ev, dstr, str, out;
    cb_dict_t *dtab; size_t dcap, dn;
    cb_sch_t *stab; size_t scap, sn;
    uint32_t *keys; size_t klen, kcap;
    cb_num_t *ntab; size_t ncap, nn;
    uint64_t pseq, pns, phandle;
    uint32_t preq, pspan;
} cb_ctx_t;
static cb_ctx_t s_mm_cb;
static void cb_uv(json_buf *b, uint64_t v) { while (v >= 0x80u) { json_char(b, (char)((v & 0x7fu) | 0x80u)); v >>= 7; } json_char(b, (char)v); }
static void cb_sv(json_buf *b, uint64_t u) { cb_uv(b, (u << 1) ^ (0u - (u >> 63))); }
static int cb_grow_tab(void **tab, size_t *cap, size_t used, size_t esz, size_t init, int kind) {
    if ((used + 1u) * 2u <= *cap) return 1;
    size_t nc = *cap ? *cap * 2u : init;
    void *nt = calloc(nc, esz);
    if (!nt) return 0;
    size_t m = nc - 1u;
    for (size_t i = 0u; i < *cap; i++) {
        if (kind == 0) {
            cb_dict_t *o = (cb_dict_t *)*tab, *n = (cb_dict_t *)nt;
            if (!o[i].id) continue;
            size_t j = (size_t)(o[i].h & m); while (n[j].id) j = (j + 1u) & m; n[j] = o[i];
        } else if (kind == 1) {
            cb_sch_t *o = (cb_sch_t *)*tab, *n = (cb_sch_t *)nt;
            if (!o[i].id) continue;
            size_t j = (size_t)(o[i].h & m); while (n[j].id) j = (j + 1u) & m; n[j] = o[i];
        } else {
            cb_num_t *o = (cb_num_t *)*tab, *n = (cb_num_t *)nt;
            if (!o[i].used) continue;
            size_t j = (size_t)(fnv1a64((const uint8_t *)&o[i].key, 8u) & m); while (n[j].used) j = (j + 1u) & m; n[j] = o[i];
        }
    }
    free(*tab); *tab = nt; *cap = nc; return 1;
}
static uint32_t cb_intern(cb_ctx_t *c, const char *s, size_t len) {
    if (len > UINT32_MAX || c->dn >= UINT32_MAX - 1u || !cb_grow_tab((void **)&c->dtab, &c->dcap, c->dn, sizeof(*c->dtab), 64u, 0)) { c->ev.failed = JSON_OOM; return 0u; }
    uint64_t h = fnv1a64((const uint8_t *)(s ? s : ""), len); size_t m = c->dcap - 1u, i = (size_t)(h & m);
    while (c->dtab[i].id) {
        if (c->dtab[i].h == h && c->dtab[i].len == len && (!len || !memcmp(c->dstr.data + c->dtab[i].off, s, len))) return c->dtab[i].id;
        i = (i + 1u) & m;
    }
    uint32_t off = (uint32_t)c->dstr.len, id = (uint32_t)++c->dn;
    json_bytes(&c->dstr, s, len); json_char(&c->meta, 1); cb_uv(&c->meta, id); cb_uv(&c->meta, len); json_bytes(&c->meta, s, len);
    if (c->dstr.failed || c->meta.failed) { c->ev.failed = JSON_OOM; return 0u; }
    c->dtab[i] = (cb_dict_t){h, off, (uint32_t)len, id}; return id;
}
static uint32_t cb_intern_sch(cb_ctx_t *c, const uint32_t *ids, uint32_t n) {
    if (c->sn >= UINT32_MAX - 1u || !cb_grow_tab((void **)&c->stab, &c->scap, c->sn, sizeof(*c->stab), 32u, 1)) { c->ev.failed = JSON_OOM; return 0u; }
    uint64_t h = fnv1a64((const uint8_t *)ids, (size_t)n * sizeof(*ids)); size_t m = c->scap - 1u, i = (size_t)(h & m);
    while (c->stab[i].id) {
        if (c->stab[i].h == h && c->stab[i].n == n && (!n || !memcmp(c->keys + c->stab[i].off, ids, (size_t)n * sizeof(*ids)))) return c->stab[i].id;
        i = (i + 1u) & m;
    }
    if (c->klen + n > c->kcap) {
        size_t nc = c->kcap ? c->kcap * 2u : 64u; while (nc < c->klen + n) nc *= 2u;
        uint32_t *nk = (uint32_t *)realloc(c->keys, nc * sizeof(*nk));
        if (!nk) { c->ev.failed = JSON_OOM; return 0u; }
        c->keys = nk; c->kcap = nc;
    }
    uint32_t off = (uint32_t)c->klen, id = (uint32_t)++c->sn;
    if (n) memcpy(c->keys + off, ids, (size_t)n * sizeof(*ids));
    c->klen += n; json_char(&c->meta, 2); cb_uv(&c->meta, id); cb_uv(&c->meta, n);
    for (uint32_t k = 0u; k < n; k++) cb_uv(&c->meta, ids[k]);
    if (c->meta.failed) { c->ev.failed = JSON_OOM; return 0u; }
    c->stab[i] = (cb_sch_t){h, off, n, id}; return id;
}
static uint64_t cb_num_delta(cb_ctx_t *c, uint32_t sid, uint32_t fidx, uint64_t v) {
    if (!cb_grow_tab((void **)&c->ntab, &c->ncap, c->nn, sizeof(*c->ntab), 64u, 2)) { c->ev.failed = JSON_OOM; return 0u; }
    uint64_t key = ((uint64_t)sid << 32) | fidx;
    size_t m = c->ncap - 1u, i = (size_t)(fnv1a64((const uint8_t *)&key, 8u) & m);
    while (c->ntab[i].used && c->ntab[i].key != key) i = (i + 1u) & m;
    uint64_t prev = c->ntab[i].used ? c->ntab[i].val : 0u;
    if (!c->ntab[i].used) c->nn++;
    c->ntab[i] = (cb_num_t){key, v, 1u};
    return v - prev;
}
static void cb_ws(const char **pp, const char *end) { while (*pp < end && (**pp == ' ' || **pp == '\t' || **pp == '\r' || **pp == '\n')) (*pp)++; }
static int cb_hex4(const char **pp, const char *end, uint32_t *out) {
    if (end - *pp < 4) return 0;
    uint32_t v = 0u;
    for (int i = 0; i < 4; i++) {
        unsigned char ch = (unsigned char)(*pp)[i];
        unsigned d = ch >= '0' && ch <= '9' ? (unsigned)(ch - '0') : ch >= 'a' && ch <= 'f' ? (unsigned)(ch - 'a') + 10u : ch >= 'A' && ch <= 'F' ? (unsigned)(ch - 'A') + 10u : 16u;
        if (d == 16u) return 0;
        v = (v << 4) | d;
    }
    *pp += 4; *out = v; return 1;
}
static int cb_str(cb_ctx_t *c, const char **pp, const char *end) {
    const char *p = *pp; c->str.len = 0u;
    if (p >= end || *p++ != '"') return 0;
    while (p < end) {
        unsigned char ch = (unsigned char)*p++;
        if (ch == '"') { *pp = p; return !c->str.failed; }
        if (ch < 0x20u) return 0;
        if (ch != '\\') { json_char(&c->str, (char)ch); continue; }
        if (p >= end) return 0;
        unsigned char e = (unsigned char)*p++;
        if (e == '"' || e == '\\' || e == '/') json_char(&c->str, (char)e);
        else if (e == 'b' || e == 'f' || e == 'n' || e == 'r' || e == 't')
            json_char(&c->str, e == 'b' ? '\b' : e == 'f' ? '\f' : e == 'n' ? '\n' : e == 'r' ? '\r' : '\t');
        else if (e == 'u') {
            uint32_t cp = 0u, lo = 0u;
            if (!cb_hex4(&p, end, &cp)) return 0;
            if (cp >= 0xd800u && cp <= 0xdbffu) {
                if (end - p < 2 || p[0] != '\\' || p[1] != 'u') return 0;
                p += 2; if (!cb_hex4(&p, end, &lo) || lo < 0xdc00u || lo > 0xdfffu) return 0;
                cp = 0x10000u + (((cp - 0xd800u) << 10) | (lo - 0xdc00u));
            } else if (cp >= 0xdc00u && cp <= 0xdfffu) return 0;
            if (cp < 0x80u) json_char(&c->str, (char)cp);
            else if (cp < 0x800u) { char u[2] = {(char)(0xc0u | (cp >> 6)), (char)(0x80u | (cp & 0x3fu))}; json_bytes(&c->str, u, 2u); }
            else if (cp < 0x10000u) { char u[3] = {(char)(0xe0u | (cp >> 12)), (char)(0x80u | ((cp >> 6) & 0x3fu)), (char)(0x80u | (cp & 0x3fu))}; json_bytes(&c->str, u, 3u); }
            else { char u[4] = {(char)(0xf0u | (cp >> 18)), (char)(0x80u | ((cp >> 12) & 0x3fu)), (char)(0x80u | ((cp >> 6) & 0x3fu)), (char)(0x80u | (cp & 0x3fu))}; json_bytes(&c->str, u, 4u); }
        } else return 0;
    }
    return 0;
}
static int cb_skip(const char **pp, const char *end, int depth) {
    if (depth > 48) return 0;
    cb_ws(pp, end); if (*pp >= end) return 0;
    char ch = **pp;
    if (ch == '"') {
        (*pp)++;
        while (*pp < end) { unsigned char c = (unsigned char)*(*pp)++; if (c == '"') return 1; if (c == '\\' && (*pp)++ >= end) return 0; }
        return 0;
    }
    if (ch == '{' || ch == '[') {
        char close = ch == '{' ? '}' : ']'; (*pp)++; cb_ws(pp, end);
        if (*pp < end && **pp == close) { (*pp)++; return 1; }
        for (;;) {
            if (ch == '{' && (!cb_skip(pp, end, depth + 1) || (cb_ws(pp, end), *pp >= end || *(*pp)++ != ':'))) return 0;
            if (!cb_skip(pp, end, depth + 1)) return 0;
            cb_ws(pp, end); if (*pp >= end) return 0;
            if (**pp == close) { (*pp)++; return 1; }
            if (*(*pp)++ != ',') return 0;
        }
    }
    while (*pp < end && !strchr(",}] \t\r\n", **pp)) (*pp)++;
    return 1;
}
static int cb_key(cb_ctx_t *c, const char **pp, const char *end, char *kbuf, size_t kcap) {
    cb_ws(pp, end); if (!cb_str(c, pp, end) || c->str.len >= kcap || (c->str.len && memchr(c->str.data, 0, c->str.len))) return 0;
    memcpy(kbuf, c->str.data, c->str.len); kbuf[c->str.len] = '\0';
    cb_ws(pp, end); if (*pp >= end || *(*pp)++ != ':') return 0;
    cb_ws(pp, end); return 1;
}
static int cb_parse_u64(const char **pp, const char *end, uint64_t *out) {
    const char *p = *pp; if (p >= end || !isdigit((unsigned char)*p)) return 0;
    char tmp[32]; size_t n = 0u;
    while (p < end && isdigit((unsigned char)*p) && n < 31u) tmp[n++] = *p++;
    if (p < end && isdigit((unsigned char)*p)) return 0;
    tmp[n] = '\0'; errno = 0; char *ep = NULL; unsigned long long v = strtoull(tmp, &ep, 10);
    if (errno || ep != tmp + n) return 0;
    *pp = p; *out = (uint64_t)v; return 1;
}
static int cb_enc_val(cb_ctx_t *c, const char **pp, const char *end, uint32_t sid, uint32_t fidx, int depth) {
    if (depth > 48 || c->ev.failed) return 0;
    cb_ws(pp, end); if (*pp >= end) return 0;
    char ch = **pp;
    if (ch == 'n' && end - *pp >= 4 && !memcmp(*pp, "null", 4)) { *pp += 4; json_char(&c->ev, 0); return 1; }
    if (ch == 'f' && end - *pp >= 5 && !memcmp(*pp, "false", 5)) { *pp += 5; json_char(&c->ev, 1); return 1; }
    if (ch == 't' && end - *pp >= 4 && !memcmp(*pp, "true", 4)) { *pp += 4; json_char(&c->ev, 2); return 1; }
    if (ch == '"') {
        if (!cb_str(c, pp, end)) return 0;
        uint32_t id = cb_intern(c, c->str.data, c->str.len);
        json_char(&c->ev, 8); cb_uv(&c->ev, id); return !c->ev.failed;
    }
    if (ch == '-' || isdigit((unsigned char)ch)) {
        const char *st = *pp, *p = st; int is_neg = (ch == '-'), is_flt = 0;
        if (is_neg) p++;
        while (p < end && (isdigit((unsigned char)*p) || *p == '.' || *p == 'e' || *p == 'E' || *p == '+' || *p == '-')) {
            if (*p == '.' || *p == 'e' || *p == 'E') is_flt = 1;
            p++;
        }
        size_t n = (size_t)(p - st); if (!n || n >= 128u) return 0;
        char tmp[128]; memcpy(tmp, st, n); tmp[n] = '\0'; errno = 0; char *ep = NULL;
        if (is_flt) {
            double d = strtod(tmp, &ep); uint64_t bits = 0u; memcpy(&bits, &d, 8u);
            if (ep != tmp + n) return 0;
            uint8_t le[8]; put_u64_le(le, bits); json_char(&c->ev, 7); json_bytes(&c->ev, (const char *)le, 8u);
        } else if (is_neg) {
            long long i = strtoll(tmp, &ep, 10); if (errno || ep != tmp + n) return 0;
            if (!i) json_char(&c->ev, 4); else { json_char(&c->ev, 6); cb_sv(&c->ev, cb_num_delta(c, sid, fidx, (uint64_t)i)); }
        } else {
            unsigned long long u = strtoull(tmp, &ep, 10); if (errno || ep != tmp + n) return 0;
            if (!u) json_char(&c->ev, 3); else { json_char(&c->ev, 5); cb_sv(&c->ev, cb_num_delta(c, sid, fidx, (uint64_t)u)); }
        }
        *pp = p; return !c->ev.failed;
    }
    if (ch == '[') {
        (*pp)++; cb_ws(pp, end); const char *scan = *pp; uint32_t cnt = 0u;
        if (scan < end && *scan != ']') for (;;) {
            if (!cb_skip(&scan, end, depth + 1)) return 0;
            cnt++; cb_ws(&scan, end); if (scan >= end) return 0;
            if (*scan == ']') break;
            if (*scan++ != ',') return 0;
        }
        json_char(&c->ev, 9); cb_uv(&c->ev, cnt);
        if (*pp < end && **pp == ']') { (*pp)++; return !c->ev.failed; }
        for (uint32_t k = 0u; k < cnt; k++) {
            if (!cb_enc_val(c, pp, end, sid, fidx, depth + 1) || (cb_ws(pp, end), *pp >= end) || *(*pp)++ != (k + 1u < cnt ? ',' : ']')) return 0;
        }
        return !c->ev.failed;
    }
    if (ch == '{') {
        typedef struct { uint32_t kid; const char *vs, *ve; } kv_t;
        kv_t local[16], *kvs = local; uint32_t cap = 16u, n = 0u, lk[16], *kids = lk; int ok = 0;
        (*pp)++; cb_ws(pp, end);
        if (*pp < end && **pp == '}') { (*pp)++; ok = 1; goto emit_obj; }
        for (;;) {
            cb_ws(pp, end); if (!cb_str(c, pp, end)) goto obj_done;
            uint32_t kid = cb_intern(c, c->str.data, c->str.len);
            if (!kid || (cb_ws(pp, end), *pp >= end || *(*pp)++ != ':')) goto obj_done;
            cb_ws(pp, end); const char *vs = *pp; if (!cb_skip(pp, end, depth + 1)) goto obj_done;
            const char *ve = *pp;
            if (n == cap) {
                uint32_t nc = cap * 2u; kv_t *nk = (kv_t *)malloc(nc * sizeof(*nk)); uint32_t *ni = (uint32_t *)malloc(nc * sizeof(*ni));
                if (!nk || !ni) { free(nk); free(ni); goto obj_done; }
                memcpy(nk, kvs, n * sizeof(*nk)); memcpy(ni, kids, n * sizeof(*ni));
                if (kvs != local) { free(kvs); free(kids); }
                kvs = nk; kids = ni; cap = nc;
            }
            kvs[n] = (kv_t){kid, vs, ve}; kids[n] = kid; n++;
            cb_ws(pp, end); if (*pp >= end) goto obj_done;
            if (**pp == '}') { (*pp)++; ok = 1; break; }
            if (*(*pp)++ != ',') goto obj_done;
        }
emit_obj:
        if (ok) {
            uint32_t nsid = cb_intern_sch(c, kids, n); if (!nsid) { ok = 0; goto obj_done; }
            json_char(&c->ev, 10); cb_uv(&c->ev, nsid);
            for (uint32_t k = 0u; k < n && ok; k++) { const char *vp = kvs[k].vs; ok = cb_enc_val(c, &vp, kvs[k].ve, nsid, k, depth + 1); cb_ws(&vp, kvs[k].ve); if (vp != kvs[k].ve) ok = 0; }
        }
obj_done:
        if (kvs != local) { free(kvs); free(kids); }
        return ok && !c->ev.failed;
    }
    return 0;
}
static int cb_enc_event(cb_ctx_t *c, uint16_t kind, uint64_t seq, const char *js, size_t jlen) {
    const char *p = js, *end = js + jlen, *ps = NULL, *pe = NULL;
    int has_ns = 0, has_h = 0, has_p = 0; uint64_t ns = 0u, packed = 0u, task = 0u;
    uint32_t req = 0u, span = 0u, nc = 0u, cids[16]; char key[24];
    cb_ws(&p, end); if (p >= end || *p++ != '{') return 0;
    cb_ws(&p, end);
    if (p < end && *p != '}') for (;;) {
        if (!cb_key(c, &p, end, key, sizeof(key))) return 0;
        if (!strcmp(key, "payload")) { ps = p; if (!cb_skip(&p, end, 0)) return 0; pe = p; has_p = 1; }
        else if (!strcmp(key, "monotonic_ns")) { if (!cb_parse_u64(&p, end, &ns)) return 0; has_ns = 1; }
        else if (!strcmp(key, "task_id")) { if (!cb_parse_u64(&p, end, &task) || task > UINT32_MAX) return 0; }
        else if (!strcmp(key, "seq")) { uint64_t s2 = 0u; if (!cb_parse_u64(&p, end, &s2)) return 0; }
        else if (!strcmp(key, "kind")) { uint64_t k2 = 0u; if (!cb_parse_u64(&p, end, &k2) || k2 != kind) return 0; }
        else if (!strcmp(key, "kind_name")) { if (!cb_skip(&p, end, 0)) return 0; }
        else if (!strcmp(key, "request_id")) { if (!cb_str(c, &p, end)) return 0; req = c->str.len ? cb_intern(c, c->str.data, c->str.len) : 0u; }
        else if (!strcmp(key, "handle")) {
            if (end - p >= 4 && !memcmp(p, "null", 4)) p += 4;
            else {
                uint64_t g = 0u, sl = 0u, pk = 0u; int hg = 0, hs = 0, hp = 0; char hk[16];
                if (p >= end || *p++ != '{') return 0;
                cb_ws(&p, end);
                if (p < end && *p != '}') for (;;) {
                    if (!cb_key(c, &p, end, hk, sizeof(hk))) return 0;
                    if (!strcmp(hk, "gen")) { if (!cb_parse_u64(&p, end, &g) || g > UINT32_MAX) return 0; hg = 1; }
                    else if (!strcmp(hk, "slot")) { if (!cb_parse_u64(&p, end, &sl) || sl > UINT32_MAX) return 0; hs = 1; }
                    else if (!strcmp(hk, "packed")) { if (!cb_parse_u64(&p, end, &pk)) return 0; hp = 1; }
                    else return 0;
                    cb_ws(&p, end); if (p >= end) return 0; if (*p == '}') { p++; break; } if (*p++ != ',') return 0;
                }
                if (!hg || !hs || !g || !sl) return 0;
                packed = (g << 32) | sl; if (hp && pk != packed) return 0; has_h = 1;
            }
        } else if (!strcmp(key, "span")) {
            if (end - p >= 4 && !memcmp(p, "null", 4)) p += 4;
            else {
                uint64_t ln = 0u, co = 0u; char fbuf[256] = "", fnbuf[256] = "", sk[16], spbuf[560]; int oksp = 0;
                if (p >= end || *p++ != '{') return 0;
                cb_ws(&p, end);
                if (p < end && *p != '}') for (;;) {
                    if (!cb_key(c, &p, end, sk, sizeof(sk))) return 0;
                    if (!strcmp(sk, "line")) { if (!cb_parse_u64(&p, end, &ln) || ln > UINT32_MAX) return 0; }
                    else if (!strcmp(sk, "col")) { if (!cb_parse_u64(&p, end, &co) || co > UINT32_MAX) return 0; }
                    else if (!strcmp(sk, "file") || !strcmp(sk, "func")) {
                        int is_fn = !strcmp(sk, "func"); char *dst = is_fn ? fnbuf : fbuf;
                        if (!cb_str(c, &p, end) || c->str.len >= 256u || (c->str.len && memchr(c->str.data, 0, c->str.len))) return 0;
                        memcpy(dst, c->str.data, c->str.len); dst[c->str.len] = '\0'; oksp |= is_fn ? 2 : 1;
                    } else return 0;
                    cb_ws(&p, end); if (p >= end) return 0; if (*p == '}') { p++; break; } if (*p++ != ',') return 0;
                }
                if (oksp != 3) return 0;
                int sn = snprintf(spbuf, sizeof(spbuf), "%s%c%llu%c%llu%c%s", fbuf, 0, (unsigned long long)ln, 0, (unsigned long long)co, 0, fnbuf);
                if (sn <= 0 || (size_t)sn >= sizeof(spbuf)) return 0;
                span = cb_intern(c, spbuf, (size_t)sn);
            }
        } else if (!strcmp(key, "callers")) {
            if (p >= end || *p++ != '[') return 0;
            cb_ws(&p, end);
            if (p < end && *p == ']') p++;
            else for (;;) {
                if (nc >= 16u || !cb_str(c, &p, end)) return 0;
                cids[nc++] = cb_intern(c, c->str.data, c->str.len);
                cb_ws(&p, end); if (p >= end) return 0; if (*p == ']') { p++; break; } if (*p++ != ',') return 0;
            }
        } else return 0;
        cb_ws(&p, end); if (p >= end) return 0; if (*p == '}') { p++; break; } if (*p++ != ',') return 0;
    }
    cb_ws(&p, end); if (!has_p || p != end) return 0;
    uint64_t ds = seq - c->pseq; c->pseq = seq;
    uint8_t fl = (uint8_t)((ds == 1u) | (has_ns ? 2u : 0u) | (has_h ? 4u : 0u) | (task ? 8u : 0u)
        | (req == c->preq ? 16u : 0u) | (span == c->pspan ? 32u : 0u) | (nc ? 64u : 0u));
    json_char(&c->ev, 3); json_char(&c->ev, (char)fl); cb_uv(&c->ev, kind);
    if (!(fl & 1u)) cb_uv(&c->ev, ds);
    if (has_ns) { cb_sv(&c->ev, ns - c->pns); c->pns = ns; }
    if (has_h) { cb_sv(&c->ev, packed - c->phandle); c->phandle = packed; }
    if (task) cb_uv(&c->ev, task);
    if (!(fl & 16u)) { cb_uv(&c->ev, req); c->preq = req; }
    if (!(fl & 32u)) { cb_uv(&c->ev, span); c->pspan = span; }
    if (nc) { cb_uv(&c->ev, nc); for (uint32_t i = 0u; i < nc; i++) cb_uv(&c->ev, cids[i]); }
    if (!cb_enc_val(c, &ps, pe, 0u, 0u, 0)) return 0;
    cb_ws(&ps, pe); return ps == pe;
}
static int mm_encode_batch_v1(const uint8_t *jb, size_t jlen, uint64_t base_ns) {
    cb_ctx_t *c = &s_mm_cb;
    c->meta.len = c->ev.len = c->dstr.len = c->out.len = c->dn = c->sn = c->klen = c->nn = 0u;
    c->meta.failed = c->ev.failed = c->dstr.failed = c->str.failed = c->out.failed = JSON_OK;
    c->pseq = 0u; c->pns = base_ns; c->phandle = 0u; c->preq = c->pspan = 0u;
    if (c->dtab) memset(c->dtab, 0, c->dcap * sizeof(*c->dtab));
    if (c->stab) memset(c->stab, 0, c->scap * sizeof(*c->stab));
    if (c->ntab) memset(c->ntab, 0, c->ncap * sizeof(*c->ntab));
    for (size_t pos = 0u; pos < jlen; ) {
        if (pos + 14u > jlen) return 0;
        uint16_t k = rd_u16_le(jb + pos); uint64_t sq = rd_u64_le(jb + pos + 2u); uint32_t el = rd_u32_le(jb + pos + 10u);
        pos += 14u; if (el > jlen - pos || !cb_enc_event(c, k, sq, (const char *)(jb + pos), el)) return 0;
        pos += el;
    }
    json_bytes(&c->out, c->meta.data, c->meta.len); json_bytes(&c->out, c->ev.data, c->ev.len);
    return !c->out.failed && !c->ev.failed && c->out.len > 0u;
}
static void mm_cb_free(void) {
    cb_ctx_t *c = &s_mm_cb;
    free(c->meta.data); free(c->ev.data); free(c->dstr.data); free(c->str.data); free(c->out.data);
    free(c->dtab); free(c->stab); free(c->keys); free(c->ntab);
    memset(c, 0, sizeof(*c));
}
static void mm_ring_flush(void) {
    if (!s_mm_base) return;
    if (s_mm_batch_len > 0u) {
        if (mm_encode_batch_v1(s_mm_batch, s_mm_batch_len, s_mm_bns))
            mm_ring_write_rec(1u, 0u, s_mm_bfseq, s_mm_bseq, s_mm_bcnt, (const uint8_t *)s_mm_cb.out.data, s_mm_cb.out.len);
        else
            mm_ring_write_rec(3u, 0u, s_mm_bfseq, s_mm_bseq, s_mm_bcnt, s_mm_batch, s_mm_batch_len);
        s_mm_batch_len = 0u; s_mm_bfseq = 0u; s_mm_bcnt = 0u;
    }
    mm_ring_emit_meta();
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
    mm_cb_free();
    free(s_mm_meta); free(s_mm_batch); free(s_mm_cbuf); s_mm_meta = NULL; s_mm_batch = NULL; s_mm_cbuf = NULL;
    s_mm_meta_cap = s_mm_meta_h = s_mm_meta_n = s_mm_batch_cap = s_mm_batch_len = s_mm_cbuf_cap = 0u; s_mm_dirty = s_mm_has_meta = 0;
}
static int mm_ring_open(const char *path, size_t cap) {
    mm_ring_close(); if (cap < 4096u) cap = 4096u;
    int fd = open(path, O_RDWR | O_CREAT | O_TRUNC | O_CLOEXEC, 0600);
    if (fd < 0 || ftruncate(fd, (off_t)(256u + cap)) != 0) { if (fd >= 0) close(fd); return 0; }
    void *m = mmap(NULL, 256u + cap, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    if (m == MAP_FAILED) { close(fd); return 0; }
    size_t bcap = cap / 4u; if (bcap > 131072u) bcap = 131072u; if (bcap < 512u) bcap = 512u;
    s_mm_batch = (uint8_t *)malloc(bcap); s_mm_batch_cap = s_mm_batch ? bcap : 0u; s_mm_batch_len = 0u;
    s_mm_fd = fd; s_mm_base = (uint8_t *)m; s_mm_cap = cap; s_mm_gen = 0u; s_mm_flags = (s_rec_tier == 2) ? 0u : 2u; s_mm_dirty = s_mm_stopped = s_mm_has_meta = 0;
    s_mm_wp = s_mm_rp = s_mm_fseq = s_mm_lseq = s_mm_uncov = s_mm_uncov_first = s_mm_drop_ev = s_mm_drop_by = s_mm_bfseq = s_mm_bseq = s_mm_bcnt = s_mm_snap_n = 0u;
    s_mm_bns = mono_ns(); mm_write_hdr_raw(s_mm_base, s_mm_flags, 0u); mm_ring_emit_meta(); if (s_mm_dirty) mm_ring_flush();
    struct sigaction sa; memset(&sa, 0, sizeof(sa)); sa.sa_handler = mm_ring_crash_sig;
    sigaction(SIGSEGV, &sa, &s_old_segv); sigaction(SIGABRT, &sa, &s_old_abrt); sigaction(SIGBUS, &sa, &s_old_bus); return 1;
}
#else
static void mm_note_drop(uint64_t ev_cnt, uint64_t bytes, uint64_t fseq, uint64_t lseq, const char *reason) { (void)ev_cnt; (void)bytes; (void)fseq; (void)lseq; (void)reason; }
static inline void sync_mm_drops(void) {}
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
        if (s_mm_base) mm_note_drop(1u, frame_bytes, sq, sq, "counters_only");
        else { add_drops(1u, (uint64_t)frame_bytes); mark_incomplete_locked("counters_only", 0); }
        goto drop_free;
    }
    if (s_mm_base) {
        uint64_t sq = s_rec_seq++;
        if (s_sample_every > 1u && (s_ring_ev_seen++ % s_sample_every) != 0u) {
            mm_note_drop(1u, frame_bytes, sq, sq, "sampled");
            goto drop_free;
        }
        mm_ring_append_json(kind, sq, frame->data, len);
        sync_mm_drops();
        if (s_mm_uncov) mark_incomplete_locked("ring_wrap", 0);
        goto drop_free;
    }
    /* Match the portable recorder: payload plus the 22-byte frame header.
     * Once over budget, retain only the contiguous prefix of the history. */
    if (!s_frame_full) {
        int ring = s_frames_len >= s_event_budget;
        const char *reason = ring ? "ring_overflow"
            : (frame_bytes > s_frame_budget - s_rec_bytes) ? "byte_limit_exceeded" : NULL;
        if (reason) {
            saturate_frames_locked(reason);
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
        add_drops(1u, (uint64_t)frame_bytes);
        goto drop_free;
    }
    if (s_frames_len == s_frames_cap) {
        size_t ncap = s_frames_cap ? (s_frames_cap * 2u) : 64u;
        if (ncap > s_event_budget) ncap = s_event_budget;
        rec_frame_t *nf = (rec_frame_t *)realloc(s_frames, ncap * sizeof(rec_frame_t));
        if (!nf) {
            saturate_frames_locked("recorder_oom");
            add_drops(1u, (uint64_t)frame_bytes);
            fputs("slime: recording incomplete, recorder allocation failed\n", stderr);
            goto drop_free;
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
    return;
drop_free:
    if (!frame->borrowed) free(frame->data);
}
