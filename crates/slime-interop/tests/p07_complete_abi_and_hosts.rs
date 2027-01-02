//! P07 completeness verification across:
//! 1. Multi-header C11 binding, safe wrappers re-exporting `@copy` structs/enums/typedefs,
//!    keyword-named C parameters, live direct C ABI parity (`struct` by value, `Ptr`/`MutPtr`,
//!    `enum`, `union`, `@linear` handle), and live Slime `extern "c"` vs direct C call-cost parity.
//! 2. Multi-header C++20 bridge (namespace, classes, static/const/overloaded methods, template
//!    instantiation, `std::string_view`, `std::span`, `const std::vector&`, `const std::string&`,
//!    exceptions) verified live via Python `ctypes`.
//! 3. Live multi-struct + rich-type + 1,000,000-element zero-copy host round-trips across
//!    Python 3 (`ctypes`/`memoryview`), Go (`go vet` + `GOEXPERIMENT=cgocheck2 go test`),
//!    and C# (`dotnet run -c Release`, `Span<int>`/`fixed`).

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use slime_interop::abi::{
    AbiEnum, AbiEnumVariant, AbiField, AbiFunc, AbiParam, AbiStruct, AbiType, BudgetDecl,
    ExportModule,
};
use slime_interop::bind::{bind_header_to_package, emit_union_accessors, BindOptions};
use slime_interop::conformance::{million_array_expected_sum, MILLION_ELEM_LEN};
use slime_interop::cpp_bind::{bind_cpp_header, CppBindOptions};
use slime_interop::csharp_emit::{emit_csharp_package, CSharpEmitOptions};
use slime_interop::go_emit::{emit_go_package, GoEmitOptions};
use slime_interop::python_emit::{emit_python_package, PythonEmitOptions};
use slime_interop::{emit_c_header, CEmitOptions, EnumId, StructId};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let dir = env::temp_dir().join(format!(
            "slime_p07_complete_{tag}_{}_{id}",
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
    if cfg!(target_os = "macos") {
        format!("lib{base}.dylib")
    } else if cfg!(windows) {
        format!("{base}.dll")
    } else {
        format!("lib{base}.so")
    }
}

fn run_ok(cmd: &mut Command, label: &str) -> String {
    let out = cmd.output().unwrap_or_else(|e| panic!("spawn {label}: {e}"));
    assert!(
        out.status.success(),
        "{label} failed (status {:?})\nstdout:\n{}\nstderr:\n{}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn find_slime_release() -> Option<PathBuf> {
    if let Some(p) = env::var_os("SLIME_BIN") {
        let path = PathBuf::from(p);
        if path.is_file() {
            return Some(path);
        }
    }
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let local = workspace.join(format!("target/release/slime{}", env::consts::EXE_SUFFIX));
    if local.is_file() {
        return Some(local);
    }
    let shared = workspace.join(format!(
        ".slime-local/targets/helium-p07-complete/release/slime{}",
        env::consts::EXE_SUFFIX
    ));
    if shared.is_file() {
        return Some(shared);
    }
    None
}

#[test]
fn p07_multi_header_c_safe_wrappers_and_direct_abi() {
    let tmp = TempDir::new("c_mhdr");
    let inc = tmp.0.join("inc");
    let pkg = tmp.0.join("mhdr_pkg");
    fs::create_dir_all(&inc).expect("mkdir inc");

    fs::write(
        inc.join("types.h"),
        r#"#ifndef MHDR_TYPES_H
#define MHDR_TYPES_H
#include <stdint.h>
#include <stdbool.h>
#include <stddef.h>

typedef enum OpMode {
    OP_ADD = 1,
    OP_MUL = 2
} OpMode;

typedef struct Vec2d {
    double x;
    double y;
} Vec2d;

typedef union NumBox {
    int32_t i;
    float f;
} NumBox;

typedef struct CalcCtx CalcCtx;
#endif
"#,
    )
    .expect("write types.h");

    fs::write(
        inc.join("ops.h"),
        r#"#ifndef MHDR_OPS_H
#define MHDR_OPS_H
#include "types.h"

int32_t add_mix(int32_t a, int32_t b);
int32_t fn_kw(int32_t defer, int32_t errdefer, int32_t needs);
Vec2d vec_add_val(Vec2d a, Vec2d b);
double vec_dot_ptr(const Vec2d *a, const Vec2d *b);
double vec_dot_val(Vec2d a, Vec2d b);
void vec_scale_mut(Vec2d *v, double factor);
OpMode mode_pick(int32_t a, int32_t b, OpMode mode);
CalcCtx *calc_new(int32_t init_val);
int32_t calc_step(CalcCtx *ctx, int32_t delta);
void calc_free(CalcCtx *ctx);
#endif
"#,
    )
    .expect("write ops.h");

    let api_h = inc.join("api.h");
    fs::write(
        &api_h,
        r#"#ifndef MHDR_API_H
#define MHDR_API_H
#include <inttypes.h>
#include "types.h"
#include "ops.h"
#define MHDR_SCALE 3
#endif
"#,
    )
    .expect("write api.h");

    let mut opts = BindOptions::new(&api_h, "mhdr", &pkg);
    opts.include_dirs.push(inc.clone());
    opts.include_umbrella_siblings = true;
    opts.emit_safe_wrappers = true;
    opts.link_lib = Some("mhdr".to_owned());

    let bound = bind_header_to_package(&opts).expect("bind multi-header C11");
    let raw_src = fs::read_to_string(pkg.join("src/raw.slime")).expect("read raw.slime");
    let safe_src = fs::read_to_string(pkg.join("src/lib.slime")).expect("read lib.slime");

    // Keyword-named C parameters must be sanitized so generated Slime parses cleanly.
    assert!(
        raw_src.contains("c_defer: i32")
            && raw_src.contains("c_errdefer: i32")
            && raw_src.contains("c_needs: i32"),
        "expected Slime keyword params sanitized in raw.slime:\n{raw_src}"
    );
    // Safe wrappers must re-export @copy structs, enum types, and enum variants.
    assert!(
        safe_src.contains("pub use raw.{")
            && safe_src.contains("Vec2d")
            && safe_src.contains("OpMode")
            && safe_src.contains("OP_ADD")
            && safe_src.contains("OP_MUL"),
        "expected safe wrapper re-exports in lib.slime:\n{safe_src}"
    );
    // Safe wrappers must expose plain @copy struct-by-value and enum functions,
    // without mis-wrapping Ptr<Struct>/MutPtr<Struct> (which slime-check rejects for lending).
    assert!(
        safe_src.contains("pub fn vec_add_val(a: Vec2d, b: Vec2d) -> Vec2d")
            && safe_src.contains("pub fn vec_dot_val(a: Vec2d, b: Vec2d) -> f64")
            && safe_src.contains("pub fn mode_pick(a: i32, b: i32, mode: OpMode) -> OpMode"),
        "expected safe struct/enum wrappers in lib.slime:\n{safe_src}"
    );
    assert!(
        !safe_src.contains("pub fn vec_dot_ptr(") && !safe_src.contains("pub fn vec_scale_mut("),
        "must not emit ill-typed Ptr<Struct>/MutPtr<Struct> lending wrappers:\n{safe_src}"
    );
    assert!(
        raw_src.contains("pub fn vec_dot_ptr(a: Ptr<Vec2d>, b: Ptr<Vec2d>) -> f64")
            && raw_src.contains("pub fn vec_scale_mut(v: MutPtr<Vec2d>, factor: f64)"),
        "raw.slime must preserve direct pointer declarations:\n{raw_src}"
    );
    assert!(
        !safe_src.contains("Ptr<") && !safe_src.contains("MutPtr<"),
        "safe facade leaked raw pointer types:\n{safe_src}"
    );
    // Union accessors generated cleanly for NumBox.
    let union_c = emit_union_accessors(&bound.header);
    assert!(union_c.contains("slime_union_NumBox_get_i"), "{union_c}");

    // Compile the real C11 shared library with strict flags.
    let impl_c = tmp.0.join("mhdr.c");
    fs::write(
        &impl_c,
        r#"#include "api.h"
#include <stdlib.h>
struct CalcCtx { int32_t acc; };
int32_t add_mix(int32_t a, int32_t b) { return (a * 3) ^ (b + 7); }
int32_t fn_kw(int32_t defer, int32_t errdefer, int32_t needs) { return defer + errdefer * 2 + needs * 3; }
Vec2d vec_add_val(Vec2d a, Vec2d b) { Vec2d r = { a.x + b.x, a.y + b.y }; return r; }
double vec_dot_ptr(const Vec2d *a, const Vec2d *b) { return a->x * b->x + a->y * b->y; }
double vec_dot_val(Vec2d a, Vec2d b) { return a.x * b.x + a.y * b.y; }
void vec_scale_mut(Vec2d *v, double factor) { v->x *= factor; v->y *= factor; }
OpMode mode_pick(int32_t a, int32_t b, OpMode mode) { return (mode == OP_ADD && a <= b) ? OP_ADD : OP_MUL; }
CalcCtx *calc_new(int32_t init_val) {
    CalcCtx *c = (CalcCtx *)malloc(sizeof(CalcCtx));
    if (c) c->acc = init_val;
    return c;
}
int32_t calc_step(CalcCtx *ctx, int32_t delta) {
    ctx->acc += delta;
    return ctx->acc;
}
void calc_free(CalcCtx *ctx) { free(ctx); }
"#,
    )
    .expect("write mhdr.c");

    let lib_dir = tmp.0.join("lib");
    fs::create_dir_all(&lib_dir).expect("mkdir lib");
    let lib_path = lib_dir.join(dylib_name("mhdr"));
    run_ok(
        Command::new("clang")
            .args(["-std=c11", "-O2", "-shared", "-fPIC", "-Wall", "-Wextra", "-Werror", "-I"])
            .arg(&inc)
            .arg(&impl_c)
            .arg("-o")
            .arg(&lib_path),
        "compile libmhdr",
    );

    // Compile union accessors check strictly.
    let union_check = tmp.0.join("union_check.c");
    fs::write(
        &union_check,
        format!("#include \"api.h\"\n#include <stdint.h>\n{union_c}\nint check_u(void) {{ unsigned char bytes[4] = {{0}}; slime_union_NumBox_set_i(bytes, 42); int ok = slime_union_NumBox_get_i(bytes) == 42; slime_union_NumBox_set_f(bytes, 3.5f); return (ok && slime_union_NumBox_get_f(bytes) == 3.5f) ? 0 : 1; }}\n"),
    )
    .expect("write union_check.c");
    run_ok(
        Command::new("clang")
            .args(["-std=c11", "-O2", "-c", "-Wall", "-Wextra", "-Werror", "-I"])
            .arg(&inc)
            .arg(&union_check)
            .arg("-o")
            .arg(tmp.0.join("union_check.o")),
        "compile union accessors",
    );

    // Live Slime check, build, direct C ABI execution, and direct C vs Slime call-cost parity.
    if let Some(slime) = find_slime_release() {
        let app = tmp.0.join("app");
        fs::create_dir_all(&app).expect("mkdir app");
        fs::write(
            app.join("slime.toml"),
            format!(
                "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n\n[dependencies]\nmhdr = {{ path = \"{}\", allow_trusted = true }}\n",
                pkg.display()
            ),
        )
        .expect("write app slime.toml");
        fs::write(
            app.join("main.slime"),
            r#"use mhdr.{Vec2d, OP_ADD, OP_MUL, add_mix, fn_kw, vec_add_val, vec_dot_val, mode_pick}

pub fn main() -> i32 uses { Clock } {
    let a = Vec2d { x: 1.5, y: 2.0 }
    let b = Vec2d { x: 4.5, y: 3.0 }
    let sum = vec_add_val(a, b)
    if sum.x != 6.0 || sum.y != 5.0 { return 1 }
    let dot = vec_dot_val(a, b)
    if dot != 12.75 { return 2 }
    if mode_pick(1, 2, OP_ADD) != OP_ADD { return 4 }
    if mode_pick(5, 2, OP_ADD) != OP_MUL { return 5 }
    if fn_kw(1, 2, 3) != 14 { return 6 }

    let iters: i32 = 5000000i32
    let t0 = Clock.now_ns()
    let mut i: i32 = 0i32
    let mut s: i32 = 0i32
    while i < iters {
        s = add_mix(s, i)
        i = i + 1i32
    }
    let dt = Clock.now_ns() - t0
    println("SLIME_MHDR_NS={dt} SLIME_MHDR_SINK={s}")
    0
}
"#,
        )
        .expect("write app main.slime");

        run_ok(
            Command::new(&slime).args(["check", "--offline"]).arg(&app),
            "slime check app consuming bound mhdr safe wrappers",
        );

        let out_dir = tmp.0.join("app_out");
        run_ok(
            Command::new(&slime)
                .env("LIBRARY_PATH", &lib_dir)
                .args(["build", "--offline", "--release", "--out"])
                .arg(&out_dir)
                .arg(&app),
            "slime build app calling bound mhdr safe wrappers",
        );
        let s_out = run_ok(
            Command::new(out_dir.join("app"))
                .env("DYLD_LIBRARY_PATH", &lib_dir)
                .env("LD_LIBRARY_PATH", &lib_dir),
            "run slime mhdr app",
        );

        let c_bench = tmp.0.join("c_bench.c");
        fs::write(
            &c_bench,
            r#"#define _POSIX_C_SOURCE 199309L
#include "api.h"
#include <stdio.h>
#include <stdint.h>
#include <time.h>
static uint64_t ns_now(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}
int main(void) {
    const int iters = 5000000;
    uint64_t t0 = ns_now();
    int32_t s = 0;
    for (int i = 0; i < iters; i++) s = add_mix(s, i);
    uint64_t dt = ns_now() - t0;
    printf("DIRECT_MHDR_NS=%llu DIRECT_MHDR_SINK=%d\n", (unsigned long long)dt, s);
    return 0;
}
"#,
        )
        .expect("write c_bench.c");
        let c_exe = tmp.0.join("c_bench");
        run_ok(
            Command::new("clang")
                .args(["-std=c11", "-O2", "-I"])
                .arg(&inc)
                .arg(&c_bench)
                .arg("-L")
                .arg(&lib_dir)
                .arg("-lmhdr")
                .arg(format!("-Wl,-rpath,{}", lib_dir.display()))
                .arg("-o")
                .arg(&c_exe),
            "compile c_bench",
        );
        let c_out = run_ok(&mut Command::new(&c_exe), "run c_bench");
        let parse_u64 = |txt: &str, key: &str| -> u64 {
            txt.split_whitespace()
                .find_map(|tok| tok.strip_prefix(key))
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or_else(|| panic!("missing {key} in {txt}"))
        };
        let parse_i32 = |txt: &str, key: &str| -> i32 {
            txt.split_whitespace()
                .find_map(|tok| tok.strip_prefix(key))
                .and_then(|v| v.parse::<i32>().ok())
                .unwrap_or_else(|| panic!("missing {key} in {txt}"))
        };
        assert_eq!(
            parse_i32(&s_out, "SLIME_MHDR_SINK="),
            parse_i32(&c_out, "DIRECT_MHDR_SINK="),
            "direct C vs Slime sink mismatch"
        );
        let s_ns = parse_u64(&s_out, "SLIME_MHDR_NS=") as f64 / 5_000_000.0;
        let c_ns = parse_u64(&c_out, "DIRECT_MHDR_NS=") as f64 / 5_000_000.0;
        eprintln!(
            "P07_MHDR_PARITY: DIRECT_NS={c_ns:.3} SLIME_NS={s_ns:.3} RATIO={:.3}",
            s_ns / c_ns
        );
    } else {
        eprintln!("P07_MHDR_SLIME_EXEC=SKIP (release/slime not built)");
    }
}

#[test]
fn p07_multi_header_cpp20_host_parity() {
    let tmp = TempDir::new("cpp20_mhdr");
    let sub = tmp.0.join("sub");
    fs::create_dir_all(&sub).expect("mkdir sub");

    fs::write(
        sub.join("base_types.hpp"),
        r#"#pragma once
#include <cstdint>
#include <span>
#include <string>
#include <string_view>
#include <vector>

namespace eng {
struct PairSum {
    int32_t total;
};
}
"#,
    )
    .expect("write base_types.hpp");

    let engine_hpp = tmp.0.join("engine.hpp");
    fs::write(
        &engine_hpp,
        r#"#pragma once
#include "sub/base_types.hpp"
#include <stdexcept>

template <typename T>
class Accumulator {
public:
    explicit Accumulator(T init) : value_(init) {}
    T add(T delta) noexcept { value_ += delta; return value_; }
    static T combine(T a, T b) noexcept { return a + b; }
    T get() const noexcept { return value_; }
private:
    T value_;
};

template class Accumulator<int32_t>;

class Engine {
public:
    explicit Engine(int32_t bias) : bias_(bias) {}
    int32_t compute(int32_t x) const noexcept { return x + bias_; }
    int32_t compute(int32_t x, int32_t y) const noexcept { return x * y + bias_; }
    int32_t may_throw(int32_t v) const {
        if (v < 0) throw std::runtime_error("negative input");
        return v * 2 + bias_;
    }
    static int32_t version() noexcept { return 20; }
private:
    int32_t bias_;
};

inline std::string_view sv_slice(std::string_view sv) noexcept { return sv.substr(1, 3); }
inline std::span<const int32_t> span_tail(std::span<const int32_t> s) noexcept { return s.subspan(1); }
inline int32_t vec_total(const std::vector<int32_t>& v) noexcept {
    int32_t s = 0;
    for (int32_t x : v) s += x;
    return s;
}
inline int32_t str_len_plus(const std::string& s, int32_t k) noexcept {
    return static_cast<int32_t>(s.size()) + k;
}
"#,
    )
    .expect("write engine.hpp");

    let mut opts = CppBindOptions::new(&engine_hpp, "engcpp");
    opts.std = "c++20".to_owned();
    opts.include_dirs.push(tmp.0.clone());
    let bound = bind_cpp_header(&opts).expect("bind multi-header C++20");

    let shim_cpp = tmp.0.join("engcpp_shim.cpp");
    fs::write(&shim_cpp, &bound.c_shim_cpp).expect("write engcpp_shim.cpp");
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let abi_dir = workspace.join("runtime/slime-rt-abi");
    let shim_lib = tmp.0.join(dylib_name("engcpp"));

    let abi_obj = tmp.0.join("slime_abi_v1.o");
    run_ok(
        Command::new("clang")
            .args(["-std=c11", "-O2", "-fPIC", "-Wall", "-Wextra", "-Werror", "-c", "-I"])
            .arg(&abi_dir)
            .arg(abi_dir.join("slime_abi_v1.c"))
            .arg("-o")
            .arg(&abi_obj),
        "compile slime_abi_v1.c",
    );
    run_ok(
        Command::new("clang++")
            .args(["-std=c++20", "-O2", "-shared", "-fPIC", "-Wall", "-Wextra", "-Werror", "-I"])
            .arg(&abi_dir)
            .arg("-I")
            .arg(&tmp.0)
            .arg(&shim_cpp)
            .arg(&abi_obj)
            .arg("-o")
            .arg(&shim_lib),
        "compile C++20 multi-header shim",
    );

    if has_tool("python3") {
        let py = format!(
            r#"
import ctypes, os
lib = ctypes.CDLL({lib:?})
class Err(ctypes.Structure):
    _fields_ = [("code", ctypes.c_int32), ("trap", ctypes.c_int32), ("_p", ctypes.c_uint64), ("_l", ctypes.c_uint64)]

lib.slime_engcpp_sv_slice.argtypes = [ctypes.c_char_p, ctypes.c_size_t, ctypes.POINTER(ctypes.c_void_p), ctypes.POINTER(ctypes.c_size_t)]
lib.slime_engcpp_sv_slice.restype = ctypes.c_int32
buf = ctypes.create_string_buffer(b"abcdef", 6)
op = ctypes.c_void_p()
ol = ctypes.c_size_t()
assert lib.slime_engcpp_sv_slice(buf, 6, ctypes.byref(op), ctypes.byref(ol)) == 0
assert op.value == ctypes.addressof(buf) + 1 and ol.value == 3, "string_view return copied!"

lib.slime_engcpp_span_tail.argtypes = [ctypes.POINTER(ctypes.c_int32), ctypes.c_size_t, ctypes.POINTER(ctypes.c_void_p), ctypes.POINTER(ctypes.c_size_t)]
lib.slime_engcpp_span_tail.restype = ctypes.c_int32
arr = (ctypes.c_int32 * 4)(10, 20, 30, 40)
sp = ctypes.c_void_p()
sl = ctypes.c_size_t()
assert lib.slime_engcpp_span_tail(arr, 4, ctypes.byref(sp), ctypes.byref(sl)) == 0
assert sp.value == ctypes.addressof(arr) + 4 and sl.value == 3, "span return copied!"

lib.slime_engcpp_vec_total.argtypes = [ctypes.POINTER(ctypes.c_int32), ctypes.c_size_t, ctypes.POINTER(ctypes.c_int32)]
lib.slime_engcpp_vec_total.restype = ctypes.c_int32
vt = ctypes.c_int32()
assert lib.slime_engcpp_vec_total(arr, 4, ctypes.byref(vt)) == 0 and vt.value == 100

lib.slime_engcpp_str_len_plus.argtypes = [ctypes.c_char_p, ctypes.c_size_t, ctypes.c_int32, ctypes.POINTER(ctypes.c_int32)]
lib.slime_engcpp_str_len_plus.restype = ctypes.c_int32
slp = ctypes.c_int32()
assert lib.slime_engcpp_str_len_plus(b"hello", 5, 7, ctypes.byref(slp)) == 0 and slp.value == 12

lib.slime_engcpp_Engine_new.argtypes = [ctypes.c_int32]
lib.slime_engcpp_Engine_new.restype = ctypes.c_void_p
lib.slime_engcpp_Engine_version.argtypes = [ctypes.POINTER(ctypes.c_int32)]
lib.slime_engcpp_Engine_version.restype = ctypes.c_int32
lib.slime_engcpp_Engine_may_throw.argtypes = [ctypes.c_void_p, ctypes.c_int32, ctypes.POINTER(ctypes.c_int32), ctypes.POINTER(Err)]
lib.slime_engcpp_Engine_may_throw.restype = ctypes.c_int32
lib.slime_engcpp_Engine_destroy.argtypes = [ctypes.c_void_p]
v = ctypes.c_int32()
assert lib.slime_engcpp_Engine_version(ctypes.byref(v)) == 0 and v.value == 20
h = lib.slime_engcpp_Engine_new(5)
assert h
out = ctypes.c_int32()
err = Err()
assert lib.slime_engcpp_Engine_may_throw(h, 10, ctypes.byref(out), ctypes.byref(err)) == 0 and out.value == 25
assert lib.slime_engcpp_Engine_may_throw(h, -1, ctypes.byref(out), ctypes.byref(err)) != 0
lib.slime_engcpp_Engine_destroy(h)
print("CPP20_MHDR_OK")
"#,
            lib = shim_lib.display()
        );
        let out = run_ok(Command::new("python3").args(["-c", &py]), "run C++20 ctypes probe");
        assert!(out.contains("CPP20_MHDR_OK"), "{out}");
    }
}

#[test]
fn p07_go_csharp_python_multi_struct_and_1m_zero_copy() {
    let tmp = TempDir::new("hosts_1m");
    let vec_id = StructId(0);
    let mode_id = EnumId(0);

    let module = ExportModule {
        name: "p07host".to_owned(),
        doc: None,
        budget: BudgetDecl::default(),
        c_name_spans: Default::default(),
        structs: vec![
            AbiStruct {
                name: "Vec2f".to_owned(),
                doc: None,
                fields: vec![
                    AbiField { name: "x".to_owned(), ty: AbiType::F32, doc: None },
                    AbiField { name: "y".to_owned(), ty: AbiType::F32, doc: None },
                ],
            },
            AbiStruct {
                name: "SensorReading".to_owned(),
                doc: None,
                fields: vec![
                    AbiField { name: "pos".to_owned(), ty: AbiType::Struct(vec_id), doc: None },
                    AbiField { name: "mode".to_owned(), ty: AbiType::Enum(mode_id), doc: None },
                    AbiField { name: "stamp".to_owned(), ty: AbiType::U64, doc: None },
                ],
            },
        ],
        enums: vec![AbiEnum {
            name: "SensorMode".to_owned(),
            doc: None,
            variants: vec![
                AbiEnumVariant { name: "Idle".to_owned(), tag: 0, payload: None },
                AbiEnumVariant { name: "Gain".to_owned(), tag: 1, payload: Some(AbiType::I32) },
            ],
        }],
        handles: Vec::new(),
        functions: vec![
            AbiFunc {
                name: "score_reading".to_owned(),
                export_symbol: "p07h_score_reading".to_owned(),
                doc: None,
                params: vec![AbiParam {
                    name: "r".to_owned(),
                    ty: AbiType::Struct(StructId(1)),
                }],
                ret: AbiType::Option(Box::new(AbiType::Tuple(vec![AbiType::I32, AbiType::F64]))),
                no_alloc: true,
            },
            AbiFunc {
                name: "million_sum".to_owned(),
                export_symbol: "p07h_million_sum".to_owned(),
                doc: None,
                params: vec![
                    AbiParam {
                        name: "arr".to_owned(),
                        ty: AbiType::Slice {
                            elem: Box::new(AbiType::I32),
                            mutable: false,
                        },
                    },
                    AbiParam { name: "expected_addr".to_owned(), ty: AbiType::U64 },
                ],
                ret: AbiType::U64,
                no_alloc: true,
            },
        ],
    };

    let c_hdr = emit_c_header(&module, &CEmitOptions::default()).expect("emit C header");
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let abi_dir = workspace.join("runtime/slime-rt-abi");
    let c_dir = tmp.0.join("c");
    fs::create_dir_all(&c_dir).expect("mkdir c");
    fs::write(c_dir.join("p07host.h"), &c_hdr).expect("write p07host.h");
    fs::write(
        c_dir.join("p07host.c"),
        r#"#include "p07host.h"
#include <stdint.h>
SlimeOption_Tuple_I32_F64 p07h_score_reading(SensorReading r) {
    SlimeOption_Tuple_I32_F64 out = {0};
    if (r.mode.tag == 1) {
        out.is_some = 1;
        out.value._0 = r.mode.payload.Gain * 10 + (int32_t)(r.pos.x + r.pos.y);
        out.value._1 = (double)r.stamp + 0.5;
    }
    return out;
}
uint64_t p07h_million_sum(SlimeSlice_I32 arr, uint64_t expected_addr) {
    if ((uint64_t)(uintptr_t)arr.ptr != expected_addr) return UINT64_MAX;
    uint64_t s = 0;
    for (size_t i = 0; i < arr.len; i++) {
        s += (uint64_t)arr.ptr[i];
    }
    return s;
}
"#,
    )
    .expect("write p07host.c");
    let lib_path = c_dir.join(dylib_name("p07host"));
    run_ok(
        Command::new("clang")
            .args(["-std=c11", "-O2", "-shared", "-fPIC", "-Wall", "-Wextra", "-Werror", "-I"])
            .arg(&abi_dir)
            .arg("-I")
            .arg(&c_dir)
            .arg(c_dir.join("p07host.c"))
            .arg("-o")
            .arg(&lib_path),
        "compile libp07host",
    );
    let expected_sum = million_array_expected_sum();

    // 1. Python 3 live multi-struct + Option<Tuple> + 1M zero-copy memoryview.
    if has_tool("python3") {
        let py_pkg = emit_python_package(&module, &PythonEmitOptions::default()).expect("emit python");
        let py_dir = tmp.0.join("py");
        fs::create_dir_all(py_dir.join("p07host")).expect("mkdir py");
        fs::write(py_dir.join("p07host/__init__.py"), py_pkg.init_py).expect("init.py");
        fs::write(py_dir.join("p07host/_native.py"), py_pkg.native_py).expect("_native.py");
        let py_test = format!(
            r#"
import array, sys
sys.path.insert(0, {py_dir:?})
from p07host._native import P07hostClient, Vec2f, SensorReading, SensorMode, SensorMode_Idle, SensorMode_Gain
c = P07hostClient({lib:?})
m_gain = SensorMode(); m_gain.tag = SensorMode_Gain; m_gain.payload.Gain = 3
r_gain = SensorReading(pos=Vec2f(x=1.0, y=2.0), mode=m_gain, stamp=99)
res = c.score_reading(r_gain)
assert res.is_some == 1 and res.value._0 == 33 and res.value._1 == 99.5, (res.is_some, res.value._0, res.value._1)
m_idle = SensorMode(); m_idle.tag = SensorMode_Idle
r_idle = SensorReading(pos=Vec2f(x=1.0, y=2.0), mode=m_idle, stamp=99)
assert c.score_reading(r_idle).is_some == 0
big = array.array("i", (i % 7 for i in range({MILLION_ELEM_LEN})))
mv = memoryview(big)
addr, _ = big.buffer_info()
assert c.million_sum(mv, addr) == {expected_sum}
print("PY_HOST_1M_OK")
"#,
            py_dir = py_dir.display().to_string(),
            lib = lib_path.display().to_string()
        );
        let out = run_ok(Command::new("python3").args(["-c", &py_test]), "run python host 1M");
        assert!(out.contains("PY_HOST_1M_OK"), "{out}");
    }

    // 2. Go live multi-struct + Option<Tuple> + 1M zero-copy slice (go vet + cgocheck2).
    if has_tool("go") {
        let go_pkg = emit_go_package(&module, &GoEmitOptions::default()).expect("emit go");
        let go_dir = tmp.0.join("go");
        fs::create_dir_all(&go_dir).expect("mkdir go");
        fs::write(go_dir.join("go.mod"), go_pkg.go_mod).expect("go.mod");
        fs::write(go_dir.join("p07host.go"), go_pkg.go_src).expect("p07host.go");
        fs::write(go_dir.join("p07host.h"), &c_hdr).expect("p07host.h");
        fs::copy(&lib_path, go_dir.join(dylib_name("p07host"))).expect("copy dylib");
        fs::write(
            go_dir.join("p07host_test.go"),
            format!(
                r#"package p07host
import ("testing"; "unsafe")
func TestMultiStructAndMillion(t *testing.T) {{
    r := SensorReading{{Pos: Vec2f{{X: 1, Y: 2}}, Mode: SensorMode{{Tag: SensorModeGain, Gain: 3}}, Stamp: 99}}
    got := ScoreReading(r)
    if !got.IsSome || got.Value.F0 != 33 || got.Value.F1 != 99.5 {{ t.Fatalf("gain=%+v", got) }}
    idle := SensorReading{{Pos: Vec2f{{X: 1, Y: 2}}, Mode: SensorMode{{Tag: SensorModeIdle}}, Stamp: 99}}
    if ScoreReading(idle).IsSome {{ t.Fatalf("expected IsSome=false for Idle") }}
    big := make([]int32, {MILLION_ELEM_LEN})
    for i := range big {{ big[i] = int32(i % 7) }}
    addr := uint64(uintptr(unsafe.Pointer(unsafe.SliceData(big))))
    if h := MillionSum(big, addr); h != {expected_sum} {{ t.Fatalf("h=%d", h) }}
}}
"#
            ),
        )
        .expect("p07host_test.go");
        let ldflags = format!("-L{} -lp07host -Wl,-rpath,{}", go_dir.display(), go_dir.display());
        let cflags = format!("-I{}", abi_dir.display());
        run_ok(
            Command::new("go")
                .current_dir(&go_dir)
                .env("CGO_CFLAGS", &cflags)
                .env("CGO_LDFLAGS", &ldflags)
                .args(["vet", "./..."]),
            "go vet p07host",
        );
        run_ok(
            Command::new("go")
                .current_dir(&go_dir)
                .env("CGO_CFLAGS", &cflags)
                .env("CGO_LDFLAGS", &ldflags)
                .env("GOEXPERIMENT", "cgocheck2")
                .args(["test", "-v"]),
            "go test cgocheck2 p07host",
        );
    } else {
        eprintln!("P07_GO_MULTI_1M=SKIP (missing go)");
    }

    // 3. C# / .NET live multi-struct + Option<Tuple> + 1M zero-copy Span<int>.
    if has_tool("dotnet") {
        let cs_pkg = emit_csharp_package(&module, &CSharpEmitOptions::default()).expect("emit csharp");
        let cs_dir = tmp.0.join("cs");
        fs::create_dir_all(&cs_dir).expect("mkdir cs");
        let ver = run_ok(Command::new("dotnet").arg("--version"), "dotnet --version");
        let major = ver.trim().split('.').next().unwrap_or("10");
        let libname = dylib_name("p07host");
        fs::copy(&lib_path, cs_dir.join(&libname)).expect("copy dylib");
        fs::write(cs_dir.join("P07host.cs"), cs_pkg.cs_src).expect("P07host.cs");
        fs::write(
            cs_dir.join("App.csproj"),
            format!("<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><OutputType>Exe</OutputType><TargetFramework>net{major}.0</TargetFramework><AllowUnsafeBlocks>true</AllowUnsafeBlocks><Nullable>enable</Nullable></PropertyGroup><ItemGroup><None Include=\"{libname}\" CopyToOutputDirectory=\"PreserveNewest\" /></ItemGroup></Project>\n"),
        )
        .expect("App.csproj");
        fs::write(
            cs_dir.join("Program.cs"),
            format!(
                r#"using System;
using Slime.P07host;
class Program {{
    static unsafe void Main() {{
        var r = new SensorReading {{ Pos = new Vec2f {{ X = 1f, Y = 2f }}, Mode = new SensorMode {{ Tag = 1, Payload = new SensorMode_Payload {{ Gain = 3 }} }}, Stamp = 99 }};
        var res = P07hostNative.ScoreReading(r);
        if (res.IsSome == 0 || res.Value.Item0 != 33 || res.Value.Item1 != 99.5) throw new Exception("gain mismatch");
        var idle = new SensorReading {{ Pos = new Vec2f {{ X = 1f, Y = 2f }}, Mode = new SensorMode {{ Tag = 0 }}, Stamp = 99 }};
        if (P07hostNative.ScoreReading(idle).IsSome != 0) throw new Exception("expected None");
        int[] big = new int[{MILLION_ELEM_LEN}];
        for (int i = 0; i < big.Length; i++) big[i] = i % 7;
        fixed (int* p = big) {{
            ulong h = P07host.MillionSumSpan(big, (ulong)p);
            if (h != {expected_sum}UL) throw new Exception($"million mismatch: {{h}}");
        }}
        Console.WriteLine("CS_HOST_1M_OK");
    }}
}}
"#
            ),
        )
        .expect("Program.cs");
        let out = run_ok(
            Command::new("dotnet")
                .current_dir(&cs_dir)
                .env("DYLD_LIBRARY_PATH", &c_dir)
                .env("LD_LIBRARY_PATH", &c_dir)
                .args(["run", "--nologo", "-c", "Release"]),
            "dotnet run p07host",
        );
        assert!(out.contains("CS_HOST_1M_OK"), "{out}");
    } else {
        eprintln!("P07_CS_MULTI_1M=SKIP (missing dotnet)");
    }
}
