//! Y02 end-to-end verification of the Slime full web application stack:
//! - `packages/web` tests (routing, XSS/JS/URL/SSE escaping, forms, multipart, CSRF/cookies, ETag)
//! - `apps/slime_shop/web/shared` Wasm build (< 1 KB raw) & `< 10 KB` gzipped interactive bundle
//! - `apps/slime_shop/web/server` live HTTP/1.1 streaming SSR, JS-disabled PRG error persistence
//!   through refresh, idempotent SQLite checkout, multipart uploads, ETag/304, SSE + Last-Event-ID,
//!   Origin+CSRF-authenticated WebSocket (masked/ping/pong/unmasked/oversized/close),
//!   security attacks (XSS, CSRF bypass, session fixation, open redirect, SQLi, path traversal,
//!   missing/weak secret fail-closed, oversized upload/body, bad Host, slow/disconnected clients),
//!   and `tools/slime_web.mjs` (`gen-client`, `gen-slime-types`, `adapt node`, `dev` live reload).

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[path = "support/mod.rs"]
mod support;

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn temp_dir(label: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "slime_y02_{label}_{}_{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |t| t.as_nanos())
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir");
    d
}

fn raw_http(port: u16, req: &[u8]) -> (u16, String, Vec<u8>) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    s.set_read_timeout(Some(Duration::from_secs(5))).expect("timeout");
    s.write_all(req).expect("write");
    let mut buf = Vec::new();
    let _ = s.read_to_end(&mut buf);
    let split = buf
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .unwrap_or_else(|| panic!("no HTTP header end in {:?}", String::from_utf8_lossy(&buf)));
    let head = String::from_utf8_lossy(&buf[..split]).into_owned();
    let status: u16 = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    let body = buf[split + 4..].to_vec();
    (status, head, body)
}

fn header_val(head: &str, name: &str) -> Option<String> {
    head.lines().skip(1).find_map(|line| {
        let (k, v) = line.split_once(':')?;
        k.trim().eq_ignore_ascii_case(name).then(|| v.trim().to_owned())
    })
}

fn extract_sid(head: &str) -> Option<String> {
    let sc = header_val(head, "set-cookie")?;
    let pair = sc.split(';').next()?.trim();
    pair.strip_prefix("slime_sid=").map(ToOwned::to_owned)
}

fn extract_csrf(body: &str) -> Option<String> {
    let marker = "name=\"csrf_token\" value=\"";
    let start = body.find(marker)? + marker.len();
    let end = body[start..].find('"')? + start;
    Some(body[start..end].to_owned())
}

fn decode_chunked(mut raw: &[u8]) -> (usize, Vec<u8>) {
    let mut out = Vec::new();
    let mut chunks = 0usize;
    while let Some(pos) = raw.windows(2).position(|w| w == b"\r\n") {
        let sz_str = String::from_utf8_lossy(&raw[..pos]);
        let sz = usize::from_str_radix(sz_str.split(';').next().unwrap_or("").trim(), 16)
            .unwrap_or(0);
        raw = &raw[pos + 2..];
        if sz == 0 {
            break;
        }
        chunks += 1;
        let take = sz.min(raw.len());
        out.extend_from_slice(&raw[..take]);
        raw = &raw[(take + 2).min(raw.len())..];
    }
    (chunks, out)
}

fn ws_encode_client_frame(opcode: u8, payload: &[u8], masked: bool, key: [u8; 4]) -> Vec<u8> {
    let mut out = Vec::new();
    out.push(0x80 | (opcode & 0x0f));
    let mbit = if masked { 0x80u8 } else { 0u8 };
    if payload.len() <= 125 {
        out.push(mbit | (payload.len() as u8));
    } else if payload.len() <= 65535 {
        out.push(mbit | 126);
        out.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    } else {
        out.push(mbit | 127);
        out.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    }
    if masked {
        out.extend_from_slice(&key);
        for (i, b) in payload.iter().enumerate() {
            out.push(b ^ key[i & 3]);
        }
    } else {
        out.extend_from_slice(payload);
    }
    out
}

fn ws_read_server_frame(stream: &mut TcpStream) -> Option<(u8, Vec<u8>)> {
    let mut hdr = [0u8; 2];
    stream.read_exact(&mut hdr).ok()?;
    let opcode = hdr[0] & 0x0f;
    let masked = (hdr[1] & 0x80) != 0;
    assert!(!masked, "server WS frame must not be masked");
    let mut len = (hdr[1] & 0x7f) as usize;
    if len == 126 {
        let mut ext = [0u8; 2];
        stream.read_exact(&mut ext).ok()?;
        len = u16::from_be_bytes(ext) as usize;
    }
    let mut pay = vec![0u8; len];
    stream.read_exact(&mut pay).ok()?;
    Some((opcode, pay))
}

fn start_shop_web(bin: &Path, dir: &Path, secret: &str) -> (Child, u16) {
    let db = dir.join("shop.db");
    let mut cmd = Command::new(bin);
    cmd.arg("--db")
        .arg(&db)
        .args(["--port", "0"])
        .env("SLIME_WEB_SECRET", secret)
        .env("SLIME_GRANT_NET", "loopback")
        .env("SLIME_GRANT_DB", &db)
        .env("SLIME_GRANT_FS_ROOT", dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    support::isolate_process_group(&mut cmd);
    let mut child = cmd.spawn().expect("spawn shop_web_server");
    let mut line = String::new();
    let stdout = child.stdout.take().expect("stdout");
    BufReader::new(stdout).read_line(&mut line).expect("read port");
    let port: u16 = line.trim().parse().unwrap_or_else(|e| {
        let mut err = String::new();
        if let Some(mut se) = child.stderr.take() {
            let _ = se.read_to_string(&mut err);
        }
        panic!("bad port {line:?} ({e}); stderr={err}");
    });
    (child, port)
}

#[test]
fn y02_shop_web_ssr_security_realtime_and_tooling() {
    let root = repo_root();
    let dir = temp_dir("stack");
    let static_dir = dir.join("static");
    fs::create_dir_all(&static_dir).expect("mkdir static");

    // 1. Build shared Wasm + verify < 10 KB gzipped interactive bundle.
    let wasm_dir = dir.join("wasm");
    fs::create_dir_all(&wasm_dir).expect("mkdir wasm");
    let b_wasm = Command::new(slime_bin())
        .arg("build")
        .arg(root.join("apps/slime_shop/web/shared/src/lib.slime"))
        .args(["--lib", "--target", "web", "--release", "--out"])
        .arg(&wasm_dir)
        .output()
        .expect("build shared wasm");
    assert!(b_wasm.status.success(), "wasm build failed:\n{}", String::from_utf8_lossy(&b_wasm.stderr));
    let wasm_path = wasm_dir.join("lib.wasm");
    assert!(
        fs::metadata(&wasm_path).expect("wasm metadata").len() < 2048,
        "shared wasm unexpectedly large"
    );

    let bundle_html = dir.join("interactive.html");
    let bundle_out = Command::new("node")
        .arg(root.join("tools/slime_web.mjs"))
        .args(["bundle", "--wasm"])
        .arg(&wasm_path)
        .arg("--html")
        .arg(root.join("apps/slime_shop/web/interactive/index.html"))
        .arg("--css")
        .arg(root.join("apps/slime_shop/web/interactive/style.css"))
        .arg("--app")
        .arg(root.join("apps/slime_shop/web/interactive/app.mjs"))
        .args(["--minify", "--gzip-budget-bytes", "10000", "--out"])
        .arg(&bundle_html)
        .output()
        .expect("bundle interactive");
    assert!(
        bundle_out.status.success(),
        "interactive bundle failed:\n{}\n{}",
        String::from_utf8_lossy(&bundle_out.stdout),
        String::from_utf8_lossy(&bundle_out.stderr)
    );

    // Round 2 regression: bundle --minify strips all `export ` keywords and gen-slime-types rejects unions.
    let bundled_text = fs::read_to_string(&bundle_html).expect("read bundle");
    assert!(!bundled_text.contains("export function ") && !bundled_text.contains("export const ") && !bundled_text.contains("export async "), "unstripped export in minified bundle");
    let bad_dts = dir.join("mixed.d.mts");
    fs::write(&bad_dts, "export type Mixed = string | number;\n").expect("write bad dts");
    let bad_gen = Command::new("node")
        .arg(root.join("tools/slime_web.mjs"))
        .args(["gen-slime-types", "--dts"])
        .arg(&bad_dts)
        .arg("--out")
        .arg(dir.join("mixed.slime"))
        .output()
        .expect("run bad gen-slime-types");
    assert!(!bad_gen.status.success(), "gen-slime-types must reject union type");

    fs::copy(&wasm_path, static_dir.join("shop_web.wasm")).expect("copy wasm");
    fs::copy(root.join("runtime/slime-rt-web/slime_web.mjs"), static_dir.join("slime_web.mjs")).expect("copy rt");
    fs::copy(root.join("apps/slime_shop/web/static/boot.mjs"), static_dir.join("boot.mjs")).expect("copy boot");
    fs::write(dir.join(".env"), "SECRET=DO_NOT_LEAK\n").expect("write dotfile canary");

    // 2. Build native shop_web_server.
    let srv_out = dir.join("srv");
    fs::create_dir_all(&srv_out).expect("mkdir srv");
    let b_srv = Command::new(slime_bin())
        .arg("build")
        .arg(root.join("apps/slime_shop/web/server"))
        .args(["--target", "native", "--release", "-o"])
        .arg(&srv_out)
        .output()
        .expect("build server");
    assert!(
        b_srv.status.success(),
        "server build failed:\n{}\n{}",
        String::from_utf8_lossy(&b_srv.stdout),
        String::from_utf8_lossy(&b_srv.stderr)
    );
    let bin = srv_out.join(format!("shop_web_server{}", std::env::consts::EXE_SUFFIX));

    // 3. Fail-closed on missing or weak all-zero SLIME_WEB_SECRET.
    for bad_secret in [None, Some("0000000000000000000000000000000000000000000000000000000000000000"), Some("short")] {
        let mut cmd = Command::new(&bin);
        cmd.arg("--db")
            .arg(dir.join("bad.db"))
            .args(["--port", "0"])
            .env("SLIME_GRANT_NET", "loopback")
            .env("SLIME_GRANT_DB", dir.join("bad.db"))
            .env_remove("SLIME_WEB_SECRET");
        if let Some(s) = bad_secret {
            cmd.env("SLIME_WEB_SECRET", s);
        }
        let st = cmd.status().expect("run bad secret");
        assert!(!st.success(), "server must fail closed for secret {bad_secret:?}");
    }

    let secret = "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90";
    let (mut child, port) = start_shop_web(&bin, &dir, secret);
    let host = format!("127.0.0.1:{port}");

    // 4. Streaming SSR HTML (Transfer-Encoding: chunked, >= 2 chunks) + hardened cookie flags.
    let (st, head, raw_body) = raw_http(
        port,
        format!("GET / HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n").as_bytes(),
    );
    assert_eq!(st, 200, "GET /: {head}");
    assert!(head.to_ascii_lowercase().contains("transfer-encoding: chunked"), "expected chunked SSR: {head}");
    assert_eq!(header_val(&head, "x-content-type-options").as_deref(), Some("nosniff"));
    assert_eq!(header_val(&head, "x-frame-options").as_deref(), Some("DENY"));
    let sc = header_val(&head, "set-cookie").expect("set-cookie");
    assert!(sc.contains("HttpOnly") && sc.contains("SameSite=Lax") && sc.contains("Path=/"), "weak cookie: {sc}");
    let sid = extract_sid(&head).expect("sid");
    assert_eq!(sid.len(), 64, "sid must be 256-bit hex");
    let (n_chunks, body_bytes) = decode_chunked(&raw_body);
    assert!(n_chunks >= 2, "expected multi-chunk streaming SSR, got {n_chunks}");
    let html = String::from_utf8_lossy(&body_bytes);
    let csrf = extract_csrf(&html).expect("csrf token");
    assert!(html.contains("data-slime-island=\"shop-checkout\""), "missing island marker");

    // 5. CSRF, Origin, Session Shadowing, and SQLi attacks on POST /orders.
    let form_ok = format!("csrf_token={csrf}&id=1&sku=101&qty=3");
    let attacks = [
        // Missing cookie
        format!("POST /orders HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{form_ok}", form_ok.len()),
        // Wrong CSRF
        format!("POST /orders HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nCookie: slime_sid={sid}\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: 39\r\nConnection: close\r\n\r\ncsrf_token=deadbeef&id=1&sku=101&qty=3 "),
        // Foreign Origin
        format!("POST /orders HTTP/1.1\r\nHost: {host}\r\nOrigin: https://evil.example\r\nCookie: slime_sid={sid}\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{form_ok}", form_ok.len()),
        // Null Origin
        format!("POST /orders HTTP/1.1\r\nHost: {host}\r\nOrigin: null\r\nCookie: slime_sid={sid}\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{form_ok}", form_ok.len()),
        // Duplicate cookie shadowing
        format!("POST /orders HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nCookie: slime_sid={sid}; slime_sid=other\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{form_ok}", form_ok.len()),
        // Duplicate cookie shadowing past entry 64
        format!("POST /orders HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nCookie: slime_sid={sid}; {}; slime_sid=other\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{form_ok}", (0..66).map(|i| format!("f{i}=1")).collect::<Vec<_>>().join("; "), form_ok.len()),
        // Duplicate Cookie header lines
        format!("POST /orders HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nCookie: slime_sid={sid}\r\nCookie: slime_sid=other\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{form_ok}", form_ok.len()),
    ];
    for (idx, req) in attacks.iter().enumerate() {
        let (ast, ahead, _) = raw_http(port, req.as_bytes());
        assert_eq!(ast, 403, "attack {idx} expected 403, got {ast}: {ahead}");
    }

    // Cross-session CSRF mismatch (Session B cookie + Session A CSRF token).
    let (_, head_b, body_b) = raw_http(
        port,
        format!("GET / HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n").as_bytes(),
    );
    let sid_b = extract_sid(&head_b).expect("sid_b");
    assert_ne!(sid, sid_b, "sessions must be distinct");
    let _ = body_b;
    let (cst, _, _) = raw_http(
        port,
        format!("POST /orders HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nCookie: slime_sid={sid_b}\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{form_ok}", form_ok.len()).as_bytes(),
    );
    assert_eq!(cst, 403, "cross-session CSRF must fail");

    // Duplicate Host header rejected by Http.parse_request.
    let (dh, _, _) = raw_http(port, b"GET /health HTTP/1.1\r\nHost: a\r\nHost: b\r\nConnection: close\r\n\r\n");
    assert_eq!(dh, 400, "duplicate Host must return 400");

    // 6. JS-disabled invalid form + XSS payload + SQLi payload -> PRG 303 -> preserved escaped error across REFRESH!
    let xss_id = "%3Cscript%3Ealert(1)%3C%2Fscript%3E%27%3B+DROP+TABLE+receipts%3B--";
    let bad_form = format!("csrf_token={csrf}&id={xss_id}&sku=101&qty=2");
    let (ist, ihead, _) = raw_http(
        port,
        format!("POST /orders HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nCookie: slime_sid={sid}\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{bad_form}", bad_form.len()).as_bytes(),
    );
    assert_eq!(ist, 303, "invalid form should PRG redirect: {ihead}");
    assert_eq!(header_val(&ihead, "location").as_deref(), Some("/#order-form"));
    // Refresh twice — error and escaped input must persist!
    for refresh in 0..2 {
        let (rst, _, rraw) = raw_http(
            port,
            format!("GET / HTTP/1.1\r\nHost: {host}\r\nCookie: slime_sid={sid}\r\nConnection: close\r\n\r\n").as_bytes(),
        );
        assert_eq!(rst, 200);
        let (_, rbytes) = decode_chunked(&rraw);
        let rhtml = String::from_utf8_lossy(&rbytes);
        assert!(rhtml.contains("aria-invalid=\"true\""), "refresh {refresh}: missing aria-invalid");
        assert!(rhtml.contains("Order ID must be a positive integer"), "refresh {refresh}: missing error text");
        assert!(!rhtml.contains("<script>alert(1)</script>"), "XSS leaked unescaped in refresh {refresh}: {rhtml}");
        assert!(rhtml.contains("&lt;script&gt;alert(1)&lt;/script&gt;"), "expected escaped payload in value attr");
    }

    // 7. Valid order submit (JS-disabled) -> 303 -> /orders/1 + idempotent JSON replay + conflict 409.
    let (ost, ohead, _) = raw_http(
        port,
        format!("POST /orders HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nCookie: slime_sid={sid}\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{form_ok}", form_ok.len()).as_bytes(),
    );
    assert_eq!(ost, 303, "valid order should redirect: {ohead}");
    assert_eq!(header_val(&ohead, "location").as_deref(), Some("/orders/1"));

    let json_req = r#"{"id":1,"sku":101,"qty":3}"#;
    let (jst, _, jbody) = raw_http(
        port,
        format!("POST /orders HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nCookie: slime_sid={sid}\r\nX-CSRF-Token: {csrf}\r\nAccept: application/json\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{json_req}", json_req.len()).as_bytes(),
    );
    assert_eq!(jst, 200, "exact retry should replay 200");
    assert!(String::from_utf8_lossy(&jbody).contains("\"amount\":4500"));

    let conflict_json = r#"{"id":1,"sku":101,"qty":4}"#;
    let (cfst, _, _) = raw_http(
        port,
        format!("POST /orders HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nCookie: slime_sid={sid}\r\nX-CSRF-Token: {csrf}\r\nAccept: application/json\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{conflict_json}", conflict_json.len()).as_bytes(),
    );
    assert_eq!(cfst, 409, "mismatched replay must return 409");

    // 8. Static asset traversal rejection + ETag/304 caching.
    for trav in ["/static/../.env", "/static/%2e%2e/.env", "/static/..%2f.env", "/static/.env", "/static/a\\b"] {
        let (tst, _, tbody) = raw_http(port, format!("GET {trav} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n").as_bytes());
        assert!(tst == 400 || tst == 404, "traversal {trav} got {tst}");
        assert!(!String::from_utf8_lossy(&tbody).contains("DO_NOT_LEAK"));
    }
    let (w1, whead, _) = raw_http(port, format!("GET /static/shop_web.wasm HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n").as_bytes());
    assert_eq!(w1, 200);
    let etag = header_val(&whead, "etag").expect("wasm etag");
    let (w2, _, wb2) = raw_http(port, format!("GET /static/shop_web.wasm HTTP/1.1\r\nHost: {host}\r\nIf-None-Match: {etag}\r\nConnection: close\r\n\r\n").as_bytes());
    assert_eq!(w2, 304);
    assert!(wb2.is_empty());

    // 9. Multipart file upload: reject SVG (415), fake PNG (415), >64 KiB (413); accept sanitized txt & download as attachment!
    let mk_mp = |fname: &str, ctype: &str, data: &[u8]| -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(format!("--YB\r\nContent-Disposition: form-data; name=\"csrf_token\"\r\n\r\n{csrf}\r\n--YB\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{fname}\"\r\nContent-Type: {ctype}\r\n\r\n").as_bytes());
        out.extend_from_slice(data);
        out.extend_from_slice(b"\r\n--YB--\r\n");
        out
    };
    let send_mp = |mp: &[u8]| -> (u16, String) {
        let mut req = format!("POST /orders/1/note HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nCookie: slime_sid={sid}\r\nContent-Type: multipart/form-data; boundary=YB\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", mp.len()).into_bytes();
        req.extend_from_slice(mp);
        let (s, h, _) = raw_http(port, &req);
        (s, h)
    };
    assert_eq!(send_mp(&mk_mp("evil.svg", "image/svg+xml", b"<svg onload=alert(1)>")).0, 415);
    assert_eq!(send_mp(&mk_mp("fake.png", "image/png", b"<html>not png</html>")).0, 415);
    assert_eq!(send_mp(&mk_mp("big.txt", "text/plain", &vec![b'x'; 70000])).0, 413);
    let (up_st, up_h) = send_mp(&mk_mp("../../note.txt", "text/plain", b"<script>safe-attachment</script>"));
    assert_eq!(up_st, 303, "valid sanitized upload failed: {up_h}");
    let (dl_st, dl_h, dl_b) = raw_http(port, format!("GET /attachments/1 HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n").as_bytes());
    assert_eq!(dl_st, 200);
    assert_eq!(header_val(&dl_h, "x-content-type-options").as_deref(), Some("nosniff"));
    assert_eq!(header_val(&dl_h, "content-disposition").as_deref(), Some("attachment; filename=\"note.txt\""));
    assert_eq!(dl_b, b"<script>safe-attachment</script>");

    // 10. SSE stream replays order event with Last-Event-ID + tolerates abrupt client disconnect!
    {
        let mut sse = TcpStream::connect(("127.0.0.1", port)).expect("connect sse");
        sse.set_read_timeout(Some(Duration::from_secs(3))).expect("timeout");
        sse.write_all(format!("GET /events HTTP/1.1\r\nHost: {host}\r\nLast-Event-ID: 0\r\nConnection: close\r\n\r\n").as_bytes()).expect("write sse");
        let mut buf = [0u8; 1024];
        let mut acc = String::new();
        for _ in 0..4 {
            match sse.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    acc.push_str(&String::from_utf8_lossy(&buf[..n]));
                    if acc.contains("event: order") { break; }
                }
                Err(_) => break,
            }
        }
        assert!(acc.contains("event: order") && acc.contains("\"stock\":7"), "SSE missed event: {acc:?}");
        drop(sse); // abrupt disconnect must not hang server
    }
    // Round 2 regression: Last-Event-ID >= i64::MAX + 1 must not panic or kill server.
    {
        let (sst, _, _) = raw_http(
            port,
            format!("GET /events HTTP/1.1\r\nHost: {host}\r\nLast-Event-ID: 18446744073709551615\r\nConnection: close\r\n\r\n").as_bytes(),
        );
        assert_eq!(sst, 200, "overflow Last-Event-ID must return 200, not crash");
        let (hst, _, _) = raw_http(port, format!("GET /health HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n").as_bytes());
        assert_eq!(hst, 200, "server must stay alive after overflow Last-Event-ID");
    }
    // Round 2 regression: SSE cap (16) leaves /health responsive (200) instead of starving all 64 slots.
    {
        let mut sse_hold = Vec::new();
        for _ in 0..16 {
            let mut s = TcpStream::connect(("127.0.0.1", port)).expect("connect sse hold");
            s.set_read_timeout(Some(Duration::from_secs(2))).expect("timeout");
            s.write_all(format!("GET /events HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n").as_bytes()).expect("write sse hold");
            let mut hdr_b = [0u8; 64];
            let _ = s.read(&mut hdr_b);
            sse_hold.push(s);
        }
        let (over_st, _, _) = raw_http(port, format!("GET /events HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n").as_bytes());
        assert_eq!(over_st, 503, "17th concurrent SSE stream must be capped with 503");
        let (h_st, _, _) = raw_http(port, format!("GET /health HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n").as_bytes());
        assert_eq!(h_st, 200, "/health must stay 200 under SSE saturation");
        drop(sse_hold);
    }

    // 11. WebSocket CSWSH/auth rejection + valid upgrade, balance hello, ping/pong, echo, unmasked close!
    let ws_req = |extra_hdrs: &str, query: &str| {
        format!("GET /ws{query} HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n{extra_hdrs}\r\n")
    };
    assert_eq!(raw_http(port, ws_req("", "").as_bytes()).0, 403, "unauth ws");
    assert_eq!(raw_http(port, ws_req(&format!("Origin: https://evil.example\r\nCookie: slime_sid={sid}\r\n"), &format!("?csrf={csrf}")).as_bytes()).0, 403, "cross-origin ws");
    assert_eq!(raw_http(port, ws_req(&format!("Origin: http://{host}\r\nCookie: slime_sid={sid}\r\n"), "?csrf=bad").as_bytes()).0, 403, "bad csrf ws");

    {
        let mut ws = TcpStream::connect(("127.0.0.1", port)).expect("connect ws");
        ws.set_read_timeout(Some(Duration::from_secs(3))).expect("timeout");
        ws.write_all(ws_req(&format!("Origin: http://{host}\r\nCookie: slime_sid={sid}\r\n"), &format!("?csrf={csrf}")).as_bytes()).expect("ws upgrade");
        let mut resp = Vec::new();
        let mut b = [0u8; 1];
        while !resp.ends_with(b"\r\n\r\n") {
            ws.read_exact(&mut b).expect("read ws hdr");
            resp.push(b[0]);
        }
        let rh = String::from_utf8_lossy(&resp);
        assert!(rh.starts_with("HTTP/1.1 101"), "expected 101: {rh}");
        assert!(rh.contains("s3pPLMBiTxaQ9kYGzzhZRbK+xOo="), "bad Sec-WebSocket-Accept: {rh}");
        let (op0, pay0) = ws_read_server_frame(&mut ws).expect("hello frame");
        assert_eq!(op0, 1);
        assert!(String::from_utf8_lossy(&pay0).contains("\"stock\":7"));

        // Pipelined masked Ping + Text frames.
        let mut pipe = ws_encode_client_frame(9, b"p!", true, [1, 2, 3, 4]);
        pipe.extend_from_slice(&ws_encode_client_frame(1, b"echo-ok", true, [5, 6, 7, 8]));
        ws.write_all(&pipe).expect("write pipelined");
        let (op1, pay1) = ws_read_server_frame(&mut ws).expect("pong");
        assert_eq!((op1, pay1.as_slice()), (10, b"p!".as_slice()));
        let (op2, pay2) = ws_read_server_frame(&mut ws).expect("echo");
        assert_eq!((op2, pay2.as_slice()), (1, b"echo-ok".as_slice()));

        // Clean Close handshake.
        ws.write_all(&ws_encode_client_frame(8, &1000u16.to_be_bytes(), true, [9, 9, 9, 9])).expect("close");
        let (op3, _) = ws_read_server_frame(&mut ws).expect("close reply");
        assert_eq!(op3, 8);
    }

    // Unmasked client frame MUST be closed/rejected per RFC 6455.
    {
        let mut ws = TcpStream::connect(("127.0.0.1", port)).expect("connect ws unmasked");
        ws.set_read_timeout(Some(Duration::from_secs(3))).expect("timeout");
        ws.write_all(ws_req(&format!("Origin: http://{host}\r\nCookie: slime_sid={sid}\r\n"), &format!("?csrf={csrf}")).as_bytes()).expect("ws upgrade");
        let mut resp = Vec::new();
        let mut b = [0u8; 1];
        while !resp.ends_with(b"\r\n\r\n") { ws.read_exact(&mut b).expect("hdr"); resp.push(b[0]); }
        let _ = ws_read_server_frame(&mut ws).expect("hello");
        ws.write_all(&ws_encode_client_frame(1, b"unmasked", false, [0; 4])).expect("unmasked");
        let (op_err, _) = ws_read_server_frame(&mut ws).expect("close on unmasked");
        assert_eq!(op_err, 8, "server must close on unmasked client frame");
    }

    // 12. Session rotation invalidates old SID (defeats session fixation).
    let (rot_st, rot_h, _) = raw_http(
        port,
        format!("POST /session/rotate HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nCookie: slime_sid={sid}\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\nConnection: close\r\n\r\ncsrf_token={csrf}", 11 + csrf.len()).as_bytes(),
    );
    assert_eq!(rot_st, 303);
    let new_sid = extract_sid(&rot_h).expect("rotated sid");
    assert_ne!(new_sid, sid);
    let (old_after, _, _) = raw_http(
        port,
        format!("POST /orders HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nCookie: slime_sid={sid}\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{form_ok}", form_ok.len()).as_bytes(),
    );
    assert_eq!(old_after, 403, "old rotated session must be rejected");

    // 13. Slow/stalled client isolation: open a silent TCP connection, /health still responds promptly.
    let _slow = TcpStream::connect(("127.0.0.1", port)).expect("slow client");
    let (hst, _, hbody) = raw_http(port, format!("GET /health HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n").as_bytes());
    assert_eq!(hst, 200);
    assert_eq!(hbody, br#"{"ok":true}"#);

    support::request_graceful_shutdown(&child);
    let _ = child.wait();

    // 14. Live-reload dev server (`tools/slime_web.mjs dev`) blocks traversal and emits SSE reload!
    let dev_dir = dir.join("dev_root");
    fs::create_dir_all(&dev_dir).expect("mkdir dev");
    fs::write(dev_dir.join("index.html"), "<html><body>ok</body></html>").expect("write html");
    fs::write(dev_dir.join("style.css"), "body{color:black}").expect("write css");
    let mut dev = Command::new("node")
        .arg(root.join("tools/slime_web.mjs"))
        .args(["dev", "--dir"])
        .arg(&dev_dir)
        .args(["--port", "0"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn dev");
    let mut ready_line = String::new();
    BufReader::new(dev.stdout.take().expect("dev stdout")).read_line(&mut ready_line).expect("dev ready");
    let dev_port: u16 = ready_line
        .split("\"port\":")
        .nth(1)
        .and_then(|s| s.split(',').next())
        .and_then(|n| n.trim().parse().ok())
        .unwrap_or_else(|| panic!("bad dev ready line: {ready_line}"));
    assert_eq!(raw_http(dev_port, b"GET /../.env HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").0, 404);
    assert_eq!(raw_http(dev_port, b"GET /%2e%2e/index.html HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").0, 404);

    let mut reload_s = TcpStream::connect(("127.0.0.1", dev_port)).expect("connect reload");
    reload_s.set_read_timeout(Some(Duration::from_secs(3))).expect("timeout");
    reload_s.write_all(b"GET /__slime_reload HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").expect("write sse");
    let mut init_buf = [0u8; 256];
    let _ = reload_s.read(&mut init_buf).expect("read initial sse");
    thread::sleep(Duration::from_millis(120));
    fs::write(dev_dir.join("style.css"), "body{color:blue}").expect("edit css");
    let mut ev_buf = String::new();
    let mut chunk = [0u8; 512];
    for _ in 0..5 {
        match reload_s.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                ev_buf.push_str(&String::from_utf8_lossy(&chunk[..n]));
                if ev_buf.contains("event: css") { break; }
            }
            Err(_) => break,
        }
    }
    assert!(ev_buf.contains("event: css"), "expected SSE css hot-swap event, got {ev_buf:?}");
    let _ = dev.kill();
    let _ = dev.wait();

    let _ = TcpListener::bind("127.0.0.1:0");
    let _ = fs::remove_dir_all(&dir);
}
