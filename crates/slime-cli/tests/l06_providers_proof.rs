//! L06 proof: ONE Slime parser works unchanged across in-memory bytes, a real
//! OS file stream, a real loopback TCP network stream, recorded offline replay
//! (with zero grants), ungranted OS denial, empty memory FS, and rejects corrupt
//! or truncated replay transcripts loudly.

use std::fs;
use std::io::Write;
use std::net::TcpListener;
use std::process::Command;
use std::thread;

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

const PARSER_PROGRAM: &str = r#"
fn parse_kv_sum(bytes: [u8]) -> i32 {
    let mut sum = 0
    let mut in_val = false
    let mut seen_eq = false
    let mut line_has_key = false
    let mut val = 0
    let mut has_digit = false
    for b in bytes {
        if b == 10u8 {
            if seen_eq {
                if !line_has_key || !has_digit { return -1 }
                sum = sum + val
            } else if line_has_key {
                return -1
            }
            in_val = false
            seen_eq = false
            line_has_key = false
            val = 0
            has_digit = false
        } else if !in_val {
            if b == 61u8 {
                if !line_has_key { return -1 }
                in_val = true
                seen_eq = true
            } else {
                line_has_key = true
            }
        } else {
            if b < 48u8 || b > 57u8 { return -1 }
            val = val * 10 + (b - 48u8).to_i32()
            has_digit = true
        }
    }
    if seen_eq {
        if !line_has_key || !has_digit { return -1 }
        sum = sum + val
    } else if line_has_key {
        return -1
    }
    sum
}

pub fn run_memory() -> i32 {
    let data = "host=1\nport=80\nmode=2\n".as_bytes()
    parse_kv_sum(data)
}

pub fn run_file() -> i32 uses { Fs } {
    let data = match Fs.read_bytes("cfg.env") {
        Ok(b) => b,
        Err(_) => return 99,
    }
    parse_kv_sum(data.as_slice())
}

pub fn run_net(port: u32) -> i32 uses { Net, Clock } {
    let dl = Clock.deadline_after_ns(5000000000u64)
    let mut stream = match Net.tcp_connect(SockAddr.loopback(port), dl) {
        Ok(s) => s,
        Err(_) => return 99,
    }
    let mut all: Vec<u8> = Vec.new()
    let mut buf = [0u8; 7]
    loop {
        let n = match stream.read(buf.as_slice(), dl) {
            Ok(x) => x,
            Err(_) => {
                let _ = stream.close()
                return 99
            }
        }
        if n == 0usize {
            break
        }
        let mut i = 0usize
        while i < n {
            all.push(buf[i])
            i = i + 1usize
        }
    }
    let _ = stream.close()
    parse_kv_sum(all.as_slice())
}

pub fn run_listen() -> i32 uses { Net } {
    match Net.tcp_listen(SockAddr.loopback(0u32)) {
        Ok(l) => {
            let _ = l.close()
            0
        }
        Err(_) => 99,
    }
}

pub fn main() -> i32 {
    run_memory()
}
"#;

#[test]
fn one_slime_parser_runs_across_memory_file_network_and_replay() {
    let payload = b"host=1\nport=80\nmode=2\n";
    let dir = std::env::temp_dir().join(format!("slime_l06_one_parser_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    let prog = dir.join("parser.slime");
    let data_dir = dir.join("data");
    fs::create_dir_all(&data_dir).expect("mkdir data");
    fs::write(&prog, PARSER_PROGRAM).expect("write parser");
    fs::write(data_dir.join("cfg.env"), payload).expect("write cfg");
    let file_trace = dir.join("file.tsv");
    let net_trace = dir.join("net.tsv");
    let bad_hex_trace = dir.join("bad_hex.tsv");
    let truncated_trace = dir.join("truncated.tsv");

    // 1. In-memory bytes under memory provider.
    let mem_bytes_out = Command::new(slime_bin())
        .args([
            "run",
            prog.to_str().expect("utf8"),
            "--fn",
            "run_memory",
            "--backend",
            "vm",
            "--io-mode",
            "memory",
        ])
        .output()
        .expect("run memory bytes");
    assert!(
        mem_bytes_out.status.success(),
        "memory bytes failed: {}{}",
        String::from_utf8_lossy(&mem_bytes_out.stdout),
        String::from_utf8_lossy(&mem_bytes_out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&mem_bytes_out.stdout).trim(), "83");

    // 2. Real OS file stream with read-only grant, recording transcript.
    let os_file_out = Command::new(slime_bin())
        .args([
            "run",
            prog.to_str().expect("utf8"),
            "--fn",
            "run_file",
            "--backend",
            "vm",
            "--io-mode",
            "os",
            "--grant-fs",
            data_dir.to_str().expect("utf8"),
            "--grant-fs-ro",
            "--record-io",
            file_trace.to_str().expect("utf8"),
        ])
        .output()
        .expect("run os file");
    assert!(
        os_file_out.status.success(),
        "os file failed: {}{}",
        String::from_utf8_lossy(&os_file_out.stdout),
        String::from_utf8_lossy(&os_file_out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&os_file_out.stdout).trim(), "83");

    // 3. Recorded file replay with ZERO filesystem grant.
    let rec_file_out = Command::new(slime_bin())
        .args([
            "run",
            prog.to_str().expect("utf8"),
            "--fn",
            "run_file",
            "--backend",
            "vm",
            "--io-mode",
            "recorded",
            "--replay-io",
            file_trace.to_str().expect("utf8"),
        ])
        .output()
        .expect("run recorded file");
    assert!(
        rec_file_out.status.success(),
        "recorded file failed: {}{}",
        String::from_utf8_lossy(&rec_file_out.stdout),
        String::from_utf8_lossy(&rec_file_out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&rec_file_out.stdout).trim(), "83");

    // 4. Real OS loopback TCP stream (multi-chunk 7-byte reads), recording transcript.
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().expect("addr").port();
    let srv = thread::spawn(move || {
        let (mut sock, _) = listener.accept().expect("accept");
        sock.write_all(payload).expect("send payload");
    });
    let os_net_out = Command::new(slime_bin())
        .args([
            "run",
            prog.to_str().expect("utf8"),
            "--fn",
            "run_net",
            "--arg",
            &format!("u32:{port}"),
            "--backend",
            "vm",
            "--io-mode",
            "os",
            "--grant-net",
            "loopback",
            "--record-io",
            net_trace.to_str().expect("utf8"),
        ])
        .output()
        .expect("run os net");
    srv.join().expect("join server");
    assert!(
        os_net_out.status.success(),
        "os net failed: {}{}",
        String::from_utf8_lossy(&os_net_out.stdout),
        String::from_utf8_lossy(&os_net_out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&os_net_out.stdout).trim(), "83");

    // 5. Recorded network replay with ZERO network grant and no live server.
    let rec_net_out = Command::new(slime_bin())
        .args([
            "run",
            prog.to_str().expect("utf8"),
            "--fn",
            "run_net",
            "--arg",
            &format!("u32:{port}"),
            "--backend",
            "vm",
            "--io-mode",
            "recorded",
            "--replay-io",
            net_trace.to_str().expect("utf8"),
        ])
        .output()
        .expect("run recorded net");
    assert!(
        rec_net_out.status.success(),
        "recorded net failed: {}{}",
        String::from_utf8_lossy(&rec_net_out.stdout),
        String::from_utf8_lossy(&rec_net_out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&rec_net_out.stdout).trim(), "83");

    // 6. Denied / ungranted OS provider returns clean Err -> 99 (no panic).
    let denied_out = Command::new(slime_bin())
        .args([
            "run",
            prog.to_str().expect("utf8"),
            "--fn",
            "run_file",
            "--backend",
            "vm",
            "--io-mode",
            "os",
        ])
        .output()
        .expect("run denied");
    assert!(
        denied_out.status.success(),
        "denied failed: {}{}",
        String::from_utf8_lossy(&denied_out.stdout),
        String::from_utf8_lossy(&denied_out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&denied_out.stdout).trim(), "99");

    // 6b. Explicit `--io-mode failing` returns clean Err -> 99 for Result-returning Fs/Net ops,
    //     and traps loudly with MissingCapability for non-Result Clock.now_ns.
    for func in ["run_file", "run_listen"] {
        let failing_out = Command::new(slime_bin())
            .args([
                "run",
                prog.to_str().expect("utf8"),
                "--fn",
                func,
                "--backend",
                "vm",
                "--io-mode",
                "failing",
            ])
            .output()
            .expect("run failing");
        assert!(
            failing_out.status.success(),
            "failing {func} failed: {}{}",
            String::from_utf8_lossy(&failing_out.stdout),
            String::from_utf8_lossy(&failing_out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&failing_out.stdout).trim(), "99");
    }
    let failing_net_out = Command::new(slime_bin())
        .args([
            "run",
            prog.to_str().expect("utf8"),
            "--fn",
            "run_net",
            "--arg",
            "u32:0",
            "--backend",
            "vm",
            "--io-mode",
            "failing",
        ])
        .output()
        .expect("run failing net");
    let failing_net_stderr = String::from_utf8_lossy(&failing_net_out.stderr);
    assert!(
        !failing_net_out.status.success() && failing_net_stderr.contains("MissingCapability"),
        "failing run_net must trap loudly on Clock.now_ns: {failing_net_stderr}"
    );

    // 7. Corrupt replay transcript (invalid hex payload) must fail loudly.
    let good_file_trace = fs::read_to_string(&file_trace).expect("read file trace");
    fs::write(&bad_hex_trace, good_file_trace.replace("EB:", "EB:ZZ")).expect("write bad hex");
    let bad_hex_out = Command::new(slime_bin())
        .args([
            "run",
            prog.to_str().expect("utf8"),
            "--fn",
            "run_file",
            "--backend",
            "vm",
            "--io-mode",
            "recorded",
            "--replay-io",
            bad_hex_trace.to_str().expect("utf8"),
        ])
        .output()
        .expect("run bad hex");
    assert!(
        !bad_hex_out.status.success(),
        "corrupt replay transcript must fail loudly: {}{}",
        String::from_utf8_lossy(&bad_hex_out.stdout),
        String::from_utf8_lossy(&bad_hex_out.stderr)
    );

    // 8. Truncated replay transcript (missing required read response) must fail loudly.
    let truncated_net = fs::read_to_string(&net_trace)
        .expect("read net trace")
        .lines()
        .take(2)
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(&truncated_trace, truncated_net).expect("write truncated");
    let truncated_out = Command::new(slime_bin())
        .args([
            "run",
            prog.to_str().expect("utf8"),
            "--fn",
            "run_net",
            "--arg",
            &format!("u32:{port}"),
            "--backend",
            "vm",
            "--io-mode",
            "recorded",
            "--replay-io",
            truncated_trace.to_str().expect("utf8"),
        ])
        .output()
        .expect("run truncated");
    assert!(
        !truncated_out.status.success(),
        "truncated replay transcript must fail loudly: {}{}",
        String::from_utf8_lossy(&truncated_out.stdout),
        String::from_utf8_lossy(&truncated_out.stderr)
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn slime_fix_edition_05_rewrites_console_uses_idempotently() {
    let dir = std::env::temp_dir().join(format!("slime_l06_fix_console_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    fs::write(
        dir.join("slime.toml"),
        "[package]\nname = \"console_mig\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n\n[lib]\npath = \"src/lib.slime\"\n",
    )
    .expect("write manifest");
    fs::create_dir_all(dir.join("src")).expect("mkdir src");
    let lib = dir.join("src/lib.slime");
    fs::write(
        &lib,
        r#"struct Logger {}
impl Logger {
    fn emit(self) {
        println("hi")
    }
}

pub fn greet() {
    println("hello")
}

pub fn via_method(l: Logger) {
    l.emit()
}

pub fn pure_add(a: i32, b: i32) -> i32 {
    a + b
}
"#,
    )
    .expect("write lib");

    // Fails Edition 0.5 check before `slime fix --edition 0.5`.
    let before = Command::new(slime_bin())
        .args(["check", dir.to_str().expect("utf8")])
        .output()
        .expect("check before");
    assert!(
        !before.status.success(),
        "expected Console E0315 before fix: {}{}",
        String::from_utf8_lossy(&before.stdout),
        String::from_utf8_lossy(&before.stderr)
    );

    // Run `slime fix --edition 0.5`.
    let fixed = Command::new(slime_bin())
        .args(["fix", lib.to_str().expect("utf8"), "--edition", "0.5"])
        .output()
        .expect("fix");
    assert!(
        fixed.status.success(),
        "slime fix failed: {}{}",
        String::from_utf8_lossy(&fixed.stdout),
        String::from_utf8_lossy(&fixed.stderr)
    );
    let after_src = fs::read_to_string(&lib).expect("read fixed lib");
    assert!(
        after_src.contains("pub fn greet() uses { Console }")
            && after_src.contains("pub fn via_method(l: Logger) uses { Console }")
            && after_src.contains("pub fn pure_add(a: i32, b: i32) -> i32 {"),
        "unexpected rewritten source:\n{after_src}"
    );

    // Second run must be a no-op (idempotent).
    let second = Command::new(slime_bin())
        .args(["fix", lib.to_str().expect("utf8"), "--edition", "0.5"])
        .output()
        .expect("fix second");
    assert!(second.status.success());
    assert_eq!(fs::read_to_string(&lib).expect("read second"), after_src);

    // Package now passes Edition 0.5 check cleanly.
    let after = Command::new(slime_bin())
        .args(["check", dir.to_str().expect("utf8")])
        .output()
        .expect("check after");
    assert!(
        after.status.success(),
        "expected clean Edition 0.5 check after fix: {}{}",
        String::from_utf8_lossy(&after.stdout),
        String::from_utf8_lossy(&after.stderr)
    );

    // 2. Also verify standalone `.slime` file (where source_edition defaults to V05) still rewrites Console.
    let standalone = dir.join("standalone.slime");
    fs::write(
        &standalone,
        "pub fn with_clock() -> f32 uses { Clock } {\n    println(\"tick\")\n    Clock.delta_secs()\n}\n",
    )
    .expect("write standalone");
    let st_fix = Command::new(slime_bin())
        .args(["fix", standalone.to_str().expect("utf8"), "--edition", "0.5"])
        .output()
        .expect("fix standalone");
    assert!(
        st_fix.status.success(),
        "standalone fix failed: {}{}",
        String::from_utf8_lossy(&st_fix.stdout),
        String::from_utf8_lossy(&st_fix.stderr)
    );
    let st_after = fs::read_to_string(&standalone).expect("read standalone");
    assert!(
        st_after.contains("uses { Clock, Console }"),
        "expected standalone --edition 0.5 fix to append Console, got:\n{st_after}"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn user_capability_non_copy_string_and_window_audio_with_work_end_to_end() {
    let dir = std::env::temp_dir().join(format!("slime_l06_round3_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    let greeter = dir.join("greeter.slime");
    let greeter_alt = dir.join("greeter_alt.slime");
    let trace = dir.join("greet.tsv");
    let mk_greeter = |prefix: &str| {
        format!(
            r#"capability Greeter {{
    fn greet(name: str) -> String
}}

struct StaticGreeter {{}}

impl StaticGreeter {{
    fn greet(self, name: str) -> String {{
        let mut s = String.from("{prefix}")
        s.push_str(name)
        s
    }}
}}

pub fn main() -> i32 {{
    let g = StaticGreeter {{}}
    let msg = with {{ Greeter: g }} {{ Greeter.greet("slime") }}
    println(msg.as_str())
    msg.len().to_i32()
}}
"#
        )
    };
    fs::write(&greeter, mk_greeter("hello ")).expect("write greeter");
    fs::write(&greeter_alt, mk_greeter("WRONG ")).expect("write greeter_alt");

    let rec = Command::new(slime_bin())
        .args([
            "run",
            greeter.to_str().expect("utf8"),
            "--backend",
            "vm",
            "--io-mode",
            "memory",
            "--record-io",
            trace.to_str().expect("utf8"),
        ])
        .output()
        .expect("run greeter record");
    assert!(
        rec.status.success(),
        "greeter record failed: {}{}",
        String::from_utf8_lossy(&rec.stdout),
        String::from_utf8_lossy(&rec.stderr)
    );
    assert!(String::from_utf8_lossy(&rec.stdout).contains("hello slime"));

    let rep = Command::new(slime_bin())
        .args([
            "run",
            greeter_alt.to_str().expect("utf8"),
            "--backend",
            "vm",
            "--io-mode",
            "recorded",
            "--replay-io",
            trace.to_str().expect("utf8"),
        ])
        .output()
        .expect("run greeter replay");
    assert!(
        rep.status.success(),
        "greeter replay failed: {}{}",
        String::from_utf8_lossy(&rep.stdout),
        String::from_utf8_lossy(&rep.stderr)
    );
    assert!(
        String::from_utf8_lossy(&rep.stdout).contains("hello slime"),
        "expected replayed String, got: {}",
        String::from_utf8_lossy(&rep.stdout)
    );

    let media = dir.join("media.slime");
    fs::write(
        &media,
        r#"pub fn main() -> u32 {
    with { Window.Virtual(width: 1280u32, height: 720u32), Audio.Capture } {
        let w = Window.width()
        Audio.push_sample(0.5f32)
        let _s = Audio.next_sample()
        w + Audio.sample_rate()
    }
}
"#,
    )
    .expect("write media");
    let mout = Command::new(slime_bin())
        .args(["run", media.to_str().expect("utf8"), "--backend", "vm", "--io-mode", "memory"])
        .output()
        .expect("run media");
    assert!(
        mout.status.success(),
        "media failed: {}{}",
        String::from_utf8_lossy(&mout.stdout),
        String::from_utf8_lossy(&mout.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&mout.stdout).trim(), "49280");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn user_capability_compiles_to_direct_call_and_records_replays() {
    let dir = std::env::temp_dir().join(format!("slime_l06_user_cap_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    let prog = dir.join("user_kv.slime");
    let replay_prog = dir.join("user_kv_zero.slime");
    let trace = dir.join("kv.tsv");

    let mk_src = |bias: i32| {
        format!(
            r#"capability Kv {{
    fn get(key: i32) -> i32
    fn add_bias(delta: i32)
}}

struct MemKv {{
    bias: i32,
}}

impl MemKv {{
    fn get(self, key: i32) -> i32 {{
        key + self.bias
    }}
    fn add_bias(mut self, delta: i32) {{
        self.bias = self.bias + delta
    }}
}}

pub fn main() -> i32 {{
    let kv = MemKv {{ bias: {bias} }}
    with {{ Kv: kv }} {{
        Kv.add_bias(5)
        Kv.get(32)
    }}
}}
"#
        )
    };
    let src = mk_src(5);
    fs::write(&prog, &src).expect("write prog");
    fs::write(&replay_prog, mk_src(0)).expect("write replay prog");

    // 1. Direct-call MIR proof: zero CapabilityCall, zero FatPtrCall, direct Call terminator.
    let (hir, checked) = slime_lower::compile_source(&src).expect("compile user_kv");
    let mir = slime_lower::lower_to_mir("user_kv", &hir, &checked).expect("lower user_kv");
    let main_fn = mir.func_by_name("main").expect("main in MIR");
    let has_cap_call = main_fn.blocks.iter().any(|b| {
        b.stmts
            .iter()
            .any(|s| matches!(s, slime_mir::Statement::CapabilityCall { .. }))
    });
    assert!(!has_cap_call, "known provider must lower without CapabilityCall");
    let has_direct_get = main_fn.blocks.iter().any(|b| {
        matches!(
            &b.terminator,
            slime_mir::Terminator::Call {
                callee: slime_mir::Operand::FuncRef(fid),
                ..
            } if mir.functions[fid.index()].name.ends_with("get")
        )
    });
    assert!(has_direct_get, "known provider must emit direct Terminator::Call to MemKv.get");

    // 2. VM (record), Cranelift JIT, and native LLVM all produce 42.
    let vm_out = Command::new(slime_bin())
        .args([
            "run",
            prog.to_str().expect("utf8"),
            "--backend",
            "vm",
            "--io-mode",
            "memory",
            "--record-io",
            trace.to_str().expect("utf8"),
        ])
        .output()
        .expect("run vm");
    assert!(
        vm_out.status.success(),
        "vm failed: {}{}",
        String::from_utf8_lossy(&vm_out.stdout),
        String::from_utf8_lossy(&vm_out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&vm_out.stdout).trim(), "42");
    let transcript = fs::read_to_string(&trace).expect("read kv.tsv");
    assert!(
        transcript.contains("Kv\tget\tS3I:42"),
        "expected recorded user capability call in transcript, got:\n{transcript}"
    );

    // 3. Offline replay on bias=0 program STILL returns 42 from transcript without calling MemKv.get.
    let rep_out = Command::new(slime_bin())
        .args([
            "run",
            replay_prog.to_str().expect("utf8"),
            "--backend",
            "vm",
            "--io-mode",
            "recorded",
            "--replay-io",
            trace.to_str().expect("utf8"),
        ])
        .output()
        .expect("run replay");
    assert!(
        rep_out.status.success(),
        "replay failed: {}{}",
        String::from_utf8_lossy(&rep_out.stdout),
        String::from_utf8_lossy(&rep_out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&rep_out.stdout).trim(), "42");

    for backend in ["jit", "native"] {
        let out = Command::new(slime_bin())
            .args(["run", prog.to_str().expect("utf8"), "--backend", backend])
            .output()
            .expect("run backend");
        assert!(
            out.status.success(),
            "{backend} failed: {}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "42");
    }

    let _ = fs::remove_dir_all(&dir);
}
