//! Live VM pause/capture/restore/resume verification tests for W04.

use slime_mir::{
    verify_all, BinOp, BlockId, ConstValue, FuncId, Function, GlobalDef, GlobalId, LocalId,
    MirIntrinsic, Module, Operand, Place, Rvalue, Span, Statement, Terminator, Type,
};
use slime_vm::{NullCapabilities, Value, Vm, VmCallStatus};

fn add_intr(
    m: &mut Module,
    name: &str,
    params: Vec<(&str, Type, bool)>,
    ret: Type,
    intr: MirIntrinsic,
) -> FuncId {
    let span = Span::synthetic();
    let mut f = Function::new(name, ret, span);
    for (pname, pty, is_ref) in params {
        f.add_param(pname, pty, is_ref, span);
    }
    f.intrinsic = Some(intr);
    m.add_function(f)
}

fn call_ret(
    f: &mut Function,
    bb: BlockId,
    callee: FuncId,
    args: Vec<Operand>,
    dst: Option<LocalId>,
    next: BlockId,
) {
    f.block_mut(bb).set_term(Terminator::Call {
        callee: Operand::FuncRef(callee),
        args,
        dst: dst.map(Place::local),
        next,
        span: Span::synthetic(),
    });
}

fn build_test_module() -> Module {
    let span = Span::synthetic();
    let mut m = Module::new("w04_vm_test");
    let g_acc = m.add_global(GlobalDef {
        id: GlobalId(0),
        name: "acc".into(),
        ty: Type::I64,
        init: ConstValue::I64(7),
        is_param: false,
        is_mut: true,
        span,
    });
    let g_ch = m.add_global(GlobalDef {
        id: GlobalId(0),
        name: "g_ch".into(),
        ty: Type::U64,
        init: ConstValue::U64(0),
        is_param: false,
        is_mut: true,
        span,
    });

    // compute(n: i64) -> i64
    let mut compute = Function::new("compute", Type::I64, span);
    let n = compute.add_param("n", Type::I64, false, span);
    let acc = compute.add_local("acc", Type::I64, true, span);
    let i = compute.add_local("i", Type::I64, true, span);
    let cond = compute.add_local("cond", Type::Bool, false, span);
    let tmp = compute.add_local("tmp", Type::I64, false, span);
    let b0 = compute.add_block();
    let b1 = compute.add_block();
    let b2 = compute.add_block();
    let b3 = compute.add_block();
    compute.block_mut(b0).push(Statement::Assign {
        place: Place::local(acc),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::I64(1))),
        span,
    });
    compute.block_mut(b0).push(Statement::Assign {
        place: Place::local(i),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::I64(0))),
        span,
    });
    compute.block_mut(b0).set_term(Terminator::Goto(b1));
    compute.block_mut(b1).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Lt,
            lhs: Operand::copy_local(i),
            rhs: Operand::copy_local(n),
        },
        span,
    });
    compute.block_mut(b1).set_term(Terminator::Branch {
        cond: Operand::copy_local(cond),
        then_block: b2,
        else_block: b3,
        span,
    });
    compute.block_mut(b2).push(Statement::Assign {
        place: Place::local(tmp),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedMul,
            lhs: Operand::copy_local(acc),
            rhs: Operand::Const(ConstValue::I64(31)),
        },
        span,
    });
    compute.block_mut(b2).push(Statement::Assign {
        place: Place::local(acc),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::copy_local(tmp),
            rhs: Operand::copy_local(i),
        },
        span,
    });
    compute.block_mut(b2).push(Statement::Assign {
        place: Place::local(acc),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedRem,
            lhs: Operand::copy_local(acc),
            rhs: Operand::Const(ConstValue::I64(1_000_000_007)),
        },
        span,
    });
    compute.block_mut(b2).push(Statement::Assign {
        place: Place::local(i),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::copy_local(i),
            rhs: Operand::Const(ConstValue::I64(1)),
        },
        span,
    });
    compute.block_mut(b2).push(Statement::WriteGlobal {
        global: g_acc,
        value: Operand::copy_local(acc),
        span,
    });
    compute.block_mut(b2).set_term(Terminator::Goto(b1));
    compute.block_mut(b3).set_term(Terminator::Return {
        value: Operand::copy_local(acc),
        span,
    });
    m.add_function(compute);

    let ref_i64 = Type::Ref {
        mutable: true,
        inner: Box::new(Type::I64),
    };
    let ch_new = add_intr(&mut m, "ch_new", vec![("cap", Type::U64, false)], Type::U64, MirIntrinsic::ChanNew { elem_ty: Type::I64 });
    let ch_send = add_intr(&mut m, "ch_send", vec![("h", Type::U64, false), ("v", Type::I64, false)], Type::Bool, MirIntrinsic::ChanSend { elem_ty: Type::I64 });
    let ch_recv = add_intr(&mut m, "ch_recv", vec![("h", Type::U64, false), ("dl", Type::U64, false), ("out", ref_i64.clone(), true)], Type::I32, MirIntrinsic::ChanRecvWait { elem_ty: Type::I64 });

    // consumer parks on ChanRecvWait until producer sends 5 values.
    let mut consumer = Function::new("consumer", Type::I32, span);
    let _ctx = consumer.add_param("ctx", Type::U64, false, span);
    let ch = consumer.add_local("ch", Type::U64, false, span);
    let k = consumer.add_local("k", Type::I64, true, span);
    let sum = consumer.add_local("sum", Type::I64, true, span);
    let out = consumer.add_local("out", Type::I64, true, span);
    let out_ref = consumer.add_local("out_ref", ref_i64, false, span);
    let cond = consumer.add_local("cond", Type::Bool, false, span);
    let tmp = consumer.add_local("tmp", Type::I64, false, span);
    let b0 = consumer.add_block();
    let b1 = consumer.add_block();
    let b2 = consumer.add_block();
    let b3 = consumer.add_block();
    let b4 = consumer.add_block();
    consumer.block_mut(b0).push(Statement::Assign { place: Place::local(ch), rvalue: Rvalue::ReadGlobal(g_ch), span });
    consumer.block_mut(b0).push(Statement::Assign { place: Place::local(k), rvalue: Rvalue::Use(Operand::Const(ConstValue::I64(0))), span });
    consumer.block_mut(b0).push(Statement::Assign { place: Place::local(sum), rvalue: Rvalue::Use(Operand::Const(ConstValue::I64(0))), span });
    consumer.block_mut(b0).push(Statement::Assign { place: Place::local(out), rvalue: Rvalue::Use(Operand::Const(ConstValue::I64(0))), span });
    consumer.block_mut(b0).set_term(Terminator::Goto(b1));
    consumer.block_mut(b1).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(k), rhs: Operand::Const(ConstValue::I64(5)) },
        span,
    });
    consumer.block_mut(b1).set_term(Terminator::Branch { cond: Operand::copy_local(cond), then_block: b2, else_block: b4, span });
    consumer.block_mut(b2).push(Statement::Assign {
        place: Place::local(out_ref),
        rvalue: Rvalue::Borrow { mutable: true, place: Place::local(out) },
        span,
    });
    call_ret(&mut consumer, b2, ch_recv, vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(u64::MAX)), Operand::Move(Place::local(out_ref))], None, b3);
    consumer.block_mut(b3).push(Statement::Assign {
        place: Place::local(tmp),
        rvalue: Rvalue::BinaryOp { op: BinOp::CheckedMul, lhs: Operand::copy_local(sum), rhs: Operand::Const(ConstValue::I64(3)) },
        span,
    });
    consumer.block_mut(b3).push(Statement::Assign {
        place: Place::local(sum),
        rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(tmp), rhs: Operand::copy_local(out) },
        span,
    });
    consumer.block_mut(b3).push(Statement::WriteGlobal { global: g_acc, value: Operand::copy_local(sum), span });
    consumer.block_mut(b3).push(Statement::Assign {
        place: Place::local(k),
        rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(k), rhs: Operand::Const(ConstValue::I64(1)) },
        span,
    });
    consumer.block_mut(b3).set_term(Terminator::Goto(b1));
    consumer.block_mut(b4).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span });
    let consumer_id = m.add_function(consumer);

    // producer sends 5 values after consumer is scheduled first (forces real parking!).
    let mut producer = Function::new("producer", Type::I32, span);
    let _ctx = producer.add_param("ctx", Type::U64, false, span);
    let ch = producer.add_local("ch", Type::U64, false, span);
    let k = producer.add_local("k", Type::I64, true, span);
    let cond = producer.add_local("cond", Type::Bool, false, span);
    let val = producer.add_local("val", Type::I64, false, span);
    let b0 = producer.add_block();
    let b1 = producer.add_block();
    let b2 = producer.add_block();
    let b3 = producer.add_block();
    let b4 = producer.add_block();
    producer.block_mut(b0).push(Statement::Assign { place: Place::local(ch), rvalue: Rvalue::ReadGlobal(g_ch), span });
    producer.block_mut(b0).push(Statement::Assign { place: Place::local(k), rvalue: Rvalue::Use(Operand::Const(ConstValue::I64(1))), span });
    producer.block_mut(b0).set_term(Terminator::Goto(b1));
    producer.block_mut(b1).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp { op: BinOp::Le, lhs: Operand::copy_local(k), rhs: Operand::Const(ConstValue::I64(5)) },
        span,
    });
    producer.block_mut(b1).set_term(Terminator::Branch { cond: Operand::copy_local(cond), then_block: b2, else_block: b4, span });
    producer.block_mut(b2).push(Statement::Assign {
        place: Place::local(val),
        rvalue: Rvalue::BinaryOp { op: BinOp::CheckedMul, lhs: Operand::copy_local(k), rhs: Operand::Const(ConstValue::I64(11)) },
        span,
    });
    call_ret(&mut producer, b2, ch_send, vec![Operand::copy_local(ch), Operand::copy_local(val)], None, b3);
    producer.block_mut(b3).push(Statement::Assign {
        place: Place::local(k),
        rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(k), rhs: Operand::Const(ConstValue::I64(1)) },
        span,
    });
    producer.block_mut(b3).set_term(Terminator::Goto(b1));
    producer.block_mut(b4).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span });
    let producer_id = m.add_function(producer);

    let scope = add_intr(
        &mut m,
        "scope_run",
        vec![("ctx", Type::U64, false)],
        Type::I32,
        MirIntrinsic::TaskScopeRun {
            tasks: vec![consumer_id, producer_id],
            on_cancel: vec![],
        },
    );

    let mut coord = Function::new("coord_main", Type::I64, span);
    let ch = coord.add_local("ch", Type::U64, false, span);
    let res = coord.add_local("res", Type::I64, false, span);
    let b0 = coord.add_block();
    let b1 = coord.add_block();
    let b2 = coord.add_block();
    call_ret(&mut coord, b0, ch_new, vec![Operand::Const(ConstValue::U64(4))], Some(ch), b1);
    coord.block_mut(b1).push(Statement::WriteGlobal { global: g_ch, value: Operand::copy_local(ch), span });
    call_ret(&mut coord, b1, scope, vec![Operand::Const(ConstValue::U64(0))], None, b2);
    coord.block_mut(b2).push(Statement::Assign { place: Place::local(res), rvalue: Rvalue::ReadGlobal(g_acc), span });
    coord.block_mut(b2).set_term(Terminator::Return { value: Operand::copy_local(res), span });
    m.add_function(coord);

    verify_all(&mut m).expect("verify MIR");
    m
}

#[test]
fn vm_pause_capture_restore_matches_unbroken_across_every_step() {
    let m = build_test_module();
    let mut caps = NullCapabilities;

    let mut base_vm = Vm::new(&m);
    let base_res = base_vm
        .call_by_name_with_caps("compute", vec![Value::I64(25)], &mut caps, None)
        .expect("unbroken compute");
    let total_steps = base_vm.steps;
    assert!(total_steps > 50);

    for step_cut in 1..total_steps {
        let mut vm = Vm::new(&m);
        match vm
            .call_by_name_until_step("compute", vec![Value::I64(25)], step_cut, &mut caps)
            .expect("step until cut")
        {
            VmCallStatus::Paused {
                resume_active,
                quantum_end,
            } => {
                let snap = vm
                    .capture_exec_snapshot(resume_active, quantum_end)
                    .expect("capture");
                let mut restored = Vm::restore_exec_snapshot(&m, snap).expect("restore");
                let VmCallStatus::Completed(val) = restored
                    .resume_until_step(resume_active, quantum_end, u64::MAX, &mut caps)
                    .expect("resume")
                else {
                    panic!("expected completion at cut {step_cut}");
                };
                assert!(val.bit_eq(&base_res), "cut {step_cut}: {val:?} vs {base_res:?}");
                assert_eq!(restored.steps, total_steps);
                assert!(restored.globals[0].bit_eq(&base_vm.globals[0]));
            }
            VmCallStatus::Completed(val) => {
                assert!(val.bit_eq(&base_res));
            }
        }
    }
}

#[test]
fn vm_cooperative_multitask_pause_capture_restore_exact_parity() {
    let m = build_test_module();
    let mut caps = NullCapabilities;

    let mut base_vm = Vm::new(&m);
    let base_res = base_vm
        .call_by_name_with_caps("coord_main", vec![], &mut caps, None)
        .expect("unbroken coord_main");
    let total_steps = base_vm.steps;
    // (((((0*3+11)*3+22)*3+33)*3+44)*3+55) = 1969
    assert_eq!(base_res, Value::I64(1969));

    let mut paused_count = 0usize;
    let mut saw_parked_frames = false;
    for step_cut in 1..total_steps {
        let mut vm = Vm::new(&m);
        match vm
            .call_by_name_until_step("coord_main", vec![], step_cut, &mut caps)
            .expect("coord until cut")
        {
            VmCallStatus::Paused {
                resume_active,
                quantum_end,
            } => {
                paused_count += 1;
                let snap = vm
                    .capture_exec_snapshot(resume_active, quantum_end)
                    .expect("capture multitask");
                if let Some(ref sched) = snap.scheduler {
                    if sched.tasks.values().any(|t| t.saved_frames.is_some()) {
                        saw_parked_frames = true;
                    }
                }
                let mut restored = Vm::restore_exec_snapshot(&m, snap).expect("restore multitask");
                let VmCallStatus::Completed(val) = restored
                    .resume_until_step(resume_active, quantum_end, u64::MAX, &mut caps)
                    .expect("resume multitask")
                else {
                    panic!("expected completion at cut {step_cut}");
                };
                assert!(
                    val.bit_eq(&base_res),
                    "multitask cut {step_cut}: {val:?} vs {base_res:?}"
                );
                assert_eq!(restored.steps, total_steps);
            }
            VmCallStatus::Completed(val) => {
                assert!(val.bit_eq(&base_res));
            }
        }
    }
    assert!(paused_count > 30, "expected real mid-scheduler pauses, got {paused_count}");
    assert!(saw_parked_frames, "expected at least one snapshot capturing parked CompactFrameBuf");
}

#[test]
fn vm_restore_rejects_bad_pending_start_saved_frames_and_truncated_locals() {
    use slime_vm::{VmCompactFrameSnapshot, VmPendingStartSnapshot};

    let m = build_test_module();
    let mut caps = NullCapabilities;
    let mut vm = Vm::new(&m);
    let VmCallStatus::Paused {
        resume_active,
        quantum_end,
    } = vm
        .call_by_name_until_step("compute", vec![Value::I64(5)], 5, &mut caps)
        .expect("pause")
    else {
        panic!("expected pause");
    };
    let good = vm
        .capture_exec_snapshot(resume_active, quantum_end)
        .expect("capture");

    // Truncated frame.locals must be rejected instead of panicking on resume.
    let mut bad_locals = good.clone();
    bad_locals.frames[0].locals.clear();
    assert!(
        Vm::restore_exec_snapshot(&m, bad_locals).is_err(),
        "expected truncated frame.locals rejection"
    );

    // Build a multi-task snapshot with a scheduler to test task-level checks.
    let m2 = build_test_module();
    let mut vm2 = Vm::new(&m2);
    let mut caps2 = NullCapabilities;
    let VmCallStatus::Paused {
        resume_active: ra2,
        quantum_end: qe2,
    } = vm2
        .call_by_name_until_step("coord_main", vec![], 5, &mut caps2)
        .expect("coord pause")
    else {
        panic!("expected coord pause");
    };
    let good2 = vm2.capture_exec_snapshot(ra2, qe2).expect("coord capture");

    // OOB pending_start.func_id must be rejected.
    let mut bad_ps = good2.clone();
    let s = bad_ps.scheduler.as_mut().expect("scheduler");
    let root = s.root_task;
    s.tasks.get_mut(&root).expect("root").pending_start = Some(VmPendingStartSnapshot {
        func_id: FuncId(999),
        context: 0,
        on_cancel: None,
        discard: None,
    });
    assert!(
        Vm::restore_exec_snapshot(&m2, bad_ps).is_err(),
        "expected OOB pending_start.func_id rejection"
    );

    // Corrupt saved_frames + invalid base_depth must be rejected without panicking.
    let mut bad_sf = good2;
    let s2 = bad_sf.scheduler.as_mut().expect("scheduler");
    let root2 = s2.root_task;
    let rt = s2.tasks.get_mut(&root2).expect("root");
    rt.base_depth = 99;
    rt.top_depth = 100;
    rt.saved_frames = Some(VmCompactFrameSnapshot {
        frame_count: 1,
        bytes: vec![0xfe],
        cold: None,
    });
    assert!(
        Vm::restore_exec_snapshot(&m2, bad_sf).is_err(),
        "expected corrupt saved_frames rejection"
    );
}

#[test]
fn restore_validates_callee_ret_block_against_caller() {
    let span = Span::synthetic();
    let mut m = Module::new("w04_ret_block_test");

    // 1-block callee returning its argument + 1.
    let mut callee = Function::new("leaf", Type::I64, span);
    let p0 = callee.add_param("x", Type::I64, false, span);
    let c_bb0 = callee.add_block();
    let sum = callee.add_local("sum", Type::I64, false, span);
    callee.entry_block = c_bb0;
    callee.block_mut(c_bb0).stmts.push(Statement::Assign {
        place: Place::local(sum),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::WrapAdd,
            lhs: Operand::copy_local(p0),
            rhs: Operand::Const(ConstValue::I64(1)),
        },
        span,
    });
    callee.block_mut(c_bb0).set_term(Terminator::Return {
        value: Operand::copy_local(sum),
        span,
    });
    let callee_id = m.add_function(callee);

    // 2-block caller: bb0 calls `leaf` with ret_block = bb1 (index 1 >= callee.blocks.len() == 1).
    let mut caller = Function::new("main", Type::I64, span);
    let m_bb0 = caller.add_block();
    let m_bb1 = caller.add_block();
    let res = caller.add_local("res", Type::I64, false, span);
    caller.entry_block = m_bb0;
    call_ret(
        &mut caller,
        m_bb0,
        callee_id,
        vec![Operand::Const(ConstValue::I64(41))],
        Some(res),
        m_bb1,
    );
    caller.block_mut(m_bb1).set_term(Terminator::Return {
        value: Operand::copy_local(res),
        span,
    });
    m.add_function(caller);
    let _ = verify_all(&mut m).expect("verify");

    let mut vm = Vm::new(&m);
    let mut caps = NullCapabilities;
    let VmCallStatus::Paused {
        resume_active,
        quantum_end,
    } = vm
        .call_by_name_until_step("main", vec![], 2, &mut caps)
        .expect("pause inside 1-block callee")
    else {
        panic!("expected pause inside leaf");
    };
    let snap = vm.capture_exec_snapshot(resume_active, quantum_end).expect("capture");
    assert_eq!(snap.frames.len(), 2);
    assert_eq!(snap.frames[1].ret_block, m_bb1);

    // Valid snapshot with callee ret_block indexing caller's bb1 must restore and finish as 42.
    let mut restored = Vm::restore_exec_snapshot(&m, snap.clone()).expect("restore inside leaf");
    let VmCallStatus::Completed(val) = restored
        .resume_until_step(resume_active, quantum_end, u64::MAX, &mut caps)
        .expect("resume")
    else {
        panic!("expected return");
    };
    assert!(val.bit_eq(&Value::I64(42)));

    // Corrupting callee ret_block past caller.blocks.len() must still be rejected.
    let mut bad = snap;
    bad.frames[1].ret_block = BlockId(2);
    assert!(
        Vm::restore_exec_snapshot(&m, bad).is_err(),
        "expected OOB caller ret_block rejection"
    );
}
