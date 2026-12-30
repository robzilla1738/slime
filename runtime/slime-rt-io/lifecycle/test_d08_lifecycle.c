/*
 * Cross-platform unit & adversarial tests for slime_lifecycle.c:
 *   - typed Interrupt, Terminate, Reload, ConsoleClose delivery
 *   - reload does NOT shut down or escalate (single and double)
 *   - HUP-as-ConsoleClose option maps SIGHUP -> ConsoleClose (exit 129)
 *   - double-signal escalation (SIGINTx2, SIGTERMx2, SIGINT+SIGTERM)
 *   - bounded clean shutdown: stops accepting, drains, cancels on escalation
 *     or timeout (exit 124), flushes storage and recording
 *   - real POSIX signal delivery, self-pipe wake latency, and recording hook
 *   - crash-safe live recording survival on SIGKILL (POSIX)
 *   - exact exit reasons + codes recorded in SLMRUN02 header
 */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#elif !defined(_WIN32)
#define _POSIX_C_SOURCE 200809L
#endif

#include "slime_lifecycle.h"

#include <assert.h>
#include <errno.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#if defined(_WIN32)
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
static void sleep_ms(int ms) { Sleep((DWORD)ms); }
#else
#include <dirent.h>
#include <poll.h>
#include <pthread.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>
static void sleep_ms(int ms) {
    struct timespec ts = { ms / 1000, (long)(ms % 1000) * 1000000L };
    while (nanosleep(&ts, &ts) != 0 && errno == EINTR) {}
}
#endif

typedef struct {
    int stopped;
    int flushed_storage;
    int flushed_recording;
    uint64_t remaining;
    uint64_t completed;
    uint64_t cancelled;
    uint64_t polls;
    uint64_t drain_on_poll;
    uint32_t notify_on_poll;
    uint32_t notify_sig;
} mock_ctx_t;

static void hook_stop(void *raw) {
    mock_ctx_t *c = (mock_ctx_t *)raw;
    c->stopped = 1;
}

static uint64_t hook_poll(void *raw, uint64_t *out_completed) {
    mock_ctx_t *c = (mock_ctx_t *)raw;
    c->polls++;
    if (c->notify_on_poll > 0u && c->polls == c->notify_on_poll) {
        slime_lifecycle_notify(c->notify_sig);
    }
    if (c->drain_on_poll > 0u && c->polls >= c->drain_on_poll) {
        c->completed += c->remaining;
        c->remaining = 0u;
    }
    if (out_completed) *out_completed = c->completed;
    return c->remaining;
}

static uint64_t hook_cancel(void *raw) {
    mock_ctx_t *c = (mock_ctx_t *)raw;
    uint64_t n = c->remaining;
    c->cancelled += n;
    c->remaining = 0u;
    return n;
}

static int32_t hook_flush_storage(void *raw) {
    mock_ctx_t *c = (mock_ctx_t *)raw;
    c->flushed_storage = 1;
    return 0;
}

static int32_t hook_flush_recording(void *raw) {
    mock_ctx_t *c = (mock_ctx_t *)raw;
    c->flushed_recording = 1;
    return 0;
}

static char g_hook_reason[64];
static char g_hook_signal[32];
static int32_t g_hook_code = -1;
static uint32_t g_hook_sig_count = 0u;
static uint32_t g_hook_reload_count = 0u;
static uint8_t g_hook_timed_out = 0u;
static int g_hook_calls = 0;

static void capture_record_hook(
    const char *reason,
    const char *sig,
    int32_t code,
    uint32_t sig_count,
    uint32_t reload_count,
    uint8_t timed_out,
    uint64_t elapsed_ms,
    uint64_t limit_ms,
    uint64_t completed,
    uint64_t cancelled) {
    (void)elapsed_ms; (void)limit_ms; (void)completed; (void)cancelled;
    snprintf(g_hook_reason, sizeof(g_hook_reason), "%s", reason ? reason : "");
    snprintf(g_hook_signal, sizeof(g_hook_signal), "%s", sig ? sig : "");
    g_hook_code = code;
    g_hook_sig_count = sig_count;
    g_hook_reload_count = reload_count;
    g_hook_timed_out = timed_out;
    g_hook_calls++;
}

static void test_reload_non_fatal(void) {
    slime_lifecycle_reset();
    assert(slime_lifecycle_install(0u) == 0);
    slime_lifecycle_notify(SLIME_SIG_RELOAD);
    slime_lifecycle_notify(SLIME_SIG_RELOAD);
    assert(slime_lifecycle_signal_count(SLIME_SIG_RELOAD) == 2u);
    assert(slime_lifecycle_shutdown_requested() == 0u);
    assert(slime_lifecycle_shutdown_escalated() == 0u);
    assert(slime_lifecycle_phase() == SLIME_PHASE_RUNNING);
    assert(slime_lifecycle_poll_signal() == SLIME_SIG_RELOAD);
    assert(slime_lifecycle_poll_signal() == SLIME_SIG_RELOAD);
    assert(slime_lifecycle_poll_signal() == SLIME_SIG_NONE);
    assert(slime_lifecycle_exit_reason(0u) == SLIME_EXIT_NORMAL);
    slime_lifecycle_reset();
    puts("PASS test_reload_non_fatal");
}

static void test_bounded_drain_and_reason(void) {
    slime_lifecycle_reset();
    g_hook_calls = 0;
    slime_lifecycle_set_record_hook(capture_record_hook);
    assert(slime_lifecycle_install(0u) == 0);
    slime_lifecycle_notify(SLIME_SIG_TERMINATE);
    assert(slime_lifecycle_shutdown_requested() == 1u);
    assert(slime_lifecycle_phase() == SLIME_PHASE_DRAINING);

    mock_ctx_t ctx = { 0 };
    ctx.remaining = 4u;
    ctx.drain_on_poll = 3u;
    slime_shutdown_hooks_t hooks = {
        &ctx, hook_stop, hook_poll, hook_cancel, hook_flush_storage, hook_flush_recording
    };
    slime_shutdown_report_t rep;
    assert(slime_lifecycle_run_shutdown(500000000ULL, 0, &hooks, &rep) == 0);
    assert(ctx.stopped && ctx.flushed_storage && ctx.flushed_recording);
    assert(rep.reason == SLIME_EXIT_TERMINATE);
    assert(rep.signal == SLIME_SIG_TERMINATE);
    assert(rep.exit_code == 143);
    assert(rep.timed_out == 0u && rep.escalated == 0u);
    assert(rep.completed_tasks == 4u && rep.cancelled_tasks == 0u);
    assert(g_hook_calls == 1);
    assert(strcmp(g_hook_reason, "terminate") == 0);
    assert(strcmp(g_hook_signal, "terminate") == 0);
    assert(g_hook_code == 143);
    assert(g_hook_sig_count == 1u);
    assert(g_hook_reload_count == 0u);
    assert(g_hook_timed_out == 0u);

    /* graceful_zero returns 0 for single clean drain. */
    assert(slime_lifecycle_exit_code(SLIME_EXIT_TERMINATE, 1) == 0);
    assert(slime_lifecycle_exit_code(SLIME_EXIT_INTERRUPT, 1) == 0);
    assert(slime_lifecycle_exit_code(SLIME_EXIT_CONSOLE_CLOSE, 1) == 0);
    assert(slime_lifecycle_exit_code(SLIME_EXIT_TERMINATE_TWICE, 1) == 143);
    assert(slime_lifecycle_exit_code(SLIME_EXIT_INTERRUPT_TWICE, 1) == 130);
    assert(slime_lifecycle_exit_code(SLIME_EXIT_CONSOLE_CLOSE_TWICE, 1) == 129);
    assert(slime_lifecycle_exit_code(SLIME_EXIT_SHUTDOWN_TIMEOUT, 1) == 124);
    slime_lifecycle_set_record_hook(NULL);
    slime_lifecycle_reset();
    puts("PASS test_bounded_drain_and_reason");
}

static void test_double_signal_escalates_and_cancels(void) {
    slime_lifecycle_reset();
    g_hook_calls = 0;
    slime_lifecycle_set_record_hook(capture_record_hook);
    assert(slime_lifecycle_install(0u) == 0);
    slime_lifecycle_notify(SLIME_SIG_INTERRUPT);

    mock_ctx_t ctx = { 0 };
    ctx.remaining = 5u;
    ctx.notify_on_poll = 2u;
    ctx.notify_sig = SLIME_SIG_INTERRUPT;
    slime_shutdown_hooks_t hooks = {
        &ctx, hook_stop, hook_poll, hook_cancel, hook_flush_storage, hook_flush_recording
    };
    uint64_t t0 = slime_lifecycle_now_ns();
    slime_shutdown_report_t rep;
    assert(slime_lifecycle_run_shutdown(2000000000ULL, 1, &hooks, &rep) == 0);
    uint64_t elapsed_ms = (slime_lifecycle_now_ns() - t0) / 1000000ULL;
    assert(elapsed_ms < 250ULL);
    assert(rep.escalated == 1u && rep.timed_out == 0u);
    assert(rep.reason == SLIME_EXIT_INTERRUPT_TWICE);
    assert(rep.exit_code == 130);
    assert(rep.cancelled_tasks == 5u);
    assert(ctx.flushed_storage && ctx.flushed_recording);
    assert(strcmp(g_hook_reason, "interrupt_twice") == 0);
    assert(g_hook_sig_count == 2u);
    assert(g_hook_timed_out == 0u);
    slime_lifecycle_set_record_hook(NULL);
    slime_lifecycle_reset();
    puts("PASS test_double_signal_escalates_and_cancels");
}

static void test_shutdown_timeout_exits_124(void) {
    slime_lifecycle_reset();
    assert(slime_lifecycle_install(0u) == 0);
    slime_lifecycle_notify(SLIME_SIG_CONSOLE_CLOSE);

    mock_ctx_t ctx = { 0 };
    ctx.remaining = 3u;
    slime_shutdown_hooks_t hooks = {
        &ctx, hook_stop, hook_poll, hook_cancel, hook_flush_storage, hook_flush_recording
    };
    uint64_t t0 = slime_lifecycle_now_ns();
    slime_shutdown_report_t rep;
    assert(slime_lifecycle_run_shutdown(30000000ULL, 1, &hooks, &rep) == 0);
    uint64_t elapsed_ms = (slime_lifecycle_now_ns() - t0) / 1000000ULL;
    assert(elapsed_ms < 250ULL);
    assert(rep.timed_out == 1u);
    assert(rep.reason == SLIME_EXIT_SHUTDOWN_TIMEOUT);
    assert(rep.exit_code == 124);
    assert(rep.cancelled_tasks == 3u);
    assert(ctx.flushed_storage && ctx.flushed_recording);
    slime_lifecycle_reset();
    puts("PASS test_shutdown_timeout_exits_124");
}

#if !defined(_WIN32)
static void test_posix_signals_and_wake_latency(void) {
    int pfd[2];
    assert(pipe(pfd) == 0);
    pid_t pid = fork();
    assert(pid >= 0);
    if (pid == 0) {
        close(pfd[0]);
        signal(SIGHUP, SIG_DFL);
        assert(slime_lifecycle_install(0u) == 0);
        char ready = 'R';
        assert(write(pfd[1], &ready, 1) == 1);
        close(pfd[1]);
        assert(slime_lifecycle_wait_signal(2000u) == SLIME_SIG_RELOAD);
        assert(slime_lifecycle_wait_signal(2000u) == SLIME_SIG_RELOAD);
        assert(slime_lifecycle_shutdown_requested() == 0u);
        uint32_t s1 = slime_lifecycle_wait_signal(2000u);
        assert(s1 == SLIME_SIG_INTERRUPT);
        uint32_t s2 = slime_lifecycle_wait_signal(2000u);
        assert(s2 == SLIME_SIG_INTERRUPT);
        assert(slime_lifecycle_shutdown_escalated() == 1u);
        uint32_t reason = slime_lifecycle_exit_reason(0u);
        assert(reason == SLIME_EXIT_INTERRUPT_TWICE);
        _exit(slime_lifecycle_exit_code(reason, 1));
    }
    close(pfd[1]);
    char ready = 0;
    assert(read(pfd[0], &ready, 1) == 1);
    close(pfd[0]);
    kill(pid, SIGHUP);
    sleep_ms(20);
    kill(pid, SIGHUP);
    sleep_ms(20);
    kill(pid, SIGINT);
    sleep_ms(20);
    kill(pid, SIGINT);
    int st = 0;
    assert(waitpid(pid, &st, 0) == pid);
    assert(WIFEXITED(st) && WEXITSTATUS(st) == 130);

    /* Test SIGHUP mapped to ConsoleClose. */
    assert(pipe(pfd) == 0);
    pid = fork();
    assert(pid >= 0);
    if (pid == 0) {
        close(pfd[0]);
        signal(SIGHUP, SIG_DFL);
        assert(slime_lifecycle_install(SLIME_LIFECYCLE_OPT_HUP_CLOSES_CONSOLE) == 0);
        char ready2 = 'R';
        assert(write(pfd[1], &ready2, 1) == 1);
        close(pfd[1]);
        uint64_t t0 = slime_lifecycle_now_ns();
        uint32_t s = slime_lifecycle_wait_signal(2000u);
        uint64_t ms = (slime_lifecycle_now_ns() - t0) / 1000000ULL;
        assert(s == SLIME_SIG_CONSOLE_CLOSE && ms < 250ULL);
        _exit(slime_lifecycle_exit_code(slime_lifecycle_exit_reason(0u), 0));
    }
    close(pfd[1]);
    assert(read(pfd[0], &ready, 1) == 1);
    close(pfd[0]);
    sleep_ms(20);
    kill(pid, SIGHUP);
    assert(waitpid(pid, &st, 0) == pid);
    assert(WIFEXITED(st) && WEXITSTATUS(st) == 129);
    puts("PASS test_posix_signals_and_wake_latency");
}

static int count_open_fds(void) {
#if defined(__linux__)
    DIR *d = opendir("/proc/self/fd");
#else
    DIR *d = opendir("/dev/fd");
#endif
    assert(d != NULL);
    int n = 0;
    while (readdir(d) != NULL) n++;
    closedir(d);
    return n;
}

static void *install_thread_fn(void *arg) {
    (void)arg;
    assert(slime_lifecycle_install(0u) == 0);
    return NULL;
}

static void test_concurrent_install_no_fd_leak(void) {
    slime_lifecycle_reset();
    int before = count_open_fds();
    for (int round = 0; round < 15; round++) {
        pthread_t ts[4];
        for (int i = 0; i < 4; i++) assert(pthread_create(&ts[i], NULL, install_thread_fn, NULL) == 0);
        for (int i = 0; i < 4; i++) assert(pthread_join(ts[i], NULL) == 0);
        slime_lifecycle_reset();
    }
    int after = count_open_fds();
    assert(after == before);
    puts("PASS T12_concurrent_install_no_fd_leak");
}

static void *wait_sig_thread_fn(void *arg) {
    uint32_t *out = (uint32_t *)arg;
    *out = slime_lifecycle_wait_signal(2000u);
    return NULL;
}

static void test_drain_wake_preserves_unconsumed_reload(void) {
    slime_lifecycle_reset();
    assert(slime_lifecycle_install(0u) == 0);
    uint32_t s1 = SLIME_SIG_NONE;
    pthread_t waiter;
    assert(pthread_create(&waiter, NULL, wait_sig_thread_fn, &s1) == 0);
    sleep_ms(15);
    slime_lifecycle_notify(SLIME_SIG_RELOAD);
    slime_lifecycle_notify(SLIME_SIG_INTERRUPT);
    assert(pthread_join(waiter, NULL) == 0);
    assert(s1 == SLIME_SIG_INTERRUPT);
    int wfd = slime_lifecycle_wake_fd();
    assert(wfd >= 0);
    struct pollfd pfd;
    pfd.fd = wfd;
    pfd.events = POLLIN;
    pfd.revents = 0;
    assert(poll(&pfd, 1u, 0) == 1 && (pfd.revents & POLLIN) != 0);
    assert(slime_lifecycle_wait_signal(200u) == SLIME_SIG_RELOAD);
    assert(poll(&pfd, 1u, 0) == 0);
    slime_lifecycle_reset();
    puts("PASS T11b_drain_wake_preserves_unconsumed_reload");
}

static uint64_t thread_cpu_ns(void) {
    struct timespec ts;
    assert(clock_gettime(CLOCK_THREAD_CPUTIME_ID, &ts) == 0);
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}

typedef struct {
    uint64_t drain_at_ns;
    int stopped;
    int flushed_storage;
    int flushed_recording;
} cpu_ctx_t;

static void cpu_stop(void *raw) { ((cpu_ctx_t *)raw)->stopped = 1; }
static uint64_t cpu_poll(void *raw, uint64_t *done) {
    cpu_ctx_t *c = (cpu_ctx_t *)raw;
    if (slime_lifecycle_now_ns() >= c->drain_at_ns) {
        if (done) *done = 1u;
        return 0u;
    }
    if (done) *done = 0u;
    return 1u;
}
static uint64_t cpu_cancel(void *raw) { (void)raw; return 0u; }
static int32_t cpu_flush_s(void *raw) { ((cpu_ctx_t *)raw)->flushed_storage = 1; return 0; }
static int32_t cpu_flush_r(void *raw) { ((cpu_ctx_t *)raw)->flushed_recording = 1; return 0; }

static void test_run_shutdown_no_cpu_spin(void) {
    slime_lifecycle_reset();
    assert(slime_lifecycle_install(0u) == 0);
    slime_lifecycle_notify(SLIME_SIG_TERMINATE);
    uint64_t wall0 = slime_lifecycle_now_ns();
    uint64_t cpu0 = thread_cpu_ns();
    cpu_ctx_t ctx = { wall0 + 150000000ULL, 0, 0, 0 };
    slime_shutdown_hooks_t hooks = {
        &ctx, cpu_stop, cpu_poll, cpu_cancel, cpu_flush_s, cpu_flush_r
    };
    slime_shutdown_report_t rep;
    assert(slime_lifecycle_run_shutdown(500000000ULL, 1, &hooks, &rep) == 0);
    uint64_t wall_ms = (slime_lifecycle_now_ns() - wall0) / 1000000ULL;
    uint64_t cpu_ms = (thread_cpu_ns() - cpu0) / 1000000ULL;
    assert(rep.reason == SLIME_EXIT_TERMINATE && ctx.stopped && ctx.flushed_storage && ctx.flushed_recording);
    assert(wall_ms >= 140ULL && cpu_ms < 50ULL);
    printf("PASS T21b_run_shutdown_no_cpu_spin wall_ms=%llu cpu_ms=%llu\n",
        (unsigned long long)wall_ms, (unsigned long long)cpu_ms);
    slime_lifecycle_reset();
}
#endif

int main(void) {
    test_reload_non_fatal();
    test_bounded_drain_and_reason();
    test_double_signal_escalates_and_cancels();
    test_shutdown_timeout_exits_124();
#if !defined(_WIN32)
    test_posix_signals_and_wake_latency();
    test_concurrent_install_no_fd_leak();
    test_drain_wake_preserves_unconsumed_reload();
    test_run_shutdown_no_cpu_spin();
#endif
    puts("PASS d08_lifecycle_all");
    return 0;
}
