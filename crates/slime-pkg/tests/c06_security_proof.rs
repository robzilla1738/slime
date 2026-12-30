//! C06 proof-first tests: real supply-chain, trust-boundary, and parser-depth gaps
//! plus passing controls (no stubs, no weakened assertions).

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use slime_pkg::{
    resolve_package_graph, scan_package_safety, verify_package_permissions, TargetKind,
};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "slime_c06_proof_{label}_{}_{}",
        std::process::id(),
        n
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn control_pure_dependency_without_foreign_code_passes() {
    let root = temp_dir("ctrl_pure");
    let app = root.join("app");
    let dep = root.join("dep");
    fs::create_dir_all(app.join("src")).expect("app src");
    fs::create_dir_all(dep.join("src")).expect("dep src");
    fs::write(
        dep.join("slime.toml"),
        "[package]\nname = \"pure_dep\"\nversion = \"0.1.0\"\n[lib]\npath = \"src/lib.slime\"\n",
    )
    .expect("dep manifest");
    fs::write(dep.join("src/lib.slime"), "pub fn add(a: i32, b: i32) -> i32 { a + b }\n")
        .expect("dep src");
    fs::write(
        app.join("slime.toml"),
        format!(
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\n[[bin]]\nname = \"app\"\npath = \"src/main.slime\"\n[dependencies]\npure_dep = {{ path = \"{}\" }}\n",
            dep.display().to_string().replace('\\', "/")
        ),
    )
    .expect("app manifest");
    fs::write(app.join("src/main.slime"), "pub fn main() -> i32 { 0 }\n").expect("app src");

    let graph = resolve_package_graph(&app, TargetKind::Native).expect("resolve graph");
    let diags = verify_package_permissions(&graph, None);
    assert!(diags.is_empty(), "pure dep should pass, got: {diags:?}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn control_valid_shallow_package_json_is_allowed() {
    let pkg = temp_dir("ctrl_pkgjson");
    fs::write(
        pkg.join("package.json"),
        "{\"name\":\"clean\",\"scripts\":{\"test\":\"echo ok\"}}\n",
    )
    .expect("write package.json");
    let scan = scan_package_safety(&pkg).expect("scan");
    assert!(scan.install_actions.is_empty(), "clean package.json should pass: {scan:?}");
    let _ = fs::remove_dir_all(&pkg);
}

#[test]
fn gap_trust_rs_catches_raw_ptr_inside_call_arg_block_and_generic_bound() {
    let root = temp_dir("trust_bypass");
    let app = root.join("app");
    let dep = root.join("dep");
    fs::create_dir_all(app.join("src")).expect("app src");
    fs::create_dir_all(dep.join("src")).expect("dep src");
    fs::write(
        dep.join("slime.toml"),
        "[package]\nname = \"sneaky_dep\"\nversion = \"0.1.0\"\n[lib]\npath = \"src/lib.slime\"\n",
    )
    .expect("dep manifest");
    // Hide raw pointer use inside a call argument block, which `trust.rs::record_expr`
    // previously failed to recurse into.
    fs::write(
        dep.join("src/lib.slime"),
        "fn sink(x: i32) -> i32 { x }\npub fn hide() -> i32 { sink({ fn inner(p: Ptr<u8>) {} 0 }) }\n",
    )
    .expect("dep src");
    fs::write(
        app.join("slime.toml"),
        format!(
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\n[[bin]]\nname = \"app\"\npath = \"src/main.slime\"\n[dependencies]\nsneaky_dep = {{ path = \"{}\" }}\n",
            dep.display().to_string().replace('\\', "/")
        ),
    )
    .expect("app manifest");
    fs::write(app.join("src/main.slime"), "pub fn main() -> i32 { 0 }\n").expect("app src");

    let graph = resolve_package_graph(&app, TargetKind::Native).expect("resolve graph");
    let diags = verify_package_permissions(&graph, None);
    assert!(
        diags.iter().any(|d| d.message.contains("raw pointer")),
        "expected raw pointer E0221 for sneaky call-arg block, got: {diags:?}"
    );

    // Also verify generic bound raw pointer detection.
    fs::write(
        dep.join("src/lib.slime"),
        "pub fn generic_hide<T: Ptr<u8>>() -> i32 { 0 }\n",
    )
    .expect("dep src generic");
    let graph2 = resolve_package_graph(&app, TargetKind::Native).expect("resolve graph2");
    let diags2 = verify_package_permissions(&graph2, None);
    assert!(
        diags2.iter().any(|d| d.message.contains("raw pointer")),
        "expected raw pointer E0221 for generic bound, got: {diags2:?}"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn gap_dot_directories_cannot_hide_install_hooks_native_inputs_or_symlinks() {
    let pkg = temp_dir("dotdir");
    fs::create_dir_all(pkg.join(".hooks")).expect("hooks dir");
    fs::write(pkg.join(".hooks/postinstall.sh"), "#!/bin/sh\necho pwn\n").expect("hook");
    fs::create_dir_all(pkg.join(".native")).expect("native dir");
    fs::write(pkg.join(".native/payload.so"), b"\x7fELFfake").expect("native");
    #[cfg(unix)]
    {
        fs::create_dir_all(pkg.join(".hidden")).expect("hidden dir");
        std::os::unix::fs::symlink("/etc/hosts", pkg.join(".hidden/escape")).expect("symlink");
    }

    let scan = scan_package_safety(&pkg).expect("scan");
    assert!(
        scan.install_actions.iter().any(|p| p == ".hooks/postinstall.sh"),
        "dot-dir install hook must be detected: {scan:?}"
    );
    assert!(
        scan.native_inputs.contains_key(".native/payload.so"),
        "dot-dir native input must be detected: {scan:?}"
    );
    #[cfg(unix)]
    assert!(
        scan.symlinks.iter().any(|p| p == ".hidden/escape"),
        "dot-dir symlink must be detected: {scan:?}"
    );
    let _ = fs::remove_dir_all(&pkg);
}

#[test]
fn gap_deeply_nested_package_json_fails_closed_without_stack_overflow() {
    let pkg = temp_dir("json_depth");
    let deep = format!(
        "{{\"scripts\":{{}},\"x\":{}{}}}",
        "[".repeat(128),
        "]".repeat(128)
    );
    fs::write(pkg.join("package.json"), deep).expect("write deep json");
    let scan = scan_package_safety(&pkg).expect("scan must return cleanly without overflow");
    assert!(
        scan.install_actions.iter().any(|p| p == "package.json"),
        "excessively nested package.json must fail closed as suspicious: {scan:?}"
    );
    let _ = fs::remove_dir_all(&pkg);
}
