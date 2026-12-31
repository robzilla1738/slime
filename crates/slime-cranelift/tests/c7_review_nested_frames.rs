//! Exercise native pre-entry checks and nested charge restoration on a fixed worker stack.
#![cfg(any(windows, target_os = "macos", target_os = "linux"))]
use slime_cranelift::{CraneliftError, JitOptions, LiveSession};
use slime_mir::{
    ConstValue, FuncId, Function, Module, Operand, Place, Span, Terminator, TrapCode, Type,
};
use slime_vm::Value;

fn add_frame(m: &mut Module, name: &str, span: Span, kib: u32, nested: Option<FuncId>) -> FuncId {
    let mut f = Function::new(name, Type::I32, span);
    f.is_pub = true;
    f.add_local(
        "scratch",
        Type::Array(Box::new(Type::U64), kib * 128),
        true,
        span,
    );
    let mut block = f.add_block();
    let value = if let Some(callee) = nested {
        let out = f.add_local("out", Type::I32, true, span);
        // The second call has room only after the first call released its charge.
        for _ in 0..2 {
            let next = f.add_block();
            f.block_mut(block).set_term(Terminator::Call {
                callee: Operand::FuncRef(callee),
                args: vec![],
                dst: Some(Place::local(out)),
                next,
                span,
            });
            block = next;
        }
        Operand::copy_local(out)
    } else {
        Operand::Const(ConstValue::I32(42))
    };
    f.block_mut(block)
        .set_term(Terminator::Return { value, span });
    let id = m.add_function(f);
    m.entry_points.push(id);
    id
}

#[test]
fn guard_distinguishes_nested_and_direct_overflow_on_a_worker_stack() {
    std::thread::Builder::new()
        .stack_size(768 * 1024)
        .spawn(check_calls)
        .expect("spawn")
        .join()
        .expect("join");
}

fn check_calls() {
    let mut m = Module::new("nested_frames");
    let leaf_span = Span::new(4, 5, 12);
    let big_span = Span::new(4, 21, 33);
    let leaf = add_frame(&mut m, "leaf", leaf_span, 288, None);
    add_frame(&mut m, "fits_twice", Span::new(5, 1, 5), 32, Some(leaf));
    add_frame(&mut m, "nested", Span::new(5, 7, 13), 288, Some(leaf));
    add_frame(&mut m, "direct", big_span, 864, None);
    let mut jit = LiveSession::new(m, JitOptions::default()).expect("compile");
    for (name, expected) in [("nested", leaf_span), ("direct", big_span)] {
        assert_eq!(
            jit.call_by_name("fits_twice", vec![])
                .expect("two sequential calls"),
            Value::I32(42)
        );
        let err = jit
            .call_by_name(name, vec![])
            .expect_err("must reject before entering frame");
        assert!(
            matches!(err, CraneliftError::Trap { code: TrapCode::OutOfMemory, span, .. } if span == expected),
            "{err:?}"
        );
        assert_eq!(
            jit.call_by_name("leaf", vec![]).expect("trap recovery"),
            Value::I32(42)
        );
    }
}
