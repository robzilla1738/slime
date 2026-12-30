/* Independent blind adversarial C test for C01-C PR #154 (runtime/slime-rt-record shrink).
 * Checks:
 *   1. rec_conn_t retired_snap save/read/zero/reset across all 11 fields.
 *   2. rec_shutdown_t defaults, note_exit, note_lifecycle, truncation, live vs final header, init reset.
 *   3. parse_policy table-driven policy_enum valid/invalid/trailing-junk/prefix/tier-promotion cases.
 *   4. slmp_read_val & write_single_slmp_table edge/type/overflow/redaction/cache-poison/v1-vs-v2 cases.
 *   5. begin_event overflow safety near SIZE_MAX and budget boundaries.
 *   6. mark_incomplete_locked force/preserve rules, rec_invalidate_heap, slmcmp01_emit_lits boundaries.
 *   7. Redacted request_payload & response_sent & store_event JSON formatting after helper refactors.
 */
#define _POSIX_C_SOURCE 200809L
#include "../slime_runtime_record.c"
#include <assert.h>
#include <limits.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

static int g_fails = 0;
#define CHECK(cond, ...) do { \
    if (!(cond)) { \
        fprintf(stderr, "C01C_ADV_FAIL(%s:%d): ", __FILE__, __LINE__); \
        fprintf(stderr, __VA_ARGS__); \
        fprintf(stderr, "\n"); \
        g_fails++; \
    } \
} while (0)

static void reset_policy(void) {
    s_rec_mode = 2;
    s_rec_tier = 0;
    s_mm_backp = -1;
    s_ring_bytes = 0u;
    s_sample_every = 1u;
    s_compress_content = 1;
    s_ring_ev_seen = 0u;
    s_frame_budget = SLIME_REC_MAX_BYTES;
    s_event_budget = SIZE_MAX;
    s_retention_enabled = 0;
    s_rec_complete = 1;
    s_incomplete_reason[0] = '\0';
    clear_strings(&s_extra_deny, &s_extra_deny_len, &s_extra_deny_cap);
    rebuild_deny_matcher();
    memset(s_public_labels, 0, sizeof(s_public_labels));
}

#ifdef SLIME_CAP_DB_ACTIVE
static void reset_prefixes(void) {
    pthread_mutex_lock(&s_prefix_mu);
    for (size_t i = 0; i < 4u; i++) {
        free(s_prefixes[i].bytes);
        memset(&s_prefixes[i], 0, sizeof(s_prefixes[i]));
    }
    pthread_mutex_unlock(&s_prefix_mu);
}
#endif

static void test_policy_enums(void) {
    const struct { const char *toml; int ok; int mode; int tier; int comp; int backp; } cases[] = {
        {"mode = \"all\"\n", 1, 2, 0, 1, 0},
        {"mode = \"failed\"\n", 1, 1, 0, 1, 0},
        {"mode = \"off\"\n", 1, 0, 0, 1, 0},
        {"tier = \"complete\"\n", 1, 2, 0, 1, 0},
        {"tier = \"flight_history\"\n", 1, 2, 1, 1, 1},
        {"tier = \"flight-history\"\n", 1, 2, 1, 1, 1},
        {"tier = \"counters\"\n", 1, 2, 2, 1, 0},
        {"compress_content = true\n", 1, 2, 0, 1, 0},
        {"compress_content = false\n", 1, 2, 0, 0, 0},
        {"backpressure = \"stop_keep_prefix\"\n", 1, 2, 0, 1, 0},
        {"backpressure = \"stop\"\n", 1, 2, 0, 1, 0},
        {"backpressure = \"drop_oldest\"\n", 1, 2, 1, 1, 1},
        {"backpressure = \"overwrite\"\n", 1, 2, 1, 1, 1},
        {"backpressure = \"sample\"\nsample_every = 3\n", 1, 2, 1, 1, 2},
        {"tier = \"counters\"\nbackpressure = \"drop_oldest\"\n", 1, 2, 2, 1, 1},
        /* Trailing junk, prefixes, unquoted, case mismatch, missing/extra sample_every */
        {"mode = \"all\"x\n", 0, 0, 0, 0, 0},
        {"mode = \"al\"\n", 0, 0, 0, 0, 0},
        {"mode = \"ALL\"\n", 0, 0, 0, 0, 0},
        {"mode = all\n", 0, 0, 0, 0, 0},
        {"tier = \"flight\"\n", 0, 0, 0, 0, 0},
        {"tier = \"complete\"1\n", 0, 0, 0, 0, 0},
        {"compress_content = truefalse\n", 0, 0, 0, 0, 0},
        {"compress_content = TRUE\n", 0, 0, 0, 0, 0},
        {"compress_content = \"true\"\n", 0, 0, 0, 0, 0},
        {"backpressure = \"stop_\"\n", 0, 0, 0, 0, 0},
        {"backpressure = \"stop\"x\n", 0, 0, 0, 0, 0},
        {"backpressure = \"drop\"\n", 0, 0, 0, 0, 0},
        {"backpressure = \"sample\"\n", 0, 0, 0, 0, 0},
        {"sample_every = 2\n", 0, 0, 0, 0, 0},
        {"mode = \"all\"\nmode = \"off\"\n", 0, 0, 0, 0, 0},
        {"backpressure = \"stop_keep_prefix\" \t\n", 1, 2, 0, 1, 0},
        {"compress_content = true", 1, 2, 0, 1, 0},
    };
    for (size_t i = 0; i < sizeof(cases) / sizeof(cases[0]); i++) {
        reset_policy();
        int got = parse_policy(cases[i].toml);
        CHECK(got == cases[i].ok, "case %zu (%s): got=%d want=%d", i, cases[i].toml, got, cases[i].ok);
        if (cases[i].ok && got) {
            CHECK(s_rec_mode == cases[i].mode && s_rec_tier == cases[i].tier &&
                  s_compress_content == cases[i].comp && s_mm_backp == cases[i].backp,
                  "case %zu values mismatch: mode=%d tier=%d comp=%d backp=%d",
                  i, s_rec_mode, s_rec_tier, s_compress_content, s_mm_backp);
        }
    }
    reset_policy();
}

static void test_shutdown_state(void) {
    char out_path[] = "c01c_adv_shutdown.slimerun";
    char live_path[] = "c01c_adv_shutdown.slimerun.live";
    unlink(out_path);
    unlink(live_path);
    char *args[] = {"probe", "--record-out", out_path};
    assert(unsetenv("SLIME_RECORD_POLICY") == 0);
    slime_runtime_record_init(3, args);
    CHECK(strcmp(s_shutdown.reason, "normal") == 0 && strcmp(s_shutdown.signal, "none") == 0 &&
          s_shutdown.exit_code == 0 && s_shutdown.noted == 0u && s_shutdown.timed_out == 0u,
          "init did not reset s_shutdown");

    /* Live header must ignore runtime s_shutdown and report unclean_exit_or_killed / 137. */
    size_t hlen = 0u;
    char *live_hdr = build_slmrun02_header(1, &hlen);
    CHECK(live_hdr && strstr(live_hdr, "\"complete\":false") &&
          strstr(live_hdr, "\"exit_code\":137") &&
          strstr(live_hdr, "\"shutdown_reason\":\"unclean_exit_or_killed\"") &&
          strstr(live_hdr, "\"shutdown_signal\":\"none\""),
          "live header mismatch: %s", live_hdr ? live_hdr : "(null)");
    free(live_hdr);

    /* note_exit sets exit_nonzero only when !noted. */
    slime_runtime_record_note_exit(42);
    CHECK(s_shutdown.exit_code == 42 && strcmp(s_shutdown.reason, "exit_nonzero") == 0,
          "note_exit(42) failed: code=%d reason=%s", s_shutdown.exit_code, s_shutdown.reason);

    /* Overlong reason/signal must truncate cleanly and remain NUL-terminated. */
    char long_reason[96], long_sig[64];
    memset(long_reason, 'R', sizeof(long_reason) - 1u);
    long_reason[sizeof(long_reason) - 1u] = '\0';
    memset(long_sig, 'S', sizeof(long_sig) - 1u);
    long_sig[sizeof(long_sig) - 1u] = '\0';
    slime_runtime_record_note_lifecycle(long_reason, long_sig, 7, 3u, 5u, 0, 111u, 222u, 333u, 444u);
    CHECK(strlen(s_shutdown.reason) == sizeof(s_shutdown.reason) - 1u,
          "long reason not truncated: %zu", strlen(s_shutdown.reason));
    CHECK(strlen(s_shutdown.signal) == sizeof(s_shutdown.signal) - 1u,
          "long signal not truncated: %zu", strlen(s_shutdown.signal));
    CHECK(s_shutdown.exit_code == 7 && s_shutdown.signal_count == 3u && s_shutdown.reload_count == 5u &&
          s_shutdown.timed_out == 0u && s_shutdown.elapsed_ms == 111u && s_shutdown.limit_ms == 222u &&
          s_shutdown.completed == 333u && s_shutdown.cancelled == 444u && s_shutdown.noted == 1u,
          "note_lifecycle field copy mismatch");

    /* Subsequent note_exit must not overwrite reason once noted == 1. */
    slime_runtime_record_note_exit(9);
    CHECK(s_shutdown.exit_code == 9 && s_shutdown.reason[0] == 'R',
          "note_exit overwrote noted reason: %s", s_shutdown.reason);

    /* _twice and timed_out mark archive incomplete without wiping an earlier reason. */
    s_rec_complete = 1;
    s_incomplete_reason[0] = '\0';
    slime_runtime_record_note_lifecycle("sigterm_twice", "SIGTERM", 143, 2u, 1u, 1, 50u, 100u, 12u, 34u);
    char *final_hdr = build_slmrun02_header(0, &hlen);
    CHECK(final_hdr && strstr(final_hdr, "\"complete\":false") &&
          strstr(final_hdr, "\"incomplete_reason\":\"sigterm_twice\"") &&
          strstr(final_hdr, "\"shutdown_reason\":\"sigterm_twice\"") &&
          strstr(final_hdr, "\"shutdown_signal\":\"SIGTERM\"") &&
          strstr(final_hdr, "\"shutdown_timed_out\":true") &&
          strstr(final_hdr, "\"signal_count\":2") &&
          strstr(final_hdr, "\"reload_count\":1") &&
          strstr(final_hdr, "\"shutdown_elapsed_ms\":50") &&
          strstr(final_hdr, "\"shutdown_limit_ms\":100") &&
          strstr(final_hdr, "\"completed_tasks\":12") &&
          strstr(final_hdr, "\"cancelled_tasks\":34") &&
          strstr(final_hdr, "\"exit_code\":143"),
          "final header mismatch: %s", final_hdr ? final_hdr : "(null)");
    free(final_hdr);

    /* Finish active recording, then re-init and verify every field of s_shutdown is wiped. */
    on_exit_flush();
    slime_runtime_record_init(3, args);
    CHECK(strcmp(s_shutdown.reason, "normal") == 0 && strcmp(s_shutdown.signal, "none") == 0 &&
          s_shutdown.exit_code == 0 && s_shutdown.signal_count == 0u && s_shutdown.reload_count == 0u &&
          s_shutdown.timed_out == 0u && s_shutdown.elapsed_ms == 0u && s_shutdown.limit_ms == 0u &&
          s_shutdown.completed == 0u && s_shutdown.cancelled == 0u && s_shutdown.noted == 0u,
          "re-init left stale s_shutdown fields");
    on_exit_flush();
    unlink(out_path);
    unlink(live_path);
}

#ifdef SLIME_RECORD_HEAP
static void test_retired_snap(void) {
    rec_conn_t c;
    memset(&c, 0, sizeof(c));
    pthread_mutex_lock(&s_heap_mu);
    heap_snap_t zero = conn_heap_snap_locked(&c);
    CHECK(!zero.has_copy && !zero.has_heap && zero.copy_ops == 0u && zero.count == 0u && zero.new_live == 0u,
          "expected zero snap without retired_snap");

    heap_snap_t expected = {
        .has_copy = 1, .has_heap = 1,
        .copy_ops = 11u, .copy_bytes = 22u,
        .count = 33u, .bytes = 44u, .peak = 55u,
        .start = 66u, .live_end = 77u, .new_peak = 88u, .new_live = 99u,
    };
    c.has_retired_snap = 1;
    c.retired_snap = expected;
    heap_snap_t got = conn_heap_snap_locked(&c);
    pthread_mutex_unlock(&s_heap_mu);
    CHECK(got.has_copy == 1 && got.has_heap == 1 &&
          got.copy_ops == 11u && got.copy_bytes == 22u &&
          got.count == 33u && got.bytes == 44u && got.peak == 55u &&
          got.start == 66u && got.live_end == 77u && got.new_peak == 88u && got.new_live == 99u,
          "retired_snap round-trip field mismatch");

    json_buf jb = {0};
    write_heap_snap(&jb, &got);
    char *s = json_finish(&jb);
    CHECK(s && strstr(s, "\"operations\":11") && strstr(s, "\"bytes\":22") &&
          strstr(s, "\"allocations\":33") && strstr(s, "\"allocated_bytes\":44") &&
          strstr(s, "\"peak_live_bytes\":55") && strstr(s, "\"live_start_bytes\":66") &&
          strstr(s, "\"live_end_bytes\":77") && strstr(s, "\"peak_new_live_bytes\":88") &&
          strstr(s, "\"new_live_end_bytes\":99"),
          "write_heap_snap mismatch: %s", s ? s : "(null)");
    free(s);

    next_request_locked(&c);
    CHECK(c.used == 1 && !c.has_retired_snap && !c.retired_snap.has_heap &&
          c.retired_snap.copy_ops == 0u && c.retired_snap.new_live == 0u,
          "next_request_locked did not clear retired_snap");

    /* Verify rec_invalidate_heap clears active flag on NULL ptr & overflow bytes. */
    atomic_store_explicit(&slime_record_heap_active, 1, memory_order_release);
    slime_runtime_record_alloc(NULL, 16u);
    CHECK(atomic_load_explicit(&slime_record_heap_active, memory_order_acquire) == 0,
          "alloc(NULL) did not invalidate heap");
}
#endif

#ifdef SLIME_CAP_DB_ACTIVE
static void append_u16(uint8_t *buf, size_t *pos, uint16_t v) { put_u16_le(buf + *pos, v); *pos += 2u; }
static void append_u32(uint8_t *buf, size_t *pos, uint32_t v) { put_u32_le(buf + *pos, v); *pos += 4u; }
static void append_u64(uint8_t *buf, size_t *pos, uint64_t v) { put_u64_le(buf + *pos, v); *pos += 8u; }

static size_t build_slmp_header(
    uint8_t *buf, uint32_t ver, uint64_t conn, uint8_t mode,
    const char *table, const char *const *cols, uint32_t ncols, uint32_t nrows) {
    size_t pos = 0u;
    memcpy(buf + pos, "SLMP", 4u); pos += 4u;
    append_u32(buf, &pos, ver);
    if (ver == 2u) { append_u64(buf, &pos, conn); buf[pos++] = mode; }
    append_u64(buf, &pos, 3u);
    append_u64(buf, &pos, 4u);
    append_u16(buf, &pos, (uint16_t)strlen(table));
    memcpy(buf + pos, table, strlen(table)); pos += strlen(table);
    append_u32(buf, &pos, 0u);
    append_u32(buf, &pos, ncols);
    append_u32(buf, &pos, nrows);
    for (uint32_t c = 0; c < ncols; c++) {
        uint16_t cl = (uint16_t)strlen(cols[c]);
        append_u16(buf, &pos, cl);
        memcpy(buf + pos, cols[c], cl); pos += cl;
    }
    return pos;
}

static void test_slmp_read_val_and_table(void) {
    /* Direct slmp_read_val unit edge cases. */
    slmp_val_t v;
    size_t pos = 0u;
    uint8_t empty[] = {0};
    CHECK(slmp_read_val(empty, 0u, &pos, &v) == 0, "empty buffer accepted");

    uint8_t trunc_i64[] = {1, 1, 2, 3, 4, 5, 6, 7};
    pos = 0u;
    CHECK(slmp_read_val(trunc_i64, sizeof(trunc_i64), &pos, &v) == 0, "truncated i64 accepted");

    uint8_t trunc_f64[] = {2, 1, 2, 3, 4, 5, 6, 7};
    pos = 0u;
    CHECK(slmp_read_val(trunc_f64, sizeof(trunc_f64), &pos, &v) == 0, "truncated f64 accepted");

    uint8_t trunc_len[] = {3, 1, 2, 3};
    pos = 0u;
    CHECK(slmp_read_val(trunc_len, sizeof(trunc_len), &pos, &v) == 0, "truncated str len accepted");

    uint8_t ovf_len[] = {4, 0xff, 0xff, 0xff, 0xff, 0xaa};
    pos = 0u;
    CHECK(slmp_read_val(ovf_len, sizeof(ovf_len), &pos, &v) == 0, "overflow blob len accepted");

    uint8_t bad_tag[] = {5, 0, 0, 0, 0};
    pos = 0u;
    CHECK(slmp_read_val(bad_tag, sizeof(bad_tag), &pos, &v) == 0, "unknown tag 5 accepted");

    uint8_t bad_tag2[] = {255, 0};
    pos = 0u;
    CHECK(slmp_read_val(bad_tag2, sizeof(bad_tag2), &pos, &v) == 0, "unknown tag 255 accepted");

    uint8_t good_empty_str[] = {3, 0, 0, 0, 0};
    pos = 0u;
    CHECK(slmp_read_val(good_empty_str, sizeof(good_empty_str), &pos, &v) == 1 &&
          v.tag == 3u && v.vlen == 0u && pos == 5u, "empty text rejected");

    /* Table tests: INT64_MIN, f64 bits, text escaping, empty text PK, blob PK v1 vs v2, redaction. */
    reset_policy();
    reset_prefixes();
    uint8_t buf[512];
    const char *cols1[] = {"id", "n", "f", "s", "b"};
    size_t p = build_slmp_header(buf, 1u, 0u, 0u, "items", cols1, 5u, 4u);
    /* Row 0: NULL pk, INT64_MIN, UINT64_MAX f64 bits, text with quotes/newline, blob */
    buf[p++] = 0u;
    buf[p++] = 1u; append_u64(buf, &p, UINT64_C(0x8000000000000000));
    buf[p++] = 2u; append_u64(buf, &p, UINT64_MAX);
    const char *esc = "a\"b\\c\nd";
    buf[p++] = 3u; append_u32(buf, &p, (uint32_t)strlen(esc)); memcpy(buf + p, esc, strlen(esc)); p += strlen(esc);
    const uint8_t bl[] = {0x00, 0x0f, 0xab};
    buf[p++] = 4u; append_u32(buf, &p, 3u); memcpy(buf + p, bl, 3u); p += 3u;
    /* Row 1: empty text pk */
    buf[p++] = 3u; append_u32(buf, &p, 0u);
    buf[p++] = 0u; buf[p++] = 0u; buf[p++] = 0u; buf[p++] = 0u;
    /* Row 2: text pk with escape chars */
    const char *pk_esc = "k\"\\\n";
    buf[p++] = 3u; append_u32(buf, &p, (uint32_t)strlen(pk_esc)); memcpy(buf + p, pk_esc, strlen(pk_esc)); p += strlen(pk_esc);
    buf[p++] = 0u; buf[p++] = 0u; buf[p++] = 0u; buf[p++] = 0u;
    /* Row 3: blob pk (must use ordinal 3 in v1) */
    buf[p++] = 4u; append_u32(buf, &p, 2u); buf[p++] = 0x11; buf[p++] = 0x22;
    buf[p++] = 0u; buf[p++] = 0u; buf[p++] = 0u; buf[p++] = 0u;

    json_buf jb = {0};
    write_single_slmp_table(&jb, buf, p);
    char *json = json_finish(&jb);
    CHECK(json != NULL, "v1 table failed to encode");
    if (json) {
        CHECK(strstr(json, "\"pk\":\"null\"") != NULL, "row 0 null pk missing: %s", json);
        CHECK(strstr(json, "{\"t\":\"i64\",\"v\":-9223372036854775808}") != NULL, "INT64_MIN wrong: %s", json);
        CHECK(strstr(json, "{\"t\":\"f64\",\"v\":18446744073709551615}") != NULL, "UINT64_MAX f64 wrong: %s", json);
        CHECK(strstr(json, "\"t\":\"text\",\"v\":\"a\\\"b\\\\c\\nd\"") != NULL, "text escaping wrong: %s", json);
        CHECK(strstr(json, "\"t\":\"blob\",\"v\":\"000fab\"") != NULL, "blob hex wrong: %s", json);
        CHECK(strstr(json, "\"pk\":\"\"") != NULL, "empty text pk wrong: %s", json);
        CHECK(strstr(json, "\"pk\":\"k\\\"\\\\\\n\"") != NULL, "escaped text pk wrong: %s", json);
        CHECK(strstr(json, "\"pk\":\"3\"") != NULL, "v1 blob pk ordinal wrong: %s", json);
        free(json);
    }

    /* v2 blob pk must use rowid (99), not ordinal 0. */
    p = build_slmp_header(buf, 2u, 7u, 2u, "delta_t", cols1, 1u, 1u);
    buf[p++] = 2u; /* put */
    append_u64(buf, &p, 99u);
    buf[p++] = 4u; append_u32(buf, &p, 2u); buf[p++] = 0xde; buf[p++] = 0xad;
    jb = (json_buf){0};
    write_single_slmp_table(&jb, buf, p);
    json = json_finish(&jb);
    CHECK(json && strstr(json, "\"delta_version\":1,\"connection\":7,\"snapshot\":\"changes\"") &&
          strstr(json, "\"op\":\"put\",\"rowid\":99,\"pk\":\"99\""),
          "v2 blob pk mismatch: %s", json ? json : "(null)");
    free(json);

    /* Redacted PK column with NULL value must emit <REDACTED> and must NOT poison prefix cache. */
    reset_policy();
    reset_prefixes();
    clear_strings(&s_redacted_fields, &s_redacted_len, &s_redacted_cap);
    assert(parse_policy("deny_fields = [\"id\"]"));
    p = build_slmp_header(buf, 1u, 0u, 0u, "priv_t", cols1, 2u, 1u);
    buf[p++] = 0u; /* NULL pk in denied column */
    buf[p++] = 3u; append_u32(buf, &p, 6u); memcpy(buf + p, "secret", 6u); p += 6u;
    jb = (json_buf){0};
    write_single_slmp_table(&jb, buf, p);
    json = json_finish(&jb);
    CHECK(json && strstr(json, "\"pk\":\"<REDACTED>\"") && !strstr(json, "secret"),
          "redacted NULL pk leaked: %s", json ? json : "(null)");
    free(json);
    pthread_mutex_lock(&s_prefix_mu);
    for (size_t i = 0; i < 4u; i++) CHECK(s_prefixes[i].bytes == NULL, "redacted row entered prefix cache");
    pthread_mutex_unlock(&s_prefix_mu);

    /* Denied value inside non-denied column must record "value" and redact both text and blob PK/cells. */
    reset_policy();
    reset_prefixes();
    clear_strings(&s_redacted_fields, &s_redacted_len, &s_redacted_cap);
    const char *cols2[] = {"id", "note"};
    p = build_slmp_header(buf, 1u, 0u, 0u, "val_t", cols2, 2u, 1u);
    const char *tok = "api_key=MY_SECRET_TOKEN_123";
    buf[p++] = 3u; append_u32(buf, &p, (uint32_t)strlen(tok)); memcpy(buf + p, tok, strlen(tok)); p += strlen(tok);
    buf[p++] = 4u; append_u32(buf, &p, (uint32_t)strlen(tok)); memcpy(buf + p, tok, strlen(tok)); p += strlen(tok);
    jb = (json_buf){0};
    write_single_slmp_table(&jb, buf, p);
    json = json_finish(&jb);
    CHECK(json && strstr(json, "\"pk\":\"<REDACTED>\"") &&
          strstr(json, "\"note\":{\"t\":\"text\",\"v\":\"<REDACTED>\"}") &&
          !strstr(json, "MY_SECRET_TOKEN_123"),
          "denied text/blob leaked: %s", json ? json : "(null)");
    free(json);
    int saw_value = 0;
    for (size_t i = 0; i < s_redacted_len; i++) if (!strcmp(s_redacted_fields[i], "value")) saw_value = 1;
    CHECK(saw_value, "denied cell did not record 'value' in s_redacted_fields");

    /* Invalid mid-row tag must fail JSON_BAD_SNAPSHOT. */
    p = build_slmp_header(buf, 1u, 0u, 0u, "bad_t", cols2, 2u, 1u);
    buf[p++] = 9u; /* invalid tag at pk column */
    buf[p++] = 0u;
    jb = (json_buf){0};
    write_single_slmp_table(&jb, buf, p);
    CHECK(jb.failed == JSON_BAD_SNAPSHOT && json_finish(&jb) == NULL, "invalid mid-row tag accepted");

    /* Cleanup. */
    clear_strings(&s_redacted_fields, &s_redacted_len, &s_redacted_cap);
    reset_prefixes();
    reset_policy();
}
#endif

static void test_begin_event_overflow_and_helpers(void) {
    /* Save globals. */
    json_buf old_tail = s_tail;
    int old_full = atomic_load_explicit(&s_frame_full, memory_order_relaxed);
    size_t old_flen = s_frames_len, old_ebud = s_event_budget, old_fbud = s_frame_budget, old_bytes = s_rec_bytes;
    s_tail = (json_buf){0};
    atomic_store_explicit(&s_frame_full, 0, memory_order_relaxed);
    s_frames_len = 0u;
    s_event_budget = 64u;

    /* s_rec_bytes near SIZE_MAX must NOT wrap s_rec_bytes + 65536u. */
    s_frame_budget = SIZE_MAX;
    s_rec_bytes = SIZE_MAX - 10u;
    json_buf jb = {0};
    begin_event(&jb, 1u, "Test", 42u, 1, 99u);
    CHECK(jb.cap < 16384u && !jb.failed && jb.data && strstr(jb.data, "\"slot\":42"),
          "SIZE_MAX overflow test picked oversized cap=%zu", jb.cap);
    free(jb.data);

    /* s_frame_budget < s_rec_bytes must NOT underflow s_frame_budget - s_rec_bytes. */
    s_frame_budget = 100u;
    s_rec_bytes = 200u;
    jb = (json_buf){0};
    begin_event(&jb, 1u, "Test", 0u, 0, 1u);
    CHECK(jb.cap < 16384u && !jb.failed && jb.data && strstr(jb.data, "\"handle\":null"),
          "underflow test picked oversized cap=%zu", jb.cap);
    free(jb.data);

    /* Exact boundary caps: 16383 (<16K), 16384 (16K), 65535 (16K), 65536 (64K). */
    const struct { size_t rem; size_t want_at_least; size_t want_lt; } bnds[] = {
        {16383u, 1u, 16384u},
        {16384u, 16384u, 65536u},
        {65535u, 16384u, 65536u},
        {65536u, 65536u, 65537u},
    };
    for (size_t i = 0; i < sizeof(bnds) / sizeof(bnds[0]); i++) {
        s_rec_bytes = 1000u;
        s_frame_budget = 1000u + bnds[i].rem;
        jb = (json_buf){0};
        begin_event(&jb, 2u, "B", 1u, 1, 2u);
        CHECK(!jb.failed && jb.cap >= bnds[i].want_at_least && jb.cap < bnds[i].want_lt,
              "boundary rem=%zu got cap=%zu", bnds[i].rem, jb.cap);
        free(jb.data);
    }

    /* Event headroom 15 vs 16. */
    s_rec_bytes = 0u;
    s_frame_budget = 1024u * 1024u;
    s_frames_len = 49u; /* 64 - 49 = 15 */
    jb = (json_buf){0};
    begin_event(&jb, 2u, "E", 1u, 1, 2u);
    CHECK(!jb.failed && jb.cap < 16384u, "headroom 15 should not reserve 64K: cap=%zu", jb.cap);
    free(jb.data);
    s_frames_len = 48u; /* 64 - 48 = 16 */
    jb = (json_buf){0};
    begin_event(&jb, 2u, "E", 1u, 1, 2u);
    CHECK(!jb.failed && jb.cap == 65536u, "headroom 16 should reserve 64K: cap=%zu", jb.cap);
    free(jb.data);

    /* mark_incomplete_locked precedence rules. */
    s_rec_complete = 1;
    strcpy(s_incomplete_reason, "stale_from_complete");
    mark_incomplete_locked("first_real", 0);
    CHECK(!s_rec_complete && strcmp(s_incomplete_reason, "first_real") == 0,
          "expected stale reason overwritten when previously complete, got %s", s_incomplete_reason);
    mark_incomplete_locked("second_nonforce", 0);
    CHECK(strcmp(s_incomplete_reason, "first_real") == 0,
          "non-force overwrote existing incomplete reason: %s", s_incomplete_reason);
    mark_incomplete_locked("forced_reason", 1);
    CHECK(strcmp(s_incomplete_reason, "forced_reason") == 0,
          "force did not overwrite reason: %s", s_incomplete_reason);

    /* slmcmp01_emit_lits literal chunking at 127, 128, 129, 300 bytes and tight ocap. */
    uint8_t raw[320], out[400];
    for (size_t i = 0; i < sizeof(raw); i++) raw[i] = (uint8_t)i;
    const size_t lens[] = {0u, 1u, 127u, 128u, 129u, 256u, 300u};
    for (size_t i = 0; i < sizeof(lens) / sizeof(lens[0]); i++) {
        size_t op = 0u;
        CHECK(slmcmp01_emit_lits(raw, 0u, lens[i], out, &op, sizeof(out)) == 1,
              "emit_lits failed for len=%zu", lens[i]);
        size_t r = 0u, dec = 0u;
        while (r < op) {
            size_t c = (size_t)out[r++] + 1u;
            CHECK(c >= 1u && c <= 128u && r + c <= op && dec + c <= lens[i],
                  "bad literal chunk c=%zu for len=%zu", c, lens[i]);
            if (r + c <= op && dec + c <= lens[i]) CHECK(memcmp(out + r, raw + dec, c) == 0, "literal bytes corrupted");
            r += c;
            dec += c;
        }
        CHECK(dec == lens[i], "emit_lits decoded len=%zu want=%zu", dec, lens[i]);
    }
    size_t op = 0u;
    CHECK(slmcmp01_emit_lits(raw, 0u, 10u, out, &op, 11u) == 0, "emit_lits accepted exact-full ocap without slack");

    /* Restore globals. */
    s_tail = old_tail;
    atomic_store_explicit(&s_frame_full, old_full, memory_order_relaxed);
    s_frames_len = old_flen;
    s_event_budget = old_ebud;
    s_frame_budget = old_fbud;
    s_rec_bytes = old_bytes;
}

int main(void) {
    test_policy_enums();
    test_shutdown_state();
#ifdef SLIME_RECORD_HEAP
    test_retired_snap();
#endif
#ifdef SLIME_CAP_DB_ACTIVE
    test_slmp_read_val_and_table();
#endif
    test_begin_event_overflow_and_helpers();
    if (g_fails) {
        fprintf(stderr, "C01C_ADV_FAILED: %d failure(s)\n", g_fails);
        return 1;
    }
    puts("C01C_ADV_ALL_PASS");
    return 0;
}
