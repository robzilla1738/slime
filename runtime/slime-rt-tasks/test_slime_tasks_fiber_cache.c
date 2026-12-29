/* Standalone: clang -std=c11 -O2 -pthread test_slime_tasks_fiber_cache.c -lm -o fiber-cache */
#if !defined(_WIN32) && (defined(__aarch64__) || defined(__x86_64__))
#if defined(__linux__) && !defined(_GNU_SOURCE)
#define _GNU_SOURCE
#endif
#if defined(__APPLE__) && !defined(_DARWIN_C_SOURCE)
#define _DARWIN_C_SOURCE
#endif
#include <assert.h>
#include <sched.h>
#include <stdatomic.h>
#include <stdio.h>
#include <sys/mman.h>
#include <unistd.h>

/* Count actual stack reservations, independently of cache bookkeeping or RSS. */
static _Atomic size_t reserved, allocated;

static void *map_stack(void *addr, size_t size, int prot, int flags, int fd, off_t offset) {
    void *base = mmap(addr, size, prot, flags, fd, offset);
    assert(base != MAP_FAILED);
    reserved += size;
    allocated++;
    return base;
}

static int unmap_stack(void *addr, size_t size) {
    int rc = munmap(addr, size);
    assert(rc == 0);
    reserved -= size;
    return rc;
}

#define mmap map_stack
#define munmap unmap_stack
#include "slime_tasks.c"
#undef mmap
#undef munmap

static slime_task_poll_t park(slime_task_frame_t *frame, void *channel) {
    uint64_t value;
    int rc = slime_chan_recv_wait_blocking(channel, UINT64_MAX, &value);
    assert(rc == (frame->cancelled ? -3 : -1));
    return frame->cancelled ? SLIME_POLL_CANCELLED : SLIME_POLL_COMPLETED;
}

static void test_bursts(size_t threads) {
    enum { TASKS = 1024 };
    const size_t stack = 256u * 1024u + (size_t)sysconf(_SC_PAGESIZE);
    slime_task_pool_t *pool = slime_task_pool_create(threads, NULL, NULL);
    assert(pool);
    for (unsigned round = 0; round < 2; ++round) {
        slime_task_scope_t *scope = slime_task_scope_create(pool);
        slime_chan_t *gate = slime_chan_create_rendezvous(pool, sizeof(uint64_t), "gate");
        assert(scope && gate);
        size_t before = allocated, idle = reserved;
        for (unsigned i = 0; i < TASKS; ++i) {
            slime_task_id_t id = slime_task_scope_spawn_fiber(scope, 0, "park", park, gate);
            assert(id);
            if (!threads) assert(slime_task_pool_step_specific(pool, id));
        }
        uint64_t deadline = slime_monotonic_now_ns() + 10000000000ULL;
        while (slime_task_pool_parked_count(pool) < TASKS) {
            assert(slime_monotonic_now_ns() < deadline);
            sched_yield();
        }
        size_t peak = reserved;
        /* A worker may sit out the second burst and still own its spare. */
        assert(peak >= TASKS * stack && peak <= TASKS * stack + idle);
        if (round) slime_task_scope_cancel_all(scope);
        else slime_chan_close(gate, 0);
        assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(slime_chan_waiter_count(gate) == 0);
        printf("threads=%zu %s: %d stacks, %zu KiB parked, %zu KiB idle, %zu new mappings\n",
               threads, round ? "cancel" : "close", TASKS, peak / 1024, reserved / 1024, allocated - before);
        assert(reserved > 0 && reserved <= pool->num_workers * stack);
        if (!threads) assert(allocated - before == TASKS - round);
        slime_chan_destroy(gate);
        slime_task_scope_destroy(scope);
    }
    slime_task_pool_destroy(pool);
    assert(reserved == 0);
}

int main(void) {
    test_bursts(0);
    test_bursts(4);
}
#else
int main(void) { return 0; }
#endif
