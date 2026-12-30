//! Independent review regression test for P01: registry dependencies,
//! including version ranges, must compile only from signed lock entries, never
//! from unsigned bytes in the vendor cache.

use std::fs;
use std::path::{Path, PathBuf};

use slime_pkg::{compile_package, CompilePkgOptions, TargetKind};

fn temp_workspace(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "slime_p01_review_{label}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp workspace");
    dir
}

fn write(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent");
    }
    fs::write(path, text).expect("write file");
}

fn compile_unsigned_registry_dep(ws: &Path, label: &str, version: &str) -> Option<String> {
    let client = ws.join(format!("client_{label}"));
    write(
        &client.join(".slime/vendor/shared/1.0.0/slime.toml"),
        "[package]\nname = \"shared\"\nversion = \"1.0.0\"\n",
    );
    write(
        &client.join(".slime/vendor/shared/1.0.0/src/lib.slime"),
        "pub fn value() -> i32 { 7 }",
    );
    write(
        &client.join("slime.toml"),
        &format!(
            "[package]\nname = \"client\"\nversion = \"1.0.0\"\n[[bin]]\nname = \"client\"\npath = \"src/main.slime\"\n[dependencies]\nshared = {{ registry = \"/no/registry/needed\", version = \"{version}\" }}\n"
        ),
    );
    write(
        &client.join("src/main.slime"),
        "use shared.value\npub fn main() -> i32 { value() }",
    );
    compile_package(
        &client,
        &CompilePkgOptions {
            target: TargetKind::Native,
            locked: false,
            offline: true,
            ..Default::default()
        },
    )
    .err()
    .map(|diags| {
        diags
            .into_iter()
            .map(|d| d.message)
            .collect::<Vec<_>>()
            .join("; ")
    })
}

#[test]
fn registry_range_dependency_requires_signed_lock_entry() {
    let ws = temp_workspace("registry_range");

    // Control: an exact registry dependency already requires a signed lock.
    let exact = compile_unsigned_registry_dep(&ws, "exact", "1.0.0")
        .expect("exact registry dependency must not compile without a signed lock");
    assert!(
        exact.contains("signed") || exact.contains("slime.lock"),
        "unexpected exact-registry error: {exact}"
    );

    // A semantic version range is the same kind of registry dependency and
    // must not bypass the signed-lock gate by resolving from `.slime/vendor`.
    let range = compile_unsigned_registry_dep(&ws, "range", "^1.0")
        .expect("registry range dependency must not compile unsigned vendor bytes");
    assert!(
        range.contains("signed") || range.contains("slime.lock"),
        "unexpected registry-range error: {range}"
    );
    let _ = fs::remove_dir_all(&ws);
}
