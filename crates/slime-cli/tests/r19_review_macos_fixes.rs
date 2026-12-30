//! Independent adversarial tests for PR #63 (`r19-macos-fixes`, reviewed by `s01-reviewer`).

use std::fs;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn run_jit(name: &str, source: &str, workers: Option<&str>, timeout: Duration) -> (Option<i32>, String, String, bool) {
    let dir = std::env::temp_dir().join(format!("slime_r19_rev_{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    let path = dir.join("main.slime");
    fs::write(&path, source).expect("write source");

    let mut cmd = Command::new(env!("CARGO_BIN_EXE_slime"));
    cmd.args(["run"])
        .arg(&path)
        .args(["--no-record", "--backend", "jit"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(w) = workers {
        cmd.env("SLIME_TASK_WORKERS", w);
    }
    let mut child = cmd.spawn().expect("spawn slime");
    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(st) = child.try_wait().expect("try_wait") {
            break Some(st);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let timed_out = status.is_none();
    let code = status.and_then(|s| s.code());
    let mut stdout = String::new();
    let mut stderr = String::new();
    if let Some(mut out) = child.stdout.take() {
        use std::io::Read as _;
        let _ = out.read_to_string(&mut stdout);
    }
    if let Some(mut err) = child.stderr.take() {
        use std::io::Read as _;
        let _ = err.read_to_string(&mut stderr);
    }
    let _ = fs::remove_dir_all(&dir);
    (code, stdout, stderr, timed_out)
}

#[test]
fn three_level_nested_spinning_waiters_progress_on_single_and_default_workers() {
    let count = 17u64;
    let waiters = (0..count)
        .map(|_| {
            "                        spawn {\n\
             \x20                           let _ = started.fetch_add(1u64)\n\
             \x20                           while !ready.load() {}\n\
             \x20                           let _ = finished.fetch_add(1u64)\n\
             \x20                       }"
        })
        .collect::<Vec<_>>()
        .join("\n");
    let source = format!(
        "pub fn main() {{\n\
         \x20   let outer = AtomicU64.new(0u64)\n\
         \x20   tasks {{\n\
         \x20       spawn {{\n\
         \x20           tasks {{\n\
         \x20               spawn {{\n\
         \x20                   let started = AtomicU64.new(0u64)\n\
         \x20                   let finished = AtomicU64.new(0u64)\n\
         \x20                   let ready = AtomicBool.new(false)\n\
         \x20                   tasks {{\n\
         {waiters}\n\
         \x20                       spawn {{\n\
         \x20                           while started.load() != {count}u64 {{}}\n\
         \x20                           ready.store(true)\n\
         \x20                       }}\n\
         \x20                   }}\n\
         \x20                   let _ = outer.fetch_add(finished.load())\n\
         \x20               }}\n\
         \x20           }}\n\
         \x20       }}\n\
         \x20   }}\n\
         \x20   println(outer.load())\n\
         }}\n"
    );
    for workers in [Some("1"), None] {
        let label = format!("3level-w-{}", workers.unwrap_or("default"));
        let (code, stdout, stderr, timed_out) =
            run_jit(&label, &source, workers, Duration::from_secs(10));
        assert!(
            !timed_out,
            "{label} hung: stdout={stdout:?} stderr={stderr:?}"
        );
        assert_eq!(code, Some(0), "{label} failed: stderr={stderr:?}");
        assert_eq!(stdout.lines().next(), Some("17"), "{label} wrong count: {stdout:?}");
    }
}

#[test]
fn nested_scope_genuine_channel_deadlock_still_reports_deadlock() {
    let source = r#"
pub fn main() {
    let ch: Chan<u64> = Chan.rendezvous()
    tasks {
        spawn {
            tasks {
                spawn {
                    let _ = ch.recv_wait(18446744073709551615u64)
                }
            }
        }
    }
}
"#;
    let (code, stdout, stderr, timed_out) =
        run_jit("nested-deadlock", source, Some("1"), Duration::from_secs(10));
    assert!(
        !timed_out,
        "genuine nested deadlock hung instead of reporting: stdout={stdout:?} stderr={stderr:?}"
    );
    assert_ne!(code, Some(0), "expected deadlock failure, got exit 0");
    assert!(
        stderr.to_lowercase().contains("deadlock"),
        "expected deadlock diagnostic, got stderr={stderr:?}"
    );
}
