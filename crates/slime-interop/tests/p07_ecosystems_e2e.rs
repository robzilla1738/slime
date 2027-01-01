//! P07 end-to-end cross-ecosystem verification:
//! - Compiles a real C11 shared library (`libslime_p07_core.{dylib,so}`) implementing the
//!   shared buffer processor, streaming decoder, 1,000,000-element zero-copy kernel,
//!   cancellation-during-callback hook, and destructor-once counter.
//! - Exercises generated surfaces live in C11, C++17, C++20, Swift, Node/TS, Python,
//!   C#/.NET, Go, and JVM/JNI (`javac`/`java` when JDK present), plus WIT emission,
//!   `emit_ecosystem_package` for all 8 ecosystems, `bind_cpp_header`,
//!   `emit_ownership_debug_shim`, `emit_sandbox_shim`, and unmodified C library call-cost parity.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use slime_interop::{
    bind_cpp_header, bind_header, emit_c_header, emit_conformance_c_header,
    emit_csharp_package, emit_ecosystem_package, emit_go_package, emit_kotlin_package,
    emit_mjs_wrapper, emit_ownership_debug_shim, emit_python_package, emit_sandbox_shim,
    emit_swift_wrapper, emit_ts_declarations, emit_union_accessors, emit_variadic_trampolines,
    emit_wit_interface, fnv1a64, format_variadic_wrapper_notes, million_array_expected_sum,
    parse_cpp_ast_summary, shared_conformance_vectors, AbiEnum, AbiEnumVariant, AbiField, AbiFunc,
    AbiParam, AbiStruct, AbiType, BindOptions, BudgetDecl, CEmitOptions, CppBindOptions, CType,
    CSharpEmitOptions, Ecosystem, EnumId, ExportModule, GoEmitOptions, HandleId, KotlinEmitOptions,
    OpaqueHandle, Passing, PythonEmitOptions, SandboxPolicy, StructId, SwiftEmitOptions,
    TsEmitOptions, VariadicWrapperSpec, WitEmitOptions, MILLION_ELEM_LEN,
};

struct CleanDir(PathBuf);
impl CleanDir {
    fn new(label: &str) -> Self {
        let dir = env::temp_dir().join(format!(
            "slime_p07_e2e_{label}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }
}
impl Drop for CleanDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn core_module() -> ExportModule {
    ExportModule {
        name: "p07core".to_owned(),
        doc: Some("Shared P07 conformance kernel".to_owned()),
        budget: BudgetDecl::default(),
        c_name_spans: Default::default(),
        structs: vec![AbiStruct {
            name: "ScaleResult".to_owned(),
            doc: None,
            fields: vec![AbiField { name: "sum".to_owned(), doc: None, ty: AbiType::F64 }],
        }],
        enums: vec![],
        handles: vec![],
        functions: vec![
            AbiFunc {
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
                ret: AbiType::Struct(StructId(0)),
                no_alloc: true,
            },
            AbiFunc {
                name: "million_sum".to_owned(),
                export_symbol: "slime_million_sum".to_owned(),
                doc: None,
                params: vec![
                    AbiParam {
                        name: "arr".to_owned(),
                        ty: AbiType::Slice { elem: Box::new(AbiType::I32), mutable: false },
                    },
                    AbiParam { name: "expected_addr".to_owned(), ty: AbiType::U64 },
                ],
                ret: AbiType::U64,
                no_alloc: true,
            },
            AbiFunc {
                name: "stream_decode".to_owned(),
                export_symbol: "slime_stream_decode_bytes".to_owned(),
                doc: None,
                params: vec![AbiParam {
                    name: "bytes".to_owned(),
                    ty: AbiType::Slice { elem: Box::new(AbiType::U8), mutable: false },
                }],
                ret: AbiType::U64,
                no_alloc: true,
            },
        ],
    }
}

fn core_c_impl() -> &'static str {
    r#"
#include "p07core.h"
#include "slime_p07_conformance.h"
#include <stdint.h>
#include <stddef.h>

ScaleResult slime_scale_and_sum(SlimeMutSlice_F32 data, float factor) {
    double sum = 0.0;
    for (size_t i = 0; i < data.len; i++) {
        data.ptr[i] *= factor;
        sum += (double)data.ptr[i];
    }
    ScaleResult r;
    r.sum = sum;
    return r;
}

/* Verifies exact zero-copy pointer identity (when expected_addr != 0) and sums array. */
uint64_t slime_million_sum(SlimeSlice_I32 arr, uint64_t expected_addr) {
    if (arr.len != SLIME_CONF_MILLION_LEN) return 0u;
    if (expected_addr != 0u && (uint64_t)(uintptr_t)arr.ptr != expected_addr) {
        return UINT64_MAX; /* copy detected! */
    }
    uint64_t sum = 0u;
    for (size_t i = 0; i < arr.len; i++) {
        sum += (uint64_t)(uint32_t)arr.ptr[i];
    }
    return sum;
}

uint64_t slime_stream_decode_bytes(SlimeSlice_U8 bytes) {
    uint64_t h = 0xcbf29ce484222325ULL;
    for (size_t i = 0; i < bytes.len; i++) {
        h ^= (uint64_t)bytes.ptr[i];
        h *= 0x00000100000001b3ULL;
    }
    return h;
}
"#
}

fn has_tool(name: &str) -> bool {
    Command::new(if cfg!(windows) { "where.exe" } else { "which" })
        .arg(name)
        .output()
        .is_ok_and(|o| o.status.success())
}

#[path = "support/p07_jvm.rs"]
mod jvm;
use jvm::{jdk_bin, jni_platform};

fn host_command(program: impl AsRef<std::ffi::OsStr>, lib_dir: &Path) -> Command {
    let mut cmd = Command::new(program);
    if cfg!(windows) {
        prepend_path(&mut cmd, "PATH", lib_dir);
    } else {
        cmd.env("LD_LIBRARY_PATH", lib_dir).env("DYLD_LIBRARY_PATH", lib_dir);
    }
    cmd
}

fn dylib_name(stem: &str) -> String {
    if cfg!(target_os = "macos") {
        format!("lib{stem}.dylib")
    } else if cfg!(windows) {
        format!("{stem}.dll")
    } else {
        format!("lib{stem}.so")
    }
}

fn build_shared_core(dir: &Path, module: &ExportModule) -> PathBuf {
    let hdr = emit_c_header(module, &CEmitOptions::default()).expect("c header");
    fs::write(dir.join("p07core.h"), &hdr).expect("write p07core.h");
    fs::write(dir.join("slime_p07_conformance.h"), emit_conformance_c_header()).expect("write conf h");
    fs::write(dir.join("p07core.c"), core_c_impl()).expect("write p07core.c");
    build_shared_module(dir, module)
}

fn build_shared_module(dir: &Path, module: &ExportModule) -> PathBuf {
    let lib = dir.join(dylib_name(&module.name));
    let mut cc = Command::new("clang");
    cc.args(["-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", "-shared"]);
    if cfg!(windows) {
        let implib = lib.with_extension("lib");
        cc.arg("-Xlinker").arg(format!("/implib:{}", implib.display()));
        for function in &module.functions {
            cc.arg("-Xlinker").arg(format!("/EXPORT:{}", function.export_symbol));
        }
    } else {
        cc.arg("-fPIC");
    }
    let out = cc
        .arg(dir.join(format!("{}.c", module.name)))
        .arg("-o")
        .arg(&lib)
        .output()
        .expect("clang build shared");
    assert!(
        out.status.success(),
        "clang shared build failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    if cfg!(windows) {
        assert!(lib.with_extension("lib").is_file(), "missing import library for {lib:?}");
        let exports = run_cmd(
            Command::new("llvm-readobj").arg("--coff-exports").arg(&lib),
            "inspect DLL exports",
        );
        for function in &module.functions {
            let symbol = &function.export_symbol;
            assert!(
                exports.lines().any(|s| s.trim().strip_prefix("Name: ") == Some(symbol.as_str())),
                "missing {symbol} in {lib:?}: {exports}"
            );
        }
    }
    lib
}

fn prepend_path(cmd: &mut Command, key: &str, dir: &Path) {
    let current = env::var_os(key);
    let paths = std::iter::once(dir.to_owned())
        .chain(current.iter().flat_map(env::split_paths));
    cmd.env(key, env::join_paths(paths).expect("join search paths"));
}

fn run_cmd(cmd: &mut Command, label: &str) -> String {
    let out = cmd.output().unwrap_or_else(|e| panic!("{label} spawn failed: {e}"));
    assert!(
        out.status.success(),
        "{label} failed (rc={:?}):\nstdout={}\nstderr={}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn p07_emit_all_8_ecosystems_and_run_every_available_host() {
    let dir = CleanDir::new("hosts");
    let m = core_module();
    let expected_sum = million_array_expected_sum();
    let expected_fnv = fnv1a64(b"slime-p07-ok");

    for eco in Ecosystem::ALL {
        let sub = dir.0.join(eco.slug());
        let files = emit_ecosystem_package(&m, eco, &sub).expect("emit ecosystem");
        assert!(files.iter().any(|f| f == "conformance_vectors.json"));
        assert!(files.iter().any(|f| f == "slime_p07_conformance.h"));
    }

    let core_dir = dir.0.join("core");
    fs::create_dir_all(&core_dir).expect("mkdir core");
    let shared_lib = build_shared_core(&core_dir, &m);

    let mut matrix = vec!["cpp17=PASS", "cpp20=PASS"];
    let cpp_dir = dir.0.join("cpp");
    fs::copy(core_dir.join("slime_p07_conformance.h"), cpp_dir.join("slime_p07_conformance.h")).expect("p07 test");
    let cpp_driver = r#"
#include "p07core.hpp"
#include "slime_p07_conformance.h"
#include <cassert>
#include <cstdint>
#include <cstdio>
#include <vector>
#include <string_view>

int main() {
    using namespace slime::p07core;
    std::vector<float> buf = {1.f, 2.f, 3.f, 4.f};
    SlimeMutSlice_F32 ms = to_mut_slice(buf);
    MutSliceView<float> mv = mut_view_of(ms);
    assert(mv.data() == buf.data());
    ScaleResult sr = slime_scale_and_sum(ms, 2.0f);
    assert((uint64_t)sr.sum == SLIME_CONF_BUFFER_SCALE_SUM);

    std::vector<int32_t> big(SLIME_CONF_MILLION_LEN);
    for (size_t i = 0; i < big.size(); i++) big[i] = (int32_t)(i % 7u);
    SlimeSlice_I32 bs = to_slice(big);
    assert(bs.ptr == big.data());
    assert(slime_million_sum(bs, (uint64_t)(uintptr_t)big.data()) == SLIME_CONF_MILLION_SUM);

    std::string_view s = "slime-p07-ok";
    SlimeSlice_U8 sb{ (const uint8_t*)s.data(), s.size() };
    assert(slime_stream_decode_bytes(sb) == SLIME_CONF_STREAM_FNV1A);

    CancelToken tok;
    assert(!tok.is_cancelled());
    tok.cancel();
    assert(tok.is_cancelled());

    bool released = false;
    { RetainedBuffer rb(big.data(), big.size() * sizeof(int32_t), [&]() { released = true; }); assert(rb.active()); }
    assert(released);

    ThreadAffinityGuard ag;
    assert(ag.is_owner_thread());
#if __cplusplus >= 202002L
    auto sp = mv.as_span();
    assert(sp.data() == buf.data());
#endif
    std::puts("CPP_OK");
    return 0;
}
"#;
    fs::write(cpp_dir.join("driver.cpp"), cpp_driver).expect("p07 test");
    let link_lib = if cfg!(windows) {
        core_dir.join("p07core.lib")
    } else {
        shared_lib.clone()
    };
    for std_flag in ["-std=c++17", "-std=c++20"] {
        let bin = cpp_dir.join(format!(
            "driver_{}{}",
            &std_flag[5..],
            if cfg!(windows) { ".exe" } else { "" }
        ));
        let mut cc_cpp = Command::new("clang++");
        cc_cpp
            .args([std_flag, "-O2", "-Wall", "-Wextra", "-Werror", "-pedantic"])
            .arg(cpp_dir.join("driver.cpp"))
            .arg(&link_lib);
        if !cfg!(windows) {
            cc_cpp.arg(format!("-Wl,-rpath,{}", core_dir.display()));
        }
        run_cmd(cc_cpp.arg("-o").arg(&bin), &format!("compile {std_flag}"));
        let mut run_cpp = Command::new(&bin);
        if cfg!(windows) {
            let cur = std::env::var_os("PATH").unwrap_or_default();
            let mut p = std::ffi::OsString::from(core_dir.as_os_str());
            p.push(";");
            p.push(cur);
            run_cpp.env("PATH", p);
        }
        let out = run_cmd(&mut run_cpp, &format!("run {std_flag}"));
        assert!(out.contains("CPP_OK"));
    }

    // 2. Python 3 live execution (zero-copy 1M elements, forced gc.collect() inside C callback, itemsize mismatch rejection).
    if has_tool("python3") {
        let py_dir = dir.0.join("python");
        let py_test = format!(
            r#"
import ctypes, gc, sys
sys.path.insert(0, r"{py_dir}")
from slime_p07core import P07coreClient, CancelToken, RetainedBuffer, ThreadAffinity, SlimeError, buffer_address

client = P07coreClient(r"{shared_lib}")
buf = (ctypes.c_float * 4)(1.0, 2.0, 3.0, 4.0)
sr = client.scale_and_sum(buf, 2.0)
assert int(sr.sum) == 20, sr.sum

n = {MILLION_ELEM_LEN}
big = (ctypes.c_int32 * n)()
for i in range(n):
    big[i] = i % 7
addr = buffer_address(big)
got = client.million_sum(big, addr)
assert got == {expected_sum}, f"python sum={{got}}"

# Reject itemsize mismatch (bytearray has itemsize=1 vs c_int32=4) rather than 4x overread.
try:
    client.million_sum(bytearray(40), 0)
    raise AssertionError("expected SlimeError for itemsize mismatch")
except SlimeError:
    pass

raw = bytearray(b"slime-p07-ok")
assert client.stream_decode(raw) == {expected_fnv}

# Run gc.collect() *inside* a C-invoked callback frame while a retained buffer is alive.
gc_in_cb = [0]
cb_type = ctypes.CFUNCTYPE(ctypes.c_int, ctypes.c_int)
def _cb(v):
    gc.collect()
    gc_in_cb[0] = v + 1
    return gc_in_cb[0]
c_cb = cb_type(_cb)
tok = CancelToken()
assert not tok.is_cancelled
rel = [0]
with RetainedBuffer(big, lambda: rel.__setitem__(0, rel[0] + 1)) as rb:
    assert c_cb(41) == 42 and gc_in_cb[0] == 42
    assert rb.active and rb.address == addr
    tok.cancel()
assert tok.is_cancelled
assert rel[0] == 1
ThreadAffinity().check()
print("PYTHON_OK")
"#,
            py_dir = py_dir.display(),
            shared_lib = shared_lib.display(),
        );
        let out = run_cmd(Command::new("python3").args(["-c", &py_test]), "python3 host");
        assert!(out.contains("PYTHON_OK"));
        matrix.push("python=PASS");
    } else {
        matrix.push("python=SKIP");
    }

    // 3. Node / TS live 1,000,000-element zero-copy Int32Array kernel + ScaleResult + FNV-1a
    //    + AbortSignal + real WebAssembly.Memory.grow() epoch + thread affinity.
    if has_tool("node") {
        let node_dir = dir.0.join("node");
        let host_src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../runtime/slime-rt-web/slime_host.mjs");
        fs::copy(&host_src, node_dir.join("slime_host.mjs")).expect("p07 test");
        let node_test = format!(
            r#"
import assert from "node:assert/strict";
import {{ loadP07core, createCancelToken, retainBuffer, checkThreadAffinity, threadAffinityOwner }} from "./p07core.mjs";

function lebU(n) {{
  const out = [];
  let v = BigInt(n);
  do {{
    let b = Number(v & 0x7fn);
    v >>= 7n;
    if (v !== 0n) b |= 0x80;
    out.push(b);
  }} while (v !== 0n);
  return out;
}}
function lebS(n) {{
  const out = [];
  let v = BigInt(n);
  while (true) {{
    const b = Number(v & 0x7fn);
    v >>= 7n;
    if ((v === 0n && (b & 0x40) === 0) || (v === -1n && (b & 0x40) !== 0)) {{
      out.push(b);
      return out;
    }}
    out.push(b | 0x80);
  }}
}}
function vec(items) {{
  const flat = items.flat();
  return [...lebU(items.length), ...flat];
}}
function sec(id, bytes) {{
  return [id, ...lebU(bytes.length), ...bytes];
}}
function str(s) {{
  const b = [...new TextEncoder().encode(s)];
  return [...lebU(b.length), ...b];
}}

const I32 = 0x7f, I64 = 0x7e, F32 = 0x7d, F64 = 0x7c, VOID = 0x40;
const wasmBytes = new Uint8Array([
  0x00,0x61,0x73,0x6d, 0x01,0x00,0x00,0x00,
  // Type section:
  // t0: (i32 ret, i32 ptr, i32 len, f32 factor) -> ()
  // t1: (i32 ptr, i32 len, i64 expected_addr) -> i64
  // t2: (i32 ptr, i32 len) -> i64
  ...sec(1, vec([
    [0x60, ...vec([I32, I32, I32, F32]), ...vec([])],
    [0x60, ...vec([I32, I32, I64]), ...vec([I64])],
    [0x60, ...vec([I32, I32]), ...vec([I64])],
  ])),
  // Function section
  ...sec(3, vec([[0], [1], [2]])),
  // Memory section: 1 memory, initial=64 pages (4 MiB >= 1,000,000 * 4 B), max=128
  ...sec(5, vec([[0x01, ...lebU(64), ...lebU(128)]])),
  // Export section
  ...sec(7, vec([
    [...str("memory"), 0x02, 0x00],
    [...str("slime_scale_and_sum"), 0x00, 0x00],
    [...str("slime_million_sum"), 0x00, 0x01],
    [...str("slime_stream_decode_bytes"), 0x00, 0x02],
  ])),
  // Code section
  ...sec(10, vec([
    // f0: slime_scale_and_sum(ret=0, ptr=1, len=2, factor=3)
    // locals: i=4 (i32), addr=5 (i32), v=6 (f32), sum=7 (f64)
    (() => {{
      const body = [
        ...vec([[1, I32], [1, I32], [1, F32], [1, F64]]),
        0x03, VOID, // loop
          0x20, 4, 0x20, 2, 0x49, // i < len (lt_u)
          0x04, VOID, // if
            0x20, 1, 0x20, 4, 0x41, 2, 0x74, 0x6a, 0x21, 5, // addr = ptr + (i << 2)
            0x20, 5, 0x2a, 2, 0, 0x20, 3, 0x94, 0x22, 6, // v = f32.load(addr) * factor
            0x20, 5, 0x20, 6, 0x38, 2, 0, // f32.store(addr, v)
            0x20, 7, 0x20, 6, 0xbb, 0xa0, 0x21, 7, // sum += f64(v)
            0x20, 4, 0x41, 1, 0x6a, 0x21, 4, // i++
            0x0c, 1, // br loop
          0x0b,
        0x0b,
        0x20, 0, 0x20, 7, 0x39, 3, 0, // f64.store(ret, sum)
        0x0b,
      ];
      return [...lebU(body.length), ...body];
    }})(),
    // f1: slime_million_sum(ptr=0, len=1, exp=2) -> i64
    // locals: i=3 (i32), sum=4 (i64)
    (() => {{
      const body = [
        ...vec([[1, I32], [1, I64]]),
        0x20, 1, 0x41, ...lebS({MILLION_ELEM_LEN}), 0x47, // len != MILLION
        0x04, VOID, 0x42, 0, 0x0f, 0x0b,
        0x20, 2, 0x42, 0, 0x52, // exp != 0
        0x20, 0, 0xad, 0x20, 2, 0x52, // u64(ptr) != exp
        0x71, // i32.and
        0x04, VOID, 0x42, ...lebS(-1), 0x0f, 0x0b, // copy detected -> UINT64_MAX
        0x03, VOID, // loop
          0x20, 3, 0x20, 1, 0x49, // i < len
          0x04, VOID,
            0x20, 4,
            0x20, 0, 0x20, 3, 0x41, 2, 0x74, 0x6a,
            0x35, 2, 0, // i64.load32_u
            0x7c, 0x21, 4, // sum += elem
            0x20, 3, 0x41, 1, 0x6a, 0x21, 3, // i++
            0x0c, 1,
          0x0b,
        0x0b,
        0x20, 4,
        0x0b,
      ];
      return [...lebU(body.length), ...body];
    }})(),
    // f2: slime_stream_decode_bytes(ptr=0, len=1) -> i64 (FNV-1a 64-bit)
    // locals: i=2 (i32), h=3 (i64)
    (() => {{
      const body = [
        ...vec([[1, I32], [1, I64]]),
        0x42, ...lebS(BigInt.asIntN(64, 0xcbf29ce484222325n)), 0x21, 3,
        0x03, VOID,
          0x20, 2, 0x20, 1, 0x49,
          0x04, VOID,
            0x20, 3,
            0x20, 0, 0x20, 2, 0x6a, 0x31, 0, 0, // i64.load8_u
            0x85, // i64.xor
            0x42, ...lebS(0x00000100000001b3n),
            0x7e, // i64.mul
            0x21, 3,
            0x20, 2, 0x41, 1, 0x6a, 0x21, 2,
            0x0c, 1,
          0x0b,
        0x0b,
        0x20, 3,
        0x0b,
      ];
      return [...lebU(body.length), ...body];
    }})(),
  ])),
]);

const mod = await loadP07core(wasmBytes, {{ initialHeapOffset: 1024 }});
const mem = mod.memory;

// Zero-copy 1,000,000-element Int32Array kernel directly over WASM linear memory.
const n = {MILLION_ELEM_LEN};
const bigOffset = mem.alloc(n * 4, 4);
const big = mem.columnView(bigOffset, n, "i32");
for (let i = 0; i < n; i++) big[i] = i % 7;
assert.equal(big.buffer, mem.buffer);
assert.equal(big.byteOffset, bigOffset);

const cursorBefore = mem.bumpCursor;
const genBefore = mem.generation;
const got = mod.million_sum(big, BigInt(big.byteOffset));
assert.equal(got, {expected_sum}n, `node million_sum mismatch: ${{got}}`);
assert.equal(mem.bumpCursor, cursorBefore, "zero-copy call must not bump-allocate linear memory");
assert.equal(mem.generation, genBefore, "zero-copy call must not grow linear memory");

// Prove copy detector catches an external non-linear-memory Int32Array.
const externalCopy = new Int32Array(big);
assert.equal(mod.million_sum(externalCopy, BigInt(big.byteOffset)), 0xffffffffffffffffn);
assert.equal(mod.million_sum(externalCopy, 0n), {expected_sum}n);

// Zero-copy mutable Float32Array in-place scaling + ScaleResult struct return.
const f32Offset = mem.alloc(4 * 4, 4);
const f32View = mem.columnView(f32Offset, 4, "f32");
f32View.set([1, 2, 3, 4]);
const sr = mod.scale_and_sum(f32View, 2.0);
assert.equal(sr.sum, 20);
assert.deepEqual([...f32View], [2, 4, 6, 8]);

// Zero-copy Uint8Array FNV-1a streaming decode.
const msg = new TextEncoder().encode("slime-p07-ok");
const sOffset = mem.alloc(msg.byteLength, 1);
const sView = mem.columnView(sOffset, msg.byteLength, "u8");
sView.set(msg);
assert.equal(mod.stream_decode(sView), {expected_fnv}n);

// CancelToken (external AbortSignal), retainBuffer across real WebAssembly.Memory.grow(), and affinity.
const ac = new AbortController();
const tok = createCancelToken(ac.signal);
assert.equal(tok.cancelled, false);
ac.abort();
assert.equal(tok.cancelled, true);
assert.throws(() => tok.throwIfCancelled());

const view = new Float32Array(mem.buffer, f32Offset, 4);
let relCount = 0;
const rb = retainBuffer(mem, view, () => {{ relCount++; }});
assert.equal(rb.view, view);
assert.equal(rb.view[3], 8);
mem.grow(1); // real WebAssembly.Memory.grow() detaches ArrayBuffer
assert.throws(() => rb.view, /memory grew/);
rb.release();
rb.release();
assert.equal(relCount, 1);

checkThreadAffinity(threadAffinityOwner);
assert.throws(() => checkThreadAffinity(Symbol("other")), /affinity/);
console.log("NODE_OK");
"#,
        );
        fs::write(node_dir.join("run.mjs"), node_test).expect("p07 test");
        let out = run_cmd(
            Command::new("node").arg(node_dir.join("run.mjs")),
            "node host",
        );
        assert!(out.contains("NODE_OK"));
        matrix.push("node=PASS");
    } else {
        matrix.push("node=SKIP");
    }

    // 4. Swift live compilation & execution (zero-copy 1M elements, CancelToken, RetainedBuffer, ThreadAffinity).
    if has_tool("swiftc") {
        let sw_dir = dir.0.join("swift");
        let sw_main = format!(
            r#"
import Foundation
import SlimeP07coreC

var buf: [Float] = [1, 2, 3, 4]
let sr = scale_and_sum(data: &buf, factor: 2.0)
precondition(Int(sr.sum) == 20)

var big = [Int32](repeating: 0, count: {MILLION_ELEM_LEN})
for i in 0..<{MILLION_ELEM_LEN} {{ big[i] = Int32(i % 7) }}
let sum = big.withUnsafeBufferPointer {{ bp in
    let addr = UInt64(bitPattern: Int64(Int(bitPattern: bp.baseAddress)))
    return million_sum(arr: big, expected_addr: addr)
}}
precondition(sum == {expected_sum})

let payload = Array("slime-p07-ok".utf8)
precondition(stream_decode(bytes: payload) == {expected_fnv})

let tok = SlimeCancelToken()
tok.cancel()
precondition(tok.isCancelled)
var rel = 0
do {{
    let rb = SlimeRetainedBuffer(byteCount: 16) {{ rel += 1 }}
    rb.release()
    rb.release()
}}
precondition(rel == 1)
try SlimeThreadAffinity().check()
print("SWIFT_OK")
"#
        );
        fs::write(sw_dir.join("main.swift"), sw_main).expect("p07 test");
        let sw_bin = sw_dir.join(format!("p07_swift_bin{}", env::consts::EXE_SUFFIX));
        let mut swift = Command::new("swiftc");
        swift.arg("-I").arg(&sw_dir);
        if cfg!(windows) {
            swift.arg(&link_lib);
        } else {
            swift.arg("-L").arg(&core_dir).arg("-lp07core")
                .args(["-Xlinker", "-rpath", "-Xlinker"]).arg(&core_dir);
        }
        let out_c = swift
            .arg(sw_dir.join("P07core.swift"))
            .arg(sw_dir.join("main.swift"))
            .arg("-o")
            .arg(&sw_bin)
            .output()
            .expect("swiftc");
        assert!(
            out_c.status.success(),
            "swiftc failed:\n{}",
            String::from_utf8_lossy(&out_c.stderr)
        );
        let out = run_cmd(&mut host_command(&sw_bin, &core_dir), "swift host");
        assert!(out.contains("SWIFT_OK"));
        matrix.push("swift=PASS");
    } else {
        matrix.push("swift=SKIP");
    }

    // 5. Go cgo live execution (zero-copy 1M elements via unsafe.SliceData, context cancel, RetainedBuffer, ThreadAffinity).
    if has_tool("go") {
        let go_dir = dir.0.join("go");
        let go_test = format!(
            r#"package p07core
import (
    "context"
    "runtime"
    "testing"
    "unsafe"
)
func TestP07GoZeroCopy(t *testing.T) {{
    buf := []float32{{1, 2, 3, 4}}
    sr := ScaleAndSum(buf, 2.0)
    if uint64(sr.Sum) != 20 {{ t.Fatalf("sum=%v", sr.Sum) }}
    big := make([]int32, {MILLION_ELEM_LEN})
    for i := range big {{ big[i] = int32(i % 7) }}
    addr := uint64(uintptr(unsafe.Pointer(unsafe.SliceData(big))))
    got := MillionSum(big, addr)
    if got != {expected_sum} {{ t.Fatalf("million=%d expected={expected_sum}", got) }}
    raw := []byte("slime-p07-ok")
    if StreamDecode(raw) != {expected_fnv} {{ t.Fatalf("fnv mismatch") }}
    ctx, cancel := context.WithCancel(context.Background())
    tok, stop := NewCancelTokenFromContext(ctx)
    defer stop()
    cancel()
    runtime.GC()
    if !tok.IsCancelled() {{ t.Fatalf("expected cancelled") }}
    rel := 0
    rb := RetainBuffer(big, func() {{ rel++ }})
    rb.Release(); rb.Release()
    if rel != 1 {{ t.Fatalf("rel=%d", rel) }}
    aff := NewThreadAffinity()
    aff.Release()
}}
"#
        );
        fs::write(go_dir.join("p07core_test.go"), go_test).expect("p07 test");
        let lib_dst = go_dir.join(dylib_name("p07core"));
        fs::copy(&shared_lib, &lib_dst).expect("p07 test");
        let mut go = host_command("go", &go_dir);
        if cfg!(windows) {
            fs::copy(&link_lib, go_dir.join("p07core.lib")).expect("stage import library");
        } else {
            go.env("CGO_LDFLAGS", format!("-L{} -lp07core -Wl,-rpath,{}", go_dir.display(), go_dir.display()));
        }
        run_cmd(go.current_dir(&go_dir).args(["test", "-v"]), "go cgo host");
        matrix.push("go=PASS");
    } else {
        matrix.push("go=SKIP");
    }

    // 6. C# / .NET live execution (zero-copy fixed pinning on 1M elements, GC.Collect, CancelToken, RetainedBuffer).
    if has_tool("dotnet") {
        let cs_dir = dir.0.join("csharp");
        let app_dir = dir.0.join("csharp_app");
        fs::create_dir_all(&app_dir).expect("p07 test");
        let dotnet_ver = run_cmd(Command::new("dotnet").arg("--version"), "dotnet --version");
        let dotnet_major = dotnet_ver.trim().split('.').next().unwrap_or("10");
        let tfm = format!("net{dotnet_major}.0");
        let cs_lib_name = dylib_name("p07core");
        fs::copy(&shared_lib, app_dir.join(&cs_lib_name)).expect("p07 test");
        fs::write(
            app_dir.join("App.csproj"),
            format!("<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><OutputType>Exe</OutputType><TargetFramework>{tfm}</TargetFramework><AllowUnsafeBlocks>true</AllowUnsafeBlocks><Nullable>enable</Nullable></PropertyGroup><ItemGroup><None Include=\"{cs_lib_name}\" CopyToOutputDirectory=\"PreserveNewest\" /></ItemGroup></Project>\n"),
        ).expect("p07 test");
        fs::copy(cs_dir.join("P07core.cs"), app_dir.join("P07core.cs")).expect("p07 test");
        let cs_main = format!(
            r#"using System;
using Slime.P07core;
class Program {{
    static unsafe void Main() {{
        float[] buf = [1f, 2f, 3f, 4f];
        var srSpan = P07core.ScaleAndSumSpan(buf, 2.0f);
        if ((ulong)srSpan.Sum != 20) throw new Exception("span scale sum mismatch");
        fixed (float* p = buf) {{
            var sr = P07coreNative.ScaleAndSum(new SlimeMutSlice_F32 {{ Ptr = (IntPtr)p, Len = 4 }}, 1.0f);
            if ((ulong)sr.Sum != 20) throw new Exception("scale sum mismatch");
        }}
        int[] big = new int[{MILLION_ELEM_LEN}];
        for (int i = 0; i < big.Length; i++) big[i] = i % 7;
        fixed (int* bp = big) {{
            ulong got = P07core.MillionSumSpan(big, (ulong)bp);
            if (got != {expected_sum}UL) throw new Exception($"million mismatch: {{got}}");
        }}
        byte[] raw = System.Text.Encoding.UTF8.GetBytes("slime-p07-ok");
        ulong h = P07core.StreamDecodeSpan(raw);
        if (h != {expected_fnv}UL) throw new Exception("fnv mismatch");
        var tok = new SlimeCancelToken(); tok.Cancel();
        if (!tok.IsCancelled) throw new Exception("cancel mismatch");
        int rel = 0;
        using (var rb = new SlimeRetainedBuffer(big, () => rel++)) {{
            if (rb.Address == IntPtr.Zero) throw new Exception("null pin");
        }}
        if (rel != 1) throw new Exception("release count");
        GC.Collect(); GC.WaitForPendingFinalizers();
        new SlimeThreadAffinity().Check();
        Console.WriteLine("CSHARP_OK");
    }}
}}
"#
        );
        fs::write(app_dir.join("Program.cs"), cs_main).expect("p07 test");
        let out = run_cmd(
            Command::new("dotnet")
                .current_dir(&app_dir)
                .env("DYLD_LIBRARY_PATH", &core_dir)
                .env("LD_LIBRARY_PATH", &core_dir)
                .args(["run", "--nologo", "-c", "Release"]),
            "dotnet csharp host",
        );
        assert!(out.contains("CSHARP_OK"));
        matrix.push("csharp=PASS");
    } else {
        matrix.push("csharp=SKIP");
    }

    // 7. JVM / JNI live execution (via openjdk@21, system JDK, or JAVA_HOME / PATH javac).
    if let Some(jbin) = jdk_bin() {
        let kt_dir = dir.0.join("kotlin");
        let jni_dir = kt_dir.join("src/main/c");
        let java_home = jbin.parent().expect("p07 test");
        let inc1 = java_home.join("include");
        let inc2 = inc1.join(jni_platform());
        let jni_lib = jni_dir.join(dylib_name("p07jni"));
        let has_jni_headers = inc1.join("jni.h").exists() && (inc2.exists() || inc1.join("jni_md.h").exists());
        if has_jni_headers {
            let mut jni_cc = Command::new("clang");
            jni_cc
                .args(["-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", "-shared"]);
            if !cfg!(windows) {
                jni_cc.arg("-fPIC");
            }
            jni_cc
                .arg(format!("-I{}", inc1.display()));
            if inc2.exists() {
                jni_cc.arg(format!("-I{}", inc2.display()));
            }
            jni_cc
                .arg(format!("-I{}", jni_dir.display()))
                .arg(jni_dir.join("p07core_jni.c"))
                .arg(&link_lib);
            if !cfg!(windows) {
                jni_cc.arg(format!("-Wl,-rpath,{}", core_dir.display()));
            }
            run_cmd(jni_cc.arg("-o").arg(&jni_lib), "compile JNI bridge");
            let out_classes = dir.0.join("jvm_classes");
            fs::create_dir_all(&out_classes).expect("p07 test");
            run_cmd(
                Command::new(jbin.join("javac"))
                    .arg("-d")
                    .arg(&out_classes)
                    .arg(kt_dir.join("src/main/java/slime/generated/P07coreJni.java")),
                "javac P07coreJni",
            );
            let driver = format!(
                r#"import java.nio.*;
import slime.generated.P07coreJni;
public class Run {{
    public static void main(String[] args) {{
        System.load(args[0]);
        ByteBuffer fb = ByteBuffer.allocateDirect(4 * 4).order(ByteOrder.nativeOrder());
        FloatBuffer fl = fb.asFloatBuffer();
        fl.put(0, 1.0f); fl.put(1, 2.0f); fl.put(2, 3.0f); fl.put(3, 4.0f);
        P07coreJni.ScaleResult sr = P07coreJni.scale_and_sum(fb, 2.0f);
        if (sr == null || (long)sr.sum != 20L) throw new RuntimeException("jni scale_and_sum=" + (sr == null ? "null" : sr.sum));
        if (fl.get(0) != 2.0f || fl.get(3) != 8.0f) throw new RuntimeException("jni in-place mutation failed");

        ByteBuffer db = ByteBuffer.allocateDirect({MILLION_ELEM_LEN} * 4).order(ByteOrder.nativeOrder());
        IntBuffer ib = db.asIntBuffer();
        for (int i = 0; i < {MILLION_ELEM_LEN}; i++) ib.put(i, i % 7);
        long addr = P07coreJni.directBufferAddress(db);
        if (addr == 0L) throw new RuntimeException("directBufferAddress returned 0");
        long got = P07coreJni.million_sum(db, addr);
        if (got != {expected_sum}L) throw new RuntimeException("jni sum=" + got);
        try {{
            P07coreJni.million_sum(ByteBuffer.allocate(16), 0L);
            throw new RuntimeException("expected IllegalArgumentException for non-direct buffer");
        }} catch (IllegalArgumentException ok) {{
            // expected
        }}
        byte[] raw = "slime-p07-ok".getBytes(java.nio.charset.StandardCharsets.UTF_8);
        ByteBuffer sb = ByteBuffer.allocateDirect(raw.length);
        sb.put(raw);
        if (P07coreJni.stream_decode(sb) != {expected_fnv}L) throw new RuntimeException("jni fnv mismatch");
        System.out.println("JVM_JNI_OK");
    }}
}}
"#
            );
            fs::write(out_classes.join("Run.java"), driver).expect("p07 test");
            run_cmd(
                Command::new(jbin.join("javac"))
                    .arg("-cp")
                    .arg(&out_classes)
                    .arg("-d")
                    .arg(&out_classes)
                    .arg(out_classes.join("Run.java")),
                "javac Run",
            );
            let out = run_cmd(
                host_command(jbin.join("java"), &core_dir)
                    .arg("-cp")
                    .arg(&out_classes)
                    .arg("Run")
                    .arg(&jni_lib),
                "java JNI run",
            );
            assert!(out.contains("JVM_JNI_OK"));
            matrix.push("jvm_jni=PASS");

            if has_tool("kotlinc") {
                let kt_main = format!(
                    r#"import java.nio.ByteOrder
import slime.generated.P07core
import slime.generated.ScaleResult
import slime.generated.SlimeCancelToken
import slime.generated.SlimeRetainedBuffer
import slime.generated.SlimeThreadAffinity

fun main(args: Array<String>) {{
    P07core.load(args[0])
    val fb = P07core.allocateDirect(4 * 4)
    val fl = fb.asFloatBuffer()
    fl.put(0, 1.0f); fl.put(1, 2.0f); fl.put(2, 3.0f); fl.put(3, 4.0f)
    val sr: ScaleResult = P07core.scale_and_sum(fb, 2.0f)
    check(sr.sum.toLong() == 20L) {{ "kotlin scale_and_sum=${{sr.sum}}" }}
    check(fl.get(0) == 2.0f && fl.get(3) == 8.0f) {{ "kotlin in-place mutation failed" }}

    val db = P07core.allocateDirect({MILLION_ELEM_LEN} * 4)
    val ib = db.asIntBuffer()
    for (i in 0 until {MILLION_ELEM_LEN}) ib.put(i, i % 7)
    val addr = P07core.directBufferAddress(db)
    check(addr != 0L) {{ "kotlin directBufferAddress returned 0" }}
    val got = P07core.million_sum(db, addr)
    check(got == {expected_sum}L) {{ "kotlin million_sum=$got" }}

    val raw = "slime-p07-ok".toByteArray(Charsets.UTF_8)
    val sb = P07core.allocateDirect(raw.size)
    sb.put(raw)
    check(P07core.stream_decode(sb) == {expected_fnv}L) {{ "kotlin fnv mismatch" }}

    val tok = SlimeCancelToken()
    tok.cancel()
    check(tok.isCancelled)
    var rel = 0
    SlimeRetainedBuffer(db) {{ rel++ }}.use {{ check(it.isActive) }}
    check(rel == 1)
    SlimeThreadAffinity().check()
    println("KOTLIN_OK")
}}
"#
                );
                let kt_main_path = dir.0.join("Main.kt");
                let kt_jar = dir.0.join("p07_kotlin.jar");
                fs::write(&kt_main_path, kt_main).expect("write Main.kt");
                run_cmd(
                    Command::new(jvm::kotlin_launcher())
                        .arg("-cp")
                        .arg(&out_classes)
                        .arg(kt_dir.join("src/main/kotlin/slime/generated/P07core.kt"))
                        .arg(&kt_main_path)
                        .arg("-include-runtime")
                        .arg("-d")
                        .arg(&kt_jar),
                    "kotlinc compile P07core.kt",
                );
                let cp = env::join_paths([&kt_jar, &out_classes]).expect("JVM class path");
                let kt_out = run_cmd(
                    host_command(jbin.join("java"), &core_dir)
                        .arg("-cp")
                        .arg(&cp)
                        .arg("MainKt")
                        .arg(&jni_lib),
                    "java Kotlin run",
                );
                assert!(kt_out.contains("KOTLIN_OK"), "kt_out={kt_out}");
                matrix.push("kotlin=PASS");
            } else {
                matrix.push("kotlin=SKIP");
            }
        } else {
            matrix.push("jvm_jni=SKIP");
            matrix.push("kotlin=SKIP");
        }
    } else {
        matrix.push("jvm_jni=SKIP");
        matrix.push("kotlin=SKIP");
    }
    eprintln!("P07_HOST_MATRIX: {}", matrix.join(" "));
}

#[test]
fn p07_abi_v1_ts_envelopes_compile_and_run_in_node() {
    if !has_tool("node") {
        return;
    }
    let dir = CleanDir::new("ts_abi_v1");
    let host_src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../runtime/slime-rt-web/slime_host.mjs");
    fs::copy(&host_src, dir.0.join("slime_host.mjs")).expect("copy host");
    let m = ExportModule {
        name: "cbmod".to_owned(),
        doc: None,
        budget: BudgetDecl::default(),
        c_name_spans: Default::default(),
        structs: vec![],
        enums: vec![],
        handles: vec![],
        functions: vec![
            AbiFunc {
                name: "run_cb".to_owned(),
                export_symbol: "slime_run_cb".to_owned(),
                doc: None,
                params: vec![
                    AbiParam {
                        name: "cb".to_owned(),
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
                    AbiParam { name: "buf".to_owned(), ty: AbiType::CallerBuffer },
                    AbiParam { name: "owned".to_owned(), ty: AbiType::OwnedBuffer },
                    AbiParam { name: "err".to_owned(), ty: AbiType::AbiError },
                ],
                ret: AbiType::I32,
                no_alloc: false,
            },
            AbiFunc {
                name: "echo_owned".to_owned(),
                export_symbol: "slime_echo_owned".to_owned(),
                doc: None,
                params: vec![AbiParam { name: "owned".to_owned(), ty: AbiType::OwnedBuffer }],
                ret: AbiType::OwnedBuffer,
                no_alloc: true,
            },
            AbiFunc {
                name: "echo_err".to_owned(),
                export_symbol: "slime_echo_err".to_owned(),
                doc: None,
                params: vec![AbiParam { name: "err".to_owned(), ty: AbiType::AbiError }],
                ret: AbiType::AbiError,
                no_alloc: true,
            },
        ],
    };
    let dts = emit_ts_declarations(&m, &TsEmitOptions::default()).expect("dts");
    let mjs = emit_mjs_wrapper(&m, &TsEmitOptions::default()).expect("mjs");
    assert!(dts.contains("/// <reference lib=\"esnext.disposable\" />"));
    assert!(!mjs.contains("/// <reference"));
    assert!(dts.contains("AbortSignal"));
    assert!(mjs.contains("AbortSignal"));
    assert!(mjs.contains("FinalizationRegistry"));
    assert!(mjs.contains("_CallbackTable"));
    fs::write(dir.0.join("cbmod.mjs"), mjs).expect("write cbmod.mjs");
    run_cmd(Command::new("node").args(["--check", &dir.0.join("cbmod.mjs").to_string_lossy()]), "node --check");

    // Compile a real minimal WebAssembly module with exported memory and echo functions
    // and exercise OwnedBuffer, AbiError (UTF-8 message), Callback, and AsyncCompletion live.
    let run_mjs = r#"
import assert from "node:assert/strict";
import { loadCbmod } from "./cbmod.mjs";

// Minimal valid WASM binary exporting:
// - memory (1 page)
// - slime_run_cb(cb, done, buf, owned, err) -> i32 (stores cbId & doneId at addr 0,4; returns 42)
// - slime_echo_owned(ret, arg) (copies 40 bytes from arg to ret)
// - slime_echo_err(ret, arg) (copies 32 bytes from arg to ret)
const wasmBytes = new Uint8Array([
  0x00,0x61,0x73,0x6d, 0x01,0x00,0x00,0x00,
  // Type section (id=1): 3 types (1 + 9 + 5 + 5 = 20 bytes)
  0x01, 0x14, 0x03,
    0x60, 0x05, 0x7f,0x7f,0x7f,0x7f,0x7f, 0x01, 0x7f, // t0: (5xi32)->i32
    0x60, 0x02, 0x7f,0x7f, 0x00,                      // t1: (2xi32)->()
    0x60, 0x02, 0x7f,0x7f, 0x00,                      // t2: (2xi32)->()
  // Function section (id=3): 3 funcs
  0x03, 0x04, 0x03, 0x00, 0x01, 0x02,
  // Memory section (id=5): 1 mem, min=1 page
  0x05, 0x03, 0x01, 0x00, 0x01,
  // Export section (id=7): memory + 3 funcs
  0x07, 0x3d, 0x04,
    0x06, 0x6d,0x65,0x6d,0x6f,0x72,0x79, 0x02, 0x00,
    0x0c, 0x73,0x6c,0x69,0x6d,0x65,0x5f,0x72,0x75,0x6e,0x5f,0x63,0x62, 0x00, 0x00,
    0x10, 0x73,0x6c,0x69,0x6d,0x65,0x5f,0x65,0x63,0x68,0x6f,0x5f,0x6f,0x77,0x6e,0x65,0x64, 0x00, 0x01,
    0x0e, 0x73,0x6c,0x69,0x6d,0x65,0x5f,0x65,0x63,0x68,0x6f,0x5f,0x65,0x72,0x72, 0x00, 0x02,
  // Code section (id=10): 3 bodies
  0x0a, 0x34, 0x03,
    // f0: slime_run_cb: store i32.load(cb) at 0, i32.load(done) at 4, return 42
    0x18, 0x00,
      0x41,0x00, 0x20,0x00, 0x28,0x02,0x00, 0x36,0x02,0x00,
      0x41,0x04, 0x20,0x01, 0x28,0x02,0x00, 0x36,0x02,0x00,
      0x41,0x2a,
    0x0b,
    // f1: slime_echo_owned: memory.copy(ret, arg, 40)
    0x0c, 0x00,
      0x20,0x00, 0x20,0x01, 0x41,0x28, 0xfc,0x0a,0x00,0x00,
    0x0b,
    // f2: slime_echo_err: memory.copy(ret, arg, 32)
    0x0c, 0x00,
      0x20,0x00, 0x20,0x01, 0x41,0x20, 0xfc,0x0a,0x00,0x00,
    0x0b,
]);

const mod = await loadCbmod(wasmBytes);
const owned = mod.echo_owned({
  ptr: 0x100, len: 12, cap: 32, align: 8, flags: 1, ownerId: 0x0102030405060708n, freed: true, vtable: 0x200, ctx: 0x300,
});
assert.equal(owned.ptr, 0x100);
assert.equal(owned.len, 12);
assert.equal(owned.cap, 32);
assert.equal(owned.align, 8);
assert.equal(owned.flags, 1);
assert.equal(owned.freed, true);
assert.equal(owned.ownerId, 0x0102030405060708n);
assert.equal(owned.vtable, 0x200);
assert.equal(owned.ctx, 0x300);

const err = mod.echo_err({ code: -7, trapCode: 3, domain: 2, requiredLen: 99n, message: "érror-ok" });
assert.equal(err.code, -7);
assert.equal(err.trapCode, 3);
assert.equal(err.domain, 2);
assert.equal(err.requiredLen, 99n);
assert.equal(err.message, "érror-ok");

let syncDropped = 0;
let asyncDropped = 0;
let asyncPayload = null;
const rc = mod.run_cb(
  { fn: () => 7, dropCtx: () => { syncDropped++; }, threadSafe: true, reentrant: false },
  { onComplete: (_e, bytes) => { asyncPayload = bytes; }, dropCtx: () => { asyncDropped++; } },
  { ptr: 0, cap: 0, len: 0, align: 1 },
  owned,
  err,
);
assert.equal(rc, 42);
assert.equal(syncDropped, 1, "sync callback must drop in finally");
assert.equal(asyncDropped, 0, "async completion must outlive sync call");
const cbId = mod.memory.view.getUint32(0, true);
const doneId = mod.memory.view.getUint32(4, true);
assert.throws(() => mod.callbacks.invoke(cbId), /already dropped|unknown callback/);
mod.callbacks.invoke(doneId, null, new Uint8Array([9, 8]));
assert.deepEqual(asyncPayload, new Uint8Array([9, 8]));
assert.equal(asyncDropped, 1, "async completion drops once after invoke");
assert.throws(() => mod.callbacks.invoke(doneId, null, new Uint8Array()), /already dropped|unknown callback/);
console.log("TS_ABI_V1_OK");
"#;
    fs::write(dir.0.join("run_cb.mjs"), run_mjs).expect("write run_cb.mjs");
    let out = run_cmd(Command::new("node").arg(dir.0.join("run_cb.mjs")), "node cbmod e2e");
    assert!(out.contains("TS_ABI_V1_OK"), "stdout={out}");
}

#[test]
fn p07_round2_regressions_all_emitters() {
    let dir = CleanDir::new("r2_reg");

    // 1. Swift ABI v1 envelopes typecheck + invalid handle alignment rejected.
    let env_mod = ExportModule {
        name: "p07env".to_owned(),
        doc: None,
        budget: BudgetDecl::default(),
        c_name_spans: Default::default(),
        structs: vec![],
        enums: vec![],
        handles: vec![OpaqueHandle { name: "Sess".to_owned(), doc: None, destroy_symbol: "sess_drop".to_owned() }],
        functions: vec![AbiFunc {
            name: "env_call".to_owned(),
            export_symbol: "slime_env_call".to_owned(),
            doc: None,
            params: vec![
                AbiParam { name: "err".to_owned(), ty: AbiType::AbiError },
                AbiParam { name: "cbuf".to_owned(), ty: AbiType::CallerBuffer },
                AbiParam { name: "obuf".to_owned(), ty: AbiType::OwnedBuffer },
                AbiParam {
                    name: "cb".to_owned(),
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
            ],
            ret: AbiType::I32,
            no_alloc: false,
        }],
    };
    assert!(emit_swift_wrapper(&env_mod, &SwiftEmitOptions::default(), |_, _| Passing::Value, |_| Some((5, 4))).is_err());
    assert!(emit_swift_wrapper(&env_mod, &SwiftEmitOptions::default(), |_, _| Passing::Value, |_| Some((8, 3))).is_err());
    assert!(emit_swift_wrapper(&env_mod, &SwiftEmitOptions::default(), |_, _| Passing::Value, |_| Some((8, 8))).is_ok());
    let mut env_c_mod = env_mod.clone();
    env_c_mod.handles.clear();
    if has_tool("swiftc") {
        let sw_dir = dir.0.join("swift_env");
        fs::create_dir_all(&sw_dir).expect("mkdir swift_env");
        let rt_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../runtime/slime-rt-abi");
        fs::copy(rt_dir.join("slime_abi_v1.h"), sw_dir.join("slime_abi_v1.h")).expect("copy abi h");
        let c_hdr = emit_c_header(&env_c_mod, &CEmitOptions::default()).expect("env c header");
        fs::write(sw_dir.join("p07env.h"), c_hdr).expect("write env h");
        fs::write(
            sw_dir.join("module.modulemap"),
            "module SlimeEnvC {\n    header \"p07env.h\"\n    export *\n}\n",
        )
        .expect("write modulemap");
        let sw = emit_swift_wrapper(
            &env_c_mod,
            &SwiftEmitOptions { c_module_name: "SlimeEnvC".to_owned(), ..SwiftEmitOptions::default() },
            |_, _| Passing::Value,
            |_| None,
        )
        .expect("env swift");
        fs::write(sw_dir.join("P07env.swift"), sw).expect("write env swift");
        run_cmd(
            Command::new("swiftc")
                .args(["-typecheck", "-I"])
                .arg(&sw_dir)
                .arg(sw_dir.join("P07env.swift")),
            "swiftc -typecheck ABI v1 envelopes",
        );
    }

    // 2. Python forward-ref struct import + unsupported ABI type Err + keyword escaping.
    let fwd_mod = ExportModule {
        name: "pyfwd".to_owned(),
        doc: None,
        budget: BudgetDecl::default(),
        c_name_spans: Default::default(),
        structs: vec![
            AbiStruct {
                name: "Outer".to_owned(),
                doc: None,
                fields: vec![AbiField { name: "inner".to_owned(), doc: None, ty: AbiType::Struct(StructId(1)) }],
            },
            AbiStruct {
                name: "Inner".to_owned(),
                doc: None,
                fields: vec![AbiField { name: "from".to_owned(), doc: None, ty: AbiType::I32 }],
            },
        ],
        enums: vec![],
        handles: vec![],
        functions: vec![],
    };
    let py_fwd = emit_python_package(&fwd_mod, &PythonEmitOptions::default()).expect("py fwd");
    if has_tool("python3") {
        let pf = dir.0.join("pyfwd.py");
        fs::write(&pf, &py_fwd.native_py).expect("write pyfwd.py");
        run_cmd(
            Command::new("python3").args(["-c", &format!("import importlib.util; s=importlib.util.spec_from_file_location('pyfwd', r'{}'); m=importlib.util.module_from_spec(s); s.loader.exec_module(m); assert m.Outer._fields_[0][1] is m.Inner", pf.display())]),
            "python forward-ref struct",
        );
    }
    let bad_res_mod = ExportModule {
        name: "badty".to_owned(),
        doc: None,
        budget: BudgetDecl::default(),
        c_name_spans: Default::default(),
        structs: vec![],
        enums: vec![AbiEnum {
            name: "Payload".to_owned(),
            doc: None,
            variants: vec![AbiEnumVariant { name: "Num".to_owned(), tag: 1, payload: Some(AbiType::I32) }],
        }],
        handles: vec![],
        functions: vec![AbiFunc {
            name: "eval_payload".to_owned(),
            export_symbol: "slime_eval_payload".to_owned(),
            doc: None,
            params: vec![AbiParam { name: "p".to_owned(), ty: AbiType::Enum(EnumId(0)) }],
            ret: AbiType::Result { ok: Box::new(AbiType::I32), err: Box::new(AbiType::Void) },
            no_alloc: true,
        }],
    };
    let py_rich = emit_python_package(&bad_res_mod, &PythonEmitOptions::default()).expect("py rich");
    let go_rich = emit_go_package(&bad_res_mod, &GoEmitOptions::default()).expect("go rich");
    let kt_rich = emit_kotlin_package(&bad_res_mod, &KotlinEmitOptions::default()).expect("kt rich");
    let cs_rich = emit_csharp_package(&bad_res_mod, &CSharpEmitOptions::default()).expect("cs rich");
    assert!(py_rich.native_py.contains("ctypes.Union"));
    assert!(go_rich.go_src.contains("slime_go_set_Payload_Num"));
    assert!(kt_rich.jni_c_src.contains("slime_jni_to_c_Payload"));
    assert!(cs_rich.cs_src.contains("LayoutKind.Explicit"));

    // 3. Go returning Handle passes `go vet`.
    let go_hmod = ExportModule {
        name: "goh".to_owned(),
        doc: None,
        budget: BudgetDecl::default(),
        c_name_spans: Default::default(),
        structs: vec![],
        enums: vec![],
        handles: vec![OpaqueHandle { name: "Sess".to_owned(), doc: None, destroy_symbol: "sess_drop".to_owned() }],
        functions: vec![AbiFunc {
            name: "open_sess".to_owned(),
            export_symbol: "slime_open_sess".to_owned(),
            doc: None,
            params: vec![],
            ret: AbiType::Handle(HandleId(0)),
            no_alloc: true,
        }],
    };
    let go_pkg = emit_go_package(&go_hmod, &GoEmitOptions::default()).expect("go handle");
    assert!(go_pkg.go_src.contains("return newSess(_ret)"), "go={}", go_pkg.go_src);
    if has_tool("go") {
        let gdir = dir.0.join("go_h");
        fs::create_dir_all(&gdir).expect("mkdir go_h");
        let ch = emit_c_header(&go_hmod, &CEmitOptions::default()).expect("goh c hdr");
        let rt_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../runtime/slime-rt-abi");
        fs::copy(rt_dir.join("slime_abi_v1.h"), gdir.join("slime_abi_v1.h")).expect("copy abi h");
        fs::write(gdir.join("goh.h"), ch).expect("write goh.h");
        fs::write(gdir.join("go.mod"), go_pkg.go_mod).expect("write go.mod");
        fs::write(gdir.join("goh.go"), go_pkg.go_src).expect("write goh.go");
        run_cmd(Command::new("go").current_dir(&gdir).args(["vet", "./..."]), "go vet handle return");
    }

    // 4. Kotlin JNI `_1` escaping + Struct marshaling (including nested structs + field-type validation)
    //    + C# XML escaping & keyword escaping.
    let kt_pkg = emit_kotlin_package(
        &core_module(),
        &KotlinEmitOptions { jvm_package: "com.my_pkg".to_owned(), ..KotlinEmitOptions::default() },
    )
    .expect("kotlin my_pkg");
    assert!(kt_pkg.jni_c_src.contains("Java_com_my_1pkg_P07coreJni_"), "jni={}", kt_pkg.jni_c_src);
    assert!(kt_pkg.kotlin_src.contains("typealias ScaleResult = P07coreJni.ScaleResult"));
    assert!(kt_pkg.java_jni_src.contains("public static final class ScaleResult"));
    assert!(kt_pkg.jni_c_src.contains("com/my_pkg/P07coreJni$ScaleResult"));
    let mut kt_bad_struct = ExportModule {
        name: "ktbad".to_owned(),
        doc: None,
        budget: BudgetDecl::default(),
        c_name_spans: Default::default(),
        structs: vec![AbiStruct {
            name: "Bad".to_owned(),
            doc: None,
            fields: vec![AbiField { name: "s".to_owned(), doc: None, ty: AbiType::Str }],
        }],
        enums: vec![],
        handles: vec![],
        functions: vec![AbiFunc {
            name: "take_bad".to_owned(),
            export_symbol: "ktbad_take_bad".to_owned(),
            doc: None,
            params: vec![AbiParam { name: "b".to_owned(), ty: AbiType::Struct(StructId(0)) }],
            ret: AbiType::Void,
            no_alloc: true,
        }],
    };
    assert!(emit_kotlin_package(&kt_bad_struct, &KotlinEmitOptions::default()).is_ok());
    kt_bad_struct.structs[0].fields[0].ty =
        AbiType::Slice { elem: Box::new(AbiType::Str), mutable: false };
    assert!(emit_kotlin_package(&kt_bad_struct, &KotlinEmitOptions::default()).is_err());
    let kt_nested = ExportModule {
        name: "ktnest".to_owned(),
        doc: None,
        budget: BudgetDecl::default(),
        c_name_spans: Default::default(),
        structs: vec![
            AbiStruct {
                name: "Outer".to_owned(),
                doc: None,
                fields: vec![
                    AbiField { name: "inner".to_owned(), doc: None, ty: AbiType::Struct(StructId(1)) },
                    AbiField { name: "flag".to_owned(), doc: None, ty: AbiType::Bool },
                ],
            },
            AbiStruct {
                name: "Inner".to_owned(),
                doc: None,
                fields: vec![AbiField { name: "x".to_owned(), doc: None, ty: AbiType::I32 }],
            },
        ],
        enums: vec![],
        handles: vec![],
        functions: vec![AbiFunc {
            name: "bump".to_owned(),
            export_symbol: "ktnest_bump".to_owned(),
            doc: None,
            params: vec![AbiParam { name: "o".to_owned(), ty: AbiType::Struct(StructId(0)) }],
            ret: AbiType::Struct(StructId(0)),
            no_alloc: true,
        }],
    };
    let kt_nest_pkg = emit_kotlin_package(&kt_nested, &KotlinEmitOptions::default()).expect("kotlin nested struct");
    assert!(kt_nest_pkg.jni_c_src.contains("slime_jni_to_c_Inner"));
    assert!(kt_nest_pkg.jni_c_src.contains("slime_jni_from_c_Outer"));
    assert!(kt_nest_pkg.jni_c_src.contains("DeleteLocalRef(env, ex)"));
    assert!(kt_nest_pkg.jni_c_src.contains("JNI_TRUE : JNI_FALSE"));
    assert!(kt_nest_pkg.jni_c_src.contains("JNI_FALSE ? 1u : 0u"));

    let kt_str_mod = ExportModule {
        name: "ktstr".to_owned(),
        doc: None,
        budget: BudgetDecl::default(),
        c_name_spans: Default::default(),
        structs: vec![],
        enums: vec![],
        handles: vec![],
        functions: vec![AbiFunc {
            name: "echo_len".to_owned(),
            export_symbol: "ktstr_echo_len".to_owned(),
            doc: None,
            params: vec![AbiParam { name: "s".to_owned(), ty: AbiType::Str }],
            ret: AbiType::I32,
            no_alloc: true,
        }],
    };
    let kt_str_pkg = emit_kotlin_package(&kt_str_mod, &KotlinEmitOptions::default()).expect("kotlin str");
    assert!(kt_str_pkg.jni_c_src.contains("ExceptionCheck(env)"));
    assert!(kt_str_pkg.jni_c_src.contains("if (_sarr_s && !_s_s && _sl_s > 0)"));

    // Round 2 cpp_bind regressions: distinct scalars, strict view matching, overload/deleted/ptr/nontype/ns.
    let r2_hpp = dir.0.join("r2_edge.hpp");
    fs::write(
        &r2_hpp,
        r#"
#pragma once
#include <cstddef>
#include <string_view>
#include <vector>
#if __cplusplus >= 202002L
#include <span>
#endif
template <typename T> struct PtrBox { T v; PtrBox(T x) noexcept : v(x) {} };
template struct PtrBox<int>;
template struct PtrBox<int *>;
template <typename T, int N> struct Arr { T data[N]; int size() const noexcept { return N; } };
template struct Arr<int, 3>;
namespace ns {
struct Widget {
    int x;
    Widget(int v) noexcept : x(v) {}
    int pick(int a) const noexcept { return x + a; }
    int pick(int a, int b) const noexcept { return x + a + b; }
    int gone(int a) = delete;
};
inline int helper(int v) noexcept { return v + 1; }
}
inline size_t vec_sv(const std::vector<std::string_view> &xs) noexcept { return xs.size(); }
inline int sv_ptr(std::string_view *p) noexcept { return p ? (int)p->size() : -1; }
inline int sv_mut(std::string_view &r) noexcept { return (int)r.size(); }
inline long long vec_ll(const std::vector<long long> &xs) noexcept { return xs.empty() ? 0 : xs[0]; }
#if __cplusplus >= 202002L
inline size_t span_char(std::span<const char> s) noexcept { return s.size(); }
inline long long span_ll(std::span<const long long> s) noexcept { return s.empty() ? 0 : s[0]; }
inline int span_fix(std::span<const int, 4> s) noexcept { return s[0]; }
inline int span_ptr(std::span<int> *p) noexcept { return p ? (int)p->size() : -1; }
#endif
"#,
    )
    .expect("write r2_edge.hpp");
    let mut r2_opts = CppBindOptions::new(&r2_hpp, "r2_edge");
    r2_opts.std = "c++20".to_owned();
    let r2_bound = bind_cpp_header(&r2_opts).expect("bind r2_edge.hpp");
    assert!(r2_bound.c_shim_cpp.contains("slime_r2_edge_PtrBox_int_new"));
    assert!(r2_bound.c_shim_cpp.contains("slime_r2_edge_PtrBox_int_ptr_new"));
    assert!(r2_bound.c_shim_cpp.contains("Arr<int, 3>"));
    assert!(r2_bound.c_shim_cpp.contains("slime_r2_edge_ns_Widget_pick("));
    assert!(r2_bound.c_shim_cpp.contains("slime_r2_edge_ns_Widget_pick_1("));
    assert!(!r2_bound.c_shim_cpp.contains("Widget_gone"));
    assert!(r2_bound.c_shim_cpp.contains("ns::helper("));
    assert!(r2_bound.c_shim_cpp.contains("const char *arg0_ptr"));
    assert!(r2_bound.c_shim_cpp.contains("const long long *arg0_ptr"));
    assert!(r2_bound.c_shim_cpp.contains("std::span<const int32_t, 4>(arg0_ptr, 4u)"));
    assert!(!slime_interop::is_zero_copy_cpp_container("const std::vector<int> &"));
    assert!(!slime_interop::is_zero_copy_cpp_container("const std::vector<int> *"));
    assert!(!slime_interop::is_zero_copy_cpp_container("const std::vector<std::string_view> &"));
    assert!(!slime_interop::is_zero_copy_cpp_container("std::string_view *"));
    let r2_cpp = dir.0.join("r2_edge_shim.cpp");
    fs::write(&r2_cpp, &r2_bound.c_shim_cpp).expect("write r2_edge_shim.cpp");
    let rt_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../runtime/slime-rt-abi");
    run_cmd(
        Command::new("clang++")
            .args(["-std=c++20", "-O2", "-Wall", "-Wextra", "-Werror", "-fsyntax-only"])
            .arg(format!("-I{}", dir.0.display()))
            .arg(format!("-I{}", rt_dir.display()))
            .arg(&r2_cpp),
        "compile r2_edge_shim.cpp c++20",
    );
    let cs_pkg = emit_csharp_package(
        &core_module(),
        &CSharpEmitOptions { version: "1.0.0<beta>&1".to_owned(), ..CSharpEmitOptions::default() },
    )
    .expect("cs xml");
    assert!(cs_pkg.csproj.contains("1.0.0&lt;beta&gt;&amp;1"));
    assert!(cs_pkg.cs_src.contains("ScaleAndSumSpan"));

    // 5. WIT result forms, keyword `%type`, empty tuple Err, kebab collision Err.
    let wit_ok_mod = ExportModule {
        name: "witok".to_owned(),
        doc: None,
        budget: BudgetDecl::default(),
        c_name_spans: Default::default(),
        structs: vec![],
        enums: vec![],
        handles: vec![],
        functions: vec![
            AbiFunc {
                name: "unit_res".to_owned(),
                export_symbol: "w1".to_owned(),
                doc: None,
                params: vec![AbiParam { name: "type".to_owned(), ty: AbiType::I32 }],
                ret: AbiType::Result { ok: Box::new(AbiType::Void), err: Box::new(AbiType::Void) },
                no_alloc: true,
            },
            AbiFunc {
                name: "ok_res".to_owned(),
                export_symbol: "w2".to_owned(),
                doc: None,
                params: vec![],
                ret: AbiType::Result { ok: Box::new(AbiType::I32), err: Box::new(AbiType::Void) },
                no_alloc: true,
            },
            AbiFunc {
                name: "err_res".to_owned(),
                export_symbol: "w3".to_owned(),
                doc: None,
                params: vec![],
                ret: AbiType::Result { ok: Box::new(AbiType::Void), err: Box::new(AbiType::I32) },
                no_alloc: true,
            },
        ],
    };
    let wit = emit_wit_interface(&wit_ok_mod, &WitEmitOptions::default()).expect("wit");
    assert!(wit.contains("-> result;"), "wit={wit}");
    assert!(wit.contains("-> result<s32>;"), "wit={wit}");
    assert!(wit.contains("-> result<_, s32>;"), "wit={wit}");
    assert!(wit.contains("%type: s32"), "wit={wit}");
    let wit_empty_tuple = ExportModule {
        name: "witbad1".to_owned(),
        doc: None,
        budget: BudgetDecl::default(),
        c_name_spans: Default::default(),
        structs: vec![],
        enums: vec![],
        handles: vec![],
        functions: vec![AbiFunc {
            name: "f".to_owned(),
            export_symbol: "f".to_owned(),
            doc: None,
            params: vec![AbiParam { name: "t".to_owned(), ty: AbiType::Tuple(vec![]) }],
            ret: AbiType::Void,
            no_alloc: true,
        }],
    };
    assert!(emit_wit_interface(&wit_empty_tuple, &WitEmitOptions::default()).is_err());
    let wit_collide = ExportModule {
        name: "witbad2".to_owned(),
        doc: None,
        budget: BudgetDecl::default(),
        c_name_spans: Default::default(),
        structs: vec![],
        enums: vec![],
        handles: vec![],
        functions: vec![
            AbiFunc { name: "foo_bar".to_owned(), export_symbol: "f1".to_owned(), doc: None, params: vec![], ret: AbiType::Void, no_alloc: true },
            AbiFunc { name: "fooBar".to_owned(), export_symbol: "f2".to_owned(), doc: None, params: vec![], ret: AbiType::Void, no_alloc: true },
        ],
    };
    assert!(emit_wit_interface(&wit_collide, &WitEmitOptions::default()).is_err());

    // 6. C++ bind regressions: invalid JSON rejected, sub/api.hpp no leak, std::map comma split, no `const const`, real try/catch, OS EXT.
    assert!(parse_cpp_ast_summary("not valid json {{{", Path::new("api.hpp"), "api", "c++17").is_err());
    let ast_fixture = r#"{
      "kind": "TranslationUnitDecl",
      "inner": [
        { "kind": "CXXRecordDecl", "name": "Leaked", "loc": { "file": "sub/api.hpp" } },
        { "kind": "CXXRecordDecl", "name": "Real", "loc": { "file": "api.hpp" },
          "inner": [
            { "kind": "CXXMethodDecl", "name": "put", "type": { "qualType": "void (const std::map<int, int> &)" } }
          ]
        }
      ]
    }"#;
    let parsed = parse_cpp_ast_summary(ast_fixture, Path::new("api.hpp"), "api", "c++17").expect("parse cpp");
    assert_eq!(parsed.classes.len(), 1);
    assert_eq!(parsed.classes[0].name, "Real");
    assert_eq!(parsed.classes[0].methods[0].params.len(), 1);
    assert!(parsed.c_shim_cpp.contains("try {") && parsed.c_shim_cpp.contains("catch (...)"));
    assert!(!parsed.c_shim_cpp.contains("const const"));
    assert!(parsed.slime_source.contains("extern \"c\""));
    assert!(parsed.build_script_sh.contains("Darwin) EXT=dylib"));

    // 7. c_sandbox rejects invalid C name and emits dispatch switch; union accessors & `__` guard compile.
    let mut bad_sb = core_module();
    bad_sb.name = "bad-mod".to_owned();
    assert!(emit_sandbox_shim(&bad_sb, &SandboxPolicy::default()).is_err());
    let ok_sb = emit_sandbox_shim(&core_module(), &SandboxPolicy::default()).expect("ok sandbox shim");
    assert!(ok_sb.contains("slime_p07core_sandbox_dispatch") && ok_sb.contains("switch (op)"));

    let u_hdr = dir.0.join("u_test.h");
    fs::write(&u_hdr, "typedef struct H H;\nunion U { int i; float f; };\nvoid h_drop(int tag, H *h);\nint h_out(H **out);\n").expect("write u_test.h");
    let u_bound = bind_header(&BindOptions::new(&u_hdr, "a__b", dir.0.join("u_pkg"))).expect("bind u_test");
    let u_acc = emit_union_accessors(&u_bound.header);
    assert!(u_acc.contains("slime_union_U_get_i") && u_acc.contains("memcpy"), "u_acc={u_acc}");
    let u_file = dir.0.join("u_acc.h");
    fs::write(&u_file, u_acc).expect("write u_acc.h");
    run_cmd(
        Command::new("clang").args(["-std=c11", "-Wall", "-Wextra", "-Werror", "-fsyntax-only"]).arg(&u_file),
        "compile union accessors C11",
    );
    let dbg_shim = emit_ownership_debug_shim(&u_bound.header, "u_test.h");
    assert!(dbg_shim.contains("SLIME_OWN_DBG_A_B_H"), "guard={dbg_shim}");
    assert!(dbg_shim.contains("slime_dbg_begin_") && dbg_shim.contains("slime_dbg_end_"));
}

#[test]
fn p07_bind_cpp_header_and_debug_shims_compile() {
    let dir = CleanDir::new("cpp_bind");
    let hpp = dir.0.join("widget.hpp");
    fs::write(
        &hpp,
        r#"
#pragma once
#include <string_view>
#include <vector>
template <typename T>
struct Box {
    T value;
    T get() const noexcept { return value; }
};
class Widget {
public:
    int add(int a, int b) noexcept { return a + b; }
    void rename(std::string_view name, const std::vector<float> &weights);
};
template struct Box<int>;
"#,
    )
    .expect("p07 test");
    let opts = CppBindOptions::new(&hpp, "widget_cpp");
    let bound = bind_cpp_header(&opts).expect("bind_cpp_header");
    assert!(bound.classes.iter().any(|c| c.name == "Widget"), "classes={:?}", bound.classes);
    assert!(
        bound.classes.iter().any(|c| c.name == "Box<int>" && c.is_template_inst),
        "expected Box<int> template specialization, got {:?}",
        bound.classes
    );
    assert!(bound.c_shim_cpp.contains("static_cast<Box<int> *>"), "shim={}", bound.c_shim_cpp);
    assert!(bound.c_shim_cpp.contains("noexcept"));
    assert!(bound.c_shim_cpp.contains("try {") && bound.c_shim_cpp.contains("catch (...)"));
    assert!(bound.build_script_sh.contains("clang++"));

    // Verify real C++ <-> Slime round-trip: compile generated c_shim_cpp into a shared library,
    // check generated slime_source via `slime check`, and run a live native Slime call covering
    // Calc constructors + const/mut methods, template specializations (Box<int>, Box<double>),
    // zero-copy `std::string_view`, `const std::vector<int> &`, and free functions.
    let rt_hpp = dir.0.join("calc.hpp");
    fs::write(
        &rt_hpp,
        r#"
#pragma once
#include <cstddef>
#include <cstdint>
#include <string_view>
#include <vector>
template <typename T>
struct Box {
    T value;
    Box(T v) noexcept : value(v) {}
    T get() const noexcept { return value; }
};
template struct Box<int>;
template struct Box<double>;
struct Calc {
    int base;
    uint64_t last_sv_addr;
    Calc(int b) noexcept : base(b), last_sv_addr(0) {}
    int add(int a, int b) const noexcept { return base + a + b; }
    void bump(int &val) noexcept { val += base; }
    std::size_t sv_len(std::string_view sv) noexcept {
        last_sv_addr = static_cast<uint64_t>(reinterpret_cast<uintptr_t>(sv.data()));
        return sv.size();
    }
    int sv_is_same_ptr(uint64_t expected) const noexcept {
        return last_sv_addr != 0 && last_sv_addr == expected ? 1 : 0;
    }
    int vec_sum(const std::vector<int> &v) const noexcept {
        int s = 0;
        for (int x : v) s += x;
        return s + base;
    }
};
inline uint64_t ptr_addr(const void *p) noexcept {
    return static_cast<uint64_t>(reinterpret_cast<uintptr_t>(p));
}
inline int free_add(int a, int b) { return a + b; }
inline void free_bump(int &val) noexcept { val += 7; }
"#,
    )
    .expect("write calc.hpp");
    let calc_bound = bind_cpp_header(&CppBindOptions::new(&rt_hpp, "calc_cpp")).expect("bind calc.hpp");
    assert!(
        calc_bound.c_shim_cpp.contains("void *arg0")
            && calc_bound.c_shim_cpp.contains("*static_cast<int *>(arg0)")
            && calc_bound.c_shim_cpp.contains("slime_calc_cpp_Calc_new")
            && calc_bound.c_shim_cpp.contains("slime_calc_cpp_Box_int_new")
            && calc_bound.c_shim_cpp.contains("slime_calc_cpp_Box_double_new")
            && calc_bound.c_shim_cpp.contains("slime_cpp_vec_from_slice<int32_t>(arg0_ptr, arg0_len)")
            && calc_bound.c_shim_cpp.contains("if (!self) return SLIME_ABI_ERR_NULL_PTR;")
            && calc_bound.c_shim_cpp.contains("if (!arg0) return SLIME_ABI_ERR_NULL_PTR;"),
        "unexpected c_shim_cpp:\n{}",
        calc_bound.c_shim_cpp
    );
    assert!(
        calc_bound.slime_source.contains("arg0: i32, arg1: i32, out_val: MutPtr<i32>")
            && calc_bound.slime_source.contains("arg0: MutPtr<i32>")
            && calc_bound.slime_source.contains("arg0_ptr: Ptr<u8>, arg0_len: usize")
            && calc_bound.slime_source.contains("arg0_ptr: Ptr<i32>, arg0_len: usize")
            && calc_bound.slime_source.contains("-> MutPtr<Box_intHandle>")
            && calc_bound.slime_source.contains("-> MutPtr<Box_doubleHandle>"),
        "slime_source signatures must match c_shim_cpp:\n{}",
        calc_bound.slime_source
    );
    let rt_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../runtime/slime-rt-abi");
    let calc_cpp = dir.0.join("calc_shim.cpp");
    let calc_cpp_o = dir.0.join("calc_shim.o");
    let abi_o = dir.0.join("slime_abi_v1.o");
    let calc_lib = dir.0.join(dylib_name("calc_cpp"));
    fs::write(&calc_cpp, &calc_bound.c_shim_cpp).expect("write calc_shim.cpp");
    let mut calc_cc = Command::new("clang++");
    calc_cc.args(["-std=c++17", "-O2", "-Wall", "-Wextra", "-Werror"]);
    if !cfg!(windows) {
        calc_cc.arg("-fPIC");
    }
    run_cmd(
        calc_cc
            .arg("-c")
            .arg(format!("-I{}", dir.0.display()))
            .arg(format!("-I{}", rt_dir.display()))
            .arg(&calc_cpp)
            .arg("-o")
            .arg(&calc_cpp_o),
        "compile calc_shim.cpp",
    );
    let mut abi_cc = Command::new("clang");
    abi_cc.args(["-std=c11", "-O2", "-Wall", "-Wextra", "-Werror"]);
    if !cfg!(windows) {
        abi_cc.arg("-fPIC");
    }
    run_cmd(
        abi_cc
            .arg("-c")
            .arg(format!("-I{}", rt_dir.display()))
            .arg(rt_dir.join("slime_abi_v1.c"))
            .arg("-o")
            .arg(&abi_o),
        "compile slime_abi_v1.c",
    );
    run_cmd(
        Command::new("clang++")
            .args(["-std=c++17", "-O2", "-shared"])
            .arg(&calc_cpp_o)
            .arg(&abi_o)
            .arg("-o")
            .arg(&calc_lib),
        "link libcalc_cpp",
    );

    // Also prove C++20 std::span zero-copy shim compiles cleanly under -std=c++20 -Werror.
    let span_hpp = dir.0.join("span_api.hpp");
    fs::write(
        &span_hpp,
        "#pragma once\n#include <span>\n#include <cstdint>\ninline int span_sum(std::span<const int> xs) noexcept { int s = 0; for (int x : xs) s += x; return s; }\n",
    )
    .expect("write span_api.hpp");
    let mut span_opts = CppBindOptions::new(&span_hpp, "span_cpp");
    span_opts.std = "c++20".to_owned();
    let span_bound = bind_cpp_header(&span_opts).expect("bind span_api.hpp");
    assert!(
        span_bound.c_shim_cpp.contains("std::span<const int32_t>(arg0_ptr, arg0_len)")
            && span_bound.functions[0].params[0].zero_copy_view,
        "span_bound={}",
        span_bound.c_shim_cpp
    );
    let span_cpp = dir.0.join("span_shim.cpp");
    fs::write(&span_cpp, &span_bound.c_shim_cpp).expect("write span_shim.cpp");
    run_cmd(
        Command::new("clang++")
            .args(["-std=c++20", "-O2", "-Wall", "-Wextra", "-Werror", "-fsyntax-only"])
            .arg(format!("-I{}", dir.0.display()))
            .arg(format!("-I{}", rt_dir.display()))
            .arg(&span_cpp),
        "compile span_shim.cpp c++20",
    );

    let slime_bin = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/release/slime");
    if slime_bin.exists() {
        let pkg = dir.0.join("calc_slime");
        fs::create_dir_all(&pkg).expect("mkdir calc_slime");
        fs::write(
            pkg.join("slime.toml"),
            "[package]\nname = \"calc_slime\"\nversion = \"0.1.0\"\nedition = \"0.5\"\ntrusted = true\nlinks = [\"calc_cpp\"]\n",
        )
        .expect("write calc slime.toml");
        let caller = format!(
            "{}\n\npub fn main() -> i32 {{\n\
             \x20   let mut sum: i32 = 0i32\n\
             \x20   let rc1: i32 = slime_calc_cpp_free_add(19i32, 23i32, mut sum)\n\
             \x20   let mut acc: i32 = 5i32\n\
             \x20   let rc2: i32 = slime_calc_cpp_free_bump(mut acc)\n\
             \x20   let mut calc: MutPtr<CalcHandle> = slime_calc_cpp_Calc_new(10i32)\n\
             \x20   let mut csum: i32 = 0i32\n\
             \x20   let rc3: i32 = slime_calc_cpp_Calc_add(calc, 19i32, 23i32, mut csum)\n\
             \x20   let mut cacc: i32 = 5i32\n\
             \x20   let rc4: i32 = slime_calc_cpp_Calc_bump(mut calc, mut cacc)\n\
             \x20   let msg = \"slime-zc-ok!\"\n\
             \x20   let msg_bytes: [u8] = msg.as_bytes()\n\
             \x20   let mut sv_len: usize = 0usize\n\
             \x20   let rc5: i32 = slime_calc_cpp_Calc_sv_len(mut calc, msg_bytes, 12usize, mut sv_len)\n\
             \x20   let mut expected_addr: u64 = 0u64\n\
             \x20   let _rca: i32 = slime_calc_cpp_ptr_addr(msg_bytes, mut expected_addr)\n\
             \x20   let mut same_ptr: i32 = 0i32\n\
             \x20   let _rcs: i32 = slime_calc_cpp_Calc_sv_is_same_ptr(calc, expected_addr, mut same_ptr)\n\
             \x20   let nums: [i32; 4] = [3i32, 4i32, 5i32, 6i32]\n\
             \x20   let mut vsum: i32 = 0i32\n\
             \x20   let rc6: i32 = slime_calc_cpp_Calc_vec_sum(calc, nums, 4usize, mut vsum)\n\
             \x20   let bi: MutPtr<Box_intHandle> = slime_calc_cpp_Box_int_new(77i32)\n\
             \x20   let mut bval: i32 = 0i32\n\
             \x20   let rc7: i32 = slime_calc_cpp_Box_int_get(bi, mut bval)\n\
             \x20   let bd: MutPtr<Box_doubleHandle> = slime_calc_cpp_Box_double_new(3.5f64)\n\
             \x20   let mut dval: f64 = 0.0f64\n\
             \x20   let rc8: i32 = slime_calc_cpp_Box_double_get(bd, mut dval)\n\
             \x20   slime_calc_cpp_Box_double_destroy(bd)\n\
             \x20   slime_calc_cpp_Box_int_destroy(bi)\n\
             \x20   slime_calc_cpp_Calc_destroy(calc)\n\
             \x20   println(\"CPP_SLIME_RT={{rc1}},{{sum}},{{rc2}},{{acc}},{{rc3}},{{csum}},{{rc4}},{{cacc}},{{rc5}},{{sv_len}},{{same_ptr}},{{rc6}},{{vsum}},{{rc7}},{{bval}},{{rc8}},{{dval}}\")\n\
             \x20   0\n\
             }}\n",
            calc_bound.slime_source
        );
        fs::write(pkg.join("lib.slime"), caller).expect("write calc lib.slime");
        let check_out = run_cmd(Command::new(&slime_bin).args(["check"]).arg(&pkg), "slime check cpp_bind");
        assert!(check_out.contains("ok") || check_out.is_empty(), "check_out={check_out}");
        let run_out = run_cmd(
            Command::new(&slime_bin)
                .args(["run", "--backend", "native"])
                .arg(&pkg)
                .env("LIBRARY_PATH", &dir.0)
                .env("LD_LIBRARY_PATH", &dir.0)
                .env("DYLD_LIBRARY_PATH", &dir.0),
            "slime run native cpp_bind",
        );
        assert!(
            run_out.contains("CPP_SLIME_RT=0,42,0,12,0,52,0,15,0,12,1,0,28,0,77,0,3.5"),
            "run_out={run_out}"
        );
    }

    // Real C11 compile check of emit_ownership_debug_shim and emit_sandbox_shim.
    let c_hdr = dir.0.join("toy.h");
    fs::write(
        &c_hdr,
        "typedef struct Toy Toy;\nunion U { int i; float f; };\nToy *toy_create(void);\nvoid toy_destroy(Toy *t);\nint toy_fmt(Toy *t, const char *fmt, ...);\n",
    )
    .expect("p07 test");
    let c_bound = bind_header(&BindOptions::new(&c_hdr, "toy", dir.0.join("toy_pkg"))).expect("bind toy");
    let shim = emit_ownership_debug_shim(&c_bound.header, "toy.h");
    let union_notes = emit_union_accessors(&c_bound.header);
    let vararg_notes = format_variadic_wrapper_notes(&c_bound.header);
    assert!(union_notes.contains("union `U`"));
    assert!(vararg_notes.contains("toy_fmt"));
    fs::write(dir.0.join("toy_dbg.h"), shim).expect("p07 test");
    let rt_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../runtime/slime-rt-abi");
    run_cmd(
        Command::new("clang")
            .args(["-std=c11", "-Wall", "-Wextra", "-Werror", "-fsyntax-only"])
            .arg(format!("-I{}", dir.0.display()))
            .arg(format!("-I{}", rt_dir.display()))
            .arg(dir.0.join("toy_dbg.h")),
        "compile ownership debug shim",
    );

    let sb_shim = emit_sandbox_shim(&core_module(), &SandboxPolicy::default()).expect("sandbox shim");
    fs::write(dir.0.join("sb_shim.h"), sb_shim).expect("p07 test");
    assert!(SandboxPolicy { call_timeout_ms: 0, ..SandboxPolicy::default() }.validate().is_err());
    let _ = shared_conformance_vectors();
}

#[test]
fn p07_direct_call_cost_parity_probe() {
    // Both loops time the same zlib call using the platform monotonic clock.
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let slime_bin = workspace.join(format!("target/release/slime{}", env::consts::EXE_SUFFIX));
    let dir = CleanDir::new("cost");
    let iters: u64 = 10_000_000;
    // zlib's uLong is 32 bits on Win64 and pointer-sized on Unix.
    let crc_word = if cfg!(windows) { "u32" } else { "usize" };
    let link = if cfg!(target_env = "msvc") { "zlib" } else { "z" };
    let zlib = env::var_os("SLIME_ZLIB_DIR").map(PathBuf::from);
    let c_src = format!(
        r#"
#define _POSIX_C_SOURCE 199309L
#if defined(_WIN32) && defined(_MSC_VER)
#include "slime_win32.h"
#endif
#include <stdio.h>
#include <stdint.h>
#include <time.h>
#include <zlib.h>

static uint64_t ns_now(void) {{
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}}
int main(void) {{
    const unsigned char data[64] = "slime-p07-direct-call-cost-parity-benchmark-payload-1234567890!";
    const int iters = {iters};
    unsigned long sink = 0;
    uint64_t t0 = ns_now();
    for (int i = 0; i < iters; i++) sink = crc32(sink, data, 63u);
    uint64_t t1 = ns_now();
    printf("DIRECT_NS=%.2f SINK=%lu\n", (double)(t1 - t0) / iters, sink);
    return 0;
}}
"#
    );
    fs::write(dir.0.join("bench.c"), c_src).expect("p07 test");
    let bin = dir.0.join(format!("bench{}", env::consts::EXE_SUFFIX));
    let mut cc = Command::new("clang");
    cc.args(["-std=c11", "-O2", "-Wall", "-Wextra"]);
    if cfg!(target_env = "msvc") {
        cc.arg("-fms-runtime-lib=static")
            .arg("-I").arg(workspace.join("runtime/win32-compat"));
    }
    if let Some(root) = &zlib {
        assert!(root.join("include/zlib.h").is_file(), "missing zlib.h in {root:?}");
        if cfg!(target_env = "msvc") {
            assert!(root.join("lib/zlib.lib").is_file(), "missing zlib.lib in {root:?}");
        }
        cc.arg("-I").arg(root.join("include")).arg("-L").arg(root.join("lib"));
    }
    run_cmd(
        cc.arg(dir.0.join("bench.c"))
            .arg(format!("-l{link}"))
            .arg("-o")
            .arg(&bin),
        "compile direct C cost bench",
    );
    let c_out = run_cmd(&mut Command::new(&bin), "run direct C cost bench");
    assert!(c_out.contains("DIRECT_NS="));
    let parse_val = |text: &str, key: &str| -> f64 {
        text.split_whitespace()
            .find_map(|tok| tok.strip_prefix(key))
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or_else(|| panic!("missing {key} in `{text}`"))
    };
    let direct_ns = parse_val(&c_out, "DIRECT_NS=");
    let c_sink = c_out
        .split_whitespace()
        .find_map(|tok| tok.strip_prefix("SINK="))
        .expect("direct C sink");
    assert_ne!(c_sink, "0", "checksum must be non-zero");

    if slime_bin.exists() {
        let pkg = dir.0.join("slime_crc");
        fs::create_dir_all(&pkg).expect("mkdir slime_crc");
        fs::write(
            pkg.join("slime.toml"),
            format!("[package]\nname = \"slime_crc\"\nversion = \"0.1.0\"\nedition = \"0.5\"\ntrusted = true\nlinks = [\"{link}\"]\n"),
        )
        .expect("write slime_crc slime.toml");
        let slime_src = format!(
            r#"extern "c" {{
    pub fn crc32(crc: {crc_word}, buf: Ptr<u8>, len: u32) -> {crc_word}
}}

pub fn main() -> i32 uses {{ Clock }} {{
    let data = "slime-p07-direct-call-cost-parity-benchmark-payload-1234567890!"
    let bytes: [u8] = data.as_bytes()
    let start = Clock.now_ns()
    let mut i: i32 = 0i32
    let mut sink: {crc_word} = 0{crc_word}
    while i < {iters}i32 {{
        sink = crc32(sink, bytes, 63u32)
        i = i + 1i32
    }}
    let ns = Clock.now_ns() - start
    println("SLIME_ELAPSED_NS={{ns}} SLIME_SINK={{sink}}")
    0
}}
"#
        );
        fs::write(pkg.join("lib.slime"), slime_src).expect("write slime_crc lib.slime");
        let out_dir = dir.0.join("slime_crc_out");
        let mut build = Command::new(&slime_bin);
        if let Some(root) = &zlib {
            let key = if cfg!(target_env = "msvc") { "LIB" } else { "LIBRARY_PATH" };
            prepend_path(&mut build, key, &root.join("lib"));
        }
        run_cmd(
            build.args(["build", "--release", "--out"])
                .arg(&out_dir)
                .arg(&pkg),
            "slime build --release extern c crc32",
        );
        let slime_exe = out_dir.join(if cfg!(windows) { "slime_crc.exe" } else { "slime_crc" });
        let s_out = run_cmd(&mut Command::new(&slime_exe), "run slime_crc_bin");
        let elapsed_ns = parse_val(&s_out, "SLIME_ELAPSED_NS=");
        let slime_ns = elapsed_ns / iters as f64;
        assert!(elapsed_ns > 0.0 && direct_ns > 0.0, "monotonic clock failed");
        let tag = format!("SLIME_SINK={c_sink}");
        assert!(s_out.split_whitespace().any(|field| field == tag), "expected {tag}, got {s_out}");
        eprintln!(
            "P07 zlib crc32 call-cost parity (real Slime extern \"c\", in-process {iters}x): DIRECT_NS={direct_ns:.2} SLIME_EXTERN_C_NS={slime_ns:.2} RATIO={:.3} SINK={c_sink}",
            slime_ns / direct_ns
        );
    } else {
        eprintln!("P07 zlib crc32 direct C baseline (slime release binary absent): {}", c_out.trim());
    }
}

#[test]
fn p07_i01_variadic_trampolines_live() {
    let dir = CleanDir::new("variadic_live");
    let hdr = dir.0.join("vmath.h");
    fs::write(
        &hdr,
        "#pragma once\n#include <stddef.h>\n#include <stdint.h>\n\
         int vsum_ints(int n, ...);\n\
         double vmix(int tag, ...);\n\
         int vpaths(const char *const *arr, ...);\n\
         void reg_logger(int (*cb)(const char *fmt, ...));\n",
    )
    .expect("write vmath.h");
    let src = dir.0.join("vmath.c");
    fs::write(
        &src,
        r#"
#include "vmath.h"
#include <stdarg.h>
int vsum_ints(int n, ...) {
    va_list ap;
    va_start(ap, n);
    int total = 0;
    for (int i = 0; i < n; i++) total += va_arg(ap, int);
    va_end(ap);
    return total;
}
double vmix(int tag, ...) {
    va_list ap;
    va_start(ap, tag);
    int b = va_arg(ap, int);
    double f = va_arg(ap, double);
    va_end(ap);
    return (double)(tag + b) + f;
}
int vpaths(const char *const *arr, ...) {
    va_list ap;
    va_start(ap, arr);
    int idx = va_arg(ap, int);
    va_end(ap);
    return arr && arr[idx] ? (int)arr[idx][0] : -1;
}
void reg_logger(int (*cb)(const char *fmt, ...)) { (void)cb; }
"#,
    )
    .expect("write vmath.c");
    let bound = bind_header(&BindOptions::new(&hdr, "vmath", dir.0.join("vpkg"))).expect("bind vmath.h");
    assert_eq!(bound.header.variadics.len(), 3, "variadics={:?}", bound.header.variadics);
    assert!(bound.header.functions.iter().any(|f| f.name == "reg_logger"), "funcs={:?}", bound.header.functions);

    let specs = vec![
        VariadicWrapperSpec {
            c_symbol: "vsum_ints".to_owned(),
            wrapper_name: "vsum_3".to_owned(),
            extra_args: vec![CType::I32, CType::I32, CType::I32],
        },
        VariadicWrapperSpec {
            c_symbol: "vmix".to_owned(),
            wrapper_name: "vmix_i8_f32".to_owned(),
            extra_args: vec![CType::I8, CType::F32],
        },
        VariadicWrapperSpec {
            c_symbol: "vpaths".to_owned(),
            wrapper_name: "vpaths_1".to_owned(),
            extra_args: vec![CType::I32],
        },
    ];
    let (tramp_c, slime_decl) = emit_variadic_trampolines(&bound.header, "vmath.h", &specs).expect("emit trampolines");
    assert!(tramp_c.contains("(int)v0") && tramp_c.contains("(double)v1"), "tramp_c={tramp_c}");
    assert!(tramp_c.contains("const char *const * p0"), "tramp_c={tramp_c}");
    assert!(emit_variadic_trampolines(&bound.header, "bad\".h", &specs).is_err());
    assert!(emit_variadic_trampolines(
        &bound.header,
        "vmath.h",
        &[VariadicWrapperSpec { c_symbol: "vsum_ints".to_owned(), wrapper_name: "vsum_ints".to_owned(), extra_args: vec![] }],
    ).is_err(), "collision with variadic symbol must fail");
    assert!(emit_variadic_trampolines(
        &bound.header,
        "vmath.h",
        &[VariadicWrapperSpec { c_symbol: "vsum_ints".to_owned(), wrapper_name: "reg_logger".to_owned(), extra_args: vec![] }],
    ).is_err(), "collision with regular function must fail");
    assert!(emit_variadic_trampolines(
        &bound.header,
        "vmath.h",
        &[VariadicWrapperSpec { c_symbol: "missing".to_owned(), wrapper_name: "w".to_owned(), extra_args: vec![] }],
    ).is_err());

    fs::write(dir.0.join("vmath_tramp.c"), &tramp_c).expect("write tramp");
    let lib = dir.0.join(dylib_name("vmath"));
    let mut vmath_cc = Command::new("clang");
    vmath_cc.args(["-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", "-shared"]);
    if !cfg!(windows) {
        vmath_cc.arg("-fPIC");
    }
    run_cmd(
        vmath_cc
            .arg(format!("-I{}", dir.0.display()))
            .arg(&src)
            .arg(dir.0.join("vmath_tramp.c"))
            .arg("-o")
            .arg(&lib),
        "compile libvmath with variadic trampolines",
    );

    let slime_bin = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/release/slime");
    if slime_bin.exists() {
        let pkg = dir.0.join("vmath_slime");
        fs::create_dir_all(&pkg).expect("mkdir vmath_slime");
        fs::write(
            pkg.join("slime.toml"),
            "[package]\nname = \"vmath_slime\"\nversion = \"0.1.0\"\nedition = \"0.5\"\ntrusted = true\nlinks = [\"vmath\"]\n",
        )
        .expect("write slime.toml");
        fs::write(
            pkg.join("lib.slime"),
            format!(
                "{slime_decl}\npub fn main() -> i32 {{\n\
                 \x20   let s: i32 = vsum_3(3i32, 10i32, 20i32, 12i32)\n\
                 \x20   let m: f64 = vmix_i8_f32(5i32, 7i8, 2.5f32)\n\
                 \x20   println(\"VAR_OK={{s}},{{m}}\")\n\
                 \x20   0\n\
                 }}\n"
            ),
        )
        .expect("write lib.slime");
        run_cmd(Command::new(&slime_bin).args(["check"]).arg(&pkg), "slime check variadic");
        let out = run_cmd(
            Command::new(&slime_bin)
                .args(["run", "--backend", "native"])
                .arg(&pkg)
                .env("LIBRARY_PATH", &dir.0)
                .env("LD_LIBRARY_PATH", &dir.0)
                .env("DYLD_LIBRARY_PATH", &dir.0),
            "slime run variadic",
        );
        assert!(out.contains("VAR_OK=42,14.5"), "out={out}");
    }
}

#[test]
fn p07_i06_rich_types_live_all_hosts() {
    let dir = CleanDir::new("i06_rich");
    let m = ExportModule {
        name: "i06rich".to_owned(),
        doc: None,
        budget: BudgetDecl::default(),
        c_name_spans: Default::default(),
        structs: vec![AbiStruct {
            name: "Pair".to_owned(),
            doc: None,
            fields: vec![
                AbiField { name: "a".to_owned(), doc: None, ty: AbiType::I32 },
                AbiField { name: "b".to_owned(), doc: None, ty: AbiType::I32 },
            ],
        }],
        enums: vec![AbiEnum {
            name: "Msg".to_owned(),
            doc: None,
            variants: vec![
                AbiEnumVariant { name: "Empty".to_owned(), tag: 0, payload: None },
                AbiEnumVariant { name: "IntVal".to_owned(), tag: 1, payload: Some(AbiType::I32) },
                AbiEnumVariant { name: "FltVal".to_owned(), tag: 2, payload: Some(AbiType::F64) },
            ],
        }],
        handles: vec![],
        functions: vec![
            AbiFunc {
                name: "eval_tuple".to_owned(),
                export_symbol: "i06_eval_tuple".to_owned(),
                doc: None,
                params: vec![AbiParam { name: "t".to_owned(), ty: AbiType::Tuple(vec![AbiType::I32, AbiType::F64]) }],
                ret: AbiType::Option(Box::new(AbiType::I32)),
                no_alloc: true,
            },
            AbiFunc {
                name: "eval_opt_pair".to_owned(),
                export_symbol: "i06_eval_opt_pair".to_owned(),
                doc: None,
                params: vec![AbiParam { name: "op".to_owned(), ty: AbiType::Option(Box::new(AbiType::Struct(StructId(0)))) }],
                ret: AbiType::Option(Box::new(AbiType::Struct(StructId(0)))),
                no_alloc: true,
            },
            AbiFunc {
                name: "eval_msg".to_owned(),
                export_symbol: "i06_eval_msg".to_owned(),
                doc: None,
                params: vec![AbiParam { name: "msg".to_owned(), ty: AbiType::Enum(EnumId(0)) }],
                ret: AbiType::Result { ok: Box::new(AbiType::I32), err: Box::new(AbiType::I32) },
                no_alloc: true,
            },
            AbiFunc {
                name: "invoke_cb".to_owned(),
                export_symbol: "i06_invoke_cb".to_owned(),
                doc: None,
                params: vec![
                    AbiParam {
                        name: "cb".to_owned(),
                        ty: AbiType::Callback {
                            params: vec![AbiType::I32],
                            ret: Box::new(AbiType::I32),
                            thread_safe: false,
                            reentrant: false,
                        },
                    },
                    AbiParam { name: "x".to_owned(), ty: AbiType::I32 },
                ],
                ret: AbiType::I32,
                no_alloc: true,
            },
            AbiFunc {
                name: "complete_once".to_owned(),
                export_symbol: "i06_complete_once".to_owned(),
                doc: None,
                params: vec![
                    AbiParam {
                        name: "ac".to_owned(),
                        ty: AbiType::AsyncCompletion { result: Box::new(AbiType::U64) },
                    },
                    AbiParam { name: "val".to_owned(), ty: AbiType::U64 },
                ],
                ret: AbiType::Void,
                no_alloc: true,
            },
        ],
    };

    let c_hdr = emit_c_header(&m, &CEmitOptions::default()).expect("i06 c hdr");
    fs::write(dir.0.join("i06rich.h"), &c_hdr).expect("write h");
    let c_impl = r#"
#include "i06rich.h"
#include <stdint.h>
#include <string.h>

SlimeOption_I32 i06_eval_tuple(SlimeTuple_I32_F64 t) {
    SlimeOption_I32 out;
    if (t._0 > 0) { out.is_some = 1u; out.value = t._0 + (int32_t)t._1; }
    else { out.is_some = 0u; out.value = 0; }
    return out;
}

SlimeOption_Pair i06_eval_opt_pair(SlimeOption_Pair op) {
    SlimeOption_Pair out;
    memset(&out, 0, sizeof(out));
    if (op.is_some) {
        out.is_some = 1u;
        out.value.a = op.value.a + 1;
        out.value.b = op.value.b + 2;
    }
    return out;
}

SlimeResult_I32_I32 i06_eval_msg(Msg msg) {
    SlimeResult_I32_I32 out;
    memset(&out, 0, sizeof(out));
    if (msg.tag == Msg_IntVal) { out.is_ok = 1u; out.payload.ok = msg.payload.IntVal * 2; }
    else if (msg.tag == Msg_FltVal) { out.is_ok = 1u; out.payload.ok = (int32_t)msg.payload.FltVal; }
    else { out.is_ok = 0u; out.payload.err = -7; }
    return out;
}

int32_t i06_invoke_cb(SlimeCallback_I32_to_I32 cb, int32_t x) {
    int32_t r = cb.fn ? cb.fn(cb.user_data, x) : -1;
    if (cb.drop_ctx) cb.drop_ctx(cb.user_data);
    return r;
}

void i06_complete_once(SlimeAsyncCompletion_U64 ac, uint64_t val) {
    SlimeAbiError err;
    memset(&err, 0, sizeof(err));
    static const char msg[] = "hi-\xf0\x9f\x98\x80\0tail";
    err.code = 0;
    err.message.ptr = msg;
    err.message.len = sizeof(msg) - 1u;
    if (ac.on_complete) {
        ac.on_complete(ac.user_data, &err, (const uint8_t *)&val, sizeof(val));
    }
    if (ac.drop_ctx) ac.drop_ctx(ac.user_data);
}
"#;
    fs::write(dir.0.join("i06rich.c"), c_impl).expect("write c");
    let lib = build_shared_module(&dir.0, &m);

    // 1. Python live run (Tuple, Option, Result, payload Enum, Callback w/ gc.collect + drop_ctx once, AsyncCompletion).
    if has_tool("python3") {
        let py_dir = dir.0.join("py");
        fs::create_dir_all(&py_dir).expect("mkdir py");
        emit_ecosystem_package(&m, Ecosystem::Python, &py_dir).expect("emit py i06");
        let py_script = format!(
            r#"
import ctypes, gc, struct, sys
sys.path.insert(0, r"{py_dir}")
from slime_i06rich._native import (
    I06richClient, Msg, Msg_Empty, Msg_IntVal, Msg_FltVal,
    SlimeTuple_I32_F64, SlimeCallback_I32_to_I32, SlimeCallback_I32_to_I32_Fn,
    SlimeAsyncCompletion_U64, SlimeAsyncCompletion_U64_Fn, _SlimeDropCtxFn,
)
cli = I06richClient(r"{lib}")
o1 = cli.eval_tuple(SlimeTuple_I32_F64(10, 5.5))
o2 = cli.eval_tuple(SlimeTuple_I32_F64(-1, 5.5))
assert o1.is_some == 1 and o1.value == 15 and o2.is_some == 0
m1 = Msg(); m1.tag = Msg_IntVal; m1.payload.IntVal = 21
r1 = cli.eval_msg(m1)
assert r1.is_ok == 1 and r1.payload.ok == 42
m2 = Msg(); m2.tag = Msg_FltVal; m2.payload.FltVal = 9.9
r2 = cli.eval_msg(m2)
assert r2.is_ok == 1 and r2.payload.ok == 9
m0 = Msg(); m0.tag = Msg_Empty
r0 = cli.eval_msg(m0)
assert r0.is_ok == 0 and r0.payload.err == -7

drops = [0]
def _cb(ud, x):
    gc.collect()
    return x * 3
def _drop(ud):
    drops[0] += 1
cb_fn = SlimeCallback_I32_to_I32_Fn(_cb)
dr_fn = _SlimeDropCtxFn(_drop)
assert cli.invoke_cb(SlimeCallback_I32_to_I32(cb_fn, None, dr_fn, 0, 0), 14) == 42
assert drops[0] == 1

ac_got = []
def _ac(ud, err_p, res_p, res_len):
    msg = ctypes.string_at(err_p.contents.message.ptr, err_p.contents.message.len).decode("utf-8")
    val = struct.unpack("<Q", ctypes.string_at(res_p, res_len))[0]
    ac_got.append((err_p.contents.code, msg, val))
ac_fn = SlimeAsyncCompletion_U64_Fn(_ac)
cli.complete_once(SlimeAsyncCompletion_U64(ac_fn, None, dr_fn, None, 0, 0), 99887766)
assert ac_got == [(0, "hi-\U0001f600\x00tail", 99887766)] and drops[0] == 2
print("I06_PY_OK")
"#,
            py_dir = py_dir.display(),
            lib = lib.display()
        );
        let out = run_cmd(Command::new("python3").args(["-c", &py_script]), "i06 python");
        assert!(out.contains("I06_PY_OK"));
    }

    // 2. Go cgo live run (go vet + go run against libi06rich).
    if has_tool("go") {
        let gdir = dir.0.join("go");
        let pkg = emit_go_package(&m, &GoEmitOptions { lib_name: "i06rich".to_owned(), ..GoEmitOptions::default() }).expect("go i06");
        fs::create_dir_all(gdir.join("i06rich")).expect("mkdir go");
        fs::write(gdir.join("go.mod"), &pkg.go_mod).expect("go.mod");
        fs::write(gdir.join("i06rich/i06rich.h"), &c_hdr).expect("go h");
        fs::write(gdir.join("i06rich/i06rich.go"), &pkg.go_src).expect("go src");
        fs::copy(&lib, gdir.join("i06rich").join(dylib_name("i06rich"))).expect("cp lib");
        // Validation regressions: Kotlin now supports returning Callback/AsyncCompletion (and still rejects
        // non-scalar Callback signatures); Go accepts Str/scalar-Slice/Array in composites and returns while
        // still rejecting non-scalar Slice<Str>.
        let mut kt_ret_cb = m.clone();
        kt_ret_cb.functions.push(AbiFunc {
            name: "ret_cb".to_owned(),
            export_symbol: "i06_ret_cb".to_owned(),
            doc: None,
            params: vec![],
            ret: AbiType::Callback { params: vec![AbiType::I32], ret: Box::new(AbiType::I32), thread_safe: false, reentrant: false },
            no_alloc: true,
        });
        assert!(emit_kotlin_package(&kt_ret_cb, &KotlinEmitOptions::default()).is_ok());
        let mut kt_ret_ac = m.clone();
        kt_ret_ac.functions.push(AbiFunc {
            name: "ret_ac".to_owned(),
            export_symbol: "i06_ret_ac".to_owned(),
            doc: None,
            params: vec![],
            ret: AbiType::AsyncCompletion { result: Box::new(AbiType::U64) },
            no_alloc: true,
        });
        assert!(emit_kotlin_package(&kt_ret_ac, &KotlinEmitOptions::default()).is_ok());
        // Wave 1G (29fb7e44) implemented returned native callbacks with Str params;
        // verify genuinely unsupported non-scalar callback params and Java->C borrowed-Str
        // callback returns remain rejected.
        let mut kt_str_cb = m.clone();
        kt_str_cb.functions.push(AbiFunc {
            name: "ret_str_cb".to_owned(),
            export_symbol: "i06_ret_str_cb".to_owned(),
            doc: None,
            params: vec![],
            ret: AbiType::Callback { params: vec![AbiType::Str], ret: Box::new(AbiType::I32), thread_safe: false, reentrant: false },
            no_alloc: true,
        });
        assert!(emit_kotlin_package(&kt_str_cb, &KotlinEmitOptions::default()).is_ok());
        let mut kt_bad_cb = m.clone();
        kt_bad_cb.functions.push(AbiFunc {
            name: "ret_bad_cb".to_owned(),
            export_symbol: "i06_ret_bad_cb".to_owned(),
            doc: None,
            params: vec![],
            ret: AbiType::Callback {
                params: vec![AbiType::Slice { elem: Box::new(AbiType::I32), mutable: false }],
                ret: Box::new(AbiType::I32),
                thread_safe: false,
                reentrant: false,
            },
            no_alloc: true,
        });
        assert!(emit_kotlin_package(&kt_bad_cb, &KotlinEmitOptions::default()).is_err());
        let mut kt_bad_param_str_ret = m.clone();
        kt_bad_param_str_ret.functions.push(AbiFunc {
            name: "set_bad_cb".to_owned(),
            export_symbol: "i06_set_bad_cb".to_owned(),
            doc: None,
            params: vec![AbiParam {
                name: "cb".to_owned(),
                ty: AbiType::Callback { params: vec![AbiType::I32], ret: Box::new(AbiType::Str), thread_safe: false, reentrant: false },
            }],
            ret: AbiType::Void,
            no_alloc: true,
        });
        assert!(emit_kotlin_package(&kt_bad_param_str_ret, &KotlinEmitOptions::default()).is_err());
        for bad_ty in [AbiType::Str, AbiType::Slice { elem: Box::new(AbiType::I32), mutable: false }, AbiType::Array(Box::new(AbiType::I32), 4)] {
            let mut gm = ExportModule {
                name: "gobad".to_owned(),
                doc: None,
                budget: BudgetDecl::default(),
                c_name_spans: Default::default(),
                structs: vec![AbiStruct { name: "Bad".to_owned(), doc: None, fields: vec![AbiField { name: "x".to_owned(), doc: None, ty: bad_ty.clone() }] }],
                enums: vec![],
                handles: vec![],
                functions: vec![AbiFunc { name: "f".to_owned(), export_symbol: "f".to_owned(), doc: None, params: vec![AbiParam { name: "b".to_owned(), ty: AbiType::Struct(StructId(0)) }], ret: AbiType::Void, no_alloc: true }],
            };
            assert!(emit_go_package(&gm, &GoEmitOptions::default()).is_ok(), "go should support composite {bad_ty:?}");
            gm.structs.clear();
            gm.functions[0].params.clear();
            gm.functions[0].ret = bad_ty.clone();
            assert!(emit_go_package(&gm, &GoEmitOptions::default()).is_ok(), "go should support ret {bad_ty:?}");
        }
        let bad_sl = AbiType::Slice { elem: Box::new(AbiType::Str), mutable: false };
        let mut gm_bad = ExportModule {
            name: "gobad".to_owned(),
            doc: None,
            budget: BudgetDecl::default(),
            c_name_spans: Default::default(),
            structs: vec![AbiStruct { name: "Bad".to_owned(), doc: None, fields: vec![AbiField { name: "x".to_owned(), doc: None, ty: bad_sl.clone() }] }],
            enums: vec![],
            handles: vec![],
            functions: vec![AbiFunc { name: "f".to_owned(), export_symbol: "f".to_owned(), doc: None, params: vec![AbiParam { name: "b".to_owned(), ty: AbiType::Struct(StructId(0)) }], ret: AbiType::Void, no_alloc: true }],
        };
        assert!(emit_go_package(&gm_bad, &GoEmitOptions::default()).is_err(), "go must reject composite Slice<Str>");
        gm_bad.structs.clear();
        gm_bad.functions[0].params.clear();
        gm_bad.functions[0].ret = bad_sl;
        assert!(emit_go_package(&gm_bad, &GoEmitOptions::default()).is_err(), "go must reject ret Slice<Str>");
        fs::write(
            gdir.join("main.go"),
            r#"package main
/*
#include <stdint.h>
#include <string.h>
#include "i06rich/i06rich.h"
static int g_go_drops = 0;
static int g_go_ac_code = -1;
static uint64_t g_go_ac_val = 0;
static size_t g_go_ac_mlen = 0;
static int32_t go_cb_tramp(void *ud, int32_t x) { (void)ud; return x * 3; }
static void go_drop_tramp(void *ud) { (void)ud; g_go_drops++; }
static void go_ac_tramp(void *ud, const SlimeAbiError *e, const uint8_t *rp, size_t rl) {
    (void)ud;
    g_go_ac_code = e ? e->code : -1;
    g_go_ac_mlen = (e && e->message.ptr) ? e->message.len : 0;
    if (rp && rl == sizeof(uint64_t)) memcpy(&g_go_ac_val, rp, sizeof(uint64_t));
}
static void *get_cb_fn(void) { return (void *)go_cb_tramp; }
static void *get_drop_fn(void) { return (void *)go_drop_tramp; }
static void *get_ac_fn(void) { return (void *)go_ac_tramp; }
static int get_drops(void) { return g_go_drops; }
static int get_ac_code(void) { return g_go_ac_code; }
static uint64_t get_ac_val(void) { return g_go_ac_val; }
static size_t get_ac_mlen(void) { return g_go_ac_mlen; }
*/
import "C"
import (
    "fmt"
    "slime.local/generated/i06rich"
)
func main() {
    o1 := i06rich.EvalTuple(i06rich.SlimeTuple_I32_F64{F0: 10, F1: 5.5})
    o2 := i06rich.EvalTuple(i06rich.SlimeTuple_I32_F64{F0: -1, F1: 5.5})
    if !o1.IsSome || o1.Value != 15 || o2.IsSome { panic("tuple/option") }
    p0 := i06rich.EvalOptPair(i06rich.SlimeOption_Pair{IsSome: false})
    p1 := i06rich.EvalOptPair(i06rich.SlimeOption_Pair{IsSome: true, Value: i06rich.Pair{A: 3, B: 4}})
    if p0.IsSome || !p1.IsSome || p1.Value.A != 4 || p1.Value.B != 6 { panic("opt pair") }
    r1 := i06rich.EvalMsg(i06rich.Msg{Tag: i06rich.MsgIntVal, IntVal: 21})
    r0 := i06rich.EvalMsg(i06rich.Msg{Tag: i06rich.MsgEmpty})
    if !r1.IsOk || r1.Ok != 42 || r0.IsOk || r0.Err != -7 { panic("enum/result") }
    got := i06rich.InvokeCb(i06rich.SlimeCallback_I32_to_I32{Fn: C.get_cb_fn(), DropCtx: C.get_drop_fn()}, 14)
    if got != 42 || C.get_drops() != 1 { panic("go cb") }
    i06rich.CompleteOnce(i06rich.SlimeAsyncCompletion_U64{OnComplete: C.get_ac_fn(), DropCtx: C.get_drop_fn()}, 99887766)
    if C.get_ac_code() != 0 || C.get_ac_val() != 99887766 || C.get_ac_mlen() != 12 || C.get_drops() != 2 { panic("go ac") }
    fmt.Println("I06_GO_OK")
}
"#,
        )
        .expect("main.go");
        if cfg!(windows) {
            fs::copy(lib.with_extension("lib"), gdir.join("i06rich/i06rich.lib")).expect("stage rich import library");
        }
        run_cmd(Command::new("go").args(["vet", "./..."]).current_dir(&gdir), "i06 go vet");
        let out = run_cmd(
            host_command("go", &gdir.join("i06rich"))
                .args(["run", "."])
                .current_dir(&gdir),
            "i06 go run",
        );
        assert!(out.contains("I06_GO_OK"));
    }

    // 3. C# / .NET live run (LayoutKind.Explicit payload union + Tuple + Option + Callback + AsyncCompletion).
    if has_tool("dotnet") {
        let csdir = dir.0.join("cs");
        let tfm = if String::from_utf8_lossy(&Command::new("dotnet").arg("--version").output().expect("dotnet --version").stdout).trim().starts_with("8.") {
            "net8.0"
        } else {
            "net10.0"
        };
        let cs_pkg = emit_csharp_package(&m, &CSharpEmitOptions { lib_name: "i06rich".to_owned(), target_framework: tfm.to_owned(), version: "0.1.0".to_owned() }).expect("cs i06");
        fs::create_dir_all(&csdir).expect("mkdir cs");
        // Keep the managed assembly distinct from i06rich.dll on case-insensitive hosts.
        let project = cs_pkg.csproj.replace("</PropertyGroup>", &format!(
            r#"  <OutputType>Exe</OutputType>
    <AssemblyName>I06richHost</AssemblyName>
  </PropertyGroup>
  <ItemGroup><None Update="{}" CopyToOutputDirectory="PreserveNewest" /></ItemGroup>"#,
            dylib_name("i06rich")
        ));
        fs::write(csdir.join("I06rich.csproj"), project).expect("csproj");
        fs::write(csdir.join("I06rich.cs"), &cs_pkg.cs_src).expect("I06rich.cs");
        fs::copy(&lib, csdir.join(dylib_name("i06rich"))).expect("cp cs lib");
        fs::write(
            csdir.join("Program.cs"),
            r#"using System;
using System.Runtime.InteropServices;
using System.Text;
using Slime.I06rich;
var o1 = I06richNative.EvalTuple(new SlimeTuple_I32_F64 { Item0 = 10, Item1 = 5.5 });
if (o1.IsSome != 1 || o1.Value != 15) throw new Exception("tuple/opt");
var m1 = new Msg { Tag = Msg_IntValTag.Value, Payload = new Msg_Payload { IntVal = 21 } };
var r1 = I06richNative.EvalMsg(m1);
if (r1.IsOk != 1 || r1.Payload.Ok != 42) throw new Exception("enum/res");
int drops = 0;
SlimeCallback_I32_to_I32Fn cb = (_, x) => x * 3;
SlimeDropCtxFn dr = (_) => drops++;
using (var pin = new SlimeCallbackPin(cb, dr)) {
    var got = I06richNative.InvokeCb(new SlimeCallback_I32_to_I32 { Fn = pin.FnPtr, DropCtx = pin.DropPtr }, 14);
    if (got != 42 || drops != 1) throw new Exception($"cb {got} {drops}");
}
string gotMsg = ""; ulong gotVal = 0;
SlimeAsyncCompletion_U64Fn ac = (_, errPtr, resPtr, resLen) => {
    var e = Marshal.PtrToStructure<SlimeAbiError>(errPtr);
    var mb = new byte[e.Message.Len];
    Marshal.Copy(e.Message.Ptr, mb, 0, mb.Length);
    gotMsg = Encoding.UTF8.GetString(mb);
    gotVal = (ulong)Marshal.ReadInt64(resPtr);
};
using (var pin = new SlimeCallbackPin(ac, dr)) {
    I06richNative.CompleteOnce(new SlimeAsyncCompletion_U64 { OnComplete = pin.FnPtr, DropCtx = pin.DropPtr }, 99887766UL);
    if (gotMsg != "hi-\U0001f600\0tail" || gotVal != 99887766UL || drops != 2) throw new Exception($"ac {gotMsg.Length} {gotVal} {drops}");
}
Console.WriteLine("I06_CS_OK");
"#,
        )
        .expect("Program.cs");
        let out = run_cmd(
            Command::new("dotnet")
                .args(["run", "--nologo", "-c", "Release"])
                .current_dir(&csdir)
                .env("LD_LIBRARY_PATH", &csdir)
                .env("DYLD_LIBRARY_PATH", &csdir),
            "i06 dotnet run",
        );
        assert!(out.contains("I06_CS_OK"));
    }

    // 4. JVM / JNI live run with `-Xcheck:jni` (Tuple, Option, Result, payload Enum + invalid tag IAE, Callback + drop_ctx, AsyncCompletion + UTF-8 error).
    if let Some(jbin) = jdk_bin() {
        let jhome = jbin.parent().expect("java home dir");
        let inc1 = jhome.join("include");
        let inc2 = inc1.join(jni_platform());
        if inc1.join("jni.h").exists() && (inc2.exists() || inc1.join("jni_md.h").exists()) {
            let jdir = dir.0.join("jni");
            fs::create_dir_all(jdir.join("slime/generated")).expect("mkdir jni");
            let kt = emit_kotlin_package(&m, &KotlinEmitOptions { lib_name: "i06rich_jni".to_owned(), ..KotlinEmitOptions::default() }).expect("kt i06");
            fs::write(jdir.join("slime/generated/I06richJni.java"), &kt.java_jni_src).expect("java");
            fs::write(jdir.join("i06rich.h"), &c_hdr).expect("h");
            fs::write(jdir.join("i06rich_jni.c"), &kt.jni_c_src).expect("jni c");
            let jni_lib = jdir.join(dylib_name("i06rich_jni"));
            let mut cc = Command::new("clang");
            cc.args(["-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", "-shared"]);
            if !cfg!(windows) {
                cc.arg("-fPIC");
            }
            cc.arg(format!("-I{}", inc1.display()));
            if inc2.exists() { cc.arg(format!("-I{}", inc2.display())); }
            cc.arg(jdir.join("i06rich_jni.c"));
            if cfg!(windows) {
                cc.arg(lib.with_extension("lib"));
            } else {
                cc.arg(&lib).arg(format!("-Wl,-rpath,{}", dir.0.display()));
            }
            cc.arg("-o").arg(&jni_lib);
            run_cmd(&mut cc, "compile i06rich_jni");
            fs::write(
                jdir.join("RunI06.java"),
                r#"import slime.generated.I06richJni;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
public class RunI06 {
    public static void main(String[] args) {
        System.load(args[0]);
        var o1 = I06richJni.eval_tuple(new I06richJni.SlimeTuple_I32_F64(10, 5.5));
        if (!o1.isSome || o1.value != 15) throw new AssertionError("tuple/opt");
        var pNone = I06richJni.eval_opt_pair(new I06richJni.SlimeOption_Pair());
        if (pNone.isSome) throw new AssertionError("opt pair none");
        var pIn = new I06richJni.SlimeOption_Pair(); pIn.isSome = true; pIn.value = new I06richJni.Pair(3, 4);
        var pSome = I06richJni.eval_opt_pair(pIn);
        if (!pSome.isSome || pSome.value.a != 4 || pSome.value.b != 6) throw new AssertionError("opt pair some");
        var msg = new I06richJni.Msg(); msg.tag = I06richJni.Msg_IntVal; msg.IntVal = 21;
        var r1 = I06richJni.eval_msg(msg);
        if (!r1.isOk || r1.ok != 42) throw new AssertionError("enum/res");
        var bad = new I06richJni.Msg(); bad.tag = 99;
        try { I06richJni.eval_msg(bad); throw new AssertionError("expected IAE"); }
        catch (IllegalArgumentException expected) {}
        int cbGot = I06richJni.invoke_cb(x -> x * 3, 14);
        if (cbGot != 42) throw new AssertionError("cb " + cbGot);
        final String[] gotMsg = new String[1];
        final long[] gotVal = new long[1];
        I06richJni.complete_once((code, errMsg, res) -> {
            if (code != 0) throw new AssertionError("code " + code);
            gotMsg[0] = errMsg;
            gotVal[0] = ByteBuffer.wrap(res).order(ByteOrder.nativeOrder()).getLong();
        }, 99887766L);
        String expectedMsg = "hi-\uD83D\uDE00\0tail";
        if (!expectedMsg.equals(gotMsg[0]) || gotVal[0] != 99887766L) throw new AssertionError("ac len=" + (gotMsg[0] == null ? -1 : gotMsg[0].length()) + " val=" + gotVal[0]);
        System.out.println("I06_JNI_OK");
    }
}
"#,
            )
            .expect("RunI06.java");
            run_cmd(
                Command::new(jbin.join("javac"))
                    .arg(jdir.join("slime/generated/I06richJni.java"))
                    .arg(jdir.join("RunI06.java")),
                "javac i06",
            );
            let out = run_cmd(
                host_command(jbin.join("java"), &dir.0)
                    .args(["-Xcheck:jni", "-cp"])
                    .arg(&jdir)
                    .arg("RunI06")
                    .arg(&jni_lib),
                "java -Xcheck:jni i06",
            );
            assert!(out.contains("I06_JNI_OK"), "out={out}");
        }
    }
}
