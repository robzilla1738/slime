//! Loopback HTTP/1.1 throughput benchmark comparing `order_service` (`slime-net` +
//! `slime-store` + compiled Slime domain) against a minimal baseline `std::net::TcpListener`
//! Rust HTTP/1.1 server on the same host.

use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::server::{OrderServer, ServiceConfig};

#[derive(Debug)]
struct BenchStats {
    req_per_sec: f64,
    p50_us: f64,
    p95_us: f64,
}

fn temp_dir(label: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("slime_os_bench_{label}_{nanos}"));
    let _ = fs::remove_dir_all(&dir);
    let _ = fs::create_dir_all(&dir);
    dir
}

fn start_baseline_rust(log_path: std::path::PathBuf) -> (SocketAddr, Arc<AtomicBool>, thread::JoinHandle<()>) {
    let listener = match TcpListener::bind(("127.0.0.1", 0)) {
        Ok(l) => l,
        Err(e) => panic!("bind baseline: {e}"),
    };
    let addr = match listener.local_addr() {
        Ok(a) => a,
        Err(e) => panic!("baseline addr: {e}"),
    };
    let stop = Arc::new(AtomicBool::new(false));
    let stop_flag = Arc::clone(&stop);

    let handle = thread::spawn(move || {
        for incoming in listener.incoming() {
            if stop_flag.load(Ordering::Acquire) {
                break;
            }
            let Ok(mut stream) = incoming else {
                continue;
            };
            let _ = stream.set_nodelay(true);
            let log = log_path.clone();
            let flag = Arc::clone(&stop_flag);
            thread::spawn(move || {
                let mut buf = [0u8; 4096];
                let mut filled = 0usize;
                loop {
                    if flag.load(Ordering::Acquire) {
                        return;
                    }
                    let Ok(n) = stream.read(&mut buf[filled..]) else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    filled += n;
                    while let Some(head_end) = buf[..filled].windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = &buf[..head_end];
                        let body_start = head_end + 4;
                        let is_health = head.starts_with(b"GET /health ");
                        if is_health {
                            let resp = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\n\r\n{\"ok\":true}";
                            if stream.write_all(resp).is_err() {
                                return;
                            }
                            buf.copy_within(body_start..filled, 0);
                            filled -= body_start;
                            continue;
                        }
                        let cl = std::str::from_utf8(head)
                            .ok()
                            .and_then(|s| {
                                s.split("\r\n").find_map(|line| {
                                    let (k, v) = line.split_once(':')?;
                                    k.eq_ignore_ascii_case("content-length")
                                        .then(|| v.trim().parse::<usize>().ok())
                                        .flatten()
                                })
                            })
                            .unwrap_or(0);
                        let end = body_start + cl;
                        if filled < end {
                            break;
                        }
                        let body = &buf[body_start..end];
                        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&log) {
                            let _ = f.write_all(body);
                            let _ = f.write_all(b"\n");
                            let _ = f.sync_all();
                        }
                        let reply = br#"{"req_id":"bench","decisions":[1],"total_cents":"1"}"#;
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
                            reply.len()
                        );
                        if stream.write_all(resp.as_bytes()).is_err() || stream.write_all(reply).is_err() {
                            return;
                        }
                        buf.copy_within(end..filled, 0);
                        filled -= end;
                    }
                }
            });
        }
    });
    (addr, stop, handle)
}

fn read_one_http_response(stream: &mut TcpStream, buf: &mut Vec<u8>) {
    let mut tmp = [0u8; 4096];
    loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = std::str::from_utf8(&buf[..pos]).unwrap_or("");
            let cl = head
                .split("\r\n")
                .find_map(|line| {
                    let (k, v) = line.split_once(':')?;
                    k.eq_ignore_ascii_case("content-length")
                        .then(|| v.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or(0);
            let total = pos + 4 + cl;
            if buf.len() >= total {
                buf.drain(..total);
                return;
            }
        }
        let n = match stream.read(&mut tmp) {
            Ok(0) => panic!("unexpected EOF in benchmark"),
            Ok(n) => n,
            Err(e) => panic!("read error in benchmark: {e}"),
        };
        buf.extend_from_slice(&tmp[..n]);
    }
}

fn run_health_bench(addr: SocketAddr, warmup: usize, iters: usize) -> BenchStats {
    let mut stream = match TcpStream::connect(addr) {
        Ok(s) => s,
        Err(e) => panic!("connect: {e}"),
    };
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let req = b"GET /health HTTP/1.1\r\nHost: localhost\r\n\r\n";
    let mut buf = Vec::with_capacity(1024);

    for _ in 0..warmup {
        let _ = stream.write_all(req);
        read_one_http_response(&mut stream, &mut buf);
    }

    let mut samples = Vec::with_capacity(iters);
    let start = Instant::now();
    for _ in 0..iters {
        let t0 = Instant::now();
        let _ = stream.write_all(req);
        read_one_http_response(&mut stream, &mut buf);
        samples.push(t0.elapsed().as_nanos() as u64);
    }
    let elapsed = start.elapsed().as_secs_f64();
    samples.sort_unstable();
    BenchStats {
        req_per_sec: iters as f64 / elapsed,
        p50_us: samples[iters / 2] as f64 / 1000.0,
        p95_us: samples[(iters * 95) / 100] as f64 / 1000.0,
    }
}

fn run_import_bench(addr: SocketAddr, warmup: usize, iters: usize) -> BenchStats {
    let mut stream = match TcpStream::connect(addr) {
        Ok(s) => s,
        Err(e) => panic!("connect: {e}"),
    };
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut buf = Vec::with_capacity(1024);

    for i in 0..warmup {
        let body = format!("{{\"req_id\":\"w{i}\",\"csv\":\"{},1\"}}", i + 1);
        let req = format!(
            "POST /import HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(req.as_bytes());
        read_one_http_response(&mut stream, &mut buf);
    }

    let mut samples = Vec::with_capacity(iters);
    let start = Instant::now();
    for i in 0..iters {
        let body = format!("{{\"req_id\":\"m{i}\",\"csv\":\"{},1\"}}", 10000 + i);
        let req = format!(
            "POST /import HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let t0 = Instant::now();
        let _ = stream.write_all(req.as_bytes());
        read_one_http_response(&mut stream, &mut buf);
        samples.push(t0.elapsed().as_nanos() as u64);
    }
    let elapsed = start.elapsed().as_secs_f64();
    samples.sort_unstable();
    BenchStats {
        req_per_sec: iters as f64 / elapsed,
        p50_us: samples[iters / 2] as f64 / 1000.0,
        p95_us: samples[(iters * 95) / 100] as f64 / 1000.0,
    }
}

pub fn run_bench() {
    let dir = temp_dir("slime");
    let baseline_dir = temp_dir("baseline");
    let cfg = ServiceConfig {
        max_requests_per_conn: usize::MAX,
        ..ServiceConfig::default()
    };
    let server = match OrderServer::start(&dir, 0, cfg) {
        Ok(s) => s,
        Err(e) => panic!("start order server: {e}"),
    };
    let (base_addr, base_stop, base_thread) = start_baseline_rust(baseline_dir.join("wal.log"));

    let health_base = run_health_bench(base_addr, 1000, 10_000);
    let health_slime = run_health_bench(server.addr(), 1000, 10_000);
    let health_ratio = health_slime.req_per_sec / health_base.req_per_sec;

    let import_base = run_import_bench(base_addr, 20, 200);
    let import_slime = run_import_bench(server.addr(), 20, 200);
    let import_ratio = import_slime.req_per_sec / import_base.req_per_sec;

    println!("Loopback HTTP/1.1 keep-alive GET /health (1,000 warmup, 10,000 measured):");
    println!(
        "  baseline_rust: {:>9.1} req/s  p50={:>6.2} us  p95={:>6.2} us",
        health_base.req_per_sec, health_base.p50_us, health_base.p95_us
    );
    println!(
        "  order_service: {:>9.1} req/s  p50={:>6.2} us  p95={:>6.2} us  ratio={:.3}x",
        health_slime.req_per_sec, health_slime.p50_us, health_slime.p95_us, health_ratio
    );
    println!("Loopback durable POST /import with fsync (20 warmup, 200 measured):");
    println!(
        "  baseline_rust: {:>9.1} req/s  p50={:>6.2} us  p95={:>6.2} us",
        import_base.req_per_sec, import_base.p50_us, import_base.p95_us
    );
    println!(
        "  order_service: {:>9.1} req/s  p50={:>6.2} us  p95={:>6.2} us  ratio={:.3}x",
        import_slime.req_per_sec, import_slime.p50_us, import_slime.p95_us, import_ratio
    );

    server.stop();
    base_stop.store(true, Ordering::Release);
    let _ = TcpStream::connect(base_addr);
    let _ = base_thread.join();
    let _ = fs::remove_dir_all(&dir);
    let _ = fs::remove_dir_all(&baseline_dir);
}
