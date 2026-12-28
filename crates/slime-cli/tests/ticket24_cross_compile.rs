//! Regression tests for Ticket 24 (issue #7 items 7 and 13):
//! - Cross-package struct/enum/handle names emit as `<pkg>_<Name>` (e.g. `shapes_Spot`)
//!   in C and Windows MSVC headers instead of `__pkg_shapes__Spot`.
//! - `--target-triple` cross-compiles native executables cleanly without x86 intrinsics
//!   on ARM64, and produces linked PE32+ `.exe` artifacts for MinGW Windows targets.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::SystemTime;

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let nonce = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .expect("unix time")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "slime-t24-{label}-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn write(&self, rel: &str, content: &str) -> PathBuf {
        let path = self.0.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(&path, content).expect("write fixture");
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn slime() -> Command {
    Command::new(env!("CARGO_BIN_EXE_slime"))
}

fn has_tool(name: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|dirs| {
        std::env::split_paths(&dirs).any(|d| d.join(name).is_file())
    })
}

fn run_ok(cmd: &mut Command, label: &str) -> String {
    let out = cmd.output().unwrap_or_else(|e| panic!("failed to run {label}: {e}"));
    assert!(
        out.status.success(),
        "{label} failed ({}):\nstdout: {}\nstderr: {}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn make_shapes_consumer(dir: &TempDir, extra_root_items: &str) -> PathBuf {
    dir.write(
        "shapes/slime.toml",
        "[package]\nname = \"shapes\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n\n[lib]\npath = \"src/lib.slime\"\n",
    );
    dir.write(
        "shapes/src/lib.slime",
        r#"@copy
pub struct Spot { pub x: f32, pub y: f32 }
pub fn spot(x: f32) -> Spot { Spot { x, y: 1.0 } }
"#,
    );
    dir.write(
        "app/slime.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n\n[lib]\npath = \"src/lib.slime\"\n\n[dependencies]\nshapes = { path = \"../shapes\" }\n",
    );
    dir.write(
        "app/src/lib.slime",
        &format!(
            "use shapes.{{Spot, spot}}\n{extra_root_items}\npub fn reach(x: f32) -> Spot {{ spot(x) }}\n"
        ),
    );
    dir.0.join("app")
}

#[test]
fn c_symbol_name_demangles_pkg_and_module_prefixes_only() {
    use slime_interop::c_symbol_name;
    assert_eq!(c_symbol_name("__pkg_shapes__Spot"), "shapes_Spot");
    assert_eq!(c_symbol_name("__module_6_shapes_3_geo_4_Spot"), "shapes_geo_Spot");
    assert_eq!(c_symbol_name("Spot"), "Spot");
    assert_eq!(c_symbol_name("_Private"), "_Private");
    assert_eq!(c_symbol_name("user__double"), "user__double");
}

#[test]
fn cross_package_struct_builds_for_c_and_windows_msvc_as_shapes_spot() {
    let dir = TempDir::new("pkg-struct");
    let app = make_shapes_consumer(&dir, "");

    let c_out = dir.0.join("c_out");
    run_ok(
        slime().args(["build"]).arg(&app).args(["--target", "c", "--lib", "--release", "--out"]).arg(&c_out),
        "build c lib with cross-package struct",
    );
    let c_hdr = fs::read_to_string(c_out.join("app.h")).expect("read app.h");
    assert!(c_hdr.contains("typedef struct shapes_Spot"), "missing shapes_Spot in:\n{c_hdr}");
    assert!(!c_hdr.contains("__pkg_shapes__Spot"), "leaked internal prefix in:\n{c_hdr}");
    run_ok(
        Command::new("clang")
            .current_dir(&c_out)
            .args(["-std=c11", "-Wall", "-Wextra", "-Werror", "-x", "c", "-fsyntax-only", "app.h"]),
        "clang C11 header check",
    );

    let win_out = dir.0.join("win_out");
    run_ok(
        slime().args(["build"]).arg(&app).args(["--target", "windows-x86_64-msvc", "--lib", "--release", "--out"]).arg(&win_out),
        "build windows-x86_64-msvc lib with cross-package struct",
    );
    assert!(win_out.join("app.obj").is_file());
    assert!(win_out.join("app.lib").is_file());
    let win_hdr = fs::read_to_string(win_out.join("app.h")).expect("read windows app.h");
    assert!(win_hdr.contains("typedef struct shapes_Spot"));
    assert!(!win_hdr.contains("__pkg_shapes__Spot"));
    run_ok(
        Command::new("clang")
            .current_dir(&win_out)
            .args(["-target", "x86_64-pc-windows-msvc", "-std=c11", "-Wall", "-Wextra", "-Werror", "-x", "c", "-fsyntax-only", "app.h"]),
        "clang MSVC header check",
    );
}

#[test]
fn cross_package_struct_collision_with_root_type_is_rejected() {
    let dir = TempDir::new("pkg-collision");
    let app = make_shapes_consumer(
        &dir,
        "@copy\npub struct shapes_Spot { pub z: f32 }\npub fn local(z: f32) -> shapes_Spot { shapes_Spot { z } }",
    );
    let out = slime()
        .args(["build"])
        .arg(&app)
        .args(["--target", "c", "--lib", "--release", "--out"])
        .arg(dir.0.join("out"))
        .output()
        .expect("run slime build");
    assert!(!out.status.success(), "expected duplicate C identifier error");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("shapes_Spot"), "expected collision name in stderr:\n{stderr}");
}

#[test]
fn target_triple_cli_validation_rejects_bad_combinations() {
    let dir = TempDir::new("cli-val");
    let src = dir.write("main.slime", "fn main() -> i32 { 0 }\n");
    for (args, expected) in [
        (vec!["--target-triple", "invalid"], "invalid target triple"),
        (vec!["--target", "web", "--target-triple", "aarch64-unknown-linux-gnu"], "--target-triple requires --target native"),
        (vec!["--target", "native", "--target-triple", "aarch64-unknown-linux-gnu", "--target-cpu", "x86-64-v3"], "x86-64-v3"),
        (vec!["--target", "native", "--target-triple", "x86_64-unknown-linux-gnu", "--target-cpu", "apple-m1"], "apple-m1"),
    ] {
        let out = slime()
            .arg("build")
            .arg(&src)
            .args(&args)
            .arg("--out")
            .arg(dir.0.join("out"))
            .output()
            .expect("run slime build");
        assert!(!out.status.success(), "expected failure for {args:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains(expected), "expected `{expected}` in stderr:\n{stderr}");
    }
}

#[test]
fn aarch64_ir_omits_x86_intrinsics_and_uses_sat_cast() {
    let src = r#"
fn cast_f32(x: f32) -> i32 { x.trunc_i32() }
fn cast_f64(y: f64) -> i64 { y.trunc_i64() }
fn main() -> i32 {
    let a = cast_f32(40.7)
    let b = cast_f64(2.9)
    if a + b.to_i32() == 42 { 0 } else { 1 }
}
"#;
    let mut sources = slime_diagnostics::SourceMap::new();
    let fid = sources.add_file("cast.slime", src);
    let parsed = slime_syntax::parse_with_edition(fid, src, slime_syntax::Edition::V05);
    assert!(parsed.diagnostics.is_empty());
    let hir = slime_hir::lower_module(slime_hir::ModuleId(0), &parsed.module);
    assert!(!hir.diagnostics.has_errors());
    let check = slime_check::check_module(&hir);
    assert!(!check.diagnostics.has_errors());
    let mir = slime_lower::lower_to_mir_with_profile("cast", &hir, &check, slime_lower::BuildProfile::Release)
        .expect("lower mir");
    let opts = slime_llvm::CodegenOptions {
        target: slime_llvm::Target::Native,
        native_triple: "aarch64-unknown-linux-gnu".to_owned(),
        profile: slime_mir::BuildProfile::Release,
        opt_level: slime_llvm::OptLevel::O3,
        ..slime_llvm::CodegenOptions::default()
    };
    let emitted = slime_llvm::emit::emit_module_with_sources(&mir, &opts, Some(&sources)).expect("emit arm64 ir");
    assert!(emitted.llvm_ir.contains("target triple = \"aarch64-unknown-linux-gnu\""));
    assert!(!emitted.llvm_ir.contains("llvm.x86."), "found x86 intrinsic in ARM64 IR:\n{}", emitted.llvm_ir);
    assert!(emitted.llvm_ir.contains("@llvm.fptosi.sat.i32.f32"), "missing f32 sat cast");
    assert!(emitted.llvm_ir.contains("@llvm.fptosi.sat.i64.f64"), "missing f64 sat cast");
}

#[test]
fn cross_compile_all_available_targets() {
    let dir = TempDir::new("cross-bins");
    let src = dir.write(
        "app.slime",
        r#"
fn cast_f32(x: f32) -> i32 { x.trunc_i32() }
fn cast_f64(y: f64) -> i64 { y.trunc_i64() }
fn main() -> i32 {
    let a = cast_f32(40.7)
    let b = cast_f64(2.9)
    if a + b.to_i32() == 42 { 0 } else { 1 }
}
"#,
    );

    if cfg!(all(target_arch = "x86_64", target_os = "linux")) || has_tool("x86_64-linux-gnu-gcc") {
        let out = dir.0.join("x64");
        run_ok(
            slime().args(["build"]).arg(&src).args(["--target", "native", "--target-triple", "x86_64-unknown-linux-gnu", "--release", "--out"]).arg(&out),
            "build x86_64-unknown-linux-gnu",
        );
        let bytes = fs::read(out.join("app")).expect("read x64 bin");
        assert!(bytes.starts_with(b"\x7fELF"), "expected ELF header");
        assert_eq!(u16::from_le_bytes([bytes[18], bytes[19]]), 62, "expected EM_X86_64");
        if cfg!(all(target_arch = "x86_64", target_os = "linux")) {
            run_ok(&mut Command::new(out.join("app")), "run x86_64 binary");
        }
    }

    if has_tool("aarch64-linux-gnu-gcc") {
        let out = dir.0.join("arm64");
        run_ok(
            slime().args(["build"]).arg(&src).args(["--target", "native", "--target-triple", "aarch64-unknown-linux-gnu", "--release", "--emit-llvm", "--out"]).arg(&out),
            "build aarch64-unknown-linux-gnu",
        );
        let bytes = fs::read(out.join("app")).expect("read arm64 bin");
        assert!(bytes.starts_with(b"\x7fELF"), "expected ELF header");
        assert_eq!(u16::from_le_bytes([bytes[18], bytes[19]]), 183, "expected EM_AARCH64");
        let ir = fs::read_to_string(out.join("app.ll")).expect("read arm64 ir");
        assert!(!ir.contains("llvm.x86."), "ARM64 IR must not contain llvm.x86.*");
        assert!(ir.contains("llvm.fptosi.sat."));
    }

    if has_tool("x86_64-w64-mingw32-gcc") {
        let out = dir.0.join("win");
        run_ok(
            slime().args(["build"]).arg(&src).args(["--target", "native", "--target-triple", "x86_64-pc-windows-gnu", "--release", "--out"]).arg(&out),
            "build x86_64-pc-windows-gnu",
        );
        let exe = out.join("app.exe");
        assert!(exe.is_file(), "expected linked app.exe");
        let bytes = fs::read(&exe).expect("read PE exe");
        assert!(slime_interop::is_pe_executable(&bytes), "expected valid PE32+ executable");
        let rep = slime_interop::parse_pe_size("app.exe", &bytes).expect("parse PE size");
        assert!(rep.code_bytes > 0, "expected non-empty code section");
    }
}
