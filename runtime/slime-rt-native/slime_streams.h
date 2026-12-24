/*
 * Opt-in POSIX OS stream, bounded line-reader, atomic temp-file, and RSS helper
 * for native Slime CLI applications (Tickets 11, 13, 20).
 *
 * Strictly separate from freestanding `slime_rt.c` and minimal binaries —
 * programs that do not link `slime_streams.c` pay zero bytes.
 */

#ifndef SLIME_STREAMS_H
#define SLIME_STREAMS_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef enum SlimeStreamStatus {
    SLIME_STREAM_OK              =  0,
    SLIME_STREAM_EOF             =  1,
    SLIME_STREAM_ERR_INVALID     = -1,
    SLIME_STREAM_ERR_IO          = -2,
    SLIME_STREAM_ERR_BROKEN_PIPE = -3,
    SLIME_STREAM_ERR_NOENT       = -4,
    SLIME_STREAM_ERR_PERM        = -5,
    SLIME_STREAM_ERR_NOSPC       = -6,
    SLIME_STREAM_ERR_TOO_LONG    = -7,
    SLIME_STREAM_ERR_CANCELLED   = -8,
    SLIME_STREAM_ERR_COMBINED    = -9
} SlimeStreamStatus;

#define SLIME_STREAM_PATH_MAX 4096u

typedef struct SlimeStream {
    int  fd;
    int  owns_fd;
    int  is_temp;
    int  closed;
    int  last_errno;
    int  cleanup_errno;
    char temp_path[SLIME_STREAM_PATH_MAX];
    char final_path[SLIME_STREAM_PATH_MAX];
    int  unlink_errno;
} SlimeStream;

typedef struct SlimeLineReader {
    SlimeStream *stream;
    uint8_t     *chunk_buf;
    size_t       chunk_cap;
    size_t       chunk_pos;
    size_t       chunk_len;
    uint8_t     *line_buf;
    size_t       line_cap;
    uint64_t     byte_offset;
    uint64_t     line_num;
    int          eof_reached;
} SlimeLineReader;

typedef struct SlimeLineView {
    const uint8_t *data;       /* Line bytes without trailing LF / CRLF. */
    size_t         len;
    uint64_t       line_num;   /* 1-based line number. */
    uint64_t       byte_start; /* 0-based inclusive start byte offset in stream. */
    uint64_t       byte_end;   /* 0-based exclusive end byte offset (excluding delimiter). */
} SlimeLineView;

/* Ignore SIGPIPE process-wide so writes to closed pipes return SLIME_STREAM_ERR_BROKEN_PIPE. */
int slime_stream_ignore_sigpipe(void);

/* Open streams (fd-backed; caller must close/commit/cancel). */
int slime_stream_open_fd(SlimeStream *out, int fd, int owns_fd);
int slime_stream_open_fd_read(SlimeStream *out, int fd, int owns_fd);
int slime_stream_open_stdin(SlimeStream *out);
int slime_stream_open_stdout(SlimeStream *out);
int slime_stream_open_stderr(SlimeStream *out);
int slime_stream_open_read(SlimeStream *out, const char *path);
int slime_stream_open_temp_write(SlimeStream *out, const char *final_path);

/* Inspect captured POSIX errno values (0 when none). */
int slime_stream_last_errno(const SlimeStream *s);
int slime_stream_cleanup_errno(const SlimeStream *s);
/* Always records failed temporary-file removal, including a third failure
 * after a primary error and a close error. temp_path identifies the residue. */
int slime_stream_unlink_errno(const SlimeStream *s);

/* Bounded chunk read and partial-write loop (handles EINTR & EPIPE). */
int slime_stream_read_chunk(SlimeStream *s, uint8_t *buf, size_t cap, size_t *out_read);
int slime_stream_write_all(SlimeStream *s, const uint8_t *buf, size_t len, size_t *out_written);

/* A failed write poisons temporary output. Commit cannot publish it.
 * Cancel/close report cleanup status, preserving earlier I/O errors for
 * inspection. COMBINED retains the primary and first cleanup errno values.
 * A stream is closed exactly once. Repeated cancel/close calls are no-ops. */
int slime_stream_commit_and_close(SlimeStream *s, int do_fsync);
int slime_stream_cancel_and_close(SlimeStream *s);
int slime_stream_close(SlimeStream *s);

/* Bounded streaming line reader (zero per-line allocation, handles split CRLF & UTF-8). */
int slime_line_reader_init(
    SlimeLineReader *r,
    SlimeStream     *stream,
    uint8_t         *chunk_buf,
    size_t           chunk_cap,
    uint8_t         *line_buf,
    size_t           line_cap
);
int slime_line_reader_next(SlimeLineReader *r, SlimeLineView *out);

/* POSIX paths, names, arguments and environment entries are opaque bytes.
 * Only the NUL terminator is excluded. No text conversion is performed. */
typedef struct SlimeBytes {
    const uint8_t *data;
    size_t len;
} SlimeBytes;

typedef struct SlimeDirectory {
    void *handle;
} SlimeDirectory;

/* Single-owner directory cursor. Excludes "." and "..", preserves OS order.
 * A name borrows the cursor until the next call to next or close. */
int slime_directory_open(SlimeDirectory *out, const char *path);
int slime_directory_next(SlimeDirectory *directory, SlimeBytes *name);
int slime_directory_close(SlimeDirectory *directory);

/* Borrow argv[index] until the host changes or releases its argument storage.
 * EOF means the index is beyond the last argument. */
int slime_process_argument(int argc, char *const argv[], size_t index, SlimeBytes *arg);

/* Copy a value into caller storage without a NUL. A missing variable returns
 * NOENT. A short buffer returns TOO_LONG, reports the exact required length
 * and leaves dst unchanged. Do not mutate the environment concurrently. */
int slime_environment_read(const char *name, uint8_t *dst, size_t capacity, size_t *len);

/* CLOCK_MONOTONIC nanoseconds from an unspecified epoch. */
int slime_monotonic_ns(uint64_t *out);

/* Process peak resident set size in decimal bytes (0 if unavailable). */
uint64_t slime_process_peak_rss_bytes(void);

/* Stable human-readable status string. */
const char *slime_stream_status_str(int status);

#ifdef __cplusplus
}
#endif

#endif /* SLIME_STREAMS_H */
