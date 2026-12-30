//! Independent blind adversarial CLI tests for L13 (`slime audit`, `slime verify`,
//! and `[workspace] forbid_trusted` enforcement during `slime check`).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "slime_l13_rev_cli_{label}_{}_{id}",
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

fn path_str(path: &Path) -> &str {
    path.to_str().expect("utf-8 temp path")
}

#[test]
fn audit_and_verify_agree_on_compound_mut_ptr_and_nested_src_subdir() {
    let tmp = TempDir::new("audit_parity");
    fs::create_dir_all(tmp.0.join("src/sub")).expect("mkdir src/sub");
    fs::write(
        tmp.0.join("slime.toml"),
        "[package]\nname = \"ffi_nested\"\nversion = \"0.1.0\"\ntrusted = true\n",
    )
    .expect("write manifest");
    fs::write(tmp.0.join("src/lib.slime"), "pub fn ok() -> i32 { 0 }\n").expect("write lib");
    fs::write(
        tmp.0.join("src/sub/ffi.slime"),
        r#"@!trusted
extern "c" {
    fn take_opt_mut(p: Option<MutPtr<u8>>) -> i32
}
"#,
    )
    .expect("write sub ffi");

    let audit = Command::new(slime_bin())
        .args(["audit", path_str(&tmp.0), "--json"])
        .output()
        .expect("run slime audit");
    assert!(
        audit.status.success(),
        "{}",
        String::from_utf8_lossy(&audit.stderr)
    );
    let a_out = String::from_utf8_lossy(&audit.stdout);
    assert!(
        a_out.contains("\"total_symbols\": 1")
            && a_out.contains("\"total_raw_ptr_count\": 1")
            && a_out.contains("\"overall_fidelity\": \"boundary_tainted\""),
        "slime audit missed nested subdir or compound Option<MutPtr<u8>>:\n{a_out}"
    );
}

#[test]
fn slime_check_rejects_trusted_member_under_workspace_forbid_trusted() {
    let tmp = TempDir::new("check_ban");
    fs::create_dir_all(tmp.0.join("low/src")).expect("mkdir low/src");
    fs::write(
        tmp.0.join("slime.toml"),
        "[workspace]\nmembers = [\"low\"]\nforbid_trusted = true\n",
    )
    .expect("write workspace manifest");
    fs::write(
        tmp.0.join("low/slime.toml"),
        "[package]\nname = \"low\"\nversion = \"0.1.0\"\ntrusted = true\n",
    )
    .expect("write member manifest");
    fs::write(tmp.0.join("low/src/lib.slime"), "pub fn ok() -> i32 { 0 }\n").expect("write lib");

    let chk = Command::new(slime_bin())
        .args(["check", path_str(&tmp.0.join("low"))])
        .output()
        .expect("run slime check");
    assert!(
        !chk.status.success(),
        "slime check must reject trusted package inside [workspace] forbid_trusted = true:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&chk.stdout),
        String::from_utf8_lossy(&chk.stderr)
    );
}

#[test]
fn verify_rejects_untrusted_raw_pointer_in_call_and_closure() {
    let tmp = TempDir::new("smuggle");
    let f = tmp.0.join("smuggle.slime");
    fs::write(
        &f,
        "pub fn bad() -> i32 {\n    let _f = |p: MutPtr<u8>| 0\n    0\n}\n",
    )
    .expect("write closure file");
    let v = Command::new(slime_bin())
        .args(["verify", path_str(&f), "--json"])
        .output()
        .expect("run verify on closure");
    let stdout = String::from_utf8_lossy(&v.stdout);
    assert!(
        !v.status.success() && stdout.contains("\"total_raw_ptrs\": 1"),
        "verify must detect MutPtr inside Closure param:\n{stdout}"
    );

    let f2 = tmp.0.join("smuggle_call.slime");
    fs::write(
        &f2,
        "fn id<T>(x: T) -> T { x }\npub fn bad(x: u64) -> i32 {\n    let _ = id.<Ptr<u8>>(x)\n    0\n}\n",
    )
    .expect("write call file");
    let v2 = Command::new(slime_bin())
        .args(["verify", path_str(&f2), "--json"])
        .output()
        .expect("run verify on call turbofish");
    let stdout2 = String::from_utf8_lossy(&v2.stdout);
    assert!(
        !v2.status.success() && stdout2.contains("\"total_raw_ptrs\": 1"),
        "verify must detect Ptr inside Call turbofish:\n{stdout2}"
    );
}
