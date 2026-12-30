/* Independent C11 stress suite for libslime_net_ffi.a (no_std + LibcAlloc + SpinTable). */
#include "slime_http_v1.h"

#include <assert.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static uint64_t rng_next(uint64_t *s) {
    uint64_t x = *s;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    *s = x;
    return x;
}

static void check_rc(int32_t rc) {
    assert(rc <= 0);
    assert(rc != SLIME_HTTP_V1_ERR_PANIC);
}

static void test_every_entrypoint_null_and_bounds(void) {
    const size_t over_isize = ((size_t)1 << (sizeof(size_t) * 8 - 1));
    const size_t hdr_kv_overflow = SIZE_MAX / sizeof(slime_http_header_kv_t) + 1;
    const size_t hdr_span_overflow = SIZE_MAX / sizeof(slime_http_header_span_v1_t) + 1;
    const uint8_t byte = 'A';
    const uint8_t mask[4] = {1, 2, 3, 4};
    uint8_t out[256];
    slime_http_req_meta_v1_t meta;
    slime_http_header_span_v1_t hdrs[4];
    slime_ws_frame_meta_v1_t fm;
    uint16_t status = 0;
    uint32_t flags = 0;
    size_t nw = 0, consumed = 0, hcount = 0, blen = 0;
    uint64_t h = 0;

    /* parse_request: NULL cfg allowed; invalid ptr/len combinations rejected. */
    assert(slime_http_v1_parse_request(NULL, NULL, 0, 0, &meta, NULL, 0, NULL, 0) == SLIME_HTTP_V1_ERR_INCOMPLETE);
    assert(slime_http_v1_parse_request(NULL, NULL, 1, 0, &meta, NULL, 0, NULL, 0) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_http_v1_parse_request(NULL, &byte, 1, 0, NULL, NULL, 0, NULL, 0) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_http_v1_parse_request(NULL, &byte, over_isize, 0, &meta, NULL, 0, NULL, 0) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_http_v1_parse_request(NULL, &byte, 1, 0, &meta, NULL, 1, NULL, 0) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_http_v1_parse_request(NULL, &byte, 1, 0, &meta, hdrs, hdr_span_overflow, NULL, 0) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_http_v1_parse_request(NULL, &byte, 1, 0, &meta, NULL, 0, NULL, 1) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_http_v1_parse_request(NULL, &byte, 1, 0, &meta, NULL, 0, out, over_isize) == SLIME_HTTP_V1_ERR_INVALID_ARG);

    /* encode_response: NULL+0 allowed for reason/body; NULL+nonzero rejected; header_kv overflow rejected. */
    assert(slime_http_v1_encode_response(200, NULL, 0, NULL, 0, NULL, 0, 0, NULL, 0, &nw) == SLIME_HTTP_V1_ERR_BUFFER_SMALL);
    assert(nw > 0 && nw < sizeof(out));
    assert(slime_http_v1_encode_response(200, NULL, 0, NULL, 0, NULL, 0, 0, out, nw - 1, &nw) == SLIME_HTTP_V1_ERR_BUFFER_SMALL);
    assert(slime_http_v1_encode_response(200, NULL, 0, NULL, 0, NULL, 0, 0, out, nw, &nw) == SLIME_HTTP_V1_OK);
    assert(slime_http_v1_encode_response(200, NULL, 1, NULL, 0, NULL, 0, 0, out, sizeof(out), &nw) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_http_v1_encode_response(200, NULL, 0, NULL, 1, NULL, 0, 0, out, sizeof(out), &nw) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_http_v1_encode_response(200, NULL, 0, NULL, 0, NULL, 1, 0, out, sizeof(out), &nw) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_http_v1_encode_response(200, NULL, 0, NULL, 0, NULL, 0, 0, NULL, 1, &nw) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_http_v1_encode_response(200, NULL, 0, NULL, 0, NULL, 0, 0, out, over_isize, &nw) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_http_v1_encode_response(200, NULL, 0, NULL, 0, NULL, 0, 0, out, sizeof(out), NULL) == SLIME_HTTP_V1_ERR_INVALID_ARG);

    slime_http_header_kv_t bad_kv1 = { NULL, 1, &byte, 1 };
    slime_http_header_kv_t bad_kv2 = { &byte, 1, NULL, 1 };
    slime_http_header_kv_t null_kv = { NULL, 0, NULL, 0 };
    assert(slime_http_v1_encode_response(200, NULL, 0, &bad_kv1, 1, NULL, 0, 0, out, sizeof(out), &nw) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_http_v1_encode_response(200, NULL, 0, &bad_kv2, 1, NULL, 0, 0, out, sizeof(out), &nw) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_http_v1_encode_response(200, NULL, 0, &null_kv, 1, NULL, 0, 0, out, sizeof(out), &nw) == SLIME_HTTP_V1_ERR_MALFORMED);
    assert(slime_http_v1_encode_response(200, NULL, 0, &null_kv, hdr_kv_overflow, NULL, 0, 0, out, sizeof(out), &nw) == SLIME_HTTP_V1_ERR_INVALID_ARG);

    /* parse_response & parse_response_eof NULL out-pointers & oversized counts. */
    assert(slime_http_v1_parse_response(NULL, NULL, 1, &status, &flags, &consumed, NULL, 0, &hcount, NULL, 0, &blen) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_http_v1_parse_response(NULL, &byte, 1, NULL, &flags, &consumed, NULL, 0, &hcount, NULL, 0, &blen) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_http_v1_parse_response(NULL, &byte, 1, &status, NULL, &consumed, NULL, 0, &hcount, NULL, 0, &blen) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_http_v1_parse_response(NULL, &byte, 1, &status, &flags, NULL, NULL, 0, &hcount, NULL, 0, &blen) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_http_v1_parse_response(NULL, &byte, 1, &status, &flags, &consumed, NULL, 0, NULL, NULL, 0, &blen) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_http_v1_parse_response(NULL, &byte, 1, &status, &flags, &consumed, NULL, 0, &hcount, NULL, 0, NULL) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_http_v1_parse_response(NULL, &byte, 1, &status, &flags, &consumed, hdrs, hdr_span_overflow, &hcount, NULL, 0, &blen) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_http_v1_parse_response_eof(NULL, &byte, over_isize, &status, &flags, &consumed, NULL, 0, &hcount, NULL, 0, &blen) == SLIME_HTTP_V1_ERR_INVALID_ARG);

    /* ws_accept_key, server_upgrade, verify_client_upgrade */
    assert(slime_ws_v1_accept_key(&byte, 0, out, sizeof(out), &nw) == SLIME_HTTP_V1_OK && nw == 28);
    assert(slime_ws_v1_accept_key(&byte, 0, out, 27, &nw) == SLIME_HTTP_V1_ERR_BUFFER_SMALL && nw == 28);
    assert(slime_ws_v1_accept_key(&byte, 0, out, over_isize, &nw) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_ws_v1_accept_key(&byte, 1, NULL, sizeof(out), &nw) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_ws_v1_accept_key(&byte, 1, out, sizeof(out), NULL) == SLIME_HTTP_V1_ERR_INVALID_ARG);

    assert(slime_ws_v1_server_upgrade(&byte, 0, 128, out, sizeof(out), &nw, &consumed) == SLIME_HTTP_V1_ERR_INCOMPLETE);
    assert(slime_ws_v1_server_upgrade(&byte, 1, 128, NULL, sizeof(out), &nw, &consumed) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_ws_v1_server_upgrade(&byte, 1, 128, out, over_isize, &nw, &consumed) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_ws_v1_server_upgrade(&byte, 1, 128, out, sizeof(out), NULL, &consumed) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_ws_v1_server_upgrade(&byte, 1, 128, out, sizeof(out), &nw, NULL) == SLIME_HTTP_V1_ERR_INVALID_ARG);

    assert(slime_ws_v1_verify_client_upgrade(NULL, 0, &byte, 1, 128, &consumed) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_ws_v1_verify_client_upgrade(&byte, 1, NULL, 0, 128, &consumed) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_ws_v1_verify_client_upgrade(&byte, 1, &byte, 1, 128, NULL) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_ws_v1_verify_client_upgrade(&byte, over_isize, &byte, 1, 128, &consumed) == SLIME_HTTP_V1_ERR_INVALID_ARG);

    /* ws_encode_frame / ws_decode_frame */
    assert(slime_ws_v1_encode_frame(1, 1, NULL, 0, 0, NULL, NULL, 0, &nw) == SLIME_HTTP_V1_ERR_BUFFER_SMALL && nw == 2);
    assert(slime_ws_v1_encode_frame(1, 1, NULL, 0, 0, NULL, out, 1, &nw) == SLIME_HTTP_V1_ERR_BUFFER_SMALL && nw == 2);
    assert(slime_ws_v1_encode_frame(1, 1, NULL, 0, 0, NULL, out, 2, &nw) == SLIME_HTTP_V1_OK && nw == 2);
    assert(slime_ws_v1_encode_frame(1, 1, NULL, 0, 2, mask, out, 6, &nw) == SLIME_HTTP_V1_OK && nw == 6);
    assert(slime_ws_v1_encode_frame(1, 1, NULL, 0, 2, NULL, out, sizeof(out), &nw) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_ws_v1_encode_frame(1, 1, NULL, 1, 0, NULL, out, sizeof(out), &nw) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_ws_v1_encode_frame(1, 1, &byte, 1, 0, NULL, out, over_isize, &nw) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_ws_v1_encode_frame(1, 1, &byte, 1, 0, NULL, out, sizeof(out), NULL) == SLIME_HTTP_V1_ERR_INVALID_ARG);

    assert(slime_ws_v1_decode_frame(NULL, 0, 1, 16, &fm, NULL, 0) == SLIME_HTTP_V1_ERR_INCOMPLETE);
    assert(slime_ws_v1_decode_frame(NULL, 1, 1, 16, &fm, NULL, 0) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_ws_v1_decode_frame(&byte, 1, 1, 16, NULL, NULL, 0) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_ws_v1_decode_frame(&byte, 1, 1, 16, &fm, NULL, 1) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_ws_v1_decode_frame(&byte, 1, 1, 16, &fm, out, over_isize) == SLIME_HTTP_V1_ERR_INVALID_ARG);

    /* ws_session_* */
    assert(slime_ws_v1_session_open(SIZE_MAX, SIZE_MAX, NULL) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_ws_v1_session_open(SIZE_MAX, SIZE_MAX, &h) == SLIME_HTTP_V1_OK && h != 0);
    assert(slime_ws_v1_session_close_frame(h, 1000, NULL, sizeof(out), &nw) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_ws_v1_session_close_frame(h, 1000, out, sizeof(out), NULL) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_ws_v1_session_close_frame(h, 1000, out, over_isize, &nw) == SLIME_HTTP_V1_ERR_INVALID_ARG);
    assert(slime_ws_v1_session_close_frame(h, 1000, out, 3, &nw) == SLIME_HTTP_V1_ERR_BUFFER_SMALL && nw == 4);
    assert(slime_ws_v1_session_close_frame(h, 1000, out, 4, &nw) == SLIME_HTTP_V1_OK && nw == 4);
    assert(slime_ws_v1_session_close_frame(h & 0xffffffffULL, 1000, out, sizeof(out), &nw) == SLIME_HTTP_V1_ERR_STALE_HANDLE);
    assert(slime_ws_v1_session_destroy(h & 0xffffffffULL) == SLIME_HTTP_V1_ERR_STALE_HANDLE);
    assert(slime_ws_v1_session_destroy(h) == SLIME_HTTP_V1_OK);
    assert(slime_ws_v1_session_destroy(h) == SLIME_HTTP_V1_ERR_STALE_HANDLE);
}

static void test_large_heap_roundtrips(void) {
    /* Exercise LibcAlloc grow/shrink/free paths with chunked HTTP and 64-bit WS frames. */
    const size_t sizes[] = { 0, 1, 125, 126, 16383, 16384, 16385, 65535, 65536, 70000 };
    const uint8_t mask[4] = { 0x12, 0x34, 0x56, 0x78 };
    for (size_t i = 0; i < sizeof(sizes) / sizeof(sizes[0]); i++) {
        size_t n = sizes[i];
        uint8_t *payload = n ? (uint8_t *)malloc(n) : NULL;
        for (size_t j = 0; j < n; j++) {
            payload[j] = (uint8_t)((j * 13 + i) & 0xff);
        }
        size_t wire_cap = n + 64;
        uint8_t *wire = (uint8_t *)malloc(wire_cap);
        uint8_t *dec = n ? (uint8_t *)malloc(n) : NULL;
        size_t nw = 0;
        assert(slime_ws_v1_encode_frame(1, 2, payload, n, 1, mask, wire, wire_cap, &nw) == SLIME_HTTP_V1_OK);
        slime_ws_frame_meta_v1_t fm;
        assert(slime_ws_v1_decode_frame(wire, nw, 2, n, &fm, dec, n) == SLIME_HTTP_V1_OK);
        assert(fm.payload_len == n && fm.consumed == nw);
        if (n > 0) {
            assert(memcmp(dec, payload, n) == 0);
        }
        size_t hcap = n + n / 8 + 4096;
        uint8_t *hbuf = (uint8_t *)malloc(hcap);
        uint8_t *hbody = n ? (uint8_t *)malloc(n) : NULL;
        size_t hw = 0, consumed = 0, hcount = 0, blen = 0;
        uint16_t status = 0;
        uint32_t flags = 0;
        slime_http_header_span_v1_t hdrs[8];
        slime_http_config_v1_t cfg = { 8, 1024, n, 1000000ULL };
        assert(slime_http_v1_encode_response(
                   200, (const uint8_t *)"OK", 2, NULL, 0, payload, n,
                   SLIME_HTTP_FLAG_CHUNKED | SLIME_HTTP_FLAG_KEEP_ALIVE,
                   hbuf, hcap, &hw) == SLIME_HTTP_V1_OK);
        assert(slime_http_v1_parse_response(
                   &cfg, hbuf, hw, &status, &flags, &consumed, hdrs, 8, &hcount,
                   hbody, n, &blen) == SLIME_HTTP_V1_OK);
        assert(status == 200 && consumed == hw && blen == n);
        if (n > 0) {
            assert(memcmp(hbody, payload, n) == 0);
        }
        free(dec);
        free(wire);
        free(payload);
        free(hbody);
        free(hbuf);
    }
}

typedef struct {
    uint64_t seed;
} worker_arg_t;

static void *ws_worker(void *arg) {
    uint64_t s = ((worker_arg_t *)arg)->seed;
    uint8_t buf[16];
    size_t nw = 0;
    for (int iter = 0; iter < 200; iter++) {
        uint64_t h1 = 0, h2 = 0;
        assert(slime_ws_v1_session_open(1024, 4096, &h1) == SLIME_HTTP_V1_OK && h1 != 0);
        assert(slime_ws_v1_session_open(2048, 8192, &h2) == SLIME_HTTP_V1_OK && h2 != 0 && h2 != h1);
        assert(slime_ws_v1_session_close_frame(h1, 1000, buf, sizeof(buf), &nw) == SLIME_HTTP_V1_OK && nw == 4);
        assert(slime_ws_v1_session_destroy(h1) == SLIME_HTTP_V1_OK);
        assert(slime_ws_v1_session_destroy(h1) == SLIME_HTTP_V1_ERR_STALE_HANDLE);
        assert(slime_ws_v1_session_close_frame(h1, 1000, buf, sizeof(buf), &nw) == SLIME_HTTP_V1_ERR_STALE_HANDLE);
        /* Exercise random stale handle probes alongside live ops. */
        uint64_t bogus = rng_next(&s);
        if (bogus != h2) {
            check_rc(slime_ws_v1_session_close_frame(bogus, 1000, buf, sizeof(buf), &nw));
        }
        assert(slime_ws_v1_session_destroy(h2) == SLIME_HTTP_V1_OK);
    }
    return NULL;
}

static void test_concurrent_spin_table(void) {
    enum { NTHREADS = 8 };
    pthread_t th[NTHREADS];
    worker_arg_t args[NTHREADS];
    for (int i = 0; i < NTHREADS; i++) {
        args[i].seed = 0x9e3779b97f4a7c15ULL ^ (uint64_t)(i + 1) * 0xbf58476d1ce4e5b9ULL;
        assert(pthread_create(&th[i], NULL, ws_worker, &args[i]) == 0);
    }
    for (int i = 0; i < NTHREADS; i++) {
        assert(pthread_join(th[i], NULL) == 0);
    }
}

static void test_byte_mutation_fuzz_and_span_bounds(void) {
    slime_http_config_v1_t cfg = { 8, 512, 512, 1000000ULL };
    slime_http_req_meta_v1_t meta;
    slime_http_header_span_v1_t hdrs[8];
    slime_ws_frame_meta_v1_t fm;
    uint8_t input[512];
    uint8_t body[512];
    uint8_t resp[256];
    uint16_t status = 0;
    uint32_t flags = 0;
    size_t consumed = 0, hcount = 0, blen = 0, nw = 0;
    uint64_t seed = 0xdeadbeefcafebabeULL;
    const char *seed_req = "POST /x HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n";
    const char *seed_resp = "HTTP/1.1 200 OK\r\nX-A: 1\r\nContent-Length: 3\r\n\r\nabc";

    for (size_t i = 0; i < 100000; i++) {
        size_t len = (size_t)(rng_next(&seed) % sizeof(input));
        if (i % 3 == 0 && len >= 16) {
            size_t slen = strlen(seed_req);
            size_t copy = len < slen ? len : slen;
            memcpy(input, seed_req, copy);
            for (size_t j = copy; j < len; j++) input[j] = (uint8_t)rng_next(&seed);
            int flips = 1 + (int)(rng_next(&seed) % 4);
            for (int f = 0; f < flips; f++) input[rng_next(&seed) % len] = (uint8_t)rng_next(&seed);
        } else if (i % 3 == 1 && len >= 16) {
            size_t slen = strlen(seed_resp);
            size_t copy = len < slen ? len : slen;
            memcpy(input, seed_resp, copy);
            for (size_t j = copy; j < len; j++) input[j] = (uint8_t)rng_next(&seed);
            int flips = 1 + (int)(rng_next(&seed) % 4);
            for (int f = 0; f < flips; f++) input[rng_next(&seed) % len] = (uint8_t)rng_next(&seed);
        } else {
            for (size_t j = 0; j < len; j++) input[j] = (uint8_t)rng_next(&seed);
        }

        int32_t r1 = slime_http_v1_parse_request(&cfg, input, len, rng_next(&seed), &meta, hdrs, 8, body, sizeof(body));
        check_rc(r1);
        if (r1 == SLIME_HTTP_V1_OK) {
            assert(meta.method.offset <= len && meta.method.len <= len - meta.method.offset);
            assert(meta.target.offset <= len && meta.target.len <= len - meta.target.offset);
            assert(meta.version.offset <= len && meta.version.len <= len - meta.version.offset);
            assert(meta.consumed <= len && meta.header_count <= 8 && meta.body_len <= sizeof(body));
            for (size_t k = 0; k < meta.header_count; k++) {
                assert(hdrs[k].name.offset <= len && hdrs[k].name.len <= len - hdrs[k].name.offset);
                assert(hdrs[k].value.offset <= len && hdrs[k].value.len <= len - hdrs[k].value.offset);
            }
        }

        int32_t r2 = slime_http_v1_parse_response(&cfg, input, len, &status, &flags, &consumed, hdrs, 8, &hcount, body, sizeof(body), &blen);
        check_rc(r2);
        if (r2 == SLIME_HTTP_V1_OK) {
            assert(consumed <= len && hcount <= 8 && blen <= sizeof(body));
            for (size_t k = 0; k < hcount; k++) {
                assert(hdrs[k].name.offset <= len && hdrs[k].name.len <= len - hdrs[k].name.offset);
                assert(hdrs[k].value.offset <= len && hdrs[k].value.len <= len - hdrs[k].value.offset);
            }
        }

        int32_t r3 = slime_http_v1_parse_response_eof(&cfg, input, len, &status, &flags, &consumed, hdrs, 8, &hcount, body, sizeof(body), &blen);
        check_rc(r3);
        if (r3 == SLIME_HTTP_V1_OK) {
            assert(consumed <= len && hcount <= 8 && blen <= sizeof(body));
        }

        int32_t r4 = slime_ws_v1_decode_frame(input, len, (uint8_t)(rng_next(&seed) & 1), sizeof(body), &fm, body, sizeof(body));
        check_rc(r4);
        if (r4 == SLIME_HTTP_V1_OK) {
            assert(fm.consumed <= len && fm.payload_len <= sizeof(body));
        }

        check_rc(slime_ws_v1_server_upgrade(input, len, 512, resp, sizeof(resp), &nw, &consumed));
        check_rc(slime_ws_v1_verify_client_upgrade(input, len, (const uint8_t *)"dGhlIHNhbXBsZSBub25jZQ==", 24, 512, &consumed));
    }
}

int main(void) {
    test_every_entrypoint_null_and_bounds();
    test_large_heap_roundtrips();
    test_concurrent_spin_table();
    test_byte_mutation_fuzz_and_span_bounds();
    printf("ALL independent review_ffi_stress checks passed.\n");
    return 0;
}
