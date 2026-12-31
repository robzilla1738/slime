#ifndef SLIME_TLS_H
#define SLIME_TLS_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define SLIME_TLS_OK 0
#define SLIME_TLS_ERR_INVAL -1
#define SLIME_TLS_ERR_BAD_RECORD -2
#define SLIME_TLS_ERR_VERIFY -3
#define SLIME_TLS_ERR_IO -4
#define SLIME_TLS_ERR_UNSUPPORTED -5
#define SLIME_TLS_ERR_TIMEOUT -6

/* Production OpenSSL TLS 1.2/1.3 Server & Client API (v0.0.7).
 * Real X.509 chain verification, SAN/CN hostname/IP verification, explicit trust
 * roots (verification cannot be disabled), expiration rejection, and atomic live
 * certificate rotation without listener restart.
 * Returns SLIME_TLS_ERR_UNSUPPORTED if compiled without -DSLIME_USE_OPENSSL. */
typedef struct slime_tls_server_ctx slime_tls_server_ctx_t;
typedef struct slime_tls_client_ctx slime_tls_client_ctx_t;
typedef struct slime_tls_conn slime_tls_conn_t;

typedef int (*slime_tls_wait_fn)(int fd, short events, uint64_t deadline_ns, short *out_revents);
void slime_tls_set_wait_hook(slime_tls_wait_fn hook);

int slime_tls_server_ctx_create(
    const char *cert_pem_path,
    const char *key_pem_path,
    uint16_t min_version,
    const char *alpn_csv,
    slime_tls_server_ctx_t **out_ctx);
int slime_tls_server_ctx_rotate(
    slime_tls_server_ctx_t *ctx,
    const char *cert_pem_path,
    const char *key_pem_path);
uint64_t slime_tls_server_ctx_epoch(const slime_tls_server_ctx_t *ctx);
void slime_tls_server_ctx_destroy(slime_tls_server_ctx_t *ctx);

int slime_tls_client_ctx_create(
    const char *ca_pem_path,
    bool use_system_roots,
    uint16_t min_version,
    const char *alpn_csv,
    slime_tls_client_ctx_t **out_ctx);
void slime_tls_client_ctx_destroy(slime_tls_client_ctx_t *ctx);

int slime_tls_accept_fd(
    slime_tls_server_ctx_t *ctx,
    int fd,
    uint32_t timeout_ms,
    slime_tls_conn_t **out_conn);
int slime_tls_connect_fd(
    slime_tls_client_ctx_t *ctx,
    int fd,
    const char *server_name,
    uint32_t timeout_ms,
    slime_tls_conn_t **out_conn,
    long *out_verify_code);

int slime_tls_conn_read(slime_tls_conn_t *conn, uint8_t *buf, size_t cap, size_t *out_read);
int slime_tls_conn_write(slime_tls_conn_t *conn, const uint8_t *buf, size_t len, size_t *out_written);
int slime_tls_conn_set_timeouts(slime_tls_conn_t *conn, uint32_t read_timeout_ms, uint32_t write_timeout_ms);
int slime_tls_conn_poll_ready(slime_tls_conn_t *conn, uint32_t interest, uint64_t deadline_ns, uint32_t *out_events);
int slime_tls_conn_shutdown(slime_tls_conn_t *conn);
uint16_t slime_tls_conn_version(const slime_tls_conn_t *conn);
int slime_tls_conn_alpn(const slime_tls_conn_t *conn, char *buf, size_t cap);
int slime_tls_conn_peer_cert_serial_hex(const slime_tls_conn_t *conn, char *buf, size_t cap);
void slime_tls_conn_destroy(slime_tls_conn_t *conn);

#ifdef __cplusplus
}
#endif

#endif /* SLIME_TLS_H */
