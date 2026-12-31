/* Tests for runtime/slime-rt-io (live kqueue/OS + deterministic memory + RNG parity). */
#if defined(__linux__)
#define _POSIX_C_SOURCE 200809L
#include <signal.h>
#include <sys/time.h>
#endif
#include "slime_io.h"

#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "tests/memory_provider.inc"

#if defined(__linux__)
static volatile sig_atomic_t poll_interrupted;

static void on_alarm(int signo) {
    (void)signo;
    poll_interrupted = 1;
}

/* Exercise a real EINTR while waiting for either a timer or the caller's timeout. */
static void interrupt_poll(void) {
    struct sigaction action = {0};
    action.sa_handler = on_alarm;
    assert(sigemptyset(&action.sa_mask) == 0);
    assert(sigaction(SIGALRM, &action, NULL) == 0);
    struct itimerval alarm = { .it_value = {0, 1000} };
    poll_interrupted = 0;
    assert(setitimer(ITIMER_REAL, &alarm, NULL) == 0);
}
#endif

typedef struct {
    size_t count;
    int saw_fs_meta;
    uint64_t last_size;
} sink_state_t;

static void test_sink(void *ctx, const slime_record_event_t *ev) {
    sink_state_t *s = (sink_state_t *)ctx;
    s->count++;
    if (ev->cap == SLIME_CAP_FS && ev->op == SLIME_OP_FS_READ && ev->has_meta) {
        s->saw_fs_meta = 1;
        s->last_size = ev->meta.size;
    }
}

static void run_shared_fs_workload(slime_io_t *io, const char *dir) {
    char src[256], tmp[256], dst[256];
    snprintf(src, sizeof(src), "%s/in.txt", dir);
    snprintf(tmp, sizeof(tmp), "%s/out.tmp", dir);
    snprintf(dst, sizeof(dst), "%s/out.txt", dir);

    assert(io->vt->fs_mkdir_all(io->ctx, dir) == SLIME_IO_OK);
    assert(io->vt->fs_write(io->ctx, src, (const uint8_t *)"slime-", 6) == SLIME_IO_OK);
    assert(io->vt->fs_append(io->ctx, src, (const uint8_t *)"io", 2) == SLIME_IO_OK);
    assert(io->vt->fs_sync(io->ctx, src) == SLIME_IO_OK);

    uint8_t *buf = NULL;
    size_t len = 0;
    assert(io->vt->fs_read(io->ctx, src, &buf, &len) == SLIME_IO_OK);
    assert(len == 8 && memcmp(buf, "slime-io", 8) == 0);
    assert(io->vt->fs_write(io->ctx, tmp, buf, len) == SLIME_IO_OK);
    assert(io->vt->fs_sync(io->ctx, tmp) == SLIME_IO_OK);
    assert(io->vt->fs_rename(io->ctx, tmp, dst) == SLIME_IO_OK);
    assert(io->vt->fs_sync(io->ctx, dst) == SLIME_IO_OK);
    slime_io_free_buf(buf);

    slime_fs_meta_t meta;
    assert(io->vt->fs_stat(io->ctx, dst, &meta) == SLIME_IO_OK);
    assert(meta.size == 8);
    assert(meta.path_hash == slime_fnv1a64(dst, strlen(dst)));

    char **names = NULL;
    size_t count = 0;
    assert(io->vt->fs_read_dir(io->ctx, dir, &names, &count) == SLIME_IO_OK);
    assert(count == 2 && strcmp(names[0], "in.txt") == 0 && strcmp(names[1], "out.txt") == 0);
    slime_io_free_names(names, count);
}

static void run_shared_net_workload(slime_io_t *io, int use_reactor) {
    uint8_t ip[4] = {0};
    assert(io->vt->net_dns_resolve(io->ctx, "localhost", ip) == SLIME_IO_OK);
    assert(ip[0] == 127 && ip[1] == 0 && ip[2] == 0 && ip[3] == 1);

    slime_sockaddr_t bind_addr = { {127, 0, 0, 1}, 0 };
    slime_sockaddr_t bound = { {0, 0, 0, 0}, 0 };
    uint64_t listener = 0, client = 0, server = 0;
    assert(io->vt->net_tcp_listen(io->ctx, bind_addr, &listener, &bound) == SLIME_IO_OK);
    assert(bound.port != 0);
    if (use_reactor) {
        assert(io->vt->reactor_watch_fd(io->ctx, listener, SLIME_EV_READ, 777) == SLIME_IO_OK);
    }
    assert(io->vt->net_tcp_connect(io->ctx, bound, &client) == SLIME_IO_OK);

    if (use_reactor) {
        slime_reactor_event_t evs[4];
        size_t got = 0;
        assert(io->vt->reactor_poll(io->ctx, 500, evs, 4, &got) == SLIME_IO_OK);
        assert(got >= 1 && evs[0].user_tag == 777 && (evs[0].events & SLIME_EV_READ));
    }

    slime_io_err_t ae = SLIME_IO_ERR_WOULD_BLOCK;
    for (int i = 0; i < 100 && ae == SLIME_IO_ERR_WOULD_BLOCK; i++) {
        ae = io->vt->net_tcp_accept(io->ctx, listener, &server, NULL);
    }
    assert(ae == SLIME_IO_OK);

    const char *msg = "hello-kqueue";
    size_t nw = 0, nr = 0;
    uint8_t rbuf[64];
    assert(io->vt->net_tcp_write(io->ctx, client, (const uint8_t *)msg, strlen(msg), &nw) == SLIME_IO_OK);
    assert(nw == strlen(msg));
    if (use_reactor) {
        assert(io->vt->reactor_watch_fd(io->ctx, server, SLIME_EV_READ, 888) == SLIME_IO_OK);
        slime_reactor_event_t evs[4];
        size_t got = 0;
        assert(io->vt->reactor_poll(io->ctx, 500, evs, 4, &got) == SLIME_IO_OK);
        assert(got >= 1);
    }
    slime_io_err_t re = SLIME_IO_ERR_WOULD_BLOCK;
    for (int i = 0; i < 100 && re == SLIME_IO_ERR_WOULD_BLOCK; i++) {
        re = io->vt->net_tcp_read(io->ctx, server, rbuf, sizeof(rbuf), &nr);
    }
    assert(re == SLIME_IO_OK && nr == strlen(msg) && memcmp(rbuf, msg, nr) == 0);
    io->vt->net_tcp_close(io->ctx, client);
    io->vt->net_tcp_close(io->ctx, server);
    io->vt->net_listener_close(io->ctx, listener);
}

int main(void) {
    /* 1. Deterministic SeededRandom output (checked against Rust SeededRandom). */
    slime_rng_t rng;
    slime_rng_seed(&rng, 0x123456789abcdef0ULL);
    uint64_t u0 = slime_rng_next_u64(&rng);
    uint64_t u1 = slime_rng_next_u64(&rng);
    double f0 = slime_rng_next_f64(&rng);
    uint64_t fb = 0;
    memcpy(&fb, &f0, 8);
    assert(u0 == 0xe01d6fafc557f1b9ULL);
    assert(u1 == 0xbd627ebe4406b404ULL);
    assert(fb == 0x3fc6118995abc5a8ULL);

    /* 2. Zero-syscall memory provider */
    slime_io_t mem;
    sink_state_t ss = {0, 0, 0};
    assert(slime_io_mem_init(&mem, 0x123456789abcdef0ULL, 1700000000000ULL) == SLIME_IO_OK);
    slime_io_mem_set_sink(&mem, test_sink, &ss);
    run_shared_fs_workload(&mem, "/mem");
    assert(ss.count > 0 && ss.saw_fs_meta && ss.last_size == 8);
    run_shared_net_workload(&mem, 0);

    /* Power-loss rollback & fault injection */
    assert(mem.vt->fs_write(mem.ctx, "/mem/wal", (const uint8_t *)"safe", 4) == SLIME_IO_OK);
    assert(mem.vt->fs_sync(mem.ctx, "/mem/wal") == SLIME_IO_OK);
    assert(mem.vt->fs_append(mem.ctx, "/mem/wal", (const uint8_t *)"-dirty", 6) == SLIME_IO_OK);
    assert(slime_io_mem_fs_power_loss(&mem) >= 1);
    uint8_t *wb = NULL; size_t wl = 0;
    assert(mem.vt->fs_read(mem.ctx, "/mem/wal", &wb, &wl) == SLIME_IO_OK);
    assert(wl == 4 && memcmp(wb, "safe", 4) == 0);
    slime_io_free_buf(wb);
    slime_io_mem_fs_inject_fault(&mem, "/mem/wal", SLIME_IO_ERR_NO_SPACE);
    assert(mem.vt->fs_write(mem.ctx, "/mem/wal", (const uint8_t *)"x", 1) == SLIME_IO_ERR_NO_SPACE);

    /* Virtual timer */
    uint64_t tid = mem.vt->clock_timer_add(mem.ctx, 50000000ULL);
    uint64_t fired[4];
    assert(mem.vt->clock_timer_poll(mem.ctx, fired, 4) == 0);
    slime_io_mem_clock_advance_ns(&mem, 50000000ULL);
    assert(mem.vt->clock_timer_poll(mem.ctx, fired, 4) == 1 && fired[0] == tid);
    /* Regression checks: self-rename, read_dir("/"), occupied backlog, >64 timers */
    assert(mem.vt->fs_rename(mem.ctx, "/mem/wal", "/mem/wal") == SLIME_IO_OK);
    wb = NULL; wl = 0;
    assert(mem.vt->fs_read(mem.ctx, "/mem/wal", &wb, &wl) == SLIME_IO_OK && wl == 4);
    slime_io_free_buf(wb);
    assert(mem.vt->fs_write(mem.ctx, "/top.txt", (const uint8_t *)"z", 1) == SLIME_IO_OK);
    char **rnames = NULL; size_t rcnt = 0;
    assert(mem.vt->fs_read_dir(mem.ctx, "/", &rnames, &rcnt) == SLIME_IO_OK);
    assert(rcnt == 1 && strcmp(rnames[0], "top.txt") == 0);
    slime_io_free_names(rnames, rcnt);
    slime_sockaddr_t laddr = { {127, 0, 0, 1}, 0 }, lbound = { {0, 0, 0, 0}, 0 };
    uint64_t lfd = 0, c1 = 0, c2 = 0;
    assert(mem.vt->net_tcp_listen(mem.ctx, laddr, &lfd, &lbound) == SLIME_IO_OK);
    assert(mem.vt->net_tcp_connect(mem.ctx, lbound, &c1) == SLIME_IO_OK);
    assert(mem.vt->net_tcp_connect(mem.ctx, lbound, &c2) == SLIME_IO_ERR_WOULD_BLOCK);
    mem.vt->net_tcp_close(mem.ctx, c1);
    mem.vt->net_listener_close(mem.ctx, lfd);
    for (int i = 0; i < 64; i++) assert(mem.vt->clock_timer_add(mem.ctx, 50000000ULL + (uint64_t)i) != 0);
    assert(mem.vt->clock_timer_add(mem.ctx, 90000000ULL) == 0);
    slime_io_destroy(&mem);

    /* 3. Real OS provider (live macOS kqueue + sockets + temp dir fs) */
    slime_io_t os;
    assert(slime_io_os_init(&os) == SLIME_IO_OK);
    printf("OS reactor: %s\n", slime_io_os_reactor_name(&os));
    const char *dir = "/tmp/slime_rt_io_test_dir";
    (void)os.vt->fs_remove(os.ctx, "/tmp/slime_rt_io_test_dir/in.txt");
    (void)os.vt->fs_remove(os.ctx, "/tmp/slime_rt_io_test_dir/out.txt");
    (void)os.vt->fs_remove(os.ctx, "/tmp/slime_rt_io_test_dir/out.tmp");
    run_shared_fs_workload(&os, dir);
    run_shared_net_workload(&os, 1);

    /* Live OS timer, including interruption of a pending epoll wait. */
#if defined(__linux__)
    interrupt_poll();
#endif
    uint64_t otid = os.vt->clock_timer_add(os.ctx, os.vt->clock_now_ns(os.ctx) + 5000000ULL);
    slime_reactor_event_t tevs[4];
    size_t tgot = 0;
    assert(os.vt->reactor_poll(os.ctx, 500, tevs, 4, &tgot) == SLIME_IO_OK);
    assert(tgot >= 1 && (tevs[0].events & SLIME_EV_TIMER) && tevs[0].user_tag == otid);
    assert(os.vt->clock_timer_add(os.ctx, UINT64_MAX) != 0);
#if defined(__linux__)
    assert(poll_interrupted);
    interrupt_poll();
#endif
    uint64_t t0 = os.vt->clock_now_ns(os.ctx);
    assert(os.vt->reactor_poll(os.ctx, 40, tevs, 4, &tgot) == SLIME_IO_OK);
    assert(tgot == 0 && (os.vt->clock_now_ns(os.ctx) - t0) >= 20000000ULL);
#if defined(__linux__)
    assert(poll_interrupted);
#endif
    (void)os.vt->fs_remove(os.ctx, "/tmp/slime_rt_io_test_dir/in.txt");
    (void)os.vt->fs_remove(os.ctx, "/tmp/slime_rt_io_test_dir/out.txt");
    (void)os.vt->fs_remove(os.ctx, dir);
    slime_io_destroy(&os);

    printf("ALL runtime/slime-rt-io tests passed.\n");
    return 0;
}
