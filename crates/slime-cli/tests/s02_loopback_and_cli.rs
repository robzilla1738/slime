//! End-to-end S02 CLI proofs across VM, JIT, and native:
//! - Audit reproductions (`refill.slime`, `forever.slime`, `control.slime`, `controlforever.slime`)
//! - Corrected two-task HTTP loopback programs (`07_web_page` and `39_http_loopback` patterns)
//! - Zero E0426 on VM for supported parked waits (while freestanding wasm32 keeps E0426).

use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates")
        .parent()
        .expect("repo root")
        .to_path_buf()
}

fn slime_run(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_slime"))
        .current_dir(repo_root())
        .args(args)
        .output()
        .expect("invoke slime")
}

#[test]
fn audit_repros_return_42_across_vm_jit_and_native() {
    for rel in [
        "docs/v0.1.0/evidence/0.0.10/control.slime",
        "docs/v0.1.0/evidence/0.0.10/refill.slime",
        "docs/v0.1.0/evidence/0.0.10/controlforever.slime",
        "docs/v0.1.0/evidence/0.0.10/forever.slime",
    ] {
        for backend in ["vm", "jit", "native"] {
            let out = slime_run(&["run", rel, "--no-record", "--backend", backend]);
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(
                out.status.success(),
                "{rel} failed on {backend}:\nstdout={stdout}\nstderr={stderr}"
            );
            assert_eq!(stdout, "42\n", "{rel} on {backend} stderr={stderr}");
            assert!(!stderr.contains("E0426"), "unexpected E0426 on {backend}: {stderr}");
        }
    }
}

#[test]
fn corrected_loopback_programs_match_across_vm_jit_and_native() {
    let dir = std::env::temp_dir().join(format!("slime-s02-loopback-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");

    let web_path = dir.join("web_page.slime");
    fs::write(
        &web_path,
        r#"fn html_page(title: str, heading: str) -> String {
    "<!doctype html><html><head><title>{title}</title></head><body><h1>{heading}</h1></body></html>"
}

pub fn main() uses { Net, Clock } {
    let deadline = Clock.now_ns() + 5000000000u64
    let ports: Chan<u32> = Chan.rendezvous()
    tasks {
        spawn {
            let body = html_page("Slime", "Hello, world!")
            match Net.tcp_listen(SockAddr.loopback(0u32)) {
                Ok(listener) => {
                    if let Ok(addr) = listener.local_addr() {
                        let _ = ports.send_wait(addr.port().to_u32(), deadline)
                        match listener.accept(deadline) {
                            Ok((mut stream, _peer)) => {
                                let mut req = [0u8; 256]
                                let _ = stream.read(mut req.as_mut_slice(), deadline)
                                let resp = "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {body.len()}\r\nConnection: close\r\n\r\n{body}"
                                let _ = stream.write(resp.as_bytes(), deadline)
                                let _ = stream.shutdown_write()
                                let _ = stream.close()
                            },
                            Err(_) => {},
                        }
                    }
                    let _ = listener.close()
                },
                Err(e) => {
                    let _ = ports.send_wait(0u32, deadline)
                    println("listen_err={e}")
                },
            }
        }
        spawn {
            if let RecvWaitResult.Item(port) = ports.recv_wait(deadline) {
                if port > 0u32 {
                    match Net.tcp_connect(SockAddr.loopback(port), deadline) {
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
                        },
                        Err(e) => println("connect_err={e}"),
                    }
                }
            }
        }
    }
}
"#,
    )
    .expect("write web_page");

    let http_path = dir.join("http_loopback.slime");
    fs::write(
        &http_path,
        r#"pub fn main() uses { Net, Clock } {
    let deadline = Clock.now_ns() + 5000000000u64
    let ports: Chan<u32> = Chan.rendezvous()
    tasks {
        spawn {
            match Net.tcp_listen(SockAddr.loopback(0u32)) {
                Ok(listener) => {
                    if let Ok(addr) = listener.local_addr() {
                        let _ = ports.send_wait(addr.port().to_u32(), deadline)
                        match listener.accept(deadline) {
                            Ok((mut srv, _peer)) => {
                                let mut req = [0u8; 256]
                                let _ = srv.read(mut req.as_mut_slice(), deadline)
                                let resp = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"ok\":true}"
                                let _ = srv.write(resp.as_bytes(), deadline)
                                let _ = srv.shutdown_write()
                                let _ = srv.close()
                            },
                            Err(_) => {},
                        }
                    }
                    let _ = listener.close()
                },
                Err(e) => {
                    let _ = ports.send_wait(0u32, deadline)
                    println("listen_err={e}")
                },
            }
        }
        spawn {
            if let RecvWaitResult.Item(port) = ports.recv_wait(deadline) {
                if port > 0u32 {
                    match Net.tcp_connect(SockAddr.loopback(port), deadline) {
                        Ok(mut cli) => {
                            let req = "GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
                            let _ = cli.write(req.as_bytes(), deadline)
                            let mut buf = [0u8; 512]
                            if let Ok(n) = cli.read(mut buf.as_mut_slice(), deadline) {
                                if let Ok(text) = str.from_utf8(buf[0usize..n]) {
                                    if let Some((_, body)) = text.split_once("\r\n\r\n") {
                                        println(body)
                                    }
                                }
                            }
                            let _ = cli.close()
                        },
                        Err(e) => println("connect_err={e}"),
                    }
                }
            }
        }
    }
}
"#,
    )
    .expect("write http_loopback");

    let cases = [
        (
            web_path.to_str().expect("utf8"),
            "<!doctype html><html><head><title>Slime</title></head><body><h1>Hello, world!</h1></body></html>\n",
        ),
        (http_path.to_str().expect("utf8"), "{\"ok\":true}\n"),
    ];
    for (path, expected) in cases {
        for backend in ["vm", "jit", "native"] {
            let out = slime_run(&[
                "run",
                path,
                "--no-record",
                "--grant-net",
                "loopback",
                "--backend",
                backend,
            ]);
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(
                out.status.success(),
                "{path} failed on {backend}:\nstdout={stdout}\nstderr={stderr}"
            );
            assert_eq!(stdout, expected, "{path} mismatch on {backend} stderr={stderr}");
        }
    }

    let _ = fs::remove_dir_all(&dir);
}
