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
    SLIME_CAP_PROCESS = 8
} slime_cap_kind_t;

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
void slime_io_mem_set_sink(slime_io_t *io, slime_record_sink_fn sink, void *sink_ctx);
void slime_io_mem_fs_inject_fault(slime_io_t *io, const char *path, slime_io_err_t err);
size_t slime_io_mem_fs_power_loss(slime_io_t *io);
void slime_io_mem_clock_advance_ns(slime_io_t *io, uint64_t delta_ns);
void slime_io_mem_net_add_dns(slime_io_t *io, const char *host, const uint8_t ip[4]);
void slime_io_destroy(slime_io_t *io);
