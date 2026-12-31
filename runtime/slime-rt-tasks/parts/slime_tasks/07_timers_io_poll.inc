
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

typedef struct st_pf_pool_t {
    st_mutex_t mu;
    st_cond_t work_cv, done_cv;
    st_pf_ctx_t *ctx;
    uint64_t gen;
    size_t active, target, pending;
    bool stop, busy;
    st_thread_t threads[63];
} st_pf_pool_t;

static st_pf_pool_t g_pf_pool;

static st_thread_ret_t ST_THREAD_CALL pf_pool_worker(void *arg) {
    size_t id = (size_t)(uintptr_t)arg;
    uint64_t seen = 0;
    st_mutex_lock(&g_pf_pool.mu);
    for (;;) {
        while (!g_pf_pool.stop && (g_pf_pool.gen == seen || id >= g_pf_pool.target))
            st_cond_wait(&g_pf_pool.work_cv, &g_pf_pool.mu);
        if (g_pf_pool.stop) { st_mutex_unlock(&g_pf_pool.mu); return (st_thread_ret_t)0; }
        st_pf_ctx_t *ctx = g_pf_pool.ctx;
        seen = g_pf_pool.gen;
        st_mutex_unlock(&g_pf_pool.mu);
        (void)pf_worker(ctx);
        st_mutex_lock(&g_pf_pool.mu);
        if (--g_pf_pool.pending == 0) st_cond_signal(&g_pf_pool.done_cv);
    }
}

#ifdef _WIN32
static INIT_ONCE g_pf_once = INIT_ONCE_STATIC_INIT;
static BOOL CALLBACK pf_pool_init_win(PINIT_ONCE o, PVOID p, PVOID *c) {
    (void)o; (void)p; (void)c;
    st_mutex_init(&g_pf_pool.mu);
    st_cond_init(&g_pf_pool.work_cv);
    st_cond_init(&g_pf_pool.done_cv);
    return TRUE;
}
static void pf_pool_ensure(void) { InitOnceExecuteOnce(&g_pf_once, pf_pool_init_win, NULL, NULL); }
static bool pf_pool_forked(void) { return false; }
#else
static pthread_once_t g_pf_once = PTHREAD_ONCE_INIT;
static pid_t g_pf_pid;
static bool pf_pool_forked(void) { return g_pf_pid != getpid(); }
static void pf_pool_shutdown(void) {
    if (pf_pool_forked()) return;
    st_mutex_lock(&g_pf_pool.mu);
    if (g_pf_pool.busy) { st_mutex_unlock(&g_pf_pool.mu); return; }
    g_pf_pool.stop = true;
    st_cond_broadcast(&g_pf_pool.work_cv);
    size_t n = g_pf_pool.active;
    g_pf_pool.active = 0;
    st_mutex_unlock(&g_pf_pool.mu);
    for (size_t i = 0; i < n; i++) st_thread_join(g_pf_pool.threads[i]);
    st_cond_destroy(&g_pf_pool.done_cv);
    st_cond_destroy(&g_pf_pool.work_cv);
    st_mutex_destroy(&g_pf_pool.mu);
}
static void pf_pool_init_posix(void) {
    st_mutex_init(&g_pf_pool.mu);
    st_cond_init(&g_pf_pool.work_cv);
    st_cond_init(&g_pf_pool.done_cv);
    g_pf_pid = getpid();
    (void)atexit(pf_pool_shutdown);
}
static void pf_pool_ensure(void) { (void)pthread_once(&g_pf_once, pf_pool_init_posix); }
#endif

static bool pf_run_spawned(st_pf_ctx_t *ctx, size_t spawn) {
    st_thread_t *ts = (st_thread_t *)calloc(spawn, sizeof(st_thread_t));
    if (!ts) return false;
    size_t started = 0;
    for (size_t i = 0; i < spawn; i++)
        if (st_thread_start(&ts[started], pf_worker, ctx)) started++;
    (void)pf_worker(ctx);
    for (size_t i = 0; i < started; i++) st_thread_join(ts[i]);
    free(ts);
    return true;
}

static bool pf_run_parallel(st_pf_ctx_t *ctx, size_t spawn) {
    pf_pool_ensure();
    if (pf_pool_forked()) { (void)pf_worker(ctx); return true; }
    st_mutex_lock(&g_pf_pool.mu);
    if (g_pf_pool.busy || g_pf_pool.stop) {
        st_mutex_unlock(&g_pf_pool.mu);
        return pf_run_spawned(ctx, spawn);
    }
    g_pf_pool.busy = true;
    while (g_pf_pool.active < spawn) {
        size_t id = g_pf_pool.active;
        if (!st_thread_start(&g_pf_pool.threads[id], pf_pool_worker, (void *)(uintptr_t)id)) break;
        g_pf_pool.active++;
    }
    size_t use = g_pf_pool.active < spawn ? g_pf_pool.active : spawn;
    if (use == 0) {
        g_pf_pool.busy = false;
        st_mutex_unlock(&g_pf_pool.mu);
        (void)pf_worker(ctx);
        return true;
    }
    g_pf_pool.ctx = ctx;
    g_pf_pool.target = use;
    g_pf_pool.pending = use;
    g_pf_pool.gen++;
    st_cond_broadcast(&g_pf_pool.work_cv);
    st_mutex_unlock(&g_pf_pool.mu);
    (void)pf_worker(ctx);
    st_mutex_lock(&g_pf_pool.mu);
    while (g_pf_pool.pending > 0) st_cond_wait(&g_pf_pool.done_cv, &g_pf_pool.mu);
    g_pf_pool.ctx = NULL;
    g_pf_pool.busy = false;
    st_mutex_unlock(&g_pf_pool.mu);
    return true;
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
    if (workers > 64u) {
        workers = 64u;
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
        if (!pf_run_parallel(&ctx, workers - 1)) {
            free(results);
            free(ranges);
            return false;
        }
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
    uint64_t wake_enqueued_ns;
    size_t timer; /* SIZE_MAX while not in the deadline heap */
    slime_task_id_t tid;
    int result;
    short revents;
    struct st_io_wait_t *ready_next;
} st_io_wait_t;

typedef struct st_io_slot_t {
    st_io_arm_t *head;
    uint32_t generation; /* kept in 1..0x1fffffffu so upper tag bits stay free */
    uint8_t uring_armed;
    size_t readers;
    size_t writers;
} st_io_slot_t;

/* Refcounted operation-owned buffer for async read/write.
 * Kernel SQEs write strictly into `data[]`, never into caller stack memory. */
typedef struct st_io_buf_op_t {
    _Atomic int refs;
    _Atomic uint8_t done;
    _Atomic uint8_t cancelled;
    _Atomic uint8_t fd_cancelled;
    int fd;
    int result;
    size_t len;
    slime_task_id_t tid;
    slime_task_pool_t *pool;
    struct st_io_buf_op_t *prev;
    struct st_io_buf_op_t *next;
    uint8_t data[];
} st_io_buf_op_t;

#if defined(__linux__) && defined(__NR_io_uring_setup) && defined(__NR_io_uring_enter)
#define ST_HAS_IO_URING 1
#else
#define ST_HAS_IO_URING 0
#endif

#if ST_HAS_IO_URING
static void io_op_unref(st_io_buf_op_t *op) {
    if (atomic_fetch_sub_explicit(&op->refs, 1, memory_order_acq_rel) == 1) {
        free(op);
    }
}
#endif

static void io_record_wake_latency(slime_task_pool_t *pool, uint64_t enqueued_ns) {
    if (!enqueued_ns) return;
    uint64_t now = slime_monotonic_now_ns();
    uint64_t lat = now > enqueued_ns ? now - enqueued_ns : 0;
    atomic_fetch_add_explicit(&pool->reactor_wake_count, 1, memory_order_relaxed);
    atomic_store_explicit(&pool->last_wake_latency_ns, lat, memory_order_relaxed);
    uint64_t prev = atomic_load_explicit(&pool->max_wake_latency_ns, memory_order_relaxed);
    while (lat > prev &&
           !atomic_compare_exchange_weak_explicit(
               &pool->max_wake_latency_ns, &prev, lat, memory_order_relaxed, memory_order_relaxed)) {}
}

static uint32_t io_next_gen(uint32_t cur) {
    uint32_t next = (cur + 1u) & 0x1fffffffu;
    return next ? next : 1u; /* key zero is the wake pipe */
}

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

/* ---------------- Raw Linux io_uring ABI (zero liburing dep) ---------------- */
#if ST_HAS_IO_URING

#define ST_URING_OFF_SQ_RING   0ULL
#define ST_URING_OFF_CQ_RING   0x8000000ULL
#define ST_URING_OFF_SQES      0x10000000ULL
#define ST_URING_FEAT_SINGLE   1u
#define ST_URING_ENTER_GETEV   1u

#define ST_URING_OP_POLL_ADD    6u
#define ST_URING_OP_POLL_REMOVE 7u
#define ST_URING_OP_CANCEL      14u
#define ST_URING_OP_READ        22u
#define ST_URING_OP_WRITE       23u

#define ST_URING_TAG_BUF_OP  (UINT64_C(1) << 63)
#define ST_URING_TAG_TIMER   (UINT64_C(1) << 62)
#define ST_URING_TAG_IGNORE  (UINT64_C(1) << 61)

typedef struct st_uring_sq_off_t {
    uint32_t head, tail, ring_mask, ring_entries, flags, dropped, array, resv1;
    uint64_t user_addr;
} st_uring_sq_off_t;

typedef struct st_uring_cq_off_t {
    uint32_t head, tail, ring_mask, ring_entries, overflow, cqes, flags, resv1;
    uint64_t user_addr;
} st_uring_cq_off_t;

typedef struct st_uring_params_t {
    uint32_t sq_entries, cq_entries, flags, sq_thread_cpu, sq_thread_idle, features, wq_fd;
    uint32_t resv[3];
    st_uring_sq_off_t sq_off;
    st_uring_cq_off_t cq_off;
} st_uring_params_t;

typedef struct st_uring_sqe_t {
    uint8_t opcode, flags;
    uint16_t ioprio;
    int32_t fd;
    uint64_t off, addr;
    uint32_t len, op_flags;
    uint64_t user_data;
    uint16_t buf_index, personality;
    int32_t splice_fd_in;
    uint64_t pad[2];
} st_uring_sqe_t;

typedef struct st_uring_cqe_t {
    uint64_t user_data;
    int32_t res;
    uint32_t flags;
} st_uring_cqe_t;

_Static_assert(sizeof(st_uring_params_t) == 120, "io_uring_params ABI size");
_Static_assert(sizeof(st_uring_sqe_t) == 64, "io_uring_sqe ABI size");
_Static_assert(sizeof(st_uring_cqe_t) == 16, "io_uring_cqe ABI size");

typedef struct st_uring_t {
    int ring_fd;
    void *sq_ptr;
    size_t sq_sz;
    void *cq_ptr;
    size_t cq_sz;
    st_uring_sqe_t *sqes;
    size_t sqes_sz;
    _Atomic uint32_t *sq_head;
    _Atomic uint32_t *sq_tail;
    uint32_t *sq_mask;
    uint32_t *sq_array;
    uint32_t pending_sq;
    _Atomic uint32_t *cq_head;
    _Atomic uint32_t *cq_tail;
    uint32_t *cq_mask;
    st_uring_cqe_t *cqes;
} st_uring_t;

static int st_uring_enter(int fd, unsigned to_submit, unsigned min_complete, unsigned flags) {
    return (int)syscall(__NR_io_uring_enter, fd, to_submit, min_complete, flags, NULL, (size_t)0);
}

static st_uring_t *st_uring_open(void) {
    st_uring_params_t p;
    memset(&p, 0, sizeof(p));
    int rfd = (int)syscall(__NR_io_uring_setup, 256u, &p);
    if (rfd < 0) return NULL;
    (void)fcntl(rfd, F_SETFD, FD_CLOEXEC);
    st_uring_t *u = (st_uring_t *)calloc(1, sizeof(*u));
    if (!u) { close(rfd); return NULL; }
    u->ring_fd = rfd;
    u->sq_sz = p.sq_off.array + (size_t)p.sq_entries * sizeof(uint32_t);
    u->cq_sz = p.cq_off.cqes + (size_t)p.cq_entries * sizeof(st_uring_cqe_t);
    if (p.features & ST_URING_FEAT_SINGLE) {
        if (u->cq_sz > u->sq_sz) u->sq_sz = u->cq_sz;
        u->cq_sz = u->sq_sz;
    }
    u->sq_ptr = mmap(NULL, u->sq_sz, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_POPULATE, rfd, (off_t)ST_URING_OFF_SQ_RING);
    if (u->sq_ptr == MAP_FAILED) { u->sq_ptr = NULL; goto fail; }
    if (p.features & ST_URING_FEAT_SINGLE) {
        u->cq_ptr = u->sq_ptr;
    } else {
        u->cq_ptr = mmap(NULL, u->cq_sz, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_POPULATE, rfd, (off_t)ST_URING_OFF_CQ_RING);
        if (u->cq_ptr == MAP_FAILED) { u->cq_ptr = NULL; goto fail; }
    }
    u->sqes_sz = (size_t)p.sq_entries * sizeof(st_uring_sqe_t);
    u->sqes = (st_uring_sqe_t *)mmap(NULL, u->sqes_sz, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_POPULATE, rfd, (off_t)ST_URING_OFF_SQES);
    if (u->sqes == MAP_FAILED) { u->sqes = NULL; goto fail; }
    uint8_t *sq = (uint8_t *)u->sq_ptr;
    uint8_t *cq = (uint8_t *)u->cq_ptr;
    u->sq_head = (_Atomic uint32_t *)(void *)(sq + p.sq_off.head);
    u->sq_tail = (_Atomic uint32_t *)(void *)(sq + p.sq_off.tail);
    u->sq_mask = (uint32_t *)(void *)(sq + p.sq_off.ring_mask);
    u->sq_array = (uint32_t *)(void *)(sq + p.sq_off.array);
    u->cq_head = (_Atomic uint32_t *)(void *)(cq + p.cq_off.head);
    u->cq_tail = (_Atomic uint32_t *)(void *)(cq + p.cq_off.tail);
    u->cq_mask = (uint32_t *)(void *)(cq + p.cq_off.ring_mask);
    u->cqes = (st_uring_cqe_t *)(void *)(cq + p.cq_off.cqes);
    return u;
fail:
    if (u->sqes) munmap(u->sqes, u->sqes_sz);
    if (u->cq_ptr && u->cq_ptr != u->sq_ptr) munmap(u->cq_ptr, u->cq_sz);
    if (u->sq_ptr) munmap(u->sq_ptr, u->sq_sz);
    close(rfd);
    free(u);
    return NULL;
}

static void st_io_uring_destroy(slime_task_pool_t *pool) {
    st_uring_t *u = (st_uring_t *)pool->uring;
    if (u) {
        pool->uring = NULL;
        /* Close the ring fd before dropping op refs so the kernel releases SQEs
         * before any operation-owned buffer can be freed. */
        if (u->ring_fd >= 0) close(u->ring_fd);
        if (u->sqes) munmap(u->sqes, u->sqes_sz);
        if (u->cq_ptr && u->cq_ptr != u->sq_ptr) munmap(u->cq_ptr, u->cq_sz);
        if (u->sq_ptr) munmap(u->sq_ptr, u->sq_sz);
        free(u);
    }
    while (pool->io_ops_head) {
        st_io_buf_op_t *op = pool->io_ops_head;
        pool->io_ops_head = op->next;
        op->prev = NULL;
        op->next = NULL;
        io_op_unref(op);
    }
    pool->io_ops_tail = NULL;
}

static int uring_flush_locked(st_uring_t *u, unsigned min_complete, unsigned flags) {
    unsigned to_submit = u->pending_sq;
    if (to_submit == 0 && min_complete == 0) return 0;
    if (to_submit > 0) {
        uint32_t tail = atomic_load_explicit(u->sq_tail, memory_order_relaxed);
        atomic_store_explicit(u->sq_tail, tail + to_submit, memory_order_release);
        u->pending_sq = 0;
    }
    int rc;
    do {
        rc = st_uring_enter(u->ring_fd, to_submit, min_complete, flags);
    } while (rc < 0 && errno == EINTR);
    return rc < 0 ? -1 : rc;
}

/* Caller holds pool->io_mu. */
static st_uring_sqe_t *uring_get_sqe_locked(st_uring_t *u) {
    uint32_t head = atomic_load_explicit(u->sq_head, memory_order_acquire);
    uint32_t tail = atomic_load_explicit(u->sq_tail, memory_order_relaxed) + u->pending_sq;
    if (tail - head >= *u->sq_mask + 1u) {
        (void)uring_flush_locked(u, 0u, 0u);
        head = atomic_load_explicit(u->sq_head, memory_order_acquire);
        tail = atomic_load_explicit(u->sq_tail, memory_order_relaxed) + u->pending_sq;
        if (tail - head >= *u->sq_mask + 1u) return NULL;
    }
    uint32_t idx = tail & *u->sq_mask;
    st_uring_sqe_t *sqe = &u->sqes[idx];
    memset(sqe, 0, sizeof(*sqe));
    u->sq_array[idx] = idx;
    return sqe;
}

static int uring_queue_poll_add_locked(st_uring_t *u, int fd, short events, uint64_t key) {
    st_uring_sqe_t *sqe = uring_get_sqe_locked(u);
    if (!sqe) return -1;
    sqe->opcode = ST_URING_OP_POLL_ADD;
    sqe->fd = fd;
    sqe->op_flags = (uint32_t)(uint16_t)events;
    sqe->user_data = key;
    u->pending_sq++;
    return 0;
}

static int uring_poll_add_locked(st_uring_t *u, int fd, short events, uint64_t key) {
    if (uring_queue_poll_add_locked(u, fd, events, key) != 0) return -1;
    return uring_flush_locked(u, 0u, 0u) < 0 ? -1 : 0;
}

static void uring_queue_cancel_key_locked(st_uring_t *u, uint64_t target_key, bool is_poll) {
    st_uring_sqe_t *sqe = uring_get_sqe_locked(u);
    if (!sqe) return;
    sqe->opcode = is_poll ? ST_URING_OP_POLL_REMOVE : ST_URING_OP_CANCEL;
    sqe->addr = target_key;
    sqe->user_data = ST_URING_TAG_IGNORE;
    u->pending_sq++;
}

static void uring_cancel_key_locked(st_uring_t *u, uint64_t target_key, bool is_poll) {
    uring_queue_cancel_key_locked(u, target_key, is_poll);
    (void)uring_flush_locked(u, 0u, 0u);
}

static void uring_arm_timer_locked(slime_task_pool_t *pool, uint64_t deadline_ns) {
    if (pool->io_timer_fd < 0 || deadline_ns == pool->io_timer_armed_ns) return;
    struct itimerspec its;
    memset(&its, 0, sizeof(its));
    if (deadline_ns != UINT64_MAX) {
        uint64_t ns = deadline_ns ? deadline_ns : 1u;
        its.it_value.tv_sec = (time_t)(ns / 1000000000ULL);
        its.it_value.tv_nsec = (long)(ns % 1000000000ULL);
    }
    if (timerfd_settime(pool->io_timer_fd, TFD_TIMER_ABSTIME, &its, NULL) == 0) {
        pool->io_timer_armed_ns = deadline_ns;
    }
}
#else
static void st_io_uring_destroy(slime_task_pool_t *pool) { (void)pool; }
#endif

/* Level-triggered interests are shared by all readers and writers of an fd.
 * Only transitions between zero and one waiter need a kernel operation. */
static int io_update(slime_task_pool_t *pool, int fd, short before, short after) {
    if (before == after) return 0;
    if (pool->io_driver == SLIME_IO_DRIVER_POLL) return 0;
    uint64_t key = ((uint64_t)pool->io_slots[fd].generation << 32) | (uint32_t)fd;
    int rc = 0;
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
#if ST_HAS_IO_URING
    if (pool->io_driver == SLIME_IO_DRIVER_IO_URING) {
        st_uring_t *u = (st_uring_t *)pool->uring;
        st_io_slot_t *s = &pool->io_slots[fd];
        if (before && s->uring_armed) {
            uring_queue_cancel_key_locked(u, key, true);
            s->uring_armed = 0;
        }
        if (before && after) {
            s->generation = io_next_gen(s->generation);
            key = ((uint64_t)s->generation << 32) | (uint32_t)fd;
        }
        if (after) {
            if (uring_queue_poll_add_locked(u, fd, after, key) != 0) {
                (void)uring_flush_locked(u, 0u, 0u);
                return -1;
            }
            s->uring_armed = 1;
        }
        return uring_flush_locked(u, 0u, 0u) < 0 ? -1 : 0;
    }
#endif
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
        n->wake_enqueued_ns = slime_monotonic_now_ns();
        st_mutex_lock(&pool->mu);
        stage_wake_locked(wakes, pool, n->tid);
        st_mutex_unlock(&pool->mu);
    }
}

/* Collect the entire event batch before unlinking any wait. A descriptor
 * may appear at several positions, or match both read and write filters. */
static void io_ready_locked(slime_task_pool_t *pool, st_io_wait_t **completed, uint64_t key, short ready) {
    uint32_t fd = (uint32_t)key;
    if (fd >= pool->io_slots_cap) return;
    st_io_slot_t *s = &pool->io_slots[fd];
    if (s->generation != (uint32_t)(key >> 32)) return;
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

static void io_drain_wake(int fd) {
    uint8_t buf[128];
    while (read(fd, buf, sizeof(buf)) > 0) {}
}

static uint64_t io_next_deadline_locked(slime_task_pool_t *pool, uint64_t chan_dl) {
    uint64_t dl = pool->io_timers_len ? pool->io_timers[0]->deadline_ns : UINT64_MAX;
    if (chan_dl < dl) dl = chan_dl;
    return dl;
}

#if ST_HAS_IO_URING
static void io_op_complete_locked(slime_task_pool_t *pool, st_wakes_t *wakes,
                                  st_io_buf_op_t *op, int res) {
    if (op->prev) op->prev->next = op->next;
    else if (pool->io_ops_head == op) pool->io_ops_head = op->next;
    if (op->next) op->next->prev = op->prev;
    else if (pool->io_ops_tail == op) pool->io_ops_tail = op->prev;
    op->prev = NULL;
    op->next = NULL;
    op->result = res;
    atomic_store_explicit(&op->done, 1, memory_order_release);
    if (!atomic_load_explicit(&op->cancelled, memory_order_acquire) && op->tid != 0) {
        st_mutex_lock(&pool->mu);
        stage_wake_locked(wakes, pool, op->tid);
        st_mutex_unlock(&pool->mu);
    }
    io_op_unref(op);
}
#endif

static void io_poll_iteration(slime_task_pool_t *pool, uint64_t deadline) {
    struct pollfd stack_pfds[64];
    uint64_t stack_keys[64];
    struct pollfd *pfds = stack_pfds;
    uint64_t *keys = stack_keys;
    size_t n = 0;

    st_mutex_lock(&pool->io_mu);
    if (pool->io_stop) {
        st_mutex_unlock(&pool->io_mu);
        return;
    }
    size_t needed = 1u;
    for (size_t i = 0; i < pool->io_slots_cap; i++) {
        if (pool->io_slots[i].readers || pool->io_slots[i].writers) needed++;
    }
    if (needed > 64u) {
        pfds = (struct pollfd *)malloc(needed * sizeof(*pfds));
        keys = (uint64_t *)malloc(needed * sizeof(*keys));
        if (!pfds || !keys) {
            if (pfds != stack_pfds) free(pfds);
            if (keys != stack_keys) free(keys);
            st_mutex_unlock(&pool->io_mu);
            return;
        }
    }
    pfds[n].fd = pool->io_wake_rd;
    pfds[n].events = POLLIN;
    pfds[n].revents = 0;
    keys[n++] = 0;
    for (size_t i = 0; i < pool->io_slots_cap; i++) {
        short interest = io_interest(&pool->io_slots[i]);
        if (!interest) continue;
        pfds[n].fd = (int)i;
        pfds[n].events = interest;
        pfds[n].revents = 0;
        keys[n++] = ((uint64_t)pool->io_slots[i].generation << 32) | (uint32_t)i;
    }
    st_mutex_unlock(&pool->io_mu);

    uint64_t now = slime_monotonic_now_ns();
    uint64_t rem = deadline > now ? deadline - now : 0;
    int timeout = -1;
    if (deadline != UINT64_MAX) {
        uint64_t ms = rem / 1000000ULL + (rem % 1000000ULL != 0);
        timeout = ms > (uint64_t)INT32_MAX ? INT32_MAX : (int)ms;
    }
    int nf = poll(pfds, (nfds_t)n, timeout);
    if (nf > 0) {
        st_wakes_t ready = {0};
        st_io_wait_t *completed = NULL;
        st_mutex_lock(&pool->io_mu);
        for (size_t i = 0; i < n; i++) {
            if (!pfds[i].revents) continue;
            if (!keys[i]) {
                io_drain_wake(pool->io_wake_rd);
            } else {
                io_ready_locked(pool, &completed, keys[i], pfds[i].revents);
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
    if (pfds != stack_pfds) free(pfds);
    if (keys != stack_keys) free(keys);
}

static st_thread_ret_t ST_THREAD_CALL io_poller_main(void *arg) {
    slime_task_pool_t *pool = arg;
    for (;;) {
        st_wakes_t wakes = {0};
        st_mutex_lock(&pool->mu);
        uint64_t chan_dl = pool->earliest_timer_ns;
        st_mutex_unlock(&pool->mu);
        uint64_t now = slime_monotonic_now_ns();
        if (chan_dl != UINT64_MAX && now >= chan_dl) {
            slime_task_pool_fire_expired_timers(pool, now);
            st_mutex_lock(&pool->mu);
            chan_dl = pool->earliest_timer_ns;
            st_mutex_unlock(&pool->mu);
        }

        st_mutex_lock(&pool->io_mu);
        if (pool->io_stop) {
            st_mutex_unlock(&pool->io_mu);
            break;
        }
        now = slime_monotonic_now_ns();
        while (pool->io_timers_len && pool->io_timers[0]->deadline_ns <= now) {
            io_finish_locked(pool, &wakes, pool->io_timers[0], -2, 0);
        }
        uint64_t deadline = io_next_deadline_locked(pool, chan_dl);
#if ST_HAS_IO_URING
        if (pool->io_driver == SLIME_IO_DRIVER_IO_URING) {
            uring_arm_timer_locked(pool, deadline);
        }
#endif
        st_mutex_unlock(&pool->io_mu);
        publish_wakes(&wakes, pool);

        if (pool->io_driver == SLIME_IO_DRIVER_POLL) {
            io_poll_iteration(pool, deadline);
            continue;
        }

#if ST_HAS_IO_URING
        if (pool->io_driver == SLIME_IO_DRIVER_IO_URING) {
            st_uring_t *u = (st_uring_t *)pool->uring;
            uint32_t head = atomic_load_explicit(u->cq_head, memory_order_acquire);
            uint32_t tail = atomic_load_explicit(u->cq_tail, memory_order_acquire);
            if (head == tail) {
                (void)st_uring_enter(u->ring_fd, 0u, 1u, ST_URING_ENTER_GETEV);
                tail = atomic_load_explicit(u->cq_tail, memory_order_acquire);
            }
            if (head == tail) continue;
            st_wakes_t ready = {0};
            st_io_wait_t *completed = NULL;
            st_mutex_lock(&pool->io_mu);
            bool rearm_wake = false;
            bool rearm_timer = false;
            uint32_t stack_rearm[64];
            uint32_t *rearm_fds = stack_rearm;
            uint32_t rearm_n = 0;
            uint32_t rearm_cap = 64u;
            while (head != tail) {
                st_uring_cqe_t cqe = u->cqes[head & *u->cq_mask];
                head++;
                uint64_t key = cqe.user_data;
                if (key == ST_URING_TAG_IGNORE) continue;
                if (key == 0) {
                    io_drain_wake(pool->io_wake_rd);
                    rearm_wake = true;
                } else if (key == ST_URING_TAG_TIMER) {
                    uint64_t ticks = 0;
                    while (read(pool->io_timer_fd, &ticks, sizeof(ticks)) > 0) {}
                    pool->io_timer_armed_ns = UINT64_MAX;
                    rearm_timer = true;
                } else if (key & ST_URING_TAG_BUF_OP) {
                    st_io_buf_op_t *op = (st_io_buf_op_t *)(uintptr_t)(key & ~ST_URING_TAG_BUF_OP);
                    io_op_complete_locked(pool, &ready, op, cqe.res);
                } else {
                    uint32_t fd = (uint32_t)key;
                    if (fd < pool->io_slots_cap && pool->io_slots[fd].generation == (uint32_t)(key >> 32)) {
                        /* One-shot POLL_ADD completed (ready or error); skip redundant POLL_REMOVE. */
                        pool->io_slots[fd].uring_armed = 0;
                        short rev = cqe.res >= 0 ? (short)cqe.res : (POLLERR | POLLHUP);
                        io_ready_locked(pool, &completed, key, rev);
                        if (cqe.res >= 0) {
                            bool dup = false;
                            for (uint32_t j = 0; j < rearm_n; j++) {
                                if (rearm_fds[j] == fd) { dup = true; break; }
                            }
                            if (!dup) {
                                if (rearm_n == rearm_cap) {
                                    uint32_t ncap = rearm_cap * 2u;
                                    uint32_t *grown = (rearm_fds == stack_rearm)
                                        ? (uint32_t *)malloc(ncap * sizeof(uint32_t))
                                        : (uint32_t *)realloc(rearm_fds, ncap * sizeof(uint32_t));
                                    if (grown) {
                                        if (rearm_fds == stack_rearm) memcpy(grown, stack_rearm, rearm_n * sizeof(uint32_t));
                                        rearm_fds = grown;
                                        rearm_cap = ncap;
                                    }
                                }
                                if (rearm_n < rearm_cap) rearm_fds[rearm_n++] = fd;
                            }
                        }
                    }
                }
            }
            atomic_store_explicit(u->cq_head, head, memory_order_release);
            while (completed) {
                st_io_wait_t *wait = completed;
                completed = wait->ready_next;
                io_finish_locked(pool, &ready, wait, 0, wait->revents);
            }
            if (rearm_wake && !pool->io_stop) {
                (void)uring_queue_poll_add_locked(u, pool->io_wake_rd, POLLIN, 0);
            }
            if (rearm_timer && !pool->io_stop) {
                (void)uring_queue_poll_add_locked(u, pool->io_timer_fd, POLLIN, ST_URING_TAG_TIMER);
            }
            for (uint32_t i = 0; i < rearm_n && !pool->io_stop; i++) {
                uint32_t fd = rearm_fds[i];
                st_io_slot_t *s = &pool->io_slots[fd];
                short want = io_interest(s);
                if (want && !s->uring_armed) {
                    uint64_t nkey = ((uint64_t)s->generation << 32) | fd;
                    if (uring_queue_poll_add_locked(u, (int)fd, want, nkey) == 0) s->uring_armed = 1;
                }
            }
            if (u->pending_sq > 0) (void)uring_flush_locked(u, 0u, 0u);
            if (rearm_fds != stack_rearm) free(rearm_fds);
            st_mutex_unlock(&pool->io_mu);
            publish_wakes(&ready, pool);
            continue;
        }
#endif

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
                io_drain_wake(pool->io_wake_rd);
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
    int chosen = pool->io_driver;
#if defined(__APPLE__)
    if (chosen == SLIME_IO_DRIVER_AUTO) chosen = SLIME_IO_DRIVER_KQUEUE;
    if (chosen == SLIME_IO_DRIVER_KQUEUE) {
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
    } else if (chosen != SLIME_IO_DRIVER_POLL) {
        close(pfd[0]);
        close(pfd[1]);
        return false;
    }
#else
    if (chosen == SLIME_IO_DRIVER_AUTO) {
#if ST_HAS_IO_URING
        st_uring_t *u = st_uring_open();
        if (u) {
            int tfd = timerfd_create(CLOCK_MONOTONIC, TFD_NONBLOCK | TFD_CLOEXEC);
            if (tfd >= 0 && uring_poll_add_locked(u, pfd[0], POLLIN, 0) == 0 &&
                uring_poll_add_locked(u, tfd, POLLIN, ST_URING_TAG_TIMER) == 0) {
                pool->uring = u;
                pool->io_timer_fd = tfd;
                pool->io_fd = u->ring_fd;
                chosen = SLIME_IO_DRIVER_IO_URING;
            } else {
                if (tfd >= 0) close(tfd);
                pool->uring = u;
                st_io_uring_destroy(pool);
                chosen = SLIME_IO_DRIVER_EPOLL;
            }
        } else {
            chosen = SLIME_IO_DRIVER_EPOLL;
        }
#else
        chosen = SLIME_IO_DRIVER_EPOLL;
#endif
    } else if (chosen == SLIME_IO_DRIVER_IO_URING) {
#if ST_HAS_IO_URING
        st_uring_t *u = st_uring_open();
        int tfd = u ? timerfd_create(CLOCK_MONOTONIC, TFD_NONBLOCK | TFD_CLOEXEC) : -1;
        if (!u || tfd < 0 || uring_poll_add_locked(u, pfd[0], POLLIN, 0) != 0 ||
            uring_poll_add_locked(u, tfd, POLLIN, ST_URING_TAG_TIMER) != 0) {
            if (tfd >= 0) close(tfd);
            pool->uring = u;
            st_io_uring_destroy(pool);
            close(pfd[0]);
            close(pfd[1]);
            return false;
        }
        pool->uring = u;
        pool->io_timer_fd = tfd;
        pool->io_fd = u->ring_fd;
#else
        close(pfd[0]);
        close(pfd[1]);
        return false;
#endif
    }
    if (chosen == SLIME_IO_DRIVER_EPOLL) {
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
    } else if (chosen != SLIME_IO_DRIVER_IO_URING && chosen != SLIME_IO_DRIVER_POLL) {
        close(pfd[0]);
        close(pfd[1]);
        return false;
    }
#endif
    pool->io_driver = chosen;
    pool->io_wake_rd = pfd[0];
    pool->io_wake_wr = pfd[1];
    if (!st_thread_start(&pool->io_thread, io_poller_main, pool)) {
        st_io_uring_destroy(pool);
        if (pool->io_fd >= 0 && chosen != SLIME_IO_DRIVER_IO_URING) close(pool->io_fd);
        if (pool->io_timer_fd >= 0) close(pool->io_timer_fd);
        close(pool->io_wake_rd);
        close(pool->io_wake_wr);
        pool->io_fd = -1;
        pool->io_timer_fd = -1;
        pool->io_wake_rd = -1;
        pool->io_wake_wr = -1;
        return false;
    }
    pool->io_started = true;
    return true;
}

static void st_io_notify_channel_deadline(slime_task_pool_t *pool) {
    st_mutex_lock(&pool->io_mu);
    if (pool->io_started || ensure_io_poller_locked(pool)) {
        io_interrupt(pool->io_wake_wr);
    }
    st_mutex_unlock(&pool->io_mu);
}

static const char *st_io_driver_name(int d) {
    switch (d) {
        case SLIME_IO_DRIVER_AUTO: return "auto";
        case SLIME_IO_DRIVER_IO_URING: return "io_uring";
        case SLIME_IO_DRIVER_EPOLL: return "epoll";
        case SLIME_IO_DRIVER_KQUEUE: return "kqueue";
        case SLIME_IO_DRIVER_POLL: return "poll";
        case SLIME_IO_DRIVER_IOCP: return "iocp";
        default: return "none";
    }
}

const char *slime_task_pool_io_driver(slime_task_pool_t *pool) {
    if (!pool || pool->deterministic) return "none";
    st_mutex_lock(&pool->io_mu);
    int d = pool->io_driver;
    if (d == SLIME_IO_DRIVER_AUTO) {
        if (ensure_io_poller_locked(pool)) d = pool->io_driver;
    }
    st_mutex_unlock(&pool->io_mu);
    return st_io_driver_name(d);
}

bool slime_task_pool_set_io_driver(slime_task_pool_t *pool, slime_io_driver_t driver) {
    if (!pool || pool->deterministic) return false;
#if defined(__APPLE__)
    if (driver != SLIME_IO_DRIVER_AUTO && driver != SLIME_IO_DRIVER_KQUEUE && driver != SLIME_IO_DRIVER_POLL) {
        return false;
    }
#elif defined(__linux__)
    if (driver != SLIME_IO_DRIVER_AUTO && driver != SLIME_IO_DRIVER_EPOLL && driver != SLIME_IO_DRIVER_POLL
#if ST_HAS_IO_URING
        && driver != SLIME_IO_DRIVER_IO_URING
#endif
    ) {
        return false;
    }
#else
    return false;
#endif
    st_mutex_lock(&pool->io_mu);
    bool ok = !pool->io_started;
    if (ok) pool->io_driver = (int)driver;
    st_mutex_unlock(&pool->io_mu);
    return ok;
}

void slime_task_cancel_fd(int fd) {
    if (fd < 0) return;
    st_io_pools_lock();
    for (slime_task_pool_t *pool = g_io_pools_head; pool; pool = pool->pool_next) {
        st_wakes_t wakes = {0};
        st_mutex_lock(&pool->io_mu);
        if (pool->io_started && (size_t)fd < pool->io_slots_cap) {
            st_io_slot_t *slot = &pool->io_slots[fd];
            while (slot->head) {
                st_io_wait_t *owner = slot->head->owner;
                io_finish_locked(pool, &wakes, owner, -3, 0);
            }
        }
        for (st_io_buf_op_t *op = pool->io_ops_head; op; op = op->next) {
            if (op->fd == fd && !atomic_load_explicit(&op->cancelled, memory_order_acquire)) {
                atomic_store_explicit(&op->fd_cancelled, 1, memory_order_release);
                if (op->tid) {
                    st_mutex_lock(&pool->mu);
                    stage_wake_locked(&wakes, pool, op->tid);
                    st_mutex_unlock(&pool->mu);
                }
#if ST_HAS_IO_URING
                if (pool->io_driver == SLIME_IO_DRIVER_IO_URING && pool->uring) {
                    uint64_t tag = ((uint64_t)(uintptr_t)op) | ST_URING_TAG_BUF_OP;
                    uring_cancel_key_locked((st_uring_t *)pool->uring, tag, false);
                }
#endif
            }
        }
        st_mutex_unlock(&pool->io_mu);
        publish_wakes(&wakes, pool);
    }
    st_io_pools_unlock();
}

int slime_task_wait_fd_closing(
    int fd, short events, uint64_t deadline_ns, short *out_revents, const void *closing_ptr) {
    const _Atomic uint8_t *closing = (const _Atomic uint8_t *)closing_ptr;
    st_fiber_t *fib = st_get_cur_fiber();
    if (!fib || !fib->pool || fib->pool->deterministic) return 1;
    if (deadline_ns == 0) return 1;
    if (closing && atomic_load_explicit(closing, memory_order_acquire)) return -3;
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
        .wake_enqueued_ns = 0, .timer = SIZE_MAX, .tid = fib->tid, .result = 1, .revents = 0
    };
    st_mutex_lock(&pool->io_mu);
    if (closing && atomic_load_explicit(closing, memory_order_acquire)) {
        st_mutex_unlock(&pool->io_mu);
        return -3;
    }
    if (!io_reserve_fd(pool, fd) || !io_reserve_timer(pool, deadline_ns) || !ensure_io_poller_locked(pool)) {
        st_mutex_unlock(&pool->io_mu);
        return -1;
    }
    st_io_slot_t *slot = &pool->io_slots[fd];
    short before = io_interest(slot);
    if (!before) {
        slot->generation = io_next_gen(slot->generation);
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
    if (pool->io_driver == SLIME_IO_DRIVER_POLL && !before) {
        io_interrupt(pool->io_wake_wr);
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
    uint64_t enq_ns = node.wake_enqueued_ns;
    st_mutex_unlock(&pool->io_mu);
    io_record_wake_latency(pool, enq_ns);
    if (out_revents) *out_revents = node.revents;
    return node.result;
}

int slime_task_wait_fd(int fd, short events, uint64_t deadline_ns, short *out_revents) {
    return slime_task_wait_fd_closing(fd, events, deadline_ns, out_revents, NULL);
}

int slime_task_wait_fds_closing(const int *fds, const short *events, short *out_revents,
                                size_t count, uint64_t deadline_ns, const void *closing_ptr) {
    const _Atomic uint8_t *closing = (const _Atomic uint8_t *)closing_ptr;
    st_fiber_t *fib = st_get_cur_fiber();
    if (!fib || !fib->pool || fib->pool->deterministic) return 1;
    if (deadline_ns == 0) return 1;
    if (closing && atomic_load_explicit(closing, memory_order_acquire)) return -3;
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
        .wake_enqueued_ns = 0, .timer = SIZE_MAX, .tid = fib->tid, .result = 1, .revents = 0
    };
    bool need_wake = false;
    st_mutex_lock(&pool->io_mu);
    if (closing && atomic_load_explicit(closing, memory_order_acquire)) {
        st_mutex_unlock(&pool->io_mu);
        if (arms != inline_arms) free(arms);
        return -3;
    }
    bool ready_ok = io_reserve_timer(pool, deadline_ns);
    for (size_t i = 0; ready_ok && i < count; i++) ready_ok = io_reserve_fd(pool, arms[i].fd);
    if (ready_ok && !ensure_io_poller_locked(pool)) ready_ok = false;
    size_t attached = 0;
    if (ready_ok) {
        for (size_t i = 0; i < count; i++) {
            st_io_slot_t *slot = &pool->io_slots[arms[i].fd];
            short before = io_interest(slot);
            if (!before) {
                slot->generation = io_next_gen(slot->generation);
                if (pool->io_driver == SLIME_IO_DRIVER_POLL) need_wake = true;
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
        if (!pool->io_timers_len || deadline_ns < pool->io_timers[0]->deadline_ns) need_wake = true;
        io_timer_fix(pool, pool->io_timers_len++, &node);
    }
    if (need_wake) io_interrupt(pool->io_wake_wr);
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
    uint64_t enq_ns = node.wake_enqueued_ns;
    st_mutex_unlock(&pool->io_mu);
    io_record_wake_latency(pool, enq_ns);
    for (size_t i = 0; i < count; i++) out_revents[i] = arms[i].revents;
    if (arms != inline_arms) free(arms);
    return node.result;
}

int slime_task_wait_fds(const int *fds, const short *events, short *out_revents,
                        size_t count, uint64_t deadline_ns) {
    return slime_task_wait_fds_closing(fds, events, out_revents, count, deadline_ns, NULL);
}

static int io_owned_rw_fallback(
    int fd, bool is_write, uint8_t *op_buf, size_t len, uint64_t deadline_ns, size_t *out_n, int *out_errno) {
    for (;;) {
        ssize_t n = is_write ? write(fd, op_buf, len) : read(fd, op_buf, len);
        if (n >= 0) {
            if (out_n) *out_n = (size_t)n;
            return 0;
        }
        int e = errno;
        if (e == EINTR) continue;
        if (e != EAGAIN && e != EWOULDBLOCK) {
            if (out_errno) *out_errno = e;
            return -1;
        }
        if (deadline_ns == 0) {
            if (out_errno) *out_errno = e;
            return -1;
        }
        int w = slime_task_wait_fd(fd, is_write ? POLLOUT : POLLIN, deadline_ns, NULL);
        if (w < 0) {
            if (w == -1 && out_errno) *out_errno = errno;
            return w;
        }
    }
}

static int io_owned_rw(
    int fd, bool is_write, void *user_buf, size_t len, uint64_t deadline_ns, size_t *out_n, int *out_errno) {
    if (out_n) *out_n = 0;
    if (out_errno) *out_errno = 0;
    if (fd < 0 || (len > 0 && !user_buf)) {
        if (out_errno) *out_errno = fd < 0 ? EBADF : EINVAL;
        return -1;
    }
    st_fiber_t *fib = st_get_cur_fiber();
    if (!fib || !fib->pool || fib->pool->deterministic) return 1;
    if (fib->frame->cancelled ||
        (deadline_ns != 0 && deadline_ns != UINT64_MAX && slime_monotonic_now_ns() >= deadline_ns)) {
        return -2;
    }
    if (len == 0) return 0;
    st_io_buf_op_t *op = (st_io_buf_op_t *)calloc(1, sizeof(*op) + (len ? len : 1u));
    if (!op) {
        if (out_errno) *out_errno = ENOMEM;
        return -1;
    }
    if (is_write && len > 0) memcpy(op->data, user_buf, len);
    if (deadline_ns == 0) {
        size_t got = 0;
        int fb = io_owned_rw_fallback(fd, is_write, op->data, len, 0, &got, out_errno);
        if (fb == 0) {
            if (!is_write && got > 0) memcpy(user_buf, op->data, got);
            if (out_n) *out_n = got;
        }
        free(op);
        return fb;
    }
#if ST_HAS_IO_URING
    slime_task_pool_t *pool = fib->pool;
    st_mutex_lock(&pool->io_mu);
    if (ensure_io_poller_locked(pool) && pool->io_driver == SLIME_IO_DRIVER_IO_URING) {
        st_uring_t *u = (st_uring_t *)pool->uring;
        st_uring_sqe_t *sqe = uring_get_sqe_locked(u);
        if (sqe && io_reserve_timer(pool, deadline_ns)) {
            atomic_init(&op->refs, 2);
            op->fd = fd;
            op->len = len;
            op->tid = fib->tid;
            op->pool = pool;
            op->prev = pool->io_ops_tail;
            if (pool->io_ops_tail) pool->io_ops_tail->next = op;
            else pool->io_ops_head = op;
            pool->io_ops_tail = op;

            uint64_t tag = ((uint64_t)(uintptr_t)op) | ST_URING_TAG_BUF_OP;
            sqe->opcode = is_write ? ST_URING_OP_WRITE : ST_URING_OP_READ;
            sqe->fd = fd;
            sqe->off = UINT64_MAX; /* use current file/socket position */
            sqe->addr = (uint64_t)(uintptr_t)op->data;
            sqe->len = (uint32_t)(len > UINT32_MAX ? UINT32_MAX : len);
            sqe->user_data = tag;
            u->pending_sq++;
            if (uring_flush_locked(u, 0u, 0u) >= 0) {
                st_io_wait_t timer = {
                    .arm_base = NULL, .arm_count = 0, .deadline_ns = deadline_ns,
                    .wake_enqueued_ns = 0, .timer = SIZE_MAX, .tid = fib->tid, .result = 1, .revents = 0
                };
                if (deadline_ns != UINT64_MAX) {
                    bool earlier = !pool->io_timers_len || deadline_ns < pool->io_timers[0]->deadline_ns;
                    io_timer_fix(pool, pool->io_timers_len++, &timer);
                    if (earlier) io_interrupt(pool->io_wake_wr);
                }
                while (!atomic_load_explicit(&op->done, memory_order_acquire)) {
                    if (fib->frame->cancelled ||
                        atomic_load_explicit(&op->fd_cancelled, memory_order_acquire) ||
                        timer.result == -2 ||
                        (deadline_ns != UINT64_MAX && slime_monotonic_now_ns() >= deadline_ns)) {
                        int rc = atomic_load_explicit(&op->fd_cancelled, memory_order_acquire) ? -3 : -2;
                        atomic_store_explicit(&op->cancelled, 1, memory_order_release);
                        if (timer.timer != SIZE_MAX) io_finish_locked(pool, NULL, &timer, -2, 0);
                        uring_cancel_key_locked(u, tag, false);
                        st_mutex_unlock(&pool->io_mu);
                        io_op_unref(op);
                        return rc;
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
                if (timer.timer != SIZE_MAX) io_finish_locked(pool, NULL, &timer, 0, 0);
                int res = op->result;
                st_mutex_unlock(&pool->io_mu);
                if (res >= 0) {
                    if (!is_write && res > 0) memcpy(user_buf, op->data, (size_t)res);
                    if (out_n) *out_n = (size_t)res;
                    io_op_unref(op);
                    return 0;
                }
                if (res == -EINVAL) {
                    int fb = io_owned_rw_fallback(fd, is_write, op->data, len, deadline_ns, out_n, out_errno);
                    if (fb == 0 && !is_write && out_n && *out_n > 0) memcpy(user_buf, op->data, *out_n);
                    io_op_unref(op);
                    return fb;
                }
                if (out_errno) *out_errno = -res;
                io_op_unref(op);
                return -1;
            }
            /* sq_tail was already bumped before st_uring_enter returned < 0; keep
             * the kernel ref alive in pool->io_ops_* rather than freeing op. */
            int err = errno;
            atomic_store_explicit(&op->cancelled, 1, memory_order_release);
            st_mutex_unlock(&pool->io_mu);
            io_op_unref(op);
            if (out_errno) *out_errno = err;
            return -1;
        }
    }
    st_mutex_unlock(&pool->io_mu);
#endif
    size_t got = 0;
    int fb = io_owned_rw_fallback(fd, is_write, op->data, len, deadline_ns, &got, out_errno);
    if (fb == 0) {
        if (!is_write && got > 0) memcpy(user_buf, op->data, got);
        if (out_n) *out_n = got;
    }
    free(op);
    return fb;
}

int slime_task_io_read_owned(
    int fd, uint8_t *dst, size_t cap, uint64_t deadline_ns, size_t *out_n, int *out_errno) {
    return io_owned_rw(fd, false, dst, cap, deadline_ns, out_n, out_errno);
}

int slime_task_io_write_owned(
    int fd, const uint8_t *src, size_t len, uint64_t deadline_ns, size_t *out_n, int *out_errno) {
    return io_owned_rw(fd, true, (void *)src, len, deadline_ns, out_n, out_errno);
}
#else
#ifdef _WIN32
/* ---------------- Windows IOCP + WSAPoll cooperative reactor ---------------- */
#define ST_IOCP_KEY_WAKE ((ULONG_PTR)1)
#define ST_IOCP_KEY_SOCK ((ULONG_PTR)2)

static INIT_ONCE g_win_wsa_once = INIT_ONCE_STATIC_INIT;
static BOOL CALLBACK win_wsa_init_cb(PINIT_ONCE once, PVOID param, PVOID *ctx) {
    (void)once; (void)param; (void)ctx;
    WSADATA wsa;
    (void)WSAStartup(MAKEWORD(2, 2), &wsa);
    return TRUE;
}
static void win_wsa_ensure(void) {
    InitOnceExecuteOnce(&g_win_wsa_once, win_wsa_init_cb, NULL, NULL);
}

static const char *st_win_io_driver_name(int d) {
    switch (d) {
        case SLIME_IO_DRIVER_AUTO: return "auto";
        case SLIME_IO_DRIVER_IOCP: return "iocp";
        case SLIME_IO_DRIVER_POLL: return "wsapoll";
        default: return "none";
    }
}

static void win_io_record_wake_latency(slime_task_pool_t *pool, uint64_t enqueued_ns) {
    if (!enqueued_ns) return;
    uint64_t now = slime_monotonic_now_ns();
    uint64_t lat = now > enqueued_ns ? now - enqueued_ns : 0;
    atomic_fetch_add_explicit(&pool->reactor_wake_count, 1, memory_order_relaxed);
    atomic_store_explicit(&pool->last_wake_latency_ns, lat, memory_order_relaxed);
    uint64_t prev = atomic_load_explicit(&pool->max_wake_latency_ns, memory_order_relaxed);
    while (lat > prev &&
           !atomic_compare_exchange_weak_explicit(
               &pool->max_wake_latency_ns, &prev, lat, memory_order_relaxed, memory_order_relaxed)) {}
}

/* Global (SOCKET -> owning IOCP pool) table so handle reuse and cross-pool
 * sockets are always classified safely on ERROR_INVALID_PARAMETER. */
typedef struct st_win_sock_entry_t {
    SOCKET sock;
    slime_task_pool_t *pool;
    uint8_t used;
} st_win_sock_entry_t;

static SRWLOCK g_win_sock_mu = SRWLOCK_INIT;
static st_win_sock_entry_t *g_win_sock_tab = NULL;
static size_t g_win_sock_cap = 0;
static size_t g_win_sock_len = 0;   /* live (used == 1) */
static size_t g_win_sock_tombs = 0; /* tombstones (used == 2) */

static size_t win_sock_hash(SOCKET s) {
    uint64_t x = (uint64_t)(uintptr_t)s;
    x ^= x >> 33;
    x *= 0xff51afd7ed558ccdULL;
    x ^= x >> 33;
    return (size_t)x;
}

static void win_sock_set_owner(SOCKET sock, slime_task_pool_t *pool) {
    AcquireSRWLockExclusive(&g_win_sock_mu);
    if ((g_win_sock_len + g_win_sock_tombs + 1u) * 2u >= g_win_sock_cap) {
        size_t ncap = (g_win_sock_cap == 0u) ? 128u
            : ((g_win_sock_len * 4u >= g_win_sock_cap) ? g_win_sock_cap * 2u : g_win_sock_cap);
        st_win_sock_entry_t *ntab = (st_win_sock_entry_t *)calloc(ncap, sizeof(*ntab));
        if (ntab) {
            size_t live = 0;
            for (size_t i = 0; i < g_win_sock_cap; i++) {
                if (g_win_sock_tab[i].used == 1u) {
                    size_t idx = win_sock_hash(g_win_sock_tab[i].sock) & (ncap - 1u);
                    while (ntab[idx].used == 1u) idx = (idx + 1u) & (ncap - 1u);
                    ntab[idx] = g_win_sock_tab[i];
                    live++;
                }
            }
            free(g_win_sock_tab);
            g_win_sock_tab = ntab;
            g_win_sock_cap = ncap;
            g_win_sock_len = live;
            g_win_sock_tombs = 0;
        }
    }
    if (g_win_sock_cap > 0u) {
        size_t idx = win_sock_hash(sock) & (g_win_sock_cap - 1u);
        size_t first_tomb = g_win_sock_cap;
        bool placed = false;
        for (size_t step = 0; step < g_win_sock_cap; step++) {
            st_win_sock_entry_t *e = &g_win_sock_tab[idx];
            if (e->used == 1u && e->sock == sock) {
                e->pool = pool;
                placed = true;
                break;
            }
            if (e->used == 2u && first_tomb == g_win_sock_cap) first_tomb = idx;
            if (e->used == 0u) {
                size_t put = (first_tomb < g_win_sock_cap) ? first_tomb : idx;
                if (g_win_sock_tab[put].used == 2u && g_win_sock_tombs > 0u) g_win_sock_tombs--;
                g_win_sock_len++;
                g_win_sock_tab[put].sock = sock;
                g_win_sock_tab[put].pool = pool;
                g_win_sock_tab[put].used = 1u;
                placed = true;
                break;
            }
            idx = (idx + 1u) & (g_win_sock_cap - 1u);
        }
        if (!placed && first_tomb < g_win_sock_cap) {
            if (g_win_sock_tombs > 0u) g_win_sock_tombs--;
            g_win_sock_len++;
            g_win_sock_tab[first_tomb].sock = sock;
            g_win_sock_tab[first_tomb].pool = pool;
            g_win_sock_tab[first_tomb].used = 1u;
        }
    }
    ReleaseSRWLockExclusive(&g_win_sock_mu);
}

static bool win_sock_is_owner(SOCKET sock, slime_task_pool_t *pool) {
    bool match = false;
    AcquireSRWLockShared(&g_win_sock_mu);
    if (g_win_sock_cap > 0u) {
        size_t idx = win_sock_hash(sock) & (g_win_sock_cap - 1u);
        for (size_t step = 0; step < g_win_sock_cap; step++) {
            const st_win_sock_entry_t *e = &g_win_sock_tab[idx];
            if (e->used == 0u) break;
            if (e->used == 1u && e->sock == sock) {
                match = (e->pool == pool);
                break;
            }
            idx = (idx + 1u) & (g_win_sock_cap - 1u);
        }
    }
    ReleaseSRWLockShared(&g_win_sock_mu);
    return match;
}

static void win_sock_clear_pool(slime_task_pool_t *pool) {
    AcquireSRWLockExclusive(&g_win_sock_mu);
    for (size_t i = 0; i < g_win_sock_cap; i++) {
        if (g_win_sock_tab[i].used == 1u && g_win_sock_tab[i].pool == pool) {
            g_win_sock_tab[i].used = 2u;
            g_win_sock_tab[i].pool = NULL;
            if (g_win_sock_len > 0u) g_win_sock_len--;
            g_win_sock_tombs++;
        }
    }
    ReleaseSRWLockExclusive(&g_win_sock_mu);
}

static bool win_sock_bind_iocp(slime_task_pool_t *pool, SOCKET sock) {
    if (!pool->iocp) return false;
    if (CreateIoCompletionPort((HANDLE)sock, pool->iocp, ST_IOCP_KEY_SOCK, 0) != NULL) {
        win_sock_set_owner(sock, pool);
        return true;
    }
    if (GetLastError() == ERROR_INVALID_PARAMETER) {
        return win_sock_is_owner(sock, pool);
    }
    return false;
}

typedef struct st_win_timer_t {
    uint64_t deadline_ns;
    size_t idx;
    slime_task_id_t tid;
    uint64_t wake_enqueued_ns;
    _Atomic uint8_t fired;
    void *wait_node; /* optional st_win_poll_wait_t * */
} st_win_timer_t;

typedef struct st_iocp_op_t {
    OVERLAPPED ov; /* must remain first field */
    _Atomic int refs;
    _Atomic uint8_t done;
    _Atomic uint8_t cancelled;
    _Atomic uint8_t fd_cancelled;
    bool is_wait_only;
    SOCKET sock;
    DWORD bytes;
    LONG nt_status;
    slime_task_id_t tid;
    uint64_t wake_enqueued_ns;
    slime_task_pool_t *pool;
    struct st_iocp_op_t *prev;
    struct st_iocp_op_t *next;
    uint8_t data[];
} st_iocp_op_t;

typedef struct st_win_poll_wait_t {
    uint64_t id;
    struct st_win_poll_wait_t **list_head;
    const int *fds;
    const short *events;
    short *revents;
    size_t count;
    int result;
    slime_task_id_t tid;
    uint64_t wake_enqueued_ns;
    struct st_win_poll_wait_t *prev;
    struct st_win_poll_wait_t *next;
} st_win_poll_wait_t;

static void iocp_op_unref(st_iocp_op_t *op) {
    if (atomic_fetch_sub_explicit(&op->refs, 1, memory_order_acq_rel) == 1) {
        free(op);
    }
}

static void win_op_link_locked(slime_task_pool_t *pool, st_iocp_op_t *op) {
    op->prev = pool->io_ops_tail;
    op->next = NULL;
    if (pool->io_ops_tail) pool->io_ops_tail->next = op;
    else pool->io_ops_head = op;
    pool->io_ops_tail = op;
}

static void win_op_unlink_locked(slime_task_pool_t *pool, st_iocp_op_t *op) {
    if (op->prev) op->prev->next = op->next;
    else if (pool->io_ops_head == op) pool->io_ops_head = op->next;
    if (op->next) op->next->prev = op->prev;
    else if (pool->io_ops_tail == op) pool->io_ops_tail = op->prev;
    op->prev = NULL;
    op->next = NULL;
}

static bool win_timer_reserve_locked(slime_task_pool_t *pool, uint64_t deadline_ns) {
    if (deadline_ns == UINT64_MAX || pool->io_timers_len < pool->io_timers_cap) return true;
    size_t cap = pool->io_timers_cap ? pool->io_timers_cap * 2u : 64u;
    st_win_timer_t **grown = (st_win_timer_t **)realloc(pool->io_timers, cap * sizeof(*grown));
    if (!grown) return false;
    pool->io_timers = grown;
    pool->io_timers_cap = cap;
    return true;
}

static void win_timer_place(slime_task_pool_t *pool, size_t i, st_win_timer_t *t) {
    pool->io_timers[i] = t;
    t->idx = i;
}

static void win_timer_fix_locked(slime_task_pool_t *pool, size_t i, st_win_timer_t *t) {
    st_win_timer_t **timers = pool->io_timers;
    while (i > 0 && t->deadline_ns < timers[(i - 1u) / 2u]->deadline_ns) {
        win_timer_place(pool, i, timers[(i - 1u) / 2u]);
        i = (i - 1u) / 2u;
    }
    while (2u * i + 1u < pool->io_timers_len) {
        size_t child = 2u * i + 1u;
        if (child + 1u < pool->io_timers_len &&
            timers[child + 1u]->deadline_ns < timers[child]->deadline_ns) {
            child++;
        }
        if (t->deadline_ns <= timers[child]->deadline_ns) break;
        win_timer_place(pool, i, timers[child]);
        i = child;
    }
    win_timer_place(pool, i, t);
}

static void win_timer_add_locked(slime_task_pool_t *pool, st_win_timer_t *t) {
    win_timer_fix_locked(pool, pool->io_timers_len++, t);
}

static void win_timer_remove_locked(slime_task_pool_t *pool, st_win_timer_t *t) {
    if (t->idx == SIZE_MAX) return;
    size_t i = t->idx;
    t->idx = SIZE_MAX;
    size_t last = --pool->io_timers_len;
    if (i < last) win_timer_fix_locked(pool, i, pool->io_timers[last]);
}

static void win_poll_wait_unlink_locked(st_win_poll_wait_t *w) {
    if (!w->list_head) return;
    if (w->prev) w->prev->next = w->next;
    else if (*w->list_head == w) *w->list_head = w->next;
    if (w->next) w->next->prev = w->prev;
    w->prev = NULL;
    w->next = NULL;
    w->list_head = NULL;
}

static st_win_poll_wait_t *win_poll_wait_find_locked(st_win_poll_wait_t *head, uint64_t id) {
    for (st_win_poll_wait_t *w = head; w; w = w->next) {
        if (w->id == id) return w;
    }
    return NULL;
}

static void win_aux_interrupt_locked(slime_task_pool_t *pool) {
    if (pool->aux_wake_wr != INVALID_SOCKET) {
        char b = 1;
        (void)send(pool->aux_wake_wr, &b, 1, 0);
    }
}

static void win_io_interrupt_locked(slime_task_pool_t *pool) {
    if (pool->io_driver == SLIME_IO_DRIVER_IOCP && pool->iocp) {
        (void)PostQueuedCompletionStatus(pool->iocp, 0, ST_IOCP_KEY_WAKE, NULL);
    } else if (pool->io_driver == SLIME_IO_DRIVER_POLL && pool->poll_wake_wr != INVALID_SOCKET) {
        char b = 1;
        (void)send(pool->poll_wake_wr, &b, 1, 0);
    }
}

static bool win_tcp_wake_pair(SOCKET *out_rd, SOCKET *out_wr) {
    SOCKET ls = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    if (ls == INVALID_SOCKET) return false;
    struct sockaddr_in sin;
    memset(&sin, 0, sizeof(sin));
    sin.sin_family = AF_INET;
    sin.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    sin.sin_port = 0;
    int slen = (int)sizeof(sin);
    if (bind(ls, (struct sockaddr *)&sin, slen) != 0 ||
        listen(ls, 1) != 0 ||
        getsockname(ls, (struct sockaddr *)&sin, &slen) != 0) {
        closesocket(ls);
        return false;
    }
    SOCKET wr = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    if (wr == INVALID_SOCKET) { closesocket(ls); return false; }
    if (connect(wr, (struct sockaddr *)&sin, slen) != 0) {
        closesocket(wr);
        closesocket(ls);
        return false;
    }
    SOCKET rd = accept(ls, NULL, NULL);
    closesocket(ls);
    if (rd == INVALID_SOCKET) { closesocket(wr); return false; }
    u_long nb = 1;
    int one = 1;
    (void)ioctlsocket(rd, FIONBIO, &nb);
    (void)ioctlsocket(wr, FIONBIO, &nb);
    (void)setsockopt(rd, IPPROTO_TCP, TCP_NODELAY, (const char *)&one, (int)sizeof(one));
    (void)setsockopt(wr, IPPROTO_TCP, TCP_NODELAY, (const char *)&one, (int)sizeof(one));
    *out_rd = rd;
    *out_wr = wr;
    return true;
}

static DWORD win_next_timeout_ms_locked(slime_task_pool_t *pool, uint64_t now, uint64_t chan_dl) {
    uint64_t next = pool->io_timers_len ? pool->io_timers[0]->deadline_ns : UINT64_MAX;
    if (chan_dl < next) next = chan_dl;
    if (next == UINT64_MAX) return INFINITE;
    if (next <= now) return 0;
    uint64_t ms = (next - now + 999999ULL) / 1000000ULL;
    return (ms > 0x7fffffffULL) ? 0x7fffffffUL : (DWORD)ms;
}

static void win_stage_due_timers_locked(
    slime_task_pool_t *pool, st_wakes_t *wakes, uint64_t now) {
    while (pool->io_timers_len && pool->io_timers[0]->deadline_ns <= now) {
        st_win_timer_t *t = pool->io_timers[0];
        win_timer_remove_locked(pool, t);
        atomic_store_explicit(&t->fired, 1, memory_order_release);
        t->wake_enqueued_ns = now;
        if (t->wait_node) {
            st_win_poll_wait_t *pw = (st_win_poll_wait_t *)t->wait_node;
            if (pw->result == 1) {
                pw->result = -2;
                pw->wake_enqueued_ns = now;
                win_poll_wait_unlink_locked(pw);
            }
        }
        if (t->tid) {
            st_mutex_lock(&pool->mu);
            stage_wake_locked(wakes, pool, t->tid);
            st_mutex_unlock(&pool->mu);
        }
    }
}

static uint64_t win_poll_channels(slime_task_pool_t *pool, uint64_t now) {
    st_mutex_lock(&pool->mu);
    uint64_t chan_dl = pool->earliest_timer_ns;
    st_mutex_unlock(&pool->mu);
    if (chan_dl != UINT64_MAX && now >= chan_dl) {
        slime_task_pool_fire_expired_timers(pool, now);
        st_mutex_lock(&pool->mu);
        chan_dl = pool->earliest_timer_ns;
        st_mutex_unlock(&pool->mu);
    }
    return chan_dl;
}

static st_thread_ret_t ST_THREAD_CALL iocp_poller_main(void *arg) {
    slime_task_pool_t *pool = (slime_task_pool_t *)arg;
    OVERLAPPED_ENTRY entries[64];
    ULONGLONG drain_deadline = 0;
    for (;;) {
        uint64_t chan_dl = win_poll_channels(pool, slime_monotonic_now_ns());
        st_mutex_lock(&pool->io_mu);
        if (pool->io_stop) {
            if (!pool->io_ops_head) {
                st_mutex_unlock(&pool->io_mu);
                return (st_thread_ret_t)0;
            }
            if (drain_deadline == 0) {
                for (st_iocp_op_t *op = pool->io_ops_head; op; op = op->next) {
                    atomic_store_explicit(&op->cancelled, 1, memory_order_release);
                    (void)CancelIoEx((HANDLE)op->sock, &op->ov);
                }
                drain_deadline = GetTickCount64() + 250ULL;
            } else if (GetTickCount64() >= drain_deadline) {
                st_mutex_unlock(&pool->io_mu);
                return (st_thread_ret_t)0;
            }
        }
        uint64_t now = slime_monotonic_now_ns();
        DWORD timeout_ms = pool->io_stop ? 10u : win_next_timeout_ms_locked(pool, now, chan_dl);
        HANDLE iocp = pool->iocp;
        st_mutex_unlock(&pool->io_mu);

        ULONG removed = 0;
        BOOL ok = GetQueuedCompletionStatusEx(iocp, entries, 64, &removed, timeout_ms, FALSE);
        uint64_t wake_now = slime_monotonic_now_ns();
        st_wakes_t wakes = {0};
        st_iocp_op_t *unref_list[64];
        ULONG unref_n = 0;

        st_mutex_lock(&pool->io_mu);
        if (ok) {
            for (ULONG i = 0; i < removed; i++) {
                if (entries[i].lpCompletionKey == ST_IOCP_KEY_SOCK && entries[i].lpOverlapped) {
                    st_iocp_op_t *op = (st_iocp_op_t *)entries[i].lpOverlapped;
                    win_op_unlink_locked(pool, op);
                    op->bytes = entries[i].dwNumberOfBytesTransferred;
                    op->nt_status = (LONG)entries[i].Internal;
                    op->wake_enqueued_ns = wake_now;
                    atomic_store_explicit(&op->done, 1, memory_order_release);
                    if (!atomic_load_explicit(&op->cancelled, memory_order_acquire) && op->tid != 0) {
                        st_mutex_lock(&pool->mu);
                        stage_wake_locked(&wakes, pool, op->tid);
                        st_mutex_unlock(&pool->mu);
                    }
                    unref_list[unref_n++] = op;
                }
            }
        }
        win_stage_due_timers_locked(pool, &wakes, wake_now);
        st_mutex_unlock(&pool->io_mu);
        publish_wakes(&wakes, pool);
        for (ULONG i = 0; i < unref_n; i++) iocp_op_unref(unref_list[i]);
    }
}

static st_thread_ret_t ST_THREAD_CALL win_wsapoll_loop(slime_task_pool_t *pool, bool is_aux) {
    enum { STACK_PFDS = 128 };
    WSAPOLLFD stack_pfds[STACK_PFDS];
    uint64_t stack_owner_ids[STACK_PFDS];
    size_t stack_arm[STACK_PFDS];
    WSAPOLLFD *pfds = stack_pfds;
    uint64_t *owner_ids = stack_owner_ids;
    size_t *arm_idx = stack_arm;
    size_t cap = STACK_PFDS;
    st_win_poll_wait_t **head = is_aux ? &pool->aux_waits_head : &pool->win_waits_head;
    SOCKET wake_rd = is_aux ? pool->aux_wake_rd : pool->poll_wake_rd;

    for (;;) {
        uint64_t chan_dl = is_aux ? UINT64_MAX : win_poll_channels(pool, slime_monotonic_now_ns());
        st_mutex_lock(&pool->io_mu);
        if (pool->io_stop) {
            st_mutex_unlock(&pool->io_mu);
            break;
        }
        size_t total = 1u;
        for (st_win_poll_wait_t *w = *head; w; w = w->next) total += w->count;
        if (total > cap) {
            size_t ncap = cap;
            while (ncap < total) ncap *= 2u;
            WSAPOLLFD *np = (WSAPOLLFD *)malloc(ncap * sizeof(*np));
            uint64_t *no = (uint64_t *)malloc(ncap * sizeof(*no));
            size_t *na = (size_t *)malloc(ncap * sizeof(*na));
            if (np && no && na) {
                if (pfds != stack_pfds) free(pfds);
                if (owner_ids != stack_owner_ids) free(owner_ids);
                if (arm_idx != stack_arm) free(arm_idx);
                pfds = np; owner_ids = no; arm_idx = na; cap = ncap;
            } else {
                free(np); free(no); free(na);
                total = cap;
            }
        }
        pfds[0].fd = wake_rd;
        pfds[0].events = POLLIN;
        pfds[0].revents = 0;
        owner_ids[0] = 0;
        arm_idx[0] = 0;
        size_t m = 1u;
        for (st_win_poll_wait_t *w = *head; w && m < total; w = w->next) {
            for (size_t i = 0; i < w->count && m < total; i++) {
                pfds[m].fd = (SOCKET)(intptr_t)w->fds[i];
                pfds[m].events = w->events[i];
                pfds[m].revents = 0;
                owner_ids[m] = w->id;
                arm_idx[m] = i;
                m++;
            }
        }
        DWORD timeout_ms = INFINITE;
        if (!is_aux) {
            timeout_ms = win_next_timeout_ms_locked(pool, slime_monotonic_now_ns(), chan_dl);
        }
        int wait_ms = (timeout_ms == INFINITE) ? -1 : (int)timeout_ms;
        st_mutex_unlock(&pool->io_mu);

        int pr = WSAPoll(pfds, (ULONG)m, wait_ms);
        uint64_t wake_now = slime_monotonic_now_ns();
        st_wakes_t wakes = {0};

        st_mutex_lock(&pool->io_mu);
        if (pr > 0) {
            if (pfds[0].revents & POLLIN) {
                char drain[64];
                while (recv(wake_rd, drain, (int)sizeof(drain), 0) > 0) {}
            }
            /* Re-resolve live waits by monotonic ID under io_mu so waiters that
             * timed out, cancelled, or exited during WSAPoll are never dereferenced. */
            for (size_t i = 1u; i < m; i++) {
                short rev = pfds[i].revents;
                if (!rev || owner_ids[i] == 0) continue;
                st_win_poll_wait_t *w = win_poll_wait_find_locked(*head, owner_ids[i]);
                if (w && w->result == 1 && arm_idx[i] < w->count) {
                    w->revents[arm_idx[i]] = rev;
                }
            }
            for (size_t i = 1u; i < m; i++) {
                if (!pfds[i].revents || owner_ids[i] == 0) continue;
                st_win_poll_wait_t *w = win_poll_wait_find_locked(*head, owner_ids[i]);
                if (w && w->result == 1) {
                    w->result = 0;
                    w->wake_enqueued_ns = wake_now;
                    win_poll_wait_unlink_locked(w);
                    if (w->tid) {
                        st_mutex_lock(&pool->mu);
                        stage_wake_locked(&wakes, pool, w->tid);
                        st_mutex_unlock(&pool->mu);
                    }
                }
            }
        }
        if (!is_aux) win_stage_due_timers_locked(pool, &wakes, wake_now);
        st_mutex_unlock(&pool->io_mu);
        publish_wakes(&wakes, pool);
    }

    if (pfds != stack_pfds) free(pfds);
    if (owner_ids != stack_owner_ids) free(owner_ids);
    if (arm_idx != stack_arm) free(arm_idx);
    return (st_thread_ret_t)0;
}

static st_thread_ret_t ST_THREAD_CALL wsapoll_poller_main(void *arg) {
    return win_wsapoll_loop((slime_task_pool_t *)arg, false);
}

static st_thread_ret_t ST_THREAD_CALL win_aux_poller_main(void *arg) {
    return win_wsapoll_loop((slime_task_pool_t *)arg, true);
}

static bool ensure_win_aux_poller_locked(slime_task_pool_t *pool) {
    if (pool->aux_started) return true;
    if (pool->io_stop) return false;
    win_wsa_ensure();
    if (!win_tcp_wake_pair(&pool->aux_wake_rd, &pool->aux_wake_wr)) return false;
    if (!st_thread_start(&pool->aux_thread, win_aux_poller_main, pool)) {
        closesocket(pool->aux_wake_rd);
        closesocket(pool->aux_wake_wr);
        pool->aux_wake_rd = INVALID_SOCKET;
        pool->aux_wake_wr = INVALID_SOCKET;
        return false;
    }
    pool->aux_started = true;
    return true;
}

static bool ensure_win_io_poller_locked(slime_task_pool_t *pool) {
    if (pool->io_started) return true;
    if (pool->io_stop) return false;
    win_wsa_ensure();
    int chosen = pool->io_driver;
    if (chosen == SLIME_IO_DRIVER_AUTO) chosen = SLIME_IO_DRIVER_IOCP;
    if (chosen == SLIME_IO_DRIVER_IOCP) {
        pool->iocp = CreateIoCompletionPort(INVALID_HANDLE_VALUE, NULL, 0, 1);
        if (!pool->iocp) chosen = SLIME_IO_DRIVER_POLL;
    }
    if (chosen == SLIME_IO_DRIVER_POLL) {
        if (!win_tcp_wake_pair(&pool->poll_wake_rd, &pool->poll_wake_wr)) return false;
    } else if (chosen != SLIME_IO_DRIVER_IOCP) {
        return false;
    }
    pool->io_driver = chosen;
    st_thread_ret_t (ST_THREAD_CALL *fn)(void *) =
        (chosen == SLIME_IO_DRIVER_IOCP) ? iocp_poller_main : wsapoll_poller_main;
    if (!st_thread_start(&pool->io_thread, fn, pool)) {
        if (pool->iocp) { CloseHandle(pool->iocp); pool->iocp = NULL; }
        if (pool->poll_wake_rd != INVALID_SOCKET) { closesocket(pool->poll_wake_rd); pool->poll_wake_rd = INVALID_SOCKET; }
        if (pool->poll_wake_wr != INVALID_SOCKET) { closesocket(pool->poll_wake_wr); pool->poll_wake_wr = INVALID_SOCKET; }
        return false;
    }
    pool->io_started = true;
    return true;
}

static void st_win_io_stop(slime_task_pool_t *pool) {
    st_mutex_lock(&pool->io_mu);
    pool->io_stop = true;
    bool started = pool->io_started;
    bool aux_started = pool->aux_started;
    if (started) win_io_interrupt_locked(pool);
    if (aux_started) win_aux_interrupt_locked(pool);
    st_mutex_unlock(&pool->io_mu);
    if (started) st_thread_join(pool->io_thread);
    if (aux_started) st_thread_join(pool->aux_thread);
}

static void st_win_io_destroy(slime_task_pool_t *pool) {
    win_sock_clear_pool(pool);
    if (pool->iocp) { CloseHandle(pool->iocp); pool->iocp = NULL; }
    if (pool->poll_wake_rd != INVALID_SOCKET) { closesocket(pool->poll_wake_rd); pool->poll_wake_rd = INVALID_SOCKET; }
    if (pool->poll_wake_wr != INVALID_SOCKET) { closesocket(pool->poll_wake_wr); pool->poll_wake_wr = INVALID_SOCKET; }
    if (pool->aux_wake_rd != INVALID_SOCKET) { closesocket(pool->aux_wake_rd); pool->aux_wake_rd = INVALID_SOCKET; }
    if (pool->aux_wake_wr != INVALID_SOCKET) { closesocket(pool->aux_wake_wr); pool->aux_wake_wr = INVALID_SOCKET; }
    free(pool->io_timers);
    pool->io_timers = NULL;
    pool->io_timers_len = 0;
    pool->io_timers_cap = 0;
}

static void st_io_notify_channel_deadline(slime_task_pool_t *pool) {
    if (!pool || pool->deterministic) return;
    st_mutex_lock(&pool->io_mu);
    if (pool->io_started || ensure_win_io_poller_locked(pool)) {
        win_io_interrupt_locked(pool);
    }
    st_mutex_unlock(&pool->io_mu);
}

const char *slime_task_pool_io_driver(slime_task_pool_t *pool) {
    if (!pool || pool->deterministic) return "none";
    st_mutex_lock(&pool->io_mu);
    int d = pool->io_driver;
    if (d == SLIME_IO_DRIVER_AUTO) {
        if (ensure_win_io_poller_locked(pool)) d = pool->io_driver;
    }
    st_mutex_unlock(&pool->io_mu);
    return st_win_io_driver_name(d);
}

bool slime_task_pool_set_io_driver(slime_task_pool_t *pool, slime_io_driver_t driver) {
    if (!pool || pool->deterministic) return false;
    if (driver != SLIME_IO_DRIVER_AUTO && driver != SLIME_IO_DRIVER_IOCP &&
        driver != SLIME_IO_DRIVER_POLL) {
        return false;
    }
    st_mutex_lock(&pool->io_mu);
    bool ok = !pool->io_started;
    if (ok) pool->io_driver = (int)driver;
    st_mutex_unlock(&pool->io_mu);
    return ok;
}

static void win_cancel_poll_list_locked(
    slime_task_pool_t *pool, st_win_poll_wait_t *head, SOCKET sock, st_wakes_t *wakes) {
    for (st_win_poll_wait_t *pw = head; pw; ) {
        st_win_poll_wait_t *next = pw->next;
        bool match = false;
        for (size_t i = 0; i < pw->count; i++) {
            if ((SOCKET)(intptr_t)pw->fds[i] == sock) { match = true; break; }
        }
        if (match && pw->result == 1) {
            pw->result = -3;
            win_poll_wait_unlink_locked(pw);
            if (pw->tid) {
                st_mutex_lock(&pool->mu);
                stage_wake_locked(wakes, pool, pw->tid);
                st_mutex_unlock(&pool->mu);
            }
        }
        pw = next;
    }
}

void slime_task_cancel_fd(int fd) {
    if (fd < 0) return;
    SOCKET sock = (SOCKET)(intptr_t)fd;
    st_io_pools_lock();
    for (slime_task_pool_t *pool = g_io_pools_head; pool; pool = pool->pool_next) {
        st_wakes_t wakes = {0};
        st_mutex_lock(&pool->io_mu);
        for (st_iocp_op_t *op = pool->io_ops_head; op; op = op->next) {
            if (op->sock == sock && !atomic_load_explicit(&op->cancelled, memory_order_acquire)) {
                atomic_store_explicit(&op->fd_cancelled, 1, memory_order_release);
                (void)CancelIoEx((HANDLE)sock, &op->ov);
                if (op->tid) {
                    st_mutex_lock(&pool->mu);
                    stage_wake_locked(&wakes, pool, op->tid);
                    st_mutex_unlock(&pool->mu);
                }
            }
        }
        win_cancel_poll_list_locked(pool, pool->win_waits_head, sock, &wakes);
        win_cancel_poll_list_locked(pool, pool->aux_waits_head, sock, &wakes);
        st_mutex_unlock(&pool->io_mu);
        publish_wakes(&wakes, pool);
    }
    st_io_pools_unlock();
}

static int win_nt_status_to_errno(LONG st) {
    if (st == 0) return 0;
    if (st == (LONG)0xC0000120L) return ECANCELED; /* STATUS_CANCELLED */
    if (st == (LONG)0xC000020DL) return ECONNRESET; /* STATUS_CONNECTION_RESET */
    if (st == (LONG)0xC0000241L) return ECONNABORTED; /* STATUS_CONNECTION_ABORTED */
    if (st == (LONG)0xC0000011L) return 0; /* STATUS_END_OF_FILE */
    return EIO;
}

static int win_wait_timer_only(slime_task_pool_t *pool, st_fiber_t *fib, uint64_t deadline_ns,
                               const _Atomic uint8_t *closing) {
    if (deadline_ns == UINT64_MAX) {
        while (!fib->frame->cancelled && !(closing && atomic_load_explicit(closing, memory_order_acquire))) {
            st_fiber_yield(fib);
        }
        return (closing && atomic_load_explicit(closing, memory_order_acquire)) ? -3 : -2;
    }
    st_win_timer_t t;
    memset(&t, 0, sizeof(t));
    t.deadline_ns = deadline_ns;
    t.idx = SIZE_MAX;
    t.tid = fib->tid;
    atomic_init(&t.fired, 0);
    st_mutex_lock(&pool->io_mu);
    if (closing && atomic_load_explicit(closing, memory_order_acquire)) {
        st_mutex_unlock(&pool->io_mu);
        return -3;
    }
    if (!ensure_win_io_poller_locked(pool) || !win_timer_reserve_locked(pool, deadline_ns)) {
        st_mutex_unlock(&pool->io_mu);
        return -1;
    }
    bool earlier = !pool->io_timers_len || deadline_ns < pool->io_timers[0]->deadline_ns;
    win_timer_add_locked(pool, &t);
    if (earlier) win_io_interrupt_locked(pool);
    while (!atomic_load_explicit(&t.fired, memory_order_acquire)) {
        if (closing && atomic_load_explicit(closing, memory_order_acquire)) {
            win_timer_remove_locked(pool, &t);
            st_mutex_unlock(&pool->io_mu);
            return -3;
        }
        if (fib->frame->cancelled || slime_monotonic_now_ns() >= deadline_ns) {
            win_timer_remove_locked(pool, &t);
            st_mutex_unlock(&pool->io_mu);
            return -2;
        }
        st_mutex_unlock(&pool->io_mu);
        st_fiber_yield(fib);
        st_mutex_lock(&pool->io_mu);
    }
    uint64_t enq = t.wake_enqueued_ns;
    st_mutex_unlock(&pool->io_mu);
    win_io_record_wake_latency(pool, enq);
    return -2;
}

static int win_wait_fds_poll_queue(slime_task_pool_t *pool, st_fiber_t *fib, bool is_aux,
                                   const int *fds, const short *events, short *out_revents,
                                   size_t count, uint64_t deadline_ns, const _Atomic uint8_t *closing) {
    if (is_aux) {
        enum { STACK_N = 64 };
        WSAPOLLFD stack_p[STACK_N];
        WSAPOLLFD *pfds = count <= STACK_N ? stack_p : (WSAPOLLFD *)malloc(count * sizeof(*pfds));
        if (!pfds) return -1;
        for (size_t i = 0; i < count; i++) {
            pfds[i].fd = (SOCKET)(intptr_t)fds[i];
            pfds[i].events = events[i];
            pfds[i].revents = 0;
        }
        int quick = WSAPoll(pfds, (ULONG)count, 0);
        if (quick > 0) {
            for (size_t i = 0; i < count; i++) out_revents[i] = pfds[i].revents;
            if (pfds != stack_p) free(pfds);
            return 0;
        }
        if (pfds != stack_p) free(pfds);
    }
    st_win_poll_wait_t pw;
    memset(&pw, 0, sizeof(pw));
    pw.fds = fds;
    pw.events = events;
    pw.revents = out_revents;
    pw.count = count;
    pw.result = 1;
    pw.tid = fib->tid;
    st_win_timer_t t;
    memset(&t, 0, sizeof(t));
    t.deadline_ns = deadline_ns;
    t.idx = SIZE_MAX;
    t.tid = fib->tid;
    t.wait_node = &pw;
    atomic_init(&t.fired, 0);

    st_mutex_lock(&pool->io_mu);
    if (closing && atomic_load_explicit(closing, memory_order_acquire)) {
        st_mutex_unlock(&pool->io_mu);
        return -3;
    }
    bool poller_ok = is_aux ? (ensure_win_io_poller_locked(pool) && ensure_win_aux_poller_locked(pool))
                            : ensure_win_io_poller_locked(pool);
    if (!poller_ok || !win_timer_reserve_locked(pool, deadline_ns)) {
        st_mutex_unlock(&pool->io_mu);
        return -1;
    }
    st_win_poll_wait_t **head = is_aux ? &pool->aux_waits_head : &pool->win_waits_head;
    pw.id = pool->next_poll_wait_id++;
    if (pw.id == 0) pw.id = pool->next_poll_wait_id++;
    pw.list_head = head;
    pw.next = *head;
    if (*head) (*head)->prev = &pw;
    *head = &pw;
    if (deadline_ns != UINT64_MAX) {
        bool earlier = !pool->io_timers_len || deadline_ns < pool->io_timers[0]->deadline_ns;
        win_timer_add_locked(pool, &t);
        if (is_aux && earlier) win_io_interrupt_locked(pool);
    }
    if (is_aux) win_aux_interrupt_locked(pool);
    else win_io_interrupt_locked(pool);
    while (pw.result == 1) {
        if (closing && atomic_load_explicit(closing, memory_order_acquire)) {
            pw.result = -3;
            win_poll_wait_unlink_locked(&pw);
            break;
        }
        if (fib->frame->cancelled || (deadline_ns != UINT64_MAX && slime_monotonic_now_ns() >= deadline_ns)) {
            pw.result = -2;
            win_poll_wait_unlink_locked(&pw);
            break;
        }
        st_mutex_unlock(&pool->io_mu);
        st_fiber_yield(fib);
        st_mutex_lock(&pool->io_mu);
    }
    win_timer_remove_locked(pool, &t);
    int res = pw.result;
    uint64_t enq = pw.wake_enqueued_ns;
    st_mutex_unlock(&pool->io_mu);
    win_io_record_wake_latency(pool, enq);
    return res;
}

static int win_wait_fds_event(slime_task_pool_t *pool, st_fiber_t *fib,
                              const int *fds, const short *events, short *out_revents,
                              size_t count, uint64_t deadline_ns, const _Atomic uint8_t *closing) {
    /* Shared auxiliary WSAPoll thread safely multiplexes concurrent waiters on the
     * same listener/POLLOUT/multi-fd socket without WSAEventSelect clobbering or
     * synchronous UnregisterWaitEx blocking on scheduler workers. */
    return win_wait_fds_poll_queue(pool, fib, true, fds, events, out_revents, count, deadline_ns, closing);
}

static int win_wait_fd_iocp_pollin(slime_task_pool_t *pool, st_fiber_t *fib,
                                   SOCKET sock, uint64_t deadline_ns,
                                   short *out_revents, const _Atomic uint8_t *closing) {
    st_iocp_op_t *op = (st_iocp_op_t *)calloc(1, sizeof(*op) + 1u);
    if (!op) return -1;
    atomic_init(&op->refs, 2);
    atomic_init(&op->done, 0);
    atomic_init(&op->cancelled, 0);
    atomic_init(&op->fd_cancelled, 0);
    op->is_wait_only = true;
    op->sock = sock;
    op->tid = fib->tid;
    op->pool = pool;

    st_win_timer_t t;
    memset(&t, 0, sizeof(t));
    t.deadline_ns = deadline_ns;
    t.idx = SIZE_MAX;
    t.tid = fib->tid;
    atomic_init(&t.fired, 0);

    st_mutex_lock(&pool->io_mu);
    if (closing && atomic_load_explicit(closing, memory_order_acquire)) {
        st_mutex_unlock(&pool->io_mu);
        free(op);
        return -3;
    }
    if (!ensure_win_io_poller_locked(pool) || !win_timer_reserve_locked(pool, deadline_ns)) {
        st_mutex_unlock(&pool->io_mu);
        free(op);
        return -1;
    }
    if (!win_sock_bind_iocp(pool, sock)) {
        st_mutex_unlock(&pool->io_mu);
        free(op);
        return 1; /* fall back to WSAEventSelect */
    }
    win_op_link_locked(pool, op);
    WSABUF empty = { 0, NULL };
    DWORD flags = 0, got = 0;
    int wrc = WSARecv(sock, &empty, 1, &got, &flags, &op->ov, NULL);
    if (wrc == SOCKET_ERROR) {
        int e = WSAGetLastError();
        if (e != WSA_IO_PENDING) {
            win_op_unlink_locked(pool, op);
            st_mutex_unlock(&pool->io_mu);
            free(op);
            if (e == WSAENOTCONN) return 1; /* fall back */
            if (e == WSAECONNRESET || e == WSAESHUTDOWN || e == WSAECONNABORTED) {
                if (out_revents) *out_revents = POLLIN | POLLERR | POLLHUP;
                return 0;
            }
            errno = (e == WSAENOTSOCK) ? EBADF : EINVAL;
            return -1;
        }
    }
    if (deadline_ns != UINT64_MAX) {
        bool earlier = !pool->io_timers_len || deadline_ns < pool->io_timers[0]->deadline_ns;
        win_timer_add_locked(pool, &t);
        if (earlier) win_io_interrupt_locked(pool);
    }
    while (!atomic_load_explicit(&op->done, memory_order_acquire)) {
        if (atomic_load_explicit(&op->fd_cancelled, memory_order_acquire) ||
            (closing && atomic_load_explicit(closing, memory_order_acquire)) ||
            fib->frame->cancelled ||
            atomic_load_explicit(&t.fired, memory_order_acquire) ||
            (deadline_ns != UINT64_MAX && slime_monotonic_now_ns() >= deadline_ns)) {
            int rc = (atomic_load_explicit(&op->fd_cancelled, memory_order_acquire) ||
                      (closing && atomic_load_explicit(closing, memory_order_acquire))) ? -3 : -2;
            atomic_store_explicit(&op->cancelled, 1, memory_order_release);
            op->tid = 0;
            win_timer_remove_locked(pool, &t);
            (void)CancelIoEx((HANDLE)sock, &op->ov);
            st_mutex_unlock(&pool->io_mu);
            iocp_op_unref(op);
            return rc;
        }
        st_mutex_unlock(&pool->io_mu);
        st_fiber_yield(fib);
        st_mutex_lock(&pool->io_mu);
    }
    win_timer_remove_locked(pool, &t);
    LONG ntst = op->nt_status;
    uint64_t enq = op->wake_enqueued_ns;
    bool fdc = atomic_load_explicit(&op->fd_cancelled, memory_order_acquire) != 0;
    st_mutex_unlock(&pool->io_mu);
    win_io_record_wake_latency(pool, enq);
    iocp_op_unref(op);
    if (fdc || (closing && atomic_load_explicit(closing, memory_order_acquire))) return -3;
    if (ntst == (LONG)0xC0000120L) return -2;
    if (out_revents) *out_revents = (ntst == 0) ? POLLIN : (POLLIN | POLLERR | POLLHUP);
    return 0;
}

static int win_wait_fds_wsapoll(slime_task_pool_t *pool, st_fiber_t *fib,
                                const int *fds, const short *events, short *out_revents,
                                size_t count, uint64_t deadline_ns, const _Atomic uint8_t *closing) {
    return win_wait_fds_poll_queue(pool, fib, false, fds, events, out_revents, count, deadline_ns, closing);
}

int slime_task_wait_fd_closing(
    int fd, short events, uint64_t deadline_ns, short *out_revents, const void *closing_ptr) {
    const _Atomic uint8_t *closing = (const _Atomic uint8_t *)closing_ptr;
    st_fiber_t *fib = st_get_cur_fiber();
    if (!fib || !fib->pool || fib->pool->deterministic) return 1;
    if (deadline_ns == 0) return 1;
    if (closing && atomic_load_explicit(closing, memory_order_acquire)) return -3;
    if (fib->frame->cancelled || (deadline_ns != UINT64_MAX && slime_monotonic_now_ns() >= deadline_ns)) return -2;
    if (fd < 0 || !(events & (POLLIN | POLLOUT))) {
        errno = fd < 0 ? EBADF : EINVAL;
        return -1;
    }
    slime_task_pool_t *pool = fib->pool;
    st_mutex_lock(&pool->io_mu);
    bool started_ok = ensure_win_io_poller_locked(pool);
    int drv = pool->io_driver;
    st_mutex_unlock(&pool->io_mu);
    if (!started_ok) return -1;

    short rev = 0;
    if (drv == SLIME_IO_DRIVER_POLL) {
        int rc = win_wait_fds_wsapoll(pool, fib, &fd, &events, &rev, 1, deadline_ns, closing);
        if (rc == 0 && out_revents) *out_revents = rev;
        return rc;
    }
    SOCKET sock = (SOCKET)(intptr_t)fd;
    if (events == POLLIN) {
        int listening = 0;
        int optlen = (int)sizeof(listening);
        if (getsockopt(sock, SOL_SOCKET, SO_ACCEPTCONN, (char *)&listening, &optlen) == 0 && listening == 0) {
            int rc = win_wait_fd_iocp_pollin(pool, fib, sock, deadline_ns, &rev, closing);
            if (rc != 1) {
                if (rc == 0 && out_revents) *out_revents = rev;
                return rc;
            }
        }
    }
    int rc = win_wait_fds_event(pool, fib, &fd, &events, &rev, 1, deadline_ns, closing);
    if (rc == 0 && out_revents) *out_revents = rev;
    return rc;
}

int slime_task_wait_fd(int fd, short events, uint64_t deadline_ns, short *out_revents) {
    return slime_task_wait_fd_closing(fd, events, deadline_ns, out_revents, NULL);
}

int slime_task_wait_fds_closing(const int *fds, const short *events, short *out_revents,
                                size_t count, uint64_t deadline_ns, const void *closing_ptr) {
    const _Atomic uint8_t *closing = (const _Atomic uint8_t *)closing_ptr;
    st_fiber_t *fib = st_get_cur_fiber();
    if (!fib || !fib->pool || fib->pool->deterministic) return 1;
    if (deadline_ns == 0) return 1;
    if (closing && atomic_load_explicit(closing, memory_order_acquire)) return -3;
    if (fib->frame->cancelled || (deadline_ns != UINT64_MAX && slime_monotonic_now_ns() >= deadline_ns)) return -2;
    if (count == 0) return win_wait_timer_only(fib->pool, fib, deadline_ns, closing);
    if (!fds || !events || !out_revents) { errno = EINVAL; return -1; }
    for (size_t i = 0; i < count; i++) {
        out_revents[i] = 0;
        if (fds[i] < 0 || !(events[i] & (POLLIN | POLLOUT))) {
            errno = fds[i] < 0 ? EBADF : EINVAL;
            return -1;
        }
    }
    if (count == 1) {
        return slime_task_wait_fd_closing(fds[0], events[0], deadline_ns, &out_revents[0], closing_ptr);
    }
    slime_task_pool_t *pool = fib->pool;
    st_mutex_lock(&pool->io_mu);
    bool started_ok = ensure_win_io_poller_locked(pool);
    int drv = pool->io_driver;
    st_mutex_unlock(&pool->io_mu);
    if (!started_ok) return -1;
    if (drv == SLIME_IO_DRIVER_POLL) {
        return win_wait_fds_wsapoll(pool, fib, fds, events, out_revents, count, deadline_ns, closing);
    }
    return win_wait_fds_event(pool, fib, fds, events, out_revents, count, deadline_ns, closing);
}

int slime_task_wait_fds(const int *fds, const short *events, short *out_revents,
                        size_t count, uint64_t deadline_ns) {
    return slime_task_wait_fds_closing(fds, events, out_revents, count, deadline_ns, NULL);
}

static int win_io_owned_rw_fallback(
    SOCKET sock, bool is_write, uint8_t *op_buf, size_t len, uint64_t deadline_ns, size_t *out_n, int *out_errno) {
    int fd = (int)(intptr_t)sock;
    for (;;) {
        int chunk = len > (size_t)INT_MAX ? INT_MAX : (int)len;
        int n = is_write ? send(sock, (const char *)op_buf, chunk, 0)
                         : recv(sock, (char *)op_buf, chunk, 0);
        if (n >= 0) {
            if (out_n) *out_n = (size_t)n;
            return 0;
        }
        int e = WSAGetLastError();
        if (e == WSAEINTR) continue;
        if (e != WSAEWOULDBLOCK) {
            if (out_errno) *out_errno = EIO;
            return -1;
        }
        if (deadline_ns == 0) {
            if (out_errno) *out_errno = EWOULDBLOCK;
            return -1;
        }
        int w = slime_task_wait_fd(fd, is_write ? POLLOUT : POLLIN, deadline_ns, NULL);
        if (w < 0) {
            if (w == -1 && out_errno) *out_errno = errno;
            return w;
        }
    }
}

static int win_io_owned_rw(
    int fd, bool is_write, void *user_buf, size_t len, uint64_t deadline_ns, size_t *out_n, int *out_errno) {
    if (out_n) *out_n = 0;
    if (out_errno) *out_errno = 0;
    if (fd < 0 || (len > 0 && !user_buf)) {
        if (out_errno) *out_errno = fd < 0 ? EBADF : EINVAL;
        return -1;
    }
    st_fiber_t *fib = st_get_cur_fiber();
    if (!fib || !fib->pool || fib->pool->deterministic) return 1;
    if (fib->frame->cancelled ||
        (deadline_ns != 0 && deadline_ns != UINT64_MAX && slime_monotonic_now_ns() >= deadline_ns)) {
        return -2;
    }
    if (len == 0) return 0;
    SOCKET sock = (SOCKET)(intptr_t)fd;
    st_iocp_op_t *op = (st_iocp_op_t *)calloc(1, sizeof(*op) + (len ? len : 1u));
    if (!op) {
        if (out_errno) *out_errno = ENOMEM;
        return -1;
    }
    if (is_write && len > 0) memcpy(op->data, user_buf, len);
    if (deadline_ns == 0) {
        size_t got = 0;
        int fb = win_io_owned_rw_fallback(sock, is_write, op->data, len, 0, &got, out_errno);
        if (fb == 0) {
            if (!is_write && got > 0) memcpy(user_buf, op->data, got);
            if (out_n) *out_n = got;
        }
        free(op);
        return fb;
    }

    slime_task_pool_t *pool = fib->pool;
    st_mutex_lock(&pool->io_mu);
    if (ensure_win_io_poller_locked(pool) && pool->io_driver == SLIME_IO_DRIVER_IOCP &&
        win_sock_bind_iocp(pool, sock) && win_timer_reserve_locked(pool, deadline_ns)) {
        atomic_init(&op->refs, 2);
        op->sock = sock;
        op->tid = fib->tid;
        op->pool = pool;
        win_op_link_locked(pool, op);

        WSABUF wbuf;
        wbuf.buf = (CHAR *)op->data;
        wbuf.len = (ULONG)(len > (size_t)ULONG_MAX ? ULONG_MAX : len);
        DWORD got = 0, flags = 0;
        int wrc = is_write ? WSASend(sock, &wbuf, 1, &got, 0, &op->ov, NULL)
                           : WSARecv(sock, &wbuf, 1, &got, &flags, &op->ov, NULL);
        if (wrc == SOCKET_ERROR) {
            int e = WSAGetLastError();
            if (e != WSA_IO_PENDING) {
                win_op_unlink_locked(pool, op);
                st_mutex_unlock(&pool->io_mu);
                if (e == WSAENOTSOCK || e == WSAEINVAL) {
                    size_t n = 0;
                    int fb = win_io_owned_rw_fallback(sock, is_write, op->data, len, deadline_ns, &n, out_errno);
                    if (fb == 0) {
                        if (!is_write && n > 0) memcpy(user_buf, op->data, n);
                        if (out_n) *out_n = n;
                    }
                    free(op);
                    return fb;
                }
                if (out_errno) *out_errno = (e == WSAECONNRESET) ? ECONNRESET : EIO;
                free(op);
                return -1;
            }
        }
        st_win_timer_t t;
        memset(&t, 0, sizeof(t));
        t.deadline_ns = deadline_ns;
        t.idx = SIZE_MAX;
        t.tid = fib->tid;
        atomic_init(&t.fired, 0);
        if (deadline_ns != UINT64_MAX) {
            bool earlier = !pool->io_timers_len || deadline_ns < pool->io_timers[0]->deadline_ns;
            win_timer_add_locked(pool, &t);
            if (earlier) win_io_interrupt_locked(pool);
        }
        while (!atomic_load_explicit(&op->done, memory_order_acquire)) {
            if (fib->frame->cancelled ||
                atomic_load_explicit(&op->fd_cancelled, memory_order_acquire) ||
                atomic_load_explicit(&t.fired, memory_order_acquire) ||
                (deadline_ns != UINT64_MAX && slime_monotonic_now_ns() >= deadline_ns)) {
                int rc = atomic_load_explicit(&op->fd_cancelled, memory_order_acquire) ? -3 : -2;
                atomic_store_explicit(&op->cancelled, 1, memory_order_release);
                op->tid = 0;
                win_timer_remove_locked(pool, &t);
                (void)CancelIoEx((HANDLE)sock, &op->ov);
                st_mutex_unlock(&pool->io_mu);
                iocp_op_unref(op);
                return rc;
            }
            st_mutex_unlock(&pool->io_mu);
            st_fiber_yield(fib);
            st_mutex_lock(&pool->io_mu);
        }
        win_timer_remove_locked(pool, &t);
        DWORD xfer = op->bytes;
        LONG ntst = op->nt_status;
        uint64_t enq = op->wake_enqueued_ns;
        st_mutex_unlock(&pool->io_mu);
        win_io_record_wake_latency(pool, enq);
        if (ntst == 0 || ntst == (LONG)0xC0000011L) {
            size_t n = (ntst == 0) ? (size_t)xfer : 0u;
            if (!is_write && n > 0) memcpy(user_buf, op->data, n);
            if (out_n) *out_n = n;
            iocp_op_unref(op);
            return 0;
        }
        if (out_errno) *out_errno = win_nt_status_to_errno(ntst);
        iocp_op_unref(op);
        return -1;
    }
    st_mutex_unlock(&pool->io_mu);
    size_t got = 0;
    int fb = win_io_owned_rw_fallback(sock, is_write, op->data, len, deadline_ns, &got, out_errno);
    if (fb == 0) {
        if (!is_write && got > 0) memcpy(user_buf, op->data, got);
        if (out_n) *out_n = got;
    }
    free(op);
    return fb;
}

int slime_task_io_read_owned(
    int fd, uint8_t *dst, size_t cap, uint64_t deadline_ns, size_t *out_n, int *out_errno) {
    return win_io_owned_rw(fd, false, dst, cap, deadline_ns, out_n, out_errno);
}

int slime_task_io_write_owned(
    int fd, const uint8_t *src, size_t len, uint64_t deadline_ns, size_t *out_n, int *out_errno) {
    return win_io_owned_rw(fd, true, (void *)src, len, deadline_ns, out_n, out_errno);
}
#else
static void st_io_notify_channel_deadline(slime_task_pool_t *pool) { (void)pool; }
const char *slime_task_pool_io_driver(slime_task_pool_t *pool) {
    (void)pool;
    return "none";
}
bool slime_task_pool_set_io_driver(slime_task_pool_t *pool, slime_io_driver_t driver) {
    (void)pool;
    (void)driver;
    return false;
}
void slime_task_cancel_fd(int fd) { (void)fd; }
int slime_task_io_read_owned(
    int fd, uint8_t *dst, size_t cap, uint64_t deadline_ns, size_t *out_n, int *out_errno) {
    (void)fd; (void)dst; (void)cap; (void)deadline_ns; (void)out_n; (void)out_errno;
    return 1;
}
int slime_task_io_write_owned(
    int fd, const uint8_t *src, size_t len, uint64_t deadline_ns, size_t *out_n, int *out_errno) {
    (void)fd; (void)src; (void)len; (void)deadline_ns; (void)out_n; (void)out_errno;
    return 1;
}
int slime_task_wait_fd(int fd, short events, uint64_t deadline_ns, short *out_revents) {
    (void)fd;
    (void)events;
    (void)deadline_ns;
    (void)out_revents;
    return 1;
}
int slime_task_wait_fd_closing(
    int fd, short events, uint64_t deadline_ns, short *out_revents, const void *closing) {
    (void)fd; (void)events; (void)deadline_ns; (void)out_revents; (void)closing;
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
int slime_task_wait_fds_closing(const int *fds, const short *events, short *out_revents,
                                size_t count, uint64_t deadline_ns, const void *closing) {
    (void)fds; (void)events; (void)out_revents; (void)count; (void)deadline_ns; (void)closing;
    return 1;
}
#endif
#endif

/* ---------------- Bounded cooperative blocking adapter ---------------- */
typedef struct st_blocking_job_t {
    _Atomic int refs;
    _Atomic uint8_t done;
    _Atomic uint8_t cancelled;
    bool queued;
    slime_blocking_fn fn;
    void *ctx;
    slime_blocking_destroy_fn destroy;
    int rc;
    slime_task_pool_t *pool;
    slime_task_id_t waiter_tid;
    st_mutex_t mu;
    st_cond_t cv;
    struct st_blocking_job_t *prev;
    struct st_blocking_job_t *next;
} st_blocking_job_t;

static void st_blocking_job_unref(st_blocking_job_t *job) {
    if (atomic_fetch_sub_explicit(&job->refs, 1, memory_order_acq_rel) == 1) {
        if (job->destroy) job->destroy(job->ctx);
        st_cond_destroy(&job->cv);
        st_mutex_destroy(&job->mu);
        free(job);
    }
}

static st_thread_ret_t ST_THREAD_CALL st_blocking_worker_main(void *arg) {
    slime_task_pool_t *pool = (slime_task_pool_t *)arg;
    for (;;) {
        st_mutex_lock(&pool->blk_mu);
        for (;;) {
            if (pool->blk_stop && !pool->blk_head) {
                st_mutex_unlock(&pool->blk_mu);
                return (st_thread_ret_t)0;
            }
            size_t adm_blk_cap = pool->max_admission > 1u ? (pool->max_admission - 1u) : 1u;
            bool room = pool->active_blocking < adm_blk_cap
                && (atomic_load_explicit(&pool->active_cpu_atomic, memory_order_seq_cst) + pool->active_blocking < pool->max_admission || pool->max_admission == 0);
            if (pool->blk_head && (pool->blk_stop || room)) break;
            st_cond_wait(&pool->blk_cv, &pool->blk_mu);
        }
        st_blocking_job_t *job = pool->blk_head;
        pool->blk_head = job->next;
        if (pool->blk_head) pool->blk_head->prev = NULL;
        else pool->blk_tail = NULL;
        job->prev = NULL;
        job->next = NULL;
        job->queued = false;
        pool->blk_queue_len--;
        pool->active_blocking++;
        st_mutex_unlock(&pool->blk_mu);

        int rc = -1;
        if (!atomic_load_explicit(&job->cancelled, memory_order_acquire)) {
            rc = job->fn(job->ctx);
        }
        st_mutex_lock(&job->mu);
        job->rc = rc;
        atomic_store_explicit(&job->done, 1, memory_order_release);
        slime_task_id_t tid = job->waiter_tid;
        st_cond_broadcast(&job->cv);
        st_mutex_unlock(&job->mu);
        if (tid != 0 && !atomic_load_explicit(&job->cancelled, memory_order_acquire)) {
            wake_task(pool, tid);
        }
        st_mutex_lock(&pool->blk_mu);
        pool->active_blocking--;
        if (pool->active_blocking == 0u && pool->blk_queue_len == 0u && !pool->blk_stop) {
            atomic_store_explicit(&pool->blk_engaged, 0u, memory_order_seq_cst);
        }
        st_cond_broadcast(&pool->blk_cv);
        st_mutex_unlock(&pool->blk_mu);
        st_blocking_job_unref(job);
    }
    return (st_thread_ret_t)0;
}

static void st_blocking_pool_shutdown(slime_task_pool_t *pool) {
    st_mutex_lock(&pool->blk_mu);
    pool->blk_stop = true;
    atomic_store_explicit(&pool->blk_engaged, 1u, memory_order_seq_cst);
    st_cond_broadcast(&pool->blk_cv);
    size_t n = pool->blk_helper_count;
    st_thread_t *threads = pool->blk_helpers;
    pool->blk_helpers = NULL;
    pool->blk_helper_count = 0;
    st_mutex_unlock(&pool->blk_mu);
    for (size_t i = 0; i < n; i++) {
        st_thread_join(threads[i]);
    }
    free(threads);
    while (pool->blk_head) {
        st_blocking_job_t *job = pool->blk_head;
        pool->blk_head = job->next;
        st_blocking_job_unref(job);
    }
    pool->blk_tail = NULL;
    pool->blk_queue_len = 0;
}

static bool st_blocking_unlink_locked(slime_task_pool_t *pool, st_blocking_job_t *job) {
    if (!job->queued) return false;
    if (job->prev) job->prev->next = job->next;
    else if (pool->blk_head == job) pool->blk_head = job->next;
    if (job->next) job->next->prev = job->prev;
    else if (pool->blk_tail == job) pool->blk_tail = job->prev;
    job->prev = NULL;
    job->next = NULL;
    job->queued = false;
    if (pool->blk_queue_len > 0) pool->blk_queue_len--;
    if (pool->active_blocking == 0u && pool->blk_queue_len == 0u && !pool->blk_stop) {
        atomic_store_explicit(&pool->blk_engaged, 0u, memory_order_seq_cst);
    }
    return true;
}

bool slime_task_pool_configure_admission(
    slime_task_pool_t *pool, size_t max_admission, size_t max_helpers, size_t max_queue) {
    if (!pool) return false;
    st_mutex_lock(&pool->blk_mu);
    if (max_admission > 0) pool->max_admission = max_admission;
    if (max_helpers > 0) {
        if (pool->blk_helper_count > max_helpers) {
            st_mutex_unlock(&pool->blk_mu);
            return false;
        }
        pool->blk_helper_cap = max_helpers;
    }
    if (max_queue > 0) pool->blk_queue_cap = max_queue;
    st_cond_broadcast(&pool->blk_cv);
    st_mutex_unlock(&pool->blk_mu);
    return true;
}

void slime_task_pool_get_stats(slime_task_pool_t *pool, slime_task_pool_stats_t *out) {
    if (!pool || !out) return;
    memset(out, 0, sizeof(*out));
    out->cpu_workers = pool->deterministic ? 0 : pool->num_workers;
    st_mutex_lock(&pool->blk_mu);
    out->helper_count = pool->blk_helper_count;
    out->helper_cap = pool->blk_helper_cap;
    out->blocking_queue_len = pool->blk_queue_len;
    out->blocking_queue_cap = pool->blk_queue_cap;
    out->active_blocking = pool->active_blocking;
    out->max_admission = pool->max_admission;
    st_mutex_unlock(&pool->blk_mu);
    out->parked_count = slime_task_pool_parked_count(pool);
    out->approx_bytes = slime_task_pool_approx_bytes(pool);
    size_t ready = atomic_load_explicit(&pool->ready_count, memory_order_relaxed);
    size_t running = atomic_load_explicit(&pool->running_count, memory_order_relaxed);
    size_t waiting_permit = atomic_load_explicit(&pool->waiting_permit_count, memory_order_relaxed);
    out->ready_count = ready;
    out->running_count = running;
    out->runnable_count = ready + running + waiting_permit;
    out->live_tasks = out->runnable_count + out->parked_count;
    size_t stack_res = atomic_load_explicit(&pool->reserved_stack_bytes, memory_order_relaxed);
    out->reserved_bytes = out->approx_bytes + stack_res;
    size_t stack_committed = 0;
#if ST_HAS_FIBERS && (defined(__APPLE__) || defined(__linux__))
    st_mutex_lock(&pool->mu);
    for (size_t i = 0; i < pool->slots_cap; i++) {
        for (st_task_entry_t *e = pool->slots[i]; e; e = e->slot_next) {
            if (e->fiber && atomic_load_explicit(&e->status, memory_order_acquire) != ST_RUNNING) {
                stack_committed += st_fiber_resident_bytes(e->fiber);
            }
        }
    }
    st_mutex_unlock(&pool->mu);
    for (size_t i = 0; i < pool->num_workers; i++) {
        st_queue_t *q = &pool->queues[i];
        st_fiber_t *sp = atomic_exchange_explicit(&q->spare_fiber, NULL, memory_order_acquire);
        if (sp) {
            atomic_fetch_sub_explicit(&pool->fiber_cache_count, 1, memory_order_relaxed);
            stack_committed += st_fiber_resident_bytes(sp);
            st_fiber_release(pool, i, sp);
        }
        st_mutex_lock(&q->mu);
        for (size_t j = 0; j < q->extra_fibers_len; j++) {
            stack_committed += st_fiber_resident_bytes(q->extra_fibers[j]);
        }
        st_mutex_unlock(&q->mu);
    }
#endif
    out->committed_bytes = out->approx_bytes + stack_committed;
    out->fiber_cache_count = atomic_load_explicit(&pool->fiber_cache_count, memory_order_relaxed);
    out->fiber_cache_cap = atomic_load_explicit(&pool->fiber_cache_cap, memory_order_relaxed);
    out->stack_bytes = pool->fiber_stack_bytes ? pool->fiber_stack_bytes : (256u * 1024u);
#if ST_HAS_FIBERS && (defined(__APPLE__) || defined(__linux__))
    out->reactor_wake_count = atomic_load_explicit(&pool->reactor_wake_count, memory_order_relaxed);
    out->last_wake_latency_ns = atomic_load_explicit(&pool->last_wake_latency_ns, memory_order_relaxed);
    out->max_wake_latency_ns = atomic_load_explicit(&pool->max_wake_latency_ns, memory_order_relaxed);
    st_mutex_lock(&pool->io_mu);
    out->io_driver = pool->deterministic ? "none" : st_io_driver_name(pool->io_driver);
    st_mutex_unlock(&pool->io_mu);
#elif ST_HAS_FIBERS && defined(_WIN32)
    out->reactor_wake_count = atomic_load_explicit(&pool->reactor_wake_count, memory_order_relaxed);
    out->last_wake_latency_ns = atomic_load_explicit(&pool->last_wake_latency_ns, memory_order_relaxed);
    out->max_wake_latency_ns = atomic_load_explicit(&pool->max_wake_latency_ns, memory_order_relaxed);
    st_mutex_lock(&pool->io_mu);
    out->io_driver = pool->deterministic ? "none" : st_win_io_driver_name(pool->io_driver);
    st_mutex_unlock(&pool->io_mu);
#else
    out->io_driver = slime_task_pool_io_driver(pool);
#endif
}

int slime_task_run_blocking(
    slime_task_pool_t *pool,
    slime_blocking_fn fn,
    void *ctx,
    slime_blocking_destroy_fn destroy,
    uint64_t deadline_ns,
    int *out_rc) {
    if (!pool || !fn) {
        if (destroy) destroy(ctx);
        return -1;
    }
    if (deadline_ns != UINT64_MAX && slime_monotonic_now_ns() >= deadline_ns) {
        if (destroy) destroy(ctx);
        return -2;
    }
#if ST_HAS_FIBERS
    st_fiber_t *fib = st_get_cur_fiber();
    bool on_fiber = fib && fib->pool == pool && !pool->deterministic;
    if (on_fiber && fib->frame->cancelled) {
        if (destroy) destroy(ctx);
        return -2;
    }
#else
    bool on_fiber = false;
#endif
    st_blocking_job_t *job = (st_blocking_job_t *)calloc(1, sizeof(*job));
    if (!job) {
        if (destroy) destroy(ctx);
        return -1;
    }
    atomic_init(&job->refs, 2);
    atomic_init(&job->done, 0);
    atomic_init(&job->cancelled, 0);
    job->fn = fn;
    job->ctx = ctx;
    job->destroy = destroy;
    job->pool = pool;
#if ST_HAS_FIBERS
    job->waiter_tid = on_fiber ? fib->tid : 0;
#endif
    st_mutex_init(&job->mu);
    st_cond_init(&job->cv);

    st_mutex_lock(&pool->blk_mu);
    if (pool->blk_stop || pool->blk_queue_len >= pool->blk_queue_cap) {
        int err = pool->blk_stop ? -1 : -3;
        st_mutex_unlock(&pool->blk_mu);
        st_cond_destroy(&job->cv);
        st_mutex_destroy(&job->mu);
        if (destroy) destroy(ctx);
        free(job);
        return err;
    }
    atomic_store_explicit(&pool->blk_engaged, 1u, memory_order_seq_cst);
    job->queued = true;
    job->prev = pool->blk_tail;
    if (pool->blk_tail) pool->blk_tail->next = job;
    else pool->blk_head = job;
    pool->blk_tail = job;
    pool->blk_queue_len++;
    size_t want = pool->blk_queue_len + pool->active_blocking;
    size_t adm_cap = pool->max_admission > 1u ? (pool->max_admission - 1u) : 1u;
    size_t eff_cap = pool->blk_helper_cap < adm_cap ? pool->blk_helper_cap : adm_cap;
    if (eff_cap == 0) eff_cap = 1u;
    if (pool->blk_helper_count < eff_cap && pool->blk_helper_count < want) {
        st_thread_t *grown = (st_thread_t *)realloc(
            pool->blk_helpers, (pool->blk_helper_count + 1u) * sizeof(st_thread_t));
        if (grown) {
            pool->blk_helpers = grown;
            if (st_thread_start(&pool->blk_helpers[pool->blk_helper_count], st_blocking_worker_main, pool)) {
                pool->blk_helper_count++;
            }
        }
    }
    if (pool->blk_helper_count == 0) {
        (void)st_blocking_unlink_locked(pool, job);
        if (pool->active_blocking == 0u && pool->blk_queue_len == 0u && !pool->blk_stop) {
            atomic_store_explicit(&pool->blk_engaged, 0u, memory_order_seq_cst);
        }
        st_mutex_unlock(&pool->blk_mu);
        st_cond_destroy(&job->cv);
        st_mutex_destroy(&job->mu);
        if (destroy) destroy(ctx);
        free(job);
        return -1;
    }
    st_cond_signal(&pool->blk_cv);
    st_mutex_unlock(&pool->blk_mu);

#if ST_HAS_FIBERS
    if (on_fiber) {
#if (defined(__APPLE__) || defined(__linux__))
        st_io_wait_t timer = {
            .arm_base = NULL, .arm_count = 0, .deadline_ns = deadline_ns,
            .wake_enqueued_ns = 0, .timer = SIZE_MAX, .tid = fib->tid, .result = 1, .revents = 0
        };
        bool timer_armed = false;
        if (deadline_ns != UINT64_MAX) {
            st_mutex_lock(&pool->io_mu);
            if (io_reserve_timer(pool, deadline_ns) && ensure_io_poller_locked(pool)) {
                bool earlier = !pool->io_timers_len || deadline_ns < pool->io_timers[0]->deadline_ns;
                io_timer_fix(pool, pool->io_timers_len++, &timer);
                timer_armed = true;
                if (earlier) io_interrupt(pool->io_wake_wr);
            }
            st_mutex_unlock(&pool->io_mu);
        }
#elif defined(_WIN32)
        st_win_timer_t win_timer;
        memset(&win_timer, 0, sizeof(win_timer));
        win_timer.deadline_ns = deadline_ns;
        win_timer.idx = SIZE_MAX;
        win_timer.tid = fib->tid;
        atomic_init(&win_timer.fired, 0);
        bool win_timer_armed = false;
        if (deadline_ns != UINT64_MAX) {
            st_mutex_lock(&pool->io_mu);
            if (win_timer_reserve_locked(pool, deadline_ns) && ensure_win_io_poller_locked(pool)) {
                bool earlier = !pool->io_timers_len || deadline_ns < pool->io_timers[0]->deadline_ns;
                win_timer_add_locked(pool, &win_timer);
                win_timer_armed = true;
                if (earlier) win_io_interrupt_locked(pool);
            }
            st_mutex_unlock(&pool->io_mu);
        }
#endif
        while (!atomic_load_explicit(&job->done, memory_order_acquire)) {
            bool expired = deadline_ns != UINT64_MAX && slime_monotonic_now_ns() >= deadline_ns;
            if (fib->frame->cancelled || expired) {
                atomic_store_explicit(&job->cancelled, 1, memory_order_release);
#if (defined(__APPLE__) || defined(__linux__))
                if (timer_armed) {
                    st_mutex_lock(&pool->io_mu);
                    if (timer.timer != SIZE_MAX) io_finish_locked(pool, NULL, &timer, -2, 0);
                    st_mutex_unlock(&pool->io_mu);
                }
#elif defined(_WIN32)
                if (win_timer_armed) {
                    st_mutex_lock(&pool->io_mu);
                    win_timer_remove_locked(pool, &win_timer);
                    st_mutex_unlock(&pool->io_mu);
                }
#endif
                st_mutex_lock(&pool->blk_mu);
                bool unlinked = st_blocking_unlink_locked(pool, job);
                st_mutex_unlock(&pool->blk_mu);
                if (unlinked) st_blocking_job_unref(job);
                st_blocking_job_unref(job);
                return -2;
            }
            SLIME_REC_TLS_FLUSH();
#if defined(_WIN32) || defined(ST_SANITIZER_TSAN) || defined(ST_SANITIZER_ASAN)
            st_fiber_yield(fib);
#else
            st_fiber_swap(&fib->ctx, &fib->worker_ctx);
#endif
        }
#if (defined(__APPLE__) || defined(__linux__))
        if (timer_armed) {
            st_mutex_lock(&pool->io_mu);
            if (timer.timer != SIZE_MAX) io_finish_locked(pool, NULL, &timer, 0, 0);
            st_mutex_unlock(&pool->io_mu);
        }
#elif defined(_WIN32)
        if (win_timer_armed) {
            st_mutex_lock(&pool->io_mu);
            win_timer_remove_locked(pool, &win_timer);
            st_mutex_unlock(&pool->io_mu);
        }
#endif
        if (out_rc) *out_rc = job->rc;
        st_blocking_job_unref(job);
        return 0;
    }
#endif

    st_mutex_lock(&job->mu);
    while (!atomic_load_explicit(&job->done, memory_order_acquire)) {
        if (deadline_ns == UINT64_MAX) {
            st_cond_wait(&job->cv, &job->mu);
        } else {
            uint64_t now = slime_monotonic_now_ns();
            if (now >= deadline_ns) {
                atomic_store_explicit(&job->cancelled, 1, memory_order_release);
                st_mutex_unlock(&job->mu);
                st_mutex_lock(&pool->blk_mu);
                bool unlinked = st_blocking_unlink_locked(pool, job);
                st_mutex_unlock(&pool->blk_mu);
                if (unlinked) st_blocking_job_unref(job);
                st_blocking_job_unref(job);
                return -2;
            }
            st_cond_wait_ns(&job->cv, &job->mu, deadline_ns - now);
        }
    }
    int rc = job->rc;
    st_mutex_unlock(&job->mu);
    if (out_rc) *out_rc = rc;
    st_blocking_job_unref(job);
    return 0;
}

#ifdef _WIN32
static SRWLOCK g_shared_blk_mu = SRWLOCK_INIT;
static void st_shared_blk_lock(void) { AcquireSRWLockExclusive(&g_shared_blk_mu); }
static void st_shared_blk_unlock(void) { ReleaseSRWLockExclusive(&g_shared_blk_mu); }
#else
static st_mutex_t g_shared_blk_mu = PTHREAD_MUTEX_INITIALIZER;
static void st_shared_blk_lock(void) { st_mutex_lock(&g_shared_blk_mu); }
static void st_shared_blk_unlock(void) { st_mutex_unlock(&g_shared_blk_mu); }
#endif
static slime_task_pool_t *g_shared_blk_pool = NULL;

static void st_shared_blocking_pool_cleanup(void) {
    slime_task_pool_t *p = g_shared_blk_pool;
    g_shared_blk_pool = NULL;
    if (p) slime_task_pool_destroy(p);
}

static slime_task_pool_t *st_shared_blocking_pool(void) {
    st_shared_blk_lock();
    slime_task_pool_t *p = g_shared_blk_pool;
    if (!p) {
        p = slime_task_pool_create(0, NULL, NULL);
        if (p) {
            g_shared_blk_pool = p;
            (void)atexit(st_shared_blocking_pool_cleanup);
        }
    }
    st_shared_blk_unlock();
    return p;
}

int slime_task_run_blocking_current(
    slime_blocking_fn fn,
    void *ctx,
    slime_blocking_destroy_fn destroy,
    uint64_t deadline_ns,
    int *out_rc) {
#if ST_HAS_FIBERS
    st_fiber_t *fib = st_get_cur_fiber();
    if (fib && fib->pool && !fib->pool->deterministic) {
        return slime_task_run_blocking(fib->pool, fn, ctx, destroy, deadline_ns, out_rc);
    }
#endif
    return slime_task_run_blocking(st_shared_blocking_pool(), fn, ctx, destroy, deadline_ns, out_rc);
}
