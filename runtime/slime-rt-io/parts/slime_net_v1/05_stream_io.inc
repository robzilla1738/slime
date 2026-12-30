    slime_net_v1_t *net,
    uint64_t stream,
    uint32_t interest,
    uint64_t deadline_ns,
    uint32_t *out_events) {
    if (!net || !out_events) return SLIME_IO_ERR_INVALID_INPUT;
    if (!net->streams || !slime_handle_valid(stream)) return SLIME_IO_ERR_STALE_HANDLE;
    uint32_t slot = slime_handle_slot(stream);
    if (slot > net->max_conns) return SLIME_IO_ERR_STALE_HANDLE;
    net_slot_t *s = &net->streams[slot - 1u];
    pthread_mutex_lock(&s->mu);
    int fd = (s->used && !s->exhausted && s->gen == slime_handle_gen(stream)) ? s->fd : -1;
    pthread_mutex_unlock(&s->mu);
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
    if (!net->streams || !slime_handle_valid(stream)) return SLIME_IO_ERR_STALE_HANDLE;
    uint32_t slot = slime_handle_slot(stream);
    if (slot > net->max_conns) return SLIME_IO_ERR_STALE_HANDLE;
    net_slot_t *s = &net->streams[slot - 1u];
    pthread_mutex_lock(&s->mu);
    if (!s->used || s->exhausted || s->gen != slime_handle_gen(stream)) {
        pthread_mutex_unlock(&s->mu);
        return SLIME_IO_ERR_STALE_HANDLE;
    }
    int fd = s->fd;
    s->write_closed = 1;
    pthread_mutex_unlock(&s->mu);
    return (shutdown(fd, SHUT_WR) == 0) ? SLIME_IO_OK : map_net_errno(errno);
}

static slime_io_err_t close_stream_internal(slime_net_v1_t *net, uint64_t stream, int send_rst) {
    if (!net) return SLIME_IO_ERR_INVALID_INPUT;
    if (!net->streams || !slime_handle_valid(stream)) return SLIME_IO_ERR_STALE_HANDLE;
    uint32_t slot = slime_handle_slot(stream);
    if (slot > net->max_conns) return SLIME_IO_ERR_STALE_HANDLE;
    net_slot_t *s = &net->streams[slot - 1u];
    pthread_mutex_lock(&net->mu);
    pthread_mutex_lock(&s->mu);
    if (!s->used || s->exhausted || s->gen != slime_handle_gen(stream)) {
        pthread_mutex_unlock(&s->mu);
        pthread_mutex_unlock(&net->mu);
        return SLIME_IO_ERR_STALE_HANDLE;
    }
    int fd = s->fd;
    if (send_rst) {
        struct linger lin = { 1, 0 };
        (void)setsockopt(fd, SOL_SOCKET, SO_LINGER, &lin, (socklen_t)sizeof(lin));
    }
    if (s->watched_events != 0 && s->watched_fd == fd) {
        pthread_mutex_lock(&net->reactor_mu);
        reactor_detach_fd_locked(net, fd, s->watched_events);
        pthread_mutex_unlock(&net->reactor_mu);
    }
    s->watched_events = 0;
    s->watched_fd = -1;
    s->fd = -1;
    s->used = 0;
    atomic_store_explicit(&s->want_write, 0, memory_order_relaxed);
    if (s->gen == UINT32_MAX) s->exhausted = 1;
    else s->gen++;
    atomic_fetch_sub_explicit(&net->live_streams, 1, memory_order_release);
    pthread_mutex_unlock(&s->mu);
    pthread_mutex_unlock(&net->mu);
    return (close(fd) == 0) ? SLIME_IO_OK : map_net_errno(errno);
}

slime_io_err_t slime_net_v1_tcp_reset(slime_net_v1_t *net, uint64_t stream) {
    return close_stream_internal(net, stream, 1);
}

slime_io_err_t slime_net_v1_tcp_close(slime_net_v1_t *net, uint64_t stream) {
    return close_stream_internal(net, stream, 0);
}

slime_io_err_t slime_net_v1_listener_close(slime_net_v1_t *net, uint64_t listener) {
    if (!net) return SLIME_IO_ERR_INVALID_INPUT;
    if (!net->listeners || !slime_handle_valid(listener)) return SLIME_IO_ERR_STALE_HANDLE;
    uint32_t slot = slime_handle_slot(listener);
    if (slot > net->max_conns) return SLIME_IO_ERR_STALE_HANDLE;
    net_slot_t *l = &net->listeners[slot - 1u];
    pthread_mutex_lock(&net->mu);
    pthread_mutex_lock(&l->mu);
    if (!l->used || l->exhausted || l->gen != slime_handle_gen(listener)) {
        pthread_mutex_unlock(&l->mu);
        pthread_mutex_unlock(&net->mu);
        return SLIME_IO_ERR_STALE_HANDLE;
    }
    int fd = l->fd;
    pthread_mutex_lock(&net->reactor_mu);
    if (net->reactor_listener_handle == listener) {
        reactor_detach_fd_locked(net, fd, SLIME_EV_READ);
        net->reactor_listener_handle = 0;
        net->reactor_listener_fd = -1;
    }
    pthread_mutex_unlock(&net->reactor_mu);
    l->fd = -1;
    l->used = 0;
    if (l->gen == UINT32_MAX) l->exhausted = 1;
    else l->gen++;
    atomic_fetch_sub_explicit(&net->live_listeners, 1, memory_order_release);
    pthread_mutex_unlock(&l->mu);
    pthread_mutex_unlock(&net->mu);
    return (close(fd) == 0) ? SLIME_IO_OK : map_net_errno(errno);
}

