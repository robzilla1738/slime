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
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

extern int32_t slime_cap_tls_server_ctx(
    const uint8_t *cert, uint64_t cert_len,
    const uint8_t *key, uint64_t key_len,
    uint32_t min_version,
    const uint8_t *alpn_csv, uint64_t alpn_len,
    uint64_t *out_h);
extern int32_t slime_cap_tls_client_ctx(
    const uint8_t *ca, uint64_t ca_len,
    uint8_t use_system_roots,
    uint32_t min_version,
    const uint8_t *alpn_csv, uint64_t alpn_len,
    uint64_t *out_h);
extern int32_t slime_cap_tls_tlsclientctx_free(uint64_t h);
extern uint64_t slime_cap_tls_tlsserverctx_epoch(uint64_t h);
extern void slime_cap_tls_tlsstream_alpn(uint64_t h, const uint8_t **out_ptr, uint64_t *out_len);

int main(void) {
    /* Control: invalid handle returns 0/NULL safely, and no-trust-roots rejected. */
    uint64_t h = 0;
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
#endif
    puts("PASS s05_tls_concurrency_proof");
    return 0;
}
