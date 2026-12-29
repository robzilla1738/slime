//! R08 regression: a one-worker native pool must park Net.wait so sibling
//! tasks run, and a channel message must wake the parked wait promptly.

use std::fs;
use std::process::Command;
use std::time::{Duration, Instant};

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn temp_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("slime-r08-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn one_worker_net_wait_parks_for_channel_sibling() {
    let dir = temp_dir("one-worker-net-wait");
    let file = dir.join("main.slime");
    fs::write(
        &file,
        r#"
pub fn main() -> i32 uses { Net, Clock, Console } {
    let ch: Chan<u32> = Chan.bounded(2usize)
    let done = AtomicU64.new(0u64)
    let dl = Clock.deadline_after_ns(2000000000u64)
    tasks {
        spawn {
            let listener = match Net.tcp_listen(SockAddr.loopback(0u32)) {
                Ok(l) => l,
                Err(_) => { return },
            }
            let conns: Vec<TcpStream> = Vec.new()
            match Net.wait(listener, conns, ch, dl) {
                WaitEvent.Message(v) => {
                    if v == 7u32 { let _ = done.store(1u64) }
                },
                WaitEvent.Visitor(s) => { let _ = s.close() },
                WaitEvent.Ready(_) => {},
                WaitEvent.TimeUp => {},
            }
            for st in conns { let _ = st.close() }
            let _ = listener.close()
            ch.close()
        }
        spawn {
            match ch.send_wait(7u32, dl) {
                SendWaitResult.Ok => {},
                _ => {},
            }
        }
    }
    if done.load() == 1u64 {
        println("ok")
        0
    } else {
        println("bad")
        1
    }
}
"#,
    )
    .expect("write source");

    let out_dir = dir.join("out");
    let build = Command::new(slime_bin())
        .args(["build"])
        .arg(&file)
        .args(["--target", "native", "--release", "-o"])
        .arg(&out_dir)
        .output()
        .expect("build native slime");
    assert!(
        build.status.success(),
        "native build failed: stdout={} stderr={}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr),
    );
    let native = out_dir.join("main");
    let started = Instant::now();
    let out = Command::new(&native)
        .env("SLIME_GRANT_NET", "loopback")
        .env("SLIME_TASK_WORKERS", "1")
        .output()
        .expect("run native slime");
    let elapsed = started.elapsed();
    assert!(
        out.status.success(),
        "native run failed after {elapsed:?}: status={:?} stdout={} stderr={}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.lines().any(|line| line.trim() == "ok"),
        "expected ok from parked one-worker Net.wait, got stdout={stdout:?} stderr={}",
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(
        elapsed < Duration::from_millis(1500),
        "one-worker Net.wait did not wake promptly: {elapsed:?}"
    );

    let _ = fs::remove_dir_all(&dir);
}
