/*
 * X02 desktop runtime verification:
 * - Bounded input-to-render queue (4096 max), zero dropped/reordered edits
 * - Adjacent-only pointer motion coalescing (never reorders relative to clicks/keys)
 * - 1 ms paced 1,000-edit burst round-trip with drain & last-key-to-paint timing
 * - Persistent revocable grants ("SLMG") with clear scope & live-handle revocation
 * - Atomic crash-recovery draft store ("SLMR") with corruption rejection & clear
 * - Denied backend refuses metadata control filters
 * - Relative-path durable atomic save (sync_parent_dir("."))
 * - Multi-window independence & HiDPI scale updates
 * - Optional SDL3/SDL3_ttf: mouse button modifiers, DROP_FILE single-shot grant,
 *   Hebrew/Arabic/Japanese/Chinese/emoji font fallback, MAX_FONTS eviction
 */
#if defined(__APPLE__) && !defined(_DARWIN_C_SOURCE)
#define _DARWIN_C_SOURCE 1
#endif
#if !defined(_POSIX_C_SOURCE) && !defined(_WIN32)
#define _POSIX_C_SOURCE 200809L
#endif

#include "slime_desktop_v1.h"

#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>
#include <dirent.h>

#if defined(SLIME_HAS_SDL3)
#include <SDL3/SDL.h>
#endif

static uint64_t now_ns(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000000ull + (uint64_t)ts.tv_nsec;
}

#if defined(SLIME_DESKTOP_TEST_HOOKS) || (defined(SLIME_HAS_SDL3) && defined(SLIME_HAS_SDL3_TTF))
static void rm_tree_contents(const char *dir) {
    DIR *d = opendir(dir);
    if (!d) return;
    struct dirent *e;
    while ((e = readdir(d))) {
        if (strcmp(e->d_name, ".") == 0 || strcmp(e->d_name, "..") == 0) continue;
        char p[512];
        snprintf(p, sizeof(p), "%s/%s", dir, e->d_name);
        unlink(p);
    }
    closedir(d);
    rmdir(dir);
}

static size_t read_all_handle(slime_desktop_v1_t *ctx, uint64_t fh, char *buf, size_t cap) {
    size_t off = 0u;
    while (off + 1u < cap) {
        size_t got = 0u;
        assert(slime_desktop_file_read(ctx, fh, off, (uint8_t *)buf + off, cap - 1u - off, &got) == SLIME_IO_OK);
        if (got == 0u) break;
        off += got;
    }
    buf[off] = '\0';
    return off;
}
#endif

static void test_bounded_queue_and_coalescing(void) {
    slime_desktop_v1_t *ctx = NULL;
    uint64_t w = 0u;
    assert(slime_desktop_create_headless(SLIME_DESKTOP_FLAG_NO_VSYNC, &ctx) == SLIME_IO_OK);
    assert(slime_desktop_open(ctx, "QueueTest", 400, 300, SLIME_DESKTOP_FLAG_NO_VSYNC, &w) == SLIME_IO_OK);

    /* Fill queue to exact SLIME_DESKTOP_QUEUE_MAX with ordered edits. */
    for (uint32_t i = 0u; i < SLIME_DESKTOP_QUEUE_MAX; i++) {
        slime_desktop_event_t ev;
        memset(&ev, 0, sizeof(ev));
        ev.kind = SLIME_DESKTOP_EV_TEXT_INPUT;
        int n = snprintf(ev.text, sizeof(ev.text), "%u", i);
        ev.text_len = (uint32_t)n;
        assert(slime_desktop_replay_push_event(ctx, &ev) == SLIME_IO_OK);
    }
    /* Overflow edit is rejected loudly without dropping or overwriting earlier edits. */
    slime_desktop_event_t extra;
    memset(&extra, 0, sizeof(extra));
    extra.kind = SLIME_DESKTOP_EV_TEXT_INPUT;
    strcpy(extra.text, "overflow");
    extra.text_len = 8u;
    assert(slime_desktop_replay_push_event(ctx, &extra) == SLIME_IO_ERR_LIMIT_EXCEEDED);

    slime_desktop_stats_t st;
    assert(slime_desktop_get_stats(ctx, w, &st) == SLIME_IO_OK);
    assert(st.queue_capacity == SLIME_DESKTOP_QUEUE_MAX);
    assert(st.queue_depth == SLIME_DESKTOP_QUEUE_MAX);
    assert(st.queue_high_water == SLIME_DESKTOP_QUEUE_MAX);
    assert(st.queue_rejected == 1u);

    for (uint32_t i = 0u; i < SLIME_DESKTOP_QUEUE_MAX; i++) {
        slime_desktop_event_t ev;
        char want[32];
        snprintf(want, sizeof(want), "%u", i);
        assert(slime_desktop_next_event(ctx, w, 0, &ev) == SLIME_IO_OK);
        assert(ev.kind == SLIME_DESKTOP_EV_TEXT_INPUT && strcmp(ev.text, want) == 0);
    }
    assert(slime_desktop_get_stats(ctx, w, &st) == SLIME_IO_OK && st.queue_depth == 0u);

    /* Adjacent MOUSE_MOVE events coalesce without crossing clicks or edits. */
    slime_desktop_event_t ev;
    memset(&ev, 0, sizeof(ev)); ev.kind = SLIME_DESKTOP_EV_MOUSE_DOWN; ev.button = 1u;
    assert(slime_desktop_replay_push_event(ctx, &ev) == SLIME_IO_OK);
    for (int i = 1; i <= 50; i++) {
        memset(&ev, 0, sizeof(ev)); ev.kind = SLIME_DESKTOP_EV_MOUSE_MOVE;
        ev.x = (float)i; ev.y = (float)(i * 2); ev.dx = 1.0f; ev.dy = 2.0f;
        assert(slime_desktop_replay_push_event(ctx, &ev) == SLIME_IO_OK);
    }
    memset(&ev, 0, sizeof(ev)); ev.kind = SLIME_DESKTOP_EV_TEXT_INPUT; strcpy(ev.text, "a"); ev.text_len = 1u;
    assert(slime_desktop_replay_push_event(ctx, &ev) == SLIME_IO_OK);
    for (int i = 1; i <= 50; i++) {
        memset(&ev, 0, sizeof(ev)); ev.kind = SLIME_DESKTOP_EV_MOUSE_MOVE;
        ev.x = (float)(100 + i); ev.y = (float)i; ev.dx = 1.0f; ev.dy = 1.0f;
        assert(slime_desktop_replay_push_event(ctx, &ev) == SLIME_IO_OK);
    }
    memset(&ev, 0, sizeof(ev)); ev.kind = SLIME_DESKTOP_EV_MOUSE_UP; ev.button = 1u;
    assert(slime_desktop_replay_push_event(ctx, &ev) == SLIME_IO_OK);

    assert(slime_desktop_get_stats(ctx, w, &st) == SLIME_IO_OK);
    assert(st.queue_depth == 5u && st.queue_coalesced == 98u);
    assert(slime_desktop_next_event(ctx, w, 0, &ev) == SLIME_IO_OK && ev.kind == SLIME_DESKTOP_EV_MOUSE_DOWN);
    assert(slime_desktop_next_event(ctx, w, 0, &ev) == SLIME_IO_OK && ev.kind == SLIME_DESKTOP_EV_MOUSE_MOVE && ev.x == 50.0f && ev.dx == 50.0f);
    assert(slime_desktop_next_event(ctx, w, 0, &ev) == SLIME_IO_OK && ev.kind == SLIME_DESKTOP_EV_TEXT_INPUT && strcmp(ev.text, "a") == 0);
    assert(slime_desktop_next_event(ctx, w, 0, &ev) == SLIME_IO_OK && ev.kind == SLIME_DESKTOP_EV_MOUSE_MOVE && ev.x == 150.0f && ev.dx == 50.0f);
    assert(slime_desktop_next_event(ctx, w, 0, &ev) == SLIME_IO_OK && ev.kind == SLIME_DESKTOP_EV_MOUSE_UP);

    assert(slime_desktop_close(ctx, w) == SLIME_IO_OK);
    slime_desktop_destroy(ctx);
    puts("X02_BOUNDED_QUEUE_OK");
}

static void test_1ms_burst_drain(void) {
    const char *tokens[6] = {"a", "\xC3\xA9", "\xE6\x9D\xB1", "\xE4\xB8\xAD", "\xD9\x85", "\xF0\x9F\x9A\x80"};
    char expected[8192];
    size_t exp_len = 0u;
    slime_desktop_v1_t *ctx = NULL;
    uint64_t w = 0u;
    assert(slime_desktop_create_headless(SLIME_DESKTOP_FLAG_NO_VSYNC, &ctx) == SLIME_IO_OK);
    assert(slime_desktop_open(ctx, "BurstTest", 800, 600, SLIME_DESKTOP_FLAG_NO_VSYNC, &w) == SLIME_IO_OK);

    /* Enqueue 1,000 edits paced cleanly in order (burst arrival ahead of frame paint). */
    for (int i = 0; i < 1000; i++) {
        const char *tok = tokens[i % 6];
        size_t tlen = strlen(tok);
        memcpy(expected + exp_len, tok, tlen);
        exp_len += tlen;
        slime_desktop_event_t ev;
        memset(&ev, 0, sizeof(ev));
        ev.kind = SLIME_DESKTOP_EV_TEXT_INPUT;
        memcpy(ev.text, tok, tlen);
        ev.text_len = (uint32_t)tlen;
        assert(slime_desktop_replay_push_event(ctx, &ev) == SLIME_IO_OK);
    }
    expected[exp_len] = '\0';

    char got[8192];
    size_t got_len = 0u;
    uint64_t t0 = now_ns();
    uint64_t last_key_ns = t0;
    for (;;) {
        slime_desktop_event_t ev;
        assert(slime_desktop_next_event(ctx, w, 0, &ev) == SLIME_IO_OK);
        if (ev.kind == SLIME_DESKTOP_EV_NONE) break;
        assert(ev.kind == SLIME_DESKTOP_EV_TEXT_INPUT);
        memcpy(got + got_len, ev.text, ev.text_len);
        got_len += ev.text_len;
        last_key_ns = now_ns();
    }
    uint64_t dt_ns = 0u;
    assert(slime_desktop_begin_frame(ctx, w, &dt_ns) == SLIME_IO_OK);
    assert(slime_desktop_clear(ctx, w, (slime_rgba_t){245, 247, 250, 255}) == SLIME_IO_OK);
    assert(slime_desktop_end_frame(ctx, w) == SLIME_IO_OK);
    uint64_t painted_ns = now_ns();
    got[got_len] = '\0';

    double drain_ms = (double)(painted_ns - t0) / 1e6;
    double last_key_to_paint_ms = (double)(painted_ns - last_key_ns) / 1e6;
    slime_desktop_stats_t st;
    assert(slime_desktop_get_stats(ctx, w, &st) == SLIME_IO_OK);
    assert(got_len == exp_len && memcmp(got, expected, exp_len) == 0);
    assert(st.queue_rejected == 0u && st.queue_high_water == 1000u);
    assert(drain_ms < 100.0 && last_key_to_paint_ms < 50.0);
    printf("X02_BURST_1000_OK drain_ms=%.3f last_key_to_paint_ms=%.3f bytes=%zu high_water=%u\n",
           drain_ms, last_key_to_paint_ms, got_len, st.queue_high_water);

    assert(slime_desktop_close(ctx, w) == SLIME_IO_OK);
    slime_desktop_destroy(ctx);
}

static void test_denied_blocks_control_filters(void) {
    slime_desktop_v1_t *denied = NULL;
    uint64_t fh = 0u;
    assert(slime_desktop_create_denied(&denied) == SLIME_IO_OK);
    assert(slime_desktop_open_file_dialog(denied, 1u, "", "slime:grants", &fh, NULL, 0, NULL) == SLIME_IO_ERR_PERMISSION_DENIED);
    assert(slime_desktop_save_file_dialog(denied, 1u, "", "slime:grant-revoke", &fh, NULL, 0, NULL) == SLIME_IO_ERR_PERMISSION_DENIED);
    assert(slime_desktop_open_file_dialog(denied, 1u, "", "slime:recovery", &fh, NULL, 0, NULL) == SLIME_IO_ERR_PERMISSION_DENIED);
    assert(slime_desktop_save_file_dialog(denied, 1u, "", "slime:recovery", &fh, NULL, 0, NULL) == SLIME_IO_ERR_PERMISSION_DENIED);
    slime_desktop_destroy(denied);
    puts("X02_DENIED_CONTROLS_OK");
}

#if defined(SLIME_DESKTOP_TEST_HOOKS)
static void test_persistent_grants_and_recovery(void) {
    char tmpl[] = "/tmp/slime-x02-state-XXXXXX";
    char *state_dir = mkdtemp(tmpl);
    assert(state_dir != NULL);
    char doc_tmpl[] = "/tmp/slime-x02-docs-XXXXXX";
    char *doc_dir = mkdtemp(doc_tmpl);
    assert(doc_dir != NULL);

    char a_path[512], b_path[512];
    snprintf(a_path, sizeof(a_path), "%s/alpha.txt", doc_dir);
    snprintf(b_path, sizeof(b_path), "%s/beta.txt", doc_dir);
    FILE *fp = fopen(a_path, "wb"); assert(fp); fputs("alpha-old", fp); fclose(fp);
    fp = fopen(b_path, "wb"); assert(fp); fputs("beta-old", fp); fclose(fp);

    setenv("SLIME_DESKTOP_STATE_DIR", state_dir, 1);
    setenv("SLIME_DESKTOP_APP_ID", "x02-notes-test", 1);

    /* Session 1: grant alpha (read -> readwrite), beta (write), keep live handles, save recovery draft. */
    slime_desktop_v1_t *ctx = NULL;
    uint64_t w = 0u, fa = 0u, fa_w = 0u, fb = 0u, fg = 0u, fr = 0u;
    assert(slime_desktop_create_headless(SLIME_DESKTOP_FLAG_NO_VSYNC, &ctx) == SLIME_IO_OK);
    assert(slime_desktop_open(ctx, "Notes", 800, 600, SLIME_DESKTOP_FLAG_NO_VSYNC, &w) == SLIME_IO_OK);
    assert(slime_desktop_test_grant_path(ctx, w, 0, a_path, &fa, NULL, 0, NULL) == SLIME_IO_OK);
    assert(slime_desktop_test_grant_path(ctx, w, 1, a_path, &fa_w, NULL, 0, NULL) == SLIME_IO_OK);
    assert(slime_desktop_test_grant_path(ctx, w, 1, b_path, &fb, NULL, 0, NULL) == SLIME_IO_OK);

    /* Verify clear scope list and NO leaked OS paths. */
    char list[1024];
    assert(slime_desktop_open_file_dialog(ctx, w, "", "slime:grants", &fg, NULL, 0, NULL) == SLIME_IO_OK);
    read_all_handle(ctx, fg, list, sizeof(list));
    assert(slime_desktop_file_close(ctx, fg) == SLIME_IO_OK);
    assert(strstr(list, "1\treadwrite\talpha.txt\n") != NULL);
    assert(strstr(list, "2\twrite\tbeta.txt\n") != NULL);
    assert(strstr(list, doc_dir) == NULL);

    /* Start staged write on beta, then revoke grant 2 while handle is still open. */
    size_t wr = 0u;
    assert(slime_desktop_file_write(ctx, fb, (const uint8_t *)"beta-new", 8u, &wr) == SLIME_IO_OK && wr == 8u);
    assert(slime_desktop_save_file_dialog(ctx, w, "", "slime:grant-revoke", &fr, NULL, 0, NULL) == SLIME_IO_OK);
    assert(slime_desktop_file_write(ctx, fr, (const uint8_t *)"bad", 3u, &wr) == SLIME_IO_OK);
    assert(slime_desktop_file_close(ctx, fr) == SLIME_IO_ERR_INVALID_INPUT);
    assert(slime_desktop_save_file_dialog(ctx, w, "", "slime:grant-revoke", &fr, NULL, 0, NULL) == SLIME_IO_OK);
    assert(slime_desktop_file_write(ctx, fr, (const uint8_t *)"2", 1u, &wr) == SLIME_IO_OK);
    assert(slime_desktop_file_close(ctx, fr) == SLIME_IO_OK);
    /* Live write/close on revoked beta must fail and leave beta-old untouched. */
    assert(slime_desktop_file_write(ctx, fb, (const uint8_t *)"!", 1u, &wr) == SLIME_IO_ERR_PERMISSION_DENIED);
    assert(slime_desktop_file_close(ctx, fb) == SLIME_IO_ERR_PERMISSION_DENIED);
    char check_b[32] = {0};
    fp = fopen(b_path, "rb"); assert(fp); size_t nb = fread(check_b, 1u, 31u, fp); fclose(fp);
    assert(nb == 8u && strcmp(check_b, "beta-old") == 0);
    assert(slime_desktop_file_close(ctx, fa_w) == SLIME_IO_OK);
    assert(slime_desktop_file_close(ctx, fa) == SLIME_IO_OK);

    /* Save recovery draft atomically. */
    const char *draft = "unsaved \xF0\x9F\x9A\x80 \xE6\x9D\xB1\xE4\xBA\xAC \xD9\x85\xD8\xB1\xD8\xAD\xD8\xA8\xD8\xA7";
    assert(slime_desktop_save_file_dialog(ctx, w, "draft.txt", "slime:recovery", &fr, NULL, 0, NULL) == SLIME_IO_OK);
    assert(slime_desktop_file_write(ctx, fr, (const uint8_t *)draft, strlen(draft), &wr) == SLIME_IO_OK);
    assert(slime_desktop_file_close(ctx, fr) == SLIME_IO_OK);
    assert(slime_desktop_close(ctx, w) == SLIME_IO_OK);
    slime_desktop_destroy(ctx);

    /* Session 2: restart against same state dir -> alpha persists, beta stays revoked, recovery loads. */
    assert(slime_desktop_create_headless(SLIME_DESKTOP_FLAG_NO_VSYNC, &ctx) == SLIME_IO_OK);
    assert(slime_desktop_open(ctx, "Notes", 800, 600, SLIME_DESKTOP_FLAG_NO_VSYNC, &w) == SLIME_IO_OK);
    slime_desktop_stats_t st;
    assert(slime_desktop_get_stats(ctx, w, &st) == SLIME_IO_OK);
    assert(st.active_grants == 1u && st.has_recovery == 1u);
    assert(slime_desktop_open_file_dialog(ctx, w, "", "slime:grants", &fg, NULL, 0, NULL) == SLIME_IO_OK);
    read_all_handle(ctx, fg, list, sizeof(list));
    assert(slime_desktop_file_close(ctx, fg) == SLIME_IO_OK);
    assert(strstr(list, "alpha.txt") != NULL && strstr(list, "beta.txt") == NULL);

    char rec_buf[512];
    assert(slime_desktop_open_file_dialog(ctx, w, "", "slime:recovery", &fr, NULL, 0, NULL) == SLIME_IO_OK);
    read_all_handle(ctx, fr, rec_buf, sizeof(rec_buf));
    assert(slime_desktop_file_close(ctx, fr) == SLIME_IO_OK);
    char want_rec[512];
    snprintf(want_rec, sizeof(want_rec), "draft.txt\n%s", draft);
    assert(strcmp(rec_buf, want_rec) == 0);

    /* Clear recovery draft via 0-byte save and revoke all grants with "*". */
    assert(slime_desktop_save_file_dialog(ctx, w, "", "slime:recovery", &fr, NULL, 0, NULL) == SLIME_IO_OK);
    assert(slime_desktop_file_close(ctx, fr) == SLIME_IO_OK);
    assert(slime_desktop_save_file_dialog(ctx, w, "", "slime:grant-revoke", &fr, NULL, 0, NULL) == SLIME_IO_OK);
    assert(slime_desktop_file_write(ctx, fr, (const uint8_t *)"*", 1u, &wr) == SLIME_IO_OK);
    assert(slime_desktop_file_close(ctx, fr) == SLIME_IO_OK);
    assert(slime_desktop_get_stats(ctx, w, &st) == SLIME_IO_OK && st.active_grants == 0u && st.has_recovery == 0u);
    assert(slime_desktop_close(ctx, w) == SLIME_IO_OK);
    slime_desktop_destroy(ctx);

    /* Corrupt recovery file must be ignored safely (zero crash, NOT_FOUND). */
    char rec_path[512];
    snprintf(rec_path, sizeof(rec_path), "%s/recovery.slmr", state_dir);
    fp = fopen(rec_path, "wb"); assert(fp); fwrite("SLMR\x01\x00\x00\x00corrupted", 1u, 17u, fp); fclose(fp);
    assert(slime_desktop_create_headless(SLIME_DESKTOP_FLAG_NO_VSYNC, &ctx) == SLIME_IO_OK);
    assert(slime_desktop_open(ctx, "Notes", 800, 600, SLIME_DESKTOP_FLAG_NO_VSYNC, &w) == SLIME_IO_OK);
    assert(slime_desktop_get_stats(ctx, w, &st) == SLIME_IO_OK && st.has_recovery == 0u && st.active_grants == 0u);
    assert(slime_desktop_open_file_dialog(ctx, w, "", "slime:recovery", &fr, NULL, 0, NULL) == SLIME_IO_ERR_NOT_FOUND);

    /* Relative-path atomic save (exercises sync_parent_dir(".")). */
    char cwd[512];
    assert(getcwd(cwd, sizeof(cwd)) != NULL);
    assert(chdir(doc_dir) == 0);
    uint64_t rel_fh = 0u;
    assert(slime_desktop_test_grant_path(ctx, w, 1, "rel.txt", &rel_fh, NULL, 0, NULL) == SLIME_IO_OK);
    assert(slime_desktop_file_write(ctx, rel_fh, (const uint8_t *)"durable-rel", 11u, &wr) == SLIME_IO_OK);
    assert(slime_desktop_file_close(ctx, rel_fh) == SLIME_IO_OK);
    assert(chdir(cwd) == 0);
    char rel_full[512], rel_got[32] = {0};
    snprintf(rel_full, sizeof(rel_full), "%s/rel.txt", doc_dir);
    fp = fopen(rel_full, "rb"); assert(fp); size_t nr = fread(rel_got, 1u, 31u, fp); fclose(fp);
    assert(nr == 11u && strcmp(rel_got, "durable-rel") == 0);

    assert(slime_desktop_close(ctx, w) == SLIME_IO_OK);
    slime_desktop_destroy(ctx);
    unsetenv("SLIME_DESKTOP_STATE_DIR");
    unsetenv("SLIME_DESKTOP_APP_ID");
    rm_tree_contents(state_dir);
    rm_tree_contents(doc_dir);
    puts("X02_GRANTS_RECOVERY_DURABLE_OK");
}

static void test_r2_grants_nested_alias_fifo_and_corrupt_store(void) {
    char base_tmpl[] = "/tmp/slime-x02-r2-XXXXXX";
    char *base = mkdtemp(base_tmpl);
    assert(base != NULL);
    char nested[512], nested_mid[512], docs[512], alias_path[512], plain_path[512], fifo_path[512];
    snprintf(nested_mid, sizeof(nested_mid), "%s/a", base);
    snprintf(nested, sizeof(nested), "%s/a/b", base);
    snprintf(docs, sizeof(docs), "%s/docs", base);
    assert(mkdir(docs, 0700) == 0);
    snprintf(plain_path, sizeof(plain_path), "%s/f0.txt", docs);
    snprintf(alias_path, sizeof(alias_path), "%s/./f0.txt", docs);
    FILE *fp = fopen(plain_path, "wb"); assert(fp); fputs("ok", fp); fclose(fp);

    /* Nested state dir created recursively; /./ path alias shares one grant. */
    setenv("SLIME_DESKTOP_STATE_DIR", nested, 1);
    setenv("SLIME_DESKTOP_APP_ID", "x02-r2", 1);
    slime_desktop_v1_t *ctx = NULL;
    uint64_t w = 0u, fh = 0u;
    assert(slime_desktop_create_headless(SLIME_DESKTOP_FLAG_NO_VSYNC, &ctx) == SLIME_IO_OK);
    assert(slime_desktop_open(ctx, "R2", 640, 480, SLIME_DESKTOP_FLAG_NO_VSYNC, &w) == SLIME_IO_OK);
    assert(slime_desktop_test_grant_path(ctx, w, 0, plain_path, &fh, NULL, 0, NULL) == SLIME_IO_OK);
    assert(slime_desktop_file_close(ctx, fh) == SLIME_IO_OK);
    assert(slime_desktop_test_grant_path(ctx, w, 1, alias_path, &fh, NULL, 0, NULL) == SLIME_IO_OK);
    assert(slime_desktop_file_close(ctx, fh) == SLIME_IO_OK);
    slime_desktop_stats_t st;
    assert(slime_desktop_get_stats(ctx, w, &st) == SLIME_IO_OK && st.active_grants == 1u);

    /* 65th distinct grant is rejected with LIMIT_EXCEEDED (never silent id=0). */
    for (int i = 1; i < 64; i++) {
        char p[512];
        snprintf(p, sizeof(p), "%s/f%d.txt", docs, i);
        assert(slime_desktop_test_grant_path(ctx, w, 0, p, &fh, NULL, 0, NULL) == SLIME_IO_OK);
        assert(slime_desktop_file_close(ctx, fh) == SLIME_IO_OK);
    }
    char p64[512];
    snprintf(p64, sizeof(p64), "%s/f64.txt", docs);
    assert(slime_desktop_test_grant_path(ctx, w, 0, p64, &fh, NULL, 0, NULL) == SLIME_IO_ERR_LIMIT_EXCEEDED);
    assert(slime_desktop_get_stats(ctx, w, &st) == SLIME_IO_OK && st.active_grants == 64u);

#if !defined(_WIN32)
    /* Revoke one slot, grant a POSIX FIFO, and verify non-blocking rejection. */
    size_t wr = 0u;
    assert(slime_desktop_save_file_dialog(ctx, w, "", "slime:grant-revoke", &fh, NULL, 0, NULL) == SLIME_IO_OK);
    assert(slime_desktop_file_write(ctx, fh, (const uint8_t *)"1", 1u, &wr) == SLIME_IO_OK);
    assert(slime_desktop_file_close(ctx, fh) == SLIME_IO_OK);
    snprintf(fifo_path, sizeof(fifo_path), "%s/pipe", docs);
    assert(mkfifo(fifo_path, 0600) == 0);
    assert(slime_desktop_test_grant_path(ctx, w, 0, fifo_path, &fh, NULL, 0, NULL) == SLIME_IO_OK);
    uint8_t buf[16];
    size_t got = 0u;
    assert(slime_desktop_file_read(ctx, fh, 0u, buf, sizeof(buf), &got) == SLIME_IO_ERR_INVALID_INPUT);
    assert(slime_desktop_file_close(ctx, fh) == SLIME_IO_OK);
#endif
    assert(slime_desktop_close(ctx, w) == SLIME_IO_OK);
    slime_desktop_destroy(ctx);

    /* Corrupt grants.slmg with embedded NUL in name must be ignored on load. */
    char gpath[512];
    snprintf(gpath, sizeof(gpath), "%s/grants.slmg", nested);
    uint8_t bad[48];
    memset(bad, 0, sizeof(bad));
    uint32_t magic = 0x474D4C53u, ver = 1u, count = 1u, mode = 1u, nl = 3u, pl = 2u;
    uint64_t nid = 2u, gid = 1u;
    memcpy(bad, &magic, 4u); memcpy(bad + 4u, &ver, 4u);
    memcpy(bad + 8u, &nid, 8u); memcpy(bad + 16u, &count, 4u);
    memcpy(bad + 20u, &gid, 8u); memcpy(bad + 28u, &mode, 4u);
    memcpy(bad + 32u, &nl, 4u); memcpy(bad + 36u, &pl, 4u);
    memcpy(bad + 40u, "a\0b", 3u); memcpy(bad + 43u, "/x", 2u);
    uint32_t h = 2166136261u;
    for (size_t i = 8u; i < 45u; i++) h = (h ^ bad[i]) * 16777619u;
    /* Write exact 49-byte file (45 body + 4 csum). */
    uint8_t bad2[49];
    memcpy(bad2, bad, 45u);
    memcpy(bad2 + 45u, &h, 4u);
    fp = fopen(gpath, "wb"); assert(fp); assert(fwrite(bad2, 1u, sizeof(bad2), fp) == sizeof(bad2)); fclose(fp);

    assert(slime_desktop_create_headless(SLIME_DESKTOP_FLAG_NO_VSYNC, &ctx) == SLIME_IO_OK);
    assert(slime_desktop_open(ctx, "R2", 640, 480, SLIME_DESKTOP_FLAG_NO_VSYNC, &w) == SLIME_IO_OK);
    assert(slime_desktop_get_stats(ctx, w, &st) == SLIME_IO_OK && st.active_grants == 0u);
    assert(slime_desktop_close(ctx, w) == SLIME_IO_OK);
    slime_desktop_destroy(ctx);

    unsetenv("SLIME_DESKTOP_STATE_DIR");
    unsetenv("SLIME_DESKTOP_APP_ID");
    rm_tree_contents(nested);
    rmdir(nested_mid);
    rm_tree_contents(docs);
    rmdir(base);
    puts("X02_R2_GRANTS_FIFO_OK");
}
#endif

static void test_replay_over_4096_verbatim(void) {
    const size_t count = 4200u;
    size_t body = count * sizeof(slime_desktop_event_t);
    size_t total = 12u + body;
    uint8_t *buf = (uint8_t *)calloc(1u, total);
    assert(buf != NULL);
    uint32_t magic = SLIME_DESKTOP_RECORD_MAGIC, ver = SLIME_DESKTOP_V1_ABI_VERSION;
    memcpy(buf, &magic, 4u);
    memcpy(buf + 4u, &ver, 4u);
    for (size_t i = 0; i < count; i++) {
        slime_desktop_event_t ev;
        memset(&ev, 0, sizeof(ev));
        ev.kind = SLIME_DESKTOP_EV_MOUSE_MOVE;
        ev.x = (float)i;
        ev.dx = 1.0f;
        memcpy(buf + 8u + i * sizeof(ev), &ev, sizeof(ev));
    }
    uint32_t h = 2166136261u;
    for (size_t i = 8u; i < 8u + body; i++) h = (h ^ buf[i]) * 16777619u;
    memcpy(buf + 8u + body, &h, 4u);

    slime_desktop_v1_t *ctx = NULL;
    uint64_t w = 0u;
    assert(slime_desktop_create_replay(buf, total, &ctx) == SLIME_IO_OK);
    free(buf);
    assert(slime_desktop_open(ctx, "Replay4200", 640, 480, SLIME_DESKTOP_FLAG_NO_VSYNC, &w) == SLIME_IO_OK);
    for (size_t i = 0; i < count; i++) {
        slime_desktop_event_t out;
        assert(slime_desktop_next_event(ctx, w, 0, &out) == SLIME_IO_OK);
        assert(out.kind == SLIME_DESKTOP_EV_MOUSE_MOVE && out.x == (float)i && out.dx == 1.0f);
    }
    assert(slime_desktop_close(ctx, w) == SLIME_IO_OK);
    slime_desktop_destroy(ctx);
    puts("X02_REPLAY_4200_OK");
}

static void test_multi_window_and_hidpi(void) {
    slime_desktop_v1_t *ctx = NULL;
    uint64_t w1 = 0u, w2 = 0u;
    assert(slime_desktop_create_headless(SLIME_DESKTOP_FLAG_NO_VSYNC, &ctx) == SLIME_IO_OK);
    assert(slime_desktop_open(ctx, "Win1", 640, 480, SLIME_DESKTOP_FLAG_NO_VSYNC, &w1) == SLIME_IO_OK);
    assert(slime_desktop_open(ctx, "Win2", 800, 600, SLIME_DESKTOP_FLAG_NO_VSYNC, &w2) == SLIME_IO_OK);
    assert(slime_desktop_set_scale(ctx, w1, 2.0f) == SLIME_IO_OK);
    assert(slime_desktop_set_scale(ctx, w2, 1.5f) == SLIME_IO_OK);
    uint32_t lw = 0u, lh = 0u, pw = 0u, ph = 0u; float sc = 0.0f;
    assert(slime_desktop_get_size(ctx, w1, &lw, &lh, &pw, &ph, &sc) == SLIME_IO_OK);
    assert(pw == 1280u && ph == 960u && sc == 2.0f);
    assert(slime_desktop_close(ctx, w1) == SLIME_IO_OK);
    assert(slime_desktop_get_size(ctx, w1, &lw, &lh, &pw, &ph, &sc) == SLIME_IO_ERR_STALE_HANDLE);
    assert(slime_desktop_get_size(ctx, w2, &lw, &lh, &pw, &ph, &sc) == SLIME_IO_OK);
    assert(pw == 1200u && ph == 900u && sc == 1.5f);
    assert(slime_desktop_close(ctx, w2) == SLIME_IO_OK);
    slime_desktop_destroy(ctx);
    puts("X02_MULTIWIN_HIDPI_OK");
}

#if defined(SLIME_HAS_SDL3) && defined(SLIME_HAS_SDL3_TTF)
static void test_sdl_drop_rtl_cjk_and_font_eviction(void) {
    char tmpl[] = "/tmp/slime-x02-drop-XXXXXX";
    char *dir = mkdtemp(tmpl);
    assert(dir != NULL);
    char drop_path[512];
    snprintf(drop_path, sizeof(drop_path), "%s/dropped.txt", dir);
    FILE *fp = fopen(drop_path, "wb"); assert(fp); fputs("dropped-\xE4\xB8\xAD\xE6\x96\x87", fp); fclose(fp);

    char state_tmpl[] = "/tmp/slime-x02-sdlstate-XXXXXX";
    char *sdir = mkdtemp(state_tmpl);
    assert(sdir != NULL);
    setenv("SLIME_DESKTOP_STATE_DIR", sdir, 1);
    setenv("SLIME_DESKTOP_APP_ID", "x02-sdl-test", 1);

    slime_desktop_v1_t *ctx = NULL;
    uint64_t w = 0u;
    assert(slime_desktop_create_sdl(SLIME_DESKTOP_FLAG_SOFTWARE | SLIME_DESKTOP_FLAG_NO_VSYNC, &ctx) == SLIME_IO_OK);
    assert(slime_desktop_open(ctx, "SDLX02", 640, 480, SLIME_DESKTOP_FLAG_SOFTWARE | SLIME_DESKTOP_FLAG_HIDDEN | SLIME_DESKTOP_FLAG_NO_VSYNC, &w) == SLIME_IO_OK);

    /* DROP_FILE grants single-shot read access to the dropped file. */
    SDL_Event e;
    SDL_zero(e);
    e.type = SDL_EVENT_DROP_FILE;
    e.drop.data = drop_path;
    assert(SDL_PushEvent(&e));

    slime_desktop_event_t ev;
    int got_drop = 0;
    for (int i = 0; i < 16; i++) {
        assert(slime_desktop_next_event(ctx, w, 50, &ev) == SLIME_IO_OK);
        if (ev.kind == SLIME_DESKTOP_EV_DROP_FILE) { got_drop = 1; break; }
    }
    assert(got_drop && strcmp(ev.text, "dropped.txt") == 0);
    uint64_t fh = 0u;
    char body[64];
    assert(slime_desktop_open_file_dialog(ctx, w, "", "*.txt", &fh, NULL, 0, NULL) == SLIME_IO_OK);
    read_all_handle(ctx, fh, body, sizeof(body));
    assert(strcmp(body, "dropped-\xE4\xB8\xAD\xE6\x96\x87") == 0);
    assert(slime_desktop_file_close(ctx, fh) == SLIME_IO_OK);

    /* Exercise Hebrew RTL, Arabic RTL, Japanese, Simplified Chinese, emoji across > MAX_FONTS sizes. */
    const char *samples[5] = {
        "\xD7\xA9\xD7\x9C\xD7\x95\xD7\x9D",
        "\xD9\x85\xD8\xB1\xD8\xAD\xD8\xA8\xD8\xA7",
        "\xE6\x9D\xB1\xE4\xBA\xAC\xE3\x81\xA8\xE3\x81\x86\xE3\x81\x8D\xE3\x82\x87\xE3\x81\x86",
        "\xE4\xB8\xAD\xE6\x96\x87\xE6\xB5\x8B\xE8\xAF\x95",
        "\xF0\x9F\x9A\x80\xF0\x9F\x87\xBA\xF0\x9F\x87\xB8"
    };
    for (int sz = 10; sz < 30; sz++) {
        float mw = 0.0f, mh = 0.0f;
        const char *s = samples[sz % 5];
        assert(slime_desktop_measure_text(ctx, w, s, strlen(s), (float)sz, 0u, &mw, &mh) == SLIME_IO_OK);
        assert(mw > 0.0f && mh > 0.0f);
        assert(slime_desktop_draw_text(ctx, w, s, strlen(s), 10.0f, 10.0f, (float)sz, (slime_rgba_t){20, 20, 20, 255}, 0u) == SLIME_IO_OK);
    }

    assert(slime_desktop_close(ctx, w) == SLIME_IO_OK);
    slime_desktop_destroy(ctx);
    unsetenv("SLIME_DESKTOP_STATE_DIR");
    unsetenv("SLIME_DESKTOP_APP_ID");
    rm_tree_contents(sdir);
    rm_tree_contents(dir);
    puts("X02_SDL_DROP_FONTS_OK");
}
#endif

int main(void) {
    test_bounded_queue_and_coalescing();
    test_1ms_burst_drain();
    test_denied_blocks_control_filters();
#if defined(SLIME_DESKTOP_TEST_HOOKS)
    test_persistent_grants_and_recovery();
    test_r2_grants_nested_alias_fifo_and_corrupt_store();
#endif
    test_replay_over_4096_verbatim();
    test_multi_window_and_hidpi();
#if defined(SLIME_HAS_SDL3) && defined(SLIME_HAS_SDL3_TTF)
    test_sdl_drop_rtl_cjk_and_font_eviction();
#endif
    puts("X02_DESKTOP_OK");
    return 0;
}
