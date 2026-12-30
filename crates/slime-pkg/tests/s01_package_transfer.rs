//! S01: legal scoped borrows and refused transfers across package boundaries.

use slime_pkg::{compile_package, CompilePkgOptions};
use std::fs;
use std::path::PathBuf;

fn workspace(case: &str, library: &str, client: &str) -> PathBuf {
    let base = std::env::temp_dir().join(format!("slime_s01_pkg_{case}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    for (name, source, deps) in [
        ("dep", library, ""),
        (
            "client",
            client,
            "[dependencies]\ndep = { path = \"../dep\" }\n",
        ),
    ] {
        let root = base.join(name);
        fs::create_dir_all(root.join("src")).expect("package dir");
        fs::write(
            root.join("slime.toml"),
            format!(
                "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n{deps}[lib]\npath = \"src/lib.slime\"\n"
            ),
        )
        .expect("manifest");
        fs::write(root.join("src/lib.slime"), source).expect("source");
    }
    base.join("client")
}

const DEP: &str = r#"
pub view struct BorrowedPacket { pub tag: i32, pub payload: str }
pub struct OwnedPacket { pub tag: u32, pub label: String }
pub fn relay<T>(ch: Chan<T>, take value: T) -> bool { ch.send(value) }
pub fn observe_text(value: str) -> u64 { value.len().to_u64() }
"#;

fn accepted(case: &str, client: &str) {
    let root = workspace(case, DEP, client);
    match compile_package(&root, &CompilePkgOptions::default()) {
        Ok(_) => {}
        Err(diags) => panic!("expected `{case}` to compile: {diags:?}"),
    }
}

fn rejected(case: &str, client: &str) -> Vec<slime_diagnostics::Diagnostic> {
    let root = workspace(case, DEP, client);
    match compile_package(&root, &CompilePkgOptions::default()) {
        Ok(_) => panic!("expected `{case}` to be rejected"),
        Err(diags) => diags,
    }
}

#[test]
fn legal_scoped_borrow_and_owned_transfer_cross_package_boundaries() {
    accepted(
        "scoped_borrow",
        r#"
use dep.{observe_text}
pub fn scoped(label: String) -> u64 {
    let text = label.as_str()
    let seen = AtomicU64.new(0u64)
    tasks { spawn { seen.store(observe_text(text)) } }
    seen.load()
}
"#,
    );
    accepted(
        "owned_transfer",
        r#"
use dep.{relay, OwnedPacket}
pub fn forward(ch: Chan<OwnedPacket>, take value: OwnedPacket) -> bool { relay(ch, value) }
pub fn direct(ch: Chan<String>, take value: String) -> bool { relay(ch, value) }
"#,
    );
}

#[test]
fn forbidden_transfers_across_packages_name_the_blocking_field() {
    let diags = rejected(
        "view_payload",
        r#"
use dep.BorrowedPacket
pub fn bad() { let _c: Chan<BorrowedPacket> = Chan.bounded(1usize) }
"#,
    );
    assert!(
        diags
            .iter()
            .any(|d| d.code.map(|c| c.as_str()) == Some("E0425") && d.message.contains("payload")),
        "view payload refusal must cross packages and name `payload`: {diags:?}"
    );

    let diags = rejected(
        "generic_borrow",
        r#"
use dep.relay
pub fn bad(ch: Chan<str>, value: str) -> bool { relay(ch, value) }
"#,
    );
    assert!(
        diags
            .iter()
            .any(|d| d.code.map(|c| c.as_str()) == Some("E0425")),
        "generic helper transfer must reject borrowed text: {diags:?}"
    );

    let diags = rejected(
        "relay_view_payload",
        r#"
use dep.{relay, BorrowedPacket}
pub fn bad(ch: Chan<BorrowedPacket>, value: BorrowedPacket) -> bool { relay(ch, value) }
"#,
    );
    assert!(
        diags
            .iter()
            .any(|d| d.code.map(|c| c.as_str()) == Some("E0425") && d.message.contains("payload")),
        "relayed view refusal must name `payload`: {diags:?}"
    );
}
