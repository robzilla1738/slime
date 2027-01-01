//! Merge 3 — Prove the path through the compiler:
//! 1. Empty / pure-CPU native release binaries link ZERO I/O, Net, Store, TLS, GPU, or recorder symbols.
//! 2. Standalone native TCP server executable runs from an empty temp dir (`SLIME_GRANT_NET=loopback`),
//!    accepts one loopback connection on port 0, reads a fragmented 1-byte-at-a-time HTTP request,
//!    writes HTTP 200 OK, closes cleanly, and links only system libs (zero GPU/store/tls, zero recorder with `--no-record`).
//! 3. Exact same Slime handler executes cleanly under `--io-mode memory` and `--io-mode recorded`
//!    (offline replay, zero live I/O) on both VM and Cranelift JIT, and denies ambient OS I/O.
//! 4. Standalone native `Db` program opens WAL + `synchronous=FULL` SQLite (`SLIME_GRANT_DB`),
//!    commits one durable row, gets `SIGKILL`ed before close, and a fresh native process reads it back.
//! 5. Missing `uses { Fs | Net | Db }` fails at check time with capability + source span diagnostics;
//!    missing runtime grants fail cleanly with `PermissionDenied`.

#[path = "support/recording.rs"]
mod recording;

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn exe_name(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

fn temp_dir(label: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "slime_merge3_{label}_{}_{}",
        std::process::id(),
        SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |t| t.as_nanos())
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir");
    d
}

fn nm_symbols(bin: &Path) -> String {
    let out = Command::new("nm").arg(bin).output().expect("nm");
    assert!(out.status.success(), "nm failed: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[cfg(target_os = "macos")]
fn linked_dylibs(bin: &Path) -> Vec<String> {
    let out = Command::new("otool").args(["-L"]).arg(bin).output().expect("otool -L");
    assert!(out.status.success(), "otool -L failed");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .skip(1)
        .map(|l| l.split_whitespace().next().unwrap_or("").to_owned())
        .filter(|s| !s.is_empty())
        .collect()
}

#[test]
fn merge3_empty_and_cpu_binary_hygiene() {
    let dir = temp_dir("hygiene");
    let src = dir.join("calc.slime");
    fs::write(
        &src,
        "pub fn add(a: i32, b: i32) -> i32 { a + b }\npub fn main() -> i32 { add(20, 22) - 42 }\n",
    )
    .expect("write calc");
    let out_dir = dir.join("out");
    let build = Command::new(slime_bin())
        .args(["build", src.to_str().expect("UTF-8 test path"), "--target", "native", "--release", "--out"])
        .arg(&out_dir)
        .output()
        .expect("build calc");
    assert!(build.status.success(), "build failed:\n{}", String::from_utf8_lossy(&build.stderr));
    let bin = out_dir.join(exe_name("calc"));
    let run = Command::new(&bin).output().expect("run calc");
    assert!(run.status.success(), "calc failed: {:?}", run.status);

    let syms = nm_symbols(&bin);
    for forbidden in [
        "slime_cap_",
        "slime_io_",
        "slime_net_",
        "slime_store_",
        "slime_tls_",
        "slime_record_",
        "slime_ckpt_",
        "slime_slimerun_",
        "slime_gpu",
        "MTLCreateSystemDefaultDevice",
        "wgpu",
    ] {
        assert!(!syms.contains(forbidden), "pure CPU binary must not contain `{forbidden}`");
    }
    #[cfg(target_os = "macos")]
    {
        let libs = linked_dylibs(&bin);
        assert_eq!(libs, vec!["/usr/lib/libSystem.B.dylib".to_owned()], "unexpected dylibs: {libs:?}");
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn merge3_standalone_native_tcp_server_fragmented_http_and_hygiene() {
    let dir = temp_dir("tcp");
    let empty_cwd = dir.join("empty_cwd");
    fs::create_dir_all(&empty_cwd).expect("mkdir cwd");
    let src = dir.join("http_once.slime");
    fs::write(
        &src,
        r#"pub fn main() -> i32 uses { Net } {
    let max_dl = 18446744073709551615u64
    let listener = match Net.tcp_listen(SockAddr.loopback(0u32)) {
        Ok(l) => l,
        Err(e) => { return if e == IoError.PermissionDenied { 13 } else { 10 } }
    }
    let local = match listener.local_addr() {
        Ok(a) => a,
        Err(_) => { let _ = listener.close(); return 20 }
    }
    print("PORT=")
    println(local.port())
    let accepted = match listener.accept(max_dl) {
        Ok(p) => p,
        Err(_) => { let _ = listener.close(); return 30 }
    }
    let (stream, _peer) = accepted
    let mut hdr_end = 0usize
    let mut total = 0usize
    let mut prev3 = 0u8
    let mut prev2 = 0u8
    let mut prev1 = 0u8
    let mut done = false
    let mut read_err = false
    while !done && total < 256usize {
        let mut chunk = [0u8; 1]
        match stream.read(chunk.as_slice(), max_dl) {
            Ok(0usize) => { done = true }
            Ok(n) => {
                let b = chunk[0usize]
                total = total + n
                if prev3 == 13u8 && prev2 == 10u8 && prev1 == 13u8 && b == 10u8 {
                    hdr_end = total
                    done = true
                }
                prev3 = prev2
                prev2 = prev1
                prev1 = b
            }
            Err(_) => {
                read_err = true
                done = true
            }
        }
    }
    let rc = if read_err {
        40
    } else if hdr_end == 0usize {
        41
    } else {
        let resp = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
        let wr = stream.write(resp.as_bytes(), max_dl)
        let _ = stream.shutdown_write()
        match wr {
            Ok(n) if n > 0usize => 0,
            _ => 42,
        }
    }
    let _ = stream.close()
    let _ = listener.close()
    rc
}
"#,
    )
    .expect("write http_once.slime");
    let out_dir = dir.join("out");
    let build = Command::new(slime_bin())
        .args(["build", src.to_str().expect("UTF-8 test path"), "--target", "native", "--release", "--out"])
        .arg(&out_dir)
        .output()
        .expect("build http_once");
    assert!(
        build.status.success(),
        "http_once build failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let bin = out_dir.join(exe_name("http_once"));

    // 1. Deny-by-default check: running without SLIME_GRANT_NET must refuse with PermissionDenied (13).
    let denied = Command::new(&bin)
        .current_dir(&empty_cwd)
        .env_remove("SLIME_GRANT_NET")
        .output()
        .expect("run denied");
    assert_eq!(String::from_utf8_lossy(&denied.stdout).trim(), "13",
        "server must deny ambient net without grant: stdout={:?} stderr={:?}",
        String::from_utf8_lossy(&denied.stdout), String::from_utf8_lossy(&denied.stderr));

    // 2. Real loopback TCP with 1-byte fragmented request from empty working directory.
    let mut child = Command::new(&bin)
        .current_dir(&empty_cwd)
        .env("SLIME_GRANT_NET", "loopback")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn server");
    let stdout = child.stdout.take().expect("stdout");
    let mut reader = BufReader::new(stdout);
    let mut port_line = String::new();
    reader.read_line(&mut port_line).expect("read PORT line");
    let port: u16 = port_line
        .trim()
        .strip_prefix("PORT=")
        .expect("PORT= prefix")
        .parse()
        .expect("parse port");
    assert!(port > 0);

    let mut client = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    client.set_read_timeout(Some(Duration::from_secs(5))).expect("timeout");
    for &b in b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n" {
        client.write_all(&[b]).expect("write 1 byte");
        client.flush().expect("flush");
        thread::sleep(Duration::from_millis(1));
    }
    let mut resp = String::new();
    client.read_to_string(&mut resp).expect("read response");
    assert!(resp.starts_with("HTTP/1.1 200 OK\r\n"), "bad resp: {resp:?}");
    assert!(resp.ends_with("\r\n\r\nok"), "bad body: {resp:?}");

    let mut rest = String::new();
    reader.read_to_string(&mut rest).expect("read server exit code");
    let status = child.wait().expect("wait server");
    assert!(status.success(), "server exited {status:?}");
    assert_eq!(rest.trim(), "0", "server returned non-zero: {rest:?}");

    // 3. Unrelated dependencies stay out of both profiles.
    let plain = recording::build_without_recorder(&src, &bin);
    let off_symbols = nm_symbols(&plain);
    recording::assert_no_recorder_symbols(&off_symbols);
    let syms = format!("{}\n{off_symbols}", nm_symbols(&bin));
    for forbidden in [
        "slime_store_",
        "slime_tls_",
        "slime_gpu",
        "sqlite3_",
        "SSL_",
        "MTLCreateSystemDefaultDevice",
        "wgpu",
    ] {
        assert!(!syms.contains(forbidden), "TCP server must not contain `{forbidden}`");
    }
    #[cfg(target_os = "macos")]
    {
        let libs = linked_dylibs(&bin);
        assert_eq!(libs, vec!["/usr/lib/libSystem.B.dylib".to_owned()], "unexpected dylibs: {libs:?}");
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn merge3_same_handler_runs_on_memory_and_recorded_offline() {
    let dir = temp_dir("memrec");
    let src = dir.join("handler.slime");
    let transcript = dir.join("handler.io.tsv");
    fs::write(
        &src,
        r#"pub fn handle_once() -> u64 uses { Fs, Clock } {
    let t0 = Clock.now_ns()
    let f = match Fs.open("note.txt", 15u32) {
        Ok(h) => h,
        Err(e) => { return if e == IoError.PermissionDenied { 1003u64 } else { 1000u64 } }
    }
    let payload = "hello"
    let wr = f.write(payload.as_bytes())
    let sy = f.sync()
    let cl = f.close()
    match wr {
        Ok(5usize) => (),
        _ => { let _ = sy; let _ = cl; return 2001u64 }
    }
    match sy { Ok(_) => (), Err(_) => { let _ = cl; return 2002u64 } }
    match cl { Ok(_) => (), Err(_) => { return 2003u64 } }
    let meta = match Fs.stat("note.txt") {
        Ok(m) => m,
        Err(_) => { return 2004u64 }
    }
    let f2 = match Fs.open("note.txt", 1u32) {
        Ok(h) => h,
        Err(_) => { return 2005u64 }
    }
    let mut buf = [0u8; 8]
    let rd = f2.read(buf.as_slice())
    let cl2 = f2.close()
    match cl2 { Ok(_) => (), Err(_) => { return 2006u64 } }
    match rd {
        Ok(n) => n.to_u64() + meta.size() + (if t0 >= 0u64 { 1u64 } else { 0u64 }),
        Err(_) => 2007u64,
    }
}
"#,
    )
    .expect("write handler.slime");

    // Memory mode + record transcript on VM
    let vm_mem = Command::new(slime_bin())
        .args([
            "run", src.to_str().expect("UTF-8 test path"),
            "--fn", "handle_once",
            "--backend", "vm",
            "--io-mode", "memory",
            "--record-io", transcript.to_str().expect("UTF-8 test path"),
            "--no-record", "--json",
        ])
        .output()
        .expect("vm memory");
    let vm_mem_out = String::from_utf8_lossy(&vm_mem.stdout);
    assert!(vm_mem.status.success(), "vm mem failed: {vm_mem_out}\n{}", String::from_utf8_lossy(&vm_mem.stderr));
    assert!(vm_mem_out.contains("\"result\":11") || vm_mem_out.contains("\"result\": 11"), "{vm_mem_out}");

    // Same handler on Cranelift JIT in memory mode
    let jit_mem = Command::new(slime_bin())
        .args([
            "run", src.to_str().expect("UTF-8 test path"),
            "--fn", "handle_once",
            "--backend", "jit",
            "--io-mode", "memory",
            "--no-record", "--json",
        ])
        .output()
        .expect("jit memory");
    let jit_mem_out = String::from_utf8_lossy(&jit_mem.stdout);
    assert!(jit_mem.status.success(), "jit mem failed: {jit_mem_out}\n{}", String::from_utf8_lossy(&jit_mem.stderr));
    assert!(jit_mem_out.contains("\"result\":11") || jit_mem_out.contains("\"result\": 11"), "{jit_mem_out}");

    // Same handler offline on recorded transcript (VM & JIT, zero grants, zero live I/O)
    for backend in ["vm", "jit"] {
        let rec = Command::new(slime_bin())
            .args([
                "run", src.to_str().expect("UTF-8 test path"),
                "--fn", "handle_once",
                "--backend", backend,
                "--io-mode", "recorded",
                "--replay-io", transcript.to_str().expect("UTF-8 test path"),
                "--no-record", "--json",
            ])
            .output()
            .expect("recorded replay");
        let rec_out = String::from_utf8_lossy(&rec.stdout);
        assert!(rec.status.success(), "{backend} recorded failed: {rec_out}\n{}", String::from_utf8_lossy(&rec.stderr));
        assert!(rec_out.contains("\"result\":11") || rec_out.contains("\"result\": 11"), "{backend}: {rec_out}");
    }

    // Same handler under OS mode with NO grants must return PermissionDenied (3 -> 1003)
    let denied = Command::new(slime_bin())
        .args([
            "run", src.to_str().expect("UTF-8 test path"),
            "--fn", "handle_once",
            "--backend", "vm",
            "--io-mode", "os",
            "--no-record", "--json",
        ])
        .output()
        .expect("os denied");
    let denied_out = String::from_utf8_lossy(&denied.stdout);
    assert!(denied.status.success(), "expected handled Err(3): {}", String::from_utf8_lossy(&denied.stderr));
    assert!(denied_out.contains("1003"), "expected PermissionDenied (1003), got: {denied_out}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn merge3_native_db_wal_sigkill_durability() {
    let dir = temp_dir("db_kill");
    let db_path = dir.join("durable.db");
    let db_str = db_path.to_str().expect("UTF-8 test path").replace('\\', "/");
    let writer_src = dir.join("db_writer.slime");
    let reader_src = dir.join("db_reader.slime");
    fs::write(
        &writer_src,
        format!(
            r#"pub fn main() -> i32 uses {{ Db, Clock }} {{
    let max_dl = 18446744073709551615u64
    let mut conn = match Db.open("{db_str}", max_dl) {{
        Ok(c) => c,
        Err(e) => {{ return if e == DbError.PermissionDenied {{ 28 }} else {{ 10 }} }}
    }}
    let ddl = match conn.prepare("CREATE TABLE IF NOT EXISTS items (id INTEGER PRIMARY KEY, val INTEGER NOT NULL)") {{
        Ok(s) => s,
        Err(_) => {{ let _ = conn.close(); return 20 }}
    }}
    let _ = ddl.exec(max_dl)
    let _ = ddl.finalize()
    let tx = match conn.begin_tx(max_dl) {{
        Ok(t) => t,
        Err(_) => {{ let _ = conn.close(); return 30 }}
    }}
    let ins = match conn.prepare("INSERT OR REPLACE INTO items (id, val) VALUES (?1, ?2)") {{
        Ok(s) => s,
        Err(_) => {{ let _ = tx.rollback(); let _ = conn.close(); return 40 }}
    }}
    let _ = ins.bind_i64(1i32, 7i64)
    let _ = ins.bind_i64(2i32, 4242i64)
    let ex = ins.exec(max_dl)
    let _ = ins.finalize()
    match ex {{
        Ok(_) => (),
        Err(_) => {{ let _ = tx.rollback(); let _ = conn.close(); return 50 }}
    }}
    match tx.commit() {{
        Ok(_) => (),
        Err(_) => {{ let _ = conn.close(); return 60 }}
    }}
    println("COMMITTED")
    let stop = Clock.now_ns() + 10000000000u64
    while Clock.now_ns() < stop {{}}
    let _ = conn.close()
    0
}}
"#
        ),
    )
    .expect("write db_writer");
    fs::write(
        &reader_src,
        format!(
            r#"pub fn main() -> i32 uses {{ Db }} {{
    let max_dl = 18446744073709551615u64
    let mut conn = match Db.open("{db_str}", max_dl) {{
        Ok(c) => c,
        Err(e) => {{ return if e == DbError.PermissionDenied {{ 28 }} else {{ 10 }} }}
    }}
    let stmt = match conn.prepare("SELECT val FROM items WHERE id = ?1") {{
        Ok(s) => s,
        Err(_) => {{ let _ = conn.close(); return 20 }}
    }}
    let _ = stmt.bind_i64(1i32, 7i64)
    let rows = match stmt.query(max_dl) {{
        Ok(r) => r,
        Err(_) => {{ let _ = stmt.finalize(); let _ = conn.close(); return 30 }}
    }}
    let val = match rows.cell_i64(0u32, 0u32) {{
        Ok(v) => v,
        Err(_) => {{
            let _ = rows.free()
            let _ = stmt.finalize()
            let _ = conn.close()
            return 40
        }}
    }}
    let _ = rows.free()
    let _ = stmt.finalize()
    let _ = conn.close()
    if val == 4242i64 {{ 0 }} else {{ 99 }}
}}
"#
        ),
    )
    .expect("write db_reader");

    let out_dir = dir.join("out");
    for src in [&writer_src, &reader_src] {
        let build = Command::new(slime_bin())
            .args(["build", src.to_str().expect("UTF-8 test path"), "--target", "native", "--release", "--out"])
            .arg(&out_dir)
            .output()
            .expect("build db bin");
        assert!(
            build.status.success(),
            "build {} failed:\n{}",
            src.display(),
            String::from_utf8_lossy(&build.stderr)
        );
    }

    let writer_bin = out_dir.join(exe_name("db_writer"));
    let reader_bin = out_dir.join(exe_name("db_reader"));

    // 1. Reader without SLIME_GRANT_DB must deny (PermissionDenied=18 -> 28).
    let denied = Command::new(&reader_bin)
        .env_remove("SLIME_GRANT_DB")
        .output()
        .expect("run db_reader denied");
    assert_eq!(String::from_utf8_lossy(&denied.stdout).trim(), "28",
        "expected 10 + DbError::PermissionDenied(18), got stdout={:?}",
        String::from_utf8_lossy(&denied.stdout));

    // 2. Spawn writer, wait for "COMMITTED\n", then SIGKILL immediately before conn.close().
    let mut child = Command::new(&writer_bin)
        .env("SLIME_GRANT_DB", &db_path)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn db_writer");
    let mut reader = BufReader::new(child.stdout.take().expect("stdout"));
    let mut line = String::new();
    reader.read_line(&mut line).expect("read COMMITTED");
    assert_eq!(line.trim(), "COMMITTED");
    child.kill().expect("SIGKILL db_writer");
    let _ = child.wait();

    // 3. Fresh native process reopens WAL DB and verifies committed row survived SIGKILL.
    let read_out = Command::new(&reader_bin)
        .env("SLIME_GRANT_DB", &db_path)
        .output()
        .expect("run db_reader");
    assert!(read_out.status.success(), "db_reader failed: {:?}", read_out.status);
    assert_eq!(String::from_utf8_lossy(&read_out.stdout).trim(), "0",
        "db_reader returned unexpected code: {:?}", String::from_utf8_lossy(&read_out.stdout));

    let plain = recording::build_without_recorder(&reader_src, &reader_bin);
    let off_symbols = nm_symbols(&plain);
    recording::assert_no_recorder_symbols(&off_symbols);
    let syms = format!("{}\n{off_symbols}", nm_symbols(&reader_bin));
    for forbidden in ["slime_tls_", "slime_gpu", "SSL_", "wgpu"] {
        assert!(!syms.contains(forbidden), "DB binary must not contain `{forbidden}`");
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn merge3_net_accept_deadline_parity_vm_jit_native() {
    let dir = temp_dir("net_dl");
    let src = dir.join("net_dl.slime");
    fs::write(
        &src,
        r#"pub fn main() -> i32 uses { Net, Clock } {
    let l = match Net.tcp_listen(SockAddr.loopback(0u32)) {
        Ok(h) => h,
        Err(_) => { return 10 }
    }
    let wb = match l.accept(0u64) {
        Ok((s, _)) => { let _ = s.close(); 1 },
        Err(e) => if e == IoError.WouldBlock { 0 } else { 2 },
    }
    let t0 = Clock.now_ns()
    let dl = t0 + 250000000u64
    let to = match l.accept(dl) {
        Ok((s, _)) => { let _ = s.close(); 1 },
        Err(e) => if e == IoError.TimedOut { 0 } else { 2 },
    }
    let elapsed_ms = (Clock.now_ns() - t0) / 1000000u64
    let _ = l.close()
    if wb == 0 && to == 0 && elapsed_ms >= 200u64 { 0 } else { 100 + wb * 10 + to }
}
"#,
    )
    .expect("write net_dl");
    for backend in ["vm", "jit", "native"] {
        let out = Command::new(slime_bin())
            .args([
                "run", src.to_str().expect("UTF-8 test path"),
                "--backend", backend,
                "--grant-net", "loopback",
                "--no-record", "--json",
            ])
            .output()
            .expect("run net_dl");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success(), "{backend} failed: {stdout}\n{}", String::from_utf8_lossy(&out.stderr));
        assert!(
            stdout.contains("\"result\":0") || stdout.contains("\"result\": 0"),
            "{backend} expected result 0 (WouldBlock on dl=0, TimedOut >= 200ms on dl=+250ms): {stdout}"
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn merge3_db_deadline_epoch_parity_vm_jit_native() {
    let dir = temp_dir("db_dl");
    let db_path = dir.join("busy.db");
    let db_str = db_path.to_str().expect("UTF-8 test path").replace('\\', "/");
    let src = dir.join("db_dl.slime");
    fs::write(
        &src,
        format!(
            r#"pub fn main() -> i32 uses {{ Db, Clock }} {{
    let max_dl = 18446744073709551615u64
    let mut conn = match Db.open("{db_str}", max_dl) {{
        Ok(c) => c,
        Err(_) => {{ return 10 }}
    }}
    let t0 = Clock.now_ns()
    let dl = t0 + 250000000u64
    let rc = match conn.begin_tx(dl) {{
        Ok(tx) => {{ let _ = tx.rollback(); 1 }}
        Err(e) => if e == DbError.TimedOut {{ 0 }} else {{ 2 }}
    }}
    let elapsed_ms = (Clock.now_ns() - t0) / 1000000u64
    let _ = conn.close()
    if rc == 0 && elapsed_ms >= 200u64 {{ 0 }} else {{ 100 + rc }}
}}
"#
        ),
    )
    .expect("write db_dl");

    // Hold a real SQLite BEGIN IMMEDIATE write lock from Python while VM, JIT, and Native contend.
    let mut locker = Command::new("python3")
        .args([
            "-c",
            "import sqlite3, sys; c = sqlite3.connect(sys.argv[1], timeout=0, isolation_level=None); c.execute('PRAGMA journal_mode=WAL'); c.execute('CREATE TABLE IF NOT EXISTS t(x INT)'); c.execute('BEGIN IMMEDIATE'); print('LOCKED', flush=True); sys.stdin.readline(); c.execute('ROLLBACK')",
            &db_str,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn locker");
    let mut lout = BufReader::new(locker.stdout.take().expect("locker stdout"));
    let mut locked_line = String::new();
    lout.read_line(&mut locked_line).expect("read LOCKED");
    assert_eq!(locked_line.trim(), "LOCKED");

    for backend in ["vm", "jit", "native"] {
        let out = Command::new(slime_bin())
            .args([
                "run", src.to_str().expect("UTF-8 test path"),
                "--backend", backend,
                "--grant-db", &db_str,
                "--no-record", "--json",
            ])
            .output()
            .expect("run db_dl");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success(), "{backend} failed: {stdout}\n{}", String::from_utf8_lossy(&out.stderr));
        assert!(
            stdout.contains("\"result\":0") || stdout.contains("\"result\": 0"),
            "{backend} expected TimedOut >= 200ms: {stdout}"
        );
    }

    let _ = locker.stdin.as_mut().expect("piped lock holder stdin").write_all(b"\n");
    let _ = locker.wait();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn merge3_missing_capability_diagnostics() {
    let dir = temp_dir("missing_cap");
    for (name, cap, src) in [
        ("no_fs.slime", "Fs", "pub fn bad() -> Result<File, IoError> {\n    Fs.open(\"x\", 1u32)\n}\n"),
        ("no_net.slime", "Net", "pub fn bad() -> Result<TcpListener, IoError> {\n    Net.tcp_listen(SockAddr.loopback(0u32))\n}\n"),
        ("no_db.slime", "Db", "pub fn bad() -> Result<DbConn, DbError> {\n    Db.open(\"x.db\", 0u64)\n}\n"),
    ] {
        let p = dir.join(name);
        fs::write(&p, src).expect("write");
        let out = Command::new(slime_bin())
            .args(["check", p.to_str().expect("UTF-8 test path"), "--json"])
            .output()
            .expect("check");
        assert!(!out.status.success(), "{name} must fail check");
        let combined = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(combined.contains(cap), "{name} missing cap `{cap}` in diag: {combined}");
        assert!(combined.contains("line") && combined.contains(":2") || combined.contains("\"line\":2") || combined.contains("\"line\": 2"),
            "{name} missing call-site line span in diag: {combined}");
    }
    let _ = fs::remove_dir_all(&dir);
}
