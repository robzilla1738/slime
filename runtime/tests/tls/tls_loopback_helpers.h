#ifndef SLIME_TLS_LOOPBACK_HELPERS_H
#define SLIME_TLS_LOOPBACK_HELPERS_H

#include "../../slime-rt-tls/slime_tls.h"

/* TLS 1.3 record framing types (RFC 8446 §5.1) for test-only loopback helpers. */
#define SLIME_TLS_REC_ALERT 21U
#define SLIME_TLS_REC_HANDSHAKE 22U
#define SLIME_TLS_REC_APPDATA 23U
#define SLIME_TLS_MAX_RECORD_LEN 16384U

typedef enum slime_tls_backend_t {
    SLIME_TLS_BACKEND_LOOPBACK = 0,
    SLIME_TLS_BACKEND_SECURE_TRANSPORT = 1,
    SLIME_TLS_BACKEND_OPENSSL = 2,
    SLIME_TLS_BACKEND_SCHANNEL = 3
} slime_tls_backend_t;

typedef struct slime_tls_config_t {
    const char *server_name;
    const char *alpn_proto;
    bool verify_peer;
    uint16_t min_version;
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
int slime_tls_loopback_handshake(
    slime_tls_session_t *client,
    slime_tls_session_t *server,
    const char *server_alpn,
    const char **out_negotiated_alpn);
int slime_tls_tcp_loopback_echo_test(void);
int slime_tls_openssl_loopback_https_test(void);

#endif /* SLIME_TLS_LOOPBACK_HELPERS_H */
