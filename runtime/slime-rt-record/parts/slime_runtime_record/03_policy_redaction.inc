
/* Only successful, nonempty copies into Http.parse_request owned fields.
 * These are transfer bytes, not allocations, and must never be added to RSS. */
void slime_runtime_record_http_copy_batch(uint64_t ops, uint64_t bytes) {
    if (!ops || !bytes ||
        !atomic_load_explicit(&slime_record_events_active, memory_order_relaxed)) return;
    rec_enqueue(REC_OP_HTTP_COPY, 0u, 0u, ops, bytes, NULL, NULL, 0u, NULL, 0u);
}

void slime_runtime_record_http_copy(uint64_t bytes) {
    slime_runtime_record_http_copy_batch(1u, bytes);
}

typedef struct {
    int has_copy, has_heap;
    uint64_t copy_ops, copy_bytes;
    uint64_t count, bytes, peak, start, live_end, new_peak, new_live;
} heap_snap_t;

static heap_snap_t conn_heap_snap_locked(const rec_conn_t *c) {
    if (!c->heap_index) {
        if (!c->has_retired_snap) return (heap_snap_t){0};
        return (heap_snap_t){
            .has_copy = c->r_has_copy, .has_heap = c->r_has_heap,
            .copy_ops = c->r_copy_ops, .copy_bytes = c->r_copy_bytes,
            .count = c->r_count, .bytes = c->r_bytes, .peak = c->r_peak,
            .start = c->r_start, .live_end = c->r_live_end,
            .new_peak = c->r_new_peak, .new_live = c->r_new_live,
        };
    }
    if (c->heap_overflow) return (heap_snap_t){0};
    uint64_t alloc_bytes = 0u;
    if (!u128_delta_u64(s_global_alloc_bytes, (rec_u128_t){c->heap_bytes_start_hi, c->heap_bytes_start_lo}, &alloc_bytes)) {
        /* Overflow retires the entire measurement interval (matching prior behavior). */
        return (heap_snap_t){0};
    }
    heap_snap_t s = {0};
    uint64_t copy_ops = 0u, copy_bytes = 0u;
    if (u128_delta_u64(s_global_copy_ops, (rec_u128_t){c->copy_ops_start_hi, c->copy_ops_start_lo}, &copy_ops) &&
        u128_delta_u64(s_global_copy_bytes, (rec_u128_t){c->copy_bytes_start_hi, c->copy_bytes_start_lo}, &copy_bytes)) {
        s.has_copy = 1;
        s.copy_ops = copy_ops;
        s.copy_bytes = copy_bytes;
    }
    if (!s_heap_invalid) {
        const heap_win_t *w = &s_win_state[c->heap_index - 1u];
        s.has_heap = 1;
        s.count = s_global_alloc_count - c->heap_count_start;
        s.bytes = alloc_bytes;
        s.peak = w->peak;
        s.start = c->heap_start;
        s.live_end = s_heap_live;
        s.new_peak = w->new_peak;
        s.new_live = w->new_live;
    }
    return s;
}

static void save_retired_snap_locked(rec_conn_t *c, const heap_snap_t *s) {
    c->has_retired_snap = 1;
    c->r_has_copy = s->has_copy;
    c->r_has_heap = s->has_heap;
    c->r_copy_ops = s->copy_ops;
    c->r_copy_bytes = s->copy_bytes;
    c->r_count = s->count;
    c->r_bytes = s->bytes;
    c->r_peak = s->peak;
    c->r_start = s->start;
    c->r_live_end = s->live_end;
    c->r_new_peak = s->new_peak;
    c->r_new_live = s->new_live;
}

static void write_heap_snap(json_buf *mem, const heap_snap_t *s) {
    if (s->has_copy) {
        json_text(mem, ",\"http_copies\":{\"operations\":"); json_uint(mem, s->copy_ops);
        json_text(mem, ",\"bytes\":"); json_uint(mem, s->copy_bytes);
        json_char(mem, '}');
    }
    if (!s->has_heap) return;
    json_text(mem, ",\"slime_heap\":{\"allocations\":"); json_uint(mem, s->count);
    json_text(mem, ",\"allocated_bytes\":"); json_uint(mem, s->bytes);
    json_text(mem, ",\"peak_live_bytes\":"); json_uint(mem, s->peak);
    json_text(mem, ",\"live_start_bytes\":"); json_uint(mem, s->start);
    json_text(mem, ",\"live_end_bytes\":"); json_uint(mem, s->live_end);
    json_text(mem, ",\"peak_new_live_bytes\":"); json_uint(mem, s->new_peak);
    json_text(mem, ",\"new_live_end_bytes\":"); json_uint(mem, s->new_live);
    json_char(mem, '}');
}
#endif

static char **s_extra_deny = NULL;
static size_t s_extra_deny_len = 0u;
static size_t s_extra_deny_cap = 0u;

static char **s_redacted_fields = NULL;
static size_t s_redacted_len = 0u;
static size_t s_redacted_cap = 0u;

static json_buf s_tail; /* borrows storage owned by a retained frame */
static rec_frame_t *s_frames = NULL;
static size_t s_frames_len = 0u;
static size_t s_frames_cap = 0u;

static int add_unique_str(char ***arr, size_t *len, size_t *cap, const char *s, size_t slen) {
    for (size_t i = 0; i < *len; i++) {
        if (strlen((*arr)[i]) == slen && strncasecmp((*arr)[i], s, slen) == 0) return 1;
    }
    if (*len == *cap) {
        size_t ncap = (*cap) ? (*cap * 2u) : 16u;
        char **na = (char **)realloc(*arr, ncap * sizeof(char *));
        if (!na) return 0;
        *arr = na;
        *cap = ncap;
    }
    char *tok = (char *)malloc(slen + 1u);
    if (!tok) return 0;
    for (size_t i = 0; i < slen; i++) tok[i] = (char)tolower((unsigned char)s[i]);
    tok[slen] = '\0';
    (*arr)[(*len)++] = tok;
    return 1;
}

static _Atomic uint64_t s_policy_gen = 1u;
static pthread_once_t s_deny_once = PTHREAD_ONCE_INIT;
static uint8_t s_lower_lut[256];

typedef struct {
    char *word;
    size_t len;
    uint16_t next;
} deny_rule_t;

typedef struct {
    uint64_t first_bits[4];
    uint16_t head[256];
    deny_rule_t *rules;
    size_t count;
    int fallback;
} deny_matcher_t;

static deny_matcher_t s_deny_matcher;

static void init_lower_lut(void) {
    s_lower_lut[0] = (uint8_t)' ';
    for (int i = 1; i < 256; i++) s_lower_lut[i] = (uint8_t)tolower(i);
}

static void clear_deny_matcher(deny_matcher_t *m) {
    for (size_t i = 0; i < m->count; i++) free(m->rules[i].word);
    free(m->rules);
    memset(m, 0, sizeof(*m));
}

static int add_deny_rule_entry(deny_matcher_t *m, const char *word, size_t *cap) {
    size_t len = strlen(word);
    if (!len || m->count >= UINT16_MAX) return 0;
    if (m->count == *cap) {
        size_t ncap = *cap ? (*cap * 2u) : 64u;
        deny_rule_t *nr = (deny_rule_t *)realloc(m->rules, ncap * sizeof(deny_rule_t));
        if (!nr) return 0;
        m->rules = nr;
        *cap = ncap;
    }
    char *copy = (char *)malloc(len + 1u);
    if (!copy) return 0;
    for (size_t i = 0; i < len; i++) copy[i] = (char)s_lower_lut[(unsigned char)word[i]];
    copy[len] = '\0';
    unsigned char first = (unsigned char)copy[0];
    size_t idx = m->count++;
    m->rules[idx] = (deny_rule_t){.word = copy, .len = len, .next = m->head[first]};
    m->head[first] = (uint16_t)(idx + 1u);
    m->first_bits[first >> 6] |= (UINT64_C(1) << (first & 63u));
    return 1;
}

static void rebuild_deny_matcher(void) {
    init_lower_lut();
    clear_deny_matcher(&s_deny_matcher);
    size_t cap = 0u;
    int ok = 1;
    for (size_t j = 0; ok && k_mandatory_deny[j]; j++) {
        ok = add_deny_rule_entry(&s_deny_matcher, k_mandatory_deny[j], &cap);
    }
    for (size_t j = 0; ok && j < s_extra_deny_len; j++) {
        if (s_extra_deny[j] && s_extra_deny[j][0]) {
            ok = add_deny_rule_entry(&s_deny_matcher, s_extra_deny[j], &cap);
        }
    }
    if (!ok) {
        clear_deny_matcher(&s_deny_matcher);
        s_deny_matcher.fallback = 1;
    }
    atomic_fetch_add_explicit(&s_policy_gen, 1u, memory_order_release);
}

static void init_deny_matcher_once(void) {
    if ((s_mm_backp == 2) != ((seen & (1u << SAMPLE)) != 0u)) return 0;
    if (s_mm_backp < 0) s_mm_backp = (s_rec_tier == 1) ? 1 : 0;
    rebuild_deny_matcher();
}

static void clear_strings_raw(char ***arr, size_t *len, size_t *cap) {
    for (size_t i = 0; i < *len; i++) free((*arr)[i]);
    free(*arr);
    *arr = NULL;
    *len = *cap = 0;
}

static void clear_strings(char ***arr, size_t *len, size_t *cap) {
    clear_strings_raw(arr, len, cap);
    if (arr == &s_extra_deny) rebuild_deny_matcher();
}

/* A bounded policy subset, not a general TOML parser. Consume every token.
 * Never start a recorder with a partially read list of denied fields. */
static const char *policy_space(const char *p, int multiline) {
    for (;;) {
        while (*p == ' ' || *p == '\t' || *p == '\r' || (multiline && *p == '\n')) p++;
        if (*p != '#') return p;
        while (*p && *p != '\n') p++;
        if (!multiline) return p;
    }
}

static const char *policy_deny_list(const char *p) {
    if (*p != '[') return NULL;
    p = policy_space(p + 1, 1);
    while (*p != ']') {
        if (*p != '"') return NULL;
        const char *start = ++p;
        while (*p != '"') {
            if ((unsigned char)*p < 32 || *p == '\\') return NULL;
            p++;
        }
        if (p == start) return NULL;
        if (!add_unique_str(&s_extra_deny, &s_extra_deny_len, &s_extra_deny_cap,
                                    start, (size_t)(p - start))) return NULL;
        p = policy_space(p + 1, 1);
        if (*p == ']') break;
        if (*p != ',') return NULL;
        p = policy_space(p + 1, 1);
    }
    return p + 1;
}

static const char *policy_number(const char *p, size_t *value) {
    size_t n = 0;
    if (!isdigit((unsigned char)*p)) return NULL;
    for (;;) {
        size_t d = (size_t)(*p++ - '0');
        if (n > (SIZE_MAX - d) / 10u) return NULL;
        n = n * 10u + d;
        if (*p == '_') {
            ++p;
            if (!isdigit((unsigned char)*p)) return NULL;
        }
        if (!isdigit((unsigned char)*p)) break;
    }
    *value = n;
    return p;
}

/* The policy is immutable while recording. Only memoize public labels,
 * never a request body, field value or denied string. Compare every byte
 * on a hit so a hash collision cannot change the redaction decision. */
typedef struct { size_t len; char text[96]; } rec_label_t;
static rec_label_t s_public_labels[64];
static rec_label_t s_public_labels_cold[64];

static int parse_policy(const char *p) {
    memset(s_public_labels, 0, sizeof(s_public_labels));
    enum { MODE, BYTES, EVENTS, RETAINED, UNRELATED, SHARE, ALLOW, TARGET, DENY, TIER, RINGB, SAMPLE, COMP, BACKP };
    static const char *const keys[] = {
        "mode", "max_bytes", "max_ring_events", "max_retained", "capture_unrelated",
        "allow_share", "allow_fields", "target_requests", "deny_fields", "tier",
        "ring_bytes", "sample_every", "compress_content", "backpressure", "redact_fields"
    };
    unsigned seen = 0;
    while (*(p = policy_space(p, 1))) {
        if (*p == '[') {
            if (!strncmp(p, "[record]", 8) || !strncmp(p, "[limits]", 8)) p += 8;
            else if (!strncmp(p, "[redaction]", 11) || !strncmp(p, "[retention]", 11)) p += 11;
            else return 0;
        } else {
            const char *key = p;
            while (isalpha((unsigned char)*p) || *p == '_') p++;
            size_t len = (size_t)(p - key);
            size_t i = 0;
            size_t count = sizeof(keys) / sizeof(keys[0]);
            while (i < count && (len != strlen(keys[i]) || memcmp(keys[i], key, len))) i++;
            if (i == count) return 0;
            if (i > BACKP) i = DENY; /* legacy redact_fields alias */
            if (seen & (1u << i)) return 0;
            seen |= 1u << i;
            p = policy_space(p, 0);
            if (*p != '=') return 0;
            p = policy_space(p + 1, 0);
            if (i == MODE) {
                if (!strncmp(p, "\"all\"", 5)) { s_rec_mode = 2; p += 5; }
                else if (!strncmp(p, "\"failed\"", 8)) { s_rec_mode = 1; p += 8; }
                else if (!strncmp(p, "\"off\"", 5)) { s_rec_mode = 0; p += 5; }
                else return 0;
            } else if (i == TIER) {
                if (!strncmp(p, "\"complete\"", 10)) { s_rec_tier = 0; p += 10; }
                else if (!strncmp(p, "\"flight_history\"", 16) || !strncmp(p, "\"flight-history\"", 16)) { s_rec_tier = 1; p += 16; }
                else if (!strncmp(p, "\"counters\"", 10)) { s_rec_tier = 2; p += 10; }
                else return 0;
            } else if (i == COMP) {
                if (!strncmp(p, "true", 4)) { s_compress_content = 1; p += 4; }
                else if (!strncmp(p, "false", 5)) { s_compress_content = 0; p += 5; }
                else return 0;
            } else if (i == BACKP) {
                if (!strncmp(p, "\"stop_keep_prefix\"", 18)) { s_mm_backp = 0; p += 18; }
                else if (!strncmp(p, "\"stop\"", 6)) { s_mm_backp = 0; p += 6; }
                else if (!strncmp(p, "\"drop_oldest\"", 13)) { s_mm_backp = 1; if (!s_rec_tier) s_rec_tier = 1; p += 13; }
                else if (!strncmp(p, "\"overwrite\"", 11)) { s_mm_backp = 1; if (!s_rec_tier) s_rec_tier = 1; p += 11; }
                else if (!strncmp(p, "\"sample\"", 8)) { s_mm_backp = 2; if (!s_rec_tier) s_rec_tier = 1; p += 8; }
                else return 0;
            } else if (i <= RETAINED || i == RINGB || i == SAMPLE) {
                size_t n;
                p = policy_number(p, &n);
                if (!p) return 0;
                if (i == BYTES) {
                    if (n > SLIME_REC_POLICY_MAX_BYTES) {
                        fputs("slime: max_bytes exceeds 48 MiB native recording limit\n", stderr);
                        return 0;
                    }
                    s_frame_budget = n;
                    rec_sync_queue_limits(n);
                }
                if (i == EVENTS) s_event_budget = n;
                if (i == RETAINED) { s_retention_enabled = 1; s_retention_limit = n; }
                if (i == RINGB) { if (n < 4096u || n > SLIME_REC_POLICY_MAX_BYTES) return 0; s_ring_bytes = n; }
                if (i == SAMPLE) { if (n < 1u) return 0; s_sample_every = n; }
            } else if (i != DENY) {
                /* Native frames include process-wide state and arbitrary bytes.
                 * Never promise portable request or field isolation here. */
                fprintf(stderr, "slime: unsupported native recording policy key %s\n", keys[i]);
                return 0;
            } else {
                p = policy_deny_list(p);
                if (!p) return 0;
            }
        }
        p = policy_space(p, 0);
        if (*p != '\n' && *p != '\0') return 0;
    }
    if ((s_mm_backp == 2) != ((seen & (1u << SAMPLE)) != 0u)) return 0;
    if (s_mm_backp < 0) s_mm_backp = (s_rec_tier == 1) ? 1 : 0;
    rebuild_deny_matcher();
    return 1;
}

static void parse_policy_file(const char *path) {
    enum { POLICY_LIMIT = 65536 };
    FILE *fp = fopen(path, "rb");
    char *buf = fp ? (char *)malloc(POLICY_LIMIT + 1u) : NULL;
    size_t size = buf ? fread(buf, 1, POLICY_LIMIT + 1u, fp) : 0;
    int valid = buf && !ferror(fp) && feof(fp) && size <= POLICY_LIMIT && !memchr(buf, 0, size);
    if (fp && fclose(fp)) valid = 0;
    if (valid) {
        buf[size] = '\0';
        valid = parse_policy(buf);
    }
    free(buf);
    if (!valid) {
        s_rec_mode = 0;
        fputs("slime: recording disabled, invalid or unreadable recording policy\n", stderr);
    }
}

static int denies_field(const char *field) {
    for (size_t i = 0; i < s_extra_deny_len; i++) {
        if (strcmp(field, s_extra_deny[i]) == 0) return 1;
    }
    return 0;
}

static int matches_deny_rule_fallback(const char *text, size_t len) {
    char local[256];
    char *low = len < sizeof(local) ? local : (char *)malloc(len + 1u);
    if (!low) return 1;
    for (size_t i = 0; i < len; i++)
        low[i] = text[i] ? (char)tolower((unsigned char)text[i]) : ' ';
    low[len] = '\0';
    int hit = 0;
    for (size_t j = 0; k_mandatory_deny[j]; j++) {
        if (strstr(low, k_mandatory_deny[j])) { hit = 1; break; }
    }
    if (!hit) {
        for (size_t j = 0; j < s_extra_deny_len; j++) {
            if (s_extra_deny[j] && strstr(low, s_extra_deny[j])) { hit = 1; break; }
        }
    }
    if (low != local) free(low);
    return hit;
}

static int matches_deny_rule(const char *text, size_t len) {
    if (!text || len == 0u) return 0;
    pthread_once(&s_deny_once, init_deny_matcher_once);
    const deny_matcher_t *m = &s_deny_matcher;
    if (m->fallback) return matches_deny_rule_fallback(text, len);
    for (size_t i = 0; i < len; i++) {
        unsigned char c = s_lower_lut[(unsigned char)text[i]];
        if (!((m->first_bits[c >> 6] >> (c & 63u)) & 1u)) continue;
        for (uint16_t idx = m->head[c]; idx; idx = m->rules[idx - 1u].next) {
            const deny_rule_t *r = &m->rules[idx - 1u];
            if (r->len > len - i) continue;
            size_t k = 1u;
            while (k < r->len && s_lower_lut[(unsigned char)text[i + k]] == (unsigned char)r->word[k]) k++;
            if (k == r->len) return 1;
        }
    }
    return 0;
}

static int denied_label_cache(rec_label_t *cache, const char *text, size_t len) {
    if (!len) return 0;
    if (len > sizeof(cache[0].text)) return matches_deny_rule(text, len);
    const size_t count = 64u;
    size_t index = fnv1a64((const uint8_t *)text, len) % count;
    rec_label_t *entry = &cache[index];
    /* Common HTTP and SQL labels collide. Bound probing, then evict the
     * home slot if necessary, only after checking the current policy. */
    for (size_t j = 0; j < 8; j++) {
        rec_label_t *slot = &cache[(index + j) % count];
        if (slot->len == len && !memcmp(slot->text, text, len)) return 0;
        if (!slot->len) { entry = slot; break; }
    }
    if (matches_deny_rule(text, len)) return 1;
    memcpy(entry->text, text, len);
    entry->len = len;
    return 0;
}

static int denied_label_locked(const char *text, size_t len) {
    return denied_label_cache(s_public_labels, text, len);
}

static _Thread_local rec_label_t s_tls_labels[64];
static _Thread_local uint64_t s_tls_policy_gen;

static int tls_denied_label(const char *text, size_t len) {
    uint64_t gen = atomic_load_explicit(&s_policy_gen, memory_order_acquire);
    if (s_tls_policy_gen != gen) {
        memset(s_tls_labels, 0, sizeof(s_tls_labels));
        s_tls_policy_gen = gen;
    }
    return denied_label_cache(s_tls_labels, text, len);
}

static void record_redacted_field_locked(const char *name, size_t len) {
    if (!name || len == 0u) return;
    add_unique_str(&s_redacted_fields, &s_redacted_len, &s_redacted_cap, name, len);
}

typedef struct {
    char inline_names[8][64];
    size_t inline_lens[8];
    size_t count;
    char **extra;
    size_t *extra_lens;
    size_t extra_len, extra_cap;
    int incomplete;
    int ambiguous_id;
    int force_reason;
    char reason[128];
} rec_notes_t;

static void notes_redact(rec_notes_t *notes, const char *name, size_t len) {
    if (!notes || !name || !len) return;
    if (notes->count < 8u && len < sizeof(notes->inline_names[0])) {
        memcpy(notes->inline_names[notes->count], name, len);
        notes->inline_names[notes->count][len] = '\0';
        notes->inline_lens[notes->count] = len;
        notes->count++;
        return;
    }
    if (notes->extra_len == notes->extra_cap) {
        size_t ncap = notes->extra_cap ? (notes->extra_cap * 2u) : 8u;
        char **nn = (char **)realloc(notes->extra, ncap * sizeof(char *));
        size_t *nl = (size_t *)realloc(notes->extra_lens, ncap * sizeof(size_t));
        if (!nn || !nl) {
            if (nn) notes->extra = nn;
            if (nl) notes->extra_lens = nl;
            return;
        }
        notes->extra = nn;
        notes->extra_lens = nl;
        notes->extra_cap = ncap;
    }
    char *copy = (char *)malloc(len + 1u);
    if (!copy) return;
    memcpy(copy, name, len);
    copy[len] = '\0';
    notes->extra[notes->extra_len] = copy;
    notes->extra_lens[notes->extra_len] = len;
    notes->extra_len++;
}

static void notes_free(rec_notes_t *notes) {
    for (size_t i = 0; i < notes->extra_len; i++) free(notes->extra[i]);
    free(notes->extra);
    free(notes->extra_lens);
    notes->extra = NULL;
    notes->extra_lens = NULL;
    notes->extra_len = notes->extra_cap = 0u;
}

static void notes_commit_locked(rec_notes_t *notes) {
    for (size_t i = 0; i < notes->count; i++)
        record_redacted_field_locked(notes->inline_names[i], notes->inline_lens[i]);
    for (size_t i = 0; i < notes->extra_len; i++)
        record_redacted_field_locked(notes->extra[i], notes->extra_lens[i]);
    if (notes->incomplete) {
        if (s_rec_complete || notes->force_reason)
            snprintf(s_incomplete_reason, sizeof(s_incomplete_reason), "%s", notes->reason);
        s_rec_complete = 0;
    }
    notes_free(notes);
}

static void json_string_content(json_buf *fp, const char *s, size_t len) {
    static const uint8_t needs_esc[256] = {
        1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1, 1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,
        0,0,1,0,0,0,0,0,0,0,0,0,0,0,0,0, 0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,
        0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0, 0,0,0,0,0,0,0,0,0,0,0,0,1,0,0,0,
    };
    size_t start = 0;
    for (size_t i = 0; i < len; i++) {
        unsigned char c = (unsigned char)s[i];
        if (!needs_esc[c]) continue;
        if (i > start) json_bytes(fp, s + start, i - start);
        if (c == '"' || c == '\\') { json_char(fp, '\\'); json_char(fp, (int)c); }
        else if (c == '\n') json_text(fp, "\\n");
        else if (c == '\r') json_text(fp, "\\r");
        else if (c == '\t') json_text(fp, "\\t");
        else json_format(fp, "\\u%04x", (unsigned)c);
        start = i + 1;
    }
    if (len > start) json_bytes(fp, s + start, len - start);
}

static void json_escape_append(json_buf *fp, const char *s, size_t len) {
    json_char(fp, '"');
    json_string_content(fp, s, len);
    json_char(fp, '"');
}

#ifdef SLIME_CAP_DB_ACTIVE
