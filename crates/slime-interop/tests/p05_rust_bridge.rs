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
        return Some(p);
    }
    let home = std::env::var_os("HOME")?;
    let cand = PathBuf::from(home).join(".rustup/toolchains/nightly-aarch64-apple-darwin/bin/rustdoc");
    if cand.is_file() {
        return Some(cand.to_string_lossy().into_owned());
    }
    None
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
    assert!(r.wrapped_value_structs >= 1, "{}", r.to_human());
    assert!(r.wrapped_handles >= 1, "{}", r.to_human());
    assert!(r.wrapped_enums >= 1, "{}", r.to_human());
    assert!(r.wrapped_traits >= 1, "{}", r.to_human());
    assert!(r.wrapped_iterators >= 1, "{}", r.to_human());
    assert!(r.wrapped_async_fns >= 1, "{}", r.to_human());
    assert!(bound.slime_toml.contains("trusted = true"));
    assert!(bound.audit_json.contains("\"trusted_packages\""));
    assert!(bound.shim_lib_rs.contains("catch_unwind"));
    assert!(bound.shim_lib_rs.contains("SlimeCancelToken"));
    assert!(bound.shim_lib_rs.contains("poll_on_worker"));
    assert!(bound.shim_lib_rs.contains("slime_sample_dep_sum_i32"));
    assert!(bound.shim_lib_rs.contains("slime_sample_dep_counter_next_batch"));
    assert!(bound.shim_lib_rs.contains("slime_sample_dep_compute_async_start"));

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
    assert!(bound.shim_lib_rs.contains("v.to_le_bytes()"), "{}", bound.shim_lib_rs);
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
