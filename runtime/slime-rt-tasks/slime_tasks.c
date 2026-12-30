#ifndef _WIN32
#if defined(__linux__) && !defined(_GNU_SOURCE)
#define _GNU_SOURCE
#endif
#if defined(__APPLE__) && !defined(_DARWIN_C_SOURCE)
#define _DARWIN_C_SOURCE
#endif
#ifndef _POSIX_C_SOURCE
#define _POSIX_C_SOURCE 200809L
#endif
#include <errno.h>
#include <fcntl.h>
#include <sys/mman.h>
#include <poll.h>
#include <unistd.h>
#if defined(__APPLE__)
#include <sys/event.h>
#elif defined(__linux__)
#include <linux/futex.h>
#include <sched.h>
#include <stdio.h>
#include <sys/epoll.h>
#include <sys/eventfd.h>
#include <sys/syscall.h>
#endif
#endif

#include <stdatomic.h>
#include "slime_tasks.h"
#include <stdio.h>

#include <stdlib.h>
#include <string.h>

#if defined(SLIME_RECORD_HEAP)
extern _Atomic uint8_t slime_record_enabled;
extern void slime_runtime_record_tls_flush(void);
#define SLIME_REC_TLS_FLUSH() do { \
    if (__builtin_expect(atomic_load_explicit(&slime_record_enabled, memory_order_relaxed) != 0, 0)) \
        slime_runtime_record_tls_flush(); \
} while (0)
#else
#define SLIME_REC_TLS_FLUSH() ((void)0)
#endif

/* Portable mutex/cond/thread wrapper (POSIX pthreads + Win32). */
#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#ifndef _WIN32_WINNT
#define _WIN32_WINNT 0x0600
#endif
#include <winsock2.h>
#include <ws2tcpip.h>
#include <windows.h>
#pragma comment(lib, "ws2_32.lib")

typedef CRITICAL_SECTION st_mutex_t;
typedef CONDITION_VARIABLE st_cond_t;
typedef HANDLE st_thread_t;
typedef DWORD st_thread_id_t;
static st_thread_id_t st_thread_id(void) { return GetCurrentThreadId(); }
static bool st_current_id_is(st_thread_id_t id) { return id == GetCurrentThreadId(); }
typedef DWORD st_thread_ret_t;
#define ST_THREAD_CALL WINAPI

static void st_mutex_init(st_mutex_t *m) { InitializeCriticalSection(m); }
static void st_mutex_destroy(st_mutex_t *m) { DeleteCriticalSection(m); }
static void st_mutex_lock(st_mutex_t *m) { EnterCriticalSection(m); }
static void st_mutex_unlock(st_mutex_t *m) { LeaveCriticalSection(m); }
static void st_cond_init(st_cond_t *c) { InitializeConditionVariable(c); }
static void st_cond_destroy(st_cond_t *c) { (void)c; }
static void st_cond_signal(st_cond_t *c) { WakeConditionVariable(c); }
static void st_cond_broadcast(st_cond_t *c) { WakeAllConditionVariable(c); }
static void st_cond_wait(st_cond_t *c, st_mutex_t *m) {
    SleepConditionVariableCS(c, m, INFINITE);
}
static void st_cond_wait_ns(st_cond_t *c, st_mutex_t *m, uint64_t ns) {
    DWORD ms = (ns == 0) ? 0 : (DWORD)((ns + 999999ULL) / 1000000ULL);
    if (ns > 0 && ms == 0) ms = 1;
    if (ms == INFINITE) ms = INFINITE - 1;
    SleepConditionVariableCS(c, m, ms);
}
static bool st_thread_start(st_thread_t *t, st_thread_ret_t (ST_THREAD_CALL *fn)(void *), void *arg) {
    *t = CreateThread(NULL, 0, fn, arg, 0, NULL);
    return *t != NULL;
}
static bool st_thread_is_current(st_thread_t t) { return GetThreadId(t) == GetCurrentThreadId(); }
static void st_thread_join(st_thread_t t) {
    WaitForSingleObject(t, INFINITE);
    CloseHandle(t);
}
uint64_t slime_monotonic_now_ns(void) {
    static LARGE_INTEGER freq = {0};
    LARGE_INTEGER counter;
    if (freq.QuadPart == 0) {
        QueryPerformanceFrequency(&freq);
    }
    QueryPerformanceCounter(&counter);
    if (freq.QuadPart <= 0) {
        return 0;
    }
    return (uint64_t)(((double)counter.QuadPart * 1000000000.0) / (double)freq.QuadPart);
}
#else
#include <pthread.h>
#include <time.h>

typedef pthread_mutex_t st_mutex_t;
typedef pthread_cond_t st_cond_t;
typedef pthread_t st_thread_t;
typedef pthread_t st_thread_id_t;
static st_thread_id_t st_thread_id(void) { return pthread_self(); }
static bool st_current_id_is(st_thread_id_t id) { return pthread_equal(id, pthread_self()) != 0; }
typedef void *st_thread_ret_t;
#define ST_THREAD_CALL

static void st_mutex_init(st_mutex_t *m) { pthread_mutex_init(m, NULL); }
static void st_mutex_destroy(st_mutex_t *m) { pthread_mutex_destroy(m); }
static void st_mutex_lock(st_mutex_t *m) { pthread_mutex_lock(m); }
static void st_mutex_unlock(st_mutex_t *m) { pthread_mutex_unlock(m); }
static void st_cond_init(st_cond_t *c) {
#if defined(__linux__)
    pthread_condattr_t attr;
    pthread_condattr_init(&attr);
    pthread_condattr_setclock(&attr, CLOCK_MONOTONIC);
    pthread_cond_init(c, &attr);
    pthread_condattr_destroy(&attr);
#else
    pthread_cond_init(c, NULL);
#endif
}
static void st_cond_destroy(st_cond_t *c) { pthread_cond_destroy(c); }
static void st_cond_signal(st_cond_t *c) { pthread_cond_signal(c); }
static void st_cond_broadcast(st_cond_t *c) { pthread_cond_broadcast(c); }
static void st_cond_wait(st_cond_t *c, st_mutex_t *m) {
    (void)pthread_cond_wait(c, m);
}
static void st_cond_wait_ns(st_cond_t *c, st_mutex_t *m, uint64_t ns) {
    const uint64_t max_wait = 365ULL * 86400ULL * 1000000000ULL;
    if (ns > max_wait) ns = max_wait;
#if defined(__APPLE__)
    struct timespec rel;
    rel.tv_sec = (time_t)(ns / 1000000000ULL);
    rel.tv_nsec = (long)(ns % 1000000000ULL);
    (void)pthread_cond_timedwait_relative_np(c, m, &rel);
#elif defined(__linux__)
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    ts.tv_sec += (time_t)(ns / 1000000000ULL);
    ts.tv_nsec += (long)(ns % 1000000000ULL);
    if (ts.tv_nsec >= 1000000000L) {
        ts.tv_sec += 1;
        ts.tv_nsec -= 1000000000L;
    }
    (void)pthread_cond_timedwait(c, m, &ts);
#else
    struct timespec ts;
    clock_gettime(CLOCK_REALTIME, &ts);
    ts.tv_sec += (time_t)(ns / 1000000000ULL);
    ts.tv_nsec += (long)(ns % 1000000000ULL);
    if (ts.tv_nsec >= 1000000000L) {
        ts.tv_sec += 1;
        ts.tv_nsec -= 1000000000L;
    }
    (void)pthread_cond_timedwait(c, m, &ts);
#endif
}
static bool st_thread_start(st_thread_t *t, st_thread_ret_t (ST_THREAD_CALL *fn)(void *), void *arg) {
    SLIME_REC_TLS_FLUSH();
    return pthread_create(t, NULL, fn, arg) == 0;
}
static bool st_thread_is_current(st_thread_t t) { return pthread_equal(t, pthread_self()) != 0; }
static void st_thread_join(st_thread_t t) { (void)pthread_join(t, NULL); }
uint64_t slime_monotonic_now_ns(void) {
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) {
        return 0;
    }
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}
#endif

typedef enum st_task_status_t {
    ST_READY = 0,
    ST_RUNNING = 1,
    ST_PARKED = 2,
    ST_WAIT_RUN = 3
} st_task_status_t;

typedef struct st_fiber_t st_fiber_t;

typedef struct st_task_entry_t {
    slime_task_id_t id;
    slime_task_scope_t *scope;
    st_task_status_t status;
    uint8_t woken;
    uint8_t wg_color;
    bool use_fiber;
    bool fiber_started;
    bool permit_reserved;
    st_fiber_t *fiber;
    slime_lock_t *waiting_lock;
    slime_chan_t *waiting_chan;
    slime_task_frame_t frame;
    slime_task_step_fn step;
    void *task_ctx;
    void (*discard)(void *);
    size_t last_worker;
    /* Entries stay at a stable address until their final poll retires. */
    struct st_task_entry_t *slot_next;
    struct st_task_entry_t *scope_prev;
    struct st_task_entry_t *scope_next;
    struct st_task_entry_t *ready_prev;
    struct st_task_entry_t *ready_next;
} st_task_entry_t;

typedef struct st_queue_t {
    st_mutex_t mu;
    st_task_entry_t *head;
    st_task_entry_t *tail;
    /* Keep one hot stack per worker. Explicit stepping can share queue zero. */
    _Atomic(st_fiber_t *) spare_fiber;
    _Atomic uint8_t nonempty;
    bool waiting;
#if defined(__linux__)
    _Atomic uint32_t park_word;
#endif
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

typedef struct st_scope_waiter_t {
    slime_task_id_t tid;
    struct st_scope_waiter_t *next;
    bool notified;
} st_scope_waiter_t;

struct slime_task_scope_t {
    st_scope_waiter_t *joiners;
    st_scope_waiter_t *submitters;
    slime_task_pool_t *pool;
    size_t remaining;
    size_t max_in_flight;
    size_t max_running;
    size_t running;
    st_task_entry_t *permit_head;
    st_task_entry_t *permit_tail;
    bool closed_world;
    bool deadlocked;
    bool cancelled;
    bool has_trap;
    slime_task_id_t trap_task;
    const char *trap_msg;
    uint8_t *trap_bytes;
    st_task_entry_t *first_task;
    st_task_entry_t *last_task;
};

enum { ST_INLINE_SLOTS = 32 };

struct slime_task_pool_t {
    bool deterministic;
    bool shutdown;
    size_t num_workers;
    size_t started_workers;
    st_thread_t *workers;
    st_queue_t *queues;

    st_mutex_t mu;
    st_cond_t cv;      /* workers only (enables signal-1 wakeups) */
    st_cond_t join_cv; /* scope join_all and chan_destroy waiters */
    uint64_t ready_gen;
    uint64_t earliest_timer_ns;
    uint64_t timer_epoch;
    uint64_t next_task_id;
    uint64_t next_sync_id;
    uint64_t cancel_seq;
    size_t next_worker;
    size_t parked_count;
    size_t retiring;
    size_t waiting_workers;

    st_task_entry_t *inline_slots[ST_INLINE_SLOTS];
    st_task_entry_t **slots; /* bucket heads for live tasks, guarded by mu */
    size_t slots_len;
    size_t slots_cap;

    st_wait_edge_t *waits;
    size_t waits_len;
    size_t waits_cap;
    st_holder_t *holders;
    size_t holders_len;
    size_t holders_cap;

    slime_chan_t *first_chan;
    slime_chan_t *last_chan;

#if !defined(_WIN32) && (defined(__aarch64__) || defined(__x86_64__)) && (defined(__APPLE__) || defined(__linux__))
    st_mutex_t io_mu;
    bool io_started;
    bool io_stop;
    int io_fd;
    int io_wake_rd;
    int io_wake_wr;
    st_thread_t io_thread;
    struct st_io_slot_t *io_slots;
    size_t io_slots_cap;
    struct st_io_wait_t **io_timers;
    size_t io_timers_len;
    size_t io_timers_cap;
#endif

    slime_event_fn hook;
    void *hook_ctx;
};

#if defined(_WIN32)
#define ST_HAS_FIBERS 1

struct st_fiber_t {
    void *handle;
    void *worker_fiber;
    slime_task_id_t tid;
    slime_task_pool_t *pool;
    slime_task_frame_t *frame;
    slime_task_step_fn step;
    void *task_ctx;
    slime_task_poll_t result;
    const char *internal_wait;
    bool done;
};

static _Thread_local st_fiber_t *st_cur_fiber = NULL;

static st_fiber_t *st_get_cur_fiber(void) { return st_cur_fiber; }

static VOID WINAPI st_fiber_trampoline(void *arg) {
    st_fiber_t *f = (st_fiber_t *)arg;
    for (;;) {
        f->result = f->step(f->frame, f->task_ctx);
        f->done = true;
        SLIME_REC_TLS_FLUSH();
        SwitchToFiber(f->worker_fiber);
    }
}

static st_fiber_t *st_fiber_acquire(st_queue_t *worker) {
    st_fiber_t *f = atomic_exchange_explicit(&worker->spare_fiber, NULL, memory_order_acquire);
    if (!f) {
        f = (st_fiber_t *)calloc(1, sizeof(st_fiber_t));
        if (!f) return NULL;
        f->handle = CreateFiberEx(0, 256u * 1024u, FIBER_FLAG_FLOAT_SWITCH, st_fiber_trampoline, f);
        if (!f->handle) {
            free(f);
            return NULL;
        }
    }
    f->done = false;
    f->result = SLIME_POLL_COMPLETED;
    return f;
}

static void st_fiber_free(st_fiber_t *f) {
    if (!f) return;
    DeleteFiber(f->handle);
    free(f);
}

static void st_fiber_release(st_queue_t *worker, st_fiber_t *f) {
    st_fiber_t *old = atomic_exchange_explicit(&worker->spare_fiber, f, memory_order_acq_rel);
    st_fiber_free(old);
}

#elif defined(__aarch64__) || defined(__x86_64__)
#define ST_HAS_FIBERS 1
#ifndef MAP_ANONYMOUS
#define MAP_ANONYMOUS MAP_ANON
#endif

typedef struct st_fiber_ctx_t {
#if defined(__aarch64__)
    uint64_t r[22]; /* x19..x28, x29, x30, sp, d8..d15 */
#else
    uint64_t r[8]; /* rbx, rbp, r12..r15, rsp, rip */
#endif
} st_fiber_ctx_t;

struct st_fiber_t {
    st_fiber_ctx_t ctx;
    st_fiber_ctx_t worker_ctx;
    void *map_base;
    size_t map_size;
    uintptr_t stack_top;
    slime_task_id_t tid;
    slime_task_pool_t *pool;
    slime_task_frame_t *frame;
    slime_task_step_fn step;
    void *task_ctx;
    slime_task_poll_t result;
    /* Non-null only while parked on a dependency internal to the pool.
     * Timers, host events and socket waits can still make progress. */
    const char *internal_wait;
    bool done;
};

static _Thread_local st_fiber_t *st_cur_fiber = NULL;

static __attribute__((noinline)) st_fiber_t *st_get_cur_fiber(void) {
    st_fiber_t *p = st_cur_fiber;
#if defined(__GNUC__)
    __asm__ volatile("" : "+r"(p));
#endif
    return p;
}

extern void st_fiber_swap(st_fiber_ctx_t *from, const st_fiber_ctx_t *to);

#if defined(__aarch64__)
#if defined(__APPLE__)
#define ST_SWAP_SYM "_st_fiber_swap"
#else
#define ST_SWAP_SYM "st_fiber_swap"
#endif
__asm__(
    ".text\n"
    ".p2align 2\n"
    ".globl " ST_SWAP_SYM "\n"
    ST_SWAP_SYM ":\n"
    "  stp x19, x20, [x0, #0]\n"
    "  stp x21, x22, [x0, #16]\n"
    "  stp x23, x24, [x0, #32]\n"
    "  stp x25, x26, [x0, #48]\n"
    "  stp x27, x28, [x0, #64]\n"
    "  stp x29, x30, [x0, #80]\n"
    "  mov x2, sp\n"
    "  str x2, [x0, #96]\n"
    "  stp d8, d9, [x0, #104]\n"
    "  stp d10, d11, [x0, #120]\n"
    "  stp d12, d13, [x0, #136]\n"
    "  stp d14, d15, [x0, #152]\n"
    "  ldp x19, x20, [x1, #0]\n"
    "  ldp x21, x22, [x1, #16]\n"
    "  ldp x23, x24, [x1, #32]\n"
    "  ldp x25, x26, [x1, #48]\n"
    "  ldp x27, x28, [x1, #64]\n"
    "  ldp x29, x30, [x1, #80]\n"
    "  ldr x2, [x1, #96]\n"
    "  mov sp, x2\n"
    "  ldp d8, d9, [x1, #104]\n"
    "  ldp d10, d11, [x1, #120]\n"
    "  ldp d12, d13, [x1, #136]\n"
    "  ldp d14, d15, [x1, #152]\n"
    "  ret\n"
);
#elif defined(__x86_64__)
#if defined(__APPLE__)
#define ST_SWAP_SYM "_st_fiber_swap"
#else
#define ST_SWAP_SYM "st_fiber_swap"
#endif
__asm__(
    ".text\n"
    ".p2align 4\n"
    ".globl " ST_SWAP_SYM "\n"
    ST_SWAP_SYM ":\n"
    "  mov %rbx, 0(%rdi)\n"
    "  mov %rbp, 8(%rdi)\n"
    "  mov %r12, 16(%rdi)\n"
    "  mov %r13, 24(%rdi)\n"
    "  mov %r14, 32(%rdi)\n"
    "  mov %r15, 40(%rdi)\n"
    "  lea 8(%rsp), %rax\n"
    "  mov %rax, 48(%rdi)\n"
    "  mov (%rsp), %rax\n"
    "  mov %rax, 56(%rdi)\n"
    "  mov 0(%rsi), %rbx\n"
    "  mov 8(%rsi), %rbp\n"
    "  mov 16(%rsi), %r12\n"
    "  mov 24(%rsi), %r13\n"
    "  mov 32(%rsi), %r14\n"
    "  mov 40(%rsi), %r15\n"
    "  mov 48(%rsi), %rsp\n"
    "  jmp *56(%rsi)\n"
);
#endif

static void st_fiber_trampoline(void) {
    st_fiber_t *f = st_get_cur_fiber();
    f->result = f->step(f->frame, f->task_ctx);
    f->done = true;
    SLIME_REC_TLS_FLUSH();
    st_fiber_swap(&f->ctx, &f->worker_ctx);
}

static st_fiber_t *st_fiber_acquire(st_queue_t *worker) {
    st_fiber_t *f = atomic_exchange_explicit(&worker->spare_fiber, NULL, memory_order_acquire);
    if (!f) {
        long ps = sysconf(_SC_PAGESIZE);
        size_t guard = (ps > 0) ? (size_t)ps : 4096u;
        size_t stack_sz = 256u * 1024u;
        size_t total = guard + stack_sz;
        void *base = mmap(NULL, total, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
        if (base == MAP_FAILED) {
            return NULL;
        }
        if (mprotect(base, guard, PROT_NONE) != 0) {
            munmap(base, total);
            return NULL;
        }
        f = (st_fiber_t *)calloc(1, sizeof(st_fiber_t));
        if (!f) {
            munmap(base, total);
            return NULL;
        }
        f->map_base = base;
        f->map_size = total;
        f->stack_top = ((uintptr_t)base + total) & ~(uintptr_t)15u;
    }
    memset(&f->ctx, 0, sizeof(f->ctx));
#if defined(__aarch64__)
    f->ctx.r[11] = (uint64_t)(uintptr_t)st_fiber_trampoline;
    f->ctx.r[12] = (uint64_t)f->stack_top;
#else
    uintptr_t sp = f->stack_top - 8u;
    *(uint64_t *)sp = 0u;
    f->ctx.r[6] = (uint64_t)sp;
    f->ctx.r[7] = (uint64_t)(uintptr_t)st_fiber_trampoline;
#endif
    f->done = false;
    f->result = SLIME_POLL_COMPLETED;
    return f;
}

static void st_fiber_free(st_fiber_t *f) {
    if (!f) {
        return;
    }
    if (f->map_base) {
        munmap(f->map_base, f->map_size);
    }
    free(f);
}

static void st_fiber_release(st_queue_t *worker, st_fiber_t *f) {
    st_fiber_t *old = atomic_exchange_explicit(&worker->spare_fiber, f, memory_order_acq_rel);
    st_fiber_free(old);
}
#else
#define ST_HAS_FIBERS 0
#endif

#if ST_HAS_FIBERS
static void st_fiber_yield(st_fiber_t *f) {
    /* Flush per-thread recording events before a fiber can resume on another
     * worker thread; otherwise a response event staged here could be written
     * after a close event from the worker that resumes the fiber. */
    SLIME_REC_TLS_FLUSH();
#if defined(_WIN32)
    SwitchToFiber(f->worker_fiber);
#else
    st_fiber_swap(&f->ctx, &f->worker_ctx);
#endif
}
#endif

typedef struct st_worker_arg_t {
    slime_task_pool_t *pool;
    size_t idx;
} st_worker_arg_t;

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

/* A parked task has no queue links in use. Claim it under the pool lock
 * and stage it on a private list until the channel has finished updating
 * its waiters. A simultaneous cancel sees ST_READY and cannot enqueue twice. */
typedef struct st_wakes_t {
    st_task_entry_t *first;
    st_task_entry_t *last;
} st_wakes_t;

static void stage_wake_locked(st_wakes_t *wakes, slime_task_pool_t *pool, slime_task_id_t tid) {
    st_task_entry_t *e = slot_get_locked(pool, tid);
    if (!e) return;
    if (e->status == ST_RUNNING) {
        e->woken = 1;
    } else if (e->status == ST_PARKED) {
        e->status = ST_READY;
        e->woken = 0;
        pool->parked_count--;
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

static void pool_notify_locked(slime_task_pool_t *pool, size_t n_woken) {
    pool->ready_gen++;
    if (pool->waiting_workers == 0) {
        return;
    }
#if defined(__linux__)
    if (!pool->deterministic) {
        if (n_woken == 1) {
            int wi = pool_claim_one_wake_locked(pool, pool->num_workers);
            if (wi >= 0) st_futex_wake_one((uint32_t *)&pool->queues[wi].park_word);
        } else {
            size_t ids[64];
            size_t nw = pool_claim_all_wakes_locked(pool, ids, 64);
            pool_flush_wakes(pool, ids, nw);
        }
        return;
    }
#endif
    if (n_woken == 1) {
        st_cond_signal(&pool->cv);
    } else {
        st_cond_broadcast(&pool->cv);
    }
}

static void publish_wakes_locked(st_wakes_t *wakes, slime_task_pool_t *pool) {
    if (!wakes->first) return;
    size_t n_woken = 0;
    size_t pref = pool->num_workers;
    for (st_task_entry_t *e = wakes->first; e;) {
        st_task_entry_t *next = e->ready_next;
        size_t target = (e->last_worker < pool->num_workers)
            ? e->last_worker
            : (pool->next_worker++ % pool->num_workers);
        if (n_woken == 0) pref = target;
        queue_push(&pool->queues[target], e);
        n_woken++;
        e = next;
    }
    pool->ready_gen++;
    if (pool->waiting_workers == 0) {
        return;
    }
#if defined(__linux__)
    if (!pool->deterministic) {
        if (n_woken == 1) {
            int wi = pool_claim_one_wake_locked(pool, pref);
            if (wi >= 0) st_futex_wake_one((uint32_t *)&pool->queues[wi].park_word);
        } else {
            size_t ids[64];
            size_t nw = pool_claim_all_wakes_locked(pool, ids, 64);
            pool_flush_wakes(pool, ids, nw);
        }
        return;
    }
#endif
    (void)pref;
    if (n_woken == 1) {
        st_cond_signal(&pool->cv);
    } else {
        st_cond_broadcast(&pool->cv);
    }
}

static void publish_wakes(st_wakes_t *wakes, slime_task_pool_t *pool) {
    if (!wakes->first) return;
#if defined(__linux__)
    if (!pool->deterministic) {
        size_t ids[64];
        size_t nw = 0;
        int single_wi = -1;
        st_mutex_lock(&pool->mu);
        size_t n_woken = 0;
        size_t pref = pool->num_workers;
        for (st_task_entry_t *e = wakes->first; e;) {
            st_task_entry_t *next = e->ready_next;
            size_t target = (e->last_worker < pool->num_workers)
                ? e->last_worker
                : (pool->next_worker++ % pool->num_workers);
            if (n_woken == 0) pref = target;
            queue_push(&pool->queues[target], e);
            n_woken++;
            e = next;
        }
        pool->ready_gen++;
        if (pool->waiting_workers > 0) {
            if (n_woken == 1) {
                single_wi = pool_claim_one_wake_locked(pool, pref);
            } else {
                nw = pool_claim_all_wakes_locked(pool, ids, 64);
            }
        }
        st_mutex_unlock(&pool->mu);
        if (single_wi >= 0) st_futex_wake_one((uint32_t *)&pool->queues[single_wi].park_word);
        else if (nw > 0) pool_flush_wakes(pool, ids, nw);
        return;
    }
#endif
    st_mutex_lock(&pool->mu);
    publish_wakes_locked(wakes, pool);
    st_mutex_unlock(&pool->mu);
}

static void wake_task(slime_task_pool_t *pool, slime_task_id_t tid) {
    st_wakes_t wakes = {0};
#if defined(__linux__)
    if (!pool->deterministic) {
        int single_wi = -1;
        st_mutex_lock(&pool->mu);
        stage_wake_locked(&wakes, pool, tid);
        if (wakes.first) {
            st_task_entry_t *e = wakes.first;
            size_t target = (e->last_worker < pool->num_workers)
                ? e->last_worker
                : (pool->next_worker++ % pool->num_workers);
            queue_push(&pool->queues[target], e);
            pool->ready_gen++;
            single_wi = pool_claim_one_wake_locked(pool, target);
        }
        st_mutex_unlock(&pool->mu);
        if (single_wi >= 0) {
            st_futex_wake_one((uint32_t *)&pool->queues[single_wi].park_word);
        }
        return;
    }
#endif
    st_mutex_lock(&pool->mu);
    stage_wake_locked(&wakes, pool, tid);
    publish_wakes_locked(&wakes, pool);
    st_mutex_unlock(&pool->mu);
}

static void lock_remove_waiter(slime_lock_t *lock, slime_task_id_t tid);
static void chan_remove_waiter(slime_chan_t *chan, slime_task_id_t tid);

/* A child can finish between registration and the parent's context switch.
 * stage_wake_locked preserves this early wake on the running parent. */
static void scope_wake_list_locked(slime_task_pool_t *pool, st_scope_waiter_t **list) {
    st_wakes_t wakes = {0};
    while (*list) {
        st_scope_waiter_t *waiter = *list;
        *list = waiter->next;
        waiter->notified = true;
        stage_wake_locked(&wakes, pool, waiter->tid);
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

static void cancel_scope_tasks(slime_task_pool_t *pool, slime_task_scope_t *scope) {
    st_wakes_t wakes = {0};
    st_mutex_lock(&pool->mu);
    scope->cancelled = true;
    scope_wake_waiters_locked(scope);
    st_cond_broadcast(&pool->join_cv);
    for (st_task_entry_t *e = scope->first_task; e; e = e->scope_next) {
        e->frame.cancelled = 1;
        if (e->status == ST_PARKED) stage_wake_locked(&wakes, pool, e->id);
    }
    publish_wakes_locked(&wakes, pool);
    st_mutex_unlock(&pool->mu);
}

/* Only the external submitter of a closed group may conclude that admission
 * is blocked. A nested fiber cannot know whether its parent will spawn more
 * work. The pool mutex protects the transition to PARKED and all wakeups. */
static bool closed_deadlock_locked(slime_task_scope_t *scope) {
#if ST_HAS_FIBERS
    slime_task_pool_t *pool = scope->pool;
    if (!scope->closed_world || scope->cancelled || pool->retiring ||
        !pool->slots_len || pool->parked_count != pool->slots_len) return false;
    for (size_t i = 0; i < pool->slots_cap; ++i) {
        for (st_task_entry_t *e = pool->slots[i]; e; e = e->slot_next) {
            if (!e->scope->closed_world || e->frame.cancelled ||
                !e->fiber || !e->fiber->internal_wait) return false;
        }
    }
    fprintf(stderr, "task deadlock: no runnable child, timer or external wait\n");
    for (size_t i = 0; i < pool->slots_cap; ++i) {
        for (st_task_entry_t *e = pool->slots[i]; e; e = e->slot_next) {
            fprintf(stderr, "task #%llu waits for %s\n",
                    (unsigned long long)e->id, e->fiber->internal_wait);
        }
    }
    return true;
#else
    (void)scope;
    return false;
#endif
}

static void scope_wait_locked(slime_task_scope_t *scope, st_scope_waiter_t **list) {
    slime_task_pool_t *pool = scope->pool;
#if ST_HAS_FIBERS
    st_fiber_t *fib = st_get_cur_fiber();
    if (fib && fib->pool == pool) {
        st_scope_waiter_t waiter = {fib->tid, *list, false};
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
    e->status = ST_WAIT_RUN;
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
    next->status = ST_READY;
    next->permit_reserved = true;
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
    if (!e || e->status != ST_READY) {
        st_mutex_unlock(&pool->mu);
        return false;
    }
    if (!acquire_running_locked(e)) {
        st_mutex_unlock(&pool->mu);
        return true;
    }
    e->status = ST_RUNNING;
    e->woken = 0;
    e->last_worker = widx;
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
                f = st_fiber_acquire(&pool->queues[widx]);
                if (!f) {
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
                st_fiber_t *prev = st_cur_fiber;
                st_cur_fiber = f;
#if defined(_WIN32)
                bool converted = !IsThreadAFiber();
                if (converted && !ConvertThreadToFiberEx(NULL, FIBER_FLAG_FLOAT_SWITCH)) {
                    st_cur_fiber = prev;
                    poll = SLIME_POLL_TRAPPED;
                } else {
                    f->worker_fiber = GetCurrentFiber();
                    SwitchToFiber(f->handle);
                    st_cur_fiber = prev;
                    if (converted) ConvertFiberToThread();
                    if (f->done) {
                        poll = f->result;
                        st_mutex_lock(&pool->mu);
                        e->fiber = NULL;
                        st_mutex_unlock(&pool->mu);
                        st_fiber_release(&pool->queues[widx], f);
                    } else {
                        poll = SLIME_POLL_PENDING;
                    }
                }
#else
                st_fiber_swap(&f->worker_ctx, &f->ctx);
                st_cur_fiber = prev;
                if (f->done) {
                    poll = f->result;
                    st_mutex_lock(&pool->mu);
                    e->fiber = NULL;
                    st_mutex_unlock(&pool->mu);
                    st_fiber_release(&pool->queues[widx], f);
                } else {
                    poll = SLIME_POLL_PENDING;
                }
#endif
            }
        }
    } else
#endif
    if (cancelled) {
        poll = SLIME_POLL_CANCELLED;
    } else if (step) {
        e->discard = NULL;
        poll = step(&e->frame, task_ctx);
    } else {
        poll = SLIME_POLL_COMPLETED;
    }

    if (poll == SLIME_POLL_YIELDED) {
        st_mutex_lock(&pool->mu);
        release_running_locked(scope);
        e->status = ST_READY;
        st_mutex_unlock(&pool->mu);
        queue_push(&pool->queues[widx], e);
        st_mutex_lock(&pool->mu);
        pool_notify_locked(pool, 1);
        st_mutex_unlock(&pool->mu);
    } else if (poll == SLIME_POLL_PENDING) {
        bool requeue = false;
        st_mutex_lock(&pool->mu);
        release_running_locked(scope);
        /* Deliver a cancellation racing this poll once. A resumed parent
         * can still need to park until cancelled children finish unwinding. */
        if ((!cancelled && e->frame.cancelled) || e->woken) {
            e->woken = 0;
            e->status = ST_READY;
            requeue = true;
        } else {
            e->status = ST_PARKED;
            pool->parked_count++;
            if (scope->closed_world && pool->parked_count == pool->slots_len)
                st_cond_broadcast(&pool->join_cv);
        }
        st_mutex_unlock(&pool->mu);
        if (requeue) {
            queue_push(&pool->queues[widx], e);
            st_mutex_lock(&pool->mu);
            pool_notify_locked(pool, 1);
            st_mutex_unlock(&pool->mu);
        }
    } else {
        if (e->discard) {
            e->discard(task_ctx);
            e->discard = NULL;
        }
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
        wc = e->waiting_chan;
        wg_remove_task_locked(pool, tid);
        release_running_locked(scope);
        pool->retiring++;
        task_retire_locked(pool, e);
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
                /* The reported message may point into the task's frame. */
                scope->trap_bytes = e->frame.bytes;
                e->frame.bytes = NULL;
                scope->cancelled = true;
            }
            st_mutex_unlock(&pool->mu);
            /* Cancel siblings before decrementing scope->remaining so join_all
             * cannot return and destroy scope during the cancellation walk. */
            cancel_scope_tasks(pool, scope);
        }
        task_free(e);
        st_mutex_lock(&pool->mu);
        pool->retiring--;
        if (scope->remaining > 0) {
            scope->remaining--;
        }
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
    for (;;) {
        st_mutex_lock(&pool->mu);
        if (pool->shutdown) {
            st_mutex_unlock(&pool->mu);
            break;
        }
        uint64_t seen_gen = pool->ready_gen;
        uint64_t wake_at = pool->earliest_timer_ns;
        st_mutex_unlock(&pool->mu);

        if (wake_at != UINT64_MAX) {
            uint64_t now = slime_monotonic_now_ns();
            if (now >= wake_at) {
                slime_task_pool_fire_expired_timers(pool, now);
            }
        }
        slime_task_id_t tid = 0;
        if (pop_any(pool, idx, &tid)) {
            (void)run_one_task(pool, tid, idx);
            continue;
        }
        st_mutex_lock(&pool->mu);
        if (!pool->shutdown && pool->ready_gen == seen_gen) {
            uint64_t dl = pool->earliest_timer_ns;
            pool->waiting_workers++;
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
            pool->waiting_workers--;
#else
            if (dl == UINT64_MAX) {
                st_cond_wait(&pool->cv, &pool->mu);
            } else {
                uint64_t now = slime_monotonic_now_ns();
                if (now < dl) {
                    st_cond_wait_ns(&pool->cv, &pool->mu, dl - now);
                }
            }
            pool->waiting_workers--;
#endif
        }
        st_mutex_unlock(&pool->mu);
    }
    return (st_thread_ret_t)0;
}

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
    pool->hook = hook;
    pool->hook_ctx = hook_ctx;
    st_mutex_init(&pool->mu);
    st_cond_init(&pool->cv);
    st_cond_init(&pool->join_cv);
#if ST_HAS_FIBERS && (defined(__APPLE__) || defined(__linux__))
    st_mutex_init(&pool->io_mu);
    pool->io_fd = -1;
    pool->io_wake_rd = -1;
    pool->io_wake_wr = -1;
#endif
    pool->queues = (st_queue_t *)calloc(pool->num_workers, sizeof(st_queue_t));
    if (!pool->queues) {
#if ST_HAS_FIBERS && (defined(__APPLE__) || defined(__linux__))
        st_mutex_destroy(&pool->io_mu);
#endif
        st_cond_destroy(&pool->join_cv);
        st_cond_destroy(&pool->cv);
        st_mutex_destroy(&pool->mu);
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
    st_mutex_lock(&pool->io_mu);
    pool->io_stop = true;
    st_mutex_unlock(&pool->io_mu);
    if (pool->io_started) {
        io_interrupt(pool->io_wake_wr);
        st_thread_join(pool->io_thread);
    }
#endif
    if (pool->workers) {
        for (size_t i = 0; i < pool->started_workers; i++) {
            st_thread_join(pool->workers[i]);
        }
        free(pool->workers);
    }
#if ST_HAS_FIBERS && (defined(__APPLE__) || defined(__linux__))
    if (pool->io_fd >= 0) close(pool->io_fd);
    if (pool->io_wake_rd >= 0) close(pool->io_wake_rd);
    if (pool->io_wake_wr >= 0) close(pool->io_wake_wr);
    free(pool->io_slots);
    free(pool->io_timers);
    st_mutex_destroy(&pool->io_mu);
#endif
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
            st_fiber_free(atomic_load(&pool->queues[i].spare_fiber));
#endif
            st_mutex_destroy(&pool->queues[i].mu);
        }
        free(pool->queues);
    }
    st_cond_destroy(&pool->join_cv);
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
    for (size_t i = 0; i < pool->slots_cap; i++) {
        for (st_task_entry_t *e = pool->slots[i]; e; e = e->slot_next) {
            bytes += sizeof(st_task_entry_t) + e->frame.byte_len;
            /* Running callbacks can grow their cleanup list without pool->mu. */
            if (e->status != ST_RUNNING) {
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

void slime_task_scope_set_limit(slime_task_scope_t *scope, size_t max_in_flight) {
    if (!scope || !scope->pool) {
        return;
    }
    st_mutex_lock(&scope->pool->mu);
    scope->max_in_flight = max_in_flight;
    scope_wake_waiters_locked(scope);
    st_cond_broadcast(&scope->pool->join_cv);
    st_mutex_unlock(&scope->pool->mu);
}

void slime_task_scope_destroy(slime_task_scope_t *scope) {
    if (!scope) {
        return;
    }
    free(scope->trap_bytes);
    free(scope);
}

static slime_task_id_t task_scope_spawn_internal(
    slime_task_scope_t *scope,
    uint32_t frame_bytes,
    const char *call_site,
    slime_task_step_fn step,
    void *task_ctx,
    bool use_fiber,
    void (*discard)(void *)) {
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
    atomic_init(&e->frame.cancelled, 0);
    e->scope = scope;
    e->status = ST_READY;
    e->use_fiber = use_fiber;
    e->step = step;
    e->task_ctx = task_ctx;
    e->discard = discard;

    size_t qidx;
    st_mutex_lock(&pool->mu);
    /* Enforce bounded concurrency (`tasks(max: N)`) before admitting another task. */
    while (scope->max_in_flight > 0 && scope->remaining >= scope->max_in_flight && !scope->cancelled) {
        if (pool->deterministic) {
            st_mutex_unlock(&pool->mu);
            slime_task_id_t pumped = 0;
            if (queue_pop_front(&pool->queues[0], &pumped)) {
                (void)run_one_task(pool, pumped, 0);
            } else {
                /* Only the deterministic driver can supply the missing wake. */
                task_free(e);
                return 0;
            }
            st_mutex_lock(&pool->mu);
        } else {
            scope_wait_locked(scope, &scope->submitters);
        }
    }
    if (scope->cancelled || !task_admit_locked(pool, e)) {
        st_mutex_unlock(&pool->mu);
        task_free(e);
        return 0;
    }
    slime_task_id_t id = e->id;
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

    e->last_worker = qidx;
    queue_push(&pool->queues[qidx], e);
    st_mutex_lock(&pool->mu);
    pool->ready_gen++;
#if defined(__linux__)
    if (!pool->deterministic) {
        int wi = pool_claim_one_wake_locked(pool, qidx);
        st_mutex_unlock(&pool->mu);
        if (wi >= 0) st_futex_wake_one((uint32_t *)&pool->queues[wi].park_word);
        return id;
    }
#endif
    if (pool->waiting_workers) st_cond_signal(&pool->cv);
    st_mutex_unlock(&pool->mu);
    return id;
}

slime_task_id_t slime_task_scope_spawn(
    slime_task_scope_t *scope,
    uint32_t frame_bytes,
    const char *call_site,
    slime_task_step_fn step,
    void *task_ctx) {
    return task_scope_spawn_internal(scope, frame_bytes, call_site, step, task_ctx, false, NULL);
}

slime_task_id_t slime_task_scope_spawn_fiber_guarded(
    slime_task_scope_t *scope,
    uint32_t frame_bytes,
    const char *call_site,
    slime_task_step_fn step,
    void *task_ctx,
    void (*discard)(void *)) {
    return task_scope_spawn_internal(scope, frame_bytes, call_site, step, task_ctx, true, discard);
}

slime_task_id_t slime_task_scope_spawn_fiber(
    slime_task_scope_t *scope,
    uint32_t frame_bytes,
    const char *call_site,
    slime_task_step_fn step,
    void *task_ctx) {
    return task_scope_spawn_internal(scope, frame_bytes, call_site, step, task_ctx, true, NULL);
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
                /* No runnable work is not a successful join. The driver can
                 * deliver an external event or cancel and then retry. */
                return SLIME_SCOPE_ERR;
            }
        }
    } else {
        for (;;) {
            st_mutex_lock(&pool->mu);
            if (scope->remaining == 0) {
                st_mutex_unlock(&pool->mu);
                break;
            }
            scope_wait_locked(scope, &scope->joiners);
            st_mutex_unlock(&pool->mu);
        }
    }
    st_mutex_lock(&pool->mu);
    bool has_trap = scope->has_trap;
    bool deadlocked = scope->deadlocked;
    if (has_trap) {
        if (out_trap_task) {
            *out_trap_task = scope->trap_task;
        }
        if (out_trap_msg) {
            *out_trap_msg = scope->trap_msg;
        }
    }
    st_mutex_unlock(&pool->mu);
    if (has_trap) return SLIME_SCOPE_TRAPPED;
    return deadlocked ? SLIME_SCOPE_DEADLOCK : SLIME_SCOPE_OK;
}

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

/* Caller holds c->mu. Updates pool->earliest_timer_ns and wakes workers only
 * when this deadline is strictly earlier than the currently armed timer. */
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
    st_mutex_lock(&pool->mu);
    if (deadline_ns < pool->earliest_timer_ns) {
        pool->earliest_timer_ns = deadline_ns;
        pool->timer_epoch++;
        pool_notify_locked(pool, 1);
    }
    st_mutex_unlock(&pool->mu);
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
        st_blk_node_t *br = blk_pop_head(&chan->blk_recv_head, &chan->blk_recv_tail, &chan->blk_recv_len);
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
            goto sent_ok;
        }
        st_mutex_unlock(&chan->pool->mu);
    } else if (chan->len == 0 && chan->blk_recv_head) {
        st_blk_node_t *br = blk_pop_head(&chan->blk_recv_head, &chan->blk_recv_tail, &chan->blk_recv_len);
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
        goto sent_ok;
    } else if (chan->len < chan->cap) {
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
        goto sent_ok;
    }

    if (has_deadline && now_ns >= deadline_ns) {
        st_mutex_unlock(&chan->mu);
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
            return 0;
        }
    }
    if (!reserve_send_result_locked(chan)) {
        st_mutex_unlock(&chan->mu);
        if (out_rejected) {
            memcpy(out_rejected, item, chan->elem_size);
        }
        return SLIME_CHAN_NO_MEMORY;
    }
    uint8_t *copy = (uint8_t *)malloc(chan->elem_size);
    if (!copy) {
        st_mutex_unlock(&chan->mu);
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

int slime_chan_try_send_owned(slime_chan_t *chan, const void *item, void *out_rejected) {
    if (!chan || !item) {
        return -1;
    }
    slime_task_id_t wake_recv = 0;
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
        st_blk_node_t *br = blk_pop_head(&chan->blk_recv_head, &chan->blk_recv_tail, &chan->blk_recv_len);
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
            if (btid != 0) {
                wake_task(chan->pool, btid);
            }
            return 1;
        }
        st_mutex_lock(&chan->pool->mu);
        slime_task_id_t rtid = first_live_recv_waiter_locked(chan);
        if (rtid == 0) {
            chan->rejected_full_total++;
            st_mutex_unlock(&chan->pool->mu);
            st_mutex_unlock(&chan->mu);
            if (out_rejected) {
                memcpy(out_rejected, item, chan->elem_size);
            }
            return 0;
        }
        deliver_handoff_locked(chan, rtid, item);
        seq = ++chan->seq;
        chan->sent_total++;
        wake_recv = rtid;
        st_mutex_unlock(&chan->pool->mu);
        st_mutex_unlock(&chan->mu);
    } else {
        if (chan->len == 0 && chan->blk_recv_head) {
            st_blk_node_t *br = blk_pop_head(&chan->blk_recv_head, &chan->blk_recv_tail, &chan->blk_recv_len);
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
            if (btid != 0) {
                wake_task(chan->pool, btid);
            }
            return 1;
        }
        if (chan->len >= chan->cap) {
            chan->rejected_full_total++;
            st_mutex_unlock(&chan->mu);
            if (out_rejected) {
                memcpy(out_rejected, item, chan->elem_size);
            }
            return 0;
        }
        size_t tail = (chan->head + chan->len) % chan->cap;
        memcpy(chan->buf + tail * chan->elem_size, item, chan->elem_size);
        chan->len++;
        note_peak_len(chan);
        seq = ++chan->seq;
        chan->sent_total++;
        chan_notify_locked(chan);
        chan_signal_wake_locked(chan);
        st_mutex_lock(&chan->pool->mu);
        wake_recv = pop_live_recv_waiter_locked(chan);
        st_mutex_unlock(&chan->pool->mu);
        st_mutex_unlock(&chan->mu);
    }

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

int slime_chan_try_send(slime_chan_t *chan, const void *item) {
    return slime_chan_try_send_owned(chan, item, NULL);
}

int slime_chan_recv_state(slime_chan_t *chan, void *out_item) {
    if (!chan || !out_item) {
        return -1;
    }
    slime_task_id_t wake_sender = 0;
    uint64_t rseq = 0;
    uint64_t sseq = 0;
    st_mutex_lock(&chan->mu);
    if (chan->len == 0) {
        if (chan->cap == 0 && chan->blk_send_head) {
            st_blk_node_t *bs = blk_pop_head(&chan->blk_send_head, &chan->blk_send_tail, &chan->blk_send_len);
            memcpy(out_item, bs->src, chan->elem_size);
            bs->done = true;
            slime_task_id_t btid = bs->tid;
            chan->sent_total++;
            chan->recv_total++;
            if (btid == 0) {
                chan_notify_locked(chan);
            }
            st_mutex_unlock(&chan->mu);
            if (btid != 0) {
                wake_task(chan->pool, btid);
            }
            return 1;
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
                st_mutex_unlock(&chan->pool->mu);
                st_mutex_unlock(&chan->mu);
                goto recv_done;
            }
            st_mutex_unlock(&chan->pool->mu);
        }
        int rc = chan->closed ? -1 : 0;
        st_mutex_unlock(&chan->mu);
        return rc;
    }
    memcpy(out_item, chan->buf + chan->head * chan->elem_size, chan->elem_size);
    chan->head = (chan->head + 1) % chan->cap;
    chan->len--;
    chan_notify_locked(chan);
    rseq = ++chan->seq;
    chan->recv_total++;
    if (chan->blk_send_head) {
        st_blk_node_t *bs = blk_pop_head(&chan->blk_send_head, &chan->blk_send_tail, &chan->blk_send_len);
        size_t tail = (chan->head + chan->len) % chan->cap;
        memcpy(chan->buf + tail * chan->elem_size, bs->src, chan->elem_size);
        chan->len++;
        note_peak_len(chan);
        sseq = ++chan->seq;
        chan->sent_total++;
        bs->done = true;
        wake_sender = bs->tid;
        if (wake_sender == 0) {
            chan_notify_locked(chan);
        }
        chan_signal_wake_locked(chan);
        slime_task_id_t wake_next_recv = chan->blk_recv_head ? chan->blk_recv_head->tid : 0;
        st_mutex_unlock(&chan->mu);
        if (wake_next_recv != 0) {
            wake_task(chan->pool, wake_next_recv);
        }
        goto recv_done;
    }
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
        size_t tail = (chan->head + chan->len) % chan->cap;
        memcpy(chan->buf + tail * chan->elem_size, s.item, chan->elem_size);
        free(s.item);
        chan->len++;
        note_peak_len(chan);
        sseq = ++chan->seq;
        chan->sent_total++;
        wake_sender = s.task_id;
        record_send_res_locked(chan, wake_sender, 1, NULL);
        chan_signal_wake_locked(chan);
        break;
    }
    st_mutex_unlock(&chan->pool->mu);
    st_mutex_unlock(&chan->mu);

recv_done: {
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
    ev.task_id = 0;
    ev.sync_id = chan->id;
    ev.resource_slot = 0;
    ev.seq = rseq;
    ev.label = chan->label;
    emit_event(chan->pool, ev);
    if (wake_sender != 0) {
        wake_task(chan->pool, wake_sender);
    }
    return 1;
}
}

int slime_chan_try_recv(slime_chan_t *chan, void *out_item) {
    return slime_chan_recv_state(chan, out_item);
}

bool slime_chan_cancel_send_waiter(slime_chan_t *chan, slime_task_id_t task_id, void *out_rejected) {
    if (!chan) {
        return false;
    }
    uint8_t *removed = NULL;
    st_mutex_lock(&chan->mu);
    for (size_t i = 0; i < chan->sw_len; i++) {
        if (chan->send_waiters[i].task_id == task_id) {
            removed = chan->send_waiters[i].item;
            memmove(chan->send_waiters + i, chan->send_waiters + i + 1, (chan->sw_len - i - 1) * sizeof(st_chan_sender_t));
            chan->sw_len--;
            st_mutex_lock(&chan->pool->mu);
            st_task_entry_t *se = slot_get_locked(chan->pool, task_id);
            if (se && se->waiting_chan == chan) {
                se->waiting_chan = NULL;
            }
            wg_clear_wait_locked(chan->pool, task_id);
            st_mutex_unlock(&chan->pool->mu);
            break;
        }
    }
    st_mutex_unlock(&chan->mu);
    if (!removed) {
        return false;
    }
    if (out_rejected) {
        memcpy(out_rejected, removed, chan->elem_size);
    }
    free(removed);
    return true;
}

bool slime_chan_cancel_recv_waiter(slime_chan_t *chan, slime_task_id_t task_id, void *out_item) {
    if (!chan) {
        return false;
    }
    st_mutex_lock(&chan->mu);
    remove_recv_locked(chan, task_id);
    (void)take_recv_timed_out_locked(chan, task_id);
    st_mutex_lock(&chan->pool->mu);
    st_task_entry_t *re = slot_get_locked(chan->pool, task_id);
    if (re && re->waiting_chan == chan) {
        re->waiting_chan = NULL;
    }
    wg_clear_wait_locked(chan->pool, task_id);
    st_mutex_unlock(&chan->pool->mu);
    uint8_t *handoff = take_recv_handoff_locked(chan, task_id);
    st_mutex_unlock(&chan->mu);
    if (!handoff) {
        return false;
    }
    if (out_item) {
        memcpy(out_item, handoff, chan->elem_size);
    }
    free(handoff);
    return true;
}

static void finish_poll_wait_locked(slime_chan_t *chan, slime_task_id_t tid, st_wakes_t *wakes) {
    st_task_entry_t *e = slot_get_locked(chan->pool, tid);
    if (e && e->waiting_chan == chan) e->waiting_chan = NULL;
    wg_clear_wait_locked(chan->pool, tid);
    stage_wake_locked(wakes, chan->pool, tid);
}

static size_t chan_expire_waiters_and_min(slime_chan_t *chan, uint64_t now_ns, uint64_t *out_min_deadline) {
    if (!chan) {
        if (out_min_deadline) *out_min_deadline = UINT64_MAX;
        return 0;
    }
    st_wakes_t wakes = {0};
    size_t expired = 0;
    uint64_t min_dl = UINT64_MAX;
    st_mutex_lock(&chan->mu);
    for (size_t i = 0; i < chan->sw_len; ) {
        if (chan->send_waiters[i].has_deadline && now_ns >= chan->send_waiters[i].deadline_ns) {
            slime_task_id_t tid = chan->send_waiters[i].task_id;
            uint8_t *item = chan->send_waiters[i].item;
            memmove(chan->send_waiters + i, chan->send_waiters + i + 1, (chan->sw_len - i - 1) * sizeof(st_chan_sender_t));
            chan->sw_len--;
            record_send_res_locked(chan, tid, -2, item);
            st_mutex_lock(&chan->pool->mu);
            finish_poll_wait_locked(chan, tid, &wakes);
            st_mutex_unlock(&chan->pool->mu);
            expired++;
        } else {
            if (chan->send_waiters[i].has_deadline && chan->send_waiters[i].deadline_ns < min_dl) {
                min_dl = chan->send_waiters[i].deadline_ns;
            }
            i++;
        }
    }
    for (size_t i = 0; i < chan->rw_len; ) {
        if (chan->recv_waiters[i].has_deadline && now_ns >= chan->recv_waiters[i].deadline_ns) {
            slime_task_id_t tid = chan->recv_waiters[i].task_id;
            remove_recv_at_locked(chan, i);
            chan->recv_timed_out[chan->rto_len++] = tid;
            st_mutex_lock(&chan->pool->mu);
            finish_poll_wait_locked(chan, tid, &wakes);
            st_mutex_unlock(&chan->pool->mu);
            expired++;
        } else {
            if (chan->recv_waiters[i].has_deadline && chan->recv_waiters[i].deadline_ns < min_dl) {
                min_dl = chan->recv_waiters[i].deadline_ns;
            }
            i++;
        }
    }
    for (st_blk_node_t *n = chan->blk_send_head; n; ) {
        st_blk_node_t *next = n->next;
        if (n->has_deadline && now_ns >= n->deadline_ns) {
            slime_task_id_t tid = n->tid;
            blk_unlink(&chan->blk_send_head, &chan->blk_send_tail, &chan->blk_send_len, n);
            n->timed_out = true;
            if (tid == 0) {
                chan_notify_locked(chan);
            } else {
                st_mutex_lock(&chan->pool->mu);
                stage_wake_locked(&wakes, chan->pool, tid);
                st_mutex_unlock(&chan->pool->mu);
                expired++;
            }
        } else if (n->tid != 0 && n->has_deadline && n->deadline_ns < min_dl) {
            min_dl = n->deadline_ns;
        }
        n = next;
    }
    for (st_blk_node_t *n = chan->blk_recv_head; n; ) {
        st_blk_node_t *next = n->next;
        if (n->has_deadline && now_ns >= n->deadline_ns) {
            slime_task_id_t tid = n->tid;
            blk_unlink(&chan->blk_recv_head, &chan->blk_recv_tail, &chan->blk_recv_len, n);
            n->timed_out = true;
            if (tid == 0) {
                chan_notify_locked(chan);
            } else {
                st_mutex_lock(&chan->pool->mu);
                stage_wake_locked(&wakes, chan->pool, tid);
                st_mutex_unlock(&chan->pool->mu);
                expired++;
            }
        } else if (n->tid != 0 && n->has_deadline && n->deadline_ns < min_dl) {
            min_dl = n->deadline_ns;
        }
        n = next;
    }
    chan->earliest_deadline_ns = min_dl;
    st_mutex_unlock(&chan->mu);
    publish_wakes(&wakes, chan->pool);
    if (out_min_deadline) *out_min_deadline = min_dl;
    return expired;
}

size_t slime_chan_expire_waiters(slime_chan_t *chan, uint64_t now_ns) {
    return chan_expire_waiters_and_min(chan, now_ns, NULL);
}

void slime_chan_get_stats(slime_chan_t *chan, slime_chan_stats_t *out_stats) {
    if (!chan || !out_stats) {
        return;
    }
    st_mutex_lock(&chan->mu);
    out_stats->len = chan->len;
    out_stats->cap = chan->cap;
    out_stats->closed = chan->closed;
    out_stats->send_waiters = chan->sw_len + chan->blk_send_len;
    out_stats->recv_waiters = chan->rw_len + chan->blk_recv_len;
    out_stats->peak_len = chan->peak_len;
    out_stats->peak_send_waiters = chan->peak_send_waiters;
    out_stats->peak_recv_waiters = chan->peak_recv_waiters;
    out_stats->sent_total = chan->sent_total;
    out_stats->recv_total = chan->recv_total;
    out_stats->rejected_full_total = chan->rejected_full_total;
    out_stats->rejected_closed_total = chan->rejected_closed_total;
    st_mutex_unlock(&chan->mu);
}

int slime_chan_recv_wait_blocking(slime_chan_t *chan, uint64_t deadline_ns, void *out_item) {
    if (!chan || !out_item) {
        return -1;
    }
#if ST_HAS_FIBERS
    st_fiber_t *fib = st_get_cur_fiber();
#endif
    for (;;) {
    recv_retry: ;
        slime_task_id_t wake_sender = 0;
        SLIME_REC_TLS_FLUSH();
        st_mutex_lock(&chan->mu);
        if (chan->len > 0) {
            memcpy(out_item, chan->buf + chan->head * chan->elem_size, chan->elem_size);
            chan->head = (chan->head + 1) % chan->cap;
            chan->len--;
            chan->seq++;
            chan->recv_total++;
            if (chan->blk_send_head) {
                st_blk_node_t *bs = blk_pop_head(&chan->blk_send_head, &chan->blk_send_tail, &chan->blk_send_len);
                size_t tail = (chan->head + chan->len) % chan->cap;
                memcpy(chan->buf + tail * chan->elem_size, bs->src, chan->elem_size);
                chan->len++;
                note_peak_len(chan);
                chan->seq++;
                chan->sent_total++;
                bs->done = true;
                wake_sender = bs->tid;
                slime_task_id_t wake_next_recv = chan->blk_recv_head ? chan->blk_recv_head->tid : 0;
                if (wake_sender == 0 || (chan->blk_recv_head && wake_next_recv == 0)) {
                    chan_notify_locked(chan);
                }
                chan_signal_wake_locked(chan);
                st_mutex_unlock(&chan->mu);
                if (wake_sender != 0) {
                    wake_task(chan->pool, wake_sender);
                }
                if (wake_next_recv != 0) {
                    wake_task(chan->pool, wake_next_recv);
                }
                return 1;
            }
            chan_notify_locked(chan);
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
                size_t tail = (chan->head + chan->len) % chan->cap;
                memcpy(chan->buf + tail * chan->elem_size, s.item, chan->elem_size);
                free(s.item);
                chan->len++;
                note_peak_len(chan);
                chan->seq++;
                chan->sent_total++;
                wake_sender = s.task_id;
                record_send_res_locked(chan, wake_sender, 1, NULL);
                break;
            }
            slime_task_id_t wake_next_recv = (wake_sender != 0 && chan->blk_recv_head) ? chan->blk_recv_head->tid : 0;
            bool notify_waiters = (wake_sender != 0 && chan->blk_recv_head && wake_next_recv == 0);
            st_mutex_unlock(&chan->pool->mu);
            if (notify_waiters) {
                chan_notify_locked(chan);
            }
            if (wake_sender != 0) {
                chan_signal_wake_locked(chan);
            }
            st_mutex_unlock(&chan->mu);
            if (wake_sender != 0) {
                wake_task(chan->pool, wake_sender);
            }
            if (wake_next_recv != 0) {
                wake_task(chan->pool, wake_next_recv);
            }
            return 1;
        }
        if (chan->cap == 0 && chan->blk_send_head) {
            st_blk_node_t *bs = blk_pop_head(&chan->blk_send_head, &chan->blk_send_tail, &chan->blk_send_len);
            memcpy(out_item, bs->src, chan->elem_size);
            bs->done = true;
            wake_sender = bs->tid;
            chan->sent_total++;
            chan->recv_total++;
            if (wake_sender == 0) {
                chan_notify_locked(chan);
            }
            st_mutex_unlock(&chan->mu);
            if (wake_sender != 0) {
                wake_task(chan->pool, wake_sender);
            }
            return 1;
        }
        if (chan->cap == 0 && chan->sw_len > 0) {
            st_mutex_unlock(&chan->mu);
            int rc = slime_chan_recv_state(chan, out_item);
            if (rc != 0) {
                return rc;
            }
            continue;
        }
        if (chan->closed) {
            st_mutex_unlock(&chan->mu);
            return -1;
        }
#if ST_HAS_FIBERS
        if (fib && fib->frame->cancelled) {
            st_mutex_unlock(&chan->mu);
            return -3;
        }
#endif
        uint64_t now = slime_monotonic_now_ns();
        if (now >= deadline_ns) {
            st_mutex_unlock(&chan->mu);
            return -2;
        }
        st_blk_node_t node;
        memset(&node, 0, sizeof(node));
        node.dst = out_item;
        node.deadline_ns = deadline_ns;
        node.has_deadline = (deadline_ns != UINT64_MAX);
#if ST_HAS_FIBERS
        if (fib) {
            node.tid = fib->tid;
            blk_push_tail(&chan->blk_recv_head, &chan->blk_recv_tail, &chan->blk_recv_len, &node);
            note_peak_rw(chan);
            if (node.has_deadline) {
                chan_note_deadline_locked(chan, node.deadline_ns);
            }
            for (;;) {
                if (node.done) {
                    st_mutex_unlock(&chan->mu);
                    return 1;
                }
                if (node.closed_wake) {
                    st_mutex_unlock(&chan->mu);
                    return -1;
                }
                if (node.timed_out) {
                    st_mutex_unlock(&chan->mu);
                    return -2;
                }
                if (chan->len > 0) {
                    blk_unlink(&chan->blk_recv_head, &chan->blk_recv_tail, &chan->blk_recv_len, &node);
                    st_mutex_unlock(&chan->mu);
                    goto recv_retry;
                }
                if (chan->closed) {
                    blk_unlink(&chan->blk_recv_head, &chan->blk_recv_tail, &chan->blk_recv_len, &node);
                    st_mutex_unlock(&chan->mu);
                    return -1;
                }
                if (fib->frame->cancelled) {
                    blk_unlink(&chan->blk_recv_head, &chan->blk_recv_tail, &chan->blk_recv_len, &node);
                    st_mutex_unlock(&chan->mu);
                    return -3;
                }
                if (node.has_deadline && slime_monotonic_now_ns() >= node.deadline_ns) {
                    blk_unlink(&chan->blk_recv_head, &chan->blk_recv_tail, &chan->blk_recv_len, &node);
                    st_mutex_unlock(&chan->mu);
                    return -2;
                }
                st_mutex_unlock(&chan->mu);
                fib->internal_wait = node.has_deadline ? NULL : "Chan.recv_wait";
                st_fiber_yield(fib);
                fib->internal_wait = NULL;
                st_mutex_lock(&chan->mu);
            }
        }
#endif
        blk_push_tail(&chan->blk_recv_head, &chan->blk_recv_tail, &chan->blk_recv_len, &node);
        note_peak_rw(chan);
        chan->os_waiters++;
        int result = 0;
        for (;;) {
            if (node.done) {
                result = 1;
                break;
            }
            if (node.closed_wake || chan->closed) {
                blk_unlink(&chan->blk_recv_head, &chan->blk_recv_tail, &chan->blk_recv_len, &node);
                result = -1;
                break;
            }
            if (node.timed_out) {
                result = -2;
                break;
            }
            if (chan->sw_len > 0) {
                blk_unlink(&chan->blk_recv_head, &chan->blk_recv_tail, &chan->blk_recv_len, &node);
                result = 0;
                break;
            }
            if (!node.has_deadline) {
                st_cond_wait(&chan->wait_cv, &chan->mu);
                continue;
            }
            now = slime_monotonic_now_ns();
            if (now >= deadline_ns) {
                blk_unlink(&chan->blk_recv_head, &chan->blk_recv_tail, &chan->blk_recv_len, &node);
                result = -2;
                break;
            }
            st_cond_wait_ns(&chan->wait_cv, &chan->mu, deadline_ns - now);
        }
        chan->os_waiters--;
        st_mutex_unlock(&chan->mu);
        if (result != 0) {
            return result;
        }
    }
}

int slime_chan_send_wait_blocking(
    slime_chan_t *chan,
    const void *item,
    uint64_t deadline_ns,
    void *out_rejected) {
    if (!chan || !item) {
        return -1;
    }
#if ST_HAS_FIBERS
    st_fiber_t *fib = st_get_cur_fiber();
#endif
    for (;;) {
        slime_task_id_t wake_recv = 0;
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
        if (chan->blk_recv_head && (chan->cap == 0 || chan->len == 0)) {
            st_blk_node_t *br = blk_pop_head(&chan->blk_recv_head, &chan->blk_recv_tail, &chan->blk_recv_len);
            memcpy(br->dst, item, chan->elem_size);
            br->done = true;
            wake_recv = br->tid;
            chan->sent_total++;
            chan->recv_total++;
            if (wake_recv == 0) {
                chan_notify_locked(chan);
            }
            st_mutex_unlock(&chan->mu);
            if (wake_recv != 0) {
                wake_task(chan->pool, wake_recv);
            }
            return 1;
        }
        if (chan->cap > 0 && chan->len < chan->cap) {
            size_t tail = (chan->head + chan->len) % chan->cap;
            memcpy(chan->buf + tail * chan->elem_size, item, chan->elem_size);
            chan->len++;
            note_peak_len(chan);
            chan->seq++;
            chan->sent_total++;
            chan_notify_locked(chan);
            chan_signal_wake_locked(chan);
            st_mutex_lock(&chan->pool->mu);
            wake_recv = pop_live_recv_waiter_locked(chan);
            st_mutex_unlock(&chan->pool->mu);
            st_mutex_unlock(&chan->mu);
            if (wake_recv != 0) {
                wake_task(chan->pool, wake_recv);
            }
            return 1;
        }
        if (chan->cap == 0 && chan->rw_len > 0) {
            st_mutex_unlock(&chan->mu);
            int rc = slime_chan_try_send_owned(chan, item, out_rejected);
            if (rc != 0) {
                return rc;
            }
            continue;
        }
#if ST_HAS_FIBERS
        if (fib && fib->frame->cancelled) {
            st_mutex_unlock(&chan->mu);
            if (out_rejected) {
                memcpy(out_rejected, item, chan->elem_size);
            }
            return -3;
        }
#endif
        uint64_t now = slime_monotonic_now_ns();
        if (now >= deadline_ns) {
            st_mutex_unlock(&chan->mu);
            if (out_rejected) {
                memcpy(out_rejected, item, chan->elem_size);
            }
            return -2;
        }
        st_blk_node_t node;
        memset(&node, 0, sizeof(node));
        node.src = item;
        node.deadline_ns = deadline_ns;
        node.has_deadline = (deadline_ns != UINT64_MAX);
#if ST_HAS_FIBERS
        if (fib) {
            node.tid = fib->tid;
            blk_push_tail(&chan->blk_send_head, &chan->blk_send_tail, &chan->blk_send_len, &node);
            note_peak_sw(chan);
            if (node.has_deadline) {
                chan_note_deadline_locked(chan, node.deadline_ns);
            }
            if (chan->cap == 0) {
                chan_signal_wake_locked(chan);
            }
            for (;;) {
                if (node.done) {
                    st_mutex_unlock(&chan->mu);
                    return 1;
                }
                int fail_rc = 0;
                if (node.closed_wake) {
                    fail_rc = -1;
                } else if (node.timed_out) {
                    fail_rc = -2;
                } else if (chan->closed) {
                    blk_unlink(&chan->blk_send_head, &chan->blk_send_tail, &chan->blk_send_len, &node);
                    fail_rc = -1;
                } else if (fib->frame->cancelled) {
                    blk_unlink(&chan->blk_send_head, &chan->blk_send_tail, &chan->blk_send_len, &node);
                    fail_rc = -3;
                } else if (node.has_deadline && slime_monotonic_now_ns() >= node.deadline_ns) {
                    blk_unlink(&chan->blk_send_head, &chan->blk_send_tail, &chan->blk_send_len, &node);
                    fail_rc = -2;
                }
                if (fail_rc != 0) {
                    st_mutex_unlock(&chan->mu);
                    if (out_rejected) {
                        memcpy(out_rejected, item, chan->elem_size);
                    }
                    return fail_rc;
                }
                st_mutex_unlock(&chan->mu);
                fib->internal_wait = node.has_deadline ? NULL : "Chan.send_wait";
                st_fiber_yield(fib);
                fib->internal_wait = NULL;
                st_mutex_lock(&chan->mu);
            }
        }
#endif
        blk_push_tail(&chan->blk_send_head, &chan->blk_send_tail, &chan->blk_send_len, &node);
        note_peak_sw(chan);
        if (chan->cap == 0) {
            chan_signal_wake_locked(chan);
        }
        chan->os_waiters++;
        int result = 0;
        for (;;) {
            if (node.done) {
                result = 1;
                break;
            }
            if (node.closed_wake || chan->closed) {
                blk_unlink(&chan->blk_send_head, &chan->blk_send_tail, &chan->blk_send_len, &node);
                result = -1;
                break;
            }
            if (node.timed_out) {
                result = -2;
                break;
            }
            if (chan->rw_len > 0) {
                blk_unlink(&chan->blk_send_head, &chan->blk_send_tail, &chan->blk_send_len, &node);
                result = 0;
                break;
            }
            if (!node.has_deadline) {
                st_cond_wait(&chan->wait_cv, &chan->mu);
                continue;
            }
            now = slime_monotonic_now_ns();
            if (now >= deadline_ns) {
                blk_unlink(&chan->blk_send_head, &chan->blk_send_tail, &chan->blk_send_len, &node);
                result = -2;
                break;
            }
            st_cond_wait_ns(&chan->wait_cv, &chan->mu, deadline_ns - now);
        }
        chan->os_waiters--;
        st_mutex_unlock(&chan->mu);
        if (result < 0) {
            if (out_rejected) {
                memcpy(out_rejected, item, chan->elem_size);
            }
            return result;
        }
        if (result == 1) {
            return 1;
        }
    }
}

size_t slime_chan_waiter_count(slime_chan_t *chan) {
    if (!chan) {
        return 0;
    }
    st_mutex_lock(&chan->mu);
    size_t n = chan->sw_len + chan->rw_len + chan->sr_len + chan->blk_send_len + chan->blk_recv_len;
    st_mutex_unlock(&chan->mu);
    return n;
}

void slime_chan_close(slime_chan_t *chan, slime_task_id_t by_task) {
    if (!chan) {
        return;
    }
    slime_task_pool_t *pool = chan->pool;
    st_wakes_t wakes = {0};
    st_mutex_lock(&chan->mu);
    if (chan->closed) {
        st_mutex_unlock(&chan->mu);
        return;
    }
    chan->closed = true;
    chan_notify_locked(chan);
    chan_signal_wake_locked(chan);
    uint64_t seq = ++chan->seq;
    st_mutex_lock(&pool->mu);
    for (size_t i = 0; i < chan->sw_len; i++) {
        st_chan_sender_t *sender = &chan->send_waiters[i];
        record_send_res_locked(chan, sender->task_id, -1, sender->item);
        finish_poll_wait_locked(chan, sender->task_id, &wakes);
    }
    for (size_t i = 0; i < chan->rw_len; i++) {
        finish_poll_wait_locked(chan, chan->recv_waiters[i].task_id, &wakes);
    }
    while (chan->blk_send_head) {
        st_blk_node_t *bs = blk_pop_head(&chan->blk_send_head, &chan->blk_send_tail, &chan->blk_send_len);
        bs->closed_wake = true;
        stage_wake_locked(&wakes, pool, bs->tid);
    }
    while (chan->blk_recv_head) {
        st_blk_node_t *br = blk_pop_head(&chan->blk_recv_head, &chan->blk_recv_tail, &chan->blk_recv_len);
        br->closed_wake = true;
        stage_wake_locked(&wakes, pool, br->tid);
    }
    st_mutex_unlock(&pool->mu);
    free(chan->send_waiters);
    chan->send_waiters = NULL;
    chan->sw_cap = chan->sw_len = 0;
    for (size_t i = 0; i < chan->rw_len; i++) free(chan->recv_waiters[i].handoff);
    free(chan->recv_waiters);
    chan->recv_waiters = NULL;
    chan->rw_cap = chan->rw_len = 0;
    st_mutex_unlock(&chan->mu);

    slime_runtime_event_t ev;
    ev.kind = SLIME_EV_CHAN_CLOSE;
    ev.task_id = by_task;
    ev.sync_id = chan->id;
    ev.resource_slot = 0;
    ev.seq = seq;
    ev.label = chan->label;
    emit_event(pool, ev);
    publish_wakes(&wakes, pool);
}

#ifdef _WIN32
static void st_wake_wsa_startup(void) {
    static volatile LONG state = 0;
    if (InterlockedCompareExchange(&state, 1, 0) == 0) {
        WSADATA data;
        (void)WSAStartup(MAKEWORD(2, 2), &data);
        InterlockedExchange(&state, 2);
    } else {
        while (InterlockedCompareExchange(&state, 2, 2) != 2) Sleep(0);
    }
}
static void wake_drain_fd(int rfd, bool is_eventfd) {
    (void)is_eventfd;
    uint8_t buf[64];
    for (;;) {
        int n = recvfrom((SOCKET)(intptr_t)rfd, (char *)buf, (int)sizeof(buf), 0, NULL, NULL);
        if (n > 0) continue;
        if (n < 0 && WSAGetLastError() == WSAEINTR) continue;
        break;
    }
}
#else
static void wake_drain_fd(int rfd, bool is_eventfd) {
    if (is_eventfd) {
        uint64_t val = 0;
        ssize_t n;
        do {
            n = read(rfd, &val, sizeof(val));
        } while (n < 0 && errno == EINTR);
        (void)n;
        return;
    }
    uint8_t buf[64];
    for (;;) {
        ssize_t n = read(rfd, buf, sizeof(buf));
        if (n > 0) continue;
        if (n < 0 && errno == EINTR) continue;
        break;
    }
}
#endif

int slime_chan_wake_fd(slime_chan_t *chan) {
    if (!chan) return -1;
    st_mutex_lock(&chan->mu);
    if (chan->wake_read_fd < 0) {
#ifdef _WIN32
        st_wake_wsa_startup();
        SOCKET rd = socket(AF_INET, SOCK_DGRAM, 0);
        SOCKET wr = INVALID_SOCKET;
        if (rd != INVALID_SOCKET) {
            struct sockaddr_in addr;
            memset(&addr, 0, sizeof(addr));
            addr.sin_family = AF_INET;
            addr.sin_addr.s_addr = htonl(0x7f000001u);
            addr.sin_port = 0;
            if (bind(rd, (struct sockaddr *)&addr, sizeof(addr)) == 0) {
                int alen = (int)sizeof(addr);
                if (getsockname(rd, (struct sockaddr *)&addr, &alen) == 0) {
                    wr = socket(AF_INET, SOCK_DGRAM, 0);
                    if (wr != INVALID_SOCKET) {
                        if (connect(wr, (struct sockaddr *)&addr, sizeof(addr)) == 0) {
                            u_long one = 1;
                            (void)ioctlsocket(rd, FIONBIO, &one);
                            (void)ioctlsocket(wr, FIONBIO, &one);
                            chan->wake_read_fd = (int)(intptr_t)rd;
                            chan->wake_write_fd = (int)(intptr_t)wr;
                            rd = INVALID_SOCKET;
                            wr = INVALID_SOCKET;
                        } else {
                            closesocket(wr);
                            wr = INVALID_SOCKET;
                        }
                    }
                }
            }
            if (rd != INVALID_SOCKET) closesocket(rd);
            if (wr != INVALID_SOCKET) closesocket(wr);
        }
#else
        if (chan->wake_read_fd < 0) {
#if defined(__linux__)
            int efd = eventfd(0, EFD_NONBLOCK | EFD_CLOEXEC);
            if (efd >= 0) {
                chan->wake_read_fd = efd;
                chan->wake_write_fd = efd;
            }
#else
            int fds[2] = { -1, -1 };
            if (pipe(fds) == 0) {
                int ok = 1;
                for (int i = 0; i < 2; i++) {
                    int fl = fcntl(fds[i], F_GETFL, 0);
                    int fdfl = fcntl(fds[i], F_GETFD, 0);
                    if (fl < 0 || fcntl(fds[i], F_SETFL, fl | O_NONBLOCK) < 0 ||
                        fdfl < 0 || fcntl(fds[i], F_SETFD, fdfl | FD_CLOEXEC) < 0) {
                        ok = 0;
                    }
                }
                if (ok) {
                    chan->wake_read_fd = fds[0];
                    chan->wake_write_fd = fds[1];
                } else {
                    close(fds[0]);
                    close(fds[1]);
                }
            }
#endif
        }
#endif
    }
    int rfd = chan->wake_read_fd;
    st_mutex_unlock(&chan->mu);
    return rfd;
}

void slime_chan_wake_arm(slime_chan_t *chan) {
    if (!chan) return;
    st_mutex_lock(&chan->mu);
    if (chan->wake_read_fd >= 0) {
        /* A new observer must not drain a notification still owed to a
         * parked peer. Holding mu makes this check atomic with send/close. */
        bool pending = chan->len || chan->closed ||
                       (!chan->cap && (chan->blk_send_head || chan->sw_len));
        if (chan->wake_signaled && (!chan->wake_waiters || !pending)) {
            wake_drain_fd(chan->wake_read_fd, chan->wake_read_fd == chan->wake_write_fd);
            chan->wake_signaled = false;
        }
        chan->wake_waiters++;
    }
    st_mutex_unlock(&chan->mu);
}

void slime_chan_wake_disarm(slime_chan_t *chan) {
    if (!chan) return;
    st_mutex_lock(&chan->mu);
    if (chan->wake_waiters) chan->wake_waiters--;
    st_mutex_unlock(&chan->mu);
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
    st_cond_t available;
    slime_task_id_t owner;
    bool external_owner;
    st_thread_id_t owner_thread;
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
        st_fiber_swap(&fib->ctx, &fib->worker_ctx);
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
        st_fiber_swap(&fib->ctx, &fib->worker_ctx);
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
