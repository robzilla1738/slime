/*
 * Self-test for `runtime/slime-rt-c/` (hosted mode).
 * Verifies trap codes/exit codes, assertions, bump allocator, aligned heap shim,
 * and allocation tracking counters.
 */

#include "slime_rt.h"

#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/wait.h>
#include <unistd.h>

static int expect_trap_exit(void (*fn)(void), int expected_code) {
    pid_t pid = fork();
    if (pid < 0) {
        perror("fork");
        return 0;
    }
    if (pid == 0) {
        /* Silence stderr inside the expected-trap child. */
        if (freopen("/dev/null", "w", stderr) == NULL) {
            _exit(98);
        }
        fn();
        _exit(99);
    }
    int status = 0;
    if (waitpid(pid, &status, 0) < 0) {
        perror("waitpid");
        return 0;
    }
    return WIFEXITED(status) && WEXITSTATUS(status) == expected_code;
}

static void trap_overflow_fn(void) {
    slime_trap(SLIME_TRAP_OVERFLOW);
}

static void trap_div_zero_fn(void) {
    slime_trap(SLIME_TRAP_DIV_ZERO);
}

static void trap_assert_fn(void) {
    slime_assert(0, "boom", "test_slime_rt.c", 42);
}

static void trap_align_fn(void) {
    uint8_t buf[64];
    SlimeBump bump;
    slime_bump_init(&bump, buf, sizeof(buf));
    (void)slime_bump_alloc(&bump, 8, 3); /* Non-power-of-two must trap. */
}

static void trap_heap_align_fn(void) {
    (void)slime_alloc(8, 3); /* Non-power-of-two < sizeof(void*) must trap. */
}

int main(void) {
    /* Verify ABI struct sizes match layout expectations. */
    slime_assert(sizeof(SlimeId) == 8, "SlimeId must be 8 bytes", __FILE__, __LINE__);
    slime_assert(sizeof(SlimeVec2) == 8, "SlimeVec2 must be 8 bytes", __FILE__, __LINE__);
    slime_assert(sizeof(SlimeVec3) == 12, "SlimeVec3 must be 12 bytes", __FILE__, __LINE__);
    slime_assert(sizeof(SlimeVec4) == 16, "SlimeVec4 must be 16 bytes", __FILE__, __LINE__);
    slime_assert(sizeof(SlimeMat4) == 64, "SlimeMat4 must be 64 bytes", __FILE__, __LINE__);

    /* Trap name checks. */
    slime_assert(strcmp(slime_trap_name(SLIME_TRAP_OVERFLOW), "OVERFLOW") == 0,
                 "trap name overflow", __FILE__, __LINE__);
    slime_assert(strcmp(slime_trap_name(SLIME_TRAP_GENERATION), "GENERATION") == 0,
                 "trap name generation", __FILE__, __LINE__);

    /* Bump allocator checks. */
    uint8_t backing[128];
    SlimeBump bump;
    slime_bump_init(&bump, backing, sizeof(backing));
    void *b1 = slime_bump_alloc(&bump, 1, 1);
    void *b2 = slime_bump_alloc(&bump, 16, 16);
    slime_assert(b1 != NULL && b2 != NULL, "bump alloc non-null", __FILE__, __LINE__);
    slime_assert(((uintptr_t)b2 % 16) == 0, "bump align 16", __FILE__, __LINE__);
    slime_assert(slime_bump_alloc(&bump, 256, 8) == NULL, "bump OOM returns NULL", __FILE__, __LINE__);
    size_t hw = slime_bump_high_water(&bump);
    slime_assert(hw > 0 && hw <= sizeof(backing), "bump high water valid", __FILE__, __LINE__);
    slime_bump_reset(&bump, 0);
    slime_assert(slime_bump_used(&bump) == 0, "bump reset to 0", __FILE__, __LINE__);
    slime_assert(slime_bump_high_water(&bump) == hw, "high water preserved after reset", __FILE__, __LINE__);

    /* Tracked heap allocator checks (including high alignment > max_align_t). */
    slime_reset_alloc_stats();
    uint8_t *p = (uint8_t *)slime_alloc(32, 64);
    slime_assert(p != NULL, "heap alloc non-null", __FILE__, __LINE__);
    slime_assert(((uintptr_t)p % 64) == 0, "heap align 64", __FILE__, __LINE__);
    slime_assert(slime_alloc_count() == 1 && slime_live_bytes() == 32, "alloc stats after alloc", __FILE__, __LINE__);
    for (int i = 0; i < 32; i++) {
        p[i] = (uint8_t)(i + 1);
    }
    uint8_t *p2 = (uint8_t *)slime_realloc(p, 32, 96, 64);
    slime_assert(p2 != NULL && ((uintptr_t)p2 % 64) == 0, "realloc aligned 64", __FILE__, __LINE__);
    slime_assert(p2[0] == 1 && p2[31] == 32, "realloc preserves contents", __FILE__, __LINE__);
    slime_assert(slime_live_bytes() == 96, "alloc stats after realloc", __FILE__, __LINE__);
    slime_free(p2, 96);
    slime_assert(slime_live_bytes() == 0, "alloc stats after free", __FILE__, __LINE__);

    /* Deterministic trap exit code checks. */
    slime_assert(expect_trap_exit(trap_overflow_fn, SLIME_TRAP_OVERFLOW), "overflow exit code", __FILE__, __LINE__);
    slime_assert(expect_trap_exit(trap_div_zero_fn, SLIME_TRAP_DIV_ZERO), "div_zero exit code", __FILE__, __LINE__);
    slime_assert(expect_trap_exit(trap_assert_fn, SLIME_TRAP_ASSERT), "assert exit code", __FILE__, __LINE__);
    slime_assert(expect_trap_exit(trap_align_fn, SLIME_TRAP_ALIGNMENT), "bump alignment exit code", __FILE__, __LINE__);
    slime_assert(expect_trap_exit(trap_heap_align_fn, SLIME_TRAP_ALIGNMENT), "heap alignment exit code", __FILE__, __LINE__);

    printf("All runtime/slime-rt-c tests passed.\n");
    return 0;
}
