#ifdef __APPLE__
#define _DARWIN_C_SOURCE
#else
#define _POSIX_C_SOURCE 200809L
#endif

#ifndef _WIN32
#include <sys/wait.h>
#endif
#include "slime_tasks.h"

#include <assert.h>
#include <math.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>
#include <time.h>
#include <unistd.h>

static uint64_t f64_bits(double v) {
    uint64_t b = 0;
    memcpy(&b, &v, sizeof(b));
    return b;
}

static long rss_kb(void) {
    struct rusage ru;
    if (getrusage(RUSAGE_SELF, &ru) != 0) {
        return 0;
    }
#ifdef __APPLE__
    return ru.ru_maxrss / 1024L;
#else
    return ru.ru_maxrss;
#endif
}

/* 1. 100,000 parked tasks footprint check */
static slime_task_poll_t park_step(slime_task_frame_t *frame, void *ctx) {
    slime_chan_t *ch = (slime_chan_t *)ctx;
    uint64_t val = 0;
    int r = slime_chan_poll_recv(ch, frame->id, &val);
    assert(r != SLIME_CHAN_NO_MEMORY);
    if (r == 1) {
        (void)slime_frame_write_bytes(frame, 8, &val, sizeof(val));
        return SLIME_POLL_COMPLETED;
    }
    if (r == 0) {
        return SLIME_POLL_PENDING;
    }
    return SLIME_POLL_CANCELLED;
}

static void test_100k_parked(void) {
    const size_t N = 100000;
    long rss_before = rss_kb();
    slime_task_pool_t *pool = slime_task_pool_create(0, NULL, NULL);
    assert(pool);
    slime_chan_t *ch = slime_chan_create(pool, N, sizeof(uint64_t), "park");
    assert(ch);
    slime_task_scope_t *scope = slime_task_scope_create(pool);
    assert(scope);

    for (size_t i = 0; i < N; i++) {
        slime_task_id_t id = slime_task_scope_spawn(scope, 16, "park_site", park_step, ch);
        assert(id != 0);
    }
    for (size_t i = 1; i <= N; i++) {
        assert(slime_task_pool_step_specific(pool, (slime_task_id_t)i));
    }
    assert(slime_task_pool_parked_count(pool) == N);
    size_t bytes = slime_task_pool_approx_bytes(pool);
    long rss_after = rss_kb();
    long rss_delta_kb = rss_after - rss_before;
    printf("[c11] 100k parked: approx_bytes=%zu (%.2f MiB), rss_delta=%.2f MiB\n",
           bytes, (double)bytes / (1024.0 * 1024.0), (double)rss_delta_kb / 1024.0);
    assert(bytes < 200UL * 1024UL * 1024UL);
    assert(rss_delta_kb < 200L * 1024L);

    slime_chan_close(ch, 0);
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    slime_task_scope_destroy(scope);
    slime_chan_destroy(ch);
    slime_task_pool_destroy(pool);
}

/* 2. Deterministic bit-exact par_for_reduce */
typedef struct dot_ctx_t {
    const double *xs;
    const double *ys;
} dot_ctx_t;

static void dot_leaf(size_t start, size_t end, void *out, void *u) {
    const dot_ctx_t *ctx = (const dot_ctx_t *)u;
    double acc = 0.0;
    for (size_t i = start; i < end; i++) {
        acc += ctx->xs[i] * ctx->ys[i];
    }
    memcpy(out, &acc, sizeof(acc));
}

static void dot_merge(const void *l, const void *r, void *out, void *u) {
    (void)u;
    double a = 0.0, b = 0.0;
    memcpy(&a, l, sizeof(a));
    memcpy(&b, r, sizeof(b));
    double s = a + b;
    memcpy(out, &s, sizeof(s));
}

typedef struct auto_par_ctx_t {
    _Atomic int in_flight;
    _Atomic int max_in_flight;
    uint64_t sleep_ns;
} auto_par_ctx_t;

static void auto_par_leaf(size_t start, size_t end, void *out, void *u) {
    auto_par_ctx_t *ctx = (auto_par_ctx_t *)u;
    int cur = atomic_fetch_add(&ctx->in_flight, 1) + 1;
    int prev = atomic_load(&ctx->max_in_flight);
    while (cur > prev && !atomic_compare_exchange_weak(&ctx->max_in_flight, &prev, cur)) {
    }
    if (ctx->sleep_ns > 0) {
        struct timespec req = { 0, (long)ctx->sleep_ns };
        nanosleep(&req, NULL);
    }
    double sum = 0.0;
    for (size_t i = start; i < end; i++) {
        sum += 1.0 / ((double)i + 1.0);
    }
    memcpy(out, &sum, sizeof(sum));
    atomic_fetch_sub(&ctx->in_flight, 1);
}

static void test_par_for_auto_threads_and_leaf(void) {
    const double id = 0.0;
    const size_t thread_counts[4] = { 0, 1, 2, 4 };
    uint64_t ref_bits = 0;
    for (size_t k = 0; k < 4; k++) {
        auto_par_ctx_t ctx;
        atomic_init(&ctx.in_flight, 0);
        atomic_init(&ctx.max_in_flight, 0);
        ctx.sleep_ns = thread_counts[k] == 0 ? 80000000ULL : 0ULL;
        double out = 0.0;
        assert(slime_par_for_reduce(
            thread_counts[k], 4, 0, sizeof(double), &out, &id, auto_par_leaf, dot_merge, &ctx));
        uint64_t b = f64_bits(out);
        if (k == 0) {
            ref_bits = b;
            long ncpu = sysconf(_SC_NPROCESSORS_ONLN);
            if (ncpu >= 2) {
                assert(atomic_load(&ctx.max_in_flight) >= 2);
            }
        } else {
            assert(b == ref_bits);
        }
    }
    printf("[c11] par_for_reduce auto threads/leaf (len=4) bit-exact: 0x%016llx\n",
           (unsigned long long)ref_bits);
}

static void test_par_for_bit_exact(void) {
    const size_t N = 200000;
    double *xs = (double *)malloc(N * sizeof(double));
    double *ys = (double *)malloc(N * sizeof(double));
    assert(xs && ys);
    for (size_t i = 0; i < N; i++) {
        double t = (double)i * 0.000137 + 1e-7;
        xs[i] = sin(t) * 1e3 + (double)i * 1e-9;
        ys[i] = cos((double)i * 0.00191) * 0.75 + 1e-11 * (double)i;
    }
    dot_ctx_t ctx = { xs, ys };
    const double id = 0.0;
    const size_t thread_counts[5] = { 1, 2, 4, 8, 16 };
    uint64_t ref_bits = 0;
    for (size_t k = 0; k < 5; k++) {
        double out = 0.0;
        assert(slime_par_for_reduce(
            thread_counts[k], N, 1024, sizeof(double), &out, &id, dot_leaf, dot_merge, &ctx));
        uint64_t b = f64_bits(out);
        if (k == 0) {
            ref_bits = b;
        } else {
            assert(b == ref_bits);
        }
    }
    printf("[c11] par_for_reduce bit-exact f64 across 1/2/4/8/16 threads: 0x%016llx\n",
           (unsigned long long)ref_bits);
    free(xs);
    free(ys);
}

/* 3. Sibling trap + reverse-order @on_cancel unwind */
typedef struct cancel_log_t {
    pthread_mutex_t mu;
    slime_task_id_t tasks[16];
    uint32_t slots[16];
    size_t len;
} cancel_log_t;

static void record_event(const slime_runtime_event_t *ev, void *ctx) {
    cancel_log_t *log = (cancel_log_t *)ctx;
    if (ev->kind == SLIME_EV_CANCEL) {
        pthread_mutex_lock(&log->mu);
        if (log->len < 16) {
            log->tasks[log->len] = ev->task_id;
            log->slots[log->len] = ev->resource_slot;
            log->len++;
        }
        pthread_mutex_unlock(&log->mu);
    }
}

static void noop_cancel(slime_task_frame_t *f, uint32_t slot, void *ctx) {
    (void)f;
    (void)slot;
    (void)ctx;
}

static slime_task_poll_t sibling_step(slime_task_frame_t *f, void *ctx) {
    slime_chan_t *ch = (slime_chan_t *)ctx;
    if (f->state_tag == 0) {
        assert(slime_frame_register_on_cancel(f, 1, "db", noop_cancel, NULL));
        assert(slime_frame_register_on_cancel(f, 2, "fd", noop_cancel, NULL));
        assert(slime_frame_register_on_cancel(f, 3, "buf", noop_cancel, NULL));
        f->state_tag = 1;
    }
    uint32_t v = 0;
    int r = slime_chan_poll_recv(ch, f->id, &v);
    assert(r != SLIME_CHAN_NO_MEMORY);
    if (r == 0) {
        return SLIME_POLL_PENDING;
    }
    return SLIME_POLL_COMPLETED;
}

static slime_task_poll_t trap_step(slime_task_frame_t *f, void *ctx) {
    (void)ctx;
    f->trap_msg = "sibling_boom";
    return SLIME_POLL_TRAPPED;
}

static void read_live_field(slime_task_frame_t *frame, uint32_t slot, void *ctx) {
    assert(frame->cancelled);
    uint32_t value = 0;
    assert(slime_frame_read_bytes(frame, 4, &value, sizeof(value)));
    assert(value == 41);
    uint32_t *order = ctx;
    *order = *order * 10 + slot;
}

static slime_task_poll_t cancel_with_borrow(slime_task_frame_t *frame, void *ctx) {
    uint32_t value = 41;
    assert(slime_frame_write_bytes(frame, 4, &value, sizeof(value)));
    for (uint32_t slot = 1; slot <= 3; slot++) {
        assert(slime_frame_register_on_cancel(frame, slot, "view", read_live_field, ctx));
    }
    assert(slime_frame_disarm_on_cancel(frame, 2));
    return SLIME_POLL_CANCELLED;
}

static void test_cancel_with_borrow(void) {
    uint32_t order = 0;
    slime_task_pool_t *pool = slime_task_pool_create(0, NULL, NULL);
    slime_task_scope_t *scope = slime_task_scope_create(pool);
    (void)slime_task_scope_spawn(scope, 8, "reader", cancel_with_borrow, &order);
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(order == 31);
    slime_task_scope_destroy(scope);
    slime_task_pool_destroy(pool);
}

typedef struct step_on_cancel_ctx_t {
    slime_chan_t *ch;
    int saw_rc;
    int calls;
} step_on_cancel_ctx_t;

static slime_task_poll_t step_on_cancel_task(slime_task_frame_t *frame, void *ctx) {
    step_on_cancel_ctx_t *s = ctx;
    s->calls++;
    if (frame->state_tag == 0) {
        slime_frame_set_step_on_cancel(frame, true);
        frame->state_tag = 1;
    }
    uint64_t val = 0;
    int rc = slime_chan_poll_recv_wait(s->ch, frame->id, false, 0, 0, frame->cancelled != 0, &val);
    if (rc == 0) return SLIME_POLL_PENDING;
    s->saw_rc = rc;
    return SLIME_POLL_COMPLETED;
}

static void test_step_on_cancel(void) {
    slime_task_pool_t *pool = slime_task_pool_create(0, NULL, NULL);
    slime_chan_t *ch = slime_chan_create(pool, 1, sizeof(uint64_t), "soc");
    slime_task_scope_t *pre = slime_task_scope_create(pool);
    step_on_cancel_ctx_t c_pre = { ch, 0, 0 };
    assert(slime_task_scope_spawn(pre, 0, "pre", step_on_cancel_task, &c_pre) != 0);
    slime_task_scope_cancel_all(pre);
    assert(slime_task_scope_join_all(pre, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(c_pre.calls == 0);
    slime_task_scope_destroy(pre);

    slime_task_scope_t *post = slime_task_scope_create(pool);
    step_on_cancel_ctx_t c_post = { ch, 0, 0 };
    slime_task_id_t id = slime_task_scope_spawn(post, 0, "post", step_on_cancel_task, &c_post);
    assert(id != 0 && slime_task_pool_step_specific(pool, id));
    assert(c_post.calls == 1 && slime_task_pool_parked_count(pool) == 1);
    slime_task_scope_cancel_all(post);
    assert(slime_task_scope_join_all(post, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(c_post.calls == 2 && c_post.saw_rc == -3 && !slime_chan_waiter_count(ch));
    slime_task_scope_destroy(post);
    slime_chan_destroy(ch);
    slime_task_pool_destroy(pool);
}

static void test_cancel_unwind(void) {
    cancel_log_t log;
    memset(&log, 0, sizeof(log));
    pthread_mutex_init(&log.mu, NULL);
    slime_task_pool_t *pool = slime_task_pool_create(4, record_event, &log);
    slime_chan_t *ch = slime_chan_create(pool, 1, sizeof(uint32_t), "gate");
    slime_task_scope_t *scope = slime_task_scope_create(pool);

    slime_task_id_t s1 = slime_task_scope_spawn(scope, 0, "s1", sibling_step, ch);
    slime_task_id_t s2 = slime_task_scope_spawn(scope, 0, "s2", sibling_step, ch);
    struct timespec ts = { 0, 10000000L };
    nanosleep(&ts, NULL);
    (void)slime_task_scope_spawn(scope, 0, "boom", trap_step, NULL);

    slime_task_id_t tr_id = 0;
    const char *tr_msg = NULL;
    assert(slime_task_scope_join_all(scope, &tr_id, &tr_msg, NULL) == SLIME_SCOPE_TRAPPED);
    assert(tr_msg && strcmp(tr_msg, "sibling_boom") == 0);
    assert(log.len == 6);
    uint32_t expected[3] = { 3, 2, 1 };
    size_t c1 = 0, c2 = 0;
    for (size_t i = 0; i < log.len; i++) {
        if (log.tasks[i] == s1) {
            assert(log.slots[i] == expected[c1++]);
        } else if (log.tasks[i] == s2) {
            assert(log.slots[i] == expected[c2++]);
        }
    }
    assert(c1 == 3 && c2 == 3);
    slime_task_scope_destroy(scope);
    slime_chan_destroy(ch);
    slime_task_pool_destroy(pool);
    pthread_mutex_destroy(&log.mu);
    printf("[c11] sibling trap reverse @on_cancel unwind: PASS\n");
}

/* 4. 2-task and 4-task deadlock detection */
typedef struct dl_ctx_t {
    slime_lock_t *hold;
    slime_lock_t *want;
    size_t *acquired_count;
    size_t total;
} dl_ctx_t;

static slime_task_poll_t dl_step(slime_task_frame_t *f, void *u) {
    dl_ctx_t *ctx = (dl_ctx_t *)u;
    if (f->state_tag == 0) {
        if (!slime_lock_poll_acquire(ctx->hold, f->id)) {
            return SLIME_POLL_PENDING;
        }
        f->state_tag = 1;
        (*ctx->acquired_count)++;
        return SLIME_POLL_YIELDED;
    }
    if (*ctx->acquired_count < ctx->total) {
        return SLIME_POLL_YIELDED;
    }
    if (!slime_lock_poll_acquire(ctx->want, f->id)) {
        return SLIME_POLL_PENDING;
    }
    (void)slime_lock_release(ctx->want, f->id);
    (void)slime_lock_release(ctx->hold, f->id);
    return SLIME_POLL_COMPLETED;
}

static void run_deadlock_case(size_t n) {
    slime_task_pool_t *pool = slime_task_pool_create(0, NULL, NULL);
    slime_lock_t *locks[4];
    dl_ctx_t ctxs[4];
    static const char *labels[4] = { "L0", "L1", "L2", "L3" };
    static const char *sites[4] = { "t0::lock", "t1::lock", "t2::lock", "t3::lock" };
    size_t acquired = 0;
    for (size_t i = 0; i < n; i++) {
        locks[i] = slime_lock_create(pool, labels[i]);
    }
    slime_task_scope_t *scope = slime_task_scope_create(pool);
    for (size_t i = 0; i < n; i++) {
        ctxs[i].hold = locks[i];
        ctxs[i].want = locks[(i + 1) % n];
        ctxs[i].acquired_count = &acquired;
        ctxs[i].total = n;
        (void)slime_task_scope_spawn(scope, 0, sites[i], dl_step, &ctxs[i]);
    }
    slime_deadlock_report_t report;
    assert(slime_task_scope_join_all(scope, NULL, NULL, &report) == SLIME_SCOPE_DEADLOCK);
    assert(report.len == n);
    for (size_t i = 0; i < report.len; i++) {
        assert(report.edges[i].task_site && report.edges[i].task_site[0] != '\0');
        assert(report.edges[i].holder_site && report.edges[i].holder_site[0] != '\0');
    }
    slime_deadlock_report_free(&report);
    slime_task_scope_destroy(scope);
    for (size_t i = 0; i < n; i++) {
        slime_lock_destroy(locks[i]);
    }
    slime_task_pool_destroy(pool);
}

/* 5. Multi-thread MPMC Chan + fair ticket Lock stress */
typedef struct stress_ctx_t {
    slime_chan_t *ch;
    slime_lock_t *lk;
    pthread_mutex_t mu;
    uint64_t total_items;
    uint64_t producers;
    uint64_t prod_done;
    uint64_t sum;
} stress_ctx_t;

typedef struct prod_arg_t {
    stress_ctx_t *s;
    uint64_t start;
} prod_arg_t;

static slime_task_poll_t prod_step(slime_task_frame_t *f, void *u) {
    prod_arg_t *pa = (prod_arg_t *)u;
    stress_ctx_t *s = pa->s;
    uint64_t idx = 0;
    (void)slime_frame_read_bytes(f, 0, &idx, sizeof(idx));
    if (f->state_tag == 1) {
        int sr = slime_chan_take_send_result(s->ch, f->id);
        if (sr == 1) {
            f->state_tag = 0;
            idx += s->producers;
            (void)slime_frame_write_bytes(f, 0, &idx, sizeof(idx));
        } else if (sr < 0) {
            return SLIME_POLL_CANCELLED;
        } else {
            return SLIME_POLL_PENDING;
        }
    } else if (f->state_tag == 0 && idx == 0 && pa->start > 0) {
        idx = pa->start;
        (void)slime_frame_write_bytes(f, 0, &idx, sizeof(idx));
    }
    if (idx >= s->total_items) {
        pthread_mutex_lock(&s->mu);
        s->prod_done++;
        bool last = (s->prod_done == s->producers);
        pthread_mutex_unlock(&s->mu);
        if (last) {
            slime_chan_close(s->ch, f->id);
        }
        return SLIME_POLL_COMPLETED;
    }
    uint64_t val = idx + 1;
    int r = slime_chan_poll_send(s->ch, f->id, &val);
    assert(r != SLIME_CHAN_NO_MEMORY);
    if (r == 1) {
        idx += s->producers;
        (void)slime_frame_write_bytes(f, 0, &idx, sizeof(idx));
        return SLIME_POLL_YIELDED;
    }
    if (r == 0) {
        f->state_tag = 1;
        return SLIME_POLL_PENDING;
    }
    return SLIME_POLL_CANCELLED;
}

static slime_task_poll_t cons_step(slime_task_frame_t *f, void *u) {
    stress_ctx_t *s = (stress_ctx_t *)u;
    if (f->state_tag == 0) {
        uint64_t v = 0;
        int r = slime_chan_poll_recv(s->ch, f->id, &v);
        assert(r != SLIME_CHAN_NO_MEMORY);
        if (r == 1) {
            (void)slime_frame_write_bytes(f, 0, &v, sizeof(v));
            f->state_tag = 1;
        } else if (r == 0) {
            return SLIME_POLL_PENDING;
        } else {
            return SLIME_POLL_COMPLETED;
        }
    }
    if (!slime_lock_poll_acquire(s->lk, f->id)) {
        return SLIME_POLL_PENDING;
    }
    uint64_t v = 0;
    (void)slime_frame_read_bytes(f, 0, &v, sizeof(v));
    s->sum += v;
    assert(slime_lock_release(s->lk, f->id));
    f->state_tag = 0;
    return SLIME_POLL_YIELDED;
}

static void test_mpmc_and_lock_stress(void) {
    const size_t tcounts[4] = { 1, 2, 4, 8 };
    for (int round = 0; round < 200; round++) {
        size_t threads = tcounts[round % 4];
        slime_task_pool_t *pool = slime_task_pool_create(threads, NULL, NULL);
        stress_ctx_t s;
        memset(&s, 0, sizeof(s));
        pthread_mutex_init(&s.mu, NULL);
        s.ch = slime_chan_create(pool, 4, sizeof(uint64_t), "pipe");
        s.lk = slime_lock_create(pool, "sum");
        s.total_items = 200;
        s.producers = 4;
        slime_task_scope_t *scope = slime_task_scope_create(pool);
        prod_arg_t pa[4];
        for (uint64_t p = 0; p < 4; p++) {
            pa[p].s = &s;
            pa[p].start = p;
            (void)slime_task_scope_spawn(scope, 8, "prod", prod_step, &pa[p]);
        }
        for (int c = 0; c < 4; c++) {
            (void)slime_task_scope_spawn(scope, 8, "cons", cons_step, &s);
        }
        assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        uint64_t want = s.total_items * (s.total_items + 1) / 2;
        assert(s.sum == want);
        slime_task_scope_destroy(scope);
        slime_lock_destroy(s.lk);
        slime_chan_destroy(s.ch);
        slime_task_pool_destroy(pool);
        pthread_mutex_destroy(&s.mu);
    }
    printf("[c11] 200-round MPMC Chan + fair Lock stress: PASS\n");
}

/* 6. Cancelled waiter[0] must not strand waiter[1] on a fair ticket lock */
typedef struct cwait_ctx_t {
    slime_lock_t *lk;
    int got;
} cwait_ctx_t;

static slime_task_poll_t hold_step(slime_task_frame_t *f, void *u) {
    cwait_ctx_t *c = (cwait_ctx_t *)u;
    if (f->state_tag == 0) {
        assert(slime_lock_poll_acquire(c->lk, f->id));
        f->state_tag = 1;
        return SLIME_POLL_PENDING;
    }
    assert(slime_lock_release(c->lk, f->id));
    return SLIME_POLL_COMPLETED;
}

static slime_task_poll_t waiter_step(slime_task_frame_t *f, void *u) {
    cwait_ctx_t *c = (cwait_ctx_t *)u;
    if (slime_lock_poll_acquire(c->lk, f->id)) {
        c->got = 1;
        assert(slime_lock_release(c->lk, f->id));
        return SLIME_POLL_COMPLETED;
    }
    return SLIME_POLL_PENDING;
}

static void test_cancelled_lock_waiter(void) {
    slime_task_pool_t *pool = slime_task_pool_create(0, NULL, NULL);
    slime_lock_t *lk = slime_lock_create(pool, "mtx");
    slime_task_scope_t *s_hold = slime_task_scope_create(pool);
    slime_task_scope_t *s_cancel = slime_task_scope_create(pool);
    slime_task_scope_t *s_wait = slime_task_scope_create(pool);
    cwait_ctx_t ch = { lk, 0 }, cc = { lk, 0 }, cw = { lk, 0 };
    slime_task_id_t th = slime_task_scope_spawn(s_hold, 0, "hold", hold_step, &ch);
    slime_task_id_t tc = slime_task_scope_spawn(s_cancel, 0, "cancel", waiter_step, &cc);
    slime_task_id_t tw = slime_task_scope_spawn(s_wait, 0, "wait", waiter_step, &cw);
    assert(slime_task_pool_step_specific(pool, th));
    assert(slime_task_pool_step_specific(pool, tc));
    assert(slime_task_pool_step_specific(pool, tw));
    slime_task_scope_cancel_all(s_cancel);
    assert(slime_task_scope_join_all(s_cancel, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    slime_lock_release(lk, th);
    assert(slime_task_scope_join_all(s_wait, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(cw.got == 1);
    slime_task_scope_destroy(s_wait);
    slime_task_scope_destroy(s_cancel);
    slime_task_scope_destroy(s_hold);
    slime_lock_destroy(lk);
    slime_task_pool_destroy(pool);
    printf("[c11] cancelled lock waiter does not strand later tickets: PASS\n");
}

static slime_task_poll_t destroy_from_worker(slime_task_frame_t *frame, void *ctx) {
    (void)frame;
    slime_task_pool_destroy(ctx);
    return SLIME_POLL_COMPLETED;
}

static void test_worker_cannot_destroy_borrowed_pool(void) {
    slime_task_pool_t *pool = slime_task_pool_create(2, NULL, NULL);
    assert(pool);
    for (int turn = 0; turn < 2; ++turn) {
        slime_task_scope_t *scope = slime_task_scope_create(pool);
        assert(scope);
        assert(slime_task_scope_spawn(scope, 0, "destroy", destroy_from_worker, pool));
        assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        slime_task_scope_destroy(scope);
    }
    slime_task_pool_destroy(pool);
}

typedef struct {
    slime_chan_t *gate;
    const char *msg;
} det_trap_ctx_t;

static slime_task_poll_t fiber_trap_after_gate(slime_task_frame_t *f, void *ctx) {
    det_trap_ctx_t *tc = (det_trap_ctx_t *)ctx;
    uint64_t v = 0;
    (void)slime_chan_recv_wait_blocking(tc->gate, UINT64_MAX, &v);
    f->trap_msg = tc->msg;
    return SLIME_POLL_TRAPPED;
}

static slime_task_poll_t fiber_trap_now(slime_task_frame_t *f, void *ctx) {
    f->trap_msg = (const char *)ctx;
    return SLIME_POLL_TRAPPED;
}

static void test_deterministic_trap_selection(void) {
    slime_task_pool_t *pool = slime_task_pool_create(1, NULL, NULL);
    slime_chan_t *gate = slime_chan_create(pool, 1, sizeof(uint64_t), "trap_det");
    slime_task_scope_t *scope = slime_task_scope_create(pool);
    assert(pool && gate && scope);

    det_trap_ctx_t low_ctx = { gate, "low" };
    slime_task_id_t low =
        slime_task_scope_spawn_fiber(scope, 0, "low", fiber_trap_after_gate, &low_ctx);
    assert(low != 0);
    const struct timespec pause = { 0, 100000L };
    while (slime_task_pool_parked_count(pool) != 1) {
        nanosleep(&pause, NULL);
    }
    /* High traps first and cancels the scope, waking low to trap second. */
    slime_task_id_t high =
        slime_task_scope_spawn_fiber(scope, 0, "high", fiber_trap_now, "high");
    assert(high != 0 && low < high);

    slime_task_id_t trap_id = 0;
    const char *trap_msg = NULL;
    assert(slime_task_scope_join_all(scope, &trap_id, &trap_msg, NULL) == SLIME_SCOPE_TRAPPED);
    assert(trap_id == low);
    assert(trap_msg && strcmp(trap_msg, "low") == 0);

    slime_task_scope_destroy(scope);
    slime_chan_destroy(gate);
    slime_task_pool_destroy(pool);
    printf("[c11] deterministic lowest-task-id trap selection: PASS\n");
}

typedef struct {
    slime_chan_t *ch;
    uint64_t val;
    int rc;
} xpool_chan_ctx_t;

static slime_task_poll_t xpool_recv_fiber(slime_task_frame_t *f, void *ctx) {
    (void)f;
    xpool_chan_ctx_t *xc = (xpool_chan_ctx_t *)ctx;
    xc->rc = slime_chan_recv_wait_blocking(xc->ch, slime_monotonic_now_ns() + 5000000000ULL, &xc->val);
    return SLIME_POLL_COMPLETED;
}

static slime_task_poll_t xpool_send_fiber(slime_task_frame_t *f, void *ctx) {
    (void)f;
    xpool_chan_ctx_t *xc = (xpool_chan_ctx_t *)ctx;
    xc->rc = slime_chan_send_wait_blocking(xc->ch, &xc->val, slime_monotonic_now_ns() + 5000000000ULL, NULL);
    return SLIME_POLL_COMPLETED;
}

static void test_cross_pool_channel_blocking(void) {
    slime_task_pool_t *pa = slime_task_pool_create(2, NULL, NULL);
    slime_task_pool_t *pb = slime_task_pool_create(2, NULL, NULL);
    slime_chan_t *buf = slime_chan_create(pa, 1, sizeof(uint64_t), "xpool_buf");
    slime_chan_t *rdv = slime_chan_create_rendezvous(pa, sizeof(uint64_t), "xpool_rdv");
    assert(pa && pb && buf && rdv);

    const struct timespec pause = { 0, 1000000L };

    /* Buffered: pool_B fiber blocks in recv until pool_A fiber sends. */
    slime_task_scope_t *sa = slime_task_scope_create(pa);
    slime_task_scope_t *sb = slime_task_scope_create(pb);
    xpool_chan_ctx_t rctx = { buf, 0, 0 }, sctx = { buf, 0x51a7eULL, 0 };
    assert(slime_task_scope_spawn_fiber(sb, 0, "xb_recv", xpool_recv_fiber, &rctx));
    while (slime_chan_waiter_count(buf) == 0) nanosleep(&pause, NULL);
    assert(slime_task_scope_spawn_fiber(sa, 0, "xa_send", xpool_send_fiber, &sctx));
    assert(slime_task_scope_join_all(sb, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(slime_task_scope_join_all(sa, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(rctx.rc == 1 && rctx.val == 0x51a7eULL && sctx.rc == 1);
    slime_task_scope_destroy(sb);
    slime_task_scope_destroy(sa);

    /* Buffered full: pool_B fiber blocks in send until pool_A fiber drains both. */
    uint64_t fill = 0x1111ULL;
    assert(slime_chan_try_send(buf, &fill) == 1);
    sa = slime_task_scope_create(pa);
    sb = slime_task_scope_create(pb);
    xpool_chan_ctx_t s2 = { buf, 0x2222ULL, 0 }, r1 = { buf, 0, 0 }, r2 = { buf, 0, 0 };
    assert(slime_task_scope_spawn_fiber(sb, 0, "xb_send", xpool_send_fiber, &s2));
    while (slime_chan_waiter_count(buf) == 0) nanosleep(&pause, NULL);
    assert(slime_task_scope_spawn_fiber(sa, 0, "xa_r1", xpool_recv_fiber, &r1));
    assert(slime_task_scope_join_all(sb, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(slime_task_scope_spawn_fiber(sa, 0, "xa_r2", xpool_recv_fiber, &r2));
    assert(slime_task_scope_join_all(sa, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(s2.rc == 1 && r1.rc == 1 && r2.rc == 1 && (r1.val ^ r2.val) == (0x1111ULL ^ 0x2222ULL));
    slime_task_scope_destroy(sb);
    slime_task_scope_destroy(sa);

    /* Rendezvous: pool_B recv/send paired with pool_A send/recv. */
    sa = slime_task_scope_create(pa);
    sb = slime_task_scope_create(pb);
    xpool_chan_ctx_t rr = { rdv, 0, 0 }, rs = { rdv, 0x3333ULL, 0 };
    assert(slime_task_scope_spawn_fiber(sb, 0, "xb_rdv_r", xpool_recv_fiber, &rr));
    while (slime_chan_waiter_count(rdv) == 0) nanosleep(&pause, NULL);
    assert(slime_task_scope_spawn_fiber(sa, 0, "xa_rdv_s", xpool_send_fiber, &rs));
    assert(slime_task_scope_join_all(sb, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(slime_task_scope_join_all(sa, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(rr.rc == 1 && rr.val == 0x3333ULL && rs.rc == 1);
    slime_task_scope_destroy(sb);
    slime_task_scope_destroy(sa);

    sa = slime_task_scope_create(pa);
    sb = slime_task_scope_create(pb);
    xpool_chan_ctx_t ss = { rdv, 0x4444ULL, 0 }, sr = { rdv, 0, 0 };
    assert(slime_task_scope_spawn_fiber(sb, 0, "xb_rdv_s", xpool_send_fiber, &ss));
    while (slime_chan_waiter_count(rdv) == 0) nanosleep(&pause, NULL);
    assert(slime_task_scope_spawn_fiber(sa, 0, "xa_rdv_r", xpool_recv_fiber, &sr));
    assert(slime_task_scope_join_all(sb, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(slime_task_scope_join_all(sa, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(ss.rc == 1 && sr.rc == 1 && sr.val == 0x4444ULL);
    slime_task_scope_destroy(sb);
    slime_task_scope_destroy(sa);

    slime_chan_destroy(rdv);
    slime_chan_destroy(buf);
    slime_task_pool_destroy(pb);
    slime_task_pool_destroy(pa);
    printf("[c11] cross-pool blocking channel recv/send: PASS\n");
}

static void sum_u64_leaf(size_t lo, size_t hi, void *out, void *ctx) {
    (void)ctx;
    uint64_t acc = 0;
    for (size_t i = lo; i < hi; i++) acc += (uint64_t)i;
    *(uint64_t *)out = acc;
}

static void sum_u64_merge(const void *l, const void *r, void *out, void *ctx) {
    (void)ctx;
    *(uint64_t *)out = *(const uint64_t *)l + *(const uint64_t *)r;
}

static void pf_nested_leaf(size_t lo, size_t hi, void *out, void *ctx) {
    (void)ctx;
    uint64_t id = 0, sub = 0;
    size_t n = hi - lo;
    assert(slime_par_for_reduce(2, n, 4, sizeof(uint64_t), &sub, &id, sum_u64_leaf, sum_u64_merge, NULL));
    /* Shift sum(0..n) by n * lo to equal sum(lo..hi). */
    *(uint64_t *)out = sub + (uint64_t)n * (uint64_t)lo;
}

typedef struct {
    size_t threads;
    uint64_t expected;
    int iters;
} pf_conc_arg_t;

static void *pf_conc_thread(void *arg) {
    pf_conc_arg_t *a = (pf_conc_arg_t *)arg;
    uint64_t id = 0;
    for (int i = 0; i < a->iters; i++) {
        uint64_t out = 0;
        assert(slime_par_for_reduce(a->threads, 1024, 32, sizeof(uint64_t), &out, &id, sum_u64_leaf, sum_u64_merge, NULL));
        assert(out == a->expected);
    }
    return NULL;
}

static void test_par_for_pool_reuse_nested_and_concurrent(void) {
    const uint64_t id = 0;
    const uint64_t exp_1024 = (1024ULL * 1023ULL) / 2ULL;
    /* Repeated calls resizing active pool down and back up. */
    const size_t seq[] = { 4, 2, 4, 8, 1, 3, 4 };
    for (int r = 0; r < 20; r++) {
        for (size_t i = 0; i < sizeof(seq) / sizeof(seq[0]); i++) {
            uint64_t out = 0;
            assert(slime_par_for_reduce(seq[i], 1024, 32, sizeof(uint64_t), &out, &id, sum_u64_leaf, sum_u64_merge, NULL));
            assert(out == exp_1024);
        }
    }
    /* Nested par_for inside map_leaf must fall back cleanly without deadlock. */
    uint64_t nested = 0;
    assert(slime_par_for_reduce(4, 256, 32, sizeof(uint64_t), &nested, &id, pf_nested_leaf, sum_u64_merge, NULL));
    assert(nested == (256ULL * 255ULL) / 2ULL);
    /* Concurrent callers share or fall back cleanly under TSan. */
    pthread_t th[4];
    pf_conc_arg_t args[4] = {
        { 4, exp_1024, 40 }, { 2, exp_1024, 40 }, { 4, exp_1024, 40 }, { 3, exp_1024, 40 }
    };
    for (int i = 0; i < 4; i++) assert(pthread_create(&th[i], NULL, pf_conc_thread, &args[i]) == 0);
    for (int i = 0; i < 4; i++) assert(pthread_join(th[i], NULL) == 0);
#ifndef _WIN32
    /* Child after fork() must bypass dead parent pool threads and exit cleanly. */
    fflush(stdout);
    pid_t pid = fork();
    assert(pid >= 0);
    if (pid == 0) {
        alarm(5);
        uint64_t child_out = 0;
        if (!slime_par_for_reduce(4, 1024, 32, sizeof(uint64_t), &child_out, &id, sum_u64_leaf, sum_u64_merge, NULL)
            || child_out != exp_1024) {
            _exit(2);
        }
        exit(0); /* intentionally exercises atexit(pf_pool_shutdown) in child */
    }
    int st = 0;
    assert(waitpid(pid, &st, 0) == pid && WIFEXITED(st) && WEXITSTATUS(st) == 0);
#endif
    printf("[c11] par_for_reduce persistent pool reuse/nested/concurrent: PASS\n");
}

int main(void) {
    test_worker_cannot_destroy_borrowed_pool();
    test_cross_pool_channel_blocking();
    test_par_for_pool_reuse_nested_and_concurrent();
    test_cancel_with_borrow();
    test_step_on_cancel();
    test_100k_parked();
    test_par_for_bit_exact();
    test_par_for_auto_threads_and_leaf();
    test_cancel_unwind();
    test_deterministic_trap_selection();
    run_deadlock_case(2);
    run_deadlock_case(4);
    printf("[c11] 2-task & 4-task deadlock cycle detection: PASS\n");
    test_mpmc_and_lock_stress();
    test_cancelled_lock_waiter();
    return 0;
}
