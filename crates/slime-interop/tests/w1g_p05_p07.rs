//! Wave 1G integration tests for P05 transitive `pub use` re-exports and P07
//! Kotlin non-scalar callbacks, wired variadic trampolines, and C++ templates.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use slime_interop::abi::{AbiFunc, AbiParam, AbiType, ExportModule, OpaqueHandle};
use slime_interop::bind::{bind_header_to_package, BindOptions, CType, VariadicWrapperSpec};
use slime_interop::cpp_bind::{bind_cpp_header, CppBindOptions};
use slime_interop::kotlin_emit::{emit_kotlin_package, KotlinEmitOptions};
use slime_interop::rust_bind::{bind_rust_crate_from_json, RustBindOptions};

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "slime_w1g_interop_{label}_{}_{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn kotlin_callback_supports_str_and_handle_and_rejects_borrowed_param_str_ret() {
    let mut m = ExportModule::new("w1g_cb");
    let handle = m.add_handle(OpaqueHandle {
        name: "Session".to_owned(),
        destroy_symbol: "w1g_session_drop".to_owned(),
        doc: None,
    });
    m.add_function(AbiFunc {
        name: "session_drop".to_owned(),
        export_symbol: "w1g_session_drop".to_owned(),
        params: vec![AbiParam {
            name: "s".to_owned(),
            ty: AbiType::Handle(handle),
        }],
        ret: AbiType::Void,
        no_alloc: false,
        doc: None,
    });
    m.add_function(AbiFunc {
        name: "register_hook".to_owned(),
        export_symbol: "w1g_register_hook".to_owned(),
        params: vec![AbiParam {
            name: "cb".to_owned(),
            ty: AbiType::Callback {
                params: vec![AbiType::Str, AbiType::Handle(handle)],
                ret: Box::new(AbiType::Handle(handle)),
                thread_safe: false,
                reentrant: false,
            },
        }],
        ret: AbiType::Void,
        no_alloc: false,
        doc: None,
    });
    m.add_function(AbiFunc {
        name: "get_formatter".to_owned(),
        export_symbol: "w1g_get_formatter".to_owned(),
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
    let opts = KotlinEmitOptions {
        jvm_package: "com.example.w1g".to_owned(),
        lib_name: "w1g_cb".to_owned(),
        version: "0.1.0".to_owned(),
    };
    let out = emit_kotlin_package(&m, &opts).expect("emit kotlin with Str/Handle callbacks");
    assert!(out.jni_c_src.contains("slime_jni_str_from_c(env, arg0)"), "{}", out.jni_c_src);
    assert!(out.jni_c_src.contains("DeleteLocalRef(env, _jarg0)"), "{}", out.jni_c_src);
    assert!(out.jni_c_src.contains("(Ljava/lang/String;J)J"), "{}", out.jni_c_src);
    assert!(out.jni_c_src.contains("slime_jni_str_to_c(env, arg0, &_sarg0, &_tmp)"), "{}", out.jni_c_src);
    assert!(out.jni_c_src.contains("slime_jni_tmp_free(&_tmp)"), "{}", out.jni_c_src);
    assert!(out.jni_c_src.contains("jstring _res = slime_jni_str_from_c(env, c->cb.fn("), "{}", out.jni_c_src);
    assert!(out.jni_c_src.contains("static jbyteArray slime_jni_utf8_bytes("), "{}", out.jni_c_src);
    assert!(out.jni_c_src.contains("static jstring slime_jni_str_from_c("), "{}", out.jni_c_src);
    assert!(out.jni_c_src.contains("static int slime_jni_str_to_c("), "{}", out.jni_c_src);
    assert!(out.java_jni_src.contains("long invoke(String arg0, long arg1);"), "{}", out.java_jni_src);
    assert!(out.java_jni_src.contains("String invoke(String arg0);"), "{}", out.java_jni_src);

    // Negative control: Java->C callback returning borrowed Str has no free contract.
    let mut bad_ret = ExportModule::new("w1g_cb_bad_ret");
    bad_ret.add_function(AbiFunc {
        name: "set_provider".to_owned(),
        export_symbol: "w1g_set_provider".to_owned(),
        params: vec![AbiParam {
            name: "cb".to_owned(),
            ty: AbiType::Callback {
                params: vec![],
                ret: Box::new(AbiType::Str),
                thread_safe: false,
                reentrant: false,
            },
        }],
        ret: AbiType::Void,
        no_alloc: false,
        doc: None,
    });
    assert!(emit_kotlin_package(&bad_ret, &opts).is_err());

    // Negative control: non-scalar/non-Str/non-Handle callback param stays rejected.
    let mut bad_slice = ExportModule::new("w1g_cb_bad_slice");
    bad_slice.add_function(AbiFunc {
        name: "set_bytes".to_owned(),
        export_symbol: "w1g_set_bytes".to_owned(),
        params: vec![AbiParam {
            name: "cb".to_owned(),
            ty: AbiType::Callback {
                params: vec![AbiType::Slice {
                    elem: Box::new(AbiType::U8),
                    mutable: false,
                }],
                ret: Box::new(AbiType::Void),
                thread_safe: false,
                reentrant: false,
            },
        }],
        ret: AbiType::Void,
        no_alloc: false,
        doc: None,
    });
    assert!(emit_kotlin_package(&bad_slice, &opts).is_err());
}

#[test]
fn bind_header_to_package_emits_and_runs_variadic_trampolines() {
    let tmp = TempDir::new("variadic");
    let hdr = tmp.0.join("vsum.h");
    fs::write(
        &hdr,
        "#pragma once\nint sum_ints(int count, ...);\n",
    )
    .expect("write header");
    let impl_c = tmp.0.join("vsum.c");
    fs::write(
        &impl_c,
        "#include <stdarg.h>\n#include \"vsum.h\"\nint sum_ints(int count, ...) { va_list ap; va_start(ap, count); int s = 0; for (int i = 0; i < count; ++i) s += va_arg(ap, int); va_end(ap); return s; }\n",
    )
    .expect("write impl");
    let pkg_dir = tmp.0.join("pkg");
    let mut opts = BindOptions::new(&hdr, "vsum", &pkg_dir);
    opts.variadic_trampolines.push(VariadicWrapperSpec {
        c_symbol: "sum_ints".to_owned(),
        wrapper_name: "sum_ints_2".to_owned(),
        extra_args: vec![CType::I32, CType::I32],
    });
    let bound = bind_header_to_package(&opts).expect("bind with variadic trampolines");
    let tramp_path = pkg_dir.join("variadic_shims.c");
    assert!(tramp_path.is_file(), "variadic_shims.c missing");
    assert!(bound.slime_source.contains("pub fn sum_ints_2(p0: i32, v0: i32, v1: i32) -> i32"));
    let lib_slime = fs::read_to_string(pkg_dir.join("src/lib.slime")).expect("read lib.slime");
    assert!(lib_slime.contains("pub fn sum_ints_2(p0: i32, v0: i32, v1: i32) -> i32"));

    let driver = tmp.0.join("driver.c");
    fs::write(
        &driver,
        "#include <assert.h>\nextern int sum_ints_2(int, int, int);\nint main(void) { assert(sum_ints_2(2, 19, 23) == 42); return 0; }\n",
    )
    .expect("write driver");
    let exe = tmp.0.join("driver");
    let cc = Command::new("clang")
        .args(["-std=c11", "-Wall", "-Wextra", "-Werror"])
        .arg(format!("-I{}", tmp.0.display()))
        .arg(&impl_c)
        .arg(&tramp_path)
        .arg(&driver)
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("run clang");
    assert!(cc.status.success(), "{}", String::from_utf8_lossy(&cc.stderr));
    let run = Command::new(&exe).output().expect("run driver");
    assert!(run.status.success());
}

#[test]
fn cpp_bind_handles_template_instantiation_static_and_throwing_methods() {
    let tmp = TempDir::new("cpp");
    let hdr = tmp.0.join("box.hpp");
    fs::write(
        &hdr,
        r#"#pragma once
#include <stdexcept>
template <typename T>
struct Box {
    T val;
    explicit Box(T v) : val(v) {}
    T get() const noexcept { return val; }
    T checked_div(T d) const {
        if (d == 0) throw std::runtime_error("div0");
        return val / d;
    }
    static T combine(T a, T b) noexcept { return a + b; }
};
template struct Box<int>;
"#,
    )
    .expect("write cpp header");
    let mut opts = CppBindOptions::new(&hdr, "cppbox");
    opts.std = "c++17".to_owned();
    let bound = bind_cpp_header(&opts).expect("bind cpp header");
    let box_int = bound
        .classes
        .iter()
        .find(|c| c.name == "Box<int>" && c.is_template_inst)
        .expect("Box<int> template instantiation");
    assert!(box_int.methods.iter().any(|m| m.name == "get" && m.is_const && m.is_noexcept && !m.is_static));
    assert!(box_int.methods.iter().any(|m| m.name == "checked_div" && !m.is_noexcept));
    assert!(box_int.methods.iter().any(|m| m.name == "combine" && m.is_static));
    assert!(bound.c_shim_cpp.contains("Box<int>::combine(arg0, arg1)"), "{}", bound.c_shim_cpp);
    assert!(bound.c_shim_cpp.contains("catch (...) { return SLIME_ABI_ERR_PANIC; }"), "{}", bound.c_shim_cpp);

    let shim_path = tmp.0.join("cppbox_shim.cpp");
    fs::write(&shim_path, &bound.c_shim_cpp).expect("write shim");
    let driver = tmp.0.join("driver.cpp");
    fs::write(
        &driver,
        r#"#include <cassert>
#include <cstdint>
#include "slime_abi_v1.h"
extern "C" {
    void *slime_cppbox_Box_int_new(int32_t v) noexcept;
    void slime_cppbox_Box_int_destroy(void *p) noexcept;
    int32_t slime_cppbox_Box_int_get(const void *self, int32_t *out) noexcept;
    int32_t slime_cppbox_Box_int_checked_div(const void *self, int32_t d, int32_t *out) noexcept;
    int32_t slime_cppbox_Box_int_combine(int32_t a, int32_t b, int32_t *out) noexcept;
}
int main() {
    void *b = slime_cppbox_Box_int_new(21);
    assert(b != nullptr);
    int32_t out = 0;
    assert(slime_cppbox_Box_int_get(b, &out) == SLIME_ABI_OK && out == 21);
    assert(slime_cppbox_Box_int_checked_div(b, 3, &out) == SLIME_ABI_OK && out == 7);
    assert(slime_cppbox_Box_int_checked_div(b, 0, &out) == SLIME_ABI_ERR_PANIC);
    assert(slime_cppbox_Box_int_combine(19, 23, &out) == SLIME_ABI_OK && out == 42);
    slime_cppbox_Box_int_destroy(b);
    return 0;
}
"#,
    )
    .expect("write cpp driver");
    let abi_inc = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../runtime/slime-rt-abi");
    let exe = tmp.0.join("cpp_driver");
    let cc = Command::new("clang++")
        .args(["-std=c++17", "-Wall", "-Wextra"])
        .arg(format!("-I{}", tmp.0.display()))
        .arg(format!("-I{}", abi_inc.display()))
        .arg(&shim_path)
        .arg(&driver)
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("run clang++");
    assert!(cc.status.success(), "{}", String::from_utf8_lossy(&cc.stderr));
    let run = Command::new(&exe).output().expect("run cpp driver");
    assert!(run.status.success());
}

#[test]
fn rust_bind_resolves_three_crate_transitive_pub_use_reexport() {
    let leaf_json = r#"{
        "format_version": 61,
        "root": 0,
        "crate_version": "0.1.0",
        "includes_private": false,
        "index": {
            "0": { "id": 0, "crate_id": 0, "name": "leaf", "visibility": "public", "inner": { "module": { "is_crate": true, "items": [1] } } },
            "1": { "id": 1, "crate_id": 0, "name": "leaf_add", "visibility": "public", "inner": { "function": { "sig": { "inputs": [["a", {"primitive":"i32"}], ["b", {"primitive":"i32"}]], "output": {"primitive":"i32"}, "is_c_variadic": false }, "generics": {"params":[],"where_predicates":[]}, "header": {"is_const":false,"is_unsafe":false,"is_async":false,"abi":"Rust"}, "has_body": true } } }
        },
        "paths": { "1": { "crate_id": 0, "path": ["leaf", "leaf_add"], "kind": "function" } },
        "external_crates": {}
    }"#;
    let mid_json = r#"{
        "format_version": 61,
        "root": 0,
        "crate_version": "0.1.0",
        "includes_private": false,
        "index": {
            "0": { "id": 0, "crate_id": 0, "name": "mid", "visibility": "public", "inner": { "module": { "is_crate": true, "items": [10] } } },
            "10": { "id": 10, "crate_id": 0, "visibility": "public", "inner": { "use": { "source": "leaf::leaf_add", "name": "mid_add", "id": 99, "is_glob": false } } }
        },
        "paths": { "99": { "crate_id": 1, "path": ["leaf", "leaf_add"], "kind": "function" } },
        "external_crates": { "1": { "name": "leaf" } }
    }"#;
    let root_json = r#"{
        "format_version": 61,
        "root": 0,
        "crate_version": "0.1.0",
        "includes_private": false,
        "index": {
            "0": { "id": 0, "crate_id": 0, "name": "root_facade", "visibility": "public", "inner": { "module": { "is_crate": true, "items": [20] } } },
            "20": { "id": 20, "crate_id": 0, "visibility": "public", "inner": { "use": { "source": "mid::mid_add", "name": "add", "id": 88, "is_glob": false } } }
        },
        "paths": { "88": { "crate_id": 1, "path": ["mid", "mid_add"], "kind": "function" } },
        "external_crates": { "1": { "name": "mid" } }
    }"#;
    let mut deps = BTreeMap::new();
    deps.insert("mid".to_owned(), mid_json.to_owned());
    deps.insert("leaf".to_owned(), leaf_json.to_owned());
    let bound = bind_rust_crate_from_json(
        root_json,
        &RustBindOptions {
            dep_jsons: deps,
            ..Default::default()
        },
    )
    .expect("three-crate pub use chain");
    assert!(
        bound.report.status == "wrapped_complete" || bound.report.status == "wrapped_with_diagnostics",
        "{}",
        bound.report.to_human()
    );
    assert!(bound.slime_lib.contains("add"), "{}", bound.slime_lib);
}
