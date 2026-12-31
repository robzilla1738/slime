/* C01 PR-2b proof test covering all 30 previously contract-only HTTP & WebSocket
 * exports in slime_cap_http.c and slime_cap_ws.c (linked against libslime_net_ffi.a). */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include "../slime_http_v1.h"

#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

extern int32_t slime_cap_http_parse_request(
    const uint8_t *raw, uint64_t raw_len, uint32_t max_headers,
    uint32_t max_header_bytes, uint32_t max_body_bytes, uint64_t *out_h);
extern int32_t slime_cap_http_parse_response(
    const uint8_t *raw, uint64_t raw_len, uint32_t max_headers,
    uint32_t max_header_bytes, uint32_t max_body_bytes, uint64_t *out_h);
extern int32_t slime_cap_http_parse_response_eof(
    const uint8_t *raw, uint64_t raw_len, uint32_t max_headers,
    uint32_t max_header_bytes, uint32_t max_body_bytes, uint64_t *out_h);
extern uint32_t slime_cap_http_httpreq_status(uint64_t h);
extern void slime_cap_http_httpreq_method(uint64_t h, const uint8_t **out_ptr, uint64_t *out_len);
extern void slime_cap_http_httpreq_path(uint64_t h, const uint8_t **out_ptr, uint64_t *out_len);
extern uint32_t slime_cap_http_httpreq_header(
    uint64_t h, const uint8_t *name, uint64_t name_len, const uint8_t **out_ptr, uint64_t *out_len);
extern void slime_cap_http_httpreq_body(uint64_t h, const uint8_t **out_ptr, uint64_t *out_len);
extern uint64_t slime_cap_http_httpreq_content_length(uint64_t h);
extern uint8_t slime_cap_http_httpreq_keep_alive(uint64_t h);
extern uint8_t slime_cap_http_httpreq_chunked(uint64_t h);
extern uint64_t slime_cap_http_httpreq_consumed(uint64_t h);
extern uint64_t slime_cap_http_httpreq_body_offset(uint64_t h);
extern int32_t slime_cap_http_httpreq_free(uint64_t h);
extern int32_t slime_cap_http_encode_response(
    uint32_t status, const uint8_t *reason, uint64_t reason_len,
    const uint8_t *content_type, uint64_t ct_len,
    const uint8_t *extra_headers, uint64_t eh_len,
    const uint8_t *body, uint64_t body_len, uint8_t keep_alive,
    uint8_t **out_buf, uint64_t *out_len);
extern void slime_cap_http_free_buf(uint8_t *buf);

extern int32_t slime_cap_ws_accept_key(const uint8_t *key, uint64_t key_len, uint8_t **out_buf, uint64_t *out_len);
extern int32_t slime_cap_ws_server_upgrade(const uint8_t *req, uint64_t req_len, uint32_t max_hdr, uint8_t **out_buf, uint64_t *out_len);
extern int32_t slime_cap_ws_verify_client_upgrade(
    const uint8_t *resp, uint64_t resp_len, const uint8_t *key, uint64_t key_len, uint32_t max_hdr, uint64_t *out_consumed);
extern int32_t slime_cap_ws_encode_frame(
    uint8_t fin, uint32_t opcode, const uint8_t *payload, uint64_t payload_len,
    uint8_t has_mask, uint32_t mask_key, uint8_t **out_buf, uint64_t *out_len);
extern int32_t slime_cap_ws_decode_frame(
    const uint8_t *in_buf, uint64_t in_len, uint8_t is_server, uint32_t max_msg_bytes, uint64_t *out_h);
extern uint8_t slime_cap_ws_wsframe_fin(uint64_t h);
extern uint32_t slime_cap_ws_wsframe_opcode(uint64_t h);
extern uint32_t slime_cap_ws_wsframe_close_code(uint64_t h);
extern uint64_t slime_cap_ws_wsframe_consumed(uint64_t h);
extern void slime_cap_ws_wsframe_payload(uint64_t h, const uint8_t **out_ptr, uint64_t *out_len);
extern int32_t slime_cap_ws_wsframe_free(uint64_t h);
extern int32_t slime_cap_ws_session_open(uint32_t max_msg, uint32_t max_queued, uint64_t *out_h);
extern int32_t slime_cap_ws_wssession_close_frame(uint64_t h, uint32_t code, uint8_t **out_buf, uint64_t *out_len);
extern int32_t slime_cap_ws_wssession_close(uint64_t h);
extern void slime_cap_ws_free_buf(uint8_t *buf);

static void test_http_exports(void) {
    const char *req = "POST /items HTTP/1.1\r\nHost: ex\r\nContent-Length: 4\r\n\r\ntest";
    uint64_t h = 0;
    assert(slime_cap_http_parse_request((const uint8_t *)req, strlen(req), 16, 4096, 4096, &h) == SLIME_HTTP_V1_OK);
    const uint8_t *p = NULL;
    uint64_t n = 0;
    slime_cap_http_httpreq_method(h, &p, &n);
    assert(p && n == 4 && memcmp(p, "POST", 4) == 0);
    slime_cap_http_httpreq_path(h, &p, &n);
    assert(p && n == 6 && memcmp(p, "/items", 6) == 0);
    assert(slime_cap_http_httpreq_header(h, (const uint8_t *)"host", 4, &p, &n) == 0u && n == 2 && memcmp(p, "ex", 2) == 0);
    assert(slime_cap_http_httpreq_header(h, (const uint8_t *)"x-missing", 9, &p, &n) == 1u);
    slime_cap_http_httpreq_body(h, &p, &n);
    assert(p && n == 4 && memcmp(p, "test", 4) == 0);
    assert(slime_cap_http_httpreq_content_length(h) == 4u);
    assert(slime_cap_http_httpreq_keep_alive(h) == 1u);
    assert(slime_cap_http_httpreq_chunked(h) == 0u);
    assert(slime_cap_http_httpreq_consumed(h) == strlen(req));
    assert(slime_cap_http_httpreq_body_offset(h) == strlen(req) - 4u);
    assert(slime_cap_http_httpreq_free(h) == SLIME_HTTP_V1_OK);
    assert(slime_cap_http_httpreq_free(h) == SLIME_HTTP_V1_ERR_STALE_HANDLE);

    uint8_t *resp_buf = NULL;
    uint64_t resp_len = 0;
    assert(slime_cap_http_encode_response(
        201u, (const uint8_t *)"Created", 7,
        (const uint8_t *)"text/plain", 10, NULL, 0,
        (const uint8_t *)"ok", 2, 1u, &resp_buf, &resp_len) == SLIME_HTTP_V1_OK);
    uint64_t rh = 0;
    assert(slime_cap_http_parse_response(resp_buf, resp_len, 16, 4096, 4096, &rh) == SLIME_HTTP_V1_OK);
    assert(slime_cap_http_httpreq_status(rh) == 201u);
    assert(slime_cap_http_httpreq_free(rh) == SLIME_HTTP_V1_OK);
    slime_cap_http_free_buf(resp_buf);
    slime_cap_http_free_buf(NULL);

    const char *eof_resp = "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nbye";
    assert(slime_cap_http_parse_response_eof((const uint8_t *)eof_resp, strlen(eof_resp), 16, 4096, 4096, &rh) == SLIME_HTTP_V1_OK);
    assert(slime_cap_http_httpreq_status(rh) == 200u);
    slime_cap_http_httpreq_body(rh, &p, &n);
    assert(p && n == 3 && memcmp(p, "bye", 3) == 0);
    assert(slime_cap_http_httpreq_free(rh) == SLIME_HTTP_V1_OK);
}

static void test_ws_exports(void) {
    /* RFC 6455 §1.3 test vector. */
    const char *key = "dGhlIHNhbXBsZSBub25jZQ==";
    uint8_t *acc = NULL;
    uint64_t acc_len = 0;
    assert(slime_cap_ws_accept_key((const uint8_t *)key, strlen(key), &acc, &acc_len) == SLIME_HTTP_V1_OK);
    assert(acc && acc_len == 28 && memcmp(acc, "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=", 28) == 0);
    slime_cap_ws_free_buf(acc);

    const char *upg =
        "GET /chat HTTP/1.1\r\nHost: ex\r\nUpgrade: websocket\r\n"
        "Connection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n"
        "Sec-WebSocket-Version: 13\r\n\r\n";
    uint8_t *sresp = NULL;
    uint64_t sresp_len = 0;
    assert(slime_cap_ws_server_upgrade((const uint8_t *)upg, strlen(upg), 4096, &sresp, &sresp_len) == SLIME_HTTP_V1_OK);
    uint64_t consumed = 0;
    assert(slime_cap_ws_verify_client_upgrade(sresp, sresp_len, (const uint8_t *)key, strlen(key), 4096, &consumed) == SLIME_HTTP_V1_OK);
    assert(consumed == sresp_len);
    slime_cap_ws_free_buf(sresp);

    uint8_t *frame = NULL;
    uint64_t frame_len = 0;
    assert(slime_cap_ws_encode_frame(1u, 1u, (const uint8_t *)"ping!", 5, 1u, 0x11223344u, &frame, &frame_len) == SLIME_HTTP_V1_OK);
    uint64_t fh = 0;
    assert(slime_cap_ws_decode_frame(frame, frame_len, 1u, 1024u, &fh) == SLIME_HTTP_V1_OK);
    assert(slime_cap_ws_wsframe_fin(fh) == 1u);
    assert(slime_cap_ws_wsframe_opcode(fh) == 1u);
    assert(slime_cap_ws_wsframe_close_code(fh) == 0u);
    assert(slime_cap_ws_wsframe_consumed(fh) == frame_len);
    const uint8_t *pl = NULL;
    uint64_t pl_len = 0;
    slime_cap_ws_wsframe_payload(fh, &pl, &pl_len);
    assert(pl && pl_len == 5 && memcmp(pl, "ping!", 5) == 0);
    assert(slime_cap_ws_wsframe_free(fh) == SLIME_HTTP_V1_OK);
    assert(slime_cap_ws_wsframe_free(fh) == SLIME_HTTP_V1_ERR_STALE_HANDLE);
    slime_cap_ws_free_buf(frame);

    uint64_t sess = 0;
    assert(slime_cap_ws_session_open(4096u, 8u, &sess) == SLIME_HTTP_V1_OK);
    uint8_t *cf = NULL;
    uint64_t cf_len = 0;
    assert(slime_cap_ws_wssession_close_frame(sess, 1000u, &cf, &cf_len) == SLIME_HTTP_V1_OK && cf && cf_len >= 4u);
    assert(slime_cap_ws_decode_frame(cf, cf_len, 0u, 1024u, &fh) == SLIME_HTTP_V1_OK);
    assert(slime_cap_ws_wsframe_close_code(fh) == 1000u);
    assert(slime_cap_ws_wsframe_free(fh) == SLIME_HTTP_V1_OK);
    slime_cap_ws_free_buf(cf);
    slime_cap_ws_free_buf(NULL);
    assert(slime_cap_ws_wssession_close(sess) == SLIME_HTTP_V1_OK);
    assert(slime_cap_ws_wssession_close(sess) == SLIME_HTTP_V1_ERR_STALE_HANDLE);
}

int main(void) {
    test_http_exports();
    test_ws_exports();
    printf("ALL c01_cap_http_ws_proof checks passed.\n");
    return 0;
}
