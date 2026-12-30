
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

static void to_ss(int is_v6, const uint8_t ip[16], uint16_t port, struct sockaddr_storage *ss, socklen_t *slen) {
    memset(ss, 0, sizeof(*ss));
    if (is_v6) {
        struct sockaddr_in6 *sin6 = (struct sockaddr_in6 *)ss;
        sin6->sin6_family = AF_INET6;
        sin6->sin6_port = htons(port);
        memcpy(sin6->sin6_addr.s6_addr, ip, 16u);
        *slen = (socklen_t)sizeof(*sin6);
    } else {
        struct sockaddr_in *sin = (struct sockaddr_in *)ss;
        sin->sin_family = AF_INET;
        sin->sin_port = htons(port);
        memcpy(&sin->sin_addr.s_addr, ip, 4u);
        *slen = (socklen_t)sizeof(*sin);
    }
}

static slime_sockaddr_t from_ss(const struct sockaddr_storage *ss) {
    slime_sockaddr_t a;
    memset(&a, 0, sizeof(a));
    if (ss->ss_family == AF_INET) {
        const struct sockaddr_in *sin = (const struct sockaddr_in *)ss;
        memcpy(a.ip, &sin->sin_addr.s_addr, 4u);
        a.port = ntohs(sin->sin_port);
    } else if (ss->ss_family == AF_INET6) {
        const struct sockaddr_in6 *sin6 = (const struct sockaddr_in6 *)ss;
        const uint8_t *b = sin6->sin6_addr.s6_addr;
        if (all_zero(b, 10u) && b[10] == 0xffu && b[11] == 0xffu) {
            memcpy(a.ip, b + 12, 4u);
        }
        a.port = ntohs(sin6->sin6_port);
    }
    return a;
}

typedef enum {
    NET_HOST_IPV4 = 1,
    NET_HOST_IPV6 = 2,
    NET_HOST_NAME = 3
} net_host_kind_t;

typedef struct {
    net_host_kind_t kind;
    uint8_t ip[16];
    char *host;
    uint16_t port;
    int any_port;
} net_rule_t;

#define SLIME_NET_TAG_CHAN        0u
#define SLIME_NET_TAG_LISTENER    1u
#define SLIME_NET_TAG_STREAM_BASE 2u
#define SLIME_NET_TAG_SIGWAKE     UINT64_MAX

typedef struct {
    pthread_mutex_t mu;
    int used;
    int exhausted;
    uint32_t gen;
    int fd;
    int write_closed;
    uint32_t in_flight;
    _Atomic uint8_t closing;
    _Atomic uint8_t want_write;
    uint8_t watched_events;
    int watched_fd;
} net_slot_t;

typedef struct net_waiter {
    _Atomic uint8_t closed;
    struct net_waiter *prev;
    struct net_waiter *next;
} net_waiter_t;

enum { NET_MAX_CHUNKS = 24, NET_DEFAULT_INIT_CAP = 256 };

typedef struct {
    _Atomic(net_slot_t *) chunks[NET_MAX_CHUNKS];
    size_t chunk_lens[NET_MAX_CHUNKS];
    size_t chunk_count;
    _Atomic size_t cap;
} net_slot_table_t;

struct slime_net_v1 {
    pthread_mutex_t mu;
    pthread_mutex_t reactor_mu;
    _Atomic uint8_t reactor_busy;
    net_waiter_t *waiters_head;
    int reactor_fd;
    const void *reactor_chan_ptr;
    int reactor_chan_fd;
    int reactor_sig_fd;
    uint64_t reactor_listener_handle;
    int reactor_listener_fd;
    size_t reactor_slot_cap;
    uint32_t *slot_to_vec;
    uint64_t *slot_wait_gen;
    uint64_t *slot_seen_gen;
    uint64_t cur_wait_gen;
    uint64_t cur_seen_gen;
    uint8_t wait_prio;
    size_t next_listener_hint;
    size_t next_stream_hint;
    net_rule_t *listen_rules;
    size_t listen_count;
    net_rule_t *connect_rules;
    size_t connect_count;
    size_t max_conns; /* 0 = dynamic unbounded up to OS limits */
    size_t chunk_base_size;
    int dynamic_cap;
    _Atomic size_t live_listeners;
    _Atomic size_t live_streams;
    net_slot_table_t listeners;
    net_slot_table_t streams;
};

#if defined(__GNUC__) || defined(__clang__)
#define SLIME_NET_NOINLINE __attribute__((noinline))
#else
#define SLIME_NET_NOINLINE
#endif

static SLIME_NET_NOINLINE net_slot_t *slot_table_at(const net_slot_table_t *t, size_t base_size, size_t idx) {
    size_t cap = atomic_load_explicit(&t->cap, memory_order_acquire);
    if (idx >= cap || base_size == 0u) return NULL;
    if (idx < base_size) {
        net_slot_t *c0 = atomic_load_explicit(&t->chunks[0], memory_order_acquire);
        return c0 ? &c0[idx] : NULL;
    }
    size_t q = idx / base_size;
    size_t c = 1u;
    size_t start = base_size;
    while (q >= 2u && c + 1u < NET_MAX_CHUNKS) {
        q >>= 1u;
        start <<= 1u;
        c++;
    }
    net_slot_t *arr = atomic_load_explicit(&t->chunks[c], memory_order_acquire);
    if (!arr || idx < start) return NULL;
    return &arr[idx - start];
}

static SLIME_NET_NOINLINE int slot_table_grow_locked(
    net_slot_table_t *t, size_t base_size, size_t hard_max) {
    size_t cur_cap = atomic_load_explicit(&t->cap, memory_order_relaxed);
    if (hard_max > 0u && cur_cap >= hard_max) return 0;
    if (t->chunk_count >= NET_MAX_CHUNKS) return 0;
    size_t c = t->chunk_count;
    size_t len = (c == 0u) ? base_size : (base_size << (c - 1u));
    if (hard_max > 0u && len > hard_max - cur_cap) {
        len = hard_max - cur_cap;
    }
    if (len == 0u || cur_cap >= (size_t)UINT32_MAX - 1u) return 0;
    if (len > (size_t)UINT32_MAX - 1u - cur_cap) {
        len = (size_t)UINT32_MAX - 1u - cur_cap;
    }
    net_slot_t *arr = (net_slot_t *)calloc(len, sizeof(net_slot_t));
    if (!arr) return 0;
    for (size_t i = 0; i < len; i++) {
        (void)pthread_mutex_init(&arr[i].mu, NULL);
        arr[i].fd = -1;
        arr[i].watched_fd = -1;
    }
    t->chunk_lens[c] = len;
    atomic_store_explicit(&t->chunks[c], arr, memory_order_release);
    t->chunk_count = c + 1u;
    atomic_store_explicit(&t->cap, cur_cap + len, memory_order_release);
    return 1;
}

static void free_rules(net_rule_t *rules, size_t count) {
    if (!rules) return;
    for (size_t i = 0; i < count; i++) free(rules[i].host);
    free(rules);
}

static int push_rule(net_rule_t **arr, size_t *count, const net_rule_t *rule) {
    if (*count >= SLIME_MAX_GRANT_RULES) return 0;
    net_rule_t *next = (net_rule_t *)realloc(*arr, (*count + 1u) * sizeof(net_rule_t));
    if (!next) return 0;
    *arr = next;
    (*arr)[*count] = *rule;
    (*count)++;
    return 1;
}

static int add_ip_rule(net_rule_t **arr, size_t *count, int is_v6, const uint8_t ip[16], int any_port, uint16_t port) {
    net_rule_t r;
    memset(&r, 0, sizeof(r));
    r.kind = is_v6 ? NET_HOST_IPV6 : NET_HOST_IPV4;
    memcpy(r.ip, ip, is_v6 ? 16u : 4u);
    r.port = port;
    r.any_port = any_port;
    return push_rule(arr, count, &r);
}

static int add_loopback_rules(slime_net_v1_t *n, int any_port, uint16_t port, int include_v6) {
    uint8_t v4[16];
    memset(v4, 0, sizeof(v4));
    v4[0] = 127u; v4[3] = 1u;
    if (!add_ip_rule(&n->listen_rules, &n->listen_count, 0, v4, any_port, port)) return 0;
    if (!add_ip_rule(&n->connect_rules, &n->connect_count, 0, v4, any_port, port)) return 0;
    if (include_v6) {
        uint8_t v6[16];
        memset(v6, 0, sizeof(v6));
        v6[15] = 1u;
        if (!add_ip_rule(&n->listen_rules, &n->listen_count, 1, v6, any_port, port)) return 0;
        if (!add_ip_rule(&n->connect_rules, &n->connect_count, 1, v6, any_port, port)) return 0;
    }
    return 1;
}

static int parse_grant_entry(slime_net_v1_t *n, const char *raw, size_t len) {
    if (len == 0u) return 0;
    for (size_t i = 0; i < len; i++) {
        unsigned char c = (unsigned char)raw[i];
        if (c <= 0x20u || c >= 0x7fu) return 0;
    }
    if (len == 8u && memcmp(raw, "loopback", 8u) == 0) {
        return add_loopback_rules(n, 1, 0u, 1);
    }
    if (len > 10u && memcmp(raw, "127.0.0.1:", 10u) == 0) {
        uint16_t port = 0u;
        if (!parse_port_strict(raw + 10u, len - 10u, 0, &port)) return 0;
        return add_loopback_rules(n, 0, port, 0);
    }
    if (len > 7u && memcmp(raw, "listen:", 7u) == 0) {
        const char *host_s = NULL;
        size_t host_len = 0u;
        int any_port = 0;
        uint16_t port = 0u;
        if (!split_grant_host_port(raw + 7u, len - 7u, &host_s, &host_len, &any_port, &port)) return 0;
        int is_v6 = 0;
        uint8_t ip[16];
        if (!parse_bracketed_or_v4(host_s, host_len, &is_v6, ip)) return 0;
        return add_ip_rule(&n->listen_rules, &n->listen_count, is_v6, ip, any_port, port);
    }
    if (len > 8u && memcmp(raw, "connect:", 8u) == 0) {
        const char *host_s = NULL;
        size_t host_len = 0u;
        int any_port = 0;
        uint16_t port = 0u;
        if (!split_grant_host_port(raw + 8u, len - 8u, &host_s, &host_len, &any_port, &port)) return 0;
        int is_v6 = 0;
        uint8_t ip[16];
        if (parse_bracketed_or_v4(host_s, host_len, &is_v6, ip)) {
            return add_ip_rule(&n->connect_rules, &n->connect_count, is_v6, ip, any_port, port);
        }
        char norm[256];
        if (!normalize_hostname_c(host_s, host_len, norm, sizeof(norm))) return 0;
        size_t nlen = strlen(norm);
        char *dup = (char *)malloc(nlen + 1u);
        if (!dup) return 0;
        memcpy(dup, norm, nlen + 1u);
        net_rule_t r;
        memset(&r, 0, sizeof(r));
        r.kind = NET_HOST_NAME;
        r.host = dup;
        r.port = port;
        r.any_port = any_port;
        if (!push_rule(&n->connect_rules, &n->connect_count, &r)) {
            free(dup);
            return 0;
        }
        return 1;
    }
    return 0;
}

static int rules_match_ip(
    const net_rule_t *rules, size_t count, int is_v6, const uint8_t ip[16], uint16_t port) {
    net_host_kind_t want = is_v6 ? NET_HOST_IPV6 : NET_HOST_IPV4;
    size_t cmp_len = is_v6 ? 16u : 4u;
    for (size_t i = 0; i < count; i++) {
        const net_rule_t *r = &rules[i];
        if (r->kind != want) continue;
        if (!r->any_port && r->port != port) continue;
        if (memcmp(r->ip, ip, cmp_len) == 0) return 1;
    }
    return 0;
}

static int rules_match_host(
    const net_rule_t *rules, size_t count, const char *norm_host, uint16_t port) {
    for (size_t i = 0; i < count; i++) {
        const net_rule_t *r = &rules[i];
        if (r->kind != NET_HOST_NAME || !r->host) continue;
        if (!r->any_port && r->port != port) continue;
        if (strcmp(r->host, norm_host) == 0) return 1;
    }
    return 0;
}

static int alloc_net_slot(
    net_slot_table_t *t, size_t base_size, size_t hard_max, int dynamic_cap,
    size_t *hint, int fd, uint64_t *out_handle) {
    for (int attempt = 0; attempt < 2; attempt++) {
        size_t cap = atomic_load_explicit(&t->cap, memory_order_relaxed);
        if (cap > 0u) {
            size_t start = hint ? (*hint % cap) : 0u;
            for (size_t off = 0; off < cap; off++) {
                size_t i = (start + off) % cap;
                net_slot_t *s = slot_table_at(t, base_size, i);
                if (!s) continue;
                pthread_mutex_lock(&s->mu);
                if (!s->used && !s->exhausted && !atomic_load_explicit(&s->closing, memory_order_relaxed)) {
                    if (s->gen == 0) s->gen = 1;
                    s->used = 1;
                    s->fd = fd;
                    s->write_closed = 0;
                    s->in_flight = 0;
                    atomic_store_explicit(&s->closing, 0, memory_order_relaxed);
                    atomic_store_explicit(&s->want_write, 0, memory_order_relaxed);
                    s->watched_events = 0;
                    s->watched_fd = -1;
                    uint64_t h = slime_handle_pack((uint32_t)(i + 1u), s->gen);
                    pthread_mutex_unlock(&s->mu);
                    if (hint) *hint = (i + 1u) % cap;
                    *out_handle = h;
                    return 1;
                }
                pthread_mutex_unlock(&s->mu);
            }
        }
        if (!dynamic_cap || attempt > 0) break;
        if (!slot_table_grow_locked(t, base_size, hard_max)) break;
        if (hint) *hint = cap;
    }
    return 0;
}

static _Atomic(slime_net_wait_fn) g_wait_hook = NULL;
static _Atomic(slime_net_wait_closing_fn) g_wait_closing_hook = NULL;
static _Atomic(slime_net_wait_many_fn) g_wait_many_hook = NULL;
static _Atomic(slime_net_wait_many_closing_fn) g_wait_many_closing_hook = NULL;
static _Atomic(slime_net_cancel_fd_fn) g_cancel_fd_hook = NULL;
static _Atomic(slime_net_blocking_fn) g_blocking_hook = NULL;
static _Atomic(slime_net_dns_fn) g_dns_hook = NULL;
static _Atomic(slime_net_signal_wake_fn) g_signal_wake_hook = NULL;
static _Atomic int g_signal_wake_fd = -1;

void slime_net_v1_set_wait_hook(slime_net_wait_fn hook) {
    atomic_store_explicit(&g_wait_hook, hook, memory_order_release);
}

void slime_net_v1_set_wait_closing_hook(slime_net_wait_closing_fn hook) {
    atomic_store_explicit(&g_wait_closing_hook, hook, memory_order_release);
}

void slime_net_v1_set_wait_many_hook(slime_net_wait_many_fn hook) {
    atomic_store_explicit(&g_wait_many_hook, hook, memory_order_release);
}

void slime_net_v1_set_wait_many_closing_hook(slime_net_wait_many_closing_fn hook) {
    atomic_store_explicit(&g_wait_many_closing_hook, hook, memory_order_release);
}

static void net_waiter_add_locked(slime_net_v1_t *net, net_waiter_t *w) {
    atomic_init(&w->closed, 0);
    w->prev = NULL;
    w->next = net->waiters_head;
    if (net->waiters_head) net->waiters_head->prev = w;
    net->waiters_head = w;
}

static void net_waiter_remove_locked(slime_net_v1_t *net, net_waiter_t *w) {
    if (w->prev) w->prev->next = w->next;
    else if (net->waiters_head == w) net->waiters_head = w->next;
    if (w->next) w->next->prev = w->prev;
    w->prev = NULL;
    w->next = NULL;
}

static int net_waiters_notify_close_locked(slime_net_v1_t *net) {
    int any = 0;
    for (net_waiter_t *w = net->waiters_head; w; w = w->next) {
        atomic_store_explicit(&w->closed, 1, memory_order_release);
        any = 1;
    }
    return any;
}

void slime_net_v1_set_cancel_fd_hook(slime_net_cancel_fd_fn hook) {
    atomic_store_explicit(&g_cancel_fd_hook, hook, memory_order_release);
}

void slime_net_v1_set_blocking_hook(slime_net_blocking_fn hook) {
    atomic_store_explicit(&g_blocking_hook, hook, memory_order_release);
}

void slime_net_v1_set_dns_hook(slime_net_dns_fn hook) {
    atomic_store_explicit(&g_dns_hook, hook, memory_order_release);
}

void slime_net_v1_set_signal_wake_hook(slime_net_signal_wake_fn hook) {
    atomic_store_explicit(&g_signal_wake_hook, hook, memory_order_release);
}

void slime_net_v1_set_signal_wake_fd(int fd) {
    atomic_store_explicit(&g_signal_wake_fd, fd, memory_order_release);
}

static void drain_sig_wake_fd(int fd) {
#if !defined(_WIN32)
    if (fd < 0) return;
    unsigned char wb[32];
    while (read(fd, wb, sizeof(wb)) > 0) {}
#else
    (void)fd;
#endif
}

static net_slot_t *slot_acquire(
    const net_slot_table_t *t, size_t base_size, uint64_t handle, int *out_fd, int *out_wclosed) {
    if (!t || !slime_handle_valid(handle)) return NULL;
    uint32_t slot = slime_handle_slot(handle);
    net_slot_t *s = slot_table_at(t, base_size, (size_t)(slot - 1u));
    if (!s) return NULL;
    pthread_mutex_lock(&s->mu);
    if (!s->used || s->exhausted || atomic_load_explicit(&s->closing, memory_order_relaxed)
        || s->gen != slime_handle_gen(handle) || s->fd < 0) {
        pthread_mutex_unlock(&s->mu);
        return NULL;
    }
    s->in_flight++;
    if (out_fd) *out_fd = s->fd;
    if (out_wclosed) *out_wclosed = s->write_closed;
    pthread_mutex_unlock(&s->mu);
    return s;
}

static void slot_release(slime_net_v1_t *net, net_slot_t *s, int is_listener) {
    if (!s) return;
    int fd_to_close = -1;
    pthread_mutex_lock(&net->mu);
    pthread_mutex_lock(&s->mu);
    if (s->in_flight > 0) s->in_flight--;
    if (s->in_flight == 0 && atomic_load_explicit(&s->closing, memory_order_relaxed)) {
        fd_to_close = s->fd;
        s->fd = -1;
        atomic_store_explicit(&s->closing, 0, memory_order_relaxed);
        if (s->gen == UINT32_MAX) s->exhausted = 1;
        else s->gen++;
        if (is_listener) {
            atomic_fetch_sub_explicit(&net->live_listeners, 1, memory_order_release);
        } else {
            atomic_fetch_sub_explicit(&net->live_streams, 1, memory_order_release);
        }
    }
    pthread_mutex_unlock(&s->mu);
    pthread_mutex_unlock(&net->mu);
    if (fd_to_close >= 0) (void)close(fd_to_close);
}

static void reactor_watch_fd_locked(slime_net_v1_t *n, int fd, uint8_t prev_events, uint8_t events, uint64_t tag) {
    if (n->reactor_fd < 0 || fd < 0) return;
#if defined(SLIME_NET_KQUEUE)
    struct kevent kev[2];
    int k = 0;
    if ((events & SLIME_EV_READ) && !(prev_events & SLIME_EV_READ)) {
        EV_SET(&kev[k++], (uintptr_t)fd, EVFILT_READ, EV_ADD | EV_ENABLE, 0, 0, (void *)(uintptr_t)tag);
    } else if (!(events & SLIME_EV_READ) && (prev_events & SLIME_EV_READ)) {
        EV_SET(&kev[k++], (uintptr_t)fd, EVFILT_READ, EV_DELETE, 0, 0, NULL);
    }
    if ((events & SLIME_EV_WRITE) && !(prev_events & SLIME_EV_WRITE)) {
        EV_SET(&kev[k++], (uintptr_t)fd, EVFILT_WRITE, EV_ADD | EV_ENABLE, 0, 0, (void *)(uintptr_t)tag);
    } else if (!(events & SLIME_EV_WRITE) && (prev_events & SLIME_EV_WRITE)) {
        EV_SET(&kev[k++], (uintptr_t)fd, EVFILT_WRITE, EV_DELETE, 0, 0, NULL);
    }
    if (k > 0) (void)kevent(n->reactor_fd, kev, k, NULL, 0, NULL);
#elif defined(SLIME_NET_EPOLL)
    struct epoll_event ev;
    memset(&ev, 0, sizeof(ev));
    if (events & SLIME_EV_READ) ev.events |= EPOLLIN | EPOLLRDHUP;
    if (events & SLIME_EV_WRITE) ev.events |= EPOLLOUT;
    ev.data.u64 = tag;
    int op = (prev_events == 0) ? EPOLL_CTL_ADD : EPOLL_CTL_MOD;
    if (epoll_ctl(n->reactor_fd, op, fd, &ev) != 0) {
        if (op == EPOLL_CTL_ADD && errno == EEXIST) {
            (void)epoll_ctl(n->reactor_fd, EPOLL_CTL_MOD, fd, &ev);
        } else if (op == EPOLL_CTL_MOD && errno == ENOENT) {
            (void)epoll_ctl(n->reactor_fd, EPOLL_CTL_ADD, fd, &ev);
        }
    }
#else
    (void)prev_events; (void)events; (void)tag;
#endif
}

static void reactor_detach_fd_locked(slime_net_v1_t *n, int fd, uint8_t prev_events) {
    if (n->reactor_fd < 0 || fd < 0 || prev_events == 0) return;
#if defined(SLIME_NET_KQUEUE)
    struct kevent kev[2];
    int k = 0;
    if (prev_events & SLIME_EV_READ) {
        EV_SET(&kev[k++], (uintptr_t)fd, EVFILT_READ, EV_DELETE, 0, 0, NULL);
    }
    if (prev_events & SLIME_EV_WRITE) {
        EV_SET(&kev[k++], (uintptr_t)fd, EVFILT_WRITE, EV_DELETE, 0, 0, NULL);
    }
    if (k > 0) (void)kevent(n->reactor_fd, kev, k, NULL, 0, NULL);
#elif defined(SLIME_NET_EPOLL)
    (void)epoll_ctl(n->reactor_fd, EPOLL_CTL_DEL, fd, NULL);
#endif
}

static int ensure_reactor_locked(slime_net_v1_t *n) {
#if defined(SLIME_NET_KQUEUE) || defined(SLIME_NET_EPOLL)
    if (n->reactor_fd >= 0) return 0;
#if defined(SLIME_NET_KQUEUE)
    int fd = kqueue();
    if (fd >= 0) {
        int fl = fcntl(fd, F_GETFD, 0);
        if (fl >= 0) (void)fcntl(fd, F_SETFD, fl | FD_CLOEXEC);
    }
#else
    int fd = epoll_create1(EPOLL_CLOEXEC);
#endif
    if (fd < 0) return -1;
    n->reactor_fd = fd;
    n->reactor_chan_fd = -1;
    n->reactor_sig_fd = -1;
    n->reactor_listener_fd = -1;
    size_t init_cap = atomic_load_explicit(&n->streams.cap, memory_order_acquire);
    if (init_cap == 0u) init_cap = 1u;
    n->slot_to_vec = (uint32_t *)calloc(init_cap, sizeof(uint32_t));
    n->slot_wait_gen = (uint64_t *)calloc(init_cap, sizeof(uint64_t));
    n->slot_seen_gen = (uint64_t *)calloc(init_cap, sizeof(uint64_t));
    if (!n->slot_to_vec || !n->slot_wait_gen || !n->slot_seen_gen) {
        free(n->slot_to_vec); n->slot_to_vec = NULL;
        free(n->slot_wait_gen); n->slot_wait_gen = NULL;
        free(n->slot_seen_gen); n->slot_seen_gen = NULL;
        close(fd);
        n->reactor_fd = -1;
        return -1;
    }
    n->reactor_slot_cap = init_cap;
    return 0;
#else
    (void)n;
    return -1;
#endif
}

/* Register before checking the queue: an earlier send is in the queue,
 * a later send signals the descriptor. Balance every prior registration. */
static int chan_recheck(const slime_wait_chan_t *chan, int *chan_active, void *out_msg) {
    if (!*chan_active || !chan) return 0;
    chan->wake_arm(chan->chan);
    int crc = chan->try_recv(chan->chan, out_msg);
    if (crc == 1) return 1;
    if (crc == -1) {
        chan->wake_disarm(chan->chan);
        *chan_active = 0;
        return -1;
    }
    return 0;
}

#if defined(SLIME_NET_KQUEUE) || defined(SLIME_NET_EPOLL)
static void reactor_disable_chan(slime_net_v1_t *net) {
    pthread_mutex_lock(&net->reactor_mu);
    if (net->reactor_chan_fd >= 0) {
        reactor_detach_fd_locked(net, net->reactor_chan_fd, SLIME_EV_READ);
        net->reactor_chan_fd = -1;
        net->reactor_chan_ptr = NULL;
    }
    pthread_mutex_unlock(&net->reactor_mu);
}

static int ensure_reactor_slot_arrays_locked(slime_net_v1_t *n, size_t need_cap) {
    if (need_cap <= n->reactor_slot_cap) return 0;
    uint32_t *tv = (uint32_t *)realloc(n->slot_to_vec, need_cap * sizeof(uint32_t));
    if (!tv) return -1;
    n->slot_to_vec = tv;
    uint64_t *wg = (uint64_t *)realloc(n->slot_wait_gen, need_cap * sizeof(uint64_t));
    if (!wg) return -1;
    n->slot_wait_gen = wg;
    uint64_t *sg = (uint64_t *)realloc(n->slot_seen_gen, need_cap * sizeof(uint64_t));
    if (!sg) return -1;
    n->slot_seen_gen = sg;
    size_t add = need_cap - n->reactor_slot_cap;
    memset(n->slot_to_vec + n->reactor_slot_cap, 0, add * sizeof(uint32_t));
    memset(n->slot_wait_gen + n->reactor_slot_cap, 0, add * sizeof(uint64_t));
    memset(n->slot_seen_gen + n->reactor_slot_cap, 0, add * sizeof(uint64_t));
    n->reactor_slot_cap = need_cap;
    return 0;
}

/* Idle streams stay registered between waits. Drop a removed stream on its
 * first stale event so level-triggered EOF cannot keep the reactor awake. */
static void reactor_drop_stream(slime_net_v1_t *net, size_t idx) {
    pthread_mutex_lock(&net->mu);
    net_slot_t *s = slot_table_at(&net->streams, net->chunk_base_size, idx);
    if (s) {
        pthread_mutex_lock(&net->reactor_mu);
        reactor_detach_fd_locked(net, s->watched_fd, s->watched_events);
        pthread_mutex_unlock(&net->reactor_mu);
        s->watched_fd = -1;
        s->watched_events = 0;
    }
    pthread_mutex_unlock(&net->mu);
}
#endif

static int wait_fd_closing(
    int fd, short events, uint64_t deadline_ns, short *out_revents, const _Atomic uint8_t *closing) {
    if (closing && atomic_load_explicit(closing, memory_order_acquire)) return -3;
    if (deadline_ns != 0) {
        if (closing) {
            slime_net_wait_closing_fn chook = atomic_load_explicit(&g_wait_closing_hook, memory_order_acquire);
            if (chook) {
                int hrc = chook(fd, events, deadline_ns, out_revents, (const void *)closing);
                if (hrc != 1) return hrc;
            }
        }
        slime_net_wait_fn hook = atomic_load_explicit(&g_wait_hook, memory_order_acquire);
        if (hook) {
            int hrc = hook(fd, events, deadline_ns, out_revents);
            if (hrc != 1) return hrc;
        }
    }
    for (;;) {
        if (closing && atomic_load_explicit(closing, memory_order_acquire)) return -3;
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
            if (errno == EINTR) {
                slime_net_signal_wake_fn sw = atomic_load_explicit(&g_signal_wake_hook, memory_order_acquire);
                if (sw && sw()) return -2;
                continue;
            }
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

static int wait_fd(int fd, short events, uint64_t deadline_ns, short *out_revents) {
    return wait_fd_closing(fd, events, deadline_ns, out_revents, NULL);
}
