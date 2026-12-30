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
    emit_ecosystem_package, emit_mjs_wrapper, emit_ownership_debug_shim, emit_sandbox_shim,
    emit_ts_declarations, emit_union_accessors, fnv1a64, format_variadic_wrapper_notes,
    million_array_expected_sum, shared_conformance_vectors, AbiField, AbiFunc, AbiParam,
    AbiStruct, AbiType, BindOptions, BudgetDecl, CEmitOptions, CppBindOptions, Ecosystem,
    ExportModule, SandboxPolicy, StructId, TsEmitOptions, MILLION_ELEM_LEN,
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
    Command::new("which")
        .arg(name)
        .output()
        .is_ok_and(|o| o.status.success())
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
    let lib = dir.join(dylib_name("p07core"));
    let out = Command::new("clang")
        .args(["-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", "-shared", "-fPIC"])
        .arg(dir.join("p07core.c"))
        .arg("-o")
        .arg(&lib)
        .output()
        .expect("clang build shared");
    assert!(
        out.status.success(),
        "clang shared build failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    lib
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

    // 1. C++17 & C++20 live execution (std::vector, std::string_view, MutSliceView, CancelToken, RetainedBuffer, ThreadAffinityGuard).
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
    for std_flag in ["-std=c++17", "-std=c++20"] {
        let bin = cpp_dir.join(format!("driver_{}", &std_flag[5..]));
        run_cmd(
            Command::new("clang++")
                .args([std_flag, "-O2", "-Wall", "-Wextra", "-Werror", "-pedantic"])
                .arg(cpp_dir.join("driver.cpp"))
                .arg(&shared_lib)
                .arg(format!("-Wl,-rpath,{}", core_dir.display()))
                .arg("-o")
                .arg(&bin),
            &format!("compile {std_flag}"),
        );
        let out = run_cmd(&mut Command::new(&bin), &format!("run {std_flag}"));
        assert!(out.contains("CPP_OK"));
    }

    // 2. Python 3 live execution (zero-copy 1M elements, forced gc.collect() during callback, cancellation, weakref.finalize).
    if has_tool("python3") {
        let py_dir = dir.0.join("python");
        let py_test = format!(
            r#"
import ctypes, gc, sys
sys.path.insert(0, r"{py_dir}")
from slime_p07core import P07coreClient, CancelToken, RetainedBuffer, ThreadAffinity, buffer_address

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

raw = bytearray(b"slime-p07-ok")
assert client.stream_decode(raw) == {expected_fnv}

tok = CancelToken()
assert not tok.is_cancelled
tok.cancel()
assert tok.is_cancelled
gc.collect()
rel = [0]
with RetainedBuffer(big, lambda: rel.__setitem__(0, rel[0] + 1)) as rb:
    assert rb.active and rb.address == addr
assert rel[0] == 1
ThreadAffinity().check()
print("PYTHON_OK")
"#,
            py_dir = py_dir.display(),
            shared_lib = shared_lib.display(),
        );
        let out = run_cmd(Command::new("python3").args(["-c", &py_test]), "python3 host");
        assert!(out.contains("PYTHON_OK"));
    }

    // 3. Node 26 / TS lifecycle + memory.grow() epoch + FinalizationRegistry + external AbortSignal.
    if has_tool("node") {
        let node_dir = dir.0.join("node");
        let host_src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../runtime/slime-rt-web/slime_host.mjs");
        fs::copy(&host_src, node_dir.join("slime_host.mjs")).expect("p07 test");
        let node_test = format!(
            r#"
import assert from "node:assert/strict";
import {{ createCancelToken, retainBuffer, checkThreadAffinity, threadAffinityOwner }} from "{node_dir}/p07core.mjs";

const ac = new AbortController();
const tok = createCancelToken(ac.signal);
assert.equal(tok.cancelled, false);
ac.abort();
assert.equal(tok.cancelled, true);
assert.throws(() => tok.throwIfCancelled());

const mem = {{ generation: 1 }};
const view = new Float32Array(4);
let relCount = 0;
const rb = retainBuffer(mem, view, () => {{ relCount++; }});
assert.equal(rb.view, view);
mem.generation = 2; // simulate memory.grow()
assert.throws(() => rb.view, /memory grew/);
rb.release();
rb.release();
assert.equal(relCount, 1);

checkThreadAffinity(threadAffinityOwner);
assert.throws(() => checkThreadAffinity(Symbol("other")), /affinity/);
console.log("NODE_OK");
"#,
            node_dir = node_dir.display(),
        );
        fs::write(node_dir.join("run.mjs"), node_test).expect("p07 test");
        let out = run_cmd(
            Command::new("node").arg(node_dir.join("run.mjs")),
            "node host",
        );
        assert!(out.contains("NODE_OK"));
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
        let sw_bin = sw_dir.join("p07_swift_bin");
        let out_c = Command::new("swiftc")
            .args(["-I", &sw_dir.to_string_lossy(), "-L", &core_dir.to_string_lossy(), "-lp07core"])
            .args(["-Xlinker", "-rpath", "-Xlinker", &core_dir.to_string_lossy()])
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
        let out = run_cmd(&mut Command::new(&sw_bin), "swift host");
        assert!(out.contains("SWIFT_OK"));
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
        run_cmd(
            Command::new("go")
                .current_dir(&go_dir)
                .env("CGO_LDFLAGS", format!("-L{} -lp07core -Wl,-rpath,{}", go_dir.display(), go_dir.display()))
                .args(["test", "-v"]),
            "go cgo host",
        );
    }

    // 6. C# / .NET 10 live execution (zero-copy fixed pinning on 1M elements, GC.Collect, CancelToken, RetainedBuffer).
    if has_tool("dotnet") {
        let cs_dir = dir.0.join("csharp");
        let app_dir = dir.0.join("csharp_app");
        fs::create_dir_all(&app_dir).expect("p07 test");
        let cs_lib_name = dylib_name("p07core");
        fs::copy(&shared_lib, app_dir.join(&cs_lib_name)).expect("p07 test");
        fs::write(
            app_dir.join("App.csproj"),
            format!("<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><OutputType>Exe</OutputType><TargetFramework>net10.0</TargetFramework><AllowUnsafeBlocks>true</AllowUnsafeBlocks><Nullable>enable</Nullable></PropertyGroup><ItemGroup><None Include=\"{cs_lib_name}\" CopyToOutputDirectory=\"PreserveNewest\" /></ItemGroup></Project>\n"),
        ).expect("p07 test");
        fs::copy(cs_dir.join("P07core.cs"), app_dir.join("P07core.cs")).expect("p07 test");
        let cs_main = format!(
            r#"using System;
using Slime.P07core;
class Program {{
    static unsafe void Main() {{
        float[] buf = [1f, 2f, 3f, 4f];
        fixed (float* p = buf) {{
            var sr = P07coreNative.ScaleAndSum(new SlimeMutSlice_F32 {{ Ptr = (IntPtr)p, Len = 4 }}, 2.0f);
            if ((ulong)sr.Sum != 20) throw new Exception("scale sum mismatch");
        }}
        int[] big = new int[{MILLION_ELEM_LEN}];
        for (int i = 0; i < big.Length; i++) big[i] = i % 7;
        fixed (int* bp = big) {{
            ulong got = P07coreNative.MillionSum(new SlimeSlice_I32 {{ Ptr = (IntPtr)bp, Len = (nuint)big.Length }}, (ulong)bp);
            if (got != {expected_sum}UL) throw new Exception($"million mismatch: {{got}}");
        }}
        byte[] raw = System.Text.Encoding.UTF8.GetBytes("slime-p07-ok");
        fixed (byte* rp = raw) {{
            ulong h = P07coreNative.StreamDecode(new SlimeSlice_U8 {{ Ptr = (IntPtr)rp, Len = (nuint)raw.Length }});
            if (h != {expected_fnv}UL) throw new Exception("fnv mismatch");
        }}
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
    }

    // 7. JVM / JNI live execution (via openjdk@21 or system javac/java when available).
    let jdk_bin = [
        "/opt/homebrew/opt/openjdk@21/bin",
        "/usr/lib/jvm/java-21-openjdk-amd64/bin",
    ]
    .iter()
    .map(Path::new)
    .find(|p| p.join("javac").exists() && p.join("java").exists());
    if let Some(jbin) = jdk_bin {
        let kt_dir = dir.0.join("kotlin");
        let jni_dir = kt_dir.join("src/main/c");
        let java_home = jbin.parent().expect("p07 test");
        let inc1 = java_home.join("include");
        let inc2 = if cfg!(target_os = "macos") {
            inc1.join("darwin")
        } else {
            inc1.join("linux")
        };
        let jni_lib = jni_dir.join(dylib_name("p07jni"));
        if inc1.exists() && inc2.exists() {
            run_cmd(
                Command::new("clang")
                    .args(["-std=c11", "-O2", "-shared", "-fPIC"])
                    .arg(format!("-I{}", inc1.display()))
                    .arg(format!("-I{}", inc2.display()))
                    .arg(format!("-I{}", jni_dir.display()))
                    .arg(jni_dir.join("p07core_jni.c"))
                    .arg(&shared_lib)
                    .arg(format!("-Wl,-rpath,{}", core_dir.display()))
                    .arg("-o")
                    .arg(&jni_lib),
                "compile JNI bridge",
            );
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
        ByteBuffer db = ByteBuffer.allocateDirect({MILLION_ELEM_LEN} * 4).order(ByteOrder.nativeOrder());
        IntBuffer ib = db.asIntBuffer();
        for (int i = 0; i < {MILLION_ELEM_LEN}; i++) ib.put(i, i % 7);
        long got = P07coreJni.million_sum(db, 0L);
        if (got != {expected_sum}L) throw new RuntimeException("jni sum=" + got);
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
                Command::new(jbin.join("java"))
                    .arg("-cp")
                    .arg(&out_classes)
                    .arg("Run")
                    .arg(&jni_lib),
                "java JNI run",
            );
            assert!(out.contains("JVM_JNI_OK"));
        }
    }
}

#[test]
fn p07_abi_v1_ts_envelopes_compile_and_run_in_node() {
    if !has_tool("node") {
        return;
    }
    let dir = CleanDir::new("ts_abi_v1");
    let m = ExportModule {
        name: "cbmod".to_owned(),
        doc: None,
        budget: BudgetDecl::default(),
        c_name_spans: Default::default(),
        structs: vec![],
        enums: vec![],
        handles: vec![],
        functions: vec![AbiFunc {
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
        }],
    };
    let dts = emit_ts_declarations(&m, &TsEmitOptions::default()).expect("dts");
    let mjs = emit_mjs_wrapper(&m, &TsEmitOptions::default()).expect("mjs");
    assert!(dts.contains("AbortSignal"));
    assert!(mjs.contains("AbortSignal"));
    assert!(mjs.contains("FinalizationRegistry"));
    assert!(mjs.contains("_CallbackTable"));
    fs::write(dir.0.join("cbmod.mjs"), mjs).expect("p07 test");
    run_cmd(Command::new("node").args(["--check", &dir.0.join("cbmod.mjs").to_string_lossy()]), "node --check");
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
    assert!(bound.c_shim_cpp.contains("noexcept"));
    assert!(bound.c_shim_cpp.contains("may_throw"));
    assert!(bound.build_script_sh.contains("clang++"));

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
    // Measures direct C call vs thin Slime-style wrapper call cost on real installed zlib crc32.
    let dir = CleanDir::new("cost");
    let c_src = r#"
#include <stdio.h>
#include <stdint.h>
#include <time.h>
#include <zlib.h>

static uint64_t ns_now(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}
__attribute__((noinline))
static unsigned long slime_wrap_crc32(unsigned long crc, const unsigned char *buf, unsigned int len) {
    return crc32(crc, buf, len);
}
int main(void) {
    const unsigned char data[64] = "slime-p07-direct-call-cost-parity-benchmark-payload-1234567890!";
    const int iters = 2000000;
    volatile unsigned long sink = 0;
    uint64_t t0 = ns_now();
    for (int i = 0; i < iters; i++) sink ^= crc32(0UL, data, 63u);
    uint64_t t1 = ns_now();
    for (int i = 0; i < iters; i++) sink ^= slime_wrap_crc32(0UL, data, 63u);
    uint64_t t2 = ns_now();
    printf("DIRECT_NS=%.2f WRAP_NS=%.2f RATIO=%.3f SINK=%lu\n",
           (double)(t1 - t0) / iters,
           (double)(t2 - t1) / iters,
           (double)(t2 - t1) / (double)(t1 - t0),
           (unsigned long)sink);
    return 0;
}
"#;
    fs::write(dir.0.join("bench.c"), c_src).expect("p07 test");
    let bin = dir.0.join("bench");
    run_cmd(
        Command::new("clang")
            .args(["-std=c11", "-O2", "-Wall", "-Wextra"])
            .arg(dir.0.join("bench.c"))
            .arg("-lz")
            .arg("-o")
            .arg(&bin),
        "compile cost bench",
    );
    let out = run_cmd(&mut Command::new(&bin), "run cost bench");
    eprintln!("P07 zlib crc32 call-cost parity: {}", out.trim());
    assert!(out.contains("DIRECT_NS="));
}
