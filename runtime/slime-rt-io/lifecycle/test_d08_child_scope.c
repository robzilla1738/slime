/*
 * Cross-platform tests for slime_child_scope.c:
 *   1. Normal child completes and reports exact exit code.
 *   2. Wait timeout returns SLIME_CHILD_ERR_TIMED_OUT without killing child.
 *   3. Scope destroy terminates a child AND its grandchild (process tree).
 *   4. Abrupt parent SIGKILL / TerminateProcess kills child AND grandchild!
 *      (Zero orphaned descendants after parent death.)
 */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#elif !defined(_WIN32)
#define _POSIX_C_SOURCE 200809L
#endif

#include "slime_child_scope.h"

#include <assert.h>
#include <errno.h>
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
#include <signal.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>
static void sleep_ms(int ms) {
    struct timespec ts = { ms / 1000, (long)(ms % 1000) * 1000000L };
    while (nanosleep(&ts, &ts) != 0 && errno == EINTR) {}
}

static int pid_alive(pid_t pid) {
    if (pid <= 0) return 0;
    return (kill(pid, 0) == 0 || errno == EPERM) ? 1 : 0;
}

static pid_t wait_for_pid_file(const char *path, int timeout_ms) {
    int waited = 0;
    while (waited < timeout_ms) {
        FILE *fp = fopen(path, "r");
        if (fp) {
            long p = 0;
            if (fscanf(fp, "%ld", &p) == 1 && p > 0) {
                fclose(fp);
                return (pid_t)p;
            }
            fclose(fp);
        }
        sleep_ms(10);
        waited += 10;
    }
    return -1;
}

static int wait_pid_dead(pid_t pid, int timeout_ms) {
    int waited = 0;
    while (waited < timeout_ms) {
        if (!pid_alive(pid)) return 1;
        sleep_ms(10);
        waited += 10;
    }
    return 0;
}
#endif

int main(int argc, char **argv) {
#if defined(_WIN32)
    if (argc >= 2 && strcmp(argv[1], "--parent-helper") == 0) {
        slime_child_scope_t *sc = NULL;
        assert(slime_child_scope_create(&sc) == SLIME_CHILD_OK);
        char *cmd[] = { (char *)"cmd.exe", (char *)"/c", (char *)"ping -n 30 127.0.0.1 >nul", NULL };
        uint64_t cid = 0u;
        assert(slime_child_scope_spawn(sc, cmd, NULL, -1, -1, -1, &cid) == SLIME_CHILD_OK);
        uint64_t pid = slime_child_scope_pid(sc, cid);
        printf("%llu\n", (unsigned long long)pid);
        fflush(stdout);
        Sleep(30000u);
        slime_child_scope_destroy(sc, 0u);
        return 0;
    }

    slime_child_scope_t *sc = NULL;
    assert(slime_child_scope_create(&sc) == SLIME_CHILD_OK);
    char *ok_cmd[] = { (char *)"cmd.exe", (char *)"/c", (char *)"exit 7", NULL };
    uint64_t cid = 0u;
    int32_t code = -1;
    assert(slime_child_scope_spawn(sc, ok_cmd, NULL, -1, -1, -1, &cid) == SLIME_CHILD_OK);
    assert(slime_child_scope_wait(sc, cid, 5000u, &code) == SLIME_CHILD_OK && code == 7);

    char *slp_cmd[] = { (char *)"cmd.exe", (char *)"/c", (char *)"ping -n 30 127.0.0.1 >nul", NULL };
    uint64_t sid = 0u;
    assert(slime_child_scope_spawn(sc, slp_cmd, NULL, -1, -1, -1, &sid) == SLIME_CHILD_OK);
    assert(slime_child_scope_wait(sc, sid, 40u, &code) == SLIME_CHILD_ERR_TIMED_OUT);
    DWORD child_pid = (DWORD)slime_child_scope_pid(sc, sid);
    assert(child_pid != 0u);
    slime_child_scope_destroy(sc, 50u);
    HANDLE hp = OpenProcess(SYNCHRONIZE, FALSE, child_pid);
    if (hp) {
        assert(WaitForSingleObject(hp, 2000u) == WAIT_OBJECT_0);
        CloseHandle(hp);
    }

    /* Abrupt parent TerminateProcess must kill child via Job Object KILL_ON_JOB_CLOSE. */
    SECURITY_ATTRIBUTES sa = { sizeof(sa), NULL, TRUE };
    HANDLE rd = NULL, wr = NULL;
    assert(CreatePipe(&rd, &wr, &sa, 0));
    SetHandleInformation(rd, HANDLE_FLAG_INHERIT, 0);
    STARTUPINFOA si;
    PROCESS_INFORMATION pi;
    memset(&si, 0, sizeof(si));
    memset(&pi, 0, sizeof(pi));
    si.cb = sizeof(si);
    si.dwFlags = STARTF_USESTDHANDLES;
    si.hStdOutput = wr;
    si.hStdError = GetStdHandle(STD_ERROR_HANDLE);
    si.hStdInput = GetStdHandle(STD_INPUT_HANDLE);
    char cmdline[1024];
    snprintf(cmdline, sizeof(cmdline), "\"%s\" --parent-helper", argv[0]);
    assert(CreateProcessA(NULL, cmdline, NULL, NULL, TRUE, 0, NULL, NULL, &si, &pi));
    CloseHandle(wr);
    char pbuf[64] = { 0 };
    DWORD got = 0u;
    assert(ReadFile(rd, pbuf, sizeof(pbuf) - 1u, &got, NULL) && got > 0u);
    CloseHandle(rd);
    DWORD orphan_pid = (DWORD)strtoul(pbuf, NULL, 10);
    assert(orphan_pid != 0u);
    HANDLE ho = OpenProcess(SYNCHRONIZE, FALSE, orphan_pid);
    assert(TerminateProcess(pi.hProcess, 137u));
    assert(WaitForSingleObject(pi.hProcess, 5000u) == WAIT_OBJECT_0);
    CloseHandle(pi.hThread);
    CloseHandle(pi.hProcess);
    if (ho) {
        assert(WaitForSingleObject(ho, 3000u) == WAIT_OBJECT_0);
        CloseHandle(ho);
    }
    puts("PASS d08_child_scope_windows");
    return 0;
#else
    (void)argc; (void)argv;
    /* 1. Normal exit code. */
    slime_child_scope_t *sc = NULL;
    assert(slime_child_scope_create(&sc) == SLIME_CHILD_OK);
    char *ok_argv[] = { (char *)"/bin/sh", (char *)"-c", (char *)"exit 7", NULL };
    uint64_t cid = 0u;
    int32_t code = -1;
    assert(slime_child_scope_spawn(sc, ok_argv, NULL, -1, -1, -1, &cid) == SLIME_CHILD_OK);
    assert(slime_child_scope_wait(sc, cid, 5000u, &code) == SLIME_CHILD_OK);
    assert(code == 7);

    /* 2. Missing program fails cleanly. */
    char *bad_argv[] = { (char *)"/nonexistent/slime_d08_no_such_bin", NULL };
    uint64_t bad_id = 0u;
    assert(slime_child_scope_spawn(sc, bad_argv, NULL, -1, -1, -1, &bad_id) != SLIME_CHILD_OK);

    /* 3. Wait timeout + scope destroy kills child AND grandchild. */
    char pidfile[] = "/tmp/d08_gc_scope_XXXXXX";
    int pfd = mkstemp(pidfile);
    assert(pfd >= 0);
    close(pfd);
    unlink(pidfile);
    char script[512];
    snprintf(script, sizeof(script), "sleep 30 & echo $! > '%s'; wait", pidfile);
    char *tree_argv[] = { (char *)"/bin/sh", (char *)"-c", script, NULL };
    uint64_t tid = 0u;
    assert(slime_child_scope_spawn(sc, tree_argv, NULL, -1, -1, -1, &tid) == SLIME_CHILD_OK);
    pid_t sh_pid = (pid_t)slime_child_scope_pid(sc, tid);
    pid_t gc_pid = wait_for_pid_file(pidfile, 3000);
    assert(sh_pid > 0 && gc_pid > 0);
    assert(slime_child_scope_wait(sc, tid, 40u, &code) == SLIME_CHILD_ERR_TIMED_OUT);
    slime_child_scope_destroy(sc, 100u);
    assert(wait_pid_dead(sh_pid, 2000));
    assert(wait_pid_dead(gc_pid, 2000));
    unlink(pidfile);
    puts("PASS test_scope_destroy_kills_tree");

    /* 4. Abrupt parent SIGKILL must kill child AND grandchild via guardian death pipe. */
    char pidfile2[] = "/tmp/d08_gc_kill_XXXXXX";
    pfd = mkstemp(pidfile2);
    assert(pfd >= 0);
    close(pfd);
    unlink(pidfile2);
    int rpipe[2];
    assert(pipe(rpipe) == 0);
    pid_t parent = fork();
    assert(parent >= 0);
    if (parent == 0) {
        close(rpipe[0]);
        slime_child_scope_t *psc = NULL;
        assert(slime_child_scope_create(&psc) == SLIME_CHILD_OK);
        char s2[512];
        snprintf(s2, sizeof(s2), "sleep 30 & echo $! > '%s'; wait", pidfile2);
        char *t2[] = { (char *)"/bin/sh", (char *)"-c", s2, NULL };
        uint64_t cid2 = 0u;
        assert(slime_child_scope_spawn(psc, t2, NULL, -1, -1, -1, &cid2) == SLIME_CHILD_OK);
        uint64_t cpid = slime_child_scope_pid(psc, cid2);
        assert(write(rpipe[1], &cpid, sizeof(cpid)) == (ssize_t)sizeof(cpid));
        close(rpipe[1]);
        sleep_ms(30000);
        _exit(0);
    }
    close(rpipe[1]);
    uint64_t child_pid_u64 = 0u;
    assert(read(rpipe[0], &child_pid_u64, sizeof(child_pid_u64)) == (ssize_t)sizeof(child_pid_u64));
    close(rpipe[0]);
    pid_t gc2_pid = wait_for_pid_file(pidfile2, 3000);
    assert(child_pid_u64 > 0u && gc2_pid > 0);
    assert(pid_alive((pid_t)child_pid_u64));
    assert(pid_alive(gc2_pid));
    kill(parent, SIGKILL);
    int st = 0;
    assert(waitpid(parent, &st, 0) == parent);
    assert(wait_pid_dead((pid_t)child_pid_u64, 3000));
    assert(wait_pid_dead(gc2_pid, 3000));
    unlink(pidfile2);
    puts("PASS test_parent_sigkill_kills_tree");

    /* 5. Child ignoring SIGTERM plus grandchild must still be killed after grace_ms. */
    char pidfile3[] = "/tmp/d08_gc_ign_XXXXXX";
    pfd = mkstemp(pidfile3);
    assert(pfd >= 0);
    close(pfd);
    unlink(pidfile3);
    slime_child_scope_t *sc3 = NULL;
    assert(slime_child_scope_create(&sc3) == SLIME_CHILD_OK);
    char s3[512];
    snprintf(s3, sizeof(s3), "trap '' TERM; (trap '' TERM; sleep 30) & echo $! > '%s'; wait", pidfile3);
    char *t3[] = { (char *)"/bin/sh", (char *)"-c", s3, NULL };
    uint64_t cid3 = 0u;
    assert(slime_child_scope_spawn(sc3, t3, NULL, -1, -1, -1, &cid3) == SLIME_CHILD_OK);
    pid_t sh3_pid = (pid_t)slime_child_scope_pid(sc3, cid3);
    pid_t gc3_pid = wait_for_pid_file(pidfile3, 3000);
    assert(sh3_pid > 0 && gc3_pid > 0);
    slime_child_scope_destroy(sc3, 80u);
    assert(wait_pid_dead(sh3_pid, 2000));
    assert(wait_pid_dead(gc3_pid, 2000));
    unlink(pidfile3);
    puts("PASS test_sigterm_ignoring_tree_killed_after_grace");
    puts("PASS d08_child_scope_all");
    return 0;
#endif
}
