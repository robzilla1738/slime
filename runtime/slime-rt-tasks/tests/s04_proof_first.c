/* S04 proof-first regression & scaling suite.
 * Standalone:
 *   clang -std=c11 -O2 -pthread -Iruntime/slime-rt-tasks \
 *     runtime/slime-rt-tasks/tests/s04_proof_first.c -lm -o /tmp/s04_proof_first
 */
#if !defined(_WIN32)
#if defined(__linux__) && !defined(_GNU_SOURCE)
#define _GNU_SOURCE
#endif
#if defined(__APPLE__) && !defined(_DARWIN_C_SOURCE)
#define _DARWIN_C_SOURCE
#endif
#include <assert.h>
#include <errno.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include <unistd.h>

static _Atomic int g_fail_mmap = 0;

static void *s04_mmap(void *addr, size_t len, int prot, int flags, int fd, off_t off) {
    if (atomic_load_explicit(&g_fail_mmap, memory_order_relaxed)) {
        errno = ENOMEM;
        return MAP_FAILED;
    }
    return mmap(addr, len, prot, flags, fd, off);
}

#define mmap s04_mmap
#include "../slime_tasks.c"
#undef mmap

static int g_failures = 0;

#define S04_EXPECT(cond, name, ...) do { \
    if (cond) { \
        printf("PASS %s\n", (name)); \
    } else { \
        printf("FAIL %s: ", (name)); \
        printf(__VA_ARGS__); \
        putchar('\n'); \
        g_failures++; \
    } \
} while (0)

static slime_task_poll_t done_step(slime_task_frame_t *f, void *ctx) {
    (void)f; (void)ctx;
    return SLIME_POLL_COMPLETED;
}

static slime_task_poll_t yield_step(slime_task_frame_t *f, void *ctx) {
    uint32_t limit = *(const uint32_t *)ctx;
    if (++f->state_tag < limit) return SLIME_POLL_YIELDED;
    return SLIME_POLL_COMPLETED;
}

static slime_task_poll_t park_recv_step(slime_task_frame_t *f, void *ctx) {
    slime_chan_t *ch = (slime_chan_t *)ctx;
    uint64_t val = 0;
    return slime_chan_poll_recv(ch, f->id, &val) == 0 ? SLIME_POLL_PENDING : SLIME_POLL_COMPLETED;
}

static slime_task_poll_t park_timed_step(slime_task_frame_t *f, void *ctx) {
    slime_chan_t *ch = (slime_chan_t *)ctx;
    uint64_t val = 0;
    if (f->state_tag == 0) {
        f->state_tag = 1;
        return slime_chan_poll_recv_wait(ch, f->id, true, 1000000000ULL + f->id, 0, false, &val) == 0
            ? SLIME_POLL_PENDING : SLIME_POLL_COMPLETED;
    }
    return SLIME_POLL_COMPLETED;
}

static double bench_single_chan_park_ms(int n, bool timed) {
    slime_task_pool_t *pool = slime_task_pool_create(0, NULL, NULL);
    slime_task_scope_t *scope = slime_task_scope_create(pool);
    slime_chan_t *ch = slime_chan_create(pool, 1, sizeof(uint64_t), "s04");
    assert(pool && scope && ch);
    slime_task_step_fn fn = timed ? park_timed_step : park_recv_step;
    uint64_t t0 = slime_monotonic_now_ns();
    for (int i = 0; i < n; i++) {
        slime_task_id_t tid = slime_task_scope_spawn(scope, 16, "p", fn, ch);
        assert(tid != 0);
        assert(slime_task_pool_step_specific(pool, tid));
    }
    uint64_t t1 = slime_monotonic_now_ns();
    if (timed) {
        slime_task_pool_fire_expired_timers(pool, 2000000000ULL);
    } else {
        slime_chan_close(ch, 0);
    }
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    slime_chan_destroy(ch);
    slime_task_scope_destroy(scope);
    slime_task_pool_destroy(pool);
    return (double)(t1 - t0) / 1e6;
}

/* ASan/TSan intercept guard-page SIGSEGV before slime_tasks's handler runs. */
#if !defined(__SANITIZE_ADDRESS__) && !defined(__SANITIZE_THREAD__) && \
    !(defined(__has_feature) && (__has_feature(address_sanitizer) || __has_feature(thread_sanitizer)))
static volatile int g_sink = 0;
static volatile const void *g_escape = NULL;
static void recurse_into_guard(int depth) {
    volatile char buf[4096];
    buf[0] = (char)depth;
    g_escape = (const void *)buf;
    g_sink += (int)buf[0] + (int)((uintptr_t)g_escape & 1u);
    if (depth < 4096) recurse_into_guard(depth + 1);
}

static slime_task_poll_t guard_bomb_step(slime_task_frame_t *f, void *ctx) {
    (void)f; (void)ctx;
    recurse_into_guard(0);
    return SLIME_POLL_COMPLETED;
}
#endif

static void control_bounded_scope_flat(void) {
    slime_task_pool_t *pool = slime_task_pool_create(0, NULL, NULL);
    slime_task_scope_t *scope = slime_task_scope_create(pool);
    size_t idle = slime_task_pool_approx_bytes(pool);
    slime_task_scope_set_limit(scope, 32);
    for (int i = 0; i < 10000; i++) {
        assert(slime_task_scope_spawn(scope, 64, "ctl", done_step, NULL) != 0);
    }
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    size_t after = slime_task_pool_approx_bytes(pool);
    S04_EXPECT(after == idle, "control_bounded_scope_flat", "idle=%zu after=%zu", idle, after);
    slime_task_scope_destroy(scope);
    slime_task_pool_destroy(pool);
}

static void control_single_worker_switch(void) {
    uint32_t limit = 100000u;
    slime_task_pool_t *pool = slime_task_pool_create(0, NULL, NULL);
    slime_task_scope_t *scope = slime_task_scope_create(pool);
    slime_task_scope_spawn(scope, 0, "ctl_yield", yield_step, &limit);
#if !defined(__SANITIZE_THREAD__) && !(defined(__has_feature) && __has_feature(thread_sanitizer))
    uint64_t t0 = slime_monotonic_now_ns();
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    uint64_t t1 = slime_monotonic_now_ns();
    double ns = (double)(t1 - t0) / (double)limit;
    S04_EXPECT(ns < 100.0, "control_single_worker_switch_under_100ns", "ns=%.2f", ns);
#else
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
#endif
    slime_task_scope_destroy(scope);
    slime_task_pool_destroy(pool);
}

static void proof_single_channel_linear_scaling(void) {
    double t5 = bench_single_chan_park_ms(5000, false);
    double t20 = bench_single_chan_park_ms(20000, false);
    double ratio = t20 / (t5 > 0.001 ? t5 : 0.001);
    /* Linear (O(N)) scaling for 4x N gives ~4x; quadratic (O(N^2)) gives ~16x. */
    S04_EXPECT(ratio < 8.0, "proof_single_channel_linear_scaling",
               "t5k=%.2fms t20k=%.2fms ratio=%.2fx (expect < 8.0x)", t5, t20, ratio);
}

static void proof_timed_waiters_linear_scaling(void) {
    double t5 = bench_single_chan_park_ms(5000, true);
    double t20 = bench_single_chan_park_ms(20000, true);
    double ratio = t20 / (t5 > 0.001 ? t5 : 0.001);
    S04_EXPECT(ratio < 8.0, "proof_timed_waiters_linear_scaling",
               "t5k=%.2fms t20k=%.2fms ratio=%.2fx (expect < 8.0x)", t5, t20, ratio);
}

#if !defined(__SANITIZE_ADDRESS__) && !defined(__SANITIZE_THREAD__) && \
    !(defined(__has_feature) && (__has_feature(address_sanitizer) || __has_feature(thread_sanitizer)))
static void proof_guard_page_source_trace(void) {
    int fds[2];
    assert(pipe(fds) == 0);
    pid_t pid = fork();
    assert(pid >= 0);
    if (pid == 0) {
        close(fds[0]);
        dup2(fds[1], STDERR_FILENO);
        close(fds[1]);
        slime_task_pool_t *pool = slime_task_pool_create(0, NULL, NULL);
        slime_task_scope_t *scope = slime_task_scope_create(pool);
        slime_task_id_t tid = slime_task_scope_spawn_fiber(
            scope, 0, "deep_rec.slime:42", guard_bomb_step, NULL);
        assert(tid != 0);
        (void)slime_task_pool_step_specific(pool, tid);
        _exit(0);
    }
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
    int status = 0;
    assert(waitpid(pid, &status, 0) == pid);
    bool has_trace = strstr(buf, "stack overflow") != NULL
        && strstr(buf, "deep_rec.slime:42") != NULL
        && strstr(buf, "stack_bytes=") != NULL;
    S04_EXPECT(has_trace && !WIFEXITED(status) || (has_trace && WEXITSTATUS(status) != 0),
               "proof_guard_page_source_trace",
               "status=0x%x stderr='%s'", status, buf);
}
#endif

static void proof_stack_exhaustion_trap_msg(void) {
    slime_task_pool_t *pool = slime_task_pool_create(0, NULL, NULL);
    slime_task_scope_t *scope = slime_task_scope_create(pool);
    atomic_store_explicit(&g_fail_mmap, 1, memory_order_relaxed);
    slime_task_id_t tid = slime_task_scope_spawn_fiber(
        scope, 0, "exhaust.slime:17", done_step, NULL);
    assert(tid != 0);
    slime_task_id_t trap_id = 0;
    const char *trap_msg = NULL;
    slime_scope_status_t st = slime_task_scope_join_all(scope, &trap_id, &trap_msg, NULL);
    atomic_store_explicit(&g_fail_mmap, 0, memory_order_relaxed);
    bool ok = st == SLIME_SCOPE_TRAPPED && trap_id == tid
        && trap_msg != NULL && strstr(trap_msg, "stack") != NULL;
    S04_EXPECT(ok, "proof_stack_exhaustion_trap_msg",
               "status=%d trap_id=%llu trap_msg='%s'",
               (int)st, (unsigned long long)trap_id, trap_msg ? trap_msg : "(null)");
    slime_task_scope_destroy(scope);
    slime_task_pool_destroy(pool);
}

int main(void) {
    control_bounded_scope_flat();
    control_single_worker_switch();
    proof_single_channel_linear_scaling();
    proof_timed_waiters_linear_scaling();
#if !defined(__SANITIZE_ADDRESS__) && !defined(__SANITIZE_THREAD__) && \
    !(defined(__has_feature) && (__has_feature(address_sanitizer) || __has_feature(thread_sanitizer)))
    proof_guard_page_source_trace();
#endif
    proof_stack_exhaustion_trap_msg();
    if (g_failures > 0) {
        printf("S04_PROOF_FIRST: %d failure(s)\n", g_failures);
        return 1;
    }
    printf("S04_PROOF_FIRST: ALL PASSED\n");
    return 0;
}
#else
int main(void) { return 0; }
#endif
