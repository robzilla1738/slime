/*
 * Versioned v0.0.7 C11 ABI for rooted Fs/Clock (`slime_io_v1_*`) and
 * grant-enforced TCP Net (`slime_net_v1_*`) aligned with `contracts/v007_ops.toml`.
 *
 * Separate compilation units (`slime_io_v1.c` and `slime_net_v1.c`) ensure
 * unused providers are NEVER linked into programs that do not request them.
 */
#pragma once
#include "slime_io.h"

#ifdef __cplusplus
extern "C" {
#endif

#define SLIME_IO_V1_ABI_VERSION 1u

typedef struct slime_io_v1_fs slime_io_v1_fs_t;
typedef struct slime_net_v1 slime_net_v1_t;

/* --- Clock (monotonic ns) --- */
uint64_t slime_io_v1_clock_now_ns(void);
uint64_t slime_io_v1_clock_deadline_after_ns(uint64_t now_ns, uint64_t duration_ns);
int slime_io_v1_clock_is_expired(uint64_t now_ns, uint64_t deadline_ns);

/* --- Rooted Fs (openat + O_NOFOLLOW; blocks '..' and symlink escapes) --- */
slime_io_err_t slime_io_v1_fs_create_denied(slime_io_v1_fs_t **out_fs);
slime_io_err_t slime_io_v1_fs_create_rooted(
    const char *root_dir,
    int readonly,
    size_t max_open_handles,
    slime_io_v1_fs_t **out_fs);
void slime_io_v1_fs_destroy(slime_io_v1_fs_t *fs);
size_t slime_io_v1_fs_live_handles(const slime_io_v1_fs_t *fs);

slime_io_err_t slime_io_v1_fs_write_atomic(
    slime_io_v1_fs_t *fs, const char *rel_path, const uint8_t *data, uint64_t len);
slime_io_err_t slime_io_v1_fs_open(
    slime_io_v1_fs_t *fs,
    const char *rel_path,
    uint32_t mode_flags,
    uint64_t *out_handle);
slime_io_err_t slime_io_v1_fs_file_read(
    slime_io_v1_fs_t *fs,
    uint64_t handle,
    uint8_t *buf,
    size_t cap,
    size_t *out_read);
slime_io_err_t slime_io_v1_fs_file_write(
    slime_io_v1_fs_t *fs,
    uint64_t handle,
    const uint8_t *data,
    size_t len,
    size_t *out_written);
slime_io_err_t slime_io_v1_fs_stat(
    slime_io_v1_fs_t *fs,
    const char *rel_path,
    slime_fs_meta_t *out_meta);
slime_io_err_t slime_io_v1_fs_file_sync(slime_io_v1_fs_t *fs, uint64_t handle);
slime_io_err_t slime_io_v1_fs_rename(
    slime_io_v1_fs_t *fs,
    const char *from_rel,
    const char *to_rel);
slime_io_err_t slime_io_v1_fs_file_close(slime_io_v1_fs_t *fs, uint64_t handle);
slime_io_err_t slime_io_v1_fs_sync_dir(slime_io_v1_fs_t *fs, const char *rel_dir);
slime_io_err_t slime_io_v1_fs_remove(slime_io_v1_fs_t *fs, const char *rel_path);
slime_io_err_t slime_io_v1_fs_mkdir_all(slime_io_v1_fs_t *fs, const char *rel_dir);
slime_io_err_t slime_io_v1_fs_read_dir(
    slime_io_v1_fs_t *fs,
    const char *rel_dir,
    char ***out_names,
    size_t *out_count);

/* --- Grant-enforced TCP Net (separate object file slime_net_v1.c) --- */
slime_io_err_t slime_net_v1_create_denied(slime_net_v1_t **out_net);
slime_io_err_t slime_net_v1_create_loopback(size_t max_connections, slime_net_v1_t **out_net);
/* Parses comma-separated grant rules:
 *   loopback | 127.0.0.1:PORT | listen:IP:PORT|* | connect:HOST_OR_IP:PORT|*
 * Fails closed with SLIME_IO_ERR_INVALID_INPUT if empty or any rule is malformed. */
slime_io_err_t slime_net_v1_create_with_grant(
    const char *grant_spec,
    size_t max_connections,
    slime_net_v1_t **out_net);
/* Dynamic growable slot tables starting at initial_cap (0 => 256) and growing
 * as resources allow up to hard_cap (0 => unbounded up to OS fd/memory limits). */
slime_io_err_t slime_net_v1_create_with_grant_dynamic(
    const char *grant_spec,
    size_t initial_cap,
    size_t hard_cap,
    slime_net_v1_t **out_net);
size_t slime_net_v1_stream_capacity(const slime_net_v1_t *net);
void slime_net_v1_destroy(slime_net_v1_t *net);
/* Optional cooperative wait hook invoked by tcp_accept/connect/read/write/poll_ready.
 * Return: 0 ready, -2 timed out/cancelled, -1 error, 1 unhandled (fall back to poll(2)). */
typedef int (*slime_net_wait_fn)(int fd, short events, uint64_t deadline_ns, short *out_revents);
typedef int (*slime_net_wait_closing_fn)(
    int fd, short events, uint64_t deadline_ns, short *out_revents, const void *closing);
typedef void (*slime_net_cancel_fd_fn)(int fd);
typedef int (*slime_net_blocking_fn)(
    int (*fn)(void *ctx), void *ctx, void (*destroy)(void *ctx), uint64_t deadline_ns, int *out_rc);
struct sockaddr_storage;
typedef int (*slime_net_dns_fn)(
    const char *host, uint16_t port, struct sockaddr_storage **out_addrs, size_t *out_count);
typedef int (*slime_net_signal_wake_fn)(void);
void slime_net_v1_set_wait_hook(slime_net_wait_fn hook);
void slime_net_v1_set_wait_closing_hook(slime_net_wait_closing_fn hook);
void slime_net_v1_set_cancel_fd_hook(slime_net_cancel_fd_fn hook);
void slime_net_v1_set_blocking_hook(slime_net_blocking_fn hook);
void slime_net_v1_set_dns_hook(slime_net_dns_fn hook);
void slime_net_v1_set_signal_wake_hook(slime_net_signal_wake_fn hook);
void slime_net_v1_set_signal_wake_fd(int fd);
/* Optional cooperative multi-descriptor wait hook used by Net.wait when the
 * shared reactor cannot park the calling task. Return: 0 ready (out_revents
 * filled), -2 timed out/cancelled, -1 error, 1 unhandled (fall back to poll(2)). */
typedef int (*slime_net_wait_many_fn)(const int *fds, const short *events,
                                      short *out_revents, size_t count,
                                      uint64_t deadline_ns);
typedef int (*slime_net_wait_many_closing_fn)(const int *fds, const short *events,
                                              short *out_revents, size_t count,
                                              uint64_t deadline_ns, const void *closing);
void slime_net_v1_set_wait_many_hook(slime_net_wait_many_fn hook);
void slime_net_v1_set_wait_many_closing_hook(slime_net_wait_many_closing_fn hook);
size_t slime_net_v1_live_listeners(const slime_net_v1_t *net);
size_t slime_net_v1_live_streams(const slime_net_v1_t *net);

slime_io_err_t slime_net_v1_tcp_listen(
    slime_net_v1_t *net,
    slime_sockaddr_t addr,
    uint64_t *out_listener,
    slime_sockaddr_t *out_bound);
slime_io_err_t slime_net_v1_tcp_listen_addr(
    slime_net_v1_t *net,
    const char *addr_str,
    size_t addr_len,
    uint64_t *out_listener,
    slime_sockaddr_t *out_bound);
slime_io_err_t slime_net_v1_tcp_local_addr(const slime_net_v1_t *net, uint64_t listener, slime_sockaddr_t *out_addr);
slime_io_err_t slime_net_v1_tcp_peer_addr(const slime_net_v1_t *net, uint64_t stream, slime_sockaddr_t *out_addr);
/* For accept/connect/read/write/poll_ready: deadline_ns == 0 means non-blocking
 * (returns SLIME_IO_ERR_WOULD_BLOCK immediately); UINT64_MAX means wait indefinitely. */
slime_io_err_t slime_net_v1_tcp_accept(
    slime_net_v1_t *net,
    uint64_t listener,
    uint64_t deadline_ns,
    uint64_t *out_stream,
    slime_sockaddr_t *out_peer);
slime_io_err_t slime_net_v1_tcp_connect(
    slime_net_v1_t *net,
    slime_sockaddr_t addr,
    uint64_t deadline_ns,
    uint64_t *out_stream);
slime_io_err_t slime_net_v1_tcp_connect_host(
    slime_net_v1_t *net,
    const char *host,
    size_t host_len,
    uint32_t port,
    uint64_t deadline_ns,
    uint64_t *out_stream);
/* Two-phase connect: absolute dns_deadline_ns, then relative connect_timeout_ns after DNS. */
slime_io_err_t slime_net_v1_tcp_connect_host_phased(
    slime_net_v1_t *net, const char *host, size_t host_len, uint32_t port,
    uint64_t dns_deadline_ns, uint64_t connect_timeout_ns, uint64_t *out_stream);
slime_io_err_t slime_net_v1_resolve_host(
    slime_net_v1_t *net, const char *host, size_t host_len, slime_sockaddr_t *out_addr);
slime_io_err_t slime_net_v1_tcp_read(
    slime_net_v1_t *net,
    uint64_t stream,
    uint8_t *buf,
    size_t cap,
    uint64_t deadline_ns,
    size_t *out_read);
slime_io_err_t slime_net_v1_tcp_write(
    slime_net_v1_t *net,
    uint64_t stream,
    const uint8_t *buf,
    size_t len,
    uint64_t deadline_ns,
    size_t *out_written);
slime_io_err_t slime_net_v1_tcp_poll_ready(
    slime_net_v1_t *net,
    uint64_t stream,
    uint32_t interest,
    uint64_t deadline_ns,
    uint32_t *out_events);
slime_io_err_t slime_net_v1_tcp_shutdown_write(slime_net_v1_t *net, uint64_t stream);
slime_io_err_t slime_net_v1_tcp_reset(slime_net_v1_t *net, uint64_t stream);
slime_io_err_t slime_net_v1_tcp_close(slime_net_v1_t *net, uint64_t stream);
slime_io_err_t slime_net_v1_listener_close(slime_net_v1_t *net, uint64_t listener);

/* Multiplexed reactor wait for Net.wait (listener + conns + optional channel + deadline). */
#define SLIME_WAIT_VISITOR 0u
#define SLIME_WAIT_READY   1u
#define SLIME_WAIT_MESSAGE 2u
#define SLIME_WAIT_TIME_UP 3u

typedef struct {
    void *chan;
    int (*wake_fd)(void *chan);
    void (*wake_arm)(void *chan);
    void (*wake_disarm)(void *chan);
    int (*try_recv)(void *chan, void *out_msg);
} slime_wait_chan_t;

slime_io_err_t slime_net_v1_wait(
    slime_net_v1_t *net,
    uint64_t listener,
    const uint64_t *conns,
    size_t conn_count,
    const slime_wait_chan_t *chan,
    uint64_t deadline_ns,
    uint32_t *out_kind,
    uint64_t *out_stream,
    uint64_t *out_ready_indices,
    size_t ready_cap,
    size_t *out_ready_count,
    void *out_msg);
/* Non-blocking Net.wait probe for stackless tasks: returns immediately with
 * *out_ready_flag=1 if listener or any stream is ready, or exports OS fds+events. */
slime_io_err_t slime_net_v1_wait_probe(
    slime_net_v1_t *net,
    uint64_t listener,
    const uint64_t *conns,
    size_t conn_count,
    uint32_t *out_kind,
    uint64_t *out_stream,
    uint64_t *out_ready_indices,
    size_t ready_cap,
    size_t *out_ready_count,
    int *out_fds,
    short *out_events,
    size_t fds_cap,
    size_t *out_fd_count,
    int *out_ready_flag);

#ifdef __cplusplus
}
#endif
