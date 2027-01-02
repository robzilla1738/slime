
typedef struct st_worker_arg_t {
    slime_task_pool_t *pool;
    size_t idx;
} st_worker_arg_t;

static _Thread_local slime_task_pool_t *st_mcr_pool = NULL;
static _Thread_local uint32_t st_mcr_core = 0;
static _Thread_local slime_task_scope_t *st_cur_scope = NULL;

static void mcr_emit(slime_task_pool_t *pool, uint64_t *rseq, uint32_t *lc, uint64_t *ls,
    uint32_t tid, uint32_t rid, uint8_t kind, uint8_t otag, uint64_t odata, uint64_t mid, uint64_t val) {
    if (__builtin_expect(!pool || !pool->mcr_fn, 1)) return;
    bool is_worker = (!pool->deterministic && st_mcr_pool == pool);
    uint32_t core = pool->deterministic ? 0u : (is_worker ? st_mcr_core : (uint32_t)pool->num_workers);
    slime_mcr_event_t ev = { core, tid, rid, ++(*rseq), odata, mid, val, *ls, *lc, kind, otag, *ls != 0u };
    uint64_t cseq = 0;
    if (!is_worker) st_mutex_lock(&pool->mcr_ext_mu);
    pool->mcr_fn(&ev, &cseq, pool->mcr_ctx);
    if (!is_worker) st_mutex_unlock(&pool->mcr_ext_mu);
    if (cseq != 0u) { *lc = core; *ls = cseq; }
}

static void emit_event(slime_task_pool_t *pool, slime_runtime_event_t ev) {
    if (pool && pool->hook) {
        pool->hook(&ev, pool->hook_ctx);
    }
}

/* Only the transition to ST_READY publishes a node, once per transition.
 * Once a spawn is visible, no queue operation may depend on allocation.
 * The queue mutex protects links. Release it before taking the pool mutex. */
static void queue_push(st_queue_t *q, st_task_entry_t *e) {
    SLIME_REC_TLS_FLUSH();
    st_mutex_lock(&q->mu);
    e->ready_prev = q->tail;
    e->ready_next = NULL;
    if (q->tail) {
        q->tail->ready_next = e;
    } else {
        q->head = e;
    }
    q->tail = e;
    atomic_store_explicit(&q->nonempty, 1, memory_order_release);
    st_mutex_unlock(&q->mu);
}

static void queue_unlink_locked(st_queue_t *q, st_task_entry_t *e) {
    if (e->ready_prev) {
        e->ready_prev->ready_next = e->ready_next;
    } else {
        q->head = e->ready_next;
    }
    if (e->ready_next) {
        e->ready_next->ready_prev = e->ready_prev;
    } else {
        q->tail = e->ready_prev;
    }
    e->ready_prev = e->ready_next = NULL;
    atomic_store_explicit(&q->nonempty, q->head != NULL ? 1 : 0, memory_order_relaxed);
}

static bool queue_pop(st_queue_t *q, bool steal, slime_task_id_t *out) {
    st_mutex_lock(&q->mu);
    st_task_entry_t *e = steal ? q->tail : q->head;
    if (e) {
        *out = e->id;
        queue_unlink_locked(q, e);
    }
    st_mutex_unlock(&q->mu);
    return e != NULL;
}

static bool queue_pop_front(st_queue_t *q, slime_task_id_t *out) {
    return queue_pop(q, false, out);
}

static bool queue_pop_back(st_queue_t *q, slime_task_id_t *out) {
    return queue_pop(q, true, out);
}

static bool queue_remove(st_queue_t *q, slime_task_id_t target) {
    st_mutex_lock(&q->mu);
    st_task_entry_t *e = q->head;
    while (e && e->id != target) {
        e = e->ready_next;
    }
    if (e) {
        queue_unlink_locked(q, e);
    }
    st_mutex_unlock(&q->mu);
    return e != NULL;
}

/* IDs never repeat. Mix the high bits so periodic long-lived tasks don't
 * all land in the same bucket when short-lived siblings retire. */
static size_t slot_index(slime_task_id_t id, size_t cap) {
    uint64_t hash = id * UINT64_C(0x9e3779b97f4a7c15);
    return (size_t)(hash ^ (hash >> 32)) & (cap - 1);
}

static st_task_entry_t *slot_get_locked(slime_task_pool_t *pool, slime_task_id_t id) {
    size_t index = slot_index(id, pool->slots_cap);
    for (st_task_entry_t *e = pool->slots[index]; e; e = e->slot_next) {
        if (e->id == id) return e;
    }
    return NULL;
}

static void slot_rehash_locked(slime_task_pool_t *pool, st_task_entry_t **slots, size_t cap) {
    for (size_t i = 0; i < pool->slots_cap; ++i) {
        st_task_entry_t *e = pool->slots[i];
        while (e) {
            st_task_entry_t *next = e->slot_next;
            size_t index = slot_index(e->id, cap);
            e->slot_next = slots[index];
            slots[index] = e;
            e = next;
        }
    }
    if (pool->slots != pool->inline_slots) free(pool->slots);
    pool->slots = slots;
    pool->slots_cap = cap;
}

static bool task_admit_locked(slime_task_pool_t *pool, st_task_entry_t *e) {
    if (pool->next_task_id == UINT64_MAX) return false;
    if (pool->slots_len == pool->slots_cap) {
        if (pool->slots_cap > SIZE_MAX / sizeof(*pool->slots) / 2) return false;
        size_t cap = 2 * pool->slots_cap;
        st_task_entry_t **slots = calloc(cap, sizeof(*slots));
        if (!slots) return false;
        slot_rehash_locked(pool, slots, cap);
    }
    e->id = ++pool->next_task_id;
    e->frame.id = e->id;
    size_t index = slot_index(e->id, pool->slots_cap);
    e->slot_next = pool->slots[index];
    pool->slots[index] = e;
    pool->slots_len++;

    slime_task_scope_t *scope = e->scope;
    e->scope_prev = scope->last_task;
    if (scope->last_task) scope->last_task->scope_next = e;
    else scope->first_task = e;
    scope->last_task = e;
    return true;
}

static void task_retire_locked(slime_task_pool_t *pool, st_task_entry_t *e) {
    if (e->scope_prev) e->scope_prev->scope_next = e->scope_next;
    else e->scope->first_task = e->scope_next;
    if (e->scope_next) e->scope_next->scope_prev = e->scope_prev;
    else e->scope->last_task = e->scope_prev;

    st_task_entry_t **link = &pool->slots[slot_index(e->id, pool->slots_cap)];
    while (*link != e) link = &(*link)->slot_next;
    *link = e->slot_next;
    pool->slots_len--;
    /* Collapse after a burst without allocating on a completion path. */
    if (pool->slots != pool->inline_slots && pool->slots_len <= ST_INLINE_SLOTS / 2) {
        memset(pool->inline_slots, 0, sizeof(pool->inline_slots));
        slot_rehash_locked(pool, pool->inline_slots, ST_INLINE_SLOTS);
    }
}

static void task_free(st_task_entry_t *e) {
#if ST_HAS_FIBERS
    st_fiber_free(e->fiber);
#endif
    free(e->frame.bytes);
    free(e->frame.on_cancel);
    free(e);
}

/* Wait-for graph helpers (caller holds pool->mu). O(1) via e->wait_idx. */
#if defined(__GNUC__) || defined(__clang__)
#define ST_NOINLINE __attribute__((noinline))
#else
#define ST_NOINLINE
#endif

static ST_NOINLINE void wg_set_wait_locked(slime_task_pool_t *pool, slime_task_id_t tid, slime_sync_id_t rid, const char *label) {
    st_task_entry_t *e = slot_get_locked(pool, tid);
    if (e && e->wait_idx != UINT32_MAX && (size_t)e->wait_idx < pool->waits_len
        && pool->waits[e->wait_idx].task_id == tid) {
        pool->waits[e->wait_idx].resource_id = rid;
        pool->waits[e->wait_idx].label = label;
        return;
    }
    if (pool->waits_len >= (size_t)UINT32_MAX) {
        return;
    }
    if (pool->waits_len == pool->waits_cap) {
        size_t nc = pool->waits_cap == 0 ? 16 : pool->waits_cap * 2;
        st_wait_edge_t *nw = (st_wait_edge_t *)realloc(pool->waits, nc * sizeof(st_wait_edge_t));
        if (!nw) {
            return;
        }
        pool->waits = nw;
        pool->waits_cap = nc;
    }
    uint32_t idx = (uint32_t)pool->waits_len++;
    pool->waits[idx].task_id = tid;
    pool->waits[idx].resource_id = rid;
    pool->waits[idx].label = label;
    if (e) e->wait_idx = idx;
}

static ST_NOINLINE void wg_clear_wait_locked(slime_task_pool_t *pool, slime_task_id_t tid) {
    st_task_entry_t *e = slot_get_locked(pool, tid);
    size_t idx = SIZE_MAX;
    if (e && e->wait_idx != UINT32_MAX && (size_t)e->wait_idx < pool->waits_len
        && pool->waits[e->wait_idx].task_id == tid) {
        idx = (size_t)e->wait_idx;
    } else if (!e) {
        for (size_t i = 0; i < pool->waits_len; i++) {
            if (pool->waits[i].task_id == tid) { idx = i; break; }
        }
    }
    if (idx == SIZE_MAX) {
        if (e) e->wait_idx = UINT32_MAX;
        return;
    }
    size_t last = --pool->waits_len;
    if (idx != last) {
        st_wait_edge_t moved = pool->waits[last];
        pool->waits[idx] = moved;
        st_task_entry_t *me = slot_get_locked(pool, moved.task_id);
        if (me) me->wait_idx = (uint32_t)idx;
    }
    if (e) e->wait_idx = UINT32_MAX;
}

static void wg_add_holder_locked(slime_task_pool_t *pool, slime_sync_id_t rid, slime_task_id_t hid) {
    for (size_t i = 0; i < pool->holders_len; i++) {
        if (pool->holders[i].resource_id == rid && pool->holders[i].holder_id == hid) {
            return;
        }
    }
    if (pool->holders_len == pool->holders_cap) {
        size_t nc = pool->holders_cap == 0 ? 16 : pool->holders_cap * 2;
        st_holder_t *nh = (st_holder_t *)realloc(pool->holders, nc * sizeof(st_holder_t));
        if (!nh) {
            return;
        }
        pool->holders = nh;
        pool->holders_cap = nc;
    }
    pool->holders[pool->holders_len].resource_id = rid;
    pool->holders[pool->holders_len].holder_id = hid;
    pool->holders_len++;
}

static void wg_remove_holder_locked(slime_task_pool_t *pool, slime_sync_id_t rid, slime_task_id_t hid) {
    for (size_t i = 0; i < pool->holders_len; ) {
        if (pool->holders[i].resource_id == rid && pool->holders[i].holder_id == hid) {
            pool->holders[i] = pool->holders[--pool->holders_len];
        } else {
            i++;
        }
    }
}

static void wg_remove_task_locked(slime_task_pool_t *pool, slime_task_id_t tid) {
    wg_clear_wait_locked(pool, tid);
    for (size_t i = 0; i < pool->holders_len; ) {
        if (pool->holders[i].holder_id == tid) {
            pool->holders[i] = pool->holders[--pool->holders_len];
        } else {
            i++;
        }
    }
}

bool slime_frame_register_on_cancel(
    slime_task_frame_t *frame,
    uint32_t resource_slot,
    const char *label,
    slime_on_cancel_fn fn,
    void *ctx) {
    if (!frame || !fn) {
        return false;
    }
    if (frame->on_cancel_len == frame->on_cancel_cap) {
        uint32_t nc = frame->on_cancel_cap == 0 ? 4 : frame->on_cancel_cap * 2;
        slime_cancel_entry_t *ne = (slime_cancel_entry_t *)realloc(
            frame->on_cancel, (size_t)nc * sizeof(slime_cancel_entry_t));
        if (!ne) {
            return false;
        }
        frame->on_cancel = ne;
        frame->on_cancel_cap = nc;
    }
    frame->on_cancel[frame->on_cancel_len].resource_slot = resource_slot;
    frame->on_cancel[frame->on_cancel_len].label = label ? label : "";
    frame->on_cancel[frame->on_cancel_len].fn = fn;
    frame->on_cancel[frame->on_cancel_len].ctx = ctx;
    frame->on_cancel_len++;
    return true;
}

bool slime_frame_disarm_on_cancel(slime_task_frame_t *frame, uint32_t resource_slot) {
    if (!frame || frame->on_cancel_len == 0) {
        return false;
    }
    for (uint32_t i = frame->on_cancel_len; i > 0; i--) {
        if (frame->on_cancel[i - 1].resource_slot == resource_slot) {
            for (uint32_t j = i - 1; j + 1 < frame->on_cancel_len; j++) {
                frame->on_cancel[j] = frame->on_cancel[j + 1];
            }
            frame->on_cancel_len--;
            return true;
        }
    }
    return false;
}
void slime_frame_set_step_on_cancel(slime_task_frame_t *frame, bool enabled) {
    if (!frame) return;
    ((st_task_entry_t *)((char *)frame - offsetof(st_task_entry_t, frame)))->step_on_cancel = enabled;
}

bool slime_frame_write_bytes(slime_task_frame_t *frame, uint32_t offset, const void *src, size_t len) {
    if (!frame || !src || offset > frame->byte_len || len > (size_t)(frame->byte_len - offset)) {
        return false;
    }
    memcpy(frame->bytes + offset, src, len);
    return true;
}

bool slime_frame_read_bytes(const slime_task_frame_t *frame, uint32_t offset, void *dst, size_t len) {
    if (!frame || !dst || offset > frame->byte_len || len > (size_t)(frame->byte_len - offset)) {
        return false;
    }
    memcpy(dst, frame->bytes + offset, len);
    return true;
}

static void run_on_cancel_lifo(slime_task_pool_t *pool, slime_task_frame_t *frame) {
    if (!frame->on_cancel || frame->on_cancel_len == 0) {
        return;
    }
    slime_cancel_entry_t *entries = frame->on_cancel;
    uint32_t count = frame->on_cancel_len;
    frame->on_cancel = NULL;
    frame->on_cancel_len = 0;
    frame->on_cancel_cap = 0;
    for (uint32_t i = count; i > 0; i--) {
        slime_cancel_entry_t e = entries[i - 1];
        st_mutex_lock(&pool->mu);
        uint64_t seq = ++pool->cancel_seq;
        mcr_emit(pool, &pool->mcr_task_seq, &pool->mcr_task_lc, &pool->mcr_task_ls,
            (uint32_t)frame->id, 0u, 9u, 6u, 0u, 0u, e.resource_slot);
        st_mutex_unlock(&pool->mu);
        e.fn(frame, e.resource_slot, e.ctx);
        slime_runtime_event_t ev;
        ev.kind = SLIME_EV_CANCEL;
        ev.task_id = frame->id;
        ev.sync_id = 0;
        ev.resource_slot = e.resource_slot;
        ev.seq = seq;
        ev.label = e.label;
        emit_event(pool, ev);
    }
    free(entries);
}

/* A parked task has no queue links in use. Claim it under the pool lock
 * and stage it on a private list until the channel has finished updating
 * its waiters. A simultaneous cancel sees ST_READY and cannot enqueue twice. */
typedef struct st_wakes_t {
    st_task_entry_t *first;
    st_task_entry_t *last;
} st_wakes_t;

static ST_NOINLINE void stage_wake_locked(st_wakes_t *wakes, slime_task_pool_t *pool, slime_task_id_t tid) {
    st_task_entry_t *e = slot_get_locked(pool, tid);
    if (!e) return;
    uint32_t st = atomic_load_explicit(&e->status, memory_order_acquire);
    if (st == ST_RUNNING) {
        e->woken = 1;
    } else if (st == ST_PARKED) {
        atomic_store_explicit(&e->status, ST_READY, memory_order_release);
        e->woken = 0;
        pool->parked_count--;
        atomic_fetch_add_explicit(&pool->ready_count, 1, memory_order_relaxed);
        e->ready_next = NULL;
        if (wakes->last) {
            wakes->last->ready_next = e;
        } else {
            wakes->first = e;
        }
        wakes->last = e;
    }
}

#if defined(__linux__)
static void st_futex_wake_one(uint32_t *word) {
    (void)syscall(SYS_futex, word, FUTEX_WAKE_PRIVATE, 1, NULL, NULL, 0);
}

static void st_futex_wait_ns(uint32_t *word, uint32_t expected, bool has_dl, uint64_t ns) {
    if (!has_dl) {
        (void)syscall(SYS_futex, word, FUTEX_WAIT_PRIVATE, expected, NULL, NULL, 0);
        return;
    }
    struct timespec rel;
    rel.tv_sec = (time_t)(ns / 1000000000ULL);
    rel.tv_nsec = (long)(ns % 1000000000ULL);
    (void)syscall(SYS_futex, word, FUTEX_WAIT_PRIVATE, expected, &rel, NULL, 0);
}

static int pool_claim_one_wake_locked(slime_task_pool_t *pool, size_t pref) {
    if (pool->waiting_workers == 0) {
        return -1;
    }
    if (pref < pool->num_workers && pool->queues[pref].waiting) {
        pool->queues[pref].waiting = false;
        atomic_store_explicit(&pool->queues[pref].park_word, 2u, memory_order_release);
        return (int)pref;
    }
    for (size_t i = 0; i < pool->num_workers; i++) {
        if (pool->queues[i].waiting) {
            pool->queues[i].waiting = false;
            atomic_store_explicit(&pool->queues[i].park_word, 2u, memory_order_release);
            return (int)i;
        }
    }
    return -1;
}

static size_t pool_claim_all_wakes_locked(slime_task_pool_t *pool, size_t *out_ids, size_t cap) {
    size_t n = 0;
    for (size_t i = 0; i < pool->num_workers; i++) {
        if (pool->queues[i].waiting) {
            pool->queues[i].waiting = false;
            atomic_store_explicit(&pool->queues[i].park_word, 2u, memory_order_release);
            if (n < cap) {
                out_ids[n++] = i;
            } else {
                st_futex_wake_one((uint32_t *)&pool->queues[i].park_word);
            }
        }
    }
    return n;
}

static void pool_flush_wakes(slime_task_pool_t *pool, const size_t *ids, size_t n) {
    for (size_t i = 0; i < n; i++) {
        st_futex_wake_one((uint32_t *)&pool->queues[ids[i]].park_word);
    }
}
#endif

static void pool_notify_pref_locked(slime_task_pool_t *pool, size_t n_woken, size_t pref) {
    pool->ready_gen++;
    atomic_fetch_add_explicit(&pool->ready_gen_atomic, 1, memory_order_seq_cst);
    if (pool->waiting_workers == 0) return;
#if defined(__linux__)
    if (!pool->deterministic) {
        if (n_woken == 1) {
            int wi = pool_claim_one_wake_locked(pool, pref);
            if (wi >= 0) st_futex_wake_one((uint32_t *)&pool->queues[wi].park_word);
        } else {
            size_t ids[64], nw = pool_claim_all_wakes_locked(pool, ids, 64);
            pool_flush_wakes(pool, ids, nw);
        }
        return;
    }
#endif
    (void)pref;
    if (n_woken == 1) st_cond_signal(&pool->cv); else st_cond_broadcast(&pool->cv);
}
static void pool_notify_locked(slime_task_pool_t *pool, size_t n_woken) {
    pool_notify_pref_locked(pool, n_woken, pool->num_workers);
}
static size_t publish_wakes_queue_locked(st_wakes_t *wakes, slime_task_pool_t *pool, size_t *out_pref) {
    size_t n_woken = 0, pref = pool->num_workers;
    for (st_task_entry_t *e = wakes->first; e;) {
        st_task_entry_t *next = e->ready_next;
        size_t target = (e->last_worker < pool->num_workers) ? e->last_worker : (pool->next_worker++ % pool->num_workers);
        if (n_woken == 0) pref = target;
        queue_push(&pool->queues[target], e);
        n_woken++;
        e = next;
    }
    *out_pref = pref;
    return n_woken;
}
static void publish_wakes_locked(st_wakes_t *wakes, slime_task_pool_t *pool) {
    if (!wakes->first) return;
    size_t pref = pool->num_workers, n_woken = publish_wakes_queue_locked(wakes, pool, &pref);
    pool_notify_pref_locked(pool, n_woken, pref);
}
static void publish_wakes(st_wakes_t *wakes, slime_task_pool_t *pool) {
    if (!wakes->first) return;
    st_mutex_lock(&pool->mu);
#if defined(__linux__)
    if (!pool->deterministic) {
        size_t pref = pool->num_workers, n_woken = publish_wakes_queue_locked(wakes, pool, &pref), ids[64], nw = 0;
        int single_wi = -1;
        pool->ready_gen++;
        atomic_fetch_add_explicit(&pool->ready_gen_atomic, 1, memory_order_seq_cst);
        if (pool->waiting_workers > 0) {
            if (n_woken == 1) single_wi = pool_claim_one_wake_locked(pool, pref);
            else nw = pool_claim_all_wakes_locked(pool, ids, 64);
        }
        st_mutex_unlock(&pool->mu);
        if (single_wi >= 0) st_futex_wake_one((uint32_t *)&pool->queues[single_wi].park_word);
        else if (nw > 0) pool_flush_wakes(pool, ids, nw);
        return;
    }
#endif
    publish_wakes_locked(wakes, pool);
    st_mutex_unlock(&pool->mu);
}
static void wake_task(slime_task_pool_t *pool, slime_task_id_t tid) {
    st_wakes_t wakes = {0};
    st_mutex_lock(&pool->mu);
    stage_wake_locked(&wakes, pool, tid);
#if defined(__linux__)
    if (!pool->deterministic) {
        int wi = -1;
        if (wakes.first) {
            size_t pref = pool->num_workers;
            (void)publish_wakes_queue_locked(&wakes, pool, &pref);
            pool->ready_gen++;
            atomic_fetch_add_explicit(&pool->ready_gen_atomic, 1, memory_order_seq_cst);
            if (pool->waiting_workers > 0) wi = pool_claim_one_wake_locked(pool, pref);
        }
        st_mutex_unlock(&pool->mu);
        if (wi >= 0) st_futex_wake_one((uint32_t *)&pool->queues[wi].park_word);
        return;
    }
#endif
    publish_wakes_locked(&wakes, pool);
    st_mutex_unlock(&pool->mu);
}

static void lock_remove_waiter(slime_lock_t *lock, slime_task_id_t tid);
static void chan_remove_waiter(slime_chan_t *chan, slime_task_id_t tid);

/* A child can finish between registration and the parent's context switch.
 * stage_wake_locked preserves this early wake on the running parent. */
static bool scope_add_heap_waiter_locked(st_scope_waiter_t **list, slime_task_id_t tid) {
    for (st_scope_waiter_t *w = *list; w; w = w->next) if (w->tid == tid) return true;
    st_scope_waiter_t *w = (st_scope_waiter_t *)calloc(1, sizeof(*w));
    if (!w) return false;
    w->tid = tid; w->next = *list; w->heap = true; *list = w;
    return true;
}
static void scope_wake_list_locked(slime_task_pool_t *pool, st_scope_waiter_t **list) {
    st_wakes_t wakes = {0};
    while (*list) {
        st_scope_waiter_t *waiter = *list;
        bool heap = waiter->heap;
        *list = waiter->next;
        waiter->notified = true;
        stage_wake_locked(&wakes, pool, waiter->tid);
        if (heap) free(waiter);
    }
    publish_wakes_locked(&wakes, pool);
}

static void scope_wake_waiters_locked(slime_task_scope_t *scope) {
    if (scope->joiners && !scope->remaining)
        scope_wake_list_locked(scope->pool, &scope->joiners);
    if (scope->submitters && (scope->cancelled || !scope->max_in_flight ||
                             scope->remaining < scope->max_in_flight))
        scope_wake_list_locked(scope->pool, &scope->submitters);
}

static void task_io_wait_cancel(slime_task_pool_t *pool, st_task_entry_t *e);
static void scope_dl_unlink_locked(slime_task_scope_t *s) {
    if (!s->dl_active) return;
    if (s->dl_prev) s->dl_prev->dl_next = s->dl_next;
    else if (s->pool && s->pool->dl_scopes == s) s->pool->dl_scopes = s->dl_next;
    if (s->dl_next) s->dl_next->dl_prev = s->dl_prev;
    s->dl_prev = s->dl_next = NULL; s->dl_active = false;
}
static void cancel_scope_tasks_locked(slime_task_pool_t *pool, slime_task_scope_t *scope) {
    st_wakes_t wakes = {0};
    scope->cancelled = true;
    scope_wake_waiters_locked(scope);
    st_cond_broadcast(&pool->join_cv);
    for (st_task_entry_t *e = scope->first_task; e; e = e->scope_next) {
        e->frame.cancelled = 1;
        if (atomic_load_explicit(&e->status, memory_order_acquire) == ST_PARKED) stage_wake_locked(&wakes, pool, e->id);
    }
    publish_wakes_locked(&wakes, pool);
}
static void cancel_scope_tasks(slime_task_pool_t *pool, slime_task_scope_t *scope) {
    st_mutex_lock(&pool->mu);
    cancel_scope_tasks_locked(pool, scope);
    st_mutex_unlock(&pool->mu);
}

/* Protected by pool->mu. A timer or external wake can still make progress. */
static const char *internal_wait_locked(const st_task_entry_t *e) {
#if ST_HAS_FIBERS
    if (e->fiber) return e->fiber->internal_wait;
#endif
    if (!e->waiting_chan || e->chan_wait == ST_WAIT_EXTERNAL) return NULL;
    return e->chan_wait == ST_CHAN_RECV ? "Chan.recv_wait" : "Chan.send_wait";
}

/* Only the external submitter of a closed group may conclude that admission
 * is blocked. A nested fiber cannot know whether its parent will spawn more
 * work. The pool mutex protects the transition to PARKED and all wakeups. */
static bool closed_deadlock_locked(slime_task_scope_t *scope) {
    slime_task_pool_t *pool = scope->pool;
    if (!scope->closed_world || scope->cancelled || pool->retiring ||
        !pool->slots_len || pool->parked_count != pool->slots_len) return false;
    for (size_t i = 0; i < pool->slots_cap; ++i) {
        for (st_task_entry_t *e = pool->slots[i]; e; e = e->slot_next) {
            if (!e->scope->closed_world || e->frame.cancelled || e->scope->dl_active ||
                !internal_wait_locked(e)) return false;
        }
    }
    fprintf(stderr, "task deadlock: no runnable child, timer or external wait\n");
    for (size_t i = 0; i < pool->slots_cap; ++i) {
        for (st_task_entry_t *e = pool->slots[i]; e; e = e->slot_next) {
            fprintf(stderr, "task #%llu waits for %s\n",
                    (unsigned long long)e->id, internal_wait_locked(e));
        }
    }
    return true;
}

static void scope_wait_locked(slime_task_scope_t *scope, st_scope_waiter_t **list) {
    slime_task_pool_t *pool = scope->pool;
#if ST_HAS_FIBERS
    st_fiber_t *fib = st_get_cur_fiber();
    if (fib && fib->pool == pool) {
        st_scope_waiter_t waiter = {fib->tid, *list, false, false};
        *list = &waiter;
        while (!waiter.notified) {
            bool cancel_children = fib->frame->cancelled && !scope->cancelled;
            st_mutex_unlock(&pool->mu);
            if (cancel_children) cancel_scope_tasks(pool, scope);
            fib->internal_wait = list == &scope->joiners ? "scope join" : "scope admission";
            st_fiber_yield(fib);
            fib->internal_wait = NULL;
            st_mutex_lock(&pool->mu);
        }
        return;
    }
#else
    (void)list;
#endif
    if (closed_deadlock_locked(scope)) {
        scope->deadlocked = true;
        st_mutex_unlock(&pool->mu);
        cancel_scope_tasks(pool, scope);
        st_mutex_lock(&pool->mu);
        return;
    }
    st_cond_wait(&pool->join_cv, &pool->mu);
}

static bool pop_any(slime_task_pool_t *pool, size_t widx, slime_task_id_t *out) {
    if (atomic_load_explicit(&pool->queues[widx].nonempty, memory_order_acquire)
        && queue_pop_front(&pool->queues[widx], out)) {
        return true;
    }
    for (size_t off = 1; off < pool->num_workers; off++) {
        size_t victim = (widx + off) % pool->num_workers;
        if (atomic_load_explicit(&pool->queues[victim].nonempty, memory_order_acquire)
            && queue_pop_back(&pool->queues[victim], out)) {
            return true;
        }
    }
    return false;
}

/* Waiting for a permit is different from parking on an external event.
 * Transfer the released permit to the oldest runnable child before waking
 * it so a newly submitted child cannot claim it first. */
static bool acquire_running_locked(st_task_entry_t *e) {
    slime_task_scope_t *scope = e->scope;
    if (!scope->max_running) return true;
    if (e->permit_reserved) {
        e->permit_reserved = false;
        return true;
    }
    if (scope->running < scope->max_running) {
        scope->running++;
        return true;
    }
    atomic_store_explicit(&e->status, ST_WAIT_RUN, memory_order_release);
    atomic_fetch_sub_explicit(&scope->pool->ready_count, 1, memory_order_relaxed);
    atomic_fetch_add_explicit(&scope->pool->waiting_permit_count, 1, memory_order_relaxed);
    e->ready_next = NULL;
    if (scope->permit_tail) scope->permit_tail->ready_next = e;
    else scope->permit_head = e;
    scope->permit_tail = e;
    return false;
}

static void release_running_locked(slime_task_scope_t *scope) {
    if (!scope->max_running) return;
    st_task_entry_t *next = scope->permit_head;
    if (!next) {
        scope->running--;
        return;
    }
    scope->permit_head = next->ready_next;
    if (!scope->permit_head) scope->permit_tail = NULL;
    next->ready_next = NULL;
    atomic_store_explicit(&next->status, ST_READY, memory_order_release);
    next->permit_reserved = true;
    atomic_fetch_sub_explicit(&scope->pool->waiting_permit_count, 1, memory_order_relaxed);
    atomic_fetch_add_explicit(&scope->pool->ready_count, 1, memory_order_relaxed);
    st_wakes_t wakes = {next, next};
    publish_wakes_locked(&wakes, scope->pool);
}

static bool run_one_task(slime_task_pool_t *pool, slime_task_id_t tid, size_t widx) {
    st_task_entry_t *e;
    slime_task_scope_t *scope;
    slime_task_step_fn step;
    void *task_ctx;
    uint8_t cancelled;

    st_mutex_lock(&pool->mu);
    e = slot_get_locked(pool, tid);
    if (!e || atomic_load_explicit(&e->status, memory_order_acquire) != ST_READY) {
        st_mutex_unlock(&pool->mu);
        return false;
    }
    if (!acquire_running_locked(e)) {
        st_mutex_unlock(&pool->mu);
        return true;
    }
    atomic_store_explicit(&e->status, ST_RUNNING, memory_order_release);
    e->woken = 0;
    e->chan_wait = ST_WAIT_EXTERNAL;
    e->last_worker = widx;
    atomic_fetch_sub_explicit(&pool->ready_count, 1, memory_order_relaxed);
    atomic_fetch_add_explicit(&pool->running_count, 1, memory_order_relaxed);
    scope = e->scope;
    step = e->step;
    task_ctx = e->task_ctx;
    cancelled = e->frame.cancelled;
    st_mutex_unlock(&pool->mu);

    slime_task_poll_t poll;
#if ST_HAS_FIBERS
    if (e->use_fiber) {
        if (cancelled && !e->fiber_started) {
            poll = SLIME_POLL_CANCELLED;
        } else if (!step) {
            poll = SLIME_POLL_COMPLETED;
        } else {
            st_fiber_t *f = e->fiber;
            if (!f) {
                f = st_fiber_acquire(pool, widx);
                if (!f) {
                    e->frame.trap_msg = "task stack exhausted";
                    poll = SLIME_POLL_TRAPPED;
                } else {
                    f->tid = tid;
                    f->pool = pool;
                    f->frame = &e->frame;
                    f->step = step;
                    f->task_ctx = task_ctx;
                    st_mutex_lock(&pool->mu);
                    e->fiber = f;
                    e->fiber_started = true;
                    e->discard = NULL;
                    st_mutex_unlock(&pool->mu);
                }
            }
            if (f) {
#if !defined(_WIN32)
                st_ensure_guard_altstack();
#endif
                st_fiber_t *prev = st_cur_fiber;
                slime_task_scope_t *prev_sc = st_cur_scope;
                void *worker_frames = NULL;
                st_cur_fiber = f; st_cur_scope = scope;
                slime_rt_swap_frame_tls(&worker_frames, &f->rt_frames);
#if defined(_WIN32)
                bool converted = !IsThreadAFiber();
                if (converted && !ConvertThreadToFiberEx(NULL, FIBER_FLAG_FLOAT_SWITCH)) {
                    slime_rt_swap_frame_tls(&f->rt_frames, &worker_frames);
                    st_cur_fiber = prev; st_cur_scope = prev_sc;
                    poll = SLIME_POLL_TRAPPED;
                } else {
                    f->worker_fiber = GetCurrentFiber();
                    SwitchToFiber(f->handle);
                    slime_rt_swap_frame_tls(&f->rt_frames, &worker_frames);
                    st_cur_fiber = prev; st_cur_scope = prev_sc;
                    if (converted) ConvertFiberToThread();
                    if (f->done) {
                        poll = f->result;
                        st_mutex_lock(&pool->mu);
                        e->fiber = NULL;
                        st_mutex_unlock(&pool->mu);
                        st_fiber_release(pool, widx, f);
                    } else {
                        poll = SLIME_POLL_PENDING;
                    }
                }
#else
#if defined(ST_SANITIZER_TSAN)
                if (!st_worker_tsan_fiber) st_worker_tsan_fiber = __tsan_get_current_fiber();
                __tsan_switch_to_fiber(f->tsan_fiber, 0);
                st_fiber_swap(&f->worker_ctx, &f->ctx);
#elif defined(ST_SANITIZER_ASAN)
                __sanitizer_start_switch_fiber(&f->worker_ctx.san_fake_stack,
                                               f->ctx.san_stack_bottom,
                                               f->ctx.san_stack_size);
                st_fiber_swap(&f->worker_ctx, &f->ctx);
                __sanitizer_finish_switch_fiber(f->worker_ctx.san_fake_stack, NULL, NULL);
#else
                st_fiber_swap(&f->worker_ctx, &f->ctx);
#endif
                slime_rt_swap_frame_tls(&f->rt_frames, &worker_frames);
                st_cur_fiber = prev; st_cur_scope = prev_sc;
                if (f->done) {
                    poll = f->result;
                    st_mutex_lock(&pool->mu);
                    e->fiber = NULL;
                    st_mutex_unlock(&pool->mu);
                    st_fiber_release(pool, widx, f);
                } else {
                    poll = SLIME_POLL_PENDING;
                }
#endif
            }
        }
    } else
#endif
    if (cancelled && (!e->step_on_cancel || e->waiting_scope)) {
        st_mutex_lock(&pool->mu);
        slime_task_scope_t *ws = e->waiting_scope;
        bool is_sub = e->waiting_submit;
        if (is_sub) { e->waiting_scope = NULL; e->waiting_submit = false; }
        bool need_cancel = ws && !ws->cancelled;
        st_mutex_unlock(&pool->mu);
        if (ws) {
            if (need_cancel) cancel_scope_tasks(pool, ws);
            if (is_sub) {
                poll = SLIME_POLL_CANCELLED;
            } else {
                st_mutex_lock(&pool->mu);
                if (ws->remaining > 0) {
                    (void)scope_add_heap_waiter_locked(&ws->joiners, tid);
                    poll = SLIME_POLL_PENDING;
                } else {
                    e->waiting_scope = NULL;
                    poll = SLIME_POLL_CANCELLED;
                }
                st_mutex_unlock(&pool->mu);
            }
        } else {
            poll = SLIME_POLL_CANCELLED;
        }
    } else if (step) {
        e->discard = NULL;
        slime_task_scope_t *psc = st_cur_scope; st_cur_scope = scope; poll = step(&e->frame, task_ctx); st_cur_scope = psc;
    } else {
        poll = SLIME_POLL_COMPLETED;
    }

    if (poll == SLIME_POLL_YIELDED) {
        atomic_fetch_sub_explicit(&pool->running_count, 1, memory_order_relaxed);
        atomic_fetch_add_explicit(&pool->ready_count, 1, memory_order_relaxed);
        if (scope->max_running) {
            st_mutex_lock(&pool->mu);
            release_running_locked(scope);
            atomic_store_explicit(&e->status, ST_READY, memory_order_release);
            st_mutex_unlock(&pool->mu);
        } else {
            atomic_store_explicit(&e->status, ST_READY, memory_order_release);
        }
        queue_push(&pool->queues[widx], e);
        atomic_fetch_add_explicit(&pool->ready_gen_atomic, 1, memory_order_seq_cst);
        if (__builtin_expect(atomic_load_explicit(&pool->waiting_workers_atomic, memory_order_seq_cst) > 0, 0)) {
            st_mutex_lock(&pool->mu);
            pool_notify_locked(pool, 1);
            st_mutex_unlock(&pool->mu);
        }
    } else if (poll == SLIME_POLL_PENDING) {
        bool requeue = false;
        st_mutex_lock(&pool->mu);
        release_running_locked(scope);
        atomic_fetch_sub_explicit(&pool->running_count, 1, memory_order_relaxed);
        /* Deliver a cancellation racing this poll once. A resumed parent
         * can still need to park until cancelled children finish unwinding. */
        if ((!cancelled && e->frame.cancelled) || e->woken) {
            e->woken = 0;
            atomic_store_explicit(&e->status, ST_READY, memory_order_release);
            atomic_fetch_add_explicit(&pool->ready_count, 1, memory_order_relaxed);
            requeue = true;
        } else {
            atomic_store_explicit(&e->status, ST_PARKED, memory_order_release);
            pool->parked_count++;
            if (scope->closed_world && pool->parked_count == pool->slots_len)
                st_cond_broadcast(&pool->join_cv);
        }
        st_mutex_unlock(&pool->mu);
        if (requeue) {
            queue_push(&pool->queues[widx], e);
            atomic_fetch_add_explicit(&pool->ready_gen_atomic, 1, memory_order_seq_cst);
            if (__builtin_expect(atomic_load_explicit(&pool->waiting_workers_atomic, memory_order_seq_cst) > 0, 0)) {
                st_mutex_lock(&pool->mu);
                pool_notify_locked(pool, 1);
                st_mutex_unlock(&pool->mu);
            }
        }
    } else {
        atomic_fetch_sub_explicit(&pool->running_count, 1, memory_order_relaxed);
        if (e->discard) {
            e->discard(task_ctx);
            e->discard = NULL;
        }
        bool trapped = (poll == SLIME_POLL_TRAPPED);
        if (poll == SLIME_POLL_CANCELLED) {
            e->frame.cancelled = 1;
        }
        if (trapped || poll == SLIME_POLL_CANCELLED) {
            slime_task_scope_t *psc = st_cur_scope; st_cur_scope = scope; run_on_cancel_lifo(pool, &e->frame); st_cur_scope = psc;
        }
        if (trapped) {
            slime_runtime_event_t ev;
            ev.kind = SLIME_EV_TASK_TRAP;
            ev.task_id = tid;
            ev.sync_id = 0;
            ev.resource_slot = 0;
            ev.seq = 0;
            ev.label = e->frame.trap_msg ? e->frame.trap_msg : "trap";
            emit_event(pool, ev);
        }
        slime_lock_t *wl = NULL;
        slime_chan_t *wc = NULL;
        st_mutex_lock(&pool->mu);
        wl = e->waiting_lock;
        wc = e->waiting_chan;
        if (trapped) {
            mcr_emit(pool, &pool->mcr_task_seq, &pool->mcr_task_lc, &pool->mcr_task_ls,
                (uint32_t)tid, 0u, 22u, 10u, 0u, 0u, 0u);
        }
        wg_remove_task_locked(pool, tid);
        release_running_locked(scope);
        pool->retiring++;
        task_retire_locked(pool, e);
        st_mutex_unlock(&pool->mu);
        /* Remove from sync wait queues before decrementing scope->remaining so join_all
         * callers may safely destroy locks/channels immediately upon return. */
        if (wl) lock_remove_waiter(wl, tid);
        if (wc) chan_remove_waiter(wc, tid);
        if (trapped) {
            uint8_t *old_trap_bytes = NULL;
            st_mutex_lock(&pool->mu);
            if (!scope->has_trap || tid < scope->trap_task) {
                old_trap_bytes = scope->trap_bytes;
                scope->has_trap = true;
                scope->trap_task = tid;
                scope->trap_msg = e->frame.trap_msg ? e->frame.trap_msg : "trap";
                /* The reported message may point into the task's frame. */
                scope->trap_bytes = e->frame.bytes;
                e->frame.bytes = NULL;
                scope->cancelled = true;
            }
            st_mutex_unlock(&pool->mu);
            free(old_trap_bytes);
            /* Cancel siblings before decrementing scope->remaining so join_all
             * cannot return and destroy scope during the cancellation walk. */
            cancel_scope_tasks(pool, scope);
        }
        bool was_cancelled = e->frame.cancelled != 0;
        task_io_wait_cancel(pool, e);
        task_free(e);
        st_mutex_lock(&pool->mu);
        pool->retiring--;
        if (scope->remaining > 0) scope->remaining--;
        if (was_cancelled) scope->cancelled_count++; else if (!trapped) scope->completed++;
        scope_wake_waiters_locked(scope);
        st_cond_broadcast(&pool->join_cv);
        st_mutex_unlock(&pool->mu);
    }
    return true;
}

static st_thread_ret_t ST_THREAD_CALL worker_main(void *arg) {
    st_worker_arg_t *wa = (st_worker_arg_t *)arg;
    slime_task_pool_t *pool = wa->pool;
    size_t idx = wa->idx;
    free(wa);
    st_mcr_pool = pool;
    st_mcr_core = (uint32_t)idx;
    for (;;) {
        if (__builtin_expect(atomic_load_explicit(&pool->shutdown_flag, memory_order_acquire) != 0, 0)) {
            break;
        }
        uint64_t seen_gen = atomic_load_explicit(&pool->ready_gen_atomic, memory_order_seq_cst);
        uint64_t wake_at = atomic_load_explicit(&pool->earliest_timer_atomic, memory_order_relaxed);
        if (__builtin_expect(wake_at != UINT64_MAX, 0)) {
            uint64_t now = slime_monotonic_now_ns();
            if (now >= wake_at) {
                slime_task_pool_fire_expired_timers(pool, now);
            }
        }
        slime_task_id_t tid = 0;
        if (pop_any(pool, idx, &tid)) {
            atomic_fetch_add_explicit(&pool->active_cpu_atomic, 1, memory_order_seq_cst);
            bool need_blk = __builtin_expect(atomic_load_explicit(&pool->blk_engaged, memory_order_seq_cst) != 0, 0);
            if (need_blk) {
                st_mutex_lock(&pool->blk_mu);
                pool->cpu_waiters++;
                while (!pool->blk_stop && pool->max_admission > 0u) {
                    size_t ac = atomic_load_explicit(&pool->active_cpu_atomic, memory_order_seq_cst);
                    if (ac <= 1u || ac + pool->active_blocking <= pool->max_admission) break;
                    atomic_fetch_sub_explicit(&pool->active_cpu_atomic, 1, memory_order_seq_cst);
                    st_cond_wait(&pool->blk_cv, &pool->blk_mu);
                    atomic_fetch_add_explicit(&pool->active_cpu_atomic, 1, memory_order_seq_cst);
                }
                pool->cpu_waiters--;
                st_mutex_unlock(&pool->blk_mu);
            }
            (void)run_one_task(pool, tid, idx);
            atomic_fetch_sub_explicit(&pool->active_cpu_atomic, 1, memory_order_seq_cst);
            if (__builtin_expect(need_blk || atomic_load_explicit(&pool->blk_engaged, memory_order_seq_cst) != 0, 0)) {
                st_mutex_lock(&pool->blk_mu);
                if (pool->blk_head || pool->cpu_waiters > 0u) st_cond_broadcast(&pool->blk_cv);
                st_mutex_unlock(&pool->blk_mu);
            }
            continue;
        }
        st_mutex_lock(&pool->mu);
        pool->waiting_workers++;
        atomic_fetch_add_explicit(&pool->waiting_workers_atomic, 1, memory_order_seq_cst);
        if (!pool->shutdown && atomic_load_explicit(&pool->ready_gen_atomic, memory_order_seq_cst) == seen_gen) {
            uint64_t dl = pool->earliest_timer_ns;
#if defined(__linux__)
            st_queue_t *q = &pool->queues[idx];
            q->waiting = true;
            atomic_store_explicit(&q->park_word, 1u, memory_order_release);
            st_mutex_unlock(&pool->mu);
            if (dl == UINT64_MAX) {
                st_futex_wait_ns((uint32_t *)&q->park_word, 1u, false, 0);
            } else {
                uint64_t now = slime_monotonic_now_ns();
                if (now < dl) {
                    st_futex_wait_ns((uint32_t *)&q->park_word, 1u, true, dl - now);
                }
            }
            st_mutex_lock(&pool->mu);
            q->waiting = false;
            atomic_store_explicit(&q->park_word, 0u, memory_order_relaxed);
#else
            if (dl == UINT64_MAX) {
                st_cond_wait(&pool->cv, &pool->mu);
            } else {
                uint64_t now = slime_monotonic_now_ns();
                if (now < dl) {
                    st_cond_wait_ns(&pool->cv, &pool->mu, dl - now);
                }
            }
#endif
        }
        pool->waiting_workers--;
        atomic_fetch_sub_explicit(&pool->waiting_workers_atomic, 1, memory_order_seq_cst);
        st_mutex_unlock(&pool->mu);
    }
    st_mcr_pool = NULL;
    return (st_thread_ret_t)0;
}
