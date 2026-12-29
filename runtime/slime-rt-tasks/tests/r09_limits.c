/* Test actual concurrent polls and a closed group that cannot admit its sender. */
#include "../slime_tasks.h"
#include <assert.h>
#include <stdatomic.h>
#include <stdio.h>
#include <time.h>
#include <unistd.h>

typedef struct {
    _Atomic unsigned active, finished;
    slime_chan_t *chan;
} probe_t;

static slime_task_poll_t work(slime_task_frame_t *frame, void *arg) {
    (void)frame;
    probe_t *p = arg;
    assert(atomic_fetch_add(&p->active, 1) < 2);
    const struct timespec pause = {0, 1000000};
    nanosleep(&pause, NULL);
    atomic_fetch_sub(&p->active, 1);
    atomic_fetch_add(&p->finished, 1);
    return SLIME_POLL_COMPLETED;
}

static slime_task_poll_t receive(slime_task_frame_t *frame, void *arg) {
    probe_t *p = arg;
    int value = 0;
    int rc = slime_chan_recv_wait_blocking(p->chan, UINT64_MAX, &value);
    if (frame->cancelled) {
        assert(rc == -3);
        return SLIME_POLL_CANCELLED;
    }
    assert(rc == 1 && value == 42);
    atomic_fetch_add(&p->finished, 1);
    return SLIME_POLL_COMPLETED;
}

static slime_task_poll_t send_value(slime_task_frame_t *frame, void *arg) {
    (void)frame;
    probe_t *p = arg;
    int value = 42;
    assert(slime_chan_send_wait_blocking(p->chan, &value, UINT64_MAX, NULL) == 1);
    atomic_fetch_add(&p->finished, 1);
    return SLIME_POLL_COMPLETED;
}

static void discard(void *arg) {
    probe_t *p = arg;
    atomic_fetch_add(&p->finished, 1);
}

static void check_discard(void) {
    slime_task_pool_t *pool = slime_task_pool_create(0, NULL, NULL);
    slime_task_scope_t *scope = slime_task_scope_create_closed(pool);
    probe_t probe = {0};
    assert(slime_task_scope_spawn_fiber_guarded(scope, 0, "start", work, &probe, discard));
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(probe.finished == 1);
    slime_task_scope_destroy(scope);
    scope = slime_task_scope_create_closed(pool);
    assert(slime_task_scope_spawn_fiber_guarded(scope, 0, "cancel", work, &probe, discard));
    slime_task_scope_cancel_all(scope);
    assert(!slime_task_scope_spawn_fiber_guarded(scope, 0, "reject", work, &probe, discard));
    (void)slime_task_scope_join_all(scope, NULL, NULL, NULL);
    assert(probe.finished == 2);
    slime_task_scope_destroy(scope);
    slime_task_pool_destroy(pool);
}

int main(void) {
    check_discard();
    alarm(10);
    slime_task_pool_t *pool = slime_task_pool_create(4, NULL, NULL);
    assert(pool);
    probe_t probe = {0};
    probe.chan = slime_chan_create(pool, 1, sizeof(int), "r09");
    assert(probe.chan);
    slime_task_scope_t *scope = slime_task_scope_create_closed(pool);
    assert(scope);
    slime_task_scope_set_running_limit(scope, 2);
    for (int i = 0; i < 128; i++)
        assert(slime_task_scope_spawn_fiber(scope, 0, "busy", work, &probe));
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(probe.finished == 128 && !probe.active);
    slime_task_scope_destroy(scope);

    scope = slime_task_scope_create_closed(pool);
    slime_task_scope_set_running_limit(scope, 1);
    slime_task_scope_set_limit(scope, 2);
    assert(slime_task_scope_spawn_fiber(scope, 0, "receiver", receive, &probe));
    assert(slime_task_scope_spawn_fiber(scope, 0, "sender", send_value, &probe));
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(probe.finished == 130);
    slime_task_scope_destroy(scope);

    scope = slime_task_scope_create_closed(pool);
    slime_task_scope_set_limit(scope, 1);
    assert(slime_task_scope_spawn_fiber(scope, 0, "blocked", receive, &probe));
    assert(!slime_task_scope_spawn_fiber(scope, 0, "cannot enter", send_value, &probe));
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_DEADLOCK);
    assert(!slime_task_pool_parked_count(pool));
    assert(probe.finished == 130);
    slime_task_scope_destroy(scope);
    slime_chan_destroy(probe.chan);
    slime_task_pool_destroy(pool);
    puts("PASS live and running limits, cancellation and retirement");
}
