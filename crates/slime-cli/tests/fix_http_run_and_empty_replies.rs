//! End-to-end tests for Bug 3 (#191):
//! 1. `std.http.get` / `post` work identically across default `slime run` (VM), `--backend vm`,
//!    `--backend jit`, `--backend native`, and compiled `slime build --target native` binaries.
//! 2. Real-world HTTP/1.1 response shapes: EOF-delimited HTTP/1.1 `Connection: close` and HTTP/1.0,
//!    chunked with RFC 9112 trailers, `identity, chunked`, split 1-byte reads, lowercase headers,
//!    bodies larger than 64 KiB (plain + TLS), OpenSSL 3 unexpected-EOF close without `close_notify`,
//!    truncated `Content-Length`/`chunked` still rejected as `Malformed`, `Accept-Encoding: identity`.
//! 3. Safe 301/302/303/307/308 redirects: relative + query resolution, POST->GET (303) vs
//!    POST->POST (307/308), cross-origin credential stripping, ungranted redirect target refused,
//!    HTTPS->HTTP downgrade refused, redirect loop rejected, `follow_redirects: false`.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn temp_dir(label: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "slime_bug3_{label}_{}_{}",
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

fn read_http_req(stream: &mut std::net::TcpStream) -> (String, String, String, String) {
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let head_end = loop {
        match stream.read(&mut tmp) {
            Ok(0) => break None,
            Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break Some(pos);
                }
            }
            Err(_) => break None,
        }
    };
    let Some(hend) = head_end else {
        return (String::new(), String::new(), String::new(), String::new());
    };
    let head = String::from_utf8_lossy(&buf[..hend]).into_owned();
    let mut lines = head.split("\r\n");
    let req_line = lines.next().unwrap_or("");
    let mut parts = req_line.split(' ');
    let method = parts.next().unwrap_or("").to_owned();
    let path = parts.next().unwrap_or("").to_owned();
    let mut cl = 0usize;
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                cl = v.trim().parse().unwrap_or(0);
            }
        }
    }
    let body_start = hend + 4;
    while buf.len() < body_start + cl {
        match stream.read(&mut tmp) {
            Ok(0) | Err(_) => break,
            Ok(n) => buf.extend_from_slice(&tmp[..n]),
        }
    }
    let body = String::from_utf8_lossy(&buf[body_start..(body_start + cl).min(buf.len())]).into_owned();
    (method, path, head, body)
}

fn run_all_modes(pkg: &Path, built_bin: &Path, grant_net: Option<&str>) -> Vec<(&'static str, String)> {
    let mut results = Vec::new();
    let modes: &[(&str, Vec<&str>)] = &[
        ("default", vec!["run"]),
        ("vm", vec!["run", "--backend", "vm"]),
        ("jit", vec!["run", "--backend", "jit"]),
        ("native", vec!["run", "--backend", "native"]),
    ];
    for (label, args) in modes {
        let mut cmd = Command::new(slime_bin());
        cmd.args(args);
        if let Some(g) = grant_net {
            cmd.args(["--grant-net", g]);
        }
        cmd.arg(pkg);
        let out = cmd.output().expect("slime run");
        assert!(
            out.status.success(),
            "mode `{label}` failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
        results.push((*label, String::from_utf8_lossy(&out.stdout).into_owned()));
    }
    let mut bcmd = Command::new(built_bin);
    if let Some(g) = grant_net {
        bcmd.env("SLIME_GRANT_NET", g);
    } else {
        bcmd.env_remove("SLIME_GRANT_NET");
    }
    let bout = bcmd.output().expect("built bin");
    assert!(
        bout.status.success(),
        "mode `bin` failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&bout.stdout),
        String::from_utf8_lossy(&bout.stderr),
    );
    results.push(("bin", String::from_utf8_lossy(&bout.stdout).into_owned()));
    results
}

#[test]
fn http_client_framing_redirects_and_3backend_parity() {
    let dir = temp_dir("plain");
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("read bound address").port();
    let other_listener = TcpListener::bind("127.0.0.1:0").expect("bind other");
    let other_port = other_listener.local_addr().expect("read bound address").port();

    let srv = thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut s = stream;
            let (method, path, head, body) = read_http_req(&mut s);
            if path == "/shutdown" {
                let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
                break;
            }
            let head_lc = head.to_ascii_lowercase();
            if !head_lc.contains("user-agent: slime-http/") {
                // Ignore unrelated local port scanners (e.g. menu-bar localhost probes).
                let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                continue;
            }
            assert!(
                head_lc.contains("accept-encoding: identity"),
                "missing Accept-Encoding: identity in:\n{head}"
            );
            match path.as_str() {
                "/eof-v11" => {
                    let _ = s.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: text/plain\r\n\r\neof-body-11");
                }
                "/eof-v10" => {
                    let _ = s.write_all(b"HTTP/1.0 200 OK\r\n\r\neof-body-10");
                }
                "/chunked-trailer" => {
                    let raw = b"HTTP/1.1 200 OK\r\ntransfer-encoding: identity, chunked\r\n\r\n5\r\nhello\r\n8\r\n trailer\r\n0\r\nX-Check: ok\r\n\r\n";
                    let _ = s.write_all(raw);
                }
                "/split" => {
                    let raw = b"HTTP/1.1 200 OK\r\ncontent-length: 10\r\nconnection: close\r\n\r\nsplit-body";
                    for b in raw.chunks(1) {
                        let _ = s.write_all(b);
                        let _ = s.flush();
                    }
                }
                "/big" => {
                    let payload = "B".repeat(70_000);
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{payload}",
                        payload.len()
                    );
                    let _ = s.write_all(resp.as_bytes());
                }
                "/trunc-cl" => {
                    let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 20\r\nConnection: close\r\n\r\nshort");
                }
                "/trunc-chunk" => {
                    let _ = s.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhi");
                }
                "/r301" => {
                    let _ = s.write_all(b"HTTP/1.1 301 Moved Permanently\r\nLocation: eof-v11\r\nContent-Length: 0\r\n\r\n");
                }
                "/r302-q" => {
                    let _ = s.write_all(b"HTTP/1.1 302 Found\r\nLocation: /echo-q?a=1\r\nContent-Length: 0\r\n\r\n");
                }
                "/echo-q?a=1" => {
                    let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\na=1");
                }
                "/r303" => {
                    let _ = s.write_all(b"HTTP/1.1 303 See Other\r\nLocation: /echo-method\r\nContent-Length: 0\r\n\r\n");
                }
                "/r307" => {
                    let _ = s.write_all(b"HTTP/1.1 307 Temporary Redirect\r\nLocation: /echo-method\r\nContent-Length: 0\r\n\r\n");
                }
                "/r308" => {
                    let _ = s.write_all(b"HTTP/1.1 308 Permanent Redirect\r\nLocation: /echo-method\r\nContent-Length: 0\r\n\r\n");
                }
                "/echo-method" => {
                    let out = format!("{method}:{body}");
                    let resp = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{out}", out.len());
                    let _ = s.write_all(resp.as_bytes());
                }
                "/r-ungranted" => {
                    let resp = format!(
                        "HTTP/1.1 301 Moved Permanently\r\nLocation: http://127.0.0.1:{other_port}/secret\r\nContent-Length: 0\r\n\r\n"
                    );
                    let _ = s.write_all(resp.as_bytes());
                }
                "/r-strip" => {
                    let resp = format!(
                        "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{other_port}/check-hdrs\r\nContent-Length: 0\r\n\r\n"
                    );
                    let _ = s.write_all(resp.as_bytes());
                }
                "/r-loop" => {
                    let _ = s.write_all(b"HTTP/1.1 302 Found\r\nLocation: /r-loop\r\nContent-Length: 0\r\n\r\n");
                }
                _ => {
                    let _ = s.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
                }
            }
        }
    });

    let other_srv = thread::spawn(move || {
        for s in other_listener.incoming().flatten() {
            let mut s = s;
            let (_, _, head, _) = read_http_req(&mut s);
            let lc = head.to_ascii_lowercase();
            if !lc.contains("user-agent: slime-http/") {
                let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                continue;
            }
            let stripped = !lc.contains("authorization:") && !lc.contains("cookie:") && lc.contains("x-keep: yes");
            let body = if stripped { "STRIPPED" } else { "LEAKED" };
            let resp = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len());
            let _ = s.write_all(resp.as_bytes());
            break;
        }
    });

    let client_src = format!(
        r#"
use std.http.{{get, get_with, post, default_client_options, HttpPage, HttpError}}

fn show(label: str, r: Result<HttpPage, HttpError>) uses {{ Console }} {{
    match r {{
        Ok(p) => {{
            let n = p.body.len()
            println("{{label}}:OK:{{p.status}}:{{n}}:{{p.body}}")
        }}
        Err(.Denied) => println("{{label}}:DENIED"),
        Err(.Malformed) => println("{{label}}:MALFORMED"),
        Err(.BodyLimit) => println("{{label}}:BODYLIMIT"),
        Err(.ConnectFailed) => println("{{label}}:CONNFAIL"),
        Err(.Timeout) => println("{{label}}:TIMEOUT"),
        Err(.TlsVerifyFailed) => println("{{label}}:TLSFAIL"),
        Err(.IoError(c)) => println("{{label}}:IOERR:{{c}}"),
        Err(_) => println("{{label}}:ERR"),
    }}
}}

fn show_len(label: str, r: Result<HttpPage, HttpError>) uses {{ Console }} {{
    match r {{
        Ok(p) => {{
            let n = p.body.len()
            println("{{label}}:OK:{{p.status}}:{{n}}")
        }}
        Err(_) => println("{{label}}:ERR"),
    }}
}}

pub fn main() -> i32 uses {{ Net, Http, Tls, Clock, Console }} {{
    show("eof11", get("http://127.0.0.1:{port}/eof-v11"))
    show("eof10", get("http://127.0.0.1:{port}/eof-v10"))
    show("chtr", get("http://127.0.0.1:{port}/chunked-trailer"))
    show("split", get("http://127.0.0.1:{port}/split"))
    show_len("big", get("http://127.0.0.1:{port}/big"))
    show("tcl", get("http://127.0.0.1:{port}/trunc-cl"))
    show("tchk", get("http://127.0.0.1:{port}/trunc-chunk"))
    show("r301", get("http://127.0.0.1:{port}/r301"))
    show("r302q", get("http://127.0.0.1:{port}/r302-q"))
    show("r303", post("http://127.0.0.1:{port}/r303", "text/plain", "abc"))
    show("r307", post("http://127.0.0.1:{port}/r307", "text/plain", "abc"))
    show("r308", post("http://127.0.0.1:{port}/r308", "text/plain", "xyz"))
    show("rdeny", get("http://127.0.0.1:{port}/r-ungranted"))
    show("rloop", get("http://127.0.0.1:{port}/r-loop"))
    let mut no_follow = default_client_options()
    no_follow.follow_redirects = false
    show("nofol", get_with("http://127.0.0.1:{port}/r301", no_follow))
    0i32
}}
"#
    );
    let pkg = write_pkg(&dir, "plain_cli", &client_src);
    let bin = build_native(&pkg, &dir.join("out"), "plain_cli");
    let grant = format!("127.0.0.1:{port}");
    let runs = run_all_modes(&pkg, &bin, Some(&grant));
    let expected = [
        "eof11:OK:200:11:eof-body-11",
        "eof10:OK:200:11:eof-body-10",
        "chtr:OK:200:13:hello trailer",
        "split:OK:200:10:split-body",
        "big:OK:200:70000",
        "tcl:MALFORMED",
        "tchk:MALFORMED",
        "r301:OK:200:11:eof-body-11",
        "r302q:OK:200:3:a=1",
        "r303:OK:200:4:GET:",
        "r307:OK:200:8:POST:abc",
        "r308:OK:200:8:POST:xyz",
        "rdeny:DENIED",
        "rloop:MALFORMED",
        "nofol:OK:301:0:",
    ]
    .join("\n");
    for (mode, stdout) in &runs {
        let got = stdout.trim();
        assert!(
            got.contains(&expected),
            "mode `{mode}` mismatch:\nexpected:\n{expected}\ngot:\n{got}"
        );
    }

    // Separate cross-origin header stripping check granting both ports.
    let strip_src = format!(
        r#"
use std.http.{{get_with, default_client_options}}
pub fn main() -> i32 uses {{ Net, Http, Tls, Clock, Console }} {{
    let mut opts = default_client_options()
    opts.headers = String.from("Authorization: Bearer secret\r\nCookie: sid=1\r\nX-Keep: yes\r\n")
    match get_with("http://127.0.0.1:{port}/r-strip", opts) {{
        Ok(p) => println("{{p.body}}"),
        Err(_) => println("ERR"),
    }}
    0i32
}}
"#
    );
    let spkg = write_pkg(&dir, "strip_cli", &strip_src);
    let sbin = build_native(&spkg, &dir.join("out"), "strip_cli");
    let sout = Command::new(&sbin)
        .env("SLIME_GRANT_NET", format!("127.0.0.1:{port},127.0.0.1:{other_port}"))
        .output()
        .expect("run strip");
    let sout_str = String::from_utf8_lossy(&sout.stdout);
    assert!(
        sout_str.lines().any(|l| l.trim() == "STRIPPED"),
        "expected STRIPPED from strip_cli, got stdout={sout_str:?} stderr={}",
        String::from_utf8_lossy(&sout.stderr)
    );

    // Default deny check (no grant).
    let d_out = Command::new(slime_bin()).args(["run", "--backend", "vm"]).arg(&pkg).output().expect("deny vm");
    assert!(String::from_utf8_lossy(&d_out.stdout).contains("eof11:DENIED"));

    let _ = std::net::TcpStream::connect(("127.0.0.1", port))
        .and_then(|mut s| s.write_all(b"GET /shutdown HTTP/1.1\r\nHost: x\r\n\r\n"));
    let _ = srv.join();
    let _ = other_srv.join();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn https_tls_eof_large_body_downgrade_and_3backend_parity() {
    let dir = temp_dir("tls");
    let cert_dir = dir.join("certs");
    fs::create_dir_all(&cert_dir).expect("mkdir certs");
    fs::write(
        cert_dir.join("good.cnf"),
        "[req]\ndistinguished_name=dn\nx509_extensions=ext\nprompt=no\n[dn]\nCN=127.0.0.1\n[ext]\nsubjectAltName=IP:127.0.0.1\nbasicConstraints=CA:FALSE\n",
    )
    .expect("write test fixture");
    openssl_cmd(
        &["req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes", "-days", "2", "-subj", "/CN=Bug3CA", "-keyout", "ca.key", "-out", "ca.pem"],
        &cert_dir,
    );
    openssl_cmd(
        &["req", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes", "-keyout", "good.key", "-out", "good.csr", "-config", "good.cnf"],
        &cert_dir,
    );
    openssl_cmd(
        &["x509", "-req", "-in", "good.csr", "-CA", "ca.pem", "-CAkey", "ca.key", "-CAcreateserial", "-days", "2", "-extfile", "good.cnf", "-extensions", "ext", "-out", "good.pem"],
        &cert_dir,
    );

    // Local TLS server intentionally closes without `ts.shutdown()` on EOF-delimited and truncated responses
    // to exercise OpenSSL 3 `SSL_R_UNEXPECTED_EOF_WHILE_READING`.
    let tls_srv_src = format!(
        r#"
fn read_path(mut ts: TlsStream) -> String uses {{ Tls }} {{
    let mut buf = [0u8; 2048]
    match ts.read(buf.as_slice()) {{
        Ok(n) if n > 4usize => {{
            let mut i = 4usize
            let mut out = String.new()
            while i < n && buf[i] != 32u8 {{
                let _ = out.push_scalar(buf[i].to_u32())
                i = i + 1usize
            }}
            out
        }}
        _ => String.new(),
    }}
}}

pub fn main() -> i32 uses {{ Net, Tls, Clock, Console }} {{
    let cert = "{}"
    let key = "{}"
    let ctx = match Tls.server_ctx(cert, key, 0x0303u32, "http/1.1") {{ Ok(c) => c, Err(_) => {{ return 1i32 }} }}
    let listener = match Net.tcp_listen_addr("127.0.0.1:0") {{ Ok(l) => l, Err(_) => {{ let _ = ctx.free(); return 2i32 }} }}
    let local = match listener.local_addr() {{ Ok(a) => a, Err(_) => {{ let _ = listener.close(); let _ = ctx.free(); return 3i32 }} }}
    println(local.port())
    let mut big = String.from("HTTP/1.1 200 OK\r\nContent-Length: 70000\r\nConnection: close\r\n\r\n")
    let mut k = 0u32
    while k < 70000u32 {{ big.push_str("T"); k = k + 1u32 }}
    let mut handled = 0u32
    while handled < 40u32 {{
        match listener.accept(Clock.deadline_after_ns(60000000000u64)) {{
            Ok(pair) => {{
                let (s, _) = pair
                match ctx.accept(take s, 5000u32) {{
                    Ok(mut ts) => {{
                        let mut buf = [0u8; 2048]
                        match ts.read(buf.as_slice()) {{
                            Ok(n) if n > 5usize => {{
                                let mut i = 4usize
                                let mut path = String.new()
                                while i < n && buf[i] != 32u8 {{
                                    let _ = path.push_scalar(buf[i].to_u32())
                                    i = i + 1usize
                                }}
                                if path.as_str() == "/stop" {{
                                    let _ = ts.write("HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok".as_bytes())
                                    let _ = ts.shutdown()
                                    let _ = ts.close()
                                    break
                                }} else if path.as_str() == "/eof-fin" {{
                                    let _ = ts.write("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\ntls-eof-fin".as_bytes())
                                    let _ = ts.close()
                                }} else if path.as_str() == "/trunc-fin" {{
                                    let _ = ts.write("HTTP/1.1 200 OK\r\nContent-Length: 50\r\nConnection: close\r\n\r\ntoo-short".as_bytes())
                                    let _ = ts.close()
                                }} else if path.as_str() == "/big" {{
                                    let mut off = 0usize
                                    let bb = big.as_bytes()
                                    while off < bb.len() {{
                                        match ts.write(bb[off..bb.len()]) {{
                                            Ok(w) if w > 0usize => {{ off = off + w }}
                                            _ => {{ break }}
                                        }}
                                    }}
                                    let _ = ts.shutdown()
                                    let _ = ts.close()
                                }} else if path.as_str() == "/downgrade" {{
                                    let _ = ts.write("HTTP/1.1 301 Moved Permanently\r\nLocation: http://127.0.0.1:80/\r\nContent-Length: 0\r\n\r\n".as_bytes())
                                    let _ = ts.shutdown()
                                    let _ = ts.close()
                                }} else {{
                                    let _ = ts.write("HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".as_bytes())
                                    let _ = ts.close()
                                }}
                                handled = handled + 1u32
                            }}
                            _ => {{ let _ = ts.close() }}
                        }}
                    }}
                    Err(_) => {{}}
                }}
            }}
            Err(_) => {{ break }}
        }}
    }}
    let _ = listener.close()
    let _ = ctx.free()
    0i32
}}
"#,
        slime_string(&cert_dir.join("good.pem")),
        slime_string(&cert_dir.join("good.key")),
    );
    let srv_pkg = write_pkg(&dir, "tls_srv", &tls_srv_src);
    let srv_bin = build_native(&srv_pkg, &dir.join("out"), "tls_srv");
    let mut srv_child = Command::new(&srv_bin)
        .env("SLIME_GRANT_NET", "listen:127.0.0.1:*")
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn tls_srv");
    let mut port_line = String::new();
    BufReader::new(srv_child.stdout.take().expect("capture child stdout"))
        .read_line(&mut port_line)
        .expect("read port");
    let port: u16 = port_line.trim().parse().expect("parse tls port");
    assert!(port > 1024, "tls_srv failed to bind, printed: {port_line:?}");

    let cli_src = format!(
        r#"
use std.http.{{get_with, default_client_options, HttpClientOptions, HttpPage, HttpError}}

fn opts_ca() -> HttpClientOptions {{
    let mut o = default_client_options()
    o.ca_pem_path = String.from("{}")
    o
}}

fn show(label: str, r: Result<HttpPage, HttpError>) uses {{ Console }} {{
    match r {{
        Ok(p) => {{
            let n = p.body.len()
            println("{{label}}:OK:{{p.status}}:{{n}}:{{p.body}}")
        }}
        Err(.Denied) => println("{{label}}:DENIED"),
        Err(.Malformed) => println("{{label}}:MALFORMED"),
        Err(.TlsVerifyFailed) => println("{{label}}:TLSFAIL"),
        Err(.ConnectFailed) => println("{{label}}:CONNFAIL"),
        Err(.Timeout) => println("{{label}}:TIMEOUT"),
        Err(.IoError(c)) => println("{{label}}:IOERR:{{c}}"),
        Err(_) => println("{{label}}:ERR"),
    }}
}}

fn show_len(label: str, r: Result<HttpPage, HttpError>) uses {{ Console }} {{
    match r {{
        Ok(p) => {{
            let n = p.body.len()
            println("{{label}}:OK:{{p.status}}:{{n}}")
        }}
        Err(_) => println("{{label}}:ERR"),
    }}
}}

pub fn main() -> i32 uses {{ Net, Http, Tls, Clock, Console }} {{
    show("eof_fin", get_with("https://127.0.0.1:{port}/eof-fin", opts_ca()))
    show("trunc_fin", get_with("https://127.0.0.1:{port}/trunc-fin", opts_ca()))
    show_len("big", get_with("https://127.0.0.1:{port}/big", opts_ca()))
    show("downgrade", get_with("https://127.0.0.1:{port}/downgrade", opts_ca()))
    0i32
}}
"#,
        slime_string(&cert_dir.join("ca.pem")),
    );
    let cli_pkg = write_pkg(&dir, "tls_cli", &cli_src);
    let cli_bin = build_native(&cli_pkg, &dir.join("out"), "tls_cli");
    let grant = format!("127.0.0.1:{port}");
    let runs = run_all_modes(&cli_pkg, &cli_bin, Some(&grant));
    let expected = [
        "eof_fin:OK:200:11:tls-eof-fin",
        "trunc_fin:MALFORMED",
        "big:OK:200:70000",
        "downgrade:DENIED",
    ]
    .join("\n");
    for (mode, stdout) in &runs {
        let got = stdout.trim();
        assert!(
            got.contains(&expected),
            "tls mode `{mode}` mismatch:\nexpected:\n{expected}\ngot:\n{got}"
        );
    }

    // Default deny (no --grant-net) across VM & JIT.
    for backend in ["vm", "jit"] {
        let dout = Command::new(slime_bin())
            .args(["run", "--backend", backend])
            .arg(&cli_pkg)
            .output()
            .expect("deny run");
        assert!(
            String::from_utf8_lossy(&dout.stdout).contains("eof_fin:DENIED"),
            "{backend} expected DENIED without --grant-net, got: {}\n{}",
            String::from_utf8_lossy(&dout.stdout),
            String::from_utf8_lossy(&dout.stderr)
        );
    }

    // Clean stop.
    let stop_src = format!(
        r#"
use std.http.{{get_with, default_client_options}}
pub fn main() -> i32 uses {{ Net, Http, Tls, Clock }} {{
    let mut o = default_client_options()
    o.ca_pem_path = String.from("{}")
    let _ = get_with("https://127.0.0.1:{port}/stop", o)
    0i32
}}
"#,
        slime_string(&cert_dir.join("ca.pem")),
    );
    let stop_pkg = write_pkg(&dir, "tls_stop", &stop_src);
    let _ = Command::new(slime_bin())
        .args(["run", "--backend", "vm", "--grant-net", &grant])
        .arg(&stop_pkg)
        .output();
    let _ = srv_child.wait();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn http_encode_validation_and_no_body_status_3backend_parity() {
    let dir = temp_dir("enc_nobady");
    let src = r#"
pub fn main() -> i32 uses { Http, Console } {
    let mut bad = 0u32
    if Http.encode_response(200u32, "OK\r\nEvil: 1", "text/plain", "", "hi".as_bytes(), false).is_ok() { bad = bad + 1u32 }
    if Http.encode_response(200u32, "OK", "text/plain\r\nEvil: 2", "", "hi".as_bytes(), false).is_ok() { bad = bad + 1u32 }
    if Http.encode_response(200u32, "OK", "text/plain", "Bad Name: 1", "hi".as_bytes(), false).is_ok() { bad = bad + 1u32 }
    if Http.encode_response(99u32, "OK", "text/plain", "", "hi".as_bytes(), false).is_ok() { bad = bad + 1u32 }
    if Http.encode_response(200u32, "OK", "text/plain", "X-A: 1\r\n\r\nEvil: 3", "hi".as_bytes(), false).is_ok() { bad = bad + 1u32 }
    let mut nb = 0u32
    match Http.parse_response_eof("HTTP/1.1 304 Not Modified\r\nContent-Length: 100\r\n\r\n".as_bytes(), 16u32, 1024u32, 1024u32) {
        Ok(r) => {
            if r.status() == 304u32 && r.body().is_empty() { nb = nb + 1u32 }
            let _ = r.free()
        }
        Err(_) => {}
    }
    match Http.parse_response_eof("HTTP/1.1 204 No Content\r\nTransfer-Encoding: chunked\r\n\r\n".as_bytes(), 16u32, 1024u32, 1024u32) {
        Ok(r) => {
            if r.status() == 204u32 && r.body().is_empty() { nb = nb + 10u32 }
            let _ = r.free()
        }
        Err(_) => {}
    }
    println("BAD:{bad}:NB:{nb}")
    0i32
}
"#;
    let pkg = write_pkg(&dir, "enc_nobady", src);
    let bin = build_native(&pkg, &dir.join("out"), "enc_nobady");
    let runs = run_all_modes(&pkg, &bin, None);
    for (mode, stdout) in &runs {
        assert!(
            stdout.lines().any(|l| l.trim() == "BAD:0:NB:11"),
            "mode `{mode}` mismatch: {stdout:?}"
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[ignore = "requires outbound internet"]
fn live_https_sites_vm_jit_native_parity() {
    let dir = temp_dir("live");
    let sites = [
        ("example", "https://example.com/", "connect:example.com:443"),
        ("todo", "https://jsonplaceholder.typicode.com/todos/1", "connect:jsonplaceholder.typicode.com:443"),
        ("wiki", "https://en.wikipedia.org/", "connect:en.wikipedia.org:443,connect:www.wikipedia.org:443"),
        ("rust", "https://www.rust-lang.org/", "connect:www.rust-lang.org:443,connect:rust-lang.org:443"),
    ];
    for (name, url, grant) in sites {
        let src = format!(
            r#"
use std.http.{{get}}
pub fn main() -> i32 uses {{ Net, Http, Tls, Clock, Console }} {{
    match get("{url}") {{
        Ok(p) => {{
            let non_empty = p.body.len() > 0usize
            println("OK:{{p.status}}:{{non_empty}}")
        }}
        Err(_) => println("ERR"),
    }}
    0i32
}}
"#
        );
        let pkg = write_pkg(&dir, name, &src);
        let bin = build_native(&pkg, &dir.join("out"), name);
        let runs = run_all_modes(&pkg, &bin, Some(grant));
        for (mode, stdout) in &runs {
            assert!(
                stdout.contains("OK:200:true"),
                "{name} mode `{mode}` expected OK:200:true, got: {stdout}"
            );
        }
    }
    let _ = fs::remove_dir_all(&dir);
}
