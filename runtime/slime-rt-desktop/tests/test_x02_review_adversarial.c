/*
 * Independent blind adversarial tests for X02 desktop runtime.
 * Compiled standalone against slime_desktop_v1.c (and optionally SDL3/SDL3_ttf).
 */
#if defined(__APPLE__) && !defined(_DARWIN_C_SOURCE)
#define _DARWIN_C_SOURCE 1
#endif
#if !defined(_POSIX_C_SOURCE) && !defined(_WIN32)
#define _POSIX_C_SOURCE 200809L
#endif

#include "../slime_desktop_v1.h"

#include <dirent.h>
#include <errno.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

static int g_failures = 0;

#define ADV_CHECK(cond, msg) do { \
    if (!(cond)) { \
        fprintf(stderr, "ADV_FAIL [%s:%d]: %s\n", __FILE__, __LINE__, (msg)); \
        g_failures++; \
    } \
} while (0)

static void rm_tree(const char *path) {
    struct stat st;
    if (lstat(path, &st) != 0) return;
    if (S_ISDIR(st.st_mode)) {
        DIR *d = opendir(path);
        if (d) {
            struct dirent *e;
            while ((e = readdir(d))) {
                if (strcmp(e->d_name, ".") == 0 || strcmp(e->d_name, "..") == 0) continue;
                char child[1024];
                snprintf(child, sizeof(child), "%s/%s", path, e->d_name);
                rm_tree(child);
            }
            closedir(d);
        }
        rmdir(path);
    } else {
        unlink(path);
    }
}

static uint32_t adv_fnv1a(const uint8_t *p, size_t n) {
    uint32_t h = 2166136261u;
    for (size_t i = 0; i < n; i++) {
        h ^= (uint32_t)p[i];
        h *= 16777619u;
    }
    return h;
}

static void adv_put(uint8_t *dst, size_t *off, const void *src, size_t n) {
    memcpy(dst + *off, src, n);
    *off += n;
}

static int write_bytes(const char *path, const uint8_t *data, size_t len) {
    FILE *fp = fopen(path, "wb");
    if (!fp) return -1;
    int ok = (len == 0u || fwrite(data, 1u, len, fp) == len) && fclose(fp) == 0;
    return ok ? 0 : -1;
}

static void adv_paced_1ms_stream(void) {
    slime_desktop_v1_t *ctx = NULL;
    uint64_t w = 0u;
    if (slime_desktop_create_headless(SLIME_DESKTOP_FLAG_NO_VSYNC, &ctx) != SLIME_IO_OK ||
        slime_desktop_open(ctx, "Paced1ms", 800, 600, SLIME_DESKTOP_FLAG_NO_VSYNC, &w) != SLIME_IO_OK) {
        ADV_CHECK(0, "setup headless failed");
        if (ctx) slime_desktop_destroy(ctx);
        return;
    }
    const char *tokens[4] = {"a", "\xC3\xA9", "\xE6\x9D\xB1", "\xF0\x9F\x9A\x80"};
    char want[1024], got[1024];
    size_t want_len = 0u, got_len = 0u;
    double max_k2p_ms = 0.0;
    struct timespec nap = {0, 1000000L}; /* 1 ms */
    for (int i = 0; i < 64; i++) {
        const char *tok = tokens[i % 4];
        size_t tl = strlen(tok);
        memcpy(want + want_len, tok, tl);
        want_len += tl;
        slime_desktop_event_t ev;
        memset(&ev, 0, sizeof(ev));
        ev.kind = SLIME_DESKTOP_EV_TEXT_INPUT;
        memcpy(ev.text, tok, tl);
        ev.text_len = (uint32_t)tl;
        struct timespec t0, t1;
        clock_gettime(CLOCK_MONOTONIC, &t0);
        ADV_CHECK(slime_desktop_replay_push_event(ctx, &ev) == SLIME_IO_OK, "1ms push failed");
        slime_desktop_event_t out;
        ADV_CHECK(slime_desktop_next_event(ctx, w, 0, &out) == SLIME_IO_OK, "1ms pop failed");
        ADV_CHECK(out.kind == SLIME_DESKTOP_EV_TEXT_INPUT, "1ms event kind mismatch");
        memcpy(got + got_len, out.text, out.text_len);
        got_len += out.text_len;
        uint64_t dt_ns = 0u;
        ADV_CHECK(slime_desktop_begin_frame(ctx, w, &dt_ns) == SLIME_IO_OK, "begin_frame failed");
        ADV_CHECK(slime_desktop_end_frame(ctx, w) == SLIME_IO_OK, "end_frame failed");
        clock_gettime(CLOCK_MONOTONIC, &t1);
        double ms = (double)(t1.tv_sec - t0.tv_sec) * 1e3 + (double)(t1.tv_nsec - t0.tv_nsec) / 1e6;
        if (ms > max_k2p_ms) max_k2p_ms = ms;
        nanosleep(&nap, NULL);
    }
    ADV_CHECK(got_len == want_len && memcmp(got, want, want_len) == 0, "1ms paced edits dropped or reordered");
    ADV_CHECK(max_k2p_ms < 50.0, "1ms paced key-to-paint exceeded 50ms");
    printf("ADV_PACED_1MS max_k2p_ms=%.3f bytes=%zu\n", max_k2p_ms, got_len);
    slime_desktop_close(ctx, w);
    slime_desktop_destroy(ctx);
}

static void adv_replay_over_4096_events(void) {
    const size_t count = 4200u;
    size_t body = count * sizeof(slime_desktop_event_t);
    uint8_t *rec = (uint8_t *)calloc(1u, 12u + body);
    if (!rec) { ADV_CHECK(0, "oom"); return; }
    uint32_t magic = SLIME_DESKTOP_RECORD_MAGIC, ver = SLIME_DESKTOP_RECORD_VERSION;
    memcpy(rec, &magic, 4u);
    memcpy(rec + 4u, &ver, 4u);
    for (size_t i = 0; i < count; i++) {
        slime_desktop_event_t ev;
        memset(&ev, 0, sizeof(ev));
        ev.kind = SLIME_DESKTOP_EV_TEXT_INPUT;
        ev.text[0] = 'x';
        ev.text_len = 1u;
        memcpy(rec + 8u + i * sizeof(ev), &ev, sizeof(ev));
    }
    uint32_t csum = adv_fnv1a(rec + 8u, body);
    memcpy(rec + 8u + body, &csum, 4u);
    slime_desktop_v1_t *ctx = NULL;
    slime_io_err_t err = slime_desktop_create_replay(rec, 12u + body, &ctx);
    free(rec);
    ADV_CHECK(err == SLIME_IO_OK, "valid SLMD recording with 4200 events rejected by create_replay");
    if (ctx) slime_desktop_destroy(ctx);
}

#if defined(SLIME_DESKTOP_TEST_HOOKS)
static void adv_max_grants_65th_unrevocable(void) {
    char st_tmpl[] = "/tmp/slime-x02adv-st65-XXXXXX";
    char dc_tmpl[] = "/tmp/slime-x02adv-dc65-XXXXXX";
    char *sdir = mkdtemp(st_tmpl);
    char *ddir = mkdtemp(dc_tmpl);
    ADV_CHECK(sdir && ddir, "mkdtemp failed");
    if (!sdir || !ddir) return;
    setenv("SLIME_DESKTOP_STATE_DIR", sdir, 1);
    setenv("SLIME_DESKTOP_APP_ID", "x02-adv-65", 1);

    slime_desktop_v1_t *ctx = NULL;
    uint64_t w = 0u;
    ADV_CHECK(slime_desktop_create_headless(SLIME_DESKTOP_FLAG_NO_VSYNC, &ctx) == SLIME_IO_OK, "create failed");
    ADV_CHECK(slime_desktop_open(ctx, "G65", 400, 300, SLIME_DESKTOP_FLAG_NO_VSYNC, &w) == SLIME_IO_OK, "open failed");

    uint64_t fh65 = 0u;
    slime_io_err_t err65 = SLIME_IO_OK;
    for (int i = 0; i < 65; i++) {
        char p[512];
        snprintf(p, sizeof(p), "%s/f%02d.txt", ddir, i);
        (void)write_bytes(p, (const uint8_t *)"secret", 6u);
        uint64_t fh = 0u;
        slime_io_err_t e = slime_desktop_test_grant_path(ctx, w, 0, p, &fh, NULL, 0, NULL);
        if (i < 64) {
            ADV_CHECK(e == SLIME_IO_OK, "grant < 64 failed");
            (void)slime_desktop_file_close(ctx, fh);
        } else {
            err65 = e;
            fh65 = fh;
        }
    }
    if (err65 == SLIME_IO_OK) {
        /* If runtime allowed opening file #65, revoking '*' MUST revoke fh65 too. */
        uint64_t fr = 0u;
        size_t wr = 0u;
        ADV_CHECK(slime_desktop_save_file_dialog(ctx, w, "", "slime:grant-revoke", &fr, NULL, 0, NULL) == SLIME_IO_OK, "revoke open failed");
        ADV_CHECK(slime_desktop_file_write(ctx, fr, (const uint8_t *)"*", 1u, &wr) == SLIME_IO_OK, "revoke write failed");
        ADV_CHECK(slime_desktop_file_close(ctx, fr) == SLIME_IO_OK, "revoke close failed");
        uint8_t buf[16];
        size_t got = 0u;
        slime_io_err_t rerr = slime_desktop_file_read(ctx, fh65, 0u, buf, sizeof(buf), &got);
        ADV_CHECK(rerr == SLIME_IO_ERR_PERMISSION_DENIED,
                  "65th granted file stayed readable (untracked & unrevocable) after revoke-all '*'");
        (void)slime_desktop_file_close(ctx, fh65);
    }
    slime_desktop_close(ctx, w);
    slime_desktop_destroy(ctx);
    unsetenv("SLIME_DESKTOP_STATE_DIR");
    unsetenv("SLIME_DESKTOP_APP_ID");
    rm_tree(sdir);
    rm_tree(ddir);
}

static void adv_nested_state_dir_persistence(void) {
    char base_tmpl[] = "/tmp/slime-x02adv-nest-XXXXXX";
    char dc_tmpl[] = "/tmp/slime-x02adv-ndoc-XXXXXX";
    char *base = mkdtemp(base_tmpl);
    char *ddir = mkdtemp(dc_tmpl);
    if (!base || !ddir) { ADV_CHECK(0, "mkdtemp failed"); return; }
    char nested[512], doc[512];
    snprintf(nested, sizeof(nested), "%s/a/b/state", base);
    snprintf(doc, sizeof(doc), "%s/n.txt", ddir);
    (void)write_bytes(doc, (const uint8_t *)"hello", 5u);
    setenv("SLIME_DESKTOP_STATE_DIR", nested, 1);
    setenv("SLIME_DESKTOP_APP_ID", "x02-adv-nest", 1);

    slime_desktop_v1_t *ctx = NULL;
    uint64_t w = 0u, fh = 0u;
    ADV_CHECK(slime_desktop_create_headless(SLIME_DESKTOP_FLAG_NO_VSYNC, &ctx) == SLIME_IO_OK, "create1");
    ADV_CHECK(slime_desktop_open(ctx, "Nest", 400, 300, SLIME_DESKTOP_FLAG_NO_VSYNC, &w) == SLIME_IO_OK, "open1");
    ADV_CHECK(slime_desktop_test_grant_path(ctx, w, 0, doc, &fh, NULL, 0, NULL) == SLIME_IO_OK, "grant");
    (void)slime_desktop_file_close(ctx, fh);
    slime_desktop_close(ctx, w);
    slime_desktop_destroy(ctx);

    ADV_CHECK(slime_desktop_create_headless(SLIME_DESKTOP_FLAG_NO_VSYNC, &ctx) == SLIME_IO_OK, "create2");
    ADV_CHECK(slime_desktop_open(ctx, "Nest", 400, 300, SLIME_DESKTOP_FLAG_NO_VSYNC, &w) == SLIME_IO_OK, "open2");
    slime_desktop_stats_t st;
    ADV_CHECK(slime_desktop_get_stats(ctx, w, &st) == SLIME_IO_OK, "stats");
    ADV_CHECK(st.active_grants == 1u, "grant failed to persist to nested non-existent SLIME_DESKTOP_STATE_DIR");
    slime_desktop_close(ctx, w);
    slime_desktop_destroy(ctx);
    unsetenv("SLIME_DESKTOP_STATE_DIR");
    unsetenv("SLIME_DESKTOP_APP_ID");
    rm_tree(base);
    rm_tree(ddir);
}

static void adv_grant_path_aliasing_dot_segment(void) {
    char st_tmpl[] = "/tmp/slime-x02adv-als-XXXXXX";
    char dc_tmpl[] = "/tmp/slime-x02adv-ald-XXXXXX";
    char *sdir = mkdtemp(st_tmpl);
    char *ddir = mkdtemp(dc_tmpl);
    if (!sdir || !ddir) { ADV_CHECK(0, "mkdtemp failed"); return; }
    char p1[512], p2[512];
    snprintf(p1, sizeof(p1), "%s/same.txt", ddir);
    snprintf(p2, sizeof(p2), "%s/./same.txt", ddir);
    (void)write_bytes(p1, (const uint8_t *)"data", 4u);
    setenv("SLIME_DESKTOP_STATE_DIR", sdir, 1);

    slime_desktop_v1_t *ctx = NULL;
    uint64_t w = 0u, f1 = 0u, f2 = 0u;
    ADV_CHECK(slime_desktop_create_headless(SLIME_DESKTOP_FLAG_NO_VSYNC, &ctx) == SLIME_IO_OK, "create");
    ADV_CHECK(slime_desktop_open(ctx, "Alias", 400, 300, SLIME_DESKTOP_FLAG_NO_VSYNC, &w) == SLIME_IO_OK, "open");
    ADV_CHECK(slime_desktop_test_grant_path(ctx, w, 0, p1, &f1, NULL, 0, NULL) == SLIME_IO_OK, "g1");
    ADV_CHECK(slime_desktop_test_grant_path(ctx, w, 0, p2, &f2, NULL, 0, NULL) == SLIME_IO_OK, "g2");
    slime_desktop_stats_t st;
    ADV_CHECK(slime_desktop_get_stats(ctx, w, &st) == SLIME_IO_OK, "stats");
    ADV_CHECK(st.active_grants == 1u, "same file via /./ alias created duplicate grant entry");
    (void)slime_desktop_file_close(ctx, f1);
    (void)slime_desktop_file_close(ctx, f2);
    slime_desktop_close(ctx, w);
    slime_desktop_destroy(ctx);
    unsetenv("SLIME_DESKTOP_STATE_DIR");
    rm_tree(sdir);
    rm_tree(ddir);
}

static void adv_grant_load_rejects_embedded_nul_and_dup_id(void) {
    char st_tmpl[] = "/tmp/slime-x02adv-nul-XXXXXX";
    char *sdir = mkdtemp(st_tmpl);
    if (!sdir) { ADV_CHECK(0, "mkdtemp failed"); return; }
    char gpath[512];
    snprintf(gpath, sizeof(gpath), "%s/grants.slmg", sdir);
    uint8_t buf[256];
    size_t off = 0u;
    uint32_t magic = 0x474D4C53u /* "SLMG" */, ver = 1u, count = 2u;
    uint64_t nid = 2u, id = 1u;
    uint32_t mode = 1u;
    const char nm[] = "a\0evil";
    const char pt[] = "/x\0evil";
    uint32_t nl = 6u, pl = 7u;
    adv_put(buf, &off, &magic, 4u);
    adv_put(buf, &off, &ver, 4u);
    adv_put(buf, &off, &nid, 8u);
    adv_put(buf, &off, &count, 4u);
    for (int i = 0; i < 2; i++) {
        adv_put(buf, &off, &id, 8u);
        adv_put(buf, &off, &mode, 4u);
        adv_put(buf, &off, &nl, 4u);
        adv_put(buf, &off, &pl, 4u);
        adv_put(buf, &off, nm, nl);
        adv_put(buf, &off, pt, pl);
    }
    uint32_t csum = adv_fnv1a(buf + 8u, off - 8u);
    adv_put(buf, &off, &csum, 4u);
    ADV_CHECK(write_bytes(gpath, buf, off) == 0, "write grants.slmg");
    setenv("SLIME_DESKTOP_STATE_DIR", sdir, 1);

    slime_desktop_v1_t *ctx = NULL;
    uint64_t w = 0u;
    ADV_CHECK(slime_desktop_create_headless(SLIME_DESKTOP_FLAG_NO_VSYNC, &ctx) == SLIME_IO_OK, "create");
    ADV_CHECK(slime_desktop_open(ctx, "Nul", 400, 300, SLIME_DESKTOP_FLAG_NO_VSYNC, &w) == SLIME_IO_OK, "open");
    slime_desktop_stats_t st;
    ADV_CHECK(slime_desktop_get_stats(ctx, w, &st) == SLIME_IO_OK, "stats");
    ADV_CHECK(st.active_grants == 0u, "grant_load accepted embedded NUL and duplicate grant IDs");
    slime_desktop_close(ctx, w);
    slime_desktop_destroy(ctx);
    unsetenv("SLIME_DESKTOP_STATE_DIR");
    rm_tree(sdir);
}

static void adv_fifo_read_does_not_block(void) {
    char dc_tmpl[] = "/tmp/slime-x02adv-fifo-XXXXXX";
    char *ddir = mkdtemp(dc_tmpl);
    if (!ddir) { ADV_CHECK(0, "mkdtemp failed"); return; }
    char fpath[512];
    snprintf(fpath, sizeof(fpath), "%s/pipe", ddir);
    if (mkfifo(fpath, 0600) != 0) { ADV_CHECK(0, "mkfifo failed"); rm_tree(ddir); return; }

    pid_t pid = fork();
    if (pid == 0) {
        alarm(2);
        slime_desktop_v1_t *ctx = NULL;
        uint64_t w = 0u, fh = 0u;
        if (slime_desktop_create_headless(SLIME_DESKTOP_FLAG_NO_VSYNC, &ctx) != SLIME_IO_OK) _exit(2);
        if (slime_desktop_open(ctx, "Fifo", 400, 300, SLIME_DESKTOP_FLAG_NO_VSYNC, &w) != SLIME_IO_OK) _exit(3);
        if (slime_desktop_test_grant_path(ctx, w, 0, fpath, &fh, NULL, 0, NULL) != SLIME_IO_OK) _exit(4);
        uint8_t buf[16];
        size_t got = 0u;
        slime_io_err_t err = slime_desktop_file_read(ctx, fh, 0u, buf, sizeof(buf), &got);
        (void)slime_desktop_file_close(ctx, fh);
        slime_desktop_close(ctx, w);
        slime_desktop_destroy(ctx);
        _exit(err == SLIME_IO_ERR_INVALID_INPUT ? 0 : 5);
    }
    int status = 0;
    (void)waitpid(pid, &status, 0);
    ADV_CHECK(WIFEXITED(status) && WEXITSTATUS(status) == 0,
              "slime_desktop_file_read blocked/hung on POSIX FIFO (fopen before O_NONBLOCK + fstat)");
    rm_tree(ddir);
}
#endif

int main(void) {
    adv_paced_1ms_stream();
    adv_replay_over_4096_events();
#if defined(SLIME_DESKTOP_TEST_HOOKS)
    adv_max_grants_65th_unrevocable();
    adv_nested_state_dir_persistence();
    adv_grant_path_aliasing_dot_segment();
    adv_grant_load_rejects_embedded_nul_and_dup_id();
    adv_fifo_read_does_not_block();
#endif
    if (g_failures > 0) {
        fprintf(stderr, "X02_ADV_FAILED count=%d\n", g_failures);
        return 1;
    }
    puts("X02_ADV_OK");
    return 0;
}
