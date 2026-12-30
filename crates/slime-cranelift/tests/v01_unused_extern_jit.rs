//! Regression tests for V01 (`feature.tooling_extern_c` on Cranelift JIT).
//!
//! Uncalled `extern "c"` declaration stubs must not prevent Cranelift JIT from
//! compiling and running a module, while any *referenced* `extern "c"` symbol
//! without a shared library path must still fail explicitly.

use slime_cranelift::{JitOptions, LiveSession};
use slime_mir::*;
use slime_vm::Value;

fn build_module_with_extern(call_extern: bool) -> Module {
    let span = Span::synthetic();
    let mut m = Module::new("v01_unused_extern");
    let eid = ExternFnId(0);
    m.extern_fns.push(ExternFnDef {
        id: eid,
        symbol: "slime_peek8".into(),
        library: None,
        params: vec![Type::U64],
        param_is_mut_ptr: vec![false],
        ret: Type::U32,
    });

    let mut stub = Function::new("slime_peek8", Type::U32, span);
    stub.id = FuncId(0);
    stub.param_count = 1;
    stub.extern_c = Some(eid);
    stub.add_local("address", Type::U64, false, span);
    let sb = stub.add_block();
    stub.block_mut(sb).set_term(Terminator::Trap {
        code: TrapCode::MissingCapability,
        span,
    });
    m.functions.push(stub);

    let mut main = Function::new("main", Type::I32, span);
    main.id = FuncId(1);
    main.is_pub = true;
    let mb = main.add_block();
    if call_extern {
        let dst = main.add_local("_r", Type::U32, true, span);
        let done = main.add_block();
        main.block_mut(mb).set_term(Terminator::Call {
            callee: Operand::FuncRef(FuncId(0)),
            args: vec![Operand::Const(ConstValue::U64(0))],
            dst: Some(Place::local(dst)),
            next: done,
            span,
        });
        main.block_mut(done).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::I32(1)),
            span,
        });
    } else {
        main.block_mut(mb).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::I32(42)),
            span,
        });
    }
    m.functions.push(main);
    m.entry_points.push(FuncId(1));
    verify_module(&m).expect("verify module");
    m
}

#[test]
fn uncalled_extern_c_stub_compiles_and_runs_in_jit() {
    let m = build_module_with_extern(false);
    let mut jit = LiveSession::new(m, JitOptions::default())
        .expect("uncalled extern stub must not block JIT compilation");
    let out = jit
        .call_by_name("main", vec![])
        .expect("main should run in JIT");
    assert_eq!(out, Value::I32(42));
}

fn build_module_with_dead_extern_caller() -> Module {
    let span = Span::synthetic();
    let mut m = build_module_with_extern(false);
    let mut dead = Function::new("dead_helper", Type::I32, span);
    dead.id = FuncId(2);
    dead.is_pub = true; // even `pub` dead helper must not poison JIT when entry_points=[main]
    let db = dead.add_block();
    let dst = dead.add_local("_r", Type::U32, true, span);
    let done = dead.add_block();
    dead.block_mut(db).set_term(Terminator::Call {
        callee: Operand::FuncRef(FuncId(0)),
        args: vec![Operand::Const(ConstValue::U64(0))],
        dst: Some(Place::local(dst)),
        next: done,
        span,
    });
    dead.block_mut(done).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(99)),
        span,
    });
    m.functions.push(dead);
    verify_module(&m).expect("verify module");
    m
}

#[test]
fn dead_helper_calling_unbacked_extern_compiles_and_runs_in_jit() {
    let m = build_module_with_dead_extern_caller();
    let mut jit = LiveSession::new(m, JitOptions::default())
        .expect("dead helper calling unbacked extern must not block JIT compilation");
    let out = jit
        .call_by_name("main", vec![])
        .expect("main should run in JIT");
    assert_eq!(out, Value::I32(42));
}

#[test]
fn called_extern_c_stub_without_library_still_rejected_in_jit() {
    let m = build_module_with_extern(true);
    let err = LiveSession::new(m, JitOptions::default())
        .err()
        .expect("called extern without library must fail JIT startup");
    let msg = err.to_string();
    assert!(
        msg.contains("E_JIT_SHARED_LIBRARY")
            && msg.contains("requires a shared library path for Cranelift JIT"),
        "unexpected error: {msg}"
    );
}
