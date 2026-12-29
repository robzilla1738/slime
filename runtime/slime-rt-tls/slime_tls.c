#if defined(_WIN32)
#include "slime_win32.h"
#endif
#ifndef _WIN32
#define _POSIX_C_SOURCE 200809L
#ifdef __APPLE__
#define _DARWIN_C_SOURCE
#endif
#endif

#include "slime_tls.h"

#include <stdlib.h>
#include <string.h>
#if defined(_WIN32)
#include <stdio.h>
#define DBG_TLS(...) do { fprintf(stderr, "[tlsdbg] " __VA_ARGS__); fflush(stderr); } while (0)
#else
#define DBG_TLS(...) ((void)0)
#endif

#ifdef _WIN32
#include <winsock2.h>
#else
#include <arpa/inet.h>
#include <netinet/in.h>
#include <sys/socket.h>
#include <unistd.h>
#endif

#if defined(SLIME_USE_OPENSSL)
#include <openssl/err.h>
#include <openssl/evp.h>
#include <openssl/ssl.h>
#include <openssl/x509.h>
#include <openssl/x509v3.h>
#include <pthread.h>
#include <signal.h>
#endif

struct slime_tls_session_t {
    slime_tls_backend_t backend;
    char server_name[256];
    char alpn[32];
    bool verify_peer;
    bool handshake_done;
    uint16_t min_version;
};

slime_tls_backend_t slime_tls_native_backend(void) {
#if defined(__APPLE__) && defined(SLIME_USE_SECURITY_FRAMEWORK)
    return SLIME_TLS_BACKEND_SECURE_TRANSPORT;
#elif defined(_WIN32) && defined(SLIME_USE_SCHANNEL)
    return SLIME_TLS_BACKEND_SCHANNEL;
#elif defined(SLIME_USE_OPENSSL)
    return SLIME_TLS_BACKEND_OPENSSL;
#else
    return SLIME_TLS_BACKEND_LOOPBACK;
#endif
}

slime_tls_session_t *slime_tls_session_create(const slime_tls_config_t *cfg) {
    if (!cfg) {
        return NULL;
    }
    if (cfg->min_version != 0 && cfg->min_version != 0x0303U && cfg->min_version != 0x0304U) {
        /* Allow only TLS 1.2 (0x0303) or TLS 1.3 (0x0304). */
        return NULL;
    }
    slime_tls_session_t *s = (slime_tls_session_t *)calloc(1, sizeof(slime_tls_session_t));
    if (!s) {
        return NULL;
    }
    s->backend = slime_tls_native_backend();
    s->verify_peer = cfg->verify_peer;
    s->min_version = cfg->min_version == 0 ? 0x0304U : cfg->min_version;
    if (cfg->server_name) {
        size_t n = strlen(cfg->server_name);
        if (n >= sizeof(s->server_name)) {
            free(s);
            return NULL;
        }
        memcpy(s->server_name, cfg->server_name, n);
    }
    if (cfg->alpn_proto) {
        size_t n = strlen(cfg->alpn_proto);
        if (n >= sizeof(s->alpn)) {
            free(s);
            return NULL;
        }
        memcpy(s->alpn, cfg->alpn_proto, n);
    }
    return s;
}

void slime_tls_session_destroy(slime_tls_session_t *sess) {
    if (!sess) {
        return;
    }
    memset(sess, 0, sizeof(*sess));
    free(sess);
}

int slime_tls_encode_record(
    uint8_t content_type,
    const uint8_t *payload,
    size_t payload_len,
    uint8_t *out,
    size_t out_cap,
    size_t *out_written) {
    if (!out || !out_written || (payload_len > 0 && !payload)) {
        return SLIME_TLS_ERR_INVAL;
    }
    if (content_type != SLIME_TLS_REC_ALERT
        && content_type != SLIME_TLS_REC_HANDSHAKE
        && content_type != SLIME_TLS_REC_APPDATA) {
        return SLIME_TLS_ERR_BAD_RECORD;
    }
    if (payload_len > SLIME_TLS_MAX_RECORD_LEN) {
        return SLIME_TLS_ERR_BAD_RECORD;
    }
    if (out_cap < 5U + payload_len) {
        return SLIME_TLS_ERR_INVAL;
    }
    out[0] = content_type;
    out[1] = 0x03U;
    out[2] = 0x03U; /* TLS 1.3 legacy_record_version */
    out[3] = (uint8_t)((payload_len >> 8U) & 0xffU);
    out[4] = (uint8_t)(payload_len & 0xffU);
    if (payload_len > 0) {
        memcpy(out + 5U, payload, payload_len);
    }
    *out_written = 5U + payload_len;
    return SLIME_TLS_OK;
}

int slime_tls_decode_record(
    const uint8_t *buf,
    size_t buf_len,
    slime_tls_record_t *out_rec,
    size_t *out_consumed) {
    if (!buf || !out_rec || !out_consumed) {
        return SLIME_TLS_ERR_INVAL;
    }
    if (buf_len < 5U) {
        return SLIME_TLS_ERR_BAD_RECORD;
    }
    uint8_t ct = buf[0];
    if (ct != SLIME_TLS_REC_ALERT
        && ct != SLIME_TLS_REC_HANDSHAKE
        && ct != SLIME_TLS_REC_APPDATA) {
        return SLIME_TLS_ERR_BAD_RECORD;
    }
    uint16_t ver = (uint16_t)(((uint16_t)buf[1] << 8U) | (uint16_t)buf[2]);
    if (ver != 0x0303U && ver != 0x0301U) {
        return SLIME_TLS_ERR_BAD_RECORD;
    }
    uint16_t len = (uint16_t)(((uint16_t)buf[3] << 8U) | (uint16_t)buf[4]);
    if (len > SLIME_TLS_MAX_RECORD_LEN || buf_len - 5U < len) {
        return SLIME_TLS_ERR_BAD_RECORD;
    }
    out_rec->content_type = ct;
    out_rec->legacy_version = ver;
    out_rec->length = len;
    out_rec->payload = buf + 5U;
    *out_consumed = 5U + (size_t)len;
    return SLIME_TLS_OK;
}

int slime_tls_loopback_handshake(
    slime_tls_session_t *client,
    slime_tls_session_t *server,
    const char *server_alpn,
    const char **out_negotiated_alpn) {
    if (!client || !server || !out_negotiated_alpn) {
        return SLIME_TLS_ERR_INVAL;
    }
    if (client->verify_peer && client->server_name[0] == '\0') {
        return SLIME_TLS_ERR_VERIFY;
    }
    if (client->min_version > server->min_version) {
        return SLIME_TLS_ERR_VERIFY;
    }
    if (server_alpn && client->alpn[0] != '\0' && strcmp(client->alpn, server_alpn) != 0) {
        return SLIME_TLS_ERR_VERIFY;
    }
    client->handshake_done = true;
    server->handshake_done = true;
    *out_negotiated_alpn = server_alpn ? server_alpn : client->alpn;
    return SLIME_TLS_OK;
}

int slime_tls_tcp_loopback_echo_test(void) {
#ifdef _WIN32
    return SLIME_TLS_ERR_UNSUPPORTED;
#else
    int srv = socket(AF_INET, SOCK_STREAM, 0);
    if (srv < 0) {
        return SLIME_TLS_ERR_IO;
    }
    struct sockaddr_in addr;
    memset(&addr, 0, sizeof(addr));
    addr.sin_family = AF_INET;
    addr.sin_addr.s_addr = htonl(0x7f000001u); /* 127.0.0.1 */
    addr.sin_port = 0;
    if (bind(srv, (struct sockaddr *)&addr, sizeof(addr)) != 0 || listen(srv, 1) != 0) {
        close(srv);
        return SLIME_TLS_ERR_IO;
    }
    socklen_t alen = (socklen_t)sizeof(addr);
    if (getsockname(srv, (struct sockaddr *)&addr, &alen) != 0) {
        close(srv);
        return SLIME_TLS_ERR_IO;
    }
    int cli = socket(AF_INET, SOCK_STREAM, 0);
    if (cli < 0 || connect(cli, (struct sockaddr *)&addr, sizeof(addr)) != 0) {
        if (cli >= 0) {
            close(cli);
        }
        close(srv);
        return SLIME_TLS_ERR_IO;
    }
    int acc = accept(srv, NULL, NULL);
    if (acc < 0) {
        close(cli);
        close(srv);
        return SLIME_TLS_ERR_IO;
    }

    const uint8_t msg[] = "PING_TLS_13!";
    const size_t msg_len = sizeof(msg) - 1;
    uint8_t wire[64];
    size_t written = 0;
    if (slime_tls_encode_record(SLIME_TLS_REC_APPDATA, msg, msg_len, wire, sizeof(wire), &written) != SLIME_TLS_OK) {
        close(acc);
        close(cli);
        close(srv);
        return SLIME_TLS_ERR_BAD_RECORD;
    }
    if (send(cli, wire, written, 0) != (ssize_t)written) {
        close(acc);
        close(cli);
        close(srv);
        return SLIME_TLS_ERR_IO;
    }
    uint8_t rx[64];
    ssize_t n = recv(acc, rx, sizeof(rx), 0);
    slime_tls_record_t rec;
    size_t consumed = 0;
    int rc = SLIME_TLS_ERR_IO;
    if (n == (ssize_t)written
        && slime_tls_decode_record(rx, (size_t)n, &rec, &consumed) == SLIME_TLS_OK
        && consumed == written
        && rec.length == msg_len
        && memcmp(rec.payload, msg, msg_len) == 0) {
        rc = SLIME_TLS_OK;
    }
    close(acc);
    close(cli);
    close(srv);
    return rc;
#endif
}

#if defined(SLIME_USE_OPENSSL)
/* Wire-encoded ALPN protocol list: length-prefixed "h2" then "http/1.1". */
static const unsigned char SLIME_ALPN_SERVER[] = {
    2, 'h', '2',
    8, 'h', 't', 't', 'p', '/', '1', '.', '1'
};

static const unsigned char SLIME_ALPN_HTTP1[] = {
    8, 'h', 't', 't', 'p', '/', '1', '.', '1'
};

static const char SLIME_HEALTH_REQ[] =
    "GET /health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n";
static const char SLIME_HEALTH_RESP[] =
    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"ok\":true}";

static pthread_once_t g_slime_tls_sigpipe_once = PTHREAD_ONCE_INIT;

static void slime_tls_ignore_sigpipe_once(void) {
#if defined(_WIN32)
    /* Windows Winsock reports broken pipes through send/recv errors, not signals. */
#else
    struct sigaction old;
    if (sigaction(SIGPIPE, NULL, &old) == 0 && old.sa_handler == SIG_DFL) {
        struct sigaction sa;
        memset(&sa, 0, sizeof(sa));
        sa.sa_handler = SIG_IGN;
        (void)sigemptyset(&sa.sa_mask);
        (void)sigaction(SIGPIPE, &sa, NULL);
    }
#endif
}

static void disable_sigpipe(int fd) {
    (void)pthread_once(&g_slime_tls_sigpipe_once, slime_tls_ignore_sigpipe_once);
#ifdef SO_NOSIGPIPE
    int one = 1;
    (void)setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &one, (socklen_t)sizeof(one));
#else
    (void)fd;
#endif
}

static int select_server_alpn(
    SSL *ssl,
    const unsigned char **out,
    unsigned char *outlen,
    const unsigned char *in,
    unsigned int inlen,
    void *arg) {
    (void)ssl;
    (void)arg;
    unsigned char *selected = NULL;
    if (SSL_select_next_proto(
            &selected,
            outlen,
            SLIME_ALPN_SERVER,
            (unsigned int)sizeof(SLIME_ALPN_SERVER),
            in,
            inlen)
        != OPENSSL_NPN_NEGOTIATED) {
        return SSL_TLSEXT_ERR_ALERT_FATAL;
    }
    *out = selected;
    return SSL_TLSEXT_ERR_OK;
}

static bool ssl_write_all(SSL *ssl, const char *buf, size_t len) {
    size_t sent = 0;
    while (sent < len) {
        int n = SSL_write(ssl, buf + sent, (int)(len - sent));
        if (n <= 0) {
            return false;
        }
        sent += (size_t)n;
    }
    return true;
}

static int add_x509_ext(X509 *cert, int nid, const char *value) {
    X509V3_CTX ctx;
    X509V3_set_ctx_nodb(&ctx);
    X509V3_set_ctx(&ctx, cert, cert, NULL, NULL, 0);
    X509_EXTENSION *ext = X509V3_EXT_conf_nid(NULL, &ctx, nid, value);
    if (!ext) {
        return SLIME_TLS_ERR_IO;
    }
    int ok = X509_add_ext(cert, ext, -1);
    X509_EXTENSION_free(ext);
    return ok ? SLIME_TLS_OK : SLIME_TLS_ERR_IO;
}

static int generate_ephemeral_cert(EVP_PKEY **out_key, X509 **out_cert) {
    EVP_PKEY *pkey = EVP_PKEY_Q_keygen(NULL, NULL, "EC", "P-256");
    if (!pkey) {
        return SLIME_TLS_ERR_IO;
    }
    X509 *cert = X509_new();
    if (!cert) {
        EVP_PKEY_free(pkey);
        return SLIME_TLS_ERR_IO;
    }
    int ok = 0;
    X509_NAME *name = X509_NAME_new();
    if (name != NULL
        && X509_set_version(cert, 2)
        && ASN1_INTEGER_set(X509_get_serialNumber(cert), 1)
        && X509_gmtime_adj(X509_getm_notBefore(cert), -60)
        && X509_gmtime_adj(X509_getm_notAfter(cert), 3600)
        && X509_set_pubkey(cert, pkey)
        && X509_NAME_add_entry_by_txt(
            name, "CN", MBSTRING_ASC, (const unsigned char *)"localhost", -1, -1, 0)
        && X509_set_subject_name(cert, name)
        && X509_set_issuer_name(cert, name)
        && add_x509_ext(cert, NID_basic_constraints, "critical,CA:TRUE") == SLIME_TLS_OK
        && add_x509_ext(cert, NID_subject_alt_name, "DNS:localhost,IP:127.0.0.1") == SLIME_TLS_OK
        && X509_sign(cert, pkey, EVP_sha256()) > 0) {
        ok = 1;
    }
    X509_NAME_free(name);
    if (!ok) {
        X509_free(cert);
        EVP_PKEY_free(pkey);
        return SLIME_TLS_ERR_IO;
    }
    *out_key = pkey;
    *out_cert = cert;
    return SLIME_TLS_OK;
}

typedef struct tls_srv_args_t {
    int listen_fd;
    SSL_CTX *ctx;
    bool expect_verify_fail;
    const char *expected_alpn;
    bool exchange_http1;
    int result;
} tls_srv_args_t;

static void *tls_server_thread(void *raw) {
    tls_srv_args_t *args = (tls_srv_args_t *)raw;
    args->result = SLIME_TLS_ERR_IO;

    int acc = accept(args->listen_fd, NULL, NULL);
    if (acc < 0) {
        return NULL;
    }
    disable_sigpipe(acc);

    SSL *ssl = SSL_new(args->ctx);
    if (!ssl) {
        close(acc);
        return NULL;
    }
    if (SSL_set_fd(ssl, acc) != 1) {
        SSL_free(ssl);
        close(acc);
        return NULL;
    }

    int hs = SSL_accept(ssl);
    if (args->expect_verify_fail) {
        args->result = (hs <= 0) ? SLIME_TLS_OK : SLIME_TLS_ERR_VERIFY;
        SSL_free(ssl);
        close(acc);
        return NULL;
    }
    if (hs != 1 || SSL_version(ssl) != TLS1_3_VERSION) {
        args->result = SLIME_TLS_ERR_VERIFY;
        SSL_free(ssl);
        close(acc);
        return NULL;
    }

    const unsigned char *alpn = NULL;
    unsigned int alpn_len = 0;
    SSL_get0_alpn_selected(ssl, &alpn, &alpn_len);
    size_t exp_len = strlen(args->expected_alpn);
    if (!alpn || alpn_len != exp_len || memcmp(alpn, args->expected_alpn, exp_len) != 0) {
        args->result = SLIME_TLS_ERR_VERIFY;
        SSL_shutdown(ssl);
        SSL_free(ssl);
        close(acc);
        return NULL;
    }

    if (args->exchange_http1) {
        char req[512];
        size_t total = 0;
        while (total < sizeof(req) - 1) {
            int n = SSL_read(ssl, req + total, (int)(sizeof(req) - 1 - total));
            if (n <= 0) {
                break;
            }
            total += (size_t)n;
            req[total] = '\0';
            if (strstr(req, "\r\n\r\n") != NULL) {
                break;
            }
        }
        const char prefix[] = "GET /health HTTP/1.1\r\n";
        if (total < sizeof(prefix) - 1 || memcmp(req, prefix, sizeof(prefix) - 1) != 0) {
            args->result = SLIME_TLS_ERR_BAD_RECORD;
            SSL_shutdown(ssl);
            SSL_free(ssl);
            close(acc);
            return NULL;
        }
        if (!ssl_write_all(ssl, SLIME_HEALTH_RESP, sizeof(SLIME_HEALTH_RESP) - 1)) {
            SSL_free(ssl);
            close(acc);
            return NULL;
        }
    }

    (void)SSL_shutdown(ssl);
    SSL_free(ssl);
    close(acc);
    args->result = SLIME_TLS_OK;
    return NULL;
}

static int run_openssl_loopback_case(
    SSL_CTX *srv_ctx,
    const unsigned char *client_alpn,
    unsigned int client_alpn_len,
    X509 *trusted_cert,
    bool verify_peer,
    const char *sni,
    const char *expected_alpn,
    bool exchange_http1,
    bool expect_verify_fail) {
    int listen_fd = socket(AF_INET, SOCK_STREAM, 0);
    if (listen_fd < 0) {
        return SLIME_TLS_ERR_IO;
    }
    struct sockaddr_in addr;
    memset(&addr, 0, sizeof(addr));
    addr.sin_family = AF_INET;
    addr.sin_addr.s_addr = htonl(0x7f000001u);
    addr.sin_port = 0;
    socklen_t alen = (socklen_t)sizeof(addr);
    if (bind(listen_fd, (struct sockaddr *)&addr, sizeof(addr)) != 0
        || listen(listen_fd, 1) != 0
        || getsockname(listen_fd, (struct sockaddr *)&addr, &alen) != 0) {
        close(listen_fd);
        return SLIME_TLS_ERR_IO;
    }

    tls_srv_args_t srv_args = {
        listen_fd,
        srv_ctx,
        expect_verify_fail,
        expected_alpn,
        exchange_http1,
        SLIME_TLS_ERR_IO
    };
    int rc = SLIME_TLS_ERR_IO;
    SSL_CTX *cli_ctx = SSL_CTX_new(TLS_client_method());
    SSL *ssl = NULL;
    int cli_fd = socket(AF_INET, SOCK_STREAM, 0);
    bool thread_started = false;
    pthread_t srv_thread;
    if (!cli_ctx || cli_fd < 0) {
        goto cleanup;
    }
    disable_sigpipe(cli_fd);
    if (SSL_CTX_set_min_proto_version(cli_ctx, TLS1_3_VERSION) != 1
        || SSL_CTX_set_max_proto_version(cli_ctx, TLS1_3_VERSION) != 1
        || SSL_CTX_set_alpn_protos(cli_ctx, client_alpn, client_alpn_len) != 0) {
        goto cleanup;
    }
    if (verify_peer) {
        SSL_CTX_set_verify(cli_ctx, SSL_VERIFY_PEER, NULL);
        if (trusted_cert) {
            X509_STORE *store = SSL_CTX_get_cert_store(cli_ctx);
            if (!store || X509_STORE_add_cert(store, trusted_cert) != 1) {
                goto cleanup;
            }
        }
    } else {
        SSL_CTX_set_verify(cli_ctx, SSL_VERIFY_NONE, NULL);
    }

    /* Queue the TCP connection in the listen backlog before spawning srv_thread
       so early client setup failures never deadlock pthread_join. */
    if (connect(cli_fd, (struct sockaddr *)&addr, sizeof(addr)) != 0) {
        goto cleanup;
    }
    if (pthread_create(&srv_thread, NULL, tls_server_thread, &srv_args) != 0) {
        goto cleanup;
    }
    thread_started = true;
    ssl = SSL_new(cli_ctx);
    if (!ssl || SSL_set_fd(ssl, cli_fd) != 1) {
        goto cleanup;
    }
    if (sni && sni[0] != '\0') {
        if (SSL_set_tlsext_host_name(ssl, sni) != 1) {
            goto cleanup;
        }
        if (verify_peer) {
            X509_VERIFY_PARAM *param = SSL_get0_param(ssl);
            if (!param || X509_VERIFY_PARAM_set1_host(param, sni, 0) != 1) {
                goto cleanup;
            }
        }
    }

    int hs = SSL_connect(ssl);
    if (expect_verify_fail) {
        rc = (hs <= 0 && SSL_get_verify_result(ssl) != X509_V_OK)
            ? SLIME_TLS_OK
            : SLIME_TLS_ERR_VERIFY;
        goto cleanup;
    }
    if (hs != 1 || SSL_version(ssl) != TLS1_3_VERSION) {
        rc = SLIME_TLS_ERR_VERIFY;
        goto cleanup;
    }
    if (verify_peer && SSL_get_verify_result(ssl) != X509_V_OK) {
        rc = SLIME_TLS_ERR_VERIFY;
        goto cleanup;
    }

    const unsigned char *alpn = NULL;
    unsigned int alpn_len = 0;
    SSL_get0_alpn_selected(ssl, &alpn, &alpn_len);
    size_t exp_len = strlen(expected_alpn);
    if (!alpn || alpn_len != exp_len || memcmp(alpn, expected_alpn, exp_len) != 0) {
        rc = SLIME_TLS_ERR_VERIFY;
        goto cleanup;
    }

    if (exchange_http1) {
        if (!ssl_write_all(ssl, SLIME_HEALTH_REQ, sizeof(SLIME_HEALTH_REQ) - 1)) {
            goto cleanup;
        }
        char resp[512];
        size_t total = 0;
        while (total < sizeof(resp) - 1) {
            int n = SSL_read(ssl, resp + total, (int)(sizeof(resp) - 1 - total));
            if (n <= 0) {
                break;
            }
            total += (size_t)n;
        }
        resp[total] = '\0';
        const char body[] = "{\"ok\":true}";
        size_t body_len = sizeof(body) - 1;
        if (strncmp(resp, "HTTP/1.1 200 OK\r\n", 17) != 0
            || total < body_len
            || memcmp(resp + total - body_len, body, body_len) != 0) {
            rc = SLIME_TLS_ERR_BAD_RECORD;
            goto cleanup;
        }
    }

    (void)SSL_shutdown(ssl);
    rc = SLIME_TLS_OK;

cleanup:
    if (ssl) {
        SSL_free(ssl);
    }
    if (cli_fd >= 0) {
        close(cli_fd);
    }
    if (cli_ctx) {
        SSL_CTX_free(cli_ctx);
    }
    if (thread_started) {
        (void)pthread_join(srv_thread, NULL);
    }
    close(listen_fd);
    return rc == SLIME_TLS_OK ? srv_args.result : rc;
}
#endif /* SLIME_USE_OPENSSL && !_WIN32 */

int slime_tls_openssl_loopback_https_test(void) {
#if defined(SLIME_USE_OPENSSL)
    EVP_PKEY *pkey = NULL;
    X509 *cert = NULL;
    int rc = generate_ephemeral_cert(&pkey, &cert);
    if (rc != SLIME_TLS_OK) {
        return rc;
    }

    SSL_CTX *srv_ctx = SSL_CTX_new(TLS_server_method());
    if (!srv_ctx
        || SSL_CTX_set_min_proto_version(srv_ctx, TLS1_3_VERSION) != 1
        || SSL_CTX_set_max_proto_version(srv_ctx, TLS1_3_VERSION) != 1
        || SSL_CTX_use_certificate(srv_ctx, cert) != 1
        || SSL_CTX_use_PrivateKey(srv_ctx, pkey) != 1
        || SSL_CTX_check_private_key(srv_ctx) != 1) {
        if (srv_ctx) {
            SSL_CTX_free(srv_ctx);
        }
        X509_free(cert);
        EVP_PKEY_free(pkey);
        return SLIME_TLS_ERR_IO;
    }
    SSL_CTX_set_alpn_select_cb(srv_ctx, select_server_alpn, NULL);

    /* 1. Trusted TLS 1.3 + ALPN http/1.1 + HTTPS GET /health -> 200 {"ok":true}. */
    rc = run_openssl_loopback_case(
        srv_ctx, SLIME_ALPN_HTTP1, (unsigned int)sizeof(SLIME_ALPN_HTTP1),
        cert, true, "localhost", "http/1.1", true, false);
    /* 2. Trusted TLS 1.3 + ALPN server preference negotiates h2. */
    if (rc == SLIME_TLS_OK) {
        rc = run_openssl_loopback_case(
            srv_ctx, SLIME_ALPN_SERVER, (unsigned int)sizeof(SLIME_ALPN_SERVER),
            cert, true, "localhost", "h2", false, false);
    }
    /* 3. Untrusted self-signed cert must be rejected when verify_peer=true. */
    if (rc == SLIME_TLS_OK) {
        rc = run_openssl_loopback_case(
            srv_ctx, SLIME_ALPN_HTTP1, (unsigned int)sizeof(SLIME_ALPN_HTTP1),
            NULL, true, "localhost", "http/1.1", false, true);
    }
    /* 4. Hostname mismatch must be rejected even when the cert is trusted. */
    if (rc == SLIME_TLS_OK) {
        rc = run_openssl_loopback_case(
            srv_ctx, SLIME_ALPN_HTTP1, (unsigned int)sizeof(SLIME_ALPN_HTTP1),
            cert, true, "wrong.example.com", "http/1.1", false, true);
    }

    SSL_CTX_free(srv_ctx);
    X509_free(cert);
    EVP_PKEY_free(pkey);
    return rc;
#else
    return SLIME_TLS_ERR_UNSUPPORTED;
#endif
}

/* ========================================================================= */
/* Production OpenSSL TLS 1.2/1.3 Server & Client API with Live Cert Rotate  */
/* ========================================================================= */

#if defined(SLIME_USE_OPENSSL)

#include <errno.h>
#include <openssl/bn.h>
#include <sys/time.h>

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
};

static int encode_alpn_csv(const char *csv, unsigned char *out, unsigned int cap, unsigned int *out_len) {
    *out_len = 0;
    if (!csv || csv[0] == '\0') {
        return SLIME_TLS_OK;
    }
    unsigned int pos = 0;
    const char *p = csv;
    while (*p != '\0') {
        while (*p == ',' || *p == ' ') {
            p++;
        }
        if (*p == '\0') {
            break;
        }
        const char *start = p;
        while (*p != '\0' && *p != ',' && *p != ' ') {
            p++;
        }
        size_t len = (size_t)(p - start);
        if (len == 0 || len > 31 || pos + 1 + len > cap) {
            return SLIME_TLS_ERR_INVAL;
        }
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
    if (!srv || srv->alpn_wire_len == 0) {
        return SSL_TLSEXT_ERR_NOACK;
    }
    unsigned char *selected = NULL;
    if (SSL_select_next_proto(
            &selected, outlen, srv->alpn_wire, srv->alpn_wire_len, in, inlen)
        != OPENSSL_NPN_NEGOTIATED) {
        return SSL_TLSEXT_ERR_NOACK;
    }
    *out = selected;
    return SSL_TLSEXT_ERR_OK;
}

static void set_sock_timeo(int fd, int optname, uint32_t timeout_ms) {
#if defined(_WIN32)
    DWORD ms = (DWORD)timeout_ms;
    int rc = setsockopt(fd, SOL_SOCKET, optname, (const void *)&ms, (socklen_t)sizeof(ms));
    DBG_TLS("set_sock_timeo fd=%d opt=%d ms=%u rc=%d errno=%d wsa=%d\n", fd, optname, (unsigned)timeout_ms, rc, errno, WSAGetLastError());
#else
    struct timeval tv;
    tv.tv_sec = (time_t)(timeout_ms / 1000U);
    tv.tv_usec = (suseconds_t)((timeout_ms % 1000U) * 1000U);
    (void)setsockopt(fd, SOL_SOCKET, optname, &tv, (socklen_t)sizeof(tv));
#endif
}

static void apply_socket_timeout(int fd, uint32_t timeout_ms) {
    if (timeout_ms == 0) {
        return;
    }
    set_sock_timeo(fd, SO_RCVTIMEO, timeout_ms);
    set_sock_timeo(fd, SO_SNDTIMEO, timeout_ms);
}

static int build_server_ssl_ctx(
    const char *cert_pem_path,
    const char *key_pem_path,
    uint16_t min_version,
    slime_tls_server_ctx_t *owner,
    SSL_CTX **out_ssl_ctx) {
    if (!cert_pem_path || !key_pem_path || !out_ssl_ctx) {
        return SLIME_TLS_ERR_INVAL;
    }
    SSL_CTX *ctx = SSL_CTX_new(TLS_server_method());
    if (!ctx) {
        return SLIME_TLS_ERR_IO;
    }
    int ossl_min = (min_version == 0x0303U) ? TLS1_2_VERSION : TLS1_3_VERSION;
    if (SSL_CTX_set_min_proto_version(ctx, ossl_min) != 1
        || SSL_CTX_set_max_proto_version(ctx, TLS1_3_VERSION) != 1
        || SSL_CTX_use_certificate_chain_file(ctx, cert_pem_path) != 1
        || SSL_CTX_use_PrivateKey_file(ctx, key_pem_path, SSL_FILETYPE_PEM) != 1) {
        SSL_CTX_free(ctx);
        return SLIME_TLS_ERR_VERIFY;
    }
    if (SSL_CTX_check_private_key(ctx) != 1) {
        SSL_CTX_free(ctx);
        return SLIME_TLS_ERR_VERIFY;
    }
    if (owner->alpn_wire_len > 0) {
        SSL_CTX_set_alpn_select_cb(ctx, select_dynamic_alpn, owner);
    }
    *out_ssl_ctx = ctx;
    return SLIME_TLS_OK;
}

int slime_tls_server_ctx_create(
    const char *cert_pem_path,
    const char *key_pem_path,
    uint16_t min_version,
    const char *alpn_csv,
    slime_tls_server_ctx_t **out_ctx) {
    if (!cert_pem_path || !key_pem_path || !out_ctx) {
        return SLIME_TLS_ERR_INVAL;
    }
    if (min_version != 0 && min_version != 0x0303U && min_version != 0x0304U) {
        return SLIME_TLS_ERR_INVAL;
    }
    slime_tls_server_ctx_t *srv = (slime_tls_server_ctx_t *)calloc(1, sizeof(*srv));
    if (!srv) {
        return SLIME_TLS_ERR_IO;
    }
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
    if (!ctx || !cert_pem_path || !key_pem_path) {
        return SLIME_TLS_ERR_INVAL;
    }
    SSL_CTX *next = NULL;
    int rc = build_server_ssl_ctx(cert_pem_path, key_pem_path, ctx->min_version, ctx, &next);
    if (rc != SLIME_TLS_OK) {
        /* Old valid SSL_CTX stays active untouched on failed rotation. */
        return rc;
    }
    pthread_rwlock_wrlock(&ctx->lock);
    SSL_CTX *old = ctx->active;
    ctx->active = next;
    ctx->epoch++;
    pthread_rwlock_unlock(&ctx->lock);
    if (old) {
        SSL_CTX_free(old);
    }
    return SLIME_TLS_OK;
}

uint64_t slime_tls_server_ctx_epoch(const slime_tls_server_ctx_t *ctx) {
    if (!ctx) {
        return 0;
    }
    pthread_rwlock_rdlock(&((slime_tls_server_ctx_t *)ctx)->lock);
    uint64_t ep = ctx->epoch;
    pthread_rwlock_unlock(&((slime_tls_server_ctx_t *)ctx)->lock);
    return ep;
}

void slime_tls_server_ctx_destroy(slime_tls_server_ctx_t *ctx) {
    if (!ctx) {
        return;
    }
    if (ctx->active) {
        SSL_CTX_free(ctx->active);
    }
    pthread_rwlock_destroy(&ctx->lock);
    free(ctx);
}

int slime_tls_client_ctx_create(
    const char *ca_pem_path,
    bool use_system_roots,
    uint16_t min_version,
    const char *alpn_csv,
    slime_tls_client_ctx_t **out_ctx) {
    if (!out_ctx) {
        return SLIME_TLS_ERR_INVAL;
    }
    if ((!ca_pem_path || ca_pem_path[0] == '\0') && !use_system_roots) {
        /* Explicit trust roots are mandatory; verification can never be disabled. */
        return SLIME_TLS_ERR_INVAL;
    }
    if (min_version != 0 && min_version != 0x0303U && min_version != 0x0304U) {
        return SLIME_TLS_ERR_INVAL;
    }
    SSL_CTX *ctx = SSL_CTX_new(TLS_client_method());
    if (!ctx) {
        return SLIME_TLS_ERR_IO;
    }
    int ossl_min = (min_version == 0x0303U) ? TLS1_2_VERSION : TLS1_3_VERSION;
    if (SSL_CTX_set_min_proto_version(ctx, ossl_min) != 1
        || SSL_CTX_set_max_proto_version(ctx, TLS1_3_VERSION) != 1) {
        SSL_CTX_free(ctx);
        return SLIME_TLS_ERR_IO;
    }
    SSL_CTX_set_verify(ctx, SSL_VERIFY_PEER, NULL);
    if (use_system_roots && SSL_CTX_set_default_verify_paths(ctx) != 1) {
        SSL_CTX_free(ctx);
        return SLIME_TLS_ERR_VERIFY;
    }
    if (ca_pem_path && ca_pem_path[0] != '\0'
        && SSL_CTX_load_verify_locations(ctx, ca_pem_path, NULL) != 1) {
        SSL_CTX_free(ctx);
        return SLIME_TLS_ERR_VERIFY;
    }
    unsigned char wire[128];
    unsigned int wire_len = 0;
    if (encode_alpn_csv(alpn_csv, wire, (unsigned int)sizeof(wire), &wire_len) != SLIME_TLS_OK) {
        SSL_CTX_free(ctx);
        return SLIME_TLS_ERR_INVAL;
    }
    if (wire_len > 0 && SSL_CTX_set_alpn_protos(ctx, wire, wire_len) != 0) {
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
    if (!ctx) {
        return;
    }
    if (ctx->ctx) {
        SSL_CTX_free(ctx->ctx);
    }
    free(ctx);
}

int slime_tls_accept_fd(
    slime_tls_server_ctx_t *ctx,
    int fd,
    uint32_t timeout_ms,
    slime_tls_conn_t **out_conn) {
    if (!ctx || fd < 0 || !out_conn) {
        return SLIME_TLS_ERR_INVAL;
    }
    disable_sigpipe(fd);
    apply_socket_timeout(fd, timeout_ms);
    pthread_rwlock_rdlock(&ctx->lock);
    SSL *ssl = SSL_new(ctx->active);
    pthread_rwlock_unlock(&ctx->lock);
    if (!ssl) {
        return SLIME_TLS_ERR_IO;
    }
    if (SSL_set_fd(ssl, fd) != 1 || SSL_accept(ssl) != 1) {
        SSL_free(ssl);
        return SLIME_TLS_ERR_VERIFY;
    }
    slime_tls_conn_t *conn = (slime_tls_conn_t *)calloc(1, sizeof(*conn));
    if (!conn) {
        SSL_free(ssl);
        return SLIME_TLS_ERR_IO;
    }
    conn->ssl = ssl;
    conn->fd = fd;
    *out_conn = conn;
    return SLIME_TLS_OK;
}

int slime_tls_connect_fd(
    slime_tls_client_ctx_t *ctx,
    int fd,
    const char *server_name,
    uint32_t timeout_ms,
    slime_tls_conn_t **out_conn,
    long *out_verify_code) {
    if (out_verify_code) {
        *out_verify_code = 0;
    }
    if (!ctx || fd < 0 || !server_name || server_name[0] == '\0' || !out_conn) {
        return SLIME_TLS_ERR_INVAL;
    }
    disable_sigpipe(fd);
    apply_socket_timeout(fd, timeout_ms);
    SSL *ssl = SSL_new(ctx->ctx);
    if (!ssl || SSL_set_fd(ssl, fd) != 1) {
        if (ssl) {
            SSL_free(ssl);
        }
        return SLIME_TLS_ERR_IO;
    }
    char host_buf[256];
    const char *verify_name = server_name;
    size_t sn_len = strlen(server_name);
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
        if (SSL_set_tlsext_host_name(ssl, verify_name) != 1) {
            SSL_free(ssl);
            return SLIME_TLS_ERR_INVAL;
        }
        X509_VERIFY_PARAM_set_hostflags(param, X509_CHECK_FLAG_NO_PARTIAL_WILDCARDS);
        if (X509_VERIFY_PARAM_set1_host(param, verify_name, 0) != 1) {
            SSL_free(ssl);
            return SLIME_TLS_ERR_INVAL;
        }
    }
    DBG_TLS("connect_fd pre fd=%d timeout=%u\n", fd, (unsigned)timeout_ms);
    int hs = SSL_connect(ssl);
    DBG_TLS("connect_fd ret=%d errno=%d wsa=%d\n", hs, errno, WSAGetLastError());
    long vr = SSL_get_verify_result(ssl);
    if (out_verify_code) {
        *out_verify_code = vr;
    }
    if (hs != 1 || vr != X509_V_OK) {
        SSL_free(ssl);
        return SLIME_TLS_ERR_VERIFY;
    }
    slime_tls_conn_t *conn = (slime_tls_conn_t *)calloc(1, sizeof(*conn));
    if (!conn) {
        SSL_free(ssl);
        return SLIME_TLS_ERR_IO;
    }
    conn->ssl = ssl;
    conn->fd = fd;
    *out_conn = conn;
    return SLIME_TLS_OK;
}

int slime_tls_conn_set_timeouts(slime_tls_conn_t *conn, uint32_t read_timeout_ms, uint32_t write_timeout_ms) {
    DBG_TLS("set_timeouts conn=%p fd=%d r=%u w=%u\n", (void*)conn, conn ? conn->fd : -2, (unsigned)read_timeout_ms, (unsigned)write_timeout_ms);
    if (!conn || conn->fd < 0) {
        return SLIME_TLS_ERR_INVAL;
    }
    set_sock_timeo(conn->fd, SO_RCVTIMEO, read_timeout_ms);
    set_sock_timeo(conn->fd, SO_SNDTIMEO, write_timeout_ms);
    return SLIME_TLS_OK;
}

int slime_tls_conn_read(slime_tls_conn_t *conn, uint8_t *buf, size_t cap, size_t *out_read) {
    if (!conn || !out_read || (cap > 0 && !buf)) {
        return SLIME_TLS_ERR_INVAL;
    }
    *out_read = 0;
    if (cap == 0) {
        return SLIME_TLS_OK;
    }
    int req = (cap > (size_t)0x7fffffffU) ? 0x7fffffff : (int)cap;
    errno = 0;
    ERR_clear_error();
#if defined(_WIN32)
    WSASetLastError(0);
#endif
    DBG_TLS("read pre fd=%d cap=%d\n", conn->fd, req);
    int n = SSL_read(conn->ssl, buf, req);
    DBG_TLS("read ret=%d errno=%d wsa=%d\n", n, errno, WSAGetLastError());
    if (n > 0) {
        *out_read = (size_t)n;
        return SLIME_TLS_OK;
    }
    int saved_errno = errno;
#if defined(_WIN32)
    int saved_wsa = WSAGetLastError();
#endif
    int err = SSL_get_error(conn->ssl, n);
    DBG_TLS("read ssl_err=%d saved_errno=%d saved_wsa=%d\n", err, saved_errno, saved_wsa);
    if (err == SSL_ERROR_ZERO_RETURN) {
        *out_read = 0;
        return SLIME_TLS_OK;
    }
#ifdef SSL_R_UNEXPECTED_EOF_WHILE_READING
    /* OpenSSL 3 reports peers closing TCP FIN without close_notify as SSL_R_UNEXPECTED_EOF_WHILE_READING.
     * Surface EOF (0 bytes) so Http.parse_response_eof accepts close-delimited responses while still
     * rejecting truncated Content-Length / chunked bodies as Malformed. */
    if (err == SSL_ERROR_SSL
        && ERR_GET_REASON(ERR_peek_last_error()) == SSL_R_UNEXPECTED_EOF_WHILE_READING) {
        ERR_clear_error();
        *out_read = 0;
        return SLIME_TLS_OK;
    }
#endif
    if ((err == SSL_ERROR_SYSCALL || err == SSL_ERROR_WANT_READ || err == SSL_ERROR_WANT_WRITE)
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

int slime_tls_conn_write(slime_tls_conn_t *conn, const uint8_t *buf, size_t len, size_t *out_written) {
    if (!conn || !out_written || (len > 0 && !buf)) {
        return SLIME_TLS_ERR_INVAL;
    }
    *out_written = 0;
    if (len == 0) {
        return SLIME_TLS_OK;
    }
    int req = (len > (size_t)0x7fffffffU) ? 0x7fffffff : (int)len;
    errno = 0;
#if defined(_WIN32)
    WSASetLastError(0);
#endif
    int n = SSL_write(conn->ssl, buf, req);
    if (n > 0) {
        *out_written = (size_t)n;
        return SLIME_TLS_OK;
    }
    int saved_errno = errno;
#if defined(_WIN32)
    int saved_wsa = WSAGetLastError();
#endif
    int err = SSL_get_error(conn->ssl, n);
    if ((err == SSL_ERROR_SYSCALL || err == SSL_ERROR_WANT_READ || err == SSL_ERROR_WANT_WRITE)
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

int slime_tls_conn_shutdown(slime_tls_conn_t *conn) {
    if (!conn) {
        return SLIME_TLS_ERR_INVAL;
    }
    (void)SSL_shutdown(conn->ssl);
    return SLIME_TLS_OK;
}

uint16_t slime_tls_conn_version(const slime_tls_conn_t *conn) {
    if (!conn) {
        return 0;
    }
    int v = SSL_version(conn->ssl);
    if (v == TLS1_3_VERSION) {
        return 0x0304U;
    }
    if (v == TLS1_2_VERSION) {
        return 0x0303U;
    }
    return (uint16_t)v;
}

int slime_tls_conn_alpn(const slime_tls_conn_t *conn, char *buf, size_t cap) {
    if (!conn || !buf || cap == 0) {
        return SLIME_TLS_ERR_INVAL;
    }
    const unsigned char *alpn = NULL;
    unsigned int len = 0;
    SSL_get0_alpn_selected(conn->ssl, &alpn, &len);
    if (!alpn || len == 0) {
        buf[0] = '\0';
        return SLIME_TLS_OK;
    }
    if ((size_t)len + 1 > cap) {
        return SLIME_TLS_ERR_INVAL;
    }
    memcpy(buf, alpn, len);
    buf[len] = '\0';
    return SLIME_TLS_OK;
}

int slime_tls_conn_peer_cert_serial_hex(const slime_tls_conn_t *conn, char *buf, size_t cap) {
    if (!conn || !buf || cap < 2) {
        return SLIME_TLS_ERR_INVAL;
    }
    X509 *cert = SSL_get1_peer_certificate(conn->ssl);
    if (!cert) {
        return SLIME_TLS_ERR_VERIFY;
    }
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
    if (bn) {
        BN_free(bn);
    }
    X509_free(cert);
    return rc;
}

void slime_tls_conn_destroy(slime_tls_conn_t *conn) {
    DBG_TLS("conn_destroy conn=%p\n", (void*)conn);
    if (!conn) {
        return;
    }
    if (conn->ssl) {
        SSL_free(conn->ssl);
    }
    free(conn);
}

#else /* !SLIME_USE_OPENSSL */

int slime_tls_server_ctx_create(const char *a, const char *b, uint16_t c, const char *d, slime_tls_server_ctx_t **e) {
    (void)a; (void)b; (void)c; (void)d; (void)e;
    return SLIME_TLS_ERR_UNSUPPORTED;
}
int slime_tls_server_ctx_rotate(slime_tls_server_ctx_t *a, const char *b, const char *c) {
    (void)a; (void)b; (void)c;
    return SLIME_TLS_ERR_UNSUPPORTED;
}
uint64_t slime_tls_server_ctx_epoch(const slime_tls_server_ctx_t *a) { (void)a; return 0; }
void slime_tls_server_ctx_destroy(slime_tls_server_ctx_t *a) { (void)a; }
int slime_tls_client_ctx_create(const char *a, bool b, uint16_t c, const char *d, slime_tls_client_ctx_t **e) {
    (void)a; (void)b; (void)c; (void)d; (void)e;
    return SLIME_TLS_ERR_UNSUPPORTED;
}
void slime_tls_client_ctx_destroy(slime_tls_client_ctx_t *a) { (void)a; }
int slime_tls_accept_fd(slime_tls_server_ctx_t *a, int b, uint32_t c, slime_tls_conn_t **d) {
    (void)a; (void)b; (void)c; (void)d;
    return SLIME_TLS_ERR_UNSUPPORTED;
}
int slime_tls_connect_fd(slime_tls_client_ctx_t *a, int b, const char *c, uint32_t d, slime_tls_conn_t **e, long *f) {
    (void)a; (void)b; (void)c; (void)d; (void)e; (void)f;
    return SLIME_TLS_ERR_UNSUPPORTED;
}
int slime_tls_conn_read(slime_tls_conn_t *a, uint8_t *b, size_t c, size_t *d) {
    (void)a; (void)b; (void)c; (void)d;
    return SLIME_TLS_ERR_UNSUPPORTED;
}
int slime_tls_conn_write(slime_tls_conn_t *a, const uint8_t *b, size_t c, size_t *d) {
    (void)a; (void)b; (void)c; (void)d;
    return SLIME_TLS_ERR_UNSUPPORTED;
}
int slime_tls_conn_set_timeouts(slime_tls_conn_t *a, uint32_t b, uint32_t c) {
    (void)a; (void)b; (void)c;
    return SLIME_TLS_ERR_UNSUPPORTED;
}
int slime_tls_conn_shutdown(slime_tls_conn_t *a) { (void)a; return SLIME_TLS_ERR_UNSUPPORTED; }
uint16_t slime_tls_conn_version(const slime_tls_conn_t *a) { (void)a; return 0; }
int slime_tls_conn_alpn(const slime_tls_conn_t *a, char *b, size_t c) {
    (void)a; (void)b; (void)c;
    return SLIME_TLS_ERR_UNSUPPORTED;
}
int slime_tls_conn_peer_cert_serial_hex(const slime_tls_conn_t *a, char *b, size_t c) {
    (void)a; (void)b; (void)c;
    return SLIME_TLS_ERR_UNSUPPORTED;
}
void slime_tls_conn_destroy(slime_tls_conn_t *a) { (void)a; }

#endif /* SLIME_USE_OPENSSL */
