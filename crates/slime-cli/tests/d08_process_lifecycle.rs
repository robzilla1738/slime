//! End-to-end tests for D08 `std/process`, typed `Process.*` signal/shutdown
//! builtins, and scoped child processes across VM, JIT, and native backends.
#![forbid(unsafe_code)]

#[cfg(unix)]
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
#[cfg(unix)]
use std::process::Stdio;
#[cfg(unix)]
use std::time::{Duration, Instant};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("repo root")
        .to_path_buf()
}

fn slime_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_slime"))
}

#[cfg(unix)]
fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "slime-d08-{name}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn std_process_passes_vm_and_jit() {
    let root = repo_root();
    let pkg = root.join("std/process");
    for backend in ["vm", "jit"] {
        let out = Command::new(slime_bin())
            .args(["test", pkg.to_str().expect("pkg path"), "--backend", backend])
            .output()
            .expect("run slime test");
        assert!(
            out.status.success(),
            "std/process failed on {backend}:\nstdout={}\nstderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
    }
}

#[cfg(unix)]
#[test]
fn native_typed_signals_and_double_escalation() {
    let dir = temp_dir("signals");
    let src = dir.join("sig_app.slime");
    let out_dir = dir.join("out");
    fs::create_dir_all(&out_dir).expect("create out dir");
    fs::write(
        &src,
        r#"
pub fn main() -> i32 uses { Process, Console } {
    Process.install_signals(0u32)
    Console.eprintln("READY")
    let s1 = Process.wait_signal(3000u64)
    let s2 = Process.wait_signal(3000u64)
    let s3 = Process.wait_signal(3000u64)
    let s4 = Process.wait_signal(3000u64)
    let reloads = Process.signal_count(3u32)
    let esc = Process.shutdown_escalated()
    let reason = Process.shutdown_reason()
    if s1 == 3u32 && s2 == 3u32 && reloads == 2u32 && s3 == 2u32 && s4 == 2u32 && esc && reason == 6u32 {
        Process.exit(143)
        return 143
    }
    Console.eprintln("MISMATCH")
    Process.exit(2)
    return 2
}
"#,
    )
    .expect("write source");

    let build = Command::new(slime_bin())
        .args([
            "build",
            src.to_str().expect("src path"),
            "--target",
            "native",
            "--release",
            "-o",
            out_dir.to_str().expect("out_dir path"),
        ])
        .output()
        .expect("build sig_app");
    assert!(
        build.status.success(),
        "build failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr),
    );

    let bin = out_dir.join("sig_app");
    let mut child = Command::new(&bin)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn sig_app");

    // Wait for READY line on stderr so signal handlers are installed.
    use std::io::{BufRead, BufReader};
    let stderr = child.stderr.take().expect("stderr");
    let mut line = String::new();
    BufReader::new(stderr).read_line(&mut line).expect("read ready");
    assert_eq!(line.trim(), "READY");

    let pid = child.id().to_string();
    for sig in ["-HUP", "-HUP", "-TERM", "-TERM"] {
        let s = Command::new("kill")
            .args([sig, &pid])
            .status()
            .expect("send signal");
        assert!(s.success(), "kill {sig} failed");
        std::thread::sleep(Duration::from_millis(25));
    }

    let start = Instant::now();
    let status = child.wait().expect("wait sig_app");
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "signal shutdown took too long: {:?}",
        start.elapsed()
    );
    assert_eq!(status.code(), Some(143), "unexpected exit status: {status:?}");
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn native_child_scope_kills_child_on_close() {
    let dir = temp_dir("child-scope");
    let src = dir.join("child_app.slime");
    let out_dir = dir.join("out");
    fs::create_dir_all(&out_dir).expect("create out dir");
    fs::write(
        &src,
        r#"
pub fn main() -> i32 uses { Process } {
    let sc = match Process.child_scope_open() {
        Ok(h) => h,
        Err(_) => return 10,
    }
    let ch = match Process.child_spawn(sc, "/bin/sh", "-c\u{0}exit 7".as_bytes()) {
        Ok(c) => c,
        Err(_) => {
            let _ = Process.child_scope_close(sc, 0u64)
            return 11
        },
    }
    let code = match Process.child_wait(sc, ch, 5000u64) {
        Ok(v) => v,
        Err(_) => {
            let _ = Process.child_scope_close(sc, 0u64)
            return 12
        },
    }
    let _ = Process.child_scope_close(sc, 100u64)
    if code == 7 { 0 } else { 13 }
}
"#,
    )
    .expect("write source");

    let build = Command::new(slime_bin())
        .args([
            "build",
            src.to_str().expect("src path"),
            "--target",
            "native",
            "--release",
            "-o",
            out_dir.to_str().expect("out_dir path"),
        ])
        .output()
        .expect("build child_app");
    assert!(
        build.status.success(),
        "build failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr),
    );

    let bin = out_dir.join("child_app");
    let run = Command::new(&bin).output().expect("run child_app");
    assert!(
        run.status.success(),
        "child_app exited {:?}\nstdout={}\nstderr={}",
        run.status,
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr),
    );
    let _ = fs::remove_dir_all(&dir);
}
