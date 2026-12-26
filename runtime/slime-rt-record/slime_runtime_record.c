/*
 * Opt-in C11 runtime SLMRUN02 recorder bridge.
 * Staged and compiled ONLY when `slime build --record` / `--record-runtime` is set
 * (with `-DSLIME_STORE_RECORDING`). Default builds emit ZERO recorder symbols.
 */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include "slime_record.h"
#ifdef SLIME_CAP_DB_ACTIVE
#include "slime_store.h"
#endif

#include <ctype.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#define SLIME_REC_MAX_BYTES (16u * 1024u * 1024u)

static uint64_t fnv1a64(const uint8_t *data, size_t len) {
    uint64_t h = 0xcbf29ce484222325ULL;
    for (size_t i = 0; i < len; i++) {
        h ^= (uint64_t)data[i];
        h *= 0x00000100000001b3ULL;
    }
    return h;
}

static uint16_t rd_u16_le(const uint8_t *p) {
    return (uint16_t)p[0] | ((uint16_t)p[1] << 8);
}

static uint32_t rd_u32_le(const uint8_t *p) {
    return (uint32_t)p[0] | ((uint32_t)p[1] << 8)
        | ((uint32_t)p[2] << 16) | ((uint32_t)p[3] << 24);
}

static uint64_t rd_u64_le(const uint8_t *p) {
    uint64_t v = 0u;
    for (int i = 0; i < 8; i++) v |= ((uint64_t)p[i] << (i * 8));
    return v;
}

static void put_u16_le(uint8_t *p, uint16_t v) {
    p[0] = (uint8_t)(v & 0xffu);
    p[1] = (uint8_t)((v >> 8) & 0xffu);
}

static void put_u32_le(uint8_t *p, uint32_t v) {
    for (int i = 0; i < 4; i++) p[i] = (uint8_t)((v >> (i * 8)) & 0xffu);
}

static void put_u64_le(uint8_t *p, uint64_t v) {
    for (int i = 0; i < 8; i++) p[i] = (uint8_t)((v >> (i * 8)) & 0xffu);
}

static uint64_t mono_ns(void) {
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) return 0u;
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}

static const char *const k_mandatory_deny[] = {
    "authorization", "proxy-authorization", "cookie", "set-cookie",
    "password", "passwd", "passphrase", "secret", "client_secret",
    "api_key", "apikey", "x-api-key", "token", "access_token",
    "refresh_token", "id_token", "bearer", "credential", "credentials",
    "payment", "payment_method", "card_number", "card", "pan",
    "cvv", "cvc", "expiry", "iban", "routing_number", "account_number",
    "ssn", "private_key", NULL
};

typedef struct {
    uint64_t seq;
    uint16_t kind;
    char *json;
    size_t len;
} rec_frame_t;

static pthread_mutex_t s_rec_mu = PTHREAD_MUTEX_INITIALIZER;
static int s_rec_enabled = 0;
static int s_rec_flushed = 0;
static int s_rec_mode = 0; /* 0=off, 1=failed, 2=all */
static int s_rec_failed = 0;
static int s_rec_complete = 1;
static uint64_t s_rec_dropped_events = 0u;
static uint64_t s_rec_dropped_bytes = 0u;
static uint64_t s_rec_seq = 1u;
static size_t s_rec_bytes = 0u;
static char s_out_path[1024];
static char s_incomplete_reason[128];

static char **s_extra_deny = NULL;
static size_t s_extra_deny_len = 0u;
static size_t s_extra_deny_cap = 0u;

static char **s_redacted_fields = NULL;
static size_t s_redacted_len = 0u;
static size_t s_redacted_cap = 0u;

static rec_frame_t *s_frames = NULL;
static size_t s_frames_len = 0u;
static size_t s_frames_cap = 0u;

static void trim_ws(char *s) {
    size_t len = strlen(s);
    while (len > 0 && isspace((unsigned char)s[len - 1])) s[--len] = '\0';
    size_t start = 0;
    while (s[start] && isspace((unsigned char)s[start])) start++;
    if (start > 0) memmove(s, s + start, strlen(s + start) + 1u);
}

static void add_unique_str(char ***arr, size_t *len, size_t *cap, const char *s, size_t slen) {
    for (size_t i = 0; i < *len; i++) {
        if (strlen((*arr)[i]) == slen && strncmp((*arr)[i], s, slen) == 0) return;
    }
    if (*len == *cap) {
        size_t ncap = (*cap) ? (*cap * 2u) : 16u;
        char **na = (char **)realloc(*arr, ncap * sizeof(char *));
        if (!na) return;
        *arr = na;
        *cap = ncap;
    }
    char *tok = (char *)malloc(slen + 1u);
    if (!tok) return;
    for (size_t i = 0; i < slen; i++) tok[i] = (char)tolower((unsigned char)s[i]);
    tok[slen] = '\0';
    (*arr)[(*len)++] = tok;
}

static void parse_quoted_items(const char *p) {
    while (p && *p) {
        const char *q1 = strchr(p, '"');
        if (!q1) break;
        const char *end_br = strchr(p, ']');
        if (end_br && end_br < q1) break;
        const char *q2 = strchr(q1 + 1, '"');
        if (!q2) break;
        add_unique_str(&s_extra_deny, &s_extra_deny_len, &s_extra_deny_cap, q1 + 1, (size_t)(q2 - (q1 + 1)));
        p = q2 + 1;
    }
}

static void parse_policy_file(const char *path) {
    FILE *fp = fopen(path, "r");
    if (!fp) return;
    char line[1024];
    int in_deny_array = 0;
    while (fgets(line, sizeof(line), fp)) {
        char *hash = strchr(line, '#');
        if (hash) *hash = '\0';
        trim_ws(line);
        if (line[0] == '\0') continue;
        if (in_deny_array) {
            parse_quoted_items(line);
            if (strchr(line, ']')) in_deny_array = 0;
            continue;
        }
        if (strncmp(line, "mode", 4) == 0 && (line[4] == ' ' || line[4] == '=')) {
            char *eq = strchr(line, '=');
            if (!eq) continue;
            trim_ws(eq + 1);
            if (strstr(eq + 1, "all")) s_rec_mode = 2;
            else if (strstr(eq + 1, "failed")) s_rec_mode = 1;
            else s_rec_mode = 0;
        } else if (strncmp(line, "deny_fields", 11) == 0 || strncmp(line, "redact_fields", 13) == 0) {
            char *br = strchr(line, '[');
            if (!br) continue;
            parse_quoted_items(br + 1);
            if (!strchr(br + 1, ']')) in_deny_array = 1;
        }
    }
    fclose(fp);
}

static int matches_deny_rule(const char *text, size_t len) {
    if (!text || len == 0u) return 0;
    char *low = (char *)malloc(len + 1u);
    if (!low) return 0;
    for (size_t i = 0; i < len; i++) low[i] = (char)tolower((unsigned char)text[i]);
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
    free(low);
    return hit;
}

static void record_redacted_field_locked(const char *name, size_t len) {
    if (!name || len == 0u) return;
    add_unique_str(&s_redacted_fields, &s_redacted_len, &s_redacted_cap, name, len);
}

static void json_escape_append(FILE *fp, const char *s, size_t len) {
    fputc('"', fp);
    for (size_t i = 0; i < len; i++) {
        unsigned char c = (unsigned char)s[i];
        if (c == '"' || c == '\\') { fputc('\\', fp); fputc((int)c, fp); }
        else if (c == '\n') fputs("\\n", fp);
        else if (c == '\r') fputs("\\r", fp);
        else if (c == '\t') fputs("\\t", fp);
        else if (c < 0x20u) fprintf(fp, "\\u%04x", c);
        else fputc((int)c, fp);
    }
    fputc('"', fp);
}

static void write_prestate_payload_json_locked(
    FILE *mem, const uint8_t *p, size_t len, const char *fallback_table) {
    if (!p || len < 30u || memcmp(p, "SLMP", 4) != 0) {
        fputs("\"tables\":[]", mem);
        return;
    }
    size_t pos = 4u;
    uint32_t ver = rd_u32_le(p + pos); pos += 4u;
    uint64_t schema_v = rd_u64_le(p + pos); pos += 8u;
    uint64_t user_v = rd_u64_le(p + pos); pos += 8u;
    if (ver != 1u || pos + 2u > len) {
        fputs("\"tables\":[]", mem);
        return;
    }
    uint16_t tlen = rd_u16_le(p + pos); pos += 2u;
    if (pos + tlen + 4u > len) {
        fputs("\"tables\":[]", mem);
        return;
    }
    const char *tname = (const char *)(p + pos); pos += tlen;
    uint32_t ddl_len = rd_u32_le(p + pos); pos += 4u;
    if (pos + ddl_len + 8u > len) {
        fputs("\"tables\":[]", mem);
        return;
    }
    pos += ddl_len;
    uint32_t col_count = rd_u32_le(p + pos); pos += 4u;
    uint32_t row_count = rd_u32_le(p + pos); pos += 4u;

    const char **cols = (col_count > 0u) ? (const char **)calloc(col_count, sizeof(char *)) : NULL;
    size_t *clens = (col_count > 0u) ? (size_t *)calloc(col_count, sizeof(size_t)) : NULL;
    int *creacted = (col_count > 0u) ? (int *)calloc(col_count, sizeof(int)) : NULL;
    if (col_count > 0u && (!cols || !clens || !creacted)) {
        free(cols); free(clens); free(creacted);
        fputs("\"tables\":[]", mem);
        return;
    }
    uint32_t pk_col_idx = 0u;
    int has_id_col = 0;
    uint32_t parsed_cols = 0u;
    fputs("\"tables\":[{\"table\":", mem);
    json_escape_append(mem, tname, tlen);
    fprintf(mem, ",\"schema_version\":%llu,\"user_version\":%llu,\"columns\":[",
        (unsigned long long)schema_v, (unsigned long long)user_v);
    for (uint32_t c = 0; c < col_count; c++) {
        if (pos + 2u > len) break;
        uint16_t cl = rd_u16_le(p + pos); pos += 2u;
        if (pos + cl > len) break;
        cols[c] = (const char *)(p + pos);
        clens[c] = cl;
        creacted[c] = matches_deny_rule(cols[c], cl);
        if (!has_id_col && cl == 2u && memcmp(cols[c], "id", 2) == 0) {
            pk_col_idx = c;
            has_id_col = 1;
        }
        if (c > 0u) fputc(',', mem);
        json_escape_append(mem, cols[c], cl);
        pos += cl;
        parsed_cols++;
    }
    fputs("],\"pk_column\":", mem);
    if (parsed_cols > 0u) {
        json_escape_append(mem, cols[pk_col_idx], clens[pk_col_idx]);
    } else {
        fputs("\"id\"", mem);
    }
    fputs(",\"rows\":[", mem);
    for (uint32_t r = 0; r < row_count && parsed_cols == col_count; r++) {
        if (r > 0u) fputc(',', mem);
        size_t r_pos = pos;
        char pk_buf[64];
        const char *pk_ptr = NULL;
        size_t pk_len = 0u;
        int pk_redacted = 0;
        /* First pass: locate pk cell text matching pk_col_idx (or row index fallback). */
        for (uint32_t c = 0; c < col_count; c++) {
            if (r_pos >= len) break;
            uint8_t tag = p[r_pos++];
            int is_pk = (c == pk_col_idx);
            if (tag == 0u) {
                if (is_pk) { pk_ptr = "null"; pk_len = 4u; }
            } else if (tag == 1u && r_pos + 8u <= len) {
                int64_t iv = (int64_t)rd_u64_le(p + r_pos); r_pos += 8u;
                if (is_pk) {
                    if (creacted[c]) pk_redacted = 1;
                    else { int n = snprintf(pk_buf, sizeof(pk_buf), "%lld", (long long)iv); pk_ptr = pk_buf; pk_len = (n > 0) ? (size_t)n : 0u; }
                }
            } else if (tag == 2u && r_pos + 8u <= len) {
                uint64_t bits = rd_u64_le(p + r_pos); r_pos += 8u;
                if (is_pk) {
                    if (creacted[c]) pk_redacted = 1;
                    else { int n = snprintf(pk_buf, sizeof(pk_buf), "%llu", (unsigned long long)bits); pk_ptr = pk_buf; pk_len = (n > 0) ? (size_t)n : 0u; }
                }
            } else if ((tag == 3u || tag == 4u) && r_pos + 4u <= len) {
                uint32_t vlen = rd_u32_le(p + r_pos); r_pos += 4u;
                if (r_pos + vlen > len) break;
                if (is_pk) {
                    if (creacted[c] || matches_deny_rule((const char *)(p + r_pos), vlen)) pk_redacted = 1;
                    else if (tag == 3u) { pk_ptr = (const char *)(p + r_pos); pk_len = vlen; }
                }
                r_pos += vlen;
            }
        }
        if (pk_redacted) {
            pk_ptr = "<REDACTED>";
            pk_len = 10u;
        } else if (!pk_ptr) {
            int n = snprintf(pk_buf, sizeof(pk_buf), "%u", (unsigned)r);
            pk_ptr = pk_buf;
            pk_len = (n > 0) ? (size_t)n : 0u;
        }
        fputs("{\"pk\":", mem);
        json_escape_append(mem, pk_ptr, pk_len);
        fputs(",\"version\":1,\"cols\":{", mem);
        for (uint32_t c = 0; c < col_count; c++) {
            if (pos >= len) { fputs("}}", mem); goto end_rows; }
            uint8_t tag = p[pos++];
            if (c > 0u) fputc(',', mem);
            json_escape_append(mem, cols[c], clens[c]);
            fputc(':', mem);
            if (tag == 0u) {
                fputs("{\"t\":\"null\"}", mem);
            } else if (tag == 1u && pos + 8u <= len) {
                int64_t iv = (int64_t)rd_u64_le(p + pos); pos += 8u;
                if (creacted[c]) {
                    record_redacted_field_locked(cols[c], clens[c]);
                    fputs("{\"t\":\"text\",\"v\":\"<REDACTED>\"}", mem);
                } else {
                    fprintf(mem, "{\"t\":\"i64\",\"v\":%lld}", (long long)iv);
                }
            } else if (tag == 2u && pos + 8u <= len) {
                uint64_t bits = rd_u64_le(p + pos); pos += 8u;
                if (creacted[c]) {
                    record_redacted_field_locked(cols[c], clens[c]);
                    fputs("{\"t\":\"text\",\"v\":\"<REDACTED>\"}", mem);
                } else {
                    fprintf(mem, "{\"t\":\"f64\",\"v\":%llu}", (unsigned long long)bits);
                }
            } else if ((tag == 3u || tag == 4u) && pos + 4u <= len) {
                uint32_t vlen = rd_u32_le(p + pos); pos += 4u;
                if (pos + vlen > len) { fputs("{\"t\":\"null\"}}}", mem); goto end_rows; }
                const char *vp = (const char *)(p + pos);
                pos += vlen;
                if (creacted[c] || matches_deny_rule(vp, vlen)) {
                    record_redacted_field_locked(creacted[c] ? cols[c] : "value", creacted[c] ? clens[c] : 5u);
                    fputs("{\"t\":\"text\",\"v\":\"<REDACTED>\"}", mem);
                } else if (tag == 3u) {
                    fputs("{\"t\":\"text\",\"v\":", mem);
                    json_escape_append(mem, vp, vlen);
                    fputc('}', mem);
                } else {
                    fputs("{\"t\":\"blob\",\"v\":\"", mem);
                    for (uint32_t b = 0; b < vlen; b++) fprintf(mem, "%02x", (unsigned char)vp[b]);
                    fputs("\"}", mem);
                }
            } else {
                fputs("{\"t\":\"null\"}", mem);
            }
        }
        fputs("}}", mem);
    }
end_rows:
    fputs("]}]", mem);
    (void)fallback_table;
    free(cols);
    free(clens);
    free(creacted);
}

static void push_frame_locked(uint16_t kind, char *json, size_t len) {
    if (s_rec_bytes + len > SLIME_REC_MAX_BYTES) {
        s_rec_complete = 0;
        s_rec_dropped_events++;
        s_rec_dropped_bytes += (uint64_t)len;
        strncpy(s_incomplete_reason, "byte_limit_exceeded", sizeof(s_incomplete_reason) - 1u);
        free(json);
        return;
    }
    if (s_frames_len == s_frames_cap) {
        size_t ncap = s_frames_cap ? (s_frames_cap * 2u) : 64u;
        rec_frame_t *nf = (rec_frame_t *)realloc(s_frames, ncap * sizeof(rec_frame_t));
        if (!nf) {
            s_rec_complete = 0;
            s_rec_dropped_events++;
            s_rec_dropped_bytes += (uint64_t)len;
            strncpy(s_incomplete_reason, "recorder_oom", sizeof(s_incomplete_reason) - 1u);
            free(json);
            return;
        }
        s_frames = nf;
        s_frames_cap = ncap;
    }
    s_frames[s_frames_len].seq = s_rec_seq++;
    s_frames[s_frames_len].kind = kind;
    s_frames[s_frames_len].json = json;
    s_frames[s_frames_len].len = len;
    s_frames_len++;
    s_rec_bytes += len;
}

static void flush_archive_locked(void) {
    if (s_rec_flushed || !s_rec_enabled) return;
    s_rec_flushed = 1;
    if (s_rec_mode == 1 && !s_rec_failed) return;

    FILE *fp = fopen(s_out_path, "wb");
    if (!fp) return;

    char *hdr = NULL;
    size_t hlen = 0u;
    FILE *hmem = open_memstream(&hdr, &hlen);
    if (!hmem) { fclose(fp); return; }
    const char *mode_s = (s_rec_mode == 2) ? "all" : "failed";
    fprintf(hmem,
        "{\"abi_version\":\"0.0.7-v1\",\"build_options\":\"record\",\"capability_grants\":[],"
        "\"complete\":%s,\"compiler_version\":\"0.0.7\",\"dropped_bytes\":%llu,\"dropped_events\":%llu,"
        "\"excluded_requests\":0,\"fidelity\":\"exact\",\"format_version\":2,"
        "\"handle_abi\":\"u64((generation_u32 << 32) | slot_u32)\",\"handler_fn\":\"main\","
        "\"incomplete_reason\":",
        s_rec_complete ? "true" : "false",
        (unsigned long long)s_rec_dropped_bytes,
        (unsigned long long)s_rec_dropped_events);
    if (!s_rec_complete && s_incomplete_reason[0] != '\0') {
        json_escape_append(hmem, s_incomplete_reason, strlen(s_incomplete_reason));
    } else {
        fputs("null", hmem);
    }
    fprintf(hmem,
        ",\"package_sha256\":\"\",\"policy\":{\"mode\":\"%s\"},"
        "\"provider_id\":\"native_sqlite_v1\",\"readonly_digests\":{},\"redacted_fields\":[",
        mode_s);
    for (size_t i = 0; i < s_redacted_len; i++) {
        if (i > 0u) fputc(',', hmem);
        json_escape_append(hmem, s_redacted_fields[i], strlen(s_redacted_fields[i]));
    }
    fputs("],\"schema_id\":\"native_v1\",\"schema_version\":1,\"seed\":0,\"source_sha256\":\"\"}", hmem);
    fclose(hmem);
    if (!hdr) { fclose(fp); return; }

    int io_ok = 1;
    uint8_t prefix[20];
    memcpy(prefix, "SLMRUN02", 8);
    put_u32_le(prefix + 8, (uint32_t)hlen);
    put_u64_le(prefix + 12, fnv1a64((const uint8_t *)hdr, hlen));
    if (fwrite(prefix, 1, sizeof(prefix), fp) != sizeof(prefix) || fwrite(hdr, 1, hlen, fp) != hlen) {
        io_ok = 0;
    }
    free(hdr);

    for (size_t i = 0; i < s_frames_len && io_ok; i++) {
        rec_frame_t *fr = &s_frames[i];
        uint8_t *csum_in = (uint8_t *)malloc(10u + fr->len);
        if (!csum_in) { io_ok = 0; break; }
        put_u64_le(csum_in, fr->seq);
        put_u16_le(csum_in + 8, fr->kind);
        memcpy(csum_in + 10, fr->json, fr->len);
        uint64_t csum = fnv1a64(csum_in, 10u + fr->len);
        free(csum_in);

        uint8_t fhdr[22];
        put_u32_le(fhdr, (uint32_t)fr->len);
        put_u64_le(fhdr + 4, fr->seq);
        put_u16_le(fhdr + 12, fr->kind);
        put_u64_le(fhdr + 14, csum);
        if (fwrite(fhdr, 1, sizeof(fhdr), fp) != sizeof(fhdr)
            || fwrite(fr->json, 1, fr->len, fp) != fr->len) {
            io_ok = 0;
        }
    }
    if (fflush(fp) != 0) io_ok = 0;
    if (fclose(fp) != 0) io_ok = 0;
    (void)io_ok;
}

static void on_exit_flush(void) {
    pthread_mutex_lock(&s_rec_mu);
    flush_archive_locked();
    for (size_t i = 0; i < s_frames_len; i++) free(s_frames[i].json);
    free(s_frames);
    s_frames = NULL;
    s_frames_len = 0u;
    s_frames_cap = 0u;
    s_rec_enabled = 0;
    pthread_mutex_unlock(&s_rec_mu);
}

void slime_runtime_record_note_exit(int code) {
    if (code != 0) {
        pthread_mutex_lock(&s_rec_mu);
        s_rec_failed = 1;
        pthread_mutex_unlock(&s_rec_mu);
    }
}

void slime_runtime_record_finish(int failed) {
    pthread_mutex_lock(&s_rec_mu);
    if (failed) s_rec_failed = 1;
    flush_archive_locked();
    pthread_mutex_unlock(&s_rec_mu);
}

void slime_runtime_record_init(int argc, char **argv) {
    const char *policy = getenv("SLIME_RECORD_POLICY");
    const char *out = getenv("SLIME_RECORD_OUT");
    for (int i = 1; i + 1 < argc; i++) {
        if (strcmp(argv[i], "--record-policy") == 0) policy = argv[i + 1];
        else if (strcmp(argv[i], "--record-out") == 0) out = argv[i + 1];
    }
    if (!out || out[0] == '\0') return;
    pthread_mutex_lock(&s_rec_mu);
    if (s_rec_enabled) {
        pthread_mutex_unlock(&s_rec_mu);
        return;
    }
    s_rec_mode = 2; /* default all when --record-out supplied */
    if (policy && policy[0] != '\0') parse_policy_file(policy);
    if (s_rec_mode == 0) {
        pthread_mutex_unlock(&s_rec_mu);
        return;
    }
    strncpy(s_out_path, out, sizeof(s_out_path) - 1u);
    s_rec_enabled = 1;
    s_rec_flushed = 0;
    s_rec_failed = 0;
    s_rec_complete = 1;
    s_rec_dropped_events = 0u;
    s_rec_dropped_bytes = 0u;
    s_rec_bytes = 0u;
    s_incomplete_reason[0] = '\0';
    atexit(on_exit_flush);
    pthread_mutex_unlock(&s_rec_mu);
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

static void on_store_event(void *ctx, const slime_store_record_event_t *ev) {
    (void)ctx;
    if (!ev) return;
    pthread_mutex_lock(&s_rec_mu);
    if (!s_rec_enabled) {
        pthread_mutex_unlock(&s_rec_mu);
        return;
    }
    if (ev->db_err != 0 || ev->incomplete || ev->outcome == SLIME_DB_OUTCOME_UNCERTAIN
        || ev->event_kind == SLIME_EV_RECORD_GAP) {
        s_rec_failed = 1;
    }
    if (ev->event_kind == SLIME_EV_RECORD_GAP || ev->incomplete) {
        s_rec_complete = 0;
        s_rec_dropped_events++;
        strncpy(s_incomplete_reason, ev->detail ? ev->detail : "store_record_gap", sizeof(s_incomplete_reason) - 1u);
    }

    uint64_t seq = s_rec_seq;
    uint64_t ns = mono_ns();
    uint64_t handle = ev->tx ? ev->tx : ev->conn;
    const char *kname = (ev->event_kind == SLIME_EV_TX_PRESTATE) ? "TxPrestate"
        : (ev->event_kind == SLIME_EV_TX_COMMIT_INTENT) ? "TxCommitIntent"
        : (ev->event_kind == SLIME_EV_TX_OUTCOME) ? "TxOutcome"
        : (ev->event_kind == SLIME_EV_HANDLE_OPEN) ? "HandleOpen"
        : (ev->event_kind == SLIME_EV_HANDLE_CLOSE) ? "HandleClose"
        : (ev->event_kind == SLIME_EV_RECORD_GAP) ? "RecordGap"
        : "CapCall";

    const char *safe_detail = ev->detail ? ev->detail : "";
    size_t dlen = strlen(safe_detail);
    if (matches_deny_rule(safe_detail, dlen)) {
        record_redacted_field_locked("detail", 6u);
        safe_detail = "<REDACTED>";
        dlen = strlen(safe_detail);
    }

    char *buf = NULL;
    size_t blen = 0u;
    FILE *mem = open_memstream(&buf, &blen);
    if (!mem) {
        pthread_mutex_unlock(&s_rec_mu);
        return;
    }
    fprintf(mem, "{\"callers\":[],\"handle\":");
    if (handle != 0u) {
        fprintf(mem, "{\"gen\":%u,\"packed\":%llu,\"slot\":%u}",
            (unsigned)(handle >> 32), (unsigned long long)handle, (unsigned)(handle & 0xffffffffu));
    } else {
        fputs("null", mem);
    }
    fprintf(mem, ",\"kind\":%u,\"kind_name\":\"%s\",\"monotonic_ns\":%llu,\"payload\":{",
        (unsigned)ev->event_kind, kname, (unsigned long long)ns);
    if (ev->event_kind == SLIME_EV_TX_PRESTATE) {
        write_prestate_payload_json_locked(mem, ev->payload, ev->payload_len, safe_detail);
    } else if (ev->event_kind == SLIME_EV_RECORD_GAP) {
        fputs("\"gap_kind\":", mem);
        json_escape_append(mem, safe_detail, dlen);
        fputs(",\"required_field\":\"\"", mem);
    } else {
        fprintf(mem,
            "\"changes\":%llu,\"db_err\":%d,\"detail\":",
            (unsigned long long)ev->changes, (int)ev->db_err);
        json_escape_append(mem, safe_detail, dlen);
        fprintf(mem,
            ",\"incomplete\":%s,\"outcome\":\"%s\",\"schema_version\":%llu,"
            "\"sqlite_ext_err\":%d,\"stmt\":%llu,\"tx\":%llu,\"user_version\":%llu",
            ev->incomplete ? "true" : "false",
            outcome_name(ev->outcome),
            (unsigned long long)ev->schema_version,
            (int)ev->sqlite_ext_err,
            (unsigned long long)ev->stmt,
            (unsigned long long)ev->tx,
            (unsigned long long)ev->user_version);
    }
    fprintf(mem, "},\"request_id\":\"native\",\"seq\":%llu,\"span\":null,\"task_id\":0}",
        (unsigned long long)seq);
    fclose(mem);
    if (buf) push_frame_locked(ev->event_kind, buf, blen);
    pthread_mutex_unlock(&s_rec_mu);
}

void slime_runtime_record_attach_db(uint64_t conn) {
    pthread_mutex_lock(&s_rec_mu);
    int enabled = s_rec_enabled;
    pthread_mutex_unlock(&s_rec_mu);
    if (enabled) {
        (void)slime_store_v1_set_recorder(conn, on_store_event, NULL, 1024u * 1024u);
    }
}
#endif
