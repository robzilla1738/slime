//! Independent blind adversarial tests for L13 `slime-pkg` workspace trust policy,
//! source scanning, and `@slime-obligation(...)` verification.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use slime_pkg::{
    resolve_package_graph, verify_package_permissions, verify_trust_path, ObligationStatus,
    TargetKind, TrustVerifyOptions,
};

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "slime_l13_rev_pkg_{label}_{}_{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn non_virtual_root_workspace_checks_members_under_forbid_trusted() {
    let tmp = TempDir::new("non_virtual_ws");
    fs::create_dir_all(tmp.0.join("src")).expect("mkdir src");
    fs::create_dir_all(tmp.0.join("member_a/src")).expect("mkdir member_a/src");
    fs::write(
        tmp.0.join("slime.toml"),
        "[workspace]\nmembers = [\"member_a\"]\nforbid_trusted = true\n\n[package]\nname = \"root\"\nversion = \"0.1.0\"\n",
    )
    .expect("write root manifest");
    fs::write(tmp.0.join("src/main.slime"), "pub fn main() -> i32 { 0 }\n").expect("write main");
    fs::write(
        tmp.0.join("member_a/slime.toml"),
        "[package]\nname = \"member_a\"\nversion = \"0.1.0\"\ntrusted = true\n",
    )
    .expect("write member manifest");
    fs::write(
        tmp.0.join("member_a/src/lib.slime"),
        "pub fn f() -> i32 { 1 }\n",
    )
    .expect("write member lib");

    let report = verify_trust_path(&tmp.0, TrustVerifyOptions::default()).expect("verify workspace");
    assert!(
        !report.passed(false),
        "non-virtual workspace with forbid_trusted=true must inspect member_a and reject trusted=true: {report:?}"
    );
}

#[test]
fn duplicate_obligation_expr_and_trailing_comment_not_silently_bypassed() {
    let tmp = TempDir::new("ob_bypass");
    let f = tmp.0.join("bad.slime");
    fs::write(
        &f,
        r#"// @slime-obligation(id="dup", kind="alignment", expr="align=3", expr="align=8")
pub fn a() -> i32 { 0 } // @slime-obligation(id="trail", kind="alignment", expr="align=3")
"#,
    )
    .expect("write bad.slime");

    let report = verify_trust_path(&f, TrustVerifyOptions::default()).expect("verify bad.slime");
    assert!(
        !report.passed(false),
        "duplicate expr override and trailing failing obligation must not pass: {report:?}"
    );
    assert!(
        report.total_obligations >= 2,
        "expected both obligations to be parsed, got {}: {report:?}",
        report.total_obligations
    );
}

#[test]
fn utf8_obligation_id_is_not_corrupted() {
    let tmp = TempDir::new("utf8_ob");
    let f = tmp.0.join("utf8.slime");
    fs::write(
        &f,
        "// @slime-obligation(id=\"café\", kind=\"alignment\", expr=\"align=8\")\npub fn ok() -> i32 { 0 }\n",
    )
    .expect("write utf8.slime");
    let report = verify_trust_path(&f, TrustVerifyOptions::default()).expect("verify utf8.slime");
    assert_eq!(report.packages[0].obligations[0].id, "café");
}

#[test]
fn prototype_only_c_witness_and_commented_slime_witness_rejected() {
    let tmp = TempDir::new("fake_witness");
    let c_file = tmp.0.join("fake.h");
    fs::write(
        &c_file,
        "/* @slime-obligation(id=\"w1\", kind=\"provenance\", expr=\"checked\", witness=\"fake_proto\") */\nvoid fake_proto(void);\n",
    )
    .expect("write fake.h");
    let c_report = verify_trust_path(&c_file, TrustVerifyOptions::default()).expect("verify fake.h");
    assert_eq!(
        c_report.packages[0].obligations[0].status,
        ObligationStatus::Unproven,
        "declaration-only C prototype must not count as a verification witness: {c_report:?}"
    );

    let s_file = tmp.0.join("fake.slime");
    fs::write(
        &s_file,
        "/*\nfn commented_fn() {}\n*/\n// @slime-obligation(id=\"w2\", kind=\"provenance\", expr=\"checked\", witness=\"commented_fn\")\npub fn ok() -> i32 { 0 }\n",
    )
    .expect("write fake.slime");
    let s_report =
        verify_trust_path(&s_file, TrustVerifyOptions::default()).expect("verify fake.slime");
    assert_eq!(
        s_report.packages[0].obligations[0].status,
        ObligationStatus::Unproven,
        "commented-out fn must not count as a verification witness: {s_report:?}"
    );
}

#[test]
fn atomic_fence_obligation_supported() {
    let tmp = TempDir::new("fence");
    let f = tmp.0.join("fence.slime");
    fs::write(
        &f,
        "// @slime-obligation(id=\"f1\", kind=\"atomic_ordering\", expr=\"op=fence,order=release\")\npub fn ok() -> i32 { 0 }\n",
    )
    .expect("write fence.slime");
    let report = verify_trust_path(&f, TrustVerifyOptions::default()).expect("verify fence.slime");
    assert_eq!(
        report.packages[0].obligations[0].status,
        ObligationStatus::DeclaredValid,
        "valid C11 fence memory order should be accepted as DeclaredValid (not AST-bound): {report:?}"
    );
}

#[test]
fn verify_package_permissions_enforces_workspace_forbid_trusted() {
    let tmp = TempDir::new("perm_ban");
    fs::create_dir_all(tmp.0.join("trusted_pkg/src")).expect("mkdir trusted_pkg/src");
    fs::write(
        tmp.0.join("slime.toml"),
        "[workspace]\nmembers = [\"trusted_pkg\"]\nforbid_trusted = true\n",
    )
    .expect("write workspace manifest");
    fs::write(
        tmp.0.join("trusted_pkg/slime.toml"),
        "[package]\nname = \"trusted_pkg\"\nversion = \"0.1.0\"\ntrusted = true\n",
    )
    .expect("write trusted_pkg manifest");
    fs::write(
        tmp.0.join("trusted_pkg/src/lib.slime"),
        "pub fn x() -> i32 { 0 }\n",
    )
    .expect("write trusted_pkg lib");
    let graph = resolve_package_graph(&tmp.0.join("trusted_pkg"), TargetKind::Native)
        .expect("resolve package graph");
    let diags = verify_package_permissions(&graph, None);
    assert!(
        !diags.is_empty(),
        "verify_package_permissions must enforce enclosing [workspace] forbid_trusted = true"
    );
}
