/*
 * Unified OS non-blocking + zero-syscall deterministic capability I/O runtime (T11 Phase A).
 *
 * OS reactor backends:
 *   - macOS / iOS / BSD: kqueue (EVFILT_READ, EVFILT_WRITE, EVFILT_TIMER)
 *   - Linux: io_uring setup probe (SYS_io_uring_setup) with epoll fallback
 *   - Windows: IOCP / Winsock2
 */
#pragma once
#include <stddef.h>
#include <stdint.h>

typedef enum {
    SLIME_IO_OK = 0,
    SLIME_IO_ERR_NOT_FOUND = 1,
    SLIME_IO_ERR_ALREADY_EXISTS = 2,
    SLIME_IO_ERR_PERMISSION_DENIED = 3,
    SLIME_IO_ERR_WOULD_BLOCK = 4,
    SLIME_IO_ERR_CONN_REFUSED = 5,
    SLIME_IO_ERR_CONN_RESET = 6,
    SLIME_IO_ERR_NO_SPACE = 7,
    SLIME_IO_ERR_IO = 8,
    SLIME_IO_ERR_INVALID_INPUT = 9,
    SLIME_IO_ERR_NOT_SUPPORTED = 10,
    SLIME_IO_ERR_TIMED_OUT = 11,
    SLIME_IO_ERR_CANCELLED = 12,
    SLIME_IO_ERR_EOF = 13,
    SLIME_IO_ERR_LIMIT_EXCEEDED = 14,
    SLIME_IO_ERR_CLOSED = 15,
    SLIME_IO_ERR_STALE_HANDLE = 16,
    SLIME_IO_ERR_PATH_ESCAPE = 17,
    SLIME_IO_ERR_OTHER = 255
} slime_io_err_t;

typedef enum {
    SLIME_CAP_CONSOLE = 1,
    SLIME_CAP_FS = 2,
    SLIME_CAP_NET = 3,
    SLIME_CAP_CLOCK = 4,
    SLIME_CAP_RANDOM = 5,
    SLIME_CAP_ENV = 6,
    SLIME_CAP_ARGS = 7,
    SLIME_CAP_PROCESS = 8,
    SLIME_CAP_DB = 9,
    SLIME_CAP_CHAN = 10,
    SLIME_CAP_TASK = 11,
    SLIME_CAP_HTTP = 12,
    SLIME_CAP_TLS = 13,
    SLIME_CAP_STDIO = 14,
    SLIME_CAP_DESKTOP = 15
} slime_cap_kind_t;

/* Canonical v0.0.7 trace op IDs matching contracts/v007_ops.toml. */
#define SLIME_OP_STDIO_READ_BYTES  601u
#define SLIME_OP_STDIO_WRITE_BYTES 602u
#define SLIME_OP_STDIO_FLUSH       603u

#define SLIME_OP_DESKTOP_OPEN              701u
#define SLIME_OP_DESKTOP_CLOSE             702u
#define SLIME_OP_DESKTOP_NEXT_EVENT        703u
#define SLIME_OP_DESKTOP_BEGIN_FRAME       704u
#define SLIME_OP_DESKTOP_END_FRAME         705u
#define SLIME_OP_DESKTOP_CLIPBOARD_GET     706u
#define SLIME_OP_DESKTOP_CLIPBOARD_SET     707u
#define SLIME_OP_DESKTOP_OPEN_FILE_DIALOG  708u
#define SLIME_OP_DESKTOP_SAVE_FILE_DIALOG  709u
#define SLIME_OP_DESKTOP_FILE_READ         710u
#define SLIME_OP_DESKTOP_FILE_WRITE        711u
#define SLIME_OP_DESKTOP_FILE_CLOSE        712u
#define SLIME_OP_DESKTOP_CLEAR             713u
#define SLIME_OP_DESKTOP_FILL_RECT         714u
#define SLIME_OP_DESKTOP_STROKE_RECT       715u
#define SLIME_OP_DESKTOP_DRAW_LINE         716u
#define SLIME_OP_DESKTOP_DRAW_IMAGE        717u
#define SLIME_OP_DESKTOP_PUSH_CLIP         718u
#define SLIME_OP_DESKTOP_POP_CLIP          719u
#define SLIME_OP_DESKTOP_DRAW_TEXT         720u
#define SLIME_OP_DESKTOP_MEASURE_TEXT      721u
#define SLIME_OP_DESKTOP_A11Y_COMMIT       722u
#define SLIME_OP_DESKTOP_MENU_SET          723u
#define SLIME_OP_DESKTOP_TEXT_INPUT_START  724u
#define SLIME_OP_DESKTOP_TEXT_INPUT_STOP   725u
#define SLIME_OP_CLOCK_DELTA_SECS        1u
#define SLIME_OP_CLOCK_NOW_NS            2u
#define SLIME_OP_CLOCK_UNIX_MS           3u
#define SLIME_OP_CLOCK_SLEEP_UNTIL_NS    4u
#define SLIME_OP_CLOCK_POLL_READY_TIMERS 5u
#define SLIME_OP_CLOCK_DEADLINE_AFTER_NS 6u
#define SLIME_OP_CLOCK_IS_EXPIRED        7u

#define SLIME_OP_FS_OPEN      101u
#define SLIME_OP_FS_READ      102u
#define SLIME_OP_FS_WRITE     103u
#define SLIME_OP_FS_STAT      104u
#define SLIME_OP_FS_SYNC      105u
#define SLIME_OP_FS_RENAME    106u
#define SLIME_OP_FS_CLOSE     107u
#define SLIME_OP_FS_SYNC_DIR  108u
#define SLIME_OP_FS_REMOVE    109u
#define SLIME_OP_FS_MKDIR_ALL 110u
#define SLIME_OP_FS_READ_DIR  111u
#define SLIME_OP_FS_READ_BYTES 112u
#define SLIME_OP_FS_WRITE_ATOMIC 113u
#define SLIME_OP_FS_EXISTS 114u
#define SLIME_OP_FS_MKDIR_P 115u

#define SLIME_OP_NET_TCP_LISTEN     201u
#define SLIME_OP_NET_LOCAL_ADDR     202u
#define SLIME_OP_NET_ACCEPT         203u
#define SLIME_OP_NET_TCP_CONNECT    204u
#define SLIME_OP_NET_READ           205u
#define SLIME_OP_NET_WRITE          206u
#define SLIME_OP_NET_POLL_READY     207u
#define SLIME_OP_NET_SHUTDOWN_WRITE 208u
#define SLIME_OP_NET_TCP_CLOSE      209u
#define SLIME_OP_NET_LISTENER_CLOSE 210u

/* Canonical ReadyFlags matching contracts/v007_ops.toml. */
#define SLIME_READY_READ  1u
#define SLIME_READY_WRITE 2u
#define SLIME_READY_ERROR 4u
#define SLIME_READY_HUP   8u
#define SLIME_READY_TIMER 16u

/* OpenMode bitflags for slime_io_v1_fs_open. */
#define SLIME_FS_OPEN_READ     (1u << 0)
#define SLIME_FS_OPEN_WRITE    (1u << 1)
#define SLIME_FS_OPEN_CREATE   (1u << 2)
#define SLIME_FS_OPEN_TRUNCATE (1u << 3)
#define SLIME_FS_OPEN_APPEND   (1u << 4)

/* Generational logical handle helpers: u64((gen << 32) | slot), slot>=1, gen>=1. */
static inline uint64_t slime_handle_pack(uint32_t slot, uint32_t gen) {
    return ((uint64_t)gen << 32) | (uint64_t)slot;
}
static inline uint32_t slime_handle_slot(uint64_t h) { return (uint32_t)(h & 0xffffffffu); }
static inline uint32_t slime_handle_gen(uint64_t h) { return (uint32_t)(h >> 32); }
static inline int slime_handle_valid(uint64_t h) {
    return slime_handle_slot(h) != 0u && slime_handle_gen(h) != 0u;
}

typedef struct {
    uint64_t path_hash;
    uint64_t dev_inode;
    uint64_t size;
    uint64_t mtime_ns;
} slime_fs_meta_t;

typedef struct {
    uint8_t ip[4];
    uint16_t port;
} slime_sockaddr_t;

typedef struct {
    uint16_t cap;
    uint16_t op;
    uint16_t status;
    uint16_t has_meta;
    uint64_t arg_hash;
    uint64_t value;
    slime_fs_meta_t meta;
} slime_record_event_t;

typedef void (*slime_record_sink_fn)(void *sink_ctx, const slime_record_event_t *event);

/* Portable deterministic SplitMix64 + Xoshiro256** (bit-exact with Rust SeededRandom). */
typedef struct {
    uint64_t s[4];
} slime_rng_t;

uint64_t slime_fnv1a64(const void *data, size_t len);
void slime_rng_seed(slime_rng_t *rng, uint64_t seed);
uint64_t slime_rng_next_u64(slime_rng_t *rng);
double slime_rng_next_f64(slime_rng_t *rng);
void slime_rng_fill_bytes(slime_rng_t *rng, uint8_t *dst, size_t len);

/* Reactor event flags */
#define SLIME_EV_READ  1u
#define SLIME_EV_WRITE 2u
#define SLIME_EV_TIMER 4u

typedef struct {
    uint64_t user_tag;
    uint32_t events;
} slime_reactor_event_t;

/* Unified capability provider vtable */
typedef struct slime_io slime_io_t;

typedef struct {
    slime_io_err_t (*console_write)(void *ctx, int is_stderr, const uint8_t *data, size_t len);
    slime_io_err_t (*fs_read)(void *ctx, const char *path, uint8_t **out_buf, size_t *out_len);
    slime_io_err_t (*fs_write)(void *ctx, const char *path, const uint8_t *data, size_t len);
    slime_io_err_t (*fs_append)(void *ctx, const char *path, const uint8_t *data, size_t len);
    slime_io_err_t (*fs_rename)(void *ctx, const char *from, const char *to);
    slime_io_err_t (*fs_sync)(void *ctx, const char *path);
    slime_io_err_t (*fs_remove)(void *ctx, const char *path);
    slime_io_err_t (*fs_mkdir_all)(void *ctx, const char *path);
    slime_io_err_t (*fs_read_dir)(void *ctx, const char *path, char ***out_names, size_t *out_count);
    slime_io_err_t (*fs_stat)(void *ctx, const char *path, slime_fs_meta_t *out_meta);
    slime_io_err_t (*net_tcp_listen)(void *ctx, slime_sockaddr_t addr, uint64_t *out_listener, slime_sockaddr_t *out_bound);
    slime_io_err_t (*net_tcp_accept)(void *ctx, uint64_t listener, uint64_t *out_stream, slime_sockaddr_t *out_peer);
    slime_io_err_t (*net_tcp_connect)(void *ctx, slime_sockaddr_t addr, uint64_t *out_stream);
    slime_io_err_t (*net_tcp_read)(void *ctx, uint64_t stream, uint8_t *buf, size_t cap, size_t *out_read);
    slime_io_err_t (*net_tcp_write)(void *ctx, uint64_t stream, const uint8_t *buf, size_t len, size_t *out_written);
    void (*net_tcp_close)(void *ctx, uint64_t stream);
    void (*net_listener_close)(void *ctx, uint64_t listener);
    slime_io_err_t (*net_dns_resolve)(void *ctx, const char *host, uint8_t out_ip[4]);
    slime_io_err_t (*reactor_watch_fd)(void *ctx, uint64_t handle, uint32_t events, uint64_t user_tag);
    slime_io_err_t (*reactor_poll)(void *ctx, uint64_t timeout_ms, slime_reactor_event_t *out_events, size_t max_events, size_t *out_count);
    uint64_t (*clock_now_ns)(void *ctx);
    uint64_t (*clock_unix_ms)(void *ctx);
    uint64_t (*clock_timer_add)(void *ctx, uint64_t deadline_ns);
    size_t (*clock_timer_poll)(void *ctx, uint64_t *out_ids, size_t max_ids);
    uint64_t (*rand_next_u64)(void *ctx);
    void (*destroy)(void *ctx);
} slime_io_vtable_t;

struct slime_io {
    const slime_io_vtable_t *vt;
    void *ctx;
    slime_record_sink_fn sink;
    void *sink_ctx;
};

/* Helpers for freeing buffers allocated by fs_read / fs_read_dir */
void slime_io_free_buf(uint8_t *buf);
void slime_io_free_names(char **names, size_t count);

/* Real OS provider (kqueue on macOS, io_uring/epoll on Linux, IOCP on Windows). */
slime_io_err_t slime_io_os_init(slime_io_t *io);
const char *slime_io_os_reactor_name(const slime_io_t *io);

/* Zero-syscall deterministic in-memory provider (Fs.Memory, Net.Loopback, Clock.Fixed, Random.Seeded). */
slime_io_err_t slime_io_mem_init(slime_io_t *io, uint64_t rng_seed, uint64_t unix_epoch_ms);
#ifndef SLIME_IO_NO_RECORD
void slime_io_mem_set_sink(slime_io_t *io, slime_record_sink_fn sink, void *sink_ctx);
#endif
void slime_io_mem_fs_inject_fault(slime_io_t *io, const char *path, slime_io_err_t err);
size_t slime_io_mem_fs_power_loss(slime_io_t *io);
void slime_io_mem_clock_advance_ns(slime_io_t *io, uint64_t delta_ns);
void slime_io_mem_net_add_dns(slime_io_t *io, const char *host, const uint8_t ip[4]);
void slime_io_destroy(slime_io_t *io);
