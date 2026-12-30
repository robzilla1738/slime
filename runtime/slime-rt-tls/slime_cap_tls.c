#if defined(_WIN32) && defined(_MSC_VER)
#include "slime_win32.h"
#endif
/*
 * Generic C11 TLS capability bridge wrapping `slime_tls_*` (OpenSSL).
 * Uses generational logical handle IDs for TlsServerCtx, TlsClientCtx, and TlsStream.
 * Extracts raw socket FDs C-internally only (`slime_cap_net_internal_stream_fd`);
 * consumes the underlying `TcpStream` handle on accept/connect and closes it on
 * handshake failure or `TlsStream.close()`.
 * Linked ONLY when a program uses `Tls`.
 */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include "slime_tls.h"

#include <fcntl.h>
#include <pthread.h>
#include <stdlib.h>
#include <string.h>

extern int slime_cap_net_internal_stream_fd(uint64_t h);
extern uint32_t slime_cap_net_tcpstream_close(uint64_t h);

typedef struct {
    int used;
    int exhausted;
    uint32_t gen;
    void *ptr;
    uint64_t net_stream;
    char alpn[128];
} tls_slot_t;

typedef struct {
    pthread_mutex_t mu;
    tls_slot_t *slots;
    size_t cap;
} tls_table_t;

static tls_table_t s_srv = { PTHREAD_MUTEX_INITIALIZER, NULL, 0 };
static tls_table_t s_cli = { PTHREAD_MUTEX_INITIALIZER, NULL, 0 };
static tls_table_t s_stm = { PTHREAD_MUTEX_INITIALIZER, NULL, 0 };

static uint64_t pack_tls_h(size_t idx, uint32_t gen) {
    return ((uint64_t)gen << 32) | (uint64_t)(idx + 1u);
}

static tls_slot_t *lookup_locked(tls_table_t *t, uint64_t h) {
    uint32_t slot = (uint32_t)(h & 0xffffffffu);
    uint32_t gen = (uint32_t)(h >> 32);
    if (!t->slots || slot == 0u || gen == 0u || slot > t->cap) return NULL;
    tls_slot_t *s = &t->slots[slot - 1u];
    if (!s->used || s->exhausted || s->gen != gen || !s->ptr) return NULL;
    return s;
}

static int alloc_slot(tls_table_t *t, void *ptr, uint64_t net_stream, const char *alpn, uint64_t *out_h) {
    pthread_mutex_lock(&t->mu);
    for (size_t i = 0; i < t->cap; i++) {
        if (!t->slots[i].used && !t->slots[i].exhausted) {
            if (t->slots[i].gen == 0u) t->slots[i].gen = 1u;
            t->slots[i].used = 1;
            t->slots[i].ptr = ptr;
            t->slots[i].net_stream = net_stream;
            t->slots[i].alpn[0] = '\0';
            if (alpn) strncpy(t->slots[i].alpn, alpn, sizeof(t->slots[i].alpn) - 1u);
            *out_h = pack_tls_h(i, t->slots[i].gen);
            pthread_mutex_unlock(&t->mu);
            return 1;
        }
    }
    size_t ncap = t->cap ? (t->cap * 2u) : 32u;
    tls_slot_t *ns = (tls_slot_t *)realloc(t->slots, ncap * sizeof(tls_slot_t));
    if (!ns) {
        pthread_mutex_unlock(&t->mu);
        return 0;
    }
    memset(ns + t->cap, 0, (ncap - t->cap) * sizeof(tls_slot_t));
    t->slots = ns;
    size_t idx = t->cap;
    t->cap = ncap;
    t->slots[idx].gen = 1u;
    t->slots[idx].used = 1;
    t->slots[idx].ptr = ptr;
    t->slots[idx].net_stream = net_stream;
    t->slots[idx].alpn[0] = '\0';
    if (alpn) strncpy(t->slots[idx].alpn, alpn, sizeof(t->slots[idx].alpn) - 1u);
    *out_h = pack_tls_h(idx, 1u);
    pthread_mutex_unlock(&t->mu);
    return 1;
}

static char *dup_cstr(const uint8_t *p, uint64_t len) {
    if (len > 0u && !p) return NULL;
    char *s = (char *)malloc((size_t)len + 1u);
    if (!s) return NULL;
    if (len > 0u) memcpy(s, p, (size_t)len);
    s[len] = '\0';
    return s;
}

#ifdef SLIME_HAS_TASKS
extern int slime_task_wait_fd(int fd, short events, uint64_t deadline_ns, short *out_revents);
static pthread_once_t s_tls_hook_once = PTHREAD_ONCE_INIT;
static void init_tls_hook(void) {
    slime_tls_set_wait_hook(slime_task_wait_fd);
}
#else
static void clear_nonblock(int fd) {
#if defined(_WIN32)
    (void)fcntl(fd, F_SETFL, 0);
#else
    int flags = fcntl(fd, F_GETFL, 0);
    if (flags >= 0 && (flags & O_NONBLOCK)) {
        (void)fcntl(fd, F_SETFL, flags & ~O_NONBLOCK);
    }
#endif
}
#endif

int32_t slime_cap_tls_server_ctx(
    const uint8_t *cert, uint64_t cert_len,
    const uint8_t *key, uint64_t key_len,
    uint32_t min_version,
    const uint8_t *alpn_csv, uint64_t alpn_len,
    uint64_t *out_h) {
    if (!out_h) return SLIME_TLS_ERR_INVAL;
    char *cp = dup_cstr(cert, cert_len);
    char *kp = dup_cstr(key, key_len);
    char *ap = (alpn_len > 0u) ? dup_cstr(alpn_csv, alpn_len) : NULL;
    if (!cp || !kp || (alpn_len > 0u && !ap)) {
        free(cp); free(kp); free(ap);
        return SLIME_TLS_ERR_INVAL;
    }
    slime_tls_server_ctx_t *ctx = NULL;
    int rc = slime_tls_server_ctx_create(cp, kp, (uint16_t)min_version, ap, &ctx);
    free(cp); free(kp); free(ap);
    if (rc != SLIME_TLS_OK) return rc;
    if (!alloc_slot(&s_srv, ctx, 0u, NULL, out_h)) {
        slime_tls_server_ctx_destroy(ctx);
        return SLIME_TLS_ERR_IO;
    }
    return SLIME_TLS_OK;
}

int32_t slime_cap_tls_tlsserverctx_rotate(
    uint64_t h, const uint8_t *cert, uint64_t cert_len, const uint8_t *key, uint64_t key_len) {
    pthread_mutex_lock(&s_srv.mu);
    tls_slot_t *s = lookup_locked(&s_srv, h);
    slime_tls_server_ctx_t *ctx = s ? (slime_tls_server_ctx_t *)s->ptr : NULL;
    pthread_mutex_unlock(&s_srv.mu);
    if (!ctx) return SLIME_TLS_ERR_INVAL;
    char *cp = dup_cstr(cert, cert_len);
    char *kp = dup_cstr(key, key_len);
    if (!cp || !kp) { free(cp); free(kp); return SLIME_TLS_ERR_INVAL; }
    int rc = slime_tls_server_ctx_rotate(ctx, cp, kp);
    free(cp); free(kp);
    return rc;
}

uint64_t slime_cap_tls_tlsserverctx_epoch(uint64_t h) {
    pthread_mutex_lock(&s_srv.mu);
    tls_slot_t *s = lookup_locked(&s_srv, h);
    slime_tls_server_ctx_t *ctx = s ? (slime_tls_server_ctx_t *)s->ptr : NULL;
    pthread_mutex_unlock(&s_srv.mu);
    return ctx ? slime_tls_server_ctx_epoch(ctx) : 0u;
}

int32_t slime_cap_tls_tlsserverctx_accept(
    uint64_t ctx_h, uint64_t net_stream, uint32_t timeout_ms, uint64_t *out_h) {
    if (!out_h) {
        (void)slime_cap_net_tcpstream_close(net_stream);
        return SLIME_TLS_ERR_INVAL;
    }
    pthread_mutex_lock(&s_srv.mu);
    tls_slot_t *s = lookup_locked(&s_srv, ctx_h);
    slime_tls_server_ctx_t *ctx = s ? (slime_tls_server_ctx_t *)s->ptr : NULL;
    pthread_mutex_unlock(&s_srv.mu);
    int fd = slime_cap_net_internal_stream_fd(net_stream);
    if (!ctx || fd < 0) {
        (void)slime_cap_net_tcpstream_close(net_stream);
        return SLIME_TLS_ERR_INVAL;
    }
#ifdef SLIME_HAS_TASKS
    (void)pthread_once(&s_tls_hook_once, init_tls_hook);
#else
    clear_nonblock(fd);
#endif
    slime_tls_conn_t *conn = NULL;
    int rc = slime_tls_accept_fd(ctx, fd, timeout_ms, &conn);
    if (rc != SLIME_TLS_OK) {
        (void)slime_cap_net_tcpstream_close(net_stream);
        return rc;
    }
    char alpn[128];
    alpn[0] = '\0';
    (void)slime_tls_conn_alpn(conn, alpn, sizeof(alpn));
    if (!alloc_slot(&s_stm, conn, net_stream, alpn, out_h)) {
        slime_tls_conn_destroy(conn);
        (void)slime_cap_net_tcpstream_close(net_stream);
        return SLIME_TLS_ERR_IO;
    }
    return SLIME_TLS_OK;
}

int32_t slime_cap_tls_tlsserverctx_free(uint64_t h) {
    pthread_mutex_lock(&s_srv.mu);
    tls_slot_t *s = lookup_locked(&s_srv, h);
    if (!s) {
        pthread_mutex_unlock(&s_srv.mu);
        return SLIME_TLS_ERR_INVAL;
    }
    slime_tls_server_ctx_t *ctx = (slime_tls_server_ctx_t *)s->ptr;
    s->ptr = NULL;
    s->used = 0;
    if (s->gen == UINT32_MAX) s->exhausted = 1;
    else s->gen++;
    pthread_mutex_unlock(&s_srv.mu);
    slime_tls_server_ctx_destroy(ctx);
    return SLIME_TLS_OK;
}

int32_t slime_cap_tls_client_ctx(
    const uint8_t *ca, uint64_t ca_len,
    uint8_t use_system_roots,
    uint32_t min_version,
    const uint8_t *alpn_csv, uint64_t alpn_len,
    uint64_t *out_h) {
    if (!out_h) return SLIME_TLS_ERR_INVAL;
    char *cap = (ca_len > 0u) ? dup_cstr(ca, ca_len) : NULL;
    char *ap = (alpn_len > 0u) ? dup_cstr(alpn_csv, alpn_len) : NULL;
    if ((ca_len > 0u && !cap) || (alpn_len > 0u && !ap)) {
        free(cap); free(ap);
        return SLIME_TLS_ERR_INVAL;
    }
    slime_tls_client_ctx_t *ctx = NULL;
    int rc = slime_tls_client_ctx_create(cap, use_system_roots != 0u, (uint16_t)min_version, ap, &ctx);
    free(cap); free(ap);
    if (rc != SLIME_TLS_OK) return rc;
    if (!alloc_slot(&s_cli, ctx, 0u, NULL, out_h)) {
        slime_tls_client_ctx_destroy(ctx);
        return SLIME_TLS_ERR_IO;
    }
    return SLIME_TLS_OK;
}

int32_t slime_cap_tls_tlsclientctx_connect(
    uint64_t ctx_h,
    uint64_t net_stream,
    const uint8_t *server_name, uint64_t sni_len,
    uint32_t timeout_ms,
    uint64_t *out_h) {
    if (!out_h) {
        (void)slime_cap_net_tcpstream_close(net_stream);
        return SLIME_TLS_ERR_INVAL;
    }
    pthread_mutex_lock(&s_cli.mu);
    tls_slot_t *s = lookup_locked(&s_cli, ctx_h);
    slime_tls_client_ctx_t *ctx = s ? (slime_tls_client_ctx_t *)s->ptr : NULL;
    pthread_mutex_unlock(&s_cli.mu);
    int fd = slime_cap_net_internal_stream_fd(net_stream);
    char *sni = dup_cstr(server_name, sni_len);
    if (!ctx || fd < 0 || !sni) {
        free(sni);
        (void)slime_cap_net_tcpstream_close(net_stream);
        return SLIME_TLS_ERR_INVAL;
    }
#ifdef SLIME_HAS_TASKS
    (void)pthread_once(&s_tls_hook_once, init_tls_hook);
#else
    clear_nonblock(fd);
#endif
    slime_tls_conn_t *conn = NULL;
    long verify_code = 0;
    int rc = slime_tls_connect_fd(ctx, fd, sni, timeout_ms, &conn, &verify_code);
    free(sni);
    if (rc != SLIME_TLS_OK) {
        (void)slime_cap_net_tcpstream_close(net_stream);
        return rc;
    }
    char alpn[128];
    alpn[0] = '\0';
    (void)slime_tls_conn_alpn(conn, alpn, sizeof(alpn));
    if (!alloc_slot(&s_stm, conn, net_stream, alpn, out_h)) {
        slime_tls_conn_destroy(conn);
        (void)slime_cap_net_tcpstream_close(net_stream);
        return SLIME_TLS_ERR_IO;
    }
    return SLIME_TLS_OK;
}

int32_t slime_cap_tls_tlsclientctx_free(uint64_t h) {
    pthread_mutex_lock(&s_cli.mu);
    tls_slot_t *s = lookup_locked(&s_cli, h);
    if (!s) {
        pthread_mutex_unlock(&s_cli.mu);
        return SLIME_TLS_ERR_INVAL;
    }
    slime_tls_client_ctx_t *ctx = (slime_tls_client_ctx_t *)s->ptr;
    s->ptr = NULL;
    s->used = 0;
    if (s->gen == UINT32_MAX) s->exhausted = 1;
    else s->gen++;
    pthread_mutex_unlock(&s_cli.mu);
    slime_tls_client_ctx_destroy(ctx);
    return SLIME_TLS_OK;
}

int32_t slime_cap_tls_tlsstream_read(uint64_t h, uint8_t *buf, uint64_t cap, uint64_t *out_n) {
    pthread_mutex_lock(&s_stm.mu);
    tls_slot_t *s = lookup_locked(&s_stm, h);
    slime_tls_conn_t *conn = s ? (slime_tls_conn_t *)s->ptr : NULL;
    pthread_mutex_unlock(&s_stm.mu);
    if (!conn) return SLIME_TLS_ERR_INVAL;
    size_t n = 0u;
    int rc = slime_tls_conn_read(conn, buf, (size_t)cap, &n);
    if (out_n) *out_n = (uint64_t)n;
    return rc;
}

int32_t slime_cap_tls_tlsstream_write(uint64_t h, const uint8_t *buf, uint64_t len, uint64_t *out_n) {
    pthread_mutex_lock(&s_stm.mu);
    tls_slot_t *s = lookup_locked(&s_stm, h);
    slime_tls_conn_t *conn = s ? (slime_tls_conn_t *)s->ptr : NULL;
    pthread_mutex_unlock(&s_stm.mu);
    if (!conn) return SLIME_TLS_ERR_INVAL;
    size_t n = 0u;
    int rc = slime_tls_conn_write(conn, buf, (size_t)len, &n);
    if (out_n) *out_n = (uint64_t)n;
    return rc;
}

int32_t slime_cap_tls_tlsstream_set_timeout(uint64_t h, uint32_t read_ms, uint32_t write_ms) {
    pthread_mutex_lock(&s_stm.mu);
    tls_slot_t *s = lookup_locked(&s_stm, h);
    slime_tls_conn_t *conn = s ? (slime_tls_conn_t *)s->ptr : NULL;
    pthread_mutex_unlock(&s_stm.mu);
    return conn ? slime_tls_conn_set_timeouts(conn, read_ms, write_ms) : SLIME_TLS_ERR_INVAL;
}

int32_t slime_cap_tls_tlsstream_shutdown(uint64_t h) {
    pthread_mutex_lock(&s_stm.mu);
    tls_slot_t *s = lookup_locked(&s_stm, h);
    slime_tls_conn_t *conn = s ? (slime_tls_conn_t *)s->ptr : NULL;
    pthread_mutex_unlock(&s_stm.mu);
    return conn ? slime_tls_conn_shutdown(conn) : SLIME_TLS_ERR_INVAL;
}

uint32_t slime_cap_tls_tlsstream_version(uint64_t h) {
    pthread_mutex_lock(&s_stm.mu);
    tls_slot_t *s = lookup_locked(&s_stm, h);
    slime_tls_conn_t *conn = s ? (slime_tls_conn_t *)s->ptr : NULL;
    pthread_mutex_unlock(&s_stm.mu);
    return conn ? (uint32_t)slime_tls_conn_version(conn) : 0u;
}

void slime_cap_tls_tlsstream_alpn(uint64_t h, const uint8_t **out_ptr, uint64_t *out_len) {
    pthread_mutex_lock(&s_stm.mu);
    tls_slot_t *s = lookup_locked(&s_stm, h);
    if (out_ptr) *out_ptr = s ? (const uint8_t *)s->alpn : NULL;
    if (out_len) *out_len = s ? (uint64_t)strlen(s->alpn) : 0u;
    pthread_mutex_unlock(&s_stm.mu);
}

int32_t slime_cap_tls_tlsstream_close(uint64_t h) {
    pthread_mutex_lock(&s_stm.mu);
    tls_slot_t *s = lookup_locked(&s_stm, h);
    if (!s) {
        pthread_mutex_unlock(&s_stm.mu);
        return SLIME_TLS_ERR_INVAL;
    }
    slime_tls_conn_t *conn = (slime_tls_conn_t *)s->ptr;
    uint64_t ns = s->net_stream;
    s->ptr = NULL;
    s->net_stream = 0u;
    s->used = 0;
    if (s->gen == UINT32_MAX) s->exhausted = 1;
    else s->gen++;
    pthread_mutex_unlock(&s_stm.mu);
    slime_tls_conn_destroy(conn);
    return (int32_t)slime_cap_net_tcpstream_close(ns);
}
