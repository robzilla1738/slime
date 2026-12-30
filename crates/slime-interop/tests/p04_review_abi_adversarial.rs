//! Blind adversarial review tests for P04 ABI v1, layout, C/C++ emitters, and compatibility checks.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::process::Command;

use slime_interop::{
    check_abi_compatibility, emit_c_header, emit_cpp_header, emit_rust_cartridge,
    emit_slime_c_header, emit_slime_cpp_header, AbiEnum, AbiEnumVariant, AbiField, AbiFunc,
    AbiParam, AbiStruct, AbiType, CEmitOptions, ExportModule, OpaqueHandle, Passing,
    RustEmitOptions, TargetAbi,
};

fn compile_with(compiler: &str, args: &[&str], src: &str, ext: &str, tag: &str) -> Result<(), String> {
    let dir = std::env::temp_dir().join(format!("p04_review_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("check.{ext}"));
    fs::write(&path, src).unwrap();
    let mut cmd = Command::new(compiler);
    cmd.args(args).arg("-I").arg(&dir).arg("-c").arg(&path).arg("-o").arg(dir.join("out.o"));
    let out = cmd.output().map_err(|e| e.to_string())?;
    let _ = fs::remove_dir_all(&dir);
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).into_owned())
    }
}

fn full_abi_v1_module() -> ExportModule {
    let mut m = ExportModule::new("p04full");
    let st = m.add_struct(AbiStruct {
        name: "Pair".to_owned(),
        fields: vec![
            AbiField { name: "a".to_owned(), ty: AbiType::U8, doc: None },
            AbiField { name: "b".to_owned(), ty: AbiType::Usize, doc: None },
        ],
        doc: Some("evil */ int injected; /*".to_owned()),
    });
    m.add_function(AbiFunc {
        name: "run_all".to_owned(),
        export_symbol: "p04full_run_all".to_owned(),
        params: vec![
            AbiParam { name: "p".to_owned(), ty: AbiType::Struct(st) },
            AbiParam { name: "s".to_owned(), ty: AbiType::Str },
            AbiParam {
                name: "cb".to_owned(),
                ty: AbiType::Callback {
                    params: vec![AbiType::I32],
                    ret: Box::new(AbiType::I32),
                    thread_safe: true,
                    reentrant: false,
                },
            },
            AbiParam {
                name: "done".to_owned(),
                ty: AbiType::AsyncCompletion { result: Box::new(AbiType::U64) },
            },
            AbiParam { name: "out_buf".to_owned(), ty: AbiType::CallerBuffer },
            AbiParam { name: "owned".to_owned(), ty: AbiType::OwnedBuffer },
        ],
        ret: AbiType::AbiError,
        no_alloc: false,
        doc: None,
    });
    m
}

#[test]
fn generated_header_before_slime_abi_v1_h_must_compile_together() {
    let m = full_abi_v1_module();
    let opts = CEmitOptions {
        target: TargetAbi::NATIVE64,
        include_runtime_header: false,
        emit_static_asserts: true,
    };
    let hdr = emit_c_header(&m, &opts).unwrap();
    let abi_h = concat!(env!("CARGO_MANIFEST_DIR"), "/../../runtime/slime-rt-abi/slime_abi_v1.h");
    let src = format!("{hdr}\n#include \"{abi_h}\"\n");
    let res = compile_with(
        "clang",
        &["-std=c11", "-Wall", "-Wextra", "-Werror", "-pedantic"],
        &src,
        "c",
        "hdr_then_abi",
    );
    assert!(
        res.is_ok(),
        "DEFECT: generated header included BEFORE slime_abi_v1.h fails to compile:\n{}",
        res.unwrap_err()
    );
}

#[test]
fn emitted_async_completion_callback_matches_slime_abi_v1_signature() {
    let m = full_abi_v1_module();
    let hdr = emit_c_header(&m, &CEmitOptions::default()).unwrap();
    let abi_h = concat!(env!("CARGO_MANIFEST_DIR"), "/../../runtime/slime-rt-abi/slime_abi_v1.h");
    let src = format!(
        "#include \"{abi_h}\"\n{hdr}\n\
         void my_cb(void *ud, const SlimeAbiError *err, const uint8_t *p, size_t n) {{ (void)ud; (void)err; (void)p; (void)n; }}\n\
         void check_compat(void) {{\n\
             SlimeAsyncCompletion_U64_Fn f = my_cb;\n\
             (void)f;\n\
         }}\n"
    );
    let res = compile_with(
        "clang",
        &["-std=c11", "-Wall", "-Wextra", "-Werror", "-pedantic"],
        &src,
        "c",
        "async_cb_sig",
    );
    assert!(
        res.is_ok(),
        "DEFECT: emitted AsyncCompletion callback typedef mismatches SlimeCompletionFn in slime_abi_v1.h:\n{}",
        res.unwrap_err()
    );
}

#[test]
fn emit_cpp_header_must_compile_with_native_opaque_handle() {
    let mut m = ExportModule::new("p04handle");
    let h = m.add_handle(OpaqueHandle {
        name: "Engine".to_owned(),
        destroy_symbol: "p04_engine_destroy".to_owned(),
        doc: None,
    });
    m.add_function(AbiFunc {
        name: "make".to_owned(),
        export_symbol: "p04_engine_make".to_owned(),
        params: vec![],
        ret: AbiType::Handle(h),
        no_alloc: false,
        doc: None,
    });
    let opts = CEmitOptions {
        target: TargetAbi::NATIVE64,
        include_runtime_header: false,
        emit_static_asserts: true,
    };
    let c_hdr = emit_slime_c_header(&m, &opts, |_, _| Passing::Value, |_| Some((32, 8))).unwrap();
    let cpp_hdr = emit_slime_cpp_header(&m, &opts, "engine.h", |_| Some((32, 8))).unwrap();

    let dir = std::env::temp_dir().join(format!("p04_review_cpp_handle_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("engine.h"), &c_hdr).unwrap();
    fs::write(dir.join("engine.hpp"), &cpp_hdr).unwrap();
    fs::write(dir.join("main.cpp"), "#include \"engine.hpp\"\nint main() { slime::p04handle::EngineOwner o; return o.valid() ? 1 : 0; }\n").unwrap();
    let out = Command::new("clang++")
        .args(["-std=c++17", "-Wall", "-Wextra", "-Werror", "-pedantic", "-c"])
        .arg(dir.join("main.cpp"))
        .arg("-o")
        .arg(dir.join("main.o"))
        .output()
        .unwrap();
    let _ = fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "DEFECT: emit_cpp_header fails to compile against emit_slime_c_header native handle (digest & destroy signature):\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn emit_cpp_header_rejects_reserved_cpp_module_name_and_null_boundary_out() {
    let m = ExportModule::new("class");
    let opts = CEmitOptions::default();
    let res = emit_cpp_header(&m, &opts, "cls.h");
    assert!(
        res.is_err(),
        "DEFECT: emit_cpp_header accepted C++ keyword `class` as namespace name:\n{}",
        res.unwrap()
    );
}

#[test]
fn validate_rejects_array_exceeding_wasm32_address_space() {
    let mut m = ExportModule::new("w32big");
    m.add_struct(AbiStruct {
        name: "TooBigForWasm32".to_owned(),
        fields: vec![AbiField {
            name: "data".to_owned(),
            ty: AbiType::Array(Box::new(AbiType::U8), (u32::MAX as usize) + 1),
            doc: None,
        }],
        doc: None,
    });
    assert!(
        m.layout_of(&AbiType::Struct(slime_interop::StructId(0)), TargetAbi::WASM32).is_err(),
        "DEFECT: WASM32 layout accepts array larger than 32-bit address space (u32::MAX + 1)"
    );
}

#[test]
fn validate_rejects_handle_destructor_signature_mismatch() {
    let mut m = ExportModule::new("bad_dtor");
    m.add_handle(OpaqueHandle {
        name: "Conn".to_owned(),
        destroy_symbol: "conn_destroy".to_owned(),
        doc: None,
    });
    m.add_function(AbiFunc {
        name: "conn_destroy".to_owned(),
        export_symbol: "conn_destroy".to_owned(),
        params: vec![AbiParam { name: "x".to_owned(), ty: AbiType::I32 }],
        ret: AbiType::I32,
        no_alloc: false,
        doc: None,
    });
    let res = emit_c_header(&m, &CEmitOptions::default());
    assert!(
        res.is_err(),
        "DEFECT: emit_c_header silently accepts colliding destroy_symbol with wrong signature:\n{}",
        res.unwrap()
    );
}

#[test]
fn emit_slime_c_header_rejects_size_not_multiple_of_align() {
    let mut m = ExportModule::new("bad_rec");
    m.add_handle(OpaqueHandle {
        name: "State".to_owned(),
        destroy_symbol: "state_drop".to_owned(),
        doc: None,
    });
    let res = emit_slime_c_header(&m, &CEmitOptions::default(), |_, _| Passing::Value, |_| Some((5, 4)));
    assert!(
        res.is_err(),
        "DEFECT: emit_slime_c_header accepts native handle size=5 with align=4 (not multiple of align)"
    );
}

#[test]
fn emit_rust_cartridge_compiles_with_abi_v1_types() {
    let mut m = ExportModule::new("rs_v1");
    m.add_function(AbiFunc {
        name: "take_err".to_owned(),
        export_symbol: "rs_v1_take_err".to_owned(),
        params: vec![AbiParam { name: "buf".to_owned(), ty: AbiType::CallerBuffer }],
        ret: AbiType::AbiError,
        no_alloc: false,
        doc: None,
    });
    let files = emit_rust_cartridge(
        &m,
        &RustEmitOptions::default(),
        |_, _| Passing::Value,
        |_| None,
    )
    .unwrap();
    let defines_caller_buf = files.lib_rs.contains("struct SlimeCallerBuffer");
    let defines_abi_err = files.lib_rs.contains("struct SlimeAbiError");
    assert!(
        defines_caller_buf && defines_abi_err,
        "DEFECT: emit_rust_cartridge references SlimeCallerBuffer/SlimeAbiError without defining them"
    );
}

#[test]
fn check_abi_compatibility_and_wasm32_header_compile() {
    let mut base = ExportModule::new("compat_mod");
    let st = base.add_struct(AbiStruct {
        name: "Rec".to_owned(),
        fields: vec![
            AbiField { name: "a".to_owned(), ty: AbiType::U8, doc: None },
            AbiField { name: "b".to_owned(), ty: AbiType::Usize, doc: None },
        ],
        doc: None,
    });
    let en = base.add_enum(AbiEnum {
        name: "Code".to_owned(),
        variants: vec![
            AbiEnumVariant { name: "Ok".to_owned(), payload: None, tag: 0 },
            AbiEnumVariant { name: "Err".to_owned(), payload: Some(AbiType::I32), tag: 1 },
        ],
        doc: None,
    });
    base.add_function(AbiFunc {
        name: "step".to_owned(),
        export_symbol: "compat_step".to_owned(),
        params: vec![
            AbiParam { name: "r".to_owned(), ty: AbiType::Struct(st) },
            AbiParam { name: "cb".to_owned(), ty: AbiType::Callback {
                params: vec![AbiType::I32], ret: Box::new(AbiType::Void), thread_safe: true, reentrant: false
            } },
        ],
        ret: AbiType::Enum(en),
        no_alloc: true,
        doc: None,
    });
    assert!(check_abi_compatibility(&base, &base, TargetAbi::NATIVE64).is_ok());

    let mut drop_no_alloc = base.clone();
    drop_no_alloc.functions[0].no_alloc = false;
    assert!(check_abi_compatibility(&base, &drop_no_alloc, TargetAbi::NATIVE64).is_err());

    let mut flip_ts = base.clone();
    flip_ts.functions[0].params[1].ty = AbiType::Callback {
        params: vec![AbiType::I32], ret: Box::new(AbiType::Void), thread_safe: false, reentrant: false,
    };
    assert!(check_abi_compatibility(&base, &flip_ts, TargetAbi::NATIVE64).is_err());

    let mut reorder = base.clone();
    reorder.structs[0].fields.swap(0, 1);
    assert!(check_abi_compatibility(&base, &reorder, TargetAbi::NATIVE64).is_err());

    let mut retag = base.clone();
    retag.enums[0].variants[1].tag = 99;
    assert!(check_abi_compatibility(&base, &retag, TargetAbi::NATIVE64).is_err());

    let w32_hdr = emit_c_header(
        &base,
        &CEmitOptions {
            target: TargetAbi::WASM32,
            include_runtime_header: false,
            emit_static_asserts: true,
        },
    )
    .unwrap();
    let res = compile_with(
        "clang",
        &["--target=wasm32-unknown-unknown", "-std=c11", "-Wall", "-Wextra", "-Werror", "-pedantic"],
        &w32_hdr,
        "c",
        "w32_hdr",
    );
    assert!(res.is_ok(), "wasm32 emitted header failed:\n{}", res.unwrap_err());
}

#[test]
fn emit_c_header_rejects_macro_collision_with_abi_version_macro() {
    let mut m = ExportModule::new("ver");
    m.add_enum(AbiEnum {
        name: "Bad".to_owned(),
        variants: vec![AbiEnumVariant {
            name: "X".to_owned(),
            payload: None,
            tag: 0,
        }],
        doc: None,
    });
    let mut m2 = ExportModule::new("mod");
    m2.add_function(AbiFunc {
        name: "SLIME_MOD_ABI_VERSION".to_owned(),
        export_symbol: "SLIME_MOD_ABI_VERSION".to_owned(),
        params: vec![],
        ret: AbiType::Void,
        no_alloc: false,
        doc: None,
    });
    let res = emit_c_header(&m2, &CEmitOptions::default());
    assert!(
        res.is_err(),
        "DEFECT: emit_c_header allows function symbol colliding with emitted SLIME_MOD_ABI_VERSION macro"
    );
    assert!(emit_c_header(&m, &CEmitOptions::default()).is_ok());
}
