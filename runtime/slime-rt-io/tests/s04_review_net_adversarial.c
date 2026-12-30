/* Independent blind adversarial test suite for S04 (slime-rt-io / slime_net_v1).
 *   clang -std=c11 -O2 -Wall -Wextra -Werror -pthread \
 *     -Iruntime/slime-rt-io \
 *     runtime/slime-rt-io/tests/s04_review_net_adversarial.c \
 *     runtime/slime-rt-io/slime_net_v1.c -o /tmp/s04_rev_net
 */
#if defined(__linux__) && !defined(_GNU_SOURCE)
#define _GNU_SOURCE
#endif
#if defined(__APPLE__) && !defined(_DARWIN_C_SOURCE)
#define _DARWIN_C_SOURCE
#endif

#include <arpa/inet.h>
#include <assert.h>
#include <errno.h>
#include <pthread.h>
#include <signal.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>
#include <sys/socket.h>
#include <time.h>
#include <unistd.h>

#include "slime_io_v1.h"

static uint64_t now_ns(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}

static slime_sockaddr_t loopback_addr(uint16_t port) {
    slime_sockaddr_t a;
    a.ip[0] = 127; a.ip[1] = 0; a.ip[2] = 0; a.ip[3] = 1;
    a.port = port;
    return a;
}

static _Atomic int g_sig_flag = 0;
static _Atomic int g_sig_mode = 0;

static void on_sigusr1(int sig) {
    (void)sig;
    atomic_store_explicit(&g_sig_flag, 1, memory_order_release);
}

static int sig_wake_hook(void) {
    if (atomic_load_explicit(&g_sig_mode, memory_order_acquire) == 0) return 0;
    return atomic_load_explicit(&g_sig_flag, memory_order_acquire);
}

static void *sig_sender_thread(void *arg) {
    pthread_t target = *(pthread_t *)arg;
    usleep(20000);
    pthread_kill(target, SIGUSR1);
    return NULL;
}

static void test_n1_n2_dynamic_growth_and_stale_gen(void) {
    slime_net_v1_t *net = NULL;
    assert(slime_net_v1_create_with_grant_dynamic("loopback", 16, 0, &net) == SLIME_IO_OK);
    assert(slime_net_v1_stream_capacity(net) == 16);

    uint64_t listener = 0;
    slime_sockaddr_t bound = {0};
    assert(slime_net_v1_tcp_listen(net, loopback_addr(0), &listener, &bound) == SLIME_IO_OK);
    assert(bound.port > 0);

    /* Open 100 streams across chunks 0..3 (16, 32, 64, 128) */
    enum { INIT_N = 100 };
    uint64_t cli[INIT_N], srv[INIT_N];
    for (int i = 0; i < INIT_N; i++) {
        assert(slime_net_v1_tcp_connect(net, bound, now_ns() + 2000000000ULL, &cli[i]) == SLIME_IO_OK);
        slime_sockaddr_t peer = {0};
        assert(slime_net_v1_tcp_accept(net, listener, now_ns() + 2000000000ULL, &srv[i], &peer) == SLIME_IO_OK);
    }
    assert(slime_net_v1_stream_capacity(net) >= 200);

    /* Close even handles in chunk 0, keep odd handles live */
    uint64_t stale_sample = cli[0];
    for (int i = 0; i < 16; i += 2) {
        assert(slime_net_v1_tcp_close(net, cli[i]) == SLIME_IO_OK);
        assert(slime_net_v1_tcp_close(net, srv[i]) == SLIME_IO_OK);
    }

    /* Call slime_net_v1_wait on surviving odd handle AND send data to confirm reactor works after growth */
    uint8_t msg = 0x5A, got = 0;
    size_t nw = 0, nr = 0;
    assert(slime_net_v1_tcp_write(net, cli[1], &msg, 1, now_ns() + 1000000000ULL, &nw) == SLIME_IO_OK && nw == 1);
    uint32_t kind = SLIME_WAIT_TIME_UP;
    uint64_t out_stream = 0, ready_idxs[4] = {0};
    size_t ready_count = 0;
    uint64_t conns[1] = { srv[1] };
    assert(slime_net_v1_wait(net, 0, conns, 1, NULL, now_ns() + 1000000000ULL,
                             &kind, &out_stream, ready_idxs, 4, &ready_count, NULL) == SLIME_IO_OK);
    assert(kind == SLIME_WAIT_READY && ready_count >= 1 && ready_idxs[0] == 0);
    assert(slime_net_v1_tcp_read(net, srv[1], &got, 1, now_ns() + 1000000000ULL, &nr) == SLIME_IO_OK && nr == 1 && got == 0x5A);

    /* Closed handle must remain STALE even after further growth */
    assert(slime_net_v1_tcp_read(net, stale_sample, &got, 1, now_ns() + 100000000ULL, &nr) == SLIME_IO_ERR_STALE_HANDLE);
    assert(slime_net_v1_tcp_close(net, stale_sample) == SLIME_IO_ERR_STALE_HANDLE);

    for (int i = 0; i < INIT_N; i++) {
        if (i < 16 && (i % 2 == 0)) continue;
        assert(slime_net_v1_tcp_close(net, cli[i]) == SLIME_IO_OK);
        assert(slime_net_v1_tcp_close(net, srv[i]) == SLIME_IO_OK);
    }

    /* Try exceeding old 4,096 ceiling with real sockets when ulimit -n allows */
    struct rlimit rl;
    if (getrlimit(RLIMIT_NOFILE, &rl) == 0 && rl.rlim_cur >= 9200) {
        /* 2,200 pairs = 4,400 streams */
        enum { PAIRS = 2200 };
        uint64_t *c2 = (uint64_t *)calloc(PAIRS, sizeof(uint64_t));
        uint64_t *s2 = (uint64_t *)calloc(PAIRS, sizeof(uint64_t));
        assert(c2 && s2);
        /* Match each client/server pair with a 1-byte preface so unrelated local
         * loopback scanners connecting to the ephemeral port cannot shift indices. */
        int opened = 0;
        for (int i = 0; i < PAIRS; i++) {
            slime_io_err_t ec = slime_net_v1_tcp_connect(net, bound, now_ns() + 2000000000ULL, &c2[i]);
            if (ec != SLIME_IO_OK) break;
            uint8_t pref = 0x53; /* 'S' */
            size_t pw = 0;
            assert(slime_net_v1_tcp_write(net, c2[i], &pref, 1, now_ns() + 1000000000ULL, &pw) == SLIME_IO_OK && pw == 1);
            int got_pair = 0;
            for (int tries = 0; tries < 32; tries++) {
                slime_sockaddr_t peer = {0};
                slime_io_err_t ea = slime_net_v1_tcp_accept(net, listener, now_ns() + 2000000000ULL, &s2[i], &peer);
                if (ea != SLIME_IO_OK) break;
                uint8_t pb = 0;
                size_t pr = 0;
                if (slime_net_v1_tcp_read(net, s2[i], &pb, 1, now_ns() + 1000000000ULL, &pr) == SLIME_IO_OK
                    && pr == 1 && pb == 0x53) {
                    got_pair = 1;
                    break;
                }
                (void)slime_net_v1_tcp_close(net, s2[i]);
            }
            if (!got_pair) {
                (void)slime_net_v1_tcp_close(net, c2[i]);
                break;
            }
            opened++;
        }
        assert(opened == PAIRS);
        assert(slime_net_v1_stream_capacity(net) > 4096u);
        /* Wait on the very last accepted handle (index > 4096) via slime_net_v1_wait */
        const uint8_t tok[4] = { 0xA7, 0x5E, 0xC1, 0x29 };
        uint8_t rbuf[4] = {0};
        assert(slime_net_v1_tcp_write(net, c2[PAIRS - 1], tok, 4, now_ns() + 1000000000ULL, &nw) == SLIME_IO_OK && nw == 4);
        conns[0] = s2[PAIRS - 1];
        assert(slime_net_v1_wait(net, 0, conns, 1, NULL, now_ns() + 1000000000ULL,
                                 &kind, &out_stream, ready_idxs, 4, &ready_count, NULL) == SLIME_IO_OK);
        assert(kind == SLIME_WAIT_READY && ready_count >= 1);
        assert(slime_net_v1_tcp_read(net, s2[PAIRS - 1], rbuf, 4, now_ns() + 1000000000ULL, &nr) == SLIME_IO_OK
               && nr == 4 && memcmp(rbuf, tok, 4) == 0);
        for (int i = 0; i < opened; i++) {
            assert(slime_net_v1_tcp_close(net, c2[i]) == SLIME_IO_OK);
            assert(slime_net_v1_tcp_close(net, s2[i]) == SLIME_IO_OK);
        }
        free(c2); free(s2);
        printf("PASS [N1_N2_dynamic_growth_and_stale_gen]: opened=%d streams cap=%zu\n",
               opened * 2, slime_net_v1_stream_capacity(net));
    } else {
        printf("PASS [N1_N2_dynamic_growth_and_stale_gen]: 100-pair check ok (rlim_cur=%llu < 9200)\n",
               (unsigned long long)(rl.rlim_cur));
    }

    assert(slime_net_v1_listener_close(net, listener) == SLIME_IO_OK);
    slime_net_v1_destroy(net);
}

typedef struct {
    slime_net_v1_t *net;
    slime_sockaddr_t addr;
    uint64_t listener;
    _Atomic int stop;
} n3_arg_t;

static void *n3_worker(void *arg) {
    n3_arg_t *a = (n3_arg_t *)arg;
    for (int i = 0; i < 60 && !atomic_load_explicit(&a->stop, memory_order_relaxed); i++) {
        uint64_t c = 0;
        if (slime_net_v1_tcp_connect(a->net, a->addr, now_ns() + 1000000000ULL, &c) == SLIME_IO_OK) {
            uint8_t b = (uint8_t)(i & 0xff);
            size_t n = 0;
            (void)slime_net_v1_tcp_write(a->net, c, &b, 1, now_ns() + 500000000ULL, &n);
            uint32_t k = SLIME_WAIT_TIME_UP;
            uint64_t os = 0, ridxs[2] = {0};
            size_t rc = 0;
            uint64_t hs[1] = { c };
            (void)slime_net_v1_wait(a->net, 0, hs, 1, NULL, now_ns() + 20000000ULL,
                                    &k, &os, ridxs, 2, &rc, NULL);
            (void)slime_net_v1_tcp_close(a->net, c);
        }
    }
    return NULL;
}

static void test_n3_concurrent_growth(void) {
    slime_net_v1_t *net = NULL;
    assert(slime_net_v1_create_with_grant_dynamic("loopback", 16, 0, &net) == SLIME_IO_OK);
    uint64_t listener = 0;
    slime_sockaddr_t bound = {0};
    assert(slime_net_v1_tcp_listen(net, loopback_addr(0), &listener, &bound) == SLIME_IO_OK);

    n3_arg_t arg = { net, bound, listener, 0 };
    pthread_t ts[4];
    for (int i = 0; i < 4; i++) assert(pthread_create(&ts[i], NULL, n3_worker, &arg) == 0);
    for (int i = 0; i < 240; i++) {
        uint64_t s = 0;
        slime_sockaddr_t peer = {0};
        if (slime_net_v1_tcp_accept(net, listener, now_ns() + 20000000ULL, &s, &peer) == SLIME_IO_OK) {
            (void)slime_net_v1_tcp_close(net, s);
        }
    }
    atomic_store(&arg.stop, 1);
    for (int i = 0; i < 4; i++) pthread_join(ts[i], NULL);
    assert(slime_net_v1_listener_close(net, listener) == SLIME_IO_OK);
    slime_net_v1_destroy(net);
    printf("PASS [N3_concurrent_growth]\n");
}

static void test_n4_caps_and_defaults(void) {
    assert(slime_net_v1_stream_capacity(NULL) == 0);
    slime_net_v1_t *dyn = NULL;
    assert(slime_net_v1_create_with_grant_dynamic("loopback", 0, 0, &dyn) == SLIME_IO_OK);
    assert(slime_net_v1_stream_capacity(dyn) == 256u);
    slime_net_v1_destroy(dyn);

    slime_net_v1_t *capped = NULL;
    assert(slime_net_v1_create_with_grant_dynamic("loopback", 16, 4, &capped) == SLIME_IO_OK);
    assert(slime_net_v1_stream_capacity(capped) == 4u);
    uint64_t listener = 0;
    slime_sockaddr_t bound = {0};
    assert(slime_net_v1_tcp_listen(capped, loopback_addr(0), &listener, &bound) == SLIME_IO_OK);
    uint64_t cs[4];
    for (int i = 0; i < 4; i++) {
        assert(slime_net_v1_tcp_connect(capped, bound, now_ns() + 1000000000ULL, &cs[i]) == SLIME_IO_OK);
    }
    uint64_t extra = 0;
    assert(slime_net_v1_tcp_connect(capped, bound, now_ns() + 100000000ULL, &extra) == SLIME_IO_ERR_LIMIT_EXCEEDED);
    for (int i = 0; i < 4; i++) assert(slime_net_v1_tcp_close(capped, cs[i]) == SLIME_IO_OK);
    assert(slime_net_v1_listener_close(capped, listener) == SLIME_IO_OK);
    slime_net_v1_destroy(capped);
    printf("PASS [N4_caps_and_defaults]\n");
}

static void test_n5_signal_wake_hook(void) {
    struct sigaction sa, old;
    memset(&sa, 0, sizeof(sa));
    sa.sa_handler = on_sigusr1;
    sigemptyset(&sa.sa_mask);
    assert(sigaction(SIGUSR1, &sa, &old) == 0);
    slime_net_v1_set_signal_wake_hook(sig_wake_hook);

    slime_net_v1_t *net = NULL;
    assert(slime_net_v1_create_loopback(4, &net) == SLIME_IO_OK);
    uint64_t listener = 0;
    slime_sockaddr_t bound = {0};
    assert(slime_net_v1_tcp_listen(net, loopback_addr(0), &listener, &bound) == SLIME_IO_OK);

    pthread_t self = pthread_self(), sender;
    atomic_store(&g_sig_flag, 0);
    atomic_store(&g_sig_mode, 1);
    assert(pthread_create(&sender, NULL, sig_sender_thread, &self) == 0);
    uint64_t t0 = now_ns();
    uint32_t k = SLIME_WAIT_READY;
    uint64_t os = 0, ridxs[2] = {0};
    size_t rc = 0;
    assert(slime_net_v1_wait(net, listener, NULL, 0, NULL, t0 + 5000000000ULL,
                             &k, &os, ridxs, 2, &rc, NULL) == SLIME_IO_OK);
    uint64_t elapsed_ms = (now_ns() - t0) / 1000000ULL;
    pthread_join(sender, NULL);
    assert(k == SLIME_WAIT_TIME_UP && elapsed_ms < 1000ULL);

    slime_net_v1_set_signal_wake_hook(NULL);
    sigaction(SIGUSR1, &old, NULL);
    assert(slime_net_v1_listener_close(net, listener) == SLIME_IO_OK);
    slime_net_v1_destroy(net);
    printf("PASS [N5_signal_wake_hook]: woke in %llu ms\n", (unsigned long long)elapsed_ms);
}

int main(void) {
    test_n1_n2_dynamic_growth_and_stale_gen();
    test_n3_concurrent_growth();
    test_n4_caps_and_defaults();
    test_n5_signal_wake_hook();
    return 0;
}
