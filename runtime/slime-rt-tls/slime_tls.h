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

/* TLS 1.3 record framing types (RFC 8446 §5.1). */
#define SLIME_TLS_REC_ALERT 21U
#define SLIME_TLS_REC_HANDSHAKE 22U
#define SLIME_TLS_REC_APPDATA 23U
#define SLIME_TLS_MAX_RECORD_LEN 16384U

typedef enum slime_tls_backend_t {
    SLIME_TLS_BACKEND_LOOPBACK = 0,
    SLIME_TLS_BACKEND_SECURE_TRANSPORT = 1, /* macOS Security.framework hook */
    SLIME_TLS_BACKEND_OPENSSL = 2,          /* POSIX OpenSSL TLS 1.3 backend */
    SLIME_TLS_BACKEND_SCHANNEL = 3          /* Windows Schannel hook */
} slime_tls_backend_t;

typedef struct slime_tls_config_t {
    const char *server_name;
    const char *alpn_proto; /* e.g. "h2" or "http/1.1" */
    bool verify_peer;
    uint16_t min_version;   /* 0x0304 = TLS 1.3 */
} slime_tls_config_t;

typedef struct slime_tls_record_t {
    uint8_t content_type;
    uint16_t legacy_version;
    uint16_t length;
    const uint8_t *payload;
} slime_tls_record_t;

typedef struct slime_tls_session_t slime_tls_session_t;

slime_tls_backend_t slime_tls_native_backend(void);
slime_tls_session_t *slime_tls_session_create(const slime_tls_config_t *cfg);
void slime_tls_session_destroy(slime_tls_session_t *sess);

/* Encode/decode RFC 8446 TLS record header + payload bounds check. */
int slime_tls_encode_record(
    uint8_t content_type,
    const uint8_t *payload,
    size_t payload_len,
    uint8_t *out,
    size_t out_cap,
    size_t *out_written);
int slime_tls_decode_record(
    const uint8_t *buf,
    size_t buf_len,
    slime_tls_record_t *out_rec,
    size_t *out_consumed);

/* Loopback ALPN + version negotiation helper for cross-platform self-testing. */
int slime_tls_loopback_handshake(
    slime_tls_session_t *client,
    slime_tls_session_t *server,
    const char *server_alpn,
    const char **out_negotiated_alpn);

/* Socket connect/send/recv wrapper (TCP plain fd for native loopback; hooks for TLS 1.3). */
int slime_tls_tcp_loopback_echo_test(void);

/* Real OpenSSL TLS 1.3 loopback HTTPS + ALPN + peer-cert verification test.
 * Returns SLIME_TLS_ERR_UNSUPPORTED unless built with -DSLIME_USE_OPENSSL. */
int slime_tls_openssl_loopback_https_test(void);

#ifdef __cplusplus
}
#endif

#endif /* SLIME_TLS_H */
