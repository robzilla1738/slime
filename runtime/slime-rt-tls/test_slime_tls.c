#ifndef _WIN32
#define _POSIX_C_SOURCE 200809L
#ifdef __APPLE__
#define _DARWIN_C_SOURCE
#endif
#endif

#include "../tests/tls/tls_loopback_helpers.inc"

#include <assert.h>
#include <stdio.h>
#include <string.h>

int main(void) {
    /* Reject legacy TLS < 1.2 and unknown future version > 1.3 */
    slime_tls_config_t bad_cfg = { "example.com", "h2", true, 0x0301U };
    assert(slime_tls_session_create(&bad_cfg) == NULL);
    slime_tls_config_t high_cfg = { "example.com", "h2", true, 0x0305U };
    assert(slime_tls_session_create(&high_cfg) == NULL);

    slime_tls_config_t cli_cfg = { "localhost", "h2", true, 0x0304U };
    slime_tls_config_t srv_cfg = { "localhost", "h2", false, 0x0304U };
    slime_tls_session_t *cli = slime_tls_session_create(&cli_cfg);
    slime_tls_session_t *srv = slime_tls_session_create(&srv_cfg);
    assert(cli && srv);

    const char *alpn = NULL;
    assert(slime_tls_loopback_handshake(cli, srv, "h2", &alpn) == SLIME_TLS_OK);
    assert(alpn && strcmp(alpn, "h2") == 0);

    /* Reject ALPN mismatch */
    assert(slime_tls_loopback_handshake(cli, srv, "http/1.1", &alpn) == SLIME_TLS_ERR_VERIFY);

    /* Record encode/decode + oversized reject */
    const uint8_t payload[5] = { 'h', 'e', 'l', 'l', 'o' };
    uint8_t wire[32];
    size_t written = 0;
    assert(slime_tls_encode_record(SLIME_TLS_REC_APPDATA, payload, sizeof(payload), wire, sizeof(wire), &written) == SLIME_TLS_OK);
    assert(written == 10);
    slime_tls_record_t rec;
    size_t consumed = 0;
    assert(slime_tls_decode_record(wire, written, &rec, &consumed) == SLIME_TLS_OK);
    assert(consumed == 10 && rec.length == 5 && memcmp(rec.payload, payload, 5) == 0);

    /* Oversized length rejected */
    uint8_t big_hdr[5] = { SLIME_TLS_REC_APPDATA, 0x03, 0x03, 0x41, 0x00 };
    assert(slime_tls_decode_record(big_hdr, sizeof(big_hdr), &rec, &consumed) == SLIME_TLS_ERR_BAD_RECORD);

    /* Live loopback TCP TLS-record framing round-trip */
    assert(slime_tls_tcp_loopback_echo_test() == SLIME_TLS_OK);

#ifdef SLIME_USE_OPENSSL
    assert(slime_tls_native_backend() == SLIME_TLS_BACKEND_OPENSSL);
    assert(slime_tls_openssl_loopback_https_test() == SLIME_TLS_OK);
    /* Verification cannot be disabled: NULL CA + use_system_roots=false MUST fail. */
    slime_tls_client_ctx_t *no_trust = NULL;
    assert(slime_tls_client_ctx_create(NULL, false, 0x0304U, "http/1.1", &no_trust) == SLIME_TLS_ERR_INVAL);
    assert(no_trust == NULL);
    /* TLS 1.1 rejected on client & server. */
    assert(slime_tls_client_ctx_create(NULL, true, 0x0302U, "http/1.1", &no_trust) == SLIME_TLS_ERR_INVAL);
#else
    assert(slime_tls_openssl_loopback_https_test() == SLIME_TLS_ERR_UNSUPPORTED);
#endif

    slime_tls_session_destroy(cli);
    slime_tls_session_destroy(srv);
    printf("[c11] slime-rt-tls (backend=%d): PASS\n", (int)slime_tls_native_backend());
    return 0;
}
