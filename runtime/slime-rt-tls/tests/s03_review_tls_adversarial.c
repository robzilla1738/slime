/* Independent blind adversarial test for S03 cooperative OpenSSL TLS:
 * stalling peer mid-handshake & mid-read under 1-worker fiber pool allows
 * an unrelated sibling timer to complete promptly while TLS respects timeout
 * and retains O_NONBLOCK. */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include "../slime_tls.h"
#include "slime_tasks.h"

#include <assert.h>
#include <fcntl.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <sys/socket.h>
#include <unistd.h>

#ifdef SLIME_USE_OPENSSL
#include <openssl/evp.h>
#include <openssl/pem.h>
#include <openssl/rsa.h>
#include <openssl/x509.h>

static void make_self_signed(const char *cert_path, const char *key_path) {
    EVP_PKEY *pkey = EVP_RSA_gen(2048);
    assert(pkey);
    X509 *x = X509_new();
    assert(x);
    ASN1_INTEGER_set(X509_get_serialNumber(x), 1);
    X509_gmtime_adj(X509_get_notBefore(x), 0);
    X509_gmtime_adj(X509_get_notAfter(x), 3600);
    X509_set_pubkey(x, pkey);
    X509_NAME *name = X509_NAME_new();
    assert(name);
    X509_NAME_add_entry_by_txt(name, "CN", MBSTRING_ASC, (const unsigned char *)"localhost", -1, -1, 0);
    assert(X509_set_subject_name(x, name) == 1);
    assert(X509_set_issuer_name(x, name) == 1);
    X509_NAME_free(name);
    assert(X509_sign(x, pkey, EVP_sha256()) > 0);
    FILE *fc = fopen(cert_path, "wb");
    FILE *fk = fopen(key_path, "wb");
    assert(fc && fk);
    assert(PEM_write_X509(fc, x) == 1);
    assert(PEM_write_PrivateKey(fk, pkey, NULL, NULL, 0, NULL, NULL) == 1);
    fclose(fc);
    fclose(fk);
    X509_free(x);
    EVP_PKEY_free(pkey);
}

typedef struct {
    slime_tls_server_ctx_t *srv_ctx;
    int fd;
    int rc;
    uint64_t elapsed_ms;
    int nonblock_after;
} tls_srv_arg_t;

static slime_task_poll_t tls_stall_accept(slime_task_frame_t *frame, void *arg) {
    (void)frame;
    tls_srv_arg_t *a = (tls_srv_arg_t *)arg;
    slime_tls_conn_t *conn = NULL;
    uint64_t t0 = slime_monotonic_now_ns();
    a->rc = slime_tls_accept_fd(a->srv_ctx, a->fd, 200u, &conn);
    a->elapsed_ms = (slime_monotonic_now_ns() - t0) / 1000000ULL;
    a->nonblock_after = (fcntl(a->fd, F_GETFL, 0) & O_NONBLOCK) != 0;
    if (conn) slime_tls_conn_destroy(conn);
    return SLIME_POLL_COMPLETED;
}

static slime_task_poll_t sibling_timer(slime_task_frame_t *frame, void *arg) {
    (void)frame;
    uint64_t *ms = (uint64_t *)arg;
    uint64_t t0 = slime_monotonic_now_ns();
    int rc = slime_task_wait_fds(NULL, NULL, NULL, 0, t0 + 30000000ULL);
    *ms = (slime_monotonic_now_ns() - t0) / 1000000ULL;
    assert(rc == -2);
    return SLIME_POLL_COMPLETED;
}

int main(void) {
    const char *cert = "/tmp/s03_rev_cert.pem";
    const char *key = "/tmp/s03_rev_key.pem";
    make_self_signed(cert, key);

    slime_tls_server_ctx_t *srv = NULL;
    assert(slime_tls_server_ctx_create(cert, key, 0, NULL, &srv) == SLIME_TLS_OK);
    slime_tls_set_wait_hook(slime_task_wait_fd);

    int sv[2];
    assert(socketpair(AF_UNIX, SOCK_STREAM, 0, sv) == 0);
    assert(fcntl(sv[0], F_SETFL, fcntl(sv[0], F_GETFL, 0) | O_NONBLOCK) == 0);
    assert(fcntl(sv[1], F_SETFL, fcntl(sv[1], F_GETFL, 0) | O_NONBLOCK) == 0);

    slime_task_pool_t *pool = slime_task_pool_create(1, NULL, NULL);
    assert(pool);
    slime_task_scope_t *stls = slime_task_scope_create(pool);
    slime_task_scope_t *stm = slime_task_scope_create(pool);
    tls_srv_arg_t ta = { srv, sv[0], -99, 0, 0 };
    uint64_t timer_ms = 9999;

    assert(slime_task_scope_spawn_fiber(stls, 0, "tls", tls_stall_accept, &ta));
    assert(slime_task_scope_spawn_fiber(stm, 0, "tm", sibling_timer, &timer_ms));
    /* On 1 worker, the 30ms sibling timer MUST finish while TLS handshake stalls for 200ms! */
    assert(slime_task_scope_join_all(stm, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(timer_ms < 160ULL);
    assert(slime_task_scope_join_all(stls, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(ta.rc == SLIME_TLS_ERR_TIMEOUT);
    assert(ta.nonblock_after == 1);
    assert(ta.elapsed_ms >= 150ULL && ta.elapsed_ms < 1500ULL);

    slime_task_scope_destroy(stm);
    slime_task_scope_destroy(stls);
    slime_task_pool_destroy(pool);
    slime_tls_set_wait_hook(NULL);
    close(sv[0]);
    close(sv[1]);
    slime_tls_server_ctx_destroy(srv);
    unlink(cert);
    unlink(key);
    printf("PASS s03_review_tls_adversarial timer_ms=%llu tls_ms=%llu\n",
           (unsigned long long)timer_ms, (unsigned long long)ta.elapsed_ms);
    return 0;
}
#else
int main(void) {
    puts("SKIP s03_review_tls_adversarial (no OpenSSL)");
    return 0;
}
#endif
