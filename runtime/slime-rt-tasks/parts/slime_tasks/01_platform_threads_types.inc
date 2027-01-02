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
#include <sys/timerfd.h>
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

enum { ST_WAIT_EXTERNAL, ST_CHAN_RECV, ST_CHAN_SEND };
typedef struct st_task_entry_t {
    slime_task_id_t id;
    slime_task_scope_t *scope;
    _Atomic uint32_t status;
    uint8_t woken;
    uint8_t wg_color;
    bool use_fiber;
    bool fiber_started;
    bool permit_reserved;
    bool waiting_submit;
    bool step_on_cancel;
    uint8_t chan_wait;
    st_fiber_t *fiber;
    slime_lock_t *waiting_lock;
    slime_chan_t *waiting_chan;
    slime_task_scope_t *waiting_scope;
    struct st_io_wait_t *io_wait;
    slime_task_frame_t frame;
    slime_task_step_fn step;
    void *task_ctx;
    void (*discard)(void *);
    size_t last_worker;
    uint32_t wait_idx;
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
    /* Keep bounded hot stacks per worker (default cap 1 via spare_fiber). */
    _Atomic(st_fiber_t *) spare_fiber;
    st_fiber_t **extra_fibers;
    size_t extra_fibers_len;
    size_t extra_fibers_cap;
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
    bool heap;
} st_scope_waiter_t;

struct slime_task_scope_t {
    st_scope_waiter_t *joiners;
    st_scope_waiter_t *submitters;
    slime_task_pool_t *pool;
    size_t remaining, completed, cancelled_count;
    uint64_t deadline_ns;
    size_t max_in_flight;
    size_t max_running;
    size_t running;
    st_task_entry_t *permit_head;
    st_task_entry_t *permit_tail;
    bool closed_world;
    bool deadlocked;
    bool cancelled;
    bool has_trap, timed_out, dl_active;
    struct slime_task_scope_t *dl_prev, *dl_next;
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
    uint64_t next_worker_seq;
    size_t next_worker;
    size_t parked_count;
    size_t retiring;
    size_t waiting_workers;
    _Atomic uint8_t shutdown_flag;
    _Atomic uint64_t ready_gen_atomic;
    _Atomic uint64_t earliest_timer_atomic;
    _Atomic size_t timer_scan_active;
    _Atomic size_t waiting_workers_atomic;
    _Atomic size_t ready_count;
    _Atomic size_t running_count;
    _Atomic size_t waiting_permit_count;
    _Atomic size_t reserved_stack_bytes;
    _Atomic size_t fiber_cache_count;
    _Atomic size_t fiber_cache_cap;
    size_t fiber_stack_bytes;
    bool fiber_stack_explicit;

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
    slime_task_scope_t *dl_scopes;
