/* Standalone: clang -std=c11 -O2 -pthread test_slime_tasks_queue.c -lm -o queue-test
 * Interpose only this translation unit's allocations. Deterministic scheduling
 * puts the failure boundary exactly after the spawn event, before enqueue. */
#ifndef _WIN32
#ifdef __APPLE__
#define _DARWIN_C_SOURCE
#elif defined(__linux__) && !defined(_DEFAULT_SOURCE)
#define _DEFAULT_SOURCE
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

int main(void) {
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
