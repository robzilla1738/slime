#ifndef _WIN32
#define _POSIX_C_SOURCE 200809L
#endif

#include "../slime_ownership_debug.h"
#include "../slime_sandbox.h"

#include <assert.h>
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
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

static void libc_dealloc(void *ctx, void *ptr, size_t size, size_t align) {
    (void)ctx; (void)size; (void)align;
    free(ptr);
}

static const SlimeMemResourceVtable LIBC_VT = { libc_alloc, NULL, libc_dealloc };

static int32_t adv_handler(
    void *ctx,
    uint32_t op,
    const uint8_t *req_ptr,
    size_t req_len,
    uint8_t *resp_buf,
    size_t resp_cap,
    size_t *out_resp_len) {
    int secret_fd = *(int *)ctx;
    if (op == 1u) {
        /* Echo */
        if (req_len > resp_cap) return SLIME_ABI_ERR_BUFFER_TOO_SMALL;
        if (req_len > 0) memcpy(resp_buf, req_ptr, req_len);
        *out_resp_len = req_len;
        return SLIME_ABI_OK;
    }
    if (op == 2u) {
        /* Spawn grandchild that sleeps 2s and writes pid to resp_buf */
        pid_t gp = fork();
        if (gp == 0) {
            struct timespec ts = { 2, 0 };
            nanosleep(&ts, NULL);
            _exit(0);
        }
        int32_t gpid = (int32_t)gp;
        memcpy(resp_buf, &gpid, sizeof(gpid));
        *out_resp_len = sizeof(gpid);
        return SLIME_ABI_OK;
    }
    if (op == 3u) {
        /* Hang after spawning grandchild; record gpid via temp file (inherited FDs are closed). */
        const char *pidfile = (const char *)ctx;
        pid_t gp = fork();
        if (gp == 0) {
            struct timespec ts = { 3, 0 };
            nanosleep(&ts, NULL);
            _exit(0);
        }
        if (pidfile && pidfile[0] != '\0') {
            FILE *fp = fopen(pidfile, "wb");
            if (fp) {
                int32_t gpid = (int32_t)gp;
                (void)fwrite(&gpid, sizeof(gpid), 1, fp);
                fclose(fp);
            }
        }
        struct timespec ts = { 5, 0 };
        nanosleep(&ts, NULL);
        *out_resp_len = 0;
        return SLIME_ABI_OK;
    }
    if (op == 4u) {
        /* Attempt to read parent's secret pipe FD */
        char tmp[16] = {0};
        ssize_t n = read(secret_fd, tmp, sizeof(tmp));
        uint8_t leaked = (n > 0) ? 1u : 0u;
        resp_buf[0] = leaked;
        *out_resp_len = 1u;
        return SLIME_ABI_OK;
    }
    if (op == 5u) {
        /* Crash with SIGSEGV */
        volatile int *p = (volatile int *)0;
        *p = 42;
        return SLIME_ABI_OK;
    }
    return SLIME_ABI_ERR_INVALID_ARG;
}

static int failures = 0;
#define CHECK(cond, msg) do { \
    if (!(cond)) { \
        fprintf(stderr, "DEFECT: %s\n", msg); \
        failures++; \
    } \
} while (0)

int main(void) {
    /* 1. Ownership debug checks */
    SlimeMemResource res = { NULL, &LIBC_VT };
    SlimeOwnerTracker tr;
    SlimeAbiError err;
    assert(slime_owner_tracker_init(&tr, res, 4, &err) == SLIME_ABI_OK);
    int x = 10;
    uint64_t t1 = 100u, t2 = 200u;
    assert(slime_owner_acquire(&tr, &x, 7u, t1, &err) == SLIME_ABI_OK);
    /* Double acquire */
    assert(slime_owner_acquire(&tr, &x, 7u, t1, &err) == SLIME_ABI_ERR_INVALID_ARG);
    /* Wrong type tag on borrow */
    assert(slime_owner_borrow_begin(&tr, &x, 8u, 0, 0, t1, &err) == SLIME_ABI_ERR_WRONG_HANDLE_TYPE);
    /* Shared borrow then mut borrow conflict */
    assert(slime_owner_borrow_begin(&tr, &x, 7u, 0, 0, t1, &err) == SLIME_ABI_OK);
    assert(slime_owner_borrow_begin(&tr, &x, 7u, 1, 0, t1, &err) == SLIME_ABI_ERR_INVALID_ARG);
    /* Consume while borrowed */
    assert(slime_owner_consume(&tr, &x, 7u, t1, &err) == SLIME_ABI_ERR_INVALID_ARG);
    /* Mismatched mutable borrow end */
    assert(slime_owner_borrow_end(&tr, &x, 1, t1, &err) == SLIME_ABI_ERR_INVALID_ARG);
    assert(slime_owner_borrow_end(&tr, &x, 0, t1, &err) == SLIME_ABI_OK);
    /* Cross-thread consume without explicit set_thread_affinity */
    int32_t cross_rc = slime_owner_consume(&tr, &x, 7u, t2, &err);
    /* Record whether owner_thread is enforced by default (just observe). */
    printf("INFO: cross-thread consume without set_thread_affinity rc=%d\n", cross_rc);
    if (cross_rc != SLIME_ABI_OK) {
        /* If rejected, consume on t1. */
        assert(slime_owner_consume(&tr, &x, 7u, t1, &err) == SLIME_ABI_OK);
    }
    /* Double consume */
    assert(slime_owner_consume(&tr, &x, 7u, t1, &err) == SLIME_ABI_ERR_DOUBLE_FREE);
    /* Borrow after consume */
    assert(slime_owner_borrow_begin(&tr, &x, 7u, 0, 0, t1, &err) == SLIME_ABI_ERR_STALE_HANDLE);
    /* Leak detection */
    int y = 20;
    assert(slime_owner_acquire(&tr, &y, 7u, t1, &err) == SLIME_ABI_OK);
    size_t leaks = 0;
    assert(slime_owner_tracker_destroy(&tr, &leaks, &err) == SLIME_ABI_ERR_INVALID_ARG);
    assert(leaks == 1u);

    /* 2. Sandbox: caller passing reserved SLIME_SANDBOX_OP_SHUTDOWN should return INVALID_ARG, not PANIC/kill worker */
    {
        int dummy = -1;
        SlimeSandbox sb;
        SlimeSandboxLimits lim = { 0, 5, 64, 500, 4096, 0u };
        assert(slime_sandbox_spawn(&sb, &lim, adv_handler, &dummy, &err) == SLIME_ABI_OK);
        uint8_t buf[16];
        size_t out_len = 0;
        int32_t rc = slime_sandbox_call(&sb, SLIME_SANDBOX_OP_SHUTDOWN, NULL, 0, buf, sizeof(buf), &out_len, NULL, &err);
        CHECK(rc == SLIME_ABI_ERR_INVALID_ARG,
              "slime_sandbox_call accepts reserved SLIME_SANDBOX_OP_SHUTDOWN and kills worker instead of returning INVALID_ARG");
        /* Worker should still be alive for op 1 if rejected */
        uint8_t msg[3] = { 'o', 'k', '!' };
        int32_t rc2 = slime_sandbox_call(&sb, 1u, msg, 3, buf, sizeof(buf), &out_len, NULL, &err);
        CHECK(rc2 == SLIME_ABI_OK && out_len == 3,
              "sandbox worker dead after reserved SLIME_SANDBOX_OP_SHUTDOWN call");
        (void)slime_sandbox_destroy(&sb, &err);
    }

    /* 3. Sandbox: inherited open parent FD leak test */
    {
        int spipe[2];
        assert(pipe(spipe) == 0);
        const char *secret = "TOPSECRET";
        assert(write(spipe[1], secret, 9) == 9);
        close(spipe[1]);
        SlimeSandbox sb;
        SlimeSandboxLimits lim = { 0, 5, 64, 500, 4096, 0u };
        assert(slime_sandbox_spawn(&sb, &lim, adv_handler, &spipe[0], &err) == SLIME_ABI_OK);
        uint8_t out[4] = {0};
        size_t out_len = 0;
        int32_t rc = slime_sandbox_call(&sb, 4u, NULL, 0, out, sizeof(out), &out_len, NULL, &err);
        CHECK(rc == SLIME_ABI_OK && out_len == 1 && out[0] == 0u,
              "sandbox child inherited parent open file descriptor and read secret bytes");
        (void)slime_sandbox_destroy(&sb, &err);
        close(spipe[0]);
    }

    /* 4. Sandbox: grandchild process survives timeout kill_and_reap */
    {
        char pidfile[] = "/tmp/p07_gp_XXXXXX";
        int pfd = mkstemp(pidfile);
        assert(pfd >= 0);
        close(pfd);
        SlimeSandbox sb;
        SlimeSandboxLimits lim = { 0, 5, 64, 250, 4096, 0u };
        assert(slime_sandbox_spawn(&sb, &lim, adv_handler, pidfile, &err) == SLIME_ABI_OK);
        uint8_t out[8];
        size_t out_len = 0;
        int32_t rc = slime_sandbox_call(&sb, 3u, NULL, 0, out, sizeof(out), &out_len, NULL, &err);
        assert(rc == SLIME_ABI_ERR_CANCELLED);
        int32_t gpid = -1;
        FILE *fp = fopen(pidfile, "rb");
        size_t got = fp ? fread(&gpid, sizeof(gpid), 1, fp) : 0;
        if (fp) fclose(fp);
        unlink(pidfile);
        assert(got == 1 && gpid > 0);
        struct timespec ts = { 0, 150000000L }; /* 150ms */
        nanosleep(&ts, NULL);
        int alive = (kill((pid_t)gpid, 0) == 0);
        if (alive) {
            (void)kill((pid_t)gpid, SIGKILL);
        }
        CHECK(!alive,
              "grandchild spawned inside sandbox child survived timeout kill_and_reap (only child_pid killed, not -child_pid pgrp)");
        (void)slime_sandbox_destroy(&sb, &err);
    }

    /* 5. Sandbox: SIGSEGV containment control */
    {
        int dummy = -1;
        SlimeSandbox sb;
        SlimeSandboxLimits lim = { 0, 5, 64, 3000, 4096, 0u };
        assert(slime_sandbox_spawn(&sb, &lim, adv_handler, &dummy, &err) == SLIME_ABI_OK);
        uint8_t out[4];
        size_t out_len = 0;
        int32_t rc = slime_sandbox_call(&sb, 5u, NULL, 0, out, sizeof(out), &out_len, NULL, &err);
#if defined(__has_feature)
#if __has_feature(address_sanitizer) || __has_feature(thread_sanitizer)
        assert(rc == SLIME_ABI_ERR_PANIC || rc == SLIME_ABI_ERR_CANCELLED);
#else
        assert(rc == SLIME_ABI_ERR_PANIC);
#endif
#else
        assert(rc == SLIME_ABI_ERR_PANIC);
#endif
        assert(slime_sandbox_destroy(&sb, &err) == SLIME_ABI_OK);
    }

    if (failures > 0) {
        fprintf(stderr, "FAILED: %d blind review defect(s) in P07 runtime\n", failures);
        return 1;
    }
    printf("PASS: P07 blind runtime adversarial suite\n");
    return 0;
}
