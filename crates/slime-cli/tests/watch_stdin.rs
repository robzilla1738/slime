//! Explicit and filesystem-triggered watches must reconcile related saves.
use slime_lsp::json::{parse_json, JsonValue};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

const APP: &str = "mod rates\npub fn total() -> i32 { rates.price(10i32) }\n";
const RATE: &str = "pub fn price(x: i32) -> i32 { x + 1i32 }\n";
const TIMEOUT: Duration = Duration::from_secs(30);

fn project() -> PathBuf {
    // Sibling test threads can observe the same clock tick. Claim each
    // directory atomically, including when a previous process reused our PID.
    let root = (0u64..)
        .find_map(|id| {
            let path =
                std::env::temp_dir().join(format!("slime-check-stdin-{}-{id}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => Some(path),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => None,
                Err(e) => panic!("create {}: {e}", path.display()),
            }
        })
        .expect("available watch fixture directory");
    fs::create_dir(root.join("src")).expect("create package source directory");
    fs::write(
        root.join("slime.toml"),
        "[package]\nname = \"shop\"\nedition = \"2026\"\n",
    )
    .expect("write package manifest");
    fs::write(root.join("src/lib.slime"), APP).expect("write app source");
    fs::write(root.join("src/rates.slime"), RATE).expect("write rate source");
    root
}

fn check(root: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_slime"));
    cmd.current_dir(root)
        .env("SLIME_CACHE_DIR", root.join(".cache"))
        .args(["check", "."]);
    cmd
}

struct Watch {
    child: Child,
    lines: Receiver<String>,
}

impl Watch {
    fn start(root: &Path, flags: &[&str]) -> Self {
        Self::spawn(check(root).args(flags))
    }

    fn spawn(command: &mut Command) -> Self {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start watch process");
        let output = child.stdout.take().expect("piped stdout");
        let (sender, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(output).lines() {
                if sender.send(line.expect("read watch reply")).is_err() {
                    break;
                }
            }
        });
        Self { child, lines }
    }

    fn send(&mut self, bytes: &[u8]) {
        self.child
            .stdin
            .as_mut()
            .expect("piped stdin")
            .write_all(bytes)
            .expect("send check request");
    }

    fn next(&self, generation: usize, error: Option<&JsonValue>) -> String {
        let line = self
            .lines
            .recv_timeout(TIMEOUT)
            .expect("missing watch generation");
        let event = parse_json(&line).expect("valid JSON event");
        assert_eq!(
            event.get("generation").and_then(JsonValue::as_usize),
            Some(generation),
            "{line}"
        );
        let kind = if error.is_some() { "error" } else { "check" };
        assert_eq!(
            event.get("event").and_then(JsonValue::as_str),
            Some(kind),
            "{line}"
        );
        let key = if let Some(diagnostics) = error {
            assert_eq!(event.get("diagnostics"), Some(diagnostics));
            "observed_revision"
        } else {
            let wakeup = if generation == 1 { "startup" } else { "stdin" };
            assert_eq!(
                event.get("wakeup").and_then(JsonValue::as_str),
                Some(wakeup)
            );
            assert_eq!(
                event.get("diagnostics").and_then(JsonValue::as_array),
                Some(&[][..])
            );
            "revision"
        };
        let id = event
            .get(key)
            .and_then(JsonValue::as_str)
            .expect("watch revision");
        assert_eq!(id.len(), 64);
        id.to_owned()
    }

    fn finish(mut self, success: bool) -> String {
        drop(self.child.stdin.take());
        let deadline = Instant::now() + TIMEOUT;
        let status = loop {
            if let Some(status) = self.child.try_wait().expect("poll watcher") {
                break status;
            }
            assert!(Instant::now() < deadline, "watcher stayed alive after EOF");
            std::thread::sleep(Duration::from_millis(5));
        };
        let mut stderr = String::new();
        self.child
            .stderr
            .take()
            .expect("piped stderr")
            .read_to_string(&mut stderr)
            .expect("read watcher stderr");
        assert_eq!(status.success(), success, "{status} {stderr}");
        assert_eq!(
            self.lines.recv_timeout(TIMEOUT),
            Err(RecvTimeoutError::Disconnected)
        );
        stderr
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

const FLAGS: &[&str] = &["--watch", "--json", "--stdin"];

#[test]
fn delayed_multi_file_edits_only_publish_when_requested() {
    let root = project();
    let mut watch = Watch::start(&root, FLAGS);
    let initial = watch.next(1, None);
    let rate = root.join("src/rates.slime");
    let app = root.join("src/lib.slime");
    let extended = "pub fn price(x: i32, fee: i32) -> i32 { x + fee }\n";
    let repaired = APP.replace("10i32", "10i32, 3i32");
    fs::write(&rate, extended).expect("change rate signature");
    // A notification watcher could publish the half-finished edit during this pause.
    assert_eq!(
        watch.lines.recv_timeout(Duration::from_millis(400)),
        Err(RecvTimeoutError::Timeout)
    );
    fs::write(&app, &repaired).expect("change caller");
    watch.send(b"check\r\ncheck\n");
    let migrated = watch.next(2, None);
    assert_ne!(initial, migrated);
    assert_eq!(watch.next(3, None), migrated);

    fs::write(&app, repaired.replace("3i32", "true")).expect("introduce type mismatch");
    let cold = check(&root)
        .arg("--json")
        .output()
        .expect("run independent check");
    assert_eq!(cold.status.code(), Some(1));
    let errors = parse_json(std::str::from_utf8(&cold.stdout).expect("UTF-8 diagnostics"))
        .expect("parse diagnostics");
    let diagnostics = errors.as_array().expect("diagnostics array");
    assert_eq!(diagnostics.len(), 1);
    assert_eq!(
        diagnostics[0].get("code").and_then(JsonValue::as_str),
        Some("E0301")
    );
    watch.send(b"check\ncheck\n");
    let broken = watch.next(4, Some(&errors));
    assert_ne!(broken, migrated);
    assert_eq!(watch.next(5, Some(&errors)), broken);
    fs::write(&app, &repaired).expect("repair caller");
    watch.send(b"check\n");
    assert_eq!(watch.next(6, None), migrated);
    fs::write(&rate, RATE).expect("restore signature");
    fs::write(&app, APP).expect("restore caller");
    watch.send(b"check\n");
    assert_eq!(watch.next(7, None), initial);
    watch.finish(true);
}

#[test]
fn eof_without_a_request_publishes_only_startup() {
    let mut watch = Watch::start(&project(), FLAGS);
    drop(watch.child.stdin.take());
    watch.next(1, None);
    watch.finish(true);
}

#[test]
fn invalid_or_unterminated_lines_fail_without_a_spurious_generation() {
    let root = project();
    for request in [
        b"run\n".as_slice(),
        b"\n",
        b"check",
        b"check \n",
        b"check\r",
        b"check\0\n",
        &[b'x'; 1024],
    ] {
        let mut watch = Watch::start(&root, FLAGS);
        watch.next(1, None);
        watch.send(request);
        let message = watch.finish(false);
        assert!(message.contains("expected check"), "{message}");
    }
}

#[test]
fn stdin_requires_both_json_and_watch() {
    let root = project();
    for flags in [&["--stdin", "--watch"], &["--stdin", "--json"]] {
        let message = Watch::start(&root, flags).finish(false);
        assert!(message.contains("--stdin"), "{message}");
    }
}

#[test]
fn disk_test_watch_reconciles_renamed_entry_with_its_manifest() {
    let root = project();
    let manifest = root.join("slime.toml");
    let stage = root.join("slime.toml.pending");
    let first = root.join("src/lib.slime");
    let next = root.join("src/moved.slime");
    let config = fs::read_to_string(&manifest).expect("read manifest");
    let moved = format!("{config}[lib]\npath = \"src/moved.slime\"\n");
    fs::write(&first, "test \"ok\" { assert true }\n").expect("write test");
    let watch = Watch::spawn(
        Command::new(env!("CARGO_BIN_EXE_slime"))
            .current_dir(&root)
            .env("SLIME_CACHE_DIR", root.join(".cache"))
            .args(["test", ".", "--watch", "--reuse", "--json", "--no-record"]),
    );
    let expect = |generation, kind: &str| {
        let line = watch.lines.recv_timeout(TIMEOUT).expect("watch event");
        let event = parse_json(&line).expect("valid watch JSON");
        assert_eq!(
            event.get("generation").and_then(JsonValue::as_usize),
            Some(generation),
            "{line}"
        );
        assert_eq!(
            event.get("event").and_then(JsonValue::as_str),
            Some(kind),
            "{line}"
        );
        if kind == "tests" {
            assert_eq!(
                event.get("failed").and_then(JsonValue::as_usize),
                Some(0),
                "{line}"
            );
            assert_eq!(
                event
                    .get("tests")
                    .and_then(JsonValue::as_array)
                    .expect("tests in watch reply")
                    .len(),
                1
            );
        }
    };
    expect(1, "tests");
    // Break a publication into two notifications, first source-first and
    // then manifest-first. A lasting deletion must still emit a diagnostic.
    fs::write(&stage, moved).expect("stage moved entry");
    fs::rename(&first, &next).expect("move source");
    std::thread::sleep(Duration::from_millis(9));
    fs::rename(&stage, &manifest).expect("publish new entry");
    expect(2, "tests");
    fs::write(&stage, config).expect("stage original entry");
    fs::rename(&stage, &manifest).expect("restore manifest");
    std::thread::sleep(Duration::from_millis(9));
    fs::rename(&next, &first).expect("restore source");
    expect(3, "tests");
    fs::remove_file(&first).expect("delete entry");
    expect(4, "error");
    drop(watch);
    fs::remove_dir_all(root).expect("remove watch fixture");
}
