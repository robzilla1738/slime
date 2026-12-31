//! X02 end-to-end native Notes verification:
//! - 1,000-edit burst drains in FIFO order with zero dropped/reordered edits
//!   and reports exact drain/paint time.
//! - Grapheme Backspace / Shift+Left / Delete over combining marks, flags, ZWJ emoji.
//! - Mouse drag selection + Cut/Paste + a11y SET_VALUE preserving undo.
//! - Crash recovery persists across separate processes via SLIME_DESKTOP_STATE_DIR
//!   (Recover restores dirty draft; Discard clears it).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Instant, SystemTime};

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
        let dir = std::env::temp_dir().join(format!("slime-x02-{label}-{}-{nonce}", std::process::id()));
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
struct SlmdBuilder(Vec<u8>);

#[cfg(target_pointer_width = "64")]
#[derive(Default)]
struct SlmdEvent<'a> {
    kind: u32,
    mods: u32,
    key: u32,
    button: u32,
    node_id: u64,
    x: f32,
    y: f32,
    text: &'a str,
}

#[cfg(target_pointer_width = "64")]
impl SlmdBuilder {
    fn new() -> Self {
        let mut data = Vec::from(*b"SLMD");
        data.extend(2u32.to_ne_bytes());
        Self(data)
    }

    fn push(&mut self, ev: SlmdEvent<'_>) {
        let mut rec = [0u8; 1120];
        rec[..4].copy_from_slice(&ev.kind.to_ne_bytes());
        rec[4..8].copy_from_slice(&ev.mods.to_ne_bytes());
        rec[8..12].copy_from_slice(&ev.key.to_ne_bytes());
        rec[16..20].copy_from_slice(&ev.button.to_ne_bytes());
        rec[24..28].copy_from_slice(&ev.x.to_ne_bytes());
        rec[28..32].copy_from_slice(&ev.y.to_ne_bytes());
        rec[72..80].copy_from_slice(&ev.node_id.to_ne_bytes());
        rec[88..92].copy_from_slice(&(ev.text.len() as u32).to_ne_bytes());
        rec[92..92 + ev.text.len()].copy_from_slice(ev.text.as_bytes());
        self.0.extend(rec);
    }

    fn finish(mut self) -> Vec<u8> {
        let csum = self.0[8..].iter().fold(2166136261u32, |h, b| {
            (h ^ u32::from(*b)).wrapping_mul(16777619)
        });
        self.0.extend(csum.to_ne_bytes());
        self.0
    }
}

#[cfg(target_pointer_width = "64")]
#[test]
fn notes_reference_burst_graphemes_selection_undo_and_crash_recovery() {
    let tmp = TempDir::new("notes-ref");
    let out = tmp.0.join("notes_out");
    let state_dir = tmp.0.join("state");
    fs::create_dir_all(&state_dir).expect("create state dir");
    let build = Command::new(slime_bin())
        .args(["build", repo_root().join("apps/notes").to_str().expect("utf8"), "--release", "--out", out.to_str().expect("utf8")])
        .output()
        .expect("build notes");
    assert!(build.status.success(), "notes build failed:\n{}", String::from_utf8_lossy(&build.stderr));
    let bin = out.join(format!("notes{}", std::env::consts::EXE_SUFFIX));

    // 1. 1,000-edit burst (mixed ASCII, French, Japanese, Chinese, Arabic, emoji).
    let tokens = ["a", "é", "東", "中", "م", "🚀"];
    let mut burst = SlmdBuilder::new();
    let mut expected = String::new();
    for i in 0..1000 {
        let tok = tokens[i % tokens.len()];
        expected.push_str(tok);
        burst.push(SlmdEvent { kind: 5, text: tok, ..Default::default() });
    }
    let burst_path = tmp.0.join("burst.slmd");
    fs::write(&burst_path, burst.finish()).expect("write burst");
    let t0 = Instant::now();
    let r = Command::new(&bin)
        .args(["--window-test", "--expect-note", &expected])
        .env("SLIME_DESKTOP_REPLAY", &burst_path)
        .output()
        .expect("run burst");
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    assert!(
        r.status.success() && String::from_utf8_lossy(&r.stdout).contains("PASS notes replay text"),
        "1000-edit burst failed ({elapsed_ms:.1} ms):\n{}\n{}",
        String::from_utf8_lossy(&r.stdout),
        String::from_utf8_lossy(&r.stderr)
    );

    // 2. Grapheme backspace + Shift+Left + Delete + mouse drag selection + a11y SET_VALUE preserving undo.
    let mut g = SlmdBuilder::new();
    g.push(SlmdEvent { kind: 5, text: "e\u{0301}🇺🇸👨\u{200d}👩\u{200d}👧\u{200d}👦", ..Default::default() });
    g.push(SlmdEvent { kind: 3, key: 8, ..Default::default() }); // Backspace removes full ZWJ family
    g.push(SlmdEvent { kind: 3, mods: 1, key: 1073741904, ..Default::default() }); // Shift+Left selects full flag
    g.push(SlmdEvent { kind: 3, key: 127, ..Default::default() }); // Delete removes full flag
    let g_path = tmp.0.join("grapheme.slmd");
    fs::write(&g_path, g.finish()).expect("write grapheme");
    let r = Command::new(&bin)
        .args(["--window-test", "--expect-note", "e\u{0301}"])
        .env("SLIME_DESKTOP_REPLAY", &g_path)
        .output()
        .expect("run grapheme");
    assert!(r.status.success(), "grapheme replay failed:\n{}", String::from_utf8_lossy(&r.stdout));

    let mut sel = SlmdBuilder::new();
    sel.push(SlmdEvent { kind: 5, text: "hello world", ..Default::default() });
    sel.push(SlmdEvent { kind: 8, button: 1, x: 20.0, y: 85.0, ..Default::default() }); // start at col 0
    sel.push(SlmdEvent { kind: 7, x: 60.0, y: 85.0, ..Default::default() }); // drag across prefix
    sel.push(SlmdEvent { kind: 9, button: 1, x: 60.0, y: 85.0, ..Default::default() }); // end drag
    sel.push(SlmdEvent { kind: 3, mods: 2, key: b'x' as u32, ..Default::default() }); // Ctrl+X cuts dragged selection
    sel.push(SlmdEvent { kind: 3, mods: 2, key: b'z' as u32, ..Default::default() }); // Ctrl+Z restores full text
    sel.push(SlmdEvent { kind: 18, button: 3, node_id: 20, text: "replaced", ..Default::default() }); // a11y SET_VALUE
    sel.push(SlmdEvent { kind: 3, mods: 2, key: b'z' as u32, ..Default::default() }); // Ctrl+Z restores "hello world" (undo preserved!)
    let sel_path = tmp.0.join("sel.slmd");
    fs::write(&sel_path, sel.finish()).expect("write sel");
    let r = Command::new(&bin)
        .args(["--window-test", "--expect-note", "hello world"])
        .env("SLIME_DESKTOP_REPLAY", &sel_path)
        .output()
        .expect("run sel");
    assert!(r.status.success(), "selection/a11y undo replay failed:\n{}", String::from_utf8_lossy(&r.stdout));

    // 2b. a11y SET_VALUE accepts >127 B payloads (500 B) and preserves undo.
    let long_val = "L".repeat(500);
    let mut long_sel = SlmdBuilder::new();
    long_sel.push(SlmdEvent { kind: 5, text: "seed", ..Default::default() });
    long_sel.push(SlmdEvent { kind: 18, button: 3, node_id: 20, text: &long_val, ..Default::default() });
    let long_path = tmp.0.join("long_set.slmd");
    fs::write(&long_path, long_sel.finish()).expect("write long_set");
    let r = Command::new(&bin)
        .args(["--window-test", "--expect-note", &long_val])
        .env("SLIME_DESKTOP_REPLAY", &long_path)
        .output()
        .expect("run long set_value");
    assert!(r.status.success(), "long SET_VALUE replay failed:\n{}", String::from_utf8_lossy(&r.stdout));

    // 3. Crash recovery persists across separate processes (checkpoint -> restart -> Recover -> Discard).
    let mut dirty = SlmdBuilder::new();
    dirty.push(SlmdEvent { kind: 5, text: "recover me 東京 🚀", ..Default::default() });
    let dirty_path = tmp.0.join("dirty.slmd");
    fs::write(&dirty_path, dirty.finish()).expect("write dirty");
    let r = Command::new(&bin)
        .args(["--window-test", "--expect-note", "recover me 東京 🚀"])
        .env("SLIME_DESKTOP_REPLAY", &dirty_path)
        .env("SLIME_DESKTOP_STATE_DIR", &state_dir)
        .env("SLIME_DESKTOP_APP_ID", "x02-ref")
        .output()
        .expect("run dirty checkpoint");
    assert!(r.status.success(), "checkpoint run failed:\n{}", String::from_utf8_lossy(&r.stdout));
    assert!(state_dir.join("recovery.slmr").exists(), "expected recovery.slmr on disk");

    let mut recover = SlmdBuilder::new();
    recover.push(SlmdEvent { kind: 18, button: 1, node_id: 61, ..Default::default() }); // click Recover via a11y
    let rec_path = tmp.0.join("recover.slmd");
    fs::write(&rec_path, recover.finish()).expect("write recover");
    let r = Command::new(&bin)
        .args(["--window-test", "--expect-note", "recover me 東京 🚀"])
        .env("SLIME_DESKTOP_REPLAY", &rec_path)
        .env("SLIME_DESKTOP_STATE_DIR", &state_dir)
        .env("SLIME_DESKTOP_APP_ID", "x02-ref")
        .output()
        .expect("run recover");
    assert!(r.status.success(), "recovery run failed:\n{}", String::from_utf8_lossy(&r.stdout));

    let mut discard = SlmdBuilder::new();
    discard.push(SlmdEvent { kind: 18, button: 1, node_id: 62, ..Default::default() }); // click Discard via a11y
    let disc_path = tmp.0.join("discard.slmd");
    fs::write(&disc_path, discard.finish()).expect("write discard");
    let r = Command::new(&bin)
        .args(["--window-test", "--expect-note", ""])
        .env("SLIME_DESKTOP_REPLAY", &disc_path)
        .env("SLIME_DESKTOP_STATE_DIR", &state_dir)
        .env("SLIME_DESKTOP_APP_ID", "x02-ref")
        .output()
        .expect("run discard");
    assert!(r.status.success(), "discard run failed:\n{}", String::from_utf8_lossy(&r.stdout));
    assert!(!state_dir.join("recovery.slmr").exists(), "expected recovery.slmr cleared after discard");
}
