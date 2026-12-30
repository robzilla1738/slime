/* S04 regression suite: counters, bounded fiber cache, stack size,
 * repeated bursts plateau, and bounded par_for_reduce workers. */
#include "../slime_tasks.h"
#include <assert.h>
#include <limits.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#if !defined(_WIN32)
#include <pthread.h>
#endif

static slime_task_poll_t park_step(slime_task_frame_t *f, void *ctx) {
    slime_chan_t *ch = (slime_chan_t *)ctx;
    uint64_t v = 0;
    return slime_chan_poll_recv(ch, f->id, &v) == 0 ? SLIME_POLL_PENDING : SLIME_POLL_COMPLETED;
}

static slime_task_poll_t fiber_park(slime_task_frame_t *f, void *ctx) {
    (void)f;
    slime_chan_t *ch = (slime_chan_t *)ctx;
    uint64_t v = 0;
    (void)slime_chan_recv_wait_blocking(ch, UINT64_MAX, &v);
    return SLIME_POLL_COMPLETED;
}

static slime_task_poll_t fiber_noop(slime_task_frame_t *f, void *ctx) {
    (void)f; (void)ctx;
    return SLIME_POLL_COMPLETED;
}

static void sum_leaf(size_t start, size_t end, void *out, void *ctx) {
    (void)ctx;
    uint64_t s = 0;
    for (size_t i = start; i < end; i++) s += (uint64_t)i;
    *(uint64_t *)out = s;
}

static void sum_merge(const void *l, const void *r, void *out, void *ctx) {
    (void)ctx;
    *(uint64_t *)out = *(const uint64_t *)l + *(const uint64_t *)r;
}

static void test_pool_stats_lifecycle(void) {
    slime_task_pool_t *pool = slime_task_pool_create(0, NULL, NULL);
    assert(pool);
    slime_task_pool_stats_t st;
    slime_task_pool_get_stats(pool, &st);
    assert(st.ready_count == 0 && st.parked_count == 0 && st.running_count == 0);
    assert(st.runnable_count == 0 && st.live_tasks == 0);
    assert(st.fiber_cache_cap == 1 && st.fiber_cache_count == 0);
    assert(st.stack_bytes == 256u * 1024u);

    slime_task_scope_t *scope = slime_task_scope_create(pool);
    slime_chan_t *ch = slime_chan_create(pool, 1, sizeof(uint64_t), "st");
    for (int i = 0; i < 16; i++) {
        assert(slime_task_scope_spawn(scope, 32, "s", park_step, ch) != 0);
    }
    slime_task_pool_get_stats(pool, &st);
    assert(st.ready_count == 16 && st.runnable_count == 16 && st.parked_count == 0 && st.live_tasks == 16);
    assert(st.committed_bytes > 0 && st.reserved_bytes >= st.committed_bytes);

    for (slime_task_id_t id = 1; id <= 16; id++) {
        assert(slime_task_pool_step_specific(pool, id));
    }
    slime_task_pool_get_stats(pool, &st);
    assert(st.ready_count == 0 && st.runnable_count == 0 && st.parked_count == 16 && st.live_tasks == 16);

    slime_chan_close(ch, 0);
    slime_task_pool_get_stats(pool, &st);
    assert(st.ready_count == 16 && st.parked_count == 0 && st.live_tasks == 16);
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    slime_task_pool_get_stats(pool, &st);
    assert(st.ready_count == 0 && st.running_count == 0 && st.runnable_count == 0);
    assert(st.parked_count == 0 && st.live_tasks == 0);
    slime_chan_destroy(ch);
    slime_task_scope_destroy(scope);
    slime_task_pool_destroy(pool);
    puts("PASS test_pool_stats_lifecycle");
}

static void test_fiber_cache_and_stack_size(void) {
    slime_task_pool_t *pool = slime_task_pool_create(0, NULL, NULL);
    assert(pool);
    assert(slime_task_pool_set_stack_size(pool, 65536u));
    assert(slime_task_pool_configure_fiber_cache(pool, 3u));
    slime_task_scope_t *scope = slime_task_scope_create(pool);
    slime_chan_t *ch = slime_chan_create(pool, 1, sizeof(uint64_t), "fc");
    for (int i = 0; i < 8; i++) {
        slime_task_id_t tid = slime_task_scope_spawn_fiber(scope, 0, "f", fiber_park, ch);
        assert(tid != 0 && slime_task_pool_step_specific(pool, tid));
    }
    /* Reject resizing stack while tasks are live. */
    assert(!slime_task_pool_set_stack_size(pool, 131072u));
    slime_task_pool_stats_t st;
    slime_task_pool_get_stats(pool, &st);
    assert(st.stack_bytes == 65536u);
    assert(st.reserved_bytes >= 8u * 65536u);
    assert(st.committed_bytes <= st.reserved_bytes);

    slime_chan_close(ch, 0);
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    slime_task_pool_get_stats(pool, &st);
    assert(st.fiber_cache_cap == 3u && st.fiber_cache_count == 3u);
    /* Shrinking cache to 0 frees all cached stacks immediately. */
    assert(slime_task_pool_configure_fiber_cache(pool, 0u));
    slime_task_pool_get_stats(pool, &st);
    assert(st.fiber_cache_count == 0u);
    assert(slime_task_scope_spawn_fiber(scope, 0, "noop", fiber_noop, NULL) != 0);
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    slime_task_pool_get_stats(pool, &st);
    assert(st.fiber_cache_count == 0u);
    slime_chan_destroy(ch);
    slime_task_scope_destroy(scope);
    slime_task_pool_destroy(pool);
    puts("PASS test_fiber_cache_and_stack_size");
}

static void test_repeated_bursts_plateau(void) {
    slime_task_pool_t *pool = slime_task_pool_create(0, NULL, NULL);
    slime_task_pool_stats_t idle;
    slime_task_pool_get_stats(pool, &idle);
    for (int r = 0; r < 5; r++) {
        slime_task_scope_t *scope = slime_task_scope_create(pool);
        slime_chan_t *ch = slime_chan_create(pool, 1, sizeof(uint64_t), "burst");
        for (int i = 0; i < 20000; i++) {
            slime_task_id_t tid = slime_task_scope_spawn(scope, 16, "b", park_step, ch);
            assert(tid != 0 && slime_task_pool_step_specific(pool, tid));
        }
        slime_chan_close(ch, 0);
        assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        slime_task_pool_stats_t after;
        slime_task_pool_get_stats(pool, &after);
        assert(after.approx_bytes == idle.approx_bytes && after.live_tasks == 0);
        slime_chan_destroy(ch);
        slime_task_scope_destroy(scope);
    }
    slime_task_pool_destroy(pool);
    puts("PASS test_repeated_bursts_plateau");
}

static void test_par_for_reduce_worker_cap(void) {
    uint64_t id = 0, out = 0;
    const size_t n = 10000;
    assert(slime_par_for_reduce(512, n, 64, sizeof(uint64_t), &out, &id, sum_leaf, sum_merge, NULL));
    assert(out == (uint64_t)n * (uint64_t)(n - 1) / 2u);
    puts("PASS test_par_for_reduce_worker_cap");
}

static void test_set_stack_size_rejects_zero_and_overflow(void) {
    slime_task_pool_t *pool = slime_task_pool_create(0, NULL, NULL);
    assert(pool);
    slime_task_pool_stats_t st;
    assert(!slime_task_pool_set_stack_size(NULL, 65536u));
    assert(!slime_task_pool_set_stack_size(pool, 0u));
    assert(!slime_task_pool_set_stack_size(pool, SIZE_MAX));
    assert(!slime_task_pool_set_stack_size(pool, SIZE_MAX - 1024u));
    assert(!slime_task_pool_set_stack_size(pool, SIZE_MAX - 4096u));
    slime_task_pool_get_stats(pool, &st);
    assert(st.stack_bytes == 256u * 1024u);
    slime_task_pool_destroy(pool);
    puts("PASS test_set_stack_size_rejects_zero_and_overflow");
}

#if !defined(_WIN32)
static slime_task_poll_t yield_step(slime_task_frame_t *f, void *ctx) {
    (void)ctx;
    int left = 0;
    memcpy(&left, f->bytes, sizeof(int));
    if (left == 0) left = 2000;
    left--;
    memcpy(f->bytes, &left, sizeof(int));
    return left > 0 ? SLIME_POLL_YIELDED : SLIME_POLL_COMPLETED;
}

typedef struct stats_poll_arg_t {
    slime_task_pool_t *pool;
    _Atomic int stop;
} stats_poll_arg_t;

static void *stats_poller(void *arg) {
    stats_poll_arg_t *a = (stats_poll_arg_t *)arg;
    slime_task_pool_stats_t st;
    while (!atomic_load_explicit(&a->stop, memory_order_relaxed)) {
        slime_task_pool_get_stats(a->pool, &st);
        (void)slime_task_pool_approx_bytes(a->pool);
    }
    return NULL;
}

static void test_concurrent_yield_status_and_stats(void) {
    slime_task_pool_t *pool = slime_task_pool_create(4, NULL, NULL);
    assert(pool);
    stats_poll_arg_t arg = { pool, ATOMIC_VAR_INIT(0) };
    pthread_t th;
    assert(pthread_create(&th, NULL, stats_poller, &arg) == 0);
    slime_task_scope_t *scope = slime_task_scope_create(pool);
    for (int i = 0; i < 8; i++) {
        slime_task_id_t tid = slime_task_scope_spawn(scope, sizeof(int), "y", yield_step, NULL);
        assert(tid != 0);
    }
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    atomic_store_explicit(&arg.stop, 1, memory_order_relaxed);
    pthread_join(th, NULL);
    slime_task_scope_destroy(scope);
    slime_task_pool_destroy(pool);
    puts("PASS test_concurrent_yield_status_and_stats");
}

typedef struct timer_task_ctx_t {
    slime_chan_t *ch;
    uint64_t deadline_ns;
    _Atomic int got_timeout;
} timer_task_ctx_t;

static slime_task_poll_t timed_wait_step(slime_task_frame_t *f, void *ctx) {
    timer_task_ctx_t *tc = (timer_task_ctx_t *)ctx;
    uint64_t v = 0;
    int rc = slime_chan_poll_recv_wait(
        tc->ch, f->id, true, tc->deadline_ns, slime_monotonic_now_ns(), f->cancelled != 0, &v);
    if (rc == 0) return SLIME_POLL_PENDING;
    if (rc == -2) atomic_store_explicit(&tc->got_timeout, 1, memory_order_relaxed);
    return SLIME_POLL_COMPLETED;
}

static void *timer_hammer(void *arg) {
    stats_poll_arg_t *a = (stats_poll_arg_t *)arg;
    while (!atomic_load_explicit(&a->stop, memory_order_relaxed)) {
        slime_task_pool_fire_expired_timers(a->pool, slime_monotonic_now_ns());
    }
    return NULL;
}

static void test_concurrent_timer_registration_no_lost_wakeup(void) {
    slime_task_pool_t *pool = slime_task_pool_create(2, NULL, NULL);
    assert(pool);
    stats_poll_arg_t arg = { pool, ATOMIC_VAR_INIT(0) };
    pthread_t th;
    assert(pthread_create(&th, NULL, timer_hammer, &arg) == 0);
    for (int iter = 0; iter < 100; iter++) {
        uint64_t now = slime_monotonic_now_ns();
        slime_task_scope_t *scope = slime_task_scope_create(pool);
        slime_chan_t *ch_a = slime_chan_create(pool, 1, sizeof(uint64_t), "ta");
        slime_chan_t *ch_c = slime_chan_create(pool, 1, sizeof(uint64_t), "tc");
        timer_task_ctx_t ctx_a = { ch_a, now + 500000ULL, ATOMIC_VAR_INIT(0) };
        timer_task_ctx_t ctx_c = { ch_c, now + 2000000ULL, ATOMIC_VAR_INIT(0) };
        assert(slime_task_scope_spawn(scope, 8, "a", timed_wait_step, &ctx_a) != 0);
        assert(slime_task_scope_spawn(scope, 8, "c", timed_wait_step, &ctx_c) != 0);
        assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(atomic_load(&ctx_a.got_timeout) == 1);
        assert(atomic_load(&ctx_c.got_timeout) == 1);
        slime_chan_destroy(ch_a);
        slime_chan_destroy(ch_c);
        slime_task_scope_destroy(scope);
    }
    atomic_store_explicit(&arg.stop, 1, memory_order_relaxed);
    pthread_join(th, NULL);
    slime_task_pool_destroy(pool);
    puts("PASS test_concurrent_timer_registration_no_lost_wakeup");
}
#endif

int main(void) {
    test_pool_stats_lifecycle();
    test_fiber_cache_and_stack_size();
    test_set_stack_size_rejects_zero_and_overflow();
    test_repeated_bursts_plateau();
    test_par_for_reduce_worker_cap();
#if !defined(_WIN32)
    test_concurrent_yield_status_and_stats();
    test_concurrent_timer_registration_no_lost_wakeup();
#endif
    puts("PASS s04_scale_suite");
    return 0;
}
