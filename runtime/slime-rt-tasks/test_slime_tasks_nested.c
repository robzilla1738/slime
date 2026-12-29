/* A single worker makes starvation deterministic. Each parent needs its own
 * children to run before either admitting the next child or returning. */
#include "slime_tasks.h"
#include <assert.h>
#include <stdio.h>

#if !defined(_WIN32) && (defined(__aarch64__) || defined(__x86_64__))
#include <time.h>
#include <unistd.h>

typedef struct {
    slime_task_pool_t *pool;
    slime_chan_t *gate;
    slime_lock_t *lock;
    int completed;
} group_t;

static slime_task_poll_t child(slime_task_frame_t *frame, void *ctx) {
    group_t *g = ctx;
    slime_task_id_t owner = slime_lock_acquire_blocking(g->lock);
    assert(owner == frame->id);
    assert(!slime_lock_acquire_blocking(g->lock));
    g->completed++;
    assert(slime_lock_release(g->lock, owner));
    return SLIME_POLL_COMPLETED;
}

static slime_task_poll_t parent(slime_task_frame_t *frame, void *ctx) {
    group_t *g = ctx;
    slime_task_scope_t *scope = slime_task_scope_create(g->pool);
    assert(scope);
    slime_task_scope_set_limit(scope, 1);
    for (int i = 0; i < 8; i++) {
        assert(slime_task_scope_spawn_fiber(scope, 0, "child", child, g));
    }
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    slime_task_scope_destroy(scope);
    assert(!frame->cancelled);
    return SLIME_POLL_COMPLETED;
}

static slime_task_poll_t hold_until_signalled(slime_task_frame_t *frame, void *ctx) {
    group_t *g = ctx;
    slime_task_id_t owner = slime_lock_acquire_blocking(g->lock);
    assert(owner == frame->id);
    uint64_t value;
    int rc = slime_chan_recv_wait_blocking(g->gate, UINT64_MAX, &value);
    assert(slime_lock_release(g->lock, owner));
    if (frame->cancelled) {
        assert(rc == -3);
        return SLIME_POLL_CANCELLED;
    }
    assert(rc == 1 && value == 42);
    return SLIME_POLL_COMPLETED;
}

static slime_task_poll_t signal_holder(slime_task_frame_t *frame, void *ctx) {
    (void)frame;
    group_t *g = ctx;
    uint64_t message = 42;
    assert(slime_chan_try_send(g->gate, &message) == 1);
    return SLIME_POLL_COMPLETED;
}

static slime_task_poll_t join_parked_child(slime_task_frame_t *frame, void *ctx) {
    group_t *g = ctx;
    slime_task_scope_t *scope = slime_task_scope_create(g->pool);
    assert(slime_task_scope_spawn_fiber(scope, 0, "wait", hold_until_signalled, g));
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    slime_task_scope_destroy(scope);
    assert(frame->cancelled);
    return SLIME_POLL_CANCELLED;
}

static slime_task_poll_t cancelled_waiter(slime_task_frame_t *frame, void *ctx) {
    assert(!slime_lock_acquire_blocking(ctx));
    assert(frame->cancelled);
    return SLIME_POLL_CANCELLED;
}

static void test_nested(void) {
    slime_task_pool_t *pool = slime_task_pool_create(1, NULL, NULL);
    assert(pool);
    group_t g = {pool, slime_chan_create_rendezvous(pool, sizeof(uint64_t), "gate"),
                 slime_lock_create(pool, "lock"), 0};
    assert(g.gate && g.lock);
    slime_task_scope_t *scope = slime_task_scope_create(pool);
    assert(slime_task_scope_spawn_fiber(scope, 0, "holder", hold_until_signalled, &g));
    assert(slime_task_scope_spawn_fiber(scope, 0, "waiter", child, &g));
    assert(slime_task_scope_spawn_fiber(scope, 0, "signal", signal_holder, &g));
    for (int i = 0; i < 32; i++) {
        assert(slime_task_scope_spawn_fiber(scope, 0, "parent", parent, &g));
    }
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(g.completed == 1 + 32 * 8);
    slime_task_scope_destroy(scope);

    scope = slime_task_scope_create(pool);
    assert(slime_task_scope_spawn_fiber(scope, 0, "join", join_parked_child, &g));
    const struct timespec pause = {0, 100000};
    while (slime_task_pool_parked_count(pool) != 2) nanosleep(&pause, NULL);
    slime_task_scope_cancel_all(scope);
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(slime_task_pool_parked_count(pool) == 0 && slime_chan_waiter_count(g.gate) == 0);
    slime_task_scope_destroy(scope);
    slime_task_id_t external = slime_lock_acquire_blocking(g.lock);
    assert(external);
    assert(!slime_lock_acquire_blocking(g.lock));
    scope = slime_task_scope_create(pool);
    assert(slime_task_scope_spawn_fiber(scope, 0, "lock", cancelled_waiter, g.lock));
    while (slime_task_pool_parked_count(pool) != 1) nanosleep(&pause, NULL);
    slime_task_scope_cancel_all(scope);
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    slime_task_scope_destroy(scope);
    /* Joining the cancelled contender must never depend on this release. */
    assert(slime_lock_release(g.lock, external));
    external = slime_lock_acquire_blocking(g.lock);
    assert(external && slime_lock_release(g.lock, external));
    assert(!slime_lock_release(g.lock, 0));
    slime_lock_destroy(g.lock);
    slime_chan_destroy(g.gate);
    slime_task_pool_destroy(pool);
}
#endif

int main(void) {
#if !defined(_WIN32) && (defined(__aarch64__) || defined(__x86_64__))
    alarm(15);
    test_nested();
    puts("PASS one worker: bounded admission, nested joins, lock handoff, cancellation");
#endif
    return 0;
}
