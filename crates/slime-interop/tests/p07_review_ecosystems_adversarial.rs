//! Blind adversarial review tests for P07 multi-ecosystem emitters, C++ bind,
//! union/ownership debug shims, and sandbox shim validation.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use slime_interop::bind::{
    emit_ownership_debug_shim, emit_union_accessors, BoundField, BoundFunc, BoundHeader,
    BoundParam, CType, LinearHandlePair, StructLayoutInfo, BoundStruct,
};
use slime_interop::c_emit::{emit_c_header, emit_cpp_header, CEmitOptions};
use slime_interop::c_sandbox::{emit_sandbox_shim, SandboxPolicy};
use slime_interop::cpp_bind::{parse_cpp_ast_summary, is_zero_copy_cpp_container};
use slime_interop::csharp_emit::{emit_csharp_package, CSharpEmitOptions};
use slime_interop::go_emit::{emit_go_package, GoEmitOptions};
use slime_interop::kotlin_emit::{emit_kotlin_package, KotlinEmitOptions};
use slime_interop::python_emit::{emit_python_package, PythonEmitOptions};
use slime_interop::swift_emit::{emit_module_map, emit_swift_wrapper, SwiftEmitOptions};
use slime_interop::ts_emit::{emit_mjs_wrapper, emit_ts_declarations, TsEmitOptions};
use slime_interop::wit_emit::{emit_wit_interface, WitEmitOptions};
use slime_interop::audit::AuditFidelity;
use slime_interop::{
    AbiEnum, AbiEnumVariant, AbiField, AbiFunc, AbiParam, AbiStruct, AbiType, BudgetDecl, EnumId,
    ExportModule, HandleId, OpaqueHandle, Passing, StructId,
};

fn tmp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("slime_p07_rev_{}_{}_{}", tag, std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).expect("clock").as_nanos()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir");
    d
}

fn sample_envelope_module() -> ExportModule {
    ExportModule {
        name: "p07env".to_owned(),
        doc: None,
        structs: vec![],
        enums: vec![],
        handles: vec![],
        budget: BudgetDecl::default(),
        c_name_spans: Default::default(),
        functions: vec![AbiFunc {
            name: "process".to_owned(),
            export_symbol: "p07env_process".to_owned(),
            no_alloc: false,
            doc: None,
            params: vec![
                AbiParam { name: "err".to_owned(), ty: AbiType::AbiError },
                AbiParam { name: "cbuf".to_owned(), ty: AbiType::CallerBuffer },
                AbiParam { name: "obuf".to_owned(), ty: AbiType::OwnedBuffer },
                AbiParam {
                    name: "cb".to_owned(),
                    ty: AbiType::Callback {
                        params: vec![AbiType::I32],
                        ret: Box::new(AbiType::I32),
                        thread_safe: true,
                        reentrant: false,
                    },
                },
            ],
            ret: AbiType::AbiError,
        }],
    }
}

fn sample_rich_module() -> ExportModule {
    ExportModule {
        name: "p07_rich".to_owned(),
        doc: None,
        structs: vec![
            AbiStruct {
                name: "Outer".to_owned(),
                doc: None,
                fields: vec![AbiField { name: "inner".to_owned(), doc: None, ty: AbiType::Struct(StructId(1)) }],
            },
            AbiStruct {
                name: "Inner".to_owned(),
                doc: None,
                fields: vec![AbiField { name: "x".to_owned(), doc: None, ty: AbiType::I32 }],
            },
        ],
        enums: vec![AbiEnum {
            name: "Payload".to_owned(),
            doc: None,
            variants: vec![
                AbiEnumVariant { name: "Empty".to_owned(), tag: 0, payload: None },
                AbiEnumVariant { name: "Num".to_owned(), tag: 1, payload: Some(AbiType::I64) },
            ],
        }],
        handles: vec![OpaqueHandle {
            name: "Sess".to_owned(),
            doc: None,
            destroy_symbol: "p07_rich_sess_destroy".to_owned(),
        }],
        budget: BudgetDecl::default(),
        c_name_spans: Default::default(),
        functions: vec![
            AbiFunc {
                name: "make_sess".to_owned(),
                export_symbol: "p07_rich_make_sess".to_owned(),
                no_alloc: false,
                doc: None,
                params: vec![],
                ret: AbiType::Handle(HandleId(0)),
            },
            AbiFunc {
                name: "eval_payload".to_owned(),
                export_symbol: "p07_rich_eval_payload".to_owned(),
                no_alloc: false,
                doc: None,
                params: vec![AbiParam { name: "p".to_owned(), ty: AbiType::Enum(EnumId(0)) }],
                ret: AbiType::Result { ok: Box::new(AbiType::I32), err: Box::new(AbiType::Void) },
            },
        ],
    }
}

#[test]
fn adv_swift_envelopes_and_alignment_validation() {
    let m = sample_envelope_module();
    let dir = tmp_dir("swift_env");
    let hdr = emit_c_header(&m, &CEmitOptions::default()).expect("c hdr");
    let mm = emit_module_map("SlimeEnvC", "p07env.h");
    let sw = emit_swift_wrapper(
        &m,
        &SwiftEmitOptions { c_module_name: "SlimeEnvC".to_owned(), ..SwiftEmitOptions::default() },
        |_, _| Passing::Value,
        |_| None,
    )
    .expect("swift");
    fs::write(dir.join("p07env.h"), &hdr).expect("write");
    fs::write(dir.join("module.modulemap"), &mm).expect("write");
    fs::write(dir.join("P07env.swift"), &sw).expect("write");

    let out = Command::new("swiftc")
        .args(["-typecheck", "-I"])
        .arg(&dir)
        .arg(dir.join("P07env.swift"))
        .output()
        .expect("swiftc must exist");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "DEFECT: generated Swift for ABI v1 envelopes fails to typecheck:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn adv_swift_rejects_bad_native_handle_alignment() {
    let hm = ExportModule {
        name: "badalign".to_owned(),
        doc: None,
        structs: vec![],
        enums: vec![],
        handles: vec![OpaqueHandle {
            name: "H".to_owned(),
            doc: None,
            destroy_symbol: "badalign_h_destroy".to_owned(),
        }],
        budget: BudgetDecl::default(),
        c_name_spans: Default::default(),
        functions: vec![],
    };
    assert!(
        emit_swift_wrapper(&hm, &SwiftEmitOptions::default(), |_, _| Passing::Value, |_| Some((5, 4))).is_err(),
        "DEFECT: emit_swift_wrapper accepted native handle size=5 align=4 (size % align != 0)"
    );
    assert!(
        emit_swift_wrapper(&hm, &SwiftEmitOptions::default(), |_, _| Passing::Value, |_| Some((8, 3))).is_err(),
        "DEFECT: emit_swift_wrapper accepted non-power-of-two native handle align=3"
    );
}

#[test]
fn adv_ts_abi_error_and_owned_buffer_read_fidelity() {
    let m = ExportModule {
        name: "tsenv".to_owned(),
        doc: None,
        structs: vec![],
        enums: vec![],
        handles: vec![],
        budget: BudgetDecl::default(),
        c_name_spans: Default::default(),
        functions: vec![
            AbiFunc {
                name: "get_owned".to_owned(),
                export_symbol: "tsenv_get_owned".to_owned(),
                no_alloc: false,
                doc: None,
                params: vec![],
                ret: AbiType::OwnedBuffer,
            },
            AbiFunc {
                name: "get_err".to_owned(),
                export_symbol: "tsenv_get_err".to_owned(),
                no_alloc: false,
                doc: None,
                params: vec![],
                ret: AbiType::AbiError,
            },
        ],
    };
    let dts = emit_ts_declarations(&m, &TsEmitOptions::default()).expect("dts");
    let mjs = emit_mjs_wrapper(&m, &TsEmitOptions::default()).expect("mjs");
    assert!(dts.contains("export interface SlimeOwnedBuffer"));
    assert!(mjs.contains("ownerId") && mjs.contains("freed"), "write should reference fields");
    // Check read path for OwnedBuffer actually populates len/cap/align/ownerId/freed (not just { ptr }).
    assert!(
        !mjs.contains("return ({ ptr: dv.getUint32(_retPtr, true) });"),
        "DEFECT: ts_emit drops len/cap/align/ownerId/freed when reading OwnedBuffer return:\n{mjs}"
    );
    // Check _readAbiErrorEnv decodes message string rather than hardcoding empty string.
    assert!(
        !mjs.contains("message: \"\""),
        "DEFECT: ts_emit _readAbiErrorEnv hardcodes message: \"\" instead of reading SlimeStr"
    );
}

#[test]
fn adv_python_buffer_type_validation_and_forward_struct_and_keywords() {
    // 1. Wrong element type passed as [i32] must NOT silently treat 40 bytes as 40 i32s (4x overread).
    let m = ExportModule {
        name: "pyslice".to_owned(),
        doc: None,
        structs: vec![],
        enums: vec![],
        handles: vec![],
        budget: BudgetDecl::default(),
        c_name_spans: Default::default(),
        functions: vec![AbiFunc {
            name: "sum_i32".to_owned(),
            export_symbol: "pyslice_sum_i32".to_owned(),
            no_alloc: false,
            doc: None,
            params: vec![AbiParam {
                name: "xs".to_owned(),
                ty: AbiType::Slice { elem: Box::new(AbiType::I32), mutable: false },
            }],
            ret: AbiType::Usize,
        }],
    };
    let dir = tmp_dir("py_slice");
    let hdr = emit_c_header(&m, &CEmitOptions::default()).expect("c hdr");
    let c_src = r#"
#include "pyslice.h"
size_t pyslice_sum_i32(SlimeSlice_I32 xs) { return xs.len; }
"#;
    fs::write(dir.join("pyslice.h"), hdr).expect("write");
    fs::write(dir.join("pyslice.c"), c_src).expect("write");
    let mut cc_cmd = Command::new("clang");
    cc_cmd.args(["-std=c11", "-O2", "-shared"]);
    if cfg!(windows) {
        cc_cmd.arg("-Wl,/EXPORT:pyslice_sum_i32");
    } else {
        cc_cmd.arg("-fPIC");
    }
    let pyslice_lib = dir.join(if cfg!(target_os = "macos") {
        "libpyslice.dylib"
    } else if cfg!(windows) {
        "pyslice.dll"
    } else {
        "libpyslice.so"
    });
    let cc = cc_cmd
        .arg(dir.join("pyslice.c"))
        .arg("-o")
        .arg(&pyslice_lib)
        .output()
        .expect("clang");
    assert!(cc.status.success(), "{}", String::from_utf8_lossy(&cc.stderr));

    let pkg = emit_python_package(&m, &PythonEmitOptions::default()).expect("py pkg");
    let pkg_dir = dir.join("slime_pyslice");
    fs::create_dir_all(&pkg_dir).expect("mkdir");
    fs::write(pkg_dir.join("__init__.py"), &pkg.init_py).expect("write");
    fs::write(pkg_dir.join("_native.py"), &pkg.native_py).expect("write");

    let driver = r#"
import sys
sys.path.insert(0, sys.argv[1])
from slime_pyslice import PysliceClient
c = PysliceClient(sys.argv[2])
bad = bytearray(40)  # 40 bytes = 10 i32s, NOT 40 i32s!
try:
    got = c.sum_i32(bad)
except Exception as e:
    print(f"REJECTED:{e}")
    sys.exit(0)
if got != 10:
    print(f"OVERREAD:got={got},expected=10_or_error")
    sys.exit(2)
"#;
    let run = Command::new("python3")
        .arg("-c")
        .arg(driver)
        .arg(&dir)
        .arg(&pyslice_lib)
        .output()
        .expect("python3");
    let stdout = String::from_utf8_lossy(&run.stdout);
    let _ = fs::remove_dir_all(&dir);
    assert!(
        run.status.success(),
        "DEFECT: python_emit passed bytearray(40) as [i32] causing 4x buffer overread! stdout={stdout} stderr={}",
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn adv_python_forward_struct_and_keyword_and_payload_enum() {
    let m = sample_rich_module();
    let rich_pkg = emit_python_package(&m, &PythonEmitOptions::default())
        .expect("python_emit now supports payload enum and Result");
    assert!(rich_pkg.native_py.contains("ctypes.Union") && rich_pkg.native_py.contains("is_ok"));
    let mut fwd = m;
    fwd.enums.clear();
    fwd.functions.retain(|f| f.name != "eval_payload");
    let pkg = emit_python_package(&fwd, &PythonEmitOptions::default()).expect("py fwd");
    let dir = tmp_dir("py_rich");
    fs::write(dir.join("mod.py"), &pkg.native_py).expect("write");
    let run = Command::new("python3")
        .args(["-c", "import importlib.util, sys; s=importlib.util.spec_from_file_location('m', sys.argv[1]); mod=importlib.util.module_from_spec(s); s.loader.exec_module(mod); assert mod.Outer._fields_[0][1] is mod.Inner"])
        .arg(dir.join("mod.py"))
        .output()
        .expect("python3");
    let stderr = String::from_utf8_lossy(&run.stderr);
    let _ = fs::remove_dir_all(&dir);
    assert!(
        run.status.success(),
        "DEFECT: python_emit fails to import struct Outer referencing later struct Inner:\n{stderr}"
    );
}

#[test]
fn adv_go_handle_return_and_keyword_compile() {
    let m = ExportModule {
        name: "goh".to_owned(),
        doc: None,
        structs: vec![],
        enums: vec![],
        handles: vec![OpaqueHandle {
            name: "Sess".to_owned(),
            doc: None,
            destroy_symbol: "goh_sess_destroy".to_owned(),
        }],
        budget: BudgetDecl::default(),
        c_name_spans: Default::default(),
        functions: vec![AbiFunc {
            name: "create_sess".to_owned(),
            export_symbol: "goh_create_sess".to_owned(),
            no_alloc: false,
            doc: None,
            params: vec![],
            ret: AbiType::Handle(HandleId(0)),
        }],
    };
    let dir = tmp_dir("go_handle");
    let hdr = emit_c_header(&m, &CEmitOptions::default()).expect("c hdr");
    let go = emit_go_package(&m, &GoEmitOptions::default()).expect("go pkg");
    fs::write(dir.join("goh.h"), hdr).expect("write");
    fs::write(dir.join("go.mod"), go.go_mod).expect("write");
    fs::write(dir.join("goh.go"), &go.go_src).expect("write");
    let out = Command::new("go")
        .arg("vet")
        .arg("./...")
        .current_dir(&dir)
        .output()
        .expect("go vet");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "DEFECT: go_emit fails to compile handle-returning function:\n{}\n---\n{}",
        String::from_utf8_lossy(&out.stderr),
        go.go_src
    );
}

#[test]
fn adv_kotlin_jni_non_direct_buffer_and_underscore_symbol_and_mutf8() {
    let m = ExportModule {
        name: "kt_mod".to_owned(),
        doc: None,
        structs: vec![],
        enums: vec![],
        handles: vec![],
        budget: BudgetDecl::default(),
        c_name_spans: Default::default(),
        functions: vec![
            AbiFunc {
                name: "buf_len".to_owned(),
                export_symbol: "kt_mod_buf_len".to_owned(),
                no_alloc: false,
                doc: None,
                params: vec![AbiParam {
                    name: "b".to_owned(),
                    ty: AbiType::Slice { elem: Box::new(AbiType::I32), mutable: false },
                }],
                ret: AbiType::Usize,
            },
            AbiFunc {
                name: "str_check".to_owned(),
                export_symbol: "kt_mod_str_check".to_owned(),
                no_alloc: false,
                doc: None,
                params: vec![AbiParam { name: "s".to_owned(), ty: AbiType::Str }],
                ret: AbiType::I32,
            },
        ],
    };
    let kt = emit_kotlin_package(
        &m,
        &KotlinEmitOptions { jvm_package: "com.my_pkg".to_owned(), ..KotlinEmitOptions::default() },
    )
    .expect("kotlin pkg");
    // 1. JNI underscore escaping in package/class name must replace `_` with `_1`.
    assert!(
        kt.jni_c_src.contains("Java_com_my_1pkg_KtModJni_buf_1len"),
        "DEFECT: kotlin_emit JNI symbol missing `_1` escape for underscore in package name:\n{}",
        kt.jni_c_src
    );
    // 2. Non-direct ByteBuffer must be rejected rather than silently passing { NULL, 0 }.
    assert!(
        kt.jni_c_src.contains("ThrowNew") || kt.jni_c_src.contains("IllegalArgumentException") || kt.jni_c_src.contains("_cap_b < 0"),
        "DEFECT: kotlin_emit JNI silently turns non-direct ByteBuffer into NULL/0 slice"
    );
}

#[test]
fn adv_csharp_emits_no_safe_span_wrapper_and_corrupts_enums() {
    let m = sample_rich_module();
    let rich_cs = emit_csharp_package(&m, &CSharpEmitOptions::default())
        .expect("csharp_emit now supports payload enum and Result");
    assert!(rich_cs.cs_src.contains("LayoutKind.Explicit") && rich_cs.cs_src.contains("IsOk"));
    let slice_mod = ExportModule {
        name: "csslice".to_owned(),
        doc: None,
        structs: vec![],
        enums: vec![],
        handles: vec![],
        budget: BudgetDecl::default(),
        c_name_spans: Default::default(),
        functions: vec![AbiFunc {
            name: "scale".to_owned(),
            export_symbol: "csslice_scale".to_owned(),
            no_alloc: true,
            doc: None,
            params: vec![AbiParam {
                name: "xs".to_owned(),
                ty: AbiType::Slice { elem: Box::new(AbiType::I32), mutable: true },
            }],
            ret: AbiType::Void,
        }],
    };
    let cs = emit_csharp_package(&slice_mod, &CSharpEmitOptions::default()).expect("cs pkg");
    assert!(cs.cs_src.contains("ScaleSpan(Span<int> xs)") && cs.cs_src.contains("fixed (int*"));
}

#[test]
fn adv_wit_syntax_edge_cases_and_collisions() {
    let m = ExportModule {
        name: "wit_edge".to_owned(),
        doc: None,
        structs: vec![AbiStruct {
            name: "Pair".to_owned(),
            doc: None,
            fields: vec![
                AbiField { name: "foo_bar".to_owned(), doc: None, ty: AbiType::I32 },
                AbiField { name: "fooBar".to_owned(), doc: None, ty: AbiType::I32 },
                AbiField { name: "type".to_owned(), doc: None, ty: AbiType::I32 },
            ],
        }],
        enums: vec![],
        handles: vec![],
        budget: BudgetDecl::default(),
        c_name_spans: Default::default(),
        functions: vec![
            AbiFunc {
                name: "unit_res".to_owned(),
                export_symbol: "wit_edge_unit_res".to_owned(),
                no_alloc: false,
                doc: None,
                params: vec![],
                ret: AbiType::Result { ok: Box::new(AbiType::Void), err: Box::new(AbiType::Void) },
            },
            AbiFunc {
                name: "ok_res".to_owned(),
                export_symbol: "wit_edge_ok_res".to_owned(),
                no_alloc: false,
                doc: None,
                params: vec![],
                ret: AbiType::Result { ok: Box::new(AbiType::I32), err: Box::new(AbiType::Void) },
            },
        ],
    };
    assert!(
        emit_wit_interface(&m, &WitEmitOptions::default()).is_err(),
        "DEFECT: wit_emit silently collided `foo_bar` and `fooBar`"
    );
    let mut valid = m;
    valid.structs[0].fields.remove(1);
    let wit = emit_wit_interface(&valid, &WitEmitOptions::default()).expect("wit");
    assert!(
        !wit.contains("result<_, _>") && !wit.contains("result<s32, _>"),
        "DEFECT: wit_emit emits invalid WIT syntax `result<_, _>` / `result<s32, _>`:\n{wit}"
    );
    assert!(wit.contains("-> result;") && wit.contains("-> result<s32>;"), "{wit}");
    assert!(
        wit.contains("%type:"),
        "DEFECT: wit_emit failed to escape WIT keyword field `type`:\n{wit}"
    );
}

#[test]
fn adv_cpp_bind_rejects_garbage_and_emits_real_shim_and_handles_template_commas() {
    let dir = tmp_dir("cpp_bind");
    let hdr = dir.join("api.hpp");
    let bad = parse_cpp_ast_summary("not valid json {{{", &hdr, "demo", "c++17");
    assert!(
        bad.is_err(),
        "DEFECT: cpp_bind::parse_cpp_ast_summary accepts invalid non-JSON input with Ok()"
    );

    let fake_ast = r#"{
  "kind": "TranslationUnitDecl",
  "inner": [
    {
      "kind": "CXXRecordDecl",
      "loc": { "file": "sub/api.hpp" },
      "name": "Leaked"
    },
    {
      "kind": "FunctionDecl",
      "loc": { "file": "api.hpp" },
      "name": "lookup",
      "type": { "qualType": "int (const std::map<int, int> &, std::string_view)" }
    }
  ]
}"#;
    let bound = parse_cpp_ast_summary(fake_ast, std::path::Path::new("api.hpp"), "demo", "c++17").expect("parse cpp");
    assert!(
        bound.classes.is_empty(),
        "DEFECT: cpp_bind leaked `sub/api.hpp` class into `api.hpp`"
    );
    assert_eq!(
        bound.functions.len(), 1, "expected lookup function"
    );
    assert_eq!(
        bound.functions[0].params.len(), 2,
        "DEFECT: cpp_bind split template comma inside `std::map<int, int>`: {:?}",
        bound.functions[0].params
    );
    assert!(
        bound.c_shim_cpp.contains("catch (...)"),
        "DEFECT: cpp_bind c_shim_cpp contains only comments, no real extern \"C\" wrapper or catch (...):\n{}",
        bound.c_shim_cpp
    );
    assert!(is_zero_copy_cpp_container("std::string_view"));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn adv_sandbox_shim_rejects_invalid_c_name() {
    let bad_mod = ExportModule {
        name: "bad-mod".to_owned(),
        doc: None,
        structs: vec![],
        enums: vec![],
        handles: vec![],
        budget: BudgetDecl::default(),
        c_name_spans: Default::default(),
        functions: vec![AbiFunc {
            name: "ping".to_owned(),
            export_symbol: "bad_mod_ping".to_owned(),
            no_alloc: false,
            doc: None,
            params: vec![],
            ret: AbiType::Void,
        }],
    };
    assert!(
        emit_sandbox_shim(&bad_mod, &SandboxPolicy::default()).is_err(),
        "DEFECT: emit_sandbox_shim accepted invalid C identifier module name `bad-mod`"
    );
}

#[test]
fn adv_union_accessors_and_ownership_debug_shim_not_stubs() {

    let bound = BoundHeader {
        source_header: "u.h".to_owned(),
        package_name: "a__b".to_owned(),
        capability_name: "AB".to_owned(),
        structs: vec![BoundStruct {
            name: "Val".to_owned(),
            is_union: true,
            is_opaque: false,
            layout: Some(StructLayoutInfo { size: 8, align: 8, trailing_padding: 0, complete: true }),
            fields: vec![
                BoundField { name: "i".to_owned(), ty: CType::I32, offset: 0, size: Some(4), padding_before: 0, is_bitfield: false, note: None },
                BoundField { name: "f".to_owned(), ty: CType::F64, offset: 0, size: Some(8), padding_before: 0, is_bitfield: false, note: None },
            ],
        }],
        enums: vec![],
        typedefs: vec![],
        constants: vec![],
        functions: vec![BoundFunc {
            name: "open_val".to_owned(),
            params: vec![BoundParam { name: "p".to_owned(), ty: CType::Ptr { const_pointee: false, pointee: Box::new(CType::Named("Val".to_owned())) } }],
            ret: CType::Ptr { const_pointee: false, pointee: Box::new(CType::Named("Val".to_owned())) },
            has_callback: false,
            has_mut_ptr: true,
            fidelity: AuditFidelity::BoundaryTainted,
            fidelity_reason: "mut ptr".to_owned(),
        }],
        linear_handles: vec![LinearHandlePair {
            wrapper_name: "ValHandle".to_owned(),
            handle_type: "Val".to_owned(),
            constructors: vec!["open_val".to_owned()],
            destructor: "close_val".to_owned(),
            pattern: "open/close".to_owned(),
        }],
        variadics: vec![],
        skipped: vec![],
    };
    let u = emit_union_accessors(&bound);
    assert!(
        u.contains("static inline") || u.contains("sizeof"),
        "DEFECT: emit_union_accessors emits comments only (no C11 accessor helpers):\n{u}"
    );
    let dbg = emit_ownership_debug_shim(&bound, "u.h");
    assert!(
        !dbg.contains("__B_H"),
        "DEFECT: emit_ownership_debug_shim emits reserved `__` macro guard:\n{dbg}"
    );
}

#[test]
fn adv_cpp_header_compile_and_zero_copy_cpp17_cpp20() {
    let m = ExportModule {
        name: "cppadv".to_owned(),
        doc: None,
        structs: vec![],
        enums: vec![],
        handles: vec![OpaqueHandle {
            name: "Obj".to_owned(),
            doc: None,
            destroy_symbol: "cppadv_obj_destroy".to_owned(),
        }],
        budget: BudgetDecl::default(),
        c_name_spans: Default::default(),
        functions: vec![AbiFunc {
            name: "sum_vec".to_owned(),
            export_symbol: "cppadv_sum_vec".to_owned(),
            no_alloc: false,
            doc: None,
            params: vec![
                AbiParam { name: "data".to_owned(), ty: AbiType::Slice { elem: Box::new(AbiType::I32), mutable: true } },
                AbiParam { name: "tag".to_owned(), ty: AbiType::Str },
            ],
            ret: AbiType::Usize,
        }],
    };
    let dir = tmp_dir("cpp_adv");
    let ch = emit_c_header(&m, &CEmitOptions::default()).expect("c hdr");
    let hpp = emit_cpp_header(&m, &CEmitOptions::default(), "cppadv.h").expect("cpp hdr");
    let main_cpp = r#"
#include "cppadv.hpp"
#include <cassert>
#include <cstdint>
#include <stdexcept>
#include <string>
#include <vector>

static uintptr_t last_data_ptr = 0;
static uintptr_t last_str_ptr = 0;
static int destroy_count = 0;

extern "C" void cppadv_obj_destroy(Obj h) { (void)h; destroy_count++; }
extern "C" size_t cppadv_sum_vec(SlimeMutSlice_I32 data, SlimeStr tag) {
    last_data_ptr = reinterpret_cast<uintptr_t>(data.ptr);
    last_str_ptr = reinterpret_cast<uintptr_t>(tag.ptr);
    return data.len + tag.len;
}

int main() {
    std::vector<int32_t> big(1000000, 7);
    std::string s = "hello";
    auto slice = slime::cppadv::to_mut_slice(big);
    auto st = slime::cppadv::to_slime_str(s);
    assert(cppadv_sum_vec(slice, st) == 1000005u);
    assert(last_data_ptr == reinterpret_cast<uintptr_t>(big.data()));
    assert(last_str_ptr == reinterpret_cast<uintptr_t>(s.data()));
    {
        slime::cppadv::ObjOwner h(Obj{42});
        slime::cppadv::ObjOwner h2(std::move(h));
        // Self-move assignment check
        slime::cppadv::ObjOwner *p = &h2;
        h2 = std::move(*p);
        assert(destroy_count == 0);
    }
    assert(destroy_count == 1);
    return 0;
}
"#;
    fs::write(dir.join("cppadv.h"), ch).expect("write");
    fs::write(dir.join("cppadv.hpp"), hpp).expect("write");
    fs::write(dir.join("main.cpp"), main_cpp).expect("write");
    for std_flag in ["-std=c++17", "-std=c++20"] {
        let bin = dir.join(format!("bin_{}{}", &std_flag[5..], if cfg!(windows) { ".exe" } else { "" }));
        let mut cc = Command::new("clang++");
        cc.args([std_flag, "-O2", "-Wall", "-Wextra", "-Werror", "-pedantic"]);
        if !cfg!(windows) {
            cc.args(["-fsanitize=address,undefined", "-fno-sanitize-recover=all"]);
        }
        let c = cc
            .arg(dir.join("main.cpp"))
            .arg("-o")
            .arg(&bin)
            .output()
            .expect("clang++");
        assert!(c.status.success(), "{std_flag} compile failed:\n{}", String::from_utf8_lossy(&c.stderr));
        let r = Command::new(&bin).output().expect("run");
        assert!(r.status.success(), "{std_flag} run failed:\n{}", String::from_utf8_lossy(&r.stderr));
    }
    let _ = fs::remove_dir_all(&dir);
}
