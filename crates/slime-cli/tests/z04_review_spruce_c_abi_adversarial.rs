//! Blind adversarial tests for PR #544 (`[[bin]] --target c` `AbiExports::ExplicitOnly`
//! preserving `E0611` on `@export` and `[lib]`/`--lib`, plus `std/forks.slime` slot 56).

use std::fs;
use std::path::Path;
use std::process::Command;

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn temp_pkg(name: &str, toml: &str, src_rel: &str, src: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "slime_z04_spruce_{name}_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    let src_path = dir.join(src_rel);
    if let Some(parent) = src_path.parent() {
        fs::create_dir_all(parent).expect("create src dir");
    }
    fs::write(dir.join("slime.toml"), toml).expect("write slime.toml");
    fs::write(&src_path, src).expect("write source");
    dir
}

fn run_build_c(pkg_dir: &Path, src_rel: &str, out_dir: &Path, extra_args: &[&str]) -> std::process::Output {
    let _ = fs::remove_dir_all(out_dir);
    fs::create_dir_all(out_dir).expect("create out dir");
    Command::new(slime_bin())
        .args(["build"])
        .arg(pkg_dir.join(src_rel))
        .args(["--target", "c", "--out"])
        .arg(out_dir)
        .args(extra_args)
        .output()
        .expect("run slime build --target c")
}

fn combined(out: &std::process::Output) -> String {
    format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

#[test]
fn bin_pkg_target_c_allows_internal_pub_string_fn() {
    let dir = temp_pkg(
        "bin_ok",
        "[package]\nname = \"binok\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[[bin]]\nname = \"binok\"\npath = \"src/main.slime\"\n",
        "src/main.slime",
        "pub fn helper(take s: String) -> String {\n    s\n}\n\npub fn main() -> i32 {\n    let s = helper(String.from(\"ok\"))\n    if s.len() == 2usize { 0 } else { 1 }\n}\n",
    );
    let out_dir = dir.join("out");
    let out = run_build_c(&dir, "src/main.slime", &out_dir, &[]);
    let msg = combined(&out);
    let _ = fs::remove_dir_all(&dir);
    assert!(out.status.success(), "[[bin]] --target c with internal pub fn(String) must succeed:\n{msg}");
}

#[test]
fn bin_pkg_target_c_still_rejects_export_string_fn_with_e0611() {
    let dir = temp_pkg(
        "bin_export_e0611",
        "[package]\nname = \"binexp\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[[bin]]\nname = \"binexp\"\npath = \"src/main.slime\"\n",
        "src/main.slime",
        "@export\npub fn bad_export(take s: String) -> String {\n    s\n}\n\npub fn main() -> i32 {\n    0\n}\n",
    );
    let out_dir = dir.join("out");
    let out = run_build_c(&dir, "src/main.slime", &out_dir, &[]);
    let msg = combined(&out);
    let _ = fs::remove_dir_all(&dir);
    assert!(!out.status.success(), "@export fn(String) in [[bin]] --target c must fail");
    assert!(msg.contains("E0611"), "expected E0611 on @export fn(String):\n{msg}");
}

#[test]
fn lib_pkg_and_lib_flag_target_c_still_reject_pub_string_fn_with_e0611() {
    let lib_dir = temp_pkg(
        "lib_e0611",
        "[package]\nname = \"libbad\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[lib]\npath = \"src/lib.slime\"\n",
        "src/lib.slime",
        "pub fn bad_lib(take s: String) -> String {\n    s\n}\n",
    );
    let lib_out = run_build_c(&lib_dir, "src/lib.slime", &lib_dir.join("out"), &[]);
    let lib_msg = combined(&lib_out);
    let _ = fs::remove_dir_all(&lib_dir);
    assert!(!lib_out.status.success(), "[lib] --target c with pub fn(String) must fail");
    assert!(lib_msg.contains("E0611"), "expected E0611 on [lib] --target c:\n{lib_msg}");

    let bin_flag_dir = temp_pkg(
        "bin_lib_flag_e0611",
        "[package]\nname = \"binlib\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[[bin]]\nname = \"binlib\"\npath = \"src/main.slime\"\n",
        "src/main.slime",
        "pub fn bad_lib(take s: String) -> String {\n    s\n}\n\npub fn main() -> i32 {\n    0\n}\n",
    );
    let flag_out = run_build_c(&bin_flag_dir, "src/main.slime", &bin_flag_dir.join("out"), &["--lib"]);
    let flag_msg = combined(&flag_out);
    let _ = fs::remove_dir_all(&bin_flag_dir);
    assert!(!flag_out.status.success(), "[[bin]] --target c --lib with pub fn(String) must fail");
    assert!(flag_msg.contains("E0611"), "expected E0611 on --target c --lib:\n{flag_msg}");
}

#[test]
fn hybrid_bin_and_lib_pkg_target_c_keeps_public_fallback_e0611() {
    let dir = temp_pkg(
        "hybrid_e0611",
        "[package]\nname = \"hybrid\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[lib]\npath = \"src/lib.slime\"\n\n[[bin]]\nname = \"hybrid\"\npath = \"src/main.slime\"\n",
        "src/main.slime",
        "pub fn bad_pub(take s: String) -> String {\n    s\n}\n\npub fn main() -> i32 {\n    0\n}\n",
    );
    fs::write(dir.join("src/lib.slime"), "pub fn ok_lib() -> i32 { 1 }\n").expect("write lib");
    let out = run_build_c(&dir, "src/main.slime", &dir.join("out"), &[]);
    let msg = combined(&out);
    let _ = fs::remove_dir_all(&dir);
    assert!(!out.status.success(), "hybrid [lib]+[[bin]] --target c must stay PublicFallback");
    assert!(msg.contains("E0611"), "expected E0611 on hybrid [lib]+[[bin]] --target c:\n{msg}");
}
