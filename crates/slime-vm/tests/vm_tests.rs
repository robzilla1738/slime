#![allow(clippy::unwrap_used, missing_docs)]
use slime_mir::*;
use slime_vm::*;

fn sp(s: u32, e: u32) -> Span {
    Span::new(0, s, e)
}

#[test]
fn checked_overflow_and_div_zero_trap() {
    let mut m = Module::new("arith");
    let mut add = Function::new("add_i32", Type::I32, sp(0, 10));
    let a = add.add_param("a", Type::I32, false, sp(0, 2));
    let b = add.add_param("b", Type::I32, false, sp(3, 5));
    let out = add.add_local("out", Type::I32, false, sp(6, 9));
    let b0 = add.add_block();
    add.block_mut(b0).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::copy_local(a),
            rhs: Operand::copy_local(b),
        },
        span: sp(6, 9),
    });
    add.block_mut(b0).set_term(Terminator::Return {
        value: Operand::copy_local(out),
        span: sp(9, 10),
    });
    m.add_function(add);

    let mut div = Function::new("div_i32", Type::I32, sp(11, 20));
    let a = div.add_param("a", Type::I32, false, sp(11, 13));
    let b = div.add_param("b", Type::I32, false, sp(14, 16));
    let out = div.add_local("out", Type::I32, false, sp(17, 19));
    let b0 = div.add_block();
    div.block_mut(b0).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedDiv,
            lhs: Operand::copy_local(a),
            rhs: Operand::copy_local(b),
        },
        span: sp(17, 19),
    });
    div.block_mut(b0).set_term(Terminator::Return {
        value: Operand::copy_local(out),
        span: sp(19, 20),
    });
    m.add_function(div);

    verify_all(&mut m).unwrap();
    let mut vm = Vm::new(&m);

    assert_eq!(vm.call_by_name("add_i32", vec![Value::I32(20), Value::I32(22)]).unwrap(), Value::I32(42));
    match vm.call_by_name("add_i32", vec![Value::I32(i32::MAX), Value::I32(1)]) {
        Err(VmError::Trap { code: TrapCode::IntegerOverflow, .. }) => {}
        other => panic!("expected IntegerOverflow, got {other:?}"),
    }
    match vm.call_by_name("div_i32", vec![Value::I32(10), Value::I32(0)]) {
        Err(VmError::Trap { code: TrapCode::DivideByZero, .. }) => {}
        other => panic!("expected DivideByZero, got {other:?}"),
    }
    match vm.call_by_name("div_i32", vec![Value::I32(i32::MIN), Value::I32(-1)]) {
        Err(VmError::Trap { code: TrapCode::IntegerOverflow, .. }) => {}
        other => panic!("expected IntegerOverflow on MIN/-1, got {other:?}"),
    }
}

#[test]
fn soa_table_generations_exhaustion_wrong_table_and_pair_mut() {
    let mut t1 = TableInstance::new(
        0,
        None,
        vec![("val".into(), Type::I32)],
        4,
    );
    let mut t2 = TableInstance::new(
        1,
        None,
        vec![("val".into(), Type::I32)],
        4,
    );

    let (h0, _) = t1.insert(Value::I32(10)).unwrap();
    let (h1, _) = t1.insert(Value::I32(20)).unwrap();
    let (h2, _) = t1.insert(Value::I32(30)).unwrap();
    assert_eq!(t1.len(), 3);

    // Wrong table rejected.
    assert_eq!(t2.get(h0), Err(TrapCode::WrongTable));
    assert_eq!(t2.remove_stable(h0), Err(TrapCode::WrongTable));

    // pair_mut rejects aliasing and accepts disjoint handles.
    assert_eq!(t1.resolve_pair_mut(h0, h0), Err(TrapCode::AliasedPairMut));
    assert_eq!(t1.resolve_pair_mut(h0, h2), Ok((0, 2)));

    // Stable removal shifts h1->0, h2->1 and bumps slot 0 gen to 2.
    assert_eq!(t1.remove_stable(h0), Ok(true));
    assert_eq!(t1.get(h0), Err(TrapCode::StaleHandle));
    assert_eq!(t1.get_at(0), Ok(Value::I32(20)));
    assert_eq!(t1.get_at(1), Ok(Value::I32(30)));
    assert_eq!(t1.handle_at(0).unwrap(), h1);
    assert_eq!(t1.handle_at(1).unwrap(), h2);

    // Re-insert reuses slot 0 with gen 2.
    let (h0_new, _) = t1.insert(Value::I32(40)).unwrap();
    assert_eq!(h0_new.slot, 0);
    assert_eq!(h0_new.gen, 2);
    assert_eq!(t1.get(h0), Err(TrapCode::StaleHandle));
    assert_eq!(t1.get(h0_new), Ok(Value::I32(40)));

    // Generation exhaustion: never reuse wrapped slot!
    t1.set_slot_generation_for_test(0, u32::MAX);
    let max_h = HandleValue {
        table_id: 0,
        slot: 0,
        gen: u32::MAX,
    };
    assert_eq!(t1.remove_stable(max_h), Ok(true));
    assert!(t1.slots[0].exhausted);
    let (fresh, _) = t1.insert(Value::I32(99)).unwrap();
    assert_ne!(fresh.slot, 0, "exhausted slot must never be reused");
    assert_eq!(fresh.slot, 3);
    assert_eq!(fresh.gen, 1);

    // Snapshot & restore round-trip bit-identically.
    let snap = snapshot_world(&Value::Table(t1.clone())).unwrap();
    let restored = restore_world(&snap).unwrap();
    let snap2 = snapshot_world(&restored).unwrap();
    assert_eq!(snap, snap2);
    assert_eq!(snap.hash(), snap2.hash());
}

#[test]
fn table_retain_mut_and_pair_mut_and_write_trace_in_vm() {
    let mut m = Module::new("particles_vm");
    let pid = m.add_struct(StructDef {
        id: StructId(0),
        name: "P".into(),
        fields: vec![
            FieldDef { name: "x".into(), ty: Type::I32, span: sp(0, 1), default_value: None },
            FieldDef { name: "life".into(), ty: Type::I32, span: sp(0, 1), default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span: sp(0, 1),
    });
    let etid = m.add_table_type("P", Type::Struct(pid));
    let tid = m.add_table("ps", etid);

    // retain callback: decrements life by `dt`; returns life > 0.
    let mut cb = Function::new("step_cb", Type::Bool, sp(0, 1));
    cb.is_no_alloc = true;
    let rp = cb.add_param("p", Type::Ref { mutable: true, inner: Box::new(Type::Struct(pid)) }, true, sp(0, 1));
    let dt = cb.add_param("dt", Type::I32, false, sp(0, 1));
    let cur_life = cb.add_local("cl", Type::I32, false, sp(0, 1));
    let next_life = cb.add_local("nl", Type::I32, false, sp(0, 1));
    let keep = cb.add_local("keep", Type::Bool, false, sp(0, 1));
    let b0 = cb.add_block();
    cb.block_mut(b0).push(Statement::Assign {
        place: Place::local(cur_life),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(rp).deref().field(1))),
        span: sp(0, 1),
    });
    cb.block_mut(b0).push(Statement::Assign {
        place: Place::local(next_life),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedSub,
            lhs: Operand::copy_local(cur_life),
            rhs: Operand::copy_local(dt),
        },
        span: sp(0, 1),
    });
    cb.block_mut(b0).push(Statement::Assign {
        place: Place::local(rp).deref().field(1),
        rvalue: Rvalue::Use(Operand::copy_local(next_life)),
        span: sp(10, 20),
    });
    cb.block_mut(b0).push(Statement::Assign {
        place: Place::local(keep),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Gt,
            lhs: Operand::copy_local(next_life),
            rhs: Operand::Const(ConstValue::I32(0)),
        },
        span: sp(0, 1),
    });
    cb.block_mut(b0).set_term(Terminator::Return {
        value: Operand::copy_local(keep),
        span: sp(0, 1),
    });
    let cb_id = m.add_function(cb);

    let mut run = Function::new("run", Type::I32, sp(0, 1));
    let tbl = run.add_local("tbl", Type::Table(etid), true, sp(0, 1));
    let p1 = run.add_local("p1", Type::Struct(pid), false, sp(0, 1));
    let p2 = run.add_local("p2", Type::Struct(pid), false, sp(0, 1));
    let p3 = run.add_local("p3", Type::Struct(pid), false, sp(0, 1));
    let _h = run.add_local("h", Type::Handle(tid), false, sp(0, 1));
    let len = run.add_local("len", Type::U32, false, sp(0, 1));
    let row0 = run.add_local("row0", Type::Struct(pid), false, sp(0, 1));
    let res = run.add_local("res", Type::I32, false, sp(0, 1));
    let b0 = run.add_block();
    run.block_mut(b0).push(Statement::Assign {
        place: Place::local(tbl),
        rvalue: Rvalue::TableNew { table_id: tid, capacity: Operand::Const(ConstValue::U32(8)) },
        span: sp(0, 1),
    });
    for (loc, x, life) in [(p1, 1, 1), (p2, 2, 5), (p3, 3, 2)] {
        run.block_mut(b0).push(Statement::Assign {
            place: Place::local(loc),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Struct(pid),
                operands: vec![Operand::Const(ConstValue::I32(x)), Operand::Const(ConstValue::I32(life))],
            },
            span: sp(0, 1),
        });
        run.block_mut(b0).push(Statement::Assign {
            place: Place::local(_h),
            rvalue: Rvalue::TableInsert { table: Place::local(tbl), value: Operand::copy_local(loc) },
            span: sp(0, 1),
        });
    }
    run.block_mut(b0).push(Statement::TableRetainMut {
        table: Place::local(tbl),
        callback: cb_id,
        extra_args: vec![Operand::Const(ConstValue::I32(1))],
        span: sp(0, 1),
    });
    run.block_mut(b0).push(Statement::Assign {
        place: Place::local(len),
        rvalue: Rvalue::TableLen { table: Place::local(tbl) },
        span: sp(0, 1),
    });
    run.block_mut(b0).push(Statement::Assign {
        place: Place::local(row0),
        rvalue: Rvalue::TableGetAt { table: Place::local(tbl), dense_index: Operand::Const(ConstValue::U32(0)) },
        span: sp(0, 1),
    });
    // Pack len * 100 + row0.x (2 * 100 + 2 = 202)
    let len_i = run.add_local("li", Type::I32, false, sp(0, 1));
    let l100 = run.add_local("l100", Type::I32, false, sp(0, 1));
    run.block_mut(b0).push(Statement::Assign {
        place: Place::local(len_i),
        rvalue: Rvalue::Cast { kind: CastKind::U32ToI32Checked, operand: Operand::copy_local(len) },
        span: sp(0, 1),
    });
    run.block_mut(b0).push(Statement::Assign {
        place: Place::local(l100),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedMul,
            lhs: Operand::copy_local(len_i),
            rhs: Operand::Const(ConstValue::I32(100)),
        },
        span: sp(0, 1),
    });
    run.block_mut(b0).push(Statement::Assign {
        place: Place::local(res),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::copy_local(l100),
            rhs: Operand::Copy(Place::local(row0).field(0)),
        },
        span: sp(0, 1),
    });
    run.block_mut(b0).set_term(Terminator::Return {
        value: Operand::copy_local(res),
        span: sp(0, 1),
    });
    m.add_function(run);

    verify_all(&mut m).unwrap();
    let mut vm = Vm::new(&m);
    let mut caps = NullCapabilities;
    let mut tracer = VecWriteTracer::default();
    let out = vm.call_by_name_with_caps("run", vec![], &mut caps, Some(&mut tracer)).unwrap();
    assert_eq!(out, Value::I32(202));
    assert_eq!(vm.drop_count, 1, "local table should be deterministically dropped");
    assert!(tracer.events.iter().any(|e| e.span == sp(10, 20)), "write tracer must capture field writes");
}

#[test]
fn capability_provider_swapping() {
    let mut m = Module::new("caps");
    let mut f = Function::new("tick", Type::I32, sp(0, 1));
    f.needs.insert("Clock");
    let dt = f.add_local("dt", Type::I32, false, sp(0, 1));
    let b0 = f.add_block();
    f.block_mut(b0).push(Statement::CapabilityCall {
        cap: "Clock".into(),
        method: "delta_ms".into(),
        args: vec![],
        dst: Some(Place::local(dt)),
        span: sp(0, 1),
    });
    f.block_mut(b0).set_term(Terminator::Return {
        value: Operand::copy_local(dt),
        span: sp(0, 1),
    });
    m.add_function(f);

    verify_all(&mut m).unwrap();
    let mut vm = Vm::new(&m);
    let mut scripted = ScriptedCapabilities::new();
    scripted.push_response("Clock", "delta_ms", Value::I32(16));
    assert_eq!(vm.call_by_name_with_caps("tick", vec![], &mut scripted, None).unwrap(), Value::I32(16));
    assert_eq!(scripted.log.len(), 1);
    assert_eq!(vm.call_by_name("tick", vec![]), Err(VmError::Trap {
        code: TrapCode::MissingCapability,
        message: "capability call `Clock.delta_ms` failed".into(),
        span: sp(0, 1),
    }));
}
#[test]
fn moving_copy_data_keeps_the_original_value() {
    let span = Span::synthetic();
    for projected in [false, true] {
        let mut m = Module::new("copy_move");
        let mut f = Function::new("twice", Type::I32, span);
        let (ty, input) = if projected {
            (Type::Tuple(vec![Type::I32]), Value::Tuple(vec![Value::I32(21)]))
        } else {
            (Type::I32, Value::I32(21))
        };
        let x = f.add_param("x", ty, false, span);
        let src = if projected { Place::local(x).field(0) } else { Place::local(x) };
        let total = f.add_local("sum", Type::I32, false, span);
        let b = f.add_block();
        f.block_mut(b).push(Statement::Assign {
            place: Place::local(total),
            span,
            rvalue: Rvalue::BinaryOp {
                op: BinOp::CheckedAdd,
                lhs: Operand::Move(src.clone()),
                rhs: Operand::Copy(src),
            },
        });
        f.block_mut(b).set_term(Terminator::Return {
            value: Operand::copy_local(total),
            span,
        });
        m.add_function(f);
        verify_all(&mut m).expect("copy data stays initialized");
        assert_eq!(
            Vm::new(&m).call_by_name("twice", vec![input]),
            Ok(Value::I32(42))
        );
    }
}
