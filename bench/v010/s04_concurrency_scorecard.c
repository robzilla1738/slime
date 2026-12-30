/* S04 concurrency scorecard benchmark.
 * Build:
 *   clang -std=c11 -O2 -pthread -Iruntime/slime-rt-tasks \
 *     bench/v010/s04_concurrency_scorecard.c -lm -o /tmp/s04_scorecard
 * Usage:
 *   /tmp/s04_scorecard [--max-tasks N] [--fibers N] [--json]
 */
#if !defined(_WIN32)
#if defined(__linux__) && !defined(_GNU_SOURCE)
#define _GNU_SOURCE
#endif
#if defined(__APPLE__) && !defined(_DARWIN_C_SOURCE)
#define _DARWIN_C_SOURCE
#endif
#include "../../runtime/slime-rt-tasks/slime_tasks.c"
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>

static double rss_mib(void) {
    struct rusage ru;
    if (getrusage(RUSAGE_SELF, &ru) != 0) return 0.0;
#ifdef __APPLE__
    return (double)ru.ru_maxrss / (1024.0 * 1024.0);
#else
    return (double)ru.ru_maxrss / 1024.0;
#endif
}

static slime_task_poll_t park_recv(slime_task_frame_t *f, void *ctx) {
    slime_chan_t *ch = (slime_chan_t *)ctx;
    uint64_t v = 0;
    return slime_chan_poll_recv(ch, f->id, &v) == 0 ? SLIME_POLL_PENDING : SLIME_POLL_COMPLETED;
}

static slime_task_poll_t park_timer(slime_task_frame_t *f, void *ctx) {
    slime_chan_t *ch = (slime_chan_t *)ctx;
    uint64_t v = 0;
    if (f->state_tag == 0) {
        f->state_tag = 1;
        uint64_t dl = 100000000000ULL + f->id;
        return slime_chan_poll_recv_wait(ch, f->id, true, dl, 0, false, &v) == 0
            ? SLIME_POLL_PENDING : SLIME_POLL_COMPLETED;
    }
    return SLIME_POLL_COMPLETED;
}

static slime_task_poll_t yield_loop(slime_task_frame_t *f, void *ctx) {
    uint32_t limit = *(const uint32_t *)ctx;
    if (++f->state_tag < limit) return SLIME_POLL_YIELDED;
    return SLIME_POLL_COMPLETED;
}

typedef struct {
    slime_task_scope_t *scope;
    size_t remaining;
    size_t completed;
} chain_ctx_t;

static slime_task_poll_t chain_step(slime_task_frame_t *f, void *ctx) {
    (void)f;
    chain_ctx_t *c = (chain_ctx_t *)ctx;
    c->completed++;
    if (c->remaining > 0) {
        c->remaining--;
        assert(slime_task_scope_spawn(c->scope, 0, "chain", chain_step, c) != 0);
    }
    return SLIME_POLL_COMPLETED;
}

static slime_task_poll_t fiber_ping(slime_task_frame_t *f, void *ctx) {
    (void)ctx;
    st_fiber_t *fib = st_get_cur_fiber();
    while (!f->cancelled) {
        st_fiber_yield(fib);
    }
    return SLIME_POLL_COMPLETED;
}

static slime_task_poll_t fiber_park(slime_task_frame_t *f, void *ctx) {
    (void)f;
    slime_chan_t *ch = (slime_chan_t *)ctx;
    uint64_t v = 0;
    (void)slime_chan_recv_wait_blocking(ch, UINT64_MAX, &v);
    return SLIME_POLL_COMPLETED;
}

static void bench_switches(void) {
    /* Raw fiber switch (skip bypass under ASan; ASan tracks switches through st_fiber_enter). */
#if !defined(ST_SANITIZER_ASAN)
    slime_task_pool_t *p = slime_task_pool_create(0, NULL, NULL);
    slime_task_scope_t *s = slime_task_scope_create(p);
    slime_task_id_t tid = slime_task_scope_spawn_fiber(s, 0, "ping", fiber_ping, NULL);
    assert(slime_task_pool_step_specific(p, tid));
    st_task_entry_t *e = slot_get_locked(p, tid);
    st_fiber_t *f = e->fiber;
    uint64_t t0 = slime_monotonic_now_ns();
    for (int i = 0; i < 1000000; i++) {
        st_cur_fiber = f;
        st_fiber_swap(&f->worker_ctx, &f->ctx);
        st_cur_fiber = NULL;
    }
    uint64_t t1 = slime_monotonic_now_ns();
    printf("[switch] fiber_raw_per_switch_ns=%.2f roundtrip_ns=%.2f\n",
           (double)(t1 - t0) / 2e6, (double)(t1 - t0) / 1e6);
    slime_task_scope_cancel_all(s);
    assert(slime_task_scope_join_all(s, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    slime_task_scope_destroy(s);
    slime_task_pool_destroy(p);
#else
    slime_task_pool_t *p = NULL;
    slime_task_scope_t *s = NULL;
    uint64_t t0 = 0, t1 = 0;
#endif

    /* Stackless yield deterministic + 1 worker */
    uint32_t lim = 200000u;
    for (size_t thr = 0; thr <= 1; thr++) {
        p = slime_task_pool_create(thr, NULL, NULL);
        s = slime_task_scope_create(p);
        slime_task_scope_spawn(s, 0, "y", yield_loop, &lim);
        t0 = slime_monotonic_now_ns();
        assert(slime_task_scope_join_all(s, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        t1 = slime_monotonic_now_ns();
        printf("[switch] stackless_threads=%zu ns_per_yield=%.2f\n",
               thr, (double)(t1 - t0) / (double)lim);
        slime_task_scope_destroy(s);
        slime_task_pool_destroy(p);
    }

    /* Multi-worker burst (50k x 50 yields = 2.5M steps on 4 workers) */
    uint32_t mlim = 50u;
    p = slime_task_pool_create(4, NULL, NULL);
    s = slime_task_scope_create(p);
    t0 = slime_monotonic_now_ns();
    for (int i = 0; i < 50000; i++) {
        assert(slime_task_scope_spawn(s, 0, "mw", yield_loop, &mlim) != 0);
    }
    assert(slime_task_scope_join_all(s, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    t1 = slime_monotonic_now_ns();
    printf("[switch] mw_4w_2.5M_steps ms=%.2f ns_per_step=%.2f\n",
           (t1 - t0) / 1e6, (double)(t1 - t0) / 2.5e6);
    slime_task_scope_destroy(s);
    slime_task_pool_destroy(p);
}

static void bench_parked(size_t n, bool timed) {
    slime_task_pool_t *p = slime_task_pool_create(0, NULL, NULL);
    slime_task_scope_t *s = slime_task_scope_create(p);
    slime_chan_t *ch = slime_chan_create(p, 1, sizeof(uint64_t), "park");
    slime_task_step_fn fn = timed ? park_timer : park_recv;
    uint64_t t0 = slime_monotonic_now_ns();
    for (size_t i = 0; i < n; i++) {
        slime_task_id_t tid = slime_task_scope_spawn(s, 16, "p", fn, ch);
        assert(tid != 0 && slime_task_pool_step_specific(p, tid));
    }
    uint64_t t1 = slime_monotonic_now_ns();
    slime_task_pool_stats_t st;
    slime_task_pool_get_stats(p, &st);
    assert(st.parked_count == n && st.ready_count == 0 && st.live_tasks == n);
    double rss_parked = rss_mib();
    if (timed) {
        slime_task_pool_fire_expired_timers(p, 200000000000ULL);
    } else {
        slime_chan_close(ch, 0);
    }
    assert(slime_task_scope_join_all(s, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    uint64_t t2 = slime_monotonic_now_ns();
    slime_task_pool_stats_t after;
    slime_task_pool_get_stats(p, &after);
    assert(after.parked_count == 0 && after.live_tasks == 0);
    printf("[%s] n=%zu park_ms=%.2f drain_ms=%.2f approx_mib=%.2f committed_mib=%.2f b_per_task=%.1f idle_after_b=%zu max_rss_mib=%.2f\n",
           timed ? "timers" : "parked", n,
           (t1 - t0) / 1e6, (t2 - t1) / 1e6,
           st.approx_bytes / (1024.0 * 1024.0),
           st.committed_bytes / (1024.0 * 1024.0),
           (double)st.approx_bytes / (double)n,
           after.approx_bytes,
           rss_parked);
    slime_chan_destroy(ch);
    slime_task_scope_destroy(s);
    slime_task_pool_destroy(p);
}

static void bench_chain(size_t n) {
    slime_task_pool_t *p = slime_task_pool_create(0, NULL, NULL);
    slime_task_scope_t *s = slime_task_scope_create(p);
    chain_ctx_t ctx = { s, n - 1, 0 };
    uint64_t t0 = slime_monotonic_now_ns();
    assert(slime_task_scope_spawn(s, 0, "chain", chain_step, &ctx) != 0);
    assert(slime_task_scope_join_all(s, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    uint64_t t1 = slime_monotonic_now_ns();
    assert(ctx.completed == n);
    printf("[chain] n=%zu total_ms=%.2f ns_per_link=%.2f idle_b=%zu max_rss_mib=%.2f\n",
           n, (t1 - t0) / 1e6, (double)(t1 - t0) / (double)n,
           slime_task_pool_approx_bytes(p), rss_mib());
    slime_task_scope_destroy(s);
    slime_task_pool_destroy(p);
}

static void bench_wake_storm(size_t n, size_t workers) {
    slime_task_pool_t *p = slime_task_pool_create(workers, NULL, NULL);
    slime_task_scope_t *s = slime_task_scope_create(p);
    slime_chan_t *ch = slime_chan_create(p, 1, sizeof(uint64_t), "storm");
    for (size_t i = 0; i < n; i++) {
        assert(slime_task_scope_spawn(s, 0, "w", park_recv, ch) != 0);
    }
    while (slime_task_pool_parked_count(p) < n) {
        sched_yield();
    }
    uint64_t t0 = slime_monotonic_now_ns();
    slime_chan_close(ch, 0);
    assert(slime_task_scope_join_all(s, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    uint64_t t1 = slime_monotonic_now_ns();
    printf("[storm] workers=%zu n=%zu wake_join_ms=%.2f idle_b=%zu\n",
           workers, n, (t1 - t0) / 1e6, slime_task_pool_approx_bytes(p));
    slime_chan_destroy(ch);
    slime_task_scope_destroy(s);
    slime_task_pool_destroy(p);
}

static void bench_bursts(size_t n, int rounds) {
    slime_task_pool_t *p = slime_task_pool_create(0, NULL, NULL);
    size_t idle = slime_task_pool_approx_bytes(p);
    for (int r = 0; r < rounds; r++) {
        slime_task_scope_t *s = slime_task_scope_create(p);
        slime_chan_t *ch = slime_chan_create(p, 1, sizeof(uint64_t), "burst");
        for (size_t i = 0; i < n; i++) {
            slime_task_id_t tid = slime_task_scope_spawn(s, 16, "b", park_recv, ch);
            assert(tid != 0 && slime_task_pool_step_specific(p, tid));
        }
        slime_chan_close(ch, 0);
        assert(slime_task_scope_join_all(s, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        size_t after = slime_task_pool_approx_bytes(p);
        assert(after == idle);
        slime_chan_destroy(ch);
        slime_task_scope_destroy(s);
    }
    printf("[bursts] rounds=%d n=%zu plateau_bytes=%zu max_rss_mib=%.2f PASS\n",
           rounds, n, idle, rss_mib());
    slime_task_pool_destroy(p);
}

static void bench_fibers(size_t n) {
    slime_task_pool_t *p = slime_task_pool_create(0, NULL, NULL);
    slime_task_scope_t *s = slime_task_scope_create(p);
    slime_chan_t *ch = slime_chan_create(p, 1, sizeof(uint64_t), "fibers");
    double r0 = rss_mib();
    uint64_t t0 = slime_monotonic_now_ns();
    for (size_t i = 0; i < n; i++) {
        slime_task_id_t tid = slime_task_scope_spawn_fiber(s, 0, "fib", fiber_park, ch);
        assert(tid != 0 && slime_task_pool_step_specific(p, tid));
    }
    uint64_t t1 = slime_monotonic_now_ns();
    slime_task_pool_stats_t st;
    slime_task_pool_get_stats(p, &st);
    double r1 = rss_mib();
    slime_chan_close(ch, 0);
    assert(slime_task_scope_join_all(s, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    slime_task_pool_stats_t after;
    slime_task_pool_get_stats(p, &after);
    printf("[fibers] n=%zu page_sz=%ld stack_b=%zu park_ms=%.2f reserved_mib=%.2f committed_mib=%.2f rss_delta_mib=%.2f rss_b_per_fiber=%.1f idle_reserved_kib=%.1f\n",
           n, sysconf(_SC_PAGESIZE), st.stack_bytes, (t1 - t0) / 1e6,
           st.reserved_bytes / (1024.0 * 1024.0),
           st.committed_bytes / (1024.0 * 1024.0),
           r1 - r0,
           ((r1 - r0) * 1024.0 * 1024.0) / (double)n,
           after.reserved_bytes / 1024.0);
    slime_chan_destroy(ch);
    slime_task_scope_destroy(s);
    slime_task_pool_destroy(p);
}

int main(int argc, char **argv) {
    size_t max_tasks = 1000000u;
    size_t fiber_n = 0u;
    for (int i = 1; i < argc; i++) {
        if (strcmp(argv[i], "--max-tasks") == 0 && i + 1 < argc) {
            max_tasks = (size_t)strtoull(argv[++i], NULL, 10);
        } else if (strcmp(argv[i], "--fibers") == 0 && i + 1 < argc) {
            fiber_n = (size_t)strtoull(argv[++i], NULL, 10);
        }
    }
    bench_switches();
    if (max_tasks >= 100000u) bench_parked(100000u, false);
    if (max_tasks >= 500000u) bench_parked(500000u, false);
    if (max_tasks >= 1000000u) bench_parked(1000000u, false);
    if (max_tasks >= 100000u) bench_parked(100000u, true);
    if (max_tasks >= 500000u) bench_parked(500000u, true);
    if (max_tasks >= 1000000u) bench_parked(1000000u, true);
    bench_chain(max_tasks >= 1000000u ? 1000000u : max_tasks);
    bench_wake_storm(max_tasks >= 100000u ? 100000u : max_tasks, 1);
    bench_wake_storm(max_tasks >= 100000u ? 100000u : max_tasks, 4);
    bench_bursts(max_tasks >= 100000u ? 100000u : max_tasks, 5);
    if (fiber_n > 0u) bench_fibers(fiber_n);
    puts("PASS s04_concurrency_scorecard");
    return 0;
}
#else
int main(void) { return 0; }
#endif
