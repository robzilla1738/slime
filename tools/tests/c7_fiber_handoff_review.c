/* Independently stress cache ownership with all borrowers starting on queue two. */
#include "../../runtime/slime-rt-tasks/slime_tasks.c"
#include <assert.h>

enum { WORKERS = 3, LIMIT = 3, TOTAL = WORKERS * LIMIT };
typedef struct {
    slime_task_pool_t *pool;
    st_fiber_t *held[LIMIT];
} borrower_t;

static void *borrow(void *arg) {
    borrower_t *b = arg;
    for (size_t i = 0; i < LIMIT; ++i) {
        b->held[i] = st_fiber_acquire(b->pool, WORKERS - 1);
        assert(b->held[i]);
    }
    return NULL;
}

static void *give_back(void *arg) {
    borrower_t *b = arg;
    for (size_t i = 0; i < LIMIT; ++i) st_fiber_release(b->pool, 0, b->held[i]);
    return NULL;
}

static void concurrently(borrower_t *borrowers, void *(*work)(void *)) {
    pthread_t threads[WORKERS];
    for (size_t i = 0; i < WORKERS; ++i)
        assert(pthread_create(&threads[i], NULL, work, &borrowers[i]) == 0);
    for (size_t i = 0; i < WORKERS; ++i) assert(pthread_join(threads[i], NULL) == 0);
}

int main(void) {
    slime_task_pool_t *pool = slime_task_pool_create(WORKERS, NULL, NULL);
    assert(pool && slime_task_pool_set_stack_size(pool, 131072));
    assert(slime_task_pool_configure_fiber_cache(pool, LIMIT));
    st_fiber_t *original[TOTAL + 1];
    for (size_t i = 0; i <= TOTAL; ++i) {
        original[i] = st_fiber_acquire(pool, 1);
        assert(original[i] && original[i]->pool == pool);
        assert(original[i]->guard_bytes == (size_t)sysconf(_SC_PAGESIZE));
        assert(original[i]->map_size == 131072 + original[i]->guard_bytes);
    }
    size_t bytes = original[0]->map_size;
    for (size_t i = 0; i <= TOTAL; ++i) st_fiber_release(pool, 1, original[i]);
    assert(pool->fiber_cache_count == TOTAL && pool->reserved_stack_bytes == TOTAL * bytes);

    borrower_t borrowers[WORKERS] = {0};
    for (size_t i = 0; i < WORKERS; ++i) borrowers[i].pool = pool;
    for (size_t round = 0; round < 8; ++round) {
        concurrently(borrowers, borrow);
        assert(pool->fiber_cache_count == 0 && pool->reserved_stack_bytes == TOTAL * bytes);
        for (size_t k = 0; k < TOTAL; ++k) {
            size_t owners = 0;
            for (size_t i = 0; i < WORKERS; ++i)
                for (size_t j = 0; j < LIMIT; ++j)
                    owners += borrowers[i].held[j] == original[k];
            assert(owners == 1);
        }
        concurrently(borrowers, give_back);
        assert(pool->fiber_cache_count == TOTAL && pool->reserved_stack_bytes == TOTAL * bytes);
        for (size_t i = 0; i < WORKERS; ++i) {
            assert(pool->queues[i].spare_fiber);
            assert(pool->queues[i].extra_fibers_len == LIMIT - 1);
        }
    }
    assert(slime_task_pool_configure_fiber_cache(pool, 1));
    assert(pool->fiber_cache_count == WORKERS && pool->reserved_stack_bytes == WORKERS * bytes);
    assert(slime_task_pool_configure_fiber_cache(pool, 0));
    assert(pool->fiber_cache_count == 0 && pool->reserved_stack_bytes == 0);
    slime_task_pool_destroy(pool);
    return 0;
}
