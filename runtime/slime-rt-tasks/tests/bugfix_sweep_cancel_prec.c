/* Independent review tests for send_wait and recv_wait cancellation precedence. */
#include "../slime_tasks.h"
#include <assert.h>
#include <stdio.h>

typedef struct {
    slime_chan_t *gate;
    slime_chan_t *closed_ch;
    slime_chan_t *open_buf;
    slime_chan_t *rdv;
    slime_chan_t *full_cancel;
    slime_chan_t *full_close;
    slime_chan_t *rdv_recv;
    slime_chan_t *rdv_send;
} ctx_t;

static slime_task_poll_t peer_recv(slime_task_frame_t *frame, void *arg) {
    (void)frame;
    slime_chan_t *ch = arg;
    int got = 0;
    /* Wait indefinitely; cancelled after test finishes. */
    int rc = slime_chan_recv_wait_blocking(ch, UINT64_MAX, &got);
    assert(rc == -3);
    return SLIME_POLL_CANCELLED;
}

static slime_task_poll_t peer_send(slime_task_frame_t *frame, void *arg) {
    (void)frame;
    slime_chan_t *ch = arg;
    int item = 55;
    int rc = slime_chan_send_wait_blocking(ch, &item, UINT64_MAX, NULL);
    assert(rc == 1);
    return SLIME_POLL_COMPLETED;
}

static slime_task_poll_t main_cancel_probe(slime_task_frame_t *frame, void *arg) {
    ctx_t *c = arg;
    int got = 0;
    assert(slime_chan_recv_wait_blocking(c->gate, UINT64_MAX, &got) == -3);
    assert(frame->cancelled);

    /* send_wait checks cancelled BEFORE closed, capacity, rendezvous receiver, and deadline. */
    int item = 91, rej = 0;
    assert(slime_chan_send_wait_blocking(c->closed_ch, &item, UINT64_MAX, &rej) == -3 && rej == 91);
    rej = 0;
    assert(slime_chan_send_wait_blocking(c->open_buf, &item, UINT64_MAX, &rej) == -3 && rej == 91);
    rej = 0;
    assert(slime_chan_send_wait_blocking(c->rdv_recv, &item, UINT64_MAX, &rej) == -3 && rej == 91);
    rej = 0;
    assert(slime_chan_send_wait_blocking(c->open_buf, &item, 0, &rej) == -3 && rej == 91);

    /* recv_wait checks readiness and closed BEFORE cancelled, and cancelled BEFORE deadline. */
    assert(slime_chan_recv_wait_blocking(c->closed_ch, UINT64_MAX, &got) == -1);
    assert(slime_chan_recv_wait_blocking(c->closed_ch, 0, &got) == -1);
    assert(slime_chan_try_send_owned(c->open_buf, &item, NULL) == 1);
    got = 0;
    assert(slime_chan_recv_wait_blocking(c->open_buf, UINT64_MAX, &got) == 1 && got == 91);
    got = 0;
    assert(slime_chan_recv_wait_blocking(c->rdv_send, UINT64_MAX, &got) == 1 && got == 55);
    assert(slime_chan_recv_wait_blocking(c->gate, 0, &got) == -3);
    return SLIME_POLL_CANCELLED;
}

static slime_task_poll_t parked_send_cancel(slime_task_frame_t *frame, void *arg) {
    (void)frame;
    slime_chan_t *ch = arg;
    int item = 33, rej = 0;
    int rc = slime_chan_send_wait_blocking(ch, &item, UINT64_MAX, &rej);
    assert(rc == -3 && rej == 33);
    return SLIME_POLL_CANCELLED;
}

static slime_task_poll_t parked_send_close_first(slime_task_frame_t *frame, void *arg) {
    (void)frame;
    slime_chan_t *ch = arg;
    int item = 44, rej = 0;
    int rc = slime_chan_send_wait_blocking(ch, &item, UINT64_MAX, &rej);
    assert(rc == -1 && rej == 44);
    return SLIME_POLL_COMPLETED;
}

int main(void) {
    slime_task_pool_t *pool = slime_task_pool_create(0, NULL, NULL);
    assert(pool);

    /* Case 1: unparked cancelled fiber precedence checks. */
    slime_task_scope_t *s_main = slime_task_scope_create(pool);
    slime_task_scope_t *s_peers = slime_task_scope_create(pool);
    ctx_t c = {
        slime_chan_create_rendezvous(pool, sizeof(int), "gate"),
        slime_chan_create(pool, 1, sizeof(int), "closed"),
        slime_chan_create(pool, 1, sizeof(int), "open"),
        slime_chan_create_rendezvous(pool, sizeof(int), "rdv"),
        slime_chan_create(pool, 1, sizeof(int), "full-cancel"),
        slime_chan_create(pool, 1, sizeof(int), "full-close"),
        slime_chan_create_rendezvous(pool, sizeof(int), "rdv-recv"),
        slime_chan_create_rendezvous(pool, sizeof(int), "rdv-send"),
    };
    assert(s_main && s_peers && c.gate && c.closed_ch && c.open_buf && c.rdv &&
           c.full_cancel && c.full_close && c.rdv_recv && c.rdv_send);
    slime_chan_close(c.closed_ch, 0);

    slime_task_id_t pr = slime_task_scope_spawn_fiber(s_peers, 0, "pr", peer_recv, c.rdv_recv);
    slime_task_id_t ps = slime_task_scope_spawn_fiber(s_peers, 0, "ps", peer_send, c.rdv_send);
    assert(pr && ps);
    assert(slime_task_pool_step_specific(pool, pr));
    assert(slime_task_pool_step_specific(pool, ps));

    slime_task_id_t tm = slime_task_scope_spawn_fiber(s_main, 0, "main", main_cancel_probe, &c);
    assert(tm && slime_task_pool_step_specific(pool, tm));
    slime_task_scope_cancel_all(s_main);
    assert(slime_task_scope_join_all(s_main, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    slime_task_scope_cancel_all(s_peers);
    assert(slime_task_scope_join_all(s_peers, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    slime_task_scope_destroy(s_main);
    slime_task_scope_destroy(s_peers);

    /* Case 2: parked sender cancelled while channel stays open -> -3. */
    int fill = 1;
    assert(slime_chan_try_send_owned(c.full_cancel, &fill, NULL) == 1);
    slime_task_scope_t *s_sc = slime_task_scope_create(pool);
    slime_task_id_t tsc = slime_task_scope_spawn_fiber(s_sc, 0, "sc", parked_send_cancel, c.full_cancel);
    assert(tsc && slime_task_pool_step_specific(pool, tsc));
    slime_task_scope_cancel_all(s_sc);
    assert(slime_task_scope_join_all(s_sc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    slime_task_scope_destroy(s_sc);

    /* Case 3: parked sender whose channel closes before cancellation -> -1 (committed closed_wake). */
    assert(slime_chan_try_send_owned(c.full_close, &fill, NULL) == 1);
    slime_task_scope_t *s_cl = slime_task_scope_create(pool);
    slime_task_id_t tcl = slime_task_scope_spawn_fiber(s_cl, 0, "cl", parked_send_close_first, c.full_close);
    assert(tcl && slime_task_pool_step_specific(pool, tcl));
    slime_chan_close(c.full_close, 0);
    assert(slime_task_scope_join_all(s_cl, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    slime_task_scope_destroy(s_cl);

    slime_chan_destroy(c.rdv_send);
    slime_chan_destroy(c.rdv_recv);
    slime_chan_destroy(c.full_close);
    slime_chan_destroy(c.full_cancel);
    slime_chan_destroy(c.rdv);
    slime_chan_destroy(c.open_buf);
    slime_chan_destroy(c.closed_ch);
    slime_chan_destroy(c.gate);
    slime_task_pool_destroy(pool);
    puts("PASS bugfix_sweep_cancel_prec");
    return 0;
}
