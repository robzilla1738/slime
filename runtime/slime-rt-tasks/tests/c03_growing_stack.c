/* C03 proof-first test: POSIX task fiber stacks grow on demand past 256 KiB
 * up to the 8 MiB ceiling, while still trapping with source trace beyond 8 MiB.
 */
#if defined(__linux__) && !defined(_GNU_SOURCE)
#define _GNU_SOURCE
#endif
#if defined(__APPLE__) && !defined(_DARWIN_C_SOURCE)
#define _DARWIN_C_SOURCE
#endif
#if !defined(_WIN32)
#include <assert.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#include <unistd.h>

#include "../slime_tasks.c"

static volatile int g_sink = 0;

static volatile const void *g_escape = NULL;

#if defined(__GNUC__) || defined(__clang__)
__attribute__((noinline))
#endif
static void recurse_frames(int depth, int target) {
    volatile char buf[4096];
    buf[0] = (char)(depth & 0x7f);
    buf[4095] = (char)((depth + 1) & 0x7f);
    g_escape = (const void *)buf;
    g_sink += (int)buf[0] + (int)((uintptr_t)g_escape & 1u);
    if (depth < target) {
        recurse_frames(depth + 1, target);
    }
    g_sink += (int)buf[4095];
}

typedef struct RecArg {
    int target;
    int done;
} RecArg;

static slime_task_poll_t rec_step(slime_task_frame_t *f, void *ctx) {
    (void)f;
    RecArg *a = (RecArg *)ctx;
    recurse_frames(0, a->target);
    a->done = 1;
    return SLIME_POLL_COMPLETED;
}

static int run_in_child_mode(int target, bool capture_trace, size_t explicit_stack) {
    int fds[2] = {-1, -1};
    if (capture_trace) {
        assert(pipe(fds) == 0);
    }
    pid_t pid = fork();
    assert(pid >= 0);
    if (pid == 0) {
        if (capture_trace) {
            close(fds[0]);
            dup2(fds[1], STDERR_FILENO);
            close(fds[1]);
        }
        slime_task_pool_t *pool = slime_task_pool_create(0, NULL, NULL);
        if (explicit_stack > 0) {
            assert(slime_task_pool_set_stack_size(pool, explicit_stack));
        }
        slime_task_scope_t *scope = slime_task_scope_create(pool);
        RecArg arg = { target, 0 };
        slime_task_id_t tid = slime_task_scope_spawn_fiber(
            scope, 0, "c03_deep.slime:12", rec_step, &arg);
        assert(tid != 0);
        assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        assert(arg.done == 1);
        slime_task_scope_destroy(scope);
        slime_task_pool_destroy(pool);
        _exit(0);
    }
    if (capture_trace) {
        close(fds[1]);
        char buf[1024];
        size_t used = 0;
        while (used + 1 < sizeof(buf)) {
            ssize_t n = read(fds[0], buf + used, sizeof(buf) - 1 - used);
            if (n <= 0) break;
            used += (size_t)n;
        }
        buf[used] = '\0';
        close(fds[0]);
        assert(strstr(buf, "stack overflow") != NULL);
        assert(strstr(buf, "c03_deep.slime:12") != NULL);
    }
    int status = 0;
    assert(waitpid(pid, &status, 0) == pid);
    return WIFEXITED(status) ? WEXITSTATUS(status) : -WTERMSIG(status);
}

static int run_in_child(int target, bool capture_trace) {
    return run_in_child_mode(target, capture_trace, 0u);
}

static void test_default_7mib_grows_and_shrinks_on_release(void) {
    slime_task_pool_t *pool = slime_task_pool_create(1, NULL, NULL);
    assert(pool);
    slime_task_scope_t *scope = slime_task_scope_create(pool);
    RecArg arg = { 1792, 0 }; /* 1792 * 4 KiB = ~7 MiB */
    assert(slime_task_scope_spawn_fiber(scope, 0, "c03_7m.slime:1", rec_step, &arg) != 0);
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(arg.done == 1);
#if !defined(ST_SANITIZER_ASAN) && !defined(ST_SANITIZER_TSAN)
    st_fiber_t *cached = atomic_load_explicit(&pool->queues[0].spare_fiber, memory_order_acquire);
    assert(cached != NULL);
    assert(cached->stack_committed == 256u * 1024u);
    size_t res_b = st_fiber_resident_bytes(cached);
    assert(res_b <= 512u * 1024u);
#endif
    slime_task_scope_destroy(scope);
    slime_task_pool_destroy(pool);
    puts("PASS default_7mib_grows_and_shrinks_on_release");
}

int main(void) {
    /* Control: 16 * 4 KiB = 64 KiB fits in initial 256 KiB stack. */
    assert(run_in_child(16, false) == 0);
    puts("PASS control_64k_fiber_stack");

    /* Proof: 320 * 4 KiB = 1.28 MiB exceeds fixed 256 KiB stack, fits in growing 8 MiB stack. */
    int grown_rc = run_in_child(320, false);
    if (grown_rc != 0) {
        printf("FAIL proof_1_28mib_fiber_stack_growth: exit=%d (expected 0)\n", grown_rc);
        return 1;
    }
    puts("PASS proof_1_28mib_fiber_stack_growth");

    /* Guard control: 4096 * 4 KiB = 16 MiB exceeds 8 MiB max, must trap with trace.
     * Guard sigaction is intentionally disabled under ASan/TSan builds. */
#if !defined(ST_SANITIZER_ASAN) && !defined(ST_SANITIZER_TSAN)
    int ovf_rc = run_in_child(4096, true);
    assert(ovf_rc != 0);
    puts("PASS control_16mib_guard_overflow_trace");

    int exp_rc = run_in_child_mode(320, true, 256u * 1024u);
    assert(exp_rc != 0);
    puts("PASS explicit_256k_cap_stays_fixed");
#else
    puts("SKIP control_16mib_guard_overflow_trace (sanitizer build)");
    puts("SKIP explicit_256k_cap_stays_fixed (sanitizer build)");
#endif
    test_default_7mib_grows_and_shrinks_on_release();
    return 0;
}
#else
int main(void) { return 0; }
#endif
