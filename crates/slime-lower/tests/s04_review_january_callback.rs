//! The callback holds a live reference across a timed receive. Its return
//! and the next acquisition must both observe the value written after resume.
use slime_cranelift::{JitOptions, LiveSession};
use slime_lower::{compile_to_mir, verify_mir};
use slime_vm::Value;

fn compile(src: &str) -> LiveSession {
    // Inline the absolute timestamp so the only task capture is its channel.
    let deadline = slime_cranelift::monotonic_now_ns() + 250_000_000;
    let src = src.replace("DEADLINE", &format!("{deadline}u64"));
    let mut module = compile_to_mir("callback.slime", &src).expect("lower callback");
    verify_mir(&mut module).expect("verify callback");
    LiveSession::new(module, JitOptions::default()).expect("compile callback")
}

#[test]
fn receive_inside_lock_and_reacquire_after_resume() {
    let mut session = compile(
        r#"
pub fn main() {
    let ch: Chan<i32> = Chan.bounded(1usize)
    tasks(max: 2u32) {
        spawn {
            let lock = Lock.new(12i32)
            let old = lock.with(|mut x| {
                x = x + 3i32
                match ch.recv_wait(18446744073709551614u64) {
                    RecvWaitResult.Item(delta) => { x = x + delta },
                    _ => { x = -90i32 },
                }
                x.to_i64()
            })
            assert old == 37i64
            let new = lock.with(|mut x| {
                match ch.recv_wait(DEADLINE) {
                    RecvWaitResult.TimedOut => { x = x + 5i32 },
                    _ => { x = -91i32 },
                }
                x.to_i64()
            })
            assert new == 42i64
        }
        spawn { let _ = ch.send_wait(22i32, 18446744073709551614u64) }
    }
}
"#,
    );
    assert_eq!(
        session
            .call_by_name("main", vec![])
            .expect("resume callback"),
        Value::Unit
    );
    assert_eq!(session.coro_spawned_count(), 2);
    assert_eq!(session.fiber_spawned_count(), 0);
    assert_eq!(session.coro_live_frame_bytes(), 0);
}

#[test]
fn trapped_callback_reclaims_frame() {
    let mut session = compile(
        r#"
pub fn main() {
    let ch: Chan<i32> = Chan.bounded(1usize)
    tasks(max: 1u32) {
        spawn {
            let lock = Lock.new(6i32)
            let _ = lock.with(|mut x| {
                let _ = ch.recv_wait(DEADLINE)
                x = x + 1i32
                assert x == 6i32
                x.to_i64()
            })
        }
    }
}
"#,
    );
    let trap = session
        .call_by_name("main", vec![])
        .expect_err("assertion in resumed callback");
    assert!(
        matches!(&trap, slime_cranelift::CraneliftError::Trap { code: slime_mir::TrapCode::Panic, message, .. } if message.contains("AssertFailed")),
        "{trap:?}"
    );
    assert_eq!(session.coro_spawned_count(), 1);
    assert_eq!(session.fiber_spawned_count(), 0);
    assert_eq!(session.coro_live_frame_bytes(), 0);
}

#[test]
fn captured_lock_remains_available_to_parent() {
    let mut session = compile(
        r#"
pub fn main() -> i64 {
    let lock = Lock.new(40i32)
    let ch: Chan<i32> = Chan.bounded(1usize)
    tasks(max: 1u32) {
        spawn {
            let _ = lock.with(|mut x| {
                let _ = ch.recv_wait(DEADLINE)
                x = x + 2i32
                x.to_i64()
            })
        }
    }
    lock.with(|mut x| { x.to_i64() })
}
"#,
    );
    assert_eq!(
        session
            .call_by_name("main", vec![])
            .expect("reacquire from parent"),
        Value::I64(42)
    );
    assert_eq!(session.coro_live_frame_bytes(), 0);
}
