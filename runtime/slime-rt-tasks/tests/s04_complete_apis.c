/* Unit and concurrency tests for S04 fiber-free runtime APIs:
 * slime_task_scope_arm_deadline, slime_task_scope_poll_spawn,
 * slime_task_poll_fds, and slime_task_poll_fds_cancel. */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include <assert.h>
#include <poll.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>
#include "slime_tasks.h"

typedef struct DlCtx {
    slime_chan_t *ch;
    _Atomic int cancelled;
    _Atomic int done;
} DlCtx;

static void dl_oc(slime_task_frame_t *f, uint32_t slot, void *p) {
    (void)f; (void)slot;
    DlCtx *c = (DlCtx *)p;
    atomic_fetch_add(&c->cancelled, 1);
}

static slime_task_poll_t dl_step(slime_task_frame_t *f, void *p) {
    DlCtx *c = (DlCtx *)p;
    uint32_t *st = (uint32_t *)f->bytes;
    if (*st == 0) {
        assert(slime_frame_register_on_cancel(f, 0, "dl", dl_oc, c));
        *st = 1;
    }
    uint64_t v = 0;
    int rc = slime_chan_poll_recv_wait(c->ch, f->id, false, UINT64_MAX, 0, f->cancelled != 0, &v);
    if (rc == 0) return SLIME_POLL_PENDING;
    if (rc == -3) return SLIME_POLL_CANCELLED;
    slime_frame_disarm_on_cancel(f, 0);
    atomic_store(&c->done, 1);
    return SLIME_POLL_COMPLETED;
}

static void test_arm_deadline(slime_task_pool_t *pool) {
    assert(!slime_task_scope_arm_deadline(NULL, 12345ULL));
    slime_task_scope_t *s = slime_task_scope_create_closed(pool);
    assert(!slime_task_scope_arm_deadline(s, 0));

    /* Timeout cancels parked compact task with zero fibers. */
    slime_chan_t *ch = slime_chan_create(pool, 1, sizeof(uint64_t), "dl_to");
    DlCtx ctx = { ch, 0, 0 };
    assert(slime_task_scope_arm_deadline(s, slime_monotonic_now_ns() + 20000000ULL));
    assert(!slime_task_scope_arm_deadline(s, slime_monotonic_now_ns() + 50000000ULL));
    assert(slime_task_scope_spawn(s, 8, "dl", dl_step, &ctx) != 0);
    assert(slime_task_scope_join_all(s, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(slime_task_scope_stat(s, 5) == 1);
    assert(atomic_load(&ctx.cancelled) == 1 && atomic_load(&ctx.done) == 0);
    slime_task_scope_destroy(s);

    /* Early finish before deadline leaves timed_out == 0. */
    s = slime_task_scope_create_closed(pool);
    DlCtx ctx2 = { ch, 0, 0 };
    assert(slime_task_scope_arm_deadline(s, slime_monotonic_now_ns() + 5000000000ULL));
    assert(slime_task_scope_spawn(s, 8, "dl2", dl_step, &ctx2) != 0);
    uint64_t v = 42;
    assert(slime_chan_try_send(ch, &v) == 1);
    assert(slime_task_scope_join_all(s, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(slime_task_scope_stat(s, 5) == 0);
    assert(atomic_load(&ctx2.done) == 1 && atomic_load(&ctx2.cancelled) == 0);
    slime_task_scope_destroy(s);

    /* Destroy before deadline unlinks cleanly. */
    s = slime_task_scope_create_closed(pool);
    assert(slime_task_scope_arm_deadline(s, slime_monotonic_now_ns() + 5000000000ULL));
    slime_task_scope_destroy(s);

    /* Past deadline immediately cancels and sets timed_out. */
    s = slime_task_scope_create_closed(pool);
    assert(slime_task_scope_arm_deadline(s, 1));
    assert(slime_task_scope_stat(s, 5) == 1);
    assert(slime_task_scope_spawn(s, 8, "dl_past", dl_step, &ctx2) == 0);
    slime_task_scope_destroy(s);
    slime_chan_destroy(ch);
}

typedef struct SpawnChildCtx {
    slime_chan_t *ch;
    _Atomic int ran;
    _Atomic int cancelled;
} SpawnChildCtx;

static void sc_child_oc(slime_task_frame_t *f, uint32_t slot, void *p) {
    (void)f; (void)slot;
    atomic_fetch_add(&((SpawnChildCtx *)p)->cancelled, 1);
}

static slime_task_poll_t sc_child(slime_task_frame_t *f, void *p) {
    SpawnChildCtx *c = (SpawnChildCtx *)p;
    uint32_t *st = (uint32_t *)f->bytes;
    if (*st == 0) {
        assert(slime_frame_register_on_cancel(f, 0, "c", sc_child_oc, c));
        *st = 1;
    }
    uint64_t v = 0;
    int rc = slime_chan_poll_recv_wait(c->ch, f->id, false, UINT64_MAX, 0, f->cancelled != 0, &v);
    if (rc == 0) return SLIME_POLL_PENDING;
    if (rc == -3) return SLIME_POLL_CANCELLED;
    slime_frame_disarm_on_cancel(f, 0);
    atomic_fetch_add(&c->ran, 1);
    return SLIME_POLL_COMPLETED;
}

typedef struct ParentCtx {
    slime_task_scope_t *inner;
    SpawnChildCtx *child;
    int total;
    int spawned;
    _Atomic int parked_on_submit;
    _Atomic int rejected;
    _Atomic int cancelled;
} ParentCtx;

static void parent_oc(slime_task_frame_t *f, uint32_t slot, void *p) {
    (void)f; (void)slot;
    atomic_fetch_add(&((ParentCtx *)p)->cancelled, 1);
}

static slime_task_poll_t parent_step(slime_task_frame_t *f, void *p) {
    ParentCtx *pc = (ParentCtx *)p;
    uint32_t *st = (uint32_t *)f->bytes;
    if (*st == 0) {
        assert(slime_frame_register_on_cancel(f, 0, "p", parent_oc, pc));
        *st = 1;
    }
    while (pc->spawned < pc->total) {
        slime_task_id_t tid = 0;
        int rc = slime_task_scope_poll_spawn(pc->inner, f->id, 8, "sub", sc_child, pc->child, NULL, false, &tid);
        if (rc == SLIME_SCOPE_PENDING) {
            atomic_store(&pc->parked_on_submit, 1);
            return SLIME_POLL_PENDING;
        }
        assert(rc >= 0);
        if (rc == 0) {
            atomic_store(&pc->rejected, 1);
            break;
        }
        assert(tid != 0);
        pc->spawned++;
    }
    slime_task_id_t tt = 0;
    const char *tm = NULL;
    int jrc = slime_task_scope_poll_join(pc->inner, f->id, &tt, &tm);
    if (jrc == SLIME_SCOPE_PENDING) return SLIME_POLL_PENDING;
    slime_frame_disarm_on_cancel(f, 0);
    return SLIME_POLL_COMPLETED;
}

static void test_poll_spawn(slime_task_pool_t *pool) {
    slime_task_id_t out = 99;
    assert(slime_task_scope_poll_spawn(NULL, 0, 0, "x", sc_child, NULL, NULL, false, &out) == 0 && out == 0);

    /* Bounded admission: 4 children with max_in_flight=1. */
    slime_chan_t *ch = slime_chan_create(pool, 4, sizeof(uint64_t), "ps");
    SpawnChildCtx cc = { ch, 0, 0 };
    slime_task_scope_t *outer = slime_task_scope_create_closed(pool);
    slime_task_scope_t *inner = slime_task_scope_create_closed(pool);
    slime_task_scope_set_limit(inner, 1);
    ParentCtx pc = { inner, &cc, 4, 0, 0, 0, 0 };
    assert(slime_task_scope_spawn(outer, 8, "par", parent_step, &pc) != 0);
    while (!atomic_load(&pc.parked_on_submit)) {}
    for (uint64_t i = 0; i < 4; i++) {
        uint64_t v = i;
        while (slime_chan_try_send(ch, &v) != 1) {}
    }
    assert(slime_task_scope_join_all(outer, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(atomic_load(&cc.ran) == 4 && atomic_load(&cc.cancelled) == 0);
    slime_task_scope_destroy(inner);
    slime_task_scope_destroy(outer);

    /* Parent cancelled while parked in inner->submitters cancels inner cleanly. */
    SpawnChildCtx cc2 = { ch, 0, 0 };
    outer = slime_task_scope_create_closed(pool);
    inner = slime_task_scope_create_closed(pool);
    slime_task_scope_set_limit(inner, 1);
    ParentCtx pc2 = { inner, &cc2, 3, 0, 0, 0, 0 };
    assert(slime_task_scope_spawn(outer, 8, "par2", parent_step, &pc2) != 0);
    while (!atomic_load(&pc2.parked_on_submit) || slime_task_scope_stat(inner, 1) < 1 || slime_task_scope_stat(outer, 1) < 1) {}
    slime_task_scope_cancel_all(outer);
    assert(slime_task_scope_join_all(outer, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(slime_task_scope_join_all(inner, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(atomic_load(&pc2.cancelled) == 1 && atomic_load(&cc2.cancelled) == 1);
    slime_task_scope_destroy(inner);
    slime_task_scope_destroy(outer);
    slime_chan_destroy(ch);
}

typedef struct PollCtx {
    int fd;
    uint64_t dl;
    int mode; /* 0=read, 1=timer-only, 2=cancel-fd, 3=task-cancel */
    _Atomic int rc;
    _Atomic short rev;
    _Atomic int oc;
} PollCtx;

static void poll_oc(slime_task_frame_t *f, uint32_t slot, void *p) {
    (void)slot;
    PollCtx *c = (PollCtx *)p;
    slime_task_poll_fds_cancel(f->id);
    atomic_fetch_add(&c->oc, 1);
}

static slime_task_poll_t poll_step(slime_task_frame_t *f, void *p) {
    PollCtx *c = (PollCtx *)p;
    uint32_t *st = (uint32_t *)f->bytes;
    if (*st == 0) {
        assert(slime_frame_register_on_cancel(f, 0, "pf", poll_oc, c));
        *st = 1;
    }
    short ev = POLLIN, rev = 0;
    int rc = c->mode == 1
        ? slime_task_poll_fds(f->id, NULL, NULL, NULL, 0, c->dl)
        : slime_task_poll_fds(f->id, &c->fd, &ev, &rev, 1, c->dl);
    if (rc == SLIME_IO_PENDING) return SLIME_POLL_PENDING;
    slime_frame_disarm_on_cancel(f, 0);
    atomic_store(&c->rc, rc);
    atomic_store(&c->rev, rev);
    return f->cancelled ? SLIME_POLL_CANCELLED : SLIME_POLL_COMPLETED;
}

static void test_poll_fds(slime_task_pool_t *pool) {
    int pfd[2];
    assert(pipe(pfd) == 0);

    /* 1. Pipe ready. */
    PollCtx c1 = { pfd[0], UINT64_MAX, 0, 99, 0, 0 };
    slime_task_scope_t *s = slime_task_scope_create_closed(pool);
    assert(slime_task_scope_spawn(s, 8, "p1", poll_step, &c1) != 0);
    while (slime_task_scope_stat(s, 0) > 0 && slime_task_scope_stat(s, 1) < 1) {}
    uint8_t b = 1;
    assert(write(pfd[1], &b, 1) == 1);
    assert(slime_task_scope_join_all(s, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(atomic_load(&c1.rc) == 0 && (atomic_load(&c1.rev) & POLLIN));
    assert(read(pfd[0], &b, 1) == 1);
    slime_task_scope_destroy(s);

    /* 2. Zero-fd timer-only wait expires with -2. */
    PollCtx c2 = { -1, slime_monotonic_now_ns() + 15000000ULL, 1, 99, 0, 0 };
    s = slime_task_scope_create_closed(pool);
    assert(slime_task_scope_spawn(s, 8, "p2", poll_step, &c2) != 0);
    assert(slime_task_scope_join_all(s, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(atomic_load(&c2.rc) == -2);
    slime_task_scope_destroy(s);

    /* 3. slime_task_cancel_fd wakes parked wait with -3. */
    PollCtx c3 = { pfd[0], UINT64_MAX, 2, 99, 0, 0 };
    s = slime_task_scope_create_closed(pool);
    assert(slime_task_scope_spawn(s, 8, "p3", poll_step, &c3) != 0);
    while (slime_task_scope_stat(s, 0) > 0 && slime_task_scope_stat(s, 1) < 1) {}
    slime_task_cancel_fd(pfd[0]);
    assert(slime_task_scope_join_all(s, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(atomic_load(&c3.rc) == -3);
    slime_task_scope_destroy(s);

    /* 4. Scope cancel invokes on_cancel -> slime_task_poll_fds_cancel cleanly. */
    PollCtx c4 = { pfd[0], UINT64_MAX, 3, 99, 0, 0 };
    s = slime_task_scope_create_closed(pool);
    assert(slime_task_scope_spawn(s, 8, "p4", poll_step, &c4) != 0);
    while (slime_task_scope_stat(s, 0) > 0 && slime_task_scope_stat(s, 1) < 1) {}
    slime_task_scope_cancel_all(s);
    assert(slime_task_scope_join_all(s, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(atomic_load(&c4.oc) == 1);
    slime_task_scope_destroy(s);

    close(pfd[0]);
    close(pfd[1]);
}

int main(void) {
    alarm(15);
    slime_task_pool_t *pool = slime_task_pool_create(2, NULL, NULL);
    assert(pool);
    test_arm_deadline(pool);
    test_poll_spawn(pool);
    test_poll_fds(pool);
    slime_task_pool_stats_t st = {0};
    slime_task_pool_get_stats(pool, &st);
    assert(st.reserved_bytes == st.approx_bytes && st.fiber_cache_count == 0);
    slime_task_pool_destroy(pool);
    puts("S04_COMPLETE_APIS_OK");
    return 0;
}
