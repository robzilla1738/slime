//! Identical application workloads verified on BOTH real OS providers and
//! zero-syscall in-memory deterministic providers (`T11` Phase A exit gate).

use std::fs;
use std::thread;
use std::time::Duration;

use slime_io::memory::{
    CaptureConsole, FixedClock, LoopbackNet, MemArgs, MemEnv, MemFs, StubProcess,
};
use slime_io::os::{OsArgs, OsClock, OsConsole, OsEnv, OsFs, OsNet, OsProcess};
use slime_io::random::{OsRandom, SeededRandom};
use slime_io::recorded::RecordedFs;
use slime_io::{
    fnv1a64, ArgsCap, CapKind, CapRecordSink, ClockCap, ConsoleCap, EnvCap, FsCap, IoErrorKind,
    NetCap, ProcessCap, ProcessOutput, RandomCap, RecordEvent, SocketAddr,
};

fn workload_copy_and_atomic_rename(fs: &mut impl FsCap, root: &str) -> (Vec<u8>, Vec<String>, u64) {
    let sub = format!("{root}/sub");
    fs.mkdir_all(&sub).expect("mkdir_all");
    let src = format!("{sub}/input.txt");
    let tmp = format!("{sub}/out.tmp");
    let dst = format!("{sub}/output.txt");
    fs.write(&src, b"slime-v05-").expect("write src");
    fs.append(&src, b"payload").expect("append src");
    fs.sync(&src).expect("sync src");
    let bytes = fs.read(&src).expect("read src");
    fs.write(&tmp, &bytes).expect("write tmp");
    fs.sync(&tmp).expect("sync tmp");
    fs.rename(&tmp, &dst).expect("atomic rename");
    fs.sync(&dst).expect("sync dst");
    let meta = fs.stat(&dst).expect("stat dst");
    assert_eq!(meta.size, bytes.len() as u64);
    assert_eq!(meta.path_hash, fnv1a64(dst.as_bytes()));
    let entries = fs.read_dir(&sub).expect("read_dir");
    let out = fs.read(&dst).expect("read dst");
    (out, entries, meta.size)
}

fn read_nonblock(net: &mut impl NetCap, s: slime_io::StreamId, want: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(want);
    let mut buf = [0u8; 64];
    for _ in 0..500 {
        match net.tcp_read(s, &mut buf) {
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
            Err(e) => panic!("unexpected tcp_read error: {e}"),
        }
    }
    out
}

fn workload_tcp_and_dns(net: &mut impl NetCap) -> Vec<Vec<u8>> {
    let ips = net.dns_resolve("localhost").expect("dns_resolve");
    assert!(ips.contains(&[127, 0, 0, 1]));
    let listener = net
        .tcp_listen(SocketAddr::new([127, 0, 0, 1], 0))
        .expect("tcp_listen");
    let addr = net.tcp_local_addr(listener).expect("tcp_local_addr");

    let mut responses = Vec::new();
    for i in 0..4u8 {
        let client = net.tcp_connect(addr).expect("tcp_connect");
        let mut server = None;
        for _ in 0..500 {
            match net.tcp_accept(listener) {
                Ok((s, _)) => {
                    server = Some(s);
                    break;
                }
                Err(e) if e.kind == IoErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(1));
                }
                Err(e) => panic!("unexpected accept error: {e}"),
            }
        }
        let server = server.expect("accepted stream");
        let msg = format!("req-{i}");
        net.tcp_write(client, msg.as_bytes()).expect("client write");
        let got = read_nonblock(net, server, msg.len());
        assert_eq!(got, msg.as_bytes());
        let reply = format!("ok-{i}");
        net.tcp_write(server, reply.as_bytes()).expect("server write");
        responses.push(read_nonblock(net, client, reply.len()));
        net.tcp_close(client);
        net.tcp_close(server);
    }
    net.listener_close(listener);

    // UDP echo check
    let u_a = net.udp_bind(SocketAddr::loopback(0)).expect("udp bind a");
    let u_b = net.udp_bind(SocketAddr::loopback(0)).expect("udp bind b");
    let addr_b = net.udp_local_addr(u_b).expect("udp addr b");
    let _ = net.udp_send_to(u_a, b"ping", addr_b).expect("udp send");
    let mut ubuf = [0u8; 16];
    let mut got_len = 0usize;
    for _ in 0..500 {
        match net.udp_recv_from(u_b, &mut ubuf) {
            Ok((n, _)) => {
                got_len = n;
                break;
            }
            Err(e) if e.kind == IoErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(1));
            }
            Err(e) => panic!("unexpected udp recv error: {e}"),
        }
    }
    assert_eq!(&ubuf[..got_len], b"ping");
    net.udp_close(u_a);
    net.udp_close(u_b);

    responses
}

#[test]
fn fs_net_clock_workloads_match_on_os_and_memory() {
    // 1. Fs parity: OsFs (temp dir) vs MemFs (zero syscalls)
    let tmp_root = std::env::temp_dir().join(format!("slime_io_os_{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp_root);
    let mut os_fs = OsFs;
    let mut mem_fs = MemFs::new();
    let os_res = workload_copy_and_atomic_rename(&mut os_fs, &tmp_root.to_string_lossy());
    let mem_res = workload_copy_and_atomic_rename(&mut mem_fs, "/work");
    assert_eq!(os_res, mem_res);
    let _ = fs::remove_dir_all(&tmp_root);

    // 2. Net parity: OsNet (live macOS non-blocking sockets) vs LoopbackNet
    let mut os_net = OsNet::new();
    let mut mem_net = LoopbackNet::new();
    assert_eq!(workload_tcp_and_dns(&mut os_net), workload_tcp_and_dns(&mut mem_net));

    // 3. Clock timers: FixedClock (discrete event) and OsClock (monotonic)
    let mut fc = FixedClock::new(1_700_000_000_000, 16_666_667);
    let t3 = fc.sleep_until_ns(30_000_000);
    let t1 = fc.sleep_until_ns(10_000_000);
    let t2 = fc.sleep_until_ns(20_000_000);
    assert_eq!(fc.poll_ready_timers(), Vec::new());
    assert_eq!(fc.advance_to_next_timer(), Some((t1, 10_000_000)));
    assert_eq!(fc.now_ns(), 10_000_000);
    assert_eq!(fc.unix_ms(), 1_700_000_000_010);
    fc.advance_ns(25_000_000);
    assert_eq!(fc.poll_ready_timers(), vec![t2, t3]);
    assert!(fc.delta_secs() > 0.0);

    let mut oc = OsClock::new();
    let base = oc.now_ns();
    assert!(oc.unix_ms() > 1_600_000_000_000);
    let ot = oc.sleep_until_ns(base + 2_000_000);
    let mut fired = Vec::new();
    for _ in 0..200 {
        fired.extend(oc.poll_ready_timers());
        if !fired.is_empty() {
            break;
        }
        thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(fired, vec![ot]);
    assert!(oc.delta_secs() >= 0.0);
}

#[test]
fn mem_fs_power_loss_torn_writes_and_fault_injection() {
    let mut fs = MemFs::new();
    fs.mkdir_all("/db").expect("mkdir");
    fs.write("/db/wal", b"committed").expect("write wal");
    fs.sync("/db/wal").expect("sync wal");
    fs.append("/db/wal", b"-unsynced").expect("append unsynced");
    fs.write("/db/tmp", b"ephemeral-data").expect("write tmp");
    assert_eq!(fs.read("/db/wal").expect("read wal"), b"committed-unsynced");

    assert_eq!(fs.simulate_torn_writes(5), 2);
    assert_eq!(fs.read("/db/tmp").expect("torn tmp"), b"ephem");

    let rolled = fs.simulate_power_loss();
    assert_eq!(rolled, 2);
    assert_eq!(fs.read("/db/wal").expect("wal after loss"), b"committed");
    assert_eq!(
        fs.read("/db/tmp").expect_err("tmp dropped").kind,
        IoErrorKind::NotFound
    );

    fs.inject_fault("/db/wal", IoErrorKind::NoSpace);
    assert_eq!(
        fs.write("/db/wal", b"full").expect_err("enospc").kind,
        IoErrorKind::NoSpace
    );
    fs.inject_fault("/db/wal", IoErrorKind::Io);
    assert_eq!(
        fs.read("/db/wal").expect_err("eio").kind,
        IoErrorKind::Io
    );
    fs.rename("/db/wal", "/db/wal").expect("self rename preserves file");
    assert_eq!(fs.read("/db/wal").expect("wal intact"), b"committed");
    assert_eq!(
        fs.append("/missing/f", b"x").expect_err("missing parent").kind,
        IoErrorKind::NotFound
    );
    assert_eq!(
        fs.rename("/db/wal", "/missing/f").expect_err("missing dst parent").kind,
        IoErrorKind::NotFound
    );
}

#[test]
fn loopback_partition_and_udp_drop_hooks() {
    let mut net = LoopbackNet::new();
    net.add_dns_record("db.internal", [10, 0, 0, 2]);
    assert_eq!(
        net.dns_resolve("db.internal").expect("dns"),
        vec![[10, 0, 0, 2]]
    );
    let u1 = net.udp_bind(SocketAddr::loopback(0)).expect("u1");
    let u2 = net.udp_bind(SocketAddr::loopback(0)).expect("u2");
    let a2 = net.udp_local_addr(u2).expect("a2");
    net.drop_next_udp(1);
    let _ = net.udp_send_to(u1, b"lost", a2).expect("send dropped");
    let mut buf = [0u8; 8];
    assert_eq!(
        net.udp_recv_from(u2, &mut buf).expect_err("dropped").kind,
        IoErrorKind::WouldBlock
    );
    net.partition([127, 0, 0, 1], [127, 0, 0, 1]);
    let _ = net.udp_send_to(u1, b"part", a2).expect("send partitioned");
    assert_eq!(
        net.udp_recv_from(u2, &mut buf).expect_err("part").kind,
        IoErrorKind::WouldBlock
    );
    net.heal([127, 0, 0, 1], [127, 0, 0, 1]);
    let _ = net.udp_send_to(u1, b"ok", a2).expect("send healed");
    assert_eq!(net.udp_recv_from(u2, &mut buf).expect("recv").0, 2);
}

#[derive(Default)]
struct VecSink {
    events: Vec<RecordEvent>,
}

impl CapRecordSink for VecSink {
    fn record(&mut self, event: RecordEvent) {
        self.events.push(event);
    }
}

#[test]
fn recorded_fs_logs_meta_tokens_and_misc_caps_work() {
    let mut mem = MemFs::new();
    let mut sink = VecSink::default();
    {
        let mut rfs = RecordedFs::new(&mut mem, &mut sink);
        rfs.write("/hello.txt", b"abcdef").expect("write");
        let _ = rfs.read("/hello.txt").expect("read");
    }
    assert_eq!(sink.events.len(), 2);
    assert_eq!(sink.events[1].cap, CapKind::Fs);
    assert_eq!(sink.events[1].op, slime_io::trace_op::FS_READ);
    let meta = sink.events[1].meta.expect("meta token");
    assert_eq!(meta.size, 6);
    assert_eq!(meta.path_hash, fnv1a64(b"/hello.txt"));

    // Misc caps: Env, Args, Console, Process, Random
    let mut env = MemEnv::new();
    env.set("SLIME_MODE", "sim");
    assert_eq!(env.get_var("SLIME_MODE").as_deref(), Some("sim"));
    assert_eq!(env.list_vars().len(), 1);
    assert!(!OsEnv.list_vars().is_empty() || OsEnv.get_var("PATH").is_none());

    let args = MemArgs::new(vec!["app".to_owned(), "--seed".to_owned()]);
    assert_eq!(args.args().len(), 2);
    assert!(!OsArgs.args().is_empty());

    let mut con = CaptureConsole::new();
    con.write_stdout(b"hi").expect("out");
    con.write_stderr(b"err").expect("err");
    assert_eq!(con.stdout, b"hi");
    assert_eq!(con.stderr, b"err");
    let _ = OsConsole;

    let mut proc_stub = StubProcess::new();
    proc_stub.register(
        "echo",
        ProcessOutput {
            exit_code: 0,
            stdout: b"ok".to_vec(),
            stderr: Vec::new(),
        },
    );
    assert_eq!(
        proc_stub.run("echo", &["ok"], b"").expect("stub").stdout,
        b"ok"
    );
    #[cfg(windows)]
    let out = OsProcess.run("cmd", &["/C", "echo slime"], b"").expect("os echo");
    #[cfg(not(windows))]
    let out = OsProcess.run("/bin/echo", &["slime"], b"").expect("os echo");
    assert_eq!(out.exit_code, 0);
    #[cfg(windows)]
    assert_eq!(out.stdout, b"slime\r\n");
    #[cfg(not(windows))]
    assert_eq!(out.stdout, b"slime\n");

    let mut rng = SeededRandom::new(0x1234_5678_9abc_def0);
    let u0 = rng.next_u64();
    let u1 = rng.next_u64();
    let f0 = rng.next_f64();
    let mut rbuf = [0u8; 5];
    rng.fill_bytes(&mut rbuf);
    assert_eq!(u0, 0xe01d_6faf_c557_f1b9);
    assert_eq!(u1, 0xbd62_7ebe_4406_b404);
    assert_eq!(f0.to_bits(), 0x3fc6_1189_95ab_c5a8);
    assert!((0.0..1.0).contains(&f0));

    if let Ok(mut os_rng) = OsRandom::open() {
        let a = os_rng.next_u64();
        let b = os_rng.next_u64();
        assert_ne!(a, b);
    }
}
