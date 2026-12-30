
slime_io_err_t slime_net_v1_create_denied(slime_net_v1_t **out_net) {
    if (!out_net) return SLIME_IO_ERR_INVALID_INPUT;
    slime_net_v1_t *n = (slime_net_v1_t *)calloc(1, sizeof(*n));
    if (!n) return SLIME_IO_ERR_OTHER;
    n->reactor_fd = -1;
    n->reactor_chan_fd = -1;
    n->reactor_listener_fd = -1;
    atomic_init(&n->reactor_busy, 0u);
    if (pthread_mutex_init(&n->mu, NULL) != 0) { free(n); return SLIME_IO_ERR_OTHER; }
    if (pthread_mutex_init(&n->reactor_mu, NULL) != 0) {
        pthread_mutex_destroy(&n->mu);
        free(n);
        return SLIME_IO_ERR_OTHER;
    }
    *out_net = n;
    return SLIME_IO_OK;
}

static slime_io_err_t alloc_net_tables(slime_net_v1_t *n, size_t max_connections) {
    n->reactor_fd = -1;
    n->reactor_chan_fd = -1;
    n->reactor_listener_fd = -1;
    atomic_init(&n->reactor_busy, 0u);
    n->listeners = (net_slot_t *)calloc(max_connections, sizeof(net_slot_t));
    n->streams = (net_slot_t *)calloc(max_connections, sizeof(net_slot_t));
    if (!n->listeners || !n->streams) {
        free(n->listeners);
        free(n->streams);
        n->listeners = NULL;
        n->streams = NULL;
        return SLIME_IO_ERR_OTHER;
    }
    if (pthread_mutex_init(&n->mu, NULL) != 0) {
        free(n->listeners);
        free(n->streams);
        n->listeners = NULL;
        n->streams = NULL;
        return SLIME_IO_ERR_OTHER;
    }
    if (pthread_mutex_init(&n->reactor_mu, NULL) != 0) {
        pthread_mutex_destroy(&n->mu);
        free(n->listeners);
        free(n->streams);
        n->listeners = NULL;
        n->streams = NULL;
        return SLIME_IO_ERR_OTHER;
    }
    for (size_t i = 0; i < max_connections; i++) {
        (void)pthread_mutex_init(&n->listeners[i].mu, NULL);
        n->listeners[i].fd = -1;
        n->listeners[i].watched_fd = -1;
        (void)pthread_mutex_init(&n->streams[i].mu, NULL);
        n->streams[i].fd = -1;
        n->streams[i].watched_fd = -1;
    }
    n->max_conns = max_connections;
    return SLIME_IO_OK;
}

slime_io_err_t slime_net_v1_create_loopback(size_t max_connections, slime_net_v1_t **out_net) {
    if (!out_net || max_connections == 0) return SLIME_IO_ERR_INVALID_INPUT;
    slime_net_v1_t *n = (slime_net_v1_t *)calloc(1, sizeof(*n));
    if (!n) return SLIME_IO_ERR_OTHER;
    if (!add_loopback_rules(n, 1, 0u, 1) || alloc_net_tables(n, max_connections) != SLIME_IO_OK) {
        free_rules(n->listen_rules, n->listen_count);
        free_rules(n->connect_rules, n->connect_count);
        free(n);
        return SLIME_IO_ERR_OTHER;
    }
    *out_net = n;
    return SLIME_IO_OK;
}

slime_io_err_t slime_net_v1_create_with_grant(
    const char *grant_spec, size_t max_connections, slime_net_v1_t **out_net) {
    if (!out_net || max_connections == 0 || !grant_spec || grant_spec[0] == '\0') {
        return SLIME_IO_ERR_INVALID_INPUT;
    }
    slime_net_v1_t *n = (slime_net_v1_t *)calloc(1, sizeof(*n));
    if (!n) return SLIME_IO_ERR_OTHER;
    const char *p = grant_spec;
    for (;;) {
        const char *comma = strchr(p, ',');
        size_t len = comma ? (size_t)(comma - p) : strlen(p);
        if (!parse_grant_entry(n, p, len)) {
            free_rules(n->listen_rules, n->listen_count);
            free_rules(n->connect_rules, n->connect_count);
            free(n);
            return SLIME_IO_ERR_INVALID_INPUT;
        }
        if (!comma) break;
        p = comma + 1;
    }
    if (alloc_net_tables(n, max_connections) != SLIME_IO_OK) {
        free_rules(n->listen_rules, n->listen_count);
        free_rules(n->connect_rules, n->connect_count);
        free(n);
        return SLIME_IO_ERR_OTHER;
    }
    *out_net = n;
    return SLIME_IO_OK;
}

void slime_net_v1_destroy(slime_net_v1_t *net) {
    if (!net) return;
    if (net->reactor_fd >= 0) close(net->reactor_fd);
    free(net->slot_to_vec);
    free(net->slot_wait_gen);
    free(net->slot_seen_gen);
    if (net->listeners) {
        for (size_t i = 0; i < net->max_conns; i++) {
            if ((net->listeners[i].used || atomic_load_explicit(&net->listeners[i].closing, memory_order_relaxed))
                && net->listeners[i].fd >= 0) close(net->listeners[i].fd);
            pthread_mutex_destroy(&net->listeners[i].mu);
        }
        free(net->listeners);
    }
    if (net->streams) {
        for (size_t i = 0; i < net->max_conns; i++) {
            if ((net->streams[i].used || atomic_load_explicit(&net->streams[i].closing, memory_order_relaxed))
                && net->streams[i].fd >= 0) close(net->streams[i].fd);
            pthread_mutex_destroy(&net->streams[i].mu);
        }
        free(net->streams);
    }
    free_rules(net->listen_rules, net->listen_count);
    free_rules(net->connect_rules, net->connect_count);
    pthread_mutex_destroy(&net->reactor_mu);
    pthread_mutex_destroy(&net->mu);
    free(net);
}

size_t slime_net_v1_live_listeners(const slime_net_v1_t *net) {
    if (!net) return 0;
    return atomic_load_explicit(&net->live_listeners, memory_order_acquire);
}

size_t slime_net_v1_live_streams(const slime_net_v1_t *net) {
    if (!net) return 0;
    return atomic_load_explicit(&net->live_streams, memory_order_acquire);
}

/* C-internal FD lookup used solely by slime_cap_tls.c (never exposed to Slime source). */
int slime_net_v1_internal_stream_fd(slime_net_v1_t *net, uint64_t stream) {
    if (!net || !net->streams || !slime_handle_valid(stream)) return -1;
    uint32_t slot = slime_handle_slot(stream);
    if (slot > net->max_conns) return -1;
    net_slot_t *s = &net->streams[slot - 1u];
    pthread_mutex_lock(&s->mu);
    int fd = (s->used && !s->exhausted && s->gen == slime_handle_gen(stream)) ? s->fd : -1;
    pthread_mutex_unlock(&s->mu);
    return fd;
}
