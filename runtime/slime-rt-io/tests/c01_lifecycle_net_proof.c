/* C01 PR-4 proof test covering previously unwitnessed lifecycle, cap_process,
 * child_scope_cancel_all, and slime_net_v1_set_signal_wake_fd exports. */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include "../lifecycle/slime_child_scope.h"
#include "../lifecycle/slime_lifecycle.h"
#include "../slime_io_v1.h"

#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>

extern void slime_cap_process_install_signals(uint32_t opts);
extern uint32_t slime_cap_process_poll_signal(void);
extern uint32_t slime_cap_process_wait_signal(uint64_t timeout_ms);
extern uint32_t slime_cap_process_signal_count(uint32_t sig);
extern uint32_t slime_cap_process_shutdown_count(void);
extern uint8_t slime_cap_process_shutdown_escalated(void);
extern uint32_t slime_cap_process_shutdown_reason(void);
extern uint32_t slime_cap_process_shutdown_phase(void);
extern void slime_cap_process_set_shutdown_phase(uint32_t phase);
extern void slime_cap_process_mark_stopped(
    uint32_t reason, int32_t exit_code, uint8_t timed_out, uint64_t completed, uint64_t cancelled);
extern int32_t slime_cap_process_signal_wake_fd(void);

int main(void) {
    /* Canonical name lookups + close budget + reset. */
    assert(strcmp(slime_lifecycle_signal_name(SLIME_SIG_INTERRUPT), "interrupt") == 0);
    assert(strcmp(slime_lifecycle_signal_name(SLIME_SIG_TERMINATE), "terminate") == 0);
    assert(strcmp(slime_lifecycle_signal_name(999u), "none") == 0);
    assert(strcmp(slime_lifecycle_reason_name(SLIME_EXIT_SHUTDOWN_TIMEOUT), "shutdown_timeout") == 0);
    assert(strcmp(slime_lifecycle_reason_name(999u), "normal") == 0);
    slime_lifecycle_set_console_close_budget_ms(250u);

    slime_lifecycle_reset();
    slime_cap_process_install_signals(0u);
    int32_t wfd = slime_cap_process_signal_wake_fd();
    assert(wfd >= 0);
    assert(slime_lifecycle_has_wake_signal() == 0u);
    assert(slime_cap_process_wait_signal(1u) == SLIME_SIG_NONE);
    assert(slime_cap_process_poll_signal() == SLIME_SIG_NONE);
    assert(slime_cap_process_shutdown_count() == 0u);
    assert(slime_cap_process_shutdown_escalated() == 0u);
    assert(slime_cap_process_signal_count(SLIME_SIG_TERMINATE) == 0u);

    /* Wire wake fd directly into net_v1 and prove slime_net_v1_wait wakes promptly. */
    slime_net_v1_set_signal_wake_fd((int)wfd);
    slime_net_v1_t *net = NULL;
    assert(slime_net_v1_create_loopback(4u, &net) == SLIME_IO_OK && net != NULL);
    uint64_t lst = 0u;
    slime_sockaddr_t bound;
    memset(&bound, 0, sizeof(bound));
    assert(slime_net_v1_tcp_listen_addr(net, "127.0.0.1:0", 11u, &lst, &bound) == SLIME_IO_OK);
    slime_lifecycle_notify(SLIME_SIG_TERMINATE);
    uint64_t t0 = slime_lifecycle_now_ns();
    uint32_t kind = 99u;
    uint64_t out_s = 0u;
    assert(slime_net_v1_wait(
        net, lst, NULL, 0u, NULL, t0 + 1000000000ULL, &kind, &out_s, NULL, 0u, NULL, NULL) == SLIME_IO_OK);
    uint64_t dt_ms = (slime_lifecycle_now_ns() - t0) / 1000000ULL;
    assert(kind == SLIME_WAIT_TIME_UP && dt_ms < 250u);
    slime_net_v1_set_signal_wake_fd(-1);
    assert(slime_net_v1_listener_close(net, lst) == SLIME_IO_OK);
    slime_net_v1_destroy(net);

    /* Inspect, drain, and verify phase + snapshot + mark_stopped. */
    assert(slime_lifecycle_first_shutdown_signal() == SLIME_SIG_TERMINATE);
    assert(slime_lifecycle_shutdown_count() == 1u);
    assert(slime_cap_process_shutdown_count() == 1u);
    assert(slime_cap_process_signal_count(SLIME_SIG_TERMINATE) == 1u);
    assert(slime_cap_process_shutdown_reason() == SLIME_EXIT_TERMINATE);
    assert(slime_cap_process_wait_signal(50u) == SLIME_SIG_TERMINATE);
    slime_lifecycle_drain_wake();
    assert(slime_lifecycle_has_wake_signal() == 1u);

    slime_lifecycle_set_phase(SLIME_PHASE_DRAINING);
    assert(slime_cap_process_shutdown_phase() == SLIME_PHASE_DRAINING);
    slime_cap_process_set_shutdown_phase(SLIME_PHASE_FLUSHING);
    assert(slime_lifecycle_phase() == SLIME_PHASE_FLUSHING);

    slime_shutdown_report_t rep;
    memset(&rep, 0, sizeof(rep));
    slime_lifecycle_snapshot(NULL, 0);
    slime_lifecycle_snapshot(&rep, 1);
    assert(rep.signal == SLIME_SIG_TERMINATE && rep.signal_count == 1u && rep.exit_code == 0);

    slime_lifecycle_mark_stopped(SLIME_EXIT_TERMINATE, 0, 0u, 3u, 1u);
    assert(slime_lifecycle_phase() == SLIME_PHASE_STOPPED);
    slime_cap_process_mark_stopped(SLIME_EXIT_SHUTDOWN_TIMEOUT, 124, 1u, 4u, 2u);
    assert(slime_lifecycle_phase() == SLIME_PHASE_STOPPED);
    slime_lifecycle_snapshot(&rep, 0);
    assert(rep.completed_tasks == 4u && rep.cancelled_tasks == 2u);
    slime_lifecycle_reset();

    /* Child scope cancel_all (NULL safe + kills active sleeper cleanly). */
    slime_child_scope_cancel_all(NULL, 0u);
    slime_child_scope_t *sc = NULL;
    assert(slime_child_scope_create(&sc) == SLIME_CHILD_OK && sc != NULL);
    char *argv[] = { (char *)"/bin/sleep", (char *)"30", NULL };
    uint64_t cid = 0u;
    assert(slime_child_scope_spawn(sc, argv, NULL, -1, -1, -1, &cid) == SLIME_CHILD_OK && cid > 0u);
    slime_child_scope_cancel_all(sc, 200u);
    int32_t code = 0;
    assert(slime_child_scope_wait(sc, cid, 5000u, &code) == SLIME_CHILD_OK);
    assert(code != 0);
    slime_child_scope_destroy(sc, 200u);
    printf("ALL c01_lifecycle_net_proof checks passed.\n");
    return 0;
}
