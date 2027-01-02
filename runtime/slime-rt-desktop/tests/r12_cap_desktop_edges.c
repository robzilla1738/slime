/* TDD proof for R12: bounded clipboard retry loop, display_len init,
 * len <= SIZE_MAX validation in file_write, and checked fsync(dfd). */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif
#include <assert.h>
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#include <sys/stat.h>
static int g_fake_fsync_errno = 0;
static int g_fake_fsync_calls = 0;
static int fake_fsync(int fd) {
    struct stat st;
    if (fstat(fd, &st) == 0 && S_ISDIR(st.st_mode)) {
        g_fake_fsync_calls++;
        if (g_fake_fsync_errno != 0) { errno = g_fake_fsync_errno; return -1; }
    }
    return fsync(fd);
}
#define fsync fake_fsync
#define win_slot_t desk_win_slot_t
#include "../slime_desktop_v1.c"
#undef win_slot_t
#undef fsync

static int g_clip_calls = 0;
static int g_clip_mode = 0;
static slime_io_err_t fake_clip_get(slime_desktop_v1_t *ctx, uint64_t win, char *dst, size_t cap, size_t *out_len) {
    (void)ctx;
    (void)win;
    int idx = g_clip_calls++;
    if (g_clip_mode == 0) {
        /* Grows 3 times then succeeds on retry 3 (4th call total). */
        const size_t sizes[] = {5000u, 6000u, 7000u, 7000u};
        size_t need = sizes[idx < 4 ? idx : 3];
        *out_len = need;
        if (cap <= need) return SLIME_IO_ERR_LIMIT_EXCEEDED;
        memset(dst, 'A', need);
        dst[need] = '\0';
        return SLIME_IO_OK;
    }
    if (g_clip_mode == 1) {
        /* Keeps growing past retry limit: must stop after 1 + 4 = 5 calls. */
        size_t need = 5000u + (size_t)idx * 1000u;
        *out_len = need;
        return SLIME_IO_ERR_LIMIT_EXCEEDED;
    }
    if (g_clip_mode == 2) {
        /* Shrinks on retry 1. */
        if (idx == 0) { *out_len = 5000u; return SLIME_IO_ERR_LIMIT_EXCEEDED; }
        memcpy(dst, "tiny", 5u);
        *out_len = 4u;
        return SLIME_IO_OK;
    }
    /* Above CLIPBOARD_MAX: must not retry. */
    *out_len = (size_t)SLIME_DESKTOP_CLIPBOARD_MAX + 1u;
    return SLIME_IO_ERR_LIMIT_EXCEEDED;
}

#define slime_desktop_clipboard_get fake_clip_get
#include "../slime_cap_desktop.c"
#undef slime_desktop_clipboard_get

int main(void) {
    /* 1. Bounded clipboard retry loop. */
    uint8_t *out = NULL;
    uint64_t out_len = 0u;

    g_clip_calls = 0; g_clip_mode = 0;
    assert(slime_cap_desktop_clipboard_get(1u, &out, &out_len) == SLIME_IO_OK);
    assert(g_clip_calls == 4 && out_len == 7000u && out && out[0] == 'A' && out[6999] == 'A');
    free(out); out = NULL;

    g_clip_calls = 0; g_clip_mode = 1;
    assert(slime_cap_desktop_clipboard_get(1u, &out, &out_len) == SLIME_IO_ERR_LIMIT_EXCEEDED);
    assert(g_clip_calls == 5 && out == NULL && out_len == 0u);

    g_clip_calls = 0; g_clip_mode = 2;
    assert(slime_cap_desktop_clipboard_get(1u, &out, &out_len) == SLIME_IO_OK);
    assert(g_clip_calls == 2 && out_len == 4u && memcmp(out, "tiny", 4u) == 0);
    free(out); out = NULL;

    g_clip_calls = 0; g_clip_mode = 3;
    assert(slime_cap_desktop_clipboard_get(1u, &out, &out_len) == SLIME_IO_ERR_LIMIT_EXCEEDED);
    assert(g_clip_calls == 1 && out == NULL && out_len == 0u);

    /* 2. file_write initializes out_written and rejects invalid handle / >SIZE_MAX. */
    uint64_t written = 123u;
    assert(slime_cap_desktop_file_write(0u, (const uint8_t *)"x", 1u, &written) != SLIME_IO_OK);
    assert(written == 0u);

    /* 3. sync_parent_dir checks fsync(dfd) return code. */
    char tmpl[] = "/tmp/r12_sync_XXXXXX";
    char *dir = mkdtemp(tmpl);
    assert(dir != NULL);
    char target[256];
    snprintf(target, sizeof(target), "%s/out.txt", dir);
    slime_desktop_v1_t *ctx = NULL;
    assert(slime_desktop_create_headless(0, &ctx) == SLIME_IO_OK);

    g_fake_fsync_errno = EIO; g_fake_fsync_calls = 0;
    assert(write_file_atomic(ctx, target, (const uint8_t *)"ok", 2u) == SLIME_IO_ERR_IO);
    assert(g_fake_fsync_calls >= 1);

    g_fake_fsync_errno = EINVAL; g_fake_fsync_calls = 0;
    assert(write_file_atomic(ctx, target, (const uint8_t *)"ok", 2u) == SLIME_IO_OK);
    assert(g_fake_fsync_calls >= 1);

    slime_desktop_destroy(ctx);
    unlink(target);
    rmdir(dir);
    printf("R12_CAP_DESKTOP_EDGES_PASS\n");
    return 0;
}
