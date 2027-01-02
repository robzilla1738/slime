/* Independent adversarial C test for S04 native compact coroutine runtime APIs:
 * - slime_chan_poll_select / slime_chan_select_disarm (duplicates, NULLs, closed,
 *   unbuffered cap==0 senders, 16 simultaneous waiters, concurrent close/send/timeout/cancel)
 * - slime_task_scope_poll_join (3-level nested cancel drain, trap propagation,
 *   slime_task_scope_create_closed(NULL) pool inheritance)
 * - slime_task_scope_spawn_guarded (discard once on pre-start cancel, never after start,
 *   returns 0 without running discard when scope is already cancelled)
 */
#include <assert.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "slime_tasks.h"

/* ---------- Test 1: duplicate channels, NULLs, closed, empty, unbuffered ---------- */
typedef struct {
    slime_chan_t *chans[4];
    int count;
    bool has_dl;
    uint64_t dl_ns;
    int result;
    int polls;
    atomic_int *done_flag;
} sel_ctx_t;

static slime_task_poll_t sel_step(slime_task_frame_t *f, void *ctx_v) {
    sel_ctx_t *ctx = (sel_ctx_t *)ctx_v;
    ctx->polls++;
    int rc = slime_chan_poll_select(
        ctx->chans, (size_t)ctx->count, f->id,
        ctx->has_dl, ctx->dl_ns, slime_monotonic_now_ns(),
        atomic_load(&f->cancelled) != 0);
    if (rc == SLIME_CHAN_PENDING) {
        return SLIME_POLL_PENDING;
    }
    ctx->result = rc;
    if (ctx->done_flag) {
        atomic_fetch_add(ctx->done_flag, 1);
    }
    return SLIME_POLL_COMPLETED;
}

static void sel_oc(slime_task_frame_t *f, uint32_t slot, void *ctx_v) {
    (void)slot;
    sel_ctx_t *ctx = (sel_ctx_t *)ctx_v;
    slime_chan_select_disarm(ctx->chans, (size_t)ctx->count, f->id);
}

static slime_task_poll_t sel_oc_step(slime_task_frame_t *f, void *ctx_v) {
    sel_ctx_t *ctx = (sel_ctx_t *)ctx_v;
    if (ctx->polls == 0) {
        (void)slime_frame_register_on_cancel(f, 1, "sel_oc", sel_oc, ctx);
    }
    return sel_step(f, ctx_v);
}

static void test_select_duplicates_nulls_and_closed(void) {
    slime_task_pool_t *pool = slime_task_pool_create(4, NULL, NULL);
    assert(pool);
    slime_chan_t *c0 = slime_chan_create(pool, 2, sizeof(uint64_t), "c0");
    slime_chan_t *c1 = slime_chan_create(pool, 2, sizeof(uint64_t), "c1");
    assert(c0 && c1);

    /* Direct API edge cases: count=0, NULL array, cancelled, all-NULL. */
    slime_chan_t *only_null[2] = {NULL, NULL};
    assert(slime_chan_poll_select(NULL, 0, 1, false, 0, 0, false) == -1);
    assert(slime_chan_poll_select(only_null, 2, 1, false, 0, 0, false) == -1);
    assert(slime_chan_poll_select(only_null, 2, 1, false, 0, 0, true) == -3);

    /* Ready channel wins even when deadline has already passed. */
    uint64_t item = 77;
    assert(slime_chan_try_send(c1, &item) == 1);
    slime_chan_t *pair[2] = {c0, c1};
    assert(slime_chan_poll_select(pair, 2, 99, true, 10, 20, false) == 1);
    slime_chan_select_disarm(pair, 2, 99);
    uint64_t out = 0;
    assert(slime_chan_try_recv(c1, &out) == 1 && out == 77);

    /* Duplicate channels in one select: [c0, c0, NULL, c0] woken by close. */
    slime_task_scope_t *sc = slime_task_scope_create(pool);
    atomic_int done = 0;
    sel_ctx_t ctx = {
        .chans = {c0, c0, NULL, c0},
        .count = 4,
        .has_dl = false,
        .dl_ns = 0,
        .result = -99,
        .polls = 0,
        .done_flag = &done,
    };
    assert(slime_task_scope_spawn(sc, 0, "sel_dup", sel_oc_step, &ctx) != 0);
    uint64_t t0 = slime_monotonic_now_ns();
    while (slime_monotonic_now_ns() - t0 < 2000000ULL) {}
    slime_chan_close(c0, 0);
    slime_task_id_t tt = 0;
    const char *tm = NULL;
    assert(slime_task_scope_join_all(sc, &tt, &tm, NULL) == SLIME_SCOPE_OK);
    assert(ctx.result == 0 && atomic_load(&done) == 1);

    slime_task_scope_destroy(sc);
    slime_chan_destroy(c0);
    slime_chan_destroy(c1);
    slime_task_pool_destroy(pool);
    printf("PASS test_select_duplicates_nulls_and_closed\n");
}

/* ---------- Test 2: 16 simultaneous waiters racing send/close/timeout/cancel ---------- */
typedef struct {
    slime_chan_t *chan;
    uint64_t val;
    int started;
    int rc;
} rz_send_ctx_t;

static slime_task_poll_t rz_send_step(slime_task_frame_t *f, void *ctx_v) {
    rz_send_ctx_t *s = (rz_send_ctx_t *)ctx_v;
    if (!s->started) {
        s->started = 1;
        int rc = slime_chan_poll_send_wait(
            s->chan, f->id, &s->val, false, 0, 0, false, NULL);
        if (rc == 0) return SLIME_POLL_PENDING;
        s->rc = rc;
        return SLIME_POLL_COMPLETED;
    }
    s->rc = slime_chan_take_send_wait_result(s->chan, f->id, NULL);
    return SLIME_POLL_COMPLETED;
}

static void test_select_16_waiters_and_unbuffered(void) {
    slime_task_pool_t *pool = slime_task_pool_create(4, NULL, NULL);
    assert(pool);

    /* Part A: 16 waiters on same buffered channel woken by close (some with 15 ms deadline). */
    slime_chan_t *shared = slime_chan_create(pool, 4, sizeof(uint64_t), "shared");
    slime_chan_t *other = slime_chan_create(pool, 4, sizeof(uint64_t), "other");
    slime_task_scope_t *sc = slime_task_scope_create(pool);
    atomic_int done = 0;
    sel_ctx_t ctxs[16];
    memset(ctxs, 0, sizeof(ctxs));
    for (int i = 0; i < 16; i++) {
        ctxs[i].chans[0] = other;
        ctxs[i].chans[1] = shared;
        ctxs[i].chans[2] = other;
        ctxs[i].count = 3;
        ctxs[i].has_dl = (i % 4 == 0);
        ctxs[i].dl_ns = slime_monotonic_now_ns() + 15000000ULL;
        ctxs[i].result = -99;
        ctxs[i].done_flag = &done;
        assert(slime_task_scope_spawn(sc, 0, "sel16", sel_oc_step, &ctxs[i]) != 0);
    }
    uint64_t start = slime_monotonic_now_ns();
    while (slime_monotonic_now_ns() - start < 10000000ULL) {}
    slime_chan_close(shared, 0);
    slime_task_id_t tt = 0;
    const char *tm = NULL;
    assert(slime_task_scope_join_all(sc, &tt, &tm, NULL) == SLIME_SCOPE_OK);
    assert(atomic_load(&done) == 16);
    for (int i = 0; i < 16; i++) {
        assert(ctxs[i].result == 1 || ctxs[i].result == -2);
    }
    slime_task_scope_destroy(sc);
    slime_chan_destroy(shared);
    slime_chan_destroy(other);

    /* Part B: unbuffered cap==0 channel where a live sender task parks in poll_send_wait. */
    slime_chan_t *rz = slime_chan_create_rendezvous(pool, sizeof(uint64_t), "rz");
    slime_task_scope_t *sc2 = slime_task_scope_create(pool);
    slime_task_scope_t *sc2_send = slime_task_scope_create(pool);
    atomic_int sel_done = 0;
    sel_ctx_t rctx = {
        .chans = {rz, NULL, NULL, NULL},
        .count = 1,
        .has_dl = true,
        .dl_ns = slime_monotonic_now_ns() + 2000000000ULL,
        .result = -99,
        .done_flag = &sel_done,
    };
    assert(slime_task_scope_spawn(sc2, 0, "sel_rz", sel_oc_step, &rctx) != 0);
    rz_send_ctx_t sctx = {.chan = rz, .val = 42, .started = 0, .rc = -99};
    assert(slime_task_scope_spawn(sc2_send, 0, "rz_send", rz_send_step, &sctx) != 0);
    slime_task_id_t tt2 = 0;
    const char *tm2 = NULL;
    assert(slime_task_scope_join_all(sc2, &tt2, &tm2, NULL) == SLIME_SCOPE_OK);
    assert(rctx.result == 0 && atomic_load(&sel_done) == 1);
    uint64_t got = 0;
    assert(slime_chan_try_recv(rz, &got) == 1 && got == 42);
    assert(slime_task_scope_join_all(sc2_send, &tt2, &tm2, NULL) == SLIME_SCOPE_OK);
    assert(sctx.rc == 1);
    slime_task_scope_destroy(sc2_send);
    slime_task_scope_destroy(sc2);
    slime_chan_destroy(rz);

    /* Part C: pure cancel while parked in select (disarm callback must clean up). */
    slime_chan_t *idle = slime_chan_create(pool, 1, sizeof(uint64_t), "idle");
    slime_task_scope_t *sc3 = slime_task_scope_create(pool);
    sel_ctx_t cctx = {
        .chans = {idle, idle, NULL, NULL},
        .count = 2,
        .has_dl = false,
        .result = -99,
        .done_flag = NULL,
    };
    assert(slime_task_scope_spawn(sc3, 0, "sel_cancel", sel_oc_step, &cctx) != 0);
    uint64_t c0 = slime_monotonic_now_ns();
    while (slime_monotonic_now_ns() - c0 < 5000000ULL) {}
    slime_task_scope_cancel_all(sc3);
    assert(slime_task_scope_join_all(sc3, &tt2, &tm2, NULL) == SLIME_SCOPE_OK);
    assert(cctx.result == -3 || cctx.result == -99);
    slime_task_scope_destroy(sc3);
    slime_chan_destroy(idle);

    slime_task_pool_destroy(pool);
    printf("PASS test_select_16_waiters_and_unbuffered\n");
}

/* ---------- Test 3: discard vs on_cancel exact-once semantics ---------- */
typedef struct {
    atomic_int discard_calls;
    atomic_int cancel_calls;
    atomic_int step_calls;
    slime_chan_t *block_ch;
} guard_ctx_t;

static void guard_discard(void *ctx_v) {
    guard_ctx_t *g = (guard_ctx_t *)ctx_v;
    atomic_fetch_add(&g->discard_calls, 1);
}

static void guard_oc(slime_task_frame_t *f, uint32_t slot, void *ctx_v) {
    (void)f; (void)slot;
    guard_ctx_t *g = (guard_ctx_t *)ctx_v;
    atomic_fetch_add(&g->cancel_calls, 1);
}

static slime_task_poll_t guard_step(slime_task_frame_t *f, void *ctx_v) {
    guard_ctx_t *g = (guard_ctx_t *)ctx_v;
    if (atomic_fetch_add(&g->step_calls, 1) == 0) {
        (void)slime_frame_register_on_cancel(f, 0, "guard_oc", guard_oc, g);
    }
    slime_chan_t *arr[1] = {g->block_ch};
    int rc = slime_chan_poll_select(
        arr, 1, f->id, false, 0, 0, atomic_load(&f->cancelled) != 0);
    if (rc == SLIME_CHAN_PENDING) return SLIME_POLL_PENDING;
    return (rc == -3) ? SLIME_POLL_CANCELLED : SLIME_POLL_COMPLETED;
}

static void test_guarded_spawn_exact_once(void) {
    slime_task_pool_t *pool = slime_task_pool_create(0, NULL, NULL);
    slime_chan_t *ch = slime_chan_create(pool, 1, sizeof(uint64_t), "gch");
    slime_task_scope_t *sc = slime_task_scope_create(pool);

    /* Case A: cancelled before first poll -> discard runs once, step 0, on_cancel 0. */
    guard_ctx_t g1 = {0, 0, 0, ch};
    assert(slime_task_scope_spawn_guarded(sc, 0, "g_pre", guard_step, &g1, guard_discard) != 0);
    slime_task_scope_cancel_all(sc);
    assert(slime_task_scope_join_all(sc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(atomic_load(&g1.discard_calls) == 1);
    assert(atomic_load(&g1.step_calls) == 0);
    assert(atomic_load(&g1.cancel_calls) == 0);
    slime_task_scope_destroy(sc);

    /* Case B: already-cancelled scope returns 0 and leaves ownership with caller (no discard). */
    slime_task_scope_t *sc2 = slime_task_scope_create(pool);
    slime_task_scope_cancel_all(sc2);
    guard_ctx_t g2 = {0, 0, 0, ch};
    assert(slime_task_scope_spawn_guarded(sc2, 0, "g_rej", guard_step, &g2, guard_discard) == 0);
    assert(atomic_load(&g2.discard_calls) == 0);
    slime_task_scope_destroy(sc2);

    /* Case C: started & parked, then cancelled -> discard 0, on_cancel 1. */
    slime_task_pool_t *pool2 = slime_task_pool_create(2, NULL, NULL);
    slime_chan_t *ch2 = slime_chan_create(pool2, 1, sizeof(uint64_t), "gch2");
    slime_task_scope_t *sc3 = slime_task_scope_create(pool2);
    guard_ctx_t g3 = {0, 0, 0, ch2};
    assert(slime_task_scope_spawn_guarded(sc3, 0, "g_post", guard_step, &g3, guard_discard) != 0);
    while (atomic_load(&g3.step_calls) == 0) {}
    slime_task_scope_cancel_all(sc3);
    assert(slime_task_scope_join_all(sc3, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(atomic_load(&g3.discard_calls) == 0);
    assert(atomic_load(&g3.cancel_calls) == 1);
    slime_task_scope_destroy(sc3);
    slime_chan_destroy(ch2);
    slime_task_pool_destroy(pool2);

    slime_chan_destroy(ch);
    slime_task_pool_destroy(pool);
    printf("PASS test_guarded_spawn_exact_once\n");
}

/* ---------- Test 4: 3-level nested compact scope cancel drain & child trap ---------- */
typedef struct {
    int level;
    bool trap_leaf;
    slime_task_scope_t *child_scope;
    slime_chan_t *park_ch;
    atomic_int *oc_order;
    atomic_int *oc_seq;
    atomic_int *leaf_started;
    int my_oc_idx;
    int join_status;
} nest_ctx_t;

static void nest_oc(slime_task_frame_t *f, uint32_t slot, void *ctx_v) {
    (void)f; (void)slot;
    nest_ctx_t *c = (nest_ctx_t *)ctx_v;
    int s = atomic_fetch_add(c->oc_seq, 1);
    atomic_store(&c->oc_order[s], c->level);
    if (c->child_scope) {
        slime_task_scope_destroy(c->child_scope);
        c->child_scope = NULL;
    }
}

static slime_task_poll_t nest_step(slime_task_frame_t *f, void *ctx_v) {
    nest_ctx_t *c = (nest_ctx_t *)ctx_v;
    if (c->level == 2) {
        if (!c->my_oc_idx) {
            c->my_oc_idx = 1;
            (void)slime_frame_register_on_cancel(f, 1, "nest_oc", nest_oc, c);
            atomic_store(c->leaf_started, 1);
        }
        if (c->trap_leaf) {
            f->trap_msg = "boom";
            return SLIME_POLL_TRAPPED;
        }
        slime_chan_t *arr[1] = {c->park_ch};
        int rc = slime_chan_poll_select(
            arr, 1, f->id, false, 0, 0, atomic_load(&f->cancelled) != 0);
        if (rc == SLIME_CHAN_PENDING) return SLIME_POLL_PENDING;
        return (rc == -3) ? SLIME_POLL_CANCELLED : SLIME_POLL_COMPLETED;
    }
    if (!c->child_scope) {
        c->child_scope = slime_task_scope_create_closed(NULL);
        assert(c->child_scope != NULL);
        (void)slime_frame_register_on_cancel(f, 1, "nest_oc", nest_oc, c);
        nest_ctx_t *next = c + 1;
        assert(slime_task_scope_spawn(c->child_scope, 0, "nest_child", nest_step, next) != 0);
    }
    slime_task_id_t tt = 0;
    const char *tm = NULL;
    int st = slime_task_scope_poll_join(c->child_scope, f->id, &tt, &tm);
    if (st == SLIME_SCOPE_PENDING) return SLIME_POLL_PENDING;
    assert(slime_frame_disarm_on_cancel(f, 1));
    c->join_status = st;
    slime_task_scope_destroy(c->child_scope);
    c->child_scope = NULL;
    if (c->trap_leaf && st == SLIME_SCOPE_TRAPPED) {
        assert(tt != 0 && tm && strcmp(tm, "boom") == 0);
    }
    return SLIME_POLL_COMPLETED;
}

static void test_nested_compact_scopes_and_trap(void) {
    slime_task_pool_t *pool = slime_task_pool_create(4, NULL, NULL);
    slime_chan_t *ch = slime_chan_create(pool, 1, sizeof(uint64_t), "nch");

    /* Cancel drain: outer(0) -> mid(1) -> leaf(2). Expect 2 -> 1 -> 0. */
    atomic_int oc_order[4] = {-1, -1, -1, -1};
    atomic_int oc_seq = 0;
    atomic_int leaf_started = 0;
    nest_ctx_t nodes[3];
    memset(nodes, 0, sizeof(nodes));
    for (int i = 0; i < 3; i++) {
        nodes[i].level = i;
        nodes[i].park_ch = ch;
        nodes[i].oc_order = oc_order;
        nodes[i].oc_seq = &oc_seq;
        nodes[i].leaf_started = &leaf_started;
        nodes[i].join_status = -99;
    }
    slime_task_scope_t *top = slime_task_scope_create(pool);
    assert(slime_task_scope_spawn(top, 0, "nest_root", nest_step, &nodes[0]) != 0);
    while (atomic_load(&leaf_started) == 0) {}
    uint64_t t0 = slime_monotonic_now_ns();
    while (slime_monotonic_now_ns() - t0 < 2000000ULL) {}
    slime_task_scope_cancel_all(top);
    assert(slime_task_scope_join_all(top, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(atomic_load(&oc_seq) == 3);
    assert(atomic_load(&oc_order[0]) == 2);
    assert(atomic_load(&oc_order[1]) == 1);
    assert(atomic_load(&oc_order[2]) == 0);
    slime_task_scope_destroy(top);

    /* Leaf trap propagation up poll_join. */
    atomic_int oc_order2[4] = {-1, -1, -1, -1};
    atomic_int oc_seq2 = 0;
    atomic_int leaf_started2 = 0;
    nest_ctx_t tnodes[3];
    memset(tnodes, 0, sizeof(tnodes));
    for (int i = 0; i < 3; i++) {
        tnodes[i].level = i;
        tnodes[i].trap_leaf = true;
        tnodes[i].park_ch = ch;
        tnodes[i].oc_order = oc_order2;
        tnodes[i].oc_seq = &oc_seq2;
        tnodes[i].leaf_started = &leaf_started2;
        tnodes[i].join_status = -99;
    }
    slime_task_scope_t *top2 = slime_task_scope_create(pool);
    assert(slime_task_scope_spawn(top2, 0, "nest_trap_root", nest_step, &tnodes[0]) != 0);
    assert(slime_task_scope_join_all(top2, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(tnodes[1].join_status == SLIME_SCOPE_TRAPPED);
    assert(tnodes[0].join_status == SLIME_SCOPE_OK);
    assert(atomic_load(&oc_seq2) == 1 && atomic_load(&oc_order2[0]) == 2);
    slime_task_scope_destroy(top2);

    slime_chan_destroy(ch);
    slime_task_pool_destroy(pool);
    printf("PASS test_nested_compact_scopes_and_trap\n");
}

int main(void) {
    test_select_duplicates_nulls_and_closed();
    test_select_16_waiters_and_unbuffered();
    test_guarded_spawn_exact_once();
    test_nested_compact_scopes_and_trap();
    printf("ALL S04 REVIEW C TESTS PASSED\n");
    return 0;
}
