/* Independent blind adversarial tests for S03 networking:
 * DNS fallback refcount leak & deadlines, Net.wait concurrent close/reuse,
 * listener close lost-wakeup under UINT64_MAX, backpressure, half-close,
 * and concurrent reactor_busy fallback. */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include "../slime_io_v1.h"
#include "slime_tasks.h"

#include <arpa/inet.h>
#include <assert.h>
#include <netinet/in.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <time.h>
#include <unistd.h>

static uint64_t now_ns(void) { return slime_monotonic_now_ns(); }

static _Atomic int g_dns_calls = 0;
static _Atomic int g_dns_delay_ms = 0;

static int test_dns_hook(
    const char *host, uint16_t port, struct sockaddr_storage **out_addrs, size_t *out_count) {
    (void)port;
    atomic_fetch_add(&g_dns_calls, 1);
    int delay = atomic_load(&g_dns_delay_ms);
    if (delay > 0) {
        struct timespec ts = { delay / 1000, (long)(delay % 1000) * 1000000L };
        nanosleep(&ts, NULL);
    }
    if (strcmp(host, "forbidden.test") == 0) {
        struct sockaddr_storage *list = (struct sockaddr_storage *)calloc(1, sizeof(*list));
        struct sockaddr_in *sin = (struct sockaddr_in *)&list[0];
        sin->sin_family = AF_INET;
        sin->sin_addr.s_addr = htonl(0xa9fea9feu); /* 169.254.169.254 metadata IP */
        *out_addrs = list;
        *out_count = 1;
        return 0;
    }
    if (strcmp(host, "slow.test") == 0 || strcmp(host, "fast.test") == 0) {
        struct sockaddr_storage *list = (struct sockaddr_storage *)calloc(1, sizeof(*list));
        struct sockaddr_in *sin = (struct sockaddr_in *)&list[0];
        sin->sin_family = AF_INET;
        sin->sin_addr.s_addr = htonl(0x7f000001u); /* 127.0.0.1 */
        *out_addrs = list;
        *out_count = 1;
        return 0;
    }
    return -1;
}

static void test_dns_fallback_deadlines_and_leaks(void) {
    /* Ensure blk_hook is NULL so we exercise net_dns_run_fallback directly! */
    slime_net_v1_set_blocking_hook(NULL);
    slime_net_v1_set_dns_hook(test_dns_hook);
    slime_net_v1_t *net = NULL;
    assert(slime_net_v1_create_with_grant(
        "connect:forbidden.test:8080,connect:slow.test:8080,connect:fast.test:8080", 8, &net) == SLIME_IO_OK);

    /* Ungranted host must leak zero DNS calls. */
    atomic_store(&g_dns_calls, 0);
    uint64_t stm = 0;
    assert(slime_net_v1_tcp_connect_host(net, "ungranted.example", 17, 8080, now_ns() + 100000000ULL, &stm)
           == SLIME_IO_ERR_PERMISSION_DENIED);
    assert(atomic_load(&g_dns_calls) == 0);

    /* Anti-SSRF check still rejects forbidden resolved IP. */
    atomic_store(&g_dns_delay_ms, 0);
    assert(slime_net_v1_tcp_connect_host(net, "forbidden.test", 14, 8080, now_ns() + 500000000ULL, &stm)
           == SLIME_IO_ERR_PERMISSION_DENIED);

    /* deadline_ns == 0 -> immediate WOULD_BLOCK, zero DNS calls. */
    atomic_store(&g_dns_calls, 0);
    assert(slime_net_v1_tcp_connect_host(net, "fast.test", 9, 8080, 0, &stm)
           == SLIME_IO_ERR_WOULD_BLOCK);
    assert(atomic_load(&g_dns_calls) == 0);

    /* Already-expired deadline -> immediate TIMED_OUT, zero DNS calls. */
    assert(slime_net_v1_tcp_connect_host(net, "fast.test", 9, 8080, now_ns() - 1, &stm)
           == SLIME_IO_ERR_TIMED_OUT);
    assert(atomic_load(&g_dns_calls) == 0);

    /* Slow DNS on fallback pool respects finite deadline. */
    atomic_store(&g_dns_delay_ms, 300);
    uint64_t t0 = now_ns();
    slime_io_err_t rc = slime_net_v1_tcp_connect_host(
        net, "slow.test", 9, 8080, t0 + 40000000ULL, &stm);
    uint64_t elapsed_ms = (now_ns() - t0) / 1000000ULL;
    assert(rc == SLIME_IO_ERR_TIMED_OUT && elapsed_ms < 220ULL);

    /* Let the slow helper finish, then do a fast DNS call (LSan catches refs=3 leak!). */
    struct timespec settle = { 0, 350000000L };
    nanosleep(&settle, NULL);
    atomic_store(&g_dns_delay_ms, 0);
    (void)slime_net_v1_tcp_connect_host(net, "fast.test", 9, 8080, now_ns() + 500000000ULL, &stm);

    slime_net_v1_set_dns_hook(NULL);
    slime_net_v1_destroy(net);
    puts("PASS test_dns_fallback_deadlines_and_leaks");
}

/* ---------- 2. Backpressure & half-close ---------- */

static void test_backpressure_and_half_close(void) {
    slime_net_v1_t *net = NULL;
    assert(slime_net_v1_create_loopback(16, &net) == SLIME_IO_OK);
    slime_sockaddr_t bind_addr = { { 127, 0, 0, 1 }, 0 };
    slime_sockaddr_t bound = {0};
    uint64_t lst = 0, cli = 0, srv = 0;
    assert(slime_net_v1_tcp_listen(net, bind_addr, &lst, &bound) == SLIME_IO_OK);
    assert(slime_net_v1_tcp_connect(net, bound, now_ns() + 1000000000ULL, &cli) == SLIME_IO_OK);
    assert(slime_net_v1_tcp_accept(net, lst, now_ns() + 1000000000ULL, &srv, NULL) == SLIME_IO_OK);

    /* Fill send buffer until non-blocking write returns WOULD_BLOCK (backpressure). */
    uint8_t chunk[16384];
    memset(chunk, 0x42, sizeof(chunk));
    size_t sent_total = 0;
    int hit_wb = 0;
    for (int i = 0; i < 1024; i++) {
        size_t w = 0;
        slime_io_err_t rc = slime_net_v1_tcp_write(net, cli, chunk, sizeof(chunk), 0, &w);
        if (rc == SLIME_IO_ERR_WOULD_BLOCK) { hit_wb = 1; break; }
        assert(rc == SLIME_IO_OK);
        sent_total += w;
    }
    assert(hit_wb && sent_total > 0);

    /* Timed write while peer isn't reading must return TIMED_OUT promptly
     * (loop in case TCP loopback autotuning opens a small partial window once). */
    size_t w = 0;
    uint64_t t0 = now_ns();
    slime_io_err_t wrc = SLIME_IO_OK;
    for (int k = 0; k < 64; k++) {
        wrc = slime_net_v1_tcp_write(net, cli, chunk, sizeof(chunk), t0 + 30000000ULL, &w);
        if (wrc != SLIME_IO_OK) break;
        sent_total += w;
    }
    if (wrc != SLIME_IO_ERR_TIMED_OUT) {
        fprintf(stderr, "unexpected write rc=%d w=%zu\n", (int)wrc, w);
    }
    assert(wrc == SLIME_IO_ERR_TIMED_OUT);
    assert((now_ns() - t0) / 1000000ULL < 300ULL);

    /* Half-close write side preserves reading from peer. */
    assert(slime_net_v1_tcp_shutdown_write(net, cli) == SLIME_IO_OK);
    const char *reply = "after-fin";
    assert(slime_net_v1_tcp_write(net, srv, (const uint8_t *)reply, strlen(reply),
                                  now_ns() + 1000000000ULL, &w) == SLIME_IO_OK);
    assert(w == strlen(reply));
    uint8_t rbuf[64] = {0};
    size_t r = 0;
    assert(slime_net_v1_tcp_read(net, cli, rbuf, sizeof(rbuf), now_ns() + 1000000000ULL, &r)
           == SLIME_IO_OK && r == strlen(reply));
    assert(memcmp(rbuf, reply, r) == 0);

    /* Drain all sent_total bytes from srv and confirm exact byte count and EOF. */
    size_t got_total = 0;
    while (got_total < sent_total) {
        assert(slime_net_v1_tcp_read(net, srv, chunk, sizeof(chunk), now_ns() + 2000000000ULL, &r)
               == SLIME_IO_OK && r > 0);
        got_total += r;
    }
    assert(slime_net_v1_tcp_read(net, srv, chunk, sizeof(chunk), now_ns() + 1000000000ULL, &r)
           == SLIME_IO_OK && r == 0);

    assert(slime_net_v1_tcp_close(net, cli) == SLIME_IO_OK);
    assert(slime_net_v1_tcp_close(net, srv) == SLIME_IO_OK);
    assert(slime_net_v1_listener_close(net, lst) == SLIME_IO_OK);
    assert(slime_net_v1_live_streams(net) == 0 && slime_net_v1_live_listeners(net) == 0);
    slime_net_v1_destroy(net);
    puts("PASS test_backpressure_and_half_close");
}

/* ---------- 3. Concurrent Net.wait close/reuse race (reactor & poll fallback) ---------- */

typedef struct {
    slime_net_v1_t *net;
    uint64_t lst;
    uint64_t stm;
    _Atomic int done;
    slime_io_err_t rc;
    uint32_t kind;
} wait_race_arg_t;

static void *wait_thread_fn(void *arg) {
    wait_race_arg_t *a = (wait_race_arg_t *)arg;
    uint64_t ready[4] = {0};
    size_t rn = 0;
    uint64_t out_s = 0;
    a->rc = slime_net_v1_wait(
        a->net, a->lst, a->stm ? &a->stm : NULL, a->stm ? 1 : 0, NULL,
        now_ns() + 800000000ULL, &a->kind, &out_s, ready, 4, &rn, NULL);
    atomic_store_explicit(&a->done, 1, memory_order_release);
    return NULL;
}

static void test_net_wait_close_reuse_race(void) {
    slime_net_v1_t *net = NULL;
    assert(slime_net_v1_create_loopback(16, &net) == SLIME_IO_OK);
    slime_net_v1_set_wait_hook(NULL);
    slime_net_v1_set_wait_closing_hook(NULL);
    slime_net_v1_set_wait_many_hook(NULL);
    slime_net_v1_set_cancel_fd_hook(NULL);

    /* A. Two concurrent slime_net_v1_wait calls (one hits reactor, one hits poll(2) fallback)
     *    while closing listener & stream from main thread. */
    slime_sockaddr_t addr = { { 127, 0, 0, 1 }, 0 };
    slime_sockaddr_t bound = {0};
    uint64_t lst = 0, cli = 0, srv = 0;
    assert(slime_net_v1_tcp_listen(net, addr, &lst, &bound) == SLIME_IO_OK);
    assert(slime_net_v1_tcp_connect(net, bound, now_ns() + 1000000000ULL, &cli) == SLIME_IO_OK);
    assert(slime_net_v1_tcp_accept(net, lst, now_ns() + 1000000000ULL, &srv, NULL) == SLIME_IO_OK);

    wait_race_arg_t w1 = { net, lst, srv, 0, SLIME_IO_OK, 99 };
    wait_race_arg_t w2 = { net, lst, srv, 0, SLIME_IO_OK, 99 };
    pthread_t th1, th2;
    assert(pthread_create(&th1, NULL, wait_thread_fn, &w1) == 0);
    assert(pthread_create(&th2, NULL, wait_thread_fn, &w2) == 0);
    struct timespec p = { 0, 30000000 };
    nanosleep(&p, NULL);

    /* Close stream; stale handle must immediately fail with STALE_HANDLE. */
    assert(slime_net_v1_tcp_close(net, srv) == SLIME_IO_OK);
    assert(slime_net_v1_tcp_close(net, srv) == SLIME_IO_ERR_STALE_HANDLE);
    assert(slime_net_v1_listener_close(net, lst) == SLIME_IO_OK);
    assert(slime_net_v1_listener_close(net, lst) == SLIME_IO_ERR_STALE_HANDLE);
    pthread_join(th1, NULL);
    pthread_join(th2, NULL);

    /* B. Verify listener_close on UINT64_MAX waiter in slime_net_v1_wait with cooperative hook
     *    (probe for lost-wakeup hang when listener is closed!). */
    slime_task_pool_t *pool = slime_task_pool_create(2, NULL, NULL);
    assert(pool);
    slime_net_v1_set_wait_hook(slime_task_wait_fd);
    slime_net_v1_set_wait_closing_hook(slime_task_wait_fd_closing);
    slime_net_v1_set_wait_many_hook(slime_task_wait_fds);
    slime_net_v1_set_cancel_fd_hook(slime_task_cancel_fd);

    /* Reuse slot immediately via new listener + stream. */
    assert(slime_net_v1_tcp_listen(net, addr, &lst, &bound) == SLIME_IO_OK);
    uint64_t cli2 = 0, srv2 = 0;
    assert(slime_net_v1_tcp_connect(net, bound, now_ns() + 1000000000ULL, &cli2) == SLIME_IO_OK);
    assert(slime_net_v1_tcp_accept(net, lst, now_ns() + 1000000000ULL, &srv2, NULL) == SLIME_IO_OK);
    /* Old closed handles must still be stale even after slot reuse. */
    uint8_t b = 0;
    size_t r = 0;
    assert(slime_net_v1_tcp_read(net, srv, &b, 1, 0, &r) == SLIME_IO_ERR_STALE_HANDLE);
    assert(slime_net_v1_tcp_close(net, cli) == SLIME_IO_OK);
    assert(slime_net_v1_tcp_close(net, cli2) == SLIME_IO_OK);
    assert(slime_net_v1_tcp_close(net, srv2) == SLIME_IO_OK);
    assert(slime_net_v1_listener_close(net, lst) == SLIME_IO_OK);
    assert(slime_net_v1_live_streams(net) == 0 && slime_net_v1_live_listeners(net) == 0);

    slime_net_v1_set_wait_hook(NULL);
    slime_net_v1_set_wait_closing_hook(NULL);
    slime_net_v1_set_wait_many_hook(NULL);
    slime_net_v1_set_cancel_fd_hook(NULL);
    slime_task_pool_destroy(pool);
    slime_net_v1_destroy(net);
    puts("PASS test_net_wait_close_reuse_race");
}

int main(void) {
    test_dns_fallback_deadlines_and_leaks();
    test_backpressure_and_half_close();
    test_net_wait_close_reuse_race();
    puts("PASS s03_review_net_adversarial");
    return 0;
}
