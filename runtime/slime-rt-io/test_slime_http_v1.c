/* C11 caller test exercising the pure-safe-Rust slime-net engine across slime_http_v1.h. */
#include "slime_http_v1.h"

#include <assert.h>
#include <stdio.h>
#include <string.h>

int main(void) {
    assert(slime_http_v1_abi_version() == SLIME_HTTP_V1_ABI_VERSION);
    slime_http_config_v1_t cfg = slime_http_v1_config_default();
    cfg.max_header_bytes = 512;
    cfg.max_body_bytes = 128;
    cfg.deadline_ns = 1000000000ULL;

    /* 1. Chunked POST + Expect: 100-continue + Connection token list */
    const char *raw_req =
        "POST /echo HTTP/1.1\r\n"
        "Host: localhost\r\n"
        "Expect: 100-continue\r\n"
        "Connection: keep-alive, x-ext\r\n"
        "Transfer-Encoding: chunked\r\n\r\n"
        "5\r\nhello\r\n6\r\n-slime\r\n0\r\n\r\n";
    slime_http_req_meta_v1_t meta;
    slime_http_header_span_v1_t hdrs[16];
    uint8_t body[128];
    assert(slime_http_v1_parse_request(
               &cfg, (const uint8_t *)raw_req, strlen(raw_req), 1000,
               &meta, hdrs, 16, body, sizeof(body)) == SLIME_HTTP_V1_OK);
    assert(meta.method.len == 4 && memcmp(raw_req + meta.method.offset, "POST", 4) == 0);
    assert(meta.target.len == 5 && memcmp(raw_req + meta.target.offset, "/echo", 5) == 0);
    assert((meta.flags & SLIME_HTTP_FLAG_KEEP_ALIVE) != 0);
    assert((meta.flags & SLIME_HTTP_FLAG_EXPECT_CONTINUE) != 0);
    assert((meta.flags & SLIME_HTTP_FLAG_CHUNKED) != 0);
    assert(meta.body_len == 11 && memcmp(body, "hello-slime", 11) == 0);

    /* 2. Slowloris deadline, header limit, null arg check */
    assert(slime_http_v1_parse_request(
               &cfg, (const uint8_t *)raw_req, strlen(raw_req), 2000000000ULL,
               &meta, hdrs, 16, body, sizeof(body)) == SLIME_HTTP_V1_ERR_DEADLINE);
    assert(slime_http_v1_parse_request(
               &cfg, (const uint8_t *)raw_req, 10, 0,
               &meta, hdrs, 16, body, sizeof(body)) == SLIME_HTTP_V1_ERR_INCOMPLETE);
    assert(slime_http_v1_parse_request(
               &cfg, NULL, 10, 0,
               &meta, hdrs, 16, body, sizeof(body)) == SLIME_HTTP_V1_ERR_INVALID_ARG);

    /* 3. Response encoding into caller buffer */
    slime_http_header_kv_t kvs[1] = {
        { (const uint8_t *)"Content-Type", 12, (const uint8_t *)"text/plain", 10 }
    };
    uint8_t resp[256];
    size_t nw = 0;
    assert(slime_http_v1_encode_response(
               200, (const uint8_t *)"OK", 2, kvs, 1,
               (const uint8_t *)"pong", 4, SLIME_HTTP_FLAG_KEEP_ALIVE,
               resp, sizeof(resp), &nw) == SLIME_HTTP_V1_OK);
    assert(nw > 0 && memcmp(resp, "HTTP/1.1 200 OK\r\n", 17) == 0);
    /* Too-small output buffer reports error cleanly */
    assert(slime_http_v1_encode_response(
               200, (const uint8_t *)"OK", 2, NULL, 0,
               (const uint8_t *)"pong", 4, 0, resp, 4, &nw) == SLIME_HTTP_V1_ERR_BUFFER_SMALL);

    /* 4. WebSocket handshake + frame encode/decode + session handle */
    const char *key = "dGhlIHNhbXBsZSBub25jZQ==";
    const char *ws_req =
        "GET /ws HTTP/1.1\r\nHost: 127.0.0.1\r\nUpgrade: websocket\r\n"
        "Connection: keep-alive, Upgrade\r\n"
        "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n"
        "Sec-WebSocket-Version: 13\r\n\r\n";
    uint8_t ws_resp[256];
    size_t consumed = 0;
    assert(slime_ws_v1_server_upgrade(
               (const uint8_t *)ws_req, strlen(ws_req), 1024,
               ws_resp, sizeof(ws_resp), &nw, &consumed) == SLIME_HTTP_V1_OK);
    assert(consumed == strlen(ws_req));
    size_t cli_consumed = 0;
    assert(slime_ws_v1_verify_client_upgrade(
               ws_resp, nw, (const uint8_t *)key, strlen(key), 1024, &cli_consumed) == SLIME_HTTP_V1_OK);
    assert(cli_consumed == nw);

    uint8_t mask[4] = { 0x37, 0xfa, 0x21, 0x3d };
    uint8_t frame[64];
    assert(slime_ws_v1_encode_frame(
               1, 1, (const uint8_t *)"hello", 5, 1, mask,
               frame, sizeof(frame), &nw) == SLIME_HTTP_V1_OK);
    slime_ws_frame_meta_v1_t fm;
    uint8_t payload[64];
    assert(slime_ws_v1_decode_frame(frame, nw, 1, 128, &fm, payload, sizeof(payload)) == SLIME_HTTP_V1_OK);
    assert(fm.fin == 1 && fm.opcode == 1 && fm.payload_len == 5 && memcmp(payload, "hello", 5) == 0);
    /* Server rejects unmasked client frame */
    assert(slime_ws_v1_encode_frame(1, 1, (const uint8_t *)"hi", 2, 0, NULL, frame, sizeof(frame), &nw) == SLIME_HTTP_V1_OK);
    assert(slime_ws_v1_decode_frame(frame, nw, 1, 128, &fm, payload, sizeof(payload)) == SLIME_HTTP_V1_ERR_PROTOCOL);

    /* Session generational handle lifecycle */
    uint64_t sess = 0;
    assert(slime_ws_v1_session_open(1024, 4096, &sess) == SLIME_HTTP_V1_OK && sess != 0);
    assert(slime_ws_v1_session_close_frame(sess, 1000, frame, sizeof(frame), &nw) == SLIME_HTTP_V1_OK && nw == 4);
    assert(slime_ws_v1_session_destroy(sess) == SLIME_HTTP_V1_OK);
    assert(slime_ws_v1_session_destroy(sess) == SLIME_HTTP_V1_ERR_STALE_HANDLE);

    printf("ALL slime_http_v1 / slime_ws_v1 C ABI tests passed.\n");
    return 0;
}
