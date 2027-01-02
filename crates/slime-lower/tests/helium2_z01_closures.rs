//! 4-engine parity and safety tests for pre-bound capturing `Fn`/`FnOnce`,
//! inline & pre-bound `mut f: FnMut(...)`, read-borrowed `f: Fn(...)`,
//! and function-pointer coercion to `Fn`/`FnMut`/`FnOnce`.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use slime_check::{check_module_for_target, PointerWidth};
use slime_cranelift::{JitOptions, LiveSession, VerifyMode};
use slime_diagnostics::FileId;
use slime_hir::{lower_module, ModuleId};
use slime_llvm::{compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{lower_to_mir_with_profile, verify_mir, BuildProfile};
use slime_syntax::parse;
use slime_vm::{Value, Vm};

const PREBOUND_AND_FNMUT_SRC: &str = r#"
fn apply_take(take f: Fn(i32) -> i32, x: i32) -> i32 {
    f(x)
}

fn apply_read(f: Fn(i32) -> i32, x: i32) -> i32 {
    f(x)
}

fn apply_once(take f: FnOnce(i32) -> i32, x: i32) -> i32 {
    f(x)
}

fn apply_mut(mut f: FnMut(i32) -> i32, a: i32, b: i32) -> i32 {
    f(a) + f(b)
}

fn apply_mut_twice(mut f: FnMut(i32) -> i32) -> i32 {
    let x = f(3i32)
    let y = f(4i32)
    x * 10i32 + y
}

fn add_seven(x: i32) -> i32 {
    x + 7i32
}

struct Handler {
    cb: Fn(i32) -> i32,
}

fn make_from_prebound(k: i32) -> Fn(i32) -> i32 {
    let f: Fn(i32) -> i32 = |x| x + k
    f
}

pub fn run_closures() -> i32 {
    let base = 32i32
    let add_base = |x| x + base
    let r2 = apply_read(add_base, 8i32)
    let r1 = apply_take(add_base, 10i32)
    let add_base_once = |x| x + base
    let r3 = apply_once(add_base_once, 1i32)
    let r4 = apply_read(|x| x + base, 5i32)

    let h = Handler { cb: |x| x + base }
    let r5 = h.cb(2i32)
    let maker = make_from_prebound(11i32)
    let r6 = maker(4i32)

    let r7 = apply_take(add_seven, 3i32)
    let mut fp = |x| x * 2i32
    let r8 = apply_take(fp, 6i32)
    fp = add_seven
    let r9 = apply_read(fp, 2i32)

    let mut acc = 10i32
    let r10 = apply_mut(mut |x| {
        acc += x
        acc
    }, 3i32, 5i32)
    let r11 = acc

    let mut n = 0i32
    let mut inc = |x| {
        n += x
        n
    }
    let _ = inc(1i32)
    let r12 = apply_mut_twice(mut inc)
    let _ = inc(2i32)
    let r13 = n

    let mut stored_acc = 100i32
    let mut stored_mut: FnMut(i32) -> i32 = |x| {
        stored_acc += x
        stored_acc
    }
    let r14 = apply_mut(mut stored_mut, 5i32, 10i32)

    r1 + r2 + r3 + r4 + r5 + r6 + r7 + r8 + r9 + r10 + r11 + r12 + r13 + r14
}
"#;

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "slime_{prefix}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system clock")
                .as_nanos()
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

fn compile_mir(src: &str, width: PointerWidth) -> Result<slime_mir::Module, Vec<String>> {
    let parsed = parse(FileId(0), src);
    if parsed.diagnostics.has_errors() {
        return Err(parsed.diagnostics.as_slice().iter().map(|d| format!("[{:?}] {}", d.code, d.message)).collect());
    }
    let hir = lower_module(ModuleId(0), &parsed.module);
    if hir.diagnostics.has_errors() {
        return Err(hir.diagnostics.as_slice().iter().map(|d| format!("[{:?}] {}", d.code, d.message)).collect());
    }
    let checked = check_module_for_target(&hir, width);
    if checked.diagnostics.has_errors() {
        return Err(checked.diagnostics.as_slice().iter().map(|d| format!("[{:?}] {}", d.code, d.message)).collect());
    }
    let mut mir = lower_to_mir_with_profile("helium2_closures", &hir, &checked, BuildProfile::Dev)
        .map_err(|ds| ds.into_iter().map(|d| format!("[{:?}] {}", d.code, d.message)).collect::<Vec<_>>())?;
    verify_mir(&mut mir)
        .map_err(|ds| ds.into_iter().map(|d| format!("[{:?}] {}", d.code, d.message)).collect::<Vec<_>>())?;
    Ok(mir)
}

#[test]
fn closures_prebound_fnmut_four_engine_parity() {
    let mir64 = compile_mir(PREBOUND_AND_FNMUT_SRC, PointerWidth::W64)
        .unwrap_or_else(|e| panic!("W64 compile errors:\n{}", e.join("\n")));
    let mir32 = compile_mir(PREBOUND_AND_FNMUT_SRC, PointerWidth::W32)
        .unwrap_or_else(|e| panic!("W32 compile errors:\n{}", e.join("\n")));

    let expected = 42 + 40 + 33 + 37 + 34 + 15 + 10 + 12 + 9 + 31 + 18 + 48 + 10 + 220;

    // 1. VM (with strict alloc/free leak check)
    let mut vm = Vm::new(&mir64);
    let vm_out = vm.call_by_name("run_closures", vec![]).expect("vm run_closures");
    assert_eq!(vm_out, Value::I32(expected), "VM mismatch");
    assert_eq!(
        vm.alloc_count, vm.free_count,
        "VM leak detected: allocs={} frees={}",
        vm.alloc_count, vm.free_count
    );

    // 2. Cranelift JIT (structural + shadow memory verification)
    let mut sess = LiveSession::new(
        mir64.clone(),
        JitOptions {
            verify_mode: VerifyMode::Structural,
            verify_memory: true,
            ..JitOptions::default()
        },
    )
    .expect("jit session");
    let jit_out = sess.call_by_name("run_closures", vec![]).expect("jit run_closures");
    assert_eq!(jit_out, Value::I32(expected), "JIT mismatch");

    // 3. Native LLVM (-O0 ASan/UBSan + -O2)
    let dir = TempDir::new("helium2_closures");
    let c_path = dir.0.join("driver.c");
    let san_c = format!(
        "{}\n#include <stdint.h>\n#include <stdio.h>\nextern int32_t run_closures(void);\nint main(void){{ printf(\"%d\\n\", run_closures()); return 0; }}\n",
        include_str!("sanitizer_trap.h")
    );
    fs::write(&c_path, san_c).expect("write driver.c");
    for opt in [OptLevel::O0, OptLevel::O2] {
        let opts = CodegenOptions { target: Target::Native, opt_level: opt, ..CodegenOptions::default() };
        let emitted = emit_module(&mir64, &opts).expect("emit native IR");
        let ll_path = dir.0.join(format!("mod_{opt:?}.ll"));
        let exe_path = dir.0.join(format!("driver_{opt:?}"));
        fs::write(&ll_path, &emitted.llvm_ir).expect("write mod.ll");
        let mut cc = Command::new("clang");
        cc.arg(if opt == OptLevel::O0 { "-O0" } else { "-O2" });
        if opt == OptLevel::O0 {
            cc.args(["-fsanitize=address,undefined", "-fno-omit-frame-pointer"]);
        }
        let res = cc
            .args(["-x", "ir"])
            .arg(&ll_path)
            .args(["-x", "c"])
            .arg(&c_path)
            .arg("-o")
            .arg(&exe_path)
            .output()
            .expect("clang native");
        assert!(res.status.success(), "clang {opt:?} failed:\n{}", String::from_utf8_lossy(&res.stderr));
        let out = Command::new(&exe_path).output().expect("run native");
        assert!(
            out.status.success(),
            "native {opt:?} failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), expected.to_string(), "Native {opt:?} mismatch");
    }

    // 4. Freestanding Wasm32 executed via Node
    let w_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O2,
        wasm_exports: vec!["run_closures".into()],
        ..CodegenOptions::default()
    };
    let w_em = emit_module(&mir32, &w_opts).expect("emit wasm32 IR");
    let wasm_path = dir.0.join("mod.wasm");
    compile_wasm(&w_em.llvm_ir, &wasm_path, &w_opts).expect("compile wasm32");
    let mjs_path = dir.0.join("check.mjs");
    let mjs = format!(
        "import fs from 'node:fs';\nconst bytes = fs.readFileSync({:?});\nconst {{ instance }} = await WebAssembly.instantiate(bytes, {{ env: {{ __slime_trap(c) {{ throw new Error('trap:' + c); }} }} }});\nconsole.log(instance.exports.run_closures());\n",
        wasm_path
    );
    fs::write(&mjs_path, mjs).expect("write check.mjs");
    let node_out = Command::new("node").arg(&mjs_path).output().expect("run node");
    assert!(node_out.status.success(), "node failed:\n{}", String::from_utf8_lossy(&node_out.stderr));
    assert_eq!(
        String::from_utf8_lossy(&node_out.stdout).trim(),
        expected.to_string(),
        "Wasm32 mismatch"
    );
}

#[test]
fn closures_reject_mut_capture_in_fn_and_escaping_borrowed_local() {
    let bad_fn = r#"
fn apply_read(f: Fn(i32) -> i32, x: i32) -> i32 { f(x) }
pub fn run() -> i32 {
    let mut n = 0i32
    let mut f = |x| { n += x; n }
    apply_read(f, 3i32)
}
"#;
    let errs = compile_mir(bad_fn, PointerWidth::W64).expect_err("expected E0405");
    assert!(
        errs.iter().any(|e| e.contains("E0405")),
        "expected E0405 for mut capture in Fn, got: {errs:?}"
    );

    let bad_escape = r#"
fn apply_take_mut(take f: FnMut(i32) -> i32) -> i32 {
    let mut g = f
    g(1i32)
}
pub fn run() -> i32 {
    let mut n = 0i32
    let mut f = |x| { n += x; n }
    apply_take_mut(f)
}
"#;
    let errs = compile_mir(bad_escape, PointerWidth::W64).expect_err("expected E0323");
    assert!(
        errs.iter().any(|e| e.contains("E0323")),
        "expected E0323 for escaping borrowed local closure, got: {errs:?}"
    );

    // 3. Pre-bound closure borrowing a non-Copy `String` passed to `f: Fn(...)` succeeds
    //    synchronously with zero leak, while passing it to `take f: Fn(...)` fails E0323.
    let read_str_cap = r#"
fn apply_read(f: Fn(i32) -> i32, x: i32) -> i32 { f(x) }
pub fn run() -> i32 {
    let s = String.from("abcdef")
    let f = |x| s.len().to_i32() + x
    apply_read(f, 4i32) + s.len().to_i32()
}
"#;
    let rmir = compile_mir(read_str_cap, PointerWidth::W64)
        .unwrap_or_else(|e| panic!("read_str_cap failed:\n{}", e.join("\n")));
    let mut rvm = Vm::new(&rmir);
    assert_eq!(rvm.call_by_name("run", vec![]).expect("vm read_str_cap"), Value::I32(16));
    assert_eq!(rvm.alloc_count, rvm.free_count, "read_str_cap VM leak");

    let bad_str_escape = r#"
fn apply_take(take f: Fn(i32) -> i32, x: i32) -> i32 { f(x) }
pub fn run() -> i32 {
    let s = String.from("abcdef")
    let f = |x| s.len().to_i32() + x
    apply_take(f, 4i32)
}
"#;
    let errs3 = compile_mir(bad_str_escape, PointerWidth::W64).expect_err("expected E0323 for non-Copy escape");
    assert!(
        errs3.iter().any(|e| e.contains("E0323")),
        "expected E0323 for escaping non-Copy borrowed closure, got: {errs3:?}"
    );
}
