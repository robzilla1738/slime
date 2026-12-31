/* Proof-first test for S05 slime_cap_tls.c bounds and concurrency safety. */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include "../slime_tls.h"

#include <assert.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <time.h>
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
    uint32_t min_version,
    const uint8_t *alpn_csv, uint64_t alpn_len,
    uint64_t *out_h);
extern int32_t slime_cap_tls_tlsserverctx_accept(
    uint64_t ctx_h, uint64_t net_stream, uint32_t timeout_ms, uint64_t *out_h);
extern int32_t slime_cap_tls_tlsserverctx_free(uint64_t h);
extern int32_t slime_cap_tls_client_ctx(
    const uint8_t *ca, uint64_t ca_len,
    uint8_t use_system_roots,
    uint32_t min_version,
    const uint8_t *alpn_csv, uint64_t alpn_len,
    uint64_t *out_h);
extern int32_t slime_cap_tls_tlsclientctx_connect(
    uint64_t ctx_h, uint64_t net_stream, const uint8_t *server_name, uint64_t sni_len,
    uint32_t timeout_ms, uint64_t *out_h);
extern int32_t slime_cap_tls_tlsclientctx_free(uint64_t h);
extern int32_t slime_cap_tls_tlsstream_read(uint64_t h, uint8_t *buf, uint64_t cap, uint64_t *out_n);
extern int32_t slime_cap_tls_tlsstream_write(uint64_t h, const uint8_t *buf, uint64_t len, uint64_t *out_n);
extern int32_t slime_cap_tls_tlsstream_poll_ready(
    uint64_t h, uint32_t interest, uint64_t deadline_ns, uint32_t *out_events);
extern int32_t slime_cap_tls_tlsstream_close(uint64_t h);
extern uint64_t slime_cap_tls_tlsserverctx_epoch(uint64_t h);
extern uint32_t slime_cap_tls_tlsstream_version(uint64_t h);
extern void slime_cap_tls_tlsstream_alpn(uint64_t h, const uint8_t **out_ptr, uint64_t *out_len);

/* Standalone socketpair handle stub (handles are encoded as fd + 1000). */
int slime_cap_net_internal_stream_fd(uint64_t h) {
    return h >= 1000u ? (int)(h - 1000u) : -1;
}
uint32_t slime_cap_net_tcpstream_close(uint64_t h) {
    if (h >= 1000u) close((int)(h - 1000u));
    return 0u;
}

#ifdef SLIME_USE_OPENSSL
static void write_test_cert(const char *cert_path, const char *key_path) {
    EVP_PKEY *pkey = EVP_PKEY_Q_keygen(NULL, NULL, "EC", "P-256");
    assert(pkey);
    X509 *cert = X509_new();
    assert(cert);
    assert(X509_set_version(cert, 2) == 1);
    assert(ASN1_INTEGER_set(X509_get_serialNumber(cert), 1) == 1);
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
    X509_EXTENSION *ext = X509V3_EXT_conf_nid(NULL, &ctx, NID_subject_alt_name, "DNS:localhost,IP:127.0.0.1");
    assert(ext && X509_add_ext(cert, ext, -1) == 1);
    X509_EXTENSION_free(ext);
    X509_EXTENSION *bc = X509V3_EXT_conf_nid(NULL, &ctx, NID_basic_constraints, "critical,CA:TRUE");
    assert(bc && X509_add_ext(cert, bc, -1) == 1);
    X509_EXTENSION_free(bc);
    assert(X509_sign(cert, pkey, EVP_sha256()) > 0);
    FILE *fc = fopen(cert_path, "wb"), *fk = fopen(key_path, "wb");
    assert(fc && fk);
    assert(PEM_write_X509(fc, cert) == 1);
    assert(PEM_write_PrivateKey(fk, pkey, NULL, NULL, 0, NULL, NULL) == 1);
    fclose(fc); fclose(fk);
    X509_free(cert); EVP_PKEY_free(pkey);
}

typedef struct { uint64_t srv_ctx, net_h; uint64_t tls_h; int rc; } acc_arg_t;
static void *acc_thread(void *p) {
    acc_arg_t *a = (acc_arg_t *)p;
    a->rc = slime_cap_tls_tlsserverctx_accept(a->srv_ctx, a->net_h, 2000u, &a->tls_h);
    return NULL;
}

typedef struct { uint64_t h; } race_arg_t;
static void *reader_thread(void *p) {
    race_arg_t *a = (race_arg_t *)p;
    uint8_t buf[64];
    uint64_t n = 0;
    (void)slime_cap_tls_tlsstream_read(a->h, buf, sizeof(buf), &n);
    return NULL;
}

static void *closer_thread(void *p) {
    race_arg_t *a = (race_arg_t *)p;
    struct timespec ts = { 0, 30000000L };
    nanosleep(&ts, NULL);
    (void)slime_cap_tls_tlsstream_close(a->h);
    return NULL;
}

static _Atomic uint32_t g_test_hook_calls;
static int test_spin_wait_hook(int fd, short events, uint64_t deadline_ns, short *out_revents) {
    (void)fd; (void)deadline_ns;
    g_test_hook_calls++;
    if (out_revents) *out_revents = events;
    return 0;
}

static void test_alpn_stability_and_concurrent_close(void) {
    char cert_p[] = "/tmp/s05_tls_cert_XXXXXX.pem";
    char key_p[] = "/tmp/s05_tls_key_XXXXXX.pem";
    /* Use mkstemps or predictable unique path per PID. */
    snprintf(cert_p, sizeof(cert_p), "/tmp/s05_c_%d.pem", (int)getpid());
    snprintf(key_p, sizeof(key_p), "/tmp/s05_k_%d.pem", (int)getpid());
    write_test_cert(cert_p, key_p);

    uint64_t srv = 0, cli = 0;
    assert(slime_cap_tls_server_ctx(
        (const uint8_t *)cert_p, strlen(cert_p),
        (const uint8_t *)key_p, strlen(key_p),
        0x0304u, (const uint8_t *)"http/1.1", 8, &srv) == SLIME_TLS_OK);
    assert(slime_cap_tls_client_ctx(
        (const uint8_t *)cert_p, strlen(cert_p), 0,
        0x0304u, (const uint8_t *)"http/1.1", 8, &cli) == SLIME_TLS_OK);

    /* Open 40 pairs (> initial slot cap 32) to force s_stm realloc while checking first ALPN pointer! */
    uint64_t s_hs[40], c_hs[40];
    const uint8_t *first_alpn = NULL;
    uint64_t first_alpn_len = 0;
    for (int i = 0; i < 40; i++) {
        int sv[2];
        assert(socketpair(AF_UNIX, SOCK_STREAM, 0, sv) == 0);
        acc_arg_t aa = { srv, (uint64_t)(sv[0] + 1000), 0, -99 };
        pthread_t th;
        assert(pthread_create(&th, NULL, acc_thread, &aa) == 0);
        assert(slime_cap_tls_tlsclientctx_connect(
            cli, (uint64_t)(sv[1] + 1000), (const uint8_t *)"localhost", 9, 2000u, &c_hs[i]) == SLIME_TLS_OK);
        assert(pthread_join(th, NULL) == 0 && aa.rc == SLIME_TLS_OK);
        s_hs[i] = aa.tls_h;
        if (i == 0) {
            slime_cap_tls_tlsstream_alpn(c_hs[0], &first_alpn, &first_alpn_len);
            assert(first_alpn && first_alpn_len == 8 && memcmp(first_alpn, "http/1.1", 8) == 0);
        }
    }
    /* First ALPN pointer MUST remain valid and untouched even after slot table realloc! */
    assert(first_alpn_len == 8 && memcmp(first_alpn, "http/1.1", 8) == 0);
    assert(slime_cap_tls_tlsstream_version(c_hs[0]) == 0x0304u);

    /* TLS 1.3 poll_ready: idle (incl. NewSessionTicket) -> TIMEOUT, app data -> READ without
     * consuming bytes, write -> WRITE, close_notify -> HUP, invalid/stale -> INVAL. */
    uint32_t pev = 0u;
    assert(slime_cap_tls_tlsstream_poll_ready(0u, 1u, 0u, &pev) == SLIME_TLS_ERR_INVAL);
    assert(slime_cap_tls_tlsstream_poll_ready(c_hs[1], 0u, 0u, &pev) == SLIME_TLS_ERR_INVAL);
    assert(slime_cap_tls_tlsstream_poll_ready(c_hs[1], 1u, 0u, NULL) == SLIME_TLS_ERR_INVAL);
    assert(slime_cap_tls_tlsstream_poll_ready(c_hs[1], 0x10u, 0u, &pev) == SLIME_TLS_ERR_INVAL);
    g_test_hook_calls = 0u;
    slime_tls_set_wait_hook(test_spin_wait_hook);
    assert(slime_cap_tls_tlsstream_poll_ready(c_hs[1], 0x10u, UINT64_MAX, &pev) == SLIME_TLS_ERR_INVAL);
    assert(g_test_hook_calls == 0u);
    assert(slime_cap_tls_tlsstream_poll_ready(c_hs[1], 1u, UINT64_MAX, &pev) == SLIME_TLS_ERR_IO);
    assert(g_test_hook_calls == 64u);
    slime_tls_set_wait_hook(NULL);
    /* Wait briefly so OpenSSL 3.x server post-handshake NewSessionTicket reaches client. */
    usleep(20000);
    assert(slime_cap_tls_tlsstream_poll_ready(c_hs[1], 1u, 0u, &pev) == SLIME_TLS_ERR_TIMEOUT);
    struct timespec pnow;
    clock_gettime(CLOCK_MONOTONIC, &pnow);
    uint64_t short_dl = (uint64_t)pnow.tv_sec * 1000000000ULL + (uint64_t)pnow.tv_nsec + 30000000ULL;
    assert(slime_cap_tls_tlsstream_poll_ready(c_hs[1], 1u, short_dl, &pev) == SLIME_TLS_ERR_TIMEOUT);
    assert(slime_cap_tls_tlsstream_poll_ready(c_hs[1], 2u, 0u, &pev) == SLIME_TLS_OK && (pev & 2u) != 0u);
    uint64_t twn = 0u, trn = 0u;
    assert(slime_cap_tls_tlsstream_write(s_hs[1], (const uint8_t *)"hi", 2u, &twn) == SLIME_TLS_OK && twn == 2u);
    clock_gettime(CLOCK_MONOTONIC, &pnow);
    uint64_t data_dl = (uint64_t)pnow.tv_sec * 1000000000ULL + (uint64_t)pnow.tv_nsec + 500000000ULL;
    assert(slime_cap_tls_tlsstream_poll_ready(c_hs[1], 1u, data_dl, &pev) == SLIME_TLS_OK && (pev & 1u) != 0u);
    uint8_t pbuf[4] = { 0 };
    assert(slime_cap_tls_tlsstream_read(c_hs[1], pbuf, sizeof(pbuf), &trn) == SLIME_TLS_OK
           && trn == 2u && memcmp(pbuf, "hi", 2u) == 0);
    assert(slime_cap_tls_tlsstream_poll_ready(c_hs[1], 1u, 0u, &pev) == SLIME_TLS_ERR_TIMEOUT);
    extern int32_t slime_cap_tls_tlsstream_shutdown(uint64_t h);
    assert(slime_cap_tls_tlsstream_shutdown(s_hs[1]) == SLIME_TLS_OK);
    clock_gettime(CLOCK_MONOTONIC, &pnow);
    uint64_t hup_dl = (uint64_t)pnow.tv_sec * 1000000000ULL + (uint64_t)pnow.tv_nsec + 500000000ULL;
    assert(slime_cap_tls_tlsstream_poll_ready(c_hs[1], 1u, hup_dl, &pev) == SLIME_TLS_OK && (pev & 8u) != 0u);

    /* Embedded NUL in SNI / paths / ALPN must be rejected cleanly. */
    const uint8_t nul_sni[] = "localhost\0evil.invalid";
    int nsv[2];
    assert(socketpair(AF_UNIX, SOCK_STREAM, 0, nsv) == 0);
    uint64_t nul_h = 0;
    assert(slime_cap_tls_tlsclientctx_connect(
        cli, (uint64_t)(nsv[1] + 1000), nul_sni, sizeof(nul_sni) - 1, 1000u, &nul_h) == SLIME_TLS_ERR_INVAL);
    close(nsv[0]);
    const uint8_t nul_alpn[] = "http/1.1\0h2";
    assert(slime_cap_tls_client_ctx(NULL, 0, 1, 0x0304u, nul_alpn, sizeof(nul_alpn) - 1, &nul_h) == SLIME_TLS_ERR_INVAL);

    /* Concurrent read (with 2000ms timeout) racing with close must return promptly & NOT UAF! */
    extern int32_t slime_cap_tls_tlsstream_set_timeout(uint64_t h, uint32_t r, uint32_t w);
    assert(slime_cap_tls_tlsstream_set_timeout(c_hs[0], 2000u, 2000u) == SLIME_TLS_OK);
    race_arg_t ra = { c_hs[0] };
    struct timespec t0, t1;
    clock_gettime(CLOCK_MONOTONIC, &t0);
    pthread_t rt, ct;
    assert(pthread_create(&rt, NULL, reader_thread, &ra) == 0);
    assert(pthread_create(&ct, NULL, closer_thread, &ra) == 0);
    assert(pthread_join(ct, NULL) == 0);
    assert(pthread_join(rt, NULL) == 0);
    clock_gettime(CLOCK_MONOTONIC, &t1);
    long elapsed_ms = (t1.tv_sec - t0.tv_sec) * 1000L + (t1.tv_nsec - t0.tv_nsec) / 1000000L;
    assert(elapsed_ms < 1000L);
    assert(slime_cap_tls_tlsstream_close(c_hs[0]) == SLIME_TLS_ERR_INVAL);

    /* Clean up remaining 39 client + 40 server handles and ctxs. */
    assert(slime_cap_tls_tlsstream_close(s_hs[0]) == SLIME_TLS_OK);
    for (int i = 1; i < 40; i++) {
        assert(slime_cap_tls_tlsstream_close(c_hs[i]) == SLIME_TLS_OK);
        assert(slime_cap_tls_tlsstream_close(s_hs[i]) == SLIME_TLS_OK);
    }
    assert(slime_cap_tls_tlsclientctx_free(cli) == SLIME_TLS_OK);
    assert(slime_cap_tls_tlsserverctx_free(srv) == SLIME_TLS_OK);
    unlink(cert_p);
    unlink(key_p);
}
#endif

int main(void) {
    /* Control: invalid handle returns 0/NULL safely, and no-trust-roots rejected. */
    uint64_t h = 0;
    uint32_t ev = 0;
#ifdef SLIME_USE_OPENSSL
    assert(slime_tls_conn_poll_ready(NULL, 1u, 0u, &ev) == SLIME_TLS_ERR_INVAL);
#else
    assert(slime_tls_conn_poll_ready(NULL, 1u, 0u, &ev) == SLIME_TLS_ERR_UNSUPPORTED);
#endif
    assert(slime_cap_tls_tlsserverctx_epoch(0) == 0);
    const uint8_t *ap = (const uint8_t *)0x1;
    uint64_t al = 99;
    slime_cap_tls_tlsstream_alpn(0, &ap, &al);
    assert(ap == NULL && al == 0);
    assert(slime_cap_tls_client_ctx(NULL, 0, 0, 0x0304u, NULL, 0, &h) == SLIME_TLS_ERR_INVAL);

    /* Defect: dup_cstr(p, UINT64_MAX) overflows (size_t)len + 1 to 0 and calls memcpy(..., UINT64_MAX)! */
    const uint8_t dummy = 'a';
    assert(slime_cap_tls_server_ctx(&dummy, UINT64_MAX, &dummy, 1, 0x0304u, NULL, 0, &h) == SLIME_TLS_ERR_INVAL);
    assert(slime_cap_tls_client_ctx(&dummy, UINT64_MAX, 1, 0x0304u, NULL, 0, &h) == SLIME_TLS_ERR_INVAL);

    /* Control: system-roots TLS 1.3 client ctx creation and free succeeds when OpenSSL present. */
#ifdef SLIME_USE_OPENSSL
    assert(slime_cap_tls_client_ctx(NULL, 0, 1, 0x0304u, (const uint8_t *)"http/1.1", 8, &h) == SLIME_TLS_OK);
    assert(slime_cap_tls_tlsclientctx_free(h) == SLIME_TLS_OK);
    assert(slime_cap_tls_tlsclientctx_free(h) == SLIME_TLS_ERR_INVAL);
    test_alpn_stability_and_concurrent_close();
#endif
    puts("PASS s05_tls_concurrency_proof");
    return 0;
}
