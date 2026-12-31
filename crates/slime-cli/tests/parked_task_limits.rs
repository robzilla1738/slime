//! A parked task retains its own call stack even when another task runs
//! on the same native worker. Neither budget may accumulate across tasks.

use std::fs;
use std::process::Command;

fn check_parked_tasks(name: &str, worker: &str) {
    let main = r#"
pub fn main() uses { Clock } {
    let ready: Chan<u64> = Chan.bounded(128usize)
    let release: Chan<u64> = Chan.bounded(128usize)
    let done = AtomicU64.new(0u64)
    let deadline = Clock.deadline_after_ns(5000000000u64)
    tasks(max: 128u32) {
        for i in 0u64..128u64 {
            spawn { park(ready, release, done) }
        }
        for i in 0u64..128u64 {
            match ready.recv_wait(deadline) {
                RecvWaitResult.Item(_) => {},
                _ => { assert false },
            }
        }
        for i in 0u64..128u64 { let _ = release.send(i) }
    }
    println(done.load())
}
"#;
    let path = std::env::temp_dir().join(format!("slime-park-{name}-{}.slime", std::process::id()));
    fs::write(&path, format!("{worker}\n{main}")).expect("write task program");
    let out = Command::new(env!("CARGO_BIN_EXE_slime"))
        .arg("run")
        .arg(&path)
        .args(["--backend", "native", "--no-record"])
        .env("SLIME_TASK_WORKERS", "1")
        .output()
        .expect("run parked tasks");
    fs::remove_file(&path).expect("remove task program");
    assert!(out.status.success(), "{name}: {out:?}");
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "128");
}

#[test]
fn parked_frames_have_independent_stack_budgets() {
    check_parked_tasks(
        "stack",
        r#"
fn park(ready: Chan<u64>, release: Chan<u64>, done: AtomicU64) {
    let values = [1u64; 8192]
    let _ = ready.send(1u64)
    match release.recv_wait(18446744073709551615u64) {
        RecvWaitResult.Item(i) => { let _ = done.fetch_add(values[i.to_usize()]) },
        _ => {},
    }
}
"#,
    );
}

#[test]
fn parked_recursion_has_independent_depth_budgets() {
    check_parked_tasks(
        "depth",
        r#"
fn descend(depth: u64, ready: Chan<u64>, release: Chan<u64>, done: AtomicU64) -> u64 {
    if depth != 0u64 { return 1u64 + descend(depth - 1u64, ready, release, done) }
    let _ = ready.send(1u64)
    match release.recv_wait(18446744073709551615u64) {
        RecvWaitResult.Item(_) => { let _ = done.fetch_add(1u64) },
        _ => {},
    }
    0u64
}
fn park(ready: Chan<u64>, release: Chan<u64>, done: AtomicU64) {
    let _ = descend(8u64, ready, release, done)
}
"#,
    );
}
