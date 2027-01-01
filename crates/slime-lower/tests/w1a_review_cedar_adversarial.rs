//! Blind adversarial review tests for Wave 1A (`Q03` float->int casts,
//! `D06` nested/inline `@when mod` pruning, and `L12` console effect inference).

use slime_cranelift::{TieredOptions, TieredSession};
use slime_lower::compile_to_mir;
use slime_vm::{Value, Vm};

fn run_vm_and_jit(src: &str, fn_name: &str, args: Vec<Value>) -> (Result<Value, String>, Result<Value, String>) {
    let module = compile_to_mir("w1a_cedar", src).unwrap_or_else(|d| {
        panic!("{}", d.iter().map(|d| format!("{:?}: {}", d.code, d.message)).collect::<Vec<_>>().join("\n"))
    });
    let mut vm = Vm::new(&module);
    let vm_res = vm.call_by_name(fn_name, args.clone()).map_err(|e| format!("{e:?}"));
    let mut jit = TieredSession::new_verified(module, TieredOptions { call_threshold: 0, ..TieredOptions::default() })
        .expect("tiered jit");
    let jit_res = jit.call_by_name(fn_name, args).map_err(|e| format!("{e:?}"));
    (vm_res, jit_res)
}

#[test]
fn q03_float_to_int_boundary_values_and_traps_across_vm_and_jit() {
    let src = r#"
pub fn f64_to_u64(x: f64) -> u64 { x.to_u64() }
pub fn f32_to_u64(x: f32) -> u64 { x.to_u64() }
pub fn f64_to_i32(x: f64) -> i32 { x.to_i32() }
pub fn f32_to_i32(x: f32) -> i32 { x.to_i32() }
pub fn f64_to_i64(x: f64) -> i64 { x.to_i64() }
pub fn f32_to_i64(x: f32) -> i64 { x.to_i64() }
"#;
    // Valid boundary cases: exact agreement across VM and Cranelift JIT.
    let ok_f64_u64: [(f64, u64); 5] = [
        (0.0, 0),
        (-0.0, 0),
        (42.9, 42),
        (9_223_372_036_854_775_808.0, 1u64 << 63),
        (18_446_744_073_709_549_568.0, u64::MAX - 2047),
    ];
    for (inp, exp) in ok_f64_u64 {
        let (v, j) = run_vm_and_jit(src, "f64_to_u64", vec![Value::F64(inp)]);
        assert_eq!(v, Ok(Value::U64(exp)), "VM f64_to_u64({inp})");
        assert_eq!(j, Ok(Value::U64(exp)), "JIT f64_to_u64({inp})");
    }

    let ok_f32_u64: [(f32, u64); 4] = [
        (0.0, 0),
        (-0.0, 0),
        (42.9, 42),
        (9_223_372_036_854_775_808.0, 1u64 << 63),
    ];
    for (inp, exp) in ok_f32_u64 {
        let (v, j) = run_vm_and_jit(src, "f32_to_u64", vec![Value::F32(inp)]);
        assert_eq!(v, Ok(Value::U64(exp)), "VM f32_to_u64({inp})");
        assert_eq!(j, Ok(Value::U64(exp)), "JIT f32_to_u64({inp})");
    }

    let (vi, ji) = run_vm_and_jit(src, "f64_to_i32", vec![Value::F64(-42.9)]);
    assert_eq!(vi, Ok(Value::I32(-42)));
    assert_eq!(ji, Ok(Value::I32(-42)));
    let (vi32, ji32) = run_vm_and_jit(src, "f32_to_i32", vec![Value::F32(42.9)]);
    assert_eq!(vi32, Ok(Value::I32(42)));
    assert_eq!(ji32, Ok(Value::I32(42)));
    let (vi64, ji64) = run_vm_and_jit(src, "f64_to_i64", vec![Value::F64(-12345.9)]);
    assert_eq!(vi64, Ok(Value::I64(-12345)));
    assert_eq!(ji64, Ok(Value::I64(-12345)));
    let (vf32i64, jf32i64) = run_vm_and_jit(src, "f32_to_i64", vec![Value::F32(12345.75)]);
    assert_eq!(vf32i64, Ok(Value::I64(12345)));
    assert_eq!(jf32i64, Ok(Value::I64(12345)));

    // Trap / fail-closed cases for to_u64 (negative incl. -0.5, NaN, +/-Inf, 2^64).
    let bad_f64_u64 = [
        -0.5,
        -1.0,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        18_446_744_073_709_551_616.0,
    ];
    for inp in bad_f64_u64 {
        let (v, j) = run_vm_and_jit(src, "f64_to_u64", vec![Value::F64(inp)]);
        assert!(v.is_err(), "VM f64_to_u64({inp}) must trap, got {v:?}");
        assert!(j.is_err(), "JIT f64_to_u64({inp}) must trap, got {j:?}");
    }
    let bad_f32_u64: [f32; 5] = [-0.5, -1.0, f32::NAN, f32::INFINITY, 18_446_744_073_709_551_616.0];
    for inp in bad_f32_u64 {
        let (v, j) = run_vm_and_jit(src, "f32_to_u64", vec![Value::F32(inp)]);
        assert!(v.is_err(), "VM f32_to_u64({inp}) must trap, got {v:?}");
        assert!(j.is_err(), "JIT f32_to_u64({inp}) must trap, got {j:?}");
    }

    // Trap / fail-closed cases for to_i32 (i32::MAX + 1, i32::MIN - 1, NaN, Inf).
    for inp in [2_147_483_648.0, -2_147_483_649.0, f64::NAN, f64::INFINITY] {
        let (v, j) = run_vm_and_jit(src, "f64_to_i32", vec![Value::F64(inp)]);
        assert!(v.is_err(), "VM f64_to_i32({inp}) must trap, got {v:?}");
        assert!(j.is_err(), "JIT f64_to_i32({inp}) must trap, got {j:?}");
    }
    for inp in [1.0e20, -1.0e20, f64::NAN, f64::NEG_INFINITY] {
        let (v, j) = run_vm_and_jit(src, "f64_to_i64", vec![Value::F64(inp)]);
        assert!(v.is_err(), "VM f64_to_i64({inp}) must trap, got {v:?}");
        assert!(j.is_err(), "JIT f64_to_i64({inp}) must trap, got {j:?}");
    }
}

#[test]
fn d06_nested_when_mod_conjoins_and_prunes_dead_functions() {
    let src = r#"
@when(target.os == "none")
mod dead_outer {
    @when(target.os != "none")
    pub fn should_be_pruned_nested() -> i32 { 111 }

    mod dead_inner {
        pub fn should_be_pruned_deep() -> i32 { 222 }
    }
}

@when(target.os != "none")
mod live_outer {
    @when(target.os == "none")
    pub fn should_be_pruned_inner() -> i32 { 333 }

    @when(target.os != "none")
    pub fn should_survive() -> i32 { 444 }
}

pub fn entry() -> i32 {
    when target.os != "none" {
        live_outer.should_survive()
    } else {
        0
    }
}
"#;
    let module = compile_to_mir("d06_cedar", src).unwrap_or_else(|d| {
        panic!("{}", d.iter().map(|d| format!("{:?}: {}", d.code, d.message)).collect::<Vec<_>>().join("\n"))
    });
    let names: Vec<&str> = module.functions.iter().map(|f| f.name.as_str()).collect();
    assert!(!names.iter().any(|n| n.contains("should_be_pruned_nested")), "leaked nested: {names:?}");
    assert!(!names.iter().any(|n| n.contains("should_be_pruned_deep")), "leaked deep: {names:?}");
    assert!(!names.iter().any(|n| n.contains("should_be_pruned_inner")), "leaked inner: {names:?}");
    assert!(names.iter().any(|n| n.contains("should_survive")), "missing survivor: {names:?}");

    let mut vm = Vm::new(&module);
    assert_eq!(vm.call_by_name("entry", vec![]).expect("entry"), Value::I32(444));
}

#[test]
fn d06_multi_when_attrs_inside_dead_mod_must_not_leak_function() {
    let src = r#"
@when(target.os == "none")
mod dead_outer {
    @when(target.os == "macos" || target.os == "linux")
    @when(target.arch == "aarch64" || target.arch == "x86_64")
    pub fn sneaky_multi_when() -> i32 { 999 }
}

pub fn main() -> i32 { 0 }
"#;
    match compile_to_mir("d06_multi", src) {
        Err(_diags) => {
            // Failing closed with E0218 duplicate @when is completely valid.
        }
        Ok(module) => {
            let names: Vec<&str> = module.functions.iter().map(|f| f.name.as_str()).collect();
            assert!(
                !names.iter().any(|n| n.contains("sneaky_multi_when")),
                "dead_outer dropped its @when gate on multi-@when inner fn: {names:?}"
            );
        }
    }
}
