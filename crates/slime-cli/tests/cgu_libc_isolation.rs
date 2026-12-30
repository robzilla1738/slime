//! Multi-unit native codegen must mangle promoted internal symbols so user
//! functions named after libc/POSIX symbols (such as `send`) cannot hijack
//! runtime calls across codegen units.
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Command, Stdio};

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

#[test]
fn cgu_promoted_internal_send_does_not_hijack_libc_send() {
    let dir = std::env::temp_dir().join(format!("slime-cgu-send-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let out = dir.join("out");
    fs::create_dir_all(&out).expect("create out dir");
    let src = dir.join("svc.slime");
    fs::write(
        &src,
        r#"
fn send(mut client: TcpStream, dl: u64) uses { Net, Http } {
    match Http.encode_response(201u32, "Created", "text/plain", "", "ok".as_bytes(), false) {
        Ok(raw) => {
            let bytes = raw.as_slice()
            let _ = client.write(bytes, dl)
        }
        Err(_) => {}
    }
}

pub fn main() -> i32 uses { Net, Clock, Http, Console } {
    match Net.tcp_listen(SockAddr.loopback(0u32)) {
        Ok(listener) => {
            match listener.local_addr() {
                Ok(addr) => {
                    println(addr.port())
                    match listener.accept(Clock.deadline_after_ns(5000000000u64)) {
                        Ok(pair) => {
                            let (socket, _peer) = pair
                            let mut client = socket
                            let dl = Clock.deadline_after_ns(3000000000u64)
                            let mut buf = [0u8; 256]
                            let _ = client.read(buf.as_slice(), dl)
                            send(mut client, dl)
                            let _ = client.shutdown_write()
                            let _ = client.close()
                        }
                        Err(_) => {
                            let _ = listener.close()
                            return 2i32
                        }
                    }
                }
                Err(_) => {
                    let _ = listener.close()
                    return 3i32
                }
            }
            let _ = listener.close()
            0i32
        }
        Err(_) => 4i32,
    }
}
"#,
    )
    .expect("write svc.slime");

    let build = Command::new(slime_bin())
        .args([
            "build",
            src.to_str().expect("utf8 src"),
            "--release",
            "--backend",
            "native",
            "--record-runtime",
            "--codegen-units",
            "2",
            "--out",
            out.to_str().expect("utf8 out"),
        ])
        .output()
        .expect("build svc");
    assert!(
        build.status.success(),
        "build failed:\n{}\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );

    let bin = out.join(format!("svc{}", std::env::consts::EXE_SUFFIX));
    let mut child = Command::new(&bin)
        .env("SLIME_GRANT_NET", "loopback")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn svc");

    let mut line = String::new();
    let stdout = child.stdout.take().expect("stdout");
    let mut reader = BufReader::new(stdout);
    reader.read_line(&mut line).expect("read port");
    let port: u16 = line.trim().parse().expect("parse port");

    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    stream
        .write_all(b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
        .expect("write request");
    let mut response = String::new();
    stream.read_to_string(&mut response).expect("read response");

    let status = child.wait().expect("wait svc");
    drop(reader);
    let _ = fs::remove_dir_all(&dir);
    assert!(status.success(), "server exited with {status:?}");
    assert!(response.starts_with("HTTP/1.1 201 Created\r\n"), "{response:?}");
    assert!(response.ends_with("\r\n\r\nok"), "{response:?}");
}
