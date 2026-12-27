/* Run only inside the fresh directory created by record_policy.py. */
#include "slime_runtime_record.c"
#include <assert.h>
#include <signal.h>
#include <sys/resource.h>

#ifdef SLIME_CAP_DB_ACTIVE
/* SLMP with the real little-endian field order. Compare warm encodes
 * against fresh encodes of the same bytes across each kind of edit. */
static char *render_table(const uint8_t *data, size_t n) {
    json_buf buf = {0};
    write_single_slmp_table_locked(&buf, data, n);
    char *text = json_finish(&buf);
    assert(text);
    return text;
}

static void check_prefixes(void) {
    uint8_t data[512] = "SLMP";
    put_u32_le(data + 4, 1);
    put_u16_le(data + 24, 1);
    data[26] = 't';
    put_u32_le(data + 31, 2);
    put_u16_le(data + 39, 2);
    memcpy(data + 41, "id", 2);
    put_u16_le(data + 43, 5);
    memcpy(data + 45, "title", 5);
    for (unsigned i = 0; i < 12; i++) {
        uint8_t *row = data + 50 + i * 20;
        row[0] = 1;
        put_u64_le(row + 1, i);
        row[9] = 3;
        put_u32_le(row + 10, 6);
        memcpy(row + 14, "public", 6);
    }

    const unsigned counts[] = {8, 8, 12, 12, 10, 10, 10, 10, 0};
    for (unsigned i = 0; i < sizeof(counts) / sizeof(counts[0]); i++) {
        size_t len = 50 + 20 * counts[i];
        put_u32_le(data + 35, counts[i]);
        if (i == 1) put_u64_le(data + 8, 812);
        if (i == 3) memcpy(data + 64, "edited", 6);
        if (i == 5) memcpy(data + 45, "token", 5);
        if (i == 6) memcpy(data + 45, "other", 5);
        if (i == 7) memcpy(data + 64, "secret", 6);
        char *warm = render_table(data, len);
        clear_prefixes_locked();
        char *cold = render_table(data, len);
        assert(!strcmp(warm, cold));
        row_prefix *entry = &s_prefixes[fnv1a64(data + 26, 1) % 4];
        if (i == 5 || i == 7) {
            assert(!entry->bytes && strstr(warm, "<REDACTED>"));
            assert(!strstr(warm, "secret"));
        } else {
            assert(entry->rows == counts[i]);
        }
        free(warm);
        free(cold);
    }
    clear_prefixes_locked();
}
#endif

static void check_json(void) {
    const char bytes[] = "text\0API_KEY";
    assert(matches_deny_rule(bytes, sizeof(bytes) - 1u));
    const char *payload = "{\"password\":{\"user\":\"abc\"},\"text\":\"a\\n界\"}";
    json_buf body = {0};
    write_redacted_body_locked(&body, (const uint8_t *)payload, strlen(payload), 0);
    char *out = json_finish(&body);
    assert(out);
    assert(!strcmp(out, "\"{\\\"password\\\":\\\"<REDACTED>\\\",\\\"text\\\":\\\"a\\\\n界\\\"}\""));
    free(out);

    json_buf numbers = {0};
    json_int(&numbers, INT64_MIN);
    json_char(&numbers, ',');
    json_uint(&numbers, UINT64_MAX);
    json_format(&numbers, ":%0600u", 12u);
    out = json_finish(&numbers);
    assert(out && !strncmp(out, "-9223372036854775808,18446744073709551615:", 42));
    assert(numbers.len == 642 && !strcmp(out + 640, "12"));
    free(out);
    json_buf failed = {0};
    json_text(&failed, "{}");
    assert(!json_reserve(&failed, SIZE_MAX) && !json_finish(&failed));

    assert(!denied_label_locked("label", 5));
    assert(parse_policy("deny_fields = [\"label\"]"));
    assert(denied_label_locked("label", 5));
    /* Collision on the same cache slot and length must still check bytes. */
    assert(fnv1a64((const uint8_t *)"label", 5) % 64 == fnv1a64((const uint8_t *)"x0002", 5) % 64);
    assert(!denied_label_locked("x0002", 5));
    assert(denied_label_locked("label", 5));
    assert(denied_label_locked("LABEL", 5));
    clear_strings(&s_extra_deny, &s_extra_deny_len, &s_extra_deny_cap);
}

#ifdef SLIME_RECORD_HEAP
static void request_part(uint64_t id, const char *data) {
    slime_runtime_record_net_read(id, (const uint8_t *)data, strlen(data));
}

static void response_parts(uint64_t id) {
    const char *header = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{";
    slime_runtime_record_net_write(id, (const uint8_t *)header, strlen(header));
    slime_runtime_record_net_write(id, (const uint8_t *)"}", 1);
}

static void check_keepalive(const char *output, int pipelined) {
    char *args[] = {"probe", "--record-out", (char *)output};
    slime_runtime_record_init(3, args);
    assert(s_rec_enabled);
    const uint64_t primary = (UINT64_C(1) << 32) | 101u;
    const uint64_t other = (UINT64_C(1) << 32) | 102u;
    const char *next = "GET /second HTTP/1.1\r\nHost: local\r\n\r\n";
    slime_runtime_record_net_accept(primary);
    request_part(primary, "POST /first HTTP/1.1\r\nX-Request-Id: alpha\r\nContent-Length: 2\r\n\r\n{");
    assert(!s_active_requests);
    request_part(primary, "}");
    assert(s_active_requests == 1 && !strcmp(s_sole_request, "alpha"));
    if (pipelined) {
        request_part(primary, next);
        assert(!s_rec_complete && s_rec_dropped_events);
    } else {
        slime_runtime_record_net_accept(other);
        request_part(other, "GET /parallel HTTP/1.1\r\nX-Request-Id: beta\r\n\r\n");
        assert(s_active_requests == 2 && !s_sole_request);
        slime_runtime_record_http_copy(37);
        response_parts(other);
        assert(s_active_requests == 1 && !s_sole_request);
        slime_runtime_record_net_close(other);
    }
    response_parts(primary);
    assert(!s_active_requests && !s_sole_request);
    if (!pipelined) {
        request_part(primary, next);
        assert(s_active_requests == 1 && !strcmp(s_sole_request, "req_1"));
        slime_runtime_record_http_copy(11);
        response_parts(primary);
        assert(s_rec_complete && !s_active_requests);
    }
    slime_runtime_record_net_close(primary);
}

#endif
int main(int argc, char **argv) {
#ifdef SLIME_RECORD_HEAP
    if (argc == 2) {
        assert(unsetenv("SLIME_RECORD_POLICY") == 0);
        check_keepalive(argv[1], !strcmp(argv[1], "pipeline.slimerun"));
        return 0;
    }
#else
    (void)argc;
    (void)argv;
#endif
    check_json();
#ifdef SLIME_CAP_DB_ACTIVE
    check_prefixes();
#endif
    char *args[] = {"probe", "--record-out", "prior.slimerun"};
    assert(unsetenv("SLIME_RECORD_POLICY") == 0);
    char *missing[] = {"probe", "--record-out", args[2], "--record-policy"};
    slime_runtime_record_init(4, missing);
    assert(!s_rec_enabled);
    char *repeated[] = {"probe", "--record-out", args[2], "--record-out", args[2]};
    slime_runtime_record_init(5, repeated);
    assert(!s_rec_enabled);
    /* A zero-event policy stores no payload, but still counts every
     * omitted frame, including its 22-byte prefix. A fresh initialization
     * below must restore both budgets and clear the overflow state. */
    assert(parse_policy("max_ring_events = 0"));
    push_frame_locked(1, strdup("{}"), 2);
    push_frame_locked(1, strdup("[1]"), 3);
    assert(s_frame_full && !s_rec_complete && !strcmp(s_incomplete_reason, "ring_overflow"));
    assert(!s_frames_len && !s_frames_cap && !s_rec_bytes);
    assert(s_rec_dropped_events == 2 && s_rec_dropped_bytes == 49);

    slime_runtime_record_init(3, args);
    assert(s_rec_enabled);
    assert(parse_policy("max_bytes = 48"));
    push_frame_locked(1, strdup("{}"), 2);
    push_frame_locked(1, strdup("{}"), 2);
    assert(s_rec_complete && s_rec_bytes == 48 && s_frames_len == 2);

    s_frame_budget = 72;
    push_frame_locked(1, strdup("[1]"), 3);
    push_frame_locked(1, strdup("{}"), 2);
    assert(!s_rec_complete && s_rec_bytes == 48 && s_frames_len == 2);
    assert(s_rec_dropped_bytes == 49 && s_rec_dropped_events == 2);

    FILE *prior = fopen(args[2], "wbx");
    assert(prior && fputs("prior", prior) >= 0 && fclose(prior) == 0);
    /* Force a real short write in this process only. */
    assert(signal(SIGXFSZ, SIG_IGN) != SIG_ERR);
    struct rlimit limit = {32, 32};
    assert(setrlimit(RLIMIT_FSIZE, &limit) == 0);
    slime_runtime_record_finish(0);
    prior = fopen(args[2], "rb");
    char buf[6] = {0};
    assert(prior && fread(buf, 1, sizeof(buf), prior) == 5 && !strcmp(buf, "prior"));
    assert(!fclose(prior));
    return 0;
}
