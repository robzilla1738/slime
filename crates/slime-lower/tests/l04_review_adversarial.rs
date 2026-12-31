//! Blind adversarial lowering, sharing, dispatch, and multi-backend parity tests for L04.

use slime_check::{check_module_for_target, PointerWidth};
use slime_cranelift::{JitOptions, LiveSession};
use slime_diagnostics::FileId;
use slime_hir::{lower_module, ModuleId};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{
    compile_to_mir_for_target, lower_to_mir_with_sharing, report_call_dispatch, verify_mir,
    BuildProfile, CallDispatchKind,
};
use slime_syntax::parse;
use slime_vm::{Value, Vm};
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn unique_tmp(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "slime_l04_rev_{label}_{}_{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn lower_shared(src: &str, share: bool) -> (slime_mir::Module, slime_lower::SizeLedger, slime_lower::DispatchReport) {
    let parsed = parse(FileId(0), src);
    assert!(!parsed.diagnostics.has_errors(), "parse: {:?}", parsed.diagnostics);
    let hir = lower_module(ModuleId(0), &parsed.module);
    assert!(!hir.diagnostics.has_errors(), "hir: {:?}", hir.diagnostics);
    let check = check_module_for_target(&hir, PointerWidth::W64);
    assert!(!check.diagnostics.has_errors(), "check: {:?}", check.diagnostics);
    let (mut mir, ledger, dispatch) =
        lower_to_mir_with_sharing("l04_rev", &hir, &check, BuildProfile::Dev, share)
            .expect("lower");
    verify_mir(&mut mir).expect("verify");
    (mir, ledger, dispatch)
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
fn generic_sharing_never_merges_distinct_trait_behavior_for_same_layout_structs() {
    let src = r#"
trait Op {
    fn apply(self, x: i32) -> i32
}
@copy struct S0 { v: i32 }
@copy struct S1 { v: i32 }
@copy struct S2 { v: i32 }
@copy struct S3 { v: i32 }
@copy struct S4 { v: i32 }
@copy struct S5 { v: i32 }
@copy struct S6 { v: i32 }
@copy struct S7 { v: i32 }
impl Op for S0 { fn apply(self, x: i32) -> i32 { self.v + x + 1 } }
impl Op for S1 { fn apply(self, x: i32) -> i32 { self.v + x + 2 } }
impl Op for S2 { fn apply(self, x: i32) -> i32 { self.v + x + 3 } }
impl Op for S3 { fn apply(self, x: i32) -> i32 { self.v + x + 4 } }
impl Op for S4 { fn apply(self, x: i32) -> i32 { self.v + x + 5 } }
impl Op for S5 { fn apply(self, x: i32) -> i32 { self.v + x + 6 } }
impl Op for S6 { fn apply(self, x: i32) -> i32 { self.v + x + 7 } }
impl Op for S7 { fn apply(self, x: i32) -> i32 { self.v + x + 8 } }

fn run_op<T: Op>(s: T, x: i32) -> i32 {
    s.apply(x) * 2
}

@export
pub fn main() -> i32 {
    run_op(S0 { v: 10 }, 1)
        + run_op(S1 { v: 10 }, 1)
        + run_op(S2 { v: 10 }, 1)
        + run_op(S3 { v: 10 }, 1)
        + run_op(S4 { v: 10 }, 1)
        + run_op(S5 { v: 10 }, 1)
        + run_op(S6 { v: 10 }, 1)
        + run_op(S7 { v: 10 }, 1)
}
"#;
    // Expected: sum_{k=1..=8} (10 + 1 + k) * 2 = 2 * (8 * 11 + 36) = 2 * 124 = 248.
    let (mir_on, _ledger_on, dispatch_on) = lower_shared(src, true);
    let (mir_off, _ledger_off, _dispatch_off) = lower_shared(src, false);
    assert_eq!(dispatch_on.indirect_count, 0, "static trait calls must be direct: {dispatch_on:?}");
    assert!(mir_on.vtables.is_empty(), "static trait calls must emit zero vtables");
    assert_eq!(Vm::new(&mir_on).call_by_name("main", vec![]), Ok(Value::I32(248)));
    assert_eq!(Vm::new(&mir_off).call_by_name("main", vec![]), Ok(Value::I32(248)));
    let mut jit = LiveSession::new(mir_on.clone(), JitOptions::default().with_verify(true)).expect("jit");
    assert_eq!(jit.call_by_name("main", vec![]).expect("jit"), Value::I32(248));
    assert_eq!(run_native(&mir_on, OptLevel::O0), 248);
    assert_eq!(run_native(&mir_on, OptLevel::O3), 248);
    let mir32 = compile_to_mir_for_target("l04_rev", src, BuildProfile::Dev, PointerWidth::W32).expect("mir32");
    assert_eq!(run_wasm(&mir32), 248);
}

#[test]
fn generic_assoc_const_respects_active_trait_bound_not_first_impl() {
    let src = r#"
trait Left { const N: i32 }
trait Right { const N: i32 }
@copy
struct Both { v: i32 }
impl Left for Both { const N: i32 = 11 }
impl Right for Both { const N: i32 = 22 }
fn read_left<T: Left>(x: T) -> i32 { T.N }
fn read_right<T: Right>(x: T) -> i32 { T.N }
@export
pub fn main() -> i32 {
    let b = Both { v: 0 }
    read_left(b) * 100 + read_right(b)
}
"#;
    // Expected: 11 * 100 + 22 = 1122 (NOT 1111 from picking the first impl).
    let (mir, _, _) = lower_shared(src, true);
    assert_eq!(Vm::new(&mir).call_by_name("main", vec![]), Ok(Value::I32(1122)));
}

#[test]
fn generic_sharing_preserves_struct_and_field_names_when_printing() {
    let src = r#"
@copy struct Alpha { alpha_field: i32 }
@copy struct Beta { beta_field: i32 }
fn show<T>(x: T) {
    println(x)
}
pub fn run() {
    show(Alpha { alpha_field: 1 })
    show(Beta { beta_field: 2 })
}
"#;
    let (mir, _, _) = lower_shared(src, true);
    let mut vm = Vm::new(&mir);
    let res = vm.call_by_name("run", vec![]);
    assert_eq!(res, Ok(Value::Unit));
    let printed = vm.stdout().to_owned();
    assert!(
        printed.contains("alpha_field") && printed.contains("beta_field"),
        "generic sharing must not corrupt printed struct field names; got stdout: {printed:?}"
    );
}

#[test]
fn blanket_and_default_trait_methods_work_across_backends_and_dyn() {
    let src = r#"
trait Base {
    fn base_v(self) -> i32
}
trait Extra: Base {
    fn doubled(self) -> i32 {
        self.base_v() * 2
    }
}
@copy struct A { n: i32 }
@copy struct B { n: i32 }
impl Base for A { fn base_v(self) -> i32 { self.n + 1 } }
impl Base for B { fn base_v(self) -> i32 { self.n + 10 } }
impl Extra for A {}
impl Extra for B { fn doubled(self) -> i32 { self.base_v() * 3 } }

fn via_generic<T: Extra>(x: T) -> i32 { x.doubled() }
fn via_dyn(x: dyn Extra) -> i32 { x.doubled() }

@export
pub fn main() -> i32 {
    let a = A { n: 4 }
    let b = B { n: 2 }
    // a: base=5, doubled=10; b: base=12, doubled=36
    // generic: 10+36=46, dyn: 10+36=46, total=92
    via_generic(a) + via_generic(b) + via_dyn(a) + via_dyn(b)
}
"#;
    let (mir, _, dispatch) = lower_shared(src, true);
    assert!(
        dispatch.sites.iter().any(|s| s.kind == CallDispatchKind::Indirect),
        "dyn Extra call must be classified as Indirect: {dispatch:?}"
    );
    assert!(
        dispatch.sites.iter().any(|s| s.kind == CallDispatchKind::Direct),
        "generic/static calls must be classified as Direct: {dispatch:?}"
    );
    let rep = report_call_dispatch(&mir);
    assert_eq!(rep, dispatch);
    assert_eq!(Vm::new(&mir).call_by_name("main", vec![]), Ok(Value::I32(92)));
    let mut jit = LiveSession::new(mir.clone(), JitOptions::default().with_verify(true)).expect("jit");
    assert_eq!(jit.call_by_name("main", vec![]).expect("jit"), Value::I32(92));
    assert_eq!(run_native(&mir, OptLevel::O3), 92);
    let mir32 = compile_to_mir_for_target("l04_rev", src, BuildProfile::Dev, PointerWidth::W32).expect("mir32");
    assert_eq!(run_wasm(&mir32), 92);
}

#[test]
fn generic_trait_impl_with_non_copy_default_method_arg_and_mut_self() {
    let src = r#"
trait Acc {
    fn bump(mut self, delta: i32)
    fn get(self) -> i32
    fn bump_twice(mut self, delta: i32) {
        self.bump(delta)
        self.bump(delta)
    }
    fn tag_len(self, label: String) -> i32 {
        self.get() + label.len().to_i32()
    }
}
struct Counter { n: i32 }
impl Acc for Counter {
    fn bump(mut self, delta: i32) { self.n += delta }
    fn get(self) -> i32 { self.n }
}
@export
pub fn main() -> i32 {
    let mut c = Counter { n: 1 }
    c.bump_twice(3)
    c.tag_len("abc".to_string())
}
"#;
    // Expected: 1 + 3 + 3 + 3 = 10.
    let (mir, _, _) = lower_shared(src, true);
    assert_eq!(Vm::new(&mir).call_by_name("main", vec![]), Ok(Value::I32(10)));
}

#[test]
fn generic_trait_impl_overload_disambiguates_with_literal_and_nested_generic_call() {
    let src = r#"
trait Convert<T> {
    fn convert(self, x: T) -> i32
}
@copy
struct Boxed { bias: i32 }
impl Convert<i32> for Boxed {
    fn convert(self, x: i32) -> i32 { self.bias + x }
}
impl Convert<bool> for Boxed {
    fn convert(self, x: bool) -> i32 { if x { self.bias + 100 } else { self.bias } }
}
@export
pub fn main() -> i32 {
    let b = Boxed { bias: 5 }
    b.convert(7) + b.convert(true)
}
"#;
    // Expected: (5 + 7) + (5 + 100) = 117.
    let (mir, _, _) = lower_shared(src, true);
    assert_eq!(Vm::new(&mir).call_by_name("main", vec![]), Ok(Value::I32(117)));
}

#[test]
fn gpu_generic_helper_calling_nested_generic_helper_and_default_trait_method() {
    let src = r#"
trait Scale {
    fn factor(self) -> f32
    fn doubled_factor(self) -> f32 {
        self.factor() * 2.0
    }
}
@copy
struct Gain { k: f32 }
impl Scale for Gain {
    fn factor(self) -> f32 { self.k }
}
fn inner<T: Scale>(x: T, v: f32) -> f32 { v * x.doubled_factor() }
fn outer<U: Scale>(x: U, v: f32) -> f32 { inner(x, v) + 1.0 }
@gpu(compute) @workgroup_size(1)
fn main_cs(@builtin(global_invocation_id) gid: vec3u, @storage(read_write) out: gpu_buf<f32>) {
    let g = Gain { k: 3.0 }
    if gid.x == 0u32 && gid.y == 0u32 && gid.z == 0u32 {
        out[0u32] = outer(g, 5.0)
    }
}
"#;
    let parsed = parse(FileId(0), src);
    assert!(!parsed.diagnostics.has_errors(), "parse: {:?}", parsed.diagnostics);
    let hir = lower_module(ModuleId(0), &parsed.module);
    assert!(!hir.diagnostics.has_errors(), "hir: {:?}", hir.diagnostics);
    let check = check_module_for_target(&hir, PointerWidth::W64);
    assert!(!check.diagnostics.has_errors(), "check: {:?}", check.diagnostics);
    let gpu = slime_lower::lower_to_gpu("l04_rev_gpu", &hir, &check).expect("gpu lower with nested generic + default trait method");
    let compiled = slime_gpu::compile_gpu_module(
        &gpu,
        &slime_gpu::BackendLimits::default(),
        &slime_gpu::CompileOptions::default(),
    )
    .expect("wgsl emit");
    assert!(!compiled.shaders.wgsl.is_empty());
}
