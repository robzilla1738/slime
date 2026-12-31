//! The task's stack must admit legal frames and trap over-budget frames before entry.
#[allow(dead_code)]
#[path = "support/t11_t12_parity.rs"]
mod support;

use slime_check::{Edition, PointerWidth};
use slime_cranelift::{CraneliftError, JitOptions, LiveSession};
use slime_mir::{Span, Type, DEFAULT_MAX_STACK_BYTES, DEFAULT_TASK_STACK_INITIAL_BYTES};
use slime_vm::Value;

fn task_with_frame(bytes: usize) -> LiveSession {
    let source = r#"
fn payload() -> i32 { 73i32 }

pub fn run_task() -> i32 {
    let ch: Chan<i32> = Chan.bounded(1usize)
    tasks {
        spawn { let _ = ch.send(payload()) }
    }
    match ch.recv_wait(0u64) {
        RecvWaitResult.Item(v) => v,
        _ => 0i32,
    }
}
"#;
    let mut module = support::compile_mir_opts(
        "task_frame",
        source,
        PointerWidth::W64,
        Edition::V05,
        None,
        false,
    );
    let payload = module
        .functions
        .iter_mut()
        .find(|f| f.name == "payload")
        .expect("lowered child payload");
    payload.add_local(
        "buffer",
        Type::Array(Box::new(Type::U32), (bytes / 4) as _),
        false,
        Span::synthetic(),
    );
    slime_mir::verify_all(&mut module).expect("valid task with a padded frame");
    LiveSession::new(module, JitOptions::default()).expect("compile")
}

#[test]
fn task_grows_past_initial_stack_and_releases_each_frame() {
    let mut session = task_with_frame(DEFAULT_TASK_STACK_INITIAL_BYTES * 2);
    for _ in 0..3 {
        assert_eq!(
            session
                .call_by_name("run_task", vec![])
                .expect("legal child frame"),
            Value::I32(73)
        );
    }
}

#[test]
fn task_cannot_exceed_the_jit_stack_cap() {
    let mut session = task_with_frame(DEFAULT_MAX_STACK_BYTES as usize + 4096);
    let error = session
        .call_by_name("run_task", vec![])
        .expect_err("frame must exceed the JIT cap");
    assert!(
        matches!(&error, CraneliftError::Trap { message, .. } if message.contains("OutOfMemory")),
        "{error:?}"
    );
}
