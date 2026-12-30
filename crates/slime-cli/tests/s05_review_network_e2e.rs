//! Independent blind adversarial end-to-end tests for S05 (`std/http.slime` & `std/ws.slime`).

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn temp_dir(label: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "slime_s05_rev_{label}_{}_{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |t| t.as_nanos())
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir");
    d
}

fn write_pkg(dir: &Path, name: &str, main_src: &str) -> PathBuf {
    let pkg = dir.join(name);
    fs::create_dir_all(pkg.join("src")).expect("mkdir src");
    fs::write(
        pkg.join("slime.toml"),
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n"),
    )
    .expect("write slime.toml");
    fs::write(pkg.join("src/main.slime"), main_src).expect("write main.slime");
    pkg
}

fn run_native_with_grant(pkg: &Path, dir: &Path, name: &str, grant_net: &str) -> std::process::Output {
    let out_dir = dir.join("out");
    fs::create_dir_all(&out_dir).expect("mkdir out");
    let build = Command::new(slime_bin())
        .args(["build", "--target", "native", "--release", "-o"])
        .arg(&out_dir)
        .arg(pkg)
        .output()
        .expect("build client");
    assert!(
        build.status.success(),
        "build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    Command::new(out_dir.join(name))
        .env("SLIME_GRANT_NET", grant_net)
        .output()
        .expect("run native client")
}

fn pick_free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .expect("bind")
        .local_addr()
        .expect("addr")
        .port()
}

fn start_server(bin_path: &Path, port: u16) -> Child {
    let mut child = Command::new(bin_path)
        .env("PORT", port.to_string())
        .env("SLIME_GRANT_NET", format!("listen:127.0.0.1:{port}"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn server");
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return child;
        }
        if let Ok(Some(st)) = child.try_wait() {
            let out = child.wait_with_output().expect("wait");
            panic!(
                "server exited early ({st}): stdout={} stderr={}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
        }
        thread::sleep(Duration::from_millis(25));
    }
    let _ = child.kill();
    let _ = child.wait();
    panic!("server did not bind 127.0.0.1:{port} in time");
}

fn send_raw_and_read(port: u16, req: &[u8]) -> Vec<u8> {
    let mut s = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    s.set_read_timeout(Some(Duration::from_secs(3))).expect("timeout");
    s.write_all(req).expect("write");
    s.flush().expect("flush");
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    loop {
        match s.read(&mut tmp) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&buf[..pos]);
                    if head.starts_with("HTTP/1.1 100") && buf.len() == pos + 4 {
                        continue;
                    }
                    // Stop if we got a complete final status with Content-Length or error.
                    if let Some(cl_line) = head
                        .lines()
                        .find(|l| l.to_ascii_lowercase().starts_with("content-length:"))
                    {
                        if let Ok(cl) = cl_line.split(':').nth(1).unwrap_or("").trim().parse::<usize>() {
                            if buf.len() >= pos + 4 + cl {
                                break;
                            }
                        }
                    }
                }
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::TimedOut => break,
            Err(_) => break,
        }
    }
    buf
}

#[test]
fn adv_client_chunked_trailer_and_extension_and_head_te() {
    let dir = temp_dir("client");

    fn spawn_mock(label: &'static str, expected_path: &'static str, resp: &'static [u8]) -> (u16, thread::JoinHandle<()>) {
        let l = TcpListener::bind("127.0.0.1:0").expect("bind");
        let p = l.local_addr().expect("local_addr").port();
        let h = thread::spawn(move || {
            loop {
                let Ok((mut s, _)) = l.accept() else { break };
                let mut rbuf = [0u8; 4096];
                let Ok(n) = s.read(&mut rbuf) else { continue };
                let req = String::from_utf8_lossy(&rbuf[..n]);
                let first = req.lines().next().unwrap_or("");
                if !first.contains(expected_path) {
                    continue;
                }
                let wn = s.write_all(resp);
                let _ = s.flush();
                eprintln!("{label} port={p} first={first:?} wn={wn:?}");
                thread::sleep(Duration::from_secs(2));
                break;
            }
        });
        (p, h)
    }

    let (p1, t1) = spawn_mock(
        "MOCK1",
        " /t ",
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\nX-Checksum: abc\r\n\r\n",
    );
    let (p2, t2) = spawn_mock(
        "MOCK2",
        " /ext ",
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nworld\r\n0;fin=1\r\n\r\n",
    );
    let (p3, t3) = spawn_mock(
        "MOCK3",
        " /h ",
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: identity,chunked\r\n\r\n",
    );
    let (p4, t4) = spawn_mock(
        "MOCK4",
        " /big ",
        b"HTTP/1.1 200 OK\r\nContent-Length: 50000000\r\n\r\n",
    );

    let src = format!(
        r#"use std.http.{{get_bytes_with, head_with, default_client_options, HttpError}}

fn err_name(e: HttpError) -> str {{
    match e {{
        HttpError.InvalidUrl => "InvalidUrl",
        HttpError.Denied => "Denied",
        HttpError.DnsFailed => "DnsFailed",
        HttpError.ConnectFailed => "ConnectFailed",
        HttpError.Timeout => "Timeout",
        HttpError.HeaderLimit => "HeaderLimit",
        HttpError.BodyLimit => "BodyLimit",
        HttpError.Malformed => "Malformed",
        HttpError.TlsVerifyFailed => "TlsVerifyFailed",
        HttpError.IoError(_) => "IoError",
        _ => "Other",
    }}
}}

fn main() uses {{ Net, Http, Tls, Clock, Console }} {{
    let mut o1 = default_client_options(); o1.read_timeout_ms = 1200u64; o1.max_body_bytes = 1024u32
    match get_bytes_with("http://127.0.0.1:{p1}/t", o1) {{
        Ok(pg) => {{ let mut s = String.from("T1=OK len="); s.push_str(pg.body.len().to_string().as_str()); Console.eprintln(s.as_str()) }},
        Err(e) => {{ let mut s = String.from("T1=ERR:"); s.push_str(err_name(e)); Console.eprintln(s.as_str()) }},
    }}
    let mut o2 = default_client_options(); o2.read_timeout_ms = 1200u64; o2.max_body_bytes = 1024u32
    match get_bytes_with("http://127.0.0.1:{p2}/ext", o2) {{
        Ok(pg) => {{ let mut s = String.from("T2=OK len="); s.push_str(pg.body.len().to_string().as_str()); Console.eprintln(s.as_str()) }},
        Err(e) => {{ let mut s = String.from("T2=ERR:"); s.push_str(err_name(e)); Console.eprintln(s.as_str()) }},
    }}
    let mut o3 = default_client_options(); o3.read_timeout_ms = 1200u64; o3.max_body_bytes = 1024u32
    match head_with("http://127.0.0.1:{p3}/h", o3) {{
        Ok(pg) => {{ let mut s = String.from("T3=OK status="); s.push_str(pg.status.to_string().as_str()); Console.eprintln(s.as_str()) }},
        Err(e) => {{ let mut s = String.from("T3=ERR:"); s.push_str(err_name(e)); Console.eprintln(s.as_str()) }},
    }}
    let mut o4 = default_client_options(); o4.read_timeout_ms = 1200u64; o4.max_body_bytes = 1024u32
    match head_with("http://127.0.0.1:{p4}/big", o4) {{
        Ok(pg) => {{ let mut s = String.from("T4=OK cl="); s.push_str(pg.content_length.to_string().as_str()); s.push_str(" len="); s.push_str(pg.body.len().to_string().as_str()); Console.eprintln(s.as_str()) }},
        Err(e) => {{ let mut s = String.from("T4=ERR:"); s.push_str(err_name(e)); Console.eprintln(s.as_str()) }},
    }}
}}
"#
    );
    let pkg = write_pkg(&dir, "s05_rev_cli", &src);
    let grant = format!("connect:127.0.0.1:{p1},connect:127.0.0.1:{p2},connect:127.0.0.1:{p3},connect:127.0.0.1:{p4}");
    let out = run_native_with_grant(&pkg, &dir, "s05_rev_cli", &grant);
    let _ = t1.join();
    let _ = t2.join();
    let _ = t3.join();
    let _ = t4.join();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    println!("CLIENT STDOUT:\n{stdout}\nSTDERR:\n{stderr}");
    let _ = fs::remove_dir_all(&dir);
    assert!(out.status.success(), "client program failed: {stderr}");
    let mut fails = Vec::new();
    if !stderr.contains("T1=OK len=5") { fails.push("T1_chunked_trailer"); }
    if !stderr.contains("T2=OK len=5") { fails.push("T2_chunked_term_ext"); }
    if !stderr.contains("T3=OK status=200") { fails.push("T3_head_identity_comma_chunked"); }
    if !stderr.contains("T4=OK cl=50000000 len=0") { fails.push("T4_head_large_cl"); }
    assert!(fails.is_empty(), "client failures {fails:?}: stderr={stderr}");
}

#[test]
fn adv_server_chunked_trailer_nbsp_host_and_expect100_invalid_te() {
    let dir = temp_dir("server");
    let port = pick_free_port();
    let src = format!(
        r#"use std.http.{{serve, default_server_options, HttpHandler, HttpServerReq, HttpServerResp}}

struct Echo {{}}
impl HttpHandler for Echo {{
    fn handle(self, req: HttpServerReq) -> HttpServerResp {{
        let mut out: Vec<u8> = Vec.with_capacity(req.body.len())
        let mut i = 0usize
        while i < req.body.len() {{
            out.push(req.body[i])
            i = i + 1usize
        }}
        HttpServerResp {{
            status: 200u32,
            content_type: String.from("text/plain"),
            extra_headers: String.new(),
            body: out,
        }}
    }}
}}

fn main() uses {{ Net, Http, Clock, Process }} {{
    let mut opts = default_server_options()
    opts.read_timeout_ms = 1200u64
    opts.write_timeout_ms = 1200u64
    opts.max_body_bytes = 1024u32
    opts.keep_alive = false
    let _ = serve("127.0.0.1:{port}", opts, Echo {{}})
}}
"#
    );
    let pkg = write_pkg(&dir, "s05_rev_srv", &src);
    let out_dir = dir.join("out");
    let build = Command::new(slime_bin())
        .args(["build", "--target", "native", "--release", "-o"])
        .arg(&out_dir)
        .arg(&pkg)
        .output()
        .expect("build server");
    assert!(
        build.status.success(),
        "build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    let bin = out_dir.join("s05_rev_srv");
    let mut child = start_server(&bin, port);

    // 1. Valid chunked POST with trailer (must return 200 promptly, NOT timeout!).
    let t_r1 = Instant::now();
    let r1 = send_raw_and_read(
        port,
        b"POST /t HTTP/1.1\r\nHost: 127.0.0.1\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\nX-Check: 1\r\n\r\n",
    );
    let r1_ms = t_r1.elapsed().as_millis();
    let s1 = String::from_utf8_lossy(&r1);

    // 2. NBSP-only Host header (must return 400!).
    let r2 = send_raw_and_read(port, b"GET / HTTP/1.1\r\nHost: \xc2\xa0\r\n\r\n");
    let s2 = String::from_utf8_lossy(&r2);

    // 3. Expect: 100-continue with invalid Transfer-Encoding: gzip (must return 400, NOT 100 Continue!).
    let r3 = send_raw_and_read(
        port,
        b"POST /bad HTTP/1.1\r\nHost: 127.0.0.1\r\nTransfer-Encoding: gzip\r\nExpect: 100-continue\r\n\r\n",
    );
    let s3 = String::from_utf8_lossy(&r3);

    // 4. Expect: 100-continue with Content-Length > max_body_bytes (must return 413, NOT 100 Continue!).
    let r4 = send_raw_and_read(
        port,
        b"POST /big HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 5000\r\nExpect: 100-continue\r\n\r\n",
    );
    let s4 = String::from_utf8_lossy(&r4);

    // 5. Valid chunked POST with terminating chunk extension `0;fin=1\r\n\r\n` (must return 200 promptly!).
    let t_r5 = Instant::now();
    let r5 = send_raw_and_read(
        port,
        b"POST /ext HTTP/1.1\r\nHost: 127.0.0.1\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nworld\r\n0;fin=1\r\n\r\n",
    );
    let r5_ms = t_r5.elapsed().as_millis();
    let s5 = String::from_utf8_lossy(&r5);

    let _ = child.kill();
    let _ = child.wait();
    let _ = fs::remove_dir_all(&dir);

    println!("R1 ({r1_ms} ms)={s1:?}\nR2={s2:?}\nR3={s3:?}\nR4={s4:?}\nR5 ({r5_ms} ms)={s5:?}");
    let mut fails = Vec::new();
    if !(s1.starts_with("HTTP/1.1 200") && s1.ends_with("hello")) { fails.push("R1_chunked_trailer_post"); }
    if r1_ms >= 900 { fails.push("R1_chunked_trailer_hung_until_timeout"); }
    if !s2.starts_with("HTTP/1.1 400") { fails.push("R2_nbsp_only_host"); }
    if s3.contains("100 Continue") || !s3.starts_with("HTTP/1.1 400") { fails.push("R3_invalid_te_expect_100"); }
    if s4.contains("100 Continue") || !s4.starts_with("HTTP/1.1 413") { fails.push("R4_oversized_cl_expect_100"); }
    if !(s5.starts_with("HTTP/1.1 200") && s5.ends_with("world")) { fails.push("R5_chunked_term_ext_post"); }
    if r5_ms >= 900 { fails.push("R5_chunked_term_ext_hung_until_timeout"); }
    assert!(fails.is_empty(), "server failures {fails:?}:\nR1={s1:?}\nR2={s2:?}\nR3={s3:?}\nR4={s4:?}\nR5={s5:?}");
}
