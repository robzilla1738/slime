    slime_net_v1_t *net,
    uint64_t stream,
    uint32_t interest,
    uint64_t deadline_ns,
    uint32_t *out_events) {
    if (!net || !out_events) return SLIME_IO_ERR_INVALID_INPUT;
    if (!slime_handle_valid(stream)) return SLIME_IO_ERR_STALE_HANDLE;
    int fd = -1;
    net_slot_t *s = slot_acquire(&net->streams, net->chunk_base_size, stream, &fd, NULL);
    if (!s) return SLIME_IO_ERR_STALE_HANDLE;
    short pe = 0;
    if (interest & (SLIME_READY_READ | SLIME_READY_HUP)) pe |= POLLIN;
    if (interest & SLIME_READY_WRITE) pe |= POLLOUT;
    short rev = 0;
    int w = wait_fd_closing(fd, pe, deadline_ns, &rev, &s->closing);
    int is_closing = atomic_load_explicit(&s->closing, memory_order_acquire);
    slot_release(net, s, 0);
    if (w == -3 || is_closing) return SLIME_IO_ERR_CLOSED;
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
    if (!slime_handle_valid(stream)) return SLIME_IO_ERR_STALE_HANDLE;
    uint32_t slot = slime_handle_slot(stream);
    net_slot_t *s = slot_table_at(&net->streams, net->chunk_base_size, (size_t)(slot - 1u));
    if (!s) return SLIME_IO_ERR_STALE_HANDLE;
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
    if (!slime_handle_valid(stream)) return SLIME_IO_ERR_STALE_HANDLE;
    uint32_t slot = slime_handle_slot(stream);
    net_slot_t *s = slot_table_at(&net->streams, net->chunk_base_size, (size_t)(slot - 1u));
    if (!s) return SLIME_IO_ERR_STALE_HANDLE;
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
    int wake_rfd = -1;
    pthread_mutex_lock(&net->reactor_mu);
    if (s->watched_events != 0 && s->watched_fd == fd) {
        reactor_detach_fd_locked(net, fd, s->watched_events);
    }
    wake_rfd = net->reactor_fd;
    pthread_mutex_unlock(&net->reactor_mu);
    s->watched_events = 0;
    s->watched_fd = -1;
    s->used = 0;
    atomic_store_explicit(&s->want_write, 0, memory_order_relaxed);
    atomic_store_explicit(&s->closing, 1, memory_order_release);
    int notify_waiters = net_waiters_notify_close_locked(net);
    int defer_close = (s->in_flight > 0);
    if (!defer_close) {
        s->fd = -1;
        atomic_store_explicit(&s->closing, 0, memory_order_relaxed);
        if (s->gen == UINT32_MAX) s->exhausted = 1;
        else s->gen++;
        atomic_fetch_sub_explicit(&net->live_streams, 1, memory_order_release);
    }
    pthread_mutex_unlock(&s->mu);
    pthread_mutex_unlock(&net->mu);
    if (defer_close || notify_waiters) {
        /* Wake parked readers/writers and slime_net_v1_wait without closing or
         * reusing the OS descriptor until the final in-flight ref drops. */
        if (defer_close) (void)shutdown(fd, SHUT_RDWR);
        slime_net_cancel_fd_fn ch = atomic_load_explicit(&g_cancel_fd_hook, memory_order_acquire);
        if (ch) {
            ch(fd);
            if (wake_rfd >= 0) ch(wake_rfd);
        }
    }
    if (defer_close) return SLIME_IO_OK;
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
    if (!slime_handle_valid(listener)) return SLIME_IO_ERR_STALE_HANDLE;
    uint32_t slot = slime_handle_slot(listener);
    net_slot_t *l = slot_table_at(&net->listeners, net->chunk_base_size, (size_t)(slot - 1u));
    if (!l) return SLIME_IO_ERR_STALE_HANDLE;
    pthread_mutex_lock(&net->mu);
    pthread_mutex_lock(&l->mu);
    if (!l->used || l->exhausted || l->gen != slime_handle_gen(listener)) {
        pthread_mutex_unlock(&l->mu);
        pthread_mutex_unlock(&net->mu);
        return SLIME_IO_ERR_STALE_HANDLE;
    }
    int fd = l->fd;
    int wake_rfd = -1;
    pthread_mutex_lock(&net->reactor_mu);
    if (net->reactor_listener_handle == listener) {
        reactor_detach_fd_locked(net, fd, SLIME_EV_READ);
        net->reactor_listener_handle = 0;
        net->reactor_listener_fd = -1;
    }
    wake_rfd = net->reactor_fd;
    pthread_mutex_unlock(&net->reactor_mu);
    l->used = 0;
    atomic_store_explicit(&l->closing, 1, memory_order_release);
    int notify_waiters = net_waiters_notify_close_locked(net);
    int defer_close = (l->in_flight > 0);
    if (!defer_close) {
        l->fd = -1;
        atomic_store_explicit(&l->closing, 0, memory_order_relaxed);
        if (l->gen == UINT32_MAX) l->exhausted = 1;
        else l->gen++;
        atomic_fetch_sub_explicit(&net->live_listeners, 1, memory_order_release);
    }
    pthread_mutex_unlock(&l->mu);
    pthread_mutex_unlock(&net->mu);
    if (defer_close || notify_waiters) {
        slime_net_cancel_fd_fn ch = atomic_load_explicit(&g_cancel_fd_hook, memory_order_acquire);
        if (ch) {
            ch(fd);
            if (wake_rfd >= 0) ch(wake_rfd);
        }
    }
    if (defer_close) return SLIME_IO_OK;
    return (close(fd) == 0) ? SLIME_IO_OK : map_net_errno(errno);
}
