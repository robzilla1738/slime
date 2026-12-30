/* S03 baseline proof: blk_send_head and blk_recv_head cancellation precedence (#199). */
#include "../slime_tasks.h"

#include <assert.h>
#include <stdatomic.h>
#include <stdio.h>

typedef struct {
    slime_chan_t *ch;
    int value;
    int rc;
    int rejected;
} chan_op_t;

static slime_task_poll_t fiber_recv(slime_task_frame_t *frame, void *arg) {
    chan_op_t *op = (chan_op_t *)arg;
    op->rc = slime_chan_recv_wait_blocking(op->ch, UINT64_MAX, &op->value);
    return frame->cancelled ? SLIME_POLL_CANCELLED : SLIME_POLL_COMPLETED;
}

static slime_task_poll_t fiber_send(slime_task_frame_t *frame, void *arg) {
    chan_op_t *op = (chan_op_t *)arg;
    op->rc = slime_chan_send_wait_blocking(op->ch, &op->value, UINT64_MAX, &op->rejected);
    return frame->cancelled ? SLIME_POLL_CANCELLED : SLIME_POLL_COMPLETED;
}

/* Passing control: uncancelled rendezvous handoff succeeds. */
static void control_live_handoff(slime_task_pool_t *pool) {
    slime_chan_t *ch = slime_chan_create_rendezvous(pool, sizeof(int), "ctrl");
    slime_task_scope_t *scope = slime_task_scope_create(pool);
    chan_op_t recv_op = { .ch = ch, .value = 0, .rc = 99 };
    chan_op_t send_op = { .ch = ch, .value = 42, .rc = 99 };
    slime_task_id_t r = slime_task_scope_spawn_fiber(scope, 0, "r", fiber_recv, &recv_op);
    assert(r && slime_task_pool_step_specific(pool, r));
    slime_task_id_t s = slime_task_scope_spawn_fiber(scope, 0, "s", fiber_send, &send_op);
    assert(s && slime_task_pool_step_specific(pool, s));
    assert(slime_task_pool_step_specific(pool, r));
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(recv_op.rc == 1 && recv_op.value == 42);
    assert(send_op.rc == 1);
    slime_task_scope_destroy(scope);
    slime_chan_destroy(ch);
}

/* send_wait checks cancelled FIRST (#199): a cancelled parked fiber sender must
 * be skipped by recv_state and return -3 with its payload preserved. */
static int test_blk_send_skip_cancelled(slime_task_pool_t *pool) {
    slime_chan_t *ch = slime_chan_create_rendezvous(pool, sizeof(int), "blk_send_rdv");
    slime_task_scope_t *s_cancel = slime_task_scope_create(pool);
    chan_op_t s1 = { .ch = ch, .value = 77, .rc = 99, .rejected = -1 };
    slime_task_id_t tid1 = slime_task_scope_spawn_fiber(s_cancel, 0, "s1", fiber_send, &s1);
    assert(tid1 && slime_task_pool_step_specific(pool, tid1));

    slime_task_scope_cancel_all(s_cancel);
    /* Receiver arrives after s1 was cancelled, before s1 resumes. */
    int got = 0;
    int rrc = slime_chan_recv_state(ch, &got);
    assert(slime_task_scope_join_all(s_cancel, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    slime_task_scope_destroy(s_cancel);
    slime_chan_destroy(ch);

    if (rrc != 0 || s1.rc != -3 || s1.rejected != 77) {
        fprintf(stderr, "FAIL blk_send_head cancelled sender accepted: rrc=%d got=%d s1.rc=%d rej=%d\n",
                rrc, got, s1.rc, s1.rejected);
        return 1;
    }
    return 0;
}

/* A cancelled parked fiber receiver on blk_recv_head must be skipped so a live
 * sibling behind it receives the rendezvous item (while the cancelled waiter
 * returns -3). */
static int test_blk_recv_skip_cancelled(slime_task_pool_t *pool) {
    slime_chan_t *ch = slime_chan_create_rendezvous(pool, sizeof(int), "blk_recv_rdv");
    slime_task_scope_t *s_cancel = slime_task_scope_create(pool);
    slime_task_scope_t *s_live = slime_task_scope_create(pool);
    chan_op_t r1 = { .ch = ch, .value = 0, .rc = 99 };
    chan_op_t r2 = { .ch = ch, .value = 0, .rc = 99 };

    slime_task_id_t tid1 = slime_task_scope_spawn_fiber(s_cancel, 0, "r1", fiber_recv, &r1);
    assert(tid1 && slime_task_pool_step_specific(pool, tid1));
    slime_task_id_t tid2 = slime_task_scope_spawn_fiber(s_live, 0, "r2", fiber_recv, &r2);
    assert(tid2 && slime_task_pool_step_specific(pool, tid2));

    slime_task_scope_cancel_all(s_cancel);
    int item = 123;
    int src = slime_chan_try_send(ch, &item);
    /* Step both waiters to completion. */
    (void)slime_task_pool_step_specific(pool, tid1);
    (void)slime_task_pool_step_specific(pool, tid2);
    slime_task_scope_cancel_all(s_live);
    assert(slime_task_scope_join_all(s_cancel, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(slime_task_scope_join_all(s_live, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    slime_task_scope_destroy(s_cancel);
    slime_task_scope_destroy(s_live);
    slime_chan_destroy(ch);

    if (src != 1 || r1.rc != -3 || r2.rc != 1 || r2.value != 123) {
        fprintf(stderr, "FAIL blk_recv_head cancelled receiver not skipped: src=%d r1=(%d,%d) r2=(%d,%d)\n",
                src, r1.rc, r1.value, r2.rc, r2.value);
        return 1;
    }
    return 0;
}

/* Buffered channel variant: cancelled r1 on blk_recv_head must be skipped by
 * try_send so live r2 receives item directly, not cancelled r1. */
static int test_blk_recv_buf_skip_cancelled(slime_task_pool_t *pool) {
    slime_chan_t *ch = slime_chan_create(pool, 1, sizeof(int), "blk_recv_buf");
    slime_task_scope_t *s_cancel = slime_task_scope_create(pool);
    slime_task_scope_t *s_live = slime_task_scope_create(pool);
    chan_op_t r1 = { .ch = ch, .value = 0, .rc = 99 };
    chan_op_t r2 = { .ch = ch, .value = 0, .rc = 99 };

    slime_task_id_t tid1 = slime_task_scope_spawn_fiber(s_cancel, 0, "r1", fiber_recv, &r1);
    assert(tid1 && slime_task_pool_step_specific(pool, tid1));
    slime_task_id_t tid2 = slime_task_scope_spawn_fiber(s_live, 0, "r2", fiber_recv, &r2);
    assert(tid2 && slime_task_pool_step_specific(pool, tid2));

    slime_task_scope_cancel_all(s_cancel);
    int item = 456;
    int src = slime_chan_try_send(ch, &item);
    (void)slime_task_pool_step_specific(pool, tid1);
    (void)slime_task_pool_step_specific(pool, tid2);
    slime_task_scope_cancel_all(s_live);
    assert(slime_task_scope_join_all(s_cancel, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(slime_task_scope_join_all(s_live, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    slime_task_scope_destroy(s_cancel);
    slime_task_scope_destroy(s_live);
    slime_chan_destroy(ch);

    if (src != 1 || r1.rc != -3 || r2.rc != 1 || r2.value != 456) {
        fprintf(stderr, "FAIL blk_recv_head (buffered) cancelled receiver not skipped: src=%d r1=(%d,%d) r2=(%d,%d)\n",
                src, r1.rc, r1.value, r2.rc, r2.value);
        return 1;
    }
    return 0;
}

/* #199: recv_wait checks readiness/closed BEFORE cancelled. A cancelled parked
 * rendezvous receiver that wakes while a sender is parked on blk_send_head must
 * retry and receive the item (rc == 1) rather than returning -3. */
static int test_blk_recv_cancelled_with_parked_sender(slime_task_pool_t *pool) {
    slime_chan_t *ch = slime_chan_create_rendezvous(pool, sizeof(int), "blk_recv_rdv_send");
    slime_task_scope_t *s_recv = slime_task_scope_create(pool);
    slime_task_scope_t *s_send = slime_task_scope_create(pool);
    chan_op_t r1 = { .ch = ch, .value = 0, .rc = 99 };
    chan_op_t s1 = { .ch = ch, .value = 789, .rc = 99, .rejected = -1 };

    slime_task_id_t tr = slime_task_scope_spawn_fiber(s_recv, 0, "r1", fiber_recv, &r1);
    assert(tr && slime_task_pool_step_specific(pool, tr));
    slime_task_scope_cancel_all(s_recv);
    slime_task_id_t ts = slime_task_scope_spawn_fiber(s_send, 0, "s1", fiber_send, &s1);
    assert(ts && slime_task_pool_step_specific(pool, ts));
    (void)slime_task_pool_step_specific(pool, tr);
    (void)slime_task_pool_step_specific(pool, ts);
    assert(slime_task_scope_join_all(s_recv, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(slime_task_scope_join_all(s_send, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    slime_task_scope_destroy(s_recv);
    slime_task_scope_destroy(s_send);
    slime_chan_destroy(ch);

    if (r1.rc != 1 || r1.value != 789 || s1.rc != 1) {
        fprintf(stderr, "FAIL blk_recv cancelled with parked sender: r1=(%d,%d) s1=%d\n",
                r1.rc, r1.value, s1.rc);
        return 1;
    }
    return 0;
}

int main(void) {
    slime_task_pool_t *pool = slime_task_pool_create(0, NULL, NULL);
    assert(pool);
    control_live_handoff(pool);
    int failed = 0;
    failed |= test_blk_send_skip_cancelled(pool);
    failed |= test_blk_recv_skip_cancelled(pool);
    failed |= test_blk_recv_buf_skip_cancelled(pool);
    failed |= test_blk_recv_cancelled_with_parked_sender(pool);
    slime_task_pool_destroy(pool);
    if (failed) return 1;
    puts("PASS s03_cancel_blk_waiters");
    return 0;
}
