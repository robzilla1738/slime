/* Unit and concurrency stress test for compact-coroutine C APIs:
 * slime_task_scope_spawn_guarded, slime_task_scope_poll_join (with cancel-drain),
 * slime_chan_poll_select, and slime_chan_select_disarm. */
#include <assert.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include "slime_tasks.h"

typedef struct GuardCtx {
    slime_chan_t *ch;
    _Atomic int discarded;
    _Atomic int cancelled;
    _Atomic int completed;
    _Atomic uint64_t got;
} GuardCtx;

static void guard_discard(void *p) {
    GuardCtx *g = (GuardCtx *)p;
    atomic_fetch_add(&g->discarded, 1);
}

static void guard_cancel(slime_task_frame_t *f, uint32_t slot, void *p) {
    (void)f; (void)slot;
    GuardCtx *g = (GuardCtx *)p;
    atomic_fetch_add(&g->cancelled, 1);
}

static slime_task_poll_t guard_step(slime_task_frame_t *f, void *p) {
    GuardCtx *g = (GuardCtx *)p;
    uint32_t *st = (uint32_t *)f->bytes;
    if (*st == 0) {
        assert(slime_frame_register_on_cancel(f, 0, "gc", guard_cancel, g));
        *st = 1;
    }
    uint64_t v = 0;
    int rc = slime_chan_poll_recv_wait(g->ch, f->id, false, UINT64_MAX, 0, f->cancelled != 0, &v);
    if (rc == 0) return SLIME_POLL_PENDING;
    if (rc == -3) return SLIME_POLL_CANCELLED;
    if (rc == 1) {
        atomic_store(&g->got, v);
        atomic_fetch_add(&g->completed, 1);
    }
    return SLIME_POLL_COMPLETED;
}

typedef struct SelCtx {
    slime_chan_t *chans[2];
    size_t n;
    uint64_t dl;
    _Atomic int rc;
    _Atomic int cancelled;
    _Atomic uint64_t got;
} SelCtx;

static void sel_oc(slime_task_frame_t *f, uint32_t slot, void *p) {
    (void)slot;
    SelCtx *s = (SelCtx *)p;
    slime_chan_select_disarm(s->chans, s->n, f->id);
    atomic_fetch_add(&s->cancelled, 1);
}

static slime_task_poll_t sel_step(slime_task_frame_t *f, void *p) {
    SelCtx *s = (SelCtx *)p;
    uint32_t *st = (uint32_t *)f->bytes;
    if (*st == 0) {
        assert(slime_frame_register_on_cancel(f, 1, "sel", sel_oc, s));
        *st = 1;
    }
    bool has_dl = s->dl != UINT64_MAX;
    uint64_t now = has_dl ? slime_monotonic_now_ns() : 0;
    int rc = slime_chan_poll_select(s->chans, s->n, f->id, has_dl, s->dl, now, f->cancelled != 0);
    if (rc == SLIME_CHAN_PENDING) return SLIME_POLL_PENDING;
    slime_frame_disarm_on_cancel(f, 1);
    atomic_store(&s->rc, rc);
    if (rc >= 0 && s->chans[rc]) {
        uint64_t v = 0;
        if (slime_chan_recv_state(s->chans[rc], &v) == 1) atomic_store(&s->got, v);
    }
    return rc == -3 ? SLIME_POLL_CANCELLED : SLIME_POLL_COMPLETED;
}

typedef struct JoinCtx {
    slime_task_scope_t *inner;
    _Atomic int *seq;
    _Atomic int parent_seen;
    _Atomic int parent_rc;
} JoinCtx;

static void join_oc(slime_task_frame_t *f, uint32_t slot, void *p) {
    (void)f; (void)slot;
    JoinCtx *j = (JoinCtx *)p;
    int old = atomic_fetch_add(j->seq, 100);
    atomic_store(&j->parent_seen, old);
    slime_task_scope_destroy(j->inner);
}

static slime_task_poll_t join_step(slime_task_frame_t *f, void *p) {
    JoinCtx *j = (JoinCtx *)p;
    uint32_t *st = (uint32_t *)f->bytes;
    if (*st == 0) {
        assert(slime_frame_register_on_cancel(f, 2, "jc", join_oc, j));
        *st = 1;
    }
    slime_task_id_t tt = 0;
    const char *tm = NULL;
    int rc = slime_task_scope_poll_join(j->inner, f->id, &tt, &tm);
    if (rc == SLIME_SCOPE_PENDING) return SLIME_POLL_PENDING;
    slime_frame_disarm_on_cancel(f, 2);
    slime_task_scope_destroy(j->inner);
    atomic_store(&j->parent_rc, rc);
    return SLIME_POLL_COMPLETED;
}

static void child_oc(slime_task_frame_t *f, uint32_t slot, void *p) {
    (void)f; (void)slot;
    atomic_fetch_add((_Atomic int *)p, 1);
}

static slime_task_poll_t child_wait_step(slime_task_frame_t *f, void *p) {
    struct { slime_chan_t *ch; _Atomic int *seq; } *c = p;
    uint32_t *st = (uint32_t *)f->bytes;
    if (*st == 0) {
        assert(slime_frame_register_on_cancel(f, 0, "cc", child_oc, c->seq));
        *st = 1;
    }
    uint64_t v = 0;
    int rc = slime_chan_poll_recv_wait(c->ch, f->id, false, UINT64_MAX, 0, f->cancelled != 0, &v);
    return rc == 0 ? SLIME_POLL_PENDING : (rc == -3 ? SLIME_POLL_CANCELLED : SLIME_POLL_COMPLETED);
}

static slime_task_poll_t srun_child_pool_check(slime_task_frame_t *f, void *p) {
    (void)f;
    slime_task_scope_t *child = slime_task_scope_create_closed(NULL);
    assert(child != NULL);
    slime_task_scope_destroy(child);
    atomic_fetch_add((_Atomic int *)p, 1);
    return SLIME_POLL_COMPLETED;
}

int main(void) {
    /* 1. Guarded compact spawn: pre-start discard, admission reject, post-start on_cancel, normal ok. */
    {
        slime_task_pool_t *det = slime_task_pool_create(0, NULL, NULL);
        slime_task_scope_t *sc = slime_task_scope_create_closed(det);
        slime_chan_t *ch = slime_chan_create(det, 1, sizeof(uint64_t), "gd");
        GuardCtx g = { ch, 0, 0, 0, 0 };
        assert(slime_task_scope_spawn_guarded(sc, 8, "g", guard_step, &g, guard_discard) != 0);
        slime_task_scope_cancel_all(sc);
        assert(slime_task_scope_join_all(sc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(atomic_load(&g.discarded) == 1 && atomic_load(&g.cancelled) == 0);
        assert(slime_task_scope_spawn_guarded(sc, 8, "g", guard_step, &g, guard_discard) == 0);
        assert(atomic_load(&g.discarded) == 1);
        slime_chan_destroy(ch);
        slime_task_scope_destroy(sc);
        slime_task_pool_destroy(det);
    }
    slime_task_pool_t *pool = slime_task_pool_create(4, NULL, NULL);
    assert(pool);
    {
        slime_chan_t *ch = slime_chan_create(pool, 1, sizeof(uint64_t), "gt");
        slime_task_scope_t *sc = slime_task_scope_create_closed(pool);
        GuardCtx g1 = { ch, 0, 0, 0, 0 }, g2 = { ch, 0, 0, 0, 0 };
        assert(slime_task_scope_spawn_guarded(sc, 8, "g1", guard_step, &g1, guard_discard) != 0);
        while (slime_task_pool_parked_count(pool) < 1) {}
        slime_task_scope_cancel_all(sc);
        assert(slime_task_scope_join_all(sc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(atomic_load(&g1.discarded) == 0 && atomic_load(&g1.cancelled) == 1);
        slime_task_scope_destroy(sc);

        slime_task_scope_t *sc2 = slime_task_scope_create_closed(pool);
        assert(slime_task_scope_spawn_guarded(sc2, 8, "g2", guard_step, &g2, guard_discard) != 0);
        while (slime_task_pool_parked_count(pool) < 1) {}
        uint64_t val = 777;
        assert(slime_chan_try_send(ch, &val) == 1);
        assert(slime_task_scope_join_all(sc2, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(atomic_load(&g2.discarded) == 0 && atomic_load(&g2.cancelled) == 0);
        assert(atomic_load(&g2.completed) == 1 && atomic_load(&g2.got) == 777);
        slime_task_scope_destroy(sc2);
        slime_chan_destroy(ch);
    }

    /* 2. Concurrent select wake/timeout/close/cancel/dup stress (TSan + LSan). */
    for (int round = 0; round < 64; round++) {
        slime_chan_t *c0 = slime_chan_create(pool, 1, sizeof(uint64_t), "s0");
        slime_chan_t *c1 = (round % 3 == 0) ? c0 : slime_chan_create(pool, 1, sizeof(uint64_t), "s1");
        slime_task_scope_t *sc = slime_task_scope_create_closed(pool);
        uint64_t dl = (round % 4 == 1) ? slime_monotonic_now_ns() + 2000000ULL : UINT64_MAX;
        SelCtx sctx = { { c0, c1 }, 2, dl, -99, 0, 0 };
        assert(slime_task_scope_spawn(sc, 8, "sel", sel_step, &sctx) != 0);
        while (slime_task_pool_parked_count(pool) < 1 && atomic_load(&sctx.rc) == -99) {}
        if (round % 4 == 0) {
            uint64_t v = (uint64_t)(round + 10);
            (void)slime_chan_try_send(c1, &v);
        } else if (round % 4 == 2) {
            slime_chan_close(c1, 0);
        } else if (round % 4 == 3) {
            slime_task_scope_cancel_all(sc);
        }
        assert(slime_task_scope_join_all(sc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        if (round % 4 == 1) assert(atomic_load(&sctx.rc) == -2);
        if (round % 4 == 2) assert(atomic_load(&sctx.rc) >= 0);
        assert(slime_chan_waiter_count(c0) == 0);
        slime_task_scope_destroy(sc);
        slime_chan_destroy(c0);
        if (c1 != c0) slime_chan_destroy(c1);
    }

    /* 3. poll_join cancel-drain guarantees child on_cancel strictly precedes parent on_cancel. */
    for (int round = 0; round < 32; round++) {
        slime_chan_t *ch = slime_chan_create(pool, 1, sizeof(uint64_t), "pj");
        slime_task_scope_t *outer = slime_task_scope_create_closed(pool);
        slime_task_scope_t *inner = slime_task_scope_create_closed(pool);
        _Atomic int seq = 0;
        struct { slime_chan_t *ch; _Atomic int *seq; } cctx = { ch, &seq };
        JoinCtx jctx = { inner, &seq, -1, -99 };
        assert(slime_task_scope_spawn(inner, 8, "cw", child_wait_step, &cctx) != 0);
        assert(slime_task_scope_spawn(outer, 8, "pj", join_step, &jctx) != 0);
        while (slime_task_pool_parked_count(pool) < 2) {}
        slime_task_scope_cancel_all(outer);
        assert(slime_task_scope_join_all(outer, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(atomic_load(&seq) == 101 && atomic_load(&jctx.parent_seen) == 1);
        slime_task_scope_destroy(outer);
        slime_chan_destroy(ch);
    }

    /* 4. slime_task_scope_create_closed(NULL) uses st_cur_scope->pool inside tasks and returns NULL outside. */
    assert(slime_task_scope_create_closed(NULL) == NULL);
    {
        _Atomic int ok = 0;
        slime_task_scope_t *sc = slime_task_scope_create_closed(pool);
        assert(slime_task_scope_spawn(sc, 8, "cp", srun_child_pool_check, &ok) != 0);
        assert(slime_task_scope_join_all(sc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(atomic_load(&ok) == 1);
        slime_task_scope_destroy(sc);
    }

    slime_task_pool_stats_t st = {0};
    slime_task_pool_get_stats(pool, &st);
    assert(st.reserved_bytes == st.approx_bytes && st.fiber_cache_count == 0);
    slime_task_pool_destroy(pool);
    puts("PASS s04_native_coro_apis");
    return 0;
}
