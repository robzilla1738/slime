//! Blind adversarial review tests for `discover_dep_rustdoc_jsons_with_features` (P05 PR #206).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use slime_interop::rust_bind::discover_dep_rustdoc_jsons_with_features;

struct TmpDir(PathBuf);

impl TmpDir {
    fn new(label: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "slime_p05_pr206_rev_{label}_{}_{nanos}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir tmp");
        Self(dir)
    }
}

impl Drop for TmpDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn setup_workspace(tmp: &TmpDir) -> PathBuf {
    let ws = &tmp.0;
    fs::create_dir_all(ws.join("src")).expect("mkdir root src");
    fs::create_dir_all(ws.join("dep_feat/src")).expect("mkdir dep src");
    fs::write(
        ws.join("Cargo.toml"),
        r#"[workspace]
members = [".", "dep_feat"]
resolver = "2"

[package]
name = "feat_root"
version = "0.1.0"
edition = "2021"

[features]
default = ["legacy"]
legacy = ["dep_feat/bad_def"]
use_opt = ["dep_feat/good_opt"]

[dependencies]
dep_feat = { path = "dep_feat", default-features = false }
"#,
    )
    .expect("write root Cargo.toml");
    fs::write(ws.join("src/lib.rs"), "pub use dep_feat;\n").expect("write root lib.rs");
    fs::write(
        ws.join("dep_feat/Cargo.toml"),
        r#"[package]
name = "dep_feat"
version = "0.1.0"
edition = "2021"

[features]
default = ["bad_def"]
bad_def = []
good_opt = []
"#,
    )
    .expect("write dep Cargo.toml");
    fs::write(
        ws.join("dep_feat/src/lib.rs"),
        r#"
#[cfg(feature = "bad_def")]
pub fn legacy_only() -> i32 { 1 }
#[cfg(feature = "good_opt")]
pub fn opt_enabled() -> i32 { 2 }
"#,
    )
    .expect("write dep lib.rs");
    ws.clone()
}

fn nightly_rustdoc() -> Option<String> {
    let list = Command::new("rustup")
        .env("RUSTUP_AUTO_INSTALL", "0")
        .args(["toolchain", "list"])
        .output()
        .ok()?;
    if !list.status.success()
        || !String::from_utf8_lossy(&list.stdout).lines().any(|l| {
            l.split_whitespace()
                .next()
                .is_some_and(|t| t == "nightly" || t.starts_with("nightly-"))
        })
    {
        return None;
    }
    let out = Command::new("rustup")
        .env("RUSTUP_AUTO_INSTALL", "0")
        .args(["which", "--toolchain", "nightly", "rustdoc"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let p = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if !PathBuf::from(&p).is_file() {
        return None;
    }
    let ok_rustdoc = Command::new("rustdoc")
        .env("RUSTUP_AUTO_INSTALL", "0")
        .args(["+nightly", "--version"])
        .output()
        .is_ok_and(|o| o.status.success());
    let ok_cargo = Command::new("cargo")
        .env("RUSTUP_AUTO_INSTALL", "0")
        .args(["+nightly", "--version"])
        .output()
        .is_ok_and(|o| o.status.success());
    (ok_rustdoc && ok_cargo).then_some(p)
}

fn run_root_rustdoc(ws: &Path, target_dir: &Path, default_features: bool, features: &[&str]) -> String {
    let mut cmd = Command::new("cargo");
    cmd.args(["+nightly", "rustdoc", "--offline", "--manifest-path"])
        .arg(ws.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(target_dir);
    if !default_features {
        cmd.arg("--no-default-features");
    }
    if !features.is_empty() {
        cmd.arg("--features").arg(features.join(","));
    }
    let out = cmd
        .args(["--lib", "--", "-Z", "unstable-options", "--output-format", "json"])
        .output()
        .expect("cargo +nightly rustdoc");
    assert!(
        out.status.success(),
        "rustdoc failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    fs::read_to_string(target_dir.join("doc/feat_root.json")).expect("read root json")
}

#[test]
fn rejects_bad_features_before_cargo() {
    let dummy_path = PathBuf::from("/nonexistent/Cargo.toml");
    let dummy_dir = PathBuf::from("/nonexistent/target");
    for bad in [
        &["dup", "dup"][..],
        &[" ws"][..],
        &["dep:foo"][..],
        &["--offline"][..],
        &["a;id"][..],
    ] {
        let err = discover_dep_rustdoc_jsons_with_features("{}", &dummy_path, &dummy_dir, false, bad);
        assert!(err.is_err(), "expected error for {bad:?}");
    }
}

#[test]
fn switching_features_reusing_target_dir_must_not_serve_stale_dep_json() {
    if nightly_rustdoc().is_none() {
        eprintln!("SKIP: nightly rustdoc not installed");
        return;
    }
    let tmp = TmpDir::new("stale_dep");
    let ws = setup_workspace(&tmp);
    let target_dir = ws.join("target");

    let root1 = run_root_rustdoc(&ws, &target_dir, true, &[]);
    let d1 = discover_dep_rustdoc_jsons_with_features(
        &root1,
        &ws.join("Cargo.toml"),
        &target_dir,
        true,
        &[],
    )
    .expect("discover default");
    assert!(d1.jsons["dep_feat"].contains("legacy_only"));

    let root2 = run_root_rustdoc(&ws, &target_dir, false, &["use_opt"]);
    let d2 = discover_dep_rustdoc_jsons_with_features(
        &root2,
        &ws.join("Cargo.toml"),
        &target_dir,
        false,
        &["use_opt"],
    )
    .expect("discover use_opt");
    let j2 = &d2.jsons["dep_feat"];
    assert!(
        j2.contains("opt_enabled") && !j2.contains("legacy_only"),
        "served stale dep_feat.json from previous feature set (has_opt={}, has_legacy={})",
        j2.contains("opt_enabled"),
        j2.contains("legacy_only"),
    );
}
