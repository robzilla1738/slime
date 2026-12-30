/* Proof-first C11 test for S05 slime_http_v1 / slime_ws_v1 FFI defects + controls. */
#include "slime_http_v1.h"

#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

int main(void) {
    /* Control: valid ASCII OWS trimmed properly. */
    const char *ok = "HTTP/1.1 200 OK\r\nX-A: \t val \t\r\nContent-Length: 2\r\n\r\nhi";
    uint16_t status = 0;
    uint32_t flags = 0;
    size_t consumed = 0, hcount = 0, body_len = 0;
    slime_http_header_span_v1_t hdrs[8];
    uint8_t body[16];
    assert(slime_http_v1_parse_response(
               NULL, (const uint8_t *)ok, strlen(ok), &status, &flags, &consumed,
               hdrs, 8, &hcount, body, sizeof(body), &body_len) == SLIME_HTTP_V1_OK);
    assert(hcount == 2 && hdrs[0].value.len == 3);
    assert(memcmp(ok + hdrs[0].value.offset, "val", 3) == 0);

    /* Defect 1: Unicode NBSP (0xC2 0xA0) must NOT be stripped as HTTP OWS. */
    const char *nbsp = "HTTP/1.1 200 OK\r\nX-N: \xC2\xA0hi\xC2\xA0\r\nContent-Length: 0\r\n\r\n";
    assert(slime_http_v1_parse_response(
               NULL, (const uint8_t *)nbsp, strlen(nbsp), &status, &flags, &consumed,
               hdrs, 8, &hcount, body, sizeof(body), &body_len) == SLIME_HTTP_V1_OK);
    assert(hcount == 2);
    assert(hdrs[0].value.len == 6);
    assert(memcmp(nbsp + hdrs[0].value.offset, "\xC2\xA0hi\xC2\xA0", 6) == 0);

    /* Defect 2: duplicate Host rejected in slime_http_v1_parse_request. */
    const char *dup_host = "GET / HTTP/1.1\r\nHost: a\r\nHost: a\r\n\r\n";
    slime_http_req_meta_v1_t meta;
    assert(slime_http_v1_parse_request(
               NULL, (const uint8_t *)dup_host, strlen(dup_host), 0,
               &meta, hdrs, 8, body, sizeof(body)) == SLIME_HTTP_V1_ERR_MALFORMED);

    /* Defect 3: "HTTP/1.1 1010 Evil" rejected by slime_ws_v1_verify_client_upgrade. */
    const char *spoof_101 =
        "HTTP/1.1 1010 Evil\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
        "Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\r\n";
    assert(slime_ws_v1_verify_client_upgrade(
               (const uint8_t *)spoof_101, strlen(spoof_101),
               (const uint8_t *)"dGhlIHNhbXBsZSBub25jZQ==", 24, 1024, &consumed)
           == SLIME_HTTP_V1_ERR_PROTOCOL);

    /* Defect 4: Content-Length + Transfer-Encoding: identity rejected. */
    const char *cl_te_id =
        "POST / HTTP/1.1\r\nHost: x\r\nContent-Length: 0\r\nTransfer-Encoding: identity\r\n\r\n";
    assert(slime_http_v1_parse_request(
               NULL, (const uint8_t *)cl_te_id, strlen(cl_te_id), 0,
               &meta, hdrs, 8, body, sizeof(body)) == SLIME_HTTP_V1_ERR_MALFORMED);

    puts("PASS s05_ffi_proof_first");
    return 0;
}
