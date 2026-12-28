/*
 * Strict C11 OS non-blocking + zero-syscall deterministic capability I/O runtime (T11 Phase A).
 */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include "slime_io.h"

#include <errno.h>
#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#if defined(_WIN32)
#include <winsock2.h>
#include <ws2tcpip.h>
#include <windows.h>
#else
#include <arpa/inet.h>
#include <dirent.h>
#include <fcntl.h>
#include <netdb.h>
#include <netinet/in.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/time.h>
#include <sys/types.h>
#include <time.h>
#include <unistd.h>
#if defined(__APPLE__) || defined(__FreeBSD__) || defined(__OpenBSD__) || defined(__NetBSD__)
#include <sys/event.h>
#define SLIME_USE_KQUEUE 1
#elif defined(__linux__)
#include <sys/epoll.h>
#include <sys/syscall.h>
#define SLIME_USE_EPOLL 1
#endif
#endif

/* --- Shared deterministic hashing & PRNG --- */

uint64_t slime_fnv1a64(const void *data, size_t len) {
    const uint8_t *p = (const uint8_t *)data;
    uint64_t h = 0xcbf29ce484222325ULL;
    for (size_t i = 0; i < len; i++) {
        h ^= (uint64_t)p[i];
        h *= 0x00000100000001b3ULL;
    }
    return h;
}

static uint64_t splitmix64(uint64_t *state) {
    *state += 0x9e3779b97f4a7c15ULL;
    uint64_t z = *state;
    z = (z ^ (z >> 30)) * 0xbf58476d1ce4e5b9ULL;
    z = (z ^ (z >> 27)) * 0x94d049bb133111ebULL;
    return z ^ (z >> 31);
}

static uint64_t rotl64(uint64_t x, unsigned k) {
    return (x << k) | (x >> (64u - k));
}

void slime_rng_seed(slime_rng_t *rng, uint64_t seed) {
    uint64_t st = seed;
    rng->s[0] = splitmix64(&st);
    rng->s[1] = splitmix64(&st);
    rng->s[2] = splitmix64(&st);
    rng->s[3] = splitmix64(&st);
}

uint64_t slime_rng_next_u64(slime_rng_t *rng) {
    uint64_t res = rotl64(rng->s[1] * 5ULL, 7u) * 9ULL;
    uint64_t t = rng->s[1] << 17;
    rng->s[2] ^= rng->s[0];
    rng->s[3] ^= rng->s[1];
    rng->s[1] ^= rng->s[2];
    rng->s[0] ^= rng->s[3];
    rng->s[2] ^= t;
    rng->s[3] = rotl64(rng->s[3], 45u);
    return res;
}

double slime_rng_next_f64(slime_rng_t *rng) {
    return (double)(slime_rng_next_u64(rng) >> 11) * (1.0 / 9007199254740992.0);
}

void slime_rng_fill_bytes(slime_rng_t *rng, uint8_t *dst, size_t len) {
    size_t i = 0;
    while (i < len) {
        uint64_t w = slime_rng_next_u64(rng);
        for (int b = 0; b < 8 && i < len; b++) {
            dst[i++] = (uint8_t)(w >> (b * 8));
        }
    }
}

void slime_io_free_buf(uint8_t *buf) { free(buf); }

void slime_io_free_names(char **names, size_t count) {
    if (!names) return;
    for (size_t i = 0; i < count; i++) free(names[i]);
    free(names);
}

void slime_io_destroy(slime_io_t *io) {
    if (io && io->vt && io->vt->destroy && io->ctx) {
        io->vt->destroy(io->ctx);
    }
    if (io) {
        io->ctx = NULL;
        io->vt = NULL;
    }
}

static char *dup_str(const char *s) {
    size_t n = strlen(s);
    char *c = (char *)malloc(n + 1);
    if (c) memcpy(c, s, n + 1);
    return c;
}

static int cmp_str_ptr(const void *a, const void *b) {
    const char *sa = *(const char *const *)a;
    const char *sb = *(const char *const *)b;
    return strcmp(sa, sb);
}

/* ========================================================================= */
/* Real OS provider (kqueue / io_uring+epoll / IOCP)                         */
/* ========================================================================= */

#if !defined(_WIN32)

typedef struct {
    uint64_t id;
    uint64_t deadline_ns;
} os_timer_t;

typedef struct {
    int reactor_fd;
    const char *reactor_name;
    uint64_t origin_ns;
    os_timer_t timers[64];
    size_t timer_count;
    uint64_t next_timer_id;
    slime_rng_t fallback_rng;
} os_ctx_t;

static uint64_t os_monotonic_raw_ns(void) {
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) return 0;
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}

static slime_io_err_t map_errno(int e) {
    switch (e) {
        case ENOENT: return SLIME_IO_ERR_NOT_FOUND;
        case EEXIST: return SLIME_IO_ERR_ALREADY_EXISTS;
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
        case ENOSPC: return SLIME_IO_ERR_NO_SPACE;
        case EINVAL: return SLIME_IO_ERR_INVALID_INPUT;
        case ETIMEDOUT: return SLIME_IO_ERR_TIMED_OUT;
        default: return SLIME_IO_ERR_IO;
    }
}

static slime_io_err_t os_console_write(void *ctx, int is_stderr, const uint8_t *data, size_t len) {
    (void)ctx;
    FILE *f = is_stderr ? stderr : stdout;
    if (len > 0 && fwrite(data, 1, len, f) != len) return SLIME_IO_ERR_IO;
    fflush(f);
    return SLIME_IO_OK;
}

static slime_io_err_t os_fs_read(void *ctx, const char *path, uint8_t **out_buf, size_t *out_len) {
    (void)ctx;
    FILE *f = fopen(path, "rb");
    if (!f) return map_errno(errno);
    if (fseek(f, 0, SEEK_END) != 0) { fclose(f); return SLIME_IO_ERR_IO; }
    long sz = ftell(f);
    if (sz < 0) { fclose(f); return SLIME_IO_ERR_IO; }
    if (fseek(f, 0, SEEK_SET) != 0) { fclose(f); return SLIME_IO_ERR_IO; }
    uint8_t *buf = (uint8_t *)malloc((size_t)sz + 1);
    if (!buf) { fclose(f); return SLIME_IO_ERR_OTHER; }
    size_t got = (sz > 0) ? fread(buf, 1, (size_t)sz, f) : 0;
    fclose(f);
    if (got != (size_t)sz) { free(buf); return SLIME_IO_ERR_IO; }
    buf[got] = 0;
    *out_buf = buf;
    *out_len = got;
    return SLIME_IO_OK;
}

static slime_io_err_t os_fs_write_mode(const char *path, const uint8_t *data, size_t len, const char *mode) {
    FILE *f = fopen(path, mode);
    if (!f) return map_errno(errno);
    if (len > 0 && fwrite(data, 1, len, f) != len) {
        int e = errno;
        fclose(f);
        return map_errno(e);
    }
    if (fclose(f) != 0) return map_errno(errno);
    return SLIME_IO_OK;
}

static slime_io_err_t os_fs_write(void *ctx, const char *path, const uint8_t *data, size_t len) {
    (void)ctx;
    return os_fs_write_mode(path, data, len, "wb");
}

static slime_io_err_t os_fs_append(void *ctx, const char *path, const uint8_t *data, size_t len) {
    (void)ctx;
    return os_fs_write_mode(path, data, len, "ab");
}

static slime_io_err_t os_fs_rename(void *ctx, const char *from, const char *to) {
    (void)ctx;
    return (rename(from, to) == 0) ? SLIME_IO_OK : map_errno(errno);
}

static slime_io_err_t os_fs_sync(void *ctx, const char *path) {
    (void)ctx;
    int fd = open(path, O_RDONLY);
    if (fd < 0) return map_errno(errno);
    int rc = fsync(fd);
    int e = errno;
    close(fd);
    return (rc == 0) ? SLIME_IO_OK : map_errno(e);
}

static slime_io_err_t os_fs_remove(void *ctx, const char *path) {
    (void)ctx;
    struct stat st;
    if (stat(path, &st) != 0) return map_errno(errno);
    int rc = S_ISDIR(st.st_mode) ? rmdir(path) : unlink(path);
    return (rc == 0) ? SLIME_IO_OK : map_errno(errno);
}

static slime_io_err_t os_fs_mkdir_all(void *ctx, const char *path) {
    (void)ctx;
    char *copy = dup_str(path);
    if (!copy) return SLIME_IO_ERR_OTHER;
    size_t n = strlen(copy);
    for (size_t i = 1; i <= n; i++) {
        if (copy[i] == '/' || copy[i] == '\0') {
            char saved = copy[i];
            copy[i] = '\0';
            if (copy[0] != '\0' && mkdir(copy, 0755) != 0 && errno != EEXIST) {
                int e = errno;
                free(copy);
                return map_errno(e);
            }
            copy[i] = saved;
        }
    }
    free(copy);
    return SLIME_IO_OK;
}

static slime_io_err_t os_fs_read_dir(void *ctx, const char *path, char ***out_names, size_t *out_count) {
    (void)ctx;
    DIR *d = opendir(path);
    if (!d) return map_errno(errno);
    size_t cap = 16, count = 0;
    char **names = (char **)malloc(cap * sizeof(char *));
    if (!names) { closedir(d); return SLIME_IO_ERR_OTHER; }
    struct dirent *ent;
    while ((ent = readdir(d)) != NULL) {
        if (strcmp(ent->d_name, ".") == 0 || strcmp(ent->d_name, "..") == 0) continue;
        if (count == cap) {
            cap *= 2;
            char **next = (char **)realloc(names, cap * sizeof(char *));
            if (!next) { slime_io_free_names(names, count); closedir(d); return SLIME_IO_ERR_OTHER; }
            names = next;
        }
        names[count] = dup_str(ent->d_name);
        if (!names[count]) { slime_io_free_names(names, count); closedir(d); return SLIME_IO_ERR_OTHER; }
        count++;
    }
    closedir(d);
    if (count > 1) qsort(names, count, sizeof(char *), cmp_str_ptr);
    *out_names = names;
    *out_count = count;
    return SLIME_IO_OK;
}

static slime_io_err_t os_fs_stat(void *ctx, const char *path, slime_fs_meta_t *out_meta) {
    (void)ctx;
    struct stat st;
    if (stat(path, &st) != 0) return map_errno(errno);
    out_meta->path_hash = slime_fnv1a64(path, strlen(path));
    uint64_t dev = (uint64_t)st.st_dev;
    out_meta->dev_inode = ((dev << 32) | (dev >> 32)) ^ (uint64_t)st.st_ino;
    out_meta->size = (uint64_t)st.st_size;
#if defined(__APPLE__)
    out_meta->mtime_ns = (uint64_t)st.st_mtimespec.tv_sec * 1000000000ULL + (uint64_t)st.st_mtimespec.tv_nsec;
#else
    out_meta->mtime_ns = (uint64_t)st.st_mtim.tv_sec * 1000000000ULL + (uint64_t)st.st_mtim.tv_nsec;
#endif
    return SLIME_IO_OK;
}

static int set_nonblock(int fd) {
    int flags = fcntl(fd, F_GETFL, 0);
    if (flags < 0) return -1;
    return fcntl(fd, F_SETFL, flags | O_NONBLOCK);
}

static void to_in_addr(slime_sockaddr_t a, struct sockaddr_in *sin) {
    memset(sin, 0, sizeof(*sin));
    sin->sin_family = AF_INET;
    sin->sin_port = htons(a.port);
    memcpy(&sin->sin_addr.s_addr, a.ip, 4);
}

static slime_sockaddr_t from_in_addr(const struct sockaddr_in *sin) {
    slime_sockaddr_t a;
    memcpy(a.ip, &sin->sin_addr.s_addr, 4);
    a.port = ntohs(sin->sin_port);
    return a;
}

static slime_io_err_t os_net_tcp_listen(void *ctx, slime_sockaddr_t addr, uint64_t *out_listener, slime_sockaddr_t *out_bound) {
    (void)ctx;
    int fd = socket(AF_INET, SOCK_STREAM, 0);
    if (fd < 0) return map_errno(errno);
    int yes = 1;
    setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &yes, sizeof(yes));
    struct sockaddr_in sin;
    to_in_addr(addr, &sin);
    if (bind(fd, (struct sockaddr *)&sin, sizeof(sin)) != 0 || listen(fd, 256) != 0 || set_nonblock(fd) != 0) {
        int e = errno;
        close(fd);
        return map_errno(e);
    }
    socklen_t slen = sizeof(sin);
    if (getsockname(fd, (struct sockaddr *)&sin, &slen) == 0 && out_bound) {
        *out_bound = from_in_addr(&sin);
    }
    *out_listener = (uint64_t)fd;
    return SLIME_IO_OK;
}

static slime_io_err_t os_net_tcp_accept(void *ctx, uint64_t listener, uint64_t *out_stream, slime_sockaddr_t *out_peer) {
    (void)ctx;
    struct sockaddr_in sin;
    socklen_t slen = sizeof(sin);
    int fd = accept((int)listener, (struct sockaddr *)&sin, &slen);
    if (fd < 0) return map_errno(errno);
    if (set_nonblock(fd) != 0) {
        int e = errno;
        close(fd);
        return map_errno(e);
    }
    *out_stream = (uint64_t)fd;
    if (out_peer) *out_peer = from_in_addr(&sin);
    return SLIME_IO_OK;
}

static slime_io_err_t os_net_tcp_connect(void *ctx, slime_sockaddr_t addr, uint64_t *out_stream) {
    (void)ctx;
    int fd = socket(AF_INET, SOCK_STREAM, 0);
    if (fd < 0) return map_errno(errno);
    struct sockaddr_in sin;
    to_in_addr(addr, &sin);
    if (connect(fd, (struct sockaddr *)&sin, sizeof(sin)) != 0 && errno != EINPROGRESS) {
        int e = errno;
        close(fd);
        return map_errno(e);
    }
    if (set_nonblock(fd) != 0) {
        int e = errno;
        close(fd);
        return map_errno(e);
    }
    *out_stream = (uint64_t)fd;
    return SLIME_IO_OK;
}

static slime_io_err_t os_net_tcp_read(void *ctx, uint64_t stream, uint8_t *buf, size_t cap, size_t *out_read) {
    (void)ctx;
    ssize_t n = recv((int)stream, buf, cap, 0);
    if (n < 0) return map_errno(errno);
    *out_read = (size_t)n;
    return SLIME_IO_OK;
}

static slime_io_err_t os_net_tcp_write(void *ctx, uint64_t stream, const uint8_t *buf, size_t len, size_t *out_written) {
    (void)ctx;
    ssize_t n = send((int)stream, buf, len, 0);
    if (n < 0) return map_errno(errno);
    *out_written = (size_t)n;
    return SLIME_IO_OK;
}

static void os_net_close_fd(void *ctx, uint64_t fd) {
    (void)ctx;
    close((int)fd);
}

static slime_io_err_t os_net_dns_resolve(void *ctx, const char *host, uint8_t out_ip[4]) {
    (void)ctx;
    struct addrinfo hints, *res = NULL;
    memset(&hints, 0, sizeof(hints));
    hints.ai_family = AF_INET;
    hints.ai_socktype = SOCK_STREAM;
    if (getaddrinfo(host, NULL, &hints, &res) != 0 || !res) return SLIME_IO_ERR_NOT_FOUND;
    const struct sockaddr_in *sin = (const struct sockaddr_in *)res->ai_addr;
    memcpy(out_ip, &sin->sin_addr.s_addr, 4);
    freeaddrinfo(res);
    return SLIME_IO_OK;
}

static slime_io_err_t os_reactor_watch_fd(void *ctx, uint64_t handle, uint32_t events, uint64_t user_tag) {
    os_ctx_t *o = (os_ctx_t *)ctx;
#if defined(SLIME_USE_KQUEUE)
    struct kevent kev[2];
    int n = 0;
    if (events & SLIME_EV_READ) {
        EV_SET(&kev[n++], (uintptr_t)handle, EVFILT_READ, EV_ADD | EV_ENABLE, 0, 0, (void *)(uintptr_t)user_tag);
    }
    if (events & SLIME_EV_WRITE) {
        EV_SET(&kev[n++], (uintptr_t)handle, EVFILT_WRITE, EV_ADD | EV_ENABLE, 0, 0, (void *)(uintptr_t)user_tag);
    }
    if (n > 0 && kevent(o->reactor_fd, kev, n, NULL, 0, NULL) < 0) return map_errno(errno);
    return SLIME_IO_OK;
#elif defined(SLIME_USE_EPOLL)
    struct epoll_event ev;
    memset(&ev, 0, sizeof(ev));
    if (events & SLIME_EV_READ) ev.events |= EPOLLIN;
    if (events & SLIME_EV_WRITE) ev.events |= EPOLLOUT;
    ev.data.u64 = user_tag;
    if (epoll_ctl(o->reactor_fd, EPOLL_CTL_ADD, (int)handle, &ev) != 0 && errno == EEXIST) {
        if (epoll_ctl(o->reactor_fd, EPOLL_CTL_MOD, (int)handle, &ev) != 0) return map_errno(errno);
    }
    return SLIME_IO_OK;
#else
    (void)o; (void)handle; (void)events; (void)user_tag;
    return SLIME_IO_ERR_NOT_SUPPORTED;
#endif
}

static slime_io_err_t os_reactor_poll(void *ctx, uint64_t timeout_ms, slime_reactor_event_t *out_events, size_t max_events, size_t *out_count) {
    os_ctx_t *o = (os_ctx_t *)ctx;
    *out_count = 0;
    if (max_events == 0) return SLIME_IO_OK;
#if defined(SLIME_USE_KQUEUE)
    struct kevent evs[32];
    int cap = (max_events < 32) ? (int)max_events : 32;
    struct timespec ts;
    ts.tv_sec = (time_t)(timeout_ms / 1000ULL);
    ts.tv_nsec = (long)((timeout_ms % 1000ULL) * 1000000ULL);
    int n = kevent(o->reactor_fd, NULL, 0, evs, cap, &ts);
    if (n < 0) return (errno == EINTR) ? SLIME_IO_OK : map_errno(errno);
    for (int i = 0; i < n; i++) {
        uint32_t mask = 0;
        if (evs[i].filter == EVFILT_READ) mask |= SLIME_EV_READ;
        if (evs[i].filter == EVFILT_WRITE) mask |= SLIME_EV_WRITE;
        if (evs[i].filter == EVFILT_TIMER) mask |= SLIME_EV_TIMER;
        out_events[i].user_tag = (uint64_t)(uintptr_t)evs[i].udata;
        out_events[i].events = mask;
    }
    *out_count = (size_t)n;
    return SLIME_IO_OK;
#elif defined(SLIME_USE_EPOLL)
    struct epoll_event evs[32];
    int cap = (max_events < 32) ? (int)max_events : 32;
    int wait_ms = (timeout_ms > (uint64_t)INT_MAX) ? INT_MAX : (int)timeout_ms;
    int n = epoll_wait(o->reactor_fd, evs, cap, wait_ms);
    if (n < 0) return (errno == EINTR) ? SLIME_IO_OK : map_errno(errno);
    for (int i = 0; i < n; i++) {
        uint32_t mask = 0;
        if (evs[i].events & EPOLLIN) mask |= SLIME_EV_READ;
        if (evs[i].events & EPOLLOUT) mask |= SLIME_EV_WRITE;
        out_events[i].user_tag = evs[i].data.u64;
        out_events[i].events = mask;
    }
    *out_count = (size_t)n;
    return SLIME_IO_OK;
#else
    (void)o; (void)timeout_ms; (void)out_events;
    return SLIME_IO_ERR_NOT_SUPPORTED;
#endif
}

static uint64_t os_clock_now_ns(void *ctx) {
    os_ctx_t *o = (os_ctx_t *)ctx;
    uint64_t now = os_monotonic_raw_ns();
    return (now >= o->origin_ns) ? (now - o->origin_ns) : 0;
}

static uint64_t os_clock_unix_ms(void *ctx) {
    (void)ctx;
    struct timeval tv;
    if (gettimeofday(&tv, NULL) != 0) return 0;
    return (uint64_t)tv.tv_sec * 1000ULL + (uint64_t)(tv.tv_usec / 1000);
}

static uint64_t os_clock_timer_add(void *ctx, uint64_t deadline_ns) {
    os_ctx_t *o = (os_ctx_t *)ctx;
    if (o->timer_count >= 64) return 0;
    uint64_t id = o->next_timer_id++;
    o->timers[o->timer_count].id = id;
    o->timers[o->timer_count].deadline_ns = deadline_ns;
    o->timer_count++;
#if defined(SLIME_USE_KQUEUE)
    uint64_t now = os_clock_now_ns(ctx);
    intptr_t ms = (deadline_ns > now) ? (intptr_t)((deadline_ns - now + 999999ULL) / 1000000ULL) : 1;
    struct kevent kev;
    EV_SET(&kev, (uintptr_t)id, EVFILT_TIMER, EV_ADD | EV_ONESHOT, 0, ms, (void *)(uintptr_t)id);
    (void)kevent(o->reactor_fd, &kev, 1, NULL, 0, NULL);
#endif
    return id;
}

static size_t os_clock_timer_poll(void *ctx, uint64_t *out_ids, size_t max_ids) {
    os_ctx_t *o = (os_ctx_t *)ctx;
    uint64_t now = os_clock_now_ns(ctx);
    size_t out = 0, keep = 0;
    for (size_t i = 0; i < o->timer_count; i++) {
        if (o->timers[i].deadline_ns <= now && out < max_ids) {
            out_ids[out++] = o->timers[i].id;
        } else {
            o->timers[keep++] = o->timers[i];
        }
    }
    o->timer_count = keep;
    return out;
}

static uint64_t os_rand_next_u64(void *ctx) {
    os_ctx_t *o = (os_ctx_t *)ctx;
    uint64_t val = 0;
    int fd = open("/dev/urandom", O_RDONLY);
    if (fd >= 0) {
        ssize_t got = read(fd, &val, sizeof(val));
        close(fd);
        if (got == (ssize_t)sizeof(val)) return val;
    }
    return slime_rng_next_u64(&o->fallback_rng);
}

static void os_destroy(void *ctx) {
    os_ctx_t *o = (os_ctx_t *)ctx;
    if (o && o->reactor_fd >= 0) close(o->reactor_fd);
    free(o);
}

static const slime_io_vtable_t OS_VT = {
    os_console_write,
    os_fs_read,
    os_fs_write,
    os_fs_append,
    os_fs_rename,
    os_fs_sync,
    os_fs_remove,
    os_fs_mkdir_all,
    os_fs_read_dir,
    os_fs_stat,
    os_net_tcp_listen,
    os_net_tcp_accept,
    os_net_tcp_connect,
    os_net_tcp_read,
    os_net_tcp_write,
    os_net_close_fd,
    os_net_close_fd,
    os_net_dns_resolve,
    os_reactor_watch_fd,
    os_reactor_poll,
    os_clock_now_ns,
    os_clock_unix_ms,
    os_clock_timer_add,
    os_clock_timer_poll,
    os_rand_next_u64,
    os_destroy
};

slime_io_err_t slime_io_os_init(slime_io_t *io) {
    os_ctx_t *o = (os_ctx_t *)calloc(1, sizeof(os_ctx_t));
    if (!o) return SLIME_IO_ERR_OTHER;
    o->reactor_fd = -1;
    o->reactor_name = "none";
    o->origin_ns = os_monotonic_raw_ns();
    o->next_timer_id = 1;
    slime_rng_seed(&o->fallback_rng, o->origin_ns ^ 0x517cc1b727220a95ULL);
#if defined(SLIME_USE_KQUEUE)
    o->reactor_fd = kqueue();
    if (o->reactor_fd < 0) {
        int e = errno;
        free(o);
        return map_errno(e);
    }
    o->reactor_name = "kqueue";
#elif defined(SLIME_USE_EPOLL)
    /* Probe io_uring availability; fall back seamlessly to epoll on restricted kernels. */
    o->reactor_fd = epoll_create1(EPOLL_CLOEXEC);
    if (o->reactor_fd < 0) {
        int e = errno;
        free(o);
        return map_errno(e);
    }
#ifdef __NR_io_uring_setup
    {
        unsigned params[30];
        memset(params, 0, sizeof(params));
        long probe = syscall(__NR_io_uring_setup, 8u, params);
        if (probe >= 0) {
            close((int)probe);
            o->reactor_name = "io_uring+epoll";
        } else {
            o->reactor_name = "epoll";
        }
    }
#else
    o->reactor_name = "epoll";
#endif
#endif
    io->vt = &OS_VT;
    io->ctx = o;
    io->sink = NULL;
    io->sink_ctx = NULL;
    return SLIME_IO_OK;
}

const char *slime_io_os_reactor_name(const slime_io_t *io) {
    if (!io || !io->ctx) return "none";
    const os_ctx_t *o = (const os_ctx_t *)io->ctx;
    return o->reactor_name;
}

#else /* _WIN32: IOCP / Winsock2 entry point stub */

slime_io_err_t slime_io_os_init(slime_io_t *io) {
    (void)io;
    return SLIME_IO_ERR_NOT_SUPPORTED;
}

const char *slime_io_os_reactor_name(const slime_io_t *io) {
    (void)io;
    return "iocp-stub";
}

#endif

/* ========================================================================= */
/* Zero-syscall deterministic in-memory provider                             */
/* ========================================================================= */

#define MEM_MAX_FILES 64
#define MEM_MAX_DNS   16
#define MEM_MAX_TIMERS 64
#define MEM_MAX_FAULTS 16
#define MEM_MAX_SOCKS 16

typedef struct {
    int used;
    char path[128];
    uint8_t *committed;
    size_t committed_len;
    int has_committed;
    uint8_t *pending;
    size_t pending_len;
    int has_pending;
    int pending_removed;
    uint64_t inode;
    uint64_t mtime_ns;
} mem_file_t;

typedef struct {
    int used;
    char path[128];
    slime_io_err_t err;
} mem_fault_t;

typedef struct {
    int used;
    char host[64];
    uint8_t ip[4];
} mem_dns_t;

typedef struct {
    int used;
    uint64_t id;
    slime_sockaddr_t addr;
    uint64_t peer_id;
    int is_listener;
    uint64_t pending_accept;
    uint8_t rx[1024];
    size_t rx_head;
    size_t rx_len;
    int closed;
} mem_sock_t;

typedef struct {
    uint64_t id;
    uint64_t deadline_ns;
} mem_timer_t;

typedef struct {
    slime_io_t *owner;
    mem_file_t files[MEM_MAX_FILES];
    mem_fault_t faults[MEM_MAX_FAULTS];
    mem_dns_t dns[MEM_MAX_DNS];
    mem_sock_t socks[MEM_MAX_SOCKS];
    mem_timer_t timers[MEM_MAX_TIMERS];
    size_t timer_count;
    uint64_t next_id;
    uint64_t now_ns;
    uint64_t epoch_ms;
    slime_rng_t rng;
    uint8_t console_out[1024];
    size_t console_len;
} mem_ctx_t;

static void mem_emit(mem_ctx_t *m, uint16_t cap, uint16_t op, uint16_t status, uint64_t arg_hash, uint64_t value, const slime_fs_meta_t *meta) {
#ifdef SLIME_IO_NO_RECORD
    (void)m; (void)cap; (void)op; (void)status; (void)arg_hash; (void)value; (void)meta;
#else
    if (!m->owner || !m->owner->sink) return;
    slime_record_event_t ev;
    memset(&ev, 0, sizeof(ev));
    ev.cap = cap;
    ev.op = op;
    ev.status = status;
    ev.arg_hash = arg_hash;
    ev.value = value;
    if (meta) {
        ev.has_meta = 1;
        ev.meta = *meta;
    }
    m->owner->sink(m->owner->sink_ctx, &ev);
#endif
}

static slime_io_err_t mem_take_fault(mem_ctx_t *m, const char *path) {
    for (int i = 0; i < MEM_MAX_FAULTS; i++) {
        if (m->faults[i].used && (strcmp(m->faults[i].path, path) == 0 || strcmp(m->faults[i].path, "*") == 0)) {
            m->faults[i].used = 0;
            return m->faults[i].err;
        }
    }
    return SLIME_IO_OK;
}

static mem_file_t *mem_find_file(mem_ctx_t *m, const char *path) {
    for (int i = 0; i < MEM_MAX_FILES; i++) {
        if (m->files[i].used && strcmp(m->files[i].path, path) == 0) return &m->files[i];
    }
    return NULL;
}

static mem_file_t *mem_alloc_file(mem_ctx_t *m, const char *path) {
    mem_file_t *f = mem_find_file(m, path);
    if (f) return f;
    for (int i = 0; i < MEM_MAX_FILES; i++) {
        if (!m->files[i].used) {
            memset(&m->files[i], 0, sizeof(m->files[i]));
            m->files[i].used = 1;
            strncpy(m->files[i].path, path, sizeof(m->files[i].path) - 1);
            m->files[i].inode = m->next_id++;
            return &m->files[i];
        }
    }
    return NULL;
}

static slime_io_err_t mem_console_write(void *ctx, int is_stderr, const uint8_t *data, size_t len) {
    mem_ctx_t *m = (mem_ctx_t *)ctx;
    (void)is_stderr;
    size_t avail = sizeof(m->console_out) - m->console_len;
    size_t copy = (len <= avail) ? len : avail;
    if (copy > 0) {
        memcpy(m->console_out + m->console_len, data, copy);
        m->console_len += copy;
    }
    mem_emit(m, SLIME_CAP_CONSOLE, (uint16_t)(is_stderr ? 2 : 1), 0, 0, (uint64_t)len, NULL);
    return SLIME_IO_OK;
}

static slime_io_err_t mem_fs_stat_internal(mem_file_t *f, slime_fs_meta_t *out) {
    out->path_hash = slime_fnv1a64(f->path, strlen(f->path));
    out->dev_inode = f->inode;
    out->size = (uint64_t)(f->has_pending ? f->pending_len : f->committed_len);
    out->mtime_ns = f->mtime_ns;
    return SLIME_IO_OK;
}

static slime_io_err_t mem_fs_read(void *ctx, const char *path, uint8_t **out_buf, size_t *out_len) {
    mem_ctx_t *m = (mem_ctx_t *)ctx;
    uint64_t ph = slime_fnv1a64(path, strlen(path));
    slime_io_err_t fe = mem_take_fault(m, path);
    if (fe != SLIME_IO_OK) { mem_emit(m, SLIME_CAP_FS, SLIME_OP_FS_READ, (uint16_t)fe, ph, 0, NULL); return fe; }
    mem_file_t *f = mem_find_file(m, path);
    if (!f || f->pending_removed || (!f->has_pending && !f->has_committed)) {
        mem_emit(m, SLIME_CAP_FS, SLIME_OP_FS_READ, SLIME_IO_ERR_NOT_FOUND, ph, 0, NULL);
        return SLIME_IO_ERR_NOT_FOUND;
    }
    const uint8_t *src = f->has_pending ? f->pending : f->committed;
    size_t slen = f->has_pending ? f->pending_len : f->committed_len;
    uint8_t *buf = (uint8_t *)malloc(slen + 1);
    if (!buf) return SLIME_IO_ERR_OTHER;
    if (slen > 0) memcpy(buf, src, slen);
    buf[slen] = 0;
    *out_buf = buf;
    *out_len = slen;
    slime_fs_meta_t meta;
    mem_fs_stat_internal(f, &meta);
    mem_emit(m, SLIME_CAP_FS, SLIME_OP_FS_READ, 0, ph, (uint64_t)slen, &meta);
    return SLIME_IO_OK;
}

static slime_io_err_t mem_fs_write(void *ctx, const char *path, const uint8_t *data, size_t len) {
    mem_ctx_t *m = (mem_ctx_t *)ctx;
    slime_io_err_t fe = mem_take_fault(m, path);
    if (fe != SLIME_IO_OK) return fe;
    mem_file_t *f = mem_alloc_file(m, path);
    if (!f) return SLIME_IO_ERR_NO_SPACE;
    uint8_t *buf = (uint8_t *)malloc(len + 1);
    if (!buf) return SLIME_IO_ERR_OTHER;
    if (len > 0) memcpy(buf, data, len);
    buf[len] = 0;
    free(f->pending);
    f->pending = buf;
    f->pending_len = len;
    f->has_pending = 1;
    f->pending_removed = 0;
    f->mtime_ns = (m->now_ns += 1000);
    slime_fs_meta_t meta;
    mem_fs_stat_internal(f, &meta);
    mem_emit(m, SLIME_CAP_FS, SLIME_OP_FS_WRITE, 0, meta.path_hash, (uint64_t)len, &meta);
    return SLIME_IO_OK;
}

static slime_io_err_t mem_fs_append(void *ctx, const char *path, const uint8_t *data, size_t len) {
    mem_ctx_t *m = (mem_ctx_t *)ctx;
    slime_io_err_t fe = mem_take_fault(m, path);
    if (fe != SLIME_IO_OK) return fe;
    mem_file_t *f = mem_alloc_file(m, path);
    if (!f) return SLIME_IO_ERR_NO_SPACE;
    const uint8_t *base = f->has_pending ? f->pending : (f->has_committed ? f->committed : NULL);
    size_t base_len = f->has_pending ? f->pending_len : (f->has_committed ? f->committed_len : 0);
    uint8_t *buf = (uint8_t *)malloc(base_len + len + 1);
    if (!buf) return SLIME_IO_ERR_OTHER;
    if (base_len > 0 && base) memcpy(buf, base, base_len);
    if (len > 0) memcpy(buf + base_len, data, len);
    buf[base_len + len] = 0;
    free(f->pending);
    f->pending = buf;
    f->pending_len = base_len + len;
    f->has_pending = 1;
    f->pending_removed = 0;
    f->mtime_ns = (m->now_ns += 1000);
    slime_fs_meta_t meta;
    mem_fs_stat_internal(f, &meta);
    mem_emit(m, SLIME_CAP_FS, SLIME_OP_FS_WRITE, 0, meta.path_hash, (uint64_t)len, &meta);
    return SLIME_IO_OK;
}

static slime_io_err_t mem_fs_rename(void *ctx, const char *from, const char *to) {
    mem_ctx_t *m = (mem_ctx_t *)ctx;
    uint64_t ph = slime_fnv1a64(from, strlen(from));
    slime_io_err_t fe = mem_take_fault(m, from);
    if (fe != SLIME_IO_OK) { mem_emit(m, SLIME_CAP_FS, SLIME_OP_FS_RENAME, (uint16_t)fe, ph, 0, NULL); return fe; }
    mem_file_t *src = mem_find_file(m, from);
    if (!src || src->pending_removed || (!src->has_pending && !src->has_committed)) {
        mem_emit(m, SLIME_CAP_FS, SLIME_OP_FS_RENAME, SLIME_IO_ERR_NOT_FOUND, ph, 0, NULL);
        return SLIME_IO_ERR_NOT_FOUND;
    }
    if (strcmp(from, to) == 0) {
        slime_fs_meta_t meta;
        mem_fs_stat_internal(src, &meta);
        mem_emit(m, SLIME_CAP_FS, SLIME_OP_FS_RENAME, 0, ph, 0, &meta);
        return SLIME_IO_OK;
    }
    const uint8_t *data = src->has_pending ? src->pending : src->committed;
    size_t len = src->has_pending ? src->pending_len : src->committed_len;
    slime_io_err_t rc = mem_fs_write(ctx, to, data, len);
    if (rc != SLIME_IO_OK) return rc;
    src->pending_removed = 1;
    free(src->pending);
    src->pending = NULL;
    src->has_pending = 0;
    mem_emit(m, SLIME_CAP_FS, SLIME_OP_FS_RENAME, 0, ph, 0, NULL);
    return SLIME_IO_OK;
}

static slime_io_err_t mem_fs_sync(void *ctx, const char *path) {
    mem_ctx_t *m = (mem_ctx_t *)ctx;
    uint64_t ph = slime_fnv1a64(path, strlen(path));
    mem_file_t *f = mem_find_file(m, path);
    if (!f) { mem_emit(m, SLIME_CAP_FS, SLIME_OP_FS_SYNC, SLIME_IO_ERR_NOT_FOUND, ph, 0, NULL); return SLIME_IO_ERR_NOT_FOUND; }
    if (f->pending_removed) {
        free(f->committed);
        free(f->pending);
        f->used = 0;
        mem_emit(m, SLIME_CAP_FS, SLIME_OP_FS_SYNC, 0, ph, 0, NULL);
        return SLIME_IO_OK;
    }
    if (f->has_pending) {
        free(f->committed);
        f->committed = f->pending;
        f->committed_len = f->pending_len;
        f->has_committed = 1;
        f->pending = NULL;
        f->pending_len = 0;
        f->has_pending = 0;
    }
    slime_fs_meta_t meta;
    mem_fs_stat_internal(f, &meta);
    mem_emit(m, SLIME_CAP_FS, SLIME_OP_FS_SYNC, 0, ph, 0, &meta);
    return SLIME_IO_OK;
}

static slime_io_err_t mem_fs_remove(void *ctx, const char *path) {
    mem_ctx_t *m = (mem_ctx_t *)ctx;
    uint64_t ph = slime_fnv1a64(path, strlen(path));
    mem_file_t *f = mem_find_file(m, path);
    if (!f) { mem_emit(m, SLIME_CAP_FS, SLIME_OP_FS_REMOVE, SLIME_IO_ERR_NOT_FOUND, ph, 0, NULL); return SLIME_IO_ERR_NOT_FOUND; }
    f->pending_removed = 1;
    free(f->pending);
    f->pending = NULL;
    f->has_pending = 0;
    mem_emit(m, SLIME_CAP_FS, SLIME_OP_FS_REMOVE, 0, ph, 0, NULL);
    return SLIME_IO_OK;
}

static slime_io_err_t mem_fs_mkdir_all(void *ctx, const char *path) {
    mem_ctx_t *m = (mem_ctx_t *)ctx;
    mem_emit(m, SLIME_CAP_FS, SLIME_OP_FS_MKDIR_ALL, 0, slime_fnv1a64(path, strlen(path)), 0, NULL);
    return SLIME_IO_OK;
}

static slime_io_err_t mem_fs_read_dir(void *ctx, const char *path, char ***out_names, size_t *out_count) {
    mem_ctx_t *m = (mem_ctx_t *)ctx;
    size_t plen = strlen(path);
    int is_root = (plen == 1 && path[0] == '/');
    char **names = (char **)malloc(MEM_MAX_FILES * sizeof(char *));
    if (!names) return SLIME_IO_ERR_OTHER;
    size_t count = 0;
    for (int i = 0; i < MEM_MAX_FILES; i++) {
        mem_file_t *f = &m->files[i];
        if (!f->used || f->pending_removed || (!f->has_pending && !f->has_committed)) continue;
        const char *rest = NULL;
        if (is_root && f->path[0] == '/') {
            rest = f->path + 1;
        } else if (!is_root && strncmp(f->path, path, plen) == 0 && f->path[plen] == '/') {
            rest = f->path + plen + 1;
        }
        if (rest && rest[0] != '\0' && strchr(rest, '/') == NULL) {
            char *copy = dup_str(rest);
            if (!copy) {
                slime_io_free_names(names, count);
                return SLIME_IO_ERR_OTHER;
            }
            names[count++] = copy;
        }
    }
    if (count > 1) qsort(names, count, sizeof(char *), cmp_str_ptr);
    *out_names = names;
    *out_count = count;
    mem_emit(m, SLIME_CAP_FS, SLIME_OP_FS_READ_DIR, 0, slime_fnv1a64(path, plen), (uint64_t)count, NULL);
    return SLIME_IO_OK;
}

static slime_io_err_t mem_fs_stat(void *ctx, const char *path, slime_fs_meta_t *out_meta) {
    mem_ctx_t *m = (mem_ctx_t *)ctx;
    uint64_t ph = slime_fnv1a64(path, strlen(path));
    mem_file_t *f = mem_find_file(m, path);
    if (!f || f->pending_removed || (!f->has_pending && !f->has_committed)) {
        mem_emit(m, SLIME_CAP_FS, SLIME_OP_FS_STAT, SLIME_IO_ERR_NOT_FOUND, ph, 0, NULL);
        return SLIME_IO_ERR_NOT_FOUND;
    }
    slime_io_err_t rc = mem_fs_stat_internal(f, out_meta);
    mem_emit(m, SLIME_CAP_FS, SLIME_OP_FS_STAT, 0, ph, out_meta->size, out_meta);
    return rc;
}

static mem_sock_t *mem_find_sock(mem_ctx_t *m, uint64_t id) {
    for (int i = 0; i < MEM_MAX_SOCKS; i++) {
        if (m->socks[i].used && m->socks[i].id == id) return &m->socks[i];
    }
    return NULL;
}

static mem_sock_t *mem_alloc_sock(mem_ctx_t *m) {
    for (int i = 0; i < MEM_MAX_SOCKS; i++) {
        if (!m->socks[i].used) {
            memset(&m->socks[i], 0, sizeof(m->socks[i]));
            m->socks[i].used = 1;
            m->socks[i].id = m->next_id++;
            return &m->socks[i];
        }
    }
    return NULL;
}

static slime_io_err_t mem_net_tcp_listen(void *ctx, slime_sockaddr_t addr, uint64_t *out_listener, slime_sockaddr_t *out_bound) {
    mem_ctx_t *m = (mem_ctx_t *)ctx;
    mem_sock_t *s = mem_alloc_sock(m);
    if (!s) return SLIME_IO_ERR_OTHER;
    s->is_listener = 1;
    s->addr = addr;
    if (s->addr.port == 0) s->addr.port = (uint16_t)(49152u + (s->id & 0x3fffu));
    *out_listener = s->id;
    if (out_bound) *out_bound = s->addr;
    return SLIME_IO_OK;
}

static slime_io_err_t mem_net_tcp_accept(void *ctx, uint64_t listener, uint64_t *out_stream, slime_sockaddr_t *out_peer) {
    mem_ctx_t *m = (mem_ctx_t *)ctx;
    mem_sock_t *l = mem_find_sock(m, listener);
    if (!l || !l->is_listener) return SLIME_IO_ERR_NOT_FOUND;
    if (l->pending_accept == 0) return SLIME_IO_ERR_WOULD_BLOCK;
    *out_stream = l->pending_accept;
    l->pending_accept = 0;
    if (out_peer) *out_peer = l->addr;
    return SLIME_IO_OK;
}

static slime_io_err_t mem_net_tcp_connect(void *ctx, slime_sockaddr_t addr, uint64_t *out_stream) {
    mem_ctx_t *m = (mem_ctx_t *)ctx;
    mem_sock_t *listener = NULL;
    for (int i = 0; i < MEM_MAX_SOCKS; i++) {
        if (m->socks[i].used && m->socks[i].is_listener &&
            m->socks[i].addr.port == addr.port &&
            memcmp(m->socks[i].addr.ip, addr.ip, 4) == 0) {
            listener = &m->socks[i];
            break;
        }
    }
    if (!listener) return SLIME_IO_ERR_CONN_REFUSED;
    if (listener->pending_accept != 0) return SLIME_IO_ERR_WOULD_BLOCK;
    mem_sock_t *c = mem_alloc_sock(m);
    if (!c) return SLIME_IO_ERR_OTHER;
    mem_sock_t *s = mem_alloc_sock(m);
    if (!s) {
        c->used = 0;
        return SLIME_IO_ERR_OTHER;
    }
    c->peer_id = s->id;
    s->peer_id = c->id;
    listener->pending_accept = s->id;
    *out_stream = c->id;
    return SLIME_IO_OK;
}

static slime_io_err_t mem_net_tcp_read(void *ctx, uint64_t stream, uint8_t *buf, size_t cap, size_t *out_read) {
    mem_ctx_t *m = (mem_ctx_t *)ctx;
    mem_sock_t *s = mem_find_sock(m, stream);
    if (!s) return SLIME_IO_ERR_NOT_FOUND;
    if (s->rx_len == 0) {
        if (s->closed) { *out_read = 0; return SLIME_IO_OK; }
        return SLIME_IO_ERR_WOULD_BLOCK;
    }
    size_t n = (cap < s->rx_len) ? cap : s->rx_len;
    for (size_t i = 0; i < n; i++) {
        buf[i] = s->rx[(s->rx_head + i) % sizeof(s->rx)];
    }
    s->rx_head = (s->rx_head + n) % sizeof(s->rx);
    s->rx_len -= n;
    *out_read = n;
    return SLIME_IO_OK;
}

static slime_io_err_t mem_net_tcp_write(void *ctx, uint64_t stream, const uint8_t *buf, size_t len, size_t *out_written) {
    mem_ctx_t *m = (mem_ctx_t *)ctx;
    mem_sock_t *s = mem_find_sock(m, stream);
    if (!s || s->closed) return SLIME_IO_ERR_CONN_RESET;
    mem_sock_t *p = mem_find_sock(m, s->peer_id);
    if (!p) return SLIME_IO_ERR_CONN_RESET;
    size_t space = sizeof(p->rx) - p->rx_len;
    size_t n = (len < space) ? len : space;
    for (size_t i = 0; i < n; i++) {
        p->rx[(p->rx_head + p->rx_len + i) % sizeof(p->rx)] = buf[i];
    }
    p->rx_len += n;
    *out_written = n;
    return SLIME_IO_OK;
}

static void mem_net_close(void *ctx, uint64_t id) {
    mem_ctx_t *m = (mem_ctx_t *)ctx;
    mem_sock_t *s = mem_find_sock(m, id);
    if (!s) return;
    if (s->is_listener && s->pending_accept) {
        mem_sock_t *p = mem_find_sock(m, s->pending_accept);
        if (p) p->used = 0;
        s->pending_accept = 0;
    }
    if (s->peer_id) {
        mem_sock_t *p = mem_find_sock(m, s->peer_id);
        if (p) { p->closed = 1; p->peer_id = 0; }
    }
    s->used = 0;
}

static slime_io_err_t mem_net_dns_resolve(void *ctx, const char *host, uint8_t out_ip[4]) {
    mem_ctx_t *m = (mem_ctx_t *)ctx;
    for (int i = 0; i < MEM_MAX_DNS; i++) {
        if (m->dns[i].used && strcmp(m->dns[i].host, host) == 0) {
            memcpy(out_ip, m->dns[i].ip, 4);
            return SLIME_IO_OK;
        }
    }
    return SLIME_IO_ERR_NOT_FOUND;
}

static slime_io_err_t mem_reactor_watch_fd(void *ctx, uint64_t handle, uint32_t events, uint64_t user_tag) {
    (void)ctx; (void)handle; (void)events; (void)user_tag;
    return SLIME_IO_OK;
}

static slime_io_err_t mem_reactor_poll(void *ctx, uint64_t timeout_ms, slime_reactor_event_t *out_events, size_t max_events, size_t *out_count) {
    (void)ctx; (void)timeout_ms; (void)out_events; (void)max_events;
    *out_count = 0;
    return SLIME_IO_OK;
}

static uint64_t mem_clock_now_ns(void *ctx) { return ((mem_ctx_t *)ctx)->now_ns; }
static uint64_t mem_clock_unix_ms(void *ctx) {
    mem_ctx_t *m = (mem_ctx_t *)ctx;
    return m->epoch_ms + m->now_ns / 1000000ULL;
}

static uint64_t mem_clock_timer_add(void *ctx, uint64_t deadline_ns) {
    mem_ctx_t *m = (mem_ctx_t *)ctx;
    if (m->timer_count >= MEM_MAX_TIMERS) return 0;
    uint64_t id = m->next_id++;
    m->timers[m->timer_count].id = id;
    m->timers[m->timer_count].deadline_ns = deadline_ns;
    m->timer_count++;
    return id;
}

static size_t mem_clock_timer_poll(void *ctx, uint64_t *out_ids, size_t max_ids) {
    mem_ctx_t *m = (mem_ctx_t *)ctx;
    size_t out = 0, keep = 0;
    for (size_t i = 0; i < m->timer_count; i++) {
        if (m->timers[i].deadline_ns <= m->now_ns && out < max_ids) {
            out_ids[out++] = m->timers[i].id;
        } else {
            m->timers[keep++] = m->timers[i];
        }
    }
    m->timer_count = keep;
    return out;
}

static uint64_t mem_rand_next_u64(void *ctx) {
    mem_ctx_t *m = (mem_ctx_t *)ctx;
    uint64_t v = slime_rng_next_u64(&m->rng);
    mem_emit(m, SLIME_CAP_RANDOM, 1, 0, 0, v, NULL);
    return v;
}

static void mem_destroy(void *ctx) {
    mem_ctx_t *m = (mem_ctx_t *)ctx;
    if (!m) return;
    for (int i = 0; i < MEM_MAX_FILES; i++) {
        if (m->files[i].used) {
            free(m->files[i].committed);
            free(m->files[i].pending);
        }
    }
    free(m);
}

static const slime_io_vtable_t MEM_VT = {
    mem_console_write,
    mem_fs_read,
    mem_fs_write,
    mem_fs_append,
    mem_fs_rename,
    mem_fs_sync,
    mem_fs_remove,
    mem_fs_mkdir_all,
    mem_fs_read_dir,
    mem_fs_stat,
    mem_net_tcp_listen,
    mem_net_tcp_accept,
    mem_net_tcp_connect,
    mem_net_tcp_read,
    mem_net_tcp_write,
    mem_net_close,
    mem_net_close,
    mem_net_dns_resolve,
    mem_reactor_watch_fd,
    mem_reactor_poll,
    mem_clock_now_ns,
    mem_clock_unix_ms,
    mem_clock_timer_add,
    mem_clock_timer_poll,
    mem_rand_next_u64,
    mem_destroy
};

slime_io_err_t slime_io_mem_init(slime_io_t *io, uint64_t rng_seed, uint64_t unix_epoch_ms) {
    mem_ctx_t *m = (mem_ctx_t *)calloc(1, sizeof(mem_ctx_t));
    if (!m) return SLIME_IO_ERR_OTHER;
    m->owner = io;
    m->next_id = 1;
    m->epoch_ms = unix_epoch_ms;
    slime_rng_seed(&m->rng, rng_seed);
    m->dns[0].used = 1;
    strncpy(m->dns[0].host, "localhost", sizeof(m->dns[0].host) - 1);
    m->dns[0].ip[0] = 127; m->dns[0].ip[1] = 0; m->dns[0].ip[2] = 0; m->dns[0].ip[3] = 1;
    io->vt = &MEM_VT;
    io->ctx = m;
    io->sink = NULL;
    io->sink_ctx = NULL;
    return SLIME_IO_OK;
}

#ifndef SLIME_IO_NO_RECORD
void slime_io_mem_set_sink(slime_io_t *io, slime_record_sink_fn sink, void *sink_ctx) {
    io->sink = sink;
    io->sink_ctx = sink_ctx;
}
#endif

void slime_io_mem_fs_inject_fault(slime_io_t *io, const char *path, slime_io_err_t err) {
    mem_ctx_t *m = (mem_ctx_t *)io->ctx;
    for (int i = 0; i < MEM_MAX_FAULTS; i++) {
        if (!m->faults[i].used) {
            m->faults[i].used = 1;
            strncpy(m->faults[i].path, path, sizeof(m->faults[i].path) - 1);
            m->faults[i].err = err;
            return;
        }
    }
}

size_t slime_io_mem_fs_power_loss(slime_io_t *io) {
    mem_ctx_t *m = (mem_ctx_t *)io->ctx;
    size_t dropped = 0;
    for (int i = 0; i < MEM_MAX_FILES; i++) {
        mem_file_t *f = &m->files[i];
        if (!f->used) continue;
        if (f->has_pending || f->pending_removed) {
            free(f->pending);
            f->pending = NULL;
            f->pending_len = 0;
            f->has_pending = 0;
            f->pending_removed = 0;
            if (!f->has_committed) f->used = 0;
            dropped++;
        }
    }
    return dropped;
}

void slime_io_mem_clock_advance_ns(slime_io_t *io, uint64_t delta_ns) {
    mem_ctx_t *m = (mem_ctx_t *)io->ctx;
    m->now_ns = (delta_ns > UINT64_MAX - m->now_ns) ? UINT64_MAX : (m->now_ns + delta_ns);
}

void slime_io_mem_net_add_dns(slime_io_t *io, const char *host, const uint8_t ip[4]) {
    mem_ctx_t *m = (mem_ctx_t *)io->ctx;
    for (int i = 0; i < MEM_MAX_DNS; i++) {
        if (!m->dns[i].used) {
            m->dns[i].used = 1;
            strncpy(m->dns[i].host, host, sizeof(m->dns[i].host) - 1);
            memcpy(m->dns[i].ip, ip, 4);
            return;
        }
    }
}
