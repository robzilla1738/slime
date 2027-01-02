//! Independent blind adversarial tests for consolidated fixes (#4 Box<FnOnce>, #7 native_coro select drop glue).
//! Written before reading the fix diff on `v0.1.0/fix/helium2-fix-consolidate`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use slime_check::PointerWidth;
use slime_cranelift::{JitOptions, LiveSession};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{compile_to_mir_for_target_with_edition, verify_mir, BuildProfile};
use slime_syntax::Edition;
use slime_vm::{Value, Vm};

fn unique_tmp(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "slime_rev_delta_cons_{label}_{}_{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn host_mjs_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("runtime")
        .join("slime-rt-web")
        .join("slime_host.mjs")
}

fn file_url(path: &Path) -> String {
    let canonical = path.canonicalize().expect("canonical path");
    let text = canonical.to_string_lossy();
    #[cfg(windows)]
    let path = {
        let text = text.strip_prefix(r"\\?\").unwrap_or(&text).replace('\\', "/");
        if text.starts_with('/') { text } else { format!("/{text}") }
    };
    #[cfg(not(windows))]
    let path = text.into_owned();
    let mut url = String::from("file://");
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'_' | b'.' | b'~' | b':') {
            url.push(byte as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(url, "%{byte:02X}");
        }
    }
    url
}

fn compile_mir(name: &str, src: &str, width: PointerWidth) -> slime_mir::Module {
    let mut m =
        compile_to_mir_for_target_with_edition(name, src, BuildProfile::Dev, width, Edition::V05)
            .unwrap_or_else(|d| panic!("{name} lower failed: {d:#?}"));
    verify_mir(&mut m).unwrap_or_else(|d| panic!("{name} verify failed: {d:#?}"));
    m
}

fn run_vm_i32(mir: &slime_mir::Module, entry: &str) -> i32 {
    let mut vm = Vm::new(mir);
    match vm.call_by_name(entry, vec![]).expect("vm run") {
        Value::I32(v) => v,
        other => panic!("expected i32, got {other:?}"),
    }
}

fn run_jit_i32(mir: &slime_mir::Module, entry: &str) -> i32 {
    let mut session = LiveSession::new(mir.clone(), JitOptions::default()).expect("jit session");
    match session.call_by_name(entry, vec![]).expect("jit run") {
        Value::I32(v) => v,
        other => panic!("expected i32, got {other:?}"),
    }
}

fn run_native_i32(mir: &slime_mir::Module, entry: &str, opt: OptLevel, san: bool) -> i32 {
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: opt,
        ..CodegenOptions::default()
    };
    let emitted = emit_module(mir, &opts).expect("emit native IR");
    let dir = unique_tmp(&format!("native_{entry}"));
    let bin = dir.join(if cfg!(windows) { "bin.exe" } else { "bin" });
    if san {
        let harness = format!(
            "#include <stdint.h>\n#include <stdio.h>\n#include <stdlib.h>\n\
             void __slime_trap(int32_t code) {{ fprintf(stderr, \"trap %d\\n\", code); abort(); }}\n\
             extern int32_t {entry}(void);\n\
             int main(void) {{ printf(\"%d\", {entry}()); return 0; }}\n"
        );
        let ir_path = dir.join("m.ll");
        let c_path = dir.join("h.c");
        fs::write(&ir_path, &emitted.llvm_ir).expect("write ir");
        fs::write(&c_path, &harness).expect("write harness");
        let clang = if Path::new("/opt/homebrew/opt/llvm@23/bin/clang").exists() {
            "/opt/homebrew/opt/llvm@23/bin/clang"
        } else if Path::new("/opt/homebrew/opt/llvm/bin/clang").exists() {
            "/opt/homebrew/opt/llvm/bin/clang"
        } else {
            "clang"
        };
        let rt_c = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("runtime")
            .join("slime-rt-c")
            .join("slime_rt.c");
        let mut cmd = Command::new(clang);
        cmd.args(["-O0", "-g"]);
        #[cfg(not(target_os = "windows"))]
        cmd.args(["-fsanitize=address,undefined", "-fno-omit-frame-pointer"]);
        cmd.arg(&ir_path).arg(&c_path).arg(&rt_c);
        if !cfg!(windows) {
            cmd.args(["-lm", "-lpthread"]);
        }
        let status = cmd.arg("-o").arg(&bin).output().expect("clang san");
        if !status.status.success() {
            let _ = fs::remove_dir_all(&dir);
            panic!("clang san failed:\n{}", String::from_utf8_lossy(&status.stderr));
        }
    } else {
        let harness = format!(
            "#include <stdint.h>\n#include <stdio.h>\n\
             extern int32_t {entry}(void);\n\
             int main(void) {{ printf(\"%d\", {entry}()); return 0; }}\n"
        );
        compile_native(&emitted.llvm_ir, &bin, &opts, Some(&harness)).expect("compile native");
    }
    let out = Command::new(&bin).output().expect("run native");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "native {entry} (san={san}) failed ({:?}): {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout)
        .expect("utf8")
        .trim()
        .parse::<i32>()
        .expect("parse i32")
}

fn run_wasm_i32(mir: &slime_mir::Module, entry: &str) -> i32 {
    let opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O3,
        wasm_exports: vec![entry.to_owned()],
        ..CodegenOptions::default()
    };
    let emitted = emit_module(mir, &opts).expect("emit wasm IR");
    let dir = unique_tmp(&format!("wasm_{entry}"));
    let wasm = dir.join("out.wasm");
    compile_wasm(&emitted.llvm_ir, &wasm, &opts).expect("compile wasm");
    let script = format!(
        "import {{ readFileSync }} from 'node:fs';\n\
         import {{ loadSlimeWasm }} from '{host}';\n\
         const bytes = readFileSync('{wasm}');\n\
         const app = await loadSlimeWasm(bytes, {{}});\n\
         const v = app.call('{entry}');\n\
         process.stdout.write(String(v));\n",
        host = file_url(&host_mjs_path()),
        wasm = wasm.to_string_lossy().replace('\\', "/"),
    );
    let out = Command::new("node")
        .args(["--input-type=module", "-e", &script])
        .output()
        .expect("run node wasm");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "wasm {entry} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout)
        .expect("utf8")
        .trim()
        .parse::<i32>()
        .expect("parse i32")
}

fn assert_all_engines_i32(name: &str, src: &str, expected: i32) {
    let mir64 = compile_mir(name, src, PointerWidth::W64);
    let mir32 = compile_mir(&format!("{name}_w32"), src, PointerWidth::W32);
    assert_eq!(run_vm_i32(&mir64, "run"), expected, "{name} vm64");
    assert_eq!(run_vm_i32(&mir32, "run"), expected, "{name} vm32");
    assert_eq!(run_jit_i32(&mir64, "run"), expected, "{name} jit");
    assert_eq!(run_native_i32(&mir64, "run", OptLevel::O0, true), expected, "{name} native-asan");
    assert_eq!(run_native_i32(&mir64, "run", OptLevel::O3, false), expected, "{name} native-O3");
    assert_eq!(run_wasm_i32(&mir32, "run"), expected, "{name} wasm32");
}

#[test]
fn box_fnonce_owned_captures_direct_nested_conditional_and_uncalled() {
    let src = r#"
fn inner_take(take cb: Box<FnOnce(i32) -> i32>, x: i32) -> i32 {
    cb(x)
}

fn outer_take(take cb: Box<FnOnce(i32) -> i32>, x: i32) -> i32 {
    inner_take(cb, x + 1i32)
}

fn maybe_call(take cb: Box<FnOnce(i32) -> i32>, flag: bool, x: i32) -> i32 {
    if flag {
        cb(x)
    } else {
        100i32
    }
}

pub fn run() -> i32 {
    // 1. Direct local Box<FnOnce> with String + Vec owned captures.
    let s1 = String.from("alpha")
    let mut v1: Vec<i32> = Vec.new()
    v1.push(3i32)
    v1.push(4i32)
    let local_cb: Box<FnOnce(i32) -> i32> = Box.new(|x| x + s1.len().to_i32() + v1.len().to_i32())
    let r1 = local_cb(10i32)

    // 2. Passed through two `take` wrappers.
    let s2 = String.from("nested!")
    let mut v2: Vec<i32> = Vec.new()
    v2.push(9i32)
    let r2 = outer_take(Box.new(|x| x + s2.len().to_i32() + v2[0usize]), 2i32)

    // 3. Dropped without calling (must free String + Vec + Box shell cleanly).
    let s3 = String.from("never-called")
    let mut v3: Vec<i32> = Vec.new()
    v3.push(42i32)
    let _unused: Box<FnOnce(i32) -> i32> = Box.new(|x| x + s3.len().to_i32() + v3.len().to_i32())

    // 4. Conditional move vs drop on both flag=true and flag=false.
    let s4 = String.from("yes")
    let r4 = maybe_call(Box.new(|x| x + s4.len().to_i32()), true, 7i32)
    let s5 = String.from("no-drop")
    let r5 = maybe_call(Box.new(|x| x + s5.len().to_i32()), false, 7i32)

    // 17 + 19 + 10 + 100 = 146
    r1 + r2 + r4 + r5
}
"#;
    assert_all_engines_i32("box_fnonce_adv", src, 146);
}

#[test]
fn box_fnmut_multi_call_owned_captures() {
    let src = r#"
pub fn run() -> i32 {
    let mut s = String.from("x")
    let mut vs: Vec<i32> = Vec.new()
    let mut cb_mut: Box<FnMut(i32) -> i32> = Box.new(|n| {
        s.push_str("y")
        vs.push(n)
        s.len().to_i32() + vs.len().to_i32()
    })
    let mut sum = 0i32
    for i in 0i32..4i32 {
        sum += cb_mut(i)
    }
    // i=0: 2+1=3, i=1: 3+2=5, i=2: 4+3=7, i=3: 5+4=9 -> 24

    // Overwrite with fresh owned Box<FnMut> (must drop previous env cleanly).
    let fresh = String.from("ok!")
    cb_mut = Box.new(|n| n + fresh.len().to_i32())
    let r_over = cb_mut(10i32)
    sum + r_over
}
"#;
    assert_all_engines_i32("box_fnmut_adv", src, 37);
}

#[test]
fn box_fnonce_double_call_rejected() {
    let src = r#"
fn call_twice(take cb: Box<FnOnce(i32) -> i32>) -> i32 {
    let a = cb(1i32)
    let b = cb(2i32)
    a + b
}
pub fn run() -> i32 {
    call_twice(Box.new(|x| x + 1i32))
}
"#;
    let res = compile_to_mir_for_target_with_edition(
        "box_fnonce_double_call",
        src,
        BuildProfile::Dev,
        PointerWidth::W64,
        Edition::V05,
    );
    assert!(res.is_err(), "calling Box<FnOnce> twice must be rejected at compile time");
}

#[test]
fn native_coro_select_payload_enum_drop_and_early_return() {
    let src = r#"
enum Msg {
    Text(String),
    Pair(Vec<i32>, i32),
    Empty,
}

fn msg_score(m: Msg) -> i32 {
    match m {
        Msg.Text(s) => s.len().to_i32(),
        Msg.Pair(v, k) => v.len().to_i32() + k,
        Msg.Empty => 0i32,
    }
}

pub fn run() -> i32 {
    let closed: Chan<i32> = Chan.bounded(1usize)
    let data: Chan<Msg> = Chan.bounded(2usize)
    closed.close()
    let got = AtomicU64.new(0u64)
    tasks {
        spawn {
            let mut v: Vec<i32> = Vec.new()
            v.push(10i32)
            v.push(20i32)
            let _ = data.send(Msg.Pair(v, 5i32))
        }
        spawn {
            // Hold a heap-owning payload enum across select suspension and drop on exit.
            let held = Msg.Text(String.from("held-across-select"))
            let r = select {
                closed.recv() => |x| x,
                data.recv() => |m| msg_score(m),
            }
            let h = msg_score(held)
            got.store((r + h).to_u64())
        }
        spawn {
            // Early return while owning a payload enum variant.
            let temp = Msg.Text(String.from("early"))
            if msg_score(temp) == 5i32 {
                return
            }
            got.store(999u64)
        }
    }
    // (2 + 5) + 18 = 25
    got.load().to_i32()
}
"#;
    let mir = compile_mir("coro_select_enum_drop", src, PointerWidth::W64);
    assert_eq!(run_vm_i32(&mir, "run"), 25, "vm64");
    assert_eq!(run_jit_i32(&mir, "run"), 25, "jit");
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O0,
        ..CodegenOptions::default()
    };
    let ir = emit_module(&mir, &opts).expect("emit native IR");
    let harness = "#include <stdint.h>\n#include <stdio.h>\nextern int32_t run(void);\nint main(void) { printf(\"%d\", run()); return 0; }\n";
    let dir = unique_tmp("coro_select_enum_drop");
    let bin = dir.join(if cfg!(windows) { "bin.exe" } else { "bin" });
    compile_native(&ir.llvm_ir, &bin, &opts, Some(harness)).expect("compile native");
    let out = Command::new(&bin).output().expect("run native");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "native failed ({:?}): {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "25");
}
