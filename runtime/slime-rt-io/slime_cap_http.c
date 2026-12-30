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

#include <ctype.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdlib.h>
#include <string.h>

typedef struct {
    char *name;
    size_t name_len;
    char *val;
    size_t val_len;
} http_hdr_t;

typedef struct {
    uint8_t *arena;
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

typedef struct {
    int used;
    int exhausted;
    uint32_t gen;
    http_req_t *req;
} http_slot_t;

static pthread_mutex_t s_http_mu = PTHREAD_MUTEX_INITIALIZER;
static http_slot_t *s_http_slots = NULL;
static size_t s_http_cap = 0;

static uint64_t pack_h(size_t idx, uint32_t gen) {
    return ((uint64_t)gen << 32) | (uint64_t)(idx + 1u);
}

static http_slot_t *lookup_http_locked(uint64_t h) {
    uint32_t slot = (uint32_t)(h & 0xffffffffu);
    uint32_t gen = (uint32_t)(h >> 32);
    if (!s_http_slots || slot == 0u || gen == 0u || slot > s_http_cap) return NULL;
    http_slot_t *s = &s_http_slots[slot - 1u];
    if (!s->used || s->exhausted || s->gen != gen || !s->req) return NULL;
    return s;
}

static void free_req(http_req_t *r) {
    if (!r) return;
    if (r->arena) {
        free(r->arena);
        return;
    }
    free(r->method);
    free(r->path);
    free(r->body);
    if (r->headers) {
        for (size_t i = 0; i < r->header_count; i++) {
            free(r->headers[i].name);
            free(r->headers[i].val);
        }
        free(r->headers);
    }
    free(r);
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

static int alloc_http_slot(http_req_t *req, uint64_t *out_h) {
    pthread_mutex_lock(&s_http_mu);
    for (size_t i = 0; i < s_http_cap; i++) {
        if (!s_http_slots[i].used && !s_http_slots[i].exhausted) {
            if (s_http_slots[i].gen == 0u) s_http_slots[i].gen = 1u;
            s_http_slots[i].used = 1;
            s_http_slots[i].req = req;
            *out_h = pack_h(i, s_http_slots[i].gen);
            pthread_mutex_unlock(&s_http_mu);
            return 1;
        }
    }
    size_t ncap = s_http_cap ? (s_http_cap * 2u) : 64u;
    http_slot_t *ns = (http_slot_t *)realloc(s_http_slots, ncap * sizeof(http_slot_t));
    if (!ns) {
        pthread_mutex_unlock(&s_http_mu);
        return 0;
    }
    memset(ns + s_http_cap, 0, (ncap - s_http_cap) * sizeof(http_slot_t));
    s_http_slots = ns;
    size_t idx = s_http_cap;
    s_http_cap = ncap;
    s_http_slots[idx].gen = 1u;
    s_http_slots[idx].used = 1;
    s_http_slots[idx].req = req;
    *out_h = pack_h(idx, 1u);
    pthread_mutex_unlock(&s_http_mu);
    return 1;
}

int32_t slime_cap_http_parse_request(
    const uint8_t *raw,
    uint64_t raw_len,
    uint32_t max_headers,
    uint32_t max_header_bytes,
    uint32_t max_body_bytes,
    uint64_t *out_h) {
    if (!out_h || (raw_len > 0 && !raw) || raw_len > (uint64_t)SIZE_MAX) return SLIME_HTTP_V1_ERR_INVALID_ARG;
    slime_http_config_v1_t cfg = slime_http_v1_config_default();
    if (max_headers > 0u) cfg.max_headers = (size_t)max_headers;
    if (max_header_bytes > 0u) cfg.max_header_bytes = (size_t)max_header_bytes;
    if (max_body_bytes > 0u) cfg.max_body_bytes = (size_t)max_body_bytes;

    size_t hdr_cap = (size_t)(raw_len / 4u + 1u);
    if (cfg.max_headers < hdr_cap) hdr_cap = cfg.max_headers;
    size_t body_cap = (size_t)raw_len;
    if (cfg.max_body_bytes < body_cap) body_cap = cfg.max_body_bytes;
    slime_http_header_span_v1_t local_spans[64];
    slime_http_header_span_v1_t *spans = hdr_cap <= 64u
        ? local_spans
        : (slime_http_header_span_v1_t *)calloc(hdr_cap ? hdr_cap : 1u, sizeof(*spans));
    uint8_t local_body[4096];
    uint8_t *body_buf = body_cap <= sizeof(local_body)
        ? local_body
        : (uint8_t *)malloc(body_cap ? body_cap : 1u);
    if (!spans || !body_buf) {
        if (spans != local_spans) free(spans);
        if (body_buf != local_body) free(body_buf);
        return SLIME_HTTP_V1_ERR_LIMIT;
    }
    slime_http_req_meta_v1_t meta;
    memset(&meta, 0, sizeof(meta));
    int32_t rc = slime_http_v1_parse_request(
        &cfg, raw, (size_t)raw_len, 0u, &meta, spans, hdr_cap, body_buf, body_cap);
    if (rc != SLIME_HTTP_V1_OK) {
        if (spans != local_spans) free(spans);
        if (body_buf != local_body) free(body_buf);
        return rc;
    }
    /* Pack http_req_t, headers[], and all copied byte spans into one allocation. */
    size_t hdr_bytes = 0u;
    size_t str_bytes = meta.method.len + meta.target.len + meta.body_len;
    if (meta.header_count > SIZE_MAX / sizeof(http_hdr_t)) {
        if (spans != local_spans) free(spans);
        if (body_buf != local_body) free(body_buf);
        return SLIME_HTTP_V1_ERR_LIMIT;
    }
    hdr_bytes = meta.header_count * sizeof(http_hdr_t);
    for (size_t i = 0; i < meta.header_count; i++) {
        if (spans[i].name.len > SIZE_MAX - str_bytes) {
            if (spans != local_spans) free(spans);
            if (body_buf != local_body) free(body_buf);
            return SLIME_HTTP_V1_ERR_LIMIT;
        }
        str_bytes += spans[i].name.len;
        if (spans[i].value.len > SIZE_MAX - str_bytes) {
            if (spans != local_spans) free(spans);
            if (body_buf != local_body) free(body_buf);
            return SLIME_HTTP_V1_ERR_LIMIT;
        }
        str_bytes += spans[i].value.len;
    }
    size_t base_sz = (sizeof(http_req_t) + 7u) & ~(size_t)7u;
    if (hdr_bytes > SIZE_MAX - base_sz || str_bytes > SIZE_MAX - (base_sz + hdr_bytes)) {
        if (spans != local_spans) free(spans);
        if (body_buf != local_body) free(body_buf);
        return SLIME_HTTP_V1_ERR_LIMIT;
    }
    uint8_t *arena = (uint8_t *)malloc(base_sz + hdr_bytes + str_bytes);
    if (!arena) {
        if (spans != local_spans) free(spans);
        if (body_buf != local_body) free(body_buf);
        return SLIME_HTTP_V1_ERR_LIMIT;
    }
    http_req_t *req = (http_req_t *)arena;
    memset(req, 0, sizeof(*req));
    req->arena = arena;
    req->headers = meta.header_count > 0u ? (http_hdr_t *)(arena + base_sz) : NULL;
    req->header_count = meta.header_count;
    uint8_t *cursor = arena + base_sz + hdr_bytes;
    uint64_t copy_ops = 0u, copy_bytes = 0u;
    req->method = arena_copy(&cursor, raw + meta.method.offset, meta.method.len, &copy_ops, &copy_bytes);
    req->method_len = meta.method.len;
    req->path = arena_copy(&cursor, raw + meta.target.offset, meta.target.len, &copy_ops, &copy_bytes);
    req->path_len = meta.target.len;
    req->body = meta.body_len > 0u ? arena_copy(&cursor, body_buf, meta.body_len, &copy_ops, &copy_bytes) : NULL;
    req->body_len = meta.body_len;
    if (body_buf != local_body) free(body_buf);
    req->consumed = (uint64_t)meta.consumed;
    req->body_offset = (uint64_t)find_header_end(raw, (size_t)raw_len);
    req->flags = meta.flags;
    for (size_t i = 0; i < meta.header_count; i++) {
        req->headers[i].name = (char *)arena_copy(&cursor, raw + spans[i].name.offset, spans[i].name.len, &copy_ops, &copy_bytes);
        req->headers[i].name_len = spans[i].name.len;
        req->headers[i].val = (char *)arena_copy(&cursor, raw + spans[i].value.offset, spans[i].value.len, &copy_ops, &copy_bytes);
        req->headers[i].val_len = spans[i].value.len;
    }
    if (spans != local_spans) free(spans);
    flush_http_copies(copy_ops, copy_bytes);
    if (!alloc_http_slot(req, out_h)) {
        free_req(req);
        return SLIME_HTTP_V1_ERR_LIMIT;
    }
    return SLIME_HTTP_V1_OK;
}

static uint8_t *dup_bytes(const uint8_t *src, size_t len, uint64_t *copy_ops, uint64_t *copy_bytes) {
    uint8_t *out = (uint8_t *)malloc(len ? len : 1u);
    if (!out) return NULL;
    if (len > 0) {
        memcpy(out, src, len);
#ifdef SLIME_RECORD_HEAP
        (*copy_ops)++;
        *copy_bytes += (uint64_t)len;
#else
        (void)copy_ops;
        (void)copy_bytes;
#endif
    }
    return out;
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
    slime_http_config_v1_t cfg = slime_http_v1_config_default();
    if (max_headers > 0u) cfg.max_headers = (size_t)max_headers;
    if (max_header_bytes > 0u) cfg.max_header_bytes = (size_t)max_header_bytes;
    if (max_body_bytes > 0u) cfg.max_body_bytes = (size_t)max_body_bytes;

    size_t hdr_cap = (size_t)(raw_len / 4u + 1u);
    if (cfg.max_headers < hdr_cap) hdr_cap = cfg.max_headers;
    size_t body_cap = (size_t)raw_len;
    if (cfg.max_body_bytes < body_cap) body_cap = cfg.max_body_bytes;
    slime_http_header_span_v1_t local_spans[64];
    slime_http_header_span_v1_t *spans = hdr_cap <= 64u
        ? local_spans
        : (slime_http_header_span_v1_t *)calloc(hdr_cap ? hdr_cap : 1u, sizeof(*spans));
    uint8_t *body_buf = (uint8_t *)malloc(body_cap ? body_cap : 1u);
    if (!spans || !body_buf) {
        if (spans != local_spans) free(spans);
        free(body_buf);
        return SLIME_HTTP_V1_ERR_LIMIT;
    }
    uint16_t status = 0u;
    uint32_t flags = 0u;
    size_t consumed = 0u;
    size_t hcount = 0u;
    size_t body_len = 0u;
    int32_t rc = eof
        ? slime_http_v1_parse_response_eof(
            &cfg, raw, (size_t)raw_len, &status, &flags, &consumed,
            spans, hdr_cap, &hcount, body_buf, body_cap, &body_len)
        : slime_http_v1_parse_response(
            &cfg, raw, (size_t)raw_len, &status, &flags, &consumed,
            spans, hdr_cap, &hcount, body_buf, body_cap, &body_len);
    if (rc != SLIME_HTTP_V1_OK) {
        if (spans != local_spans) free(spans);
        free(body_buf);
        return rc;
    }
    http_req_t *req = (http_req_t *)calloc(1, sizeof(*req));
    if (!req) {
        if (spans != local_spans) free(spans);
        free(body_buf);
        return SLIME_HTTP_V1_ERR_LIMIT;
    }
    uint64_t copy_ops = 0u, copy_bytes = 0u;
    req->method = dup_bytes((const uint8_t *)"", 0u, &copy_ops, &copy_bytes);
    req->path = dup_bytes((const uint8_t *)"", 0u, &copy_ops, &copy_bytes);
    req->status = status;
    req->flags = flags;
    req->consumed = (uint64_t)consumed;
    req->body_offset = (uint64_t)find_header_end(raw, (size_t)raw_len);
    if (body_len > 0u) {
        if (body_cap > body_len + 256u) {
            uint8_t *shrunk = (uint8_t *)realloc(body_buf, body_len);
            if (shrunk) body_buf = shrunk;
        }
        req->body = body_buf;
        body_buf = NULL;
    } else {
        free(body_buf);
    }
    req->body_len = body_len;
    if (hcount > 0u) {
        req->headers = (http_hdr_t *)calloc(hcount, sizeof(http_hdr_t));
        req->header_count = hcount;
        if (!req->headers) {
            if (spans != local_spans) free(spans);
            free_req(req);
            return SLIME_HTTP_V1_ERR_LIMIT;
        }
        for (size_t i = 0; i < hcount; i++) {
            req->headers[i].name = (char *)dup_bytes(raw + spans[i].name.offset, spans[i].name.len, &copy_ops, &copy_bytes);
            req->headers[i].name_len = spans[i].name.len;
            req->headers[i].val = (char *)dup_bytes(raw + spans[i].value.offset, spans[i].value.len, &copy_ops, &copy_bytes);
            req->headers[i].val_len = spans[i].value.len;
            if (!req->headers[i].name || !req->headers[i].val) {
                if (spans != local_spans) free(spans);
                free_req(req);
                return SLIME_HTTP_V1_ERR_LIMIT;
            }
        }
    }
    if (spans != local_spans) free(spans);
    if (!req->method || !req->path || !alloc_http_slot(req, out_h)) {
        free_req(req);
        return SLIME_HTTP_V1_ERR_LIMIT;
    }
    return SLIME_HTTP_V1_OK;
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
    pthread_mutex_lock(&s_http_mu);
    http_slot_t *s = lookup_http_locked(h);
    uint32_t st = s ? (uint32_t)s->req->status : 0u;
    pthread_mutex_unlock(&s_http_mu);
    return st;
}

void slime_cap_http_httpreq_method(uint64_t h, const uint8_t **out_ptr, uint64_t *out_len) {
    pthread_mutex_lock(&s_http_mu);
    http_slot_t *s = lookup_http_locked(h);
    if (out_ptr) *out_ptr = s ? s->req->method : NULL;
    if (out_len) *out_len = s ? (uint64_t)s->req->method_len : 0u;
    pthread_mutex_unlock(&s_http_mu);
}

void slime_cap_http_httpreq_path(uint64_t h, const uint8_t **out_ptr, uint64_t *out_len) {
    pthread_mutex_lock(&s_http_mu);
    http_slot_t *s = lookup_http_locked(h);
    if (out_ptr) *out_ptr = s ? s->req->path : NULL;
    if (out_len) *out_len = s ? (uint64_t)s->req->path_len : 0u;
    pthread_mutex_unlock(&s_http_mu);
}

uint32_t slime_cap_http_httpreq_header(
    uint64_t h, const uint8_t *name, uint64_t name_len, const uint8_t **out_ptr, uint64_t *out_len) {
    pthread_mutex_lock(&s_http_mu);
    http_slot_t *s = lookup_http_locked(h);
    if (s && name) {
        for (size_t i = 0; i < s->req->header_count; i++) {
            if (ascii_eq_ci(s->req->headers[i].name, s->req->headers[i].name_len, name, (size_t)name_len)) {
                if (out_ptr) *out_ptr = (const uint8_t *)s->req->headers[i].val;
                if (out_len) *out_len = (uint64_t)s->req->headers[i].val_len;
                pthread_mutex_unlock(&s_http_mu);
                return 0u;
            }
        }
    }
    if (out_ptr) *out_ptr = NULL;
    if (out_len) *out_len = 0u;
    pthread_mutex_unlock(&s_http_mu);
    return 1u;
}

void slime_cap_http_httpreq_body(uint64_t h, const uint8_t **out_ptr, uint64_t *out_len) {
    pthread_mutex_lock(&s_http_mu);
    http_slot_t *s = lookup_http_locked(h);
    if (out_ptr) *out_ptr = s ? s->req->body : NULL;
    if (out_len) *out_len = s ? (uint64_t)s->req->body_len : 0u;
    pthread_mutex_unlock(&s_http_mu);
}

uint64_t slime_cap_http_httpreq_content_length(uint64_t h) {
    pthread_mutex_lock(&s_http_mu);
    http_slot_t *s = lookup_http_locked(h);
    uint64_t n = s ? (uint64_t)s->req->body_len : 0u;
    pthread_mutex_unlock(&s_http_mu);
    return n;
}

uint8_t slime_cap_http_httpreq_keep_alive(uint64_t h) {
    pthread_mutex_lock(&s_http_mu);
    http_slot_t *s = lookup_http_locked(h);
    uint8_t v = (s && (s->req->flags & SLIME_HTTP_FLAG_KEEP_ALIVE)) ? 1u : 0u;
    pthread_mutex_unlock(&s_http_mu);
    return v;
}

uint8_t slime_cap_http_httpreq_chunked(uint64_t h) {
    pthread_mutex_lock(&s_http_mu);
    http_slot_t *s = lookup_http_locked(h);
    uint8_t v = (s && (s->req->flags & SLIME_HTTP_FLAG_CHUNKED)) ? 1u : 0u;
    pthread_mutex_unlock(&s_http_mu);
    return v;
}

uint64_t slime_cap_http_httpreq_consumed(uint64_t h) {
    pthread_mutex_lock(&s_http_mu);
    http_slot_t *s = lookup_http_locked(h);
    uint64_t n = s ? s->req->consumed : 0u;
    pthread_mutex_unlock(&s_http_mu);
    return n;
}

uint64_t slime_cap_http_httpreq_body_offset(uint64_t h) {
    pthread_mutex_lock(&s_http_mu);
    http_slot_t *s = lookup_http_locked(h);
    uint64_t n = s ? s->req->body_offset : 0u;
    pthread_mutex_unlock(&s_http_mu);
    return n;
}

int32_t slime_cap_http_httpreq_free(uint64_t h) {
    pthread_mutex_lock(&s_http_mu);
    http_slot_t *s = lookup_http_locked(h);
    if (!s) {
        pthread_mutex_unlock(&s_http_mu);
        return SLIME_HTTP_V1_ERR_STALE_HANDLE;
    }
    http_req_t *r = s->req;
    s->req = NULL;
    s->used = 0;
    if (s->gen == UINT32_MAX) s->exhausted = 1;
    else s->gen++;
    pthread_mutex_unlock(&s_http_mu);
    free_req(r);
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
    if (reason_len > SIZE_MAX - cap) return SLIME_HTTP_V1_ERR_LIMIT;
    cap += (size_t)reason_len;
    if (ct_len > SIZE_MAX - cap) return SLIME_HTTP_V1_ERR_LIMIT;
    cap += (size_t)ct_len;
    if (eh_len > SIZE_MAX - cap) return SLIME_HTTP_V1_ERR_LIMIT;
    cap += (size_t)eh_len;
    if (body_len > SIZE_MAX - cap) return SLIME_HTTP_V1_ERR_LIMIT;
    cap += (size_t)body_len;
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
