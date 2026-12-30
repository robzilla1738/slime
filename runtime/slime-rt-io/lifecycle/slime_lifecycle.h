/*
 * Cross-platform process lifecycle capability: typed signals (interrupt,
 * terminate, reload, console close), double-signal escalation, self-pipe /
 * event wakeup, bounded clean shutdown coordinator, and exit reason codes.
 *
 * Pure C11 with zero external dependencies and zero link dependency on
 * Fs, Net, Store, TLS, or Recorder.
 */
#pragma once

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef enum {
    SLIME_SIG_NONE = 0,
    SLIME_SIG_INTERRUPT = 1,      /* POSIX SIGINT; Windows CTRL_C / CTRL_BREAK */
    SLIME_SIG_TERMINATE = 2,      /* POSIX SIGTERM; Windows SIGTERM */
    SLIME_SIG_RELOAD = 3,         /* POSIX SIGHUP (default); explicit notify */
    SLIME_SIG_CONSOLE_CLOSE = 4   /* Windows CTRL_CLOSE/LOGOFF/SHUTDOWN; POSIX SIGHUP with opt */
} slime_signal_kind_t;

typedef enum {
    SLIME_PHASE_RUNNING = 0,
    SLIME_PHASE_DRAINING = 1,
    SLIME_PHASE_CANCELLING = 2,
    SLIME_PHASE_FLUSHING = 3,
    SLIME_PHASE_TIMED_OUT = 4,
    SLIME_PHASE_STOPPED = 5
} slime_shutdown_phase_t;

typedef enum {
    SLIME_EXIT_NORMAL = 0,
    SLIME_EXIT_INTERRUPT = 1,
    SLIME_EXIT_TERMINATE = 2,
    SLIME_EXIT_RELOAD = 3,
    SLIME_EXIT_CONSOLE_CLOSE = 4,
    SLIME_EXIT_INTERRUPT_TWICE = 5,
    SLIME_EXIT_TERMINATE_TWICE = 6,
    SLIME_EXIT_CONSOLE_CLOSE_TWICE = 7,
    SLIME_EXIT_SHUTDOWN_TIMEOUT = 8,
    SLIME_EXIT_KILLED = 9
} slime_exit_reason_t;

/* Option bits for slime_lifecycle_install(). */
#define SLIME_LIFECYCLE_OPT_HUP_CLOSES_CONSOLE (1u << 0)

typedef struct {
    uint32_t reason;
    uint32_t signal;
    uint32_t signal_count;
    uint32_t reload_count;
    int32_t exit_code;
    uint8_t timed_out;
    uint8_t escalated;
    uint64_t elapsed_ns;
    uint64_t limit_ns;
    uint64_t completed_tasks;
    uint64_t cancelled_tasks;
    int32_t flush_storage_rc;
    int32_t flush_recording_rc;
} slime_shutdown_report_t;

typedef struct {
    void *ctx;
    void (*stop_accept)(void *ctx);
    /* Returns number of tasks still in flight; updates *out_completed if non-NULL. */
    uint64_t (*poll_tasks)(void *ctx, uint64_t *out_completed);
    /* Cancels remaining tasks; returns number cancelled. */
    uint64_t (*cancel_tasks)(void *ctx);
    /* Flush storage and recordings; return 0 on success. */
    int32_t (*flush_storage)(void *ctx);
    int32_t (*flush_recording)(void *ctx);
} slime_shutdown_hooks_t;

typedef void (*slime_lifecycle_record_fn)(
    const char *reason,
    const char *signal,
    int32_t exit_code,
    uint32_t signal_count,
    uint32_t reload_count,
    uint8_t timed_out,
    uint64_t elapsed_ms,
    uint64_t limit_ms,
    uint64_t completed_tasks,
    uint64_t cancelled_tasks);

/* Install platform signal/console-close handlers and initialize wake pipe/event. */
int slime_lifecycle_install(uint32_t opts);

/* Reset state (for isolated unit tests only; restores handlers). */
void slime_lifecycle_reset(void);

/* Configure how long Windows CTRL_CLOSE_EVENT waits for clean shutdown (default 3500 ms). */
void slime_lifecycle_set_console_close_budget_ms(uint32_t ms);

/* Optional hook notified when shutdown completes / exits (avoids hard recorder link). */
void slime_lifecycle_set_record_hook(slime_lifecycle_record_fn fn);

/* Programmatically deliver a typed signal (used by tests and reload triggers). */
void slime_lifecycle_notify(uint32_t sig);

/* Pop the next unconsumed typed signal (SLIME_SIG_NONE if empty). */
uint32_t slime_lifecycle_poll_signal(void);

/* Block until a signal arrives or timeout_ms expires; returns typed signal or SLIME_SIG_NONE. */
uint32_t slime_lifecycle_wait_signal(uint64_t timeout_ms);

/* Return POSIX non-blocking self-pipe read fd (-1 if unavailable or on Windows). */
int slime_lifecycle_wake_fd(void);

/* Drain pending wake bytes from the self-pipe / reset event. */
void slime_lifecycle_drain_wake(void);

/* Signal counts & state queries (lock-free, safe to call from any thread). */
uint32_t slime_lifecycle_signal_count(uint32_t sig);
uint32_t slime_lifecycle_shutdown_count(void);
uint8_t slime_lifecycle_shutdown_requested(void);
uint8_t slime_lifecycle_shutdown_escalated(void);
uint8_t slime_lifecycle_has_wake_signal(void);
uint32_t slime_lifecycle_first_shutdown_signal(void);
uint32_t slime_lifecycle_phase(void);
void slime_lifecycle_set_phase(uint32_t phase);
uint32_t slime_lifecycle_exit_reason(uint8_t timed_out);

/* Human-readable canonical names matching std/process and .slimerun headers. */
const char *slime_lifecycle_signal_name(uint32_t sig);
const char *slime_lifecycle_reason_name(uint32_t reason);

/* Map exit reason to process exit code (POSIX 128+sig, 124 timeout, 137 killed).
 * When graceful_zero != 0, single non-escalated, non-timed-out shutdowns return 0. */
int32_t slime_lifecycle_exit_code(uint32_t reason, int graceful_zero);

/* Snapshot current lifecycle state into out_report without stopping. */
void slime_lifecycle_snapshot(slime_shutdown_report_t *out_report, int graceful_zero);

/* Record final shutdown report and unblock any Windows CTRL_CLOSE_EVENT waiter. */
void slime_lifecycle_mark_stopped(
    uint32_t reason,
    int32_t exit_code,
    uint8_t timed_out,
    uint64_t completed_tasks,
    uint64_t cancelled_tasks);

/* Execute the full bounded shutdown sequence: stop accepting -> drain ->
 * cancel on escalation/deadline -> flush storage -> flush recording -> mark stopped. */
int slime_lifecycle_run_shutdown(
    uint64_t limit_ns,
    int graceful_zero,
    const slime_shutdown_hooks_t *hooks,
    slime_shutdown_report_t *out_report);

/* Monotonic clock helper (ns). */
uint64_t slime_lifecycle_now_ns(void);

#ifdef __cplusplus
}
#endif
