/*
 * Versioned v0.0.7 C11 grant-enforced TCP Net ABI (`slime_net_v1_*`).
 *
 * Enforces narrow loopback grant, bounded connection limits, absolute monotonic
 * deadlines (`poll(2)`), half-close (`SHUT_WR`), hard reset (`SO_LINGER {1,0}`),
 * and generational logical handle IDs (never raw FDs or pointers).
 * Contains ZERO Fs/HTTP/WS/TLS symbols.
 */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include "slime_io_v1.h"

#include <errno.h>
#include <fcntl.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <poll.h>
#include <pthread.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <time.h>
#include <unistd.h>

static uint64_t net_now_ns(void) {
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) return 0;
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}

static slime_io_err_t map_net_errno(int e) {
    switch (e) {
        case EACCES:
        case EPERM: return SLIME_IO_ERR_PERMISSION_DENIED;
        case EAGAIN:
#if EWOULDBLOCK != EAGAIN
        case EWOULDBLOCK:
#endif
            return SLIME_IO_ERR_WOULD_BLOCK;
        case ECONNREFUSED: return SLIME_IO_ERR_CONN_REFUSED;
        case ECONNRESET:
        case EPIPE: return SLIME_IO_ERR_CONN_RESET;
        case ETIMEDOUT: return SLIME_IO_ERR_TIMED_OUT;
        case EINVAL: return SLIME_IO_ERR_INVALID_INPUT;
        case EMFILE:
        case ENFILE: return SLIME_IO_ERR_LIMIT_EXCEEDED;
        default: return SLIME_IO_ERR_IO;
    }
}

static int is_loopback(slime_sockaddr_t a) {
    return a.ip[0] == 127 && a.ip[1] == 0 && a.ip[2] == 0 && a.ip[3] == 1;
}

static int set_nonblock(int fd) {
    int flags = fcntl(fd, F_GETFL, 0);
    if (flags < 0) return -1;
    return fcntl(fd, F_SETFL, flags | O_NONBLOCK);
}

static void disable_sigpipe(int fd) {
#ifdef SO_NOSIGPIPE
    int one = 1;
    (void)setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &one, (socklen_t)sizeof(one));
#else
    (void)fd;
#endif
}

static void to_sin(slime_sockaddr_t a, struct sockaddr_in *sin) {
    memset(sin, 0, sizeof(*sin));
    sin->sin_family = AF_INET;
    sin->sin_port = htons(a.port);
    memcpy(&sin->sin_addr.s_addr, a.ip, 4);
}

static slime_sockaddr_t from_sin(const struct sockaddr_in *sin) {
    slime_sockaddr_t a;
    memcpy(a.ip, &sin->sin_addr.s_addr, 4);
    a.port = ntohs(sin->sin_port);
    return a;
}

typedef struct {
    int used;
    int exhausted;
    uint32_t gen;
    int fd;
    int write_closed;
} net_slot_t;

struct slime_net_v1 {
    pthread_mutex_t mu;
    int granted;
    int loopback_only;
    size_t max_conns;
    size_t live_listeners;
    size_t live_streams;
    net_slot_t *listeners;
    net_slot_t *streams;
};

static net_slot_t *lookup_net(net_slot_t *arr, size_t cap, uint64_t handle) {
    if (!arr || !slime_handle_valid(handle)) return NULL;
    uint32_t slot = slime_handle_slot(handle);
    if (slot > cap) return NULL;
    net_slot_t *s = &arr[slot - 1u];
    if (!s->used || s->exhausted || s->gen != slime_handle_gen(handle)) return NULL;
    return s;
}

static const net_slot_t *lookup_net_const(const net_slot_t *arr, size_t cap, uint64_t handle) {
    if (!arr || !slime_handle_valid(handle)) return NULL;
    uint32_t slot = slime_handle_slot(handle);
    if (slot > cap) return NULL;
    const net_slot_t *s = &arr[slot - 1u];
    if (!s->used || s->exhausted || s->gen != slime_handle_gen(handle)) return NULL;
    return s;
}

static int alloc_net_slot(net_slot_t *arr, size_t cap, int fd, uint64_t *out_handle) {
    for (size_t i = 0; i < cap; i++) {
        if (!arr[i].used && !arr[i].exhausted) {
            if (arr[i].gen == 0) arr[i].gen = 1;
            arr[i].used = 1;
            arr[i].fd = fd;
            arr[i].write_closed = 0;
            *out_handle = slime_handle_pack((uint32_t)(i + 1), arr[i].gen);
            return 1;
        }
    }
    return 0;
}

static int wait_fd(int fd, short events, uint64_t deadline_ns, short *out_revents) {
    for (;;) {
        int timeout_ms = -1;
        if (deadline_ns == 0) {
            timeout_ms = 0;
        } else if (deadline_ns != UINT64_MAX) {
            uint64_t now = net_now_ns();
            if (now >= deadline_ns) return -2; /* timed out */
            uint64_t rem_ms = (deadline_ns - now + 999999ULL) / 1000000ULL;
            timeout_ms = (rem_ms > 60000ULL) ? 60000 : (int)rem_ms;
        }
        struct pollfd pfd;
        pfd.fd = fd;
        pfd.events = events;
        pfd.revents = 0;
        int rc = poll(&pfd, 1, timeout_ms);
        if (rc < 0) {
            if (errno == EINTR) continue;
            return -1;
        }
        if (rc == 0) {
            if (deadline_ns == 0 || (deadline_ns != UINT64_MAX && net_now_ns() >= deadline_ns)) return -2;
            continue;
        }
        if (out_revents) *out_revents = pfd.revents;
        return 0;
    }
}

slime_io_err_t slime_net_v1_create_denied(slime_net_v1_t **out_net) {
    if (!out_net) return SLIME_IO_ERR_INVALID_INPUT;
    slime_net_v1_t *n = (slime_net_v1_t *)calloc(1, sizeof(*n));
    if (!n) return SLIME_IO_ERR_OTHER;
    if (pthread_mutex_init(&n->mu, NULL) != 0) { free(n); return SLIME_IO_ERR_OTHER; }
    *out_net = n;
    return SLIME_IO_OK;
}

slime_io_err_t slime_net_v1_create_loopback(size_t max_connections, slime_net_v1_t **out_net) {
    if (!out_net || max_connections == 0) return SLIME_IO_ERR_INVALID_INPUT;
    slime_net_v1_t *n = (slime_net_v1_t *)calloc(1, sizeof(*n));
    if (!n) return SLIME_IO_ERR_OTHER;
    n->listeners = (net_slot_t *)calloc(max_connections, sizeof(net_slot_t));
    n->streams = (net_slot_t *)calloc(max_connections, sizeof(net_slot_t));
    if (!n->listeners || !n->streams) {
        free(n->listeners);
        free(n->streams);
        free(n);
        return SLIME_IO_ERR_OTHER;
    }
    if (pthread_mutex_init(&n->mu, NULL) != 0) {
        free(n->listeners);
        free(n->streams);
        free(n);
        return SLIME_IO_ERR_OTHER;
    }
    n->granted = 1;
    n->loopback_only = 1;
    n->max_conns = max_connections;
    *out_net = n;
    return SLIME_IO_OK;
}

void slime_net_v1_destroy(slime_net_v1_t *net) {
    if (!net) return;
    if (net->listeners) {
        for (size_t i = 0; i < net->max_conns; i++) {
            if (net->listeners[i].used && net->listeners[i].fd >= 0) close(net->listeners[i].fd);
        }
        free(net->listeners);
    }
    if (net->streams) {
        for (size_t i = 0; i < net->max_conns; i++) {
            if (net->streams[i].used && net->streams[i].fd >= 0) close(net->streams[i].fd);
        }
        free(net->streams);
    }
    pthread_mutex_destroy(&net->mu);
    free(net);
}

size_t slime_net_v1_live_listeners(const slime_net_v1_t *net) {
    if (!net) return 0;
    pthread_mutex_lock(&((slime_net_v1_t *)net)->mu);
    size_t n = net->live_listeners;
    pthread_mutex_unlock(&((slime_net_v1_t *)net)->mu);
    return n;
}

size_t slime_net_v1_live_streams(const slime_net_v1_t *net) {
    if (!net) return 0;
    pthread_mutex_lock(&((slime_net_v1_t *)net)->mu);
    size_t n = net->live_streams;
    pthread_mutex_unlock(&((slime_net_v1_t *)net)->mu);
    return n;
}

/* C-internal FD lookup used solely by slime_cap_tls.c (never exposed to Slime source). */
int slime_net_v1_internal_stream_fd(slime_net_v1_t *net, uint64_t stream) {
    if (!net) return -1;
    pthread_mutex_lock(&net->mu);
    net_slot_t *s = lookup_net(net->streams, net->max_conns, stream);
    int fd = s ? s->fd : -1;
    pthread_mutex_unlock(&net->mu);
    return fd;
}

slime_io_err_t slime_net_v1_tcp_listen(
    slime_net_v1_t *net,
    slime_sockaddr_t addr,
    uint64_t *out_listener,
    slime_sockaddr_t *out_bound) {
    if (!net || !out_listener) return SLIME_IO_ERR_INVALID_INPUT;
    if (!net->granted || (net->loopback_only && !is_loopback(addr))) return SLIME_IO_ERR_PERMISSION_DENIED;
    pthread_mutex_lock(&net->mu);
    int full = (net->live_listeners >= net->max_conns);
    pthread_mutex_unlock(&net->mu);
    if (full) return SLIME_IO_ERR_LIMIT_EXCEEDED;
    int fd = socket(AF_INET, SOCK_STREAM, 0);
    if (fd < 0) return map_net_errno(errno);
    int yes = 1;
    (void)setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &yes, (socklen_t)sizeof(yes));
    disable_sigpipe(fd);
    struct sockaddr_in sin;
    to_sin(addr, &sin);
    if (bind(fd, (struct sockaddr *)&sin, sizeof(sin)) != 0 || listen(fd, 256) != 0 || set_nonblock(fd) != 0) {
        int e = errno;
        close(fd);
        return map_net_errno(e);
    }
    socklen_t slen = sizeof(sin);
    if (getsockname(fd, (struct sockaddr *)&sin, &slen) == 0 && out_bound) {
        *out_bound = from_sin(&sin);
    }
    pthread_mutex_lock(&net->mu);
    if (net->live_listeners >= net->max_conns || !alloc_net_slot(net->listeners, net->max_conns, fd, out_listener)) {
        pthread_mutex_unlock(&net->mu);
        close(fd);
        return SLIME_IO_ERR_LIMIT_EXCEEDED;
    }
    net->live_listeners++;
    pthread_mutex_unlock(&net->mu);
    return SLIME_IO_OK;
}

slime_io_err_t slime_net_v1_tcp_local_addr(
    const slime_net_v1_t *net,
    uint64_t listener,
    slime_sockaddr_t *out_addr) {
    if (!net || !out_addr) return SLIME_IO_ERR_INVALID_INPUT;
    pthread_mutex_lock(&((slime_net_v1_t *)net)->mu);
    const net_slot_t *l = lookup_net_const(net->listeners, net->max_conns, listener);
    int fd = l ? l->fd : -1;
    pthread_mutex_unlock(&((slime_net_v1_t *)net)->mu);
    if (fd < 0) return SLIME_IO_ERR_STALE_HANDLE;
    struct sockaddr_in sin;
    socklen_t slen = sizeof(sin);
    if (getsockname(fd, (struct sockaddr *)&sin, &slen) != 0) return map_net_errno(errno);
    *out_addr = from_sin(&sin);
    return SLIME_IO_OK;
}

slime_io_err_t slime_net_v1_tcp_accept(
    slime_net_v1_t *net,
    uint64_t listener,
    uint64_t deadline_ns,
    uint64_t *out_stream,
    slime_sockaddr_t *out_peer) {
    if (!net || !out_stream) return SLIME_IO_ERR_INVALID_INPUT;
    pthread_mutex_lock(&net->mu);
    net_slot_t *l = lookup_net(net->listeners, net->max_conns, listener);
    int lfd = l ? l->fd : -1;
    int full = (net->live_streams >= net->max_conns);
    pthread_mutex_unlock(&net->mu);
    if (lfd < 0) return SLIME_IO_ERR_STALE_HANDLE;
    if (full) return SLIME_IO_ERR_LIMIT_EXCEEDED;
    unsigned retries = 0;
    for (;;) {
        struct sockaddr_in sin;
        socklen_t slen = sizeof(sin);
        int fd = accept(lfd, (struct sockaddr *)&sin, &slen);
        if (fd >= 0) {
            int yes = 1;
            disable_sigpipe(fd);
            (void)setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, &yes, (socklen_t)sizeof(yes));
            if (set_nonblock(fd) != 0) { int e = errno; close(fd); return map_net_errno(e); }
            pthread_mutex_lock(&net->mu);
            if (net->live_streams >= net->max_conns || !alloc_net_slot(net->streams, net->max_conns, fd, out_stream)) {
                pthread_mutex_unlock(&net->mu);
                close(fd);
                return SLIME_IO_ERR_LIMIT_EXCEEDED;
            }
            net->live_streams++;
            pthread_mutex_unlock(&net->mu);
            if (out_peer) *out_peer = from_sin(&sin);
            return SLIME_IO_OK;
        }
        int e = errno;
        if (e == EINTR || e == ECONNABORTED
#ifdef EPROTO
            || e == EPROTO
#endif
        ) {
            if (deadline_ns == 0) {
                if (++retries >= 32u) return SLIME_IO_ERR_WOULD_BLOCK;
            } else if (deadline_ns != UINT64_MAX && net_now_ns() >= deadline_ns) {
                return SLIME_IO_ERR_TIMED_OUT;
            }
            continue;
        }
        if (e != EAGAIN && e != EWOULDBLOCK) return map_net_errno(e);
        if (deadline_ns == 0) return SLIME_IO_ERR_WOULD_BLOCK;
        int w = wait_fd(lfd, POLLIN, deadline_ns, NULL);
        if (w == -2) return SLIME_IO_ERR_TIMED_OUT;
        if (w < 0) return map_net_errno(errno);
    }
}

slime_io_err_t slime_net_v1_tcp_connect(
    slime_net_v1_t *net,
    slime_sockaddr_t addr,
    uint64_t deadline_ns,
    uint64_t *out_stream) {
    if (!net || !out_stream) return SLIME_IO_ERR_INVALID_INPUT;
    if (!net->granted || (net->loopback_only && !is_loopback(addr))) return SLIME_IO_ERR_PERMISSION_DENIED;
    pthread_mutex_lock(&net->mu);
    int full = (net->live_streams >= net->max_conns);
    pthread_mutex_unlock(&net->mu);
    if (full) return SLIME_IO_ERR_LIMIT_EXCEEDED;
    int fd = socket(AF_INET, SOCK_STREAM, 0);
    if (fd < 0) return map_net_errno(errno);
    disable_sigpipe(fd);
    int yes = 1;
    (void)setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, &yes, (socklen_t)sizeof(yes));
    if (set_nonblock(fd) != 0) { int e = errno; close(fd); return map_net_errno(e); }
    struct sockaddr_in sin;
    to_sin(addr, &sin);
    if (connect(fd, (struct sockaddr *)&sin, sizeof(sin)) != 0) {
        if (errno != EINPROGRESS) {
            int e = errno;
            close(fd);
            return map_net_errno(e);
        }
        if (deadline_ns == 0) {
            close(fd);
            return SLIME_IO_ERR_WOULD_BLOCK;
        }
        int w = wait_fd(fd, POLLOUT, deadline_ns, NULL);
        if (w == -2) { close(fd); return SLIME_IO_ERR_TIMED_OUT; }
        if (w < 0) { int e = errno; close(fd); return map_net_errno(e); }
        int so_err = 0;
        socklen_t elen = sizeof(so_err);
        if (getsockopt(fd, SOL_SOCKET, SO_ERROR, &so_err, &elen) != 0 || so_err != 0) {
            close(fd);
            return map_net_errno(so_err ? so_err : errno);
        }
    }
    pthread_mutex_lock(&net->mu);
    if (net->live_streams >= net->max_conns || !alloc_net_slot(net->streams, net->max_conns, fd, out_stream)) {
        pthread_mutex_unlock(&net->mu);
        close(fd);
        return SLIME_IO_ERR_LIMIT_EXCEEDED;
    }
    net->live_streams++;
    pthread_mutex_unlock(&net->mu);
    return SLIME_IO_OK;
}

slime_io_err_t slime_net_v1_tcp_read(
    slime_net_v1_t *net,
    uint64_t stream,
    uint8_t *buf,
    size_t cap,
    uint64_t deadline_ns,
    size_t *out_read) {
    if (!net || !out_read || (cap > 0 && !buf)) return SLIME_IO_ERR_INVALID_INPUT;
    pthread_mutex_lock(&net->mu);
    net_slot_t *s = lookup_net(net->streams, net->max_conns, stream);
    int fd = s ? s->fd : -1;
    pthread_mutex_unlock(&net->mu);
    if (fd < 0) return SLIME_IO_ERR_STALE_HANDLE;
    for (;;) {
        ssize_t n = recv(fd, buf, cap, 0);
        if (n >= 0) { *out_read = (size_t)n; return SLIME_IO_OK; }
        int e = errno;
        if (e == EINTR) continue;
        if (e != EAGAIN && e != EWOULDBLOCK) return map_net_errno(e);
        if (deadline_ns == 0) return SLIME_IO_ERR_WOULD_BLOCK;
        int w = wait_fd(fd, POLLIN, deadline_ns, NULL);
        if (w == -2) return SLIME_IO_ERR_TIMED_OUT;
        if (w < 0) return map_net_errno(errno);
    }
}

slime_io_err_t slime_net_v1_tcp_write(
    slime_net_v1_t *net,
    uint64_t stream,
    const uint8_t *buf,
    size_t len,
    uint64_t deadline_ns,
    size_t *out_written) {
    if (!net || !out_written || (len > 0 && !buf)) return SLIME_IO_ERR_INVALID_INPUT;
    pthread_mutex_lock(&net->mu);
    net_slot_t *s = lookup_net(net->streams, net->max_conns, stream);
    int fd = s ? s->fd : -1;
    int wclosed = s ? s->write_closed : 0;
    pthread_mutex_unlock(&net->mu);
    if (fd < 0) return SLIME_IO_ERR_STALE_HANDLE;
    if (wclosed) return SLIME_IO_ERR_CLOSED;
    int flags = 0;
#ifdef MSG_NOSIGNAL
    flags = MSG_NOSIGNAL;
#endif
    for (;;) {
        ssize_t n = send(fd, buf, len, flags);
        if (n >= 0) { *out_written = (size_t)n; return SLIME_IO_OK; }
        int e = errno;
        if (e == EINTR) continue;
        if (e != EAGAIN && e != EWOULDBLOCK) return map_net_errno(e);
        if (deadline_ns == 0) return SLIME_IO_ERR_WOULD_BLOCK;
        int w = wait_fd(fd, POLLOUT, deadline_ns, NULL);
        if (w == -2) return SLIME_IO_ERR_TIMED_OUT;
        if (w < 0) return map_net_errno(errno);
    }
}

slime_io_err_t slime_net_v1_tcp_poll_ready(
    slime_net_v1_t *net,
    uint64_t stream,
    uint32_t interest,
    uint64_t deadline_ns,
    uint32_t *out_events) {
    if (!net || !out_events) return SLIME_IO_ERR_INVALID_INPUT;
    pthread_mutex_lock(&net->mu);
    net_slot_t *s = lookup_net(net->streams, net->max_conns, stream);
    int fd = s ? s->fd : -1;
    pthread_mutex_unlock(&net->mu);
    if (fd < 0) return SLIME_IO_ERR_STALE_HANDLE;
    short pe = 0;
    if (interest & (SLIME_READY_READ | SLIME_READY_HUP)) pe |= POLLIN;
    if (interest & SLIME_READY_WRITE) pe |= POLLOUT;
    short rev = 0;
    int w = wait_fd(fd, pe, deadline_ns, &rev);
    if (w == -2) return SLIME_IO_ERR_TIMED_OUT;
    if (w < 0) return map_net_errno(errno);
    uint32_t out = 0;
    if (rev & POLLIN) out |= SLIME_READY_READ;
    if (rev & POLLOUT) out |= SLIME_READY_WRITE;
    if (rev & POLLHUP) out |= SLIME_READY_HUP;
    if (rev & (POLLERR | POLLNVAL)) out |= SLIME_READY_ERROR;
    *out_events = out;
    return SLIME_IO_OK;
}

slime_io_err_t slime_net_v1_tcp_shutdown_write(slime_net_v1_t *net, uint64_t stream) {
    if (!net) return SLIME_IO_ERR_INVALID_INPUT;
    pthread_mutex_lock(&net->mu);
    net_slot_t *s = lookup_net(net->streams, net->max_conns, stream);
    if (!s) {
        pthread_mutex_unlock(&net->mu);
        return SLIME_IO_ERR_STALE_HANDLE;
    }
    int fd = s->fd;
    s->write_closed = 1;
    pthread_mutex_unlock(&net->mu);
    return (shutdown(fd, SHUT_WR) == 0) ? SLIME_IO_OK : map_net_errno(errno);
}

slime_io_err_t slime_net_v1_tcp_reset(slime_net_v1_t *net, uint64_t stream) {
    if (!net) return SLIME_IO_ERR_INVALID_INPUT;
    pthread_mutex_lock(&net->mu);
    net_slot_t *s = lookup_net(net->streams, net->max_conns, stream);
    if (!s) {
        pthread_mutex_unlock(&net->mu);
        return SLIME_IO_ERR_STALE_HANDLE;
    }
    struct linger lin;
    lin.l_onoff = 1;
    lin.l_linger = 0;
    (void)setsockopt(s->fd, SOL_SOCKET, SO_LINGER, &lin, (socklen_t)sizeof(lin));
    int fd = s->fd;
    s->fd = -1;
    s->used = 0;
    if (s->gen == UINT32_MAX) s->exhausted = 1;
    else s->gen++;
    net->live_streams--;
    pthread_mutex_unlock(&net->mu);
    return (close(fd) == 0) ? SLIME_IO_OK : map_net_errno(errno);
}

slime_io_err_t slime_net_v1_tcp_close(slime_net_v1_t *net, uint64_t stream) {
    if (!net) return SLIME_IO_ERR_INVALID_INPUT;
    pthread_mutex_lock(&net->mu);
    net_slot_t *s = lookup_net(net->streams, net->max_conns, stream);
    if (!s) {
        pthread_mutex_unlock(&net->mu);
        return SLIME_IO_ERR_STALE_HANDLE;
    }
    int fd = s->fd;
    s->fd = -1;
    s->used = 0;
    if (s->gen == UINT32_MAX) s->exhausted = 1;
    else s->gen++;
    net->live_streams--;
    pthread_mutex_unlock(&net->mu);
    return (close(fd) == 0) ? SLIME_IO_OK : map_net_errno(errno);
}

slime_io_err_t slime_net_v1_listener_close(slime_net_v1_t *net, uint64_t listener) {
    if (!net) return SLIME_IO_ERR_INVALID_INPUT;
    pthread_mutex_lock(&net->mu);
    net_slot_t *l = lookup_net(net->listeners, net->max_conns, listener);
    if (!l) {
        pthread_mutex_unlock(&net->mu);
        return SLIME_IO_ERR_STALE_HANDLE;
    }
    int fd = l->fd;
    l->fd = -1;
    l->used = 0;
    if (l->gen == UINT32_MAX) l->exhausted = 1;
    else l->gen++;
    net->live_listeners--;
    pthread_mutex_unlock(&net->mu);
    return (close(fd) == 0) ? SLIME_IO_OK : map_net_errno(errno);
}
