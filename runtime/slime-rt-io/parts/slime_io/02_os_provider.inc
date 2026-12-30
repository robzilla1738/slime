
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

#if defined(SLIME_USE_EPOLL)
static uint64_t os_clock_now_ns(void *ctx);
static size_t os_clock_timer_poll(void *ctx, uint64_t *out_ids, size_t max_ids);
#endif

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
    uint64_t now = os_clock_now_ns(o);
    for (size_t i = 0; i < o->timer_count; i++) {
        if (o->timers[i].deadline_ns <= now) { wait_ms = 0; break; }
        uint64_t d = o->timers[i].deadline_ns - now;
        uint64_t rem = (d > UINT64_MAX - 999999ULL) ? (uint64_t)INT_MAX : (d + 999999ULL) / 1000000ULL;
        if (rem < (uint64_t)wait_ms) wait_ms = (int)rem;
    }
    int n = epoll_wait(o->reactor_fd, evs, cap, wait_ms);
    if (n < 0) return (errno == EINTR) ? SLIME_IO_OK : map_errno(errno);
    size_t out = 0;
    for (int i = 0; i < n && out < (size_t)cap; i++) {
        uint32_t mask = 0;
        if (evs[i].events & EPOLLIN) mask |= SLIME_EV_READ;
        if (evs[i].events & EPOLLOUT) mask |= SLIME_EV_WRITE;
        out_events[out].user_tag = evs[i].data.u64;
        out_events[out].events = mask;
        out++;
    }
    if (out < (size_t)cap && o->timer_count > 0) {
        uint64_t tids[32];
        size_t tn = os_clock_timer_poll(o, tids, (size_t)cap - out);
        for (size_t i = 0; i < tn; i++) {
            out_events[out].user_tag = tids[i];
            out_events[out].events = SLIME_EV_TIMER;
            out++;
        }
    }
    *out_count = out;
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
    uint64_t d = (deadline_ns > now) ? (deadline_ns - now) : 0;
    intptr_t ms = (d == 0) ? 1 : (d > (uint64_t)INT_MAX * 1000000ULL ? (intptr_t)INT_MAX : (intptr_t)((d + 999999ULL) / 1000000ULL));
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

#else /* _WIN32: IOCP / Winsock2 real OS provider */

#ifndef _WIN32_WINNT
#define _WIN32_WINNT 0x0600
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <winsock2.h>
#include <ws2tcpip.h>
#include <windows.h>
#include <direct.h>
#include <io.h>
#include <sys/stat.h>
#pragma comment(lib, "ws2_32.lib")

typedef struct {
    uint64_t id;
    uint64_t deadline_ns;
} os_timer_t;

typedef struct os_iocp_watch_t {
    OVERLAPPED ov;
    SOCKET sock;
    uint64_t user_tag;
    uint32_t events;
    int iocp_bound;
    int pending_iocp;
    int cancelled;
    struct os_iocp_watch_t *next;
} os_iocp_watch_t;

typedef struct {
    HANDLE iocp;
    const char *reactor_name;
    uint64_t origin_ns;
    os_timer_t timers[64];
    size_t timer_count;
    uint64_t next_timer_id;
    os_iocp_watch_t *watches;
    slime_rng_t fallback_rng;
} os_ctx_t;

static INIT_ONCE g_os_wsa_once = INIT_ONCE_STATIC_INIT;
static BOOL CALLBACK os_wsa_init_cb(PINIT_ONCE once, PVOID param, PVOID *ctx) {
    (void)once; (void)param; (void)ctx;
    WSADATA data;
    (void)WSAStartup(MAKEWORD(2, 2), &data);
    return TRUE;
}
static void os_wsa_ensure(void) {
    InitOnceExecuteOnce(&g_os_wsa_once, os_wsa_init_cb, NULL, NULL);
}

static uint64_t os_monotonic_raw_ns(void) {
    static LARGE_INTEGER freq = {0};
    LARGE_INTEGER counter;
    if (freq.QuadPart == 0) QueryPerformanceFrequency(&freq);
    QueryPerformanceCounter(&counter);
    if (freq.QuadPart <= 0) return 0;
    uint64_t q = (uint64_t)counter.QuadPart;
    uint64_t f = (uint64_t)freq.QuadPart;
    return (q / f) * 1000000000ULL + ((q % f) * 1000000000ULL) / f;
}

static slime_io_err_t map_win_err(DWORD e) {
    switch (e) {
        case ERROR_FILE_NOT_FOUND:
        case ERROR_PATH_NOT_FOUND: return SLIME_IO_ERR_NOT_FOUND;
        case ERROR_ALREADY_EXISTS:
        case ERROR_FILE_EXISTS: return SLIME_IO_ERR_ALREADY_EXISTS;
        case ERROR_ACCESS_DENIED:
        case WSAEACCES: return SLIME_IO_ERR_PERMISSION_DENIED;
        case WSAEWOULDBLOCK: return SLIME_IO_ERR_WOULD_BLOCK;
        case WSAECONNREFUSED: return SLIME_IO_ERR_CONN_REFUSED;
        case WSAECONNRESET:
        case WSAESHUTDOWN: return SLIME_IO_ERR_CONN_RESET;
        case ERROR_DISK_FULL: return SLIME_IO_ERR_NO_SPACE;
        case ERROR_INVALID_PARAMETER:
        case WSAEINVAL: return SLIME_IO_ERR_INVALID_INPUT;
        case WAIT_TIMEOUT:
        case WSAETIMEDOUT: return SLIME_IO_ERR_TIMED_OUT;
        default: return SLIME_IO_ERR_IO;
    }
}

static slime_io_err_t map_errno_win(int e) {
    switch (e) {
        case ENOENT: return SLIME_IO_ERR_NOT_FOUND;
        case EEXIST: return SLIME_IO_ERR_ALREADY_EXISTS;
        case EACCES:
        case EPERM: return SLIME_IO_ERR_PERMISSION_DENIED;
        case EAGAIN: return SLIME_IO_ERR_WOULD_BLOCK;
        case ENOSPC: return SLIME_IO_ERR_NO_SPACE;
        case EINVAL: return SLIME_IO_ERR_INVALID_INPUT;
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
    if (!f) return map_errno_win(errno);
    if (fseek(f, 0, SEEK_END) != 0) { fclose(f); return SLIME_IO_ERR_IO; }
    long sz = ftell(f);
    if (sz < 0) { fclose(f); return SLIME_IO_ERR_IO; }
    if (fseek(f, 0, SEEK_SET) != 0) { fclose(f); return SLIME_IO_ERR_IO; }
    uint8_t *buf = (uint8_t *)malloc((size_t)sz + 1u);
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
    if (!f) return map_errno_win(errno);
    if (len > 0 && fwrite(data, 1, len, f) != len) {
        int e = errno;
        fclose(f);
        return map_errno_win(e);
    }
    if (fclose(f) != 0) return map_errno_win(errno);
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
    if (MoveFileExA(from, to, MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)) {
        return SLIME_IO_OK;
    }
    return map_win_err(GetLastError());
}

static slime_io_err_t os_fs_sync(void *ctx, const char *path) {
    (void)ctx;
    HANDLE h = CreateFileA(
        path, GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        NULL, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, NULL);
    if (h == INVALID_HANDLE_VALUE) {
        h = CreateFileA(
            path, GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            NULL, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, NULL);
        if (h == INVALID_HANDLE_VALUE) return map_win_err(GetLastError());
    }
    BOOL ok = FlushFileBuffers(h);
    DWORD e = GetLastError();
    CloseHandle(h);
    return (ok || e == ERROR_ACCESS_DENIED) ? SLIME_IO_OK : map_win_err(e);
}

static slime_io_err_t os_fs_remove(void *ctx, const char *path) {
    (void)ctx;
    DWORD attr = GetFileAttributesA(path);
    if (attr == INVALID_FILE_ATTRIBUTES) return map_win_err(GetLastError());
    BOOL ok = (attr & FILE_ATTRIBUTE_DIRECTORY) ? RemoveDirectoryA(path) : DeleteFileA(path);
    return ok ? SLIME_IO_OK : map_win_err(GetLastError());
}

static slime_io_err_t os_fs_mkdir_all(void *ctx, const char *path) {
    (void)ctx;
    char *copy = dup_str(path);
    if (!copy) return SLIME_IO_ERR_OTHER;
    size_t n = strlen(copy);
    for (size_t i = 1; i <= n; i++) {
        if (copy[i] == '/' || copy[i] == '\\' || copy[i] == '\0') {
            char saved = copy[i];
            copy[i] = '\0';
            if (copy[0] != '\0' && !(i == 2 && copy[1] == ':')) {
                if (_mkdir(copy) != 0 && errno != EEXIST) {
                    int e = errno;
                    free(copy);
                    return map_errno_win(e);
                }
            }
            copy[i] = saved;
        }
    }
    free(copy);
    return SLIME_IO_OK;
}

static slime_io_err_t os_fs_read_dir(void *ctx, const char *path, char ***out_names, size_t *out_count) {
    (void)ctx;
    size_t plen = strlen(path);
    char *pattern = (char *)malloc(plen + 3u);
    if (!pattern) return SLIME_IO_ERR_OTHER;
    memcpy(pattern, path, plen);
    pattern[plen] = '\\';
    pattern[plen + 1u] = '*';
    pattern[plen + 2u] = '\0';
    WIN32_FIND_DATAA fd;
    HANDLE h = FindFirstFileA(pattern, &fd);
    free(pattern);
    if (h == INVALID_HANDLE_VALUE) return map_win_err(GetLastError());
    size_t cap = 16, count = 0;
    char **names = (char **)malloc(cap * sizeof(char *));
    if (!names) { FindClose(h); return SLIME_IO_ERR_OTHER; }
    do {
        if (strcmp(fd.cFileName, ".") == 0 || strcmp(fd.cFileName, "..") == 0) continue;
        if (count == cap) {
            cap *= 2u;
            char **next = (char **)realloc(names, cap * sizeof(char *));
            if (!next) { slime_io_free_names(names, count); FindClose(h); return SLIME_IO_ERR_OTHER; }
            names = next;
        }
        names[count] = dup_str(fd.cFileName);
        if (!names[count]) { slime_io_free_names(names, count); FindClose(h); return SLIME_IO_ERR_OTHER; }
        count++;
    } while (FindNextFileA(h, &fd));
    FindClose(h);
    if (count > 1) qsort(names, count, sizeof(char *), cmp_str_ptr);
    *out_names = names;
    *out_count = count;
    return SLIME_IO_OK;
}

static slime_io_err_t os_fs_stat(void *ctx, const char *path, slime_fs_meta_t *out_meta) {
    (void)ctx;
    struct _stat64 st;
    if (_stat64(path, &st) != 0) return map_errno_win(errno);
    out_meta->path_hash = slime_fnv1a64(path, strlen(path));
    uint64_t dev = (uint64_t)st.st_dev;
    out_meta->dev_inode = ((dev << 32) | (dev >> 32)) ^ (uint64_t)st.st_ino;
    out_meta->size = (uint64_t)st.st_size;
    out_meta->mtime_ns = (uint64_t)st.st_mtime * 1000000000ULL;
    return SLIME_IO_OK;
}

static int set_sock_nonblock(SOCKET s) {
    u_long nb = 1;
    return ioctlsocket(s, FIONBIO, &nb);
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
    os_wsa_ensure();
    SOCKET s = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    if (s == INVALID_SOCKET) return map_win_err((DWORD)WSAGetLastError());
    int yes = 1;
    setsockopt(s, SOL_SOCKET, SO_REUSEADDR, (const char *)&yes, (int)sizeof(yes));
    struct sockaddr_in sin;
    to_in_addr(addr, &sin);
    if (bind(s, (struct sockaddr *)&sin, (int)sizeof(sin)) != 0 ||
        listen(s, 256) != 0 ||
        set_sock_nonblock(s) != 0) {
        DWORD e = (DWORD)WSAGetLastError();
        closesocket(s);
        return map_win_err(e);
    }
    int slen = (int)sizeof(sin);
    if (getsockname(s, (struct sockaddr *)&sin, &slen) == 0 && out_bound) {
        *out_bound = from_in_addr(&sin);
    }
    *out_listener = (uint64_t)(uintptr_t)s;
    return SLIME_IO_OK;
}

static slime_io_err_t os_net_tcp_accept(void *ctx, uint64_t listener, uint64_t *out_stream, slime_sockaddr_t *out_peer) {
    (void)ctx;
    struct sockaddr_in sin;
    int slen = (int)sizeof(sin);
    SOCKET s = accept((SOCKET)(uintptr_t)listener, (struct sockaddr *)&sin, &slen);
    if (s == INVALID_SOCKET) return map_win_err((DWORD)WSAGetLastError());
    if (set_sock_nonblock(s) != 0) {
        DWORD e = (DWORD)WSAGetLastError();
        closesocket(s);
        return map_win_err(e);
    }
    *out_stream = (uint64_t)(uintptr_t)s;
    if (out_peer) *out_peer = from_in_addr(&sin);
    return SLIME_IO_OK;
}

static slime_io_err_t os_net_tcp_connect(void *ctx, slime_sockaddr_t addr, uint64_t *out_stream) {
    (void)ctx;
    os_wsa_ensure();
    SOCKET s = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    if (s == INVALID_SOCKET) return map_win_err((DWORD)WSAGetLastError());
    struct sockaddr_in sin;
    to_in_addr(addr, &sin);
    if (set_sock_nonblock(s) != 0) {
        DWORD e = (DWORD)WSAGetLastError();
        closesocket(s);
        return map_win_err(e);
    }
    if (connect(s, (struct sockaddr *)&sin, (int)sizeof(sin)) != 0) {
        int e = WSAGetLastError();
        if (e != WSAEWOULDBLOCK && e != WSAEINPROGRESS) {
            closesocket(s);
            return map_win_err((DWORD)e);
        }
    }
    *out_stream = (uint64_t)(uintptr_t)s;
    return SLIME_IO_OK;
}

static slime_io_err_t os_net_tcp_read(void *ctx, uint64_t stream, uint8_t *buf, size_t cap, size_t *out_read) {
    (void)ctx;
    int chunk = cap > (size_t)INT_MAX ? INT_MAX : (int)cap;
    int n = recv((SOCKET)(uintptr_t)stream, (char *)buf, chunk, 0);
    if (n == SOCKET_ERROR) return map_win_err((DWORD)WSAGetLastError());
    *out_read = (size_t)n;
    return SLIME_IO_OK;
}

static slime_io_err_t os_net_tcp_write(void *ctx, uint64_t stream, const uint8_t *buf, size_t len, size_t *out_written) {
    (void)ctx;
    int chunk = len > (size_t)INT_MAX ? INT_MAX : (int)len;
    int n = send((SOCKET)(uintptr_t)stream, (const char *)buf, chunk, 0);
    if (n == SOCKET_ERROR) return map_win_err((DWORD)WSAGetLastError());
    *out_written = (size_t)n;
    return SLIME_IO_OK;
}

static void os_net_close_fd(void *ctx, uint64_t fd) {
    os_ctx_t *o = (os_ctx_t *)ctx;
    SOCKET s = (SOCKET)(uintptr_t)fd;
    if (o) {
        os_iocp_watch_t **pp = &o->watches;
        while (*pp) {
            if ((*pp)->sock == s) {
                os_iocp_watch_t *w = *pp;
                if (w->pending_iocp) {
                    /* Keep OVERLAPPED alive until IOCP dequeues the aborted packet. */
                    w->cancelled = 1;
                    (void)CancelIoEx((HANDLE)s, &w->ov);
                    pp = &w->next;
                } else {
                    *pp = w->next;
                    free(w);
                }
            } else {
                pp = &(*pp)->next;
            }
        }
    }
    closesocket(s);
}

static slime_io_err_t os_net_dns_resolve(void *ctx, const char *host, uint8_t out_ip[4]) {
    (void)ctx;
    os_wsa_ensure();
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
    SOCKET s = (SOCKET)(uintptr_t)handle;
    os_iocp_watch_t *existing = NULL;
    for (os_iocp_watch_t *cur = o->watches; cur; cur = cur->next) {
        if (cur->sock == s && !cur->cancelled) { existing = cur; break; }
    }
    int bound_to_iocp = 1;
    if (CreateIoCompletionPort((HANDLE)s, o->iocp, (ULONG_PTR)user_tag, 0) == NULL) {
        DWORD e = GetLastError();
        if (e != ERROR_INVALID_PARAMETER) return map_win_err(e);
        if (!existing || !existing->iocp_bound) bound_to_iocp = 0;
    }
    os_iocp_watch_t *w = existing ? existing : (os_iocp_watch_t *)calloc(1, sizeof(*w));
    if (!w) return SLIME_IO_ERR_OTHER;
    w->sock = s;
    w->user_tag = user_tag;
    w->events = events;
    w->iocp_bound = bound_to_iocp;
    if (!existing) {
        w->next = o->watches;
        o->watches = w;
    }
    int listening = 0;
    int optlen = (int)sizeof(listening);
    if (bound_to_iocp && !w->pending_iocp &&
        (events & SLIME_EV_READ) && !(events & SLIME_EV_WRITE) &&
        getsockopt(s, SOL_SOCKET, SO_ACCEPTCONN, (char *)&listening, &optlen) == 0 && listening == 0) {
        memset(&w->ov, 0, sizeof(w->ov));
        WSABUF empty = { 0, NULL };
        DWORD flags = 0, got = 0;
        int wrc = WSARecv(s, &empty, 1, &got, &flags, &w->ov, NULL);
        if (wrc == SOCKET_ERROR && WSAGetLastError() != WSA_IO_PENDING) {
            DWORD e = (DWORD)WSAGetLastError();
            if (!existing) {
                o->watches = w->next;
                free(w);
            }
            return map_win_err(e);
        }
        w->pending_iocp = 1;
    }
    return SLIME_IO_OK;
}

static uint64_t os_clock_now_ns(void *ctx) {
    os_ctx_t *o = (os_ctx_t *)ctx;
    uint64_t now = os_monotonic_raw_ns();
    return (now >= o->origin_ns) ? (now - o->origin_ns) : 0;
}

static uint64_t os_clock_unix_ms(void *ctx) {
    (void)ctx;
    FILETIME ft;
    GetSystemTimeAsFileTime(&ft);
    ULARGE_INTEGER uli;
    uli.LowPart = ft.dwLowDateTime;
    uli.HighPart = ft.dwHighDateTime;
    return (uli.QuadPart - 116444736000000000ULL) / 10000ULL;
}

static slime_io_err_t os_reactor_poll(void *ctx, uint64_t timeout_ms, slime_reactor_event_t *out_events, size_t max_events, size_t *out_count) {
    os_ctx_t *o = (os_ctx_t *)ctx;
    *out_count = 0;
    if (max_events == 0) return SLIME_IO_OK;
    uint64_t deadline = UINT64_MAX;
    if (timeout_ms != UINT64_MAX && timeout_ms <= UINT64_MAX / 1000000ULL) {
        uint64_t start = os_clock_now_ns(ctx);
        uint64_t span = timeout_ms * 1000000ULL;
        deadline = (span <= UINT64_MAX - start) ? (start + span) : UINT64_MAX;
    }
    size_t out_n = 0;
    for (;;) {
        uint64_t now = os_clock_now_ns(ctx);
        /* Fire any due timers first. */
        size_t keep = 0;
        for (size_t i = 0; i < o->timer_count; i++) {
            if (o->timers[i].deadline_ns <= now && out_n < max_events) {
                out_events[out_n].user_tag = o->timers[i].id;
                out_events[out_n].events = SLIME_EV_TIMER;
                out_n++;
            } else {
                o->timers[keep++] = o->timers[i];
            }
        }
        o->timer_count = keep;
        if (out_n > 0) {
            *out_count = out_n;
            return SLIME_IO_OK;
        }
        /* Check any listener/write/non-IOCP watches via non-blocking WSAPoll (no fixed 64 cap). */
        size_t total_watches = 0;
        for (os_iocp_watch_t *w = o->watches; w; w = w->next) {
            if (!w->cancelled && !w->pending_iocp) total_watches++;
        }
        WSAPOLLFD stack_pfds[64];
        os_iocp_watch_t *stack_pmap[64];
        WSAPOLLFD *pfds = (total_watches <= 64u) ? stack_pfds : (WSAPOLLFD *)malloc(total_watches * sizeof(*pfds));
        os_iocp_watch_t **pmap = (total_watches <= 64u) ? stack_pmap : (os_iocp_watch_t **)malloc(total_watches * sizeof(*pmap));
        ULONG pn = 0;
        if (pfds && pmap) {
            for (os_iocp_watch_t *w = o->watches; w && pn < (ULONG)total_watches; w = w->next) {
                if (w->cancelled || w->pending_iocp) continue;
                int listening = 0;
                int optlen = (int)sizeof(listening);
                int is_listen = (getsockopt(w->sock, SOL_SOCKET, SO_ACCEPTCONN, (char *)&listening, &optlen) == 0 && listening != 0);
                if (is_listen || (w->events & SLIME_EV_WRITE) || !w->iocp_bound) {
                    pfds[pn].fd = w->sock;
                    pfds[pn].events = (short)(((w->events & SLIME_EV_READ) ? POLLIN : 0) | ((w->events & SLIME_EV_WRITE) ? POLLOUT : 0));
                    pfds[pn].revents = 0;
                    pmap[pn] = w;
                    pn++;
                }
            }
            if (pn > 0) {
                int pr = WSAPoll(pfds, pn, 0);
                if (pr > 0) {
                    for (ULONG i = 0; i < pn && out_n < max_events; i++) {
                        if (!pfds[i].revents) continue;
                        uint32_t mask = 0;
                        if (pfds[i].revents & POLLIN) mask |= SLIME_EV_READ;
                        if (pfds[i].revents & POLLOUT) mask |= SLIME_EV_WRITE;
                        out_events[out_n].user_tag = pmap[i]->user_tag;
                        out_events[out_n].events = mask;
                        out_n++;
                    }
                    if (out_n > 0) {
                        if (pfds != stack_pfds) free(pfds);
                        if (pmap != stack_pmap) free(pmap);
                        *out_count = out_n;
                        return SLIME_IO_OK;
                    }
                }
            }
        }
        if (pfds != stack_pfds) free(pfds);
        if (pmap != stack_pmap) free(pmap);
        DWORD wait_ms = INFINITE;
        uint64_t next_dl = deadline;
        for (size_t i = 0; i < o->timer_count; i++) {
            if (o->timers[i].deadline_ns < next_dl) next_dl = o->timers[i].deadline_ns;
        }
        if (pn > 0) {
            wait_ms = (next_dl == UINT64_MAX || next_dl > now + 5000000ULL) ? 5u : (DWORD)((next_dl - now + 999999ULL) / 1000000ULL);
        } else if (next_dl != UINT64_MAX) {
            if (next_dl <= now) { *out_count = 0; return SLIME_IO_OK; }
            uint64_t ms = (next_dl - now + 999999ULL) / 1000000ULL;
            wait_ms = (ms > 0x7fffffffULL) ? 0x7fffffffUL : (DWORD)ms;
        }
        OVERLAPPED_ENTRY entries[32];
        ULONG cap = (ULONG)(max_events < 32u ? max_events : 32u);
        ULONG got = 0;
        if (GetQueuedCompletionStatusEx(o->iocp, entries, cap, &got, wait_ms, FALSE)) {
            for (ULONG i = 0; i < got; i++) {
                os_iocp_watch_t *w = (os_iocp_watch_t *)entries[i].lpOverlapped;
                if (!w) continue;
                os_iocp_watch_t **pp = &o->watches;
                while (*pp && *pp != w) pp = &(*pp)->next;
                if (*pp == w) *pp = w->next;
                w->pending_iocp = 0;
                if (!w->cancelled && out_n < max_events) {
                    out_events[out_n].user_tag = w->user_tag;
                    out_events[out_n].events = w->events;
                    out_n++;
                }
                free(w);
            }
            if (out_n > 0) { *out_count = out_n; return SLIME_IO_OK; }
        }
        if (deadline != UINT64_MAX && os_clock_now_ns(ctx) >= deadline) {
            *out_count = 0;
            return SLIME_IO_OK;
        }
    }
}

static uint64_t os_clock_timer_add(void *ctx, uint64_t deadline_ns) {
    os_ctx_t *o = (os_ctx_t *)ctx;
    if (o->timer_count >= 64) return 0;
    uint64_t id = o->next_timer_id++;
    o->timers[o->timer_count].id = id;
    o->timers[o->timer_count].deadline_ns = deadline_ns;
    o->timer_count++;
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
    return slime_rng_next_u64(&o->fallback_rng);
}

static void os_destroy(void *ctx) {
    os_ctx_t *o = (os_ctx_t *)ctx;
    if (!o) return;
    int pending = 0;
    for (os_iocp_watch_t *w = o->watches; w; w = w->next) {
        if (w->pending_iocp) {
            w->cancelled = 1;
            (void)CancelIoEx((HANDLE)w->sock, &w->ov);
            pending++;
        }
    }
    ULONGLONG end_ms = GetTickCount64() + 100ULL;
    while (pending > 0 && GetTickCount64() < end_ms) {
        OVERLAPPED_ENTRY entries[32];
        ULONG got = 0;
        if (!GetQueuedCompletionStatusEx(o->iocp, entries, 32, &got, 10u, FALSE)) continue;
        for (ULONG i = 0; i < got; i++) {
            os_iocp_watch_t *w = (os_iocp_watch_t *)entries[i].lpOverlapped;
            if (!w) continue;
            os_iocp_watch_t **pp = &o->watches;
            while (*pp && *pp != w) pp = &(*pp)->next;
            if (*pp == w) *pp = w->next;
            w->pending_iocp = 0;
            pending--;
            free(w);
        }
    }
    while (o->watches) {
        os_iocp_watch_t *w = o->watches;
        o->watches = w->next;
        if (!w->pending_iocp) free(w);
    }
    if (o->iocp) CloseHandle(o->iocp);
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
    os_wsa_ensure();
    os_ctx_t *o = (os_ctx_t *)calloc(1, sizeof(os_ctx_t));
    if (!o) return SLIME_IO_ERR_OTHER;
    o->iocp = CreateIoCompletionPort(INVALID_HANDLE_VALUE, NULL, 0, 1);
    if (!o->iocp) {
        DWORD e = GetLastError();
        free(o);
        return map_win_err(e);
    }
    o->reactor_name = "iocp";
    o->origin_ns = os_monotonic_raw_ns();
    o->next_timer_id = 1;
    slime_rng_seed(&o->fallback_rng, o->origin_ns ^ 0x517cc1b727220a95ULL);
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

#endif
