//! Independent blind adversarial tests for L11 C11 runtime memory resources,
//! arena scopes/pins/destruction, pool pin safety, fixed-buffer alignment,
//! fault-injection preservation, multithreaded isolation, and freestanding linkage.
#[path = "support/trap_harness.rs"]
mod trap_harness;

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

const BLIND_C_HARNESS: &str = r#"
#include "slime_rt.h"

#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <pthread.h>
#ifndef _WIN32
#include <sys/wait.h>
#include <unistd.h>
#endif

static int g_failures = 0;

#define CHECK(cond, msg) do { \
    if (!(cond)) { \
        fprintf(stderr, "FAIL [%s:%d]: %s\n", __FILE__, __LINE__, (msg)); \
        g_failures++; \
    } \
} while (0)

#ifdef _WIN32
#include "trap_child.h"
#define expect_trap_exit(fn, code) EXPECT_CHILD(fn, code)
#else
static int expect_trap_exit(void (*fn)(void), int expected_code) {
    pid_t pid = fork();
    if (pid < 0) return 0;
    if (pid == 0) {
        if (freopen("/dev/null", "w", stderr) == NULL) _exit(98);
        fn();
        _exit(99);
    }
    int status = 0;
    if (waitpid(pid, &status, 0) < 0) return 0;
    return WIFEXITED(status) && WEXITSTATUS(status) == expected_code;
}
#endif

static void trap_bump_reset_past_offset(void) {
    uint8_t backing[128];
    SlimeBump bump;
    slime_bump_init(&bump, backing, sizeof(backing));
    (void)slime_bump_alloc(&bump, 16, 8);
    slime_bump_reset(&bump, 64);
}

// The alignment trap exits before realloc takes ownership. Clean up the
// caller's allocation on exit so LeakSanitizer can report the real trap code.
static void *realloc_input;
static void free_realloc_input(void) {
    slime_free(realloc_input, 16);
    realloc_input = NULL;
}

static void trap_realloc_zst_bad_align(void) {
    realloc_input = slime_alloc(16, 8);
    if (atexit(free_realloc_input) != 0) abort();
    (void)slime_realloc(realloc_input, 16, 0, 3);
}

static uint8_t g_misalign_buf[256];
static void *bad_vt_alloc(void *ctx, size_t size, size_t align) {
    (void)ctx; (void)size; (void)align;
    uintptr_t a = (uintptr_t)g_misalign_buf;
    a = (a + 63u) & ~(uintptr_t)63u;
    return (void *)a;
}
static void *bad_vt_realloc(void *ctx, void *ptr, size_t old_size, size_t new_size, size_t align) {
    (void)ctx; (void)ptr; (void)old_size; (void)new_size; (void)align;
    uintptr_t a = (uintptr_t)g_misalign_buf;
    a = ((a + 63u) & ~(uintptr_t)63u) + 1u;
    return (void *)a;
}
static void bad_vt_dealloc(void *ctx, void *ptr, size_t size, size_t align) {
    (void)ctx; (void)ptr; (void)size; (void)align;
}
static const SlimeMemResourceVtable g_bad_realloc_vt = {
    bad_vt_alloc, bad_vt_realloc, bad_vt_dealloc
};

typedef struct DtorLog {
    int order[16];
    int count;
    int ids[16];
} DtorLog;

typedef struct DtorItem {
    DtorLog *log;
    int id;
} DtorItem;

static void log_dtor(void *ctx) {
    DtorItem *it = (DtorItem *)ctx;
    if (it->log->count < 16) it->log->order[it->log->count++] = it->id;
    it->log->ids[it->id] += 1;
}

typedef struct ThreadArg {
    uint8_t backing[1024];
    int id;
    int ok;
} ThreadArg;

static void *thread_worker(void *arg) {
    ThreadArg *ta = (ThreadArg *)arg;
    SlimeFixedBuffer fb;
    slime_fixed_init(&fb, ta->backing, sizeof(ta->backing));
    SlimeCountingAlloc ca;
    slime_counting_init(&ca, slime_fixed_resource(&fb));
    SlimeGrowBuf buf;
    if (slime_buf_init(&buf, slime_counting_resource(&ca), sizeof(uint64_t), 8) != SLIME_ALLOC_OK) {
        ta->ok = 0;
        return 0;
    }
    for (uint64_t i = 0; i < 40; i++) {
        uint64_t v = (uint64_t)ta->id * 1000u + i;
        if (slime_buf_try_push(&buf, &v) != SLIME_ALLOC_OK) {
            ta->ok = 0;
            return 0;
        }
    }
    for (uint64_t i = 0; i < 40; i++) {
        if (((const uint64_t *)buf.data)[i] != (uint64_t)ta->id * 1000u + i) {
            ta->ok = 0;
            return 0;
        }
    }
    ta->ok = (slime_buf_drop(&buf) == SLIME_ALLOC_OK && ca.live_bytes == 0 && ca.live_allocs == 0);
    return 0;
}

#ifdef _WIN32
int main(int argc, char **argv) {
    if (argc == 2) {
        SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX);
        TRAP_PROBE(trap_bump_reset_past_offset);
        TRAP_PROBE(trap_realloc_zst_bad_align);
        return 98;
    }
#else
int main(void) {
#endif
    SlimeBump b;
    slime_bump_init(&b, NULL, 0);
    void *z1 = slime_bump_alloc(&b, 0, 64);
    CHECK(z1 != NULL && ((uintptr_t)z1 % 64) == 0, "bump ZST NULL backing aligned");
    CHECK(slime_bump_used(&b) == 0 && slime_bump_high_water(&b) == 0, "bump ZST zero advance");
    CHECK(expect_trap_exit(trap_bump_reset_past_offset, SLIME_TRAP_BOUNDS), "forward bump reset traps BOUNDS");
    CHECK(slime_alloc(0, 64) == NULL, "legacy slime_alloc(0, 64) returns NULL");
    CHECK(expect_trap_exit(trap_realloc_zst_bad_align, SLIME_TRAP_ALIGNMENT), "slime_realloc bad align traps");

    SlimeMemResource bad = { NULL, &g_bad_realloc_vt };
    SlimeAllocStatus st = SLIME_ALLOC_OK;
    void *bp = slime_res_alloc(&bad, 16, 64, &st);
    CHECK(bp != NULL && st == SLIME_ALLOC_OK, "bad_vt alloc aligned");
    CHECK(slime_res_realloc(&bad, bp, 16, 32, 64, &st) == NULL && st == SLIME_ALLOC_INVALID_ALIGN,
          "slime_res_realloc rejects misaligned return");

    SlimeCountingAlloc bca;
    slime_counting_init(&bca, bad);
    SlimeMemResource bcr = slime_counting_resource(&bca);
    void *cbp = slime_res_alloc(&bcr, 16, 64, &st);
    CHECK(cbp != NULL && st == SLIME_ALLOC_OK, "counting bad_vt alloc aligned");
    CHECK(slime_res_realloc(&bcr, cbp, 16, 32, 64, &st) == NULL && st == SLIME_ALLOC_INVALID_ALIGN,
          "counting realloc rejects misaligned return with SLIME_ALLOC_INVALID_ALIGN");
    CHECK(bca.failed_calls == 1, "counting failed_calls incremented");

    uint8_t backing[128];
    SlimeFixedBuffer fb;
    slime_fixed_init(&fb, backing, sizeof(backing));
    SlimeMemResource fr = slime_fixed_resource(&fb);
    void *a = slime_res_alloc(&fr, 1, 1, &st);
    void *c = slime_res_alloc(&fr, 3, 1, &st);
    CHECK(a != NULL && c != NULL, "fixed alloc a, c");
    if (c && ((uintptr_t)c % 64) != 0) {
        void *c2 = slime_res_realloc(&fr, c, 3, 16, 64, &st);
        CHECK(c2 != NULL && ((uintptr_t)c2 % 64) == 0, "fixed realloc honors align=64");
    }

    slime_fixed_reset(&fb);
    void *x = slime_res_alloc(&fr, 16, 8, &st);
    void *y = slime_res_alloc(&fr, 16, 8, &st);
    slime_res_free(&fr, x, 16, 8);
    slime_res_free(&fr, x, 16, 8);
    CHECK(y != NULL && fb.live_allocs == 2, "non-top fixed dealloc is no-op");

    pthread_t th[4];
    ThreadArg args[4];
    for (int i = 0; i < 4; i++) {
        memset(&args[i], 0, sizeof(args[i]));
        args[i].id = i + 1;
        pthread_create(&th[i], NULL, thread_worker, &args[i]);
    }
    for (int i = 0; i < 4; i++) {
        pthread_join(th[i], NULL);
        CHECK(args[i].ok == 1, "thread-isolated allocator succeeded");
    }

    SlimeCountingAlloc aca;
    slime_counting_init(&aca, slime_default_allocator());
    SlimeArena arena;
    CHECK(slime_arena_init(&arena, slime_counting_resource(&aca), 64) == SLIME_ALLOC_OK, "arena init");
    DtorLog log;
    memset(&log, 0, sizeof(log));
    SlimeArenaScope s_outer = slime_arena_scope_enter(&arena);
    DtorItem *i0 = (DtorItem *)slime_arena_alloc(&arena, sizeof(DtorItem), 8, NULL);
    i0->log = &log; i0->id = 0;
    CHECK(slime_arena_defer(&arena, log_dtor, i0) == SLIME_ALLOC_OK, "defer 0");
    SlimeArenaScope s_inner = slime_arena_scope_enter(&arena);
    DtorItem *i1 = (DtorItem *)slime_arena_alloc(&arena, sizeof(DtorItem), 8, NULL);
    i1->log = &log; i1->id = 1;
    CHECK(slime_arena_defer(&arena, log_dtor, i1) == SLIME_ALLOC_OK, "defer 1");
    void *big = slime_arena_alloc(&arena, 128, 128, NULL);
    CHECK(big != NULL && ((uintptr_t)big % 128) == 0, "chained block align 128");
    CHECK(slime_arena_scope_leave(&arena, s_inner) == SLIME_ALLOC_OK, "leave inner");
    CHECK(log.count == 1 && log.order[0] == 1, "inner dtor ran LIFO");
    SlimePin apin;
    CHECK(slime_pin_arena(&arena, i0, sizeof(DtorItem), 8, &apin) == SLIME_ALLOC_OK, "pin outer");
    CHECK(slime_arena_scope_leave(&arena, s_outer) == SLIME_ALLOC_PINNED, "outer leave blocked");
    CHECK(slime_arena_destroy(&arena) == SLIME_ALLOC_PINNED, "destroy blocked");
    CHECK(slime_unpin(&apin) == SLIME_ALLOC_OK, "unpin outer");
    CHECK(slime_unpin(&apin) == SLIME_ALLOC_INVALID_ARG, "double unpin rejected");
    CHECK(slime_arena_destroy(&arena) == SLIME_ALLOC_OK, "arena destroy");
    CHECK(log.ids[0] == 1 && log.ids[1] == 1 && aca.live_bytes == 0, "arena dtors once & zero leaks");
    CHECK(slime_arena_alloc(&arena, 16, 8, &st) == NULL && st == SLIME_ALLOC_INVALID_ARG,
          "arena alloc after destroy rejected");

    SlimeCountingAlloc pca;
    slime_counting_init(&pca, slime_default_allocator());
    SlimePool pool;
    CHECK(slime_pool_init(&pool, slime_counting_resource(&pca), 2, 13, 64) == SLIME_ALLOC_OK, "pool init");
    void *s0 = slime_pool_alloc(&pool, NULL);
    void *s1 = slime_pool_alloc(&pool, NULL);
    memset(s0, 0xAA, 13);
    SlimePin ppin;
    CHECK(slime_pin_pool_slot(&pool, s0, &ppin) == SLIME_ALLOC_OK, "pin s0");
    CHECK(slime_pool_free(&pool, s0) == SLIME_ALLOC_PINNED, "pinned slot free rejected");
    CHECK(slime_pool_free(&pool, s1) == SLIME_ALLOC_OK, "unpinned sibling free allowed");
    CHECK(slime_unpin(&ppin) == SLIME_ALLOC_OK, "unpin s0");
    CHECK(slime_pool_free(&pool, s0) == SLIME_ALLOC_OK, "free s0 after unpin");
    CHECK(slime_pool_free(&pool, s0) == SLIME_ALLOC_DOUBLE_FREE, "double free s0");
    CHECK(slime_pool_destroy(&pool) == SLIME_ALLOC_OK && pca.live_bytes == 0, "pool zero leaks");

    SlimePool zpool;
    CHECK(slime_pool_init(&zpool, slime_default_allocator(), 2, 0, 128) == SLIME_ALLOC_OK, "zpool init");
    void *zp0 = slime_pool_alloc(&zpool, NULL);
    SlimePin zpin;
    CHECK(slime_pin_pool_slot(&zpool, zp0, &zpin) == SLIME_ALLOC_OK, "pin zpool slot");
    CHECK(slime_pool_free(&zpool, zp0) == SLIME_ALLOC_PINNED, "pinned zpool slot free rejected");
    CHECK(slime_unpin(&zpin) == SLIME_ALLOC_OK, "unpin zpool slot");
    CHECK(slime_pool_free(&zpool, zp0) == SLIME_ALLOC_OK, "free zpool slot");
    CHECK(slime_pool_destroy(&zpool) == SLIME_ALLOC_OK, "zpool destroy");

    for (uint64_t fail_at = 1; fail_at <= 6; fail_at++) {
        SlimeCountingAlloc gca;
        slime_counting_init(&gca, slime_default_allocator());
        slime_counting_set_fail_on(&gca, fail_at);
        SlimeGrowBuf gb;
        CHECK(slime_buf_init(&gb, slime_counting_resource(&gca), sizeof(uint64_t), 32) == SLIME_ALLOC_OK, "gb init");
        size_t pushed = 0;
        for (uint64_t i = 0; i < 32; i++) {
            uint8_t *pd = gb.data;
            size_t pl = gb.len, pc = gb.cap;
            SlimeAllocStatus gst = slime_buf_try_push(&gb, &i);
            if (gst != SLIME_ALLOC_OK) {
                CHECK(gst == SLIME_ALLOC_OOM && gb.data == pd && gb.len == pl && gb.cap == pc, "gb preserves state");
                for (size_t j = 0; j < pl; j++) CHECK(((const uint64_t *)gb.data)[j] == j, "gb preserves elems");
                break;
            }
            pushed++;
        }
        CHECK(gb.len == pushed, "gb len matches pushed");
        slime_counting_set_fail_on(&gca, 0);
        uint64_t tail = 777;
        CHECK(slime_buf_try_push(&gb, &tail) == SLIME_ALLOC_OK, "gb retry ok");
        CHECK(slime_buf_drop(&gb) == SLIME_ALLOC_OK && gca.live_bytes == 0 && gca.live_allocs == 0, "gb zero leaks");
    }

    if (g_failures > 0) return 1;
    printf("PASS: blind L11 C runtime adversarial suite\n");
    return 0;
}
"#;

#[test]
fn l11_c_runtime_adversarial_and_freestanding_clean() {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("slime-l11-rev-{}-{nonce}", std::process::id()));
    fs::create_dir_all(&dir).expect("temp dir");
    let rt_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../runtime/slime-rt-c");
    let c_path = dir.join("blind.c");
    let bin_path = dir.join(format!("blind_asan{}", std::env::consts::EXE_SUFFIX));
    let fs_obj = dir.join("slime_rt_fs.o");
    fs::write(&c_path, BLIND_C_HARNESS).expect("write blind.c");

    let rt_c = rt_dir.join("slime_rt.c");
    let compile = trap_harness::compiler()
        .args([
            "-std=c11",
            "-O1",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-pedantic",
            "-fsanitize=address,undefined",
            "-fno-sanitize-recover=all",
            "-I",
        ])
        .arg(&rt_dir)
        .arg(&rt_c)
        .arg(&c_path)
        .arg("-o")
        .arg(&bin_path)
        .output()
        .expect("compile blind C suite");
    assert!(
        compile.status.success(),
        "clang failed:\n{}",
        String::from_utf8_lossy(&compile.stderr)
    );

    let run = Command::new(&bin_path)
        .env("ASAN_OPTIONS", "allocator_may_return_null=1")
        .output()
        .expect("run blind_asan");
    assert!(
        run.status.success(),
        "blind_asan failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );

    let fs_compile = Command::new("clang")
        .args([
            "-std=c11",
            "-DSLIME_FREESTANDING",
            "-ffreestanding",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-pedantic",
            "-I",
        ])
        .arg(&rt_dir)
        .arg("-c")
        .arg(&rt_c)
        .arg("-o")
        .arg(&fs_obj)
        .output()
        .expect("compile freestanding");
    assert!(
        fs_compile.status.success(),
        "freestanding clang failed:\n{}",
        String::from_utf8_lossy(&fs_compile.stderr)
    );

    let nm = Command::new("nm")
        .args(["-u"])
        .arg(&fs_obj)
        .output()
        .expect("nm -u");
    assert!(nm.status.success(), "nm failed");
    assert!(
        nm.stdout.is_empty(),
        "freestanding slime_rt.o has undefined symbols: {}",
        String::from_utf8_lossy(&nm.stdout)
    );

    let _ = fs::remove_dir_all(&dir);
}
