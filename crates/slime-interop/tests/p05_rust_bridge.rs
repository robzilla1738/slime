//! Comprehensive tests for P05 `rust_emit` and `rust_bind`.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::AtomicUsize;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

use slime_interop::{
    bind_rust_crate_from_json, emit_rust_cartridge, AbiField, AbiFunc, AbiParam, AbiStruct,
    AbiType, ExportModule, OpaqueHandle, Passing, RustBindOptions, RustEmitOptions, TargetAbi,
    R_BIND_C_VARIADIC, R_BIND_DECL_MACRO, R_BIND_GAT, R_BIND_GENERIC_FN, R_BIND_I128,
    R_BIND_PROC_MACRO, R_BIND_RAW_PTR, R_BIND_UNSAFE_ITEM,
};

struct TmpDir(PathBuf);

impl TmpDir {
    fn new(label: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "slime_p05_bridge_{label}_{}_{nanos}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir tmp");
        Self(dir)
    }
}

impl Drop for TmpDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn rustc() -> String {
    std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_owned())
}

fn nightly_rustdoc() -> Option<String> {
    if let Ok(p) = std::env::var("RUSTDOC_NIGHTLY") {
        if PathBuf::from(&p).is_file() {
            return Some(p);
        }
    }
    let list = Command::new("rustup")
        .env("RUSTUP_AUTO_INSTALL", "0")
        .args(["toolchain", "list"])
        .output()
        .ok()?;
    if !list.status.success()
        || !String::from_utf8_lossy(&list.stdout).lines().any(|l| {
            l.split_whitespace()
                .next()
                .is_some_and(|t| t == "nightly" || t.starts_with("nightly-"))
        })
    {
        return None;
    }
    let out = Command::new("rustup")
        .env("RUSTUP_AUTO_INSTALL", "0")
        .args(["which", "--toolchain", "nightly", "rustdoc"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let p = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if !PathBuf::from(&p).is_file() {
        return None;
    }
    let ok_rustdoc = Command::new("rustdoc")
        .env("RUSTUP_AUTO_INSTALL", "0")
        .args(["+nightly", "--version"])
        .output()
        .is_ok_and(|o| o.status.success());
    let ok_cargo = Command::new("cargo")
        .env("RUSTUP_AUTO_INSTALL", "0")
        .args(["+nightly", "--version"])
        .output()
        .is_ok_and(|o| o.status.success());
    (ok_rustdoc && ok_cargo).then_some(p)
}

#[test]
fn emitted_bridge_runtime_executes_async_future_cancel_backpressure_and_panic_containment() {
    let mut m = ExportModule::new("p05_exec_bridge");
    m.add_function(AbiFunc {
        name: "work".to_owned(),
        export_symbol: "p05_exec_work".to_owned(),
        params: vec![
            AbiParam {
                name: "raw".to_owned(),
                ty: AbiType::Slice { elem: Box::new(AbiType::U8), mutable: false },
            },
            AbiParam {
                name: "flags".to_owned(),
                ty: AbiType::Slice { elem: Box::new(AbiType::Bool), mutable: false },
            },
            AbiParam {
                name: "cb".to_owned(),
                ty: AbiType::Callback {
                    params: vec![AbiType::I32],
                    ret: Box::new(AbiType::Void),
                    thread_safe: true,
                    reentrant: false,
                },
            },
            AbiParam {
                name: "done".to_owned(),
                ty: AbiType::AsyncCompletion { result: Box::new(AbiType::U64) },
            },
        ],
        ret: AbiType::Void,
        no_alloc: false,
        doc: None,
    });
    let files = emit_rust_cartridge(&m, &RustEmitOptions::default(), |_, _| Passing::Value, |_| None)
        .expect("emit cartridge");
    assert!(
        files.lib_rs.contains("(\"work\", \"raw\", \"zero_copy_borrow\")"),
        "expected zero-copy disclosure for &[u8]:\n{}",
        files.lib_rs
    );
    assert!(
        files.lib_rs.contains("(\"work\", \"flags\", \"converting_copy\")"),
        "expected converting-copy disclosure for &[bool]:\n{}",
        files.lib_rs
    );

    let tmp = TmpDir::new("bridge_exec");
    // Provide a trivial C archive stub for `p05_exec_work` so we can link and execute the full crate.
    let c_stub = tmp.0.join("stub.c");
    fs::write(
        &c_stub,
        "#include <stdint.h>\nvoid p05_exec_work(const void* a, const void* b, const void* c, const void* d) {(void)a;(void)b;(void)c;(void)d;}\n",
    )
    .expect("write stub.c");
    let obj = tmp.0.join("stub.o");
    let lib = tmp.0.join("libp05_exec_bridge.a");
    let st = Command::new("cc")
        .args(["-c"])
        .arg(&c_stub)
        .arg("-o")
        .arg(&obj)
        .status()
        .expect("cc stub");
    assert!(st.success(), "cc failed");
    let st = Command::new("ar")
        .args(["rcs"])
        .arg(&lib)
        .arg(&obj)
        .status()
        .expect("ar stub");
    assert!(st.success(), "ar failed");

    let crate_dir = tmp.0.join("cartridge");
    fs::create_dir_all(crate_dir.join("src")).expect("mkdir crate");
    fs::write(crate_dir.join("Cargo.toml"), &files.cargo_toml).expect("write Cargo.toml");
    fs::write(crate_dir.join("build.rs"), &files.build_rs).expect("write build.rs");
    fs::write(crate_dir.join("src/lib.rs"), &files.lib_rs).expect("write src/lib.rs");
    fs::copy(&lib, crate_dir.join("libp05_exec_bridge.a")).expect("copy archive");

    // 1. Run `cargo test` inside the generated crate itself (exercises embedded ABI self-tests).
    let out = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned()))
        .args(["test", "--offline", "--manifest-path"])
        .arg(crate_dir.join("Cargo.toml"))
        .output()
        .expect("cargo test generated crate");
    assert!(
        out.status.success(),
        "cargo test failed:\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    // 2. Compile & execute a `#![forbid(unsafe_code)]` consumer exercising async Future,
    //    cancellation, queue backpressure, and panic containment on BoundedScheduler.
    let consumer = tmp.0.join("consumer");
    fs::create_dir_all(consumer.join("src")).expect("mkdir consumer");
    fs::write(
        consumer.join("Cargo.toml"),
        format!(
            "[package]\nname = \"p05_consumer\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\np05_exec_bridge = {{ path = \"{}\" }}\n",
            crate_dir.display().to_string().replace('\\', "/")
        ),
    )
    .expect("write consumer Cargo.toml");
    fs::write(
        consumer.join("src/main.rs"),
        r#"#![forbid(unsafe_code)]
use p05_exec_bridge::{BoundedScheduler, CancelToken, CompletionError, check_abi_compatibility, ABI_DIGEST, ABI_PTR_BYTES, ABI_VERSION};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};
use std::task::{Context, Poll, Wake, Waker};
use std::thread;
use std::time::{Duration, Instant};

struct CountWaker(AtomicUsize);
impl Wake for CountWaker {
    fn wake(self: Arc<Self>) { self.0.fetch_add(1, Ordering::AcqRel); }
}

fn main() {
    assert_eq!(check_abi_compatibility(ABI_VERSION, ABI_DIGEST, ABI_PTR_BYTES), Ok(()));
    assert!(check_abi_compatibility(ABI_VERSION, ABI_DIGEST ^ 1, ABI_PTR_BYTES).is_err());

    let mut sched = BoundedScheduler::new(1, 2).expect("scheduler");
    let gate = Arc::new(Barrier::new(2));
    let gate_w = Arc::clone(&gate);
    let started = Arc::new(AtomicBool::new(false));
    let started_w = Arc::clone(&started);

    // Async caller submits work held behind a barrier.
    let h = sched.try_submit(CancelToken::new(), move |_| {
        started_w.store(true, Ordering::Release);
        gate_w.wait();
        Ok(42u64)
    }).expect("submit 1");

    // Polling Future must return Pending immediately without blocking executor!
    let waker_state = Arc::new(CountWaker(AtomicUsize::new(0)));
    let waker = Waker::from(Arc::clone(&waker_state));
    let mut cx = Context::from_waker(&waker);
    let mut fut = h.future();
    let t0 = Instant::now();
    assert!(matches!(Pin::new(&mut fut).poll(&mut cx), Poll::Pending));
    assert!(t0.elapsed() < Duration::from_millis(50), "poll blocked host executor!");

    // Wait for worker to pick up job 1, then fill queue (cap=2) and prove backpressure!
    while !started.load(Ordering::Acquire) { thread::yield_now(); }
    let c_pre = CancelToken::new();
    c_pre.cancel();
    assert_eq!(sched.try_submit::<u64, _>(c_pre, |_| Ok(1)).err(), Some(CompletionError::Cancelled));

    let j2 = sched.try_submit(CancelToken::new(), |_| Ok(2u64)).expect("queue 1");
    let cancel3 = CancelToken::new();
    let j3 = sched.try_submit(cancel3.clone(), |_| Ok(3u64)).expect("queue 2");
    assert_eq!(sched.try_submit::<u64, _>(CancelToken::new(), |_| Ok(4)).err(), Some(CompletionError::QueueFull));
    // Cancel queued job 3 before worker reaches it.
    cancel3.cancel();

    // Release job 1 and verify async waker fired!
    gate.wait();
    let deadline = Instant::now() + Duration::from_secs(2);
    let res1 = loop {
        match Pin::new(&mut fut).poll(&mut cx) {
            Poll::Ready(r) => break r,
            Poll::Pending => {
                assert!(Instant::now() < deadline, "future timed out");
                thread::yield_now();
            }
        }
    };
    assert_eq!(res1, Ok(42));
    // Waker runs outside the mutex lock to prevent reentrant deadlock; allow it to complete.
    let wake_deadline = Instant::now() + Duration::from_secs(1);
    while waker_state.0.load(Ordering::Acquire) == 0 {
        assert!(Instant::now() < wake_deadline, "waker must be notified");
        thread::yield_now();
    }
    assert_eq!(j2.wait_timeout(Duration::from_secs(2)), Some(Ok(2)));
    assert_eq!(j3.wait_timeout(Duration::from_secs(2)), Some(Err(CompletionError::Cancelled)));

    // Panic containment inside worker must surface as CompletionError::Panic, never aborting.
    let jp = sched.try_submit::<u64, _>(CancelToken::new(), |_| panic!("boom inside callback")).expect("submit panic");
    match jp.wait_timeout(Duration::from_secs(2)) {
        Some(Err(CompletionError::Panic(msg))) => assert!(msg.contains("boom"), "{msg}"),
        other => panic!("expected Panic error, got {other:?}"),
    }

    // Ordinary OS thread calling callback via BoundedScheduler can cancel/timeout cleanly.
    let t_gate = Arc::new(Barrier::new(2));
    let t_gate2 = Arc::clone(&t_gate);
    let h_thr = sched.try_submit(CancelToken::new(), move |_| { t_gate2.wait(); Ok(99u64) }).expect("submit thread");
    assert_eq!(h_thr.wait_timeout(Duration::from_millis(5)), None);
    t_gate.wait();
    assert_eq!(h_thr.wait_timeout(Duration::from_secs(2)), Some(Ok(99)));

    sched.shutdown();
    assert_eq!(sched.try_submit::<u64, _>(CancelToken::new(), |_| Ok(0)).err(), Some(CompletionError::Shutdown));
    println!("P05_BRIDGE_EXEC_OK");
}
"#,
    )
    .expect("write consumer main.rs");

    let run = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned()))
        .args(["run", "--offline", "--quiet", "--manifest-path"])
        .arg(consumer.join("Cargo.toml"))
        .output()
        .expect("run consumer");
    assert!(
        run.status.success() && String::from_utf8_lossy(&run.stdout).contains("P05_BRIDGE_EXEC_OK"),
        "consumer failed:\n{}\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    // Keep unused imports check clean.
    let _ = (AtomicUsize::new(0), Arc::new(0), Duration::ZERO, Instant::now(), Poll::Pending::<()>, Waker::noop(), Context::from_waker(Waker::noop()));
}

#[test]
fn rust_emit_supports_str_structs_handles_in_result_and_keyword_params() {
    let bad_m = ExportModule::new("123-bad-mod");
    assert!(emit_rust_cartridge(&bad_m, &RustEmitOptions::default(), |_, _| Passing::Value, |_| None).is_err());

    let mut m = ExportModule::new("edge_mod");
    let h = m.add_handle(OpaqueHandle {
        name: "Ctx".to_owned(),
        destroy_symbol: "ctx_drop".to_owned(),
        doc: None,
    });
    let tok = m.add_struct(AbiStruct {
        name: "Tok".to_owned(),
        fields: vec![
            AbiField { name: "text".to_owned(), ty: AbiType::Str, doc: None },
            AbiField { name: "self".to_owned(), ty: AbiType::I32, doc: None },
        ],
        doc: None,
    });
    m.add_function(AbiFunc {
        name: "scan".to_owned(),
        export_symbol: "m_scan".to_owned(),
        params: vec![AbiParam { name: "input".to_owned(), ty: AbiType::Str }],
        ret: AbiType::Struct(tok),
        no_alloc: true,
        doc: None,
    });
    m.add_function(AbiFunc {
        name: "open".to_owned(),
        export_symbol: "m_open".to_owned(),
        params: vec![],
        ret: AbiType::Result { ok: Box::new(AbiType::Handle(h)), err: Box::new(AbiType::I32) },
        no_alloc: false,
        doc: None,
    });
    m.add_function(AbiFunc {
        name: "close_res".to_owned(),
        export_symbol: "m_close_res".to_owned(),
        params: vec![AbiParam {
            name: "maybe".to_owned(),
            ty: AbiType::Option(Box::new(AbiType::Handle(h))),
        }],
        ret: AbiType::Void,
        no_alloc: false,
        doc: None,
    });
    let files = emit_rust_cartridge(&m, &RustEmitOptions { target: TargetAbi::NATIVE64, ..Default::default() }, |_, _| Passing::Value, |_| Some((16, 8)))
        .expect("emit cartridge");
    assert!(files.cargo_toml.contains("name = \"edge_mod\""), "{}", files.cargo_toml);
    let tmp = TmpDir::new("edge_types");
    let rs = tmp.0.join("lib.rs");
    fs::write(&rs, &files.lib_rs).expect("write lib.rs");
    let out = Command::new(rustc())
        .args(["--edition=2021", "--crate-type=lib", "--crate-name=edge_mod", "-o"])
        .arg(tmp.0.join("libedge_mod.rlib"))
        .arg(&rs)
        .output()
        .expect("rustc");
    assert!(
        out.status.success(),
        "rustc failed:\n{}\n---\n{}",
        String::from_utf8_lossy(&out.stderr),
        files.lib_rs
    );
}

#[test]
fn rust_bind_wraps_real_rustdoc_json_and_diagnoses_every_unsupported_feature() {
    let Some(rustdoc) = nightly_rustdoc() else {
        eprintln!("SKIP: nightly rustdoc not installed");
        return;
    };
    let tmp = TmpDir::new("rust_bind_real");
    let src = tmp.0.join("lib.rs");
    fs::write(
        &src,
        r#"
#![allow(dead_code)]

pub mod reex {
    pub fn sum_i32(xs: &[i32]) -> i32 { xs.iter().sum() }
}
pub use reex::sum_i32;

pub fn greet_len(s: &str) -> usize { s.len() }
pub fn add_pair(a: i32, b: i32) -> i32 { a + b }
pub fn may_panic(flag: bool) -> i32 { if flag { panic!("kaboom"); } 7 }
pub async fn compute_async(x: i32) -> i32 { x * 3 }

pub struct Point { pub x: f64, pub y: f64 }

pub struct Counter { val: i64 }
impl Counter {
    pub fn new(v: i64) -> Self { Self { val: v } }
    pub fn get(&self) -> i64 { self.val }
    pub fn add(&mut self, n: i64) { self.val += n; }
}
impl Iterator for Counter {
    type Item = i64;
    fn next(&mut self) -> Option<Self::Item> {
        let v = self.val;
        self.val += 1;
        Some(v)
    }
}

pub enum Color { Red, Green, Blue }
pub trait Score { fn score(&self) -> f64; }
pub trait BadGat { type Item<'a>; }
pub fn generic_fn<T>(x: T) -> T { x }
pub unsafe fn dangerous(p: *const u8) -> u8 { *p }
pub fn big_int(x: i128) -> i128 { x }
pub unsafe extern "C" fn variadic_fn(_n: i32, _: ...) {}
#[macro_export]
macro_rules! sample_mac { () => { 1 }; }
"#,
    )
    .expect("write sample crate");

    let st = Command::new(&rustdoc)
        .args(["--edition=2021", "--crate-type=lib", "--crate-name=sample_dep"])
        .arg(&src)
        .args(["-Z", "unstable-options", "--output-format", "json", "-o"])
        .arg(&tmp.0)
        .status()
        .expect("run nightly rustdoc");
    assert!(st.success(), "nightly rustdoc failed");

    let json = fs::read_to_string(tmp.0.join("sample_dep.json")).expect("read rustdoc JSON");
    let bound = bind_rust_crate_from_json(&json, &RustBindOptions::default())
        .expect("bind_rust_crate_from_json");
    let r = &bound.report;
    assert_eq!(r.crate_name, "sample_dep");
    assert!(r.wrapped_functions >= 4, "{}", r.to_human());
    assert!(r.wrapped_methods >= 3, "expected real Counter::new/get/add methods:\n{}", r.to_human());
    assert!(r.wrapped_value_structs >= 1, "{}", r.to_human());
    assert!(r.wrapped_handles >= 1, "{}", r.to_human());
    assert!(r.wrapped_enums >= 1, "{}", r.to_human());
    assert_eq!(r.wrapped_traits, 1, "object-safe trait `Score` must emit a real vtable bridge:\n{}", r.to_human());
    assert!(r.wrapped_iterators >= 1, "{}", r.to_human());
    assert!(r.wrapped_async_fns >= 1, "{}", r.to_human());
    assert!(!bound.slime_lib.contains("// requires manual C trampoline"), "{}", bound.slime_lib);
    assert!(!bound.slime_lib.contains("// Trait contract"), "{}", bound.slime_lib);
    assert!(bound.slime_toml.contains("trusted = true"));
    assert!(bound.audit_json.contains("\"trusted_packages\""));
    assert!(bound.shim_lib_rs.contains("catch_unwind"));
    assert!(bound.shim_lib_rs.contains("SlimeCancelToken"));
    assert!(bound.shim_lib_rs.contains("spawn_async_task"));
    assert!(!bound.shim_lib_rs.contains("wait_timeout"), "async executor must not block threads with wait_timeout");
    assert!(bound.shim_lib_rs.contains("slime_sample_dep_sum_i32"));
    assert!(bound.shim_lib_rs.contains("slime_sample_dep_counter_new"));
    assert!(bound.shim_lib_rs.contains("slime_sample_dep_counter_get"));
    assert!(bound.shim_lib_rs.contains("slime_sample_dep_counter_add"));
    assert!(bound.shim_lib_rs.contains("slime_sample_dep_counter_next_batch"));
    assert!(bound.shim_lib_rs.contains("slime_sample_dep_score_bridge_new"));
    assert!(bound.shim_lib_rs.contains("slime_sample_dep_score_bridge_drop"));
    assert!(bound.shim_lib_rs.contains("slime_sample_dep_score_invoke_score"));
    assert!(bound.shim_lib_rs.contains("slime_sample_dep_compute_async_start"));
    for line in bound.slime_lib.lines() {
        if let Some(rest) = line.trim().strip_prefix("extern \"c\" fn ") {
            let sym = rest.split('(').next().unwrap_or("");
            assert!(
                bound.shim_lib_rs.contains(&format!("#[no_mangle] pub extern \"C\" fn {sym}(")),
                "lib.slime declares `{sym}` missing from shim_lib_rs"
            );
        }
    }

    // Verify exact diagnostic codes for every unsupported feature!
    for code in [
        R_BIND_GAT,
        R_BIND_GENERIC_FN,
        R_BIND_UNSAFE_ITEM,
        R_BIND_I128,
        R_BIND_DECL_MACRO,
    ] {
        assert!(
            r.missing_capabilities.contains_key(code),
            "missing diagnostic {code} in:\n{}",
            r.to_human()
        );
    }

    // Opting into allow_unsafe exposes raw-pointer / c-variadic diagnostics cleanly.
    let unsafe_bound = bind_rust_crate_from_json(
        &json,
        &RustBindOptions { allow_unsafe: true, ..Default::default() },
    )
    .expect("bind with allow_unsafe");
    assert!(
        unsafe_bound.report.missing_capabilities.contains_key(R_BIND_RAW_PTR)
            || unsafe_bound.report.missing_capabilities.contains_key(R_BIND_C_VARIADIC),
        "expected raw ptr or variadic diagnostic:\n{}",
        unsafe_bound.report.to_human()
    );

    // Compile the generated Rust shim against the actual `sample_dep` rlib!
    let rustc_bin = rustc();
    let rlib = tmp.0.join("libsample_dep.rlib");
    let st = Command::new(&rustc_bin)
        .args(["--edition=2021", "--crate-type=lib", "--crate-name=sample_dep", "-o"])
        .arg(&rlib)
        .arg(&src)
        .status()
        .expect("compile sample_dep");
    assert!(st.success(), "rustc sample_dep failed");
    let shim_rs = tmp.0.join("shim.rs");
    fs::write(&shim_rs, &bound.shim_lib_rs).expect("write shim.rs");
    let shim_out = Command::new(&rustc_bin)
        .args(["--edition=2021", "--crate-type=staticlib", "--crate-name=sample_dep_slime_shim", "--extern"])
        .arg(format!("sample_dep={}", rlib.display()))
        .arg("-o")
        .arg(tmp.0.join("libsample_dep_slime_shim.a"))
        .arg(&shim_rs)
        .output()
        .expect("compile generated shim");
    assert!(
        shim_out.status.success(),
        "generated shim failed rustc:\n{}\n---SHIM---\n{}",
        String::from_utf8_lossy(&shim_out.stderr),
        bound.shim_lib_rs
    );

    // Check proc-macro diagnostics path with minimal valid synthetic JSON.
    let pm_json = r#"{
        "format_version": 61,
        "root": 0,
        "crate_version": "1.0.0",
        "index": {
            "0": { "name": "pm_only", "visibility": "public", "inner": { "module": { "items": [1] } } },
            "1": { "name": "derive_foo", "visibility": "public", "inner": { "proc_macro": {} } }
        },
        "paths": {}
    }"#;
    let pm = bind_rust_crate_from_json(pm_json, &RustBindOptions::default()).expect("bind pm");
    assert_eq!(pm.report.status, "diagnostics_only");
    assert!(pm.report.missing_capabilities.contains_key(R_BIND_PROC_MACRO));
    assert!(bind_rust_crate_from_json("{} trailing", &RustBindOptions::default()).is_err());
}

#[test]
fn round2_regressions_rust_emit_defects_1_through_9() {
    use slime_interop::AbiEnumVariant;

    let rustc_bin = rustc();
    let check_compiles_strict = |label: &str, name: &str, src: &str| {
        let tmp = TmpDir::new(label);
        let rs = tmp.0.join("lib.rs");
        fs::write(&rs, src).expect("write lib.rs");
        let out = Command::new(&rustc_bin)
            .args([
                "--edition=2021",
                "--crate-type=lib",
                "--crate-name",
                name,
                "-D",
                "warnings",
                "-o",
            ])
            .arg(tmp.0.join(format!("lib{name}.rlib")))
            .arg(&rs)
            .output()
            .expect("rustc");
        assert!(
            out.status.success(),
            "{label} failed rustc -D warnings:\n{}\n---SRC---\n{src}",
            String::from_utf8_lossy(&out.stderr)
        );
    };

    // Defect #1: nested non-direct slice returns Err instead of silently dropping elements.
    let mut m1 = ExportModule::new("nested_bool");
    let batch = m1.add_struct(AbiStruct {
        name: "BoolBatch".to_owned(),
        fields: vec![AbiField {
            name: "flags".to_owned(),
            ty: AbiType::Slice { elem: Box::new(AbiType::Bool), mutable: false },
            doc: None,
        }],
        doc: None,
    });
    m1.add_function(AbiFunc {
        name: "take".to_owned(),
        export_symbol: "nb_take".to_owned(),
        params: vec![AbiParam { name: "b".to_owned(), ty: AbiType::Struct(batch) }],
        ret: AbiType::Void,
        no_alloc: false,
        doc: None,
    });
    assert!(
        emit_rust_cartridge(&m1, &RustEmitOptions::default(), |_, _| Passing::Value, |_| None).is_err(),
        "nested non-direct slice in struct must return Err"
    );

    // Defect #2: mutable slice inside struct uses as_mut_ptr (no `.as_ptr() as *mut _`).
    let mut m2 = ExportModule::new("mut_slice_struct");
    let mb = m2.add_struct(AbiStruct {
        name: "MutBuf".to_owned(),
        fields: vec![AbiField {
            name: "buf".to_owned(),
            ty: AbiType::Slice { elem: Box::new(AbiType::U8), mutable: true },
            doc: None,
        }],
        doc: None,
    });
    m2.add_function(AbiFunc {
        name: "fill".to_owned(),
        export_symbol: "ms_fill".to_owned(),
        params: vec![AbiParam { name: "b".to_owned(), ty: AbiType::Struct(mb) }],
        ret: AbiType::Void,
        no_alloc: false,
        doc: None,
    });
    let f2 = emit_rust_cartridge(&m2, &RustEmitOptions::default(), |_, _| Passing::Value, |_| None)
        .expect("emit mut_slice_struct");
    assert!(!f2.lib_rs.contains(".as_ptr() as *mut _"), "{}", f2.lib_rs);
    check_compiles_strict("r2_d2", "mut_slice_struct", &f2.lib_rs);

    // Defect #3: Array<Handle, 2> compiles cleanly.
    let mut m3 = ExportModule::new("arr_handle");
    let h = m3.add_handle(OpaqueHandle {
        name: "Tok".to_owned(),
        destroy_symbol: "tok_drop".to_owned(),
        doc: None,
    });
    m3.add_function(AbiFunc {
        name: "consume_pair".to_owned(),
        export_symbol: "ah_consume".to_owned(),
        params: vec![AbiParam {
            name: "pair".to_owned(),
            ty: AbiType::Array(Box::new(AbiType::Handle(h)), 2),
        }],
        ret: AbiType::Void,
        no_alloc: false,
        doc: None,
    });
    let f3 = emit_rust_cartridge(&m3, &RustEmitOptions::default(), |_, _| Passing::Value, |_| Some((16, 8)))
        .expect("emit arr_handle");
    check_compiles_strict("r2_d3", "arr_handle", &f3.lib_rs);

    // Defect #4 & #5: Rust 2021 keywords + shadow-prone param names compile under -D warnings.
    let mut m4 = ExportModule::new("kw_shadow");
    let hk = m4.add_handle(OpaqueHandle {
        name: "World".to_owned(),
        destroy_symbol: "world_drop".to_owned(),
        doc: None,
    });
    let params: Vec<AbiParam> = [
        "abstract", "become", "box", "final", "macro", "override", "priv", "typeof", "unsized",
        "yield", "_out", "_ret", "slime_out",
    ]
    .iter()
    .map(|n| AbiParam { name: (*n).to_owned(), ty: AbiType::I32 })
    .collect();
    m4.add_function(AbiFunc {
        name: "make".to_owned(),
        export_symbol: "kw_make".to_owned(),
        params,
        ret: AbiType::Handle(hk),
        no_alloc: false,
        doc: None,
    });
    let f4 = emit_rust_cartridge(&m4, &RustEmitOptions::default(), |_, _| Passing::Value, |_| Some((16, 8)))
        .expect("emit kw_shadow");
    check_compiles_strict("r2_d45", "kw_shadow", &f4.lib_rs);

    // Defect #6: opaque handles must be !Send and !Sync.
    assert!(f4.lib_rs.contains("PhantomData<*mut ()>"), "{}", f4.lib_rs);
    let send_chk = format!(
        "{}\nfn _chk() {{ fn s<T: Send>() {{}} s::<World>(); }}",
        f4.lib_rs
    );
    let tmp6 = TmpDir::new("r2_d6_notsend");
    let rs6 = tmp6.0.join("lib.rs");
    fs::write(&rs6, send_chk).expect("write");
    let out6 = Command::new(&rustc_bin)
        .args(["--edition=2021", "--crate-type=lib", "--crate-name=kw_shadow", "-o"])
        .arg(tmp6.0.join("libkw_shadow.rlib"))
        .arg(&rs6)
        .output()
        .expect("rustc send check");
    assert!(!out6.status.success(), "opaque handle World must NOT implement Send!");

    // Defect #7 & #9: OwnedBuffer + Callback(Str) + payload enum compiles under -D warnings,
    // has safe RAII OwnedBuffer::try_free/Drop, and layout asserts on SlimeStr/SlimeOwnedBuffer.
    let mut m7 = ExportModule::new("owned_cb");
    let ev = m7.add_enum(slime_interop::AbiEnum {
        name: "Ev".to_owned(),
        variants: vec![
            AbiEnumVariant { name: "Empty".to_owned(), tag: 0, payload: None },
            AbiEnumVariant { name: "Val".to_owned(), tag: 1, payload: Some(AbiType::I64) },
        ],
        doc: None,
    });
    m7.add_function(AbiFunc {
        name: "get_buf".to_owned(),
        export_symbol: "oc_buf".to_owned(),
        params: vec![AbiParam {
            name: "cb".to_owned(),
            ty: AbiType::Callback {
                params: vec![AbiType::Str],
                ret: Box::new(AbiType::Void),
                thread_safe: true,
                reentrant: false,
            },
        }],
        ret: AbiType::OwnedBuffer,
        no_alloc: false,
        doc: None,
    });
    m7.add_function(AbiFunc {
        name: "take_ev".to_owned(),
        export_symbol: "oc_ev".to_owned(),
        params: vec![AbiParam { name: "e".to_owned(), ty: AbiType::Enum(ev) }],
        ret: AbiType::Void,
        no_alloc: false,
        doc: None,
    });
    let f7 = emit_rust_cartridge(&m7, &RustEmitOptions::default(), |_, _| Passing::Value, |_| None)
        .expect("emit owned_cb");
    assert!(f7.lib_rs.contains("pub struct OwnedBuffer"), "{}", f7.lib_rs);
    assert!(f7.lib_rs.contains("offset_of!(SlimeOwnedBuffer, provenance)"), "{}", f7.lib_rs);
    assert!(f7.lib_rs.contains("size_of::<SlimeStr>()"), "{}", f7.lib_rs);
    assert!(f7.lib_rs.contains("pub unsafe fn from_raw"), "OwnedBuffer::from_raw must be unsafe:\n{}", f7.lib_rs);
    check_compiles_strict("r2_d79", "owned_cb", &f7.lib_rs);

    // Ensure `#![forbid(unsafe_code)]` caller cannot call `OwnedBuffer::from_raw`.
    let tmp_forbid = TmpDir::new("r3_owned_forbid_unsafe");
    let forbid_src = format!(
        "{}\n#[forbid(unsafe_code)]\npub fn _forbid(raw: ffi::SlimeOwnedBuffer) -> OwnedBuffer {{ OwnedBuffer::from_raw(raw) }}\n",
        f7.lib_rs
    );
    let forbid_rs = tmp_forbid.0.join("lib.rs");
    fs::write(&forbid_rs, forbid_src).expect("write forbid lib.rs");
    let forbid_out = Command::new(&rustc_bin)
        .args(["--edition=2021", "--crate-type=lib", "--crate-name=owned_cb", "-o"])
        .arg(tmp_forbid.0.join("libowned_cb.rlib"))
        .arg(&forbid_rs)
        .output()
        .expect("rustc forbid check");
    let forbid_err = String::from_utf8_lossy(&forbid_out.stderr);
    assert!(
        !forbid_out.status.success() && forbid_err.contains("E0133"),
        "expected E0133 unsafe error calling OwnedBuffer::from_raw:\n{forbid_err}"
    );

    // Execute OwnedBuffer::try_free verifying dealloc runs exactly once.
    let tmp9 = TmpDir::new("r2_d9_owned_buf");
    let c_stub = tmp9.0.join("stub.c");
    fs::write(
        &c_stub,
        "#include <stdint.h>\n#include <stdlib.h>\ntypedef struct { void* (*a)(void*,size_t,size_t); void* (*r)(void*,void*,size_t,size_t,size_t); void (*d)(void*,void*,size_t,size_t); } VT;\ntypedef struct { uint64_t o; const VT* v; void* c; } P;\ntypedef struct { uint8_t* ptr; size_t len, cap, align; uint32_t flags, res; P prov; } OB;\nOB oc_buf(const void* cb) { (void)cb; OB z = {0}; return z; }\nvoid oc_ev(const void* e) { (void)e; }\n",
    )
    .expect("stub.c");
    let obj9 = tmp9.0.join("stub.o");
    let lib9 = tmp9.0.join("libowned_cb.a");
    assert!(Command::new("cc").args(["-c"]).arg(&c_stub).arg("-o").arg(&obj9).status().expect("cc").success());
    assert!(Command::new("ar").args(["rcs"]).arg(&lib9).arg(&obj9).status().expect("ar").success());
    fs::create_dir_all(tmp9.0.join("src")).expect("mkdir");
    fs::write(tmp9.0.join("Cargo.toml"), &f7.cargo_toml).expect("Cargo.toml");
    fs::write(tmp9.0.join("build.rs"), &f7.build_rs).expect("build.rs");
    fs::write(tmp9.0.join("src/lib.rs"), &f7.lib_rs).expect("lib.rs");
    let mut run_tests = f7.lib_rs.clone();
    run_tests.push_str(
        r#"
#[test]
fn owned_buffer_drop_calls_dealloc_once() {
    use core::sync::atomic::{AtomicUsize, Ordering};
    static FREES: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "C" fn my_dealloc(_ctx: *mut core::ffi::c_void, _ptr: *mut core::ffi::c_void, _sz: usize, _al: usize) {
        FREES.fetch_add(1, Ordering::SeqCst);
    }
    static VT: ffi::SlimeMemResourceVtable = ffi::SlimeMemResourceVtable { alloc: None, realloc: None, dealloc: Some(my_dealloc) };
    let mut dummy = 0u8;
    let raw = ffi::SlimeOwnedBuffer {
        ptr: &mut dummy, len: 1, cap: 1, align: 1, flags: 0, reserved: 0,
        provenance: ffi::SlimeAllocProvenance { owner_id: 7, vtable: (&VT as *const _) as *const core::ffi::c_void, ctx: core::ptr::null_mut() },
    };
    let buf = unsafe { OwnedBuffer::from_raw(raw) };
    assert_eq!(buf.try_free(), Ok(()));
    assert_eq!(FREES.load(Ordering::SeqCst), 1);
}
"#,
    );
    fs::write(tmp9.0.join("src/lib.rs"), &run_tests).expect("lib.rs with test");
    let out9 = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned()))
        .args(["test", "--offline", "--manifest-path"])
        .arg(tmp9.0.join("Cargo.toml"))
        .output()
        .expect("cargo test owned_buf");
    assert!(
        out9.status.success(),
        "owned_buf test failed:\n{}\n{}",
        String::from_utf8_lossy(&out9.stdout),
        String::from_utf8_lossy(&out9.stderr)
    );

    // Defect #8: link_lib_name injection rejected; keyword crate name sanitized; build.rs joins dir.
    let m8_bad = ExportModule::new("ok_mod");
    assert!(emit_rust_cartridge(
        &m8_bad,
        &RustEmitOptions { link_lib_name: "bad\"name".to_owned(), ..Default::default() },
        |_, _| Passing::Value,
        |_| None
    )
    .is_err());
    let m8_kw = ExportModule::new("fn");
    let f8 = emit_rust_cartridge(&m8_kw, &RustEmitOptions::default(), |_, _| Passing::Value, |_| None)
        .expect("emit fn module");
    assert!(f8.cargo_toml.contains("name = \"fn_crate\""), "{}", f8.cargo_toml);
    assert!(f8.build_rs.contains("base.join(\"lib"), "{}", f8.build_rs);
}

#[test]
fn round2_regressions_rust_bind_defects_10_through_14() {
    let Some(rustdoc) = nightly_rustdoc() else {
        eprintln!("SKIP: nightly rustdoc not installed");
        return;
    };
    let tmp = TmpDir::new("r2_rust_bind");
    let src = tmp.0.join("lib.rs");
    fs::write(
        &src,
        r#"
#![allow(dead_code)]

pub mod sub {
    pub struct Engine { x: i32 }
    impl Engine {
        pub fn new(x: i32) -> Self { Self { x } }
        pub fn get(&self) -> i32 { self.x }
    }
    pub fn twice(x: i32) -> i32 { x * 2 }
}

pub struct Meters(pub f64);
pub struct Borrowed<'a>(pub &'a str);
pub struct Fixed<const N: usize> { pub data: [u8; N] }

pub struct StrIter { n: usize }
impl Iterator for StrIter {
    type Item = String;
    fn next(&mut self) -> Option<String> {
        if self.n == 0 { None } else { self.n -= 1; Some("x".to_owned()) }
    }
}

pub struct NumIter { n: i64 }
impl Iterator for NumIter {
    type Item = i64;
    fn next(&mut self) -> Option<i64> {
        let v = self.n;
        self.n += 1;
        Some(v)
    }
}

pub async fn hash_str(s: &str) -> usize { s.len() }
pub async fn triple(x: i32) -> i32 { x * 3 }
"#,
    )
    .expect("write lib.rs");

    let st = Command::new(&rustdoc)
        .args(["--edition=2021", "--crate-type=lib", "--crate-name=sub_crate"])
        .arg(&src)
        .args(["-Z", "unstable-options", "--output-format", "json", "-o"])
        .arg(&tmp.0)
        .status()
        .expect("rustdoc");
    assert!(st.success(), "rustdoc failed");
    let json = fs::read_to_string(tmp.0.join("sub_crate.json")).expect("read json");
    let bound = bind_rust_crate_from_json(
        &json,
        &RustBindOptions {
            cargo_package_name: Some("sub-crate".to_owned()),
            ..Default::default()
        },
    )
    .expect("bind");

    // #10: @linear handle matches bind.rs convention (MutPtr<u8> + destructuring close).
    assert!(bound.slime_lib.contains("pub fn as_ptr(self) -> MutPtr<u8> { self.raw }"), "{}", bound.slime_lib);
    assert!(bound.slime_lib.contains("let Engine { raw } = self"), "{}", bound.slime_lib);

    // #11: async scalar return serialized, async &str skipped (no dangling extern),
    // Iterator::Item = String skipped (no dangling extern), Iterator::Item = i64 uses MutPtr<i64>.
    assert!(bound.shim_lib_rs.contains("__out.to_le_bytes()"), "{}", bound.shim_lib_rs);
    assert!(!bound.slime_lib.contains("hash_str_start"), "dangling async extern:\n{}", bound.slime_lib);
    assert!(!bound.slime_lib.contains("striter_next"), "dangling iterator extern:\n{}", bound.slime_lib);
    assert!(
        bound.slime_lib.contains("extern \"c\" fn slime_sub_crate_numiter_next(it: MutPtr<u8>, out: MutPtr<i64>) -> i32"),
        "{}",
        bound.slime_lib
    );

    // #12: submodule paths preserved & hyphenated Cargo dep emitted.
    assert!(bound.shim_lib_rs.contains("sub_crate::sub::Engine"), "{}", bound.shim_lib_rs);
    assert!(bound.shim_lib_rs.contains("sub_crate::sub::twice"), "{}", bound.shim_lib_rs);
    assert!(bound.shim_lib_rs.contains("slime_sub_crate_sub_twice"), "{}", bound.shim_lib_rs);
    assert!(bound.shim_cargo_toml.contains("sub-crate = \"="), "{}", bound.shim_cargo_toml);

    // #13: tuple struct fields preserved.
    assert!(
        bound.slime_lib.contains("pub struct Meters {\n    pub _0: f64,\n}"),
        "{}",
        bound.slime_lib
    );

    // #14: lifetime & const-generic structs skipped without broken drop shims.
    assert!(!bound.shim_lib_rs.contains("Borrowed"), "broken lifetime drop shim:\n{}", bound.shim_lib_rs);
    assert!(!bound.shim_lib_rs.contains("Fixed"), "broken const-generic shim:\n{}", bound.shim_lib_rs);
    assert!(bound.report.missing_capabilities.contains_key(slime_interop::R_BIND_LIFETIME_RETURN), "{}", bound.report.to_human());
    assert!(bound.report.missing_capabilities.contains_key(slime_interop::R_BIND_CONST_GENERIC), "{}", bound.report.to_human());

    // Compile generated shim against actual rlib!
    let rustc_bin = rustc();
    let rlib = tmp.0.join("libsub_crate.rlib");
    assert!(
        Command::new(&rustc_bin)
            .args(["--edition=2021", "--crate-type=lib", "--crate-name=sub_crate", "-o"])
            .arg(&rlib)
            .arg(&src)
            .status()
            .expect("rustc sub_crate")
            .success()
    );
    let shim_rs = tmp.0.join("shim.rs");
    fs::write(&shim_rs, &bound.shim_lib_rs).expect("write shim");
    let shim_out = Command::new(&rustc_bin)
        .args(["--edition=2021", "--crate-type=staticlib", "--crate-name=sub_crate_slime_shim", "--extern"])
        .arg(format!("sub_crate={}", rlib.display()))
        .arg("-o")
        .arg(tmp.0.join("libsub_crate_slime_shim.a"))
        .arg(&shim_rs)
        .output()
        .expect("rustc shim");
    assert!(
        shim_out.status.success(),
        "r2 shim failed rustc:\n{}\n---SHIM---\n{}",
        String::from_utf8_lossy(&shim_out.stderr),
        bound.shim_lib_rs
    );
}

#[test]
fn round3_regressions_dup_submodule_types_dst_and_default_features() {
    let Some(rustdoc) = nightly_rustdoc() else {
        eprintln!("SKIP: nightly rustdoc not installed");
        return;
    };
    let tmp = TmpDir::new("r3_rust_bind");
    let src = tmp.0.join("lib.rs");
    fs::write(
        &src,
        r#"
#![allow(dead_code)]
pub struct Macro { x: i32 }
pub mod token {
    pub struct Macro { y: i32 }
}
#[repr(transparent)]
pub struct DynBytes([u8]);
impl DynBytes {
    pub fn len(&self) -> usize { self.0.len() }
}
pub enum BorrowEnum { Msg(Vec<u8>), Code(i32) }
"#,
    )
    .expect("write lib.rs");
    assert!(
        Command::new(&rustdoc)
            .args(["--edition=2021", "--crate-type=lib", "--crate-name=dup_dst"])
            .arg(&src)
            .args(["-Z", "unstable-options", "--output-format", "json", "-o"])
            .arg(&tmp.0)
            .status()
            .expect("rustdoc")
            .success()
    );
    let json = fs::read_to_string(tmp.0.join("dup_dst.json")).expect("read json");
    let bound = bind_rust_crate_from_json(
        &json,
        &RustBindOptions {
            default_features: false,
            ..Default::default()
        },
    )
    .expect("bind");
    assert!(bound.slime_lib.contains("pub struct Macro {"), "{}", bound.slime_lib);
    assert!(bound.slime_lib.contains("pub struct token_Macro {"), "{}", bound.slime_lib);
    assert!(!bound.shim_lib_rs.contains("DynBytes"), "DST must not emit drop shim:\n{}", bound.shim_lib_rs);
    assert!(!bound.slime_lib.contains("pub enum BorrowEnum"), "borrow enum must be skipped:\n{}", bound.slime_lib);
    assert!(bound.shim_cargo_toml.contains("default-features = false"), "{}", bound.shim_cargo_toml);

    // Compile shim against actual rlib (fails with E0607 if DynBytes DST leaked).
    let rustc_bin = rustc();
    let rlib = tmp.0.join("libdup_dst.rlib");
    assert!(
        Command::new(&rustc_bin)
            .args(["--edition=2021", "--crate-type=lib", "--crate-name=dup_dst", "-o"])
            .arg(&rlib)
            .arg(&src)
            .status()
            .expect("rustc dup_dst")
            .success()
    );
    let shim_rs = tmp.0.join("shim.rs");
    fs::write(&shim_rs, &bound.shim_lib_rs).expect("write shim");
    let shim_out = Command::new(&rustc_bin)
        .args(["--edition=2021", "--crate-type=staticlib", "--crate-name=dup_dst_slime_shim", "--extern"])
        .arg(format!("dup_dst={}", rlib.display()))
        .arg("-o")
        .arg(tmp.0.join("libdup_dst_slime_shim.a"))
        .arg(&shim_rs)
        .output()
        .expect("rustc shim");
    assert!(
        shim_out.status.success(),
        "r3 shim failed:\n{}\n---SHIM---\n{}",
        String::from_utf8_lossy(&shim_out.stderr),
        bound.shim_lib_rs
    );
}

#[test]
fn real_shims_execute_all_types_and_nonblocking_async_zero_starvation() {
    let Some(rustdoc) = nightly_rustdoc() else {
        eprintln!("SKIP: nightly rustdoc not installed");
        return;
    };
    let tmp = TmpDir::new("all_types_exec");
    let src = tmp.0.join("lib.rs");
    fs::write(
        &src,
        r#"
#![allow(dead_code)]
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

pub fn echo_bool(b: bool) -> bool { b }
pub fn flip_bool(b: bool) -> bool { !b }
pub fn next_char(c: char) -> char { char::from_u32(c as u32 + 1).unwrap_or(c) }
pub fn mut_slice_i32(xs: &mut [i32]) { for x in xs { *x *= 2; } }
pub fn mut_slice_bool(xs: &mut [bool]) { for x in xs { *x = !*x; } }
pub fn mut_slice_char(xs: &mut [char]) { for x in xs { if *x == 'a' { *x = 'z'; } } }

#[derive(Clone, Copy)]
pub struct Point { pub x: f64, pub y: f64 }
impl Point {
    pub fn origin() -> Self { Self { x: 1.5, y: 2.5 } }
    pub fn sum(&self) -> f64 { self.x + self.y }
    pub fn translate(&mut self, dx: f64, dy: f64) { self.x += dx; self.y += dy; }
}

#[derive(Clone, Copy)]
pub enum Color { Red, Green, Blue }
pub fn next_color(c: Color) -> Color {
    match c { Color::Red => Color::Green, Color::Green => Color::Blue, Color::Blue => Color::Red }
}

pub enum Msg { Empty, Num(i32), Pair(f64, bool) }
pub fn make_msg(kind: i32) -> Msg {
    match kind {
        0 => Msg::Empty,
        1 => Msg::Num(77),
        _ => Msg::Pair(3.5, true),
    }
}
pub fn msg_code(m: Msg) -> i32 {
    match m { Msg::Empty => 0, Msg::Num(v) => v, Msg::Pair(f, b) => (f as i32) * 10 + i32::from(b) }
}

pub struct Counter { val: i64 }
impl Counter {
    pub fn new(v: i64) -> Self { Self { val: v } }
    pub fn get(&self) -> i64 { self.val }
    pub fn add(&mut self, n: i64) { self.val += n; }
    pub fn into_val(self) -> i64 { self.val }
}
impl Iterator for Counter {
    type Item = i64;
    fn next(&mut self) -> Option<Self::Item> {
        let v = self.val;
        self.val += 1;
        Some(v)
    }
}

pub fn maybe_double(flag: bool, x: i32) -> Option<i32> { if flag { Some(x * 2) } else { None } }
pub fn maybe_counter(flag: bool, v: i64) -> Option<Counter> { if flag { Some(Counter::new(v)) } else { None } }
pub fn fallible_div(a: i32, b: i32) -> Result<i32, i32> { if b == 0 { Err(-1) } else { Ok(a / b) } }
pub fn fallible_counter(ok: bool, v: i64) -> Result<Counter, i32> { if ok { Ok(Counter::new(v)) } else { Err(404) } }
pub fn make_greeting(s: &str) -> String { format!("hi:{s}") }
pub fn make_vec_i32(n: i32) -> Vec<i32> { vec![n, n + 1, n + 2] }
pub fn make_vec_bool() -> Vec<bool> { vec![true, false, true] }
pub fn make_vec_char() -> Vec<char> { vec!['x', 'y'] }

pub fn good_impl_fut(x: i32) -> impl Future<Output = i32> {
    async move { x + 10 }
}
pub struct UnmappedGen<T>(pub T);
pub fn bad_impl_fut() -> impl Future<Output = UnmappedGen<i32>> {
    async { UnmappedGen(1) }
}

// Non-blocking waker gate: parks without blocking OS worker threads!
struct GateState { ready: bool, val: i32, waker: Option<Waker> }
static GATES: Mutex<Vec<Arc<Mutex<GateState>>>> = Mutex::new(Vec::new());
struct GateFut(Arc<Mutex<GateState>>);
impl Future for GateFut {
    type Output = i32;
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<i32> {
        let mut g = self.0.lock().unwrap();
        if g.ready { Poll::Ready(g.val) } else { g.waker = Some(cx.waker().clone()); Poll::Pending }
    }
}
pub fn wait_gate(val: i32) -> impl Future<Output = i32> {
    let st = Arc::new(Mutex::new(GateState { ready: false, val, waker: None }));
    GATES.lock().unwrap().push(Arc::clone(&st));
    GateFut(st)
}
pub fn release_gates() -> usize {
    let gates: Vec<_> = GATES.lock().unwrap().drain(..).collect();
    let count = gates.len();
    for st in gates {
        let w = { let mut g = st.lock().unwrap(); g.ready = true; g.waker.take() };
        if let Some(w) = w { w.wake(); }
    }
    count
}
pub async fn fast_ping(x: i32) -> i32 { x + 1 }

// Items that MUST emit explicit per-item R_BIND_* diagnostics (zero silent drops).
pub const MY_CONST: u32 = 99;
pub static MY_STATIC: i32 = 7;
pub type MyAlias = i32;
pub union MyUnion { pub a: u32, pub b: f32 }
impl core::fmt::Display for Point {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result { write!(f, "({}, {})", self.x, self.y) }
}
pub struct Wrapper<T>(pub T);
pub trait MarkerTrait {}
pub unsafe trait UnsafeTrait {}
pub trait GenericTrait<T> { fn get(&self) -> T; }
pub trait UnsafeMethodTrait { unsafe fn boom(&self); }
"#,
    )
    .expect("write all_types lib.rs");

    let st = Command::new(&rustdoc)
        .args(["--edition=2021", "--crate-type=lib", "--crate-name=all_types"])
        .arg(&src)
        .args(["-Z", "unstable-options", "--output-format", "json", "-o"])
        .arg(&tmp.0)
        .status()
        .expect("rustdoc all_types");
    assert!(st.success(), "rustdoc all_types failed");

    let json = fs::read_to_string(tmp.0.join("all_types.json")).expect("read json");
    let bound = bind_rust_crate_from_json(
        &json,
        &RustBindOptions { max_workers: 2, max_queue: 64, ..Default::default() },
    )
    .expect("bind all_types");

    // Zero fake wrapped counts or comment-only stubs!
    assert_eq!(bound.report.wrapped_traits, 0, "{}", bound.report.to_human());
    assert!(!bound.slime_lib.contains("// requires manual C trampoline"), "{}", bound.slime_lib);
    assert!(!bound.slime_lib.contains("// Trait contract"), "{}", bound.slime_lib);
    assert!(bound.report.skipped.iter().any(|s| s.name == "bad_impl_fut"), "unmapped impl Future must NOT default to Unit:\n{}", bound.report.to_human());
    assert!(!bound.shim_lib_rs.contains("slime_all_types_bad_impl_fut"), "{}", bound.shim_lib_rs);

    // Every const/static/type/union/non-Iterator trait impl/trait emits explicit per-item diagnostics!
    for (name, kind) in [
        ("MY_CONST", "const"),
        ("MY_STATIC", "static"),
        ("MyAlias", "type_alias"),
        ("MyUnion", "union"),
        ("MarkerTrait", "trait"),
        ("UnsafeTrait", "trait"),
        ("GenericTrait", "trait"),
        ("UnsafeMethodTrait::boom", "trait"),
    ] {
        assert!(
            bound.report.skipped.iter().any(|s| s.name == name && s.kind == kind),
            "missing explicit diagnostic for `{name}` ({kind}):\n{:?}",
            bound.report.skipped
        );
    }
    assert!(
        bound.shim_lib_rs.contains("slime_all_types_point_display(")
            && bound.report.skipped.iter().any(|s| s.kind == "trait_impl" && s.name.contains("Copy")),
        "expected Display shim emitted and Copy skipped: {:?}",
        bound.report.skipped
    );

    // Verify exact symbol bijection between lib.slime externs, audit_json, and shim_lib_rs.
    let mut slime_syms = std::collections::BTreeSet::new();
    for line in bound.slime_lib.lines() {
        if let Some(rest) = line.trim().strip_prefix("extern \"c\" fn ") {
            let sym = rest.split('(').next().unwrap_or("").to_owned();
            assert!(
                bound.shim_lib_rs.contains(&format!("#[no_mangle] pub extern \"C\" fn {sym}(")),
                "missing shim for `{sym}`"
            );
            slime_syms.insert(sym);
        }
    }
    assert!(!slime_syms.is_empty());
    for line in bound.audit_json.lines() {
        if let Some(rest) = line.trim().strip_prefix("\"name\": \"slime_all_types_") {
            let sym = format!("slime_all_types_{}", rest.split('"').next().unwrap_or(""));
            assert!(
                bound.shim_lib_rs.contains(&format!("#[no_mangle] pub extern \"C\" fn {sym}(")),
                "audit_json lists unemitted symbol `{sym}`"
            );
        }
    }

    // Compile rlib + cdylib shim and execute EVERY single wrapped API from C!
    let rc = rustc();
    let rlib = tmp.0.join("liball_types.rlib");
    assert!(
        Command::new(&rc)
            .args(["--edition=2021", "--crate-type=lib", "--crate-name=all_types", "-o"])
            .arg(&rlib)
            .arg(&src)
            .status()
            .expect("rustc rlib")
            .success()
    );
    let shim_rs = tmp.0.join("shim.rs");
    fs::write(&shim_rs, &bound.shim_lib_rs).expect("write shim");
    let ext = if cfg!(target_os = "macos") { "dylib" } else { "so" };
    let dylib = tmp.0.join(format!("liball_types_slime_shim.{ext}"));
    let shim_out = Command::new(&rc)
        .args(["--edition=2021", "--crate-type=cdylib", "--crate-name=all_types_slime_shim", "--extern"])
        .arg(format!("all_types={}", rlib.display()))
        .arg("-o")
        .arg(&dylib)
        .arg(&shim_rs)
        .output()
        .expect("rustc shim");
    assert!(
        shim_out.status.success(),
        "all_types shim failed:\n{}\n---SHIM---\n{}",
        String::from_utf8_lossy(&shim_out.stderr),
        bound.shim_lib_rs
    );

    let driver = tmp.0.join("driver.c");
    fs::write(
        &driver,
        r#"
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <pthread.h>
#include <time.h>

typedef void (*done_fn)(void*, int32_t, const uint8_t*, size_t);
typedef void (*wake_fn)(void*, uint64_t);

extern void slime_all_types_set_wake_hook(wake_fn hook, void *ctx);
extern int32_t slime_all_types_echo_bool(uint32_t b, uint8_t *out);
extern int32_t slime_all_types_flip_bool(uint32_t b, uint8_t *out);
extern int32_t slime_all_types_next_char(uint32_t c, uint32_t *out);
extern int32_t slime_all_types_mut_slice_i32(int32_t *ptr, size_t len);
extern int32_t slime_all_types_mut_slice_bool(uint8_t *ptr, size_t len);
extern int32_t slime_all_types_mut_slice_char(uint32_t *ptr, size_t len);
extern int32_t slime_all_types_point_origin(double *ox, double *oy);
extern int32_t slime_all_types_point_sum(double x, double y, double *out);
extern int32_t slime_all_types_point_translate(double *x, double *y, double dx, double dy);
extern int32_t slime_all_types_next_color(int32_t c, int32_t *out);
extern int32_t slime_all_types_make_msg(int32_t kind, int32_t *tag, uint8_t *buf, size_t cap, size_t *len);
extern int32_t slime_all_types_msg_code(int32_t tag, const uint8_t *ptr, size_t len, int32_t *out);
extern void *slime_all_types_counter_new(int64_t v, int32_t *status);
extern int32_t slime_all_types_counter_get(void *self, int64_t *out);
extern int32_t slime_all_types_counter_add(void *self, int64_t n);
extern int32_t slime_all_types_counter_into_val(void *self, int64_t *out);
extern int32_t slime_all_types_counter_next(void *it, int64_t *out);
extern size_t slime_all_types_counter_next_batch(void *it, int64_t *out, size_t cap);
extern void slime_all_types_counter_drop(void *ptr);
extern int32_t slime_all_types_maybe_double(uint32_t flag, int32_t x, int32_t *is_some, int32_t *out);
extern void *slime_all_types_maybe_counter(uint32_t flag, int64_t v, int32_t *status);
extern int32_t slime_all_types_fallible_div(int32_t a, int32_t b, int32_t *is_ok, int32_t *ok, int32_t *err);
extern void *slime_all_types_fallible_counter(uint32_t ok, int64_t v, int32_t *is_ok, int32_t *err);
extern uint8_t *slime_all_types_make_greeting(const uint8_t *ptr, size_t len, size_t *out_len, int32_t *st);
extern uint8_t *slime_all_types_make_vec_i32(int32_t n, size_t *out_len, int32_t *st);
extern uint8_t *slime_all_types_make_vec_bool(size_t *out_len, int32_t *st);
extern uint8_t *slime_all_types_make_vec_char(size_t *out_len, int32_t *st);
extern void slime_all_types_bytes_free(uint8_t *ptr, size_t len);
extern void slime_all_types_vec_i32_free(uint8_t *ptr, size_t len);
extern void slime_all_types_vec_u32_free(uint8_t *ptr, size_t len);
extern int32_t slime_all_types_good_impl_fut_start(int32_t x, const uint32_t *cancel, done_fn cb, void *ud);
extern int32_t slime_all_types_wait_gate_start(int32_t v, const uint32_t *cancel, done_fn cb, void *ud);
extern int32_t slime_all_types_fast_ping_start(int32_t x, const uint32_t *cancel, done_fn cb, void *ud);
extern int32_t slime_all_types_release_gates(size_t *out);

static pthread_mutex_t mu = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t cv = PTHREAD_COND_INITIALIZER;
static int completed_gates = 0;
static int32_t gate_sum = 0;
static int fast_done = 0;
static int32_t fast_val = 0;
static int impl_done = 0;
static int32_t impl_val = 0;
static int wake_hits = 0;

static void on_wake(void *ctx, uint64_t tid) {
    (void)ctx; (void)tid;
    pthread_mutex_lock(&mu);
    wake_hits++;
    pthread_mutex_unlock(&mu);
}
static void on_gate_done(void *ud, int32_t st, const uint8_t *p, size_t n) {
    (void)ud;
    assert(st == 0 && n == 4);
    int32_t v = 0; memcpy(&v, p, 4);
    pthread_mutex_lock(&mu);
    completed_gates++;
    gate_sum += v;
    pthread_cond_broadcast(&cv);
    pthread_mutex_unlock(&mu);
}
static void on_fast_done(void *ud, int32_t st, const uint8_t *p, size_t n) {
    (void)ud;
    assert(st == 0 && n == 4);
    memcpy(&fast_val, p, 4);
    pthread_mutex_lock(&mu);
    fast_done = 1;
    pthread_cond_broadcast(&cv);
    pthread_mutex_unlock(&mu);
}
static void on_impl_done(void *ud, int32_t st, const uint8_t *p, size_t n) {
    (void)ud;
    assert(st == 0 && n == 4);
    memcpy(&impl_val, p, 4);
    pthread_mutex_lock(&mu);
    impl_done = 1;
    pthread_cond_broadcast(&cv);
    pthread_mutex_unlock(&mu);
}

static uint64_t now_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000ULL + (uint64_t)ts.tv_nsec / 1000000ULL;
}

int main(void) {
    uint8_t b = 0;
    assert(slime_all_types_echo_bool(1, &b) == 0 && b == 1);
    assert(slime_all_types_echo_bool(0, &b) == 0 && b == 0);
    assert(slime_all_types_flip_bool(1, &b) == 0 && b == 0);

    uint32_t ch = 0;
    assert(slime_all_types_next_char('a', &ch) == 0 && ch == 'b');
    assert(slime_all_types_next_char(0xD800, &ch) == 6); // SLIME_ABI_ERR_INVALID_UTF8

    int32_t xs[3] = {1, 2, 3};
    assert(slime_all_types_mut_slice_i32(xs, 3) == 0 && xs[0] == 2 && xs[1] == 4 && xs[2] == 6);
    uint8_t bs[2] = {1, 0};
    assert(slime_all_types_mut_slice_bool(bs, 2) == 0 && bs[0] == 0 && bs[1] == 1);
    uint8_t bad_bs[1] = {2};
    assert(slime_all_types_mut_slice_bool(bad_bs, 1) == 1);
    uint32_t cs[2] = {'a', 'x'};
    assert(slime_all_types_mut_slice_char(cs, 2) == 0 && cs[0] == 'z' && cs[1] == 'x');

    double px = 0, py = 0, psum = 0;
    assert(slime_all_types_point_origin(&px, &py) == 0 && px == 1.5 && py == 2.5);
    assert(slime_all_types_point_sum(px, py, &psum) == 0 && psum == 4.0);
    assert(slime_all_types_point_translate(&px, &py, 2.0, -0.5) == 0 && px == 3.5 && py == 2.0);

    int32_t col = -1;
    assert(slime_all_types_next_color(0, &col) == 0 && col == 1);
    assert(slime_all_types_next_color(2, &col) == 0 && col == 0);
    assert(slime_all_types_next_color(9, &col) == 1);

    int32_t tag = -1, mcode = -1; uint8_t mbuf[32]; size_t mlen = 0;
    assert(slime_all_types_make_msg(2, &tag, mbuf, 1, &mlen) == 5); // BUFFER_TOO_SMALL
    assert(slime_all_types_make_msg(2, &tag, mbuf, sizeof(mbuf), &mlen) == 0 && tag == 2 && mlen == 9);
    assert(slime_all_types_msg_code(tag, mbuf, mlen, &mcode) == 0 && mcode == 31);
    assert(slime_all_types_make_msg(1, &tag, mbuf, sizeof(mbuf), &mlen) == 0 && tag == 1 && mlen == 4);
    assert(slime_all_types_msg_code(tag, mbuf, mlen, &mcode) == 0 && mcode == 77);
    assert(slime_all_types_make_msg(0, &tag, NULL, 0, &mlen) == 0 && tag == 0 && mlen == 0);
    assert(slime_all_types_msg_code(tag, NULL, 0, &mcode) == 0 && mcode == 0);

    int32_t st = -1; int64_t cv_out = 0;
    void *ctr = slime_all_types_counter_new(10, &st);
    assert(ctr != NULL && st == 0);
    assert(slime_all_types_counter_get(ctr, &cv_out) == 0 && cv_out == 10);
    assert(slime_all_types_counter_add(ctr, 5) == 0);
    assert(slime_all_types_counter_get(ctr, &cv_out) == 0 && cv_out == 15);
    assert(slime_all_types_counter_next(ctr, &cv_out) == 1 && cv_out == 15);
    int64_t batch[3] = {0};
    assert(slime_all_types_counter_next_batch(ctr, batch, 3) == 3 && batch[0] == 16 && batch[1] == 17 && batch[2] == 18);
    assert(slime_all_types_counter_into_val(ctr, &cv_out) == 0 && cv_out == 19);
    assert(slime_all_types_counter_get(NULL, &cv_out) == 2); // NULL_PTR

    int32_t is_some = -1, oval = 0, is_ok = -1, okv = 0, errv = 0;
    assert(slime_all_types_maybe_double(1, 21, &is_some, &oval) == 0 && is_some == 1 && oval == 42);
    assert(slime_all_types_maybe_double(0, 21, &is_some, &oval) == 0 && is_some == 0);
    void *oc = slime_all_types_maybe_counter(1, 99, &st);
    assert(oc != NULL && st == 1);
    slime_all_types_counter_drop(oc);
    assert(slime_all_types_maybe_counter(0, 99, &st) == NULL && st == 0);
    assert(slime_all_types_fallible_div(20, 4, &is_ok, &okv, &errv) == 0 && is_ok == 1 && okv == 5);
    assert(slime_all_types_fallible_div(20, 0, &is_ok, &okv, &errv) == 0 && is_ok == 0 && errv == -1);
    void *rc = slime_all_types_fallible_counter(1, 50, &is_ok, &errv);
    assert(rc != NULL && is_ok == 1);
    slime_all_types_counter_drop(rc);
    assert(slime_all_types_fallible_counter(0, 50, &is_ok, &errv) == NULL && is_ok == 0 && errv == 404);

    size_t slen = 0;
    uint8_t *greet = slime_all_types_make_greeting((const uint8_t*)"slime", 5, &slen, &st);
    assert(st == 0 && slen == 8 && memcmp(greet, "hi:slime", 8) == 0);
    slime_all_types_bytes_free(greet, slen);
    uint8_t *vi = slime_all_types_make_vec_i32(10, &slen, &st);
    assert(st == 0 && slen == 3);
    int32_t vi_read[3]; memcpy(vi_read, vi, 12);
    assert(vi_read[0] == 10 && vi_read[1] == 11 && vi_read[2] == 12);
    slime_all_types_vec_i32_free(vi, slen);
    uint8_t *vb = slime_all_types_make_vec_bool(&slen, &st);
    assert(st == 0 && slen == 3 && vb[0] == 1 && vb[1] == 0 && vb[2] == 1);
    slime_all_types_bytes_free(vb, slen);
    uint8_t *vc = slime_all_types_make_vec_char(&slen, &st);
    assert(st == 0 && slen == 2);
    uint32_t vc_read[2]; memcpy(vc_read, vc, 8);
    assert(vc_read[0] == 'x' && vc_read[1] == 'y');
    slime_all_types_vec_u32_free(vc, slen);

    // impl Future<Output = i32> works!
    uint32_t live = 0;
    assert(slime_all_types_good_impl_fut_start(32, &live, on_impl_done, NULL) == 0);
    pthread_mutex_lock(&mu);
    while (!impl_done) pthread_cond_wait(&cv, &mu);
    pthread_mutex_unlock(&mu);
    assert(impl_val == 42);

    // Non-blocking async starvation probe: 12 pending futures on max_workers=2 MUST NOT starve fast_ping!
    slime_all_types_set_wake_hook(on_wake, NULL);
    for (int i = 1; i <= 12; i++) {
        assert(slime_all_types_wait_gate_start(i, &live, on_gate_done, NULL) == 0);
    }
    uint64_t t0 = now_ms();
    assert(slime_all_types_fast_ping_start(41, &live, on_fast_done, NULL) == 0);
    pthread_mutex_lock(&mu);
    struct timespec dl;
    clock_gettime(CLOCK_REALTIME, &dl);
    dl.tv_sec += 1;
    while (!fast_done) {
        int rc = pthread_cond_timedwait(&cv, &mu, &dl);
        assert(rc == 0 && "ASYNC_POOL_STARVED!");
    }
    pthread_mutex_unlock(&mu);
    uint64_t dt = now_ms() - t0;
    assert(fast_val == 42 && dt < 250);

    size_t released = 0;
    assert(slime_all_types_release_gates(&released) == 0 && released == 12);
    pthread_mutex_lock(&mu);
    while (completed_gates < 12) pthread_cond_wait(&cv, &mu);
    int got_sum = gate_sum;
    int got_wakes = wake_hits;
    pthread_mutex_unlock(&mu);
    assert(got_sum == 78 && got_wakes >= 12);
    printf("ALL_TYPES_AND_ASYNC_OK fast_ms=%llu wakes=%d\n", (unsigned long long)dt, got_wakes);
    return 0;
}
"#,
    )
    .expect("write driver.c");
    let exe = tmp.0.join("driver");
    assert!(
        Command::new("cc")
            .args(["-std=c11", "-O1", "-g", "-pthread", "-o"])
            .arg(&exe)
            .arg(&driver)
            .arg(&dylib)
            .arg(format!("-Wl,-rpath,{}", tmp.0.display()))
            .status()
            .expect("cc driver")
            .success(),
        "cc driver failed"
    );
    let run = Command::new(&exe).output().expect("run driver");
    assert!(
        run.status.success() && String::from_utf8_lossy(&run.stdout).contains("ALL_TYPES_AND_ASYNC_OK"),
        "driver failed ({}):\nstdout={}\nstderr={}",
        run.status,
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn round1_review_regressions_post_rewrite_nonex_std_paths_stripped_and_drop() {
    let Some(rustdoc) = nightly_rustdoc() else {
        eprintln!("SKIP: nightly rustdoc not installed");
        return;
    };
    let tmp = TmpDir::new("p05_r1_review");
    let src = tmp.0.join("lib.rs");
    fs::write(
        &src,
        r#"
#![allow(dead_code)]

// Defect #1: &mut UnitEnum postlude with every pointer-returning shim arm.
#[derive(Clone, Copy)]
pub enum Mode { A, B }
pub struct Tok(pub i32);
pub fn mut_mode_str(m: &mut Mode) -> std::string::String { *m = Mode::B; "ok".into() }
pub fn mut_mode_vec(m: &mut Mode) -> std::vec::Vec<i32> { *m = Mode::B; vec![1, 2] }
pub fn mut_mode_opt_tok(m: &mut Mode) -> std::option::Option<Tok> { *m = Mode::B; Some(Tok(7)) }
pub fn mut_mode_opt_str(m: &mut Mode) -> std::option::Option<std::string::String> { *m = Mode::B; Some("s".into()) }
pub fn mut_mode_res_tok_i32(m: &mut Mode) -> std::result::Result<Tok, i32> { *m = Mode::B; Ok(Tok(9)) }
pub fn mut_mode_res_i32_tok(m: &mut Mode) -> std::result::Result<i32, Tok> { *m = Mode::B; Ok(3) }
pub fn mut_mode_res_tok_tok(m: &mut Mode) -> std::result::Result<Tok, Tok> { *m = Mode::B; Ok(Tok(1)) }
pub fn mut_mode_res_str_i32(m: &mut Mode) -> std::result::Result<std::string::String, i32> { *m = Mode::B; Ok("ok".into()) }
pub fn mut_mode_res_i32_str(m: &mut Mode) -> std::result::Result<i32, std::string::String> { *m = Mode::B; Err("no".into()) }

// Defect #2: #[non_exhaustive] struct must be @linear Handle, #[non_exhaustive] enum skipped.
#[non_exhaustive]
pub struct NonExStruct { pub x: i32 }
impl NonExStruct {
    pub fn make(x: i32) -> Self { Self { x } }
}
pub fn take_nonex(n: NonExStruct) -> i32 { n.x }
#[non_exhaustive]
pub enum NonExEnum { One, Two }

// Defect #3: local types shadowing stdlib short names must NOT be misclassified.
pub struct String(pub i32);
pub struct Vec(pub i32);
pub struct Option(pub i32);
pub struct Result(pub i32);
pub fn take_fake_std(s: String, v: Vec, o: Option, r: Result) -> i32 { s.0 + v.0 + o.0 + r.0 }

// Defect #4: custom fake::Iterator must NOT be wrapped as std::iter::Iterator.
pub mod fake {
    pub trait Iterator { fn next_fake(&mut self) -> i32; }
}
pub struct NotStdIter(pub i32);
impl fake::Iterator for NotStdIter {
    fn next_fake(&mut self) -> i32 { self.0 }
}

// Defect #5: enum with #[doc(hidden)] variant (has_stripped_variants: true) must be skipped.
pub enum HiddenVarEnum {
    Vis,
    #[doc(hidden)]
    Secret,
}
pub fn make_hidden() -> HiddenVarEnum { HiddenVarEnum::Secret }

// Low note: struct implementing Drop must be @linear Handle, NOT @copy ValueStruct.
pub struct HasDrop { pub x: i32 }
impl Drop for HasDrop {
    fn drop(&mut self) {}
}
pub fn take_has_drop(h: HasDrop) -> i32 { h.x }
"#,
    )
    .expect("write lib.rs");
    assert!(
        Command::new(&rustdoc)
            .args(["--edition=2021", "--crate-type=lib", "--crate-name=r1_rev"])
            .arg(&src)
            .args(["-Z", "unstable-options", "--output-format", "json", "-o"])
            .arg(&tmp.0)
            .status()
            .expect("rustdoc")
            .success()
    );
    let json = fs::read_to_string(tmp.0.join("r1_rev.json")).expect("read json");
    let bound = bind_rust_crate_from_json(&json, &RustBindOptions::default()).expect("bind");

    assert!(bound.slime_lib.contains("@linear\npub struct NonExStruct"), "{}", bound.slime_lib);
    assert!(bound.slime_lib.contains("@linear\npub struct HasDrop"), "{}", bound.slime_lib);
    assert!(!bound.slime_lib.contains("pub enum NonExEnum"), "{}", bound.slime_lib);
    assert!(!bound.slime_lib.contains("pub enum HiddenVarEnum"), "{}", bound.slime_lib);
    assert!(bound.report.skipped.iter().any(|s| s.name == "NonExEnum" && s.code == slime_interop::R_BIND_EXTERN_TYPE), "{:?}", bound.report.skipped);
    assert!(bound.report.skipped.iter().any(|s| s.name == "HiddenVarEnum" && s.code == slime_interop::R_BIND_EXTERN_TYPE), "{:?}", bound.report.skipped);
    assert!(
        bound.report.skipped.iter().any(|s| s.kind == "trait_impl" && s.name.contains("Copy"))
            && bound.shim_lib_rs.contains("<r1_rev::NotStdIter as r1_rev::fake::Iterator>::next_fake"),
        "expected Copy skipped and fake::Iterator wrapped under its canonical path:\n{:?}\n{}",
        bound.report.skipped,
        bound.shim_lib_rs
    );
    assert_eq!(bound.report.wrapped_iterators, 0, "{}", bound.slime_lib);
    assert!(!bound.shim_lib_rs.contains("Iterator::next("), "{}", bound.shim_lib_rs);
    assert!(bound.shim_lib_rs.contains("r1_rev::String(p0_s_f0)"), "{}", bound.shim_lib_rs);
    assert!(bound.shim_lib_rs.contains("r1_rev::Vec(p1_v_f0)"), "{}", bound.shim_lib_rs);
    assert!(bound.shim_lib_rs.contains("r1_rev::Option(p2_o_f0)"), "{}", bound.shim_lib_rs);
    assert!(bound.shim_lib_rs.contains("r1_rev::Result(p3_r_f0)"), "{}", bound.shim_lib_rs);
    assert!(!bound.shim_lib_rs.contains("spawn_async_task_with_wake(fut, 0,"), "{}", bound.shim_lib_rs);

    let rustc_bin = rustc();
    let rlib = tmp.0.join("libr1_rev.rlib");
    assert!(
        Command::new(&rustc_bin)
            .args(["--edition=2021", "--crate-type=lib", "--crate-name=r1_rev", "-o"])
            .arg(&rlib)
            .arg(&src)
            .status()
            .expect("rustc r1_rev")
            .success()
    );
    let shim_rs = tmp.0.join("shim.rs");
    fs::write(&shim_rs, &bound.shim_lib_rs).expect("write shim");
    let shim_out = Command::new(&rustc_bin)
        .args(["--edition=2021", "--crate-type=staticlib", "--crate-name=r1_rev_slime_shim", "--extern"])
        .arg(format!("r1_rev={}", rlib.display()))
        .arg("-o")
        .arg(tmp.0.join("libr1_rev_slime_shim.a"))
        .arg(&shim_rs)
        .output()
        .expect("rustc shim");
    assert!(
        shim_out.status.success(),
        "r1_rev shim failed rustc:\n{}\n---SHIM---\n{}",
        String::from_utf8_lossy(&shim_out.stderr),
        bound.shim_lib_rs
    );
}
