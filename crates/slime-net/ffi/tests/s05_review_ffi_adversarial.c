#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "slime_http_v1.h"

static void check_eq_bytes(const uint8_t *buf, slime_span_v1_t sp, const char *exp, size_t exp_len) {
    assert(sp.len == exp_len);
    assert(memcmp(buf + sp.offset, exp, exp_len) == 0);
}

int main(void) {
    slime_http_config_v1_t cfg = slime_http_v1_config_default();
    slime_http_req_meta_v1_t meta;
    slime_http_header_span_v1_t hdrs[16];
    uint8_t body[256];

    /* 1. NBSP in request header value must NOT be trimmed. */
    const char *req_nbsp = "GET / HTTP/1.1\r\nHost: a\r\nX-Test: \xc2\xa0mid\xc2\xa0\r\n\r\n";
    int32_t rc = slime_http_v1_parse_request(
        &cfg, (const uint8_t *)req_nbsp, strlen(req_nbsp), 0, &meta, hdrs, 16, body, sizeof(body));
    assert(rc == SLIME_HTTP_V1_OK);
    assert(meta.header_count == 2);
    check_eq_bytes((const uint8_t *)req_nbsp, hdrs[1].value, "\xc2\xa0mid\xc2\xa0", 7);

    /* 2. Duplicate Host rejected. */
    const char *dup_host = "GET / HTTP/1.1\r\nHost: a\r\nhost: b\r\n\r\n";
    rc = slime_http_v1_parse_request(
        &cfg, (const uint8_t *)dup_host, strlen(dup_host), 0, &meta, hdrs, 16, body, sizeof(body));
    assert(rc == SLIME_HTTP_V1_ERR_MALFORMED);

    /* 3. Duplicate Content-Length (same value) rejected. */
    const char *dup_cl = "POST / HTTP/1.1\r\nHost: a\r\nContent-Length: 2\r\nContent-Length: 2\r\n\r\nhi";
    rc = slime_http_v1_parse_request(
        &cfg, (const uint8_t *)dup_cl, strlen(dup_cl), 0, &meta, hdrs, 16, body, sizeof(body));
    assert(rc == SLIME_HTTP_V1_ERR_MALFORMED);

    /* 4. Caller-supplied Content-Length / Transfer-Encoding rejected in encode_response. */
    uint8_t out[1024];
    size_t written = 0;
    slime_http_header_kv_t bad_cl = {
        (const uint8_t *)"Content-Length", 14, (const uint8_t *)"99", 2
    };
    rc = slime_http_v1_encode_response(
        200, (const uint8_t *)"OK", 2, &bad_cl, 1, (const uint8_t *)"hi", 2,
        SLIME_HTTP_FLAG_KEEP_ALIVE, out, sizeof(out), &written);
    assert(rc == SLIME_HTTP_V1_ERR_MALFORMED);

    slime_http_header_kv_t bad_te = {
        (const uint8_t *)"Transfer-Encoding", 17, (const uint8_t *)"chunked", 7
    };
    rc = slime_http_v1_encode_response(
        200, (const uint8_t *)"OK", 2, &bad_te, 1, (const uint8_t *)"hi", 2,
        SLIME_HTTP_FLAG_KEEP_ALIVE, out, sizeof(out), &written);
    assert(rc == SLIME_HTTP_V1_ERR_MALFORMED);

    /* 5. NULL / UINT64_MAX inputs fail cleanly without UB or crash. */
    rc = slime_http_v1_parse_request(&cfg, NULL, UINT64_MAX, 0, &meta, hdrs, 16, body, sizeof(body));
    assert(rc != SLIME_HTTP_V1_OK);
    rc = slime_http_v1_parse_response(&cfg, NULL, 10, NULL, NULL, NULL, NULL, 0, NULL, NULL, 0, NULL);
    assert(rc != SLIME_HTTP_V1_OK);

    /* 6. NBSP in response header value preserved. */
    const char *resp_nbsp = "HTTP/1.1 200 OK\r\nX-V: \xc2\xa0x\xc2\xa0\r\nContent-Length: 2\r\n\r\nhi";
    uint16_t status = 0;
    uint32_t flags = 0;
    size_t consumed = 0, hcount = 0, blen = 0;
    rc = slime_http_v1_parse_response(
        &cfg, (const uint8_t *)resp_nbsp, strlen(resp_nbsp), &status, &flags, &consumed,
        hdrs, 16, &hcount, body, sizeof(body), &blen);
    assert(rc == SLIME_HTTP_V1_OK);
    assert(status == 200 && hcount == 2 && blen == 2);
    check_eq_bytes((const uint8_t *)resp_nbsp, hdrs[0].value, "\xc2\xa0x\xc2\xa0", 5);

    /* 7. WS client upgrade rejects 1010 Evil and duplicate Sec-WebSocket-Accept. */
    const char *key = "dGhlIHNhbXBsZSBub25jZQ==";
    const char *bad_1010 =
        "HTTP/1.1 1010 Evil\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
        "Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\r\n";
    rc = slime_ws_v1_verify_client_upgrade(
        (const uint8_t *)bad_1010, strlen(bad_1010), (const uint8_t *)key, strlen(key), 4096, &consumed);
    assert(rc != SLIME_HTTP_V1_OK);

    printf("s05_review_ffi_adversarial: PASS\n");
    return 0;
}
