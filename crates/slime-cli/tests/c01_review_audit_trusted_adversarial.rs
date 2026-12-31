//! Independent blind adversarial tests for C01:
//! - Full C11/C++17/freestanding/ASan+UBSan/TSan runtime & primitive fuzz/oracle harness
//! - Exact generated wrapper parity on documented nullable & alignment contracts
//! - Concurrent DMA complete-vs-cancel & double-submit race checks (1,000+1,000 iters)
//! - End-to-end `slime audit --trusted` adversarial scenarios (fallback warnings,
//!   dead externs, comments/strings, test entry exclusion, measured line counts)

#[path = "support/trap_harness.rs"]
mod trap_harness;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repo root")
}

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "slime_c01_rev_cli_{label}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir temp dir");
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const ADV_C_HARNESS: &str = r#"
#define _POSIX_C_SOURCE 200809L

#include "slime_trusted_wrappers.h"

#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#ifndef _WIN32
#include <sys/wait.h>
#include <unistd.h>
#endif

static int g_failures = 0;

#define CHECK(cond, msg)                                                              \
    do {                                                                              \
        if (!(cond)) {                                                                \
            fprintf(stderr, "FAIL [%s:%d]: %s\n", __FILE__, __LINE__, (msg));         \
            g_failures++;                                                             \
        }                                                                             \
    } while (0)

#define CHECK_EQ_ST(got, exp, msg)                                                    \
    do {                                                                              \
        SlimePrimStatus _g = (got);                                                   \
        SlimePrimStatus _e = (exp);                                                   \
        if (_g != _e) {                                                               \
            fprintf(stderr, "FAIL [%s:%d]: %s (got=%s(%d), exp=%s(%d))\n",            \
                    __FILE__, __LINE__, (msg),                                        \
                    slime_prim_status_name(_g), (int)_g,                              \
                    slime_prim_status_name(_e), (int)_e);                             \
            g_failures++;                                                             \
        }                                                                             \
    } while (0)

static uint64_t rng_next(uint64_t *s) {
    uint64_t x = *s;
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    *s = x;
    return x * UINT64_C(2685821657736338717);
}

#if SLIME_PRIM_DEBUG
#ifdef _WIN32
#include "trap_child.h"
#define expect_fork_trap(fn) EXPECT_CHILD(fn, EXCEPTION_ILLEGAL_INSTRUCTION)
#else
static int expect_fork_trap(void (*fn)(void)) {
    fflush(stdout);
    fflush(stderr);
    pid_t pid = fork();
    if (pid < 0) return 0;
    if (pid == 0) {
        fn();
        _exit(0);
    }
    int status = 0;
    if (waitpid(pid, &status, 0) != pid) return 0;
    return WIFSIGNALED(status) ? 1 : 0;
}
#endif

static void trap_must_null_sink(void) { SLIME_PRIM_MUST(NULL, SLIME_PRIM_ERR_OOB, "prim.test"); }
static void trap_bump_null_base(void) { SlimeBump b = { NULL, 64, 0, 0 }; (void)slime_prim_bump_alloc_fast(&b, 8, 8); }
static void trap_bump_bad_align(void) { _Alignas(16) uint8_t buf[64]; SlimeBump b = { buf, sizeof(buf), 0, 0 }; (void)slime_prim_bump_alloc_fast(&b, 8, 3); }
static void trap_bump_cap_overflow(void) { _Alignas(16) uint8_t buf[64]; SlimeBump b = { buf, (size_t)-1, 0, 0 }; (void)slime_prim_bump_alloc_fast(&b, 8, 8); }
static void trap_atomic_load_bad_order(void) { _Alignas(4) uint32_t x = 0; (void)slime_prim_atomic_load_u32_fast(&x, SLIME_ORDER_RELEASE); }
static void trap_atomic_store_bad_order(void) { _Alignas(8) uint64_t x = 0; slime_prim_atomic_store_u64_fast(&x, 1, SLIME_ORDER_ACQUIRE); }
static void trap_bf_get_oob(void) { (void)slime_prim_bf_get_u64_fast(0xdeadbeefULL, 60, 5); }
static void trap_bf_set_overflow_val(void) { (void)slime_prim_bf_set_u64_fast(0ULL, 0, 4, 16ULL); }
static void trap_mmio_read_oob(void) { uint8_t reg[4] = { 0 }; SlimeMmioRegion r = { reg, sizeof(reg) }; (void)slime_prim_mmio_read_u8_fast(r, 4); }
static void trap_mmio_write_null(void) { SlimeMmioRegion r = { NULL, 4 }; slime_prim_mmio_write_u8_fast(r, 0, 7); }

static void test_debug_traps(void) {
    CHECK(expect_fork_trap(trap_must_null_sink), "SLIME_PRIM_MUST(NULL) must trap");
    CHECK(expect_fork_trap(trap_bump_null_base), "bump_alloc_fast(NULL) must trap");
    CHECK(expect_fork_trap(trap_bump_bad_align), "bump_alloc_fast(align=3) must trap");
    CHECK(expect_fork_trap(trap_bump_cap_overflow), "bump_alloc_fast(cap overflow) must trap");
    CHECK(expect_fork_trap(trap_atomic_load_bad_order), "atomic_load_u32_fast(RELEASE) must trap");
    CHECK(expect_fork_trap(trap_atomic_store_bad_order), "atomic_store_u64_fast(ACQUIRE) must trap");
    CHECK(expect_fork_trap(trap_bf_get_oob), "bf_get_u64_fast(60, 5) must trap");
    CHECK(expect_fork_trap(trap_bf_set_overflow_val), "bf_set_u64_fast(val=16 in 4b) must trap");
    CHECK(expect_fork_trap(trap_mmio_read_oob), "mmio_read_u8_fast(oob) must trap");
    CHECK(expect_fork_trap(trap_mmio_write_null), "mmio_write_u8_fast(NULL) must trap");
}
#endif

static void test_wrapper_nullable_and_align_parity(void) {
    _Alignas(16) uint8_t buf[32] = { 0 };
    SlimeProvEntry entries[4];
    SlimeProvTable tbl;
    SlimeProvToken tok = { 0, 0, 0 }, t1 = { 0, 0, 0 }, t2 = { 0, 0, 0 };
    CHECK_EQ_ST(slime_wrap_prim_prov_table_init(&tbl, entries, 4), SLIME_PRIM_OK, "wrap prov_table_init");
    CHECK_EQ_ST(slime_wrap_prim_prov_table_init(&tbl, NULL, 1), SLIME_PRIM_ERR_NULL_PTR, "wrap prov_table_init null backing");
    CHECK_EQ_ST(slime_wrap_prim_prov_table_init(&tbl, entries, (size_t)UINT32_MAX + 1u), SLIME_PRIM_ERR_OVERFLOW, "wrap prov_table_init cap overflow");
    CHECK_EQ_ST(slime_wrap_prim_prov_table_init(&tbl, entries, 4), SLIME_PRIM_OK, "re-init");
    CHECK_EQ_ST(slime_wrap_prim_prov_register(&tbl, buf, 32, 16, slime_prim_alloc_id(1), &tok), SLIME_PRIM_OK, "reg buf");

    SlimeDmaDesc d1 = { 0 }, d2 = { 0 };
    CHECK_EQ_ST(slime_wrap_prim_dma_prepare(&d2, NULL, tok, buf, 32, 16, slime_prim_alloc_id(1), SLIME_DMA_TO_DEVICE, 1),
                slime_prim_dma_prepare(&d1, NULL, tok, buf, 32, 16, slime_prim_alloc_id(1), SLIME_DMA_TO_DEVICE, 1), "dma_prepare(tbl=NULL)");
    CHECK_EQ_ST(slime_wrap_prim_dma_cpu_access(&d2, NULL), slime_prim_dma_cpu_access(&d1, NULL), "dma_cpu_access(tbl=NULL)");
    CHECK_EQ_ST(slime_wrap_prim_dma_submit(&d2, NULL, NULL), slime_prim_dma_submit(&d1, NULL, NULL), "dma_submit(tbl=NULL)");
    CHECK_EQ_ST(slime_wrap_prim_dma_complete(&d2, NULL, 1, 16), slime_prim_dma_complete(&d1, NULL, 1, 16), "dma_complete(tbl=NULL)");
    CHECK_EQ_ST(slime_wrap_prim_dma_reclaim(&d2, NULL, NULL), slime_prim_dma_reclaim(&d1, NULL, NULL), "dma_reclaim(tbl=NULL)");

    SlimeDmaDesc d3 = { 0 }, d4 = { 0 };
    CHECK_EQ_ST(slime_wrap_prim_dma_prepare(&d4, NULL, tok, buf, 32, 16, slime_prim_alloc_id(1), SLIME_DMA_TO_DEVICE, 2),
                slime_prim_dma_prepare(&d3, NULL, tok, buf, 32, 16, slime_prim_alloc_id(1), SLIME_DMA_TO_DEVICE, 2), "dma_prepare2");
    CHECK_EQ_ST(slime_wrap_prim_dma_submit(&d4, NULL, NULL), slime_prim_dma_submit(&d3, NULL, NULL), "dma_submit2");
    CHECK_EQ_ST(slime_wrap_prim_dma_cancel(&d4, NULL, 2), slime_prim_dma_cancel(&d3, NULL, 2), "dma_cancel(tbl=NULL)");
    CHECK_EQ_ST(slime_wrap_prim_dma_reclaim(&d4, NULL, NULL), slime_prim_dma_reclaim(&d3, NULL, NULL), "dma_reclaim2");

    /* Zero-length nullable pointers & strict non-zero align */
    CHECK_EQ_ST(slime_wrap_prim_prov_register(&tbl, NULL, 0, 1, slime_prim_alloc_id(2), &t2),
                slime_prim_prov_register(&tbl, NULL, 0, 1, slime_prim_alloc_id(2), &t1), "prov_register(NULL,0)");
    CHECK_EQ_ST(slime_wrap_prim_prov_check(&tbl, t2, NULL, 0, 1, slime_prim_alloc_id(2), 0),
                slime_prim_prov_check(&tbl, t1, NULL, 0, 1, slime_prim_alloc_id(2), 0), "prov_check(NULL,0)");
    SlimeInitSlot s1 = { 0 }, s2 = { 0 };
    CHECK_EQ_ST(slime_wrap_prim_init_begin(&s2, NULL, 0, 1, 7), slime_prim_init_begin(&s1, NULL, 0, 1, 7), "init_begin(NULL,0)");
    CHECK_EQ_ST(slime_wrap_prim_init_write(&s2, NULL, 0, 7), slime_prim_init_write(&s1, NULL, 0, 7), "init_write(NULL,0)");
    CHECK_EQ_ST(slime_wrap_prim_init_begin(&s2, buf, 16, 0, 8), SLIME_PRIM_ERR_INVALID_ALIGN, "init_begin(align=0)");
    CHECK_EQ_ST(slime_wrap_prim_dma_prepare(&d4, NULL, tok, buf, 16, 0, slime_prim_alloc_id(1), SLIME_DMA_TO_DEVICE, 3),
                SLIME_PRIM_ERR_INVALID_ALIGN, "dma_prepare(align=0)");
    CHECK_EQ_ST(slime_wrap_prim_dma_prepare(&d4, &tbl, t2, NULL, 0, 1, slime_prim_alloc_id(2), SLIME_DMA_TO_DEVICE, 4),
                slime_prim_dma_prepare(&d3, &tbl, t1, NULL, 0, 1, slime_prim_alloc_id(2), SLIME_DMA_TO_DEVICE, 4), "dma_prepare(NULL,0)");
}

static void test_forced_alloc_failures(void) {
    SlimeMemResource base_res = slime_default_allocator();
    for (uint64_t fail_at = 1; fail_at <= 14; fail_at++) {
        SlimeCountingAlloc ca;
        slime_counting_init(&ca, base_res);
        slime_counting_set_fail_on(&ca, fail_at);
        SlimeMemResource res = slime_counting_resource(&ca);

        SlimeArena arena;
        if (slime_arena_init(&arena, res, 64) == SLIME_ALLOC_OK) {
            SlimeAllocStatus a1 = SLIME_ALLOC_OK;
            void *p1 = slime_arena_alloc(&arena, 32, 8, &a1);
            if (p1 && a1 == SLIME_ALLOC_OK) {
                memset(p1, 0x5a, 32);
                SlimePin pin;
                CHECK(slime_pin_arena(&arena, p1, 32, 8, &pin) == SLIME_ALLOC_OK, "pin_arena");
                CHECK(slime_arena_reset(&arena) == SLIME_ALLOC_PINNED, "reset blocked");
                CHECK(slime_arena_destroy(&arena) == SLIME_ALLOC_PINNED, "destroy blocked");
                CHECK(slime_unpin(&pin) == SLIME_ALLOC_OK, "unpin_arena");
            }
            SlimeAllocStatus a2 = SLIME_ALLOC_OK;
            (void)slime_arena_alloc(&arena, 128, 16, &a2);
            CHECK(slime_arena_destroy(&arena) == SLIME_ALLOC_OK, "arena destroy");
        }
        CHECK(ca.live_allocs == 0 && ca.live_bytes == 0, "arena zero leaks");

        slime_counting_init(&ca, base_res);
        slime_counting_set_fail_on(&ca, fail_at);
        res = slime_counting_resource(&ca);
        SlimeGrowBuf gb;
        if (slime_buf_init(&gb, res, sizeof(uint64_t), _Alignof(uint64_t)) == SLIME_ALLOC_OK) {
            uint64_t saved = 0;
            for (uint64_t v = 1; v <= 20; v++) {
                if (slime_buf_try_push(&gb, &v) == SLIME_ALLOC_OK) saved++;
                else { CHECK(gb.len == saved, "growbuf len intact"); break; }
            }
            for (uint64_t i = 0; i < gb.len; i++) {
                uint64_t got = 0;
                memcpy(&got, gb.data + i * sizeof(uint64_t), sizeof(uint64_t));
                CHECK(got == i + 1, "growbuf elem intact");
            }
            CHECK(slime_buf_drop(&gb) == SLIME_ALLOC_OK, "growbuf drop");
        }
        CHECK(ca.live_allocs == 0 && ca.live_bytes == 0, "growbuf zero leaks");
    }
}

#define PROV_CAP 16
typedef struct ShadowProv {
    int alive, retired, has_parent;
    uint32_t parent_slot, parent_gen, gen, pin_count;
    uint64_t alloc_id;
    uintptr_t base;
    size_t len;
} ShadowProv;

static int shadow_resolve(const ShadowProv *s, SlimeProvToken tok, SlimePrimStatus *err) {
    if (tok.alloc_id == 0) { *err = SLIME_PRIM_ERR_INVALID_ARG; return 0; }
    if (tok.slot >= PROV_CAP) { *err = SLIME_PRIM_ERR_STALE_PROV; return 0; }
    const ShadowProv *e = &s[tok.slot];
    if (!e->alive || e->retired || e->gen != tok.gen) { *err = SLIME_PRIM_ERR_STALE_PROV; return 0; }
    if (e->alloc_id != tok.alloc_id) { *err = SLIME_PRIM_ERR_ALLOC_MISMATCH; return 0; }
    const ShadowProv *cur = e;
    for (size_t h = 0; cur->has_parent; h++) {
        if (h >= PROV_CAP || cur->parent_slot >= PROV_CAP) { *err = SLIME_PRIM_ERR_STALE_PROV; return 0; }
        const ShadowProv *p = &s[cur->parent_slot];
        if (!p->alive || p->retired || p->gen != cur->parent_gen) { *err = SLIME_PRIM_ERR_STALE_PROV; return 0; }
        cur = p;
    }
    *err = SLIME_PRIM_OK;
    return 1;
}

static int shadow_is_desc(const ShadowProv *s, size_t idx, uint32_t anc_s, uint32_t anc_g) {
    size_t cur = idx;
    for (size_t h = 0; h < PROV_CAP; h++) {
        if (!s[cur].has_parent || s[cur].parent_slot >= PROV_CAP) return 0;
        if (s[cur].parent_slot == anc_s && s[cur].parent_gen == anc_g) return 1;
        const ShadowProv *p = &s[s[cur].parent_slot];
        if (!p->alive || p->retired || p->gen != s[cur].parent_gen) return 0;
        cur = s[cur].parent_slot;
    }
    return 0;
}

static void test_provenance_random_oracle(void) {
    _Alignas(64) uint8_t region[256];
    SlimeProvEntry backing[PROV_CAP];
    SlimeProvTable tbl;
    CHECK_EQ_ST(slime_prim_prov_table_init(&tbl, backing, PROV_CAP), SLIME_PRIM_OK, "prov init");
    ShadowProv shadow[PROV_CAP];
    memset(shadow, 0, sizeof(shadow));
    size_t shadow_live = 0;
    SlimeProvToken hist[64];
    memset(hist, 0, sizeof(hist));
    size_t hist_n = 0;
    uint64_t rng = UINT64_C(0xC01F022123456789);

    for (int step = 0; step < 30000; step++) {
        uint64_t op = rng_next(&rng) % 10;
        if (op <= 1) {
            size_t off = (size_t)(rng_next(&rng) % 64);
            size_t len = (size_t)(rng_next(&rng) % 128);
            size_t align = (size_t)1 << (rng_next(&rng) % 5);
            uint64_t aid = (rng_next(&rng) % 4);
            void *base = region + off;
            SlimeProvToken tok = { 0, 0, 0 };
            SlimePrimStatus got = slime_prim_prov_register(&tbl, base, len, align, slime_prim_alloc_id(aid), &tok);
            SlimePrimStatus exp = SLIME_PRIM_ERR_OOM;
            if (aid == 0) exp = SLIME_PRIM_ERR_INVALID_ARG;
            else if (((uintptr_t)base & (align - 1)) != 0) exp = SLIME_PRIM_ERR_INVALID_ALIGN;
            else {
                for (size_t i = 0; i < PROV_CAP; i++) {
                    if (!shadow[i].alive && !shadow[i].retired) {
                        uint32_t ng = shadow[i].gen == 0 ? 1u : shadow[i].gen;
                        shadow[i].alive = 1; shadow[i].has_parent = 0; shadow[i].gen = ng; shadow[i].pin_count = 0;
                        shadow[i].alloc_id = aid; shadow[i].base = (uintptr_t)base; shadow[i].len = len;
                        shadow_live++; exp = SLIME_PRIM_OK;
                        hist[hist_n++ % 64] = tok;
                        break;
                    }
                }
            }
            CHECK_EQ_ST(got, exp, "fuzz prov register");
        } else if (op <= 3 && hist_n > 0) {
            SlimeProvToken parent = hist[rng_next(&rng) % (hist_n < 64 ? hist_n : 64)];
            size_t off = (size_t)(rng_next(&rng) % 96);
            size_t len = (size_t)(rng_next(&rng) % 96);
            size_t align = (size_t)1 << (rng_next(&rng) % 4);
            SlimeProvToken child = { 0, 0, 0 };
            SlimePrimStatus got = slime_prim_prov_sub(&tbl, parent, off, len, align, &child);
            SlimePrimStatus exp = SLIME_PRIM_OK;
            if (shadow_resolve(shadow, parent, &exp)) {
                ShadowProv *pe = &shadow[parent.slot];
                if (off > pe->len || len > pe->len - off) exp = SLIME_PRIM_ERR_OOB;
                else if (((pe->base + off) & (align - 1)) != 0) exp = SLIME_PRIM_ERR_INVALID_ALIGN;
                else {
                    exp = SLIME_PRIM_ERR_OOM;
                    for (size_t i = 0; i < PROV_CAP; i++) {
                        if (!shadow[i].alive && !shadow[i].retired) {
                            uint32_t ng = shadow[i].gen == 0 ? 1u : shadow[i].gen;
                            shadow[i].alive = 1; shadow[i].has_parent = 1;
                            shadow[i].parent_slot = parent.slot; shadow[i].parent_gen = parent.gen;
                            shadow[i].gen = ng; shadow[i].pin_count = 0;
                            shadow[i].alloc_id = pe->alloc_id; shadow[i].base = pe->base + off; shadow[i].len = len;
                            shadow_live++; exp = SLIME_PRIM_OK;
                            hist[hist_n++ % 64] = child;
                            break;
                        }
                    }
                }
            }
            CHECK_EQ_ST(got, exp, "fuzz prov sub");
        } else if (op == 4 && hist_n > 0) {
            SlimeProvToken tok = hist[rng_next(&rng) % (hist_n < 64 ? hist_n : 64)];
            SlimePrimStatus got = slime_prim_prov_pin(&tbl, tok);
            SlimePrimStatus exp = SLIME_PRIM_OK;
            if (shadow_resolve(shadow, tok, &exp)) {
                ShadowProv *cur = &shadow[tok.slot];
                for (;;) { cur->pin_count++; if (!cur->has_parent) break; cur = &shadow[cur->parent_slot]; }
            }
            CHECK_EQ_ST(got, exp, "fuzz prov pin");
        } else if (op == 5 && hist_n > 0) {
            SlimeProvToken tok = hist[rng_next(&rng) % (hist_n < 64 ? hist_n : 64)];
            SlimePrimStatus got = slime_prim_prov_unpin(&tbl, tok);
            SlimePrimStatus exp = SLIME_PRIM_OK;
            if (shadow_resolve(shadow, tok, &exp)) {
                int ok = 1;
                ShadowProv *cur = &shadow[tok.slot];
                for (;;) { if (cur->pin_count == 0) { ok = 0; break; } if (!cur->has_parent) break; cur = &shadow[cur->parent_slot]; }
                if (!ok) exp = SLIME_PRIM_ERR_INVALID_ARG;
                else {
                    cur = &shadow[tok.slot];
                    for (;;) { cur->pin_count--; if (!cur->has_parent) break; cur = &shadow[cur->parent_slot]; }
                }
            }
            CHECK_EQ_ST(got, exp, "fuzz prov unpin");
        } else if (op == 6 && hist_n > 0) {
            SlimeProvToken tok = hist[rng_next(&rng) % (hist_n < 64 ? hist_n : 64)];
            SlimePrimStatus got = slime_prim_prov_revoke(&tbl, tok);
            SlimePrimStatus exp = SLIME_PRIM_OK;
            if (shadow_resolve(shadow, tok, &exp)) {
                if (shadow[tok.slot].pin_count > 0) exp = SLIME_PRIM_ERR_PINNED;
                else {
                    int mark[PROV_CAP] = { 0 };
                    for (size_t i = 0; i < PROV_CAP; i++) {
                        if (i != tok.slot && shadow[i].alive && shadow_is_desc(shadow, i, tok.slot, tok.gen)) {
                            if (shadow[i].pin_count > 0) exp = SLIME_PRIM_ERR_PINNED;
                            mark[i] = 1;
                        }
                    }
                    if (exp == SLIME_PRIM_OK) {
                        mark[tok.slot] = 1;
                        for (size_t i = 0; i < PROV_CAP; i++) {
                            if (mark[i]) {
                                shadow[i].alive = 0; shadow[i].pin_count = 0; shadow[i].has_parent = 0; shadow_live--;
                                if (shadow[i].gen == UINT32_MAX) shadow[i].retired = 1;
                                else shadow[i].gen++;
                            }
                        }
                    }
                }
            }
            CHECK_EQ_ST(got, exp, "fuzz prov revoke");
        } else if (hist_n > 0) {
            SlimeProvToken tok = hist[rng_next(&rng) % (hist_n < 64 ? hist_n : 64)];
            if ((rng_next(&rng) % 7) == 0) tok.gen ^= 1u;
            size_t off = (size_t)(rng_next(&rng) % 192);
            size_t len = (size_t)(rng_next(&rng) % 64);
            size_t align = (size_t)1 << (rng_next(&rng) % 4);
            uint64_t aid = (rng_next(&rng) % 4);
            int req_unpin = (int)(rng_next(&rng) & 1);
            const void *ptr = region + off;
            SlimePrimStatus got = slime_prim_prov_check(&tbl, tok, ptr, len, align, slime_prim_alloc_id(aid), req_unpin);
            SlimePrimStatus exp = SLIME_PRIM_OK;
            if (aid == 0) exp = SLIME_PRIM_ERR_INVALID_ARG;
            else if (shadow_resolve(shadow, tok, &exp)) {
                const ShadowProv *e = &shadow[tok.slot];
                uintptr_t addr = (uintptr_t)ptr;
                if (e->alloc_id != aid) exp = SLIME_PRIM_ERR_ALLOC_MISMATCH;
                else if ((addr & (align - 1)) != 0) exp = SLIME_PRIM_ERR_INVALID_ALIGN;
                else if (addr < e->base || (size_t)(addr - e->base) > e->len || len > e->len - (size_t)(addr - e->base)) exp = SLIME_PRIM_ERR_OOB;
                else if (req_unpin) {
                    const ShadowProv *cur = e;
                    for (;;) { if (cur->pin_count > 0) { exp = SLIME_PRIM_ERR_PINNED; break; } if (!cur->has_parent) break; cur = &shadow[cur->parent_slot]; }
                }
            }
            CHECK_EQ_ST(got, exp, "fuzz prov check");
        }
        CHECK(tbl.live_count == shadow_live, "live_count matches oracle");
    }
}

typedef struct DmaRaceArgs {
    SlimeDmaDesc *desc;
    SlimeProvTable *tbl;
    uint64_t seq;
    size_t len;
    volatile int *start;
    SlimePrimStatus st;
} DmaRaceArgs;

static void *dma_complete_worker(void *arg) {
    DmaRaceArgs *a = (DmaRaceArgs *)arg;
    while (!__atomic_load_n(a->start, __ATOMIC_ACQUIRE)) {}
    a->st = slime_prim_dma_complete(a->desc, a->tbl, a->seq, a->len);
    return NULL;
}

static void *dma_cancel_worker(void *arg) {
    DmaRaceArgs *a = (DmaRaceArgs *)arg;
    while (!__atomic_load_n(a->start, __ATOMIC_ACQUIRE)) {}
    a->st = slime_prim_dma_cancel(a->desc, a->tbl, a->seq);
    return NULL;
}

static void *dma_submit_worker(void *arg) {
    DmaRaceArgs *a = (DmaRaceArgs *)arg;
    while (!__atomic_load_n(a->start, __ATOMIC_ACQUIRE)) {}
    a->st = slime_prim_dma_submit(a->desc, a->tbl, NULL);
    return NULL;
}

static void test_dma_concurrency_races(void) {
    _Alignas(16) uint8_t buf[64] = { 0 };
    SlimeProvEntry entries[4];
    SlimeProvTable tbl;
    CHECK_EQ_ST(slime_prim_prov_table_init(&tbl, entries, 4), SLIME_PRIM_OK, "dma prov init");
    SlimeProvToken tok;
    CHECK_EQ_ST(slime_prim_prov_register(&tbl, buf, sizeof(buf), 16, slime_prim_alloc_id(11), &tok), SLIME_PRIM_OK, "dma prov reg");
    SlimeDmaDesc desc;

    /* 1,000 concurrent complete vs cancel races */
    for (int iter = 0; iter < 1000; iter++) {
        memset(&desc, 0, sizeof(desc));
        CHECK_EQ_ST(slime_prim_dma_prepare(&desc, &tbl, tok, buf, 32, 16, slime_prim_alloc_id(11), SLIME_DMA_FROM_DEVICE, (uint64_t)(iter + 1)), SLIME_PRIM_OK, "race prepare");
        CHECK_EQ_ST(slime_prim_dma_submit(&desc, &tbl, NULL), SLIME_PRIM_OK, "race submit");
        volatile int start = 0;
        DmaRaceArgs ac = { &desc, &tbl, (uint64_t)(iter + 1), 24, &start, SLIME_PRIM_OK };
        DmaRaceArgs ax = { &desc, &tbl, (uint64_t)(iter + 1), 0, &start, SLIME_PRIM_OK };
        pthread_t tc, tx;
        pthread_create(&tc, NULL, dma_complete_worker, &ac);
        pthread_create(&tx, NULL, dma_cancel_worker, &ax);
        __atomic_store_n(&start, 1, __ATOMIC_RELEASE);
        pthread_join(tc, NULL);
        pthread_join(tx, NULL);
        int wins = (ac.st == SLIME_PRIM_OK ? 1 : 0) + (ax.st == SLIME_PRIM_OK ? 1 : 0);
        CHECK(wins == 1, "exactly one of complete/cancel wins");
        if (ac.st == SLIME_PRIM_OK) {
            CHECK(desc.state == SLIME_DMA_DEVICE_COMPLETE, "winner state COMPLETE");
            CHECK(desc.bytes_transferred == 24, "losing cancel must not clobber bytes_transferred");
        }
        CHECK_EQ_ST(slime_prim_dma_reclaim(&desc, &tbl, NULL), SLIME_PRIM_OK, "race reclaim");
    }

    /* 1,000 concurrent double dma_submit races */
    for (int iter = 0; iter < 1000; iter++) {
        memset(&desc, 0, sizeof(desc));
        CHECK_EQ_ST(slime_prim_dma_prepare(&desc, &tbl, tok, buf, 32, 16, slime_prim_alloc_id(11), SLIME_DMA_TO_DEVICE, (uint64_t)(2000 + iter)), SLIME_PRIM_OK, "dsub prepare");
        volatile int start = 0;
        DmaRaceArgs a1 = { &desc, &tbl, 0, 0, &start, SLIME_PRIM_OK };
        DmaRaceArgs a2 = { &desc, &tbl, 0, 0, &start, SLIME_PRIM_OK };
        pthread_t t1, t2;
        pthread_create(&t1, NULL, dma_submit_worker, &a1);
        pthread_create(&t2, NULL, dma_submit_worker, &a2);
        __atomic_store_n(&start, 1, __ATOMIC_RELEASE);
        pthread_join(t1, NULL);
        pthread_join(t2, NULL);
        int wins = (a1.st == SLIME_PRIM_OK ? 1 : 0) + (a2.st == SLIME_PRIM_OK ? 1 : 0);
        CHECK(wins == 1, "exactly one concurrent dma_submit wins");
        CHECK(desc.prov_pinned == 1, "winning dma_submit keeps prov_pinned == 1");
        CHECK_EQ_ST(slime_prim_dma_cancel(&desc, &tbl, (uint64_t)(2000 + iter)), SLIME_PRIM_OK, "dsub cancel");
        CHECK_EQ_ST(slime_prim_dma_reclaim(&desc, &tbl, NULL), SLIME_PRIM_OK, "dsub reclaim");
    }
    CHECK(entries[tok.slot].pin_count == 0, "pin_count balanced to 0");
    CHECK_EQ_ST(slime_prim_prov_revoke(&tbl, tok), SLIME_PRIM_OK, "final revoke ok");
}

#if defined(_WIN32) && SLIME_PRIM_DEBUG
int main(int argc, char **argv) {
    if (argc == 2) {
        SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX);
        TRAP_PROBE(trap_must_null_sink);
        TRAP_PROBE(trap_bump_null_base);
        TRAP_PROBE(trap_bump_bad_align);
        TRAP_PROBE(trap_bump_cap_overflow);
        TRAP_PROBE(trap_atomic_load_bad_order);
        TRAP_PROBE(trap_atomic_store_bad_order);
        TRAP_PROBE(trap_bf_get_oob);
        TRAP_PROBE(trap_bf_set_overflow_val);
        TRAP_PROBE(trap_mmio_read_oob);
        TRAP_PROBE(trap_mmio_write_null);
        return 98;
    }
#else
int main(void) {
#endif
    test_wrapper_nullable_and_align_parity();
    test_forced_alloc_failures();
    test_provenance_random_oracle();
    test_dma_concurrency_races();
#if SLIME_PRIM_DEBUG
    test_debug_traps();
#endif
    if (g_failures != 0) {
        fprintf(stderr, "c01_review_primitives_adversarial: %d failure(s)\n", g_failures);
        return 1;
    }
    printf("C01_REV_ADV_OK\n");
    return 0;
}
"#;

#[test]
fn c01_review_c_primitives_wrappers_races_sanitizers_and_freestanding() {
    let root = repo_root();
    let rt = root.join("runtime/slime-rt-c");
    let td = TempDir::new("c_adv");
    let src = td.0.join("c01_rev_adv.c");
    fs::write(&src, ADV_C_HARNESS).expect("write adv harness");

    // 1. Debug + ASan + UBSan
    let asan_bin = td.0.join(format!("adv_asan{}", std::env::consts::EXE_SUFFIX));
    let cc = trap_harness::compiler()
        .args([
            "-std=c11",
            "-O1",
            "-g",
            "-DSLIME_PRIM_DEBUG=1",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-pedantic",
            "-fno-omit-frame-pointer",
            "-fsanitize=address,undefined",
            "-fno-sanitize-recover=all",
            "-I",
            rt.to_str().expect("utf-8"),
            rt.join("slime_rt.c").to_str().expect("utf-8"),
            rt.join("slime_primitives.c").to_str().expect("utf-8"),
            src.to_str().expect("utf-8"),
            "-o",
            asan_bin.to_str().expect("utf-8"),
        ])
        .output()
        .expect("compile asan");
    assert!(cc.status.success(), "asan compile failed:\n{}", String::from_utf8_lossy(&cc.stderr));
    let run = Command::new(&asan_bin)
        .env("ASAN_OPTIONS", "detect_leaks=0:abort_on_error=0")
        .env("UBSAN_OPTIONS", "halt_on_error=1:print_stacktrace=1")
        .output()
        .expect("run asan");
    assert!(
        run.status.success(),
        "asan failed:\n{}\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(String::from_utf8_lossy(&run.stdout).contains("C01_REV_ADV_OK"));

    // 2. Release + TSan (1,000+1,000 concurrent DMA races)
    let tsan_bin = td.0.join(format!("adv_tsan{}", std::env::consts::EXE_SUFFIX));
    let cc = trap_harness::compiler()
        .args([
            "-std=c11",
            "-O1",
            "-g",
            "-DSLIME_PRIM_DEBUG=0",
            "-DNDEBUG",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-pedantic",
            "-fno-omit-frame-pointer",
            "-fsanitize=thread",
            "-I",
            rt.to_str().expect("utf-8"),
            rt.join("slime_rt.c").to_str().expect("utf-8"),
            rt.join("slime_primitives.c").to_str().expect("utf-8"),
            src.to_str().expect("utf-8"),
            "-o",
            tsan_bin.to_str().expect("utf-8"),
        ])
        .output()
        .expect("compile tsan");
    assert!(cc.status.success(), "tsan compile failed:\n{}", String::from_utf8_lossy(&cc.stderr));
    let run = Command::new(&tsan_bin)
        .env("TSAN_OPTIONS", "halt_on_error=1:second_deadlock_stack=1")
        .output()
        .expect("run tsan");
    assert!(
        run.status.success(),
        "tsan failed:\n{}\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(String::from_utf8_lossy(&run.stdout).contains("C01_REV_ADV_OK"));

    // 3. Freestanding object check + C++17 wrapper header syntax check
    for unit in ["slime_rt.c", "slime_primitives.c"] {
        let obj = td.0.join(format!("{unit}.o"));
        let cc = Command::new("clang")
            .args([
                "-std=c11",
                "-Os",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-pedantic",
                "-DSLIME_FREESTANDING",
                "-ffreestanding",
                "-I",
                rt.to_str().expect("utf-8"),
                "-c",
                rt.join(unit).to_str().expect("utf-8"),
                "-o",
                obj.to_str().expect("utf-8"),
            ])
            .output()
            .expect("compile freestanding");
        assert!(cc.status.success(), "{unit} freestanding failed:\n{}", String::from_utf8_lossy(&cc.stderr));
        let nm = Command::new("nm")
            .args(["-u", obj.to_str().expect("utf-8")])
            .output()
            .expect("nm -u");
        assert!(
            nm.status.success() && String::from_utf8_lossy(&nm.stdout).trim().is_empty(),
            "{unit} freestanding has undefined symbols:\n{}",
            String::from_utf8_lossy(&nm.stdout)
        );
    }
    let cxx = Command::new("clang++")
        .args([
            "-std=c++17",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-fsyntax-only",
            "-I",
            rt.to_str().expect("utf-8"),
            "-x",
            "c++",
            rt.join("slime_trusted_wrappers.h").to_str().expect("utf-8"),
        ])
        .output()
        .expect("clang++ syntax check");
    assert!(cxx.status.success(), "c++17 check failed:\n{}", String::from_utf8_lossy(&cxx.stderr));
}

#[test]
fn c01_review_audit_trusted_cli_adversarial_scenarios() {
    let root = repo_root();
    let td = TempDir::new("audit_adv");

    // 1. Non-compiling `uses { Fs }` must warn on stderr, set analysis_warning, and NOT hide Fs.
    let broken_fs = td.0.join("broken_fs.slime");
    fs::write(
        &broken_fs,
        "pub fn main() -> bool uses { Fs } {\n    let x: i32 = \"bad\"\n    return Fs.exists(\"foo\")\n}\n",
    )
    .expect("write broken_fs");
    let out = Command::new(slime_bin())
        .current_dir(&root)
        .args(["audit", "--trusted", "--json", broken_fs.to_str().expect("utf-8")])
        .output()
        .expect("audit broken_fs");
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let stderr = String::from_utf8_lossy(&out.stderr);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stderr.contains("fell back to AST scan"), "missing stderr warning: {stderr}");
    assert!(stdout.contains("\"analysis_mode\": \"ast_fallback\""), "{stdout}");
    assert!(stdout.contains("\"analysis_warning\": \""), "{stdout}");
    assert!(stdout.contains("slime_cap_fs_"), "fallback hid Fs: {stdout}");
    assert!(stdout.contains("\"line_counts_source\": \"measured\""), "{stdout}");

    // 2. Dead extern "c" omitted in mir_reachable mode.
    let dead_ext = td.0.join("dead_ext.slime");
    fs::write(
        &dead_ext,
        "@!trusted\nextern \"c\" {\n    pub fn c01_rev_dead(x: i32) -> i32\n}\nfn unused() -> i32 { return c01_rev_dead(1) }\npub fn main() -> i32 { return 42 }\n",
    )
    .expect("write dead_ext");
    let out = Command::new(slime_bin())
        .current_dir(&root)
        .args(["audit", "--trusted", "--json", dead_ext.to_str().expect("utf-8")])
        .output()
        .expect("audit dead_ext");
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("\"analysis_mode\": \"mir_reachable\""), "{stdout}");
    assert!(!stdout.contains("c01_rev_dead"), "dead extern leaked: {stdout}");

    // 3. Comments/strings mentioning extern "c" / @!trusted produce zero false positives.
    let comments = td.0.join("comments.slime");
    fs::write(
        &comments,
        "// @!trusted\n// extern \"c\" { pub fn fake_comment_sym() -> i32 }\npub fn main() -> usize {\n    let s = \"extern \\\"c\\\" { pub fn fake_str_sym() -> i32 }\";\n    return s.len()\n}\n",
    )
    .expect("write comments");
    let out = Command::new(slime_bin())
        .current_dir(&root)
        .args(["audit", "--trusted", "--json", comments.to_str().expect("utf-8")])
        .output()
        .expect("audit comments");
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(!stdout.contains("fake_comment_sym"), "{stdout}");
    assert!(!stdout.contains("fake_str_sym"), "{stdout}");

    // 4. Standalone file with tests excludes __test_* entry points.
    let wraps = root.join("runtime/slime-rt-c/slime_trusted_wrappers.slime");
    let out = Command::new(slime_bin())
        .current_dir(&root)
        .args(["audit", "--trusted", "--json", wraps.to_str().expect("utf-8")])
        .output()
        .expect("audit wrappers");
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(!stdout.contains("__test_0_generated_wrapper_checks"), "{stdout}");

    // 5. Determinism on ok.slime + error on bad flags / missing target.
    let ok = root.join("crates/slime-cli/tests/golden/commands/audit/fixtures/ok.slime");
    let a = Command::new(slime_bin())
        .current_dir(&root)
        .args(["audit", "--trusted", "--json", ok.to_str().expect("utf-8")])
        .output()
        .expect("audit ok 1");
    let b = Command::new(slime_bin())
        .current_dir(&root)
        .args(["audit", "--trusted", "--json", ok.to_str().expect("utf-8")])
        .output()
        .expect("audit ok 2");
    assert!(a.status.success() && b.status.success());
    assert_eq!(a.stdout, b.stdout, "audit --trusted must be deterministic");

    let bad_flag = Command::new(slime_bin())
        .args(["audit", "--trusted", "--bogus"])
        .output()
        .expect("bad flag");
    assert!(!bad_flag.status.success());
    let missing = Command::new(slime_bin())
        .args(["audit", "--trusted", td.0.join("nope.slime").to_str().expect("utf-8")])
        .output()
        .expect("missing file");
    assert!(!missing.status.success());
}
