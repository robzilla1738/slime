//! R09 dependency-graph sweep across bounded task scopes.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

struct Outcome {
    code: Option<i32>,
    stdout: String,
    stderr: String,
    timed_out: bool,
}

fn run_graph(name: &str, source: &str, backend: &str, expect_finish: bool) -> Outcome {
    let dir = std::env::temp_dir().join(format!(
        "slime-r09-graph-{name}-{}-{backend}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("graph dir");
    let path: PathBuf = dir.join("main.slime");
    fs::write(&path, source).expect("graph source");
    let mut child = Command::new(env!("CARGO_BIN_EXE_slime"))
        .args(["run"])
        .arg(&path)
        .args(["--no-record", "--backend", backend])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn slime");
    let start = Instant::now();
    let limit = if expect_finish {
        Duration::from_secs(8)
    } else {
        Duration::from_secs(5)
    };
    let mut timed_out = false;
    loop {
        if child.try_wait().expect("poll").is_some() {
            break;
        }
        if start.elapsed() >= limit {
            timed_out = true;
            let _ = child.kill();
            let _ = child.wait();
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let out = child.wait_with_output().expect("output");
    let _ = fs::remove_dir_all(&dir);
    Outcome {
        code: out.status.code(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        timed_out,
    }
}

fn pipeline_source(slots: u32) -> String {
    format!(
        r#"pub fn main() {{
    let c1: Chan<u64> = Chan.bounded(1usize)
    let c2: Chan<u64> = Chan.bounded(1usize)
    let n = AtomicU64.new(0u64)
    tasks(max: {slots}u32) {{
        spawn {{
            match c1.recv_wait(18446744073709551615u64) {{
                RecvWaitResult.Item(_) => {{ let _ = n.fetch_add(1u64) }},
                _ => {{}},
            }}
            let _ = c2.send(1u64)
        }}
        spawn {{
            match c2.recv_wait(18446744073709551615u64) {{
                RecvWaitResult.Item(_) => {{ let _ = n.fetch_add(2u64) }},
                _ => {{}},
            }}
        }}
        spawn {{
            let _ = c1.send(1u64)
            let _ = n.fetch_add(4u64)
        }}
    }}
    println(n.load())
}}
"#
    )
}

fn refill_source(slots: u32) -> String {
    format!(
        r#"pub fn main() {{
    let ch: Chan<u64> = Chan.bounded(1usize)
    let n = AtomicU64.new(0u64)
    tasks(max: {slots}u32) {{
        spawn {{
            match ch.recv_wait(18446744073709551615u64) {{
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

fn fan_in_source(slots: u32) -> String {
    let mut spawns = String::new();
    for value in 1u64..=5 {
        spawns.push_str(&format!(
            "        spawn {{ let _ = ch.send({value}u64) }}\n"
        ));
    }
    format!(
        r#"pub fn main() {{
    let ch: Chan<u64> = Chan.bounded(8usize)
    let n = AtomicU64.new(0u64)
    tasks(max: {slots}u32) {{
{spawns}        spawn {{
            for _ in 0u32..5u32 {{
                match ch.recv_wait(18446744073709551615u64) {{
                    RecvWaitResult.Item(v) => {{ let _ = n.fetch_add(v) }},
                    _ => {{}},
                }}
            }}
        }}
    }}
    println(n.load())
}}
"#
    )
}

fn all_receivers_source(slots: u32) -> String {
    let mut channels = String::new();
    let mut receivers = String::new();
    let mut sends = String::new();
    for i in 1u64..=5 {
        channels.push_str(&format!("    let c{i}: Chan<u64> = Chan.bounded(1usize)\n"));
        receivers.push_str(&format!(
            r#"        spawn {{
            match c{i}.recv_wait(18446744073709551615u64) {{
                RecvWaitResult.Item(_) => {{ let _ = n.fetch_add({i}u64) }},
                _ => {{}},
            }}
        }}
"#
        ));
        sends.push_str(&format!("            let _ = c{i}.send({i}u64)\n"));
    }
    format!(
        r#"pub fn main() {{
{channels}    let n = AtomicU64.new(0u64)
    tasks(max: {slots}u32) {{
{receivers}        spawn {{
{sends}        }}
    }}
    println(n.load())
}}
"#
    )
}

fn check_all_slots(name: &str, source: impl Fn(u32) -> String, finishes_from: u32, expected: &str) {
    for slots in 1u32..=6 {
        let source = source(slots);
        for backend in ["jit", "native"] {
            let expect_finish = slots >= finishes_from;
            let outcome = run_graph(&format!("{name}-{slots}"), &source, backend, expect_finish);
            assert!(
                !outcome.timed_out,
                "{name} slots={slots} {backend} hung: stdout={:?} stderr={:?}",
                outcome.stdout, outcome.stderr
            );
            if expect_finish {
                assert_eq!(
                    outcome.code,
                    Some(0),
                    "{name} slots={slots} {backend}: stdout={:?} stderr={:?}",
                    outcome.stdout,
                    outcome.stderr
                );
                assert_eq!(
                    outcome.stdout.lines().next(),
                    Some(expected),
                    "{name} slots={slots} {backend} stderr={:?}",
                    outcome.stderr
                );
            } else {
                assert_ne!(
                    outcome.code,
                    Some(0),
                    "{name} slots={slots} {backend} was expected to deadlock: stdout={:?}",
                    outcome.stdout
                );
                assert!(
                    outcome.stderr.contains("task") && outcome.stderr.contains("wait"),
                    "{name} slots={slots} {backend} missing deadlock report: {:?}",
                    outcome.stderr
                );
            }
        }
    }
}

#[test]
fn all_slot_counts_handle_pipeline_refill_fan_in_and_deadlock_graphs() {
    check_all_slots("pipeline", pipeline_source, 3, "7");
    check_all_slots("refill", refill_source, 2, "42");
    check_all_slots("fan-in", fan_in_source, 1, "15");
    check_all_slots("all-receivers", all_receivers_source, 6, "15");
}
