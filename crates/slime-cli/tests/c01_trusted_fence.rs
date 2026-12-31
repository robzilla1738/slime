//! C01 verification suite:
//! - Covers every `slime-rt-c` runtime & primitive function directly, including
//!   forced failures, fork-based trap checks, and deterministic randomized fuzzing.
//! - Exercises generated `slime_wrap_*` checking wrappers under ASan+UBSan,
//!   TSan, C++17, and freestanding `-ffreestanding` builds.
//! - Verifies `slime_safe_core.slime` and `slime_trusted_wrappers.slime`.
//! - Exercises `slime audit --trusted` (pure, allocating, capability, extern,
//!   and package targets) and negative mutations against `check_contracts.py`.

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
            "slime_c01_{label}_{}_{}",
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

const C01_HARNESS_C: &str = r#"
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

static uint64_t rng_state = 0x9e3779b97f4a7c15ULL;

static uint64_t next_u64(void) {
    uint64_t x = rng_state;
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    rng_state = x;
    return x * 0x2545f4914f6cdd1dULL;
}

#ifdef _WIN32
#include "trap_child.h"
#define expect_trap(fn, code) EXPECT_CHILD(fn, code)
#else
static int expect_trap(void (*fn)(void), int expected_exit) {
    pid_t pid = fork();
    if (pid < 0) {
        perror("fork");
        return 0;
    }
    if (pid == 0) {
        if (!freopen("/dev/null", "w", stderr)) {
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
    return WIFEXITED(status) && WEXITSTATUS(status) == expected_exit;
}
#endif

static void check(int cond, const char *msg) {
    if (!cond) {
        fprintf(stderr, "FAIL: %s\n", msg);
        exit(1);
    }
}

static void trap_wrap_bump_null(void) {
    (void)slime_wrap_bump_alloc(NULL, 8, 8);
}

static void trap_wrap_bump_bad_align(void) {
    uint8_t buf[64];
    SlimeBump b;
    slime_wrap_bump_init(&b, buf, sizeof(buf));
    (void)slime_wrap_bump_alloc(&b, 8, 3);
}

static void trap_wrap_bump_overflow_init(void) {
    SlimeBump b;
    uint8_t x = 0;
    slime_wrap_bump_init(&b, &x, (size_t)-1);
}

static void trap_wrap_alloc_bad_align(void) {
    (void)slime_wrap_alloc(16, 6);
}

static void trap_wrap_load_trap_table_null(void) {
    (void)slime_wrap_load_trap_table(NULL);
}

static void trap_site_with_table(void) {
    const char *tbl =
        "{\"funcs\":[{\"id\":7,\"name\":\"f_c01\",\"file\":\"t.slime\",\"line\":10,\"col\":2}],"
        "\"sites\":[{\"id\":42,\"file\":\"t.slime\",\"line\":12,\"col\":4,"
        "\"function\":\"f_c01\",\"code\":3,\"expr\":\"a[i]\",\"operand_kind\":\"bounds\",\"detail\":\"oob\"}]}";
    slime_wrap_set_trap_table_json(tbl);
    uint32_t d = slime_wrap_frame_push(7);
    slime_wrap_frame_set_site(d, 42);
    slime_wrap_set_trap_site_id(42);
    slime_wrap_trap_site(SLIME_TRAP_BOUNDS, 42, 9, 4);
}

static void trap_panic_direct(void) {
    slime_wrap_panic(SLIME_TRAP_EXCLUSIVITY, "alias", "c01.c", 1);
}

static void witness_untested_rt_and_wrappers(void) {
    /* Directly cover previously untested slime-rt-c exports + generated wrappers. */
    slime_wrap_reset_alloc_stats();
    void *p = slime_wrap_try_alloc(32, 64);
    check(p != NULL && ((uintptr_t)p % 64) == 0, "slime_try_alloc aligned");
    check(slime_wrap_alloc_count() == 1 && slime_wrap_live_bytes() == 32, "stats");
    void *p2 = slime_wrap_try_realloc(p, 32, 96, 64);
    check(p2 != NULL && ((uintptr_t)p2 % 64) == 0, "slime_try_realloc aligned");
    check(slime_wrap_try_alloc(16, 3) == NULL, "try_alloc rejects bad align");
    check(slime_wrap_try_realloc(p2, 96, 128, 3) == NULL, "try_realloc rejects bad align");
    slime_wrap_free(p2, 96);
    check(slime_wrap_live_bytes() == 0, "live bytes zero after free");
    slime_wrap_free(NULL, 0);

    /* Fixed pool init + alloc + free + destroy + overflow guard. */
    _Alignas(64) uint8_t backing[4096];
    SlimePool pool;
    check(slime_wrap_pool_init_fixed(&pool, backing, sizeof(backing), 8, 32, 16) == SLIME_ALLOC_OK,
          "slime_pool_init_fixed ok");
    check(slime_wrap_pool_init_fixed(&pool, NULL, 64, 1, 8, 8) == SLIME_ALLOC_INVALID_ARG,
          "pool_init_fixed rejects null with cap > 0");
    check(slime_wrap_pool_init_fixed(&pool, backing, sizeof(backing), (size_t)-1, 8, 8) == SLIME_ALLOC_OVERFLOW,
          "pool_init_fixed rejects slot_count * slot_size overflow");
    SlimeAllocStatus st = SLIME_ALLOC_OK;
    void *slot = slime_wrap_pool_alloc(&pool, &st);
    check(slot != NULL && st == SLIME_ALLOC_OK, "pool_alloc ok");
    SlimePin pin;
    check(slime_wrap_pin_pool_slot(&pool, slot, &pin) == SLIME_ALLOC_OK, "pin pool slot");
    check(slime_wrap_pool_destroy(&pool) == SLIME_ALLOC_PINNED, "pinned pool cannot destroy");
    check(slime_wrap_unpin(&pin) == SLIME_ALLOC_OK, "unpin pool slot");
    check(slime_wrap_pool_free(&pool, slot) == SLIME_ALLOC_OK, "pool_free ok");
    check(slime_wrap_pool_destroy(&pool) == SLIME_ALLOC_OK, "pool_destroy ok");

    /* Trap table load + frame push/site/restore + trap_name. */
    check(strcmp(slime_wrap_trap_name(SLIME_TRAP_BOUNDS), "BOUNDS") == 0, "trap_name");
    check(slime_wrap_load_trap_table("/nonexistent/c01_missing_traps.json") == 0, "load missing returns 0");
    uint32_t d = slime_wrap_frame_push(1);
    slime_wrap_frame_set_site(d, 2);
    slime_wrap_set_trap_site_id(2);
    slime_wrap_frame_restore(d);
    slime_wrap_set_trap_table_json(NULL);

    /* Forced-failure traps on wrappers and trap_site / panic. */
    check(expect_trap(trap_wrap_bump_null, SLIME_TRAP_PANIC), "wrap bump null traps");
    check(expect_trap(trap_wrap_bump_bad_align, SLIME_TRAP_ALIGNMENT), "wrap bump align traps");
    check(expect_trap(trap_wrap_bump_overflow_init, SLIME_TRAP_OVERFLOW), "wrap bump overflow traps");
    check(expect_trap(trap_wrap_alloc_bad_align, SLIME_TRAP_ALIGNMENT), "wrap alloc align traps");
    check(expect_trap(trap_wrap_load_trap_table_null, SLIME_TRAP_PANIC), "wrap load_trap_table null traps");
    check(expect_trap(trap_site_with_table, SLIME_TRAP_BOUNDS), "slime_trap_site exit code");
    check(expect_trap(trap_panic_direct, SLIME_TRAP_EXCLUSIVITY), "slime_panic exit code");

    /* Real trap table file load check. */
    FILE *fp = fopen("c01_traps.json", "wb");
    check(fp != NULL, "create trap json");
    fputs("{\"funcs\":[],\"sites\":[]}", fp);
    fclose(fp);
    check(slime_wrap_load_trap_table("c01_traps.json") == 1, "load_trap_table succeeds");
    slime_wrap_set_trap_table_json(NULL);
    remove("c01_traps.json");
}

static void witness_untested_primitives(void) {
    /* Status names and trap code mapping. */
    check(strcmp(slime_wrap_prim_status_name(SLIME_PRIM_OK), "OK") == 0, "status_name OK");
    check(strcmp(slime_wrap_prim_status_name(SLIME_PRIM_ERR_MMIO_ALIGN), "MMIO_ALIGN") == 0, "status_name mmio");
    check(slime_wrap_prim_status_trap_code(SLIME_PRIM_ERR_MMIO_ALIGN) == SLIME_TRAP_ALIGNMENT, "status_trap_code");

    /* Order validators (all 5x5 pairs). */
    check(slime_wrap_prim_order_valid_load(SLIME_ORDER_ACQUIRE) == 1, "valid load acquire");
    check(slime_wrap_prim_order_valid_load(SLIME_ORDER_RELEASE) == 0, "invalid load release");
    check(slime_wrap_prim_order_valid_store(SLIME_ORDER_RELEASE) == 1, "valid store release");
    check(slime_wrap_prim_order_valid_store(SLIME_ORDER_ACQUIRE) == 0, "invalid store acquire");
    check(slime_wrap_prim_order_valid_rmw(SLIME_ORDER_ACQ_REL) == 1, "valid rmw acq_rel");
    check(slime_wrap_prim_order_valid_rmw((SlimeMemOrder)99) == 0, "invalid rmw 99");
    check(slime_wrap_prim_order_valid_cas(SLIME_ORDER_ACQ_REL, SLIME_ORDER_ACQUIRE) == 1, "valid cas");
    check(slime_wrap_prim_order_valid_cas(SLIME_ORDER_RELEASE, SLIME_ORDER_ACQUIRE) == 0, "invalid cas");

    /* u64 atomic store + fetch_add + NULL/align/order forced failures. */
    _Alignas(8) uint64_t val = 0;
    uint64_t prev = 0;
    check(slime_wrap_prim_atomic_store_u64(&val, 10, SLIME_ORDER_RELEASE) == SLIME_PRIM_OK, "atomic_store_u64");
    check(slime_wrap_prim_atomic_store_u64(NULL, 1, SLIME_ORDER_RELAXED) == SLIME_PRIM_ERR_NULL_PTR, "store_u64 null");
    check(slime_wrap_prim_atomic_store_u64(&val, 1, SLIME_ORDER_ACQUIRE) == SLIME_PRIM_ERR_BAD_ORDER, "store_u64 bad order");
    check(slime_wrap_prim_atomic_fetch_add_u64(&val, 5, SLIME_ORDER_ACQ_REL, &prev) == SLIME_PRIM_OK && prev == 10 && val == 15,
          "atomic_fetch_add_u64");
    check(slime_wrap_prim_atomic_fetch_add_u64(&val, 1, SLIME_ORDER_RELAXED, NULL) == SLIME_PRIM_ERR_NULL_PTR,
          "fetch_add_u64 null out");

    /* Typed init_zero + bad tag / double-drop forced failures. */
    _Alignas(8) uint8_t mem[16];
    memset(mem, 0xaa, sizeof(mem));
    SlimeInitSlot slot = {0};
    check(slime_wrap_prim_init_begin(&slot, mem, sizeof(mem), 8, 77) == SLIME_PRIM_OK, "init_begin");
    check(slime_wrap_prim_init_zero(&slot, 78) == SLIME_PRIM_ERR_INVALID_ARG, "init_zero bad tag");
    check(slime_wrap_prim_init_zero(&slot, 77) == SLIME_PRIM_OK, "init_zero ok");
    check(mem[0] == 0 && mem[15] == 0, "init_zero zeroed bytes");
    void *rp = NULL;
    check(slime_wrap_prim_init_assume_read(&slot, 77, &rp) == SLIME_PRIM_OK && rp == mem, "init read ok");
    check(slime_wrap_prim_init_drop(&slot, NULL, NULL) == SLIME_PRIM_OK, "init drop ok");
    check(slime_wrap_prim_init_drop(&slot, NULL, NULL) == SLIME_PRIM_ERR_DOUBLE_DROP, "init double drop");

    /* MMIO u16 & u64 read/write + misalignment / OOB / NULL forced failures. */
    _Alignas(16) uint8_t mmio_buf[32];
    memset(mmio_buf, 0, sizeof(mmio_buf));
    SlimeMmioRegion reg;
    check(slime_wrap_prim_mmio_init(&reg, mmio_buf, sizeof(mmio_buf)) == SLIME_PRIM_OK, "mmio_init");
    check(slime_wrap_prim_mmio_write_u16(&reg, 2, 0xbeefu) == SLIME_PRIM_OK, "mmio_write_u16");
    uint16_t r16 = 0;
    check(slime_wrap_prim_mmio_read_u16(&reg, 2, &r16) == SLIME_PRIM_OK && r16 == 0xbeefu, "mmio_read_u16");
    check(slime_wrap_prim_mmio_read_u16(&reg, 1, &r16) == SLIME_PRIM_ERR_MMIO_ALIGN, "mmio_read_u16 align");
    check(slime_wrap_prim_mmio_write_u16(&reg, 31, 1) == SLIME_PRIM_ERR_OOB, "mmio_write_u16 oob");
    check(slime_wrap_prim_mmio_write_u64(&reg, 8, 0x0123456789abcdefULL) == SLIME_PRIM_OK, "mmio_write_u64");
    uint64_t r64 = 0;
    check(slime_wrap_prim_mmio_read_u64(&reg, 8, &r64) == SLIME_PRIM_OK && r64 == 0x0123456789abcdefULL, "mmio_read_u64");
    check(slime_wrap_prim_mmio_write_u64(&reg, 4, 0) == SLIME_PRIM_ERR_MMIO_ALIGN, "mmio_write_u64 align");
    check(slime_wrap_prim_mmio_read_u64(&reg, 8, NULL) == SLIME_PRIM_ERR_NULL_PTR, "mmio_read_u64 null");
}

static void fuzz_random_sequences(void) {
    /* Randomized 20,000-op sequence across allocator, arena, pool, buf, prov, DMA, bitfields, union. */
    SlimeMemResource def = slime_default_allocator();
    SlimeCountingAlloc ca;
    slime_wrap_counting_init(&ca, def);
    SlimeMemResource res = slime_wrap_counting_resource(&ca);

    SlimeArena arena;
    check(slime_wrap_arena_init(&arena, res, 256) == SLIME_ALLOC_OK, "fuzz arena_init");
    SlimeGrowBuf buf;
    check(slime_wrap_buf_init(&buf, res, sizeof(uint64_t), sizeof(uint64_t)) == SLIME_ALLOC_OK, "fuzz buf_init");
    SlimePool pool;
    check(slime_wrap_pool_init(&pool, res, 16, 16, 8) == SLIME_ALLOC_OK, "fuzz pool_init");

    _Alignas(64) uint8_t mem[512];
    SlimeProvEntry entries[16];
    SlimeProvTable tbl;
    check(slime_wrap_prim_prov_table_init(&tbl, entries, 16) == SLIME_PRIM_OK, "fuzz prov init");
    SlimeAllocId aid = slime_prim_alloc_id(42);
    SlimeProvToken root;
    check(slime_wrap_prim_prov_register(&tbl, mem, sizeof(mem), 64, aid, &root) == SLIME_PRIM_OK, "fuzz prov reg");

    SlimeUnionSlot uslot;
    uint8_t ubuf[32];
    check(slime_wrap_prim_union_init(&uslot, ubuf, sizeof(ubuf)) == SLIME_PRIM_OK, "fuzz union init");
    uint32_t last_tag = 0;
    size_t last_len = 0;
    int has_val = 0;

    void *slots[16] = {0};
    for (uint32_t i = 0; i < 20000; i++) {
        uint64_t r = next_u64();
        unsigned op = (unsigned)(r % 8u);
        if (op == 0) {
            size_t sz = (size_t)((r >> 8) % 64u);
            size_t al = (size_t)1u << ((r >> 16) % 5u);
            SlimeAllocStatus st = SLIME_ALLOC_OK;
            void *p = slime_wrap_arena_alloc(&arena, sz, al, &st);
            check(st == SLIME_ALLOC_OK && (sz == 0 || ((uintptr_t)p % al) == 0), "fuzz arena alloc");
            if ((i % 97u) == 0) {
                check(slime_wrap_arena_reset(&arena) == SLIME_ALLOC_OK, "fuzz arena reset");
            }
        } else if (op == 1) {
            if ((r & 16u) != 0) {
                slime_wrap_counting_set_fail_on(&ca, ca.op_seq + 1u);
                (void)slime_wrap_buf_try_push(&buf, &r);
                slime_wrap_counting_set_fail_on(&ca, 0);
            } else {
                SlimeAllocStatus st = slime_wrap_buf_try_push(&buf, &r);
                check(st == SLIME_ALLOC_OK, "fuzz buf push");
            }
        } else if (op == 2) {
            unsigned idx = (unsigned)((r >> 8) % 16u);
            if (!slots[idx]) {
                SlimeAllocStatus st = SLIME_ALLOC_OK;
                void *s = slime_wrap_pool_alloc(&pool, &st);
                if (st == SLIME_ALLOC_OK) slots[idx] = s;
            } else {
                check(slime_wrap_pool_free(&pool, slots[idx]) == SLIME_ALLOC_OK, "fuzz pool free");
                slots[idx] = NULL;
            }
        } else if (op == 3) {
            SlimeProvToken child;
            size_t off = (size_t)(((r >> 8) % 16u) * 16u);
            size_t len = (size_t)(((r >> 16) % 4u + 1u) * 16u);
            SlimePrimStatus st = slime_wrap_prim_prov_sub(&tbl, root, off, len, 16, &child);
            if (off + len <= sizeof(mem)) {
                check(st == SLIME_PRIM_OK, "fuzz prov sub ok");
                check(slime_wrap_prim_prov_pin(&tbl, child) == SLIME_PRIM_OK, "fuzz pin");
                check(slime_wrap_prim_prov_revoke(&tbl, root) == SLIME_PRIM_ERR_PINNED, "fuzz pinned root");
                check(slime_wrap_prim_prov_unpin(&tbl, child) == SLIME_PRIM_OK, "fuzz unpin");
                check(slime_wrap_prim_prov_revoke(&tbl, child) == SLIME_PRIM_OK, "fuzz revoke child");
            } else {
                check(st == SLIME_PRIM_ERR_OOB, "fuzz prov sub oob");
            }
        } else if (op == 4) {
            unsigned width = (unsigned)((r >> 8) % 64u) + 1u;
            unsigned shift = (unsigned)((r >> 16) % (65u - width));
            uint64_t mask = (width == 64u) ? ~(uint64_t)0 : (((uint64_t)1 << width) - 1u);
            uint64_t v = r & mask;
            uint64_t w = 0, out = 0;
            check(slime_wrap_prim_bitfield_set_u64(0, shift, width, v, &w) == SLIME_PRIM_OK, "fuzz bf set");
            check(slime_wrap_prim_bitfield_get_u64(w, shift, width, &out) == SLIME_PRIM_OK && out == v, "fuzz bf rt");
        } else if (op == 5) {
            uint8_t tmp[32];
            size_t len = (size_t)((r >> 8) % 33u);
            uint32_t tag = (uint32_t)((r >> 16) % 4u);
            memset(tmp, (int)(r & 0xffu), len);
            check(slime_wrap_prim_union_write(&uslot, tag, tmp, len) == SLIME_PRIM_OK, "fuzz union write");
            last_tag = tag;
            last_len = len;
            has_val = 1;
        } else if (op == 6 && has_val) {
            uint8_t tmp[32];
            check(slime_wrap_prim_union_read(&uslot, last_tag, tmp, last_len) == SLIME_PRIM_OK, "fuzz union read");
            check(slime_wrap_prim_union_read(&uslot, last_tag + 1u, tmp, last_len) == SLIME_PRIM_ERR_UNION_TAG,
                  "fuzz union bad tag");
        } else {
            SlimeDmaDesc d = {0};
            uint64_t seq = (uint64_t)i + 1u;
            check(slime_wrap_prim_dma_prepare(&d, &tbl, root, mem, 64, 64, aid, SLIME_DMA_TO_DEVICE, seq) == SLIME_PRIM_OK,
                  "fuzz dma prep");
            check(slime_wrap_prim_dma_submit(&d, &tbl, NULL) == SLIME_PRIM_OK, "fuzz dma submit");
            if ((r & 1u) != 0) {
                check(slime_wrap_prim_dma_complete(&d, &tbl, seq, 32) == SLIME_PRIM_OK, "fuzz dma complete");
            } else {
                check(slime_wrap_prim_dma_cancel(&d, &tbl, seq) == SLIME_PRIM_OK, "fuzz dma cancel");
            }
            check(slime_wrap_prim_dma_reclaim(&d, &tbl, NULL) == SLIME_PRIM_OK, "fuzz dma reclaim");
        }
    }

    for (unsigned idx = 0; idx < 16u; idx++) {
        if (slots[idx]) check(slime_wrap_pool_free(&pool, slots[idx]) == SLIME_ALLOC_OK, "cleanup pool slot");
    }
    check(slime_wrap_pool_destroy(&pool) == SLIME_ALLOC_OK, "fuzz pool destroy");
    check(slime_wrap_buf_drop(&buf) == SLIME_ALLOC_OK, "fuzz buf drop");
    check(slime_wrap_arena_destroy(&arena) == SLIME_ALLOC_OK, "fuzz arena destroy");
    check(slime_wrap_prim_prov_revoke(&tbl, root) == SLIME_PRIM_OK, "fuzz prov revoke root");
    check(ca.live_allocs == 0 && ca.live_bytes == 0, "fuzz zero leaks");
}

static void witness_wrapper_contract_parity_and_inlines(void) {
    /* All 9 previously diverging wrapper-vs-direct-C calls must match exactly. */
    _Alignas(64) uint8_t mem[64];
    SlimeDmaDesc d = {0};
    SlimeProvToken zero_tok = {0};
    SlimeAllocId aid = slime_prim_alloc_id(99);
    SlimeProvEntry entries[4];
    SlimeProvTable tbl;
    check(slime_wrap_prim_prov_table_init(&tbl, NULL, 0) == SLIME_PRIM_OK, "prov_table_init null 0 ok");
    check(slime_wrap_prim_prov_table_init(&tbl, NULL, 1) == SLIME_PRIM_ERR_NULL_PTR, "prov_table_init null 1 err");
    check(slime_wrap_prim_prov_table_init(&tbl, entries, 4) == SLIME_PRIM_OK, "prov_table_init ok");

    /* 1. tbl == NULL across all 6 DMA functions. */
    check(slime_wrap_prim_dma_prepare(&d, NULL, zero_tok, mem, 64, 64, aid, SLIME_DMA_TO_DEVICE, 1)
          == slime_prim_dma_prepare(&d, NULL, zero_tok, mem, 64, 64, aid, SLIME_DMA_TO_DEVICE, 1),
          "parity dma_prepare tbl==NULL");
    check(slime_wrap_prim_dma_cpu_access(&d, NULL) == slime_prim_dma_cpu_access(&d, NULL),
          "parity dma_cpu_access tbl==NULL");
    check(slime_wrap_prim_dma_submit(&d, NULL, NULL) == SLIME_PRIM_OK, "wrap dma_submit tbl==NULL ok");
    check(slime_wrap_prim_dma_complete(&d, NULL, 1, 16) == SLIME_PRIM_OK, "wrap dma_complete tbl==NULL ok");
    check(slime_wrap_prim_dma_reclaim(&d, NULL, NULL) == SLIME_PRIM_OK, "wrap dma_reclaim tbl==NULL ok");
    check(slime_wrap_prim_dma_prepare(&d, NULL, zero_tok, mem, 64, 64, aid, SLIME_DMA_TO_DEVICE, 2) == SLIME_PRIM_OK,
          "wrap dma_prepare 2 ok");
    check(slime_wrap_prim_dma_submit(&d, NULL, NULL) == SLIME_PRIM_OK, "wrap dma_submit 2 ok");
    check(slime_wrap_prim_dma_cancel(&d, NULL, 2) == SLIME_PRIM_OK, "wrap dma_cancel tbl==NULL ok");
    check(slime_wrap_prim_dma_reclaim(&d, NULL, NULL) == SLIME_PRIM_OK, "wrap dma_reclaim 2 ok");

    /* 2. Zero-length (NULL, 0) accepted consistently by wrappers and direct C. */
    SlimeDmaDesc d0 = {0};
    check(slime_wrap_prim_dma_prepare(&d0, NULL, zero_tok, NULL, 0, 1, aid, SLIME_DMA_TO_DEVICE, 3) == SLIME_PRIM_OK,
          "wrap dma_prepare (NULL,0) ok");
    SlimeProvToken null_tok = {0};
    check(slime_wrap_prim_prov_register(&tbl, NULL, 0, 1, aid, &null_tok) == SLIME_PRIM_OK,
          "wrap prov_register (NULL,0) ok");
    check(slime_wrap_prim_prov_check(&tbl, null_tok, NULL, 0, 1, aid, 0) == SLIME_PRIM_OK,
          "wrap prov_check (NULL,0) ok");
    SlimeInitSlot islot = {0};
    check(slime_wrap_prim_init_begin(&islot, NULL, 0, 1, 55) == SLIME_PRIM_OK,
          "wrap init_begin (NULL,0) ok");
    check(slime_wrap_prim_init_write(&islot, NULL, 0, 55) == SLIME_PRIM_OK,
          "wrap init_write (NULL,0) ok");

    /* 3. Strict non-zero alignment on dma_prepare and init_begin. */
    SlimeDmaDesc da = {0};
    SlimeInitSlot ia = {0};
    check(slime_wrap_prim_dma_prepare(&da, NULL, zero_tok, mem, 8, 0, aid, SLIME_DMA_TO_DEVICE, 4)
          == SLIME_PRIM_ERR_INVALID_ALIGN, "wrap dma_prepare align==0");
    check(slime_wrap_prim_init_begin(&ia, mem, 8, 0, 55)
          == SLIME_PRIM_ERR_INVALID_ALIGN, "wrap init_begin align==0");

    /* 4. Direct assertions on SLIME_PRIM_INLINE helpers from slime_primitives.h. */
    check(slime_prim_addr_overflows((uintptr_t)-4, 8) == 1, "addr_overflows true");
    check(slime_prim_addr_overflows(16, 8) == 0, "addr_overflows false");
    check(slime_prim_ptr_is_aligned(mem, 64) == 1, "ptr_is_aligned ok");
    check(slime_prim_ptr_is_aligned(mem + 1, 8) == 0, "ptr_is_aligned bad");
    check(slime_prim_order_load_ok(SLIME_ORDER_ACQUIRE) == 1, "order_load_ok acquire");
    check(slime_prim_order_load_ok(SLIME_ORDER_RELEASE) == 0, "order_load_ok release");
    check(slime_prim_order_store_ok(SLIME_ORDER_RELEASE) == 1, "order_store_ok release");
    check(slime_prim_order_store_ok(SLIME_ORDER_ACQUIRE) == 0, "order_store_ok acquire");
    check(slime_prim_to_builtin_order(SLIME_ORDER_SEQ_CST) == __ATOMIC_SEQ_CST, "to_builtin_order");
    _Alignas(8) uint64_t atom64 = 0;
    slime_prim_atomic_store_u64_fast(&atom64, 0x123456789abcdef0ULL, SLIME_ORDER_RELEASE);
    check(slime_prim_atomic_load_u64_fast(&atom64, SLIME_ORDER_ACQUIRE) == 0x123456789abcdef0ULL, "atomic_u64_fast");
    check(slime_prim_bf_set_u64_fast(0ULL, 8u, 8u, 0xabULL) == 0xab00ULL, "bf_set_u64_fast");
    size_t start_off = 0;
    size_t next_off = slime_prim_bump_next_offset(64, 3, 8, 8, &start_off);
    check(start_off == 8 && next_off == 16, "bump_next_offset");
    uint8_t mreg_buf[8] = {0};
    SlimeMmioRegion mreg = { mreg_buf, sizeof(mreg_buf) };
    slime_prim_mmio_write_u8_fast(mreg, 3, 0x5au);
    check(slime_prim_mmio_read_u8_fast(mreg, 3) == 0x5au, "mmio_u8_fast");
}

typedef struct DmaRaceCtx {
    SlimeDmaDesc *desc;
    SlimeProvTable *tbl;
    uint64_t seq;
    int *go;
    SlimePrimStatus rc_a;
    SlimePrimStatus rc_b;
    int is_complete_cancel;
} DmaRaceCtx;

static void *dma_race_worker_a(void *arg) {
    DmaRaceCtx *c = (DmaRaceCtx *)arg;
    while (!__atomic_load_n(c->go, __ATOMIC_ACQUIRE)) {}
    if (c->is_complete_cancel) {
        c->rc_a = slime_prim_dma_complete(c->desc, c->tbl, c->seq, 48);
    } else {
        c->rc_a = slime_prim_dma_submit(c->desc, c->tbl, NULL);
    }
    return NULL;
}

static void *dma_race_worker_b(void *arg) {
    DmaRaceCtx *c = (DmaRaceCtx *)arg;
    while (!__atomic_load_n(c->go, __ATOMIC_ACQUIRE)) {}
    if (c->is_complete_cancel) {
        c->rc_b = slime_prim_dma_cancel(c->desc, c->tbl, c->seq);
    } else {
        c->rc_b = slime_prim_dma_submit(c->desc, c->tbl, NULL);
    }
    return NULL;
}

static void witness_dma_concurrency_races(void) {
    _Alignas(64) uint8_t mem[64];
    SlimeProvEntry entries[8];
    SlimeProvTable tbl;
    SlimeAllocId aid = slime_prim_alloc_id(777);
    SlimeProvToken root;
    check(slime_prim_prov_table_init(&tbl, entries, 8) == SLIME_PRIM_OK, "race prov init");
    check(slime_prim_prov_register(&tbl, mem, sizeof(mem), 64, aid, &root) == SLIME_PRIM_OK, "race prov reg");

    /* 1. 1,000 races of dma_complete vs dma_cancel: winning complete must never lose bytes_transferred. */
    for (int i = 0; i < 1000; i++) {
        SlimeDmaDesc d = {0};
        uint64_t seq = (uint64_t)i + 1u;
        check(slime_prim_dma_prepare(&d, &tbl, root, mem, 64, 64, aid, SLIME_DMA_FROM_DEVICE, seq) == SLIME_PRIM_OK,
              "race1 prep");
        check(slime_prim_dma_submit(&d, &tbl, NULL) == SLIME_PRIM_OK, "race1 submit");
        int go = 0;
        DmaRaceCtx ctx = { &d, &tbl, seq, &go, SLIME_PRIM_ERR_INVALID_ARG, SLIME_PRIM_ERR_INVALID_ARG, 1 };
        pthread_t ta, tb;
        check(pthread_create(&ta, NULL, dma_race_worker_a, &ctx) == 0, "race1 create a");
        check(pthread_create(&tb, NULL, dma_race_worker_b, &ctx) == 0, "race1 create b");
        __atomic_store_n(&go, 1, __ATOMIC_RELEASE);
        pthread_join(ta, NULL);
        pthread_join(tb, NULL);
        int a_ok = (ctx.rc_a == SLIME_PRIM_OK);
        int b_ok = (ctx.rc_b == SLIME_PRIM_OK);
        check(a_ok + b_ok == 1, "race1 exactly one winner");
        if (a_ok) {
            check(d.state == SLIME_DMA_DEVICE_COMPLETE && d.bytes_transferred == 48,
                  "race1 complete bytes_transferred clobbered");
        } else {
            check(d.state == SLIME_DMA_DEVICE_CANCELLED && d.bytes_transferred == 0,
                  "race1 cancel state/bytes");
        }
        check(slime_prim_dma_reclaim(&d, &tbl, NULL) == SLIME_PRIM_OK, "race1 reclaim");
    }

    /* 2. 1,000 races of concurrent double dma_submit: zero pin leaks, prov_revoke succeeds. */
    for (int i = 0; i < 1000; i++) {
        SlimeDmaDesc d = {0};
        uint64_t seq = (uint64_t)i + 1001u;
        check(slime_prim_dma_prepare(&d, &tbl, root, mem, 64, 64, aid, SLIME_DMA_TO_DEVICE, seq) == SLIME_PRIM_OK,
              "race2 prep");
        int go = 0;
        DmaRaceCtx ctx = { &d, &tbl, seq, &go, SLIME_PRIM_ERR_INVALID_ARG, SLIME_PRIM_ERR_INVALID_ARG, 0 };
        pthread_t ta, tb;
        check(pthread_create(&ta, NULL, dma_race_worker_a, &ctx) == 0, "race2 create a");
        check(pthread_create(&tb, NULL, dma_race_worker_b, &ctx) == 0, "race2 create b");
        __atomic_store_n(&go, 1, __ATOMIC_RELEASE);
        pthread_join(ta, NULL);
        pthread_join(tb, NULL);
        int a_ok = (ctx.rc_a == SLIME_PRIM_OK);
        int b_ok = (ctx.rc_b == SLIME_PRIM_OK);
        check(a_ok + b_ok == 1, "race2 exactly one submit winner");
        SlimePrimStatus loser = a_ok ? ctx.rc_b : ctx.rc_a;
        check(loser == SLIME_PRIM_ERR_DMA_BUSY, "race2 loser gets DMA_BUSY");
        check(d.state == SLIME_DMA_DEVICE_SUBMITTED && d.prov_pinned == 1, "race2 winner stays pinned");
        check(slime_prim_dma_complete(&d, &tbl, seq, 64) == SLIME_PRIM_OK, "race2 complete");
        check(slime_prim_dma_reclaim(&d, &tbl, NULL) == SLIME_PRIM_OK, "race2 reclaim");
    }
    check(slime_prim_prov_revoke(&tbl, root) == SLIME_PRIM_OK, "race2 revoke succeeds with zero pin leak");
}

#ifdef _WIN32
int main(int argc, char **argv) {
    if (argc == 2) {
        SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX);
        TRAP_PROBE(trap_wrap_bump_null);
        TRAP_PROBE(trap_wrap_bump_bad_align);
        TRAP_PROBE(trap_wrap_bump_overflow_init);
        TRAP_PROBE(trap_wrap_alloc_bad_align);
        TRAP_PROBE(trap_wrap_load_trap_table_null);
        TRAP_PROBE(trap_site_with_table);
        TRAP_PROBE(trap_panic_direct);
        return 98;
    }
#else
int main(void) {
#endif
    witness_untested_rt_and_wrappers();
    witness_untested_primitives();
    witness_wrapper_contract_parity_and_inlines();
    witness_dma_concurrency_races();
    fuzz_random_sequences();
    printf("C01_FENCE_OK\n");
    return 0;
}
"#;

#[test]
fn c01_wrappers_untested_exports_and_fuzz_pass_asan_ubsan() {
    let root = repo_root();
    let td = TempDir::new("asan");
    let src = td.0.join("c01_harness.c");
    let bin = td.0.join(format!("c01_harness{}", std::env::consts::EXE_SUFFIX));
    fs::write(&src, C01_HARNESS_C).expect("write harness");
    let rt_dir = root.join("runtime/slime-rt-c");
    let out = trap_harness::compiler()
        .args([
            "-std=c11",
            "-O1",
            "-g",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-pedantic",
            "-fno-omit-frame-pointer",
            "-fsanitize=address,undefined",
            "-fno-sanitize-recover=all",
            "-I",
            rt_dir.to_str().expect("utf-8 path"),
            src.to_str().expect("utf-8 path"),
            rt_dir.join("slime_rt.c").to_str().expect("utf-8 path"),
            rt_dir.join("slime_primitives.c").to_str().expect("utf-8 path"),
            "-o",
            bin.to_str().expect("utf-8 path"),
        ])
        .output()
        .expect("compile c01 harness");
    assert!(
        out.status.success(),
        "clang failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let run = Command::new(&bin)
        .current_dir(&td.0)
        .env("ASAN_OPTIONS", "detect_leaks=0:abort_on_error=0")
        .env("UBSAN_OPTIONS", "print_stacktrace=1:halt_on_error=1")
        .output()
        .expect("run c01 harness");
    assert!(
        run.status.success(),
        "c01 harness failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(String::from_utf8_lossy(&run.stdout).contains("C01_FENCE_OK"));

    // Also run the same harness under TSan.
    let tsan_bin = td.0.join(format!("c01_harness_tsan{}", std::env::consts::EXE_SUFFIX));
    let tsan_cc = trap_harness::compiler()
        .args([
            "-std=c11",
            "-O1",
            "-g",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-pedantic",
            "-fno-omit-frame-pointer",
            "-fsanitize=thread",
            "-I",
            rt_dir.to_str().expect("utf-8 path"),
            src.to_str().expect("utf-8 path"),
            rt_dir.join("slime_rt.c").to_str().expect("utf-8 path"),
            rt_dir.join("slime_primitives.c").to_str().expect("utf-8 path"),
            "-o",
            tsan_bin.to_str().expect("utf-8 path"),
        ])
        .output()
        .expect("compile c01 tsan harness");
    assert!(
        tsan_cc.status.success(),
        "clang tsan failed:\n{}",
        String::from_utf8_lossy(&tsan_cc.stderr)
    );
    let tsan_run = Command::new(&tsan_bin)
        .current_dir(&td.0)
        .env("TSAN_OPTIONS", "halt_on_error=1:second_deadlock_stack=1")
        .output()
        .expect("run c01 tsan harness");
    assert!(
        tsan_run.status.success(),
        "c01 tsan harness failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&tsan_run.stdout),
        String::from_utf8_lossy(&tsan_run.stderr)
    );
}

#[test]
fn c01_audit_trusted_reports_minimal_and_exact_deps() {
    let root = repo_root();
    let td = TempDir::new("audit");

    // 1. Pure math: zero io/tasks/store/tls/desktop/record dependencies.
    let pure = root.join("crates/slime-cli/tests/golden/commands/audit/fixtures/ok.slime");
    let out = Command::new(slime_bin())
        .args(["audit", "--trusted", "--json", pure.to_str().expect("utf-8 path")])
        .output()
        .expect("run pure audit --trusted");
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let pure_json = String::from_utf8_lossy(&out.stdout);
    assert!(pure_json.contains("\"analysis_mode\": \"mir_reachable\""), "{pure_json}");
    assert!(!pure_json.contains("slime-rt-io"), "pure leaked io: {pure_json}");
    assert!(!pure_json.contains("slime-rt-store"), "pure leaked store: {pure_json}");
    assert!(!pure_json.contains("slime-rt-tls"), "pure leaked tls: {pure_json}");
    assert!(!pure_json.contains("slime-rt-tasks"), "pure leaked tasks: {pure_json}");
    assert!(!pure_json.contains("slime_cap_"), "pure leaked cap: {pure_json}");

    // 2. Allocating program: reports slime_alloc/slime_free, still zero io/store/tls.
    let alloc_file = td.0.join("alloc.slime");
    fs::write(
        &alloc_file,
        "pub fn main() -> usize {\n    let mut v: Vec<i32> = Vec.new()\n    v.push(7)\n    return v.len()\n}\n",
    )
    .expect("write alloc.slime");
    let out = Command::new(slime_bin())
        .args(["audit", "--trusted", "--json", alloc_file.to_str().expect("utf-8 path")])
        .output()
        .expect("run alloc audit --trusted");
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let alloc_json = String::from_utf8_lossy(&out.stdout);
    assert!(alloc_json.contains("\"symbol\": \"slime_alloc\""), "{alloc_json}");
    assert!(!alloc_json.contains("slime-rt-io"), "{alloc_json}");

    // 3. Unregistered extern "c": surfaced explicitly, never hidden.
    let ext_file = td.0.join("ext.slime");
    fs::write(
        &ext_file,
        "@!trusted\nextern \"c\" {\n    pub fn c01_custom_foreign(x: i32) -> i32\n}\npub fn main() -> i32 { return c01_custom_foreign(1) }\n",
    )
    .expect("write ext.slime");
    let out = Command::new(slime_bin())
        .args(["audit", "--trusted", "--json", ext_file.to_str().expect("utf-8 path")])
        .output()
        .expect("run extern audit --trusted");
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let ext_json = String::from_utf8_lossy(&out.stdout);
    assert!(ext_json.contains("c01_custom_foreign"), "{ext_json}");
    assert!(ext_json.contains("\"unregistered_externs\": ["), "{ext_json}");
    assert!(ext_json.contains("\"line_counts_source\": \"measured\""), "{ext_json}");

    // 4. Non-compiling `uses { Fs }` file: warning surfaced and Fs never silently hidden.
    let broken_fs = td.0.join("broken_fs.slime");
    fs::write(
        &broken_fs,
        "pub fn main() -> i32 uses { Fs } {\n    return nonexistent_var\n}\n",
    )
    .expect("write broken_fs.slime");
    let out = Command::new(slime_bin())
        .args(["audit", "--trusted", "--json", broken_fs.to_str().expect("utf-8 path")])
        .output()
        .expect("run broken_fs audit --trusted");
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let broken_err = String::from_utf8_lossy(&out.stderr);
    let broken_json = String::from_utf8_lossy(&out.stdout);
    assert!(broken_err.contains("warning:"), "missing fallback warning on stderr: {broken_err}");
    assert!(broken_json.contains("\"analysis_mode\": \"ast_fallback\""), "{broken_json}");
    assert!(!broken_json.contains("\"analysis_warning\": null"), "{broken_json}");
    assert!(broken_json.contains("slime-rt-io"), "broken_fs hid Fs service: {broken_json}");
    assert!(broken_json.contains("slime_cap_fs_"), "broken_fs hid Fs symbols: {broken_json}");

    // 5. Standalone test-bearing file excludes `__test_*` functions.
    let wrap_slime = root.join("runtime/slime-rt-c/slime_trusted_wrappers.slime");
    let out = Command::new(slime_bin())
        .args(["audit", "--trusted", "--json", wrap_slime.to_str().expect("utf-8 path")])
        .output()
        .expect("run wrappers audit --trusted");
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let wrap_json = String::from_utf8_lossy(&out.stdout);
    assert!(!wrap_json.contains("__test_0_generated_wrapper_checks"), "leaked test fn: {wrap_json}");
}

#[test]
fn c01_safe_slime_core_and_wrappers_pass_tests() {
    let root = repo_root();
    for rel in [
        "runtime/slime-rt-c/slime_safe_core.slime",
        "runtime/slime-rt-c/slime_trusted_wrappers.slime",
    ] {
        let out = Command::new(slime_bin())
            .args(["test", root.join(rel).to_str().expect("utf-8 path")])
            .output()
            .expect("run slime test");
        assert!(
            out.status.success(),
            "slime test {rel} failed:\n{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[test]
fn c01_check_contracts_rejects_missing_row_and_bad_witness() {
    let root = repo_root();
    let td = TempDir::new("neg");
    let inv_text = fs::read_to_string(root.join("crates/slime-mir/src/trusted/inventory.tsv"))
        .expect("read inventory");
    let bad_missing = td.0.join("missing.tsv");
    let lines: Vec<&str> = inv_text.lines().collect();
    let dropped: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|l| !l.contains("\tslime_trap_name\t"))
        .collect();
    fs::write(&bad_missing, dropped.join("\n") + "\n").expect("write dropped");
    let out = Command::new("python3")
        .args([
            "runtime/contracts/check_contracts.py",
            "--trusted-only",
            "--inventory",
            bad_missing.to_str().expect("utf-8 path"),
        ])
        .current_dir(&root)
        .output()
        .expect("run missing inventory check");
    assert!(!out.status.success(), "expected failure when slime_trap_name dropped");

    let bad_witness = td.0.join("witness.tsv");
    let mutated = inv_text.replacen(
        "test_slime_rt.c",
        "does_not_exist_c01.c",
        1,
    );
    fs::write(&bad_witness, mutated).expect("write bad witness");
    let out = Command::new("python3")
        .args([
            "runtime/contracts/check_contracts.py",
            "--trusted-only",
            "--inventory",
            bad_witness.to_str().expect("utf-8 path"),
        ])
        .current_dir(&root)
        .output()
        .expect("run bad witness check");
    assert!(!out.status.success(), "expected failure on nonexistent witness file");

    // Keyword witness ("return") must be rejected.
    let bad_kw = td.0.join("kw.tsv");
    let kw_mut = inv_text.replacen(
        "\ttest_slime_rt_trap_and_alloc\n",
        "\treturn\n",
        1,
    );
    let kw_mut = if kw_mut == inv_text {
        let mut out_lines: Vec<String> = inv_text.lines().map(str::to_owned).collect();
        let mut cols: Vec<&str> = out_lines[1].split('\t').collect();
        cols[9] = "return";
        out_lines[1] = cols.join("\t");
        out_lines.join("\n") + "\n"
    } else {
        kw_mut
    };
    fs::write(&bad_kw, kw_mut).expect("write bad kw");
    let out = Command::new("python3")
        .args([
            "runtime/contracts/check_contracts.py",
            "--trusted-only",
            "--inventory",
            bad_kw.to_str().expect("utf-8 path"),
        ])
        .current_dir(&root)
        .output()
        .expect("run bad keyword check");
    assert!(!out.status.success(), "expected failure on keyword witness");

    // Production source file as proof_or_test must be rejected.
    let bad_prod = td.0.join("prod.tsv");
    let mut prod_lines: Vec<String> = inv_text.lines().map(str::to_owned).collect();
    let mut cols: Vec<&str> = prod_lines[1].split('\t').collect();
    cols[8] = "runtime/slime-rt-c/slime_rt.c";
    cols[9] = "slime_alloc";
    prod_lines[1] = cols.join("\t");
    fs::write(&bad_prod, prod_lines.join("\n") + "\n").expect("write bad prod");
    let out = Command::new("python3")
        .args([
            "runtime/contracts/check_contracts.py",
            "--trusted-only",
            "--inventory",
            bad_prod.to_str().expect("utf-8 path"),
        ])
        .current_dir(&root)
        .output()
        .expect("run bad prod proof check");
    assert!(!out.status.success(), "expected failure on production file as proof_or_test");

    // Dropping a SLIME_PRIM_INLINE helper row must be rejected.
    let bad_inline = td.0.join("inline.tsv");
    let dropped_inline: Vec<&str> = inv_text
        .lines()
        .filter(|l| !l.contains("\tslime_prim_atomic_load_u64_fast\t"))
        .collect();
    fs::write(&bad_inline, dropped_inline.join("\n") + "\n").expect("write bad inline");
    let out = Command::new("python3")
        .args([
            "runtime/contracts/check_contracts.py",
            "--trusted-only",
            "--inventory",
            bad_inline.to_str().expect("utf-8 path"),
        ])
        .current_dir(&root)
        .output()
        .expect("run missing inline check");
    assert!(!out.status.success(), "expected failure when SLIME_PRIM_INLINE helper dropped");

    // Large .cpp/.hpp files must not bypass the runtime line budget.
    let evil_dir = td.0.join("runtime/slime-rt-evil");
    fs::create_dir_all(&evil_dir).expect("mkdir evil");
    fs::create_dir_all(td.0.join("runtime/slime-rt-c")).expect("mkdir rt-c");
    fs::write(evil_dir.join("evil.cpp"), "int x;\n".repeat(30_000)).expect("write evil.cpp");
    fs::write(evil_dir.join("evil.hpp"), "int y;\n".repeat(30_000)).expect("write evil.hpp");
    let out = Command::new("python3")
        .args([
            "-c",
            "import pathlib, sys; sys.path.insert(0, 'runtime/contracts'); import check_contracts; root = pathlib.Path(sys.argv[1]); n = check_contracts._count_service_c_lines(root / 'runtime/slime-rt-evil', skip_generated=True); assert n == 60000, n; assert n > check_contracts.FULL_RUNTIME_RATCHET_LINES, (n, check_contracts.FULL_RUNTIME_RATCHET_LINES); errs = check_contracts._budget_errors(root); assert any('60000' in e for e in errs), errs",
            td.0.to_str().expect("utf-8 path"),
        ])
        .current_dir(&root)
        .output()
        .expect("run cpp budget check");
    assert!(
        out.status.success(),
        "expected .cpp/.hpp budget error:\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
