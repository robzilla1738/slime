#if defined(_WIN32) && defined(_MSC_VER)
#include "slime_win32.h"
#endif
/*
 * Generic C11 grant-enforced TCP Net capability bridge matching `contracts/v007_ops.toml`
 * plus IPv6/hostname extensions (`tcp_listen_addr`, `tcp_connect_host`).
 * Ambient networking is DENIED by default unless `SLIME_GRANT_NET` contains valid
 * comma-separated rules:
 *   loopback | 127.0.0.1:PORT | listen:IP:PORT|* | connect:HOST_OR_IP:PORT|*
 * Zero Fs, Store, TLS, or Recorder dependencies.
 */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include "slime_io_v1.h"

#include <pthread.h>
#include <stdatomic.h>
#include <stdlib.h>
#include <string.h>

#ifdef SLIME_STORE_RECORDING
extern _Atomic uint8_t slime_record_enabled;
extern void slime_runtime_record_net_accept(uint64_t handle);
extern void slime_runtime_record_net_read(uint64_t handle, const uint8_t *buf, size_t n);
extern void slime_runtime_record_net_write(uint64_t handle, const uint8_t *buf, size_t n);
extern void slime_runtime_record_net_close(uint64_t handle);
#endif

#ifdef SLIME_HAS_TASKS
extern int slime_task_wait_fd(int fd, short events, uint64_t deadline_ns, short *out_revents);
extern int slime_task_wait_fd_closing(
    int fd, short events, uint64_t deadline_ns, short *out_revents, const void *closing);
extern int slime_task_wait_fds(const int *fds, const short *events, short *out_revents,
                               size_t count, uint64_t deadline_ns);
extern int slime_task_wait_fds_closing(const int *fds, const short *events, short *out_revents,
                                       size_t count, uint64_t deadline_ns, const void *closing);
extern void slime_task_cancel_fd(int fd);
extern int slime_task_run_blocking_current(
    int (*fn)(void *ctx), void *ctx, void (*destroy)(void *ctx), uint64_t deadline_ns, int *out_rc);
#endif

static slime_net_v1_t *s_net = NULL;
static pthread_once_t s_net_once = PTHREAD_ONCE_INIT;

static void init_net(void) {
#ifdef SLIME_HAS_TASKS
    slime_net_v1_set_wait_hook(slime_task_wait_fd);
    slime_net_v1_set_wait_closing_hook(slime_task_wait_fd_closing);
    slime_net_v1_set_wait_many_hook(slime_task_wait_fds);
    slime_net_v1_set_wait_many_closing_hook(slime_task_wait_fds_closing);
    slime_net_v1_set_cancel_fd_hook(slime_task_cancel_fd);
    slime_net_v1_set_blocking_hook(slime_task_run_blocking_current);
#endif
    const char *grant = getenv("SLIME_GRANT_NET");
    size_t hard_cap = 0u;
    const char *max_env = getenv("SLIME_NET_MAX_CONNS");
    if (max_env && max_env[0] != '\0') {
        size_t parsed = 0u;
        int valid = 1;
        for (const char *p = max_env; *p; p++) {
            if (*p < '0' || *p > '9') { valid = 0; break; }
            if (parsed > (SIZE_MAX - (size_t)(*p - '0')) / 10u) { valid = 0; break; }
            parsed = parsed * 10u + (size_t)(*p - '0');
        }
        if (valid) hard_cap = parsed;
    }
    if (grant && grant[0] != '\0'
        && slime_net_v1_create_with_grant_dynamic(grant, 256u, hard_cap, &s_net) == SLIME_IO_OK) {
        return;
    }
    (void)slime_net_v1_create_denied(&s_net);
}

static slime_net_v1_t *cap_net(void) {
    (void)pthread_once(&s_net_once, init_net);
    return s_net;
}

static slime_sockaddr_t unpack_addr(uint32_t ip_be, uint32_t port) {
    slime_sockaddr_t a;
    a.ip[0] = (uint8_t)((ip_be >> 24) & 0xffu);
    a.ip[1] = (uint8_t)((ip_be >> 16) & 0xffu);
    a.ip[2] = (uint8_t)((ip_be >> 8) & 0xffu);
    a.ip[3] = (uint8_t)(ip_be & 0xffu);
    a.port = (uint16_t)(port & 0xffffu);
    return a;
}

static void pack_addr(slime_sockaddr_t a, uint32_t out[2]) {
    if (!out) return;
    out[0] = ((uint32_t)a.ip[0] << 24) | ((uint32_t)a.ip[1] << 16)
           | ((uint32_t)a.ip[2] << 8) | (uint32_t)a.ip[3];
    out[1] = (uint32_t)a.port;
}

uint32_t slime_cap_net_tcp_listen(uint32_t ip_be, uint32_t port, uint64_t *out_h) {
    if (port > 65535u) return (uint32_t)SLIME_IO_ERR_PERMISSION_DENIED;
    slime_sockaddr_t bound = {0}; return (uint32_t)slime_net_v1_tcp_listen(cap_net(), unpack_addr(ip_be, port), out_h, &bound);
}
uint32_t slime_cap_net_tcp_listen_addr(const uint8_t *addr, uint64_t len, uint64_t *out_h) {
    slime_sockaddr_t bound = {0}; return (uint32_t)slime_net_v1_tcp_listen_addr(cap_net(), (const char *)addr, (size_t)len, out_h, &bound);
}
uint32_t slime_cap_net_tcp_connect(uint32_t ip_be, uint32_t port, uint64_t dl, uint64_t *out_h) {
    if (port > 65535u) return (uint32_t)SLIME_IO_ERR_PERMISSION_DENIED;
    return (uint32_t)slime_net_v1_tcp_connect(cap_net(), unpack_addr(ip_be, port), dl, out_h);
}
uint32_t slime_cap_net_tcp_connect_host(const uint8_t *host, uint64_t host_len, uint32_t port, uint64_t dl, uint64_t *out_h) {
    return (uint32_t)slime_net_v1_tcp_connect_host(cap_net(), (const char *)host, (size_t)host_len, port, dl, out_h);
}
uint32_t slime_cap_net_tcp_connect_host_phased(const uint8_t *host, uint64_t host_len, uint32_t port, uint64_t dns_dl, uint64_t conn_timeout_ns, uint64_t *out_h) {
    return (uint32_t)slime_net_v1_tcp_connect_host_phased(cap_net(), (const char *)host, (size_t)host_len, port, dns_dl, conn_timeout_ns, out_h);
}
uint32_t slime_cap_net_resolve_host(const uint8_t *host, uint64_t host_len, uint32_t out_addr[2]) {
    if (!out_addr) return (uint32_t)SLIME_IO_ERR_INVALID_INPUT;
    slime_sockaddr_t addr = {0}; slime_io_err_t rc = slime_net_v1_resolve_host(cap_net(), (const char *)host, (size_t)host_len, &addr);
    if (rc == SLIME_IO_OK) pack_addr(addr, out_addr);
    return (uint32_t)rc;
}
uint32_t slime_cap_net_tcplistener_local_addr(uint64_t h, uint32_t out_addr[2]) {
    slime_sockaddr_t addr = {0}; slime_io_err_t rc = slime_net_v1_tcp_local_addr(cap_net(), h, &addr);
    if (rc == SLIME_IO_OK) pack_addr(addr, out_addr);
    return (uint32_t)rc;
}
uint32_t slime_cap_net_tcpstream_peer_addr(uint64_t h, uint32_t out_addr[2]) {
    if (!out_addr) return (uint32_t)SLIME_IO_ERR_INVALID_INPUT;
    slime_sockaddr_t addr = {0}; slime_io_err_t rc = slime_net_v1_tcp_peer_addr(cap_net(), h, &addr);
    if (rc == SLIME_IO_OK) pack_addr(addr, out_addr);
    return (uint32_t)rc;
}
uint32_t slime_cap_net_tcplistener_accept(uint64_t h, uint64_t dl, uint64_t *out_stream, uint32_t out_addr[2]) {
    slime_sockaddr_t peer = {0}; slime_io_err_t rc = slime_net_v1_tcp_accept(cap_net(), h, dl, out_stream, &peer);
    if (rc == SLIME_IO_OK) { pack_addr(peer, out_addr);
#ifdef SLIME_STORE_RECORDING
        if (out_stream && __builtin_expect(atomic_load_explicit(&slime_record_enabled, memory_order_relaxed) != 0, 0)) slime_runtime_record_net_accept(*out_stream);
#endif
    }
    return (uint32_t)rc;
}
uint32_t slime_cap_net_tcplistener_close(uint64_t h) { return (uint32_t)slime_net_v1_listener_close(cap_net(), h); }
uint32_t slime_cap_net_tcpstream_read(uint64_t h, uint8_t *buf, uint64_t cap, uint64_t dl, uint64_t *out_n) {
    size_t n = 0; slime_io_err_t rc = slime_net_v1_tcp_read(cap_net(), h, buf, (size_t)cap, dl, &n);
    if (out_n) *out_n = (uint64_t)n;
#ifdef SLIME_STORE_RECORDING
    /* Only a positive-length read can distinguish peer EOF from an empty buffer. */
    if (rc == SLIME_IO_OK && cap > 0u && __builtin_expect(atomic_load_explicit(&slime_record_enabled, memory_order_relaxed) != 0, 0)) slime_runtime_record_net_read(h, buf, n);
#endif
    return (uint32_t)rc;
}
uint32_t slime_cap_net_tcpstream_write(uint64_t h, const uint8_t *buf, uint64_t len, uint64_t dl, uint64_t *out_n) {
    size_t n = 0; slime_io_err_t rc = slime_net_v1_tcp_write(cap_net(), h, buf, (size_t)len, dl, &n);
    if (out_n) *out_n = (uint64_t)n;
#ifdef SLIME_STORE_RECORDING
    if (rc == SLIME_IO_OK && n > 0u && __builtin_expect(atomic_load_explicit(&slime_record_enabled, memory_order_relaxed) != 0, 0)) slime_runtime_record_net_write(h, buf, n);
#endif
    return (uint32_t)rc;
}
uint32_t slime_cap_net_tcpstream_poll_ready(uint64_t h, uint32_t interest, uint64_t dl, uint32_t *out_events) { return (uint32_t)slime_net_v1_tcp_poll_ready(cap_net(), h, interest, dl, out_events); }
uint32_t slime_cap_net_tcpstream_shutdown_write(uint64_t h) { return (uint32_t)slime_net_v1_tcp_shutdown_write(cap_net(), h); }
uint32_t slime_cap_net_tcpstream_close(uint64_t h) {
#ifdef SLIME_STORE_RECORDING
    if (__builtin_expect(atomic_load_explicit(&slime_record_enabled, memory_order_relaxed) != 0, 0)) slime_runtime_record_net_close(h);
#endif
    return (uint32_t)slime_net_v1_tcp_close(cap_net(), h);
}

extern int slime_net_v1_internal_stream_fd(slime_net_v1_t *net, uint64_t stream);
int slime_cap_net_internal_stream_fd(uint64_t h) { return slime_net_v1_internal_stream_fd(cap_net(), h); }
uint32_t slime_cap_net_wait(uint64_t listener, const uint64_t *conns, uint64_t conn_count,
    void *chan, int (*chan_wake_fd)(void *), void (*chan_wake_arm)(void *),
    void (*chan_wake_disarm)(void *), int (*chan_try_recv)(void *, void *),
    uint64_t deadline_ns, uint32_t *out_kind, uint64_t *out_stream,
    uint64_t *out_ready_indices, uint64_t ready_cap, uint64_t *out_ready_count, void *out_msg) {
    slime_wait_chan_t wchan = { chan, chan_wake_fd, chan_wake_arm, chan_wake_disarm, chan_try_recv };
    size_t ready_n = 0;
    slime_io_err_t rc = slime_net_v1_wait(cap_net(), listener, conns, (size_t)conn_count,
        (chan && chan_try_recv) ? &wchan : NULL, deadline_ns, out_kind, out_stream,
        out_ready_indices, (size_t)ready_cap, &ready_n, out_msg);
    if (out_ready_count) *out_ready_count = (uint64_t)ready_n;
#ifdef SLIME_STORE_RECORDING
    if (rc == SLIME_IO_OK && out_kind && *out_kind == SLIME_WAIT_VISITOR && out_stream &&
        __builtin_expect(atomic_load_explicit(&slime_record_enabled, memory_order_relaxed) != 0, 0)) slime_runtime_record_net_accept(*out_stream);
#endif
    return (uint32_t)rc;
}
uint32_t slime_cap_net_wait_probe(uint64_t listener, const uint64_t *conns, uint64_t conn_count,
    uint32_t *out_kind, uint64_t *out_stream, uint64_t *out_ready_indices, uint64_t ready_cap,
    uint64_t *out_ready_count, int *out_fds, short *out_events, uint64_t fds_cap,
    uint64_t *out_fd_count, int *out_ready_flag) {
    size_t rn = 0, fn = 0;
    slime_io_err_t rc = slime_net_v1_wait_probe(cap_net(), listener, conns, (size_t)conn_count,
        out_kind, out_stream, out_ready_indices, (size_t)ready_cap, &rn,
        out_fds, out_events, (size_t)fds_cap, &fn, out_ready_flag);
    if (out_ready_count) *out_ready_count = (uint64_t)rn;
    if (out_fd_count) *out_fd_count = (uint64_t)fn;
    return (uint32_t)rc;
}
