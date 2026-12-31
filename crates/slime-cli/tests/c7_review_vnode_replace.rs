//! Replacing an inode with identical bytes must not hide its next write.
//! Writes on the old inode cannot publish a stale generation.
#![cfg(target_os = "macos")]

use slime_lsp::json::{parse_json, JsonValue};
use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::FileExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

struct Watch(Child, PathBuf);

impl Drop for Watch {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
        fs::remove_dir_all(&self.1).expect("remove own fixture");
    }
}

#[test]
fn writes_to_replaced_source_never_read_the_old_descriptor() {
    const TEXT: &str = "pub fn read() -> i32 { 1i32 }\n";
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("slime-vnode-{}-{nonce}", std::process::id()));
    fs::create_dir(&dir).expect("new workspace");
    fs::create_dir(dir.join("src")).expect("sources");
    fs::write(
        dir.join("slime.toml"),
        "[package]\nname = \"offer\"\nedition = \"2026\"\n",
    )
    .expect("manifest");
    let path = dir.join("src/lib.slime");
    fs::write(&path, TEXT).expect("initial source");
    let child = Command::new(env!("CARGO_BIN_EXE_slime"))
        .current_dir(&dir)
        .args(["check", ".", "--watch", "--json"])
        .env("SLIME_CACHE_DIR", dir.join(".cache"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .expect("watch");
    let mut guard = Watch(child, dir);
    let output = guard.0.stdout.take().expect("watch stdout");
    let (send, recv) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(output).lines() {
            if send.send(line).is_err() {
                break;
            }
        }
    });
    let revision = |generation, source| {
        let line = recv
            .recv_timeout(Duration::from_secs(30))
            .expect("watch event")
            .expect("stdout");
        let event = parse_json(&line).expect("event JSON");
        assert_eq!(
            event.get("event").and_then(JsonValue::as_str),
            Some("check"),
            "{line}"
        );
        assert_eq!(
            event.get("generation").and_then(JsonValue::as_usize),
            Some(generation),
            "{line}"
        );
        assert_eq!(
            event.get("wakeup").and_then(JsonValue::as_str),
            Some(source),
            "{line}"
        );
        event
            .get("revision")
            .and_then(JsonValue::as_str)
            .expect("digest")
            .to_owned()
    };
    let initial = revision(1, "startup");
    for seq in 0..3 {
        let stale = fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .expect("old descriptor");
        let stage = guard.1.join("incoming");
        fs::write(&stage, TEXT).expect("new inode");
        fs::rename(stage, &path).expect("same bytes, different inode");
        stale
            .write_all_at(b"invalid source", 0)
            .expect("detached write");
        let live = fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .expect("new descriptor");
        let offset = TEXT.find("1i32").expect("digit") as u64;
        live.write_all_at(b"2", offset).expect("update");
        assert_ne!(revision(2 + seq * 2, "notification"), initial);
        live.write_all_at(b"1", offset).expect("restore");
        assert_eq!(revision(3 + seq * 2, "notification"), initial);
    }
}
