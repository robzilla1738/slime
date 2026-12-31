#ifndef _WIN32
#define _POSIX_C_SOURCE 200809L
#endif

#include "../slime_abi_v1.h"
#include "../slime_ownership_debug.h"
#include "../slime_sandbox.h"

#include <assert.h>
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <netinet/in.h>
#include <time.h>
#include <unistd.h>

static void *libc_alloc(void *ctx, size_t size, size_t align) {
    (void)ctx;
    void *p = NULL;
    size_t a = align < sizeof(void *) ? sizeof(void *) : align;
    if (posix_memalign(&p, a, size == 0 ? 1 : size) != 0) {
        return NULL;
    }
    return p;
}

static void *libc_realloc(void *ctx, void *ptr, size_t old_size, size_t new_size, size_t align) {
    (void)ctx; (void)old_size; (void)align;
    return realloc(ptr, new_size);
}

static void libc_dealloc(void *ctx, void *ptr, size_t size, size_t align) {
    (void)ctx; (void)size; (void)align;
    free(ptr);
}

static const SlimeMemResourceVtable LIBC_VT = {
    libc_alloc,
    libc_realloc,
    libc_dealloc,
};

typedef struct ThreadCheckArg {
    SlimeOwnerTracker *tracker;
    int32_t rc;
} ThreadCheckArg;

static void *wrong_thread_fn(void *arg) {
    ThreadCheckArg *ta = (ThreadCheckArg *)arg;
    uint64_t tid = slime_owner_current_thread_id();
    ta->rc = slime_owner_tracker_check_thread(ta->tracker, tid, NULL);
    return NULL;
}

static void test_ownership_debug_tracker(void) {
    SlimeMemResource res = { NULL, &LIBC_VT };
    SlimeOwnerTracker tr;
    SlimeAbiError err;
    assert(slime_owner_tracker_init(&tr, res, 4, &err) == SLIME_ABI_OK);

    uint64_t tid = slime_owner_current_thread_id();
    assert(slime_owner_tracker_set_thread_affinity(&tr, tid, &err) == SLIME_ABI_OK);
    assert(slime_owner_tracker_check_thread(&tr, tid, &err) == SLIME_ABI_OK);

    /* Wrong-thread affinity rejection. */
    ThreadCheckArg ta = { &tr, 0 };
    pthread_t th;
    assert(pthread_create(&th, NULL, wrong_thread_fn, &ta) == 0);
    assert(pthread_join(th, NULL) == 0);
    assert(ta.rc == SLIME_ABI_ERR_INVALID_ARG);

    /* NULL transfer rejected. */
    assert(slime_owner_acquire(&tr, NULL, 1u, tid, &err) == SLIME_ABI_ERR_NULL_PTR);

    /* Acquire, borrow conflict, consume-while-borrowed, double-consume, use-after-consume. */
    int a = 1, b = 2, foreign = 3;
    assert(slime_owner_acquire(&tr, &a, 10u, tid, &err) == SLIME_ABI_OK);
    assert(slime_owner_acquire(&tr, &a, 10u, tid, &err) == SLIME_ABI_ERR_INVALID_ARG);
    assert(slime_owner_borrow_begin(&tr, &a, 99u, 0, 0, tid, &err) == SLIME_ABI_ERR_WRONG_HANDLE_TYPE);
    assert(slime_owner_borrow_begin(&tr, &a, 10u, 0, 0, tid, &err) == SLIME_ABI_OK);
    assert(slime_owner_borrow_begin(&tr, &a, 10u, 1, 0, tid, &err) == SLIME_ABI_ERR_INVALID_ARG);
    assert(slime_owner_consume(&tr, &a, 10u, tid, &err) == SLIME_ABI_ERR_INVALID_ARG);
    assert(slime_owner_borrow_end(&tr, &a, 0, tid, &err) == SLIME_ABI_OK);
    assert(slime_owner_borrow_begin(&tr, &a, 10u, 1, 0, tid, &err) == SLIME_ABI_OK);
    assert(slime_owner_borrow_begin(&tr, &a, 10u, 0, 0, tid, &err) == SLIME_ABI_ERR_INVALID_ARG);
    assert(slime_owner_borrow_end(&tr, &a, 1, tid, &err) == SLIME_ABI_OK);

    assert(slime_owner_consume(&tr, &foreign, 10u, tid, &err) == SLIME_ABI_ERR_ALLOC_MISMATCH);
    assert(slime_owner_consume(&tr, &a, 20u, tid, &err) == SLIME_ABI_ERR_WRONG_HANDLE_TYPE);
    assert(slime_owner_consume(&tr, &a, 10u, tid, &err) == SLIME_ABI_OK);
    assert(slime_owner_consume(&tr, &a, 10u, tid, &err) == SLIME_ABI_ERR_DOUBLE_FREE);
    assert(slime_owner_borrow_begin(&tr, &a, 10u, 0, 0, tid, &err) == SLIME_ABI_ERR_STALE_HANDLE);

    /* Growth beyond initial_cap (4 -> 8 -> 16 -> 32). */
    int items[20];
    for (int i = 0; i < 20; i++) {
        assert(slime_owner_acquire(&tr, &items[i], 5u, tid, &err) == SLIME_ABI_OK);
    }
    for (int i = 0; i < 20; i++) {
        assert(slime_owner_consume(&tr, &items[i], 5u, tid, &err) == SLIME_ABI_OK);
    }

    /* Leak detection on destroy. */
    assert(slime_owner_acquire(&tr, &b, 7u, tid, &err) == SLIME_ABI_OK);
    size_t leaks = 0;
    assert(slime_owner_tracker_destroy(&tr, &leaks, &err) == SLIME_ABI_ERR_INVALID_ARG);
    assert(leaks == 1u);
    assert(slime_owner_tracker_destroy(&tr, &leaks, &err) == SLIME_ABI_ERR_DOUBLE_FREE);
}

static int32_t sandbox_handler(
    void *ctx,
    uint32_t op,
    const uint8_t *req_ptr,
    size_t req_len,
    uint8_t *resp_buf,
    size_t resp_cap,
    size_t *out_resp_len) {
    (void)ctx;
    if (op == 1u) {
        /* Echo reversed bytes. */
        if (req_len > resp_cap) {
            return SLIME_ABI_ERR_BUFFER_TOO_SMALL;
        }
        for (size_t i = 0; i < req_len; i++) {
            resp_buf[i] = req_ptr[req_len - 1 - i];
        }
        *out_resp_len = req_len;
        return SLIME_ABI_OK;
    }
    if (op == 2u) {
        /* Deliberate crash (SIGABRT) inside isolated worker. */
        _exit(139);
    }
    if (op == 3u) {
        /* Deliberate hang exceeding timeout. */
        for (;;) {
            struct timespec ts = { 0, 50000000L };
            nanosleep(&ts, NULL);
        }
    }
    if (op == 4u) {
        /* Return oversized payload to test buffer-too-small drain. */
        memset(resp_buf, 0x5a, 64);
        *out_resp_len = 64;
        return SLIME_ABI_OK;
    }
    if (op == 5u) {
        /* Attempt to read an inherited FD number passed in req_ptr. */
        int leaked_fd = -1;
        assert(req_len == sizeof(leaked_fd));
        memcpy(&leaked_fd, req_ptr, sizeof(leaked_fd));
        uint8_t byte = 0;
        ssize_t n = read(leaked_fd, &byte, 1);
        resp_buf[0] = (n < 0 && errno == EBADF) ? 1u : 0u;
        *out_resp_len = 1u;
        return SLIME_ABI_OK;
    }
    if (op == 6u) {
        /* Spawn a grandchild that hangs, write its PID back, then hang. */
        pid_t gc = fork();
        if (gc == 0) {
            for (;;) {
                struct timespec ts = { 0, 50000000L };
                nanosleep(&ts, NULL);
            }
        }
        int32_t gcpid = (int32_t)gc;
        memcpy(resp_buf, &gcpid, sizeof(gcpid));
        *out_resp_len = sizeof(gcpid);
        return SLIME_ABI_OK;
    }
    if (op == 7u) {
        /* Adversarial escape probe: try openat, socket, connect, execve, chmod, bind, stat, lstat, access, faccessat. */
        int res[10];
        errno = 0;
        int f = openat(AT_FDCWD, (const char *)req_ptr, O_RDONLY);
        res[0] = (f >= 0) ? 0 : errno;
        if (f >= 0) close(f);

        errno = 0;
        int s = socket(AF_INET, SOCK_STREAM, 0);
        res[1] = (s >= 0) ? 0 : errno;

        int target_fd = (s >= 0) ? s : 0;
        errno = 0;
        struct sockaddr_in addr;
        memset(&addr, 0, sizeof(addr));
        addr.sin_family = AF_INET;
        addr.sin_port = htons(9u);
        addr.sin_addr.s_addr = htonl(0x7f000001u); /* INADDR_LOOPBACK (127.0.0.1) */
        int c = connect(target_fd, (struct sockaddr *)&addr, sizeof(addr));
        res[2] = (c == 0) ? 0 : errno;

#ifdef __APPLE__
        char true_bin[] = "/usr/bin/true";
#else
        char true_bin[] = "/bin/true";
#endif
        errno = 0;
        char *const argv[] = { true_bin, NULL };
        char *const envp[] = { NULL };
        int e = execve(true_bin, argv, envp);
        res[3] = (e == 0) ? 0 : errno;

        errno = 0;
        int m = chmod((const char *)req_ptr, 0777);
        res[4] = (m == 0) ? 0 : errno;

        errno = 0;
        addr.sin_port = 0u;
        int b = bind(target_fd, (struct sockaddr *)&addr, sizeof(addr));
        res[5] = (b == 0) ? 0 : errno;
        if (s >= 0) close(s);

        struct stat st;
        errno = 0;
        res[6] = (stat((const char *)req_ptr, &st) == 0) ? 0 : errno;
        errno = 0;
        res[7] = (lstat((const char *)req_ptr, &st) == 0) ? 0 : errno;
        errno = 0;
        res[8] = (access((const char *)req_ptr, F_OK) == 0) ? 0 : errno;
        errno = 0;
        res[9] = (faccessat(AT_FDCWD, (const char *)req_ptr, F_OK, 0) == 0) ? 0 : errno;

        if (sizeof(res) > resp_cap) return SLIME_ABI_ERR_BUFFER_TOO_SMALL;
        memcpy(resp_buf, res, sizeof(res));
        *out_resp_len = sizeof(res);
        return SLIME_ABI_OK;
    }
    return SLIME_ABI_ERR_USER;
}

static void test_sandbox_isolation(void) {
    SlimeSandboxLimits lim = { 0, 5u, 0, 300u, 4096u, 0u };
    SlimeSandbox sb;
    SlimeAbiError err;
    SlimeCancelToken tok;
    slime_cancel_token_init(&tok);

    /* Normal RPC round-trip + oversized response + user error + pre-cancel. */
    assert(slime_sandbox_spawn(&sb, &lim, sandbox_handler, NULL, &err) == SLIME_ABI_OK);
    const uint8_t msg[] = "slime";
    uint8_t out[16];
    size_t out_len = 0;
    assert(slime_sandbox_call(&sb, 1u, msg, 5u, out, sizeof(out), &out_len, &tok, &err) == SLIME_ABI_OK);
    assert(out_len == 5u && memcmp(out, "emils", 5u) == 0);

    assert(slime_sandbox_call(&sb, 4u, NULL, 0u, out, 8u, &out_len, NULL, &err) == SLIME_ABI_ERR_BUFFER_TOO_SMALL);
    assert(err.required_len == 64u);
    assert(slime_sandbox_call(&sb, 99u, NULL, 0u, out, sizeof(out), &out_len, NULL, &err) == SLIME_ABI_ERR_USER);

    slime_cancel_token_cancel(&tok);
    assert(slime_sandbox_call(&sb, 1u, msg, 5u, out, sizeof(out), &out_len, &tok, &err) == SLIME_ABI_ERR_CANCELLED);
    assert(slime_sandbox_destroy(&sb, &err) == SLIME_ABI_OK);
    assert(slime_sandbox_destroy(&sb, &err) == SLIME_ABI_OK);

    /* Crash containment. */
    assert(slime_sandbox_spawn(&sb, &lim, sandbox_handler, NULL, &err) == SLIME_ABI_OK);
    assert(slime_sandbox_call(&sb, 2u, NULL, 0u, out, sizeof(out), &out_len, NULL, &err) == SLIME_ABI_ERR_PANIC);
    assert(slime_sandbox_call(&sb, 1u, msg, 5u, out, sizeof(out), &out_len, NULL, &err) == SLIME_ABI_ERR_STALE_HANDLE);
    assert(slime_sandbox_destroy(&sb, &err) == SLIME_ABI_OK);

    /* Timeout containment. */
    SlimeSandboxLimits short_lim = { 0, 5u, 0, 120u, 4096u, 0u };
    assert(slime_sandbox_spawn(&sb, &short_lim, sandbox_handler, NULL, &err) == SLIME_ABI_OK);
    assert(slime_sandbox_call(&sb, 3u, NULL, 0u, out, sizeof(out), &out_len, NULL, &err) == SLIME_ABI_ERR_CANCELLED);
    assert(slime_sandbox_destroy(&sb, &err) == SLIME_ABI_OK);

    /* Reserved shutdown opcode rejected without killing worker. */
    assert(slime_sandbox_spawn(&sb, &lim, sandbox_handler, NULL, &err) == SLIME_ABI_OK);
    assert(slime_sandbox_call(&sb, SLIME_SANDBOX_OP_SHUTDOWN, NULL, 0u, out, sizeof(out), &out_len, NULL, &err) == SLIME_ABI_ERR_INVALID_ARG);
    assert(slime_sandbox_call(&sb, 1u, msg, 5u, out, sizeof(out), &out_len, NULL, &err) == SLIME_ABI_OK);
    assert(out_len == 5u && memcmp(out, "emils", 5u) == 0);
    assert(slime_sandbox_destroy(&sb, &err) == SLIME_ABI_OK);

    /* Inherited parent pipe FD must be closed in sandbox child. */
    int secret_pipe[2] = { -1, -1 };
    assert(pipe(secret_pipe) == 0);
    const char secret[] = "TOP_SECRET_123";
    assert(write(secret_pipe[1], secret, sizeof(secret) - 1) == (ssize_t)(sizeof(secret) - 1));
    assert(slime_sandbox_spawn(&sb, &lim, sandbox_handler, NULL, &err) == SLIME_ABI_OK);
    int leaked_fd = secret_pipe[0];
    assert(slime_sandbox_call(&sb, 5u, (const uint8_t *)&leaked_fd, sizeof(leaked_fd), out, sizeof(out), &out_len, NULL, &err) == SLIME_ABI_OK);
    assert(out_len == 1u && out[0] == 1u);
    assert(slime_sandbox_destroy(&sb, &err) == SLIME_ABI_OK);
    close(secret_pipe[0]);
    close(secret_pipe[1]);

    /* Grandchild spawned in sandbox process group is killed on timeout kill_and_reap. */
    SlimeSandboxLimits gc_lim = { 0, 5u, 0, 500u, 4096u, 0u };
    assert(slime_sandbox_spawn(&sb, &gc_lim, sandbox_handler, NULL, &err) == SLIME_ABI_OK);
    int32_t gcpid = -1;
    int32_t gc_rc = slime_sandbox_call(&sb, 6u, NULL, 0u, (uint8_t *)&gcpid, sizeof(gcpid), &out_len, NULL, &err);
    assert(gc_rc == SLIME_ABI_OK);
    assert(out_len == sizeof(gcpid) && gcpid > 0);
    assert(kill((pid_t)gcpid, 0) == 0);
    assert(slime_sandbox_call(&sb, 3u, NULL, 0u, out, sizeof(out), &out_len, NULL, &err) == SLIME_ABI_ERR_CANCELLED);
    int dead = 0;
    for (int i = 0; i < 40; i++) {
        if (kill((pid_t)gcpid, 0) != 0 && errno == ESRCH) {
            dead = 1;
            break;
        }
        struct timespec ts = { 0, 10000000L };
        nanosleep(&ts, NULL);
    }
    assert(dead == 1);
    assert(slime_sandbox_destroy(&sb, &err) == SLIME_ABI_OK);

    /* OS filesystem/network/exec confinement (strict), incl. tight max_open_files=3. */
    char probe_path[] = "/tmp/slime_sb_probe_XXXXXX";
    int pfd = mkstemp(probe_path);
    assert(pfd >= 0);
    assert(fchmod(pfd, 0600) == 0);
    assert(write(pfd, "secret", 6) == 6);
    close(pfd);
    /* Control: parent can stat/lstat/access probe_path before strict confinement check. */
    struct stat pst;
    assert(stat(probe_path, &pst) == 0 && (pst.st_mode & 0777) == 0600);
    assert(lstat(probe_path, &pst) == 0);
    assert(access(probe_path, F_OK) == 0);
    SlimeSandboxLimits conf_lim = {
        0, 3u, 0, 500u, 4096u,
        SLIME_SANDBOX_CONFINE_FS | SLIME_SANDBOX_CONFINE_NET | SLIME_SANDBOX_CONFINE_STRICT
    };
    assert(slime_sandbox_spawn(&sb, &conf_lim, sandbox_handler, NULL, &err) == SLIME_ABI_OK);
#ifdef __linux__
    assert((sb.applied_confinement & SLIME_SANDBOX_APPLIED_LANDLOCK) != 0u);
    assert((sb.applied_confinement & SLIME_SANDBOX_APPLIED_SECCOMP) != 0u);
#else
    assert(sb.applied_confinement != 0u);
#endif
    int probe_res[10] = { 0 };
    assert(slime_sandbox_call(&sb, 7u, (const uint8_t *)probe_path, strlen(probe_path) + 1u,
                              (uint8_t *)probe_res, sizeof(probe_res), &out_len, NULL, &err) == SLIME_ABI_OK);
    assert(out_len == sizeof(probe_res));
    assert(probe_res[0] == EACCES || probe_res[0] == EPERM);
#ifdef __APPLE__
    /* Seatbelt `(deny network*)` permits bare socket() creation and denies connect()/bind(). */
    assert(probe_res[1] == 0 || probe_res[1] == EPERM || probe_res[1] == EACCES);
#else
    assert(probe_res[1] == EPERM || probe_res[1] == EACCES);
#endif
    assert(probe_res[2] == EPERM || probe_res[2] == EACCES);
    assert(probe_res[3] == EPERM || probe_res[3] == EACCES);
    assert(probe_res[4] == EACCES || probe_res[4] == EPERM);
    assert(probe_res[5] == EPERM || probe_res[5] == EACCES);
    assert(probe_res[6] == EACCES || probe_res[6] == EPERM);
    assert(probe_res[7] == EACCES || probe_res[7] == EPERM);
    assert(probe_res[8] == EACCES || probe_res[8] == EPERM);
    assert(probe_res[9] == EACCES || probe_res[9] == EPERM);
    assert(stat(probe_path, &pst) == 0 && (pst.st_mode & 0777) == 0600);
    assert(slime_sandbox_destroy(&sb, &err) == SLIME_ABI_OK);
    unlink(probe_path);
}

int main(void) {
    test_ownership_debug_tracker();
    test_sandbox_isolation();
    printf("PASS: P07 runtime ownership_debug + sandbox suite\n");
    return 0;
}
