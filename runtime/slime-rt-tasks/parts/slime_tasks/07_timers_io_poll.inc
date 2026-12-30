
/* Explicit worker setting for compiled native programs and service trials.
 * Positive decimal values choose a real threaded pool (including 1); zero or
 * malformed values keep CPU detection. Deterministic embedding stays the
 * explicit slime_task_pool_create(0, ...) API, never an environment accident. */
static size_t st_explicit_worker_count(size_t detected) {
    const char *raw = getenv("SLIME_TASK_WORKERS");
    if (!raw || !raw[0]) return detected;
    size_t value = 0;
    for (const char *p = raw; *p; p++) {
        if (*p < '0' || *p > '9') return detected;
        value = value * 10u + (size_t)(*p - '0');
        if (value > 4096u) return detected;
    }
    return value > 0u ? value : detected;
}

slime_task_pool_t *slime_task_pool_create_default(void) {
    return slime_task_pool_create(st_explicit_worker_count(st_detect_hw_threads()), NULL, NULL);
}

typedef struct st_range_t {
    size_t start;
    size_t end;
} st_range_t;

typedef struct st_pf_ctx_t {
    st_range_t *ranges;
    size_t n_ranges;
    size_t accum_size;
    uint8_t *results;
    st_atomic_idx_t next_idx;
    slime_reduce_leaf_fn map_leaf;
    void *user_ctx;
} st_pf_ctx_t;

static bool build_ranges(size_t lo, size_t hi, size_t leaf, st_range_t **out, size_t *len, size_t *cap) {
    size_t n = hi - lo;
    if (n <= leaf) {
        if (*len == *cap) {
            size_t nc = *cap == 0 ? 16 : *cap * 2;
            st_range_t *nr = (st_range_t *)realloc(*out, nc * sizeof(st_range_t));
            if (!nr) {
                return false;
            }
            *out = nr;
            *cap = nc;
        }
        (*out)[*len].start = lo;
        (*out)[*len].end = hi;
        (*len)++;
        return true;
    }
    size_t mid = lo + n / 2;
    return build_ranges(lo, mid, leaf, out, len, cap)
        && build_ranges(mid, hi, leaf, out, len, cap);
}

static st_thread_ret_t ST_THREAD_CALL pf_worker(void *arg) {
    st_pf_ctx_t *ctx = (st_pf_ctx_t *)arg;
    for (;;) {
        size_t idx = st_atomic_idx_next(&ctx->next_idx);
        if (idx >= ctx->n_ranges) {
            break;
        }
        ctx->map_leaf(
            ctx->ranges[idx].start,
            ctx->ranges[idx].end,
            ctx->results + idx * ctx->accum_size,
            ctx->user_ctx);
    }
    return (st_thread_ret_t)0;
}

static bool reduce_tree(
    const uint8_t *results,
    size_t lo,
    size_t hi,
    size_t accum_size,
    void *out,
    slime_reduce_merge_fn merge,
    void *user_ctx) {
    if (hi - lo == 1) {
        memcpy(out, results + lo * accum_size, accum_size);
        return true;
    }
    size_t mid = lo + (hi - lo) / 2;
    uint64_t lstack[8], rstack[8];
    uint8_t *left = accum_size <= sizeof(lstack) ? (uint8_t *)lstack : (uint8_t *)malloc(accum_size);
    uint8_t *right = accum_size <= sizeof(rstack) ? (uint8_t *)rstack : (uint8_t *)malloc(accum_size);
    if (!left || !right) {
        if (accum_size > sizeof(lstack)) free(left);
        if (accum_size > sizeof(rstack)) free(right);
        return false;
    }
    bool ok = reduce_tree(results, lo, mid, accum_size, left, merge, user_ctx)
        && reduce_tree(results, mid, hi, accum_size, right, merge, user_ctx);
    if (ok) {
        merge(left, right, out, user_ctx);
    }
    if (accum_size > sizeof(lstack)) free(left);
    if (accum_size > sizeof(rstack)) free(right);
    return ok;
}

bool slime_par_for_reduce(
    size_t threads,
    size_t len,
    size_t leaf_size,
    size_t accum_size,
    void *out_result,
    const void *identity,
    slime_reduce_leaf_fn map_leaf,
    slime_reduce_merge_fn merge,
    void *user_ctx) {
    if (!out_result || !identity || !map_leaf || !merge || accum_size == 0) {
        return false;
    }
    if (len == 0) {
        memcpy(out_result, identity, accum_size);
        return true;
    }
    size_t leaf = st_resolve_leaf_size(len, leaf_size);
    st_range_t *ranges = NULL;
    size_t n_ranges = 0, rcap = 0;
    if (!build_ranges(0, len, leaf, &ranges, &n_ranges, &rcap)) {
        free(ranges);
        return false;
    }
    uint8_t *results = (uint8_t *)calloc(n_ranges, accum_size);
    if (!results) {
        free(ranges);
        return false;
    }
    size_t workers = threads == 0 ? st_detect_hw_threads() : threads;
    if (workers == 0) {
        workers = 1;
    }
    if (workers > n_ranges) {
        workers = n_ranges;
    }
    if (workers == 1) {
        for (size_t i = 0; i < n_ranges; i++) {
            map_leaf(ranges[i].start, ranges[i].end, results + i * accum_size, user_ctx);
        }
    } else {
        st_pf_ctx_t ctx;
        ctx.ranges = ranges;
        ctx.n_ranges = n_ranges;
        ctx.accum_size = accum_size;
        ctx.results = results;
        st_atomic_idx_init(&ctx.next_idx);
        ctx.map_leaf = map_leaf;
        ctx.user_ctx = user_ctx;
        size_t spawn = workers - 1;
        st_thread_t *ts = (st_thread_t *)calloc(spawn, sizeof(st_thread_t));
        if (!ts) {
            free(results);
            free(ranges);
            return false;
        }
        size_t started = 0;
        for (size_t i = 0; i < spawn; i++) {
            if (st_thread_start(&ts[started], pf_worker, &ctx)) {
                started++;
            }
        }
        (void)pf_worker(&ctx);
        for (size_t i = 0; i < started; i++) {
            st_thread_join(ts[i]);
        }
        free(ts);
    }
    bool ok = reduce_tree(results, 0, n_ranges, accum_size, out_result, merge, user_ctx);
    free(results);
    free(ranges);
    return ok;
}

#if ST_HAS_FIBERS && (defined(__APPLE__) || defined(__linux__))
/* Wait records live on suspended stacks. io_mu protects their entire lifetime
 * in the fd table and deadline heap. The kernel only sees (generation, fd),
 * never a pointer that might outlive a cancelled wait. A wait may cover one
 * descriptor or a whole set (multi-descriptor Net.wait). */
typedef struct st_io_arm_t {
    int fd;
    short events;
    short revents;
    struct st_io_arm_t *prev;
    struct st_io_arm_t *next;
    struct st_io_wait_t *owner;
} st_io_arm_t;

typedef struct st_io_wait_t {
    st_io_arm_t *arm_base;
    size_t arm_count;
    uint64_t deadline_ns;
    size_t timer; /* SIZE_MAX while not in the deadline heap */
    slime_task_id_t tid;
    int result;
    short revents;
    struct st_io_wait_t *ready_next;
} st_io_wait_t;

typedef struct st_io_slot_t {
    st_io_arm_t *head;
    uint32_t generation;
    size_t readers;
    size_t writers;
} st_io_slot_t;

static short io_interest(const st_io_slot_t *s) {
    return (s->readers ? POLLIN : 0) | (s->writers ? POLLOUT : 0);
}

static void io_timer_place(slime_task_pool_t *pool, size_t i, st_io_wait_t *n) {
    pool->io_timers[i] = n;
    n->timer = i;
}

/* Replacing a removed node with the last element can move in either direction.
 * No tombstones retain stack pointers after a task resumes. */
static void io_timer_fix(slime_task_pool_t *pool, size_t i, st_io_wait_t *n) {
    st_io_wait_t **timers = pool->io_timers;
    while (i && n->deadline_ns < timers[(i - 1) / 2]->deadline_ns) {
        io_timer_place(pool, i, timers[(i - 1) / 2]);
        i = (i - 1) / 2;
    }
    while (2 * i + 1 < pool->io_timers_len) {
        size_t child = 2 * i + 1;
        if (child + 1 < pool->io_timers_len &&
            timers[child + 1]->deadline_ns < timers[child]->deadline_ns) child++;
        if (n->deadline_ns <= timers[child]->deadline_ns) break;
        io_timer_place(pool, i, timers[child]);
        i = child;
    }
    io_timer_place(pool, i, n);
}

static bool io_reserve_fd(slime_task_pool_t *pool, int fd) {
    if ((size_t)fd >= pool->io_slots_cap) {
        if (fcntl(fd, F_GETFD) < 0) return false;
        size_t cap = pool->io_slots_cap ? pool->io_slots_cap : 64;
        while (cap <= (size_t)fd) cap *= 2;
        st_io_slot_t *slots = realloc(pool->io_slots, cap * sizeof(*slots));
        if (!slots) return false;
        memset(slots + pool->io_slots_cap, 0, (cap - pool->io_slots_cap) * sizeof(*slots));
        pool->io_slots = slots;
        pool->io_slots_cap = cap;
    }
    return true;
}

static bool io_reserve_timer(slime_task_pool_t *pool, uint64_t deadline_ns) {
    if (deadline_ns != UINT64_MAX && pool->io_timers_len == pool->io_timers_cap) {
        size_t cap = pool->io_timers_cap ? pool->io_timers_cap * 2 : 64;
        st_io_wait_t **timers = realloc(pool->io_timers, cap * sizeof(*timers));
        if (!timers) return false;
        pool->io_timers = timers;
        pool->io_timers_cap = cap;
    }
    return true;
}

static bool io_set_nonblock_cloexec(int fd) {
    int fl = fcntl(fd, F_GETFL);
    if (fl < 0 || fcntl(fd, F_SETFL, fl | O_NONBLOCK) < 0) return false;
    int fdfl = fcntl(fd, F_GETFD);
    return fdfl >= 0 && fcntl(fd, F_SETFD, fdfl | FD_CLOEXEC) == 0;
}

/* Level-triggered interests are shared by all readers and writers of an fd.
 * Only transitions between zero and one waiter need a kernel operation. */
static int io_update(slime_task_pool_t *pool, int fd, short before, short after) {
    if (before == after) return 0;
    uint64_t key = ((uint64_t)pool->io_slots[fd].generation << 32) | (uint32_t)fd;
    int rc;
#if defined(__APPLE__)
    struct kevent changes[2];
    int count = 0;
    if ((before ^ after) & POLLIN) {
        EV_SET(&changes[count++], (uintptr_t)fd, EVFILT_READ, (after & POLLIN) ? EV_ADD : EV_DELETE,
               0, 0, (void *)(uintptr_t)key);
    }
    if ((before ^ after) & POLLOUT) {
        EV_SET(&changes[count++], (uintptr_t)fd, EVFILT_WRITE, (after & POLLOUT) ? EV_ADD : EV_DELETE,
               0, 0, (void *)(uintptr_t)key);
    }
    do {
        rc = kevent(pool->io_fd, changes, count, NULL, 0, NULL);
    } while (rc < 0 && errno == EINTR);
#else
    struct epoll_event ev = {0};
    if (after & POLLIN) ev.events |= EPOLLIN;
    if (after & POLLOUT) ev.events |= EPOLLOUT;
    ev.data.u64 = key;
    int op = !before ? EPOLL_CTL_ADD : !after ? EPOLL_CTL_DEL : EPOLL_CTL_MOD;
    do {
        rc = epoll_ctl(pool->io_fd, op, fd, &ev);
        if (rc < 0 && errno == EEXIST && op == EPOLL_CTL_ADD) {
            rc = epoll_ctl(pool->io_fd, EPOLL_CTL_MOD, fd, &ev);
        }
    } while (rc < 0 && errno == EINTR);
#endif
    return rc;
}

static void io_arm_attach_locked(slime_task_pool_t *pool, st_io_arm_t *arm) {
    st_io_slot_t *s = &pool->io_slots[arm->fd];
    if (arm->events & POLLIN) s->readers++;
    if (arm->events & POLLOUT) s->writers++;
    arm->next = s->head;
    arm->prev = NULL;
    if (s->head) s->head->prev = arm;
    s->head = arm;
}

static void io_arm_detach_locked(slime_task_pool_t *pool, st_io_arm_t *arm) {
    st_io_slot_t *s = &pool->io_slots[arm->fd];
    short before = io_interest(s);
    if (arm->prev) arm->prev->next = arm->next;
    else if (s->head == arm) s->head = arm->next;
    if (arm->next) arm->next->prev = arm->prev;
    if (arm->events & POLLIN) s->readers--;
    if (arm->events & POLLOUT) s->writers--;
    (void)io_update(pool, arm->fd, before, io_interest(s));
}

static void io_finish_locked(slime_task_pool_t *pool, st_wakes_t *wakes,
                             st_io_wait_t *n, int result, short revents) {
    for (size_t i = 0; i < n->arm_count; i++) {
        st_io_arm_t *arm = &n->arm_base[i];
        if (arm->owner == n) {
            io_arm_detach_locked(pool, arm);
            arm->owner = NULL;
        }
    }
    if (n->timer != SIZE_MAX) {
        size_t last = --pool->io_timers_len;
        if (n->timer != last) io_timer_fix(pool, n->timer, pool->io_timers[last]);
        pool->io_timers[last] = NULL;
        n->timer = SIZE_MAX;
    }
    n->result = result;
    n->revents = revents;
    if (wakes) {
        st_mutex_lock(&pool->mu);
        stage_wake_locked(wakes, pool, n->tid);
        st_mutex_unlock(&pool->mu);
    }
}

/* Collect the entire event batch before unlinking any wait. A descriptor
 * may appear at several positions, or match both read and write filters. */
static void io_ready_locked(slime_task_pool_t *pool, st_io_wait_t **completed, uint64_t key, short ready) {
    st_io_slot_t *s = &pool->io_slots[(uint32_t)key];
    if (s->generation != key >> 32) return;
    for (st_io_arm_t *arm = s->head; arm; arm = arm->next) {
        short matched = ready & (arm->events | POLLERR | POLLHUP);
        if (!matched) continue;
        st_io_wait_t *owner = arm->owner;
        if (!owner->revents) {
            owner->ready_next = *completed;
            *completed = owner;
        }
        arm->revents |= matched;
        owner->revents |= matched;
    }
}

static st_thread_ret_t ST_THREAD_CALL io_poller_main(void *arg) {
    slime_task_pool_t *pool = arg;
    for (;;) {
        st_wakes_t wakes = {0};
        st_mutex_lock(&pool->io_mu);
        if (pool->io_stop) {
            st_mutex_unlock(&pool->io_mu);
            break;
        }
        uint64_t now = slime_monotonic_now_ns();
        while (pool->io_timers_len && pool->io_timers[0]->deadline_ns <= now) {
            io_finish_locked(pool, &wakes, pool->io_timers[0], -2, 0);
        }
        uint64_t deadline = pool->io_timers_len ? pool->io_timers[0]->deadline_ns : UINT64_MAX;
        st_mutex_unlock(&pool->io_mu);
        publish_wakes(&wakes, pool);

        now = slime_monotonic_now_ns();
        uint64_t remaining = deadline > now ? deadline - now : 0;
#if defined(__APPLE__)
        struct kevent evs[128];
        struct timespec timeout = { (time_t)(remaining / 1000000000), (long)(remaining % 1000000000) };
        int nf = kevent(pool->io_fd, NULL, 0, evs, 128, deadline == UINT64_MAX ? NULL : &timeout);
#else
        struct epoll_event evs[128];
        uint64_t ms = remaining / 1000000 + (remaining % 1000000 != 0);
        int timeout = deadline == UINT64_MAX ? -1 : ms > INT32_MAX ? INT32_MAX : (int)ms;
        int nf = epoll_wait(pool->io_fd, evs, 128, timeout);
#endif
        if (nf <= 0) continue;
        st_wakes_t ready = {0};
        st_io_wait_t *completed = NULL;
        st_mutex_lock(&pool->io_mu);
        for (int i = 0; i < nf; i++) {
            short rev = 0;
#if defined(__APPLE__)
            uint64_t key = (uintptr_t)evs[i].udata;
            if (evs[i].flags & EV_ERROR) rev |= POLLERR;
            if (evs[i].filter == EVFILT_READ) rev |= POLLIN;
            if (evs[i].filter == EVFILT_WRITE) rev |= POLLOUT;
            if (evs[i].flags & EV_EOF) rev |= POLLHUP;
#else
            uint64_t key = evs[i].data.u64;
            if (evs[i].events & EPOLLIN) rev |= POLLIN;
            if (evs[i].events & EPOLLOUT) rev |= POLLOUT;
            if (evs[i].events & EPOLLHUP) rev |= POLLHUP;
            if (evs[i].events & EPOLLERR) rev |= POLLERR;
#endif
            if (key) {
                io_ready_locked(pool, &completed, key, rev);
            } else {
                uint8_t buf[128];
                while (read(pool->io_wake_rd, buf, sizeof(buf)) > 0) {}
            }
        }
        while (completed) {
            st_io_wait_t *wait = completed;
            completed = wait->ready_next;
            io_finish_locked(pool, &ready, wait, 0, wait->revents);
        }
        st_mutex_unlock(&pool->io_mu);
        publish_wakes(&ready, pool);
    }
    return (st_thread_ret_t)0;
}

static bool ensure_io_poller_locked(slime_task_pool_t *pool) {
    if (pool->io_stop || pool->deterministic) {
        return false;
    }
    if (pool->io_started) {
        return true;
    }
    int pfd[2];
    if (pipe(pfd) != 0) {
        return false;
    }
    if (!io_set_nonblock_cloexec(pfd[0]) || !io_set_nonblock_cloexec(pfd[1])) {
        close(pfd[0]);
        close(pfd[1]);
        return false;
    }
#if defined(__APPLE__)
    int kq = kqueue();
    if (kq < 0) {
        close(pfd[0]);
        close(pfd[1]);
        return false;
    }
    int fdfl = fcntl(kq, F_GETFD, 0);
    if (fdfl >= 0) (void)fcntl(kq, F_SETFD, fdfl | FD_CLOEXEC);
    struct kevent ev;
    EV_SET(&ev, (uintptr_t)pfd[0], EVFILT_READ, EV_ADD, 0, 0, NULL);
    if (kevent(kq, &ev, 1, NULL, 0, NULL) < 0) {
        close(kq);
        close(pfd[0]);
        close(pfd[1]);
        return false;
    }
    pool->io_fd = kq;
#else
    int ep = epoll_create1(EPOLL_CLOEXEC);
    if (ep < 0) {
        close(pfd[0]);
        close(pfd[1]);
        return false;
    }
    struct epoll_event ev;
    memset(&ev, 0, sizeof(ev));
    ev.events = EPOLLIN;
    ev.data.u64 = 0u;
    if (epoll_ctl(ep, EPOLL_CTL_ADD, pfd[0], &ev) < 0) {
        close(ep);
        close(pfd[0]);
        close(pfd[1]);
        return false;
    }
    pool->io_fd = ep;
#endif
    pool->io_wake_rd = pfd[0];
    pool->io_wake_wr = pfd[1];
    if (!st_thread_start(&pool->io_thread, io_poller_main, pool)) {
        close(pool->io_fd);
        close(pool->io_wake_rd);
        close(pool->io_wake_wr);
        pool->io_fd = -1;
        pool->io_wake_rd = -1;
        pool->io_wake_wr = -1;
        return false;
    }
    pool->io_started = true;
    return true;
}

int slime_task_wait_fd(int fd, short events, uint64_t deadline_ns, short *out_revents) {
    st_fiber_t *fib = st_get_cur_fiber();
    if (!fib || !fib->pool || fib->pool->deterministic) return 1;
    if (deadline_ns == 0) return 1;
    if (fib->frame->cancelled || slime_monotonic_now_ns() >= deadline_ns) return -2;
    if (fd < 0 || !(events & (POLLIN | POLLOUT))) {
        errno = fd < 0 ? EBADF : EINVAL;
        return -1;
    }
    slime_task_pool_t *pool = fib->pool;
    st_io_arm_t arm = {
        .fd = fd, .events = events & (POLLIN | POLLOUT), .revents = 0,
        .prev = NULL, .next = NULL, .owner = NULL
    };
    st_io_wait_t node = {
        .arm_base = &arm, .arm_count = 1, .deadline_ns = deadline_ns,
        .timer = SIZE_MAX, .tid = fib->tid, .result = 1, .revents = 0
    };
    st_mutex_lock(&pool->io_mu);
    if (!io_reserve_fd(pool, fd) || !io_reserve_timer(pool, deadline_ns) || !ensure_io_poller_locked(pool)) {
        st_mutex_unlock(&pool->io_mu);
        return -1;
    }
    st_io_slot_t *slot = &pool->io_slots[fd];
    short before = io_interest(slot);
    if (!before) {
        slot->generation++;
        if (!slot->generation) slot->generation++; /* key zero is the wake pipe */
    }
    if (io_update(pool, fd, before, before | arm.events) < 0) {
        int error = errno;
#if defined(__APPLE__)
        /* kqueue may have installed one filter before rejecting the other. */
        (void)io_update(pool, fd, before | arm.events, before);
#endif
        st_mutex_unlock(&pool->io_mu);
        errno = error;
        return -1;
    }
    arm.owner = &node;
    io_arm_attach_locked(pool, &arm);
    if (deadline_ns != UINT64_MAX) {
        bool earlier = !pool->io_timers_len || deadline_ns < pool->io_timers[0]->deadline_ns;
        io_timer_fix(pool, pool->io_timers_len++, &node);
        if (earlier) io_interrupt(pool->io_wake_wr);
    }
    while (node.result == 1) {
        if (fib->frame->cancelled) {
            io_finish_locked(pool, NULL, &node, -2, 0);
            break;
        }
        st_mutex_unlock(&pool->io_mu);
        SLIME_REC_TLS_FLUSH();
#if defined(ST_SANITIZER_TSAN) || defined(ST_SANITIZER_ASAN)
        st_fiber_yield(fib);
#else
        st_fiber_swap(&fib->ctx, &fib->worker_ctx);
#endif
        st_mutex_lock(&pool->io_mu);
    }
    st_mutex_unlock(&pool->io_mu);
    if (out_revents) *out_revents = node.revents;
    return node.result;
}

int slime_task_wait_fds(const int *fds, const short *events, short *out_revents,
                        size_t count, uint64_t deadline_ns) {
    st_fiber_t *fib = st_get_cur_fiber();
    if (!fib || !fib->pool || fib->pool->deterministic) return 1;
    if (deadline_ns == 0) return 1;
    if (fib->frame->cancelled || slime_monotonic_now_ns() >= deadline_ns) return -2;
    if (count && (!fds || !events || !out_revents)) {
        errno = EINVAL;
        return -1;
    }
    enum { ST_IO_INLINE_ARMS = 128 };
    st_io_arm_t inline_arms[ST_IO_INLINE_ARMS];
    st_io_arm_t *arms = inline_arms;
    if (count > (size_t)ST_IO_INLINE_ARMS) {
        arms = (st_io_arm_t *)calloc(count, sizeof(st_io_arm_t));
        if (!arms) return -1;
    }
    for (size_t i = 0; i < count; i++) {
        out_revents[i] = 0;
        int fd = fds[i];
        if (fd < 0 || !(events[i] & (POLLIN | POLLOUT))) {
            if (arms != inline_arms) free(arms);
            errno = fd < 0 ? EBADF : EINVAL;
            return -1;
        }
        arms[i].fd = fd;
        arms[i].events = (short)(events[i] & (POLLIN | POLLOUT));
        arms[i].revents = 0;
        arms[i].prev = NULL;
        arms[i].next = NULL;
        arms[i].owner = NULL;
    }
    slime_task_pool_t *pool = fib->pool;
    st_io_wait_t node = {
        .arm_base = arms, .arm_count = count, .deadline_ns = deadline_ns,
        .timer = SIZE_MAX, .tid = fib->tid, .result = 1, .revents = 0
    };
    st_mutex_lock(&pool->io_mu);
    bool ready_ok = io_reserve_timer(pool, deadline_ns);
    for (size_t i = 0; ready_ok && i < count; i++) ready_ok = io_reserve_fd(pool, arms[i].fd);
    if (ready_ok && !ensure_io_poller_locked(pool)) ready_ok = false;
    size_t attached = 0;
    if (ready_ok) {
        for (size_t i = 0; i < count; i++) {
            st_io_slot_t *slot = &pool->io_slots[arms[i].fd];
            short before = io_interest(slot);
            if (!before) {
                slot->generation++;
                if (!slot->generation) slot->generation++;
            }
            if (io_update(pool, arms[i].fd, before, before | arms[i].events) < 0) {
#if defined(__APPLE__)
                (void)io_update(pool, arms[i].fd, before | arms[i].events, before);
#endif
                ready_ok = false;
                break;
            }
            arms[i].owner = &node;
            io_arm_attach_locked(pool, &arms[i]);
            attached++;
        }
    }
    if (!ready_ok) {
        for (size_t i = 0; i < attached; i++) io_arm_detach_locked(pool, &arms[i]);
        st_mutex_unlock(&pool->io_mu);
        if (arms != inline_arms) free(arms);
        return -1;
    }
    if (deadline_ns != UINT64_MAX) {
        bool earlier = !pool->io_timers_len || deadline_ns < pool->io_timers[0]->deadline_ns;
        io_timer_fix(pool, pool->io_timers_len++, &node);
        if (earlier) io_interrupt(pool->io_wake_wr);
    }
    while (node.result == 1) {
        if (fib->frame->cancelled) {
            io_finish_locked(pool, NULL, &node, -2, 0);
            break;
        }
        st_mutex_unlock(&pool->io_mu);
        SLIME_REC_TLS_FLUSH();
#if defined(ST_SANITIZER_TSAN) || defined(ST_SANITIZER_ASAN)
        st_fiber_yield(fib);
#else
        st_fiber_swap(&fib->ctx, &fib->worker_ctx);
#endif
        st_mutex_lock(&pool->io_mu);
    }
    st_mutex_unlock(&pool->io_mu);
    for (size_t i = 0; i < count; i++) out_revents[i] = arms[i].revents;
    if (arms != inline_arms) free(arms);
    return node.result;
}
#else
#ifdef _WIN32
static int task_wait_fds_win(const int *fds, const short *events, short *out_revents,
                             size_t count, uint64_t deadline_ns) {
    st_fiber_t *fib = st_get_cur_fiber();
    if (!fib || !fib->pool || fib->pool->deterministic) return 1;
    if (deadline_ns == 0) return 1;
    if (count && (!fds || !events || !out_revents)) return -1;
    enum { ST_WAIT_STACK = 64 };
    WSAPOLLFD stack[ST_WAIT_STACK];
    WSAPOLLFD *pfds = count <= ST_WAIT_STACK ? stack : (WSAPOLLFD *)malloc(count * sizeof(*pfds));
    if (!pfds) return -1;
    for (;;) {
        if (fib->frame->cancelled) { if (pfds != stack) free(pfds); return -2; }
        uint64_t now = slime_monotonic_now_ns();
        if (deadline_ns != UINT64_MAX && now >= deadline_ns) {
            if (pfds != stack) free(pfds);
            return -2;
        }
        for (size_t i = 0; i < count; i++) {
            if (fds[i] < 0) { if (pfds != stack) free(pfds); return -1; }
            pfds[i].fd = (SOCKET)(intptr_t)fds[i];
            pfds[i].events = events[i];
            pfds[i].revents = 0;
        }
        int n = count ? WSAPoll(pfds, (ULONG)count, 0) : 0;
        if (n > 0) {
            for (size_t i = 0; i < count; i++) out_revents[i] = pfds[i].revents;
            if (pfds != stack) free(pfds);
            return 0;
        }
        if (n == SOCKET_ERROR) {
            int e = WSAGetLastError();
            if (e == WSAEINTR) continue;
            if (pfds != stack) free(pfds);
            return -1;
        }
        /* Requeue this fiber behind other runnable tasks so a sibling can
         * send the channel wake or make the socket ready before we poll
         * again. The Windows task pool has no persistent fd poller thread. */
        Sleep(1);
        wake_task(fib->pool, fib->tid);
        st_fiber_yield(fib);
    }
}
typedef struct st_win_fd_wait_t {
    slime_task_pool_t *pool;
    slime_task_id_t tid;
    SOCKET sock;
    WSAEVENT event;
    _Atomic int ready;
    _Atomic int revents;
} st_win_fd_wait_t;

static VOID CALLBACK st_win_fd_wait_cb(PVOID ctx, BOOLEAN timed_out) {
    st_win_fd_wait_t *w = (st_win_fd_wait_t *)ctx;
    if (timed_out) {
        atomic_store_explicit(&w->ready, 2, memory_order_release);
    } else {
        WSANETWORKEVENTS ne;
        memset(&ne, 0, sizeof(ne));
        int rev = 0;
        if (WSAEnumNetworkEvents(w->sock, w->event, &ne) == 0) {
            if (ne.lNetworkEvents & (FD_READ | FD_ACCEPT | FD_CLOSE)) rev |= POLLIN;
            if (ne.lNetworkEvents & (FD_WRITE | FD_CONNECT)) rev |= POLLOUT;
            if (ne.lNetworkEvents & FD_CLOSE) rev |= POLLHUP;
            for (size_t bit = 0; bit < sizeof(ne.iErrorCode) / sizeof(ne.iErrorCode[0]); bit++) {
                if (ne.iErrorCode[bit] != 0) rev |= POLLERR;
            }
        }
        atomic_store_explicit(&w->revents, rev, memory_order_relaxed);
        atomic_store_explicit(&w->ready, 1, memory_order_release);
    }
    wake_task(w->pool, w->tid);
}

static int task_wait_fd_win(int fd, short events, uint64_t deadline_ns, short *out_revents) {
    st_fiber_t *fib = st_get_cur_fiber();
    if (!fib || !fib->pool || fib->pool->deterministic) return 1;
    if (deadline_ns == 0) return 1;
    if (fib->frame->cancelled) return -2;
    uint64_t now = slime_monotonic_now_ns();
    if (deadline_ns != UINT64_MAX && now >= deadline_ns) return -2;
    if (fd < 0 || !(events & (POLLIN | POLLOUT))) {
        errno = fd < 0 ? EBADF : EINVAL;
        return -1;
    }
    SOCKET sock = (SOCKET)(intptr_t)fd;
    WSAEVENT event = WSACreateEvent();
    if (event == WSA_INVALID_EVENT) return -1;
    long mask = 0;
    if (events & POLLIN) mask |= FD_READ | FD_ACCEPT | FD_CLOSE;
    if (events & POLLOUT) mask |= FD_WRITE | FD_CONNECT | FD_CLOSE;
    if (WSAEventSelect(sock, event, mask) == SOCKET_ERROR) {
        int e = WSAGetLastError();
        errno = (e == WSAENOTSOCK) ? EBADF : EINVAL;
        WSACloseEvent(event);
        return -1;
    }
    st_win_fd_wait_t wait;
    memset(&wait, 0, sizeof(wait));
    wait.pool = fib->pool;
    wait.tid = fib->tid;
    wait.sock = sock;
    wait.event = event;
    atomic_init(&wait.ready, 0);
    atomic_init(&wait.revents, 0);
    DWORD timeout_ms = INFINITE;
    if (deadline_ns != UINT64_MAX) {
        uint64_t rem = deadline_ns - now;
        uint64_t ms = (rem + 999999ULL) / 1000000ULL;
        timeout_ms = (ms > 0x7fffffffULL) ? 0x7fffffffUL : (DWORD)ms;
    }
    HANDLE wait_handle = NULL;
    if (!RegisterWaitForSingleObject(
            &wait_handle, event, st_win_fd_wait_cb, &wait, timeout_ms, WT_EXECUTEONLYONCE)) {
        (void)WSAEventSelect(sock, NULL, 0);
        WSACloseEvent(event);
        return -1;
    }
    while (atomic_load_explicit(&wait.ready, memory_order_acquire) == 0 &&
           !fib->frame->cancelled) {
        st_fiber_yield(fib);
    }
    (void)UnregisterWaitEx(wait_handle, INVALID_HANDLE_VALUE);
    st_mutex_lock(&fib->pool->mu);
    st_task_entry_t *e = slot_get_locked(fib->pool, fib->tid);
    if (e && e->status == ST_RUNNING) e->woken = 0;
    st_mutex_unlock(&fib->pool->mu);
    (void)WSAEventSelect(sock, NULL, 0);
    WSACloseEvent(event);
    if (fib->frame->cancelled) return -2;
    int status = atomic_load_explicit(&wait.ready, memory_order_acquire);
    if (status == 2) return -2;
    if (status == 1) {
        if (out_revents) *out_revents = (short)atomic_load_explicit(&wait.revents, memory_order_relaxed);
        return 0;
    }
    return -1;
}

int slime_task_wait_fd(int fd, short events, uint64_t deadline_ns, short *out_revents) {
    return task_wait_fd_win(fd, events, deadline_ns, out_revents);
}
int slime_task_wait_fds(const int *fds, const short *events, short *out_revents,
                        size_t count, uint64_t deadline_ns) {
    return task_wait_fds_win(fds, events, out_revents, count, deadline_ns);
}
#else
int slime_task_wait_fd(int fd, short events, uint64_t deadline_ns, short *out_revents) {
    (void)fd;
    (void)events;
    (void)deadline_ns;
    (void)out_revents;
    return 1;
}
int slime_task_wait_fds(const int *fds, const short *events, short *out_revents,
                        size_t count, uint64_t deadline_ns) {
    (void)fds;
    (void)events;
    (void)out_revents;
    (void)count;
    (void)deadline_ns;
    return 1;
}
#endif
#endif
