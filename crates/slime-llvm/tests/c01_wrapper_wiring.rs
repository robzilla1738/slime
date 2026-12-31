//! C01 PR-1 verification: `slime_trusted_wrappers.h` is wired into LLVM
//! native containment shims and staged by `slime-llvm`'s driver on `TrapSite`
//! builds without pulling runtime headers into pure `TrapCode` binaries.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use slime_llvm::containment::native_containment_shim_c;
use slime_llvm::{compile_native, CodegenOptions, OptLevel, Target, TrapMode};

fn unique_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("slime_c01_wrap_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir");
    d
}

fn rt_c_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../runtime/slime-rt-c")
}

#[test]
fn trap_site_shims_route_all_runtime_calls_through_generated_wrappers() {
    for include_task in [false, true] {
        let shim = native_containment_shim_c(true, include_task);
        assert!(
            shim.contains("#include \"slime_trusted_wrappers.h\""),
            "TrapSite shim (task={include_task}) missing slime_trusted_wrappers.h include"
        );
        assert!(
            !shim.contains("#include \"slime_rt.h\""),
            "TrapSite shim (task={include_task}) still includes slime_rt.h directly"
        );
        for wrapped in [
            "slime_wrap_trap_site(",
            "slime_wrap_set_trap_site_id(",
            "slime_wrap_frame_push(",
            "slime_wrap_frame_set_site(",
            "slime_wrap_frame_restore(",
        ] {
            assert!(
                shim.contains(wrapped),
                "TrapSite shim (task={include_task}) missing call to {wrapped}"
            );
        }
        // Reject any direct unwrapped call (preceded by non-identifier char, not `__slime_`).
        for direct in [
            "slime_trap_site(",
            "slime_set_trap_site_id(",
            "slime_frame_push(",
            "slime_frame_set_site(",
            "slime_frame_restore(",
        ] {
            let has_direct = shim.match_indices(direct).any(|(idx, _)| {
                shim[..idx]
                    .chars()
                    .next_back()
                    .is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_'))
            });
            assert!(
                !has_direct,
                "TrapSite shim (task={include_task}) bypassed wrapper via direct {direct}"
            );
        }
    }

    for include_task in [false, true] {
        let slim = native_containment_shim_c(false, include_task);
        assert!(
            !slim.contains("slime_trusted_wrappers.h") && !slim.contains("slime_rt.h"),
            "TrapCode shim (task={include_task}) must not pull in slime_rt.h/wrappers"
        );
    }
}

#[test]
fn wrapper_probe_executes_all_five_slime_wrap_entry_points() {
    let dir = unique_dir("probe");
    let exe = dir.join("probe");
    let probe_src = dir.join("probe.c");
    // Shadow slime_trusted_wrappers.h in `dir` with counting wrappers backed by real slime_rt.h.
    // If the shim ever bypassed any wrapper, the corresponding counter stays 0 and main fails.
    let rt_dir = rt_c_dir();
    fs::write(
        dir.join("slime_trusted_wrappers.h"),
        r#"#include "slime_rt.h"
static int g_wrap_trap_site = 0;
static int g_wrap_set_site = 0;
static int g_wrap_push = 0;
static int g_wrap_frame_site = 0;
static int g_wrap_restore = 0;
static inline void slime_wrap_trap_site(int32_t c, uint32_t s, uint64_t v0, uint64_t v1) {
    g_wrap_trap_site++;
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
    .expect("write probe header");

    let shim = native_containment_shim_c(true, true);
    fs::write(
        &probe_src,
        format!(
            r#"#include <stdio.h>
#include <stdlib.h>
{shim}
static int g_seen_trap = 0;
static void on_trap(int32_t code, const char *msg, const char *file, uint32_t line) {{
    (void)msg; (void)file; (void)line;
    g_seen_trap = code;
    if (g_wrap_trap_site == 1 && g_wrap_set_site == 1 && g_wrap_push == 1 &&
        g_wrap_frame_site == 1 && g_wrap_restore == 1 && g_seen_trap == 3) {{
        _Exit(0);
    }}
    fprintf(stderr, "wrapper counts: trap=%d set=%d push=%d fsite=%d restore=%d code=%d\n",
            g_wrap_trap_site, g_wrap_set_site, g_wrap_push,
            g_wrap_frame_site, g_wrap_restore, g_seen_trap);
    _Exit(2);
}}
int main(void) {{
    slime_set_trap_handler(on_trap);
    uint32_t d = __slime_frame_push(7);
    __slime_frame_set_site(d, 9);
    __slime_set_trap_site_id(9);
    __slime_frame_restore(d);
    __slime_trap_site(3, 9, 1, 2);
    return 1;
}}
"#
        ),
    )
    .expect("write probe c");

    let cc = Command::new("clang")
        .args(["-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", "-I"])
        .arg(&dir)
        .arg("-I")
        .arg(&rt_dir)
        .arg(&probe_src)
        .arg(rt_dir.join("slime_rt.c"))
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("clang probe");
    assert!(
        cc.status.success(),
        "probe compile failed:\n{}",
        String::from_utf8_lossy(&cc.stderr)
    );
    let run = Command::new(&exe).output().expect("run probe");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        run.status.success(),
        "probe failed (status={:?}):\n{}",
        run.status,
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn compile_native_trap_site_links_real_wrappers_and_traps_cleanly() {
    let dir = unique_dir("e2e");
    let ir = r#"
declare void @__slime_trap_site(i32, i32, i64, i64) cold noreturn nounwind
declare void @__slime_set_trap_site_id(i32) nounwind
declare i32 @__slime_frame_push(i32) nounwind
declare void @__slime_frame_set_site(i32, i32) nounwind
declare void @__slime_frame_restore(i32) nounwind

define i32 @main(i32 %argc) nounwind {
  %d = call i32 @__slime_frame_push(i32 0)
  call void @__slime_frame_set_site(i32 %d, i32 0)
  call void @__slime_set_trap_site_id(i32 0)
  %fail = icmp sgt i32 %argc, 1
  br i1 %fail, label %trap, label %ok
ok:
  call void @__slime_frame_restore(i32 %d)
  ret i32 0
trap:
  call void @__slime_trap_site(i32 3, i32 0, i64 5, i64 4)
  unreachable
}
"#;
    let out = dir.join("wrapped_trap_site");
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O2,
        trap_mode: TrapMode::TrapSite,
        ..Default::default()
    };
    let artifact = compile_native(ir, &out, &opts, None).expect("compile TrapSite");
    let pass = Command::new(&artifact.path).output().expect("run pass");
    assert_eq!(pass.status.code(), Some(0), "passing control must exit 0");

    let fail = Command::new(&artifact.path)
        .arg("boom")
        .output()
        .expect("run fail");
    let stderr = String::from_utf8_lossy(&fail.stderr);
    let _ = fs::remove_dir_all(&dir);
    assert_eq!(
        fail.status.code(),
        Some(3),
        "failing control must exit with TrapSite code 3, stderr={stderr}"
    );
    assert!(
        stderr.contains("bounds") || stderr.contains("BOUNDS") || stderr.contains("out of bounds"),
        "expected bounds trap diagnostic, got: {stderr}"
    );
}

#[test]
fn trap_site_wrappers_compile_cleanly_for_ilp32_freestanding_target() {
    let dir = unique_dir("ilp32");
    let src = dir.join("ilp32.c");
    fs::write(
        &src,
        r#"#include "slime_trusted_wrappers.h"
_Static_assert(sizeof(SlimeProvToken) == 16 && sizeof(SlimeUnionSlot) == 20, "ILP32 sizes");
int ok(void) { return slime_wrap_is_pow2(8u); }
"#,
    )
    .expect("write ilp32 test");
    let cc = Command::new("clang")
        .args([
            "-std=c11",
            "-DSLIME_FREESTANDING",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-pedantic",
            "-fsyntax-only",
            "-target",
            "riscv32-unknown-none-elf",
            "-I",
        ])
        .arg(rt_c_dir())
        .arg(&src)
        .output()
        .expect("clang ilp32");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        cc.status.success(),
        "ILP32 freestanding wrapper compile failed:\n{}",
        String::from_utf8_lossy(&cc.stderr)
    );
}
