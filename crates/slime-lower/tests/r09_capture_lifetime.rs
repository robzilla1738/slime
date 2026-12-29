//! A queued dynamic capture belongs to its child even when that child never runs.
use slime_cranelift::{CraneliftError, JitOptions, LiveSession};
use slime_lower::{compile_source_with_edition, lower_to_mir, verify_mir};
use slime_mir::TrapCode;
use slime_syntax::Edition;
use slime_vm::{Value, Vm, VmError};

fn program() -> slime_mir::Module {
    let source = r#"
pub fn group(fail: bool) -> u64 {
    let n = AtomicU64.new(0u64)
    let inc = 1u64
    tasks(max: 3u32, running: 1u32) {
        spawn { if fail { return 1i32 } }
        spawn { let _ = n.fetch_add(inc + 1u64) }
        spawn { let _ = n.fetch_add(inc + 2u64) }
    }
    n.load()
}
"#;
    let (hir, checked) = compile_source_with_edition(source, Edition::V05).unwrap();
    let mut module = lower_to_mir("scoped", &hir, &checked).unwrap();
    verify_mir(&mut module).unwrap();
    module
}

#[test]
fn pending_vm_captures_release_even_when_first_child_fails() {
    let module = program();
    for fail in [false, true] {
        let mut vm = Vm::new(&module);
        let answer = vm.call_by_name("group", vec![Value::Bool(fail)]);
        if fail {
            assert!(matches!(
                answer,
                Err(VmError::Trap {
                    code: TrapCode::Panic,
                    ..
                })
            ));
        } else {
            assert_eq!(answer.unwrap(), Value::U64(5));
        }
        assert_eq!(vm.alloc_count, vm.free_count, "fail={fail}");
    }
}

#[test]
fn dynamic_jit_captures_release_in_success_and_failure_paths() {
    let mut jit = LiveSession::new(program(), JitOptions::default()).unwrap();
    for fail in [false, true, false] {
        let answer = jit.call_by_name("group", vec![Value::Bool(fail)]);
        if fail {
            assert!(matches!(
                answer,
                Err(CraneliftError::Trap {
                    code: TrapCode::Panic,
                    ..
                })
            ));
        } else {
            assert_eq!(answer.unwrap(), Value::U64(5));
        }
        assert_eq!(jit.alloc_count(), jit.free_count(), "fail={fail}");
    }
}
