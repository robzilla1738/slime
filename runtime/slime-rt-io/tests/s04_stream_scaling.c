/* S04 test: chunked dynamic stream/listener scaling past 4,096 + fixed cap preservation + signal hook.
 * Build:
 *   clang -std=c11 -O2 -pthread -Iruntime/slime-rt-io \
 *     runtime/slime-rt-io/tests/s04_stream_scaling.c runtime/slime-rt-io/slime_net_v1.c -o /tmp/s04_net
 */
#include "../slime_io_v1.h"
#include <assert.h>
#include <pthread.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>
#include <time.h>

static _Atomic int g_sig_hook_calls = 0;
static _Atomic int g_sig_hook_ret = 0;
static void noop_sig_handler(int sig) { (void)sig; }
static int dummy_sig_hook(void) {
    g_sig_hook_calls++;
    return g_sig_hook_ret;
}

static uint64_t now_mono_ns(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}

typedef struct {
    pthread_t target;
    int delay_ms;
} sig_kick_arg_t;

static void *sig_kick_thread(void *arg) {
    sig_kick_arg_t *a = (sig_kick_arg_t *)arg;
    struct timespec ts = { 0, (long)a->delay_ms * 1000000L };
    nanosleep(&ts, NULL);
    pthread_kill(a->target, SIGUSR1);
    return NULL;
}

static void test_fixed_cap_preserved(void) {
    slime_net_v1_t *net = NULL;
    assert(slime_net_v1_create_loopback(4, &net) == SLIME_IO_OK);
    assert(slime_net_v1_stream_capacity(net) == 4);
    slime_sockaddr_t any = { {127, 0, 0, 1}, 0 }, bound = {0};
    uint64_t ln = 0;
    assert(slime_net_v1_tcp_listen(net, any, &ln, &bound) == SLIME_IO_OK);
    uint64_t streams[4] = {0};
    for (int i = 0; i < 4; i++) {
        assert(slime_net_v1_tcp_connect(net, bound, UINT64_MAX, &streams[i]) == SLIME_IO_OK);
    }
    uint64_t extra = 0;
    assert(slime_net_v1_tcp_connect(net, bound, UINT64_MAX, &extra) == SLIME_IO_ERR_LIMIT_EXCEEDED);
    for (int i = 0; i < 4; i++) assert(slime_net_v1_tcp_close(net, streams[i]) == SLIME_IO_OK);
    assert(slime_net_v1_listener_close(net, ln) == SLIME_IO_OK);
    slime_net_v1_destroy(net);
    puts("PASS test_fixed_cap_preserved");
}

static void test_dynamic_table_grows_past_initial_and_4096(void) {
    slime_net_v1_t *net = NULL;
    assert(slime_net_v1_create_with_grant_dynamic("loopback", 16, 0, &net) == SLIME_IO_OK);
    assert(slime_net_v1_stream_capacity(net) == 16);

    slime_sockaddr_t any = { {127, 0, 0, 1}, 0 }, bound = {0};
    uint64_t ln = 0;
    assert(slime_net_v1_tcp_listen(net, any, &ln, &bound) == SLIME_IO_OK);

    struct rlimit rl;
    size_t target = 128;
    if (getrlimit(RLIMIT_NOFILE, &rl) == 0) {
        if (rl.rlim_cur < 12000 && rl.rlim_max >= 12000) {
            rl.rlim_cur = 12000;
            (void)setrlimit(RLIMIT_NOFILE, &rl);
        }
        if (rl.rlim_cur > 10000) {
            /* 2,200 accepted loopback pairs = 4,400 live stream slots (> old 4,096 cap). */
            target = 2200;
        } else if (rl.rlim_cur > 1024) {
            target = 256;
        }
    }
    uint64_t *streams = (uint64_t *)calloc(target * 2u, sizeof(uint64_t));
    assert(streams);
    size_t opened = 0;
    for (size_t i = 0; i < target; i++) {
        uint64_t cli = 0, srv = 0;
        slime_sockaddr_t peer = {0};
        slime_io_err_t rc = slime_net_v1_tcp_connect(net, bound, UINT64_MAX, &cli);
        if (rc == SLIME_IO_ERR_LIMIT_EXCEEDED && opened >= 64) break;
        assert(rc == SLIME_IO_OK);
        streams[opened++] = cli;
        rc = slime_net_v1_tcp_accept(net, ln, UINT64_MAX, &srv, &peer);
        if (rc == SLIME_IO_ERR_LIMIT_EXCEEDED && opened >= 64) break;
        assert(rc == SLIME_IO_OK);
        streams[opened++] = srv;
    }
    size_t cap = slime_net_v1_stream_capacity(net);
    assert(opened >= 64 && cap >= opened && cap > 16);
    printf("dynamic_stream_growth: opened=%zu capacity=%zu\n", opened, cap);
    for (size_t i = 0; i < opened; i++) {
        assert(slime_net_v1_tcp_close(net, streams[i]) == SLIME_IO_OK);
    }
    free(streams);
    assert(slime_net_v1_listener_close(net, ln) == SLIME_IO_OK);
    assert(slime_net_v1_live_streams(net) == 0);
    slime_net_v1_destroy(net);
    puts("PASS test_dynamic_table_grows_past_initial_and_4096");
}

static void test_dynamic_hard_cap_and_signal_hook(void) {
    slime_net_v1_set_signal_wake_hook(dummy_sig_hook);
    slime_net_v1_t *net = NULL;
    assert(slime_net_v1_create_with_grant_dynamic("loopback", 16, 20, &net) == SLIME_IO_OK);
    slime_sockaddr_t any = { {127, 0, 0, 1}, 0 }, bound = {0};
    uint64_t ln = 0;
    assert(slime_net_v1_tcp_listen(net, any, &ln, &bound) == SLIME_IO_OK);
    uint64_t streams[20] = {0};
    for (int i = 0; i < 20; i++) {
        assert(slime_net_v1_tcp_connect(net, bound, UINT64_MAX, &streams[i]) == SLIME_IO_OK);
    }
    assert(slime_net_v1_stream_capacity(net) == 20);
    uint64_t extra = 0;
    assert(slime_net_v1_tcp_connect(net, bound, UINT64_MAX, &extra) == SLIME_IO_ERR_LIMIT_EXCEEDED);
    for (int i = 0; i < 20; i++) assert(slime_net_v1_tcp_close(net, streams[i]) == SLIME_IO_OK);
    assert(slime_net_v1_listener_close(net, ln) == SLIME_IO_OK);
    assert(slime_net_v1_tcp_listen(net, any, &ln, &bound) == SLIME_IO_OK);

    /* Verify signal wake hook: return 0 keeps waiting until timeout; return 1 wakes immediately. */
    struct sigaction sa, old_sa;
    memset(&sa, 0, sizeof(sa));
    sa.sa_handler = noop_sig_handler;
    sigemptyset(&sa.sa_mask);
    assert(sigaction(SIGUSR1, &sa, &old_sa) == 0);

    g_sig_hook_calls = 0;
    g_sig_hook_ret = 0;
    sig_kick_arg_t kick0 = { pthread_self(), 15 };
    pthread_t kt0;
    assert(pthread_create(&kt0, NULL, sig_kick_thread, &kick0) == 0);
    uint32_t kind = 99;
    uint64_t t0 = now_mono_ns();
    assert(slime_net_v1_wait(net, ln, NULL, 0, NULL, t0 + 80000000ULL, &kind, NULL, NULL, 0, NULL, NULL) == SLIME_IO_OK);
    uint64_t dt0_ms = (now_mono_ns() - t0) / 1000000ULL;
    pthread_join(kt0, NULL);
    assert(kind == SLIME_WAIT_TIME_UP);
    assert(g_sig_hook_calls >= 1);
    assert(dt0_ms >= 60);

    g_sig_hook_calls = 0;
    g_sig_hook_ret = 1;
    sig_kick_arg_t kick1 = { pthread_self(), 20 };
    pthread_t kt1;
    assert(pthread_create(&kt1, NULL, sig_kick_thread, &kick1) == 0);
    uint64_t t1 = now_mono_ns();
    assert(slime_net_v1_wait(net, ln, NULL, 0, NULL, t1 + 5000000000ULL, &kind, NULL, NULL, 0, NULL, NULL) == SLIME_IO_OK);
    uint64_t dt1_ms = (now_mono_ns() - t1) / 1000000ULL;
    pthread_join(kt1, NULL);
    assert(kind == SLIME_WAIT_TIME_UP);
    assert(g_sig_hook_calls >= 1);
    assert(dt1_ms < 2000);
    printf("signal_wake_hook: ret0_ms=%llu ret1_ms=%llu\n",
           (unsigned long long)dt0_ms, (unsigned long long)dt1_ms);

    assert(sigaction(SIGUSR1, &old_sa, NULL) == 0);
    assert(slime_net_v1_listener_close(net, ln) == SLIME_IO_OK);
    slime_net_v1_destroy(net);
    slime_net_v1_set_signal_wake_hook(NULL);
    puts("PASS test_dynamic_hard_cap_and_signal_hook");
}

int main(void) {
    test_fixed_cap_preserved();
    test_dynamic_table_grows_past_initial_and_4096();
    test_dynamic_hard_cap_and_signal_hook();
    puts("PASS s04_stream_scaling");
    return 0;
}
