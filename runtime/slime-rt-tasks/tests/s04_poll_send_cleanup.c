/* TDD proof for S04: slime_chan_poll_send_wait must clean up parked send
 * waiters, free sn->item, and clear task waiting_chan on cancelled (-3) and
 * expired-deadline (-2) paths under ASan+LSan+UBSan+TSan. */
#if defined(__linux__) && !defined(_GNU_SOURCE)
#define _GNU_SOURCE
#endif
#if defined(__APPLE__) && !defined(_DARWIN_C_SOURCE)
#define _DARWIN_C_SOURCE
#endif
#include "../slime_tasks.c"
#include <assert.h>
#include <stdio.h>

static slime_task_poll_t idle_step(slime_task_frame_t *frame, void *arg) {
    (void)frame;
    (void)arg;
    return SLIME_POLL_PENDING;
}

static void assert_wait_cleared(slime_task_pool_t *pool, slime_task_id_t tid) {
    st_mutex_lock(&pool->mu);
    st_task_entry_t *e = slot_get_locked(pool, tid);
    assert(e != NULL);
    assert(e->waiting_chan == NULL);
    st_mutex_unlock(&pool->mu);
}

static void test_bounded_cancel_and_expiry(void) {
    slime_task_pool_t *pool = slime_task_pool_create(0, NULL, NULL);
    slime_task_scope_t *sc = slime_task_scope_create(pool);
    slime_chan_t *ch = slime_chan_create(pool, 1, sizeof(uint64_t), "s04_bnd");
    uint64_t seed = 999u, v1 = 101u, v2 = 202u, rej = 0u, out = 0u;
    assert(slime_chan_try_send(ch, &seed) == 1);

    slime_task_id_t t1 = slime_task_scope_spawn(sc, 0, "t1", idle_step, NULL);
    slime_task_id_t t2 = slime_task_scope_spawn(sc, 0, "t2", idle_step, NULL);
    assert(t1 && t2);

    /* Cancel after park on bounded channel. */
    assert(slime_chan_poll_send_wait(ch, t1, &v1, false, 0, 0, false, NULL) == 0);
    assert(slime_chan_waiter_count(ch) == 1u);
    assert(slime_chan_poll_send_wait(ch, t1, &v1, false, 0, 0, true, &rej) == -3);
    assert(rej == v1);
    assert(slime_chan_waiter_count(ch) == 0u);
    assert(ch->sw_len == 0u && ch->sw_heap_len == 0u);
    assert_wait_cleared(pool, t1);

    /* Deadline expiry after park on bounded channel. */
    rej = 0u;
    assert(slime_chan_poll_send_wait(ch, t2, &v2, true, 100u, 10u, false, NULL) == 0);
    assert(slime_chan_waiter_count(ch) == 1u && ch->sw_heap_len == 1u);
    assert(slime_chan_poll_send_wait(ch, t2, &v2, true, 100u, 100u, false, &rej) == -2);
    assert(rej == v2);
    assert(slime_chan_waiter_count(ch) == 0u);
    assert(ch->sw_len == 0u && ch->sw_heap_len == 0u);
    assert_wait_cleared(pool, t2);

    /* Drain seed and prove neither cancelled nor expired value arrives as a ghost send. */
    assert(slime_chan_recv_state(ch, &out) == 1 && out == seed);
    assert(slime_chan_recv_state(ch, &out) == 0);

    slime_task_scope_cancel_all(sc);
    assert(slime_task_scope_join_all(sc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    slime_chan_destroy(ch);
    slime_task_scope_destroy(sc);
    slime_task_pool_destroy(pool);
}

static void test_rendezvous_and_fifo_survival(void) {
    slime_task_pool_t *pool = slime_task_pool_create(0, NULL, NULL);
    slime_task_scope_t *sc = slime_task_scope_create(pool);
    slime_chan_t *rdv = slime_chan_create_rendezvous(pool, sizeof(uint64_t), "s04_rdv");
    slime_task_id_t tA = slime_task_scope_spawn(sc, 0, "tA", idle_step, NULL);
    slime_task_id_t tB = slime_task_scope_spawn(sc, 0, "tB", idle_step, NULL);
    slime_task_id_t tC = slime_task_scope_spawn(sc, 0, "tC", idle_step, NULL);
    slime_task_id_t tR = slime_task_scope_spawn(sc, 0, "tR", idle_step, NULL);
    uint64_t vA = 11u, vB = 22u, vC = 33u, vX = 44u, rej = 0u, out = 0u;

    assert(slime_chan_poll_send_wait(rdv, tA, &vA, true, 50u, 10u, false, NULL) == 0);
    assert(slime_chan_poll_send_wait(rdv, tB, &vB, false, 0u, 0u, false, NULL) == 0);
    assert(slime_chan_poll_send_wait(rdv, tC, &vC, true, 500u, 10u, false, NULL) == 0);
    assert(rdv->sw_len == 3u && rdv->sw_heap_len == 2u);

    /* Cancel middle waiter, expire first waiter, keep last waiter intact. */
    assert(slime_chan_poll_send_wait(rdv, tB, &vB, false, 0u, 0u, true, &rej) == -3 && rej == vB);
    assert_wait_cleared(pool, tB);
    assert(slime_chan_poll_send_wait(rdv, tA, &vA, true, 50u, 50u, false, &rej) == -2 && rej == vA);
    assert_wait_cleared(pool, tA);
    assert(rdv->sw_len == 1u && rdv->sw_heap_len == 1u);

    assert(slime_chan_recv_state(rdv, &out) == 1 && out == vC);
    assert(slime_chan_take_send_wait_result(rdv, tC, NULL) == 1);
    assert(rdv->sw_len == 0u && rdv->sw_heap_len == 0u);
    assert(slime_chan_recv_state(rdv, &out) == 0);

    /* Cancel when a receiver is already waiting must not deliver to receiver. */
    assert(slime_chan_poll_recv_wait(rdv, tR, false, 0u, 0u, false, &out) == 0);
    assert(slime_chan_poll_send_wait(rdv, tA, &vX, false, 0u, 0u, true, &rej) == -3 && rej == vX);
    assert(rdv->rw_len == 1u && rdv->sent_total == 1u);
    assert(!slime_chan_cancel_recv_waiter(rdv, tR, &out));
    assert_wait_cleared(pool, tR);

    slime_task_scope_cancel_all(sc);
    assert(slime_task_scope_join_all(sc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    slime_chan_destroy(rdv);
    slime_task_scope_destroy(sc);
    slime_task_pool_destroy(pool);
}

typedef struct {
    slime_chan_t *ch;
    slime_task_id_t tid;
    uint64_t val;
    _Atomic uint64_t *good_sent;
} race_arg_t;

static void *sender_thread(void *p) {
    race_arg_t *a = (race_arg_t *)p;
    for (uint64_t i = 0; i < 400u; i++) {
        uint64_t v = a->val + i, rej = 0u;
        int rc = slime_chan_poll_send_wait(a->ch, a->tid, &v, true, i + 10u, i, false, &rej);
        if (rc == 0) {
            int r2 = slime_chan_poll_send_wait(a->ch, a->tid, &v, true, i + 10u, (i & 1u) ? i + 10u : i, (i & 1u) == 0u, &rej);
            if (r2 == 1) atomic_fetch_add(a->good_sent, 1u);
            else if (r2 == 0) {
                int tr = slime_chan_take_send_wait_result(a->ch, a->tid, &rej);
                if (tr == 1) atomic_fetch_add(a->good_sent, 1u);
            }
        } else if (rc == 1) {
            atomic_fetch_add(a->good_sent, 1u);
        }
    }
    return NULL;
}

static void *drainer_thread(void *p) {
    slime_chan_t *ch = (slime_chan_t *)p;
    uint64_t out = 0u;
    for (int i = 0; i < 2000; i++) {
        (void)slime_chan_recv_state(ch, &out);
        (void)slime_chan_expire_waiters(ch, (uint64_t)i);
    }
    return NULL;
}

static void test_tsan_race_cleanup(void) {
    slime_task_pool_t *pool = slime_task_pool_create(0, NULL, NULL);
    slime_task_scope_t *sc = slime_task_scope_create(pool);
    slime_chan_t *ch = slime_chan_create(pool, 1, sizeof(uint64_t), "s04_race");
    _Atomic uint64_t good_sent = 0u;
    race_arg_t args[3];
    pthread_t th[4];
    for (int i = 0; i < 3; i++) {
        args[i].ch = ch;
        args[i].tid = slime_task_scope_spawn(sc, 0, "r", idle_step, NULL);
        args[i].val = (uint64_t)(i + 1) * 10000u;
        args[i].good_sent = &good_sent;
        assert(pthread_create(&th[i], NULL, sender_thread, &args[i]) == 0);
    }
    assert(pthread_create(&th[3], NULL, drainer_thread, ch) == 0);
    for (int i = 0; i < 4; i++) assert(pthread_join(th[i], NULL) == 0);
    uint64_t out = 0u;
    while (slime_chan_recv_state(ch, &out) == 1) {}
    assert(ch->sw_len == 0u && ch->sw_heap_len == 0u);
    slime_task_scope_cancel_all(sc);
    assert(slime_task_scope_join_all(sc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    slime_chan_destroy(ch);
    slime_task_scope_destroy(sc);
    slime_task_pool_destroy(pool);
}

int main(void) {
    test_bounded_cancel_and_expiry();
    test_rendezvous_and_fifo_survival();
    test_tsan_race_cleanup();
    printf("S04_POLL_SEND_CLEANUP_PASS\n");
    return 0;
}
