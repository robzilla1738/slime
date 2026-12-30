/*
 * POSIX integration regressions for D08 Round 2:
 *   - T9: concurrent slime_cap_process_child_* on one scope (ASan + TSan)
 *   - T10: slime_cap_process_child_scope_close while child_wait(UINT64_MAX) blocks
 *   - T18 / T18b: .slimerun.live fd sets FD_CLOEXEC and never leaks into children
 */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include "slime_child_scope.h"

#include <assert.h>
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

extern uint32_t slime_cap_process_child_scope_open(uint64_t *out_h);
extern uint32_t slime_cap_process_child_spawn(
    uint64_t scope_h,
    const uint8_t *cmd,
    uint64_t cmd_len,
    const uint8_t *args_nul,
    uint64_t args_len,
    uint64_t *out_child_h);
extern uint32_t slime_cap_process_child_wait(
    uint64_t scope_h, uint64_t child_h, uint64_t timeout_ms, int32_t *out_code);
extern uint32_t slime_cap_process_child_kill(
    uint64_t scope_h, uint64_t child_h, uint64_t grace_ms);
extern uint32_t slime_cap_process_child_scope_close(uint64_t scope_h, uint64_t grace_ms);

extern void slime_cap_process_init(int argc, char **argv);
extern void slime_runtime_record_init(int argc, char **argv);
extern void slime_runtime_record_finish(int failed);

static void sleep_ms(int ms) {
    struct timespec ts = { ms / 1000, (long)(ms % 1000) * 1000000L };
    while (nanosleep(&ts, &ts) != 0 && errno == EINTR) {}
}

static long mono_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (long)(ts.tv_sec * 1000L + ts.tv_nsec / 1000000L);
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

static uint64_t g_shared_scope = 0u;

static void *t9_worker(void *arg) {
    int tid = *(int *)arg;
    const char cmd[] = "/bin/sh";
    const char args[] = "-c\0exit 3";
    for (int i = 0; i < 16; i++) {
        uint64_t cid = 0u;
        uint32_t rc = slime_cap_process_child_spawn(
            g_shared_scope,
            (const uint8_t *)cmd, sizeof(cmd) - 1u,
            (const uint8_t *)args, sizeof(args) - 1u,
            &cid);
        assert(rc == SLIME_CHILD_OK && cid != 0u);
        if ((i + tid) % 3 == 0) {
            assert(slime_cap_process_child_kill(g_shared_scope, cid, 50u) == SLIME_CHILD_OK);
        } else {
            int32_t ec = -1;
            assert(slime_cap_process_child_wait(g_shared_scope, cid, 5000u, &ec) == SLIME_CHILD_OK);
            assert(ec == 3);
        }
    }
    return NULL;
}

static void test_t9_concurrent_same_scope(void) {
    assert(slime_cap_process_child_scope_open(&g_shared_scope) == SLIME_CHILD_OK);
    pthread_t ts[4];
    int ids[4] = { 0, 1, 2, 3 };
    for (int i = 0; i < 4; i++) assert(pthread_create(&ts[i], NULL, t9_worker, &ids[i]) == 0);
    for (int i = 0; i < 4; i++) assert(pthread_join(ts[i], NULL) == 0);
    assert(slime_cap_process_child_scope_close(g_shared_scope, 50u) == SLIME_CHILD_OK);
    g_shared_scope = 0u;
    puts("PASS T9_concurrent_same_scope_cap_process");
}

typedef struct {
    uint64_t scope_h;
    uint64_t child_h;
    uint32_t rc;
    int32_t code;
} t10_wait_ctx_t;

static void *t10_waiter(void *arg) {
    t10_wait_ctx_t *ctx = (t10_wait_ctx_t *)arg;
    ctx->rc = slime_cap_process_child_wait(ctx->scope_h, ctx->child_h, UINT64_MAX, &ctx->code);
    return NULL;
}

static void test_t10_close_while_waiting(void) {
    char pf[] = "/tmp/d08_t10_XXXXXX";
    int pfd = mkstemp(pf);
    assert(pfd >= 0);
    close(pfd);
    unlink(pf);

    uint64_t sh = 0u, ch = 0u;
    assert(slime_cap_process_child_scope_open(&sh) == SLIME_CHILD_OK);
    char script[256];
    int slen = snprintf(script, sizeof(script), "echo $$ > '%s'; exec sleep 30", pf);
    assert(slen > 0);
    char args[264];
    memcpy(args, "-c", 3u);
    memcpy(args + 3u, script, (size_t)slen);
    uint64_t args_len = 3u + (uint64_t)slen;
    const char cmd[] = "/bin/sh";
    assert(slime_cap_process_child_spawn(
        sh, (const uint8_t *)cmd, sizeof(cmd) - 1u,
        (const uint8_t *)args, args_len, &ch) == SLIME_CHILD_OK);
    pid_t cpid = wait_for_pid_file(pf, 3000);
    assert(cpid > 0 && pid_alive(cpid));

    t10_wait_ctx_t wctx = { sh, ch, 99u, -1 };
    pthread_t wt;
    assert(pthread_create(&wt, NULL, t10_waiter, &wctx) == 0);
    sleep_ms(30);

    long t0 = mono_ms();
    assert(slime_cap_process_child_scope_close(sh, 50u) == SLIME_CHILD_OK);
    long close_dt = mono_ms() - t0;
    assert(close_dt < 1500L);
    /* Child MUST already be dead when close() returns OK. */
    assert(!pid_alive(cpid));
    assert(pthread_join(wt, NULL) == 0);
    assert(wctx.rc == SLIME_CHILD_OK);
    unlink(pf);
    puts("PASS T10_close_while_waiting");
}

static int find_live_recording_fd(const char *live_path) {
#if defined(__linux__)
    DIR *d = opendir("/proc/self/fd");
    if (!d) return -1;
    struct dirent *ent;
    int found = -1;
    while ((ent = readdir(d)) != NULL) {
        if (ent->d_name[0] == '.') continue;
        char link[128], target[512];
        snprintf(link, sizeof(link), "/proc/self/fd/%s", ent->d_name);
        ssize_t n = readlink(link, target, sizeof(target) - 1u);
        if (n > 0) {
            target[n] = '\0';
            if (strcmp(target, live_path) == 0) {
                found = atoi(ent->d_name);
                break;
            }
        }
    }
    closedir(d);
    return found;
#else
    (void)live_path;
    return -1;
#endif
}

static void test_t18_live_recording_cloexec(void) {
    char path[] = "/tmp/d08_t18_XXXXXX.slimerun";
    int fd = mkstemps(path, 9);
    assert(fd >= 0);
    close(fd);
    unlink(path);
    char live_path[sizeof(path) + 8];
    snprintf(live_path, sizeof(live_path), "%s.live", path);

    char *argv[] = { (char *)"probe", (char *)"--record-out", path, NULL };
    slime_cap_process_init(3, argv);
    slime_runtime_record_init(3, argv);

#if defined(__linux__)
    int live_fd = find_live_recording_fd(live_path);
    assert(live_fd >= 0);
    int fdfl = fcntl(live_fd, F_GETFD, 0);
    assert(fdfl >= 0 && (fdfl & FD_CLOEXEC) != 0);
    puts("PASS T18_record_live_fd_cloexec");

    slime_child_scope_t *sc = NULL;
    assert(slime_child_scope_create(&sc) == SLIME_CHILD_OK);
    char script[512];
    snprintf(script, sizeof(script),
        "for f in /proc/self/fd/*; do t=$(readlink \"$f\" 2>/dev/null || true); "
        "case \"$t\" in *\"%s\"*) exit 9;; esac; done; exit 0", live_path);
    char *av[] = { (char *)"/bin/sh", (char *)"-c", script, NULL };
    uint64_t cid = 0u;
    int32_t ec = -1;
    assert(slime_child_scope_spawn(sc, av, NULL, -1, -1, -1, &cid) == SLIME_CHILD_OK);
    assert(slime_child_scope_wait(sc, cid, 3000u, &ec) == SLIME_CHILD_OK && ec == 0);
    slime_child_scope_destroy(sc, 0u);
    puts("PASS T18b_child_does_not_inherit_live_recording_fd");
#else
    (void)find_live_recording_fd;
    puts("SKIP T18_linux_proc_fd_only");
#endif
    slime_runtime_record_finish(0);
    unlink(path);
    unlink(live_path);
}

int main(void) {
    test_t9_concurrent_same_scope();
    test_t10_close_while_waiting();
    test_t18_live_recording_cloexec();
    puts("PASS d08_cap_process_all");
    return 0;
}
