/* Force the worst possible skew without relying on OS scheduling or timers. */
#include "../slime_tasks.c"
#include <assert.h>

int main(void) {
    enum { WORKERS = 4, CAP = 4, COUNT = WORKERS * CAP };
    slime_task_pool_t *pool = slime_task_pool_create(WORKERS, NULL, NULL);
    assert(pool);
    assert(slime_task_pool_set_stack_size(pool, 65536));
    assert(slime_task_pool_configure_fiber_cache(pool, CAP));
    st_fiber_t *live[COUNT];
    size_t plateau = 0;
    for (size_t round = 0; round < 6; round++) {
        /* One worker starts the entire wave, another completes it. */
        for (size_t i = 0; i < COUNT; i++) {
            live[i] = st_fiber_acquire(pool, round % WORKERS);
            assert(live[i]);
            for (size_t j = 0; j < i; j++) assert(live[i] != live[j]);
        }
        if (!round) plateau = atomic_load(&pool->reserved_stack_bytes);
        assert(atomic_load(&pool->reserved_stack_bytes) == plateau);
        assert(atomic_load(&pool->fiber_cache_count) == 0);
        for (size_t i = 0; i < COUNT; i++) {
            st_fiber_release(pool, (round + 1) % WORKERS, live[i]);
        }
        assert(atomic_load(&pool->fiber_cache_count) == COUNT);
        for (size_t i = 0; i < WORKERS; i++) {
            assert(pool->queues[i].extra_fibers_len < CAP);
        }
    }
    assert(slime_task_pool_configure_fiber_cache(pool, 1));
    assert(atomic_load(&pool->fiber_cache_count) == WORKERS);
    assert(slime_task_pool_configure_fiber_cache(pool, 0));
    assert(atomic_load(&pool->reserved_stack_bytes) == 0);
    slime_task_pool_destroy(pool);
    return 0;
}
