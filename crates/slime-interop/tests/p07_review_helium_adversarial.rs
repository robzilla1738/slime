#![allow(clippy::unwrap_used, missing_docs)]

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use slime_interop::abi::{
    AbiEnum, AbiEnumVariant, AbiField, AbiFunc, AbiParam, AbiStruct, AbiType, BudgetDecl,
    ExportModule,
};
use slime_interop::bind::{
    bind_header, emit_variadic_trampolines, format_variadic_wrapper_notes, BindOptions,
    VariadicWrapperSpec,
};
use slime_interop::c_sandbox::{emit_sandbox_shim, SandboxPolicy};
use slime_interop::cpp_bind::{bind_cpp_header, is_zero_copy_cpp_container, CppBindOptions};
use slime_interop::csharp_emit::{emit_csharp_package, CSharpEmitOptions};
use slime_interop::go_emit::{emit_go_package, GoEmitOptions};
use slime_interop::{EnumId, StructId};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_dir(prefix: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("{prefix}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn c_abi_header() -> String {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../runtime/slime-rt-abi")
        .display()
        .to_string()
}

fn base_module(name: &str) -> ExportModule {
    ExportModule {
        name: name.to_owned(),
        doc: None,
        budget: BudgetDecl::default(),
        c_name_spans: Default::default(),
        functions: Vec::new(),
        structs: Vec::new(),
        enums: Vec::new(),
        handles: Vec::new(),
    }
}

fn make_fn(pkg: &str, name: &str, params: Vec<AbiParam>, ret: AbiType) -> AbiFunc {
    AbiFunc {
        name: name.to_owned(),
        export_symbol: format!("{pkg}_{name}"),
        doc: None,
        params,
        ret,
        no_alloc: true,
    }
}

#[test]
fn go_emit_guards_option_nested_param_str_and_enum_tags() {
    let mut m = base_module("adv_go");
    m.enums.push(AbiEnum {
        name: "State".to_owned(),
        doc: None,
        variants: vec![
            AbiEnumVariant { name: "idle".to_owned(), tag: 0, payload: None },
            AbiEnumVariant { name: "msg".to_owned(), tag: 1, payload: Some(AbiType::Str) },
        ],
    });
    m.functions.push(make_fn(
        "adv_go",
        "take_opt",
        vec![AbiParam {
            name: "s".to_owned(),
            ty: AbiType::Option(Box::new(AbiType::Option(Box::new(AbiType::Str)))),
        }],
        AbiType::I32,
    ));
    m.functions.push(make_fn(
        "adv_go",
        "state_roundtrip",
        vec![AbiParam { name: "st".to_owned(), ty: AbiType::Enum(EnumId(0)) }],
        AbiType::Enum(EnumId(0)),
    ));

    let pkg = emit_go_package(
        &m,
        &GoEmitOptions {
            lib_name: "adv_go".to_owned(),
            ..GoEmitOptions::default()
        },
    )
    .unwrap();
    assert!(
        pkg.go_src.contains("if out.IsSome { out.Value ="),
        "fromC_ Option must guard value decoding:\n{}",
        pkg.go_src
    );
    assert!(
        pkg.go_src.contains("case 0:")
            && pkg.go_src.contains("default:\n        panic(\"slime: invalid enum tag\")"),
        "payload enum must handle unit tag and panic on invalid tag:\n{}",
        pkg.go_src
    );
    assert!(
        pkg.go_src.contains("func slimeGoStrFromC("),
        "param-only Option<Option<Str>> must emit slimeGoStrFromC:\n{}",
        pkg.go_src
    );
}

#[test]
fn csharp_emit_array_boundary_4096_4097_and_overflow() {
    // 4096 primitive -> unrolled E0..E4095
    let mut m4096 = base_module("cs_4096");
    m4096.functions.push(make_fn(
        "cs_4096",
        "use_arr",
        vec![AbiParam {
            name: "a".to_owned(),
            ty: AbiType::Array(Box::new(AbiType::I32), 4096),
        }],
        AbiType::Void,
    ));
    let pkg4096 = emit_csharp_package(&m4096, &CSharpEmitOptions::default()).unwrap();
    assert!(pkg4096.cs_src.contains("public int E4095;"));
    assert!(!pkg4096.cs_src.contains("fixed int Data[4096]"));

    // 4097 primitive (bool, i32, f64) -> unsafe fixed Data[4097]
    for (label, ty, cs_ty) in [
        ("bool", AbiType::Bool, "byte"),
        ("i32", AbiType::I32, "int"),
        ("f64", AbiType::F64, "double"),
    ] {
        let name = format!("cs_4097_{label}");
        let mut m = base_module(&name);
        m.functions.push(make_fn(
            &name,
            "use_arr",
            vec![AbiParam { name: "a".to_owned(), ty: AbiType::Array(Box::new(ty), 4097) }],
            AbiType::Void,
        ));
        let pkg = emit_csharp_package(&m, &CSharpEmitOptions::default()).unwrap();
        assert!(
            pkg.cs_src.contains(&format!("public unsafe fixed {cs_ty} Data[4097];")),
            "expected unsafe fixed {cs_ty} Data[4097]:\n{}",
            pkg.cs_src
        );
        assert!(
            pkg.csproj.contains("<AllowUnsafeBlocks>true</AllowUnsafeBlocks>"),
            "csproj must enable AllowUnsafeBlocks for unsafe fixed buffer:\n{}",
            pkg.csproj
        );
    }

    // 4097 non-primitive (Str, Struct, Option<i32>) -> Err
    let mut m_str = base_module("cs_str");
    m_str.functions.push(make_fn(
        "cs_str",
        "f",
        vec![AbiParam { name: "a".to_owned(), ty: AbiType::Array(Box::new(AbiType::Str), 4097) }],
        AbiType::Void,
    ));
    assert!(
        emit_csharp_package(&m_str, &CSharpEmitOptions::default()).is_err(),
        "4097 Str array must fail closed"
    );

    let mut m_st = base_module("cs_struct");
    m_st.structs.push(AbiStruct {
        name: "Pt".to_owned(),
        doc: None,
        fields: vec![AbiField { name: "x".to_owned(), ty: AbiType::I32, doc: None }],
    });
    m_st.functions.push(make_fn(
        "cs_struct",
        "f",
        vec![AbiParam {
            name: "a".to_owned(),
            ty: AbiType::Array(Box::new(AbiType::Struct(StructId(0))), 4097),
        }],
        AbiType::Void,
    ));
    assert!(
        emit_csharp_package(&m_st, &CSharpEmitOptions::default()).is_err(),
        "4097 Struct array must fail closed"
    );

    let mut m_opt = base_module("cs_opt");
    m_opt.functions.push(make_fn(
        "cs_opt",
        "f",
        vec![AbiParam {
            name: "a".to_owned(),
            ty: AbiType::Array(Box::new(AbiType::Option(Box::new(AbiType::I32))), 4097),
        }],
        AbiType::Void,
    ));
    assert!(
        emit_csharp_package(&m_opt, &CSharpEmitOptions::default()).is_err(),
        "4097 Option array must fail closed"
    );

    // Overflow i32::MAX + 1 primitive -> Err
    let mut m_ovf = base_module("cs_ovf");
    m_ovf.functions.push(make_fn(
        "cs_ovf",
        "f",
        vec![AbiParam {
            name: "a".to_owned(),
            ty: AbiType::Array(Box::new(AbiType::I32), (i32::MAX as usize) + 1),
        }],
        AbiType::Void,
    ));
    assert!(
        emit_csharp_package(&m_ovf, &CSharpEmitOptions::default()).is_err(),
        "i32::MAX+1 array must fail closed"
    );
}

#[test]
fn cpp_bind_std_validation_zero_copy_and_live_compile() {
    assert!(!is_zero_copy_cpp_container("const std::string &"));
    assert!(!is_zero_copy_cpp_container(
        "const std::basic_string<char, std::char_traits<char>, std::allocator<char>> &"
    ));
    assert!(is_zero_copy_cpp_container("std::string &"));

    let dir = temp_dir("slime_rev_p07_cpp");
    let hdr = dir.join("adv.hpp");
    fs::write(
        &hdr,
        r#"#pragma once
#include <cstdint>
#include <span>
#include <string>
#include <string_view>

inline int add(int a, int b) noexcept { return a + b; }
inline double add(double a, double b) noexcept { return a + b; }
inline int str_len(const std::string &s) noexcept { return static_cast<int>(s.size()); }
inline std::string_view greet() noexcept { static constexpr char k[] = "hi"; return k; }
inline std::span<const int> const_nums() noexcept { static const int k[3] = {4, 5, 6}; return k; }
inline std::span<int> mut_nums() noexcept { static int k[2] = {7, 8}; return k; }
"#,
    )
    .unwrap();

    // Flag injection rejected
    let mut bad = CppBindOptions::new(&hdr, "adv");
    bad.std = "c++17 -fsyntax-only".to_owned();
    assert!(bind_cpp_header(&bad).is_err(), "injected std flag must fail");

    let mut opts = CppBindOptions::new(&hdr, "adv");
    opts.std = "c++20".to_owned();
    assert_eq!(opts.sandbox_bindgen, cfg!(target_os = "macos"));
    let bound = bind_cpp_header(&opts).unwrap();
    assert!(bound.c_shim_cpp.contains("slime_cpp_str_from_slice"));
    assert!(bound.c_shim_cpp.contains("#include <string>"));
    assert!(bound.c_shim_cpp.contains("slime_adv_add_1("));
    assert!(bound.c_shim_cpp.contains("const int32_t **out_ptr"));
    assert!(bound.c_shim_cpp.contains("int32_t **out_ptr"));

    // Compile and execute the generated C++20 shim with a small driver.
    let shim_path = dir.join("shim.cpp");
    let main_path = dir.join("driver.cpp");
    let bin_path = dir.join("driver");
    fs::write(&shim_path, &bound.c_shim_cpp).unwrap();
    fs::write(
        &main_path,
        r#"#include <cassert>
#include <cstdint>
#include <cstring>
extern "C" {
int32_t slime_adv_add(int32_t a, int32_t b, int32_t *out_val) noexcept;
int32_t slime_adv_add_1(double a, double b, double *out_val) noexcept;
int32_t slime_adv_str_len(const char *s_ptr, size_t s_len, int32_t *out_val) noexcept;
int32_t slime_adv_greet(const char **out_ptr, size_t *out_len) noexcept;
int32_t slime_adv_const_nums(const int32_t **out_ptr, size_t *out_len) noexcept;
int32_t slime_adv_mut_nums(int32_t **out_ptr, size_t *out_len) noexcept;
}
int main() {
    int32_t iv = 0; double dv = 0;
    assert(slime_adv_add(20, 22, &iv) == 0 && iv == 42);
    assert(slime_adv_add_1(1.5, 2.5, &dv) == 0 && dv == 4.0);
    assert(slime_adv_str_len("hello", 5, &iv) == 0 && iv == 5);
    assert(slime_adv_str_len(nullptr, 0, &iv) == 0 && iv == 0);
    const char *sp = nullptr; size_t sl = 0;
    assert(slime_adv_greet(&sp, &sl) == 0 && sl == 2 && std::memcmp(sp, "hi", 2) == 0);
    const int32_t *cp = nullptr; size_t cl = 0;
    assert(slime_adv_const_nums(&cp, &cl) == 0 && cl == 3 && cp[2] == 6);
    int32_t *mp = nullptr; size_t ml = 0;
    assert(slime_adv_mut_nums(&mp, &ml) == 0 && ml == 2 && mp[1] == 8);
    mp[0] = 99;
    assert(slime_adv_mut_nums(&mp, &ml) == 0 && mp[0] == 99);
    return 0;
}
"#,
    )
    .unwrap();
    let status = Command::new("clang++")
        .args(["-std=c++20", "-Wall", "-Wextra", "-Werror", "-I"])
        .arg(c_abi_header())
        .arg("-I")
        .arg(&dir)
        .arg(&shim_path)
        .arg(&main_path)
        .arg("-o")
        .arg(&bin_path)
        .status()
        .unwrap();
    assert!(status.success(), "clang++ failed compiling generated shim");
    assert!(Command::new(&bin_path).status().unwrap().success(), "driver failed");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cpp_bind_overload_name_collision_with_literal_suffix() {
    let dir = temp_dir("slime_rev_p07_cpp_collide");
    let hdr = dir.join("collide.hpp");
    fs::write(
        &hdr,
        r#"#pragma once
inline int foo(int x) noexcept { return x; }
inline double foo(double x) noexcept { return x; }
inline int foo_1(int x) noexcept { return x + 1; }
"#,
    )
    .unwrap();
    let mut opts = CppBindOptions::new(&hdr, "col");
    opts.std = "c++20".to_owned();
    let bound = bind_cpp_header(&opts).unwrap();
    let shim_path = dir.join("shim.cpp");
    let obj_path = dir.join("shim.o");
    fs::write(&shim_path, &bound.c_shim_cpp).unwrap();
    let status = Command::new("clang++")
        .args(["-std=c++20", "-c", "-I"])
        .arg(c_abi_header())
        .arg("-I")
        .arg(&dir)
        .arg(&shim_path)
        .arg("-o")
        .arg(&obj_path)
        .status()
        .unwrap();
    assert!(
        status.success(),
        "overloaded foo + literal foo_1 must not collide in generated C symbols:\n{}",
        bound.c_shim_cpp
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cpp_bind_span_of_long_compiles_on_host() {
    let dir = temp_dir("slime_rev_p07_cpp_long");
    let hdr = dir.join("span_long.hpp");
    fs::write(
        &hdr,
        r#"#pragma once
#include <span>
inline std::span<const long> longs() noexcept { static const long k[2] = {1, 2}; return k; }
"#,
    )
    .unwrap();
    let mut opts = CppBindOptions::new(&hdr, "lng");
    opts.std = "c++20".to_owned();
    let bound = bind_cpp_header(&opts).unwrap();
    let shim_path = dir.join("shim.cpp");
    let obj_path = dir.join("shim.o");
    fs::write(&shim_path, &bound.c_shim_cpp).unwrap();
    let status = Command::new("clang++")
        .args(["-std=c++20", "-c", "-I"])
        .arg(c_abi_header())
        .arg("-I")
        .arg(&dir)
        .arg(&shim_path)
        .arg("-o")
        .arg(&obj_path)
        .status()
        .unwrap();
    assert!(
        status.success(),
        "std::span<const long> shim must compile:\n{}",
        bound.c_shim_cpp
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn variadic_keyword_linear_collision_and_sandbox_case_collision() {
    let dir = temp_dir("slime_rev_p07_var");
    let hdr = dir.join("var.h");
    let out_dir = dir.join("out");
    fs::write(
        &hdr,
        r#"
typedef struct Handle Handle;
Handle *make_h(void);
void close_h(Handle *h);
int log_fmt(const char *fmt, ...);
struct Bad { int a; };
struct Bad log_struct(int x, ...);
"#,
    )
    .unwrap();
    let opts = BindOptions::new(&hdr, "varpkg", &out_dir);
    let bound = bind_header(&opts).unwrap();

    // Keyword wrapper name rejected
    for kw in ["match", "self", "Self", "async", "struct", "trait"] {
        let res = emit_variadic_trampolines(
            &bound.header,
            "var.h",
            &[VariadicWrapperSpec {
                c_symbol: "log_fmt".to_owned(),
                wrapper_name: kw.to_owned(),
                extra_args: vec![],
            }],
        );
        assert!(res.is_err(), "keyword `{kw}` must be rejected as variadic wrapper name");
    }

    // Linear handle wrapper name collision rejected
    for lh in &bound.header.linear_handles {
        let res = emit_variadic_trampolines(
            &bound.header,
            "var.h",
            &[VariadicWrapperSpec {
                c_symbol: "log_fmt".to_owned(),
                wrapper_name: lh.wrapper_name.clone(),
                extra_args: vec![],
            }],
        );
        assert!(
            res.is_err(),
            "linear handle wrapper `{}` must not be shadowed",
            lh.wrapper_name
        );
    }

    let notes = format_variadic_wrapper_notes(&bound.header);
    assert!(notes.contains("log_fmt"), "notes missing log_fmt: {notes}");
    assert!(notes.contains("log_struct"), "notes missing log_struct: {notes}");

    // Case-insensitive sandbox op collision rejected
    let mut m = base_module("sb");
    m.functions.push(make_fn("sb", "read", vec![], AbiType::Void));
    m.functions.push(make_fn("sb", "Read", vec![], AbiType::Void));
    assert!(
        emit_sandbox_shim(&m, &SandboxPolicy::default()).is_err(),
        "case-insensitive duplicate sandbox op macro must be rejected"
    );

    let _ = fs::remove_dir_all(&dir);
}
