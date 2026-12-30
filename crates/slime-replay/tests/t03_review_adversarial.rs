#![allow(clippy::unwrap_used, missing_docs)]
//! Independent blind adversarial tests for T03 (`offline.rs`, `por.rs`, `sim.rs`).

use slime_mir::{
    BinOp, ConstValue, FuncId, Function, LocalId, MirIntrinsic, Module, Operand, Place,
    Rvalue, Span, Statement, Terminator, TrapCode, Type,
};
use slime_replay::sim::decode_sim_schedule_from_slimerun;
use slime_replay::slimerun::{ReplayFidelity, SlimerunArchive, SlimerunHeader, SLMRUN_VERSION};
use slime_replay::task_orders::offline::{
    args_sha256, encode_bundle_bin, is_forbidden_internal_cap, CheckpointEntry,
    Completeness, DenyByDefaultReplayHost, EffectAnnotation, EffectClass, FairnessPolicy,
    OfflineDecisionBundle, RecordedEffect, RecordingHost, ReplayMatchMode,
    ReplayValue, ScheduleModel, ScheduleRecord, SearchBound, MAX_OFFLINE_STRING_LEN,
    MAX_OFFLINE_VALUE_DEPTH, OFFLINE_BUNDLE_VERSION,
};
use slime_replay::task_orders::por::{
    explore_offline_vm_orders, explore_por, reconstruct_causal_order, replay_bundle_on_vm,
    SchedStep,
};
use slime_replay::task_orders::OrderError;
use slime_vm::value::TableInstance;
use slime_vm::{CapabilityProvider, Value, Vm};

fn sp(s: u32, e: u32) -> Span {
    Span::new(0, s, e)
}

fn digest(label: &[u8]) -> [u8; 32] {
    args_sha256(&[ReplayValue::Bytes(label.to_vec())])
}

fn empty_bundle(entry_fn: &str, effects: Vec<RecordedEffect>) -> OfflineDecisionBundle {
    OfflineDecisionBundle {
        version: OFFLINE_BUNDLE_VERSION,
        scenario: "adv".into(),
        source_host: "host-a".into(),
        program_sha256: digest(b"adv"),
        initial_world_bytes: None,
        entry_fn: entry_fn.into(),
        entry_args: vec![],
        seed: 0,
        effects,
        schedule: ScheduleRecord::default(),
        checkpoints: vec![],
        failing_seq: None,
        expected_failure: None,
        completeness: Completeness::Complete,
    }
}

fn mk_eff(seq: u64, task_id: u32, cap: &str, method: &str, deps: Vec<u64>) -> RecordedEffect {
    RecordedEffect {
        seq,
        task_id,
        cap: cap.into(),
        method: method.into(),
        class: if cap == "Clock" {
            EffectClass::Time
        } else if cap == "Random" {
            EffectClass::Random
        } else {
            EffectClass::ProviderResult
        },
        args: vec![],
        outcome: Ok(ReplayValue::U64(seq * 10)),
        receipt_id: None,
        causal_deps: deps,
        resource_key: Some(format!("res_{seq}")),
        is_write: false,
        checkpoint_ref: None,
    }
}

/// 1. Soundness test for `explore_por` (Flanagan-Godefroid DPOR):
///    - Task 1: writes `a = 1` (`res="a", write`).
///    - Task 2: writes `b = 1` (`res="b", write`).
///    - Task 3: step 0 reads `b` (`res="b", read`); if `b == 1`, step 1 writes `a = 2` (`res="a", write`, sets `t3_wrote_a = true`).
///    - Invariant: `!(t3_wrote_a && a == 1)`.
///    - Serial order `[1, 2, 3a, 3b]` gives `a = 2` (passes).
///    - Reachable order `[2, 3a, 3b, 1]` gives `b = 1, a = 2 (t3_wrote_a), a = 1` (VIOLATION!).
///
///    An exhaustive DPOR search with `native_interleavings_missing = false` MUST find this violation.
#[test]
fn dpor_soundness_must_find_causal_chain_ordering_defect() {
    #[derive(Clone, Debug)]
    struct St {
        a: u8,
        b: u8,
        t1_done: bool,
        t2_done: bool,
        t3_pc: u8, // 0: read b, 1: write a=2, 2: done
        t3_wrote_a: bool,
    }
    let init = St {
        a: 0,
        b: 0,
        t1_done: false,
        t2_done: false,
        t3_pc: 0,
        t3_wrote_a: false,
    };
    let report = explore_por(
        init,
        SearchBound::new(128, 16, 16),
        FairnessPolicy::Unbounded,
        false,
        |s| {
            let mut en = Vec::new();
            if !s.t1_done {
                en.push(SchedStep {
                    task_id: 1,
                    label: "t1.write_a".into(),
                    resource_key: Some("a".into()),
                    is_write: true,
                });
            }
            if !s.t2_done {
                en.push(SchedStep {
                    task_id: 2,
                    label: "t2.write_b".into(),
                    resource_key: Some("b".into()),
                    is_write: true,
                });
            }
            if s.t3_pc == 0 {
                en.push(SchedStep {
                    task_id: 3,
                    label: "t3.read_b".into(),
                    resource_key: Some("b".into()),
                    is_write: false,
                });
            } else if s.t3_pc == 1 {
                en.push(SchedStep {
                    task_id: 3,
                    label: "t3.write_a".into(),
                    resource_key: Some("a".into()),
                    is_write: true,
                });
            }
            en
        },
        |s, tid| {
            let mut n = s.clone();
            match tid {
                1 => {
                    n.a = 1;
                    n.t1_done = true;
                }
                2 => {
                    n.b = 1;
                    n.t2_done = true;
                }
                3 if n.t3_pc == 0 => {
                    if n.b == 1 {
                        n.t3_pc = 1;
                    } else {
                        n.t3_pc = 2;
                    }
                }
                3 => {
                    n.a = 2;
                    n.t3_wrote_a = true;
                    n.t3_pc = 2;
                }
                _ => {}
            }
            n
        },
        |s, _| {
            (s.t3_wrote_a && s.a == 1).then(|| {
                (
                    "no_clobber".to_owned(),
                    "order [2, 3, 3, 1] let t1 clobber t3's write to a".to_owned(),
                )
            })
        },
    )
    .unwrap();

    assert!(report.serial_passed, "serial order [1, 2, 3, 3] must pass");
    println!("DPOR_REPORT: explored={} pruned={} exhaustive={} viol={:?}", report.bound.explored, report.bound.pruned_independent, report.exhaustive, report.violation);
    assert!(
        report.violation.is_some(),
        "DPOR missed reachable violation [2, 3, 3, 1] while claiming exhaustive={} (explored={}, pruned={})",
        report.exhaustive,
        report.bound.explored,
        report.bound.pruned_independent
    );
}

/// 2. Non-portable call argument in `DenyByDefaultReplayHost` must record a divergence,
///    and must NOT allow `reproduced_failing_seq == true` after a denied extra call.
#[test]
fn non_portable_arg_denied_records_divergence_and_prevents_false_reproduction() {
    let mut bundle = empty_bundle("main", vec![mk_eff(1, 0, "Db", "read", vec![])]);
    bundle.failing_seq = Some(1);
    bundle.expected_failure = Some("AssertFailed".into());

    let mut host = DenyByDefaultReplayHost::new(&bundle, ReplayMatchMode::StrictOrder).unwrap();
    assert_eq!(host.call("Db", "read", &[]), Ok(Value::U64(10)));
    let tbl = TableInstance::new(0, None, vec![("x".into(), Type::I32)], 1);
    assert_eq!(
        host.call("Db", "leak", &[Value::Table(tbl)]),
        Err(TrapCode::MissingCapability)
    );
    let report = host.finish();
    assert_eq!(report.denied_calls, 1);
    assert!(
        report.has_divergences(),
        "denied non-portable call must record a ReplayDivergence, got empty divergences"
    );
}

/// 3. `replay_bundle_on_vm` must NOT mark `reproduced_failing_seq == true` when Host B
///    traps with a completely different failure kind than the recorded `expected_failure`
///    / failing effect outcome.
#[test]
fn unrelated_trap_after_failing_seq_is_not_reproduced_failure() {
    let mut m = Module::new("wrong_trap");
    let mut f = Function::new("main", Type::I64, sp(0, 60));
    let t = f.add_local("t", Type::U64, false, sp(0, 1));
    let z = f.add_local("z", Type::I64, false, sp(2, 3));
    let b = f.add_block();
    let bb = f.block_mut(b);
    bb.push(Statement::CapabilityCall {
        cap: "Clock".into(),
        method: "now_ns".into(),
        args: vec![],
        dst: Some(Place::local(t)),
        span: sp(0, 10),
    });
    bb.push(Statement::Assign {
        place: Place::local(z),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedDiv,
            lhs: Operand::Const(ConstValue::I64(1)),
            rhs: Operand::Const(ConstValue::I64(0)),
        },
        span: sp(11, 20),
    });
    bb.set_term(Terminator::Return {
        value: Operand::copy_local(z),
        span: sp(21, 25),
    });
    m.add_function(f);

    // Test case where seq 1 returned Ok(10) and recorded failure was AssertFailed,
    // while Host B instead hits DivideByZero right after seq 1.
    let mut bundle2 = empty_bundle("main", vec![mk_eff(1, 0, "Clock", "now_ns", vec![])]);
    bundle2.failing_seq = Some(1);
    bundle2.expected_failure = Some("assertion failed".into());
    let mut vm = Vm::new(&m);
    let res = replay_bundle_on_vm(&mut vm, &bundle2, ReplayMatchMode::StrictOrder, None).unwrap();
    assert!(res.trap_message.is_some());
    assert!(
        !res.reproduced_failing_seq,
        "DivideByZero trap must not match expected_failure='assertion failed', got trap={:?}",
        res.trap_message
    );
}

/// 4. Truncated or Redacted bundles must NEVER be validated or reported as `exhaustive: true`.
#[test]
fn truncated_and_redacted_bundles_cannot_claim_exhaustive() {
    let mut b_trunc = empty_bundle("main", vec![]);
    b_trunc.schedule.native_interleavings_missing = false;
    b_trunc.schedule.exhaustive = true;
    b_trunc.completeness = Completeness::Truncated {
        reason: "ring buffer wrapped".into(),
    };
    assert!(
        encode_bundle_bin(&b_trunc).is_err(),
        "Truncated bundle with exhaustive=true must be rejected"
    );

    let mut b_red = empty_bundle("main", vec![]);
    b_red.schedule.native_interleavings_missing = false;
    b_red.schedule.exhaustive = true;
    b_red.completeness = Completeness::Redacted {
        fields: vec!["Db.commit.arg0".into()],
    };
    assert!(
        encode_bundle_bin(&b_red).is_err(),
        "Redacted bundle with exhaustive=true must be rejected"
    );

    // Also via RecordingHost::into_bundle.
    struct NoopCap;
    impl CapabilityProvider for NoopCap {
        fn call(&mut self, _: &str, _: &str, _: &[Value]) -> Result<Value, TrapCode> {
            Ok(Value::U64(1))
        }
    }
    let mut cap = NoopCap;
    let mut rec = RecordingHost::new(&mut cap);
    rec.record_redacted_field("secret_token");
    let sched = ScheduleRecord {
        native_interleavings_missing: false,
        exhaustive: true,
        ..ScheduleRecord::default()
    };
    let built = rec.into_bundle(
        "red",
        "h",
        digest(b"red"),
        None,
        "main",
        vec![],
        0,
        sched,
        None,
        None,
    );
    assert!(
        built.is_err(),
        "RecordingHost::into_bundle must reject exhaustive=true when redacted fields exist"
    );
}

/// 5. Anti-injection filter must reject namespace separators/prefixes and whitespace bypasses.
#[test]
fn anti_injection_blocks_internal_and_pure_namespace_variants() {
    let should_block = [
        "Internal",
        "internal_cache",
        "internal.answer",
        "internal::answer",
        "internal/answer",
        "pure.cached",
        "pure_eval",
        "vm.slot",
        "compute.add",
        "eval_cached",
        "local.memo",
        "replay.inject",
        " Internal ",
    ];
    let leaked: Vec<&str> = should_block
        .iter()
        .copied()
        .filter(|cap| !is_forbidden_internal_cap(cap))
        .collect();
    assert!(
        leaked.is_empty(),
        "forbidden internal/pure namespace variants bypassed anti-injection: {leaked:?}"
    );
}

/// 6. `args_sha256` must not silently drop unencodable args and collide to the same digest.
#[test]
fn args_sha256_does_not_collide_for_oversized_distinct_strings() {
    let s1 = format!("{}a", "x".repeat(MAX_OFFLINE_STRING_LEN));
    let s2 = format!("{}b", "x".repeat(MAX_OFFLINE_STRING_LEN));
    assert_ne!(
        args_sha256(&[ReplayValue::String(s1)]),
        args_sha256(&[ReplayValue::String(s2)]),
        "distinct oversized strings collided in args_sha256"
    );
    // Also deeply nested values.
    let mut v1 = ReplayValue::I32(1);
    let mut v2 = ReplayValue::I32(2);
    for _ in 0..=MAX_OFFLINE_VALUE_DEPTH + 1 {
        v1 = ReplayValue::Array(vec![v1]);
        v2 = ReplayValue::Array(vec![v2]);
    }
    assert_ne!(
        args_sha256(&[v1]),
        args_sha256(&[v2]),
        "distinct deep ReplayValues collided in args_sha256"
    );
}

/// 7. `RecordingHost::annotate_next` must not leak across a failed call onto the next call.
#[test]
fn recording_host_clears_annotation_on_rejected_call() {
    struct MockCap;
    impl CapabilityProvider for MockCap {
        fn call(&mut self, cap: &str, _: &str, _: &[Value]) -> Result<Value, TrapCode> {
            if cap == "Db" {
                Ok(Value::U64(42))
            } else {
                Err(TrapCode::MissingCapability)
            }
        }
    }
    let mut cap = MockCap;
    let mut rec = RecordingHost::new(&mut cap);
    rec.annotate_next(EffectAnnotation {
        class: Some(EffectClass::ExternalReceipt),
        receipt_id: Some("stale-rcpt-should-not-leak".into()),
        resource_key: Some("secret-key".into()),
        is_write: Some(true),
        extra_causal_deps: vec![],
        checkpoint_ref: None,
    });
    assert_eq!(
        rec.call("Internal", "bad", &[]),
        Err(TrapCode::MissingCapability)
    );
    assert_eq!(rec.call("Db", "read_item", &[]), Ok(Value::U64(42)));
    let eff = &rec.effects()[0];
    assert_eq!(
        eff.receipt_id, None,
        "stale annotation leaked receipt_id={:?} onto subsequent Db.read_item",
        eff.receipt_id
    );
    assert_eq!(eff.resource_key, None);
}

/// 8. `explore_offline_vm_orders` must enforce `max_steps_per_exec` PER execution,
///    not as a single global pool that prematurely turns order 2 into Inconclusive.
#[test]
fn explore_offline_vm_orders_budget_is_per_execution() {
    let mut m = Module::new("two_tasks_steps");
    let s_new = {
        let mut f = Function::new("s_new", Type::U64, Span::synthetic());
        f.intrinsic = Some(MirIntrinsic::TaskScopeNew);
        m.add_function(f)
    };
    let s_join = {
        let mut f = Function::new("s_join", Type::I32, Span::synthetic());
        f.add_param("s", Type::U64, false, Span::synthetic());
        f.intrinsic = Some(MirIntrinsic::TaskScopeJoin);
        m.add_function(f)
    };
    let mut f_t = Function::new("work", Type::I32, sp(0, 60));
    let _dummy = f_t.add_param("dummy", Type::U64, false, sp(0, 1));
    let cur = f_t.add_local("c", Type::U64, false, sp(0, 1));
    let b0 = f_t.add_block();
    f_t.block_mut(b0).push(Statement::Assign {
        place: Place::local(cur),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))),
        span: sp(0, 1),
    });
    // Loop 20 times so each run takes > 50 steps.
    let cond_bb = f_t.add_block();
    let body_bb = f_t.add_block();
    let exit_bb = f_t.add_block();
    let flag = f_t.add_local("flag", Type::Bool, false, sp(0, 1));
    f_t.block_mut(b0).set_term(Terminator::Goto(cond_bb));
    f_t.block_mut(cond_bb).push(Statement::Assign {
        place: Place::local(flag),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Lt,
            lhs: Operand::copy_local(cur),
            rhs: Operand::Const(ConstValue::U64(20)),
        },
        span: sp(0, 1),
    });
    f_t.block_mut(cond_bb).set_term(Terminator::Branch {
        cond: Operand::copy_local(flag),
        then_block: body_bb,
        else_block: exit_bb,
        span: sp(0, 1),
    });
    f_t.block_mut(body_bb).push(Statement::Assign {
        place: Place::local(cur),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::copy_local(cur),
            rhs: Operand::Const(ConstValue::U64(1)),
        },
        span: sp(0, 1),
    });
    f_t.block_mut(body_bb).set_term(Terminator::Goto(cond_bb));
    f_t.block_mut(exit_bb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(0)),
        span: sp(0, 1),
    });
    let fid_t: FuncId = m.add_function(f_t);
    let sp_fn = {
        let mut f = Function::new("sp_fn", Type::U64, Span::synthetic());
        f.add_param("s", Type::U64, false, Span::synthetic());
        f.add_param("d", Type::U64, false, Span::synthetic());
        f.intrinsic = Some(MirIntrinsic::TaskSpawn {
            task_fn: fid_t,
            on_cancel: None,
            discard: None,
        });
        m.add_function(f)
    };
    let mut fm = Function::new("main", Type::I32, sp(0, 80));
    let scope: LocalId = fm.add_local("sc", Type::U64, false, sp(0, 1));
    let t1 = fm.add_local("t1", Type::U64, false, sp(0, 1));
    let t2 = fm.add_local("t2", Type::U64, false, sp(0, 1));
    let rc = fm.add_local("rc", Type::I32, false, sp(0, 1));
    let mb0 = fm.add_block();
    let mb1 = fm.add_block();
    let mb2 = fm.add_block();
    let mb3 = fm.add_block();
    let mb4 = fm.add_block();
    for (bb, callee, args, dst, next) in [
        (mb0, s_new, vec![], Some(scope), mb1),
        (
            mb1,
            sp_fn,
            vec![Operand::copy_local(scope), Operand::Const(ConstValue::U64(0))],
            Some(t1),
            mb2,
        ),
        (
            mb2,
            sp_fn,
            vec![Operand::copy_local(scope), Operand::Const(ConstValue::U64(0))],
            Some(t2),
            mb3,
        ),
        (mb3, s_join, vec![Operand::copy_local(scope)], Some(rc), mb4),
    ] {
        fm.block_mut(bb).set_term(Terminator::Call {
            callee: Operand::FuncRef(callee),
            args,
            dst: dst.map(Place::local),
            next,
            span: Span::synthetic(),
        });
    }
    fm.block_mut(mb4).set_term(Terminator::Return {
        value: Operand::copy_local(rc),
        span: sp(0, 1),
    });
    m.add_function(fm);

    let single = {
        let mut vm = Vm::new(&m);
        let _ = vm.call_by_name("main", vec![]).unwrap();
        vm.steps
    };
    // Give slightly more than 1 execution's steps so BOTH runs fit if budgeted per-exec,
    // while failing if shared globally across executions.
    let per_exec = (single as usize) + 10;
    let bundle = empty_bundle("main", vec![]);
    let (bound, err) = explore_offline_vm_orders(
        &m,
        &bundle,
        SearchBound::new(2, 16, per_exec),
        &Value::I32(0),
        "",
    )
    .unwrap();
    assert!(
        err.is_none(),
        "per-exec step budget ({per_exec}, single={single}) should let both orders complete cleanly, got: {:?}",
        err.map(|(_, e)| match e {
            OrderError::Diverged(s) => format!("Diverged({s})"),
            OrderError::Inconclusive(s) => format!("Inconclusive({s})"),
            OrderError::StillBroken(s) => format!("StillBroken({s})"),
        })
    );
    assert_eq!(bound.explored, 2);
}

/// 9. Positive sanity checks: causal graph vector clocks, checkpoint closure,
///    SLMOFF01 tamper/bounds, and SIMSCH01 bounds all behave cleanly.
#[test]
fn positive_sanity_codec_causal_and_simsch01_adversarial() {
    let e1 = mk_eff(1, 1, "Db", "r1", vec![]);
    let e2 = mk_eff(2, 2, "Db", "r2", vec![]);
    let mut e3 = mk_eff(3, 1, "Db", "w1", vec![2]);
    e3.is_write = true;
    let g = reconstruct_causal_order(
        &[e1, e2, e3],
        &[CheckpointEntry {
            id: 0,
            at_seq: 2,
            world_bytes: None,
            state_digest: digest(b"cp0"),
            consumed_effects: 2,
            schedule_cursor: 0,
        }],
    )
    .unwrap();
    assert_eq!(g.topo_seqs, vec![1, 2, 3]);
    assert_eq!(g.concurrent_pair_count, 1);
    assert_eq!(g.concurrent_pairs_sample, vec![(1, 2)]);
    assert!(g.checkpoint_cuts[0].downward_closed);

    // Unsorted / invalid seq rejected.
    let bad = vec![mk_eff(2, 1, "Db", "a", vec![]), mk_eff(2, 2, "Db", "b", vec![])];
    assert!(reconstruct_causal_order(&bad, &[]).is_err());

    // NativeInterleaving with exhaustive=true rejected even on decode.
    let mut native = empty_bundle("main", vec![]);
    native.schedule.model = ScheduleModel::NativeInterleaving {
        observed_runs: 1000,
        exhaustive: true,
    };
    native.schedule.native_interleavings_missing = false;
    assert!(encode_bundle_bin(&native).is_err());

    // SIMSCH01 invalid key, node, bool, tag, and trailing byte all return Err.
    let mk_arch = |p: Vec<u8>| SlimerunArchive {
        header: SlimerunHeader {
            version: SLMRUN_VERSION,
            build_sha256: [0; 32],
            iface_sha256: [0; 32],
            target_triple: "sim".into(),
            seed: 0,
            fidelity: ReplayFidelity::Exact,
            ring_tasks: 3,
            ring_bytes_per_task: 1024,
            portable: true,
        },
        events: vec![],
        fs_refs: vec![],
        snapshots: vec![],
        payloads: vec![p],
        embedded_tape: None,
        gpu_math_modes: vec![],
    };
    let mut bad_key = b"SIMSCH01".to_vec();
    bad_key.extend_from_slice(&1u32.to_le_bytes());
    bad_key.push(1);
    bad_key.extend_from_slice(&4u32.to_le_bytes());
    bad_key.push(0);
    assert!(decode_sim_schedule_from_slimerun(&mk_arch(bad_key)).is_err());

    let mut bad_bool = b"SIMSCH01".to_vec();
    bad_bool.extend_from_slice(&1u32.to_le_bytes());
    bad_bool.extend_from_slice(&[7, 0, 2]);
    assert!(decode_sim_schedule_from_slimerun(&mk_arch(bad_bool)).is_err());

    let mut trailing = b"SIMSCH01".to_vec();
    trailing.extend_from_slice(&0u32.to_le_bytes());
    trailing.push(0xff);
    assert!(decode_sim_schedule_from_slimerun(&mk_arch(trailing)).is_err());
}
