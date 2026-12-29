/* Standalone: clang -std=c11 -O2 -pthread test_slime_tasks_queue.c -lm -o queue-test
 * Interpose only this translation unit's allocations. Deterministic scheduling
 * puts the failure boundary exactly after the spawn event, before enqueue. */
#ifndef _WIN32
#ifdef __APPLE__
#define _DARWIN_C_SOURCE
#elif defined(__linux__) && !defined(_GNU_SOURCE)
#define _GNU_SOURCE
#endif
#define _POSIX_C_SOURCE 200809L
#endif
#include <assert.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>

static bool deny;
static size_t denied;
#define malloc(n) (deny ? (++denied, NULL) : malloc(n))
#define calloc(n, s) (deny ? (++denied, NULL) : calloc(n, s))
#define realloc(p, n) (deny ? (++denied, NULL) : realloc(p, n))
#include "slime_tasks.c"
#undef malloc
#undef calloc
#undef realloc

enum { TASKS = 131 };
static unsigned spawned;
static unsigned completed;
static unsigned calls[TASKS + 1];

static void deny_after_admission(const slime_runtime_event_t *ev, void *ctx) {
    (void)ctx;
    if (ev->kind == SLIME_EV_TASK_SPAWN) {
        spawned++;
        deny = true;
    }
}

static slime_task_poll_t step(slime_task_frame_t *frame, void *ctx) {
    unsigned turn = ++calls[frame->id];
    if (turn == 1) return SLIME_POLL_YIELDED;
    if (turn == 2) {
        /* An early wake must survive the subsequent pending transition. */
        wake_task(ctx, frame->id);
        return SLIME_POLL_PENDING;
    }
    if (turn == 3) return SLIME_POLL_PENDING;
    assert(turn == 4);
    completed++;
    return SLIME_POLL_COMPLETED;
}

static void test_ready_queue(void) {
    slime_task_pool_t *pool = slime_task_pool_create(0, deny_after_admission, NULL);
    assert(pool);
    slime_task_scope_t *scope = slime_task_scope_create(pool);
    assert(scope);

    /* A failure before admission may reject a task, never publish it. */
    deny = true;
    assert(!slime_task_scope_spawn(scope, 0, "rejected", step, pool));
    assert(denied == 1 && !spawned && !scope->remaining);
    denied = 0;
    for (unsigned i = 1; i <= TASKS; i++) {
        deny = false;
        assert(slime_task_scope_spawn(scope, 0, "queued", step, pool) == i);
        assert(deny && spawned == i && scope->remaining == i);
    }

    /* Remove a middle item, then exercise FIFO, tail stealing and requeue. */
    assert(slime_task_pool_step_specific(pool, 65));
    slime_task_id_t id;
    assert(queue_pop_front(&pool->queues[0], &id) && id == 1);
    assert(run_one_task(pool, id, 0));
    assert(queue_pop_back(&pool->queues[0], &id) && id == 1);
    assert(run_one_task(pool, id, 0));
    for (unsigned i = 1; i <= TASKS; i++) {
        while (calls[i] < 3) assert(slime_task_pool_step_specific(pool, i));
    }
    assert(slime_task_pool_parked_count(pool) == TASKS);
    for (unsigned i = 1; i <= TASKS; i += 2) wake_task(pool, i);
    for (unsigned i = 1; i <= TASKS; i += 2) assert(slime_task_pool_step_specific(pool, i));
    assert(completed == 66);
    slime_task_scope_cancel_all(scope);
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(!scope->remaining && !slime_task_pool_parked_count(pool));
    assert(completed == 66 && denied == 0);
    for (unsigned i = 1; i <= TASKS; i++) assert(calls[i] == 3 + i % 2);
    slime_task_scope_destroy(scope);
    slime_task_pool_destroy(pool);
    puts("PASS ready queue: no allocations after admission");
}

typedef struct {
    slime_chan_t *channel;
    bool send;
    int outcome;
    unsigned done;
} waiter_group_t;

static slime_task_poll_t poll_waiter(slime_task_frame_t *frame, void *ctx) {
    waiter_group_t *g = ctx;
    uint64_t item = frame->id, rejected = 0;
    if (!frame->state_tag++) {
        int rc = g->send
            ? slime_chan_poll_send_wait(g->channel, item, &item, true, 100, 0, false, NULL)
            : slime_chan_poll_recv_wait(g->channel, item, true, 100, 0, false, &item);
        assert(rc == 0);
        return SLIME_POLL_PENDING;
    }
    /* Do not pass the deadline again. Expiry must already be recorded. */
    if (g->send) {
        assert(slime_chan_take_send_wait_result(g->channel, item, &rejected) == g->outcome);
        assert(rejected == item);
    } else {
        assert(slime_chan_poll_recv(g->channel, frame->id, &item) == g->outcome);
        if (g->outcome == 1) assert(item == 42);
    }
    g->done++;
    return SLIME_POLL_COMPLETED;
}

#if ST_HAS_FIBERS
static slime_task_poll_t fiber_waiter(slime_task_frame_t *frame, void *ctx) {
    waiter_group_t *g = ctx;
    uint64_t item = frame->id, rejected = 0;
    if (g->send) {
        assert(slime_chan_send_wait_blocking(g->channel, &item, UINT64_MAX - 1, &rejected) == g->outcome);
        assert(rejected == frame->id);
    } else {
        assert(slime_chan_recv_wait_blocking(g->channel, UINT64_MAX - 1, &item) == g->outcome);
    }
    g->done++;
    return SLIME_POLL_COMPLETED;
}
#endif

static void test_waiters(bool send, bool fiber, bool close_channel) {
    deny = false;
    slime_task_pool_t *pool = slime_task_pool_create(0, NULL, NULL);
    slime_task_scope_t *scope = slime_task_scope_create(pool);
    waiter_group_t group = {slime_chan_create_rendezvous(pool, sizeof(uint64_t), "ready"),
                            send, close_channel ? -1 : -2, 0};
    assert(group.channel && scope);
    for (unsigned i = 1; i <= TASKS; i++) {
        slime_task_id_t id;
#if ST_HAS_FIBERS
        if (fiber) {
            id = slime_task_scope_spawn_fiber(scope, 0, "fiber", fiber_waiter, &group);
        } else
#endif
        {
            assert(!fiber);
            id = slime_task_scope_spawn(scope, 0, "poll", poll_waiter, &group);
        }
        assert(id && slime_task_pool_step_specific(pool, id));
    }
    assert(slime_task_pool_parked_count(pool) == TASKS);
    deny = true;
    if (close_channel) slime_chan_close(group.channel, 0);
    else assert(slime_chan_expire_waiters(group.channel, UINT64_MAX) == TASKS);
    assert(!slime_task_pool_parked_count(pool));
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(group.done == TASKS && !denied && !slime_chan_waiter_count(group.channel));
    slime_task_scope_destroy(scope);
    slime_chan_destroy(group.channel);
    slime_task_pool_destroy(pool);
}

static void test_expiry_precedence(void) {
    deny = false;
    slime_task_pool_t *pool = slime_task_pool_create(0, NULL, NULL);
    slime_task_scope_t *scope = slime_task_scope_create(pool);
    slime_chan_t *ch = slime_chan_create(pool, 1, sizeof(uint64_t), "expiry");
    waiter_group_t group = {ch, false, -2, 0};
    uint64_t value = 42, out = 0;
    /* Schedule each completion after the timer fires but before resumption. */
    for (int i = 0; i < 3; ++i) {
        group.send = i == 1;
        if (group.send) assert(slime_chan_try_send(ch, &value) == 1);
        slime_task_id_t id = slime_task_scope_spawn(scope, 0, "expiry", poll_waiter, &group);
        assert(id && slime_task_pool_step_specific(pool, id));
        assert(slime_chan_expire_waiters(ch, 100) == 1);
        if (i == 0) assert(slime_chan_try_send(ch, &value) == 1);
        if (i == 1) assert(slime_chan_try_recv(ch, &out) == 1 && out == value);
        if (i == 2) slime_chan_close(ch, 0);
        assert(slime_task_pool_step_specific(pool, id));
        /* A new poll at its deadline still checks data and closure first. */
        int rc = slime_chan_poll_recv_wait(ch, id, true, 100, 100, false, &out);
        if (i == 0) assert(rc == 1 && out == value);
        if (i == 1) assert(rc == -2 && slime_chan_take_send_result(ch, id) == 0);
        if (i == 2) assert(rc == -1);
    }
    assert(group.done == 3);
    slime_task_scope_destroy(scope);
    slime_chan_destroy(ch);
    slime_task_pool_destroy(pool);
}

static void test_admission(void) {
    deny = false;
    slime_task_pool_t *pool = slime_task_pool_create(0, NULL, NULL);
    slime_task_scope_t *scope = slime_task_scope_create(pool);
    slime_chan_t *ch = slime_chan_create(pool, 1, sizeof(uint64_t), "admission");
    uint64_t value = 42, out = 0;
    /* Fill the outcome table without occupying any receiver slots. */
    for (size_t i = 1; i <= 16; ++i) {
        assert(slime_chan_poll_recv_wait(ch, i, true, 100, 0, false, &out) == 0);
    }
    assert(slime_chan_expire_waiters(ch, 100) == 16);
    assert(ch->rto_len == ch->rto_cap && !ch->rw_len);
    deny = true;
    assert(slime_chan_poll_recv(ch, 17, &out) == 0 && !denied);
    assert(slime_chan_poll_recv_wait(ch, 17, true, 100, 0, false, &out) == SLIME_CHAN_NO_MEMORY);
    assert(denied == 1 && slime_chan_expire_waiters(ch, 100) == 0 && ch->rw_len == 1);
    denied = 0;
    assert(slime_chan_poll_recv(ch, 1, &out) == -2);
    assert(slime_chan_poll_recv_wait(ch, 17, true, 100, 0, false, &out) == 0);
    assert(slime_chan_expire_waiters(ch, 100) == 1);
    for (size_t i = 2; i <= 17; ++i) assert(slime_chan_poll_recv(ch, i, &out) == -2);
    assert(!denied && slime_chan_try_send(ch, &value) == 1);
    assert(slime_chan_poll_send_wait(ch, 1, &value, false, 0, 0, false, &out) == SLIME_CHAN_NO_MEMORY);
    assert(denied == 1 && out == value && !slime_chan_waiter_count(ch));
    assert(slime_chan_try_recv(ch, &out) == 1 && out == value);
    slime_chan_destroy(ch);

    deny = false;
    denied = 0;
    ch = slime_chan_create_rendezvous(pool, sizeof(value), "handoff");
    waiter_group_t group = {ch, false, 1, 0};
    for (int i = 0; i < 2; ++i) {
        slime_task_id_t id = slime_task_scope_spawn(scope, 0, "handoff", poll_waiter, &group);
        assert(id && slime_task_pool_step_specific(pool, id));
    }
    deny = true;
    assert(slime_chan_poll_recv(ch, 3, &out) == SLIME_CHAN_NO_MEMORY);
    assert(denied == 1 && slime_chan_waiter_count(ch) == 2);
    denied = 0;
    assert(slime_chan_try_send_owned(ch, &value, &out) == 1);
    assert(slime_chan_poll_send_wait(ch, 0, &value, false, 0, 0, false, &out) == 1);
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(!denied && group.done == 2);
    slime_task_scope_destroy(scope);
    slime_chan_destroy(ch);
    slime_task_pool_destroy(pool);
}

typedef struct {
    slime_chan_t *channel;
    uint64_t *recovered;
    unsigned cleanups;
} owned_recv_t;

static void cancel_owned_recv(slime_task_frame_t *frame, uint32_t slot, void *ctx) {
    owned_recv_t *recv = ctx;
    assert(slot == 1 && recv->cleanups == 0);
    recv->cleanups++;
    bool committed = slime_chan_cancel_recv_waiter(recv->channel, frame->id, &recv->recovered);
    assert(committed == (recv->recovered != NULL));
}

static slime_task_poll_t park_owned_recv(slime_task_frame_t *frame, void *ctx) {
    owned_recv_t *recv = ctx;
    uint64_t *item = NULL;
    assert(slime_frame_register_on_cancel(frame, 1, "owned", cancel_owned_recv, recv));
    assert(slime_chan_poll_recv(recv->channel, frame->id, &item) == 0);
    return SLIME_POLL_PENDING;
}

static void test_cancel_owned_recv(bool delivered) {
    deny = false;
    slime_task_pool_t *pool = slime_task_pool_create(0, NULL, NULL);
    slime_task_scope_t *scope = slime_task_scope_create(pool);
    uint64_t *payload = malloc(sizeof(*payload));
    assert(payload);
    *payload = 42;
    owned_recv_t recv = {slime_chan_create_rendezvous(pool, sizeof(payload), "owned"), NULL, 0};
    slime_task_id_t id = slime_task_scope_spawn(scope, 0, "receiver", park_owned_recv, &recv);
    assert(id && slime_task_pool_step_specific(pool, id));
    assert(slime_task_pool_parked_count(pool) == 1);

    /* No worker can resume the receiver between delivery and cancellation. */
    uint64_t *rejected = NULL, *duplicate = NULL;
    if (delivered) assert(slime_chan_try_send_owned(recv.channel, &payload, &rejected) == 1);
    slime_task_scope_cancel_all(scope);
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(recv.cleanups == 1 && !slime_chan_waiter_count(recv.channel));
    if (!delivered) assert(slime_chan_try_send_owned(recv.channel, &payload, &rejected) == 0);
    assert(recv.recovered == (delivered ? payload : NULL));
    assert(rejected == (delivered ? NULL : payload));
    assert(!slime_chan_cancel_recv_waiter(recv.channel, id, &duplicate));
    assert(slime_chan_try_recv(recv.channel, &duplicate) == 0 && !duplicate);
    uint64_t *owner = delivered ? recv.recovered : rejected;
    assert(*owner == 42);
    free(owner);
    slime_task_scope_destroy(scope);
    slime_chan_destroy(recv.channel);
    slime_task_pool_destroy(pool);
}

static void test_timer_batches(void) {
    deny = false;
    slime_task_pool_t *pool = slime_task_pool_create(0, NULL, NULL);
    slime_task_scope_t *scope = slime_task_scope_create(pool);
    waiter_group_t groups[TASKS] = {0};
    for (unsigned i = 0; i < TASKS; ++i) {
        groups[i].channel = slime_chan_create_rendezvous(pool, sizeof(uint64_t), "timer");
        groups[i].outcome = -2;
        assert(groups[i].channel);
    }

    /* Leave the first wave's results unclaimed as the next wave parks. */
    for (unsigned round = 0; round < 2; ++round) {
        deny = false;
        for (unsigned i = 0; i < TASKS; ++i) {
            slime_task_id_t id = slime_task_scope_spawn(scope, 0, "timer", poll_waiter, &groups[i]);
            assert(id && slime_task_pool_step_specific(pool, id));
        }
        deny = true;
        slime_task_pool_fire_expired_timers(pool, 99);
        assert(slime_task_pool_parked_count(pool) == TASKS);
        slime_task_pool_fire_expired_timers(pool, 100);
        assert(!denied && !slime_task_pool_parked_count(pool));
    }
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(!scope->remaining && !denied);
    for (unsigned i = 0; i < TASKS; ++i) {
        assert(groups[i].done == 2);
        slime_chan_destroy(groups[i].channel);
    }
    slime_task_scope_destroy(scope);
    slime_task_pool_destroy(pool);
}

static void test_lock_admission_failure(void) {
    slime_task_pool_t *pool = slime_task_pool_create(0, NULL, NULL);
    slime_lock_t *lock = slime_lock_create(pool, "full");
    /* A distinct logical owner forces waiter allocation, not re-entry. */
    const slime_task_id_t owner = 77;
    assert(slime_lock_poll_acquire(lock, owner));
    deny = true;
    assert(!slime_lock_acquire_blocking(lock));
    assert(!lock->wlen && denied == 1);
    deny = false;
    denied = 0;
    assert(slime_lock_release(lock, owner));
    slime_lock_destroy(lock);
    slime_task_pool_destroy(pool);
}

int main(void) {
    test_lock_admission_failure();
    test_ready_queue();
    test_expiry_precedence();
    test_admission();
    test_cancel_owned_recv(false);
    test_cancel_owned_recv(true);
    puts("PASS cancelled rendezvous returns an owned pointer exactly once");
    test_timer_batches();
    for (int fiber = ST_HAS_FIBERS; fiber >= 0; --fiber) {
        for (int send = 0; send <= 1; ++send) {
            test_waiters(send, fiber, true);
            test_waiters(send, fiber, false);
        }
    }
    puts("PASS close and expiry without allocations for all admitted waiters");
}
