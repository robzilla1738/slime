#ifndef _WIN32
#define _POSIX_C_SOURCE 200809L
#endif

#include "../slime_abi_v1.h"
#include "../slime_ownership_debug.h"
#include "../slime_sandbox.h"

#include <assert.h>
#include <errno.h>
#include <pthread.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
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
    return SLIME_ABI_ERR_USER;
}

static void test_sandbox_isolation(void) {
    SlimeSandboxLimits lim = { 0, 5u, 0, 300u, 4096u };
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
    SlimeSandboxLimits short_lim = { 0, 5u, 0, 120u, 4096u };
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
    SlimeSandboxLimits gc_lim = { 0, 5u, 0, 500u, 4096u };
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
}

int main(void) {
    test_ownership_debug_tracker();
    test_sandbox_isolation();
    printf("PASS: P07 runtime ownership_debug + sandbox suite\n");
    return 0;
}
