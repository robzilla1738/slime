//! Verifies `contracts/v007_ops.toml` stays synced with compiler signatures,
//! trace/error/trap IDs, backend matrix, CLI help, and executable Slime examples.
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("repo root")
        .to_path_buf()
}

fn unquote(s: &str) -> String {
    let t = s.trim();
    t.strip_prefix('"')
        .and_then(|u| u.strip_suffix('"'))
        .unwrap_or(t)
        .to_owned()
}

struct OpEntry {
    id: u32,
    cap: String,
    op_code: u32,
    receiver: String,
    method: String,
    signature: String,
    status: String,
    backends: BTreeMap<String, String>,
    positive_example: Option<String>,
    negative_example: Option<String>,
}

struct Contract {
    reserved_deleted: BTreeSet<u32>,
    cap_kinds: BTreeMap<String, u32>,
    run_event_kinds: BTreeMap<String, u32>,
    io_errors: BTreeMap<String, u32>,
    db_errors: BTreeMap<String, u32>,
    trap_codes: BTreeMap<String, u32>,
    handles: BTreeSet<String>,
    ops: Vec<OpEntry>,
}

fn parse_contract(text: &str) -> Contract {
    let mut section = String::new();
    let mut reserved_deleted = BTreeSet::new();
    let mut cap_kinds = BTreeMap::new();
    let mut run_event_kinds = BTreeMap::new();
    let mut io_errors = BTreeMap::new();
    let mut db_errors = BTreeMap::new();
    let mut trap_codes = BTreeMap::new();
    let mut handles = BTreeSet::new();
    let mut ops: Vec<OpEntry> = Vec::new();
    let mut cur_op: Option<OpEntry> = None;

    for raw in text.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line == "[[ops]]" {
            if let Some(op) = cur_op.take() {
                ops.push(op);
            }
            section = "ops".to_owned();
            cur_op = Some(OpEntry {
                id: 0,
                cap: String::new(),
                op_code: 0,
                receiver: String::new(),
                method: String::new(),
                signature: String::new(),
                status: String::new(),
                backends: BTreeMap::new(),
                positive_example: None,
                negative_example: None,
            });
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            if let Some(op) = cur_op.take() {
                ops.push(op);
            }
            let name = &line[1..line.len() - 1];
            if let Some(h) = name.strip_prefix("handles.") {
                handles.insert(h.to_owned());
            }
            section = name.to_owned();
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        let key = k.trim();
        let val = v.trim();
        match section.as_str() {
            "contract" if key == "reserved_deleted_trace_ids" => {
                let inner = val.trim_start_matches('[').trim_end_matches(']');
                for item in inner.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                    reserved_deleted.insert(item.parse().expect("reserved id u32"));
                }
            }
            "cap_kinds" => {
                cap_kinds.insert(key.to_owned(), val.parse().expect("cap_kind u32"));
            }
            "run_event_kinds" => {
                run_event_kinds.insert(key.to_owned(), val.parse().expect("event_kind u32"));
            }
            "io_errors" => {
                io_errors.insert(key.to_owned(), val.parse().expect("io_error u32"));
            }
            "db_errors" => {
                db_errors.insert(key.to_owned(), val.parse().expect("db_error u32"));
            }
            "trap_codes" => {
                trap_codes.insert(key.to_owned(), val.parse().expect("trap_code u32"));
            }
            "ops" => {
                let op = cur_op.as_mut().expect("active op");
                match key {
                    "id" => op.id = val.parse().expect("op id u32"),
                    "cap" => op.cap = unquote(val),
                    "op_code" => op.op_code = val.parse().expect("op_code u32"),
                    "receiver" => op.receiver = unquote(val),
                    "method" => op.method = unquote(val),
                    "signature" => op.signature = unquote(val),
                    "status" => op.status = unquote(val),
                    "positive_example" => op.positive_example = Some(unquote(val)),
                    "negative_example" => op.negative_example = Some(unquote(val)),
                    "backends" => {
                        let inner = val.trim_start_matches('{').trim_end_matches('}');
                        for pair in inner.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                            let (bk, bv) = pair.split_once('=').expect("backend entry");
                            op.backends.insert(bk.trim().to_owned(), unquote(bv));
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    if let Some(op) = cur_op {
        ops.push(op);
    }
    Contract {
        reserved_deleted,
        cap_kinds,
        run_event_kinds,
        io_errors,
        db_errors,
        trap_codes,
        handles,
        ops,
    }
}

fn slime_cmd(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_slime"))
        .current_dir(repo_root())
        .args(args)
        .output()
        .expect("run slime cli")
}

#[test]
fn active_file_tcp_and_database_operations_run_with_real_grants() {
    let root = repo_root();
    let contract = parse_contract(&fs::read_to_string(root.join("contracts/v007_ops.toml")).expect("catalog"));
    let source = root.join("crates/slime-cli/tests/fixtures/granted_ops.slime");
    let dir = std::env::temp_dir().join(format!("slime-granted-ops-{}", std::process::id()));
    fs::create_dir(&dir).expect("create test root");
    for backend in ["vm", "jit", "native"] {
        let grant = dir.join(backend);
        fs::create_dir(&grant).expect("create grant");
        let trace = dir.join(format!("{backend}.tsv"));
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_slime"));
        cmd.arg("run").arg(&source)
            .args(["--backend", backend, "--grant-net", "loopback", "--grant-db", ":memory:", "--grant-fs"])
            .arg(&grant);
        if backend != "native" {
            cmd.arg("--record-io").arg(&trace);
        }
        let out = cmd.output().expect("run granted operations");
        assert!(out.status.success(), "{backend}: {out:?}");
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "0", "{backend}: {out:?}");
        assert_eq!(fs::read(grant.join("notes/meta/a")).expect("file contents"), b"x");
        if backend == "native" {
            continue;
        }
        // Check actual successful provider responses, including handle methods
        // with the same source name (File.close and TcpListener.close).
        let transcript = fs::read_to_string(trace).expect("provider transcript");
        let seen: BTreeSet<_> = transcript.lines().map(|line| {
            let (key, result) = line.rsplit_once('\t').expect("transcript result");
            assert!(!result.starts_with("ER:"), "{backend}: {line}");
            key
        }).collect();
        let mut covered = BTreeSet::new();
        for op in contract.ops.iter().filter(|op| {
            op.status == "active" && matches!(op.cap.as_str(), "Fs" | "Net" | "Db")
        }) {
            let (owner, _) = op.signature.split_once('.').expect("method signature");
            let mut method = if op.receiver == "cap" {
                op.method.clone()
            } else {
                format!("{}_{}", owner.to_ascii_lowercase(), op.method)
            };
            if op.method == "read" {
                method.push_str("_into");
            }
            let key = format!("{}\t{method}", op.cap);
            assert!(seen.contains(key.as_str()), "{backend} missed {} ({key})", op.id);
            assert!(covered.insert(key), "duplicate method on op {}", op.id);
        }
        assert!(covered.len() >= 49, "active operation coverage regressed");
        for key in seen.into_iter().filter(|key| !key.starts_with("Clock\t")) {
            assert!(covered.contains(key), "{backend} ran {key} without an active contract");
        }
    }
    fs::remove_dir_all(dir).expect("clean up");
}

#[test]
fn contract_ids_handles_matrix_and_compiler_signatures_are_synced() {
    let root = repo_root();
    let text = fs::read_to_string(root.join("contracts/v007_ops.toml")).expect("read contract");
    let c = parse_contract(&text);

    // Uniqueness checks across all ID namespaces.
    for (label, map) in [
        ("cap_kinds", &c.cap_kinds),
        ("run_event_kinds", &c.run_event_kinds),
        ("io_errors", &c.io_errors),
        ("db_errors", &c.db_errors),
        ("trap_codes", &c.trap_codes),
    ] {
        let vals: BTreeSet<u32> = map.values().copied().collect();
        assert_eq!(vals.len(), map.len(), "duplicate ID in {label}");
    }
    assert_eq!(c.cap_kinds.get("Db"), Some(&9));
    assert_eq!(c.cap_kinds.get("Chan"), Some(&10));
    assert_eq!(c.cap_kinds.get("Task"), Some(&11));
    assert_eq!(c.cap_kinds.get("Stdio"), Some(&14));
    for (id, method) in [(601, "read_bytes"), (602, "write_bytes"), (603, "flush")] {
        assert!(c.ops.iter().any(|op| op.id == id && op.cap == "Stdio" && op.method == method));
    }
    assert_eq!(c.run_event_kinds.get("ChanSend"), Some(&16));
    assert_eq!(c.run_event_kinds.get("ChanRecv"), Some(&17));
    assert_eq!(c.trap_codes.get("GenerationExhausted"), Some(&12));
    assert_eq!(c.io_errors.get("Other"), Some(&255));
    assert_eq!(c.db_errors.get("Other"), Some(&255));
    for (ty, expected) in [
        (slime_check::Ty::IoError, &c.io_errors),
        (slime_check::Ty::DbError, &c.db_errors),
    ] {
        assert_eq!(ty.error_variants().len(), expected.len());
        for (name, &code) in expected {
            assert_eq!(ty.error_code(name), Some(code), "{ty:?}.{name}");
        }
    }
    assert!(c.handles.contains("DbRows"), "missing DbRows handle contract");
    for h in ["File", "TcpListener", "TcpStream", "DbConn", "DbStmt", "DbTx", "DbRows"] {
        assert!(c.handles.contains(h), "missing handle {h}");
    }

    let checker_src = fs::read_to_string(root.join("crates/slime-check/src/checker.rs"))
        .expect("read checker.rs");
    let t12_src = fs::read_to_string(root.join("crates/slime-check/src/t12.rs"))
        .expect("read t12.rs");
    for (id, signature) in [
        (slime_io::trace_op::FS_READ_BYTES, "Fs.read_bytes(path: str) -> Result<Vec<u8>, IoError>"),
        (slime_io::trace_op::FS_WRITE_ATOMIC, "Fs.write_atomic(path: str, data: [u8]) -> Result<(), IoError>"),
        (slime_io::trace_op::FS_EXISTS, "Fs.exists(path: str) -> Result<bool, IoError>"),
        (slime_io::trace_op::FS_MKDIR_P, "Fs.mkdir_p(path: str) -> Result<(), IoError>"),
    ] {
        let op = c.ops.iter().find(|op| op.id == u32::from(id)).expect("Fs operation");
        assert_eq!(op.cap, "Fs");
        assert_eq!(op.signature, signature);
        assert_eq!(op.status, "active");
    }
    assert!(!checker_src.contains("(\"Net\", \"dns_resolve\")"));

    let mut seen_ids = BTreeSet::new();
    let allowed_backends: BTreeSet<&str> =
        ["supported", "memory_only", "diagnostic_unsupported"].into_iter().collect();

    for op in &c.ops {
        assert!(seen_ids.insert(op.id), "duplicate trace op id {}", op.id);
        assert!(
            !c.reserved_deleted.contains(&op.id),
            "reused deleted trace op id {}",
            op.id
        );
        assert_eq!(op.id, op.op_code, "id/op_code mismatch on {}", op.method);
        assert!(
            matches!(op.status.as_str(), "active" | "planned_v007"),
            "invalid status {} on op {}",
            op.status,
            op.id
        );
        for bk in ["vm", "cranelift", "llvm", "wasm"] {
            let v = op.backends.get(bk).expect("backend matrix entry");
            assert!(
                allowed_backends.contains(v.as_str()),
                "invalid backend status {v} for op {} backend {bk}",
                op.id
            );
        }
        if let Some(ref p) = op.positive_example {
            assert!(root.join(p).is_file(), "missing positive example {p}");
        }
        if let Some(ref n) = op.negative_example {
            assert!(root.join(n).is_file(), "missing negative example {n}");
        }
        // Check compiler generated registry contains each declared method from the single table.
        match op.cap.as_str() {
            "Clock" | "Fs" | "Net" | "Db" | "Stdio" => {
                let (owner, _) = op.signature.split_once('.').expect("owner");
                let kind = if op.receiver == "cap" {
                    slime_diagnostics::builtins::BuiltinKind::Cap
                } else {
                    slime_diagnostics::builtins::BuiltinKind::Handle
                };
                assert!(
                    slime_diagnostics::builtins::find_entry(owner, &op.method, kind).is_some(),
                    "generated builtins registry missing `{owner}.{}` ({kind:?}) from contract op {}",
                    op.method,
                    op.id
                );
            }
            "Chan" => {
                assert!(
                    t12_src.contains(&format!("\"{}\"", op.method)),
                    "t12.rs missing Chan method `{}` from contract op {}",
                    op.method,
                    op.id
                );
            }
            _ => {}
        }
    }
    assert!(c.ops.len() >= 65, "expected full v0.0.7 op catalog, got {}", c.ops.len());

    // CLI help documents core v0.0.7 commands cleanly.
    let help = slime_cmd(&["--help"]);
    assert!(help.status.success());
    let htxt = String::from_utf8_lossy(&help.stdout);
    for cmd in ["check", "run", "test", "build", "replay"] {
        assert!(htxt.contains(cmd), "slime --help missing `{cmd}`");
    }
}

#[test]
fn contract_examples_positive_negative_and_wasm_diagnostics() {
    let positives_check = [
        "contracts/examples/pos_clock_fixed.slime",
        "contracts/examples/pos_clock_time.slime",
        "contracts/examples/pos_fs_handle.slime",
        "contracts/examples/pos_fs_bytes.slime",
        "contracts/examples/pos_net_handle.slime",
        "contracts/examples/pos_db_tx.slime",
        "contracts/examples/pos_chan_v006.slime",
        "contracts/examples/pos_chan_recv_state.slime",
        "contracts/examples/pos_chan_try_send_owned.slime",
        "contracts/examples/pos_chan_wait.slime",
        "contracts/examples/pos_chan_rendezvous.slime",
    ];
    for ex in positives_check {
        let out = slime_cmd(&["check", ex]);
        assert!(
            out.status.success(),
            "positive example failed check: {ex}\n{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    let runnable = [
        "contracts/examples/pos_clock_fixed.slime",
        "contracts/examples/pos_chan_v006.slime",
        "contracts/examples/pos_chan_recv_state.slime",
        "contracts/examples/pos_chan_try_send_owned.slime",
        "contracts/examples/pos_chan_wait.slime",
        "contracts/examples/pos_chan_rendezvous.slime",
    ];
    for ex in runnable {
        for backend in ["vm", "jit", "native"] {
            let out = slime_cmd(&["run", ex, "--no-record", "--backend", backend]);
            assert!(
                out.status.success(),
                "run failed for {ex} on {backend}\n{}\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    let negatives = [
        ("contracts/examples/neg_clock_missing_cap.slime", "E0315"),
        ("contracts/examples/neg_fs_missing_cap.slime", "E0315"),
        ("contracts/examples/neg_net_missing_cap.slime", "E0315"),
        ("contracts/examples/neg_clock_fixed_now_ns.slime", "Clock.Fixed does not support Clock.now_ns"),
        ("contracts/examples/neg_fs_use_after_close.slime", "E0407"),
        ("contracts/examples/neg_db_double_commit.slime", "E0407"),
        ("contracts/examples/neg_db_unconsumed_tx.slime", "E_LINEAR_UNCONSUMED"),
        ("contracts/examples/neg_chan_send_borrow.slime", "E0425"),
    ];
    for (ex, expected) in negatives {
        let out = slime_cmd(&["check", ex]);
        assert!(
            !out.status.success(),
            "negative example unexpectedly passed: {ex}"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(expected),
            "expected `{expected}` in {ex}, got:\n{stderr}"
        );
    }

    // Unchecked fallible sends emit W0401 warnings.
    let warn = slime_cmd(&["check", "contracts/examples/neg_chan_unchecked_send.slime"]);
    let warn_err = String::from_utf8_lossy(&warn.stderr);
    assert!(
        warn_err.contains("W0401"),
        "expected W0401 warning on unchecked sends, got:\n{warn_err}"
    );

    // Wasm lowers parked recv_wait/send_wait onto cooperative heap-frame coroutines.
    let dir = std::env::temp_dir().join(format!("slime-v007-wasm-{}", std::process::id()));
    let _ = fs::create_dir_all(&dir);
    let wasm_ok = Command::new(env!("CARGO_BIN_EXE_slime"))
        .current_dir(repo_root())
        .args([
            "build",
            "contracts/examples/neg_chan_wasm_wait.slime",
            "--lib",
            "--target",
            "web",
            "--out",
        ])
        .arg(&dir)
        .output()
        .expect("build wasm recv_wait");
    assert!(
        wasm_ok.status.success(),
        "wasm failed to compile recv_wait:\n{}\n{}",
        String::from_utf8_lossy(&wasm_ok.stdout),
        String::from_utf8_lossy(&wasm_ok.stderr)
    );
    let wasm_path = fs::read_dir(&dir)
        .expect("read wasm out dir")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .find(|p| p.extension().and_then(|s| s.to_str()) == Some("wasm"))
        .expect("built .wasm artifact");
    let js = format!(
        "const fs=require('fs');WebAssembly.instantiate(fs.readFileSync({:?}),{{}}).then(({{instance}})=>{{const v=instance.exports.wait_once();if(v!==0){{console.error('got',v);process.exit(1);}}}}).catch(e=>{{console.error(e);process.exit(2);}});",
        wasm_path.display().to_string()
    );
    let node = Command::new("node").args(["-e", &js]).output().expect("run wasm wait_once");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        node.status.success(),
        "wasm wait_once failed in Node:\n{}\n{}",
        String::from_utf8_lossy(&node.stdout),
        String::from_utf8_lossy(&node.stderr)
    );
}

#[test]
fn chan_v007_wait_progress_and_non_scalar_payloads() {
    let dir = std::env::temp_dir().join(format!("slime-v007-wait-{}", std::process::id()));
    let _ = fs::create_dir_all(&dir);

    let write = |name: &str, src: &str| {
        let p = dir.join(name);
        fs::write(&p, src).expect("write test fixture");
        p
    };

    let starve = write(
        "starve.slime",
        r#"pub fn main() {
    let ch: Chan<u64> = Chan.bounded(1usize)
    let started = AtomicU64.new(0u64)
    let got = AtomicU64.new(0u64)
    tasks {
        spawn { let _ = started.fetch_add(1u64); match ch.recv_wait(18446744073709551615u64) { RecvWaitResult.Item(v) => { let _ = got.fetch_add(v) }, _ => { assert false } } }
        spawn { let _ = started.fetch_add(1u64); match ch.recv_wait(18446744073709551615u64) { RecvWaitResult.Item(v) => { let _ = got.fetch_add(v) }, _ => { assert false } } }
        spawn { let _ = started.fetch_add(1u64); match ch.recv_wait(18446744073709551615u64) { RecvWaitResult.Item(v) => { let _ = got.fetch_add(v) }, _ => { assert false } } }
        spawn { let _ = started.fetch_add(1u64); match ch.recv_wait(18446744073709551615u64) { RecvWaitResult.Item(v) => { let _ = got.fetch_add(v) }, _ => { assert false } } }
        spawn {
            while started.load() < 4u64 {}
            for i in 1u64..5u64 {
                match ch.send_wait(i, 18446744073709551615u64) {
                    SendWaitResult.Ok => (),
                    _ => { assert false }
                }
            }
        }
    }
    assert got.load() == 10u64
}"#,
    );

    let many_body: String = (0..16)
        .map(|_| "        spawn { match ch.recv_wait(18446744073709551615u64) { RecvWaitResult.Item(v) => { let _ = got.fetch_add(v) }, _ => { assert false } } }\n")
        .collect();
    let many = write(
        "many.slime",
        &format!(
            "pub fn main() {{\n    let ch: Chan<u64> = Chan.bounded(1usize)\n    let got = AtomicU64.new(0u64)\n    tasks {{\n{many_body}        spawn {{ for i in 1u64..17u64 {{ match ch.send_wait(i, 18446744073709551615u64) {{ SendWaitResult.Ok => (), _ => {{ assert false }} }} }} }}\n    }}\n    assert got.load() == 136u64\n}}\n"
        ),
    );
    let half_recv: String = (0..8)
        .map(|_| "        spawn { match ch.recv_wait(18446744073709551615u64) { RecvWaitResult.Item(v) => { let _ = got.fetch_add(v) }, _ => { assert false } } }\n")
        .collect();
    let sandwiched = write(
        "sandwiched.slime",
        &format!(
            "pub fn main() {{\n    let ch: Chan<u64> = Chan.rendezvous()\n    let got = AtomicU64.new(0u64)\n    tasks {{\n{half_recv}        spawn {{ for i in 1u64..17u64 {{ match ch.send_wait(i, 18446744073709551615u64) {{ SendWaitResult.Ok => (), _ => {{ assert false }} }} }} }}\n{half_recv}    }}\n    assert got.load() == 136u64\n}}\n"
        ),
    );
    let nested = write(
        "nested.slime",
        r#"pub fn main() {
    let ch: Chan<u64> = Chan.bounded(1usize)
    let ok = AtomicU64.new(0u64)
    tasks {
        spawn {
            let inner: Chan<u64> = Chan.rendezvous()
            tasks {
                spawn { match inner.recv_wait(18446744073709551615u64) { RecvWaitResult.Item(v) => { let _ = ok.fetch_add(v) }, _ => { assert false } } }
                spawn { match inner.send_wait(42u64, 18446744073709551615u64) { SendWaitResult.Ok => (), _ => { assert false } } }
            }
        }
        spawn { match ch.recv_wait(18446744073709551615u64) { RecvWaitResult.Item(_) => (), _ => { assert false } } }
        spawn { match ch.send_wait(1u64, 18446744073709551615u64) { SendWaitResult.Ok => (), _ => { assert false } } }
    }
    assert ok.load() == 42u64
}"#,
    );
    let types = write(
        "types.slime",
        r#"@copy
struct Pair { a: i64, b: i64 }
pub fn main() {
    let cp: Chan<Pair> = Chan.bounded(1usize)
    match cp.try_send_owned(Pair { a: 7i64, b: 9i64 }) { SendOwnedResult.Ok => (), _ => { assert false } }
    match cp.try_send_owned(Pair { a: 1i64, b: 2i64 }) { SendOwnedResult.Full(p) => { assert p.a == 1i64 && p.b == 2i64 }, _ => { assert false } }
    match cp.recv_state() { RecvState.Item(p) => { assert p.a == 7i64 && p.b == 9i64 }, _ => { assert false } }
    match cp.recv_state() { RecvState.Empty => (), _ => { assert false } }
    cp.close()
    match cp.recv_state() { RecvState.Closed => (), _ => { assert false } }

    let cs: Chan<String> = Chan.bounded(1usize)
    match cs.try_send_owned(String.from("hello")) { SendOwnedResult.Ok => (), _ => { assert false } }
    match cs.try_send_owned(String.from("overflow")) { SendOwnedResult.Full(s) => { assert s == "overflow" }, _ => { assert false } }
    match cs.recv_state() { RecvState.Item(s) => { assert s == "hello" }, _ => { assert false } }
    assert cs.send(String.from("v06"))
    match cs.recv() { Some(s) => { assert s == "v06" }, None => { assert false } }
    cs.close()
    match cs.try_send_owned(String.from("closed")) { SendOwnedResult.Closed(s) => { assert s == "closed" }, _ => { assert false } }
    match cs.recv_state() { RecvState.Closed => (), _ => { assert false } }
}"#,
    );
    let str_wait = write(
        "str_wait.slime",
        r#"pub fn main() {
    let cs: Chan<String> = Chan.bounded(1usize)
    match cs.send_wait(String.from("alpha"), 18446744073709551615u64) { SendWaitResult.Ok => (), _ => { assert false } }
    match cs.send_wait(String.from("beta"), 0u64) { SendWaitResult.TimedOut(s) => { assert s == "beta" }, _ => { assert false } }
    match cs.recv_wait(18446744073709551615u64) { RecvWaitResult.Item(s) => { assert s == "alpha" }, _ => { assert false } }
    match cs.recv_wait(0u64) { RecvWaitResult.TimedOut => (), _ => { assert false } }
    cs.close()
    match cs.send_wait(String.from("gamma"), 18446744073709551615u64) { SendWaitResult.Closed(s) => { assert s == "gamma" }, _ => { assert false } }
    match cs.recv_wait(18446744073709551615u64) { RecvWaitResult.Closed => (), _ => { assert false } }
}"#,
    );
    let cancel = write(
        "cancel.slime",
        r#"pub fn main() {
    let ch: Chan<u64> = Chan.bounded(1usize)
    let started = AtomicU64.new(0u64)
    tasks {
        spawn { let _ = started.fetch_add(1u64); match ch.recv_wait(18446744073709551615u64) { RecvWaitResult.Cancelled => (), _ => { assert false } } }
        spawn { let _ = started.fetch_add(1u64); match ch.recv_wait(18446744073709551615u64) { RecvWaitResult.Cancelled => (), _ => { assert false } } }
        spawn { let _ = started.fetch_add(1u64); match ch.recv_wait(18446744073709551615u64) { RecvWaitResult.Cancelled => (), _ => { assert false } } }
        spawn { let _ = started.fetch_add(1u64); match ch.recv_wait(18446744073709551615u64) { RecvWaitResult.Cancelled => (), _ => { assert false } } }
        spawn {
            while started.load() < 4u64 {}
            assert false
        }
    }
}"#,
    );

    for (path, backends) in [
        (&starve, &["vm", "jit", "native"][..]),
        (&many, &["vm", "jit", "native"][..]),
        (&sandwiched, &["vm", "jit", "native"][..]),
        (&nested, &["vm", "jit", "native"][..]),
        (&types, &["vm", "jit", "native"][..]),
        (&str_wait, &["vm", "jit", "native"][..]),
    ] {
        let p = path.to_str().expect("utf8 path");
        for backend in backends {
            let out = slime_cmd(&["run", p, "--no-record", "--backend", backend]);
            assert!(
                out.status.success(),
                "failed {p} on {backend}\n{}\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    let buf_refill = write(
        "buf_refill.slime",
        r#"pub fn main() {
    let ch: Chan<u64> = Chan.bounded(1usize)
    let got = AtomicU64.new(0u64)
    tasks {
        spawn {
            for _ in 0u64..50u64 {
                match ch.recv_wait(18446744073709551615u64) {
                    RecvWaitResult.Item(v) => { let _ = got.fetch_add(v) },
                    _ => { assert false }
                }
            }
        }
        spawn {
            for _ in 0u64..50u64 {
                match ch.recv_wait(18446744073709551615u64) {
                    RecvWaitResult.Item(v) => { let _ = got.fetch_add(v) },
                    _ => { assert false }
                }
            }
        }
        spawn {
            for i in 1u64..51u64 {
                match ch.send_wait(i, 18446744073709551615u64) {
                    SendWaitResult.Ok => (),
                    _ => { assert false }
                }
            }
        }
        spawn {
            for i in 51u64..101u64 {
                match ch.send_wait(i, 18446744073709551615u64) {
                    SendWaitResult.Ok => (),
                    _ => { assert false }
                }
            }
        }
    }
    assert got.load() == 5050u64
}"#,
    );

    let cp = cancel.to_str().expect("utf8 path");
    for backend in ["vm", "jit", "native"] {
        let out = slime_cmd(&["run", cp, "--no-record", "--backend", backend]);
        assert!(!out.status.success(), "cancel test unexpectedly succeeded on {backend}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("Panic") || err.contains("code 5"), "unexpected cancel trap on {backend}: {err}");
    }

    let bp = buf_refill.to_str().expect("utf8 path");
    for trial in 0..10 {
        for backend in ["vm", "jit", "native"] {
            let out = slime_cmd(&["run", bp, "--no-record", "--backend", backend]);
            assert!(
                out.status.success(),
                "buf_refill trial {trial} failed on {backend}\n{}\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    let _ = fs::remove_dir_all(&dir);
}
