/* One-worker Net.wait progress, cancellation and channel wake races.
 * Links the C task runtime and TCP provider directly so the explicit
 * one-worker pool setting and deterministic embedding mode stay distinct. */
#include "slime_io_v1.h"
#include "slime_tasks.h"

#include <assert.h>
#include <pthread.h>
#include <poll.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <time.h>
#include <unistd.h>

static int wait_chan_fd(void *chan) {
    return slime_chan_wake_fd((slime_chan_t *)chan);
}

static void wait_chan_arm(void *chan) {
    slime_chan_wake_arm((slime_chan_t *)chan);
}

static void wait_chan_disarm(void *chan) {
    slime_chan_wake_disarm((slime_chan_t *)chan);
}

static int wait_chan_recv(void *chan, void *out_msg) {
    return slime_chan_recv_state((slime_chan_t *)chan, out_msg);
}

static slime_wait_chan_t make_wait_chan(slime_chan_t *ch) {
    slime_wait_chan_t wc;
    wc.chan = ch;
    wc.wake_fd = wait_chan_fd;
    wc.wake_arm = wait_chan_arm;
    wc.wake_disarm = wait_chan_disarm;
    wc.try_recv = wait_chan_recv;
    return wc;
}

static slime_net_v1_t *make_loopback(uint64_t *out_listener, slime_sockaddr_t *out_bound) {
    slime_net_v1_t *net = NULL;
    assert(slime_net_v1_create_loopback(16, &net) == SLIME_IO_OK);
    slime_sockaddr_t addr = { {127, 0, 0, 1}, 0 };
    assert(slime_net_v1_tcp_listen(net, addr, out_listener, out_bound) == SLIME_IO_OK);
    return net;
}

typedef struct {
    slime_net_v1_t *net;
    uint64_t listener;
    slime_chan_t *chan;
    uint64_t deadline_ns;
    atomic_int *started;
    atomic_int *finished;
    atomic_int *other_ran;
    uint32_t kind;
    uint64_t msg;
    uint64_t stream;
    size_t ready_count;
    uint64_t ready[4];
    slime_io_err_t rc;
} wait_ctx_t;

static slime_task_poll_t wait_step(slime_task_frame_t *frame, void *arg) {
    wait_ctx_t *ctx = (wait_ctx_t *)arg;
    if (ctx->started) atomic_store_explicit(ctx->started, 1, memory_order_release);
    slime_wait_chan_t wc = make_wait_chan(ctx->chan);
    ctx->kind = 99u;
    ctx->msg = 0u;
    ctx->stream = 0u;
    ctx->ready_count = 0u;
    ctx->rc = slime_net_v1_wait(
        ctx->net, ctx->listener, NULL, 0,
        ctx->chan ? &wc : NULL,
        ctx->deadline_ns,
        &ctx->kind, &ctx->stream,
        ctx->ready, 4, &ctx->ready_count, &ctx->msg);
    if (ctx->finished) atomic_fetch_add_explicit(ctx->finished, 1, memory_order_release);
    (void)frame;
    return SLIME_POLL_COMPLETED;
}

static slime_task_poll_t signal_step(slime_task_frame_t *frame, void *arg) {
    wait_ctx_t *ctx = (wait_ctx_t *)arg;
    if (ctx->other_ran) atomic_store_explicit(ctx->other_ran, 1, memory_order_release);
    if (ctx->chan) {
        uint64_t value = 0xfeedu;
        assert(slime_chan_try_send(ctx->chan, &value) == 1);
    }
    (void)frame;
    return SLIME_POLL_COMPLETED;
}

static void sleep_ms(unsigned ms) {
    struct timespec ts = { (time_t)(ms / 1000u), (long)((ms % 1000u) * 1000000u) };
    nanosleep(&ts, NULL);
}

/* A waiting multi-descriptor Net.wait must return the sole worker to the pool. */
static int test_wait_returns_worker(void) {
    uint64_t listener = 0;
    slime_sockaddr_t bound;
    slime_net_v1_t *net = make_loopback(&listener, &bound);
    slime_task_pool_t *pool = slime_task_pool_create(1, NULL, NULL);
    assert(pool);
    slime_task_scope_t *scope = slime_task_scope_create(pool);
    atomic_int started = 0, other_ran = 0;
    wait_ctx_t wait = {
        .net = net, .listener = listener, .chan = NULL,
        .deadline_ns = slime_monotonic_now_ns() + 300000000ULL,
        .started = &started, .other_ran = NULL,
    };
    wait_ctx_t signal = { .net = net, .listener = listener, .chan = NULL, .other_ran = &other_ran };
    assert(slime_task_scope_spawn_fiber(scope, 0, "wait", wait_step, &wait));
    for (int i = 0; i < 200 && !atomic_load_explicit(&started, memory_order_acquire); i++) sleep_ms(1);
    assert(slime_task_scope_spawn_fiber(scope, 0, "signal", signal_step, &signal));
    sleep_ms(40);
    int ok = atomic_load_explicit(&other_ran, memory_order_acquire) == 1;
    if (!ok) {
        fprintf(stderr, "FAIL one-worker Net.wait blocked unrelated task\n");
        (void)slime_net_v1_listener_close(net, listener);
        slime_task_scope_cancel_all(scope);
        (void)slime_task_scope_join_all(scope, NULL, NULL, NULL);
        slime_task_scope_destroy(scope);
        slime_task_pool_destroy(pool);
        slime_net_v1_destroy(net);
        return 1;
    }
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(wait.kind == SLIME_WAIT_TIME_UP);
    slime_task_scope_destroy(scope);
    slime_task_pool_destroy(pool);
    assert(slime_net_v1_listener_close(net, listener) == SLIME_IO_OK);
    slime_net_v1_destroy(net);
    return 0;
}

/* A channel message wakes a parked Net.wait before its deadline. */
static int test_channel_message_wakes(void) {
    uint64_t listener = 0;
    slime_sockaddr_t bound;
    slime_net_v1_t *net = make_loopback(&listener, &bound);
    slime_task_pool_t *pool = slime_task_pool_create(1, NULL, NULL);
    assert(pool);
    slime_chan_t *ch = slime_chan_create(pool, 4, sizeof(uint64_t), "netwait");
    assert(ch);
    slime_task_scope_t *scope = slime_task_scope_create(pool);
    atomic_int started = 0;
    uint64_t start_ns = slime_monotonic_now_ns();
    wait_ctx_t wait = {
        .net = net, .listener = listener, .chan = ch,
        .deadline_ns = start_ns + 2000000000ULL,
        .started = &started,
    };
    wait_ctx_t signal = { .net = net, .listener = listener, .chan = ch };
    assert(slime_task_scope_spawn_fiber(scope, 0, "wait", wait_step, &wait));
    for (int i = 0; i < 200 && !atomic_load_explicit(&started, memory_order_acquire); i++) sleep_ms(1);
    assert(slime_task_scope_spawn_fiber(scope, 0, "signal", signal_step, &signal));
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    int ok = wait.rc == SLIME_IO_OK && wait.kind == SLIME_WAIT_MESSAGE && wait.msg == 0xfeedu;
    if (!ok) {
        fprintf(stderr, "FAIL Net.wait channel wake rc=%u kind=%u msg=%llu\n",
                (unsigned)wait.rc, (unsigned)wait.kind, (unsigned long long)wait.msg);
    }
    slime_task_scope_destroy(scope);
    slime_chan_destroy(ch);
    slime_task_pool_destroy(pool);
    assert(slime_net_v1_listener_close(net, listener) == SLIME_IO_OK);
    slime_net_v1_destroy(net);
    return ok ? 0 : 1;
}

/* Cancelling the scope wakes a parked Net.wait with no deadline. */
static int test_cancel_wakes(void) {
    uint64_t listener = 0;
    slime_sockaddr_t bound;
    slime_net_v1_t *net = make_loopback(&listener, &bound);
    slime_task_pool_t *pool = slime_task_pool_create(1, NULL, NULL);
    assert(pool);
    slime_task_scope_t *scope = slime_task_scope_create(pool);
    atomic_int started = 0;
    wait_ctx_t wait = {
        .net = net, .listener = listener, .chan = NULL,
        .deadline_ns = UINT64_MAX, .started = &started,
    };
    assert(slime_task_scope_spawn_fiber(scope, 0, "wait", wait_step, &wait));
    for (int i = 0; i < 200 && !atomic_load_explicit(&started, memory_order_acquire); i++) sleep_ms(1);
    sleep_ms(20);
    slime_task_scope_cancel_all(scope);
    slime_scope_status_t st = slime_task_scope_join_all(scope, NULL, NULL, NULL);
    int ok = st == SLIME_SCOPE_OK && wait.rc == SLIME_IO_OK && wait.kind == SLIME_WAIT_TIME_UP;
    if (!ok) {
        fprintf(stderr, "FAIL cancelled Net.wait status=%d rc=%u kind=%u\n",
                (int)st, (unsigned)wait.rc, (unsigned)wait.kind);
    }
    slime_task_scope_destroy(scope);
    slime_task_pool_destroy(pool);
    assert(slime_net_v1_listener_close(net, listener) == SLIME_IO_OK);
    slime_net_v1_destroy(net);
    return ok ? 0 : 1;
}

/* Repeated sends racing Net.wait registration must never lose or duplicate a message. */
static void *race_sender(void *arg) {
    slime_chan_t *ch = (slime_chan_t *)arg;
    for (uint64_t i = 1; i <= 20000u; i++) {
        int rc;
        while ((rc = slime_chan_try_send(ch, &i)) == 0) {
            struct timespec ts = { 0, 200000 };
            nanosleep(&ts, NULL);
        }
        if (rc != 1) return NULL; /* receiver failed and closed the channel */
    }
    return NULL;
}

/* A real listener can become readable while the sender races registration.
 * Queue a connection ourselves and require both event types to make progress. */
static void queue_visitor(slime_net_v1_t *net, slime_sockaddr_t bound) {
    uint64_t client;
    uint64_t deadline = slime_monotonic_now_ns() + 1000000000ULL;
    assert(slime_net_v1_tcp_connect(net, bound, deadline, &client) == SLIME_IO_OK);
    assert(slime_net_v1_tcp_close(net, client) == SLIME_IO_OK);
}

static int test_channel_race(void) {
    uint64_t listener = 0;
    slime_sockaddr_t bound;
    slime_net_v1_t *net = make_loopback(&listener, &bound);
    slime_task_pool_t *pool = slime_task_pool_create(1, NULL, NULL);
    assert(pool);
    slime_chan_t *ch = slime_chan_create(pool, 4, sizeof(uint64_t), "race");
    assert(ch);
    queue_visitor(net, bound);
    pthread_t sender;
    assert(pthread_create(&sender, NULL, race_sender, ch) == 0);

    uint64_t got = 0;
    int bad = 0, visited = 0;
    while (got < 20000u) {
        slime_wait_chan_t wc = make_wait_chan(ch);
        uint32_t kind = 99u;
        uint64_t msg = 0u, stream = 0u, ready[1] = {0};
        size_t ready_count = 0;
        uint64_t dl = slime_monotonic_now_ns() + 5000000000ULL;
        slime_io_err_t rc = slime_net_v1_wait(
            net, listener, NULL, 0, &wc, dl, &kind, &stream, ready, 1, &ready_count, &msg);
        if (rc != SLIME_IO_OK) { bad = 1; break; }
        if (kind == SLIME_WAIT_MESSAGE) {
            got++;
            if (msg != got) { bad = 1; break; }
        } else if (kind == SLIME_WAIT_VISITOR) {
            assert(stream && slime_net_v1_tcp_close(net, stream) == SLIME_IO_OK);
            visited = 1;
        } else {
            bad = 1; break;
        }
    }
    if (bad) slime_chan_close(ch, 0);
    pthread_join(sender, NULL);
    assert(visited);
    if (bad) fprintf(stderr, "FAIL channel race got=%llu\n", (unsigned long long)got);
    slime_chan_destroy(ch);
    slime_task_pool_destroy(pool);
    assert(slime_net_v1_listener_close(net, listener) == SLIME_IO_OK);
    slime_net_v1_destroy(net);
    return bad ? 1 : 0;
}

/* Two waiters sharing one reactor: the contended waiter still parks. */
static int test_contended_waiters_park(void) {
    slime_sockaddr_t bound_a = { {127, 0, 0, 1}, 0 };
    slime_sockaddr_t bound_b = { {127, 0, 0, 1}, 0 };
    uint64_t listener_a = 0, listener_b = 0;
    slime_net_v1_t *net = NULL;
    assert(slime_net_v1_create_loopback(16, &net) == SLIME_IO_OK);
    assert(slime_net_v1_tcp_listen(net, bound_a, &listener_a, &bound_a) == SLIME_IO_OK);
    assert(slime_net_v1_tcp_listen(net, bound_b, &listener_b, &bound_b) == SLIME_IO_OK);
    slime_task_pool_t *pool = slime_task_pool_create(1, NULL, NULL);
    assert(pool);
    slime_task_scope_t *scope = slime_task_scope_create(pool);
    atomic_int started_a = 0, started_b = 0, finished = 0;
    wait_ctx_t wait_a = {
        .net = net, .listener = listener_a, .deadline_ns = slime_monotonic_now_ns() + 300000000ULL,
        .started = &started_a, .finished = &finished,
    };
    wait_ctx_t wait_b = {
        .net = net, .listener = listener_b, .deadline_ns = slime_monotonic_now_ns() + 300000000ULL,
        .started = &started_b, .finished = &finished,
    };
    assert(slime_task_scope_spawn_fiber(scope, 0, "wait-a", wait_step, &wait_a));
    assert(slime_task_scope_spawn_fiber(scope, 0, "wait-b", wait_step, &wait_b));
    for (int i = 0; i < 200 && (atomic_load_explicit(&started_b, memory_order_acquire) == 0); i++) sleep_ms(1);
    sleep_ms(30);
    uint64_t client_a = 0, client_b = 0;
    uint64_t cdl = slime_monotonic_now_ns() + 1000000000ULL;
    assert(slime_net_v1_tcp_connect(net, bound_a, cdl, &client_a) == SLIME_IO_OK);
    int ok = 1;
    for (int i = 0; i < 150 && atomic_load_explicit(&finished, memory_order_acquire) < 1; i++) sleep_ms(1);
    if (atomic_load_explicit(&finished, memory_order_acquire) < 1) ok = 0;
    assert(slime_net_v1_tcp_connect(net, bound_b, cdl, &client_b) == SLIME_IO_OK);
    for (int i = 0; i < 150 && atomic_load_explicit(&finished, memory_order_acquire) < 2; i++) sleep_ms(1);
    if (atomic_load_explicit(&finished, memory_order_acquire) < 2) ok = 0;
    slime_scope_status_t st = slime_task_scope_join_all(scope, NULL, NULL, NULL);
    ok = ok && st == SLIME_SCOPE_OK && wait_a.kind == SLIME_WAIT_VISITOR && wait_b.kind == SLIME_WAIT_VISITOR;
    if (!ok) {
        fprintf(stderr, "FAIL contended Net.waiters status=%d finished=%d kinds=%u,%u\n",
                (int)st, atomic_load_explicit(&finished, memory_order_acquire),
                (unsigned)wait_a.kind, (unsigned)wait_b.kind);
    }
    if (wait_a.stream) (void)slime_net_v1_tcp_close(net, wait_a.stream);
    if (wait_b.stream) (void)slime_net_v1_tcp_close(net, wait_b.stream);
    if (client_a) (void)slime_net_v1_tcp_close(net, client_a);
    if (client_b) (void)slime_net_v1_tcp_close(net, client_b);
    slime_task_scope_destroy(scope);
    slime_task_pool_destroy(pool);
    assert(slime_net_v1_listener_close(net, listener_a) == SLIME_IO_OK);
    assert(slime_net_v1_listener_close(net, listener_b) == SLIME_IO_OK);
    slime_net_v1_destroy(net);
    return ok ? 0 : 1;
}

/* Cancelling two contended waiters removes both multi-fd registrations. */
static int test_cancel_contended_waiters(void) {
    slime_sockaddr_t bound_a = { {127, 0, 0, 1}, 0 };
    slime_sockaddr_t bound_b = { {127, 0, 0, 1}, 0 };
    uint64_t listener_a = 0, listener_b = 0;
    slime_net_v1_t *net = NULL;
    assert(slime_net_v1_create_loopback(16, &net) == SLIME_IO_OK);
    assert(slime_net_v1_tcp_listen(net, bound_a, &listener_a, &bound_a) == SLIME_IO_OK);
    assert(slime_net_v1_tcp_listen(net, bound_b, &listener_b, &bound_b) == SLIME_IO_OK);
    slime_task_pool_t *pool = slime_task_pool_create(1, NULL, NULL);
    assert(pool);
    slime_task_scope_t *scope = slime_task_scope_create(pool);
    atomic_int started_a = 0, started_b = 0;
    wait_ctx_t wait_a = { .net = net, .listener = listener_a, .deadline_ns = UINT64_MAX, .started = &started_a };
    wait_ctx_t wait_b = { .net = net, .listener = listener_b, .deadline_ns = UINT64_MAX, .started = &started_b };
    assert(slime_task_scope_spawn_fiber(scope, 0, "wait-a", wait_step, &wait_a));
    assert(slime_task_scope_spawn_fiber(scope, 0, "wait-b", wait_step, &wait_b));
    for (int i = 0; i < 200 && !atomic_load_explicit(&started_b, memory_order_acquire); i++) sleep_ms(1);
    sleep_ms(20);
    slime_task_scope_cancel_all(scope);
    slime_scope_status_t st = slime_task_scope_join_all(scope, NULL, NULL, NULL);
    int ok = st == SLIME_SCOPE_OK && wait_a.kind == SLIME_WAIT_TIME_UP && wait_b.kind == SLIME_WAIT_TIME_UP;
    if (!ok) fprintf(stderr, "FAIL cancelled contended waiters status=%d kinds=%u,%u\n",
                     (int)st, (unsigned)wait_a.kind, (unsigned)wait_b.kind);
    slime_task_scope_destroy(scope);
    slime_task_pool_destroy(pool);
    assert(slime_net_v1_listener_close(net, listener_a) == SLIME_IO_OK);
    assert(slime_net_v1_listener_close(net, listener_b) == SLIME_IO_OK);
    slime_net_v1_destroy(net);
    return ok ? 0 : 1;
}

typedef struct {
    slime_net_v1_t *net;
    uint64_t listener;
    slime_chan_t *chan;
    uint64_t count;
    uint64_t got;
    int bad;
} fiber_race_ctx_t;

static slime_task_poll_t fiber_race_step(slime_task_frame_t *frame, void *arg) {
    fiber_race_ctx_t *ctx = (fiber_race_ctx_t *)arg;
    int visited = 0;
    while (ctx->got < ctx->count) {
        slime_wait_chan_t wc = make_wait_chan(ctx->chan);
        uint32_t kind = 99u;
        uint64_t msg = 0u, stream = 0u, ready[1] = {0};
        size_t ready_count = 0;
        uint64_t dl = slime_monotonic_now_ns() + 5000000000ULL;
        slime_io_err_t rc = slime_net_v1_wait(
            ctx->net, ctx->listener, NULL, 0, &wc, dl, &kind, &stream, ready, 1, &ready_count, &msg);
        if (rc != SLIME_IO_OK) { ctx->bad = 1; break; }
        if (kind == SLIME_WAIT_MESSAGE) {
            ctx->got++;
            if (msg != ctx->got) { ctx->bad = 1; break; }
        } else if (kind == SLIME_WAIT_VISITOR) {
            assert(stream && slime_net_v1_tcp_close(ctx->net, stream) == SLIME_IO_OK);
            visited = 1;
        } else {
            ctx->bad = 1;
            break;
        }
    }
    assert(visited);
    (void)frame;
    return SLIME_POLL_COMPLETED;
}

/* Fiber-parked Net.wait loops racing a sender thread. */
static int test_channel_race_parked(void) {
    uint64_t listener = 0;
    slime_sockaddr_t bound;
    slime_net_v1_t *net = make_loopback(&listener, &bound);
    slime_task_pool_t *pool = slime_task_pool_create(1, NULL, NULL);
    assert(pool);
    slime_chan_t *ch = slime_chan_create(pool, 4, sizeof(uint64_t), "fiber-race");
    assert(ch);
    queue_visitor(net, bound);
    slime_task_scope_t *scope = slime_task_scope_create(pool);
    fiber_race_ctx_t ctx = { net, listener, ch, 20000u, 0u, 0 };
    assert(slime_task_scope_spawn_fiber(scope, 0, "wait-race", fiber_race_step, &ctx));
    pthread_t sender;
    assert(pthread_create(&sender, NULL, race_sender, ch) == 0);
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    if (ctx.bad) slime_chan_close(ch, 0);
    pthread_join(sender, NULL);
    int ok = !ctx.bad && ctx.got == ctx.count;
    if (!ok) fprintf(stderr, "FAIL parked channel race got=%llu bad=%d\n",
                     (unsigned long long)ctx.got, ctx.bad);
    slime_task_scope_destroy(scope);
    slime_chan_destroy(ch);
    slime_task_pool_destroy(pool);
    assert(slime_net_v1_listener_close(net, listener) == SLIME_IO_OK);
    slime_net_v1_destroy(net);
    return ok ? 0 : 1;
}

static int g_fd = -1;
static int g_wait_result = 99;
static short g_wait_ready = 0;

static slime_task_poll_t wait_fd_step(slime_task_frame_t *frame, void *arg) {
    (void)arg;
    g_wait_result = slime_task_wait_fd(g_fd, POLLIN, UINT64_MAX, &g_wait_ready);
    return frame->cancelled ? SLIME_POLL_CANCELLED : SLIME_POLL_COMPLETED;
}

/* Explicit one-worker mode parks fibers; deterministic embedding mode reports unhandled I/O. */
static int test_one_worker_vs_deterministic(void) {
    int fd[2];
    assert(socketpair(AF_UNIX, SOCK_STREAM, 0, fd) == 0);
    slime_task_pool_t *pool = slime_task_pool_create(1, NULL, NULL);
    assert(pool);
    g_fd = fd[0];
    g_wait_result = 99;
    slime_task_scope_t *scope = slime_task_scope_create(pool);
    assert(slime_task_scope_spawn_fiber(scope, 0, "wait", wait_fd_step, NULL));
    for (int i = 0; i < 200 && slime_task_pool_parked_count(pool) != 1; i++) sleep_ms(1);
    int parked = slime_task_pool_parked_count(pool) == 1;
    assert(write(fd[1], "x", 1) == 1);
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    int ok = parked && g_wait_result == 0 && (g_wait_ready & POLLIN);
    slime_task_scope_destroy(scope);
    slime_task_pool_destroy(pool);

    slime_task_pool_t *det = slime_task_pool_create(0, NULL, NULL);
    assert(det);
    g_wait_result = 99;
    slime_task_scope_t *dscope = slime_task_scope_create(det);
    assert(slime_task_scope_spawn_fiber(dscope, 0, "wait", wait_fd_step, NULL));
    assert(slime_task_scope_join_all(dscope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    ok = ok && g_wait_result == 1 && slime_task_pool_parked_count(det) == 0;
    slime_task_scope_destroy(dscope);
    slime_task_pool_destroy(det);
    close(fd[0]);
    close(fd[1]);
    if (!ok) fprintf(stderr, "FAIL explicit one-worker vs deterministic distinction\n");
    return ok ? 0 : 1;
}

/* Cancelling one waiter must leave the shared channel armed for its sibling.
 * Run both orders so the surviving waiter uses each of the two reactor paths. */
static int test_cancel_shared_channel(int cancelled, size_t workers) {
    slime_net_v1_t *net = NULL;
    assert(slime_net_v1_create_loopback(16, &net) == SLIME_IO_OK);
    slime_task_pool_t *pool = workers ? slime_task_pool_create(workers, NULL, NULL) : slime_task_pool_create_default();
    assert(pool);
    slime_chan_t *ch = slime_chan_create(pool, 1, sizeof(uint64_t), "shared");
    assert(ch);
    slime_task_scope_t *scopes[2];
    wait_ctx_t waits[2];
    uint64_t deadline = slime_monotonic_now_ns() + 2000000000ULL;
    for (size_t i = 0; i < 2; i++) {
        scopes[i] = slime_task_scope_create(pool);
        waits[i] = (wait_ctx_t){.net = net, .chan = ch, .deadline_ns = deadline};
        assert(slime_task_scope_spawn_fiber(scopes[i], 0, "shared wait", wait_step, &waits[i]));
        while (slime_task_pool_parked_count(pool) != i + 1) {
            assert(slime_monotonic_now_ns() < deadline);
            sleep_ms(1);
        }
    }

    slime_task_scope_cancel_all(scopes[cancelled]);
    assert(slime_task_scope_join_all(scopes[cancelled], NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(waits[cancelled].kind == SLIME_WAIT_TIME_UP);
    assert(slime_task_pool_parked_count(pool) == 1);
    uint64_t value = 42;
    assert(slime_chan_try_send(ch, &value) == 1);
    int survivor = 1 - cancelled;
    assert(slime_task_scope_join_all(scopes[survivor], NULL, NULL, NULL) == SLIME_SCOPE_OK);
    wait_ctx_t *w = &waits[survivor];
    int ok = w->rc == SLIME_IO_OK && w->kind == SLIME_WAIT_MESSAGE && w->msg == value;
    if (!ok) {
        uint64_t pending = 0;
        int queued = slime_chan_recv_state(ch, &pending);
        fprintf(stderr, "FAIL shared waiter %d: rc=%u kind=%u queued=%d value=%llu\n",
                survivor, (unsigned)w->rc, w->kind, queued, (unsigned long long)pending);
    }
    slime_task_scope_destroy(scopes[0]);
    slime_task_scope_destroy(scopes[1]);
    slime_chan_destroy(ch);
    slime_task_pool_destroy(pool);
    slime_net_v1_destroy(net);
    return ok ? 0 : 1;
}

/* The second waiter loses its only event source when the channel is closed.
 * A deadline-only wait must still yield and respond to cancellation. */
static void test_empty_wait_set(void) {
    slime_net_v1_t *net = NULL;
    assert(slime_net_v1_create_loopback(16, &net) == SLIME_IO_OK);
    slime_task_pool_t *pool = slime_task_pool_create(1, NULL, NULL);
    slime_task_scope_t *scope = slime_task_scope_create(pool);
    slime_chan_t *closed = slime_chan_create(pool, 1, sizeof(uint64_t), "closed");
    slime_chan_close(closed, 0);
    uint64_t deadline = slime_monotonic_now_ns() + 2000000000ULL;
    wait_ctx_t waits[2];
    for (size_t i = 0; i < 2; i++) {
        waits[i] = (wait_ctx_t){.net = net, .chan = closed, .deadline_ns = deadline};
        assert(slime_task_scope_spawn_fiber(scope, 0, "empty set", wait_step, &waits[i]));
        while (slime_task_pool_parked_count(pool) != i + 1) {
            assert(slime_monotonic_now_ns() < deadline);
            sleep_ms(1);
        }
    }
    slime_task_scope_cancel_all(scope);
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(slime_monotonic_now_ns() < deadline);
    for (size_t i = 0; i < 2; i++) {
        assert(waits[i].rc == SLIME_IO_OK && waits[i].kind == SLIME_WAIT_TIME_UP);
    }
    slime_chan_destroy(closed);
    slime_task_scope_destroy(scope);
    slime_task_pool_destroy(pool);
    slime_net_v1_destroy(net);
}

static unsigned wait_calls;

static int count_waits(int fd, short events, uint64_t deadline, short *revents) {
    (void)fd; (void)events; (void)deadline; (void)revents;
    return ++wait_calls > 2 ? -1 : 1;
}

/* Reusing a reactor must neither forget an earlier listener nor spin on
 * a readable socket that is no longer part of the caller's wait set. */
static void test_switch_interest(void) {
    uint64_t a, b, stream;
    slime_sockaddr_t addr_a, addr_b = {{127, 0, 0, 1}, 0};
    slime_net_v1_t *net = make_loopback(&a, &addr_a);
    assert(slime_net_v1_tcp_listen(net, addr_b, &b, &addr_b) == SLIME_IO_OK);
    uint32_t kind;
    for (int i = 0; i < 3; i++) {
        queue_visitor(net, i == 1 ? addr_b : addr_a);
        assert(slime_net_v1_wait(net, i == 1 ? b : a, NULL, 0, NULL, 0,
            &kind, &stream, NULL, 0, NULL, NULL) == SLIME_IO_OK);
        assert(kind == SLIME_WAIT_VISITOR);
        if (i != 2) assert(slime_net_v1_tcp_close(net, stream) == SLIME_IO_OK);
    }
    size_t count;
    uint64_t ready;
    assert(slime_net_v1_wait(net, 0, &stream, 1, NULL, slime_monotonic_now_ns() + 1000000000ULL,
        &kind, NULL, &ready, 1, &count, NULL) == SLIME_IO_OK);
    assert(kind == SLIME_WAIT_READY && count == 1 && ready == 0);
    slime_net_v1_set_wait_hook(count_waits);
    assert(slime_net_v1_wait(net, 0, NULL, 0, NULL, slime_monotonic_now_ns() + 10000000ULL,
        &kind, NULL, NULL, 0, NULL, NULL) == SLIME_IO_OK);
    assert(kind == SLIME_WAIT_TIME_UP);
    slime_net_v1_set_wait_hook(slime_task_wait_fd);
    assert(slime_net_v1_tcp_close(net, stream) == SLIME_IO_OK);
    assert(slime_net_v1_listener_close(net, a) == SLIME_IO_OK);
    assert(slime_net_v1_listener_close(net, b) == SLIME_IO_OK);
    slime_net_v1_destroy(net);
}

int main(void) {
    alarm(30);
    slime_net_v1_set_wait_hook(slime_task_wait_fd);
    slime_net_v1_set_wait_many_hook(slime_task_wait_fds);
    test_switch_interest();
    if (test_wait_returns_worker() != 0) return 1;
    if (test_channel_message_wakes() != 0) return 1;
    if (test_cancel_wakes() != 0) return 1;
    if (test_contended_waiters_park() != 0) return 1;
    if (test_cancel_contended_waiters() != 0) return 1;
    test_empty_wait_set();
    const size_t workers[] = {1, 2, 4, 0};
    for (size_t i = 0; i < sizeof(workers) / sizeof(workers[0]); i++) {
        if (test_cancel_shared_channel(0, workers[i]) != 0) return 1;
        if (test_cancel_shared_channel(1, workers[i]) != 0) return 1;
    }
    if (test_channel_race() != 0) return 1;
    if (test_channel_race_parked() != 0) return 1;
    if (test_one_worker_vs_deterministic() != 0) return 1;
    puts("PASS net wait tasks: one worker parks, channel wake, cancellation, race, modes");
    return 0;
}
