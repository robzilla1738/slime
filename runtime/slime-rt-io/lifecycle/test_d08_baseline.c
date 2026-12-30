/*
 * D08 baseline failing-proof test against unmodified f2bd76e6:
 *   - Control: SIGINT and SIGTERM set slime_cap_process_shutdown_requested() == 1.
 *   - Gap 1:   SIGHUP terminates the process instead of delivering a typed notice.
 *   - Gap 2:   slime_net_v1_wait ignores EINTR on SIGTERM and blocks until deadline.
 *   - Gap 3:   slime_runtime_record writes no readable SLMRUN02 file when SIGKILLed.
 *   - Gap 4:   SLMRUN02 header contains no shutdown_reason / shutdown_signal on SIGTERM exit.
 *
 * Exit code is 0 only when the control passes AND all four gaps are reproduced
 * (inverted check for baseline proof? No: fail non-zero when any expected D08
 * property is missing, and print PASS for the control).
 */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include "../slime_io_v1.h"

#include <errno.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

extern void slime_cap_process_init(int argc, char **argv);
extern void slime_cap_process_install_shutdown_signals(void);
extern uint8_t slime_cap_process_shutdown_requested(void);
extern void slime_cap_process_exit(int32_t code);

extern void slime_runtime_record_init(int argc, char **argv);
extern void slime_runtime_record_finish(int failed);

static uint64_t mono_ns(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}

static void sleep_ms(int ms) {
    struct timespec ts = { ms / 1000, (long)(ms % 1000) * 1000000L };
    while (nanosleep(&ts, &ts) != 0 && errno == EINTR) {}
}

static int control_sigterm_sets_flag(void) {
    int pfd[2];
    if (pipe(pfd) != 0) return 0;
    pid_t pid = fork();
    if (pid < 0) return 0;
    if (pid == 0) {
        close(pfd[0]);
        char *argv[] = { (char *)"probe", NULL };
        signal(SIGHUP, SIG_DFL);
        slime_cap_process_init(1, argv);
        slime_cap_process_install_shutdown_signals();
        char ready = 'R';
        if (write(pfd[1], &ready, 1) != 1) _exit(99);
        close(pfd[1]);
        uint64_t dl = mono_ns() + 1000000000ULL;
        while (!slime_cap_process_shutdown_requested() && mono_ns() < dl) {
            sleep_ms(5);
        }
        _exit(slime_cap_process_shutdown_requested() ? 0 : 1);
    }
    close(pfd[1]);
    char ready = 0;
    if (read(pfd[0], &ready, 1) != 1) return 0;
    close(pfd[0]);
    kill(pid, SIGTERM);
    int st = 0;
    waitpid(pid, &st, 0);
    return WIFEXITED(st) && WEXITSTATUS(st) == 0;
}

static int test_sighup_caught(void) {
    int pfd[2];
    if (pipe(pfd) != 0) return 0;
    pid_t pid = fork();
    if (pid < 0) return 0;
    if (pid == 0) {
        close(pfd[0]);
        char *argv[] = { (char *)"probe", NULL };
        signal(SIGHUP, SIG_DFL);
        slime_cap_process_init(1, argv);
        slime_cap_process_install_shutdown_signals();
        char ready = 'R';
        if (write(pfd[1], &ready, 1) != 1) _exit(99);
        close(pfd[1]);
        sleep_ms(150);
        _exit(0);
    }
    close(pfd[1]);
    char ready = 0;
    if (read(pfd[0], &ready, 1) != 1) return 0;
    close(pfd[0]);
    kill(pid, SIGHUP);
    int st = 0;
    waitpid(pid, &st, 0);
    if (WIFSIGNALED(st)) {
        printf("FAIL sighup_caught: killed by signal %d\n", WTERMSIG(st));
        return 0;
    }
    return WIFEXITED(st) && WEXITSTATUS(st) == 0;
}

static int test_net_wait_wakes_on_sigterm(void) {
    int pfd[2];
    if (pipe(pfd) != 0) return 0;
    pid_t pid = fork();
    if (pid < 0) return 0;
    if (pid == 0) {
        close(pfd[0]);
        char *argv[] = { (char *)"probe", NULL };
        signal(SIGHUP, SIG_DFL);
        slime_cap_process_init(1, argv);
        slime_cap_process_install_shutdown_signals();
        slime_net_v1_t *net = NULL;
        if (slime_net_v1_create_with_grant("loopback", 16u, &net) != SLIME_IO_OK) _exit(91);
        slime_sockaddr_t bind_addr = { { 127, 0, 0, 1 }, 0 };
        slime_sockaddr_t bound = { { 0, 0, 0, 0 }, 0 };
        uint64_t listener = 0;
        if (slime_net_v1_tcp_listen(net, bind_addr, &listener, &bound) != SLIME_IO_OK) _exit(92);
        char ready = 'R';
        if (write(pfd[1], &ready, 1) != 1) _exit(93);
        close(pfd[1]);
        uint64_t t0 = mono_ns();
        uint32_t kind = 0;
        uint64_t out_stream = 0;
        uint64_t ready_idx[4];
        size_t ready_n = 0;
        (void)slime_net_v1_wait(
            net, listener, NULL, 0, NULL, t0 + 1000000000ULL,
            &kind, &out_stream, ready_idx, 4, &ready_n, NULL);
        uint64_t elapsed_ms = (mono_ns() - t0) / 1000000ULL;
        (void)slime_net_v1_listener_close(net, listener);
        slime_net_v1_destroy(net);
        fprintf(stdout, "net_wait_elapsed_ms=%llu\n", (unsigned long long)elapsed_ms);
        fflush(stdout);
        _exit(elapsed_ms < 250ULL ? 0 : 1);
    }
    close(pfd[1]);
    char ready = 0;
    if (read(pfd[0], &ready, 1) != 1) return 0;
    close(pfd[0]);
    sleep_ms(40);
    kill(pid, SIGTERM);
    int st = 0;
    waitpid(pid, &st, 0);
    if (!(WIFEXITED(st) && WEXITSTATUS(st) == 0)) {
        printf("FAIL net_wait_wakes_on_sigterm: wait blocked past 250ms\n");
        return 0;
    }
    return 1;
}

static int file_contains(const char *path, const char *needle) {
    FILE *fp = fopen(path, "rb");
    if (!fp) return 0;
    char buf[8192];
    size_t n = fread(buf, 1, sizeof(buf) - 1, fp);
    fclose(fp);
    if (n <= 20u) return 0;
    buf[n] = '\0';
    size_t nlen = strlen(needle);
    for (size_t i = 20u; i + nlen <= n; i++) {
        if (memcmp(buf + i, needle, nlen) == 0) return 1;
    }
    return 0;
}

static int test_recording_survives_sigkill_and_names_reason(void) {
    int ok = 1;
    char path_kill[] = "/tmp/d08_kill_XXXXXX.slimerun";
    int fd = mkstemps(path_kill, 9);
    if (fd < 0) return 0;
    close(fd);
    unlink(path_kill);

    int pfd[2];
    if (pipe(pfd) != 0) return 0;
    pid_t pid = fork();
    if (pid < 0) return 0;
    if (pid == 0) {
        close(pfd[0]);
        char *argv[] = { (char *)"probe", (char *)"--record-out", path_kill, NULL };
        slime_cap_process_init(3, argv);
        slime_runtime_record_init(3, argv);
        char ready = 'R';
        if (write(pfd[1], &ready, 1) != 1) _exit(99);
        close(pfd[1]);
        sleep_ms(2000);
        _exit(0);
    }
    close(pfd[1]);
    char ready = 0;
    if (read(pfd[0], &ready, 1) != 1) return 0;
    close(pfd[0]);
    sleep_ms(40);
    kill(pid, SIGKILL);
    int st = 0;
    waitpid(pid, &st, 0);
    struct stat sb;
    char live_kill[sizeof(path_kill) + 8];
    snprintf(live_kill, sizeof(live_kill), "%s.live", path_kill);
    if ((stat(path_kill, &sb) != 0 || sb.st_size < 20) &&
        (stat(live_kill, &sb) != 0 || sb.st_size < 20)) {
        printf("FAIL recording_survives_sigkill: missing or empty file\n");
        ok = 0;
    }
    unlink(path_kill);
    unlink(live_kill);

    char path_term[] = "/tmp/d08_term_XXXXXX.slimerun";
    fd = mkstemps(path_term, 9);
    if (fd < 0) return 0;
    close(fd);
    unlink(path_term);

    if (pipe(pfd) != 0) return 0;
    pid = fork();
    if (pid < 0) return 0;
    if (pid == 0) {
        close(pfd[0]);
        char *argv[] = { (char *)"probe", (char *)"--record-out", path_term, NULL };
        slime_cap_process_init(3, argv);
        slime_runtime_record_init(3, argv);
        slime_cap_process_install_shutdown_signals();
        char ready = 'R';
        if (write(pfd[1], &ready, 1) != 1) _exit(99);
        close(pfd[1]);
        uint64_t dl = mono_ns() + 1000000000ULL;
        while (!slime_cap_process_shutdown_requested() && mono_ns() < dl) {
            sleep_ms(5);
        }
        slime_runtime_record_finish(0);
        slime_cap_process_exit(143);
    }
    close(pfd[1]);
    if (read(pfd[0], &ready, 1) != 1) return 0;
    close(pfd[0]);
    sleep_ms(40);
    kill(pid, SIGTERM);
    waitpid(pid, &st, 0);
    if (!file_contains(path_term, "shutdown_reason")) {
        printf("FAIL recording_names_reason: missing shutdown_reason field\n");
        ok = 0;
    }
    unlink(path_term);
    return ok;
}

int main(void) {
    int passed = 1;
    if (control_sigterm_sets_flag()) {
        puts("PASS control_sigterm_sets_flag");
    } else {
        puts("FAIL control_sigterm_sets_flag");
        return 2;
    }
    if (!test_sighup_caught()) passed = 0;
    else puts("PASS sighup_caught");
    if (!test_net_wait_wakes_on_sigterm()) passed = 0;
    else puts("PASS net_wait_wakes_on_sigterm");
    if (!test_recording_survives_sigkill_and_names_reason()) passed = 0;
    else puts("PASS recording_survives_sigkill_and_names_reason");
    return passed ? 0 : 1;
}
