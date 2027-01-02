
#if ST_HAS_FIBERS && (defined(__APPLE__) || defined(__linux__) || defined(_WIN32))
#ifdef _WIN32
static SRWLOCK g_io_pools_mu = SRWLOCK_INIT;
static void st_io_pools_lock(void) { AcquireSRWLockExclusive(&g_io_pools_mu); }
static void st_io_pools_unlock(void) { ReleaseSRWLockExclusive(&g_io_pools_mu); }
#else
static st_mutex_t g_io_pools_mu = PTHREAD_MUTEX_INITIALIZER;
static void st_io_pools_lock(void) { st_mutex_lock(&g_io_pools_mu); }
static void st_io_pools_unlock(void) { st_mutex_unlock(&g_io_pools_mu); }
#endif
static slime_task_pool_t *g_io_pools_head = NULL;

static int st_parse_env_io_driver(void) {
    const char *raw = getenv("SLIME_IO_DRIVER");
    if (!raw || !raw[0] || strcmp(raw, "auto") == 0) return SLIME_IO_DRIVER_AUTO;
    if (strcmp(raw, "io_uring") == 0) return SLIME_IO_DRIVER_IO_URING;
    if (strcmp(raw, "epoll") == 0) return SLIME_IO_DRIVER_EPOLL;
    if (strcmp(raw, "kqueue") == 0) return SLIME_IO_DRIVER_KQUEUE;
    if (strcmp(raw, "poll") == 0 || strcmp(raw, "wsapoll") == 0) return SLIME_IO_DRIVER_POLL;
    if (strcmp(raw, "iocp") == 0) return SLIME_IO_DRIVER_IOCP;
    return SLIME_IO_DRIVER_AUTO;
}

static void st_io_pool_register(slime_task_pool_t *pool) {
    st_io_pools_lock();
    pool->pool_next = g_io_pools_head;
    if (g_io_pools_head) g_io_pools_head->pool_prev = pool;
    g_io_pools_head = pool;
    st_io_pools_unlock();
}

static void st_io_pool_unregister(slime_task_pool_t *pool) {
    st_io_pools_lock();
    if (pool->pool_prev) pool->pool_prev->pool_next = pool->pool_next;
    else if (g_io_pools_head == pool) g_io_pools_head = pool->pool_next;
    if (pool->pool_next) pool->pool_next->pool_prev = pool->pool_prev;
    pool->pool_prev = NULL;
    pool->pool_next = NULL;
    st_io_pools_unlock();
}

#ifdef _WIN32
static void st_win_io_stop(slime_task_pool_t *pool);
static void st_win_io_destroy(slime_task_pool_t *pool);
#else
static void st_io_uring_destroy(slime_task_pool_t *pool);
#endif
#endif

static void st_blocking_pool_shutdown(slime_task_pool_t *pool);

slime_task_pool_t *slime_task_pool_create(size_t threads, slime_event_fn hook, void *hook_ctx) {
    slime_task_pool_t *pool = (slime_task_pool_t *)calloc(1, sizeof(slime_task_pool_t));
    if (!pool) {
        return NULL;
    }
    pool->deterministic = (threads == 0);
    pool->slots = pool->inline_slots;
    pool->slots_cap = ST_INLINE_SLOTS;
    pool->num_workers = pool->deterministic ? 1 : threads;
    pool->earliest_timer_ns = UINT64_MAX;
    atomic_init(&pool->shutdown_flag, 0);
    atomic_init(&pool->ready_gen_atomic, 0);
    atomic_init(&pool->earliest_timer_atomic, UINT64_MAX);
    atomic_init(&pool->timer_scan_active, 0);
    atomic_init(&pool->waiting_workers_atomic, 0);
    atomic_init(&pool->ready_count, 0);
    atomic_init(&pool->running_count, 0);
    atomic_init(&pool->waiting_permit_count, 0);
    atomic_init(&pool->reserved_stack_bytes, 0);
    atomic_init(&pool->fiber_cache_count, 0);
    atomic_init(&pool->fiber_cache_cap, 1u);
    atomic_init(&pool->active_cpu_atomic, 0);
    atomic_init(&pool->blk_engaged, 0);
    pool->fiber_stack_bytes = 256u * 1024u;
    pool->fiber_stack_explicit = false;
    pool->hook = hook;
    pool->hook_ctx = hook_ctx;
    st_mutex_init(&pool->mcr_ext_mu);
    st_mutex_init(&pool->mu);
    st_cond_init(&pool->cv);
    st_cond_init(&pool->join_cv);
    st_mutex_init(&pool->blk_mu);
    st_cond_init(&pool->blk_cv);
    pool->blk_helper_cap = pool->num_workers < 2u ? 2u : (pool->num_workers > 8u ? 8u : pool->num_workers);
    pool->max_admission = pool->num_workers + pool->blk_helper_cap;
    pool->blk_queue_cap = pool->blk_helper_cap * 16u;
    if (pool->blk_queue_cap < 64u) pool->blk_queue_cap = 64u;
#if ST_HAS_FIBERS && (defined(__APPLE__) || defined(__linux__))
    st_mutex_init(&pool->io_mu);
    pool->io_driver = st_parse_env_io_driver();
    pool->io_fd = -1;
    pool->io_wake_rd = -1;
    pool->io_wake_wr = -1;
    pool->io_timer_fd = -1;
    pool->io_timer_armed_ns = UINT64_MAX;
    atomic_init(&pool->reactor_wake_count, 0);
    atomic_init(&pool->last_wake_latency_ns, 0);
    atomic_init(&pool->max_wake_latency_ns, 0);
    if (!pool->deterministic) {
        st_io_pool_register(pool);
    }
#elif ST_HAS_FIBERS && defined(_WIN32)
    st_mutex_init(&pool->io_mu);
    pool->io_driver = st_parse_env_io_driver();
    pool->iocp = NULL;
    pool->poll_wake_rd = INVALID_SOCKET;
    pool->poll_wake_wr = INVALID_SOCKET;
    pool->aux_wake_rd = INVALID_SOCKET;
    pool->aux_wake_wr = INVALID_SOCKET;
    pool->next_poll_wait_id = 1;
    atomic_init(&pool->reactor_wake_count, 0);
    atomic_init(&pool->last_wake_latency_ns, 0);
    atomic_init(&pool->max_wake_latency_ns, 0);
    if (!pool->deterministic) {
        st_io_pool_register(pool);
    }
#endif
    pool->queues = (st_queue_t *)calloc(pool->num_workers, sizeof(st_queue_t));
    if (!pool->queues) {
#if ST_HAS_FIBERS && (defined(__APPLE__) || defined(__linux__) || defined(_WIN32))
        if (!pool->deterministic) st_io_pool_unregister(pool);
        st_mutex_destroy(&pool->io_mu);
#endif
        st_cond_destroy(&pool->blk_cv);
        st_mutex_destroy(&pool->blk_mu);
        st_cond_destroy(&pool->join_cv);
        st_cond_destroy(&pool->cv);
        st_mutex_destroy(&pool->mu);
        st_mutex_destroy(&pool->mcr_ext_mu);
        free(pool);
        return NULL;
    }
    for (size_t i = 0; i < pool->num_workers; i++) {
        st_mutex_init(&pool->queues[i].mu);
        atomic_init(&pool->queues[i].spare_fiber, NULL);
    }
    if (!pool->deterministic) {
        pool->workers = (st_thread_t *)calloc(pool->num_workers, sizeof(st_thread_t));
        if (!pool->workers) {
            slime_task_pool_destroy(pool);
            return NULL;
        }
        for (size_t i = 0; i < pool->num_workers; i++) {
            st_worker_arg_t *wa = (st_worker_arg_t *)malloc(sizeof(st_worker_arg_t));
            if (!wa) {
                slime_task_pool_destroy(pool);
                return NULL;
            }
            wa->pool = pool;
            wa->idx = i;
            if (!st_thread_start(&pool->workers[i], worker_main, wa)) {
                free(wa);
                slime_task_pool_destroy(pool);
                return NULL;
            }
            pool->started_workers++;
        }
    }
    return pool;
}

#if ST_HAS_FIBERS && (defined(__APPLE__) || defined(__linux__))
static void io_interrupt(int fd) {
    /* EAGAIN means an unread wake is already pending. */
    uint8_t byte = 1;
    while (write(fd, &byte, 1) < 0 && errno == EINTR) {}
}
#endif

void slime_task_pool_destroy(slime_task_pool_t *pool) {
    if (!pool) {
        return;
    }
    /* Callbacks borrow the pool. Skipping just the self-join and freeing
     * the pool would leave run_one_task using released queues and frames. */
    for (size_t i = 0; i < pool->started_workers; i++) {
        if (st_thread_is_current(pool->workers[i])) {
            return;
        }
    }
    st_mutex_lock(&pool->mu);
    pool->shutdown = true;
    atomic_store_explicit(&pool->shutdown_flag, 1, memory_order_release);
#if defined(__linux__)
    size_t shut_ids[64];
    size_t shut_n = pool->deterministic ? 0 : pool_claim_all_wakes_locked(pool, shut_ids, 64);
#endif
    st_cond_broadcast(&pool->cv);
    st_cond_broadcast(&pool->join_cv);
    st_mutex_unlock(&pool->mu);
#if defined(__linux__)
    if (shut_n > 0) pool_flush_wakes(pool, shut_ids, shut_n);
#endif
#if ST_HAS_FIBERS && (defined(__APPLE__) || defined(__linux__))
    if (!pool->deterministic) st_io_pool_unregister(pool);
    st_mutex_lock(&pool->io_mu);
    pool->io_stop = true;
    st_mutex_unlock(&pool->io_mu);
    if (pool->io_started) {
        io_interrupt(pool->io_wake_wr);
        st_thread_join(pool->io_thread);
    }
#elif ST_HAS_FIBERS && defined(_WIN32)
    if (!pool->deterministic) st_io_pool_unregister(pool);
    st_win_io_stop(pool);
#endif
    st_blocking_pool_shutdown(pool);
    if (pool->workers) {
        for (size_t i = 0; i < pool->started_workers; i++) {
            st_thread_join(pool->workers[i]);
        }
        free(pool->workers);
    }
#if ST_HAS_FIBERS && (defined(__APPLE__) || defined(__linux__))
    st_io_uring_destroy(pool);
    if (pool->io_fd >= 0) close(pool->io_fd);
    if (pool->io_wake_rd >= 0) close(pool->io_wake_rd);
    if (pool->io_wake_wr >= 0) close(pool->io_wake_wr);
    if (pool->io_timer_fd >= 0) close(pool->io_timer_fd);
    free(pool->io_slots);
    free(pool->io_timers);
    st_mutex_destroy(&pool->io_mu);
#elif ST_HAS_FIBERS && defined(_WIN32)
    st_win_io_destroy(pool);
    st_mutex_destroy(&pool->io_mu);
#endif
    st_cond_destroy(&pool->blk_cv);
    st_mutex_destroy(&pool->blk_mu);
    for (size_t i = 0; i < pool->slots_cap; i++) {
        st_task_entry_t *e = pool->slots[i];
        while (e) {
            st_task_entry_t *next = e->slot_next;
            task_free(e);
            e = next;
        }
    }
    if (pool->slots != pool->inline_slots) free(pool->slots);
    free(pool->waits);
    free(pool->holders);
    if (pool->queues) {
        for (size_t i = 0; i < pool->num_workers; i++) {
#if ST_HAS_FIBERS
            st_fiber_t *sp = atomic_exchange_explicit(&pool->queues[i].spare_fiber, NULL, memory_order_acquire);
            if (sp) {
                atomic_fetch_sub_explicit(&pool->fiber_cache_count, 1, memory_order_relaxed);
                st_fiber_free(sp);
            }
            for (size_t j = 0; j < pool->queues[i].extra_fibers_len; j++) {
                atomic_fetch_sub_explicit(&pool->fiber_cache_count, 1, memory_order_relaxed);
                st_fiber_free(pool->queues[i].extra_fibers[j]);
            }
            free(pool->queues[i].extra_fibers);
#endif
            st_mutex_destroy(&pool->queues[i].mu);
        }
        free(pool->queues);
    }
    st_cond_destroy(&pool->join_cv);
    st_cond_destroy(&pool->cv);
    st_mutex_destroy(&pool->mu);
    st_mutex_destroy(&pool->mcr_ext_mu);
    free(pool);
}

bool slime_task_pool_set_mcr(slime_task_pool_t *pool, slime_mcr_fn fn, void *ctx) {
    if (!pool) return false;
    st_mutex_lock(&pool->mu);
    bool ok = (pool->next_task_id == 0u && pool->next_sync_id == 0u);
    if (ok) { pool->mcr_fn = fn; pool->mcr_ctx = ctx; }
    st_mutex_unlock(&pool->mu);
    return ok;
}

size_t slime_task_pool_parked_count(slime_task_pool_t *pool) {
    if (!pool) {
        return 0;
    }
    st_mutex_lock(&pool->mu);
    size_t c = pool->parked_count;
    st_mutex_unlock(&pool->mu);
    return c;
}

size_t slime_task_pool_approx_bytes(slime_task_pool_t *pool) {
    if (!pool) {
        return 0;
    }
    st_mutex_lock(&pool->mu);
    size_t bytes = pool->slots_cap * sizeof(st_task_entry_t *);
    for (size_t i = 0; i < pool->slots_cap; i++) {
        for (st_task_entry_t *e = pool->slots[i]; e; e = e->slot_next) {
            bytes += sizeof(st_task_entry_t) + e->frame.byte_len;
            /* Running callbacks can grow their cleanup list without pool->mu. */
            if (atomic_load_explicit(&e->status, memory_order_acquire) != ST_RUNNING) {
                bytes += (size_t)e->frame.on_cancel_cap * sizeof(slime_cancel_entry_t);
            }
        }
    }
    st_mutex_unlock(&pool->mu);
    return bytes;
}

bool slime_task_pool_step_specific(slime_task_pool_t *pool, slime_task_id_t task_id) {
    if (!pool || !queue_remove(&pool->queues[0], task_id)) {
        return false;
    }
    return run_one_task(pool, task_id, 0);
}

static bool wg_dfs(
    slime_task_pool_t *pool,
    st_task_entry_t *task,
    slime_deadlock_edge_t *stack,
    size_t depth,
    slime_deadlock_report_t *out) {
    slime_task_id_t tid = task->id;
    task->wg_color = 1;
    const st_wait_edge_t *w = NULL;
    for (size_t i = 0; i < pool->waits_len; i++) {
        if (pool->waits[i].task_id == tid) {
            w = &pool->waits[i];
            break;
        }
    }
    if (w) {
        for (size_t i = 0; i < pool->holders_len; i++) {
            if (pool->holders[i].resource_id != w->resource_id) {
                continue;
            }
            slime_task_id_t hid = pool->holders[i].holder_id;
            st_task_entry_t *holder = slot_get_locked(pool, hid);
            if (!holder) continue;
            stack[depth].task_id = tid;
            stack[depth].resource_id = w->resource_id;
            stack[depth].resource_label = w->label;
            stack[depth].holder_id = hid;
            stack[depth].task_site = task->frame.call_site;
            stack[depth].holder_site = holder->frame.call_site;
            if (holder->wg_color == 1) {
                size_t start = 0;
                for (size_t k = 0; k <= depth; k++) {
                    if (stack[k].task_id == hid) {
                        start = k;
                        break;
                    }
                }
                size_t clen = depth - start + 1;
                out->edges = (slime_deadlock_edge_t *)malloc(clen * sizeof(slime_deadlock_edge_t));
                if (!out->edges) {
                    return false;
                }
                memcpy(out->edges, stack + start, clen * sizeof(slime_deadlock_edge_t));
                out->len = clen;
                return true;
            }
            if (holder->wg_color == 0 && wg_dfs(pool, holder, stack, depth + 1, out)) {
                return true;
            }
        }
    }
    task->wg_color = 2;
    return false;
}

bool slime_task_pool_detect_deadlock(slime_task_pool_t *pool, slime_deadlock_report_t *out) {
    if (!pool || !out) {
        return false;
    }
    out->edges = NULL;
    out->len = 0;
    st_mutex_lock(&pool->mu);
    bool found = false;
    if (pool->slots_len && pool->waits_len && pool->holders_len) {
        slime_deadlock_edge_t *stack = calloc(pool->waits_len, sizeof(*stack));
        if (stack) {
            for (size_t i = 0; i < pool->slots_cap; ++i) {
                for (st_task_entry_t *e = pool->slots[i]; e; e = e->slot_next) e->wg_color = 0;
            }
            for (size_t i = 0; i < pool->waits_len; i++) {
                st_task_entry_t *e = slot_get_locked(pool, pool->waits[i].task_id);
                if (e && e->wg_color == 0 && wg_dfs(pool, e, stack, 0, out)) {
                    found = true;
                    break;
                }
            }
            free(stack);
        }
    }
    st_mutex_unlock(&pool->mu);
    return found;
}

void slime_deadlock_report_free(slime_deadlock_report_t *report) {
    if (!report) {
        return;
    }
    free(report->edges);
    report->edges = NULL;
    report->len = 0;
}

slime_task_scope_t *slime_task_scope_create(slime_task_pool_t *pool) {
    if (!pool) {
        return NULL;
    }
    slime_task_scope_t *s = (slime_task_scope_t *)calloc(1, sizeof(slime_task_scope_t));
    if (!s) {
        return NULL;
    }
    s->pool = pool;
    return s;
}

slime_task_scope_t *slime_task_scope_create_closed(slime_task_pool_t *pool) {
    if (!pool && st_cur_scope) pool = st_cur_scope->pool;
    slime_task_scope_t *s = slime_task_scope_create(pool);
    if (s) s->closed_world = true;
    return s;
}

bool slime_task_scope_set_running_limit(slime_task_scope_t *scope, size_t limit) {
    if (!scope) return false;
    st_mutex_lock(&scope->pool->mu);
    bool ok = scope->remaining == 0;
    if (ok) scope->max_running = limit;
    st_mutex_unlock(&scope->pool->mu);
    return ok;
}

bool slime_task_pool_set_stack_size(slime_task_pool_t *pool, size_t stack_bytes) {
    if (!pool || stack_bytes == 0u) return false;
#if ST_HAS_FIBERS
    size_t aligned;
#if defined(_WIN32)
    if (stack_bytes > SIZE_MAX - 8191u) return false;
    aligned = (stack_bytes + 4095u) & ~(size_t)4095u;
    if (aligned < 65536u) aligned = 65536u;
#else
    aligned = st_align_stack_size(stack_bytes);
    if (aligned == 0u) return false;
#endif
    st_mutex_lock(&pool->mu);
    bool ok = (pool->slots_len == 0u);
    if (ok) {
        pool->fiber_stack_bytes = aligned;
        pool->fiber_stack_explicit = true;
    }
    st_mutex_unlock(&pool->mu);
    return ok;
#else
    (void)stack_bytes;
    return false;
#endif
}

bool slime_task_pool_configure_fiber_cache(slime_task_pool_t *pool, size_t max_per_worker) {
    if (!pool) return false;
#if ST_HAS_FIBERS
    atomic_store_explicit(&pool->fiber_cache_cap, max_per_worker, memory_order_release);
    for (size_t i = 0; i < pool->num_workers; i++) {
        st_queue_t *q = &pool->queues[i];
        st_mutex_lock(&q->mu);
        if (max_per_worker == 0u) {
            st_fiber_t *sp = atomic_exchange_explicit(&q->spare_fiber, NULL, memory_order_acquire);
            if (sp) {
                atomic_fetch_sub_explicit(&pool->fiber_cache_count, 1, memory_order_relaxed);
                st_fiber_free(sp);
            }
        }
        size_t keep_extra = max_per_worker > 1u ? (max_per_worker - 1u) : 0u;
        while (q->extra_fibers_len > keep_extra) {
            st_fiber_t *ev = q->extra_fibers[--q->extra_fibers_len];
            atomic_fetch_sub_explicit(&pool->fiber_cache_count, 1, memory_order_relaxed);
            st_fiber_free(ev);
        }
        st_mutex_unlock(&q->mu);
    }
    return true;
#else
    (void)max_per_worker;
    return false;
#endif
}

void slime_task_scope_set_limit(slime_task_scope_t *scope, size_t max_in_flight) {
    if (!scope || !scope->pool) return;
    st_mutex_lock(&scope->pool->mu);
    scope->max_in_flight = max_in_flight;
    scope_wake_waiters_locked(scope);
    st_cond_broadcast(&scope->pool->join_cv);
    st_mutex_unlock(&scope->pool->mu);
}

static bool io_wake_for_deadline(slime_task_pool_t *pool, bool earlier);
static void scope_free_heap_waiters(st_scope_waiter_t *w) {
    while (w) { st_scope_waiter_t *n = w->next; if (w->heap) free(w); w = n; }
}
void slime_task_scope_destroy(slime_task_scope_t *scope) {
    if (!scope) return;
    if (scope->pool) {
        st_mutex_lock(&scope->pool->mu);
        scope_dl_unlink_locked(scope);
        st_scope_waiter_t *jw = scope->joiners, *sw = scope->submitters;
        scope->joiners = scope->submitters = NULL;
        st_mutex_unlock(&scope->pool->mu);
        scope_free_heap_waiters(jw);
        scope_free_heap_waiters(sw);
    }
    free(scope->trap_bytes);
    free(scope);
}
static st_task_entry_t *task_entry_new(
    uint32_t frame_bytes, const char *call_site, slime_task_step_fn step,
    void *task_ctx, bool use_fiber, void (*discard)(void *)) {
    st_task_entry_t *e = (st_task_entry_t *)calloc(1, sizeof(st_task_entry_t));
    if (!e) return NULL;
    if (frame_bytes > 0 && !(e->frame.bytes = (uint8_t *)calloc(frame_bytes, 1))) { free(e); return NULL; }
    e->frame.byte_len = frame_bytes;
    e->frame.call_site = call_site ? call_site : "";
    atomic_init(&e->frame.cancelled, 0);
    atomic_init(&e->status, ST_READY);
    e->wait_idx = UINT32_MAX; e->use_fiber = use_fiber;
    e->step = step; e->task_ctx = task_ctx; e->discard = discard;
    return e;
}
static void task_publish_admitted(slime_task_pool_t *pool, st_task_entry_t *e, size_t qidx) {
    slime_runtime_event_t ev = { .kind = SLIME_EV_TASK_SPAWN, .task_id = e->id, .label = e->frame.call_site };
    emit_event(pool, ev);
    e->last_worker = qidx;
    queue_push(&pool->queues[qidx], e);
    atomic_fetch_add_explicit(&pool->ready_gen_atomic, 1, memory_order_seq_cst);
    if (__builtin_expect(atomic_load_explicit(&pool->waiting_workers_atomic, memory_order_seq_cst) > 0, 0)) {
        st_mutex_lock(&pool->mu);
        pool->ready_gen++;
        atomic_fetch_add_explicit(&pool->ready_gen_atomic, 1, memory_order_seq_cst);
#if defined(__linux__)
        if (!pool->deterministic) {
            int wi = pool_claim_one_wake_locked(pool, qidx);
            st_mutex_unlock(&pool->mu);
            if (wi >= 0) st_futex_wake_one((uint32_t *)&pool->queues[wi].park_word);
            return;
        }
#endif
        if (pool->waiting_workers) st_cond_signal(&pool->cv);
        st_mutex_unlock(&pool->mu);
    }
}
static slime_task_id_t task_admit_scope_locked(slime_task_pool_t *pool, slime_task_scope_t *scope, st_task_entry_t *e, size_t *out_qidx) {
    e->scope = scope;
    if (scope->cancelled || !task_admit_locked(pool, e)) return 0;
    slime_task_id_t id = e->id;
    mcr_emit(pool, &pool->mcr_task_seq, &pool->mcr_task_lc, &pool->mcr_task_ls, (uint32_t)id, 0u, 18u, 1u, 0u, 0u, 0u);
    scope->remaining++;
    atomic_fetch_add_explicit(&pool->ready_count, 1, memory_order_relaxed);
    *out_qidx = pool->next_worker++ % pool->num_workers;
    return id;
}
static slime_task_id_t task_scope_spawn_internal(
    slime_task_scope_t *scope, uint32_t frame_bytes, const char *call_site,
    slime_task_step_fn step, void *task_ctx, bool use_fiber, void (*discard)(void *)) {
    if (!scope || !scope->pool) return 0;
    slime_task_pool_t *pool = scope->pool;
    st_task_entry_t *e = task_entry_new(frame_bytes, call_site, step, task_ctx, use_fiber, discard);
    if (!e) return 0;
    size_t qidx = 0;
    st_mutex_lock(&pool->mu);
    while (scope->max_in_flight > 0 && scope->remaining >= scope->max_in_flight && !scope->cancelled) {
        if (pool->deterministic) {
            st_mutex_unlock(&pool->mu);
            slime_task_id_t pumped = 0;
            if (!queue_pop_front(&pool->queues[0], &pumped)) { task_free(e); return 0; }
            (void)run_one_task(pool, pumped, 0);
            st_mutex_lock(&pool->mu);
        } else {
            scope_wait_locked(scope, &scope->submitters);
        }
    }
    slime_task_id_t id = task_admit_scope_locked(pool, scope, e, &qidx);
    st_mutex_unlock(&pool->mu);
    if (!id) { task_free(e); return 0; }
    task_publish_admitted(pool, e, qidx);
    return id;
}
int slime_task_scope_poll_spawn(
    slime_task_scope_t *scope, slime_task_id_t waiter_tid, uint32_t frame_bytes,
    const char *call_site, slime_task_step_fn step, void *task_ctx,
    void (*discard)(void *), bool use_fiber, slime_task_id_t *out_tid) {
    if (out_tid) *out_tid = 0;
    if (!scope || !scope->pool) return 0;
    slime_task_pool_t *pool = scope->pool;
    st_mutex_lock(&pool->mu);
    st_task_entry_t *we = waiter_tid ? slot_get_locked(pool, waiter_tid) : NULL;
    if (we && we->frame.cancelled) {
        if (we->waiting_scope == scope && we->waiting_submit) { we->waiting_scope = NULL; we->waiting_submit = false; }
        if (!scope->cancelled) cancel_scope_tasks_locked(pool, scope);
        st_mutex_unlock(&pool->mu);
        return 0;
    }
    if (scope->cancelled) {
        if (we && we->waiting_scope == scope && we->waiting_submit) { we->waiting_scope = NULL; we->waiting_submit = false; }
        st_mutex_unlock(&pool->mu);
        return 0;
    }
    if (scope->max_in_flight > 0 && scope->remaining >= scope->max_in_flight) {
        if (!scope_add_heap_waiter_locked(&scope->submitters, waiter_tid)) { st_mutex_unlock(&pool->mu); return -4; }
        if (we) { we->waiting_scope = scope; we->waiting_submit = true; }
        st_mutex_unlock(&pool->mu);
        return SLIME_SCOPE_PENDING;
    }
    if (we && we->waiting_scope == scope && we->waiting_submit) { we->waiting_scope = NULL; we->waiting_submit = false; }
    st_mutex_unlock(&pool->mu);
    st_task_entry_t *e = task_entry_new(frame_bytes, call_site, step, task_ctx, use_fiber, discard);
    if (!e) return -4;
    size_t qidx = 0;
    st_mutex_lock(&pool->mu);
    we = waiter_tid ? slot_get_locked(pool, waiter_tid) : NULL;
    if (we && we->frame.cancelled) { if (!scope->cancelled) cancel_scope_tasks_locked(pool, scope); st_mutex_unlock(&pool->mu); task_free(e); return 0; }
    if (scope->max_in_flight > 0 && scope->remaining >= scope->max_in_flight && !scope->cancelled) {
        bool ok = scope_add_heap_waiter_locked(&scope->submitters, waiter_tid);
        if (ok && we) { we->waiting_scope = scope; we->waiting_submit = true; }
        st_mutex_unlock(&pool->mu); task_free(e);
        return ok ? SLIME_SCOPE_PENDING : -4;
    }
    slime_task_id_t id = task_admit_scope_locked(pool, scope, e, &qidx);
    st_mutex_unlock(&pool->mu);
    if (!id) { task_free(e); return 0; }
    task_publish_admitted(pool, e, qidx);
    if (out_tid) *out_tid = id;
    return 1;
}

slime_task_id_t slime_task_scope_spawn(slime_task_scope_t *scope, uint32_t frame_bytes, const char *call_site, slime_task_step_fn step, void *task_ctx) {
    return task_scope_spawn_internal(scope, frame_bytes, call_site, step, task_ctx, false, NULL);
}
slime_task_id_t slime_task_scope_spawn_guarded(slime_task_scope_t *scope, uint32_t frame_bytes, const char *call_site, slime_task_step_fn step, void *task_ctx, void (*discard)(void *)) {
    return task_scope_spawn_internal(scope, frame_bytes, call_site, step, task_ctx, false, discard);
}
slime_task_id_t slime_task_scope_spawn_fiber_guarded(slime_task_scope_t *scope, uint32_t frame_bytes, const char *call_site, slime_task_step_fn step, void *task_ctx, void (*discard)(void *)) {
    return task_scope_spawn_internal(scope, frame_bytes, call_site, step, task_ctx, true, discard);
}
slime_task_id_t slime_task_scope_spawn_fiber(slime_task_scope_t *scope, uint32_t frame_bytes, const char *call_site, slime_task_step_fn step, void *task_ctx) {
    return task_scope_spawn_internal(scope, frame_bytes, call_site, step, task_ctx, true, NULL);
}
void slime_task_scope_cancel_all(slime_task_scope_t *scope) {
    if (scope && scope->pool) cancel_scope_tasks(scope->pool, scope);
}

void slime_task_scope_set_dl(slime_task_scope_t *s, uint64_t dl, bool to) {
    if (s && s->pool) { st_mutex_lock(&s->pool->mu); if (dl) s->deadline_ns = dl; if (to) s->timed_out = true; st_mutex_unlock(&s->pool->mu); }
}
bool slime_task_scope_arm_deadline(slime_task_scope_t *s, uint64_t dl) {
    if (!s || !s->pool || !dl) return false;
    slime_task_pool_t *pool = s->pool;
    st_mutex_lock(&pool->mu);
    if (s->deadline_ns || s->timed_out) { st_mutex_unlock(&pool->mu); return false; }
    s->deadline_ns = dl;
    if (dl <= slime_monotonic_now_ns()) {
        s->timed_out = true;
        cancel_scope_tasks_locked(pool, s);
        st_mutex_unlock(&pool->mu);
        return true;
    }
    s->dl_prev = NULL; s->dl_next = pool->dl_scopes;
    if (s->dl_next) s->dl_next->dl_prev = s;
    pool->dl_scopes = s; s->dl_active = true;
    bool earlier = dl < pool->earliest_timer_ns;
    if (earlier) {
        pool->earliest_timer_ns = dl;
        atomic_store_explicit(&pool->earliest_timer_atomic, dl, memory_order_seq_cst);
        pool->timer_epoch++;
    }
    st_mutex_unlock(&pool->mu);
    if (!pool->deterministic && !io_wake_for_deadline(pool, earlier)) {
        st_mutex_lock(&pool->mu);
        scope_dl_unlink_locked(s); s->deadline_ns = 0;
        st_mutex_unlock(&pool->mu);
        return false;
    }
    return true;
}
uint64_t slime_task_scope_stat(slime_task_scope_t *scope, uint64_t field) {
    if (!scope) scope = st_cur_scope;
    if (!scope || !scope->pool) return 0;
    st_mutex_lock(&scope->pool->mu);
    uint64_t v = field == 0 ? scope->remaining : field == 2 ? scope->completed : field == 3 ? scope->cancelled_count : field == 4 ? scope->cancelled : field == 5 ? scope->timed_out : field == 6 ? scope->max_in_flight : field == 7 ? scope->deadline_ns : 0;
    if (field == 1) for (st_task_entry_t *e = scope->first_task; e; e = e->scope_next) if (atomic_load_explicit(&e->status, memory_order_acquire) == ST_PARKED) v++;
    st_mutex_unlock(&scope->pool->mu);
    return v;
}

static slime_scope_status_t scope_status_locked(
    slime_task_scope_t *scope, slime_task_id_t *out_trap_task, const char **out_trap_msg) {
    if (scope->has_trap) {
        if (out_trap_task) *out_trap_task = scope->trap_task;
        if (out_trap_msg) *out_trap_msg = scope->trap_msg;
        return SLIME_SCOPE_TRAPPED;
    }
    return scope->deadlocked ? SLIME_SCOPE_DEADLOCK : SLIME_SCOPE_OK;
}
int slime_task_scope_poll_join(
    slime_task_scope_t *scope, slime_task_id_t waiter_tid,
    slime_task_id_t *out_trap_task, const char **out_trap_msg) {
    if (!scope || !scope->pool) return SLIME_SCOPE_ERR;
    slime_task_pool_t *pool = scope->pool;
    st_mutex_lock(&pool->mu);
    st_task_entry_t *we = waiter_tid ? slot_get_locked(pool, waiter_tid) : NULL;
    if (scope->remaining && we && we->frame.cancelled && !scope->cancelled) {
        st_mutex_unlock(&pool->mu);
        cancel_scope_tasks(pool, scope);
        st_mutex_lock(&pool->mu);
        we = waiter_tid ? slot_get_locked(pool, waiter_tid) : NULL;
    }
    if (!scope->remaining) {
        if (we && we->waiting_scope == scope) we->waiting_scope = NULL;
        slime_scope_status_t st = scope_status_locked(scope, out_trap_task, out_trap_msg);
        st_mutex_unlock(&pool->mu);
        return (int)st;
    }
    if (!scope_add_heap_waiter_locked(&scope->joiners, waiter_tid)) {
        st_mutex_unlock(&pool->mu);
        return -4;
    }
    if (we) we->waiting_scope = scope;
    st_mutex_unlock(&pool->mu);
    return SLIME_SCOPE_PENDING;
}
slime_scope_status_t slime_task_scope_join_all(
    slime_task_scope_t *scope,
    slime_task_id_t *out_trap_task,
    const char **out_trap_msg,
    slime_deadlock_report_t *out_deadlock) {
    if (!scope || !scope->pool) return SLIME_SCOPE_ERR;
    slime_task_pool_t *pool = scope->pool;
    if (pool->deterministic) {
        for (;;) {
            st_mutex_lock(&pool->mu);
            size_t rem = scope->remaining;
            st_mutex_unlock(&pool->mu);
            if (!rem) break;
            slime_task_id_t tid = 0;
            if (queue_pop_front(&pool->queues[0], &tid)) {
                (void)run_one_task(pool, tid, 0);
            } else if (out_deadlock && slime_task_pool_detect_deadlock(pool, out_deadlock)) {
                return SLIME_SCOPE_DEADLOCK;
            } else {
                return SLIME_SCOPE_ERR;
            }
        }
    } else {
        for (;;) {
            st_mutex_lock(&pool->mu);
            if (!scope->remaining) { st_mutex_unlock(&pool->mu); break; }
            scope_wait_locked(scope, &scope->joiners);
            st_mutex_unlock(&pool->mu);
        }
    }
    st_mutex_lock(&pool->mu);
    slime_scope_status_t st = scope_status_locked(scope, out_trap_task, out_trap_msg);
    st_mutex_unlock(&pool->mu);
    return st;
}
