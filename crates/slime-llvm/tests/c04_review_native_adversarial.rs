//! Independent blind adversarial tests for native LLVM containment (`C04`).

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use slime_diagnostics::SourceMap;
use slime_llvm::containment::native_containment_shim_c;
use slime_llvm::emit::emit_module_with_trap_sources;
use slime_llvm::{compile_native, CodegenOptions, OptLevel, Target, TrapMode};
use slime_mir::*;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("slime_c04_rev_nat_{}_{}", tag, std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn review_native_cleanup_pushing_cleanup_or_lock_has_zero_lsan_leaks() {
    let shim = native_containment_shim_c(false, true);
    let dir = temp_dir("cleanup_leak");
    let src = dir.join("cleanup_leak.c");
    let exe = dir.join("cleanup_leak");
    fs::write(
        &src,
        format!(
            r#"#include <stdio.h>
#include <stdint.h>
#include <stdlib.h>
{shim}
static int inner_ran = 0;
static void inner_cleanup(void *p) {{ (void)p; inner_ran++; }}
static void mock_rel(void *b, uint64_t t) {{ (void)b; (void)t; }}
static void outer_cleanup(void *p) {{
    (void)p;
    __slime_task_push_cleanup(inner_cleanup, NULL);
    __slime_task_push_lock(p, 7, mock_rel);
}}
static void push_pop_cleanup(void *p) {{
    __slime_task_push_cleanup(inner_cleanup, NULL);
    __slime_task_pop_cleanup();
    __slime_task_push_lock(p, 9, mock_rel);
    __slime_task_pop_lock(p);
}}
static void entry(void *p) {{
    __slime_task_push_cleanup(push_pop_cleanup, p);
    __slime_task_push_cleanup(outer_cleanup, p);
    __slime_trap(3);
}}
int main(void) {{
    uint64_t blk[4] = {{0, 0, 0, 0}};
    SlimeTaskError err;
    int rc = __slime_task_run_isolated(1, entry, blk, NULL, NULL, &err);
    return (rc == 1 && inner_ran == 1) ? 0 : 1;
}}
"#
        ),
    )
    .expect("write");

    let cc = Command::new("clang")
        .args(["-O2", "-g", "-Wall", "-Wextra", "-Werror", "-fsanitize=address,undefined"])
        .arg(&src)
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("clang");
    assert!(cc.status.success(), "clang failed: {}", String::from_utf8_lossy(&cc.stderr));

    let run = Command::new(&exe)
        .env("ASAN_OPTIONS", "detect_leaks=1:halt_on_error=1")
        .env("UBSAN_OPTIONS", "halt_on_error=1")
        .output()
        .expect("run");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        run.status.success(),
        "cleanup-pushed cleanup/lock leaked or did not run! status={:?} stderr={}",
        run.status,
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn review_native_freestanding_trap_site_compiles_clean() {
    let shim = native_containment_shim_c(true, true);
    let dir = temp_dir("bare_site");
    let shim_c = dir.join("shim.c");
    let obj = dir.join("shim.o");
    fs::write(&shim_c, shim).expect("write");
    let cc = Command::new("clang")
        .args(["-c", "-O2", "-ffreestanding", "-DSLIME_FREESTANDING", "-Wall", "-Wextra", "-Werror"])
        .arg(&shim_c)
        .arg("-o")
        .arg(&obj)
        .output()
        .expect("clang");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        cc.status.success(),
        "freestanding TrapSite shim failed: {}",
        String::from_utf8_lossy(&cc.stderr)
    );
    // Re-check that freestanding TrapSite actually defines __slime_trap_site!
    assert!(
        native_containment_shim_c(true, true).split("#else").nth(1).is_some_and(|s| s.contains("__slime_trap_site")),
        "SLIME_FREESTANDING branch omits __slime_trap_site when uses_trap_site == true"
    );
}

#[test]
fn review_native_json_lookup_handles_braces_and_needle_in_detail() {
    let shim = native_containment_shim_c(true, true);
    let dir = temp_dir("json_brace");
    let src = dir.join("json_brace.c");
    let exe = dir.join("json_brace");
    // Provide stub slime_rt.h symbols since we only test JSON parsing inside containment.
    fs::write(
        dir.join("slime_rt.h"),
        r#"#include <stdint.h>
void slime_trap_site(int32_t code, uint32_t site_id, uint64_t v0, uint64_t v1);
void slime_set_trap_site_id(uint32_t site_id);
uint32_t slime_frame_push(uint32_t func_id);
void slime_frame_set_site(uint32_t depth, uint32_t site_id);
void slime_frame_restore(uint32_t depth);
"#,
    )
    .expect("write header");
    fs::write(
        &src,
        format!(
            r#"#include <stdio.h>
#include <stdlib.h>
#include <stdint.h>
{shim}
void slime_trap_site(int32_t code, uint32_t site_id, uint64_t v0, uint64_t v1) {{
    (void)site_id; (void)v0; (void)v1; _Exit(100 + code);
}}
void slime_set_trap_site_id(uint32_t s) {{ (void)s; }}
uint32_t slime_frame_push(uint32_t f) {{ (void)f; return 0; }}
void slime_frame_set_site(uint32_t d, uint32_t s) {{ (void)d; (void)s; }}
void slime_frame_restore(uint32_t d) {{ (void)d; }}
static void trap_at_1(void *p) {{ (void)p; __slime_trap_site(3, 1, 0, 0); }}
int main(void) {{
    const char *json =
      "{{\"version\":1,\"funcs\":[],\"sites\":["
      "{{\"id\":0,\"file\":\"a.slime\",\"line\":10,\"col\":1,\"function\":\"f\",\"code\":3,\"detail\":\"bad map{{}} id1\"}},"
      "{{\"id\":1,\"file\":\"real.slime\",\"line\":42,\"col\":7,\"function\":\"g\",\"code\":3,\"detail\":\"ok\"}}"
      "]}}";
    // Also test a detail containing literal escaped \"id\":1, AND a brace in detail before line:
    const char *json_brace =
      "{{\"version\":1,\"funcs\":[],\"sites\":["
      "{{\"id\":1,\"detail\":\"x{{}}y\",\"file\":\"real.slime\",\"line\":42,\"col\":7,\"function\":\"g\",\"code\":3}}"
      "]}}";
    SlimeTaskError err1, err2;
    __slime_task_set_traps_json(json);
    int rc1 = __slime_task_run_isolated(1, trap_at_1, NULL, NULL, NULL, &err1);
    __slime_task_set_traps_json(json_brace);
    int rc2 = __slime_task_run_isolated(2, trap_at_1, NULL, NULL, NULL, &err2);
    printf("rc1=%d file=%s line=%u | rc2=%d file=%s line=%u\n", rc1, err1.file, err1.line, rc2, err2.file, err2.line);
    return (rc1 == 1 && err1.line == 42 && rc2 == 1 && err2.line == 42) ? 0 : 1;
}}
"#
        ),
    )
    .expect("write");
    let cc = Command::new("clang")
        .args(["-O2", "-I"])
        .arg(&dir)
        .arg(&src)
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("clang");
    assert!(cc.status.success(), "clang failed: {}", String::from_utf8_lossy(&cc.stderr));
    let run = Command::new(&exe).output().expect("run");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        run.status.success(),
        "slime_json_find_site_fields matched wrong site or broke on brace: stdout={} stderr={}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn review_native_compiled_o2_source_line_and_task_scope_isolation() {
    let mut sources = SourceMap::new();
    let src = (1..=120).map(|n| format!("stmt_{n}();\n")).collect::<String>();
    let fid = sources.add_file("real_o2.slime", src);
    let line_span = |line: u32| {
        let start = (1..line)
            .map(|n| format!("stmt_{n}();\n").len() as u32)
            .sum::<u32>();
        Span::new(fid.0, start, start + 6)
    };

    let mut m = Module::new("c04_rev_o2");
    let mut divf = Function::new("div_checked", Type::I64, line_span(10));
    divf.is_pub = true;
    let a = divf.add_param("a", Type::I64, false, line_span(10));
    let b = divf.add_param("b", Type::I64, false, line_span(10));
    let r = divf.add_local("_ret", Type::I64, true, line_span(10));
    let db = divf.add_block();
    divf.block_mut(db).push(Statement::Assign {
        place: Place::local(r),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedDiv,
            lhs: Operand::Copy(Place::local(a)),
            rhs: Operand::Copy(Place::local(b)),
        },
        span: line_span(73),
    });
    divf.block_mut(db).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(r)),
        span: line_span(74),
    });
    m.add_function(divf);

    let mut main_div = Function::new("main_div", Type::I64, line_span(90));
    main_div.is_pub = true;
    let mb = main_div.add_block();
    main_div.block_mut(mb).set_term(Terminator::Trap {
        code: TrapCode::DivideByZero,
        span: line_span(90),
    });
    m.add_function(main_div);

    // 1) TrapSite under -O2 keeps exact source line 73 inside isolated call.
    let opts_site = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O2,
        trap_mode: TrapMode::TrapSite,
        tree_shake: false,
        ..Default::default()
    };
    let emitted = emit_module_with_trap_sources(&m, &opts_site, None, Some(&sources)).expect("emit");
    let dir = temp_dir("o2_line");
    let json_path = dir.join("o2.traps.json");
    fs::write(&json_path, emitted.trap_table.to_json()).expect("write json");
    let exe = dir.join("o2_line");
    let harness = r#"
#include <stdio.h>
#include <stdlib.h>
#include <stdint.h>
extern int64_t div_checked(int64_t a, int64_t b);
static void call_div(void *p) { (void)p; (void)div_checked(10, 0); }
int main(int argc, char **argv) {
    if (argc < 2) return 2;
    FILE *fp = fopen(argv[1], "rb"); if (!fp) return 3;
    fseek(fp, 0, SEEK_END); long sz = ftell(fp); fseek(fp, 0, SEEK_SET);
    char *json = (char *)malloc((size_t)sz + 1);
    if (fread(json, 1, (size_t)sz, fp) != (size_t)sz) return 4;
    json[sz] = '\0'; fclose(fp);
    __slime_task_set_traps_json(json);
    SlimeTaskError err;
    int rc = __slime_task_run_isolated(1, call_div, NULL, NULL, NULL, &err);
    printf("rc=%d code=%d line=%u file=%s\n", rc, err.trap_code, err.line, err.file);
    free(json);
    return (rc == 1 && err.trap_code == 2 && err.line == 73) ? 0 : 1;
}
"#;
    compile_native(&emitted.llvm_ir, &exe, &opts_site, Some(harness)).expect("compile");
    let out = Command::new(&exe).arg(&json_path).output().expect("run");
    assert!(
        out.status.success(),
        "O2 TrapSite line failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    // 2) TrapCode mode main trap exits 102 and prints clear message to stderr.
    let opts_code = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O2,
        trap_mode: TrapMode::TrapCode,
        tree_shake: false,
        ..Default::default()
    };
    let emitted_code = emit_module_with_trap_sources(&m, &opts_code, None, None).expect("emit");
    let exe_code = dir.join("main_div");
    compile_native(
        &emitted_code.llvm_ir,
        &exe_code,
        &opts_code,
        Some("extern long main_div(void); int main(void) { return (int)main_div(); }"),
    )
    .expect("compile code");
    let out_code = Command::new(&exe_code).output().expect("run code");
    assert_eq!(out_code.status.code(), Some(102));
    println!(
        "main_div TrapCode exit={:?} stderr={:?}",
        out_code.status.code(),
        String::from_utf8_lossy(&out_code.stderr)
    );
    let _ = fs::remove_dir_all(&dir);
    assert!(
        !out_code.stderr.is_empty(),
        "main trap in TrapCode mode exited 102 with empty stderr (no clear message)"
    );
}

#[test]
fn review_native_shim_o2_real_lock_acquire_not_deadlocked_on_trap() {
    let mut m = Module::new("c04_rev_nat_lock_acq");
    let sp = Span::new(0, 1, 2);
    let mut lk_new_i = Function::new("lk_new_i", Type::U64, sp);
    lk_new_i.add_param("v", Type::U64, false, sp);
    lk_new_i.intrinsic = Some(MirIntrinsic::LockNew { elem_ty: Type::U64 });
    let lk_new_id = m.add_function(lk_new_i);

    let mut lk_acq_i = Function::new("lk_acq_i", Type::Unit, sp);
    lk_acq_i.add_param("h", Type::U64, false, sp);
    lk_acq_i.intrinsic = Some(MirIntrinsic::LockAcquire);
    let lk_acq_id = m.add_function(lk_acq_i);

    let mut holder = Function::new("holder_trap", Type::Unit, sp);
    holder.is_pub = true;
    let hp = holder.add_param("h", Type::U64, false, sp);
    let b0 = holder.add_block();
    let b1 = holder.add_block();
    holder.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(lk_acq_id),
        args: vec![Operand::Copy(Place::local(hp))],
        dst: None,
        next: b1,
        span: sp,
    });
    holder.block_mut(b1).set_term(Terminator::Trap {
        code: TrapCode::OutOfBounds,
        span: sp,
    });
    m.add_function(holder);

    let mut mk = Function::new("mk_lock", Type::U64, sp);
    mk.is_pub = true;
    let mp = mk.add_param("v", Type::U64, false, sp);
    let mr = mk.add_local("_ret", Type::U64, true, sp);
    let mb0 = mk.add_block();
    let mb1 = mk.add_block();
    mk.block_mut(mb0).set_term(Terminator::Call {
        callee: Operand::FuncRef(lk_new_id),
        args: vec![Operand::Copy(Place::local(mp))],
        dst: Some(Place::local(mr)),
        next: mb1,
        span: sp,
    });
    mk.block_mut(mb1).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(mr)),
        span: sp,
    });
    m.add_function(mk);

    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O2,
        trap_mode: TrapMode::TrapSite,
        tree_shake: false,
        ..Default::default()
    };
    let emitted = emit_module_with_trap_sources(&m, &opts, None, None).expect("emit");
    let dir = temp_dir("nat_lock_acq");
    let exe = dir.join("nat_lock_acq");
    let harness = r#"
#include <stdio.h>
#include <stdint.h>
extern uint64_t mk_lock(uint64_t v);
extern void holder_trap(uint64_t h);
static void run_holder(void *p) { holder_trap(*(uint64_t *)p); }
int main(void) {
    uint64_t h = mk_lock(42);
    SlimeTaskError err;
    int rc = __slime_task_run_isolated(1, run_holder, &h, NULL, NULL, &err);
    uint64_t *hdr = (uint64_t *)(uintptr_t)h;
    printf("rc=%d poisoned_locks=%u hdr2=%llu\n", rc, err.poisoned_locks, (unsigned long long)hdr[2]);
    return (rc == 1 && err.poisoned_locks == 1 && hdr[2] == 3) ? 0 : 1;
}
"#;
    compile_native(&emitted.llvm_ir, &exe, &opts, Some(harness)).expect("compile");
    let out = Command::new(&exe).output().expect("run");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "real compiled native LockAcquire + trap was NOT auto-registered/poisoned: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
