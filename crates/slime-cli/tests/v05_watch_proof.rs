#![allow(missing_docs)]

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_TMP: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = NEXT_TMP.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "slime_v05_watch_{tag}_{}_{}",
            std::process::id(),
            id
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

struct WatchClient {
    child: Child,
    stdout: BufReader<std::process::ChildStdout>,
}

impl WatchClient {
    fn spawn(target: &str) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_slime"))
            .args(["check", target, "--watch", "--stdin", "--json"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn slime check --watch --stdin --json");
        let stdout = BufReader::new(child.stdout.take().expect("stdout"));
        Self { child, stdout }
    }

    fn next_line(&mut self) -> String {
        let mut line = String::new();
        let n = self.stdout.read_line(&mut line).expect("read watch line");
        assert!(n > 0, "watch process closed stdout prematurely");
        line
    }

    fn request_check(&mut self) -> String {
        let stdin = self.child.stdin.as_mut().expect("stdin");
        stdin.write_all(b"check\n").expect("write check");
        stdin.flush().expect("flush check");
        self.next_line()
    }
}

impl Drop for WatchClient {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn json_bool(line: &str, key: &str) -> Option<bool> {
    let needle = format!("\"{key}\":");
    let rest = &line[line.find(&needle)? + needle.len()..];
    if rest.starts_with("true") {
        Some(true)
    } else if rest.starts_with("false") {
        Some(false)
    } else {
        None
    }
}

#[test]
fn package_closed_leaf_and_comment_watch_are_incremental_control() {
    let tmp = TempDir::new("ctrl");
    fs::create_dir_all(tmp.0.join("src")).expect("src");
    fs::write(
        tmp.0.join("slime.toml"),
        "[package]\nname = \"ctrl\"\nversion = \"0.1.0\"\n\n[lib]\npath = \"src/lib.slime\"\n",
    )
    .expect("manifest");
    let lib = tmp.0.join("src/lib.slime");
    let v1 = "pub fn price() -> i32 { 1 }\npub fn caller() -> i32 { price() + 1 }\n";
    let v2 = "pub fn price() -> i32 { 2 }\npub fn caller() -> i32 { price() + 1 }\n";
    let v3 = "// note\npub fn price() -> i32 { 2 }\npub fn caller() -> i32 { price() + 1 }\n";
    fs::write(&lib, v1).expect("v1");

    let mut client = WatchClient::spawn(tmp.0.to_str().expect("path"));
    let startup = client.next_line();
    assert_eq!(json_bool(&startup, "incremental"), Some(false), "{startup}");

    fs::write(&lib, v2).expect("v2");
    let ev2 = client.request_check();
    assert_eq!(json_bool(&ev2, "incremental"), Some(true), "closed-leaf control failed: {ev2}");

    fs::write(&lib, v3).expect("v3");
    let ev3 = client.request_check();
    assert_eq!(json_bool(&ev3, "incremental"), Some(true), "comment control failed: {ev3}");
}

#[test]
fn standalone_file_watch_body_edit_is_incremental() {
    let tmp = TempDir::new("standalone");
    let file = tmp.0.join("demo.slime");
    fs::write(&file, "fn main() -> i32 { 1 }\n").expect("v1");

    let mut client = WatchClient::spawn(file.to_str().expect("path"));
    let startup = client.next_line();
    assert_eq!(json_bool(&startup, "incremental"), Some(false), "{startup}");

    fs::write(&file, "fn main() -> i32 { 2 }\n").expect("v2");
    let ev = client.request_check();
    assert_eq!(
        json_bool(&ev, "incremental"),
        Some(true),
        "standalone body edit must be incremental: {ev}"
    );
}

#[test]
fn package_non_leaf_body_edit_is_incremental() {
    let tmp = TempDir::new("nonleaf");
    fs::create_dir_all(tmp.0.join("src")).expect("src");
    fs::write(
        tmp.0.join("slime.toml"),
        "[package]\nname = \"nonleaf\"\nversion = \"0.1.0\"\n\n[lib]\npath = \"src/lib.slime\"\n",
    )
    .expect("manifest");
    let lib = tmp.0.join("src/lib.slime");
    let v1 = "fn helper(x: i32) -> i32 { x + 1 }\npub fn caller(x: i32) -> i32 { helper(x) }\n";
    let v2 = "fn helper(x: i32) -> i32 { x + 1 }\npub fn caller(x: i32) -> i32 {\n    let y = helper(x)\n    y + 2\n}\n";
    fs::write(&lib, v1).expect("v1");

    let mut client = WatchClient::spawn(tmp.0.to_str().expect("path"));
    let startup = client.next_line();
    assert_eq!(json_bool(&startup, "incremental"), Some(false), "{startup}");

    fs::write(&lib, v2).expect("v2");
    let ev = client.request_check();
    assert_eq!(
        json_bool(&ev, "incremental"),
        Some(true),
        "non-leaf body edit must be incremental: {ev}"
    );
}
