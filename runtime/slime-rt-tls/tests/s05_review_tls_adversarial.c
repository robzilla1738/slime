#define _DARWIN_C_SOURCE 1
#define _POSIX_C_SOURCE 200809L
#include <arpa/inet.h>
#include <assert.h>
#include <errno.h>
#include <fcntl.h>
#include <netinet/in.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <time.h>
#include <unistd.h>

#include <openssl/bn.h>
#include <openssl/evp.h>
#include <openssl/pem.h>
#include <openssl/rsa.h>
#include <openssl/ssl.h>
#include <openssl/x509.h>
#include <openssl/x509v3.h>

#include "slime_tls.h"

/* Declarations from slime_cap_tls.c */
int32_t slime_cap_tls_server_ctx(
    const uint8_t *cert, uint64_t cert_len, const uint8_t *key, uint64_t key_len,
    uint32_t min_version, const uint8_t *alpn_csv, uint64_t alpn_len, uint64_t *out_h);
int32_t slime_cap_tls_tlsserverctx_accept(
    uint64_t ctx_h, uint64_t net_stream, uint32_t timeout_ms, uint64_t *out_h);
int32_t slime_cap_tls_tlsserverctx_free(uint64_t h);
int32_t slime_cap_tls_client_ctx(
    const uint8_t *ca, uint64_t ca_len, uint8_t use_system_roots,
    uint32_t min_version, const uint8_t *alpn_csv, uint64_t alpn_len, uint64_t *out_h);
int32_t slime_cap_tls_tlsclientctx_connect(
    uint64_t ctx_h, uint64_t net_stream, const uint8_t *server_name, uint64_t sni_len,
    uint32_t timeout_ms, uint64_t *out_h);
int32_t slime_cap_tls_tlsclientctx_free(uint64_t h);
int32_t slime_cap_tls_tlsstream_read(uint64_t h, uint8_t *buf, uint64_t cap, uint64_t *out_n);
int32_t slime_cap_tls_tlsstream_write(uint64_t h, const uint8_t *buf, uint64_t len, uint64_t *out_n);
int32_t slime_cap_tls_tlsstream_set_timeout(uint64_t h, uint32_t read_ms, uint32_t write_ms);
void slime_cap_tls_tlsstream_alpn(uint64_t h, const uint8_t **out_ptr, uint64_t *out_len);
int32_t slime_cap_tls_tlsstream_close(uint64_t h);

/* Minimal net handle bridge for isolated C testing */
static pthread_mutex_t g_fd_mu = PTHREAD_MUTEX_INITIALIZER;
static int g_fds[512];
static uint64_t reg_fd(int fd) {
    pthread_mutex_lock(&g_fd_mu);
    for (int i = 1; i < 512; i++) {
        if (g_fds[i] == -1) {
            g_fds[i] = fd;
            pthread_mutex_unlock(&g_fd_mu);
            return (uint64_t)i;
        }
    }
    pthread_mutex_unlock(&g_fd_mu);
    abort();
}
int slime_cap_net_internal_stream_fd(uint64_t h) {
    pthread_mutex_lock(&g_fd_mu);
    int fd = (h > 0 && h < 512) ? g_fds[h] : -1;
    pthread_mutex_unlock(&g_fd_mu);
    return fd;
}
uint32_t slime_cap_net_tcpstream_close(uint64_t h) {
    int fd = -1;
    pthread_mutex_lock(&g_fd_mu);
    if (h > 0 && h < 512) { fd = g_fds[h]; g_fds[h] = -1; }
    pthread_mutex_unlock(&g_fd_mu);
    if (fd >= 0) close(fd);
    return 0u;
}

static uint64_t now_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000u + (uint64_t)(ts.tv_nsec / 1000000u);
}

static int write_tmp_file(const char *path, const char *data, size_t len) {
    FILE *f = fopen(path, "wb");
    if (!f) return -1;
    size_t w = fwrite(data, 1, len, f);
    fclose(f);
    return w == len ? 0 : -1;
}

static int gen_self_signed_pem(const char *san, char **out_cert, size_t *out_cert_len,
                               char **out_key, size_t *out_key_len, long not_after_offset) {
    EVP_PKEY *pkey = EVP_RSA_gen(2048);
    if (!pkey) return -1;
    X509 *x = X509_new();
    ASN1_INTEGER_set(X509_get_serialNumber(x), 1);
    X509_gmtime_adj(X509_get_notBefore(x), -3600);
    X509_gmtime_adj(X509_get_notAfter(x), not_after_offset);
    X509_set_pubkey(x, pkey);
    X509_NAME *name = X509_get_subject_name(x);
    X509_NAME_add_entry_by_txt(name, "CN", MBSTRING_ASC, (const unsigned char *)"localhost", -1, -1, 0);
    X509_set_issuer_name(x, name);
    X509V3_CTX ctx;
    X509V3_set_ctx_nodb(&ctx);
    X509V3_set_ctx(&ctx, x, x, NULL, NULL, 0);
    X509_EXTENSION *ext = X509V3_EXT_conf_nid(NULL, &ctx, NID_subject_alt_name, san);
    if (ext) { X509_add_ext(x, ext, -1); X509_EXTENSION_free(ext); }
    assert(X509_sign(x, pkey, EVP_sha256()) > 0);

    BIO *cb = BIO_new(BIO_s_mem()), *kb = BIO_new(BIO_s_mem());
    PEM_write_bio_X509(cb, x);
    PEM_write_bio_PrivateKey(kb, pkey, NULL, NULL, 0, NULL, NULL);
    BUF_MEM *cm = NULL, *km = NULL;
    BIO_get_mem_ptr(cb, &cm);
    BIO_get_mem_ptr(kb, &km);
    *out_cert = (char *)malloc(cm->length + 1); memcpy(*out_cert, cm->data, cm->length); (*out_cert)[cm->length] = '\0'; *out_cert_len = cm->length;
    *out_key = (char *)malloc(km->length + 1); memcpy(*out_key, km->data, km->length); (*out_key)[km->length] = '\0'; *out_key_len = km->length;
    BIO_free(cb); BIO_free(kb); X509_free(x); EVP_PKEY_free(pkey);
    return 0;
}

typedef struct { uint64_t srv_ctx; uint64_t ns; uint64_t out_stm; int32_t rc; } accept_arg_t;
static void *srv_accept_fn(void *p) {
    accept_arg_t *a = (accept_arg_t *)p;
    a->rc = slime_cap_tls_tlsserverctx_accept(a->srv_ctx, a->ns, 3000, &a->out_stm);
    return NULL;
}

static void make_pair(uint64_t *a, uint64_t *b) {
    int fds[2];
    assert(socketpair(AF_UNIX, SOCK_STREAM, 0, fds) == 0);
    *a = reg_fd(fds[0]);
    *b = reg_fd(fds[1]);
}

typedef struct { uint64_t stm; int32_t rc; uint64_t elapsed_ms; } reader_arg_t;
static void *blocked_read_fn(void *p) {
    reader_arg_t *a = (reader_arg_t *)p;
    uint8_t buf[64];
    uint64_t n = 0;
    uint64_t t0 = now_ms();
    a->rc = slime_cap_tls_tlsstream_read(a->stm, buf, sizeof(buf), &n);
    a->elapsed_ms = now_ms() - t0;
    return NULL;
}

typedef struct { uint64_t stm; _Atomic int stop; } rw_arg_t;
static void *write_loop_fn(void *p) {
    rw_arg_t *a = (rw_arg_t *)p;
    uint8_t b[16] = "hello-tls-race!";
    for (int i = 0; i < 200; i++) {
        uint64_t n = 0;
        (void)slime_cap_tls_tlsstream_write(a->stm, b, sizeof(b), &n);
    }
    a->stop = 1;
    return NULL;
}

typedef struct { SSL *ssl; int rc; } raw_accept_arg_t;
static void *raw_accept_fn(void *p) {
    raw_accept_arg_t *a = (raw_accept_arg_t *)p;
    a->rc = SSL_accept(a->ssl);
    return NULL;
}

int main(void) {
    for (int i = 0; i < 512; i++) g_fds[i] = -1;

    char *cert = NULL, *key = NULL;
    size_t clen = 0, klen = 0;
    assert(gen_self_signed_pem("DNS:localhost,IP:127.0.0.1,IP:::1", &cert, &clen, &key, &klen, 86400) == 0);

    char cert_path[128], key_path[128];
    snprintf(cert_path, sizeof(cert_path), "/tmp/s05_rev_cert_%d.pem", (int)getpid());
    snprintf(key_path, sizeof(key_path), "/tmp/s05_rev_key_%d.pem", (int)getpid());
    assert(write_tmp_file(cert_path, cert, clen) == 0);
    assert(write_tmp_file(key_path, key, klen) == 0);

    uint64_t srv = 0, cli = 0;
    assert(slime_cap_tls_server_ctx((const uint8_t *)cert_path, strlen(cert_path), (const uint8_t *)key_path, strlen(key_path), 0x0304, (const uint8_t *)"h2,http/1.1", 11, &srv) == SLIME_TLS_OK);
    assert(slime_cap_tls_client_ctx((const uint8_t *)cert_path, strlen(cert_path), 0, 0x0304, (const uint8_t *)"h2", 2, &cli) == SLIME_TLS_OK);

    /* 1. dup_cstr overflow guards. */
    uint64_t bad = 0;
    assert(slime_cap_tls_client_ctx((const uint8_t *)"x", UINT64_MAX, 0, 0x0304, NULL, 0, &bad) == SLIME_TLS_ERR_INVAL);
    assert(slime_cap_tls_client_ctx((const uint8_t *)"x", SIZE_MAX, 0, 0x0304, NULL, 0, &bad) == SLIME_TLS_ERR_INVAL);

    /* 2. Embedded NUL in server_name MUST be rejected (not truncated to "localhost"). */
    uint64_t sa, ca, cstm = 0;
    make_pair(&sa, &ca);
    accept_arg_t aa = { srv, sa, 0, -99 };
    pthread_t th;
    pthread_create(&th, NULL, srv_accept_fn, &aa);
    const char nul_sni[] = "localhost\0evil.invalid";
    int32_t rc_nul = slime_cap_tls_tlsclientctx_connect(cli, ca, (const uint8_t *)nul_sni, sizeof(nul_sni) - 1, 3000, &cstm);
    pthread_join(th, NULL);
    if (aa.rc == SLIME_TLS_OK) slime_cap_tls_tlsstream_close(aa.out_stm);
    if (rc_nul == SLIME_TLS_OK) slime_cap_tls_tlsstream_close(cstm);
    printf("EMB_NUL_SNI_RC=%d\n", rc_nul);
    int failed = (rc_nul == SLIME_TLS_OK) ? 1 : 0;

    /* 3. Control / space / DEL in server_name rejected. */
    const char *bad_snis[] = { "localhost ", "local\nhost", "local\x7fhost" };
    for (int i = 0; i < 3; i++) {
        make_pair(&sa, &ca);
        int32_t r = slime_cap_tls_tlsclientctx_connect(cli, ca, (const uint8_t *)bad_snis[i], strlen(bad_snis[i]), 500, &cstm);
        slime_cap_net_tcpstream_close(sa);
        assert(r == SLIME_TLS_ERR_INVAL);
    }

    /* 4. Valid IPv6 bracketed SNI works and ALPN survives. */
    make_pair(&sa, &ca);
    aa = (accept_arg_t){ srv, sa, 0, -99 };
    pthread_create(&th, NULL, srv_accept_fn, &aa);
    assert(slime_cap_tls_tlsclientctx_connect(cli, ca, (const uint8_t *)"[::1]", 5, 3000, &cstm) == SLIME_TLS_OK);
    pthread_join(th, NULL);
    assert(aa.rc == SLIME_TLS_OK);
    const uint8_t *alpn = NULL; uint64_t alpn_len = 0;
    slime_cap_tls_tlsstream_alpn(cstm, &alpn, &alpn_len);
    assert(alpn_len == 2 && memcmp(alpn, "h2", 2) == 0);

    /* 5. Close while read() is blocked with 2000 ms timeout: measure whether close interrupts read. */
    slime_cap_tls_tlsstream_set_timeout(cstm, 2000, 2000);
    reader_arg_t ra = { cstm, -99, 0 };
    pthread_t rth;
    pthread_create(&rth, NULL, blocked_read_fn, &ra);
    struct timespec sl = { 0, 50 * 1000 * 1000L };
    nanosleep(&sl, NULL);
    uint64_t ct0 = now_ms();
    int32_t close_rc = slime_cap_tls_tlsstream_close(cstm);
    uint64_t close_ms = now_ms() - ct0;
    pthread_join(rth, NULL);
    slime_cap_tls_tlsstream_close(aa.out_stm);
    printf("CLOSE_WHILE_READ: close_rc=%d close_ms=%llu read_rc=%d read_ms=%llu\n",
           close_rc, (unsigned long long)close_ms, ra.rc, (unsigned long long)ra.elapsed_ms);

    /* 6. Concurrent TLS 1.3 read+write on same TlsStream (check under TSan!). */
    if (getenv("S05_TEST_CONCURRENT_RW")) {
        make_pair(&sa, &ca);
        aa = (accept_arg_t){ srv, sa, 0, -99 };
        pthread_create(&th, NULL, srv_accept_fn, &aa);
        assert(slime_cap_tls_tlsclientctx_connect(cli, ca, (const uint8_t *)"127.0.0.1", 9, 3000, &cstm) == SLIME_TLS_OK);
        pthread_join(th, NULL);
        assert(aa.rc == SLIME_TLS_OK);
        slime_cap_tls_tlsstream_set_timeout(cstm, 200, 200);
        rw_arg_t wa = { cstm, 0 };
        pthread_t wth;
        pthread_create(&wth, NULL, write_loop_fn, &wa);
        uint8_t rbuf[64];
        while (!wa.stop) {
            uint64_t rn = 0;
            (void)slime_cap_tls_tlsstream_read(cstm, rbuf, sizeof(rbuf), &rn);
        }
        pthread_join(wth, NULL);
        slime_cap_tls_tlsstream_close(cstm);
        slime_cap_tls_tlsstream_close(aa.out_stm);
    }

    /* 7. TLS downgrade: real TLS 1.2-only OpenSSL server vs slime_tls client demanding TLS 1.3 (0x0304). */
    SSL_CTX *raw_sctx = SSL_CTX_new(TLS_server_method());
    assert(raw_sctx != NULL);
    assert(SSL_CTX_set_min_proto_version(raw_sctx, TLS1_2_VERSION) == 1);
    assert(SSL_CTX_set_max_proto_version(raw_sctx, TLS1_2_VERSION) == 1);
    BIO *cbio = BIO_new_mem_buf(cert, (int)clen);
    BIO *kbio = BIO_new_mem_buf(key, (int)klen);
    X509 *xc = PEM_read_bio_X509(cbio, NULL, NULL, NULL);
    EVP_PKEY *pk = PEM_read_bio_PrivateKey(kbio, NULL, NULL, NULL);
    assert(xc && pk);
    assert(SSL_CTX_use_certificate(raw_sctx, xc) == 1);
    assert(SSL_CTX_use_PrivateKey(raw_sctx, pk) == 1);
    BIO_free(cbio); BIO_free(kbio); X509_free(xc); EVP_PKEY_free(pk);
    int fds[2];
    assert(socketpair(AF_UNIX, SOCK_STREAM, 0, fds) == 0);
    SSL *raw_ssl = SSL_new(raw_sctx);
    SSL_set_fd(raw_ssl, fds[0]);
    raw_accept_arg_t ra12 = { raw_ssl, 0 };
    pthread_t th12;
    pthread_create(&th12, NULL, raw_accept_fn, &ra12);
    slime_tls_client_ctx_t *cli13_raw = NULL;
    assert(slime_tls_client_ctx_create(cert_path, 0, 0x0304, "http/1.1", &cli13_raw) == SLIME_TLS_OK);
    slime_tls_conn_t *dg_conn = NULL;
    long vcode = 0;
    int rc_dg = slime_tls_connect_fd(cli13_raw, fds[1], "localhost", 2000, &dg_conn, &vcode);
    pthread_join(th12, NULL);
    assert(rc_dg != SLIME_TLS_OK && dg_conn == NULL);
    printf("TLS12_DOWNGRADE_REJECT_RC=%d\n", rc_dg);
    SSL_free(raw_ssl);
    SSL_CTX_free(raw_sctx);
    slime_tls_client_ctx_destroy(cli13_raw);
    close(fds[0]); close(fds[1]);

    /* 8. Expired cert rejected. */
    char *ecert = NULL, *ekey = NULL;
    size_t eclen = 0, eklen = 0;
    assert(gen_self_signed_pem("DNS:localhost,IP:127.0.0.1", &ecert, &eclen, &ekey, &eklen, -60) == 0);
    char ecert_path[128], ekey_path[128];
    snprintf(ecert_path, sizeof(ecert_path), "/tmp/s05_rev_ecert_%d.pem", (int)getpid());
    snprintf(ekey_path, sizeof(ekey_path), "/tmp/s05_rev_ekey_%d.pem", (int)getpid());
    assert(write_tmp_file(ecert_path, ecert, eclen) == 0);
    assert(write_tmp_file(ekey_path, ekey, eklen) == 0);
    uint64_t esrv = 0, ecli = 0;
    assert(slime_cap_tls_server_ctx((const uint8_t *)ecert_path, strlen(ecert_path), (const uint8_t *)ekey_path, strlen(ekey_path), 0x0304, NULL, 0, &esrv) == SLIME_TLS_OK);
    assert(slime_cap_tls_client_ctx((const uint8_t *)ecert_path, strlen(ecert_path), 0, 0x0304, NULL, 0, &ecli) == SLIME_TLS_OK);
    make_pair(&sa, &ca);
    aa = (accept_arg_t){ esrv, sa, 0, -99 };
    pthread_create(&th, NULL, srv_accept_fn, &aa);
    int32_t rc_exp = slime_cap_tls_tlsclientctx_connect(ecli, ca, (const uint8_t *)"localhost", 9, 2000, &cstm);
    pthread_join(th, NULL);
    if (aa.rc == SLIME_TLS_OK) slime_cap_tls_tlsstream_close(aa.out_stm);
    assert(rc_exp == SLIME_TLS_ERR_VERIFY);
    slime_cap_tls_tlsclientctx_free(ecli);
    slime_cap_tls_tlsserverctx_free(esrv);
    unlink(ecert_path); unlink(ekey_path);
    free(ecert); free(ekey);

    slime_cap_tls_tlsclientctx_free(cli);
    slime_cap_tls_tlsserverctx_free(srv);
    unlink(cert_path); unlink(key_path);
    free(cert);
    free(key);
    printf("s05_review_tls_adversarial: %s\n", failed ? "FAIL" : "PASS");
    return failed;
}
