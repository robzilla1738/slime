//! L04 end-to-end runtime parity (VM, Cranelift JIT+verify, native LLVM O0/O3,
//! Wasm32 O3) and GPU generic/trait lowering verification (WGSL/SPIR-V/MSL/HLSL).

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use slime_check::PointerWidth;
use slime_cranelift::{JitOptions, LiveSession};
use slime_gpu::{compile_gpu_module, BackendLimits, CompileOptions};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{compile_source_for_target, lower_to_gpu, lower_to_mir_with_sharing, verify_mir, BuildProfile};
use slime_vm::{Value, Vm};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn unique_tmp(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "slime_l04_rt_{label}_{}_{nanos}_{seq}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn assert_all_cpu_backends_i32(label: &str, src: &str, expected: i32) {
    let (hir64, check64) = compile_source_for_target(src, PointerWidth::W64)
        .unwrap_or_else(|d| panic!("{label}: frontend W64 failed: {d:?}"));
    let (mut mir64, _, _) = lower_to_mir_with_sharing(label, &hir64, &check64, BuildProfile::Dev, true)
        .unwrap_or_else(|d| panic!("{label}: lower W64 failed: {d:?}"));
    verify_mir(&mut mir64).unwrap_or_else(|e| panic!("{label}: verify W64 failed: {e:?}"));

    let mut vm = Vm::new(&mir64);
    assert_eq!(vm.call_by_name("main", vec![]).expect("vm"), Value::I32(expected), "{label}: VM mismatch");

    let mut jit = LiveSession::new(mir64.clone(), JitOptions::default().with_verify(true)).expect("jit");
    assert_eq!(jit.call_by_name("main", vec![]).expect("jit"), Value::I32(expected), "{label}: JIT mismatch");

    for opt in [OptLevel::O0, OptLevel::O3] {
        let opts = CodegenOptions { target: Target::Native, opt_level: opt, ..CodegenOptions::default() };
        let emitted = emit_module(&mir64, &opts).expect("emit native");
        let renamed = emitted.llvm_ir.replace("define i32 @main(", "define i32 @__slime_user_main(");
        let harness = "#include <stdio.h>\nextern int __slime_user_main(void);\nint main(void) { printf(\"%d\", __slime_user_main()); return 0; }\n";
        let dir = unique_tmp(label);
        let bin = dir.join("t");
        compile_native(&renamed, &bin, &opts, Some(harness)).expect("compile native");
        let out = Command::new(&bin).output().expect("exec native");
        let _ = fs::remove_dir_all(&dir);
        assert!(out.status.success(), "{label}: native {opt:?} failed: {}", String::from_utf8_lossy(&out.stderr));
        let got: i32 = String::from_utf8_lossy(&out.stdout).trim().parse().expect("i32");
        assert_eq!(got, expected, "{label}: native {opt:?} mismatch");
    }

    let (hir32, check32) = compile_source_for_target(src, PointerWidth::W32).expect("frontend W32");
    let (mut mir32, _, _) = lower_to_mir_with_sharing(label, &hir32, &check32, BuildProfile::Dev, true).expect("lower W32");
    verify_mir(&mut mir32).expect("verify W32");
    let wopts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O3,
        wasm_exports: vec!["main".to_owned()],
        ..CodegenOptions::default()
    };
    let wem = emit_module(&mir32, &wopts).expect("emit wasm");
    let dir = unique_tmp(label);
    let wasm = dir.join("t.wasm");
    compile_wasm(&wem.llvm_ir, &wasm, &wopts).expect("compile wasm");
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
    assert!(out.status.success(), "{label}: wasm failed: {}", String::from_utf8_lossy(&out.stderr));
    let got: i32 = String::from_utf8_lossy(&out.stdout).trim().parse().expect("i32");
    assert_eq!(got, expected, "{label}: wasm mismatch");
}

#[test]
fn defaults_supertraits_assoc_consts_and_impl_trait_match_all_backends() {
    let src = r#"
trait Chain {
    fn a(self) -> i32
    fn b(self) -> i32 { self.a() + 10i32 }
    fn c(self) -> i32 { self.b() * 2i32 }
}
trait Limits {
    const MAX: i32 = 64i32
    fn cur(self) -> i32
}
trait TagConst {
    const ID: i32
    fn id(self) -> i32
}
trait Base { fn base(self) -> i32 }
trait Left: Base { fn left(self) -> i32 }
trait Right: Base { fn right(self) -> i32 }
trait Top: Left + Right { fn top(self) -> i32 }
trait ReadVal { fn get(self) -> i32 }

@copy struct One { v: i32 }
impl Chain for One { fn a(self) -> i32 { self.v } }
impl Limits for One { fn cur(self) -> i32 { self.v } }
impl TagConst for One {
    const ID: i32 = 17i32
    fn id(self) -> i32 { self.v }
}
impl Base for One { fn base(self) -> i32 { self.v } }
impl Left for One { fn left(self) -> i32 { self.v + 1i32 } }
impl Right for One { fn right(self) -> i32 { self.v + 2i32 } }
impl Top for One { fn top(self) -> i32 { self.v + 3i32 } }
impl ReadVal for One { fn get(self) -> i32 { self.v + 5i32 } }

fn run_chain<T: Chain>(x: T) -> i32 { x.c() }
fn read_max<T: Limits>(x: T) -> i32 { T.MAX + x.cur() }
fn run_top<T: Top>(x: T) -> i32 { x.base() + x.left() + x.right() + x.top() }
fn make_val(v: i32) -> impl ReadVal { One { v: v } }
fn use_val(x: impl ReadVal) -> i32 { x.get() }

@export
pub fn main() -> i32 {
    let o = One { v: 3i32 }
    // run_chain(3) = (3 + 10) * 2 = 26
    // Limits.MAX = 64, TagConst.ID = 17, read_max(3) = 67
    // run_top(3) = 3 + 4 + 5 + 6 = 18
    // use_val(make_val(4)) = 9
    run_chain(o) + One.MAX + One.ID + read_max(o) + run_top(o) + use_val(make_val(4i32))
}
"#;
    assert_all_cpu_backends_i32("defaults_consts_impl_trait", src, 26 + 64 + 17 + 67 + 18 + 9);
}

#[test]
fn generic_trait_disjoint_blanket_and_conditional_impls_match_all_backends() {
    let src = r#"
trait Convert<T> { fn conv(self, x: T) -> i32 }
trait Core { fn core_v(self) -> i32 }
trait Ext { fn ext_v(self) -> i32 }
trait Mapper { fn pick<U>(self, unused: U, k: i32) -> i32 }

@copy struct C {}
impl Convert<i32> for C { fn conv(self, x: i32) -> i32 { x + 10i32 } }
impl Convert<bool> for C { fn conv(self, x: bool) -> i32 { if x { 20i32 } else { 0i32 } } }
impl Mapper for C { fn pick<U>(self, unused: U, k: i32) -> i32 { k * 3i32 } }

impl<T: Core> Ext for T { fn ext_v(self) -> i32 { self.core_v() + 100i32 } }
@copy struct Wrap<T> { inner: T }
impl<T: Core> Core for Wrap<T> { fn core_v(self) -> i32 { self.inner.core_v() + 10i32 } }
@copy struct Num { n: i32 }
impl Core for Num { fn core_v(self) -> i32 { self.n } }

fn call_ext<T: Ext>(x: T) -> i32 { x.ext_v() }
fn call_core<T: Core>(x: T) -> i32 { x.core_v() }

@export
pub fn main() -> i32 {
    let c = C {}
    let n = Num { n: 5i32 }
    let w = Wrap { inner: n }
    // c.conv(3)=13, c.conv(true)=20, c.pick(true,4)=12, call_ext(n)=105, call_core(w)=15
    c.conv(3i32) + c.conv(true) + c.pick(true, 4i32) + call_ext(n) + call_core(w)
}
"#;
    assert_all_cpu_backends_i32("generic_blanket_conditional", src, 13 + 20 + 12 + 105 + 15);
}

#[test]
fn generic_helpers_and_trait_methods_compile_on_all_gpu_targets() {
    let src = r#"
trait Scale {
    fn scale(self, x: f32) -> f32
}
@copy
struct Gain {
    k: f32,
}
impl Scale for Gain {
    fn scale(self, x: f32) -> f32 {
        x * self.k
    }
}
fn id_val<T>(x: T) -> T {
    x
}
fn apply_scale<T: Scale>(s: T, x: f32) -> f32 {
    s.scale(x)
}
fn apply_impl(s: impl Scale, x: f32) -> f32 {
    s.scale(x)
}
@gpu(compute)
@workgroup_size(64)
pub fn main(
    @storage(read) input: gpu_buf<f32>,
    @storage(read_write) output: gpu_buf<f32>,
    @builtin(global_invocation_id) gid: vec3u,
) {
    let i = gid.x
    let v = id_val(input[i])
    let p = id_val(vec3(v, v, v))
    let g = Gain { k: id_val(2.0) }
    output[i] = apply_scale(g, p.x) + apply_impl(g, v)
}
"#;
    let (hir, check) = compile_source_for_target(src, PointerWidth::W64)
        .unwrap_or_else(|d| panic!("gpu frontend failed: {d:?}"));
    let gpu = lower_to_gpu("l04_gpu_generics", &hir, &check)
        .unwrap_or_else(|d| panic!("lower_to_gpu failed: {d:?}"));
    assert!(gpu.functions.len() >= 5, "expected specialized GPU helpers (f32+vec3+trait+impl Trait), got {}", gpu.functions.len());

    let bundle = compile_gpu_module(&gpu, &BackendLimits::default(), &CompileOptions::default())
        .unwrap_or_else(|e| panic!("compile_gpu_module failed: {e:?}"));
    assert!(!bundle.shaders.wgsl.is_empty(), "empty WGSL output");
    assert!(!bundle.shaders.spirv_words.is_empty(), "empty SPIR-V output");
    assert!(!bundle.shaders.msl.is_empty(), "empty MSL output");
    assert!(!bundle.shaders.hlsl.is_empty(), "empty HLSL output");
}

#[test]
fn opaque_impl_trait_return_rejects_type_missing_bound() {
    let src = r#"
trait Val { fn v(self) -> i32 }
struct NoImpl { x: i32 }
fn bad(x: i32) -> impl Val { NoImpl { x: x } }
"#;
    let errs = compile_source_for_target(src, PointerWidth::W64).expect_err("must reject missing bound");
    assert!(
        errs.iter().any(|d| d.code.is_some_and(|c| c.as_str() == "E0318")),
        "expected E0318 for -> impl Val missing bound, got {errs:?}"
    );
}

#[test]
fn opaque_impl_trait_reverse_order_lowers_statically_on_all_backends() {
    let src = r#"
trait BaseVal { fn base(self) -> i32 }
trait ReadVal: BaseVal { fn get(self) -> i32 }
@export
pub fn main() -> i32 {
    let x = make(7i32)
    x.get() + x.base()
}
@copy struct One { v: i32 }
impl BaseVal for One { fn base(self) -> i32 { self.v + 1i32 } }
impl ReadVal for One { fn get(self) -> i32 { self.v } }
fn make(v: i32) -> impl ReadVal { One { v: v } }
"#;
    assert_all_cpu_backends_i32("opaque_reverse_order", src, 15);
}

#[test]
fn assoc_const_disambiguates_active_trait_bound_on_all_backends() {
    let src = r#"
trait Left { const N: i32 = 11i32 fn get_l(self) -> i32 }
trait Right { const N: i32 = 22i32 fn get_r(self) -> i32 }
@copy struct Both { v: i32 }
impl Left for Both { fn get_l(self) -> i32 { self.v } }
impl Right for Both { fn get_r(self) -> i32 { self.v } }
fn read_left<T: Left>(x: T) -> i32 { T.N }
fn read_right<T: Right>(x: T) -> i32 { T.N }
@export
pub fn main() -> i32 {
    let b = Both { v: 1i32 }
    read_left(b) * 100i32 + read_right(b)
}
"#;
    assert_all_cpu_backends_i32("assoc_const_disambiguate", src, 1122);
}

#[test]
fn box_dyn_and_default_trait_method_with_mut_self_run_on_all_backends() {
    let src = r#"
trait Counter {
    fn bump(mut self, d: i32) -> i32
    fn bump_twice(mut self, d: i32) -> i32 {
        let a = self.bump(d)
        let b = self.bump(d)
        a + b
    }
}
@copy struct Acc { v: i32 }
impl Counter for Acc {
    fn bump(mut self, d: i32) -> i32 {
        self.v = self.v + d
        self.v
    }
}
fn call_erased(mut c: dyn Counter, d: i32) -> i32 {
    c.bump(d) + c.bump_twice(d)
}
@export
pub fn main() -> i32 {
    let mut a = Acc { v: 0i32 }
    let direct = a.bump_twice(2i32) // 2 + 4 = 6, v = 4
    let mut b = Acc { v: 0i32 }
    let erased = call_erased(mut b, 3i32) // 3 + (6 + 9) = 18
    let mut bx: Box<dyn Counter> = Box.new(Acc { v: 10i32 })
    let boxed = bx.bump(5i32) // 15
    direct + erased + boxed
}
"#;
    assert_all_cpu_backends_i32("mut_self_dyn_and_default", src, 6 + 18 + 15);
}

#[test]
fn gpu_nested_generic_and_default_trait_method_compile_all_targets() {
    let src = r#"
trait Scale {
    fn factor(self) -> f32
    fn doubled_factor(self) -> f32 {
        self.factor() * 2.0
    }
}
@copy
struct Gain {
    k: f32,
}
impl Scale for Gain {
    fn factor(self) -> f32 {
        self.k
    }
}
fn inner<T: Scale>(x: T, v: f32) -> f32 {
    v * x.doubled_factor()
}
fn outer<U: Scale>(x: U, v: f32) -> f32 {
    inner(x, v)
}
@gpu(compute)
@workgroup_size(64)
pub fn main(
    @storage(read) input: gpu_buf<f32>,
    @storage(read_write) output: gpu_buf<f32>,
    @builtin(global_invocation_id) gid: vec3u,
) {
    let i = gid.x
    let g = Gain { k: 3.0 }
    output[i] = outer(g, input[i])
}
"#;
    let (hir, check) = compile_source_for_target(src, PointerWidth::W64)
        .unwrap_or_else(|d| panic!("gpu nested frontend failed: {d:?}"));
    let gpu = lower_to_gpu("l04_gpu_nested_default", &hir, &check)
        .unwrap_or_else(|d| panic!("lower_to_gpu nested failed: {d:?}"));
    let bundle = compile_gpu_module(&gpu, &BackendLimits::default(), &CompileOptions::default())
        .unwrap_or_else(|e| panic!("compile_gpu_module nested failed: {e:?}"));
    assert!(!bundle.shaders.wgsl.is_empty());
    assert!(!bundle.shaders.spirv_words.is_empty());
    assert!(!bundle.shaders.msl.is_empty());
    assert!(!bundle.shaders.hlsl.is_empty());
}
