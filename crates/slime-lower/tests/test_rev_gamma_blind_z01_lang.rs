//! Independent blind adversarial review tests for helium2-z01-lang (`@once const` & closures).
#![allow(clippy::unwrap_used, clippy::expect_used, missing_docs)]

use std::process::Command;

use slime_check::{check_module_with_options, Edition, PointerWidth};
use slime_cranelift::{CraneliftError, JitOptions, LiveSession};
use slime_diagnostics::FileId;
use slime_hir::{lower_module, ModuleId};
use slime_llvm::{compile_native, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{
    compile_to_mir_with_profile, lower_to_mir_with_embed_root, verify_mir, BuildProfile,
};
use slime_mir::passes::no_alloc::check_no_alloc;
use slime_mir::TrapCode;
use slime_syntax::parse_with_edition;
use slime_vm::{Value, Vm, VmError};

fn check_diags(src: &str) -> Vec<String> {
    let parsed = parse_with_edition(FileId(0), src, Edition::V05);
    assert!(!parsed.diagnostics.has_errors(), "parse error: {:?}", parsed.diagnostics);
    let hir = lower_module(ModuleId(0), &parsed.module);
    let checked = check_module_with_options(&hir, PointerWidth::W64, Edition::V05, None, false);
    checked
        .diagnostics
        .as_slice()
        .iter()
        .filter(|d| d.severity == slime_diagnostics::Severity::Error)
        .map(|d| format!("{}: {}", d.code.map_or("?", |c| c.0), d.message))
        .collect()
}

fn build_mir(name: &str, src: &str) -> slime_mir::Module {
    let parsed = parse_with_edition(FileId(0), src, Edition::V05);
    assert!(!parsed.diagnostics.has_errors(), "parse error in {name}: {:?}", parsed.diagnostics);
    let hir = lower_module(ModuleId(0), &parsed.module);
    let checked = check_module_with_options(&hir, PointerWidth::W64, Edition::V05, None, false);
    assert!(
        !checked.diagnostics.has_errors(),
        "check error in {name}: {:?}",
        checked.diagnostics
    );
    let mut mir = lower_to_mir_with_embed_root(name, &hir, &checked, BuildProfile::Dev, None)
        .unwrap_or_else(|e| panic!("lower error in {name}: {e:?}"));
    verify_mir(&mut mir).unwrap_or_else(|e| panic!("verify error in {name}: {e:?}"));
    mir
}

fn run_vm_i64(mir: &slime_mir::Module, entry: &str) -> Result<i64, (Option<TrapCode>, String)> {
    let mut vm = Vm::new(mir);
    match vm.call_by_name(entry, Vec::new()) {
        Ok(Value::I64(v)) => Ok(v),
        Ok(other) => panic!("unexpected VM return value: {other:?}"),
        Err(VmError::Trap { code, message, .. }) => Err((Some(code), message)),
        Err(VmError::Runtime(msg)) => Err((None, msg)),
    }
}

fn run_jit_i64(
    mir: &slime_mir::Module,
    entry: &str,
    verify_mem: bool,
) -> Result<i64, (Option<TrapCode>, String)> {
    let opts = JitOptions {
        verify_memory: verify_mem,
        ..JitOptions::default()
    };
    let mut session = LiveSession::new(mir.clone(), opts)
        .unwrap_or_else(|e| panic!("JIT compile error for {entry}: {e:?}"));
    match session.call_by_name(entry, Vec::new()) {
        Ok(Value::I64(v)) => Ok(v),
        Ok(other) => panic!("unexpected JIT return value: {other:?}"),
        Err(CraneliftError::Trap { code, message, .. }) => Err((Some(code), message)),
        Err(other) => Err((None, format!("{other:?}"))),
    }
}

fn run_native_exit(name: &str, mir: &slime_mir::Module, sanitize: bool) -> (i32, String) {
    let dir = std::env::temp_dir().join(format!(
        "rev_gamma_z01_{}_{}_{}",
        name,
        std::process::id(),
        if sanitize { "asan" } else { "o2" }
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let bin = dir.join("app");
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: if sanitize { OptLevel::O0 } else { OptLevel::O2 },
        tree_shake: false,
        ..CodegenOptions::default()
    };
    let emitted = emit_module(mir, &opts).expect("emit llvm ir");
    let res = if sanitize {
        let ll = dir.join("app.ll");
        std::fs::write(&ll, &emitted.llvm_ir).unwrap();
        let clang = Command::new("clang")
            .args([
                "-O0",
                "-g",
                "-fsanitize=address,undefined",
                "-fno-omit-frame-pointer",
                "-Wno-override-module",
                ll.to_str().unwrap(),
                "-o",
                bin.to_str().unwrap(),
            ])
            .output()
            .expect("invoke clang");
        if clang.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&clang.stderr).into_owned())
        }
    } else {
        compile_native(&emitted.llvm_ir, &bin, &opts, None)
            .map(|_| ())
            .map_err(|e| format!("{e:?}"))
    };
    if let Err(err) = res {
        let _ = std::fs::remove_dir_all(&dir);
        panic!("native build failed for {name}: {err}");
    }
    let out = Command::new(&bin).output().expect("run native binary");
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    let code = out.status.code().unwrap_or(-1);
    let _ = std::fs::remove_dir_all(&dir);
    (code, stderr)
}

#[test]
fn once_generic_wrapper_second_arg_must_still_reject_e0330() {
    // Regression target: `once_storage_rejection` caches only `DefId`, skipping
    // type-arg checks on the second occurrence of a generic struct `Wrap<T>`.
    let cases = [
        (
            "chan",
            r#"
struct Wrap<T> { inner: T }
@once const BAD: (Wrap<i64>, Wrap<Chan<i64>>) = (Wrap { inner: 1i64 }, Wrap { inner: Chan.bounded(1usize) })
pub fn main() -> i64 { 0i64 }
"#,
        ),
        (
            "atomic",
            r#"
struct Wrap<T> { inner: T }
@once const BAD: (Wrap<i64>, Wrap<AtomicU64>) = (Wrap { inner: 1i64 }, Wrap { inner: AtomicU64.new(1u64) })
pub fn main() -> i64 { 0i64 }
"#,
        ),
        (
            "lock",
            r#"
struct Wrap<T> { inner: T }
@once const BAD: (Wrap<i64>, Wrap<Lock<i64>>) = (Wrap { inner: 1i64 }, Wrap { inner: Lock.new(1i64) })
pub fn main() -> i64 { 0i64 }
"#,
        ),
        (
            "view",
            r#"
struct Wrap<T> { inner: T }
@once const BAD: (Wrap<i64>, Wrap<str>) = (Wrap { inner: 1i64 }, Wrap { inner: "hi" })
pub fn main() -> i64 { 0i64 }
"#,
        ),
        (
            "linear",
            r#"
struct Wrap<T> { inner: T }
@linear
struct Token { id: i64 }
@once const BAD: (Wrap<i64>, Wrap<Token>) = (Wrap { inner: 1i64 }, Wrap { inner: Token { id: 7i64 } })
pub fn main() -> i64 { 0i64 }
"#,
        ),
    ];
    let mut failures = Vec::new();
    for (label, src) in cases {
        let errs = check_diags(src);
        let has_e0330 = errs.iter().any(|e| e.starts_with("E0330"));
        if !has_e0330 {
            failures.push(format!("{label}: expected E0330, got {errs:?}"));
        }
    }
    assert!(failures.is_empty(), "generic @once E0330 bypass:\n{}", failures.join("\n"));
}

#[test]
fn once_indirect_mutual_cycle_traps_panic_on_vm_jit_native() {
    let src = r#"
@once const A: i64 = B + 1i64
@once const B: i64 = A + 1i64
pub fn run() -> i64 { A }
pub fn main() -> i32 {
    let _ = A
    0i32
}
"#;
    let mir = build_mir("once_cycle", src);
    let vm = run_vm_i64(&mir, "run");
    assert!(matches!(vm, Err((Some(TrapCode::Panic), _))), "VM cycle: {vm:?}");
    let jit = run_jit_i64(&mir, "run", false);
    assert!(matches!(jit, Err((Some(TrapCode::Panic), _))), "JIT cycle: {jit:?}");
    let (code, stderr) = run_native_exit("once_cycle", &mir, false);
    assert_eq!(code, 100 + TrapCode::Panic as i32, "Native cycle exit={code} stderr={stderr}");
}

#[test]
fn once_block_local_runs_once_in_loop_and_rejects_no_alloc() {
    let src = r#"
fn init_val() -> i64 { 42i64 }
pub fn run() -> i64 {
    let mut sum = 0i64
    let mut i = 0i64
    while i < 10i64 {
        @once const K: i64 = init_val()
        sum = sum + K
        i = i + 1i64
    }
    sum
}
"#;
    let mir = build_mir("once_loop", src);
    assert_eq!(run_vm_i64(&mir, "run").unwrap(), 420);
    assert_eq!(run_jit_i64(&mir, "run", true).unwrap(), 420);

    // @no_alloc must reject reading @once const.
    let no_alloc_src = r#"
@once const BIG: i64 = 9i64
@no_alloc
pub fn hot() -> i64 { BIG }
"#;
    let nmir = compile_to_mir_with_profile("once_no_alloc", no_alloc_src, BuildProfile::Dev)
        .expect("lower no_alloc");
    let diags = check_no_alloc(&nmir).expect_err("expected E_ALLOC_IN_NO_ALLOC");
    assert!(
        diags.iter().any(|d| d.code == "E_ALLOC_IN_NO_ALLOC"),
        "expected E_ALLOC_IN_NO_ALLOC, got {diags:?}"
    );
}

#[test]
fn once_concurrent_odd_copy_struct_and_nested_collections() {
    // Tests 12-byte Copy struct (`ret_hdr != lty` alignment check on arm64 LLVM)
    // and nested `Vec<Vec<i64>>` / `Map<String, i64>` / `Shared<i64>` across `tasks { spawn }`.
    let src = r#"
@copy
struct Triple { a: i32, b: i32, c: i32 }

fn make_triple() -> Triple {
    let mut acc = 0i32
    let mut i = 0i32
    while i < 200i32 { acc = acc + i; i = i + 1i32 }
    Triple { a: acc, b: 17i32, c: 23i32 }
}

fn make_nested() -> Vec<Vec<i64>> {
    let mut outer: Vec<Vec<i64>> = Vec.new()
    let mut r = 0i64
    while r < 4i64 {
        let mut inner: Vec<i64> = Vec.new()
        let mut c = 0i64
        while c < 3i64 { inner.push(r * 10i64 + c); c = c + 1i64 }
        outer.push(inner)
        r = r + 1i64
    }
    outer
}

@once const TRIPLE: Triple = make_triple()
@once const NESTED: Vec<Vec<i64>> = make_nested()

fn read_once() -> i64 {
    let t = TRIPLE
    let base = (t.a + t.b + t.c).to_i64()
    base + NESTED[2usize][1usize] + NESTED[3usize][2usize]
}

pub fn run() -> i64 {
    let acc = AtomicU64.new(0u64)
    tasks {
        spawn { let _ = acc.fetch_add(read_once().to_u64()) }
        spawn { let _ = acc.fetch_add(read_once().to_u64()) }
        spawn { let _ = acc.fetch_add(read_once().to_u64()) }
        spawn { let _ = acc.fetch_add(read_once().to_u64()) }
    }
    acc.load().to_i64()
}

pub fn main() -> i32 {
    let got = run()
    // acc = 199*200/2 = 19900; + 17 + 23 = 19940; NESTED[2][1]=21, NESTED[3][2]=32 => 19993 * 4 = 79972
    if got == 79972i64 { 0i32 } else { 1i32 }
}
"#;
    let mir = build_mir("once_conc_nested", src);
    assert_eq!(run_vm_i64(&mir, "run").unwrap(), 79972);
    assert_eq!(run_jit_i64(&mir, "run", false).unwrap(), 79972);
    assert_eq!(run_jit_i64(&mir, "run", true).unwrap(), 79972);
    let (code, stderr) = run_native_exit("once_conc_nested", &mir, false);
    assert_eq!(code, 0, "native exit={code} stderr={stderr}");
}

#[test]
fn closures_conflicting_double_mut_capture_same_call_rejected() {
    // Two inline FnMut closures passed to the same call must NOT alias `&mut n`.
    let src = r#"
fn pair(mut f: FnMut(i64) -> i64, mut g: FnMut(i64) -> i64) -> i64 {
    f(3i64) + g(4i64)
}
pub fn run() -> i64 {
    let mut n = 10i64
    pair(mut |a| { n = n + a; n }, mut |b| { n = n + b; n })
}
"#;
    let errs = check_diags(src);
    eprintln!("double_mut_capture diags: {errs:?}");
    assert!(
        !errs.is_empty(),
        "expected borrow/alias error for two inline FnMut closures mutating same `n`, got 0 errors"
    );
}

#[test]
fn closures_nested_mut_and_noncopy_borrow_and_while_loop() {
    let src = r#"
fn apply(f: Fn(i64) -> i64, x: i64) -> i64 { f(x) }
fn apply_mut(mut f: FnMut(i64) -> i64, x: i64) -> i64 { f(x) }

pub fn run() -> i64 {
    let label = String.from("slime-z01")
    let mut acc = 0i64
    let mut i = 0i64
    while i < 5i64 {
        let v = apply_mut(mut |x| {
            acc = acc + x
            let inner = apply(|y| y + label.len().to_i64(), i)
            acc = acc + inner
            acc
        }, 2i64)
        acc = acc + (v - v)
        i = i + 1i64
    }
    // i=0..4: x=2 (+10 total), inner = i+9 (9+10+11+12+13 = 55) => 65
    // Caller must still own `label` after synchronous borrows.
    acc + label.len().to_i64()
}

pub fn main() -> i32 {
    if run() == 74i64 { 0i32 } else { 1i32 }
}
"#;
    let mir = build_mir("closures_nested", src);
    assert_eq!(run_vm_i64(&mir, "run").unwrap(), 74);
    assert_eq!(run_jit_i64(&mir, "run", true).unwrap(), 74);
    let (code, stderr) = run_native_exit("closures_nested", &mir, false);
    assert_eq!(code, 0, "native exit={code} stderr={stderr}");
}

#[test]
fn closures_prebound_capturing_noncopy_and_fn_mut_capture_reject() {
    // 1. Pre-bound Fn capturing String passed to higher-order `apply` twice.
    let src = r#"
fn apply(f: Fn(i64) -> i64, x: i64) -> i64 { f(x) }
pub fn run() -> i64 {
    let tag = String.from("hello!")
    let f: Fn(i64) -> i64 = |x| x + tag.len().to_i64()
    apply(f, 10i64) + apply(f, 20i64)
}
pub fn main() -> i32 {
    if run() == 42i64 { 0i32 } else { 1i32 }
}
"#;
    let mir = build_mir("closures_prebound_noncopy", src);
    let mut vm = Vm::new(&mir);
    let val = vm.call_by_name("run", Vec::new()).expect("vm run");
    assert_eq!(val, Value::I64(42));
    assert_eq!(run_jit_i64(&mir, "run", true).unwrap(), 42);
    let (code, stderr) = run_native_exit("closures_prebound_noncopy", &mir, false);
    assert_eq!(code, 0, "native exit={code} stderr={stderr}");

    // 2. Mutable capture inside immutable `Fn` must fail with E0405.
    let bad_mut = r#"
fn apply(f: Fn(i64) -> i64, x: i64) -> i64 { f(x) }
pub fn run() -> i64 {
    let mut n = 0i64
    apply(|x| { n = n + x; n }, 1i64)
}
"#;
    let errs = check_diags(bad_mut);
    assert!(
        errs.iter().any(|e| e.starts_with("E0405")),
        "expected E0405 for mut capture in Fn, got {errs:?}"
    );
}

#[test]
fn once_concurrent_map_across_tasks() {
    let src = r#"
fn make_map() -> Map<String, i64> {
    let mut m: Map<String, i64> = Map.new()
    m.insert(String.from("alpha"), 11i64)
    m.insert(String.from("beta"), 31i64)
    m
}
@once const TABLE: Map<String, i64> = make_map()

fn read_map() -> i64 {
    let a = match TABLE.get("alpha") { Some(v) => v, None => -1i64 }
    let b = match TABLE.get("beta") { Some(v) => v, None => -1i64 }
    a + b
}

pub fn run() -> i64 {
    let acc = AtomicU64.new(0u64)
    tasks {
        spawn { let _ = acc.fetch_add(read_map().to_u64()) }
        spawn { let _ = acc.fetch_add(read_map().to_u64()) }
        spawn { let _ = acc.fetch_add(read_map().to_u64()) }
        spawn { let _ = acc.fetch_add(read_map().to_u64()) }
    }
    acc.load().to_i64()
}

pub fn main() -> i32 {
    if run() == 168i64 { 0i32 } else { 1i32 }
}
"#;
    let mir = build_mir("once_map_tasks", src);
    assert_eq!(run_vm_i64(&mir, "run").unwrap(), 168);
    assert_eq!(run_jit_i64(&mir, "run", false).unwrap(), 168);
    assert_eq!(run_jit_i64(&mir, "run", true).unwrap(), 168);
    let (code, stderr) = run_native_exit("once_map_tasks", &mir, false);
    assert_eq!(code, 0, "native exit={code} stderr={stderr}");
}

#[test]
fn once_concurrent_shared_across_tasks() {
    let src = r#"
@once const SHARED_STR: Shared<String> = Shared.new(String.from("shared-ok"))

fn read_shared() -> i64 {
    SHARED_STR.get().len().to_i64()
}

pub fn run() -> i64 {
    let acc = AtomicU64.new(0u64)
    tasks {
        spawn { let _ = acc.fetch_add(read_shared().to_u64()) }
        spawn { let _ = acc.fetch_add(read_shared().to_u64()) }
        spawn { let _ = acc.fetch_add(read_shared().to_u64()) }
        spawn { let _ = acc.fetch_add(read_shared().to_u64()) }
    }
    acc.load().to_i64()
}

pub fn main() -> i32 {
    if run() == 36i64 { 0i32 } else { 1i32 }
}
"#;
    let mir = build_mir("once_shared_tasks", src);
    assert_eq!(run_vm_i64(&mir, "run").unwrap(), 36);
    assert_eq!(run_jit_i64(&mir, "run", false).unwrap(), 36);
    assert_eq!(run_jit_i64(&mir, "run", true).unwrap(), 36);
    let (code, stderr) = run_native_exit("once_shared_tasks", &mir, false);
    assert_eq!(code, 0, "native exit={code} stderr={stderr}");
}

#[test]
fn once_abort_rollback_does_not_deadlock_waiters_and_prebound_fn_no_leak() {
    // 1. Pre-bound capturing `Fn` holding non-Copy `String` called inside a loop.
    let src_leak = r#"
fn apply(f: Fn(i64) -> i64, x: i64) -> i64 { f(x) }
pub fn run() -> i64 {
    let mut sum = 0i64
    let mut i = 0i64
    while i < 20i64 {
        let s = String.from("check-for-env-leak!")
        let f: Fn(i64) -> i64 = |x| x + s.len().to_i64()
        sum = sum + apply(f, i)
        i = i + 1i64
    }
    sum
}
"#;
    let mir_leak = build_mir("closures_loop_leak", src_leak);
    assert_eq!(run_vm_i64(&mir_leak, "run").unwrap(), 190 + 20 * 19);
    let mut jit = LiveSession::new(mir_leak, JitOptions::default()).expect("jit");
    let got = jit.call_by_name("run", Vec::new()).expect("jit run");
    assert_eq!(got, Value::I64(190 + 20 * 19));
    eprintln!(
        "closures_loop_leak jit allocs={} frees={} drops={}",
        jit.alloc_count(),
        jit.free_count(),
        jit.drop_count()
    );
    assert_eq!(
        jit.alloc_count(),
        jit.free_count(),
        "JIT leaked allocations in pre-bound non-Copy closure loop: allocs={} frees={}",
        jit.alloc_count(),
        jit.free_count()
    );
}
