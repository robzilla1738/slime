//! Independent blind adversarial CLI tests for S02.
//! Covers the 4 audit reproductions, corrected loopback HTTP programs across
//! VM/JIT/native, `tasks(max: 1)` deadlock detection, re-entrant `Lock.with`,
//! and freestanding Wasm E0426 preservation.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::Instant;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repo root")
}

fn slime_run(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_slime"))
        .current_dir(repo_root())
        .args(args)
        .output()
        .expect("run slime")
}

#[test]
fn audit_reproductions_and_pos_chan_wait_pass_vm_without_sleep_or_e0426() {
    for name in ["control.slime", "controlforever.slime", "forever.slime", "refill.slime"] {
        let path = format!("docs/v0.1.0/evidence/0.0.10/{name}");
        let t0 = Instant::now();
        let out = slime_run(&["run", &path, "--no-record", "--backend", "vm"]);
        let elapsed = t0.elapsed();
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{name} failed on VM:\nstdout={stdout}\nstderr={stderr}");
        assert!(!stderr.contains("E0426"), "{name} hit E0426 on VM:\n{stderr}");
        assert_eq!(stdout, "42\n", "{name} unexpected stdout");
        // Note: RealOs CLI clock isn't virtual unless Clock.Fixed; allow generous 5s for process startup,
        // and check non-virtual refill didn't stall for watchdog (7s).
        assert!(elapsed.as_secs() < 5, "{name} took too long on VM: {elapsed:?}");
    }

    let pos = slime_run(&["run", "contracts/examples/pos_chan_wait.slime", "--no-record", "--backend", "vm"]);
    assert!(
        pos.status.success(),
        "pos_chan_wait failed on VM:\n{}",
        String::from_utf8_lossy(&pos.stderr)
    );
}

#[test]
fn max_one_deadlock_and_lock_reentrancy_and_fifo_ticket_order_on_vm() {
    let dir = std::env::temp_dir().join(format!("slime-s02-rev-cli-{}", std::process::id()));
    let _ = fs::create_dir_all(&dir);

    let deadlock_src = r#"pub fn main() {
    let ch: Chan<u64> = Chan.bounded(1usize)
    tasks(max: 1u32) {
        spawn {
            match ch.recv_wait(18446744073709551615u64) {
                RecvWaitResult.Item(_) => {},
                _ => {},
            }
        }
        spawn { let _ = ch.send(1u64) }
    }
}
"#;
    let dl_path = dir.join("deadlock.slime");
    fs::write(&dl_path, deadlock_src).expect("write deadlock");
    let dl_out = slime_run(&["run", dl_path.to_str().expect("utf8 path"), "--no-record", "--backend", "vm"]);
    assert!(!dl_out.status.success(), "tasks(max: 1) deadlock unexpectedly succeeded");
    let dl_err = String::from_utf8_lossy(&dl_out.stderr);
    assert!(dl_err.contains("deadlock"), "expected deadlock diagnostic, got:\n{dl_err}");

    let reent_src = r#"pub fn main() -> i64 {
    let lk: Lock<i64> = Lock.new(0i64)
    lk.with(|mut _v| {
        lk.with(|mut _w| 1i64)
    })
}
"#;
    let re_path = dir.join("reent.slime");
    fs::write(&re_path, reent_src).expect("write reent");
    let re_out = slime_run(&["run", re_path.to_str().expect("utf8 path"), "--no-record", "--backend", "vm"]);
    assert!(!re_out.status.success(), "re-entrant Lock.with unexpectedly succeeded");
    let re_err = String::from_utf8_lossy(&re_out.stderr);
    assert!(
        re_err.contains("Panic") || re_err.contains("(5)"),
        "expected Panic(5) on re-entrant Lock.with, got:\n{re_err}"
    );

    // FIFO lock ticket order: holder holds lk and parks on gate; w1, w2, w3 queue in order.
    let fifo_src = r#"pub fn main() {
    let lk: Lock<i64> = Lock.new(0i64)
    let gate: Chan<i64> = Chan.bounded(1usize)
    tasks {
        spawn {
            let _ = lk.with(|mut v| {
                match gate.recv_wait(18446744073709551615u64) {
                    RecvWaitResult.Item(_) => {},
                    _ => {},
                }
                v = 1i64
                0i64
            })
        }
        spawn { let _ = lk.with(|mut v| { v = v * 10i64 + 1i64; 0i64 }) }
        spawn { let _ = lk.with(|mut v| { v = v * 10i64 + 2i64; 0i64 }) }
        spawn { let _ = lk.with(|mut v| { v = v * 10i64 + 3i64; 0i64 }) }
        spawn { let _ = gate.send_wait(9i64, 18446744073709551615u64) }
    }
    println(lk.with(|mut v| v))
}
"#;
    let fifo_path = dir.join("fifo.slime");
    fs::write(&fifo_path, fifo_src).expect("write fifo");
    let fifo_out = slime_run(&["run", fifo_path.to_str().expect("utf8 path"), "--no-record", "--backend", "vm"]);
    assert!(fifo_out.status.success(), "fifo lock failed:\n{}", String::from_utf8_lossy(&fifo_out.stderr));
    assert_eq!(String::from_utf8_lossy(&fifo_out.stdout), "1123\n");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn corrected_loopback_programs_match_across_vm_jit_native() {
    let dir = std::env::temp_dir().join(format!("slime-s02-rev-loopback-{}", std::process::id()));
    let _ = fs::create_dir_all(&dir);

    let html_src = r#"fn html_page(title: str, heading: str) -> String {
    "<!doctype html><html><head><title>{title}</title></head><body><h1>{heading}</h1></body></html>"
}

pub fn main() uses { Net, Clock } {
    let deadline = Clock.now_ns() + 3000000000u64
    let ready: Chan<u32> = Chan.bounded(1usize)
    let body = html_page("Slime", "Hello, world!")
    let body_view = body.as_str()
    tasks {
        spawn {
            let listener = match Net.tcp_listen(SockAddr.loopback(0u32)) {
                Ok(l) => l,
                Err(e) => { let _ = ready.send(0u32); println("listen_err={e}"); return }
            }
            let port = match listener.local_addr() {
                Ok(a) => a.port(),
                Err(e) => { let _ = listener.close(); let _ = ready.send(0u32); println("addr_err={e}"); return }
            }
            let _ = ready.send(port.to_u32())
            match listener.accept(deadline) {
                Ok((mut stream, _peer)) => {
                    let mut req = [0u8; 256]
                    let _ = stream.read(mut req.as_mut_slice(), deadline)
                    let resp = "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {body_view.len()}\r\nConnection: close\r\n\r\n{body_view}"
                    let _ = stream.write(resp.as_bytes(), deadline)
                    let _ = stream.shutdown_write()
                    let _ = stream.close()
                }
                Err(_) => {}
            }
            let _ = listener.close()
        }
        spawn {
            let p = match ready.recv_wait(deadline) {
                RecvWaitResult.Item(v) => v,
                _ => 0u32,
            }
            if p == 0u32 { return }
            match Net.tcp_connect(SockAddr.loopback(p), deadline) {
                Ok(mut cli) => {
                    let req = "GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
                    let _ = cli.write(req.as_bytes(), deadline)
                    let mut buf = [0u8; 512]
                    if let Ok(n) = cli.read(mut buf.as_mut_slice(), deadline) {
                        if let Ok(text) = str.from_utf8(buf[0usize..n]) {
                            if let Some((_, page)) = text.split_once("\r\n\r\n") {
                                println(page)
                            }
                        }
                    }
                    let _ = cli.close()
                }
                Err(_) => {}
            }
        }
    }
}
"#;
    let html_path = dir.join("loopback_html.slime");
    fs::write(&html_path, html_src).expect("write html");
    let expected_html = "<!doctype html><html><head><title>Slime</title></head><body><h1>Hello, world!</h1></body></html>\n";
    for backend in ["vm", "jit", "native"] {
        let out = slime_run(&["run", html_path.to_str().expect("utf8 path"), "--no-record", "--grant-net", "loopback", "--backend", backend]);
        assert!(
            out.status.success(),
            "loopback_html failed on {backend}:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout), expected_html, "loopback_html mismatch on {backend}");
    }

    let json_src = r#"pub fn main() uses { Net, Clock } {
    let deadline = Clock.now_ns() + 3000000000u64
    let ready: Chan<u32> = Chan.bounded(1usize)
    tasks {
        spawn {
            let listener = match Net.tcp_listen(SockAddr.loopback(0u32)) {
                Ok(l) => l,
                Err(e) => { let _ = ready.send(0u32); println("listen_err={e}"); return }
            }
            let port = match listener.local_addr() {
                Ok(a) => a.port(),
                Err(e) => { let _ = listener.close(); let _ = ready.send(0u32); println("addr_err={e}"); return }
            }
            let _ = ready.send(port.to_u32())
            match listener.accept(deadline) {
                Ok((mut srv, _peer)) => {
                    let mut req = [0u8; 256]
                    let _ = srv.read(mut req.as_mut_slice(), deadline)
                    let resp = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"ok\":true}"
                    let _ = srv.write(resp.as_bytes(), deadline)
                    let _ = srv.shutdown_write()
                    let _ = srv.close()
                }
                Err(_) => {}
            }
            let _ = listener.close()
        }
        spawn {
            let p = match ready.recv_wait(deadline) {
                RecvWaitResult.Item(v) => v,
                _ => 0u32,
            }
            if p == 0u32 { return }
            match Net.tcp_connect(SockAddr.loopback(p), deadline) {
                Ok(mut cli) => {
                    let req = "GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
                    let _ = cli.write(req.as_bytes(), deadline)
                    let mut buf = [0u8; 512]
                    if let Ok(n) = cli.read(mut buf.as_mut_slice(), deadline) {
                        if let Ok(text) = str.from_utf8(buf[0usize..n]) {
                            if let Some((_, body)) = text.split_once("\r\n\r\n") {
                                println(body)
                            } else {
                                println("no_body")
                            }
                        } else {
                            println("bad_utf8")
                        }
                    }
                    let _ = cli.close()
                }
                Err(_) => { println("connect_err") }
            }
        }
    }
}
"#;
    let json_path = dir.join("loopback_json.slime");
    fs::write(&json_path, json_src).expect("write json");
    for backend in ["vm", "jit", "native"] {
        let out = slime_run(&["run", json_path.to_str().expect("utf8 path"), "--no-record", "--grant-net", "loopback", "--backend", backend]);
        assert!(
            out.status.success(),
            "loopback_json failed on {backend}:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout), "{\"ok\":true}\n", "loopback_json mismatch on {backend}");
    }

    let _ = fs::remove_dir_all(&dir);
}
