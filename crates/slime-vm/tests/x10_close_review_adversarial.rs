//! Independent blind adversarial tests for PR #197 (`ab90e432`) in `slime_vm::embed`.

use slime_mir::{
    AggregateKind, BinOp, ConstValue, FuncId, Function, GlobalDef, GlobalId, LocalId, Module,
    Operand, Place, Projection, Rvalue, Span, Statement, Terminator, TrapCode, Type,
};
use slime_vm::embed::{
    CallRecordKind, CapabilityGrant, EmbedError, EmbedHost, HostCallCtx, HostHandler, InstanceId,
    InstanceSpec, NativePluginSlot, NativeTrustMode, StateMigration,
};
use slime_vm::Value;

fn sp(file: u32, line: u32) -> Span {
    Span::new(file, line, line.saturating_add(1))
}

fn add_pub_fn(m: &mut Module, name: &str, params: &[(&str, Type)], ret: Type) -> FuncId {
    let mut f = Function::new(name, ret, sp(0, 1));
    f.is_pub = true;
    for (pn, pty) in params {
        f.add_param(*pn, pty.clone(), false, sp(0, 1));
    }
    m.add_function(f)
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

fn build_empty_and_bool_array_module() -> Module {
    let mut m = Module::new("empty_and_bool_arrays");
    let f_empty = add_pub_fn(&mut m, "make_empty", &[], Type::U64);
    let empty_ty = Type::Array(Box::new(Type::I64), 0);
    let e = m.functions[f_empty.index()].add_local("e", empty_ty, false, sp(0, 2));
    let bb = m.functions[f_empty.index()].add_block();
    m.functions[f_empty.index()].block_mut(bb).push(Statement::Assign {
        place: Place::local(e),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Array(Type::I64),
            operands: vec![],
        },
        span: sp(0, 2),
    });
    m.functions[f_empty.index()].block_mut(bb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::U64(0)),
        span: sp(0, 3),
    });

    let f_bool = add_pub_fn(&mut m, "make_bools", &[], Type::U64);
    let bool_arr = Type::Array(Box::new(Type::Bool), 4);
    let b = m.functions[f_bool.index()].add_local("b", bool_arr, false, sp(0, 4));
    let bb2 = m.functions[f_bool.index()].add_block();
    m.functions[f_bool.index()].block_mut(bb2).push(Statement::Assign {
        place: Place::local(b),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Array(Type::Bool),
            operands: vec![
                Operand::Const(ConstValue::Bool(true)),
                Operand::Const(ConstValue::Bool(false)),
                Operand::Const(ConstValue::Bool(true)),
                Operand::Const(ConstValue::Bool(false)),
            ],
        },
        span: sp(0, 4),
    });
    m.functions[f_bool.index()].block_mut(bb2).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::U64(4)),
        span: sp(0, 5),
    });
    m
}

fn build_nested_array_module() -> Module {
    let mut m = Module::new("nested_arrays");
    let f = add_pub_fn(&mut m, "make_nested", &[], Type::U64);
    let inner_ty = Type::Array(Box::new(Type::I64), 2);
    let outer_ty = Type::Array(Box::new(inner_ty.clone()), 2);
    let a0 = m.functions[f.index()].add_local("a0", inner_ty.clone(), false, sp(0, 2));
    let a1 = m.functions[f.index()].add_local("a1", inner_ty.clone(), false, sp(0, 3));
    let outer = m.functions[f.index()].add_local("outer", outer_ty, false, sp(0, 4));
    let bb = m.functions[f.index()].add_block();
    m.functions[f.index()].block_mut(bb).push(Statement::Assign {
        place: Place::local(a0),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Array(Type::I64),
            operands: vec![
                Operand::Const(ConstValue::I64(1)),
                Operand::Const(ConstValue::I64(2)),
            ],
        },
        span: sp(0, 2),
    });
    m.functions[f.index()].block_mut(bb).push(Statement::Assign {
        place: Place::local(a1),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Array(Type::I64),
            operands: vec![
                Operand::Const(ConstValue::I64(3)),
                Operand::Const(ConstValue::I64(4)),
            ],
        },
        span: sp(0, 3),
    });
    m.functions[f.index()].block_mut(bb).push(Statement::Assign {
        place: Place::local(outer),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Array(inner_ty),
            operands: vec![
                Operand::Copy(Place::local(a0)),
                Operand::Copy(Place::local(a1)),
            ],
        },
        span: sp(0, 4),
    });
    m.functions[f.index()].block_mut(bb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::U64(1)),
        span: sp(0, 5),
    });
    m
}

fn build_release_then_fit_module() -> Module {
    let mut m = Module::new("release_then_fit");
    let inner_ty = Type::Array(Box::new(Type::I64), 2);
    let outer_ty = Type::Array(Box::new(inner_ty.clone()), 1);

    // Fails writing a 16-byte array to outer[9], must release the 16-byte pre-charge.
    let f_fail = add_pub_fn(&mut m, "fail_oob", &[], Type::Unit);
    let a = m.functions[f_fail.index()].add_local("a", inner_ty.clone(), false, sp(0, 2));
    let outer = m.functions[f_fail.index()].add_local("outer", outer_ty, true, sp(0, 3));
    let idx = m.functions[f_fail.index()].add_local("idx", Type::U32, false, sp(0, 4));
    let bb = m.functions[f_fail.index()].add_block();
    m.functions[f_fail.index()].block_mut(bb).push(Statement::Assign {
        place: Place::local(a),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Array(Type::I64),
            operands: vec![
                Operand::Const(ConstValue::I64(0)),
                Operand::Const(ConstValue::I64(0)),
            ],
        },
        span: sp(0, 2),
    });
    m.functions[f_fail.index()].block_mut(bb).push(Statement::Assign {
        place: Place::local(outer),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Array(inner_ty.clone()),
            operands: vec![Operand::Copy(Place::local(a))],
        },
        span: sp(0, 3),
    });
    m.functions[f_fail.index()].block_mut(bb).push(Statement::Assign {
        place: Place::local(idx),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(9))),
        span: sp(0, 4),
    });
    m.functions[f_fail.index()].block_mut(bb).push(Statement::Assign {
        place: Place {
            local: outer,
            projections: vec![Projection::Index(idx)],
        },
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Array(Type::I64),
            operands: vec![
                Operand::Const(ConstValue::I64(7)),
                Operand::Const(ConstValue::I64(8)),
            ],
        },
        span: sp(0, 5),
    });
    m.functions[f_fail.index()].block_mut(bb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(0, 6),
    });

    // Consumes 16 bytes; with budget = 48 B, succeeds only if fail_oob released its 16 B charge.
    let f_fit = add_pub_fn(&mut m, "alloc_16", &[], Type::U64);
    let arr = m.functions[f_fit.index()].add_local("arr", inner_ty, false, sp(0, 7));
    let bb2 = m.functions[f_fit.index()].add_block();
    m.functions[f_fit.index()].block_mut(bb2).push(Statement::Assign {
        place: Place::local(arr),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Array(Type::I64),
            operands: vec![
                Operand::Const(ConstValue::I64(1)),
                Operand::Const(ConstValue::I64(2)),
            ],
        },
        span: sp(0, 7),
    });
    m.functions[f_fit.index()].block_mut(bb2).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::U64(16)),
        span: sp(0, 8),
    });
    m
}

fn build_huge_elem_array_module() -> Module {
    let mut m = Module::new("huge_elem");
    let huge_elem = Type::Array(
        Box::new(Type::Array(Box::new(Type::I64), u32::MAX)),
        u32::MAX,
    );
    let f = add_pub_fn(&mut m, "boom_oom", &[("x", huge_elem.clone())], Type::Unit);
    let arr = m.functions[f.index()].add_local(
        "arr",
        Type::Array(Box::new(huge_elem.clone()), 2),
        false,
        sp(0, 2),
    );
    let bb = m.functions[f.index()].add_block();
    m.functions[f.index()].block_mut(bb).push(Statement::Assign {
        place: Place::local(arr),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Array(huge_elem),
            operands: vec![
                Operand::Copy(Place::local(LocalId(0))),
                Operand::Copy(Place::local(LocalId(0))),
            ],
        },
        span: sp(0, 2),
    });
    m.functions[f.index()].block_mut(bb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(0, 3),
    });
    m
}

#[test]
fn blind_array_empty_bool_nested_zero_double_charge_and_release_headroom() {
    let mut host = EmbedHost::new(64);
    let mut spec = InstanceSpec::sandboxed("empty_bool");
    spec.limits.max_memory_bytes = 64;
    let id = host
        .load_instance(build_empty_and_bool_array_module(), spec)
        .expect("load empty_bool");
    assert_eq!(host.call(id, "make_empty", vec![]).expect("ok"), Value::U64(0));
    assert_eq!(host.instance_stats(id).expect("ok").reserved_bytes, 0);
    assert_eq!(host.call(id, "make_bools", vec![]).expect("ok"), Value::U64(4));
    // 4 bools * max(1, 8) = 32 B, zero double-charge.
    assert_eq!(host.instance_stats(id).expect("ok").reserved_bytes, 32);

    let mut nested_spec = InstanceSpec::sandboxed("nested");
    nested_spec.limits.max_memory_bytes = 64;
    let nid = host
        .load_instance(build_nested_array_module(), nested_spec)
        .expect("load nested");
    assert_eq!(host.call(nid, "make_nested", vec![]).expect("ok"), Value::U64(1));
    // a0=16 B, a1=16 B, outer=2*16=32 B -> exactly 64 B (no double-charge on outer).
    assert_eq!(host.instance_stats(nid).expect("ok").reserved_bytes, 64);

    let mut rel_spec = InstanceSpec::sandboxed("rel");
    rel_spec.limits.max_memory_bytes = 48;
    let rid = host
        .load_instance(build_release_then_fit_module(), rel_spec)
        .expect("load rel");
    let err = host.call(rid, "fail_oob", vec![]).expect_err("oob must trap");
    assert!(matches!(err, EmbedError::GuestTrap { .. }), "got {err:?}");
    assert_eq!(host.instance_stats(rid).expect("ok").reserved_bytes, 32);
    // Exact 16 B headroom left only if speculative 16 B pre-charge was released.
    assert_eq!(host.call(rid, "alloc_16", vec![]).expect("ok"), Value::U64(16));
    assert_eq!(host.instance_stats(rid).expect("ok").reserved_bytes, 48);

    // Huge nested array element size saturates without wrapping or panicking.
    let mut huge_spec = InstanceSpec::sandboxed("huge");
    huge_spec.limits.max_memory_bytes = 1024;
    let hid = host
        .load_instance(build_huge_elem_array_module(), huge_spec)
        .expect("load huge");
    let oom = host
        .call(hid, "boom_oom", vec![Value::Array(vec![])])
        .expect_err("huge elem must OOM");
    assert!(matches!(oom, EmbedError::MemoryExhausted { .. }), "got {oom:?}");
    assert_eq!(host.instance_stats(hid).expect("ok").reserved_bytes, 0);
}

fn build_neighbor_mod(name: &str, init: i64) -> Module {
    let mut m = Module::new(name);
    let g = add_global(&mut m, "n", init);
    let f = add_pub_fn(&mut m, "bump", &[("d", Type::I64)], Type::I64);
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
    let f_cb = add_pub_fn(&mut m, "callback_policy", &[], Type::Unit);
    m.functions[f_cb.index()].needs.insert("Host");
    let cbb = m.functions[f_cb.index()].add_block();
    m.functions[f_cb.index()].block_mut(cbb).push(Statement::CapabilityCall {
        cap: "Host".to_owned(),
        method: "reenter_policy".to_owned(),
        args: vec![],
        dst: None,
        span: sp(0, 6),
    });
    m.functions[f_cb.index()].block_mut(cbb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(0, 7),
    });
    m
}

fn build_policy_mod(name: &str, factor: i64, cap_calls_in_init: usize) -> Module {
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

    let f_trap = add_pub_fn(&mut m, "self_trap", &[], Type::I64);
    let tbb = m.functions[f_trap.index()].add_block();
    m.functions[f_trap.index()].block_mut(tbb).set_term(Terminator::Trap {
        code: TrapCode::Panic,
        span: sp(0, 2),
    });

    let f_init = add_pub_fn(&mut m, "init", &[], Type::Unit);
    let ibb = m.functions[f_init.index()].add_block();
    if cap_calls_in_init > 0 {
        m.functions[f_init.index()].needs.insert("Host");
        let tmp = m.functions[f_init.index()].add_local("tmp", Type::I64, true, sp(0, 4));
        for i in 0..cap_calls_in_init {
            let method = if i == 0 {
                "step_neighbor_and_self"
            } else if i + 1 == cap_calls_in_init {
                "abort"
            } else {
                "noop"
            };
            m.functions[f_init.index()].block_mut(ibb).push(Statement::CapabilityCall {
                cap: "Host".to_owned(),
                method: method.to_owned(),
                args: vec![],
                dst: Some(Place::local(tmp)),
                span: sp(0, 4 + i as u32),
            });
        }
    }
    m.functions[f_init.index()].block_mut(ibb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(0, 99),
    });
    m
}

struct ReentrantInitHandler {
    neighbor: InstanceId,
    policy: InstanceId,
    saw_busy: bool,
}

impl HostHandler for ReentrantInitHandler {
    fn handle(
        &mut self,
        cap: &str,
        method: &str,
        _args: &[Value],
        ctx: &mut HostCallCtx<'_, '_, '_>,
    ) -> Result<Value, EmbedError> {
        if cap == "Host" && method == "step_neighbor_and_self" {
            let _ = ctx.call_instance(self.neighbor, "bump", vec![Value::I64(3)], self)?;
            let self_res = ctx.call_same("self_trap", vec![], self);
            assert!(matches!(self_res, Err(EmbedError::GuestTrap { .. })));
            let same_res = ctx.call_instance(self.policy, "score", vec![Value::I64(1)], self);
            // `call_instance(self.policy)` dispatches to `call_same`, which succeeds on staging g2.
            assert!(matches!(same_res, Ok(Value::I64(9))));
            let _ = ctx.call_instance(self.neighbor, "callback_policy", vec![], self)?;
            return Ok(Value::I64(0));
        }
        if cap == "Host" && method == "reenter_policy" {
            let busy_res = ctx.call_instance(self.policy, "score", vec![Value::I64(1)], self);
            assert!(
                matches!(busy_res, Err(EmbedError::InstanceBusy(id)) if id == self.policy),
                "neighbor calling back into staging policy must see InstanceBusy, got {busy_res:?}"
            );
            self.saw_busy = true;
            return Ok(Value::Unit);
        }
        if cap == "Host" && method == "noop" {
            return Ok(Value::I64(1));
        }
        if cap == "Host" && method == "abort" {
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

fn native_double(x: i64) -> i64 {
    x * 2
}

#[test]
fn blind_hot_replace_rollback_self_reentry_ordering_and_existing_taint() {
    let mut host = EmbedHost::new(256);
    let artifact = b"trusted-plugin-v1";
    let sha = NativePluginSlot::digest_bytes(artifact);
    host.register_native_plugin(
        "dbl",
        native_double,
        artifact,
        NativeTrustMode::ExplicitlyTrusted {
            trust_label: "test".to_owned(),
            expected_sha256_hex: sha,
            allow_boundary_taint: true,
        },
    )
    .expect("register native");
    assert_eq!(host.call_native_recorded("dbl", 4).expect("ok"), 8);
    assert!(host.recording().is_tainted());

    let mut pspec = InstanceSpec::sandboxed("policy");
    pspec.grants = vec![CapabilityGrant::methods(
        "Host",
        ["step_neighbor_and_self", "noop", "abort"],
    )];
    let pid = host.load_instance(build_policy_mod("policy", 2, 0), pspec).expect("ok");
    let mut nspec = InstanceSpec::sandboxed("neighbor");
    nspec.grants = vec![CapabilityGrant::methods("Host", ["reenter_policy"])];
    let nid = host
        .load_instance(build_neighbor_mod("neighbor", 10), nspec)
        .expect("ok");

    let mut handler = ReentrantInitHandler {
        neighbor: nid,
        policy: pid,
        saw_busy: false,
    };
    let err = host
        .hot_replace(
            pid,
            build_policy_mod("policy", 9, 2),
            StateMigration::FreshInit,
            None,
            Some(("init", vec![])),
            &mut handler,
        )
        .expect_err("rollback expected");
    assert!(matches!(err, EmbedError::HotReplaceFailed { .. }));
    assert!(handler.saw_busy);
    assert!(host.recording().is_tainted(), "taint must survive rollback");

    let recs = host.recording().records();
    // Contiguous monotonic sequence numbers across absorbed neighbor records + rollback.
    for w in recs.windows(2) {
        assert_eq!(w[1].seq, w[0].seq + 1, "non-contiguous seq: {recs:?}");
    }
    // No generation-2 records for policy leaked.
    assert!(
        host.recording()
            .records_for(pid)
            .iter()
            .all(|r| r.generation == 1),
        "leaked g2 policy record: {:?}",
        host.recording().records_for(pid)
    );
    // Neighbor record must precede the final HotReplace rollback record.
    let n_pos = recs
        .iter()
        .position(|r| r.instance == nid && r.name == "bump" && r.outcome == "ok:i64:13")
        .expect("neighbor record missing");
    let rb_pos = recs
        .iter()
        .position(|r| r.instance == pid && r.kind == CallRecordKind::HotReplace)
        .expect("rollback record missing");
    assert!(n_pos < rb_pos, "neighbor record must appear before rollback");
}

#[test]
fn blind_hot_replace_rollback_preserves_dropped_count_when_staged_recording_overflows() {
    let mut host = EmbedHost::new(256);
    let mut pspec = InstanceSpec::sandboxed("policy");
    // Host retains 256 events, but instance cap forces staged_recording to evict neighbor records.
    pspec.limits.max_record_events = 2;
    pspec.grants = vec![CapabilityGrant::methods(
        "Host",
        ["step_neighbor_and_self", "noop", "abort"],
    )];
    let pid = host.load_instance(build_policy_mod("policy", 2, 0), pspec).expect("ok");
    let mut nspec = InstanceSpec::sandboxed("neighbor");
    nspec.grants = vec![CapabilityGrant::methods("Host", ["reenter_policy"])];
    let nid = host
        .load_instance(build_neighbor_mod("neighbor", 10), nspec)
        .expect("ok");

    let mut handler = ReentrantInitHandler {
        neighbor: nid,
        policy: pid,
        saw_busy: false,
    };
    let err = host
        .hot_replace(
            pid,
            build_policy_mod("policy", 9, 5),
            StateMigration::FreshInit,
            None,
            Some(("init", vec![])),
            &mut handler,
        )
        .expect_err("rollback expected");
    assert!(matches!(err, EmbedError::HotReplaceFailed { .. }));

    let neighbor_recs = host.recording().records_for(nid);
    let dropped = host.recording().dropped();
    assert!(
        !neighbor_recs.is_empty() || dropped > 0,
        "neighbor records were silently lost on rollback without incrementing dropped()! neighbor_recs={neighbor_recs:?}, dropped={dropped}"
    );
}
