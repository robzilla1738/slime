//! Independent blind adversarial tests for X02 Notes app.
//! Tests modal isolation against EV_MENU_ACTION / EV_A11Y_ACTION bypasses
//! and out-of-modal grant revocation.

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
        let dir = std::env::temp_dir().join(format!(
            "slime-x02adv-{label}-{}-{}",
            std::process::id(),
            nonce
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn fnv1a_32(bytes: &[u8]) -> u32 {
    bytes.iter().fold(2166136261u32, |h, b| {
        (h ^ u32::from(*b)).wrapping_mul(16777619)
    })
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
        rec[72..80].copy_from_slice(&ev.node_id.to_ne_bytes());
        rec[88..92].copy_from_slice(&(ev.text.len() as u32).to_ne_bytes());
        rec[92..92 + ev.text.len()].copy_from_slice(ev.text.as_bytes());
        self.0.extend(rec);
    }

    fn finish(mut self) -> Vec<u8> {
        let csum = fnv1a_32(&self.0[8..]);
        self.0.extend(csum.to_ne_bytes());
        self.0
    }
}

fn build_single_grant_slmg(name: &str, path: &str) -> Vec<u8> {
    let mut buf = Vec::new();
    buf.extend(b"SLMG");
    buf.extend(1u32.to_ne_bytes());
    buf.extend(2u64.to_ne_bytes()); // next_grant_id
    buf.extend(1u32.to_ne_bytes()); // count
    buf.extend(1u64.to_ne_bytes()); // id = 1
    buf.extend(1u32.to_ne_bytes()); // mode = read
    buf.extend((name.len() as u32).to_ne_bytes());
    buf.extend((path.len() as u32).to_ne_bytes());
    buf.extend(name.as_bytes());
    buf.extend(path.as_bytes());
    let csum = fnv1a_32(&buf[8..]);
    buf.extend(csum.to_ne_bytes());
    buf
}

#[cfg(target_pointer_width = "64")]
#[test]
fn adv_notes_modal_blocks_menu_and_a11y_bypass() {
    let tmp = TempDir::new("modal-bypass");
    let out = tmp.0.join("notes_out");
    let state_dir = tmp.0.join("state");
    fs::create_dir_all(&state_dir).expect("create state dir");
    let build = Command::new(slime_bin())
        .args([
            "build",
            repo_root().join("apps/notes").to_str().expect("utf8"),
            "--release",
            "--out",
            out.to_str().expect("utf8"),
        ])
        .output()
        .expect("build notes");
    assert!(
        build.status.success(),
        "notes build failed:\n{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let bin = out.join(format!("notes{}", std::env::consts::EXE_SUFFIX));

    // 1. Open dirty confirm modal (Ctrl+N), then try EV_A11Y_ACTION SET_VALUE and MENU_EDIT_SELECT_ALL + CUT.
    let mut rec = SlmdBuilder::new();
    rec.push(SlmdEvent { kind: 5, text: "keep", ..Default::default() });
    rec.push(SlmdEvent { kind: 3, mods: 2, key: b'n' as u32, ..Default::default() }); // opens confirm modal
    rec.push(SlmdEvent { kind: 18, button: 3, node_id: 20, text: "hacked", ..Default::default() }); // a11y SET_VALUE behind modal
    rec.push(SlmdEvent { kind: 17, node_id: 206, ..Default::default() }); // MENU_EDIT_SELECT_ALL behind modal
    rec.push(SlmdEvent { kind: 17, node_id: 203, ..Default::default() }); // MENU_EDIT_CUT behind modal
    let path = tmp.0.join("modal_bypass.slmd");
    fs::write(&path, rec.finish()).expect("write modal_bypass.slmd");
    let r = Command::new(&bin)
        .args(["--window-test", "--expect-note", "keep"])
        .env("SLIME_DESKTOP_REPLAY", &path)
        .output()
        .expect("run modal bypass");
    assert!(
        r.status.success() && String::from_utf8_lossy(&r.stdout).contains("PASS notes replay text"),
        "EV_A11Y_ACTION / EV_MENU_ACTION mutated editor behind open modal:\n{}\n{}",
        String::from_utf8_lossy(&r.stdout),
        String::from_utf8_lossy(&r.stderr)
    );

    // 2. Seed a persistent grant, keep Grants modal CLOSED, click ID_GRANTS_REVOKE_ALL_BTN (71) via a11y.
    let grant_file = state_dir.join("grants.slmg");
    let doc_path = tmp.0.join("alpha.txt");
    fs::write(&doc_path, "alpha").expect("write alpha");
    let initial = build_single_grant_slmg("alpha.txt", doc_path.to_str().expect("utf8"));
    fs::write(&grant_file, &initial).expect("write grants.slmg");
    let mut rev = SlmdBuilder::new();
    rev.push(SlmdEvent { kind: 18, button: 1, node_id: 71, ..Default::default() }); // Revoke All while closed!
    let rev_path = tmp.0.join("revoke_closed.slmd");
    fs::write(&rev_path, rev.finish()).expect("write revoke_closed.slmd");
    let r = Command::new(&bin)
        .args(["--window-test"])
        .env("SLIME_DESKTOP_REPLAY", &rev_path)
        .env("SLIME_DESKTOP_STATE_DIR", &state_dir)
        .output()
        .expect("run revoke closed");
    assert!(r.status.success(), "revoke_closed exited abnormally");
    let after = fs::read(&grant_file).expect("read grants.slmg after");
    let count_after = u32::from_ne_bytes(after[16..20].try_into().expect("count bytes"));
    assert_eq!(
        count_after, 1,
        "ID_GRANTS_REVOKE_ALL_BTN revoked persistent grants while Grants modal was closed"
    );
}
