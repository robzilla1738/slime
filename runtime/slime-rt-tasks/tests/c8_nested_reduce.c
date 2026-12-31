/* Every outer leaf re-enters reduction, including leaves on pooled workers. */
#include "../slime_tasks.h"
#include <assert.h>
#include <stdint.h>
#include <stdio.h>

static void add(const void *a, const void *b, void *out, void *ctx) {
    (void)ctx;
    *(uint64_t *)out = *(const uint64_t *)a + *(const uint64_t *)b;
}

static void inner(size_t start, size_t end, void *out, void *ctx) {
    uint64_t sum = 0;
    for (size_t i = start; i < end; i++) sum += *(const size_t *)ctx + i;
    *(uint64_t *)out = sum;
}

static void outer(size_t start, size_t end, void *out, void *ctx) {
    (void)ctx;
    const uint64_t zero = 0;
    uint64_t sum = 0;
    for (size_t i = start; i < end; i++) {
        uint64_t part = 0;
        assert(slime_par_for_reduce(3, 101, 7, sizeof(part), &part, &zero, inner, add, &i));
        assert(part == 101 * i + 5050);
        sum += part;
    }
    *(uint64_t *)out = sum;
}

int main(void) {
    const uint64_t zero = 0;
    const size_t workers[] = {4, 1, 2, 0, 4};
    for (size_t i = 0; i < sizeof(workers) / sizeof(workers[0]); i++) {
        uint64_t total = 0;
        assert(slime_par_for_reduce(workers[i], 257, 5, sizeof(total), &total, &zero, outer, add, NULL));
        assert(total == 101 * 256 * 257 / 2 + 5050 * 257);
    }
    puts("Nested reductions preserved every leaf across worker-count changes.");
    return 0;
}
