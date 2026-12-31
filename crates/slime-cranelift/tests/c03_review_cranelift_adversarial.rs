//! Independent blind adversarial review tests for C03 (`slime-cranelift`).

use slime_cranelift::{CraneliftError, JitOptions, LiveSession};
use slime_mir::{
    verify_all, BinOp, ConstValue, Function, Module, Operand, Place, Rvalue, Span, Statement,
    Terminator, TrapCode, Type,
};
use slime_vm::Value;

fn sp() -> Span {
    Span::synthetic()
}

fn build_table_insert_loop_module(n_items: i32) -> Module {
    let mut m = Module::new("c03_rev_jit_tbl_loop");
    let et = m.add_table_type("u64_tbl", Type::U64);
    let tid = m.add_table("tbl", et);

    let mut f = Function::new("insert_many", Type::U32, sp());
    f.is_pub = true;
    let tbl = f.add_local("t", Type::Table(et), true, sp());
    let i = f.add_local("i", Type::I32, true, sp());
    let cond = f.add_local("c", Type::Bool, false, sp());
    let h = f.add_local("h", Type::Handle(tid), false, sp());
    let next = f.add_local("n", Type::I32, false, sp());
    let len = f.add_local("len", Type::U32, false, sp());

    let b_entry = f.add_block();
    let b_hdr = f.add_block();
    let b_body = f.add_block();
    let b_exit = f.add_block();
    f.entry_block = b_entry;

    f.block_mut(b_entry).push(Statement::Assign {
        place: Place::local(tbl),
        rvalue: Rvalue::TableNew {
            table_id: tid,
            capacity: Operand::Const(ConstValue::U32(0)),
        },
        span: sp(),
    });
    f.block_mut(b_entry).push(Statement::Assign {
        place: Place::local(i),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::I32(0))),
        span: sp(),
    });
    f.block_mut(b_entry).set_term(Terminator::Goto(b_hdr));

    f.block_mut(b_hdr).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Lt,
            lhs: Operand::copy_local(i),
            rhs: Operand::Const(ConstValue::I32(n_items)),
        },
        span: sp(),
    });
    f.block_mut(b_hdr).set_term(Terminator::Branch {
        cond: Operand::copy_local(cond),
        then_block: b_body,
        else_block: b_exit,
        span: sp(),
    });

    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(h),
        rvalue: Rvalue::TableInsert {
            table: Place::local(tbl),
            value: Operand::Const(ConstValue::U64(42)),
        },
        span: sp(),
    });
    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(next),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::WrapAdd,
            lhs: Operand::copy_local(i),
            rhs: Operand::Const(ConstValue::I32(1)),
        },
        span: sp(),
    });
    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(i),
        rvalue: Rvalue::Use(Operand::copy_local(next)),
        span: sp(),
    });
    f.block_mut(b_body).set_term(Terminator::Goto(b_hdr));

    f.block_mut(b_exit).push(Statement::Assign {
        place: Place::local(len),
        rvalue: Rvalue::TableLen {
            table: Place::local(tbl),
        },
        span: sp(),
    });
    f.block_mut(b_exit).set_term(Terminator::Return {
        value: Operand::copy_local(len),
        span: sp(),
    });

    let fid = m.add_function(f);
    m.entry_points.push(fid);
    verify_all(&mut m).expect("verify");
    m
}

fn build_columns_push_loop_module(n_items: i32) -> Module {
    let mut m = Module::new("c03_rev_jit_cols_loop");
    let et = m.add_table_type("u64_col", Type::U64);

    let mut f = Function::new("push_many", Type::U32, sp());
    f.is_pub = true;
    let cols = f.add_local("cols", Type::Columns(et), true, sp());
    let i = f.add_local("i", Type::I32, true, sp());
    let cond = f.add_local("c", Type::Bool, false, sp());
    let next = f.add_local("n", Type::I32, false, sp());
    let len = f.add_local("len", Type::U32, false, sp());

    let b_entry = f.add_block();
    let b_hdr = f.add_block();
    let b_body = f.add_block();
    let b_exit = f.add_block();
    f.entry_block = b_entry;

    f.block_mut(b_entry).push(Statement::Assign {
        place: Place::local(cols),
        rvalue: Rvalue::ColumnsNew {
            elem_type: et,
            capacity: Operand::Const(ConstValue::U32(0)),
        },
        span: sp(),
    });
    f.block_mut(b_entry).push(Statement::Assign {
        place: Place::local(i),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::I32(0))),
        span: sp(),
    });
    f.block_mut(b_entry).set_term(Terminator::Goto(b_hdr));

    f.block_mut(b_hdr).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Lt,
            lhs: Operand::copy_local(i),
            rhs: Operand::Const(ConstValue::I32(n_items)),
        },
        span: sp(),
    });
    f.block_mut(b_hdr).set_term(Terminator::Branch {
        cond: Operand::copy_local(cond),
        then_block: b_body,
        else_block: b_exit,
        span: sp(),
    });

    f.block_mut(b_body).push(Statement::ColumnsPush {
        columns: Place::local(cols),
        value: Operand::Const(ConstValue::U64(99)),
        span: sp(),
    });
    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(next),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::WrapAdd,
            lhs: Operand::copy_local(i),
            rhs: Operand::Const(ConstValue::I32(1)),
        },
        span: sp(),
    });
    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(i),
        rvalue: Rvalue::Use(Operand::copy_local(next)),
        span: sp(),
    });
    f.block_mut(b_body).set_term(Terminator::Goto(b_hdr));

    f.block_mut(b_exit).push(Statement::Assign {
        place: Place::local(len),
        rvalue: Rvalue::ColumnsLen {
            columns: Place::local(cols),
        },
        span: sp(),
    });
    f.block_mut(b_exit).set_term(Terminator::Return {
        value: Operand::copy_local(len),
        span: sp(),
    });

    let fid = m.add_function(f);
    m.entry_points.push(fid);
    verify_all(&mut m).expect("verify");
    m
}

fn build_columns_reserve_module() -> Module {
    let mut m = Module::new("c03_rev_jit_cols_res");
    let et = m.add_table_type("u64_col", Type::U64);
    let mut f = Function::new("res_cols", Type::U32, sp());
    f.is_pub = true;
    let init_cap = f.add_param("init_cap", Type::U32, false, sp());
    let add = f.add_param("add", Type::U32, false, sp());
    let cols = f.add_local("cols", Type::Columns(et), true, sp());
    let i = f.add_local("i", Type::U32, true, sp());
    let cond = f.add_local("c", Type::Bool, false, sp());
    let next = f.add_local("n", Type::U32, false, sp());
    let cap = f.add_local("cap", Type::U32, false, sp());

    let b_entry = f.add_block();
    let b_hdr = f.add_block();
    let b_body = f.add_block();
    let b_res = f.add_block();
    f.entry_block = b_entry;

    f.block_mut(b_entry).push(Statement::Assign {
        place: Place::local(cols),
        rvalue: Rvalue::ColumnsNew {
            elem_type: et,
            capacity: Operand::copy_local(init_cap),
        },
        span: sp(),
    });
    f.block_mut(b_entry).push(Statement::Assign {
        place: Place::local(i),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))),
        span: sp(),
    });
    f.block_mut(b_entry).set_term(Terminator::Goto(b_hdr));

    f.block_mut(b_hdr).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Lt,
            lhs: Operand::copy_local(i),
            rhs: Operand::copy_local(init_cap),
        },
        span: sp(),
    });
    f.block_mut(b_hdr).set_term(Terminator::Branch {
        cond: Operand::copy_local(cond),
        then_block: b_body,
        else_block: b_res,
        span: sp(),
    });

    f.block_mut(b_body).push(Statement::ColumnsPush {
        columns: Place::local(cols),
        value: Operand::Const(ConstValue::U64(1)),
        span: sp(),
    });
    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(next),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::WrapAdd,
            lhs: Operand::copy_local(i),
            rhs: Operand::Const(ConstValue::U32(1)),
        },
        span: sp(),
    });
    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(i),
        rvalue: Rvalue::Use(Operand::copy_local(next)),
        span: sp(),
    });
    f.block_mut(b_body).set_term(Terminator::Goto(b_hdr));

    f.block_mut(b_res).push(Statement::ColumnsReserve {
        columns: Place::local(cols),
        additional: Operand::copy_local(add),
        span: sp(),
    });
    f.block_mut(b_res).push(Statement::Assign {
        place: Place::local(cap),
        rvalue: Rvalue::ColumnsCap {
            columns: Place::local(cols),
        },
        span: sp(),
    });
    f.block_mut(b_res).set_term(Terminator::Return {
        value: Operand::copy_local(cap),
        span: sp(),
    });

    let fid = m.add_function(f);
    m.entry_points.push(fid);
    verify_all(&mut m).expect("verify");
    m
}

fn build_drop_loop_module(iters: i32) -> Module {
    let mut m = Module::new("c03_rev_jit_drop_loop");
    let mut f = Function::new("alloc_drop_loop", Type::I32, sp());
    f.is_pub = true;
    let i = f.add_local("i", Type::I32, true, sp());
    let cond = f.add_local("c", Type::Bool, false, sp());
    let next = f.add_local("n", Type::I32, false, sp());
    let arr_ty = Type::Array(Box::new(Type::U32), 256); // 1024 B
    let arr = f.add_local(
        "a",
        Type::Ref {
            mutable: true,
            inner: Box::new(arr_ty.clone()),
        },
        false,
        sp(),
    );

    let b_entry = f.add_block();
    let b_hdr = f.add_block();
    let b_body = f.add_block();
    let b_exit = f.add_block();
    f.entry_block = b_entry;

    f.block_mut(b_entry).push(Statement::Assign {
        place: Place::local(i),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::I32(0))),
        span: sp(),
    });
    f.block_mut(b_entry).set_term(Terminator::Goto(b_hdr));

    f.block_mut(b_hdr).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Lt,
            lhs: Operand::copy_local(i),
            rhs: Operand::Const(ConstValue::I32(iters)),
        },
        span: sp(),
    });
    f.block_mut(b_hdr).set_term(Terminator::Branch {
        cond: Operand::copy_local(cond),
        then_block: b_body,
        else_block: b_exit,
        span: sp(),
    });

    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(arr),
        rvalue: Rvalue::Alloc {
            ty: arr_ty,
            count: Operand::Const(ConstValue::U32(1)),
        },
        span: sp(),
    });
    f.block_mut(b_body).push(Statement::Drop {
        place: Place::local(arr),
        span: sp(),
    });
    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(next),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::WrapAdd,
            lhs: Operand::copy_local(i),
            rhs: Operand::Const(ConstValue::I32(1)),
        },
        span: sp(),
    });
    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(i),
        rvalue: Rvalue::Use(Operand::copy_local(next)),
        span: sp(),
    });
    f.block_mut(b_body).set_term(Terminator::Goto(b_hdr));

    f.block_mut(b_exit).set_term(Terminator::Return {
        value: Operand::copy_local(i),
        span: sp(),
    });

    let fid = m.add_function(f);
    m.entry_points.push(fid);
    verify_all(&mut m).expect("verify");
    m
}

#[test]
fn blind_table_insert_and_columns_push_must_obey_scope_budget() {
    let m_tbl = build_table_insert_loop_module(1000);
    let mut s_tbl = LiveSession::new(m_tbl, JitOptions::default()).expect("jit tbl");
    let tok = s_tbl.enter_memory_scope(128);
    let r_tbl = s_tbl.call_by_name("insert_many", vec![]);
    let stats_tbl = s_tbl.memory_budget_stats();
    s_tbl.leave_memory_scope(tok);
    assert!(
        matches!(r_tbl, Err(CraneliftError::Trap { code: TrapCode::OutOfMemory, .. })),
        "table.insert allocated 1000 u64s inside a 128 B scope budget! result={r_tbl:?} stats={stats_tbl:?}"
    );

    let m_cols = build_columns_push_loop_module(1000);
    let mut s_cols = LiveSession::new(m_cols, JitOptions::default()).expect("jit cols");
    let tok2 = s_cols.enter_memory_scope(128);
    let r_cols = s_cols.call_by_name("push_many", vec![]);
    let stats_cols = s_cols.memory_budget_stats();
    s_cols.leave_memory_scope(tok2);
    assert!(
        matches!(r_cols, Err(CraneliftError::Trap { code: TrapCode::OutOfMemory, .. })),
        "columns.push allocated 1000 u64s inside a 128 B scope budget! result={r_cols:?} stats={stats_cols:?}"
    );
}

#[test]
fn blind_failed_table_new_must_release_budget() {
    let mut m = Module::new("c03_rev_jit_tbl_fail");
    let et = m.add_table_type("u64_tbl", Type::U64);
    let tid = m.add_table("tbl", et);
    let mut f = Function::new("big_tbl", Type::Unit, sp());
    f.is_pub = true;
    let tbl = f.add_local("t", Type::Table(et), true, sp());
    let bb = f.add_block();
    f.entry_block = bb;
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(tbl),
        rvalue: Rvalue::TableNew {
            table_id: tid,
            capacity: Operand::Const(ConstValue::U32(u32::MAX)),
        },
        span: sp(),
    });
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(),
    });
    let fid = m.add_function(f);
    m.entry_points.push(fid);
    verify_all(&mut m).expect("verify");

    let mut s = LiveSession::new(m, JitOptions::default()).expect("jit");
    let tok = s.enter_memory_scope(u64::MAX / 2);
    let res = slime_test_allocator::fail_reservation::<u64, _>(u32::MAX as usize, || {
        s.call_by_name("big_tbl", vec![])
    });
    let stats = s.memory_budget_stats();
    s.leave_memory_scope(tok);
    assert!(
        matches!(res, Err(CraneliftError::Trap { code: TrapCode::OutOfMemory, .. })),
        "expected OOM, got {res:?}"
    );
    assert!(
        stats.peak_bytes >= u64::from(u32::MAX) * 8,
        "table was never charged: {stats:?}"
    );
    assert_eq!(
        stats.used_bytes, 0,
        "failed rt_table_new leaked {} charged bytes into memory_budget!",
        stats.used_bytes
    );
}

#[test]
fn blind_columns_reserve_charges_actual_doubled_growth() {
    let m = build_columns_reserve_module();
    let mut s = LiveSession::new(m, JitOptions::default()).expect("jit");
    let tok = s.enter_memory_scope(1_000_000);
    let cap = s
        .call_by_name("res_cols", vec![Value::U32(100), Value::U32(1)])
        .expect("reserve 1");
    let stats = s.memory_budget_stats();
    s.leave_memory_scope(tok);
    assert_eq!(cap, Value::U32(200));
    assert!(
        stats.peak_bytes >= 1600 && stats.used_bytes == 0,
        "columns.reserve(1) doubled cap 100->200 (1600 B), expected peak>=1600 and used==0 after drop, got {stats:?}"
    );
}

#[test]
fn blind_alloc_and_drop_in_loop_releases_budget() {
    let m = build_drop_loop_module(10);
    let mut s = LiveSession::new(m, JitOptions::default()).expect("jit");
    let tok = s.enter_memory_scope(4096);
    let res = s.call_by_name("alloc_drop_loop", vec![]);
    let stats = s.memory_budget_stats();
    s.leave_memory_scope(tok);
    assert_eq!(
        res.as_ref().ok(),
        Some(&Value::I32(10)),
        "alloc+drop 1024 B x 10 in a 4096 B scope must release dropped allocations! res={res:?} stats={stats:?}"
    );
}

#[test]
fn blind_dag_cumulative_stack_traps_oom_on_jit() {
    let mut m = Module::new("c03_rev_jit_dag_stack");
    let big = Type::Array(Box::new(Type::U32), 256 * 1024); // 1 MiB
    let mut ids = Vec::new();
    for i in 0..10 {
        let mut f = Function::new(format!("d{i}"), Type::I32, sp());
        f.is_pub = i == 0;
        let _buf = f.add_local("buf", big.clone(), false, sp());
        let b0 = f.add_block();
        f.entry_block = b0;
        ids.push(m.add_function(f));
    }
    for i in 0..10 {
        let b0 = m.functions[i].entry_block;
        if i + 1 < 10 {
            let b1 = m.functions[i].add_block();
            let r = m.functions[i].add_local("r", Type::I32, false, sp());
            m.functions[i].block_mut(b0).set_term(Terminator::Call {
                callee: Operand::FuncRef(ids[i + 1]),
                args: vec![],
                dst: Some(Place::local(r)),
                next: b1,
                span: sp(),
            });
            m.functions[i].block_mut(b1).set_term(Terminator::Return {
                value: Operand::copy_local(r),
                span: sp(),
            });
        } else {
            m.functions[i].block_mut(b0).set_term(Terminator::Return {
                value: Operand::Const(ConstValue::I32(7)),
                span: sp(),
            });
        }
    }
    m.entry_points.push(ids[0]);
    verify_all(&mut m).expect("verify");
    let mut s = LiveSession::new(m, JitOptions::default()).expect("jit");
    let res = s.call_by_name("d0", vec![]);
    assert!(
        matches!(res, Err(CraneliftError::Trap { code: TrapCode::OutOfMemory, .. })),
        "10 x 1 MiB acyclic DAG must trap OOM on JIT, got {res:?}"
    );
}
