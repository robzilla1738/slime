//! Regression tests for `Lock.with` callback and stub capability (`needs`) propagation.

use slime_lower::{compile_source, lower_to_mir};
use slime_mir::{verify_module, MirIntrinsic};

fn lower_verified(src: &str) -> slime_mir::Module {
    let (hir, check) = compile_source(src).expect("check failed");
    let module = lower_to_mir("lock_cb_needs", &hir, &check).expect("lower failed");
    verify_module(&module).expect("MIR verify failed");
    module
}

#[test]
fn lock_with_propagates_needs_directly_and_transitively() {
    let src = r#"
pub fn direct_clock() -> i64 uses { Clock } {
    let lk: Lock<u64> = Lock.new(0u64)
    lk.with(|mut v| {
        let t = Clock.now_ns()
        v = v + 1u64
        t.to_i64()
    })
}

pub fn nested_clock() -> i64 uses { Clock } {
    let a: Lock<u64> = Lock.new(0u64)
    let b: Lock<u64> = Lock.new(0u64)
    a.with(|mut _av| {
        b.with(|mut bv| {
            let t = Clock.now_ns()
            bv = bv + 1u64
            t.to_i64()
        })
    })
}
"#;
    let m = lower_verified(src);
    let mut lock_with_stubs = 0usize;
    for f in &m.functions {
        if let Some(MirIntrinsic::LockWith { callback, .. }) = &f.intrinsic {
            lock_with_stubs += 1;
            let cb = &m.functions[callback.index()];
            assert!(
                cb.needs.contains("Clock"),
                "callback {} missing Clock in {:?}",
                cb.name,
                cb.needs.caps
            );
            assert!(
                f.needs.contains("Clock"),
                "stub {} missing Clock in {:?}",
                f.name,
                f.needs.caps
            );
        }
    }
    assert_eq!(lock_with_stubs, 3, "expected direct + outer + inner LockWith stubs");
}

#[test]
fn pure_lock_with_inside_effectful_fn_stays_pure() {
    let src = r#"
pub fn pure_inside_clock() -> i64 uses { Clock } {
    let _ = Clock.now_ns()
    let lk: Lock<u64> = Lock.new(0u64)
    lk.with(|mut v| {
        v = v + 1u64
        v.to_i64()
    })
}
"#;
    let m = lower_verified(src);
    let mut lock_with_stubs = 0usize;
    for f in &m.functions {
        if let Some(MirIntrinsic::LockWith { callback, .. }) = &f.intrinsic {
            lock_with_stubs += 1;
            let cb = &m.functions[callback.index()];
            assert!(
                cb.needs.is_empty(),
                "pure callback {} unexpectedly has {:?}",
                cb.name,
                cb.needs.caps
            );
            assert!(
                f.needs.is_empty(),
                "pure stub {} unexpectedly has {:?}",
                f.name,
                f.needs.caps
            );
        }
    }
    assert_eq!(lock_with_stubs, 1);
}
