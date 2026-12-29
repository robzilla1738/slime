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
    let (hir, checked) =
        compile_source_with_edition(source, Edition::V05).expect("check captured group");
    let mut module = lower_to_mir("scoped", &hir, &checked).expect("lower captured group");
    verify_mir(&mut module).expect("verify captured group");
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
            assert_eq!(answer.expect("run VM group"), Value::U64(5));
        }
        assert_eq!(vm.alloc_count, vm.free_count, "fail={fail}");
    }
}

#[test]
fn dynamic_jit_captures_release_in_success_and_failure_paths() {
    let mut jit = LiveSession::new(program(), JitOptions::default()).expect("compile JIT group");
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
            assert_eq!(answer.expect("run JIT group"), Value::U64(5));
        }
        assert_eq!(jit.alloc_count(), jit.free_count(), "fail={fail}");
    }
}

#[test]
fn a_join_does_not_inherit_an_earlier_deadlock_report() {
    let source = r#"
pub fn stop(stuck: bool) {
    let ch: Chan<u64> = Chan.bounded(1usize)
    tasks(max: 1u32) {
        spawn {
            if stuck {
                let _ = ch.recv_wait(18446744073709551615u64)
            } else { return 1i32 }
        }
    }
}
"#;
    let (hir, checked) = compile_source_with_edition(source, Edition::V05).expect("check group");
    let mut module = lower_to_mir("independent", &hir, &checked).expect("lower group");
    verify_mir(&mut module).expect("verify");
    let mut jit = LiveSession::new(module, JitOptions::default()).expect("compile");
    for stuck in [true, false, true] {
        let error = jit
            .call_by_name("stop", vec![Value::Bool(stuck)])
            .expect_err("join must fail");
        assert!(matches!(
            error,
            CraneliftError::Trap {
                code: TrapCode::Panic,
                ..
            }
        ));
        let detail = &jit.last_trap().expect("trap detail").detail;
        assert_eq!(detail.contains("recv_wait"), stuck, "{detail}");
    }
}

#[test]
fn vm_ready_set_refills_before_the_second_sibling_must_run() {
    let source = r#"
pub fn trace() -> u64 {
    let n = AtomicU64.new(0u64)
    tasks(max: 2u32, running: 1u32) {
        spawn { n.store(n.load() * 10u64 + 1u64) }
        spawn { n.store(n.load() * 10u64 + 2u64) }
        spawn { n.store(n.load() * 10u64 + 3u64) }
    }
    n.load()
}
"#;
    let (hir, checked) = compile_source_with_edition(source, Edition::V05).expect("check trace");
    let mut module = lower_to_mir("trace", &hir, &checked).expect("lower trace");
    verify_mir(&mut module).expect("verify trace");
    let mut schedule = slime_vm::TaskSchedule::default();
    let mut traces = Vec::new();
    loop {
        let mut vm = Vm::new(&module);
        let Value::U64(n) = vm
            .call_scheduled("trace", vec![], &mut schedule)
            .expect("trace")
        else {
            panic!("expected numeric trace");
        };
        traces.push(n);
        assert_eq!(vm.alloc_count, vm.free_count);
        if !schedule.advance() {
            break;
        }
    }
    traces.sort();
    assert_eq!(traces, [123, 132, 213, 231]);
}
