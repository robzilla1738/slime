//! Proof-first and end-to-end CLI tests for L13 trusted primitives, obligations,
//! counts, and `[workspace] forbid_trusted`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "slime_l13_{label}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir temp dir");
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn p(path: &Path) -> &str {
    path.to_str().expect("utf-8 temp path")
}

fn write_file(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("mkdir parent");
    }
    fs::write(path, content).expect("write file");
}

#[test]
fn control_safe_package_checks_and_untrusted_extern_rejected() {
    let tmp = TempDir::new("control");
    let safe = tmp.0.join("safe_pkg");
    write_file(
        &safe.join("slime.toml"),
        "[package]\nname = \"safe_pkg\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n",
    );
    write_file(&safe.join("src/lib.slime"), "pub fn add(a: i32, b: i32) -> i32 { a + b }\n");

    let ok = Command::new(slime_bin())
        .args(["check", p(&safe)])
        .output()
        .expect("check safe");
    assert!(
        ok.status.success(),
        "safe package should check: {}\n{}",
        String::from_utf8_lossy(&ok.stdout),
        String::from_utf8_lossy(&ok.stderr)
    );

    let bad = tmp.0.join("bad_pkg");
    write_file(
        &bad.join("slime.toml"),
        "[package]\nname = \"bad_pkg\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n",
    );
    write_file(
        &bad.join("src/lib.slime"),
        "extern \"c\" fn sneaky(x: i32) -> i32\npub fn main() -> i32 { 0 }\n",
    );
    let fail = Command::new(slime_bin())
        .args(["check", p(&bad)])
        .output()
        .expect("check bad");
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&fail.stdout),
        String::from_utf8_lossy(&fail.stderr)
    );
    assert!(!fail.status.success(), "untrusted extern must fail: {combined}");
    assert!(combined.contains("E0221"), "expected E0221: {combined}");
}

#[test]
fn verify_subcommand_proves_and_rejects_obligations() {
    let tmp = TempDir::new("verify_obs");
    let pkg = tmp.0.join("prim_pkg");
    write_file(
        &pkg.join("slime.toml"),
        "[package]\nname = \"prim_pkg\"\nversion = \"0.1.0\"\nedition = \"0.5\"\ntrusted = true\n",
    );
    write_file(
        &pkg.join("src/lib.slime"),
        concat!(
            "// @slime-obligation(id=\"o_align\", kind=\"alignment\", expr=\"align=64\", witness=\"test_align\")\n",
            "// @slime-obligation(id=\"o_ord\", kind=\"atomic_ordering\", expr=\"op=cas,order=acq_rel,failure=acquire\", witness=\"test_ord\")\n",
            "// @slime-obligation(id=\"o_disj\", kind=\"disjoint\", expr=\"a=[0..16],b=[16..32]\", witness=\"test_disj\")\n",
            "extern \"c\" fn prim_step(ptr: Ptr<u8>, len: usize) -> i32\n",
            "pub fn test_align() -> i32 { 0 }\n",
            "pub fn test_ord() -> i32 { 0 }\n",
            "pub fn test_disj() -> i32 { 0 }\n",
        ),
    );
    let out = Command::new(slime_bin())
        .args(["verify", p(&pkg), "--strict", "--json"])
        .output()
        .expect("run slime verify");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "verify failed:\nstdout={stdout}\nstderr={stderr}");
    assert!(stdout.contains("\"proven_count\": 3"), "{stdout}");
    assert!(stdout.contains("\"failed_count\": 0"), "{stdout}");
    assert!(stdout.contains("\"total_extern_c\": 1"), "{stdout}");
    assert!(stdout.contains("\"total_raw_ptrs\": 1"), "{stdout}");

    let bad = tmp.0.join("bad_obs");
    write_file(
        &bad.join("slime.toml"),
        "[package]\nname = \"bad_obs\"\nversion = \"0.1.0\"\nedition = \"0.5\"\ntrusted = true\n",
    );
    write_file(
        &bad.join("src/lib.slime"),
        "// @slime-obligation(id=\"bad_align\", kind=\"alignment\", expr=\"align=12\", witness=\"w\")\n",
    );
    let bad_out = Command::new(slime_bin())
        .args(["verify", p(&bad), "--json"])
        .output()
        .expect("run slime verify on bad obligation");
    let bad_stdout = String::from_utf8_lossy(&bad_out.stdout);
    assert!(!bad_out.status.success(), "non-pow2 align obligation must fail:\n{bad_stdout}");
    assert!(bad_stdout.contains("\"failed_count\": 1"), "{bad_stdout}");
}

#[test]
fn workspace_forbid_trusted_and_audit_counts_enforced() {
    let tmp = TempDir::new("ws_ban");
    let ws = tmp.0.join("ws");
    write_file(
        &ws.join("slime.toml"),
        "[workspace]\nmembers = [\"low\"]\nforbid_trusted = true\n",
    );
    write_file(
        &ws.join("low/slime.toml"),
        "[package]\nname = \"low\"\nversion = \"0.1.0\"\nedition = \"0.5\"\ntrusted = true\n",
    );
    write_file(
        &ws.join("low/src/lib.slime"),
        "extern \"c\" fn raw_op(p: MutPtr<u8>) -> i32\npub fn safe() -> i32 { 0 }\n",
    );

    let out = Command::new(slime_bin())
        .args(["verify", p(&ws), "--json"])
        .output()
        .expect("run slime verify on banned workspace");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(!out.status.success(), "workspace forbid_trusted must fail:\n{stdout}");
    assert!(stdout.contains("\"workspace_forbid_trusted\": true"), "{stdout}");
    assert!(stdout.contains("forbid_trusted"), "{stdout}");

    let audit = Command::new(slime_bin())
        .args(["audit", p(&ws.join("low")), "--json"])
        .output()
        .expect("run slime audit");
    let audit_out = String::from_utf8_lossy(&audit.stdout);
    assert!(audit.status.success(), "{audit_out}\n{}", String::from_utf8_lossy(&audit.stderr));
    assert!(audit_out.contains("\"trusted_package_count\": 1"), "{audit_out}");
    assert!(audit_out.contains("\"total_raw_ptr_count\": 1"), "{audit_out}");
}
