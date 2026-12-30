#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#elif !defined(_WIN32)
#define _POSIX_C_SOURCE 200809L
#endif

#include "slime_lifecycle.h"

#include <errno.h>
#include <signal.h>
#include <stdatomic.h>
#include <stdint.h>
#include <string.h>

#if defined(_WIN32)
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#else
#include <fcntl.h>
#include <poll.h>
#include <time.h>
#include <unistd.h>
#endif

static _Atomic uint32_t s_installed = 0u;
static _Atomic uint32_t s_opts = 0u;
static _Atomic uint32_t s_total[5] = { 0u, 0u, 0u, 0u, 0u };
static _Atomic uint32_t s_consumed[5] = { 0u, 0u, 0u, 0u, 0u };
static _Atomic uint32_t s_shutdown_count = 0u;
static _Atomic uint32_t s_first_shutdown_sig = 0u;
static _Atomic uint32_t s_last_shutdown_sig = 0u;
static _Atomic uint32_t s_escalated = 0u;
static _Atomic uint32_t s_phase = SLIME_PHASE_RUNNING;
static _Atomic uint32_t s_final_reason = SLIME_EXIT_NORMAL;
static _Atomic int32_t s_final_exit_code = 0;
static _Atomic uint8_t s_final_timed_out = 0u;
static _Atomic uint8_t s_has_final = 0u;
static _Atomic uint64_t s_final_elapsed_ns = 0u;
static _Atomic uint64_t s_final_limit_ns = 0u;
static _Atomic uint64_t s_drain_start_ns = 0u;
static _Atomic uint64_t s_final_completed = 0u;
static _Atomic uint64_t s_final_cancelled = 0u;
static _Atomic uint32_t s_win_close_budget_ms = 3500u;
static atomic_flag s_record_hook_lock = ATOMIC_FLAG_INIT;
static atomic_flag s_install_lock = ATOMIC_FLAG_INIT;
static slime_lifecycle_record_fn s_record_hook = NULL;

static void install_lock(void) {
    while (atomic_flag_test_and_set_explicit(&s_install_lock, memory_order_acquire)) {}
}

static void install_unlock(void) {
    atomic_flag_clear_explicit(&s_install_lock, memory_order_release);
}

static void hook_lock(void) {
    while (atomic_flag_test_and_set_explicit(&s_record_hook_lock, memory_order_acquire)) {}
}

static void hook_unlock(void) {
    atomic_flag_clear_explicit(&s_record_hook_lock, memory_order_release);
}

#if defined(_WIN32)
static HANDLE s_wake_ev = NULL;
static HANDLE s_done_ev = NULL;
#else
static _Atomic int s_wake_rd = -1;
static _Atomic int s_wake_wr = -1;
static struct sigaction s_prev_int;
static struct sigaction s_prev_term;
static struct sigaction s_prev_hup;
static int s_have_prev = 0;
#endif

uint64_t slime_lifecycle_now_ns(void) {
#if defined(_WIN32)
    static LARGE_INTEGER freq = { 0 };
    LARGE_INTEGER cnt;
    if (freq.QuadPart == 0) {
        if (!QueryPerformanceFrequency(&freq) || freq.QuadPart <= 0) {
            return (uint64_t)GetTickCount64() * 1000000ULL;
        }
    }
    if (!QueryPerformanceCounter(&cnt) || cnt.QuadPart <= 0) {
        return (uint64_t)GetTickCount64() * 1000000ULL;
    }
    uint64_t c = (uint64_t)cnt.QuadPart;
    uint64_t f = (uint64_t)freq.QuadPart;
    uint64_t q = c / f;
    uint64_t r = c % f;
    return q * 1000000000ULL + (r * 1000000000ULL) / f;
#else
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) return 0u;
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
#endif
}

static uint64_t sat_add_u64(uint64_t a, uint64_t b) {
    return (b > UINT64_MAX - a) ? UINT64_MAX : (a + b);
}

static void sleep_slice_ms(uint64_t ms) {
    if (ms == 0u) return;
#if defined(_WIN32)
    Sleep((DWORD)(ms > 50u ? 50u : ms));
#else
    struct timespec ts;
    uint64_t clamped = ms > 50u ? 50u : ms;
    ts.tv_sec = (time_t)(clamped / 1000u);
    ts.tv_nsec = (long)((clamped % 1000u) * 1000000u);
    (void)nanosleep(&ts, NULL);
#endif
}

static void wake_signal_waiters(void) {
#if defined(_WIN32)
    HANDLE ev = s_wake_ev;
    if (ev) (void)SetEvent(ev);
#else
    int wr = atomic_load_explicit(&s_wake_wr, memory_order_relaxed);
    if (wr >= 0) {
        int saved = errno;
        unsigned char b = 1u;
        ssize_t n;
        do {
            n = write(wr, &b, 1u);
        } while (n < 0 && errno == EINTR);
        errno = saved;
    }
#endif
}

static void record_signal_async_safe(uint32_t sig) {
    if (sig < SLIME_SIG_INTERRUPT || sig > SLIME_SIG_CONSOLE_CLOSE) return;
    (void)atomic_fetch_add_explicit(&s_total[sig], 1u, memory_order_acq_rel);
    if (sig != SLIME_SIG_RELOAD) {
        uint32_t prev = atomic_fetch_add_explicit(&s_shutdown_count, 1u, memory_order_acq_rel);
        uint32_t expected = 0u;
        (void)atomic_compare_exchange_strong_explicit(
            &s_first_shutdown_sig, &expected, sig, memory_order_acq_rel, memory_order_relaxed);
        atomic_store_explicit(&s_last_shutdown_sig, sig, memory_order_release);
        if (prev == 0u) {
            uint32_t cur_phase = SLIME_PHASE_RUNNING;
            (void)atomic_compare_exchange_strong_explicit(
                &s_phase, &cur_phase, SLIME_PHASE_DRAINING,
                memory_order_acq_rel, memory_order_relaxed);
        } else {
            atomic_store_explicit(&s_escalated, 1u, memory_order_release);
            uint32_t cur_phase = atomic_load_explicit(&s_phase, memory_order_acquire);
            while (cur_phase < SLIME_PHASE_CANCELLING) {
                if (atomic_compare_exchange_weak_explicit(
                        &s_phase, &cur_phase, SLIME_PHASE_CANCELLING,
                        memory_order_acq_rel, memory_order_relaxed)) {
                    break;
                }
            }
        }
    }
    wake_signal_waiters();
}

static void on_platform_signal(int sig) {
    int saved = errno;
#if defined(_WIN32)
    /* Windows CRT can reset handlers to SIG_DFL on delivery. */
    (void)signal(sig, on_platform_signal);
#endif
    if (sig == SIGINT) {
        record_signal_async_safe(SLIME_SIG_INTERRUPT);
    } else if (sig == SIGTERM) {
        record_signal_async_safe(SLIME_SIG_TERMINATE);
    }
#if !defined(_WIN32)
    else if (sig == SIGHUP) {
        uint32_t opts = atomic_load_explicit(&s_opts, memory_order_relaxed);
        if (opts & SLIME_LIFECYCLE_OPT_HUP_CLOSES_CONSOLE) {
            record_signal_async_safe(SLIME_SIG_CONSOLE_CLOSE);
        } else {
            record_signal_async_safe(SLIME_SIG_RELOAD);
        }
    }
#endif
    errno = saved;
}

#if defined(_WIN32)
static BOOL WINAPI on_console_ctrl(DWORD type) {
    switch (type) {
    case CTRL_C_EVENT:
    case CTRL_BREAK_EVENT:
        record_signal_async_safe(SLIME_SIG_INTERRUPT);
        return TRUE;
    case CTRL_CLOSE_EVENT:
    case CTRL_LOGOFF_EVENT:
    case CTRL_SHUTDOWN_EVENT: {
        record_signal_async_safe(SLIME_SIG_CONSOLE_CLOSE);
        HANDLE done = s_done_ev;
        if (done) {
            uint32_t budget = atomic_load_explicit(&s_win_close_budget_ms, memory_order_acquire);
            (void)WaitForSingleObject(done, (DWORD)budget);
        }
        return TRUE;
    }
    default:
        return FALSE;
    }
}
#endif

static int open_wake_channel(void) {
#if defined(_WIN32)
    if (!s_wake_ev) {
        s_wake_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
        if (!s_wake_ev) return -1;
    }
    if (!s_done_ev) {
        s_done_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
        if (!s_done_ev) return -1;
    }
    return 0;
#else
    if (atomic_load_explicit(&s_wake_rd, memory_order_acquire) >= 0) return 0;
    int fds[2] = { -1, -1 };
#if defined(__linux__)
    if (pipe2(fds, O_NONBLOCK | O_CLOEXEC) != 0) return -1;
#else
    if (pipe(fds) != 0) return -1;
    for (int i = 0; i < 2; i++) {
        int fl = fcntl(fds[i], F_GETFL, 0);
        int fdfl = fcntl(fds[i], F_GETFD, 0);
        if (fl < 0 || fcntl(fds[i], F_SETFL, fl | O_NONBLOCK) < 0 ||
            fdfl < 0 || fcntl(fds[i], F_SETFD, fdfl | FD_CLOEXEC) < 0) {
            close(fds[0]);
            close(fds[1]);
            return -1;
        }
    }
#endif
    atomic_store_explicit(&s_wake_rd, fds[0], memory_order_release);
    atomic_store_explicit(&s_wake_wr, fds[1], memory_order_release);
    return 0;
#endif
}

int slime_lifecycle_install(uint32_t opts) {
    install_lock();
    atomic_store_explicit(&s_opts, opts, memory_order_release);
    if (open_wake_channel() != 0) {
        install_unlock();
        return -1;
    }
    uint32_t expected = 0u;
    if (!atomic_compare_exchange_strong_explicit(
            &s_installed, &expected, 1u, memory_order_acq_rel, memory_order_acquire)) {
        install_unlock();
        return 0;
    }
#if defined(_WIN32)
    (void)ResetEvent(s_done_ev);
    (void)signal(SIGINT, on_platform_signal);
    (void)signal(SIGTERM, on_platform_signal);
    (void)SetConsoleCtrlHandler(on_console_ctrl, TRUE);
#else
    struct sigaction sa;
    memset(&sa, 0, sizeof(sa));
    sa.sa_handler = on_platform_signal;
    sigemptyset(&sa.sa_mask);
    sigaddset(&sa.sa_mask, SIGINT);
    sigaddset(&sa.sa_mask, SIGTERM);
    sigaddset(&sa.sa_mask, SIGHUP);
    sa.sa_flags = 0;
    if (sigaction(SIGINT, &sa, &s_prev_int) != 0) {
        atomic_store_explicit(&s_installed, 0u, memory_order_release);
        install_unlock();
        return -1;
    }
    if (sigaction(SIGTERM, &sa, &s_prev_term) != 0) {
        (void)sigaction(SIGINT, &s_prev_int, NULL);
        atomic_store_explicit(&s_installed, 0u, memory_order_release);
        install_unlock();
        return -1;
    }
    if (sigaction(SIGHUP, &sa, &s_prev_hup) != 0) {
        (void)sigaction(SIGTERM, &s_prev_term, NULL);
        (void)sigaction(SIGINT, &s_prev_int, NULL);
        atomic_store_explicit(&s_installed, 0u, memory_order_release);
        install_unlock();
        return -1;
    }
    s_have_prev = 1;
#endif
    install_unlock();
    return 0;
}

void slime_lifecycle_reset(void) {
    install_lock();
#if defined(_WIN32)
    if (atomic_load_explicit(&s_installed, memory_order_acquire)) {
        (void)SetConsoleCtrlHandler(on_console_ctrl, FALSE);
        (void)signal(SIGINT, SIG_DFL);
        (void)signal(SIGTERM, SIG_DFL);
    }
    if (s_wake_ev) (void)ResetEvent(s_wake_ev);
    if (s_done_ev) (void)ResetEvent(s_done_ev);
#else
    if (s_have_prev) {
        (void)sigaction(SIGINT, &s_prev_int, NULL);
        (void)sigaction(SIGTERM, &s_prev_term, NULL);
        (void)sigaction(SIGHUP, &s_prev_hup, NULL);
        s_have_prev = 0;
    }
    int rd = atomic_exchange_explicit(&s_wake_rd, -1, memory_order_acq_rel);
    int wr = atomic_exchange_explicit(&s_wake_wr, -1, memory_order_acq_rel);
    if (rd >= 0) close(rd);
    if (wr >= 0) close(wr);
#endif
    atomic_store_explicit(&s_installed, 0u, memory_order_release);
    atomic_store_explicit(&s_opts, 0u, memory_order_release);
    for (int i = 0; i < 5; i++) {
        atomic_store_explicit(&s_total[i], 0u, memory_order_release);
        atomic_store_explicit(&s_consumed[i], 0u, memory_order_release);
    }
    atomic_store_explicit(&s_shutdown_count, 0u, memory_order_release);
    atomic_store_explicit(&s_first_shutdown_sig, 0u, memory_order_release);
    atomic_store_explicit(&s_last_shutdown_sig, 0u, memory_order_release);
    atomic_store_explicit(&s_escalated, 0u, memory_order_release);
    atomic_store_explicit(&s_phase, SLIME_PHASE_RUNNING, memory_order_release);
    atomic_store_explicit(&s_final_reason, SLIME_EXIT_NORMAL, memory_order_release);
    atomic_store_explicit(&s_final_exit_code, 0, memory_order_release);
    atomic_store_explicit(&s_final_timed_out, 0u, memory_order_release);
    atomic_store_explicit(&s_has_final, 0u, memory_order_release);
    atomic_store_explicit(&s_final_elapsed_ns, 0u, memory_order_release);
    atomic_store_explicit(&s_final_limit_ns, 0u, memory_order_release);
    atomic_store_explicit(&s_drain_start_ns, 0u, memory_order_release);
    atomic_store_explicit(&s_final_completed, 0u, memory_order_release);
    atomic_store_explicit(&s_final_cancelled, 0u, memory_order_release);
    install_unlock();
}

void slime_lifecycle_set_console_close_budget_ms(uint32_t ms) {
    uint32_t clamped = (ms == 0u) ? 1u : (ms > 4500u ? 4500u : ms);
    atomic_store_explicit(&s_win_close_budget_ms, clamped, memory_order_release);
}

void slime_lifecycle_set_record_hook(slime_lifecycle_record_fn fn) {
    hook_lock();
    s_record_hook = fn;
    hook_unlock();
}

void slime_lifecycle_notify(uint32_t sig) {
    record_signal_async_safe(sig);
}

uint32_t slime_lifecycle_poll_signal(void) {
    static const uint32_t order[4] = {
        SLIME_SIG_INTERRUPT,
        SLIME_SIG_TERMINATE,
        SLIME_SIG_CONSOLE_CLOSE,
        SLIME_SIG_RELOAD
    };
    for (int i = 0; i < 4; i++) {
        uint32_t sig = order[i];
        uint32_t cons = atomic_load_explicit(&s_consumed[sig], memory_order_acquire);
        for (;;) {
            uint32_t tot = atomic_load_explicit(&s_total[sig], memory_order_acquire);
            if (tot == cons) break;
            if (atomic_compare_exchange_weak_explicit(
                    &s_consumed[sig], &cons, cons + 1u,
                    memory_order_acq_rel, memory_order_relaxed)) {
                return sig;
            }
        }
    }
    return SLIME_SIG_NONE;
}

void slime_lifecycle_drain_wake(void) {
#if defined(_WIN32)
    HANDLE ev = s_wake_ev;
    if (ev) (void)ResetEvent(ev);
#else
    int rd = atomic_load_explicit(&s_wake_rd, memory_order_acquire);
    if (rd < 0) return;
    unsigned char buf[64];
    for (;;) {
        ssize_t n = read(rd, buf, sizeof(buf));
        if (n <= 0) break;
    }
#endif
}

int slime_lifecycle_wake_fd(void) {
#if defined(_WIN32)
    return -1;
#else
    return atomic_load_explicit(&s_wake_rd, memory_order_acquire);
#endif
}

static uint8_t has_unconsumed_signal(void) {
    for (uint32_t sig = SLIME_SIG_INTERRUPT; sig <= SLIME_SIG_CONSOLE_CLOSE; sig++) {
        uint32_t tot = atomic_load_explicit(&s_total[sig], memory_order_acquire);
        uint32_t cons = atomic_load_explicit(&s_consumed[sig], memory_order_acquire);
        if (tot != cons) return 1u;
    }
    return 0u;
}

uint32_t slime_lifecycle_wait_signal(uint64_t timeout_ms) {
    uint32_t sig = slime_lifecycle_poll_signal();
    if (sig != SLIME_SIG_NONE) {
        slime_lifecycle_drain_wake();
        if (has_unconsumed_signal()) wake_signal_waiters();
        return sig;
    }
    if (timeout_ms == 0u) return SLIME_SIG_NONE;

    uint64_t start = slime_lifecycle_now_ns();
    uint64_t limit_ns = (timeout_ms > UINT64_MAX / 1000000ULL)
        ? UINT64_MAX
        : timeout_ms * 1000000ULL;
    uint64_t dl = sat_add_u64(start, limit_ns);
    for (;;) {
        sig = slime_lifecycle_poll_signal();
        if (sig != SLIME_SIG_NONE) {
            slime_lifecycle_drain_wake();
            if (has_unconsumed_signal()) wake_signal_waiters();
            return sig;
        }
        uint64_t now = slime_lifecycle_now_ns();
        if (now >= dl) return SLIME_SIG_NONE;
        uint64_t rem_ms = (dl - now + 999999ULL) / 1000000ULL;
#if defined(_WIN32)
        HANDLE ev = s_wake_ev;
        if (!ev) {
            sleep_slice_ms(rem_ms);
        } else {
            DWORD wait_ms = (rem_ms > 50u) ? 50u : (DWORD)rem_ms;
            DWORD wr = WaitForSingleObject(ev, wait_ms);
            if (wr == WAIT_OBJECT_0 && !has_unconsumed_signal()) (void)ResetEvent(ev);
        }
#else
        int rd = atomic_load_explicit(&s_wake_rd, memory_order_acquire);
        if (rd < 0) {
            sleep_slice_ms(rem_ms);
        } else {
            struct pollfd pfd;
            pfd.fd = rd;
            pfd.events = POLLIN;
            pfd.revents = 0;
            int wait_ms = (rem_ms > 5000u) ? 5000 : (int)rem_ms;
            int pr = poll(&pfd, 1u, wait_ms);
            if (pr > 0 && !has_unconsumed_signal()) slime_lifecycle_drain_wake();
            else if (pr < 0 && errno != EINTR) return SLIME_SIG_NONE;
        }
#endif
    }
}

uint32_t slime_lifecycle_signal_count(uint32_t sig) {
    if (sig >= 5u) return 0u;
    return atomic_load_explicit(&s_total[sig], memory_order_acquire);
}

uint32_t slime_lifecycle_shutdown_count(void) {
    return atomic_load_explicit(&s_shutdown_count, memory_order_acquire);
}

uint8_t slime_lifecycle_shutdown_requested(void) {
    return atomic_load_explicit(&s_shutdown_count, memory_order_acquire) > 0u ? 1u : 0u;
}

uint8_t slime_lifecycle_shutdown_escalated(void) {
    return atomic_load_explicit(&s_escalated, memory_order_acquire) ? 1u : 0u;
}

uint8_t slime_lifecycle_has_wake_signal(void) {
    if (atomic_load_explicit(&s_shutdown_count, memory_order_acquire) > 0u) return 1u;
    uint32_t r_tot = atomic_load_explicit(&s_total[SLIME_SIG_RELOAD], memory_order_acquire);
    uint32_t r_cons = atomic_load_explicit(&s_consumed[SLIME_SIG_RELOAD], memory_order_acquire);
    return (r_tot != r_cons) ? 1u : 0u;
}

uint32_t slime_lifecycle_first_shutdown_signal(void) {
    return atomic_load_explicit(&s_first_shutdown_sig, memory_order_acquire);
}

uint32_t slime_lifecycle_phase(void) {
    return atomic_load_explicit(&s_phase, memory_order_acquire);
}

void slime_lifecycle_set_phase(uint32_t phase) {
    if (phase <= SLIME_PHASE_STOPPED) {
        if (phase == SLIME_PHASE_DRAINING || phase == SLIME_PHASE_CANCELLING) {
            uint64_t expected = 0u;
            uint64_t now = slime_lifecycle_now_ns();
            if (now > 0u) {
                (void)atomic_compare_exchange_strong_explicit(
                    &s_drain_start_ns, &expected, now,
                    memory_order_acq_rel, memory_order_relaxed);
            }
        }
        atomic_store_explicit(&s_phase, phase, memory_order_release);
    }
}

uint32_t slime_lifecycle_exit_reason(uint8_t timed_out) {
    if (timed_out) return SLIME_EXIT_SHUTDOWN_TIMEOUT;
    uint32_t first = atomic_load_explicit(&s_first_shutdown_sig, memory_order_acquire);
    uint8_t esc = atomic_load_explicit(&s_escalated, memory_order_acquire) ? 1u : 0u;
    switch (first) {
    case SLIME_SIG_INTERRUPT:
        return esc ? SLIME_EXIT_INTERRUPT_TWICE : SLIME_EXIT_INTERRUPT;
    case SLIME_SIG_TERMINATE:
        return esc ? SLIME_EXIT_TERMINATE_TWICE : SLIME_EXIT_TERMINATE;
    case SLIME_SIG_CONSOLE_CLOSE:
        return esc ? SLIME_EXIT_CONSOLE_CLOSE_TWICE : SLIME_EXIT_CONSOLE_CLOSE;
    default:
        return SLIME_EXIT_NORMAL;
    }
}

const char *slime_lifecycle_signal_name(uint32_t sig) {
    switch (sig) {
    case SLIME_SIG_INTERRUPT: return "interrupt";
    case SLIME_SIG_TERMINATE: return "terminate";
    case SLIME_SIG_RELOAD: return "reload";
    case SLIME_SIG_CONSOLE_CLOSE: return "console_close";
    default: return "none";
    }
}

const char *slime_lifecycle_reason_name(uint32_t reason) {
    switch (reason) {
    case SLIME_EXIT_INTERRUPT: return "interrupt";
    case SLIME_EXIT_TERMINATE: return "terminate";
    case SLIME_EXIT_RELOAD: return "reload";
    case SLIME_EXIT_CONSOLE_CLOSE: return "console_close";
    case SLIME_EXIT_INTERRUPT_TWICE: return "interrupt_twice";
    case SLIME_EXIT_TERMINATE_TWICE: return "terminate_twice";
    case SLIME_EXIT_CONSOLE_CLOSE_TWICE: return "console_close_twice";
    case SLIME_EXIT_SHUTDOWN_TIMEOUT: return "shutdown_timeout";
    case SLIME_EXIT_KILLED: return "killed";
    default: return "normal";
    }
}

int32_t slime_lifecycle_exit_code(uint32_t reason, int graceful_zero) {
    if (graceful_zero) {
        if (reason == SLIME_EXIT_NORMAL ||
            reason == SLIME_EXIT_INTERRUPT ||
            reason == SLIME_EXIT_TERMINATE ||
            reason == SLIME_EXIT_CONSOLE_CLOSE) {
            return 0;
        }
    }
    switch (reason) {
    case SLIME_EXIT_NORMAL: return 0;
    case SLIME_EXIT_INTERRUPT:
    case SLIME_EXIT_INTERRUPT_TWICE: return 130;
    case SLIME_EXIT_TERMINATE:
    case SLIME_EXIT_TERMINATE_TWICE: return 143;
    case SLIME_EXIT_RELOAD:
    case SLIME_EXIT_CONSOLE_CLOSE:
    case SLIME_EXIT_CONSOLE_CLOSE_TWICE: return 129;
    case SLIME_EXIT_SHUTDOWN_TIMEOUT: return 124;
    case SLIME_EXIT_KILLED: return 137;
    default: return 1;
    }
}

void slime_lifecycle_snapshot(slime_shutdown_report_t *out_report, int graceful_zero) {
    if (!out_report) return;
    memset(out_report, 0, sizeof(*out_report));
    uint8_t has_final = atomic_load_explicit(&s_has_final, memory_order_acquire);
    uint8_t timed_out = has_final
        ? atomic_load_explicit(&s_final_timed_out, memory_order_acquire)
        : 0u;
    uint32_t reason = has_final
        ? atomic_load_explicit(&s_final_reason, memory_order_acquire)
        : slime_lifecycle_exit_reason(timed_out);
    int32_t code = has_final
        ? atomic_load_explicit(&s_final_exit_code, memory_order_acquire)
        : slime_lifecycle_exit_code(reason, graceful_zero);
    uint32_t sig = atomic_load_explicit(&s_first_shutdown_sig, memory_order_acquire);
    if (sig == SLIME_SIG_NONE && atomic_load_explicit(&s_total[SLIME_SIG_RELOAD], memory_order_acquire) > 0u) {
        sig = SLIME_SIG_RELOAD;
    }
    out_report->reason = reason;
    out_report->signal = sig;
    out_report->signal_count = atomic_load_explicit(&s_shutdown_count, memory_order_acquire);
    out_report->reload_count = atomic_load_explicit(&s_total[SLIME_SIG_RELOAD], memory_order_acquire);
    out_report->exit_code = code;
    out_report->timed_out = timed_out;
    out_report->escalated = atomic_load_explicit(&s_escalated, memory_order_acquire) ? 1u : 0u;
    out_report->elapsed_ns = atomic_load_explicit(&s_final_elapsed_ns, memory_order_acquire);
    out_report->limit_ns = atomic_load_explicit(&s_final_limit_ns, memory_order_acquire);
    out_report->completed_tasks = atomic_load_explicit(&s_final_completed, memory_order_acquire);
    out_report->cancelled_tasks = atomic_load_explicit(&s_final_cancelled, memory_order_acquire);
}

static void invoke_record_hook(const slime_shutdown_report_t *rep) {
    hook_lock();
    slime_lifecycle_record_fn fn = s_record_hook;
    hook_unlock();
    if (!fn || !rep) return;
    fn(
        slime_lifecycle_reason_name(rep->reason),
        slime_lifecycle_signal_name(rep->signal),
        rep->exit_code,
        rep->signal_count,
        rep->reload_count,
        rep->timed_out,
        rep->elapsed_ns / 1000000ULL,
        rep->limit_ns / 1000000ULL,
        rep->completed_tasks,
        rep->cancelled_tasks);
}

static void signal_win_done(void) {
#if defined(_WIN32)
    HANDLE done = s_done_ev;
    if (done) (void)SetEvent(done);
#endif
}

static void mark_stopped_impl(
    uint32_t reason,
    int32_t exit_code,
    uint8_t timed_out,
    uint64_t completed_tasks,
    uint64_t cancelled_tasks,
    int notify_done) {
    atomic_store_explicit(&s_final_reason, reason, memory_order_release);
    atomic_store_explicit(&s_final_exit_code, exit_code, memory_order_release);
    atomic_store_explicit(&s_final_timed_out, timed_out ? 1u : 0u, memory_order_release);
    atomic_store_explicit(&s_final_completed, completed_tasks, memory_order_release);
    atomic_store_explicit(&s_final_cancelled, cancelled_tasks, memory_order_release);
    if (atomic_load_explicit(&s_final_elapsed_ns, memory_order_acquire) == 0u) {
        uint64_t ds = atomic_load_explicit(&s_drain_start_ns, memory_order_acquire);
        if (ds > 0u) {
            uint64_t now = slime_lifecycle_now_ns();
            if (now >= ds) {
                atomic_store_explicit(&s_final_elapsed_ns, now - ds, memory_order_release);
            }
        }
    }
    atomic_store_explicit(&s_has_final, 1u, memory_order_release);
    atomic_store_explicit(&s_phase, SLIME_PHASE_STOPPED, memory_order_release);

    slime_shutdown_report_t rep;
    slime_lifecycle_snapshot(&rep, 0);
    invoke_record_hook(&rep);
    if (notify_done) signal_win_done();
}

void slime_lifecycle_mark_stopped(
    uint32_t reason,
    int32_t exit_code,
    uint8_t timed_out,
    uint64_t completed_tasks,
    uint64_t cancelled_tasks) {
    mark_stopped_impl(reason, exit_code, timed_out, completed_tasks, cancelled_tasks, 1);
}

int slime_lifecycle_run_shutdown(
    uint64_t limit_ns,
    int graceful_zero,
    const slime_shutdown_hooks_t *hooks,
    slime_shutdown_report_t *out_report) {
    uint64_t start_ns = slime_lifecycle_now_ns();
    uint64_t dl_ns = sat_add_u64(start_ns, limit_ns);
    atomic_store_explicit(&s_final_limit_ns, limit_ns, memory_order_release);

    uint8_t escalated = atomic_load_explicit(&s_escalated, memory_order_acquire) ? 1u : 0u;
    atomic_store_explicit(
        &s_phase, escalated ? SLIME_PHASE_CANCELLING : SLIME_PHASE_DRAINING, memory_order_release);

    if (hooks && hooks->stop_accept) {
        hooks->stop_accept(hooks->ctx);
    }

    uint64_t completed = 0u;
    uint64_t cancelled = 0u;
    uint8_t timed_out = 0u;
    int did_cancel = 0;

    for (;;) {
        uint64_t now = slime_lifecycle_now_ns();
        escalated = atomic_load_explicit(&s_escalated, memory_order_acquire) ? 1u : 0u;
        uint64_t remaining = 0u;
        if (hooks && hooks->poll_tasks) {
            uint64_t done = 0u;
            remaining = hooks->poll_tasks(hooks->ctx, &done);
            completed = done;
        }
        if (remaining == 0u) break;

        if (escalated || now >= dl_ns) {
            if (now >= dl_ns && !escalated) timed_out = 1u;
            atomic_store_explicit(
                &s_phase, timed_out ? SLIME_PHASE_TIMED_OUT : SLIME_PHASE_CANCELLING,
                memory_order_release);
            if (!did_cancel) {
                did_cancel = 1;
                if (hooks && hooks->cancel_tasks) {
                    cancelled = hooks->cancel_tasks(hooks->ctx);
                }
            }
            if (hooks && hooks->poll_tasks) {
                uint64_t done = 0u;
                remaining = hooks->poll_tasks(hooks->ctx, &done);
                completed = done;
            } else {
                remaining = 0u;
            }
            /* Bound post-cancel wait tightly to avoid hanging on unresponsive tasks. */
            if (remaining == 0u || now >= dl_ns || escalated) break;
        }

        uint64_t rem_ns = (dl_ns > now) ? (dl_ns - now) : 0u;
        uint64_t wait_ms = (rem_ns + 999999ULL) / 1000000ULL;
        if (wait_ms > 5u) wait_ms = 5u;
        (void)slime_lifecycle_wait_signal(wait_ms);
    }

    atomic_store_explicit(&s_phase, SLIME_PHASE_FLUSHING, memory_order_release);
    int32_t storage_rc = 0;
    int32_t record_rc = 0;
    if (hooks && hooks->flush_storage) {
        storage_rc = hooks->flush_storage(hooks->ctx);
    }

    uint64_t elapsed_ns = slime_lifecycle_now_ns() - start_ns;
    atomic_store_explicit(&s_final_elapsed_ns, elapsed_ns, memory_order_release);

    uint32_t reason = slime_lifecycle_exit_reason(timed_out);
    int32_t exit_code = slime_lifecycle_exit_code(reason, graceful_zero);
    /* Notify recorder hook before flush_recording; unblock Windows CTRL_CLOSE
     * only AFTER flush_recording finishes so OS teardown cannot cut it short. */
    mark_stopped_impl(reason, exit_code, timed_out, completed, cancelled, 0);

    if (hooks && hooks->flush_recording) {
        record_rc = hooks->flush_recording(hooks->ctx);
    }
    signal_win_done();

    if (out_report) {
        slime_lifecycle_snapshot(out_report, graceful_zero);
        out_report->flush_storage_rc = storage_rc;
        out_report->flush_recording_rc = record_rc;
    }
    return (storage_rc != 0 || record_rc != 0) ? -1 : 0;
}
