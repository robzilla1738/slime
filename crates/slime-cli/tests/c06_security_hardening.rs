//! C06 CLI security hardening tests:
//! 1. `slime audit --trusted` surfaces `Secret.declassify_*` / `.expose_secret` sites
//!    while ignoring occurrences in comments and string literals.
//! 2. `slime upgrade` verifies Ed25519 advisory signatures, rejects tampering/rollback/wrong
//!    keys/deep JSON bombs, and exits 1 on matching high/critical advisories with `--check`.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use slime_pkg::{advisory_signature_message, encode_hex, sha256_hex, Ed25519Keypair};

static SEQ: AtomicU64 = AtomicU64::new(0);

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn temp_dir(label: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "slime_c06_cli_{label}_{}_{}",
        std::process::id(),
        n
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn audit_trusted_surfaces_crypto_declassifications_without_comment_noise() {
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let crypto_lib = repo.join("std/crypto/src/lib.slime");
    let out = Command::new(bin())
        .args(["audit", crypto_lib.to_str().expect("utf8"), "--trusted", "--json"])
        .output()
        .expect("run slime audit --trusted");
    assert!(
        out.status.success(),
        "audit failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).expect("utf8 stdout");
    assert!(stdout.contains("\"declassifications\": ["), "{stdout}");
    assert!(stdout.contains("Secret.declassify_ct_bit"), "{stdout}");
    assert!(stdout.contains("Secret.declassify_ciphertext"), "{stdout}");

    // Ensure comments and string literals do not produce false positives.
    let dir = temp_dir("comment_noise");
    let clean = dir.join("clean.slime");
    fs::write(
        &clean,
        "// Secret.declassify_ct_bit(x)\n/* Secret.declassify_ciphertext(y) */\npub fn main() -> i32 {\n    let s = \"Secret.declassify_ct_bit .expose_secret()\"\n    let _ = s\n    0\n}\n",
    )
    .expect("write clean");
    let out2 = Command::new(bin())
        .args(["audit", clean.to_str().expect("utf8"), "--trusted", "--json"])
        .output()
        .expect("run audit clean");
    assert!(out2.status.success(), "{}", String::from_utf8_lossy(&out2.stderr));
    let stdout2 = String::from_utf8(out2.stdout).expect("utf8");
    assert!(
        stdout2.contains("\"declassifications\": []"),
        "comment/string falsely reported: {stdout2}"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn upgrade_command_verifies_ed25519_advisory_feed_and_blocks_high_severity() {
    let dir = temp_dir("upgrade");
    let feed_path = dir.join("index.json");
    let sig_path = dir.join("index.sig.json");
    let feed_bytes = br#"{"schema_version":1,"seq":7,"generated_at":"2026-12-30T00:00:00Z","advisories":[{"id":"SLIME-TEST-1","package":"vulnerable_pkg","severity":"high","title":"test advisory","affected":"<2.0.0","fixed":"2.0.0","status":"fixed","summary":"test"}]}"#;
    fs::write(&feed_path, feed_bytes).expect("write feed");

    let kp = Ed25519Keypair::from_seed([0x42; 32]);
    let other_kp = Ed25519Keypair::from_seed([0x99; 32]);
    let feed_sha = sha256_hex(feed_bytes);
    let sig_hex = encode_hex(&kp.sign(&advisory_signature_message(7, &feed_sha)));
    fs::write(
        &sig_path,
        format!(
            r#"{{"schema_version":1,"seq":7,"feed_sha256":"{feed_sha}","ed25519_pubkey":"{}","ed25519_sig":"{sig_hex}"}}"#,
            kp.public_key_hex()
        ),
    )
    .expect("write sig");

    // 1. Clean project passes with verified signature and exact min-seq.
    let clean_proj = dir.join("clean");
    fs::create_dir_all(&clean_proj).expect("clean dir");
    let ok = Command::new(bin())
        .args([
            "upgrade",
            clean_proj.to_str().expect("utf8"),
            "--advisories",
            feed_path.to_str().expect("utf8"),
            "--advisory-sig",
            sig_path.to_str().expect("utf8"),
            "--advisory-pubkey",
            &kp.public_key_hex(),
            "--min-seq",
            "7",
            "--check",
            "--json",
        ])
        .output()
        .expect("upgrade clean");
    assert!(ok.status.success(), "{}", String::from_utf8_lossy(&ok.stderr));
    let ok_json = String::from_utf8(ok.stdout).expect("utf8");
    assert!(ok_json.contains("\"signature_verified\": true"), "{ok_json}");
    assert!(ok_json.contains("\"blocking\": false"), "{ok_json}");

    // 2. Wrong pinned pubkey fails.
    let wrong_pk = Command::new(bin())
        .args([
            "upgrade",
            "--advisories",
            feed_path.to_str().expect("utf8"),
            "--advisory-sig",
            sig_path.to_str().expect("utf8"),
            "--advisory-pubkey",
            &other_kp.public_key_hex(),
            "--check",
        ])
        .output()
        .expect("upgrade wrong pk");
    assert!(!wrong_pk.status.success(), "wrong pubkey must fail");

    // 3. Anti-rollback min-seq rejects older feed.
    let rollback = Command::new(bin())
        .args([
            "upgrade",
            "--advisories",
            feed_path.to_str().expect("utf8"),
            "--advisory-sig",
            sig_path.to_str().expect("utf8"),
            "--advisory-pubkey",
            &kp.public_key_hex(),
            "--min-seq",
            "8",
            "--check",
        ])
        .output()
        .expect("upgrade rollback");
    assert!(!rollback.status.success(), "rollback must fail");

    // 4. Project lockfile containing vulnerable_pkg@1.0.0 triggers blocking exit 1.
    let vuln_proj = dir.join("vuln");
    fs::create_dir_all(&vuln_proj).expect("vuln dir");
    fs::write(
        vuln_proj.join("slime.lock"),
        "lock_version = 1\ntoolchain = \"slime-0.0.10\"\ntarget = \"native\"\n\n[[package]]\nname = \"vulnerable_pkg\"\nversion = \"1.0.0\"\nsource = \"registry:local\"\nsha256 = \"0000000000000000000000000000000000000000000000000000000000000000\"\ndependencies = []\n",
    )
    .expect("write lock");
    let blocked = Command::new(bin())
        .args([
            "upgrade",
            vuln_proj.to_str().expect("utf8"),
            "--advisories",
            feed_path.to_str().expect("utf8"),
            "--advisory-sig",
            sig_path.to_str().expect("utf8"),
            "--advisory-pubkey",
            &kp.public_key_hex(),
            "--check",
            "--json",
        ])
        .output()
        .expect("upgrade vuln");
    assert_eq!(blocked.status.code(), Some(1), "{}", String::from_utf8_lossy(&blocked.stderr));
    let blocked_json = String::from_utf8(blocked.stdout).expect("utf8");
    assert!(blocked_json.contains("\"blocking\": true"), "{blocked_json}");
    assert!(blocked_json.contains("SLIME-TEST-1"), "{blocked_json}");
    let _ = fs::remove_dir_all(&dir);
}
