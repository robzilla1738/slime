/* Exercise the reactor on a single worker and race nested joins on two. */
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

/* A timeout and cancellation must preserve a sibling's duplicate poll entries. */
typedef struct {
    int fds[3];
    short ready[3];
    uint64_t deadline;
    int result;
} group_t;

static slime_task_poll_t wait_group(slime_task_frame_t *frame, void *arg) {
    group_t *group = arg;
    const short events[] = {POLLIN, POLLIN, POLLIN};
    group->result = slime_task_wait_fds(group->fds, events, group->ready, 3, group->deadline);
    return frame->cancelled ? SLIME_POLL_CANCELLED : SLIME_POLL_COMPLETED;
}

static slime_task_scope_t *spawn_group(slime_task_pool_t *pool, group_t *group) {
    slime_task_scope_t *scope = slime_task_scope_create(pool);
    assert(scope);
    assert(slime_task_scope_spawn_fiber(scope, 0, "overlap", wait_group, group));
    return scope;
}

static void test_overlapping_groups(slime_task_pool_t *pool) {
    int shared[2], idle[2];
    assert(socketpair(AF_UNIX, SOCK_STREAM, 0, shared) == 0);
    assert(socketpair(AF_UNIX, SOCK_STREAM, 0, idle) == 0);
    group_t survivor = {.fds = {idle[0], shared[0], shared[0]}, .deadline = UINT64_MAX};
    group_t victim = {.fds = {shared[0], idle[0], idle[1]}, .deadline = UINT64_MAX};
    slime_task_scope_t *first = spawn_group(pool, &survivor);
    slime_task_scope_t *second = spawn_group(pool, &victim);
    await_parked(pool, 2);
    group_t timeout = {.fds = {idle[1], idle[0], shared[0]},
                       .deadline = slime_monotonic_now_ns() + 5000000};
    join(spawn_group(pool, &timeout));
    assert(timeout.result == -2 && slime_monotonic_now_ns() >= timeout.deadline);
    slime_task_scope_cancel_all(second);
    join(second);
    assert(victim.result == -2);
    assert(slime_task_pool_parked_count(pool) == 1);
    assert(write(shared[1], "s", 1) == 1);
    join(first);
    assert(survivor.result == 0);
    assert(survivor.ready[0] == 0);
    assert(survivor.ready[1] == POLLIN && survivor.ready[2] == POLLIN);
    assert(!slime_task_pool_parked_count(pool));
    for (int i = 0; i < 2; i++) {
        close(shared[i]);
        close(idle[i]);
    }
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

/* No parked-count barrier. The I/O thread may wake the reader before it
 * switches out, and the reader may finish as its parent enters join. */
static slime_task_poll_t rearm_and_join(slime_task_frame_t *frame, void *arg) {
    slime_task_pool_t *pool = arg;
    int fd[2];
    assert(socketpair(AF_UNIX, SOCK_STREAM, 0, fd) == 0);
    for (unsigned i = 0; i < 512; ++i) {
        bool idle = i % 8 == 0;
        bool preloaded = i % 2 != 0;
        uint8_t token = (uint8_t)i;
        wait_t w = {fd[0], POLLIN, UINT64_MAX, 1, 0};
        if (!preloaded) {
            w.deadline = slime_monotonic_now_ns() + (idle ? 500000ULL : 2000000000ULL);
        }
        slime_task_scope_t *child = slime_task_scope_create(pool);
        if (preloaded) assert(write(fd[1], &token, 1) == 1);
        assert(slime_task_scope_spawn_fiber(child, 0, "rearm", wait_step, &w));
        if (!idle && !preloaded) assert(write(fd[1], &token, 1) == 1);
        join(child);
        if (idle) {
            /* A queued event from the preceding write must not match this wait. */
            assert(w.result == -2 && !w.ready && slime_monotonic_now_ns() >= w.deadline);
        } else {
            uint8_t byte;
            assert(w.result == 0 && w.ready == POLLIN);
            assert(recv(fd[0], &byte, 1, MSG_DONTWAIT) == 1 && byte == token);
        }
    }
    close(fd[0]);
    close(fd[1]);
    assert(!frame->cancelled);
    return SLIME_POLL_COMPLETED;
}

/* A timeout on a shared read interest must leave the other group live.
 * The only writer also runs on the single worker. Repeat with the same
 * descriptors so registration leaks affect the following round. */
typedef struct {
    int shared[2], quiet[2];
    unsigned delivered, expired;
} test_pair;

static slime_task_poll_t receiver(slime_task_frame_t *frame, void *ctx) {
    (void)frame;
    test_pair *p = ctx;
    const int fds[] = { p->quiet[0], p->shared[0] };
    const short events[] = { POLLIN, POLLIN };
    short ready[] = { -1, -1 };
    uint64_t limit = slime_monotonic_now_ns() + 3000000000ULL;
    assert(slime_task_wait_fds(fds, events, ready, 2, limit) == 0);
    assert(ready[0] == 0 && (ready[1] & POLLIN));
    char byte;
    assert(read(p->shared[0], &byte, 1) == 1 && byte == 'x');
    ++p->delivered;
    return SLIME_POLL_COMPLETED;
}

static slime_task_poll_t timer_writer(slime_task_frame_t *frame, void *ctx) {
    (void)frame;
    test_pair *p = ctx;
    const int fds[] = { p->shared[0], p->quiet[1] };
    const short events[] = { POLLIN, POLLIN };
    short ready[] = { 0, 0 };
    uint64_t limit = slime_monotonic_now_ns() + 3000000ULL;
    assert(slime_task_wait_fds(fds, events, ready, 2, limit) == -2);
    assert(slime_monotonic_now_ns() >= limit);
    ++p->expired;
    assert(write(p->shared[1], "x", 1) == 1);
    return SLIME_POLL_COMPLETED;
}

static void test_shared_timeout(slime_task_pool_t *pool) {
    test_pair pair = {0};
    assert(socketpair(AF_UNIX, SOCK_STREAM, 0, pair.shared) == 0);
    assert(socketpair(AF_UNIX, SOCK_STREAM, 0, pair.quiet) == 0);
    for (unsigned round = 1; round <= 64; ++round) {
        slime_task_scope_t *scope = slime_task_scope_create(pool);
        assert(scope);
        assert(slime_task_scope_spawn_fiber(scope, 0, "receive", receiver, &pair));
        await_parked(pool, 1);
        assert(slime_task_scope_spawn_fiber(scope, 0, "timer", timer_writer, &pair));
        join(scope);
        assert(pair.delivered == round && pair.expired == round);
        assert(slime_task_pool_parked_count(pool) == 0);
    }
    for (int i = 0; i < 2; ++i) {
        close(pair.shared[i]);
        close(pair.quiet[i]);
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
    test_overlapping_groups(pool);
    test_shared_timeout(pool);
    test_reuse(pool);
    slime_task_pool_destroy(pool);
    pool = slime_task_pool_create(2, NULL, NULL);
    assert(pool);
    slime_task_scope_t *parent = slime_task_scope_create(pool);
    assert(slime_task_scope_spawn_fiber(parent, 0, "parent", rearm_and_join, pool));
    join(parent);
    assert(!slime_task_pool_parked_count(pool));
    slime_task_pool_destroy(pool);
    puts("PASS fiber I/O: shared fd, deadlines, cancellation, reuse, EOF, nested rearm");
#endif
    return 0;
}
