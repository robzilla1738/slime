//! Regression tests for skipping `PackageInterface::from_graph` in `slime check`.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use slime_diagnostics::SourceMap;
use slime_pkg::{
    check_package_with_target_and_features, compile_package_with_target_and_features,
    CompilePkgOptions,
};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_ws(label: &str) -> PathBuf {
    let id = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("slime_r18_pr3_{label}_{}_{id}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp workspace");
    dir
}

fn write_pkg(dir: &Path, name: &str, extra_toml: &str, entry: &str, src: &str) {
    let path = dir.join(entry);
    fs::create_dir_all(path.parent().expect("entry parent")).expect("create parent");
    fs::write(
        dir.join("slime.toml"),
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n{extra_toml}\n"),
    )
    .expect("write slime.toml");
    fs::write(path, src).expect("write source");
}

fn assert_equivalent_ok(pkg_dir: &Path, root_name: &str) {
    let opts = CompilePkgOptions {
        offline: true,
        ..CompilePkgOptions::default()
    };
    let mut full_sources = SourceMap::new();
    let mut check_sources = SourceMap::new();
    let full = compile_package_with_target_and_features(pkg_dir, &opts, None, &[], &mut full_sources)
        .expect("full compile succeeds");
    let checked = check_package_with_target_and_features(pkg_dir, &opts, None, &[], &mut check_sources)
        .expect("check compile succeeds");

    assert!(full.interfaces.contains_key(root_name), "full compile missing interface for {root_name}");
    assert!(checked.interfaces.is_empty(), "check compile must skip interface generation");
    assert_eq!(checked.graph.root_name, full.graph.root_name);
    assert_eq!(checked.graph.packages.len(), full.graph.packages.len());
    assert_eq!(checked.graph.warnings, full.graph.warnings);
    assert_eq!(checked.hir.diagnostics, full.hir.diagnostics);
    assert_eq!(checked.check.diagnostics, full.check.diagnostics);
    assert_eq!(checked.lockfile.to_toml(), full.lockfile.to_toml());
    assert_eq!(checked.mir.functions.len(), full.mir.functions.len());
    assert_eq!(checked.interop.functions.len(), full.interop.functions.len());
    assert_eq!(checked.gpu.is_some(), full.gpu.is_some());
    assert_eq!(check_sources.files().count(), full_sources.files().count());
}

#[test]
fn check_matches_compile_on_valid_and_failing_packages() {
    let ws = temp_ws("valid_and_fail");
    let dep = ws.join("dep");
    write_pkg(
        &dep,
        "dep",
        "",
        "src/lib.slime",
        "pub fn add(x: i32, y: i32) -> i32 { x + y }\n",
    );
    let app = ws.join("app");
    write_pkg(
        &app,
        "app",
        "[dependencies]\ndep = { path = \"../dep\" }\n",
        "src/main.slime",
        "use dep.add\npub fn compute(x: i32) -> i32 { add(x, 1) }\npub fn main() -> i32 { compute(41) }\n",
    );
    assert_equivalent_ok(&app, "app");

    let opts = CompilePkgOptions {
        offline: true,
        ..CompilePkgOptions::default()
    };
    let mut full_sources = SourceMap::new();
    let full = compile_package_with_target_and_features(&app, &opts, None, &[], &mut full_sources)
        .expect("full compile succeeds");
    assert!(full.interfaces.contains_key("dep"));

    let bad_ty = ws.join("bad_ty");
    write_pkg(
        &bad_ty,
        "bad_ty",
        "",
        "src/main.slime",
        "fn main() -> i32 { \"not_an_int\" }\n",
    );
    let full_err = compile_package_with_target_and_features(&bad_ty, &opts, None, &[], &mut SourceMap::new())
        .expect_err("type error fails full compile");
    let check_err = check_package_with_target_and_features(&bad_ty, &opts, None, &[], &mut SourceMap::new())
        .expect_err("type error fails check compile");
    assert_eq!(check_err, full_err);

    let no_main = ws.join("no_main");
    write_pkg(
        &no_main,
        "no_main",
        "",
        "src/main.slime",
        "pub fn helper() -> i32 { 1 }\n",
    );
    let full_entry = compile_package_with_target_and_features(&no_main, &opts, None, &[], &mut SourceMap::new())
        .expect_err("missing main fails full compile");
    let check_entry = check_package_with_target_and_features(&no_main, &opts, None, &[], &mut SourceMap::new())
        .expect_err("missing main fails check compile");
    assert_eq!(check_entry, full_entry);
    assert!(check_entry.iter().any(|d| d.code.as_ref().map(|c| c.0) == Some("E0201")));

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn check_matches_compile_on_order_service() {
    let pkg_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../apps/order_service/slime_native");
    assert_equivalent_ok(&pkg_dir, "order_service_native");
}
