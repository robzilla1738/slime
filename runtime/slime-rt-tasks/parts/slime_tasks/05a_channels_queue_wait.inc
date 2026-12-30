
/* Open-addressed task_id -> uint32_t map with backward-shift deletion (no tombstones).
 * Callers reserve before committing a waiter so pop/cancel/expire/close never allocate. */
typedef struct st_id_slot_t {
    slime_task_id_t key; /* 0 = empty */
    uint32_t val;
    uint32_t _pad;
} st_id_slot_t;

typedef struct st_id_map_t {
    st_id_slot_t *slots;
    size_t cap;
    size_t len;
} st_id_map_t;

static size_t st_id_hash(slime_task_id_t k, size_t mask) {
    uint64_t h = k * UINT64_C(0x9e3779b97f4a7c15);
    return (size_t)(h ^ (h >> 32)) & mask;
}

static ST_NOINLINE uint32_t st_id_map_get(const st_id_map_t *m, slime_task_id_t key) {
    if (!key || !m->cap) return UINT32_MAX;
    size_t mask = m->cap - 1u;
    size_t i = st_id_hash(key, mask);
    for (;;) {
        slime_task_id_t k = m->slots[i].key;
        if (k == key) return m->slots[i].val;
        if (k == 0) return UINT32_MAX;
        i = (i + 1u) & mask;
    }
}

static void st_id_map_put_raw(st_id_slot_t *slots, size_t cap, slime_task_id_t key, uint32_t val) {
    size_t mask = cap - 1u;
    size_t i = st_id_hash(key, mask);
    for (;;) {
        if (slots[i].key == 0 || slots[i].key == key) {
            slots[i].key = key;
            slots[i].val = val;
            return;
        }
        i = (i + 1u) & mask;
    }
}

static ST_NOINLINE void st_id_map_put(st_id_map_t *m, slime_task_id_t key, uint32_t val) {
    if (!key || !m->cap) return;
    size_t mask = m->cap - 1u;
    size_t i = st_id_hash(key, mask);
    for (;;) {
        if (m->slots[i].key == key) {
            m->slots[i].val = val;
            return;
        }
        if (m->slots[i].key == 0) {
            m->slots[i].key = key;
            m->slots[i].val = val;
            m->len++;
            return;
        }
        i = (i + 1u) & mask;
    }
}

static ST_NOINLINE void st_id_map_del(st_id_map_t *m, slime_task_id_t key) {
    if (!key || !m->cap) return;
    size_t mask = m->cap - 1u;
    size_t i = st_id_hash(key, mask);
    for (;;) {
        slime_task_id_t k = m->slots[i].key;
        if (k == 0) return;
        if (k == key) break;
        i = (i + 1u) & mask;
    }
    m->len--;
    size_t hole = i;
    for (;;) {
        i = (i + 1u) & mask;
        slime_task_id_t k = m->slots[i].key;
        if (k == 0) {
            m->slots[hole].key = 0;
            m->slots[hole].val = 0;
            return;
        }
        size_t home = st_id_hash(k, mask);
        /* Move entry at i back to hole if hole lies cyclically in [home, i). */
        if ((i > hole && (home <= hole || home > i)) ||
            (i < hole && (home <= hole && home > i))) {
            m->slots[hole] = m->slots[i];
            hole = i;
        }
    }
}

static ST_NOINLINE bool st_id_map_reserve(st_id_map_t *m, size_t max_entries) {
    if (max_entries == 0) return true;
    if (max_entries > SIZE_MAX / 2u) return false;
    size_t need = max_entries * 2u;
    if (m->cap >= need) return true;
    size_t nc = m->cap ? m->cap : 32u;
    while (nc < need) {
        if (nc > SIZE_MAX / 2u / sizeof(st_id_slot_t)) return false;
        nc *= 2u;
    }
    st_id_slot_t *ns = (st_id_slot_t *)calloc(nc, sizeof(st_id_slot_t));
    if (!ns) return false;
    for (size_t i = 0; i < m->cap; i++) {
        if (m->slots[i].key != 0) {
            st_id_map_put_raw(ns, nc, m->slots[i].key, m->slots[i].val);
        }
    }
    free(m->slots);
    m->slots = ns;
    m->cap = nc;
    return true;
}

static void st_id_map_free(st_id_map_t *m) {
    free(m->slots);
    m->slots = NULL;
    m->cap = 0;
    m->len = 0;
}

/* Bounded & zero-capacity rendezvous MPMC channel */
typedef struct st_chan_sender_t {
    slime_task_id_t task_id;
    uint8_t *item;
    uint64_t deadline_ns;
    uint32_t prev;
    uint32_t next;
    uint32_t heap_idx;
    bool has_deadline;
} st_chan_sender_t;

typedef struct st_chan_recver_t {
    slime_task_id_t task_id;
    uint64_t deadline_ns;
    uint8_t *handoff; /* Reserved only on rendezvous channels. */
    uint32_t prev;
    uint32_t next;
    uint32_t heap_idx;
    bool has_deadline;
} st_chan_recver_t;

typedef struct st_send_res_t {
    slime_task_id_t task_id;
    int result; /* 1 ok, -1 closed, -2 timed_out, -3 cancelled */
    uint8_t *rejected_item;
} st_send_res_t;

typedef struct st_recv_handoff_t {
    slime_task_id_t task_id;
    uint8_t *item;
} st_recv_handoff_t;

typedef struct st_blk_node_t {
    slime_task_id_t tid;
    uint64_t deadline_ns;
    bool has_deadline;
    bool linked;
    bool closed_wake;
    bool timed_out;
    bool cancelled_wake;
    const void *src;
    void *dst;
    bool done;
    struct st_blk_node_t *prev;
    struct st_blk_node_t *next;
} st_blk_node_t;

struct slime_chan_t {
    slime_task_pool_t *pool;
    slime_sync_id_t id;
    const char *label;
    size_t cap;
    size_t elem_size;
    st_mutex_t mu;
    st_cond_t wait_cv;
    uint64_t wait_gen;
    uint32_t os_waiters;
    uint64_t earliest_deadline_ns;
    _Atomic uint64_t earliest_deadline_atomic;
    size_t wake_waiters;
    int wake_read_fd;
    int wake_write_fd;
    bool wake_signaled;
    st_blk_node_t *blk_send_head;
    st_blk_node_t *blk_send_tail;
    size_t blk_send_len;
    st_blk_node_t *blk_recv_head;
    st_blk_node_t *blk_recv_tail;
    size_t blk_recv_len;
    size_t blk_timed_count;
    uint8_t *buf;
    size_t head;
    size_t len;
    bool closed;
    uint64_t seq;
    st_chan_sender_t *send_waiters;
    uint32_t sw_head;
    uint32_t sw_tail;
    uint32_t sw_free;
    size_t sw_len;
    size_t sw_used;
    size_t sw_cap;
    st_id_map_t sw_map;
    uint32_t *sw_heap;
    size_t sw_heap_len;
    size_t sw_heap_cap;
    st_send_res_t *send_res;
    size_t sr_len;
    size_t sr_cap;
    st_id_map_t sr_map;
    st_chan_recver_t *recv_waiters;
    uint32_t rw_head;
    uint32_t rw_tail;
    uint32_t rw_free;
    size_t rw_len;
    size_t rw_used;
    size_t rw_cap;
    st_id_map_t rw_map;
    uint32_t *rw_heap;
    size_t rw_heap_len;
    size_t rw_heap_cap;
    st_recv_handoff_t *recv_handoffs;
    size_t rh_len;
    size_t rh_cap;
    st_id_map_t rh_map;
    slime_task_id_t *recv_timed_out;
    size_t rto_len;
    size_t rto_cap;
    st_id_map_t rto_map;
    size_t peak_len;
    size_t peak_send_waiters;
    size_t peak_recv_waiters;
    uint64_t sent_total;
    uint64_t recv_total;
    uint64_t rejected_full_total;
    uint64_t rejected_closed_total;
    slime_chan_t *prev_chan;
    slime_chan_t *next_chan;
    size_t in_timer_scan;
    bool destroying;
};

static void chan_set_earliest_locked(slime_chan_t *c, uint64_t dl) {
    c->earliest_deadline_ns = dl;
    atomic_store_explicit(&c->earliest_deadline_atomic, dl, memory_order_seq_cst);
}

static void chan_notify_locked(slime_chan_t *c) {
    c->wait_gen++;
    if (c->os_waiters > 0) {
        st_cond_broadcast(&c->wait_cv);
    }
}

static void chan_signal_wake_locked(slime_chan_t *c) {
    if (c->wake_waiters && !c->wake_signaled) {
#ifdef _WIN32
        uint64_t one = 1;
        int wr = send((SOCKET)(intptr_t)c->wake_write_fd, (const char *)&one, 1, 0);
        c->wake_signaled = wr > 0 || WSAGetLastError() == WSAEWOULDBLOCK;
#else
        uint64_t one = 1;
        size_t nbytes = (c->wake_write_fd == c->wake_read_fd) ? sizeof(one) : 1u;
        ssize_t wr;
        do {
            wr = write(c->wake_write_fd, &one, nbytes);
        } while (wr < 0 && errno == EINTR);
        c->wake_signaled = wr > 0 || errno == EAGAIN;
#endif
    }
}

static void st_io_notify_channel_deadline(slime_task_pool_t *pool);

/* Caller holds c->mu. Updates pool->earliest_timer_ns and wakes workers (or the
 * dedicated reactor thread) only when this deadline is strictly earlier. */
static ST_NOINLINE void chan_note_deadline_locked(slime_chan_t *c, uint64_t deadline_ns) {
    if (deadline_ns == UINT64_MAX) {
        return;
    }
    if (deadline_ns < c->earliest_deadline_ns) {
        chan_set_earliest_locked(c, deadline_ns);
    }
    slime_task_pool_t *pool = c->pool;
    if (!pool || pool->deterministic) {
        return;
    }
    size_t scan_active = atomic_load_explicit(&pool->timer_scan_active, memory_order_seq_cst);
    uint64_t cur = atomic_load_explicit(&pool->earliest_timer_atomic, memory_order_seq_cst);
    if (scan_active == 0u && deadline_ns >= cur) return;
    bool notify_io = false;
    st_mutex_lock(&pool->mu);
    pool->timer_epoch++;
    if (deadline_ns < pool->earliest_timer_ns) {
        pool->earliest_timer_ns = deadline_ns;
        atomic_store_explicit(&pool->earliest_timer_atomic, deadline_ns, memory_order_release);
        pool_notify_locked(pool, 1);
        notify_io = true;
    }
    st_mutex_unlock(&pool->mu);
    if (notify_io) {
        st_io_notify_channel_deadline(pool);
    }
}

static ST_NOINLINE void blk_push_tail(st_blk_node_t **head, st_blk_node_t **tail, size_t *len, size_t *timed, st_blk_node_t *node) {
    node->prev = *tail;
    node->next = NULL;
    node->linked = true;
    if (*tail) {
        (*tail)->next = node;
    } else {
        *head = node;
    }
    *tail = node;
    (*len)++;
    if (node->has_deadline) (*timed)++;
}

static ST_NOINLINE st_blk_node_t *blk_pop_head(st_blk_node_t **head, st_blk_node_t **tail, size_t *len, size_t *timed) {
    st_blk_node_t *n = *head;
    if (!n) {
        return NULL;
    }
    *head = n->next;
    if (*head) {
        (*head)->prev = NULL;
    } else {
        *tail = NULL;
    }
    n->prev = NULL;
    n->next = NULL;
    n->linked = false;
    if (*len > 0) {
        (*len)--;
    }
    if (n->has_deadline && *timed > 0) (*timed)--;
    return n;
}

static ST_NOINLINE void blk_unlink(st_blk_node_t **head, st_blk_node_t **tail, size_t *len, size_t *timed, st_blk_node_t *node) {
    if (!node->linked) {
        return;
    }
    if (node->prev) {
        node->prev->next = node->next;
    } else if (*head == node) {
        *head = node->next;
    }
    if (node->next) {
        node->next->prev = node->prev;
    } else if (*tail == node) {
        *tail = node->prev;
    }
    node->prev = NULL;
    node->next = NULL;
    node->linked = false;
    if (*len > 0) {
        (*len)--;
    }
    if (node->has_deadline && *timed > 0) (*timed)--;
}

static bool task_is_cancelled_or_done_locked(slime_task_pool_t *pool, slime_task_id_t tid);

/* Pop the first live blocked receiver waiter (skipping cancelled/retired fibers).
 * Caller holds chan->mu (and NOT pool->mu). Wakes skipped waiters via `wakes`
 * so buffered waiters still re-check len/closed before returning -3 (#199). */
static st_blk_node_t *blk_pop_live_recv_locked(slime_chan_t *chan, st_wakes_t *wakes) {
    while (chan->blk_recv_head) {
        st_blk_node_t *br = blk_pop_head(&chan->blk_recv_head, &chan->blk_recv_tail, &chan->blk_recv_len, &chan->blk_timed_count);
        if (br->tid == 0) return br;
        st_mutex_lock(&chan->pool->mu);
        bool skip = task_is_cancelled_or_done_locked(chan->pool, br->tid);
        if (skip) stage_wake_locked(wakes, chan->pool, br->tid);
        st_mutex_unlock(&chan->pool->mu);
        if (!skip) return br;
    }
    return NULL;
}

/* Pop the first live blocked sender waiter (skipping cancelled/retired fibers;
 * send_wait checks cancelled FIRST per #199). Caller holds chan->mu. */
static st_blk_node_t *blk_pop_live_send_locked(slime_chan_t *chan, st_wakes_t *wakes) {
    while (chan->blk_send_head) {
        st_blk_node_t *bs = blk_pop_head(&chan->blk_send_head, &chan->blk_send_tail, &chan->blk_send_len, &chan->blk_timed_count);
        if (bs->tid == 0) return bs;
        st_mutex_lock(&chan->pool->mu);
        bool skip = task_is_cancelled_or_done_locked(chan->pool, bs->tid);
        if (skip) {
            bs->cancelled_wake = true;
            stage_wake_locked(wakes, chan->pool, bs->tid);
        }
        st_mutex_unlock(&chan->pool->mu);
        if (!skip) return bs;
    }
    return NULL;
}

/* Walk channels in registration order, stopping at the last ID that
 * existed on entry. A pinned channel stays linked until all scans release
 * it. Read its successor only under pool->mu, since unpinned neighbors
 * may disappear while the batch is running. Never take chan->mu here
 * while holding pool->mu. */
static size_t chan_expire_waiters_and_min(slime_chan_t *chan, uint64_t now_ns, uint64_t *out_min_deadline);

void slime_task_pool_fire_expired_timers(slime_task_pool_t *pool, uint64_t now_ns) {
    if (!pool) return;
    slime_chan_t *batch[64];
    uint64_t scan_min = UINT64_MAX;
    st_mutex_lock(&pool->mu);
    atomic_fetch_add_explicit(&pool->timer_scan_active, 1, memory_order_seq_cst);
    uint64_t start_epoch = pool->timer_epoch;
    uint64_t last_id = pool->next_sync_id;
    slime_chan_t *cursor = pool->first_chan;
    while (cursor && cursor->id <= last_id) {
        size_t count = 0;
        while (cursor && cursor->id <= last_id && count < 64) {
            if (!cursor->destroying) {
                uint64_t ch_dl = atomic_load_explicit(&cursor->earliest_deadline_atomic, memory_order_seq_cst);
                if (ch_dl > now_ns) {
                    if (ch_dl < scan_min) scan_min = ch_dl;
                    cursor = cursor->next_chan;
                    continue;
                }
                cursor->in_timer_scan++;
                batch[count++] = cursor;
            }
            cursor = cursor->next_chan;
        }
        if (!count) break;
        st_mutex_unlock(&pool->mu);
        for (size_t i = 0; i < count; i++) {
            uint64_t ch_min = UINT64_MAX;
            (void)chan_expire_waiters_and_min(batch[i], now_ns, &ch_min);
            if (ch_min < scan_min) {
                scan_min = ch_min;
            }
        }
        st_mutex_lock(&pool->mu);
        cursor = batch[count - 1]->next_chan;
        bool wake_destroy = false;
        for (size_t i = 0; i < count; i++) {
            if (--batch[i]->in_timer_scan == 0 && batch[i]->destroying) {
                wake_destroy = true;
            }
        }
        if (wake_destroy) st_cond_broadcast(&pool->join_cv);
    }
    if (pool->timer_epoch == start_epoch) {
        pool->earliest_timer_ns = scan_min;
    } else if (scan_min < pool->earliest_timer_ns) {
        pool->earliest_timer_ns = scan_min;
    }
    atomic_store_explicit(&pool->earliest_timer_atomic, pool->earliest_timer_ns, memory_order_seq_cst);
    atomic_fetch_sub_explicit(&pool->timer_scan_active, 1, memory_order_seq_cst);
    st_mutex_unlock(&pool->mu);
}

static slime_chan_t *chan_create_internal(
    slime_task_pool_t *pool,
    size_t capacity,
    size_t elem_size,
    const char *label) {
    if (!pool || elem_size == 0 || (capacity > 0 && capacity > SIZE_MAX / elem_size)) {
        return NULL;
    }
    slime_chan_t *c = (slime_chan_t *)calloc(1, sizeof(slime_chan_t));
    if (!c) {
        return NULL;
    }
    c->pool = pool;
    c->label = label ? label : "chan";
    c->cap = capacity;
    c->elem_size = elem_size;
    c->sw_head = c->sw_tail = c->sw_free = UINT32_MAX;
    c->rw_head = c->rw_tail = c->rw_free = UINT32_MAX;
    if (capacity > 0) {
        c->buf = (uint8_t *)malloc(capacity * elem_size);
        if (!c->buf) {
            free(c);
            return NULL;
        }
    }
    st_mutex_init(&c->mu);
    st_cond_init(&c->wait_cv);
    c->earliest_deadline_ns = UINT64_MAX;
    atomic_init(&c->earliest_deadline_atomic, UINT64_MAX);
    c->wake_read_fd = -1;
    c->wake_write_fd = -1;
    st_mutex_lock(&pool->mu);
    c->id = ++pool->next_sync_id;
    c->prev_chan = pool->last_chan;
    if (pool->last_chan) pool->last_chan->next_chan = c;
    else pool->first_chan = c;
    pool->last_chan = c;
    st_mutex_unlock(&pool->mu);
    return c;
}

slime_chan_t *slime_chan_create(
    slime_task_pool_t *pool,
    size_t capacity,
    size_t elem_size,
    const char *label) {
    if (capacity == 0) {
        return NULL;
    }
    return chan_create_internal(pool, capacity, elem_size, label);
}

slime_chan_t *slime_chan_create_rendezvous(
    slime_task_pool_t *pool,
    size_t elem_size,
    const char *label) {
    return chan_create_internal(pool, 0, elem_size, label);
}

void slime_chan_destroy(slime_chan_t *chan) {
    if (!chan) {
        return;
    }
    if (chan->pool) {
        st_mutex_lock(&chan->pool->mu);
        chan->destroying = true;
        while (chan->in_timer_scan > 0) {
            st_cond_wait(&chan->pool->join_cv, &chan->pool->mu);
        }
        if (chan->prev_chan) chan->prev_chan->next_chan = chan->next_chan;
        else chan->pool->first_chan = chan->next_chan;
        if (chan->next_chan) chan->next_chan->prev_chan = chan->prev_chan;
        else chan->pool->last_chan = chan->prev_chan;
        for (size_t i = 0; i < chan->pool->slots_cap; i++) {
            for (st_task_entry_t *e = chan->pool->slots[i]; e; e = e->slot_next) {
                if (e->waiting_chan == chan) e->waiting_chan = NULL;
            }
        }
        st_mutex_unlock(&chan->pool->mu);
    }
    for (uint32_t idx = chan->sw_head; idx != UINT32_MAX; idx = chan->send_waiters[idx].next) {
        free(chan->send_waiters[idx].item);
    }
    for (size_t i = 0; i < chan->sr_len; i++) {
        free(chan->send_res[i].rejected_item);
    }
    for (size_t i = 0; i < chan->rh_len; i++) {
        free(chan->recv_handoffs[i].item);
    }
    for (uint32_t idx = chan->rw_head; idx != UINT32_MAX; idx = chan->recv_waiters[idx].next) {
        free(chan->recv_waiters[idx].handoff);
    }
    free(chan->send_waiters);
    st_id_map_free(&chan->sw_map);
    free(chan->sw_heap);
    free(chan->send_res);
    st_id_map_free(&chan->sr_map);
    free(chan->recv_waiters);
    st_id_map_free(&chan->rw_map);
    free(chan->rw_heap);
    free(chan->recv_handoffs);
    st_id_map_free(&chan->rh_map);
    free(chan->recv_timed_out);
    st_id_map_free(&chan->rto_map);
    free(chan->buf);
#ifdef _WIN32
    if (chan->wake_read_fd >= 0) {
        closesocket((SOCKET)(intptr_t)chan->wake_read_fd);
    }
    if (chan->wake_write_fd >= 0 && chan->wake_write_fd != chan->wake_read_fd) {
        closesocket((SOCKET)(intptr_t)chan->wake_write_fd);
    }
#else
    if (chan->wake_read_fd >= 0) {
        close(chan->wake_read_fd);
    }
    if (chan->wake_write_fd >= 0 && chan->wake_write_fd != chan->wake_read_fd) {
        close(chan->wake_write_fd);
    }
#endif
    st_cond_destroy(&chan->wait_cv);
    st_mutex_destroy(&chan->mu);
    free(chan);
}

static bool task_is_cancelled_or_done_locked(slime_task_pool_t *pool, slime_task_id_t tid) {
    st_task_entry_t *e = slot_get_locked(pool, tid);
    if (!e) {
        return tid != 0;
    }
    return e->frame.cancelled != 0;
}

static void record_send_res_locked(slime_chan_t *c, slime_task_id_t tid, int res, uint8_t *rejected_item);

/* Shared binary min-heap helpers for timed channel waiters (O(log N) push/update/remove). */
static uint64_t st_heap_dl(const void *nodes, size_t stride, size_t dl_off, uint32_t idx) {
    uint64_t dl = 0;
    memcpy(&dl, (const uint8_t *)nodes + (size_t)idx * stride + dl_off, sizeof(dl));
    return dl;
}

static uint32_t st_heap_idx_get(const void *nodes, size_t stride, size_t hi_off, uint32_t idx) {
    uint32_t hi = 0;
    memcpy(&hi, (const uint8_t *)nodes + (size_t)idx * stride + hi_off, sizeof(hi));
    return hi;
}

static void st_heap_idx_set(void *nodes, size_t stride, size_t hi_off, uint32_t idx, uint32_t hi) {
    memcpy((uint8_t *)nodes + (size_t)idx * stride + hi_off, &hi, sizeof(hi));
}

static ST_NOINLINE void st_wait_heap_fix_locked(
    uint32_t *h, size_t hlen, void *nodes, size_t stride, size_t dl_off, size_t hi_off,
    size_t i, uint32_t idx) {
    uint64_t dl = st_heap_dl(nodes, stride, dl_off, idx);
    while (i > 0u) {
        size_t p = (i - 1u) / 2u;
        if (st_heap_dl(nodes, stride, dl_off, h[p]) <= dl) break;
        h[i] = h[p];
        st_heap_idx_set(nodes, stride, hi_off, h[i], (uint32_t)i);
        i = p;
    }
    while (2u * i + 1u < hlen) {
        size_t ch = 2u * i + 1u;
        if (ch + 1u < hlen && st_heap_dl(nodes, stride, dl_off, h[ch + 1u]) < st_heap_dl(nodes, stride, dl_off, h[ch])) ch++;
        if (st_heap_dl(nodes, stride, dl_off, h[ch]) >= dl) break;
        h[i] = h[ch];
        st_heap_idx_set(nodes, stride, hi_off, h[i], (uint32_t)i);
        i = ch;
    }
    h[i] = idx;
    st_heap_idx_set(nodes, stride, hi_off, idx, (uint32_t)i);
}

static ST_NOINLINE void st_wait_heap_remove_locked(
    uint32_t *h, size_t *hlen, void *nodes, size_t stride, size_t dl_off, size_t hi_off, uint32_t idx) {
    uint32_t hi = st_heap_idx_get(nodes, stride, hi_off, idx);
    if (hi == UINT32_MAX) return;
    st_heap_idx_set(nodes, stride, hi_off, idx, UINT32_MAX);
    size_t last = --(*hlen);
    if ((size_t)hi != last) {
        st_wait_heap_fix_locked(h, *hlen, nodes, stride, dl_off, hi_off, (size_t)hi, h[last]);
    }
}

static ST_NOINLINE bool st_wait_heap_reserve_locked(uint32_t **heap, size_t len, size_t *cap) {
    if (len < *cap) return true;
    if (*cap > SIZE_MAX / sizeof(uint32_t) / 2u) return false;
    size_t nc = *cap ? *cap * 2u : 16u;
    uint32_t *nh = (uint32_t *)realloc(*heap, nc * sizeof(uint32_t));
    if (!nh) return false;
    *heap = nh;
    *cap = nc;
    return true;
}

static void sw_heap_fix_locked(slime_chan_t *c, size_t i, uint32_t idx) {
    st_wait_heap_fix_locked(c->sw_heap, c->sw_heap_len, c->send_waiters,
        sizeof(st_chan_sender_t), offsetof(st_chan_sender_t, deadline_ns),
        offsetof(st_chan_sender_t, heap_idx), i, idx);
}

static void sw_heap_remove_locked(slime_chan_t *c, uint32_t idx) {
    st_wait_heap_remove_locked(c->sw_heap, &c->sw_heap_len, c->send_waiters,
        sizeof(st_chan_sender_t), offsetof(st_chan_sender_t, deadline_ns),
        offsetof(st_chan_sender_t, heap_idx), idx);
}

static bool sw_heap_reserve_locked(slime_chan_t *c) {
    return st_wait_heap_reserve_locked(&c->sw_heap, c->sw_heap_len, &c->sw_heap_cap);
}

static void rw_heap_fix_locked(slime_chan_t *c, size_t i, uint32_t idx) {
    st_wait_heap_fix_locked(c->rw_heap, c->rw_heap_len, c->recv_waiters,
        sizeof(st_chan_recver_t), offsetof(st_chan_recver_t, deadline_ns),
        offsetof(st_chan_recver_t, heap_idx), i, idx);
}

static void rw_heap_remove_locked(slime_chan_t *c, uint32_t idx) {
    st_wait_heap_remove_locked(c->rw_heap, &c->rw_heap_len, c->recv_waiters,
        sizeof(st_chan_recver_t), offsetof(st_chan_recver_t, deadline_ns),
        offsetof(st_chan_recver_t, heap_idx), idx);
}

static bool rw_heap_reserve_locked(slime_chan_t *c) {
    return st_wait_heap_reserve_locked(&c->rw_heap, c->rw_heap_len, &c->rw_heap_cap);
}

static uint32_t sw_alloc_node_locked(slime_chan_t *c) {
    if (c->sw_free != UINT32_MAX) {
        uint32_t idx = c->sw_free;
        c->sw_free = c->send_waiters[idx].next;
        return idx;
    }
    return (uint32_t)c->sw_used++;
}

static ST_NOINLINE void sw_unlink_node_locked(slime_chan_t *c, uint32_t idx) {
    st_chan_sender_t *n = &c->send_waiters[idx];
    if (n->has_deadline) {
        sw_heap_remove_locked(c, idx);
        n->has_deadline = false;
    }
    st_id_map_del(&c->sw_map, n->task_id);
    if (n->prev != UINT32_MAX) c->send_waiters[n->prev].next = n->next;
    else c->sw_head = n->next;
    if (n->next != UINT32_MAX) c->send_waiters[n->next].prev = n->prev;
    else c->sw_tail = n->prev;
    n->prev = n->next = UINT32_MAX;
    n->task_id = 0;
    n->item = NULL;
    n->next = c->sw_free;
    c->sw_free = idx;
    c->sw_len--;
}

static uint32_t rw_alloc_node_locked(slime_chan_t *c) {
    if (c->rw_free != UINT32_MAX) {
        uint32_t idx = c->rw_free;
        c->rw_free = c->recv_waiters[idx].next;
        return idx;
    }
    return (uint32_t)c->rw_used++;
}

static ST_NOINLINE void rw_unlink_node_locked(slime_chan_t *c, uint32_t idx) {
    st_chan_recver_t *n = &c->recv_waiters[idx];
    if (n->has_deadline) {
        rw_heap_remove_locked(c, idx);
        n->has_deadline = false;
    }
    st_id_map_del(&c->rw_map, n->task_id);
    if (n->prev != UINT32_MAX) c->recv_waiters[n->prev].next = n->next;
    else c->rw_head = n->next;
    if (n->next != UINT32_MAX) c->recv_waiters[n->next].prev = n->prev;
    else c->rw_tail = n->prev;
    n->prev = n->next = UINT32_MAX;
    n->task_id = 0;
    n->handoff = NULL;
    n->next = c->rw_free;
    c->rw_free = idx;
    c->rw_len--;
}

/* A timeout must remain observable after the channel unlinks its waiter.
 * Reserve before parking, including unresolved timeouts from earlier waves. */
static ST_NOINLINE bool reserve_recv_timeout_locked(slime_chan_t *c, size_t timed_waiters) {
    size_t need = c->rto_len + timed_waiters + 1u;
    if (need <= c->rto_cap && st_id_map_reserve(&c->rto_map, need)) return true;
    if (c->rto_cap > SIZE_MAX / sizeof(slime_task_id_t) / 2u) return false;
    size_t nc = c->rto_cap == 0 ? 16u : c->rto_cap;
    while (nc < need) {
        if (nc > SIZE_MAX / sizeof(slime_task_id_t) / 2u) return false;
        nc *= 2u;
    }
    if (!st_id_map_reserve(&c->rto_map, nc)) return false;
    slime_task_id_t *nb = (slime_task_id_t *)realloc(c->recv_timed_out, nc * sizeof(*nb));
    if (!nb) return false;
    c->recv_timed_out = nb;
    c->rto_cap = nc;
    return true;
}

static ST_NOINLINE void record_recv_timed_out_locked(slime_chan_t *c, slime_task_id_t tid) {
    uint32_t idx = (uint32_t)c->rto_len++;
    c->recv_timed_out[idx] = tid;
    st_id_map_put(&c->rto_map, tid, idx);
}

static ST_NOINLINE bool take_recv_timed_out_locked(slime_chan_t *c, slime_task_id_t tid) {
    uint32_t idx = st_id_map_get(&c->rto_map, tid);
    if (idx == UINT32_MAX) return false;
    st_id_map_del(&c->rto_map, tid);
    size_t last = --c->rto_len;
    if ((size_t)idx != last) {
        slime_task_id_t moved = c->recv_timed_out[last];
        c->recv_timed_out[idx] = moved;
        st_id_map_put(&c->rto_map, moved, idx);
    }
    return true;
}

static ST_NOINLINE void record_recv_handoff_locked(slime_chan_t *c, slime_task_id_t tid, uint8_t *item) {
    uint32_t idx = (uint32_t)c->rh_len++;
    c->recv_handoffs[idx] = (st_recv_handoff_t){tid, item};
    st_id_map_put(&c->rh_map, tid, idx);
}

static ST_NOINLINE uint8_t *take_recv_handoff_locked(slime_chan_t *c, slime_task_id_t tid) {
    uint32_t idx = st_id_map_get(&c->rh_map, tid);
    if (idx == UINT32_MAX) return NULL;
    uint8_t *item = c->recv_handoffs[idx].item;
    st_id_map_del(&c->rh_map, tid);
    size_t last = --c->rh_len;
    if ((size_t)idx != last) {
        st_recv_handoff_t moved = c->recv_handoffs[last];
        c->recv_handoffs[idx] = moved;
        st_id_map_put(&c->rh_map, moved.task_id, idx);
    }
    return item;
}

/* Reserve a rendezvous payload and result slot before parking. Neither
 * try_send nor a blocking sender needs an allocation to deliver to a poller. */
static ST_NOINLINE uint8_t *reserve_handoff_locked(slime_chan_t *c) {
    size_t need = c->rh_len + c->rw_len + 1u;
    if (need > c->rh_cap) {
        if (c->rh_cap > SIZE_MAX / sizeof(st_recv_handoff_t) / 2u) return NULL;
        size_t nc = c->rh_cap == 0 ? 16u : c->rh_cap;
        while (nc < need) {
            if (nc > SIZE_MAX / sizeof(st_recv_handoff_t) / 2u) return NULL;
            nc *= 2u;
        }
        if (!st_id_map_reserve(&c->rh_map, nc)) return NULL;
        st_recv_handoff_t *nb = (st_recv_handoff_t *)realloc(c->recv_handoffs, nc * sizeof(*nb));
        if (!nb) return NULL;
        c->recv_handoffs = nb;
        c->rh_cap = nc;
    } else if (!st_id_map_reserve(&c->rh_map, need)) {
        return NULL;
    }
    return (uint8_t *)malloc(c->elem_size);
}

static void remove_recv_idx_locked(slime_chan_t *chan, uint32_t idx) {
    free(chan->recv_waiters[idx].handoff);
    rw_unlink_node_locked(chan, idx);
}

static void remove_recv_locked(slime_chan_t *chan, slime_task_id_t tid) {
    uint32_t idx = st_id_map_get(&chan->rw_map, tid);
    if (idx != UINT32_MAX) {
        remove_recv_idx_locked(chan, idx);
    }
}

static void chan_remove_waiter(slime_chan_t *chan, slime_task_id_t tid) {
    st_mutex_lock(&chan->mu);
    uint32_t sidx = st_id_map_get(&chan->sw_map, tid);
    if (sidx != UINT32_MAX) {
        uint8_t *item = chan->send_waiters[sidx].item;
        sw_unlink_node_locked(chan, sidx);
        record_send_res_locked(chan, tid, -3, item);
    }
    remove_recv_locked(chan, tid);
    (void)take_recv_timed_out_locked(chan, tid);
    st_mutex_unlock(&chan->mu);
}

static ST_NOINLINE bool reserve_send_result_locked(slime_chan_t *c) {
    size_t need = c->sr_len + c->sw_len + 1u;
    if (need <= c->sr_cap && st_id_map_reserve(&c->sr_map, need)) return true;
    size_t nc = c->sr_cap == 0 ? 16u : c->sr_cap;
    while (nc < need) {
        if (nc > SIZE_MAX / sizeof(st_send_res_t) / 2u) return false;
        nc *= 2u;
    }
    if (!st_id_map_reserve(&c->sr_map, nc)) return false;
    st_send_res_t *nr = (st_send_res_t *)realloc(c->send_res, nc * sizeof(*nr));
    if (!nr) return false;
    c->send_res = nr;
    c->sr_cap = nc;
    return true;
}

/* Each parked sender reserved one result slot until the caller takes
 * its outcome. Returning a rejected payload must never allocate. */
static ST_NOINLINE void record_send_res_locked(slime_chan_t *c, slime_task_id_t tid, int res, uint8_t *rejected_item) {
    uint32_t idx = (uint32_t)c->sr_len++;
    c->send_res[idx] = (st_send_res_t){tid, res, rejected_item};
    st_id_map_put(&c->sr_map, tid, idx);
}

static void note_peak_len(slime_chan_t *c) {
    if (c->len > c->peak_len) {
        c->peak_len = c->len;
    }
}

static void note_peak_sw(slime_chan_t *c) {
    size_t total = c->sw_len + c->blk_send_len;
    if (total > c->peak_send_waiters) {
        c->peak_send_waiters = total;
    }
}

static void note_peak_rw(slime_chan_t *c) {
    size_t total = c->rw_len + c->blk_recv_len;
    if (total > c->peak_recv_waiters) {
        c->peak_recv_waiters = total;
    }
}

static void unlink_first_recv_locked(slime_chan_t *chan, slime_task_id_t tid) {
    remove_recv_idx_locked(chan, chan->rw_head);
    st_task_entry_t *re = slot_get_locked(chan->pool, tid);
    if (re && re->waiting_chan == chan) re->waiting_chan = NULL;
    wg_clear_wait_locked(chan->pool, tid);
}

/* Both locks are held and the first receiver is live. */
static void deliver_handoff_locked(slime_chan_t *chan, slime_task_id_t tid, const void *item) {
    uint8_t *copy = chan->recv_waiters[chan->rw_head].handoff;
    memcpy(copy, item, chan->elem_size);
    record_recv_handoff_locked(chan, tid, copy);
    chan->recv_waiters[chan->rw_head].handoff = NULL;
    unlink_first_recv_locked(chan, tid);
}

static slime_task_id_t first_live_recv_waiter_locked(slime_chan_t *chan) {
    while (chan->rw_head != UINT32_MAX) {
        slime_task_id_t tid = chan->recv_waiters[chan->rw_head].task_id;
        if (tid && !task_is_cancelled_or_done_locked(chan->pool, tid)) return tid;
        unlink_first_recv_locked(chan, tid);
    }
    return 0;
}

static slime_task_id_t pop_live_recv_waiter_locked(slime_chan_t *chan) {
    slime_task_id_t tid = first_live_recv_waiter_locked(chan);
    if (tid) unlink_first_recv_locked(chan, tid);
    return tid;
}

static bool pop_send_waiter_head_locked(slime_chan_t *chan, slime_task_id_t *out_tid, uint8_t **out_item) {
    if (chan->sw_head == UINT32_MAX) return false;
    uint32_t idx = chan->sw_head;
    *out_tid = chan->send_waiters[idx].task_id;
    *out_item = chan->send_waiters[idx].item;
    sw_unlink_node_locked(chan, idx);
    return true;
}

int slime_chan_poll_send_wait(
    slime_chan_t *chan,
    slime_task_id_t task_id,
    const void *item,
    bool has_deadline,
    uint64_t deadline_ns,
    uint64_t now_ns,
    bool cancelled,
    void *out_rejected) {
    if (!chan || !item) {
        return -1;
    }
    if (cancelled) {
        if (out_rejected) {
            memcpy(out_rejected, item, chan->elem_size);
        }
        return -3;
    }
    slime_task_id_t wake_recv = 0;
    st_wakes_t skipped_wakes = {0};
    uint64_t seq = 0;
    SLIME_REC_TLS_FLUSH();
    st_mutex_lock(&chan->mu);
    if (chan->closed) {
        chan->rejected_closed_total++;
        st_mutex_unlock(&chan->mu);
        if (out_rejected) {
            memcpy(out_rejected, item, chan->elem_size);
        }
        return -1;
    }
    if (chan->cap == 0) {
        st_blk_node_t *br = blk_pop_live_recv_locked(chan, &skipped_wakes);
        if (br) {
            memcpy(br->dst, item, chan->elem_size);
            br->done = true;
            slime_task_id_t btid = br->tid;
            seq = ++chan->seq;
            chan->sent_total++;
            chan->recv_total++;
            if (btid == 0) {
                chan_notify_locked(chan);
            }
            st_mutex_unlock(&chan->mu);
            publish_wakes(&skipped_wakes, chan->pool);
            if (btid != 0) {
                wake_task(chan->pool, btid);
            }
            return 1;
        }
        st_mutex_lock(&chan->pool->mu);
        slime_task_id_t rtid = first_live_recv_waiter_locked(chan);
        if (rtid != 0) {
            deliver_handoff_locked(chan, rtid, item);
            seq = ++chan->seq;
            chan->sent_total++;
            st_task_entry_t *te = slot_get_locked(chan->pool, task_id);
            if (te && te->waiting_chan == chan) {
                te->waiting_chan = NULL;
            }
            wg_clear_wait_locked(chan->pool, task_id);
            wake_recv = rtid;
            st_mutex_unlock(&chan->pool->mu);
            st_mutex_unlock(&chan->mu);
            publish_wakes(&skipped_wakes, chan->pool);
            goto sent_ok;
        }
        st_mutex_unlock(&chan->pool->mu);
    } else if (chan->len == 0 && chan->blk_recv_head) {
        st_blk_node_t *br = blk_pop_live_recv_locked(chan, &skipped_wakes);
        if (br) {
            memcpy(br->dst, item, chan->elem_size);
            br->done = true;
            wake_recv = br->tid;
            seq = ++chan->seq;
            chan->sent_total++;
            chan->recv_total++;
            if (wake_recv == 0) {
                chan_notify_locked(chan);
            }
            st_mutex_lock(&chan->pool->mu);
            st_task_entry_t *te = slot_get_locked(chan->pool, task_id);
            if (te && te->waiting_chan == chan) {
                te->waiting_chan = NULL;
            }
            wg_clear_wait_locked(chan->pool, task_id);
            st_mutex_unlock(&chan->pool->mu);
            st_mutex_unlock(&chan->mu);
            publish_wakes(&skipped_wakes, chan->pool);
            goto sent_ok;
        }
    }
    if (chan->cap > 0 && chan->len < chan->cap) {
        size_t tail = (chan->head + chan->len) % chan->cap;
        memcpy(chan->buf + tail * chan->elem_size, item, chan->elem_size);
        chan->len++;
        note_peak_len(chan);
        seq = ++chan->seq;
        chan->sent_total++;
        chan_notify_locked(chan);
        chan_signal_wake_locked(chan);
        st_mutex_lock(&chan->pool->mu);
        st_task_entry_t *te = slot_get_locked(chan->pool, task_id);
        if (te && te->waiting_chan == chan) {
            te->waiting_chan = NULL;
        }
        wg_clear_wait_locked(chan->pool, task_id);
        wake_recv = pop_live_recv_waiter_locked(chan);
        st_mutex_unlock(&chan->pool->mu);
        st_mutex_unlock(&chan->mu);
        publish_wakes(&skipped_wakes, chan->pool);
        goto sent_ok;
    }

    if (has_deadline && now_ns >= deadline_ns) {
        st_mutex_unlock(&chan->mu);
        publish_wakes(&skipped_wakes, chan->pool);
        if (out_rejected) {
            memcpy(out_rejected, item, chan->elem_size);
        }
        return -2;
    }

    uint32_t existing = st_id_map_get(&chan->sw_map, task_id);
    if (existing != UINT32_MAX) {
        st_chan_sender_t *sn = &chan->send_waiters[existing];
        if (has_deadline && !sn->has_deadline && !sw_heap_reserve_locked(chan)) {
            st_mutex_unlock(&chan->mu);
            publish_wakes(&skipped_wakes, chan->pool);
            if (out_rejected) memcpy(out_rejected, item, chan->elem_size);
            return SLIME_CHAN_NO_MEMORY;
        }
        if (sn->has_deadline && !has_deadline) {
            sw_heap_remove_locked(chan, existing);
            sn->has_deadline = false;
            sn->deadline_ns = deadline_ns;
        } else if (has_deadline) {
            bool was_timed = sn->has_deadline;
            sn->has_deadline = true;
            sn->deadline_ns = deadline_ns;
            if (was_timed) {
                sw_heap_fix_locked(chan, (size_t)sn->heap_idx, existing);
            } else {
                sw_heap_fix_locked(chan, chan->sw_heap_len++, existing);
            }
        }
        st_mutex_lock(&chan->pool->mu);
        st_task_entry_t *te = slot_get_locked(chan->pool, task_id);
        if (te) te->waiting_chan = chan;
        wg_set_wait_locked(chan->pool, task_id, chan->id, chan->label);
        st_mutex_unlock(&chan->pool->mu);
        if (has_deadline) chan_note_deadline_locked(chan, deadline_ns);
        st_mutex_unlock(&chan->mu);
        publish_wakes(&skipped_wakes, chan->pool);
        return 0;
    }
    if (!reserve_send_result_locked(chan)
        || (has_deadline && !sw_heap_reserve_locked(chan))
        || !st_id_map_reserve(&chan->sw_map, chan->sw_len + 1u)) {
        st_mutex_unlock(&chan->mu);
        publish_wakes(&skipped_wakes, chan->pool);
        if (out_rejected) memcpy(out_rejected, item, chan->elem_size);
        return SLIME_CHAN_NO_MEMORY;
    }
    if (chan->sw_free == UINT32_MAX && chan->sw_used == chan->sw_cap) {
        size_t nc = chan->sw_cap == 0 ? 16u : chan->sw_cap * 2u;
        if (nc > (size_t)UINT32_MAX - 1u || chan->sw_cap > SIZE_MAX / sizeof(st_chan_sender_t) / 2u) {
            st_mutex_unlock(&chan->mu);
            publish_wakes(&skipped_wakes, chan->pool);
            if (out_rejected) memcpy(out_rejected, item, chan->elem_size);
            return SLIME_CHAN_NO_MEMORY;
        }
        st_chan_sender_t *nw =
            (st_chan_sender_t *)realloc(chan->send_waiters, nc * sizeof(st_chan_sender_t));
        if (!nw) {
            st_mutex_unlock(&chan->mu);
            publish_wakes(&skipped_wakes, chan->pool);
            if (out_rejected) memcpy(out_rejected, item, chan->elem_size);
            return SLIME_CHAN_NO_MEMORY;
        }
        chan->send_waiters = nw;
        chan->sw_cap = nc;
    }
    uint8_t *copy = (uint8_t *)malloc(chan->elem_size);
    if (!copy) {
        st_mutex_unlock(&chan->mu);
        publish_wakes(&skipped_wakes, chan->pool);
        if (out_rejected) memcpy(out_rejected, item, chan->elem_size);
        return SLIME_CHAN_NO_MEMORY;
    }
    memcpy(copy, item, chan->elem_size);
    uint32_t idx = sw_alloc_node_locked(chan);
    st_chan_sender_t *sn = &chan->send_waiters[idx];
    sn->task_id = task_id;
    sn->item = copy;
    sn->has_deadline = has_deadline;
    sn->deadline_ns = deadline_ns;
    sn->heap_idx = UINT32_MAX;
    sn->prev = chan->sw_tail;
    sn->next = UINT32_MAX;
    if (chan->sw_tail != UINT32_MAX) chan->send_waiters[chan->sw_tail].next = idx;
    else chan->sw_head = idx;
    chan->sw_tail = idx;
    chan->sw_len++;
    st_id_map_put(&chan->sw_map, task_id, idx);
    if (has_deadline) {
        sw_heap_fix_locked(chan, chan->sw_heap_len++, idx);
    }
    note_peak_sw(chan);
    st_mutex_lock(&chan->pool->mu);
    st_task_entry_t *te = slot_get_locked(chan->pool, task_id);
    if (te) te->waiting_chan = chan;
    wg_set_wait_locked(chan->pool, task_id, chan->id, chan->label);
    st_mutex_unlock(&chan->pool->mu);
    if (has_deadline) {
        chan_note_deadline_locked(chan, deadline_ns);
    }
    if (chan->cap == 0) {
        chan_signal_wake_locked(chan);
    }
    st_mutex_unlock(&chan->mu);
    publish_wakes(&skipped_wakes, chan->pool);
    return 0;

sent_ok: {
    slime_runtime_event_t ev;
    ev.kind = SLIME_EV_CHAN_SEND;
    ev.task_id = task_id;
    ev.sync_id = chan->id;
    ev.resource_slot = 0;
    ev.seq = seq;
    ev.label = chan->label;
    emit_event(chan->pool, ev);
    if (wake_recv != 0) {
        wake_task(chan->pool, wake_recv);
    }
    return 1;
}
}

int slime_chan_poll_send(slime_chan_t *chan, slime_task_id_t task_id, const void *item) {
    return slime_chan_poll_send_wait(chan, task_id, item, false, 0, 0, false, NULL);
}

int slime_chan_take_send_wait_result(slime_chan_t *chan, slime_task_id_t task_id, void *out_rejected) {
    if (!chan) {
        return -1;
    }
    st_mutex_lock(&chan->mu);
    uint32_t idx = st_id_map_get(&chan->sr_map, task_id);
    if (idx != UINT32_MAX) {
        int res = chan->send_res[idx].result;
        uint8_t *rej = chan->send_res[idx].rejected_item;
        st_id_map_del(&chan->sr_map, task_id);
        size_t last = --chan->sr_len;
        if ((size_t)idx != last) {
            st_send_res_t moved = chan->send_res[last];
            chan->send_res[idx] = moved;
            st_id_map_put(&chan->sr_map, moved.task_id, idx);
        }
        st_mutex_unlock(&chan->mu);
        if (rej) {
            if (out_rejected) memcpy(out_rejected, rej, chan->elem_size);
            free(rej);
        }
        return res;
    }
    st_mutex_unlock(&chan->mu);
    return 0;
}

int slime_chan_take_send_result(slime_chan_t *chan, slime_task_id_t task_id) {
    return slime_chan_take_send_wait_result(chan, task_id, NULL);
}

int slime_chan_poll_recv_wait_seq(
    slime_chan_t *chan,
    slime_task_id_t task_id,
    bool has_deadline,
    uint64_t deadline_ns,
    uint64_t now_ns,
    bool cancelled,
    void *out_item,
    uint64_t *out_deq_seq) {
    if (!chan || !out_item) {
        return -1;
    }
    slime_task_id_t wake_sender = 0;
    uint64_t rseq = 0;
    uint64_t sseq = 0;
    SLIME_REC_TLS_FLUSH();
    st_mutex_lock(&chan->mu);
    /* Expiry committed this wait's outcome under the same lock. A new
     * immediate deadline, unlike a committed timeout, still tests readiness. */
    if (take_recv_timed_out_locked(chan, task_id)) {
        st_mutex_unlock(&chan->mu);
        return -2;
    }
    uint8_t *handoff = take_recv_handoff_locked(chan, task_id);
    if (handoff) {
        memcpy(out_item, handoff, chan->elem_size);
        free(handoff);
        rseq = ++chan->seq;
        chan->recv_total++;
        st_mutex_lock(&chan->pool->mu);
        st_task_entry_t *te = slot_get_locked(chan->pool, task_id);
        if (te && te->waiting_chan == chan) {
            te->waiting_chan = NULL;
        }
        wg_clear_wait_locked(chan->pool, task_id);
        st_mutex_unlock(&chan->pool->mu);
        st_mutex_unlock(&chan->mu);
        goto recv_ok;
    }
    if (chan->len > 0) {
        memcpy(out_item, chan->buf + chan->head * chan->elem_size, chan->elem_size);
        chan->head = (chan->head + 1) % chan->cap;
        chan->len--;
        chan_notify_locked(chan);
        rseq = ++chan->seq;
        chan->recv_total++;
        st_mutex_lock(&chan->pool->mu);
        st_task_entry_t *te = slot_get_locked(chan->pool, task_id);
        if (te && te->waiting_chan == chan) {
            te->waiting_chan = NULL;
        }
        wg_clear_wait_locked(chan->pool, task_id);
        slime_task_id_t stid = 0;
        uint8_t *sitem = NULL;
        while (pop_send_waiter_head_locked(chan, &stid, &sitem)) {
            st_task_entry_t *se = slot_get_locked(chan->pool, stid);
            if (se && se->waiting_chan == chan) {
                se->waiting_chan = NULL;
            }
            wg_clear_wait_locked(chan->pool, stid);
            if (task_is_cancelled_or_done_locked(chan->pool, stid)) {
                record_send_res_locked(chan, stid, -3, sitem);
                continue;
            }
            size_t tail = (chan->head + chan->len) % chan->cap;
            memcpy(chan->buf + tail * chan->elem_size, sitem, chan->elem_size);
            free(sitem);
            chan->len++;
            note_peak_len(chan);
            sseq = ++chan->seq;
            chan->sent_total++;
            wake_sender = stid;
            record_send_res_locked(chan, wake_sender, 1, NULL);
            break;
        }
        st_mutex_unlock(&chan->pool->mu);
        st_mutex_unlock(&chan->mu);
        goto recv_ok;
    }
    if (chan->cap == 0 && chan->sw_len > 0) {
        st_mutex_lock(&chan->pool->mu);
        slime_task_id_t stid = 0;
        uint8_t *sitem = NULL;
        while (pop_send_waiter_head_locked(chan, &stid, &sitem)) {
            st_task_entry_t *se = slot_get_locked(chan->pool, stid);
            if (se && se->waiting_chan == chan) {
                se->waiting_chan = NULL;
            }
            wg_clear_wait_locked(chan->pool, stid);
            if (task_is_cancelled_or_done_locked(chan->pool, stid)) {
                record_send_res_locked(chan, stid, -3, sitem);
                continue;
            }
            memcpy(out_item, sitem, chan->elem_size);
            free(sitem);
            sseq = ++chan->seq;
            rseq = ++chan->seq;
            chan->sent_total++;
            chan->recv_total++;
            wake_sender = stid;
            record_send_res_locked(chan, wake_sender, 1, NULL);
            st_task_entry_t *te = slot_get_locked(chan->pool, task_id);
            if (te && te->waiting_chan == chan) {
                te->waiting_chan = NULL;
            }
            wg_clear_wait_locked(chan->pool, task_id);
            st_mutex_unlock(&chan->pool->mu);
            st_mutex_unlock(&chan->mu);
            goto recv_ok;
        }
        st_mutex_unlock(&chan->pool->mu);
    }
    if (chan->closed) {
        st_mutex_unlock(&chan->mu);
        return -1;
    }
    if (cancelled || (has_deadline && now_ns >= deadline_ns)) {
        remove_recv_locked(chan, task_id);
        st_mutex_unlock(&chan->mu);
        return cancelled ? -3 : -2;
    }
    uint32_t idx = st_id_map_get(&chan->rw_map, task_id);
    bool exists = (idx != UINT32_MAX);
    if (has_deadline && (!exists || !chan->recv_waiters[idx].has_deadline)
        && (!reserve_recv_timeout_locked(chan, chan->rw_heap_len) || !rw_heap_reserve_locked(chan))) {
        st_mutex_unlock(&chan->mu);
        return SLIME_CHAN_NO_MEMORY;
    }
    if (!exists) {
        if (!st_id_map_reserve(&chan->rw_map, chan->rw_len + 1u)) {
            st_mutex_unlock(&chan->mu);
            return SLIME_CHAN_NO_MEMORY;
        }
        if (chan->rw_free == UINT32_MAX && chan->rw_used == chan->rw_cap) {
            size_t nc = chan->rw_cap == 0 ? 16u : chan->rw_cap * 2u;
            if (nc > (size_t)UINT32_MAX - 1u || chan->rw_cap > SIZE_MAX / sizeof(st_chan_recver_t) / 2u) {
                st_mutex_unlock(&chan->mu);
                return SLIME_CHAN_NO_MEMORY;
            }
            st_chan_recver_t *nr =
                (st_chan_recver_t *)realloc(chan->recv_waiters, nc * sizeof(st_chan_recver_t));
            if (!nr) {
                st_mutex_unlock(&chan->mu);
                return SLIME_CHAN_NO_MEMORY;
            }
            chan->recv_waiters = nr;
            chan->rw_cap = nc;
        }
        uint8_t *rh_buf = chan->cap == 0 ? reserve_handoff_locked(chan) : NULL;
        if (chan->cap == 0 && !rh_buf) {
            st_mutex_unlock(&chan->mu);
            return SLIME_CHAN_NO_MEMORY;
        }
        idx = rw_alloc_node_locked(chan);
        st_chan_recver_t *rn = &chan->recv_waiters[idx];
        rn->task_id = task_id;
        rn->handoff = rh_buf;
        rn->has_deadline = has_deadline;
        rn->deadline_ns = deadline_ns;
        rn->heap_idx = UINT32_MAX;
        rn->prev = chan->rw_tail;
        rn->next = UINT32_MAX;
        if (chan->rw_tail != UINT32_MAX) chan->recv_waiters[chan->rw_tail].next = idx;
        else chan->rw_head = idx;
        chan->rw_tail = idx;
        chan->rw_len++;
        st_id_map_put(&chan->rw_map, task_id, idx);
        if (has_deadline) {
            rw_heap_fix_locked(chan, chan->rw_heap_len++, idx);
        }
        note_peak_rw(chan);
    } else {
        st_chan_recver_t *rn = &chan->recv_waiters[idx];
        if (rn->has_deadline && !has_deadline) {
            rw_heap_remove_locked(chan, idx);
            rn->has_deadline = false;
            rn->deadline_ns = deadline_ns;
        } else if (has_deadline) {
            bool was_timed = rn->has_deadline;
            rn->has_deadline = true;
            rn->deadline_ns = deadline_ns;
            if (was_timed) {
                rw_heap_fix_locked(chan, (size_t)rn->heap_idx, idx);
            } else {
                rw_heap_fix_locked(chan, chan->rw_heap_len++, idx);
            }
        }
    }
    st_mutex_lock(&chan->pool->mu);
    st_task_entry_t *te = slot_get_locked(chan->pool, task_id);
    if (te) te->waiting_chan = chan;
    wg_set_wait_locked(chan->pool, task_id, chan->id, chan->label);
    st_mutex_unlock(&chan->pool->mu);
    if (has_deadline) {
        chan_note_deadline_locked(chan, deadline_ns);
    }
    st_mutex_unlock(&chan->mu);
    return 0;

recv_ok: {
    slime_runtime_event_t ev;
    if (wake_sender != 0) {
        ev.kind = SLIME_EV_CHAN_SEND;
        ev.task_id = wake_sender;
        ev.sync_id = chan->id;
        ev.resource_slot = 0;
        ev.seq = sseq;
        ev.label = chan->label;
        emit_event(chan->pool, ev);
    }
    ev.kind = SLIME_EV_CHAN_RECV;
    ev.task_id = task_id;
    ev.sync_id = chan->id;
    ev.resource_slot = 0;
    ev.seq = rseq;
    ev.label = chan->label;
    emit_event(chan->pool, ev);
    if (wake_sender != 0) {
        wake_task(chan->pool, wake_sender);
    }
    if (out_deq_seq) {
        *out_deq_seq = rseq;
    }
    return 1;
}
}

int slime_chan_poll_recv_wait(
    slime_chan_t *chan,
    slime_task_id_t task_id,
    bool has_deadline,
    uint64_t deadline_ns,
    uint64_t now_ns,
    bool cancelled,
    void *out_item) {
    return slime_chan_poll_recv_wait_seq(
        chan, task_id, has_deadline, deadline_ns, now_ns, cancelled, out_item, NULL);
}

int slime_chan_poll_recv(slime_chan_t *chan, slime_task_id_t task_id, void *out_item) {
    return slime_chan_poll_recv_wait_seq(chan, task_id, false, 0, 0, false, out_item, NULL);
}
