//! Exercise process teardown in a generated Rust bridge, including a worker
//! that exits the process and a host closure that never returns.
#![cfg(unix)]

use slime_interop::{bind_rust_crate_from_json, RustBindOptions};
use std::fs;
use std::process::Command;

const EMPTY_CRATE: &str = r#"{
    "format_version": 61, "root": 0, "crate_version": "1.0.0",
    "index": {"0": {"name": "bridge_test", "visibility": "public", "inner": {"module": {"items": []}}}},
    "paths": {}
}"#;

const HARNESS: &str = r#"
struct ThreadMarker;
impl Drop for ThreadMarker {
    fn drop(&mut self) { eprintln!("worker TLS released"); }
}
thread_local! { static MARKER: ThreadMarker = const { ThreadMarker }; }
fn main() {
    use std::time::Duration;
    let mode = std::env::args().nth(1).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let job_mode = mode.clone();
    submit_bounded(move || {
        MARKER.with(|_| ());
        tx.send(()).unwrap();
        match job_mode.as_str() {
            "busy" => loop { thread::park(); },
            "self" => std::process::exit(23),
            _ => {}
        }
    }).unwrap();
    rx.recv_timeout(Duration::from_secs(5)).unwrap();
    if mode == "self" { loop { thread::park(); } }
    if mode == "idle" {
        while scheduler().0.lock().unwrap().running != 0 { thread::yield_now(); }
    }
}
"#;

#[test]
fn shutdown_joins_idle_workers_without_waiting_for_host_code() {
    let dir = std::env::temp_dir().join(format!("slime bridge shutdown {}", std::process::id()));
    fs::create_dir_all(&dir).expect("create worker fixture");
    let bridge = bind_rust_crate_from_json(
        EMPTY_CRATE,
        &RustBindOptions {
            max_workers: 1,
            ..Default::default()
        },
    )
    .expect("emit bridge");
    let source = dir.join("main.rs");
    let binary = dir.join("bridge");
    fs::write(&source, bridge.shim_lib_rs + HARNESS).expect("write bridge harness");
    let build = Command::new("rustc")
        .arg("--edition=2021")
        .arg(source)
        .arg("-o")
        .arg(&binary)
        .output()
        .expect("compile bridge harness");
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    for (mode, expected) in [("idle", 0), ("busy", 0), ("self", 23)] {
        let mut child = Command::new(&binary)
            .arg(mode)
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("run bridge");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while child.try_wait().expect("poll bridge").is_none() {
            if std::time::Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("{mode} hung at bridge shutdown");
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let out = child.wait_with_output().expect("read bridge result");
        let log = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(expected), "{mode}: {log}");
        if mode == "idle" {
            assert_eq!(log.matches("worker TLS released").count(), 1);
        }
    }
    fs::remove_dir_all(dir).expect("clean up worker fixture");
}
