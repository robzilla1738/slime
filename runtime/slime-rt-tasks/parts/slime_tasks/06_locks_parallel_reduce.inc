
/* Fair FIFO ticket lock */
typedef struct st_lock_waiter_t {
    slime_task_id_t task_id;
    uint64_t ticket;
} st_lock_waiter_t;

struct slime_lock_t {
    slime_task_pool_t *pool;
    slime_sync_id_t id;
    const char *label;
    st_mutex_t mu;
    st_cond_t available;
    slime_task_id_t owner;
    bool external_owner;
    st_thread_id_t owner_thread;
    uint64_t owner_ticket;
    uint64_t next_ticket;
    st_lock_waiter_t *waiters;
    size_t wlen;
    size_t wcap;
    uint64_t mcr_seq, mcr_ls;
    uint32_t mcr_lc;
};

slime_lock_t *slime_lock_create(slime_task_pool_t *pool, const char *label) {
    if (!pool) {
        return NULL;
    }
    slime_lock_t *l = (slime_lock_t *)calloc(1, sizeof(slime_lock_t));
    if (!l) {
        return NULL;
    }
    l->pool = pool;
    st_mutex_lock(&pool->mu);
    l->id = ++pool->next_sync_id;
    st_mutex_unlock(&pool->mu);
    l->label = label ? label : "lock";
    st_mutex_init(&l->mu);
    st_cond_init(&l->available);
    return l;
}

void slime_lock_destroy(slime_lock_t *lock) {
    if (!lock) {
        return;
    }
    if (lock->pool) {
        st_mutex_lock(&lock->pool->mu);
        for (size_t i = 0; i < lock->pool->slots_cap; i++) {
            for (st_task_entry_t *e = lock->pool->slots[i]; e; e = e->slot_next) {
                if (e->waiting_lock == lock) e->waiting_lock = NULL;
            }
        }
        st_mutex_unlock(&lock->pool->mu);
    }
    st_cond_destroy(&lock->available);
    free(lock->waiters);
    st_mutex_destroy(&lock->mu);
    free(lock);
}

static void lock_remove_waiter(slime_lock_t *lock, slime_task_id_t tid) {
    slime_task_id_t next_waiter = 0;
    st_mutex_lock(&lock->mu);
    bool was_front = (lock->wlen > 0 && lock->waiters[0].task_id == tid);
    for (size_t i = 0; i < lock->wlen; ) {
        if (lock->waiters[i].task_id == tid) {
            memmove(
                lock->waiters + i,
                lock->waiters + i + 1,
                (lock->wlen - i - 1) * sizeof(st_lock_waiter_t));
            lock->wlen--;
        } else {
            i++;
        }
    }
    if (was_front && lock->owner == 0 && lock->wlen > 0) {
        next_waiter = lock->waiters[0].task_id;
        st_cond_broadcast(&lock->available);
    }
    st_mutex_unlock(&lock->mu);
    if (next_waiter != 0) {
        wake_task(lock->pool, next_waiter);
    }
}

typedef enum { ST_LOCK_ACQUIRED, ST_LOCK_PENDING, ST_LOCK_FAILED } st_lock_poll_t;
typedef enum { ST_LOCK_POLL, ST_LOCK_FIBER, ST_LOCK_THREAD } st_lock_caller_t;

static st_lock_poll_t lock_poll(slime_lock_t *lock, slime_task_id_t task_id, st_lock_caller_t caller) {
    uint64_t ticket = 0;
    bool got = false;
    st_mutex_lock(&lock->mu);
    /* A blocking caller cannot release its own lock while suspended. Fibers
     * can migrate, so only synchronous callers use the OS thread identity.
     * Explicit polls still record cycles for the deterministic driver. */
    if ((caller == ST_LOCK_FIBER && lock->owner == task_id) ||
        (caller == ST_LOCK_THREAD && lock->external_owner && st_current_id_is(lock->owner_thread))) {
        st_mutex_unlock(&lock->mu);
        return ST_LOCK_FAILED;
    }
    if (lock->owner == 0 && lock->wlen == 0) {
        ticket = lock->next_ticket++;
        lock->owner = task_id;
        lock->owner_ticket = ticket;
        got = true;
    } else if (lock->owner == 0 && lock->wlen > 0 && lock->waiters[0].task_id == task_id) {
        ticket = lock->waiters[0].ticket;
        memmove(lock->waiters, lock->waiters + 1, (lock->wlen - 1) * sizeof(st_lock_waiter_t));
        lock->wlen--;
        lock->owner = task_id;
        lock->owner_ticket = ticket;
        got = true;
    } else {
        bool exists = false;
        for (size_t i = 0; i < lock->wlen; i++) {
            if (lock->waiters[i].task_id == task_id) {
                exists = true;
                break;
            }
        }
        if (!exists) {
            if (lock->wlen == lock->wcap) {
                size_t nc = lock->wcap == 0 ? 8 : lock->wcap * 2;
                st_lock_waiter_t *nw =
                    (st_lock_waiter_t *)realloc(lock->waiters, nc * sizeof(st_lock_waiter_t));
                if (!nw) {
                    st_mutex_unlock(&lock->mu);
                    return ST_LOCK_FAILED;
                }
                lock->waiters = nw;
                lock->wcap = nc;
            }
            lock->waiters[lock->wlen].task_id = task_id;
            lock->waiters[lock->wlen].ticket = lock->next_ticket++;
            lock->wlen++;
        }
    }
    if (got && caller == ST_LOCK_THREAD) {
        lock->external_owner = true;
        lock->owner_thread = st_thread_id();
    }
    if (got) {
        mcr_emit(lock->pool, &lock->mcr_seq, &lock->mcr_lc, &lock->mcr_ls,
            (uint32_t)task_id, (uint32_t)lock->id, 10u, 1u, 0u, 0u, ticket);
    }
    /* Strict lock order lock->mu -> pool->mu prevents stale wait edges. */
    st_mutex_lock(&lock->pool->mu);
    st_task_entry_t *e = slot_get_locked(lock->pool, task_id);
    if (got) {
        if (e && e->waiting_lock == lock) {
            e->waiting_lock = NULL;
        }
        wg_clear_wait_locked(lock->pool, task_id);
        wg_add_holder_locked(lock->pool, lock->id, task_id);
    } else {
        if (e) {
            e->waiting_lock = lock;
        }
        wg_set_wait_locked(lock->pool, task_id, lock->id, lock->label);
    }
    st_mutex_unlock(&lock->pool->mu);
    st_mutex_unlock(&lock->mu);

    if (got) {
        slime_runtime_event_t ev;
        ev.kind = SLIME_EV_LOCK_ACQUIRE;
        ev.task_id = task_id;
        ev.sync_id = lock->id;
        ev.resource_slot = 0;
        ev.seq = ticket;
        ev.label = lock->label;
        emit_event(lock->pool, ev);
    }
    return got ? ST_LOCK_ACQUIRED : ST_LOCK_PENDING;
}

bool slime_lock_poll_acquire(slime_lock_t *lock, slime_task_id_t task_id) {
    if (!lock || !task_id) return false;
    st_lock_poll_t result = lock_poll(lock, task_id, ST_LOCK_POLL);
    if (result == ST_LOCK_FAILED) wake_task(lock->pool, task_id);
    return result == ST_LOCK_ACQUIRED;
}

slime_task_id_t slime_lock_acquire_blocking(slime_lock_t *lock) {
    if (!lock) return 0;
#if ST_HAS_FIBERS
    st_fiber_t *fib = st_get_cur_fiber();
    if (fib && fib->pool == lock->pool) {
        while (!fib->frame->cancelled) {
            st_lock_poll_t result = lock_poll(lock, fib->tid, ST_LOCK_FIBER);
            if (result == ST_LOCK_ACQUIRED) return fib->tid;
            if (result == ST_LOCK_FAILED) return 0;
            fib->internal_wait = "Lock.acquire";
            st_fiber_yield(fib);
            fib->internal_wait = NULL;
        }
        /* Retirement removes this task from the FIFO before join returns. */
        return 0;
    }
#endif
    /* An external caller must never borrow a live task's ID. The wait graph
     * and the FIFO handoff both use it to identify the next owner. */
    st_mutex_lock(&lock->pool->mu);
    slime_task_id_t id = lock->pool->next_task_id == UINT64_MAX ? 0 : ++lock->pool->next_task_id;
    st_mutex_unlock(&lock->pool->mu);
    if (!id) return 0;
    for (;;) {
        st_lock_poll_t result = lock_poll(lock, id, ST_LOCK_THREAD);
        if (result == ST_LOCK_ACQUIRED) return id;
        if (result == ST_LOCK_FAILED) return 0;
        st_mutex_lock(&lock->mu);
        while (lock->owner || (lock->wlen && lock->waiters[0].task_id != id)) {
            st_cond_wait(&lock->available, &lock->mu);
        }
        st_mutex_unlock(&lock->mu);
    }
}

bool slime_lock_release(slime_lock_t *lock, slime_task_id_t task_id) {
    if (!lock || !task_id) {
        return false;
    }
    uint64_t released_ticket = 0;
    slime_task_id_t next_waiter = 0;
    SLIME_REC_TLS_FLUSH();
    st_mutex_lock(&lock->mu);
    if (lock->owner != task_id) {
        st_mutex_unlock(&lock->mu);
        return false;
    }
    released_ticket = lock->owner_ticket;
    lock->owner = 0;
    lock->external_owner = false;
    mcr_emit(lock->pool, &lock->mcr_seq, &lock->mcr_lc, &lock->mcr_ls,
        (uint32_t)task_id, (uint32_t)lock->id, 11u, 1u, 0u, 0u, released_ticket);
    if (lock->wlen > 0) {
        next_waiter = lock->waiters[0].task_id;
        st_cond_broadcast(&lock->available);
    }
    st_mutex_lock(&lock->pool->mu);
    wg_remove_holder_locked(lock->pool, lock->id, task_id);
    st_mutex_unlock(&lock->pool->mu);
    st_mutex_unlock(&lock->mu);

    slime_runtime_event_t ev;
    ev.kind = SLIME_EV_LOCK_RELEASE;
    ev.task_id = task_id;
    ev.sync_id = lock->id;
    ev.resource_slot = 0;
    ev.seq = released_ticket;
    ev.label = lock->label;
    emit_event(lock->pool, ev);

    if (next_waiter != 0) {
        wake_task(lock->pool, next_waiter);
    }
    return true;
}

/* Deterministic fixed-arity binary chunk-tree parallel reduction */
#define ST_PAR_TARGET_CHUNKS 256u

#ifdef _WIN32
typedef volatile LONG64 st_atomic_idx_t;
static inline void st_atomic_idx_init(st_atomic_idx_t *p) { *p = 0; }
static inline size_t st_atomic_idx_next(st_atomic_idx_t *p) {
    return (size_t)InterlockedExchangeAdd64(p, 1);
}
#else
typedef _Atomic size_t st_atomic_idx_t;
static inline void st_atomic_idx_init(st_atomic_idx_t *p) { atomic_init(p, 0); }
static inline size_t st_atomic_idx_next(st_atomic_idx_t *p) {
    return atomic_fetch_add_explicit(p, 1, memory_order_relaxed);
}
#endif

static size_t st_resolve_leaf_size(size_t len, size_t leaf_size) {
    if (leaf_size > 0) {
        return leaf_size;
    }
    return len / ST_PAR_TARGET_CHUNKS + (len % ST_PAR_TARGET_CHUNKS != 0 ? 1u : 0u);
}

#ifdef __linux__
static bool st_read_first_line(const char *path, char *buf, size_t buf_sz) {
    FILE *f = fopen(path, "r");
    if (!f) {
        return false;
    }
    bool ok = fgets(buf, (int)buf_sz, f) != NULL;
    fclose(f);
    return ok;
}

static size_t st_quota_to_cpus(long long quota, long long period) {
    if (quota <= 0 || period <= 0) {
        return 0;
    }
    uint64_t q = (uint64_t)quota;
    uint64_t p = (uint64_t)period;
    size_t cpus = (size_t)(q / p + (q % p != 0 ? 1u : 0u));
    return cpus > 0 ? cpus : 1u;
}

static size_t st_cgroup_cpu_limit(void) {
    size_t limit = 0;
    char line[512];
    char cg_rel[400] = "";
    bool has_v2 = false;
    FILE *f = fopen("/proc/self/cgroup", "r");
    if (f) {
        while (fgets(line, (int)sizeof(line), f)) {
            if (strncmp(line, "0::/", 4) == 0) {
                has_v2 = true;
                size_t len = strcspn(line + 3, "\r\n");
                if (len < sizeof(cg_rel)) {
                    memcpy(cg_rel, line + 3, len);
                    cg_rel[len] = '\0';
                }
                break;
            }
        }
        fclose(f);
    }
    if (has_v2) {
        const char *root = "/sys/fs/cgroup";
        size_t root_len = strlen(root);
        char dir[512];
        int n = (cg_rel[0] == '\0' || strcmp(cg_rel, "/") == 0)
            ? snprintf(dir, sizeof(dir), "%s", root)
            : snprintf(dir, sizeof(dir), "%s%s", root, cg_rel);
        if (n > 0 && (size_t)n < sizeof(dir)) {
            for (;;) {
                char path[544];
                int pn = snprintf(path, sizeof(path), "%s/cpu.max", dir);
                if (pn > 0 && (size_t)pn < sizeof(path) && st_read_first_line(path, line, sizeof(line))) {
                    long long quota = 0, period = 0;
                    if (sscanf(line, "%lld %lld", &quota, &period) == 2) {
                        size_t cpus = st_quota_to_cpus(quota, period);
                        if (cpus > 0 && (limit == 0 || cpus < limit)) {
                            limit = cpus;
                        }
                    }
                }
                if (strlen(dir) <= root_len) {
                    break;
                }
                char *slash = strrchr(dir, '/');
                if (!slash || (size_t)(slash - dir) < root_len) {
                    break;
                }
                *slash = '\0';
            }
        }
        if (limit > 0) {
            return limit;
        }
    }
    char qbuf[64], pbuf[64];
    if (st_read_first_line("/sys/fs/cgroup/cpu/cpu.cfs_quota_us", qbuf, sizeof(qbuf))
        && st_read_first_line("/sys/fs/cgroup/cpu/cpu.cfs_period_us", pbuf, sizeof(pbuf))) {
        long long quota = 0, period = 0;
        if (sscanf(qbuf, "%lld", &quota) == 1 && sscanf(pbuf, "%lld", &period) == 1) {
            return st_quota_to_cpus(quota, period);
        }
    }
    return 0;
}
#endif

static size_t st_detect_hw_threads(void) {
#ifdef _WIN32
    SYSTEM_INFO si;
    GetSystemInfo(&si);
    return si.dwNumberOfProcessors > 0 ? (size_t)si.dwNumberOfProcessors : 1u;
#elif defined(__linux__)
    size_t count = 0;
    cpu_set_t set;
    CPU_ZERO(&set);
    if (sched_getaffinity(0, sizeof(set), &set) == 0) {
        int c = CPU_COUNT(&set);
        if (c > 0) {
            count = (size_t)c;
        }
    }
    if (count == 0) {
        long n = sysconf(_SC_NPROCESSORS_ONLN);
        count = n > 0 ? (size_t)n : 1u;
    }
    size_t cg = st_cgroup_cpu_limit();
    if (cg > 0 && cg < count) {
        count = cg;
    }
    return count > 0 ? count : 1u;
#else
    long n = sysconf(_SC_NPROCESSORS_ONLN);
    return n > 0 ? (size_t)n : 1u;
#endif
}
