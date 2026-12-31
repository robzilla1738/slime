/* C01 PR-2a proof test covering previously untested slime-rt-tls exports:
 * slime_cap_tls_tlsserverctx_rotate, slime_cap_tls_tlsstream_shutdown,
 * slime_tls_conn_alpn, and slime_tls_conn_set_timeouts. */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include "../slime_tls.h"

#include <assert.h>
#include <errno.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <unistd.h>

#ifdef SLIME_USE_OPENSSL
#include <openssl/evp.h>
#include <openssl/pem.h>
#include <openssl/x509.h>
#include <openssl/x509v3.h>
#endif

extern int32_t slime_cap_tls_server_ctx(
    const uint8_t *cert, uint64_t cert_len,
    const uint8_t *key, uint64_t key_len,
    uint32_t min_version, const uint8_t *alpn_csv, uint64_t alpn_len, uint64_t *out_h);
extern int32_t slime_cap_tls_tlsserverctx_rotate(
    uint64_t h, const uint8_t *cert, uint64_t cert_len, const uint8_t *key, uint64_t key_len);
extern uint64_t slime_cap_tls_tlsserverctx_epoch(uint64_t h);
extern int32_t slime_cap_tls_tlsserverctx_accept(
    uint64_t ctx_h, uint64_t net_stream, uint32_t timeout_ms, uint64_t *out_h);
extern int32_t slime_cap_tls_tlsserverctx_free(uint64_t h);
extern int32_t slime_cap_tls_client_ctx(
    const uint8_t *ca, uint64_t ca_len, uint8_t use_system_roots,
    uint32_t min_version, const uint8_t *alpn_csv, uint64_t alpn_len, uint64_t *out_h);
extern int32_t slime_cap_tls_tlsclientctx_connect(
    uint64_t ctx_h, uint64_t net_stream, const uint8_t *server_name, uint64_t sni_len,
    uint32_t timeout_ms, uint64_t *out_h);
extern int32_t slime_cap_tls_tlsclientctx_free(uint64_t h);
extern int32_t slime_cap_tls_tlsstream_read(uint64_t h, uint8_t *buf, uint64_t cap, uint64_t *out_n);
extern int32_t slime_cap_tls_tlsstream_write(uint64_t h, const uint8_t *buf, uint64_t len, uint64_t *out_n);
extern int32_t slime_cap_tls_tlsstream_shutdown(uint64_t h);
extern int32_t slime_cap_tls_tlsstream_close(uint64_t h);

/* Test-only net handle bridge mapping synthetic handle (fd + 1000) to socketpair fd. */
int slime_cap_net_internal_stream_fd(uint64_t h) {
    return (h >= 1000u) ? (int)(h - 1000u) : -1;
}
uint32_t slime_cap_net_tcpstream_close(uint64_t h) {
    int fd = slime_cap_net_internal_stream_fd(h);
    if (fd >= 0) close(fd);
    return 0u;
}

#ifdef SLIME_USE_OPENSSL
static void write_self_signed(const char *cert_path, const char *key_path, long serial) {
    EVP_PKEY *pkey = EVP_PKEY_Q_keygen(NULL, NULL, "EC", "P-256");
    assert(pkey);
    X509 *cert = X509_new();
    assert(cert);
    assert(X509_set_version(cert, 2) == 1);
    assert(ASN1_INTEGER_set(X509_get_serialNumber(cert), serial) == 1);
    X509_gmtime_adj(X509_getm_notBefore(cert), -60);
    X509_gmtime_adj(X509_getm_notAfter(cert), 3600);
    assert(X509_set_pubkey(cert, pkey) == 1);
    X509_NAME *name = X509_NAME_new();
    assert(name);
    assert(X509_NAME_add_entry_by_txt(
        name, "CN", MBSTRING_ASC, (const unsigned char *)"localhost", -1, -1, 0) == 1);
    assert(X509_set_subject_name(cert, name) == 1);
    assert(X509_set_issuer_name(cert, name) == 1);
    X509_NAME_free(name);
    X509V3_CTX ctx;
    X509V3_set_ctx_nodb(&ctx);
    X509V3_set_ctx(&ctx, cert, cert, NULL, NULL, 0);
    X509_EXTENSION *san = X509V3_EXT_conf_nid(NULL, &ctx, NID_subject_alt_name, "DNS:localhost");
    assert(san && X509_add_ext(cert, san, -1) == 1);
    X509_EXTENSION_free(san);
    X509_EXTENSION *bc = X509V3_EXT_conf_nid(NULL, &ctx, NID_basic_constraints, "critical,CA:TRUE");
    assert(bc && X509_add_ext(cert, bc, -1) == 1);
    X509_EXTENSION_free(bc);
    assert(X509_sign(cert, pkey, EVP_sha256()) > 0);
    FILE *cf = fopen(cert_path, "wb");
    FILE *kf = fopen(key_path, "wb");
    assert(cf && kf);
    assert(PEM_write_X509(cf, cert) == 1);
    assert(PEM_write_PrivateKey(kf, pkey, NULL, NULL, 0, NULL, NULL) == 1);
    fclose(cf);
    fclose(kf);
    X509_free(cert);
    EVP_PKEY_free(pkey);
}

typedef struct {
    slime_tls_server_ctx_t *srv;
    int fd;
    slime_tls_conn_t *conn;
    int rc;
} raw_accept_t;

static void *raw_accept_fn(void *arg) {
    raw_accept_t *a = (raw_accept_t *)arg;
    a->rc = slime_tls_accept_fd(a->srv, a->fd, 2000u, &a->conn);
    return NULL;
}

typedef struct {
    uint64_t srv_h;
    uint64_t net_h;
    uint64_t stm_h;
    int32_t rc;
} cap_accept_t;

static void *cap_accept_fn(void *arg) {
    cap_accept_t *a = (cap_accept_t *)arg;
    a->rc = slime_cap_tls_tlsserverctx_accept(a->srv_h, a->net_h, 2000u, &a->stm_h);
    return NULL;
}
#endif

int main(void) {
    /* Invalid-handle / NULL-arg guards work with or without OpenSSL. */
    assert(slime_cap_tls_tlsserverctx_rotate(0, NULL, 0, NULL, 0) == SLIME_TLS_ERR_INVAL);
    assert(slime_cap_tls_tlsstream_write(0, (const uint8_t *)"x", 1, NULL) == SLIME_TLS_ERR_INVAL);
    assert(slime_cap_tls_tlsstream_read(0, NULL, 0, NULL) == SLIME_TLS_ERR_INVAL);
    assert(slime_cap_tls_tlsstream_shutdown(0) == SLIME_TLS_ERR_INVAL);
    char abuf[8];
    assert(slime_tls_conn_alpn(NULL, abuf, sizeof(abuf)) != SLIME_TLS_OK);
    assert(slime_tls_conn_set_timeouts(NULL, 50, 50) != SLIME_TLS_OK);

#ifdef SLIME_USE_OPENSSL
    char c1[64], k1[64], c2[64], k2[64];
    snprintf(c1, sizeof(c1), "/tmp/c01_tls_c1_%d.pem", (int)getpid());
    snprintf(k1, sizeof(k1), "/tmp/c01_tls_k1_%d.pem", (int)getpid());
    snprintf(c2, sizeof(c2), "/tmp/c01_tls_c2_%d.pem", (int)getpid());
    snprintf(k2, sizeof(k2), "/tmp/c01_tls_k2_%d.pem", (int)getpid());
    write_self_signed(c1, k1, 1);
    write_self_signed(c2, k2, 2);

    /* 1. slime_cap_tls_tlsserverctx_rotate: bad inputs rejected, valid rotation bumps epoch. */
    uint64_t srv = 0, cli = 0;
    assert(slime_cap_tls_server_ctx(
        (const uint8_t *)c1, strlen(c1), (const uint8_t *)k1, strlen(k1),
        0x0304u, (const uint8_t *)"h2,http/1.1", 11, &srv) == SLIME_TLS_OK);
    uint64_t ep0 = slime_cap_tls_tlsserverctx_epoch(srv);
    assert(ep0 >= 1u);
    assert(slime_cap_tls_tlsserverctx_rotate(srv, (const uint8_t *)"/no/such/cert", 13, (const uint8_t *)k2, strlen(k2)) != SLIME_TLS_OK);
    assert(slime_cap_tls_tlsserverctx_epoch(srv) == ep0);
    const uint8_t nul_cert[] = "a.pem\0b.pem";
    assert(slime_cap_tls_tlsserverctx_rotate(srv, nul_cert, sizeof(nul_cert) - 1, (const uint8_t *)k2, strlen(k2)) == SLIME_TLS_ERR_INVAL);
    assert(slime_cap_tls_tlsserverctx_rotate(srv, (const uint8_t *)c2, strlen(c2), (const uint8_t *)k2, strlen(k2)) == SLIME_TLS_OK);
    assert(slime_cap_tls_tlsserverctx_epoch(srv) == ep0 + 1u);

    /* 2. slime_cap_tls_tlsstream_{write,read,shutdown} on real TLS 1.3 pair + post-close guards. */
    assert(slime_cap_tls_client_ctx((const uint8_t *)c2, strlen(c2), 0, 0x0304u, (const uint8_t *)"h2", 2, &cli) == SLIME_TLS_OK);
    int sv[2];
    assert(socketpair(AF_UNIX, SOCK_STREAM, 0, sv) == 0);
    cap_accept_t ca = { srv, (uint64_t)(sv[0] + 1000), 0, -99 };
    pthread_t th;
    assert(pthread_create(&th, NULL, cap_accept_fn, &ca) == 0);
    uint64_t cstm = 0;
    assert(slime_cap_tls_tlsclientctx_connect(cli, (uint64_t)(sv[1] + 1000), (const uint8_t *)"localhost", 9, 2000u, &cstm) == SLIME_TLS_OK);
    assert(pthread_join(th, NULL) == 0 && ca.rc == SLIME_TLS_OK);

    const uint8_t msg[] = "c01-tls-roundtrip!";
    uint64_t wn = 0, rn = 0;
    uint8_t buf[32];
    assert(slime_cap_tls_tlsstream_write(cstm, msg, sizeof(msg) - 1, &wn) == SLIME_TLS_OK && wn == sizeof(msg) - 1);
    assert(slime_cap_tls_tlsstream_read(ca.stm_h, buf, sizeof(buf), &rn) == SLIME_TLS_OK);
    assert(rn == sizeof(msg) - 1 && memcmp(buf, msg, sizeof(msg) - 1) == 0);

    assert(slime_cap_tls_tlsstream_shutdown(cstm) == SLIME_TLS_OK);
    assert(slime_cap_tls_tlsstream_close(cstm) == SLIME_TLS_OK);
    assert(slime_cap_tls_tlsstream_close(ca.stm_h) == SLIME_TLS_OK);
    assert(slime_cap_tls_tlsstream_write(cstm, msg, sizeof(msg) - 1, &wn) == SLIME_TLS_ERR_INVAL);
    assert(slime_cap_tls_tlsstream_read(cstm, buf, sizeof(buf), &rn) == SLIME_TLS_ERR_INVAL);
    assert(slime_cap_tls_tlsstream_shutdown(cstm) == SLIME_TLS_ERR_INVAL);
    assert(slime_cap_tls_tlsclientctx_free(cli) == SLIME_TLS_OK);
    assert(slime_cap_tls_tlsserverctx_free(srv) == SLIME_TLS_OK);

    /* 3. Raw slime_tls_conn_alpn + slime_tls_conn_set_timeouts. */
    slime_tls_server_ctx_t *rsrv = NULL;
    slime_tls_client_ctx_t *rcli = NULL;
    assert(slime_tls_server_ctx_create(c1, k1, 0x0304u, "h2,http/1.1", &rsrv) == SLIME_TLS_OK);
    assert(slime_tls_client_ctx_create(c1, false, 0x0304u, "h2", &rcli) == SLIME_TLS_OK);
    assert(socketpair(AF_UNIX, SOCK_STREAM, 0, sv) == 0);
    raw_accept_t ra = { rsrv, sv[0], NULL, -99 };
    assert(pthread_create(&th, NULL, raw_accept_fn, &ra) == 0);
    slime_tls_conn_t *rconn = NULL;
    long vcode = 0;
    assert(slime_tls_connect_fd(rcli, sv[1], "localhost", 2000u, &rconn, &vcode) == SLIME_TLS_OK);
    assert(pthread_join(th, NULL) == 0 && ra.rc == SLIME_TLS_OK);

    assert(slime_tls_conn_alpn(rconn, NULL, 8) == SLIME_TLS_ERR_INVAL);
    assert(slime_tls_conn_alpn(rconn, abuf, 0) == SLIME_TLS_ERR_INVAL);
    assert(slime_tls_conn_alpn(rconn, abuf, 2) == SLIME_TLS_ERR_INVAL); /* needs 3 bytes for "h2\0" */
    assert(slime_tls_conn_alpn(rconn, abuf, sizeof(abuf)) == SLIME_TLS_OK);
    assert(strcmp(abuf, "h2") == 0);

    assert(slime_tls_conn_set_timeouts(rconn, 50u, 50u) == SLIME_TLS_OK);
    uint8_t rbuf[16];
    size_t got = 0;
    int rrc = slime_tls_conn_read(rconn, rbuf, sizeof(rbuf), &got);
    assert(rrc == SLIME_TLS_ERR_TIMEOUT && got == 0u);

    slime_tls_conn_destroy(rconn);
    slime_tls_conn_destroy(ra.conn);
    slime_tls_client_ctx_destroy(rcli);
    slime_tls_server_ctx_destroy(rsrv);
    unlink(c1);
    unlink(k1);
    unlink(c2);
    unlink(k2);
#endif

    printf("ALL c01_cap_tls_proof checks passed.\n");
    return 0;
}
