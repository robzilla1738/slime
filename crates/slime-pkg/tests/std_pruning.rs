//! Regression tests for package-mode `std` pruning and cross-package re-exports.

use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use slime_pkg::{compile_package, mangle_sym, CompilePkgOptions};
use slime_vm::{Value, Vm};

fn temp_workspace(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "slime_pkg_std_prune_{label}_{}_{nanos}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("src")).expect("create src");
    dir
}

fn write_pkg(dir: &std::path::Path, name: &str, deps: &str, src: &str) {
    fs::create_dir_all(dir.join("src")).expect("create src");
    fs::write(
        dir.join("slime.toml"),
        format!("[package]\nname = \"{name}\"\nedition = \"0.5\"\n{deps}\n"),
    )
    .expect("write slime.toml");
    fs::write(dir.join("src/lib.slime"), src).expect("write src/lib.slime");
}

#[test]
fn package_mode_prunes_named_std_imports_and_keeps_implicit_helpers() {
    let root = temp_workspace("named");
    write_pkg(
        &root,
        "app",
        "",
        r#"
use std.utf8.{to_lower_ascii}
pub fn run(b: u8) -> u8 {
    let mut s = String.new()
    s.push_u64_dec(42u64)
    to_lower_ascii(b)
}
"#,
    );
    let pkg = compile_package(&root, &CompilePkgOptions::default()).expect("compile");
    let _ = fs::remove_dir_all(&root);

    let keep = mangle_sym("std.utf8", "to_lower_ascii");
    let drop = mangle_sym("std.utf8", "encode_utf8_scalar");
    assert!(pkg.hir.fns.values().any(|f| f.name == keep));
    assert!(!pkg.hir.fns.values().any(|f| f.name == drop));
    assert!(!pkg.hir.structs.values().any(|s| s.name.ends_with("Utf8Decoder")));
    assert!(pkg.hir.fns.values().any(|f| f.from_std && f.name == "push_u64_dec"));
    assert!(!pkg.hir.fns.values().any(|f| f.from_std && f.name == "to_uppercase"));

    let mut vm = Vm::new(&pkg.mir);
    assert_eq!(vm.call_by_name("run", vec![Value::U32(b'A' as u32)]), Ok(Value::U32(b'a' as u32)));
}

#[test]
fn package_mode_validates_missing_std_export_against_unpruned_table() {
    let root = temp_workspace("missing");
    write_pkg(
        &root,
        "app",
        "",
        "use std.http.{nonexistent}\npub fn main() {}\n",
    );
    let err = compile_package(&root, &CompilePkgOptions::default()).expect_err("must fail");
    let _ = fs::remove_dir_all(&root);
    assert!(
        err.iter().any(|d| d.code.as_ref().map(|c| c.as_str()) == Some("E0203")),
        "expected E0203, got {err:?}"
    );
}

#[test]
fn package_mode_keeps_pub_glob_reexports_and_intrinsic_std_helpers() {
    let base = temp_workspace("reexport");
    let dep = base.join("dep");
    let app = base.join("app");
    write_pkg(&dep, "dep", "", "pub use std.utf8.*\n");
    write_pkg(
        &app,
        "app",
        "[dependencies]\ndep = { path = \"../dep\" }\n",
        r#"
use dep.{to_lower_ascii}
pub fn run() -> u8 {
    let mut m: Map<u32, u32> = Map.new()
    m.insert(1u32, 2u32)
    let _ks = m.keys()
    let _ = m.remove(1u32)
    to_lower_ascii(65u8)
}
"#,
    );
    let pkg = compile_package(&app, &CompilePkgOptions::default()).expect("compile reexport");
    let _ = fs::remove_dir_all(&base);

    assert!(pkg.hir.embedded_fn("map", "erase_index").is_some());
    let mut vm = Vm::new(&pkg.mir);
    assert_eq!(vm.call_by_name("run", vec![]), Ok(Value::U32(97)));
}
