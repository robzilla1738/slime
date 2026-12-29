/* Run a whole reactor on a single worker. A blocking fallback on any of
 * these waits would prevent the sibling that releases it from running. */
#include "slime_tasks.h"
#include <assert.h>
#include <stdio.h>

#if (defined(__APPLE__) || defined(__linux__)) && (defined(__aarch64__) || defined(__x86_64__))
#include <errno.h>
#include <poll.h>
#include <sys/socket.h>
#include <time.h>
#include <unistd.h>

typedef struct {
    int fd;
    short events;
    uint64_t deadline;
    int result;
    short ready;
} wait_t;

static slime_task_poll_t wait_step(slime_task_frame_t *frame, void *arg) {
    wait_t *w = arg;
    w->result = slime_task_wait_fd(w->fd, w->events, w->deadline, &w->ready);
    return frame->cancelled ? SLIME_POLL_CANCELLED : SLIME_POLL_COMPLETED;
}

static void join(slime_task_scope_t *scope) {
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    slime_task_scope_destroy(scope);
}

static void await_parked(slime_task_pool_t *pool, size_t count) {
    const struct timespec pause = {0, 100000};
    while (slime_task_pool_parked_count(pool) != count) nanosleep(&pause, NULL);
}

static void test_shared_fd(slime_task_pool_t *pool) {
    int fd[2];
    assert(socketpair(AF_UNIX, SOCK_STREAM, 0, fd) == 0);
    slime_task_scope_t *readers = slime_task_scope_create(pool);
    slime_task_scope_t *cancelled = slime_task_scope_create(pool);
    enum { N = 257 };
    wait_t pending[N];
    for (int i = 0; i < N; i++) {
        uint64_t deadline = i % 3 ? slime_monotonic_now_ns() + 10000000000ULL : UINT64_MAX;
        pending[i] = (wait_t){fd[0], POLLIN, deadline, 1, 0};
        assert(slime_task_scope_spawn_fiber(i % 2 ? readers : cancelled, 0, "read", wait_step, &pending[i]));
    }
    await_parked(pool, N);

    /* The earlier timer must interrupt the existing long wait. A writable
     * event on the same socket must leave the readers asleep. */
    slime_task_scope_t *probes = slime_task_scope_create(pool);
    wait_t writable = {fd[0], POLLOUT, UINT64_MAX, 1, 0};
    wait_t timer = {fd[0], POLLIN, slime_monotonic_now_ns() + 20000000, 1, 0};
    assert(slime_task_scope_spawn_fiber(probes, 0, "deadline", wait_step, &timer));
    assert(slime_task_scope_spawn_fiber(probes, 0, "write", wait_step, &writable));
    join(probes);
    assert(timer.result == -2 && slime_monotonic_now_ns() >= timer.deadline);
    assert(writable.result == 0 && writable.ready == POLLOUT);
    assert(slime_task_pool_parked_count(pool) == N);

    slime_task_scope_cancel_all(cancelled);
    join(cancelled);
    assert(slime_task_pool_parked_count(pool) == N / 2);
    assert(write(fd[1], "x", 1) == 1);
    join(readers);
    for (int i = 0; i < N; i++) {
        assert(pending[i].result == (i % 2 ? 0 : -2));
        assert(pending[i].ready == (i % 2 ? POLLIN : 0));
    }
    assert(!slime_task_pool_parked_count(pool));
    close(fd[0]);
    close(fd[1]);
}

static void test_reuse(slime_task_pool_t *pool) {
    int fd[2];
    for (int i = 0; i < 100; i++) {
        assert(socketpair(AF_UNIX, SOCK_STREAM, 0, fd) == 0);
        slime_task_scope_t *scope = slime_task_scope_create(pool);
        wait_t w = {fd[0], POLLIN, UINT64_MAX, 1, 0};
        assert(slime_task_scope_spawn_fiber(scope, 0, "reuse", wait_step, &w));
        await_parked(pool, 1);
        if (i % 2) {
            slime_task_scope_cancel_all(scope);
            assert(write(fd[1], "x", 1) == 1);
        } else {
            close(fd[1]);
        }
        join(scope);
        if (i % 2) {
            assert(w.result == -2 || (w.result == 0 && (w.ready & POLLIN)));
            close(fd[1]);
        } else {
            assert(w.result == 0 && (w.ready & (POLLIN | POLLHUP)));
        }
        close(fd[0]);
    }
}
#endif

int main(void) {
#if (defined(__APPLE__) || defined(__linux__)) && (defined(__aarch64__) || defined(__x86_64__))
    alarm(15);
    assert(slime_task_wait_fd(-1, POLLIN, UINT64_MAX, NULL) == 1);
    slime_task_pool_t *pool = slime_task_pool_create(1, NULL, NULL);
    assert(pool);
    test_shared_fd(pool);
    test_reuse(pool);
    slime_task_pool_destroy(pool);
    puts("PASS fiber I/O: shared fd, deadlines, cancellation, reuse, EOF");
#endif
    return 0;
}
