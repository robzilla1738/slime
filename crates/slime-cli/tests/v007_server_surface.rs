//! Stage-2B end-to-end smoke tests for the generic server runtime surface:
//! 1. Standalone native Slime binary using `Process`, `Console.eprintln`, `Clock`,
//!    `Fs.read_dir`, `Net`, `Http`, `Db` (`canon_json`, `barrier`, `last_error_detail`),
//!    and `tasks { spawn { ... } }` handles concurrent loopback HTTP requests, honors
//!    `SIGTERM` graceful shutdown, stays under 1 MiB stripped+gzipped, and links ZERO
//!    GPU/TLS/barrier symbols. `--no-record` removes the recorder.
//! 2. Opt-in `--record-runtime` native build emits a valid, redacted `SLMRUN02` capture
//!    (consumable by `slime rewind`), while `--no-record` builds contain ZERO recorder symbols.
//! 3. Standalone native TLS + WebSocket binary passes real verified TLS 1.3 (OpenSSL)
//!    handshake, cert rotation, untrusted-CA rejection, RFC 6455 upgrade, and frame echo.
//! 4. `Fs.read_dir`, `Clock.deadline_after_ns`, `Clock.is_expired`, `Db.canon_json`,
//!    `DbConn.last_error_detail`, `Process`, and `Console.eprintln` work across VM/JIT/Native.

#[path = "support/recording.rs"]
mod recording;

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
#[path = "support/mod.rs"]
mod support;

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn exe_name(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

fn temp_dir(label: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "slime_srv_{label}_{}_{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |t| t.as_nanos())
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir");
    d
}

fn nm_symbols(bin: &Path) -> String {
    let out = Command::new("nm").arg(bin).output().expect("nm");
    assert!(
        out.status.success(),
        "nm failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stripped_gzip_bytes(bin: &Path, dir: &Path) -> (u64, u64) {
    let stripped = dir.join(format!(
        "{}.stripped",
        bin.file_name()
            .expect("server binary has a filename")
            .to_string_lossy()
    ));
    fs::copy(bin, &stripped).expect("copy bin");
    let strip_tool = if cfg!(windows) { "llvm-strip" } else { "/usr/bin/strip" };
    let st = Command::new(strip_tool)
        .arg(&stripped)
        .output()
        .expect("strip");
    assert!(
        st.status.success(),
        "strip failed: {}",
        String::from_utf8_lossy(&st.stderr)
    );
    let bytes = fs::read(&stripped).expect("read stripped");
    let raw_sz = bytes.len() as u64;
    let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::new(9));
    enc.write_all(&bytes).expect("gzip write");
    let gz = enc.finish().expect("gzip finish");
    (raw_sz, gz.len() as u64)
}

#[cfg(target_os = "macos")]
fn linked_dylibs(bin: &Path) -> Vec<String> {
    let out = Command::new("otool")
        .args(["-L"])
        .arg(bin)
        .output()
        .expect("otool -L");
    assert!(out.status.success(), "otool -L failed");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .skip(1)
        .map(|l| l.split_whitespace().next().unwrap_or("").to_owned())
        .filter(|s| !s.is_empty())
        .collect()
}

fn http_request(port: u16, req: &str) -> String {
    let mut sock = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    sock.set_read_timeout(Some(Duration::from_secs(5)))
        .expect("timeout");
    sock.write_all(req.as_bytes()).expect("write");
    sock.flush().expect("flush");
    let mut resp = String::new();
    sock.read_to_string(&mut resp).expect("read resp");
    resp
}

#[test]
fn server_surface_http_db_process_tasks_concurrent_sigterm_and_hygiene() {
    let dir = temp_dir("http_srv");
    let fs_root = dir.join("fsroot");
    fs::create_dir_all(&fs_root).expect("mkdir fsroot");
    fs::write(fs_root.join("alpha.txt"), "a").expect("write alpha");
    fs::write(fs_root.join("beta.txt"), "b").expect("write beta");
    let db_path = dir.join("srv.db");

    let src = dir.join("srv.slime");
    fs::write(
        &src,
        r#"pub fn main() -> i32 uses { Process, Console, Clock, Fs, Net, Http, Db } {
    Process.install_shutdown_signals()
    let argc = Process.arg_count()
    let _arg0 = Process.arg(0u32)
    let env_ok = match Process.env("SLIME_TEST_MODE") {
        Some(v) => v.len() > 0usize,
        None => false,
    }
    if argc == 0u32 || !env_ok {
        return 11
    }

    let entries = match Fs.read_dir(".") {
        Ok(list) => list,
        Err(_) => { return 12 }
    }
    let dir_count = entries.len()
    if dir_count != 2usize {
        return 13
    }

    let canon = match Db.canon_json("{{  \"b\" : 2, \"a\" : 1 }}") {
        Ok(s) => s,
        Err(_) => { return 14 }
    }
    let _ = Db.barrier("after_canon")

    let max_dl = 18446744073709551615u64
    let db_target = match Process.env("SLIME_TEST_DB_PATH") {
        Some(p) => p,
        None => { return 15 }
    }
    let conn = match Db.open(db_target, max_dl) {
        Ok(c) => c,
        Err(_) => { return 16 }
    }
    let _err_detail = conn.last_error_detail()
    let ddl = match conn.prepare("CREATE TABLE IF NOT EXISTS items (id INTEGER PRIMARY KEY AUTOINCREMENT, body TEXT NOT NULL)") {
        Ok(s) => s,
        Err(_) => { let _ = conn.close(); return 17 }
    }
    let _ = ddl.exec(max_dl)
    let _ = ddl.finalize()

    let listener = match Net.tcp_listen(SockAddr.loopback(0u32)) {
        Ok(l) => l,
        Err(_) => { let _ = conn.close(); return 18 }
    }
    let local = match listener.local_addr() {
        Ok(a) => a,
        Err(_) => { let _ = listener.close(); let _ = conn.close(); return 19 }
    }

    tasks {
        spawn { Console.eprintln("{{\"event\":\"task_a\"}}") }
        spawn { Console.eprintln("{{\"event\":\"task_b\"}}") }
    }

    print("PORT=")
    println(local.port())
    Console.eprintln("{{\"event\":\"listening\"}}")

    let mut served = 0i32
    while !Process.shutdown_requested() {
        let dl = Clock.deadline_after_ns(100000000u64)
        let _exp = Clock.is_expired(dl)
        match listener.accept(dl) {
            Ok(pair) => {
                let (stream, _peer) = pair
                let mut buf = [0u8; 4096]
                let rn = stream.read(buf.as_slice(), Clock.deadline_after_ns(2000000000u64))
                match rn {
                    Ok(n) if n > 0usize => {
                        match Http.parse_request(buf.as_slice(), 32u32, 8192u32, 65536u32) {
                            Ok(req) => {
                                let _m = req.method()
                                let _p = req.path()
                                let _h = req.header("x-client")
                                let _cl = req.content_length()
                                let _ka = req.keep_alive()
                                let _ch = req.chunked()
                                let _co = req.consumed()
                                let _bo = req.body_offset()
                                let _bd = req.body()
                                let _ = req.free()
                                let tx = match conn.begin_tx(max_dl) {
                                    Ok(t) => t,
                                    Err(_) => { let _ = stream.close(); let _ = listener.close(); let _ = conn.close(); return 21 }
                                }
                                let ins = match conn.prepare("INSERT INTO items (body) VALUES (?)") {
                                    Ok(s) => s,
                                    Err(_) => { let _ = tx.rollback(); let _ = stream.close(); let _ = listener.close(); let _ = conn.close(); return 22 }
                                }
                                let _ = ins.bind_text(1i32, canon)
                                let _ = ins.exec(max_dl)
                                let _ = ins.finalize()
                                let _ = tx.commit()
                                served = served + 1i32
                                match Http.encode_response(200u32, "OK", "application/json", "X-Slime: 1\r\n", canon.as_bytes(), false) {
                                    Ok(bytes) => {
                                        let _ = stream.write(bytes, max_dl)
                                        let _ = stream.shutdown_write()
                                    }
                                    Err(_) => {}
                                }
                            }
                            Err(_) => {}
                        }
                    }
                    _ => {}
                }
                let _ = stream.close()
            }
            Err(e) => {
                if e != IoError.TimedOut {
                    break
                }
            }
        }
    }

    let _ = listener.close()
    let _ = conn.close()
    Console.eprintln("{{\"event\":\"shutdown\"}}")
    if served >= 4i32 { 0 } else { 30 + served }
}
"#,
    )
    .expect("write srv.slime");

    let out_dir = dir.join("out");
    let build = Command::new(slime_bin())
        .args([
            "build",
            src.to_str().expect("UTF-8 test path"),
            "--backend",
            "native",
            "--release",
            "-o",
        ])
        .arg(&out_dir)
        .output()
        .expect("build srv");
    assert!(
        build.status.success(),
        "srv build failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let bin = out_dir.join(exe_name("srv"));

    // Verify binary hygiene & stripped+gzip size (< 1 MiB).
    let (raw_sz, gz_sz) = stripped_gzip_bytes(&bin, &dir);
    eprintln!("[Stage-2B size] http+db+process+tasks srv: stripped={raw_sz} B, gzip9={gz_sz} B");
    assert!(
        gz_sz < 1_048_576,
        "stripped+gzip binary must be < 1 MiB, got {gz_sz} B"
    );

    let plain = recording::build_without_recorder(&src, &bin);
    let off_symbols = nm_symbols(&plain);
    recording::assert_no_recorder_symbols(&off_symbols);
    let syms = format!("{}\n{off_symbols}", nm_symbols(&bin));
    for forbidden in [
        "slime_gpu",
        "MTLCreateSystemDefaultDevice",
        "wgpu",
        "slime_tls_",
        "slime_cap_tls_",
        "slime_store_v1_barrier",
        "slime_cap_db_barrier",
        "slime_store_v1_set_fault",
    ] {
        assert!(
            !syms.contains(forbidden),
            "HTTP server binary leaked forbidden symbol `{forbidden}`"
        );
    }
    #[cfg(target_os = "macos")]
    {
        let libs = linked_dylibs(&bin);
        for lib in &libs {
            assert!(
                !lib.contains("libssl") && !lib.contains("libcrypto"),
                "unexpected TLS dylib: {lib}"
            );
        }
    }

    // Run standalone server with explicit narrow grants from an isolated empty directory.
    let mut srv_cmd = Command::new(&bin);
    srv_cmd
        .current_dir(&dir)
        .env("SLIME_TEST_MODE", "1")
        .env(
            "SLIME_TEST_DB_PATH",
            db_path.to_str().expect("UTF-8 test path"),
        )
        .env("SLIME_GRANT_FS_ROOT", &fs_root)
        .env("SLIME_GRANT_NET", "loopback")
        .env("SLIME_GRANT_DB", &db_path)
        .arg("--marker")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    support::isolate_process_group(&mut srv_cmd);
    let mut child = srv_cmd.spawn().expect("spawn srv");

    let stdout = child.stdout.take().expect("stdout");
    let mut reader = BufReader::new(stdout);
    let mut port_line = String::new();
    reader.read_line(&mut port_line).expect("read PORT");
    let port: u16 = port_line
        .trim()
        .strip_prefix("PORT=")
        .expect("PORT=")
        .parse()
        .expect("port u16");

    // Send 4 concurrent HTTP requests over loopback.
    let handles: Vec<_> = (0..4)
        .map(|i| {
            thread::spawn(move || {
                let req = format!(
                    "GET /items?n={i} HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Client: t{i}\r\nConnection: close\r\n\r\n"
                );
                http_request(port, &req)
            })
        })
        .collect();
    for h in handles {
        let resp = h.join().expect("client join");
        assert!(
            resp.starts_with("HTTP/1.1 200 OK"),
            "unexpected HTTP resp: {resp:?}"
        );
        assert!(
            resp.contains("{\"a\":1,\"b\":2}"),
            "expected canonical JSON body in {resp:?}"
        );
        assert!(
            resp.contains("X-Slime: 1") || resp.contains("x-slime: 1"),
            "missing header in {resp:?}"
        );
    }

    // Deliver SIGTERM and confirm graceful shutdown.
    support::request_graceful_shutdown(&child);
    let mut rest = String::new();
    reader.read_to_string(&mut rest).expect("read rest");
    let mut err_buf = String::new();
    child
        .stderr
        .take()
        .expect("stderr")
        .read_to_string(&mut err_buf)
        .expect("read stderr");
    let status = child.wait().expect("wait");
    assert!(
        status.success(),
        "server exited non-zero: {status:?}, stdout={rest:?}, stderr={err_buf:?}"
    );
    assert_eq!(
        rest.trim(),
        "0",
        "expected return code 0, got {rest:?}, stderr={err_buf:?}"
    );
    assert!(
        err_buf.contains("\"event\":\"listening\""),
        "missing listening log: {err_buf:?}"
    );
    assert!(
        err_buf.contains("\"event\":\"shutdown\""),
        "missing shutdown log: {err_buf:?}"
    );
    assert!(
        err_buf.contains("\"event\":\"task_a\""),
        "missing task_a log: {err_buf:?}"
    );
    assert!(
        err_buf.contains("\"event\":\"task_b\""),
        "missing task_b log: {err_buf:?}"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn server_surface_opt_in_record_emits_slmrun02_and_opt_out_has_zero_recorder_symbols() {
    let dir = temp_dir("rec");
    let db_path = dir.join("rec.db");
    let policy = dir.join("record.toml");
    let policy_failed = dir.join("record_failed.toml");
    let capture = dir.join("capture.slimerun");
    let capture_ok_suppressed = dir.join("capture_ok_suppressed.slimerun");
    let capture_failed = dir.join("capture_failed.slimerun");
    fs::write(
        &policy,
        "mode = \"all\"\ndeny_fields = [\n  \"my_custom_secret\",\n]\n",
    )
    .expect("write policy");
    fs::write(
        &policy_failed,
        "mode = \"failed\"\ndeny_fields = [\n  \"my_custom_secret\",\n]\n",
    )
    .expect("write policy_failed");

    let src = dir.join("rec_app.slime");
    fs::write(
        &src,
        r#"pub fn main() -> i32 uses { Db, Process } {
    let max_dl = 18446744073709551615u64
    let dbp = match Process.env("SLIME_TEST_DB_PATH") {
        Some(p) => p,
        None => { return 1 }
    }
    let fail_now = match Process.env("SLIME_FORCE_FAIL") {
        Some(v) => v.len() > 0usize,
        None => false,
    }
    let conn = match Db.open(dbp, max_dl) {
        Ok(c) => c,
        Err(_) => { return 2 }
    }
    let tx0 = match conn.begin_tx(max_dl) {
        Ok(t) => t,
        Err(_) => { let _ = conn.close(); return 3 }
    }
    let ddl = match conn.prepare("CREATE TABLE IF NOT EXISTS t (id INTEGER PRIMARY KEY, my_custom_secret TEXT, api_key TEXT, note TEXT)") {
        Ok(s) => s,
        Err(_) => { let _ = tx0.rollback(); let _ = conn.close(); return 3 }
    }
    let _ = ddl.exec(max_dl)
    let _ = ddl.finalize()
    let _ = tx0.commit()

    let tx1 = match conn.begin_tx(max_dl) {
        Ok(t) => t,
        Err(_) => { let _ = conn.close(); return 4 }
    }
    let ins = match conn.prepare("INSERT INTO t (my_custom_secret, api_key, note) VALUES (?, ?, ?)") {
        Ok(s) => s,
        Err(_) => { let _ = tx1.rollback(); let _ = conn.close(); return 5 }
    }
    let _ = ins.bind_text(1i32, "my_custom_secret_val")
    let _ = ins.bind_text(2i32, "sk_live_secret_value")
    let _ = ins.bind_text(3i32, "public_ok")
    let _ = ins.exec(max_dl)
    let _ = ins.finalize()
    let _ = tx1.commit()

    // Second transaction captures SLMP prestate rows including sensitive columns.
    let tx2 = match conn.begin_tx(max_dl) {
        Ok(t) => t,
        Err(_) => { let _ = conn.close(); return 6 }
    }
    let upd = match conn.prepare("UPDATE t SET note = ? WHERE id = 1") {
        Ok(s) => s,
        Err(_) => { let _ = tx2.rollback(); let _ = conn.close(); return 7 }
    }
    let _ = upd.bind_text(1i32, "public_ok_2")
    let _ = upd.exec(max_dl)
    let _ = upd.finalize()
    let _ = tx2.commit()
    let _ = conn.close()
    if fail_now { 1 } else { 0 }
}
"#,
    )
    .expect("write rec_app");

    let def_out = dir.join("def_out");
    let b_def = Command::new(slime_bin())
        .args([
            "build",
            src.to_str().expect("UTF-8 test path"),
            "--backend",
            "native",
            "--release",
            "-o",
        ])
        .arg(&def_out)
        .output()
        .expect("build default");
    assert!(
        b_def.status.success(),
        "default build failed:\n{}",
        String::from_utf8_lossy(&b_def.stderr)
    );
    let plain = recording::build_without_recorder(&src, &def_out.join(exe_name("rec_app")));
    let off_symbols = nm_symbols(&plain);
    recording::assert_no_recorder_symbols(&off_symbols);

    let rec_out = dir.join("rec_out");
    let b_rec = Command::new(slime_bin())
        .args([
            "build",
            src.to_str().expect("UTF-8 test path"),
            "--backend",
            "native",
            "--release",
            "--record-runtime",
            "-o",
        ])
        .arg(&rec_out)
        .output()
        .expect("build recorded");
    assert!(
        b_rec.status.success(),
        "record build failed:\n{}",
        String::from_utf8_lossy(&b_rec.stderr)
    );

    let run = Command::new(rec_out.join(exe_name("rec_app")))
        .env(
            "SLIME_TEST_DB_PATH",
            db_path.to_str().expect("UTF-8 test path"),
        )
        .env("SLIME_GRANT_DB", &db_path)
        .args([
            "--record-policy",
            policy.to_str().expect("UTF-8 test path"),
            "--record-out",
            capture.to_str().expect("UTF-8 test path"),
        ])
        .output()
        .expect("run recorded");
    assert!(
        run.status.success(),
        "run failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "0");

    let bytes = fs::read(&capture).expect("read capture");
    assert!(
        bytes.starts_with(b"SLMRUN02"),
        "expected SLMRUN02 magic, got {:?}",
        &bytes[..bytes.len().min(16)]
    );
    let raw_text = String::from_utf8_lossy(&bytes);
    assert!(
        !raw_text.contains("sk_live_secret_value"),
        "mandatory secret leaked into capture"
    );
    assert!(
        !raw_text.contains("my_custom_secret_val"),
        "custom denied secret leaked into capture"
    );
    assert!(
        raw_text.contains("<REDACTED>"),
        "expected redaction marker in capture"
    );
    let arch =
        slime_replay::RequestArchive::decode(&bytes).expect("decode SLMRUN02 from native binary");
    assert_eq!(arch.header.compiler_version, env!("CARGO_PKG_VERSION"));
    assert!(
        !arch.events.is_empty(),
        "expected recorded DB events in native SLMRUN02 capture"
    );
    assert!(
        arch.header
            .redacted_fields
            .iter()
            .any(|f| f == "my_custom_secret"),
        "expected my_custom_secret in redacted_fields, got {:?}",
        arch.header.redacted_fields
    );
    assert!(
        arch.header.redacted_fields.iter().any(|f| f == "api_key"),
        "expected api_key in redacted_fields, got {:?}",
        arch.header.redacted_fields
    );
    let tables = arch
        .prestate_tables()
        .expect("parse SLMP tables in SLMRUN02");
    assert!(
        !tables.is_empty(),
        "expected non-empty prestate tables from tx2 UPDATE"
    );
    let t_tbl = tables
        .iter()
        .find(|t| t.table == "t" && !t.rows.is_empty())
        .unwrap_or_else(|| panic!("expected non-empty prestate row in table `t`, got {tables:?}"));
    assert_eq!(t_tbl.pk_column, "id");
    assert!(!t_tbl.rows.is_empty(), "expected row in prestate table `t`");
    assert_eq!(t_tbl.rows[0].pk, "1");
    assert!(
        !format!("{:?}", t_tbl.rows[0]).contains("sk_live_secret_value")
            && !format!("{:?}", t_tbl.rows[0]).contains("my_custom_secret_val"),
        "secret leaked into parsed prestate row: {:?}",
        t_tbl.rows[0]
    );
    assert_eq!(
        arch.header.dropped_events, 0,
        "DDL bootstrap must not emit RecordGap/dropped_events, got {:?}",
        arch.events
    );
    let rec = arch.reconcile();
    assert!(
        !rec.gaps.iter().any(|g| g.contains("ambiguous_commit")),
        "unexpected ambiguous_commit in reconcile: {:?}",
        rec.gaps
    );
    let rewind = Command::new(slime_bin())
        .args(["rewind", capture.to_str().expect("UTF-8 test path")])
        .output()
        .expect("run slime rewind");
    let rw_txt = format!(
        "{}\n{}",
        String::from_utf8_lossy(&rewind.stdout),
        String::from_utf8_lossy(&rewind.stderr)
    );
    assert!(
        !rw_txt.contains("ambiguous_commit"),
        "slime rewind reported ambiguous_commit: {rw_txt}"
    );

    // mode = "failed" with success (ret 0) must emit NO archive file.
    let db_ok = dir.join("rec_ok.db");
    let run_ok = Command::new(rec_out.join(exe_name("rec_app")))
        .env(
            "SLIME_TEST_DB_PATH",
            db_ok.to_str().expect("UTF-8 test path"),
        )
        .env("SLIME_GRANT_DB", &db_ok)
        .args([
            "--record-policy",
            policy_failed.to_str().expect("UTF-8 test path"),
            "--record-out",
            capture_ok_suppressed.to_str().expect("UTF-8 test path"),
        ])
        .output()
        .expect("run ok mode=failed");
    assert!(run_ok.status.success());
    assert_eq!(String::from_utf8_lossy(&run_ok.stdout).trim(), "0");
    assert!(
        !capture_ok_suppressed.exists(),
        "mode=failed must not emit capture on clean exit 0"
    );

    // mode = "failed" with failure (ret 1) must flush the redacted SLMRUN02 capture.
    let db_fail = dir.join("rec_fail.db");
    let run_fail = Command::new(rec_out.join(exe_name("rec_app")))
        .env(
            "SLIME_TEST_DB_PATH",
            db_fail.to_str().expect("UTF-8 test path"),
        )
        .env("SLIME_GRANT_DB", &db_fail)
        .env("SLIME_FORCE_FAIL", "1")
        .args([
            "--record-policy",
            policy_failed.to_str().expect("UTF-8 test path"),
            "--record-out",
            capture_failed.to_str().expect("UTF-8 test path"),
        ])
        .output()
        .expect("run fail mode=failed");
    assert!(run_fail.status.success());
    assert_eq!(String::from_utf8_lossy(&run_fail.stdout).trim(), "1");
    let fail_bytes = fs::read(&capture_failed).expect("mode=failed must emit capture on failure");
    let fail_text = String::from_utf8_lossy(&fail_bytes);
    assert!(fail_bytes.starts_with(b"SLMRUN02"));
    assert!(!fail_text.contains("sk_live_secret_value"));
    assert!(!fail_text.contains("my_custom_secret_val"));
    let fail_arch =
        slime_replay::RequestArchive::decode(&fail_bytes).expect("decode failed SLMRUN02");
    assert!(!fail_arch.events.is_empty());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn server_surface_tls_and_ws_echo() {
    let dir = temp_dir("tls_ws");
    let gen_cert = |ca_prefix: &str, srv_prefix: &str, cn: &str| {
        let ca_key = dir.join(format!("{ca_prefix}.key"));
        let ca_crt = dir.join(format!("{ca_prefix}.crt"));
        let srv_key = dir.join(format!("{srv_prefix}.key"));
        let srv_csr = dir.join(format!("{srv_prefix}.csr"));
        let srv_crt = dir.join(format!("{srv_prefix}.crt"));
        let ext = dir.join(format!("{srv_prefix}.ext"));
        fs::write(
            &ext,
            "subjectAltName=IP:127.0.0.1,DNS:localhost\nbasicConstraints=CA:FALSE\n",
        )
        .expect("ext");
        let run_ossl = |args: &[&str]| {
            let out = Command::new("openssl")
                .args(args)
                .output()
                .expect("openssl");
            assert!(
                out.status.success(),
                "openssl {:?} failed:\n{}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };
        run_ossl(&[
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-keyout",
            ca_key.to_str().expect("UTF-8 test path"),
            "-out",
            ca_crt.to_str().expect("UTF-8 test path"),
            "-days",
            "1",
            "-subj",
            &format!("/CN={cn}-CA"),
        ]);
        run_ossl(&[
            "req",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-keyout",
            srv_key.to_str().expect("UTF-8 test path"),
            "-out",
            srv_csr.to_str().expect("UTF-8 test path"),
            "-subj",
            &format!("/CN={cn}"),
        ]);
        run_ossl(&[
            "x509",
            "-req",
            "-in",
            srv_csr.to_str().expect("UTF-8 test path"),
            "-CA",
            ca_crt.to_str().expect("UTF-8 test path"),
            "-CAkey",
            ca_key.to_str().expect("UTF-8 test path"),
            "-CAcreateserial",
            "-out",
            srv_crt.to_str().expect("UTF-8 test path"),
            "-days",
            "1",
            "-extfile",
            ext.to_str().expect("UTF-8 test path"),
        ]);
        (ca_crt, srv_crt, srv_key)
    };

    let (ca1, crt1, key1) = gen_cert("ca1", "srv1", "localhost");
    let (ca2, crt2, key2) = gen_cert("ca2", "srv2", "localhost");

    // 1. Standalone Slime TLS 1.3 + WebSocket echo server.
    let srv_src = dir.join("tlsws_srv.slime");
    fs::write(
        &srv_src,
        r#"pub fn main() -> i32 uses { Process, Net, Tls, Ws } {
    let cert1 = match Process.env("TLS_CERT1") { Some(v) => v, None => { return 1 } }
    let key1 = match Process.env("TLS_KEY1") { Some(v) => v, None => { return 2 } }
    let cert2 = match Process.env("TLS_CERT2") { Some(v) => v, None => { return 3 } }
    let key2 = match Process.env("TLS_KEY2") { Some(v) => v, None => { return 4 } }

    let ctx = match Tls.server_ctx(cert1, key1, 0x0304u32, "http/1.1") {
        Ok(c) => c,
        Err(_) => { return 5 }
    }
    let ep1 = ctx.epoch()
    let rc = if ep1 != 1u64 {
        6
    } else {
        match Net.tcp_listen(SockAddr.loopback(0u32)) {
            Ok(listener) => {
                match listener.local_addr() {
                    Ok(local) => {
                        print("PORT=")
                        println(local.port())
                        let max_dl = 18446744073709551615u64
                        let mut ok_ws = false
                        // 1st conn: cert1 (CA1) verifies; rotate to cert2; 2nd conn: CA1 rejected; 3rd conn: CA2 verifies + WS echo.
                        let mut attempts = 0i32
                        while attempts < 3i32 {
                            attempts = attempts + 1i32
                            match listener.accept(max_dl) {
                                Ok(pair) => {
                                    let (tcp, _peer) = pair
                                    match ctx.accept(tcp, 3000u32) {
                                        Ok(tls) => {
                                            let _ver = tls.version()
                                            let _alpn = tls.alpn()
                                            let mut hbuf = [0u8; 1024]
                                            match tls.read(hbuf.as_slice()) {
                                                Ok(n) if n > 0usize => {
                                                    match Ws.server_upgrade(hbuf.as_slice(), 8192u32) {
                                                        Ok(up_resp) => {
                                                            let _ = tls.write(up_resp)
                                                            let mut fbuf = [0u8; 1024]
                                                            match tls.read(fbuf.as_slice()) {
                                                                Ok(fn_len) if fn_len > 0usize => {
                                                                    match Ws.decode_frame(fbuf.as_slice(), true, 4096u32) {
                                                                        Ok(fr) => {
                                                                            let op = fr.opcode()
                                                                            let pay = fr.payload()
                                                                            let _fin = fr.fin()
                                                                            let _cc = fr.close_code()
                                                                            let _cons = fr.consumed()
                                                                            let _ = fr.free()
                                                                            match Ws.encode_frame(true, op, pay, false, 0u32) {
                                                                                Ok(out_fr) => {
                                                                                    let _ = tls.write(out_fr)
                                                                                    ok_ws = attempts == 3i32
                                                                                }
                                                                                Err(_) => {}
                                                                            }
                                                                        }
                                                                        Err(_) => {}
                                                                    }
                                                                }
                                                                _ => {}
                                                            }
                                                        }
                                                        Err(_) => {}
                                                    }
                                                }
                                                _ => {}
                                            }
                                            let _ = tls.shutdown()
                                            let _ = tls.close()
                                        }
                                        Err(_) => {}
                                    }
                                    if attempts == 1i32 {
                                        let _ = ctx.rotate(cert2, key2)
                                    }
                                }
                                Err(_) => {}
                            }
                        }
                        let _ = listener.close()
                        if ok_ws && ctx.epoch() == 2u64 { 0 } else { 20 }
                    }
                    Err(_) => { let _ = listener.close(); 10 }
                }
            }
            Err(_) => 9,
        }
    }
    let _ = ctx.free()
    rc
}
"#,
    )
    .expect("write tlsws_srv");

    // 2. Standalone Slime TLS 1.3 + WebSocket client.
    let cli_src = dir.join("tlsws_cli.slime");
    fs::write(
        &cli_src,
        r#"pub fn main() -> i32 uses { Process, Net, Tls, Ws } {
    let ca_good = match Process.env("TLS_CA_GOOD") { Some(v) => v, None => { return 1 } }
    let ca_bad = match Process.env("TLS_CA_BAD") { Some(v) => v, None => { return 2 } }
    let port_s = match Process.env("TLS_PORT") { Some(v) => v, None => { return 3 } }
    let mut port = 0u32
    let pb = port_s.as_bytes()
    let mut i = 0usize
    while i < pb.len() {
        port = port * 10u32 + (pb[i] - 48u8).to_u32()
        i = i + 1usize
    }
    let max_dl = 18446744073709551615u64

    // 1. Before rotation, CA1 succeeds and exchanges a verified WS frame.
    let pre_ctx = match Tls.client_ctx(ca_good, false, 0x0304u32, "http/1.1") {
        Ok(c) => c,
        Err(_) => { return 4 }
    }
    let tcp_pre = match Net.tcp_connect(SockAddr.loopback(port), max_dl) {
        Ok(s) => s,
        Err(_) => { let _ = pre_ctx.free(); return 5 }
    }
    let pre_ok = match pre_ctx.connect(tcp_pre, "127.0.0.1", 3000u32) {
        Ok(t) => {
            let v = t.version()
            let _ = t.shutdown()
            let _ = t.close()
            v == 0x0304u32
        }
        Err(_) => false,
    }
    let _ = pre_ctx.free()
    if !pre_ok {
        return 6
    }

    // 2. After rotation to cert2 (CA2), CA1 MUST be rejected.
    let bad_ctx = match Tls.client_ctx(ca_good, false, 0x0304u32, "http/1.1") {
        Ok(c) => c,
        Err(_) => { return 7 }
    }
    let tcp_bad = match Net.tcp_connect(SockAddr.loopback(port), max_dl) {
        Ok(s) => s,
        Err(_) => { let _ = bad_ctx.free(); return 8 }
    }
    let rejected = match bad_ctx.connect(tcp_bad, "127.0.0.1", 3000u32) {
        Ok(t) => { let _ = t.close(); false }
        Err(_) => true,
    }
    let _ = bad_ctx.free()
    if !rejected {
        return 9
    }

    // 3. After rotation to cert2 (CA2), CA2 succeeds with TLS 1.3 + ALPN + RFC 6455 WS echo.
    let good_ctx = match Tls.client_ctx(ca_bad, false, 0x0304u32, "http/1.1") {
        Ok(c) => c,
        Err(_) => { return 10 }
    }
    let tcp_ok = match Net.tcp_connect(SockAddr.loopback(port), max_dl) {
        Ok(s) => s,
        Err(_) => { let _ = good_ctx.free(); return 8 }
    }
    let tls = match good_ctx.connect(tcp_ok, "127.0.0.1", 3000u32) {
        Ok(t) => t,
        Err(_) => { let _ = good_ctx.free(); return 9 }
    }
    let rc = if tls.version() != 0x0304u32 {
        10
    } else {
        let key = "dGhlIHNhbXBsZSBub25jZQ=="
        match Ws.accept_key(key) {
            Ok(_acc) => {
                let req = "GET /ws HTTP/1.1\r\nHost: 127.0.0.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
                let _ = tls.write(req.as_bytes())
                let mut rbuf = [0u8; 1024]
                let rn = match tls.read(rbuf.as_slice()) { Ok(n) => n, Err(_) => 0usize }
                if rn == 0usize {
                    12
                } else {
                    match Ws.verify_client_upgrade(rbuf.as_slice(), key, 8192u32) {
                        Ok(_) => {
                            match Ws.session_open(4096u32, 16384u32) {
                                Ok(sess) => {
                                    let _cf = sess.close_frame(1000u32)
                                    let _ = sess.close()
                                    match Ws.encode_frame(true, 1u32, "hello-ws".as_bytes(), true, 0x01020304u32) {
                                        Ok(out_fr) => {
                                            let _ = tls.write(out_fr)
                                            let mut ebuf = [0u8; 1024]
                                            let en = match tls.read(ebuf.as_slice()) { Ok(n) => n, Err(_) => 0usize }
                                            let mut echo_ok = false
                                            if en > 0usize {
                                                match Ws.decode_frame(ebuf.as_slice(), false, 4096u32) {
                                                    Ok(fr) => {
                                                        let p = fr.payload()
                                                        echo_ok = fr.opcode() == 1u32 && p.len() == 8usize && p[0usize] == 104u8 && p[7usize] == 115u8
                                                        let _ = fr.free()
                                                    }
                                                    Err(_) => {}
                                                }
                                            }
                                            if echo_ok { 0 } else { 16 }
                                        }
                                        Err(_) => 15,
                                    }
                                }
                                Err(_) => 14,
                            }
                        }
                        Err(_) => 13,
                    }
                }
            }
            Err(_) => 11,
        }
    }
    let _ = tls.shutdown()
    let _ = tls.close()
    let _ = good_ctx.free()
    rc
}
"#,
    )
    .expect("write tlsws_cli");

    let srv_out = dir.join("srv_out");
    let cli_out = dir.join("cli_out");
    for (s, o, name) in [(&srv_src, &srv_out, "srv"), (&cli_src, &cli_out, "cli")] {
        let b = Command::new(slime_bin())
            .args([
                "build",
                s.to_str().expect("UTF-8 test path"),
                "--backend",
                "native",
                "--release",
                "-o",
            ])
            .arg(o)
            .output()
            .expect("build tls_ws");
        assert!(
            b.status.success(),
            "{name} build failed:\n{}",
            String::from_utf8_lossy(&b.stderr)
        );
    }

    let mut srv = Command::new(srv_out.join(exe_name("tlsws_srv")))
        .env("SLIME_GRANT_NET", "loopback")
        .env("TLS_CERT1", &crt1)
        .env("TLS_KEY1", &key1)
        .env("TLS_CERT2", &crt2)
        .env("TLS_KEY2", &key2)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn tlsws_srv");
    let stdout = srv.stdout.take().expect("srv stdout");
    let mut reader = BufReader::new(stdout);
    let mut port_line = String::new();
    reader.read_line(&mut port_line).expect("read PORT");
    let port = port_line.trim().strip_prefix("PORT=").expect("PORT=");

    let cli = Command::new(cli_out.join(exe_name("tlsws_cli")))
        .env("SLIME_GRANT_NET", "loopback")
        .env("TLS_CA_GOOD", &ca1)
        .env("TLS_CA_BAD", &ca2)
        .env("TLS_PORT", port)
        .output()
        .expect("run tlsws_cli");
    let mut srv_rest = String::new();
    reader.read_to_string(&mut srv_rest).expect("read srv rest");
    let srv_status = srv.wait().expect("wait srv");
    assert!(
        cli.status.success() && String::from_utf8_lossy(&cli.stdout).trim() == "0",
        "tlsws_cli failed: status={:?} stdout={:?} stderr={:?} srv={:?}",
        cli.status,
        String::from_utf8_lossy(&cli.stdout),
        String::from_utf8_lossy(&cli.stderr),
        srv_rest
    );
    assert!(
        srv_status.success() && srv_rest.trim() == "0",
        "tlsws_srv failed: status={srv_status:?} stdout={srv_rest:?}"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn server_surface_ops_vm_jit_native_parity() {
    let dir = temp_dir("parity");
    let fs_root = dir.join("fsroot");
    fs::create_dir_all(&fs_root).expect("mkdir fsroot");
    fs::write(fs_root.join("one.txt"), "1").expect("write one");
    let src = dir.join("parity.slime");
    fs::write(
        &src,
        r#"pub fn main() -> i32 uses { Clock, Fs, Db, Process, Console } {
    let dl = Clock.deadline_after_ns(5000000000u64)
    if Clock.is_expired(dl) { return 1 }
    if Clock.is_expired(18446744073709551615u64) { return 2 }
    let items = match Fs.read_dir(".") {
        Ok(v) => v,
        Err(_) => { return 3 }
    }
    if items.len() != 1usize { return 4 }
    let cj = match Db.canon_json("{{ \"z\": 9, \"a\": 1 }}") {
        Ok(s) => s,
        Err(_) => { return 5 }
    }
    if cj.len() == 0usize { return 6 }
    let conn = match Db.open(":memory:", 18446744073709551615u64) {
        Ok(c) => c,
        Err(_) => { return 7 }
    }
    let _d = conn.last_error_detail()
    let _ = conn.close()
    if Process.arg_count() == 0u32 { return 8 }
    let ok_env = match Process.env("SLIME_PARITY_ENV") {
        Some(v) => v.len() > 0usize,
        None => false,
    }
    if !ok_env { return 9 }
    Console.eprintln("parity_stderr_ok")
    0
}
"#,
    )
    .expect("write parity");

    for backend in ["vm", "jit", "native"] {
        let out = Command::new(slime_bin())
            .args([
                "run",
                src.to_str().expect("UTF-8 test path"),
                "--backend",
                backend,
                "--io-mode",
                "os",
                "--grant-fs",
                fs_root.to_str().expect("UTF-8 test path"),
                "--grant-db",
                ":memory:",
            ])
            .env("SLIME_PARITY_ENV", "yes")
            .output()
            .expect("run parity");
        assert!(
            out.status.success() && String::from_utf8_lossy(&out.stdout).trim() == "0",
            "backend={backend} failed: status={:?}\nstdout={}\nstderr={}",
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("parity_stderr_ok"),
            "backend={backend} missing stderr line: {:?}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn server_surface_stdin_readline_poll_ready_zero_and_fault_inject_flag() {
    let dir = temp_dir("gaps74");

    // 1. Process.stdin_readline(): Some("go"), Some("second"), None on EOF across VM/JIT/Native.
    let rl_src = dir.join("rl.slime");
    fs::write(
        &rl_src,
        r#"pub fn main() -> i32 uses { Process } {
    let a = match Process.stdin_readline() {
        Some(s) => s,
        None => { return 1 }
    }
    if a != "go" { return 2 }
    let b = match Process.stdin_readline() {
        Some(s) => s,
        None => { return 3 }
    }
    if b != "second" { return 4 }
    match Process.stdin_readline() {
        Some(_) => 5,
        None => 0,
    }
}
"#,
    )
    .expect("write rl.slime");
    for backend in ["vm", "jit", "native"] {
        let mut child = Command::new(slime_bin())
            .args([
                "run",
                rl_src.to_str().expect("UTF-8 test path"),
                "--backend",
                backend,
                "--io-mode",
                "os",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn rl");
        child
            .stdin
            .take()
            .expect("stdin")
            .write_all(b"go\r\nsecond\n")
            .expect("write stdin");
        let out = child.wait_with_output().expect("wait rl");
        assert!(
            out.status.success() && String::from_utf8_lossy(&out.stdout).trim() == "0",
            "stdin_readline backend={backend} failed: status={:?}\nstdout={}\nstderr={}",
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // 2. TcpStream.poll_ready(..., 0u64) non-blocking idle (TimedOut) vs readable (Ok).
    let pr_src = dir.join("pr.slime");
    fs::write(
        &pr_src,
        r#"pub fn main() -> i32 uses { Net, Clock } {
    let listener = match Net.tcp_listen(SockAddr.loopback(0u32)) {
        Ok(l) => l,
        Err(_) => { return 1 }
    }
    let addr = match listener.local_addr() {
        Ok(a) => a,
        Err(_) => { let _ = listener.close(); return 2 }
    }
    let cli = match Net.tcp_connect(SockAddr.loopback(addr.port()), Clock.deadline_after_ns(2000000000u64)) {
        Ok(c) => c,
        Err(_) => { let _ = listener.close(); return 3 }
    }
    let pair = match listener.accept(Clock.deadline_after_ns(2000000000u64)) {
        Ok(p) => p,
        Err(_) => { let _ = cli.close(); let _ = listener.close(); return 4 }
    }
    let (srv, _peer) = pair
    let idle_ok = match srv.poll_ready(1u32, 0u64) {
        Err(e) => e == IoError.TimedOut,
        Ok(_) => false,
    }
    let _ = cli.write("hi".as_bytes(), Clock.deadline_after_ns(2000000000u64))
    let _ = srv.poll_ready(1u32, Clock.deadline_after_ns(2000000000u64))
    let ready_ok = match srv.poll_ready(1u32, 0u64) {
        Ok(ev) => (ev & 1u32) != 0u32,
        Err(_) => false,
    }
    let _ = srv.close()
    let _ = cli.close()
    let _ = listener.close()
    if !idle_ok { return 5 }
    if !ready_ok { return 6 }
    0
}
"#,
    )
    .expect("write pr.slime");
    let pr_out = dir.join("pr_out");
    let b_pr = Command::new(slime_bin())
        .args([
            "build",
            pr_src.to_str().expect("UTF-8 test path"),
            "--backend",
            "native",
            "--release",
            "-o",
        ])
        .arg(&pr_out)
        .output()
        .expect("build pr");
    assert!(
        b_pr.status.success(),
        "pr build failed:\n{}",
        String::from_utf8_lossy(&b_pr.stderr)
    );
    let r_pr = Command::new(pr_out.join(exe_name("pr")))
        .env("SLIME_GRANT_NET", "loopback")
        .output()
        .expect("run pr");
    assert!(
        r_pr.status.success() && String::from_utf8_lossy(&r_pr.stdout).trim() == "0",
        "poll_ready(0) failed: status={:?}\nstdout={}\nstderr={}",
        r_pr.status,
        String::from_utf8_lossy(&r_pr.stdout),
        String::from_utf8_lossy(&r_pr.stderr)
    );

    // 3. --fault-inject links barrier symbols; default build stays zero-symbol; web rejects flag.
    let fi_src = dir.join("fi.slime");
    fs::write(
        &fi_src,
        r#"pub fn main() -> i32 uses { Db } {
    let conn = match Db.open(":memory:", 18446744073709551615u64) {
        Ok(c) => c,
        Err(_) => { return 1 }
    }
    let brc = match Db.barrier("after_open") {
        Ok(_) => 0,
        Err(_) => 2,
    }
    let _ = conn.close()
    brc
}
"#,
    )
    .expect("write fi.slime");
    let def_out = dir.join("fi_def");
    let b_def = Command::new(slime_bin())
        .args([
            "build",
            fi_src.to_str().expect("UTF-8 test path"),
            "--backend",
            "native",
            "--release",
            "--emit-llvm",
            "-o",
        ])
        .arg(&def_out)
        .output()
        .expect("build fi def");
    assert!(
        b_def.status.success(),
        "fi def failed:\n{}",
        String::from_utf8_lossy(&b_def.stderr)
    );
    #[cfg(not(target_os = "windows"))]
    {
        let def_syms = nm_symbols(&def_out.join(exe_name("fi")));
        for forbidden in [
            "slime_cap_db_barrier",
            "slime_store_v1_barrier",
            "slime_store_v1_set_fault",
        ] {
            assert!(
                !def_syms.contains(forbidden),
                "default build leaked `{forbidden}`"
            );
        }
    }
    #[cfg(target_os = "windows")]
    {
        // Win64 PE images carry no symbol table for nm; verify the default
        // build emits no barrier call or stage string at all.
        let def_ir = fs::read_to_string(def_out.join("fi.ll")).expect("default IR");
        assert!(!def_ir.contains("@slime_cap_db_barrier("), "default IR called barrier");
        assert!(!def_ir.contains("after_open"), "default IR kept barrier stage");
        let def_bytes = fs::read(def_out.join(exe_name("fi"))).expect("default binary");
        assert!(
            !def_bytes.windows(10).any(|w| w == b"after_open"),
            "default binary leaked barrier stage"
        );
    }

    let fi_out = dir.join("fi_on");
    let b_fi = Command::new(slime_bin())
        .args([
            "build",
            fi_src.to_str().expect("UTF-8 test path"),
            "--backend",
            "native",
            "--release",
            "--fault-inject",
            "--emit-llvm",
            "-o",
        ])
        .arg(&fi_out)
        .output()
        .expect("build fi on");
    assert!(
        b_fi.status.success(),
        "fi on failed:\n{}",
        String::from_utf8_lossy(&b_fi.stderr)
    );
    #[cfg(not(target_os = "windows"))]
    {
        let fi_syms = nm_symbols(&fi_out.join(exe_name("fi")));
        assert!(
            fi_syms.contains("slime_cap_db_barrier"),
            "expected slime_cap_db_barrier with --fault-inject"
        );
        assert!(
            fi_syms.contains("slime_store_v1_barrier"),
            "expected slime_store_v1_barrier with --fault-inject"
        );
    }
    #[cfg(target_os = "windows")]
    {
        let fi_ir = fs::read_to_string(fi_out.join("fi.ll")).expect("fault-inject IR");
        assert!(fi_ir.contains("@slime_cap_db_barrier("), "fault-inject IR omitted barrier");
        let fi_bytes = fs::read(fi_out.join(exe_name("fi"))).expect("fault-inject binary");
        assert!(
            fi_bytes.windows(10).any(|w| w == b"after_open"),
            "fault-inject binary omitted barrier stage"
        );
    }
    let r_fi = Command::new(fi_out.join(exe_name("fi")))
        .env("SLIME_GRANT_DB", ":memory:")
        .output()
        .expect("run fi");
    assert!(
        r_fi.status.success() && String::from_utf8_lossy(&r_fi.stdout).trim() == "0",
        "fi run failed: stdout={} stderr={}",
        String::from_utf8_lossy(&r_fi.stdout),
        String::from_utf8_lossy(&r_fi.stderr)
    );

    let bad_web = Command::new(slime_bin())
        .args([
            "build",
            fi_src.to_str().expect("UTF-8 test path"),
            "--target",
            "web",
            "--fault-inject",
        ])
        .output()
        .expect("build web fault-inject");
    assert!(
        !bad_web.status.success(),
        "--fault-inject must be rejected on --target web"
    );

    let _ = fs::remove_dir_all(&dir);
}
