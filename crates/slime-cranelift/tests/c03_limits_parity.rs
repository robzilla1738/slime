//! Comprehensive C03 parity, stack-byte guard, huge-input OOM, nested scope
//! memory budget, and exhaustive N-th-allocation fault-injection tests for
//! VM and Cranelift JIT.

use slime_cranelift::{CraneliftError, JitOptions, LiveSession};
use slime_mir::limits::{AllocErrorKind, DEFAULT_MAX_CALL_DEPTH};
use slime_mir::{
    BinOp, BufferLayout, ConstValue, Function, Module, Operand, Place, Rvalue, Span, Statement,
    TableDef, TableId, Terminator, TrapCode, Type,
};
use slime_vm::{Value, Vm, VmConfig, VmError};

fn sp() -> Span {
    Span::synthetic()
}

fn mutual_rec_module() -> Module {
    let mut m = Module::new("c03_crane_mutual");
    for (idx, (name, other)) in [("ping", 1u32), ("pong", 0u32)].into_iter().enumerate() {
        let mut f = Function::new(name, Type::I32, sp());
        f.is_pub = idx == 0;
        let n = f.add_param("n", Type::I32, false, sp());
        let cond = f.add_local("cond", Type::Bool, false, sp());
        let next = f.add_local("next", Type::I32, false, sp());
        let sub = f.add_local("sub", Type::I32, false, sp());
        let entry = f.add_block();
        let base = f.add_block();
        let step = f.add_block();
        let done = f.add_block();
        f.entry_block = entry;
        f.block_mut(entry).push(Statement::Assign {
            place: Place::local(cond),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::Le,
                lhs: Operand::copy_local(n),
                rhs: Operand::Const(ConstValue::I32(0)),
            },
            span: sp(),
        });
        f.block_mut(entry).set_term(Terminator::Branch {
            cond: Operand::copy_local(cond),
            then_block: base,
            else_block: step,
            span: sp(),
        });
        f.block_mut(base).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::I32(11)),
            span: sp(),
        });
        f.block_mut(step).push(Statement::Assign {
            place: Place::local(next),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::CheckedSub,
                lhs: Operand::copy_local(n),
                rhs: Operand::Const(ConstValue::I32(1)),
            },
            span: sp(),
        });
        f.block_mut(step).set_term(Terminator::Call {
            callee: Operand::FuncRef(slime_mir::FuncId(other)),
            args: vec![Operand::copy_local(next)],
            dst: Some(Place::local(sub)),
            next: done,
            span: sp(),
        });
        f.block_mut(done).set_term(Terminator::Return {
            value: Operand::copy_local(sub),
            span: sp(),
        });
        let fid = m.add_function(f);
        if idx == 0 {
            m.entry_points.push(fid);
        }
    }
    m
}

fn big_frame_module() -> Module {
    let mut m = Module::new("c03_crane_big_frame");
    let mut f = Function::new("big_rec", Type::I32, sp());
    f.is_pub = true;
    let n = f.add_param("n", Type::I32, false, sp());
    let _buf = f.add_local("buf", Type::Array(Box::new(Type::U64), 4096), true, sp());
    let cond = f.add_local("cond", Type::Bool, false, sp());
    let next = f.add_local("next", Type::I32, false, sp());
    let sub = f.add_local("sub", Type::I32, false, sp());
    let entry = f.add_block();
    let base = f.add_block();
    let step = f.add_block();
    let done = f.add_block();
    f.entry_block = entry;
    f.block_mut(entry).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Le,
            lhs: Operand::copy_local(n),
            rhs: Operand::Const(ConstValue::I32(0)),
        },
        span: sp(),
    });
    f.block_mut(entry).set_term(Terminator::Branch {
        cond: Operand::copy_local(cond),
        then_block: base,
        else_block: step,
        span: sp(),
    });
    f.block_mut(base).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(1)),
        span: sp(),
    });
    f.block_mut(step).push(Statement::Assign {
        place: Place::local(next),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedSub,
            lhs: Operand::copy_local(n),
            rhs: Operand::Const(ConstValue::I32(1)),
        },
        span: sp(),
    });
    f.block_mut(step).set_term(Terminator::Call {
        callee: Operand::FuncRef(slime_mir::FuncId(0)),
        args: vec![Operand::copy_local(next)],
        dst: Some(Place::local(sub)),
        next: done,
        span: sp(),
    });
    f.block_mut(done).set_term(Terminator::Return {
        value: Operand::copy_local(sub),
        span: sp(),
    });
    let fid = m.add_function(f);
    m.entry_points.push(fid);
    m
}

fn alloc_tables_module() -> Module {
    let mut m = Module::new("c03_allocs");
    let elem = m.add_table_type("row_u64", Type::U64);
    m.tables.push(TableDef {
        id: TableId(0),
        name: "t".into(),
        elem_type: elem,
    });
    let buf_elem = m.add_table_type("buf_u64", Type::U64);
    m.table_types[buf_elem.index()].buffer = Some(BufferLayout { narrow_bits: None });
    m.tables.push(TableDef {
        id: TableId(1),
        name: "b".into(),
        elem_type: buf_elem,
    });

    let mut f = Function::new("make_table", Type::U32, sp());
    f.is_pub = true;
    let cap = f.add_param("cap", Type::U32, false, sp());
    let t = f.add_local("t", Type::Table(elem), false, sp());
    let len = f.add_local("len", Type::U32, false, sp());
    let bb = f.add_block();
    f.entry_block = bb;
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(t),
        rvalue: Rvalue::TableNew {
            table_id: TableId(0),
            capacity: Operand::copy_local(cap),
        },
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(len),
        rvalue: Rvalue::TableLen {
            table: Place::local(t),
        },
        span: sp(),
    });
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::copy_local(len),
        span: sp(),
    });
    let fid0 = m.add_function(f);

    let mut f2 = Function::new("make_two_tables", Type::U32, sp());
    f2.is_pub = true;
    let cap2 = f2.add_param("cap", Type::U32, false, sp());
    let t1 = f2.add_local("t1", Type::Table(elem), false, sp());
    let t2 = f2.add_local("t2", Type::Table(elem), false, sp());
    let b1 = f2.add_local("b1", Type::Table(buf_elem), false, sp());
    let l1 = f2.add_local("l1", Type::U32, false, sp());
    let bb2 = f2.add_block();
    f2.entry_block = bb2;
    f2.block_mut(bb2).push(Statement::Assign {
        place: Place::local(t1),
        rvalue: Rvalue::TableNew {
            table_id: TableId(0),
            capacity: Operand::copy_local(cap2),
        },
        span: sp(),
    });
    f2.block_mut(bb2).push(Statement::Assign {
        place: Place::local(t2),
        rvalue: Rvalue::TableNew {
            table_id: TableId(0),
            capacity: Operand::copy_local(cap2),
        },
        span: sp(),
    });
    f2.block_mut(bb2).push(Statement::Assign {
        place: Place::local(b1),
        rvalue: Rvalue::TableNew {
            table_id: TableId(1),
            capacity: Operand::copy_local(cap2),
        },
        span: sp(),
    });
    f2.block_mut(bb2).push(Statement::Assign {
        place: Place::local(l1),
        rvalue: Rvalue::TableLen {
            table: Place::local(b1),
        },
        span: sp(),
    });
    f2.block_mut(bb2).set_term(Terminator::Return {
        value: Operand::copy_local(l1),
        span: sp(),
    });
    let fid1 = m.add_function(f2);
    let mut f3 = Function::new("huge_alloc", Type::U32, sp());
    f3.is_pub = true;
    let cnt = f3.add_param("cnt", Type::U32, false, sp());
    let big_ty = Type::Array(Box::new(Type::U64), 4096);
    let ptr_ty = Type::Ref { mutable: true, inner: Box::new(big_ty.clone()) };
    let p = f3.add_local("p", ptr_ty, false, sp());
    let bb3 = f3.add_block();
    f3.entry_block = bb3;
    f3.block_mut(bb3).push(Statement::Assign {
        place: Place::local(p),
        rvalue: Rvalue::Alloc {
            ty: big_ty,
            count: Operand::copy_local(cnt),
        },
        span: sp(),
    });
    f3.block_mut(bb3).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::U32(1)),
        span: sp(),
    });
    let fid2 = m.add_function(f3);
    m.entry_points.extend([fid0, fid1, fid2]);
    m
}

#[test]
fn vm_and_cranelift_mutual_recursion_depth_exact_parity() {
    let m = mutual_rec_module();
    let max = DEFAULT_MAX_CALL_DEPTH;
    let mut vm = Vm::with_config(&m, VmConfig::default());
    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("jit");

    assert_eq!(vm.call_by_name("ping", vec![Value::I32((max - 1) as i32)]).expect("vm max-1"), Value::I32(11));
    assert_eq!(jit.call_by_name("ping", vec![Value::I32((max - 1) as i32)]).expect("jit max-1"), Value::I32(11));

    assert!(matches!(
        vm.call_by_name("ping", vec![Value::I32(max as i32)]),
        Err(VmError::Trap { code: TrapCode::OutOfMemory, .. })
    ));
    assert!(matches!(
        jit.call_by_name("ping", vec![Value::I32(max as i32)]),
        Err(CraneliftError::Trap { code: TrapCode::OutOfMemory, .. })
    ));
}

#[test]
fn cranelift_big_frame_under_512_traps_oom_not_sigsegv() {
    let m = big_frame_module();
    let mut jit = LiveSession::new(m, JitOptions::default()).expect("jit");
    assert_eq!(jit.call_by_name("big_rec", vec![Value::I32(4)]).expect("small depth"), Value::I32(1));
    assert!(matches!(
        jit.call_by_name("big_rec", vec![Value::I32(400)]),
        Err(CraneliftError::Trap { code: TrapCode::OutOfMemory, .. })
    ));
}

#[test]
fn huge_table_capacity_traps_oom_without_abort_on_vm_and_cranelift() {
    let m = alloc_tables_module();
    let mut vm = Vm::with_config(&m, VmConfig::default());
    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("jit");

    // Raw unbudgeted u32::MAX table reservation must never abort (may trap OOM on
    // strict allocators like Linux or succeed lazily via VM overcommit on macOS).
    let vr = vm.call_by_name("make_table", vec![Value::U32(u32::MAX)]);
    assert!(
        matches!(vr, Ok(Value::U32(0)) | Err(VmError::Trap { code: TrapCode::OutOfMemory, .. })),
        "VM make_table(u32::MAX) must not abort or corrupt, got {vr:?}"
    );
    drop(vm);
    let jr = jit.call_by_name("make_table", vec![Value::U32(u32::MAX)]);
    assert!(
        matches!(jr, Ok(Value::U32(0)) | Err(CraneliftError::Trap { code: TrapCode::OutOfMemory, .. })),
        "Cranelift make_table(u32::MAX) must not abort or corrupt, got {jr:?}"
    );
    drop(jit);

    // 128 TiB (u32::MAX * 32 KiB) must unconditionally trap OutOfMemory on both hosts.
    let mut vm2 = Vm::with_config(&m, VmConfig::default());
    let mut jit2 = LiveSession::new(m.clone(), JitOptions::default()).expect("jit2");
    assert!(matches!(
        vm2.call_by_name("huge_alloc", vec![Value::U32(u32::MAX)]),
        Err(VmError::Trap { code: TrapCode::OutOfMemory, .. })
    ));
    assert!(matches!(
        jit2.call_by_name("huge_alloc", vec![Value::U32(u32::MAX)]),
        Err(CraneliftError::Trap { code: TrapCode::OutOfMemory, .. })
    ));

    // Under a 1 MiB scope budget, u32::MAX table capacity must unconditionally trap OutOfMemory.
    let vt = vm2.enter_memory_scope(1024 * 1024);
    assert!(matches!(
        vm2.call_by_name("make_table", vec![Value::U32(u32::MAX)]),
        Err(VmError::Trap { code: TrapCode::OutOfMemory, .. })
    ));
    vm2.leave_memory_scope(vt);
    let jt = jit2.enter_memory_scope(1024 * 1024);
    assert!(matches!(
        jit2.call_by_name("make_table", vec![Value::U32(u32::MAX)]),
        Err(CraneliftError::Trap { code: TrapCode::OutOfMemory, .. })
    ));
    jit2.leave_memory_scope(jt);
}

#[test]
fn nested_memory_scopes_and_exhaustive_fault_injection_vm_and_cranelift() {
    let m = alloc_tables_module();
    let mut vm = Vm::with_config(&m, VmConfig::default());
    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("jit");

    // Outer scope allows 8 tables; inner scope tightens to 500 bytes (cannot fit 64 rows * 24 B).
    let vm_outer = vm.enter_memory_scope(65_536);
    assert_eq!(vm.call_by_name("make_table", vec![Value::U32(16)]).expect("vm outer 16"), Value::U32(0));
    let vm_inner = vm.enter_memory_scope(500);
    let vm_deeper = vm.enter_memory_scope(1_000_000);
    assert_eq!(
        vm.try_alloc_bytes(600, sp()).expect_err("inner cap exceeded").kind,
        AllocErrorKind::BudgetExceeded
    );
    assert!(matches!(
        vm.call_by_name("make_table", vec![Value::U32(64)]),
        Err(VmError::Trap { code: TrapCode::OutOfMemory, .. })
    ));
    vm.leave_memory_scope(vm_deeper);
    vm.leave_memory_scope(vm_inner);
    assert_eq!(vm.call_by_name("make_table", vec![Value::U32(64)]).expect("vm outer 64"), Value::U32(0));
    vm.leave_memory_scope(vm_outer);

    let j_outer = jit.enter_memory_scope(65_536);
    assert_eq!(jit.call_by_name("make_table", vec![Value::U32(16)]).expect("jit outer 16"), Value::U32(0));
    let j_inner = jit.enter_memory_scope(500);
    let j_deeper = jit.enter_memory_scope(1_000_000);
    assert!(matches!(
        jit.call_by_name("make_table", vec![Value::U32(64)]),
        Err(CraneliftError::Trap { code: TrapCode::OutOfMemory, .. })
    ));
    jit.leave_memory_scope(j_deeper);
    jit.leave_memory_scope(j_inner);
    assert_eq!(jit.call_by_name("make_table", vec![Value::U32(64)]).expect("jit outer 64"), Value::U32(0));
    jit.leave_memory_scope(j_outer);

    // Exhaustive N-th allocation failure injection across all 3 allocation points in make_two_tables.
    for k in 1..=3 {
        vm.set_alloc_fail_on(k);
        assert!(
            matches!(
                vm.call_by_name("make_two_tables", vec![Value::U32(8)]),
                Err(VmError::Trap { code: TrapCode::OutOfMemory, .. })
            ),
            "VM fail_on={k} must trap OutOfMemory"
        );
        jit.set_alloc_fail_on(k);
        assert!(
            matches!(
                jit.call_by_name("make_two_tables", vec![Value::U32(8)]),
                Err(CraneliftError::Trap { code: TrapCode::OutOfMemory, .. })
            ),
            "Cranelift fail_on={k} must trap OutOfMemory"
        );
    }
    vm.set_alloc_fail_on(0);
    jit.set_alloc_fail_on(0);
    assert_eq!(vm.call_by_name("make_two_tables", vec![Value::U32(8)]).expect("vm two tables"), Value::U32(0));
    assert_eq!(jit.call_by_name("make_two_tables", vec![Value::U32(8)]).expect("jit two tables"), Value::U32(0));
}
