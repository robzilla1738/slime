//! Executes `std/grad.slime` tests end-to-end on `slime-vm` and verifies
//! `@no_alloc`, zero capabilities, and strict IEEE-754 dual/checkpoint parity.

use slime_check::PointerWidth;
use slime_lower::{compile_to_mir_for_target, BuildProfile};
use slime_mir::verify_all;
use slime_stdlib::get_module;
use slime_vm::Vm;

#[test]
fn std_grad_executes_cleanly_on_vm_w32_and_w64() {
    let grad = get_module("grad").expect("std.grad module registered");
    for width in [PointerWidth::W32, PointerWidth::W64] {
        let mut mir = compile_to_mir_for_target("std_grad", grad.source(), BuildProfile::Dev, width)
            .expect("std.grad compiles");
        verify_all(&mut mir).expect("std.grad MIR verifies");
        let tests: Vec<String> = mir
            .functions
            .iter()
            .filter(|f| f.name.starts_with("__test_"))
            .map(|f| f.name.clone())
            .collect();
        assert!(!tests.is_empty(), "std.grad must carry inline tests");
        for name in tests {
            let mut vm = Vm::new(&mir);
            vm.call_by_name(&name, Vec::new())
                .unwrap_or_else(|e| panic!("{width:?} {name} failed: {e}"));
        }
    }
}
