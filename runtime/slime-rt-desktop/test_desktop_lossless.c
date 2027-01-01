/*
 * R12 lossless desktop regression tests:
 * - clipboard capacity, exact UTF-8 boundaries and complete UTF-8 validation
 * - replay save staging (write only commits on a successful close)
 * - real-file grants, atomic sibling replacement, read streaming boundaries,
 *   fault injection and crash points (compiled with -DSLIME_DESKTOP_TEST_HOOKS)
 */
#if defined(__APPLE__) && !defined(_DARWIN_C_SOURCE)
#define _DARWIN_C_SOURCE 1
#endif
#if !defined(_POSIX_C_SOURCE) && !defined(_WIN32)
#define _POSIX_C_SOURCE 200809L
#endif

#include "slime_desktop_v1.h"

#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <sys/wait.h>
#include <unistd.h>
#include <dirent.h>
#include <signal.h>

#if defined(SLIME_DESKTOP_TEST_HOOKS)
#include <sys/resource.h>
#endif

/* Capability bridge ABI declarations (implemented in slime_cap_desktop.c). */
int32_t slime_cap_desktop_open(const uint8_t *title_ptr, uint64_t title_len,
                               uint32_t width, uint32_t height, uint64_t *out_win);
int32_t slime_cap_desktop_close(uint64_t win);
int32_t slime_cap_desktop_clipboard_get(uint64_t win, uint8_t **out_ptr, uint64_t *out_len);
int32_t slime_cap_desktop_clipboard_set(uint64_t win, const uint8_t *ptr, uint64_t len);

#define CLIPBOARD_MAX (64u * 1024u * 1024u)
#define FOUR_MIB (4u * 1024u * 1024u)

static int failures = 0;

static int utf8_ok(const uint8_t *s, size_t n) {
    size_t i = 0;
    while (i < n) {
        uint8_t b0 = s[i];
        if (b0 < 0x80u) { i++; continue; }
        if (b0 >= 0xC2u && b0 <= 0xDFu) {
            if (i + 1u >= n || (s[i + 1u] & 0xC0u) != 0x80u) return 0;
            i += 2u; continue;
        }
        if (b0 >= 0xE0u && b0 <= 0xEFu) {
            if (i + 2u >= n || (s[i + 1u] & 0xC0u) != 0x80u || (s[i + 2u] & 0xC0u) != 0x80u) return 0;
            uint32_t cp = ((uint32_t)(b0 & 0x0Fu) << 12u) | ((uint32_t)(s[i + 1u] & 0x3Fu) << 6u) | (uint32_t)(s[i + 2u] & 0x3Fu);
            if (cp < 0x800u || (cp >= 0xD800u && cp <= 0xDFFFu)) return 0;
            i += 3u; continue;
        }
        if (b0 >= 0xF0u && b0 <= 0xF4u) {
            if (i + 3u >= n || (s[i + 1u] & 0xC0u) != 0x80u || (s[i + 2u] & 0xC0u) != 0x80u || (s[i + 3u] & 0xC0u) != 0x80u) return 0;
            uint32_t cp = ((uint32_t)(b0 & 0x07u) << 18u) | ((uint32_t)(s[i + 1u] & 0x3Fu) << 12u) | ((uint32_t)(s[i + 2u] & 0x3Fu) << 6u) | (uint32_t)(s[i + 3u] & 0x3Fu);
            if (cp < 0x10000u || cp > 0x10FFFFu) return 0;
            i += 4u; continue;
        }
        return 0;
    }
    return 1;
}

#define CHECK(cond, ...) do { \
    if (!(cond)) { \
        failures++; \
        fprintf(stderr, "FAIL %s:%d: ", __FILE__, __LINE__); \
        fprintf(stderr, __VA_ARGS__); \
        fprintf(stderr, "\n"); \
    } \
} while (0)

static int32_t cap_open(uint64_t *win) {
    return slime_cap_desktop_open((const uint8_t *)"lossless", 8u, 320u, 200u, win);
}

/* Fill n bytes with valid UTF-8: ASCII 'a' prefix and the requested valid
 * multibyte suffix exactly at the end. */
static uint8_t *make_text(size_t n, int kind) {
    const char *suffix = "a";
    size_t slen = 1u;
    if (kind == 1) { suffix = "\xC3\xA9"; slen = 2u; }            /* é */
    else if (kind == 2) { suffix = "\xE6\x9D\xB1"; slen = 3u; }   /* 東 */
    else if (kind == 3) { suffix = "\xF0\x9F\x9A\x80"; slen = 4u; } /* 🚀 */
    while (slen > n) {
        suffix = "a";
        slen = 1u;
        if (n == 0u) { slen = 0u; break; }
    }
    uint8_t *b = n ? (uint8_t *)malloc(n) : NULL;
    if (n && !b) { fprintf(stderr, "OOM\n"); exit(2); }
    if (n) {
        memset(b, 'a', n);
        if (slen) memcpy(b + n - slen, suffix, slen);
    }
    return b;
}

static void test_clipboard_cap(void) {
    uint64_t win = 0;
    CHECK(cap_open(&win) == SLIME_IO_OK, "cap open");

    const size_t small_sizes[] = {0, 1, 2, 3, 4, 5, 31, 32, 63, 64};
    for (size_t si = 0; si < sizeof(small_sizes) / sizeof(small_sizes[0]); si++) {
        for (int kind = 0; kind < 4; kind++) {
            size_t n = small_sizes[si];
            uint8_t *in = make_text(n, kind);
            CHECK(slime_cap_desktop_clipboard_set(win, in, n) == SLIME_IO_OK,
                  "set small n=%zu kind=%d", n, kind);
            uint8_t *out = NULL;
            uint64_t got = 0;
            int32_t st = slime_cap_desktop_clipboard_get(win, &out, &got);
            CHECK(st == SLIME_IO_OK && got == n && (n == 0u || memcmp(in, out, n) == 0),
                  "small roundtrip n=%zu kind=%d st=%d got=%llu", n, kind, st, (unsigned long long)got);
            free(out);
            free(in);
        }
    }

    const size_t boundary_sizes[] = {
        4094, 4095, 4096, 4097, 4098,
        65535, 65536, 65537,
        1048575, 1048576, 1048577,
        16777215, 16777216, 16777217,
        CLIPBOARD_MAX - 1, CLIPBOARD_MAX
    };
    for (size_t si = 0; si < sizeof(boundary_sizes) / sizeof(boundary_sizes[0]); si++) {
        for (int kind = 1; kind <= 3; kind++) {
            size_t n = boundary_sizes[si];
            uint8_t *in = make_text(n, kind);
            int32_t st = slime_cap_desktop_clipboard_set(win, in, n);
            CHECK(st == SLIME_IO_OK, "set boundary n=%zu kind=%d st=%d", n, kind, st);
            uint8_t *out = NULL;
            uint64_t got = 0;
            int32_t gst = slime_cap_desktop_clipboard_get(win, &out, &got);
            CHECK(gst == SLIME_IO_OK && got == n && (n == 0u || memcmp(in, out, n) == 0),
                  "boundary roundtrip n=%zu kind=%d st=%d got=%llu", n, kind, gst, (unsigned long long)got);
            free(out);
            free(in);
        }
    }

    /* 64 MiB + 1 is above the documented supported limit and leaves the previous text. */
    {
        const char keep[] = "keep-\xE6\x9D\xB1-\xF0\x9F\x9A\x80";
        const size_t keep_len = sizeof(keep) - 1u;
        CHECK(slime_cap_desktop_clipboard_set(win, (const uint8_t *)keep, keep_len) == SLIME_IO_OK,
              "set keep before max+1");
        size_t n = CLIPBOARD_MAX + 1u;
        uint8_t *in = (uint8_t *)malloc(n);
        CHECK(in != NULL, "alloc max+1");
        if (in) {
            memset(in, 'b', n);
            int32_t st = slime_cap_desktop_clipboard_set(win, in, n);
            CHECK(st == SLIME_IO_ERR_LIMIT_EXCEEDED, "set max+1 st=%d want=%d", st, SLIME_IO_ERR_LIMIT_EXCEEDED);
            free(in);
        }
        uint8_t *out = NULL;
        uint64_t got = 0;
        int32_t gst = slime_cap_desktop_clipboard_get(win, &out, &got);
        CHECK(gst == SLIME_IO_OK && got == keep_len && memcmp(out, keep, keep_len) == 0,
              "clipboard unchanged after max+1 set st=%d got=%llu", gst, (unsigned long long)got);
        free(out);
    }

    /* Invalid UTF-8 must fail and must not replace the previous clipboard. */
    {
        uint8_t *valid = make_text(7, 2);
        CHECK(slime_cap_desktop_clipboard_set(win, valid, 7) == SLIME_IO_OK, "valid pre-check");
        const uint8_t bad[][4] = {
            {0xC0, 0xAF, 0, 0},       /* overlong 2 */
            {0xE0, 0x80, 0xAF, 0},    /* overlong 3 */
            {0xF0, 0x80, 0x80, 0xAF}, /* overlong 4 */
            {0xED, 0xA0, 0x80, 0},    /* surrogate */
            {0xF4, 0x90, 0x80, 0x80}, /* > U+10FFFF */
            {0xE6, 0x9D, 0, 0},       /* truncated 3 */
            {0xF0, 0x9F, 0x9A, 0},    /* truncated 4 */
            {0x80, 0, 0, 0},          /* lone continuation */
            {0xFF, 0, 0, 0},          /* invalid lead */
        };
        const size_t bad_lens[] = {2, 3, 4, 3, 4, 2, 3, 1, 1};
        for (size_t i = 0; i < sizeof(bad_lens) / sizeof(bad_lens[0]); i++) {
            int32_t st = slime_cap_desktop_clipboard_set(win, bad[i], bad_lens[i]);
            CHECK(st == SLIME_IO_ERR_INVALID_INPUT, "bad utf8 %zu st=%d", i, st);
        }
        uint8_t *out = NULL;
        uint64_t got = 0;
        int32_t gst = slime_cap_desktop_clipboard_get(win, &out, &got);
        CHECK(gst == SLIME_IO_OK && got == 7u && memcmp(out, valid, 7) == 0,
              "clipboard unchanged after invalid sets st=%d got=%llu", gst, (unsigned long long)got);
        free(out);
        free(valid);
    }

    CHECK(slime_cap_desktop_close(win) == SLIME_IO_OK, "cap close");
}

static void test_clipboard_desktop_core(void) {
    slime_desktop_v1_t *ctx = NULL;
    uint64_t win = 0;
    CHECK(slime_desktop_create_headless(0, &ctx) == SLIME_IO_OK, "create headless");
    CHECK(slime_desktop_open(ctx, "clip", 320, 200, 0, &win) == SLIME_IO_OK, "open headless");

    uint8_t text[64];
    size_t n = sizeof(text);
    memset(text, 'x', n);
    memcpy(text + n - 3u, "\xE6\x9D\xB1", 3u); /* ends 東 */
    CHECK(slime_desktop_clipboard_set(ctx, win, (const char *)text, n) == SLIME_IO_OK, "set 64");

    char small[16];
    memset(small, 0x5A, sizeof(small));
    size_t need = 0;
    slime_io_err_t st = slime_desktop_clipboard_get(ctx, win, small, sizeof(small), &need);
    CHECK(st == SLIME_IO_ERR_LIMIT_EXCEEDED, "too small status=%d", (int)st);
    CHECK(need == n, "too small required=%zu want=%zu", need, n);
    for (size_t i = 0; i < sizeof(small); i++) {
        CHECK((uint8_t)small[i] == 0x5A, "too small wrote dst[%zu]=%02x", i, (uint8_t)small[i]);
    }

    char exact[65];
    size_t got = 0;
    st = slime_desktop_clipboard_get(ctx, win, exact, n + 1u, &got);
    CHECK(st == SLIME_IO_OK && got == n && memcmp(exact, text, n) == 0 && exact[n] == '\0',
          "exact get st=%d got=%zu", (int)st, got);

    /* Invalid UTF-8 at the desktop layer too. */
    const char bad[] = "\xE6\x9D";
    st = slime_desktop_clipboard_set(ctx, win, bad, sizeof(bad) - 1u);
    CHECK(st == SLIME_IO_ERR_INVALID_INPUT, "desktop invalid set st=%d", (int)st);

    /* True UTF-8 display names survive long names and safe truncation. */
    const char *note_name = "note-\xE6\x9D\xB1\xE4\xBA\xAC-\xF0\x9F\x9A\x80.txt";
    const uint8_t body[] = "body";
    CHECK(slime_desktop_replay_queue_open_file(ctx, note_name, body, sizeof(body) - 1u) == SLIME_IO_OK, "queue unicode name");
    uint64_t fh = 0;
    char cap_name[9];
    size_t cap_len = 0;
    CHECK(slime_desktop_open_file_dialog(ctx, win, "x", NULL, &fh, cap_name, sizeof(cap_name), &cap_len) == SLIME_IO_OK,
          "open unicode replay");
    CHECK(cap_len == strlen(cap_name) && utf8_ok((const uint8_t *)cap_name, cap_len), "unicode name truncation valid");
    const char *full_name = NULL; size_t full_len = 0;
    CHECK(slime_desktop_file_display_name(ctx, fh, &full_name, &full_len) == SLIME_IO_OK &&
          full_len == strlen(note_name) && memcmp(full_name, note_name, full_len) == 0,
          "unicode full display name preserved");
    { extern int32_t slime_cap_desktop_file_display_name(uint64_t, uint8_t **, uint64_t *);
      uint8_t *bn = NULL; uint64_t bl = 0u;
      CHECK(slime_cap_desktop_file_display_name(0u, &bn, &bl) == SLIME_IO_ERR_STALE_HANDLE, "cap stale display name"); }
    CHECK(slime_desktop_file_close(ctx, fh) == SLIME_IO_OK, "close unicode open");

    CHECK(slime_desktop_close(ctx, win) == SLIME_IO_OK, "close win");
    slime_desktop_destroy(ctx);
}

static void test_replay_save_staging(void) {
    slime_desktop_v1_t *ctx = NULL;
    uint64_t win = 0;
    CHECK(slime_desktop_create_headless(0, &ctx) == SLIME_IO_OK, "create headless");
    CHECK(slime_desktop_open(ctx, "replay", 320, 200, 0, &win) == SLIME_IO_OK, "open headless");

    uint64_t fh = 0;
    size_t nlen = 0, wr = 0;
    const uint8_t *saved = NULL;
    size_t saved_len = 0;

    CHECK(slime_desktop_open_file_dialog(ctx, win, "a.txt", NULL, &fh, NULL, 0, NULL) == SLIME_IO_ERR_CANCELLED,
          "cancelled open dialog when no grant is queued");
    CHECK(slime_desktop_save_file_dialog(ctx, win, "a.txt", NULL, &fh, NULL, 0, NULL) == SLIME_IO_ERR_CANCELLED,
          "cancelled save dialog when no grant is queued");

    const uint8_t old_data[] = "old-document";
    CHECK(slime_desktop_replay_queue_save_file(ctx, "doc.txt") == SLIME_IO_OK, "queue save old");
    CHECK(slime_desktop_save_file_dialog(ctx, win, "doc.txt", NULL, &fh, NULL, 0, &nlen) == SLIME_IO_OK, "save dialog old");
    CHECK(slime_desktop_file_write(ctx, fh, old_data, sizeof(old_data) - 1u, &wr) == SLIME_IO_OK && wr == sizeof(old_data) - 1u, "write old");
    CHECK(slime_desktop_file_close(ctx, fh) == SLIME_IO_OK, "close old");
    CHECK(slime_desktop_replay_last_saved(ctx, &saved, &saved_len) == SLIME_IO_OK &&
          saved_len == sizeof(old_data) - 1u && memcmp(saved, old_data, saved_len) == 0, "old committed");

    const uint8_t new_data[] = "new-document-value";
    CHECK(slime_desktop_replay_queue_save_file(ctx, "doc.txt") == SLIME_IO_OK, "queue save new");
    CHECK(slime_desktop_save_file_dialog(ctx, win, "doc.txt", NULL, &fh, NULL, 0, &nlen) == SLIME_IO_OK, "save dialog new");
    CHECK(slime_desktop_file_write(ctx, fh, new_data, sizeof(new_data) - 1u, &wr) == SLIME_IO_OK && wr == sizeof(new_data) - 1u, "write new");
    CHECK(slime_desktop_replay_last_saved(ctx, &saved, &saved_len) == SLIME_IO_OK &&
          saved_len == sizeof(old_data) - 1u && memcmp(saved, old_data, saved_len) == 0,
          "write must not commit before close (len=%zu)", saved_len);
    CHECK(slime_desktop_file_close(ctx, fh) == SLIME_IO_OK, "close new");
    CHECK(slime_desktop_replay_last_saved(ctx, &saved, &saved_len) == SLIME_IO_OK &&
          saved_len == sizeof(new_data) - 1u && memcmp(saved, new_data, saved_len) == 0, "new committed after close");

    /* A staged save abandoned before close leaves the last saved bytes intact. */
    CHECK(slime_desktop_replay_queue_save_file(ctx, "doc.txt") == SLIME_IO_OK, "queue abandoned");
    CHECK(slime_desktop_save_file_dialog(ctx, win, "doc.txt", NULL, &fh, NULL, 0, &nlen) == SLIME_IO_OK, "save dialog abandoned");
    const uint8_t abandoned[] = "abandoned";
    CHECK(slime_desktop_file_write(ctx, fh, abandoned, sizeof(abandoned) - 1u, &wr) == SLIME_IO_OK, "write abandoned");
    CHECK(slime_desktop_replay_last_saved(ctx, &saved, &saved_len) == SLIME_IO_OK &&
          saved_len == sizeof(new_data) - 1u && memcmp(saved, new_data, saved_len) == 0,
          "unclosed staged save leaves old last_saved");
    CHECK(slime_desktop_file_close(ctx, fh) == SLIME_IO_OK, "close abandoned handle");

    CHECK(slime_desktop_close(ctx, win) == SLIME_IO_OK, "close win");
    slime_desktop_destroy(ctx);
}

#if defined(SLIME_DESKTOP_TEST_HOOKS)

static int test_list_dir(const char *dir, char *buf, size_t cap) {
    DIR *d = opendir(dir);
    if (!d) return -1;
    buf[0] = '\0';
    struct dirent *e;
    while ((e = readdir(d))) {
        if (strcmp(e->d_name, ".") == 0 || strcmp(e->d_name, "..") == 0) continue;
        if (buf[0]) strncat(buf, ",", cap - strlen(buf) - 1u);
        strncat(buf, e->d_name, cap - strlen(buf) - 1u);
    }
    closedir(d);
    return 0;
}

static void make_path(char *dst, size_t cap, const char *dir, const char *name) {
    snprintf(dst, cap, "%s/%s", dir, name);
}

static void test_real_files(void) {
    char tmpl[] = "/tmp/slime-r12-XXXXXX";
    char *dir = mkdtemp(tmpl);
    CHECK(dir != NULL, "mkdtemp");
    if (!dir) return;

    char target[512];
    make_path(target, sizeof(target), dir, "diary.txt");

    slime_desktop_v1_t *ctx = NULL;
    uint64_t win = 0;
    CHECK(slime_desktop_create_headless(0, &ctx) == SLIME_IO_OK, "headless");
    CHECK(slime_desktop_open(ctx, "t", 320, 200, 0, &win) == SLIME_IO_OK, "win");

    /* Atomic save: write stages sibling, close flushes and renames. */
    {
        FILE *fp = fopen(target, "wb");
        CHECK(fp != NULL, "create old");
        if (fp) { fputs("OLD-CONTENT", fp); fclose(fp); }
        uint64_t fh = 0;
        char name[256]; size_t nlen = 0, wr = 0;
        CHECK(slime_desktop_test_grant_path(ctx, win, 1, target, &fh, name, sizeof(name), &nlen) == SLIME_IO_OK, "grant save");
        CHECK(nlen == 9u && memcmp(name, "diary.txt", 9u) == 0, "save display name '%s' len=%zu", name, nlen);
        const char *fresh = "NEW-CONTENT-0123456789";
        CHECK(slime_desktop_file_write(ctx, fh, (const uint8_t *)fresh, strlen(fresh), &wr) == SLIME_IO_OK &&
              wr == strlen(fresh), "write fresh");
        char during[512]; test_list_dir(dir, during, sizeof(during));
        CHECK(strstr(during, ".slime-save-") != NULL && strstr(during, "diary.txt") != NULL,
              "staged sibling temp exists during save: %s", during);
        char oldbuf[64] = {0};
        fp = fopen(target, "rb");
        CHECK(fp != NULL, "reopen old during save");
        if (fp) {
            size_t n = fread(oldbuf, 1u, sizeof(oldbuf) - 1u, fp);
            fclose(fp);
            CHECK(n == 11u && memcmp(oldbuf, "OLD-CONTENT", 11u) == 0, "target untouched during write");
        }
        CHECK(slime_desktop_file_close(ctx, fh) == SLIME_IO_OK, "close commit");
        fp = fopen(target, "rb");
        CHECK(fp != NULL, "reopen new");
        if (fp) {
            size_t n = fread(oldbuf, 1u, sizeof(oldbuf) - 1u, fp);
            fclose(fp);
            CHECK(n == strlen(fresh) && memcmp(oldbuf, fresh, n) == 0, "target updated after close");
        }
        char listing[512]; test_list_dir(dir, listing, sizeof(listing));
        CHECK(strstr(listing, "diary.txt") != NULL && strchr(listing, ',') == NULL,
              "no stale temp after commit: %s", listing);
    }

    /* Atomic save of more than 4 MiB through the real-file grant. */
    {
        size_t sz = FOUR_MIB + 1u;
        uint8_t *data = (uint8_t *)malloc(sz);
        CHECK(data != NULL, "alloc big save");
        if (data) {
            for (size_t i = 0; i < sz; i++) data[i] = (uint8_t)('A' + (i % 26u));
            FILE *fp = fopen(target, "wb");
            if (fp) { fputs("BIG-OLD", fp); fclose(fp); }
            uint64_t fh = 0; char name[128]; size_t nlen = 0, wr = 0;
            CHECK(slime_desktop_test_grant_path(ctx, win, 1, target, &fh, name, sizeof(name), &nlen) == SLIME_IO_OK, "grant big save");
            CHECK(slime_desktop_file_write(ctx, fh, data, sz, &wr) == SLIME_IO_OK && wr == sz, "write big save %zu", wr);
            CHECK(slime_desktop_file_close(ctx, fh) == SLIME_IO_OK, "close big save");
            fp = fopen(target, "rb");
            CHECK(fp != NULL, "open big saved");
            if (fp) {
                uint8_t *rb = (uint8_t *)malloc(sz);
                size_t n = rb ? fread(rb, 1u, sz, fp) : 0u;
                fclose(fp);
                if (rb) {
                    CHECK(n == sz && memcmp(rb, data, sz) == 0, "big saved exact got=%zu want=%zu", n, sz);
                    free(rb);
                }
            }
            free(data);
        }
    }

    /* Open read boundaries around 4 MiB through the real-file grant. */
    {
        const size_t sizes[] = { FOUR_MIB - 1u, FOUR_MIB, FOUR_MIB + 1u };
        for (size_t si = 0; si < 3; si++) {
            size_t sz = sizes[si];
            uint8_t *data = (uint8_t *)malloc(sz ? sz : 1u);
            CHECK(data != NULL, "alloc read data");
            if (!data) continue;
            for (size_t i = 0; i < sz; i++) data[i] = (uint8_t)((i * 37u + (i >> 8u)) & 0x7Fu);
            FILE *fp = fopen(target, "wb");
            if (fp) { fwrite(data, 1u, sz, fp); fclose(fp); }
            uint64_t fh = 0;
            char name[256]; size_t nlen = 0;
            CHECK(slime_desktop_test_grant_path(ctx, win, 0, target, &fh, name, sizeof(name), &nlen) == SLIME_IO_OK,
                  "grant read %zu", sz);
            size_t off = 0;
            while (off < sz) {
                size_t want = sz - off < 65536u ? sz - off : 65536u;
                uint8_t buf[65536];
                size_t got = 0;
                CHECK(slime_desktop_file_read(ctx, fh, off, buf, want, &got) == SLIME_IO_OK, "read at %zu", off);
                CHECK(got == want && memcmp(buf, data + off, got) == 0, "read bytes %zu", off);
                off += got;
                if (got == 0) break;
            }
            uint8_t extra[8]; size_t got = 99;
            CHECK(slime_desktop_file_read(ctx, fh, sz, extra, sizeof(extra), &got) == SLIME_IO_OK && got == 0,
                  "EOF at %zu got=%zu", sz, got);
            CHECK(slime_desktop_file_close(ctx, fh) == SLIME_IO_OK, "close read");
            free(data);
        }
    }

    /* Registered display name survives a long UTF-8 basename and truncation stays valid. */
    {
        const char *longname = "note-\xE6\x9D\xB1\xE4\xBA\xAC-\xF0\x9F\x9A\x80-abcdefghijklmnopqrstuvwxyz.txt";
        char path[512];
        make_path(path, sizeof(path), dir, longname);
        FILE *fp = fopen(path, "wb"); if (fp) { fputs("x", fp); fclose(fp); }
        uint64_t fh = 0;
        char small[12]; size_t nlen = 0;
        CHECK(slime_desktop_test_grant_path(ctx, win, 0, path, &fh, small, sizeof(small), &nlen) == SLIME_IO_OK, "long name grant");
        CHECK(strlen(small) <= sizeof(small) - 1u, "name buffer bounded");
        CHECK(nlen == strlen(small), "name length matches written");
        CHECK(utf8_ok((const uint8_t *)small, strlen(small)), "truncated name is complete UTF-8");
        const char *full_name = NULL; size_t full_len = 0;
        CHECK(slime_desktop_file_display_name(ctx, fh, &full_name, &full_len) == SLIME_IO_OK &&
              full_len == strlen(longname) && memcmp(full_name, longname, full_len) == 0,
              "full display name preserved");
        CHECK(slime_desktop_file_close(ctx, fh) == SLIME_IO_OK, "close long name");
        unlink(path);
    }

    /* Short writes still complete exactly. */
    {
        setenv("SLIME_DESKTOP_TEST_WRITE_CHUNK", "1", 1);
        uint64_t fh = 0; char name[128]; size_t nlen = 0, wr = 0;
        CHECK(slime_desktop_test_grant_path(ctx, win, 1, target, &fh, name, sizeof(name), &nlen) == SLIME_IO_OK, "grant chunk");
        const char *chunked = "chunked-write-payload-emoji-\xF0\x9F\x9A\x80-end";
        CHECK(slime_desktop_file_write(ctx, fh, (const uint8_t *)chunked, strlen(chunked), &wr) == SLIME_IO_OK &&
              wr == strlen(chunked), "chunked write");
        CHECK(slime_desktop_file_close(ctx, fh) == SLIME_IO_OK, "chunked close");
        char rb[128] = {0}; FILE *rfp = fopen(target, "rb");
        if (rfp) { size_t n = fread(rb, 1u, sizeof(rb) - 1u, rfp); fclose(rfp); CHECK(n == strlen(chunked) && memcmp(rb, chunked, n) == 0, "chunked exact"); }
        unsetenv("SLIME_DESKTOP_TEST_WRITE_CHUNK");
    }

    /* Injected disk full during write preserves original and reports error. */
    {
        FILE *fp = fopen(target, "wb"); if (fp) { fputs("KEEP-OLD", fp); fclose(fp); }
        setenv("SLIME_DESKTOP_TEST_FAIL_WRITE_AFTER", "8", 1);
        uint64_t fh = 0; char name[128]; size_t nlen = 0, wr = 0;
        CHECK(slime_desktop_test_grant_path(ctx, win, 1, target, &fh, name, sizeof(name), &nlen) == SLIME_IO_OK, "grant diskfull");
        const char *big = "0123456789abcdefghij";
        slime_io_err_t st = slime_desktop_file_write(ctx, fh, (const uint8_t *)big, strlen(big), &wr);
        CHECK(st == SLIME_IO_ERR_NO_SPACE, "short/disk full status=%d", (int)st);
        st = slime_desktop_file_close(ctx, fh);
        CHECK(st == SLIME_IO_ERR_NO_SPACE, "close after failed write status=%d", (int)st);
        char rb[64] = {0}; fp = fopen(target, "rb");
        if (fp) { size_t n = fread(rb, 1u, sizeof(rb) - 1u, fp); fclose(fp); CHECK(n == 8u && memcmp(rb, "KEEP-OLD", 8u) == 0, "old survives disk full"); }
        unsetenv("SLIME_DESKTOP_TEST_FAIL_WRITE_AFTER");
        char listing[512]; test_list_dir(dir, listing, sizeof(listing));
        CHECK(strstr(listing, "slime-save") == NULL, "temp removed after failure: %s", listing);
    }

    /* Real kernel file-size limit causes a short write/EFBIG; old survives. */
    {
        FILE *fp = fopen(target, "wb"); if (fp) { fputs("RLIMIT-OLD", fp); fclose(fp); }
        pid_t pid = fork();
        CHECK(pid >= 0, "fork rlimit");
        if (pid == 0) {
            struct rlimit rl;
            rl.rlim_cur = 32;
            rl.rlim_max = 32;
            (void)setrlimit(RLIMIT_FSIZE, &rl);
            signal(SIGXFSZ, SIG_IGN);
            slime_desktop_v1_t *c = NULL; uint64_t w = 0;
            if (slime_desktop_create_headless(0, &c) != SLIME_IO_OK) _exit(3);
            if (slime_desktop_open(c, "r", 320, 200, 0, &w) != SLIME_IO_OK) _exit(4);
            uint64_t fh = 0; char nm[128]; size_t nl = 0, ww = 0;
            if (slime_desktop_test_grant_path(c, w, 1, target, &fh, nm, sizeof(nm), &nl) != SLIME_IO_OK) _exit(5);
            char big[256]; memset(big, 'Z', sizeof(big));
            slime_io_err_t st = slime_desktop_file_write(c, fh, (const uint8_t *)big, sizeof(big), &ww);
            slime_io_err_t cst = slime_desktop_file_close(c, fh);
            _exit((st != SLIME_IO_OK && cst != SLIME_IO_OK) ? 0 : 6);
        }
        int status = 0;
        waitpid(pid, &status, 0);
        CHECK(WIFEXITED(status) && WEXITSTATUS(status) == 0, "RLIMIT write should fail cleanly status=%d", status);
        char rb[64] = {0}; fp = fopen(target, "rb");
        if (fp) { size_t n = fread(rb, 1u, sizeof(rb) - 1u, fp); fclose(fp); CHECK(n == 10u && memcmp(rb, "RLIMIT-OLD", 10u) == 0, "old survives RLIMIT"); }
    }

    /* Injected fsync/rename failure preserves original and removes temp. */
    for (int stage = 0; stage < 2; stage++) {
        FILE *fp = fopen(target, "wb"); if (fp) { fputs("STAGE-OLD", fp); fclose(fp); }
        if (stage == 0) setenv("SLIME_DESKTOP_TEST_FAIL_FSYNC", "1", 1);
        else setenv("SLIME_DESKTOP_TEST_FAIL_RENAME", "1", 1);
        uint64_t fh = 0; char name[128]; size_t nlen = 0, wr = 0;
        CHECK(slime_desktop_test_grant_path(ctx, win, 1, target, &fh, name, sizeof(name), &nlen) == SLIME_IO_OK, "grant fail stage");
        CHECK(slime_desktop_file_write(ctx, fh, (const uint8_t *)"STAGE-NEW", 9u, &wr) == SLIME_IO_OK, "stage write");
        slime_io_err_t st = slime_desktop_file_close(ctx, fh);
        CHECK(st != SLIME_IO_OK, "stage %d close should fail st=%d", stage, (int)st);
        char rb[64] = {0}; fp = fopen(target, "rb");
        if (fp) { size_t n = fread(rb, 1u, sizeof(rb) - 1u, fp); fclose(fp); CHECK(n == 9u && memcmp(rb, "STAGE-OLD", 9u) == 0, "old survives stage %d", stage); }
        unsetenv("SLIME_DESKTOP_TEST_FAIL_FSYNC");
        unsetenv("SLIME_DESKTOP_TEST_FAIL_RENAME");
        char listing[512]; test_list_dir(dir, listing, sizeof(listing));
        CHECK(strstr(listing, "slime-save") == NULL, "temp removed stage %d: %s", stage, listing);
    }

    /* Abandoning a staged save (destroy without close) cancels, old preserved. */
    {
        FILE *fp = fopen(target, "wb"); if (fp) { fputs("ABANDON-OLD", fp); fclose(fp); }
        slime_desktop_v1_t *c2 = NULL; uint64_t w2 = 0;
        CHECK(slime_desktop_create_headless(0, &c2) == SLIME_IO_OK, "c2");
        CHECK(slime_desktop_open(c2, "t", 320, 200, 0, &w2) == SLIME_IO_OK, "w2");
        uint64_t fh = 0; char name[128]; size_t nlen = 0, wr = 0;
        CHECK(slime_desktop_test_grant_path(c2, w2, 1, target, &fh, name, sizeof(name), &nlen) == SLIME_IO_OK, "grant abandon");
        CHECK(slime_desktop_file_write(c2, fh, (const uint8_t *)"ABANDON-NEW", 11u, &wr) == SLIME_IO_OK, "write abandon");
        slime_desktop_destroy(c2);
        char rb[64] = {0}; fp = fopen(target, "rb");
        if (fp) { size_t n = fread(rb, 1u, sizeof(rb) - 1u, fp); fclose(fp); CHECK(n == 11u && memcmp(rb, "ABANDON-OLD", 11u) == 0, "old survives abandoned save"); }
        char listing[512]; test_list_dir(dir, listing, sizeof(listing));
        CHECK(strstr(listing, "slime-save") == NULL, "temp removed after abandon: %s", listing);
    }

    /* Sequential writes on one save handle stage and append as one unit. */
    {
        FILE *fp = fopen(target, "wb"); if (fp) { fputs("MULTI-OLD", fp); fclose(fp); }
        uint64_t fh = 0; char name[128]; size_t nlen = 0, wr = 0;
        CHECK(slime_desktop_test_grant_path(ctx, win, 1, target, &fh, name, sizeof(name), &nlen) == SLIME_IO_OK, "grant multiwrite");
        CHECK(slime_desktop_file_write(ctx, fh, (const uint8_t *)"part-", 5u, &wr) == SLIME_IO_OK && wr == 5u, "multiwrite first");
        CHECK(slime_desktop_file_write(ctx, fh, (const uint8_t *)"\xE6\x9D\xB1\xF0\x9F\x9A\x80", 7u, &wr) == SLIME_IO_OK && wr == 7u, "multiwrite second");
        char rb[64] = {0}; fp = fopen(target, "rb");
        if (fp) { size_t n = fread(rb, 1u, sizeof(rb) - 1u, fp); fclose(fp); CHECK(n == 9u && memcmp(rb, "MULTI-OLD", 9u) == 0, "target old during multiwrite"); }
        CHECK(slime_desktop_file_close(ctx, fh) == SLIME_IO_OK, "multiwrite close");
        memset(rb, 0, sizeof(rb)); fp = fopen(target, "rb");
        if (fp) { size_t n = fread(rb, 1u, sizeof(rb) - 1u, fp); fclose(fp); CHECK(n == 12u && memcmp(rb, "part-\xE6\x9D\xB1\xF0\x9F\x9A\x80", 12u) == 0, "multiwrite exact"); }
    }

    /* A failure on the second write discards the whole staged file. */
    {
        FILE *fp = fopen(target, "wb"); if (fp) { fputs("KEEP-MULTI", fp); fclose(fp); }
        uint64_t fh = 0; char name[128]; size_t nlen = 0, wr = 0;
        CHECK(slime_desktop_test_grant_path(ctx, win, 1, target, &fh, name, sizeof(name), &nlen) == SLIME_IO_OK, "grant multibfail");
        CHECK(slime_desktop_file_write(ctx, fh, (const uint8_t *)"first-", 6u, &wr) == SLIME_IO_OK && wr == 6u, "multibfail first");
        setenv("SLIME_DESKTOP_TEST_FAIL_WRITE_AFTER", "2", 1);
        slime_io_err_t st = slime_desktop_file_write(ctx, fh, (const uint8_t *)"second", 6u, &wr);
        unsetenv("SLIME_DESKTOP_TEST_FAIL_WRITE_AFTER");
        CHECK(st == SLIME_IO_ERR_NO_SPACE && wr == 2u, "multibfail second st=%d wr=%zu", (int)st, wr);
        CHECK(slime_desktop_file_close(ctx, fh) == SLIME_IO_ERR_NO_SPACE, "multibfail close");
        char rb[64] = {0}; fp = fopen(target, "rb");
        if (fp) { size_t n = fread(rb, 1u, sizeof(rb) - 1u, fp); fclose(fp); CHECK(n == 10u && memcmp(rb, "KEEP-MULTI", 10u) == 0, "old survives multiwrite failure"); }
        char listing[512]; test_list_dir(dir, listing, sizeof(listing));
        CHECK(strstr(listing, "slime-save") == NULL, "temp removed after multiwrite failure: %s", listing);
    }

    CHECK(slime_desktop_close(ctx, win) == SLIME_IO_OK, "close win");
    slime_desktop_destroy(ctx);
    unlink(target);
    rmdir(dir);
}

static void test_crash_points(void) {
    char tmpl[] = "/tmp/slime-r12-crash-XXXXXX";
    char *dir = mkdtemp(tmpl);
    CHECK(dir != NULL, "mkdtemp crash");
    if (!dir) return;
    char target[512];
    make_path(target, sizeof(target), dir, "crash.txt");

    const char *old_content = "CRASH-OLD-CONTENT";
    const char *new_content = "CRASH-NEW-CONTENT-abcdefghijklmnopqrstuvwxyz";

    /* Count required write chunks: 43 bytes / 4 = 11 writes. */
    int total_chunks = (int)((strlen(new_content) + 3u) / 4u);
    for (int crash_at = 1; crash_at <= total_chunks + 2; crash_at++) {
        FILE *fp = fopen(target, "wb");
        if (fp) { fputs(old_content, fp); fclose(fp); }
        pid_t pid = fork();
        CHECK(pid >= 0, "fork");
        if (pid == 0) {
            setenv("SLIME_DESKTOP_TEST_WRITE_CHUNK", "4", 1);
            char val[32]; snprintf(val, sizeof(val), "write:%d", crash_at);
            setenv("SLIME_DESKTOP_TEST_CRASH_AT", val, 1);
            slime_desktop_v1_t *ctx = NULL; uint64_t win = 0;
            if (slime_desktop_create_headless(0, &ctx) != SLIME_IO_OK) _exit(3);
            if (slime_desktop_open(ctx, "c", 320, 200, 0, &win) != SLIME_IO_OK) _exit(4);
            uint64_t fh = 0; char name[128]; size_t nlen = 0, wr = 0;
            if (slime_desktop_test_grant_path(ctx, win, 1, target, &fh, name, sizeof(name), &nlen) != SLIME_IO_OK) _exit(5);
            (void)slime_desktop_file_write(ctx, fh, (const uint8_t *)new_content, strlen(new_content), &wr);
            (void)slime_desktop_file_close(ctx, fh);
            _exit(0);
        }
        int status = 0;
        waitpid(pid, &status, 0);
        char rb[128] = {0}; size_t got = 0;
        fp = fopen(target, "rb");
        if (fp) { got = fread(rb, 1u, sizeof(rb) - 1u, fp); fclose(fp); }
        int is_old = got == strlen(old_content) && memcmp(rb, old_content, got) == 0;
        int is_new = got == strlen(new_content) && memcmp(rb, new_content, got) == 0;
        CHECK(is_old || is_new, "crash_at=%d produced partial target (%zu bytes): %.*s", crash_at, got, (int)got, rb);
        /* Clean orphan temp from a killed writer; target must remain whole. */
        DIR *d = opendir(dir);
        if (d) {
            struct dirent *e;
            while ((e = readdir(d))) {
                if (strncmp(e->d_name, ".slime-save-", 12) == 0) {
                    char p[512]; make_path(p, sizeof(p), dir, e->d_name); unlink(p);
                }
            }
            closedir(d);
        }
    }
    /* Crash at fsync/before rename/after rename keeps whole old or whole new. */
    const char *stages[] = { "fsync", "before_rename", "after_rename" };
    for (int si = 0; si < 3; si++) {
        FILE *fp = fopen(target, "wb");
        if (fp) { fputs(old_content, fp); fclose(fp); }
        pid_t pid = fork();
        CHECK(pid >= 0, "fork stage");
        if (pid == 0) {
            setenv("SLIME_DESKTOP_TEST_CRASH_AT", stages[si], 1);
            slime_desktop_v1_t *ctx = NULL; uint64_t win = 0;
            if (slime_desktop_create_headless(0, &ctx) != SLIME_IO_OK) _exit(3);
            if (slime_desktop_open(ctx, "c", 320, 200, 0, &win) != SLIME_IO_OK) _exit(4);
            uint64_t fh = 0; char name[128]; size_t nlen = 0, wr = 0;
            if (slime_desktop_test_grant_path(ctx, win, 1, target, &fh, name, sizeof(name), &nlen) != SLIME_IO_OK) _exit(5);
            (void)slime_desktop_file_write(ctx, fh, (const uint8_t *)new_content, strlen(new_content), &wr);
            (void)slime_desktop_file_close(ctx, fh);
            _exit(0);
        }
        int status = 0;
        waitpid(pid, &status, 0);
        char rb[128] = {0}; size_t got = 0;
        fp = fopen(target, "rb");
        if (fp) { got = fread(rb, 1u, sizeof(rb) - 1u, fp); fclose(fp); }
        int is_old = got == strlen(old_content) && memcmp(rb, old_content, got) == 0;
        int is_new = got == strlen(new_content) && memcmp(rb, new_content, got) == 0;
        CHECK(is_old || is_new, "stage %s left partial target (%zu bytes)", stages[si], got);
        DIR *d = opendir(dir);
        if (d) {
            struct dirent *e;
            while ((e = readdir(d))) {
                if (strncmp(e->d_name, ".slime-save-", 12) == 0) {
                    char p[512]; make_path(p, sizeof(p), dir, e->d_name); unlink(p);
                }
            }
            closedir(d);
        }
    }
    /* Verify orphan cleanup removes only dead-PID regular .slime-save-*.tmp files. */
    {
        FILE *fp = fopen(target, "wb");
        if (fp) { fputs(old_content, fp); fclose(fp); }
        pid_t dead_pid = fork();
        CHECK(dead_pid >= 0, "fork dead orphan writer");
        if (dead_pid == 0) {
            setenv("SLIME_DESKTOP_TEST_WRITE_CHUNK", "4", 1);
            setenv("SLIME_DESKTOP_TEST_CRASH_AT", "write:1", 1);
            slime_desktop_v1_t *ctx = NULL; uint64_t win = 0;
            if (slime_desktop_create_headless(0, &ctx) != SLIME_IO_OK) _exit(3);
            if (slime_desktop_open(ctx, "c", 320, 200, 0, &win) != SLIME_IO_OK) _exit(4);
            uint64_t fh = 0; char name[128]; size_t nlen = 0, wr = 0;
            if (slime_desktop_test_grant_path(ctx, win, 1, target, &fh, name, sizeof(name), &nlen) != SLIME_IO_OK) _exit(5);
            (void)slime_desktop_file_write(ctx, fh, (const uint8_t *)new_content, strlen(new_content), &wr);
            _exit(0);
        }
        int status = 0;
        waitpid(dead_pid, &status, 0);

        char dead_name[96], live_name[96], self_name[96], sym_name[96], bad_name[96], bak_name[96];
        char dead_path[512], live_path[512], self_path[512], sym_path[512], bad_path[512], bak_path[512], victim_path[512];
        pid_t live_pid = fork();
        CHECK(live_pid >= 0, "fork live peer");
        if (live_pid == 0) { pause(); _exit(0); }
        snprintf(dead_name, sizeof(dead_name), ".slime-save-%ld-0-0.tmp", (long)dead_pid);
        snprintf(live_name, sizeof(live_name), ".slime-save-%ld-0-0.tmp", (long)live_pid);
        snprintf(self_name, sizeof(self_name), ".slime-save-%ld-999-0.tmp", (long)getpid());
        snprintf(sym_name, sizeof(sym_name), ".slime-save-%ld-1-0.tmp", (long)dead_pid);
        snprintf(bad_name, sizeof(bad_name), ".slime-save-notapid-0-0.tmp");
        snprintf(bak_name, sizeof(bak_name), ".slime-save-%ld-2-0.tmp.bak", (long)dead_pid);
        make_path(dead_path, sizeof(dead_path), dir, dead_name);
        make_path(live_path, sizeof(live_path), dir, live_name);
        make_path(self_path, sizeof(self_path), dir, self_name);
        make_path(sym_path, sizeof(sym_path), dir, sym_name);
        make_path(bad_path, sizeof(bad_path), dir, bad_name);
        make_path(bak_path, sizeof(bak_path), dir, bak_name);
        make_path(victim_path, sizeof(victim_path), dir, "victim.txt");
        CHECK(access(dead_path, F_OK) == 0, "killed child should leave orphan %s", dead_name);
        for (int i = 0; i < 4; i++) {
            const char *paths[] = { live_path, self_path, bad_path, bak_path };
            FILE *sf = fopen(paths[i], "wb");
            if (sf) { fputs("keep", sf); fclose(sf); }
        }
        FILE *vf = fopen(victim_path, "wb");
        if (vf) { fputs("safe", vf); fclose(vf); }
        CHECK(symlink(victim_path, sym_path) == 0, "create orphan symlink");

        slime_desktop_v1_t *ctx = NULL; uint64_t win = 0, fh = 0;
        char name[128]; size_t nlen = 0, wr = 0;
        CHECK(slime_desktop_create_headless(0, &ctx) == SLIME_IO_OK, "cleanup ctx");
        CHECK(slime_desktop_open(ctx, "c", 320, 200, 0, &win) == SLIME_IO_OK, "cleanup win");
        CHECK(slime_desktop_test_grant_path(ctx, win, 1, target, &fh, name, sizeof(name), &nlen) == SLIME_IO_OK, "cleanup grant");
        CHECK(slime_desktop_file_write(ctx, fh, (const uint8_t *)new_content, strlen(new_content), &wr) == SLIME_IO_OK, "cleanup write");
        CHECK(slime_desktop_file_close(ctx, fh) == SLIME_IO_OK, "cleanup close");
        (void)slime_desktop_close(ctx, win);
        slime_desktop_destroy(ctx);

        CHECK(access(dead_path, F_OK) != 0, "dead-PID orphan should be cleaned");
        CHECK(access(live_path, F_OK) == 0, "live-PID temp must survive");
        CHECK(access(self_path, F_OK) == 0, "self-PID temp must survive");
        CHECK(access(sym_path, F_OK) == 0 && access(victim_path, F_OK) == 0, "symlink and target must survive");
        CHECK(access(bad_path, F_OK) == 0, "malformed temp name must survive");
        CHECK(access(bak_path, F_OK) == 0, "non-.tmp suffix must survive");

        kill(live_pid, SIGKILL);
        waitpid(live_pid, &status, 0);
        unlink(live_path); unlink(self_path); unlink(sym_path);
        unlink(victim_path); unlink(bad_path); unlink(bak_path);
    }
    unlink(target);
    rmdir(dir);
}

#endif

int main(void) {
    setenv("SLIME_DESKTOP_HEADLESS", "1", 1);
    setenv("SLIME_REPLAY", "1", 1);
    test_clipboard_cap();
    test_clipboard_desktop_core();
    test_replay_save_staging();
#if defined(SLIME_DESKTOP_TEST_HOOKS)
    test_real_files();
    test_crash_points();
#endif
    if (failures) {
        printf("LOSSLESS_FAIL failures=%d\n", failures);
        return 1;
    }
    printf("LOSSLESS_OK\n");
    return 0;
}
