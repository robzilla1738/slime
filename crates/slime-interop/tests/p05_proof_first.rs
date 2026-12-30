//! Proof-first tests for P05 (Rust <-> Slime bridge over ABI v1).
//!
//! Run on the baseline before implementation to confirm passing controls and
//! reproducing defects in `emit_rust_cartridge`, Cargo metadata, lifetimes,
//! handle conversion, identifier sanitization, and non-blocking async/callback
//! bridging.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use slime_interop::{
    emit_rust_cartridge, AbiField, AbiFunc, AbiParam, AbiStruct, AbiType, ExportModule,
    OpaqueHandle, Passing, RustEmitOptions, TargetAbi,
};

struct TmpDir(PathBuf);

impl TmpDir {
    fn new(label: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "slime_p05_proof_{label}_{}_{nanos}",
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

fn rustc_check_lib(label: &str, src: &str) -> Result<(), String> {
    let tmp = TmpDir::new(label);
    let rs = tmp.0.join("lib.rs");
    fs::write(&rs, src).expect("write lib.rs");
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_owned());
    let out = Command::new(rustc)
        .args([
            "--edition=2021",
            "--crate-type=lib",
            "--crate-name=p05_probe",
            "-o",
        ])
        .arg(tmp.0.join("libp05_probe.rlib"))
        .arg(&rs)
        .output()
        .expect("invoke rustc");
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).into_owned())
    }
}

#[test]
fn control_direct_struct_borrowed_slice_and_str_param_compile() {
    let mut m = ExportModule::new("p05_ctrl");
    let hdr = m.add_struct(AbiStruct {
        name: "Header".to_owned(),
        fields: vec![
            AbiField { name: "len".to_owned(), ty: AbiType::U32, doc: None },
            AbiField { name: "flags".to_owned(), ty: AbiType::U32, doc: None },
        ],
        doc: None,
    });
    m.add_function(AbiFunc {
        name: "scan".to_owned(),
        export_symbol: "p05_ctrl_scan".to_owned(),
        params: vec![
            AbiParam { name: "data".to_owned(), ty: AbiType::Slice { elem: Box::new(AbiType::U8), mutable: false } },
            AbiParam { name: "tag".to_owned(), ty: AbiType::Str },
            AbiParam { name: "out".to_owned(), ty: AbiType::Slice { elem: Box::new(AbiType::Struct(hdr)), mutable: true } },
        ],
        ret: AbiType::Result { ok: Box::new(AbiType::Usize), err: Box::new(AbiType::I32) },
        no_alloc: true,
        doc: None,
    });
    let files = emit_rust_cartridge(&m, &RustEmitOptions::default(), |_, _| Passing::Value, |_| None)
        .expect("emit cartridge");
    rustc_check_lib("ctrl_direct", &files.lib_rs)
        .unwrap_or_else(|err| panic!("control failed to compile:\n{err}\n---\n{}", files.lib_rs));
}

#[test]
fn control_opaque_handle_raii_compiles() {
    let mut m = ExportModule::new("p05_ctrl_handle");
    let h = m.add_handle(OpaqueHandle {
        name: "Parser".to_owned(),
        destroy_symbol: "p05_parser_drop".to_owned(),
        doc: None,
    });
    m.add_function(AbiFunc {
        name: "new_parser".to_owned(),
        export_symbol: "p05_parser_new".to_owned(),
        params: vec![],
        ret: AbiType::Handle(h),
        no_alloc: false,
        doc: None,
    });
    m.add_function(AbiFunc {
        name: "feed".to_owned(),
        export_symbol: "p05_parser_feed".to_owned(),
        params: vec![
            AbiParam { name: "p".to_owned(), ty: AbiType::Handle(h) },
            AbiParam { name: "chunk".to_owned(), ty: AbiType::Slice { elem: Box::new(AbiType::U8), mutable: false } },
        ],
        ret: AbiType::Usize,
        no_alloc: true,
        doc: None,
    });
    let files = emit_rust_cartridge(
        &m,
        &RustEmitOptions::default(),
        |f, i| if f == "feed" && i == 0 { Passing::MutRef } else { Passing::Value },
        |_| Some((16, 8)),
    )
    .expect("emit cartridge");
    rustc_check_lib("ctrl_handle", &files.lib_rs)
        .unwrap_or_else(|err| panic!("control failed to compile:\n{err}\n---\n{}", files.lib_rs));
}

#[test]
fn defect_str_field_and_return_emit_uncompilable_rust() {
    let mut m = ExportModule::new("p05_str_ret");
    let tok = m.add_struct(AbiStruct {
        name: "Token".to_owned(),
        fields: vec![
            AbiField { name: "text".to_owned(), ty: AbiType::Str, doc: None },
            AbiField { name: "line".to_owned(), ty: AbiType::U32, doc: None },
        ],
        doc: None,
    });
    m.add_function(AbiFunc {
        name: "peek".to_owned(),
        export_symbol: "p05_peek".to_owned(),
        params: vec![AbiParam { name: "input".to_owned(), ty: AbiType::Str }],
        ret: AbiType::Struct(tok),
        no_alloc: true,
        doc: None,
    });
    let files = emit_rust_cartridge(&m, &RustEmitOptions::default(), |_, _| Passing::Value, |_| None)
        .expect("emit cartridge");
    rustc_check_lib("str_ret", &files.lib_rs)
        .unwrap_or_else(|err| panic!("DEFECT: Token{{text: Str}} failed rustc:\n{err}\n---\n{}", files.lib_rs));
}

#[test]
fn defect_result_handle_return_emit_uncompilable_rust() {
    let mut m = ExportModule::new("p05_res_handle");
    let h = m.add_handle(OpaqueHandle {
        name: "Session".to_owned(),
        destroy_symbol: "p05_session_drop".to_owned(),
        doc: None,
    });
    m.add_function(AbiFunc {
        name: "open".to_owned(),
        export_symbol: "p05_session_open".to_owned(),
        params: vec![AbiParam { name: "seed".to_owned(), ty: AbiType::U64 }],
        ret: AbiType::Result { ok: Box::new(AbiType::Handle(h)), err: Box::new(AbiType::I32) },
        no_alloc: false,
        doc: None,
    });
    let files = emit_rust_cartridge(
        &m,
        &RustEmitOptions::default(),
        |_, _| Passing::Value,
        |_| Some((16, 8)),
    )
    .expect("emit cartridge");
    rustc_check_lib("res_handle", &files.lib_rs)
        .unwrap_or_else(|err| panic!("DEFECT: Result<Handle, i32> failed rustc:\n{err}\n---\n{}", files.lib_rs));
}

#[test]
fn defect_self_param_emits_illegal_raw_ident() {
    let mut m = ExportModule::new("p05_kw");
    m.add_function(AbiFunc {
        name: "bump".to_owned(),
        export_symbol: "p05_bump".to_owned(),
        params: vec![AbiParam { name: "self".to_owned(), ty: AbiType::I32 }],
        ret: AbiType::I32,
        no_alloc: true,
        doc: None,
    });
    let files = emit_rust_cartridge(&m, &RustEmitOptions::default(), |_, _| Passing::Value, |_| None)
        .expect("emit cartridge");
    rustc_check_lib("kw_self", &files.lib_rs)
        .unwrap_or_else(|err| panic!("DEFECT: param named `self` failed rustc:\n{err}\n---\n{}", files.lib_rs));
}

#[test]
fn defect_missing_cargo_metadata_and_abi_v1_handshake() {
    let mut m = ExportModule::new("p05_meta");
    m.add_function(AbiFunc {
        name: "count".to_owned(),
        export_symbol: "p05_count".to_owned(),
        params: vec![AbiParam {
            name: "bytes".to_owned(),
            ty: AbiType::Slice { elem: Box::new(AbiType::U8), mutable: false },
        }],
        ret: AbiType::Usize,
        no_alloc: true,
        doc: None,
    });
    let opts = RustEmitOptions {
        link_lib_name: "p05_meta".to_owned(),
        target: TargetAbi::NATIVE64,
        emit_layout_asserts: true,
    };
    let files = emit_rust_cartridge(&m, &opts, |_, _| Passing::Value, |_| None)
        .expect("emit cartridge");
    assert!(
        files.cargo_toml.contains("[package.metadata.slime]"),
        "DEFECT: Cargo.toml missing [package.metadata.slime]:\n{}",
        files.cargo_toml
    );
    assert!(
        files.cargo_toml.contains("abi_digest ="),
        "DEFECT: Cargo.toml missing abi_digest:\n{}",
        files.cargo_toml
    );
    assert!(
        files.build_rs.contains("CARGO_CFG_TARGET_POINTER_WIDTH"),
        "DEFECT: build.rs does not verify target pointer width:\n{}",
        files.build_rs
    );
    assert!(
        files.build_rs.contains("cargo:rerun-if-changed=")
            && files.build_rs.contains("base.join(\"p05_meta.h\")"),
        "DEFECT: build.rs does not track C header changes relative to resolved lib dir:\n{}",
        files.build_rs
    );
    assert!(
        files.build_rs.contains("SLIME_ABI_VERSION")
            && files.build_rs.contains("SLIME_ABI_DIGEST"),
        "DEFECT: build.rs missing ABI version/digest metadata:\n{}",
        files.build_rs
    );
    assert!(
        files.lib_rs.contains("pub const ABI_VERSION: u32")
            && files.lib_rs.contains("pub const ABI_DIGEST: u64")
            && files.lib_rs.contains("pub fn check_abi_compatibility("),
        "DEFECT: src/lib.rs missing ABI v1 constants and compatibility check"
    );
    assert!(
        !files.build_rs.contains("println!(\"cargo:rustc-link-lib=dylib=m\");\n    }"),
        "DEFECT: build.rs links libm unconditionally for all non-msvc targets (breaks wasm32/freestanding):\n{}",
        files.build_rs
    );
}

#[test]
fn defect_missing_safe_nonblocking_callback_async_and_borrow_report() {
    let mut m = ExportModule::new("p05_async");
    m.add_function(AbiFunc {
        name: "run_async".to_owned(),
        export_symbol: "p05_run_async".to_owned(),
        params: vec![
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
        files.lib_rs.contains("pub struct CancelToken")
            && files.lib_rs.contains("pub struct CompletionHandle")
            && files.lib_rs.contains("pub struct BoundedScheduler")
            && files.lib_rs.contains("impl<T> core::future::Future for CompletionFuture<T>"),
        "DEFECT: generated crate lacks safe CancelToken, CompletionHandle/Future, and BoundedScheduler adapters"
    );
    assert!(
        files.lib_rs.contains("pub const BORROW_REPORT"),
        "DEFECT: generated crate does not disclose zero-copy vs copied slice parameters (e.g. &[bool])"
    );
}
