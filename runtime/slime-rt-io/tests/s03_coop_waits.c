/* S03 contract, stress, memory, and driver-throughput suite.
 * Runs the same cooperative-wait contract across every driver supported on
 * this OS (kqueue/poll on macOS; io_uring/epoll/poll on Linux; iocp/wsapoll on Windows). */
#if defined(_WIN32)
#ifndef _WIN32_WINNT
#define _WIN32_WINNT 0x0600
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <winsock2.h>
#include <ws2tcpip.h>
#include <windows.h>
#include <psapi.h>
#pragma comment(lib, "ws2_32.lib")
#pragma comment(lib, "psapi.lib")
#else
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#include <mach/mach.h>
#elif defined(__linux__)
#define _GNU_SOURCE 1
#endif
#include <arpa/inet.h>
#include <fcntl.h>
#include <netinet/in.h>
#include <poll.h>
#include <pthread.h>
#include <sys/resource.h>
#include <sys/socket.h>
#include <sys/time.h>
#include <unistd.h>
#endif

#include "slime_io_v1.h"
#include "slime_tasks.h"

#include <assert.h>
#include <errno.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#if defined(_WIN32)
static void sleep_ms(unsigned ms) { Sleep((DWORD)ms); }

static void set_nb(int fd) {
    u_long nb = 1;
    assert(ioctlsocket((SOCKET)(intptr_t)fd, FIONBIO, &nb) == 0);
}

static void s03_pair(int out[2]) {
    SOCKET ls = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    assert(ls != INVALID_SOCKET);
    struct sockaddr_in sin;
    memset(&sin, 0, sizeof(sin));
    sin.sin_family = AF_INET;
    sin.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    sin.sin_port = 0;
    int slen = (int)sizeof(sin);
    assert(bind(ls, (struct sockaddr *)&sin, slen) == 0);
    assert(listen(ls, 1) == 0);
    assert(getsockname(ls, (struct sockaddr *)&sin, &slen) == 0);
    SOCKET c = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    assert(c != INVALID_SOCKET);
    assert(connect(c, (struct sockaddr *)&sin, slen) == 0);
    SOCKET s = accept(ls, NULL, NULL);
    closesocket(ls);
    assert(s != INVALID_SOCKET);
    int one = 1;
    (void)setsockopt(c, IPPROTO_TCP, TCP_NODELAY, (const char *)&one, (int)sizeof(one));
    (void)setsockopt(s, IPPROTO_TCP, TCP_NODELAY, (const char *)&one, (int)sizeof(one));
    out[0] = (int)(intptr_t)s;
    out[1] = (int)(intptr_t)c;
    set_nb(out[0]);
    set_nb(out[1]);
}

static int s03_read(int fd, void *buf, size_t n) {
    return recv((SOCKET)(intptr_t)fd, (char *)buf, (int)n, 0);
}
static int s03_write(int fd, const void *buf, size_t n) {
    return send((SOCKET)(intptr_t)fd, (const char *)buf, (int)n, 0);
}
static void s03_close(int fd) { closesocket((SOCKET)(intptr_t)fd); }
static int s03_poll(WSAPOLLFD *pfds, unsigned long n, int timeout_ms) {
    return WSAPoll(pfds, n, timeout_ms);
}
typedef WSAPOLLFD s03_pollfd_t;

static void mem_snapshot_bytes(size_t *out_rss, size_t *out_vsize) {
    *out_rss = 0;
    *out_vsize = 0;
    PROCESS_MEMORY_COUNTERS_EX pmc;
    memset(&pmc, 0, sizeof(pmc));
    if (GetProcessMemoryInfo(GetCurrentProcess(), (PROCESS_MEMORY_COUNTERS *)&pmc, (DWORD)sizeof(pmc))) {
        *out_rss = (size_t)pmc.WorkingSetSize;
        *out_vsize = (size_t)pmc.PrivateUsage;
    }
}
#else
static void sleep_ms(unsigned ms) {
    struct timespec ts = { (time_t)(ms / 1000u), (long)((ms % 1000u) * 1000000u) };
    nanosleep(&ts, NULL);
}

static void set_nb(int fd) {
    int fl = fcntl(fd, F_GETFL, 0);
    assert(fl >= 0 && fcntl(fd, F_SETFL, fl | O_NONBLOCK) == 0);
}

static void s03_pair(int out[2]) {
    assert(socketpair(AF_UNIX, SOCK_STREAM, 0, out) == 0);
    set_nb(out[0]);
    set_nb(out[1]);
}

static ssize_t s03_read(int fd, void *buf, size_t n) { return read(fd, buf, n); }
static ssize_t s03_write(int fd, const void *buf, size_t n) { return write(fd, buf, n); }
static void s03_close(int fd) { close(fd); }
static int s03_poll(struct pollfd *pfds, nfds_t n, int timeout_ms) { return poll(pfds, n, timeout_ms); }
typedef struct pollfd s03_pollfd_t;

static void mem_snapshot_bytes(size_t *out_rss, size_t *out_vsize) {
    *out_rss = 0;
    *out_vsize = 0;
#if defined(__APPLE__)
    struct mach_task_basic_info info;
    mach_msg_type_number_t count = MACH_TASK_BASIC_INFO_COUNT;
    if (task_info(mach_task_self(), MACH_TASK_BASIC_INFO, (task_info_t)&info, &count) == KERN_SUCCESS) {
        *out_rss = (size_t)info.resident_size;
        *out_vsize = (size_t)info.virtual_size;
    }
#elif defined(__linux__)
    FILE *f = fopen("/proc/self/statm", "r");
    if (f) {
        unsigned long vsize_pg = 0, rss_pg = 0;
        if (fscanf(f, "%lu %lu", &vsize_pg, &rss_pg) == 2) {
            long ps = sysconf(_SC_PAGESIZE);
            if (ps > 0) {
                *out_vsize = (size_t)vsize_pg * (size_t)ps;
                *out_rss = (size_t)rss_pg * (size_t)ps;
            }
        }
        fclose(f);
    }
#endif
}
#endif

/* ---------- 1. Owned-buffer cancellation & readiness contract ---------- */
typedef struct {
    int rfd;
    int wfd;
    atomic_int started;
    atomic_int done;
    int rc;
    size_t got;
    uint64_t dl;
} owned_ctx_t;

static slime_task_poll_t owned_read_cancel_fiber(slime_task_frame_t *frame, void *arg) {
    (void)frame;
    owned_ctx_t *c = (owned_ctx_t *)arg;
    uint8_t *buf = (uint8_t *)malloc(64);
    assert(buf != NULL);
    memset(buf, 0xAA, 64);
    atomic_store_explicit(&c->started, 1, memory_order_release);
    int err = 0;
    c->rc = slime_task_io_read_owned(c->rfd, buf, 64, c->dl, &c->got, &err);
    /* Caller frees its buffer immediately upon timeout/cancellation. */
    free(buf);
    atomic_store_explicit(&c->done, 1, memory_order_release);
    return SLIME_POLL_COMPLETED;
}

typedef struct {
    int fds[2];
    atomic_int done;
    int rc;
    size_t got;
    uint8_t out[16];
} rw_ready_ctx_t;

static slime_task_poll_t rw_ready_fiber(slime_task_frame_t *frame, void *arg) {
    (void)frame;
    rw_ready_ctx_t *c = (rw_ready_ctx_t *)arg;
    int err = 0;
    c->rc = slime_task_io_read_owned(
        c->fds[0], c->out, sizeof(c->out), slime_monotonic_now_ns() + 1000000000ULL, &c->got, &err);
    atomic_store_explicit(&c->done, 1, memory_order_release);
    return SLIME_POLL_COMPLETED;
}

/* ---------- 2. DNS hook deadline & cooperative progress ---------- */
static atomic_int g_dns_calls = 0;
static atomic_int g_dns_finished = 0;
static atomic_uint g_dns_delay_ms = 0;

static int stalled_dns_hook(
    const char *host, uint16_t port, struct sockaddr_storage **out_addrs, size_t *out_count) {
    (void)host;
    atomic_fetch_add_explicit(&g_dns_calls, 1, memory_order_relaxed);
    unsigned delay = atomic_load_explicit(&g_dns_delay_ms, memory_order_relaxed);
    if (delay > 0) sleep_ms(delay);
    struct sockaddr_storage *list = (struct sockaddr_storage *)calloc(1, sizeof(*list));
    if (!list) return -1;
    struct sockaddr_in *sin = (struct sockaddr_in *)list;
    sin->sin_family = AF_INET;
    sin->sin_port = htons(port);
    sin->sin_addr.s_addr = htonl(0x5db8d822u); /* 93.184.216.34 (non-SSRF) */
    *out_addrs = list;
    *out_count = 1;
    atomic_fetch_add_explicit(&g_dns_finished, 1, memory_order_release);
    return 0;
}

typedef struct {
    slime_net_v1_t *net;
    uint64_t dl;
    slime_io_err_t rc;
    uint64_t elapsed_ms;
    atomic_int done;
} dns_ctx_t;

static slime_task_poll_t dns_connect_fiber(slime_task_frame_t *frame, void *arg) {
    (void)frame;
    dns_ctx_t *c = (dns_ctx_t *)arg;
    uint64_t t0 = slime_monotonic_now_ns();
    uint64_t s = 0;
    c->rc = slime_net_v1_tcp_connect_host(c->net, "slow.example.com", 16, 443, c->dl, &s);
    c->elapsed_ms = (slime_monotonic_now_ns() - t0) / 1000000ULL;
    atomic_store_explicit(&c->done, 1, memory_order_release);
    return SLIME_POLL_COMPLETED;
}

typedef struct {
    uint64_t sleep_ns;
    atomic_int fired;
    uint64_t elapsed_ms;
} timer_ctx_t;

static slime_task_poll_t timer_fiber(slime_task_frame_t *frame, void *arg) {
    (void)frame;
    timer_ctx_t *c = (timer_ctx_t *)arg;
    uint64_t t0 = slime_monotonic_now_ns();
    (void)slime_task_wait_fds(NULL, NULL, NULL, 0, t0 + c->sleep_ns);
    c->elapsed_ms = (slime_monotonic_now_ns() - t0) / 1000000ULL;
    atomic_store_explicit(&c->fired, 1, memory_order_release);
    return SLIME_POLL_COMPLETED;
}

/* ---------- 3. Blocking adapter stall / backpressure ---------- */
typedef struct {
    unsigned ms;
    atomic_int *ran;
    atomic_int *freed;
} stall_job_t;

static int stall_job_run(void *ctx) {
    stall_job_t *j = (stall_job_t *)ctx;
    sleep_ms(j->ms);
    if (j->ran) atomic_fetch_add_explicit(j->ran, 1, memory_order_release);
    return 42;
}

static void stall_job_destroy(void *ctx) {
    stall_job_t *j = (stall_job_t *)ctx;
    if (j->freed) atomic_fetch_add_explicit(j->freed, 1, memory_order_release);
    free(j);
}

typedef struct {
    slime_task_pool_t *pool;
    unsigned ms;
    uint64_t dl;
    int rc;
    int job_rc;
    atomic_int *ran;
    atomic_int *freed;
    atomic_int done;
} blk_fiber_ctx_t;

static slime_task_poll_t blk_fiber(slime_task_frame_t *frame, void *arg) {
    (void)frame;
    blk_fiber_ctx_t *c = (blk_fiber_ctx_t *)arg;
    stall_job_t *j = (stall_job_t *)calloc(1, sizeof(*j));
    assert(j != NULL);
    j->ms = c->ms;
    j->ran = c->ran;
    j->freed = c->freed;
    c->rc = slime_task_run_blocking(c->pool, stall_job_run, j, stall_job_destroy, c->dl, &c->job_rc);
    atomic_store_explicit(&c->done, 1, memory_order_release);
    return SLIME_POLL_COMPLETED;
}

/* ---------- 4. Close/reuse stress across 1, 2, N workers ---------- */
typedef struct {
    slime_net_v1_t *net;
    uint64_t stream;
    uint64_t dl;
    slime_io_err_t rc;
    size_t n;
    uint8_t buf[16];
    atomic_int started;
    atomic_int done;
} race_read_ctx_t;

static slime_task_poll_t race_read_fiber(slime_task_frame_t *frame, void *arg) {
    (void)frame;
    race_read_ctx_t *c = (race_read_ctx_t *)arg;
    atomic_store_explicit(&c->started, 1, memory_order_release);
    c->rc = slime_net_v1_tcp_read(c->net, c->stream, c->buf, sizeof(c->buf), c->dl, &c->n);
    atomic_store_explicit(&c->done, 1, memory_order_release);
    return SLIME_POLL_COMPLETED;
}

/* ---------- 5. Compute pressure + reactor progress ---------- */
typedef struct {
    atomic_int *stop;
    uint64_t iters;
} spin_ctx_t;

static slime_task_poll_t spin_fiber(slime_task_frame_t *frame, void *arg) {
    spin_ctx_t *c = (spin_ctx_t *)arg;
    while (!frame->cancelled && !atomic_load_explicit(c->stop, memory_order_acquire)) {
        uint64_t end = slime_monotonic_now_ns() + 500000ULL;
        while (slime_monotonic_now_ns() < end) c->iters++;
        (void)slime_task_wait_fds(NULL, NULL, NULL, 0, slime_monotonic_now_ns() + 1000ULL);
    }
    return SLIME_POLL_COMPLETED;
}

/* ---------- 6. Channel deadline wake unification ---------- */
typedef struct {
    slime_chan_t *ch;
    uint64_t dl;
    int rc;
    uint64_t elapsed_ms;
    atomic_int done;
} chan_dl_ctx_t;

static slime_task_poll_t chan_dl_fiber(slime_task_frame_t *frame, void *arg) {
    (void)frame;
    chan_dl_ctx_t *c = (chan_dl_ctx_t *)arg;
    uint64_t t0 = slime_monotonic_now_ns();
    uint64_t v = 0;
    c->rc = slime_chan_recv_wait_blocking(c->ch, c->dl, &v);
    c->elapsed_ms = (slime_monotonic_now_ns() - t0) / 1000000ULL;
    atomic_store_explicit(&c->done, 1, memory_order_release);
    return SLIME_POLL_COMPLETED;
}

/* ---------- Driver contract runner ---------- */
static void run_driver_contract(slime_io_driver_t driver, const char *expected_name) {
    /* Readiness + owned-buffer read/write + cancel/timeout + channel deadline */
    slime_task_pool_t *pool = slime_task_pool_create(1, NULL, NULL);
    slime_task_pool_stats_t init_st;
    slime_task_pool_get_stats(pool, &init_st);
    assert(pool != NULL);
    /* get_stats must not start the IO poller thread; set_io_driver must still succeed. */
    assert(slime_task_pool_set_io_driver(pool, driver));
    const char *actual = slime_task_pool_io_driver(pool);
    assert(strcmp(actual, expected_name) == 0);

    slime_task_scope_t *scope = slime_task_scope_create(pool);

    /* A. Owned-buffer read succeeds on ready data. */
    int sp[2];
    s03_pair(sp);
    rw_ready_ctx_t rw = { .fds = { sp[0], sp[1] } };
    assert(slime_task_scope_spawn_fiber(scope, 0, "rw_ok", rw_ready_fiber, &rw));
    sleep_ms(10);
    int werr = 0;
    size_t wn = 0;
    assert(slime_task_io_write_owned(sp[1], (const uint8_t *)"hello", 5, UINT64_MAX, &wn, &werr) == 1);
    assert(s03_write(sp[1], "hello", 5) == 5);
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(rw.rc == 0 && rw.got == 5 && memcmp(rw.out, "hello", 5) == 0);

    /* B. Owned-buffer read cancelled/timed out while in flight: caller frees buf immediately. */
    slime_task_scope_destroy(scope);
    scope = slime_task_scope_create(pool);
    owned_ctx_t oc = {
        .rfd = sp[0], .wfd = sp[1],
        .dl = slime_monotonic_now_ns() + 30000000ULL,
    };
    assert(slime_task_scope_spawn_fiber(scope, 0, "own_to", owned_read_cancel_fiber, &oc));
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(oc.rc == -2);
    /* Write decoy bytes after caller already freed its buffer. */
    assert(s03_write(sp[1], "AFTER_FREE", 10) == 10);
    sleep_ms(15);
    uint8_t drain[16];
    (void)s03_read(sp[0], drain, sizeof(drain));

    /* C. Explicit cancellation of parked owned-buffer read + shortened deadline. */
    slime_task_scope_destroy(scope);
    scope = slime_task_scope_create(pool);
    owned_ctx_t oc2 = {
        .rfd = sp[0], .wfd = sp[1],
        .dl = slime_monotonic_now_ns() + 5000000000ULL,
    };
    assert(slime_task_scope_spawn_fiber(scope, 0, "own_cancel", owned_read_cancel_fiber, &oc2));
    for (int i = 0; i < 200 && !atomic_load_explicit(&oc2.started, memory_order_acquire); i++) sleep_ms(1);
    sleep_ms(10);
    uint64_t tc0 = slime_monotonic_now_ns();
    slime_task_scope_cancel_all(scope);
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    uint64_t tc_ms = (slime_monotonic_now_ns() - tc0) / 1000000ULL;
    assert(oc2.rc == -2 && tc_ms < 500);
    assert(s03_write(sp[1], "POST_CANCEL", 11) == 11);
    sleep_ms(10);
    s03_close(sp[0]);
    s03_close(sp[1]);

    /* D. Channel finite deadline wakes promptly on 1-worker pool. */
    slime_task_scope_destroy(scope);
    scope = slime_task_scope_create(pool);
    slime_chan_t *ch = slime_chan_create(pool, 1, sizeof(uint64_t), "dl_ch");
    chan_dl_ctx_t cdc = { .ch = ch, .dl = slime_monotonic_now_ns() + 30000000ULL };
    assert(slime_task_scope_spawn_fiber(scope, 0, "chan_dl", chan_dl_fiber, &cdc));
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(cdc.rc == -2 && cdc.elapsed_ms < 500);
    slime_chan_destroy(ch);

    /* E. Compute pressure does not starve timer/reactor wakeups. */
    slime_task_scope_destroy(scope);
    scope = slime_task_scope_create(pool);
    atomic_int stop_spin = 0;
    spin_ctx_t s1 = { .stop = &stop_spin }, s2 = { .stop = &stop_spin };
    timer_ctx_t tc = { .sleep_ns = 25000000ULL };
    assert(slime_task_scope_spawn_fiber(scope, 0, "spin1", spin_fiber, &s1));
    assert(slime_task_scope_spawn_fiber(scope, 0, "spin2", spin_fiber, &s2));
    assert(slime_task_scope_spawn_fiber(scope, 0, "tmr", timer_fiber, &tc));
    for (int i = 0; i < 1000 && !atomic_load_explicit(&tc.fired, memory_order_acquire); i++) sleep_ms(1);
    atomic_store_explicit(&stop_spin, 1, memory_order_release);
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(atomic_load_explicit(&tc.fired, memory_order_acquire) && tc.elapsed_ms < 500);

    slime_task_pool_stats_t st;
    slime_task_pool_get_stats(pool, &st);
    assert(st.reactor_wake_count > 0);
    assert(strcmp(st.io_driver, expected_name) == 0);

    printf("[contract %s] wakes=%llu last_wake_us=%llu max_wake_us=%llu helpers=%zu/%zu q=%zu/%zu approx_b=%zu\n",
           expected_name,
           (unsigned long long)st.reactor_wake_count,
           (unsigned long long)(st.last_wake_latency_ns / 1000ULL),
           (unsigned long long)(st.max_wake_latency_ns / 1000ULL),
           st.helper_count, st.helper_cap,
           st.blocking_queue_len, st.blocking_queue_cap,
           st.approx_bytes);

    slime_task_scope_destroy(scope);
    slime_task_pool_destroy(pool);

    /* F. Close/reuse races under 1, 2, and 4 workers. */
    size_t worker_counts[3] = { 1, 2, 4 };
    for (size_t wi = 0; wi < 3; wi++) {
        size_t nw = worker_counts[wi];
        slime_net_v1_t *net = NULL;
        assert(slime_net_v1_create_loopback(64, &net) == SLIME_IO_OK);
        slime_sockaddr_t bound = { {127, 0, 0, 1}, 0 };
        uint64_t listener = 0;
        assert(slime_net_v1_tcp_listen(net, bound, &listener, &bound) == SLIME_IO_OK);

        slime_task_pool_t *rp = slime_task_pool_create(nw, NULL, NULL);
        assert(slime_task_pool_set_io_driver(rp, driver));
        for (int iter = 0; iter < 40; iter++) {
            uint64_t cli = 0, srv = 0;
            assert(slime_net_v1_tcp_connect(net, bound, slime_monotonic_now_ns() + 1000000000ULL, &cli) == SLIME_IO_OK);
            assert(slime_net_v1_tcp_accept(net, listener, slime_monotonic_now_ns() + 1000000000ULL, &srv, NULL) == SLIME_IO_OK);
            slime_task_scope_t *sc = slime_task_scope_create(rp);
            race_read_ctx_t rc = { .net = net, .stream = srv, .dl = slime_monotonic_now_ns() + 2000000000ULL };
            assert(slime_task_scope_spawn_fiber(sc, 0, "rr", race_read_fiber, &rc));
            for (int k = 0; k < 200 && !atomic_load_explicit(&rc.started, memory_order_acquire); k++) sleep_ms(1);
            assert(slime_net_v1_tcp_close(net, srv) == SLIME_IO_OK);
            uint64_t dc = 0, ds = 0;
            assert(slime_net_v1_tcp_connect(net, bound, slime_monotonic_now_ns() + 1000000000ULL, &dc) == SLIME_IO_OK);
            assert(slime_net_v1_tcp_accept(net, listener, slime_monotonic_now_ns() + 1000000000ULL, &ds, NULL) == SLIME_IO_OK);
            size_t dwn = 0;
            assert(slime_net_v1_tcp_write(net, dc, (const uint8_t *)"DECOY", 5, UINT64_MAX, &dwn) == SLIME_IO_OK);
            assert(slime_task_scope_join_all(sc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
            int leaked = (rc.rc == SLIME_IO_OK && rc.n == 5 && memcmp(rc.buf, "DECOY", 5) == 0);
            if (leaked || (rc.rc != SLIME_IO_ERR_CLOSED && rc.rc != SLIME_IO_ERR_STALE_HANDLE)) {
                fprintf(stderr, "FAIL close/reuse driver=%s nw=%zu iter=%d rc=%u n=%zu leaked=%d\n",
                        expected_name, nw, iter, (unsigned)rc.rc, rc.n, leaked);
                abort();
            }
            slime_task_scope_destroy(sc);
            (void)slime_net_v1_tcp_close(net, dc);
            (void)slime_net_v1_tcp_close(net, ds);
            (void)slime_net_v1_tcp_close(net, cli);
        }
        slime_task_pool_destroy(rp);
        assert(slime_net_v1_listener_close(net, listener) == SLIME_IO_OK);
        slime_net_v1_destroy(net);
    }
    printf("[contract %s] close/reuse races (1,2,4 workers x 40): PASS\n", expected_name);
}

static void run_dns_and_blocking_tests(slime_io_driver_t driver) {
    /* DNS respects caller deadline on 1 worker while timer progresses. */
    atomic_store_explicit(&g_dns_calls, 0, memory_order_relaxed);
    atomic_store_explicit(&g_dns_finished, 0, memory_order_relaxed);
    atomic_store_explicit(&g_dns_delay_ms, 300u, memory_order_relaxed);
    slime_net_v1_set_dns_hook(stalled_dns_hook);

    slime_net_v1_t *net = NULL;
    assert(slime_net_v1_create_with_grant("connect:slow.example.com:443,loopback", 32, &net) == SLIME_IO_OK);
    slime_task_pool_t *pool = slime_task_pool_create(1, NULL, NULL);
    assert(slime_task_pool_set_io_driver(pool, driver));
    assert(slime_task_pool_configure_admission(pool, 3, 2, 4));
    slime_task_scope_t *scope = slime_task_scope_create(pool);

    dns_ctx_t dc = { .net = net, .dl = slime_monotonic_now_ns() + 40000000ULL };
    timer_ctx_t tc = { .sleep_ns = 15000000ULL };
    assert(slime_task_scope_spawn_fiber(scope, 0, "dns", dns_connect_fiber, &dc));
    assert(slime_task_scope_spawn_fiber(scope, 0, "tmr", timer_fiber, &tc));
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(dc.rc == SLIME_IO_ERR_TIMED_OUT && dc.elapsed_ms < 250);
    assert(atomic_load_explicit(&tc.fired, memory_order_acquire) && tc.elapsed_ms < 180);
    for (int i = 0; i < 100 && atomic_load_explicit(&g_dns_finished, memory_order_acquire) < 1; i++) sleep_ms(10);
    assert(atomic_load_explicit(&g_dns_finished, memory_order_acquire) == 1);
    slime_net_v1_set_dns_hook(NULL);

    /* Blocking adapter bounded helpers + queue backpressure + concurrent timer/TCP progress. */
    slime_task_scope_destroy(scope);
    scope = slime_task_scope_create(pool);
    atomic_int ran = 0, freed = 0;
    blk_fiber_ctx_t jobs[7];
    memset(jobs, 0, sizeof(jobs));
    for (int i = 0; i < 7; i++) {
        jobs[i].pool = pool;
        jobs[i].ms = 120u;
        jobs[i].dl = slime_monotonic_now_ns() + 2000000000ULL;
        jobs[i].ran = &ran;
        jobs[i].freed = &freed;
        assert(slime_task_scope_spawn_fiber(scope, 0, "blk", blk_fiber, &jobs[i]));
    }
    timer_ctx_t tc2 = { .sleep_ns = 20000000ULL };
    assert(slime_task_scope_spawn_fiber(scope, 0, "tmr_during_stall", timer_fiber, &tc2));
    /* Let all 7 submit while 2 helpers stall for 120ms. */
    sleep_ms(30);
    slime_task_pool_stats_t mid;
    slime_task_pool_get_stats(pool, &mid);
    assert(mid.helper_count <= 2 && mid.helper_cap == 2);
    assert(mid.active_blocking <= 2 && mid.blocking_queue_cap == 4);
    assert(atomic_load_explicit(&tc2.fired, memory_order_acquire) || tc2.elapsed_ms < 100);
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    int rejected = 0, ok_count = 0;
    for (int i = 0; i < 7; i++) {
        if (jobs[i].rc == -3) rejected++;
        else if (jobs[i].rc == 0 && jobs[i].job_rc == 42) ok_count++;
    }
    assert(rejected >= 1 && ok_count >= 1);
    assert(atomic_load_explicit(&freed, memory_order_acquire) == 7);
    assert(atomic_load_explicit(&tc2.fired, memory_order_acquire) && tc2.elapsed_ms < 100);

    size_t rss = 0, vsize = 0;
    mem_snapshot_bytes(&rss, &vsize);
    printf("[adapter %s] ok=%d rejected_qfull=%d helpers=%zu/%zu q_cap=%zu timer_during_stall_ms=%llu rss_mib=%.2f vsize_mib=%.2f\n",
           mid.io_driver, ok_count, rejected, mid.helper_count, mid.helper_cap, mid.blocking_queue_cap,
           (unsigned long long)tc2.elapsed_ms,
           (double)rss / (1024.0 * 1024.0), (double)vsize / (1024.0 * 1024.0));

    slime_task_scope_destroy(scope);
    slime_task_pool_destroy(pool);

    /* Standalone fallback DNS pool (no blocking hook) with finite deadline: must time out with 0 leaks. */
    slime_net_v1_set_blocking_hook(NULL);
    slime_net_v1_set_dns_hook(stalled_dns_hook);
    atomic_store_explicit(&g_dns_finished, 0, memory_order_relaxed);
    atomic_store_explicit(&g_dns_delay_ms, 200u, memory_order_relaxed);
    uint64_t fb_stream = 0;
    uint64_t fb_t0 = slime_monotonic_now_ns();
    slime_io_err_t fb_rc = slime_net_v1_tcp_connect_host(
        net, "slow.example.com", 16, 443, fb_t0 + 30000000ULL, &fb_stream);
    uint64_t fb_ms = (slime_monotonic_now_ns() - fb_t0) / 1000000ULL;
    assert(fb_rc == SLIME_IO_ERR_TIMED_OUT && fb_ms < 180);
    for (int i = 0; i < 100 && atomic_load_explicit(&g_dns_finished, memory_order_acquire) < 1; i++) sleep_ms(10);
    assert(atomic_load_explicit(&g_dns_finished, memory_order_acquire) == 1);
    slime_net_v1_set_dns_hook(NULL);
    slime_net_v1_set_blocking_hook(slime_task_run_blocking_current);

    /* Shared admission on 2-worker pool with max_admission=2: blocking capped at 1 so >=1 CPU progresses. */
    slime_task_pool_t *ap = slime_task_pool_create(2, NULL, NULL);
    assert(slime_task_pool_set_io_driver(ap, driver));
    assert(slime_task_pool_configure_admission(ap, 2, 2, 8));
    slime_task_scope_t *asc = slime_task_scope_create(ap);
    atomic_int aran = 0, afreed = 0;
    blk_fiber_ctx_t ablk[2];
    memset(ablk, 0, sizeof(ablk));
    for (int i = 0; i < 2; i++) {
        ablk[i].pool = ap;
        ablk[i].ms = 100u;
        ablk[i].dl = slime_monotonic_now_ns() + 2000000000ULL;
        ablk[i].ran = &aran;
        ablk[i].freed = &afreed;
        assert(slime_task_scope_spawn_fiber(asc, 0, "adm_blk", blk_fiber, &ablk[i]));
    }
    timer_ctx_t atmr = { .sleep_ns = 15000000ULL };
    assert(slime_task_scope_spawn_fiber(asc, 0, "adm_tmr", timer_fiber, &atmr));
    sleep_ms(30);
    slime_task_pool_stats_t amid;
    slime_task_pool_get_stats(ap, &amid);
    assert(amid.active_blocking <= 1 && amid.helper_count <= 1);
    assert(slime_task_scope_join_all(asc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(atomic_load_explicit(&atmr.fired, memory_order_acquire) && atmr.elapsed_ms < 120);
    assert(atomic_load_explicit(&afreed, memory_order_acquire) == 2);
    slime_task_scope_destroy(asc);
    slime_task_pool_destroy(ap);

    slime_net_v1_destroy(net);
}

typedef struct {
    slime_net_v1_t *net;
    uint64_t listener;
    uint64_t stream;
    atomic_int started;
    atomic_int done;
    slime_io_err_t rc;
    uint32_t kind;
} wait_close_ctx_t;

static slime_task_poll_t wait_close_fiber(slime_task_frame_t *frame, void *arg) {
    (void)frame;
    wait_close_ctx_t *c = (wait_close_ctx_t *)arg;
    uint64_t out_s = 0;
    uint64_t conns[1] = { c->stream };
    atomic_store_explicit(&c->started, 1, memory_order_release);
    c->rc = slime_net_v1_wait(
        c->net, c->listener, c->stream ? conns : NULL, c->stream ? 1 : 0,
        NULL, UINT64_MAX, &c->kind, &out_s, NULL, 0, NULL, NULL);
    atomic_store_explicit(&c->done, 1, memory_order_release);
    return SLIME_POLL_COMPLETED;
}

static void run_wait_close_races(slime_io_driver_t driver) {
    slime_net_v1_t *net = NULL;
    assert(slime_net_v1_create_loopback(32, &net) == SLIME_IO_OK);
    slime_task_pool_t *pool = slime_task_pool_create(2, NULL, NULL);
    assert(slime_task_pool_set_io_driver(pool, driver));
    for (int i = 0; i < 25; i++) {
        slime_sockaddr_t bound = { {127, 0, 0, 1}, 0 };
        uint64_t l = 0;
        assert(slime_net_v1_tcp_listen(net, bound, &l, &bound) == SLIME_IO_OK);
        slime_task_scope_t *sc = slime_task_scope_create(pool);
        wait_close_ctx_t w = { .net = net, .listener = l };
        assert(slime_task_scope_spawn_fiber(sc, 0, "wl", wait_close_fiber, &w));
        for (int k = 0; k < 200 && !atomic_load_explicit(&w.started, memory_order_acquire); k++) sleep_ms(0);
        if (i >= 20) sleep_ms(10);
        assert(slime_net_v1_listener_close(net, l) == SLIME_IO_OK);
        assert(slime_task_scope_join_all(sc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(atomic_load_explicit(&w.done, memory_order_acquire));
        slime_task_scope_destroy(sc);
    }
    for (int i = 0; i < 25; i++) {
        slime_sockaddr_t bound = { {127, 0, 0, 1}, 0 };
        uint64_t l = 0, cli = 0, srv = 0;
        assert(slime_net_v1_tcp_listen(net, bound, &l, &bound) == SLIME_IO_OK);
        assert(slime_net_v1_tcp_connect(net, bound, slime_monotonic_now_ns() + 1000000000ULL, &cli) == SLIME_IO_OK);
        assert(slime_net_v1_tcp_accept(net, l, slime_monotonic_now_ns() + 1000000000ULL, &srv, NULL) == SLIME_IO_OK);
        slime_task_scope_t *sc = slime_task_scope_create(pool);
        wait_close_ctx_t w = { .net = net, .stream = srv };
        assert(slime_task_scope_spawn_fiber(sc, 0, "ws", wait_close_fiber, &w));
        for (int k = 0; k < 200 && !atomic_load_explicit(&w.started, memory_order_acquire); k++) sleep_ms(0);
        if (i >= 20) sleep_ms(10);
        assert(slime_net_v1_tcp_close(net, srv) == SLIME_IO_OK);
        assert(slime_task_scope_join_all(sc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(atomic_load_explicit(&w.done, memory_order_acquire));
        slime_task_scope_destroy(sc);
        assert(slime_net_v1_tcp_close(net, cli) == SLIME_IO_OK);
        assert(slime_net_v1_listener_close(net, l) == SLIME_IO_OK);
    }
    /* Two concurrent waiters: exercises poll fallback wait_many_closing_hook
     * and ensures closing stream 2 does not wake waiter 1 on stream 1. */
    {
        slime_sockaddr_t bound = { {127, 0, 0, 1}, 0 };
        uint64_t l = 0, c1 = 0, s1 = 0, c2 = 0, s2 = 0;
        assert(slime_net_v1_tcp_listen(net, bound, &l, &bound) == SLIME_IO_OK);
        assert(slime_net_v1_tcp_connect(net, bound, slime_monotonic_now_ns() + 1000000000ULL, &c1) == SLIME_IO_OK);
        assert(slime_net_v1_tcp_accept(net, l, slime_monotonic_now_ns() + 1000000000ULL, &s1, NULL) == SLIME_IO_OK);
        assert(slime_net_v1_tcp_connect(net, bound, slime_monotonic_now_ns() + 1000000000ULL, &c2) == SLIME_IO_OK);
        assert(slime_net_v1_tcp_accept(net, l, slime_monotonic_now_ns() + 1000000000ULL, &s2, NULL) == SLIME_IO_OK);
        slime_task_scope_t *sc = slime_task_scope_create(pool);
        wait_close_ctx_t w1 = { .net = net, .stream = s1 };
        wait_close_ctx_t w2 = { .net = net, .stream = s2 };
        assert(slime_task_scope_spawn_fiber(sc, 0, "w1", wait_close_fiber, &w1));
        assert(slime_task_scope_spawn_fiber(sc, 0, "w2", wait_close_fiber, &w2));
        for (int k = 0; k < 200 && !(atomic_load_explicit(&w1.started, memory_order_acquire)
            && atomic_load_explicit(&w2.started, memory_order_acquire)); k++) sleep_ms(1);
        sleep_ms(15);
        assert(slime_net_v1_tcp_close(net, s2) == SLIME_IO_OK);
        for (int k = 0; k < 100 && !atomic_load_explicit(&w2.done, memory_order_acquire); k++) sleep_ms(2);
        assert(atomic_load_explicit(&w2.done, memory_order_acquire));
        sleep_ms(15);
        assert(!atomic_load_explicit(&w1.done, memory_order_acquire));
        assert(slime_net_v1_tcp_close(net, s1) == SLIME_IO_OK);
        assert(slime_task_scope_join_all(sc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(atomic_load_explicit(&w1.done, memory_order_acquire));
        slime_task_scope_destroy(sc);
        assert(slime_net_v1_tcp_close(net, c1) == SLIME_IO_OK);
        assert(slime_net_v1_tcp_close(net, c2) == SLIME_IO_OK);
        assert(slime_net_v1_listener_close(net, l) == SLIME_IO_OK);
    }
    assert(slime_net_v1_live_listeners(net) == 0 && slime_net_v1_live_streams(net) == 0);
    slime_task_pool_destroy(pool);
    slime_net_v1_destroy(net);
    printf("[wait close races] listener+stream (25x each + 2-waiter, UINT64_MAX): PASS\n");
}

/* ---------- Small-request throughput benchmark: fast vs poll ---------- */
enum { BENCH_IDLE_PAIRS = 512, BENCH_ACTIVE_PAIRS = 8, BENCH_ITERS = 600 };

typedef struct {
    int rfd;
    int wfd;
    int iters;
    atomic_int done;
} bench_pair_t;

static slime_task_poll_t bench_fiber(slime_task_frame_t *frame, void *arg) {
    (void)frame;
    bench_pair_t *p = (bench_pair_t *)arg;
    uint8_t b = 1;
    uint64_t dl_far = slime_monotonic_now_ns() + 10000000000ULL;
    for (int i = 0; i < p->iters; i++) {
        assert(slime_task_wait_fd(p->rfd, POLLIN, dl_far, NULL) == 0);
        assert(s03_read(p->rfd, &b, 1) == 1);
        assert(s03_write(p->wfd, &b, 1) == 1);
    }
    atomic_store_explicit(&p->done, 1, memory_order_release);
    return SLIME_POLL_COMPLETED;
}

static slime_task_poll_t idle_wait_fiber(slime_task_frame_t *frame, void *arg) {
    (void)frame;
    int fd = *(int *)arg;
    (void)slime_task_wait_fd(fd, POLLIN, slime_monotonic_now_ns() + 30000000000ULL, NULL);
    return SLIME_POLL_COMPLETED;
}

static double run_bench(slime_io_driver_t driver, const char *name) {
    int idle_fds[BENCH_IDLE_PAIRS][2];
    for (int i = 0; i < BENCH_IDLE_PAIRS; i++) s03_pair(idle_fds[i]);
    int act_fds[BENCH_ACTIVE_PAIRS][2];
    int peer_fds[BENCH_ACTIVE_PAIRS][2];
    for (int i = 0; i < BENCH_ACTIVE_PAIRS; i++) {
        s03_pair(act_fds[i]);
        s03_pair(peer_fds[i]);
    }

    slime_task_pool_t *pool = slime_task_pool_create(1, NULL, NULL);
    assert(slime_task_pool_set_io_driver(pool, driver));
    slime_task_scope_t *scope = slime_task_scope_create(pool);
    for (int i = 0; i < BENCH_IDLE_PAIRS; i++) {
        assert(slime_task_scope_spawn_fiber(scope, 0, "idle", idle_wait_fiber, &idle_fds[i][0]));
    }
    bench_pair_t bp[BENCH_ACTIVE_PAIRS];
    for (int i = 0; i < BENCH_ACTIVE_PAIRS; i++) {
        bp[i].rfd = act_fds[i][0];
        bp[i].wfd = peer_fds[i][1];
        bp[i].iters = BENCH_ITERS;
        atomic_init(&bp[i].done, 0);
        assert(slime_task_scope_spawn_fiber(scope, 0, "act", bench_fiber, &bp[i]));
    }
    /* Let all idle watchers register before timing. */
    sleep_ms(30);

    uint64_t t0 = slime_monotonic_now_ns();
    uint8_t b = 7;
    for (int i = 0; i < BENCH_ACTIVE_PAIRS; i++) assert(s03_write(act_fds[i][1], &b, 1) == 1);
    int remaining = BENCH_ACTIVE_PAIRS * (BENCH_ITERS - 1);
    s03_pollfd_t pfds[BENCH_ACTIVE_PAIRS];
    for (int i = 0; i < BENCH_ACTIVE_PAIRS; i++) {
#if defined(_WIN32)
        pfds[i].fd = (SOCKET)(intptr_t)peer_fds[i][0];
#else
        pfds[i].fd = peer_fds[i][0];
#endif
        pfds[i].events = POLLIN;
    }
    int received[BENCH_ACTIVE_PAIRS] = {0};
    while (remaining >= 0) {
        int any_done = 0;
        for (int i = 0; i < BENCH_ACTIVE_PAIRS; i++) if (received[i] >= BENCH_ITERS) any_done++;
        if (any_done == BENCH_ACTIVE_PAIRS) break;
        int pr = s03_poll(pfds, BENCH_ACTIVE_PAIRS, 5000);
        assert(pr > 0);
        for (int i = 0; i < BENCH_ACTIVE_PAIRS; i++) {
            if (!(pfds[i].revents & POLLIN)) continue;
            uint8_t tmp = 0;
            while (s03_read(peer_fds[i][0], &tmp, 1) == 1) {
                received[i]++;
                if (received[i] < BENCH_ITERS) {
                    assert(s03_write(act_fds[i][1], &tmp, 1) == 1);
                    remaining--;
                }
            }
        }
    }
    uint64_t dt_ns = slime_monotonic_now_ns() - t0;
    double rps = (double)(BENCH_ACTIVE_PAIRS * BENCH_ITERS) / ((double)dt_ns / 1e9);

    slime_task_pool_stats_t st;
    slime_task_pool_get_stats(pool, &st);
    size_t rss = 0, vsize = 0;
    mem_snapshot_bytes(&rss, &vsize);
    printf("[bench %s] idle=%d active=%d reqs=%d elapsed_ms=%.2f req_per_s=%.0f last_wake_us=%llu max_wake_us=%llu rss_mib=%.2f vsize_mib=%.2f\n",
           name, BENCH_IDLE_PAIRS, BENCH_ACTIVE_PAIRS, BENCH_ACTIVE_PAIRS * BENCH_ITERS,
           (double)dt_ns / 1e6, rps,
           (unsigned long long)(st.last_wake_latency_ns / 1000ULL),
           (unsigned long long)(st.max_wake_latency_ns / 1000ULL),
           (double)rss / (1024.0 * 1024.0), (double)vsize / (1024.0 * 1024.0));

    slime_task_scope_cancel_all(scope);
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    slime_task_scope_destroy(scope);
    slime_task_pool_destroy(pool);
    for (int i = 0; i < BENCH_IDLE_PAIRS; i++) { s03_close(idle_fds[i][0]); s03_close(idle_fds[i][1]); }
    for (int i = 0; i < BENCH_ACTIVE_PAIRS; i++) {
        s03_close(act_fds[i][0]); s03_close(act_fds[i][1]);
        s03_close(peer_fds[i][0]); s03_close(peer_fds[i][1]);
    }
    return rps;
}

#if defined(_WIN32)
typedef struct {
    int fd;
    short events;
    uint64_t dl;
    int rc;
    short rev;
    size_t n;
    atomic_int started;
    atomic_int done;
} win_extra_ctx_t;

static slime_task_poll_t win_zero_rw_fiber(slime_task_frame_t *frame, void *arg) {
    (void)frame;
    win_extra_ctx_t *c = (win_extra_ctx_t *)arg;
    int err = 0;
    size_t rn = 99, wn = 99;
    assert(slime_task_io_read_owned(c->fd, NULL, 0, c->dl, &rn, &err) == 0 && rn == 0);
    assert(slime_task_io_write_owned(c->fd, NULL, 0, c->dl, &wn, &err) == 0 && wn == 0);
    c->rc = 0;
    return SLIME_POLL_COMPLETED;
}

static slime_task_poll_t win_wait_sock_fiber(slime_task_frame_t *frame, void *arg) {
    (void)frame;
    win_extra_ctx_t *c = (win_extra_ctx_t *)arg;
    atomic_store_explicit(&c->started, 1, memory_order_release);
    c->rc = slime_task_wait_fd(c->fd, c->events, c->dl, &c->rev);
    atomic_store_explicit(&c->done, 1, memory_order_release);
    return SLIME_POLL_COMPLETED;
}

static void run_win_concurrent_and_cancel_tests(slime_io_driver_t driver, const char *name) {
    slime_task_pool_t *pool = slime_task_pool_create(2, NULL, NULL);
    assert(slime_task_pool_set_io_driver(pool, driver));

    /* 1. len == 0 owned read/write must return 0 immediately (never block). */
    int sp[2];
    s03_pair(sp);
    slime_task_scope_t *sc = slime_task_scope_create(pool);
    win_extra_ctx_t z = { .fd = sp[0], .dl = UINT64_MAX, .rc = 99 };
    assert(slime_task_scope_spawn_fiber(sc, 0, "zero_rw", win_zero_rw_fiber, &z));
    assert(slime_task_scope_join_all(sc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(z.rc == 0);
    slime_task_scope_destroy(sc);

    /* 2. Two concurrent POLLOUT waiters on the same connected socket. */
    sc = slime_task_scope_create(pool);
    win_extra_ctx_t p1 = { .fd = sp[1], .events = POLLOUT, .dl = slime_monotonic_now_ns() + 1000000000ULL, .rc = 99 };
    win_extra_ctx_t p2 = { .fd = sp[1], .events = POLLOUT, .dl = slime_monotonic_now_ns() + 1000000000ULL, .rc = 99 };
    assert(slime_task_scope_spawn_fiber(sc, 0, "po1", win_wait_sock_fiber, &p1));
    assert(slime_task_scope_spawn_fiber(sc, 0, "po2", win_wait_sock_fiber, &p2));
    assert(slime_task_scope_join_all(sc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(p1.rc == 0 && (p1.rev & POLLOUT) && p2.rc == 0 && (p2.rev & POLLOUT));
    slime_task_scope_destroy(sc);
    s03_close(sp[0]);
    s03_close(sp[1]);

    /* 3. Two concurrent waiters on the same listening socket: cancel wakes both with -3. */
    SOCKET ls = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    assert(ls != INVALID_SOCKET);
    struct sockaddr_in sin;
    memset(&sin, 0, sizeof(sin));
    sin.sin_family = AF_INET;
    sin.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    sin.sin_port = 0;
    assert(bind(ls, (struct sockaddr *)&sin, (int)sizeof(sin)) == 0);
    assert(listen(ls, 4) == 0);
    set_nb((int)(intptr_t)ls);
    sc = slime_task_scope_create(pool);
    uint64_t ls_dl = slime_monotonic_now_ns() + 2000000000ULL;
    win_extra_ctx_t l1 = { .fd = (int)(intptr_t)ls, .events = POLLIN, .dl = ls_dl, .rc = 99 };
    win_extra_ctx_t l2 = { .fd = (int)(intptr_t)ls, .events = POLLIN, .dl = ls_dl, .rc = 99 };
    assert(slime_task_scope_spawn_fiber(sc, 0, "l1", win_wait_sock_fiber, &l1));
    assert(slime_task_scope_spawn_fiber(sc, 0, "l2", win_wait_sock_fiber, &l2));
    for (int k = 0; k < 200 && !(atomic_load_explicit(&l1.started, memory_order_acquire)
        && atomic_load_explicit(&l2.started, memory_order_acquire)); k++) sleep_ms(1);
    for (int k = 0; k < 100 && !(atomic_load_explicit(&l1.done, memory_order_acquire)
        && atomic_load_explicit(&l2.done, memory_order_acquire)); k++) {
        sleep_ms(5);
        slime_task_cancel_fd((int)(intptr_t)ls);
    }
    assert(slime_task_scope_join_all(sc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(l1.rc == -3 && l2.rc == -3);
    slime_task_scope_destroy(sc);
    closesocket(ls);

    /* 4. Cancel + timeout stress while poller is actively blocked in WSAPoll / IOCP. */
    for (int i = 0; i < 25; i++) {
        int cp[2];
        s03_pair(cp);
        sc = slime_task_scope_create(pool);
        int expect_cancel = (i % 2 == 0);
        win_extra_ctx_t w = {
            .fd = cp[0],
            .events = POLLIN,
            .dl = slime_monotonic_now_ns() + (expect_cancel ? 2000000000ULL : 5000000ULL),
            .rc = 99
        };
        assert(slime_task_scope_spawn_fiber(sc, 0, "wc", win_wait_sock_fiber, &w));
        for (int k = 0; k < 200 && !atomic_load_explicit(&w.started, memory_order_acquire); k++) sleep_ms(1);
        if (expect_cancel) {
            for (int k = 0; k < 100 && !atomic_load_explicit(&w.done, memory_order_acquire); k++) {
                sleep_ms(1);
                slime_task_cancel_fd(cp[0]);
            }
        }
        assert(slime_task_scope_join_all(sc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(w.rc == (expect_cancel ? -3 : -2));
        slime_task_scope_destroy(sc);
        s03_close(cp[0]);
        s03_close(cp[1]);
    }
    slime_task_pool_destroy(pool);
    printf("[win extra %s] zero-rw + 2-waiter same-socket + cancel/timeout (25x): PASS\n", name);
}
#endif

int main(int argc, char **argv) {
    setvbuf(stdout, NULL, _IONBF, 0);
    setvbuf(stderr, NULL, _IONBF, 0);
    slime_net_v1_set_wait_hook(slime_task_wait_fd);
    slime_net_v1_set_wait_closing_hook(slime_task_wait_fd_closing);
    slime_net_v1_set_wait_many_hook(slime_task_wait_fds);
    slime_net_v1_set_wait_many_closing_hook(slime_task_wait_fds_closing);
    slime_net_v1_set_cancel_fd_hook(slime_task_cancel_fd);
    slime_net_v1_set_blocking_hook(slime_task_run_blocking_current);

    int do_bench = 0;
    for (int i = 1; i < argc; i++) {
        if (strcmp(argv[i], "--bench") == 0) do_bench = 1;
    }

#if defined(_WIN32)
    {
        WSADATA wsa;
        assert(WSAStartup(MAKEWORD(2, 2), &wsa) == 0);
        slime_task_pool_t *probe = slime_task_pool_create(1, NULL, NULL);
        const char *auto_name = slime_task_pool_io_driver(probe);
        printf("[windows auto driver] %s\n", auto_name);
        slime_task_pool_destroy(probe);
        assert(strcmp(auto_name, "iocp") == 0 || strcmp(auto_name, "wsapoll") == 0);
        int has_iocp = (strcmp(auto_name, "iocp") == 0);
        if (has_iocp) run_driver_contract(SLIME_IO_DRIVER_IOCP, "iocp");
        run_driver_contract(SLIME_IO_DRIVER_POLL, "wsapoll");
        run_dns_and_blocking_tests(has_iocp ? SLIME_IO_DRIVER_IOCP : SLIME_IO_DRIVER_POLL);
        run_wait_close_races(has_iocp ? SLIME_IO_DRIVER_IOCP : SLIME_IO_DRIVER_POLL);
        if (has_iocp) run_win_concurrent_and_cancel_tests(SLIME_IO_DRIVER_IOCP, "iocp");
        run_win_concurrent_and_cancel_tests(SLIME_IO_DRIVER_POLL, "wsapoll");
        if (do_bench && has_iocp) {
            double basic = run_bench(SLIME_IO_DRIVER_POLL, "wsapoll");
            double fast = run_bench(SLIME_IO_DRIVER_IOCP, "iocp");
            printf("[bench ratio] iocp/wsapoll = %.2fx\n", fast / basic);
            assert(fast >= basic * 1.5);
        }
    }
#elif defined(__APPLE__)
    run_driver_contract(SLIME_IO_DRIVER_KQUEUE, "kqueue");
    run_driver_contract(SLIME_IO_DRIVER_POLL, "poll");
    run_dns_and_blocking_tests(SLIME_IO_DRIVER_KQUEUE);
    run_wait_close_races(SLIME_IO_DRIVER_KQUEUE);
    if (do_bench) {
        double fast = run_bench(SLIME_IO_DRIVER_KQUEUE, "kqueue");
        double basic = run_bench(SLIME_IO_DRIVER_POLL, "poll");
        printf("[bench ratio] kqueue/poll = %.2fx\n", fast / basic);
        assert(fast >= basic * 1.5);
    }
#elif defined(__linux__)
    slime_task_pool_t *probe = slime_task_pool_create(1, NULL, NULL);
    const char *auto_name = slime_task_pool_io_driver(probe);
    printf("[linux auto driver] %s\n", auto_name);
    slime_task_pool_destroy(probe);
    int has_uring = (strcmp(auto_name, "io_uring") == 0);
    if (has_uring) run_driver_contract(SLIME_IO_DRIVER_IO_URING, "io_uring");
    run_driver_contract(SLIME_IO_DRIVER_EPOLL, "epoll");
    run_driver_contract(SLIME_IO_DRIVER_POLL, "poll");
    run_dns_and_blocking_tests(has_uring ? SLIME_IO_DRIVER_IO_URING : SLIME_IO_DRIVER_EPOLL);
    run_wait_close_races(has_uring ? SLIME_IO_DRIVER_IO_URING : SLIME_IO_DRIVER_EPOLL);
    if (do_bench) {
        double basic = run_bench(SLIME_IO_DRIVER_POLL, "poll");
        double ep = run_bench(SLIME_IO_DRIVER_EPOLL, "epoll");
        printf("[bench ratio] epoll/poll = %.2fx\n", ep / basic);
        if (has_uring) {
            double ur = run_bench(SLIME_IO_DRIVER_IO_URING, "io_uring");
            printf("[bench ratio] io_uring/poll = %.2fx\n", ur / basic);
            assert(ur >= basic * 1.5);
        } else {
            assert(ep >= basic * 1.5);
        }
    }
#endif
    puts("PASS s03_coop_waits");
    return 0;
}
