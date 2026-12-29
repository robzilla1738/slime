//! Comprehensive test suite for Ticket 06 (`slime-pkg`) and §8 Type Projections.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use slime_lower::BuildProfile;
use slime_mir::verify_all;
use slime_pkg::{
    compile_package, compile_workspace, find_shortest_cycle, resolve_package_graph, sha256_hex,
    CompilePkgOptions, Lockfile, TargetKind, PACKAGE_IFACE_VERSION, TYPE_PROJECTION_VERSION,
};
use slime_vm::{Value, Vm};

fn temp_ws(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("slime_pkg_{label}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp ws");
    dir
}

fn write_file(path: &Path, contents: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent");
    }
    fs::write(path, contents).expect("write file");
}

#[test]
fn package_digest_keeps_the_original_sorted_lockfile_stream() {
    let root = temp_ws("lock_stream");
    write_file(&root.join("z.slime"), &"x".repeat(257));
    write_file(&root.join("src/sub/b.slime"), "");
    write_file(&root.join("src/a.slime"), "// β\r\n");
    write_file(&root.join("slime.toml"), "[package]\nname = \"demo\"\n");
    write_file(&root.join("target/ignored.slime"), "ignored");
    // Independent SHA-256 of the manifest first, then sorted relative
    // filenames, each framed with NUL, big-endian u64 byte length, data, NUL.
    assert_eq!(
        slime_pkg::hash_package_dir(&root).expect("hash fixture"),
        "71013fec40f942dec4227ce7e0f189fccaef00a07792378fcee6d84b731587b5"
    );
}

#[test]
fn sha256_matches_fips_180_4_vector() {
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
}

#[test]
fn diamond_dependency_symlink_alias_disambiguation_and_vm_exec() {
    let ws = temp_ws("diamond");
    // shared_core
    write_file(
        &ws.join("shared_core/slime.toml"),
        "[package]\nname = \"shared_core\"\nversion = \"0.1.0\"\n[lib]\npath = \"src/lib.slime\"\n",
    );
    write_file(
        &ws.join("shared_core/src/lib.slime"),
        "fn secret_bias() -> i32 { 3 }\npub fn core_scale(x: i32) -> i32 { x * 2 + secret_bias() }\n",
    );

    // Symlink pointing to shared_core so right depends via symlink (tests canonicalization!).
    let shared_link = ws.join("shared_core_link");
    #[cfg(unix)]
    std::os::unix::fs::symlink(ws.join("shared_core"), &shared_link).expect("symlink");

    // left -> shared_core, exports `parse`
    write_file(
        &ws.join("left/slime.toml"),
        "[package]\nname = \"left\"\nversion = \"0.1.0\"\n[dependencies]\nshared_core = { path = \"../shared_core\" }\n[lib]\npath = \"src/lib.slime\"\n",
    );
    write_file(
        &ws.join("left/src/lib.slime"),
        "use shared_core.core_scale\npub fn parse(x: i32) -> i32 { core_scale(x) + 10 }\n",
    );

    // right -> shared_core_link, ALSO exports `parse`
    let right_dep = if shared_link.exists() {
        "../shared_core_link"
    } else {
        "../shared_core"
    };
    write_file(
        &ws.join("right/slime.toml"),
        &format!(
            "[package]\nname = \"right\"\nversion = \"0.1.0\"\n[dependencies]\nshared_core = \"{right_dep}\"\n[lib]\npath = \"src/lib.slime\"\n"
        ),
    );
    write_file(
        &ws.join("right/src/lib.slime"),
        "use shared_core.{core_scale as scale_fn}\npub fn parse(x: i32) -> i32 { scale_fn(x) + 100 }\n",
    );

    // app -> left + right, disambiguating `parse` via aliases!
    write_file(
        &ws.join("app/slime.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n[dependencies]\nleft = \"../left\"\nright = \"../right\"\n[[bin]]\nname = \"app\"\npath = \"src/main.slime\"\n",
    );
    write_file(
        &ws.join("app/src/main.slime"),
        "use left.{parse as parse_left}\nuse right.{parse as parse_right}\npub fn main() -> i32 {\n    parse_left(5) + parse_right(5)\n}\n",
    );

    let mut compiled = compile_package(
        &ws.join("app"),
        &CompilePkgOptions {
            target: TargetKind::Native,
            profile: BuildProfile::Release,
            locked: false,
            offline: true,
            ..Default::default()
        },
    )
    .expect("compile diamond app");

    // Diamond unified: shared_core loaded exactly once!
    assert_eq!(compiled.graph.packages.len(), 4);
    verify_all(&mut compiled.mir).expect("verify diamond mir");

    let mut vm = Vm::new(&compiled.mir);
    // parse_left(5) = (5*2+3)+10 = 23; parse_right(5) = (5*2+3)+100 = 113; sum = 136!
    assert_eq!(vm.call_by_name("main", Vec::new()), Ok(Value::I32(136)));

    // Generate deterministic slime.lock and verify `--locked --offline` succeeds!
    let lock_path = ws.join("app/slime.lock");
    compiled.lockfile.save(&lock_path).expect("save lockfile");
    let locked_ok = compile_package(
        &ws.join("app"),
        &CompilePkgOptions {
            target: TargetKind::Native,
            profile: BuildProfile::Release,
            locked: true,
            offline: true,
            ..Default::default()
        },
    );
    assert!(locked_ok.is_ok(), "locked offline build must pass: {locked_ok:?}");

    // Tamper with shared_core source and confirm `--locked --offline` rejects naming `shared_core`!
    write_file(
        &ws.join("shared_core/src/lib.slime"),
        "fn secret_bias() -> i32 { 99 }\npub fn core_scale(x: i32) -> i32 { x * 2 + secret_bias() }\n",
    );
    let corrupt_errs = compile_package(
        &ws.join("app"),
        &CompilePkgOptions {
            target: TargetKind::Native,
            profile: BuildProfile::Release,
            locked: true,
            offline: true,
            ..Default::default()
        },
    )
    .expect_err("corrupt cache must fail --locked");
    assert!(corrupt_errs.iter().any(|d| d.message.contains("shared_core") && d.message.contains("hash mismatch")));

    // Validate Lockfile parse round-trip determinism.
    let reparsed = Lockfile::parse(&compiled.lockfile.to_toml()).expect("reparse lockfile");
    assert_eq!(reparsed, compiled.lockfile);

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn rejects_private_export_ambiguous_import_and_shortest_cycle() {
    let ws = temp_ws("errors");

    // 1. Private export rejection across BOTH Native and Web targets.
    write_file(
        &ws.join("lib_priv/slime.toml"),
        "[package]\nname = \"lib_priv\"\nversion = \"0.1.0\"\n",
    );
    write_file(
        &ws.join("lib_priv/src/lib.slime"),
        "fn hidden() -> i32 { 1 }\npub fn shown() -> i32 { hidden() }\n",
    );
    write_file(
        &ws.join("bad_priv/slime.toml"),
        "[package]\nname = \"bad_priv\"\nversion = \"0.1.0\"\n[dependencies]\nlib_priv = \"../lib_priv\"\n",
    );
    write_file(
        &ws.join("bad_priv/src/main.slime"),
        "use lib_priv.hidden\npub fn main() -> i32 { hidden() }\n",
    );
    for target in [TargetKind::Native, TargetKind::Web] {
        let errs = resolve_package_graph(&ws.join("bad_priv"), target)
            .expect_err("private import must fail");
        assert!(errs.iter().any(|d| d.code.as_ref().is_some_and(|c| c.0 == "E0210")));
    }

    // 2. Ambiguous unaliased import rejection (E0211).
    write_file(
        &ws.join("dep_a/slime.toml"),
        "[package]\nname = \"dep_a\"\nversion = \"0.1.0\"\n",
    );
    write_file(&ws.join("dep_a/src/lib.slime"), "pub fn parse() -> i32 { 1 }\n");
    write_file(
        &ws.join("dep_b/slime.toml"),
        "[package]\nname = \"dep_b\"\nversion = \"0.1.0\"\n",
    );
    write_file(&ws.join("dep_b/src/lib.slime"), "pub fn parse() -> i32 { 2 }\n");
    write_file(
        &ws.join("bad_ambig/slime.toml"),
        "[package]\nname = \"bad_ambig\"\nversion = \"0.1.0\"\n[dependencies]\ndep_a = \"../dep_a\"\ndep_b = \"../dep_b\"\n",
    );
    write_file(
        &ws.join("bad_ambig/src/main.slime"),
        "use dep_a.parse\nuse dep_b.parse\npub fn main() -> i32 { parse() }\n",
    );
    let ambig = resolve_package_graph(&ws.join("bad_ambig"), TargetKind::Native)
        .expect_err("ambiguous import must fail");
    assert!(ambig.iter().any(|d| d.code.as_ref().is_some_and(|c| c.0 == "E0211")));

    // 3. Shortest-path cycle detection (a -> b -> c -> a, E0212).
    write_file(
        &ws.join("cyc_a/slime.toml"),
        "[package]\nname = \"cyc_a\"\nversion = \"0.1.0\"\n[dependencies]\ncyc_b = \"../cyc_b\"\n",
    );
    write_file(&ws.join("cyc_a/src/lib.slime"), "pub fn fa() -> i32 { 0 }\n");
    write_file(
        &ws.join("cyc_b/slime.toml"),
        "[package]\nname = \"cyc_b\"\nversion = \"0.1.0\"\n[dependencies]\ncyc_c = \"../cyc_c\"\n",
    );
    write_file(&ws.join("cyc_b/src/lib.slime"), "pub fn fb() -> i32 { 0 }\n");
    write_file(
        &ws.join("cyc_c/slime.toml"),
        "[package]\nname = \"cyc_c\"\nversion = \"0.1.0\"\n[dependencies]\ncyc_a = \"../cyc_a\"\n",
    );
    write_file(&ws.join("cyc_c/src/lib.slime"), "pub fn fc() -> i32 { 0 }\n");
    let cyc = resolve_package_graph(&ws.join("cyc_a"), TargetKind::Native)
        .expect_err("cyclic deps must fail");
    assert!(cyc.iter().any(|d| d.code.as_ref().is_some_and(|c| c.0 == "E0212")));
    assert!(cyc.iter().any(|d| d.message.contains("->")));

    // Verify shortest-cycle helper directly on a graph with a 2-cycle and a 4-cycle.
    let mut g = std::collections::BTreeMap::new();
    g.insert("a".to_owned(), vec!["b".to_owned(), "x".to_owned()]);
    g.insert("b".to_owned(), vec!["a".to_owned()]);
    g.insert("x".to_owned(), vec!["y".to_owned()]);
    g.insert("y".to_owned(), vec!["z".to_owned()]);
    g.insert("z".to_owned(), vec!["a".to_owned()]);
    assert_eq!(
        find_shortest_cycle(&g),
        Some(vec!["a".to_owned(), "b".to_owned(), "a".to_owned()])
    );

    // 4. Missing dependency error names exact missing item.
    write_file(
        &ws.join("bad_miss/slime.toml"),
        "[package]\nname = \"bad_miss\"\nversion = \"0.1.0\"\n[dependencies]\nghost_dep = \"../does_not_exist\"\n",
    );
    write_file(&ws.join("bad_miss/src/main.slime"), "pub fn main() -> i32 { 0 }\n");
    let miss = resolve_package_graph(&ws.join("bad_miss"), TargetKind::Native)
        .expect_err("missing dep must fail");
    assert!(miss.iter().any(|d| d.message.contains("ghost_dep")));

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn workspace_two_clients_share_order_policy_and_emit_iface_json() {
    let ws = temp_ws("workspace");
    write_file(
        &ws.join("slime.toml"),
        "[workspace]\nmembers = [\"cli_client\", \"web_client\"]\n",
    );
    write_file(
        &ws.join("order_policy/slime.toml"),
        "[package]\nname = \"order_policy\"\nversion = \"0.2.0\"\n[lib]\npath = \"src/lib.slime\"\n",
    );
    write_file(
        &ws.join("order_policy/src/lib.slime"),
        r#"
@copy
pub struct Order {
    pub id: u64,
    pub cents: i64,
}

@copy
pub enum Decision {
    Insert,
    Unchanged,
    RejectNegative,
    ReviewConflict,
}

pub fn decide_cents(existing_cents: i64, incoming_cents: i64) -> i32 {
    if incoming_cents < 0i64 {
        return 2
    }
    if existing_cents == 0i64 {
        return 0
    }
    if existing_cents == incoming_cents {
        1
    } else {
        3
    }
}
"#,
    );
    write_file(
        &ws.join("cli_client/slime.toml"),
        "[package]\nname = \"cli_client\"\nversion = \"0.2.0\"\n[dependencies]\norder_policy = \"../order_policy\"\n[[bin]]\nname = \"cli\"\npath = \"src/main.slime\"\n",
    );
    write_file(
        &ws.join("cli_client/src/main.slime"),
        "use order_policy.decide_cents\npub fn check_conflict() -> i32 { decide_cents(1250i64, 1275i64) }\n",
    );
    write_file(
        &ws.join("web_client/slime.toml"),
        "[package]\nname = \"web_client\"\nversion = \"0.2.0\"\n[dependencies]\norder_policy = \"../order_policy\"\n[target.web.dependencies]\nweb_only = \"../web_only\"\n[lib]\npath = \"src/lib.slime\"\n",
    );
    write_file(
        &ws.join("web_client/src/lib.slime"),
        "use order_policy.decide_cents\npub fn check_conflict() -> i32 { decide_cents(1250i64, 1275i64) }\n",
    );
    write_file(
        &ws.join("web_only/slime.toml"),
        "[package]\nname = \"web_only\"\nversion = \"0.1.0\"\n",
    );
    write_file(&ws.join("web_only/src/lib.slime"), "pub fn web_tag() -> i32 { 7 }\n");

    let mut native_results = compile_workspace(
        &ws,
        &CompilePkgOptions {
            target: TargetKind::Native,
            profile: BuildProfile::Release,
            locked: false,
            offline: true,
            ..Default::default()
        },
    )
    .expect("compile native workspace");
    assert_eq!(native_results.len(), 2);
    // Native target excludes `web_only` target-specific dep!
    assert!(!native_results[1].graph.packages.contains_key("web_only"));

    for pkg in &mut native_results {
        verify_all(&mut pkg.mir).expect("verify client mir");
        let mut vm = Vm::new(&pkg.mir);
        assert_eq!(
            vm.call_by_name("check_conflict", Vec::new()),
            Ok(Value::I32(3))
        );
    }

    // Web target includes `web_only`!
    let web_pkg = compile_package(
        &ws.join("web_client"),
        &CompilePkgOptions {
            target: TargetKind::Web,
            profile: BuildProfile::Release,
            locked: false,
            offline: true,
            ..Default::default()
        },
    )
    .expect("compile web_client");
    assert!(web_pkg.graph.packages.contains_key("web_only"));

    // Verify `.slime.iface.json` and §8 Type Projection JSON via python3 `json.loads`.
    let iface = &native_results[0].interfaces["order_policy"];
    assert_eq!(iface.iface_version, PACKAGE_IFACE_VERSION);
    assert!(iface.types.iter().any(|t| {
        t.name == "Order"
            && t.schema_version == TYPE_PROJECTION_VERSION
            && t.layout_promise == "copy"
            && t.fields.iter().any(|f| f.stable_id == "order_policy.Order.cents")
    }));
    let json = iface.to_json();
    let py = Command::new("python3")
        .arg("-c")
        .arg("import json, sys; d = json.loads(sys.stdin.read()); assert d['iface_version'] == 1; assert any(t['name']=='Order' for t in d['types'])")
        .stdin(std::process::Stdio::piped())
        .spawn()
        .and_then(|mut child| {
            use std::io::Write as _;
            if let Some(mut stdin) = child.stdin.take() {
                stdin.write_all(json.as_bytes())?;
            }
            child.wait()
        })
        .expect("python3 json check");
    assert!(py.success(), "invalid iface JSON: {json}");

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn preserves_utf8_comments_raw_strings_and_rejects_truncated_lock_version() {
    // 1. Reject 64-bit truncated lock_version = (1 << 32) + 1 = 4294967297!
    let bad_lock = "lock_version = 4294967297\ntoolchain = \"slime-0.2.0\"\ntarget = \"native\"\n";
    let err = Lockfile::parse(bad_lock).expect_err("truncated lock_version must be rejected");
    assert!(err.contains("4294967297"), "unexpected error: {err}");

    // 2. Preserve multi-byte UTF-8, nested block comments, and raw strings during mangling.
    let ws = temp_ws("utf8_mangle");
    write_file(
        &ws.join("dep/slime.toml"),
        "[package]\nname = \"dep\"\nversion = \"0.1.0\"\n",
    );
    write_file(
        &ws.join("dep/src/lib.slime"),
        "// café ✓ parse\n/* outer /* inner parse */ parse */\npub fn parse(x: i32) -> i32 {\n    let _s = \"café parse\"\n    let _r = r#\"raw parse\"#\n    x + 1\n}\n",
    );
    write_file(
        &ws.join("app/slime.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n[dependencies]\ndep = \"../dep\"\n",
    );
    write_file(
        &ws.join("app/src/main.slime"),
        "use dep.parse\npub fn main() -> i32 { parse(41) }\n",
    );
    let compiled = compile_package(&ws.join("app"), &CompilePkgOptions::default())
        .expect("compile utf8/raw dep");
    assert!(compiled.linked_source.contains("// café ✓ parse"));
    assert!(compiled.linked_source.contains("/* outer /* inner parse */ parse */"));
    assert!(compiled.linked_source.contains("\"café parse\""));
    assert!(compiled.linked_source.contains("r#\"raw parse\"#"));
    assert!(compiled.linked_source.contains("pub fn __pkg_dep__parse"));

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn vendored_versions_are_checked_on_every_edge_even_after_diamond_unification() {
    let ws = temp_ws("version_edges");
    for name in ["app", "left", "right", "shared"] {
        write_file(&ws.join(name).join("src/lib.slime"), "pub fn value() -> i32 { 1 }\n");
    }
    write_file(
        &ws.join("app/slime.toml"),
        "[package]\nname = \"app\"\n[dependencies]\nleft = \"../left\"\nright = \"../right\"\n",
    );
    let app = ws.join("app");
    let shared = ws.join("shared/slime.toml");
    write_file(&shared, "[package]\nname = \"shared\"\nversion = \"1.4.0\"\n");
    let client = |name: &str, requirement: &str| {
        write_file(
            &ws.join(name).join("slime.toml"),
            &format!(
                "[package]\nname = \"{name}\"\n[dependencies]\nshared = {{ path = \"../shared\", version = {requirement} }}\n"
            ),
        );
    };
    client("left", "\"^1.2\"");
    client("right", "\"=1.4.0\"");
    let resolve = || resolve_package_graph(&app, TargetKind::Native);
    let lock = resolve().expect("compatible diamond").to_lockfile();
    let mut changed = lock.clone();
    changed.packages[0].source = "path:another".into();
    let errors = slime_pkg::verify_lockfile(&changed, &lock).expect_err("source drift");
    assert!(errors[0].contains("source mismatch"));
    let mut duplicate = lock.clone();
    duplicate.packages.push(lock.packages[0].clone());
    assert!(slime_pkg::verify_lockfile(&lock, &duplicate).is_err());

    write_file(&shared, "[package]\nname = \"shared\"\nversion = \"1.5.0\"\n");
    let errors = resolve().expect_err("right pins the previous version");
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].code.as_ref().map(|c| c.0), Some("E0213"));
    assert!(errors[0].message.contains("right"));
    client("right", "\"~1.5\"");
    let upgraded = resolve().expect("compatible upgrade").to_lockfile();
    assert!(slime_pkg::verify_lockfile(&upgraded, &lock).is_err());
    for invalid in ["123", "\"bad\""] {
        client("right", invalid);
        assert!(resolve().is_err());
    }
}

#[test]
fn multi_target_lockfile_allows_both_targets_when_independent_and_rejects_mismatch() {
    let ws = temp_ws("multi_target_lock");
    write_file(
        &ws.join("shared/slime.toml"),
        "[package]\nname = \"shared\"\nversion = \"0.4.0\"\n",
    );
    write_file(
        &ws.join("shared/src/lib.slime"),
        "pub fn add_one(x: i32) -> i32 { x + 1 }\n",
    );

    let native_pkg = compile_package(
        &ws.join("shared"),
        &CompilePkgOptions {
            target: TargetKind::Native,
            profile: BuildProfile::Release,
            locked: false,
            offline: true,
            ..Default::default()
        },
    )
    .expect("compile native shared");
    assert_eq!(native_pkg.lockfile.targets, vec![TargetKind::Native, TargetKind::Web]);
    let toml = native_pkg.lockfile.to_toml();
    assert!(toml.contains("targets = [\"native\", \"web\"]"), "unexpected lockfile:\n{toml}");
    assert_eq!(Lockfile::parse(&toml).expect("reparse multi-target lock"), native_pkg.lockfile);
    native_pkg.lockfile.save(&ws.join("shared/slime.lock")).expect("save lock");

    // Same committed lockfile passes --locked --offline on BOTH Native and Web.
    for target in [TargetKind::Native, TargetKind::Web] {
        compile_package(
            &ws.join("shared"),
            &CompilePkgOptions {
                target,
                profile: BuildProfile::Release,
                locked: true,
                offline: true,
                ..Default::default()
            },
        )
        .unwrap_or_else(|e| panic!("expected locked {target:?} build to pass: {e:?}"));
    }

    // Legacy single-target lockfile passes for its target and rejects the other with E0221.
    let legacy_native = Lockfile {
        targets: vec![TargetKind::Native],
        ..native_pkg.lockfile.clone()
    };
    let legacy_toml = legacy_native.to_toml();
    assert!(legacy_toml.contains("target = \"native\""), "unexpected legacy lock:\n{legacy_toml}");
    legacy_native.save(&ws.join("shared/slime.lock")).expect("save legacy lock");
    assert!(compile_package(
        &ws.join("shared"),
        &CompilePkgOptions {
            target: TargetKind::Native,
            profile: BuildProfile::Release,
            locked: true,
            offline: true,
            ..Default::default()
        },
    )
    .is_ok());
    let mismatch = compile_package(
        &ws.join("shared"),
        &CompilePkgOptions {
            target: TargetKind::Web,
            profile: BuildProfile::Release,
            locked: true,
            offline: true,
            ..Default::default()
        },
    )
    .expect_err("legacy native-only lock must reject web");
    assert_eq!(mismatch[0].code.as_ref().map(|c| c.0), Some("E0221"));
    assert!(mismatch[0].message.contains("lockfile target mismatch"));

    // Narrowing package.targets invalidates a multi-target lockfile.
    native_pkg.lockfile.save(&ws.join("shared/slime.lock")).expect("restore multi lock");
    write_file(
        &ws.join("shared/slime.toml"),
        "[package]\nname = \"shared\"\nversion = \"0.4.0\"\ntargets = [\"native\"]\n",
    );
    let narrowed = compile_package(
        &ws.join("shared"),
        &CompilePkgOptions {
            target: TargetKind::Native,
            profile: BuildProfile::Release,
            locked: true,
            offline: true,
            ..Default::default()
        },
    )
    .expect_err("narrowed targets must fail against multi-target lock");
    assert_eq!(narrowed[0].code.as_ref().map(|c| c.0), Some("E0221"));

    // Target-specific dependencies emit single-target lockfiles.
    write_file(
        &ws.join("dep/slime.toml"),
        "[package]\nname = \"dep\"\nversion = \"0.1.0\"\n",
    );
    write_file(&ws.join("dep/src/lib.slime"), "pub fn v() -> i32 { 7 }\n");
    write_file(
        &ws.join("scoped/slime.toml"),
        "[package]\nname = \"scoped\"\nversion = \"0.1.0\"\n[target.web.dependencies]\ndep = \"../dep\"\n",
    );
    write_file(&ws.join("scoped/src/lib.slime"), "pub fn f() -> i32 { 1 }\n");
    let scoped_native = compile_package(
        &ws.join("scoped"),
        &CompilePkgOptions {
            target: TargetKind::Native,
            profile: BuildProfile::Release,
            locked: false,
            offline: true,
            ..Default::default()
        },
    )
    .expect("compile scoped native");
    assert_eq!(scoped_native.lockfile.targets, vec![TargetKind::Native]);
    scoped_native.lockfile.save(&ws.join("scoped/slime.lock")).expect("save scoped lock");
    let scoped_err = compile_package(
        &ws.join("scoped"),
        &CompilePkgOptions {
            target: TargetKind::Web,
            profile: BuildProfile::Release,
            locked: true,
            offline: true,
            ..Default::default()
        },
    )
    .expect_err("target-specific native lock must reject web");
    assert_eq!(scoped_err[0].code.as_ref().map(|c| c.0), Some("E0221"));

    // Parser rejects ambiguous or malformed target declarations.
    let base = "lock_version = 1\ntoolchain = \"slime-0.3.0\"\n";
    assert!(Lockfile::parse(&format!("{base}target = \"native\"\ntargets = [\"native\"]\n")).is_err());
    assert!(Lockfile::parse(&format!("{base}targets = []\n")).is_err());
    assert!(Lockfile::parse(&format!("{base}targets = [\"web\", \"web\"]\n")).is_err());

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn package_entry_must_be_in_the_locked_source_set() {
    let ws = temp_ws("locked_entry");
    let root = ws.join("app");
    let manifest = root.join("slime.toml");
    let source = "pub fn value() -> i32 { 42 }\n";
    write_file(&ws.join("external.slime"), source);
    write_file(&root.join("target/generated.slime"), source);
    write_file(&root.join("src/lib.slime"), source);
    #[cfg(unix)]
    std::os::unix::fs::symlink(&root, root.join("loop")).expect("loop");
    for path in ["../external.slime", "target/generated.slime", "src/Lib.slime"] {
        write_file(
            &manifest,
            &format!("[package]\nname = \"app\"\n[lib]\npath = \"{path}\"\n"),
        );
        assert!(resolve_package_graph(&root, TargetKind::Native).is_err(), "{path}");
    }
    write_file(&manifest, "[package]\nname = \"app\"\n");
    let graph = resolve_package_graph(&root, TargetKind::Native).expect("local source");
    let app = &graph.packages["app"];
    assert_eq!(app.sha256, slime_pkg::hash_package_dir(&root).expect("hash"));
    write_file(&root.join("src/lib.slime"), "pub fn value() -> i32 { 0 }\n");
    assert_eq!(app.entry_source, source);
    assert_ne!(app.sha256, slime_pkg::hash_package_dir(&root).expect("hash"));
}

#[test]
fn offline_vendor_upgrade_downgrade_and_cache_integrity() {
    let ws = temp_ws("vendor");
    let release = |root: &Path, version: &str, result: i32| {
        let dir = root.join(".slime/vendor/math").join(version);
        write_file(
            &dir.join("slime.toml"),
            &format!("[package]\nname = \"math\"\nversion = \"{version}\"\n"),
        );
        write_file(
            &dir.join("src/lib.slime"),
            &format!("pub fn answer() -> i32 {{ {result} }}\n"),
        );
    };
    let pin = |root: &Path, version: &str| {
        write_file(
            &root.join("slime.toml"),
            &format!(
                "[package]\nname = \"client\"\n[dependencies]\nmath = {{ vendor = \"{version}\" }}\n"
            ),
        );
        write_file(
            &root.join("src/main.slime"),
            "use math.answer\npub fn main() -> i32 { answer() }\n",
        );
    };
    let build = |root: &Path, locked| compile_package(root, &CompilePkgOptions {
        offline: true,
        locked,
        ..Default::default()
    });
    let client = ws.join("first/client");
    let fresh = ws.join("second/renamed-checkout");
    pin(&client, "1.0.0");
    assert!(build(&client, false).is_err());
    release(&client, "1.0.0", 1);
    let original = build(&client, false).expect("initial install").lockfile;
    original.save(&client.join("slime.lock")).expect("lock");
    release(&client, "2.0.0", 2);
    let verify = |root: &Path, wanted| {
        let compiled = build(root, true).expect("locked offline rebuild");
        let mut vm = Vm::new(&compiled.mir);
        assert_eq!(vm.call_by_name("main", vec![]), Ok(Value::I32(wanted)));
    };
    verify(&client, 1);
    pin(&client, "2.0.0");
    assert!(build(&client, true).is_err());
    let upgraded = build(&client, false).expect("upgrade").lockfile;
    upgraded.save(&client.join("slime.lock")).expect("relock");
    verify(&client, 2);
    pin(&client, "1.0.0");
    original.save(&client.join("slime.lock")).expect("restore lock");
    verify(&client, 1);

    pin(&fresh, "2.0.0");
    upgraded.save(&fresh.join("slime.lock")).expect("copy lock");
    assert!(build(&fresh, true).is_err());
    release(&fresh, "2.0.0", 2);
    verify(&fresh, 2);
    release(&fresh, "2.0.0", 99);
    let errors = build(&fresh, true).expect_err("modified source");
    assert!(errors.iter().any(|d| d.message.contains("content hash mismatch")));
}

#[test]
fn aliases_round_trip_and_diagnostics_use_original_offsets() {
    use slime_diagnostics::SourceMap;
    use slime_pkg::{compile_package_with_sources, parse_use_lines};

    let ws = temp_ws("alias_offsets");
    let app = ws.join("client");
    write_file(&ws.join("math/slime.toml"), "[package]\nname = \"math\"\n");
    write_file(
        &ws.join("math/lib.slime"),
        "pub fn twice(x: i32) -> i32 { x * 2 }\npub fn zero() -> i32 { 0 }\n",
    );
    write_file(
        &app.join("slime.toml"),
        "[package]\nname = \"client\"\n[dependencies]\nmath = \"../math\"\n",
    );
    let imports = "/*\nuse ghost.thing\n*/\nuse math.{\n    twice as d,\n}\nuse math.zero as z\n";
    let formatted = slime_syntax::format_source(imports).expect("format aliases");
    for text in [imports, &formatted] {
        let names = parse_use_lines(text);
        assert_eq!(names.len(), 2);
        assert_eq!(names[0].alias, "d");
        assert_eq!(names[1].alias, "z");
    }
    let source = format!("{imports}pub fn result() -> i32 {{ d(z()) + missing }}\n");
    write_file(&app.join("lib.slime"), &source);
    let mut map = SourceMap::new();
    let errors = compile_package_with_sources(&app, &CompilePkgOptions::default(), &mut map)
        .expect_err("unresolved name");
    let span = errors.iter()
        .find(|e| e.message.contains("missing"))
        .and_then(|e| e.primary_span())
        .unwrap_or_else(|| panic!("missing diagnostic: {errors:?}"));
    let file = map.get(span.file).expect("registered source");
    assert_eq!(file.name(), "client/lib.slime");
    assert_eq!(file.source(), source);
    assert_eq!(&source[span.start as usize..span.end as usize], "missing");
    write_file(&app.join("lib.slime"), &source.replace("missing", "1"));
    compile_package(&app, &CompilePkgOptions::default()).expect("corrected program");
}

#[test]
fn imported_names_end_ranges_and_fields_keep_their_names() {
    let ws = temp_ws("ranges_fields");
    write_file(
        &ws.join("things/slime.toml"),
        "[package]\nname = \"things\"\nversion = \"0.1.0\"\n[lib]\npath = \"src/lib.slime\"\n",
    );
    write_file(
        &ws.join("things/src/lib.slime"),
        "pub const LAST: u32 = 5u32\n\
         pub struct Car {\n    pub wear: u32,\n    laps: u32\n}\n\
         pub fn new_car(wear: u32) -> Car {\n    let laps: u32 = LAST\n    Car { wear: wear, laps: laps }\n}\n\
         pub fn laps(c: Car) -> u32 { c.laps }\n\
         pub fn wear(x: u32) -> u32 { x * 2u32 }\n",
    );
    write_file(
        &ws.join("app/slime.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n[dependencies]\nthings = { path = \"../things\" }\n[[bin]]\nname = \"app\"\npath = \"src/main.slime\"\n",
    );
    write_file(
        &ws.join("app/src/main.slime"),
        "use things.{LAST, new_car, wear, laps}\n\
         pub fn main() -> u32 {\n    let mut s = 0u32\n\
         for i in 0u32..LAST { s += i }\n\
         for i in 0u32..=LAST { s += i }\n\
         for i in 0u32..wear(2u32) { s += i }\n\
         let c = new_car(100u32)\n    s + wear(c.wear) + laps(c) * 1000u32\n}\n",
    );
    let mut compiled = compile_package(
        &ws.join("app"),
        &CompilePkgOptions {
            target: TargetKind::Native,
            profile: BuildProfile::Release,
            locked: false,
            offline: true,
            ..Default::default()
        },
    )
    .expect("compile app");
    verify_all(&mut compiled.mir).expect("verify");
    let mut vm = Vm::new(&compiled.mir);
    // 10 + 15 + 6 + 200 + 5000
    assert_eq!(vm.call_by_name("main", Vec::new()), Ok(Value::U32(5231)));
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn manifest_parses_editions_and_defaults_to_v04() {
    use slime_pkg::{Edition, Manifest};

    let omitted = Manifest::parse("[package]\nname = \"demo\"\n").expect("omitted edition");
    assert_eq!(omitted.package.expect("pkg").edition, Edition::V04);

    let v04 = Manifest::parse("[package]\nname = \"demo\"\nedition = \"0.4\"\n").expect("0.4");
    assert_eq!(v04.package.expect("pkg").edition, Edition::V04);

    let v05 = Manifest::parse("[package]\nname = \"demo\"\nedition = \"0.5\"\n").expect("0.5");
    assert_eq!(v05.package.expect("pkg").edition, Edition::V05);

    let legacy = Manifest::parse("[package]\nname = \"demo\"\nedition = \"2026\"\n").expect("2026");
    assert_eq!(legacy.package.expect("pkg").edition, Edition::V04);

    let bad = Manifest::parse("[package]\nname = \"demo\"\nedition = \"0.3\"\n")
        .expect_err("reject unsupported edition");
    assert!(bad.contains("0.4") && bad.contains("0.5"), "got {bad}");

    let non_str = Manifest::parse("[package]\nname = \"demo\"\nedition = 5\n")
        .expect_err("reject non-string edition");
    assert!(non_str.contains("must be a string"), "got {non_str}");
}

#[test]
fn manifest_validates_min_compiler_version_and_reports_unknown_keys() {
    use slime_pkg::Manifest;

    let ok_exact = Manifest::parse("[package]\nname = \"demo\"\nslime = \"0.0.8\"\n");
    assert!(ok_exact.is_ok(), "{ok_exact:?}");
    let ok_req = Manifest::parse("[package]\nname = \"demo\"\nslime = \">=0.0.8\"\n");
    assert!(ok_req.is_ok(), "{ok_req:?}");
    let too_new = Manifest::parse("[package]\nname = \"demo\"\nslime = \"9.9.9\"\n")
        .expect_err("reject newer required compiler");
    assert!(too_new.contains("9.9.9") && too_new.contains(env!("CARGO_PKG_VERSION")), "got {too_new}");
    let bad_req = Manifest::parse("[package]\nname = \"demo\"\nslime = \"nope\"\n")
        .expect_err("reject invalid compiler version");
    assert!(bad_req.contains("invalid `slime`"), "got {bad_req}");

    let (_, warnings) = Manifest::parse_with_warnings(
        "[package]\nname = \"demo\"\nentry = \"src/main.slime\"\nunknown_pkg = 1\n\
         [dependencies]\nhelper = { path = \"../helper\", bogon = true }\n\
         [extra]\nfoo = \"bar\"\n",
    )
    .expect("unknown keys warn rather than fail");
    assert!(warnings.iter().any(|w| w.contains("unknown_pkg")), "{warnings:?}");
    assert!(warnings.iter().any(|w| w.contains("bogon")), "{warnings:?}");
    assert!(warnings.iter().any(|w| w.contains("extra")), "{warnings:?}");
    assert!(!warnings.iter().any(|w| w.contains("entry")), "{warnings:?}");
}

#[test]
fn package_interface_records_return_loan_bitmasks_and_from_sources() {
    use std::collections::BTreeSet;
    use slime_hir::{lower_module, ModuleId};
    use slime_pkg::PackageInterface;
    use slime_syntax::parse;

    let src = r#"
pub struct User { pub score: i32 }
pub fn longer(a: str, b: str) -> str from a, b { a }
pub fn edit(mut u: User) -> mut User { u }
pub fn mixed(mut a: User, b: User) -> (mut User, view User) from a, b { (a, b) }
pub fn static_msg() -> str { "hi" }
"#;
    let parsed = parse(slime_diagnostics::FileId(0), src);
    assert!(!parsed.diagnostics.has_errors(), "{:?}", parsed.diagnostics);
    let hir = lower_module(ModuleId(0), &parsed.module);
    let mut public = BTreeSet::new();
    for name in ["User", "longer", "edit", "mixed", "static_msg"] {
        public.insert(name.to_owned());
    }
    let iface = PackageInterface::from_hir("views_demo", "0.1.0", &[TargetKind::Native], &hir, &public);
    let find = |n: &str| iface.functions.iter().find(|f| f.name == n).unwrap_or_else(|| panic!("missing {n}"));

    let longer = find("longer");
    assert_eq!((longer.return_loan_mask, longer.return_loan_mut_mask), (0b11, 0));
    assert_eq!(longer.return_from, vec!["a", "b"]);

    let edit = find("edit");
    assert_eq!((edit.return_loan_mask, edit.return_loan_mut_mask), (0, 0b1));
    assert_eq!(edit.ret, "mut User");
    assert_eq!(edit.return_from, vec!["u"]);

    let mixed = find("mixed");
    assert_eq!((mixed.return_loan_mask, mixed.return_loan_mut_mask), (0b10, 0b01));
    assert_eq!(mixed.ret, "(mut User, view User)");
    assert_eq!(mixed.return_from, vec!["a", "b"]);

    let static_msg = find("static_msg");
    assert_eq!((static_msg.return_loan_mask, static_msg.return_loan_mut_mask), (0, 0));
    assert!(static_msg.return_from.is_empty());

    let json = iface.to_json();
    let status = std::process::Command::new("python3")
        .arg("-c")
        .arg(
            "import json, sys; d = json.loads(sys.stdin.read()); \
             fs = {f['name']: f for f in d['functions']}; \
             assert fs['longer']['return_loan_mask'] == 3 and fs['longer']['return_loan_mut_mask'] == 0 and fs['longer']['return_from'] == ['a', 'b']; \
             assert fs['edit']['return_loan_mask'] == 0 and fs['edit']['return_loan_mut_mask'] == 1 and fs['edit']['ret'] == 'mut User'; \
             assert fs['mixed']['return_loan_mask'] == 2 and fs['mixed']['return_loan_mut_mask'] == 1 and fs['mixed']['ret'] == '(mut User, view User)'; \
             assert fs['static_msg']['return_loan_mask'] == 0 and fs['static_msg']['return_from'] == []",
        )
        .stdin(std::process::Stdio::piped())
        .spawn()
        .and_then(|mut child| {
            use std::io::Write;
            child.stdin.as_mut().expect("stdin").write_all(json.as_bytes())?;
            child.wait()
        })
        .expect("validate iface json via python3");
    assert!(status.success(), "iface json check failed: {json}");
}
