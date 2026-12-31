/* Independent blind adversarial review test for C01 PR-4 (35854dd0).
 * Verifies slime_rt_swap_frame_tls edge cases and slime_net_v1_set_signal_wake_fd
 * actually wakes slime_net_v1_wait instead of being a no-op. */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include "../slime_io_v1.h"
#include "../../slime-rt-c/slime_rt.h"

#include <assert.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <time.h>
#include <unistd.h>

extern void slime_rt_swap_frame_tls(void **save_to, void **load_from);

static uint64_t mono_ns(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}

int main(void) {
    /* 1. slime_rt_swap_frame_tls edge cases: (NULL,NULL), empty->empty, 5-frame deep save/restore. */
    slime_rt_swap_frame_tls(NULL, NULL);
    void *empty1 = NULL, *empty2 = NULL;
    slime_rt_swap_frame_tls(&empty1, &empty2);
    assert(empty1 == NULL && empty2 == NULL);

    uint32_t ds[5];
    for (uint32_t i = 0; i < 5; i++) {
        ds[i] = slime_frame_push(100u + i);
        assert(ds[i] == i);
        slime_frame_set_site(ds[i], 500u + i);
    }
    void *saved = NULL, *fresh = NULL;
    slime_rt_swap_frame_tls(&saved, &fresh);
    assert(saved != NULL && slime_frame_push(999u) == 0u);
    void *saved_b = NULL;
    slime_rt_swap_frame_tls(&saved_b, &saved);
    assert(saved_b != NULL && saved != NULL);
    assert(slime_frame_push(105u) == 5u);
    slime_frame_restore(5u);
    slime_frame_restore(0u);
    slime_rt_swap_frame_tls(NULL, &saved_b);
    slime_rt_swap_frame_tls(NULL, &saved);
    assert(saved_b == NULL && saved == NULL);

    /* 2. slime_net_v1_set_signal_wake_fd genuinely wakes slime_net_v1_wait. */
    slime_net_v1_t *net = NULL;
    assert(slime_net_v1_create_loopback(8u, &net) == SLIME_IO_OK);
    slime_sockaddr_t bind_addr = { { 127, 0, 0, 1 }, 0 };
    slime_sockaddr_t bound = { { 0, 0, 0, 0 }, 0 };
    uint64_t lst = 0;
    assert(slime_net_v1_tcp_listen(net, bind_addr, &lst, &bound) == SLIME_IO_OK);

    int pfd[2];
    assert(pipe(pfd) == 0);
    assert(fcntl(pfd[0], F_SETFL, O_NONBLOCK) == 0);
    assert(fcntl(pfd[1], F_SETFL, O_NONBLOCK) == 0);
    assert(write(pfd[1], "!", 1) == 1);
    slime_net_v1_set_signal_wake_fd(pfd[0]);
    uint32_t kind = 99u;
    uint64_t out_s = 0, ridx[2] = { 0, 0 };
    size_t rcnt = 0;
    uint64_t t0 = mono_ns();
    int rc = slime_net_v1_wait(net, lst, NULL, 0, NULL, t0 + 1000000000ULL, &kind, &out_s, ridx, 2, &rcnt, NULL);
    uint64_t dt_ms = (mono_ns() - t0) / 1000000ULL;
    slime_net_v1_set_signal_wake_fd(-1);
    close(pfd[0]);
    close(pfd[1]);
    (void)slime_net_v1_listener_close(net, lst);
    slime_net_v1_destroy(net);
    printf("SIG_WAKE_WAIT rc=%d kind=%u dt_ms=%llu\n", rc, kind, (unsigned long long)dt_ms);
    /* sig_fired drains the wake fd and wakes slime_net_v1_wait early with SLIME_WAIT_TIME_UP. */
    assert(rc == SLIME_IO_OK && dt_ms < 250ULL && kind == SLIME_WAIT_TIME_UP);

    puts("PASS c01_pr4_review_adversarial");
    return 0;
}
