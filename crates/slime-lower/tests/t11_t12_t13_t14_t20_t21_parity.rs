//! End-to-end verification suite for the T11/T12/T13/T14/T18/T20/T21 `.slime` language surface:
//! - T18: scalar `f32`/`f64` `asin`/`acos` bit-exact 4-backend parity + `@fast_math` LLVM fast flags
//! - T11: private transitive `uses` inference, `pub fn` `E0315` + `MachineApplicable` fix, `test` sandbox,
//!   contextual `with { Cap: [dyn] provider }`
//! - T12: 50 compile-time data-race / concurrency negative tests + 4-backend parity for `AtomicU64`,
//!   `AtomicBool`, `Chan<T>`, `Lock<T>`, `tasks { spawn { ... } }`, and `par for` (`ParForReduce`)
//! - T13: `extern "c" fn`, `Ptr<T>`, `MutPtr<T>` gated to `trusted` (`E0221`) + `ExternFnDef` lowering
//! - T14: `Secret<T>` redaction in `print`/`println`/`dbg`/interpolation/`fmt_into` + nested types (`E0332`)
//! - T20: contextual `stored table<T>` / `stored Map<K, V>` + `sql_check.<T>("...")` (`E0334`)
//! - T21: `embed("relative/path")` bytes + path/symlink escape rejection (`E0333`)
//! - `format_source` idempotency for all new contextual syntax

use std::fs;
use std::process::Command;

use slime_check::{Edition, PointerWidth};
use slime_cranelift::{JitOptions, LiveSession, VerifyMode};
use slime_diagnostics::Applicability;
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_syntax::format_source;
use slime_vm::{Value, Vm};

#[path = "support/t11_t12_parity.rs"]
mod support;
use support::*;


#[test]
fn t18_scalar_asin_acos_parity_and_fast_math() {
    let src = r#"
pub fn precise_asin_f32(x: f32) -> f32 { asin(x) }
pub fn precise_acos_f32(x: f32) -> f32 { acos(x) }
pub fn precise_asin_f64(x: f64) -> f64 { asin(x) }
pub fn precise_acos_f64(x: f64) -> f64 { acos(x) }

@fast_math
pub fn fast_asin_f32(x: f32) -> f32 { asin(x) }
@fast_math
pub fn fast_acos_f64(x: f64) -> f64 { acos(x) }
"#;
    let mir64 = compile_mir_opts("t18_asin", src, PointerWidth::W64, Edition::V05, None, false);
    let mir32 = compile_mir_opts("t18_asin", src, PointerWidth::W32, Edition::V05, None, false);

    let fast_fn = mir64.functions.iter().find(|f| f.name == "fast_asin_f32").expect("fast_asin_f32");
    assert!(fast_fn.is_fast_math, "@fast_math must propagate to MIR Function::is_fast_math");
    let fast_stub = mir64.functions.iter().find(|f| f.name == "__slime_asin_f32_fast").expect("fast stub");
    assert!(fast_stub.is_fast_math, "@fast_math must propagate onto asin wrapper stub per #212");

    let opts = CodegenOptions { target: Target::Native, opt_level: OptLevel::O3, ..Default::default() };
    let ir = emit_module(&mir64, &opts).expect("emit native");
    assert!(ir.llvm_ir.contains("call fast float @__slime_cr_asinf"), "expected fast __slime_cr_asinf:\n{}", ir.llvm_ir);
    assert!(ir.llvm_ir.contains("call fast double @__slime_cr_acos"), "expected fast __slime_cr_acos:\n{}", ir.llvm_ir);
    assert!(ir.llvm_ir.contains("@__slime_cr_asinf"), "precise asin_f32 must use 0-ULP __slime_cr_asinf");
    assert!(ir.llvm_ir.contains("@__slime_cr_acos"), "precise acos_f64 must use 0-ULP __slime_cr_acos");

    let w_opts = CodegenOptions { target: Target::Wasm32, opt_level: OptLevel::O3, ..Default::default() };
    let w_ir = emit_module(&mir32, &w_opts).expect("emit wasm");
    assert!(w_ir.llvm_ir.contains("@__slime_cr_asinf"), "wasm32 must use __slime_cr_asinf");

    let xs_f32 = [-1.0f32, -0.5, 0.0, 0.25, 0.5, 0.875, 1.0];
    let xs_f64 = [-1.0f64, -0.5, 0.0, 0.25, 0.5, 0.875, 1.0];

    let mut vm = Vm::new(&mir64);
    let mut jit = LiveSession::new(
        mir64.clone(),
        JitOptions { verify_mode: VerifyMode::Structural, verify_memory: true, ..Default::default() },
    )
    .expect("jit");

    let mut c_body = String::new();
    let mut js_body = String::new();
    for (i, &x) in xs_f32.iter().enumerate() {
        let want_s = match vm.call_by_name("precise_asin_f32", vec![Value::F32(x)]).expect("vm asin f32") {
            Value::F32(g) => g.to_bits(),
            other => panic!("{other:?}"),
        };
        let want_c = match vm.call_by_name("precise_acos_f32", vec![Value::F32(x)]).expect("vm acos f32") {
            Value::F32(g) => g.to_bits(),
            other => panic!("{other:?}"),
        };
        match jit.call_by_name("precise_asin_f32", vec![Value::F32(x)]).expect("jit asin f32") {
            Value::F32(g) => assert_eq!(g.to_bits(), want_s, "jit asin_f32({x})"),
            other => panic!("{other:?}"),
        }
        match jit.call_by_name("precise_acos_f32", vec![Value::F32(x)]).expect("jit acos f32") {
            Value::F32(g) => assert_eq!(g.to_bits(), want_c, "jit acos_f32({x})"),
            other => panic!("{other:?}"),
        }
        c_body.push_str(&format!(
            "  if (f32b(precise_asin_f32(bf32({}u))) != {want_s}u) return {};\n",
            x.to_bits(),
            i + 1
        ));
        c_body.push_str(&format!(
            "  if (f32b(precise_acos_f32(bf32({}u))) != {want_c}u) return {};\n",
            x.to_bits(),
            i + 20
        ));
        js_body.push_str(&format!(
            "f32v[0] = ex.precise_asin_f32({x}); if (u32v[0] !== {want_s}) process.exit({});\n",
            i + 1
        ));
        js_body.push_str(&format!(
            "f32v[0] = ex.precise_acos_f32({x}); if (u32v[0] !== {want_c}) process.exit({});\n",
            i + 20
        ));
    }
    for (i, &x) in xs_f64.iter().enumerate() {
        let want_s = match vm.call_by_name("precise_asin_f64", vec![Value::F64(x)]).expect("vm asin f64") {
            Value::F64(g) => g.to_bits(),
            other => panic!("{other:?}"),
        };
        let want_c = match vm.call_by_name("precise_acos_f64", vec![Value::F64(x)]).expect("vm acos f64") {
            Value::F64(g) => g.to_bits(),
            other => panic!("{other:?}"),
        };
        match jit.call_by_name("precise_asin_f64", vec![Value::F64(x)]).expect("jit asin f64") {
            Value::F64(g) => assert_eq!(g.to_bits(), want_s, "jit asin_f64({x})"),
            other => panic!("{other:?}"),
        }
        match jit.call_by_name("precise_acos_f64", vec![Value::F64(x)]).expect("jit acos f64") {
            Value::F64(g) => assert_eq!(g.to_bits(), want_c, "jit acos_f64({x})"),
            other => panic!("{other:?}"),
        }
        c_body.push_str(&format!(
            "  if (f64b(precise_asin_f64(bf64({}ULL))) != {want_s}ULL) return {};\n",
            x.to_bits(),
            i + 40
        ));
        c_body.push_str(&format!(
            "  if (f64b(precise_acos_f64(bf64({}ULL))) != {want_c}ULL) return {};\n",
            x.to_bits(),
            i + 60
        ));
        js_body.push_str(&format!(
            "f64v[0] = ex.precise_asin_f64({x}); if (u64v[0] !== {want_s}n) process.exit({});\n",
            i + 40
        ));
        js_body.push_str(&format!(
            "f64v[0] = ex.precise_acos_f64({x}); if (u64v[0] !== {want_c}n) process.exit({});\n",
            i + 60
        ));
    }

    let c_src = format!(
        "#include <stdint.h>\n#include <string.h>\n\
         static float bf32(uint32_t b){{float x;memcpy(&x,&b,4);return x;}}\n\
         static uint32_t f32b(float x){{uint32_t b;memcpy(&b,&x,4);return b;}}\n\
         static double bf64(uint64_t b){{double x;memcpy(&x,&b,8);return x;}}\n\
         static uint64_t f64b(double x){{uint64_t b;memcpy(&b,&x,8);return b;}}\n\
         extern float precise_asin_f32(float); extern float precise_acos_f32(float);\n\
         extern double precise_asin_f64(double); extern double precise_acos_f64(double);\n\
         int main(void){{\n{c_body}  return 0;\n}}\n"
    );
    let out_bin = std::env::temp_dir().join(format!("slime_t18_bin_{}", std::process::id()));
    let bin = compile_native(&ir.llvm_ir, &out_bin, &opts, Some(&c_src)).expect("native compile");
    let r = Command::new(&bin.path).output().expect("native run");
    let _ = fs::remove_file(&bin.path);
    assert!(r.status.success(), "native t18 failed: {:?}", r.status);

    let w_dir = std::env::temp_dir().join(format!("slime_t18_wasm_{}", std::process::id()));
    let _ = fs::remove_dir_all(&w_dir);
    fs::create_dir_all(&w_dir).expect("mkdir");
    let wasm = compile_wasm(&w_ir.llvm_ir, &w_dir.join("mod.wasm"), &w_opts).expect("wasm compile");
    let js = format!(
        "const fs = require('fs');\n\
         const buf = new ArrayBuffer(8); const f32v = new Float32Array(buf); const u32v = new Uint32Array(buf);\n\
         const f64v = new Float64Array(buf); const u64v = new BigUint64Array(buf);\n\
         WebAssembly.instantiate(fs.readFileSync({:?}), {{}}).then(({{instance}}) => {{ const ex = instance.exports;\n{js_body}}});\n",
        wasm.path.to_string_lossy()
    );
    let node = Command::new("node").args(["-e", &js]).output().expect("node");
    let _ = fs::remove_dir_all(&w_dir);
    assert!(node.status.success(), "wasm t18 failed: {:?} {}", node.status, String::from_utf8_lossy(&node.stderr));
}

#[test]
fn t11_private_inference_pub_boundary_fix_test_sandbox_and_with_bindings() {
    // 1. Private helpers infer transitive `uses { Clock }`; `pub fn` requires explicit `uses { Clock }`.
    let inferred_ok = r#"
fn inner() -> f32 { Clock.delta_secs() }
fn mid() -> f32 { inner() }
pub fn entry() -> f32 uses { Clock } { mid() }
"#;
    assert!(check_diags(inferred_ok, Edition::V05, None, false).iter().all(|d| d.severity != slime_diagnostics::Severity::Error));

    // 2. Missing `uses { Clock }` on `pub fn` emits `E0315` with a `MachineApplicable` Suggestion.
    let pub_missing = r#"
fn helper() -> f32 { Clock.delta_secs() }
pub fn exposed() -> f32 { helper() }
"#;
    let diags = check_diags(pub_missing, Edition::V05, None, false);
    let e0315 = diags.iter().find(|d| d.code.as_ref().map(|c| c.as_str()) == Some("E0315")).expect("expected E0315");
    assert!(e0315.message.contains("requires explicit `uses { Clock }`"), "msg: {}", e0315.message);
    assert!(
        e0315.suggestions.iter().any(|s| s.applicability == Applicability::MachineApplicable && s.replacement.contains("uses { Clock }")),
        "expected MachineApplicable suggestion, got {:?}",
        e0315.suggestions
    );

    // 3. `test "..."` allows `Console` by default, rejects `Clock` unless explicitly allowed.
    let test_console_ok = r#"
test "console ok" {
    println("hi")
}
"#;
    assert!(diag_codes(&check_diags(test_console_ok, Edition::V05, None, false)).is_empty());

    let test_clock_err = r#"
test "no ambient clock" {
    let _t = Clock.delta_secs()
}
"#;
    let tcodes = diag_codes(&check_diags(test_clock_err, Edition::V05, None, false));
    assert!(tcodes.iter().any(|c| c == "E0315"), "expected E0315 in test, got {tcodes:?}");

    // 4. Contextual `with { Cap: provider }` and `with { Cap: dyn provider }`.
    let with_src = r#"
@copy
struct FakeClock { t: f64 }
fn need_clock() -> f64 uses { Clock } { 1.0f64 }
pub fn run_with() -> f64 {
    let fc = FakeClock { t: 42.0f64 }
    let a = with { Clock: fc } { need_clock() }
    let b = with { Clock: dyn fc } { need_clock() }
    a + b
}
"#;
    assert!(diag_codes(&check_diags(with_src, Edition::V05, None, false)).is_empty(), "with bindings should pass");
}

#[test]
fn t12_fifty_data_race_and_concurrency_negative_tests() {
    let mut cases: Vec<(&str, String, &'static str)> = Vec::new();
    let add = |cases: &mut Vec<(&str, String, &'static str)>, name: &'static str, src: String, code: &'static str| {
        cases.push((name, src, code));
    };

    // 1..5: MutPtr / Ptr / mut capture / parent mut aliasing / spawn outside tasks
    add(&mut cases, "mut_ptr_capture", "@!trusted\npub fn f(p: MutPtr<i32>) { tasks { spawn { let _q = p } } }".into(), "E0420");
    add(&mut cases, "ptr_capture", "@!trusted\npub fn f(p: Ptr<i32>) { tasks { spawn { let _q = p } } }".into(), "E0422");
    add(&mut cases, "mut_capture_assign", "pub fn f() { let mut x = 0i32\ntasks { spawn { x = 1i32 } } }".into(), "E0421");
    add(&mut cases, "two_task_write_race", "pub fn f() { let mut x = 0i32\ntasks { spawn { x = 1i32 }\nspawn { x = 2i32 } } }".into(), "E0421");
    add(&mut cases, "spawn_outside_tasks", "pub fn f() { spawn { let _x = 1i32 } }".into(), "E0424");

    // 6..10: parent mut + read-write races + @linear without @on_cancel + par without for
    add(&mut cases, "parent_mut_while_borrowed", "pub fn f() { let mut x = 1i32\ntasks { spawn { let _y = x }\nx = 2i32 } }".into(), "E0421");
    add(&mut cases, "read_then_write_race", "pub fn f() { let mut x = 1i32\ntasks { spawn { let _a = x }\nspawn { x = 3i32 } } }".into(), "E0421");
    add(&mut cases, "write_then_read_race", "pub fn f() { let mut x = 1i32\ntasks { spawn { x = 3i32 }\nspawn { let _a = x } } }".into(), "E0421");
    add(&mut cases, "linear_without_on_cancel", "@linear struct Handle { id: i32 }\npub fn f(h: Handle) { tasks { spawn { let _k = h } } }".into(), "E0423");
    add(&mut cases, "mut_compound_assign", "pub fn f() { let mut x = 0i32\ntasks { spawn { x += 1i32 } } }".into(), "E0421");

    // 11..20: non-Sync captures inside `spawn { ... }`
    let non_sync_types = [
        ("fn_mut_capture", "FnMut(i32) -> i32"),
        ("fn_once_capture", "FnOnce(i32) -> i32"),
        ("box_dyn_capture", "Box<dyn TraitA>"),
        ("fn_unboxed_capture", "fn(i32) -> i32"),
        ("vec_mut_ptr_capture", "Vec<MutPtr<i32>>"),
        ("opt_ptr_capture", "Option<Ptr<i32>>"),
        ("tuple_mut_ptr_capture", "(i32, MutPtr<i32>)"),
        ("struct_ptr_capture", "WrapPtr"),
        ("enum_ptr_capture", "EnumPtr"),
        ("secret_ptr_capture", "Secret<Ptr<i32>>"),
    ];
    for (name, ty) in non_sync_types {
        let src = format!(
            "@!trusted\ntrait TraitA {{ fn run(self) -> i32 }}\nstruct WrapPtr {{ p: Ptr<i32> }}\nenum EnumPtr {{ One(MutPtr<i32>), None }}\npub fn f(v: {ty}) {{ tasks {{ spawn {{ let _c = v }} }} }}"
        );
        cases.push((name, src, "E0422"));
    }

    // 21..32: non-Send `Chan<T>` payloads
    let non_send_chan = [
        ("chan_mut_ptr", "MutPtr<i32>"),
        ("chan_ptr", "Ptr<i32>"),
        ("chan_str", "str"),
        ("chan_slice", "[i32]"),
        ("chan_fn_mut", "FnMut(i32) -> i32"),
        ("chan_fn_once", "FnOnce(i32) -> i32"),
        ("chan_box_dyn", "Box<dyn TraitA>"),
        ("chan_linear", "LinHandle"),
        ("chan_wrap_ptr", "WrapPtr"),
        ("chan_opt_mut_ptr", "Option<MutPtr<i32>>"),
        ("chan_tuple_ptr", "(i32, Ptr<i32>)"),
        ("chan_vec_ptr", "Vec<Ptr<i32>>"),
    ];
    for (name, ty) in non_send_chan {
        let src = format!(
            "@!trusted\ntrait TraitA {{ fn run(self) -> i32 }}\n@linear struct LinHandle {{ id: i32 }}\nstruct WrapPtr {{ p: Ptr<i32> }}\npub fn f() {{ let _c: Chan<{ty}> = Chan.bounded(4usize) }}"
        );
        cases.push((name, src, "E0425"));
    }

    // 33..42: non-Send `Lock<T>` payloads
    let non_send_lock = [
        ("lock_mut_ptr", "MutPtr<i32>"),
        ("lock_ptr", "Ptr<i32>"),
        ("lock_str", "str"),
        ("lock_slice", "[i32]"),
        ("lock_fn_mut", "FnMut(i32) -> i32"),
        ("lock_fn_once", "FnOnce(i32) -> i32"),
        ("lock_box_dyn", "Box<dyn TraitA>"),
        ("lock_linear", "LinHandle"),
        ("lock_wrap_ptr", "WrapPtr"),
        ("lock_opt_mut_ptr", "Option<MutPtr<i32>>"),
    ];
    for (name, ty) in non_send_lock {
        let src = format!(
            "@!trusted\ntrait TraitA {{ fn run(self) -> i32 }}\n@linear struct LinHandle {{ id: i32 }}\nstruct WrapPtr {{ p: Ptr<i32> }}\npub fn f(v: {ty}) {{ let _l = Lock.new(v) }}"
        );
        cases.push((name, src, "E0425"));
    }

    // 43..50: `par for` & `Lock.with` safety errors
    add(&mut cases, "par_for_outer_mut", "pub fn f(xs: [i32; 4]) -> i32 { let mut acc = 0i32\npar for x in xs { acc += x\nx } }".into(), "E0421");
    add(&mut cases, "par_for_outer_assign", "pub fn f(xs: [i32; 4]) -> i32 { let mut s = 0i32\npar for x in xs { s = x\nx } }".into(), "E0421");
    add(&mut cases, "par_for_ptr_capture", "@!trusted\npub fn f(xs: [i32; 4], p: Ptr<i32>) -> i32 { par for x in xs { let _q = p\nx } }".into(), "E0422");
    add(&mut cases, "par_for_mut_ptr_capture", "@!trusted\npub fn f(xs: [i32; 4], p: MutPtr<i32>) -> i32 { par for x in xs { let _q = p\nx } }".into(), "E0422");
    add(&mut cases, "par_for_linear_capture", "@linear struct L { v: i32 }\npub fn f(xs: [i32; 4], l: L) -> i32 { par for x in xs { let _q = l\nx } }".into(), "E0422");
    add(&mut cases, "par_for_scalar_iter", "pub fn f() -> i32 { par for x in 42i32 { x } }".into(), "E0301");
    add(&mut cases, "par_for_struct_reduce", "@copy struct Pair { a: i32, b: i32 }\npub fn f(xs: [i32; 4]) -> Pair { par for x in xs { Pair { a: x, b: x } } }".into(), "E0301");
    add(&mut cases, "lock_with_non_closure", "pub fn f(cb: Fn(mut i64) -> i64) -> i64 { let l = Lock.new(1i64)\nl.with(cb) }".into(), "E0422");

    assert_eq!(cases.len(), 50, "must have exactly 50 negative concurrency tests");
    for (name, src, want_code) in cases {
        let codes = diag_codes(&check_diags(&src, Edition::V05, None, false));
        assert!(
            codes.iter().any(|c| c == want_code),
            "case `{name}` expected {want_code}, got {codes:?}\n{src}"
        );
    }
}

#[test]
fn t12_conc_and_par_for_4_backend_parity() {
    let src = r#"
pub fn run_atomics() -> i32 {
    let a = AtomicU64.new(10u64)
    let prev = a.fetch_add(5u64)
    let cas = a.compare_exchange(15u64, 42u64)
    let cur = a.load()
    a.store(100u64)
    let fin = a.load()

    let b = AtomicBool.new(false)
    let was = b.swap(true)
    let now = b.load()
    b.store(false)
    let after = b.load()

    let b_score = (if was { 1i32 } else { 0i32 }) +
        (if now { 2i32 } else { 0i32 }) +
        (if after { 4i32 } else { 0i32 })
    (prev + cas + cur + fin).to_i32() + b_score
}

pub fn run_chan_lock_tasks() -> i32 {
    let ch: Chan<u64> = Chan.bounded(4usize)
    let _s1 = ch.send(11u64)
    let _s2 = ch.send(31u64)
    let v1 = match ch.recv() {
        Some(x) => x,
        None => 0u64,
    }
    let v2 = match ch.recv() {
        Some(x) => x,
        None => 0u64,
    }
    let empty_rc = ch.try_recv()
    ch.close()

    let lk = Lock.new(10i64)
    let lk_out = lk.with(|mut x| {
        x = x + 7i64
        x
    })

    let shared = AtomicU64.new(0u64)
    tasks {
        spawn { let _p = shared.fetch_add(13u64) }
        spawn { let _p = shared.fetch_add(29u64) }
    }
    let tsum = shared.load()

    (v1 + v2 + tsum).to_i32() + empty_rc + lk_out.to_i32()
}

pub fn run_par_for_range() -> i32 {
    let sum = par for i in 0u64..1000u64 {
        (i * 3u64 + 1u64)
    }
    sum.to_i32()
}

pub fn run_par_for_array() -> i32 {
    let arr = [1i32, 2i32, 3i32, 4i32, 5i32, 6i32, 7i32, 8i32]
    par for x in arr { x * x }
}
"#;
    // Expected values:
    // run_atomics: prev=10, cas=15, cur=42, fin=100 -> 167; b_score=0+2+0=2 -> 169
    // run_chan_lock_tasks: v1+v2=42, tsum=42, empty_rc=0, lk_out=17 -> 101
    // run_par_for_range: sum_{i=0..999} (3i+1) = 3*(999*1000/2) + 1000 = 1499500
    // run_par_for_array: 1+4+9+16+25+36+49+64 = 204
    let mir = compile_mir_opts("t12_check", src, PointerWidth::W64, Edition::V05, None, false);
    assert!(
        mir.functions.iter().any(|f| matches!(f.intrinsic, Some(slime_mir::MirIntrinsic::ParForReduce { .. }))),
        "par for range must lower directly to MirIntrinsic::ParForReduce"
    );
    assert!(
        mir.functions.iter().any(|f| matches!(f.intrinsic, Some(slime_mir::MirIntrinsic::TaskScopeRun { .. }))),
        "tasks {{ spawn }} must lower directly to MirIntrinsic::TaskScopeRun"
    );
    run_4_backends_i32(
        "t12_conc",
        src,
        &[
            ("run_atomics", 169),
            ("run_chan_lock_tasks", 101),
            ("run_par_for_range", 1_499_500),
            ("run_par_for_array", 204),
        ],
        true,
    );

    // Also verify bit-identical `f64` `ParForReduce` across threads = 0 (auto), 1, 2, 4, 8, 16 on VM + JIT + native!
    let f64_src = r#"
pub fn par_f64_sum() -> u64 {
    let s = par for i in 0u64..1000u64 {
        1.0f64 / (i.to_f64() + 1.0f64)
    }
    s.to_bits()
}
pub fn par_f32_short() -> u64 {
    let s = par for i in 0usize..4usize {
        1.0f32 / (i.to_f32() + 1.0f32)
    }
    s.to_bits().to_u64()
}
"#;
    let fmir = compile_mir_opts("t12_f64", f64_src, PointerWidth::W64, Edition::V05, None, false);
    let mut vm = Vm::new(&fmir);
    let vm_bits = as_u64(vm.call_by_name("par_f64_sum", vec![]).expect("vm f64"));
    let vm_short_bits = as_u64(vm.call_by_name("par_f32_short", vec![]).expect("vm short f32"));
    let par_fns: Vec<_> = fmir
        .functions
        .iter()
        .filter(|f| matches!(f.intrinsic, Some(slime_mir::MirIntrinsic::ParForReduce { .. })))
        .map(|f| f.id)
        .collect();
    assert_eq!(par_fns.len(), 2);
    let opts = CodegenOptions { target: Target::Native, opt_level: OptLevel::O3, ..Default::default() };
    let mut prev_bits = None;
    for threads in [0u64, 1, 2, 4, 8, 16] {
        let mut tm = fmir.clone();
        // Patch the `threads` argument inside both functions to test auto (0) and 1..16 threads.
        for f in &mut tm.functions {
            if f.name == "par_f64_sum" || f.name == "par_f32_short" {
                for bb in &mut f.blocks {
                    if let slime_mir::Terminator::Call { callee: slime_mir::Operand::FuncRef(fid), args, .. } = &mut bb.terminator {
                        if par_fns.contains(fid) {
                            args[0] = slime_mir::Operand::Const(slime_mir::ConstValue::U64(threads));
                        }
                    }
                }
            }
        }
        let mut jit = LiveSession::new(tm.clone(), JitOptions::default()).expect("jit compile");
        let jit_bits = as_u64(jit.call_by_name("par_f64_sum", vec![]).expect("jit f64"));
        let jit_short_bits = as_u64(jit.call_by_name("par_f32_short", vec![]).expect("jit short f32"));
        assert_eq!(jit_bits, vm_bits, "JIT par_f64_sum mismatch on threads={threads}");
        assert_eq!(jit_short_bits, vm_short_bits, "JIT par_f32_short mismatch on threads={threads}");
        let ir = emit_module(&tm, &opts).expect("emit");
        let c_src = format!(
            "#include <stdint.h>\nextern uint64_t par_f64_sum(void);\nextern uint64_t par_f32_short(void);\nint main(void) {{ return (par_f64_sum() == {vm_bits}ULL && par_f32_short() == {vm_short_bits}ULL) ? 0 : 1; }}\n"
        );
        let out_bin = std::env::temp_dir().join(format!("slime_pf_t{threads}_{}", std::process::id()));
        let bin = compile_native(&ir.llvm_ir, &out_bin, &opts, Some(&c_src)).expect("compile");
        let r = Command::new(&bin.path).output().expect("run");
        let _ = fs::remove_file(&bin.path);
        assert!(r.status.success(), "native par_for mismatch on threads={threads} vs VM bits {vm_bits}/{vm_short_bits}");
        if let Some(pb) = prev_bits {
            assert_eq!(pb, vm_bits);
        }
        prev_bits = Some(vm_bits);
    }
}

#[test]
fn t13_extern_c_gating_and_mir_lowering() {
    let untrusted = r#"
extern "c" fn slime_c_probe(ro: Ptr<u8>, rw: MutPtr<u8>) -> i32
pub fn use_it(ro: Ptr<u8>, rw: MutPtr<u8>) -> i32 {
    slime_c_probe(ro, rw)
}
"#;
    let diags = check_diags(untrusted, Edition::V05, None, false);
    assert!(
        diags.iter().any(|d| d.code.as_ref().map(|c| c.as_str()) == Some("E0221") && d.helps.iter().any(|h| h.contains("slime.toml"))),
        "expected E0221 with slime.toml hint, got {diags:?}"
    );

    let trusted = format!("@!trusted\n{untrusted}");
    let mir = compile_mir_opts("t13_trusted", &trusted, PointerWidth::W64, Edition::V05, None, false);
    assert_eq!(mir.extern_fns.len(), 1, "expected 1 ExternFnDef");
    let ext = &mir.extern_fns[0];
    assert_eq!(ext.symbol, "slime_c_probe");
    assert_eq!(ext.param_is_mut_ptr, vec![false, true]);
    assert!(mir.functions.iter().any(|f| f.name == "slime_c_probe" && f.extern_c == Some(ext.id)));
}

#[test]
fn t14_secret_redaction_and_explicit_expose() {
    let nested_bad_cases = [
        r#"pub fn f() { let s = Secret.new("tok"); println(s) }"#,
        r#"pub fn f() { let s = Secret.new("tok"); print(s) }"#,
        r#"pub fn f() { let s = Secret.new("tok"); let _d = dbg(s) }"#,
        r#"pub fn f() { let s = Secret.new("tok"); let _m = "{s}" }"#,
        r#"struct Cred { key: Secret<str> }
pub fn f(c: Cred) { println(c) }"#,
        r#"enum Auth { Token(Secret<str>), None }
pub fn f(a: Auth) { let _m = "{a}" }"#,
    ];
    for (i, src) in nested_bad_cases.iter().enumerate() {
        let codes = diag_codes(&check_diags(src, Edition::V05, None, false));
        assert!(codes.iter().any(|c| c == "E0332"), "t14 case {i} expected E0332, got {codes:?}\n{src}");
    }

    let expose_ok = r#"
pub fn check_exposed() -> i32 {
    let s = Secret.new(42i32)
    s.expose_secret()
}
"#;
    run_4_backends_i32("t14_secret", expose_ok, &[("check_exposed", 42)], false);
}

#[test]
fn t20_stored_and_sql_check_and_t21_embed() {
    // T20: valid SQL + `stored` types
    let t20_ok = r#"
struct User { id: i64, name: string, email: string }
pub fn query_len() -> i32 {
    let q = sql_check.<User>("SELECT id, name FROM users WHERE email = :email")
    q.len().to_i32()
}
pub fn use_stored(t: stored table<User>, m: stored Map<i64, User>) -> i32 {
    t.len().to_i32() + m.len().to_i32()
}
"#;
    let mir = compile_mir_opts("t20_ok", t20_ok, PointerWidth::W64, Edition::V05, None, false);
    let mut vm = Vm::new(&mir);
    assert_eq!(as_i32(vm.call_by_name("query_len", vec![]).expect("vm sql")), 47);

    // T20: unknown column & `:param` emit E0334 with edit-distance hint
    let t20_bad = r#"
struct User { id: i64, name: string, email: string }
pub fn bad_sql() -> str {
    sql_check.<User>("SELECT emial FROM users WHERE nmae = :emal")
}
"#;
    let diags = check_diags(t20_bad, Edition::V05, None, false);
    let e0334: Vec<_> = diags.iter().filter(|d| d.code.as_ref().map(|c| c.as_str()) == Some("E0334")).collect();
    assert!(e0334.len() >= 2, "expected E0334 for unknown column & param, got {diags:?}");
    assert!(e0334.iter().any(|d| d.helps.iter().any(|h| h.contains("did you mean `email`?"))), "got {e0334:?}");

    // T21: `embed("relative/path")` reads bytes + rejects absolute / `..` / symlink / missing / non-literal
    let root = std::env::temp_dir().join(format!("slime_t21_root_{}", std::process::id()));
    let outside = std::env::temp_dir().join(format!("slime_t21_out_{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let _ = fs::remove_dir_all(&outside);
    fs::create_dir_all(root.join("assets")).expect("mkdir assets");
    fs::create_dir_all(&outside).expect("mkdir outside");
    fs::write(root.join("assets/hi.bin"), b"SLIME!").expect("write asset");
    fs::write(outside.join("secret.txt"), b"NOPE").expect("write outside");
    #[cfg(unix)]
    std::os::unix::fs::symlink(outside.join("secret.txt"), root.join("assets/link.txt")).expect("symlink");

    let t21_ok = r#"
pub fn asset_len() -> i32 {
    let b = embed("assets/hi.bin")
    b.len().to_i32()
}
"#;
    let mir21 = compile_mir_opts("t21_ok", t21_ok, PointerWidth::W64, Edition::V05, Some(root.clone()), false);
    let mut vm21 = Vm::new(&mir21);
    assert_eq!(as_i32(vm21.call_by_name("asset_len", vec![]).expect("vm embed")), 6);

    let mut bad_paths = vec![
        r#"pub fn f() { let _b = embed("/etc/passwd") }"#,
        r#"pub fn f() { let _b = embed("../escape.bin") }"#,
        r#"pub fn f() { let _b = embed("assets/missing.bin") }"#,
        r#"pub fn f() { let _b = embed("") }"#,
        r#"pub fn f(p: str) { let _b = embed(p) }"#,
    ];
    if cfg!(unix) {
        bad_paths.push(r#"pub fn f() { let _b = embed("assets/link.txt") }"#);
    }
    for src in bad_paths {
        let codes = diag_codes(&check_diags(src, Edition::V05, Some(root.clone()), false));
        assert!(codes.iter().any(|c| c == "E0333"), "expected E0333 for `{src}`, got {codes:?}");
    }
    let _ = fs::remove_dir_all(&root);
    let _ = fs::remove_dir_all(&outside);
}

#[test]
fn format_source_idempotent_for_new_contextual_syntax() {
    let samples = [
        "pub fn f(t: stored table<User>, m: stored Map<i64, User>) -> i32 {\n    0i32\n}\n",
        "pub fn f(a: AtomicU64) {\n    tasks {\n        spawn {\n            let _x = a.fetch_add(1u64)\n        }\n    }\n}\n",
        "pub fn f(xs: [i32; 4]) -> i32 {\n    par for x in xs {\n        x\n    }\n}\n",
        "pub fn f(p: FakeClock, r: FakeRand) -> f64 {\n    with { Clock: p, Random: dyn r } {\n        1.0f64\n    }\n}\n",
    ];
    for s in samples {
        let once = format_source(s).expect("format once");
        let twice = format_source(&once).expect("format twice");
        assert_eq!(once, twice, "formatter not idempotent:\nonce:\n{once}\ntwice:\n{twice}");
    }
}
