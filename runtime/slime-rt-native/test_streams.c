/*
 * Unit & adversarial tests for `runtime/slime-rt-native/slime_streams.c`:
 *   - 1-byte chunk reads splitting CRLF and multi-byte UTF-8 ("café" + emoji)
 *   - Exact 1-based line numbers & 0-based byte offsets
 *   - Oversized record rejection (SLIME_STREAM_ERR_TOO_LONG) without over-allocating
 *   - Real broken pipe (pipe() + close read end -> SLIME_STREAM_ERR_BROKEN_PIPE, no SIGPIPE crash)
 *   - Atomic temp-file commit vs cancel (proving zero leftover temp files on cancel!)
 *   - Peak RSS reporting (> 0)
 */

#define _POSIX_C_SOURCE 200809L

#include "slime_streams.h"

#include <assert.h>
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

static int file_exists(const char *path) {
    struct stat st;
    return stat(path, &st) == 0;
}

static void check_directory(const char *dir, const char *path) {
    SlimeDirectory cursor;
    SlimeBytes name;
    const char *base = strrchr(path, '/') + 1;
    assert(slime_directory_open(&cursor, dir) == SLIME_STREAM_OK);
    int rc, found = 0;
    while ((rc = slime_directory_next(&cursor, &name)) == SLIME_STREAM_OK) {
        assert(name.len != 1 || name.data[0] != '.');
        assert(name.len != 2 || memcmp(name.data, "..", 2));
        if (name.len == strlen(base) && !memcmp(name.data, base, name.len)) found++;
    }
    assert(rc == SLIME_STREAM_EOF && found == 1);
    assert(slime_directory_close(&cursor) == SLIME_STREAM_OK);
    assert(slime_directory_next(&cursor, &name) == SLIME_STREAM_ERR_INVALID);
}

static void check_process(void) {
    char raw[] = "a\xff";
    char *args[] = {raw};
    SlimeBytes arg;
    assert(slime_process_argument(1, args, 0, &arg) == SLIME_STREAM_OK);
    assert(arg.len == 2 && !memcmp(arg.data, raw, arg.len));
    assert(slime_process_argument(1, args, 1, &arg) == SLIME_STREAM_EOF);
    const char *key = "SLIME_TEST_PROCESS_BYTES";
    assert(setenv(key, raw, 1) == 0);
    uint8_t buf[2] = {42, 42};
    size_t len;
    assert(slime_environment_read(key, buf, 1, &len) == SLIME_STREAM_ERR_TOO_LONG);
    assert(len == 2 && buf[0] == 42 && buf[1] == 42);
    assert(slime_environment_read(key, buf, sizeof(buf), &len) == SLIME_STREAM_OK);
    assert(len == 2 && !memcmp(buf, raw, len));
    assert(setenv(key, "", 1) == 0);
    assert(slime_environment_read(key, NULL, 0, &len) == SLIME_STREAM_OK && len == 0);
    assert(unsetenv(key) == 0);
    assert(slime_environment_read(key, buf, sizeof(buf), &len) == SLIME_STREAM_ERR_NOENT);
    uint64_t first, last;
    assert(slime_monotonic_ns(&first) == SLIME_STREAM_OK);
    assert(slime_monotonic_ns(&last) == SLIME_STREAM_OK && last >= first);
}

static void check_failed_sync(const char *path) {
    SlimeStream out;
    int pfds[2];
    assert(pipe(pfds) == 0);
    assert(slime_stream_open_fd(&out, pfds[1], 1) == SLIME_STREAM_OK);
    assert(slime_stream_commit_and_close(&out, 1) != SLIME_STREAM_OK);
    assert(slime_stream_last_errno(&out) != 0);
    assert(close(pfds[0]) == 0);

    assert(slime_stream_open_temp_write(&out, path) == SLIME_STREAM_OK);
    char temp[SLIME_STREAM_PATH_MAX];
    memcpy(temp, out.temp_path, sizeof(temp));
    assert(close(out.fd) == 0);
    assert(slime_stream_commit_and_close(&out, 1) == SLIME_STREAM_ERR_COMBINED);
    assert(slime_stream_last_errno(&out) == EBADF);
    assert(slime_stream_cleanup_errno(&out) == EBADF);
    assert(!file_exists(temp) && !file_exists(path));
}

/* Preserve the real partial file but force the next write through a
 * pipe with no reader, so write fails while close can still succeed. */
static void fail_after_prefix(SlimeStream *out, const char *path) {
    size_t written;
    int fds[2];
    assert(slime_stream_open_temp_write(out, path) == SLIME_STREAM_OK);
    assert(slime_stream_write_all(out, (const uint8_t *)"prefix", 6, &written) == SLIME_STREAM_OK);
    assert(written == 6);
    assert(pipe(fds) == 0);
    assert(close(fds[0]) == 0);
    assert(dup2(fds[1], out->fd) == out->fd);
    assert(close(fds[1]) == 0);
    assert(slime_stream_write_all(out, (const uint8_t *)"x", 1, &written) == SLIME_STREAM_ERR_BROKEN_PIPE);
    assert(written == 0 && slime_stream_last_errno(out) == EPIPE);
}

static void check_failure_order(const char *path) {
    SlimeStream out;
    assert(slime_stream_open_fd(&out, -1, 1) == SLIME_STREAM_ERR_INVALID);
    assert(slime_stream_cancel_and_close(&out) == SLIME_STREAM_OK);
    assert(slime_stream_open_temp_write(&out, "") == SLIME_STREAM_ERR_INVALID);
    assert(slime_stream_close(&out) == SLIME_STREAM_OK);

    char temp[SLIME_STREAM_PATH_MAX];
    assert(slime_stream_open_temp_write(&out, path) == SLIME_STREAM_OK);
    memcpy(temp, out.temp_path, sizeof(temp));
    assert(slime_stream_write_all(&out, NULL, 1, NULL) == SLIME_STREAM_ERR_INVALID);
    assert(slime_stream_commit_and_close(&out, 0) == SLIME_STREAM_ERR_IO);
    assert(slime_stream_last_errno(&out) == EINVAL && !file_exists(temp) && !file_exists(path));

    fail_after_prefix(&out, path);
    memcpy(temp, out.temp_path, sizeof(temp));
    assert(slime_stream_commit_and_close(&out, 0) == SLIME_STREAM_ERR_BROKEN_PIPE);
    assert(slime_stream_cleanup_errno(&out) == 0 && !file_exists(temp) && !file_exists(path));

    for (int commit = 0; commit <= 1; ++commit) {
        fail_after_prefix(&out, path);
        memcpy(temp, out.temp_path, sizeof(temp));
        assert(close(out.fd) == 0);
        int status = commit ? slime_stream_commit_and_close(&out, 1) : slime_stream_cancel_and_close(&out);
        assert(status == SLIME_STREAM_ERR_COMBINED);
        assert(slime_stream_last_errno(&out) == EPIPE && slime_stream_cleanup_errno(&out) == EBADF);
        assert(!file_exists(temp) && !file_exists(path));
        assert(slime_stream_close(&out) == SLIME_STREAM_OK);
        assert(slime_stream_commit_and_close(&out, 0) == SLIME_STREAM_ERR_INVALID);
        assert(slime_stream_last_errno(&out) == EPIPE && slime_stream_cleanup_errno(&out) == EBADF);
    }

    fail_after_prefix(&out, path);
    memcpy(temp, out.temp_path, sizeof(temp));
    assert(close(out.fd) == 0);
    /* A regular file cannot be the parent of another path. */
    assert(strlen(temp) + sizeof("/child") <= sizeof(out.temp_path));
    strcat(out.temp_path, "/child");
    assert(slime_stream_cancel_and_close(&out) == SLIME_STREAM_ERR_COMBINED);
    assert(slime_stream_last_errno(&out) == EPIPE);
    assert(slime_stream_cleanup_errno(&out) == EBADF);
    assert(slime_stream_unlink_errno(&out) == ENOTDIR);
    assert(out.temp_path[0] && !file_exists(path));
    assert(unlink(temp) == 0);
}

int main(int argc, char **argv) {
    const char *dir = argc > 1 ? argv[1] : "/tmp";
    assert(slime_stream_ignore_sigpipe() == SLIME_STREAM_OK);

    /* 1. Atomic temp-file commit + 1-byte chunked CRLF & multi-byte UTF-8 line reading. */
    char path_in[1024];
    int n = snprintf(path_in, sizeof(path_in), "%s/slime_streams_in_%ld.txt", dir, (long)getpid());
    assert(n > 0 && (size_t)n < sizeof(path_in));

    /* "70,500\r\n" (8 B) + "caf\xC3\xA9,\xF0\x9F\x9A\x80\n" (11 B) + "73,-50" (6 B, no trailing LF) */
    const char payload[] = "70,500\r\ncaf\xC3\xA9,\xF0\x9F\x9A\x80\n73,-50";
    SlimeStream out;
    assert(slime_stream_open_temp_write(&out, path_in) == SLIME_STREAM_OK);
    char saved_temp[SLIME_STREAM_PATH_MAX];
    memcpy(saved_temp, out.temp_path, sizeof(saved_temp));
    assert(file_exists(saved_temp));
    size_t written = 0;
    assert(slime_stream_write_all(&out, (const uint8_t *)payload, sizeof(payload) - 1u, &written) == SLIME_STREAM_OK);
    assert(written == sizeof(payload) - 1u);
    assert(slime_stream_commit_and_close(&out, 1) == SLIME_STREAM_OK);
    assert(!file_exists(saved_temp));
    assert(file_exists(path_in));

    /* Read with a 1-byte chunk buffer to split EVERY multi-byte UTF-8 char and CRLF pair! */
    SlimeStream in;
    assert(slime_stream_open_read(&in, path_in) == SLIME_STREAM_OK);
    uint8_t cbuf[1];
    uint8_t lbuf[64];
    SlimeLineReader lr;
    assert(slime_line_reader_init(&lr, &in, cbuf, sizeof(cbuf), lbuf, sizeof(lbuf)) == SLIME_STREAM_OK);

    SlimeLineView v;
    assert(slime_line_reader_next(&lr, &v) == SLIME_STREAM_OK);
    assert(v.line_num == 1 && v.byte_start == 0 && v.byte_end == 6 && v.len == 6);
    assert(memcmp(v.data, "70,500", 6) == 0);

    assert(slime_line_reader_next(&lr, &v) == SLIME_STREAM_OK);
    assert(v.line_num == 2 && v.byte_start == 8 && v.byte_end == 18 && v.len == 10);
    assert(memcmp(v.data, "caf\xC3\xA9,\xF0\x9F\x9A\x80", 10) == 0);

    assert(slime_line_reader_next(&lr, &v) == SLIME_STREAM_OK);
    assert(v.line_num == 3 && v.byte_start == 19 && v.byte_end == 25 && v.len == 6);
    assert(memcmp(v.data, "73,-50", 6) == 0);

    assert(slime_line_reader_next(&lr, &v) == SLIME_STREAM_EOF);
    assert(slime_stream_close(&in) == SLIME_STREAM_OK);

    /* 2. Oversized record rejection (line_cap = 8 rejects 10-byte UTF-8 line 2, keeps scanning line 3!). */
    assert(slime_stream_open_read(&in, path_in) == SLIME_STREAM_OK);
    uint8_t cbuf4[4];
    uint8_t small_lbuf[8];
    assert(slime_line_reader_init(&lr, &in, cbuf4, sizeof(cbuf4), small_lbuf, sizeof(small_lbuf)) == SLIME_STREAM_OK);
    assert(slime_line_reader_next(&lr, &v) == SLIME_STREAM_OK);
    assert(v.line_num == 1 && v.len == 6);
    assert(slime_line_reader_next(&lr, &v) == SLIME_STREAM_ERR_TOO_LONG);
    assert(v.line_num == 2 && v.byte_start == 8 && v.byte_end == 18);
    assert(slime_line_reader_next(&lr, &v) == SLIME_STREAM_OK);
    assert(v.line_num == 3 && v.len == 6 && memcmp(v.data, "73,-50", 6) == 0);
    assert(slime_stream_close(&in) == SLIME_STREAM_OK);
    check_directory(dir, path_in);
    check_process();
    unlink(path_in);
    SlimeDirectory missing_dir;
    assert(slime_directory_open(&missing_dir, path_in) == SLIME_STREAM_ERR_NOENT);
    check_failed_sync(path_in);
    check_failure_order(path_in);

    /* 3. Cancel temp-file leaves ZERO temp file and ZERO target file! */
    char path_cancel[1024];
    n = snprintf(path_cancel, sizeof(path_cancel), "%s/slime_streams_cancel_%ld.txt", dir, (long)getpid());
    assert(n > 0 && (size_t)n < sizeof(path_cancel));
    assert(slime_stream_open_temp_write(&out, path_cancel) == SLIME_STREAM_OK);
    memcpy(saved_temp, out.temp_path, sizeof(saved_temp));
    assert(file_exists(saved_temp));
    assert(slime_stream_write_all(&out, (const uint8_t *)"partial", 7, &written) == SLIME_STREAM_OK);
    assert(slime_stream_cancel_and_close(&out) == SLIME_STREAM_OK);
    assert(!file_exists(saved_temp));
    assert(!file_exists(path_cancel));

    /* 4. Real broken pipe (EPIPE without SIGPIPE death). */
    int pfds[2];
    assert(pipe(pfds) == 0);
    assert(close(pfds[0]) == 0);
    SlimeStream pwr;
    assert(slime_stream_open_fd(&pwr, pfds[1], 1) == SLIME_STREAM_OK);
    int wrc = slime_stream_write_all(&pwr, (const uint8_t *)"hello", 5, &written);
    assert(wrc == SLIME_STREAM_ERR_BROKEN_PIPE);
    assert(slime_stream_close(&pwr) == SLIME_STREAM_OK);

    /* 5. Exact-line_cap CRLF regression (both 1-byte and 64-byte chunks). */
    {
        char path_crlf[1024];
        n = snprintf(path_crlf, sizeof(path_crlf), "%s/slime_streams_crlf_%ld.txt", dir, (long)getpid());
        assert(n > 0 && (size_t)n < sizeof(path_crlf));
        /* Line 1: exact 8-byte payload + CRLF (OK)
         * Line 2: 8-byte payload + CR + 'x' + LF (TOO_LONG)
         * Line 3: exact 8-byte payload + LF (OK)
         * Line 4: 8-byte payload + bare CR at EOF (TOO_LONG) */
        const char crlf_data[] = "12345678\r\n12345678\rx\nABCDEFGH\n12345678\r";
        assert(slime_stream_open_temp_write(&out, path_crlf) == SLIME_STREAM_OK);
        assert(slime_stream_write_all(&out, (const uint8_t *)crlf_data, sizeof(crlf_data) - 1u, &written) == SLIME_STREAM_OK);
        assert(slime_stream_commit_and_close(&out, 0) == SLIME_STREAM_OK);

        const size_t caps[2] = {1u, 64u};
        for (size_t ci = 0; ci < 2; ci++) {
            uint8_t cb[64];
            uint8_t lb[8];
            assert(slime_stream_open_read(&in, path_crlf) == SLIME_STREAM_OK);
            assert(slime_line_reader_init(&lr, &in, cb, caps[ci], lb, sizeof(lb)) == SLIME_STREAM_OK);

            assert(slime_line_reader_next(&lr, &v) == SLIME_STREAM_OK);
            assert(v.line_num == 1 && v.byte_start == 0 && v.byte_end == 8 && v.len == 8);
            assert(memcmp(v.data, "12345678", 8) == 0);

            assert(slime_line_reader_next(&lr, &v) == SLIME_STREAM_ERR_TOO_LONG);
            assert(v.line_num == 2 && v.byte_start == 10 && v.byte_end == 20);

            assert(slime_line_reader_next(&lr, &v) == SLIME_STREAM_OK);
            assert(v.line_num == 3 && v.byte_start == 21 && v.byte_end == 29 && v.len == 8);
            assert(memcmp(v.data, "ABCDEFGH", 8) == 0);

            assert(slime_line_reader_next(&lr, &v) == SLIME_STREAM_ERR_TOO_LONG);
            assert(v.line_num == 4 && v.byte_start == 30 && v.byte_end == 39);

            assert(slime_line_reader_next(&lr, &v) == SLIME_STREAM_EOF);
            assert(slime_stream_close(&in) == SLIME_STREAM_OK);
        }
        unlink(path_crlf);
    }

    /* 6. Missing file error mapping & Peak RSS check. */
    SlimeStream missing;
    assert(slime_stream_open_read(&missing, "/nonexistent_slime_stream_path_12345") == SLIME_STREAM_ERR_NOENT);
    assert(slime_stream_last_errno(&missing) != 0);
    assert(slime_process_peak_rss_bytes() > 0);
    assert(strcmp(slime_stream_status_str(SLIME_STREAM_ERR_BROKEN_PIPE), "broken_pipe") == 0);

    printf("All runtime/slime-rt-native/slime_streams tests passed (peak_rss=%llu B).\n",
           (unsigned long long)slime_process_peak_rss_bytes());
    return 0;
}
