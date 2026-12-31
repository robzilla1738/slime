//! Independent adversarial review tests for C01 PR-1 (`slime_trusted_wrappers.h` wiring).

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use slime_llvm::containment::native_containment_shim_c;
use slime_llvm::{compile_native, CodegenOptions, OptLevel, Target, TrapMode};

fn unique_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "slime_c01_pr1_rev_{tag}_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir");
    d
}

fn rt_c_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../runtime/slime-rt-c")
}

#[test]
fn non_task_trap_site_shim_routes_all_five_and_unsite_trap_through_wrappers() {
    let dir = unique_dir("nontask_probe");
    let exe = dir.join("probe");
    let src = dir.join("probe.c");
    let rt_dir = rt_c_dir();

    fs::write(
        dir.join("slime_trusted_wrappers.h"),
        r#"#include "slime_rt.h"
static int g_wrap_trap_site = 0;
static int g_wrap_set_site = 0;
static int g_wrap_push = 0;
static int g_wrap_frame_site = 0;
static int g_wrap_restore = 0;
static uint32_t g_last_site = 0;
static inline void slime_wrap_trap_site(int32_t c, uint32_t s, uint64_t v0, uint64_t v1) {
    g_wrap_trap_site++;
    g_last_site = s;
    slime_trap_site(c, s, v0, v1);
}
static inline void slime_wrap_set_trap_site_id(uint32_t s) {
    g_wrap_set_site++;
    slime_set_trap_site_id(s);
}
static inline uint32_t slime_wrap_frame_push(uint32_t f) {
    g_wrap_push++;
    return slime_frame_push(f);
}
static inline void slime_wrap_frame_set_site(uint32_t d, uint32_t s) {
    g_wrap_frame_site++;
    slime_frame_set_site(d, s);
}
static inline void slime_wrap_frame_restore(uint32_t d) {
    g_wrap_restore++;
    slime_frame_restore(d);
}
"#,
    )
    .expect("write shadow header");

    let shim = native_containment_shim_c(true, false);
    fs::write(
        &src,
        format!(
            r#"#include <stdio.h>
#include <stdlib.h>
{shim}
static void on_trap(int32_t code, const char *msg, const char *file, uint32_t line) {{
    (void)msg; (void)file; (void)line;
    if (g_wrap_trap_site == 1 && g_wrap_set_site == 1 && g_wrap_push == 1 &&
        g_wrap_frame_site == 1 && g_wrap_restore == 1 &&
        g_last_site == 0xffffffffu && code == 5) {{
        _Exit(0);
    }}
    fprintf(stderr, "bad counts: trap=%d set=%d push=%d fsite=%d restore=%d last=%u code=%d\n",
            g_wrap_trap_site, g_wrap_set_site, g_wrap_push,
            g_wrap_frame_site, g_wrap_restore, g_last_site, code);
    _Exit(2);
}}
int main(void) {{
    slime_set_trap_handler(on_trap);
    uint32_t d = __slime_frame_push(1);
    __slime_frame_set_site(d, 2);
    __slime_set_trap_site_id(2);
    __slime_frame_restore(d);
    __slime_trap(5);
    return 1;
}}
"#
        ),
    )
    .expect("write probe");

    let cc = Command::new("clang")
        .args(["-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", "-I"])
        .arg(&dir)
        .arg("-I")
        .arg(&rt_dir)
        .arg(&src)
        .arg(rt_dir.join("slime_rt.c"))
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("clang");
    assert!(
        cc.status.success(),
        "non-task probe compile failed:\n{}",
        String::from_utf8_lossy(&cc.stderr)
    );
    let run = Command::new(&exe).output().expect("run");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        run.status.success(),
        "non-task probe failed ({:?}):\n{}",
        run.status,
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn task_isolated_unwind_invokes_wrapped_frame_push_and_restore() {
    let dir = unique_dir("task_unwind_probe");
    let exe = dir.join("probe");
    let src = dir.join("probe.c");
    let rt_dir = rt_c_dir();

    fs::write(
        dir.join("slime_trusted_wrappers.h"),
        r#"#include "slime_rt.h"
static int g_wrap_push = 0;
static int g_wrap_restore = 0;
static int g_wrap_trap_site = 0;
static inline void slime_wrap_trap_site(int32_t c, uint32_t s, uint64_t v0, uint64_t v1) {
    g_wrap_trap_site++;
    slime_trap_site(c, s, v0, v1);
}
static inline void slime_wrap_set_trap_site_id(uint32_t s) { slime_set_trap_site_id(s); }
static inline uint32_t slime_wrap_frame_push(uint32_t f) {
    g_wrap_push++;
    return slime_frame_push(f);
}
static inline void slime_wrap_frame_set_site(uint32_t d, uint32_t s) { slime_frame_set_site(d, s); }
static inline void slime_wrap_frame_restore(uint32_t d) {
    g_wrap_restore++;
    slime_frame_restore(d);
}
"#,
    )
    .expect("write shadow header");

    let shim = native_containment_shim_c(true, true);
    fs::write(
        &src,
        format!(
            r#"#include <stdio.h>
#include <stdlib.h>
{shim}
static void noop_cleanup(void *ctx) {{ (void)ctx; }}
static void task_trap(void *ctx) {{
    (void)ctx;
    __slime_task_push_cleanup(noop_cleanup, NULL);
    __slime_trap_site(3, 1, 10, 20);
}}
int main(void) {{
    SlimeTaskError err;
    int rc = __slime_task_run_isolated(9, task_trap, NULL, NULL, NULL, &err);
    // Expect: push=1 (saved_rt_depth), restore=3 (before setjmp, after setjmp, after cleanup).
    if (rc == 1 && err.trap_code == 3 && err.cleanup_ran == 1 &&
        g_wrap_push == 1 && g_wrap_restore == 3 && g_wrap_trap_site == 0) {{
        return 0;
    }}
    fprintf(stderr, "rc=%d code=%d cleanup=%u push=%d restore=%d trap=%d\n",
            rc, err.trap_code, err.cleanup_ran, g_wrap_push, g_wrap_restore, g_wrap_trap_site);
    return 1;
}}
"#
        ),
    )
    .expect("write probe");

    let cc = Command::new("clang")
        .args(["-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", "-I"])
        .arg(&dir)
        .arg("-I")
        .arg(&rt_dir)
        .arg(&src)
        .arg(rt_dir.join("slime_rt.c"))
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("clang");
    assert!(
        cc.status.success(),
        "task unwind probe compile failed:\n{}",
        String::from_utf8_lossy(&cc.stderr)
    );
    let run = Command::new(&exe).output().expect("run");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        run.status.success(),
        "task unwind probe failed ({:?}):\n{}",
        run.status,
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn compile_native_debug_trap_site_and_task_runtime_stage_wrappers_cleanly() {
    let dir = unique_dir("debug_task_e2e");
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O0,
        trap_mode: TrapMode::TrapSite,
        ..Default::default()
    };
    let debug_flag = if opts.native_triple.contains("windows-msvc") {
        "!{i32 2, !\"CodeView\", i32 1}"
    } else {
        "!{i32 7, !\"Dwarf Version\", i32 4}"
    };
    let ir = format!(
        r#"target triple = "{}"
declare void @__slime_trap_site(i32, i32, i64, i64) cold noreturn nounwind
declare i32 @__slime_frame_push(i32) nounwind
declare void @__slime_frame_restore(i32) nounwind

define void @boom() nounwind uwtable(sync) {{
  call void @__slime_trap_site(i32 2, i32 0, i64 1, i64 0)
  unreachable
}}

!llvm.dbg.cu = !{{!0}}
!llvm.module.flags = !{{!2, !3}}
!0 = distinct !DICompileUnit(language: DW_LANG_C99, file: !1, isOptimized: false, runtimeVersion: 0, emissionKind: FullDebug)
!1 = !DIFile(filename: "dbg.slime", directory: "/tmp")
!2 = {debug_flag}
!3 = !{{i32 2, !"Debug Info Version", i32 3}}
"#,
        opts.native_triple
    );
    let harness = r#"
extern void boom(void);
static void run_boom(void *p) { (void)p; boom(); }
int main(void) {
    SlimeTaskError err;
    int rc = __slime_task_run_isolated(1, run_boom, NULL, NULL, NULL, &err);
    return (rc == 1 && err.trap_code == 2) ? 0 : 1;
}
"#;
    let out = dir.join("dbg_task_bin");
    let artifact = compile_native(&ir, &out, &opts, Some(harness)).expect("compile debug TrapSite+task");
    assert!(
        artifact.debug_harness.is_some(),
        "expected debug shim harness path to be retained"
    );
    let run = Command::new(&artifact.path).output().expect("run");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        run.status.success(),
        "debug TrapSite+task binary failed ({:?}):\n{}",
        run.status,
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn compile_native_trap_code_keeps_zero_wrapper_and_rt_symbols() {
    let dir = unique_dir("trap_code_clean");
    let ir = r#"
declare void @__slime_trap(i32) cold noreturn nounwind
define i32 @main(i32 %argc) nounwind {
  %fail = icmp sgt i32 %argc, 1
  br i1 %fail, label %trap, label %ok
ok:
  ret i32 0
trap:
  call void @__slime_trap(i32 3)
  unreachable
}
"#;
    let out = dir.join("pure_trap_code");
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O2,
        trap_mode: TrapMode::TrapCode,
        ..Default::default()
    };
    let artifact = compile_native(ir, &out, &opts, None).expect("compile TrapCode");
    let pass = Command::new(&artifact.path).output().expect("run pass");
    assert_eq!(pass.status.code(), Some(0));
    let fail = Command::new(&artifact.path).arg("x").output().expect("run fail");
    assert_eq!(fail.status.code(), Some(103));
    let nm = Command::new("nm").arg(&artifact.path).output().expect("nm");
    let syms = String::from_utf8_lossy(&nm.stdout);
    let _ = fs::remove_dir_all(&dir);
    for forbidden in ["slime_trap_site", "slime_wrap_", "slime_prim_"] {
        assert!(
            !syms.contains(forbidden),
            "TrapCode binary unexpectedly contains symbol matching {forbidden}"
        );
    }
}

#[test]
fn trap_site_shim_compiles_for_32bit_supported_targets() {
    let rt_dir = rt_c_dir();
    let dir = unique_dir("ilp32_shim");
    let src = dir.join("shim.c");
    fs::write(&src, native_containment_shim_c(true, true)).expect("write shim");
    let mut failures = Vec::new();
    let triples: &[&str] = if cfg!(target_os = "macos") {
        &[
            "armv7-unknown-linux-gnueabihf",
            "riscv32-unknown-linux-gnu",
            "riscv32-unknown-none-elf",
            "i686-unknown-linux-gnu",
        ]
    } else {
        // Linux E2B image ships freestanding headers for bare-metal riscv32 only (no ILP32 glibc multilib).
        &["riscv32-unknown-none-elf"]
    };
    for triple in triples {
        let out = Command::new("clang")
            .args([
                "-target",
                triple,
                "-std=c11",
                "-DSLIME_FREESTANDING",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-pedantic",
                "-fsyntax-only",
                "-I",
            ])
            .arg(&rt_dir)
            .arg(&src)
            .output()
            .expect("clang 32-bit");
        if !out.status.success() {
            failures.push(format!(
                "{triple}:\n{}",
                String::from_utf8_lossy(&out.stderr)
            ));
        }
    }
    let _ = fs::remove_dir_all(&dir);
    assert!(
        failures.is_empty(),
        "PR-1 TrapSite shim regressed 32-bit targets (slime_rt.h alone passes):\n{}",
        failures.join("\n")
    );
}

#[test]
fn host_64bit_preserves_exact_layout_static_asserts() {
    let rt_dir = rt_c_dir();
    let out = Command::new("clang")
        .args(["-std=c11", "-E", "-I"])
        .arg(&rt_dir)
        .args(["-x", "c", "-"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .and_then(|mut child| {
            use std::io::Write;
            if let Some(mut stdin) = child.stdin.take() {
                stdin.write_all(b"#include \"slime_trusted_wrappers.h\"\n")?;
            }
            child.wait_with_output()
        })
        .expect("clang -E");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let pp = String::from_utf8_lossy(&out.stdout);
    for expected in [
        "sizeof(SlimeProvToken) == 16",
        "_Alignof(SlimeProvToken) == 8",
        "sizeof(SlimeUnionSlot) == 32",
        "_Alignof(SlimeUnionSlot) == 8",
    ] {
        assert!(pp.contains(expected), "missing 64-bit assertion: {expected}");
    }
}
