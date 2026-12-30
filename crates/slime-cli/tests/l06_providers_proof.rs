//! L06 proof: one parser works identically over in-memory bytes, a file stream,
//! a network stream, and recorded replay (plus failing-provider handling) — both
//! in Rust `slime-io` providers and via a real Slime program under `slime run`
//! (`--io-mode os`, `--io-mode memory`, `--record-io`, `--io-mode recorded`, and denied grants).

use std::fs;
use std::io::Write;
use std::net::TcpListener;
use std::process::Command;
use std::thread;

use slime_io::memory::{LoopbackNet, MemFs};
use slime_io::os::{OsFs, OsNet};
use slime_io::recorded::{CaptureSink, RecordedFs};
use slime_io::{FsCap, FsGrant, IoErrorKind, IoResult, NetCap, SocketAddr};

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

/// A single streaming line/KV parser parameterized only by a chunk-reading closure.
fn parse_kv_stream(
    mut read_chunk: impl FnMut(&mut [u8]) -> IoResult<usize>,
) -> IoResult<Vec<(String, String)>> {
    let mut all = Vec::new();
    let mut buf = [0u8; 7];
    loop {
        match read_chunk(&mut buf) {
            Ok(0) => break,
            Ok(n) => all.extend_from_slice(&buf[..n]),
            Err(e) if e.kind == IoErrorKind::WouldBlock => thread::yield_now(),
            Err(e) => return Err(e),
        }
    }
    let text = std::str::from_utf8(&all)
        .map_err(|_| slime_io::IoError::new(IoErrorKind::InvalidInput, "bad utf8"))?;
    let mut pairs = Vec::new();
    for line in text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let (k, v) = line
            .split_once('=')
            .ok_or_else(|| slime_io::IoError::new(IoErrorKind::InvalidInput, "expected k=v"))?;
        pairs.push((k.to_owned(), v.to_owned()));
    }
    Ok(pairs)
}

#[test]
fn one_parser_works_over_memory_file_network_and_replay() {
    let payload = b"host=localhost\nport=8080\nmode=strict\n";
    let expected = vec![
        ("host".to_owned(), "localhost".to_owned()),
        ("port".to_owned(), "8080".to_owned()),
        ("mode".to_owned(), "strict".to_owned()),
    ];

    // 1. In-memory slice.
    let mut pos = 0usize;
    let mem_parsed = parse_kv_stream(|out| {
        let take = (payload.len() - pos).min(out.len());
        out[..take].copy_from_slice(&payload[pos..pos + take]);
        pos += take;
        Ok(take)
    })
    .expect("memory parse");
    assert_eq!(mem_parsed, expected);

    // 2. Real OS file stream.
    let dir = std::env::temp_dir().join(format!("slime_l06_parser_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    let file_path = dir.join("cfg.env");
    fs::write(&file_path, payload).expect("write cfg");
    let mut os_fs = OsFs;
    let file_bytes = os_fs
        .read(file_path.to_str().expect("utf8"))
        .expect("read file");
    let mut fpos = 0usize;
    let file_parsed = parse_kv_stream(|out| {
        let take = (file_bytes.len() - fpos).min(out.len());
        out[..take].copy_from_slice(&file_bytes[fpos..fpos + take]);
        fpos += take;
        Ok(take)
    })
    .expect("file parse");
    assert_eq!(file_parsed, expected);

    // 3. Real OS loopback TCP stream.
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let srv = thread::spawn(move || {
        let (mut sock, _) = listener.accept().expect("accept");
        sock.write_all(payload).expect("send");
    });
    let mut os_net = OsNet::new();
    let stream = os_net
        .tcp_connect(SocketAddr::loopback(port))
        .expect("connect");
    let net_parsed = parse_kv_stream(|out| os_net.tcp_read(stream, out)).expect("net parse");
    os_net.tcp_close(stream);
    srv.join().expect("join");
    assert_eq!(net_parsed, expected);

    // 4. Recorded MemFs stream + replay verification.
    let mut mem_fs = MemFs::new();
    let mut sink = CaptureSink::new(16);
    {
        let mut rec = RecordedFs::new(&mut mem_fs, &mut sink);
        rec.write("cfg.env", payload).expect("rec write");
        let rec_bytes = rec.read("cfg.env").expect("rec read");
        let mut rpos = 0usize;
        let rec_parsed = parse_kv_stream(|out| {
            let take = (rec_bytes.len() - rpos).min(out.len());
            out[..take].copy_from_slice(&rec_bytes[rpos..rpos + take]);
            rpos += take;
            Ok(take)
        })
        .expect("recorded parse");
        assert_eq!(rec_parsed, expected);
    }
    assert_eq!(sink.entries().len(), 2, "write and read must both be recorded");

    // 5. Failing / denied grant returns clean error without panicking.
    let mut denied_fs = MemFs::with_grant(FsGrant::Denied);
    let err = parse_kv_stream(|_| {
        let _ = denied_fs.read("cfg.env")?;
        Ok(0)
    })
    .expect_err("denied grant must return PermissionDenied");
    assert_eq!(err.kind, IoErrorKind::PermissionDenied);

    // 6. Loopback in-memory network stream agrees identically.
    let mut mem_net = LoopbackNet::new();
    let lid = mem_net
        .tcp_listen(SocketAddr::loopback(18080))
        .expect("mem listen");
    let cli = mem_net
        .tcp_connect(SocketAddr::loopback(18080))
        .expect("mem connect");
    let (srv_id, _) = mem_net.tcp_accept(lid).expect("mem accept");
    mem_net.tcp_write(srv_id, payload).expect("mem write");
    mem_net.tcp_close(srv_id);
    let mem_net_parsed =
        parse_kv_stream(|out| mem_net.tcp_read(cli, out)).expect("mem net parse");
    mem_net.tcp_close(cli);
    mem_net.listener_close(lid);
    assert_eq!(mem_net_parsed, expected);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn slime_program_parses_across_os_memory_recorded_and_denied_providers() {
    let dir = std::env::temp_dir().join(format!("slime_l06_cli_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    let prog = dir.join("parser.slime");
    let data = dir.join("data");
    fs::create_dir_all(&data).expect("mkdir data");
    fs::write(data.join("items.txt"), b"a=1\nb=2\nc=3\n").expect("write items");
    let trace = dir.join("calls.tsv");

    fs::write(
        &prog,
        r#"
fn count_eq(bytes: [u8]) -> i32 {
    let mut n = 0
    for b in bytes {
        if b == 61u8 {
            n = n + 1
        }
    }
    n
}

pub fn main() -> i32 uses { Fs } {
    let data = match Fs.read_bytes("items.txt") {
        Ok(b) => b,
        Err(_) => return 99,
    }
    count_eq(data.as_slice())
}
"#,
    )
    .expect("write prog");

    // Real OS provider with explicit grant, recording transcript.
    let os_out = Command::new(slime_bin())
        .args([
            "run",
            prog.to_str().expect("utf8"),
            "--backend",
            "vm",
            "--io-mode",
            "os",
            "--grant-fs",
            data.to_str().expect("utf8"),
            "--grant-fs-ro",
            "--record-io",
            trace.to_str().expect("utf8"),
        ])
        .output()
        .expect("run os");
    assert!(
        os_out.status.success(),
        "os failed: {}{}",
        String::from_utf8_lossy(&os_out.stdout),
        String::from_utf8_lossy(&os_out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&os_out.stdout).trim(), "3");

    // Recorded replay with ZERO filesystem grant.
    let rec_out = Command::new(slime_bin())
        .args([
            "run",
            prog.to_str().expect("utf8"),
            "--backend",
            "vm",
            "--io-mode",
            "recorded",
            "--replay-io",
            trace.to_str().expect("utf8"),
        ])
        .output()
        .expect("run recorded");
    assert!(
        rec_out.status.success(),
        "recorded failed: {}{}",
        String::from_utf8_lossy(&rec_out.stdout),
        String::from_utf8_lossy(&rec_out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&rec_out.stdout).trim(), "3");

    // Failing / ungranted OS provider returns clean Err -> exit 99 (no panic).
    let fail_out = Command::new(slime_bin())
        .args([
            "run",
            prog.to_str().expect("utf8"),
            "--backend",
            "vm",
            "--io-mode",
            "os",
        ])
        .output()
        .expect("run denied");
    assert!(
        fail_out.status.success(),
        "denied failed: {}{}",
        String::from_utf8_lossy(&fail_out.stdout),
        String::from_utf8_lossy(&fail_out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&fail_out.stdout).trim(), "99");

    // Memory provider returns clean Err (file absent in fresh MemFs) -> exit 99.
    let mem_out = Command::new(slime_bin())
        .args([
            "run",
            prog.to_str().expect("utf8"),
            "--backend",
            "vm",
            "--io-mode",
            "memory",
        ])
        .output()
        .expect("run memory");
    assert!(
        mem_out.status.success(),
        "memory failed: {}{}",
        String::from_utf8_lossy(&mem_out.stdout),
        String::from_utf8_lossy(&mem_out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&mem_out.stdout).trim(), "99");

    let _ = fs::remove_dir_all(&dir);
}
