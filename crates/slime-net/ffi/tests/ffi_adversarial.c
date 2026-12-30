/* Adversarial C11 suite exercising the no_std + alloc release libslime_net_ffi.a boundary. */
#include "slime_http_v1.h"

#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

static uint64_t next_u64(uint64_t *state) {
    uint64_t x = *state;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    *state = x;
    return x;
}

static void assert_valid_rc(int32_t rc) {
    assert(rc <= 0);
    assert(rc != SLIME_HTTP_V1_ERR_PANIC);
}

static void test_null_and_huge_lengths(void) {
    const slime_http_config_v1_t cfg = slime_http_v1_config_default();
    slime_http_req_meta_v1_t meta;
    slime_http_header_span_v1_t hdrs[8];
    uint8_t buf[256];
    size_t written = 0;
    size_t consumed = 0;
    uint16_t status = 0;
    uint32_t flags = 0;
    size_t hcount = 0;
    size_t body_len = 0;
    slime_ws_frame_meta_v1_t fm;
    uint64_t handle = 0;
    const uint8_t sample = 'x';
    const size_t too_big = ((size_t)1 << (sizeof(size_t) * 8 - 1));

    assert(slime_http_v1_abi_version() == SLIME_HTTP_V1_ABI_VERSION);

    assert(slime_http_v1_parse_request(&cfg, &sample, 1, 0, NULL, hdrs, 8, buf, sizeof(buf)) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_http_v1_parse_request(&cfg, NULL, 1, 0, &meta, hdrs, 8, buf, sizeof(buf)) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_http_v1_parse_request(&cfg, &sample, too_big, 0, &meta, hdrs, 8, buf, sizeof(buf)) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_http_v1_parse_request(&cfg, &sample, SIZE_MAX, 0, &meta, hdrs, 8, buf, sizeof(buf)) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_http_v1_parse_request(&cfg, &sample, 1, 0, &meta, NULL, 1, buf, sizeof(buf)) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_http_v1_parse_request(&cfg, &sample, 1, 0, &meta, hdrs, too_big, buf, sizeof(buf)) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_http_v1_parse_request(&cfg, &sample, 1, 0, &meta, hdrs, 8, NULL, 1) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_http_v1_parse_request(&cfg, NULL, 0, 0, &meta, NULL, 0, NULL, 0) == SLIME_HTTP_V1_ERR_INCOMPLETE);

    /* Null pointer with zero length in header KV previously risked slice::from_raw_parts UB. */
    slime_http_header_kv_t null_kv = { NULL, 0, NULL, 0 };
    assert(slime_http_v1_encode_response(200, NULL, 0, &null_kv, 1, NULL, 0, 0, buf, sizeof(buf), &written) == SLIME_HTTP_V1_ERR_MALFORMED);
    assert(slime_http_v1_encode_response(200, NULL, 0, &null_kv, SIZE_MAX, NULL, 0, 0, buf, sizeof(buf), &written) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_http_v1_encode_response(200, NULL, 0, NULL, 0, &sample, too_big, 0, buf, sizeof(buf), &written) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_http_v1_encode_response(200, &sample, too_big, NULL, 0, NULL, 0, 0, buf, sizeof(buf), &written) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_http_v1_encode_response(200, (const uint8_t *)"OK", 2, NULL, 0, NULL, 0, 0, NULL, 0, NULL) == SLIME_HTTP_V1_ERR_INVALID_ARG);

    assert(slime_http_v1_parse_response(&cfg, NULL, 0, &status, &flags, &consumed, NULL, 0, &hcount, NULL, 0, &body_len) == SLIME_HTTP_V1_ERR_INCOMPLETE);
    assert(slime_http_v1_parse_response_eof(&cfg, NULL, 0, &status, &flags, &consumed, NULL, 0, &hcount, NULL, 0, &body_len) == SLIME_HTTP_V1_ERR_MALFORMED);
    assert(slime_http_v1_parse_response(&cfg, &sample, SIZE_MAX, &status, &flags, &consumed, hdrs, 8, &hcount, buf, sizeof(buf), &body_len) == SLIME_HTTP_V1_ERR_INVALID_ARG);

    assert(slime_ws_v1_accept_key(NULL, 0, buf, sizeof(buf), &written) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_ws_v1_accept_key(&sample, too_big, buf, sizeof(buf), &written) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_ws_v1_server_upgrade(NULL, 0, 256, buf, sizeof(buf), &written, &consumed) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_ws_v1_server_upgrade(&sample, SIZE_MAX, 256, buf, sizeof(buf), &written, &consumed) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_ws_v1_verify_client_upgrade(&sample, 1, &sample, too_big, 256, &consumed) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_ws_v1_encode_frame(1, 1, &sample, too_big, 0, NULL, buf, sizeof(buf), &written) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_ws_v1_encode_frame(1, 1, &sample, 1, 1, NULL, buf, sizeof(buf), &written) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_ws_v1_decode_frame(&sample, too_big, 1, 128, &fm, buf, sizeof(buf)) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_ws_v1_session_open(128, 128, NULL) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_ws_v1_session_close_frame(0, 1000, buf, sizeof(buf), &written) == SLIME_HTTP_V1_ERR_STALE_HANDLE);
    assert(slime_ws_v1_session_close_frame(UINT64_MAX, 1000, buf, sizeof(buf), &written) == SLIME_HTTP_V1_ERR_STALE_HANDLE);
    assert(slime_ws_v1_session_destroy(0) == SLIME_HTTP_V1_ERR_STALE_HANDLE);
    assert(slime_ws_v1_session_destroy(UINT64_MAX) == SLIME_HTTP_V1_ERR_STALE_HANDLE);

    assert(slime_ws_v1_session_open(128, 128, &handle) == SLIME_HTTP_V1_OK);
    assert(slime_ws_v1_session_close_frame(handle, 1006, buf, sizeof(buf), &written) == SLIME_HTTP_V1_ERR_PROTOCOL);
    assert(slime_ws_v1_session_close_frame(handle, 1000, buf, 0, &written) == SLIME_HTTP_V1_ERR_BUFFER_SMALL);
    assert(written == 4);
    assert(slime_ws_v1_session_close_frame(handle, 1000, buf, sizeof(buf), &written) == SLIME_HTTP_V1_OK);
    assert(written == 4);
    assert(slime_ws_v1_session_destroy(handle) == SLIME_HTTP_V1_OK);
    assert(slime_ws_v1_session_destroy(handle) == SLIME_HTTP_V1_ERR_STALE_HANDLE);
}

static void test_hostile_http_vectors(void) {
    slime_http_config_v1_t cfg = { 4, 128, 64, 1000ULL };
    slime_http_req_meta_v1_t meta;
    slime_http_header_span_v1_t hdrs[8];
    uint8_t body[128];
    uint8_t out[256];
    size_t written = 0, consumed = 0, hcount = 0, body_len = 0;
    uint16_t status = 0;
    uint32_t flags = 0;

    const char *bad_reqs[] = {
        "POST / HTTP/1.1\r\nContent-Length: 99999999999999999999999\r\n\r\n",
        "POST / HTTP/1.1\r\nContent-Length: 100\r\n\r\n",
        "POST / HTTP/1.1\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\n12",
        "POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\nContent-Length: 1\r\n\r\n0\r\n\r\n",
        "POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\nffffffffffffffff\r\nx",
        "POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n10000000000000000\r\nx",
        "POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n8000000000000000\r\nx",
        "GET / HTTP/1.1\r\nBad Header: 1\r\n\r\n",
        "GET / HTTP/1.1\r\nX-A: 1\r\nX-B: 2\r\nX-C: 3\r\nX-D: 4\r\nX-E: 5\r\n\r\n",
        "GET /\x01 HTTP/1.1\r\n\r\n",
        "GET / HTTP/2.0\r\n\r\n",
        "GET / HTTP/1.1\nHost: a\r\n\r\n",
        "POST / HTTP/1.1\r\nTransfer-Encoding: gzip\r\n\r\n",
        "GET / HTTP/1.1\r\nX-Huge: 0123456789012345678901234567890123456789012345678901234567890123456789012345678901234567890123456789012345678901234567890123456789\r\n\r\n",
    };
    const int32_t expected_req[] = {
        SLIME_HTTP_V1_ERR_MALFORMED,
        SLIME_HTTP_V1_ERR_BODY_LIMIT,
        SLIME_HTTP_V1_ERR_MALFORMED,
        SLIME_HTTP_V1_ERR_MALFORMED,
        SLIME_HTTP_V1_ERR_BODY_LIMIT,
        SLIME_HTTP_V1_ERR_MALFORMED,
        SLIME_HTTP_V1_ERR_BODY_LIMIT,
        SLIME_HTTP_V1_ERR_MALFORMED,
        SLIME_HTTP_V1_ERR_HEADER_LIMIT,
        SLIME_HTTP_V1_ERR_MALFORMED,
        SLIME_HTTP_V1_ERR_MALFORMED,
        SLIME_HTTP_V1_ERR_MALFORMED,
        SLIME_HTTP_V1_ERR_MALFORMED,
        SLIME_HTTP_V1_ERR_HEADER_LIMIT,
    };
    for (size_t i = 0; i < sizeof(bad_reqs) / sizeof(bad_reqs[0]); i++) {
        size_t n = strlen(bad_reqs[i]);
        int32_t rc = slime_http_v1_parse_request(&cfg, (const uint8_t *)bad_reqs[i], n, 0, &meta, hdrs, 8, body, sizeof(body));
        if (rc != expected_req[i]) {
            fprintf(stderr, "bad_reqs[%zu] returned %d, expected %d\n", i, rc, expected_req[i]);
            assert(rc == expected_req[i]);
        }
        for (size_t cut = 0; cut < n; cut++) {
            assert_valid_rc(slime_http_v1_parse_request(&cfg, (const uint8_t *)bad_reqs[i], cut, 0, &meta, hdrs, 8, body, sizeof(body)));
        }
    }

    /* Chunked overflow/limit + non-UTF8 header bytes */
    const uint8_t non_utf8[] = { 'G', 'E', 'T', ' ', '/', ' ', 'H', 'T', 'T', 'P', '/', '1', '.', '1', '\r', '\n', 0xff, 0xfe, '\r', '\n', '\r', '\n' };
    assert(slime_http_v1_parse_request(&cfg, non_utf8, sizeof(non_utf8), 0, &meta, hdrs, 8, body, sizeof(body)) == SLIME_HTTP_V1_ERR_MALFORMED);
    assert(slime_http_v1_parse_response(&cfg, non_utf8, sizeof(non_utf8), &status, &flags, &consumed, hdrs, 8, &hcount, body, sizeof(body), &body_len) == SLIME_HTTP_V1_ERR_MALFORMED);

    /* Response CRLF injection & invalid status codes */
    assert(slime_http_v1_encode_response(99, (const uint8_t *)"Bad", 3, NULL, 0, NULL, 0, 0, out, sizeof(out), &written) == SLIME_HTTP_V1_ERR_MALFORMED);
    assert(slime_http_v1_encode_response(600, (const uint8_t *)"Bad", 3, NULL, 0, NULL, 0, 0, out, sizeof(out), &written) == SLIME_HTTP_V1_ERR_MALFORMED);
    assert(slime_http_v1_encode_response(200, (const uint8_t *)"OK\r\nEvil: 1", 11, NULL, 0, NULL, 0, 0, out, sizeof(out), &written) == SLIME_HTTP_V1_ERR_MALFORMED);
    slime_http_header_kv_t bad_kv = { (const uint8_t *)"X-Ok", 4, (const uint8_t *)"a\r\nb", 4 };
    assert(slime_http_v1_encode_response(200, (const uint8_t *)"OK", 2, &bad_kv, 1, NULL, 0, 0, out, sizeof(out), &written) == SLIME_HTTP_V1_ERR_MALFORMED);

    /* Chunked response round-trip proves radix encoder works without core::fmt. */
    slime_http_header_kv_t ok_kv = { (const uint8_t *)"X-Mode", 6, (const uint8_t *)"chunked", 7 };
    assert(slime_http_v1_encode_response(
               201, (const uint8_t *)"Created", 7, &ok_kv, 1,
               (const uint8_t *)"hello-world", 11, SLIME_HTTP_FLAG_CHUNKED | SLIME_HTTP_FLAG_KEEP_ALIVE,
               out, sizeof(out), &written) == SLIME_HTTP_V1_OK);
    assert(slime_http_v1_parse_response(&cfg, out, written, &status, &flags, &consumed, hdrs, 8, &hcount, body, sizeof(body), &body_len) == SLIME_HTTP_V1_OK);
    assert(status == 201 && consumed == written && hcount == 2 && body_len == 11);
    assert((flags & (SLIME_HTTP_FLAG_CHUNKED | SLIME_HTTP_FLAG_KEEP_ALIVE)) == (SLIME_HTTP_FLAG_CHUNKED | SLIME_HTTP_FLAG_KEEP_ALIVE));
    assert(memcmp(body, "hello-world", 11) == 0);
    assert(hdrs[0].name.len == 6 && memcmp(out + hdrs[0].name.offset, "X-Mode", 6) == 0);
    assert(hdrs[0].value.len == 7 && memcmp(out + hdrs[0].value.offset, "chunked", 7) == 0);

    /* Response header with empty value + EOF close-delimited body */
    const char *eof_resp = "HTTP/1.0 200 OK\r\nX-Empty:\r\n\r\nabc";
    assert(slime_http_v1_parse_response(&cfg, (const uint8_t *)eof_resp, strlen(eof_resp), &status, &flags, &consumed, hdrs, 8, &hcount, body, sizeof(body), &body_len) == SLIME_HTTP_V1_ERR_INCOMPLETE);
    assert(slime_http_v1_parse_response_eof(&cfg, (const uint8_t *)eof_resp, strlen(eof_resp), &status, &flags, &consumed, hdrs, 8, &hcount, body, sizeof(body), &body_len) == SLIME_HTTP_V1_OK);
    assert(status == 200 && hcount == 1 && hdrs[0].value.len == 0 && body_len == 3 && memcmp(body, "abc", 3) == 0);

    /* Truncated Content-Length rejected at EOF */
    const char *trunc_cl = "HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n123";
    assert(slime_http_v1_parse_response_eof(&cfg, (const uint8_t *)trunc_cl, strlen(trunc_cl), &status, &flags, &consumed, hdrs, 8, &hcount, body, sizeof(body), &body_len) == SLIME_HTTP_V1_ERR_MALFORMED);

    /* 204 ignores body */
    const char *resp_204 = "HTTP/1.1 204 No Content\r\n\r\nignored";
    assert(slime_http_v1_parse_response(&cfg, (const uint8_t *)resp_204, strlen(resp_204), &status, &flags, &consumed, hdrs, 8, &hcount, body, sizeof(body), &body_len) == SLIME_HTTP_V1_OK);
    assert(status == 204 && body_len == 0 && consumed == 27);

    /* Request/response header output capacity checks + slowloris deadline */
    const char *valid_req = "GET / HTTP/1.1\r\nA: 1\r\nB: 2\r\n\r\n";
    assert(slime_http_v1_parse_request(&cfg, (const uint8_t *)valid_req, strlen(valid_req), 0, &meta, hdrs, 1, body, sizeof(body)) == SLIME_HTTP_V1_ERR_HEADER_LIMIT);
    assert(slime_http_v1_parse_request(&cfg, (const uint8_t *)valid_req, strlen(valid_req), 1001ULL, &meta, hdrs, 8, body, sizeof(body)) == SLIME_HTTP_V1_ERR_DEADLINE);
    const char *valid_req_body = "POST / HTTP/1.1\r\nContent-Length: 5\r\n\r\nhello";
    assert(slime_http_v1_parse_request(&cfg, (const uint8_t *)valid_req_body, strlen(valid_req_body), 0, &meta, hdrs, 8, body, 4) == SLIME_HTTP_V1_ERR_BUFFER_SMALL);

    /* Oversized Content-Length exceeding max_body_bytes returns BODY_LIMIT even when body_cap is smaller. */
    slime_http_config_v1_t tiny_body_cfg = { 4, 128, 2, 1000ULL };
    assert(slime_http_v1_parse_request(&tiny_body_cfg, (const uint8_t *)valid_req_body, strlen(valid_req_body), 0, &meta, hdrs, 8, body, 1) == SLIME_HTTP_V1_ERR_BODY_LIMIT);
}

static void test_hostile_ws_vectors(void) {
    slime_ws_frame_meta_v1_t fm;
    uint8_t payload[256];
    uint8_t out[256];
    size_t written = 0, consumed = 0;

    /* RFC 6455 test vector */
    const char *rfc_key = "dGhlIHNhbXBsZSBub25jZQ==";
    assert(slime_ws_v1_accept_key((const uint8_t *)rfc_key, strlen(rfc_key), out, sizeof(out), &written) == SLIME_HTTP_V1_OK);
    assert(written == 28 && memcmp(out, "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=", 28) == 0);
    assert(slime_ws_v1_accept_key((const uint8_t *)rfc_key, strlen(rfc_key), out, 4, &written) == SLIME_HTTP_V1_ERR_BUFFER_SMALL);
    assert(written == 28);

    /* RSV bits, reserved opcode, fragmented control, non-minimal lengths, MSB set, 1-byte close, bad close code, bad UTF-8 */
    const uint8_t rsv[] = { 0xc1, 0x80, 0, 0, 0, 0 };
    assert(slime_ws_v1_decode_frame(rsv, sizeof(rsv), 1, 128, &fm, payload, sizeof(payload)) == SLIME_HTTP_V1_ERR_PROTOCOL);
    const uint8_t bad_op[] = { 0x83, 0x80, 0, 0, 0, 0 };
    assert(slime_ws_v1_decode_frame(bad_op, sizeof(bad_op), 1, 128, &fm, payload, sizeof(payload)) == SLIME_HTTP_V1_ERR_PROTOCOL);
    const uint8_t frag_ping[] = { 0x09, 0x80, 0, 0, 0, 0 };
    assert(slime_ws_v1_decode_frame(frag_ping, sizeof(frag_ping), 1, 128, &fm, payload, sizeof(payload)) == SLIME_HTTP_V1_ERR_PROTOCOL);
    const uint8_t big_ping[] = { 0x89, 0xfe, 0x00, 0x7e };
    assert(slime_ws_v1_decode_frame(big_ping, sizeof(big_ping), 1, 256, &fm, payload, sizeof(payload)) == SLIME_HTTP_V1_ERR_PROTOCOL);
    const uint8_t nonmin16[] = { 0x82, 0xfe, 0x00, 0x05, 0, 0, 0, 0, 0, 0, 0, 0, 0 };
    assert(slime_ws_v1_decode_frame(nonmin16, sizeof(nonmin16), 1, 256, &fm, payload, sizeof(payload)) == SLIME_HTTP_V1_ERR_PROTOCOL);
    const uint8_t nonmin64[] = { 0x82, 0xff, 0, 0, 0, 0, 0, 0, 0x01, 0x00 };
    assert(slime_ws_v1_decode_frame(nonmin64, sizeof(nonmin64), 1, 1024, &fm, payload, sizeof(payload)) == SLIME_HTTP_V1_ERR_PROTOCOL);
    const uint8_t msb64[] = { 0x82, 0xff, 0x80, 0, 0, 0, 0, 0, 0, 0 };
    assert(slime_ws_v1_decode_frame(msb64, sizeof(msb64), 1, 1024, &fm, payload, sizeof(payload)) == SLIME_HTTP_V1_ERR_PROTOCOL);
    const uint8_t close1[] = { 0x88, 0x81, 0, 0, 0, 0, 0x03 };
    assert(slime_ws_v1_decode_frame(close1, sizeof(close1), 1, 128, &fm, payload, sizeof(payload)) == SLIME_HTTP_V1_ERR_PROTOCOL);
    const uint8_t close_1006[] = { 0x88, 0x82, 0, 0, 0, 0, 0x03, 0xee };
    assert(slime_ws_v1_decode_frame(close_1006, sizeof(close_1006), 1, 128, &fm, payload, sizeof(payload)) == SLIME_HTTP_V1_ERR_PROTOCOL);
    const uint8_t close_utf8[] = { 0x88, 0x84, 0, 0, 0, 0, 0x03, 0xe8, 0xff, 0xfe };
    assert(slime_ws_v1_decode_frame(close_utf8, sizeof(close_utf8), 1, 128, &fm, payload, sizeof(payload)) == SLIME_HTTP_V1_ERR_INVALID_UTF8);
    const uint8_t masked_server[] = { 0x81, 0x80, 0, 0, 0, 0 };
    assert(slime_ws_v1_decode_frame(masked_server, sizeof(masked_server), 0, 128, &fm, payload, sizeof(payload)) == SLIME_HTTP_V1_ERR_PROTOCOL);
    assert(slime_ws_v1_encode_frame(1, 0x03, NULL, 0, 0, NULL, out, sizeof(out), &written) == SLIME_HTTP_V1_ERR_PROTOCOL);

    /* Non-UTF8 key rejected in accept_key and verify_client_upgrade */
    const uint8_t bad_utf8[] = { 0xff, 0xfe };
    assert(slime_ws_v1_accept_key(bad_utf8, sizeof(bad_utf8), out, sizeof(out), &written) == SLIME_HTTP_V1_ERR_INVALID_UTF8);
    assert(slime_ws_v1_verify_client_upgrade(bad_utf8, sizeof(bad_utf8), bad_utf8, sizeof(bad_utf8), 128, &consumed) == SLIME_HTTP_V1_ERR_INVALID_UTF8);

    /* Upgrade request > max_header_bytes */
    const char *ws_req =
        "GET /ws HTTP/1.1\r\nHost: 127.0.0.1\r\nUpgrade: websocket\r\n"
        "Connection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n"
        "Sec-WebSocket-Version: 13\r\n\r\n";
    assert(slime_ws_v1_server_upgrade((const uint8_t *)ws_req, strlen(ws_req), 16, out, sizeof(out), &written, &consumed) == SLIME_HTTP_V1_ERR_BODY_LIMIT);
    assert(slime_ws_v1_server_upgrade((const uint8_t *)ws_req, strlen(ws_req), 1024, out, 16, &written, &consumed) == SLIME_HTTP_V1_ERR_BUFFER_SMALL);
    assert(written == 129);
}

static void test_fuzz_sweep(void) {
    const uint8_t alphabet[] =
        "GETPOSTHTTP/1.1 200 101\r\n:0123456789abcdef;chunked"
        "Content-LengthTransfer-EncodingUpgradeConnectionwebsocket"
        "Sec-WebSocket-KeySec-WebSocket-Version13"
        "\x00\x01\x03\x7f\x80\x81\x88\x89\xfe\xff";
    const size_t alpha_len = sizeof(alphabet) - 1;
    slime_http_config_v1_t cfg = { 8, 256, 256, 1000000ULL };
    slime_http_req_meta_v1_t req_meta;
    slime_http_header_span_v1_t hdrs[8];
    slime_ws_frame_meta_v1_t fm;
    uint8_t input[160];
    uint8_t body[256];
    uint8_t resp[256];
    uint16_t status = 0;
    uint32_t flags = 0;
    size_t consumed = 0, hcount = 0, body_len = 0, written = 0;
    uint64_t seed = 0x243f6a8885a308d3ULL;

    for (size_t i = 0; i < 200000; i++) {
        size_t len = (size_t)(next_u64(&seed) % sizeof(input));
        for (size_t j = 0; j < len; j++) {
            input[j] = alphabet[next_u64(&seed) % alpha_len];
        }
        assert_valid_rc(slime_http_v1_parse_request(&cfg, input, len, next_u64(&seed) % 2000000ULL, &req_meta, hdrs, 8, body, sizeof(body)));
        assert_valid_rc(slime_http_v1_parse_response(&cfg, input, len, &status, &flags, &consumed, hdrs, 8, &hcount, body, sizeof(body), &body_len));
        assert_valid_rc(slime_http_v1_parse_response_eof(&cfg, input, len, &status, &flags, &consumed, hdrs, 8, &hcount, body, sizeof(body), &body_len));
        assert_valid_rc(slime_ws_v1_decode_frame(input, len, (uint8_t)(next_u64(&seed) & 1), 256, &fm, body, sizeof(body)));
        assert_valid_rc(slime_ws_v1_server_upgrade(input, len, 256, resp, sizeof(resp), &written, &consumed));
        assert_valid_rc(slime_ws_v1_verify_client_upgrade(input, len, (const uint8_t *)"dGhlIHNhbXBsZSBub25jZQ==", 24, 256, &consumed));
    }
}

int main(void) {
    test_null_and_huge_lengths();
    test_hostile_http_vectors();
    test_hostile_ws_vectors();
    test_fuzz_sweep();
    printf("ALL adversarial slime_http_v1 / slime_ws_v1 C ABI tests passed (200,000 fuzz iterations).\n");
    return 0;
}
