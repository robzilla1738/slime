//! Stack limits must cover the native frame, including slot padding.
use slime_cranelift::{CraneliftError, JitOptions, LiveSession};
use slime_mir::{
    verify_all, ConstValue, Function, Module, Operand, Span, Terminator, TrapCode, Type,
};
use slime_vm::Value;

fn padded_frame(bytes: usize) -> LiveSession {
    let span = Span::synthetic();
    let mut module = Module::new("frame_entry");
    let mut function = Function::new("padded", Type::I32, span);
    function.is_pub = true;
    function.add_local("tag", Type::U32, false, span);
    function.add_local(
        "buffer",
        Type::Array(Box::new(Type::U32), (bytes / 4) as _),
        false,
        span,
    );
    let entry = function.add_block();
    function.entry_block = entry;
    function.block_mut(entry).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(73)),
        span,
    });
    let id = module.add_function(function);
    module.entry_points.push(id);
    verify_all(&mut module).expect("valid frame");
    LiveSession::new(module, JitOptions::default()).expect("compile")
}

#[test]
fn valid_frame_can_return_repeatedly() {
    let mut session = padded_frame(64 * 1024);
    for _ in 0..10 {
        assert_eq!(
            session.call_by_name("padded", vec![]).expect("return"),
            Value::I32(73)
        );
    }
}

#[test]
fn reported_bytes_include_alignment_of_the_native_frame() {
    // Allow the host room for both the compiler and the unguarded old body.
    // The language budget stays fixed regardless of the worker's stack.
    std::thread::Builder::new()
        .stack_size(12 * 1024 * 1024)
        .spawn(|| {
            let limit = slime_mir::limits::DEFAULT_MAX_STACK_BYTES;
            let mut session = padded_frame(limit as usize);
            assert!(matches!(
                session.call_by_name("padded", vec![]),
                Err(CraneliftError::Trap {
                    code: TrapCode::OutOfMemory,
                    ..
                })
            ));
            let trap = session.last_trap().expect("OOM details");
            assert_eq!(trap.val1, limit);
            assert!(
                trap.val0 >= limit + 16,
                "aligned tag plus buffer, got {}",
                trap.val0
            );
        })
        .expect("create worker")
        .join()
        .expect("worker");
}
