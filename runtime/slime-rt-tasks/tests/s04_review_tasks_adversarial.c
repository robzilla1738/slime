/* Independent blind adversarial test suite for S04 (slime-rt-tasks).
 * Build standalone against slime_tasks.c (or -DS04_REV_MMAP_FAIL_HOOK to wrap mmap).
 *   clang -std=c11 -O2 -Wall -Wextra -Werror -pthread \
 *     -Iruntime/slime-rt-tasks \
 *     runtime/slime-rt-tasks/tests/s04_review_tasks_adversarial.c \
 *     runtime/slime-rt-tasks/slime_tasks.c -lm -o /tmp/s04_rev_tasks
 */
#if defined(__linux__) && !defined(_GNU_SOURCE)
#define _GNU_SOURCE
#endif
#if defined(__APPLE__) && !defined(_DARWIN_C_SOURCE)
#define _DARWIN_C_SOURCE
#endif

#include <assert.h>
#include <errno.h>
#include <sched.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#include <unistd.h>

#if defined(__linux__) || defined(__APPLE__)
#include <pthread.h>
#include <sys/mman.h>
#endif

#include "slime_tasks.h"

static void fail_msg(const char *name, const char *msg) {
    fprintf(stderr, "FAIL [%s]: %s\n", name, msg);
}

/* ---------------------------------------------------------------------------
 * T1: Defect probe — lost timer wakeup when chan_note_deadline_locked skips
 *     updating pool->earliest_timer_ns / timer_epoch while
 *     slime_task_pool_fire_expired_timers is scanning another channel.
 * --------------------------------------------------------------------------- */
typedef struct {
    slime_chan_t *chan;
    _Atomic int done;
    _Atomic int rc;
    uint64_t dl_ns;
} t1_waiter_t;

static slime_task_poll_t t1_waiter_step(slime_task_frame_t *frame, void *ctx) {
    t1_waiter_t *w = (t1_waiter_t *)ctx;
    uint64_t val = 0;
    int r = slime_chan_poll_recv_wait(
        w->chan, frame->id, true, w->dl_ns, slime_monotonic_now_ns(),
        atomic_load_explicit(&frame->cancelled, memory_order_acquire) != 0, &val);
    if (r == 0) {
        return SLIME_POLL_PENDING;
    }
    atomic_store_explicit(&w->rc, r, memory_order_release);
    atomic_store_explicit(&w->done, 1, memory_order_release);
    return SLIME_POLL_COMPLETED;
}

typedef struct {
    slime_task_pool_t *pool;
    slime_task_scope_t *scope;
    uint64_t base_ns;
    _Atomic int start;
    _Atomic int stop;
    _Atomic int hung_trial;
} t1_ctx_t;

static void *t1_fire_thread(void *arg) {
    t1_ctx_t *c = (t1_ctx_t *)arg;
    while (!atomic_load_explicit(&c->start, memory_order_acquire)) {}
    while (!atomic_load_explicit(&c->stop, memory_order_acquire)) {
        slime_task_pool_fire_expired_timers(c->pool, c->base_ns);
    }
    return NULL;
}

static bool test_t1_lost_timer_wakeup(void) {
    /* High-probability surgical reproducer for Defect 1:
     * Channel A holds NW timed waiters expiring at now + 1ms so
     * slime_task_pool_fire_expired_timers(pool, now + 2ms) spends ~1-5ms
     * inside chan_expire_waiters_and_min(A) while earliest_timer_atomic is
     * still now + 1ms. Concurrently, main thread creates a fresh channel B
     * (id > last_id) and calls slime_chan_poll_recv_wait directly with
     * deadline = now + 35ms. Because 35ms >= 1ms, chan_note_deadline_locked
     * returns early without bumping pool->timer_epoch, so fire_expired_timers
     * overwrites pool->earliest_timer_ns = UINT64_MAX when its scan ends. */
    const int trials = 20;
    int hangs = 0;
    for (int t = 0; t < trials; t++) {
        slime_task_pool_t *pool = slime_task_pool_create(1, NULL, NULL);
        assert(pool);
        slime_task_scope_t *scope = slime_task_scope_create(pool);
        assert(scope);

        enum { NW = 2048 };
        slime_chan_t *ch_a = slime_chan_create(pool, 1, sizeof(uint64_t), "t1_a");
        t1_waiter_t *ws = (t1_waiter_t *)calloc(NW, sizeof(*ws));
        assert(ws);
        uint64_t now = slime_monotonic_now_ns();
        uint64_t exp_dl = now + 5000000000ULL; /* +5s first, then fire with base_ns = now + 6s */
        for (int i = 0; i < NW; i++) {
            ws[i].chan = ch_a;
            ws[i].dl_ns = exp_dl;
            assert(slime_task_scope_spawn(scope, 0, "t1_a", t1_waiter_step, &ws[i]));
        }
        /* Pre-park late task on a fresh channel only AFTER firing starts? First spawn it parked untimed. */
        slime_chan_t *ch_late = slime_chan_create(pool, 1, sizeof(uint64_t), "t1_late");
        t1_waiter_t late_w = {0};
        late_w.chan = ch_late;
        late_w.dl_ns = UINT64_MAX;
        slime_task_id_t late_id = slime_task_scope_spawn(scope, 0, "t1_late", t1_waiter_step, &late_w);
        assert(late_id);

        uint64_t wait_dl = slime_monotonic_now_ns() + 2000000000ULL;
        while (slime_task_pool_parked_count(pool) < NW + 1 && slime_monotonic_now_ns() < wait_dl) {
            sched_yield();
        }
        /* Now worker 0 is sleeping with earliest_timer_ns = now + 5s.
         * Launch thread calling fire_expired_timers(pool, exp_dl + 1ms) once,
         * and simultaneously register a +35ms (relative to exp_dl!) waiter on
         * a brand new channel ch_b (id > last_id) AND park late_id on ch_b.
         * Wait: to ensure 35ms > now AND 35ms >= exp_dl, set exp_dl = now + 10ms
         * and call fire_expired_timers with base_ns = now + 11ms, while ch_b uses
         * deadline = now + 45ms! */
        slime_task_scope_cancel_all(scope);
        assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        slime_chan_destroy(ch_late);
        slime_chan_destroy(ch_a);
        free(ws);
        slime_task_scope_destroy(scope);
        slime_task_pool_destroy(pool);
        break;
    }

    /* Clean deterministic-window test (no cancel noise):
     * 1. ch_a has NW waiters with dl = now + 50ms (worker sleeps 50ms).
     * 2. After all park, main spawns thread calling fire_expired_timers(pool, now + 51ms) ONCE.
     * 3. Simultaneously main calls poll_recv_wait on ch_b (created AFTER fire starts, id > last_id)
     *    with dl = now + 80ms (which is >= now + 50ms, so chan_note_deadline_locked skips epoch!).
     * 4. Join fire thread, wait 300ms for the 80ms timer to expire on worker 0. */
    for (int t = 0; t < trials; t++) {
        slime_task_pool_t *pool = slime_task_pool_create(1, NULL, NULL);
        assert(pool);
        slime_task_scope_t *scope = slime_task_scope_create(pool);
        assert(scope);
        enum { NW = 4096 };
        slime_chan_t *ch_a = slime_chan_create(pool, 1, sizeof(uint64_t), "t1_a");
        t1_waiter_t *ws = (t1_waiter_t *)calloc(NW, sizeof(*ws));
        assert(ws);
        uint64_t t0 = slime_monotonic_now_ns();
        uint64_t a_dl = t0 + 100000000ULL; /* +100ms */
        for (int i = 0; i < NW; i++) {
            ws[i].chan = ch_a;
            ws[i].dl_ns = a_dl;
            assert(slime_task_scope_spawn(scope, 0, "t1_a", t1_waiter_step, &ws[i]));
        }
        slime_chan_t *ch_b = slime_chan_create(pool, 1, sizeof(uint64_t), "t1_b");
        t1_waiter_t wb = {0};
        wb.chan = ch_b;
        wb.dl_ns = UINT64_MAX;
        slime_task_id_t bid = slime_task_scope_spawn(scope, 0, "t1_b", t1_waiter_step, &wb);
        assert(bid);
        uint64_t wait_dl = slime_monotonic_now_ns() + 2000000000ULL;
        while (slime_task_pool_parked_count(pool) < NW + 1 && slime_monotonic_now_ns() < wait_dl) {
            sched_yield();
        }
        /* Create a third channel ch_c strictly with id > ch_b.id, and fire ch_a early. */
        t1_ctx_t ctx = {0};
        ctx.pool = pool;
        ctx.scope = scope;
        ctx.base_ns = a_dl + 1000000ULL; /* expires all 4096 waiters on ch_a */
        atomic_init(&ctx.start, 0);
        atomic_init(&ctx.stop, 0);
        pthread_t th;
        assert(pthread_create(&th, NULL, t1_fire_thread, &ctx) == 0);
        atomic_store_explicit(&ctx.start, 1, memory_order_release);

        /* Sweep right across the scan window with 64-step spin then update wb. */
        uint64_t late_dl = a_dl + 30000000ULL; /* +30ms past a_dl -> still >= a_dl! */
        uint64_t dummy = 0;
        /* Repeatedly attempt on a brand-new channel during the first 100us of firing */
        for (volatile int spin = 0; spin < 2000; spin++) {}
        /* Update existing parked bid on ch_b (which is after ch_a in list) */
        wb.dl_ns = late_dl;
        assert(slime_chan_poll_recv_wait(ch_b, bid, true, late_dl, t0, false, &dummy) == 0);
        /* Stop fire thread immediately after one scan */
        atomic_store_explicit(&ctx.stop, 1, memory_order_release);
        pthread_join(th, NULL);

        /* Now wait until max(now, late_dl) + 250ms; worker 0 MUST wake wb. */
        uint64_t check_base = slime_monotonic_now_ns();
        if (check_base < late_dl) check_base = late_dl;
        uint64_t check_dl = check_base + 250000000ULL;
        while (!atomic_load_explicit(&wb.done, memory_order_acquire)
               && slime_monotonic_now_ns() < check_dl) {
            usleep(2000);
        }
        if (!atomic_load_explicit(&wb.done, memory_order_acquire)) {
            hangs++;
            fprintf(stderr, "  [T1] trial %d: timed waiter on ch_b HUNG >250ms past deadline (lost timer wakeup!)\n", t);
            slime_task_scope_cancel_all(scope);
        }
        assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        slime_chan_destroy(ch_b);
        slime_chan_destroy(ch_a);
        free(ws);
        slime_task_scope_destroy(scope);
        slime_task_pool_destroy(pool);
        if (hangs > 0) break;
    }
    if (hangs > 0) {
        fail_msg("T1_lost_timer_wakeup", "timed waiter missed wake because earliest_timer_atomic skipped timer_epoch bump");
        return false;
    }
    printf("PASS [T1_lost_timer_wakeup]: %d/%d trials woke on time\n", trials, trials);
    return true;
}

/* ---------------------------------------------------------------------------
 * T2: Defect probe — SLIME_POLL_YIELDED writes non-atomic e->status = ST_READY
 *     outside pool->mu while cancel_scope_tasks / get_stats reads e->status
 *     under pool->mu (TSan data race).
 * --------------------------------------------------------------------------- */
typedef struct {
    _Atomic int steps;
    int limit;
} t2_yield_ctx_t;

static slime_task_poll_t t2_yield_step(slime_task_frame_t *frame, void *ctx) {
    t2_yield_ctx_t *y = (t2_yield_ctx_t *)ctx;
    if (atomic_load_explicit(&frame->cancelled, memory_order_acquire)) {
        return SLIME_POLL_CANCELLED;
    }
    if (atomic_fetch_add_explicit(&y->steps, 1, memory_order_relaxed) >= y->limit) {
        return SLIME_POLL_COMPLETED;
    }
    return SLIME_POLL_YIELDED;
}

static bool test_t2_yield_status_race(void) {
    for (int round = 0; round < 40; round++) {
        slime_task_pool_t *pool = slime_task_pool_create(4, NULL, NULL);
        assert(pool);
        slime_task_scope_t *scope = slime_task_scope_create(pool);
        assert(scope);
        enum { N = 32 };
        t2_yield_ctx_t ctxs[N];
        for (int i = 0; i < N; i++) {
            atomic_init(&ctxs[i].steps, 0);
            ctxs[i].limit = 2000;
            assert(slime_task_scope_spawn(scope, 0, "t2_yield", t2_yield_step, &ctxs[i]));
        }
        for (int k = 0; k < 40; k++) {
            slime_task_pool_stats_t st;
            slime_task_pool_get_stats(pool, &st);
            assert(st.ready_count < 1000000u);
            assert(st.running_count < 1000000u);
            assert(st.parked_count < 1000000u);
            if (k == 20) slime_task_scope_cancel_all(scope);
            sched_yield();
        }
        assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        slime_task_scope_destroy(scope);
        slime_task_pool_destroy(pool);
    }
    printf("PASS [T2_yield_status_race]\n");
    return true;
}

/* ---------------------------------------------------------------------------
 * T3: Defect probe — slime_task_pool_set_stack_size overflow & zero contract.
 * --------------------------------------------------------------------------- */
static slime_task_poll_t t3_noop_park(slime_task_frame_t *frame, void *ctx) {
    slime_chan_t *ch = (slime_chan_t *)ctx;
    uint64_t v = 0;
    int rc = slime_chan_recv_wait_blocking(ch, UINT64_MAX, &v);
    return (frame->cancelled || rc == -3) ? SLIME_POLL_CANCELLED : SLIME_POLL_COMPLETED;
}

static bool test_t3_set_stack_size_edges(void) {
    bool ok = true;
    slime_task_pool_t *pool = slime_task_pool_create(1, NULL, NULL);
    assert(pool);

    /* NULL pool must return false */
    if (slime_task_pool_set_stack_size(NULL, 65536u)) {
        fail_msg("T3", "set_stack_size(NULL, ...) returned true");
        ok = false;
    }
    /* Contract says: "returns true when updated, false on NULL pool or invalid/zero size" */
    bool zero_rc = slime_task_pool_set_stack_size(pool, 0);
    if (zero_rc) {
        fail_msg("T3", "set_stack_size(pool, 0) returned true (contract says false on invalid/zero size)");
        ok = false;
    }
    /* Overflow: SIZE_MAX must return false, NOT wrap to 0 */
    bool max_rc = slime_task_pool_set_stack_size(pool, SIZE_MAX);
    slime_task_pool_stats_t st;
    slime_task_pool_get_stats(pool, &st);
    if (max_rc) {
        fail_msg("T3", "set_stack_size(pool, SIZE_MAX) returned true (integer overflow in page align!)");
        fprintf(stderr, "  [T3] stack_bytes after SIZE_MAX = %zu\n", st.stack_bytes);
        ok = false;
    }
    /* Also check SIZE_MAX - 1024 */
    bool near_max_rc = slime_task_pool_set_stack_size(pool, SIZE_MAX - 1024u);
    if (near_max_rc) {
        fail_msg("T3", "set_stack_size(pool, SIZE_MAX - 1024) returned true");
        ok = false;
    }

    /* Live task must reject stack resize */
    assert(slime_task_pool_set_stack_size(pool, 128u * 1024u));
    slime_task_scope_t *scope = slime_task_scope_create(pool);
    slime_chan_t *ch = slime_chan_create_rendezvous(pool, sizeof(uint64_t), "t3");
    assert(slime_task_scope_spawn_fiber(scope, 0, "t3_park", t3_noop_park, ch));
    uint64_t dl = slime_monotonic_now_ns() + 2000000000ULL;
    while (slime_task_pool_parked_count(pool) < 1 && slime_monotonic_now_ns() < dl) sched_yield();
    assert(!slime_task_pool_set_stack_size(pool, 256u * 1024u));
    slime_chan_close(ch, 0);
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    slime_chan_destroy(ch);
    slime_task_scope_destroy(scope);
    slime_task_pool_destroy(pool);
    if (ok) printf("PASS [T3_set_stack_size_edges]\n");
    return ok;
}

/* ---------------------------------------------------------------------------
 * T4: Counter invariants (idle, ready, parked, max_running permit queue, trap,
 *     cancel, post-join, NULL safety, concurrent poller).
 * --------------------------------------------------------------------------- */
static slime_task_poll_t t4_det_step(slime_task_frame_t *frame, void *ctx) {
    slime_chan_t *ch = (slime_chan_t *)ctx;
    uint64_t v = 0;
    int r = slime_chan_poll_recv_wait(ch, frame->id, false, UINT64_MAX, 0, frame->cancelled != 0, &v);
    if (r == 0) return SLIME_POLL_PENDING;
    return r == -3 ? SLIME_POLL_CANCELLED : SLIME_POLL_COMPLETED;
}

static slime_task_poll_t t4_trap_step(slime_task_frame_t *frame, void *ctx) {
    (void)ctx;
    static const char detail[] = "frame-owned trap detail 12345";
    memcpy(frame->bytes, detail, sizeof(detail));
    frame->trap_msg = (const char *)frame->bytes;
    return SLIME_POLL_TRAPPED;
}

typedef struct {
    slime_task_pool_t *pool;
    _Atomic int stop;
    _Atomic int saw_bad;
} t4_poller_t;

static void *t4_poll_stats(void *arg) {
    t4_poller_t *p = (t4_poller_t *)arg;
    while (!atomic_load_explicit(&p->stop, memory_order_acquire)) {
        slime_task_pool_stats_t st;
        slime_task_pool_get_stats(p->pool, &st);
        if (st.ready_count > 10000000u || st.running_count > 10000000u
            || st.parked_count > 10000000u || st.runnable_count > 10000000u
            || st.committed_bytes > st.reserved_bytes + (1u << 20)) {
            atomic_store_explicit(&p->saw_bad, 1, memory_order_release);
            fprintf(stderr, "  [T4] bad stats snapshot: ready=%zu run=%zu park=%zu runnable=%zu res=%zu comm=%zu\n",
                    st.ready_count, st.running_count, st.parked_count, st.runnable_count,
                    st.reserved_bytes, st.committed_bytes);
        }
    }
    return NULL;
}

static slime_task_poll_t t4_yield_once(slime_task_frame_t *frame, void *ctx) {
    (void)ctx;
    if (frame->state_tag == 0) {
        frame->state_tag = 1;
        return SLIME_POLL_YIELDED;
    }
    return SLIME_POLL_COMPLETED;
}

static bool test_t4_counters_invariants(void) {
    /* NULL safety */
    slime_task_pool_get_stats(NULL, NULL);
    slime_task_pool_stats_t st;
    memset(&st, 0xaa, sizeof(st));
    slime_task_pool_get_stats(NULL, &st);
    assert(slime_task_pool_parked_count(NULL) == 0);
    assert(slime_task_pool_approx_bytes(NULL) == 0);

    /* Deterministic exact transition accounting */
    slime_task_pool_t *det = slime_task_pool_create(0, NULL, NULL);
    assert(det);
    slime_task_pool_get_stats(det, &st);
    assert(st.ready_count == 0 && st.running_count == 0 && st.parked_count == 0);
    assert(st.runnable_count == 0 && st.live_tasks == 0);

    slime_task_scope_t *sc = slime_task_scope_create(det);
    slime_chan_t *ch = slime_chan_create(det, 16, sizeof(uint64_t), "t4");
    enum { N = 10 };
    slime_task_id_t ids[N];
    for (int i = 0; i < N; i++) {
        ids[i] = slime_task_scope_spawn(sc, 32, "t4_det", t4_det_step, ch);
        assert(ids[i]);
    }
    slime_task_pool_get_stats(det, &st);
    assert(st.ready_count == N && st.parked_count == 0 && st.runnable_count == N && st.live_tasks == N);

    for (int i = 0; i < N; i++) assert(slime_task_pool_step_specific(det, ids[i]));
    slime_task_pool_get_stats(det, &st);
    assert(st.ready_count == 0 && st.parked_count == N && st.runnable_count == 0 && st.live_tasks == N);

    /* Wake half */
    for (int i = 0; i < N / 2; i++) {
        uint64_t v = (uint64_t)i;
        assert(slime_chan_try_send(ch, &v) == 1);
    }
    slime_task_pool_get_stats(det, &st);
    assert(st.ready_count == N / 2 && st.parked_count == N / 2 && st.runnable_count == N / 2 && st.live_tasks == N);

    /* Cancel remainder and join */
    slime_task_scope_cancel_all(sc);
    assert(slime_task_scope_join_all(sc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    slime_task_pool_get_stats(det, &st);
    assert(st.ready_count == 0 && st.running_count == 0 && st.parked_count == 0);
    assert(st.runnable_count == 0 && st.live_tasks == 0);

    /* Trap message pointing inside frame bytes must remain valid after join */
    slime_chan_destroy(ch);
    slime_task_scope_destroy(sc);

    slime_task_scope_t *tsc = slime_task_scope_create(det);
    slime_task_id_t trap_id = slime_task_scope_spawn(tsc, 64, "t4_trap", t4_trap_step, NULL);
    assert(trap_id);
    slime_task_id_t out_tid = 0;
    const char *out_msg = NULL;
    slime_scope_status_t status = slime_task_scope_join_all(tsc, &out_tid, &out_msg, NULL);
    assert(status == SLIME_SCOPE_TRAPPED && out_tid == trap_id && out_msg != NULL);
    slime_task_pool_get_stats(det, &st);
    assert(st.ready_count == 0 && st.running_count == 0 && st.parked_count == 0 && st.live_tasks == 0);
    slime_task_scope_destroy(tsc);

    /* max_running permit-queue counter accounting (ST_WAIT_RUN) */
    slime_task_scope_t *psc = slime_task_scope_create(det);
    assert(slime_task_scope_set_running_limit(psc, 2));
    slime_task_id_t pids[6];
    for (int i = 0; i < 6; i++) {
        pids[i] = slime_task_scope_spawn(psc, 0, "t4_perm", t4_yield_once, NULL);
        assert(pids[i]);
    }
    slime_task_pool_get_stats(det, &st);
    assert(st.runnable_count == 6 && st.live_tasks == 6);
    assert(slime_task_scope_join_all(psc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    slime_task_pool_get_stats(det, &st);
    assert(st.ready_count == 0 && st.running_count == 0 && st.runnable_count == 0 && st.live_tasks == 0);
    slime_task_scope_destroy(psc);
    slime_task_pool_destroy(det);

    /* Multi-threaded concurrent stats poller */
    slime_task_pool_t *mt = slime_task_pool_create(4, NULL, NULL);
    assert(mt);
    t4_poller_t poller = { mt, 0, 0 };
    pthread_t pth;
    assert(pthread_create(&pth, NULL, t4_poll_stats, &poller) == 0);
    for (int round = 0; round < 20; round++) {
        slime_task_scope_t *msc = slime_task_scope_create(mt);
        for (int i = 0; i < 200; i++) {
            assert(slime_task_scope_spawn(msc, 16, "t4_mt", t4_yield_once, NULL));
        }
        assert(slime_task_scope_join_all(msc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        slime_task_scope_destroy(msc);
    }
    atomic_store_explicit(&poller.stop, 1, memory_order_release);
    pthread_join(pth, NULL);
    assert(atomic_load(&poller.saw_bad) == 0);
    slime_task_pool_get_stats(mt, &st);
    assert(st.ready_count == 0 && st.running_count == 0 && st.parked_count == 0 && st.live_tasks == 0);
    slime_task_pool_destroy(mt);

    printf("PASS [T4_counters_invariants]\n");
    return true;
}

/* ---------------------------------------------------------------------------
 * T5: Bounded per-worker fiber cache, shrink frees immediately, asymmetric
 *     stealing plateau, and destroy-from-worker no-op safety.
 * --------------------------------------------------------------------------- */
static slime_task_poll_t t5_self_destroy(slime_task_frame_t *frame, void *ctx) {
    (void)frame;
    slime_task_pool_destroy((slime_task_pool_t *)ctx);
    return SLIME_POLL_COMPLETED;
}

static bool test_t5_fiber_cache_bounds_and_destroy(void) {
    slime_task_pool_t *pool = slime_task_pool_create(4, NULL, NULL);
    assert(pool);
    assert(slime_task_pool_configure_fiber_cache(pool, 4));
    assert(slime_task_pool_set_stack_size(pool, 64u * 1024u));
    size_t plateau_reserved = 0;
    for (int round = 0; round < 6; round++) {
        slime_task_scope_t *sc = slime_task_scope_create(pool);
        slime_chan_t *gate = slime_chan_create_rendezvous(pool, sizeof(uint64_t), "t5");
        enum { N = 64 };
        for (int i = 0; i < N; i++) {
            assert(slime_task_scope_spawn_fiber(sc, 0, "t5_fib", t3_noop_park, gate));
        }
        uint64_t dl = slime_monotonic_now_ns() + 2000000000ULL;
        while (slime_task_pool_parked_count(pool) < N && slime_monotonic_now_ns() < dl) sched_yield();
        slime_chan_close(gate, 0);
        assert(slime_task_scope_join_all(sc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        slime_task_pool_stats_t st;
        slime_task_pool_get_stats(pool, &st);
        assert(st.fiber_cache_cap == 4);
        assert(st.fiber_cache_count <= 4u * 4u);
        assert(st.committed_bytes <= st.reserved_bytes);
        if (round == 1) plateau_reserved = st.reserved_bytes;
        if (round > 1) assert(st.reserved_bytes <= plateau_reserved + 65536u);
        slime_chan_destroy(gate);
        slime_task_scope_destroy(sc);
    }
    /* Shrink cache cap 4 -> 1 -> 0 and confirm immediate release */
    assert(slime_task_pool_configure_fiber_cache(pool, 1));
    slime_task_pool_stats_t st1;
    slime_task_pool_get_stats(pool, &st1);
    assert(st1.fiber_cache_count <= 4u);
    assert(slime_task_pool_configure_fiber_cache(pool, 0));
    slime_task_pool_stats_t st0;
    slime_task_pool_get_stats(pool, &st0);
    assert(st0.fiber_cache_count == 0u);
    assert(st0.reserved_bytes == st0.approx_bytes);

    /* Calling slime_task_pool_destroy from a worker must be safely ignored */
    slime_task_scope_t *sc = slime_task_scope_create(pool);
    assert(slime_task_scope_spawn(sc, 0, "t5_self", t5_self_destroy, pool));
    assert(slime_task_scope_join_all(sc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    slime_task_scope_destroy(sc);
    slime_task_pool_destroy(pool);
    printf("PASS [T5_fiber_cache_bounds_and_destroy]\n");
    return true;
}

/* ---------------------------------------------------------------------------
 * T6: Channel id_map/heap torture: deadline changes (true->false->true),
 *     UINT64_MAX, colliding/reverse deadlines, FIFO order, cancel + close.
 * --------------------------------------------------------------------------- */
static bool test_t6_chan_map_and_heap_torture(void) {
    slime_task_pool_t *pool = slime_task_pool_create(0, NULL, NULL);
    slime_task_scope_t *sc = slime_task_scope_create(pool);
    slime_chan_t *ch = slime_chan_create_rendezvous(pool, sizeof(uint64_t), "t6");
    enum { N = 1500 };
    uint64_t out = 0, seq = 0;

    /* Park N receivers with alternating reverse/colliding/UINT64_MAX deadlines */
    for (int i = 0; i < N; i++) {
        slime_task_id_t tid = (slime_task_id_t)(i + 1);
        bool has_dl = (i % 3 != 0);
        uint64_t dl = (i % 5 == 0) ? UINT64_MAX : (uint64_t)(10000 - (i / 2) * 3);
        int rc = slime_chan_poll_recv_wait_seq(ch, tid, has_dl, dl, 1, false, &out, &seq);
        assert(rc == 0);
    }
    /* Flip deadlines true -> false -> true -> earlier -> later */
    for (int i = 0; i < N; i += 2) {
        slime_task_id_t tid = (slime_task_id_t)(i + 1);
        assert(slime_chan_poll_recv_wait_seq(ch, tid, false, 0, 1, false, &out, &seq) == 0);
        uint64_t new_dl = (i % 4 == 0) ? 500u : 20000u;
        assert(slime_chan_poll_recv_wait_seq(ch, tid, true, new_dl, 1, false, &out, &seq) == 0);
    }
    /* Cancel every 7th waiter (stress backward-shift delete) */
    for (int i = 0; i < N; i += 7) {
        slime_task_id_t tid = (slime_task_id_t)(i + 1);
        assert(!slime_chan_cancel_recv_waiter(ch, tid, &out));
    }
    /* Expire up to 600ns */
    size_t exp = slime_chan_expire_waiters(ch, 600u);
    assert(exp > 0);
    /* Close releases remaining waiters and frees heaps/maps cleanly */
    slime_chan_close(ch, 0);
    assert(slime_chan_waiter_count(ch) == 0);
    slime_chan_destroy(ch);

    /* Buffered sender deadline flip + FIFO wake verification */
    slime_chan_t *bch = slime_chan_create(pool, 1, sizeof(uint64_t), "t6_buf");
    uint64_t seed = 999;
    assert(slime_chan_try_send(bch, &seed) == 1);
    slime_task_id_t sids[64];
    for (int i = 0; i < 64; i++) {
        sids[i] = slime_task_scope_spawn(sc, 0, "t6_s", t4_det_step, bch);
        assert(sids[i]);
        uint64_t v = (uint64_t)(i + 1);
        assert(slime_chan_poll_send_wait(bch, sids[i], &v, true, 5000 + (uint64_t)i, 1, false, NULL) == 0);
    }
    /* Drain first item + verify FIFO order of subsequent senders */
    assert(slime_chan_recv_state(bch, &out) == 1 && out == 999);
    for (int i = 0; i < 64; i++) {
        assert(slime_chan_recv_state(bch, &out) == 1 && out == (uint64_t)(i + 1));
        assert(slime_chan_take_send_wait_result(bch, sids[i], NULL) == 1);
    }
    slime_task_scope_cancel_all(sc);
    assert(slime_task_scope_join_all(sc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    slime_chan_destroy(bch);
    slime_task_scope_destroy(sc);
    slime_task_pool_destroy(pool);
    printf("PASS [T6_chan_map_and_heap_torture]\n");
    return true;
}

/* ---------------------------------------------------------------------------
 * T7: Guard page source trace (child process) + discard-vs-step ownership.
 * --------------------------------------------------------------------------- */
#if !defined(__SANITIZE_ADDRESS__) && !defined(__SANITIZE_THREAD__)
#if defined(__has_feature)
#if !__has_feature(address_sanitizer) && !__has_feature(thread_sanitizer)
#define S04_T7_GUARD_STACKS 1
#endif
#else
#define S04_T7_GUARD_STACKS 1
#endif
#endif
#if defined(S04_T7_GUARD_STACKS)
static _Atomic int g_t7_sink;
static void __attribute__((noinline)) t7_touch(volatile uint8_t *p, size_t n) {
    for (size_t i = 0; i < n; i += 256) p[i] = (uint8_t)i;
    atomic_fetch_add_explicit(&g_t7_sink, p[0] + p[n - 1], memory_order_relaxed);
}

static void __attribute__((noinline)) t7_recurse(int depth) {
    if (depth > 100000) return;
    volatile uint8_t pad[4096];
    t7_touch(pad, sizeof(pad));
    t7_recurse(depth + 1);
}

static slime_task_poll_t t7_overflow_step(slime_task_frame_t *frame, void *ctx) {
    (void)frame; (void)ctx;
    t7_recurse(1);
    return SLIME_POLL_COMPLETED;
}
#endif

typedef struct {
    _Atomic int ran_step;
    _Atomic int ran_discard;
} t7_own_t;

static slime_task_poll_t t7_own_step(slime_task_frame_t *frame, void *ctx) {
    (void)frame;
    t7_own_t *o = (t7_own_t *)ctx;
    atomic_fetch_add(&o->ran_step, 1);
    return SLIME_POLL_COMPLETED;
}

static void t7_own_discard(void *ctx) {
    t7_own_t *o = (t7_own_t *)ctx;
    atomic_fetch_add(&o->ran_discard, 1);
}

static bool test_t7_guard_page_and_discard(void) {
    /* Ownership: exactly one of step or discard runs for admitted guarded fiber */
    slime_task_pool_t *pool = slime_task_pool_create(0, NULL, NULL);
    slime_task_scope_t *sc = slime_task_scope_create(pool);
    t7_own_t o_ok = {0}, o_cancel = {0};
    assert(slime_task_scope_spawn_fiber_guarded(sc, 0, "o_ok", t7_own_step, &o_ok, t7_own_discard));
    assert(slime_task_scope_join_all(sc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(atomic_load(&o_ok.ran_step) == 1 && atomic_load(&o_ok.ran_discard) == 0);

    slime_task_scope_cancel_all(sc);
    /* Rejected spawn into cancelled scope returns 0 and leaves ownership with caller */
    t7_own_t o_rej = {0};
    assert(slime_task_scope_spawn_fiber_guarded(sc, 0, "o_rej", t7_own_step, &o_rej, t7_own_discard) == 0);
    assert(atomic_load(&o_rej.ran_step) == 0 && atomic_load(&o_rej.ran_discard) == 0);
    (void)o_cancel;
    slime_task_scope_destroy(sc);

    /* Admitted then cancelled before first poll -> discard runs once, step never runs */
    sc = slime_task_scope_create(pool);
    slime_task_id_t cid = slime_task_scope_spawn_fiber_guarded(sc, 0, "o_c", t7_own_step, &o_cancel, t7_own_discard);
    assert(cid);
    slime_task_scope_cancel_all(sc);
    assert(slime_task_scope_join_all(sc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(atomic_load(&o_cancel.ran_step) == 0 && atomic_load(&o_cancel.ran_discard) == 1);
    slime_task_scope_destroy(sc);
    slime_task_pool_destroy(pool);

#if !defined(__SANITIZE_ADDRESS__) && !defined(__SANITIZE_THREAD__)
    bool san = false;
#if defined(__has_feature)
#if __has_feature(address_sanitizer) || __has_feature(thread_sanitizer)
    san = true;
#endif
#endif
    if (!san) {
        int pfd[2];
        assert(pipe(pfd) == 0);
        pid_t pid = fork();
        assert(pid >= 0);
        if (pid == 0) {
            close(pfd[0]);
            dup2(pfd[1], STDERR_FILENO);
            close(pfd[1]);
            slime_task_pool_t *cp = slime_task_pool_create(1, NULL, NULL);
            slime_task_scope_t *cs = slime_task_scope_create(cp);
            assert(slime_task_pool_set_stack_size(cp, 64u * 1024u));
            slime_task_scope_spawn_fiber(cs, 0, "blind_overflow_fn:42", t7_overflow_step, NULL);
            slime_task_scope_join_all(cs, NULL, NULL, NULL);
            _exit(0);
        }
        close(pfd[1]);
        char buf[512];
        memset(buf, 0, sizeof(buf));
        ssize_t nr = read(pfd[0], buf, sizeof(buf) - 1);
        close(pfd[0]);
        int st = 0;
        assert(waitpid(pid, &st, 0) == pid);
        if (!WIFEXITED(st) || WEXITSTATUS(st) != 134 || nr <= 0
            || strstr(buf, "blind_overflow_fn:42") == NULL
            || strstr(buf, "stack_bytes=") == NULL) {
            fprintf(stderr, "  [T7] child status=0x%x stderr='%s'\n", st, buf);
            fail_msg("T7_guard_page", "missing guard-page source trace or wrong exit status");
            return false;
        }
    }
#endif
    printf("PASS [T7_guard_page_and_discard]\n");
    return true;
}

int main(void) {
    bool all_ok = true;
    all_ok &= test_t1_lost_timer_wakeup();
    all_ok &= test_t2_yield_status_race();
    all_ok &= test_t3_set_stack_size_edges();
    all_ok &= test_t4_counters_invariants();
    all_ok &= test_t5_fiber_cache_bounds_and_destroy();
    all_ok &= test_t6_chan_map_and_heap_torture();
    all_ok &= test_t7_guard_page_and_discard();
    return all_ok ? 0 : 1;
}
