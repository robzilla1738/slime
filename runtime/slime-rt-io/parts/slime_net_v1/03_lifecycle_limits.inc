
slime_io_err_t slime_net_v1_create_denied(slime_net_v1_t **out_net) {
    if (!out_net) return SLIME_IO_ERR_INVALID_INPUT;
    slime_net_v1_t *n = (slime_net_v1_t *)calloc(1, sizeof(*n));
    if (!n) return SLIME_IO_ERR_OTHER;
    n->reactor_fd = -1;
    n->reactor_chan_fd = -1;
    n->reactor_sig_fd = -1;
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

static void destroy_slot_table(net_slot_table_t *t) {
    for (size_t c = 0; c < t->chunk_count; c++) {
        net_slot_t *arr = atomic_load_explicit(&t->chunks[c], memory_order_relaxed);
        size_t len = t->chunk_lens[c];
        if (arr) {
            for (size_t i = 0; i < len; i++) {
                if ((arr[i].used || atomic_load_explicit(&arr[i].closing, memory_order_relaxed))
                    && arr[i].fd >= 0) {
                    close(arr[i].fd);
                }
                pthread_mutex_destroy(&arr[i].mu);
            }
            free(arr);
        }
        atomic_store_explicit(&t->chunks[c], NULL, memory_order_relaxed);
    }
    t->chunk_count = 0;
    atomic_store_explicit(&t->cap, 0, memory_order_relaxed);
}

static size_t round_up_pow2_min16(size_t v) {
    size_t p = 16u;
    while (p < v && p < ((size_t)1u << 24)) p <<= 1u;
    return p;
}

static slime_io_err_t alloc_net_tables(
    slime_net_v1_t *n, size_t initial_cap, size_t hard_max, int dynamic_cap) {
    n->reactor_fd = -1;
    n->reactor_chan_fd = -1;
    n->reactor_sig_fd = -1;
    n->reactor_listener_fd = -1;
    atomic_init(&n->reactor_busy, 0u);
    n->dynamic_cap = dynamic_cap;
    n->max_conns = hard_max;
    size_t base = dynamic_cap ? round_up_pow2_min16(initial_cap ? initial_cap : NET_DEFAULT_INIT_CAP) : hard_max;
    if (hard_max > 0u && base > hard_max) base = hard_max;
    if (base == 0u) base = 16u;
    n->chunk_base_size = base;
    if (pthread_mutex_init(&n->mu, NULL) != 0) {
        return SLIME_IO_ERR_OTHER;
    }
    if (pthread_mutex_init(&n->reactor_mu, NULL) != 0) {
        pthread_mutex_destroy(&n->mu);
        return SLIME_IO_ERR_OTHER;
    }
    if (!slot_table_grow_locked(&n->listeners, base, hard_max)
        || !slot_table_grow_locked(&n->streams, base, hard_max)) {
        destroy_slot_table(&n->listeners);
        destroy_slot_table(&n->streams);
        pthread_mutex_destroy(&n->reactor_mu);
        pthread_mutex_destroy(&n->mu);
        return SLIME_IO_ERR_OTHER;
    }
    return SLIME_IO_OK;
}

slime_io_err_t slime_net_v1_create_loopback(size_t max_connections, slime_net_v1_t **out_net) {
    if (!out_net || max_connections == 0) return SLIME_IO_ERR_INVALID_INPUT;
    slime_net_v1_t *n = (slime_net_v1_t *)calloc(1, sizeof(*n));
    if (!n) return SLIME_IO_ERR_OTHER;
    if (!add_loopback_rules(n, 1, 0u, 1) || alloc_net_tables(n, max_connections, max_connections, 0) != SLIME_IO_OK) {
        free_rules(n->listen_rules, n->listen_count);
        free_rules(n->connect_rules, n->connect_count);
        free(n);
        return SLIME_IO_ERR_OTHER;
    }
    *out_net = n;
    return SLIME_IO_OK;
}

static slime_io_err_t net_create_with_grant_impl(
    const char *grant_spec, size_t initial_cap, size_t hard_cap, int dynamic_cap, slime_net_v1_t **out_net) {
    if (!out_net || !grant_spec || grant_spec[0] == '\0' || (!dynamic_cap && hard_cap == 0)) {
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
    size_t init = dynamic_cap ? (initial_cap ? initial_cap : NET_DEFAULT_INIT_CAP) : hard_cap;
    if (alloc_net_tables(n, init, hard_cap, dynamic_cap) != SLIME_IO_OK) {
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
    return net_create_with_grant_impl(grant_spec, max_connections, max_connections, 0, out_net);
}

slime_io_err_t slime_net_v1_create_with_grant_dynamic(
    const char *grant_spec, size_t initial_cap, size_t hard_cap, slime_net_v1_t **out_net) {
    return net_create_with_grant_impl(grant_spec, initial_cap, hard_cap, 1, out_net);
}

size_t slime_net_v1_stream_capacity(const slime_net_v1_t *net) {
    if (!net) return 0;
    return atomic_load_explicit(&net->streams.cap, memory_order_acquire);
}

void slime_net_v1_destroy(slime_net_v1_t *net) {
    if (!net) return;
    if (net->reactor_fd >= 0) close(net->reactor_fd);
    free(net->slot_to_vec);
    free(net->slot_wait_gen);
    free(net->slot_seen_gen);
    destroy_slot_table(&net->listeners);
    destroy_slot_table(&net->streams);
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
    if (!net || !slime_handle_valid(stream)) return -1;
    uint32_t slot = slime_handle_slot(stream);
    net_slot_t *s = slot_table_at(&net->streams, net->chunk_base_size, (size_t)(slot - 1u));
    if (!s) return -1;
    pthread_mutex_lock(&s->mu);
    int fd = (s->used && !s->exhausted && s->gen == slime_handle_gen(stream)) ? s->fd : -1;
    pthread_mutex_unlock(&s->mu);
    return fd;
}
