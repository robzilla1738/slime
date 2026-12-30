/* Independent review tests for slime_http_v1_parse_response header line-start matching. */
#include "slime_http_v1.h"

#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

typedef struct {
    const char *name;
    const char *value;
} kv_t;

static void check_resp(
    const char *raw_str,
    int eof,
    uint16_t want_status,
    const kv_t *want_hdrs,
    size_t want_hcount,
    const char *want_body) {
    const uint8_t *raw = (const uint8_t *)raw_str;
    const size_t raw_len = strlen(raw_str);
    uint16_t status = 0;
    uint32_t flags = 0;
    size_t consumed = 0;
    slime_http_header_span_v1_t hdrs[16];
    memset(hdrs, 0, sizeof(hdrs));
    size_t hcount = 0;
    uint8_t body[128];
    memset(body, 0, sizeof(body));
    size_t body_len = 0;

    const int32_t rc = eof
        ? slime_http_v1_parse_response_eof(
              NULL, raw, raw_len, &status, &flags, &consumed,
              hdrs, 16, &hcount, body, sizeof(body), &body_len)
        : slime_http_v1_parse_response(
              NULL, raw, raw_len, &status, &flags, &consumed,
              hdrs, 16, &hcount, body, sizeof(body), &body_len);
    assert(rc == SLIME_HTTP_V1_OK);
    assert(status == want_status);
    assert(consumed == raw_len);
    assert(hcount == want_hcount);
    for (size_t i = 0; i < want_hcount; i++) {
        const size_t wn = strlen(want_hdrs[i].name);
        const size_t wv = strlen(want_hdrs[i].value);
        assert(hdrs[i].name.offset + hdrs[i].name.len <= raw_len);
        assert(hdrs[i].value.offset + hdrs[i].value.len <= raw_len);
        assert(hdrs[i].name.len == wn);
        assert(memcmp(raw + hdrs[i].name.offset, want_hdrs[i].name, wn) == 0);
        assert(hdrs[i].value.len == wv);
        assert(memcmp(raw + hdrs[i].value.offset, want_hdrs[i].value, wv) == 0);
    }
    const size_t wb = strlen(want_body);
    assert(body_len == wb);
    assert(memcmp(body, want_body, wb) == 0);
}

static void check_rejected(const char *raw_str, int eof) {
    const uint8_t *raw = (const uint8_t *)raw_str;
    const size_t raw_len = strlen(raw_str);
    uint16_t status = 0;
    uint32_t flags = 0;
    size_t consumed = 0;
    slime_http_header_span_v1_t hdrs[16];
    size_t hcount = 0;
    uint8_t body[128];
    size_t body_len = 0;

    const int32_t rc = eof
        ? slime_http_v1_parse_response_eof(
              NULL, raw, raw_len, &status, &flags, &consumed,
              hdrs, 16, &hcount, body, sizeof(body), &body_len)
        : slime_http_v1_parse_response(
              NULL, raw, raw_len, &status, &flags, &consumed,
              hdrs, 16, &hcount, body, sizeof(body), &body_len);
    assert(rc == SLIME_HTTP_V1_ERR_MALFORMED);
    assert(rc != SLIME_HTTP_V1_ERR_PANIC);
}

int main(void) {
    /* Prefix/suffix/substring collisions, case preservation, duplicates, OWS, empty, tight. */
    const char *tricky =
        "HTTP/1.1 200 OK\r\n"
        "x-content-length: 99\r\n"
        "content-length-extra: 88\r\n"
        "X-Wrap: content-length: 77\r\n"
        "Content-Length: 5\r\n"
        "X-Empty:\r\n"
        "X-OWS: \t  \t \r\n"
        "X-Tight:val\r\n"
        "X-Pad: \t  padded value  \t\r\n"
        "Set-Cookie: a=1\r\n"
        "Set-Cookie: b=2\r\n"
        "X-Foo: Foo: 1\r\n"
        "Foo: 2\r\n"
        "\r\n"
        "hello";
    const kv_t want_tricky[] = {
        {"x-content-length", "99"},
        {"content-length-extra", "88"},
        {"X-Wrap", "content-length: 77"},
        {"Content-Length", "5"},
        {"X-Empty", ""},
        {"X-OWS", ""},
        {"X-Tight", "val"},
        {"X-Pad", "padded value"},
        {"Set-Cookie", "a=1"},
        {"Set-Cookie", "b=2"},
        {"X-Foo", "Foo: 1"},
        {"Foo", "2"},
    };
    check_resp(tricky, 0, 200, want_tricky, 12, "hello");
    check_resp(tricky, 1, 200, want_tricky, 12, "hello");

    /* Close-delimited EOF body containing fake header lines. */
    const char *eof_resp =
        "HTTP/1.0 200 OK\r\n"
        "X-Note: X-Inner: fake\r\n"
        "X-Inner: real\r\n"
        "\r\n"
        "X-Inner: body-fake\r\n\r\n";
    const kv_t want_eof[] = {
        {"X-Note", "X-Inner: fake"},
        {"X-Inner", "real"},
    };
    check_resp(eof_resp, 1, 200, want_eof, 2, "X-Inner: body-fake\r\n\r\n");

    /* Malformed: whitespace before colon, obs-fold, bare LF, bare CR, empty header line. */
    check_rejected("HTTP/1.1 200 OK\r\nContent-Length : 0\r\n\r\n", 0);
    check_rejected("HTTP/1.1 200 OK\r\nX-A: 1\r\n folded: 2\r\nContent-Length: 0\r\n\r\n", 0);
    check_rejected("HTTP/1.1 200 OK\r\nX-A: 1\nContent-Length: 0\r\n\r\n", 0);
    check_rejected("HTTP/1.1 200 OK\r\nX-A: 1\rContent-Length: 0\r\n\r\n", 0);
    {
        const kv_t want_a[] = {{"X-A", "1"}};
        check_resp("HTTP/1.1 200 OK\r\nX-A: 1\r\n\r\n", 1, 200, want_a, 1, "");
    }

    /* Header with Unicode NBSP (0xC2 0xA0) — verify non-panicking, in-bounds span. */
    const char *nbsp = "HTTP/1.1 200 OK\r\nX-N: \xC2\xA0hi\r\nContent-Length: 0\r\n\r\n";
    {
        uint16_t status = 0;
        uint32_t flags = 0;
        size_t consumed = 0, hcount = 0, body_len = 0;
        slime_http_header_span_v1_t hdrs[4];
        const int32_t rc = slime_http_v1_parse_response(
            NULL, (const uint8_t *)nbsp, strlen(nbsp), &status, &flags, &consumed,
            hdrs, 4, &hcount, NULL, 0, &body_len);
        assert(rc == SLIME_HTTP_V1_OK && hcount == 2);
        assert(hdrs[0].name.len == 3 && memcmp(nbsp + hdrs[0].name.offset, "X-N", 3) == 0);
        assert(hdrs[0].value.offset + hdrs[0].value.len <= strlen(nbsp));
        fprintf(stderr, "NOTE pre-existing nbsp value slice: len=%zu bytes=%02x %02x\n",
                hdrs[0].value.len,
                (unsigned char)nbsp[hdrs[0].value.offset],
                hdrs[0].value.len > 1 ? (unsigned char)nbsp[hdrs[0].value.offset + 1] : 0);
    }

    puts("PASS review_bugfix_sweep");
    return 0;
}
