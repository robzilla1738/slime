//! Regression tests for X10 closure defects in `slime_vm::embed`.

use slime_mir::{
    AggregateKind, BinOp, ConstValue, FieldDef, FuncId, Function, GlobalDef, GlobalId, LocalId,
    Module, Operand, Place, Projection, Rvalue, Span, Statement, StructDef, StructId, Terminator,
    TrapCode, Type,
};
use slime_vm::embed::{
    CallRecordKind, CapabilityGrant, EmbedError, EmbedHost, HostCallCtx, HostHandler, InstanceId,
    InstanceSpec, StateMigration,
};
use slime_vm::Value;

fn sp(file: u32, line: u32) -> Span {
    Span::new(file, line, line.saturating_add(1))
}

fn add_global(m: &mut Module, name: &str, init: i64) -> GlobalId {
    m.add_global(GlobalDef {
        id: GlobalId(0),
        name: name.to_owned(),
        ty: Type::I64,
        init: ConstValue::I64(init),
        is_param: false,
        is_mut: true,
        span: sp(0, 1),
    })
}

fn add_pub_fn(m: &mut Module, name: &str, params: &[(&str, Type)], ret: Type) -> FuncId {
    let mut f = Function::new(name, ret, sp(0, 1));
    f.is_pub = true;
    for (pn, pty) in params {
        f.add_param(*pn, pty.clone(), false, sp(0, 1));
    }
    m.add_function(f)
}

fn build_array_loop_module(name: &str, loops: i64) -> Module {
    let mut m = Module::new(name);
    let f = add_pub_fn(&mut m, "build_arrays", &[], Type::I64);
    let i = m.functions[f.index()].add_local("i", Type::I64, true, sp(0, 2));
    let cond = m.functions[f.index()].add_local("cond", Type::Bool, false, sp(0, 3));
    let next = m.functions[f.index()].add_local("next", Type::I64, false, sp(0, 4));
    let arr = m.functions[f.index()].add_local(
        "arr",
        Type::Array(Box::new(Type::I64), 4),
        true,
        sp(0, 5),
    );
    let bb0 = m.functions[f.index()].add_block();
    let bb_hdr = m.functions[f.index()].add_block();
    let bb_body = m.functions[f.index()].add_block();
    let bb_exit = m.functions[f.index()].add_block();

    m.functions[f.index()].block_mut(bb0).push(Statement::Assign {
        place: Place::local(i),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::I64(0))),
        span: sp(0, 2),
    });
    m.functions[f.index()].block_mut(bb0).set_term(Terminator::Goto(bb_hdr));

    m.functions[f.index()].block_mut(bb_hdr).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Lt,
            lhs: Operand::Copy(Place::local(i)),
            rhs: Operand::Const(ConstValue::I64(loops)),
        },
        span: sp(0, 3),
    });
    m.functions[f.index()].block_mut(bb_hdr).set_term(Terminator::Branch {
        cond: Operand::Copy(Place::local(cond)),
        then_block: bb_body,
        else_block: bb_exit,
        span: sp(0, 3),
    });

    m.functions[f.index()].block_mut(bb_body).push(Statement::Assign {
        place: Place::local(arr),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Array(Type::I64),
            operands: vec![
                Operand::Copy(Place::local(i)),
                Operand::Const(ConstValue::I64(2)),
                Operand::Const(ConstValue::I64(3)),
                Operand::Const(ConstValue::I64(4)),
            ],
        },
        span: sp(0, 5),
    });
    m.functions[f.index()].block_mut(bb_body).push(Statement::Assign {
        place: Place::local(next),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::Copy(Place::local(i)),
            rhs: Operand::Const(ConstValue::I64(1)),
        },
        span: sp(0, 4),
    });
    m.functions[f.index()].block_mut(bb_body).push(Statement::Assign {
        place: Place::local(i),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(next))),
        span: sp(0, 4),
    });
    m.functions[f.index()].block_mut(bb_body).set_term(Terminator::Goto(bb_hdr));

    m.functions[f.index()].block_mut(bb_exit).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(i)),
        span: sp(0, 6),
    });
    m
}

fn build_struct_array_module(name: &str, loops: i64) -> Module {
    let mut m = Module::new(name);
    let sid = m.add_struct(StructDef {
        id: StructId(0),
        name: "Big".to_owned(),
        fields: vec![
            FieldDef { name: "a".to_owned(), ty: Type::I64, span: sp(0, 1), default_value: None },
            FieldDef { name: "b".to_owned(), ty: Type::I64, span: sp(0, 1), default_value: None },
            FieldDef { name: "c".to_owned(), ty: Type::I64, span: sp(0, 1), default_value: None },
            FieldDef { name: "d".to_owned(), ty: Type::I64, span: sp(0, 1), default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span: sp(0, 1),
    });
    let big_ty = Type::Struct(sid);
    let f = add_pub_fn(&mut m, "build_big", &[], Type::I64);
    let i = m.functions[f.index()].add_local("i", Type::I64, true, sp(0, 2));
    let cond = m.functions[f.index()].add_local("cond", Type::Bool, false, sp(0, 3));
    let next = m.functions[f.index()].add_local("next", Type::I64, false, sp(0, 4));
    let elem = m.functions[f.index()].add_local("elem", big_ty.clone(), false, sp(0, 5));
    let arr = m.functions[f.index()].add_local(
        "arr",
        Type::Array(Box::new(big_ty.clone()), 4),
        true,
        sp(0, 6),
    );
    let bb0 = m.functions[f.index()].add_block();
    let bb_hdr = m.functions[f.index()].add_block();
    let bb_body = m.functions[f.index()].add_block();
    let bb_exit = m.functions[f.index()].add_block();

    m.functions[f.index()].block_mut(bb0).push(Statement::Assign {
        place: Place::local(i),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::I64(0))),
        span: sp(0, 2),
    });
    m.functions[f.index()].block_mut(bb0).push(Statement::Assign {
        place: Place::local(elem),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Struct(sid),
            operands: vec![
                Operand::Const(ConstValue::I64(1)),
                Operand::Const(ConstValue::I64(2)),
                Operand::Const(ConstValue::I64(3)),
                Operand::Const(ConstValue::I64(4)),
            ],
        },
        span: sp(0, 5),
    });
    m.functions[f.index()].block_mut(bb0).set_term(Terminator::Goto(bb_hdr));

    m.functions[f.index()].block_mut(bb_hdr).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Lt,
            lhs: Operand::Copy(Place::local(i)),
            rhs: Operand::Const(ConstValue::I64(loops)),
        },
        span: sp(0, 3),
    });
    m.functions[f.index()].block_mut(bb_hdr).set_term(Terminator::Branch {
        cond: Operand::Copy(Place::local(cond)),
        then_block: bb_body,
        else_block: bb_exit,
        span: sp(0, 3),
    });

    // 4 elements * 32 bytes/struct = 128 bytes per iteration.
    m.functions[f.index()].block_mut(bb_body).push(Statement::Assign {
        place: Place::local(arr),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Array(big_ty),
            operands: vec![
                Operand::Copy(Place::local(elem)),
                Operand::Copy(Place::local(elem)),
                Operand::Copy(Place::local(elem)),
                Operand::Copy(Place::local(elem)),
            ],
        },
        span: sp(0, 6),
    });
    m.functions[f.index()].block_mut(bb_body).push(Statement::Assign {
        place: Place::local(next),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::Copy(Place::local(i)),
            rhs: Operand::Const(ConstValue::I64(1)),
        },
        span: sp(0, 4),
    });
    m.functions[f.index()].block_mut(bb_body).push(Statement::Assign {
        place: Place::local(i),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(next))),
        span: sp(0, 4),
    });
    m.functions[f.index()].block_mut(bb_body).set_term(Terminator::Goto(bb_hdr));

    m.functions[f.index()].block_mut(bb_exit).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(i)),
        span: sp(0, 7),
    });
    m
}

fn build_failing_array_assign_module() -> Module {
    let mut m = Module::new("array_charge_rollback");
    let f = add_pub_fn(&mut m, "fail_write", &[], Type::Unit);
    let inner_ty = Type::Array(Box::new(Type::I64), 2);
    let init_inner = m.functions[f.index()].add_local("init_inner", inner_ty.clone(), false, sp(0, 2));
    let outer = m.functions[f.index()].add_local(
        "outer",
        Type::Array(Box::new(inner_ty.clone()), 1),
        true,
        sp(0, 2),
    );
    let oob_idx = m.functions[f.index()].add_local("idx", Type::U32, false, sp(0, 3));
    let bb = m.functions[f.index()].add_block();
    m.functions[f.index()].block_mut(bb).push(Statement::Assign {
        place: Place::local(init_inner),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Array(Type::I64),
            operands: vec![
                Operand::Const(ConstValue::I64(0)),
                Operand::Const(ConstValue::I64(0)),
            ],
        },
        span: sp(0, 2),
    });
    m.functions[f.index()].block_mut(bb).push(Statement::Assign {
        place: Place::local(outer),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Array(inner_ty),
            operands: vec![Operand::Copy(Place::local(init_inner))],
        },
        span: sp(0, 2),
    });
    m.functions[f.index()].block_mut(bb).push(Statement::Assign {
        place: Place::local(oob_idx),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(5))),
        span: sp(0, 3),
    });
    m.functions[f.index()].block_mut(bb).push(Statement::Assign {
        place: Place {
            local: outer,
            projections: vec![Projection::Index(LocalId(oob_idx.0))],
        },
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Array(Type::I64),
            operands: vec![
                Operand::Const(ConstValue::I64(1)),
                Operand::Const(ConstValue::I64(2)),
            ],
        },
        span: sp(0, 4),
    });
    m.functions[f.index()].block_mut(bb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(0, 5),
    });
    m
}

#[test]
fn array_aggregates_charge_memory_budget_cumulatively() {
    let mut host = EmbedHost::new(64);
    let mut spec_over = InstanceSpec::sandboxed("arr_over");
    spec_over.limits.max_memory_bytes = 256;
    let id_over = host
        .load_instance(build_array_loop_module("arr_over", 16), spec_over)
        .expect("load arr_over");
    let err = host
        .call(id_over, "build_arrays", vec![])
        .expect_err("16 * 32 B arrays must exceed 256 B cumulative budget");
    assert!(
        matches!(err, EmbedError::MemoryExhausted { limit: 256, .. }),
        "expected MemoryExhausted(limit=256), got {err:?}"
    );
    assert_eq!(host.instance_stats(id_over).expect("stats").reserved_bytes, 256);

    let mut spec_fit = InstanceSpec::sandboxed("arr_fit");
    spec_fit.limits.max_memory_bytes = 256;
    let id_fit = host
        .load_instance(build_array_loop_module("arr_fit", 4), spec_fit)
        .expect("load arr_fit");
    assert_eq!(host.call(id_fit, "build_arrays", vec![]).expect("4 * 32 B fits"), Value::I64(4));
    assert_eq!(host.instance_stats(id_fit).expect("stats").reserved_bytes, 128);

    // Non-scalar element type charges real element size (4 * 32 B = 128 B/iter).
    let mut spec_big = InstanceSpec::sandboxed("arr_big");
    spec_big.limits.max_memory_bytes = 200;
    let id_big = host
        .load_instance(build_struct_array_module("arr_big", 2), spec_big)
        .expect("load arr_big");
    let big_err = host
        .call(id_big, "build_big", vec![])
        .expect_err("2 * 128 B struct arrays must exceed 200 B budget");
    assert!(
        matches!(big_err, EmbedError::MemoryExhausted { limit: 200, .. }),
        "expected MemoryExhausted(limit=200), got {big_err:?}"
    );

    // Failed write_place after pre-charge must release the speculative array charge
    // (only the two initialized arrays: 16 B + 16 B = 32 B remain charged).
    let mut spec_fail = InstanceSpec::sandboxed("arr_fail");
    spec_fail.limits.max_memory_bytes = 256;
    let id_fail = host
        .load_instance(build_failing_array_assign_module(), spec_fail)
        .expect("load arr_fail");
    let fail_err = host.call(id_fail, "fail_write", vec![]).expect_err("oob index traps");
    assert!(matches!(fail_err, EmbedError::GuestTrap { .. }), "got {fail_err:?}");
    assert_eq!(
        host.instance_stats(id_fail).expect("stats").reserved_bytes,
        32,
        "failed statement must release speculative array charge"
    );
}

fn build_policy_with_opt_init(name: &str, factor: i64, call_neighbor_in_init: bool) -> Module {
    let mut m = Module::new(name);
    let f_score = add_pub_fn(&mut m, "score", &[("x", Type::I64)], Type::I64);
    let out = m.functions[f_score.index()].add_local("out", Type::I64, false, sp(0, 2));
    let bb = m.functions[f_score.index()].add_block();
    m.functions[f_score.index()].block_mut(bb).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedMul,
            lhs: Operand::Copy(Place::local(LocalId(0))),
            rhs: Operand::Const(ConstValue::I64(factor)),
        },
        span: sp(0, 2),
    });
    m.functions[f_score.index()].block_mut(bb).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(out)),
        span: sp(0, 3),
    });

    let f_init = add_pub_fn(&mut m, "init", &[], Type::Unit);
    let ibb = m.functions[f_init.index()].add_block();
    if call_neighbor_in_init {
        m.functions[f_init.index()].needs.insert("Host");
        let tmp = m.functions[f_init.index()].add_local("tmp", Type::I64, false, sp(0, 4));
        m.functions[f_init.index()].block_mut(ibb).push(Statement::CapabilityCall {
            cap: "Host".to_owned(),
            method: "call_neighbors_and_abort".to_owned(),
            args: vec![],
            dst: Some(Place::local(tmp)),
            span: sp(0, 4),
        });
        m.functions[f_init.index()].block_mut(ibb).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::Unit),
            span: sp(0, 5),
        });
    } else {
        m.functions[f_init.index()].block_mut(ibb).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::Unit),
            span: sp(0, 5),
        });
    }
    m
}

fn build_neighbor_counter(name: &str, init: i64) -> Module {
    let mut m = Module::new(name);
    let g = add_global(&mut m, "count", init);
    let f = add_pub_fn(&mut m, "bump", &[("delta", Type::I64)], Type::I64);
    let cur = m.functions[f.index()].add_local("cur", Type::I64, false, sp(0, 2));
    let next = m.functions[f.index()].add_local("next", Type::I64, false, sp(0, 3));
    let bb = m.functions[f.index()].add_block();
    m.functions[f.index()].block_mut(bb).push(Statement::Assign {
        place: Place::local(cur),
        rvalue: Rvalue::ReadGlobal(g),
        span: sp(0, 2),
    });
    m.functions[f.index()].block_mut(bb).push(Statement::Assign {
        place: Place::local(next),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::Copy(Place::local(cur)),
            rhs: Operand::Copy(Place::local(LocalId(0))),
        },
        span: sp(0, 3),
    });
    m.functions[f.index()].block_mut(bb).push(Statement::WriteGlobal {
        global: g,
        value: Operand::Copy(Place::local(next)),
        span: sp(0, 4),
    });
    m.functions[f.index()].block_mut(bb).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(next)),
        span: sp(0, 5),
    });
    m
}

fn build_trapping_neighbor(name: &str) -> Module {
    let mut m = Module::new(name);
    let f = add_pub_fn(&mut m, "boom", &[], Type::I64);
    let bb = m.functions[f.index()].add_block();
    m.functions[f.index()].block_mut(bb).set_term(Terminator::Trap {
        code: TrapCode::DivideByZero,
        span: sp(0, 2),
    });
    m
}

struct NeighborCallingInitHandler {
    good_neighbor: InstanceId,
    bad_neighbor: InstanceId,
    expected_count: i64,
}

impl HostHandler for NeighborCallingInitHandler {
    fn handle(
        &mut self,
        cap: &str,
        method: &str,
        _args: &[Value],
        ctx: &mut HostCallCtx<'_, '_, '_>,
    ) -> Result<Value, EmbedError> {
        if cap == "Host" && method == "call_neighbors_and_abort" {
            self.expected_count += 5;
            let bumped = ctx.call_instance(self.good_neighbor, "bump", vec![Value::I64(5)], self)?;
            assert_eq!(bumped, Value::I64(self.expected_count));
            let boom_res = ctx.call_instance(self.bad_neighbor, "boom", vec![], self);
            assert!(matches!(boom_res, Err(EmbedError::GuestTrap { .. })));
            return Err(EmbedError::Cancelled {
                instance: ctx.instance_id(),
            });
        }
        Err(EmbedError::CapabilityDenied {
            instance: ctx.instance_id(),
            cap: cap.to_owned(),
            method: method.to_owned(),
        })
    }
}

#[test]
fn hot_replace_rollback_preserves_neighbor_records_without_leaking_candidate_generation() {
    let mut host = EmbedHost::new(256);
    let mut v1_spec = InstanceSpec::sandboxed("policy");
    v1_spec.grants = vec![CapabilityGrant::methods("Host", ["call_neighbors_and_abort"])];
    let policy_id = host
        .load_instance(build_policy_with_opt_init("policy", 2, false), v1_spec)
        .expect("load policy v1");

    let mut good_spec = InstanceSpec::sandboxed("good_neighbor");
    good_spec.trace_writes = true;
    let good_id = host
        .load_instance(build_neighbor_counter("good_neighbor", 10), good_spec)
        .expect("load good neighbor");

    let bad_id = host
        .load_instance(build_trapping_neighbor("bad_neighbor"), InstanceSpec::sandboxed("bad_neighbor"))
        .expect("load bad neighbor");

    let mut handler = NeighborCallingInitHandler {
        good_neighbor: good_id,
        bad_neighbor: bad_id,
        expected_count: 10,
    };
    let err = host
        .hot_replace(
            policy_id,
            build_policy_with_opt_init("policy", 9, true),
            StateMigration::FreshInit,
            None,
            Some(("init", vec![])),
            &mut handler,
        )
        .expect_err("aborting init must roll back");
    assert!(matches!(err, EmbedError::HotReplaceFailed { .. }));
    assert_eq!(host.instance_stats(policy_id).expect("policy stats").generation, 1);
    assert_eq!(host.call(policy_id, "score", vec![Value::I64(10)]).expect("v1 runs"), Value::I64(20));

    // Uncommitted candidate generation 2 records for `policy_id` must NOT leak.
    let policy_recs = host.recording().records_for(policy_id);
    assert!(
        policy_recs.iter().all(|r| r.generation == 1),
        "rolled-back candidate leaked generation 2 records: {policy_recs:?}"
    );
    assert!(
        policy_recs.iter().any(|r| r.kind == CallRecordKind::HotReplace && r.outcome.starts_with("rollback:")),
        "missing rollback HotReplace record: {policy_recs:?}"
    );

    // Real neighbor calls executed during staging init MUST remain recorded.
    let good_recs = host.recording().records_for(good_id);
    assert!(
        good_recs.iter().any(|r| r.kind == CallRecordKind::GuestEntry && r.name == "bump" && r.outcome == "ok:i64:15"),
        "neighbor GuestEntry record was dropped on rollback: {good_recs:?}"
    );
    assert!(
        good_recs.iter().any(|r| r.kind == CallRecordKind::Write),
        "neighbor Write record was dropped on rollback: {good_recs:?}"
    );
    let bad_recs = host.recording().records_for(bad_id);
    assert!(
        bad_recs.iter().any(|r| r.kind == CallRecordKind::Fault && r.name == "boom"),
        "neighbor Fault record was dropped on rollback: {bad_recs:?}"
    );
}

#[test]
fn hot_replace_rollback_preserves_dropped_count_when_staged_recording_overflows() {
    let mut host = EmbedHost::new(256);
    let mut v1_spec = InstanceSpec::sandboxed("policy_tiny_ring");
    v1_spec.limits.max_record_events = 2;
    v1_spec.grants = vec![CapabilityGrant::methods("Host", ["call_neighbors_and_abort"])];
    let policy_id = host
        .load_instance(build_policy_with_opt_init("policy_tiny_ring", 2, false), v1_spec)
        .expect("load policy v1");

    let good_id = host
        .load_instance(build_neighbor_counter("good_neighbor", 10), InstanceSpec::sandboxed("good_neighbor"))
        .expect("load good neighbor");
    let bad_id = host
        .load_instance(build_trapping_neighbor("bad_neighbor"), InstanceSpec::sandboxed("bad_neighbor"))
        .expect("load bad neighbor");

    let mut handler = NeighborCallingInitHandler {
        good_neighbor: good_id,
        bad_neighbor: bad_id,
        expected_count: 10,
    };
    let err = host
        .hot_replace(
            policy_id,
            build_policy_with_opt_init("policy_tiny_ring", 9, true),
            StateMigration::FreshInit,
            None,
            Some(("init", vec![])),
            &mut handler,
        )
        .expect_err("aborting init must roll back");
    assert!(matches!(err, EmbedError::HotReplaceFailed { .. }));
    assert!(
        host.recording()
            .records_for(policy_id)
            .iter()
            .all(|r| r.generation == 1),
        "rolled-back candidate leaked generation 2 records"
    );
    assert!(
        host.recording().dropped() > 0,
        "evicted neighbor records during staging overflow must increment host dropped count"
    );

    // Zero-capacity staging ring must also count non-excluded neighbor drops.
    let mut zero_spec = InstanceSpec::sandboxed("policy_zero_ring");
    zero_spec.limits.max_record_events = 0;
    zero_spec.grants = vec![CapabilityGrant::methods("Host", ["call_neighbors_and_abort"])];
    let zero_id = host
        .load_instance(build_policy_with_opt_init("policy_zero_ring", 3, false), zero_spec)
        .expect("load zero policy");
    let before_dropped = host.recording().dropped();
    let _ = host
        .hot_replace(
            zero_id,
            build_policy_with_opt_init("policy_zero_ring", 7, true),
            StateMigration::FreshInit,
            None,
            Some(("init", vec![])),
            &mut handler,
        )
        .expect_err("aborting init must roll back");
    assert!(
        host.recording().dropped() > before_dropped,
        "zero-cap staging ring must report dropped neighbor events"
    );
}
