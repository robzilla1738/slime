//! Blind adversarial tests for Wave 1G P05 & P07 (`slime-interop`).
//! Written by reviewer-aspen (helium-aspen) before reading w1g_p05_p07.rs.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use slime_interop::abi::{AbiFunc, AbiParam, AbiType, ExportModule};
use slime_interop::bind::{bind_header_to_package, BindOptions, VariadicWrapperSpec};
use slime_interop::cpp_bind::parse_cpp_ast_summary;
use slime_interop::kotlin_emit::{emit_kotlin_package, KotlinEmitOptions};
use slime_interop::rust_bind::{bind_rust_crate_from_json, RustBindOptions};

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).expect("clock").as_nanos();
    let d = std::env::temp_dir().join(format!("slime_w1g_aspen_{tag}_{}_{nanos}", std::process::id()));
    fs::create_dir_all(&d).expect("mkdir");
    d
}

fn rustdoc_fn_entry(id: u32, name: &str, crate_id: u32) -> String {
    format!(
        r#"{{"id":{id},"crate_id":{crate_id},"name":"{name}","visibility":"public","inner":{{"function":{{"sig":{{"inputs":[["x",{{"primitive":"i32"}}]], "output":{{"primitive":"i32"}}, "is_c_variadic":false}},"generics":{{"params":[],"where_predicates":[]}},"header":{{"is_const":false,"is_unsafe":false,"is_async":false,"abi":"Rust"}}}}}}}}"#
    )
}

fn reexport_doc(self_name: &str, ext_name: &str, use_id: u32, target_id: u32, vis: &str) -> String {
    let fn_json = rustdoc_fn_entry(target_id, "f", 1);
    format!(
        r#"{{"root":0,"format_version":53,"index":{{"0":{{"id":0,"crate_id":0,"name":"{self_name}","visibility":"public","inner":{{"module":{{"is_crate":true,"items":[{use_id}]}}}}}},"{use_id}":{{"id":{use_id},"crate_id":0,"name":null,"visibility":"{vis}","inner":{{"use":{{"source":"{ext_name}::f","name":"f","id":{target_id},"is_glob":false}}}}}},"{target_id}":{fn_json}}},"paths":{{"{target_id}":{{"crate_id":1,"path":["{ext_name}","f"],"kind":"function"}}}},"external_crates":{{"1":{{"name":"{ext_name}"}}}}}}"#
    )
}

#[test]
fn p05_cyclic_and_private_reexports_fail_safely() {
    // Cyclic 3-crate `pub use`: A::f -> B::f -> C::f -> A::f must terminate cleanly
    let root_doc = reexport_doc("crate_a", "crate_b", 1, 100, "public");
    let b_doc = reexport_doc("crate_b", "crate_c", 2, 200, "public");
    let c_doc = reexport_doc("crate_c", "crate_a", 3, 300, "public");
    let mut deps = BTreeMap::new();
    deps.insert("crate_b".to_owned(), b_doc);
    deps.insert("crate_c".to_owned(), c_doc);
    let opts = RustBindOptions {
        package_name: Some("crate_a".to_owned()),
        dep_jsons: deps,
        ..RustBindOptions::default()
    };
    let cyc = bind_rust_crate_from_json(&root_doc, &opts).expect("cyclic pub use must not hang/panic");
    assert!(
        !cyc.slime_lib.contains("pub fn f("),
        "cyclic pub use must not fabricate wrapper:\n{}",
        cyc.slime_lib
    );

    // Private intermediate `use` in crate_b must not leak as public
    let b_priv = reexport_doc("crate_b", "crate_c", 2, 200, "default");
    let c_leaf = format!(
        r#"{{"root":0,"format_version":53,"index":{{"0":{{"id":0,"crate_id":0,"name":"crate_c","visibility":"public","inner":{{"module":{{"is_crate":true,"items":[3]}}}}}},"3":{}}},"paths":{{}},"external_crates":{{}}}}"#,
        rustdoc_fn_entry(3, "f", 0)
    );
    let mut deps_priv = BTreeMap::new();
    deps_priv.insert("crate_b".to_owned(), b_priv);
    deps_priv.insert("crate_c".to_owned(), c_leaf);
    let opts_priv = RustBindOptions {
        package_name: Some("crate_a".to_owned()),
        dep_jsons: deps_priv,
        ..RustBindOptions::default()
    };
    let priv_res = bind_rust_crate_from_json(&root_doc, &opts_priv).expect("private intermediate use");
    assert!(
        !priv_res.slime_lib.contains("pub fn f("),
        "private intermediate `use` leaked as public:\n{}",
        priv_res.slime_lib
    );
}

#[test]
fn p07_kotlin_rejects_borrowed_str_callback_ret_and_cleans_local_refs() {
    let mut bad_mod = ExportModule { name: "bad_cb".to_owned(), ..ExportModule::default() };
    bad_mod.functions.push(AbiFunc {
        name: "register_bad".to_owned(),
        export_symbol: "bad_cb_register_bad".to_owned(),
        params: vec![AbiParam {
            name: "cb".to_owned(),
            ty: AbiType::Callback {
                params: vec![AbiType::Str],
                ret: Box::new(AbiType::Str),
                thread_safe: false,
                reentrant: false,
            },
        }],
        ret: AbiType::Void,
        no_alloc: false,
        doc: None,
    });
    assert!(
        emit_kotlin_package(&bad_mod, &KotlinEmitOptions::default()).is_err(),
        "Java->C callback returning borrowed Str must fail closed!"
    );

    let mut ok_mod = ExportModule { name: "ok_cb".to_owned(), ..ExportModule::default() };
    ok_mod.functions.push(AbiFunc {
        name: "register_ok".to_owned(),
        export_symbol: "ok_cb_register_ok".to_owned(),
        params: vec![AbiParam {
            name: "cb".to_owned(),
            ty: AbiType::Callback {
                params: vec![AbiType::Str],
                ret: Box::new(AbiType::Void),
                thread_safe: false,
                reentrant: false,
            },
        }],
        ret: AbiType::Void,
        no_alloc: false,
        doc: None,
    });
    let ok_out = emit_kotlin_package(&ok_mod, &KotlinEmitOptions::default())
        .expect("valid Str callback param should emit");
    assert!(ok_out.jni_c_src.contains("DeleteLocalRef(env, _jarg0)"));

    let mut ret_mod = ExportModule { name: "ret_cb".to_owned(), ..ExportModule::default() };
    ret_mod.functions.push(AbiFunc {
        name: "make_cb".to_owned(),
        export_symbol: "ret_cb_make_cb".to_owned(),
        params: vec![],
        ret: AbiType::Callback {
            params: vec![AbiType::Str],
            ret: Box::new(AbiType::Str),
            thread_safe: false,
            reentrant: false,
        },
        no_alloc: false,
        doc: None,
    });
    let ret_out = emit_kotlin_package(&ret_mod, &KotlinEmitOptions::default())
        .expect("returned native Str->Str callback should emit");
    assert!(ret_out.jni_c_src.contains("slime_jni_tmp_free(&_tmp)"));
    assert!(ret_out.jni_c_src.contains("slime_jni_str_from_c"));
}

#[test]
fn p07_variadic_rejects_bad_spec_and_cpp_static_has_no_self() {
    let dir = temp_dir("var");
    let hdr = dir.join("v.h");
    let out = dir.join("pkg");
    fs::write(&hdr, "int vsum(int count, ...);\n").expect("write hdr");
    let mut opts = BindOptions::new(hdr.clone(), "var_bad", out);
    opts.variadic_trampolines = vec![VariadicWrapperSpec {
        c_symbol: "nonexistent_fn".to_owned(),
        wrapper_name: "vsum_2".to_owned(),
        extra_args: vec![],
    }];
    assert!(bind_header_to_package(&opts).is_err(), "variadic spec for missing fn must fail");

    let hdr_str = hdr.to_string_lossy().replace('\\', "\\\\");
    let ast = format!(
        r#"{{
        "kind": "TranslationUnitDecl",
        "inner": [{{
            "kind": "CXXRecordDecl",
            "loc": {{ "file": "{hdr_str}" }},
            "name": "MathBox",
            "tagUsed": "struct",
            "completeDefinition": true,
            "inner": [{{
                "kind": "CXXMethodDecl",
                "loc": {{ "file": "{hdr_str}" }},
                "name": "add_static",
                "storageClass": "static",
                "type": {{ "qualType": "int (int, int)" }},
                "inner": [
                    {{ "kind": "ParmVarDecl", "name": "a", "type": {{ "qualType": "int" }} }},
                    {{ "kind": "ParmVarDecl", "name": "b", "type": {{ "qualType": "int" }} }}
                ]
            }}]
        }}]
    }}"#
    );
    let res = parse_cpp_ast_summary(&ast, &hdr, "m", "c++17").expect("parse cpp static method");
    let _ = fs::remove_dir_all(&dir);
    assert!(res.c_shim_cpp.contains("MathBox::add_static("), "missing static call:\n{}", res.c_shim_cpp);
    assert!(!res.c_shim_cpp.contains("static_cast<MathBox *>(self)->add_static"), "static method used self");
    assert!(!res.slime_source.contains("self_ptr"), "static method Slime decl must omit self_ptr");
}
