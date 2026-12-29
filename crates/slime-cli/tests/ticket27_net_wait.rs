//! Ticket 27 integration tests for `Net.wait` and `WaitEvent<T>`.

use std::fs;
use std::process::Command;

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn temp_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "slime-t27-{name}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn net_wait_all_variants_three_backend_parity() {
    let dir = temp_dir("parity");
    let src = r#"
pub fn main() -> i32 uses { Net, Clock } {
    let listener = match Net.tcp_listen(SockAddr.loopback(0u32)) {
        Ok(l) => l,
        Err(_) => { return 10 },
    }
    let local = match listener.local_addr() {
        Ok(a) => a,
        Err(_) => { let _ = listener.close(); return 11 },
    }
    let ch: Chan<i32> = Chan.bounded(8usize)
    let mut conns: Vec<TcpStream> = Vec.new()

    // 1. TimeUp when nothing is ready.
    let mut score = 0
    match Net.wait(listener, conns, ch, Clock.deadline_after_ns(5000000u64)) {
        WaitEvent.TimeUp => { score = score + 1 },
        WaitEvent.Visitor(s) => { let _ = s.close(); score = score + 100 },
        WaitEvent.Ready(_) => { score = score + 200 },
        WaitEvent.Message(_) => { score = score + 300 },
    }

    // 2. Message when channel has buffered items.
    let _ = ch.try_send_owned(42)
    let _ = ch.try_send_owned(99)
    match Net.wait(listener, conns, ch, Clock.deadline_after_ns(1000000000u64)) {
        WaitEvent.Message(v) => { if v == 42 { score = score + 10 } else { score = score + 400 } },
        WaitEvent.Visitor(s) => { let _ = s.close(); score = score + 500 },
        WaitEvent.Ready(_) => { score = score + 600 },
        WaitEvent.TimeUp => { score = score + 700 },
    }
    match ch.recv_state() {
        RecvState.Item(v) => { if v == 99 { score = score + 100 } },
        _ => {},
    }

    // 3. Visitor when a client connects.
    let client = match Net.tcp_connect(local, Clock.deadline_after_ns(1000000000u64)) {
        Ok(c) => c,
        Err(_) => {
            for s in conns { let _ = s.close() }
            ch.close()
            let _ = listener.close()
            return 12
        },
    }
    match Net.wait(listener, conns, ch, Clock.deadline_after_ns(1000000000u64)) {
        WaitEvent.Visitor(srv) => { conns.push(srv); score = score + 1000 },
        WaitEvent.Ready(_) => { score = score + 2000 },
        WaitEvent.Message(_) => { score = score + 3000 },
        WaitEvent.TimeUp => { score = score + 4000 },
    }

    // 4. Ready when the connected client sends bytes.
    let payload: [u8; 2] = [104u8, 105u8]
    match client.write(payload[0..2], Clock.deadline_after_ns(1000000000u64)) {
        Ok(2) => {},
        _ => {
            let _ = client.close()
            for s in conns { let _ = s.close() }
            ch.close()
            let _ = listener.close()
            return 13
        },
    }
    let mut buf: [u8; 16] = [0u8; 16]
    match Net.wait(listener, conns, ch, Clock.deadline_after_ns(1000000000u64)) {
        WaitEvent.Ready(which) => {
            if which.len() == 1usize && which[0] == 0usize {
                match conns[0].read(buf[0..16], 0u64) {
                    Ok(n) => {
                        if n == 2usize && buf[0] == 104u8 && buf[1] == 105u8 {
                            score = score + 10000
                        }
                    },
                    Err(_) => {},
                }
            }
        },
        WaitEvent.Visitor(s) => { let _ = s.close() },
        WaitEvent.Message(_) => {},
        WaitEvent.TimeUp => {},
    }

    // 5. Ready on peer EOF.
    let _ = client.close()
    match Net.wait(listener, conns, ch, Clock.deadline_after_ns(1000000000u64)) {
        WaitEvent.Ready(which) => {
            if which.len() == 1usize && which[0] == 0usize {
                match conns[0].read(buf[0..16], 0u64) {
                    Ok(0) => { score = score + 100000 },
                    _ => {},
                }
            }
        },
        WaitEvent.Visitor(s) => { let _ = s.close() },
        WaitEvent.Message(_) => {},
        WaitEvent.TimeUp => {},
    }

    for s in conns { let _ = s.close() }
    ch.close()
    let _ = listener.close()
    println(score)
    0
}
"#;
    let file = dir.join("parity.slime");
    fs::write(&file, src).expect("write parity.slime");

    // 3-backend parity: vm, jit, native.
    for backend in ["vm", "jit"] {
        let out = Command::new(slime_bin())
            .args(["run", file.to_str().expect("UTF-8 fixture path"), "--backend", backend, "--grant-net", "loopback"])
            .output()
            .expect("run slime");
        assert!(
            out.status.success(),
            "backend={backend} failed:\nstdout={}\nstderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.lines().any(|l| l.trim() == "111111"),
            "backend={backend} unexpected stdout={stdout:?}"
        );
    }

    let out_dir = dir.join("native_out");
    let build = Command::new(slime_bin())
        .args(["build", file.to_str().expect("UTF-8 fixture path"), "--target", "native", "--release", "-o", out_dir.to_str().expect("UTF-8 fixture path")])
        .output()
        .expect("build native");
    assert!(
        build.status.success(),
        "native build failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let bin = out_dir.join("parity");
    let run = Command::new(&bin)
        .env("SLIME_GRANT_NET", "loopback")
        .output()
        .expect("run native");
    assert!(
        run.status.success(),
        "native run failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(
        stdout.lines().any(|l| l.trim() == "111111"),
        "native unexpected stdout={stdout:?}"
    );

    // Default-deny without SLIME_GRANT_NET (native CLI prints main's return code `10`).
    let denied = Command::new(&bin)
        .env_remove("SLIME_GRANT_NET")
        .output()
        .expect("run native denied");
    let denied_stdout = String::from_utf8_lossy(&denied.stdout);
    assert!(
        denied.status.code() == Some(10) || denied_stdout.lines().any(|l| l.trim() == "10"),
        "expected tcp_listen denied (10) without grant, got status={:?} stdout={denied_stdout:?}",
        denied.status
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn net_wait_requires_cap_and_linearity() {
    let dir = temp_dir("checks");

    let no_cap = dir.join("no_cap.slime");
    fs::write(
        &no_cap,
        r#"
pub fn bad(l: TcpListener, cs: Vec<TcpStream>, ch: Chan<i32>) -> i32 uses { Clock } {
    match Net.wait(l, cs, ch, Clock.now_ns()) {
        WaitEvent.Visitor(s) => { let _ = s.close() },
        WaitEvent.Ready(_) => {},
        WaitEvent.Message(_) => {},
        WaitEvent.TimeUp => {},
    }
    0
}
"#,
    )
    .expect("write test fixture");
    let out = Command::new(slime_bin())
        .args(["check", no_cap.to_str().expect("UTF-8 fixture path")])
        .output()
        .expect("check no_cap");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "expected E0315 without uses {{ Net }}");
    assert!(stderr.contains("E0315"), "expected E0315, got:\n{stderr}");

    let leaked_ev = dir.join("leaked_ev.slime");
    fs::write(
        &leaked_ev,
        r#"
pub fn main() -> i32 uses { Net, Clock } {
    if let Ok(l) = Net.tcp_listen(SockAddr.loopback(0u32)) {
        let ch: Chan<i32> = Chan.bounded(1usize)
        let cs: Vec<TcpStream> = Vec.new()
        let ev = Net.wait(l, cs, ch, Clock.now_ns())
        let _ = ev
        for s in cs { let _ = s.close() }
        ch.close()
        let _ = l.close()
    }
    0
}
"#,
    )
    .expect("write test fixture");
    let out2 = Command::new(slime_bin())
        .args(["check", leaked_ev.to_str().expect("UTF-8 fixture path")])
        .output()
        .expect("check leaked_ev");
    let stderr2 = String::from_utf8_lossy(&out2.stderr);
    assert!(!out2.status.success(), "expected E_LINEAR_UNCONSUMED on WaitEvent");
    assert!(
        stderr2.contains("E_LINEAR_UNCONSUMED"),
        "expected E_LINEAR_UNCONSUMED, got:\n{stderr2}"
    );

    let _ = fs::remove_dir_all(&dir);
}
