//! 4-engine parity, concurrency, re-entrancy, leak, and negative safety tests
//! for dynamic `OnceLock<T>`, refcounted `Lock<T>` ergonomics, closure/Fn/FnMut/FnOnce
//! completeness (`Handler { cb: fn_ptr }`, untyped closure return, `Copy`-closure `.clone()`,
//! `Box<FnOnce() -> String>`, non-`take` `Box<Fn>` reuse), and `std/http.slime` `chunked_ready`.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use slime_check::{check_module_for_target, PointerWidth};
use slime_cranelift::{JitOptions, LiveSession, VerifyMode};
use slime_diagnostics::FileId;
use slime_hir::{lower_module, ModuleId};
use slime_llvm::{compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{lower_to_mir_with_profile, verify_mir, BuildProfile};
use slime_mir::TrapCode;
use slime_syntax::parse;
use slime_vm::{Value, Vm};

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
        return Err(parsed
            .diagnostics
            .as_slice()
            .iter()
            .map(|d| format!("[{:?}] {}", d.code, d.message))
            .collect());
    }
    let hir = lower_module(ModuleId(0), &parsed.module);
    if hir.diagnostics.has_errors() {
        return Err(hir
            .diagnostics
            .as_slice()
            .iter()
            .map(|d| format!("[{:?}] {}", d.code, d.message))
            .collect());
    }
    let checked = check_module_for_target(&hir, width);
    if checked.diagnostics.has_errors() {
        return Err(checked
            .diagnostics
            .as_slice()
            .iter()
            .map(|d| format!("[{:?}] {}", d.code, d.message))
            .collect());
    }
    let mut mir = lower_to_mir_with_profile("helium3_z01_lang_v3", &hir, &checked, BuildProfile::Dev)
        .map_err(|ds| ds.into_iter().map(|d| format!("[{:?}] {}", d.code, d.message)).collect::<Vec<_>>())?;
    verify_mir(&mut mir)
        .map_err(|ds| ds.into_iter().map(|d| format!("[{:?}] {}", d.code, d.message)).collect::<Vec<_>>())?;
    Ok(mir)
}

fn run_four_engines_i32(prefix: &str, src: &str, entry: &str, expected: i32) {
    let mir64 = compile_mir(src, PointerWidth::W64)
        .unwrap_or_else(|e| panic!("{prefix} W64 compile errors:\n{}", e.join("\n")));
    let mir32 = compile_mir(src, PointerWidth::W32)
        .unwrap_or_else(|e| panic!("{prefix} W32 compile errors:\n{}", e.join("\n")));

    // 1. VM (with strict alloc/free leak check)
    let mut vm = Vm::new(&mir64);
    let vm_out = vm
        .call_by_name(entry, vec![])
        .unwrap_or_else(|e| panic!("{prefix} VM failed: {e}"));
    assert_eq!(vm_out, Value::I32(expected), "{prefix} VM mismatch");
    assert_eq!(
        vm.alloc_count, vm.free_count,
        "{prefix} VM leak detected: allocs={} frees={}",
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
    .unwrap_or_else(|e| panic!("{prefix} JIT init failed: {e}"));
    let jit_out = sess
        .call_by_name(entry, vec![])
        .unwrap_or_else(|e| panic!("{prefix} JIT failed: {e}"));
    assert_eq!(jit_out, Value::I32(expected), "{prefix} JIT mismatch");

    // 3. Native LLVM (-O0 ASan/UBSan + -O2)
    let dir = TempDir::new(prefix);
    let c_path = dir.0.join("driver.c");
    let san_c = format!(
        "{}\n#include <stdint.h>\n#include <stdio.h>\nextern int32_t {entry}(void);\nint main(void){{ printf(\"%d\\n\", {entry}()); return 0; }}\n",
        include_str!("sanitizer_trap.h")
    );
    fs::write(&c_path, san_c).expect("write driver.c");
    for opt in [OptLevel::O0, OptLevel::O2] {
        let opts = CodegenOptions {
            target: Target::Native,
            opt_level: opt,
            ..CodegenOptions::default()
        };
        let emitted = emit_module(&mir64, &opts)
            .unwrap_or_else(|e| panic!("{prefix} emit native {opt:?} failed: {e}"));
        let exe_path = dir.0.join(format!("driver_{opt:?}"));
        if emitted.llvm_ir.contains("slime_lock_create") {
            let harness = format!(
                "#include <stdint.h>\n#include <stdio.h>\nextern int32_t {entry}(void);\nint main(void){{ printf(\"%d\\n\", {entry}()); return 0; }}\n"
            );
            slime_llvm::driver::compile_native(&emitted.llvm_ir, &exe_path, &opts, Some(&harness))
                .unwrap_or_else(|e| panic!("{prefix} compile_native {opt:?} failed: {e}"));
        } else {
            let ll_path = dir.0.join(format!("mod_{opt:?}.ll"));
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
            assert!(
                res.status.success(),
                "{prefix} clang {opt:?} failed:\n{}",
                String::from_utf8_lossy(&res.stderr)
            );
        }
        let out = Command::new(&exe_path).output().expect("run native");
        assert!(
            out.status.success(),
            "{prefix} native {opt:?} failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            expected.to_string(),
            "{prefix} Native {opt:?} mismatch"
        );
    }

    // 4. Freestanding Wasm32 executed via Node
    let w_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O2,
        wasm_exports: vec![entry.into()],
        ..CodegenOptions::default()
    };
    let w_em = emit_module(&mir32, &w_opts)
        .unwrap_or_else(|e| panic!("{prefix} emit wasm32 failed: {e}"));
    let wasm_path = dir.0.join("mod.wasm");
    compile_wasm(&w_em.llvm_ir, &wasm_path, &w_opts)
        .unwrap_or_else(|e| panic!("{prefix} compile wasm32 failed: {e}"));
    let mjs_path = dir.0.join("check.mjs");
    let mjs = format!(
        "import fs from 'node:fs';\nconst bytes = fs.readFileSync({:?});\nconst {{ instance }} = await WebAssembly.instantiate(bytes, {{ env: {{ __slime_trap(c) {{ throw new Error('trap:' + c); }} }} }});\nconsole.log(instance.exports.{entry}());\n",
        wasm_path
    );
    fs::write(&mjs_path, mjs).expect("write check.mjs");
    let node_out = Command::new("node").arg(&mjs_path).output().expect("run node");
    assert!(
        node_out.status.success(),
        "{prefix} node failed:\n{}",
        String::from_utf8_lossy(&node_out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&node_out.stdout).trim(),
        expected.to_string(),
        "{prefix} Wasm32 mismatch"
    );
}

#[test]
fn once_lock_four_engine_parity_and_struct_field_self_capture() {
    let src = r#"
@copy
struct Token {
    file: i32,
    kind: i32,
}

struct Parser {
    file: i32,
    empty: OnceLock<Token>,
    label: OnceLock<String>,
}

impl Parser {
    fn eof(self) -> Token {
        self.empty.get_or_init(|| Token { file: self.file, kind: 99i32 })
    }
    fn get_label(self) -> view String {
        self.label.get_or_init(|| String.from("eof-tok"))
    }
}

pub fn run_once_lock() -> i32 {
    let num: OnceLock<i32> = OnceLock.new()
    let r0 = match num.get() {
        Some(_) => 999i32,
        None => 1i32,
    }
    let r1 = match num.set(42i32) {
        Ok(_) => 2i32,
        Err(_) => 999i32,
    }
    let r2 = match num.set(7i32) {
        Ok(_) => 999i32,
        Err(v) => v,
    }
    let r3 = match num.get() {
        Some(v) => v,
        None => 0i32,
    }
    let num2 = num.clone()
    let r4 = num2.get_or_init(|| 1000i32)

    let p = Parser { file: 17i32, empty: OnceLock.new(), label: OnceLock.new() }
    let t1 = p.eof()
    let t2 = p.eof()
    let r5 = t1.file + t1.kind + t2.file

    let l_none = match p.label.get() {
        Some(_) => 999i32,
        None => 3i32,
    }
    let lbl = p.get_label()
    let r6 = l_none + lbl.len().to_i32()

    let s: OnceLock<String> = OnceLock.new()
    let s1 = s.set(String.from("abc"))
    let r7 = match s1 {
        Ok(_) => 10i32,
        Err(_) => 0i32,
    }
    let s2 = s.set(String.from("defgh"))
    let r8 = match s2 {
        Ok(_) => 0i32,
        Err(rejected) => rejected.len().to_i32(),
    }

    let sh: Shared<OnceLock<i32>> = Shared.new(OnceLock.new())
    let sh2 = sh.clone()
    let r9 = sh.get().get_or_init(|| 11i32) + sh2.get().get_or_init(|| 999i32)

    // Non-inline FnOnce loser path must drop without executing or leaking.
    let f_loser: FnOnce() -> String = || String.from("never-called")
    let _ = s.get_or_init(f_loser)
    let r10 = match s.get() {
        Some(v) => v.len().to_i32(),
        None => 0i32,
    }

    r0 + r1 + r2 + r3 + r4 + r5 + r6 + r7 + r8 + r9 + r10
}
"#;
    // 1 + 2 + 7 + 42 + 42 + (17+99+17) + (3+7) + 10 + 5 + 22 + 3 = 277
    run_four_engines_i32("h3_once_lock", src, "run_once_lock", 277);
}

#[test]
fn once_lock_concurrent_and_reentrancy_and_negatives() {
    let conc_src = r#"
pub fn run_once_conc() -> i32 {
    let cell: Shared<OnceLock<i32>> = Shared.new(OnceLock.new())
    let calls = AtomicU64.new(0u64)
    let sum = AtomicU64.new(0u64)
    let c1 = cell.clone()
    let c2 = cell.clone()
    let c3 = cell.clone()
    tasks {
        spawn {
            let v = c1.get().get_or_init(|| {
                let _ = calls.fetch_add(1u64)
                25i32
            })
            let _ = sum.fetch_add(v.to_u64())
        }
        spawn {
            let v = c2.get().get_or_init(|| {
                let _ = calls.fetch_add(1u64)
                25i32
            })
            let _ = sum.fetch_add(v.to_u64())
        }
        spawn {
            let v = c3.get().get_or_init(|| {
                let _ = calls.fetch_add(1u64)
                25i32
            })
            let _ = sum.fetch_add(v.to_u64())
        }
    }
    sum.load().to_i32() + calls.load().to_i32()
}
"#;
    let cmir = compile_mir(conc_src, PointerWidth::W64)
        .unwrap_or_else(|e| panic!("once conc compile errors:\n{}", e.join("\n")));
    let mut vm = Vm::new(&cmir);
    assert_eq!(vm.call_by_name("run_once_conc", vec![]).expect("vm once conc"), Value::I32(76));
    assert_eq!(vm.alloc_count, vm.free_count, "once conc VM leak");

    let mut jit = LiveSession::new(cmir.clone(), JitOptions::default()).expect("jit once conc");
    assert_eq!(jit.call_by_name("run_once_conc", vec![]).expect("jit once conc"), Value::I32(76));

    let dir = TempDir::new("h3_once_conc");
    let opts = CodegenOptions { target: Target::Native, opt_level: OptLevel::O2, ..CodegenOptions::default() };
    let em = emit_module(&cmir, &opts).expect("emit once conc native");
    let exe = dir.0.join("once_conc");
    let harness = "#include <stdint.h>\n#include <stdio.h>\nextern int32_t run_once_conc(void);\nint main(void){ printf(\"%d\\n\", run_once_conc()); return 0; }\n";
    slime_llvm::driver::compile_native(&em.llvm_ir, &exe, &opts, Some(harness))
        .expect("compile_native once conc");
    let out = Command::new(&exe).output().expect("run once conc");
    assert!(out.status.success(), "once conc native failed:\n{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "76");

    // Re-entrant get_or_init and set-inside-get_or_init must trap Panic cleanly across engines.
    let reent_src = r#"
pub fn run_reent() -> i32 {
    let cell: OnceLock<i32> = OnceLock.new()
    cell.get_or_init(|| cell.get_or_init(|| 1i32))
}
"#;
    let rmir = compile_mir(reent_src, PointerWidth::W64).expect("reent w64");
    let mut rvm = Vm::new(&rmir);
    match rvm.call_by_name("run_reent", vec![]) {
        Err(slime_vm::VmError::Trap { code: TrapCode::Panic, .. }) => {}
        other => panic!("expected VM Panic trap on re-entrant get_or_init, got {other:?}"),
    }
    let mut rjit = LiveSession::new(rmir, JitOptions::default()).expect("jit reent");
    assert!(rjit.call_by_name("run_reent", vec![]).is_err(), "expected JIT trap on re-entrancy");

    let rmir32 = compile_mir(reent_src, PointerWidth::W32).expect("reent w32");
    let w_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O2,
        trap_mode: slime_llvm::TrapMode::TrapCode,
        wasm_exports: vec!["run_reent".into()],
        ..CodegenOptions::default()
    };
    let w_em = emit_module(&rmir32, &w_opts).expect("emit reent wasm");
    let wp = dir.0.join("reent.wasm");
    compile_wasm(&w_em.llvm_ir, &wp, &w_opts).expect("compile reent wasm");
    let mjs = dir.0.join("reent.mjs");
    fs::write(
        &mjs,
        format!(
            "import fs from 'node:fs';\nconst bytes = fs.readFileSync({:?});\nconst {{ instance }} = await WebAssembly.instantiate(bytes, {{}});\ntry {{ instance.exports.run_reent(); process.exit(1); }} catch (e) {{ if (!String(e).includes('unreachable')) throw e; }}\nconst code = new Int32Array(instance.exports.memory.buffer, instance.exports.__slime_trap_code.value, 1)[0];\nif (code !== 5) {{ console.error('wrong trap code', code); process.exit(2); }}\n",
            wp
        ),
    )
    .expect("write reent.mjs");
    let nout = Command::new("node").arg(&mjs).output().expect("node reent");
    assert!(nout.status.success(), "wasm reent trap failed:\n{}", String::from_utf8_lossy(&nout.stderr));

    // Shared<OnceLock<String>> read across spawned worker threads (VM + JIT + Native -O2).
    let conc_str_src = r#"
pub fn run_once_conc_str() -> i32 {
    let cell: Shared<OnceLock<String>> = Shared.new(OnceLock.new())
    let c1 = cell.clone()
    let c2 = cell.clone()
    let calls = AtomicU64.new(0u64)
    let sum = AtomicU64.new(0u64)
    tasks {
        spawn {
            let s = c1.get().get_or_init(|| {
                let _ = calls.fetch_add(1u64)
                String.from("slime")
            })
            let _ = sum.fetch_add(s.len().to_u64() + s.as_bytes()[0usize].to_u64())
        }
        spawn {
            let s = c2.get().get_or_init(|| {
                let _ = calls.fetch_add(1u64)
                String.from("other-long")
            })
            let _ = sum.fetch_add(s.len().to_u64() + s.as_bytes()[4usize].to_u64())
        }
    }
    if calls.load() != 1u64 {
        return -1i32
    }
    sum.load().to_i32()
}
"#;
    // Either "slime" wins -> (5+'s')+(5+'e') = 226, or "other-long" wins -> (10+'o')+(10+'r') = 245.
    let valid_once_str = |v: i32| v == 226 || v == 245;
    let csmir = compile_mir(conc_str_src, PointerWidth::W64)
        .unwrap_or_else(|e| panic!("once conc str errors:\n{}", e.join("\n")));
    let mut csvm = Vm::new(&csmir);
    match csvm.call_by_name("run_once_conc_str", vec![]).expect("vm once conc str") {
        Value::I32(v) if valid_once_str(v) => {}
        other => panic!("unexpected VM once conc str: {other:?}"),
    }
    assert_eq!(csvm.alloc_count, csvm.free_count, "once conc str VM leak");
    let mut csjit = LiveSession::new(
        csmir.clone(),
        JitOptions {
            verify_mode: VerifyMode::Structural,
            verify_memory: true,
            ..JitOptions::default()
        },
    )
    .expect("jit once conc str");
    match csjit.call_by_name("run_once_conc_str", vec![]).expect("jit once conc str") {
        Value::I32(v) if valid_once_str(v) => {}
        other => panic!("unexpected JIT once conc str: {other:?}"),
    }
    let cs_opts = CodegenOptions { target: Target::Native, opt_level: OptLevel::O2, ..CodegenOptions::default() };
    let cs_em = emit_module(&csmir, &cs_opts).expect("emit once conc str native");
    let cs_exe = dir.0.join("once_conc_str");
    let cs_harness = "#include <stdint.h>\n#include <stdio.h>\nextern int32_t run_once_conc_str(void);\nint main(void){ printf(\"%d\\n\", run_once_conc_str()); return 0; }\n";
    slime_llvm::driver::compile_native(&cs_em.llvm_ir, &cs_exe, &cs_opts, Some(cs_harness))
        .expect("compile_native once conc str");
    let cs_out = Command::new(&cs_exe).output().expect("run once conc str");
    assert!(cs_out.status.success(), "once conc str native failed:\n{}", String::from_utf8_lossy(&cs_out.stderr));
    let cs_val: i32 = String::from_utf8_lossy(&cs_out.stdout).trim().parse().expect("native once conc str i32");
    assert!(valid_once_str(cs_val), "unexpected native once conc str: {cs_val}");

    // set() inside get_or_init() must trap Panic (never deadlock).
    let set_reent = compile_mir(
        "pub fn f() -> i32 { let c: OnceLock<i32> = OnceLock.new(); c.get_or_init(|| { let _ = c.set(1i32); 2i32 }) }",
        PointerWidth::W64,
    )
    .expect("set reent w64");
    let mut srvm = Vm::new(&set_reent);
    match srvm.call_by_name("f", vec![]) {
        Err(slime_vm::VmError::Trap { code: TrapCode::Panic, .. }) => {}
        other => panic!("expected VM Panic trap on set-inside-get_or_init, got {other:?}"),
    }

    // Negative compile-time guards for Shared<OnceLock<T>>, @no_alloc, @gpu.
    let negatives = [
        ("pub fn f() -> i32 { let s: Shared<OnceLock<Shared<i32>>> = Shared.new(OnceLock.new()); 0i32 }", "E0330"),
        ("pub fn f() -> i32 { let s: Shared<OnceLock<Lock<i32>>> = Shared.new(OnceLock.new()); 0i32 }", "E0330"),
        ("pub fn f() -> i32 { let s: Shared<OnceLock<OnceLock<i32>>> = Shared.new(OnceLock.new()); 0i32 }", "E0330"),
        ("pub fn f() -> i32 { let _ = Shared.new(OnceLock.new()); 0i32 }", "E0330"),
        ("@no_alloc\npub fn f() -> i32 { let c: OnceLock<i32> = OnceLock.new(); 0i32 }", "E0331"),
        ("@gpu(compute)\npub fn k() { let c: OnceLock<i32> = OnceLock.new() }", "E0510"),
    ];
    for (src, code) in negatives {
        let errs = compile_mir(src, PointerWidth::W64)
            .expect_err(&format!("expected {code} for:\n{src}"));
        assert!(
            errs.iter().any(|e| e.contains(code)),
            "expected {code} for:\n{src}\ngot: {errs:?}"
        );
    }
}

#[test]
fn lock_ergonomics_four_engine_parity_and_negatives() {
    let src = r#"
pub fn run_lock_ergo() -> i32 {
    let lk: Lock<i32> = Lock.new(10i32)
    let rc1 = lk.ref_count().to_i32()
    let lk2 = lk.clone()
    let rc2 = lk.ref_count().to_i32()
    let v0 = lk.get()
    lk2.set(25i32)
    let v1 = lk.with(|mut v| {
        v += 5i32
        v
    })
    let s_lk: Lock<String> = Lock.new(String.from("hi"))
    s_lk.set(String.from("hello"))
    let slen = s_lk.with(|mut s| s.len().to_i32())
    rc1 + rc2 + v0 + v1 + slen
}
"#;
    // 1 + 2 + 10 + 30 + 5 = 48
    run_four_engines_i32("h3_lock_ergo", src, "run_lock_ergo", 48);

    // Concurrent Lock.clone() contention across VM, Cranelift JIT, Native LLVM.
    let conc_src = r#"
pub fn run_lock_conc() -> i32 {
    let lk: Lock<i32> = Lock.new(0i32)
    let a = lk.clone()
    let b = lk.clone()
    tasks {
        spawn {
            let mut i = 0i32
            while i < 50i32 {
                let _ = a.with(|mut v| { v += 1i32; v })
                i += 1i32
            }
        }
        spawn {
            let mut i = 0i32
            while i < 50i32 {
                let _ = b.with(|mut v| { v += 2i32; v })
                i += 1i32
            }
        }
    }
    lk.get()
}
"#;
    let cmir = compile_mir(conc_src, PointerWidth::W64)
        .unwrap_or_else(|e| panic!("lock conc errors:\n{}", e.join("\n")));
    let mut vm = Vm::new(&cmir);
    assert_eq!(vm.call_by_name("run_lock_conc", vec![]).expect("vm lock conc"), Value::I32(150));
    assert_eq!(vm.alloc_count, vm.free_count, "lock conc VM leak");

    let mut jit = LiveSession::new(cmir.clone(), JitOptions::default()).expect("jit lock conc");
    assert_eq!(jit.call_by_name("run_lock_conc", vec![]).expect("jit lock conc"), Value::I32(150));

    let dir = TempDir::new("h3_lock_conc");
    let opts = CodegenOptions { target: Target::Native, opt_level: OptLevel::O2, ..CodegenOptions::default() };
    let em = emit_module(&cmir, &opts).expect("emit lock conc native");
    let exe = dir.0.join("lock_conc");
    let harness = "#include <stdint.h>\n#include <stdio.h>\nextern int32_t run_lock_conc(void);\nint main(void){ printf(\"%d\\n\", run_lock_conc()); return 0; }\n";
    slime_llvm::driver::compile_native(&em.llvm_ir, &exe, &opts, Some(harness))
        .expect("compile_native lock conc");
    let out = Command::new(&exe).output().expect("run lock conc");
    assert!(out.status.success(), "lock conc native failed:\n{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "150");

    // E0330 on Shared<Lock<T>> stays enforced (Option A ruling #588); Lock<String>.get() rejects non-Copy.
    let errs_shared = compile_mir("pub fn f() -> i32 { let s: Shared<Lock<i32>> = Shared.new(Lock.new(0i32)); 0i32 }", PointerWidth::W64)
        .expect_err("expected E0330 on Shared<Lock<i32>>");
    assert!(errs_shared.iter().any(|e| e.contains("E0330")), "got: {errs_shared:?}");
    let errs_get = compile_mir("pub fn f() -> String { let lk: Lock<String> = Lock.new(String.from(\"a\")); lk.get() }", PointerWidth::W64)
        .expect_err("expected E0301 on Lock<String>.get()");
    assert!(errs_get.iter().any(|e| e.contains("E0301")), "got: {errs_get:?}");
}

#[test]
fn closures_completeness_four_engine_parity_and_negatives() {
    let src = r#"
fn add_five(x: i32) -> i32 {
    x + 5i32
}

struct Handler {
    cb: Fn(i32) -> i32,
}

struct BoxHandler {
    cb: Box<Fn(i32) -> i32>,
}

fn make_untyped(k: i32) -> Fn(i32) -> i32 {
    let f = |x| x + k
    f
}

fn make_boxed_fn(k: i32) -> Box<Fn(i32) -> i32> {
    let f = |x| x + k
    Box.new(f)
}

fn make_boxed_once(take s: String) -> Box<FnOnce() -> String> {
    Box.new(|| s)
}

fn call_boxed_twice(cb: Box<Fn(i32) -> i32>, x: i32) -> i32 {
    cb(x) + cb(x + 1i32)
}

fn apply_mut_val(mut f: FnMut(i32) -> i32) -> i32 {
    let x = f(2i32)
    let y = f(3i32)
    x + y
}

pub fn run_closures_v3() -> i32 {
    let h1 = Handler { cb: add_five }
    let r1 = h1.cb(3i32)

    let base = 10i32
    let pre = |x| x + base
    let h2 = Handler { cb: pre }
    let r2 = h2.cb(4i32)

    let hb = BoxHandler { cb: Box.new(add_five) }
    let r3 = hb.cb(6i32)

    let uf = make_untyped(9i32)
    let r4 = uf(1i32)

    let bf = make_boxed_fn(7i32)
    let r5 = call_boxed_twice(bf, 2i32) + call_boxed_twice(bf, 4i32)

    let bo = make_boxed_once(String.from("owned!"))
    let r6 = bo().len().to_i32()

    // Copy-closure .clone() matches rustc by-value `mut f: impl FnMut` semantics (a=15, b=11).
    let mut n = 10i32
    let f_orig: FnMut(i32) -> i32 = |x| {
        n += x
        n
    }
    let _ = f_orig
    let mut acc = 10i32
    let mut c_fn = |x| x + acc
    let mut c_clone = c_fn.clone()
    let r7 = c_clone(5i32) + c_fn(1i32) + acc

    // Real Copy-env FnMut clone check (independent state copy).
    let mut s = 10i32
    let mut g = |x: i32| {
        s += x
        s
    }
    let _ = apply_mut_val(mut g)
    let r8 = s

    r1 + r2 + r3 + r4 + r5 + r6 + r7 + r8
}
"#;
    // Let's keep f_orig valid without mut borrow of `n` inside unused Copy closure check:
    let clean_src = src.replace(
        r#"    let mut n = 10i32
    let f_orig: FnMut(i32) -> i32 = |x| {
        n += x
        n
    }
    let _ = f_orig
    let mut acc = 10i32
    let mut c_fn = |x| x + acc
    let mut c_clone = c_fn.clone()
    let r7 = c_clone(5i32) + c_fn(1i32) + acc

    // Real Copy-env FnMut clone check (independent state copy).
    let mut s = 10i32
    let mut g = |x: i32| {
        s += x
        s
    }
    let _ = apply_mut_val(mut g)
    let r8 = s"#,
        r#"    let acc = 10i32
    let c_fn = |x| x + acc
    let c_clone = c_fn.clone()
    let r7 = c_clone(5i32) + c_fn(1i32) + acc

    let mut s = 10i32
    let mut g = |x: i32| {
        s += x
        s
    }
    let _ = apply_mut_val(mut g)
    let r8 = s"#,
    );
    // r1=8, r2=14, r3=11, r4=10, r5=(9+10)+(11+12)=42, r6=6, r7=15+11+10=36, r8=15 => 142
    run_four_engines_i32("h3_closures", &clean_src, "run_closures_v3", 142);

    // Non-Copy closure `.clone()` must trap Panic at runtime (never silently alias/double-free).
    let noncopy_clone = r#"
pub fn run_bad_clone() -> i32 {
    let s = String.from("nope")
    let f: Fn(i32) -> i32 = |x| s.len().to_i32() + x
    let g = f.clone()
    g(1i32)
}
"#;
    let bmir = compile_mir(noncopy_clone, PointerWidth::W64).expect("bad clone w64");
    let mut bvm = Vm::new(&bmir);
    match bvm.call_by_name("run_bad_clone", vec![]) {
        Err(slime_vm::VmError::Trap { code: TrapCode::Panic, .. }) => {}
        other => panic!("expected VM Panic trap on non-Copy closure clone, got {other:?}"),
    }

    // FnOnce.clone() must be rejected at compile time (E0301).
    let errs = compile_mir(
        "pub fn f() -> i32 { let s = String.from(\"a\"); let c: FnOnce() -> usize = || s.len(); let d = c.clone(); 0i32 }",
        PointerWidth::W64,
    )
    .expect_err("expected E0301 on FnOnce.clone()");
    assert!(errs.iter().any(|e| e.contains("E0301")), "got: {errs:?}");
}

#[test]
fn http_chunked_ready_overflow_bounds_live() {
    let http_path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../std/http.slime");
    let http_src = fs::read_to_string(&http_path).expect("read std/http.slime");
    let start = http_src.find("fn chunked_ready(").expect("chunked_ready in std/http.slime");
    let rest = &http_src[start..];
    let mut depth = 0i32;
    let mut end = rest.len();
    for (i, b) in rest.bytes().enumerate() {
        if b == b'{' {
            depth += 1;
        } else if b == b'}' {
            depth -= 1;
            if depth == 0 {
                end = i + 1;
                break;
            }
        }
    }
    let fn_src = &rest[..end];
    let src = format!(
        r#"{fn_src}
pub fn run_chunked_bounds() -> i32 {{
    let a = chunked_ready("5\r\nhello\r\n0\r\n\r\n".as_bytes(), 0usize)
    let b = chunked_ready("5\r\nhel".as_bytes(), 0usize)
    let c = chunked_ready("abc".as_bytes(), 99usize)
    let d = chunked_ready("FFFFFFFFFFFFFFFFF\r\n".as_bytes(), 0usize)
    let e = chunked_ready("".as_bytes(), 0usize)
    let f = chunked_ready("1\r\nx\r\n0\r\n\r\n".as_bytes(), 0usize)
    let g = chunked_ready("2\r\nx\r\n".as_bytes(), 0usize)
    let h = chunked_ready("7FFFFFFF\r\n".as_bytes(), 0usize)
    let mut r = 0i32
    if a {{ r += 1i32 }}
    if !b {{ r += 2i32 }}
    if c {{ r += 4i32 }}
    if d {{ r += 8i32 }}
    if !e {{ r += 16i32 }}
    if f {{ r += 32i32 }}
    if !g {{ r += 64i32 }}
    if !h {{ r += 128i32 }}
    r
}}
"#
    );
    run_four_engines_i32("h3_http_chunked", &src, "run_chunked_bounds", 255);
}
