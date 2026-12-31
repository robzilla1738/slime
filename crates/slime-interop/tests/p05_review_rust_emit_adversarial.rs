//! Independent blind adversarial tests for P05 (`rust_emit` and `rust_bind`).
//!
//! Written against `P05.md`, `docs/spec/05-interop-and-budgets.md`, and the
//! public `slime-interop` API without reading the builder's test suite.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use slime_interop::{
    bind_rust_crate_from_json, emit_rust_cartridge, AbiEnum, AbiEnumVariant, AbiField, AbiFunc,
    AbiParam, AbiStruct, AbiType, ExportModule, OpaqueHandle, Passing, RustBindOptions,
    RustEmitOptions, TargetAbi,
};

static CTR: AtomicUsize = AtomicUsize::new(0);

fn temp_dir(tag: &str) -> PathBuf {
    let n = CTR.fetch_add(1, Ordering::Relaxed);
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("slime-p05-rev-{tag}-{}-{n}-{ts}", std::process::id()));
    fs::create_dir_all(&dir).expect("mkdir temp");
    dir
}

fn rustc_check_lib_opts(src: &str, tag: &str, deny_warnings: bool) -> Result<(), String> {
    let dir = temp_dir(tag);
    let rs = dir.join("lib.rs");
    let out = dir.join("libtest.rlib");
    fs::write(&rs, src).expect("write lib.rs");
    let mut cmd = Command::new("rustc");
    cmd.args(["--edition=2021", "--crate-type=lib"]);
    if deny_warnings {
        cmd.args(["-D", "warnings"]);
    }
    let res = cmd.arg(&rs).arg("-o").arg(&out).output().expect("run rustc");
    let _ = fs::remove_dir_all(&dir);
    if res.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&res.stderr).into_owned())
    }
}

fn rustc_check_lib(src: &str, tag: &str) -> Result<(), String> {
    rustc_check_lib_opts(src, tag, true)
}

fn rustc_run_bin(src: &str, tag: &str) -> Result<String, String> {
    let dir = temp_dir(tag);
    let rs = dir.join("main.rs");
    let bin = dir.join("runner");
    fs::write(&rs, src).expect("write main.rs");
    let build = Command::new("rustc")
        .args(["--edition=2021", "-O"])
        .arg(&rs)
        .arg("-o")
        .arg(&bin)
        .output()
        .expect("compile test bin");
    if !build.status.success() {
        let _ = fs::remove_dir_all(&dir);
        return Err(format!("compile failed:\n{}", String::from_utf8_lossy(&build.stderr)));
    }
    let run = Command::new(&bin).output().expect("exec test bin");
    let _ = fs::remove_dir_all(&dir);
    if run.status.success() {
        Ok(String::from_utf8_lossy(&run.stdout).into_owned())
    } else {
        Err(format!(
            "exit {:?}\nstdout={}\nstderr={}",
            run.status.code(),
            String::from_utf8_lossy(&run.stdout),
            String::from_utf8_lossy(&run.stderr)
        ))
    }
}

fn rustdoc_nightly_bin() -> Option<String> {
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
    (ok_rustdoc && ok_cargo).then(|| "+nightly".to_owned())
}

fn extract_rustdoc_json(crate_dir: &std::path::Path, crate_name: &str) -> Option<String> {
    let flag = rustdoc_nightly_bin()?;
    let lib_rs = crate_dir.join("src/lib.rs");
    let out_dir = crate_dir.join("doc_out");
    fs::create_dir_all(&out_dir).expect("mkdir doc_out");
    let res = Command::new("rustdoc")
        .arg(flag)
        .args([
            "-Z",
            "unstable-options",
            "--output-format",
            "json",
            "--edition=2021",
            "--crate-name",
            crate_name,
            "-o",
        ])
        .arg(&out_dir)
        .arg(&lib_rs)
        .output()
        .expect("run nightly rustdoc");
    assert!(
        res.status.success(),
        "rustdoc json failed:\n{}",
        String::from_utf8_lossy(&res.stderr)
    );
    Some(fs::read_to_string(out_dir.join(format!("{crate_name}.json"))).expect("read rustdoc json"))
}

// ---------- Passing baseline controls ----------

#[test]
fn control_emit_direct_borrowed_wrapper_compiles() {
    let mut m = ExportModule::new("ctrl_mod");
    let s = m.add_struct(AbiStruct {
        name: "Point".into(),
        fields: vec![
            AbiField { name: "x".into(), ty: AbiType::F32, doc: None },
            AbiField { name: "y".into(), ty: AbiType::F32, doc: None },
        ],
        doc: None,
    });
    m.add_function(AbiFunc {
        name: "sum_bytes".into(),
        export_symbol: "slime_sum_bytes".into(),
        params: vec![
            AbiParam { name: "data".into(), ty: AbiType::Slice { elem: Box::new(AbiType::U8), mutable: false } },
            AbiParam { name: "p".into(), ty: AbiType::Struct(s) },
        ],
        ret: AbiType::U32,
        no_alloc: true,
        doc: None,
    });
    let files = emit_rust_cartridge(&m, &RustEmitOptions::default(), |_, _| Passing::Value, |_| None)
        .expect("emit control");
    rustc_check_lib(&files.lib_rs, "ctrl").expect("control lib.rs must compile cleanly");
}

#[test]
fn control_rust_bind_simple_scalar_crate_roundtrips() {
    let dir = temp_dir("ctrl-bind");
    fs::create_dir_all(dir.join("src")).expect("mkdir");
    fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname = \"tiny_math\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("toml");
    fs::write(
        dir.join("src/lib.rs"),
        "pub fn add_pair(a: i32, b: i32) -> i32 { a.wrapping_add(b) }\n",
    )
    .expect("lib.rs");
    let Some(json) = extract_rustdoc_json(&dir, "tiny_math") else {
        eprintln!("skip: nightly rustdoc unavailable");
        let _ = fs::remove_dir_all(&dir);
        return;
    };
    let bound = bind_rust_crate_from_json(&json, &RustBindOptions::default()).expect("bind tiny_math");
    assert_eq!(bound.report.wrapped_functions, 1);
    assert!(bound.shim_lib_rs.contains("pub extern \"C\" fn slime_tiny_math_add_pair"));
    let _ = fs::remove_dir_all(&dir);
}

// ---------- Adversarial tests for `rust_emit.rs` ----------

#[test]
fn defect_non_direct_slice_in_struct_must_not_silently_drop_elements() {
    let mut m = ExportModule::new("nondirect_slice");
    let sid = m.add_struct(AbiStruct {
        name: "BoolBatch".into(),
        fields: vec![AbiField {
            name: "flags".into(),
            ty: AbiType::Slice { elem: Box::new(AbiType::Bool), mutable: false },
            doc: None,
        }],
        doc: None,
    });
    m.add_function(AbiFunc {
        name: "count_flags".into(),
        export_symbol: "slime_count_flags".into(),
        params: vec![AbiParam { name: "b".into(), ty: AbiType::Struct(sid) }],
        ret: AbiType::U32,
        no_alloc: true,
        doc: None,
    });
    match emit_rust_cartridge(&m, &RustEmitOptions::default(), |_, _| Passing::Value, |_| None) {
        Err(_) => {} // Acceptable: explicitly refusing unsupported non-direct nested slice.
        Ok(files) => {
            assert!(
                !files.lib_rs.contains("ptr: core::ptr::null_mut(), len: 0")
                    && !files.lib_rs.contains("=> \"&[]\""),
                "SILENT DATA LOSS: non-direct slice field was dropped to null/len=0 in:\n{}",
                files.lib_rs
            );
            rustc_check_lib(&files.lib_rs, "nd-slice").expect("emitted Rust must compile");
        }
    }
}

#[test]
fn defect_mut_slice_in_struct_must_use_as_mut_ptr_not_shared_as_ptr_cast() {
    let mut m = ExportModule::new("mut_slice_struct");
    let sid = m.add_struct(AbiStruct {
        name: "MutView".into(),
        fields: vec![AbiField {
            name: "buf".into(),
            ty: AbiType::Slice { elem: Box::new(AbiType::U8), mutable: true },
            doc: None,
        }],
        doc: None,
    });
    m.add_function(AbiFunc {
        name: "touch".into(),
        export_symbol: "slime_touch".into(),
        params: vec![AbiParam { name: "v".into(), ty: AbiType::Struct(sid) }],
        ret: AbiType::Void,
        no_alloc: true,
        doc: None,
    });
    match emit_rust_cartridge(&m, &RustEmitOptions::default(), |_, _| Passing::Value, |_| None) {
        Err(_) => {}
        Ok(files) => {
            assert!(
                !files.lib_rs.contains(".as_ptr() as *mut _"),
                "STACKED BORROWS UB: mutable slice converted via `.as_ptr() as *mut _` instead of `.as_mut_ptr()`:\n{}",
                files.lib_rs
            );
        }
    }
}

#[test]
fn defect_reserved_rust_2021_keywords_must_compile() {
    // Non-C++ Rust 2021 reserved keywords (validate_c_names only blocks C/C++ keywords).
    for kw in ["abstract", "final", "override", "yield", "become", "box", "macro", "priv", "typeof", "unsized"] {
        let mut m = ExportModule::new("kw_mod");
        m.add_function(AbiFunc {
            name: "f".into(),
            export_symbol: "slime_kw_f".into(),
            params: vec![AbiParam { name: kw.into(), ty: AbiType::I32 }],
            ret: AbiType::I32,
            no_alloc: true,
            doc: None,
        });
        let files = emit_rust_cartridge(&m, &RustEmitOptions::default(), |_, _| Passing::Value, |_| None)
            .expect("emit keyword module");
        rustc_check_lib(&files.lib_rs, &format!("kw-{kw}")).unwrap_or_else(|e| {
            panic!("Rust 2021 reserved keyword `{kw}` produced uncompilable Rust:\n{e}")
        });
    }
}

#[test]
fn defect_param_named_like_generated_local_must_not_collide() {
    for name in ["_ret", "_out", "_buf_0", "_arg_0"] {
        let mut m = ExportModule::new("shadow_mod");
        let h = m.add_handle(OpaqueHandle {
            name: "State".into(),
            destroy_symbol: "slime_state_destroy".into(),
            doc: None,
        });
        m.add_function(AbiFunc {
            name: "step".into(),
            export_symbol: "slime_step".into(),
            params: vec![
                AbiParam { name: name.into(), ty: AbiType::Slice { elem: Box::new(AbiType::Bool), mutable: false } },
                AbiParam { name: "x".into(), ty: AbiType::I32 },
            ],
            ret: AbiType::Handle(h),
            no_alloc: true,
            doc: None,
        });
        let files = emit_rust_cartridge(
            &m,
            &RustEmitOptions::default(),
            |_, _| Passing::Value,
            |_| Some((16, 8)),
        )
        .expect("emit shadow module");
        rustc_check_lib(&files.lib_rs, &format!("shadow-{name}")).unwrap_or_else(|e| {
            panic!("param `{name}` collided with generated local:\n{e}")
        });
    }
}

#[test]
fn defect_array_of_handles_must_compile_or_reject() {
    let mut m = ExportModule::new("arr_handle");
    let h = m.add_handle(OpaqueHandle {
        name: "Tok".into(),
        destroy_symbol: "slime_tok_destroy".into(),
        doc: None,
    });
    m.add_function(AbiFunc {
        name: "consume_two".into(),
        export_symbol: "slime_consume_two".into(),
        params: vec![AbiParam {
            name: "pair".into(),
            ty: AbiType::Array(Box::new(AbiType::Handle(h)), 2),
        }],
        ret: AbiType::Void,
        no_alloc: true,
        doc: None,
    });
    if let Ok(files) = emit_rust_cartridge(
        &m,
        &RustEmitOptions::default(),
        |_, _| Passing::Value,
        |_| Some((8, 8)),
    ) {
        rustc_check_lib(&files.lib_rs, "arr-handle")
            .unwrap_or_else(|e| panic!("Array<Handle, 2> emitted uncompilable Rust:\n{e}"));
    }
}

#[test]
fn defect_opaque_handle_must_not_auto_implement_send_or_sync() {
    let mut m = ExportModule::new("handle_send");
    let h = m.add_handle(OpaqueHandle {
        name: "World".into(),
        destroy_symbol: "slime_world_destroy".into(),
        doc: None,
    });
    m.add_function(AbiFunc {
        name: "make_world".into(),
        export_symbol: "slime_make_world".into(),
        params: vec![],
        ret: AbiType::Handle(h),
        no_alloc: false,
        doc: None,
    });
    let files = emit_rust_cartridge(
        &m,
        &RustEmitOptions::default(),
        |_, _| Passing::Value,
        |_| Some((32, 8)),
    )
    .expect("emit handle module");
    let probe = format!(
        "{}\nfn _assert_send<T: Send>() {{}}\nfn _assert_sync<T: Sync>() {{}}\npub fn _check() {{ _assert_send::<World>(); _assert_sync::<World>(); }}\n",
        files.lib_rs
    );
    let err = rustc_check_lib_opts(&probe, "handle-send", false);
    assert!(
        err.is_err(),
        "SOUNDNESS: opaque Slime handle `World` auto-implements Send + Sync despite raw unsynchronized state!"
    );
}

#[test]
fn defect_metadata_toml_and_build_rs_must_reject_or_escape_quotes_and_keywords() {
    let mut m = ExportModule::new("fn");
    m.add_function(AbiFunc {
        name: "go".into(),
        export_symbol: "slime_go".into(),
        params: vec![],
        ret: AbiType::Void,
        no_alloc: true,
        doc: None,
    });
    if let Ok(files) = emit_rust_cartridge(
        &m,
        &RustEmitOptions {
            link_lib_name: "bad\"name".into(),
            target: TargetAbi::NATIVE64,
            emit_layout_asserts: true,
        },
        |_, _| Passing::Value,
        |_| None,
    ) {
        assert!(
            !files.cargo_toml.contains("link_lib = \"bad\"name\""),
            "TOML INJECTION: unescaped quote in Cargo.toml:\n{}",
            files.cargo_toml
        );
        assert!(
            !files.build_rs.contains("libbad\"name.a"),
            "RUST INJECTION: unescaped quote in build.rs:\n{}",
            files.build_rs
        );
    }
}

#[test]
fn defect_build_rs_rerun_if_changed_must_point_to_override_dir() {
    let mut m = ExportModule::new("override_dir");
    m.add_function(AbiFunc {
        name: "ping".into(),
        export_symbol: "slime_ping".into(),
        params: vec![],
        ret: AbiType::I32,
        no_alloc: true,
        doc: None,
    });
    let files = emit_rust_cartridge(&m, &RustEmitOptions::default(), |_, _| Passing::Value, |_| None)
        .expect("emit override_dir");
    assert!(
        !files.build_rs.contains("println!(\"cargo:rerun-if-changed=liboverride_dir.a\")"),
        "build.rs watches relative CARGO_MANIFEST_DIR path instead of resolved `dir` when SLIME_*_LIB_DIR is set:\n{}",
        files.build_rs
    );
}

#[test]
fn defect_owned_buffer_and_abi_v1_layouts_check_field_offsets_and_drop() {
    let mut m = ExportModule::new("owned_buf_mod");
    m.add_function(AbiFunc {
        name: "alloc_buf".into(),
        export_symbol: "slime_alloc_buf".into(),
        params: vec![],
        ret: AbiType::OwnedBuffer,
        no_alloc: false,
        doc: None,
    });
    m.add_function(AbiFunc {
        name: "cb_str".into(),
        export_symbol: "slime_cb_str".into(),
        params: vec![AbiParam {
            name: "cb".into(),
            ty: AbiType::Callback {
                params: vec![AbiType::Str],
                ret: Box::new(AbiType::Void),
                thread_safe: true,
                reentrant: false,
            },
        }],
        ret: AbiType::Void,
        no_alloc: true,
        doc: None,
    });
    let files = emit_rust_cartridge(&m, &RustEmitOptions::default(), |_, _| Passing::Value, |_| None)
        .expect("emit owned_buf_mod");
    rustc_check_lib(&files.lib_rs, "owned-buf")
        .unwrap_or_else(|e| panic!("OwnedBuffer + Callback(Str) failed to compile:\n{e}"));
    assert!(
        files.lib_rs.contains("offset_of!(SlimeOwnedBuffer, provenance)"),
        "SlimeOwnedBuffer missing field offset assertion"
    );
    assert!(
        files.lib_rs.contains("impl Drop for OwnedBuffer"),
        "missing safe RAII Drop wrapper OwnedBuffer for SlimeOwnedBuffer"
    );
}

#[test]
fn defect_slime_bridge_scheduler_respects_cancel_and_backpressure_and_never_blocks_async() {
    let mut m = ExportModule::new("async_mod");
    m.add_function(AbiFunc {
        name: "run_async".into(),
        export_symbol: "slime_run_async".into(),
        params: vec![AbiParam {
            name: "comp".into(),
            ty: AbiType::AsyncCompletion { result: Box::new(AbiType::U32) },
        }],
        ret: AbiType::Void,
        no_alloc: false,
        doc: None,
    });
    let files = emit_rust_cartridge(&m, &RustEmitOptions::default(), |_, _| Passing::Value, |_| None)
        .expect("emit async_mod");
    let harness = format!(
        r#"
#![allow(dead_code)]
mod generated {{
{lib}
}}
use generated::{{BoundedScheduler, CancelToken, CompletionError}};
use std::future::Future;
use std::pin::Pin;
use std::sync::{{Arc, atomic::{{AtomicBool, AtomicUsize, Ordering}}}};
use std::task::{{Context, Poll, RawWaker, RawWakerVTable, Waker}};
use std::thread;
use std::time::Duration;

fn noop_waker() -> Waker {{
    unsafe fn c(p: *const ()) -> RawWaker {{ RawWaker::new(p, &V) }}
    unsafe fn w(_: *const ()) {{}}
    static V: RawWakerVTable = RawWakerVTable::new(c, w, w, w);
    unsafe {{ Waker::from_raw(RawWaker::new(core::ptr::null(), &V)) }}
}}

fn main() {{
    let sched = BoundedScheduler::new(1, 1).expect("sched");
    let started = Arc::new(AtomicBool::new(false));
    let started2 = Arc::clone(&started);
    let gate = Arc::new(AtomicBool::new(false));
    let gate2 = Arc::clone(&gate);
    let h1 = sched.try_submit(CancelToken::new(), move |_| {{
        started2.store(true, Ordering::Release);
        while !gate2.load(Ordering::Acquire) {{
            thread::sleep(Duration::from_millis(1));
        }}
        Ok(7u32)
    }}).expect("submit 1");
    while !started.load(Ordering::Acquire) {{
        thread::yield_now();
    }}
    let h2 = sched.try_submit(CancelToken::new(), |_| Ok(8u32)).expect("submit 2 (queued)");
    assert_eq!(sched.try_submit(CancelToken::new(), |_| Ok(9u32)).err(), Some(CompletionError::QueueFull));

    let mut fut = h1.future();
    let waker = noop_waker();
    let mut cx = Context::from_waker(&waker);
    let ticks = Arc::new(AtomicUsize::new(0));
    assert_eq!(Pin::new(&mut fut).poll(&mut cx), Poll::Pending);
    ticks.fetch_add(1, Ordering::Relaxed);
    gate.store(true, Ordering::Release);
    let mut got = None;
    for _ in 0..200 {{
        match Pin::new(&mut fut).poll(&mut cx) {{
            Poll::Ready(v) => {{ got = Some(v); break; }}
            Poll::Pending => {{ ticks.fetch_add(1, Ordering::Relaxed); thread::sleep(Duration::from_millis(1)); }}
        }}
    }}
    assert_eq!(got, Some(Ok(7u32)));
    assert!(ticks.load(Ordering::Relaxed) >= 1);

    // Ensure duplicate completion cannot overwrite first result.
    assert_eq!(h1.complete(Ok(99u32)), Err(CompletionError::AlreadyCompleted));

    // Wait for queued h2 to drain from the 1-slot queue before submitting the panic probe.
    assert_eq!(h2.wait_timeout(Duration::from_secs(2)), Some(Ok(8u32)));

    // Panic containment inside worker.
    let hp = sched.try_submit::<u32, _>(CancelToken::new(), |_| panic!("boom")).expect("submit panic");
    match hp.wait_timeout(Duration::from_secs(2)) {{
        Some(Err(CompletionError::Panic(msg))) => assert!(msg.contains("boom")),
        other => panic!("expected Panic, got {{other:?}}"),
    }}
    println!("BRIDGE_OK");
}}
"#,
        lib = files.lib_rs
    );
    let out = rustc_run_bin(&harness, "bridge-run").expect("bridge runtime harness failed");
    assert!(out.contains("BRIDGE_OK"));
}

#[test]
fn defect_emit_rust_cartridge_respects_wasm32_target_abi() {
    let mut m = ExportModule::new("wasm_abi");
    m.add_function(AbiFunc {
        name: "read_len".into(),
        export_symbol: "slime_read_len".into(),
        params: vec![AbiParam { name: "s".into(), ty: AbiType::Str }],
        ret: AbiType::Usize,
        no_alloc: true,
        doc: None,
    });
    let files = emit_rust_cartridge(
        &m,
        &RustEmitOptions {
            link_lib_name: "wasm_abi".into(),
            target: TargetAbi::WASM32,
            emit_layout_asserts: true,
        },
        |_, _| Passing::Value,
        |_| None,
    )
    .expect("emit wasm32");
    assert!(files.cargo_toml.contains("ptr_bytes = 4"));
    assert!(files.lib_rs.contains("pub const ABI_PTR_BYTES: usize = 4;"));
    assert!(files.lib_rs.contains("size_of::<SlimeStr>() == 8"));
    assert!(files.build_rs.contains("!= \"32\""));
}

// ---------- Adversarial tests for `rust_bind.rs` ----------

#[test]
fn defect_rust_bind_submodule_item_and_tuple_struct_and_hyphen_dep_compile() {
    let dir = temp_dir("bind-submod");
    fs::create_dir_all(dir.join("src")).expect("mkdir");
    fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname = \"my-crate\"\nversion = \"0.2.0\"\nedition = \"2021\"\n",
    )
    .expect("toml");
    fs::write(
        dir.join("src/lib.rs"),
        r#"
pub mod sub {
    #[derive(Clone, Copy)]
    pub struct Meters(pub f64);
    pub struct Engine { hidden: i32 }
    impl Engine {
        pub fn new(x: i32) -> Self { Self { hidden: x } }
        pub fn value(&self) -> i32 { self.hidden }
    }
    pub fn twice(x: i32) -> i32 { x * 2 }
}
"#,
    )
    .expect("lib.rs");
    let Some(json) = extract_rustdoc_json(&dir, "my_crate") else {
        eprintln!("skip: nightly rustdoc unavailable");
        let _ = fs::remove_dir_all(&dir);
        return;
    };
    let bound = bind_rust_crate_from_json(&json, &RustBindOptions::default()).expect("bind my-crate");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        bound.shim_lib_rs.contains("my_crate::sub::twice")
            && bound.shim_lib_rs.contains("my_crate::sub::Engine"),
        "SUBMODULE PATH LOST: rust_bind flattened `pub mod sub` into root path:\n{}",
        bound.shim_lib_rs
    );
    assert!(
        bound.slime_lib.contains("f64"),
        "TUPLE STRUCT FIELD LOST: `pub struct Meters(pub f64)` emitted empty struct:\n{}",
        bound.slime_lib
    );
}

#[test]
fn defect_rust_bind_lifetime_struct_must_not_emit_missing_lifetime_drop_shim() {
    let dir = temp_dir("bind-lt");
    fs::create_dir_all(dir.join("src")).expect("mkdir");
    fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname = \"lt_crate\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("toml");
    fs::write(
        dir.join("src/lib.rs"),
        "pub struct Borrowed<'a> { pub s: &'a str }\n",
    )
    .expect("lib.rs");
    let Some(json) = extract_rustdoc_json(&dir, "lt_crate") else {
        eprintln!("skip: nightly rustdoc unavailable");
        let _ = fs::remove_dir_all(&dir);
        return;
    };
    let bound = bind_rust_crate_from_json(&json, &RustBindOptions::default()).expect("bind lt_crate");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        !bound.shim_lib_rs.contains("as *mut lt_crate::Borrowed)"),
        "LIFETIME MISSING: `struct Borrowed<'a>` emitted invalid non-lifetime drop cast:\n{}",
        bound.shim_lib_rs
    );
}

#[test]
fn defect_rust_bind_async_result_must_not_be_discarded_and_unresolved_externs_must_not_be_emitted() {
    let dir = temp_dir("bind-async");
    fs::create_dir_all(dir.join("src")).expect("mkdir");
    fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname = \"async_crate\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("toml");
    fs::write(
        dir.join("src/lib.rs"),
        r#"
pub async fn compute(x: i32) -> i32 { x + 41 }
pub async fn hash_str(s: &str) -> u32 { s.len() as u32 }
pub struct NonScalarIter;
impl Iterator for NonScalarIter {
    type Item = String;
    fn next(&mut self) -> Option<String> { None }
}
pub struct ScalarIter(pub u64);
impl Iterator for ScalarIter {
    type Item = u64;
    fn next(&mut self) -> Option<u64> { None }
}
"#,
    )
    .expect("lib.rs");
    let Some(json) = extract_rustdoc_json(&dir, "async_crate") else {
        eprintln!("skip: nightly rustdoc unavailable");
        let _ = fs::remove_dir_all(&dir);
        return;
    };
    let bound = bind_rust_crate_from_json(&json, &RustBindOptions::default()).expect("bind async_crate");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        !bound.shim_lib_rs.contains("Ok(Some(_)) => cb("),
        "ASYNC RESULT LOST: `compute() -> i32` threw away its return value and passed null/0 to callback:\n{}",
        bound.shim_lib_rs
    );
    assert!(
        !bound.slime_lib.contains("extern \"c\" fn slime_async_crate_hash_str_start"),
        "DANGLING EXTERN: emitted Slime extern for `hash_str` with NO matching Rust shim function:\n{}",
        bound.slime_lib
    );
    assert!(
        !bound.slime_lib.contains("extern \"c\" fn slime_async_crate_nonscalariter_next"),
        "DANGLING EXTERN: emitted Slime extern for non-scalar `NonScalarIter` with NO matching Rust shim:\n{}",
        bound.slime_lib
    );
    assert!(
        !bound.slime_lib.contains("extern \"c\" fn slime_async_crate_scalariter_next(it: MutPtr<u8>, out: MutPtr<u8>)"),
        "TYPE MISMATCH: `ScalarIter::Item = u64` declared `out: MutPtr<u8>` while shim writes `*mut u64`:\n{}",
        bound.slime_lib
    );
}

#[test]
fn defect_rust_bind_rejects_malformed_json_and_excess_workers() {
    assert!(bind_rust_crate_from_json("{bad", &RustBindOptions::default()).is_err());
    assert!(bind_rust_crate_from_json("{\"format_version\":61,\"root\":0,\"index\":{}} trailing", &RustBindOptions::default()).is_err());
    assert!(bind_rust_crate_from_json("{\"format_version\":61,\"root\":0,\"index\":{}}", &RustBindOptions { max_workers: 0, ..Default::default() }).is_err());
    assert!(bind_rust_crate_from_json("{\"format_version\":61,\"root\":0,\"index\":{}}", &RustBindOptions { max_workers: 65, ..Default::default() }).is_err());
    assert!(bind_rust_crate_from_json("{\"format_version\":61,\"root\":0,\"index\":{}}", &RustBindOptions { max_queue: 0, ..Default::default() }).is_err());
    let deep = format!("{}{}", "[".repeat(300), "]".repeat(300));
    assert!(bind_rust_crate_from_json(&deep, &RustBindOptions::default()).is_err());
}

#[test]
fn defect_rust_bind_emitted_slime_for_value_enum_and_scalars_passes_sanity() {
    let dir = temp_dir("bind-enum");
    fs::create_dir_all(dir.join("src")).expect("mkdir");
    fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname = \"en_crate\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("toml");
    fs::write(
        dir.join("src/lib.rs"),
        r#"
#[derive(Clone, Copy)]
pub enum Color { Red, Green, Blue }
pub fn is_valid_char(c: char) -> bool { c.is_ascii() }
pub fn echo_bool(b: bool) -> bool { b }
"#,
    )
    .expect("lib.rs");
    let Some(json) = extract_rustdoc_json(&dir, "en_crate") else {
        eprintln!("skip: nightly rustdoc unavailable");
        let _ = fs::remove_dir_all(&dir);
        return;
    };
    let bound = bind_rust_crate_from_json(&json, &RustBindOptions::default()).expect("bind en_crate");
    let _ = fs::remove_dir_all(&dir);
    assert!(bound.slime_lib.contains("pub enum Color"));
    // Every non-comment `extern "c" fn sym` in lib.slime must exist in shim_lib_rs.
    for line in bound.slime_lib.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("extern \"c\" fn ") {
            let sym = rest.split('(').next().unwrap_or("");
            assert!(
                bound.shim_lib_rs.contains(&format!("fn {sym}(")),
                "DANGLING EXTERN `{sym}` in lib.slime has no matching shim function"
            );
        }
    }
    // Check Slime ABI enum compatibility: `bool` must match between Slime & shim.
    assert!(
        bound.shim_lib_rs.contains("slime_en_crate_echo_bool")
            || bound.slime_lib.contains("// requires manual C trampoline"),
        "echo_bool must either emit matching shim or mark manual trampoline"
    );
    // Avoid unused AbiEnum/AbiEnumVariant warning by checking emit_rust_cartridge on payload enum.
    let mut m = ExportModule::new("enum_check");
    m.add_enum(AbiEnum {
        name: "Msg".into(),
        variants: vec![
            AbiEnumVariant { name: "Ping".into(), payload: None, tag: 0 },
            AbiEnumVariant { name: "Text".into(), payload: Some(AbiType::Str), tag: 1 },
        ],
        doc: None,
    });
    let files = emit_rust_cartridge(&m, &RustEmitOptions::default(), |_, _| Passing::Value, |_| None)
        .expect("emit enum_check");
    rustc_check_lib(&files.lib_rs, "enum-check").expect("borrowed payload enum must compile");
}

#[test]
fn round3_owned_buffer_from_raw_requires_unsafe_and_rust_bind_edges() {
    // 1. OwnedBuffer::from_raw must be `unsafe` so #![forbid(unsafe_code)] cannot forge pointers.
    let mut m = ExportModule::new("ob_unsafe");
    m.add_function(AbiFunc {
        name: "alloc_buf".into(),
        export_symbol: "slime_alloc_buf".into(),
        params: vec![],
        ret: AbiType::OwnedBuffer,
        no_alloc: false,
        doc: None,
    });
    let files = emit_rust_cartridge(&m, &RustEmitOptions::default(), |_, _| Passing::Value, |_| None)
        .expect("emit ob_unsafe");
    let probe = format!(
        "#![forbid(unsafe_code)]\nmod g {{\n{}\n}}\npub fn forge(r: g::SlimeOwnedBuffer) -> g::OwnedBuffer {{ g::OwnedBuffer::from_raw(r) }}\n",
        files.lib_rs
    );
    let err = rustc_check_lib_opts(&probe, "ob-forbid", false)
        .expect_err("OwnedBuffer::from_raw must fail under #![forbid(unsafe_code)]");
    assert!(err.contains("E0133") || err.contains("unsafe"), "unexpected error:\n{err}");

    // 2. Duplicate submodule types, !Sized DST struct, borrowed enum payload, default_features: false.
    let dir = temp_dir("r3-edges");
    fs::create_dir_all(dir.join("src")).expect("mkdir");
    fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname = \"r3-edges\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("toml");
    fs::write(
        dir.join("src/lib.rs"),
        r#"
pub mod a { #[derive(Clone, Copy)] pub struct Dup { pub x: i32 } }
pub mod b { #[derive(Clone, Copy)] pub struct Dup { pub y: u64 } }
pub struct MyDst(pub [u8]);
pub enum BorEnum { Empty, Text(String) }
"#,
    )
    .expect("lib.rs");
    let Some(json) = extract_rustdoc_json(&dir, "r3_edges") else {
        eprintln!("skip: nightly rustdoc unavailable");
        let _ = fs::remove_dir_all(&dir);
        return;
    };
    let bound = bind_rust_crate_from_json(
        &json,
        &RustBindOptions {
            default_features: false,
            ..Default::default()
        },
    )
    .expect("bind r3_edges");
    let _ = fs::remove_dir_all(&dir);
    assert!(bound.shim_cargo_toml.contains("default-features = false"), "{}", bound.shim_cargo_toml);
    assert!(!bound.shim_lib_rs.contains("as *mut r3_edges::MyDst"), "DST got thin-ptr drop shim:\n{}", bound.shim_lib_rs);
    assert!(!bound.slime_lib.contains("pub enum BorEnum"), "borrowed enum payload should be skipped:\n{}", bound.slime_lib);
    assert_eq!(bound.slime_lib.matches("pub struct ").count(), 2, "expected 2 disambiguated Dup structs:\n{}", bound.slime_lib);
}
