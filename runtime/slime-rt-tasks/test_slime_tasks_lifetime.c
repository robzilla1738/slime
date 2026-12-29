/* Standalone: clang -std=c11 -O2 -pthread test_slime_tasks_lifetime.c -lm -o lifetime */
#include "slime_tasks.c"
#include <assert.h>
#include <stdio.h>

static void count_cancel(slime_task_frame_t *frame, uint32_t slot, void *ctx) {
    assert(frame->cancelled && slot == 1 && ctx);
    ++*(unsigned *)ctx;
}

static slime_task_poll_t step(slime_task_frame_t *frame, void *ctx) {
    assert(slime_frame_register_on_cancel(frame, 1, "cleanup", count_cancel, ctx));
    return ctx ? SLIME_POLL_PENDING : SLIME_POLL_COMPLETED;
}

static void test_long_scope(size_t threads) {
    enum { TASKS = 100000, LIMIT = 64 };
    slime_task_pool_t *pool = slime_task_pool_create(threads, NULL, NULL);
    slime_task_scope_t *scope = slime_task_scope_create(pool);
    assert(pool && scope);
    size_t idle = slime_task_pool_approx_bytes(pool);
    slime_task_scope_set_limit(scope, LIMIT);
    for (slime_task_id_t id = 1; id <= TASKS; ++id) {
        assert(slime_task_scope_spawn(scope, 256, "request", step, NULL) == id);
    }
    size_t before = slime_task_pool_approx_bytes(pool);
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    size_t after = slime_task_pool_approx_bytes(pool);
    printf("threads=%zu %d tasks (limit %d): %zu bytes before join, %zu after\n",
           threads, TASKS, LIMIT, before, after);
    assert(before <= LIMIT * 1024 && after == idle);
    assert(!pool->slots_len && !scope->first_task && !scope->last_task);
    slime_task_scope_destroy(scope);
    slime_task_pool_destroy(pool);
}

static void test_sparse_ids(void) {
    slime_task_pool_t *pool = slime_task_pool_create(0, NULL, NULL);
    slime_task_scope_t *scope = slime_task_scope_create(pool);
    unsigned cancelled = 0;
    slime_task_id_t a = slime_task_scope_spawn(scope, 0, "first", step, &cancelled);
    assert(a && slime_task_pool_step_specific(pool, a));
    slime_task_scope_set_limit(scope, 1);
    assert(!slime_task_scope_spawn(scope, 0, "over limit", step, NULL));
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_ERR);
    slime_task_scope_set_limit(scope, 0);
    /* Keep the oldest task alive through growth and collapse of the table. */
    for (unsigned i = 0; i < 1024; ++i) {
        assert(slime_task_scope_spawn(scope, 0, "temporary", step, NULL) == a + i + 1);
    }
    for (unsigned i = 1; i <= 1024; ++i) assert(slime_task_pool_step_specific(pool, a + i));
    assert(pool->slots_len == 1 && pool->slots == pool->inline_slots);
    slime_task_id_t b = slime_task_scope_spawn(scope, 0, "second", step, &cancelled);
    assert(b == a + 1025 && slime_task_pool_step_specific(pool, b));
    for (slime_task_id_t retired = a + 1; retired < b; ++retired) wake_task(pool, retired);
    assert(slime_task_pool_parked_count(pool) == 2);

    slime_lock_t *left = slime_lock_create(pool, "left");
    slime_lock_t *right = slime_lock_create(pool, "right");
    assert(slime_lock_poll_acquire(left, a) && slime_lock_poll_acquire(right, b));
    assert(!slime_lock_poll_acquire(left, b) && !slime_lock_poll_acquire(right, a));
    slime_deadlock_report_t report;
    assert(slime_task_pool_detect_deadlock(pool, &report) && report.len == 2);
    assert(report.edges[0].task_id == b && report.edges[1].task_id == a);
    slime_deadlock_report_free(&report);
    slime_task_scope_cancel_all(scope);
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(cancelled == 2 && !pool->slots_len && !slime_task_pool_detect_deadlock(pool, &report));
    slime_lock_destroy(left);
    slime_lock_destroy(right);
    slime_task_scope_destroy(scope);
    slime_task_pool_destroy(pool);
}

static slime_task_poll_t trap(slime_task_frame_t *frame, void *ctx) {
    (void)ctx;
    strcpy((char *)frame->bytes, "trap in frame");
    frame->trap_msg = (char *)frame->bytes;
    return SLIME_POLL_TRAPPED;
}

static void test_last_id(void) {
    slime_task_pool_t *pool = slime_task_pool_create(0, NULL, NULL);
    slime_task_scope_t *scope = slime_task_scope_create(pool);
    pool->next_task_id = UINT64_MAX - 1;
    assert(slime_task_scope_spawn(scope, 32, "last", trap, NULL) == UINT64_MAX);
    assert(!slime_task_scope_spawn(scope, 0, "overflow", step, NULL));
    const char *message = NULL;
    slime_task_id_t id;
    assert(slime_task_scope_join_all(scope, &id, &message, NULL) == SLIME_SCOPE_TRAPPED);
    assert(id == UINT64_MAX && !strcmp(message, "trap in frame") && !pool->slots_len);
    slime_task_scope_destroy(scope);
    slime_task_pool_destroy(pool);
}

int main(void) {
    test_long_scope(0);
    test_long_scope(4);
    test_sparse_ids();
    test_last_id();
}
