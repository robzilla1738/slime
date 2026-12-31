
/* Production OpenSSL TLS 1.2/1.3 Server & Client API with live cert rotation. */

#if defined(SLIME_USE_OPENSSL)

#include <errno.h>
#include <openssl/bn.h>
#if !defined(_WIN32)
#include <fcntl.h>
#include <poll.h>
#elif !defined(_MSC_VER)
static int poll(struct pollfd *fds, ULONG count, int timeout_ms) {
    int rc = WSAPoll(fds, count, timeout_ms);
    if (rc == SOCKET_ERROR) errno = WSAGetLastError() == WSAEINTR ? EINTR : EIO;
    return rc;
}
#endif
#include <stdatomic.h>
#include <sys/time.h>
#include <time.h>

static _Atomic(slime_tls_wait_fn) g_tls_wait_hook = NULL;

void slime_tls_set_wait_hook(slime_tls_wait_fn hook) {
    atomic_store_explicit(&g_tls_wait_hook, hook, memory_order_release);
}

static uint64_t tls_now_ns(void) {
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) return 0;
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}

static uint64_t tls_deadline_from_ms(uint32_t timeout_ms) {
    if (timeout_ms == 0) return UINT64_MAX;
    uint64_t now = tls_now_ns();
    uint64_t dur = (uint64_t)timeout_ms * 1000000ULL;
    return (dur > UINT64_MAX - now) ? UINT64_MAX : (now + dur);
}

static int tls_wait_events(int fd, short events, uint64_t deadline_ns) {
    slime_tls_wait_fn hook = atomic_load_explicit(&g_tls_wait_hook, memory_order_acquire);
    if (hook) {
        int hrc = hook(fd, events, deadline_ns, NULL);
        if (hrc != 1) return hrc;
    }
    for (;;) {
        int timeout_ms = -1;
        if (deadline_ns != UINT64_MAX) {
            uint64_t now = tls_now_ns();
            if (now >= deadline_ns) return -2;
            uint64_t rem_ms = (deadline_ns - now + 999999ULL) / 1000000ULL;
            timeout_ms = (rem_ms > 60000ULL) ? 60000 : (int)rem_ms;
        }
        struct pollfd pfd = { .fd = fd, .events = events, .revents = 0 };
        int rc = poll(&pfd, 1, timeout_ms);
        if (rc < 0) {
            if (errno == EINTR) continue;
            return -1;
        }
        if (rc == 0) {
            if (deadline_ns != UINT64_MAX && tls_now_ns() >= deadline_ns) return -2;
            continue;
        }
        return 0;
    }
}

static int tls_wait_io(int fd, int ssl_err, uint64_t deadline_ns) {
    return tls_wait_events(fd, (ssl_err == SSL_ERROR_WANT_READ) ? POLLIN : POLLOUT, deadline_ns);
}

struct slime_tls_server_ctx {
    pthread_rwlock_t lock;
    SSL_CTX *active;
    uint16_t min_version;
    unsigned char alpn_wire[128];
    unsigned int alpn_wire_len;
    uint64_t epoch;
};

struct slime_tls_client_ctx {
    SSL_CTX *ctx;
    uint16_t min_version;
};

struct slime_tls_conn {
    SSL *ssl;
    int fd;
    uint32_t read_timeout_ms;
    uint32_t write_timeout_ms;
};

static int encode_alpn_csv(const char *csv, unsigned char *out, unsigned int cap, unsigned int *out_len) {
    *out_len = 0;
    if (!csv || csv[0] == '\0') return SLIME_TLS_OK;
    unsigned int pos = 0;
    for (const char *p = csv; *p != '\0';) {
        while (*p == ',' || *p == ' ') p++;
        if (*p == '\0') break;
        const char *start = p;
        while (*p != '\0' && *p != ',' && *p != ' ') p++;
        size_t len = (size_t)(p - start);
        if (len == 0 || len > 31 || pos + 1 + len > cap) return SLIME_TLS_ERR_INVAL;
        out[pos++] = (unsigned char)len;
        memcpy(out + pos, start, len);
        pos += (unsigned int)len;
    }
    *out_len = pos;
    return SLIME_TLS_OK;
}

static int select_dynamic_alpn(
    SSL *ssl,
    const unsigned char **out,
    unsigned char *outlen,
    const unsigned char *in,
    unsigned int inlen,
    void *arg) {
    (void)ssl;
    const slime_tls_server_ctx_t *srv = (const slime_tls_server_ctx_t *)arg;
    if (!srv || srv->alpn_wire_len == 0) return SSL_TLSEXT_ERR_NOACK;
    unsigned char *selected = NULL;
    if (SSL_select_next_proto(&selected, outlen, srv->alpn_wire, srv->alpn_wire_len, in, inlen)
        != OPENSSL_NPN_NEGOTIATED) {
        return SSL_TLSEXT_ERR_NOACK;
    }
    *out = selected;
    return SSL_TLSEXT_ERR_OK;
}

static void set_sock_timeo(int fd, int optname, uint32_t timeout_ms) {
#if defined(_WIN32)
    DWORD ms = (DWORD)timeout_ms;
    (void)setsockopt(fd, SOL_SOCKET, optname, (const void *)&ms, (socklen_t)sizeof(ms));
#else
    struct timeval tv;
    tv.tv_sec = (time_t)(timeout_ms / 1000U);
    tv.tv_usec = (suseconds_t)((timeout_ms % 1000U) * 1000U);
    (void)setsockopt(fd, SOL_SOCKET, optname, &tv, (socklen_t)sizeof(tv));
#endif
}

static void prepare_tls_fd(int fd, uint32_t timeout_ms) {
    disable_sigpipe(fd);
    if (timeout_ms != 0 && !atomic_load_explicit(&g_tls_wait_hook, memory_order_acquire)) {
        set_sock_timeo(fd, SO_RCVTIMEO, timeout_ms);
        set_sock_timeo(fd, SO_SNDTIMEO, timeout_ms);
    }
}

static bool valid_min_version(uint16_t min_version) {
    return min_version == 0 || min_version == 0x0303U || min_version == 0x0304U;
}

static int to_ossl_min_proto(uint16_t min_version) {
    return (min_version == 0x0303U) ? TLS1_2_VERSION : TLS1_3_VERSION;
}

static int build_server_ssl_ctx(
    const char *cert_pem_path,
    const char *key_pem_path,
    uint16_t min_version,
    slime_tls_server_ctx_t *owner,
    SSL_CTX **out_ssl_ctx) {
    if (!cert_pem_path || !key_pem_path || !out_ssl_ctx) return SLIME_TLS_ERR_INVAL;
    SSL_CTX *ctx = SSL_CTX_new(TLS_server_method());
    if (!ctx) return SLIME_TLS_ERR_IO;
    if (SSL_CTX_set_min_proto_version(ctx, to_ossl_min_proto(min_version)) != 1
        || SSL_CTX_set_max_proto_version(ctx, TLS1_3_VERSION) != 1
        || SSL_CTX_use_certificate_chain_file(ctx, cert_pem_path) != 1
        || SSL_CTX_use_PrivateKey_file(ctx, key_pem_path, SSL_FILETYPE_PEM) != 1
        || SSL_CTX_check_private_key(ctx) != 1) {
        SSL_CTX_free(ctx);
        return SLIME_TLS_ERR_VERIFY;
    }
    if (owner->alpn_wire_len > 0) SSL_CTX_set_alpn_select_cb(ctx, select_dynamic_alpn, owner);
    *out_ssl_ctx = ctx;
    return SLIME_TLS_OK;
}

int slime_tls_server_ctx_create(
    const char *cert_pem_path,
    const char *key_pem_path,
    uint16_t min_version,
    const char *alpn_csv,
    slime_tls_server_ctx_t **out_ctx) {
    if (!cert_pem_path || !key_pem_path || !out_ctx || !valid_min_version(min_version)) {
        return SLIME_TLS_ERR_INVAL;
    }
    slime_tls_server_ctx_t *srv = (slime_tls_server_ctx_t *)calloc(1, sizeof(*srv));
    if (!srv) return SLIME_TLS_ERR_IO;
    srv->min_version = (min_version == 0) ? 0x0304U : min_version;
    if (encode_alpn_csv(alpn_csv, srv->alpn_wire, (unsigned int)sizeof(srv->alpn_wire), &srv->alpn_wire_len) != SLIME_TLS_OK) {
        free(srv);
        return SLIME_TLS_ERR_INVAL;
    }
    if (pthread_rwlock_init(&srv->lock, NULL) != 0) {
        free(srv);
        return SLIME_TLS_ERR_IO;
    }
    int rc = build_server_ssl_ctx(cert_pem_path, key_pem_path, srv->min_version, srv, &srv->active);
    if (rc != SLIME_TLS_OK) {
        pthread_rwlock_destroy(&srv->lock);
        free(srv);
        return rc;
    }
    srv->epoch = 1;
    *out_ctx = srv;
    return SLIME_TLS_OK;
}

int slime_tls_server_ctx_rotate(
    slime_tls_server_ctx_t *ctx,
    const char *cert_pem_path,
    const char *key_pem_path) {
    if (!ctx || !cert_pem_path || !key_pem_path) return SLIME_TLS_ERR_INVAL;
    SSL_CTX *next = NULL;
    int rc = build_server_ssl_ctx(cert_pem_path, key_pem_path, ctx->min_version, ctx, &next);
    if (rc != SLIME_TLS_OK) return rc; /* Old valid SSL_CTX stays active on failed rotation. */
    pthread_rwlock_wrlock(&ctx->lock);
    SSL_CTX *old = ctx->active;
    ctx->active = next;
    ctx->epoch++;
    pthread_rwlock_unlock(&ctx->lock);
    if (old) SSL_CTX_free(old);
    return SLIME_TLS_OK;
}

uint64_t slime_tls_server_ctx_epoch(const slime_tls_server_ctx_t *ctx) {
    if (!ctx) return 0;
    pthread_rwlock_rdlock(&((slime_tls_server_ctx_t *)ctx)->lock);
    uint64_t ep = ctx->epoch;
    pthread_rwlock_unlock(&((slime_tls_server_ctx_t *)ctx)->lock);
    return ep;
}

void slime_tls_server_ctx_destroy(slime_tls_server_ctx_t *ctx) {
    if (!ctx) return;
    if (ctx->active) SSL_CTX_free(ctx->active);
    pthread_rwlock_destroy(&ctx->lock);
    free(ctx);
}

int slime_tls_client_ctx_create(
    const char *ca_pem_path,
    bool use_system_roots,
    uint16_t min_version,
    const char *alpn_csv,
    slime_tls_client_ctx_t **out_ctx) {
    if (!out_ctx || !valid_min_version(min_version)) return SLIME_TLS_ERR_INVAL;
    /* Explicit trust roots are mandatory; verification can never be disabled. */
    if ((!ca_pem_path || ca_pem_path[0] == '\0') && !use_system_roots) return SLIME_TLS_ERR_INVAL;
    SSL_CTX *ctx = SSL_CTX_new(TLS_client_method());
    if (!ctx) return SLIME_TLS_ERR_IO;
    if (SSL_CTX_set_min_proto_version(ctx, to_ossl_min_proto(min_version)) != 1
        || SSL_CTX_set_max_proto_version(ctx, TLS1_3_VERSION) != 1) {
        SSL_CTX_free(ctx);
        return SLIME_TLS_ERR_IO;
    }
    SSL_CTX_set_verify(ctx, SSL_VERIFY_PEER, NULL);
    if ((use_system_roots && SSL_CTX_set_default_verify_paths(ctx) != 1)
        || (ca_pem_path && ca_pem_path[0] != '\0'
            && SSL_CTX_load_verify_locations(ctx, ca_pem_path, NULL) != 1)) {
        SSL_CTX_free(ctx);
        return SLIME_TLS_ERR_VERIFY;
    }
    unsigned char wire[128];
    unsigned int wire_len = 0;
    if (encode_alpn_csv(alpn_csv, wire, (unsigned int)sizeof(wire), &wire_len) != SLIME_TLS_OK
        || (wire_len > 0 && SSL_CTX_set_alpn_protos(ctx, wire, wire_len) != 0)) {
        SSL_CTX_free(ctx);
        return SLIME_TLS_ERR_INVAL;
    }
    slime_tls_client_ctx_t *cli = (slime_tls_client_ctx_t *)calloc(1, sizeof(*cli));
    if (!cli) {
        SSL_CTX_free(ctx);
        return SLIME_TLS_ERR_IO;
    }
    cli->ctx = ctx;
    cli->min_version = (min_version == 0) ? 0x0304U : min_version;
    *out_ctx = cli;
    return SLIME_TLS_OK;
}

void slime_tls_client_ctx_destroy(slime_tls_client_ctx_t *ctx) {
    if (!ctx) return;
    if (ctx->ctx) SSL_CTX_free(ctx->ctx);
    free(ctx);
}

typedef enum { TLS_HS_ACCEPT = 0, TLS_HS_CONNECT = 1 } tls_hs_mode_t;
typedef enum { TLS_IO_READ = 0, TLS_IO_WRITE = 1 } tls_io_dir_t;

static int tls_handshake_step(SSL *ssl, int fd, uint64_t dl, tls_hs_mode_t mode) {
    for (;;) {
        errno = 0;
        ERR_clear_error();
        int hs = (mode == TLS_HS_ACCEPT) ? SSL_accept(ssl) : SSL_connect(ssl);
        if (hs == 1) return SLIME_TLS_OK;
        int err = SSL_get_error(ssl, hs);
        if (err != SSL_ERROR_WANT_READ && err != SSL_ERROR_WANT_WRITE) return SLIME_TLS_ERR_VERIFY;
        int w = tls_wait_io(fd, err, dl);
        if (w != 0) return (w == -2) ? SLIME_TLS_ERR_TIMEOUT : SLIME_TLS_ERR_IO;
    }
}

static int tls_conn_new(SSL *ssl, int fd, uint32_t timeout_ms, slime_tls_conn_t **out_conn) {
    slime_tls_conn_t *conn = (slime_tls_conn_t *)calloc(1, sizeof(*conn));
    if (!conn) {
        SSL_free(ssl);
        return SLIME_TLS_ERR_IO;
    }
    conn->ssl = ssl;
    conn->fd = fd;
    conn->read_timeout_ms = timeout_ms;
    conn->write_timeout_ms = timeout_ms;
    *out_conn = conn;
    return SLIME_TLS_OK;
}

int slime_tls_accept_fd(
    slime_tls_server_ctx_t *ctx,
    int fd,
    uint32_t timeout_ms,
    slime_tls_conn_t **out_conn) {
    if (!ctx || fd < 0 || !out_conn) return SLIME_TLS_ERR_INVAL;
    prepare_tls_fd(fd, timeout_ms);
    pthread_rwlock_rdlock(&ctx->lock);
    SSL *ssl = SSL_new(ctx->active);
    pthread_rwlock_unlock(&ctx->lock);
    if (!ssl) return SLIME_TLS_ERR_IO;
    if (SSL_set_fd(ssl, fd) != 1) {
        SSL_free(ssl);
        return SLIME_TLS_ERR_VERIFY;
    }
    int rc = tls_handshake_step(ssl, fd, tls_deadline_from_ms(timeout_ms), TLS_HS_ACCEPT);
    if (rc != SLIME_TLS_OK) {
        SSL_free(ssl);
        return rc;
    }
    return tls_conn_new(ssl, fd, timeout_ms, out_conn);
}

int slime_tls_connect_fd(
    slime_tls_client_ctx_t *ctx,
    int fd,
    const char *server_name,
    uint32_t timeout_ms,
    slime_tls_conn_t **out_conn,
    long *out_verify_code) {
    if (out_verify_code) *out_verify_code = 0;
    if (!ctx || fd < 0 || !server_name || server_name[0] == '\0' || !out_conn) {
        return SLIME_TLS_ERR_INVAL;
    }
    prepare_tls_fd(fd, timeout_ms);
    SSL *ssl = SSL_new(ctx->ctx);
    if (!ssl || SSL_set_fd(ssl, fd) != 1) {
        if (ssl) SSL_free(ssl);
        return SLIME_TLS_ERR_IO;
    }
    size_t sn_len = strlen(server_name);
    for (size_t i = 0; i < sn_len; i++) {
        unsigned char c = (unsigned char)server_name[i];
        if (c <= 0x20U || c == 0x7fU) {
            SSL_free(ssl);
            return SLIME_TLS_ERR_INVAL;
        }
    }
    char host_buf[256];
    const char *verify_name = server_name;
    if (sn_len >= 2 && server_name[0] == '[' && server_name[sn_len - 1] == ']' && sn_len - 2 < sizeof(host_buf)) {
        memcpy(host_buf, server_name + 1, sn_len - 2);
        host_buf[sn_len - 2] = '\0';
        verify_name = host_buf;
    }
    struct in_addr v4;
    struct in6_addr v6;
    bool is_ip = (inet_pton(AF_INET, verify_name, &v4) == 1)
        || (inet_pton(AF_INET6, verify_name, &v6) == 1);
    X509_VERIFY_PARAM *param = SSL_get0_param(ssl);
    if (!param) {
        SSL_free(ssl);
        return SLIME_TLS_ERR_IO;
    }
    if (is_ip) {
        if (X509_VERIFY_PARAM_set1_ip_asc(param, verify_name) != 1) {
            SSL_free(ssl);
            return SLIME_TLS_ERR_INVAL;
        }
    } else {
        X509_VERIFY_PARAM_set_hostflags(param, X509_CHECK_FLAG_NO_PARTIAL_WILDCARDS);
        if (SSL_set_tlsext_host_name(ssl, verify_name) != 1
            || X509_VERIFY_PARAM_set1_host(param, verify_name, 0) != 1) {
            SSL_free(ssl);
            return SLIME_TLS_ERR_INVAL;
        }
    }
    int rc = tls_handshake_step(ssl, fd, tls_deadline_from_ms(timeout_ms), TLS_HS_CONNECT);
    if (rc == SLIME_TLS_ERR_TIMEOUT || rc == SLIME_TLS_ERR_IO) {
        SSL_free(ssl);
        return rc;
    }
    long vr = SSL_get_verify_result(ssl);
    if (out_verify_code) *out_verify_code = vr;
    X509 *peer_cert = (rc == SLIME_TLS_OK) ? SSL_get1_peer_certificate(ssl) : NULL;
    if (rc != SLIME_TLS_OK || vr != X509_V_OK || !peer_cert
        || SSL_version(ssl) < to_ossl_min_proto(ctx->min_version)) {
        if (peer_cert) X509_free(peer_cert);
        SSL_free(ssl);
        return SLIME_TLS_ERR_VERIFY;
    }
    X509_free(peer_cert);
    return tls_conn_new(ssl, fd, timeout_ms, out_conn);
}

int slime_tls_conn_set_timeouts(slime_tls_conn_t *conn, uint32_t read_timeout_ms, uint32_t write_timeout_ms) {
    if (!conn || conn->fd < 0) return SLIME_TLS_ERR_INVAL;
    conn->read_timeout_ms = read_timeout_ms;
    conn->write_timeout_ms = write_timeout_ms;
    if (!atomic_load_explicit(&g_tls_wait_hook, memory_order_acquire)) {
        set_sock_timeo(conn->fd, SO_RCVTIMEO, read_timeout_ms);
        set_sock_timeo(conn->fd, SO_SNDTIMEO, write_timeout_ms);
    }
    return SLIME_TLS_OK;
}

int slime_tls_conn_poll_ready(slime_tls_conn_t *conn, uint32_t interest, uint64_t deadline_ns, uint32_t *out_events) {
    if (!conn || !conn->ssl || !out_events || conn->fd < 0 || interest == 0u || (interest & ~15u) != 0u) return SLIME_TLS_ERR_INVAL;
    *out_events = 0u;
    int want_r = (interest & (1u | 4u | 8u)) != 0u, want_w = (interest & 2u) != 0u;
    for (unsigned spins = 0u;;) {
        uint32_t ev = 0u;
        int wait_err = SSL_ERROR_WANT_READ;
        if (want_r) {
            if (SSL_pending(conn->ssl) > 0) ev |= 1u;
            else {
#ifdef _WIN32
                /* Task sockets are already nonblocking. Only the standalone
                 * bridge restores blocking mode before handing us a socket. */
                bool flipped = !atomic_load_explicit(&g_tls_wait_hook, memory_order_acquire);
                if (flipped && !BIO_socket_nbio(conn->fd, 1)) return SLIME_TLS_ERR_IO;
#else
                int flags = fcntl(conn->fd, F_GETFL, 0), flipped = 0;
                if (flags < 0) return SLIME_TLS_ERR_IO;
                if (!(flags & O_NONBLOCK)) {
                    if (fcntl(conn->fd, F_SETFL, flags | O_NONBLOCK) != 0) return SLIME_TLS_ERR_IO;
                    flipped = 1;
                }
#endif
                uint8_t b = 0u;
                errno = 0;
                ERR_clear_error();
                int n = SSL_peek(conn->ssl, &b, 1), saved_errno = errno;
                int ssl_err = (n > 0) ? SSL_ERROR_NONE : SSL_get_error(conn->ssl, n);
                unsigned long ossl_err = (ssl_err == SSL_ERROR_SSL || ssl_err == SSL_ERROR_SYSCALL) ? ERR_peek_last_error() : 0ul;
#ifdef _WIN32
                if (flipped && !BIO_socket_nbio(conn->fd, 0)) return SLIME_TLS_ERR_IO;
#else
                if (flipped) (void)fcntl(conn->fd, F_SETFL, flags);
#endif
                if (n > 0) ev |= 1u;
                else if (ssl_err == SSL_ERROR_ZERO_RETURN
                    || (ssl_err == SSL_ERROR_SYSCALL && saved_errno == 0 && ossl_err == 0ul)
#ifdef SSL_R_UNEXPECTED_EOF_WHILE_READING
                    || (ssl_err == SSL_ERROR_SSL && ERR_GET_REASON(ossl_err) == SSL_R_UNEXPECTED_EOF_WHILE_READING)
#endif
                ) { ERR_clear_error(); ev |= 8u; }
                else if (ssl_err == SSL_ERROR_WANT_READ || ssl_err == SSL_ERROR_WANT_WRITE
                    || (ssl_err == SSL_ERROR_SYSCALL && (saved_errno == EAGAIN || saved_errno == EWOULDBLOCK))) {
                    wait_err = (ssl_err == SSL_ERROR_WANT_WRITE) ? SSL_ERROR_WANT_WRITE : SSL_ERROR_WANT_READ;
                } else { ERR_clear_error(); ev |= 4u; }
            }
        }
        if (want_w) {
            struct pollfd pfd = { .fd = conn->fd, .events = POLLOUT, .revents = 0 };
            int pr = poll(&pfd, 1, 0);
            if (pr < 0 && errno != EINTR) return SLIME_TLS_ERR_IO;
            if (pr > 0) {
                if (pfd.revents & POLLOUT) ev |= 2u;
                if (pfd.revents & (POLLERR | POLLNVAL)) ev |= 4u;
                if (pfd.revents & POLLHUP) ev |= 8u;
            } else if (!want_r) wait_err = SSL_ERROR_WANT_WRITE;
        }
        if (ev != 0u) { *out_events = ev; return SLIME_TLS_OK; }
        if (deadline_ns == 0u || (deadline_ns != UINT64_MAX && tls_now_ns() >= deadline_ns)) return SLIME_TLS_ERR_TIMEOUT;
        short wait_events = (want_r ? ((wait_err == SSL_ERROR_WANT_WRITE) ? POLLOUT : POLLIN) : 0) | (want_w ? POLLOUT : 0);
        int w = tls_wait_events(conn->fd, wait_events, deadline_ns);
        if (w == -2) return SLIME_TLS_ERR_TIMEOUT;
        if (w < 0) return SLIME_TLS_ERR_IO;
        if (++spins >= 64u) return SLIME_TLS_ERR_IO;
    }
}

static int tls_conn_io(
    slime_tls_conn_t *conn,
    uint8_t *rbuf,
    const uint8_t *wbuf,
    size_t len,
    size_t *out_n,
    tls_io_dir_t dir) {
    const void *ptr = (dir == TLS_IO_READ) ? (const void *)rbuf : (const void *)wbuf;
    if (!conn || !out_n || (len > 0 && !ptr)) return SLIME_TLS_ERR_INVAL;
    *out_n = 0;
    if (len == 0) return SLIME_TLS_OK;
    int req = (len > (size_t)0x7fffffffU) ? 0x7fffffff : (int)len;
    uint64_t dl = tls_deadline_from_ms(
        dir == TLS_IO_READ ? conn->read_timeout_ms : conn->write_timeout_ms);
    for (;;) {
        errno = 0;
        ERR_clear_error();
#if defined(_WIN32)
        WSASetLastError(0);
#endif
        int n = (dir == TLS_IO_READ) ? SSL_read(conn->ssl, rbuf, req) : SSL_write(conn->ssl, wbuf, req);
        if (n > 0) {
            *out_n = (size_t)n;
            return SLIME_TLS_OK;
        }
        int saved_errno = errno;
#if defined(_WIN32)
        int saved_wsa = WSAGetLastError();
#endif
        int err = SSL_get_error(conn->ssl, n);
        if (dir == TLS_IO_READ) {
            if (err == SSL_ERROR_ZERO_RETURN) return SLIME_TLS_OK;
#ifdef SSL_R_UNEXPECTED_EOF_WHILE_READING
            if (err == SSL_ERROR_SSL
                && ERR_GET_REASON(ERR_peek_last_error()) == SSL_R_UNEXPECTED_EOF_WHILE_READING) {
                ERR_clear_error();
                return SLIME_TLS_OK;
            }
#endif
        }
        if (err == SSL_ERROR_WANT_READ || err == SSL_ERROR_WANT_WRITE) {
            int w = tls_wait_io(conn->fd, err, dl);
            if (w == 0) continue;
            return (w == -2) ? SLIME_TLS_ERR_TIMEOUT : SLIME_TLS_ERR_IO;
        }
        if (err == SSL_ERROR_SYSCALL
            && (saved_errno == EAGAIN || saved_errno == EWOULDBLOCK || saved_errno == ETIMEDOUT
#if defined(_WIN32)
                || saved_errno == WSAETIMEDOUT || saved_errno == WSAEWOULDBLOCK
                || saved_wsa == WSAETIMEDOUT || saved_wsa == WSAEWOULDBLOCK
#endif
            )) {
            return SLIME_TLS_ERR_TIMEOUT;
        }
        return SLIME_TLS_ERR_IO;
    }
}

int slime_tls_conn_read(slime_tls_conn_t *conn, uint8_t *buf, size_t cap, size_t *out_read) {
    return tls_conn_io(conn, buf, NULL, cap, out_read, TLS_IO_READ);
}

int slime_tls_conn_write(slime_tls_conn_t *conn, const uint8_t *buf, size_t len, size_t *out_written) {
    return tls_conn_io(conn, NULL, buf, len, out_written, TLS_IO_WRITE);
}

int slime_tls_conn_shutdown(slime_tls_conn_t *conn) {
    if (!conn) return SLIME_TLS_ERR_INVAL;
    uint64_t dl = tls_deadline_from_ms(conn->write_timeout_ms);
    for (int i = 0; i < 4; i++) {
        int rc = SSL_shutdown(conn->ssl);
        if (rc >= 0) break;
        int err = SSL_get_error(conn->ssl, rc);
        if ((err != SSL_ERROR_WANT_READ && err != SSL_ERROR_WANT_WRITE)
            || tls_wait_io(conn->fd, err, dl) != 0) {
            break;
        }
    }
    return SLIME_TLS_OK;
}

uint16_t slime_tls_conn_version(const slime_tls_conn_t *conn) {
    if (!conn) return 0;
    int v = SSL_version(conn->ssl);
    if (v == TLS1_3_VERSION) return 0x0304U;
    if (v == TLS1_2_VERSION) return 0x0303U;
    return (uint16_t)v;
}

int slime_tls_conn_alpn(const slime_tls_conn_t *conn, char *buf, size_t cap) {
    if (!conn || !buf || cap == 0) return SLIME_TLS_ERR_INVAL;
    const unsigned char *alpn = NULL;
    unsigned int len = 0;
    SSL_get0_alpn_selected(conn->ssl, &alpn, &len);
    if (!alpn || len == 0) {
        buf[0] = '\0';
        return SLIME_TLS_OK;
    }
    if ((size_t)len + 1 > cap) return SLIME_TLS_ERR_INVAL;
    memcpy(buf, alpn, len);
    buf[len] = '\0';
    return SLIME_TLS_OK;
}

int slime_tls_conn_peer_cert_serial_hex(const slime_tls_conn_t *conn, char *buf, size_t cap) {
    if (!conn || !buf || cap < 2) return SLIME_TLS_ERR_INVAL;
    X509 *cert = SSL_get1_peer_certificate(conn->ssl);
    if (!cert) return SLIME_TLS_ERR_VERIFY;
    const ASN1_INTEGER *serial = X509_get0_serialNumber(cert);
    BIGNUM *bn = serial ? ASN1_INTEGER_to_BN(serial, NULL) : NULL;
    char *hex = bn ? BN_bn2hex(bn) : NULL;
    int rc = SLIME_TLS_ERR_IO;
    if (hex) {
        size_t n = strlen(hex);
        if (n + 1 <= cap) {
            memcpy(buf, hex, n + 1);
            rc = SLIME_TLS_OK;
        }
        OPENSSL_free(hex);
    }
    if (bn) BN_free(bn);
    X509_free(cert);
    return rc;
}

void slime_tls_conn_destroy(slime_tls_conn_t *conn) {
    if (!conn) return;
    if (conn->ssl) SSL_free(conn->ssl);
    free(conn);
}

#else /* !SLIME_USE_OPENSSL */

void slime_tls_set_wait_hook(slime_tls_wait_fn hook) { (void)hook; }
int slime_tls_server_ctx_create(const char *a, const char *b, uint16_t c, const char *d, slime_tls_server_ctx_t **e) { (void)a; (void)b; (void)c; (void)d; (void)e; return SLIME_TLS_ERR_UNSUPPORTED; }
int slime_tls_server_ctx_rotate(slime_tls_server_ctx_t *a, const char *b, const char *c) { (void)a; (void)b; (void)c; return SLIME_TLS_ERR_UNSUPPORTED; }
uint64_t slime_tls_server_ctx_epoch(const slime_tls_server_ctx_t *a) { (void)a; return 0; }
void slime_tls_server_ctx_destroy(slime_tls_server_ctx_t *a) { (void)a; }
int slime_tls_client_ctx_create(const char *a, bool b, uint16_t c, const char *d, slime_tls_client_ctx_t **e) { (void)a; (void)b; (void)c; (void)d; (void)e; return SLIME_TLS_ERR_UNSUPPORTED; }
void slime_tls_client_ctx_destroy(slime_tls_client_ctx_t *a) { (void)a; }
int slime_tls_accept_fd(slime_tls_server_ctx_t *a, int b, uint32_t c, slime_tls_conn_t **d) { (void)a; (void)b; (void)c; (void)d; return SLIME_TLS_ERR_UNSUPPORTED; }
int slime_tls_connect_fd(slime_tls_client_ctx_t *a, int b, const char *c, uint32_t d, slime_tls_conn_t **e, long *f) { (void)a; (void)b; (void)c; (void)d; (void)e; (void)f; return SLIME_TLS_ERR_UNSUPPORTED; }
int slime_tls_conn_read(slime_tls_conn_t *a, uint8_t *b, size_t c, size_t *d) { (void)a; (void)b; (void)c; (void)d; return SLIME_TLS_ERR_UNSUPPORTED; }
int slime_tls_conn_write(slime_tls_conn_t *a, const uint8_t *b, size_t c, size_t *d) { (void)a; (void)b; (void)c; (void)d; return SLIME_TLS_ERR_UNSUPPORTED; }
int slime_tls_conn_set_timeouts(slime_tls_conn_t *a, uint32_t b, uint32_t c) { (void)a; (void)b; (void)c; return SLIME_TLS_ERR_UNSUPPORTED; }
int slime_tls_conn_poll_ready(slime_tls_conn_t *a, uint32_t b, uint64_t c, uint32_t *d) { (void)a; (void)b; (void)c; (void)d; return SLIME_TLS_ERR_UNSUPPORTED; }
int slime_tls_conn_shutdown(slime_tls_conn_t *a) { (void)a; return SLIME_TLS_ERR_UNSUPPORTED; }
uint16_t slime_tls_conn_version(const slime_tls_conn_t *a) { (void)a; return 0; }
int slime_tls_conn_alpn(const slime_tls_conn_t *a, char *b, size_t c) { (void)a; (void)b; (void)c; return SLIME_TLS_ERR_UNSUPPORTED; }
int slime_tls_conn_peer_cert_serial_hex(const slime_tls_conn_t *a, char *b, size_t c) { (void)a; (void)b; (void)c; return SLIME_TLS_ERR_UNSUPPORTED; }
void slime_tls_conn_destroy(slime_tls_conn_t *a) { (void)a; }

#endif /* SLIME_USE_OPENSSL */
