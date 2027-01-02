//! Focused TDD regression suite for P07 `slime-interop` closures:
//! - `go_emit.rs`: `Option<T>` none-guard, payload `Enum` invalid-tag panic, `f.params` `Str` helper
//! - `csharp_emit.rs`: large `AbiType::Array` handling without unbounded field unrolling
//! - `bind.rs`: variadic trampoline keyword/handle collisions & unsupported fixed-param notes
//! - `cpp_bind.rs`: `opts.std` validation, `const std::string &` lowering & `zero_copy_view` honesty,
//!   overloaded free functions, and zero-copy `std::string_view` / `std::span` return views
//! - `c_sandbox.rs`: ASCII-case op macro collision & bindgen OS confinement (`sandbox-exec` on macOS,
//!   fail-closed on non-macOS when explicitly requested)

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use slime_interop::abi::{
    AbiEnum, AbiEnumVariant, AbiFunc, AbiParam, AbiType, BudgetDecl, ExportModule,
};
use slime_interop::bind::{
    bind_header, emit_variadic_trampolines, format_variadic_wrapper_notes, BindOptions, BoundFunc,
    BoundHeader, BoundParam, CType, LinearHandlePair, SkippedDecl, VariadicWrapperSpec,
};
use slime_interop::c_sandbox::{emit_sandbox_shim, SandboxPolicy};
use slime_interop::cpp_bind::{
    bind_cpp_header, is_zero_copy_cpp_container, parse_cpp_ast_summary, CppBindOptions,
};
use slime_interop::csharp_emit::{emit_csharp_package, CSharpEmitOptions};
use slime_interop::go_emit::{emit_go_package, GoEmitOptions};
use slime_interop::{emit_c_header, CEmitOptions, EnumId, HandleId, OpaqueHandle};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "slime_p07_helium_{tag}_{}_{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn has_tool(name: &str) -> bool {
    Command::new("which")
        .arg(name)
        .output()
        .is_ok_and(|o| o.status.success())
}

fn dylib_name(base: &str) -> String {
    if cfg!(windows) {
        format!("{base}.dll")
    } else if cfg!(target_os = "macos") {
        format!("lib{base}.dylib")
    } else {
        format!("lib{base}.so")
    }
}

fn run_cmd(cmd: &mut Command, label: &str) -> String {
    let out = cmd.output().unwrap_or_else(|e| panic!("failed to run {label}: {e}"));
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        out.status.success(),
        "{label} failed (status {:?}):\nstdout:\n{stdout}\nstderr:\n{stderr}",
        out.status
    );
    format!("{stdout}{stderr}")
}

#[test]
fn control_go_result_guards_arms() {
    let m = ExportModule {
        name: "go_ctrl".to_owned(),
        doc: None,
        budget: BudgetDecl::default(),
        c_name_spans: Default::default(),
        structs: vec![],
        enums: vec![],
        handles: vec![],
        functions: vec![AbiFunc {
            name: "check_res".to_owned(),
            export_symbol: "go_ctrl_check_res".to_owned(),
            doc: None,
            params: vec![],
            ret: AbiType::Result {
                ok: Box::new(AbiType::Str),
                err: Box::new(AbiType::I32),
            },
            no_alloc: true,
        }],
    };
    let pkg = emit_go_package(&m, &GoEmitOptions::default()).expect("emit go control");
    assert!(pkg.go_src.contains("if out.IsOk {"));
    assert!(pkg.go_src.contains("if !out.IsOk {"));
    assert!(pkg.go_src.contains("func slimeGoStrFromC("));
}

#[test]
fn go_option_none_skips_uninit_decode_and_enum_rejects_bad_tag_and_param_str_helper_emitted() {
    // 1. Option<Handle> and Option<Str> param-only module must define slimeGoStrFromC,
    //    must guard `fromC_Option` on `out.IsSome`, and payload Enum `fromC` must reject bad tags.
    let m = ExportModule {
        name: "go_safe".to_owned(),
        doc: None,
        budget: BudgetDecl::default(),
        c_name_spans: Default::default(),
        structs: vec![],
        enums: vec![AbiEnum {
            name: "Tok".to_owned(),
            doc: None,
            variants: vec![
                AbiEnumVariant { name: "None".to_owned(), tag: 0, payload: None },
                AbiEnumVariant { name: "Num".to_owned(), tag: 1, payload: Some(AbiType::I32) },
            ],
        }],
        handles: vec![OpaqueHandle {
            name: "Res".to_owned(),
            destroy_symbol: "go_safe_res_destroy".to_owned(),
            doc: None,
        }],
        functions: vec![
            AbiFunc {
                name: "take_opt_str".to_owned(),
                export_symbol: "go_safe_take_opt_str".to_owned(),
                doc: None,
                params: vec![AbiParam {
                    name: "s".to_owned(),
                    ty: AbiType::Option(Box::new(AbiType::Str)),
                }],
                ret: AbiType::I32,
                no_alloc: true,
            },
            AbiFunc {
                name: "maybe_res".to_owned(),
                export_symbol: "go_safe_maybe_res".to_owned(),
                doc: None,
                params: vec![],
                ret: AbiType::Option(Box::new(AbiType::Handle(HandleId(0)))),
                no_alloc: true,
            },
            AbiFunc {
                name: "get_tok".to_owned(),
                export_symbol: "go_safe_get_tok".to_owned(),
                doc: None,
                params: vec![AbiParam { name: "bad".to_owned(), ty: AbiType::Bool }],
                ret: AbiType::Enum(EnumId(0)),
                no_alloc: true,
            },
            AbiFunc {
                name: "res_destroy".to_owned(),
                export_symbol: "go_safe_res_destroy".to_owned(),
                doc: None,
                params: vec![AbiParam { name: "h".to_owned(), ty: AbiType::Handle(HandleId(0)) }],
                ret: AbiType::Void,
                no_alloc: true,
            },
            AbiFunc {
                name: "destroy_count".to_owned(),
                export_symbol: "go_safe_destroy_count".to_owned(),
                doc: None,
                params: vec![],
                ret: AbiType::I32,
                no_alloc: true,
            },
        ],
    };

    let pkg = emit_go_package(
        &m,
        &GoEmitOptions {
            lib_name: "go_safe".to_owned(),
            ..GoEmitOptions::default()
        },
    )
    .expect("emit go_safe");

    assert!(
        pkg.go_src.contains("func slimeGoStrFromC("),
        "param-only Option<Str> module omitted slimeGoStrFromC:\n{}",
        pkg.go_src
    );
    assert!(
        pkg.go_src.contains("if out.IsSome {"),
        "fromC_Option decoded uninitialized value when is_some == 0:\n{}",
        pkg.go_src
    );
    assert!(
        pkg.go_src.contains("default:\n        panic("),
        "fromC_Tok accepted corrupt enum tag silently:\n{}",
        pkg.go_src
    );

    if has_tool("go") && has_tool("clang") {
        let dir = TempDir::new("go_safe");
        let hdr = emit_c_header(&m, &CEmitOptions::default()).expect("c hdr");
        let c_impl = r#"
#include "go_safe.h"
#include <stdint.h>
#include <string.h>
static int32_t g_destroys = 0;
int32_t go_safe_take_opt_str(SlimeOption_Str s) {
    return s.is_some ? (int32_t)s.value.len : -1;
}
SlimeOption_Res go_safe_maybe_res(void) {
    SlimeOption_Res o;
    memset(&o, 0xAB, sizeof(o)); // poison garbage payload when None
    o.is_some = 0u;
    return o;
}
Tok go_safe_get_tok(uint8_t bad) {
    Tok t;
    memset(&t, 0, sizeof(t));
    t.tag = bad ? 99 : Tok_Num;
    t.payload.Num = 7;
    return t;
}
void go_safe_res_destroy(Res h) {
    (void)h;
    g_destroys++;
}
int32_t go_safe_destroy_count(void) { return g_destroys; }
"#;
        let pdir = dir.0.join("go_safe");
        fs::create_dir_all(&pdir).expect("mkdir");
        fs::write(pdir.join("go_safe.h"), &hdr).expect("write h");
        fs::write(dir.0.join("go_safe.c"), c_impl).expect("write c");
        fs::write(dir.0.join("go.mod"), &pkg.go_mod).expect("write go.mod");
        fs::write(pdir.join("go_safe.go"), &pkg.go_src).expect("write go");
        fs::write(
            pdir.join("go_safe_test.go"),
            r#"package go_safe
import (
    "runtime"
    "testing"
)
func TestOptionNoneAndBadEnumTag(t *testing.T) {
    if got := TakeOptStr(SlimeOption_Str{IsSome: false}); got != -1 {
        t.Fatalf("expected -1, got %d", got)
    }
    if got := TakeOptStr(SlimeOption_Str{IsSome: true, Value: "hello"}); got != 5 {
        t.Fatalf("expected 5, got %d", got)
    }
    opt := MaybeRes()
    if opt.IsSome || opt.Value != nil {
        t.Fatalf("expected nil handle for None, got %+v", opt)
    }
    runtime.GC()
    runtime.GC()
    if got := DestroyCount(); got != 0 {
        t.Fatalf("poisoned None handle triggered destroy %d times", got)
    }
    ok := GetTok(false)
    if ok.Tag != TokNum || ok.Num != 7 {
        t.Fatalf("unexpected valid tok: %+v", ok)
    }
    var panicked bool
    func() {
        defer func() {
            if recover() != nil { panicked = true }
        }()
        _ = GetTok(true)
    }()
    if !panicked {
        t.Fatalf("expected panic on corrupt enum tag 99")
    }
}
"#,
        )
        .expect("write go test");
        let lib = pdir.join(dylib_name("go_safe"));
        let mut cc = Command::new("clang");
        cc.args(["-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", "-shared"]);
        if !cfg!(windows) {
            cc.arg("-fPIC");
        }
        cc.arg(format!("-I{}", pdir.display()))
            .arg(dir.0.join("go_safe.c"))
            .arg("-o")
            .arg(&lib);
        run_cmd(&mut cc, "compile libgo_safe");

        run_cmd(
            Command::new("go").args(["vet", "./..."]).current_dir(&dir.0),
            "go vet go_safe",
        );
        run_cmd(
            Command::new("go")
                .args(["test", "-v", "./..."])
                .current_dir(&dir.0)
                .env("GOEXPERIMENT", "cgocheck2")
                .env("DYLD_LIBRARY_PATH", &pdir)
                .env("LD_LIBRARY_PATH", &pdir),
            "go test go_safe",
        );
    }
}

#[test]
fn csharp_large_primitive_array_uses_fixed_and_non_primitive_fails_closed() {
    let prim_mod = ExportModule {
        name: "cs_arr".to_owned(),
        doc: None,
        budget: BudgetDecl::default(),
        c_name_spans: Default::default(),
        structs: vec![],
        enums: vec![],
        handles: vec![],
        functions: vec![AbiFunc {
            name: "sum_big".to_owned(),
            export_symbol: "cs_arr_sum_big".to_owned(),
            doc: None,
            params: vec![AbiParam {
                name: "buf".to_owned(),
                ty: AbiType::Array(Box::new(AbiType::I32), 8192),
            }],
            ret: AbiType::I32,
            no_alloc: true,
        }],
    };
    let pkg = emit_csharp_package(&prim_mod, &CSharpEmitOptions::default())
        .expect("large primitive array should emit fixed buffer");
    assert!(
        pkg.cs_src.contains("public unsafe fixed int Data[8192];"),
        "expected fixed buffer instead of 8192 unrolled fields (len={})",
        pkg.cs_src.len()
    );
    assert!(pkg.cs_src.len() < 16_384, "unexpectedly bloated C# output: {}", pkg.cs_src.len());

    let str_mod = ExportModule {
        name: "cs_arr_bad".to_owned(),
        doc: None,
        budget: BudgetDecl::default(),
        c_name_spans: Default::default(),
        structs: vec![],
        enums: vec![],
        handles: vec![],
        functions: vec![AbiFunc {
            name: "take_strs".to_owned(),
            export_symbol: "cs_arr_bad_take_strs".to_owned(),
            doc: None,
            params: vec![AbiParam {
                name: "buf".to_owned(),
                ty: AbiType::Array(Box::new(AbiType::Str), 8192),
            }],
            ret: AbiType::Void,
            no_alloc: true,
        }],
    };
    assert!(
        emit_csharp_package(&str_mod, &CSharpEmitOptions::default()).is_err(),
        "oversized non-primitive Array must fail closed instead of unrolling 8192 fields"
    );
}

#[test]
fn variadic_trampolines_reject_keywords_handle_collisions_and_report_unwrappable() {
    let bound = BoundHeader {
        source_header: "v.h".to_owned(),
        package_name: "v".to_owned(),
        capability_name: "VCap".to_owned(),
        functions: vec![],
        variadics: vec![
            BoundFunc {
                name: "vlog".to_owned(),
                params: vec![BoundParam {
                    name: "level".to_owned(),
                    ty: CType::I32,
                }],
                ret: CType::I32,
                has_mut_ptr: false,
                has_callback: false,
                fidelity: slime_interop::AuditFidelity::ValueLogged,
                fidelity_reason: String::new(),
            },
            BoundFunc {
                name: "vbad".to_owned(),
                params: vec![BoundParam {
                    name: "x".to_owned(),
                    ty: CType::Unsupported("__int128".to_owned()),
                }],
                ret: CType::I32,
                has_mut_ptr: false,
                has_callback: false,
                fidelity: slime_interop::AuditFidelity::BoundaryTainted,
                fidelity_reason: String::new(),
            },
        ],
        structs: vec![],
        enums: vec![],
        typedefs: vec![],
        constants: vec![],
        linear_handles: vec![LinearHandlePair {
            wrapper_name: "MyHandle".to_owned(),
            handle_type: "VHandle".to_owned(),
            constructors: vec!["v_new".to_owned()],
            destructor: "v_free".to_owned(),
            pattern: "new/free".to_owned(),
        }],
        skipped: vec![
            SkippedDecl {
                name: "vlog".to_owned(),
                reason: "variadic C function (fixed params: level)".to_owned(),
            },
            SkippedDecl {
                name: "vbad".to_owned(),
                reason: "variadic C function (fixed params: x)".to_owned(),
            },
        ],
    };

    for bad_name in ["return", "static", "fn", "match", "MyHandle"] {
        let res = emit_variadic_trampolines(
            &bound,
            "v.h",
            &[VariadicWrapperSpec {
                c_symbol: "vlog".to_owned(),
                wrapper_name: bad_name.to_owned(),
                extra_args: vec![CType::I32],
            }],
        );
        assert!(res.is_err(), "wrapper_name `{bad_name}` must be rejected");
    }

    let notes = format_variadic_wrapper_notes(&bound);
    assert!(
        notes.contains("vbad") && notes.contains("unsupported"),
        "expected explicit unsupported ABI diagnostic for `vbad`:\n{notes}"
    );
    assert!(
        notes.contains("vlog") && notes.contains("emit_variadic_trampolines"),
        "expected trampoline guidance for `vlog`:\n{notes}"
    );
}

#[test]
fn cpp_bind_std_validation_const_string_overloads_and_view_returns_live() {
    let dir = TempDir::new("cpp");
    let hdr = dir.0.join("views.hpp");
    fs::write(
        &hdr,
        r#"#pragma once
#include <cstddef>
#include <cstdint>
#include <string>
#include <string_view>
#include <span>

inline std::size_t take_const_str(const std::string &s) noexcept { return s.size(); }
inline int overload_add(int a, int b) noexcept { return a + b; }
inline double overload_add(double a, double b) noexcept { return a + b; }
inline std::string_view get_greeting() noexcept { return "hello-zc"; }
inline std::span<const int32_t> get_static_span() noexcept {
    static const int32_t kData[3] = {10, 20, 30};
    return std::span<const int32_t>(kData, 3);
}
"#,
    )
    .expect("write views.hpp");

    // Reject injected / invalid C++ standard flags.
    let mut bad_opts = CppBindOptions::new(&hdr, "views");
    bad_opts.std = "c++17 -DHIJACK=1".to_owned();
    assert!(bind_cpp_header(&bad_opts).is_err(), "invalid C++ std must fail closed");

    // `const std::string &` requires copying into `std::string`, so not zero-copy.
    assert!(
        !is_zero_copy_cpp_container("const std::string &"),
        "const std::string & cannot claim zero_copy_view=true when copied from (ptr, len)"
    );
    assert!(is_zero_copy_cpp_container("std::string_view"));

    let mut opts = CppBindOptions::new(&hdr, "views");
    opts.std = "c++20".to_owned();
    let bound = bind_cpp_header(&opts).expect("bind views.hpp");

    assert_eq!(bound.functions.len(), 5, "expected all 5 free fns incl. overload: {:?}", bound.functions);
    assert!(
        bound.c_shim_cpp.contains("slime_views_overload_add_1("),
        "missing disambiguated overload symbol:\n{}",
        bound.c_shim_cpp
    );
    assert!(
        bound.c_shim_cpp.contains("slime_cpp_str_from_slice(") && bound.c_shim_cpp.contains("catch (...)"),
        "const std::string & must lower safely from (ptr, len) inside try/catch:\n{}",
        bound.c_shim_cpp
    );
    assert!(
        bound.c_shim_cpp.contains("const char **out_ptr, size_t *out_len"),
        "string_view return must emit zero-copy out_ptr/out_len:\n{}",
        bound.c_shim_cpp
    );
    assert!(
        bound.c_shim_cpp.contains("const int32_t **out_ptr, size_t *out_len"),
        "span<const int32_t> return must emit zero-copy out_ptr/out_len:\n{}",
        bound.c_shim_cpp
    );

    // Live compile + run check of generated C++20 shim.
    let abi_hdr = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../runtime/slime-rt-abi");
    let shim_cpp = dir.0.join("views_shim.cpp");
    let driver_cpp = dir.0.join("driver.cpp");
    fs::write(&shim_cpp, &bound.c_shim_cpp).expect("write shim");
    fs::write(
        &driver_cpp,
        r#"
#include <cassert>
#include <cstddef>
#include <cstdint>
#include <cstring>
#include <cstdio>
extern "C" {
int32_t slime_views_take_const_str(const char *arg0_ptr, size_t arg0_len, size_t *out_val);
int32_t slime_views_overload_add(int32_t arg0, int32_t arg1, int32_t *out_val);
int32_t slime_views_overload_add_1(double arg0, double arg1, double *out_val);
int32_t slime_views_get_greeting(const char **out_ptr, size_t *out_len);
int32_t slime_views_get_static_span(const int32_t **out_ptr, size_t *out_len);
}
int main() {
    size_t sl = 99;
    assert(slime_views_take_const_str(nullptr, 10, &sl) == 0 && sl == 0);
    assert(slime_views_take_const_str("abc\0de", 6, &sl) == 0 && sl == 6);
    int32_t si = 0;
    double sd = 0.0;
    assert(slime_views_overload_add(19, 23, &si) == 0 && si == 42);
    assert(slime_views_overload_add_1(1.5, 2.25, &sd) == 0 && sd == 3.75);
    const char *gp = nullptr; size_t gl = 0;
    assert(slime_views_get_greeting(&gp, &gl) == 0 && gl == 8 && std::memcmp(gp, "hello-zc", 8) == 0);
    assert(slime_views_get_greeting(nullptr, &gl) != 0);
    const int32_t *sp = nullptr; size_t spl = 0;
    assert(slime_views_get_static_span(&sp, &spl) == 0 && spl == 3 && sp[0] == 10 && sp[2] == 30);
    std::puts("CPP_VIEWS_OK");
    return 0;
}
"#,
    )
    .expect("write driver");
    let exe = dir.0.join("views_test");
    run_cmd(
        Command::new("clang++")
            .args(["-std=c++20", "-O2", "-Wall", "-Wextra", "-Werror"])
            .arg(format!("-I{}", abi_hdr.display()))
            .arg(format!("-I{}", dir.0.display()))
            .arg(&shim_cpp)
            .arg(&driver_cpp)
            .arg("-o")
            .arg(&exe),
        "compile views_test",
    );
    let out = run_cmd(&mut Command::new(&exe), "run views_test");
    assert!(out.contains("CPP_VIEWS_OK"), "out={out}");
    let _ = parse_cpp_ast_summary("{\"kind\":\"TranslationUnitDecl\",\"inner\":[]}", &hdr, "v", "c++17")
        .expect("empty AST control");
}

#[test]
fn sandbox_shim_rejects_case_collision_and_bindgen_confinement() {
    let m = ExportModule {
        name: "sb_case".to_owned(),
        doc: None,
        budget: BudgetDecl::default(),
        c_name_spans: Default::default(),
        structs: vec![],
        enums: vec![],
        handles: vec![],
        functions: vec![
            AbiFunc {
                name: "foo".to_owned(),
                export_symbol: "sb_case_foo".to_owned(),
                doc: None,
                params: vec![],
                ret: AbiType::Void,
                no_alloc: true,
            },
            AbiFunc {
                name: "Foo".to_owned(),
                export_symbol: "sb_case_Foo".to_owned(),
                doc: None,
                params: vec![],
                ret: AbiType::Void,
                no_alloc: true,
            },
        ],
    };
    assert!(
        emit_sandbox_shim(&m, &SandboxPolicy::default()).is_err(),
        "ASCII-case op macro collision `foo` vs `Foo` must fail closed"
    );

    let dir = TempDir::new("sb_bind");
    let hdr = dir.0.join("simple.h");
    fs::write(&hdr, "int add_one(int x);\n").expect("write hdr");
    let mut opts = BindOptions::new(&hdr, "simple", dir.0.join("pkg"));
    opts.sandbox_bindgen = true;
    #[cfg(target_os = "macos")]
    {
        let bound = bind_header(&opts).expect("macOS sandbox-exec bind_header must succeed");
        assert!(bound.header.functions.iter().any(|f| f.name == "add_one"));
        // Verify the exact Seatbelt profile denies both TCP socket creation and file writes.
        let probe = Command::new("/usr/bin/sandbox-exec")
            .args([
                "-p",
                "(version 1)(allow default)(deny network*)(deny file-write* (subpath \"/\"))(allow file-write* (literal \"/dev/null\"))",
                "python3",
                "-c",
                r#"import socket, sys
blocked_w = False
try:
    open(sys.argv[1], 'w').write('x')
except PermissionError:
    blocked_w = True
blocked_n = False
try:
    s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    try:
        s.bind(('127.0.0.1', 0))
    finally:
        s.close()
except PermissionError:
    blocked_n = True
blocked_c = False
try:
    s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    try:
        s.connect(('127.0.0.1', 1))
    finally:
        s.close()
except PermissionError:
    blocked_c = True
assert blocked_w and blocked_n and blocked_c, (blocked_w, blocked_n, blocked_c)
print('SEATBELT_BINDGEN_DENY_OK')
"#,
            ])
            .arg(dir.0.join("denied.txt"))
            .output()
            .expect("run sandbox-exec probe");
        assert!(
            probe.status.success(),
            "seatbelt probe failed: stdout={} stderr={}",
            String::from_utf8_lossy(&probe.stdout),
            String::from_utf8_lossy(&probe.stderr)
        );
        assert!(String::from_utf8_lossy(&probe.stdout).contains("SEATBELT_BINDGEN_DENY_OK"));
        assert!(!dir.0.join("denied.txt").exists());
    }
    #[cfg(not(target_os = "macos"))]
    {
        assert!(
            bind_header(&opts).is_err(),
            "explicit sandbox_bindgen=true must fail closed when macOS sandbox-exec is unavailable"
        );
    }
}
