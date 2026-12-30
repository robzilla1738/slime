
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
    if (atomic_load_explicit(&net->live_listeners, memory_order_relaxed) >= net->max_conns) {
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
    if (atomic_load_explicit(&net->live_listeners, memory_order_relaxed) >= net->max_conns
        || !alloc_net_slot(net->listeners, net->max_conns, &net->next_listener_hint, fd, out_listener)) {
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

slime_io_err_t slime_net_v1_tcp_local_addr(
    const slime_net_v1_t *net,
    uint64_t listener,
    slime_sockaddr_t *out_addr) {
    if (!net || !out_addr) return SLIME_IO_ERR_INVALID_INPUT;
    if (!net->listeners || !slime_handle_valid(listener)) return SLIME_IO_ERR_STALE_HANDLE;
    uint32_t slot = slime_handle_slot(listener);
    if (slot > net->max_conns) return SLIME_IO_ERR_STALE_HANDLE;
    net_slot_t *l = &((slime_net_v1_t *)net)->listeners[slot - 1u];
    pthread_mutex_lock(&l->mu);
    int fd = (l->used && !l->exhausted && l->gen == slime_handle_gen(listener)) ? l->fd : -1;
    pthread_mutex_unlock(&l->mu);
    if (fd < 0) return SLIME_IO_ERR_STALE_HANDLE;
    struct sockaddr_storage ss;
    socklen_t slen = sizeof(ss);
    if (getsockname(fd, (struct sockaddr *)&ss, &slen) != 0) return map_net_errno(errno);
    *out_addr = from_ss(&ss);
    return SLIME_IO_OK;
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
    if (!net->listeners || !slime_handle_valid(listener)) return SLIME_IO_ERR_STALE_HANDLE;
    uint32_t lslot = slime_handle_slot(listener);
    if (lslot > net->max_conns) return SLIME_IO_ERR_STALE_HANDLE;
    net_slot_t *l = &net->listeners[lslot - 1u];
    pthread_mutex_lock(&l->mu);
    int lfd = (l->used && !l->exhausted && l->gen == slime_handle_gen(listener)) ? l->fd : -1;
    pthread_mutex_unlock(&l->mu);
    if (lfd < 0) return SLIME_IO_ERR_STALE_HANDLE;
    if (atomic_load_explicit(&net->live_streams, memory_order_relaxed) >= net->max_conns) {
        return SLIME_IO_ERR_LIMIT_EXCEEDED;
    }
    unsigned retries = 0;
    for (;;) {
        struct sockaddr_storage ss;
        socklen_t slen = sizeof(ss);
        int fd = accept(lfd, (struct sockaddr *)&ss, &slen);
        int e = fd < 0 ? errno : 0;
#ifdef SLIME_STORE_RECORDING
        if (fd >= 0) {
            int allowed = replay_peer(fd, &ss);
            if (allowed <= 0) {
                close(fd);
                if (allowed < 0) return SLIME_IO_ERR_IO;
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
            if (set_nonblock(fd) != 0) { int e = errno; close(fd); return map_net_errno(e); }
            pthread_mutex_lock(&net->mu);
            if (atomic_load_explicit(&net->live_streams, memory_order_relaxed) >= net->max_conns
                || !alloc_net_slot(net->streams, net->max_conns, &net->next_stream_hint, fd, out_stream)) {
                pthread_mutex_unlock(&net->mu);
                close(fd);
                return SLIME_IO_ERR_LIMIT_EXCEEDED;
            }
            atomic_fetch_add_explicit(&net->live_streams, 1, memory_order_release);
            pthread_mutex_unlock(&net->mu);
            if (out_peer) *out_peer = from_ss(&ss);
            return SLIME_IO_OK;
        }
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

static slime_io_err_t connect_one_ss(
    slime_net_v1_t *net,
    const struct sockaddr_storage *ss,
    socklen_t slen,
    uint64_t deadline_ns,
    uint64_t *out_stream) {
    if (atomic_load_explicit(&net->live_streams, memory_order_relaxed) >= net->max_conns) {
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
    if (atomic_load_explicit(&net->live_streams, memory_order_relaxed) >= net->max_conns
        || !alloc_net_slot(net->streams, net->max_conns, &net->next_stream_hint, fd, out_stream)) {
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

slime_io_err_t slime_net_v1_tcp_connect_host(
    slime_net_v1_t *net,
    const char *host,
    size_t host_len,
    uint32_t port,
    uint64_t deadline_ns,
    uint64_t *out_stream) {
    if (!net || !out_stream || !host || host_len == 0u || port == 0u || port > 65535u) {
        return SLIME_IO_ERR_INVALID_INPUT;
    }
    if (host_len > 254u) return SLIME_IO_ERR_INVALID_INPUT;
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
        return connect_one_ss(net, &ss, slen, deadline_ns, out_stream);
    }
    char norm[256];
    if (!normalize_hostname_c(host, host_len, norm, sizeof(norm))) {
        return SLIME_IO_ERR_INVALID_INPUT;
    }
    /* Check grant BEFORE getaddrinfo so ungranted hosts leak zero DNS queries. */
    if (!rules_match_host(net->connect_rules, net->connect_count, norm, (uint16_t)port)) {
        return SLIME_IO_ERR_PERMISSION_DENIED;
    }
    char port_buf[6];
    unsigned pv = port;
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
    if (getaddrinfo(norm, port_buf, &hints, &res) != 0 || !res) {
        if (res) freeaddrinfo(res);
        return SLIME_IO_ERR_NOT_FOUND;
    }
    size_t count = 0;
    for (const struct addrinfo *ai = res; ai; ai = ai->ai_next) count++;
    struct sockaddr_storage *list = (struct sockaddr_storage *)calloc(count, sizeof(*list));
    if (!list) {
        freeaddrinfo(res);
        return SLIME_IO_ERR_OTHER;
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
        return bad ? SLIME_IO_ERR_PERMISSION_DENIED : SLIME_IO_ERR_NOT_FOUND;
    }
    slime_io_err_t rc = slime_net_v1_tcp_connect_host_with_addrs(
        net, norm, strlen(norm), port, list, idx, deadline_ns, out_stream);
    free(list);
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
    if (!net->streams || !slime_handle_valid(stream)) return SLIME_IO_ERR_STALE_HANDLE;
    uint32_t slot = slime_handle_slot(stream);
    if (slot > net->max_conns) return SLIME_IO_ERR_STALE_HANDLE;
    net_slot_t *s = &net->streams[slot - 1u];
    pthread_mutex_lock(&s->mu);
    int fd = (s->used && !s->exhausted && s->gen == slime_handle_gen(stream)) ? s->fd : -1;
    pthread_mutex_unlock(&s->mu);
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
    if (!net->streams || !slime_handle_valid(stream)) return SLIME_IO_ERR_STALE_HANDLE;
    uint32_t slot = slime_handle_slot(stream);
    if (slot > net->max_conns) return SLIME_IO_ERR_STALE_HANDLE;
    net_slot_t *s = &net->streams[slot - 1u];
    pthread_mutex_lock(&s->mu);
    int valid = (s->used && !s->exhausted && s->gen == slime_handle_gen(stream));
    int fd = valid ? s->fd : -1;
    int wclosed = valid ? s->write_closed : 0;
    pthread_mutex_unlock(&s->mu);
    if (fd < 0) return SLIME_IO_ERR_STALE_HANDLE;
    if (wclosed) return SLIME_IO_ERR_CLOSED;
    int flags = 0;
#ifdef MSG_NOSIGNAL
    flags = MSG_NOSIGNAL;
#endif
    for (;;) {
        ssize_t n = send(fd, buf, len, flags);
        if (n >= 0) {
            if ((size_t)n < len) {
                atomic_store_explicit(&s->want_write, 1, memory_order_release);
            } else if (atomic_load_explicit(&s->want_write, memory_order_relaxed) != 0) {
                atomic_store_explicit(&s->want_write, 0, memory_order_release);
            }
            *out_written = (size_t)n;
            return SLIME_IO_OK;
        }
        int e = errno;
        if (e == EINTR) continue;
        if (e != EAGAIN && e != EWOULDBLOCK) return map_net_errno(e);
        atomic_store_explicit(&s->want_write, 1, memory_order_release);
        if (deadline_ns == 0) return SLIME_IO_ERR_WOULD_BLOCK;
        int w = wait_fd(fd, POLLOUT, deadline_ns, NULL);
        if (w == -2) return SLIME_IO_ERR_TIMED_OUT;
        if (w < 0) return map_net_errno(errno);
    }
}

slime_io_err_t slime_net_v1_tcp_poll_ready(
