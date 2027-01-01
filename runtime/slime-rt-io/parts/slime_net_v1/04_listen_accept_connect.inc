
static slime_io_err_t listen_ss(
    slime_net_v1_t *net,
    int is_v6,
    const uint8_t ip[16],
    uint16_t port,
    uint64_t *out_listener,
    slime_sockaddr_t *out_bound) {
    if (!rules_match_ip(net->listen_rules, net->listen_count, is_v6, ip, port)) {
        return SLIME_IO_ERR_PERMISSION_DENIED;
    }
    if (net->max_conns > 0u && atomic_load_explicit(&net->live_listeners, memory_order_relaxed) >= net->max_conns) {
        return SLIME_IO_ERR_LIMIT_EXCEEDED;
    }
    int fd = socket(is_v6 ? AF_INET6 : AF_INET, SOCK_STREAM, 0);
    if (fd < 0) return map_net_errno(errno);
    int yes = 1;
    (void)setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &yes, (socklen_t)sizeof(yes));
    if (is_v6) {
        (void)setsockopt(fd, IPPROTO_IPV6, IPV6_V6ONLY, &yes, (socklen_t)sizeof(yes));
    }
    disable_sigpipe(fd);
    struct sockaddr_storage ss;
    socklen_t slen = 0;
    to_ss(is_v6, ip, port, &ss, &slen);
    if (bind(fd, (struct sockaddr *)&ss, slen) != 0 || listen(fd, 1024) != 0 || set_nonblock(fd) != 0) {
        int e = errno;
        close(fd);
        return map_net_errno(e);
    }
    struct sockaddr_storage bound_ss;
    socklen_t blen = sizeof(bound_ss);
    if (getsockname(fd, (struct sockaddr *)&bound_ss, &blen) == 0 && out_bound) {
        *out_bound = from_ss(&bound_ss);
    }
    pthread_mutex_lock(&net->mu);
    if ((net->max_conns > 0u && atomic_load_explicit(&net->live_listeners, memory_order_relaxed) >= net->max_conns)
        || !alloc_net_slot(&net->listeners, net->chunk_base_size, net->max_conns, net->dynamic_cap,
                           &net->next_listener_hint, fd, out_listener)) {
        pthread_mutex_unlock(&net->mu);
        close(fd);
        return SLIME_IO_ERR_LIMIT_EXCEEDED;
    }
    atomic_fetch_add_explicit(&net->live_listeners, 1, memory_order_release);
    pthread_mutex_unlock(&net->mu);
    return SLIME_IO_OK;
}

slime_io_err_t slime_net_v1_tcp_listen(
    slime_net_v1_t *net,
    slime_sockaddr_t addr,
    uint64_t *out_listener,
    slime_sockaddr_t *out_bound) {
    if (!net || !out_listener) return SLIME_IO_ERR_INVALID_INPUT;
    uint8_t ip[16];
    memset(ip, 0, sizeof(ip));
    memcpy(ip, addr.ip, 4u);
    return listen_ss(net, 0, ip, addr.port, out_listener, out_bound);
}

slime_io_err_t slime_net_v1_tcp_listen_addr(
    slime_net_v1_t *net,
    const char *addr_str,
    size_t addr_len,
    uint64_t *out_listener,
    slime_sockaddr_t *out_bound) {
    if (!net || !out_listener || !addr_str) return SLIME_IO_ERR_INVALID_INPUT;
    int is_v6 = 0;
    uint8_t ip[16];
    uint16_t port = 0u;
    if (!parse_ip_port_str(addr_str, addr_len, &is_v6, ip, &port)) {
        return SLIME_IO_ERR_INVALID_INPUT;
    }
    return listen_ss(net, is_v6, ip, port, out_listener, out_bound);
}

enum { SOCK_QUERY_LOCAL = 0, SOCK_QUERY_PEER = 1 };

static slime_io_err_t sock_addr_query(
    const net_slot_table_t *table, size_t chunk_base_size,
    uint64_t handle, int kind, slime_sockaddr_t *out_addr) {
    if (!out_addr) return SLIME_IO_ERR_INVALID_INPUT;
    if (!slime_handle_valid(handle)) return SLIME_IO_ERR_STALE_HANDLE;
    net_slot_t *s = slot_table_at(table, chunk_base_size, (size_t)(slime_handle_slot(handle) - 1u));
    if (!s) return SLIME_IO_ERR_STALE_HANDLE;
    pthread_mutex_lock(&s->mu);
    if (!s->used || s->exhausted || s->gen != slime_handle_gen(handle) || s->fd < 0) {
        pthread_mutex_unlock(&s->mu);
        return SLIME_IO_ERR_STALE_HANDLE;
    }
    struct sockaddr_storage ss;
    socklen_t slen = sizeof(ss);
    int rc = (kind == SOCK_QUERY_PEER)
        ? getpeername(s->fd, (struct sockaddr *)&ss, &slen)
        : getsockname(s->fd, (struct sockaddr *)&ss, &slen);
    int e = errno;
    pthread_mutex_unlock(&s->mu);
    if (rc != 0) return map_net_errno(e);
    *out_addr = from_ss(&ss);
    return SLIME_IO_OK;
}

slime_io_err_t slime_net_v1_tcp_local_addr(const slime_net_v1_t *net, uint64_t listener, slime_sockaddr_t *out_addr) {
    if (!net) return SLIME_IO_ERR_INVALID_INPUT;
    return sock_addr_query(&net->listeners, net->chunk_base_size, listener, SOCK_QUERY_LOCAL, out_addr);
}

slime_io_err_t slime_net_v1_tcp_peer_addr(const slime_net_v1_t *net, uint64_t stream, slime_sockaddr_t *out_addr) {
    if (!net) return SLIME_IO_ERR_INVALID_INPUT;
    return sock_addr_query(&net->streams, net->chunk_base_size, stream, SOCK_QUERY_PEER, out_addr);
}

#ifdef SLIME_STORE_RECORDING
extern _Atomic uint8_t slime_record_enabled;
extern int slime_runtime_record_replay_peer(uint16_t port);

/* A native proof owns one IPv4 loopback listener. Other listeners and
 * ordinary recorded runs accept clients exactly as production does. */
static int replay_peer(int fd, const struct sockaddr_storage *peer) {
    if (!atomic_load_explicit(&slime_record_enabled, memory_order_relaxed)) return 1;
    const char *value = getenv("SLIME_REPLAY_LISTENER");
    uint16_t port = 0;
    if (!value || !parse_port_strict(value, strlen(value), 0, &port)) return 1;
    struct sockaddr_storage local;
    socklen_t len = sizeof(local);
    if (getsockname(fd, (struct sockaddr *)&local, &len) != 0) return -1;
    static const uint8_t loopback[4] = {127, 0, 0, 1};
    slime_sockaddr_t addr = from_ss(&local);
    if (local.ss_family != AF_INET || addr.port != port || memcmp(addr.ip, loopback, 4u)) return 1;
    slime_sockaddr_t remote = from_ss(peer);
    if (peer->ss_family != AF_INET || memcmp(remote.ip, loopback, 4u)) return 0;
    return slime_runtime_record_replay_peer(remote.port);
}
#endif

slime_io_err_t slime_net_v1_tcp_accept(
    slime_net_v1_t *net,
    uint64_t listener,
    uint64_t deadline_ns,
    uint64_t *out_stream,
    slime_sockaddr_t *out_peer) {
    if (!net || !out_stream) return SLIME_IO_ERR_INVALID_INPUT;
    if (!slime_handle_valid(listener)) return SLIME_IO_ERR_STALE_HANDLE;
    uint32_t lgen = slime_handle_gen(listener);
    int lfd = -1;
    net_slot_t *l = slot_acquire(&net->listeners, net->chunk_base_size, listener, &lfd, NULL);
    if (!l) return SLIME_IO_ERR_STALE_HANDLE;
    if (net->max_conns > 0u && atomic_load_explicit(&net->live_streams, memory_order_relaxed) >= net->max_conns) {
        slot_release(net, l, 1);
        return SLIME_IO_ERR_LIMIT_EXCEEDED;
    }
    slime_io_err_t ret = SLIME_IO_OK;
    unsigned retries = 0;
    for (;;) {
        if (atomic_load_explicit(&l->closing, memory_order_acquire) || l->gen != lgen) {
            ret = SLIME_IO_ERR_CLOSED;
            break;
        }
        struct sockaddr_storage ss;
        socklen_t slen = sizeof(ss);
        int fd = accept(lfd, (struct sockaddr *)&ss, &slen);
        int e = fd < 0 ? errno : 0;
#ifdef SLIME_STORE_RECORDING
        if (fd >= 0) {
            int allowed = replay_peer(fd, &ss);
            if (allowed <= 0) {
                close(fd);
                if (allowed < 0) { ret = SLIME_IO_ERR_IO; break; }
                /* Use the same bounded retry path as a peer that hung up
                 * before accept. Never allocate or record a Slime handle. */
                fd = -1;
                e = ECONNABORTED;
            }
        }
#endif
        if (fd >= 0) {
            int yes = 1;
            disable_sigpipe(fd);
            (void)setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, &yes, (socklen_t)sizeof(yes));
            if (set_nonblock(fd) != 0) { int ne = errno; close(fd); ret = map_net_errno(ne); break; }
            pthread_mutex_lock(&net->mu);
            if ((net->max_conns > 0u && atomic_load_explicit(&net->live_streams, memory_order_relaxed) >= net->max_conns)
                || !alloc_net_slot(&net->streams, net->chunk_base_size, net->max_conns, net->dynamic_cap,
                                   &net->next_stream_hint, fd, out_stream)) {
                pthread_mutex_unlock(&net->mu);
                close(fd);
                ret = SLIME_IO_ERR_LIMIT_EXCEEDED;
                break;
            }
            atomic_fetch_add_explicit(&net->live_streams, 1, memory_order_release);
            pthread_mutex_unlock(&net->mu);
            if (out_peer) *out_peer = from_ss(&ss);
            ret = SLIME_IO_OK;
            break;
        }
        if (e == EINTR || e == ECONNABORTED
#ifdef EPROTO
            || e == EPROTO
#endif
        ) {
            if (deadline_ns == 0) {
                if (++retries >= 32u) { ret = SLIME_IO_ERR_WOULD_BLOCK; break; }
            } else if (deadline_ns != UINT64_MAX && net_now_ns() >= deadline_ns) {
                ret = SLIME_IO_ERR_TIMED_OUT;
                break;
            }
            continue;
        }
        if (e != EAGAIN && e != EWOULDBLOCK) { ret = map_net_errno(e); break; }
        if (deadline_ns == 0) { ret = SLIME_IO_ERR_WOULD_BLOCK; break; }
        int w = wait_fd_closing(lfd, POLLIN, deadline_ns, NULL, &l->closing);
        if (w == -3 || atomic_load_explicit(&l->closing, memory_order_acquire)) { ret = SLIME_IO_ERR_CLOSED; break; }
        if (w == -2) { ret = SLIME_IO_ERR_TIMED_OUT; break; }
        if (w < 0) { ret = map_net_errno(errno); break; }
    }
    slot_release(net, l, 1);
    return ret;
}

static slime_io_err_t connect_one_ss(
    slime_net_v1_t *net,
    const struct sockaddr_storage *ss,
    socklen_t slen,
    uint64_t deadline_ns,
    uint64_t *out_stream) {
    if (net->max_conns > 0u && atomic_load_explicit(&net->live_streams, memory_order_relaxed) >= net->max_conns) {
        return SLIME_IO_ERR_LIMIT_EXCEEDED;
    }
    int fd = socket(ss->ss_family, SOCK_STREAM, 0);
    if (fd < 0) return map_net_errno(errno);
    disable_sigpipe(fd);
    int yes = 1;
    (void)setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, &yes, (socklen_t)sizeof(yes));
    if (set_nonblock(fd) != 0) { int e = errno; close(fd); return map_net_errno(e); }
    if (connect(fd, (const struct sockaddr *)ss, slen) != 0) {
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
    if ((net->max_conns > 0u && atomic_load_explicit(&net->live_streams, memory_order_relaxed) >= net->max_conns)
        || !alloc_net_slot(&net->streams, net->chunk_base_size, net->max_conns, net->dynamic_cap,
                           &net->next_stream_hint, fd, out_stream)) {
        pthread_mutex_unlock(&net->mu);
        close(fd);
        return SLIME_IO_ERR_LIMIT_EXCEEDED;
    }
    atomic_fetch_add_explicit(&net->live_streams, 1, memory_order_release);
    pthread_mutex_unlock(&net->mu);
    return SLIME_IO_OK;
}

slime_io_err_t slime_net_v1_tcp_connect(
    slime_net_v1_t *net,
    slime_sockaddr_t addr,
    uint64_t deadline_ns,
    uint64_t *out_stream) {
    if (!net || !out_stream) return SLIME_IO_ERR_INVALID_INPUT;
    uint8_t ip[16];
    memset(ip, 0, sizeof(ip));
    memcpy(ip, addr.ip, 4u);
    if (!rules_match_ip(net->connect_rules, net->connect_count, 0, ip, addr.port)) {
        return SLIME_IO_ERR_PERMISSION_DENIED;
    }
    struct sockaddr_in sin;
    to_sin(addr, &sin);
    struct sockaddr_storage ss;
    memset(&ss, 0, sizeof(ss));
    memcpy(&ss, &sin, sizeof(sin));
    return connect_one_ss(net, &ss, (socklen_t)sizeof(sin), deadline_ns, out_stream);
}

/* Validates EVERY resolved address against the anti-SSRF blocklist and connects
 * directly to the validated sockaddr list without re-resolving DNS. */
slime_io_err_t slime_net_v1_tcp_connect_host_with_addrs(
    slime_net_v1_t *net,
    const char *host,
    size_t host_len,
    uint32_t port,
    const struct sockaddr_storage *addrs,
    size_t addr_count,
    uint64_t deadline_ns,
    uint64_t *out_stream) {
    if (!net || !out_stream || !host || port == 0u || port > 65535u) {
        return SLIME_IO_ERR_INVALID_INPUT;
    }
    char norm[256];
    if (!normalize_hostname_c(host, host_len, norm, sizeof(norm))) {
        return SLIME_IO_ERR_INVALID_INPUT;
    }
    if (!rules_match_host(net->connect_rules, net->connect_count, norm, (uint16_t)port)) {
        return SLIME_IO_ERR_PERMISSION_DENIED;
    }
    if (addr_count == 0u || !addrs) return SLIME_IO_ERR_NOT_FOUND;
    for (size_t i = 0; i < addr_count; i++) {
        if (is_forbidden_sockaddr((const struct sockaddr *)&addrs[i])) {
            return SLIME_IO_ERR_PERMISSION_DENIED;
        }
    }
    slime_io_err_t last_err = SLIME_IO_ERR_NOT_FOUND;
    for (size_t i = 0; i < addr_count; i++) {
        struct sockaddr_storage target = addrs[i];
        socklen_t slen = 0;
        if (target.ss_family == AF_INET) {
            ((struct sockaddr_in *)&target)->sin_port = htons((uint16_t)port);
            slen = (socklen_t)sizeof(struct sockaddr_in);
        } else if (target.ss_family == AF_INET6) {
            ((struct sockaddr_in6 *)&target)->sin6_port = htons((uint16_t)port);
            slen = (socklen_t)sizeof(struct sockaddr_in6);
        } else {
            return SLIME_IO_ERR_PERMISSION_DENIED;
        }
        last_err = connect_one_ss(net, &target, slen, deadline_ns, out_stream);
        if (last_err == SLIME_IO_OK || last_err == SLIME_IO_ERR_TIMED_OUT || last_err == SLIME_IO_ERR_LIMIT_EXCEEDED) {
            return last_err;
        }
    }
    return last_err;
}

typedef struct net_dns_job {
    _Atomic int refs;
    char host[256];
    uint16_t port;
    slime_net_dns_fn hook;
    struct sockaddr_storage *addrs;
    size_t count;
    slime_io_err_t err;
    pthread_mutex_t mu;
    pthread_cond_t cv;
    int done;
    struct net_dns_job *next;
} net_dns_job_t;

static void net_dns_job_unref(net_dns_job_t *job) {
    if (atomic_fetch_sub_explicit(&job->refs, 1, memory_order_acq_rel) == 1) {
        free(job->addrs);
        pthread_cond_destroy(&job->cv);
        pthread_mutex_destroy(&job->mu);
        free(job);
    }
}

static void net_dns_job_destroy_cb(void *ctx) {
    net_dns_job_unref((net_dns_job_t *)ctx);
}

static int net_dns_job_run(void *ctx) {
    net_dns_job_t *job = (net_dns_job_t *)ctx;
    if (job->hook) {
        struct sockaddr_storage *list = NULL;
        size_t count = 0;
        int rc = job->hook(job->host, job->port, &list, &count);
        if (rc != 0) {
            free(list);
            job->err = SLIME_IO_ERR_NOT_FOUND;
            return 0;
        }
        if (count == 0u || !list) {
            free(list);
            job->err = SLIME_IO_ERR_NOT_FOUND;
            return 0;
        }
        for (size_t i = 0; i < count; i++) {
            if (is_forbidden_sockaddr((const struct sockaddr *)&list[i])) {
                free(list);
                job->err = SLIME_IO_ERR_PERMISSION_DENIED;
                return 0;
            }
        }
        job->addrs = list;
        job->count = count;
        job->err = SLIME_IO_OK;
        return 0;
    }
    char port_buf[6];
    unsigned pv = job->port;
    size_t plen = 0;
    char rev[6];
    while (pv > 0u) { rev[plen++] = (char)('0' + (pv % 10u)); pv /= 10u; }
    for (size_t i = 0; i < plen; i++) port_buf[i] = rev[plen - 1u - i];
    port_buf[plen] = '\0';

    struct addrinfo hints;
    memset(&hints, 0, sizeof(hints));
    hints.ai_family = AF_UNSPEC;
    hints.ai_socktype = SOCK_STREAM;
    hints.ai_protocol = IPPROTO_TCP;
    struct addrinfo *res = NULL;
    if (getaddrinfo(job->host, port_buf, &hints, &res) != 0 || !res) {
        if (res) freeaddrinfo(res);
        job->err = SLIME_IO_ERR_NOT_FOUND;
        return 0;
    }
    size_t count = 0;
    for (const struct addrinfo *ai = res; ai; ai = ai->ai_next) count++;
    struct sockaddr_storage *list = (struct sockaddr_storage *)calloc(count, sizeof(*list));
    if (!list) {
        freeaddrinfo(res);
        job->err = SLIME_IO_ERR_OTHER;
        return 0;
    }
    size_t idx = 0;
    int bad = 0;
    for (const struct addrinfo *ai = res; ai; ai = ai->ai_next) {
        size_t min_len = (ai->ai_family == AF_INET)
            ? sizeof(struct sockaddr_in)
            : (ai->ai_family == AF_INET6 ? sizeof(struct sockaddr_in6) : 0u);
        if (min_len == 0u || ai->ai_addrlen < min_len || ai->ai_addrlen > sizeof(*list)
            || is_forbidden_sockaddr(ai->ai_addr)) {
            bad = 1;
            break;
        }
        memcpy(&list[idx++], ai->ai_addr, ai->ai_addrlen);
    }
    freeaddrinfo(res);
    if (bad || idx == 0u) {
        free(list);
        job->err = bad ? SLIME_IO_ERR_PERMISSION_DENIED : SLIME_IO_ERR_NOT_FOUND;
        return 0;
    }
    job->addrs = list;
    job->count = idx;
    job->err = SLIME_IO_OK;
    return 0;
}

/* Lazy bounded fallback DNS pool (max 4 helpers, max 64 queued) used only when
 * no runtime blocking hook is registered and a finite deadline is requested. */
enum { NET_DNS_MAX_WORKERS = 4, NET_DNS_MAX_QUEUE = 64 };
static pthread_mutex_t g_dns_mu = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t g_dns_cv = PTHREAD_COND_INITIALIZER;
static net_dns_job_t *g_dns_head = NULL;
static net_dns_job_t *g_dns_tail = NULL;
static size_t g_dns_qlen = 0;
static size_t g_dns_workers = 0;
static size_t g_dns_active = 0;
static int g_dns_stop = 0;
static int g_dns_atexit = 0;
static pthread_t g_dns_threads[NET_DNS_MAX_WORKERS];

static void *net_dns_worker_main(void *arg) {
    (void)arg;
    for (;;) {
        pthread_mutex_lock(&g_dns_mu);
        while (!g_dns_head && !g_dns_stop) pthread_cond_wait(&g_dns_cv, &g_dns_mu);
        if (g_dns_stop && !g_dns_head) {
            pthread_mutex_unlock(&g_dns_mu);
            return NULL;
        }
        net_dns_job_t *job = g_dns_head;
        g_dns_head = job->next;
        if (!g_dns_head) g_dns_tail = NULL;
        job->next = NULL;
        g_dns_qlen--;
        g_dns_active++;
        pthread_mutex_unlock(&g_dns_mu);

        (void)net_dns_job_run(job);
        pthread_mutex_lock(&job->mu);
        job->done = 1;
        pthread_cond_signal(&job->cv);
        pthread_mutex_unlock(&job->mu);

        pthread_mutex_lock(&g_dns_mu);
        g_dns_active--;
        pthread_mutex_unlock(&g_dns_mu);
        net_dns_job_unref(job);
    }
}

static void net_dns_pool_shutdown(void) {
    pthread_mutex_lock(&g_dns_mu);
    g_dns_stop = 1;
    size_t n = g_dns_workers;
    pthread_cond_broadcast(&g_dns_cv);
    pthread_mutex_unlock(&g_dns_mu);
    for (size_t i = 0; i < n; i++) (void)pthread_join(g_dns_threads[i], NULL);
}

static int net_dns_run_fallback(net_dns_job_t *job, uint64_t deadline_ns) {
    /* Consumes the runner ref (caller keeps its own ref from refs = 2). */
    pthread_mutex_lock(&g_dns_mu);
    if (!g_dns_atexit) {
        g_dns_atexit = 1;
        (void)atexit(net_dns_pool_shutdown);
    }
    if (g_dns_stop || g_dns_qlen >= NET_DNS_MAX_QUEUE) {
        int err = g_dns_stop ? -1 : -3;
        pthread_mutex_unlock(&g_dns_mu);
        net_dns_job_unref(job);
        return err;
    }
    if (g_dns_tail) g_dns_tail->next = job;
    else g_dns_head = job;
    g_dns_tail = job;
    g_dns_qlen++;
    if (g_dns_workers < NET_DNS_MAX_WORKERS && g_dns_workers < g_dns_qlen + g_dns_active) {
        if (pthread_create(&g_dns_threads[g_dns_workers], NULL, net_dns_worker_main, NULL) == 0) {
            g_dns_workers++;
        }
    }
    int no_workers = (g_dns_workers == 0);
    if (no_workers) {
        net_dns_job_t *prev = NULL;
        for (net_dns_job_t *cur = g_dns_head; cur; prev = cur, cur = cur->next) {
            if (cur == job) {
                if (prev) prev->next = cur->next;
                else g_dns_head = cur->next;
                if (g_dns_tail == cur) g_dns_tail = prev;
                cur->next = NULL;
                if (g_dns_qlen > 0) g_dns_qlen--;
                break;
            }
        }
        pthread_mutex_unlock(&g_dns_mu);
        net_dns_job_unref(job);
        return -1;
    }
    pthread_cond_signal(&g_dns_cv);
    pthread_mutex_unlock(&g_dns_mu);

    pthread_mutex_lock(&job->mu);
    while (!job->done) {
        uint64_t now = net_now_ns();
        if (now >= deadline_ns) {
            pthread_mutex_unlock(&job->mu);
            return -2;
        }
        uint64_t rem = deadline_ns - now;
        struct timespec ts;
#if defined(CLOCK_REALTIME)
        if (clock_gettime(CLOCK_REALTIME, &ts) != 0) {
            pthread_mutex_unlock(&job->mu);
            return -1;
        }
#else
        struct timeval tv;
        gettimeofday(&tv, NULL);
        ts.tv_sec = tv.tv_sec;
        ts.tv_nsec = (long)tv.tv_usec * 1000L;
#endif
        ts.tv_sec += (time_t)(rem / 1000000000ULL);
        ts.tv_nsec += (long)(rem % 1000000000ULL);
        if (ts.tv_nsec >= 1000000000L) { ts.tv_sec++; ts.tv_nsec -= 1000000000L; }
        int wrc = pthread_cond_timedwait(&job->cv, &job->mu, &ts);
        if (wrc == ETIMEDOUT && !job->done && net_now_ns() >= deadline_ns) {
            pthread_mutex_unlock(&job->mu);
            return -2;
        }
    }
    pthread_mutex_unlock(&job->mu);
    return 0;
}

static uint64_t connect_deadline_after(uint64_t timeout_ns) {
    if (timeout_ns == 0u || timeout_ns == UINT64_MAX) return timeout_ns;
    uint64_t now = net_now_ns();
    return (timeout_ns > UINT64_MAX - now) ? UINT64_MAX : (now + timeout_ns);
}

static slime_io_err_t tcp_connect_host_core(
    slime_net_v1_t *net, const char *host, size_t host_len, uint32_t port,
    uint64_t dns_deadline_ns, uint64_t connect_arg_ns, int phased, uint64_t *out_stream) {
    if (!net || !out_stream || !host || host_len == 0u || host_len > 254u || port == 0u || port > 65535u) {
        return SLIME_IO_ERR_INVALID_INPUT;
    }
    for (size_t i = 0; i < host_len; i++) {
        if (host[i] == '\0') return SLIME_IO_ERR_INVALID_INPUT;
    }
    int is_v6 = 0;
    uint8_t ip[16];
    if (parse_host_ip_literal(host, host_len, &is_v6, ip)) {
        if (!rules_match_ip(net->connect_rules, net->connect_count, is_v6, ip, (uint16_t)port)) {
            return SLIME_IO_ERR_PERMISSION_DENIED;
        }
        struct sockaddr_storage ss;
        socklen_t slen = 0;
        to_ss(is_v6, ip, (uint16_t)port, &ss, &slen);
        uint64_t conn_dl = phased ? connect_deadline_after(connect_arg_ns) : connect_arg_ns;
        return connect_one_ss(net, &ss, slen, conn_dl, out_stream);
    }
    char norm[256];
    if (!normalize_hostname_c(host, host_len, norm, sizeof(norm))) {
        return SLIME_IO_ERR_INVALID_INPUT;
    }
    /* Check grant BEFORE DNS so ungranted hosts leak zero DNS queries. */
    if (!rules_match_host(net->connect_rules, net->connect_count, norm, (uint16_t)port)) {
        return SLIME_IO_ERR_PERMISSION_DENIED;
    }
    if (dns_deadline_ns == 0) return SLIME_IO_ERR_WOULD_BLOCK;
    if (dns_deadline_ns != UINT64_MAX && net_now_ns() >= dns_deadline_ns) return SLIME_IO_ERR_TIMED_OUT;

    slime_net_dns_fn dns_hook = atomic_load_explicit(&g_dns_hook, memory_order_acquire);
    slime_net_blocking_fn blk_hook = atomic_load_explicit(&g_blocking_hook, memory_order_acquire);
    net_dns_job_t *job = (net_dns_job_t *)calloc(1, sizeof(*job));
    if (!job) return SLIME_IO_ERR_OTHER;
    atomic_init(&job->refs, 2); /* one for caller, one for runner/destroy */
    size_t nlen = strlen(norm);
    memcpy(job->host, norm, nlen + 1u);
    job->port = (uint16_t)port;
    job->hook = dns_hook;
    job->err = SLIME_IO_ERR_NOT_FOUND;
    pthread_mutex_init(&job->mu, NULL);
    pthread_cond_init(&job->cv, NULL);

    int brc = 0;
    if (blk_hook) {
        int out_rc = 0;
        brc = blk_hook(net_dns_job_run, job, net_dns_job_destroy_cb, dns_deadline_ns, &out_rc);
    } else if (dns_deadline_ns != UINT64_MAX) {
        brc = net_dns_run_fallback(job, dns_deadline_ns);
    } else {
        (void)net_dns_job_run(job);
        net_dns_job_unref(job);
    }
    slime_io_err_t rc = SLIME_IO_ERR_IO;
    if (brc == -2) rc = SLIME_IO_ERR_TIMED_OUT;
    else if (brc == -3) rc = SLIME_IO_ERR_LIMIT_EXCEEDED;
    else if (brc == 0) {
        rc = job->err;
        if (rc == SLIME_IO_OK) {
            uint64_t conn_dl = phased ? connect_deadline_after(connect_arg_ns) : connect_arg_ns;
            rc = slime_net_v1_tcp_connect_host_with_addrs(
                net, norm, nlen, port, job->addrs, job->count, conn_dl, out_stream);
        }
    }
    net_dns_job_unref(job);
    return rc;
}

slime_io_err_t slime_net_v1_tcp_connect_host(
    slime_net_v1_t *net, const char *host, size_t host_len, uint32_t port,
    uint64_t deadline_ns, uint64_t *out_stream) {
    return tcp_connect_host_core(net, host, host_len, port, deadline_ns, deadline_ns, 0, out_stream);
}

slime_io_err_t slime_net_v1_tcp_connect_host_phased(
    slime_net_v1_t *net, const char *host, size_t host_len, uint32_t port,
    uint64_t dns_deadline_ns, uint64_t connect_timeout_ns, uint64_t *out_stream) {
    return tcp_connect_host_core(net, host, host_len, port, dns_deadline_ns, connect_timeout_ns, 1, out_stream);
}
slime_io_err_t slime_net_v1_resolve_host(slime_net_v1_t *net, const char *host, size_t host_len, slime_sockaddr_t *out_addr) {
    if (!net || !out_addr || !host || host_len == 0u) return SLIME_IO_ERR_INVALID_INPUT;
    memset(out_addr, 0, sizeof(*out_addr));
    char norm[256]; uint8_t ip4[4]; int ok = 0;
    if (host_len < sizeof(norm) && parse_ipv4_strict(host, host_len, ip4)) {
        pthread_mutex_lock(&net->mu);
        for (size_t i = 0; i < net->connect_count; i++)
            if (net->connect_rules[i].kind == NET_HOST_IPV4 && memcmp(net->connect_rules[i].ip, ip4, 4u) == 0) { ok = 1; break; }
        pthread_mutex_unlock(&net->mu);
        if (!ok) return SLIME_IO_ERR_PERMISSION_DENIED;
        memcpy(out_addr->ip, ip4, 4u); return SLIME_IO_OK;
    }
    if (!normalize_hostname_c(host, host_len, norm, sizeof(norm))) return SLIME_IO_ERR_INVALID_INPUT;
    if (strcmp(norm, "localhost") == 0) {
        pthread_mutex_lock(&net->mu);
        for (size_t i = 0; i < net->connect_count; i++) {
            const net_rule_t *r = &net->connect_rules[i];
            if ((r->kind == NET_HOST_IPV4 && r->ip[0] == 127 && r->ip[1] == 0 && r->ip[2] == 0 && r->ip[3] == 1) || (r->kind == NET_HOST_NAME && r->host && strcmp(r->host, "localhost") == 0)) { ok = 1; break; }
        }
        pthread_mutex_unlock(&net->mu);
        if (!ok) return SLIME_IO_ERR_PERMISSION_DENIED;
        out_addr->ip[0] = 127; out_addr->ip[3] = 1; return SLIME_IO_OK;
    }
    pthread_mutex_lock(&net->mu);
    for (size_t i = 0; i < net->connect_count; i++)
        if (net->connect_rules[i].kind == NET_HOST_NAME && net->connect_rules[i].host && strcmp(net->connect_rules[i].host, norm) == 0) { ok = 1; break; }
    pthread_mutex_unlock(&net->mu);
    if (!ok) return SLIME_IO_ERR_PERMISSION_DENIED;
    struct addrinfo hints, *res = NULL; memset(&hints, 0, sizeof(hints));
    hints.ai_family = AF_INET; hints.ai_socktype = SOCK_STREAM;
    if (getaddrinfo(norm, NULL, &hints, &res) != 0 || !res) return SLIME_IO_ERR_NOT_FOUND;
    slime_io_err_t rc = SLIME_IO_ERR_NOT_FOUND;
    for (struct addrinfo *it = res; it; it = it->ai_next) {
        if (it->ai_family == AF_INET && it->ai_addr && !is_forbidden_sockaddr(it->ai_addr)) { memcpy(out_addr->ip, &((const struct sockaddr_in *)it->ai_addr)->sin_addr.s_addr, 4u); rc = SLIME_IO_OK; break; }
    }
    freeaddrinfo(res);
    return rc;
}

slime_io_err_t slime_net_v1_tcp_read(
    slime_net_v1_t *net,
    uint64_t stream,
    uint8_t *buf,
    size_t cap,
    uint64_t deadline_ns,
    size_t *out_read) {
    if (!net || !out_read || (cap > 0 && !buf)) return SLIME_IO_ERR_INVALID_INPUT;
    if (!slime_handle_valid(stream)) return SLIME_IO_ERR_STALE_HANDLE;
    int fd = -1;
    uint32_t gen = slime_handle_gen(stream);
    net_slot_t *s = slot_acquire(&net->streams, net->chunk_base_size, stream, &fd, NULL);
    if (!s) return SLIME_IO_ERR_STALE_HANDLE;
    slime_io_err_t ret = SLIME_IO_OK;
    for (;;) {
        if (atomic_load_explicit(&s->closing, memory_order_acquire) || s->gen != gen) {
            ret = SLIME_IO_ERR_CLOSED;
            break;
        }
        ssize_t n = recv(fd, buf, cap, 0);
        if (n >= 0) {
            if (atomic_load_explicit(&s->closing, memory_order_acquire)) { ret = SLIME_IO_ERR_CLOSED; break; }
            *out_read = (size_t)n;
            ret = SLIME_IO_OK;
            break;
        }
        int e = errno;
        if (e == EINTR) continue;
        if (e != EAGAIN && e != EWOULDBLOCK) { ret = map_net_errno(e); break; }
        if (deadline_ns == 0) { ret = SLIME_IO_ERR_WOULD_BLOCK; break; }
        int w = wait_fd_closing(fd, POLLIN, deadline_ns, NULL, &s->closing);
        if (w == -3 || atomic_load_explicit(&s->closing, memory_order_acquire)) { ret = SLIME_IO_ERR_CLOSED; break; }
        if (w == -2) { ret = SLIME_IO_ERR_TIMED_OUT; break; }
        if (w < 0) { ret = map_net_errno(errno); break; }
    }
    slot_release(net, s, 0);
    return ret;
}

slime_io_err_t slime_net_v1_tcp_write(
    slime_net_v1_t *net,
    uint64_t stream,
    const uint8_t *buf,
    size_t len,
    uint64_t deadline_ns,
    size_t *out_written) {
    if (!net || !out_written || (len > 0 && !buf)) return SLIME_IO_ERR_INVALID_INPUT;
    if (!slime_handle_valid(stream)) return SLIME_IO_ERR_STALE_HANDLE;
    int fd = -1, wclosed = 0;
    uint32_t gen = slime_handle_gen(stream);
    net_slot_t *s = slot_acquire(&net->streams, net->chunk_base_size, stream, &fd, &wclosed);
    if (!s) return SLIME_IO_ERR_STALE_HANDLE;
    if (wclosed) {
        slot_release(net, s, 0);
        return SLIME_IO_ERR_CLOSED;
    }
    int flags = 0;
#ifdef MSG_NOSIGNAL
    flags = MSG_NOSIGNAL;
#endif
    slime_io_err_t ret = SLIME_IO_OK;
    for (;;) {
        if (atomic_load_explicit(&s->closing, memory_order_acquire) || s->gen != gen) {
            ret = SLIME_IO_ERR_CLOSED;
            break;
        }
        ssize_t n = send(fd, buf, len, flags);
        if (n >= 0) {
            if ((size_t)n < len) {
                atomic_store_explicit(&s->want_write, 1, memory_order_release);
            } else if (atomic_load_explicit(&s->want_write, memory_order_relaxed) != 0) {
                atomic_store_explicit(&s->want_write, 0, memory_order_release);
            }
            *out_written = (size_t)n;
            ret = SLIME_IO_OK;
            break;
        }
        int e = errno;
        if (e == EINTR) continue;
        if (e != EAGAIN && e != EWOULDBLOCK) { ret = map_net_errno(e); break; }
        atomic_store_explicit(&s->want_write, 1, memory_order_release);
        if (deadline_ns == 0) { ret = SLIME_IO_ERR_WOULD_BLOCK; break; }
        int w = wait_fd_closing(fd, POLLOUT, deadline_ns, NULL, &s->closing);
        if (w == -3 || atomic_load_explicit(&s->closing, memory_order_acquire)) { ret = SLIME_IO_ERR_CLOSED; break; }
        if (w == -2) { ret = SLIME_IO_ERR_TIMED_OUT; break; }
        if (w < 0) { ret = map_net_errno(errno); break; }
    }
    slot_release(net, s, 0);
    return ret;
}

slime_io_err_t slime_net_v1_tcp_poll_ready(
