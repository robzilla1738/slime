//! Independent blind adversarial CLI tests for C06 (`slime audit --trusted` & `slime upgrade`).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn slime_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_slime"))
}

fn temp_dir(label: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "slime-c06-cli-rev-{label}-{}-{n}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn write_file(path: &Path, body: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("mkdir");
    }
    fs::write(path, body).expect("write");
}

#[test]
fn adv_audit_trusted_non_ascii_source_must_not_panic() {
    let dir = temp_dir("utf8");
    let file = dir.join("unicode.slime");
    // Non-ASCII UTF-8 outside comments/strings crashes naive byte-index `&src[i..]` scanners.
    write_file(
        &file,
        "pub fn main() -> i32 {\n    let café = 1i32\n    café\n}\n",
    );
    let out = Command::new(slime_bin())
        .args(["audit", file.to_str().expect("utf8 path"), "--trusted", "--json"])
        .output()
        .expect("run slime audit");
    let stderr = String::from_utf8_lossy(&out.stderr);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.code().is_some()
            && !stderr.contains("panicked at")
            && !stderr.contains("not a char boundary"),
        "slime audit panicked on non-ASCII UTF-8! status={:?}\nstdout={stdout}\nstderr={stderr}",
        out.status
    );
}

#[test]
fn adv_audit_trusted_catches_declassify_with_whitespace_and_format_string() {
    let dir = temp_dir("declass-evade");
    let file = dir.join("evade.slime");
    write_file(
        &file,
        concat!(
            "pub fn f(s: Secret<i32>, b: u8) -> String {\n",
            "    let _x = Secret . declassify_ct_bit(b)\n",
            "    let _y = Secret/*c*/.declassify_ct_bit(b)\n",
            "    let _z = s\n        .expose_secret()\n",
            "    \"{s.expose_secret()}\"\n",
            "}\n",
        ),
    );
    let out = Command::new(slime_bin())
        .args(["audit", file.to_str().expect("utf8 path"), "--trusted", "--json"])
        .output()
        .expect("run slime audit");
    assert!(
        out.status.success(),
        "slime audit failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    // All 4 call sites (space around dot, comment around dot, newline before dot, format string)
    // must appear in declassifications.
    let count = stdout.matches("declassify_ct_bit").count()
        + stdout.matches(".expose_secret").count();
    assert!(
        count >= 4,
        "audit --trusted missed obfuscated declassify/expose_secret sites (count={count}):\n{stdout}"
    );
}

#[test]
fn adv_upgrade_cli_flag_pairing_and_shipped_feed_and_ansi() {
    let dir = temp_dir("upgrade");
    let feed = dir.join("feed.json");
    write_file(
        &feed,
        r#"{"schema_version":1,"seq":1,"generated_at":"2026-12-30T00:00:00Z","advisories":[]}"#,
    );
    let sig = dir.join("feed.sig.json");
    write_file(&sig, "{}");

    // --advisory-sig without --advisory-pubkey must fail.
    let p1 = Command::new(slime_bin())
        .args([
            "upgrade",
            "--advisories",
            feed.to_str().expect("utf8 path"),
            "--advisory-sig",
            sig.to_str().expect("utf8 path"),
            "--check",
        ])
        .output()
        .expect("run");
    assert!(!p1.status.success());

    // --advisory-pubkey without --advisory-sig must fail.
    let p2 = Command::new(slime_bin())
        .args([
            "upgrade",
            "--advisories",
            feed.to_str().expect("utf8 path"),
            "--advisory-pubkey",
            &"0".repeat(64),
            "--check",
        ])
        .output()
        .expect("run");
    assert!(!p2.status.success());

    // Negative / non-numeric --min-seq must fail.
    let p3 = Command::new(slime_bin())
        .args([
            "upgrade",
            "--advisories",
            feed.to_str().expect("utf8 path"),
            "--min-seq",
            "-1",
        ])
        .output()
        .expect("run");
    assert!(!p3.status.success());

    // Directory passed as --advisories must fail cleanly.
    let p4 = Command::new(slime_bin())
        .args(["upgrade", "--advisories", dir.to_str().expect("utf8 path")])
        .output()
        .expect("run");
    assert!(!p4.status.success());

    // Untrusted CWD with spoofed docs/security/advisories/index.json silently shadows bundled feed.
    let spoof = dir.join("docs/security/advisories/index.json");
    write_file(
        &spoof,
        r#"{"schema_version":1,"seq":999,"generated_at":"2026-12-30T00:00:00Z","advisories":[]}"#,
    );
    let p5 = Command::new(slime_bin())
        .current_dir(&dir)
        .args(["upgrade", "--check", "--json"])
        .output()
        .expect("run spoof");
    let p5_out = String::from_utf8_lossy(&p5.stdout);
    assert!(
        p5.status.success() && p5_out.contains("\"signature_verified\": false"),
        "unexpected CWD spoof behavior: status={:?} out={p5_out}",
        p5.status
    );
}
