//! A task must charge nested frames cumulatively and release them on return.
#![cfg(any(windows, target_os = "macos", target_os = "linux"))]
use slime_cranelift::{CraneliftError, JitOptions, LiveSession};
use slime_lower::{compile_source_with_edition, lower_to_mir, verify_mir};
use slime_mir::{Span, TrapCode, Type};
use slime_syntax::Edition;
use slime_vm::Value;

#[test]
fn nested_fiber_calls_release_sequential_charges_and_recover_after_trap() {
    let source = r#"
fn leaf(x: u64) -> u64 { x + 1u64 }
fn sequential() -> u64 { leaf(18u64) + leaf(22u64) }
fn excessive() -> u64 { leaf(0u64) }
pub fn run_group(fail: bool) -> u64 {
    let result = AtomicU64.new(0u64)
    tasks {
        spawn {
            if fail {
                result.store(excessive())
            } else {
                result.store(sequential())
            }
        }
    }
    result.load()
}
"#;
    let (hir, check) = compile_source_with_edition(source, Edition::V05).expect("check");
    let mut m = lower_to_mir("nested", &hir, &check).expect("lower");
    for (name, kib) in [("leaf", 3328), ("sequential", 512), ("excessive", 3328)] {
        let f = m
            .functions
            .iter_mut()
            .find(|f| f.name == name)
            .expect("helper");
        f.add_local(
            "frame",
            Type::Array(Box::new(Type::U64), kib * 128),
            true,
            Span::synthetic(),
        );
    }
    verify_mir(&mut m).expect("verify");
    let mut jit = LiveSession::new(m, JitOptions::default()).expect("jit");
    for fail in [false, true, false] {
        let result = jit.call_by_name("run_group", vec![Value::Bool(fail)]);
        if fail {
            // Joining a failed child raises Panic with its status in operand 0.
            assert!(
                matches!(
                    result,
                    Err(CraneliftError::Trap {
                        code: TrapCode::Panic,
                        ..
                    })
                ),
                "{result:?}"
            );
            let detail = jit.last_trap().expect("task failure detail");
            assert_eq!(detail.val0, TrapCode::OutOfMemory as u64);
            assert!(detail.detail.contains("OutOfMemory"));
        } else {
            assert!(jit.last_trap().is_none());
            assert_eq!(result.expect("joined result"), Value::U64(42));
        }
    }
}
