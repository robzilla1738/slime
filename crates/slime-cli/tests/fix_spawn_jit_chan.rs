//! Regression tests for `#231` bugs 2 & 3:
//! 1. Cranelift JIT propagates `caps_slot` into `tasks { spawn { ... } }` and `@on_cancel`
//!    without deadlocking on blocking `Net` ops (`accept` / `connect` / `read` / `write`).
//! 2. `Net` + `Chan.bounded` loopback roundtrip parity across `vm`, `jit`, and `native`.

use std::fs;
use std::process::Command;

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn temp_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "slime-fix-spawn-jit-chan-{name}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn spawn_net_listen_and_chan_three_backend_parity() {
    let dir = temp_dir("listen-chan");
    let src = r#"
pub fn main() -> i32 uses { Net, Clock } {
    let ch: Chan<u32> = Chan.bounded(1usize)
    let mut rc = 0
    let mut port_seen = 0u32
    tasks {
        spawn {
            match Net.tcp_listen(SockAddr.loopback(0u32)) {
                Ok(l) => {
                    let port = match l.local_addr() {
                        Ok(a) => a.port().to_u32(),
                        Err(_) => 0u32,
                    }
                    let _ = ch.try_send_owned(port)
                    let _ = l.close()
                },
                Err(e) => {
                    let code = if e == IoError.PermissionDenied { 99999u32 } else { 0u32 }
                    let _ = ch.try_send_owned(code)
                },
            }
        }
    }
    match ch.recv_state() {
        RecvState.Item(p) => {
            port_seen = p
            if p == 0u32 { rc = 10 }
        },
        _ => { rc = 11 },
    }
    if port_seen == 99999u32 {
        println("denied")
    } else if port_seen > 0u32 {
        println("ok")
    } else {
        println("bad")
    }
    rc
}
"#;
    let file = dir.join("main.slime");
    fs::write(&file, src).expect("write source");
    for backend in ["vm", "jit", "native"] {
        let out = Command::new(slime_bin())
            .args(["run"])
            .arg(&file)
            .args(["--no-record", "--grant-net", "loopback", "--backend", backend])
            .output()
            .expect("run slime");
        assert!(
            out.status.success(),
            "backend={backend} failed: status={:?} stdout={} stderr={}",
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).lines().next(),
            Some("ok"),
            "backend={backend} stdout={}",
            String::from_utf8_lossy(&out.stdout),
        );
    }

    // Without --grant-net loopback, Net inside spawn must fail with PermissionDenied (not MissingCapability).
    for backend in ["vm", "jit", "native"] {
        let denied = Command::new(slime_bin())
            .args(["run"])
            .arg(&file)
            .args(["--no-record", "--backend", backend])
            .output()
            .expect("run denied");
        assert!(
            denied.status.success(),
            "backend={backend} denied trapped instead of PermissionDenied: status={:?} stdout={} stderr={}",
            denied.status,
            String::from_utf8_lossy(&denied.stdout),
            String::from_utf8_lossy(&denied.stderr),
        );
        assert_eq!(
            String::from_utf8_lossy(&denied.stdout).lines().next(),
            Some("denied"),
            "backend={backend} stdout={}",
            String::from_utf8_lossy(&denied.stdout),
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn spawn_two_task_net_chan_roundtrip_jit_and_native() {
    let dir = temp_dir("roundtrip");
    let src = r#"
pub fn main() -> i32 uses { Net, Clock } {
    let dl = Clock.deadline_after_ns(3000000000u64)
    let ch: Chan<u32> = Chan.bounded(1usize)
    let ok_flag = AtomicU64.new(0u64)
    tasks {
        spawn {
            match Net.tcp_listen(SockAddr.loopback(0u32)) {
                Ok(l) => {
                    let port = match l.local_addr() {
                        Ok(a) => a.port().to_u32(),
                        Err(_) => 0u32,
                    }
                    let _ = ch.send_wait(port, dl)
                    match l.accept(dl) {
                        Ok((st, _peer)) => {
                            let mut buf = [0u8; 16]
                            match st.read(mut buf.as_mut_slice(), dl) {
                                Ok(n) => {
                                    let _ = st.write(buf[0usize..n], dl)
                                },
                                Err(_) => {},
                            }
                            let _ = st.shutdown_write()
                            let _ = st.close()
                        },
                        Err(_) => {},
                    }
                    let _ = l.close()
                },
                Err(_) => {
                    ch.close()
                },
            }
        }
        spawn {
            match ch.recv_wait(dl) {
                RecvWaitResult.Item(port) => {
                    match Net.tcp_connect(SockAddr.loopback(port), dl) {
                        Ok(cli) => {
                            let _ = cli.write("ping".as_bytes(), dl)
                            let _ = cli.shutdown_write()
                            let mut buf = [0u8; 16]
                            match cli.read(mut buf.as_mut_slice(), dl) {
                                Ok(n) => {
                                    if n == 4usize && buf[0] == 112u8 && buf[3] == 103u8 {
                                        ok_flag.store(1u64)
                                    }
                                },
                                Err(_) => {},
                            }
                            let _ = cli.close()
                        },
                        Err(_) => {},
                    }
                },
                _ => {},
            }
        }
    }
    if ok_flag.load() == 1u64 {
        println("ping")
        0
    } else {
        println("fail")
        1
    }
}
"#;
    let file = dir.join("main.slime");
    fs::write(&file, src).expect("write source");
    for backend in ["jit", "native"] {
        let out = Command::new(slime_bin())
            .args(["run"])
            .arg(&file)
            .args(["--no-record", "--grant-net", "loopback", "--backend", backend])
            .output()
            .expect("run slime");
        assert!(
            out.status.success(),
            "backend={backend} failed: status={:?} stdout={} stderr={}",
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).lines().next(),
            Some("ping"),
            "backend={backend} stdout={}",
            String::from_utf8_lossy(&out.stdout),
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn spawn_println_output_preserved_three_backend_parity() {
    let dir = temp_dir("stdout");
    let src = r#"
pub fn main() {
    println("before")
    let ch: Chan<u32> = Chan.bounded(1usize)
    tasks {
        spawn {
            let _ = ch.send(42u32)
            println("inside")
        }
    }
    match ch.recv() {
        Some(v) => println("after={v}"),
        None => println("after=none"),
    }
}
"#;
    let file = dir.join("main.slime");
    fs::write(&file, src).expect("write source");
    for backend in ["vm", "jit", "native"] {
        let out = Command::new(slime_bin())
            .args(["run"])
            .arg(&file)
            .args(["--no-record", "--backend", backend])
            .output()
            .expect("run slime");
        assert!(
            out.status.success(),
            "backend={backend} failed: status={:?} stdout={} stderr={}",
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "before\ninside\nafter=42\n",
            "backend={backend}",
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(all(unix, any(target_arch = "aarch64", target_arch = "x86_64")))]
#[test]
fn accept_and_read_progress_beyond_the_worker_count() {
    let dir = temp_dir("many-listeners");
    let src = r#"
fn listen(ports: Chan<u32>, deadline: u64) -> bool uses { Net } {
    let Ok(listener) = Net.tcp_listen(SockAddr.loopback(0u32)) else { return false }
    let mut ok = false
    if let Ok(addr) = listener.local_addr() {
        let _ = ports.send_wait(addr.port().to_u32(), deadline)
        match listener.accept(deadline) {
            Ok((server, _peer)) => {
                let mut bytes = [0u8; 1]
                if let Ok(1usize) = server.read(mut bytes.as_mut_slice(), deadline) {
                    ok = bytes[0] == 42u8
                }
                let _ = server.close()
            },
            Err(_) => {},
        }
    }
    let _ = listener.close()
    ok
}

pub fn main() -> i32 uses { Net, Clock } {
    let deadline = Clock.deadline_after_ns(10000000000u64)
    let ports: Chan<u32> = Chan.bounded(64usize)
    let completed = AtomicU64.new(0u64)
    tasks(max: 65u32) {
        for i in 0u32..65u32 {
            spawn {
                if i < 64u32 {
                    if listen(ports, deadline) {
                        let _ = completed.fetch_add(1u64)
                    }
                } else {
                    // No listener can finish before every sibling starts.
                    let mut addresses = [0u32; 64]
                    for j in 0usize..64usize {
                        if let RecvWaitResult.Item(port) = ports.recv_wait(deadline) {
                            addresses[j] = port
                        }
                    }
                    for port in addresses {
                        match Net.tcp_connect(SockAddr.loopback(port), deadline) {
                            Ok(client) => {
                                let _ = client.write("*".as_bytes(), deadline)
                                let _ = client.close()
                            },
                            Err(_) => {},
                        }
                    }
                }
            }
        }
    }
    println(completed.load())
    if completed.load() == 64u64 { 0 } else { 1 }
}
"#;
    let file = dir.join("main.slime");
    fs::write(&file, src).expect("write source");
    for backend in ["jit", "native"] {
        let out = Command::new(slime_bin())
            .arg("run")
            .arg(&file)
            .args(["--no-record", "--grant-net", "loopback", "--backend", backend])
            .output()
            .expect("run slime");
        assert!(
            out.status.success(),
            "backend={backend} stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout).lines().next(), Some("64"));
    }
    let _ = fs::remove_dir_all(&dir);
}
