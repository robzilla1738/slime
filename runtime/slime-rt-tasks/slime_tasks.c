#ifndef _WIN32
#define _POSIX_C_SOURCE 200809L
#endif

#include "slime_tasks.h"

#include <stdlib.h>
#include <string.h>

/* Portable mutex/cond/thread wrapper (POSIX pthreads + Win32). */
#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#include <windows.h>

typedef CRITICAL_SECTION st_mutex_t;
typedef CONDITION_VARIABLE st_cond_t;
typedef HANDLE st_thread_t;
typedef DWORD st_thread_ret_t;
#define ST_THREAD_CALL WINAPI

static void st_mutex_init(st_mutex_t *m) { InitializeCriticalSection(m); }
static void st_mutex_destroy(st_mutex_t *m) { DeleteCriticalSection(m); }
static void st_mutex_lock(st_mutex_t *m) { EnterCriticalSection(m); }
static void st_mutex_unlock(st_mutex_t *m) { LeaveCriticalSection(m); }
static void st_cond_init(st_cond_t *c) { InitializeConditionVariable(c); }
static void st_cond_destroy(st_cond_t *c) { (void)c; }
static void st_cond_broadcast(st_cond_t *c) { WakeAllConditionVariable(c); }
static void st_cond_wait_ms(st_cond_t *c, st_mutex_t *m, DWORD ms) {
    SleepConditionVariableCS(c, m, ms);
}
static bool st_thread_start(st_thread_t *t, st_thread_ret_t (ST_THREAD_CALL *fn)(void *), void *arg) {
    *t = CreateThread(NULL, 0, fn, arg, 0, NULL);
    return *t != NULL;
}
static void st_thread_join(st_thread_t t) {
    WaitForSingleObject(t, INFINITE);
    CloseHandle(t);
}
#else
#include <pthread.h>
#include <time.h>

typedef pthread_mutex_t st_mutex_t;
typedef pthread_cond_t st_cond_t;
typedef pthread_t st_thread_t;
typedef void *st_thread_ret_t;
#define ST_THREAD_CALL

static void st_mutex_init(st_mutex_t *m) { pthread_mutex_init(m, NULL); }
static void st_mutex_destroy(st_mutex_t *m) { pthread_mutex_destroy(m); }
static void st_mutex_lock(st_mutex_t *m) { pthread_mutex_lock(m); }
static void st_mutex_unlock(st_mutex_t *m) { pthread_mutex_unlock(m); }
static void st_cond_init(st_cond_t *c) { pthread_cond_init(c, NULL); }
static void st_cond_destroy(st_cond_t *c) { pthread_cond_destroy(c); }
static void st_cond_broadcast(st_cond_t *c) { pthread_cond_broadcast(c); }
static void st_cond_wait_ms(st_cond_t *c, st_mutex_t *m, unsigned long ms) {
    struct timespec ts;
    clock_gettime(CLOCK_REALTIME, &ts);
    ts.tv_sec += (time_t)(ms / 1000UL);
    ts.tv_nsec += (long)((ms % 1000UL) * 1000000UL);
    if (ts.tv_nsec >= 1000000000L) {
        ts.tv_sec += 1;
        ts.tv_nsec -= 1000000000L;
    }
    (void)pthread_cond_timedwait(c, m, &ts);
}
static bool st_thread_start(st_thread_t *t, st_thread_ret_t (ST_THREAD_CALL *fn)(void *), void *arg) {
    return pthread_create(t, NULL, fn, arg) == 0;
}
static void st_thread_join(st_thread_t t) { (void)pthread_join(t, NULL); }
#endif

typedef enum st_task_status_t {
    ST_READY = 0,
    ST_RUNNING = 1,
    ST_PARKED = 2,
    ST_DONE = 3,
    ST_CANCELLED = 4,
    ST_TRAPPED = 5
} st_task_status_t;

typedef struct st_task_entry_t {
    slime_task_id_t id;
    slime_task_scope_t *scope;
    st_task_status_t status;
    uint8_t woken;
    slime_lock_t *waiting_lock;
    slime_chan_t *waiting_chan;
    slime_task_frame_t frame;
    slime_task_step_fn step;
    void *task_ctx;
} st_task_entry_t;

typedef struct st_queue_t {
    st_mutex_t mu;
    slime_task_id_t *ids;
    size_t head;
    size_t len;
    size_t cap;
} st_queue_t;

typedef struct st_wait_edge_t {
    slime_task_id_t task_id;
    slime_sync_id_t resource_id;
    const char *label;
} st_wait_edge_t;

typedef struct st_holder_t {
    slime_sync_id_t resource_id;
    slime_task_id_t holder_id;
} st_holder_t;

struct slime_task_scope_t {
    slime_task_pool_t *pool;
    size_t remaining;
    bool cancelled;
    bool has_trap;
    slime_task_id_t trap_task;
    const char *trap_msg;
    slime_task_id_t *tasks;
    size_t tasks_len;
    size_t tasks_cap;
};

struct slime_task_pool_t {
    bool deterministic;
    bool shutdown;
    size_t num_workers;
    st_thread_t *workers;
    st_queue_t *queues;

    st_mutex_t mu;
    st_cond_t cv;
    uint64_t next_task_id;
    uint64_t next_sync_id;
    uint64_t cancel_seq;
    size_t next_worker;
    size_t parked_count;

    st_task_entry_t **slots; /* dense array indexed by id - 1 */
    size_t slots_len;
    size_t slots_cap;

    st_wait_edge_t *waits;
    size_t waits_len;
    size_t waits_cap;
    st_holder_t *holders;
    size_t holders_len;
    size_t holders_cap;

    slime_event_fn hook;
    void *hook_ctx;
};

typedef struct st_worker_arg_t {
    slime_task_pool_t *pool;
    size_t idx;
} st_worker_arg_t;

static void emit_event(slime_task_pool_t *pool, slime_runtime_event_t ev) {
    if (pool && pool->hook) {
        pool->hook(&ev, pool->hook_ctx);
    }
}

static bool queue_push(st_queue_t *q, slime_task_id_t id) {
    st_mutex_lock(&q->mu);
    if (q->len == q->cap) {
        size_t new_cap = q->cap == 0 ? 64 : q->cap * 2;
        slime_task_id_t *nb = (slime_task_id_t *)malloc(new_cap * sizeof(slime_task_id_t));
        if (!nb) {
            st_mutex_unlock(&q->mu);
            return false;
        }
        for (size_t i = 0; i < q->len; i++) {
            nb[i] = q->ids[(q->head + i) % q->cap];
        }
        free(q->ids);
        q->ids = nb;
        q->head = 0;
        q->cap = new_cap;
    }
    q->ids[(q->head + q->len) % q->cap] = id;
    q->len++;
    st_mutex_unlock(&q->mu);
    return true;
}

static bool queue_pop_front(st_queue_t *q, slime_task_id_t *out) {
    st_mutex_lock(&q->mu);
    if (q->len == 0) {
        st_mutex_unlock(&q->mu);
        return false;
    }
    *out = q->ids[q->head];
    q->head = (q->head + 1) % q->cap;
    q->len--;
    st_mutex_unlock(&q->mu);
    return true;
}

static bool queue_pop_back(st_queue_t *q, slime_task_id_t *out) {
    st_mutex_lock(&q->mu);
    if (q->len == 0) {
        st_mutex_unlock(&q->mu);
        return false;
    }
    size_t tail = (q->head + q->len - 1) % q->cap;
    *out = q->ids[tail];
    q->len--;
    st_mutex_unlock(&q->mu);
    return true;
}

static bool queue_remove(st_queue_t *q, slime_task_id_t target) {
    st_mutex_lock(&q->mu);
    for (size_t i = 0; i < q->len; i++) {
        size_t pos = (q->head + i) % q->cap;
        if (q->ids[pos] == target) {
            for (size_t j = i; j + 1 < q->len; j++) {
                size_t dst = (q->head + j) % q->cap;
                size_t src = (q->head + j + 1) % q->cap;
                q->ids[dst] = q->ids[src];
            }
            q->len--;
            st_mutex_unlock(&q->mu);
            return true;
        }
    }
    st_mutex_unlock(&q->mu);
    return false;
}

static st_task_entry_t *slot_get_locked(slime_task_pool_t *pool, slime_task_id_t id) {
    if (id == 0 || (size_t)(id - 1) >= pool->slots_len) {
        return NULL;
    }
    return pool->slots[id - 1];
}

/* Wait-for graph helpers (caller holds pool->mu). */
static void wg_set_wait_locked(slime_task_pool_t *pool, slime_task_id_t tid, slime_sync_id_t rid, const char *label) {
    for (size_t i = 0; i < pool->waits_len; i++) {
        if (pool->waits[i].task_id == tid) {
            pool->waits[i].resource_id = rid;
            pool->waits[i].label = label;
            return;
        }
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
    pool->waits[pool->waits_len].task_id = tid;
    pool->waits[pool->waits_len].resource_id = rid;
    pool->waits[pool->waits_len].label = label;
    pool->waits_len++;
}

static void wg_clear_wait_locked(slime_task_pool_t *pool, slime_task_id_t tid) {
    for (size_t i = 0; i < pool->waits_len; i++) {
        if (pool->waits[i].task_id == tid) {
            pool->waits[i] = pool->waits[--pool->waits_len];
            return;
        }
    }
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

static void wake_task(slime_task_pool_t *pool, slime_task_id_t tid) {
    bool push = false;
    size_t qidx = 0;
    st_mutex_lock(&pool->mu);
    st_task_entry_t *e = slot_get_locked(pool, tid);
    if (e) {
        if (e->status == ST_PARKED) {
            e->status = ST_READY;
            e->woken = 0;
            pool->parked_count--;
            push = true;
            qidx = pool->next_worker++ % pool->num_workers;
        } else if (e->status == ST_RUNNING) {
            e->woken = 1;
        }
    }
    st_mutex_unlock(&pool->mu);
    if (push) {
        (void)queue_push(&pool->queues[qidx], tid);
        st_mutex_lock(&pool->mu);
        st_cond_broadcast(&pool->cv);
        st_mutex_unlock(&pool->mu);
    }
}

static void lock_remove_waiter(slime_lock_t *lock, slime_task_id_t tid);
static void chan_remove_waiter(slime_chan_t *chan, slime_task_id_t tid);

static void cancel_scope_tasks(slime_task_pool_t *pool, slime_task_scope_t *scope) {
    size_t idx = 0;
    for (;;) {
        slime_task_id_t batch[64];
        size_t blen = 0;
        bool done = false;
        st_mutex_lock(&pool->mu);
        scope->cancelled = true;
        while (idx < scope->tasks_len && blen < 64) {
            st_task_entry_t *e = slot_get_locked(pool, scope->tasks[idx++]);
            if (!e) {
                continue;
            }
            if (e->status == ST_DONE || e->status == ST_CANCELLED || e->status == ST_TRAPPED) {
                continue;
            }
            e->frame.cancelled = 1;
            if (e->status == ST_PARKED) {
                e->status = ST_READY;
                pool->parked_count--;
                batch[blen++] = e->id;
            }
        }
        done = (idx >= scope->tasks_len);
        st_mutex_unlock(&pool->mu);
        for (size_t i = 0; i < blen; i++) {
            size_t qidx;
            st_mutex_lock(&pool->mu);
            qidx = pool->next_worker++ % pool->num_workers;
            st_mutex_unlock(&pool->mu);
            (void)queue_push(&pool->queues[qidx], batch[i]);
        }
        if (done) {
            break;
        }
    }
    st_mutex_lock(&pool->mu);
    st_cond_broadcast(&pool->cv);
    st_mutex_unlock(&pool->mu);
}

static bool pop_any(slime_task_pool_t *pool, size_t widx, slime_task_id_t *out) {
    if (queue_pop_front(&pool->queues[widx], out)) {
        return true;
    }
    for (size_t off = 1; off < pool->num_workers; off++) {
        size_t victim = (widx + off) % pool->num_workers;
        if (queue_pop_back(&pool->queues[victim], out)) {
            return true;
        }
    }
    return false;
}

static bool run_one_task(slime_task_pool_t *pool, slime_task_id_t tid, size_t widx) {
    st_task_entry_t *e;
    slime_task_scope_t *scope;
    slime_task_step_fn step;
    void *task_ctx;
    uint8_t cancelled;

    st_mutex_lock(&pool->mu);
    e = slot_get_locked(pool, tid);
    if (!e || e->status != ST_READY) {
        st_mutex_unlock(&pool->mu);
        return false;
    }
    e->status = ST_RUNNING;
    e->woken = 0;
    scope = e->scope;
    step = e->step;
    task_ctx = e->task_ctx;
    cancelled = e->frame.cancelled;
    st_mutex_unlock(&pool->mu);

    slime_task_poll_t poll;
    if (cancelled) {
        poll = SLIME_POLL_CANCELLED;
    } else if (step) {
        poll = step(&e->frame, task_ctx);
    } else {
        poll = SLIME_POLL_COMPLETED;
    }

    if (poll == SLIME_POLL_YIELDED) {
        st_mutex_lock(&pool->mu);
        e->status = ST_READY;
        st_mutex_unlock(&pool->mu);
        (void)queue_push(&pool->queues[widx], tid);
        st_mutex_lock(&pool->mu);
        st_cond_broadcast(&pool->cv);
        st_mutex_unlock(&pool->mu);
    } else if (poll == SLIME_POLL_PENDING) {
        bool requeue = false;
        st_mutex_lock(&pool->mu);
        if (e->frame.cancelled || e->woken) {
            e->woken = 0;
            e->status = ST_READY;
            requeue = true;
        } else {
            e->status = ST_PARKED;
            pool->parked_count++;
        }
        st_mutex_unlock(&pool->mu);
        if (requeue) {
            (void)queue_push(&pool->queues[widx], tid);
            st_mutex_lock(&pool->mu);
            st_cond_broadcast(&pool->cv);
            st_mutex_unlock(&pool->mu);
        }
    } else {
        bool trapped = (poll == SLIME_POLL_TRAPPED);
        if (poll == SLIME_POLL_CANCELLED) {
            e->frame.cancelled = 1;
        }
        if (trapped || poll == SLIME_POLL_CANCELLED) {
            run_on_cancel_lifo(pool, &e->frame);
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
        e->waiting_lock = NULL;
        wc = e->waiting_chan;
        e->waiting_chan = NULL;
        wg_remove_task_locked(pool, tid);
        e->status = trapped ? ST_TRAPPED : (poll == SLIME_POLL_CANCELLED ? ST_CANCELLED : ST_DONE);
        st_mutex_unlock(&pool->mu);
        /* Remove from sync wait queues before decrementing scope->remaining so join_all
         * callers may safely destroy locks/channels immediately upon return. */
        if (wl) {
            lock_remove_waiter(wl, tid);
        }
        if (wc) {
            chan_remove_waiter(wc, tid);
        }
        if (trapped) {
            st_mutex_lock(&pool->mu);
            if (!scope->has_trap) {
                scope->has_trap = true;
                scope->trap_task = tid;
                scope->trap_msg = e->frame.trap_msg ? e->frame.trap_msg : "trap";
                scope->cancelled = true;
            }
            st_mutex_unlock(&pool->mu);
            /* Cancel siblings before decrementing scope->remaining so join_all
             * cannot return and destroy scope while we still read scope->tasks. */
            cancel_scope_tasks(pool, scope);
        }
        st_mutex_lock(&pool->mu);
        if (scope->remaining > 0) {
            scope->remaining--;
        }
        st_cond_broadcast(&pool->cv);
        st_mutex_unlock(&pool->mu);
    }
    return true;
}

static st_thread_ret_t ST_THREAD_CALL worker_main(void *arg) {
    st_worker_arg_t *wa = (st_worker_arg_t *)arg;
    slime_task_pool_t *pool = wa->pool;
    size_t idx = wa->idx;
    free(wa);
    for (;;) {
        st_mutex_lock(&pool->mu);
        bool stop = pool->shutdown;
        st_mutex_unlock(&pool->mu);
        if (stop) {
            break;
        }
        slime_task_id_t tid = 0;
        if (pop_any(pool, idx, &tid)) {
            (void)run_one_task(pool, tid, idx);
        } else {
            st_mutex_lock(&pool->mu);
            if (!pool->shutdown) {
                st_cond_wait_ms(&pool->cv, &pool->mu, 2);
            }
            st_mutex_unlock(&pool->mu);
        }
    }
    return (st_thread_ret_t)0;
}

slime_task_pool_t *slime_task_pool_create(size_t threads, slime_event_fn hook, void *hook_ctx) {
    slime_task_pool_t *pool = (slime_task_pool_t *)calloc(1, sizeof(slime_task_pool_t));
    if (!pool) {
        return NULL;
    }
    pool->deterministic = (threads == 0);
    pool->num_workers = pool->deterministic ? 1 : threads;
    pool->hook = hook;
    pool->hook_ctx = hook_ctx;
    st_mutex_init(&pool->mu);
    st_cond_init(&pool->cv);
    pool->queues = (st_queue_t *)calloc(pool->num_workers, sizeof(st_queue_t));
    if (!pool->queues) {
        st_cond_destroy(&pool->cv);
        st_mutex_destroy(&pool->mu);
        free(pool);
        return NULL;
    }
    for (size_t i = 0; i < pool->num_workers; i++) {
        st_mutex_init(&pool->queues[i].mu);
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
                pool->num_workers = i;
                slime_task_pool_destroy(pool);
                return NULL;
            }
            wa->pool = pool;
            wa->idx = i;
            if (!st_thread_start(&pool->workers[i], worker_main, wa)) {
                free(wa);
                pool->num_workers = i;
                slime_task_pool_destroy(pool);
                return NULL;
            }
        }
    }
    return pool;
}

void slime_task_pool_destroy(slime_task_pool_t *pool) {
    if (!pool) {
        return;
    }
    st_mutex_lock(&pool->mu);
    pool->shutdown = true;
    st_cond_broadcast(&pool->cv);
    st_mutex_unlock(&pool->mu);
    if (pool->workers) {
        for (size_t i = 0; i < pool->num_workers; i++) {
            st_thread_join(pool->workers[i]);
        }
        free(pool->workers);
    }
    for (size_t i = 0; i < pool->slots_len; i++) {
        st_task_entry_t *e = pool->slots[i];
        if (e) {
            free(e->frame.bytes);
            free(e->frame.on_cancel);
            free(e);
        }
    }
    free(pool->slots);
    free(pool->waits);
    free(pool->holders);
    if (pool->queues) {
        for (size_t i = 0; i < pool->num_workers; i++) {
            free(pool->queues[i].ids);
            st_mutex_destroy(&pool->queues[i].mu);
        }
        free(pool->queues);
    }
    st_cond_destroy(&pool->cv);
    st_mutex_destroy(&pool->mu);
    free(pool);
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
    for (size_t i = 0; i < pool->slots_len; i++) {
        st_task_entry_t *e = pool->slots[i];
        if (e) {
            bytes += sizeof(st_task_entry_t) + e->frame.byte_len
                + (size_t)e->frame.on_cancel_cap * sizeof(slime_cancel_entry_t);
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
    slime_task_id_t tid,
    uint8_t *color,
    size_t n_slots,
    slime_deadlock_edge_t *stack,
    size_t depth,
    slime_deadlock_report_t *out) {
    if (tid == 0 || (size_t)(tid - 1) >= n_slots) {
        return false;
    }
    color[tid - 1] = 1;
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
            if (hid == 0 || (size_t)(hid - 1) >= n_slots) {
                continue;
            }
            st_task_entry_t *te = slot_get_locked(pool, tid);
            st_task_entry_t *he = slot_get_locked(pool, hid);
            stack[depth].task_id = tid;
            stack[depth].resource_id = w->resource_id;
            stack[depth].resource_label = w->label;
            stack[depth].holder_id = hid;
            stack[depth].task_site = te ? te->frame.call_site : "";
            stack[depth].holder_site = he ? he->frame.call_site : "";
            if (color[hid - 1] == 1) {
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
            if (color[hid - 1] == 0 && wg_dfs(pool, hid, color, n_slots, stack, depth + 1, out)) {
                return true;
            }
        }
    }
    color[tid - 1] = 2;
    return false;
}

bool slime_task_pool_detect_deadlock(slime_task_pool_t *pool, slime_deadlock_report_t *out) {
    if (!pool || !out) {
        return false;
    }
    out->edges = NULL;
    out->len = 0;
    st_mutex_lock(&pool->mu);
    size_t n = pool->slots_len;
    bool found = false;
    if (n > 0 && pool->waits_len > 0) {
        uint8_t *color = (uint8_t *)calloc(n, sizeof(uint8_t));
        slime_deadlock_edge_t *stack =
            (slime_deadlock_edge_t *)malloc((n + 1) * sizeof(slime_deadlock_edge_t));
        if (color && stack) {
            for (size_t i = 0; i < pool->waits_len; i++) {
                slime_task_id_t tid = pool->waits[i].task_id;
                if (tid > 0 && (size_t)(tid - 1) < n && color[tid - 1] == 0) {
                    if (wg_dfs(pool, tid, color, n, stack, 0, out)) {
                        found = true;
                        break;
                    }
                }
            }
        }
        free(color);
        free(stack);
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

void slime_task_scope_destroy(slime_task_scope_t *scope) {
    if (!scope) {
        return;
    }
    free(scope->tasks);
    free(scope);
}

slime_task_id_t slime_task_scope_spawn(
    slime_task_scope_t *scope,
    uint32_t frame_bytes,
    const char *call_site,
    slime_task_step_fn step,
    void *task_ctx) {
    if (!scope || !scope->pool) {
        return 0;
    }
    slime_task_pool_t *pool = scope->pool;
    st_task_entry_t *e = (st_task_entry_t *)calloc(1, sizeof(st_task_entry_t));
    if (!e) {
        return 0;
    }
    if (frame_bytes > 0) {
        e->frame.bytes = (uint8_t *)calloc(frame_bytes, 1);
        if (!e->frame.bytes) {
            free(e);
            return 0;
        }
        e->frame.byte_len = frame_bytes;
    }
    e->frame.call_site = call_site ? call_site : "";
    e->scope = scope;
    e->status = ST_READY;
    e->step = step;
    e->task_ctx = task_ctx;

    size_t qidx;
    st_mutex_lock(&pool->mu);
    if (scope->tasks_len == scope->tasks_cap) {
        size_t nc = scope->tasks_cap == 0 ? 16 : scope->tasks_cap * 2;
        slime_task_id_t *nt = (slime_task_id_t *)realloc(scope->tasks, nc * sizeof(slime_task_id_t));
        if (!nt) {
            st_mutex_unlock(&pool->mu);
            free(e->frame.bytes);
            free(e);
            return 0;
        }
        scope->tasks = nt;
        scope->tasks_cap = nc;
    }
    if (pool->slots_len == pool->slots_cap) {
        size_t nc = pool->slots_cap == 0 ? 64 : pool->slots_cap * 2;
        st_task_entry_t **ns =
            (st_task_entry_t **)realloc(pool->slots, nc * sizeof(st_task_entry_t *));
        if (!ns) {
            st_mutex_unlock(&pool->mu);
            free(e->frame.bytes);
            free(e);
            return 0;
        }
        pool->slots = ns;
        pool->slots_cap = nc;
    }
    slime_task_id_t id = ++pool->next_task_id;
    e->id = id;
    e->frame.id = id;
    e->frame.cancelled = scope->cancelled ? 1 : 0;
    pool->slots[pool->slots_len++] = e;
    scope->tasks[scope->tasks_len++] = id;
    scope->remaining++;
    qidx = pool->next_worker++ % pool->num_workers;
    st_mutex_unlock(&pool->mu);

    slime_runtime_event_t ev;
    ev.kind = SLIME_EV_TASK_SPAWN;
    ev.task_id = id;
    ev.sync_id = 0;
    ev.resource_slot = 0;
    ev.seq = 0;
    ev.label = e->frame.call_site;
    emit_event(pool, ev);

    (void)queue_push(&pool->queues[qidx], id);
    st_mutex_lock(&pool->mu);
    st_cond_broadcast(&pool->cv);
    st_mutex_unlock(&pool->mu);
    return id;
}

void slime_task_scope_cancel_all(slime_task_scope_t *scope) {
    if (scope && scope->pool) {
        cancel_scope_tasks(scope->pool, scope);
    }
}

slime_scope_status_t slime_task_scope_join_all(
    slime_task_scope_t *scope,
    slime_task_id_t *out_trap_task,
    const char **out_trap_msg,
    slime_deadlock_report_t *out_deadlock) {
    if (!scope || !scope->pool) {
        return SLIME_SCOPE_ERR;
    }
    slime_task_pool_t *pool = scope->pool;
    if (pool->deterministic) {
        for (;;) {
            st_mutex_lock(&pool->mu);
            size_t rem = scope->remaining;
            st_mutex_unlock(&pool->mu);
            if (rem == 0) {
                break;
            }
            slime_task_id_t tid = 0;
            if (queue_pop_front(&pool->queues[0], &tid)) {
                (void)run_one_task(pool, tid, 0);
            } else if (out_deadlock && slime_task_pool_detect_deadlock(pool, out_deadlock)) {
                return SLIME_SCOPE_DEADLOCK;
            } else {
                break;
            }
        }
    } else {
        for (;;) {
            st_mutex_lock(&pool->mu);
            size_t rem = scope->remaining;
            if (rem == 0) {
                st_mutex_unlock(&pool->mu);
                break;
            }
            st_cond_wait_ms(&pool->cv, &pool->mu, 2);
            st_mutex_unlock(&pool->mu);
        }
    }
    st_mutex_lock(&pool->mu);
    bool has_trap = scope->has_trap;
    if (has_trap) {
        if (out_trap_task) {
            *out_trap_task = scope->trap_task;
        }
        if (out_trap_msg) {
            *out_trap_msg = scope->trap_msg;
        }
    }
    st_mutex_unlock(&pool->mu);
    return has_trap ? SLIME_SCOPE_TRAPPED : SLIME_SCOPE_OK;
}

/* Bounded MPMC channel */
typedef struct st_chan_sender_t {
    slime_task_id_t task_id;
    uint8_t *item;
} st_chan_sender_t;

typedef struct st_send_res_t {
    slime_task_id_t task_id;
    int result; /* 1 ok, -1 closed */
} st_send_res_t;

struct slime_chan_t {
    slime_task_pool_t *pool;
    slime_sync_id_t id;
    const char *label;
    size_t cap;
    size_t elem_size;
    st_mutex_t mu;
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
    slime_task_id_t *recv_waiters;
    size_t rw_len;
    size_t rw_cap;
};

slime_chan_t *slime_chan_create(
    slime_task_pool_t *pool,
    size_t capacity,
    size_t elem_size,
    const char *label) {
    if (!pool || capacity == 0 || elem_size == 0 || capacity > SIZE_MAX / elem_size) {
        return NULL;
    }
    slime_chan_t *c = (slime_chan_t *)calloc(1, sizeof(slime_chan_t));
    if (!c) {
        return NULL;
    }
    c->pool = pool;
    st_mutex_lock(&pool->mu);
    c->id = ++pool->next_sync_id;
    st_mutex_unlock(&pool->mu);
    c->label = label ? label : "chan";
    c->cap = capacity;
    c->elem_size = elem_size;
    c->buf = (uint8_t *)malloc(capacity * elem_size);
    if (!c->buf) {
        free(c);
        return NULL;
    }
    st_mutex_init(&c->mu);
    return c;
}

void slime_chan_destroy(slime_chan_t *chan) {
    if (!chan) {
        return;
    }
    if (chan->pool) {
        st_mutex_lock(&chan->pool->mu);
        for (size_t i = 0; i < chan->pool->slots_len; i++) {
            st_task_entry_t *e = chan->pool->slots[i];
            if (e && e->waiting_chan == chan) {
                e->waiting_chan = NULL;
            }
        }
        st_mutex_unlock(&chan->pool->mu);
    }
    for (size_t i = 0; i < chan->sw_len; i++) {
        free(chan->send_waiters[i].item);
    }
    free(chan->send_waiters);
    free(chan->send_res);
    free(chan->recv_waiters);
    free(chan->buf);
    st_mutex_destroy(&chan->mu);
    free(chan);
}

static bool task_is_cancelled_or_done_locked(slime_task_pool_t *pool, slime_task_id_t tid) {
    st_task_entry_t *e = slot_get_locked(pool, tid);
    if (!e) {
        return tid != 0;
    }
    return e->frame.cancelled != 0
        || e->status == ST_DONE
        || e->status == ST_CANCELLED
        || e->status == ST_TRAPPED;
}

static void chan_remove_waiter(slime_chan_t *chan, slime_task_id_t tid) {
    st_mutex_lock(&chan->mu);
    for (size_t i = 0; i < chan->sw_len; ) {
        if (chan->send_waiters[i].task_id == tid) {
            free(chan->send_waiters[i].item);
            memmove(
                chan->send_waiters + i,
                chan->send_waiters + i + 1,
                (chan->sw_len - i - 1) * sizeof(st_chan_sender_t));
            chan->sw_len--;
        } else {
            i++;
        }
    }
    for (size_t i = 0; i < chan->rw_len; ) {
        if (chan->recv_waiters[i] == tid) {
            memmove(
                chan->recv_waiters + i,
                chan->recv_waiters + i + 1,
                (chan->rw_len - i - 1) * sizeof(slime_task_id_t));
            chan->rw_len--;
        } else {
            i++;
        }
    }
    for (size_t i = 0; i < chan->sr_len; ) {
        if (chan->send_res[i].task_id == tid) {
            chan->send_res[i] = chan->send_res[--chan->sr_len];
        } else {
            i++;
        }
    }
    st_mutex_unlock(&chan->mu);
}

static bool reserve_send_res_locked(slime_chan_t *c, size_t extra) {
    size_t need = c->sr_len + extra;
    if (need <= c->sr_cap) {
        return true;
    }
    size_t nc = c->sr_cap == 0 ? 16 : c->sr_cap * 2;
    while (nc < need) {
        if (nc > SIZE_MAX / 2) {
            return false;
        }
        nc *= 2;
    }
    st_send_res_t *nr = (st_send_res_t *)realloc(c->send_res, nc * sizeof(st_send_res_t));
    if (!nr) {
        return false;
    }
    c->send_res = nr;
    c->sr_cap = nc;
    return true;
}

static void record_send_res_locked(slime_chan_t *c, slime_task_id_t tid, int res) {
    if (c->sr_len < c->sr_cap || reserve_send_res_locked(c, 1)) {
        c->send_res[c->sr_len].task_id = tid;
        c->send_res[c->sr_len].result = res;
        c->sr_len++;
    }
}

int slime_chan_poll_send(slime_chan_t *chan, slime_task_id_t task_id, const void *item) {
    if (!chan || !item) {
        return -1;
    }
    slime_task_id_t wake_recv = 0;
    uint64_t seq = 0;
    st_mutex_lock(&chan->mu);
    if (chan->closed) {
        st_mutex_unlock(&chan->mu);
        return -1;
    }
    if (chan->len < chan->cap) {
        size_t tail = (chan->head + chan->len) % chan->cap;
        memcpy(chan->buf + tail * chan->elem_size, item, chan->elem_size);
        chan->len++;
        seq = ++chan->seq;
        /* Strict lock order chan->mu -> pool->mu avoids phantom wait-graph edges
         * and skips any receiver already cancelled before its cleanup ran. */
        st_mutex_lock(&chan->pool->mu);
        st_task_entry_t *te = slot_get_locked(chan->pool, task_id);
        if (te && te->waiting_chan == chan) {
            te->waiting_chan = NULL;
        }
        wg_clear_wait_locked(chan->pool, task_id);
        while (chan->rw_len > 0) {
            slime_task_id_t cand = chan->recv_waiters[0];
            memmove(chan->recv_waiters, chan->recv_waiters + 1, (chan->rw_len - 1) * sizeof(slime_task_id_t));
            chan->rw_len--;
            st_task_entry_t *re = slot_get_locked(chan->pool, cand);
            if (re && re->waiting_chan == chan) {
                re->waiting_chan = NULL;
            }
            wg_clear_wait_locked(chan->pool, cand);
            if (!task_is_cancelled_or_done_locked(chan->pool, cand)) {
                wake_recv = cand;
                break;
            }
        }
        st_mutex_unlock(&chan->pool->mu);
        st_mutex_unlock(&chan->mu);
    } else {
        for (size_t i = 0; i < chan->sw_len; i++) {
            if (chan->send_waiters[i].task_id == task_id) {
                st_mutex_lock(&chan->pool->mu);
                st_task_entry_t *te = slot_get_locked(chan->pool, task_id);
                if (te) {
                    te->waiting_chan = chan;
                }
                wg_set_wait_locked(chan->pool, task_id, chan->id, chan->label);
                st_mutex_unlock(&chan->pool->mu);
                st_mutex_unlock(&chan->mu);
                return 0;
            }
        }
        if (!reserve_send_res_locked(chan, chan->sw_len + 1)) {
            st_mutex_unlock(&chan->mu);
            return -1;
        }
        uint8_t *copy = (uint8_t *)malloc(chan->elem_size);
        if (!copy) {
            st_mutex_unlock(&chan->mu);
            return -1;
        }
        memcpy(copy, item, chan->elem_size);
        if (chan->sw_len == chan->sw_cap) {
            size_t nc = chan->sw_cap == 0 ? 16 : chan->sw_cap * 2;
            st_chan_sender_t *nw =
                (st_chan_sender_t *)realloc(chan->send_waiters, nc * sizeof(st_chan_sender_t));
            if (!nw) {
                free(copy);
                st_mutex_unlock(&chan->mu);
                return -1;
            }
            chan->send_waiters = nw;
            chan->sw_cap = nc;
        }
        chan->send_waiters[chan->sw_len].task_id = task_id;
        chan->send_waiters[chan->sw_len].item = copy;
        chan->sw_len++;
        st_mutex_lock(&chan->pool->mu);
        st_task_entry_t *te = slot_get_locked(chan->pool, task_id);
        if (te) {
            te->waiting_chan = chan;
        }
        wg_set_wait_locked(chan->pool, task_id, chan->id, chan->label);
        st_mutex_unlock(&chan->pool->mu);
        st_mutex_unlock(&chan->mu);
        return 0;
    }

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

int slime_chan_take_send_result(slime_chan_t *chan, slime_task_id_t task_id) {
    if (!chan) {
        return -1;
    }
    st_mutex_lock(&chan->mu);
    for (size_t i = 0; i < chan->sr_len; i++) {
        if (chan->send_res[i].task_id == task_id) {
            int res = chan->send_res[i].result;
            chan->send_res[i] = chan->send_res[--chan->sr_len];
            st_mutex_unlock(&chan->mu);
            return res;
        }
    }
    st_mutex_unlock(&chan->mu);
    return 0;
}

int slime_chan_poll_recv(slime_chan_t *chan, slime_task_id_t task_id, void *out_item) {
    if (!chan || !out_item) {
        return -1;
    }
    slime_task_id_t wake_sender = 0;
    uint64_t rseq = 0;
    uint64_t sseq = 0;
    st_mutex_lock(&chan->mu);
    if (chan->len > 0) {
        memcpy(out_item, chan->buf + chan->head * chan->elem_size, chan->elem_size);
        chan->head = (chan->head + 1) % chan->cap;
        chan->len--;
        rseq = ++chan->seq;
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
                free(s.item);
                continue;
            }
            size_t tail = (chan->head + chan->len) % chan->cap;
            memcpy(chan->buf + tail * chan->elem_size, s.item, chan->elem_size);
            free(s.item);
            chan->len++;
            sseq = ++chan->seq;
            wake_sender = s.task_id;
            record_send_res_locked(chan, wake_sender, 1);
            break;
        }
        st_mutex_unlock(&chan->pool->mu);
        st_mutex_unlock(&chan->mu);
    } else if (chan->closed) {
        st_mutex_unlock(&chan->mu);
        return -1;
    } else {
        bool exists = false;
        for (size_t i = 0; i < chan->rw_len; i++) {
            if (chan->recv_waiters[i] == task_id) {
                exists = true;
                break;
            }
        }
        if (!exists) {
            if (chan->rw_len == chan->rw_cap) {
                size_t nc = chan->rw_cap == 0 ? 16 : chan->rw_cap * 2;
                slime_task_id_t *nr =
                    (slime_task_id_t *)realloc(chan->recv_waiters, nc * sizeof(slime_task_id_t));
                if (!nr) {
                    st_mutex_unlock(&chan->mu);
                    return -1;
                }
                chan->recv_waiters = nr;
                chan->rw_cap = nc;
            }
            chan->recv_waiters[chan->rw_len++] = task_id;
        }
        st_mutex_lock(&chan->pool->mu);
        st_task_entry_t *te = slot_get_locked(chan->pool, task_id);
        if (te) {
            te->waiting_chan = chan;
        }
        wg_set_wait_locked(chan->pool, task_id, chan->id, chan->label);
        st_mutex_unlock(&chan->pool->mu);
        st_mutex_unlock(&chan->mu);
        return 0;
    }

    slime_runtime_event_t ev;
    ev.kind = SLIME_EV_CHAN_RECV;
    ev.task_id = task_id;
    ev.sync_id = chan->id;
    ev.resource_slot = 0;
    ev.seq = rseq;
    ev.label = chan->label;
    emit_event(chan->pool, ev);
    if (wake_sender != 0) {
        ev.kind = SLIME_EV_CHAN_SEND;
        ev.task_id = wake_sender;
        ev.seq = sseq;
        emit_event(chan->pool, ev);
        wake_task(chan->pool, wake_sender);
    }
    return 1;
}

int slime_chan_try_send(slime_chan_t *chan, const void *item) {
    if (!chan || !item) {
        return -1;
    }
    slime_task_id_t wake_recv = 0;
    uint64_t seq = 0;
    st_mutex_lock(&chan->mu);
    if (chan->closed) {
        st_mutex_unlock(&chan->mu);
        return -1;
    }
    if (chan->len >= chan->cap) {
        st_mutex_unlock(&chan->mu);
        return 0;
    }
    size_t tail = (chan->head + chan->len) % chan->cap;
    memcpy(chan->buf + tail * chan->elem_size, item, chan->elem_size);
    chan->len++;
    seq = ++chan->seq;
    st_mutex_lock(&chan->pool->mu);
    while (chan->rw_len > 0) {
        slime_task_id_t cand = chan->recv_waiters[0];
        memmove(chan->recv_waiters, chan->recv_waiters + 1, (chan->rw_len - 1) * sizeof(slime_task_id_t));
        chan->rw_len--;
        st_task_entry_t *re = slot_get_locked(chan->pool, cand);
        if (re && re->waiting_chan == chan) {
            re->waiting_chan = NULL;
        }
        wg_clear_wait_locked(chan->pool, cand);
        if (!task_is_cancelled_or_done_locked(chan->pool, cand)) {
            wake_recv = cand;
            break;
        }
    }
    st_mutex_unlock(&chan->pool->mu);
    st_mutex_unlock(&chan->mu);

    slime_runtime_event_t ev;
    ev.kind = SLIME_EV_CHAN_SEND;
    ev.task_id = 0;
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

int slime_chan_try_recv(slime_chan_t *chan, void *out_item) {
    if (!chan || !out_item) {
        return -1;
    }
    slime_task_id_t wake_sender = 0;
    uint64_t rseq = 0;
    uint64_t sseq = 0;
    st_mutex_lock(&chan->mu);
    if (chan->len == 0) {
        int rc = chan->closed ? -1 : 0;
        st_mutex_unlock(&chan->mu);
        return rc;
    }
    memcpy(out_item, chan->buf + chan->head * chan->elem_size, chan->elem_size);
    chan->head = (chan->head + 1) % chan->cap;
    chan->len--;
    rseq = ++chan->seq;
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
            free(s.item);
            continue;
        }
        size_t tail = (chan->head + chan->len) % chan->cap;
        memcpy(chan->buf + tail * chan->elem_size, s.item, chan->elem_size);
        free(s.item);
        chan->len++;
        sseq = ++chan->seq;
        wake_sender = s.task_id;
        record_send_res_locked(chan, wake_sender, 1);
        break;
    }
    st_mutex_unlock(&chan->pool->mu);
    st_mutex_unlock(&chan->mu);

    slime_runtime_event_t ev;
    ev.kind = SLIME_EV_CHAN_RECV;
    ev.task_id = 0;
    ev.sync_id = chan->id;
    ev.resource_slot = 0;
    ev.seq = rseq;
    ev.label = chan->label;
    emit_event(chan->pool, ev);
    if (wake_sender != 0) {
        ev.kind = SLIME_EV_CHAN_SEND;
        ev.task_id = wake_sender;
        ev.seq = sseq;
        emit_event(chan->pool, ev);
        wake_task(chan->pool, wake_sender);
    }
    return 1;
}

size_t slime_chan_waiter_count(slime_chan_t *chan) {
    if (!chan) {
        return 0;
    }
    st_mutex_lock(&chan->mu);
    size_t n = chan->sw_len + chan->rw_len + chan->sr_len;
    st_mutex_unlock(&chan->mu);
    return n;
}

void slime_chan_close(slime_chan_t *chan, slime_task_id_t by_task) {
    if (!chan) {
        return;
    }
    st_chan_sender_t *old_sw = NULL;
    size_t sw_len = 0;
    slime_task_id_t *old_rw = NULL;
    size_t rw_len = 0;
    uint64_t seq = 0;
    st_mutex_lock(&chan->mu);
    if (chan->closed) {
        st_mutex_unlock(&chan->mu);
        return;
    }
    chan->closed = true;
    seq = ++chan->seq;
    /* Detach waiter buffers directly — zero heap allocations during close. */
    old_sw = chan->send_waiters;
    sw_len = chan->sw_len;
    chan->send_waiters = NULL;
    chan->sw_len = 0;
    chan->sw_cap = 0;
    old_rw = chan->recv_waiters;
    rw_len = chan->rw_len;
    chan->recv_waiters = NULL;
    chan->rw_len = 0;
    chan->rw_cap = 0;
    for (size_t i = 0; i < sw_len; i++) {
        record_send_res_locked(chan, old_sw[i].task_id, -1);
    }
    st_mutex_lock(&chan->pool->mu);
    for (size_t i = 0; i < sw_len; i++) {
        st_task_entry_t *se = slot_get_locked(chan->pool, old_sw[i].task_id);
        if (se && se->waiting_chan == chan) {
            se->waiting_chan = NULL;
        }
        wg_clear_wait_locked(chan->pool, old_sw[i].task_id);
    }
    for (size_t i = 0; i < rw_len; i++) {
        st_task_entry_t *re = slot_get_locked(chan->pool, old_rw[i]);
        if (re && re->waiting_chan == chan) {
            re->waiting_chan = NULL;
        }
        wg_clear_wait_locked(chan->pool, old_rw[i]);
    }
    st_mutex_unlock(&chan->pool->mu);
    st_mutex_unlock(&chan->mu);

    slime_runtime_event_t ev;
    ev.kind = SLIME_EV_CHAN_CLOSE;
    ev.task_id = by_task;
    ev.sync_id = chan->id;
    ev.resource_slot = 0;
    ev.seq = seq;
    ev.label = chan->label;
    emit_event(chan->pool, ev);

    for (size_t i = 0; i < sw_len; i++) {
        slime_task_id_t sid = old_sw[i].task_id;
        free(old_sw[i].item);
        wake_task(chan->pool, sid);
    }
    free(old_sw);
    for (size_t i = 0; i < rw_len; i++) {
        wake_task(chan->pool, old_rw[i]);
    }
    free(old_rw);
}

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
    slime_task_id_t owner;
    uint64_t owner_ticket;
    uint64_t next_ticket;
    st_lock_waiter_t *waiters;
    size_t wlen;
    size_t wcap;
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
    return l;
}

void slime_lock_destroy(slime_lock_t *lock) {
    if (!lock) {
        return;
    }
    if (lock->pool) {
        st_mutex_lock(&lock->pool->mu);
        for (size_t i = 0; i < lock->pool->slots_len; i++) {
            st_task_entry_t *e = lock->pool->slots[i];
            if (e && e->waiting_lock == lock) {
                e->waiting_lock = NULL;
            }
        }
        st_mutex_unlock(&lock->pool->mu);
    }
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
    }
    st_mutex_unlock(&lock->mu);
    if (next_waiter != 0) {
        wake_task(lock->pool, next_waiter);
    }
}

bool slime_lock_poll_acquire(slime_lock_t *lock, slime_task_id_t task_id) {
    if (!lock || task_id == 0) {
        return false;
    }
    uint64_t ticket = 0;
    bool got = false;
    bool retry_oom = false;
    st_mutex_lock(&lock->mu);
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
                    retry_oom = true;
                } else {
                    lock->waiters = nw;
                    lock->wcap = nc;
                }
            }
            if (!retry_oom) {
                lock->waiters[lock->wlen].task_id = task_id;
                lock->waiters[lock->wlen].ticket = lock->next_ticket++;
                lock->wlen++;
            }
        }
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
    } else if (!retry_oom) {
        if (e) {
            e->waiting_lock = lock;
        }
        wg_set_wait_locked(lock->pool, task_id, lock->id, lock->label);
    }
    st_mutex_unlock(&lock->pool->mu);
    st_mutex_unlock(&lock->mu);

    if (retry_oom) {
        wake_task(lock->pool, task_id);
        return false;
    }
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
    return got;
}

bool slime_lock_release(slime_lock_t *lock, slime_task_id_t task_id) {
    if (!lock) {
        return false;
    }
    uint64_t released_ticket = 0;
    slime_task_id_t next_waiter = 0;
    st_mutex_lock(&lock->mu);
    if (lock->owner != task_id) {
        st_mutex_unlock(&lock->mu);
        return false;
    }
    released_ticket = lock->owner_ticket;
    lock->owner = 0;
    if (lock->wlen > 0) {
        next_waiter = lock->waiters[0].task_id;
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
typedef struct st_range_t {
    size_t start;
    size_t end;
} st_range_t;

typedef struct st_pf_ctx_t {
    st_range_t *ranges;
    size_t n_ranges;
    size_t accum_size;
    uint8_t *results;
    st_mutex_t idx_mu;
    size_t next_idx;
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
        size_t idx;
        st_mutex_lock(&ctx->idx_mu);
        idx = ctx->next_idx++;
        st_mutex_unlock(&ctx->idx_mu);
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
    uint8_t *left = (uint8_t *)malloc(accum_size);
    uint8_t *right = (uint8_t *)malloc(accum_size);
    if (!left || !right) {
        free(left);
        free(right);
        return false;
    }
    bool ok = reduce_tree(results, lo, mid, accum_size, left, merge, user_ctx)
        && reduce_tree(results, mid, hi, accum_size, right, merge, user_ctx);
    if (ok) {
        merge(left, right, out, user_ctx);
    }
    free(left);
    free(right);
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
    size_t leaf = leaf_size == 0 ? 1 : leaf_size;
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
    size_t workers = threads == 0 ? 1 : threads;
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
        ctx.next_idx = 0;
        ctx.map_leaf = map_leaf;
        ctx.user_ctx = user_ctx;
        st_mutex_init(&ctx.idx_mu);
        st_thread_t *ts = (st_thread_t *)calloc(workers, sizeof(st_thread_t));
        if (!ts) {
            st_mutex_destroy(&ctx.idx_mu);
            free(results);
            free(ranges);
            return false;
        }
        size_t started = 0;
        for (size_t i = 0; i < workers; i++) {
            if (st_thread_start(&ts[i], pf_worker, &ctx)) {
                started++;
            }
        }
        /* Run remaining work on calling thread if any spawn failed, then join. */
        if (started < workers) {
            (void)pf_worker(&ctx);
        }
        for (size_t i = 0; i < started; i++) {
            st_thread_join(ts[i]);
        }
        free(ts);
        st_mutex_destroy(&ctx.idx_mu);
    }
    bool ok = reduce_tree(results, 0, n_ranges, accum_size, out_result, merge, user_ctx);
    free(results);
    free(ranges);
    return ok;
}
