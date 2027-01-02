//! Regression tests for conditional `Box<FnOnce>` calls under all 6 engines
//! (including Linux ASan+LSan leak and double-drop checking).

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
        "slime_fix_lsan_{label}_{}_{nanos}",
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

#[test]
fn box_fnonce_conditional_local_early_return_reassign_and_take_branches() {
    let src = r#"
fn inner_take(take cb: Box<FnOnce(i32) -> i32>, x: i32) -> i32 {
    cb(x)
}

fn maybe_call_local(flag: bool, x: i32) -> i32 {
    let s = String.from("local-cap")
    let mut v: Vec<i32> = Vec.new()
    v.push(5i32)
    let cb: Box<FnOnce(i32) -> i32> = Box.new(|y| y + s.len().to_i32() + v[0usize])
    if flag { cb(x) } else { 100i32 }
}

fn maybe_call_early_ret(take cb: Box<FnOnce(i32) -> i32>, flag: bool, x: i32) -> i32 {
    if flag {
        return cb(x)
    }
    50i32
}

fn maybe_call_reassign(flag: bool) -> i32 {
    let s1 = String.from("first")
    let mut cb: Box<FnOnce(i32) -> i32> = Box.new(|x| x + s1.len().to_i32())
    let a = if flag { cb(1i32) } else { 10i32 }
    let s2 = String.from("second!")
    cb = Box.new(|x| x + s2.len().to_i32())
    a + cb(2i32)
}

fn call_or_take(take cb: Box<FnOnce(i32) -> i32>, flag: bool, x: i32) -> i32 {
    if flag {
        cb(x)
    } else {
        inner_take(cb, x + 3i32)
    }
}

pub fn run() -> i32 {
    let r1 = maybe_call_local(true, 1i32)
    let r2 = maybe_call_local(false, 1i32)

    let s3 = String.from("ret-yes")
    let r3 = maybe_call_early_ret(Box.new(|x| x + s3.len().to_i32()), true, 2i32)
    let s4 = String.from("ret-no")
    let r4 = maybe_call_early_ret(Box.new(|x| x + s4.len().to_i32()), false, 2i32)

    let r5 = maybe_call_reassign(true)
    let r6 = maybe_call_reassign(false)

    let s5 = String.from("branch")
    let r7 = call_or_take(Box.new(|x| x + s5.len().to_i32()), true, 4i32)
    let s6 = String.from("branch")
    let r8 = call_or_take(Box.new(|x| x + s6.len().to_i32()), false, 4i32)

    // 15 + 100 + 9 + 50 + 15 + 19 + 10 + 13 = 231
    r1 + r2 + r3 + r4 + r5 + r6 + r7 + r8
}
"#;
    let mir64 = compile_mir("box_fnonce_cond_drop", src, PointerWidth::W64);
    let mir32 = compile_mir("box_fnonce_cond_drop_w32", src, PointerWidth::W32);
    assert_eq!(run_vm_i32(&mir64, "run"), 231, "vm64");
    assert_eq!(run_vm_i32(&mir32, "run"), 231, "vm32");
    assert_eq!(run_jit_i32(&mir64, "run"), 231, "jit");
    assert_eq!(run_native_i32(&mir64, "run", OptLevel::O0, true), 231, "native-asan");
    assert_eq!(run_native_i32(&mir64, "run", OptLevel::O3, false), 231, "native-O3");
    assert_eq!(run_wasm_i32(&mir32, "run"), 231, "wasm32");
}
