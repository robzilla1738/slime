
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
