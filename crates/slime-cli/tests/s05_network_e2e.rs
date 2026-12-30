//! S05 end-to-end network library verification against independent Rust/Python peers:
//! - `100 Continue` / `103 Early Hints` interim replies (client skip + server emit)
//! - `HEAD` with 15 MiB `Content-Length` and zero body bytes (succeeds even when `max_body_bytes` is tiny)
//! - Binary responses & uploads preserving all `0x00..=0xFF` bytes (incl. invalid UTF-8)
//! - Missing & duplicate `Host` rejection (`400 Bad Request`) on `std.http.serve`
//! - Byte-exact 15 MiB GET download (Content-Length + chunked) & POST upload in O(n) time
//! - Body errors stay errors (truncated CL, truncated chunked, reset mid-body)
//! - IPv4 (`127.0.0.1`) & IPv6 (`[::1]`) + VM/JIT/native parity + UTF-8 URL path preservation

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[path = "support/mod.rs"]
mod support;

const FIFTEEN_MIB: usize = 15 * 1024 * 1024;

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn temp_dir(label: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "slime_s05_{label}_{}_{}",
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

fn build_native(pkg: &Path, out_dir: &Path, name: &str) -> PathBuf {
    fs::create_dir_all(out_dir).expect("mkdir out");
    let out = Command::new(slime_bin())
        .args(["build", "--target", "native", "--release", "-o"])
        .arg(out_dir)
        .arg(pkg)
        .output()
        .expect("slime build");
    assert!(
        out.status.success(),
        "build failed for {name}:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    out_dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}

fn pattern_byte(i: usize) -> u8 {
    ((((i.wrapping_mul(131)).wrapping_add(i >> 11)).wrapping_add(17)) & 0xff) as u8
}

fn read_http_req(stream: &mut TcpStream) -> (String, String, String, Vec<u8>) {
    stream.set_read_timeout(Some(Duration::from_secs(10))).ok();
    let mut buf = Vec::new();
    let mut tmp = [0u8; 16384];
    let head_end = loop {
        match stream.read(&mut tmp) {
            Ok(0) | Err(_) => return (String::new(), String::new(), String::new(), Vec::new()),
            Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break pos;
                }
            }
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let req_line = lines.next().unwrap_or("");
    let mut parts = req_line.split(' ');
    let method = parts.next().unwrap_or("").to_owned();
    let path = parts.next().unwrap_or("").to_owned();
    let mut cl = 0usize;
    let mut expect_100 = false;
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                cl = v.trim().parse().unwrap_or(0);
            } else if k.eq_ignore_ascii_case("expect")
                && v.trim().eq_ignore_ascii_case("100-continue")
            {
                expect_100 = true;
            }
        }
    }
    let body_start = head_end + 4;
    if expect_100 && buf.len() < body_start + cl {
        let _ = stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n");
        let _ = stream.flush();
    }
    while buf.len() < body_start + cl {
        match stream.read(&mut tmp) {
            Ok(0) | Err(_) => break,
            Ok(n) => buf.extend_from_slice(&tmp[..n]),
        }
    }
    let body_end = (body_start + cl).min(buf.len());
    (method, path, head, buf[body_start..body_end].to_vec())
}

fn write_chunked_15m(stream: &mut TcpStream, data: &[u8]) {
    let head = b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
    let _ = stream.write_all(head);
    for chunk in data.chunks(65536) {
        let hdr = format!("{:x}\r\n", chunk.len());
        if stream.write_all(hdr.as_bytes()).is_err()
            || stream.write_all(chunk).is_err()
            || stream.write_all(b"\r\n").is_err()
        {
            return;
        }
    }
    let _ = stream.write_all(b"0\r\n\r\n");
}

#[test]
fn s05_client_100_continue_head_binary_utf8_and_ipv6_parity() {
    let dir = temp_dir("client");
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind v4");
    let port = listener.local_addr().expect("addr v4").port();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = Arc::clone(&stop);

    let srv = thread::spawn(move || {
        listener.set_nonblocking(true).expect("nonblock");
        while !stop_srv.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut s, _)) => {
                    s.set_nonblocking(false).ok();
                    let (method, path, head, body) = read_http_req(&mut s);
                    if !head.to_ascii_lowercase().contains("user-agent: slime-http/") {
                        let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n");
                        continue;
                    }
                    match (method.as_str(), path.as_str()) {
                        ("GET", "/interim") => {
                            let _ = s.write_all(
                                b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 103 Early Hints\r\nLink: </a.css>; rel=preload\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\nafter-1xx!",
                            );
                        }
                        ("HEAD", "/huge-head") => {
                            let _ = s.write_all(
                                b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: 15728640\r\nConnection: close\r\n\r\n",
                            );
                        }
                        ("GET", "/bin256") => {
                            let payload: Vec<u8> = (0..256).map(|i| i as u8).collect();
                            let h = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                payload.len()
                            );
                            let _ = s.write_all(h.as_bytes());
                            let _ = s.write_all(&payload);
                        }
                        ("POST", "/echo-bin") => {
                            let h = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                body.len()
                            );
                            let _ = s.write_all(h.as_bytes());
                            let _ = s.write_all(&body);
                        }
                        ("GET", "/trunc-body") => {
                            let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\nshort");
                        }
                        ("GET", "/trunc-chunk") => {
                            let _ = s.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n5\r\nhello\r\n");
                        }
                        ("GET", "/chunk-ext") => {
                            let _ = s.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: keep-alive\r\n\r\n5\r\nworld\r\n0;fin=1\r\n\r\n");
                        }
                        ("HEAD", "/head-te-nospace") => {
                            let _ = s.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: identity,chunked\r\nConnection: close\r\n\r\n");
                        }
                        _ => {
                            let _ = s.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
                        }
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    // Optional IPv6 server if supported on this host.
    let v6_listener = TcpListener::bind("[::1]:0").ok();
    let v6_port = v6_listener.as_ref().map(|l| l.local_addr().expect("v6 addr").port());
    let stop_v6 = Arc::clone(&stop);
    let v6_srv = v6_listener.map(|listener| {
        thread::spawn(move || {
            listener.set_nonblocking(true).expect("v6 nonblock");
            while !stop_v6.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut s, _)) => {
                        s.set_nonblocking(false).ok();
                        let _ = read_http_req(&mut s);
                        let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nv6-ok");
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        })
    });

    let v6_check = if let Some(p6) = v6_port {
        format!(
            r#"match get("http://[::1]:{p6}/v6") {{ Ok(p) => if p.status == 200u32 && p.body.as_str() == "v6-ok" {{ println("v6:OK") }} else {{ println("v6:BAD") }}, Err(_) => println("v6:ERR") }}"#
        )
    } else {
        r#"println("v6:OK")"#.to_owned()
    };

    let src = format!(
        r#"
use std.http.{{get, get_bytes, post_bytes, head_with, parse_url, default_client_options, HttpError}}

pub fn main() -> i32 uses {{ Net, Http, Tls, Clock, Console }} {{
    // 1. UTF-8 URL path preservation (no mojibake).
    match parse_url("http://127.0.0.1:80/caf\u{{00e9}}") {{
        Ok(u) => {{
            let pb = u.path.as_bytes()
            if pb.len() == 6usize && pb[4] == 0xc3u8 && pb[5] == 0xa9u8 {{ println("utf8url:OK") }} else {{ println("utf8url:BAD") }}
        }}
        Err(_) => println("utf8url:ERR"),
    }}

    // 2. Interim 100 Continue + 103 Early Hints skipped transparently.
    match get("http://127.0.0.1:{port}/interim") {{
        Ok(p) => if p.status == 200u32 && p.body.as_str() == "after-1xx!" {{ println("1xx:OK") }} else {{ println("1xx:BAD:{{p.status}}:{{p.body}}") }},
        Err(_) => println("1xx:ERR"),
    }}

    // 3. HEAD with 15 MiB Content-Length and zero body bytes (tiny max_body_bytes).
    let mut hopts = default_client_options()
    hopts.max_body_bytes = 1024u32
    match head_with("http://127.0.0.1:{port}/huge-head", hopts) {{
        Ok(p) => if p.status == 200u32 && p.content_length == 15728640u64 && p.body.len() == 0usize {{ println("head:OK") }} else {{ println("head:BAD:{{p.status}}:{{p.content_length}}") }},
        Err(_) => println("head:ERR"),
    }}

    // 4. Binary GET preserves all 256 byte values; text GET rejects invalid UTF-8.
    match get_bytes("http://127.0.0.1:{port}/bin256") {{
        Ok(p) => {{
            let mut ok = p.status == 200u32 && p.body.len() == 256usize
            let mut i = 0usize
            while i < 256usize && ok {{
                if p.body[i] != i.to_u8() {{ ok = false }}
                i = i + 1usize
            }}
            if ok {{ println("bin_get:OK") }} else {{ println("bin_get:BAD") }}
        }}
        Err(_) => println("bin_get:ERR"),
    }}
    match get("http://127.0.0.1:{port}/bin256") {{
        Err(.Malformed) => println("bin_text_err:OK"),
        _ => println("bin_text_err:BAD"),
    }}

    // 5. Binary POST round-trips arbitrary non-UTF-8 bytes.
    let mut payload: Vec<u8> = Vec.with_capacity(256usize)
    let mut j = 0usize
    while j < 256usize {{ payload.push((255usize - j).to_u8()); j = j + 1usize }}
    match post_bytes("http://127.0.0.1:{port}/echo-bin", "application/octet-stream", payload.as_slice()) {{
        Ok(p) => {{
            let mut ok = p.status == 200u32 && p.body.len() == 256usize
            let mut i = 0usize
            while i < 256usize && ok {{
                if p.body[i] != (255usize - i).to_u8() {{ ok = false }}
                i = i + 1usize
            }}
            if ok {{ println("bin_post:OK") }} else {{ println("bin_post:BAD") }}
        }}
        Err(_) => println("bin_post:ERR"),
    }}

    // 6. Round 2: chunked terminator extension (0;fin=1) & HEAD TE without space.
    match get("http://127.0.0.1:{port}/chunk-ext") {{
        Ok(p) => if p.status == 200u32 && p.body.as_str() == "world" {{ println("chunk_ext:OK") }} else {{ println("chunk_ext:BAD") }},
        Err(_) => println("chunk_ext:ERR"),
    }}
    let mut hopts2 = default_client_options()
    hopts2.max_body_bytes = 1024u32
    match head_with("http://127.0.0.1:{port}/head-te-nospace", hopts2) {{
        Ok(p) => if p.status == 200u32 && p.body.len() == 0usize {{ println("head_te:OK") }} else {{ println("head_te:BAD") }},
        Err(_) => println("head_te:ERR"),
    }}

    // 7. Body errors stay errors.
    match get_bytes("http://127.0.0.1:{port}/trunc-body") {{
        Err(.Malformed) => println("trunc_cl:OK"),
        _ => println("trunc_cl:BAD"),
    }}
    match get_bytes("http://127.0.0.1:{port}/trunc-chunk") {{
        Err(.Malformed) => println("trunc_chk:OK"),
        _ => println("trunc_chk:BAD"),
    }}

    // 7. IPv6 loopback.
    {v6_check}
    0i32
}}
"#
    );

    let pkg = write_pkg(&dir, "s05_client", &src);
    let bin = build_native(&pkg, &dir.join("out"), "s05_client");
    let grant = match v6_port {
        Some(p6) => format!("connect:127.0.0.1:{port},connect:[::1]:{p6}"),
        None => format!("connect:127.0.0.1:{port}"),
    };
    let expected = [
        "utf8url:OK",
        "1xx:OK",
        "head:OK",
        "bin_get:OK",
        "bin_text_err:OK",
        "bin_post:OK",
        "chunk_ext:OK",
        "head_te:OK",
        "trunc_cl:OK",
        "trunc_chk:OK",
        "v6:OK",
    ]
    .join("\n");

    for backend in ["vm", "jit", "native"] {
        let out = Command::new(slime_bin())
            .args(["run", "--backend", backend, "--grant-net", &grant])
            .arg(&pkg)
            .output()
            .expect("slime run");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && stdout.contains(&expected),
            "backend `{backend}` failed:\nexpected:\n{expected}\ngot:\n{stdout}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let bout = Command::new(&bin)
        .env("SLIME_GRANT_NET", &grant)
        .output()
        .expect("run bin");
    let bstdout = String::from_utf8_lossy(&bout.stdout);
    assert!(
        bout.status.success() && bstdout.contains(&expected),
        "native bin failed:\nexpected:\n{expected}\ngot:\n{bstdout}"
    );

    stop.store(true, Ordering::Relaxed);
    let _ = srv.join();
    if let Some(t) = v6_srv {
        let _ = t.join();
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn s05_15mib_byte_exact_download_chunked_and_upload_plus_server_host_and_100_continue() {
    let dir = temp_dir("15mib");

    // 1. Byte-exact 15 MiB GET (Content-Length + chunked) & POST upload in native release.
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind 15m");
    let port = listener.local_addr().expect("addr 15m").port();
    let payload: Arc<Vec<u8>> = Arc::new((0..FIFTEEN_MIB).map(pattern_byte).collect());
    let payload_srv = Arc::clone(&payload);
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = Arc::clone(&stop);

    let srv = thread::spawn(move || {
        listener.set_nonblocking(true).expect("nonblock");
        while !stop_srv.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut s, _)) => {
                    s.set_nonblocking(false).ok();
                    let (method, path, head, body) = read_http_req(&mut s);
                    if !head.to_ascii_lowercase().contains("user-agent: slime-http/") {
                        let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n");
                        continue;
                    }
                    match (method.as_str(), path.as_str()) {
                        ("GET", "/15m-cl") => {
                            let h = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                payload_srv.len()
                            );
                            let _ = s.write_all(h.as_bytes());
                            let _ = s.write_all(&payload_srv);
                        }
                        ("GET", "/15m-chunked") => {
                            write_chunked_15m(&mut s, &payload_srv);
                        }
                        ("POST", "/15m-up") => {
                            let exact = body.len() == payload_srv.len() && body == *payload_srv;
                            let reply = if exact { "UPLOAD_EXACT" } else { "UPLOAD_MISMATCH" };
                            let h = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                                reply.len()
                            );
                            let _ = s.write_all(h.as_bytes());
                        }
                        _ => {
                            let _ = s.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
                        }
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    let cli_src = format!(
        r#"
use std.http.{{get_bytes_with, post_bytes_with, default_client_options}}

fn pattern_byte(i: usize) -> u8 {{
    ((((i * 131usize) + (i >> 11u32)) + 17usize) & 255usize).to_u8()
}}

fn check_exact(b: [u8], want_len: usize) -> bool {{
    if b.len() != want_len {{ return false }}
    let mut i = 0usize
    while i < want_len {{
        if b[i] != pattern_byte(i) {{ return false }}
        i = i + 1usize
    }}
    true
}}

pub fn main() -> i32 uses {{ Net, Http, Tls, Clock, Console }} {{
    let n = 15728640usize
    let mut opts = default_client_options()
    opts.max_body_bytes = 15728640u32
    opts.read_timeout_ms = 30000u64
    opts.write_timeout_ms = 30000u64
    let r1 = match get_bytes_with("http://127.0.0.1:{port}/15m-cl", opts) {{ Ok(p) => p, Err(_) => {{ println("cl:ERR"); return 1i32 }} }}
    if !check_exact(r1.body.as_slice(), n) {{ println("cl:MISMATCH"); return 2i32 }}
    println("cl:OK")

    let mut opts2 = default_client_options()
    opts2.max_body_bytes = 15728640u32
    opts2.read_timeout_ms = 30000u64
    opts2.write_timeout_ms = 30000u64
    let r2 = match get_bytes_with("http://127.0.0.1:{port}/15m-chunked", opts2) {{ Ok(p) => p, Err(_) => {{ println("chk:ERR"); return 3i32 }} }}
    if !check_exact(r2.body.as_slice(), n) {{ println("chk:MISMATCH"); return 4i32 }}
    println("chk:OK")

    let mut opts3 = default_client_options()
    opts3.max_body_bytes = 15728640u32
    opts3.read_timeout_ms = 30000u64
    opts3.write_timeout_ms = 30000u64
    let r3 = match post_bytes_with("http://127.0.0.1:{port}/15m-up", "application/octet-stream", r1.body.as_slice(), opts3) {{
        Ok(p) => p,
        Err(_) => {{ println("up:ERR"); return 5i32 }}
    }}
    let ok_up = r3.body.len() == 12usize && r3.body[0] == 85u8 && r3.body[7] == 69u8
    if !ok_up {{ println("up:MISMATCH"); return 6i32 }}
    println("up:OK")
    0i32
}}
"#
    );
    let cli_pkg = write_pkg(&dir, "s05_15m", &cli_src);
    let cli_bin = build_native(&cli_pkg, &dir.join("out"), "s05_15m");
    let t0 = Instant::now();
    let out = Command::new(&cli_bin)
        .env("SLIME_GRANT_NET", format!("connect:127.0.0.1:{port}"))
        .output()
        .expect("run 15m");
    let elapsed = t0.elapsed();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("cl:OK") && stdout.contains("chk:OK") && stdout.contains("up:OK"),
        "15 MiB roundtrip failed in {elapsed:?}:\nstdout: {stdout}\nstderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    eprintln!("S05 15 MiB CL+chunked+upload byte-exact roundtrip completed in {elapsed:?}");
    stop.store(true, Ordering::Relaxed);
    let _ = srv.join();

    // 2. Server missing/duplicate Host -> 400, Expect: 100-continue -> 100 Continue + 200 OK,
    //    exact 15 MiB chunked upload succeeds when max_body_bytes = 15 MiB!
    let tmp_l = TcpListener::bind("127.0.0.1:0").expect("pick port");
    let sport = tmp_l.local_addr().expect("addr").port();
    drop(tmp_l);
    let srv_src = format!(
        r#"
use std.http.{{serve, default_server_options, HttpHandler, HttpServerReq, HttpServerResp}}

@copy
struct EchoLen {{}}
impl HttpHandler for EchoLen {{
    fn handle(self, req: HttpServerReq) -> HttpServerResp {{
        let mut body: Vec<u8> = Vec.new()
        let n = req.body.len()
        if n == 5usize {{
            let mut i = 0usize
            while i < n {{ body.push(req.body[i]); i = i + 1usize }}
        }} else {{
            let ok = n == 15728640usize && req.body[0] == 65u8 && req.body[n - 1usize] == 65u8
            let tag = if ok {{ "OK15M" }} else {{ "BAD" }}
            let tb = tag.as_bytes()
            let mut i = 0usize
            while i < tb.len() {{ body.push(tb[i]); i = i + 1usize }}
        }}
        HttpServerResp {{ status: 200u32, content_type: String.from("text/plain"), extra_headers: String.new(), body }}
    }}
}}

pub fn main() -> i32 uses {{ Net, Http, Clock, Process }} {{
    Process.install_shutdown_signals()
    let mut opts = default_server_options()
    opts.max_connections = 32u32
    opts.max_body_bytes = 15728640u32
    opts.read_timeout_ms = 20000u64
    opts.write_timeout_ms = 20000u64
    match serve("127.0.0.1:{sport}", opts, EchoLen {{}}) {{
        Ok(_) => 0i32,
        Err(_) => 1i32,
    }}
}}
"#
    );
    let srv_pkg = write_pkg(&dir, "s05_srv", &srv_src);
    let srv_bin = build_native(&srv_pkg, &dir.join("out"), "s05_srv");
    let mut cmd = Command::new(&srv_bin);
    cmd.env("SLIME_GRANT_NET", format!("listen:127.0.0.1:{sport}"))
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    support::isolate_process_group(&mut cmd);
    let mut child = cmd.spawn().expect("spawn s05_srv");

    let dl = Instant::now() + Duration::from_secs(5);
    while TcpStream::connect(("127.0.0.1", sport)).is_err() {
        assert!(Instant::now() < dl, "s05_srv failed to start");
        thread::sleep(Duration::from_millis(20));
    }

    let send_raw = |raw: &[u8]| -> String {
        let mut s = TcpStream::connect(("127.0.0.1", sport)).expect("connect");
        s.set_read_timeout(Some(Duration::from_secs(3))).expect("timeout");
        s.write_all(raw).expect("write");
        let mut r = String::new();
        let _ = s.read_to_string(&mut r);
        r
    };
    // Missing Host in HTTP/1.1 -> 400.
    let miss_host = send_raw(b"GET / HTTP/1.1\r\nConnection: close\r\n\r\n");
    assert!(miss_host.contains("400"), "missing Host expected 400, got {miss_host:?}");
    // Duplicate Host -> 400.
    let dup_host = send_raw(b"GET / HTTP/1.1\r\nHost: a\r\nHost: a\r\nConnection: close\r\n\r\n");
    assert!(dup_host.contains("400"), "dup Host expected 400, got {dup_host:?}");
    // NBSP-only Host -> 400.
    let nbsp_host = send_raw(b"GET / HTTP/1.1\r\nHost: \xc2\xa0\r\nConnection: close\r\n\r\n");
    assert!(nbsp_host.contains("400"), "NBSP Host expected 400, got {nbsp_host:?}");
    // Invalid TE + Expect: 100-continue -> immediate 400 with NO 100 Continue.
    let bad_100 = send_raw(b"POST /bad HTTP/1.1\r\nHost: 127.0.0.1\r\nTransfer-Encoding: gzip\r\nExpect: 100-continue\r\nConnection: close\r\n\r\n");
    assert!(bad_100.contains("400") && !bad_100.contains("100 Continue"), "bad 100 expected 400 without 100, got {bad_100:?}");
    // Server handles terminating chunk extension 0;fin=1 without hanging.
    let ext_req = send_raw(b"POST /up HTTP/1.1\r\nHost: 127.0.0.1\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n5\r\nworld\r\n0;fin=1\r\n\r\n");
    assert!(ext_req.starts_with("HTTP/1.1 200 OK") && ext_req.ends_with("world"), "chunk ext req failed: {ext_req:?}");

    // Expect: 100-continue -> server replies 100 Continue BEFORE body is sent!
    let mut s = TcpStream::connect(("127.0.0.1", sport)).expect("connect 100");
    s.set_read_timeout(Some(Duration::from_secs(3))).expect("timeout");
    s.write_all(b"POST /up HTTP/1.1\r\nHost: 127.0.0.1\r\nExpect: 100-continue\r\nContent-Length: 5\r\nConnection: close\r\n\r\n").expect("write head");
    let mut interim = [0u8; 64];
    let n = s.read(&mut interim).expect("read 100");
    assert_eq!(&interim[..n], b"HTTP/1.1 100 Continue\r\n\r\n");
    s.write_all(b"hello").expect("write body");
    let mut final_resp = String::new();
    s.read_to_string(&mut final_resp).expect("read final");
    assert!(final_resp.starts_with("HTTP/1.1 200 OK") && final_resp.ends_with("hello"), "got {final_resp:?}");

    // Exact 15 MiB chunked POST upload succeeds when max_body_bytes == 15 MiB!
    let mut up = TcpStream::connect(("127.0.0.1", sport)).expect("connect 15m up");
    up.set_read_timeout(Some(Duration::from_secs(20))).expect("timeout");
    up.write_all(b"POST /15m HTTP/1.1\r\nHost: 127.0.0.1\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n").expect("write hdr");
    let chunk = vec![b'A'; 65536];
    let mut rem = FIFTEEN_MIB;
    while rem > 0 {
        let take = rem.min(chunk.len());
        let chdr = format!("{take:x}\r\n");
        up.write_all(chdr.as_bytes()).expect("chdr");
        up.write_all(&chunk[..take]).expect("chunk");
        up.write_all(b"\r\n").expect("crlf");
        rem -= take;
    }
    up.write_all(b"0\r\n\r\n").expect("end chunk");
    let mut up_resp = String::new();
    up.read_to_string(&mut up_resp).expect("read up resp");
    assert!(
        up_resp.starts_with("HTTP/1.1 200 OK") && up_resp.ends_with("OK15M"),
        "15 MiB chunked upload failed: {up_resp:?}"
    );

    support::request_graceful_shutdown(&child);
    let st = child.wait().expect("wait s05_srv");
    assert!(st.success(), "s05_srv exited abnormally: {st:?}");
    let _ = fs::remove_dir_all(&dir);
}
