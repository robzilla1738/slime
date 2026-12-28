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
    write_single_slmp_table(&buf, data, n, NULL);
    char *text = json_finish(&buf);
    assert(text);
    return text;
}

/* A complete wide table, every shorter prefix, and a damaged cell.
 * Exercise both the inline and heap column descriptor paths. */
static void check_snapshots(void) {
    for (unsigned cols = 16; cols <= 17; ++cols) {
        uint8_t bytes[512] = "SLMB";
        put_u32_le(bytes + 4, 1);
        uint8_t *data = bytes + 12;
        memcpy(data, "SLMP", 4);
        put_u32_le(data + 4, 1);
        put_u16_le(data + 24, 1);
        data[26] = 't';
        put_u32_le(data + 31, cols);
        put_u32_le(data + 35, 1);
        size_t pos = 39;
        for (unsigned i = 0; i < cols; ++i) {
            put_u16_le(data + pos, 1);
            data[pos + 2] = 'a' + i;
            pos += 3;
        }
        size_t row = pos;
        for (unsigned i = 0; i < cols; ++i) {
            data[pos++] = 1;
            put_u64_le(data + pos, 100 + i);
            pos += 8;
        }
        put_u32_le(bytes + 8, pos);
        json_buf good = {0};
        write_slmb_tables_json(&good, bytes, pos + 12, NULL);
        char *json = json_finish(&good);
        assert(json && strstr(json, "\"pk\":\"100\"") && strstr(json, "\"v\":115}"));
        assert((strstr(json, "\"v\":116}") != NULL) == (cols == 17));
        free(json);
        for (size_t n = 0; n < pos + 12; ++n) {
            json_buf short_batch = {0};
            write_slmb_tables_json(&short_batch, bytes, n, NULL);
            assert(short_batch.failed == JSON_BAD_SNAPSHOT && !json_finish(&short_batch));
            if (n >= pos) continue;
            json_buf short_table = {0};
            write_single_slmp_table(&short_table, data, n, NULL);
            assert(short_table.failed == JSON_BAD_SNAPSHOT && !json_finish(&short_table));
        }
        data[row + 9] = 81;
        json_buf damaged = {0};
        write_slmb_tables_json(&damaged, bytes, pos + 12, NULL);
        assert(!finish_event_locked(&damaged));
        assert(!s_rec_complete && !strcmp(s_incomplete_reason, "invalid_store_snapshot"));
    }
}

static void check_prefixes(void) {
    uint8_t data[4096] = "SLMP";
    put_u32_le(data + 4, 1);
    put_u16_le(data + 24, 1);
    data[26] = 't';
    put_u32_le(data + 31, 2);
    put_u16_le(data + 39, 2);
    memcpy(data + 41, "id", 2);
    put_u16_le(data + 43, 5);
    memcpy(data + 45, "title", 5);
    for (unsigned i = 0; i < 150; i++) {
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

    /* Compare an incrementally growing prefix with a cold rendering of
     * the exact same snapshot, including both reallocation and saturation. */
    row_prefix *slot = &s_prefixes[fnv1a64(data + 26, 1) % 4];
    size_t old_budget = s_frame_budget;
    s_frame_budget = 4 * 8192;
    memcpy(data + 64, "edited", 6);
    unsigned reserved = 0, appended = 0, full = 0;
    for (unsigned n = 8; n <= 150; ++n) {
        size_t len = 50 + 20 * n;
        put_u32_le(data + 35, n);
        size_t raw_cap = slot->raw_cap, encoded_cap = slot->encoded_cap;
        char *warm = render_table(data, len);
        assert(slot->raw_cap + slot->encoded_cap <= 8192);
        if (slot->rows < n) full++;
        else if (raw_cap == slot->raw_cap && encoded_cap == slot->encoded_cap) appended++;
        else reserved++;
        row_prefix saved = *slot;
        *slot = (row_prefix){0};
        char *cold = render_table(data, len);
        assert(!strcmp(warm, cold));
        free(warm);
        free(cold);
        free(slot->bytes);
        *slot = saved;
    }
    assert(reserved > 1 && appended && full);
    s_frame_budget = old_budget;
    clear_prefixes_locked();
}
#endif

static void push_test_json(const char *text) {
    size_t n = strlen(text);
    json_buf frame = {.data = strdup(text), .len = n, .cap = n + 1};
    assert(frame.data);
    push_frame_locked(1, &frame);
}

/* Exercise publication, spill, abandonment and the exact byte boundary
 * without invoking the archive writer or allocating a second frame array. */
static void check_frame_storage(void) {
    json_buf first = {0};
    begin_event(&first, 1, "HandleOpen", 1, 1, 0);
    json_text(&first, "{}");
    finish_handle_event_locked(&first, 1, "first");
    assert(s_frames_len == 1 && !s_frames[0].borrowed);
    char *saved = strdup(s_frames[0].json);
    assert(saved && s_tail.cap > 512);
    char *tail = s_tail.data;

    json_buf failed = {0};
    begin_event(&failed, 1, "HandleOpen", 2, 1, 0);
    assert(failed.borrowed && failed.data == tail);
    assert(!json_reserve(&failed, SIZE_MAX) && !json_finish(&failed));
    assert(s_tail.data == tail && !strcmp(s_frames[0].json, saved));

    json_buf next = {0};
    begin_event(&next, 1, "HandleOpen", 2, 1, 0);
    json_text(&next, "{}");
    finish_handle_event_locked(&next, 1, "next");
    assert(s_frames_len == 2 && s_frames[1].borrowed && s_frames[1].json == tail);
    assert(strstr(s_frames[1].json, "\"request_id\":\"next\""));
    json_buf spill = {0};
    begin_event(&spill, 1, "HandleOpen", 3, 1, 0);
    assert(spill.borrowed);
    size_t len = spill.len;
    char *original = spill.data;
    assert(json_reserve(&spill, spill.cap));
    assert(!spill.borrowed && !memcmp(spill.data, original, len));
    json_text(&spill, "{}");
    finish_handle_event_locked(&spill, 1, "spill");
    assert(s_frames_len == 3 && !s_frames[2].borrowed);
    assert(!strcmp(s_frames[0].json, saved));
    free(saved);

    size_t prior = s_rec_bytes;
    tail = s_tail.data;
    s_frame_budget = prior + 23;
    json_buf rejected = s_tail;
    json_text(&rejected, "{}");
    assert(json_finish(&rejected));
    push_frame_locked(1, &rejected);
    assert(s_frames_len == 3 && s_rec_bytes == prior && s_frame_full);
    assert(!s_rec_complete && s_rec_dropped_events == 1 && s_rec_dropped_bytes == 24);
    assert(s_tail.data == tail);
    on_exit_flush();
    assert(!s_frames && !s_tail.cap && !s_tail.data);
}

static void check_decimal(uint64_t value) {
    char expected[21], data[21];
    int n = snprintf(expected, sizeof(expected), "%" PRIu64, value);
    assert(n > 0 && (size_t)n < sizeof(expected));
    json_buf out = {.data = data, .cap = (size_t)n + 1, .borrowed = 1};
    json_uint(&out, value);
    assert(json_finish(&out) == data && !strcmp(data, expected));
}

static void check_serializers(void) {
    /* All pairs including internal zeroes, plus every decimal width change. */
    for (uint64_t i = 0; i < 10000; i++) check_decimal(i);
    for (uint64_t p = 1; ; p *= 10) {
        check_decimal(p - 1);
        check_decimal(p);
        check_decimal(p + 1);
        if (p > UINT64_MAX / 10) break;
    }
    check_decimal(UINT64_MAX);
    char bytes[4] = "x";
    json_buf failed = {.data = bytes, .cap = sizeof(bytes), .len = 1, .borrowed = 1};
    assert(!json_reserve(&failed, SIZE_MAX - failed.len) && failed.failed == JSON_OOM);
    json_uint(&failed, 5); /* Would otherwise fit. Failure must remain sticky. */
    assert(!json_finish(&failed) && failed.len == 1 && !strcmp(bytes, "x"));

#ifdef SLIME_RECORD_HEAP
    json_buf out = {0};
    assert(!s_heap_invalid && !s_heap_live);
    heap_snap_t snap = {
        .has_copy = 1, .has_heap = 1,
        .copy_ops = 9, .copy_bytes = 10,
        .count = 99, .bytes = UINT64_MAX, .peak = 12345,
        .start = 12, .live_end = s_heap_live,
        .new_peak = 4567, .new_live = 0,
    };
    write_heap_snap(&out, &snap);
    assert(json_finish(&out) && !strcmp(out.data,
            ",\"http_copies\":{\"operations\":9,\"bytes\":10}"
            ",\"slime_heap\":{\"allocations\":99,\"allocated_bytes\":18446744073709551615,"
            "\"peak_live_bytes\":12345,\"live_start_bytes\":12,\"live_end_bytes\":0,"
            "\"peak_new_live_bytes\":4567,\"new_live_end_bytes\":0}"));
    free(out.data);
#endif
}

static void check_label_probes(void) {
    /* Same-length collisions starting at the final slot exercise wraparound,
     * full-probe eviction and policy invalidation beyond the home slot. */
    char keys[10][6];
    size_t count = sizeof(s_public_labels) / sizeof(s_public_labels[0]);
    size_t n = 0;
    for (unsigned i = 0; n < 10 && i < 10000; i++) {
        assert(snprintf(keys[n], sizeof(keys[n]), "x%04u", i) == 5);
        if (fnv1a64((const uint8_t *)keys[n], 5) % count == count - 1) n++;
    }
    assert(n == 10 && parse_policy(""));
    for (size_t i = 0; i < n; i++) assert(!denied_label_locked(keys[i], 5));
    assert(s_public_labels[0].len == 5 && !memcmp(s_public_labels[0].text, keys[1], 5));
    char policy[64];
    snprintf(policy, sizeof(policy), "deny_fields = [\"%s\"]", keys[1]);
    assert(parse_policy(policy));
    for (size_t i = n; i-- > 0; )
        assert(denied_label_locked(keys[i], 5) == (i == 1));
    assert(denied_label_locked(keys[1], 5));
    for (size_t i = 0; k_mandatory_deny[i]; i++)
        assert(denied_label_locked(k_mandatory_deny[i], strlen(k_mandatory_deny[i])));
    char long_name[sizeof(s_public_labels[0].text) + 1];
    memset(long_name, 'x', sizeof(long_name));
    memcpy(long_name + sizeof(long_name) - 6, "\0ToKeN", 6);
    assert(!denied_label_locked(long_name, sizeof(long_name) - 1));
    assert(denied_label_locked(long_name, sizeof(long_name)));
    clear_strings(&s_extra_deny, &s_extra_deny_len, &s_extra_deny_cap);
}

static void check_json(void) {
    check_serializers();
    check_label_probes();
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
    /* Single-pass deny matcher must match legacy tolower+strstr on every rule and edge case. */
    const char *probes[] = {
        "", "hello", "passw", "toke", "autho", "API_KEY", "x\0token",
        "{\"id\":1,\"sku\":101,\"qty\":1}", "MyCustomZ", "x", "PASSphrase!",
        "{\"order\":{\"id\":1,\"sku\":101,\"qty\":1},\"amount\":1500}",
    };
    const size_t probe_lens[] = {0, 5, 5, 4, 5, 7, 7, 25, 9, 1, 11, 51};
    assert(parse_policy("deny_fields = [\"mycustomz\", \"x\"]"));
    for (size_t i = 0; i < sizeof(probes) / sizeof(probes[0]); i++) {
        assert(matches_deny_rule(probes[i], probe_lens[i]) ==
               matches_deny_rule_fallback(probes[i], probe_lens[i]));
    }
    for (size_t i = 0; k_mandatory_deny[i]; i++) {
        const char *w = k_mandatory_deny[i];
        assert(matches_deny_rule(w, strlen(w)) == 1);
    }
    /* Verify TLS public-label cache invalidates when policy changes. */
    assert(parse_policy(""));
    assert(!tls_denied_label("tls_key", 7));
    assert(parse_policy("deny_fields = [\"tls_key\"]"));
    assert(tls_denied_label("tls_key", 7));
    clear_strings(&s_extra_deny, &s_extra_deny_len, &s_extra_deny_cap);
    assert(!tls_denied_label("tls_key", 7));
}

#ifdef SLIME_RECORD_HEAP
static void request_part(uint64_t id, const char *data) {
    slime_runtime_record_net_read(id, (const uint8_t *)data, strlen(data));
    rec_drain_encoder();
}

static void response_parts(uint64_t id) {
    const char *header = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{";
    slime_runtime_record_net_write(id, (const uint8_t *)header, strlen(header));
    slime_runtime_record_net_write(id, (const uint8_t *)"}", 1);
    rec_drain_encoder();
}

typedef struct {
    void *ptr;
    pthread_mutex_t mu;
    pthread_cond_t cv;
    int ready;
} handoff_t;

static void *handoff_producer(void *arg) {
    handoff_t *h = (handoff_t *)arg;
    slime_runtime_record_alloc(h->ptr, 64);
    slime_runtime_record_tls_flush();
    assert(!pthread_mutex_lock(&h->mu));
    h->ready = 1;
    assert(!pthread_cond_signal(&h->cv));
    assert(!pthread_mutex_unlock(&h->mu));
    return NULL;
}

static void *handoff_consumer(void *arg) {
    handoff_t *h = (handoff_t *)arg;
    assert(!pthread_mutex_lock(&h->mu));
    while (!h->ready) assert(!pthread_cond_wait(&h->cv, &h->mu));
    assert(!pthread_mutex_unlock(&h->mu));
    slime_runtime_record_free(h->ptr);
    slime_runtime_record_tls_flush();
    return NULL;
}

/* The first rendezvous forces all eight allocations to be live at once,
 * so a single response has deterministic peak and cumulative evidence. */
enum { WORKERS = 8, REPEATS = 512 };
static pthread_mutex_t ready_mu = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t ready_cv = PTHREAD_COND_INITIALIZER;
static size_t ready_count;

static void *reuse_worker(void *arg) {
    for (size_t i = 0; i < REPEATS; ++i) {
        slime_runtime_record_alloc(arg, 32);
        if (!i) {
            /* Match Slime sync points (st_thread_start / slime_chan_*): flush
             * caller TLS before publishing at a cross-thread rendezvous. */
            slime_runtime_record_tls_flush();
            assert(!pthread_mutex_lock(&ready_mu));
            if (++ready_count == WORKERS) assert(!pthread_cond_broadcast(&ready_cv));
            while (ready_count < WORKERS) assert(!pthread_cond_wait(&ready_cv, &ready_mu));
            assert(!pthread_mutex_unlock(&ready_mu));
        }
        slime_runtime_record_free(arg);
    }
    return NULL;
}

static void check_reuse(void) {
    char *args[] = {"probe", "--record-out", "pool.slimerun"};
    slime_runtime_record_init(3, args);
    assert(s_rec_enabled);
    /* Exercise open-addressed growth past HEAP_INIT_CAP and backward-shift delete. */
    uint8_t items[2500];
    for (size_t i = 0; i < sizeof(items); ++i) slime_runtime_record_alloc(&items[i], 1);
    rec_drain_encoder();
    assert(!s_heap_invalid && s_heap_used == sizeof(items) && s_heap_live == sizeof(items));
    assert(s_heap_cap >= HEAP_INIT_CAP * 2u);
    for (size_t i = 0; i < sizeof(items); i += 2) slime_runtime_record_free(&items[i]);
    for (size_t i = 1; i < sizeof(items); i += 2) slime_runtime_record_free(&items[i]);
    rec_drain_encoder();
    assert(!s_heap_invalid && !s_heap_used && !s_heap_live);
    slime_runtime_record_alloc(items, 19);
    rec_drain_encoder();
    assert(s_heap_used == 1 && s_heap_live == 19);
    slime_runtime_record_free(items);
    rec_drain_encoder();
    assert(!s_heap_used && !s_heap_live);
    /* Exercise cross-thread alloc -> tls_flush -> channel-style handoff -> free. */
    handoff_t ho = {.ptr = items, .mu = PTHREAD_MUTEX_INITIALIZER, .cv = PTHREAD_COND_INITIALIZER};
    pthread_t prod, cons;
    assert(!pthread_create(&cons, NULL, handoff_consumer, &ho));
    assert(!pthread_create(&prod, NULL, handoff_producer, &ho));
    assert(!pthread_join(prod, NULL));
    assert(!pthread_join(cons, NULL));
    rec_drain_encoder();
    assert(!s_heap_invalid && !s_heap_used && !s_heap_live);
    const uint64_t h = UINT64_C(1) << 32 | 99u;
    slime_runtime_record_net_accept(h);
    request_part(h, "GET /pool HTTP/1.1\r\nHost: local\r\n\r\n");
    pthread_t threads[WORKERS];
    uint8_t buffers[WORKERS][32];
    for (size_t i = 0; i < WORKERS; ++i)
        assert(!pthread_create(&threads[i], NULL, reuse_worker, buffers[i]));
    for (size_t i = 0; i < WORKERS; ++i) assert(!pthread_join(threads[i], NULL));
    rec_drain_encoder();
    assert(!s_heap_invalid && !s_heap_live && !s_heap_used);
    response_parts(h);
    slime_runtime_record_net_close(h);
    rec_drain_encoder();
    assert(s_rec_complete && !s_active_requests && !s_window_count);
    on_exit_flush();
    assert(!s_rec_enabled && !s_heap_tab && !s_heap_cap && !s_heap_used);
}

static void check_heap_windows(void) {
    char *args[] = {"probe", "--record-out", "windows.slimerun"};
    slime_runtime_record_init(3, args);
    assert(s_rec_enabled);
    const char *request = "GET / HTTP/1.1\r\nHost: local\r\n\r\n";
    const uint64_t first = (UINT64_C(1) << 32) | 1;
    const uint64_t last = first + 63;
    const uint64_t replacement = last + (UINT64_C(1) << 32);
    uint8_t early[7], shared[13], late[19];
    for (uint64_t id = first; id <= last; ++id) {
        slime_runtime_record_net_accept(id);
        request_part(id, request);
        if (id == first) slime_runtime_record_alloc(early, sizeof(early));
    }
    assert(s_active_requests == 64);
    slime_runtime_record_alloc(shared, sizeof(shared));
    slime_runtime_record_free(early);
    slime_runtime_record_http_copy(5);
    rec_drain_encoder();
    for (uint64_t id = first; id <= last; ++id) {
        const rec_conn_t *c = find_or_alloc_conn_locked(id, 0);
        assert(c);
        heap_snap_t s = conn_heap_snap_locked(c);
        assert(s.has_heap && s.has_copy);
        assert(s.count == (id == first ? 2u : 1u));
        assert(s.start == (id == first ? 0u : 7u));
        assert(s.new_peak == (id == first ? 20u : 13u));
        assert(s.new_live == 13 && s.peak == 20);
        assert(s.copy_ops == 1 && s.copy_bytes == 5);
    }

    /* One completed response and one disconnect while 62 windows survive.
     * No allocation or copy can belong to the replacement before its read. */
    response_parts(first);
    slime_runtime_record_net_close(last);
    slime_runtime_record_net_accept(replacement);
    slime_runtime_record_alloc(late, sizeof(late));
    slime_runtime_record_http_copy(11);
    rec_drain_encoder();
    const rec_conn_t *completed = find_or_alloc_conn_locked(first, 0);
    const rec_conn_t *fresh = find_or_alloc_conn_locked(replacement, 0);
    assert(completed);
    heap_snap_t cs = conn_heap_snap_locked(completed);
    assert(cs.count == 2 && cs.copy_bytes == 5);
    assert(fresh && !fresh->heap_index);
    request_part(replacement, request);
    slime_runtime_record_free(shared);
    slime_runtime_record_free(late);
    slime_runtime_record_http_copy(3);
    rec_drain_encoder();
    heap_snap_t fs = conn_heap_snap_locked(fresh);
    assert(fs.start == 32 && fs.new_live == 0);
    assert(fs.count == 0 && fs.copy_bytes == 3);
    response_parts(replacement);
    slime_runtime_record_net_close(replacement);
    slime_runtime_record_net_close(first);
    rec_drain_encoder();
    for (uint64_t id = first + 1; id < last; ++id) {
        const rec_conn_t *c = find_or_alloc_conn_locked(id, 0);
        assert(c);
        heap_snap_t s = conn_heap_snap_locked(c);
        assert(s.count == 2 && s.bytes == 32);
        assert(s.new_live == 0 && s.new_peak == 32);
        assert(s.copy_ops == 3 && s.copy_bytes == 19);
        response_parts(id);
        slime_runtime_record_net_close(id);
    }
    rec_drain_encoder();
    assert(!s_active_requests && !s_heap_live && !s_heap_invalid && s_rec_complete);

    /* Overflow only the older window's cumulative bytes. Retiring it mid-loop
     * must not skip the next window, whose baseline is still zero. */
    const uint64_t older = (UINT64_C(2) << 32) | 1;
    const uint64_t newer = older + 1;
    slime_runtime_record_net_accept(older);
    request_part(older, request);
    slime_runtime_record_alloc(early, UINT64_MAX);
    slime_runtime_record_free(early);
    slime_runtime_record_net_accept(newer);
    request_part(newer, request);
    slime_runtime_record_alloc(shared, sizeof(shared));
    slime_runtime_record_http_copy(3);
    slime_runtime_record_free(shared);
    response_parts(older);
    assert(!strstr(s_frames[s_frames_len - 1].json, "\"slime_heap\""));
    response_parts(newer);
    const char *reply = s_frames[s_frames_len - 1].json;
    assert(strstr(reply, "\"allocations\":1,\"allocated_bytes\":13,"));
    assert(strstr(reply, "\"http_copies\":{\"operations\":1,\"bytes\":3}"));
    slime_runtime_record_net_close(older);
    slime_runtime_record_net_close(newer);
}

static void reply_chunk(uint64_t h, const char *data) {
    slime_runtime_record_net_write(h, (const uint8_t *)data, strlen(data));
    rec_drain_encoder();
}

/* Saturate in the middle of a keep-alive exchange. Retire the old
 * window and count omitted messages, including two pipelined after it. */
static void check_saturated(const char *output) {
    char *args[] = {"probe", "--record-out", (char *)output};
    slime_runtime_record_init(3, args);
    rec_drain_encoder();
    uint64_t h = UINT64_C(1) << 32 | 1u;
    assert(parse_policy("max_ring_events = 2"));
    slime_runtime_record_net_accept(h);
    request_part(h, "GET /first HTTP/1.1\r\nX-Request-Id: A\r\n\r\n");
    assert(s_window_count == 1 && !s_frame_full);
    push_test_json("{}");
    assert(s_frame_full && !s_rec_complete);
    response_parts(h);
    assert(!s_window_count && !s_active_requests);
    request_part(h, "GET /second HTTP/1.1\r\nX-Request-Id: B\r\n\r\nPOST /third HTTP/1.1\r\n");
    request_part(h, "Content-Length: 2\r\nX-Request-Id: C\r\n\r\n{}");
    assert(!s_window_count && !s_active_requests);
    reply_chunk(h, "HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\naHTTP/1.1 200 OK\r\n");
    reply_chunk(h, "Content-Length: 1\r\n\r\nb");
    slime_runtime_record_net_close(h);
    rec_drain_encoder();
    assert(s_frames_len == 2 && s_rec_dropped_events == 7);
    assert(s_rec_dropped_bytes == 24 + 6 * 22);
    assert(!strcmp(s_incomplete_reason, "ring_overflow"));
}

/* The same keep-alive exchange arrives whole, fragmented, then whole
 * again. Compare payloads including redaction, request identity and heap
 * evidence. Only timestamps and sequence numbers should advance. */
static void check_whole_messages(const char *output) {
    char *args[] = {"probe", "--record-out", (char *)output};
    slime_runtime_record_init(3, args);
    assert(s_rec_enabled);
    const uint64_t h = (UINT64_C(1) << 32) | 91u;
    const char *rx = "POST /one HTTP/1.1\r\nX-Request-Id: sample\r\nContent-Length: 13\r\n\r\n{\"token\":\"A\"}";
    const char *tx = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}";
    slime_runtime_record_net_accept(h);
    rec_drain_encoder();
    const rec_conn_t *c = find_or_alloc_conn_locked(h, 0);
    assert(c);
    /* A five-digit Content-Length can be valid even when the complete
     * callback is over the cap. That case must reach the overflow path. */
    uint8_t bytes[SLIME_REC_HTTP_CAP + 1];
    size_t hlen = strlen("POST /one HTTP/1.1\r\nContent-Length: 00000\r\n\r\n");
    for (size_t n = SLIME_REC_HTTP_CAP; n <= sizeof(bytes); ++n) {
        int written = snprintf((char *)bytes, sizeof(bytes),
                               "POST /one HTTP/1.1\r\nContent-Length: %zu\r\n\r\n", n - hlen);
        assert(written > 0 && (size_t)written == hlen);
        memset(bytes + hlen, 'a', n - hlen);
        assert(whole_http_header(c, bytes, n, 0) == (n <= SLIME_REC_HTTP_CAP ? hlen : 0));
    }
    size_t base = s_frames_len;
    for (unsigned pass = 0; pass < 3; ++pass) {
        if (pass == 1) {
            slime_runtime_record_net_read(h, (const uint8_t *)rx, 9);
            rec_drain_encoder();
            assert(c->rx_len == 9 && !c->active);
            request_part(h, rx + 9);
        } else {
            request_part(h, rx);
        }
        assert(c->active && s_window_count == 1 && !c->rx_len);
        slime_runtime_record_http_copy(13);
        if (pass == 1) response_parts(h);
        else reply_chunk(h, tx);
        assert(!c->active && !s_window_count && !c->tx_len);
        assert(s_rec_complete && s_frames_len == base + 2 * (pass + 1));
        if (!pass) {
            assert(!c->rx && !c->tx && !c->rx_cap && !c->tx_cap);
            assert(strstr(s_frames[base].json, "<REDACTED>"));
            assert(strstr(s_frames[base + 1].json, "\"http_copies\":{\"operations\":1,\"bytes\":13}"));
            continue;
        }
        for (size_t i = 0; i < 2; ++i) {
            const rec_frame_t *first = &s_frames[base + i], *now = first + 2 * pass;
            assert(now->kind == first->kind && now->seq == first->seq + 2 * pass);
            const char *a = strstr(first->json, "\"payload\":"), *b = strstr(now->json, "\"payload\":");
            assert(a && b);
            const char *ae = strstr(a, ",\"seq\":"), *be = strstr(b, ",\"seq\":");
            assert(ae && be && ae - a == be - b && !memcmp(a, b, (size_t)(ae - a)));
        }
        /* Retained buffers from fragmented I/O need no refill on pass 3. */
        assert(c->rx && c->tx);
        if (pass == 1) c->rx[0] = c->tx[0] = 0;
        else assert(!c->rx[0] && !c->tx[0]);
    }
    slime_runtime_record_net_close(h);
}

/* Independently vary every possible two-chunk boundary in each direction,
 * including an exact header end or a split inside a body. */
static void check_splits(const char *output) {
    const char *rx = "GET /first HTTP/1.1\r\nX-Request-Id: A\r\n\r\n"
                     "POST /second HTTP/1.1\r\nX-Request-Id: B\r\nContent-Length: 2\r\n\r\n{}";
    const char *tx = "HTTP/1.1 201 Created\r\nContent-Length: 1\r\n\r\na"
                     "HTTP/1.1 202 Accepted\r\nContent-Length: 1\r\n\r\nb";
    char *args[] = {"probe", "--record-out", (char *)output};
    slime_runtime_record_init(3, args);
    assert(s_rec_enabled);
    for (size_t i = 1; i < strlen(rx) + strlen(tx); ++i) {
        uint64_t h = (uint64_t)i << 32 | 1u;
        size_t r = i <= strlen(rx) ? i : strlen(rx);
        size_t t = i <= strlen(rx) ? strlen(tx) : i - strlen(rx);
        size_t base = s_frames_len;
        slime_runtime_record_net_accept(h);
        slime_runtime_record_net_read(h, (const uint8_t *)rx, r);
        rec_drain_encoder();
        if (r < strlen(rx)) request_part(h, rx + r);
        assert(s_active_requests == 2 && s_window_count == 2 && !s_sole_request);
        slime_runtime_record_net_write(h, (const uint8_t *)tx, t);
        rec_drain_encoder();
        if (t < strlen(tx)) reply_chunk(h, tx + t);
        slime_runtime_record_net_close(h);
        rec_drain_encoder();
        assert(s_rec_complete && !s_active_requests && !s_window_count);
        assert(s_frames_len == base + 6);
        assert(strstr(s_frames[base + 3].json, "\"request_id\":\"A\""));
        assert(strstr(s_frames[base + 3].json, "\"body\":\"a\""));
        assert(strstr(s_frames[base + 4].json, "\"request_id\":\"B\""));
        assert(strstr(s_frames[base + 4].json, "\"body\":\"b\""));
    }
}

static void check_pipeline(const char *output) {
    char *args[] = {"probe", "--record-out", (char *)output};
    slime_runtime_record_init(3, args);
    assert(s_rec_enabled);
    const uint64_t h = (UINT64_C(1) << 32) | 101u;
    slime_runtime_record_net_accept(h);
    const char *first = "GET /first HTTP/1.1\r\nX-Request-Id: A\r\n\r\n";
    const char *second = "GET /second HTTP/1.1\r\nX-Request-Id: B\r\n\r\n";
    if (!strcmp(output, "fifo.slimerun")) {
        request_part(h, "GET /first HTTP/1.1\r\nX-Request-Id: A\r\n\r\n"
                        "POST /second HTTP/1.1\r\nX-Request-Id: B\r\nContent-Length: 2\r\n\r\n{");
        assert(s_active_requests == 1 && !strcmp(s_sole_request, "A"));
        slime_runtime_record_http_copy(7);
        request_part(h, "}GET /third HTTP/1.1\r\nX-Request-Id: C\r\n\r\nGET /fou");
        assert(s_active_requests == 3 && !s_sole_request);
        slime_runtime_record_http_copy(11);
        uint8_t shared[3];
        slime_runtime_record_alloc(shared, sizeof(shared));
        reply_chunk(h, "HTTP/1.1 201 Created\r\nContent-Length: 1\r\n\r\na"
                       "HTTP/1.1 202 Accepted\r\nContent-Len");
        assert(s_active_requests == 2 && !s_sole_request);
        slime_runtime_record_free(shared);
        slime_runtime_record_http_copy(13);
        reply_chunk(h, "gth: 1\r\n\r\nbHTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\nc");
        assert(!s_active_requests && !s_window_count && !s_sole_request);
        request_part(h, "rth HTTP/1.1\r\nX-Request-Id: D\r\n\r\n");
        assert(s_active_requests == 1 && !strcmp(s_sole_request, "D"));
        response_parts(h);
        slime_runtime_record_net_close(h);
        rec_drain_encoder();
        assert(s_rec_complete && !s_active_requests && !s_window_count && s_frames_len == 10);
        return;
    }
    request_part(h, first);
#ifdef SLIME_CAP_DB_ACTIVE
    if (!strcmp(output, "fifo-store.slimerun")) {
        request_part(h, second);
        response_parts(h);
        /* A synchronous callback after the first reply still cannot
         * establish which of the overlapping requests owned the work. */
        slime_store_record_event_t ev = {
            .event_kind = SLIME_EV_TX_OUTCOME,
            .tx = (UINT64_C(1) << 32) | 77u,
            .outcome = SLIME_DB_OUTCOME_COMMITTED
        };
        on_store_event(NULL, &ev);
        rec_drain_encoder();
        const char *outcome = s_frames[s_frames_len - 1].json;
        assert(strstr(outcome, "\"request_id\":\"\""));
        assert(strstr(outcome, "\"request_scope\":\"overlap\""));
        response_parts(h);
        slime_runtime_record_net_close(h);
        rec_drain_encoder();
        assert(s_rec_complete && !s_active_requests && !s_window_count);
        return;
    }
#endif
    if (!strcmp(output, "fifo-duplicate.slimerun")) {
        request_part(h, first);
        assert(!s_rec_complete && !strcmp(s_incomplete_reason, "unsupported_http_overlap"));
    } else if (!strcmp(output, "fifo-private.slimerun")) {
        request_part(h, "GET /private?token=SYNTHETIC_FIELD_7359 HTTP/1.1\r\nX-Request-Id: B\r\n\r\n");
        reply_chunk(h, "HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\na"
                       "HTTP/1.1 200 OK\r\nContent-Length: 20\r\n\r\nSYNTHETIC_FIELD_7359");
        assert(!s_rec_complete && !s_active_requests);
    } else if (!strcmp(output, "fifo-limit.slimerun")) {
        for (unsigned i = 0; i < SLIME_REC_MAX_PENDING; ++i) {
            char data[96];
            snprintf(data, sizeof(data), "GET /test HTTP/1.1\r\nX-Request-Id: id-%u\r\n\r\n", i);
            request_part(h, data);
        }
        assert(s_active_requests == SLIME_REC_MAX_PENDING + 1 && s_rec_complete);
        request_part(h, second);
        assert(!s_rec_complete && !strcmp(s_incomplete_reason, "http_pipeline_limit_exceeded"));
    } else if (!strcmp(output, "fifo-close.slimerun")) {
        request_part(h, second);
        response_parts(h);
        assert(s_active_requests == 1 && !s_sole_request);
    } else if (!strcmp(output, "fifo-framing.slimerun")) {
        request_part(h, second);
        reply_chunk(h, "HTTP/1.1 200 OK\r\nContent-Length: 1\r\nContent-Length: 1\r\n\r\na");
        assert(!s_rec_complete && !strcmp(s_incomplete_reason, "ambiguous_response_framing"));
    } else {
        assert(0);
    }
    slime_runtime_record_net_close(h);
    rec_drain_encoder();
    assert(!s_rec_complete && !s_active_requests && !s_window_count);
    for (unsigned i = 0; i < SLIME_REC_MAX_PENDING; ++i) assert(!s_pending[i].used);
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

#ifdef SLIME_RECORD_HEAP
typedef struct {
    unsigned id;
    _Atomic int *stop;
    _Atomic int *started;
} tsan_worker_t;

static void *tsan_worker_main(void *arg) {
    tsan_worker_t *w = (tsan_worker_t *)arg;
    const uint64_t h = (UINT64_C(1) << 32) | (w->id + 1u);
    const char *req =
        "POST /tsan?secret_custom_tok=SENSITIVE_TSAN_991 HTTP/1.1\r\n"
        "X-Request-Id: t-req\r\nContent-Length: 42\r\n\r\n"
        "{\"secret_custom_tok\":\"SENSITIVE_TSAN_991\"}";
    const char *resp =
        "HTTP/1.1 200 OK\r\nContent-Length: 42\r\n\r\n"
        "{\"secret_custom_tok\":\"SENSITIVE_TSAN_991\"}";
    atomic_fetch_add_explicit(w->started, 1, memory_order_release);
    uint8_t scratch[32];
    for (int i = 0; !atomic_load_explicit(w->stop, memory_order_acquire) && i < 2000; i++) {
        slime_runtime_record_alloc(scratch, sizeof(scratch));
        slime_runtime_record_http_copy_batch(2u, 64u);
        slime_runtime_record_net_read(h, (const uint8_t *)req, strlen(req));
        slime_runtime_record_net_write(h, (const uint8_t *)resp, strlen(resp));
        slime_runtime_record_free(scratch);
        if ((i & 31) == 0) slime_runtime_record_tls_flush();
#ifdef SLIME_CAP_DB_ACTIVE
        slime_store_record_event_t ev = {
            .event_kind = SLIME_EV_TX_OUTCOME,
            .tx = (UINT64_C(1) << 32) | (w->id + 10u),
            .outcome = SLIME_DB_OUTCOME_COMMITTED,
            .detail = "secret_custom_tok_SENSITIVE_TSAN_991",
        };
        on_store_event(NULL, &ev);
#endif
    }
    return NULL;
}

static void check_notes_precedence(void) {
    rec_notes_t n = {0};
    int pipe_ok = 0, priv = 0;
    char rid[128];
    json_buf buf = {0};
    /* hide_path overwrites prior incomplete reason, matching locked path. */
    assert(parse_policy("deny_fields = [\"path\", \"x-request-id\"]"));
    s_rec_complete = 0;
    strcpy(s_incomplete_reason, "prior_reason");
    const char *req_path = "GET /p HTTP/1.1\r\nHost: x\r\n\r\n";
    build_request_payload(&buf, (const uint8_t *)req_path, strlen(req_path), 0, 1, rid, &pipe_ok, &priv, &n);
    notes_commit_locked(&n);
    assert(!strcmp(s_incomplete_reason, "redacted_path"));
    free(buf.data);

    /* hide_query followed by redacted_request_id keeps redacted_request_id unconditionally. */
    clear_strings(&s_extra_deny, &s_extra_deny_len, &s_extra_deny_cap);
    assert(parse_policy("deny_fields = [\"x-request-id\"]"));
    s_rec_complete = 0;
    strcpy(s_incomplete_reason, "prior_reason");
    buf = (json_buf){0};
    n = (rec_notes_t){0};
    const char *req_both = "GET /p?token=1 HTTP/1.1\r\nX-Request-Id: r1\r\n\r\n";
    build_request_payload(&buf, (const uint8_t *)req_both, strlen(req_both), 0, 1, rid, &pipe_ok, &priv, &n);
    notes_commit_locked(&n);
    assert(!strcmp(s_incomplete_reason, "redacted_request_id"));
    free(buf.data);

    /* raw_body redaction alone does not overwrite prior incomplete reason. */
    clear_strings(&s_extra_deny, &s_extra_deny_len, &s_extra_deny_cap);
    assert(parse_policy("deny_fields = [\"raw_body\"]"));
    s_rec_complete = 0;
    strcpy(s_incomplete_reason, "prior_reason");
    buf = (json_buf){0};
    n = (rec_notes_t){0};
    write_redacted_body_ex(&buf, (const uint8_t *)"{\"a\":1}", 7, 0, &n);
    notes_commit_locked(&n);
    assert(!strcmp(s_incomplete_reason, "prior_reason"));
    free(buf.data);
    clear_strings(&s_extra_deny, &s_extra_deny_len, &s_extra_deny_cap);
    s_rec_complete = 1;
    s_incomplete_reason[0] = '\0';
}

typedef struct {
    uint64_t handle;
    pthread_mutex_t mu;
    pthread_cond_t cv;
    int ready;
} stage_handoff_t;

static void *stage_producer(void *arg) {
    stage_handoff_t *h = (stage_handoff_t *)arg;
    const char *req = "GET /staged HTTP/1.1\r\nX-Request-Id: staged-1\r\n\r\n";
    uint8_t tmp[16];
    slime_runtime_record_net_accept(h->handle);
    slime_runtime_record_alloc(tmp, sizeof(tmp));
    slime_runtime_record_net_read(h->handle, (const uint8_t *)req, strlen(req));
    slime_runtime_record_free(tmp);
    slime_runtime_record_tls_flush();
    assert(!pthread_mutex_lock(&h->mu));
    h->ready = 1;
    assert(!pthread_cond_signal(&h->cv));
    assert(!pthread_mutex_unlock(&h->mu));
    return NULL;
}

static void *stage_consumer(void *arg) {
    stage_handoff_t *h = (stage_handoff_t *)arg;
    const char *resp = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}";
    assert(!pthread_mutex_lock(&h->mu));
    while (!h->ready) assert(!pthread_cond_wait(&h->cv, &h->mu));
    assert(!pthread_mutex_unlock(&h->mu));
    slime_runtime_record_net_write(h->handle, (const uint8_t *)resp, strlen(resp));
    slime_runtime_record_net_close(h->handle);
    return NULL;
}

static size_t count_slab_list(const rec_slab_t *s) {
    size_t n = 0u;
    while (s) { n++; s = s->next; }
    return n;
}

static void *slab_stress_worker(void *arg) {
    unsigned id = (unsigned)(uintptr_t)arg;
    const char *req = "GET /bp HTTP/1.1\r\nX-Request-Id: bp\r\n\r\n";
    const char *resp = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}";
    for (uint64_t i = 0; i < 500; i++) {
        uint64_t h = ((UINT64_C(10) + i) << 32) | (id + 1u);
        slime_runtime_record_net_accept(h);
        slime_runtime_record_net_read(h, (const uint8_t *)req, strlen(req));
        slime_runtime_record_net_write(h, (const uint8_t *)resp, strlen(resp));
        slime_runtime_record_net_close(h);
    }
    return NULL;
}

static void check_watermark_and_staging(const char *output) {
    char *args[] = {"probe", "--record-out", (char *)output};
    slime_runtime_record_init(3, args);
    assert(s_rec_enabled && s_q_alloc_slabs == 0u);
    assert(s_q_watermark_bytes == 8u * 1024u * 1024u && s_q_max_slabs == REC_SLAB_MAX_CAP);

    /* Cross-thread handoff with TLS raw staging + heap batching. */
    stage_handoff_t sh = {
        .handle = (UINT64_C(1) << 32) | 55u,
        .mu = PTHREAD_MUTEX_INITIALIZER,
        .cv = PTHREAD_COND_INITIALIZER,
    };
    pthread_t prod, cons;
    assert(!pthread_create(&cons, NULL, stage_consumer, &sh));
    assert(!pthread_create(&prod, NULL, stage_producer, &sh));
    assert(!pthread_join(prod, NULL));
    assert(!pthread_join(cons, NULL));
    rec_drain_encoder();
    assert(s_rec_complete && s_frames_len == 4u && !s_active_requests && !s_window_count);
    assert(s_frames[0].kind == SLIME_EV_HANDLE_OPEN);
    assert(s_frames[1].kind == SLIME_EV_REQUEST_START);
    assert(s_frames[2].kind == SLIME_EV_RESPONSE_SENT);
    assert(s_frames[3].kind == SLIME_EV_HANDLE_CLOSE);
    assert(strstr(s_frames[1].json, "\"request_id\":\"staged-1\""));
    assert(strstr(s_frames[2].json, "\"request_id\":\"staged-1\""));

    /* Small policy: bounded lazy pool + watermark wake + single saturation warning. */
    assert(parse_policy("max_bytes = 262144"));
    assert(s_q_max_slabs == 4u && s_q_watermark_bytes == 65536u);
    const char *req = "GET /wm HTTP/1.1\r\nX-Request-Id: wm\r\n\r\n";
    const char *resp = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}";
    for (uint64_t i = 1; i <= 300; i++) {
        uint64_t h = (UINT64_C(2) + i) << 32 | 1u;
        slime_runtime_record_net_accept(h);
        slime_runtime_record_net_read(h, (const uint8_t *)req, strlen(req));
        slime_runtime_record_net_write(h, (const uint8_t *)resp, strlen(resp));
        slime_runtime_record_net_close(h);
    }
    rec_drain_encoder();
    assert(s_q_alloc_slabs <= 4u && !s_rec_complete);
    assert(!strcmp(s_incomplete_reason, "byte_limit_exceeded"));
    assert(s_rec_bytes <= 262144u && s_rec_dropped_events > 0u);
    on_exit_flush();

    /* 4-thread backpressure stress at max_slabs = 2 (65536 & 131072): proves
     * waking producers never overwrite s_q_cur, leak slabs, lose events, or deadlock. */
    const size_t budgets[] = {65536u, 131072u};
    for (size_t b = 0; b < 2; b++) {
        char pol[64];
        snprintf(pol, sizeof(pol), "%s.bp%zu.toml", output, b);
        FILE *pf = fopen(pol, "wb");
        assert(pf && fprintf(pf, "max_bytes = %zu\n", budgets[b]) > 0 && fclose(pf) == 0);
        char *bargs[] = {"probe", "--record-out", (char *)output, "--record-policy", pol};
        unlink(output);
        slime_runtime_record_init(5, bargs);
        assert(s_rec_enabled && s_q_max_slabs == 2u && s_q_watermark_bytes == 65536u);
        pthread_t ws[4];
        for (unsigned k = 0; k < 4; k++)
            assert(!pthread_create(&ws[k], NULL, slab_stress_worker, (void *)(uintptr_t)k));
        for (unsigned k = 0; k < 4; k++) assert(!pthread_join(ws[k], NULL));
        rec_drain_encoder();
        size_t accounted = count_slab_list(s_q_free) + count_slab_list(s_q_head) + (s_q_cur ? 1u : 0u);
        assert(s_q_alloc_slabs <= 2u && accounted == s_q_alloc_slabs);
        assert(s_frames_len + s_rec_dropped_events == 8000u);
        assert(!s_rec_complete && !strcmp(s_incomplete_reason, "byte_limit_exceeded"));
        assert(s_rec_bytes <= budgets[b]);
        on_exit_flush();
        unlink(pol);
        unlink(output);
    }
}

typedef struct {
    pthread_mutex_t mu;
    pthread_cond_t cv;
    int stage;
} epoch_drop_sync_t;

static void *epoch_drop_worker(void *arg) {
    epoch_drop_sync_t *s = (epoch_drop_sync_t *)arg;
    uint64_t e1 = atomic_load_explicit(&s_q_epoch, memory_order_acquire);
    rec_tls_t *t = rec_tls_ensure(e1);
    assert(t != NULL);
    /* Stage 2 un-flushed drops in session 1 and wait until session 2 starts. */
    drop_unbuilt_frame_fast();
    drop_unbuilt_frame_fast();
    assert(t->drop_ev == 2u && t->drop_by == 44u);
    pthread_mutex_lock(&s->mu);
    s->stage = 1;
    pthread_cond_signal(&s->cv);
    while (s->stage < 2) pthread_cond_wait(&s->cv, &s->mu);
    pthread_mutex_unlock(&s->mu);
    /* Session 2 must discard stale-epoch buffered drops instead of charging them. */
    uint64_t e2 = atomic_load_explicit(&s_q_epoch, memory_order_acquire);
    assert(e2 != e1);
    t = rec_tls_ensure(e2);
    assert(t != NULL && t->drop_ev == 0u && t->drop_by == 0u);
    assert(atomic_load_explicit(&s_rec_dropped_events, memory_order_relaxed) == 0u);
    assert(atomic_load_explicit(&s_rec_dropped_bytes, memory_order_relaxed) == 0u);
    /* Also verify direct drop_unbuilt_frame_fast() discards stale-epoch drops. */
    t->epoch = e1;
    t->drop_ev = 3u;
    t->drop_by = 66u;
    drop_unbuilt_frame_fast();
    assert(t->epoch == e2 && t->drop_ev == 1u && t->drop_by == 22u);
    assert(atomic_load_explicit(&s_rec_dropped_events, memory_order_relaxed) == 0u);
    t->drop_ev = 0u;
    t->drop_by = 0u;
    return NULL;
}

static void check_free_release_and_drop_batching(const char *output) {
    unlink(output);
    char *args[] = {"probe", "--record-out", (char *)output};
    slime_runtime_record_init(3, args);
    assert(s_rec_enabled);
    rec_tls_t *t = rec_tls_ensure(atomic_load_explicit(&s_q_epoch, memory_order_acquire));
    assert(t != NULL);

    /* 1. Local cancel + 32-miss batch flush. */
    void *local = malloc(16);
    assert(local);
    slime_runtime_record_alloc(local, 16);
    assert(t->live_n == 1u);
    slime_runtime_record_free_release(local);
    assert(t->live_n == 0u && t->free_n == 0u);
    for (unsigned i = 0; i < REC_TLS_FREE_CAP - 1u; i++) {
        void *p = malloc(8);
        assert(p);
        slime_runtime_record_free_release(p);
        assert(t->free_n == i + 1u);
    }
    void *trigger = malloc(8);
    assert(trigger);
    slime_runtime_record_free_release(trigger);
    assert(t->free_n == 0u);

    /* 2. Alloc after missed free stays TLS-buffered in causal order (REC_OP_FREE already in t->raw). */
    void *miss = malloc(8);
    void *a = malloc(16);
    assert(miss && a);
    slime_runtime_record_free_release(miss);
    assert(t->free_n == 1u);
    slime_runtime_record_alloc(a, 16);
    assert(t->free_n == 1u);
    slime_runtime_record_free_release(a);
    rec_drain_encoder();
    assert(t->free_n == 0u);

    /* 3. Net read stages pending heap batch after the already-staged REC_OP_FREE without flushing s_q_mu. */
    void *miss2 = malloc(8);
    assert(miss2);
    slime_runtime_record_free_release(miss2);
    assert(t->free_n == 1u);
    uint64_t h = (UINT64_C(9) << 32) | 1u;
    const char *req = "GET /fr HTTP/1.1\r\nX-Request-Id: fr\r\n\r\n";
    slime_runtime_record_net_accept(h);
    slime_runtime_record_net_read(h, (const uint8_t *)req, strlen(req));
    assert(t->free_n == 1u);
    rec_drain_encoder();
    assert(t->free_n == 0u);

    /* 4. Saturated exit drains free_q without leaking. */
    void *miss3 = malloc(8);
    assert(miss3);
    slime_runtime_record_free_release(miss3);
    assert(t->free_n == 1u);
    atomic_store_explicit(&s_frame_full, 1, memory_order_release);
    on_exit_flush();
    assert(t->free_n == 0u);
    unlink(output);

    /* 5. TLS drop batching: 63 buffered, 64th flushes, remaining 2 flush on exit. */
    slime_runtime_record_init(3, args);
    assert(s_rec_enabled);
    for (unsigned i = 0; i < REC_TLS_DROP_BATCH - 1u; i++) drop_unbuilt_frame_fast();
    assert(t->drop_ev == REC_TLS_DROP_BATCH - 1u);
    assert(atomic_load_explicit(&s_rec_dropped_events, memory_order_relaxed) == 0u);
    drop_unbuilt_frame_fast();
    assert(t->drop_ev == 0u);
    assert(atomic_load_explicit(&s_rec_dropped_events, memory_order_relaxed) == REC_TLS_DROP_BATCH);
    assert(atomic_load_explicit(&s_rec_dropped_bytes, memory_order_relaxed) == REC_TLS_DROP_BATCH * 22u);
    drop_unbuilt_frame_fast();
    drop_unbuilt_frame_fast();
    on_exit_flush();
    assert(atomic_load_explicit(&s_rec_dropped_events, memory_order_relaxed) == REC_TLS_DROP_BATCH + 2u);
    assert(atomic_load_explicit(&s_rec_dropped_bytes, memory_order_relaxed) == (REC_TLS_DROP_BATCH + 2u) * 22u);
    unlink(output);

    /* 6. Surviving worker discards stale-epoch buffered drops in session 2. */
    slime_runtime_record_init(3, args);
    assert(s_rec_enabled);
    epoch_drop_sync_t sync = {.mu = PTHREAD_MUTEX_INITIALIZER, .cv = PTHREAD_COND_INITIALIZER, .stage = 0};
    pthread_t w;
    assert(pthread_create(&w, NULL, epoch_drop_worker, &sync) == 0);
    pthread_mutex_lock(&sync.mu);
    while (sync.stage < 1) pthread_cond_wait(&sync.cv, &sync.mu);
    pthread_mutex_unlock(&sync.mu);
    on_exit_flush();
    unlink(output);
    slime_runtime_record_init(3, args);
    assert(s_rec_enabled);
    pthread_mutex_lock(&sync.mu);
    sync.stage = 2;
    pthread_cond_signal(&sync.cv);
    pthread_mutex_unlock(&sync.mu);
    assert(pthread_join(w, NULL) == 0);
    pthread_cond_destroy(&sync.cv);
    pthread_mutex_destroy(&sync.mu);
    on_exit_flush();
    assert(atomic_load_explicit(&s_rec_dropped_events, memory_order_relaxed) == 0u);
    assert(atomic_load_explicit(&s_rec_dropped_bytes, memory_order_relaxed) == 0u);
    unlink(output);
}

#ifdef SLIME_CAP_DB_ACTIVE
static void *parked_db_close_worker(void *arg) {
    epoch_drop_sync_t *s = (epoch_drop_sync_t *)arg;
    const uint64_t conn_h = (UINT64_C(1) << 32) | 1u;
    const uint64_t stmt_h = (UINT64_C(1) << 32) | 3u;
    slime_store_record_event_t evs[4] = {
        {.event_kind = SLIME_EV_HANDLE_OPEN, .conn = conn_h, .detail = "conn"},
        {.event_kind = SLIME_EV_HANDLE_OPEN, .conn = conn_h, .stmt = stmt_h, .detail = "stmt"},
        {.event_kind = SLIME_EV_HANDLE_CLOSE, .conn = conn_h, .stmt = stmt_h, .detail = "stmt"},
        {.event_kind = SLIME_EV_HANDLE_CLOSE, .conn = conn_h, .detail = "conn"},
    };
    for (size_t i = 0; i < 4; i++) on_store_event(NULL, &evs[i]);
    /* Park without returning so pthread_key_t destructors never run before on_exit_flush(). */
    pthread_mutex_lock(&s->mu);
    s->stage = 1;
    pthread_cond_signal(&s->cv);
    while (s->stage < 2) pthread_cond_wait(&s->cv, &s->mu);
    pthread_mutex_unlock(&s->mu);
    return NULL;
}

static void check_db_close_flushes_worker_tls(const char *output) {
    unlink(output);
    char *args[] = {"probe", "--record-out", (char *)output};
    slime_runtime_record_init(3, args);
    assert(s_rec_enabled);
    epoch_drop_sync_t sync = {.mu = PTHREAD_MUTEX_INITIALIZER, .cv = PTHREAD_COND_INITIALIZER, .stage = 0};
    pthread_t w;
    assert(pthread_create(&w, NULL, parked_db_close_worker, &sync) == 0);
    pthread_mutex_lock(&sync.mu);
    while (sync.stage < 1) pthread_cond_wait(&sync.cv, &sync.mu);
    pthread_mutex_unlock(&sync.mu);
    rec_drain_encoder();
    size_t opened = 0u, closed = 0u;
    for (size_t i = 0; i < s_frames_len; i++) {
        if (s_frames[i].kind == SLIME_EV_HANDLE_OPEN) opened++;
        else if (s_frames[i].kind == SLIME_EV_HANDLE_CLOSE) closed++;
    }
    assert(opened == 2u && closed == 2u);
    on_exit_flush();
    pthread_mutex_lock(&sync.mu);
    sync.stage = 2;
    pthread_cond_signal(&sync.cv);
    pthread_mutex_unlock(&sync.mu);
    assert(pthread_join(w, NULL) == 0);
    pthread_cond_destroy(&sync.cv);
    pthread_mutex_destroy(&sync.mu);
    unlink(output);
}
#endif

static void check_concurrent_teardown(const char *output) {
    char policy_path[256];
    snprintf(policy_path, sizeof(policy_path), "%s.policy.toml", output);
    FILE *pf = fopen(policy_path, "wb");
    assert(pf && fputs("deny_fields = [\"secret_custom_tok\"]\n", pf) >= 0 && fclose(pf) == 0);
    for (int round = 0; round < 5; round++) {
        unlink(output);
        char *args[] = {"probe", "--record-out", (char *)output, "--record-policy", policy_path};
        slime_runtime_record_init(5, args);
        assert(s_rec_enabled);
        _Atomic int stop = 0, started = 0;
        pthread_t threads[4];
        tsan_worker_t workers[4];
        for (unsigned i = 0; i < 4; i++) {
            workers[i] = (tsan_worker_t){.id = i, .stop = &stop, .started = &started};
            assert(pthread_create(&threads[i], NULL, tsan_worker_main, &workers[i]) == 0);
        }
        while (atomic_load_explicit(&started, memory_order_acquire) < 4) sched_yield();
        struct timespec pause = {0, 2000000};
        nanosleep(&pause, NULL);
        on_exit_flush();
        atomic_store_explicit(&stop, 1, memory_order_release);
        for (unsigned i = 0; i < 4; i++) assert(pthread_join(threads[i], NULL) == 0);
        FILE *fp = fopen(output, "rb");
        if (fp) {
            assert(fseek(fp, 0, SEEK_END) == 0);
            long sz = ftell(fp);
            assert(sz >= 0 && fseek(fp, 0, SEEK_SET) == 0);
            char *raw = (char *)malloc((size_t)sz + 1u);
            assert(raw && fread(raw, 1, (size_t)sz, fp) == (size_t)sz);
            fclose(fp);
            raw[sz] = '\0';
            for (long i = 0; i + 18 <= sz; i++) {
                assert(memcmp(raw + i, "SENSITIVE_TSAN_991", 18) != 0);
            }
            free(raw);
        }
    }
    unlink(policy_path);
    unlink(output);
}

#endif
#endif
int main(int argc, char **argv) {
    if (argc == 2 && !strcmp(argv[1], "frame-storage")) {
        check_frame_storage();
        return 0;
    }
#ifdef SLIME_RECORD_HEAP
    if (argc == 2) {
        assert(unsetenv("SLIME_RECORD_POLICY") == 0);
#ifdef SLIME_CAP_DB_ACTIVE
        if (!strcmp(argv[1], "gap.slimerun")) {
            char *args[] = {"probe", "--record-out", argv[1]};
            slime_runtime_record_init(3, args);
            assert(s_rec_enabled);
            slime_store_record_event_t ev = {
                .event_kind = SLIME_EV_RECORD_GAP, .incomplete = true,
                .detail = "secret_SYNTHETIC_FIELD_7359"
            };
            on_store_event(NULL, &ev);
            rec_drain_encoder();
            assert(s_rec_failed && !s_rec_complete && s_rec_dropped_events == 1);
            assert(!strcmp(s_incomplete_reason, "<REDACTED>"));
            assert(s_frames_len == 1 && strstr(s_frames[0].json, "\"gap_kind\":\"<REDACTED>\""));
            return 0;
        }
        if (!strcmp(argv[1], "gap-null.slimerun")) {
            char *args[] = {"probe", "--record-out", argv[1]};
            slime_runtime_record_init(3, args);
            assert(s_rec_enabled);
            slime_store_record_event_t ev_null = {
                .event_kind = SLIME_EV_RECORD_GAP, .incomplete = true,
                .detail = NULL
            };
            on_store_event(NULL, &ev_null);
            rec_drain_encoder();
            assert(s_rec_failed && !s_rec_complete && s_rec_dropped_events == 1);
            assert(!strcmp(s_incomplete_reason, "store_record_gap"));
            return 0;
        }
#endif
        if (!strcmp(argv[1], "saturated.slimerun")) check_saturated(argv[1]);
        else if (!strcmp(argv[1], "windows.slimerun")) check_heap_windows();
        else if (!strcmp(argv[1], "pool.slimerun")) check_reuse();
        else if (!strcmp(argv[1], "whole.slimerun")) check_whole_messages(argv[1]);
        else if (!strcmp(argv[1], "splits.slimerun")) check_splits(argv[1]);
        else if (!strcmp(argv[1], "watermark.slimerun")) check_watermark_and_staging(argv[1]);
        else if (!strcmp(argv[1], "free-release.slimerun")) {
            check_free_release_and_drop_batching(argv[1]);
#ifdef SLIME_CAP_DB_ACTIVE
            check_db_close_flushes_worker_tls(argv[1]);
#endif
        }
        else if (!strcmp(argv[1], "tsan-teardown.slimerun")) {
            check_notes_precedence();
            check_concurrent_teardown(argv[1]);
        }
        else if (!strncmp(argv[1], "fifo", 4)) check_pipeline(argv[1]);
        else check_keepalive(argv[1], !strcmp(argv[1], "pipeline.slimerun"));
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
    push_test_json("{}");
    push_test_json("[1]");
    assert(s_frame_full && !s_rec_complete && !strcmp(s_incomplete_reason, "ring_overflow"));
    assert(!s_frames_len && !s_frames_cap && !s_rec_bytes);
    assert(s_rec_dropped_events == 2 && s_rec_dropped_bytes == 49);
#ifdef SLIME_CAP_DB_ACTIVE
    check_snapshots();
#endif

    slime_runtime_record_init(3, args);
    rec_drain_encoder();
    assert(s_rec_enabled);
    assert(parse_policy("max_bytes = 50331648") && s_frame_budget == 48u * 1024 * 1024);
    assert(!parse_policy("max_bytes = 50331649"));
    assert(parse_policy("max_bytes = 48"));
    push_test_json("{}");
    push_test_json("{}");
    assert(s_rec_complete && s_rec_bytes == 48 && s_frames_len == 2);

    s_frame_budget = 72;
    push_test_json("[1]");
    push_test_json("{}");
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
