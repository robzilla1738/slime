//! R12: Notes keeps dirty text through close confirmation Escape/Cancel and
//! Discard flows in a real native replay window (no keyboard/mouse ambient).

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
        let dir = std::env::temp_dir().join(format!("slime-r12-{label}-{}-{nonce}", std::process::id()));
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(target_pointer_width = "64")]
fn close_confirm_replay() -> Vec<u8> {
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
    event(5, 0, 0, "draft", None); // type dirty text
    event(2, 0, 0, "", None); // close request while dirty -> ask
    event(3, 0, 27, "", None); // Escape cancels the close
    event(5, 0, 0, "X", None); // still editing after cancel
    event(2, 0, 0, "", None); // close request again
    event(8, 0, 0, "", Some((450.0, 355.0))); // click Discard
    let checksum = data[8..].iter().fold(2166136261u32, |h, b| {
        (h ^ u32::from(*b)).wrapping_mul(16777619)
    });
    data.extend(checksum.to_ne_bytes());
    data
}

#[cfg(target_pointer_width = "64")]
#[test]
fn notes_close_confirmation_cancel_and_discard_keep_or_close_document() {
    let slime = slime_bin();
    let notes_dir = repo_root().join("apps/notes");
    let tmp = TempDir::new("notes-close");
    let out = tmp.0.join("notes_out");
    let build = Command::new(&slime)
        .args(["build", notes_dir.to_str().expect("utf8"), "--release", "--out", out.to_str().expect("utf8")])
        .output()
        .expect("build notes");
    assert!(
        build.status.success(),
        "notes build failed:\nstdout:{}\nstderr:{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let replay_path = tmp.0.join("close.slmd");
    fs::write(&replay_path, close_confirm_replay()).expect("write replay");
    let replay = Command::new(out.join("notes"))
        .args(["--window-test", "--expect-note", "draftX"])
        .env("SLIME_DESKTOP_REPLAY", &replay_path)
        .output()
        .expect("run notes replay");
    let stdout = String::from_utf8_lossy(&replay.stdout);
    assert!(
        replay.status.success() && stdout.contains("PASS notes replay text"),
        "Notes close confirmation replay failed:\n{stdout}\n{}",
        String::from_utf8_lossy(&replay.stderr)
    );
}
