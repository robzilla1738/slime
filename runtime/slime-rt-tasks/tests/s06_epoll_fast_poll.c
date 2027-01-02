/* Linux-only TDD proof for S06: slime_tasks io_poller issues a non-blocking
 * timeout=0 epoll_wait fast-poll before blocking when timeout != 0. */
#define _GNU_SOURCE
#include "../slime_tasks.h"
#include <assert.h>
#include <poll.h>
#include <stdatomic.h>
#include <stdio.h>
#include <sys/epoll.h>
#include <sys/socket.h>
#include <unistd.h>

static _Atomic int g_zero_calls = 0;
static _Atomic int g_block_calls = 0;
static _Atomic int g_saw_zero_before_block = 0;

int __real_epoll_wait(int epfd, struct epoll_event *events, int maxevents, int timeout);
int __wrap_epoll_wait(int epfd, struct epoll_event *events, int maxevents, int timeout) {
    if (timeout == 0) {
        atomic_fetch_add(&g_zero_calls, 1);
        if (atomic_load(&g_block_calls) == 0) atomic_store(&g_saw_zero_before_block, 1);
    } else {
        atomic_fetch_add(&g_block_calls, 1);
    }
    return __real_epoll_wait(epfd, events, maxevents, timeout);
}

typedef struct {
    int fd;
    int rc;
    short rev;
} wait_arg_t;

static slime_task_poll_t wait_fn(slime_task_frame_t *frame, void *arg) {
    (void)frame;
    wait_arg_t *w = (wait_arg_t *)arg;
    w->rc = slime_task_wait_fd(w->fd, POLLOUT, UINT64_MAX, &w->rev);
    return SLIME_POLL_COMPLETED;
}

int main(void) {
    int sv[2];
    assert(socketpair(AF_UNIX, SOCK_STREAM, 0, sv) == 0);
    slime_task_pool_t *pool = slime_task_pool_create(1, NULL, NULL);
    assert(slime_task_pool_set_io_driver(pool, SLIME_IO_DRIVER_EPOLL));
    slime_task_scope_t *sc = slime_task_scope_create(pool);
    wait_arg_t w = {sv[0], 1, 0};
    assert(slime_task_scope_spawn_fiber(sc, 0, "fp", wait_fn, &w) != 0);
    assert(slime_task_scope_join_all(sc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(w.rc == 0 && (w.rev & POLLOUT));
    assert(atomic_load(&g_zero_calls) >= 1);
    assert(atomic_load(&g_saw_zero_before_block) == 1);
    slime_task_scope_destroy(sc);
    slime_task_pool_destroy(pool);
    close(sv[0]);
    close(sv[1]);
    printf("S06_EPOLL_FAST_POLL_PASS\n");
    return 0;
}
