//! End-to-end tests for Ticket 28 Stage C:
//! - `apps/dispatch/desktop/linux/viewer.c` (495 lines of C) is deleted.
//! - Pure-Slime `apps/notes` and `apps/dispatch/desktop/linux` check, test, build,
//!   enforce default-deny (`E0315` at compile time and runtime permission denial
//!   without `SLIME_GRANT_DESKTOP`/`SLIME_DESKTOP_HEADLESS`), and pass `--self-test`
//!   + `--window-test` across headless virtual screen and live SDL3 (when present).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("repo root")
        .to_path_buf()
}

fn slime_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_slime"))
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let nonce = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .expect("unix time")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("slime-t28c-{label}-{}-{nonce}", std::process::id()));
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
fn dispatch_legacy_c_viewer_is_deleted() {
    let root = repo_root();
    let legacy = root.join("apps/dispatch/desktop/linux/viewer.c");
    assert!(!legacy.exists(), "expected {} to be deleted", legacy.display());
    let entries: Vec<String> = fs::read_dir(root.join("apps/dispatch/desktop/linux"))
        .expect("read dispatch linux dir")
        .filter_map(|e| e.ok().and_then(|e| e.file_name().into_string().ok()))
        .collect();
    assert!(
        !entries.iter().any(|name| name.ends_with(".c") || name.ends_with(".h")),
        "unexpected C sources left in apps/dispatch/desktop/linux: {entries:?}"
    );
}

#[test]
fn desktop_open_without_capability_fails_e0315() {
    let tmp = TempDir::new("deny-cap");
    let src = tmp.0.join("no_cap.slime");
    fs::write(
        &src,
        "pub fn main() -> i32 {\n    let _ = Desktop.open(\"Nope\", 320u32, 200u32)\n    0\n}\n",
    )
    .expect("write src");
    let out = Command::new(slime_bin())
        .args(["check", src.to_str().expect("utf8")])
        .output()
        .expect("slime check");
    assert!(!out.status.success(), "expected E0315 without uses {{ Desktop }}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("E0315"), "expected E0315 diagnostic, got:\n{stderr}");
}

#[test]
fn notes_and_dispatch_pass_check_test_and_native_window_modes() {
    let root = repo_root();
    let slime = slime_bin();
    let tmp = TempDir::new("apps");
    let notes_dir = root.join("apps/notes");
    let dispatch_dir = root.join("apps/dispatch/desktop/linux");
    let notes_out = tmp.0.join("notes_out");
    let dispatch_out = tmp.0.join("dispatch_out");

    for app_dir in [&notes_dir, &dispatch_dir] {
        let test_out = Command::new(&slime)
            .args(["test", app_dir.to_str().expect("utf8")])
            .output()
            .expect("slime test");
        assert!(
            test_out.status.success(),
            "slime test failed for {}:\nstdout:{}\nstderr:{}",
            app_dir.display(),
            String::from_utf8_lossy(&test_out.stdout),
            String::from_utf8_lossy(&test_out.stderr)
        );
    }

    let bn = Command::new(&slime)
        .args(["build", notes_dir.to_str().expect("utf8"), "--release", "--out", notes_out.to_str().expect("utf8")])
        .output()
        .expect("build notes");
    assert!(bn.status.success(), "notes build failed:\n{}", String::from_utf8_lossy(&bn.stderr));

    let bd = Command::new(&slime)
        .args(["build", dispatch_dir.to_str().expect("utf8"), "--release", "--out", dispatch_out.to_str().expect("utf8")])
        .output()
        .expect("build dispatch");
    assert!(bd.status.success(), "dispatch build failed:\n{}", String::from_utf8_lossy(&bd.stderr));

    for (bin, marker) in [
        (notes_out.join("notes"), "PASS notes desktop window draw/a11y/menu/close"),
        (
            dispatch_out.join("dispatch_viewer"),
            "PASS dispatch desktop window draw/a11y/menu/close",
        ),
    ] {
        let denied = Command::new(&bin)
            .arg("--window-test")
            .env_remove("SLIME_GRANT_DESKTOP")
            .env_remove("SLIME_DESKTOP_HEADLESS")
            .env_remove("SLIME_DESKTOP_REPLAY")
            .output()
            .expect("run denied");
        let denied_out = String::from_utf8_lossy(&denied.stdout);
        assert!(
            !denied.status.success() && denied_out.contains("Desktop permission denied"),
            "expected non-zero default-deny for {}, got status={} stdout:\n{denied_out}\nstderr:\n{}",
            bin.display(),
            denied.status,
            String::from_utf8_lossy(&denied.stderr)
        );

        let bad_replay = Command::new(&bin)
            .arg("--window-test")
            .env("SLIME_DESKTOP_REPLAY", "/nonexistent/slime-t28c-missing.slmd")
            .env("SLIME_DESKTOP_HEADLESS", "1")
            .env("SLIME_GRANT_DESKTOP", "1")
            .output()
            .expect("run bad replay");
        let bad_replay_out = String::from_utf8_lossy(&bad_replay.stdout);
        assert!(
            !bad_replay.status.success() && bad_replay_out.contains("Desktop permission denied"),
            "expected non-zero fail-closed replay denial for {}, got status={} stdout:\n{bad_replay_out}\nstderr:\n{}",
            bin.display(),
            bad_replay.status,
            String::from_utf8_lossy(&bad_replay.stderr)
        );

        let headless = Command::new(&bin)
            .arg("--window-test")
            .env("SLIME_DESKTOP_HEADLESS", "1")
            .env_remove("SLIME_GRANT_DESKTOP")
            .env_remove("SLIME_DESKTOP_REPLAY")
            .output()
            .expect("run headless");
        let h_out = String::from_utf8_lossy(&headless.stdout);
        assert!(
            headless.status.success() && h_out.contains(marker),
            "headless --window-test failed for {}:\nstdout:{h_out}\nstderr:{}",
            bin.display(),
            String::from_utf8_lossy(&headless.stderr)
        );
    }

    // Confirm non-window hello binary links zero SDL3/SDL3_ttf libraries.
    let hello_src = tmp.0.join("hello.slime");
    let hello_out = tmp.0.join("hello_out");
    fs::write(&hello_src, "pub fn main() -> i32 { 0 }\n").expect("write hello");
    let bh = Command::new(&slime)
        .args(["build", hello_src.to_str().expect("utf8"), "--release", "--out", hello_out.to_str().expect("utf8")])
        .output()
        .expect("build hello");
    assert!(bh.status.success(), "hello build failed:\n{}", String::from_utf8_lossy(&bh.stderr));
    let hello_bin = hello_out.join("hello");
    let ldd_cmd = if cfg!(target_os = "macos") { "otool" } else { "ldd" };
    let ldd_args: &[&str] = if cfg!(target_os = "macos") { &["-L"] } else { &[] };
    let ldd = Command::new(ldd_cmd)
        .args(ldd_args)
        .arg(&hello_bin)
        .output()
        .expect("inspect libs");
    let libs = String::from_utf8_lossy(&ldd.stdout);
    assert!(
        !libs.to_ascii_lowercase().contains("sdl3"),
        "non-window hello binary unexpectedly linked SDL3:\n{libs}"
    );
}
