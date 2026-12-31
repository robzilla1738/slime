#include <assert.h>
#include <stdint.h>
#include "slime_tasks.h"

static slime_task_poll_t noop_step(slime_task_frame_t *frame, void *ctx) {
    (void)frame;
    (void)ctx;
    return SLIME_POLL_COMPLETED;
}

int main(void) {
    assert(slime_task_scope_stat(NULL, 0) == 0);
    slime_task_pool_t *pool = slime_task_pool_create(0, NULL, NULL);
    assert(pool != NULL);
    slime_task_scope_t *scope = slime_task_scope_create(pool);
    assert(scope != NULL);
    slime_task_scope_set_limit(scope, 4);
    slime_task_scope_set_dl(scope, 123456ULL, false);
    assert(slime_task_scope_stat(scope, 6) == 4);
    assert(slime_task_scope_stat(scope, 7) == 123456ULL);
    assert(slime_task_scope_stat(scope, 5) == 0);
    assert(slime_task_scope_spawn(scope, 0, "t", noop_step, NULL) != 0);
    assert(slime_task_scope_stat(scope, 0) == 1);
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(slime_task_scope_stat(scope, 0) == 0);
    assert(slime_task_scope_stat(scope, 2) == 1);
    slime_task_scope_set_dl(scope, 0, true);
    assert(slime_task_scope_stat(scope, 5) == 1);
    assert(slime_task_scope_stat(scope, 7) == 123456ULL);
    slime_task_scope_cancel_all(scope);
    assert(slime_task_scope_stat(scope, 4) == 1);
    slime_task_scope_destroy(scope);
    slime_task_pool_destroy(pool);
    return 0;
}
