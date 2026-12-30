//! P07 proof-first test suite verifying baseline defects and missing deliverables
//! on the unmodified `v0.1.0/integration` base (`bb4571bf`).

use std::path::Path;
use std::process::Command;

use slime_interop::{
    bind_header, emit_cpp_header, emit_mjs_wrapper, emit_slime_mjs_wrapper, emit_swift_wrapper,
    emit_ts_declarations, AbiField, AbiFunc, AbiParam, AbiStruct, AbiType, BindOptions,
    BudgetDecl, CEmitOptions, ExportModule, Passing, SwiftEmitOptions, TargetAbi, TsEmitOptions,
};

fn macos_sdk_include(name: &str) -> Option<std::path::PathBuf> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let out = Command::new("xcrun").arg("--show-sdk-path").output().ok()?;
    if !out.status.success() {
        return None;
    }
    let p = std::path::PathBuf::from(String::from_utf8_lossy(&out.stdout).trim())
        .join("usr/include")
        .join(name);
    p.exists().then_some(p)
}

fn find_header(candidates: &[&str]) -> Option<std::path::PathBuf> {
    candidates.iter().map(Path::new).find(|p| p.exists()).map(|p| p.to_path_buf())
}

fn scalar_buffer_module() -> ExportModule {
    ExportModule {
        name: "bufproc".to_owned(),
        doc: Some("Shared buffer processor".to_owned()),
        budget: BudgetDecl::default(),
        c_name_spans: Default::default(),
        structs: vec![AbiStruct {
            name: "Stats".to_owned(),
            doc: None,
            fields: vec![
                AbiField { name: "sum".to_owned(), doc: None, ty: AbiType::F64 },
                AbiField { name: "count".to_owned(), doc: None, ty: AbiType::U64 },
            ],
        }],
        enums: vec![],
        handles: vec![],
        functions: vec![AbiFunc {
            name: "scale_and_sum".to_owned(),
            export_symbol: "slime_scale_and_sum".to_owned(),
            doc: None,
            params: vec![
                AbiParam {
                    name: "data".to_owned(),
                    ty: AbiType::Slice { elem: Box::new(AbiType::F32), mutable: true },
                },
                AbiParam { name: "factor".to_owned(), ty: AbiType::F32 },
            ],
            ret: AbiType::Struct(slime_interop::StructId(0)),
            no_alloc: true,
        }],
    }
}

fn abi_v1_lifecycle_module() -> ExportModule {
    let mut m = scalar_buffer_module();
    m.functions.push(AbiFunc {
        name: "stream_decode".to_owned(),
        export_symbol: "slime_stream_decode".to_owned(),
        doc: None,
        params: vec![
            AbiParam {
                name: "chunk".to_owned(),
                ty: AbiType::Slice { elem: Box::new(AbiType::U8), mutable: false },
            },
            AbiParam {
                name: "on_chunk".to_owned(),
                ty: AbiType::Callback {
                    params: vec![AbiType::U32],
                    ret: Box::new(AbiType::I32),
                    thread_safe: true,
                    reentrant: false,
                },
            },
            AbiParam {
                name: "done".to_owned(),
                ty: AbiType::AsyncCompletion { result: Box::new(AbiType::U64) },
            },
            AbiParam { name: "scratch".to_owned(), ty: AbiType::CallerBuffer },
            AbiParam { name: "owned".to_owned(), ty: AbiType::OwnedBuffer },
            AbiParam { name: "err".to_owned(), ty: AbiType::AbiError },
        ],
        ret: AbiType::I32,
        no_alloc: false,
    });
    m
}

// ---------- Passing controls ----------

#[test]
fn control_bind_simple_sqlite3_works() {
    let Some(hdr) = find_header(&[
        "/opt/homebrew/opt/sqlite3/include/sqlite3.h",
        "/usr/include/sqlite3.h",
    ]) else {
        eprintln!("skip: sqlite3.h absent");
        return;
    };
    let opts = BindOptions::new(&hdr, "sqlite3_ctrl", "/tmp/p07_ctrl_sqlite3");
    let res = bind_header(&opts).expect("bind sqlite3.h");
    assert!(res.header.functions.len() > 100, "got {}", res.header.functions.len());
}

#[test]
fn control_emit_ts_and_swift_for_scalar_module() {
    let m = scalar_buffer_module();
    let dts = emit_ts_declarations(&m, &TsEmitOptions::default()).expect("dts");
    let mjs = emit_mjs_wrapper(&m, &TsEmitOptions::default()).expect("mjs");
    let swift = emit_swift_wrapper(
        &m,
        &SwiftEmitOptions::default(),
        |_, _| Passing::Value,
        |_| None,
    )
    .expect("swift");
    assert!(dts.contains("scale_and_sum"));
    assert!(mjs.contains("export async function loadBufproc"));
    assert!(swift.contains("public func scale_and_sum"));
}

// ---------- Failing defects / missing P07 capabilities ----------

#[test]
fn defect_bind_sdl3_umbrella_header_yields_zero_functions() {
    let Some(hdr) = find_header(&[
        "/opt/homebrew/opt/sdl3/include/SDL3/SDL.h",
        "/usr/include/SDL3/SDL.h",
    ]) else {
        eprintln!("skip: SDL3/SDL.h absent");
        return;
    };
    let mut opts = BindOptions::new(&hdr, "sdl3_sys", "/tmp/p07_sdl3");
    if let Some(inc) = hdr.parent().and_then(Path::parent) {
        opts.include_dirs.push(inc.to_path_buf());
    }
    let res = bind_header(&opts).expect("bind SDL3/SDL.h");
    assert!(
        res.header.functions.len() >= 100,
        "DEFECT: SDL3/SDL.h umbrella header yielded only {} functions (expected >= 100)",
        res.header.functions.len()
    );
}

#[test]
fn defect_bind_stdio_system_header_yields_zero_functions() {
    let Some(hdr) = macos_sdk_include("stdio.h").or_else(|| find_header(&["/usr/include/stdio.h"])) else {
        eprintln!("skip: stdio.h absent");
        return;
    };
    let opts = BindOptions::new(&hdr, "stdio_sys", "/tmp/p07_stdio");
    let res = bind_header(&opts).expect("bind stdio.h");
    assert!(
        res.header.functions.len() >= 10,
        "DEFECT: stdio.h system header yielded only {} functions (skipped={})",
        res.header.functions.len(),
        res.header.skipped.len()
    );
}

#[test]
fn defect_bind_openssl_and_libpng_probe() {
    if let Some(png) = find_header(&["/opt/homebrew/opt/libpng/include/png.h", "/usr/include/png.h"]) {
        let mut opts = BindOptions::new(&png, "png_sys", "/tmp/p07_png");
        if let Some(inc) = png.parent() {
            opts.include_dirs.push(inc.to_path_buf());
        }
        let res = bind_header(&opts).expect("bind png.h");
        assert!(
            res.header.functions.len() >= 50,
            "DEFECT: png.h yielded only {} functions",
            res.header.functions.len()
        );
    }
    if let Some(ssl) = find_header(&[
        "/opt/homebrew/opt/openssl@3/include/openssl/ssl.h",
        "/usr/include/openssl/ssl.h",
    ]) {
        let mut opts = BindOptions::new(&ssl, "ssl_sys", "/tmp/p07_ssl");
        if let Some(inc) = ssl.parent().and_then(Path::parent) {
            opts.include_dirs.push(inc.to_path_buf());
        }
        let res = bind_header(&opts).expect("bind openssl/ssl.h");
        assert!(
            res.header.functions.len() >= 100 && res.header.constants.len() >= 10,
            "DEFECT: openssl/ssl.h yielded {} functions, {} constants",
            res.header.functions.len(),
            res.header.constants.len()
        );
    }
}

#[test]
fn defect_slime_wasm_layout_overflow_silently_saturates() {
    let m = ExportModule {
        name: "ovf".to_owned(),
        doc: None,
        budget: BudgetDecl::default(),
        c_name_spans: Default::default(),
        structs: vec![],
        enums: vec![],
        handles: vec![],
        functions: vec![AbiFunc {
            name: "huge".to_owned(),
            export_symbol: "slime_huge".to_owned(),
            doc: None,
            params: vec![AbiParam {
                name: "x".to_owned(),
                ty: AbiType::Array(Box::new(AbiType::U64), usize::MAX / 4),
            }],
            ret: AbiType::Void,
            no_alloc: true,
        }],
    };
    let res = emit_slime_mjs_wrapper(&m, &TsEmitOptions::default(), |_, _| Passing::Value, |_| None);
    assert!(
        res.is_err(),
        "DEFECT: emit_slime_mjs_wrapper silently saturated overflowing Array layout"
    );
}

#[test]
fn defect_ts_wrapper_lacks_abi_v1_callbacks_and_lifecycle_models() {
    let m = abi_v1_lifecycle_module();
    let mjs = emit_mjs_wrapper(&m, &TsEmitOptions::default())
        .expect("DEFECT: emit_mjs_wrapper failed on ABI v1 boundary envelopes");
    for needle in ["FinalizationRegistry", "AbortSignal", "retain", "threadAffinity"] {
        assert!(
            mjs.contains(needle),
            "DEFECT: TS/MJS wrapper missing lifecycle model `{needle}`"
        );
    }
}

#[test]
fn defect_swift_wrapper_lacks_abi_v1_envelopes_and_lifecycle_models() {
    let m = abi_v1_lifecycle_module();
    let swift = emit_swift_wrapper(
        &m,
        &SwiftEmitOptions::default(),
        |_, _| Passing::Value,
        |_| None,
    )
    .expect("swift emit");
    for needle in [
        "SlimeCancelToken",
        "SlimeRetainedBuffer",
        "SlimeThreadAffinity",
        "struct SlimeCallerBuffer",
    ] {
        assert!(
            swift.contains(needle),
            "DEFECT: Swift wrapper missing `{needle}`"
        );
    }
}

#[test]
fn defect_cpp_header_lacks_mut_view_cancel_and_retention() {
    let m = scalar_buffer_module();
    let hpp = emit_cpp_header(&m, &CEmitOptions::default(), "bufproc.h").expect("cpp header");
    for needle in ["MutSliceView", "CancelToken", "RetainedBuffer", "ThreadAffinityGuard"] {
        assert!(
            hpp.contains(needle),
            "DEFECT: C++ header missing `{needle}`"
        );
    }
}

#[test]
fn defect_missing_p07_runtime_ownership_debug_and_sandbox_files() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for rel in [
        "runtime/slime-rt-abi/slime_ownership_debug.h",
        "runtime/slime-rt-abi/slime_ownership_debug.c",
        "runtime/slime-rt-abi/slime_sandbox.h",
        "runtime/slime-rt-abi/slime_sandbox.c",
    ] {
        assert!(root.join(rel).exists(), "DEFECT: missing P07 runtime deliverable `{rel}`");
    }
}

#[test]
fn defect_target_abi_exposed() {
    let _ = TargetAbi::NATIVE64;
    let src_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for file in [
        "python_emit.rs",
        "kotlin_emit.rs",
        "csharp_emit.rs",
        "go_emit.rs",
        "wit_emit.rs",
        "cpp_bind.rs",
        "c_sandbox.rs",
        "conformance.rs",
        "pkg_emit.rs",
    ] {
        assert!(src_dir.join(file).exists(), "DEFECT: missing P07 emitter `{file}`");
    }
}
