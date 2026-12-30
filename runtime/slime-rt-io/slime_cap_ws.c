#if defined(_WIN32) && defined(_MSC_VER)
#include "slime_win32.h"
#endif
/*
 * Generic C11 RFC 6455 WebSocket capability bridge wrapping `slime_ws_v1_*`
 * (`libslime_net_ffi.a`). Uses generational handle IDs for decoded frames and
 * delegates session lifecycle handles directly to `slime_ws_v1_session_*`.
 */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include "slime_http_v1.h"

#include <pthread.h>
#include <stdlib.h>
#include <string.h>

typedef struct {
    uint8_t fin;
    uint8_t opcode;
    uint16_t close_code;
    uint64_t consumed;
    uint8_t *payload;
    size_t payload_len;
} ws_frame_t;

typedef struct {
    int used;
    int exhausted;
    uint32_t gen;
    ws_frame_t *frame;
} ws_frame_slot_t;

static pthread_mutex_t s_ws_mu = PTHREAD_MUTEX_INITIALIZER;
static ws_frame_slot_t *s_ws_slots = NULL;
static size_t s_ws_cap = 0;

static uint64_t pack_ws_h(size_t idx, uint32_t gen) {
    return ((uint64_t)gen << 32) | (uint64_t)(idx + 1u);
}

static ws_frame_slot_t *lookup_ws_locked(uint64_t h) {
    uint32_t slot = (uint32_t)(h & 0xffffffffu);
    uint32_t gen = (uint32_t)(h >> 32);
    if (!s_ws_slots || slot == 0u || gen == 0u || slot > s_ws_cap) return NULL;
    ws_frame_slot_t *s = &s_ws_slots[slot - 1u];
    if (!s->used || s->exhausted || s->gen != gen || !s->frame) return NULL;
    return s;
}

static int alloc_ws_slot(ws_frame_t *f, uint64_t *out_h) {
    pthread_mutex_lock(&s_ws_mu);
    for (size_t i = 0; i < s_ws_cap; i++) {
        if (!s_ws_slots[i].used && !s_ws_slots[i].exhausted) {
            if (s_ws_slots[i].gen == 0u) s_ws_slots[i].gen = 1u;
            s_ws_slots[i].used = 1;
            s_ws_slots[i].frame = f;
            *out_h = pack_ws_h(i, s_ws_slots[i].gen);
            pthread_mutex_unlock(&s_ws_mu);
            return 1;
        }
    }
    size_t ncap = s_ws_cap ? (s_ws_cap * 2u) : 64u;
    ws_frame_slot_t *ns = (ws_frame_slot_t *)realloc(s_ws_slots, ncap * sizeof(ws_frame_slot_t));
    if (!ns) {
        pthread_mutex_unlock(&s_ws_mu);
        return 0;
    }
    memset(ns + s_ws_cap, 0, (ncap - s_ws_cap) * sizeof(ws_frame_slot_t));
    s_ws_slots = ns;
    size_t idx = s_ws_cap;
    s_ws_cap = ncap;
    s_ws_slots[idx].gen = 1u;
    s_ws_slots[idx].used = 1;
    s_ws_slots[idx].frame = f;
    *out_h = pack_ws_h(idx, 1u);
    pthread_mutex_unlock(&s_ws_mu);
    return 1;
}

int32_t slime_cap_ws_accept_key(
    const uint8_t *key, uint64_t key_len, uint8_t **out_buf, uint64_t *out_len) {
    if (!out_buf || !out_len) return SLIME_HTTP_V1_ERR_INVALID_ARG;
    uint8_t *buf = (uint8_t *)malloc(64u);
    if (!buf) return SLIME_HTTP_V1_ERR_LIMIT;
    size_t written = 0u;
    int32_t rc = slime_ws_v1_accept_key(key, (size_t)key_len, buf, 64u, &written);
    if (rc != SLIME_HTTP_V1_OK) {
        free(buf);
        return rc;
    }
    *out_buf = buf;
    *out_len = (uint64_t)written;
    return SLIME_HTTP_V1_OK;
}

int32_t slime_cap_ws_server_upgrade(
    const uint8_t *req, uint64_t req_len, uint32_t max_hdr, uint8_t **out_buf, uint64_t *out_len) {
    if (!out_buf || !out_len) return SLIME_HTTP_V1_ERR_INVALID_ARG;
    size_t cap = 512u;
    size_t mh = max_hdr ? (size_t)max_hdr : 16384u;
    uint8_t *buf = (uint8_t *)malloc(cap);
    if (!buf) return SLIME_HTTP_V1_ERR_LIMIT;
    size_t written = 0u, consumed = 0u;
    int32_t rc = slime_ws_v1_server_upgrade(req, (size_t)req_len, mh, buf, cap, &written, &consumed);
    if (rc != SLIME_HTTP_V1_OK) {
        free(buf);
        return rc;
    }
    *out_buf = buf;
    *out_len = (uint64_t)written;
    return SLIME_HTTP_V1_OK;
}

int32_t slime_cap_ws_verify_client_upgrade(
    const uint8_t *resp,
    uint64_t resp_len,
    const uint8_t *key,
    uint64_t key_len,
    uint32_t max_hdr,
    uint64_t *out_consumed) {
    size_t consumed = 0u;
    size_t mh = max_hdr ? (size_t)max_hdr : 16384u;
    int32_t rc = slime_ws_v1_verify_client_upgrade(
        resp, (size_t)resp_len, key, (size_t)key_len, mh, &consumed);
    if (rc == SLIME_HTTP_V1_OK && out_consumed) *out_consumed = (uint64_t)consumed;
    return rc;
}

int32_t slime_cap_ws_encode_frame(
    uint8_t fin,
    uint32_t opcode,
    const uint8_t *payload,
    uint64_t payload_len,
    uint8_t has_mask,
    uint32_t mask_key,
    uint8_t **out_buf,
    uint64_t *out_len) {
    if (!out_buf || !out_len) return SLIME_HTTP_V1_ERR_INVALID_ARG;
    if (payload_len > SIZE_MAX - 32u) return SLIME_HTTP_V1_ERR_LIMIT;
    size_t cap = (size_t)payload_len + 32u;
    uint8_t *buf = (uint8_t *)malloc(cap);
    if (!buf) return SLIME_HTTP_V1_ERR_LIMIT;
    uint8_t mk[4];
    mk[0] = (uint8_t)((mask_key >> 24) & 0xffu);
    mk[1] = (uint8_t)((mask_key >> 16) & 0xffu);
    mk[2] = (uint8_t)((mask_key >> 8) & 0xffu);
    mk[3] = (uint8_t)(mask_key & 0xffu);
    size_t written = 0u;
    int32_t rc = slime_ws_v1_encode_frame(
        fin ? 1u : 0u,
        (uint8_t)(opcode & 0xffu),
        payload,
        (size_t)payload_len,
        has_mask ? 1u : 0u,
        has_mask ? mk : NULL,
        buf,
        cap,
        &written);
    if (rc != SLIME_HTTP_V1_OK) {
        free(buf);
        return rc;
    }
    *out_buf = buf;
    *out_len = (uint64_t)written;
    return SLIME_HTTP_V1_OK;
}

int32_t slime_cap_ws_decode_frame(
    const uint8_t *in_buf,
    uint64_t in_len,
    uint8_t is_server,
    uint32_t max_msg_bytes,
    uint64_t *out_h) {
    if (!out_h || (in_len > 0 && !in_buf)) return SLIME_HTTP_V1_ERR_INVALID_ARG;
    size_t max_msg = max_msg_bytes ? (size_t)max_msg_bytes : (1024u * 1024u);
    size_t alloc_cap = (max_msg < (size_t)in_len) ? max_msg : (size_t)in_len;
    uint8_t *pbuf = (uint8_t *)malloc(alloc_cap ? alloc_cap : 1u);
    if (!pbuf) return SLIME_HTTP_V1_ERR_LIMIT;
    slime_ws_frame_meta_v1_t meta;
    memset(&meta, 0, sizeof(meta));
    int32_t rc = slime_ws_v1_decode_frame(
        in_buf, (size_t)in_len, is_server ? 1u : 0u, max_msg, &meta, pbuf, alloc_cap);
    if (rc != SLIME_HTTP_V1_OK) {
        free(pbuf);
        return rc;
    }
    ws_frame_t *f = (ws_frame_t *)calloc(1, sizeof(*f));
    if (!f) {
        free(pbuf);
        return SLIME_HTTP_V1_ERR_LIMIT;
    }
    f->fin = meta.fin;
    f->opcode = meta.opcode;
    f->close_code = meta.close_code;
    f->consumed = (uint64_t)meta.consumed;
    f->payload_len = meta.payload_len;
    if (meta.payload_len > 0u) {
        uint8_t *shrunk = (uint8_t *)realloc(pbuf, meta.payload_len);
        f->payload = shrunk ? shrunk : pbuf;
    } else {
        free(pbuf);
        f->payload = NULL;
    }
    if (!alloc_ws_slot(f, out_h)) {
        free(f->payload);
        free(f);
        return SLIME_HTTP_V1_ERR_LIMIT;
    }
    return SLIME_HTTP_V1_OK;
}

uint8_t slime_cap_ws_wsframe_fin(uint64_t h) {
    pthread_mutex_lock(&s_ws_mu);
    ws_frame_slot_t *s = lookup_ws_locked(h);
    uint8_t v = s ? (s->frame->fin ? 1u : 0u) : 0u;
    pthread_mutex_unlock(&s_ws_mu);
    return v;
}

uint32_t slime_cap_ws_wsframe_opcode(uint64_t h) {
    pthread_mutex_lock(&s_ws_mu);
    ws_frame_slot_t *s = lookup_ws_locked(h);
    uint32_t v = s ? (uint32_t)s->frame->opcode : 0u;
    pthread_mutex_unlock(&s_ws_mu);
    return v;
}

uint32_t slime_cap_ws_wsframe_close_code(uint64_t h) {
    pthread_mutex_lock(&s_ws_mu);
    ws_frame_slot_t *s = lookup_ws_locked(h);
    uint32_t v = s ? (uint32_t)s->frame->close_code : 0u;
    pthread_mutex_unlock(&s_ws_mu);
    return v;
}

uint64_t slime_cap_ws_wsframe_consumed(uint64_t h) {
    pthread_mutex_lock(&s_ws_mu);
    ws_frame_slot_t *s = lookup_ws_locked(h);
    uint64_t v = s ? s->frame->consumed : 0u;
    pthread_mutex_unlock(&s_ws_mu);
    return v;
}

void slime_cap_ws_wsframe_payload(uint64_t h, const uint8_t **out_ptr, uint64_t *out_len) {
    pthread_mutex_lock(&s_ws_mu);
    ws_frame_slot_t *s = lookup_ws_locked(h);
    if (out_ptr) *out_ptr = s ? s->frame->payload : NULL;
    if (out_len) *out_len = s ? (uint64_t)s->frame->payload_len : 0u;
    pthread_mutex_unlock(&s_ws_mu);
}

int32_t slime_cap_ws_wsframe_free(uint64_t h) {
    pthread_mutex_lock(&s_ws_mu);
    ws_frame_slot_t *s = lookup_ws_locked(h);
    if (!s) {
        pthread_mutex_unlock(&s_ws_mu);
        return SLIME_HTTP_V1_ERR_STALE_HANDLE;
    }
    ws_frame_t *f = s->frame;
    s->frame = NULL;
    s->used = 0;
    if (s->gen == UINT32_MAX) s->exhausted = 1;
    else s->gen++;
    pthread_mutex_unlock(&s_ws_mu);
    free(f->payload);
    free(f);
    return SLIME_HTTP_V1_OK;
}

int32_t slime_cap_ws_session_open(uint32_t max_msg, uint32_t max_queued, uint64_t *out_h) {
    return slime_ws_v1_session_open(
        max_msg ? (size_t)max_msg : (1024u * 1024u),
        max_queued ? (size_t)max_queued : (4u * 1024u * 1024u),
        out_h);
}

int32_t slime_cap_ws_wssession_close_frame(
    uint64_t h, uint32_t code, uint8_t **out_buf, uint64_t *out_len) {
    if (!out_buf || !out_len) return SLIME_HTTP_V1_ERR_INVALID_ARG;
    uint8_t *buf = (uint8_t *)malloc(128u);
    if (!buf) return SLIME_HTTP_V1_ERR_LIMIT;
    size_t written = 0u;
    int32_t rc = slime_ws_v1_session_close_frame(h, (uint16_t)code, buf, 128u, &written);
    if (rc != SLIME_HTTP_V1_OK) {
        free(buf);
        return rc;
    }
    *out_buf = buf;
    *out_len = (uint64_t)written;
    return SLIME_HTTP_V1_OK;
}

int32_t slime_cap_ws_wssession_close(uint64_t h) {
    return slime_ws_v1_session_destroy(h);
}

void slime_cap_ws_free_buf(uint8_t *buf) {
    free(buf);
}
