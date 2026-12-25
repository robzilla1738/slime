#ifdef __APPLE__
#define _DARWIN_C_SOURCE
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include "slime_checkpoint.h"

#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

static uint64_t now_ns(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}

static int cmp_u64(const void *a, const void *b) {
    uint64_t x = *(const uint64_t *)a;
    uint64_t y = *(const uint64_t *)b;
    return (x > y) - (x < y);
}

int main(void) {
    const size_t MEM = 256UL * 1024UL * 1024UL;
    slime_ckpt_ring_t *r = slime_ckpt_ring_create(MEM, 32);
    assert(r);
    slime_ckpt_loc_t init_loc = { "store.slime", 1, 1, "init" };
    assert(slime_ckpt_snapshot(r, 0));

    uint64_t val = 0;
    for (uint32_t k = 1; k <= 20; k++) {
        size_t addr = (size_t)k * 4096UL * 128UL;
        val = (uint64_t)k * 1111ULL;
        slime_ckpt_loc_t loc = { "store.slime", 10 + k, 5, "mutate_stock" };
        assert(slime_ckpt_write(r, (uint64_t)k * 100ULL, (k % 4) + 1, addr, &val, sizeof(val), loc));
        assert(slime_ckpt_snapshot(r, (uint64_t)k * 100ULL));
        assert(slime_ckpt_dirty_pages_last(r) == 1);
    }

    uint64_t watch_addr = 7UL * 4096UL * 128UL;
    uint64_t bad = 0xDEADULL;
    slime_ckpt_loc_t bad_loc = { "store.slime", 99, 12, "corrupt_writer" };
    assert(slime_ckpt_write(r, 2050, 3, (size_t)watch_addr, &bad, sizeof(bad), bad_loc));
    (void)init_loc;

    /* 100 random seeks across 256 MiB CoW checkpoints */
    uint64_t lat_ns[100];
    uint64_t rng = 0x9e3779b97f4a7c15ULL;
    for (int i = 0; i < 100; i++) {
        rng = rng * 6364136223846793005ULL + 1442695040888963407ULL;
        uint64_t target = (rng % 2000ULL);
        uint64_t t0 = now_ns();
        uint64_t restored = 0;
        assert(slime_ckpt_restore_for_step(r, target, &restored));
        uint64_t t1 = now_ns();
        lat_ns[i] = t1 - t0;
        assert(restored <= target);
    }
    qsort(lat_ns, 100, sizeof(uint64_t), cmp_u64);
    double p95_ms = (double)lat_ns[95] / 1e6;
    printf("[c11] 256 MiB CoW seek p95 = %.3f ms (< 250 ms)\n", p95_ms);
    assert(p95_ms < 250.0);

    slime_ckpt_provenance_t prov;
    assert(slime_ckpt_find_last_write(r, (size_t)watch_addr, sizeof(uint64_t), 2050, &prov));
    assert(prov.found);
    assert(prov.step == 2050);
    assert(prov.task_id == 3);
    assert(prov.loc.line == 99);
    assert(strcmp(prov.loc.func, "corrupt_writer") == 0);
    uint64_t pv = 0, nv = 0;
    memcpy(&pv, prov.prev_bytes, sizeof(pv));
    memcpy(&nv, prov.new_bytes, sizeof(nv));
    assert(pv == 7777ULL && nv == 0xDEADULL);
    printf("[c11] write-barrier provenance: PASS (step=%llu task=%u line=%u %llu -> 0x%llx)\n",
           (unsigned long long)prov.step, prov.task_id, prov.loc.line,
           (unsigned long long)pv, (unsigned long long)nv);

    slime_ckpt_ring_destroy(r);
    return 0;
}
