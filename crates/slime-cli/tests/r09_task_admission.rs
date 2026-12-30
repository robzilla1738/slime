//! R09: rolling admission for bounded task scopes and task deadlock diagnosis.

use std::fs;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct RunResult {
    code: Option<i32>,
    stdout: String,
    stderr: String,
    timed_out: bool,
    elapsed: Duration,
}

fn temp_case(name: &str, source: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("slime-r09-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create case dir");
    let path = dir.join("main.slime");
    fs::write(&path, source).expect("write case");
    path
}

fn wait_with_watchdog(mut child: Child, timeout: Duration) -> RunResult {
    let start = Instant::now();
    let mut timed_out = false;
    loop {
        if child.try_wait().expect("poll child").is_some() {
            break;
        }
        if start.elapsed() >= timeout {
            timed_out = true;
            let _ = child.kill();
            let _ = child.wait();
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let output = child.wait_with_output().expect("collect output");
    RunResult {
        code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        timed_out,
        elapsed: start.elapsed(),
    }
}

fn run_case(path: &std::path::Path, backend: &str, timeout: Duration) -> RunResult {
    let child = Command::new(env!("CARGO_BIN_EXE_slime"))
        .args(["run"])
        .arg(path)
        .args(["--no-record", "--backend", backend])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn slime");
    wait_with_watchdog(child, timeout)
}

fn refill_source(max: u32, deadline: Option<u64>) -> String {
    let deadline_line = match deadline {
        Some(ns) => format!("let deadline = Clock.deadline_after_ns({ns}u64)"),
        None => "let deadline = 18446744073709551615u64".to_string(),
    };
    let uses = if deadline.is_some() {
        " uses { Clock }"
    } else {
        ""
    };
    format!(
        r#"pub fn main(){uses} {{
    let ch: Chan<u64> = Chan.bounded(1usize)
    let n = AtomicU64.new(0u64)
    {deadline_line}
    tasks(max: {max}u32) {{
        spawn {{
            match ch.recv_wait(deadline) {{
                RecvWaitResult.Item(v) => {{ let _ = n.fetch_add(v) }},
                _ => {{}},
            }}
        }}
        spawn {{ let _ = n.fetch_add(1u64) }}
        spawn {{ let _ = ch.send(41u64) }}
    }}
    println(n.load())
}}
"#
    )
}

#[test]
fn refill_two_and_three_slots_with_deadline_and_without() {
    for (label, deadline, timeout) in [
        ("deadline", Some(250_000_000u64), Duration::from_secs(6)),
        ("forever", None, Duration::from_secs(6)),
    ] {
        for max in [2u32, 3u32] {
            let path = temp_case(
                &format!("refill-{label}-{max}"),
                &refill_source(max, deadline),
            );
            for backend in ["jit", "native"] {
                let result = run_case(&path, backend, timeout);
                assert!(
                    !result.timed_out,
                    "{label} max={max} {backend} hung: stdout={:?} stderr={:?}",
                    result.stdout, result.stderr
                );
                assert_eq!(
                    result.code,
                    Some(0),
                    "{label} max={max} {backend} failed: stdout={:?} stderr={:?}",
                    result.stdout,
                    result.stderr
                );
                assert_eq!(
                    result.stdout.lines().next(),
                    Some("42"),
                    "{label} max={max} {backend} elapsed={:?} stdout={:?} stderr={:?}",
                    result.elapsed,
                    result.stdout,
                    result.stderr
                );
            }
        }
    }
}

#[test]
fn nested_groups_progress_while_a_slot_is_released() {
    let source = r#"pub fn main() {
    let ch: Chan<u64> = Chan.bounded(1usize)
    let n = AtomicU64.new(0u64)
    tasks(max: 2u32) {
        spawn {
            tasks(max: 1u32) {
                spawn {
                    match ch.recv_wait(18446744073709551615u64) {
                        RecvWaitResult.Item(v) => { let _ = n.fetch_add(v) },
                        _ => {},
                    }
                }
            }
        }
        spawn { let _ = n.fetch_add(1u64) }
        spawn { let _ = ch.send(41u64) }
    }
    println(n.load())
}
"#;
    let path = temp_case("nested", source);
    for backend in ["jit", "native"] {
        let result = run_case(&path, backend, Duration::from_secs(6));
        assert!(
            !result.timed_out,
            "nested {backend} hung: stdout={:?} stderr={:?}",
            result.stdout, result.stderr
        );
        assert_eq!(
            result.code,
            Some(0),
            "nested {backend}: {:?}",
            result.stderr
        );
        assert_eq!(
            result.stdout.lines().next(),
            Some("42"),
            "nested {backend} stdout={:?} stderr={:?}",
            result.stdout,
            result.stderr
        );
    }
}

#[test]
fn true_deadlock_is_reported_instead_of_hanging() {
    let source = r#"pub fn main() {
    let ch: Chan<u64> = Chan.bounded(1usize)
    let n = AtomicU64.new(0u64)
    tasks(max: 1u32) {
        spawn {
            match ch.recv_wait(18446744073709551615u64) {
                RecvWaitResult.Item(v) => { let _ = n.fetch_add(v) },
                _ => {},
            }
        }
        spawn { let _ = ch.send(41u64) }
    }
    println(n.load())
}
"#;
    let path = temp_case("deadlock", source);
    for backend in ["jit", "native"] {
        let result = run_case(&path, backend, Duration::from_secs(6));
        assert!(
            !result.timed_out,
            "deadlock {backend} hung: stdout={:?} stderr={:?}",
            result.stdout, result.stderr
        );
        assert_ne!(
            result.code,
            Some(0),
            "deadlock {backend} should fail: stdout={:?} stderr={:?}",
            result.stdout,
            result.stderr
        );
        assert!(
            result.stderr.contains("task") && result.stderr.contains("recv_wait"),
            "deadlock {backend} report missing task/wait names: {:?}",
            result.stderr
        );
    }
}

#[test]
fn failed_sibling_cancels_indefinite_parked_work() {
    let source = r#"pub fn main() {
    let ch: Chan<u64> = Chan.bounded(4usize)
    tasks(max: 4u32) {
        spawn {
            match ch.recv_wait(18446744073709551615u64) {
                RecvWaitResult.Item(_) => {},
                _ => {},
            }
        }
        spawn {
            match ch.recv_wait(18446744073709551615u64) {
                RecvWaitResult.Item(_) => {},
                _ => {},
            }
        }
        spawn {
            let zero = 0u32
            let _ = 1u32 / zero
        }
        spawn {
            match ch.recv_wait(18446744073709551615u64) {
                RecvWaitResult.Item(_) => {},
                _ => {},
            }
        }
    }
    println("done")
}
"#;
    let path = temp_case("cancel", source);
    for backend in ["jit", "native"] {
        let result = run_case(&path, backend, Duration::from_secs(6));
        assert!(
            !result.timed_out,
            "cancelled scope {backend} hung: stdout={:?} stderr={:?}",
            result.stdout, result.stderr
        );
        assert_ne!(
            result.code,
            Some(0),
            "cancelled scope {backend} should fail: stdout={:?} stderr={:?}",
            result.stdout,
            result.stderr
        );
        assert!(
            !result.stdout.contains("done")
                && (result.stderr.contains("trap") || result.stderr.contains("DivideByZero")),
            "cancelled scope {backend} lost failure/report: stdout={:?} stderr={:?}",
            result.stdout,
            result.stderr
        );
    }
}

#[test]
fn deadlock_report_names_every_parked_task() {
    let source = r#"pub fn main() {
    let ch: Chan<u64> = Chan.bounded(1usize)
    tasks(max: 2u32) {
        spawn {
            match ch.recv_wait(18446744073709551615u64) {
                RecvWaitResult.Item(_) => {},
                _ => {},
            }
        }
        spawn {
            match ch.recv_wait(18446744073709551615u64) {
                RecvWaitResult.Item(_) => {},
                _ => {},
            }
        }
        spawn { let _ = ch.send(41u64) }
    }
}
"#;
    let path = temp_case("deadlock-many", source);
    for backend in ["jit", "native"] {
        let result = run_case(&path, backend, Duration::from_secs(6));
        assert!(
            !result.timed_out,
            "deadlock-many {backend} hung: stdout={:?} stderr={:?}",
            result.stdout, result.stderr
        );
        assert_ne!(result.code, Some(0), "{backend} should report deadlock");
        assert!(
            result.stderr.matches("task #").count() >= 2
                && result.stderr.contains("Chan.recv_wait"),
            "deadlock-many {backend} report should name both waiters: {:?}",
            result.stderr
        );
    }
}

#[test]
fn failed_sibling_cancels_deadline_waiter_without_waiting_for_deadline() {
    let source = r#"pub fn main() uses { Clock } {
    let ch: Chan<u64> = Chan.bounded(1usize)
    tasks(max: 2u32) {
        spawn {
            let deadline = Clock.deadline_after_ns(10000000000u64)
            match ch.recv_wait(deadline) {
                RecvWaitResult.Item(_) => {},
                _ => {},
            }
        }
        spawn {
            let zero = 0u32
            let _ = 1u32 / zero
        }
    }
    println("done")
}
"#;
    let path = temp_case("cancel-deadline", source);
    for backend in ["jit", "native"] {
        let result = run_case(&path, backend, Duration::from_secs(6));
        assert!(
            !result.timed_out,
            "cancel-deadline {backend} waited for the 10s deadline: stdout={:?} stderr={:?}",
            result.stdout, result.stderr
        );
        assert!(
            result.elapsed < Duration::from_secs(4),
            "cancel-deadline {backend} took {:?}",
            result.elapsed
        );
        assert_ne!(result.code, Some(0));
    }
}

#[test]
fn nested_bounded_scopes_make_progress_with_nested_spawns() {
    let source = r#"fn batch(base: u64) -> u64 {
    let total = AtomicU64.new(0u64)
    tasks(max: 1u32) {
        spawn { let _ = total.fetch_add(base + 1u64) }
        spawn { let _ = total.fetch_add(base + 2u64) }
        spawn { let _ = total.fetch_add(base + 4u64) }
    }
    total.load()
}
pub fn main() {
    let sum = AtomicU64.new(0u64)
    tasks(max: 1u32) {
        spawn { let _ = sum.fetch_add(batch(0u64)) }
        spawn { let _ = sum.fetch_add(batch(8u64)) }
        spawn { let _ = sum.fetch_add(batch(16u64)) }
    }
    println(sum.load())
}
"#;
    let path = temp_case("nested-batch", source);
    for backend in ["jit", "native"] {
        let result = run_case(&path, backend, Duration::from_secs(6));
        assert!(
            !result.timed_out,
            "nested-batch {backend} hung: stdout={:?} stderr={:?}",
            result.stdout, result.stderr
        );
        assert_eq!(
            result.code,
            Some(0),
            "nested-batch {backend}: {:?}",
            result.stderr
        );
        assert_eq!(result.stdout.lines().next(), Some("93"));
    }
}

#[test]
fn jit_preserves_spawn_output_order() {
    let source = r#"pub fn main() {
    tasks {
        spawn { println("first") }
        spawn { println("second") }
        spawn { println("third") }
    }
}
"#;
    let path = temp_case("output-order", source);
    let result = run_case(&path, "jit", Duration::from_secs(6));
    assert!(!result.timed_out);
    assert_eq!(result.code, Some(0), "{:?}", result.stderr);
    assert_eq!(result.stdout, "first\nsecond\nthird\n");
}

#[test]
fn one_running_permit_is_released_by_parked_children() {
    for limits in ["running: 1u32", "max: 3u32, running: 1u32"] {
        let text = refill_source(3, None).replace("max: 3u32", limits);
        let path = temp_case("running", &text);
        for backend in ["jit", "native"] {
            let result = run_case(&path, backend, Duration::from_secs(6));
            assert!(!result.timed_out, "{limits} {backend}");
            assert_eq!(
                result.code,
                Some(0),
                "{limits} {backend}: {}",
                result.stderr
            );
            assert_eq!(result.stdout.trim(), "42");
        }
    }
}

#[test]
fn both_task_bounds_are_checked_even_when_the_other_one_is_valid() {
    for limits in [
        "running: 0u32",
        "max: 2u32, running: -1",
        "running: 1u32, max: 0u64",
        "max: 3u32, running: false",
        "running: 1u32, max: true",
    ] {
        let source = format!("pub fn main() {{ tasks({limits}) {{ spawn {{ println(42) }} }} }}");
        let path = temp_case("bounds", &source);
        let check = Command::new(env!("CARGO_BIN_EXE_slime"))
            .arg("check")
            .arg(path)
            .output()
            .expect("check bounds");
        let stderr = String::from_utf8_lossy(&check.stderr);
        let stdout = String::from_utf8_lossy(&check.stdout);
        assert!(!check.status.success(), "accepted {limits}");
        assert!(
            stderr.contains("E0424") || stdout.contains("E0424"),
            "{limits}: {stderr} {stdout}"
        );
        let bad = if limits.starts_with("running: 1u32,") {
            "max:"
        } else {
            "running:"
        };
        assert!(
            stderr.contains(&format!("tasks({bad}")) || stdout.contains(&format!("tasks({bad}")),
            "{limits}: {stderr} {stdout}"
        );
    }
}

#[test]
fn running_does_not_override_live_bound_or_consume_its_high_bit() {
    for limits in [
        "max: 1u32, running: 4u32",
        "running: 4u32, max: 1u32",
        "max: 1u32, running: 9223372036854775808u64",
    ] {
        let source = refill_source(2, None).replace("max: 2u32", limits);
        let path = temp_case("bounded-deadlock", &source);
        for backend in ["jit", "native"] {
            let result = run_case(&path, backend, Duration::from_secs(8));
            assert!(!result.timed_out, "{limits} {backend}");
            assert_ne!(result.code, Some(0));
            assert!(
                result.stderr.contains("recv_wait"),
                "{limits} {backend}: {}",
                result.stderr
            );
        }
    }
    let source = refill_source(2, None).replace("max: 2u32", "max: 9223372036854775808u64");
    let path = temp_case("high-bit", &source);
    for backend in ["jit", "native"] {
        let result = run_case(&path, backend, Duration::from_secs(8));
        assert_eq!(result.code, Some(0), "{backend}: {}", result.stderr);
        assert_eq!(result.stdout.trim(), "42");
    }
}

#[test]
fn bounded_join_retains_the_child_cause_and_limit_errors_stay_separate() {
    let path = temp_case(
        "bounded-detail",
        r#"
pub fn rate(limit: i32) {
    tasks(running: 1u32, max: limit) {
        spawn { let sample = 10i32 / (limit - 1i32) }
    }
}
"#,
    );
    for backend in ["vm", "jit"] {
        for limit in [0, 1, 2] {
            let result = Command::new(env!("CARGO_BIN_EXE_slime"))
                .arg("run")
                .arg(&path)
                .args(["--fn", "rate", "--backend", backend, "--no-record", "--arg"])
                .arg(format!("i32:{limit}"))
                .output()
                .expect("run limit");
            let err = String::from_utf8_lossy(&result.stderr);
            assert_eq!(
                result.status.success(),
                limit == 2,
                "{backend} {limit}: {err}"
            );
            assert_eq!(
                err.contains("DivideByZero (2)"),
                limit == 1,
                "{backend} {limit}: {err}"
            );
            if limit != 2 {
                assert!(err.contains("Panic (5)"), "{backend} {limit}: {err}");
            }
        }
    }
}

#[test]
fn failed_uncle_cancels_a_parent_waiting_to_admit_a_sender() {
    let source = r#"pub fn main() {
        let ch: Chan<u64> = Chan.bounded(1usize)
        tasks(max: 2u32, running: 1u32) {
            spawn {
                tasks(max: 1u32) {
                    spawn { let _ = ch.recv_wait(18446744073709551615u64) }
                    spawn { let _ = ch.send(42u64) }
                }
            }
            spawn { assert false }
        }
        println(123)
    }"#;
    let path = temp_case("nested-admission", source);
    for backend in ["jit", "native"] {
        let result = run_case(&path, backend, Duration::from_secs(8));
        assert!(!result.timed_out, "{backend} hung");
        assert_ne!(result.code, Some(0));
        assert!(
            result.stderr.contains("Panic (5)"),
            "{backend}: {}",
            result.stderr
        );
        assert!(
            !result.stderr.contains("task deadlock"),
            "{backend}: {}",
            result.stderr
        );
        assert!(result.stdout.is_empty());
    }
}

#[test]
fn failed_outer_sibling_unwinds_a_nested_join() {
    // The handshake keeps the failure from winning before the nested child
    // starts. Only cancellation can release its second, private channel.
    let source = r#"fn park(ready: Chan<u64>) {
    let wait: Chan<u64> = Chan.bounded(1usize)
    tasks(max: 1u32) {
        spawn {
            assert ready.send(1u64)
            let _ = wait.recv_wait(18446744073709551615u64)
        }
    }
}

pub fn main() {
    let ready: Chan<u64> = Chan.bounded(1usize)
    tasks(max: 2u32, running: 1u32) {
        spawn { park(ready) }
        spawn {
            let _ = ready.recv_wait(18446744073709551615u64)
            assert false
        }
    }
    println("resumed")
}
"#;
    let path = temp_case("nested-join-cancel", source);
    for backend in ["jit", "native"] {
        let result = run_case(&path, backend, Duration::from_secs(6));
        assert!(!result.timed_out, "{backend} left a nested child parked");
        assert_eq!(result.code, Some(1), "{backend}: {}", result.stderr);
        assert!(
            result.stderr.contains("Panic (5)") && !result.stderr.contains("deadlock"),
            "{backend} lost the sibling trap: {}",
            result.stderr
        );
        assert!(
            !result.stdout.contains("resumed"),
            "{backend} resumed after failure"
        );
    }
}

#[test]
fn synchronous_spinning_waiters_beyond_pool_workers_make_progress() {
    for count in [5u64, 17u64] {
        let waiters = (0..count)
            .map(|_| {
                "        spawn {\n\
                 \x20           let _ = started.fetch_add(1u64)\n\
                 \x20           while !ready.load() {}\n\
                 \x20           let _ = finished.fetch_add(1u64)\n\
                 \x20       }"
            })
            .collect::<Vec<_>>()
            .join("\n");
        let source = format!(
            "pub fn main() {{\n\
             \x20   let started = AtomicU64.new(0u64)\n\
             \x20   let finished = AtomicU64.new(0u64)\n\
             \x20   let ready = AtomicBool.new(false)\n\
             \x20   tasks {{\n\
             {waiters}\n\
             \x20       spawn {{\n\
             \x20           while started.load() != {count}u64 {{}}\n\
             \x20           ready.store(true)\n\
             \x20       }}\n\
             \x20   }}\n\
             \x20   println(finished.load())\n\
             }}\n"
        );
        let path = temp_case(&format!("task-progress-{count}"), &source);
        let result = run_case(&path, "jit", Duration::from_secs(10));
        assert!(
            !result.timed_out,
            "{count} waiters exceeded the JIT worker pool and hung: stdout={:?} stderr={:?}",
            result.stdout, result.stderr
        );
        assert_eq!(result.code, Some(0), "{count} waiters: {:?}", result.stderr);
        assert_eq!(result.stdout.lines().next(), Some(count.to_string().as_str()));
    }
}

#[test]
fn nested_synchronous_spinning_waiters_beyond_pool_workers_make_progress() {
    let count = 17u64;
    let waiters = (0..count)
        .map(|_| {
            "                spawn {\n\
             \x20                   let _ = started.fetch_add(1u64)\n\
             \x20                   while !ready.load() {}\n\
             \x20                   let _ = finished.fetch_add(1u64)\n\
             \x20               }"
        })
        .collect::<Vec<_>>()
        .join("\n");
    for fail in [false, true] {
        let action = if fail { "assert false" } else { "ready.store(true)" };
        let source = format!(
            "pub fn main() {{\n\
             \x20   let outer = AtomicU64.new(0u64)\n\
             \x20   tasks {{\n\
             \x20       spawn {{\n\
             \x20           let started = AtomicU64.new(0u64)\n\
             \x20           let finished = AtomicU64.new(0u64)\n\
             \x20           let ready = AtomicBool.new(false)\n\
             \x20           tasks {{\n\
             {waiters}\n\
             \x20               spawn {{\n\
             \x20                   while started.load() != {count}u64 {{}}\n\
             \x20                   {action}\n\
             \x20               }}\n\
             \x20           }}\n\
             \x20           let _ = outer.fetch_add(finished.load())\n\
             \x20       }}\n\
             \x20   }}\n\
             \x20   println(outer.load())\n\
             }}\n"
        );
        let path = temp_case(&format!("nested-task-progress-{fail}"), &source);
        let result = run_case(&path, "jit", Duration::from_secs(10));
        assert!(
            !result.timed_out,
            "nested fail={fail} waiters exceeded the JIT worker pool and hung: stdout={:?} stderr={:?}",
            result.stdout, result.stderr
        );
        if fail {
            assert_ne!(result.code, Some(0), "nested fail=true should trap");
            assert!(
                result.stderr.contains("Panic"),
                "nested fail=true lost trap: {:?}",
                result.stderr
            );
        } else {
            assert_eq!(result.code, Some(0), "nested fail=false: {:?}", result.stderr);
            assert_eq!(result.stdout.lines().next(), Some(count.to_string().as_str()));
        }
    }
}
