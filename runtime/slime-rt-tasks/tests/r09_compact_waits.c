/* Closed scopes can contain both pollable heap frames and stackful fibers. */
#include "../slime_tasks.h"
#include <assert.h>
#include <stdio.h>
#include <unistd.h>

static slime_task_poll_t timed_receive(slime_task_frame_t *frame, void *arg) {
    uint64_t *deadline = (uint64_t *)frame->bytes;
    uint64_t now = slime_monotonic_now_ns();
    if (!*deadline) *deadline = now + 20000000;
    int value;
    int rc = slime_chan_poll_recv_wait(arg, frame->id, true, *deadline, now, false, &value);
    if (!rc) return SLIME_POLL_PENDING;
    assert(rc == -2);
    return SLIME_POLL_COMPLETED;
}

static slime_task_poll_t receive(slime_task_frame_t *frame, void *arg) {
    int value;
    assert(slime_chan_poll_recv(arg, frame->id, &value) == 0);
    return SLIME_POLL_PENDING;
}

static slime_task_poll_t send_value(slime_task_frame_t *frame, void *arg) {
    int value = 41;
    assert(slime_chan_poll_send(arg, frame->id, &value) == 0);
    return SLIME_POLL_PENDING;
}

static slime_task_poll_t receive_fiber(slime_task_frame_t *frame, void *arg) {
    int value;
    assert(slime_chan_recv_wait_blocking(arg, UINT64_MAX, &value) == -3);
    assert(frame->cancelled);
    return SLIME_POLL_CANCELLED;
}

int main(void) {
    alarm(5);
    slime_task_pool_t *pool = slime_task_pool_create(2, NULL, NULL);
    assert(pool);
    slime_chan_t *empty = slime_chan_create(pool, 1, sizeof(int), "empty");
    slime_chan_t *full = slime_chan_create(pool, 1, sizeof(int), "full");
    int first = 3;
    assert(empty && full && slime_chan_try_send_owned(full, &first, NULL) == 1);

    slime_task_scope_t *scope = slime_task_scope_create_closed(pool);
    assert(slime_task_scope_spawn(scope, sizeof(uint64_t), "timer", timed_receive, empty));
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(!slime_chan_waiter_count(empty));
    slime_task_scope_destroy(scope);
    puts("PASS compact timer allows progress");
    fflush(stdout);

    scope = slime_task_scope_create_closed(pool);
    slime_task_scope_set_limit(scope, 3);
    assert(slime_task_scope_spawn(scope, 0, "compact recv", receive, empty));
    assert(slime_task_scope_spawn_fiber(scope, 0, "fiber recv", receive_fiber, empty));
    slime_task_id_t sender = slime_task_scope_spawn(scope, 0, "compact send", send_value, full);
    assert(sender);
    assert(!slime_task_scope_spawn(scope, 0, "pending", send_value, empty));
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_DEADLOCK);
    assert(!slime_task_pool_parked_count(pool));
    /* The cancelled send owns a queued result until the caller reclaims it. */
    int rejected;
    assert(slime_chan_take_send_wait_result(full, sender, &rejected) == -3);
    assert(rejected == 41);
    assert(!slime_chan_waiter_count(empty) && !slime_chan_waiter_count(full));
    slime_task_scope_destroy(scope);
    slime_chan_destroy(empty);
    slime_chan_destroy(full);
    slime_task_pool_destroy(pool);
    puts("PASS mixed channel deadlock cancelled and drained");
}
