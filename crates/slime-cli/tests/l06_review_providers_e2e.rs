//! Independent blind Round 2 E2E adversarial tests for L06 (slime-cli).

use std::fs;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "slime_l06_rev_{label}_{}_{}",
            std::process::id(),
            id
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn write(&self, name: &str, content: &str) -> std::path::PathBuf {
        let path = self.0.join(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(&path, content).expect("write temp file");
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run_slime(args: &[&str]) -> (bool, String, String) {
    let out = Command::new(slime_bin())
        .args(args)
        .output()
        .expect("spawn slime");
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn user_cap_non_copy_string_record_and_replay_round_trip() {
    let dir = TempDir::new("user_cap_str");
    let prog = dir.write(
        "greeter.slime",
        r#"
capability Greeter {
    fn greet(name: str) -> String
}

struct LiveGreeter { prefix: i32 }

impl LiveGreeter {
    fn greet(self, name: str) -> String {
        if self.prefix == 1i32 {
            String.from("hello")
        } else {
            String.from("other")
        }
    }
}

pub fn main() -> i32 {
    let g = LiveGreeter { prefix: 1i32 }
    let s = with { Greeter: g } {
        Greeter.greet("world")
    }
    if s.len() == 5usize { 42i32 } else { 1i32 }
}
"#,
    );
    let trace = dir.0.join("greeter.tsv");

    // 1. Direct mode runs cleanly across VM, JIT, and native.
    for backend in ["vm", "jit", "native"] {
        let (ok, stdout, stderr) = run_slime(&[
            "run",
            prog.to_str().expect("utf8"),
            "--backend",
            backend,
            "--no-record",
        ]);
        assert!(ok, "direct {backend} failed:\nstdout={stdout}\nstderr={stderr}");
        assert_eq!(stdout.trim(), "42", "direct {backend} wrong output");
    }

    // 2. Record mode must NOT double-move non-Copy String return value.
    let (ok, stdout, stderr) = run_slime(&[
        "run",
        prog.to_str().expect("utf8"),
        "--backend",
        "vm",
        "--record-io",
        trace.to_str().expect("utf8"),
        "--no-record",
    ]);
    assert!(
        ok,
        "Record mode failed on non-Copy String user-cap return:\nstdout={stdout}\nstderr={stderr}"
    );
    assert_eq!(stdout.trim(), "42");
    let recorded = fs::read_to_string(&trace).expect("read greeter trace");
    assert!(
        recorded.contains("Greeter\tgreet\t"),
        "expected Greeter.greet entry in transcript, got:\n{recorded}"
    );

    // 3. Offline replay uses recorded value even if provider would return different string.
    let replay_prog = dir.write(
        "greeter_replay.slime",
        r#"
capability Greeter {
    fn greet(name: str) -> String
}

struct LiveGreeter { prefix: i32 }

impl LiveGreeter {
    fn greet(self, name: str) -> String {
        String.from("NEVER_CALLED")
    }
}

pub fn main() -> i32 {
    let g = LiveGreeter { prefix: 9i32 }
    let s = with { Greeter: g } {
        Greeter.greet("world")
    }
    if s.len() == 5usize { 42i32 } else { 99i32 }
}
"#,
    );
    let (ok, stdout, stderr) = run_slime(&[
        "run",
        replay_prog.to_str().expect("utf8"),
        "--backend",
        "vm",
        "--io-mode",
        "recorded",
        "--replay-io",
        trace.to_str().expect("utf8"),
        "--no-record",
    ]);
    assert!(
        ok,
        "Replay mode failed on non-Copy String user-cap return:\nstdout={stdout}\nstderr={stderr}"
    );
    assert_eq!(stdout.trim(), "42", "replay must use recorded string, not live provider");
}

#[test]
fn user_cap_nested_shadowing_and_tampered_replay_rejected() {
    let dir = TempDir::new("user_cap_shadow");
    let prog = dir.write(
        "shadow.slime",
        r#"
capability Bias {
    fn add(x: i32) -> i32
}

struct Add { k: i32 }
impl Add {
    fn add(self, x: i32) -> i32 { x + self.k }
}

pub fn main() -> i32 {
    let a = Add { k: 10i32 }
    let b = Add { k: 100i32 }
    with { Bias: a } {
        let outer1 = Bias.add(1i32)
        let inner = with { Bias: b } { Bias.add(2i32) }
        let outer2 = Bias.add(3i32)
        outer1 + inner + outer2
    }
}
"#,
    );
    let trace = dir.0.join("shadow.tsv");
    let (ok, stdout, stderr) = run_slime(&[
        "run",
        prog.to_str().expect("utf8"),
        "--backend",
        "vm",
        "--record-io",
        trace.to_str().expect("utf8"),
        "--no-record",
    ]);
    assert!(ok, "shadow record failed:\n{stdout}\n{stderr}");
    assert_eq!(stdout.trim(), "126"); // 11 + 102 + 13

    // Tampered capability name in replay transcript must fail cleanly.
    let bad_cap = dir.write("bad_cap.tsv", "WrongCap\tadd\tS3I:11\nBias\tadd\tS3I:102\nBias\tadd\tS3I:13\n");
    let (ok, _, _) = run_slime(&[
        "run",
        prog.to_str().expect("utf8"),
        "--backend",
        "vm",
        "--io-mode",
        "recorded",
        "--replay-io",
        bad_cap.to_str().expect("utf8"),
        "--no-record",
    ]);
    assert!(!ok, "replay with wrong capability name must fail");

    // Empty transcript must fail cleanly (no fallback to live provider).
    let empty = dir.write("empty.tsv", "");
    let (ok, _, _) = run_slime(&[
        "run",
        prog.to_str().expect("utf8"),
        "--backend",
        "vm",
        "--io-mode",
        "recorded",
        "--replay-io",
        empty.to_str().expect("utf8"),
        "--no-record",
    ]);
    assert!(!ok, "replay with empty transcript must fail");
}

#[test]
fn window_and_audio_caps_execute_statefully_in_vm() {
    let dir = TempDir::new("win_audio");
    let prog = dir.write(
        "win_audio.slime",
        r#"
pub fn main() -> i32 {
    let w_ok = with { Window.Virtual(800u32, 600u32) } {
        Window.open(1024u32, 768u32)
        let w = Window.width()
        let h = Window.height()
        let o1 = Window.is_open()
        Window.close()
        let o2 = Window.is_open()
        w == 1024u32 && h == 768u32 && o1 && !o2
    }
    let a_ok = with { Audio.Capture } {
        let sr = Audio.sample_rate()
        Audio.push_sample(0.25f32)
        let n = Audio.buffered()
        let s = Audio.next_sample()
        sr == 48000u32 && n == 1u64 && s == 0.25f32
    }
    if w_ok && a_ok { 7i32 } else { 1i32 }
}
"#,
    );
    let (ok, stdout, stderr) = run_slime(&[
        "run",
        prog.to_str().expect("utf8"),
        "--backend",
        "vm",
        "--no-record",
    ]);
    assert!(ok, "Window/Audio VM run failed:\nstdout={stdout}\nstderr={stderr}");
    assert_eq!(stdout.trim(), "7");
}

#[test]
fn slime_fix_edition_05_rewrites_methods_preserves_uses_skips_comments_and_strings() {
    let dir = TempDir::new("fix_v05");
    let src = r#"struct Logger {}
impl Logger {
    fn emit(self) {
        println("hi")
    }
}

pub fn via_method(l: Logger) {
    l.emit()
}

pub fn with_clock() -> f32 uses { Clock } {
    println("tick")
    Clock.delta_secs()
}

// println("comment only")
pub fn pure_str() -> str {
    "println(\"literal only\")"
}

pub fn main() {
    println("entry")
}
"#;
    let file = dir.write("app.slime", src);

    let (ok, stdout, stderr) = run_slime(&[
        "fix",
        file.to_str().expect("utf8"),
        "--edition",
        "0.5",
    ]);
    assert!(ok, "slime fix --edition 0.5 failed:\nstdout={stdout}\nstderr={stderr}");
    let after1 = fs::read_to_string(&file).expect("read after1");
    assert!(
        after1.contains("pub fn via_method(l: Logger) uses { Console }"),
        "missing Console on via_method:\n{after1}"
    );
    assert!(
        after1.contains("uses { Clock, Console }"),
        "missing appended Console on with_clock:\n{after1}"
    );
    assert!(
        after1.contains("pub fn pure_str() -> str {"),
        "must NOT add Console to pure_str mentioning println in string literal:\n{after1}"
    );
    assert!(
        after1.contains("pub fn main() {"),
        "must NOT add Console to main:\n{after1}"
    );

    // Second run must be strictly idempotent.
    let (ok2, stdout2, stderr2) = run_slime(&[
        "fix",
        file.to_str().expect("utf8"),
        "--edition",
        "0.5",
    ]);
    assert!(ok2, "second slime fix failed:\nstdout={stdout2}\nstderr={stderr2}");
    let after2 = fs::read_to_string(&file).expect("read after2");
    assert_eq!(after2, after1, "slime fix --edition 0.5 was not idempotent");
}

#[test]
fn failing_mode_rejects_record_io_and_returns_clean_errors() {
    let dir = TempDir::new("failing_mode");
    let prog = dir.write(
        "fail.slime",
        r#"
pub fn main() -> i32 uses { Fs } {
    match Fs.read_bytes("any.txt") {
        Ok(_) => 1i32,
        Err(_) => 55i32,
    }
}
"#,
    );
    let trace = dir.0.join("bad.tsv");
    let (ok, _, stderr) = run_slime(&[
        "run",
        prog.to_str().expect("utf8"),
        "--backend",
        "vm",
        "--io-mode",
        "failing",
        "--record-io",
        trace.to_str().expect("utf8"),
        "--no-record",
    ]);
    assert!(!ok, "--io-mode failing with --record-io must be rejected");
    assert!(stderr.contains("--record-io"), "{stderr}");

    let (ok, stdout, stderr) = run_slime(&[
        "run",
        prog.to_str().expect("utf8"),
        "--backend",
        "vm",
        "--io-mode",
        "failing",
        "--no-record",
    ]);
    assert!(ok, "failing mode failed:\nstdout={stdout}\nstderr={stderr}");
    assert_eq!(stdout.trim(), "55");
}
