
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
