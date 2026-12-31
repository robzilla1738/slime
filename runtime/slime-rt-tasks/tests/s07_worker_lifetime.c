/* Two simultaneous leaves force one helper and the caller to participate.
 * A recycled pthread ID would hide a respawn. Thread-local state cannot. */
#include "../slime_tasks.h"
#include <assert.h>
#include <stdatomic.h>
#include <stdio.h>
#include <string.h>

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

/* Deliberately larger than the old inline accumulator. Subtraction makes
 * a change in tree order observable even with the same leaf boundaries. */
typedef struct { uint64_t lanes[12]; } block;

static void interval(size_t lo, size_t hi, void *out, void *user) {
    (void)user;
    block *value = out;
    for (size_t i = 0; i < 12; ++i)
        value->lanes[i] = (lo + 1) * (i + 17) + hi * hi;
}

static void combine(const void *lhs, const void *rhs, void *out, void *user) {
    (void)user;
    assert(lhs != rhs && out != lhs && out != rhs);
    const block *left = lhs, *right = rhs;
    block *value = out;
    for (size_t i = 0; i < 12; ++i)
        value->lanes[i] = left->lanes[i] * 31 - right->lanes[i];
}

static void partition(size_t lo, size_t hi, size_t leaf, block *values, size_t *count) {
    if (hi - lo <= leaf) {
        interval(lo, hi, values + (*count)++, NULL);
        return;
    }
    size_t mid = lo + (hi - lo) / 2;
    partition(lo, mid, leaf, values, count);
    partition(mid, hi, leaf, values, count);
}

static block serial_tree(block *values, size_t count) {
    if (count == 1) return values[0];
    size_t split = count / 2;
    block left = serial_tree(values, split);
    block right = serial_tree(values + split, count - split);
    block result;
    combine(&left, &right, &result, NULL);
    return result;
}

static void test_order(void) {
    block leaves[257], id = {0}, got;
    for (size_t len = 0; len <= 257; len++) {
        for (size_t leaf = 1; leaf <= 17; leaf++) {
            size_t count = 0;
            if (len) partition(0, len, leaf, leaves, &count);
            block want = count ? serial_tree(leaves, count) : id;
            assert(slime_par_for_reduce(4, len, leaf, sizeof(got), &got, &id, interval, combine, NULL));
            assert(memcmp(&got, &want, sizeof(got)) == 0);
        }
    }
    assert(!slime_par_for_reduce(4, SIZE_MAX, 1, sizeof(got), &got, &id, interval, combine, NULL));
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
    test_order();
    puts("PASS 4386 ordered reduction shapes");
}
