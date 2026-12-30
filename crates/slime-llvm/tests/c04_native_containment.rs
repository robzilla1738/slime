//! End-to-end native LLVM task-trap containment tests (`C04`):
//! - 1,000 busy tasks across every `TrapCode`, cleanup double-trap, lock-poison
//!   propagation, exact source line from `.traps.json`, and 999/999 completion.
//! - `main` trapping directly still exits `100 + trap_code` in `TrapCode` mode.
//! - Bare-metal `-DSLIME_FREESTANDING` retains `__builtin_trap()`.
//! - Optional ASan+LSan(`detect_leaks=1`)+UBSan and TSan verification of the
//!   generated containment runtime on Linux x86-64.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use slime_diagnostics::SourceMap;
use slime_llvm::containment::native_containment_shim_c;
use slime_llvm::emit::emit_module_with_trap_sources;
use slime_llvm::{compile_native, CodegenOptions, OptLevel, Target, TrapMode};
use slime_mir::*;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("slime_c04_nat_{}_{}", tag, std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn build_module_with_sources() -> (Module, SourceMap, Vec<(TrapCode, u32)>) {
    let mut sources = SourceMap::new();
    let src = (1..=300)
        .map(|n| format!("line_{n}();\n"))
        .collect::<String>();
    let fid = sources.add_file("native_worker.slime", src);
    let line_span = |line: u32| {
        let start = (1..line)
            .map(|n| format!("line_{n}();\n").len() as u32)
            .sum::<u32>();
        Span::new(fid.0, start, start + 6)
    };

    let mut m = Module::new("c04_native");
    let mut ok = Function::new("ok_worker", Type::I64, line_span(1));
    ok.is_pub = true;
    let x_lid = ok.add_param("x", Type::I64, false, line_span(1));
    let ret_lid = ok.add_local("_ret", Type::I64, true, line_span(1));
    let bb = ok.add_block();
    ok.block_mut(bb).push(Statement::Assign {
        place: Place::local(ret_lid),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::Copy(Place::local(x_lid)),
            rhs: Operand::Const(ConstValue::I64(41)),
        },
        span: line_span(5),
    });
    ok.block_mut(bb).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(ret_lid)),
        span: line_span(6),
    });
    m.add_function(ok);

    let specs = vec![
        (TrapCode::IntegerOverflow, 11u32, "trap_ovf"),
        (TrapCode::DivideByZero, 22, "trap_div"),
        (TrapCode::OutOfBounds, 33, "trap_oob"),
        (TrapCode::StaleHandle, 44, "trap_stale"),
        (TrapCode::Panic, 55, "trap_panic"),
        (TrapCode::AssertFailed, 66, "trap_assert"),
        (TrapCode::OutOfMemory, 77, "trap_oom"),
        (TrapCode::Unreachable, 88, "trap_unreach"),
        (TrapCode::Alignment, 99, "trap_align"),
        (TrapCode::WrongTable, 110, "trap_wrong"),
        (TrapCode::InvalidEnumTag, 121, "trap_tag"),
        (TrapCode::InvalidRefinement, 132, "trap_ref"),
    ];
    let mut expected = Vec::new();
    for (code, line, name) in specs {
        let mut f = Function::new(name, Type::I64, line_span(line));
        f.is_pub = true;
        let b = f.add_block();
        f.block_mut(b).set_term(Terminator::Trap {
            code,
            span: line_span(line),
        });
        m.add_function(f);
        expected.push((code, line));
    }

    let mut ctrap = Function::new("cleanup_trap_fn", Type::Unit, line_span(205));
    ctrap.is_pub = true;
    let cb = ctrap.add_block();
    ctrap.block_mut(cb).set_term(Terminator::Trap {
        code: TrapCode::AssertFailed,
        span: line_span(205),
    });
    m.add_function(ctrap);

    let mut main_fn = Function::new("main_oob", Type::I64, line_span(250));
    main_fn.is_pub = true;
    let mb = main_fn.add_block();
    main_fn.block_mut(mb).set_term(Terminator::Trap {
        code: TrapCode::OutOfBounds,
        span: line_span(250),
    });
    m.add_function(main_fn);

    (m, sources, expected)
}

#[test]
fn native_thousand_tasks_contain_every_trap_cleanup_double_trap_and_poison_lock() {
    let (m, sources, expected) = build_module_with_sources();
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        trap_mode: TrapMode::TrapSite,
        tree_shake: false,
        ..Default::default()
    };
    let emitted = emit_module_with_trap_sources(&m, &opts, None, Some(&sources)).expect("emit");
    let traps_json = emitted.trap_table.to_json();
    let dir = temp_dir("1000");
    let json_path = dir.join("c04.traps.json");
    fs::write(&json_path, &traps_json).expect("write traps json");

    let harness = r#"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <stdint.h>

extern int64_t ok_worker(int64_t x);
extern int64_t trap_ovf(void);
extern int64_t trap_div(void);
extern int64_t trap_oob(void);
extern int64_t trap_stale(void);
extern int64_t trap_panic(void);
extern int64_t trap_assert(void);
extern int64_t trap_oom(void);
extern int64_t trap_unreach(void);
extern int64_t trap_align(void);
extern int64_t trap_wrong(void);
extern int64_t trap_tag(void);
extern int64_t trap_ref(void);
extern void cleanup_trap_fn(void);

typedef int64_t (*trap_fn_t)(void);
typedef struct TaskCtx {
    int64_t arg;
    int64_t result;
    trap_fn_t fault;
    int use_lock;
    int cleanup_log[4];
    int cleanup_len;
    uint64_t *lock_blk;
} TaskCtx;

static void record_cleanup_1(void *p) {
    TaskCtx *c = (TaskCtx *)p;
    c->cleanup_log[c->cleanup_len++] = 1;
}
static void record_cleanup_2_trap(void *p) {
    TaskCtx *c = (TaskCtx *)p;
    c->cleanup_log[c->cleanup_len++] = 2;
    cleanup_trap_fn();
}
static void record_cleanup_3(void *p) {
    TaskCtx *c = (TaskCtx *)p;
    c->cleanup_log[c->cleanup_len++] = 3;
}
static void mock_release(void *blk, uint64_t tid) {
    (void)tid;
    uint64_t *hdr = (uint64_t *)blk;
    hdr[1] = 0; /* holder_tid released */
}

static void task_entry(void *p) {
    TaskCtx *c = (TaskCtx *)p;
    if (c->fault) {
        __slime_task_push_cleanup(record_cleanup_1, c);
        __slime_task_push_cleanup(record_cleanup_2_trap, c);
        __slime_task_push_cleanup(record_cleanup_3, c);
        if (c->use_lock) {
            c->lock_blk[1] = 42;
            __slime_task_push_lock(c->lock_blk, 42, mock_release);
        }
        c->result = c->fault();
        return;
    }
    c->result = ok_worker(c->arg);
}

int main(int argc, char **argv) {
    if (argc < 2) return 2;
    FILE *fp = fopen(argv[1], "rb");
    if (!fp) return 3;
    fseek(fp, 0, SEEK_END);
    long sz = ftell(fp);
    fseek(fp, 0, SEEK_SET);
    char *json = (char *)malloc((size_t)sz + 1);
    if (!json) return 4;
    if (fread(json, 1, (size_t)sz, fp) != (size_t)sz) { free(json); fclose(fp); return 5; }
    json[sz] = '\0';
    fclose(fp);
    __slime_task_set_traps_json(json);

    trap_fn_t fns[12] = {
        trap_ovf, trap_div, trap_oob, trap_stale, trap_panic, trap_assert,
        trap_oom, trap_unreach, trap_align, trap_wrong, trap_tag, trap_ref
    };
    int32_t codes[12] = { 1, 2, 3, 4, 5, 6, 7, 8, 10, 11, 13, 15 };
    uint32_t lines[12] = { 11, 22, 33, 44, 55, 66, 77, 88, 99, 110, 121, 132 };

    for (int k = 0; k < 12; k++) {
        int fault_idx = (k * 71 + 19) % 1000;
        uint64_t lock_blk[4] = {0, 0, 0, 0};
        int ok_count = 0;
        int fail_count = 0;
        for (int i = 0; i < 1000; i++) {
            TaskCtx ctx;
            memset(&ctx, 0, sizeof(ctx));
            ctx.arg = i;
            ctx.fault = (i == fault_idx) ? fns[k] : NULL;
            ctx.use_lock = (i == fault_idx);
            ctx.lock_blk = lock_blk;
            SlimeTaskError err;
            int rc = __slime_task_run_isolated((uint64_t)(i + 1), task_entry, &ctx, NULL, NULL, &err);
            if (i == fault_idx) {
                if (rc != 1) { fprintf(stderr, "k=%d expected trap\n", k); return 10; }
                if (err.trap_code != codes[k]) { fprintf(stderr, "k=%d bad code %d\n", k, err.trap_code); return 11; }
                if (err.line != lines[k]) { fprintf(stderr, "k=%d bad line %u != %u\n", k, err.line, lines[k]); return 12; }
                if (err.cleanup_ran != 3 || err.cleanup_trap_code != 6 || err.cleanup_trap_line != 205 || err.cleanup_remaining_ran != 1) {
                    fprintf(stderr, "k=%d bad cleanup ran=%u code=%d line=%u rem=%u\n",
                        k, err.cleanup_ran, err.cleanup_trap_code, err.cleanup_trap_line, err.cleanup_remaining_ran);
                    return 13;
                }
                if (ctx.cleanup_log[0] != 3 || ctx.cleanup_log[1] != 2 || ctx.cleanup_log[2] != 1) {
                    fprintf(stderr, "k=%d bad LIFO order\n", k);
                    return 14;
                }
                if (err.poisoned_locks != 1 || lock_blk[1] != 0 || lock_blk[2] != (uint64_t)(uint32_t)codes[k]) {
                    fprintf(stderr, "k=%d lock not poisoned\n", k);
                    return 15;
                }
                fail_count++;
            } else {
                if (rc != 0 || ctx.result != i + 41) {
                    fprintf(stderr, "k=%d i=%d sibling corrupted rc=%d res=%lld\n", k, i, rc, (long long)ctx.result);
                    return 16;
                }
                ok_count++;
            }
        }
        if (ok_count != 999 || fail_count != 1) return 17;
    }
    __slime_task_set_traps_json(NULL);
    free(json);
    /* Verify string-aware JSON lookup skips braces inside "detail". */
    const char *brace_json =
        "{\"sites\":[{\"id\":1,\"detail\":\"x{}y\\\"z\",\"file\":\"real.slime\",\"line\":42,\"col\":7}]}";
    char bf[256] = {0}, bd[256] = {0};
    uint32_t bl = 0, bc = 0;
    if (!slime_json_find_site_fields(brace_json, 1, bf, sizeof(bf), &bl, &bc, bd, sizeof(bd)) ||
        strcmp(bf, "real.slime") != 0 || bl != 42 || bc != 7 || strcmp(bd, "x{}y\"z") != 0) {
        fprintf(stderr, "json brace parse failed file=%s line=%u col=%u detail=%s\n", bf, bl, bc, bd);
        return 18;
    }
    printf("NATIVE_1000_OK:12\n");
    return 0;
}
"#;
    let exe = dir.join("c04_nat");
    compile_native(&emitted.llvm_ir, &exe, &opts, Some(harness)).expect("compile native");
    let out = Command::new(&exe).arg(&json_path).output().expect("run native");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success() && stdout.contains("NATIVE_1000_OK:12"),
        "native failed status={:?} stdout={stdout:?} stderr={stderr:?}",
        out.status
    );
    assert_eq!(expected.len(), 12);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn main_trap_still_exits_100_plus_code_in_trap_code_mode() {
    let (m, _, _) = build_module_with_sources();
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        trap_mode: TrapMode::TrapCode,
        tree_shake: false,
        ..Default::default()
    };
    let emitted = emit_module_with_trap_sources(&m, &opts, None, None).expect("emit");
    let dir = temp_dir("main_exit");
    let exe = dir.join("main_oob");
    let harness = r#"
#include <stdint.h>
extern int64_t main_oob(void);
int main(void) { return (int)main_oob(); }
"#;
    compile_native(&emitted.llvm_ir, &exe, &opts, Some(harness)).expect("compile main_oob");
    let out = Command::new(&exe).output().expect("run main_oob");
    assert_eq!(out.status.code(), Some(103), "main OOB must exit 103");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn containment_shim_sanitizers_and_freestanding_compile_clean() {
    let shim = native_containment_shim_c(false, true);
    let dir = temp_dir("san");
    let shim_c = dir.join("shim.c");
    fs::write(&shim_c, &shim).expect("write shim");

    // Verify bare-metal freestanding compiles cleanly in both TrapCode and TrapSite modes.
    let bare_obj = dir.join("bare.o");
    let bare = Command::new("clang")
        .args(["-c", "-ffreestanding", "-DSLIME_FREESTANDING", "-Wall", "-Wextra", "-Werror"])
        .arg(&shim_c)
        .arg("-o")
        .arg(&bare_obj)
        .output()
        .expect("clang bare");
    assert!(
        bare.status.success(),
        "freestanding TrapCode compile failed: {}",
        String::from_utf8_lossy(&bare.stderr)
    );
    let site_shim = native_containment_shim_c(true, true);
    let site_c = dir.join("shim_site.c");
    let site_obj = dir.join("bare_site.o");
    fs::write(&site_c, &site_shim).expect("write site shim");
    let bare_site = Command::new("clang")
        .args(["-c", "-ffreestanding", "-DSLIME_FREESTANDING", "-Wall", "-Wextra", "-Werror"])
        .arg(&site_c)
        .arg("-o")
        .arg(&site_obj)
        .output()
        .expect("clang bare site");
    assert!(
        bare_site.status.success(),
        "freestanding TrapSite compile failed: {}",
        String::from_utf8_lossy(&bare_site.stderr)
    );

    #[cfg(target_os = "linux")]
    {
        let driver_c = dir.join("mt_driver.c");
        fs::write(
            &driver_c,
            format!(
                r#"#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <stdint.h>
{shim}
typedef struct Arg {{ uint64_t id; int trapped; int ok; int inner_ran; uint64_t lock_blk[4]; }} Arg;
static void inner_rel(void *blk, uint64_t tid) {{ (void)tid; ((uint64_t *)blk)[1] = 0; }}
static void inner_clean(void *p) {{ ((Arg *)p)->inner_ran++; }}
static void clean_ok(void *p) {{
    Arg *a = (Arg *)p;
    a->ok++;
    /* Push then pop back to len == 0 so backing arrays remain non-NULL on free(cl). */
    __slime_task_push_cleanup(inner_clean, a);
    __slime_task_pop_cleanup();
    __slime_task_push_lock(a->lock_blk, 1, inner_rel);
    __slime_task_pop_lock(a->lock_blk);
}}
static void clean_boom(void *p) {{
    Arg *a = (Arg *)p;
    a->ok++;
    __slime_task_push_cleanup(inner_clean, a);
    __slime_task_push_lock(a->lock_blk, 1, inner_rel);
    __slime_trap(6);
}}
static void entry(void *p) {{
    Arg *a = (Arg *)p;
    __slime_task_push_cleanup(clean_ok, a);
    if (a->id == 500) {{
        __slime_task_push_cleanup(clean_boom, a);
        __slime_trap(3);
    }}
}}
static void *worker(void *p) {{
    Arg *args = (Arg *)p;
    for (int i = 0; i < 250; i++) {{
        SlimeTaskError err;
        int rc = __slime_task_run_isolated(args[i].id, entry, &args[i], NULL, NULL, &err);
        args[i].trapped = rc;
    }}
    return NULL;
}}
int main(void) {{
    Arg args[1000];
    for (int i = 0; i < 1000; i++) {{
        args[i].id = (uint64_t)i; args[i].trapped = 0; args[i].ok = 0; args[i].inner_ran = 0;
        args[i].lock_blk[0] = 0; args[i].lock_blk[1] = 0; args[i].lock_blk[2] = 0; args[i].lock_blk[3] = 0;
    }}
    pthread_t th[4];
    for (int t = 0; t < 4; t++) pthread_create(&th[t], NULL, worker, &args[t * 250]);
    for (int t = 0; t < 4; t++) pthread_join(th[t], NULL);
    int fails = 0, oks = 0;
    for (int i = 0; i < 1000; i++) {{
        if (i == 500) {{
            if (args[i].trapped != 1 || args[i].ok != 2 || args[i].inner_ran != 1 || args[i].lock_blk[2] != 3) return 10;
            fails++;
        }} else {{
            if (args[i].trapped != 0 || args[i].ok != 1) return 11;
            oks++;
        }}
    }}
    printf("SAN_1000_OK:%d:%d\n", oks, fails);
    return 0;
}}
"#
            ),
        )
        .expect("write mt_driver");

        let asan_exe = dir.join("mt_asan");
        let asan_cc = Command::new("clang")
            .args([
                "-O1",
                "-g",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-fsanitize=address,undefined",
                "-pthread",
            ])
            .arg(&driver_c)
            .arg("-o")
            .arg(&asan_exe)
            .output()
            .expect("clang asan");
        assert!(
            asan_cc.status.success(),
            "asan compile failed: {}",
            String::from_utf8_lossy(&asan_cc.stderr)
        );
        let asan_run = Command::new(&asan_exe)
            .env("ASAN_OPTIONS", "detect_leaks=1:halt_on_error=1")
            .env("UBSAN_OPTIONS", "print_stacktrace=1:halt_on_error=1")
            .output()
            .expect("run asan");
        assert!(
            asan_run.status.success()
                && String::from_utf8_lossy(&asan_run.stdout).contains("SAN_1000_OK:999:1"),
            "asan failed: stdout={} stderr={}",
            String::from_utf8_lossy(&asan_run.stdout),
            String::from_utf8_lossy(&asan_run.stderr)
        );

        let tsan_exe = dir.join("mt_tsan");
        let tsan_cc = Command::new("clang")
            .args([
                "-O1",
                "-g",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-fsanitize=thread",
                "-pthread",
            ])
            .arg(&driver_c)
            .arg("-o")
            .arg(&tsan_exe)
            .output()
            .expect("clang tsan");
        assert!(
            tsan_cc.status.success(),
            "tsan compile failed: {}",
            String::from_utf8_lossy(&tsan_cc.stderr)
        );
        let tsan_run = Command::new(&tsan_exe)
            .env("TSAN_OPTIONS", "halt_on_error=1")
            .output()
            .expect("run tsan");
        assert!(
            tsan_run.status.success()
                && String::from_utf8_lossy(&tsan_run.stdout).contains("SAN_1000_OK:999:1"),
            "tsan failed: stdout={} stderr={}",
            String::from_utf8_lossy(&tsan_run.stdout),
            String::from_utf8_lossy(&tsan_run.stderr)
        );
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn native_real_lock_acquire_trap_poisons_header_and_releases_lock() {
    let mut sources = SourceMap::new();
    let src = (1..=120).map(|n| format!("line_{n}();\n")).collect::<String>();
    let fid = sources.add_file("nat_lock.slime", src);
    let line_span = |line: u32| {
        let start = (1..line).map(|n| format!("line_{n}();\n").len() as u32).sum::<u32>();
        Span::new(fid.0, start, start + 6)
    };

    let mut m = Module::new("c04_nat_lock_acq");
    let mut lk_new_i = Function::new("lk_new_i", Type::U64, line_span(1));
    lk_new_i.add_param("v", Type::U64, false, line_span(1));
    lk_new_i.intrinsic = Some(MirIntrinsic::LockNew { elem_ty: Type::U64 });
    let lk_new_id = m.add_function(lk_new_i);

    let mut lk_acq_i = Function::new("lk_acq_i", Type::Unit, line_span(2));
    lk_acq_i.add_param("h", Type::U64, false, line_span(2));
    lk_acq_i.intrinsic = Some(MirIntrinsic::LockAcquire);
    let lk_acq_id = m.add_function(lk_acq_i);

    let mut mk_lock = Function::new("mk_lock", Type::U64, line_span(10));
    mk_lock.is_pub = true;
    let vp = mk_lock.add_param("v", Type::U64, false, line_span(10));
    let rl = mk_lock.add_local("_ret", Type::U64, true, line_span(10));
    let mb0 = mk_lock.add_block();
    let mb1 = mk_lock.add_block();
    mk_lock.block_mut(mb0).set_term(Terminator::Call {
        callee: Operand::FuncRef(lk_new_id),
        args: vec![Operand::Copy(Place::local(vp))],
        dst: Some(Place::local(rl)),
        next: mb1,
        span: line_span(11),
    });
    mk_lock.block_mut(mb1).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(rl)),
        span: line_span(12),
    });
    m.add_function(mk_lock);

    let mut holder = Function::new("holder_trap", Type::Unit, line_span(20));
    holder.is_pub = true;
    let hp = holder.add_param("h", Type::U64, false, line_span(20));
    let hb0 = holder.add_block();
    let hb1 = holder.add_block();
    holder.block_mut(hb0).set_term(Terminator::Call {
        callee: Operand::FuncRef(lk_acq_id),
        args: vec![Operand::Copy(Place::local(hp))],
        dst: None,
        next: hb1,
        span: line_span(21),
    });
    holder.block_mut(hb1).set_term(Terminator::Trap {
        code: TrapCode::OutOfBounds,
        span: line_span(22),
    });
    m.add_function(holder);

    let mut waiter = Function::new("waiter_acq", Type::Unit, line_span(30));
    waiter.is_pub = true;
    let wp = waiter.add_param("h", Type::U64, false, line_span(30));
    let wb0 = waiter.add_block();
    let wb1 = waiter.add_block();
    waiter.block_mut(wb0).set_term(Terminator::Call {
        callee: Operand::FuncRef(lk_acq_id),
        args: vec![Operand::Copy(Place::local(wp))],
        dst: None,
        next: wb1,
        span: line_span(31),
    });
    waiter.block_mut(wb1).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: line_span(32),
    });
    m.add_function(waiter);

    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O2,
        trap_mode: TrapMode::TrapSite,
        tree_shake: false,
        ..Default::default()
    };
    let emitted = emit_module_with_trap_sources(&m, &opts, None, Some(&sources)).expect("emit");
    let dir = temp_dir("real_lock");
    let json_path = dir.join("lock.traps.json");
    fs::write(&json_path, emitted.trap_table.to_json()).expect("write json");
    let exe = dir.join("real_lock");
    let harness = r#"
#include <stdio.h>
#include <stdlib.h>
#include <stdint.h>
extern uint64_t mk_lock(uint64_t v);
extern void holder_trap(uint64_t h);
extern void waiter_acq(uint64_t h);
static uint64_t g_h = 0;
static void run_holder(void *p) { (void)p; holder_trap(g_h); }
static void run_waiter(void *p) { (void)p; waiter_acq(g_h); }
int main(int argc, char **argv) {
    if (argc < 2) return 2;
    FILE *fp = fopen(argv[1], "rb");
    if (!fp) return 3;
    fseek(fp, 0, SEEK_END);
    long sz = ftell(fp);
    fseek(fp, 0, SEEK_SET);
    char *json = (char *)malloc((size_t)sz + 1);
    if (!json) return 4;
    if (fread(json, 1, (size_t)sz, fp) != (size_t)sz) { free(json); fclose(fp); return 5; }
    json[sz] = '\0';
    fclose(fp);
    __slime_task_set_traps_json(json);
    g_h = mk_lock(7);
    SlimeTaskError e1, e2;
    int rc1 = __slime_task_run_isolated(11, run_holder, NULL, NULL, NULL, &e1);
    uint64_t *hdr = (uint64_t *)(uintptr_t)g_h;
    if (rc1 != 1 || e1.trap_code != 3 || e1.line != 22 || e1.poisoned_locks != 1 ||
        hdr[1] != 0 || hdr[2] != 3 || hdr[3] != ((11ULL << 32) | 22ULL)) {
        fprintf(stderr, "holder bad rc=%d code=%d line=%u pl=%u h1=%llu h2=%llu h3=%llu\n",
            rc1, e1.trap_code, e1.line, e1.poisoned_locks,
            (unsigned long long)hdr[1], (unsigned long long)hdr[2], (unsigned long long)hdr[3]);
        return 10;
    }
    int rc2 = __slime_task_run_isolated(12, run_waiter, NULL, NULL, NULL, &e2);
    if (rc2 != 1 || e2.trap_code != 5) {
        fprintf(stderr, "waiter bad rc=%d code=%d\n", rc2, e2.trap_code);
        return 11;
    }
    __slime_task_set_traps_json(NULL);
    free(json);
    printf("NATIVE_REAL_LOCK_OK\n");
    return 0;
}
"#;
    compile_native(&emitted.llvm_ir, &exe, &opts, Some(harness)).expect("compile native lock");
    let out = Command::new(&exe).arg(&json_path).output().expect("run native lock");
    assert!(
        out.status.success() && String::from_utf8_lossy(&out.stdout).contains("NATIVE_REAL_LOCK_OK"),
        "real lock test failed: status={:?} stdout={} stderr={}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let _ = fs::remove_dir_all(&dir);
}
