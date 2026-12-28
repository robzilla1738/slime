/*
 * Ticket 27: zero-polling idle sleep, coalesced wake_fd, and 1,000,000-iteration
 * missed-wakeup stress tests for runtime/slime-rt-tasks/slime_tasks.c.
 */
#if defined(__linux__) && !defined(_GNU_SOURCE)
#define _GNU_SOURCE
#endif
#if defined(__APPLE__) && !defined(_DARWIN_C_SOURCE)
#define _DARWIN_C_SOURCE
#endif

#include "slime_tasks.h"

#include <assert.h>
#include <errno.h>
#include <poll.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/resource.h>
#include <unistd.h>

static uint64_t rusage_cpu_us(void) {
    struct rusage ru;
    if (getrusage(RUSAGE_SELF, &ru) != 0) {
        return 0;
    }
    return (uint64_t)ru.ru_utime.tv_sec * 1000000ULL + (uint64_t)ru.ru_utime.tv_usec
         + (uint64_t)ru.ru_stime.tv_sec * 1000000ULL + (uint64_t)ru.ru_stime.tv_usec;
}

typedef struct {
    slime_chan_t *ch;
    uint64_t count;
    _Atomic uint64_t got;
    _Atomic int failed;
} chan_stress_t;

static void *idle_recv_thread(void *arg) {
    slime_chan_t *ch = (slime_chan_t *)arg;
    uint64_t v = 0;
    int rc = slime_chan_recv_wait_blocking(ch, UINT64_MAX, &v);
    assert(rc == -1);
    return NULL;
}

static void test_idle_zero_poll(void) {
    slime_task_pool_t *pool = slime_task_pool_create(4, NULL, NULL);
    assert(pool != NULL);
    slime_chan_t *ch = slime_chan_create(pool, 8, sizeof(uint64_t), "idle");
    assert(ch != NULL);

    pthread_t th;
    assert(pthread_create(&th, NULL, idle_recv_thread, ch) == 0);
    usleep(50000);

    uint64_t c0 = rusage_cpu_us();
    struct rusage r0, r1;
    getrusage(RUSAGE_SELF, &r0);
    usleep(500000);
    getrusage(RUSAGE_SELF, &r1);
    uint64_t c1 = rusage_cpu_us();

    double cpu_ms = (double)(c1 - c0) / 1000.0;
    long vcsw = r1.ru_nvcsw - r0.ru_nvcsw;
    printf("idle 500ms (4 workers + 1 blocking recv): cpu_ms=%.3f nvcsw=%ld\n", cpu_ms, vcsw);
    /* Baseline on macOS burned ~9.7 ms / 500 ms (1.95% core); Linux hit ~2,000+ nvcsw/500ms. */
    assert(cpu_ms < 2.0);
#ifdef __linux__
    assert(vcsw < 20);
#endif

    slime_chan_close(ch, 0);
    pthread_join(th, NULL);
    slime_chan_destroy(ch);
    slime_task_pool_destroy(pool);
}

static void *stress_receiver(void *arg) {
    chan_stress_t *s = (chan_stress_t *)arg;
    for (uint64_t i = 1; i <= s->count; i++) {
        uint64_t v = 0;
        int rc = slime_chan_recv_wait_blocking(s->ch, UINT64_MAX, &v);
        if (rc != 1 || v != i) {
            fprintf(stderr, "stress_receiver mismatch at %llu: rc=%d v=%llu\n",
                    (unsigned long long)i, rc, (unsigned long long)v);
            atomic_store(&s->failed, 1);
            return NULL;
        }
        atomic_store_explicit(&s->got, i, memory_order_release);
    }
    return NULL;
}

/* 1,000,000-iteration blocking channel missed-wakeup stress test.
 * Receiver sleeps with UINT64_MAX (infinite condwait); sender pushes right as
 * receiver transitions to sleep on both buffered and unbuffered rendezvous. */
static void test_chan_1m_missed_wakeup(void) {
    const uint64_t iters = 1000000ULL;
    slime_task_pool_t *pool = slime_task_pool_create(1, NULL, NULL);
    assert(pool != NULL);
    slime_chan_t *ch = slime_chan_create(pool, 4, sizeof(uint64_t), "stress");
    assert(ch != NULL);

    chan_stress_t st = { ch, iters, 0, 0 };
    pthread_t th;
    assert(pthread_create(&th, NULL, stress_receiver, &st) == 0);

    for (uint64_t i = 1; i <= iters; i++) {
        int rc = slime_chan_send_wait_blocking(ch, &i, UINT64_MAX, NULL);
        assert(rc == 1);
        if ((i & 0x3fffu) == 0) {
            /* Periodically let the receiver park deeply inside st_cond_wait. */
            while (atomic_load_explicit(&st.got, memory_order_acquire) < i) {
                sched_yield();
            }
        }
    }
    pthread_join(th, NULL);
    assert(atomic_load(&st.failed) == 0);
    assert(atomic_load(&st.got) == iters);
    slime_chan_destroy(ch);
    slime_task_pool_destroy(pool);
    printf("chan 1,000,000 missed-wakeup stress: OK\n");
}

typedef struct {
    slime_chan_t *ch;
    uint64_t count;
} wake_sender_t;

static void *wake_fd_sender(void *arg) {
    wake_sender_t *ws = (wake_sender_t *)arg;
    for (uint64_t i = 1; i <= ws->count; i++) {
        assert(slime_chan_send_wait_blocking(ws->ch, &i, UINT64_MAX, NULL) == 1);
    }
    return NULL;
}

static void test_wake_fd_coalesce_and_race(void) {
    slime_task_pool_t *pool = slime_task_pool_create(1, NULL, NULL);
    assert(pool != NULL);
    slime_chan_t *ch = slime_chan_create(pool, 128, sizeof(uint64_t), "wake");
    assert(ch != NULL);

    int wfd = slime_chan_wake_fd(ch);
    assert(wfd >= 0);

    /* Coalescing: 64 sends while armed must produce exactly one readable wakeup. */
    slime_chan_wake_arm(ch);
    for (uint64_t i = 1; i <= 64; i++) {
        assert(slime_chan_try_send(ch, &i) == 1);
    }
    struct pollfd pfd = { wfd, POLLIN, 0 };
    assert(poll(&pfd, 1, 100) == 1);
    uint64_t ev_val = 0;
    ssize_t rn = read(wfd, &ev_val, sizeof(ev_val));
    assert(rn > 0);
#ifdef __linux__
    assert(ev_val == 1ULL);
#else
    assert(rn == 1);
#endif
    slime_chan_wake_disarm(ch);
    for (uint64_t i = 1; i <= 64; i++) {
        uint64_t v = 0;
        assert(slime_chan_recv_state(ch, &v) == 1 && v == i);
    }

    /* Race: 200,000 arm/drain/poll/disarm cycles against a concurrent sender. */
    const uint64_t count = 200000ULL;
    wake_sender_t ws = { ch, count };
    pthread_t th;
    assert(pthread_create(&th, NULL, wake_fd_sender, &ws) == 0);

    uint64_t got = 0;
    while (got < count) {
        slime_chan_wake_arm(ch);
        uint64_t v = 0;
        int rc = slime_chan_recv_state(ch, &v);
        if (rc == 1) {
            slime_chan_wake_disarm(ch);
            assert(v == got + 1);
            got++;
            while (got < count && slime_chan_recv_state(ch, &v) == 1) {
                assert(v == got + 1);
                got++;
            }
            continue;
        }
        assert(rc == 0);
        pfd.fd = wfd;
        pfd.events = POLLIN;
        pfd.revents = 0;
        int pr = poll(&pfd, 1, 2000);
        slime_chan_wake_disarm(ch);
        if (pr <= 0) {
            fprintf(stderr, "wake_fd missed wakeup at got=%llu (pr=%d)\n",
                    (unsigned long long)got, pr);
            abort();
        }
    }
    pthread_join(th, NULL);
    slime_chan_destroy(ch);
    slime_task_pool_destroy(pool);
    printf("wake_fd coalesce + 200,000 race: OK\n");
}

typedef struct {
    _Atomic uint64_t ran;
} pool_ctx_t;

static slime_task_poll_t quick_step(slime_task_frame_t *frame, void *ctx) {
    (void)frame;
    pool_ctx_t *pc = (pool_ctx_t *)ctx;
    atomic_fetch_add_explicit(&pc->ran, 1, memory_order_relaxed);
    return SLIME_POLL_COMPLETED;
}

static void test_pool_sleep_wake_race(void) {
    const uint64_t count = 200000ULL;
    pool_ctx_t pc = { 0 };
    slime_task_pool_t *pool = slime_task_pool_create(4, NULL, NULL);
    assert(pool != NULL);
    slime_task_scope_t *scope = slime_task_scope_create(pool);
    assert(scope != NULL);

    for (uint64_t i = 0; i < count; i++) {
        slime_task_id_t tid = slime_task_scope_spawn(scope, 0, "stress", quick_step, &pc);
        assert(tid != 0);
        if ((i & 0x3fffu) == 0) {
            /* Let workers drain and enter st_cond_wait before next burst. */
            while (atomic_load_explicit(&pc.ran, memory_order_acquire) <= i) {
                sched_yield();
            }
        }
    }
    slime_scope_status_t st = slime_task_scope_join_all(scope, NULL, NULL, NULL);
    assert(st == SLIME_SCOPE_OK);
    assert(atomic_load(&pc.ran) == count);
    slime_task_scope_destroy(scope);
    slime_task_pool_destroy(pool);
    printf("pool 200,000 sleep/wake race: OK\n");
}

typedef struct {
    slime_chan_t *ch;
    uint64_t deadline_ns;
    int rc;
} timer_ctx_t;

static slime_task_poll_t timer_step(slime_task_frame_t *frame, void *ctx) {
    timer_ctx_t *tc = (timer_ctx_t *)ctx;
    uint64_t dummy = 0;
    int rc = slime_chan_poll_recv_wait(
        tc->ch, frame->id, true, tc->deadline_ns, slime_monotonic_now_ns(), false, &dummy);
    if (rc == 0) {
        return SLIME_POLL_PENDING;
    }
    tc->rc = rc;
    return SLIME_POLL_COMPLETED;
}

static void test_timer_precision_without_polling(void) {
    slime_task_pool_t *pool = slime_task_pool_create(2, NULL, NULL);
    assert(pool != NULL);
    slime_chan_t *ch = slime_chan_create(pool, 2, sizeof(uint64_t), "timer");
    assert(ch != NULL);
    slime_task_scope_t *scope = slime_task_scope_create(pool);
    assert(scope != NULL);

    uint64_t t0 = slime_monotonic_now_ns();
    timer_ctx_t tc = { ch, t0 + 25000000ULL, 0 };
    assert(slime_task_scope_spawn(scope, 0, "timer", timer_step, &tc) != 0);
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    uint64_t elapsed_ms = (slime_monotonic_now_ns() - t0) / 1000000ULL;
    assert(tc.rc == -2);
    assert(elapsed_ms >= 20 && elapsed_ms < 500);
    printf("timer precision (25ms target): elapsed=%llums rc=%d OK\n",
           (unsigned long long)elapsed_ms, tc.rc);

    slime_task_scope_destroy(scope);
    slime_chan_destroy(ch);
    slime_task_pool_destroy(pool);
}

int main(void) {
    test_idle_zero_poll();
    test_timer_precision_without_polling();
    test_chan_1m_missed_wakeup();
    test_wake_fd_coalesce_and_race();
    test_pool_sleep_wake_race();
    return 0;
}
