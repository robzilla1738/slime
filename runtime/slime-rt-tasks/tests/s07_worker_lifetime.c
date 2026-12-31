/* Two simultaneous leaves force one helper and the caller to participate.
 * A recycled pthread ID would hide a respawn. Thread-local state cannot. */
#include "../slime_tasks.h"
#include <assert.h>
#include <stdatomic.h>
#include <stdio.h>

static _Thread_local uint64_t calls;

static void paired_leaf(size_t lo, size_t hi, void *out, void *user) {
    _Atomic unsigned *arrived = user;
    assert(hi == lo + 1);
    atomic_fetch_add(arrived, 1);
    uint64_t deadline = slime_monotonic_now_ns() + 5000000000ull;
    while (atomic_load(arrived) < 2)
        assert(slime_monotonic_now_ns() < deadline);
    *(uint64_t *)out = ++calls;
}

static void sum(const void *lhs, const void *rhs, void *out, void *user) {
    (void)user;
    *(uint64_t *)out = *(const uint64_t *)lhs + *(const uint64_t *)rhs;
}

int main(void) {
    uint64_t id = 0, out = 0;
    for (uint64_t round = 1; round <= 20; round++) {
        _Atomic unsigned arrived = 0;
        assert(slime_par_for_reduce(2, 2, 1, sizeof(out), &out, &id, paired_leaf, sum, &arrived));
        assert(atomic_load(&arrived) == 2);
#ifndef _WIN32
        /* Windows owns its thread pool and may choose another helper. */
        assert(out == 2 * round);
#endif
    }
    puts("PASS two concurrent leaves across twenty invocations");
}
