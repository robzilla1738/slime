use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use order_service_slime_server::engine::OrderEngine;
use order_service_slime_server::protocol::{parse_import_body, Problem};
use order_service_slime_server::slime_ffi::{self, ApplySummary, Idempotency};
use order_service_slime_server::{iface_digest, OrderServer, ServiceConfig};
use slime_net::hpack::{HpackDecoder, HpackEncoder};
use slime_net::http2::{H2Frame, H2FrameType, CLIENT_PREFACE, DEFAULT_MAX_FRAME_SIZE};
use slime_net::rpc::{IfaceDigest, RpcEnvelope, RpcError, RpcResponse};
use slime_net::ws::{ws_accept_key, WsConfig, WsFrame, WsOpcode};
use slime_store::MemStoreFs;

static DIR_COUNTER: AtomicUsize = AtomicUsize::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let id = DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "slime_os_39_{label}_{}_{id}_{nanos}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn start_default(dir: &TempDir) -> OrderServer {
    OrderServer::start(&dir.path, 0, ServiceConfig::default()).expect("start server")
}

fn raw_request(addr: SocketAddr, bytes: &[u8]) -> (u16, String) {
    let mut stream = TcpStream::connect(addr).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("timeout");
    stream.write_all(bytes).expect("write");
    let mut buf = Vec::new();
    read_one_response(&mut stream, &mut buf)
}

fn read_one_response(stream: &mut TcpStream, buf: &mut Vec<u8>) -> (u16, String) {
    let mut tmp = [0u8; 4096];
    loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..pos]).into_owned();
            let status = head
                .lines()
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|s| s.parse::<u16>().ok())
                .expect("valid HTTP status");
            let cl = head
                .lines()
                .find_map(|line| {
                    let (k, v) = line.split_once(':')?;
                    k.eq_ignore_ascii_case("content-length")
                        .then(|| v.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or(0);
            let total = pos + 4 + cl;
            if buf.len() >= total {
                let body = String::from_utf8(buf[pos + 4..total].to_vec()).expect("utf8 body");
                buf.drain(..total);
                return (status, body);
            }
        }
        let n = stream.read(&mut tmp).expect("read response");
        assert!(n > 0, "unexpected EOF waiting for HTTP response");
        buf.extend_from_slice(&tmp[..n]);
    }
}

fn read_raw_bytes_response(stream: &mut TcpStream) -> (u16, Vec<u8>) {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..pos]).into_owned();
            let status = head
                .lines()
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|s| s.parse::<u16>().ok())
                .expect("status");
            let cl = head
                .lines()
                .find_map(|line| {
                    let (k, v) = line.split_once(':')?;
                    k.eq_ignore_ascii_case("content-length")
                        .then(|| v.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or(0);
            let total = pos + 4 + cl;
            if buf.len() >= total {
                return (status, buf[pos + 4..total].to_vec());
            }
        }
        let n = stream.read(&mut tmp).expect("read");
        assert!(n > 0, "unexpected EOF");
        buf.extend_from_slice(&tmp[..n]);
    }
}

fn http_get(addr: SocketAddr, path: &str) -> (u16, String) {
    let req = format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
    raw_request(addr, req.as_bytes())
}

fn http_post_json(addr: SocketAddr, path: &str, body: &str) -> (u16, String) {
    let req = format!(
        "POST {path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    raw_request(addr, req.as_bytes())
}

fn import_json(req_id: &str, csv: &str) -> String {
    let escaped = csv.replace('\r', "\\r").replace('\n', "\\n");
    format!("{{\"req_id\":\"{req_id}\",\"csv\":\"{escaped}\"}}")
}

fn read_h2_frame(stream: &mut TcpStream) -> H2Frame {
    let mut hdr = [0u8; 9];
    stream.read_exact(&mut hdr).expect("h2 frame header");
    let len = ((hdr[0] as usize) << 16) | ((hdr[1] as usize) << 8) | (hdr[2] as usize);
    let mut full = Vec::with_capacity(9 + len);
    full.extend_from_slice(&hdr);
    full.resize(9 + len, 0);
    stream.read_exact(&mut full[9..]).expect("h2 frame payload");
    H2Frame::decode(&full, DEFAULT_MAX_FRAME_SIZE)
        .expect("decode h2 frame")
        .0
}

struct H2TestClient {
    stream: TcpStream,
    enc: HpackEncoder,
    dec: HpackDecoder,
}

impl H2TestClient {
    fn connect(addr: SocketAddr) -> Self {
        let mut stream = TcpStream::connect(addr).expect("connect h2");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("timeout");
        stream.write_all(CLIENT_PREFACE).expect("preface");
        stream
            .write_all(&H2Frame::settings(&[], false).encode())
            .expect("settings");
        let _srv_settings = read_h2_frame(&mut stream);
        Self {
            stream,
            enc: HpackEncoder::new(4096),
            dec: HpackDecoder::new(4096),
        }
    }

    fn request(
        &mut self,
        stream_id: u32,
        method: &str,
        path: &str,
        content_type: Option<&str>,
        body: &[u8],
    ) -> (u16, Vec<u8>) {
        let mut headers = vec![(":method", method), (":path", path), (":scheme", "http")];
        if let Some(ct) = content_type {
            headers.push(("content-type", ct));
        }
        let block = self.enc.encode(&headers, false);
        self.stream
            .write_all(&H2Frame::headers(stream_id, block, body.is_empty(), true).encode())
            .expect("send h2 headers");
        if !body.is_empty() {
            self.stream
                .write_all(&H2Frame::data(stream_id, body.to_vec(), true).encode())
                .expect("send h2 data");
        }

        let mut status = 0u16;
        let mut out = Vec::new();
        loop {
            let frame = read_h2_frame(&mut self.stream);
            if frame.header.stream_id != stream_id {
                continue;
            }
            let ftype = H2FrameType::from_wire(frame.header.frame_type);
            let end = (frame.header.flags & 0x1) != 0;
            match ftype {
                Some(H2FrameType::Headers) => {
                    let decoded = self.dec.decode(&frame.payload).expect("decode h2 resp headers");
                    if let Some((_, v)) = decoded.iter().find(|(k, _)| k == ":status") {
                        status = v.parse::<u16>().expect("status int");
                    }
                    if end {
                        return (status, out);
                    }
                }
                Some(H2FrameType::Data) => {
                    out.extend_from_slice(&frame.payload);
                    if end {
                        return (status, out);
                    }
                }
                _ => {}
            }
        }
    }
}

#[test]
fn t01_slime_ffi_decide_all_codes() {
    assert_eq!(slime_ffi::decide_code(70, 500, None), 1);
    assert_eq!(slime_ffi::decide_code(70, 500, Some(500)), 2);
    assert_eq!(slime_ffi::decide_code(70, -50, None), 3);
    assert_eq!(slime_ffi::decide_code(70, -1, Some(10)), 3);
    assert_eq!(slime_ffi::decide_code(70, 501, Some(500)), 4);
}

#[test]
fn t02_slime_ffi_checked_add_overflow_bounds() {
    assert_eq!(slime_ffi::checked_add(7, 11), Some(18));
    assert_eq!(slime_ffi::checked_add(i64::MAX, 1), None);
    assert_eq!(slime_ffi::checked_add(i64::MIN, -1), None);
    assert_eq!(slime_ffi::checked_add(i64::MAX, 0), Some(i64::MAX));
}

#[test]
fn t03_slime_ffi_parse_line_edges() {
    assert_eq!(
        slime_ffi::parse_order_line(b"18446744073709551615,9223372036854775807\r", 1, 0),
        Ok((u64::MAX, i64::MAX))
    );
    assert_eq!(
        slime_ffi::parse_order_line(b"1,-9223372036854775808", 2, 0),
        Ok((1, i64::MIN))
    );
    assert!(slime_ffi::parse_order_line(b"18446744073709551616,1", 3, 0).is_err());
    assert!(slime_ffi::parse_order_line(b"1,-9223372036854775809", 4, 0).is_err());
    assert!(slime_ffi::parse_order_line(b"1,2,3", 5, 0).is_err());
    assert!(slime_ffi::parse_order_line(b"1234", 6, 0).is_err());
}

#[test]
fn t04_slime_ffi_req_id_and_idempotency() {
    assert!(slime_ffi::is_valid_req_id(b"A_b-09"));
    assert!(!slime_ffi::is_valid_req_id(b""));
    assert!(!slime_ffi::is_valid_req_id(&[b'a'; 65]));
    assert!(!slime_ffi::is_valid_req_id(b"bad/id"));

    let d1 = [7u8; 32];
    let mut d2 = [7u8; 32];
    d2[31] = 8;
    assert_eq!(slime_ffi::check_idempotency(None, &d1), Idempotency::Fresh);
    assert_eq!(slime_ffi::check_idempotency(Some(&d1), &d1), Idempotency::Replay);
    assert_eq!(slime_ffi::check_idempotency(Some(&d1), &d2), Idempotency::Conflict);
    assert_eq!(slime_ffi::check_idempotency(Some(&[1u8]), &d1), Idempotency::Conflict);
}

#[test]
fn t05_slime_ffi_tx_commit_status() {
    assert_eq!(slime_ffi::tx_commit_status(1, 50, 10, 100, 100), 200);
    assert_eq!(slime_ffi::tx_commit_status(2, i64::MAX, 10, 100, 1), 422);
    assert_eq!(slime_ffi::tx_commit_status(3, 50, 100, 100, 100), 504);

    let mut sum = ApplySummary::default();
    assert_eq!(slime_ffi::apply_row(&mut sum, 1, 500, None), 1);
    assert_eq!(slime_ffi::apply_row(&mut sum, 1, 500, Some(500)), 2);
    assert_eq!(slime_ffi::apply_row(&mut sum, 1, 501, Some(500)), 4);
    assert_eq!(slime_ffi::apply_row(&mut sum, 2, -10, None), 3);
    assert_eq!((sum.inserted, sum.unchanged, sum.review_conflicts, sum.rejected_negative, sum.total_cents), (1, 1, 1, 1, 500));
}

#[test]
fn t06_health_endpoint_bypass_queue() {
    let dir = TempDir::new("t06");
    let cfg = ServiceConfig {
        capacity: 1,
        deadline: Duration::from_secs(2),
        ..ServiceConfig::default()
    };
    let srv = OrderServer::start(&dir.path, 0, cfg).expect("start");
    let entered = Arc::new(AtomicBool::new(false));
    let release = Arc::new(AtomicBool::new(false));
    let e2 = Arc::clone(&entered);
    let r2 = Arc::clone(&release);
    srv.set_hooks(
        Some(Box::new(move || {
            e2.store(true, Ordering::Release);
            while !r2.load(Ordering::Acquire) {
                thread::sleep(Duration::from_millis(5));
            }
        })),
        None,
    );
    let addr = srv.addr();
    let t = thread::spawn(move || http_post_json(addr, "/import", &import_json("A", "7,7")));
    while !entered.load(Ordering::Acquire) {
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(http_get(addr, "/health"), (200, "{\"ok\":true}".to_owned()));
    release.store(true, Ordering::Release);
    assert_eq!(t.join().expect("join").0, 200);
}

#[test]
fn t07_unknown_order_and_request_404() {
    let dir = TempDir::new("t07");
    let srv = start_default(&dir);
    assert_eq!(http_get(srv.addr(), "/orders/7"), (404, "{\"error\":\"unknown_order\"}".to_owned()));
    assert_eq!(http_get(srv.addr(), "/requests/A"), (404, "{\"error\":\"unknown_request\"}".to_owned()));
    assert_eq!(http_get(srv.addr(), "/orders/notanumber"), (404, "{\"error\":\"not_found\"}".to_owned()));
    assert_eq!(http_get(srv.addr(), "/nope"), (404, "{\"error\":\"not_found\"}".to_owned()));
}

#[test]
fn t08_submit_lookup_order_and_request() {
    let dir = TempDir::new("t08");
    let srv = start_default(&dir);
    let expected = "{\"req_id\":\"example\",\"decisions\":[1,1,4,3],\"total_cents\":\"1750\"}";
    assert_eq!(
        http_post_json(srv.addr(), "/import", &import_json("example", "70,500\n71,1250\n70,501\n73,-50")),
        (200, expected.to_owned())
    );
    assert_eq!(http_get(srv.addr(), "/requests/example"), (200, expected.to_owned()));
    assert_eq!(http_get(srv.addr(), "/orders/70"), (200, "{\"id\":\"70\",\"cents\":\"500\"}".to_owned()));
    assert_eq!(http_get(srv.addr(), "/orders/0070"), (200, "{\"id\":\"70\",\"cents\":\"500\"}".to_owned()));
    assert_eq!(http_get(srv.addr(), "/orders/73"), (404, "{\"error\":\"unknown_order\"}".to_owned()));
}

#[test]
fn t09_leading_zeroes_and_crlf_preserve_identity() {
    let dir = TempDir::new("t09");
    let srv = start_default(&dir);
    let expected = "{\"req_id\":\"A\",\"decisions\":[1],\"total_cents\":\"7\"}";
    assert_eq!(http_post_json(srv.addr(), "/import", &import_json("A", "7,7")), (200, expected.to_owned()));
    assert_eq!(
        http_post_json(srv.addr(), "/import", "{\"csv\":\"007,07\\r\\n\",\"req_id\":\"A\"}"),
        (200, expected.to_owned())
    );
}

#[test]
fn t10_reordered_rows_conflict_409() {
    let dir = TempDir::new("t10");
    let srv = start_default(&dir);
    assert_eq!(http_post_json(srv.addr(), "/import", &import_json("R", "1,10\n2,20")).0, 200);
    assert_eq!(
        http_post_json(srv.addr(), "/import", &import_json("R", "2,20\n1,10")),
        (409, "{\"error\":\"payload_conflict\"}".to_owned())
    );
}

#[test]
fn t11_changed_payload_conflict_409() {
    let dir = TempDir::new("t11");
    let srv = start_default(&dir);
    assert_eq!(http_post_json(srv.addr(), "/import", &import_json("A", "7,7")).0, 200);
    assert_eq!(
        http_post_json(srv.addr(), "/import", &import_json("A", "7,8")),
        (409, "{\"error\":\"payload_conflict\"}".to_owned())
    );
}

#[test]
fn t12_non_insert_decisions_receipt_only() {
    let dir = TempDir::new("t12");
    let srv = start_default(&dir);
    assert_eq!(http_post_json(srv.addr(), "/import", &import_json("A", "7,7")).0, 200);
    let expected = "{\"req_id\":\"R1\",\"decisions\":[2,4,3],\"total_cents\":\"7\"}";
    assert_eq!(http_post_json(srv.addr(), "/import", &import_json("R1", "7,7\n7,9\n8,-5")), (200, expected.to_owned()));
    assert_eq!(http_get(srv.addr(), "/requests/R1"), (200, expected.to_owned()));
    assert_eq!(http_get(srv.addr(), "/orders/8").0, 404);
}

#[test]
fn t13_replay_preserves_original_total_after_later_writes() {
    let dir = TempDir::new("t13");
    let srv = start_default(&dir);
    let a = "{\"req_id\":\"A\",\"decisions\":[1],\"total_cents\":\"7\"}";
    let b = "{\"req_id\":\"B\",\"decisions\":[1],\"total_cents\":\"18\"}";
    assert_eq!(http_post_json(srv.addr(), "/import", &import_json("A", "7,7")), (200, a.to_owned()));
    assert_eq!(http_post_json(srv.addr(), "/import", &import_json("B", "11,11")), (200, b.to_owned()));
    assert_eq!(http_post_json(srv.addr(), "/import", &import_json("A", "7,7")), (200, a.to_owned()));
    assert_eq!(http_get(srv.addr(), "/requests/A"), (200, a.to_owned()));
}

#[test]
fn t14_concurrent_duplicate_submissions() {
    let dir = TempDir::new("t14");
    let srv = start_default(&dir);
    let addr = srv.addr();
    let expected = "{\"req_id\":\"A\",\"decisions\":[1],\"total_cents\":\"7\"}";
    let barrier = Arc::new(Barrier::new(8));
    let handles: Vec<_> = (0..8)
        .map(|_| {
            let b = Arc::clone(&barrier);
            thread::spawn(move || {
                b.wait();
                http_post_json(addr, "/import", &import_json("A", "7,7"))
            })
        })
        .collect();
    for h in handles {
        assert_eq!(h.join().expect("join"), (200, expected.to_owned()));
    }
    assert_eq!(http_post_json(addr, "/import", &import_json("B", "11,11")).1, "{\"req_id\":\"B\",\"decisions\":[1],\"total_cents\":\"18\"}");
}

#[test]
fn t15_concurrent_distinct_imports_linearizable() {
    let dir = TempDir::new("t15");
    let srv = start_default(&dir);
    let addr = srv.addr();
    let barrier = Arc::new(Barrier::new(16));
    let handles: Vec<_> = (1..=16u64)
        .map(|i| {
            let b = Arc::clone(&barrier);
            thread::spawn(move || {
                b.wait();
                http_post_json(addr, "/import", &import_json(&format!("r{i}"), &format!("{i},{}", i * 10)))
            })
        })
        .collect();
    for h in handles {
        assert_eq!(h.join().expect("join").0, 200);
    }
    let expected_sum: u64 = (1..=16u64).map(|i| i * 10).sum();
    let (_, body) = http_post_json(addr, "/import", &import_json("final", "999,1"));
    assert_eq!(
        body,
        format!("{{\"req_id\":\"final\",\"decisions\":[1],\"total_cents\":\"{}\"}}", expected_sum + 1)
    );
}

#[test]
fn t16_malformed_json_and_envelope_400() {
    let dir = TempDir::new("t16");
    let srv = start_default(&dir);
    for bad in [
        "{",
        "{\"req_id\":\"a\",\"req_id\":\"b\"}",
        "{\"req_id\":\"A\",\"csv\":[[]]}",
        "{\"req_id\":\"A\",\"csv\":\"1,1\",\"x\":\"y\"}",
        "{\"req_id\":\"A\",\"csv\":\"1,1\"} trailing",
    ] {
        assert_eq!(http_post_json(srv.addr(), "/import", bad), (400, "{\"error\":\"invalid_json\"}".to_owned()));
    }
    let raw = b"POST /import HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: 1\r\nConnection: close\r\n\r\n\xff";
    assert_eq!(raw_request(srv.addr(), raw), (400, "{\"error\":\"invalid_json\"}".to_owned()));
    assert_eq!(http_post_json(srv.addr(), "/import", &import_json("bad/id", "1,1")), (400, "{\"error\":\"invalid_req_id\"}".to_owned()));
}

#[test]
fn t17_invalid_csv_and_row_count_400() {
    let dir = TempDir::new("t17");
    let srv = start_default(&dir);
    for bad_csv in [
        "7,4\n1,2,3",
        "7,hi",
        "18446744073709551616,1",
        "1,-9223372036854775809",
        &format!("{},1", "0".repeat(64)),
    ] {
        assert_eq!(http_post_json(srv.addr(), "/import", &import_json("A", bad_csv)), (400, "{\"error\":\"invalid_csv\"}".to_owned()));
    }
    assert_eq!(http_post_json(srv.addr(), "/import", &import_json("A", "")), (400, "{\"error\":\"invalid_row_count\"}".to_owned()));
    assert_eq!(http_post_json(srv.addr(), "/import", &import_json("A", "\n")), (400, "{\"error\":\"invalid_row_count\"}".to_owned()));
    assert_eq!(
        http_post_json(srv.addr(), "/import", &import_json("A", &"1,2\n".repeat(257))),
        (400, "{\"error\":\"invalid_row_count\"}".to_owned())
    );
}

#[test]
fn t18_body_too_large_413_and_wrong_content_type_415() {
    let dir = TempDir::new("t18");
    let srv = start_default(&dir);
    let big = "x".repeat(16 * 1024 + 1);
    let req = format!(
        "POST /import HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{big}",
        big.len()
    );
    assert_eq!(raw_request(srv.addr(), req.as_bytes()), (413, "{\"error\":\"body_too_large\"}".to_owned()));

    let body = import_json("A", "7,7");
    let bad_ct = format!(
        "POST /import HTTP/1.1\r\nHost: localhost\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    assert_eq!(raw_request(srv.addr(), bad_ct.as_bytes()), (415, "{\"error\":\"expected_json\"}".to_owned()));
}

#[test]
fn pending_batch_applies_only_new_rows_to_existing_balance() {
    let dir = TempDir::new("pending_batch");
    let srv = start_default(&dir);
    assert_eq!(http_post_json(srv.addr(), "/import", &import_json("A", "1,4500")).0, 200);
    let body = import_json("B", "1,4500\n2,3000\n2,3000\n3,-1\n1,10");
    let expected = r#"{"req_id":"B","decisions":[2,1,2,3,4],"total_cents":"7500"}"#;
    for _ in 0..2 {
        assert_eq!(http_post_json(srv.addr(), "/import", &body), (200, expected.to_owned()));
    }
    assert_eq!(
        http_post_json(srv.addr(), "/import", &import_json("C", "3,1")),
        (200, r#"{"req_id":"C","decisions":[1],"total_cents":"7501"}"#.to_owned())
    );
}

#[test]
fn t19_total_overflow_422_rolls_back_atomically() {
    let dir = TempDir::new("t19");
    let srv = start_default(&dir);
    assert_eq!(
        http_post_json(srv.addr(), "/import", &import_json("A", "1,1\n2,9223372036854775807")),
        (422, "{\"error\":\"total_overflow\"}".to_owned())
    );
    assert_eq!(http_get(srv.addr(), "/orders/1").0, 404);
    assert_eq!(http_get(srv.addr(), "/requests/A").0, 404);

    assert_eq!(
        http_post_json(srv.addr(), "/import", &import_json("M", "10,9223372036854775807")).0,
        200
    );
    assert_eq!(
        http_post_json(srv.addr(), "/import", &import_json("B", "11,1")),
        (422, "{\"error\":\"total_overflow\"}".to_owned())
    );
    assert_eq!(http_get(srv.addr(), "/requests/B").0, 404);
}

#[test]
fn t20_max_u64_id_and_max_i64_cents_json_strings() {
    let dir = TempDir::new("t20");
    let srv = start_default(&dir);
    assert_eq!(
        http_post_json(srv.addr(), "/import", &import_json("MAX", "18446744073709551615,9223372036854775807")),
        (200, "{\"req_id\":\"MAX\",\"decisions\":[1],\"total_cents\":\"9223372036854775807\"}".to_owned())
    );
    assert_eq!(
        http_get(srv.addr(), "/orders/18446744073709551615"),
        (200, "{\"id\":\"18446744073709551615\",\"cents\":\"9223372036854775807\"}".to_owned())
    );
}

#[test]
fn t21_http1_keep_alive_multiple_requests() {
    let dir = TempDir::new("t21");
    let srv = start_default(&dir);
    let mut stream = TcpStream::connect(srv.addr()).expect("connect");
    stream.set_read_timeout(Some(Duration::from_secs(5))).expect("timeout");
    let mut buf = Vec::new();
    stream.write_all(b"GET /health HTTP/1.1\r\nHost: localhost\r\n\r\n").expect("w1");
    assert_eq!(read_one_response(&mut stream, &mut buf), (200, "{\"ok\":true}".to_owned()));
    let body = import_json("KA", "5,55");
    let post = format!(
        "POST /import HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(post.as_bytes()).expect("w2");
    assert_eq!(read_one_response(&mut stream, &mut buf).0, 200);
    stream.write_all(b"GET /orders/5 HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").expect("w3");
    assert_eq!(read_one_response(&mut stream, &mut buf), (200, "{\"id\":\"5\",\"cents\":\"55\"}".to_owned()));
}

#[test]
fn t22_http1_smuggling_cl_te_rejected() {
    let dir = TempDir::new("t22");
    let srv = start_default(&dir);
    let raw = b"POST /import HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: 4\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n";
    assert_eq!(raw_request(srv.addr(), raw), (400, "{\"error\":\"malformed_request\"}".to_owned()));
}

#[test]
fn t23_http1_conflicting_content_length_rejected() {
    let dir = TempDir::new("t23");
    let srv = start_default(&dir);
    let raw = b"POST /import HTTP/1.1\r\nHost: localhost\r\nContent-Length: 2\r\nContent-Length: 5\r\n\r\nhi";
    assert_eq!(raw_request(srv.addr(), raw), (400, "{\"error\":\"malformed_request\"}".to_owned()));
}

#[test]
fn t24_http1_unsupported_te_and_bad_cl_rejected() {
    let dir = TempDir::new("t24");
    let srv = start_default(&dir);
    assert_eq!(
        raw_request(srv.addr(), b"POST /import HTTP/1.1\r\nHost: localhost\r\nTransfer-Encoding: gzip\r\n\r\n").0,
        400
    );
    assert_eq!(
        raw_request(srv.addr(), b"POST /import HTTP/1.1\r\nHost: localhost\r\nContent-Length: +5\r\n\r\nhello").0,
        400
    );
    assert_eq!(
        raw_request(srv.addr(), b"GET /health HTTP/1.1\r\nBad Header: x\r\n\r\n").0,
        400
    );
}

#[test]
fn t25_http1_chunked_import_request_supported() {
    let dir = TempDir::new("t25");
    let srv = start_default(&dir);
    let body = import_json("CHK", "42,123");
    let chunked = slime_net::http1::encode_chunked(body.as_bytes(), 8);
    let mut req = b"POST /import HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n".to_vec();
    req.extend_from_slice(&chunked);
    assert_eq!(
        raw_request(srv.addr(), &req),
        (200, "{\"req_id\":\"CHK\",\"decisions\":[1],\"total_cents\":\"123\"}".to_owned())
    );
}

#[test]
fn t26_http1_header_limit_rejected() {
    let dir = TempDir::new("t26");
    let srv = start_default(&dir);
    let huge = format!("GET /health HTTP/1.1\r\nHost: localhost\r\nX-Pad: {}\r\n\r\n", "a".repeat(5000));
    assert_eq!(raw_request(srv.addr(), huge.as_bytes()), (431, "{\"error\":\"headers_too_large\"}".to_owned()));
}

#[test]
fn t27_slow_body_deadline_504() {
    let dir = TempDir::new("t27");
    let cfg = ServiceConfig {
        deadline: Duration::from_millis(200),
        ..ServiceConfig::default()
    };
    let srv = OrderServer::start(&dir.path, 0, cfg).expect("start");
    let mut stream = TcpStream::connect(srv.addr()).expect("connect");
    stream.set_read_timeout(Some(Duration::from_secs(2))).expect("timeout");
    stream
        .write_all(b"POST /import HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: 100\r\n\r\n{")
        .expect("write partial");
    let mut buf = Vec::new();
    assert_eq!(read_one_response(&mut stream, &mut buf), (504, "{\"error\":\"deadline\"}".to_owned()));
}

#[test]
fn t28_queue_full_backpressure_429() {
    let dir = TempDir::new("t28");
    let cfg = ServiceConfig {
        capacity: 1,
        deadline: Duration::from_secs(2),
        ..ServiceConfig::default()
    };
    let srv = OrderServer::start(&dir.path, 0, cfg).expect("start");
    let entered = Arc::new(AtomicBool::new(false));
    let release = Arc::new(AtomicBool::new(false));
    let e2 = Arc::clone(&entered);
    let r2 = Arc::clone(&release);
    srv.set_hooks(
        Some(Box::new(move || {
            e2.store(true, Ordering::Release);
            while !r2.load(Ordering::Acquire) {
                thread::sleep(Duration::from_millis(5));
            }
        })),
        None,
    );
    let addr = srv.addr();
    let t = thread::spawn(move || http_post_json(addr, "/import", &import_json("A", "7,7")));
    while !entered.load(Ordering::Acquire) {
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(http_post_json(addr, "/import", &import_json("B", "11,11")), (429, "{\"error\":\"queue_full\"}".to_owned()));
    release.store(true, Ordering::Release);
    assert_eq!(t.join().expect("join").0, 200);
}

#[test]
fn t29_os_store_restart_durability() {
    let dir = TempDir::new("t29");
    let a = "{\"req_id\":\"A\",\"decisions\":[1],\"total_cents\":\"7\"}";
    {
        let srv = start_default(&dir);
        assert_eq!(http_post_json(srv.addr(), "/import", &import_json("A", "7,7")), (200, a.to_owned()));
        srv.stop();
    }
    let srv2 = start_default(&dir);
    assert_eq!(http_get(srv2.addr(), "/requests/A"), (200, a.to_owned()));
    assert_eq!(http_get(srv2.addr(), "/orders/7"), (200, "{\"id\":\"7\",\"cents\":\"7\"}".to_owned()));
    assert_eq!(http_post_json(srv2.addr(), "/import", &import_json("A", "7,7")), (200, a.to_owned()));
    assert_eq!(
        http_post_json(srv2.addr(), "/import", &import_json("B", "11,11")),
        (200, "{\"req_id\":\"B\",\"decisions\":[1],\"total_cents\":\"18\"}".to_owned())
    );
}

#[test]
fn t30_os_store_truncated_wal_tail_recovery() {
    let dir = TempDir::new("t30");
    {
        let srv = start_default(&dir);
        assert_eq!(http_post_json(srv.addr(), "/import", &import_json("A", "7,7")).0, 200);
        srv.stop();
    }
    let mut wal = OpenOptions::new().append(true).open(dir.path.join("wal.log")).expect("open wal");
    wal.write_all(b"SLMF\x02\x00\x00\x00").expect("append torn tail");
    wal.sync_all().expect("sync");
    drop(wal);

    let srv2 = start_default(&dir);
    assert!(srv2.stats().expect("stats").discarded_tail_bytes > 0);
    assert_eq!(http_get(srv2.addr(), "/orders/7"), (200, "{\"id\":\"7\",\"cents\":\"7\"}".to_owned()));
    assert_eq!(http_post_json(srv2.addr(), "/import", &import_json("B", "11,11")).1, "{\"req_id\":\"B\",\"decisions\":[1],\"total_cents\":\"18\"}");
}

#[test]
fn t31_os_store_corrupted_wal_crc_recovery() {
    let dir = TempDir::new("t31");
    {
        let srv = start_default(&dir);
        assert_eq!(http_post_json(srv.addr(), "/import", &import_json("A", "7,7")).0, 200);
        assert_eq!(http_post_json(srv.addr(), "/import", &import_json("B", "11,11")).0, 200);
        srv.stop();
    }
    let wal_path = dir.path.join("wal.log");
    let mut bytes = fs::read(&wal_path).expect("read wal");
    let last = bytes.len() - 1;
    bytes[last] ^= 0xff;
    fs::write(&wal_path, bytes).expect("write corrupt wal");

    let srv2 = start_default(&dir);
    assert!(srv2.stats().expect("stats").discarded_tail_bytes > 0);
    assert_eq!(http_get(srv2.addr(), "/orders/7").0, 200);
    assert_eq!(http_get(srv2.addr(), "/orders/11").0, 404);
    assert_eq!(http_post_json(srv2.addr(), "/import", &import_json("B", "11,11")).1, "{\"req_id\":\"B\",\"decisions\":[1],\"total_cents\":\"18\"}");
}

#[test]
fn t32_os_store_cow_snapshot_checkpoint_and_reopen() {
    let dir = TempDir::new("t32");
    {
        let srv = start_default(&dir);
        assert_eq!(http_post_json(srv.addr(), "/import", &import_json("A", "7,7")).0, 200);
        assert_eq!(http_post_json(srv.addr(), "/import", &import_json("B", "11,11")).0, 200);
        let cp = srv.checkpoint().expect("checkpoint");
        assert!(cp >= 2);
        assert!(dir.path.join("snapshot.cow").is_file());
        srv.stop();
    }
    let srv2 = start_default(&dir);
    let stats = srv2.stats().expect("stats");
    assert!(stats.snapshot_entries >= 4);
    assert_eq!(http_get(srv2.addr(), "/orders/7").0, 200);
    assert_eq!(http_get(srv2.addr(), "/orders/11").0, 200);
    assert_eq!(http_get(srv2.addr(), "/requests/A").1, "{\"req_id\":\"A\",\"decisions\":[1],\"total_cents\":\"7\"}");
}

#[test]
fn t33_mem_store_sigkill_before_sync_rolls_back() {
    let mut eng = OrderEngine::open(MemStoreFs::new()).expect("open");
    let req_a = parse_import_body(import_json("A", "7,7").as_bytes()).expect("parse A");
    let req_b = parse_import_body(import_json("B", "11,11").as_bytes()).expect("parse B");
    assert!(eng.import(&req_a, Instant::now() + Duration::from_secs(2)).is_ok());

    eng.fs_mut().fail_next_sync = true;
    assert_eq!(eng.import(&req_b, Instant::now() + Duration::from_secs(2)), Err(Problem::new(503, "storage_unavailable")));
    let mut fs = eng.into_fs();
    fs.simulate_sigkill(Some(10));

    let recovered = OrderEngine::open(fs).expect("reopen");
    assert!(recovered.get_order("7", Instant::now() + Duration::from_secs(2)).is_ok());
    assert_eq!(recovered.get_order("11", Instant::now() + Duration::from_secs(2)), Err(Problem::new(404, "unknown_order")));
    assert_eq!(recovered.get_request("B", Instant::now() + Duration::from_secs(2)), Err(Problem::new(404, "unknown_request")));
}

#[test]
fn t34_mem_store_enospc_and_sync_failure_503() {
    let mut eng = OrderEngine::open(MemStoreFs::new()).expect("open");
    let req_a = parse_import_body(import_json("A", "7,7").as_bytes()).expect("parse A");
    eng.fs_mut().enospc_partial_bytes = Some(12);
    assert_eq!(eng.import(&req_a, Instant::now() + Duration::from_secs(2)), Err(Problem::new(503, "storage_unavailable")));
    assert_eq!(eng.get_order("7", Instant::now() + Duration::from_secs(2)), Err(Problem::new(404, "unknown_order")));
    assert!(eng.import(&req_a, Instant::now() + Duration::from_secs(2)).is_ok());
}

#[test]
fn t35_lost_reply_after_commit_resolved_by_retry_and_lookup() {
    let dir = TempDir::new("t35");
    let cfg = ServiceConfig {
        deadline: Duration::from_millis(150),
        ..ServiceConfig::default()
    };
    let srv = OrderServer::start(&dir.path, 0, cfg).expect("start");
    let fired = Arc::new(AtomicBool::new(false));
    let f2 = Arc::clone(&fired);
    srv.set_hooks(
        None,
        Some(Box::new(move || {
            if !f2.swap(true, Ordering::AcqRel) {
                thread::sleep(Duration::from_millis(250));
            }
        })),
    );
    let expected = "{\"req_id\":\"A\",\"decisions\":[1],\"total_cents\":\"7\"}";
    assert_eq!(http_post_json(srv.addr(), "/import", &import_json("A", "7,7")), (504, "{\"error\":\"deadline\"}".to_owned()));
    assert_eq!(http_get(srv.addr(), "/requests/A"), (200, expected.to_owned()));
    assert_eq!(http_post_json(srv.addr(), "/import", &import_json("A", "7,7")), (200, expected.to_owned()));
}

#[test]
fn t36_graceful_shutdown_drains_in_flight_tx() {
    let dir = TempDir::new("t36");
    let srv = start_default(&dir);
    let entered = Arc::new(AtomicBool::new(false));
    let release = Arc::new(AtomicBool::new(false));
    let e2 = Arc::clone(&entered);
    let r2 = Arc::clone(&release);
    srv.set_hooks(
        Some(Box::new(move || {
            e2.store(true, Ordering::Release);
            while !r2.load(Ordering::Acquire) {
                thread::sleep(Duration::from_millis(5));
            }
        })),
        None,
    );
    let addr = srv.addr();
    let t = thread::spawn(move || http_post_json(addr, "/import", &import_json("A", "7,7")));
    while !entered.load(Ordering::Acquire) {
        thread::sleep(Duration::from_millis(5));
    }
    let stopper = thread::spawn(move || srv.stop());
    thread::sleep(Duration::from_millis(30));
    release.store(true, Ordering::Release);
    assert_eq!(t.join().expect("client").0, 200);
    stopper.join().expect("stop");

    let srv2 = start_default(&dir);
    assert_eq!(http_get(srv2.addr(), "/orders/7"), (200, "{\"id\":\"7\",\"cents\":\"7\"}".to_owned()));
}

#[test]
fn t37_http2_loopback_health_import_lookup() {
    let dir = TempDir::new("t37");
    let srv = start_default(&dir);
    let mut h2 = H2TestClient::connect(srv.addr());

    let (st, body) = h2.request(1, "GET", "/health", None, &[]);
    assert_eq!((st, body.as_slice()), (200, &b"{\"ok\":true}"[..]));

    let payload = import_json("H2A", "77,770");
    let expected = "{\"req_id\":\"H2A\",\"decisions\":[1],\"total_cents\":\"770\"}";
    let (st2, body2) = h2.request(3, "POST", "/import", Some("application/json"), payload.as_bytes());
    assert_eq!((st2, String::from_utf8(body2).expect("utf8")), (200, expected.to_owned()));

    let (st3, body3) = h2.request(5, "GET", "/orders/77", None, &[]);
    assert_eq!((st3, String::from_utf8(body3).expect("utf8")), (200, "{\"id\":\"77\",\"cents\":\"770\"}".to_owned()));

    let (st4, body4) = h2.request(7, "GET", "/requests/H2A", None, &[]);
    assert_eq!((st4, String::from_utf8(body4).expect("utf8")), (200, expected.to_owned()));
}

#[test]
fn t38_websocket_loopback_upgrade_ping_import_close() {
    let dir = TempDir::new("t38");
    let srv = start_default(&dir);
    let mut stream = TcpStream::connect(srv.addr()).expect("connect");
    stream.set_read_timeout(Some(Duration::from_secs(5))).expect("timeout");
    let key = "dGhlIHNhbXBsZSBub25jZQ==";
    let upgrade = format!(
        "GET /ws HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
    );
    stream.write_all(upgrade.as_bytes()).expect("upgrade");
    let mut buf = Vec::new();
    let mut tmp = [0u8; 1024];
    loop {
        let n = stream.read(&mut tmp).expect("read handshake");
        buf.extend_from_slice(&tmp[..n]);
        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }
    let head = String::from_utf8_lossy(&buf);
    assert!(head.starts_with("HTTP/1.1 101 "));
    assert!(head.contains(&ws_accept_key(key)));
    buf.clear();

    let mask = [0x11, 0x22, 0x33, 0x44];
    let ping = WsFrame { fin: true, opcode: WsOpcode::Ping, payload: b"hi".to_vec() };
    stream.write_all(&ping.encode(Some(mask))).expect("send ping");
    let mut rbuf = [0u8; 256];
    let n = stream.read(&mut rbuf).expect("read pong");
    let (pong, _) = WsFrame::decode(&rbuf[..n], &WsConfig::client(4096)).expect("decode pong");
    assert_eq!((pong.opcode, pong.payload.as_slice()), (WsOpcode::Pong, &b"hi"[..]));

    let msg = import_json("WSA", "9,99");
    let txt = WsFrame { fin: true, opcode: WsOpcode::Text, payload: msg.into_bytes() };
    stream.write_all(&txt.encode(Some(mask))).expect("send import");
    let n2 = stream.read(&mut rbuf).expect("read import reply");
    let (reply, _) = WsFrame::decode(&rbuf[..n2], &WsConfig::client(4096)).expect("decode reply");
    assert_eq!(reply.opcode, WsOpcode::Text);
    assert_eq!(String::from_utf8(reply.payload).expect("utf8"), "{\"req_id\":\"WSA\",\"decisions\":[1],\"total_cents\":\"99\"}");

    let close = WsFrame { fin: true, opcode: WsOpcode::Close, payload: 1000u16.to_be_bytes().to_vec() };
    stream.write_all(&close.encode(Some(mask))).expect("send close");
    let n3 = stream.read(&mut rbuf).expect("read close echo");
    let (close_reply, _) = WsFrame::decode(&rbuf[..n3], &WsConfig::client(4096)).expect("decode close");
    assert_eq!(close_reply.opcode, WsOpcode::Close);
}

#[test]
fn t39_rpc_loopback_http1_and_h2_iface_check() {
    let dir = TempDir::new("t39");
    let srv = start_default(&dir);
    let good_digest = iface_digest();
    let bad_digest = IfaceDigest::from_iface_json(b"{\"service\":\"Wrong\",\"version\":\"9.9.9\"}");

    let env_ok = RpcEnvelope {
        request_id: 1,
        iface_digest: good_digest,
        method: "OrderService.import".to_owned(),
        idempotency_key: Some("RPC1".to_owned()),
        auth_token: None,
        payload: import_json("RPC1", "8,88").into_bytes(),
    };
    let req_bytes = env_ok.to_http1_bytes().expect("rpc http1 bytes");
    let mut s1 = TcpStream::connect(srv.addr()).expect("connect");
    s1.write_all(&req_bytes).expect("write rpc");
    let (st, raw_resp) = read_raw_bytes_response(&mut s1);
    assert_eq!(st, 200);
    let resp = RpcResponse::decode_binary(&raw_resp).expect("decode rpc resp");
    assert_eq!(resp.result.expect("rpc ok"), b"{\"req_id\":\"RPC1\",\"decisions\":[1],\"total_cents\":\"88\"}");

    let env_bad = RpcEnvelope {
        request_id: 2,
        iface_digest: bad_digest,
        method: "OrderService.health".to_owned(),
        idempotency_key: None,
        auth_token: None,
        payload: Vec::new(),
    };
    let mut s2 = TcpStream::connect(srv.addr()).expect("connect");
    s2.write_all(&env_bad.to_http1_bytes().expect("bad bytes")).expect("write bad rpc");
    let (_, raw_bad) = read_raw_bytes_response(&mut s2);
    let resp_bad = RpcResponse::decode_binary(&raw_bad).expect("decode bad");
    assert!(matches!(resp_bad.result, Err(RpcError::Remote { ref code, .. }) if code == "E_RPC_IFACE_MISMATCH"));

    // Also verify RPC over live HTTP/2 stream.
    let mut h2 = H2TestClient::connect(srv.addr());
    let env_get = RpcEnvelope {
        request_id: 3,
        iface_digest: good_digest,
        method: "OrderService.get_order".to_owned(),
        idempotency_key: None,
        auth_token: None,
        payload: b"8".to_vec(),
    };
    let (h2_st, h2_body) = h2.request(
        1,
        "POST",
        "/__slime_rpc/OrderService.get_order",
        Some("application/x-slime-rpc"),
        &env_get.encode_binary(),
    );
    assert_eq!(h2_st, 200);
    let h2_rpc = RpcResponse::decode_binary(&h2_body).expect("decode h2 rpc");
    assert_eq!(h2_rpc.result.expect("h2 rpc ok"), b"{\"id\":\"8\",\"cents\":\"88\"}");
}

#[test]
fn h2_oversized_frame_header_disconnects_immediately() {
    let dir = TempDir::new("t40");
    let srv = start_default(&dir);
    let mut sock = TcpStream::connect(srv.addr()).expect("connect");
    sock.set_read_timeout(Some(Duration::from_secs(2))).expect("timeout");
    sock.write_all(CLIENT_PREFACE).expect("preface");
    // 9-byte H2 frame header declaring 0x00ffffff (16 MiB) payload > default max_frame_size (16 KiB).
    let huge_hdr = [0xffu8, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01];
    sock.write_all(&huge_hdr).expect("huge frame hdr");
    // Read server SETTINGS preface then assert EOF (closed promptly without buffering 16 MiB).
    let mut buf = [0u8; 256];
    let mut saw_eof = false;
    for _ in 0..8 {
        match sock.read(&mut buf) {
            Ok(0) => {
                saw_eof = true;
                break;
            }
            Ok(_) => continue,
            Err(_) => {
                saw_eof = true;
                break;
            }
        }
    }
    assert!(saw_eof, "server must close connection on oversized H2 frame header");
}
