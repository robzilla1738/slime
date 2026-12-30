/* Independent blind adversarial tests for S03 task runtime, reactor,
 * cancellation precedence (#199), io_uring/epoll/kqueue/poll drivers,
 * owned-buffer I/O, close/reuse races, CPU-pressure fairness, and the
 * bounded blocking adapter. */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include "../slime_tasks.h"

#include <assert.h>
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/time.h>
#include <unistd.h>

static uint64_t now_ns(void) { return slime_monotonic_now_ns(); }

static void set_nonblock(int fd) {
    int fl = fcntl(fd, F_GETFL, 0);
    assert(fl >= 0);
    assert(fcntl(fd, F_SETFL, fl | O_NONBLOCK) == 0);
}

/* ---------- 1. #199 + blk_pop_head cancelled fiber & mixed polled waiters ---------- */

typedef struct {
    slime_chan_t *ch;
    int expected_rc;
    int expected_val;
    int send_val;
    _Atomic int done;
    int got_rc;
    int got_val;
} chan_wait_arg_t;

static slime_task_poll_t fiber_recv_task(slime_task_frame_t *frame, void *arg) {
    (void)frame;
    chan_wait_arg_t *a = (chan_wait_arg_t *)arg;
    int v = -999;
    a->got_rc = slime_chan_recv_wait_blocking(a->ch, UINT64_MAX, &v);
    a->got_val = v;
    atomic_store_explicit(&a->done, 1, memory_order_release);
    return a->got_rc == -3 ? SLIME_POLL_CANCELLED : SLIME_POLL_COMPLETED;
}

static slime_task_poll_t fiber_send_task(slime_task_frame_t *frame, void *arg) {
    (void)frame;
    chan_wait_arg_t *a = (chan_wait_arg_t *)arg;
    int rej = -888;
    a->got_rc = slime_chan_send_wait_blocking(a->ch, &a->send_val, UINT64_MAX, &rej);
    a->got_val = rej;
    atomic_store_explicit(&a->done, 1, memory_order_release);
    return a->got_rc == -3 ? SLIME_POLL_CANCELLED : SLIME_POLL_COMPLETED;
}

static slime_task_poll_t polled_recv_task(slime_task_frame_t *frame, void *arg) {
    chan_wait_arg_t *a = (chan_wait_arg_t *)arg;
    int v = -777;
    int rc = slime_chan_poll_recv_wait(
        a->ch, frame->id, false, UINT64_MAX, now_ns(), frame->cancelled != 0, &v);
    if (rc == 0) return SLIME_POLL_PENDING;
    a->got_rc = rc;
    a->got_val = v;
    atomic_store_explicit(&a->done, 1, memory_order_release);
    return rc == -3 ? SLIME_POLL_CANCELLED : SLIME_POLL_COMPLETED;
}

static slime_task_poll_t polled_send_task(slime_task_frame_t *frame, void *arg) {
    chan_wait_arg_t *a = (chan_wait_arg_t *)arg;
    if (frame->state_tag == 0) {
        int rej = -666;
        int rc = slime_chan_poll_send_wait(
            a->ch, frame->id, &a->send_val, false, UINT64_MAX, now_ns(), frame->cancelled != 0, &rej);
        if (rc == 0) {
            frame->state_tag = 1;
            return SLIME_POLL_PENDING;
        }
        a->got_rc = rc;
        a->got_val = rej;
        atomic_store_explicit(&a->done, 1, memory_order_release);
        return rc == -3 ? SLIME_POLL_CANCELLED : SLIME_POLL_COMPLETED;
    }
    int rej = -666;
    int rc = slime_chan_take_send_wait_result(a->ch, frame->id, &rej);
    if (rc == 0) {
        if (frame->cancelled) {
            rc = slime_chan_poll_send_wait(
                a->ch, frame->id, &a->send_val, false, UINT64_MAX, now_ns(), true, &rej);
        } else {
            return SLIME_POLL_PENDING;
        }
    }
    a->got_rc = rc;
    a->got_val = rej;
    atomic_store_explicit(&a->done, 1, memory_order_release);
    return rc == -3 ? SLIME_POLL_CANCELLED : SLIME_POLL_COMPLETED;
}

static void test_blk_cancel_precedence(void) {
    slime_task_pool_t *pool = slime_task_pool_create(0, NULL, NULL);
    assert(pool);

    /* A. Multiple cancelled receivers [C1, C2] ahead of live receiver [L] on rendezvous. */
    {
        slime_chan_t *ch = slime_chan_create_rendezvous(pool, sizeof(int), "rdv-r");
        slime_task_scope_t *sc = slime_task_scope_create(pool);
        slime_task_scope_t *sl = slime_task_scope_create(pool);
        chan_wait_arg_t c1 = { .ch = ch }, c2 = { .ch = ch }, live = { .ch = ch };
        slime_task_id_t t1 = slime_task_scope_spawn_fiber(sc, 0, "c1", fiber_recv_task, &c1);
        slime_task_id_t t2 = slime_task_scope_spawn_fiber(sc, 0, "c2", fiber_recv_task, &c2);
        slime_task_id_t tl = slime_task_scope_spawn_fiber(sl, 0, "live", fiber_recv_task, &live);
        assert(slime_task_pool_step_specific(pool, t1));
        assert(slime_task_pool_step_specific(pool, t2));
        assert(slime_task_pool_step_specific(pool, tl));

        slime_task_scope_cancel_all(sc);
        int val = 4242;
        assert(slime_chan_try_send_owned(ch, &val, NULL) == 1);
        assert(slime_task_scope_join_all(sc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(slime_task_scope_join_all(sl, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(c1.got_rc == -3);
        assert(c2.got_rc == -3);
        assert(live.got_rc == 1 && live.got_val == 4242);
        slime_chan_stats_t st;
        slime_chan_get_stats(ch, &st);
        assert(st.sent_total == 1 && st.recv_total == 1 && st.len == 0);
        slime_task_scope_destroy(sc);
        slime_task_scope_destroy(sl);
        slime_chan_destroy(ch);
    }

    /* B. Multiple cancelled senders [S1=11, S2=22] ahead of live sender [S3=33] on cap=1. */
    {
        slime_chan_t *ch = slime_chan_create(pool, 1, sizeof(int), "buf-s");
        int fill = 100;
        assert(slime_chan_try_send_owned(ch, &fill, NULL) == 1);
        slime_task_scope_t *sc = slime_task_scope_create(pool);
        slime_task_scope_t *sl = slime_task_scope_create(pool);
        chan_wait_arg_t s1 = { .ch = ch, .send_val = 11 };
        chan_wait_arg_t s2 = { .ch = ch, .send_val = 22 };
        chan_wait_arg_t s3 = { .ch = ch, .send_val = 33 };
        slime_task_id_t t1 = slime_task_scope_spawn_fiber(sc, 0, "s1", fiber_send_task, &s1);
        slime_task_id_t t2 = slime_task_scope_spawn_fiber(sc, 0, "s2", fiber_send_task, &s2);
        slime_task_id_t t3 = slime_task_scope_spawn_fiber(sl, 0, "s3", fiber_send_task, &s3);
        assert(slime_task_pool_step_specific(pool, t1));
        assert(slime_task_pool_step_specific(pool, t2));
        assert(slime_task_pool_step_specific(pool, t3));

        slime_task_scope_cancel_all(sc);
        int got = 0;
        assert(slime_chan_recv_state(ch, &got) == 1 && got == 100);
        assert(slime_chan_recv_state(ch, &got) == 1 && got == 33);
        assert(slime_task_scope_join_all(sc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(slime_task_scope_join_all(sl, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(s1.got_rc == -3 && s1.got_val == 11);
        assert(s2.got_rc == -3 && s2.got_val == 22);
        assert(s3.got_rc == 1);
        slime_task_scope_destroy(sc);
        slime_task_scope_destroy(sl);
        slime_chan_destroy(ch);
    }

    /* C. Cancelled fiber receiver [C] on cap=1 with NO live receiver: buffered item
     *    delivered before cancellation (#199: readiness before cancelled). */
    {
        slime_chan_t *ch = slime_chan_create(pool, 1, sizeof(int), "buf-r-c");
        slime_task_scope_t *sc = slime_task_scope_create(pool);
        chan_wait_arg_t c1 = { .ch = ch };
        slime_task_id_t t1 = slime_task_scope_spawn_fiber(sc, 0, "c1", fiber_recv_task, &c1);
        assert(slime_task_pool_step_specific(pool, t1));
        slime_task_scope_cancel_all(sc);
        int val = 777;
        assert(slime_chan_try_send_owned(ch, &val, NULL) == 1);
        assert(slime_task_scope_join_all(sc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(c1.got_rc == 1 && c1.got_val == 777);
        slime_task_scope_destroy(sc);
        slime_chan_destroy(ch);
    }

    /* D. Cancelled fiber sender [S1=55] on rendezvous ahead of live POLLED sender [S2=66]. */
    {
        slime_chan_t *ch = slime_chan_create_rendezvous(pool, sizeof(int), "rdv-mix-s");
        slime_task_scope_t *sc = slime_task_scope_create(pool);
        slime_task_scope_t *sl = slime_task_scope_create(pool);
        chan_wait_arg_t s1 = { .ch = ch, .send_val = 55 };
        chan_wait_arg_t s2 = { .ch = ch, .send_val = 66 };
        slime_task_id_t t1 = slime_task_scope_spawn_fiber(sc, 0, "s1", fiber_send_task, &s1);
        slime_task_id_t t2 = slime_task_scope_spawn(sl, 0, "s2p", polled_send_task, &s2);
        assert(slime_task_pool_step_specific(pool, t1));
        assert(slime_task_pool_step_specific(pool, t2));
        slime_task_scope_cancel_all(sc);
        int got = 0;
        assert(slime_chan_recv_state(ch, &got) == 1 && got == 66);
        assert(slime_task_scope_join_all(sc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(slime_task_scope_join_all(sl, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(s1.got_rc == -3 && s1.got_val == 55);
        assert(s2.got_rc == 1);
        slime_task_scope_destroy(sc);
        slime_task_scope_destroy(sl);
        slime_chan_destroy(ch);
    }

    /* E. Cancelled fiber receiver [R1] on rendezvous ahead of live POLLED receiver [R2]. */
    {
        slime_chan_t *ch = slime_chan_create_rendezvous(pool, sizeof(int), "rdv-mix-r");
        slime_task_scope_t *sc = slime_task_scope_create(pool);
        slime_task_scope_t *sl = slime_task_scope_create(pool);
        chan_wait_arg_t r1 = { .ch = ch }, r2 = { .ch = ch };
        slime_task_id_t t1 = slime_task_scope_spawn_fiber(sc, 0, "r1", fiber_recv_task, &r1);
        slime_task_id_t t2 = slime_task_scope_spawn(sl, 0, "r2p", polled_recv_task, &r2);
        assert(slime_task_pool_step_specific(pool, t1));
        assert(slime_task_pool_step_specific(pool, t2));
        slime_task_scope_cancel_all(sc);
        int val = 88;
        assert(slime_chan_try_send_owned(ch, &val, NULL) == 1);
        assert(slime_task_scope_join_all(sc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(slime_task_scope_join_all(sl, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(r1.got_rc == -3);
        assert(r2.got_rc == 1 && r2.got_val == 88);
        slime_task_scope_destroy(sc);
        slime_task_scope_destroy(sl);
        slime_chan_destroy(ch);
    }

    /* F. Check #199: cancelled fiber receiver skipped on rendezvous, then a sender arrives
     *    before the skipped receiver wakes — receiver should observe parked sender? */
    {
        slime_chan_t *ch = slime_chan_create_rendezvous(pool, sizeof(int), "rdv-r-then-s");
        slime_task_scope_t *sr = slime_task_scope_create(pool);
        slime_task_scope_t *ss = slime_task_scope_create(pool);
        chan_wait_arg_t r1 = { .ch = ch }, s1 = { .ch = ch, .send_val = 999 };
        slime_task_id_t tr = slime_task_scope_spawn_fiber(sr, 0, "r1", fiber_recv_task, &r1);
        assert(slime_task_pool_step_specific(pool, tr));
        slime_task_scope_cancel_all(sr);
        /* Trigger skip via a sender using send_wait (which skips r1 and retries/parks). */
        slime_task_id_t ts = slime_task_scope_spawn_fiber(ss, 0, "s1", fiber_send_task, &s1);
        assert(slime_task_pool_step_specific(pool, ts));
        /* Now join sr — note r1 was woken with no done and sees s1 parked on blk_send_head. */
        assert(slime_task_scope_join_all(sr, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        printf("[probe rdv-r-then-s] r1.got_rc=%d r1.got_val=%d (ss still parked=%d)\n",
               r1.got_rc, r1.got_val, !atomic_load(&s1.done));
        if (!atomic_load(&s1.done)) {
            slime_task_scope_cancel_all(ss);
        }
        assert(slime_task_scope_join_all(ss, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        slime_task_scope_destroy(sr);
        slime_task_scope_destroy(ss);
        slime_chan_destroy(ch);
    }

    slime_task_pool_destroy(pool);
    puts("PASS test_blk_cancel_precedence");
}

/* ---------- 2. wait_fds edge cases (0 fds, >128 fds, dups, earlier timer, EBADF) ---------- */

static slime_task_poll_t wait_fds_zero_timer(slime_task_frame_t *frame, void *arg) {
    (void)frame;
    uint64_t *elapsed_ms = (uint64_t *)arg;
    uint64_t t0 = now_ns();
    int rc = slime_task_wait_fds(NULL, NULL, NULL, 0, t0 + 25000000ULL);
    *elapsed_ms = (now_ns() - t0) / 1000000ULL;
    assert(rc == -2);
    return SLIME_POLL_COMPLETED;
}

typedef struct {
    int *fds;
    short *evs;
    short *revs;
    size_t n;
    int rc;
} many_fds_arg_t;

static slime_task_poll_t wait_many_fds_task(slime_task_frame_t *frame, void *arg) {
    (void)frame;
    many_fds_arg_t *a = (many_fds_arg_t *)arg;
    a->rc = slime_task_wait_fds(a->fds, a->evs, a->revs, a->n, now_ns() + 2000000000ULL);
    return SLIME_POLL_COMPLETED;
}

static slime_task_poll_t wait_long_timer_task(slime_task_frame_t *frame, void *arg) {
    (void)frame;
    _Atomic int *rc_out = (_Atomic int *)arg;
    int rc = slime_task_wait_fds(NULL, NULL, NULL, 0, now_ns() + 10000000000ULL);
    atomic_store_explicit(rc_out, rc, memory_order_release);
    return rc == -2 ? SLIME_POLL_CANCELLED : SLIME_POLL_COMPLETED;
}

static void test_wait_fds_edges(slime_io_driver_t driver, const char *name) {
    slime_task_pool_t *pool = slime_task_pool_create(1, NULL, NULL);
    assert(pool);
    if (!slime_task_pool_set_io_driver(pool, driver)) {
        slime_task_pool_destroy(pool);
        return;
    }
    /* Earlier deadline must preempt an already-sleeping 10s timer. */
    {
        slime_task_scope_t *sl = slime_task_scope_create(pool);
        slime_task_scope_t *ss = slime_task_scope_create(pool);
        _Atomic int long_rc = 99;
        uint64_t short_ms = 0;
        assert(slime_task_scope_spawn_fiber(sl, 0, "long", wait_long_timer_task, &long_rc));
        struct timespec pause = { 0, 20000000 };
        nanosleep(&pause, NULL);
        assert(slime_task_scope_spawn_fiber(ss, 0, "short", wait_fds_zero_timer, &short_ms));
        assert(slime_task_scope_join_all(ss, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(short_ms < 500ULL);
        slime_task_scope_cancel_all(sl);
        assert(slime_task_scope_join_all(sl, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(atomic_load(&long_rc) == -2);
        slime_task_scope_destroy(ss);
        slime_task_scope_destroy(sl);
    }

    /* >128 fds (heap path) with duplicate fd at positions 0 and 159. */
    {
        enum { N = 160 };
        int pairs[N][2];
        int fds[N];
        short evs[N];
        short revs[N];
        for (int i = 0; i < N; i++) {
            assert(socketpair(AF_UNIX, SOCK_STREAM, 0, pairs[i]) == 0);
            set_nonblock(pairs[i][0]);
            set_nonblock(pairs[i][1]);
            fds[i] = (i == N - 1) ? pairs[0][0] : pairs[i][0];
            evs[i] = POLLIN;
            revs[i] = 0;
        }
        many_fds_arg_t arg = { fds, evs, revs, N, -99 };
        slime_task_scope_t *s = slime_task_scope_create(pool);
        assert(slime_task_scope_spawn_fiber(s, 0, "many", wait_many_fds_task, &arg));
        struct timespec pause = { 0, 20000000 };
        nanosleep(&pause, NULL);
        char b = 'Z';
        assert(write(pairs[0][1], &b, 1) == 1);
        assert(slime_task_scope_join_all(s, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(arg.rc == 0);
        assert((revs[0] & POLLIN) && (revs[N - 1] & POLLIN));
        slime_task_scope_destroy(s);
        for (int i = 0; i < N; i++) {
            close(pairs[i][0]);
            close(pairs[i][1]);
        }
    }

    /* Non-fiber deadline_ns == 0 / invalid fd checks. */
    assert(slime_task_wait_fd(-1, POLLIN, now_ns() + 1000000ULL, NULL) == 1);
    slime_task_pool_destroy(pool);
    printf("PASS test_wait_fds_edges[%s]\n", name);
}

/* ---------- 3. Owned-buffer read/write cancel, shorten, EBADF, and EOF ---------- */

typedef struct {
    int fd;
    size_t len;
    uint64_t dl_offset_ns;
    int rc;
    size_t out_n;
    int out_err;
} owned_io_arg_t;

static slime_task_poll_t owned_read_task(slime_task_frame_t *frame, void *arg) {
    (void)frame;
    owned_io_arg_t *a = (owned_io_arg_t *)arg;
    uint8_t *buf = (uint8_t *)malloc(a->len ? a->len : 1);
    assert(buf);
    memset(buf, 0xAA, a->len ? a->len : 1);
    uint64_t dl = a->dl_offset_ns == UINT64_MAX ? UINT64_MAX
                : a->dl_offset_ns == 0 ? 0
                : now_ns() + a->dl_offset_ns;
    a->rc = slime_task_io_read_owned(a->fd, buf, a->len, dl, &a->out_n, &a->out_err);
    /* Immediately poison & free caller buffer so ASan catches any late kernel write. */
    memset(buf, 0xDD, a->len ? a->len : 1);
    free(buf);
    return a->rc == -2 || a->rc == -3 ? SLIME_POLL_CANCELLED : SLIME_POLL_COMPLETED;
}

static void test_owned_io_cancel_storm(slime_io_driver_t driver, const char *name) {
    slime_task_pool_t *pool = slime_task_pool_create(2, NULL, NULL);
    assert(pool);
    if (!slime_task_pool_set_io_driver(pool, driver)) {
        slime_task_pool_destroy(pool);
        return;
    }

    /* Repeatedly start owned reads on quiet sockets, cancel or time out, then write into peer. */
    for (int i = 0; i < 40; i++) {
        int sv[2];
        assert(socketpair(AF_UNIX, SOCK_STREAM, 0, sv) == 0);
        set_nonblock(sv[0]);
        set_nonblock(sv[1]);
        owned_io_arg_t arg = {
            .fd = sv[0],
            .len = (i % 3 == 0) ? 0 : (size_t)(64 + i * 37),
            .dl_offset_ns = (i % 2 == 0) ? UINT64_MAX : 5000000ULL,
            .rc = -99,
        };
        slime_task_scope_t *s = slime_task_scope_create(pool);
        assert(slime_task_scope_spawn_fiber(s, 0, "ord", owned_read_task, &arg));
        if (i % 4 == 0) {
            for (int tries = 0; tries < 100 && slime_task_pool_parked_count(pool) == 0; tries++) {
                struct timespec p = { 0, 1000000 };
                nanosleep(&p, NULL);
            }
            slime_task_cancel_fd(sv[0]);
        } else if (i % 2 == 0) {
            struct timespec p = { 0, 1000000 };
            nanosleep(&p, NULL);
            slime_task_scope_cancel_all(s);
        }
        assert(slime_task_scope_join_all(s, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        /* Deliver bytes AFTER caller freed its buffer. */
        uint8_t payload[64];
        memset(payload, 0x5A, sizeof(payload));
        (void)write(sv[1], payload, sizeof(payload));
        slime_task_scope_destroy(s);
        close(sv[0]);
        close(sv[1]);
    }

    /* Invalid / closed fd must fail promptly (not hang until deadline). */
    {
        int sv[2];
        assert(socketpair(AF_UNIX, SOCK_STREAM, 0, sv) == 0);
        close(sv[0]);
        close(sv[1]);
        owned_io_arg_t arg = { .fd = sv[0], .len = 16, .dl_offset_ns = 2000000000ULL, .rc = -99 };
        slime_task_scope_t *s = slime_task_scope_create(pool);
        uint64_t t0 = now_ns();
        assert(slime_task_scope_spawn_fiber(s, 0, "badfd", owned_read_task, &arg));
        assert(slime_task_scope_join_all(s, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        uint64_t ms = (now_ns() - t0) / 1000000ULL;
        printf("[probe badfd %s] rc=%d errno=%d elapsed_ms=%llu\n",
               name, arg.rc, arg.out_err, (unsigned long long)ms);
        assert(ms < 1000ULL);
        slime_task_scope_destroy(s);
    }

    /* Also test POLL_ADD on a regular file fd? No, io_uring POLL_ADD on /dev/null or bad fd in wait_fd. */
    slime_task_pool_destroy(pool);
    printf("PASS test_owned_io_cancel_storm[%s]\n", name);
}

/* ---------- 4. Blocking adapter stall, cancel queued vs in-flight, and shared admission ---------- */

typedef struct {
    _Atomic int started;
    _Atomic int release;
    _Atomic int destroyed;
    _Atomic int ran;
} blk_latch_t;

static int blk_stall_fn(void *ctx) {
    blk_latch_t *l = (blk_latch_t *)ctx;
    atomic_fetch_add(&l->ran, 1);
    atomic_store(&l->started, 1);
    while (!atomic_load(&l->release)) {
        struct timespec p = { 0, 2000000 };
        nanosleep(&p, NULL);
    }
    return 123;
}

static void blk_destroy_fn(void *ctx) {
    blk_latch_t *l = (blk_latch_t *)ctx;
    atomic_fetch_add(&l->destroyed, 1);
}

typedef struct {
    slime_task_pool_t *pool;
    blk_latch_t *latch;
    uint64_t dl_ns;
    int rc;
    int out_rc;
} blk_task_arg_t;

static slime_task_poll_t blk_runner_task(slime_task_frame_t *frame, void *arg) {
    (void)frame;
    blk_task_arg_t *a = (blk_task_arg_t *)arg;
    a->rc = slime_task_run_blocking(a->pool, blk_stall_fn, a->latch, blk_destroy_fn, a->dl_ns, &a->out_rc);
    return a->rc == -2 ? SLIME_POLL_CANCELLED : SLIME_POLL_COMPLETED;
}

typedef struct {
    _Atomic int *concurrent_cpu;
    _Atomic int *max_cpu;
    _Atomic int *stop;
} cpu_spin_arg_t;

static slime_task_poll_t cpu_spin_task(slime_task_frame_t *frame, void *arg) {
    (void)frame;
    cpu_spin_arg_t *a = (cpu_spin_arg_t *)arg;
    while (!atomic_load_explicit(a->stop, memory_order_relaxed)) {
        int cur = atomic_fetch_add(a->concurrent_cpu, 1) + 1;
        int prev = atomic_load(a->max_cpu);
        while (cur > prev && !atomic_compare_exchange_weak(a->max_cpu, &prev, cur)) {}
        struct timespec p = { 0, 1000000 };
        nanosleep(&p, NULL);
        atomic_fetch_sub(a->concurrent_cpu, 1);
    }
    return SLIME_POLL_COMPLETED;
}

static void test_blocking_adapter_and_admission(void) {
    slime_task_pool_t *pool = slime_task_pool_create(2, NULL, NULL);
    assert(pool);
    /* Shared admission = 3 (reserves 1 CPU slot -> max 2 concurrent blocking helpers),
     * max_helpers = 2, max_queue = 2 */
    assert(slime_task_pool_configure_admission(pool, 3, 2, 2));

    /* Calling get_stats on a fresh pool must NOT spawn helpers or change cap. */
    slime_task_pool_stats_t st;
    slime_task_pool_get_stats(pool, &st);
    assert(st.helper_count == 0 && st.helper_cap == 2 && st.blocking_queue_cap == 2);
    assert(strcmp(st.io_driver, "auto") == 0);

    blk_latch_t l1 = {0}, l2 = {0}, lq1 = {0}, lq2 = {0}, lq3 = {0};
    blk_task_arg_t a1 = { pool, &l1, UINT64_MAX, -99, 0 };
    blk_task_arg_t a2 = { pool, &l2, UINT64_MAX, -99, 0 };
    blk_task_arg_t aq1 = { pool, &lq1, UINT64_MAX, -99, 0 };
    blk_task_arg_t aq2 = { pool, &lq2, UINT64_MAX, -99, 0 };
    blk_task_arg_t aq3 = { pool, &lq3, UINT64_MAX, -99, 0 };

    slime_task_scope_t *s_in = slime_task_scope_create(pool);
    slime_task_scope_t *s_q = slime_task_scope_create(pool);
    assert(slime_task_scope_spawn_fiber(s_in, 0, "b1", blk_runner_task, &a1));
    assert(slime_task_scope_spawn_fiber(s_in, 0, "b2", blk_runner_task, &a2));
    while (!atomic_load(&l1.started) || !atomic_load(&l2.started)) {
        struct timespec p = { 0, 2000000 };
        nanosleep(&p, NULL);
    }

    /* Queue 2 jobs (fills max_queue=2), then 3rd must reject with -3. */
    assert(slime_task_scope_spawn_fiber(s_q, 0, "q1", blk_runner_task, &aq1));
    assert(slime_task_scope_spawn_fiber(s_q, 0, "q2", blk_runner_task, &aq2));
    for (int tries = 0; tries < 50; tries++) {
        slime_task_pool_get_stats(pool, &st);
        if (st.blocking_queue_len == 2) break;
        struct timespec p = { 0, 2000000 };
        nanosleep(&p, NULL);
    }
    assert(st.blocking_queue_len == 2 && st.helper_count == 2);

    /* While ALL blocking helpers are stalled, a timer must fire promptly AND CPU admission check! */
    slime_task_scope_t *s_t = slime_task_scope_create(pool);
    uint64_t t_ms = 0;
    assert(slime_task_scope_spawn_fiber(s_t, 0, "timer", wait_fds_zero_timer, &t_ms));
    assert(slime_task_scope_join_all(s_t, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(t_ms < 400ULL);
    slime_task_scope_destroy(s_t);

    /* Submit overflow 3rd queued job -> rejected with -3, destroyed exactly once, never ran. */
    slime_task_scope_t *s_ov = slime_task_scope_create(pool);
    assert(slime_task_scope_spawn_fiber(s_ov, 0, "ov", blk_runner_task, &aq3));
    assert(slime_task_scope_join_all(s_ov, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(aq3.rc == -3 && atomic_load(&lq3.ran) == 0 && atomic_load(&lq3.destroyed) == 1);
    slime_task_scope_destroy(s_ov);

    /* Probe shared admission budget: with active_blocking==2 and max_admission==3,
     * CPU parallelism MUST stay bounded to <= 1 (total <= 3). */
    slime_task_scope_t *s_cpu = slime_task_scope_create(pool);
    _Atomic int cur_cpu = 0, max_cpu = 0, stop_cpu = 0;
    cpu_spin_arg_t ca = { &cur_cpu, &max_cpu, &stop_cpu };
    assert(slime_task_scope_spawn_fiber(s_cpu, 0, "cpu1", cpu_spin_task, &ca));
    assert(slime_task_scope_spawn_fiber(s_cpu, 0, "cpu2", cpu_spin_task, &ca));
    struct timespec p = { 0, 30000000 };
    nanosleep(&p, NULL);
    int observed_max_cpu = atomic_load(&max_cpu);
    atomic_store(&stop_cpu, 1);
    assert(slime_task_scope_join_all(s_cpu, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    slime_task_scope_destroy(s_cpu);
    printf("[probe shared_admission] max_admission=3 active_blocking=2 observed_max_cpu=%d (total=%d)\n",
           observed_max_cpu, observed_max_cpu + 2);
    assert(observed_max_cpu <= 1);

    /* Cancel queued jobs BEFORE releasing stalled helpers -> must NOT run and destroyed once! */
    slime_task_scope_cancel_all(s_q);
    assert(slime_task_scope_join_all(s_q, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(aq1.rc == -2 && aq2.rc == -2);
    assert(atomic_load(&lq1.ran) == 0 && atomic_load(&lq2.ran) == 0);
    assert(atomic_load(&lq1.destroyed) == 1 && atomic_load(&lq2.destroyed) == 1);
    slime_task_scope_destroy(s_q);

    /* Cancel in-flight helper l1 while still stalled -> returns -2 immediately, NOT destroyed yet! */
    slime_task_scope_cancel_all(s_in);
    assert(slime_task_scope_join_all(s_in, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(a1.rc == -2 && a2.rc == -2);
    assert(atomic_load(&l1.destroyed) == 0 && atomic_load(&l2.destroyed) == 0);

    /* Release stalled helpers -> destroy runs cleanly once worker exits. */
    atomic_store(&l1.release, 1);
    atomic_store(&l2.release, 1);
    slime_task_scope_destroy(s_in);
    slime_task_pool_destroy(pool);
    assert(atomic_load(&l1.destroyed) == 1 && atomic_load(&l2.destroyed) == 1);
    puts("PASS test_blocking_adapter_and_admission");
}

/* ---------- 5. Reactor progress under compute-pressure fibers (1, 2, 4 workers) ---------- */

typedef struct {
    _Atomic int *stop;
} yield_spin_arg_t;

static slime_task_poll_t yield_spin_task(slime_task_frame_t *frame, void *arg) {
    (void)frame;
    yield_spin_arg_t *a = (yield_spin_arg_t *)arg;
    if (!atomic_load_explicit(a->stop, memory_order_relaxed)) {
        return SLIME_POLL_YIELDED;
    }
    return SLIME_POLL_COMPLETED;
}

static void test_compute_pressure_fairness(size_t workers) {
    slime_task_pool_t *pool = slime_task_pool_create(workers, NULL, NULL);
    assert(pool);
    slime_task_scope_t *s_cpu = slime_task_scope_create(pool);
    slime_task_scope_t *s_io = slime_task_scope_create(pool);
    _Atomic int stop = 0;
    yield_spin_arg_t ya = { &stop };
    for (size_t i = 0; i < workers * 4; i++) {
        assert(slime_task_scope_spawn(s_cpu, 0, "spin", yield_spin_task, &ya));
    }
    uint64_t elapsed_ms = 0;
    assert(slime_task_scope_spawn_fiber(s_io, 0, "io_timer", wait_fds_zero_timer, &elapsed_ms));
    assert(slime_task_scope_join_all(s_io, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    atomic_store(&stop, 1);
    assert(slime_task_scope_join_all(s_cpu, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(elapsed_ms < 1000ULL);
    slime_task_scope_destroy(s_io);
    slime_task_scope_destroy(s_cpu);
    slime_task_pool_destroy(pool);
    printf("PASS test_compute_pressure_fairness[workers=%zu] timer_ms=%llu\n",
           workers, (unsigned long long)elapsed_ms);
}

int main(void) {
    test_blk_cancel_precedence();
#if defined(__APPLE__)
    test_wait_fds_edges(SLIME_IO_DRIVER_KQUEUE, "kqueue");
    test_wait_fds_edges(SLIME_IO_DRIVER_POLL, "poll");
    test_owned_io_cancel_storm(SLIME_IO_DRIVER_KQUEUE, "kqueue");
    test_owned_io_cancel_storm(SLIME_IO_DRIVER_POLL, "poll");
#elif defined(__linux__)
    test_wait_fds_edges(SLIME_IO_DRIVER_IO_URING, "io_uring");
    test_wait_fds_edges(SLIME_IO_DRIVER_EPOLL, "epoll");
    test_wait_fds_edges(SLIME_IO_DRIVER_POLL, "poll");
    test_owned_io_cancel_storm(SLIME_IO_DRIVER_IO_URING, "io_uring");
    test_owned_io_cancel_storm(SLIME_IO_DRIVER_EPOLL, "epoll");
    test_owned_io_cancel_storm(SLIME_IO_DRIVER_POLL, "poll");
#endif
    test_blocking_adapter_and_admission();
    test_compute_pressure_fairness(1);
    test_compute_pressure_fairness(2);
    test_compute_pressure_fairness(4);
    puts("PASS s03_review_tasks_adversarial");
    return 0;
}
