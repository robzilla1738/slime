
/* Bounded & zero-capacity rendezvous MPMC channel */
typedef struct st_chan_sender_t {
    slime_task_id_t task_id;
    uint8_t *item;
    bool has_deadline;
    uint64_t deadline_ns;
} st_chan_sender_t;

typedef struct st_chan_recver_t {
    slime_task_id_t task_id;
    bool has_deadline;
    uint64_t deadline_ns;
    uint8_t *handoff; /* Reserved only on rendezvous channels. */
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
    uint8_t *buf;
    size_t head;
    size_t len;
    bool closed;
    uint64_t seq;
    st_chan_sender_t *send_waiters;
    size_t sw_len;
    size_t sw_cap;
    st_send_res_t *send_res;
    size_t sr_len;
    size_t sr_cap;
    st_chan_recver_t *recv_waiters;
    size_t rw_len;
    size_t rw_cap;
    st_recv_handoff_t *recv_handoffs;
    size_t rh_len;
    size_t rh_cap;
    slime_task_id_t *recv_timed_out;
    size_t rto_len;
    size_t rto_cap;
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
static void chan_note_deadline_locked(slime_chan_t *c, uint64_t deadline_ns) {
    if (deadline_ns == UINT64_MAX) {
        return;
    }
    if (deadline_ns < c->earliest_deadline_ns) {
        c->earliest_deadline_ns = deadline_ns;
    }
    slime_task_pool_t *pool = c->pool;
    if (!pool || pool->deterministic) {
        return;
    }
    bool notify_io = false;
    st_mutex_lock(&pool->mu);
    if (deadline_ns < pool->earliest_timer_ns) {
        pool->earliest_timer_ns = deadline_ns;
        pool->timer_epoch++;
        pool_notify_locked(pool, 1);
        notify_io = true;
    }
    st_mutex_unlock(&pool->mu);
    if (notify_io) {
        st_io_notify_channel_deadline(pool);
    }
}

static void blk_push_tail(st_blk_node_t **head, st_blk_node_t **tail, size_t *len, st_blk_node_t *node) {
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
}

static st_blk_node_t *blk_pop_head(st_blk_node_t **head, st_blk_node_t **tail, size_t *len) {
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
    return n;
}

static void blk_unlink(st_blk_node_t **head, st_blk_node_t **tail, size_t *len, st_blk_node_t *node) {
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
}

static bool task_is_cancelled_or_done_locked(slime_task_pool_t *pool, slime_task_id_t tid);

/* Pop the first live blocked receiver waiter (skipping cancelled/retired fibers).
 * Caller holds chan->mu (and NOT pool->mu). Wakes skipped waiters via `wakes`
 * so buffered waiters still re-check len/closed before returning -3 (#199). */
static st_blk_node_t *blk_pop_live_recv_locked(slime_chan_t *chan, st_wakes_t *wakes) {
    while (chan->blk_recv_head) {
        st_blk_node_t *br = blk_pop_head(&chan->blk_recv_head, &chan->blk_recv_tail, &chan->blk_recv_len);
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
        st_blk_node_t *bs = blk_pop_head(&chan->blk_send_head, &chan->blk_send_tail, &chan->blk_send_len);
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
    uint64_t start_epoch = pool->timer_epoch;
    uint64_t last_id = pool->next_sync_id;
    slime_chan_t *cursor = pool->first_chan;
    while (cursor && cursor->id <= last_id) {
        size_t count = 0;
        while (cursor && cursor->id <= last_id && count < 64) {
            if (!cursor->destroying) {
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
    for (size_t i = 0; i < chan->sw_len; i++) {
        free(chan->send_waiters[i].item);
    }
    for (size_t i = 0; i < chan->sr_len; i++) {
        free(chan->send_res[i].rejected_item);
    }
    for (size_t i = 0; i < chan->rh_len; i++) {
        free(chan->recv_handoffs[i].item);
    }
    free(chan->send_waiters);
    free(chan->send_res);
    for (size_t i = 0; i < chan->rw_len; i++) free(chan->recv_waiters[i].handoff);
    free(chan->recv_waiters);
    free(chan->recv_handoffs);
    free(chan->recv_timed_out);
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

/* A timeout must remain observable after the channel unlinks its waiter.
 * Reserve before parking, including unresolved timeouts from earlier waves. */
static bool reserve_recv_timeout_locked(slime_chan_t *c, size_t timed_waiters) {
    if (c->rto_len + timed_waiters < c->rto_cap) return true;
    if (c->rto_cap > SIZE_MAX / sizeof(slime_task_id_t) / 2) return false;
    size_t nc = c->rto_cap == 0 ? 16 : c->rto_cap * 2;
    slime_task_id_t *nb = (slime_task_id_t *)realloc(c->recv_timed_out, nc * sizeof(*nb));
    if (!nb) return false;
    c->recv_timed_out = nb;
    c->rto_cap = nc;
    return true;
}

static bool take_recv_timed_out_locked(slime_chan_t *c, slime_task_id_t tid) {
    for (size_t i = 0; i < c->rto_len; i++) {
        if (c->recv_timed_out[i] == tid) {
            c->recv_timed_out[i] = c->recv_timed_out[--c->rto_len];
            return true;
        }
    }
    return false;
}

static uint8_t *take_recv_handoff_locked(slime_chan_t *c, slime_task_id_t tid) {
    for (size_t i = 0; i < c->rh_len; i++) {
        if (c->recv_handoffs[i].task_id == tid) {
            uint8_t *item = c->recv_handoffs[i].item;
            c->recv_handoffs[i] = c->recv_handoffs[--c->rh_len];
            return item;
        }
    }
    return NULL;
}

/* Reserve a rendezvous payload and result slot before parking. Neither
 * try_send nor a blocking sender needs an allocation to deliver to a poller. */
static uint8_t *reserve_handoff_locked(slime_chan_t *c) {
    if (c->rh_len + c->rw_len == c->rh_cap) {
        if (c->rh_cap > SIZE_MAX / sizeof(st_recv_handoff_t) / 2) return NULL;
        size_t nc = c->rh_cap == 0 ? 16 : c->rh_cap * 2;
        st_recv_handoff_t *nb = (st_recv_handoff_t *)realloc(c->recv_handoffs, nc * sizeof(*nb));
        if (!nb) return NULL;
        c->recv_handoffs = nb;
        c->rh_cap = nc;
    }
    return (uint8_t *)malloc(c->elem_size);
}

static void remove_recv_at_locked(slime_chan_t *chan, size_t i) {
    free(chan->recv_waiters[i].handoff);
    chan->rw_len--;
    memmove(chan->recv_waiters + i, chan->recv_waiters + i + 1,
            (chan->rw_len - i) * sizeof(st_chan_recver_t));
}

static void remove_recv_locked(slime_chan_t *chan, slime_task_id_t tid) {
    for (size_t i = 0; i < chan->rw_len; ++i) {
        if (chan->recv_waiters[i].task_id == tid) {
            remove_recv_at_locked(chan, i);
            return;
        }
    }
}

static void chan_remove_waiter(slime_chan_t *chan, slime_task_id_t tid) {
    st_mutex_lock(&chan->mu);
    for (size_t i = 0; i < chan->sw_len; ) {
        if (chan->send_waiters[i].task_id == tid) {
            uint8_t *item = chan->send_waiters[i].item;
            memmove(
                chan->send_waiters + i,
                chan->send_waiters + i + 1,
                (chan->sw_len - i - 1) * sizeof(st_chan_sender_t));
            chan->sw_len--;
            record_send_res_locked(chan, tid, -3, item);
        } else {
            i++;
        }
    }
    remove_recv_locked(chan, tid);
    (void)take_recv_timed_out_locked(chan, tid);
    st_mutex_unlock(&chan->mu);
}

static bool reserve_send_result_locked(slime_chan_t *c) {
    if (c->sr_len + c->sw_len < c->sr_cap) return true;
    if (c->sr_cap > SIZE_MAX / sizeof(st_send_res_t) / 2) return false;
    size_t nc = c->sr_cap == 0 ? 16 : c->sr_cap * 2;
    st_send_res_t *nr = (st_send_res_t *)realloc(c->send_res, nc * sizeof(*nr));
    if (!nr) return false;
    c->send_res = nr;
    c->sr_cap = nc;
    return true;
}

/* Each parked sender reserved one result slot until the caller takes
 * its outcome. Returning a rejected payload must never allocate. */
static void record_send_res_locked(slime_chan_t *c, slime_task_id_t tid, int res, uint8_t *rejected_item) {
    c->send_res[c->sr_len++] = (st_send_res_t){tid, res, rejected_item};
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
    remove_recv_at_locked(chan, 0);
    st_task_entry_t *re = slot_get_locked(chan->pool, tid);
    if (re && re->waiting_chan == chan) re->waiting_chan = NULL;
    wg_clear_wait_locked(chan->pool, tid);
}

/* Both locks are held and the first receiver is live. */
static void deliver_handoff_locked(slime_chan_t *chan, slime_task_id_t tid, const void *item) {
    uint8_t *copy = chan->recv_waiters[0].handoff;
    memcpy(copy, item, chan->elem_size);
    chan->recv_handoffs[chan->rh_len++] = (st_recv_handoff_t){tid, copy};
    chan->recv_waiters[0].handoff = NULL;
    unlink_first_recv_locked(chan, tid);
}

static slime_task_id_t first_live_recv_waiter_locked(slime_chan_t *chan) {
    while (chan->rw_len > 0) {
        slime_task_id_t tid = chan->recv_waiters[0].task_id;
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

    for (size_t i = 0; i < chan->sw_len; i++) {
        if (chan->send_waiters[i].task_id == task_id) {
            chan->send_waiters[i].has_deadline = has_deadline;
            chan->send_waiters[i].deadline_ns = deadline_ns;
            st_mutex_lock(&chan->pool->mu);
            st_task_entry_t *te = slot_get_locked(chan->pool, task_id);
            if (te) {
                te->waiting_chan = chan;
            }
            wg_set_wait_locked(chan->pool, task_id, chan->id, chan->label);
            st_mutex_unlock(&chan->pool->mu);
            if (has_deadline) {
                chan_note_deadline_locked(chan, deadline_ns);
            }
            st_mutex_unlock(&chan->mu);
            publish_wakes(&skipped_wakes, chan->pool);
            return 0;
        }
    }
    if (!reserve_send_result_locked(chan)) {
        st_mutex_unlock(&chan->mu);
        publish_wakes(&skipped_wakes, chan->pool);
        if (out_rejected) {
            memcpy(out_rejected, item, chan->elem_size);
        }
        return SLIME_CHAN_NO_MEMORY;
    }
    uint8_t *copy = (uint8_t *)malloc(chan->elem_size);
    if (!copy) {
        st_mutex_unlock(&chan->mu);
        publish_wakes(&skipped_wakes, chan->pool);
        if (out_rejected) {
            memcpy(out_rejected, item, chan->elem_size);
        }
        return SLIME_CHAN_NO_MEMORY;
    }
    memcpy(copy, item, chan->elem_size);
    if (chan->sw_len == chan->sw_cap) {
        size_t nc = chan->sw_cap == 0 ? 16 : chan->sw_cap * 2;
        st_chan_sender_t *nw =
            (st_chan_sender_t *)realloc(chan->send_waiters, nc * sizeof(st_chan_sender_t));
        if (!nw) {
            free(copy);
            st_mutex_unlock(&chan->mu);
            publish_wakes(&skipped_wakes, chan->pool);
            if (out_rejected) {
                memcpy(out_rejected, item, chan->elem_size);
            }
            return SLIME_CHAN_NO_MEMORY;
        }
        chan->send_waiters = nw;
        chan->sw_cap = nc;
    }
    chan->send_waiters[chan->sw_len].task_id = task_id;
    chan->send_waiters[chan->sw_len].item = copy;
    chan->send_waiters[chan->sw_len].has_deadline = has_deadline;
    chan->send_waiters[chan->sw_len].deadline_ns = deadline_ns;
    chan->sw_len++;
    note_peak_sw(chan);
    st_mutex_lock(&chan->pool->mu);
    st_task_entry_t *te = slot_get_locked(chan->pool, task_id);
    if (te) {
        te->waiting_chan = chan;
    }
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
    for (size_t i = 0; i < chan->sr_len; i++) {
        if (chan->send_res[i].task_id == task_id) {
            int res = chan->send_res[i].result;
            uint8_t *rej = chan->send_res[i].rejected_item;
            chan->send_res[i] = chan->send_res[--chan->sr_len];
            st_mutex_unlock(&chan->mu);
            if (rej) {
                if (out_rejected) {
                    memcpy(out_rejected, rej, chan->elem_size);
                }
                free(rej);
            }
            return res;
        }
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
        while (chan->sw_len > 0) {
            st_chan_sender_t s = chan->send_waiters[0];
            memmove(chan->send_waiters, chan->send_waiters + 1, (chan->sw_len - 1) * sizeof(st_chan_sender_t));
            chan->sw_len--;
            st_task_entry_t *se = slot_get_locked(chan->pool, s.task_id);
            if (se && se->waiting_chan == chan) {
                se->waiting_chan = NULL;
            }
            wg_clear_wait_locked(chan->pool, s.task_id);
            if (task_is_cancelled_or_done_locked(chan->pool, s.task_id)) {
                record_send_res_locked(chan, s.task_id, -3, s.item);
                continue;
            }
            size_t tail = (chan->head + chan->len) % chan->cap;
            memcpy(chan->buf + tail * chan->elem_size, s.item, chan->elem_size);
            free(s.item);
            chan->len++;
            note_peak_len(chan);
            sseq = ++chan->seq;
            chan->sent_total++;
            wake_sender = s.task_id;
            record_send_res_locked(chan, wake_sender, 1, NULL);
            break;
        }
        st_mutex_unlock(&chan->pool->mu);
        st_mutex_unlock(&chan->mu);
        goto recv_ok;
    }
    if (chan->cap == 0 && chan->sw_len > 0) {
        st_mutex_lock(&chan->pool->mu);
        while (chan->sw_len > 0) {
            st_chan_sender_t s = chan->send_waiters[0];
            memmove(chan->send_waiters, chan->send_waiters + 1, (chan->sw_len - 1) * sizeof(st_chan_sender_t));
            chan->sw_len--;
            st_task_entry_t *se = slot_get_locked(chan->pool, s.task_id);
            if (se && se->waiting_chan == chan) {
                se->waiting_chan = NULL;
            }
            wg_clear_wait_locked(chan->pool, s.task_id);
            if (task_is_cancelled_or_done_locked(chan->pool, s.task_id)) {
                record_send_res_locked(chan, s.task_id, -3, s.item);
                continue;
            }
            memcpy(out_item, s.item, chan->elem_size);
            free(s.item);
            sseq = ++chan->seq;
            rseq = ++chan->seq;
            chan->sent_total++;
            chan->recv_total++;
            wake_sender = s.task_id;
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
    size_t index = chan->rw_len, timed_waiters = 0;
    for (size_t i = 0; i < chan->rw_len; i++) {
        if (chan->recv_waiters[i].task_id == task_id) {
            index = i;
            if (!has_deadline || chan->recv_waiters[i].has_deadline) break;
        }
        timed_waiters += chan->recv_waiters[i].has_deadline;
    }
    bool exists = index < chan->rw_len;
    if (has_deadline && (!exists || !chan->recv_waiters[index].has_deadline)
            && !reserve_recv_timeout_locked(chan, timed_waiters)) {
        st_mutex_unlock(&chan->mu);
        return SLIME_CHAN_NO_MEMORY;
    }
    if (!exists) {
        if (chan->rw_len == chan->rw_cap) {
            size_t nc = chan->rw_cap == 0 ? 16 : chan->rw_cap * 2;
            st_chan_recver_t *nr =
                (st_chan_recver_t *)realloc(chan->recv_waiters, nc * sizeof(st_chan_recver_t));
            if (!nr) {
                st_mutex_unlock(&chan->mu);
                return SLIME_CHAN_NO_MEMORY;
            }
            chan->recv_waiters = nr;
            chan->rw_cap = nc;
        }
        uint8_t *handoff = chan->cap == 0 ? reserve_handoff_locked(chan) : NULL;
        if (chan->cap == 0 && !handoff) {
            st_mutex_unlock(&chan->mu);
            return SLIME_CHAN_NO_MEMORY;
        }
        chan->recv_waiters[index].task_id = task_id;
        chan->recv_waiters[index].handoff = handoff;
        chan->rw_len++;
        note_peak_rw(chan);
    }
    chan->recv_waiters[index].has_deadline = has_deadline;
    chan->recv_waiters[index].deadline_ns = deadline_ns;
    st_mutex_lock(&chan->pool->mu);
    st_task_entry_t *te = slot_get_locked(chan->pool, task_id);
    if (te) {
        te->waiting_chan = chan;
    }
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
