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
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

static uint64_t fnv1a64(const uint8_t *data, size_t len) {
    uint64_t h = 0xcbf29ce484222325ULL;
    for (size_t i = 0; i < len; i++) {
        h ^= (uint64_t)data[i];
        h *= 0x00000100000001b3ULL;
    }
    return h;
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

static pthread_mutex_t s_rec_mu = PTHREAD_MUTEX_INITIALIZER;
static FILE *s_rec_fp = NULL;
static int s_rec_enabled = 0;
static int s_rec_mode = 0; /* 0=off, 1=failed, 2=all */
static uint64_t s_rec_seq = 1u;
static char s_out_path[1024];
static char *s_extra_deny[64];
static size_t s_extra_deny_len = 0u;

static void trim_ws(char *s) {
    size_t len = strlen(s);
    while (len > 0 && isspace((unsigned char)s[len - 1])) s[--len] = '\0';
    size_t start = 0;
    while (s[start] && isspace((unsigned char)s[start])) start++;
    if (start > 0) memmove(s, s + start, strlen(s + start) + 1u);
}

static void parse_policy_file(const char *path) {
    FILE *fp = fopen(path, "r");
    if (!fp) return;
    char line[512];
    while (fgets(line, sizeof(line), fp)) {
        char *hash = strchr(line, '#');
        if (hash) *hash = '\0';
        trim_ws(line);
        if (strncmp(line, "mode", 4) == 0) {
            char *eq = strchr(line, '=');
            if (!eq) continue;
            trim_ws(eq + 1);
            if (strstr(eq + 1, "all")) s_rec_mode = 2;
            else if (strstr(eq + 1, "failed")) s_rec_mode = 1;
            else s_rec_mode = 0;
        } else if (strncmp(line, "deny_fields", 11) == 0 || strncmp(line, "redact_fields", 13) == 0) {
            char *p = strchr(line, '[');
            while (p && s_extra_deny_len < 64u) {
                char *q1 = strchr(p, '"');
                if (!q1) break;
                char *q2 = strchr(q1 + 1, '"');
                if (!q2) break;
                size_t n = (size_t)(q2 - (q1 + 1));
                char *tok = (char *)malloc(n + 1u);
                if (tok) {
                    for (size_t i = 0; i < n; i++) tok[i] = (char)tolower((unsigned char)q1[1 + i]);
                    tok[n] = '\0';
                    s_extra_deny[s_extra_deny_len++] = tok;
                }
                p = q2 + 1;
            }
        }
    }
    fclose(fp);
}

static int is_sensitive_key(const char *k) {
    if (!k) return 0;
    char low[128];
    size_t i = 0;
    for (; k[i] && i + 1 < sizeof(low); i++) low[i] = (char)tolower((unsigned char)k[i]);
    low[i] = '\0';
    for (size_t j = 0; k_mandatory_deny[j]; j++) {
        if (strstr(low, k_mandatory_deny[j])) return 1;
    }
    for (size_t j = 0; j < s_extra_deny_len; j++) {
        if (s_extra_deny[j] && strstr(low, s_extra_deny[j])) return 1;
    }
    return 0;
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

static void write_header_locked(void) {
    if (!s_rec_fp) return;
    const char *mode_s = (s_rec_mode == 2) ? "all" : (s_rec_mode == 1) ? "failed" : "off";
    char hdr[1024];
    int n = snprintf(
        hdr, sizeof(hdr),
        "{\"abi_version\":\"0.0.7-v1\",\"build_options\":\"record\",\"capability_grants\":[],"
        "\"complete\":true,\"compiler_version\":\"0.0.7\",\"dropped_bytes\":0,\"dropped_events\":0,"
        "\"excluded_requests\":0,\"fidelity\":\"exact\",\"format_version\":2,"
        "\"handle_abi\":\"u64((generation_u32 << 32) | slot_u32)\",\"handler_fn\":\"main\","
        "\"incomplete_reason\":null,\"package_sha256\":\"\",\"policy\":{\"mode\":\"%s\"},"
        "\"provider_id\":\"native_sqlite_v1\",\"readonly_digests\":{},\"redacted_fields\":[],"
        "\"schema_id\":\"native_v1\",\"schema_version\":1,\"seed\":0,\"source_sha256\":\"\"}",
        mode_s);
    if (n <= 0 || (size_t)n >= sizeof(hdr)) return;
    uint64_t csum = fnv1a64((const uint8_t *)hdr, (size_t)n);
    uint8_t prefix[20];
    memcpy(prefix, "SLMRUN02", 8);
    put_u32_le(prefix + 8, (uint32_t)n);
    put_u64_le(prefix + 12, csum);
    (void)fwrite(prefix, 1, sizeof(prefix), s_rec_fp);
    (void)fwrite(hdr, 1, (size_t)n, s_rec_fp);
    (void)fflush(s_rec_fp);
}

static void write_frame_locked(uint16_t kind, const char *req_id, uint64_t handle, const char *detail) {
    if (!s_rec_fp || !s_rec_enabled) return;
    uint64_t seq = s_rec_seq++;
    uint64_t ns = mono_ns();
    const char *safe_detail = detail ? detail : "";
    if (is_sensitive_key(safe_detail)) safe_detail = "<REDACTED>";
    const char *kname = (kind == SLIME_EV_TX_PRESTATE) ? "TxPrestate"
        : (kind == SLIME_EV_TX_COMMIT_INTENT) ? "TxCommitIntent"
        : (kind == SLIME_EV_TX_OUTCOME) ? "TxOutcome"
        : (kind == SLIME_EV_HANDLE_OPEN) ? "HandleOpen"
        : (kind == SLIME_EV_HANDLE_CLOSE) ? "HandleClose"
        : "CapCall";
    char *buf = NULL;
    size_t blen = 0u;
    FILE *mem = open_memstream(&buf, &blen);
    if (!mem) return;
    fprintf(mem, "{\"callers\":[],\"handle\":");
    if (handle != 0u) {
        fprintf(mem, "{\"gen\":%u,\"packed\":%llu,\"slot\":%u}",
            (unsigned)(handle >> 32), (unsigned long long)handle, (unsigned)(handle & 0xffffffffu));
    } else {
        fputs("null", mem);
    }
    fprintf(mem, ",\"kind\":%u,\"kind_name\":\"%s\",\"monotonic_ns\":%llu,"
        "\"payload\":{\"detail\":",
        (unsigned)kind, kname, (unsigned long long)ns);
    json_escape_append(mem, safe_detail, strlen(safe_detail));
    fprintf(mem, "},\"request_id\":");
    json_escape_append(mem, req_id ? req_id : "native", req_id ? strlen(req_id) : 6u);
    fprintf(mem, ",\"seq\":%llu,\"span\":null,\"task_id\":0}", (unsigned long long)seq);
    fclose(mem);
    if (!buf) return;

    uint8_t *csum_in = (uint8_t *)malloc(10u + blen);
    if (csum_in) {
        put_u64_le(csum_in, seq);
        put_u16_le(csum_in + 8, kind);
        memcpy(csum_in + 10, buf, blen);
        uint64_t csum = fnv1a64(csum_in, 10u + blen);
        free(csum_in);
        uint8_t hdr[22];
        put_u32_le(hdr, (uint32_t)blen);
        put_u64_le(hdr + 4, seq);
        put_u16_le(hdr + 12, kind);
        put_u64_le(hdr + 14, csum);
        (void)fwrite(hdr, 1, sizeof(hdr), s_rec_fp);
        (void)fwrite(buf, 1, blen, s_rec_fp);
        (void)fflush(s_rec_fp);
    }
    free(buf);
}

static void on_exit_flush(void) {
    pthread_mutex_lock(&s_rec_mu);
    if (s_rec_fp) {
        (void)fflush(s_rec_fp);
        fclose(s_rec_fp);
        s_rec_fp = NULL;
    }
    s_rec_enabled = 0;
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
    if (s_rec_fp) {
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
    s_rec_fp = fopen(s_out_path, "wb");
    if (s_rec_fp) {
        s_rec_enabled = 1;
        write_header_locked();
        atexit(on_exit_flush);
    }
    pthread_mutex_unlock(&s_rec_mu);
}

#ifdef SLIME_CAP_DB_ACTIVE
static void on_store_event(void *ctx, const slime_store_record_event_t *ev) {
    (void)ctx;
    if (!ev) return;
    pthread_mutex_lock(&s_rec_mu);
    write_frame_locked(ev->event_kind, "native", ev->conn, ev->detail);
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
