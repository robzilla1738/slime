/* S03 baseline proof: closing a TcpStream/listener while a fiber is parked
 * inside slime_net_v1_tcp_read / accept must wake the waiter promptly and must
 * NOT close the OS fd while it is still held by the in-flight operation. */
#include "slime_io_v1.h"
#include "slime_tasks.h"

#include <assert.h>
#include <poll.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdio.h>
#include <string.h>
#include <sys/socket.h>
#include <time.h>
#include <unistd.h>

static void sleep_ms(unsigned ms) {
    struct timespec ts = { (time_t)(ms / 1000u), (long)((ms % 1000u) * 1000000u) };
    nanosleep(&ts, NULL);
}

typedef struct {
    slime_net_v1_t *net;
    uint64_t handle;
    uint64_t deadline_ns;
    atomic_int started;
    atomic_int finished;
    slime_io_err_t rc;
    size_t n;
    uint64_t accepted;
    uint8_t buf[16];
} net_op_t;

static slime_task_poll_t read_fiber(slime_task_frame_t *frame, void *arg) {
    (void)frame;
    net_op_t *op = (net_op_t *)arg;
    atomic_store_explicit(&op->started, 1, memory_order_release);
    op->rc = slime_net_v1_tcp_read(op->net, op->handle, op->buf, sizeof(op->buf), op->deadline_ns, &op->n);
    atomic_store_explicit(&op->finished, 1, memory_order_release);
    return SLIME_POLL_COMPLETED;
}

static slime_task_poll_t accept_fiber(slime_task_frame_t *frame, void *arg) {
    (void)frame;
    net_op_t *op = (net_op_t *)arg;
    slime_sockaddr_t peer;
    memset(&peer, 0, sizeof(peer));
    atomic_store_explicit(&op->started, 1, memory_order_release);
    op->rc = slime_net_v1_tcp_accept(op->net, op->handle, op->deadline_ns, &op->accepted, &peer);
    atomic_store_explicit(&op->finished, 1, memory_order_release);
    return SLIME_POLL_COMPLETED;
}

/* Passing control: peer writes promptly and read_fiber receives exact payload. */
static void control_echo(void) {
    slime_net_v1_t *net = NULL;
    assert(slime_net_v1_create_loopback(16, &net) == SLIME_IO_OK);
    slime_sockaddr_t bound = { {127, 0, 0, 1}, 0 };
    uint64_t listener = 0, client = 0, server = 0;
    assert(slime_net_v1_tcp_listen(net, bound, &listener, &bound) == SLIME_IO_OK);
    assert(slime_net_v1_tcp_connect(net, bound, slime_monotonic_now_ns() + 1000000000ULL, &client) == SLIME_IO_OK);
    assert(slime_net_v1_tcp_accept(net, listener, slime_monotonic_now_ns() + 1000000000ULL, &server, NULL) == SLIME_IO_OK);

    slime_task_pool_t *pool = slime_task_pool_create(1, NULL, NULL);
    slime_task_scope_t *scope = slime_task_scope_create(pool);
    net_op_t op = { .net = net, .handle = server, .deadline_ns = slime_monotonic_now_ns() + 1000000000ULL };
    assert(slime_task_scope_spawn_fiber(scope, 0, "ctrl_read", read_fiber, &op));
    for (int i = 0; i < 200 && !atomic_load_explicit(&op.started, memory_order_acquire); i++) sleep_ms(1);
    size_t wn = 0;
    assert(slime_net_v1_tcp_write(net, client, (const uint8_t *)"ping", 4, UINT64_MAX, &wn) == SLIME_IO_OK && wn == 4);
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(op.rc == SLIME_IO_OK && op.n == 4 && memcmp(op.buf, "ping", 4) == 0);
    slime_task_scope_destroy(scope);
    slime_task_pool_destroy(pool);
    assert(slime_net_v1_tcp_close(net, client) == SLIME_IO_OK);
    assert(slime_net_v1_tcp_close(net, server) == SLIME_IO_OK);
    assert(slime_net_v1_listener_close(net, listener) == SLIME_IO_OK);
    slime_net_v1_destroy(net);
}

/* Closing a stream while a fiber is parked reading on a long deadline must
 * wake the reader promptly without reusing the OS fd underneath it. */
static int test_close_wakes_reader_without_fd_reuse(void) {
    slime_net_v1_t *net = NULL;
    assert(slime_net_v1_create_loopback(16, &net) == SLIME_IO_OK);
    slime_sockaddr_t bound = { {127, 0, 0, 1}, 0 };
    uint64_t listener = 0, client = 0, server = 0;
    assert(slime_net_v1_tcp_listen(net, bound, &listener, &bound) == SLIME_IO_OK);
    assert(slime_net_v1_tcp_connect(net, bound, slime_monotonic_now_ns() + 1000000000ULL, &client) == SLIME_IO_OK);
    assert(slime_net_v1_tcp_accept(net, listener, slime_monotonic_now_ns() + 1000000000ULL, &server, NULL) == SLIME_IO_OK);

    slime_task_pool_t *pool = slime_task_pool_create(1, NULL, NULL);
    slime_task_scope_t *scope = slime_task_scope_create(pool);
    net_op_t op = { .net = net, .handle = server, .deadline_ns = slime_monotonic_now_ns() + 2000000000ULL };
    assert(slime_task_scope_spawn_fiber(scope, 0, "park_read", read_fiber, &op));
    for (int i = 0; i < 200 && !atomic_load_explicit(&op.started, memory_order_acquire); i++) sleep_ms(1);
    sleep_ms(20);

    uint64_t t0 = slime_monotonic_now_ns();
    assert(slime_net_v1_tcp_close(net, server) == SLIME_IO_OK);
    /* Immediately open a fresh socket pair that may reuse the closed fd number
     * and send decoy bytes on it. */
    uint64_t decoy_c = 0, decoy_s = 0;
    assert(slime_net_v1_tcp_connect(net, bound, slime_monotonic_now_ns() + 1000000000ULL, &decoy_c) == SLIME_IO_OK);
    assert(slime_net_v1_tcp_accept(net, listener, slime_monotonic_now_ns() + 1000000000ULL, &decoy_s, NULL) == SLIME_IO_OK);
    size_t wn = 0;
    assert(slime_net_v1_tcp_write(net, decoy_c, (const uint8_t *)"DECOY", 5, UINT64_MAX, &wn) == SLIME_IO_OK);

    for (int i = 0; i < 250 && !atomic_load_explicit(&op.finished, memory_order_acquire); i++) sleep_ms(1);
    uint64_t elapsed_ms = (slime_monotonic_now_ns() - t0) / 1000000ULL;
    int finished = atomic_load_explicit(&op.finished, memory_order_acquire);
    int leaked_decoy = (op.rc == SLIME_IO_OK && op.n == 5 && memcmp(op.buf, "DECOY", 5) == 0);
    int ok = finished && !leaked_decoy && elapsed_ms < 250 &&
             (op.rc == SLIME_IO_ERR_CLOSED || op.rc == SLIME_IO_ERR_STALE_HANDLE || op.rc == SLIME_IO_ERR_CANCELLED);
    if (!ok) {
        fprintf(stderr, "FAIL close/reuse reader: finished=%d elapsed_ms=%llu rc=%u n=%zu leaked_decoy=%d\n",
                finished, (unsigned long long)elapsed_ms, (unsigned)op.rc, op.n, leaked_decoy);
    }

    slime_task_scope_cancel_all(scope);
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    slime_task_scope_destroy(scope);
    slime_task_pool_destroy(pool);
    (void)slime_net_v1_tcp_close(net, decoy_c);
    (void)slime_net_v1_tcp_close(net, decoy_s);
    (void)slime_net_v1_tcp_close(net, client);
    (void)slime_net_v1_listener_close(net, listener);
    slime_net_v1_destroy(net);
    return ok ? 0 : 1;
}

/* Closing a listener while a fiber is parked inside accept must wake it promptly. */
static int test_close_wakes_listener_accept(void) {
    slime_net_v1_t *net = NULL;
    assert(slime_net_v1_create_loopback(16, &net) == SLIME_IO_OK);
    slime_sockaddr_t bound = { {127, 0, 0, 1}, 0 };
    uint64_t listener = 0;
    assert(slime_net_v1_tcp_listen(net, bound, &listener, &bound) == SLIME_IO_OK);

    slime_task_pool_t *pool = slime_task_pool_create(1, NULL, NULL);
    slime_task_scope_t *scope = slime_task_scope_create(pool);
    net_op_t op = { .net = net, .handle = listener, .deadline_ns = slime_monotonic_now_ns() + 2000000000ULL };
    assert(slime_task_scope_spawn_fiber(scope, 0, "park_accept", accept_fiber, &op));
    for (int i = 0; i < 200 && !atomic_load_explicit(&op.started, memory_order_acquire); i++) sleep_ms(1);
    sleep_ms(20);

    uint64_t t0 = slime_monotonic_now_ns();
    assert(slime_net_v1_listener_close(net, listener) == SLIME_IO_OK);
    for (int i = 0; i < 250 && !atomic_load_explicit(&op.finished, memory_order_acquire); i++) sleep_ms(1);
    uint64_t elapsed_ms = (slime_monotonic_now_ns() - t0) / 1000000ULL;
    int finished = atomic_load_explicit(&op.finished, memory_order_acquire);
    int ok = finished && elapsed_ms < 250 &&
             (op.rc == SLIME_IO_ERR_CLOSED || op.rc == SLIME_IO_ERR_STALE_HANDLE || op.rc == SLIME_IO_ERR_CANCELLED);
    if (!ok) {
        fprintf(stderr, "FAIL close/reuse listener accept: finished=%d elapsed_ms=%llu rc=%u accepted=%llu\n",
                finished, (unsigned long long)elapsed_ms, (unsigned)op.rc, (unsigned long long)op.accepted);
    }

    slime_task_scope_cancel_all(scope);
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    slime_task_scope_destroy(scope);
    slime_task_pool_destroy(pool);
    if (op.accepted) (void)slime_net_v1_tcp_close(net, op.accepted);
    slime_net_v1_destroy(net);
    return ok ? 0 : 1;
}

int main(void) {
    slime_net_v1_set_wait_hook(slime_task_wait_fd);
    slime_net_v1_set_wait_closing_hook(slime_task_wait_fd_closing);
    slime_net_v1_set_wait_many_hook(slime_task_wait_fds);
    slime_net_v1_set_cancel_fd_hook(slime_task_cancel_fd);
    slime_net_v1_set_blocking_hook(slime_task_run_blocking_current);
    control_echo();
    int failed = 0;
    failed |= test_close_wakes_reader_without_fd_reuse();
    failed |= test_close_wakes_listener_accept();
    if (failed) return 1;
    puts("PASS s03_net_close_reuse");
    return 0;
}
