//! 4-engine parity, concurrency, re-entrancy, leak, and negative safety tests
//! for `@once const` thread-safe lazy once-initialized module storage.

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

const ONCE_CORE_SRC: &str = r#"
@copy
struct Pair {
    a: i32,
    b: i32,
}

struct Config {
    label: String,
    nums: Vec<i32>,
}

fn compute_answer() -> i32 {
    let mut s = 0i32
    let mut i = 1i32
    while i <= 6i32 {
        s += i * 2i32
        i += 1i32
    }
    s
}

fn make_config() -> Config {
    let mut v: Vec<i32> = Vec.new()
    v.push(10i32)
    v.push(20i32)
    v.push(30i32)
    Config { label: String.from("slime"), nums: v }
}

@once
const BASE: i32 = compute_answer()

@once
const DERIVED: i32 = BASE + 8i32

@once
const PAIR: Pair = Pair { a: 7i32, b: 13i32 }

@once
const TABLE: [i32; 4] = [3i32, 5i32, 7i32, 11i32]

@once
const GREETING: String = String.from("hello-once")

@once
const CFG: Config = make_config()

fn read_str_len(s: str) -> i32 {
    s.len().to_i32()
}

pub fn run_once() -> i32 {
    let r1 = BASE + BASE
    let r2 = DERIVED
    let r3 = PAIR.a + PAIR.b
    let r4 = TABLE[0usize] + TABLE[3usize]
    let r5 = GREETING.len().to_i32() + read_str_len(GREETING.as_str())
    let r6 = CFG.label.len().to_i32() + CFG.nums[0usize] + CFG.nums[2usize]
    let g2 = GREETING.clone()
    let r7 = g2.len().to_i32()
    r1 + r2 + r3 + r4 + r5 + r6 + r7
}
"#;

const ONCE_CONC_SRC: &str = r#"
fn compute_seed() -> i32 {
    let mut acc = 0i32
    let mut i = 0i32
    while i < 1000i32 {
        acc += (i % 7i32) + 1i32
        i += 1i32
    }
    acc
}

@once
const SHARED_SEED: i32 = compute_seed()

pub fn run_conc_once() -> i32 {
    let total = AtomicU64.new(0u64)
    tasks {
        spawn {
            let _ = total.fetch_add(SHARED_SEED.to_u64())
        }
        spawn {
            let _ = total.fetch_add(SHARED_SEED.to_u64())
        }
        spawn {
            let _ = total.fetch_add(SHARED_SEED.to_u64())
        }
        spawn {
            let _ = total.fetch_add(SHARED_SEED.to_u64())
        }
    }
    total.load().to_i32()
}
"#;

const ONCE_CYCLE_SRC: &str = r#"
fn helper_a() -> i32 {
    CYCLE_A + 1i32
}

@once
const CYCLE_A: i32 = helper_a()

pub fn run_cycle() -> i32 {
    CYCLE_A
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
    let mut mir = lower_to_mir_with_profile("helium2_once", &hir, &checked, BuildProfile::Dev)
        .map_err(|ds| ds.into_iter().map(|d| format!("[{:?}] {}", d.code, d.message)).collect::<Vec<_>>())?;
    verify_mir(&mut mir)
        .map_err(|ds| ds.into_iter().map(|d| format!("[{:?}] {}", d.code, d.message)).collect::<Vec<_>>())?;
    Ok(mir)
}

#[test]
fn once_const_four_engine_parity() {
    let mir64 = compile_mir(ONCE_CORE_SRC, PointerWidth::W64)
        .unwrap_or_else(|e| panic!("W64 compile errors:\n{}", e.join("\n")));
    let mir32 = compile_mir(ONCE_CORE_SRC, PointerWidth::W32)
        .unwrap_or_else(|e| panic!("W32 compile errors:\n{}", e.join("\n")));

    // BASE = 42, r1 = 84, r2 = 50, r3 = 20, r4 = 14, r5 = 20, r6 = 45, r7 = 10
    let expected = 84 + 50 + 20 + 14 + 20 + 45 + 10;

    // 1. VM (called twice to confirm idempotent reuse)
    let mut vm = Vm::new(&mir64);
    assert_eq!(vm.call_by_name("run_once", vec![]).expect("vm 1"), Value::I32(expected));
    assert_eq!(vm.call_by_name("run_once", vec![]).expect("vm 2"), Value::I32(expected));

    // 2. Cranelift JIT (structural + shadow memory verification, called twice)
    let mut sess = LiveSession::new(
        mir64.clone(),
        JitOptions {
            verify_mode: VerifyMode::Structural,
            verify_memory: true,
            ..JitOptions::default()
        },
    )
    .expect("jit session");
    assert_eq!(sess.call_by_name("run_once", vec![]).expect("jit 1"), Value::I32(expected));
    assert_eq!(sess.call_by_name("run_once", vec![]).expect("jit 2"), Value::I32(expected));

    // 3. Native LLVM (-O0 ASan/UBSan + -O2)
    let dir = TempDir::new("helium2_once");
    let c_path = dir.0.join("driver.c");
    let san_c = format!(
        "{}\n#include <stdint.h>\n#include <stdio.h>\nextern int32_t run_once(void);\nint main(void){{ int32_t a = run_once(); int32_t b = run_once(); if (a != b) return 99; printf(\"%d\\n\", a); return 0; }}\n",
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
        assert!(out.status.success(), "native {opt:?} failed:\n{}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), expected.to_string(), "Native {opt:?} mismatch");
    }

    // 4. Freestanding Wasm32 executed via Node
    let w_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O2,
        wasm_exports: vec!["run_once".into()],
        ..CodegenOptions::default()
    };
    let w_em = emit_module(&mir32, &w_opts).expect("emit wasm32 IR");
    let wasm_path = dir.0.join("mod.wasm");
    compile_wasm(&w_em.llvm_ir, &wasm_path, &w_opts).expect("compile wasm32");
    let mjs_path = dir.0.join("check.mjs");
    let mjs = format!(
        "import fs from 'node:fs';\nconst bytes = fs.readFileSync({:?});\nconst {{ instance }} = await WebAssembly.instantiate(bytes, {{ env: {{ __slime_trap(c) {{ throw new Error('trap:' + c); }} }} }});\nconst a = instance.exports.run_once();\nconst b = instance.exports.run_once();\nif (a !== b) throw new Error('mismatch ' + a + ' vs ' + b);\nconsole.log(a);\n",
        wasm_path
    );
    fs::write(&mjs_path, mjs).expect("write check.mjs");
    let node_out = Command::new("node").arg(&mjs_path).output().expect("run node");
    assert!(node_out.status.success(), "node failed:\n{}", String::from_utf8_lossy(&node_out.stderr));
    assert_eq!(String::from_utf8_lossy(&node_out.stdout).trim(), expected.to_string(), "Wasm32 mismatch");
}

#[test]
fn once_const_concurrent_init_and_reentrancy_trap() {
    let mir = compile_mir(ONCE_CONC_SRC, PointerWidth::W64)
        .unwrap_or_else(|e| panic!("conc compile errors:\n{}", e.join("\n")));
    let seed: i32 = (0..1000).map(|i| (i % 7) + 1).sum();
    let expected = seed * 4;

    let mut vm = Vm::new(&mir);
    assert_eq!(vm.call_by_name("run_conc_once", vec![]).expect("vm conc"), Value::I32(expected));

    let mut sess = LiveSession::new(mir.clone(), JitOptions::default()).expect("jit session");
    assert_eq!(sess.call_by_name("run_conc_once", vec![]).expect("jit conc"), Value::I32(expected));

    let dir = TempDir::new("helium2_once_conc");
    let opts = CodegenOptions { target: Target::Native, opt_level: OptLevel::O2, ..CodegenOptions::default() };
    let emitted = emit_module(&mir, &opts).expect("emit conc native");
    let exe = dir.0.join("conc");
    let harness = "#include <stdint.h>\n#include <stdio.h>\nextern int32_t run_conc_once(void);\nint main(void){ printf(\"%d\\n\", run_conc_once()); return 0; }\n";
    slime_llvm::driver::compile_native(&emitted.llvm_ir, &exe, &opts, Some(harness))
        .expect("compile_native conc");
    let out = Command::new(&exe).output().expect("run conc");
    assert!(out.status.success(), "conc native failed:\n{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), expected.to_string());

    // Cyclic `@once const` must trap cleanly (no deadlock!) across VM, Cranelift, and Wasm32.
    let cyc = compile_mir(ONCE_CYCLE_SRC, PointerWidth::W64)
        .unwrap_or_else(|e| panic!("cycle compile errors:\n{}", e.join("\n")));
    let mut vm_c = Vm::new(&cyc);
    match vm_c.call_by_name("run_cycle", vec![]) {
        Err(slime_vm::VmError::Trap { code: TrapCode::Panic, .. }) => {}
        other => panic!("expected VM Panic trap on cycle, got {other:?}"),
    }
    let mut jit_c = LiveSession::new(cyc.clone(), JitOptions::default()).expect("jit cycle");
    assert!(jit_c.call_by_name("run_cycle", vec![]).is_err(), "expected JIT trap on cycle");
    let cyc32 = compile_mir(ONCE_CYCLE_SRC, PointerWidth::W32).expect("cycle w32");
    let w_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O2,
        trap_mode: slime_llvm::TrapMode::TrapCode,
        wasm_exports: vec!["run_cycle".into()],
        ..CodegenOptions::default()
    };
    let w_em = emit_module(&cyc32, &w_opts).expect("emit cycle wasm");
    let wp = dir.0.join("cycle.wasm");
    compile_wasm(&w_em.llvm_ir, &wp, &w_opts).expect("compile cycle wasm");
    let mjs = dir.0.join("cycle.mjs");
    fs::write(
        &mjs,
        format!(
            "import fs from 'node:fs';\nconst bytes = fs.readFileSync({:?});\nconst {{ instance }} = await WebAssembly.instantiate(bytes, {{}});\ntry {{ instance.exports.run_cycle(); process.exit(1); }} catch (e) {{ if (!String(e).includes('unreachable')) throw e; }}\nconst code = new Int32Array(instance.exports.memory.buffer, instance.exports.__slime_trap_code.value, 1)[0];\nif (code !== 5) {{ console.error('wrong trap code', code); process.exit(2); }}\n",
            wp
        ),
    )
    .expect("write cycle.mjs");
    let nout = Command::new("node").arg(&mjs).output().expect("node cycle");
    assert!(nout.status.success(), "wasm cycle trap failed:\n{}", String::from_utf8_lossy(&nout.stderr));
}

#[test]
fn once_const_local_item_and_conc_string_and_no_alloc() {
    // 1. Block-local `@once const` inside a function body (matches Rust's `static EMPTY: OnceLock<T>`).
    let local_src = r#"
pub fn get_eof_len() -> i32 {
    @once
    const EMPTY: String = String.from("eof-token")
    EMPTY.len().to_i32()
}
"#;
    let lmir = compile_mir(local_src, PointerWidth::W64)
        .unwrap_or_else(|e| panic!("local @once errors:\n{}", e.join("\n")));
    let mut lvm = Vm::new(&lmir);
    assert_eq!(lvm.call_by_name("get_eof_len", vec![]).expect("vm local 1"), Value::I32(9));
    assert_eq!(lvm.call_by_name("get_eof_len", vec![]).expect("vm local 2"), Value::I32(9));
    let mut ljit = LiveSession::new(lmir.clone(), JitOptions::default()).expect("jit local");
    assert_eq!(ljit.call_by_name("get_eof_len", vec![]).expect("jit local"), Value::I32(9));

    // 2. VM, Cranelift JIT (structural + shadow), and Native LLVM: `@once const` non-Copy `String`
    //    AND nested `Vec<String>` bytes read across spawned worker threads + `global_dtors` teardown!
    let conc_str_src = r#"
@once
const BANNER: String = String.from("slime-once-banner")
@once
const WORDS: Vec<String> = [String.from("ab"), String.from("cde")]

pub fn run_conc_str() -> i32 {
    let total = AtomicU64.new(0u64)
    tasks {
        spawn { let _ = total.fetch_add(BANNER.as_bytes()[0usize].to_u64() + WORDS[0usize].as_bytes()[1usize].to_u64()) }
        spawn { let _ = total.fetch_add(BANNER.as_bytes()[6usize].to_u64() + WORDS[1usize].as_bytes()[2usize].to_u64()) }
        spawn { let _ = total.fetch_add(BANNER.len().to_u64() + WORDS[0usize].len().to_u64()) }
        spawn { let _ = total.fetch_add(BANNER.as_bytes()[16usize].to_u64() + WORDS[1usize].as_bytes()[0usize].to_u64()) }
    }
    total.load().to_i32() + BANNER.as_bytes()[0usize].to_i32() + WORDS[1usize].as_bytes()[1usize].to_i32()
}
"#;
    // ('s'=115 + 'b'=98) + ('o'=111 + 'e'=101) + (17 + 2) + ('r'=114 + 'c'=99) + 's'=115 + 'd'=100 = 872
    let smir = compile_mir(conc_str_src, PointerWidth::W64)
        .unwrap_or_else(|e| panic!("conc str errors:\n{}", e.join("\n")));
    let mut svm = Vm::new(&smir);
    assert_eq!(svm.call_by_name("run_conc_str", vec![]).expect("vm conc str"), Value::I32(872));
    let mut sjit = LiveSession::new(
        smir.clone(),
        JitOptions {
            verify_mode: VerifyMode::Structural,
            verify_memory: true,
            ..JitOptions::default()
        },
    )
    .expect("jit conc str session");
    assert_eq!(sjit.call_by_name("run_conc_str", vec![]).expect("jit conc str"), Value::I32(872));
    assert_eq!(sjit.call_by_name("run_conc_str", vec![]).expect("jit conc str 2"), Value::I32(872));
    let dir = TempDir::new("helium2_once_conc_str");
    let opts = CodegenOptions { target: Target::Native, opt_level: OptLevel::O2, ..CodegenOptions::default() };
    let em = emit_module(&smir, &opts).expect("emit conc str native");
    let exe = dir.0.join("conc_str");
    let harness = "#include <stdint.h>\n#include <stdio.h>\nextern int32_t run_conc_str(void);\nint main(void){ printf(\"%d\\n\", run_conc_str()); return 0; }\n";
    slime_llvm::driver::compile_native(&em.llvm_ir, &exe, &opts, Some(harness))
        .expect("compile_native conc_str");
    let out = Command::new(&exe).output().expect("run conc_str");
    assert!(out.status.success(), "conc_str failed:\n{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "872");

    // 3. `@no_alloc` function reading `@once const` must be rejected with `E_ALLOC_IN_NO_ALLOC`.
    let no_alloc_src = r#"
@once
const X: i32 = 1i32 + 2i32
@no_alloc
pub fn restricted() -> i32 { X }
"#;
    let errs = compile_mir(no_alloc_src, PointerWidth::W64)
        .expect_err("expected E_ALLOC_IN_NO_ALLOC for reading @once const inside @no_alloc");
    assert!(
        errs.iter().any(|e| e.contains("E_ALLOC_IN_NO_ALLOC")),
        "expected E_ALLOC_IN_NO_ALLOC, got: {errs:?}"
    );
}

#[test]
fn once_const_negative_safety_checks() {
    let cases = [
        ("@once\npub fn bad() -> i32 { 1i32 }\n", "E0200"),
        ("@once\nconst BAD_STR: str = \"hi\"\npub fn f() -> usize { BAD_STR.len() }\n", "E0330"),
        ("@once\nconst BAD_SEC: Secret<i32> = Secret.new(1i32)\npub fn f() -> i32 { 0i32 }\n", "E0330"),
        ("@once\nconst BAD_ATOM: AtomicU64 = AtomicU64.new(0u64)\npub fn f() -> i32 { 0i32 }\n", "E0330"),
        ("@linear\nstruct Tok { v: i32 }\n@once\nconst BAD_LIN: Tok = Tok { v: 1i32 }\npub fn f() -> i32 { 0i32 }\n", "E0330"),
        ("@once\nconst PAT: i32 = 1i32 + 2i32\npub fn f(x: i32) -> i32 { match x { PAT => 1i32, _ => 0i32 } }\n", "E0301"),
        ("fn take_s(take s: String) -> usize { s.len() }\n@once\nconst S: String = String.from(\"hi\")\npub fn f() -> usize { take_s(S) }\n", "E0301"),
        ("fn mut_s(mut s: String) -> usize { s.len() }\n@once\nconst S: String = String.from(\"hi\")\npub fn f() -> usize { mut_s(mut S) }\n", "E0301"),
        ("@gpu(compute)\npub fn k() { let _ = BASE }\n@once\nconst BASE: i32 = 1i32 + 2i32\n", "E0510"),
        ("@once\nconst BAD_NO_INIT: i32\n", "E0101"),
        ("capability MyCap { fn get() -> i32 }\n@once\nconst BAD_CAP: i32 = MyCap.get()\npub fn f() -> i32 { BAD_CAP }\n", "E0"),
    ];
    for (src, code) in cases {
        let errs = compile_mir(src, PointerWidth::W64)
            .expect_err(&format!("expected {code} for:\n{src}"));
        assert!(
            errs.iter().any(|e| e.contains(code)),
            "expected {code} for:\n{src}\ngot: {errs:?}"
        );
    }
}
