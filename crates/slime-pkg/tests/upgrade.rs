//! Upgrade comparisons must recheck real clients without changing their dependency graph on disk.
use slime_pkg::{compare_upgrade, compile_package, CompilePkgOptions, Manifest, TargetKind};
use std::fs;
use std::path::PathBuf;

fn package(
    case: &str,
    dir: &str,
    name: &str,
    version: &str,
    options: &str,
    source: &str,
) -> PathBuf {
    let root = std::env::temp_dir()
        .join(format!("slime_upgrade_{case}_{}", std::process::id()))
        .join(dir);
    fs::create_dir_all(&root).expect("fixture directory");
    fs::write(
        root.join("slime.toml"),
        format!("[package]\nname = \"{name}\"\nversion = \"{version}\"\n{options}\n"),
    )
    .expect("manifest");
    fs::write(root.join("lib.slime"), source).expect("source");
    root
}

#[test]
fn checks_layout_failures_effects_targets_and_consumer_compilation() {
    let old = package(
        "changes",
        "old",
        "math",
        "1.0.0",
        "",
        r#"
@copy
pub struct Row { pub x: i32 }
@copy
pub enum OldError { Zero }
@no_alloc
pub fn value(row: Row) -> Result<i32, OldError> { Ok(row.x) }
pub fn twice(x: i32) -> i32 { x + x }
"#,
    );
    let new = package(
        "changes",
        "new",
        "math",
        "2.0.0",
        "targets = [\"native\"]",
        r#"
@copy
pub struct Row { pub x: i64 }
@copy
pub enum NewError { Invalid }
pub fn value(row: Row) -> Result<i64, NewError> uses { Clock } { Ok(row.x) }
pub fn twice(x: i32, y: i32) -> i32 { x + y }
"#,
    );
    let consumer = package(
        "changes",
        "app",
        "app",
        "1.0.0",
        "[dependencies]\nmath = { path = \"../old\", capabilities = [\"Clock\"] }",
        "use math.{twice as double}\npub fn calc() -> i32 { double(5) }\n",
    );
    let compiled = compile_package(&consumer, &CompilePkgOptions::default()).expect("baseline");
    assert_eq!(compiled.interfaces["app"].functions.len(), 1);
    let lock = consumer.join("slime.lock");
    fs::write(&lock, "sentinel").expect("lock");
    let report = compare_upgrade(&old, &new, &[consumer]).expect("report");
    assert!(report.breaking());
    for aspect in [
        "failure type",
        "type",
        "ABI layout",
        "effect",
        "requires",
        "signature",
        "target",
    ] {
        assert!(
            report
                .changes
                .iter()
                .any(|c| c.aspect == aspect && c.breaking),
            "{aspect}: {report:?}"
        );
    }
    assert_eq!(report.consumers.len(), 2);
    assert_eq!(report.consumers[0].target, TargetKind::Native);
    assert!(
        report.consumers[0]
            .errors
            .iter()
            .any(|e| e.contains("app/lib.slime:2:") && e.contains("E0309")),
        "{report:?}"
    );
    assert!(report.consumers[1]
        .errors
        .iter()
        .any(|e| e.contains("E0214")));
    assert_eq!(fs::read_to_string(lock).expect("lock"), "sentinel");
}

#[test]
fn private_edit_recompiles_without_public_breakage() {
    let old = package(
        "private",
        "old",
        "math",
        "1.0.0",
        "",
        "fn inner() -> i32 { 2 }\npub fn value() -> i32 { inner() }",
    );
    let new = package(
        "private",
        "new",
        "math",
        "1.0.1",
        "",
        "fn inner() -> i32 { 3 }\npub fn value() -> i32 { inner() }",
    );
    let consumer = package(
        "private",
        "app",
        "app",
        "1.0.0",
        "[dependencies]\nmath = \"../old\"",
        "use math.value\npub fn calc() -> i32 { value() }",
    );
    let report = compare_upgrade(&old, &new, std::slice::from_ref(&consumer)).expect("report");
    assert!(report.changes.is_empty(), "{report:?}");
    assert_eq!(report.consumers.len(), 2);
    assert!(!report.breaking());
    assert!(compare_upgrade(&new, &old, &[consumer])
        .expect_err("wrong baseline")
        .contains("baseline"));
}

#[test]
fn rejects_invalid_targets_and_rechecks_version_constraints() {
    for targets in ["[]", "\"web\"", "[\"web\", \"web\"]", "[\"invalid\"]"] {
        assert!(
            Manifest::parse(&format!("[package]\nname = \"math\"\ntargets = {targets}")).is_err()
        );
    }
    let old = package(
        "version",
        "old",
        "math",
        "1.0.0",
        "",
        "pub fn val() -> i32 { 1 }",
    );
    let new = package(
        "version",
        "new",
        "math",
        "2.0.0",
        "",
        "pub fn val() -> i32 { 1 }",
    );
    let consumer = package(
        "version",
        "app",
        "app",
        "1.0.0",
        "[dependencies]\nmath = { path = \"../old\", version = \"^1\" }",
        "use math.val\npub fn calc() -> i32 { val() }",
    );
    let report = compare_upgrade(&old, &new, &[consumer]).expect("report");
    assert!(report.changes.is_empty());
    assert!(report.breaking());
    assert!(report.consumers[0]
        .errors
        .iter()
        .any(|e| e.contains("E0213")));
}

#[test]
fn adding_a_function_and_relaxing_effects_preserves_existing_callers() {
    let old = package(
        "effects",
        "old",
        "math",
        "1.0.0",
        "",
        "pub fn val() -> i32 uses { Clock } { 1 }",
    );
    let new = package(
        "effects",
        "new",
        "math",
        "1.1.0",
        "",
        "@no_alloc\npub fn val() -> i32 { 1 }\npub fn extra() -> i32 uses { Clock } { 2 }",
    );
    let upgrade = compare_upgrade(&old, &new, &[]).expect("upgrade");
    assert!(!upgrade.changes.is_empty());
    assert!(!upgrade.breaking(), "{upgrade:?}");
    assert!(compare_upgrade(&new, &old, &[])
        .expect("downgrade")
        .breaking());
}

#[test]
fn vendor_pin_blocks_an_otherwise_compatible_upgrade() {
    let old = package(
        "pin",
        "client/.slime/vendor/math/1.0.0",
        "math",
        "1.0.0",
        "",
        "pub fn val() -> i32 { 1 }",
    );
    let new = package(
        "pin",
        "new",
        "math",
        "1.1.0",
        "",
        "pub fn val() -> i32 { 1 }",
    );
    let consumer = package(
        "pin",
        "client",
        "client",
        "1.0.0",
        "[dependencies]\nmath = { vendor = \"1.0.0\" }",
        "use math.val\npub fn calc() -> i32 { val() }",
    );
    let report = compare_upgrade(&old, &new, &[consumer]).expect("report");
    assert!(report.changes.is_empty());
    assert!(report.breaking());
    assert!(report.consumers[0]
        .errors
        .iter()
        .any(|e| e.contains("E0213")));
}

#[test]
fn nested_package_interfaces_match_standalone_builds() {
    package(
        "nested",
        "core",
        "core",
        "1.0.0",
        "",
        "@copy\npub struct Row { pub x: i32 }",
    );
    let mid = package("nested", "middle", "middle", "1.0.0", "[dependencies]\ncore = \"../core\"", "use core.Row\n@copy\npub struct Batch { pub row: Row }\npub fn val(b: Batch) -> i32 { b.row.x }");
    let app = package(
        "nested",
        "app",
        "app",
        "1.0.0",
        "[dependencies]\nmiddle = \"../middle\"",
        "pub fn value() -> i32 { 5 }",
    );
    let standalone = compile_package(&mid, &CompilePkgOptions::default()).expect("standalone");
    let compiled = compile_package(&app, &CompilePkgOptions::default()).expect("nested");
    assert_eq!(compiled.interfaces.len(), 3);
    assert_eq!(
        compiled.interfaces["middle"],
        standalone.interfaces["middle"]
    );
    let middle = &compiled.interfaces["middle"];
    assert_eq!(middle.functions[0].name, "val");
    assert_eq!(middle.functions[0].params[0].1, "Batch");
    assert_eq!(middle.types[0].fields[0].ty, "core.Row");
    assert_eq!(middle.types[0].fields[0].stable_id, "middle.Batch.row");
    assert!(!middle.to_json().contains("__pkg_"));
}

#[test]
fn vendor_comparison_changes_only_the_hypothetical_pin() {
    let old = package(
        "vendor_diff",
        "old",
        "math",
        "1.0.0",
        "",
        "pub fn val() -> i32 { 1 }",
    );
    let new = package(
        "vendor_diff",
        "new",
        "math",
        "1.1.0",
        "",
        "pub fn val() -> i32 { 2 }",
    );
    let next = package(
        "vendor_diff",
        "next",
        "math",
        "2.0.0",
        "",
        "pub fn val() -> i32 { 3 }",
    );
    let app = package(
        "vendor_diff",
        "client",
        "client",
        "1.0.0",
        "[dependencies]\nmath = { vendor = \"1.0.0\", version = \"^1\" }",
        "use math.val\npub fn main() -> i32 { val() }",
    );
    slime_pkg::vendor_package(&old, &app).expect("install baseline");
    let clients = std::slice::from_ref(&app);
    let compatible = slime_pkg::compare_upgrade_with_repin(&old, &new, clients, true)
        .expect("compare compatible version");
    assert!(!compatible.breaking(), "{compatible:?}");
    let incompatible = slime_pkg::compare_upgrade_with_repin(&old, &next, clients, true)
        .expect("compare incompatible version");
    assert!(incompatible
        .consumers
        .iter()
        .all(|c| c.errors.iter().any(|e| e.contains("E0213"))));
    let original = compile_package(&app, &CompilePkgOptions::default()).expect("reload");
    assert_eq!(original.graph.packages["math"].version, "1.0.0");
}

#[test]
fn reexported_contract_changes_use_each_facade_name() {
    let facade = |dir: &str, ty: &str, amount: u32| {
        let core = format!("{dir}_core");
        package(
            "facades",
            &core,
            "core_pkg",
            "1.0.0",
            "",
            &format!("pub type Id = {ty}\npub const AMOUNT: u32 = {amount}u32"),
        );
        package(
            "facades",
            dir,
            "facade",
            "1.0.0",
            &format!("[dependencies]\ncore_pkg = \"../{core}\""),
            "pub use core_pkg.{Id as Ticket, Id as Receipt, AMOUNT as COST}",
        )
    };
    let old = facade("old", "u32", 1);
    let new = facade("new", "u64", 2);
    let report = compare_upgrade(&old, &new, &[]).expect("compare facade");
    for (item, aspect) in [
        ("Ticket", "alias"),
        ("Receipt", "alias"),
        ("COST", "constant"),
    ] {
        assert!(
            report.changes.iter().any(|change| {
                change.item == item && change.aspect == aspect && change.breaking
            }),
            "missing {item} {aspect}: {report:?}"
        );
    }
}
