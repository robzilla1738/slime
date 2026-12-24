//! Keep this test in its own process so other JIT sessions cannot change
//! the anonymous executable byte count between snapshots.
#![cfg(target_os = "linux")]

use slime_cranelift::{JitOptions, LiveSession, VerifyMode};
use slime_mir::{ConstValue, Function, Module, Operand, Span, Terminator, Type};
use slime_vm::Value;

fn executable_bytes() -> usize {
    std::fs::read_to_string("/proc/self/maps")
        .expect("procfs maps")
        .lines()
        .filter_map(|line| {
            let mut columns = line.split_whitespace();
            let (start, end) = columns.next()?.split_once('-')?;
            let perms = columns.next()?;
            if !perms.contains('x') || columns.nth(2)? != "0" || columns.next().is_some() {
                return None;
            }
            let address = |s| usize::from_str_radix(s, 16).expect("mapping address");
            Some(address(end) - address(start))
        })
        .sum()
}

fn returning(n: i32) -> Function {
    let span = Span::synthetic();
    let mut f = Function::new("answer", Type::I32, span);
    f.is_pub = true;
    let entry = f.add_block();
    f.block_mut(entry).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(n)),
        span,
    });
    f
}

#[test]
fn executable_pages_follow_the_last_epoch_pin() {
    let before = executable_bytes();
    let mut m = Module::new("reclaim");
    let id = m.add_function(returning(0));
    let mut jit = LiveSession::new(
        m,
        JitOptions {
            verify_mode: VerifyMode::Full,
            ..Default::default()
        },
    )
    .expect("session");
    let one = executable_bytes();
    assert!(one > before, "JIT code must be visible in procfs");
    let original = jit.pin_epoch();
    let mut two = 0;
    for n in 1..=32 {
        let mut next = returning(n);
        next.id = id;
        jit.hot_swap_function(next).expect("swap");
        assert_eq!(
            jit.call_by_name("answer", vec![]).expect("live"),
            Value::I32(n)
        );
        if n == 1 {
            two = executable_bytes();
            assert!(two > one);
        }
    }
    let after_edits = executable_bytes();
    drop(jit);
    let pinned_only = executable_bytes();
    // A retired version can still execute, even after the session is gone.
    std::thread::spawn(move || {
        assert_eq!(
            LiveSession::invoke_stateless_in_epoch(&original, 64, id, vec![]).expect("old"),
            Value::I32(0)
        );
    })
    .join()
    .expect("last pin released by another thread");
    let after = executable_bytes();
    eprintln!("anonymous executable bytes: before={before} one={one} two={two} edited={after_edits} pinned={pinned_only} after={after}");
    assert_eq!(after_edits, two, "superseded code is still mapped");
    assert_eq!(pinned_only, one, "session code is still mapped");
    assert_eq!(after, before, "the last pin leaked executable code");
    shared_bundle(before);
}

// A bundle can be shared by slots which are replaced in different swaps.
// Verify that keeping a sibling slot live delays reclamation and that the
// worker can observe both old slots after every newer owner disappears.
fn shared_bundle(before: usize) {
    let mut m = Module::new("sibling_slots");
    let first = m.add_function(returning(1));
    let mut sibling = returning(2);
    sibling.name = "sibling".into();
    let second = m.add_function(sibling);
    let mut jit = LiveSession::new(m, JitOptions::default()).expect("shared session");
    let initial = jit.epoch_module_weak(first).expect("initial bundle");
    let mut next = returning(3);
    next.id = first;
    jit.hot_swap_function(next).expect("replace first");
    assert!(initial.upgrade().is_some());
    assert_eq!(
        jit.call_by_name("sibling", vec![]).expect("sibling"),
        Value::I32(2)
    );
    assert_eq!(jit.active_module_count(), 2);
    let mixed = jit.pin_epoch();
    let mut next = returning(4);
    next.name = "sibling".into();
    next.id = second;
    jit.hot_swap_function(next).expect("replace sibling");
    assert_eq!(
        jit.call_by_name("sibling", vec![]).expect("new sibling"),
        Value::I32(4)
    );
    drop(jit);
    assert!(initial.upgrade().is_some());
    std::thread::scope(|scope| {
        for _ in 0..4 {
            let epoch = mixed.clone();
            scope.spawn(move || {
                for _ in 0..200 {
                    for (id, n) in [(first, 3), (second, 2)] {
                        assert_eq!(
                            LiveSession::invoke_stateless_in_epoch(&epoch, 64, id, vec![])
                                .expect("mixed slot"),
                            Value::I32(n)
                        );
                    }
                }
            });
        }
        drop(mixed);
    });
    assert!(initial.upgrade().is_none());
    assert_eq!(executable_bytes(), before);
}
