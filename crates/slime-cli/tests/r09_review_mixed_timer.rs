//! A finite wait can admit a sender or a third permanently blocked receiver.

use std::fs;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const SOURCE: &str = r#"
pub fn main() uses { Clock } {
    let first: Chan<u64> = Chan.bounded(1usize)
    let second: Chan<u64> = Chan.bounded(1usize)
    let timer: Chan<u64> = Chan.bounded(1usize)
    let sum = AtomicU64.new(0u64)
    let forever = 18446744073709551615u64
    tasks(max: 3u32) {
        spawn {
            if let RecvWaitResult.Item(v) = first.recv_wait(forever) {
                let _ = sum.fetch_add(v)
            }
        }
        spawn {
            if let RecvWaitResult.Item(v) = second.recv_wait(forever) {
                let _ = sum.fetch_add(v)
            }
        }
        spawn {
            let deadline = Clock.deadline_after_ns(25000000u64)
            if let RecvWaitResult.TimedOut = timer.recv_wait(deadline) {
                let _ = sum.fetch_add(1u64)
            }
        }
        // next task
        spawn { let _ = first.send(20u64) }
        spawn { let _ = second.send(21u64) }
    }
    println(sum.load())
}
"#;

#[test]
fn expired_timer_frees_a_slot_and_leaves_only_current_waiters_in_deadlock_reports() {
    let dir = std::env::temp_dir().join(format!("slime-r09-mixed-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("prepare source directory");
    for (name, next_task) in [
        ("ready", ""),
        ("blocked", "spawn { let _ = timer.recv_wait(forever) }"),
    ] {
        let source = dir.join(format!("{name}.slime"));
        fs::write(&source, SOURCE.replace("// next task", next_task)).expect("write timer case");
        let build = Command::new(env!("CARGO_BIN_EXE_slime"))
            .arg("build")
            .arg(&source)
            .args(["--target", "native", "--no-record", "--out"])
            .arg(&dir)
            .output()
            .expect("build native executable");
        assert!(
            build.status.success(),
            "{}",
            String::from_utf8_lossy(&build.stderr)
        );
        let bin = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
        for workers in ["1", "4"] {
            // Watch the native process itself so a timeout cannot orphan it.
            let mut child = Command::new(&bin)
                .env("SLIME_TASK_WORKERS", workers)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("start native program");
            let start = Instant::now();
            while child.try_wait().expect("poll program").is_none() {
                if start.elapsed() >= Duration::from_secs(6) {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("{name} hung with {workers} workers");
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            let out = child.wait_with_output().expect("collect output");
            if name == "ready" {
                assert!(out.status.success(), "{out:?}");
                assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "42");
            } else {
                assert!(!out.status.success(), "{out:?}");
                let err = String::from_utf8_lossy(&out.stderr);
                assert!(err.contains("task deadlock"), "{err}");
                let mut waiters: Vec<_> = err.lines().filter(|l| l.starts_with("task #")).collect();
                waiters.sort_unstable();
                assert_eq!(
                    waiters,
                    [
                        "task #1 waits for Chan.recv_wait",
                        "task #2 waits for Chan.recv_wait",
                        "task #4 waits for Chan.recv_wait",
                    ],
                    "{err}"
                );
            }
        }
    }
    let _ = fs::remove_dir_all(&dir);
}
