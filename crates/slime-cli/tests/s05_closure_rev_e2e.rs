//! Independent adversarial E2E tests for S05 closure (`std/http.slime`):
//! - Connection pool stale server close (idempotent retry vs non-idempotent POST no-retry)
//! - Connection pool 101 Switching Protocols & EOF-framed response reuse hazard
//! - Connection pool max_idle / max_idle_per_host / zero-limit / implicit TTL expiry
//! - Connection pool response smuggling/desync (immediate trailing bytes, delayed TCP bytes, delayed TLS bytes, chunked trailing bytes, HEAD trailing bytes)
//! - DNS/connect deadline expiry and huge-timeout overflow safety
//! - Streaming request chunk boundaries (empty, all-empty, 1-byte, interleaved empty, exact max_body_bytes, max_body_bytes+1, server mid-stream abort, 307/308 reject, 303 redirect + strip cross-origin auth, Connection: close)
//! - Server write_response_to_stream boundaries (0, 2047, 2048, 2049, 65536, header validation)

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn temp_dir(label: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "slime_s05_clos_rev_{label}_{}_{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |t| t.as_nanos())
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir");
    d
}

fn build_native(dir: &Path, name: &str, main_src: &str) -> PathBuf {
    let pkg = dir.join(name);
    fs::create_dir_all(pkg.join("src")).expect("mkdir src");
    fs::write(
        pkg.join("slime.toml"),
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n"),
    )
    .expect("write slime.toml");
    fs::write(pkg.join("src/main.slime"), main_src).expect("write main.slime");
    let out_dir = dir.join("out");
    fs::create_dir_all(&out_dir).expect("mkdir out");
    let build = Command::new(slime_bin())
        .args(["build", "--target", "native", "--release", "-o"])
        .arg(&out_dir)
        .arg(&pkg)
        .output()
        .expect("slime build");
    assert!(
        build.status.success(),
        "build failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    out_dir.join(name)
}

#[test]
fn s05_closure_rev_pool_smuggling_dns_and_streaming_e2e() {
    let dir = temp_dir("e2e");
    let main_slime = r#"use std.http.{
    HttpConnPool, HttpPoolOptions, HttpClientOptions, HttpError, ByteChunkIter, VecChunkIter,
    default_client_options, default_pool_options, default_server_options, get_bytes_with, post_stream,
    write_response_to_stream, HttpServerResp, HttpServerReq, HttpHandler, serve
}

struct BoundSrv {}
impl HttpHandler for BoundSrv {
    fn handle(self, req: HttpServerReq) -> HttpServerResp {
        let n = if req.path.as_str() == "/b0" { 0usize }
            else if req.path.as_str() == "/b2047" { 2047usize }
            else if req.path.as_str() == "/b2048" { 2048usize }
            else if req.path.as_str() == "/b2049" { 2049usize }
            else { 65536usize }
        let mut body: Vec<u8> = Vec.with_capacity(n)
        let mut i = 0usize
        while i < n { body.push((i % 251usize).to_u8()); i = i + 1usize }
        HttpServerResp { status: 200u32, content_type: String.from("application/octet-stream"), extra_headers: String.from("X-Test: ok"), body }
    }
}

fn parse_u32_str(s: str) -> Option<u32> {
    let b = s.as_bytes()
    if b.len() == 0usize { return None }
    let mut acc = 0u32
    let mut i = 0usize
    while i < b.len() {
        if b[i] < 48u8 || b[i] > 57u8 { return None }
        acc = acc * 10u32 + (b[i] - 48u8).to_u32()
        i = i + 1usize
    }
    Some(acc)
}

struct EmptyThenDataIter {
    step: u32,
}

impl ByteChunkIter for EmptyThenDataIter {
    fn next_chunk(mut self) -> Option<Vec<u8>> {
        let s = self.step
        self.step = s + 1u32
        if s == 0u32 { return Some(Vec.new()) }
        if s == 1u32 {
            let mut v: Vec<u8> = Vec.new()
            v.push(65u8)
            return Some(v)
        }
        if s == 2u32 { return Some(Vec.new()) }
        if s == 3u32 {
            let mut v: Vec<u8> = Vec.new()
            v.push(66u8); v.push(67u8)
            return Some(v)
        }
        if s == 4u32 { return Some(Vec.new()) }
        None
    }
}

struct AllEmptyIter {
    left: u32,
}

impl ByteChunkIter for AllEmptyIter {
    fn next_chunk(mut self) -> Option<Vec<u8>> {
        if self.left == 0u32 { return None }
        self.left = self.left - 1u32
        Some(Vec.new())
    }
}

struct TwoChunkIter {
    step: u32,
    sz: usize,
    b: u8,
}

impl ByteChunkIter for TwoChunkIter {
    fn next_chunk(mut self) -> Option<Vec<u8>> {
        let s = self.step
        self.step = s + 1u32
        if s >= 2u32 { return None }
        let mut v: Vec<u8> = Vec.with_capacity(self.sz)
        let mut i = 0usize
        while i < self.sz { v.push(self.b); i = i + 1usize }
        Some(v)
    }
}

fn err_tag(e: HttpError) -> str {
    match e {
        HttpError.InvalidUrl => "InvalidUrl",
        HttpError.Denied => "Denied",
        HttpError.DnsFailed => "DnsFailed",
        HttpError.ConnectFailed => "ConnectFailed",
        HttpError.TlsVerifyFailed => "TlsVerifyFailed",
        HttpError.Timeout => "Timeout",
        HttpError.HeaderLimit => "HeaderLimit",
        HttpError.BodyLimit => "BodyLimit",
        HttpError.Malformed => "Malformed",
        HttpError.IoError(_) => "IoError",
    }
}

fn bytes_eq_str(b: [u8], s: str) -> bool {
    let sb = s.as_bytes()
    if b.len() != sb.len() { return false }
    let mut i = 0usize
    while i < b.len() {
        if b[i] != sb[i] { return false }
        i = i + 1usize
    }
    true
}

fn sleep_ms(ms: u64) uses { Clock } {
    let target = Clock.deadline_after_ns(ms * 1000000u64)
    while Clock.now_ns() < target {
    }
}

// Checkout is only meaningful once the server finished the delayed write.
// Keep the idle interval and require independent confirmation from the peer.
fn wait_for_delayed_write() uses { Clock, Process } {
    sleep_ms(120u64)
    let ready = match Process.stdin_readline() {
        Some(line) => line.as_str() == "sent",
        None => false,
    }
    if !ready { Process.exit(3i32) }
}

fn main() uses { Net, Http, Tls, Clock, Console, Process } {
    if Process.arg_count() < 3u32 {
        Console.eprintln("usage: <mode> <port> [arg2]")
        Process.exit(2i32)
    }
    let mode_s = Process.arg(1u32)
    let port_s = Process.arg(2u32)
    let mode = mode_s.as_str()
    let port = port_s.as_str()

    if mode == "post_no_retry" {
        let mut url = String.from("http://127.0.0.1:")
        url.push_str(port)
        url.push_str("/x")
        let mut opts = default_client_options()
        opts.read_timeout_ms = 1000u64
        opts.write_timeout_ms = 1000u64
        let mut pool = HttpConnPool.new()
        let r1_ok = match pool.get(url.as_str(), opts) {
            Ok(p) => p.body.as_str() == "first",
            Err(_) => false,
        }
        if !r1_ok {
            println("FAIL:r1")
            pool.close()
            return
        }
        // Server keeps socket healthy through poll_ready, reads POST, then closes without replying.
        let mut opts2 = default_client_options()
        opts2.read_timeout_ms = 1000u64
        opts2.write_timeout_ms = 1000u64
        match pool.post(url.as_str(), "text/plain", "hi", opts2) {
            Ok(p) => {
                let mut s = String.from("OK:")
                s.push_str(p.body.as_str())
                println(s.as_str())
            }
            Err(e) => {
                let mut s = String.from("ERR:")
                s.push_str(err_tag(e))
                println(s.as_str())
            }
        }
        pool.close()
        return
    }

    if mode == "stale_twice" {
        let mut url = String.from("http://127.0.0.1:")
        url.push_str(port)
        url.push_str("/x")
        let mut opts = default_client_options()
        opts.read_timeout_ms = 1000u64
        let mut pool = HttpConnPool.new()
        let _ = pool.get(url.as_str(), opts)
        sleep_ms(120u64)
        let mut opts2 = default_client_options()
        opts2.read_timeout_ms = 1000u64
        match pool.get(url.as_str(), opts2) {
            Ok(p) => { println("OK"); let _ = p }
            Err(e) => {
                let mut s = String.from("ERR:")
                s.push_str(err_tag(e))
                println(s.as_str())
            }
        }
        pool.close()
        return
    }

    if mode == "reuse_101" {
        let mut url = String.from("http://127.0.0.1:")
        url.push_str(port)
        url.push_str("/ws")
        let mut opts = default_client_options()
        opts.read_timeout_ms = 1000u64
        let mut pool = HttpConnPool.new()
        match pool.get(url.as_str(), opts) {
            Ok(p) => {
                let mut s = String.from("R1:")
                s.push_str(p.status.to_string().as_str())
                s.push_str(":idle=")
                s.push_str(pool.idle_len().to_string().as_str())
                println(s.as_str())
            }
            Err(e) => { println(err_tag(e)) }
        }
        pool.close()
        return
    }

    if mode == "reuse_eof_tls" {
        let ca_s = Process.arg(3u32)
        let ca = ca_s.as_str()
        let mut url = String.from("https://127.0.0.1:")
        url.push_str(port)
        url.push_str("/eof")
        let mut opts = default_client_options()
        opts.read_timeout_ms = 1000u64
        opts.ca_pem_path = String.from(ca)
        // Explicitly enable TLS pooling to prove EOF-framed responses still cannot enter the pool.
        let mut pool = HttpConnPool.with_limits(HttpPoolOptions { max_idle: 4usize, max_idle_per_host: 4usize, idle_timeout_ms: 5000u64, enable_tls_pooling: true })
        match pool.get(url.as_str(), opts) {
            Ok(p) => {
                let mut s = String.from("R1:")
                s.push_str(p.body.as_str())
                s.push_str(":ka=")
                s.push_str(if p.keep_alive { "1" } else { "0" })
                s.push_str(":idle=")
                s.push_str(pool.idle_len().to_string().as_str())
                println(s.as_str())
            }
            Err(e) => {
                let mut s = String.from("R1_ERR:")
                s.push_str(err_tag(e))
                println(s.as_str())
            }
        }
        pool.close()
        return
    }

    if mode == "smuggle_delayed_tcp" {
        let mut url = String.from("http://127.0.0.1:")
        url.push_str(port)
        url.push_str("/sm")
        let mut opts = default_client_options()
        opts.read_timeout_ms = 1000u64
        let mut pool = HttpConnPool.new()
        let r1 = pool.get(url.as_str(), opts)
        wait_for_delayed_write()
        let mut opts2 = default_client_options()
        opts2.read_timeout_ms = 1000u64
        let r2 = pool.get(url.as_str(), opts2)
        match (r1, r2) {
            (Ok(p1), Ok(p2)) => {
                let mut s = String.from("R1=");
                s.push_str(p1.body.as_str());
                s.push_str(",R2=");
                s.push_str(p2.body.as_str());
                println(s.as_str())
            }
            _ => { println("ERR") }
        }
        pool.close()
        return
    }

    if mode == "reuse_clean_tls" {
        let ca_s = Process.arg(3u32)
        let ca = ca_s.as_str()
        let mut url = String.from("https://127.0.0.1:")
        url.push_str(port)
        url.push_str("/clean")
        let mut opts = default_client_options()
        opts.read_timeout_ms = 1000u64
        opts.ca_pem_path = String.from(ca)
        let mut pool = HttpConnPool.new()
        let r1 = pool.get(url.as_str(), opts)
        let idle1 = pool.idle_len()
        sleep_ms(30u64)
        let mut opts2 = default_client_options()
        opts2.read_timeout_ms = 1000u64
        opts2.ca_pem_path = String.from(ca)
        let r2 = pool.get(url.as_str(), opts2)
        let idle2 = pool.idle_len()
        match (r1, r2) {
            (Ok(p1), Ok(p2)) => {
                let mut s = String.from("R1=");
                s.push_str(p1.body.as_str());
                s.push_str(",R2=");
                s.push_str(p2.body.as_str());
                s.push_str(",i1=");
                s.push_str(idle1.to_string().as_str());
                s.push_str(",i2=");
                s.push_str(idle2.to_string().as_str());
                println(s.as_str())
            }
            _ => { println("ERR") }
        }
        pool.close()
        return
    }

    if mode == "smuggle_delayed_tls" {
        let ca_s = Process.arg(3u32)
        let ca = ca_s.as_str()
        let mut url = String.from("https://127.0.0.1:")
        url.push_str(port)
        url.push_str("/sm")
        let mut opts = default_client_options()
        opts.read_timeout_ms = 1000u64
        opts.ca_pem_path = String.from(ca)
        let mut pool = HttpConnPool.new()
        let r1 = pool.get(url.as_str(), opts)
        wait_for_delayed_write()
        let mut opts2 = default_client_options()
        opts2.read_timeout_ms = 1000u64
        opts2.ca_pem_path = String.from(ca)
        let r2 = pool.get(url.as_str(), opts2)
        match (r1, r2) {
            (Ok(p1), Ok(p2)) => {
                let mut s = String.from("R1=");
                s.push_str(p1.body.as_str());
                s.push_str(",R2=");
                s.push_str(p2.body.as_str());
                println(s.as_str())
            }
            _ => { println("ERR") }
        }
        pool.close()
        return
    }

    if mode == "smuggle_imm_chunk_head" {
        let mut pool = HttpConnPool.new()
        let mut u1 = String.from("http://127.0.0.1:"); u1.push_str(port); u1.push_str("/chunk")
        let mut o1 = default_client_options(); o1.read_timeout_ms = 1000u64
        let c1 = pool.get(u1.as_str(), o1)
        let idle1 = pool.idle_len()
        let mut u2 = String.from("http://127.0.0.1:"); u2.push_str(port); u2.push_str("/head")
        let mut o2 = default_client_options(); o2.read_timeout_ms = 1000u64
        let h1 = pool.head(u2.as_str(), o2)
        let idle2 = pool.idle_len()
        match (c1, h1) {
            (Ok(p1), Ok(p2)) => {
                let mut s = String.from("C1="); s.push_str(p1.body.as_str())
                s.push_str(",i1="); s.push_str(idle1.to_string().as_str())
                s.push_str(",H1="); s.push_str(p2.content_length.to_string().as_str())
                s.push_str(",i2="); s.push_str(idle2.to_string().as_str())
                println(s.as_str())
            }
            _ => { println("ERR") }
        }
        pool.close()
        return
    }

    if mode == "max_idle_caps" {
        let p2_s = Process.arg(3u32)
        let p3_s = Process.arg(4u32)
        let p2 = p2_s.as_str()
        let p3 = p3_s.as_str()
        let mut pool = HttpConnPool.with_limits(HttpPoolOptions { max_idle: 2usize, max_idle_per_host: 1usize, idle_timeout_ms: 5000u64, enable_tls_pooling: false })
        let mut u1 = String.from("http://127.0.0.1:"); u1.push_str(port); u1.push_str("/ok")
        let mut u2 = String.from("http://127.0.0.1:"); u2.push_str(p2); u2.push_str("/ok")
        let mut u3 = String.from("http://127.0.0.1:"); u3.push_str(p3); u3.push_str("/ok")
        let _ = pool.get(u1.as_str(), default_client_options())
        let i1 = pool.idle_len()
        let _ = pool.get(u2.as_str(), default_client_options())
        let i2 = pool.idle_len()
        let _ = pool.get(u3.as_str(), default_client_options())
        let i3 = pool.idle_len()
        let mut pool0 = HttpConnPool.with_limits(HttpPoolOptions { max_idle: 0usize, max_idle_per_host: 1usize, idle_timeout_ms: 5000u64, enable_tls_pooling: false })
        let _ = pool0.get(u1.as_str(), default_client_options())
        let i0 = pool0.idle_len()
        pool0.close()
        let mut s = String.from("i1="); s.push_str(i1.to_string().as_str())
        s.push_str(",i2="); s.push_str(i2.to_string().as_str())
        s.push_str(",i3="); s.push_str(i3.to_string().as_str())
        s.push_str(",i0="); s.push_str(i0.to_string().as_str())
        println(s.as_str())
        pool.close()
        return
    }

    if mode == "ttl_implicit" {
        let mut pool = HttpConnPool.with_limits(HttpPoolOptions { max_idle: 4usize, max_idle_per_host: 4usize, idle_timeout_ms: 80u64, enable_tls_pooling: false })
        let mut u = String.from("http://127.0.0.1:"); u.push_str(port); u.push_str("/ok")
        let _ = pool.get(u.as_str(), default_client_options())
        let t0 = Clock.now_ns()
        sleep_ms(160u64)
        let elapsed_ms = (Clock.now_ns() - t0) / 1000000u64
        // Call get directly WITHOUT calling evict_expired() first.
        match pool.get(u.as_str(), default_client_options()) {
            Ok(_) => {
                let mut s = String.from("OK:slept="); s.push_str(elapsed_ms.to_string().as_str())
                println(s.as_str())
            }
            Err(e) => { println(err_tag(e)) }
        }
        pool.close()
        return
    }

    if mode == "conn_close_hdr" {
        let mut pool = HttpConnPool.new()
        let mut u = String.from("http://127.0.0.1:"); u.push_str(port); u.push_str("/ok")
        let mut o = default_client_options()
        o.headers = String.from("Connection: keep-alive, close\r\n")
        let _ = pool.get(u.as_str(), o)
        let mut s = String.from("idle="); s.push_str(pool.idle_len().to_string().as_str())
        println(s.as_str())
        pool.close()
        return
    }

    if mode == "huge_timeout" {
        let mut u = String.from("http://127.0.0.1:"); u.push_str(port); u.push_str("/ok")
        let mut o = default_client_options()
        o.dns_timeout_ms = 18446744073709551615u64
        o.connect_timeout_ms = 18446744073709551615u64
        o.read_timeout_ms = 18446744073709551615u64
        o.write_timeout_ms = 18446744073709551615u64
        match get_bytes_with(u.as_str(), o) {
            Ok(p) => {
                let mut s = String.from("OK:"); s.push_str(p.status.to_string().as_str())
                println(s.as_str())
            }
            Err(e) => {
                let mut s = String.from("ERR:"); s.push_str(err_tag(e))
                println(s.as_str())
            }
        }
        return
    }

    if mode == "dns_deadline_short" {
        let mut o = default_client_options()
        o.dns_timeout_ms = 10000u64
        o.connect_timeout_ms = 120u64
        let t0 = Clock.now_ns()
        let res = get_bytes_with("http://198.51.100.1:81/slow", o)
        let ms = (Clock.now_ns() - t0) / 1000000u64
        let tag = match res { Ok(_) => "OK", Err(e) => err_tag(e) }
        let mut s = String.from(tag)
        s.push_str(":ms=")
        s.push_str(ms.to_string().as_str())
        println(s.as_str())
        return
    }

    if mode == "stream_edges" {
        let mut pool = HttpConnPool.new()
        let mut base = String.from("http://127.0.0.1:"); base.push_str(port)

        // 1. All-empty chunks -> server gets empty body
        let mut u1 = base.clone(); u1.push_str("/echo")
        let mut o1 = default_client_options(); o1.read_timeout_ms = 1000u64
        let r1 = pool.post_stream(u1.as_str(), "application/octet-stream", mut AllEmptyIter { left: 3u32 }, o1)
        let ok1 = match r1 { Ok(p) => p.status == 200u32 && p.body.len() == 0usize, Err(_) => false }

        // 2. Interleaved empty + non-empty -> "ABC"
        let mut u2 = base.clone(); u2.push_str("/echo")
        let mut o2 = default_client_options(); o2.read_timeout_ms = 1000u64
        let r2 = pool.post_stream(u2.as_str(), "application/octet-stream", mut EmptyThenDataIter { step: 0u32 }, o2)
        let ok2 = match r2 { Ok(p) => p.status == 200u32 && bytes_eq_str(p.body.as_slice(), "ABC"), Err(_) => false }

        // 3. Exact max_body_bytes (10) succeeds
        let mut u3 = base.clone(); u3.push_str("/echo")
        let mut o3 = default_client_options(); o3.read_timeout_ms = 1000u64; o3.max_body_bytes = 10u32
        let r3 = pool.post_stream(u3.as_str(), "application/octet-stream", mut TwoChunkIter { step: 0u32, sz: 5usize, b: 88u8 }, o3)
        let ok3 = match r3 { Ok(p) => p.body.len() == 10usize, Err(_) => false }

        // 4. max_body_bytes + 1 (12 > 10) fails BodyLimit and does NOT pool dead half-sent socket
        let mut u4 = base.clone(); u4.push_str("/echo")
        let mut o4 = default_client_options(); o4.read_timeout_ms = 1000u64; o4.max_body_bytes = 10u32
        let idle_before = pool.idle_len()
        let r4 = pool.post_stream(u4.as_str(), "application/octet-stream", mut TwoChunkIter { step: 0u32, sz: 6usize, b: 89u8 }, o4)
        let ok4 = match r4 { Err(HttpError.BodyLimit) => true, _ => false }
        let idle_after = pool.idle_len()

        // 5. Caller Transfer-Encoding rejected
        let mut o5 = default_client_options(); o5.headers = String.from("Transfer-Encoding: gzip\r\n")
        let r5 = post_stream(u1.as_str(), "text/plain", mut AllEmptyIter { left: 0u32 }, o5)
        let ok5 = match r5 { Err(HttpError.Malformed) => true, _ => false }

        // 6. 307 and 308 rejected on stream
        let mut u6 = base.clone(); u6.push_str("/r307")
        let mut o6 = default_client_options(); o6.read_timeout_ms = 1000u64
        let ok6 = match pool.post_stream(u6.as_str(), "text/plain", mut AllEmptyIter { left: 0u32 }, o6) { Err(HttpError.Malformed) => true, _ => false }
        let mut u7 = base.clone(); u7.push_str("/r308")
        let mut o7 = default_client_options(); o7.read_timeout_ms = 1000u64
        let ok7 = match pool.post_stream(u7.as_str(), "text/plain", mut AllEmptyIter { left: 0u32 }, o7) { Err(HttpError.Malformed) => true, _ => false }

        // 7. 303 redirect follows as GET
        let mut u8 = base.clone(); u8.push_str("/r303")
        let mut o8 = default_client_options(); o8.read_timeout_ms = 1000u64
        let ok8 = match pool.post_stream(u8.as_str(), "text/plain", mut EmptyThenDataIter { step: 0u32 }, o8) {
            Ok(p) => p.status == 200u32 && bytes_eq_str(p.body.as_slice(), "got-303"),
            Err(_) => false,
        }

        // 8. Mid-stream abort returns Err cleanly
        let mut u9 = base.clone(); u9.push_str("/abort")
        let mut o9 = default_client_options(); o9.read_timeout_ms = 500u64; o9.write_timeout_ms = 500u64
        let mut big: Vec<u8> = Vec.with_capacity(131072usize)
        let mut bi = 0usize
        while bi < 131072usize { big.push(65u8); bi = bi + 1usize }
        let ok9 = match post_stream(u9.as_str(), "application/octet-stream", mut VecChunkIter.new(take big, 16384usize), o9) {
            Err(_) => true,
            Ok(_) => false,
        }

        let mut s = String.new()
        s.push_str(if ok1 { "1" } else { "0" })
        s.push_str(if ok2 { "1" } else { "0" })
        s.push_str(if ok3 { "1" } else { "0" })
        s.push_str(if ok4 && idle_before >= 1usize && idle_after == 0usize { "1" } else { "0" })
        s.push_str(if ok5 { "1" } else { "0" })
        s.push_str(if ok6 && ok7 { "1" } else { "0" })
        s.push_str(if ok8 { "1" } else { "0" })
        s.push_str(if ok9 { "1" } else { "0" })
        println(s.as_str())
        pool.close()
        return
    }

    if mode == "write_resp_srv" {
        let mut opts = default_server_options()
        opts.read_timeout_ms = 1000u64
        opts.write_timeout_ms = 1000u64
        opts.keep_alive = true
        let mut addr = String.from("127.0.0.1:")
        addr.push_str(port)
        let _ = serve(addr.as_str(), opts, BoundSrv {})
        return
    }

    if mode == "write_resp_reject" {
        let p_u32 = match parse_u32_str(port) { Some(v) => v, None => { Process.exit(2i32); return } }
        let mut st = match Net.tcp_connect_host_phased("127.0.0.1", p_u32, 0u64, 1000000000u64) {
            Ok(x) => x,
            Err(_) => { Console.eprintln("connect_err"); Process.exit(1i32); return }
        }
        let peer_ok = match st.peer_addr() {
            Ok(pa) => pa.port() == p_u32,
            Err(_) => false,
        }
        let r_bad_st = write_response_to_stream(mut st, HttpServerResp { status: 99u32, content_type: String.from("text/plain"), extra_headers: String.new(), body: Vec.new() }, true, 1000u64)
        let r_bad_ct = write_response_to_stream(mut st, HttpServerResp { status: 200u32, content_type: String.from("text/plain\r\nX: 1"), extra_headers: String.new(), body: Vec.new() }, true, 1000u64)
        let r_bad_eh = write_response_to_stream(mut st, HttpServerResp { status: 200u32, content_type: String.from("text/plain"), extra_headers: String.from("Content-Length: 5\r\n"), body: Vec.new() }, true, 1000u64)
        let r_bad_te = write_response_to_stream(mut st, HttpServerResp { status: 200u32, content_type: String.from("text/plain"), extra_headers: String.from("Transfer-Encoding: chunked\r\n"), body: Vec.new() }, true, 1000u64)
        let r_bad_lf = write_response_to_stream(mut st, HttpServerResp { status: 200u32, content_type: String.from("text/plain"), extra_headers: String.from("X-A: 1\nX-B: 2\r\n"), body: Vec.new() }, true, 1000u64)
        let r_no_crlf = write_response_to_stream(mut st, HttpServerResp { status: 200u32, content_type: String.from("text/plain"), extra_headers: String.from("X-No-Crlf: 1"), body: Vec.new() }, false, 1000u64)
        let _ = st.close()
        let mut s = String.new()
        s.push_str(match r_bad_st { Err(HttpError.Malformed) => "1", _ => "0" })
        s.push_str(match r_bad_ct { Err(HttpError.Malformed) => "1", _ => "0" })
        s.push_str(match r_bad_eh { Err(HttpError.Malformed) => "1", _ => "0" })
        s.push_str(match r_bad_te { Err(HttpError.Malformed) => "1", _ => "0" })
        s.push_str(match r_bad_lf { Err(HttpError.Malformed) => "1", _ => "0" })
        s.push_str(match r_no_crlf { Ok(_) => "1", _ => "0" })
        s.push_str(if peer_ok { "1" } else { "0" })
        println(s.as_str())
        return
    }

    Console.eprintln("unknown mode")
    Process.exit(2i32)
}
"#;
    let bin = build_native(&dir, "s05_clos_rev", main_slime);

    let py_script = r#"
import os, socket, ssl, subprocess, sys, tempfile, threading, time

bin_path = sys.argv[1]

def run_bin(args, grant, stdin=None):
    env = dict(os.environ, SLIME_GRANT_NET=grant)
    p = subprocess.run([bin_path] + args, env=env, stdin=stdin, capture_output=True, text=True, timeout=15)
    return p.returncode, p.stdout.strip(), p.stderr.strip()

def read_req(conn, timeout=2.0):
    conn.settimeout(timeout)
    buf = b""
    while b"\r\n\r\n" not in buf:
        ch = conn.recv(65536)
        if not ch:
            return None, None, b""
        buf += ch
    he = buf.index(b"\r\n\r\n")
    head = buf[:he].decode("latin1")
    rest = buf[he+4:]
    lines = head.split("\r\n")
    req_line = lines[0]
    hdrs = {}
    for l in lines[1:]:
        if ":" in l:
            k, v = l.split(":", 1)
            hdrs[k.strip().lower()] = v.strip()
    if "chunked" in hdrs.get("transfer-encoding", "").lower():
        out = bytearray()
        pos = 0
        while True:
            while b"\r\n" not in rest[pos:]:
                ch = conn.recv(65536)
                if not ch:
                    return req_line, hdrs, bytes(out)
                rest += ch
            le = rest.index(b"\r\n", pos)
            sz = int(rest[pos:le].split(b";", 1)[0].strip(), 16)
            pos = le + 2
            if sz == 0:
                while b"\r\n" not in rest[pos:]:
                    ch = conn.recv(65536)
                    if not ch:
                        break
                    rest += ch
                break
            while len(rest) < pos + sz + 2:
                ch = conn.recv(65536)
                if not ch:
                    return req_line, hdrs, bytes(out)
                rest += ch
            out += rest[pos:pos+sz]
            pos += sz + 2
        return req_line, hdrs, bytes(out)
    cl = int(hdrs.get("content-length", "0"))
    while len(rest) < cl:
        ch = conn.recv(65536)
        if not ch:
            break
        rest += ch
    return req_line, hdrs, rest[:cl]

def mk_cert(d):
    key = os.path.join(d, "k.pem")
    cert = os.path.join(d, "c.pem")
    cfg = os.path.join(d, "o.cnf")
    with open(cfg, "w") as f:
        f.write("[req]\ndistinguished_name=dn\nx509_extensions=ext\nprompt=no\n[dn]\nCN=127.0.0.1\n[ext]\nsubjectAltName=IP:127.0.0.1\nbasicConstraints=CA:TRUE\n")
    subprocess.check_call(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1", "-keyout", key, "-out", cert, "-config", cfg], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    return key, cert

def srv_once(handler):
    ls = socket.socket()
    ls.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    ls.bind(("127.0.0.1", 0))
    ls.listen(16)
    ls.settimeout(5.0)
    port = ls.getsockname()[1]
    stats = {"accepts": 0}
    def loop():
        deadline = time.time() + 4.0
        while time.time() < deadline:
            try:
                c, _ = ls.accept()
            except socket.timeout:
                continue
            except OSError:
                break
            stats["accepts"] += 1
            threading.Thread(target=handler, args=(c, stats), daemon=True).start()
    t = threading.Thread(target=loop, daemon=True)
    t.start()
    return ls, port, stats

def run_delayed(mode, handler, *args):
    # sendall and the client run on different schedulers. A timer on one
    # cannot establish the completion of a write on the other.
    ls, port, stats = srv_once(handler)
    reader, writer = os.pipe()
    with ls, os.fdopen(reader, "rb") as ready, os.fdopen(writer, "wb", buffering=0) as sent:
        stats["sent"] = sent
        rc, out, err = run_bin([mode, str(port), *args], f"connect:127.0.0.1:{port}", stdin=ready)
        return rc, out, err, stats["accepts"]

results = {}

# 1. Non-idempotent POST must NOT retry when server closes after receiving POST bytes on reused socket.
def h_post_no_retry(c, stats):
    with c:
        rl, _, _ = read_req(c)
        if rl is None: return
        if stats["accepts"] == 1:
            c.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nfirst")
            # Read POST on same keep-alive socket, then close without replying.
            read_req(c, timeout=1.0)
            return
        c.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\n\r\nretried")
ls, p, st = srv_once(h_post_no_retry)
rc, out, err = run_bin(["post_no_retry", str(p)], f"connect:127.0.0.1:{p}")
ls.close()
results["post_no_retry"] = (rc, out, err, st["accepts"])

# 2. Stale twice must stop after 1 retry (accepts == 2, Err).
def h_stale_twice(c, stats):
    with c:
        rl, _, _ = read_req(c)
        if rl is None: return
        if stats["accepts"] == 1:
            c.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
            return
        # On retry socket, close without replying!
        return
ls, p, st = srv_once(h_stale_twice)
rc, out, err = run_bin(["stale_twice", str(p)], f"connect:127.0.0.1:{p}")
ls.close()
results["stale_twice"] = (rc, out, err, st["accepts"])

# 3. 101 Switching Protocols must NOT be pooled!
def h_101(c, stats):
    with c:
        read_req(c)
        c.sendall(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n")
        time.sleep(0.3)
ls, p, st = srv_once(h_101)
rc, out, err = run_bin(["reuse_101", str(p)], f"connect:127.0.0.1:{p}")
ls.close()
results["reuse_101"] = (rc, out, err, st["accepts"])

# 4. TLS EOF-framed HTTP/1.1 response must NOT be pooled!
with tempfile.TemporaryDirectory() as td:
    key, cert = mk_cert(td)
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ctx.load_cert_chain(cert, key)
    def h_eof_tls(c, stats):
        try:
            with ctx.wrap_socket(c, server_side=True) as sc:
                read_req(sc)
                sc.sendall(b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\n\r\neof-body")
        except OSError:
            pass
    ls, p, st = srv_once(h_eof_tls)
    rc, out, err = run_bin(["reuse_eof_tls", str(p), cert], f"connect:127.0.0.1:{p}")
    ls.close()
    results["reuse_eof_tls"] = (rc, out, err, st["accepts"])

    # 4b. Clean TLS 1.3 keep-alive reuse with default-on enable_tls_pooling = true!
    def h_clean_tls(c, stats):
        try:
            with ctx.wrap_socket(c, server_side=True) as sc:
                for idx in ("one", "two"):
                    rl, _, _ = read_req(sc)
                    if rl is None: return
                    body = idx.encode()
                    sc.sendall(f"HTTP/1.1 200 OK\r\nContent-Length: {len(body)}\r\n\r\n".encode() + body)
                time.sleep(0.15)
        except OSError:
            pass
    ls, p, st = srv_once(h_clean_tls)
    rc, out, err = run_bin(["reuse_clean_tls", str(p), cert], f"connect:127.0.0.1:{p}")
    ls.close()
    results["reuse_clean_tls"] = (rc, out, err, st["accepts"])

    # 5. Delayed smuggled response over TLS 1.3!
    def h_smuggle_tls(c, stats):
        try:
            with ctx.wrap_socket(c, server_side=True) as sc:
                rl, _, _ = read_req(sc)
                if rl is None: return
                if stats["accepts"] == 1:
                    sc.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\ngood")
                    sc.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
                    time.sleep(0.02)
                    sc.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nevil")
                    stats["sent"].write(b"sent\n")
                    time.sleep(0.5)
                else:
                    sc.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nfresh")
                    time.sleep(0.2)
        except OSError:
            pass
    results["smuggle_delayed_tls"] = run_delayed("smuggle_delayed_tls", h_smuggle_tls, cert)

# 6. Delayed smuggled response over plain TCP!
def h_smuggle_tcp(c, stats):
    with c:
        rl, _, _ = read_req(c)
        if rl is None: return
        if stats["accepts"] == 1:
            c.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\ngood")
            c.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
            time.sleep(0.02)
            c.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nevil")
            stats["sent"].write(b"sent\n")
            time.sleep(0.5)
        else:
            c.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nfresh")
            time.sleep(0.2)
results["smuggle_delayed_tcp"] = run_delayed("smuggle_delayed_tcp", h_smuggle_tcp)

# 7. Immediate trailing bytes on chunked & HEAD responses must NOT pool.
def h_imm(c, stats):
    with c:
        rl, _, _ = read_req(c)
        if rl is None: return
        if " /chunk " in rl:
            c.sendall(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\ngood\r\n0\r\n\r\nSMUGGLE")
        else:
            c.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nevil")
        time.sleep(0.2)
ls, p, st = srv_once(h_imm)
rc, out, err = run_bin(["smuggle_imm_chunk_head", str(p)], f"connect:127.0.0.1:{p}")
ls.close()
results["smuggle_imm_chunk_head"] = (rc, out, err, st["accepts"])

# 8. max_idle=2 caps across 3 origins, max_idle=0 stores 0.
def h_ok(c, stats):
    with c:
        while True:
            rl, _, _ = read_req(c)
            if rl is None: break
            c.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
ls1, p1, st1 = srv_once(h_ok)
ls2, p2, st2 = srv_once(h_ok)
ls3, p3, st3 = srv_once(h_ok)
rc, out, err = run_bin(["max_idle_caps", str(p1), str(p2), str(p3)], f"connect:127.0.0.1:{p1},connect:127.0.0.1:{p2},connect:127.0.0.1:{p3}")
ls1.close(); ls2.close(); ls3.close()
results["max_idle_caps"] = (rc, out, err, (st1["accepts"], st2["accepts"], st3["accepts"]))

# 9. Implicit TTL expiry (without calling evict_expired).
ls, p, st = srv_once(h_ok)
rc, out, err = run_bin(["ttl_implicit", str(p)], f"connect:127.0.0.1:{p}")
ls.close()
results["ttl_implicit"] = (rc, out, err, st["accepts"])

# 10. Connection: keep-alive, close must NOT pool.
ls, p, st = srv_once(h_ok)
rc, out, err = run_bin(["conn_close_hdr", str(p)], f"connect:127.0.0.1:{p}")
ls.close()
results["conn_close_hdr"] = (rc, out, err, st["accepts"])

# 11. Huge timeout (u64 overflow check).
ls, p, st = srv_once(h_ok)
rc, out, err = run_bin(["huge_timeout", str(p)], f"connect:127.0.0.1:{p}")
ls.close()
results["huge_timeout"] = (rc, out, err, st["accepts"])

# 12. Phased IP-literal connect honors tight connect_timeout_ms (120ms vs 10s dns_timeout_ms).
rc, out, err = run_bin(["dns_deadline_short", "81"], "connect:198.51.100.1:81")
results["dns_deadline_short"] = (rc, out, err)

# 13. Stream edges (all-empty, interleaved empty, exact max, max+1, TE reject, 307/308, 303, abort).
def h_stream(c, stats):
    with c:
        while True:
            rl, hdrs, body = read_req(c)
            if rl is None: break
            if " /echo " in rl:
                resp = f"HTTP/1.1 200 OK\r\nContent-Length: {len(body)}\r\n\r\n".encode() + body
                c.sendall(resp)
            elif " /r307 " in rl:
                c.sendall(b"HTTP/1.1 307 Temporary Redirect\r\nLocation: /dest\r\nContent-Length: 0\r\n\r\n")
            elif " /r308 " in rl:
                c.sendall(b"HTTP/1.1 308 Permanent Redirect\r\nLocation: /dest\r\nContent-Length: 0\r\n\r\n")
            elif " /r303 " in rl:
                c.sendall(b"HTTP/1.1 303 See Other\r\nLocation: /dest\r\nContent-Length: 0\r\n\r\n")
            elif " /dest " in rl:
                c.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\n\r\ngot-303")
            elif " /abort " in rl:
                return
            else:
                c.sendall(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")
ls, p, st = srv_once(h_stream)
rc, out, err = run_bin(["stream_edges", str(p)], f"connect:127.0.0.1:{p}")
ls.close()
results["stream_edges"] = (rc, out, err, st["accepts"])

# 14. write_response_to_stream reject + missing trailing CRLF check.
def h_drain(c, stats):
    with c:
        data = b""
        while True:
            ch = c.recv(4096)
            if not ch: break
            data += ch
        stats["data"] = data
ls, p, st = srv_once(h_drain)
rc, out, err = run_bin(["write_resp_reject", str(p)], f"connect:127.0.0.1:{p}")
ls.close()
time.sleep(0.05)
wire = st.get("data", b"")
results["write_resp_reject"] = (rc, out, err, b"X-No-Crlf: 1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n" in wire)

# 15. write_response_to_stream server body boundaries: 0, 2047, 2048, 2049, 65536.
tmp_s = socket.socket()
tmp_s.bind(("127.0.0.1", 0))
srv_p = tmp_s.getsockname()[1]
tmp_s.close()
srv_proc = subprocess.Popen([bin_path, "write_resp_srv", str(srv_p)], env=dict(os.environ, SLIME_GRANT_NET=f"listen:127.0.0.1:{srv_p}"), stdout=subprocess.PIPE, stderr=subprocess.PIPE)
try:
    for _ in range(40):
        try:
            with socket.create_connection(("127.0.0.1", srv_p), timeout=0.2):
                break
        except OSError:
            time.sleep(0.05)
    ok_bounds = []
    for path, want_len in [("/b0", 0), ("/b2047", 2047), ("/b2048", 2048), ("/b2049", 2049), ("/b65536", 65536)]:
        with socket.create_connection(("127.0.0.1", srv_p), timeout=2.0) as c:
            c.sendall(f"GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n".encode())
            raw = b""
            while True:
                ch = c.recv(65536)
                if not ch: break
                raw += ch
            he = raw.index(b"\r\n\r\n")
            body = raw[he+4:]
            want = bytes((i % 251) for i in range(want_len))
            ok_bounds.append(b"X-Test: ok\r\n" in raw[:he] and body == want)
    results["write_resp_srv_bounds"] = ok_bounds
finally:
    srv_proc.kill()
    srv_proc.wait()

for k, v in results.items():
    print(f"{k}: {v}")
"#;
    let script_path = dir.join("driver.py");
    fs::write(&script_path, py_script).expect("write driver.py");
    let out = Command::new("python3")
        .arg(&script_path)
        .arg(&bin)
        .output()
        .expect("run python3 driver");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    println!("=== DRIVER STDOUT ===\n{stdout}\n=== DRIVER STDERR ===\n{stderr}");
    let _ = fs::remove_dir_all(&dir);
    assert!(out.status.success(), "driver failed: {stderr}");

    // Print summary & assert strict security/correctness invariants.
    let mut defects = Vec::new();
    let pnr = stdout.lines().find(|l| l.starts_with("post_no_retry:")).unwrap_or("");
    if !pnr.contains("ERR:") || !pnr.ends_with(", 1)") {
        defects.push(format!("post_no_retry: {pnr}"));
    }
    let stw = stdout.lines().find(|l| l.starts_with("stale_twice:")).unwrap_or("");
    if !stw.contains("ERR:Malformed") || !stw.ends_with(", 2)") {
        defects.push(format!("stale_twice: {stw}"));
    }
    let r101 = stdout.lines().find(|l| l.starts_with("reuse_101:")).unwrap_or("");
    if !r101.contains(":idle=0") {
        defects.push(format!("reuse_101_pooled_upgraded_socket: {r101}"));
    }
    let reof = stdout.lines().find(|l| l.starts_with("reuse_eof_tls:")).unwrap_or("");
    if !reof.contains(":ka=0:idle=0") {
        defects.push(format!("reuse_eof_tls_pooled_closed_socket: {reof}"));
    }
    let sm_tcp = stdout.lines().find(|l| l.starts_with("smuggle_delayed_tcp:")).unwrap_or("");
    if !sm_tcp.contains("R1=good,R2=fresh") || !sm_tcp.ends_with(", 2)") {
        defects.push(format!("smuggle_delayed_tcp: {sm_tcp}"));
    }
    let rct = stdout.lines().find(|l| l.starts_with("reuse_clean_tls:")).unwrap_or("");
    if !rct.contains("R1=one,R2=two,i1=1,i2=1") || !rct.ends_with(", 1)") {
        defects.push(format!("reuse_clean_tls: {rct}"));
    }
    let sm_tls = stdout.lines().find(|l| l.starts_with("smuggle_delayed_tls:")).unwrap_or("");
    if !sm_tls.contains("R1=good,R2=fresh") || !sm_tls.ends_with(", 2)") {
        defects.push(format!("smuggle_delayed_tls_desync: {sm_tls}"));
    }
    let sm_imm = stdout.lines().find(|l| l.starts_with("smuggle_imm_chunk_head:")).unwrap_or("");
    if !sm_imm.contains("C1=good,i1=0,H1=4,i2=0") {
        defects.push(format!("smuggle_imm_chunk_head: {sm_imm}"));
    }
    let caps = stdout.lines().find(|l| l.starts_with("max_idle_caps:")).unwrap_or("");
    if !caps.contains("i1=1,i2=2,i3=2,i0=0") {
        defects.push(format!("max_idle_caps: {caps}"));
    }
    let ttl = stdout.lines().find(|l| l.starts_with("ttl_implicit:")).unwrap_or("");
    if !ttl.contains("'OK:slept=") || !ttl.ends_with(", 2)") {
        defects.push(format!("ttl_implicit: {ttl}"));
    }
    let cch = stdout.lines().find(|l| l.starts_with("conn_close_hdr:")).unwrap_or("");
    if !cch.contains("idle=0") {
        defects.push(format!("conn_close_hdr: {cch}"));
    }
    let ht = stdout.lines().find(|l| l.starts_with("huge_timeout:")).unwrap_or("");
    if !ht.contains("'OK:200'") {
        defects.push(format!("huge_timeout_overflow: {ht}"));
    }
    let dns = stdout.lines().find(|l| l.starts_with("dns_deadline_short:")).unwrap_or("");
    if !dns.contains("Timeout") {
        defects.push(format!("dns_deadline_short: {dns}"));
    }
    let se = stdout.lines().find(|l| l.starts_with("stream_edges:")).unwrap_or("");
    if !se.contains("'11111111'") {
        defects.push(format!("stream_edges: {se}"));
    }
    let wrr = stdout.lines().find(|l| l.starts_with("write_resp_reject:")).unwrap_or("");
    if !wrr.contains("'1111111'") || !wrr.ends_with(", True)") {
        defects.push(format!("write_resp_reject: {wrr}"));
    }
    let wrb = stdout.lines().find(|l| l.starts_with("write_resp_srv_bounds:")).unwrap_or("");
    if !wrb.contains("[True, True, True, True, True]") {
        defects.push(format!("write_resp_srv_bounds: {wrb}"));
    }

    assert!(defects.is_empty(), "DEFECTS FOUND:\n{}", defects.join("\n"));
}
