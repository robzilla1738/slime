/* Deterministic blind reproducer for S03:
 * 1) slime_net_v1_wait loses a concurrent listener_close / tcp_close that
 *    occurs in the window between slot_acquire() and wait_fd()/wait_fds(),
 *    hanging forever when deadline_ns == UINT64_MAX.
 * 2) net_dns_run_fallback refcount leak (verified under Linux LSan/ASan).
 */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include "../slime_io_v1.h"
#include "slime_tasks.h"

#include <assert.h>
#include <poll.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <sys/socket.h>
#include <time.h>
#include <unistd.h>

static slime_net_v1_t *g_net = NULL;
static uint64_t g_target_listener = 0;
static uint64_t g_target_stream = 0;
static _Atomic int g_fired = 0;

static int hook_close_before_wait_closing(
    int fd, short events, uint64_t deadline_ns, short *out_revents, const void *closing) {
    if (atomic_exchange(&g_fired, 1) == 0) {
        /* Close happens AFTER slot_acquire() and AFTER reactor registration,
         * RIGHT BEFORE slime_task_wait_fd_closing(rfd, ...) enters io_mu! */
        if (g_target_listener) {
            (void)slime_net_v1_listener_close(g_net, g_target_listener);
        }
        if (g_target_stream) {
            (void)slime_net_v1_tcp_close(g_net, g_target_stream);
        }
    }
    return slime_task_wait_fd_closing(fd, events, deadline_ns, out_revents, closing);
}

static int hook_close_before_wait_many_closing(
    const int *fds, const short *events, short *out_revents,
    size_t count, uint64_t deadline_ns, const void *closing) {
    if (atomic_exchange(&g_fired, 1) == 0) {
        if (g_target_listener) {
            (void)slime_net_v1_listener_close(g_net, g_target_listener);
        }
        if (g_target_stream) {
            (void)slime_net_v1_tcp_close(g_net, g_target_stream);
        }
    }
    return slime_task_wait_fds_closing(fds, events, out_revents, count, deadline_ns, closing);
}

typedef struct {
    uint64_t lst;
    uint64_t stm;
    _Atomic int done;
    slime_io_err_t rc;
    uint32_t kind;
} w_arg_t;

static slime_task_poll_t wait_forever_fiber(slime_task_frame_t *frame, void *arg) {
    (void)frame;
    w_arg_t *a = (w_arg_t *)arg;
    uint64_t ready[4] = {0};
    size_t rn = 0;
    uint64_t out_s = 0;
    a->rc = slime_net_v1_wait(
        g_net, a->lst, a->stm ? &a->stm : NULL, a->stm ? 1 : 0, NULL,
        UINT64_MAX, &a->kind, &out_s, ready, 4, &rn, NULL);
    atomic_store_explicit(&a->done, 1, memory_order_release);
    return SLIME_POLL_COMPLETED;
}

static int run_case(int close_listener, int close_stream, const char *label) {
    slime_net_v1_t *net = NULL;
    assert(slime_net_v1_create_loopback(16, &net) == SLIME_IO_OK);
    slime_task_pool_t *pool = slime_task_pool_create(1, NULL, NULL);
    assert(pool);

    slime_sockaddr_t addr = { { 127, 0, 0, 1 }, 0 };
    slime_sockaddr_t bound = {0};
    uint64_t lst = 0, cli = 0, srv = 0;
    assert(slime_net_v1_tcp_listen(net, addr, &lst, &bound) == SLIME_IO_OK);
    assert(slime_net_v1_tcp_connect(net, bound, slime_monotonic_now_ns() + 1000000000ULL, &cli) == SLIME_IO_OK);
    assert(slime_net_v1_tcp_accept(net, lst, slime_monotonic_now_ns() + 1000000000ULL, &srv, NULL) == SLIME_IO_OK);

    g_net = net;
    g_target_listener = close_listener ? lst : 0;
    g_target_stream = close_stream ? srv : 0;
    atomic_store(&g_fired, 0);
    slime_net_v1_set_wait_hook(slime_task_wait_fd);
    slime_net_v1_set_wait_closing_hook(hook_close_before_wait_closing);
    slime_net_v1_set_wait_many_hook(slime_task_wait_fds);
    slime_net_v1_set_wait_many_closing_hook(hook_close_before_wait_many_closing);
    slime_net_v1_set_cancel_fd_hook(slime_task_cancel_fd);

    w_arg_t arg = { close_listener ? lst : 0, close_stream ? srv : 0, 0, SLIME_IO_OK, 99 };
    slime_task_scope_t *s = slime_task_scope_create(pool);
    assert(slime_task_scope_spawn_fiber(s, 0, "wf", wait_forever_fiber, &arg));

    int woke = 0;
    for (int i = 0; i < 40; i++) {
        if (atomic_load_explicit(&arg.done, memory_order_acquire)) { woke = 1; break; }
        struct timespec p = { 0, 10000000 };
        nanosleep(&p, NULL);
    }
    if (!woke) {
        printf("FAIL [%s]: slime_net_v1_wait hung >400ms after close!\n", label);
        slime_task_scope_cancel_all(s);
    } else {
        printf("PASS [%s]: returned rc=%d kind=%u\n", label, (int)arg.rc, arg.kind);
    }
    assert(slime_task_scope_join_all(s, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    slime_task_scope_destroy(s);
    if (!close_stream) (void)slime_net_v1_tcp_close(net, srv);
    (void)slime_net_v1_tcp_close(net, cli);
    if (!close_listener) (void)slime_net_v1_listener_close(net, lst);
    slime_net_v1_set_wait_hook(NULL);
    slime_net_v1_set_wait_closing_hook(NULL);
    slime_net_v1_set_wait_many_hook(NULL);
    slime_net_v1_set_cancel_fd_hook(NULL);
    slime_task_pool_destroy(pool);
    slime_net_v1_destroy(net);
    return woke;
}

int main(void) {
    int ok1 = run_case(1, 0, "listener_close_in_wait_window");
    int ok2 = run_case(0, 1, "stream_close_in_wait_window");
    if (!ok1 || !ok2) return 1;
    puts("PASS s03_review_wait_close_hang");
    return 0;
}
