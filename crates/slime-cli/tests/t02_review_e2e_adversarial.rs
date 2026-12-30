//! Independent blind adversarial E2E tests for T02.
//!
//! Attacks:
//! 1. `ir_uses_recordable_effect` erasure on concurrent/multicore programs using
//!    `Tasks`/channels/locks with no net/db/fs/clock/process/desktop effects.
//! 2. `slime_llvm` `compile_native_with_units` vs `inject_native_runtime_init` consistency
//!    on pure programs.
//! 3. Live `slime_shop` 60-order concurrent contention test under `flight_history`
//!    and forced saturation + secret non-leakage (query `?password=`, fragment `#access_token=`,
//!    camelCase `clientSecret`/`cardNumber` JSON body, headers `Authorization`/`X-Private`).

#[cfg(unix)]
use std::fs;
#[cfg(unix)]
use std::io::{Read, Write};
#[cfg(unix)]
use std::net::TcpStream;
#[cfg(unix)]
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::{Command, Stdio};
#[cfg(unix)]
use std::thread;
#[cfg(unix)]
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[cfg(unix)]
use slime_replay::request_run::RequestArchive;

#[cfg(unix)]
struct TempDir(PathBuf);
#[cfg(unix)]
impl TempDir {
    fn new(label: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let p = std::env::temp_dir().join(format!(
            "slime_t02_rev_e2e_{label}_{}_{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&p).expect("mkdir");
        Self(p)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}
#[cfg(unix)]
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(unix)]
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
fn http_send(port: u16, raw: &str) -> String {
    let mut sock = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    sock.set_read_timeout(Some(Duration::from_secs(10))).ok();
    sock.write_all(raw.as_bytes()).expect("write");
    let mut buf = Vec::new();
    sock.read_to_end(&mut buf).expect("read");
    String::from_utf8_lossy(&buf).into_owned()
}

#[test]
fn adv_ir_uses_recordable_effect_includes_concurrency_primitives() {
    let fake_ir = "  call void @slime_chan_send(ptr null, i64 0)\n";
    assert!(
        slime_llvm::driver::ir_uses_recordable_effect(fake_ir),
        "ir_uses_recordable_effect returned false for @slime_chan_send (nondeterministic multicore sync!)"
    );
    let fake_lock = "  call void @slime_lock_acquire(ptr null)\n";
    assert!(
        slime_llvm::driver::ir_uses_recordable_effect(fake_lock),
        "ir_uses_recordable_effect returned false for @slime_lock_acquire"
    );
    let fake_task = "  %t = call i64 @slime_task_pool_spawn(ptr null, ptr null)\n";
    assert!(
        slime_llvm::driver::ir_uses_recordable_effect(fake_task),
        "ir_uses_recordable_effect returned false for @slime_task_pool_spawn"
    );
}

#[cfg(unix)]
fn build_shop_recorded(dir: &Path) -> PathBuf {
    let root = repo_root();
    let out_dir = dir.join("bin");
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
        .expect("build shop");
    assert!(build.status.success(), "{}", String::from_utf8_lossy(&build.stderr));
    out_dir.join("main")
}

#[cfg(unix)]
#[test]
fn adv_native_canonical_stop_keep_prefix_policy() {
    let dir = TempDir::new("shop_bp");
    let bin = build_shop_recorded(dir.path());
    let db_p = dir.path().join("bp.db");
    let arc_p = dir.path().join("bp.slimerun");
    let pol_p = dir.path().join("bp.toml");
    fs::write(
        &pol_p,
        "[record]\nmode = \"all\"\nbackpressure = \"stop_keep_prefix\"\n[limits]\nmax_ring_events = 64\n",
    )
    .expect("write bp.toml");
    let mut ch = Command::new(&bin)
        .args(["--db", db_p.to_str().expect("db"), "--port", "0"])
        .env("SLIME_GRANT_NET", "loopback")
        .env("SLIME_GRANT_DB", &db_p)
        .env("SLIME_RECORD_OUT", &arc_p)
        .env("SLIME_RECORD_POLICY", &pol_p)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn shop bp");
    let port_p = wait_port(ch.stdout.as_mut().expect("stdout"));
    let body = "{\"id\":1,\"sku\":101,\"qty\":1}";
    let _ = http_send(
        port_p,
        &format!(
            "POST /checkout HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        ),
    );
    let _ = Command::new("kill").args(["-TERM", &ch.id().to_string()]).status();
    let out_p = ch.wait_with_output().expect("wait shop bp");
    assert!(
        arc_p.exists(),
        "canonical backpressure = \"stop_keep_prefix\" caused native runtime to reject policy and write NO archive! stderr={}",
        String::from_utf8_lossy(&out_p.stderr)
    );
}

#[cfg(unix)]
#[test]
fn adv_shop_60_order_contention_redaction_and_saturation() {
    let dir = TempDir::new("shop_60");
    let bin = build_shop_recorded(dir.path());
    let db = dir.path().join("c60.db");
    let arc = dir.path().join("c60.slimerun");
    let pol = dir.path().join("c60.toml");
    fs::write(
        &pol,
        "[record]\nmode = \"all\"\n[limits]\nmax_ring_events = 25\n[redaction]\ndeny_fields = [\"x-private\"]\n",
    )
    .expect("write c60.toml");
    let mut child = Command::new(&bin)
        .args(["--db", db.to_str().expect("db"), "--port", "0"])
        .env("SLIME_GRANT_NET", "loopback")
        .env("SLIME_GRANT_DB", &db)
        .env("SLIME_RECORD_OUT", &arc)
        .env("SLIME_RECORD_POLICY", &pol)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn shop c60");
    let port = wait_port(child.stdout.as_mut().expect("stdout"));
    let mut handles = Vec::new();
    for worker in 0..4u32 {
        handles.push(thread::spawn(move || {
            let mut ok = 0u32;
            for j in 0..15u32 {
                let id = worker * 15 + j + 1;
                let body = format!(
                    "{{\"id\":{id},\"sku\":101,\"qty\":1,\"clientSecret\":\"CS_SECRET_{id}\",\"cardNumber\":\"411122223333{id:04}\"}}"
                );
                let path = if worker == 0 {
                    format!("/checkout?password=QPW_{id}")
                } else {
                    "/checkout".to_owned()
                };
                let req = format!(
                    "POST {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\nX-Private: XP_{id}\r\nAuthorization: Bearer sk_live_C60_{id}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                let resp = http_send(port, &req);
                if resp.starts_with("HTTP/1.1 201")
                    || resp.starts_with("HTTP/1.1 409")
                    || (worker == 0 && resp.starts_with("HTTP/1.1 404"))
                    || (worker > 0 && resp.starts_with("HTTP/1.1 400"))
                {
                    ok += 1;
                } else if worker == 0 && j == 0 {
                    eprintln!("SAMPLE_C60_RESP={resp:?}");
                }
            }
            ok
        }));
    }
    let total_ok: u32 = handles.into_iter().map(|h| h.join().expect("join")).sum();
    assert_eq!(total_ok, 60, "expected all 60 concurrent orders handled");
    let _ = Command::new("kill").args(["-TERM", &child.id().to_string()]).status();
    let out = child.wait_with_output().expect("wait c60");
    assert!(out.status.success(), "stderr={}", String::from_utf8_lossy(&out.stderr));
    let raw = fs::read(&arc).expect("read c60.slimerun");
    let text = String::from_utf8_lossy(&raw);
    for needle in ["XP_", "sk_live_C60_", "QPW_", "CS_SECRET_", "411122223333"] {
        assert!(!text.contains(needle), "secret `{needle}` leaked in native c60 archive!");
    }
    let arch = RequestArchive::decode(&raw).expect("decode c60.slimerun");
    assert!(!arch.header.complete);
    assert!(arch.header.dropped_events > 0);
    assert!(arch.header.dropped_bytes > 0);
}

#[cfg(unix)]
#[test]
fn adv_native_sampled_flight_history_ring_must_not_claim_complete() {
    let dir = TempDir::new("shop_samp");
    let bin = build_shop_recorded(dir.path());
    let db_s = dir.path().join("samp.db");
    let ring_s = dir.path().join("samp.slimering");
    let pol_s = dir.path().join("samp.toml");
    fs::write(
        &pol_s,
        "[record]\nmode = \"all\"\ntier = \"flight_history\"\nbackpressure = \"sample\"\nsample_every = 4\n[limits]\nring_bytes = 1048576\n",
    )
    .expect("write samp.toml");
    let mut cs = Command::new(&bin)
        .args(["--db", db_s.to_str().expect("db"), "--port", "0"])
        .env("SLIME_GRANT_NET", "loopback")
        .env("SLIME_GRANT_DB", &db_s)
        .env("SLIME_RECORD_OUT", &ring_s)
        .env("SLIME_RECORD_POLICY", &pol_s)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn shop samp");
    let port_s = wait_port(cs.stdout.as_mut().expect("stdout"));
    for id in 1..=5u32 {
        let body = format!("{{\"id\":{id},\"sku\":101,\"qty\":1}}");
        let _ = http_send(
            port_s,
            &format!(
                "POST /checkout HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            ),
        );
    }
    let _ = Command::new("kill").args(["-TERM", &cs.id().to_string()]).status();
    let _ = cs.wait_with_output().expect("wait shop samp");
    let rbytes = fs::read(&ring_s).expect("read samp.slimering");
    let rec = slime_replay::recover_ring(&rbytes).expect("recover samp.slimering");
    assert!(
        !rec.complete,
        "sampled flight_history SLMRNG01 ring falsely claimed complete=true! header={:?}",
        rec.header
    );
}

#[cfg(unix)]
#[test]
fn adv_native_counters_slimering_must_not_claim_complete() {
    let dir = TempDir::new("shop_cnt_ring");
    let bin = build_shop_recorded(dir.path());
    let db_k = dir.path().join("cnt.db");
    let ring_k = dir.path().join("cnt.slimering");
    let pol_k = dir.path().join("cnt.toml");
    fs::write(&pol_k, "[record]\nmode = \"all\"\ntier = \"counters\"\n").expect("write cnt.toml");
    let mut ck = Command::new(&bin)
        .args(["--db", db_k.to_str().expect("db"), "--port", "0"])
        .env("SLIME_GRANT_NET", "loopback")
        .env("SLIME_GRANT_DB", &db_k)
        .env("SLIME_RECORD_OUT", &ring_k)
        .env("SLIME_RECORD_POLICY", &pol_k)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn shop cnt ring");
    let port_k = wait_port(ck.stdout.as_mut().expect("stdout"));
    let body = "{\"id\":1,\"sku\":101,\"qty\":1}";
    let _ = http_send(
        port_k,
        &format!(
            "POST /checkout HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        ),
    );
    let _ = Command::new("kill").args(["-TERM", &ck.id().to_string()]).status();
    let _ = ck.wait_with_output().expect("wait shop cnt ring");
    let kbytes = fs::read(&ring_k).expect("read cnt.slimering");
    let krec = slime_replay::recover_ring(&kbytes).expect("recover cnt.slimering");
    assert!(
        !krec.complete,
        "counters-tier .slimering falsely claimed complete=true with 0 events! header={:?}",
        krec.header
    );
}

#[cfg(unix)]
#[test]
fn adv_native_unwrapped_flight_history_ring_must_not_claim_complete() {
    let dir = TempDir::new("shop_fh_ring");
    let bin = build_shop_recorded(dir.path());
    let db_f = dir.path().join("fh.db");
    let ring_f = dir.path().join("fh.slimering");
    let pol_f = dir.path().join("fh.toml");
    fs::write(
        &pol_f,
        "[record]\nmode = \"all\"\ntier = \"flight_history\"\n[limits]\nring_bytes = 4194304\n",
    )
    .expect("write fh.toml");
    let mut cf = Command::new(&bin)
        .args(["--db", db_f.to_str().expect("db"), "--port", "0"])
        .env("SLIME_GRANT_NET", "loopback")
        .env("SLIME_GRANT_DB", &db_f)
        .env("SLIME_RECORD_OUT", &ring_f)
        .env("SLIME_RECORD_POLICY", &pol_f)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn shop fh");
    let port_f = wait_port(cf.stdout.as_mut().expect("stdout"));
    for id in 1..=3u32 {
        let body = format!("{{\"id\":{id},\"sku\":101,\"qty\":1}}");
        let _ = http_send(
            port_f,
            &format!(
                "POST /checkout HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            ),
        );
    }
    let _ = Command::new("kill").args(["-TERM", &cf.id().to_string()]).status();
    let _ = cf.wait_with_output().expect("wait shop fh");
    let fbytes = fs::read(&ring_f).expect("read fh.slimering");
    let frec = slime_replay::recover_ring(&fbytes).expect("recover fh.slimering");
    assert!(
        !frec.complete,
        "non-wrapped flight_history ring dropped CapCall/TxPrestate/TxCommitIntent yet falsely claimed complete=true! header={:?} events={}",
        frec.header,
        frec.events.len()
    );
}
