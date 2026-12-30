//! P01 proof cases: dependency resolution must be reproducible, feature-aware,
//! override-aware, offline-rebuildable and must reject bad graphs before compiling.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use slime_pkg::{
    compile_package, compile_package_with_features, compile_workspace, create_offline_mirror,
    hash_package_dir, resolve_package_graph, resolve_package_graph_with_features, verify_lockfile,
    CompilePkgOptions, Edition, Lockfile, Manifest, TargetKind,
};
use slime_vm::{Value, Vm};

fn temp_ws(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("slime_p01_{label}_{}", std::process::id()));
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

fn write_pkg(dir: &Path, name: &str, version: &str, extra: &str, source: &str) {
    write(
        &dir.join("slime.toml"),
        &format!("[package]\nname = \"{name}\"\nversion = \"{version}\"\n{extra}\n"),
    );
    write(&dir.join("src/lib.slime"), source);
}

#[test]
fn control_exact_vendor_pin_still_resolves() {
    let ws = temp_ws("control");
    let client = ws.join("client");
    write_pkg(
        &client,
        "client",
        "1.0.0",
        "[dependencies]\nmath = { vendor = \"1.0.0\" }",
        "use math.value\npub fn run() -> i32 { value() }",
    );
    write_pkg(
        &client.join(".slime/vendor/math/1.0.0"),
        "math",
        "1.0.0",
        "",
        "pub fn value() -> i32 { 7 }",
    );
    let graph = resolve_package_graph(&client, TargetKind::Native).expect("exact pin resolves");
    assert_eq!(graph.packages["math"].version, "1.0.0");
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn version_ranges_select_highest_compatible_and_explain_conflicts() {
    let ws = temp_ws("ranges");
    let client = ws.join("client");
    for (version, value) in [("1.0.0", 1), ("1.2.0", 2), ("1.4.0", 3), ("2.0.0", 4)] {
        write_pkg(
            &client.join(".slime/vendor/shared").join(version),
            "shared",
            version,
            "",
            &format!("pub fn val() -> i32 {{ {value} }}"),
        );
    }
    write(
        &client.join("slime.toml"),
        "[package]\nname = \"client\"\nversion = \"1.0.0\"\n[dependencies]\nshared = { vendor = \"^1.0\" }\n",
    );
    write(
        &client.join("src/lib.slime"),
        "use shared.val\npub fn run() -> i32 { val() }",
    );
    let graph = resolve_package_graph(&client, TargetKind::Native).expect("range resolves offline");
    assert_eq!(graph.packages["shared"].version, "1.4.0");
    let lock = graph.to_lockfile();
    let entry = lock
        .packages
        .iter()
        .find(|p| p.name == "shared")
        .expect("shared locked");
    let digest = hash_package_dir(&client.join(".slime/vendor/shared/1.4.0")).expect("digest");
    assert_eq!(entry.sha256, digest);
    assert_eq!(entry.source, format!("sha256:{digest}"));

    // Two requesters with an intersection select the common version.
    let left = ws.join("left");
    let right = ws.join("right");
    write_pkg(
        &left,
        "left",
        "1.0.0",
        "[dependencies]\nshared = { vendor = \"=1.2.0\" }",
        "use shared.val\npub fn l() -> i32 { val() }",
    );
    write_pkg(
        &right,
        "right",
        "1.0.0",
        "[dependencies]\nshared = { vendor = \"^1.0\" }",
        "use shared.val\npub fn r() -> i32 { val() }",
    );
    let app = ws.join("app");
    write_pkg(
        &app,
        "app",
        "1.0.0",
        "[dependencies]\nleft = \"../left\"\nright = \"../right\"",
        "use left.l\nuse right.r\npub fn both() -> i32 { l() + r() }",
    );
    fs::create_dir_all(app.join(".slime/vendor")).expect("vendor dir");
    for version in ["1.0.0", "1.2.0", "1.4.0", "2.0.0"] {
        let from = client.join(".slime/vendor/shared").join(version);
        let to = app.join(".slime/vendor/shared").join(version);
        fs::create_dir_all(to.parent().expect("parent")).expect("create parent");
        copy_tree(&from, &to);
    }
    let unified =
        resolve_package_graph(&app, TargetKind::Native).expect("compatible diamond unifies");
    assert_eq!(unified.packages["shared"].version, "1.2.0");

    let reg_client = ws.join("reg_client");
    write(
        &reg_client.join("slime.toml"),
        "[package]\nname = \"reg_client\"\nversion = \"1.0.0\"\n[dependencies]\nshared = { registry = \"/no/registry/needed\", version = \"^1.0\" }\n",
    );
    write(&reg_client.join("src/lib.slime"), "use shared.val\npub fn run() -> i32 { val() }");
    copy_tree(&client.join(".slime/vendor"), &reg_client.join(".slime/vendor"));
    let reg_graph = resolve_package_graph(&reg_client, TargetKind::Native)
        .expect("registry range resolves from offline vendor cache without registry state");
    assert_eq!(reg_graph.packages["shared"].version, "1.4.0");

    // Mutually incompatible ranges produce one conflict explanation naming both requesters.
    write_pkg(
        &right,
        "right",
        "1.0.0",
        "[dependencies]\nshared = { vendor = \"^2.0\" }",
        "use shared.val\npub fn r() -> i32 { val() }",
    );
    let errs = resolve_package_graph(&app, TargetKind::Native).expect_err("range conflict fails");
    assert_eq!(errs.len(), 1, "one conflict explanation: {errs:?}");
    assert_eq!(errs[0].code.as_ref().map(|c| c.0), Some("E0213"), "{errs:?}");
    let msg = &errs[0].message;
    assert!(msg.contains("shared") && msg.contains("left") && msg.contains("right"), "{msg}");
    let _ = fs::remove_dir_all(&ws);
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).expect("create destination");
    for entry in fs::read_dir(from).expect("read directory") {
        let entry = entry.expect("directory entry");
        let ty = entry.file_type().expect("file type");
        let dest = to.join(entry.file_name());
        if ty.is_dir() {
            copy_tree(&entry.path(), &dest);
        } else {
            fs::copy(entry.path(), dest).expect("copy file");
        }
    }
}

#[test]
fn optional_dependencies_features_and_mutual_exclusion() {
    let ws = temp_ws("features");
    let dep = ws.join("dep");
    let json = ws.join("json_impl");
    write_pkg(
        &dep,
        "dep",
        "1.0.0",
        "[features]\ndefault = [\"json\"]\njson = [\"dep:json_impl\"]\nfast = { conflicts = [\"slow\"] }\nslow = []\nextra = [\"dep:ghost\"]\n[dependencies]\njson_impl = { path = \"../json_impl\", optional = true }\nghost = { path = \"../ghost\", optional = true }",
        "pub fn base() -> i32 { 5 }",
    );
    write_pkg(&json, "json_impl", "1.0.0", "", "pub fn code() -> i32 { 8 }");
    let (_, warnings) = Manifest::parse_with_warnings(
        &fs::read_to_string(dep.join("slime.toml")).expect("dep manifest"),
    )
    .expect("dep manifest parses");
    assert!(
        !warnings.iter().any(|w| w.contains("unknown key")),
        "features/optional/default_features are known keys: {warnings:?}"
    );

    let off = ws.join("off");
    write_pkg(
        &off,
        "off",
        "1.0.0",
        "[dependencies]\ndep = { path = \"../dep\", default_features = false }",
        "use dep.base\npub fn run() -> i32 { base() }",
    );
    let graph = resolve_package_graph(&off, TargetKind::Native)
        .expect("disabled default feature skips default optional dependency");
    assert!(!graph.packages.contains_key("json_impl"), "json_impl must stay out");
    assert!(!graph.packages.contains_key("ghost"), "ghost optional dep must stay out");

    let on = ws.join("on");
    write_pkg(
        &on,
        "on",
        "1.0.0",
        "[dependencies]\ndep = { path = \"../dep\", features = [\"fast\"] }",
        "use dep.base\npub fn run() -> i32 { base() }",
    );
    let graph = resolve_package_graph(&on, TargetKind::Native)
        .expect("default json plus fast activates json_impl without conflicting slow");
    assert!(graph.packages.contains_key("json_impl"));

    let extra = ws.join("extra");
    write_pkg(
        &extra,
        "extra",
        "1.0.0",
        "[dependencies]\ndep = { path = \"../dep\", default_features = false, features = [\"extra\"] }",
        "use dep.base\npub fn run() -> i32 { base() }",
    );
    let errs = resolve_package_graph(&extra, TargetKind::Native)
        .expect_err("enabled optional missing dependency must fail");
    assert!(errs.iter().any(|d| d.message.contains("ghost")), "{errs:?}");

    let conflict = ws.join("conflict");
    write_pkg(
        &conflict,
        "conflict",
        "1.0.0",
        "[dependencies]\ndep = { path = \"../dep\", features = [\"fast\", \"slow\"] }",
        "use dep.base\npub fn run() -> i32 { base() }",
    );
    let errs = resolve_package_graph(&conflict, TargetKind::Native)
        .expect_err("mutually exclusive features must fail before compiling");
    assert!(
        errs.iter().any(|d| {
            d.code.as_ref().is_some_and(|c| c.0 == "E0213")
                && d.message.contains("fast")
                && d.message.contains("slow")
        }),
        "{errs:?}"
    );
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn overrides_redirect_transitively_and_report_conflicts() {
    let ws = temp_ws("overrides");
    let orig = ws.join("orig");
    let patched = ws.join("patched");
    let mid = ws.join("mid");
    write_pkg(&orig, "math", "1.0.0", "", "pub fn value() -> i32 { 1 }");
    write_pkg(&patched, "math", "1.1.0", "", "pub fn value() -> i32 { 9 }");
    write_pkg(
        &mid,
        "mid",
        "1.0.0",
        "[dependencies]\nmath = { path = \"../orig\", version = \"^1\" }",
        "use math.value\npub fn mid_value() -> i32 { value() }",
    );
    let app = ws.join("app");
    write_pkg(
        &app,
        "app",
        "1.0.0",
        "[overrides]\nmath = { path = \"../patched\" }\n[dependencies]\nmid = \"../mid\"",
        "use mid.mid_value\npub fn main() -> i32 { mid_value() }",
    );
    let compiled = compile_package(&app, &CompilePkgOptions::default()).expect("override compiles");
    assert_eq!(compiled.graph.packages["math"].version, "1.1.0");
    let mut vm = Vm::new(&compiled.mir);
    assert_eq!(vm.call_by_name("main", vec![]), Ok(Value::I32(9)));

    let bad = ws.join("bad");
    write_pkg(
        &bad,
        "bad",
        "1.0.0",
        "[overrides]\nmath = { path = \"../patched\", version = \">=2.0\" }\n[dependencies]\nmid = \"../mid\"",
        "use mid.mid_value\npub fn main() -> i32 { mid_value() }",
    );
    let errs = compile_package(&bad, &CompilePkgOptions::default())
        .expect_err("override that breaks the edge requirement must fail");
    assert!(
        errs.iter().any(|d| {
            d.code.as_ref().is_some_and(|c| c.0 == "E0213")
                && d.message.contains("override")
                && d.message.contains("math")
        }),
        "{errs:?}"
    );
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn workspace_mixed_editions_with_root_overrides() {
    let ws = temp_ws("workspace_override");
    write(
        &ws.join("slime.toml"),
        "[workspace]\nmembers = [\"a\", \"b\"]\n[overrides]\nmath = { path = \"patched\" }\n",
    );
    write_pkg(&ws.join("orig"), "math", "1.0.0", "", "pub fn value() -> i32 { 1 }");
    write_pkg(&ws.join("patched"), "math", "1.1.0", "", "pub fn value() -> i32 { 9 }");
    write_pkg(
        &ws.join("b"),
        "b",
        "1.0.0",
        "edition = \"0.5\"\n[dependencies]\nmath = \"../orig\"",
        "use math.value\npub fn val() -> i32 { value() }",
    );
    write_pkg(
        &ws.join("a"),
        "a",
        "1.0.0",
        "edition = \"0.4\"\n[dependencies]\nb = \"../b\"",
        "use b.val\npub fn check() -> i32 { let x = 2i32; if \"{x}\" == \"{x}\" { val() } else { 0 } }",
    );
    let compiled = compile_workspace(&ws, &CompilePkgOptions::default())
        .expect("workspace members compile");
    assert_eq!(compiled.len(), 2);
    for pkg in &compiled {
        if pkg.graph.root_name == "a" {
            assert_eq!(
                pkg.graph.packages["a"].manifest.package.as_ref().expect("pkg").edition,
                Edition::V04
            );
            assert_eq!(
                pkg.graph.packages["b"].manifest.package.as_ref().expect("pkg").edition,
                Edition::V05
            );
            assert_eq!(pkg.graph.packages["math"].version, "1.1.0");
            let mut vm = Vm::new(&pkg.mir);
            assert_eq!(vm.call_by_name("check", vec![]), Ok(Value::I32(9)));
        }
    }
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn offline_mirror_rebuild_is_deterministic_and_content_addressed() {
    let ws = temp_ws("offline_mirror");
    let host_a = ws.join("host_a");
    write_pkg(
        &host_a.join(".slime/vendor/math/1.0.0"),
        "math",
        "1.0.0",
        "",
        "pub fn value() -> i32 { 21 }",
    );
    write_pkg(
        &host_a.join(".slime/vendor/math/1.4.0"),
        "math",
        "1.4.0",
        "",
        "pub fn value() -> i32 { 42 }",
    );
    write_pkg(
        &host_a.join(".slime/vendor/text/2.1.0"),
        "text",
        "2.1.0",
        "",
        "pub fn tag() -> i32 { 3 }",
    );
    write(
        &host_a.join("slime.toml"),
        "[package]\nname = \"app\"\nversion = \"1.0.0\"\n[dependencies]\nmath = { vendor = \"^1.0\" }\ntext = { vendor = \"^2.0\" }\n[[bin]]\nname = \"app\"\npath = \"src/main.slime\"\n",
    );
    write(
        &host_a.join("src/main.slime"),
        "use math.value\nuse text.tag\npub fn main() -> i32 { value() + tag() }",
    );
    let compiled = compile_package(
        &host_a,
        &CompilePkgOptions {
            target: TargetKind::Native,
            locked: false,
            offline: true,
            ..Default::default()
        },
    )
    .expect("initial offline build");
    let lock_text = compiled.lockfile.to_toml();
    compiled.lockfile.save(&host_a.join("slime.lock")).expect("save lock");
    let mut vm = Vm::new(&compiled.mir);
    assert_eq!(vm.call_by_name("main", vec![]), Ok(Value::I32(45)));

    // Copy only the manifest, source, vendor tree and lock to another directory/host.
    let host_b = ws.join("host_b_renamed");
    fs::create_dir_all(host_b.join("src")).expect("create src");
    fs::copy(host_a.join("slime.toml"), host_b.join("slime.toml")).expect("copy manifest");
    fs::copy(host_a.join("src/main.slime"), host_b.join("src/main.slime")).expect("copy source");
    fs::copy(host_a.join("slime.lock"), host_b.join("slime.lock")).expect("copy lock");
    copy_tree(&host_a.join(".slime/vendor"), &host_b.join(".slime/vendor"));
    let rebuilt = compile_package(
        &host_b,
        &CompilePkgOptions {
            target: TargetKind::Native,
            locked: true,
            offline: true,
            ..Default::default()
        },
    )
    .expect("copied vendor tree rebuilds offline with the same lock");
    assert_eq!(rebuilt.lockfile.to_toml(), lock_text);
    let mut vm_b = Vm::new(&rebuilt.mir);
    assert_eq!(vm_b.call_by_name("main", vec![]), Ok(Value::I32(45)));

    // The offline mirror API verifies the lock and preserves content-addressed copies.
    let mirror = ws.join("mirror");
    let mirrored = create_offline_mirror(&host_a, TargetKind::Native, &mirror)
        .expect("offline mirror");
    assert_eq!(mirrored, 3);
    let math_digest = rebuilt
        .lockfile
        .packages
        .iter()
        .find(|p| p.name == "math")
        .expect("math lock")
        .sha256
        .clone();
    assert!(mirror.join(".slime/store/sha256").join(&math_digest).join("slime.toml").is_file());
    let host_c = ws.join("host_c_from_mirror");
    fs::create_dir_all(host_c.join("src")).expect("create src");
    fs::copy(host_a.join("slime.toml"), host_c.join("slime.toml")).expect("copy manifest");
    fs::copy(host_a.join("src/main.slime"), host_c.join("src/main.slime")).expect("copy source");
    fs::copy(host_a.join("slime.lock"), host_c.join("slime.lock")).expect("copy lock");
    copy_tree(&mirror.join(".slime/vendor"), &host_c.join(".slime/vendor"));
    let from_mirror = compile_package(
        &host_c,
        &CompilePkgOptions {
            target: TargetKind::Native,
            locked: true,
            offline: true,
            ..Default::default()
        },
    )
    .expect("mirror rebuild");
    let mut vm_c = Vm::new(&from_mirror.mir);
    assert_eq!(vm_c.call_by_name("main", vec![]), Ok(Value::I32(45)));

    // Missing and modified sources are detected before compiling.
    write(
        &host_b.join(".slime/vendor/math/1.4.0/src/lib.slime"),
        "pub fn value() -> i32 { 0 }",
    );
    let modified = compile_package(
        &host_b,
        &CompilePkgOptions {
            target: TargetKind::Native,
            locked: true,
            offline: true,
            ..Default::default()
        },
    )
    .expect_err("modified source must fail locked rebuild");
    assert!(
        modified.iter().any(|d| d.message.contains("content hash mismatch")),
        "{modified:?}"
    );
    fs::remove_dir_all(host_b.join(".slime/vendor/math")).expect("remove vendor dir");
    let missing = compile_package(
        &host_b,
        &CompilePkgOptions {
            target: TargetKind::Native,
            locked: true,
            offline: true,
            ..Default::default()
        },
    )
    .expect_err("missing source must fail before compiling");
    assert!(
        missing.iter().any(|d| d.message.contains("math")),
        "{missing:?}"
    );
    let tampered_mirror = ws.join("mirror_tampered");
    let errs = create_offline_mirror(&host_b, TargetKind::Native, &tampered_mirror)
        .expect_err("mirror refuses missing sources");
    assert!(!errs.is_empty());
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn lockfile_locks_compiler_target_and_interface_constraints() {
    let ws = temp_ws("lock_constraints");
    let pkg = ws.join("pkg");
    write_pkg(
        &pkg,
        "demo",
        "1.0.0",
        "slime = \">=0.0.8\"",
        "pub fn value() -> i32 { 1 }",
    );
    let graph = resolve_package_graph(&pkg, TargetKind::Native).expect("resolve");
    let lock = graph.to_lockfile();
    let text = lock.to_toml();
    assert!(text.contains("toolchain = \"slime-"), "{text}");
    assert!(text.contains("interface_version = 1"), "{text}");
    assert!(text.contains("type_projection_version = 1"), "{text}");
    assert!(text.contains("slime = \">=0.0.8\""), "{text}");
    let entry = lock.packages.iter().find(|p| p.name == "demo").expect("demo lock");
    assert!(entry.source.starts_with("sha256:"), "content addressed source: {}", entry.source);
    let reparsed = Lockfile::parse(&text).expect("lock parses");
    assert_eq!(reparsed, lock);

    let changed_interface = Lockfile::parse(&text.replace(
        "interface_version = 1",
        "interface_version = 2",
    ))
    .expect("changed interface lock parses");
    assert_ne!(changed_interface, lock);
    assert!(verify_lockfile(&lock, &changed_interface).is_err());

    let mut changed_toolchain = lock.clone();
    changed_toolchain.toolchain = "slime-9.9.9".into();
    assert!(verify_lockfile(&lock, &changed_toolchain).is_err());

    let mut changed_target = lock.clone();
    changed_target.targets = vec![TargetKind::Web];
    assert!(verify_lockfile(&lock, &changed_target).is_err());

    // A legacy lockfile spelling path: sources is still accepted when its digest matches.
    let legacy_text = format!(
        "lock_version = 1\ntoolchain = \"{}\"\ntargets = [\"native\", \"web\"]\n\n[[package]]\nname = \"demo\"\nversion = \"1.0.0\"\nsource = \"path:demo\"\nsha256 = \"{}\"\ndependencies = []\n",
        lock.toolchain, entry.sha256
    );
    let legacy = Lockfile::parse(&legacy_text).expect("legacy parses");
    verify_lockfile(&lock, &legacy).expect("legacy lock accepted when digest matches");
    let mut altered = legacy.clone();
    altered.packages[0].sha256 = "00".repeat(32);
    assert!(verify_lockfile(&lock, &altered).is_err());

    // Compiling with a lock whose interface constraint changed fails before checking code.
    lock.save(&pkg.join("slime.lock")).expect("save lock");
    compile_package(
        &pkg,
        &CompilePkgOptions {
            target: TargetKind::Native,
            locked: true,
            offline: true,
            ..Default::default()
        },
    )
    .expect("locked compile with matching interface constraint");
    fs::write(
        pkg.join("slime.lock"),
        text.replace("interface_version = 1", "interface_version = 2"),
    )
    .expect("write changed interface lock");
    let interface_err = compile_package(
        &pkg,
        &CompilePkgOptions {
            target: TargetKind::Native,
            locked: true,
            offline: true,
            ..Default::default()
        },
    )
    .expect_err("changed interface constraint must fail locked compile");
    assert!(
        interface_err.iter().any(|d| {
            d.code.as_ref().is_some_and(|c| c.0 == "E0221")
                && d.message.contains("interface version mismatch")
        }),
        "{interface_err:?}"
    );
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn incompatible_language_requirements_fail_before_compiling_with_path() {
    let ws = temp_ws("language");
    let dep = ws.join("dep");
    let mid = ws.join("mid");
    let app = ws.join("app");
    write_pkg(
        &dep,
        "dep",
        "1.0.0",
        "slime = \"999.0.0\"",
        "pub fn broken( -> i32 { }",
    );
    write_pkg(
        &mid,
        "mid",
        "1.0.0",
        "[dependencies]\ndep = \"../dep\"",
        "use dep.x\npub fn m() -> i32 { x() }",
    );
    write_pkg(
        &app,
        "app",
        "1.0.0",
        "[dependencies]\nmid = \"../mid\"",
        "use mid.m\npub fn main() -> i32 { m() }",
    );
    let errs = compile_package(&app, &CompilePkgOptions::default())
        .expect_err("incompatible language requirement must fail");
    let msg = errs
        .iter()
        .map(|d| d.message.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(msg.contains("dep") && msg.contains("999.0.0"), "{msg}");
    assert!(msg.contains("app -> mid -> dep"), "dependency path missing: {msg}");
    assert!(
        errs.iter().any(|d| d.code.as_ref().is_some_and(|c| c.0 == "E0201")),
        "{errs:?}"
    );
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn same_inputs_in_different_paths_yield_the_same_graph() {
    let ws = temp_ws("determinism");
    let a = ws.join("one");
    let b = ws.join("two/renamed");
    for root in [&a, &b] {
        write_pkg(
            &root.join(".slime/vendor/shared/1.0.0"),
            "shared",
            "1.0.0",
            "",
            "pub fn v() -> i32 { 1 }",
        );
        write_pkg(
            &root.join(".slime/vendor/shared/1.3.0"),
            "shared",
            "1.3.0",
            "",
            "pub fn v() -> i32 { 2 }",
        );
        write(
            &root.join("slime.toml"),
            "[package]\nname = \"client\"\nversion = \"1.0.0\"\n[dependencies]\nshared = { vendor = \"^1\" }\n",
        );
        write(&root.join("src/lib.slime"), "use shared.v\npub fn run() -> i32 { v() }");
    }
    let ga = resolve_package_graph(&a, TargetKind::Native).expect("a resolves");
    let gb = resolve_package_graph(&b, TargetKind::Native).expect("b resolves");
    assert_eq!(ga.to_lockfile().to_toml(), gb.to_lockfile().to_toml());
    let names_a: BTreeSet<_> = ga.packages.keys().cloned().collect();
    let names_b: BTreeSet<_> = gb.packages.keys().cloned().collect();
    assert_eq!(names_a, names_b);
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn target_specific_features_and_root_feature_selection_work() {
    let ws = temp_ws("target_features");
    let base = ws.join("base");
    write_pkg(&base, "base", "1.0.0", "", "pub fn b() -> i32 { 2 }");
    let web_dep = ws.join("web_dep");
    write_pkg(&web_dep, "web_dep", "1.0.0", "", "pub fn w() -> i32 { 5 }");
    let dep = ws.join("dep");
    write_pkg(
        &dep,
        "dep",
        "1.0.0",
        "[features]\nweb_extra = [\"dep:web_dep\"]\nopt = [\"dep:opt_dep\"]\n[dependencies]\nbase = \"../base\"\nopt_dep = { path = \"../opt_dep\", optional = true }\n[target.web.dependencies]\nweb_dep = { path = \"../web_dep\", optional = true }",
        "use base.b\npub fn value() -> i32 { b() }",
    );
    let opt_dep = ws.join("opt_dep");
    write_pkg(&opt_dep, "opt_dep", "1.0.0", "", "pub fn o() -> i32 { 7 }");
    let app = ws.join("app");
    write_pkg(
        &app,
        "app",
        "1.0.0",
        "[dependencies]\ndep = { path = \"../dep\", default_features = false }\n[target.web.dependencies]\ndep = { path = \"../dep\", default_features = false, features = [\"web_extra\"] }",
        "use dep.value\npub fn run() -> i32 { value() }",
    );
    let native = resolve_package_graph(&app, TargetKind::Native).expect("native resolves");
    assert!(!native.packages.contains_key("web_dep"));
    assert!(native.packages["dep"].enabled_features.is_empty());
    let web = resolve_package_graph(&app, TargetKind::Web).expect("web resolves");
    assert!(web.packages.contains_key("web_dep"));
    assert!(web.packages["dep"].enabled_features.contains("web_extra"));
    let web_lock_obj = web.to_lockfile();
    let web_lock = web_lock_obj.to_toml();
    assert!(web_lock.contains("features = [\"web_extra\"]"), "{web_lock}");
    let mut changed_features = web_lock_obj.clone();
    changed_features
        .packages
        .iter_mut()
        .find(|p| p.name == "dep")
        .expect("dep lock")
        .features = vec!["other".into()];
    assert!(verify_lockfile(&web_lock_obj, &changed_features).is_err());

    let root = ws.join("root_opt");
    write_pkg(
        &root,
        "root_opt",
        "1.0.0",
        "[features]\nopt = [\"dep/opt\"]\n[dependencies]\ndep = { path = \"../dep\", default_features = false }",
        "use dep.value\npub fn main() -> i32 { value() }",
    );
    let plain = resolve_package_graph(&root, TargetKind::Native).expect("plain resolves");
    assert!(!plain.packages.contains_key("opt_dep"));
    let enabled = resolve_package_graph_with_features(&root, TargetKind::Native, &["opt".into()])
        .expect("root feature enables optional dependency");
    assert!(enabled.packages.contains_key("opt_dep"));
    assert!(enabled.packages["dep"].enabled_features.contains("opt"));
    let compiled = compile_package_with_features(
        &root,
        &CompilePkgOptions::default(),
        &["opt".into()],
    )
    .expect("compiled root feature selection");
    let mut vm = Vm::new(&compiled.mir);
    assert_eq!(vm.call_by_name("main", vec![]), Ok(Value::I32(2)));
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn cycles_and_missing_modules_are_detected_before_compiling() {
    let ws = temp_ws("precompile");
    let a = ws.join("a");
    let b = ws.join("b");
    write_pkg(
        &a,
        "a",
        "1.0.0",
        "[dependencies]\nb = \"../b\"",
        "pub fn broken( -> i32 { }",
    );
    write_pkg(
        &b,
        "b",
        "1.0.0",
        "[dependencies]\na = \"../a\"",
        "pub fn broken( -> i32 { }",
    );
    let errs = compile_package(&a, &CompilePkgOptions::default())
        .expect_err("cycle must fail before compiling invalid sources");
    assert!(
        errs.iter().any(|d| {
            d.code.as_ref().is_some_and(|c| c.0 == "E0212")
                && d.message.contains("->")
        }),
        "{errs:?}"
    );
    assert!(
        errs.iter().all(|d| d.code.as_ref().is_some_and(|c| c.0 == "E0212")),
        "cycle must be reported before type errors: {errs:?}"
    );
    let missing = ws.join("missing_mod");
    write_pkg(&missing, "missing_mod", "1.0.0", "", "mod gone\npub fn main() -> i32 { 0 }");
    let errs = compile_package(&missing, &CompilePkgOptions::default())
        .expect_err("missing module must fail before compiling");
    assert!(errs.iter().any(|d| d.message.contains("gone")), "{errs:?}");
    let _ = fs::remove_dir_all(&ws);
}
