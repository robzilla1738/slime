//! Focused Q03 parity checks for float-to-integer method casts (`to_i32`, `to_i64`, `to_u64`).

use slime_cranelift::{JitOptions, LiveSession};
use slime_diagnostics::FileId;
use slime_lower::compile_to_gpu;
use slime_syntax::Edition;
use slime_vm::{NullCapabilities, Value, Vm};

#[test]
fn float_to_int_methods_agree_across_vm_jit_and_gpu() {
    let src = r#"
pub fn f32_to_i32(x: f32) -> i32 { x.to_i32() }
pub fn f32_trunc_i32(x: f32) -> i32 { x.trunc_i32() }
pub fn f64_to_i32(x: f64) -> i32 { x.to_i32() }
pub fn f32_to_i64(x: f32) -> i64 { x.to_i64() }
pub fn f64_to_i64(x: f64) -> i64 { x.to_i64() }
pub fn f32_to_u64(x: f32) -> u64 { x.to_u64() }
pub fn f64_to_u64(x: f64) -> u64 { x.to_u64() }
"#;
    let parsed = slime_syntax::parse_with_edition(FileId(0), src, Edition::V05);
    assert!(!parsed.diagnostics.has_errors(), "{:?}", parsed.diagnostics);
    let hir = slime_hir::lower_module(slime_hir::ModuleId(0), &parsed.module);
    assert!(!hir.diagnostics.has_errors(), "{:?}", hir.diagnostics);
    let check = slime_check::check_module(&hir);
    assert!(!check.diagnostics.has_errors(), "{:?}", check.diagnostics);
    let mir = slime_lower::lower_to_mir("q03_casts", &hir, &check).expect("MIR lowering");

    let mut jit = LiveSession::new(mir.clone(), JitOptions::default()).expect("create JIT");
    let fn_id = |name: &str| mir.func_by_name(name).unwrap_or_else(|| panic!("missing {name}")).id;

    let call_vm = |name: &str, args: Vec<Value>| {
        let mut vm = Vm::new(&mir);
        vm.call(fn_id(name), args, &mut NullCapabilities, None)
    };
    let call_jit = |jit: &mut LiveSession, name: &str, args: Vec<Value>| {
        jit.call(fn_id(name), args, &mut NullCapabilities)
    };

    for x in [0.0f32, -0.0f32, 3.7f32, -42.9f32, 16_777_216.0f32] {
        let vm_to = call_vm("f32_to_i32", vec![Value::F32(x)]).expect("vm f32_to_i32");
        let vm_tr = call_vm("f32_trunc_i32", vec![Value::F32(x)]).expect("vm f32_trunc_i32");
        let jit_to = call_jit(&mut jit, "f32_to_i32", vec![Value::F32(x)]).expect("jit f32_to_i32");
        assert_eq!(vm_to, vm_tr, "to_i32 must match trunc_i32 for {x}");
        assert_eq!(vm_to, jit_to, "VM/JIT mismatch for f32_to_i32({x})");
    }

    for (x, want) in [
        (0.0f64, 0u64),
        (-0.0f64, 0u64),
        (42.9f64, 42u64),
        (9_223_372_036_854_775_808.0f64, 1u64 << 63),
        (18_446_744_073_709_549_568.0f64, 18_446_744_073_709_549_568u64),
    ] {
        let vm_got = call_vm("f64_to_u64", vec![Value::F64(x)]).expect("vm f64_to_u64");
        let jit_got = call_jit(&mut jit, "f64_to_u64", vec![Value::F64(x)]).expect("jit f64_to_u64");
        assert_eq!(vm_got, Value::U64(want), "vm f64_to_u64({x})");
        assert_eq!(jit_got, Value::U64(want), "jit f64_to_u64({x})");
    }

    for (name, arg, want) in [
        ("f32_to_u64", Value::F32(16_777_216.0), Value::U64(16_777_216)),
        ("f64_to_i32", Value::F64(-17.9), Value::I32(-17)),
        ("f64_to_i64", Value::F64(-99.5), Value::I64(-99)),
        ("f32_to_i64", Value::F32(123.75), Value::I64(123)),
    ] {
        assert_eq!(call_vm(name, vec![arg.clone()]).expect("vm"), want, "vm {name}");
        assert_eq!(call_jit(&mut jit, name, vec![arg]).expect("jit"), want, "jit {name}");
    }

    // Negative controls: out-of-range, negative fractional (-0.5), NaN, and Inf must trap.
    for bad in [
        -0.5f64,
        -1.0f64,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        18_446_744_073_709_551_616.0f64,
    ] {
        assert!(
            call_vm("f64_to_u64", vec![Value::F64(bad)]).is_err(),
            "vm f64_to_u64({bad}) must trap IntegerOverflow"
        );
        assert!(
            call_jit(&mut jit, "f64_to_u64", vec![Value::F64(bad)]).is_err(),
            "jit f64_to_u64({bad}) must trap IntegerOverflow"
        );
    }

    // GPU shader lowering must accept `f32.to_i32()` identically to `f32.trunc_i32()`.
    let gpu_src = r#"
@gpu(fragment)
pub fn main(@location(0) x: f32) -> @location(0) f32 {
    x.to_i32().to_f32()
}
"#;
    let gpu_mod = compile_to_gpu("q03_gpu", gpu_src).unwrap_or_else(|d| {
        panic!(
            "GPU lowering rejected f32.to_i32(): {}",
            d.iter().map(|d| d.message.clone()).collect::<Vec<_>>().join("; ")
        )
    });
    assert!(!gpu_mod.functions.is_empty(), "expected lowered GPU function");
}
