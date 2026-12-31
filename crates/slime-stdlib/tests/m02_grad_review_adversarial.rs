//! Independent blind adversarial tests for `std/grad.slime` IEEE-754 parity.

use slime_check::PointerWidth;
use slime_lower::{compile_to_mir_for_target, BuildProfile};
use slime_mir::verify_all;
use slime_stdlib::get_module;
use slime_vm::Vm;

#[test]
fn adv_std_grad_dual_min_max_nan_and_signed_zero() {
    let grad = get_module("grad").expect("std.grad registered");
    let harness = format!(
        "{}\n\
        pub fn __adv_min_nan_rhs() -> f32 {{\n\
            let nan = 0.0 / 0.0\n\
            Dual.new(1.0, 5.0).min(Dual.new(nan, 9.0)).dot\n\
        }}\n\
        pub fn __adv_max_nan_rhs() -> f32 {{\n\
            let nan = 0.0 / 0.0\n\
            Dual.new(1.0, 5.0).max(Dual.new(nan, 9.0)).dot\n\
        }}\n\
        pub fn __adv_min_signed_zero() -> f32 {{\n\
            let neg0 = -0.0\n\
            Dual.new(0.0, 5.0).min(Dual.new(neg0, 9.0)).dot\n\
        }}\n\
        pub fn __adv_max_signed_zero() -> f32 {{\n\
            let neg0 = -0.0\n\
            Dual.new(neg0, 5.0).max(Dual.new(0.0, 9.0)).dot\n\
        }}\n",
        grad.source()
    );
    let mut mir = compile_to_mir_for_target("std_grad_adv", &harness, BuildProfile::Dev, PointerWidth::W64)
        .expect("harness compiles");
    verify_all(&mut mir).expect("harness MIR verifies");

    let run = |name: &str| -> f32 {
        let mut vm = Vm::new(&mir);
        match vm.call_by_name(name, Vec::new()).expect(name) {
            slime_vm::Value::F32(v) => v,
            other => panic!("expected f32 from {name}, got {other:?}"),
        }
    };

    assert_eq!(run("__adv_min_nan_rhs"), 5.0, "min(1.0, NaN) must keep self.dot");
    assert_eq!(run("__adv_max_nan_rhs"), 5.0, "max(1.0, NaN) must keep self.dot");
    assert_eq!(run("__adv_min_signed_zero"), 9.0, "min(+0.0, -0.0) picks -0.0 -> other.dot");
    assert_eq!(run("__adv_max_signed_zero"), 9.0, "max(-0.0, +0.0) picks +0.0 -> other.dot");
}
