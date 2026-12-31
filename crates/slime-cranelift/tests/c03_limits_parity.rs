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

#[test]
fn round2_table_insert_columns_push_reserve_rollback_drop_and_snapshot_budget() {
    let mut m = Module::new("c03_r2_budget");
    let elem = m.add_table_type("u64_col", Type::U64);
    m.tables.push(TableDef {
        id: TableId(0),
        name: "t0".into(),
        elem_type: elem,
    });
    // f0: insert_n(n) -> inserts n u64s into a fresh table and drops it
    let mut f_ins = Function::new("insert_n", Type::U32, sp());
    f_ins.is_pub = true;
    let n = f_ins.add_param("n", Type::U32, false, sp());
    let tbl = f_ins.add_local("tbl", Type::Table(elem), true, sp());
    let i = f_ins.add_local("i", Type::U32, true, sp());
    let cond = f_ins.add_local("cond", Type::Bool, false, sp());
    let h = f_ins.add_local("h", Type::Handle(TableId(0)), false, sp());
    let e0 = f_ins.add_block();
    let lp = f_ins.add_block();
    let bd = f_ins.add_block();
    let dn = f_ins.add_block();
    f_ins.entry_block = e0;
    f_ins.block_mut(e0).push(Statement::Assign {
        place: Place::local(tbl),
        rvalue: Rvalue::TableNew {
            table_id: TableId(0),
            capacity: Operand::Const(ConstValue::U32(0)),
        },
        span: sp(),
    });
    f_ins.block_mut(e0).push(Statement::Assign {
        place: Place::local(i),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))),
        span: sp(),
    });
    f_ins.block_mut(e0).set_term(Terminator::Goto(lp));
    f_ins.block_mut(lp).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Lt,
            lhs: Operand::copy_local(i),
            rhs: Operand::copy_local(n),
        },
        span: sp(),
    });
    f_ins.block_mut(lp).set_term(Terminator::Branch {
        cond: Operand::copy_local(cond),
        then_block: bd,
        else_block: dn,
        span: sp(),
    });
    f_ins.block_mut(bd).push(Statement::Assign {
        place: Place::local(h),
        rvalue: Rvalue::TableInsert {
            table: Place::local(tbl),
            value: Operand::Const(ConstValue::U64(7)),
        },
        span: sp(),
    });
    f_ins.block_mut(bd).push(Statement::Assign {
        place: Place::local(i),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::copy_local(i),
            rhs: Operand::Const(ConstValue::U32(1)),
        },
        span: sp(),
    });
    f_ins.block_mut(bd).set_term(Terminator::Goto(lp));
    f_ins.block_mut(dn).push(Statement::Drop { place: Place::local(tbl), span: sp() });
    f_ins.block_mut(dn).set_term(Terminator::Return {
        value: Operand::copy_local(i),
        span: sp(),
    });
    let f0 = m.add_function(f_ins);

    // f1: col_push_n(n) -> pushes n u64s into columns and drops it
    let mut f_cp = Function::new("col_push_n", Type::U32, sp());
    f_cp.is_pub = true;
    let cn = f_cp.add_param("n", Type::U32, false, sp());
    let col = f_cp.add_local("col", Type::Columns(elem), true, sp());
    let ci = f_cp.add_local("i", Type::U32, true, sp());
    let ccond = f_cp.add_local("cond", Type::Bool, false, sp());
    let ce = f_cp.add_block();
    let clp = f_cp.add_block();
    let cbd = f_cp.add_block();
    let cdn = f_cp.add_block();
    f_cp.entry_block = ce;
    f_cp.block_mut(ce).push(Statement::Assign {
        place: Place::local(col),
        rvalue: Rvalue::ColumnsNew {
            elem_type: elem,
            capacity: Operand::Const(ConstValue::U32(0)),
        },
        span: sp(),
    });
    f_cp.block_mut(ce).push(Statement::Assign {
        place: Place::local(ci),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))),
        span: sp(),
    });
    f_cp.block_mut(ce).set_term(Terminator::Goto(clp));
    f_cp.block_mut(clp).push(Statement::Assign {
        place: Place::local(ccond),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Lt,
            lhs: Operand::copy_local(ci),
            rhs: Operand::copy_local(cn),
        },
        span: sp(),
    });
    f_cp.block_mut(clp).set_term(Terminator::Branch {
        cond: Operand::copy_local(ccond),
        then_block: cbd,
        else_block: cdn,
        span: sp(),
    });
    f_cp.block_mut(cbd).push(Statement::ColumnsPush {
        columns: Place::local(col),
        value: Operand::Const(ConstValue::U64(9)),
        span: sp(),
    });
    f_cp.block_mut(cbd).push(Statement::Assign {
        place: Place::local(ci),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::copy_local(ci),
            rhs: Operand::Const(ConstValue::U32(1)),
        },
        span: sp(),
    });
    f_cp.block_mut(cbd).set_term(Terminator::Goto(clp));
    f_cp.block_mut(cdn).push(Statement::Drop { place: Place::local(col), span: sp() });
    f_cp.block_mut(cdn).set_term(Terminator::Return {
        value: Operand::copy_local(ci),
        span: sp(),
    });
    m.add_function(f_cp);

    // f2: col_reserve_100_then_1() -> verifies doubled growth charge (200 * 8 = 1600 B)
    let mut f_cr = Function::new("col_reserve_double", Type::U64, sp());
    f_cr.is_pub = true;
    let c2 = f_cr.add_local("col", Type::Columns(elem), true, sp());
    let ci2 = f_cr.add_local("i", Type::U32, true, sp());
    let cc2 = f_cr.add_local("cond", Type::Bool, false, sp());
    let e2 = f_cr.add_block();
    let l2 = f_cr.add_block();
    let b2 = f_cr.add_block();
    let d2 = f_cr.add_block();
    f_cr.entry_block = e2;
    f_cr.block_mut(e2).push(Statement::Assign {
        place: Place::local(c2),
        rvalue: Rvalue::ColumnsNew {
            elem_type: elem,
            capacity: Operand::Const(ConstValue::U32(100)),
        },
        span: sp(),
    });
    f_cr.block_mut(e2).push(Statement::Assign {
        place: Place::local(ci2),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))),
        span: sp(),
    });
    f_cr.block_mut(e2).set_term(Terminator::Goto(l2));
    f_cr.block_mut(l2).push(Statement::Assign {
        place: Place::local(cc2),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Lt,
            lhs: Operand::copy_local(ci2),
            rhs: Operand::Const(ConstValue::U32(100)),
        },
        span: sp(),
    });
    f_cr.block_mut(l2).set_term(Terminator::Branch {
        cond: Operand::copy_local(cc2),
        then_block: b2,
        else_block: d2,
        span: sp(),
    });
    f_cr.block_mut(b2).push(Statement::ColumnsPush {
        columns: Place::local(c2),
        value: Operand::Const(ConstValue::U64(1)),
        span: sp(),
    });
    f_cr.block_mut(b2).push(Statement::Assign {
        place: Place::local(ci2),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::copy_local(ci2),
            rhs: Operand::Const(ConstValue::U32(1)),
        },
        span: sp(),
    });
    f_cr.block_mut(b2).set_term(Terminator::Goto(l2));
    f_cr.block_mut(d2).push(Statement::ColumnsReserve {
        columns: Place::local(c2),
        additional: Operand::Const(ConstValue::U32(1)),
        span: sp(),
    });
    f_cr.block_mut(d2).push(Statement::Drop { place: Place::local(c2), span: sp() });
    f_cr.block_mut(d2).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::U64(1)),
        span: sp(),
    });
    m.add_function(f_cr);

    // f3: alloc_drop_table(cap)
    let mut f_dt = Function::new("alloc_drop_table", Type::U32, sp());
    f_dt.is_pub = true;
    let dcap = f_dt.add_param("cap", Type::U32, false, sp());
    let dt = f_dt.add_local("t", Type::Table(elem), true, sp());
    let db = f_dt.add_block();
    f_dt.entry_block = db;
    f_dt.block_mut(db).push(Statement::Assign {
        place: Place::local(dt),
        rvalue: Rvalue::TableNew {
            table_id: TableId(0),
            capacity: Operand::copy_local(dcap),
        },
        span: sp(),
    });
    f_dt.block_mut(db).push(Statement::Drop { place: Place::local(dt), span: sp() });
    f_dt.block_mut(db).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::U32(0)),
        span: sp(),
    });
    m.add_function(f_dt);
    m.entry_points.push(f0);

    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("jit");
    let tok = jit.enter_memory_scope(128);
    assert!(matches!(
        jit.call_by_name("insert_n", vec![Value::U32(1000)]),
        Err(CraneliftError::Trap { code: TrapCode::OutOfMemory, .. })
    ));
    let ins_used = jit.memory_budget_stats().used_bytes;
    assert!(ins_used > 0 && ins_used <= 128);
    jit.leave_memory_scope(tok);

    // Separate session so trapped insert_n's live buffer does not mask col_push_n charging.
    let mut jit_col = LiveSession::new(m.clone(), JitOptions::default()).expect("jit_col");
    let ctok = jit_col.enter_memory_scope(128);
    assert!(matches!(
        jit_col.call_by_name("col_push_n", vec![Value::U32(1000)]),
        Err(CraneliftError::Trap { code: TrapCode::OutOfMemory, .. })
    ));
    let col_used = jit_col.memory_budget_stats().used_bytes;
    assert!(col_used > 0 && col_used <= 128);
    jit_col.leave_memory_scope(ctok);

    // Overcommit may accept the 32 GiB column. Force its reservation to fail
    // after the scope charge, leaving the unbudgeted parity case unmodified.
    let mut vm = Vm::with_config(&m, VmConfig::default());
    let vtok = vm.enter_memory_scope(u64::MAX - 1);
    assert!(matches!(
        slime_test_allocator::fail_reservation::<u64, _>(u32::MAX as usize, || {
            vm.call_by_name("alloc_drop_table", vec![Value::U32(u32::MAX)])
        }),
        Err(VmError::Trap { code: TrapCode::OutOfMemory, .. })
    ));
    assert_eq!(vm.memory_budget_stats().used_bytes, 0);
    assert_eq!(vm.reserved_bytes(), 0);
    vm.leave_memory_scope(vtok);

    let mut jit_dt = LiveSession::new(m.clone(), JitOptions::default()).expect("jit_dt");
    let jtok = jit_dt.enter_memory_scope(u64::MAX - 1);
    assert!(matches!(
        slime_test_allocator::fail_reservation::<u64, _>(u32::MAX as usize, || {
            jit_dt.call_by_name("alloc_drop_table", vec![Value::U32(u32::MAX)])
        }),
        Err(CraneliftError::Trap { code: TrapCode::OutOfMemory, .. })
    ));
    assert_eq!(jit_dt.memory_budget_stats().used_bytes, 0);
    jit_dt.leave_memory_scope(jtok);

    // Repeated alloc+drop within a 4096 B scope must release memory on Drop.
    let jtok2 = jit_dt.enter_memory_scope(4096);
    for _ in 0..10 {
        assert_eq!(
            jit_dt.call_by_name("alloc_drop_table", vec![Value::U32(32)]).expect("alloc drop"),
            Value::U32(0)
        );
    }
    assert_eq!(jit_dt.memory_budget_stats().used_bytes, 0);
    jit_dt.leave_memory_scope(jtok2);

    // Columns reserve doubling from 100 -> 200 u64s (1600 B) must fail inside 1200 B scope.
    let jtok3 = jit_dt.enter_memory_scope(1200);
    assert!(matches!(
        jit_dt.call_by_name("col_reserve_double", vec![]),
        Err(CraneliftError::Trap { code: TrapCode::OutOfMemory, .. })
    ));
    jit_dt.leave_memory_scope(jtok3);

    // VM snapshot restore must preserve active memory limit and used bytes.
    let vtok2 = vm.enter_memory_scope(64);
    assert!(vm.try_alloc_bytes(16, sp()).is_ok());
    let snap = vm.capture_exec_snapshot(false, 0).expect("capture");
    let restored = Vm::restore_exec_snapshot(&m, snap).expect("restore");
    assert_eq!(restored.memory_budget_stats().limit_bytes, 64);
    assert_eq!(restored.memory_budget_stats().used_bytes, 16);
    vm.leave_memory_scope(vtok2);
}
