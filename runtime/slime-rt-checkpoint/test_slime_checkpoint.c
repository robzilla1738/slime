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

static void test_contract_and_edge_cases(void) {
    slime_ckpt_loc_t loc = { "edge.slime", 1, 1, "edge" };
    uint8_t buf[16] = { 1, 2, 3, 4 };
    uint8_t out[16] = { 0 };

    /* Zero-length ring and NULL/overflow rejection. */
    assert(!slime_ckpt_ring_create(SIZE_MAX, 4));
    assert(!slime_ckpt_write(NULL, 0, 0, 0, buf, 4, loc));
    assert(!slime_ckpt_read(NULL, 0, out, 4));
    assert(!slime_ckpt_snapshot(NULL, 0));
    assert(!slime_ckpt_restore_for_step(NULL, 0, NULL));
    assert(slime_ckpt_count(NULL) == 0);
    assert(slime_ckpt_dirty_pages_last(NULL) == 0);

    slime_ckpt_ring_t *z = slime_ckpt_ring_create(0, 0);
    assert(z);
    assert(slime_ckpt_write(z, 0, 0, 0, buf, 0, loc));
    assert(!slime_ckpt_write(z, 0, 0, 0, buf, 1, loc));
    assert(slime_ckpt_read(z, 0, out, 0));
    assert(slime_ckpt_snapshot(z, 0));
    assert(slime_ckpt_count(z) == 1);
    assert(slime_ckpt_dirty_pages_last(z) == 0);
    uint64_t restored = 99;
    assert(slime_ckpt_restore_for_step(z, 0, &restored) && restored == 0);
    slime_ckpt_ring_destroy(z);

    /* Non-monotonic steps, target < min_step rejection, and tie breaking. */
    slime_ckpt_ring_t *nm = slime_ckpt_ring_create(4096UL * 130UL, 8);
    assert(nm);
    uint64_t a = 10, b = 20, c = 30, d = 40;
    assert(slime_ckpt_write(nm, 10, 1, 0, &a, sizeof(a), loc));
    assert(slime_ckpt_snapshot(nm, 10));
    assert(slime_ckpt_write(nm, 5, 1, 0, &b, sizeof(b), loc));
    assert(slime_ckpt_snapshot(nm, 5));
    assert(slime_ckpt_write(nm, 20, 1, 0, &c, sizeof(c), loc));
    assert(slime_ckpt_snapshot(nm, 20));
    assert(slime_ckpt_write(nm, 5, 1, 0, &d, sizeof(d), loc));
    assert(slime_ckpt_snapshot(nm, 5));

    uint64_t got_step = 777;
    assert(!slime_ckpt_restore_for_step(nm, 3, &got_step));
    assert(got_step == 777);
    assert(slime_ckpt_restore_for_step(nm, 8, &got_step) && got_step == 5);
    uint64_t got_val = 0;
    assert(slime_ckpt_read(nm, 0, &got_val, sizeof(got_val)) && got_val == 40);
    assert(slime_ckpt_restore_for_step(nm, 15, &got_step) && got_step == 10);
    assert(slime_ckpt_read(nm, 0, &got_val, sizeof(got_val)) && got_val == 10);

    /* Cross-page and cross-chunk (64-page = 256 KiB) write + CoW fork isolation. */
    const size_t xaddr = 64UL * 4096UL - 32UL;
    uint8_t xdata[80];
    for (size_t i = 0; i < sizeof(xdata); i++) xdata[i] = (uint8_t)(0x40 + i);
    assert(slime_ckpt_write(nm, 25, 2, xaddr, xdata, sizeof(xdata), loc));
    assert(slime_ckpt_snapshot(nm, 25));
    assert(slime_ckpt_dirty_pages_last(nm) == 2);
    uint8_t xzero[80] = { 0 };
    assert(slime_ckpt_write(nm, 26, 2, xaddr, xzero, sizeof(xzero), loc));
    assert(slime_ckpt_restore_for_step(nm, 25, &got_step) && got_step == 25);
    uint8_t xout[80] = { 0 };
    assert(slime_ckpt_read(nm, xaddr, xout, sizeof(xout)));
    assert(memcmp(xout, xdata, sizeof(xdata)) == 0);
    slime_ckpt_ring_destroy(nm);

    /* Eviction with max_ckpts == 1. */
    slime_ckpt_ring_t *ev = slime_ckpt_ring_create(8192, 1);
    assert(ev);
    for (uint64_t s = 1; s <= 5; s++) {
        assert(slime_ckpt_write(ev, s, 1, 0, &s, sizeof(s), loc));
        assert(slime_ckpt_snapshot(ev, s));
        assert(slime_ckpt_count(ev) == 1);
    }
    assert(!slime_ckpt_restore_for_step(ev, 4, &got_step));
    assert(slime_ckpt_restore_for_step(ev, 5, &got_step) && got_step == 5);
    slime_ckpt_ring_destroy(ev);
}

static void test_100mb_populated_incremental_pause(void) {
    const size_t MEM = 100UL * 1024UL * 1024UL;
    const size_t PAGES = MEM / SLIME_CKPT_PAGE_SIZE;
    slime_ckpt_ring_t *r = slime_ckpt_ring_create(MEM, 64);
    assert(r);
    slime_ckpt_loc_t loc = { "bench.slime", 1, 1, "populate" };
    for (size_t i = 0; i < PAGES; i++) {
        uint64_t v = (uint64_t)i ^ 0xA5A5A5A55A5A5A5AULL;
        assert(slime_ckpt_write(r, 0, 1, i * SLIME_CKPT_PAGE_SIZE, &v, sizeof(v), loc));
    }
    assert(slime_ckpt_snapshot(r, 0));

    uint64_t lat_ns[30];
    for (int k = 1; k <= 30; k++) {
        uint64_t v = (uint64_t)k * 0x123456789ULL;
        assert(slime_ckpt_write(r, (uint64_t)k, 1, (size_t)k * 100UL * SLIME_CKPT_PAGE_SIZE, &v, sizeof(v), loc));
        uint64_t t0 = now_ns();
        assert(slime_ckpt_snapshot(r, (uint64_t)k));
        uint64_t t1 = now_ns();
        lat_ns[k - 1] = t1 - t0;
        assert(slime_ckpt_dirty_pages_last(r) == 1);
    }
    qsort(lat_ns, 30, sizeof(uint64_t), cmp_u64);
    double p50_ms = (double)lat_ns[15] / 1e6;
    double p95_ms = (double)lat_ns[28] / 1e6;
    printf("[w04] 100 MiB populated (25600 distinct pages) 1-dirty pause p50=%.4f ms p95=%.4f ms (< 1 ms)\n",
           p50_ms, p95_ms);
    assert(p95_ms < 1.0);
    slime_ckpt_ring_destroy(r);
}

int main(void) {
    test_contract_and_edge_cases();
    test_100mb_populated_incremental_pause();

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
