//! End-to-end CLI/native recording verification for T02:
//! 1. Default `--release` links zero recorder symbols; `--record-runtime` emits SLMRUN02.
//! 2. Real native `slime_shop` recording emits SLMP v2 delta snapshots (`delta_version:1`) on
//!    macOS and Linux, verifies redaction at collection, and surfaces forced saturation with
//!    explicit `dropped_events` + `dropped_bytes` + `incomplete_reason` (never silently complete).

use std::fs;
#[cfg(unix)]
use std::io::{Read, Write};
#[cfg(unix)]
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::Command;
#[cfg(unix)]
use std::process::Stdio;
#[cfg(unix)]
use std::time::Duration;
use std::time::{SystemTime, UNIX_EPOCH};

use slime_replay::mini_json::Json;
#[cfg(unix)]
use slime_replay::request_run::RequestArchive;
use slime_replay::request_run::RequestEvent;
use slime_replay::{CompactRingWriter, LogicalHandle, RunEventKind, RING_DATA_OFFSET};

struct TempDir(PathBuf);
impl TempDir {
    fn new(label: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let p = std::env::temp_dir().join(format!(
            "slime_t02_e2e_{label}_{}_{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&p).expect("mkdir");
        Self(p)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

#[cfg(unix)]
fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates")
        .parent()
        .expect("repo")
        .to_path_buf()
}

#[cfg(unix)]
fn http_send(port: u16, raw: &str) -> String {
    let mut sock = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    sock.set_read_timeout(Some(Duration::from_secs(5))).ok();
    sock.write_all(raw.as_bytes()).expect("write");
    let mut buf = Vec::new();
    sock.read_to_end(&mut buf).expect("read");
    String::from_utf8_lossy(&buf).into_owned()
}

#[cfg(unix)]
fn wait_port(stdout: &mut impl Read) -> u16 {
    let mut line = Vec::new();
    let mut b = [0u8; 1];
    while stdout.read(&mut b).unwrap_or(0) == 1 {
        if b[0] == b'\n' {
            break;
        }
        line.push(b[0]);
    }
    let text = String::from_utf8(line).expect("utf8 port line");
    let trimmed = text.trim();
    if let Ok(port) = trimmed.parse::<u16>() {
        return port;
    }
    let key = "\"port\":";
    let idx = trimmed
        .find(key)
        .unwrap_or_else(|| panic!("no port in `{trimmed}`"));
    trimmed[idx + key.len()..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse()
        .unwrap_or_else(|_| panic!("bad port in `{trimmed}`"))
}

#[cfg(unix)]
#[test]
fn native_shop_emits_delta_snapshots_redacts_secrets_and_reports_saturation() {
    let dir = TempDir::new("shop_delta_sat");
    let root = repo_root();
    let out_dir = dir.path().join("bin");
    let shop_src = root.join("apps/slime_shop/server/main.slime");

    let build = Command::new(slime_bin())
        .args([
            "build",
            shop_src.to_str().expect("src"),
            "--backend",
            "native",
            "--release",
            "--record-runtime",
            "-o",
            out_dir.to_str().expect("out"),
        ])
        .output()
        .expect("build shop --record-runtime");
    assert!(
        build.status.success(),
        "build failed:\n{}{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let bin = out_dir.join("main");

    // 1. Complete capture verifies delta snapshots (SLMP v2) on macOS & Linux + header redaction.
    let db1 = dir.path().join("full.db");
    let arc1 = dir.path().join("full.slimerun");
    let pol1 = dir.path().join("full.toml");
    fs::write(
        &pol1,
        "[record]\nmode = \"all\"\n[limits]\nmax_bytes = 262144\n[redaction]\ndeny_fields = [\"x-private\"]\n",
    )
    .expect("write pol1");
    let mut child = Command::new(&bin)
        .args(["--db", db1.to_str().expect("utf8 db1"), "--port", "0"])
        .env("SLIME_GRANT_NET", "loopback")
        .env("SLIME_GRANT_DB", &db1)
        .env("SLIME_RECORD_OUT", &arc1)
        .env("SLIME_RECORD_POLICY", &pol1)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn shop");
    let port = wait_port(child.stdout.as_mut().expect("stdout"));
    for id in [1u32, 2u32, 1u32] {
        let body = format!("{{\"id\":{id},\"sku\":101,\"qty\":1}}");
        let req = format!(
            "POST /checkout HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\nX-Private: TOPSECRET_HDR_42\r\nAuthorization: Bearer sk_live_AUTH_99\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let resp = http_send(port, &req);
        assert!(resp.starts_with("HTTP/1.1 201"), "unexpected response: {resp}");
    }
    let _ = Command::new("kill").args(["-TERM", &child.id().to_string()]).status();
    let out = child.wait_with_output().expect("wait shop");
    assert!(out.status.success(), "stderr={}", String::from_utf8_lossy(&out.stderr));

    let raw = fs::read(&arc1).expect("read full.slimerun");
    let raw_txt = String::from_utf8_lossy(&raw);
    assert!(!raw_txt.contains("TOPSECRET_HDR_42"), "leaked X-Private");
    assert!(!raw_txt.contains("sk_live_AUTH_99"), "leaked Authorization");
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    assert!(
        raw_txt.contains("\"delta_version\":1"),
        "expected SQLite preupdate delta snapshots on macOS/Linux"
    );
    let arch = RequestArchive::decode(&raw).expect("decode full.slimerun");
    assert!(arch.header.complete, "expected complete capture: {:?}", arch.header.incomplete_reason);
    assert!(arch.header.redacted_fields.iter().any(|f| f == "x-private"));
    assert!(arch.header.redacted_fields.iter().any(|f| f == "authorization"));

    // 2. Forced buffer saturation reports incomplete + dropped_events + dropped_bytes.
    let db2 = dir.path().join("sat.db");
    let arc2 = dir.path().join("sat.slimerun");
    let pol2 = dir.path().join("sat.toml");
    fs::write(&pol2, "[record]\nmode = \"all\"\n[limits]\nmax_ring_events = 3\n").expect("write pol2");
    let mut child2 = Command::new(&bin)
        .args(["--db", db2.to_str().expect("utf8 db2"), "--port", "0"])
        .env("SLIME_GRANT_NET", "loopback")
        .env("SLIME_GRANT_DB", &db2)
        .env("SLIME_RECORD_OUT", &arc2)
        .env("SLIME_RECORD_POLICY", &pol2)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn shop sat");
    let port2 = wait_port(child2.stdout.as_mut().expect("stdout"));
    let body = "{\"id\":1,\"sku\":101,\"qty\":1}";
    let req = format!(
        "POST /checkout HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let resp2 = http_send(port2, &req);
    assert!(resp2.starts_with("HTTP/1.1 201"), "unexpected response: {resp2}");
    let _ = Command::new("kill").args(["-TERM", &child2.id().to_string()]).status();
    let out2 = child2.wait_with_output().expect("wait shop sat");
    assert!(out2.status.success(), "stderr={}", String::from_utf8_lossy(&out2.stderr));
    let raw2 = fs::read(&arc2).expect("read sat.slimerun");
    let arch2 = RequestArchive::decode(&raw2).expect("decode sat.slimerun");
    assert!(!arch2.header.complete);
    assert_eq!(arch2.header.incomplete_reason.as_deref(), Some("ring_overflow"));
    assert!(arch2.header.dropped_events > 0);
    assert!(arch2.header.dropped_bytes > 22 * arch2.header.dropped_events);
    let rep2 = arch2.reconcile();
    assert!(!rep2.complete);
    assert!(String::from_utf8_lossy(&out2.stderr).contains("recording incomplete"));
}

#[test]
fn cli_rewind_recovers_torn_wrapped_slmrng01_ring() {
    let dir = TempDir::new("ring_rewind");
    let mut ring = CompactRingWriter::new(4096, 1_000_000, true).expect("ring");
    let mut seq = 1u64;
    let mut first_batch = 0usize;
    for b in 0..8usize {
        let mut batch = Vec::new();
        for _ in 0..12 {
            batch.push(RequestEvent {
                seq,
                kind: RunEventKind::CapCall,
                task_id: 0,
                request_id: format!("req_{b}"),
                handle: LogicalHandle::new(1, 1),
                monotonic_ns: Some(1_000_000 + seq * 1000),
                span: None,
                callers: Vec::new(),
                payload: Json::obj([("detail", Json::s("stmt_exec"))]),
            });
            seq += 1;
        }
        let n = ring.append_batch(&batch).expect("append");
        if b == 0 {
            first_batch = n;
        }
    }
    ring.mark_crash_dump();
    let mut torn = ring.as_bytes().to_vec();
    if RING_DATA_OFFSET + first_batch + 20 < torn.len() {
        torn[RING_DATA_OFFSET + first_batch + 20] ^= 0xaa;
    }
    let ring_path = dir.path().join("crash.slimering");
    fs::write(&ring_path, &torn).expect("write ring");

    let out = Command::new(slime_bin())
        .args(["rewind", ring_path.to_str().expect("utf8 ring_path"), "--json"])
        .output()
        .expect("run slime rewind");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let parsed = slime_replay::mini_json::parse(&stdout)
        .unwrap_or_else(|e| panic!("bad json ({e}): stdout={stdout} stderr={}", String::from_utf8_lossy(&out.stderr)));
    assert_eq!(parsed.get("verdict").and_then(Json::as_str), Some("incomplete"));
    assert_eq!(parsed.get("error_code").and_then(Json::as_str), Some("E_INCONCLUSIVE_TRUNCATED"));
    let scope = parsed.get("confidence_scope").expect("confidence_scope");
    assert_eq!(scope.get("format").and_then(Json::as_str), Some("SLMRNG01"));
    assert_eq!(scope.get("crash_dump").and_then(Json::as_bool), Some(true));
    assert!(scope.get("corrupt_tail_bytes").and_then(Json::as_u64).unwrap_or(0) > 0);
}

#[cfg(unix)]
#[test]
fn native_shop_flight_history_mmap_ring_survives_sigkill_and_wraps() {
    let dir = TempDir::new("shop_mmap_ring");
    let root = repo_root();
    let out_dir = dir.path().join("bin");
    let shop_src = root.join("apps/slime_shop/server/main.slime");
    let build = Command::new(slime_bin())
        .args([
            "build",
            shop_src.to_str().expect("src"),
            "--backend",
            "native",
            "--release",
            "--record-runtime",
            "-o",
            out_dir.to_str().expect("out"),
        ])
        .output()
        .expect("build shop --record-runtime");
    assert!(build.status.success(), "{}", String::from_utf8_lossy(&build.stderr));
    let bin = out_dir.join("main");

    // 1. Real MAP_SHARED SLMRNG01 ring with forced wrap (ring_bytes = 8192) surviving SIGKILL.
    let db = dir.path().join("ring.db");
    let ring_path = dir.path().join("flight.slimering");
    let pol = dir.path().join("ring.toml");
    fs::write(
        &pol,
        "[record]\nmode = \"all\"\ntier = \"flight_history\"\n[limits]\nring_bytes = 8192\n[redaction]\ndeny_fields = [\"x-private\"]\n",
    )
    .expect("write ring.toml");
    let mut child = Command::new(&bin)
        .args(["--db", db.to_str().expect("utf8 db"), "--port", "0"])
        .env("SLIME_GRANT_NET", "loopback")
        .env("SLIME_GRANT_DB", &db)
        .env("SLIME_RECORD_OUT", &ring_path)
        .env("SLIME_RECORD_POLICY", &pol)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn shop ring");
    let port = wait_port(child.stdout.as_mut().expect("stdout"));
    for id in 1u32..=40u32 {
        let body = format!("{{\"id\":{id},\"sku\":101,\"qty\":1}}");
        let req = format!(
            "POST /checkout HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\nX-Private: RING_SECRET_{id}\r\nAuthorization: Bearer sk_live_RING_{id}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let resp = http_send(port, &req);
        assert!(resp.starts_with("HTTP/1.1 201") || resp.starts_with("HTTP/1.1 409"), "{resp}");
    }
    // Wait briefly (>50ms encoder timedwait) then deliver uncatchable SIGKILL!
    std::thread::sleep(Duration::from_millis(200));
    let _ = Command::new("kill").args(["-KILL", &child.id().to_string()]).status();
    let _ = child.wait().expect("wait shop ring");
    let ring_bytes = fs::read(&ring_path).expect("read flight.slimering");
    assert_eq!(ring_bytes.len(), 256 + 8192, "ring must stay strictly bounded");
    let rec = slime_replay::recover_ring(&ring_bytes).expect("recover native SLMRNG01 ring");
    assert!(!rec.events.is_empty(), "expected recovered events in SLMRNG01 ring");
    assert!(rec.uncovered_head.is_some(), "expected ring wrap to report uncovered_head");
    assert!(!rec.complete);
    let raw_txt = String::from_utf8_lossy(&ring_bytes);
    assert!(!raw_txt.contains("RING_SECRET_"), "secret leaked into mmap ring");
    assert!(!raw_txt.contains("sk_live_RING_"), "auth token leaked into mmap ring");
    for ev in &rec.events {
        let s = ev.payload.to_compact();
        assert!(!s.contains("RING_SECRET_") && !s.contains("sk_live_RING_"));
    }

    // 2. Counters tier retains zero event frames and reports counters_only explicitly.
    let db_c = dir.path().join("cnt.db");
    let arc_c = dir.path().join("cnt.slimerun");
    let pol_c = dir.path().join("cnt.toml");
    fs::write(&pol_c, "[record]\nmode = \"all\"\ntier = \"counters\"\n").expect("write cnt.toml");
    let mut child_c = Command::new(&bin)
        .args(["--db", db_c.to_str().expect("utf8 db_c"), "--port", "0"])
        .env("SLIME_GRANT_NET", "loopback")
        .env("SLIME_GRANT_DB", &db_c)
        .env("SLIME_RECORD_OUT", &arc_c)
        .env("SLIME_RECORD_POLICY", &pol_c)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn shop counters");
    let port_c = wait_port(child_c.stdout.as_mut().expect("stdout"));
    let body = "{\"id\":1,\"sku\":101,\"qty\":1}";
    let req = format!(
        "POST /checkout HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let _ = http_send(port_c, &req);
    let _ = Command::new("kill").args(["-TERM", &child_c.id().to_string()]).status();
    let _ = child_c.wait().expect("wait shop counters");
    let cnt_arch = RequestArchive::decode(&fs::read(&arc_c).expect("read cnt.slimerun")).expect("decode");
    assert!(!cnt_arch.header.complete);
    assert_eq!(cnt_arch.header.incomplete_reason.as_deref(), Some("counters_only"));
    assert!(cnt_arch.events.is_empty());
    assert!(cnt_arch.header.dropped_events > 0);

    // 3. Round 1 regressions: counters+.slimering, sample+unwrapped, flight_history filtered, and stop_keep_prefix policy.
    for (name, pol_txt, ext) in [
        ("cnt_ring", "[record]\nmode = \"all\"\ntier = \"counters\"\n", "slimering"),
        ("samp_ring", "[record]\nmode = \"all\"\ntier = \"flight_history\"\nbackpressure = \"sample\"\nsample_every = 4\n[limits]\nring_bytes = 65536\n", "slimering"),
        ("filt_ring", "[record]\nmode = \"all\"\ntier = \"flight-history\"\nbackpressure = \"stop_keep_prefix\"\n[limits]\nring_bytes = 65536\n", "slimering"),
    ] {
        let db_r = dir.path().join(format!("{name}.db"));
        let out_r = dir.path().join(format!("{name}.{ext}"));
        let pol_r = dir.path().join(format!("{name}.toml"));
        fs::write(&pol_r, pol_txt).expect("write pol");
        let mut ch = Command::new(&bin)
            .args(["--db", db_r.to_str().expect("utf8 db_r"), "--port", "0"])
            .env("SLIME_GRANT_NET", "loopback")
            .env("SLIME_GRANT_DB", &db_r)
            .env("SLIME_RECORD_OUT", &out_r)
            .env("SLIME_RECORD_POLICY", &pol_r)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn shop reg");
        let p = wait_port(ch.stdout.as_mut().expect("stdout"));
        let body = "{\"id\":1,\"sku\":101,\"qty\":1}";
        let req = format!(
            "POST /checkout HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let _ = http_send(p, &req);
        let _ = Command::new("kill").args(["-TERM", &ch.id().to_string()]).status();
        let _ = ch.wait().expect("wait shop reg");
        let raw = fs::read(&out_r).unwrap_or_else(|e| panic!("{name} missing output: {e}"));
        let rec = slime_replay::recover_ring(&raw).unwrap_or_else(|e| panic!("{name} recover: {e}"));
        assert!(!rec.complete, "{name} falsely claimed complete=true: {:?}", rec.header);
        assert!(rec.header.dropped_events > 0, "{name} falsely claimed dropped_events=0: {:?}", rec.header);
    }

    // 4. Compact binary REC_TAG_BATCH (tag=1) proof: zero fallback to tag=3, exact
    //    RequestStart/ResponseSent decode, and projected 10 min @ 400 rps << 50 MB.
    let db_b = dir.path().join("batch.db");
    let out_b = dir.path().join("batch.slimering");
    let pol_b = dir.path().join("batch.toml");
    fs::write(
        &pol_b,
        "[record]\nmode = \"all\"\ntier = \"flight_history\"\nbackpressure = \"drop_oldest\"\ncompress_content = true\n[limits]\nring_bytes = 2097152\n",
    )
    .expect("write batch.toml");
    let mut ch_b = Command::new(&bin)
        .args(["--db", db_b.to_str().expect("utf8 db_b"), "--port", "0"])
        .env("SLIME_GRANT_NET", "loopback")
        .env("SLIME_GRANT_DB", &db_b)
        .env("SLIME_RECORD_OUT", &out_b)
        .env("SLIME_RECORD_POLICY", &pol_b)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn shop batch");
    let p_b = wait_port(ch_b.stdout.as_mut().expect("stdout"));
    for id in 1u32..=200u32 {
        let body = format!("{{\"id\":{id},\"sku\":101,\"qty\":1}}");
        let req = format!(
            "POST /checkout HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let resp = http_send(p_b, &req);
        assert!(resp.starts_with("HTTP/1.1 201") || resp.starts_with("HTTP/1.1 409"), "{resp}");
    }
    let _ = Command::new("kill").args(["-TERM", &ch_b.id().to_string()]).status();
    let _ = ch_b.wait().expect("wait shop batch");
    let raw_b = fs::read(&out_b).expect("read batch.slimering");
    let ga = u64::from_le_bytes(raw_b[16..24].try_into().expect("ga"));
    let gb = u64::from_le_bytes(raw_b[144..152].try_into().expect("gb"));
    let hdr = if gb > ga { &raw_b[128..256] } else { &raw_b[0..128] };
    let cap = u64::from_le_bytes(hdr[24..32].try_into().expect("cap")) as usize;
    let wp = u64::from_le_bytes(hdr[32..40].try_into().expect("wp"));
    let rp = u64::from_le_bytes(hdr[88..96].try_into().expect("rp"));
    let (mut tag1, mut tag3, mut pos) = (0usize, 0usize, 0usize);
    while (pos as u64) < wp - rp {
        let off = 256 + (((rp + pos as u64) as usize) % cap);
        let rlen = u32::from_le_bytes(raw_b[off..off + 4].try_into().expect("rlen"));
        if rlen == u32::MAX {
            pos += cap - (((rp + pos as u64) as usize) % cap);
            continue;
        }
        match raw_b[off + 4] {
            1 => tag1 += 1,
            3 => tag3 += 1,
            _ => {}
        }
        pos += 16 + rlen as usize;
    }
    assert!(tag1 > 0, "expected REC_TAG_BATCH (tag=1) records, got 0");
    assert_eq!(tag3, 0, "unexpected fallback to REC_TAG_JSON_BATCH (tag=3): {tag3}");
    let rec_b = slime_replay::recover_ring(&raw_b).expect("recover batch.slimering");
    let reqs = rec_b.events.iter().filter(|e| e.kind == RunEventKind::RequestStart).count();
    let resps = rec_b.events.iter().filter(|e| e.kind == RunEventKind::ResponseSent).count();
    assert_eq!((reqs, resps), (200, 200), "lost HTTP events in REC_TAG_BATCH decode");
    assert!(rec_b.events.iter().all(|e| e.kind != RunEventKind::RequestStart || e.handle.is_some()));
    let projected_mb = ((wp - rp) as f64 / 200.0) * 240_000.0 / 1_000_000.0;
    assert!(
        projected_mb < 50.0,
        "projected 10m @ 400 rps = {projected_mb:.2} MB exceeds 50 MB (bytes={})",
        wp - rp
    );
}

#[test]
fn ir_uses_recordable_effect_keeps_multicore_sync_primitives() {
    for sym in ["@slime_chan_send", "@slime_lock_acquire", "@slime_task_pool_spawn", "@slime_par_for_reduce"] {
        let ir = format!("declare void {sym}()\ndefine void @f() {{ call void {sym}() ret void }}\n");
        assert!(
            slime_llvm::driver::ir_uses_recordable_effect(&ir),
            "expected {sym} to keep recording runtime enabled"
        );
    }
    assert!(!slime_llvm::driver::ir_uses_recordable_effect(
        "define i32 @main() { ret i32 42 }\n"
    ));
}
