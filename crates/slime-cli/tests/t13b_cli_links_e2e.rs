//! End-to-end tests for T13b `links = [...]` manifest validation, trust gating (`E0221`),
//! `slime bind --link`, `TrustCard` / `slime audit --json`, dynamic preload (`run`/`test`),
//! and native `-l<lib>` linking (`build --target native`).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use slime_pkg::{compute_trust_card_from_dir, TargetKind};

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn p(path: &Path) -> &str {
    path.to_str().expect("utf-8 temp path")
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("slime_t13b_{label}_{}", std::process::id()));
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

fn write_pkg(dir: &Path, manifest: &str, source: &str) {
    fs::create_dir_all(dir).expect("mkdir pkg");
    fs::write(dir.join("slime.toml"), manifest).expect("write slime.toml");
    fs::write(dir.join("lib.slime"), source).expect("write lib.slime");
}

#[test]
fn bind_link_and_lib_alias_emit_package_links() {
    let tmp = TempDir::new("bind_link");
    let hdr = tmp.0.join("tiny.h");
    fs::write(&hdr, "int tiny_add(int a, int b);\n").expect("write header");

    for (flag, out_name) in [("--link", "via_link"), ("--lib", "via_lib")] {
        let out_dir = tmp.0.join(out_name);
        let out = Command::new(slime_bin())
            .args(["bind", p(&hdr), "--out", p(&out_dir), "--name", out_name, flag, "z"])
            .output()
            .expect("run slime bind");
        assert!(
            out.status.success(),
            "flag {flag} failed:\n{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let manifest = fs::read_to_string(out_dir.join("slime.toml")).expect("read manifest");
        assert!(manifest.contains("[package]"), "{manifest}");
        assert!(manifest.contains("trusted = true"), "{manifest}");
        assert!(manifest.contains("links = [\"z\"]"), "{manifest}");
        assert!(!manifest.contains("[native]"), "legacy section should not be emitted:\n{manifest}");
    }
}

#[test]
fn untrusted_links_rejected_with_e0221_and_visible_in_audit() {
    let tmp = TempDir::new("untrusted_links");
    let pkg_false = tmp.0.join("untrusted_false");
    write_pkg(
        &pkg_false,
        "[package]\nname = \"untrusted_false\"\nversion = \"0.1.0\"\ntrusted = false\nlinks = [\"z\"]\n",
        "pub fn main() -> i32 { 7 }\ntest \"ok\" { assert(main() == 7) }\n",
    );
    let pkg_omitted = tmp.0.join("untrusted_omitted");
    write_pkg(
        &pkg_omitted,
        "[package]\nname = \"untrusted_omitted\"\nversion = \"0.1.0\"\nlinks = [\"z\"]\n",
        "pub fn main() -> i32 { 7 }\n",
    );
    let pkg_legacy = tmp.0.join("untrusted_legacy");
    write_pkg(
        &pkg_legacy,
        "[package]\nname = \"untrusted_legacy\"\nversion = \"0.1.0\"\n\n[native]\nlink = [\"z\"]\n",
        "pub fn main() -> i32 { 7 }\n",
    );

    let out_bin = tmp.0.join("bin_out");
    for args in [
        vec!["check", p(&pkg_false)],
        vec!["build", p(&pkg_false), "--target", "native", "--out", p(&out_bin)],
        vec!["run", p(&pkg_false)],
        vec!["test", p(&pkg_false)],
        vec!["check", p(&pkg_omitted)],
        vec!["check", p(&pkg_legacy)],
    ] {
        let out = Command::new(slime_bin())
            .args(&args)
            .output()
            .expect("run slime");
        let combined = format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(!out.status.success(), "expected failure for {args:?}, got:\n{combined}");
        assert!(combined.contains("E0221"), "expected E0221 for {args:?}, got:\n{combined}");
        assert!(
            combined.contains("native library linking"),
            "expected native library linking msg for {args:?}, got:\n{combined}"
        );
    }

    // `slime audit --json` still succeeds on untrusted packages so auditors can inspect `links`.
    let audit = Command::new(slime_bin())
        .args(["audit", p(&pkg_false), "--json"])
        .output()
        .expect("run slime audit");
    let stdout = String::from_utf8_lossy(&audit.stdout);
    assert!(
        audit.status.success(),
        "{stdout}\n{}",
        String::from_utf8_lossy(&audit.stderr)
    );
    assert!(stdout.contains("\"links\": [\"z\"]"), "{stdout}");
    assert!(stdout.contains("\"schema_version\""), "{stdout}");
}

#[test]
fn invalid_link_library_names_fail_manifest_validation() {
    let tmp = TempDir::new("invalid_links");
    for (idx, bad) in ["../evil", "-Wl,foo", ""].iter().enumerate() {
        let pkg = tmp.0.join(format!("bad_{idx}"));
        write_pkg(
            &pkg,
            &format!("[package]\nname = \"bad_{idx}\"\nversion = \"0.1.0\"\ntrusted = true\nlinks = [\"{bad}\"]\n"),
            "pub fn main() -> i32 { 0 }\n",
        );
        let out = Command::new(slime_bin())
            .args(["check", p(&pkg)])
            .output()
            .expect("run slime check");
        let combined = format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(!out.status.success(), "expected invalid link `{bad}` to fail");
        assert!(
            combined.contains("invalid link library name"),
            "unexpected error for `{bad}`:\n{combined}"
        );
    }
}

#[test]
fn trust_card_and_audit_surface_transitive_links() {
    let tmp = TempDir::new("transitive_links");
    let dep = tmp.0.join("sys_dep");
    write_pkg(
        &dep,
        "[package]\nname = \"sys_dep\"\nversion = \"0.1.0\"\ntrusted = true\nlinks = [\"z\"]\n",
        "pub fn dep_val() -> i32 { 11 }\n",
    );

    let app_denied = tmp.0.join("app_denied");
    write_pkg(
        &app_denied,
        "[package]\nname = \"app_denied\"\nversion = \"0.1.0\"\n\n[dependencies.sys_dep]\npath = \"../sys_dep\"\n",
        "use sys_dep.dep_val\npub fn main() -> i32 { dep_val() }\n",
    );
    let denied_out = Command::new(slime_bin())
        .args(["check", p(&app_denied)])
        .output()
        .expect("check denied app");
    let denied_combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&denied_out.stdout),
        String::from_utf8_lossy(&denied_out.stderr)
    );
    assert!(!denied_out.status.success(), "{denied_combined}");
    assert!(denied_combined.contains("E0221"), "{denied_combined}");

    let app = tmp.0.join("app_allowed");
    write_pkg(
        &app,
        "[package]\nname = \"app_allowed\"\nversion = \"0.1.0\"\n\n[dependencies.sys_dep]\npath = \"../sys_dep\"\nallow_trusted = true\n",
        "use sys_dep.dep_val\npub fn main() -> i32 { dep_val() }\n",
    );

    let card = compute_trust_card_from_dir(&app, TargetKind::Native).expect("compute trust card");
    assert_eq!(card.links, vec!["z".to_owned()]);
    assert!(card.to_human().contains("links: [z]"), "{}", card.to_human());
    assert!(card.to_json().contains("\"links\":[\"z\"]"), "{}", card.to_json());

    let audit = Command::new(slime_bin())
        .args(["audit", p(&app), "--json"])
        .output()
        .expect("audit app");
    let stdout = String::from_utf8_lossy(&audit.stdout);
    assert!(audit.status.success(), "{stdout}\n{}", String::from_utf8_lossy(&audit.stderr));
    assert!(stdout.contains("\"links\": [\"z\"]"), "{stdout}");
}

#[test]
fn trusted_links_preload_and_native_link_and_missing_lib_fails_loudly() {
    let tmp = TempDir::new("trusted_links_live");
    let ok_pkg = tmp.0.join("zlib_ok");
    let system_lib = if cfg!(windows) { "kernel32" } else { "z" };
    write_pkg(
        &ok_pkg,
        &format!(
            "[package]\nname = \"zlib_ok\"\nversion = \"0.1.0\"\ntrusted = true\nlinks = [\"{system_lib}\"]\n"
        ),
        "pub fn main() -> i32 { 42 }\ntest \"ok\" { assert(main() == 42) }\n",
    );

    for args in [
        vec!["check", p(&ok_pkg)],
        vec!["test", p(&ok_pkg)],
        vec!["run", p(&ok_pkg)],
    ] {
        let out = Command::new(slime_bin())
            .args(&args)
            .output()
            .expect("run slime");
        assert!(
            out.status.success(),
            "{args:?} failed:\n{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    let out_dir = tmp.0.join("zlib_ok_out");
    let build = Command::new(slime_bin())
        .args(["build", p(&ok_pkg), "--target", "native", "--out", p(&out_dir)])
        .output()
        .expect("run slime build");
    assert!(
        build.status.success(),
        "build failed:\n{}\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let bin_out = out_dir.join(format!("zlib_ok{}", std::env::consts::EXE_SUFFIX));
    let exec = Command::new(&bin_out).output().expect("exec built binary");
    assert!(exec.status.success(), "built binary exited {}", exec.status);

    // Missing library fails loudly across preload (`run`/`test`) and native link (`build`).
    let bad_pkg = tmp.0.join("missing_lib");
    write_pkg(
        &bad_pkg,
        "[package]\nname = \"missing_lib\"\nversion = \"0.1.0\"\ntrusted = true\nlinks = [\"slime_nonexistent_xyz_lib\"]\n",
        "pub fn main() -> i32 { 1 }\ntest \"ok\" { assert(main() == 1) }\n",
    );
    for args in [vec!["run", p(&bad_pkg)], vec!["test", p(&bad_pkg)]] {
        let out = Command::new(slime_bin())
            .args(&args)
            .output()
            .expect("run missing lib");
        let combined = format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(!out.status.success(), "expected failure for {args:?}");
        assert!(
            combined.contains("failed to preload linked library"),
            "unexpected output for {args:?}:\n{combined}"
        );
    }

    let bad_bin = tmp.0.join("missing_lib_bin");
    let bad_build = Command::new(slime_bin())
        .args(["build", p(&bad_pkg), "--target", "native", "--out", p(&bad_bin)])
        .output()
        .expect("build missing lib");
    let bad_combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&bad_build.stdout),
        String::from_utf8_lossy(&bad_build.stderr)
    );
    assert!(!bad_build.status.success(), "expected native link failure");
    assert!(
        bad_combined.contains("native link failed")
            && bad_combined.contains("slime_nonexistent_xyz_lib"),
        "unexpected build error:\n{bad_combined}"
    );
}
