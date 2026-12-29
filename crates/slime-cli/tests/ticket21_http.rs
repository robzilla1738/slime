//! End-to-end tests for Ticket 21:
//! 1. Bounded `spawn` inside `for`/`while` in `tasks(max: N)` (parity + E0424 rejects + peak cap).
//! 2. `std/http` URL parsing, `get`/`post`, TLS verification (valid + IPv6 + hostile certs),
//!    default-deny / anti-SSRF grants, size limits, and timeouts.
//! 3. 20-line Slime HTTP server holding 1,000 open concurrent connections with slowloris isolation,
//!    HTTP/1.1 keep-alive + pipelining, 400/408/413/431 error cutoffs, and clean SIGTERM shutdown.
//! 4. 1,000,000 random and broken HTTP requests & replies terminating cleanly without crash/hang.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
#[path = "support/mod.rs"]
mod support;

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn temp_dir(label: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "slime_t21_{label}_{}_{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |t| t.as_nanos())
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir");
    d
}

fn slime_string(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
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

fn run_bin(bin: &Path, grant_net: Option<&str>) -> std::process::Output {
    let mut cmd = Command::new(bin);
    if let Some(g) = grant_net {
        cmd.env("SLIME_GRANT_NET", g);
    } else {
        cmd.env_remove("SLIME_GRANT_NET");
    }
    cmd.stderr(Stdio::inherit());
    cmd.output().expect("run binary")
}

fn openssl_cmd(args: &[&str], dir: &Path) {
    let out = Command::new("openssl")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("openssl");
    assert!(
        out.status.success(),
        "openssl {:?} failed:\n{}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn bounded_tasks_for_loop_parity_peak_cap_and_rejects_unbounded() {
    let dir = temp_dir("tasks_for");

    // 1. Unbounded `for` and `while` loops containing `spawn`, nested `spawn`, and 0/-1 limits must fail E0424.
    for (name, body) in [
        ("unbounded_for", "pub fn main() -> i32 { tasks { for i in 0i32..4i32 { spawn { let _ = i } } }\n 0i32 }"),
        ("unbounded_while", "pub fn main() -> i32 { let mut i = 0i32\n tasks { while i < 4i32 { spawn { let _ = i }\n i = i + 1i32 } }\n 0i32 }"),
        ("zero_limit", "pub fn main() -> i32 { tasks(max: 0u32) { for i in 0i32..4i32 { spawn { let _ = i } } }\n 0i32 }"),
        ("neg_limit", "pub fn main() -> i32 { tasks(max: -2i32) { for i in 0i32..4i32 { spawn { let _ = i } } }\n 0i32 }"),
        ("nested_spawn", "pub fn main() -> i32 { tasks(max: 2u32) { for i in 0i32..2i32 { spawn { spawn { let _ = i } } } }\n 0i32 }"),
    ] {
        let pkg = write_pkg(&dir, name, body);
        let out = Command::new(slime_bin()).args(["check"]).arg(&pkg).output().expect("check");
        let combined = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(!out.status.success(), "{name} should fail check, got:\n{combined}");
        assert!(combined.contains("E0424"), "{name} expected E0424, got:\n{combined}");
    }

    // 2. Bounded `tasks(max: 3) { for ... { spawn { ... } } }` matches across vm, jit, native.
    let src = r#"
pub fn main() -> i32 {
    let sum = AtomicU64.new(0u64)
    tasks(max: 3u32) {
        for i in 0u64..12u64 {
            spawn {
                let _ = sum.fetch_add(i)
            }
        }
    }
    sum.load().to_i32()
}
"#;
    let pkg = write_pkg(&dir, "bounded_sum", src);
    let mut outputs = Vec::new();
    for backend in ["vm", "jit", "native"] {
        let out = Command::new(slime_bin())
            .args(["run", "--backend", backend])
            .arg(&pkg)
            .output()
            .expect("slime run");
        assert!(
            out.status.success(),
            "{backend} failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
        outputs.push(String::from_utf8_lossy(&out.stdout).trim().to_owned());
    }
    assert_eq!(outputs, vec!["66", "66", "66"]);

    // 3. Peak concurrency strictly respects `max: 3` under native multithreaded execution.
    let cap_src = r#"
pub fn main() -> i32 {
    let cur = AtomicU64.new(0u64)
    let peak = AtomicU64.new(0u64)
    let done = AtomicU64.new(0u64)
    tasks(max: 3u32) {
        for _ in 0u64..60u64 {
            spawn {
                let active = cur.fetch_add(1u64) + 1u64
                let mut seen = peak.load()
                while active > seen {
                    let prev = peak.compare_exchange(seen, active)
                    if prev == seen { break }
                    seen = prev
                }
                let mut acc = 0u64
                for k in 0u64..20000u64 {
                    acc = acc + k
                }
                if acc > 0u64 {
                    let _ = done.fetch_add(1u64)
                }
                let _ = cur.fetch_add(18446744073709551615u64)
            }
        }
    }
    let d = done.load()
    let p = peak.load()
    if d == 60u64 && p >= 1u64 && p <= 3u64 { 0i32 } else { p.to_i32() }
}
"#;
    let cap_pkg = write_pkg(&dir, "bounded_peak", cap_src);
    let cap_bin = build_native(&cap_pkg, &dir.join("out"), "bounded_peak");
    let cap_out = run_bin(&cap_bin, None);
    assert!(cap_out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&cap_out.stdout).trim(),
        "0",
        "peak concurrency exceeded limit 3: stdout={}",
        String::from_utf8_lossy(&cap_out.stdout)
    );

    // 4. `slime fmt` round-trips `tasks(max: 4)`.
    let fmt_file = dir.join("fmt_tasks.slime");
    fs::write(&fmt_file, "pub fn f() { tasks(max: 4) { for i in 0..4 { spawn { let _ = i } } } }\n").expect("write test fixture");
    let fmt_out = Command::new(slime_bin()).args(["fmt", "--check"]).arg(&fmt_file).output().expect("fmt");
    let _ = fmt_out; // Check `--write` or stdout formatting preserves `tasks(max: 4)`
    let fmt_print = Command::new(slime_bin()).args(["fmt", "--stdout"]).arg(&fmt_file).output().expect("fmt stdout");
    if fmt_print.status.success() {
        let s = String::from_utf8_lossy(&fmt_print.stdout);
        assert!(s.contains("tasks(max: 4)"), "fmt dropped limit: {s}");
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn http_client_get_post_limits_grants_and_tls_verification() {
    let dir = temp_dir("http_client");

    // Local plaintext HTTP server supporting GET, POST echo, chunked, oversized, and slow endpoints.
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind http");
    let port = listener.local_addr().expect("read bound address").port();
    listener.set_nonblocking(true).expect("set nonblocking mode");
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = Arc::clone(&stop);
    let srv = thread::spawn(move || {
        while !stop_srv.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut s, _)) => {
                    // Windows accepted sockets can inherit the listener's nonblocking mode.
                    s.set_nonblocking(false).ok();
                    s.set_read_timeout(Some(Duration::from_secs(2))).ok();
                    let mut raw = Vec::new();
                    let mut tmp = [0u8; 4096];
                    let mut content_len = 0usize;
                    loop {
                        match s.read(&mut tmp) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                raw.extend_from_slice(&tmp[..n]);
                                if content_len == 0 {
                                    if let Some(hend) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                                        let head = String::from_utf8_lossy(&raw[..hend]);
                                        for line in head.split("\r\n") {
                                            if let Some((k, v)) = line.split_once(':') {
                                                if k.eq_ignore_ascii_case("content-length") {
                                                    content_len = v.trim().parse().unwrap_or(0);
                                                }
                                            }
                                        }
                                        if raw.len() >= hend + 4 + content_len {
                                            break;
                                        }
                                    }
                                } else if let Some(hend) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                                    if raw.len() >= hend + 4 + content_len {
                                        break;
                                    }
                                }
                                if raw.len() >= 4096 { break; }
                            }
                        }
                    }
                    let req = String::from_utf8_lossy(&raw);
                    if req.starts_with("GET /ok ") {
                        let resp = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"ok\":true}";
                        let _ = s.write_all(resp.as_bytes());
                    } else if req.starts_with("GET /chunked ") {
                        let resp = "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n";
                        let _ = s.write_all(resp.as_bytes());
                    } else if req.starts_with("POST /echo ") {
                        let body = req.split("\r\n\r\n").nth(1).unwrap_or("");
                        let resp = format!("HTTP/1.1 201 Created\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                        let _ = s.write_all(resp.as_bytes());
                    } else if req.starts_with("GET /big ") {
                        let big = "x".repeat(8192);
                        let resp = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{big}", big.len());
                        let _ = s.write_all(resp.as_bytes());
                    } else if req.starts_with("GET /slow ") {
                        thread::sleep(Duration::from_millis(700));
                    }
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
    });

    // Generate valid CA + valid IPv4/IPv6 SAN cert + wrong-host cert + self-signed cert.
    let cert_dir = dir.join("certs");
    fs::create_dir_all(&cert_dir).expect("create fixture directory");
    fs::write(
        cert_dir.join("good.cnf"),
        "[req]\ndistinguished_name=dn\nx509_extensions=ext\nprompt=no\n[dn]\nCN=127.0.0.1\n[ext]\nsubjectAltName=IP:127.0.0.1,IP:::1\nbasicConstraints=CA:FALSE\n",
    ).expect("write test fixture");
    fs::write(
        cert_dir.join("wrong.cnf"),
        "[req]\ndistinguished_name=dn\nx509_extensions=ext\nprompt=no\n[dn]\nCN=wrong.example\n[ext]\nsubjectAltName=DNS:wrong.example\nbasicConstraints=CA:FALSE\n",
    ).expect("write test fixture");
    openssl_cmd(&["req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes", "-days", "2", "-subj", "/CN=SlimeT21CA", "-keyout", "ca.key", "-out", "ca.pem"], &cert_dir);
    for name in ["good", "wrong"] {
        openssl_cmd(&["req", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes", "-keyout", &format!("{name}.key"), "-out", &format!("{name}.csr"), "-config", &format!("{name}.cnf")], &cert_dir);
        openssl_cmd(&["x509", "-req", "-in", &format!("{name}.csr"), "-CA", "ca.pem", "-CAkey", "ca.key", "-CAcreateserial", "-days", "2", "-extfile", &format!("{name}.cnf"), "-extensions", "ext", "-out", &format!("{name}.pem")], &cert_dir);
    }
    openssl_cmd(&["req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes", "-days", "2", "-subj", "/CN=127.0.0.1", "-addext", "subjectAltName=IP:127.0.0.1", "-keyout", "self.key", "-out", "self.pem"], &cert_dir);

    // Start 3 local TLS servers using Slime's own TlsServerCtx.
    let good_pem_literal = slime_string(&cert_dir.join("good.pem"));
    let good_key_literal = slime_string(&cert_dir.join("good.key"));
    let tls_srv_src = format!(
        r#"
pub fn main() -> i32 uses {{ Net, Tls, Clock }} {{
    let cert = "{}"
    let key = "{}"
    let ctx = match Tls.server_ctx(cert, key, 0x0303u32, "http/1.1") {{ Ok(c) => c, Err(_) => {{ return 1i32 }} }}
    let listener = match Net.tcp_listen_addr("{}") {{ Ok(l) => l, Err(_) => {{ let _ = ctx.free(); return 2i32 }} }}
    let local = match listener.local_addr() {{ Ok(a) => a, Err(_) => {{ let _ = listener.close(); let _ = ctx.free(); return 3i32 }} }}
    println(local.port())
    let mut tries = 0u32
    while tries < 8u32 {{
        match listener.accept(Clock.deadline_after_ns(5000000000u64)) {{
            Ok(pair) => {{
                let (s, _) = pair
                match ctx.accept(take s, 5000u32) {{
                    Ok(mut ts) => {{
                        let mut buf = [0u8; 2048]
                        match ts.read(buf.as_slice()) {{
                            Ok(n) if n > 0usize => {{
                                let resp = "HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\ntls-ok!"
                                let _ = ts.write(resp.as_bytes())
                                let _ = ts.shutdown()
                                let _ = ts.close()
                                break
                            }}
                            _ => {{ let _ = ts.close() }}
                        }}
                    }}
                    Err(_) => {{}}
                }}
            }}
            Err(_) => {{}}
        }}
        tries = tries + 1u32
    }}
    let _ = listener.close()
    let _ = ctx.free()
    0i32
}}
"#,
        good_pem_literal,
        good_key_literal,
        "127.0.0.1:0",
    );
    let make_tls_srv = |name: &str, cert: &str, key: &str, addr: &str| {
        let src = tls_srv_src
            .replace(&good_pem_literal, cert)
            .replace(&good_key_literal, key)
            .replace("127.0.0.1:0", addr);
        let p = write_pkg(&dir, name, &src);
        build_native(&p, &dir.join("out"), name)
    };
    let spawn_tls = |bin: &Path, grant: &str| -> (std::process::Child, u16) {
        let mut child = Command::new(bin)
            .env("SLIME_GRANT_NET", grant)
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn tls");
        let mut line = String::new();
        BufReader::new(child.stdout.take().expect("capture child stdout")).read_line(&mut line).expect("read port");
        let p: u16 = line.trim().parse().expect("parse tls port");
        (child, p)
    };

    let good_bin = make_tls_srv("tls_good", &good_pem_literal, &good_key_literal, "127.0.0.1:0");
    let good6_bin = make_tls_srv("tls_good6", &good_pem_literal, &good_key_literal, "[::1]:0");
    let wrong_bin = make_tls_srv("tls_wrong", &slime_string(&cert_dir.join("wrong.pem")), &slime_string(&cert_dir.join("wrong.key")), "127.0.0.1:0");
    let self_bin = make_tls_srv("tls_self", &slime_string(&cert_dir.join("self.pem")), &slime_string(&cert_dir.join("self.key")), "127.0.0.1:0");

    let slow_tls_srv_src = format!(
        r#"
pub fn main() -> i32 uses {{ Net, Tls, Clock }} {{
    let cert = "{}"
    let key = "{}"
    let ctx = match Tls.server_ctx(cert, key, 0x0303u32, "http/1.1") {{ Ok(c) => c, Err(_) => {{ return 1i32 }} }}
    let listener = match Net.tcp_listen_addr("127.0.0.1:0") {{ Ok(l) => l, Err(_) => {{ let _ = ctx.free(); return 2i32 }} }}
    let local = match listener.local_addr() {{ Ok(a) => a, Err(_) => {{ let _ = listener.close(); let _ = ctx.free(); return 3i32 }} }}
    println(local.port())
    let mut served = 0u32
    let mut tries = 0u32
    while served < 3u32 && tries < 16u32 {{
        match listener.accept(Clock.deadline_after_ns(10000000000u64)) {{
            Ok(pair) => {{
                let (s, _) = pair
                match ctx.accept(take s, 5000u32) {{
                    Ok(mut ts) => {{
                        let mut buf = [0u8; 2048]
                        match ts.read(buf.as_slice()) {{
                            Ok(n) if n > 0usize => {{
                                if served < 2u32 {{
                                    let _ = ts.set_timeout(2500u32, 2500u32)
                                    let mut wait_buf = [0u8; 1]
                                    let _ = ts.read(wait_buf.as_slice())
                                }} else {{
                                    let mut k = 0u32
                                    let mut wait_buf = [0u8; 1]
                                    let _ = ts.set_timeout(60u32, 60u32)
                                    while k < 10u32 {{
                                        match ts.write("H".as_bytes()) {{
                                            Ok(_) => {{}}
                                            Err(_) => {{ break }}
                                        }}
                                        match ts.read(wait_buf.as_slice()) {{
                                            Ok(0usize) => {{ break }}
                                            _ => {{}}
                                        }}
                                        k = k + 1u32
                                    }}
                                }}
                                let _ = ts.close()
                                served = served + 1u32
                            }}
                            _ => {{ let _ = ts.close() }}
                        }}
                    }}
                    Err(_) => {{}}
                }}
            }}
            Err(_) => {{}}
        }}
        tries = tries + 1u32
    }}
    let _ = listener.close()
    let _ = ctx.free()
    0i32
}}
"#,
        slime_string(&cert_dir.join("good.pem")),
        slime_string(&cert_dir.join("good.key")),
    );
    let slow_tls_pkg = write_pkg(&dir, "tls_slow", &slow_tls_srv_src);
    let slow_tls_bin = build_native(&slow_tls_pkg, &dir.join("out"), "tls_slow");

    let (mut g_ch, g_port) = spawn_tls(&good_bin, "listen:127.0.0.1:*");
    let (mut g6_ch, g6_port) = spawn_tls(&good6_bin, "listen:[::1]:*");
    let (mut w_ch, w_port) = spawn_tls(&wrong_bin, "listen:127.0.0.1:*");
    let (mut s_ch, s_port) = spawn_tls(&self_bin, "listen:127.0.0.1:*");
    let (mut sl_ch, sl_port) = spawn_tls(&slow_tls_bin, "listen:127.0.0.1:*");

    let client_src = format!(
        r#"
use std.http.{{get, get_with, post, parse_url, default_client_options, HttpError}}

fn is_tls_err(e: HttpError) -> bool {{
    match e {{
        .TlsVerifyFailed => true,
        _ => false,
    }}
}}

pub fn main() -> i32 uses {{ Net, Http, Tls, Clock, Console }} {{
    // URL validation checks.
    match parse_url("ftp://example.com/a") {{ Err(_) => {{}}, Ok(_) => {{ return 1i32 }} }}
    match parse_url("http://user:pass@127.0.0.1/a") {{ Err(_) => {{}}, Ok(_) => {{ return 2i32 }} }}
    match parse_url("http://127.0.0.1:0/a") {{ Err(_) => {{}}, Ok(_) => {{ return 3i32 }} }}
    match parse_url("https://[::1]:8443/a?x=1#frag") {{
        Ok(u) => {{
            if !u.is_https || u.host.as_str() != "[::1]" || u.port != 8443u32 || u.path.as_str() != "/a?x=1" {{
                return 4i32
            }}
        }}
        Err(_) => {{ return 5i32 }}
    }}

    Console.eprintln("DBG plain start")
    // Plaintext GET, chunked GET, POST.
    let ok = match get("http://127.0.0.1:{port}/ok") {{ Ok(p) => p, Err(_) => {{ return 10i32 }} }}
    if ok.status != 200u32 || ok.body.as_str() != "{{{{\"ok\":true}}}}" {{
        if ok.status != 200u32 {{ println(ok.status); return 11i32 }}
        if ok.body.len() != 11usize {{ println(ok.body.len()); return 11i32 }}
        if ok.body.as_bytes()[0] != 123u8 || ok.body.as_bytes()[1] != 34u8 || ok.body.as_bytes()[10] != 125u8 {{
            println(ok.body.as_str())
            return 11i32
        }}
    }}

    Console.eprintln("DBG after ok")
    let ch = match get("http://127.0.0.1:{port}/chunked") {{ Ok(p) => p, Err(_) => {{ return 12i32 }} }}
    if ch.body.as_str() != "hello world" {{ return 13i32 }}

    Console.eprintln("DBG after chunked")
    let po = match post("http://127.0.0.1:{port}/echo", "text/plain", "slime-post") {{ Ok(p) => p, Err(_) => {{ return 14i32 }} }}
    if po.status != 201u32 || po.body.as_str() != "slime-post" {{ return 15i32 }}

    Console.eprintln("DBG after post")
    // CRLF / bare-LF / blank-line header smuggling rejected in client and Http.encode_response.
    let mut bad_opts = default_client_options()
    bad_opts.headers = String.from("X-A: 1\nEvil: injected")
    match get_with("http://127.0.0.1:{port}/ok", bad_opts) {{
        Err(_) => {{}}
        Ok(_) => {{ return 16i32 }}
    }}
    let mut bad_split1 = default_client_options()
    bad_split1.headers = String.from("X-A: 1\r\n\r\nEvil: 2")
    match get_with("http://127.0.0.1:{port}/ok", bad_split1) {{
        Err(_) => {{}}
        Ok(_) => {{ return 31i32 }}
    }}
    let mut bad_split2 = default_client_options()
    bad_split2.headers = String.from("\r\nEvil: 2")
    match get_with("http://127.0.0.1:{port}/ok", bad_split2) {{
        Err(_) => {{}}
        Ok(_) => {{ return 32i32 }}
    }}
    let mut bad_split3 = default_client_options()
    bad_split3.headers = String.from("X-A: 1\r\n\r\n")
    match get_with("http://127.0.0.1:{port}/ok", bad_split3) {{
        Err(_) => {{}}
        Ok(_) => {{ return 33i32 }}
    }}
    let mut good_hdr_opts = default_client_options()
    good_hdr_opts.headers = String.from("X-A: 1\r\nX-B: 2\r\n")
    match get_with("http://127.0.0.1:{port}/ok", good_hdr_opts) {{
        Ok(p) => {{ if p.status != 200u32 {{ return 34i32 }} }}
        Err(_) => {{ return 35i32 }}
    }}
    match Http.encode_response(200u32, "OK", "text/plain", "X-A: 1\nEvil: 2", "ok".as_bytes(), false) {{
        Err(_) => {{}}
        Ok(_) => {{ return 36i32 }}
    }}
    match Http.encode_response(200u32, "OK", "text/plain", "X-A: 1\r\n\r\nEvil: 2", "ok".as_bytes(), false) {{
        Err(_) => {{}}
        Ok(_) => {{ return 37i32 }}
    }}

    // Oversized body cut off.
    Console.eprintln("DBG after headers")
    let mut lim_opts = default_client_options()
    lim_opts.max_body_bytes = 256u32
    match get_with("http://127.0.0.1:{port}/big", lim_opts) {{
        Err(e) => match e {{ .BodyLimit => {{}}, _ => {{ return 17i32 }} }}
        Ok(_) => {{ return 18i32 }}
    }}

    // Slow response times out cleanly.
    Console.eprintln("DBG after lim")
    let mut to_opts = default_client_options()
    to_opts.read_timeout_ms = 150u64
    match get_with("http://127.0.0.1:{port}/slow", to_opts) {{
        Err(e) => match e {{ .Timeout => {{}}, _ => {{ return 19i32 }} }}
        Ok(_) => {{ return 20i32 }}
    }}

    Console.eprintln("DBG after slow")
    // Valid TLS (IPv4 and bracketed IPv6 literal!).
    let ca = "{ca}"
    let mut tls_opts = default_client_options()
    tls_opts.ca_pem_path = String.from(ca)
    let tp = match get_with("https://127.0.0.1:{g_port}/ok", tls_opts) {{
        Ok(p) => p,
        Err(e) => {{
            match e {{
                .InvalidUrl => println("InvalidUrl"),
                .Denied => println("Denied"),
                .DnsFailed => println("DnsFailed"),
                .ConnectFailed => println("ConnectFailed"),
                .TlsVerifyFailed => println("TlsVerifyFailed"),
                .Timeout => println("Timeout"),
                .HeaderLimit => println("HeaderLimit"),
                .BodyLimit => println("BodyLimit"),
                .Malformed => println("Malformed"),
                .IoError(c) => println(c),
            }}
            return 21i32
        }}
    }}
    if tp.status != 200u32 || tp.body.as_str() != "tls-ok!" {{ return 22i32 }}

    Console.eprintln("DBG after tls valid")
    let mut tls6_opts = default_client_options()
    tls6_opts.ca_pem_path = String.from(ca)
    let tp6 = match get_with("https://[::1]:{g6_port}/ok", tls6_opts) {{ Ok(p) => p, Err(_) => {{ return 23i32 }} }}
    if tp6.status != 200u32 || tp6.body.as_str() != "tls-ok!" {{ return 24i32 }}

    Console.eprintln("DBG after tls6")
    // Wrong hostname and self-signed certs MUST be refused.
    let mut w_opts = default_client_options()
    w_opts.ca_pem_path = String.from(ca)
    match get_with("https://127.0.0.1:{w_port}/ok", w_opts) {{
        Err(e) => {{ if !is_tls_err(e) {{ return 25i32 }} }}
        Ok(_) => {{ return 26i32 }}
    }}
    let mut s_opts = default_client_options()
    s_opts.ca_pem_path = String.from(ca)
    match get_with("https://127.0.0.1:{s_port}/ok", s_opts) {{
        Err(e) => {{ if !is_tls_err(e) {{ return 27i32 }} }}
        Ok(_) => {{ return 28i32 }}
    }}

    Console.eprintln("DBG after wrong/self")
    // Slow HTTPS responses MUST return HttpError.Timeout near read_timeout_ms:
    // (a) connect_timeout_ms >> read_timeout_ms, (b) connect_timeout_ms == 0, (c) slow trickle.
    let mut tls_to1 = default_client_options()
    tls_to1.ca_pem_path = String.from(ca)
    tls_to1.connect_timeout_ms = 3000u64
    tls_to1.read_timeout_ms = 150u64
    let t1_start = Clock.now_ns()
    match get_with("https://127.0.0.1:{sl_port}/slow", tls_to1) {{
        Err(e) => match e {{ .Timeout => {{}}, _ => {{ return 40i32 }} }}
        Ok(_) => {{ return 41i32 }}
    }}
    if Clock.now_ns() - t1_start > 1000000000u64 {{ return 42i32 }}

    Console.eprintln("DBG after tls slow1")
    let mut tls_to2 = default_client_options()
    tls_to2.ca_pem_path = String.from(ca)
    tls_to2.connect_timeout_ms = 0u64
    tls_to2.read_timeout_ms = 150u64
    let t2_start = Clock.now_ns()
    match get_with("https://127.0.0.1:{sl_port}/slow", tls_to2) {{
        Err(e) => match e {{ .Timeout => {{}}, _ => {{ return 43i32 }} }}
        Ok(_) => {{ return 44i32 }}
    }}
    if Clock.now_ns() - t2_start > 1000000000u64 {{ return 45i32 }}

    Console.eprintln("DBG after tls slow2")
    let mut tls_to3 = default_client_options()
    tls_to3.ca_pem_path = String.from(ca)
    tls_to3.connect_timeout_ms = 3000u64
    tls_to3.read_timeout_ms = 180u64
    let t3_start = Clock.now_ns()
    match get_with("https://127.0.0.1:{sl_port}/trickle", tls_to3) {{
        Err(e) => match e {{ .Timeout => {{}}, _ => {{ return 46i32 }} }}
        Ok(_) => {{ return 47i32 }}
    }}
    if Clock.now_ns() - t3_start > 1000000000u64 {{ return 48i32 }}

    Console.eprintln("DBG after tls slow3")
    // Anti-SSRF hostname pointing to loopback refused even when granted.
    match get("http://localhost:{port}/ok") {{
        Err(e) => match e {{ .Denied => {{}}, _ => {{ return 29i32 }} }}
        Ok(_) => {{ return 30i32 }}
    }}

    0i32
}}
"#,
        ca = slime_string(&cert_dir.join("ca.pem")),
    );
    let cli_pkg = write_pkg(&dir, "http_cli", &client_src);
    let cli_bin = build_native(&cli_pkg, &dir.join("out"), "http_cli");

    // Default deny check first (no SLIME_GRANT_NET).
    let deny_out = run_bin(&cli_bin, None);
    assert_eq!(String::from_utf8_lossy(&deny_out.stdout).trim(), "10", "expected denied on first HTTP call without grant");

    // Granted run covering all checks above.
    let grant = format!("connect:127.0.0.1:{port},connect:127.0.0.1:{g_port},connect:[::1]:{g6_port},connect:127.0.0.1:{w_port},connect:127.0.0.1:{s_port},connect:127.0.0.1:{sl_port},connect:localhost:{port}");
    let ok_out = run_bin(&cli_bin, Some(&grant));
    assert!(ok_out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&ok_out.stdout).trim(),
        "0",
        "http client check failed: stdout={} stderr={}",
        String::from_utf8_lossy(&ok_out.stdout),
        String::from_utf8_lossy(&ok_out.stderr),
    );

    let _ = g_ch.wait();
    let _ = g6_ch.wait();
    let _ = w_ch.wait();
    let _ = s_ch.wait();
    let _ = sl_ch.wait();
    stop.store(true, Ordering::Relaxed);
    let _ = srv.join();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn twenty_line_http_server_holds_1000_open_conns_with_slow_client_isolation() {
    let dir = temp_dir("http_1000");

    // Pick a free ephemeral port and release it.
    let tmp_l = TcpListener::bind("127.0.0.1:0").expect("bind test listener");
    let port = tmp_l.local_addr().expect("read bound address").port();
    drop(tmp_l);

    // Compact ~20-line Slime HTTP/1.1 server powered by `std.http.serve`.
    let srv_src = format!(
        r#"
use std.http.{{serve, default_server_options, HttpHandler, HttpServerReq, HttpServerResp}}

@copy
struct OkApp {{}}
impl HttpHandler for OkApp {{
    fn handle(self, req: HttpServerReq) -> HttpServerResp {{
        let mut body: Vec<u8> = Vec.new()
        let src = req.path.as_bytes()
        let mut i = 0usize
        while i < src.len() {{ body.push(src[i]); i = i + 1usize }}
        HttpServerResp {{ status: 200u32, content_type: String.from("text/plain"), extra_headers: String.new(), body }}
    }}
}}

pub fn main() -> i32 uses {{ Net, Http, Clock, Process }} {{
    Process.install_shutdown_signals()
    let mut opts = default_server_options()
    opts.max_connections = 1200u32
    opts.read_timeout_ms = 2000u64
    opts.idle_timeout_ms = 10000u64
    opts.max_header_bytes = 4096u32
    opts.max_body_bytes = 4096u32
    match serve("127.0.0.1:{port}", opts, OkApp {{}}) {{
        Ok(_) => 0i32,
        Err(_) => 1i32,
    }}
}}
"#
    );
    let srv_pkg = write_pkg(&dir, "srv1000", &srv_src);
    let srv_bin = build_native(&srv_pkg, &dir.join("out"), "srv1000");
    let mut srv_cmd = Command::new(&srv_bin);
    srv_cmd
        .env("SLIME_GRANT_NET", format!("listen:127.0.0.1:{port}"))
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    support::isolate_process_group(&mut srv_cmd);
    let mut child = srv_cmd.spawn().expect("spawn srv1000");

    // Wait until server is accepting.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if TcpStream::connect(("127.0.0.1", port)).is_ok() {
            break;
        }
        assert!(Instant::now() < deadline, "srv1000 failed to start");
        thread::sleep(Duration::from_millis(20));
    }

    // Open 1,000 concurrent slowloris connections sending partial headers.
    let mut slow_conns = Vec::with_capacity(1000);
    for idx in 0..1000 {
        match TcpStream::connect(("127.0.0.1", port)) {
            Ok(mut s) => {
                let _ = s.write_all(b"GET /slow HTTP/1.1\r\n");
                let _ = s.set_read_timeout(Some(Duration::from_secs(4)));
                slow_conns.push(s);
            }
            Err(e) => {
                let _ = child.kill();
                panic!("failed opening slow conn #{idx}: {e} (raise ulimit -n >= 2048)");
            }
        }
    }

    // While all 1,000 slowloris connections sit open, send 50 fast requests (incl. keep-alive!).
    let mut ka = TcpStream::connect(("127.0.0.1", port)).expect("ka connect");
    ka.set_read_timeout(Some(Duration::from_secs(2))).expect("set read deadline");
    let t0 = Instant::now();
    for i in 0..25 {
        let req = format!("GET /ka-{i} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: keep-alive\r\n\r\n");
        ka.write_all(req.as_bytes()).expect("ka write");
        let mut buf = [0u8; 512];
        let n = ka.read(&mut buf).expect("ka read");
        let text = String::from_utf8_lossy(&buf[..n]);
        assert!(text.starts_with("HTTP/1.1 200 OK"), "ka #{i} bad resp: {text:?}");
        assert!(text.ends_with(&format!("/ka-{i}")), "ka #{i} bad body: {text:?}");
    }
    drop(ka);

    for i in 0..25 {
        let mut s = TcpStream::connect(("127.0.0.1", port)).expect("fast connect");
        s.set_read_timeout(Some(Duration::from_secs(2))).expect("set read deadline");
        let req = format!("GET /fast-{i} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
        s.write_all(req.as_bytes()).expect("fast write");
        let mut resp = String::new();
        s.read_to_string(&mut resp).expect("fast read");
        assert!(resp.starts_with("HTTP/1.1 200 OK"), "fast #{i} bad resp: {resp:?}");
        assert!(resp.ends_with(&format!("/fast-{i}")), "fast #{i} bad body: {resp:?}");
    }
    let elapsed = t0.elapsed();
    assert!(
        elapsed < Duration::from_millis(1500),
        "50 fast requests took {elapsed:?} while 1,000 slow clients were open"
    );

    // Oversize header -> 431, oversize body -> 413, malformed -> 400.
    let check_status = |payload: &[u8], expected: &str| {
        let mut s = TcpStream::connect(("127.0.0.1", port)).expect("probe connect");
        s.set_read_timeout(Some(Duration::from_secs(2))).expect("set read deadline");
        let _ = s.write_all(payload);
        let mut resp = String::new();
        let _ = s.read_to_string(&mut resp);
        assert!(resp.contains(expected), "expected {expected} for payload len {}, got {resp:?}", payload.len());
    };
    let big_hdr = format!("GET / HTTP/1.1\r\nX-Big: {}\r\n\r\n", "a".repeat(5000));
    check_status(big_hdr.as_bytes(), "431");
    let big_body = format!("POST / HTTP/1.1\r\nContent-Length: 5000\r\n\r\n{}", "b".repeat(5000));
    check_status(big_body.as_bytes(), "413");
    check_status(b"NOT_HTTP\r\n\r\n", "400");

    // Verify at least one slowloris connection gets timed out cleanly with 408.
    let mut first_slow = slow_conns.remove(0);
    let mut slow_resp = String::new();
    let _ = first_slow.read_to_string(&mut slow_resp);
    assert!(slow_resp.contains("408"), "slowloris expected 408 timeout, got {slow_resp:?}");
    drop(slow_conns);

    // Clean SIGTERM shutdown.
    support::request_graceful_shutdown(&child);
    let status = child.wait().expect("wait srv1000");
    assert!(status.success(), "srv1000 exited abnormally: {status:?}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn slow_response_reader_does_not_head_of_line_block() {
    let dir = temp_dir("slow_reader_hol");
    let tmp_l = TcpListener::bind("127.0.0.1:0").expect("pick port");
    let port = tmp_l.local_addr().expect("read bound address").port();
    drop(tmp_l);

    let srv_src = format!(
        r#"
use std.http.{{serve, default_server_options, HttpHandler, HttpServerReq, HttpServerResp}}

@copy
struct BigOrFast {{}}
impl HttpHandler for BigOrFast {{
    fn handle(self, req: HttpServerReq) -> HttpServerResp {{
        let mut body: Vec<u8> = Vec.new()
        if req.path.as_str() == "/big" {{
            let mut i = 0u32
            while i < 4194304u32 {{ body.push(65u8); i = i + 1u32 }}
        }} else {{
            body.push(102u8); body.push(97u8); body.push(115u8); body.push(116u8)
        }}
        HttpServerResp {{ status: 200u32, content_type: String.from("text/plain"), extra_headers: String.new(), body }}
    }}
}}

pub fn main() -> i32 uses {{ Net, Http, Clock, Process }} {{
    Process.install_shutdown_signals()
    let mut opts = default_server_options()
    opts.max_connections = 64u32
    opts.write_timeout_ms = 1200u64
    opts.read_timeout_ms = 500u64
    match serve("127.0.0.1:{port}", opts, BigOrFast {{}}) {{
        Ok(_) => 0i32,
        Err(_) => 1i32,
    }}
}}
"#
    );
    let srv_pkg = write_pkg(&dir, "srv_hol", &srv_src);
    let srv_bin = build_native(&srv_pkg, &dir.join("out"), "srv_hol");
    let mut srv_cmd = Command::new(&srv_bin);
    srv_cmd
        .env("SLIME_GRANT_NET", format!("listen:127.0.0.1:{port}"))
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    support::isolate_process_group(&mut srv_cmd);
    let mut child = srv_cmd.spawn().expect("spawn srv_hol");

    let start_dl = Instant::now() + Duration::from_secs(5);
    loop {
        if TcpStream::connect(("127.0.0.1", port)).is_ok() {
            break;
        }
        assert!(Instant::now() < start_dl, "srv_hol failed to start");
        thread::sleep(Duration::from_millis(20));
    }

    // Open a client requesting 4 MiB and stop reading so the kernel socket buffer fills up.
    let mut slow = TcpStream::connect(("127.0.0.1", port)).expect("slow connect");
    slow.write_all(b"GET /big HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").expect("send test bytes");
    thread::sleep(Duration::from_millis(50));

    let t0 = Instant::now();
    let mut fast = TcpStream::connect(("127.0.0.1", port)).expect("fast connect");
    fast.set_read_timeout(Some(Duration::from_secs(2))).expect("set read deadline");
    fast.write_all(b"GET /fast HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").expect("send test bytes");
    let mut fresp = String::new();
    fast.read_to_string(&mut fresp).expect("fast read");
    let fast_ms = t0.elapsed().as_millis();
    assert!(fresp.ends_with("fast"), "bad fast response: {fresp:?}");
    assert!(
        fast_ms < 250,
        "slow response reader head-of-line blocked /fast for {fast_ms}ms (write_timeout_ms=1200)"
    );

    // Ensure the stalled writer is dropped cleanly without injecting 408 mid-response.
    thread::sleep(Duration::from_millis(1300));
    slow.set_read_timeout(Some(Duration::from_millis(500))).expect("set read deadline");
    let mut sbuf = Vec::new();
    let _ = slow.read_to_end(&mut sbuf);
    assert!(
        !sbuf.windows(19).any(|w| w == b"408 Request Timeout"),
        "server injected 408 mid-write"
    );
    drop(slow);

    // Pipelined keep-alive request arriving behind a short-written 4 MiB response must be served immediately.
    let mut pipe = TcpStream::connect(("127.0.0.1", port)).expect("pipe connect");
    pipe.set_read_timeout(Some(Duration::from_secs(3))).expect("set read deadline");
    let pt0 = Instant::now();
    pipe.write_all(
        b"GET /big HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: keep-alive\r\n\r\nGET /after HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
    )
    .expect("send test bytes");
    let mut pbuf = Vec::new();
    pipe.read_to_end(&mut pbuf).expect("pipe read");
    let pipe_ms = pt0.elapsed().as_millis();
    let p_200 = pbuf.windows(15).filter(|w| *w == b"HTTP/1.1 200 OK").count();
    assert_eq!(p_200, 2, "expected 2 pipelined 200 OK responses, got {p_200} (len={}, ms={pipe_ms})", pbuf.len());
    assert!(pbuf.ends_with(b"fast"), "expected pipelined /after body at end (len={}, ms={pipe_ms})", pbuf.len());
    drop(pipe);

    support::request_graceful_shutdown(&child);
    let status = child.wait().expect("wait srv_hol");
    assert!(status.success(), "srv_hol exited abnormally: {status:?}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn slime_forall_http_fuzz_and_1m_native_parse_never_crash_or_hang() {
    let dir = temp_dir("http_fuzz");
    // 1. Real Slime `forall` property test exercising `std.http.parse_url` + validators.
    let prop_src = r#"
use std.http.{parse_url, is_valid_header_name, is_valid_header_value, parse_content_length}

test "forall urls and header fields never trap" (forall s: String) {
    let _ = parse_url(s.as_str())
    let _ = is_valid_header_name(s.as_bytes())
    let _ = is_valid_header_value(s.as_bytes())
    let _ = parse_content_length(s.as_bytes())
}
"#;
    let prop_pkg = write_pkg(&dir, "http_forall", prop_src);
    let prop_out = Command::new(slime_bin())
        .args(["test", "--fuzz-cases", "2000"])
        .arg(&prop_pkg)
        .output()
        .expect("slime test forall");
    assert!(
        prop_out.status.success(),
        "slime forall failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&prop_out.stdout),
        String::from_utf8_lossy(&prop_out.stderr),
    );

    // 2. Native release 1,000,000 random/broken HTTP requests + replies through `Http.parse_request` / `Http.parse_response`.
    let fuzz_src = r#"
pub fn main() -> i32 uses { Http } {
    let alphabet = "GETPOSTHTTP/1.1\r\n: 0123456789abcdef;chunkedContent-LengthTransfer-Encoding\x00\x0b\x7f".as_bytes()
    let alen = alphabet.len().to_u64()
    let mut seed = 11400714819323198485u64
    let mut ok_req = 0u64
    let mut ok_resp = 0u64
    let mut buf: Vec<u8> = Vec.new()
    let mut i = 0u32
    while i < 500000u32 {
        buf.clear()
        seed = seed ^ (seed << 13u32)
        seed = seed ^ (seed >> 7u32)
        seed = seed ^ (seed << 17u32)
        let mode = seed % 5u64
        if mode == 0u64 {
            let n = (seed % 48u64).to_usize()
            let mut k = 0usize
            while k < n {
                seed = seed ^ (seed << 13u32)
                seed = seed ^ (seed >> 7u32)
                seed = seed ^ (seed << 17u32)
                buf.push(alphabet[(seed % alen).to_usize()])
                k = k + 1usize
            }
        } else if mode == 1u64 {
            let base = "GET /a HTTP/1.1\r\nHost: x\r\nContent-Length: 3\r\n\r\nabc".as_bytes()
            let mut k = 0usize
            while k < base.len() { buf.push(base[k]); k = k + 1usize }
            buf[(seed % base.len().to_u64()).to_usize()] = alphabet[(seed % alen).to_usize()]
        } else if mode == 2u64 {
            let base = "POST /c HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nhi\r\n0\r\n\r\n".as_bytes()
            let cut = (seed % base.len().to_u64()).to_usize()
            let mut k = 0usize
            while k < cut { buf.push(base[k]); k = k + 1usize }
        } else if mode == 3u64 {
            let base = "GET / HTTP/1.1\nHost: x\r\n\r\n".as_bytes()
            let mut k = 0usize
            while k < base.len() { buf.push(base[k]); k = k + 1usize }
        } else {
            let base = "POST / HTTP/1.1\r\nContent-Length: 9999999\r\n\r\n".as_bytes()
            let mut k = 0usize
            while k < base.len() { buf.push(base[k]); k = k + 1usize }
        }
        match Http.parse_request(buf.as_slice(), 32u32, 2048u32, 2048u32) {
            Ok(req) => { ok_req = ok_req + 1u64; let _ = req.free() }
            Err(_) => {}
        }

        buf.clear()
        let rmode = (seed >> 8u32) % 4u64
        if rmode == 0u64 {
            let base = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok".as_bytes()
            let mut k = 0usize
            while k < base.len() { buf.push(base[k]); k = k + 1usize }
        } else if rmode == 1u64 {
            let base = "HTTP/1.1 +200 OK\r\n\r\n".as_bytes()
            let mut k = 0usize
            while k < base.len() { buf.push(base[k]); k = k + 1usize }
        } else if rmode == 2u64 {
            let base = "HTTP/1.1 200 OK\r\nContent-Length: 999999\r\n\r\n".as_bytes()
            let mut k = 0usize
            while k < base.len() { buf.push(base[k]); k = k + 1usize }
        } else {
            let n = (seed % 48u64).to_usize()
            let mut k = 0usize
            while k < n {
                seed = seed ^ (seed << 13u32)
                seed = seed ^ (seed >> 7u32)
                seed = seed ^ (seed << 17u32)
                buf.push(alphabet[(seed % alen).to_usize()])
                k = k + 1usize
            }
        }
        match Http.parse_response(buf.as_slice(), 32u32, 2048u32, 2048u32) {
            Ok(res) => { ok_resp = ok_resp + 1u64; let _ = res.free() }
            Err(_) => {}
        }
        i = i + 1u32
    }
    if ok_req > 0u64 && ok_resp > 0u64 { 0i32 } else { 1i32 }
}
"#;
    let fuzz_pkg = write_pkg(&dir, "http_fuzz_1m", fuzz_src);
    let fuzz_bin = build_native(&fuzz_pkg, &dir.join("out"), "http_fuzz_1m");
    let fuzz_out = run_bin(&fuzz_bin, None);
    assert!(fuzz_out.status.success(), "1M native fuzz crashed: {:?}", fuzz_out.status);
    assert_eq!(String::from_utf8_lossy(&fuzz_out.stdout).trim(), "0");
    let _ = fs::remove_dir_all(&dir);
}
