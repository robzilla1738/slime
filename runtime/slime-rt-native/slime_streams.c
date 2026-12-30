#if defined(_WIN32)
#if defined(_MSC_VER)
#include "slime_win32.h"
#else
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#endif
#include <psapi.h>
#endif
/*
 * POSIX OS stream, bounded line-reader, atomic temp-file, and peak-RSS helper.
 * Strict C11 + POSIX.1-2008 (`-std=c11 -Wall -Wextra -Werror -pedantic`).
 */

#ifdef __APPLE__
/* Darwin hides rusage.ru_maxrss in strict POSIX mode. */
#define _DARWIN_C_SOURCE
#endif
#define _POSIX_C_SOURCE 200809L

#include "slime_streams.h"

#include <dirent.h>
#include <errno.h>
#include <time.h>
#include <fcntl.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>
#include <sys/types.h>
#include <unistd.h>

static int map_errno(int err) {
    switch (err) {
        case EPIPE:  return SLIME_STREAM_ERR_BROKEN_PIPE;
        case ENOENT: return SLIME_STREAM_ERR_NOENT;
        case EACCES:
        case EPERM:  return SLIME_STREAM_ERR_PERM;
        case ENOSPC:
#ifdef EDQUOT
        case EDQUOT:
#endif
            return SLIME_STREAM_ERR_NOSPC;
        default:     return SLIME_STREAM_ERR_IO;
    }
}

int slime_stream_ignore_sigpipe(void) {
#if defined(_WIN32)
    return SLIME_STREAM_OK;
#else
    struct sigaction sa;
    memset(&sa, 0, sizeof(sa));
    sa.sa_handler = SIG_IGN;
    if (sigemptyset(&sa.sa_mask) != 0) {
        return SLIME_STREAM_ERR_IO;
    }
    if (sigaction(SIGPIPE, &sa, NULL) != 0) {
        return SLIME_STREAM_ERR_IO;
    }
    return SLIME_STREAM_OK;
#endif
}

static void init_empty_stream(SlimeStream *s) {
    memset(s, 0, sizeof(*s));
    s->fd = -1;
    s->closed = 1;
}

int slime_stream_open_fd(SlimeStream *out, int fd, int owns_fd) {
    if (!out) {
        return SLIME_STREAM_ERR_INVALID;
    }
    init_empty_stream(out);
    if (fd < 0) {
        return SLIME_STREAM_ERR_INVALID;
    }
    out->fd = fd;
    out->owns_fd = owns_fd ? 1 : 0;
    out->closed = 0;
    return SLIME_STREAM_OK;
}

int slime_stream_open_fd_read(SlimeStream *out, int fd, int owns_fd) {
    return slime_stream_open_fd(out, fd, owns_fd);
}

int slime_stream_last_errno(const SlimeStream *s) {
    return s ? s->last_errno : 0;
}

int slime_stream_cleanup_errno(const SlimeStream *s) {
    return s ? s->cleanup_errno : 0;
}

int slime_stream_unlink_errno(const SlimeStream *s) {
    return s ? s->unlink_errno : 0;
}

int slime_stream_open_stdin(SlimeStream *out) {
    return slime_stream_open_fd(out, STDIN_FILENO, 0);
}

int slime_stream_open_stdout(SlimeStream *out) {
    return slime_stream_open_fd(out, STDOUT_FILENO, 0);
}

int slime_stream_open_stderr(SlimeStream *out) {
    return slime_stream_open_fd(out, STDERR_FILENO, 0);
}

int slime_stream_open_read(SlimeStream *out, const char *path) {
    if (!out) {
        return SLIME_STREAM_ERR_INVALID;
    }
    init_empty_stream(out);
    if (!path || path[0] == '\0') {
        return SLIME_STREAM_ERR_INVALID;
    }
    int fd;
    do {
        fd = open(path, O_RDONLY);
    } while (fd < 0 && errno == EINTR);
    if (fd < 0) {
        out->last_errno = errno;
        return map_errno(errno);
    }
    out->fd = fd;
    out->owns_fd = 1;
    out->closed = 0;
    return SLIME_STREAM_OK;
}

int slime_stream_open_temp_write(SlimeStream *out, const char *final_path) {
    if (!out) {
        return SLIME_STREAM_ERR_INVALID;
    }
    init_empty_stream(out);
    if (!final_path || final_path[0] == '\0') {
        return SLIME_STREAM_ERR_INVALID;
    }
    size_t flen = strlen(final_path);
    if (flen >= SLIME_STREAM_PATH_MAX - 32u) {
        return SLIME_STREAM_ERR_INVALID;
    }
    memcpy(out->final_path, final_path, flen + 1u);
    int n = snprintf(
        out->temp_path,
        sizeof(out->temp_path),
        "%s.slime-tmp.%ld.XXXXXX",
        final_path,
        (long)getpid()
    );
    if (n < 0 || (size_t)n >= sizeof(out->temp_path)) {
        return SLIME_STREAM_ERR_INVALID;
    }
    int fd = mkstemp(out->temp_path);
    if (fd < 0) {
        out->last_errno = errno;
        out->temp_path[0] = '\0';
        return map_errno(errno);
    }
    out->fd = fd;
    out->owns_fd = 1;
    out->is_temp = 1;
    out->closed = 0;
    return SLIME_STREAM_OK;
}

int slime_stream_read_chunk(SlimeStream *s, uint8_t *buf, size_t cap, size_t *out_read) {
    if (out_read) {
        *out_read = 0;
    }
    if (!s || s->closed || s->fd < 0 || (!buf && cap > 0)) {
        return SLIME_STREAM_ERR_INVALID;
    }
    if (s->is_temp && s->last_errno) {
        return map_errno(s->last_errno);
    }
    if (cap == 0) {
        return SLIME_STREAM_OK;
    }
    ssize_t n;
    do {
        n = read(s->fd, buf, cap);
    } while (n < 0 && errno == EINTR);
    if (n < 0) {
        s->last_errno = errno;
        return map_errno(errno);
    }
    if (n == 0) {
        return SLIME_STREAM_EOF;
    }
    if (out_read) {
        *out_read = (size_t)n;
    }
    return SLIME_STREAM_OK;
}

int slime_stream_write_all(SlimeStream *s, const uint8_t *buf, size_t len, size_t *out_written) {
    if (out_written) {
        *out_written = 0;
    }
    if (!s || s->closed || s->fd < 0) {
        return SLIME_STREAM_ERR_INVALID;
    }
    if (s->is_temp && s->last_errno) {
        return map_errno(s->last_errno);
    }
    if (!buf && len > 0) {
        if (s->is_temp) {
            s->last_errno = EINVAL;
        }
        return SLIME_STREAM_ERR_INVALID;
    }
    size_t done = 0;
    while (done < len) {
        ssize_t n;
        do {
            n = write(s->fd, buf + done, len - done);
        } while (n < 0 && errno == EINTR);
        if (n < 0) {
            s->last_errno = errno;
            if (out_written) {
                *out_written = done;
            }
            return map_errno(errno);
        }
        if (n == 0) {
            s->last_errno = EIO;
            if (out_written) {
                *out_written = done;
            }
            return SLIME_STREAM_ERR_IO;
        }
        done += (size_t)n;
    }
    if (out_written) {
        *out_written = done;
    }
    return SLIME_STREAM_OK;
}

/* Keep the first failure and the first cleanup failure in occurrence order.
 * Never replace a failed close with a later failed unlink. */
static int record_failure(SlimeStream *s, int error) {
    if (!s->last_errno) {
        s->last_errno = error;
        return map_errno(error);
    }
    if (!s->cleanup_errno) {
        s->cleanup_errno = error;
    }
    return SLIME_STREAM_ERR_COMBINED;
}

static int finish_stream(SlimeStream *s, int commit, int do_fsync) {
    if (!s) {
        return SLIME_STREAM_ERR_INVALID;
    }
    if (s->closed) {
        return commit ? SLIME_STREAM_ERR_INVALID : SLIME_STREAM_OK;
    }
    if (s->fd < 0) {
        return SLIME_STREAM_ERR_INVALID;
    }
    int status = commit && s->last_errno ? map_errno(s->last_errno) : SLIME_STREAM_OK;
    if (commit && do_fsync && status == SLIME_STREAM_OK) {
        int rc;
        do {
            rc = fsync(s->fd);
        } while (rc < 0 && errno == EINTR);
        if (rc < 0) {
            status = record_failure(s, errno);
        }
    }
    /* Retrying close, even on EINTR, may close an unrelated reused fd.
     * A close failure still forbids publication. */
    if (s->owns_fd && close(s->fd) != 0) {
        status = record_failure(s, errno);
    }
    s->fd = -1;
    s->closed = 1;

    if (s->is_temp) {
        if (commit && status == SLIME_STREAM_OK && rename(s->temp_path, s->final_path) != 0) {
            status = record_failure(s, errno);
        }
        if ((!commit || status != SLIME_STREAM_OK) && unlink(s->temp_path) != 0 && errno != ENOENT) {
            s->unlink_errno = errno;
            status = record_failure(s, s->unlink_errno);
        } else {
            s->temp_path[0] = '\0';
        }
        s->is_temp = 0;
    }
    return status;
}

int slime_stream_commit_and_close(SlimeStream *s, int do_fsync) {
    return finish_stream(s, 1, do_fsync);
}

int slime_stream_cancel_and_close(SlimeStream *s) {
    return finish_stream(s, 0, 0);
}

int slime_stream_close(SlimeStream *s) {
    return slime_stream_cancel_and_close(s);
}

int slime_line_reader_init(
    SlimeLineReader *r,
    SlimeStream     *stream,
    uint8_t         *chunk_buf,
    size_t           chunk_cap,
    uint8_t         *line_buf,
    size_t           line_cap
) {
    if (!r || !stream || !chunk_buf || chunk_cap == 0 || !line_buf || line_cap == 0) {
        return SLIME_STREAM_ERR_INVALID;
    }
    memset(r, 0, sizeof(*r));
    r->stream = stream;
    r->chunk_buf = chunk_buf;
    r->chunk_cap = chunk_cap;
    r->line_buf = line_buf;
    r->line_cap = line_cap;
    return SLIME_STREAM_OK;
}

int slime_line_reader_next(SlimeLineReader *r, SlimeLineView *out) {
    if (!r || !r->stream || !out) {
        return SLIME_STREAM_ERR_INVALID;
    }
    memset(out, 0, sizeof(*out));
    uint64_t line_start = r->byte_offset;
    size_t line_len = 0;
    int pending_cr = 0;
    int overflowed = 0;
    int saw_any = 0;

    for (;;) {
        if (r->chunk_pos >= r->chunk_len) {
            if (r->eof_reached) {
                break;
            }
            size_t got = 0;
            int rc = slime_stream_read_chunk(r->stream, r->chunk_buf, r->chunk_cap, &got);
            if (rc == SLIME_STREAM_EOF) {
                r->eof_reached = 1;
                break;
            }
            if (rc != SLIME_STREAM_OK) {
                return rc;
            }
            r->chunk_pos = 0;
            r->chunk_len = got;
        }

        /* Scan current chunk for LF ('\n'). */
        size_t avail = r->chunk_len - r->chunk_pos;
        const uint8_t *cur = r->chunk_buf + r->chunk_pos;
        const uint8_t *nl = (const uint8_t *)memchr(cur, '\n', avail);
        size_t take = nl ? (size_t)(nl - cur) : avail;

        if (take > 0) {
            saw_any = 1;
            if (!overflowed) {
                size_t rem = r->line_cap - line_len;
                if (pending_cr) {
                    /* Non-LF byte followed a CR held past line_cap -> genuine overflow. */
                    pending_cr = 0;
                    overflowed = 1;
                } else if (take <= rem) {
                    memcpy(r->line_buf + line_len, cur, take);
                    line_len += take;
                } else if (take == rem + 1u && cur[take - 1u] == '\r') {
                    /* Exact line_cap payload followed by CR (valid if LF comes next). */
                    if (rem > 0) {
                        memcpy(r->line_buf + line_len, cur, rem);
                        line_len += rem;
                    }
                    pending_cr = 1;
                } else {
                    overflowed = 1;
                }
            }
        }
        r->chunk_pos += take;
        r->byte_offset += (uint64_t)take;

        if (nl) {
            /* Consume '\n'. */
            saw_any = 1;
            r->chunk_pos += 1u;
            r->byte_offset += 1u;
            r->line_num += 1u;
            if (overflowed) {
                out->line_num = r->line_num;
                out->byte_start = line_start;
                out->byte_end = r->byte_offset - 1u;
                return SLIME_STREAM_ERR_TOO_LONG;
            }
            /* Strip CR from CRLF (works even at exact line_cap or split across 1-byte chunks). */
            uint64_t end_off = r->byte_offset - 1u;
            if (pending_cr) {
                end_off -= 1u;
            } else if (line_len > 0 && r->line_buf[line_len - 1u] == '\r') {
                line_len -= 1u;
                end_off -= 1u;
            }
            out->data = r->line_buf;
            out->len = line_len;
            out->line_num = r->line_num;
            out->byte_start = line_start;
            out->byte_end = end_off;
            return SLIME_STREAM_OK;
        }
    }

    if (!saw_any) {
        return SLIME_STREAM_EOF;
    }
    r->line_num += 1u;
    if (overflowed || pending_cr) {
        out->line_num = r->line_num;
        out->byte_start = line_start;
        out->byte_end = r->byte_offset;
        return SLIME_STREAM_ERR_TOO_LONG;
    }
    out->data = r->line_buf;
    out->len = line_len;
    out->line_num = r->line_num;
    out->byte_start = line_start;
    out->byte_end = r->byte_offset;
    return SLIME_STREAM_OK;
}

uint64_t slime_process_peak_rss_bytes(void) {
#if defined(_WIN32)
    PROCESS_MEMORY_COUNTERS counters;
    memset(&counters, 0, sizeof(counters));
    if (!GetProcessMemoryInfo(GetCurrentProcess(), &counters, (DWORD)sizeof(counters))) {
        return 0;
    }
    return (uint64_t)counters.PeakWorkingSetSize;
#else
    struct rusage ru;
    memset(&ru, 0, sizeof(ru));
    if (getrusage(RUSAGE_SELF, &ru) != 0 || ru.ru_maxrss < 0) {
        return 0;
    }
#ifdef __APPLE__
    return (uint64_t)ru.ru_maxrss;
#else
    return (uint64_t)ru.ru_maxrss * 1024u;
#endif
#endif
}

const char *slime_stream_status_str(int status) {
    switch (status) {
        case SLIME_STREAM_OK:              return "ok";
        case SLIME_STREAM_EOF:             return "eof";
        case SLIME_STREAM_ERR_INVALID:     return "invalid_arg";
        case SLIME_STREAM_ERR_IO:          return "io_error";
        case SLIME_STREAM_ERR_BROKEN_PIPE: return "broken_pipe";
        case SLIME_STREAM_ERR_NOENT:       return "not_found";
        case SLIME_STREAM_ERR_PERM:        return "permission_denied";
        case SLIME_STREAM_ERR_NOSPC:       return "no_space";
        case SLIME_STREAM_ERR_TOO_LONG:    return "record_too_long";
        case SLIME_STREAM_ERR_CANCELLED:   return "cancelled";
        case SLIME_STREAM_ERR_COMBINED:    return "combined_primary_and_cleanup_error";
        default:                           return "unknown";
    }
}

int slime_directory_open(SlimeDirectory *out, const char *path) {
    if (!out || !path || !*path) return SLIME_STREAM_ERR_INVALID;
    do {
        out->handle = opendir(path);
    } while (!out->handle && errno == EINTR);
    return out->handle ? SLIME_STREAM_OK : map_errno(errno);
}

int slime_directory_next(SlimeDirectory *directory, SlimeBytes *name) {
    if (!directory || !directory->handle || !name) return SLIME_STREAM_ERR_INVALID;
    name->data = NULL;
    name->len = 0;
    for (;;) {
        errno = 0;
        struct dirent *entry = readdir(directory->handle);
        if (!entry) {
            if (errno == EINTR) continue;
            return errno ? map_errno(errno) : SLIME_STREAM_EOF;
        }
        if (!strcmp(entry->d_name, ".") || !strcmp(entry->d_name, "..")) continue;
        name->data = (const uint8_t *)entry->d_name;
        name->len = strlen(entry->d_name);
        return SLIME_STREAM_OK;
    }
}

int slime_directory_close(SlimeDirectory *directory) {
    if (!directory || !directory->handle) return SLIME_STREAM_ERR_INVALID;
    DIR *handle = directory->handle;
    directory->handle = NULL;
    return closedir(handle) ? map_errno(errno) : SLIME_STREAM_OK;
}

int slime_process_argument(int argc, char *const argv[], size_t index, SlimeBytes *arg) {
    if (!arg || argc < 0 || (argc && !argv)) return SLIME_STREAM_ERR_INVALID;
    arg->data = NULL;
    arg->len = 0;
    if (index >= (size_t)argc) return SLIME_STREAM_EOF;
    if (!argv[index]) return SLIME_STREAM_ERR_INVALID;
    arg->data = (const uint8_t *)argv[index];
    arg->len = strlen(argv[index]);
    return SLIME_STREAM_OK;
}

int slime_environment_read(const char *name, uint8_t *dst, size_t capacity, size_t *len) {
    if (!name || !*name || strchr(name, '=') || !len || (!dst && capacity))
        return SLIME_STREAM_ERR_INVALID;
    *len = 0;
    const char *value = getenv(name);
    if (!value) return SLIME_STREAM_ERR_NOENT;
    *len = strlen(value);
    if (*len > capacity) return SLIME_STREAM_ERR_TOO_LONG;
    if (*len) memcpy(dst, value, *len);
    return SLIME_STREAM_OK;
}

int slime_monotonic_ns(uint64_t *out) {
    if (!out) return SLIME_STREAM_ERR_INVALID;
    struct timespec now;
    if (clock_gettime(CLOCK_MONOTONIC, &now)) return map_errno(errno);
    const uint64_t billion = UINT64_C(1000000000);
    if (now.tv_sec < 0 || (uint64_t)now.tv_sec > (UINT64_MAX - (uint64_t)now.tv_nsec) / billion)
        return SLIME_STREAM_ERR_IO;
    *out = (uint64_t)now.tv_sec * billion + (uint64_t)now.tv_nsec;
    return SLIME_STREAM_OK;
}
