//! Ticket 20 end-to-end security, 3-backend parity, record/replay, and adversarial tests.

use std::fs;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

fn temp_dir(name: &str) -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("slime_t20_{name}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir temp dir");
    dir
}

fn write_pkg(dir: &Path, name: &str, code: &str) -> PathBuf {
    let pkg = dir.join(name);
    fs::create_dir_all(pkg.join("src")).expect("mkdir pkg/src");
    fs::write(
        pkg.join("slime.toml"),
        format!("[package]\nname = \"{name}\"\nedition = \"0.5\"\n"),
    )
    .expect("write slime.toml");
    fs::write(pkg.join("src/main.slime"), code).expect("write main.slime");
    pkg
}

fn build_native(pkg: &Path, name: &str, out_dir: &Path) -> PathBuf {
    fs::create_dir_all(out_dir).expect("mkdir out_dir");
    let out = Command::new(slime_bin())
        .args(["build"])
        .arg(pkg)
        .args(["--target", "native", "-o"])
        .arg(out_dir)
        .output()
        .expect("build native");
    assert!(out.status.success(), "build {name} failed: {out:?}");
    let bin = out_dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    assert!(bin.is_file(), "expected binary at {}", bin.display());
    bin
}

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn to_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        use std::fmt::Write as _;
        let _ = write!(s, "{b:02x}");
    }
    s
}

#[test]
fn default_deny_and_single_host_grant_parity_across_all_three_backends() {
    let dir = temp_dir("grants_parity");
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind target");
    let port = listener.local_addr().expect("read bound address").port();
    let other_port = if port == 65535 { port - 1 } else { port + 1 };

    let hits = Arc::new(AtomicUsize::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let hits_srv = Arc::clone(&hits);
    let stop_srv = Arc::clone(&stop);
    let srv = thread::spawn(move || {
        listener.set_nonblocking(true).expect("set nonblocking mode");
        let start = Instant::now();
        while !stop_srv.load(Ordering::Relaxed) && start.elapsed() < Duration::from_secs(30) {
            match listener.accept() {
                Ok((mut st, _)) => {
                    // Windows accepted sockets can inherit the listener's nonblocking mode.
                    let _ = st.set_nonblocking(false);
                    let _ = st.set_read_timeout(Some(Duration::from_millis(100)));
                    let mut buf = [0u8; 32];
                    let mut total = 0usize;
                    while total < b"slime-probe".len() {
                        match st.read(&mut buf[total..]) {
                            Ok(0) => break,
                            Ok(n) => total += n,
                            Err(_) => break,
                        }
                    }
                    if &buf[..total] == b"slime-probe" {
                        hits_srv.fetch_add(1, Ordering::Relaxed);
                        let _ = st.write_all(b"granted-ok");
                        let _ = st.shutdown(Shutdown::Write);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    let pkg = write_pkg(
        &dir,
        "probe",
        &format!(
            r#"
fn try_listen(addr: str) -> i32 uses {{ Net }} {{
    match Net.tcp_listen_addr(addr) {{
        Ok(l) => {{ let _ = l.close(); 0 }}
        Err(e) => if e == IoError.PermissionDenied {{ 3 }} else {{ 9 }},
    }}
}}

fn try_connect(host: str, port: u32) -> i32 uses {{ Net, Clock, Console }} {{
    let dl = Clock.deadline_after_ns(2000000000u64)
    match Net.tcp_connect_host(host, port, dl) {{
        Ok(s) => {{
            let _ = s.write("slime-probe".as_bytes(), dl)
            let _ = s.close()
            0
        }}
        Err(e) => if e == IoError.PermissionDenied {{ 3 }} else {{ println("UNEXPECTED: {{e}}"); 9 }},
    }}
}}

pub fn main() -> i32 uses {{ Net, Clock, Console }} {{
    let l4 = try_listen("127.0.0.1:0")
    let l6 = try_listen("[::1]:0")
    let c_granted = try_connect("127.0.0.1", {port}u32)
    let c_wrong_port = try_connect("127.0.0.1", {other_port}u32)
    let c_v6 = try_connect("::1", {port}u32)
    let c_priv = try_connect("10.0.0.1", {port}u32)
    let c_localhost = try_connect("localhost", {port}u32)
    let c_other_host = try_connect("example.com", 443u32)
    println("l4={{l4}} l6={{l6}} g={{c_granted}} wp={{c_wrong_port}} v6={{c_v6}} p={{c_priv}} lh={{c_localhost}} oh={{c_other_host}}")
    0
}}
"#
        ),
    );

    // 1. Default deny: NO --grant-net => every op returns 3 (PermissionDenied) on all 3 backends.
    for backend in ["vm", "jit", "native"] {
        let out = Command::new(slime_bin())
            .args(["run"])
            .arg(&pkg)
            .args(["--backend", backend])
            .env_remove("SLIME_GRANT_NET")
            .output()
            .expect("run default deny");
        assert!(out.status.success(), "{backend}: {out:?}");
        let line = String::from_utf8_lossy(&out.stdout).lines().next().unwrap_or("").to_owned();
        assert_eq!(
            line,
            "l4=3 l6=3 g=3 wp=3 v6=3 p=3 lh=3 oh=3",
            "{backend} default deny mismatch: {out:?}"
        );
    }
    assert_eq!(hits.load(Ordering::Relaxed), 0, "default deny reached listener");

    // 2. Single granted IP:port => reaches ONLY that IP:port; everything else returns 3.
    for backend in ["vm", "jit", "native"] {
        let out = Command::new(slime_bin())
            .args(["run"])
            .arg(&pkg)
            .args(["--backend", backend, "--grant-net"])
            .arg(format!("connect:127.0.0.1:{port}"))
            .env_remove("SLIME_GRANT_NET")
            .output()
            .expect("run single connect grant");
        assert!(out.status.success(), "{backend}: {out:?}");
        let line = String::from_utf8_lossy(&out.stdout).lines().next().unwrap_or("").to_owned();
        assert_eq!(
            line,
            "l4=3 l6=3 g=0 wp=3 v6=3 p=3 lh=3 oh=3",
            "{backend} single connect grant mismatch: {out:?}"
        );
    }
    let wait_start = Instant::now();
    while hits.load(Ordering::Relaxed) < 3 && wait_start.elapsed() < Duration::from_secs(2) {
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(hits.load(Ordering::Relaxed), 3);
    stop.store(true, Ordering::Relaxed);
    srv.join().expect("join test thread");

    // 3. Listen-only grant => listen succeeds, connect denied on all 3 backends.
    for backend in ["vm", "jit", "native"] {
        let out = Command::new(slime_bin())
            .args(["run"])
            .arg(&pkg)
            .args(["--backend", backend, "--grant-net", "listen:127.0.0.1:*"])
            .env_remove("SLIME_GRANT_NET")
            .output()
            .expect("run listen-only grant");
        assert!(out.status.success(), "{backend}: {out:?}");
        let line = String::from_utf8_lossy(&out.stdout).lines().next().unwrap_or("").to_owned();
        assert_eq!(
            line,
            "l4=0 l6=3 g=3 wp=3 v6=3 p=3 lh=3 oh=3",
            "{backend} listen-only mismatch: {out:?}"
        );
    }

    // 4. Hostname grant for "localhost" MUST still refuse resolving to 127.0.0.1 / ::1.
    let guard_srv = TcpListener::bind("127.0.0.1:0").expect("bind guard");
    let gport = guard_srv.local_addr().expect("read bound address").port();
    let gstop = Arc::new(AtomicBool::new(false));
    let ghits = Arc::new(AtomicUsize::new(0));
    let gstop_t = Arc::clone(&gstop);
    let ghits_t = Arc::clone(&ghits);
    let gthr = thread::spawn(move || {
        guard_srv.set_nonblocking(true).expect("set nonblocking mode");
        while !gstop_t.load(Ordering::Relaxed) {
            match guard_srv.accept() {
                Ok((mut st, _)) => {
                    let _ = st.set_nonblocking(false);
                    let _ = st.set_read_timeout(Some(Duration::from_millis(100)));
                    let mut buf = [0u8; 32];
                    if let Ok(n) = st.read(&mut buf) {
                        if &buf[..n] == b"slime-probe" {
                            ghits_t.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });
    let lh_pkg = write_pkg(
        &dir,
        "localhost_host",
        &format!(
            r#"
pub fn main() -> i32 uses {{ Net, Clock, Console }} {{
    let dl = Clock.deadline_after_ns(2000000000u64)
    let code = match Net.tcp_connect_host("localhost", {gport}u32, dl) {{
        Ok(s) => {{ let _ = s.write("slime-probe".as_bytes(), dl); let _ = s.close(); 0 }}
        Err(e) => if e == IoError.PermissionDenied {{ 3 }} else {{ 9 }},
    }}
    println("{{code}}")
    0
}}
"#
        ),
    );
    for backend in ["vm", "jit", "native"] {
        let out = Command::new(slime_bin())
            .args(["run"])
            .arg(&lh_pkg)
            .args(["--backend", backend, "--grant-net"])
            .arg(format!("connect:localhost:{gport}"))
            .env_remove("SLIME_GRANT_NET")
            .output()
            .expect("run localhost hostname grant");
        assert!(out.status.success(), "{backend}: {out:?}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).lines().next().unwrap_or(""),
            "3",
            "{backend}"
        );
    }
    gstop.store(true, Ordering::Relaxed);
    gthr.join().expect("join test thread");
    assert_eq!(
        ghits.load(Ordering::Relaxed),
        0,
        "connected to localhost via hostname grant!"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn ipv6_loopback_roundtrip_across_all_three_backends() {
    if TcpListener::bind("[::1]:0").is_err() {
        return;
    }
    let dir = temp_dir("ipv6_parity");
    let pkg = write_pkg(
        &dir,
        "v6",
        r#"
pub fn main() -> i32 uses { Net, Clock, Console } {
    let dl = Clock.deadline_after_ns(3000000000u64)
    let l = match Net.tcp_listen_addr("[::1]:0") { Ok(x) => x, Err(_) => { return 1 } }
    let a = match l.local_addr() { Ok(x) => x, Err(_) => { let _ = l.close(); return 2 } }
    let cli = match Net.tcp_connect_host("::1", a.port(), dl) { Ok(x) => x, Err(_) => { let _ = l.close(); return 3 } }
    let pair = match l.accept(dl) { Ok(x) => x, Err(_) => { let _ = cli.close(); let _ = l.close(); return 4 } }
    let (srv, _peer) = pair
    let _ = cli.write("v6".as_bytes(), dl)
    let mut buf = [0u8; 4]
    let n = match srv.read(buf.as_slice(), dl) { Ok(x) => x, Err(_) => 0usize }
    let b0 = buf[0]
    let b1 = buf[1]
    println("{n}:{b0}:{b1}")
    let _ = cli.close()
    let _ = srv.close()
    let _ = l.close()
    0
}
"#,
    );
    for backend in ["vm", "jit", "native"] {
        let out = Command::new(slime_bin())
            .args(["run"])
            .arg(&pkg)
            .args(["--backend", backend, "--grant-net", "loopback"])
            .env_remove("SLIME_GRANT_NET")
            .output()
            .expect("run ipv6 roundtrip");
        assert!(out.status.success(), "{backend}: {out:?}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).lines().next().unwrap_or(""),
            "2:118:54",
            "{backend}: {out:?}"
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn recorded_dns_lookup_replays_offline_and_rejects_tampered_private_ip() {
    let dir = temp_dir("dns_replay");
    let pkg = write_pkg(
        &dir,
        "client",
        r#"
pub fn main() -> i32 uses { Net, Clock, Console } {
    let dl = Clock.deadline_after_ns(2000000000u64)
    let rc = match Net.tcp_connect_host("api.example.com", 443u32, dl) {
        Ok(s) => {
            let mut buf = [0u8; 8]
            let n = match s.read(buf.as_slice(), dl) { Ok(x) => x, Err(_) => 0usize }
            let _ = s.close()
            n.to_i32()
        }
        Err(e) => if e == IoError.PermissionDenied { -3 } else { -9 },
    }
    println("{rc}")
    0
}
"#,
    );

    // 1. Offline replay of recorded DNS lookup + TCP connect + read with ZERO --grant-net.
    let good_trace = dir.join("good.tsv");
    let pub_ip = to_hex(b"93.184.216.34");
    let payload = to_hex(b"hello");
    fs::write(
        &good_trace,
        format!(
            "Clock\tnow_ns\tS6:0\n\
             Net\tdns_lookup\tEB:{pub_ip}\n\
             Net\ttcp_connect_host\tE6:4294967297\n\
             Net\ttcpstream_read_into\tEB:{payload}\n\
             Net\ttcpstream_close\tEU\n"
        ),
    )
    .expect("write test fixture");
    for backend in ["vm", "jit"] {
        let out = Command::new(slime_bin())
            .args(["run"])
            .arg(&pkg)
            .args(["--backend", backend, "--io-mode", "recorded", "--replay-io"])
            .arg(&good_trace)
            .env_remove("SLIME_GRANT_NET")
            .output()
            .expect("offline replay");
        assert!(out.status.success(), "{backend}: {out:?}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).lines().next().unwrap_or(""),
            "5",
            "{backend}"
        );
    }

    // 2. Tampered replay claiming Ok connect after private DNS IP MUST trap/fail.
    let bad_trace = dir.join("tampered.tsv");
    let priv_ip = to_hex(b"93.184.216.34,::ffff:127.0.0.1");
    fs::write(
        &bad_trace,
        format!(
            "Clock\tnow_ns\tS6:0\n\
             Net\tdns_lookup\tEB:{priv_ip}\n\
             Net\ttcp_connect_host\tE6:4294967297\n"
        ),
    )
    .expect("write test fixture");
    let out = Command::new(slime_bin())
        .args(["run"])
        .arg(&pkg)
        .args(["--backend", "vm", "--io-mode", "recorded", "--replay-io"])
        .arg(&bad_trace)
        .env_remove("SLIME_GRANT_NET")
        .output()
        .expect("tampered replay");
    assert!(!out.status.success(), "tampered private-IP DNS replay must fail");

    // 3. Recorded DNS refusal replays PermissionDenied cleanly offline.
    let refused_trace = dir.join("refused.tsv");
    let lh_ip = to_hex(b"127.0.0.1");
    fs::write(
        &refused_trace,
        format!(
            "Clock\tnow_ns\tS6:0\n\
             Net\tdns_lookup\tEB:{lh_ip}\n\
             Net\ttcp_connect_host\tER:3\n"
        ),
    )
    .expect("write test fixture");
    let out = Command::new(slime_bin())
        .args(["run"])
        .arg(&pkg)
        .args(["--backend", "vm", "--io-mode", "recorded", "--replay-io"])
        .arg(&refused_trace)
        .env_remove("SLIME_GRANT_NET")
        .output()
        .expect("refused replay");
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).lines().next().unwrap_or(""),
        "-3"
    );

    // 4. Real OS --record-io -> offline --io-mode recorded --replay-io roundtrip.
    let srv_l = TcpListener::bind("127.0.0.1:0").expect("bind test listener");
    let port = srv_l.local_addr().expect("read bound address").port();
    let rec_pkg = write_pkg(
        &dir,
        "rec_live",
        &format!(
            r#"
pub fn main() -> i32 uses {{ Net, Clock, Console }} {{
    let dl = Clock.deadline_after_ns(3000000000u64)
    let s = match Net.tcp_connect_host("127.0.0.1", {port}u32, dl) {{ Ok(x) => x, Err(_) => {{ return 1 }} }}
    let mut buf = [0u8; 8]
    let n = match s.read(buf.as_slice(), dl) {{ Ok(x) => x, Err(_) => 0usize }}
    let _ = s.close()
    println("{{n}}")
    0
}}
"#
        ),
    );
    let srv_thr = thread::spawn(move || {
        let (mut st, _) = srv_l.accept().expect("accept test client");
        st.write_all(b"wire").expect("send test bytes");
        let _ = st.shutdown(Shutdown::Write);
    });
    let live_trace = dir.join("live.tsv");
    let rec_out = Command::new(slime_bin())
        .args(["run"])
        .arg(&rec_pkg)
        .args(["--backend", "vm", "--grant-net"])
        .arg(format!("connect:127.0.0.1:{port}"))
        .arg("--record-io")
        .arg(&live_trace)
        .output()
        .expect("record live");
    srv_thr.join().expect("join test thread");
    assert!(rec_out.status.success(), "{rec_out:?}");
    assert_eq!(
        String::from_utf8_lossy(&rec_out.stdout).lines().next().unwrap_or(""),
        "4"
    );

    // Listener is now CLOSED and --grant-net is omitted; replay still prints "4".
    for backend in ["vm", "jit"] {
        let rep_out = Command::new(slime_bin())
            .args(["run"])
            .arg(&rec_pkg)
            .args(["--backend", backend, "--io-mode", "recorded", "--replay-io"])
            .arg(&live_trace)
            .env_remove("SLIME_GRANT_NET")
            .output()
            .expect("replay live trace");
        assert!(rep_out.status.success(), "{backend}: {rep_out:?}");
        assert_eq!(
            String::from_utf8_lossy(&rep_out.stdout).lines().next().unwrap_or(""),
            "4",
            "{backend}"
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn listener_survives_garbage_slowloris_endless_stream_and_flood() {
    let dir = temp_dir("hostile_listener");
    let pkg = write_pkg(
        &dir,
        "srv",
        r#"
pub fn main() -> i32 uses { Net, Clock, Console } {
    let l = match Net.tcp_listen_addr("127.0.0.1:0") { Ok(x) => x, Err(_) => { return 1 } }
    let a = match l.local_addr() { Ok(x) => x, Err(_) => { let _ = l.close(); return 2 } }
    let p = a.port()
    println("{p}")
    let mut handled = 0i32
    let mut buf = [0u8; 512]
    while handled < 24 {
        let adl = Clock.deadline_after_ns(5000000000u64)
        let pair = match l.accept(adl) {
            Ok(x) => x,
            Err(_) => { break },
        }
        let (s, _peer) = pair
        let rdl = Clock.deadline_after_ns(50000000u64)
        let n = match s.read(buf.as_slice(), rdl) { Ok(x) => x, Err(_) => 0usize }
        if n == 4usize && buf[0] == 112u8 && buf[1] == 105u8 && buf[2] == 110u8 && buf[3] == 103u8 {
            let _ = s.write("pong".as_bytes(), rdl)
        }
        let _ = s.close()
        handled = handled + 1
    }
    let _ = l.close()
    0
}
"#,
    );
    let bin = build_native(&pkg, "srv", &dir.join("out"));

    let mut child = Command::new(&bin)
        .env("SLIME_GRANT_NET", "loopback")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn srv");
    let mut stdout = child.stdout.take().expect("capture child stdout");
    let mut port_bytes = Vec::new();
    let mut ch = [0u8; 1];
    while stdout.read_exact(&mut ch).is_ok() {
        if ch[0] == b'\n' {
            break;
        }
        port_bytes.push(ch[0]);
    }
    let port: u16 = String::from_utf8(port_bytes).expect("UTF-8 port").trim().parse().expect("numeric port");
    let addr = format!("127.0.0.1:{port}");

    let mut attacks = Vec::new();
    for _ in 0..6 {
        let a = addr.clone();
        attacks.push(thread::spawn(move || {
            if let Ok(mut s) = TcpStream::connect(&a) {
                let garbage = [0xffu8, 0x00, 0xfe, 0x01, 0x80, 0x0d, 0x0a, 0x7f];
                let _ = s.write_all(&garbage);
            }
        }));
    }
    for _ in 0..4 {
        let a = addr.clone();
        attacks.push(thread::spawn(move || {
            if let Ok(mut s) = TcpStream::connect(&a) {
                let _ = s.write_all(b"GET / HTTP/1.1\r\n");
                thread::sleep(Duration::from_millis(120));
            }
        }));
    }
    for _ in 0..4 {
        let a = addr.clone();
        attacks.push(thread::spawn(move || {
            if let Ok(mut s) = TcpStream::connect(&a) {
                let _ = s.set_write_timeout(Some(Duration::from_millis(200)));
                let chunk = [b'A'; 4096];
                for _ in 0..1024 {
                    if s.write_all(&chunk).is_err() {
                        break;
                    }
                }
            }
        }));
    }
    for t in attacks {
        let _ = t.join();
    }
    let mut healthy = TcpStream::connect(&addr).expect("connect healthy");
    healthy.set_read_timeout(Some(Duration::from_secs(2))).expect("set read deadline");
    healthy.write_all(b"ping").expect("send test bytes");
    let mut resp = [0u8; 8];
    let n = healthy.read(&mut resp).expect("read pong");
    assert_eq!(&resp[..n], b"pong");
    drop(healthy);

    for _ in 0..16 {
        if let Ok(mut s) = TcpStream::connect(&addr) {
            let _ = s.write_all(b"x");
        }
    }
    let status = child.wait().expect("wait srv");
    assert!(status.success(), "server crashed or exited nonzero: {status:?}");
    let _ = fs::remove_dir_all(&dir);
}

fn gen_cert(dir: &Path, name: &str, ca_crt: &Path, ca_key: &Path, san: &str, expired: bool) -> (PathBuf, PathBuf) {
    let key = dir.join(format!("{name}.key"));
    let csr = dir.join(format!("{name}.csr"));
    let crt = dir.join(format!("{name}.crt"));
    let ext = dir.join(format!("{name}.ext"));
    fs::write(&ext, format!("subjectAltName={san}\nbasicConstraints=CA:FALSE\n")).expect("write test fixture");
    let ossl = |args: &[&str]| {
        let out = Command::new("openssl").args(args).output().expect("openssl");
        assert!(out.status.success(), "openssl {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    };
    ossl(&["req", "-newkey", "rsa:2048", "-nodes", "-keyout", key.to_str().expect("UTF-8 fixture path"), "-out", csr.to_str().expect("UTF-8 fixture path"), "-subj", "/CN=localhost"]);
    if expired {
        let ca_dir = dir.join("ca_db");
        fs::create_dir_all(&ca_dir).expect("create fixture directory");
        fs::write(ca_dir.join("index.txt"), "").expect("write test fixture");
        fs::write(ca_dir.join("serial"), "01\n").expect("write test fixture");
        let cfg = ca_dir.join("openssl.cnf");
        fs::write(
            &cfg,
            format!(
                "[ca]\ndefault_ca = test_ca\n\
                 [test_ca]\ndir = {}\ndatabase = $dir/index.txt\nnew_certs_dir = $dir\n\
                 serial = $dir/serial\nprivate_key = {}\ncertificate = {}\n\
                 default_md = sha256\npolicy = loose\n\
                 [loose]\ncommonName = supplied\n",
                ca_dir.display().to_string().replace('\\', "/"),
                ca_key.display().to_string().replace('\\', "/"),
                ca_crt.display().to_string().replace('\\', "/")
            ),
        )
        .expect("write test fixture");
        ossl(&[
            "ca", "-batch", "-config", cfg.to_str().expect("UTF-8 fixture path"),
            "-startdate", "20200101000000Z", "-enddate", "20200102000000Z",
            "-in", csr.to_str().expect("UTF-8 fixture path"), "-out", crt.to_str().expect("UTF-8 fixture path"),
            "-extfile", ext.to_str().expect("UTF-8 fixture path"), "-notext",
        ]);
        return (crt, key);
    }
    let sign_args = vec![
        "x509", "-req", "-in", csr.to_str().expect("UTF-8 fixture path"),
        "-CA", ca_crt.to_str().expect("UTF-8 fixture path"), "-CAkey", ca_key.to_str().expect("UTF-8 fixture path"),
        "-CAcreateserial", "-out", crt.to_str().expect("UTF-8 fixture path"), "-extfile", ext.to_str().expect("UTF-8 fixture path"),
        "-days", "1",
    ];
    ossl(&sign_args);
    (crt, key)
}

#[test]
fn tls_client_rejects_self_signed_wrong_host_and_expired_certs() {
    let dir = temp_dir("hostile_tls");
    let ca_key = dir.join("ca.key");
    let ca_crt = dir.join("ca.crt");
    let self_key = dir.join("self.key");
    let self_crt = dir.join("self.crt");
    let ossl = |args: &[&str]| {
        let out = Command::new("openssl").args(args).output().expect("openssl");
        assert!(out.status.success(), "openssl {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    };
    ossl(&["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", ca_key.to_str().expect("UTF-8 fixture path"), "-out", ca_crt.to_str().expect("UTF-8 fixture path"), "-days", "1", "-subj", "/CN=Test-CA"]);
    ossl(&["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", self_key.to_str().expect("UTF-8 fixture path"), "-out", self_crt.to_str().expect("UTF-8 fixture path"), "-days", "1", "-subj", "/CN=localhost", "-addext", "subjectAltName=DNS:localhost,IP:127.0.0.1"]);
    let (good_crt, good_key) = gen_cert(&dir, "good", &ca_crt, &ca_key, "DNS:localhost,IP:127.0.0.1", false);
    let (wrong_crt, wrong_key) = gen_cert(&dir, "wrong", &ca_crt, &ca_key, "DNS:other.example.com", false);
    let (exp_crt, exp_key) = gen_cert(&dir, "expired", &ca_crt, &ca_key, "DNS:localhost,IP:127.0.0.1", true);

    let srv_pkg = write_pkg(
        &dir,
        "tls_srv",
        r#"
pub fn main() -> i32 uses { Net, Tls, Clock, Process, Console } {
    let cert = Process.arg(1u32)
    let key = Process.arg(2u32)
    let ctx = match Tls.server_ctx(cert, key, 0x0304u32, "http/1.1") { Ok(c) => c, Err(_) => { return 1 } }
    let l = match Net.tcp_listen_addr("127.0.0.1:0") { Ok(x) => x, Err(_) => { let _ = ctx.free(); return 2 } }
    let a = match l.local_addr() { Ok(x) => x, Err(_) => { let _ = l.close(); let _ = ctx.free(); return 3 } }
    let p = a.port()
    println("{p}")
    let dl = Clock.deadline_after_ns(5000000000u64)
    match l.accept(dl) {
        Ok(pair) => {
            let (s, _peer) = pair
            match ctx.accept(s, 3000u32) {
                Ok(ts) => {
                    let _ = ts.shutdown()
                    let _ = ts.close()
                }
                Err(_) => {}
            }
        }
        Err(_) => {}
    }
    let _ = l.close()
    let _ = ctx.free()
    0
}
"#,
    );
    let cli_pkg = write_pkg(
        &dir,
        "tls_cli",
        r#"
pub fn main() -> i32 uses { Net, Tls, Clock, Process } {
    let ca = Process.arg(1u32)
    let port_s = Process.arg(2u32)
    let mut port = 0u32
    let pb = port_s.as_bytes()
    for i in 0usize..pb.len() {
        port = port * 10u32 + (pb[i] - 48u8).to_u32()
    }
    let ctx = match Tls.client_ctx(ca, false, 0x0304u32, "http/1.1") { Ok(c) => c, Err(_) => { return 10 } }
    let dl = Clock.deadline_after_ns(3000000000u64)
    let s = match Net.tcp_connect_host("127.0.0.1", port, dl) { Ok(x) => x, Err(_) => { let _ = ctx.free(); return 11 } }
    let rc = match ctx.connect(s, "localhost", 3000u32) {
        Ok(ts) => { let _ = ts.close(); 0 }
        Err(_) => 3,
    }
    let _ = ctx.free()
    rc
}
"#,
    );
    let srv_bin = build_native(&srv_pkg, "tls_srv", &dir.join("out_srv"));
    let cli_bin = build_native(&cli_pkg, "tls_cli", &dir.join("out_cli"));

    for (label, crt, key, expect_code) in [
        ("valid", &good_crt, &good_key, 0),
        ("self-signed", &self_crt, &self_key, 3),
        ("wrong-hostname", &wrong_crt, &wrong_key, 3),
        ("expired", &exp_crt, &exp_key, 3),
    ] {
        let mut srv = Command::new(&srv_bin)
            .arg(crt)
            .arg(key)
            .env("SLIME_GRANT_NET", "loopback")
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn tls srv");
        let mut stdout = srv.stdout.take().expect("capture child stdout");
        let mut port_s = String::new();
        let mut ch = [0u8; 1];
        while stdout.read_exact(&mut ch).is_ok() {
            if ch[0] == b'\n' {
                break;
            }
            port_s.push(ch[0] as char);
        }
        let cli_out = Command::new(&cli_bin)
            .arg(&ca_crt)
            .arg(port_s.trim())
            .env("SLIME_GRANT_NET", format!("connect:127.0.0.1:{}", port_s.trim()))
            .output()
            .expect("run tls cli");
        let _ = srv.wait();
        assert!(cli_out.status.success(), "TLS case `{label}` crashed: {cli_out:?}");
        let cli_code = String::from_utf8_lossy(&cli_out.stdout)
            .lines()
            .next()
            .unwrap_or("")
            .trim()
            .to_owned();
        assert_eq!(cli_code, expect_code.to_string(), "TLS case `{label}` failed: {cli_out:?}");
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn smallest_binary_size_stays_within_limit() {
    let dir = temp_dir("min_size");
    let pkg = write_pkg(&dir, "min", "pub fn main() -> i32 { 0 }\n");
    let out = Command::new(slime_bin())
        .args(["build"])
        .arg(&pkg)
        .args(["--target", "native", "--release", "-o"])
        .arg(dir.join("out"))
        .output()
        .expect("build min");
    assert!(out.status.success(), "{out:?}");
    let bin = dir.join("out").join(format!("min{}", std::env::consts::EXE_SUFFIX));
    let size = fs::metadata(&bin).expect("read binary metadata").len();
    #[cfg(target_os = "linux")]
    assert!(size <= 14_568, "smallest Linux ELF binary grew to {size} bytes (> 14568 clang-23 baseline; clang-18 checked <= 14520)");
    #[cfg(target_os = "macos")]
    assert!(size <= 33_528, "smallest macOS Mach-O binary grew to {size} bytes (> 33528)");
    #[cfg(target_os = "windows")]
    assert!(size <= 1_000_000, "smallest Windows PE binary grew to {size} bytes (> 1000000)");
    let _ = fs::remove_dir_all(&dir);
}
