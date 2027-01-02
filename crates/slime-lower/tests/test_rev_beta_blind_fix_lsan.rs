//! Independent blind adversarial tests for `helium2-fix-lsan` (written before reading
//! `helium2_fix_lsan.rs`). Exercises in-place `TableTake` on `Box<FnOnce>` across:
//! - temporary rvalue calls (`make_once(5)(10)`)
//! - struct-field conditional calls (`if flag { h.cb(x) } else { h.tag }`)
//! - multi-arm `match` (partial call vs call-in-both-arms)
//! - reassignment after conditional call & early return
//! - `Box<FnOnce(String) -> i32>` capturing both `String` and `Vec<i64>`
//! Checked across VM64, VM32, Cranelift JIT, LLVM native ASan (+ LSan on Linux), and O3.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use slime_check::PointerWidth;
use slime_cranelift::{JitOptions, LiveSession};
use slime_llvm::{compile_native, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{compile_to_mir_for_target_with_edition, verify_mir, BuildProfile};
use slime_syntax::Edition;
use slime_vm::{Value, Vm};

fn unique_tmp(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "slime_rev_beta_lsan_{label}_{}_{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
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

fn find_clang() -> &'static str {
    for cand in [
        "/opt/homebrew/opt/llvm@23/bin/clang",
        "/opt/homebrew/opt/llvm/bin/clang",
    ] {
        if Path::new(cand).exists() {
            return cand;
        }
    }
    "clang"
}

fn run_native_i32(mir: &slime_mir::Module, entry: &str, opt: OptLevel, san: bool) -> i32 {
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: opt,
        ..CodegenOptions::default()
    };
    let emitted = emit_module(mir, &opts).expect("emit native IR");
    let dir = unique_tmp(&format!("nat_{entry}"));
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
        let rt_c = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("runtime")
            .join("slime-rt-c")
            .join("slime_rt.c");
        let mut cmd = Command::new(find_clang());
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
    let mut run_cmd = Command::new(&bin);
    if san {
        let asan = if cfg!(target_os = "linux") {
            "detect_leaks=1:halt_on_error=1"
        } else {
            "halt_on_error=1"
        };
        run_cmd.env("ASAN_OPTIONS", asan);
    }
    let out = run_cmd.output().expect("run native");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "native {entry} (san={san}) failed (status={:?}):\nstdout: {}\nstderr: {}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse::<i32>()
        .expect("parse native i32")
}

fn assert_five_engines(name: &str, src: &str, entry: &str, want: i32) {
    let m64 = compile_mir(name, src, PointerWidth::W64);
    let m32 = compile_mir(name, src, PointerWidth::W32);
    assert_eq!(run_vm_i32(&m64, entry), want, "{name} vm64");
    assert_eq!(run_vm_i32(&m32, entry), want, "{name} vm32");
    assert_eq!(run_jit_i32(&m64, entry), want, "{name} jit");
    assert_eq!(run_native_i32(&m64, entry, OptLevel::O0, true), want, "{name} native-asan");
    assert_eq!(run_native_i32(&m64, entry, OptLevel::O3, false), want, "{name} native-o3");
}

#[test]
fn blind_box_fnonce_temp_rvalue_call() {
    let src = r#"
fn make_once(tag: i32) -> Box<FnOnce(i32) -> i32> {
    let s = String.from("temp-env-str")
    Box.new(|x| x + s.len().to_i32() + tag)
}

pub fn run() -> i32 {
    make_once(5i32)(10i32) + make_once(2i32)(3i32)
}
"#;
    assert_five_engines("temp_rvalue", src, "run", (10 + 12 + 5) + (3 + 12 + 2));
}

#[test]
fn blind_box_fnonce_struct_field_conditional() {
    let src = r#"
struct Holder {
    cb: Box<FnOnce(i32) -> i32>,
    tag: i32,
}

fn call_holder(take h: Holder, flag: bool, x: i32) -> i32 {
    if flag {
        (h.cb)(x)
    } else {
        h.tag
    }
}

fn make_holder(tag: i32) -> Holder {
    let s = String.from("struct-cap")
    let mut xs: Vec<i64> = Vec.new()
    xs.push(10i64)
    xs.push(20i64)
    Holder {
        cb: Box.new(|x| x + s.len().to_i32() + xs.len().to_i32() + tag),
        tag: tag,
    }
}

pub fn run() -> i32 {
    let a = call_holder(make_holder(3i32), true, 7i32)
    let b = call_holder(make_holder(9i32), false, 7i32)
    a * 100i32 + b
}
"#;
    assert_five_engines("struct_field_cond", src, "run", (7 + 10 + 2 + 3) * 100 + 9);
}

#[test]
fn blind_box_fnonce_match_and_both_arms() {
    let src = r#"
fn three_way(take cb: Box<FnOnce(i32) -> i32>, k: i32, x: i32) -> i32 {
    match k {
        0i32 => cb(x + 1i32),
        1i32 => cb(x + 2i32),
        _ => x + 99i32,
    }
}

fn both_arms(take cb: Box<FnOnce(i32) -> i32>, flag: bool, x: i32) -> i32 {
    if flag {
        cb(x + 10i32)
    } else {
        cb(x + 20i32)
    }
}

fn mk(tag: i32) -> Box<FnOnce(i32) -> i32> {
    let s = String.from("arm-cap")
    Box.new(|x| x + s.len().to_i32() + tag)
}

pub fn run() -> i32 {
    let a = three_way(mk(1i32), 0i32, 5i32)
    let b = three_way(mk(2i32), 1i32, 5i32)
    let c = three_way(mk(3i32), 2i32, 5i32)
    let d = both_arms(mk(4i32), true, 1i32)
    let e = both_arms(mk(5i32), false, 1i32)
    a + b + c + d + e
}
"#;
    let want = (6 + 7 + 1) + (7 + 7 + 2) + 104 + (11 + 7 + 4) + (21 + 7 + 5);
    assert_five_engines("match_and_both", src, "run", want);
}

#[test]
fn blind_box_fnonce_owned_arg_vec_capture_and_reassign() {
    let src = r#"
fn call_str(take cb: Box<FnOnce(take String) -> i32>, flag: bool, take msg: String) -> i32 {
    if flag {
        cb(msg)
    } else {
        msg.len().to_i32()
    }
}

fn mk_str(tag: i32) -> Box<FnOnce(take String) -> i32> {
    let cap = String.from("captured-str")
    let mut xs: Vec<i64> = Vec.new()
    xs.push(1i64)
    xs.push(2i64)
    xs.push(3i64)
    Box.new(|take m| m.len().to_i32() + cap.len().to_i32() + xs.len().to_i32() + tag)
}

fn reassign_cond(flag: bool, x: i32) -> i32 {
    let s1 = String.from("first-env")
    let mut cb: Box<FnOnce(i32) -> i32> = Box.new(|n| n + s1.len().to_i32())
    let a = if flag { cb(x) } else { 10i32 }
    let s2 = String.from("second-env!")
    cb = Box.new(|n| n + s2.len().to_i32())
    a + cb(1i32)
}

pub fn run() -> i32 {
    let r1 = call_str(mk_str(2i32), true, String.from("hi!"))
    let r2 = call_str(mk_str(4i32), false, String.from("hello"))
    let r3 = reassign_cond(true, 5i32)
    let r4 = reassign_cond(false, 5i32)
    r1 + r2 + r3 + r4
}
"#;
    let want = (3 + 12 + 3 + 2) + 5 + ((5 + 9) + (1 + 11)) + (10 + (1 + 11));
    assert_five_engines("owned_arg_reassign", src, "run", want);
}
