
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

static heap_snap_t conn_heap_snap_locked(const rec_conn_t *c) {
    if (!c->heap_index) return c->has_retired_snap ? c->retired_snap : (heap_snap_t){0};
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

static void write_heap_snap(json_buf *mem, const heap_snap_t *s) {
    if (s->has_copy) {
        json_kv_u(mem, ",\"http_copies\":{\"operations\":", s->copy_ops);
        json_kv_u(mem, ",\"bytes\":", s->copy_bytes);
        json_char(mem, '}');
    }
    if (!s->has_heap) return;
    json_kv_u(mem, ",\"slime_heap\":{\"allocations\":", s->count);
    json_kv_u(mem, ",\"allocated_bytes\":", s->bytes);
    json_kv_u(mem, ",\"peak_live_bytes\":", s->peak);
    json_kv_u(mem, ",\"live_start_bytes\":", s->start);
    json_kv_u(mem, ",\"live_end_bytes\":", s->live_end);
    json_kv_u(mem, ",\"peak_new_live_bytes\":", s->new_peak);
    json_kv_u(mem, ",\"new_live_end_bytes\":", s->new_live);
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
}

static void init_deny_matcher_once(void) {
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

typedef struct { const char *lit; int val; } policy_opt_t;
static const char *policy_enum(const char *p, const policy_opt_t *opts, int *out) {
    for (; opts->lit; opts++) {
        size_t n = strlen(opts->lit);
        if (!strncmp(p, opts->lit, n)) { *out = opts->val; return p + n; }
    }
    return NULL;
}

static int parse_policy(const char *p) {
    memset(s_public_labels, 0, sizeof(s_public_labels)); s_mm_backp = -1;
    enum { MODE, BYTES, EVENTS, RETAINED, UNRELATED, SHARE, ALLOW, TARGET, DENY, TIER, RINGB, SAMPLE, COMP, BACKP };
    static const char *const keys[] = {
        "mode", "max_bytes", "max_ring_events", "max_retained", "capture_unrelated",
        "allow_share", "allow_fields", "target_requests", "deny_fields", "tier",
        "ring_bytes", "sample_every", "compress_content", "backpressure", "redact_fields"
    };
    static const policy_opt_t mode_opts[] = {{"\"all\"", 2}, {"\"failed\"", 1}, {"\"off\"", 0}, {NULL, 0}};
    static const policy_opt_t tier_opts[] = {
        {"\"complete\"", 0}, {"\"flight_history\"", 1}, {"\"flight-history\"", 1}, {"\"counters\"", 2}, {NULL, 0}};
    static const policy_opt_t bool_opts[] = {{"true", 1}, {"false", 0}, {NULL, 0}};
    static const policy_opt_t backp_opts[] = {
        {"\"stop_keep_prefix\"", 0}, {"\"stop\"", 0}, {"\"drop_oldest\"", 1},
        {"\"overwrite\"", 1}, {"\"sample\"", 2}, {NULL, 0}};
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
            size_t i = 0, count = sizeof(keys) / sizeof(keys[0]);
            while (i < count && (len != strlen(keys[i]) || memcmp(keys[i], key, len))) i++;
            if (i == count) return 0;
            if (i > BACKP) i = DENY; /* legacy redact_fields alias */
            if (seen & (1u << i)) return 0;
            seen |= 1u << i;
            p = policy_space(p, 0);
            if (*p != '=') return 0;
            p = policy_space(p + 1, 0);
            if (i == MODE) { if (!(p = policy_enum(p, mode_opts, &s_rec_mode))) return 0; }
            else if (i == TIER) { if (!(p = policy_enum(p, tier_opts, &s_rec_tier))) return 0; }
            else if (i == COMP) { if (!(p = policy_enum(p, bool_opts, &s_compress_content))) return 0; }
            else if (i == BACKP) {
                if (!(p = policy_enum(p, backp_opts, &s_mm_backp))) return 0;
                if (s_mm_backp > 0 && !s_rec_tier) s_rec_tier = 1;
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

static void record_redacted_field_locked(const char *name, size_t len) {
    if (!name || len == 0u) return;
    add_unique_str(&s_redacted_fields, &s_redacted_len, &s_redacted_cap, name, len);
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

static void json_kv_s(json_buf *b, const char *k, const char *s, size_t n) { json_text(b, k); json_escape_append(b, s, n); }

#ifdef SLIME_CAP_DB_ACTIVE
