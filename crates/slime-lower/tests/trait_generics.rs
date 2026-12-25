//! Comprehensive positive, negative, and cross-backend parity tests for generic
//! trait method calls (`fn f<T: Trait>(x: T) { x.method() }` and `T.assoc()`).

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use slime_check::PointerWidth;
use slime_cranelift::{JitOptions, LiveSession};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{compile_to_mir_for_target, verify_mir, BuildProfile};
use slime_vm::{Value, Vm};

fn unique_tmp(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "slime_trait_gen_{label}_{}_{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn compile_checked(src: &str, width: PointerWidth) -> slime_mir::Module {
    let mut m =
        compile_to_mir_for_target("trait_gen", src, BuildProfile::Dev, width).expect("lower");
    verify_mir(&mut m).expect("verify");
    m
}

fn run_native(mir: &slime_mir::Module, opt: OptLevel) -> i32 {
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: opt,
        ..CodegenOptions::default()
    };
    let emitted = emit_module(mir, &opts).expect("emit native");
    let renamed = emitted.llvm_ir.replace("define i32 @main(", "define i32 @__slime_user_main(");
    let harness = "#include <stdio.h>\nextern int __slime_user_main(void);\nint main(void) { printf(\"%d\", __slime_user_main()); return 0; }\n";
    let dir = unique_tmp("native");
    let bin = dir.join("t");
    compile_native(&renamed, &bin, &opts, Some(harness)).expect("compile native");
    let out = Command::new(&bin).output().expect("exec native");
    let _ = fs::remove_dir_all(&dir);
    assert!(out.status.success(), "native failed: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().parse().expect("i32")
}

fn run_wasm(mir: &slime_mir::Module) -> i32 {
    let opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O3,
        wasm_exports: vec!["main".to_owned()],
        ..CodegenOptions::default()
    };
    let emitted = emit_module(mir, &opts).expect("emit wasm");
    let dir = unique_tmp("wasm");
    let wasm = dir.join("t.wasm");
    compile_wasm(&emitted.llvm_ir, &wasm, &opts).expect("compile wasm");
    let out = Command::new("node")
        .args([
            "-e",
            "const fs=require('fs');const b=fs.readFileSync(process.argv[1]);\
             WebAssembly.instantiate(b).then(r=>console.log(r.instance.exports.main()));",
        ])
        .arg(&wasm)
        .output()
        .expect("exec node");
    let _ = fs::remove_dir_all(&dir);
    assert!(out.status.success(), "wasm failed: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().parse().expect("i32")
}

#[test]
fn generic_trait_methods_match_across_all_backends() {
    let src = r#"
trait Base {
    fn base_val(self) -> i32
}

trait Score: Base {
    fn default() -> Self
    fn from_val(v: i32) -> Self
    fn value(self) -> i32
    fn add_val(mut self, delta: i32)
    fn combine(self, other: Self) -> Self
    fn into_total(take self) -> i32
}

trait Tag {
    fn tag(self) -> i32
}

trait Left {
    fn pick(self) -> i32
}

trait Right {
    fn pick(self) -> i32
}

@copy
struct Alpha { v: i32 }

struct Beta { v: i32 }

impl Base for Alpha {
    fn base_val(self) -> i32 { self.v + 1 }
}

impl Score for Alpha {
    fn default() -> Self { Alpha { v: 10 } }
    fn from_val(v: i32) -> Self { Alpha { v: v } }
    fn value(self) -> i32 { self.v }
    fn add_val(mut self, delta: i32) { self.v += delta }
    fn combine(self, other: Self) -> Self { Alpha { v: self.v + other.v } }
    fn into_total(take self) -> i32 { self.v * 2 }
}

impl Tag for Alpha {
    fn tag(self) -> i32 { 7 }
}

impl Left for Alpha {
    fn pick(self) -> i32 { 100 }
}

impl Right for Alpha {
    fn pick(self) -> i32 { 200 }
}

impl Base for Beta {
    fn base_val(self) -> i32 { self.v + 2 }
}

impl Score for Beta {
    fn default() -> Self { Beta { v: 20 } }
    fn from_val(v: i32) -> Self { Beta { v: v + 1 } }
    fn value(self) -> i32 { self.v }
    fn add_val(mut self, delta: i32) { self.v += delta }
    fn combine(self, other: Self) -> Self { Beta { v: self.v + other.v + 3 } }
    fn into_total(take self) -> i32 { self.v + 5 }
}

impl Tag for Beta {
    fn tag(self) -> i32 { 9 }
}

fn inner_read<U: Score>(u: U) -> i32 {
    u.value() + u.base_val()
}

fn chained<T: Score>(x: T) -> i32 {
    inner_read(x)
}

fn exercise_mut_and_assoc<T: Score>(d: i32) -> i32 {
    let mut a = T.default()
    let b = T.from_val(d)
    a.add_val(5)
    let c = a.combine(b)
    c.into_total()
}

fn multi_bound<T: Score + Tag>(x: T) -> i32 {
    x.value() + x.tag()
}

fn with_where<T>(x: T) -> i32 where T: Score + Tag {
    x.value() * 10 + x.tag()
}

fn use_left<T: Left>(x: T) -> i32 { x.pick() }
fn use_right<T: Right>(x: T) -> i32 { x.pick() }

struct Holder<T: Score> { item: T }

impl<T: Score> Holder<T> {
    fn score(self) -> i32 { self.item.value() }
}

@export
pub fn main() -> i32 {
    let a = Alpha { v: 3 }
    let b = Beta { v: 4 }
    let h = Holder { item: Alpha { v: 6 } }
    chained(a) +
        chained(b) +
        exercise_mut_and_assoc.<Alpha>(4) +
        exercise_mut_and_assoc.<Beta>(4) +
        multi_bound(a) +
        multi_bound(b) +
        with_where(a) +
        use_left(a) +
        use_right(a) +
        h.score()
}
"#;
    // Expected:
    // chained(Alpha{3}) = 3 + 4 = 7
    // chained(Beta{4})  = 4 + 6 = 10
    // exercise_mut_and_assoc<Alpha>(4): a=10->15, b=4, c=19, into_total=38
    // exercise_mut_and_assoc<Beta>(4):  a=20->25, b=5, c=33, into_total=38
    // multi_bound(Alpha{3}) = 3 + 7 = 10
    // multi_bound(Beta{4})  = 4 + 9 = 13
    // with_where(Alpha{3})  = 30 + 7 = 37
    // use_left(Alpha{3})    = 100
    // use_right(Alpha{3})   = 200
    // h.score()             = 6
    // Total = 7 + 10 + 38 + 38 + 10 + 13 + 37 + 100 + 200 + 6 = 459
    let expected = 459;

    let mir64 = compile_checked(src, PointerWidth::W64);
    let mut vm = Vm::new(&mir64);
    assert_eq!(vm.call_by_name("main", vec![]).expect("vm"), Value::I32(expected));

    let mut jit = LiveSession::new(mir64.clone(), JitOptions::default()).expect("jit");
    assert_eq!(jit.call_by_name("main", vec![]).expect("jit"), Value::I32(expected));

    let mut jit_v = LiveSession::new(mir64.clone(), JitOptions::default().with_verify(true)).expect("jit-v");
    assert_eq!(jit_v.call_by_name("main", vec![]).expect("jit-v"), Value::I32(expected));

    assert_eq!(run_native(&mir64, OptLevel::O0), expected, "native O0");
    assert_eq!(run_native(&mir64, OptLevel::O3), expected, "native O3");

    let mir32 = compile_checked(src, PointerWidth::W32);
    assert_eq!(run_wasm(&mir32), expected, "wasm32 O3");
}

#[test]
fn generic_trait_negative_diagnostics() {
    // Missing trait impl at call site (names concrete type and missing trait).
    let missing_impl = r#"
trait Draw { fn area(self) -> i32 }
struct Unimpl { x: i32 }
fn measure<T: Draw>(d: T) -> i32 { d.area() }
pub fn main() -> i32 { measure(Unimpl { x: 1 }) }
"#;
    let err = compile_to_mir_for_target("missing", missing_impl, BuildProfile::Dev, PointerWidth::W64)
        .expect_err("expected E0318");
    let d = err
        .iter()
        .find(|d| d.code.as_ref().map(|c| c.0) == Some("E0318"))
        .expect("E0318 diagnostic");
    assert!(
        d.message.contains("Unimpl") && d.message.contains("Draw"),
        "expected type & trait names in message, got: {}",
        d.message
    );

    // Ambiguous method across two trait bounds.
    let ambig = r#"
trait A { fn dup(self) -> i32 }
trait B { fn dup(self) -> i32 }
fn call<T: A + B>(x: T) -> i32 { x.dup() }
"#;
    let err = compile_to_mir_for_target("ambig", ambig, BuildProfile::Dev, PointerWidth::W64)
        .expect_err("expected E0317");
    assert!(
        err.iter().any(|d| d.code.as_ref().map(|c| c.0) == Some("E0317")),
        "expected E0317, got {err:?}"
    );

    // Method not present in active bound.
    let unknown_method = r#"
trait A { fn ok(self) -> i32 }
fn call<T: A>(x: T) -> i32 { x.missing() }
"#;
    let err = compile_to_mir_for_target("unk", unknown_method, BuildProfile::Dev, PointerWidth::W64)
        .expect_err("expected E0310");
    assert!(
        err.iter().any(|d| d.code.as_ref().map(|c| c.0) == Some("E0310")),
        "expected E0310, got {err:?}"
    );
}
