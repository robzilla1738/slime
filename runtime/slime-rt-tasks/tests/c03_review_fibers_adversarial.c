/* Independent blind adversarial review tests for C03 fibers & TLS frames. */
#if defined(__linux__) && !defined(_GNU_SOURCE)
#define _GNU_SOURCE
#endif
#if defined(__APPLE__) && !defined(_DARWIN_C_SOURCE)
#define _DARWIN_C_SOURCE
#endif

#include <assert.h>
#include <errno.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>
#include <sys/wait.h>
#include <unistd.h>

#include "slime_rt.h"
#include "slime_tasks.h"

/* Direct include of amalgamated slime_tasks.c lets us inspect internal fiber fields
 * and test growing stack / explicit cap / page release behavior honestly. */
#include "slime_tasks.c"

/* ASan/TSan pre-commit full 8 MiB fiber stacks and intercept guard-page SIGSEGV. */
#if !defined(__SANITIZE_ADDRESS__) && !defined(__SANITIZE_THREAD__)
#if defined(__has_feature)
#if !__has_feature(address_sanitizer) && !__has_feature(thread_sanitizer)
#define C03_TEST_GUARD_STACKS 1
#endif
#else
#define C03_TEST_GUARD_STACKS 1
#endif
#endif

#if defined(C03_TEST_GUARD_STACKS)
static __attribute__((noinline)) void touch_stack_kb(size_t kb, volatile uint8_t *sink) {
    uint8_t buf[1024];
    for (size_t i = 0; i < sizeof(buf); i += 64u) {
        buf[i] = (uint8_t)((kb + i) & 0xffu);
    }
    __asm__ volatile("" : "+m"(buf) :: "memory");
    *sink ^= buf[0] ^ buf[512] ^ buf[960];
    if (kb > 1) {
        touch_stack_kb(kb - 1, sink);
    }
    __asm__ volatile("" : "+m"(buf) :: "memory");
    *sink ^= buf[0];
}

typedef struct stack_arg_t {
    size_t kb;
    volatile uint8_t sink;
    int ok;
} stack_arg_t;

static slime_task_poll_t step_touch_stack(slime_task_frame_t *frame, void *ctx) {
    (void)frame;
    stack_arg_t *a = (stack_arg_t *)ctx;
    touch_stack_kb(a->kb, &a->sink);
    a->ok = 1;
    return SLIME_POLL_COMPLETED;
}

static int run_in_child(void (*fn)(void), int *out_status, char *err_buf, size_t err_cap) {
    int pfd[2];
    if (pipe(pfd) != 0) return -1;
    pid_t pid = fork();
    if (pid < 0) {
        close(pfd[0]);
        close(pfd[1]);
        return -1;
    }
    if (pid == 0) {
        close(pfd[0]);
        dup2(pfd[1], STDERR_FILENO);
        close(pfd[1]);
        fn();
        _exit(0);
    }
    close(pfd[1]);
    size_t got = 0;
    while (got + 1 < err_cap) {
        ssize_t n = read(pfd[0], err_buf + got, err_cap - 1 - got);
        if (n <= 0) break;
        got += (size_t)n;
    }
    err_buf[got] = '\0';
    close(pfd[0]);
    int st = 0;
    waitpid(pid, &st, 0);
    *out_status = st;
    return 0;
}

static void child_explicit_256k_cap(void) {
    slime_task_pool_t *pool = slime_task_pool_create(1, NULL, NULL);
    assert(pool != NULL);
    assert(slime_task_pool_set_stack_size(pool, 256u * 1024u));
    slime_task_scope_t *sc = slime_task_scope_create(pool);
    stack_arg_t arg = { 1280u, 0, 0 }; /* 1.28 MiB > explicit 256 KiB cap */
    assert(slime_task_scope_spawn_fiber(sc, 0, "explicit_256k", step_touch_stack, &arg) != 0);
    slime_scope_status_t st = slime_task_scope_join_all(sc, NULL, NULL, NULL);
    (void)st;
    slime_task_scope_destroy(sc);
    slime_task_pool_destroy(pool);
}

static void child_explicit_512k_cap(void) {
    slime_task_pool_t *pool = slime_task_pool_create(1, NULL, NULL);
    assert(pool != NULL);
    assert(slime_task_pool_set_stack_size(pool, 512u * 1024u));
    slime_task_scope_t *sc = slime_task_scope_create(pool);
    stack_arg_t arg = { 1280u, 0, 0 }; /* 1.28 MiB > explicit 512 KiB cap */
    assert(slime_task_scope_spawn_fiber(sc, 0, "explicit_512k", step_touch_stack, &arg) != 0);
    slime_scope_status_t st = slime_task_scope_join_all(sc, NULL, NULL, NULL);
    (void)st;
    slime_task_scope_destroy(sc);
    slime_task_pool_destroy(pool);
}

static void child_default_7mib_and_reuse(void) {
    slime_task_pool_t *pool = slime_task_pool_create(1, NULL, NULL);
    assert(pool != NULL);
    assert(slime_task_pool_configure_fiber_cache(pool, 1));
    slime_task_scope_t *sc = slime_task_scope_create(pool);
    stack_arg_t big = { 7000u, 0, 0 }; /* ~7.0 MiB under default 8 MiB max */
    assert(slime_task_scope_spawn_fiber(sc, 0, "grow_7m", step_touch_stack, &big) != 0);
    assert(slime_task_scope_join_all(sc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(big.ok == 1);
    st_fiber_t *cached = atomic_load_explicit(&pool->queues[0].spare_fiber, memory_order_acquire);
    assert(cached != NULL);
    size_t committed_after_big = cached->stack_committed;
    size_t resident_after_big = st_fiber_resident_bytes(cached);
    fprintf(stderr, "COMMITTED_AFTER_7M=%zu RESIDENT_AFTER_7M=%zu\n",
            committed_after_big, resident_after_big);
    if (committed_after_big > 256u * 1024u) {
        fprintf(stderr, "PINNED_STACK_BUG: cached fiber kept stack_committed=%zu after reuse\n",
                committed_after_big);
        _exit(42);
    }
    slime_task_scope_destroy(sc);
    slime_task_pool_destroy(pool);
}

static void child_default_8_5mib_guard(void) {
    slime_task_pool_t *pool = slime_task_pool_create(1, NULL, NULL);
    assert(pool != NULL);
    slime_task_scope_t *sc = slime_task_scope_create(pool);
    stack_arg_t over = { 8600u, 0, 0 }; /* ~8.6 MiB > 8 MiB max */
    assert(slime_task_scope_spawn_fiber(sc, 0, "over_8m", step_touch_stack, &over) != 0);
    (void)slime_task_scope_join_all(sc, NULL, NULL, NULL);
    slime_task_scope_destroy(sc);
    slime_task_pool_destroy(pool);
}
#endif /* C03_TEST_GUARD_STACKS */

/* Cross-task TLS g_frame_depth corruption probe on a 1-worker fiber pool. */
typedef struct tls_arg_t {
    slime_chan_t *ch;
    int id;
    uint32_t observed_before;
    uint32_t observed_after;
} tls_arg_t;

static slime_task_poll_t step_tls_a(slime_task_frame_t *frame, void *ctx) {
    tls_arg_t *a = (tls_arg_t *)ctx;
    uint32_t saved[300];
    for (uint32_t i = 0; i < 300; i++) {
        saved[i] = slime_frame_push(1000u + i);
    }
    a->observed_before = saved[0];
    /* Park cooperatively while 300 frames are live on Task A's fiber stack. */
    int v = 0;
    uint64_t dl = slime_monotonic_now_ns() + 2000000000ULL;
    (void)frame;
    int rc = slime_chan_recv_wait_blocking(a->ch, dl, &v);
    assert(rc == 1 && v == 77);
    uint32_t d = slime_frame_push(9999u);
    a->observed_after = d;
    slime_frame_restore(d);
    for (int i = 299; i >= 0; i--) {
        slime_frame_restore(saved[i]);
    }
    return SLIME_POLL_COMPLETED;
}

static slime_task_poll_t step_tls_b(slime_task_frame_t *frame, void *ctx) {
    tls_arg_t *b = (tls_arg_t *)ctx;
    (void)frame;
    uint32_t d = slime_frame_push(2000u);
    b->observed_before = d;
    slime_frame_restore(d);
    int v = 77;
    uint64_t dl = slime_monotonic_now_ns() + 2000000000ULL;
    assert(slime_chan_send_wait_blocking(b->ch, &v, dl, NULL) == 1);
    return SLIME_POLL_COMPLETED;
}

static slime_task_poll_t step_leak_frames(slime_task_frame_t *frame, void *ctx) {
    (void)frame;
    (void)ctx;
    for (uint32_t i = 0; i < 17; i++) (void)slime_frame_push(5000u + i);
    return SLIME_POLL_COMPLETED;
}

static slime_task_poll_t step_check_clean_depth(slime_task_frame_t *frame, void *ctx) {
    (void)frame;
    uint32_t *out = (uint32_t *)ctx;
    uint32_t d = slime_frame_push(6000u);
    *out = d;
    slime_frame_restore(d);
    return SLIME_POLL_COMPLETED;
}

int main(void) {
    int fail = 0;
#if defined(C03_TEST_GUARD_STACKS)
    int st = 0;
    char err[2048];

    /* 1. Control: explicit 512 KiB cap traps at 134 on 1.28 MiB frame. */
    assert(run_in_child(child_explicit_512k_cap, &st, err, sizeof(err)) == 0);
    if (WIFEXITED(st) && WEXITSTATUS(st) == 134 && strstr(err, "slime task stack overflow")) {
        printf("PASS: control_explicit_512k_cap_traps_134\n");
    } else {
        printf("FAIL: control_explicit_512k_cap_traps_134 status=%d exit=%d sig=%d err=%s\n",
               st, WIFEXITED(st) ? WEXITSTATUS(st) : -1, WIFSIGNALED(st) ? WTERMSIG(st) : 0, err);
        fail++;
    }

    /* 2. Adversarial: explicit 256 KiB cap MUST also stay fixed at 256 KiB (not silently grow to 8 MiB). */
    assert(run_in_child(child_explicit_256k_cap, &st, err, sizeof(err)) == 0);
    if (WIFEXITED(st) && WEXITSTATUS(st) == 134 && strstr(err, "slime task stack overflow")) {
        printf("PASS: explicit_256k_cap_stays_fixed\n");
    } else {
        printf("FAIL: explicit_256k_cap_stays_fixed (silently grew past 256 KiB!) status=%d exit=%d sig=%d err=%s\n",
               st, WIFEXITED(st) ? WEXITSTATUS(st) : -1, WIFSIGNALED(st) ? WTERMSIG(st) : 0, err);
        fail++;
    }

    /* 3. Adversarial: default pool grows to 7 MiB and shrinks committed/resident on release. */
    assert(run_in_child(child_default_7mib_and_reuse, &st, err, sizeof(err)) == 0);
    if (WIFEXITED(st) && WEXITSTATUS(st) == 0) {
        printf("PASS: default_7mib_grows_and_releases_on_reuse\n");
    } else {
        printf("FAIL: default_7mib_grows_and_reuse exit=%d err=%s\n",
               WIFEXITED(st) ? WEXITSTATUS(st) : -1, err);
        fail++;
    }

    /* 4. Adversarial: default pool > 8 MiB triggers guard-page trace and exit 134. */
    assert(run_in_child(child_default_8_5mib_guard, &st, err, sizeof(err)) == 0);
    if (WIFEXITED(st) && WEXITSTATUS(st) == 134 && strstr(err, "stack_bytes=8388608")) {
        printf("PASS: default_8_5mib_guard_overflow\n");
    } else {
        printf("FAIL: default_8_5mib_guard_overflow status=%d exit=%d sig=%d err=%s\n",
               st, WIFEXITED(st) ? WEXITSTATUS(st) : -1, WIFSIGNALED(st) ? WTERMSIG(st) : 0, err);
        fail++;
    }
#endif /* C03_TEST_GUARD_STACKS */

    /* 5. Adversarial: TLS g_frame_depth isolation across cooperative fiber yield. */
    {
        slime_task_pool_t *pool = slime_task_pool_create(1, NULL, NULL);
        slime_task_scope_t *sc = slime_task_scope_create(pool);
        slime_chan_t *ch = slime_chan_create_rendezvous(pool, sizeof(int), "tls_probe");
        tls_arg_t a = { ch, 1, 999999u, 999999u };
        tls_arg_t b = { ch, 2, 999999u, 999999u };
        assert(slime_task_scope_spawn_fiber(sc, 0, "tls_a", step_tls_a, &a) != 0);
        assert(slime_task_scope_spawn_fiber(sc, 0, "tls_b", step_tls_b, &b) != 0);
        assert(slime_task_scope_join_all(sc, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        slime_chan_destroy(ch);
        slime_task_scope_destroy(sc);
        slime_task_pool_destroy(pool);
        if (a.observed_before == 0 && b.observed_before == 0 && a.observed_after == 300) {
            printf("PASS: fiber_tls_frame_depth_isolated\n");
        } else {
            printf("FAIL: fiber_tls_frame_depth_isolated a.before=%u b.before=%u a.after=%u (expected 0, 0, 300)\n",
                   a.observed_before, b.observed_before, a.observed_after);
            fail++;
        }
    }

    /* 6. Adversarial: reused cached fiber MUST NOT inherit stale g_frame_depth from a prior task. */
    {
        slime_task_pool_t *pool = slime_task_pool_create(1, NULL, NULL);
        assert(slime_task_pool_configure_fiber_cache(pool, 1));
        slime_task_scope_t *sc1 = slime_task_scope_create(pool);
        assert(slime_task_scope_spawn_fiber(sc1, 0, "leak_t1", step_leak_frames, NULL) != 0);
        assert(slime_task_scope_join_all(sc1, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        slime_task_scope_destroy(sc1);

        uint32_t observed = 999999u;
        slime_task_scope_t *sc2 = slime_task_scope_create(pool);
        assert(slime_task_scope_spawn_fiber(sc2, 0, "check_t2", step_check_clean_depth, &observed) != 0);
        assert(slime_task_scope_join_all(sc2, NULL, NULL, NULL) == SLIME_SCOPE_OK);
        slime_task_scope_destroy(sc2);
        slime_task_pool_destroy(pool);
        if (observed == 0u) {
            printf("PASS: fiber_reuse_clears_stale_rt_frames\n");
        } else {
            printf("FAIL: fiber_reuse_clears_stale_rt_frames observed=%u (expected 0 — leaked from prior task!)\n",
                   observed);
            fail++;
        }
    }

    return fail == 0 ? 0 : 1;
}
