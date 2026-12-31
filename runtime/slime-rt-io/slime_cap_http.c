#if defined(_WIN32) && defined(_MSC_VER)
#include "slime_win32.h"
#endif
/*
 * Generic C11 HTTP/1.1 capability bridge wrapping `slime_http_v1_*` (`libslime_net_ffi.a`).
 * Uses generational logical handle IDs (never raw pointers) and copies parsed spans
 * into owned request storage so callers never hold dangling slices.
 * Zero application routing, business policy, TLS, or Store dependencies.
 */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include "slime_http_v1.h"
#include "slime_handle_table.h"

#include <ctype.h>
#include <stdatomic.h>

typedef struct {
    char *name;
    size_t name_len;
    char *val;
    size_t val_len;
} http_hdr_t;

typedef struct {
    uint8_t *method;
    size_t method_len;
    uint8_t *path;
    size_t path_len;
    http_hdr_t *headers;
    size_t header_count;
    uint8_t *body;
    size_t body_len;
    uint64_t consumed;
    uint64_t body_offset;
    uint32_t flags;
    uint16_t status;
} http_req_t;

static slime_htab_t s_http_tab = SLIME_HTAB_INIT;

static http_req_t *lookup_http_locked(uint64_t h) {
    return (http_req_t *)slime_htab_get_locked(&s_http_tab, h);
}

#ifdef SLIME_RECORD_HEAP
extern _Atomic uint8_t slime_record_events_active;
extern void slime_runtime_record_http_copy_batch(uint64_t ops, uint64_t bytes);
#endif

static uint8_t *arena_copy(uint8_t **cursor, const uint8_t *src, size_t len, uint64_t *copy_ops, uint64_t *copy_bytes) {
    uint8_t *dst = *cursor;
    if (len > 0) {
        memcpy(dst, src, len);
#ifdef SLIME_RECORD_HEAP
        (*copy_ops)++;
        *copy_bytes += (uint64_t)len;
#else
        (void)copy_ops;
        (void)copy_bytes;
#endif
        *cursor = dst + len;
    }
    return dst;
}

static void flush_http_copies(uint64_t ops, uint64_t bytes) {
#ifdef SLIME_RECORD_HEAP
    if (ops && bytes &&
        __builtin_expect(atomic_load_explicit(&slime_record_events_active, memory_order_relaxed) != 0, 0))
        slime_runtime_record_http_copy_batch(ops, bytes);
#else
    (void)ops;
    (void)bytes;
#endif
}

static int ascii_eq_ci(const char *a, size_t alen, const uint8_t *b, size_t blen) {
    if (alen != blen) return 0;
    for (size_t i = 0; i < alen; i++) {
        if (tolower((unsigned char)a[i]) != tolower((unsigned char)b[i])) return 0;
    }
    return 1;
}

static size_t find_header_end(const uint8_t *buf, size_t len) {
    if (len < 4u) return 0u;
    const uint8_t *p = buf;
    const uint8_t *end = buf + len - 3u;
    while (p < end) {
        const uint8_t *r = (const uint8_t *)memchr(p, '\r', (size_t)(end - p));
        if (!r) return 0u;
        if (r[1] == '\n' && r[2] == '\r' && r[3] == '\n') return (size_t)(r - buf) + 4u;
        p = r + 1u;
    }
    return 0u;
}

typedef struct {
    slime_http_config_v1_t cfg;
    size_t hdr_cap;
    size_t body_cap;
    slime_http_header_span_v1_t local_spans[64];
    slime_http_header_span_v1_t *spans;
    uint8_t local_body[4096];
    uint8_t *body_buf;
} http_scratch_t;

static int http_scratch_init(
    http_scratch_t *sc,
    uint64_t raw_len,
    uint32_t max_headers,
    uint32_t max_header_bytes,
    uint32_t max_body_bytes) {
    sc->cfg = slime_http_v1_config_default();
    if (max_headers > 0u) sc->cfg.max_headers = (size_t)max_headers;
    if (max_header_bytes > 0u) sc->cfg.max_header_bytes = (size_t)max_header_bytes;
    if (max_body_bytes > 0u) sc->cfg.max_body_bytes = (size_t)max_body_bytes;
    sc->hdr_cap = (size_t)(raw_len / 4u + 1u);
    if (sc->cfg.max_headers < sc->hdr_cap) sc->hdr_cap = sc->cfg.max_headers;
    sc->body_cap = (size_t)raw_len;
    if (sc->cfg.max_body_bytes < sc->body_cap) sc->body_cap = sc->cfg.max_body_bytes;
    sc->spans = sc->hdr_cap <= 64u
        ? sc->local_spans
        : (slime_http_header_span_v1_t *)calloc(sc->hdr_cap ? sc->hdr_cap : 1u, sizeof(*sc->spans));
    sc->body_buf = sc->body_cap <= sizeof(sc->local_body)
        ? sc->local_body
        : (uint8_t *)malloc(sc->body_cap ? sc->body_cap : 1u);
    if (!sc->spans || !sc->body_buf) {
        if (sc->spans != sc->local_spans) free(sc->spans);
        if (sc->body_buf != sc->local_body) free(sc->body_buf);
        sc->spans = NULL;
        sc->body_buf = NULL;
        return 0;
    }
    return 1;
}

static void http_scratch_free(http_scratch_t *sc) {
    if (sc->spans != sc->local_spans) free(sc->spans);
    if (sc->body_buf != sc->local_body) free(sc->body_buf);
}

static int add_sz(size_t *acc, size_t n) {
    if (n > SIZE_MAX - *acc) return 0;
    *acc += n;
    return 1;
}

/* Pack http_req_t, headers[], and all copied byte spans into one allocation. */
static int32_t http_store_req(
    const uint8_t *raw,
    size_t raw_len,
    const uint8_t *method,
    size_t method_len,
    const uint8_t *path,
    size_t path_len,
    uint16_t status,
    uint32_t flags,
    size_t consumed,
    const slime_http_header_span_v1_t *spans,
    size_t hcount,
    const uint8_t *body_buf,
    size_t body_len,
    uint64_t *out_h) {
    size_t str_bytes = 0u;
    if (hcount > SIZE_MAX / sizeof(http_hdr_t)) return SLIME_HTTP_V1_ERR_LIMIT;
    size_t hdr_bytes = hcount * sizeof(http_hdr_t);
    if (!add_sz(&str_bytes, method_len) || !add_sz(&str_bytes, path_len) || !add_sz(&str_bytes, body_len)) {
        return SLIME_HTTP_V1_ERR_LIMIT;
    }
    for (size_t i = 0; i < hcount; i++) {
        if (!add_sz(&str_bytes, spans[i].name.len) || !add_sz(&str_bytes, spans[i].value.len)) {
            return SLIME_HTTP_V1_ERR_LIMIT;
        }
    }
    size_t base_sz = (sizeof(http_req_t) + 7u) & ~(size_t)7u;
    size_t total = base_sz;
    if (!add_sz(&total, hdr_bytes) || !add_sz(&total, str_bytes)) return SLIME_HTTP_V1_ERR_LIMIT;
    uint8_t *arena = (uint8_t *)malloc(total);
    if (!arena) return SLIME_HTTP_V1_ERR_LIMIT;
    http_req_t *req = (http_req_t *)arena;
    memset(req, 0, sizeof(*req));
    req->headers = hcount > 0u ? (http_hdr_t *)(arena + base_sz) : NULL;
    req->header_count = hcount;
    uint8_t *cursor = arena + base_sz + hdr_bytes;
    uint64_t copy_ops = 0u, copy_bytes = 0u;
    req->method = arena_copy(&cursor, method, method_len, &copy_ops, &copy_bytes);
    req->method_len = method_len;
    req->path = arena_copy(&cursor, path, path_len, &copy_ops, &copy_bytes);
    req->path_len = path_len;
    req->body = body_len > 0u ? arena_copy(&cursor, body_buf, body_len, &copy_ops, &copy_bytes) : NULL;
    req->body_len = body_len;
    req->status = status;
    req->flags = flags;
    req->consumed = (uint64_t)consumed;
    req->body_offset = (uint64_t)find_header_end(raw, raw_len);
    for (size_t i = 0; i < hcount; i++) {
        const uint8_t *np = spans[i].name.len > 0u ? raw + spans[i].name.offset : NULL;
        const uint8_t *vp = spans[i].value.len > 0u ? raw + spans[i].value.offset : NULL;
        req->headers[i].name = (char *)arena_copy(&cursor, np, spans[i].name.len, &copy_ops, &copy_bytes);
        req->headers[i].name_len = spans[i].name.len;
        req->headers[i].val = (char *)arena_copy(&cursor, vp, spans[i].value.len, &copy_ops, &copy_bytes);
        req->headers[i].val_len = spans[i].value.len;
    }
    flush_http_copies(copy_ops, copy_bytes);
    if (!slime_htab_alloc(&s_http_tab, req, out_h)) {
        free(req);
        return SLIME_HTTP_V1_ERR_LIMIT;
    }
    return SLIME_HTTP_V1_OK;
}

int32_t slime_cap_http_parse_request(
    const uint8_t *raw,
    uint64_t raw_len,
    uint32_t max_headers,
    uint32_t max_header_bytes,
    uint32_t max_body_bytes,
    uint64_t *out_h) {
    if (!out_h || (raw_len > 0 && !raw) || raw_len > (uint64_t)SIZE_MAX) return SLIME_HTTP_V1_ERR_INVALID_ARG;
    http_scratch_t sc;
    if (!http_scratch_init(&sc, raw_len, max_headers, max_header_bytes, max_body_bytes)) {
        return SLIME_HTTP_V1_ERR_LIMIT;
    }
    slime_http_req_meta_v1_t meta;
    memset(&meta, 0, sizeof(meta));
    int32_t rc = slime_http_v1_parse_request(
        &sc.cfg, raw, (size_t)raw_len, 0u, &meta, sc.spans, sc.hdr_cap, sc.body_buf, sc.body_cap);
    if (rc == SLIME_HTTP_V1_OK) {
        const uint8_t *mp = meta.method.len > 0u ? raw + meta.method.offset : NULL;
        const uint8_t *pp = meta.target.len > 0u ? raw + meta.target.offset : NULL;
        rc = http_store_req(
            raw, (size_t)raw_len, mp, meta.method.len, pp, meta.target.len,
            0u, meta.flags, meta.consumed, sc.spans, meta.header_count,
            sc.body_buf, meta.body_len, out_h);
    }
    http_scratch_free(&sc);
    return rc;
}

static int32_t parse_response_impl(
    const uint8_t *raw,
    uint64_t raw_len,
    uint32_t max_headers,
    uint32_t max_header_bytes,
    uint32_t max_body_bytes,
    uint64_t *out_h,
    int eof) {
    if (!out_h || (raw_len > 0 && !raw) || raw_len > (uint64_t)SIZE_MAX) return SLIME_HTTP_V1_ERR_INVALID_ARG;
    http_scratch_t sc;
    if (!http_scratch_init(&sc, raw_len, max_headers, max_header_bytes, max_body_bytes)) {
        return SLIME_HTTP_V1_ERR_LIMIT;
    }
    uint16_t status = 0u;
    uint32_t flags = 0u;
    size_t consumed = 0u, hcount = 0u, body_len = 0u;
    int32_t rc = eof
        ? slime_http_v1_parse_response_eof(
            &sc.cfg, raw, (size_t)raw_len, &status, &flags, &consumed,
            sc.spans, sc.hdr_cap, &hcount, sc.body_buf, sc.body_cap, &body_len)
        : slime_http_v1_parse_response(
            &sc.cfg, raw, (size_t)raw_len, &status, &flags, &consumed,
            sc.spans, sc.hdr_cap, &hcount, sc.body_buf, sc.body_cap, &body_len);
    if (rc == SLIME_HTTP_V1_OK) {
        rc = http_store_req(
            raw, (size_t)raw_len, NULL, 0u, NULL, 0u,
            status, flags, consumed, sc.spans, hcount,
            sc.body_buf, body_len, out_h);
    }
    http_scratch_free(&sc);
    return rc;
}

int32_t slime_cap_http_parse_response(
    const uint8_t *raw,
    uint64_t raw_len,
    uint32_t max_headers,
    uint32_t max_header_bytes,
    uint32_t max_body_bytes,
    uint64_t *out_h) {
    return parse_response_impl(raw, raw_len, max_headers, max_header_bytes, max_body_bytes, out_h, 0);
}

int32_t slime_cap_http_parse_response_eof(
    const uint8_t *raw,
    uint64_t raw_len,
    uint32_t max_headers,
    uint32_t max_header_bytes,
    uint32_t max_body_bytes,
    uint64_t *out_h) {
    return parse_response_impl(raw, raw_len, max_headers, max_header_bytes, max_body_bytes, out_h, 1);
}

uint32_t slime_cap_http_httpreq_status(uint64_t h) {
    pthread_mutex_lock(&s_http_tab.mu);
    http_req_t *r = lookup_http_locked(h);
    uint32_t st = r ? (uint32_t)r->status : 0u;
    pthread_mutex_unlock(&s_http_tab.mu);
    return st;
}

void slime_cap_http_httpreq_method(uint64_t h, const uint8_t **out_ptr, uint64_t *out_len) {
    pthread_mutex_lock(&s_http_tab.mu);
    http_req_t *r = lookup_http_locked(h);
    if (out_ptr) *out_ptr = r ? r->method : NULL;
    if (out_len) *out_len = r ? (uint64_t)r->method_len : 0u;
    pthread_mutex_unlock(&s_http_tab.mu);
}

void slime_cap_http_httpreq_path(uint64_t h, const uint8_t **out_ptr, uint64_t *out_len) {
    pthread_mutex_lock(&s_http_tab.mu);
    http_req_t *r = lookup_http_locked(h);
    if (out_ptr) *out_ptr = r ? r->path : NULL;
    if (out_len) *out_len = r ? (uint64_t)r->path_len : 0u;
    pthread_mutex_unlock(&s_http_tab.mu);
}

uint32_t slime_cap_http_httpreq_header(
    uint64_t h, const uint8_t *name, uint64_t name_len, const uint8_t **out_ptr, uint64_t *out_len) {
    pthread_mutex_lock(&s_http_tab.mu);
    http_req_t *r = lookup_http_locked(h);
    if (r && name) {
        for (size_t i = 0; i < r->header_count; i++) {
            if (ascii_eq_ci(r->headers[i].name, r->headers[i].name_len, name, (size_t)name_len)) {
                if (out_ptr) *out_ptr = (const uint8_t *)r->headers[i].val;
                if (out_len) *out_len = (uint64_t)r->headers[i].val_len;
                pthread_mutex_unlock(&s_http_tab.mu);
                return 0u;
            }
        }
    }
    if (out_ptr) *out_ptr = NULL;
    if (out_len) *out_len = 0u;
    pthread_mutex_unlock(&s_http_tab.mu);
    return 1u;
}

void slime_cap_http_httpreq_body(uint64_t h, const uint8_t **out_ptr, uint64_t *out_len) {
    pthread_mutex_lock(&s_http_tab.mu);
    http_req_t *r = lookup_http_locked(h);
    if (out_ptr) *out_ptr = r ? r->body : NULL;
    if (out_len) *out_len = r ? (uint64_t)r->body_len : 0u;
    pthread_mutex_unlock(&s_http_tab.mu);
}

uint64_t slime_cap_http_httpreq_content_length(uint64_t h) {
    pthread_mutex_lock(&s_http_tab.mu);
    http_req_t *r = lookup_http_locked(h);
    uint64_t n = r ? (uint64_t)r->body_len : 0u;
    pthread_mutex_unlock(&s_http_tab.mu);
    return n;
}

uint8_t slime_cap_http_httpreq_keep_alive(uint64_t h) {
    pthread_mutex_lock(&s_http_tab.mu);
    http_req_t *r = lookup_http_locked(h);
    uint8_t v = (r && (r->flags & SLIME_HTTP_FLAG_KEEP_ALIVE)) ? 1u : 0u;
    pthread_mutex_unlock(&s_http_tab.mu);
    return v;
}

uint8_t slime_cap_http_httpreq_chunked(uint64_t h) {
    pthread_mutex_lock(&s_http_tab.mu);
    http_req_t *r = lookup_http_locked(h);
    uint8_t v = (r && (r->flags & SLIME_HTTP_FLAG_CHUNKED)) ? 1u : 0u;
    pthread_mutex_unlock(&s_http_tab.mu);
    return v;
}

uint64_t slime_cap_http_httpreq_consumed(uint64_t h) {
    pthread_mutex_lock(&s_http_tab.mu);
    http_req_t *r = lookup_http_locked(h);
    uint64_t n = r ? r->consumed : 0u;
    pthread_mutex_unlock(&s_http_tab.mu);
    return n;
}

uint64_t slime_cap_http_httpreq_body_offset(uint64_t h) {
    pthread_mutex_lock(&s_http_tab.mu);
    http_req_t *r = lookup_http_locked(h);
    uint64_t n = r ? r->body_offset : 0u;
    pthread_mutex_unlock(&s_http_tab.mu);
    return n;
}

int32_t slime_cap_http_httpreq_free(uint64_t h) {
    http_req_t *r = (http_req_t *)slime_htab_take(&s_http_tab, h);
    if (!r) return SLIME_HTTP_V1_ERR_STALE_HANDLE;
    free(r);
    return SLIME_HTTP_V1_OK;
}

static int parse_extra_headers(
    const uint8_t *buf, size_t len, slime_http_header_kv_t *out, size_t max_hdrs, size_t *out_count) {
    size_t count = 0u;
    size_t pos = 0u;
    while (pos < len) {
        size_t end = pos;
        while (end < len && buf[end] != '\r' && buf[end] != '\n') end++;
        if (end == pos || count >= max_hdrs) return -1;
        const uint8_t *line = buf + pos;
        size_t llen = end - pos;
        const uint8_t *colon = (const uint8_t *)memchr(line, ':', llen);
        if (!colon || colon == line) return -1;
        size_t klen = (size_t)(colon - line);
        const uint8_t *v = colon + 1u;
        size_t vlen = llen - klen - 1u;
        while (vlen > 0u && (*v == ' ' || *v == '\t')) { v++; vlen--; }
        while (vlen > 0u && (v[vlen - 1u] == ' ' || v[vlen - 1u] == '\t')) { vlen--; }
        out[count].name_ptr = line;
        out[count].name_len = klen;
        out[count].val_ptr = v;
        out[count].val_len = vlen;
        count++;
        if (end < len) {
            if (buf[end] != '\r' || end + 1u >= len || buf[end + 1u] != '\n') return -1;
            pos = end + 2u;
        } else {
            pos = end;
        }
    }
    *out_count = count;
    return 0;
}

int32_t slime_cap_http_encode_response(
    uint32_t status,
    const uint8_t *reason,
    uint64_t reason_len,
    const uint8_t *content_type,
    uint64_t ct_len,
    const uint8_t *extra_headers,
    uint64_t eh_len,
    const uint8_t *body,
    uint64_t body_len,
    uint8_t keep_alive,
    uint8_t **out_buf,
    uint64_t *out_len) {
    if (!out_buf || !out_len) return SLIME_HTTP_V1_ERR_INVALID_ARG;
    slime_http_header_kv_t kvs[64];
    size_t hcount = 0u;
    if (ct_len > 0u && content_type) {
        static const uint8_t ct_name[] = "Content-Type";
        kvs[hcount].name_ptr = ct_name;
        kvs[hcount].name_len = sizeof(ct_name) - 1u;
        kvs[hcount].val_ptr = content_type;
        kvs[hcount].val_len = (size_t)ct_len;
        hcount++;
    }
    if (eh_len > 0u && extra_headers) {
        size_t added = 0u;
        if (parse_extra_headers(extra_headers, (size_t)eh_len, kvs + hcount, 64u - hcount, &added) != 0) {
            return SLIME_HTTP_V1_ERR_INVALID_ARG;
        }
        hcount += added;
    }
    size_t cap = 256u;
    if (!add_sz(&cap, (size_t)reason_len) || !add_sz(&cap, (size_t)ct_len) ||
        !add_sz(&cap, (size_t)eh_len) || !add_sz(&cap, (size_t)body_len)) {
        return SLIME_HTTP_V1_ERR_LIMIT;
    }
    if (status < 100u || status > 599u) return SLIME_HTTP_V1_ERR_MALFORMED;
    uint32_t flags = keep_alive ? SLIME_HTTP_FLAG_KEEP_ALIVE : 0u;
    for (int attempt = 0; attempt < 4; attempt++) {
        uint8_t *buf = (uint8_t *)malloc(cap);
        if (!buf) return SLIME_HTTP_V1_ERR_LIMIT;
        size_t written = 0u;
        int32_t rc = slime_http_v1_encode_response(
            (uint16_t)status,
            reason,
            (size_t)reason_len,
            kvs,
            hcount,
            body,
            (size_t)body_len,
            flags,
            buf,
            cap,
            &written);
        if (rc == SLIME_HTTP_V1_OK) {
            *out_buf = buf;
            *out_len = (uint64_t)written;
            return SLIME_HTTP_V1_OK;
        }
        free(buf);
        if (rc != SLIME_HTTP_V1_ERR_BUFFER_SMALL || cap > SIZE_MAX / 2u) return rc;
        cap *= 2u;
    }
    return SLIME_HTTP_V1_ERR_BUFFER_SMALL;
}

void slime_cap_http_free_buf(uint8_t *buf) {
    free(buf);
}
