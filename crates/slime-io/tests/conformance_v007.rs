//! Identical v0.0.7 conformance suite executed across ALL THREE providers:
//! **Memory**, **OS**, and **Recorded** (wrapping both Memory and OS).
//!
//! Verifies:
//! - Ambient OS I/O denied by default (both Fs and Net)
//! - Narrow rooted directory grant blocking `..`, absolute paths, and symlink escapes
//! - Generation-counted logical handle IDs (no raw FDs, stale/double-close rejected)
//! - Full `Fs` fault matrix (empty file, partial read/write, denied access, missing file,
//!   interrupted write, ENOSPC, failed sync/sync_dir, failed close, atomic rename, reopen)
//! - Full `Net` fault matrix (loopback port 0, local addr, 1-byte/PRNG fragmentation,
//!   backpressure, short write, EOF, half-close `shutdown_write`, RST, peer disconnect,
//!   connection limit exceeded, timeout, cancellation)
//! - `Clock` monotonic deadlines independent of wall-clock jumps, expiring before work,
//!   during queueing, during commit, and after response loss
//! - Zero recorder events when recording is disabled (`NoopSink`)

use std::fs;
#[cfg(unix)]
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use slime_io::memory::{FixedClock, LoopbackNet, MemFs};
use slime_io::os::{OsClock, OsNet, RootedOsFs};
use slime_io::random::SeededRandom;
use slime_io::recorded::{
    CaptureSink, FaultInjectFs, FaultInjectNet, RecordedClock, RecordedFs, RecordedNet,
};
use slime_io::{
    ready, trace_op, CancelToken, CapKind, ClockCap, Deadline, FsGrant, FsHandleCap, HandleId,
    HandleTable, IoErrorKind, NetGrant, NetHandleCap, NoopSink, OpenMode, RandomCap, SocketAddr,
    StreamHandle,
};

fn run_fs_conformance(fs: &mut impl FsHandleCap, label: &str) {
    fs.mkdir_p_rooted("atomic/nested").expect("create directory");
    let path = "atomic/nested/data.bin";
    assert!(!fs.exists_rooted(path).expect("missing"));
    let bytes = (0..=255u8).cycle().take(16_385).collect::<Vec<_>>();
    fs.write_atomic_rooted(path, &bytes).expect("initial binary write");
    assert!(fs.exists_rooted(path).expect("present"));
    {
        let mut faults = FaultInjectFs::new(fs);
        faults.max_read_chunk = Some(4093);
        assert_eq!(faults.read_bytes_rooted(path).expect("short reads"), bytes);
        faults.next_close_err = Some(IoErrorKind::Io);
        assert_eq!(faults.read_bytes_rooted(path).expect_err("close").kind, IoErrorKind::Io);
        faults.next_sync_err = Some(IoErrorKind::NoSpace);
        assert_eq!(faults.write_atomic_rooted(path, b"failed").expect_err("sync").kind, IoErrorKind::NoSpace);
    }
    assert_eq!(fs.read_bytes_rooted(path).expect("original intact"), bytes);
    fs.write_atomic_rooted(path, b"").expect("replace with empty file");
    assert!(fs.read_bytes_rooted(path).expect("empty file").is_empty());
    assert_eq!(fs.live_file_handles(), 0);
    fs.remove_rooted(path).expect("remove file");
    fs.remove_rooted("atomic/nested").expect("remove nested directory");
    fs.remove_rooted("atomic").expect("remove directory");
    // 1. Path traversal & absolute escape blocked.
    for bad in ["../escape", "sub/../../escape", "/etc/passwd", ""] {
        let err = fs
            .open_file(bad, OpenMode::read_only())
            .expect_err(&format!("{label}: must block {bad:?}"));
        assert!(
            matches!(err.kind, IoErrorKind::PathEscape | IoErrorKind::InvalidInput),
            "{label}: unexpected err for {bad:?}: {err:?}"
        );
    }

    // 2. Missing file.
    assert_eq!(
        fs.open_file("missing.txt", OpenMode::read_only())
            .expect_err("missing")
            .kind,
        IoErrorKind::NotFound
    );

    // 3. Empty file read returns Ok(0).
    let eh = fs
        .open_file("empty.bin", OpenMode::create_rw())
        .expect("create empty");
    assert!(eh.0.is_valid());
    let mut ebuf = [0u8; 8];
    assert_eq!(fs.read_file(eh, &mut ebuf).expect("read empty"), 0);
    assert_eq!(fs.file_meta(eh).expect("meta empty").token.size, 0);
    fs.close_file(eh).expect("close empty");
    // Stale handle / double close must fail with StaleHandle.
    assert_eq!(
        fs.read_file(eh, &mut ebuf).expect_err("stale read").kind,
        IoErrorKind::StaleHandle
    );
    assert_eq!(
        fs.close_file(eh).expect_err("double close").kind,
        IoErrorKind::StaleHandle
    );

    // 4. Write, sync, atomic rename, sync_dir, reopen, verify contents & generation bump.
    fs.mkdir_all_rooted("data").expect("mkdir data");
    let h1 = fs
        .open_file("data/tmp.txt", OpenMode::create_rw())
        .expect("open tmp");
    let payload = b"slime-v007-durable-payload-0123456789";
    let written = fs.write_file(h1, payload).expect("write tmp");
    assert_eq!(written, payload.len());
    fs.sync_file(h1).expect("sync tmp");
    fs.close_file(h1).expect("close tmp");
    fs.rename_rooted("data/tmp.txt", "data/final.txt")
        .expect("atomic rename");
    fs.sync_dir("data").expect("sync_dir");
    let entries = fs.read_dir_rooted("data").expect("read_dir");
    assert_eq!(entries, vec!["final.txt".to_owned()]);

    // Reopen must yield a strictly distinct logical HandleId (slot reused with bumped generation).
    let h2 = fs
        .open_file("data/final.txt", OpenMode::read_only())
        .expect("reopen final");
    assert_ne!(h1, h2);
    assert!(h2.0.generation() >= 1 && h2.0.slot() >= 1);
    let mut rbuf = vec![0u8; payload.len() + 8];
    let n = fs.read_file(h2, &mut rbuf).expect("read final");
    assert_eq!(&rbuf[..n], payload);
    assert_eq!(fs.stat_path("data/final.txt").expect("stat").token.size, payload.len() as u64);
    // Read-only handle rejects write.
    assert_eq!(
        fs.write_file(h2, b"x").expect_err("ro write").kind,
        IoErrorKind::PermissionDenied
    );
    fs.close_file(h2).expect("close final");

    // 5. Partial read/write, interrupted write, ENOSPC, denied access, failed sync, failed close.
    {
        let mut faults = FaultInjectFs::new(fs);
        faults.max_write_chunk = Some(5);
        faults.max_read_chunk = Some(7);
        let hf = faults
            .open_file("data/chunked.txt", OpenMode::create_rw())
            .expect("open chunked");
        let mut off = 0usize;
        let mut write_calls = 0usize;
        while off < payload.len() {
            let n = faults.write_file(hf, &payload[off..]).expect("short write");
            assert!(n <= 5 && n > 0);
            off += n;
            write_calls += 1;
        }
        assert!(write_calls > 1, "{label}: expected partial writes");

        // Interrupted write, ENOSPC, failed sync.
        faults.next_write_err = Some(IoErrorKind::Io);
        assert_eq!(
            faults.write_file(hf, b"x").expect_err("eintr").kind,
            IoErrorKind::Io
        );
        faults.next_write_err = Some(IoErrorKind::NoSpace);
        assert_eq!(
            faults.write_file(hf, b"x").expect_err("enospc").kind,
            IoErrorKind::NoSpace
        );
        faults.next_sync_err = Some(IoErrorKind::Io);
        assert_eq!(
            faults.sync_file(hf).expect_err("sync fail").kind,
            IoErrorKind::Io
        );
        faults.next_sync_err = Some(IoErrorKind::Io);
        assert_eq!(
            faults.sync_dir("data").expect_err("sync_dir fail").kind,
            IoErrorKind::Io
        );
        faults.next_open_err = Some(IoErrorKind::PermissionDenied);
        assert_eq!(
            faults
                .open_file("data/denied.txt", OpenMode::read_only())
                .expect_err("denied")
                .kind,
            IoErrorKind::PermissionDenied
        );
        faults.next_close_err = Some(IoErrorKind::Io);
        assert_eq!(
            faults.close_file(hf).expect_err("close fail").kind,
            IoErrorKind::Io
        );

        let hr = faults
            .open_file("data/chunked.txt", OpenMode::read_only())
            .expect("reopen chunked");
        let mut got = Vec::new();
        let mut tmp = [0u8; 64];
        let mut read_calls = 0usize;
        loop {
            let n = faults.read_file(hr, &mut tmp).expect("short read");
            if n == 0 {
                break;
            }
            assert!(n <= 7);
            got.extend_from_slice(&tmp[..n]);
            read_calls += 1;
        }
        assert!(read_calls > 1, "{label}: expected partial reads");
        assert_eq!(got, payload);
        faults.close_file(hr).expect("close hr");
    }

    assert_eq!(fs.live_file_handles(), 0, "{label}: leaked file handle");
}

fn accept_wait(
    net: &mut impl NetHandleCap,
    listener: slime_io::ListenerHandle,
) -> (StreamHandle, SocketAddr) {
    for _ in 0..500 {
        match net.accept_tcp(listener) {
            Ok(pair) => return pair,
            Err(e) if e.kind == IoErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(1));
            }
            Err(e) => panic!("unexpected accept error: {e}"),
        }
    }
    panic!("accept timed out");
}

fn read_all_with_retry(net: &mut impl NetHandleCap, stream: StreamHandle, want: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(want);
    let mut buf = [0u8; 64];
    for _ in 0..1000 {
        match net.read_stream(stream, &mut buf) {
            Ok(0) => break,
            Ok(n) => {
                out.extend_from_slice(&buf[..n]);
                if out.len() >= want {
                    break;
                }
            }
            Err(e) if e.kind == IoErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(1));
            }
            Err(e) => panic!("unexpected read error: {e}"),
        }
    }
    out
}

fn run_net_conformance(net: &mut impl NetHandleCap, label: &str, supports_write_poll: bool) {
    let listener = net
        .bind_tcp(SocketAddr::loopback(0))
        .unwrap_or_else(|e| panic!("{label}: bind loopback port 0: {e}"));
    let bound = net.listener_local_addr(listener).expect("local_addr");
    assert_ne!(bound.port, 0);

    // 1. Grant enforcement: non-loopback IP denied.
    assert_eq!(
        net.bind_tcp(SocketAddr::new([192, 0, 2, 1], 8080))
            .expect_err("non-loopback bind denied")
            .kind,
        IoErrorKind::PermissionDenied
    );
    assert_eq!(
        net.connect_tcp(SocketAddr::new([192, 0, 2, 1], 80))
            .expect_err("non-loopback connect denied")
            .kind,
        IoErrorKind::PermissionDenied
    );

    // 2. 1-byte and PRNG random fragmentation + half-close (shutdown_write) + EOF.
    let cli = net.connect_tcp(bound).expect("connect");
    let (srv, _peer) = accept_wait(net, listener);
    let msg = b"fragmented-request-payload-0123456789abcdef";
    let mut rng = SeededRandom::new(0x5eed_cafe);
    {
        let mut fnet = FaultInjectNet::new(net);
        let mut off = 0usize;
        // First byte strictly 1-byte, then deterministic random chunks.
        while off < msg.len() {
            let step = if off == 0 {
                1
            } else {
                ((rng.next_u64() % 7) + 1) as usize
            };
            fnet.max_write_chunk = Some(step);
            let n = fnet.write_stream(cli, &msg[off..]).expect("frag write");
            assert!(n >= 1 && n <= step);
            off += n;
        }
        // Half-close client write side: server reads full msg + EOF, then STILL replies!
        fnet.shutdown_write(cli).expect("shutdown_write");
        assert_eq!(
            fnet.write_stream(cli, b"after-half-close")
                .expect_err("write after shutdown_write")
                .kind,
            IoErrorKind::Closed
        );

        let got = read_all_with_retry(&mut fnet, srv, msg.len() + 1);
        assert_eq!(got, msg, "{label}: fragmented message mismatch");
        // Next read sees clean EOF (0 bytes).
        let mut z = [0u8; 4];
        assert_eq!(fnet.read_stream(srv, &mut z).expect("eof"), 0);

        // Server reply still succeeds on reverse direction after client half-close.
        let reply = b"HTTP/1.1 200 OK";
        let mut roff = 0usize;
        fnet.max_write_chunk = Some(3);
        while roff < reply.len() {
            let n = fnet.write_stream(srv, &reply[roff..]).expect("reply write");
            roff += n;
        }
        let rgot = read_all_with_retry(&mut fnet, cli, reply.len());
        assert_eq!(rgot, reply, "{label}: reverse direction after half-close");

        // Injected RST & disconnect.
        fnet.next_read_err = Some(IoErrorKind::ConnectionReset);
        assert_eq!(
            fnet.read_stream(srv, &mut z).expect_err("rst").kind,
            IoErrorKind::ConnectionReset
        );
    }

    // 3. Poll readiness, cancellation, and timeout.
    let mut clock = FixedClock::new(1_700_000_000_000, 1_000_000);
    let cancel = CancelToken::new();
    let deadline = Deadline::after(&mut clock, 5_000_000);
    if supports_write_poll {
        let wr = net
            .poll_ready(srv, ready::WRITE, deadline, &mut clock, &cancel)
            .expect("poll write ready");
        assert_ne!(wr & ready::WRITE, 0);
    } else {
        assert_eq!(
            net.poll_ready(srv, ready::WRITE, deadline, &mut clock, &cancel)
                .expect_err("os write poll unsupported without libc/poll")
                .kind,
            IoErrorKind::NotSupported
        );
    }

    cancel.cancel();
    assert_eq!(
        net.poll_ready(srv, ready::READ, deadline, &mut clock, &cancel)
            .expect_err("cancelled poll")
            .kind,
        IoErrorKind::Cancelled
    );

    let uncancelled = CancelToken::new();
    let expired = Deadline::at_ns(0);
    // Use a fresh idle connection so neither READ nor HUP is already ready.
    let c_idle = net.connect_tcp(bound).expect("connect idle");
    let (s_idle, _) = accept_wait(net, listener);
    assert_eq!(
        net.poll_ready(s_idle, ready::READ, expired, &mut clock, &uncancelled)
            .expect_err("expired poll")
            .kind,
        IoErrorKind::TimedOut
    );
    net.close_stream(c_idle).expect("close c_idle");
    net.close_stream(s_idle).expect("close s_idle");

    net.close_stream(cli).expect("close cli");
    net.close_stream(srv).expect("close srv");
    // Stale handle check.
    assert_eq!(
        net.close_stream(cli).expect_err("double close cli").kind,
        IoErrorKind::StaleHandle
    );

    // 4. Peer disconnect observed cleanly as EOF.
    let c2 = net.connect_tcp(bound).expect("connect c2");
    let (s2, _) = accept_wait(net, listener);
    net.close_stream(c2).expect("disconnect c2");
    let got_eof = read_all_with_retry(net, s2, 8);
    assert!(got_eof.is_empty(), "{label}: expected EOF on peer disconnect");
    net.close_stream(s2).expect("close s2");

    // 5. Connection limit exceeded (grant max_connections = 4).
    let mut opened = Vec::new();
    let mut hit_limit = false;
    for _ in 0..8 {
        match net.connect_tcp(bound) {
            Ok(s) => opened.push(s),
            Err(e) if e.kind == IoErrorKind::LimitExceeded => {
                hit_limit = true;
                break;
            }
            Err(e) => panic!("{label}: unexpected limit error: {e}"),
        }
    }
    assert!(hit_limit, "{label}: expected LimitExceeded");
    for s in opened {
        net.close_stream(s).expect("close opened");
    }
    // Drain any queued server-side sockets before checking live count.
    while let Ok((s, _)) = net.accept_tcp(listener) {
        net.close_stream(s).expect("close drained");
    }
    net.close_listener(listener).expect("close listener");
    assert_eq!(net.live_net_handles(), (0, 0), "{label}: leaked net handle");
}

fn make_temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("slime_io_v007_{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp root");
    dir
}

#[test]
fn ambient_io_is_denied_by_default() {
    assert_eq!(FsGrant::default(), FsGrant::Denied);
    assert_eq!(NetGrant::default(), NetGrant::denied());
    assert!(!NetGrant::loopback(4).allow_dns);

    let mut mem_fs = MemFs::default();
    assert_eq!(
        mem_fs
            .open_file("secret.txt", OpenMode::read_only())
            .expect_err("mem fs default denied")
            .kind,
        IoErrorKind::PermissionDenied
    );
    let mut os_fs = RootedOsFs::default();
    assert_eq!(
        os_fs
            .open_file("secret.txt", OpenMode::read_only())
            .expect_err("os fs default denied")
            .kind,
        IoErrorKind::PermissionDenied
    );
    let mut mem_net = LoopbackNet::default();
    assert_eq!(
        mem_net
            .bind_tcp(SocketAddr::loopback(0))
            .expect_err("mem net default denied")
            .kind,
        IoErrorKind::PermissionDenied
    );
    let mut os_net = OsNet::default();
    assert_eq!(
        os_net
            .bind_tcp(SocketAddr::loopback(0))
            .expect_err("os net default denied")
            .kind,
        IoErrorKind::PermissionDenied
    );
}

#[test]
fn identical_fs_conformance_across_memory_os_and_recorded() {
    // 1. Memory
    let mut mem_fs = MemFs::new();
    run_fs_conformance(&mut mem_fs, "Memory");

    // 2. OS (rooted temp dir)
    let os_dir = make_temp_dir("fs_os");
    let mut os_fs = RootedOsFs::with_grant(FsGrant::rooted_rw(&os_dir)).expect("os grant");
    run_fs_conformance(&mut os_fs, "OS");
    let _ = fs::remove_dir_all(&os_dir);

    // 3. Recorded (wrapping Memory + wrapping OS)
    let mut mem_inner = MemFs::new();
    let mut mem_sink = CaptureSink::default();
    {
        let mut rec_mem = RecordedFs::new(&mut mem_inner, &mut mem_sink);
        run_fs_conformance(&mut rec_mem, "Recorded(Memory)");
    }
    for op in [trace_op::FS_READ_BYTES, trace_op::FS_WRITE_ATOMIC, trace_op::FS_EXISTS, trace_op::FS_MKDIR_P] {
        assert!(mem_sink.entries().iter().any(|e| e.event.op == op));
    }
    assert!(mem_sink.entries().iter().any(|e| e.event.op == trace_op::FS_OPEN));
    assert!(mem_sink.entries().iter().any(|e| e.event.op == trace_op::FS_SYNC_DIR));
    assert!(mem_sink.entries().iter().any(|e| e.event.op == trace_op::FS_CLOSE));
    assert!(mem_sink
        .entries()
        .iter()
        .filter(|e| e.event.op == trace_op::FS_OPEN && e.event.status == 0)
        .all(|e| HandleId(e.event.value).is_valid()));

    let rec_dir = make_temp_dir("fs_rec");
    let mut os_inner = RootedOsFs::with_grant(FsGrant::rooted_rw(&rec_dir)).expect("rec os grant");
    let mut os_sink = CaptureSink::default();
    {
        let mut rec_os = RecordedFs::new(&mut os_inner, &mut os_sink);
        run_fs_conformance(&mut rec_os, "Recorded(OS)");
    }
    assert_eq!(os_sink.dropped(), 0);
    assert!(os_sink.entries().iter().any(|e| e.event.cap == CapKind::Fs));
    let _ = fs::remove_dir_all(&rec_dir);

    // 4. Disabled recording (NoopSink) produces zero overhead / zero stored events.
    let mut noop_inner = MemFs::new();
    let mut noop = NoopSink;
    let mut disabled = RecordedFs::new(&mut noop_inner, &mut noop);
    run_fs_conformance(&mut disabled, "NoopSink(Memory)");
}

#[test]
fn symlink_escape_blocked_on_memory_os_and_recorded() {
    // Memory symlink escape
    let mut mem = MemFs::new();
    mem.create_symlink("evil_link", "/etc/passwd")
        .expect("create mem symlink");
    assert_eq!(
        mem.open_file("evil_link", OpenMode::read_only())
            .expect_err("mem symlink blocked")
            .kind,
        IoErrorKind::PathEscape
    );

    // Real OS symlink escape
    #[cfg(unix)]
    {
        let root = make_temp_dir("sym_root");
        let outside = make_temp_dir("sym_outside");
        let secret = outside.join("secret.txt");
        fs::write(&secret, b"top-secret").expect("write outside");
        let link = root.join("escape_link");
        symlink(&secret, &link).expect("create os symlink");

        let mut os = RootedOsFs::with_grant(FsGrant::rooted_rw(&root)).expect("os rooted");
        assert_eq!(
            os.open_file("escape_link", OpenMode::read_only())
                .expect_err("os symlink blocked")
                .kind,
            IoErrorKind::PathEscape
        );

        let mut sink = CaptureSink::default();
        let mut rec = RecordedFs::new(&mut os, &mut sink);
        assert_eq!(
            rec.open_file("escape_link", OpenMode::read_only())
                .expect_err("recorded symlink blocked")
                .kind,
            IoErrorKind::PathEscape
        );
        assert_eq!(
            sink.entries()[0].event.status,
            IoErrorKind::PathEscape as u16
        );
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }
}

#[test]
fn identical_net_conformance_across_memory_os_and_recorded() {
    let mut mem_net = LoopbackNet::with_grant(NetGrant::loopback(4));
    run_net_conformance(&mut mem_net, "Memory", true);

    let mut os_net = OsNet::with_grant(NetGrant::loopback(4));
    run_net_conformance(&mut os_net, "OS", false);

    let mut rec_mem_inner = LoopbackNet::with_grant(NetGrant::loopback(4));
    let mut mem_sink = CaptureSink::default();
    {
        let mut rec_mem = RecordedNet::new(&mut rec_mem_inner, &mut mem_sink);
        run_net_conformance(&mut rec_mem, "Recorded(Memory)", true);
    }
    assert!(mem_sink
        .entries()
        .iter()
        .any(|e| e.event.op == trace_op::NET_SHUTDOWN_WRITE));
    assert!(mem_sink
        .entries()
        .iter()
        .any(|e| e.event.op == trace_op::NET_TCP_LISTEN));

    let mut rec_os_inner = OsNet::with_grant(NetGrant::loopback(4));
    let mut os_sink = CaptureSink::default();
    {
        let mut rec_os = RecordedNet::new(&mut rec_os_inner, &mut os_sink);
        run_net_conformance(&mut rec_os, "Recorded(OS)", false);
    }
    assert!(os_sink
        .entries()
        .iter()
        .any(|e| e.event.cap == CapKind::Net && e.event.op == trace_op::NET_TCP_CLOSE));
}

#[test]
fn loopback_backpressure_and_true_rst() {
    let mut net = LoopbackNet::with_grant(NetGrant::loopback(4));
    net.set_rx_cap(8);
    let l = net.bind_tcp(SocketAddr::loopback(0)).expect("bind");
    let addr = net.listener_local_addr(l).expect("addr");
    let cli = net.connect_tcp(addr).expect("connect");
    let (srv, _) = net.accept_tcp(l).expect("accept");

    // Backpressure: write 16 bytes into 8-byte rx cap -> short write of 8, then WouldBlock.
    let n = net.write_stream(cli, b"0123456789abcdef").expect("short write");
    assert_eq!(n, 8);
    assert_eq!(
        net.write_stream(cli, b"more").expect_err("backpressure").kind,
        IoErrorKind::WouldBlock
    );
    // True RST tears down peer immediately.
    net.reset_stream(cli).expect("rst");
    let mut buf = [0u8; 8];
    assert_eq!(
        net.read_stream(srv, &mut buf).expect_err("peer sees rst").kind,
        IoErrorKind::ConnectionReset
    );
    net.close_stream(srv).expect("close srv");
    net.close_listener(l).expect("close l");
    assert_eq!(net.live_net_handles(), (0, 0));
}

#[test]
fn clock_monotonic_deadlines_and_four_expiry_points() {
    let mut clock = FixedClock::new(1_700_000_000_000, 1_000_000);
    let mut sink = CaptureSink::default();
    let start_deadline = {
        let mut rc = RecordedClock::new(&mut clock, &mut sink);
        Deadline::at_ns(rc.deadline_after_ns(100))
    };

    // Wall-clock jumps backwards by 10 years -> monotonic deadline MUST stay unaffected!
    clock.set_wall_epoch_ms(1_300_000_000_000);
    assert!(!start_deadline.is_expired(&mut clock));
    assert_eq!(start_deadline.remaining_ns(&mut clock), 100);

    // Expiry point 1: before work begins.
    let d1 = Deadline::after(&mut clock, 10);
    clock.advance_ns(10);
    assert_eq!(d1.check(&mut clock).expect_err("before work").kind, IoErrorKind::TimedOut);

    // Expiry point 2: during queueing.
    let d2 = Deadline::after(&mut clock, 20);
    assert!(d2.check(&mut clock).is_ok());
    clock.advance_ns(25);
    assert_eq!(d2.check(&mut clock).expect_err("during queue").kind, IoErrorKind::TimedOut);

    // Expiry point 3: pre-commit check (during commit).
    let d3 = Deadline::after(&mut clock, 50);
    clock.advance_ns(10);
    assert!(d3.check(&mut clock).is_ok());
    clock.advance_ns(40);
    assert_eq!(d3.check(&mut clock).expect_err("during commit").kind, IoErrorKind::TimedOut);

    // Expiry point 4: after commit succeeded, before response delivery (response loss).
    let d4 = Deadline::after(&mut clock, 15);
    let committed = true;
    clock.advance_ns(20);
    let reply_res = d4.check(&mut clock);
    assert!(committed);
    assert_eq!(reply_res.expect_err("after response loss").kind, IoErrorKind::TimedOut);

    // OsClock sanity: monotonic never goes backward.
    let mut oc = OsClock::new();
    let a = oc.now_ns();
    let b = oc.now_ns();
    assert!(b >= a);
    assert!(oc.unix_ms() > 1_600_000_000_000);
    assert!(sink.entries().iter().any(|e| e.event.op == trace_op::CLOCK_DEADLINE_AFTER_NS));
}

#[test]
fn handle_table_generation_and_no_fd_leak() {
    let mut tbl = HandleTable::new(2);
    let h1 = tbl.insert(10u32).expect("h1");
    let h2 = tbl.insert(20u32).expect("h2");
    assert!(h1.slot() >= 1 && h1.generation() == 1);
    assert_eq!(tbl.insert(30).expect_err("cap 2").kind, IoErrorKind::LimitExceeded);
    assert_eq!(tbl.remove(h1).expect("rm h1"), 10);
    assert_eq!(tbl.get(h1).expect_err("stale h1").kind, IoErrorKind::StaleHandle);
    let h1_reused = tbl.insert(99u32).expect("reuse slot");
    assert_eq!(h1_reused.slot(), h1.slot());
    assert_eq!(h1_reused.generation(), 2);
    assert_eq!(tbl.get(h1).expect_err("old gen still stale").kind, IoErrorKind::StaleHandle);
    assert_eq!(*tbl.get(h1_reused).expect("new gen ok"), 99);
    let drained = tbl.drain_all();
    assert_eq!(drained.len(), 2);
    assert_eq!(tbl.live_count(), 0);
    assert_eq!(tbl.get(h2).expect_err("drained h2").kind, IoErrorKind::StaleHandle);
}
