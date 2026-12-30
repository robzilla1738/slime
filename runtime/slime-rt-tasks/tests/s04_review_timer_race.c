/* Independent blind adversarial reproducer for S04 Defect 1:
 * chan_note_deadline_locked skips bumping pool->timer_epoch when
 * deadline_ns >= pool->earliest_timer_atomic, so a concurrent
 * slime_task_pool_fire_expired_timers scan that finishes with no earlier
 * deadline overwrites pool->earliest_timer_ns and earliest_timer_atomic
 * with UINT64_MAX (or a later deadline), stranding the new timed waiter.
 *
 * Build standalone:
 *   clang -std=c11 -O2 -pthread -Iruntime/slime-rt-tasks \
 *     runtime/slime-rt-tasks/tests/s04_review_timer_race.c -lm -o /tmp/s04_rev_timer
 */
#if defined(__linux__) && !defined(_GNU_SOURCE)
#define _GNU_SOURCE
#endif
#if defined(__APPLE__) && !defined(_DARWIN_C_SOURCE)
#define _DARWIN_C_SOURCE
#endif

#include <assert.h>
#include <pthread.h>
#include <sched.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

#include "slime_tasks.c"

typedef struct {
    slime_chan_t *ch;
    uint64_t dl_ns;
} w_t;

static slime_task_poll_t one_shot(slime_task_frame_t *frame, void *ctx) {
    w_t *w = (w_t *)ctx;
    uint64_t val = 0;
    int r = slime_chan_poll_recv_wait(w->ch, frame->id, true, w->dl_ns, 0, false, &val);
    return r == 0 ? SLIME_POLL_PENDING : SLIME_POLL_COMPLETED;
}

typedef struct {
    slime_task_pool_t *pool;
    uint64_t fire_now;
    _Atomic int done;
} fire_t;

static void *fire_fn(void *arg) {
    fire_t *f = (fire_t *)arg;
    slime_task_pool_fire_expired_timers(f->pool, f->fire_now);
    atomic_store_explicit(&f->done, 1, memory_order_release);
    return NULL;
}

int main(void) {
    slime_task_pool_t *pool = slime_task_pool_create(0, NULL, NULL);
    assert(pool);
    slime_task_scope_t *scope = slime_task_scope_create(pool);
    slime_chan_t *ch_a = slime_chan_create(pool, 1, sizeof(uint64_t), "a");
    assert(scope && ch_a);
    enum { NW = 32768 };
    w_t *ws = (w_t *)calloc(NW, sizeof(*ws));
    assert(ws);
    uint64_t a_dl = 1000000ULL;
    for (int i = 0; i < NW; i++) {
        ws[i].ch = ch_a;
        ws[i].dl_ns = a_dl;
        slime_task_id_t id = slime_task_scope_spawn(scope, 0, "a", one_shot, &ws[i]);
        assert(id && slime_task_pool_step_specific(pool, id));
    }
    slime_task_id_t bid = slime_task_scope_spawn(scope, 0, "b", one_shot, &ws[0]);
    assert(bid);
    /* Exercise the multi-threaded chan_note_deadline_locked path directly without worker noise. */
    pool->deterministic = false;
    pool->earliest_timer_ns = a_dl;
    atomic_store_explicit(&pool->earliest_timer_atomic, a_dl, memory_order_release);

    fire_t f = { pool, a_dl + 1000ULL, 0 };
    pthread_t th;
    assert(pthread_create(&th, NULL, fire_fn, &f) == 0);
    while (slime_task_pool_parked_count(pool) == NW) sched_yield();
    assert(!atomic_load_explicit(&f.done, memory_order_acquire));

    slime_chan_t *ch_c = slime_chan_create(pool, 1, sizeof(uint64_t), "c");
    uint64_t late_dl = a_dl + 5000ULL;
    uint64_t dummy = 0;
    assert(slime_chan_poll_recv_wait(ch_c, bid, true, late_dl, 0, false, &dummy) == 0);
    pthread_join(th, NULL);

    uint64_t ch_c_dl = atomic_load(&ch_c->earliest_deadline_atomic);
    bool clobbered = (ch_c_dl == late_dl && pool->earliest_timer_ns > late_dl);
    pool->deterministic = true;
    slime_task_scope_cancel_all(scope);
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    slime_chan_destroy(ch_c);
    slime_chan_destroy(ch_a);
    free(ws);
    slime_task_scope_destroy(scope);
    slime_task_pool_destroy(pool);

    if (clobbered) {
        fprintf(stderr, "FAIL [lost_timer_wakeup]: ch_c.earliest_deadline=%llu lost (pool->earliest_timer_ns=%llu)\n",
                (unsigned long long)ch_c_dl, (unsigned long long)UINT64_MAX);
        return 1;
    }
    puts("PASS [lost_timer_wakeup]");
    return 0;
}
