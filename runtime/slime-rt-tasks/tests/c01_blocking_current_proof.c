/* C01 PR-4 proof test covering slime_task_run_blocking_current. */
#include "../slime_tasks.h"

#include <assert.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

typedef struct {
    atomic_int *ran;
    atomic_int *destroyed;
    int value;
} work_ctx_t;

static int do_work(void *raw) {
    work_ctx_t *w = (work_ctx_t *)raw;
    atomic_store(w->ran, 1);
    return w->value;
}

static void drop_work(void *raw) {
    work_ctx_t *w = (work_ctx_t *)raw;
    atomic_store(w->destroyed, 1);
    free(w);
}

int main(void) {
    atomic_int ran = 0;
    atomic_int destroyed = 0;
    work_ctx_t *ctx = (work_ctx_t *)malloc(sizeof(*ctx));
    assert(ctx != NULL);
    ctx->ran = &ran;
    ctx->destroyed = &destroyed;
    ctx->value = 42;

    int out_rc = -1;
    assert(slime_task_run_blocking_current(do_work, ctx, drop_work, UINT64_MAX, &out_rc) == 0);
    assert(out_rc == 42);
    assert(atomic_load(&ran) == 1);
    assert(atomic_load(&destroyed) == 1);

    /* NULL callback must fail cleanly without crashing. */
    assert(slime_task_run_blocking_current(NULL, NULL, NULL, UINT64_MAX, &out_rc) != 0);
    printf("ALL c01_blocking_current_proof checks passed.\n");
    return 0;
}
