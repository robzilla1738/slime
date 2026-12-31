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

// SLMD v2 stores the 64-bit slime_desktop_event_t layout. Exercise the native
// application loop, including event_text, without a screen or system clipboard.
#[cfg(target_pointer_width = "64")]
fn notes_typing_replay() -> Vec<u8> {
    let mut data = Vec::from(*b"SLMD");
    data.extend(2u32.to_ne_bytes());
    let mut event = |kind: u32, mods: u32, key: u32, text: &str, click: Option<(f32, f32)>| {
        let mut record = [0u8; 1120];
        record[..4].copy_from_slice(&kind.to_ne_bytes());
        record[4..8].copy_from_slice(&mods.to_ne_bytes());
        record[8..12].copy_from_slice(&key.to_ne_bytes());
        if let Some((x, y)) = click {
            record[16..20].copy_from_slice(&1u32.to_ne_bytes());
            record[24..28].copy_from_slice(&x.to_ne_bytes());
            record[28..32].copy_from_slice(&y.to_ne_bytes());
        }
        record[88..92].copy_from_slice(&(text.len() as u32).to_ne_bytes());
        record[92..92 + text.len()].copy_from_slice(text.as_bytes());
        data.extend(record);
    };
    event(5, 0, 0, "Zoë,", None);
    event(3, 0, 32, "", None); // Space key-down followed by its text commit
    event(5, 0, 0, " ", None);
    event(6, 0, 0, "とうきょう", None);
    event(3, 0, 13, "", None); // The IME owns Enter until it commits
    event(5, 0, 0, "東京", None);
    event(3, 8, b'z' as u32, "", None); // Command-Z
    event(3, 9, b'z' as u32, "", None); // Shift-Command-Z
    event(3, 2, b'a' as u32, "", None);
    event(3, 2, b'c' as u32, "", None);
    event(3, 0, 1073741901, "", None); // End
    event(3, 0, 13, "", None);
    event(3, 2, b'v' as u32, "", None);
    event(8, 0, 0, "", Some((20.0, 46.0))); // Cancel Open and resume typing
    event(5, 0, 0, "!", None);
    event(3, 0, 1073741904, "", None); // Left
    event(3, 0, 8, "", None); // Backspace removes the whole scalar
    event(5, 0, 0, "京都", None);
    event(8, 0, 0, "", Some((20.0, 85.0))); // First line, first column
    event(5, 0, 0, ">", None);
    event(2, 0, 0, "", None);
    let checksum = data[8..].iter().fold(2166136261u32, |h, b| {
        (h ^ u32::from(*b)).wrapping_mul(16777619)
    });
    data.extend(checksum.to_ne_bytes());
    data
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

    #[cfg(target_pointer_width = "64")]
    {
        let events = tmp.0.join("typing.slmd");
        fs::write(&events, notes_typing_replay()).expect("write Notes replay");
        let replay = Command::new(notes_out.join(format!("notes{}", std::env::consts::EXE_SUFFIX)))
            .args(["--window-test", "--expect-note", ">Zoë, 東京\nZoë, 東京都!"])
            .env("SLIME_DESKTOP_REPLAY", events)
            .output()
            .expect("run Notes replay");
        let stdout = String::from_utf8_lossy(&replay.stdout);
        assert!(
            replay.status.success() && stdout.contains("PASS notes replay text"),
            "Notes typing replay failed:\n{stdout}\n{}",
            String::from_utf8_lossy(&replay.stderr)
        );
    }

    let bd = Command::new(&slime)
        .args(["build", dispatch_dir.to_str().expect("utf8"), "--release", "--out", dispatch_out.to_str().expect("utf8")])
        .output()
        .expect("build dispatch");
    assert!(bd.status.success(), "dispatch build failed:\n{}", String::from_utf8_lossy(&bd.stderr));

    for (bin, marker) in [
        (
            notes_out.join(format!("notes{}", std::env::consts::EXE_SUFFIX)),
            "PASS notes desktop window draw/a11y/menu/close",
        ),
        (
            dispatch_out.join(format!("dispatch_viewer{}", std::env::consts::EXE_SUFFIX)),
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
    let hello_bin = hello_out.join(format!("hello{}", std::env::consts::EXE_SUFFIX));
    let libs = if cfg!(windows) {
        let out = Command::new("llvm-objdump")
            .arg("-p")
            .arg(&hello_bin)
            .output()
            .expect("inspect imports");
        assert!(out.status.success(), "llvm-objdump -p failed: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).into_owned()
    } else {
        let ldd_cmd = if cfg!(target_os = "macos") { "otool" } else { "ldd" };
        let ldd_args: &[&str] = if cfg!(target_os = "macos") { &["-L"] } else { &[] };
        let ldd = Command::new(ldd_cmd)
            .args(ldd_args)
            .arg(&hello_bin)
            .output()
            .expect("inspect libs");
        String::from_utf8_lossy(&ldd.stdout).into_owned()
    };
    assert!(
        !libs.to_ascii_lowercase().contains("sdl3"),
        "non-window hello binary unexpectedly linked SDL3:\n{libs}"
    );
}
