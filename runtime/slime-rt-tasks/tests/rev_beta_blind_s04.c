#define _POSIX_C_SOURCE 200809L
#include "slime_tasks.h"

#include <assert.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>

static uint64_t test_now_ns(void) {
    struct timespec ts;
    assert(clock_gettime(CLOCK_MONOTONIC, &ts) == 0);
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}

typedef struct {
    slime_chan_t *ch;
    atomic_int done;
} stress_ctx_t;

static void *sender_thread(void *arg) {
    stress_ctx_t *ctx = (stress_ctx_t *)arg;
    for (uint64_t i = 1; i <= 300; i++) {
        uint64_t val = 1000 + i;
        uint64_t rej = 0;
        uint64_t base = test_now_ns();
        uint64_t dl = base + 60000000000ULL + i;
        /* Park with a far-future deadline so background timer does not fire prematurely. */
        int rc = slime_chan_poll_send_wait(ctx->ch, 101u, &val, true, dl, base, false, &rej);
        if (rc == 0) {
            if ((i & 1u) == 0u) {
                /* Cancel while parked in sw_map + sw_heap. */
                rej = 0;
                int rc2 = slime_chan_poll_send_wait(ctx->ch, 101u, &val, true, dl, base + 10u, true, &rej);
                assert(rc2 == -3 && rej == val);
                (void)slime_chan_take_send_wait_result(ctx->ch, 101u, &rej);
            } else {
                /* Expire while parked in sw_map + sw_heap (receiver may win the slot first). */
                rej = 0;
                int rc2 = slime_chan_poll_send_wait(ctx->ch, 101u, &val, true, dl, dl, false, &rej);
                assert((rc2 == -2 && rej == val) || rc2 == 1);
                if (rc2 == 1) (void)slime_chan_take_send_wait_result(ctx->ch, 101u, &rej);
            }
        } else {
            assert(rc == 1);
        }
    }
    atomic_store(&ctx->done, 1);
    return NULL;
}

static void *receiver_thread(void *arg) {
    stress_ctx_t *ctx = (stress_ctx_t *)arg;
    while (!atomic_load(&ctx->done)) {
        uint64_t out = 0;
        (void)slime_chan_try_recv(ctx->ch, &out);
    }
    return NULL;
}

int main(void) {
    slime_task_pool_t *pool = slime_task_pool_create(1, NULL, NULL);
    assert(pool != NULL);
    slime_chan_t *ch = slime_chan_create(pool, 1u, sizeof(uint64_t), "blind");
    assert(ch != NULL);

    /* Fill bounded channel (cap=1). */
    uint64_t seed = 42, item = 77, rej = 0, out = 0;
    assert(slime_chan_try_send(ch, &seed) == 1);

    uint64_t now = test_now_ns();
    uint64_t far_dl = now + 60000000000ULL;

    /* Case 1: park with deadline, then cancel; must unlink sw_map/sw_heap/item & clear wait. */
    assert(slime_chan_poll_send_wait(ch, 11u, &item, true, far_dl, now, false, &rej) == 0);
    assert(slime_chan_waiter_count(ch) == 1u);
    rej = 0;
    assert(slime_chan_poll_send_wait(ch, 11u, &item, true, far_dl, now + 10u, true, &rej) == -3);
    assert(rej == 77u);
    assert(slime_chan_waiter_count(ch) == 0u);
    assert(slime_chan_expire_waiters(ch, far_dl + 1000u) == 0u);

    /* Case 2: park with deadline, then expire; must unlink & not leave stale heap entry. */
    item = 88;
    rej = 0;
    assert(slime_chan_poll_send_wait(ch, 12u, &item, true, far_dl, now, false, &rej) == 0);
    assert(slime_chan_waiter_count(ch) == 1u);
    assert(slime_chan_poll_send_wait(ch, 12u, &item, true, far_dl, far_dl, false, &rej) == -2);
    assert(rej == 88u);
    assert(slime_chan_waiter_count(ch) == 0u);
    assert(slime_chan_expire_waiters(ch, far_dl + 1000u) == 0u);

    /* Case 3: concurrent cancel/expire stress under TSan + ASan/LSan. */
    stress_ctx_t ctx = {.ch = ch, .done = 0};
    pthread_t ts, tr;
    assert(pthread_create(&ts, NULL, sender_thread, &ctx) == 0);
    assert(pthread_create(&tr, NULL, receiver_thread, &ctx) == 0);
    pthread_join(ts, NULL);
    pthread_join(tr, NULL);
    while (slime_chan_take_send_wait_result(ch, 101u, &rej) != 0) {}
    slime_chan_stats_t cst;
    slime_chan_get_stats(ch, &cst);
    assert(cst.send_waiters == 0u && cst.recv_waiters == 0u);
    assert(slime_chan_waiter_count(ch) == 0u);
    while (slime_chan_try_recv(ch, &out) == 1) {}

    /* Case 4: channel still delivers cleanly after stress. */
    uint64_t final_in = 999, final_out = 0;
    assert(slime_chan_try_send(ch, &final_in) == 1);
    assert(slime_chan_try_recv(ch, &final_out) == 1);
    assert(final_out == 999u);

    /* Case 5: deadlock detector reports no phantom wait edges. */
    slime_deadlock_report_t dl;
    assert(!slime_task_pool_detect_deadlock(pool, &dl));

    slime_chan_destroy(ch);
    slime_task_pool_destroy(pool);
    puts("REV_BETA_BLIND_S04_OK");
    return 0;
}
