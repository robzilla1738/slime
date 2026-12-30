//! Comprehensive D10 weak-memory verification suite:
//! - Known-good and known-broken versions of 10 distinct lock-free structures
//!   (every good version fully explored with zero violations; every broken version
//!   caught, JSON round-tripped, and independently replayed to the exact violation)
//! - Classic litmus tests across SC, TSO, PSO, RC11, and ARMv8
//! - Full C11 ordering matrix, program validation, and tampered-trace rejection

use slime_replay::weakmem::{
    check_program, replay_trace, Binding, CheckLimits, Expr, Invariant, LocId, MemoryModel,
    MemoryOrder, Op, OrderingError, Program, RegId, ReplayTrace, RmwKind, SearchOutcome, ThreadId,
    ThreadProgram, ViolationKind,
};
use MemoryOrder::{AcqRel, Acquire, Relaxed, Release, SeqCst};

fn r(id: u16) -> RegId {
    RegId(id)
}

fn l(id: u16) -> LocId {
    LocId(id)
}

fn t(id: u16) -> ThreadId {
    ThreadId(id)
}

fn e_const(v: u64) -> Expr {
    Expr::Const(v)
}

fn e_reg(id: u16) -> Expr {
    Expr::Reg(r(id))
}

fn e_eq(a: Expr, b: Expr) -> Expr {
    Expr::Eq(Box::new(a), Box::new(b))
}

fn e_ne(a: Expr, b: Expr) -> Expr {
    Expr::Ne(Box::new(a), Box::new(b))
}

fn e_lt(a: Expr, b: Expr) -> Expr {
    Expr::Lt(Box::new(a), Box::new(b))
}

fn e_and(a: Expr, b: Expr) -> Expr {
    Expr::BitAnd(Box::new(a), Box::new(b))
}

fn e_add(a: Expr, b: Expr) -> Expr {
    Expr::Add(Box::new(a), Box::new(b))
}

fn e_mod2(a: Expr) -> Expr {
    Expr::BitAnd(Box::new(a), Box::new(e_const(1)))
}

fn assert_clean(program: &Program, model: MemoryModel) {
    let report = check_program(program, model, CheckLimits::default())
        .unwrap_or_else(|e| panic!("{} failed validation: {e}", program.name));
    assert!(
        !report.truncated,
        "{} ({}) truncated before full exploration: {:?}",
        program.name,
        model.name(),
        report.outcome
    );
    assert!(
        report.consistent_executions > 0,
        "{} ({}) had zero consistent executions",
        program.name,
        model.name()
    );
    match report.outcome {
        SearchOutcome::Clean => {}
        SearchOutcome::Violation(trace) => panic!(
            "{} ({}) unexpectedly violated:\n{}",
            program.name,
            model.name(),
            trace.format_human(program)
        ),
        SearchOutcome::Truncated(msg) => panic!("truncated: {msg}"),
    }
}

fn assert_caught_and_replayable(program: &Program, model: MemoryModel) -> ReplayTrace {
    let report = check_program(program, model, CheckLimits::default())
        .unwrap_or_else(|e| panic!("{} failed validation: {e}", program.name));
    assert!(
        !report.truncated,
        "{} ({}) truncated before catching defect",
        program.name,
        model.name()
    );
    let SearchOutcome::Violation(trace) = report.outcome else {
        panic!(
            "{} ({}) expected Violation, got {:?} (checked={}, consistent={})",
            program.name,
            model.name(),
            report.outcome,
            report.candidates_checked,
            report.consistent_executions
        );
    };
    let encoded = trace.encode_json();
    let decoded = ReplayTrace::decode_json(&encoded)
        .unwrap_or_else(|e| panic!("{} JSON decode failed: {e}\n{encoded}", program.name));
    assert_eq!(*trace, decoded, "{} JSON round-trip mismatch", program.name);
    let replayed = replay_trace(program, &decoded).unwrap_or_else(|e| {
        panic!(
            "{} ({}) replay failed: {e}\n{}",
            program.name,
            model.name(),
            trace.format_human(program)
        )
    });
    assert_eq!(replayed, trace.violation, "{} replayed different violation", program.name);
    decoded
}

fn make_prog(
    name: &str,
    locs: &[(&str, u64)],
    threads: Vec<(&str, Vec<Op>)>,
    invariants: Vec<Invariant>,
    check_data_races: bool,
) -> Program {
    Program {
        name: name.to_owned(),
        init: locs
            .iter()
            .enumerate()
            .map(|(i, &(_, v))| (l(i as u16), v))
            .collect(),
        loc_names: locs.iter().map(|&(n, _)| n.to_owned()).collect(),
        threads: threads
            .into_iter()
            .map(|(n, ops)| ThreadProgram {
                name: n.to_owned(),
                ops,
            })
            .collect(),
        invariants,
        check_data_races,
    }
}

// ============================================================
// 1. Message-Passing Publication Channel (mp_publish)
// ============================================================
fn mp_publish(store_ord: MemoryOrder, load_ord: MemoryOrder) -> Program {
    make_prog(
        "mp_publish",
        &[("data", 0), ("flag", 0)],
        vec![
            (
                "producer",
                vec![
                    Op::PlainStore { loc: l(0), val: e_const(42) },
                    Op::Store { loc: l(1), val: e_const(1), order: store_ord },
                ],
            ),
            (
                "consumer",
                vec![
                    Op::Load { dst: r(0), loc: l(1), order: load_ord },
                    Op::If {
                        cond: e_eq(e_reg(0), e_const(1)),
                        then_ops: vec![
                            Op::PlainLoad { dst: r(1), loc: l(0) },
                            Op::Assert {
                                cond: e_eq(e_reg(1), e_const(42)),
                                label: "published_payload_visible".into(),
                            },
                        ],
                        else_ops: vec![],
                    },
                ],
            ),
        ],
        vec![],
        true,
    )
}

// ============================================================
// 2. Dekker Mutual Exclusion (dekker_lock)
// ============================================================
fn dekker_lock(store_ord: MemoryOrder, load_ord: MemoryOrder) -> Program {
    make_prog(
        "dekker_lock",
        &[("flag0", 0), ("flag1", 0)],
        vec![
            (
                "t0",
                vec![
                    Op::Store { loc: l(0), val: e_const(1), order: store_ord },
                    Op::Load { dst: r(0), loc: l(1), order: load_ord },
                    Op::If {
                        cond: e_eq(e_reg(0), e_const(0)),
                        then_ops: vec![Op::Local { dst: r(1), expr: e_const(1) }],
                        else_ops: vec![Op::Local { dst: r(1), expr: e_const(0) }],
                    },
                ],
            ),
            (
                "t1",
                vec![
                    Op::Store { loc: l(1), val: e_const(1), order: store_ord },
                    Op::Load { dst: r(0), loc: l(0), order: load_ord },
                    Op::If {
                        cond: e_eq(e_reg(0), e_const(0)),
                        then_ops: vec![Op::Local { dst: r(1), expr: e_const(1) }],
                        else_ops: vec![Op::Local { dst: r(1), expr: e_const(0) }],
                    },
                ],
            ),
        ],
        vec![Invariant::ForbidFinalRegs {
            name: "mutual_exclusion".into(),
            conds: vec![(t(0), r(1), 1), (t(1), r(1), 1)],
        }],
        false,
    )
}

// ============================================================
// 3. Treiber Lock-Free Stack (treiber_stack)
// ============================================================
fn treiber_stack(push_ord: MemoryOrder, pop_ord: MemoryOrder) -> Program {
    let fail_ord = if push_ord == SeqCst { Acquire } else { Relaxed };
    make_prog(
        "treiber_stack",
        &[("head", 0), ("node1_next", 0), ("node1_val", 0)],
        vec![
            (
                "pusher",
                vec![
                    Op::PlainStore { loc: l(2), val: e_const(77) },
                    Op::Load { dst: r(0), loc: l(0), order: Relaxed },
                    Op::PlainStore { loc: l(1), val: e_reg(0) },
                    Op::Cas {
                        dst_prev: r(1),
                        dst_ok: r(2),
                        loc: l(0),
                        expected: e_reg(0),
                        desired: e_const(1),
                        success: push_ord,
                        failure: fail_ord,
                    },
                ],
            ),
            (
                "popper",
                vec![
                    Op::Load { dst: r(0), loc: l(0), order: pop_ord },
                    Op::If {
                        cond: e_eq(e_reg(0), e_const(1)),
                        then_ops: vec![
                            Op::PlainLoad { dst: r(1), loc: l(2) },
                            Op::Assert {
                                cond: e_eq(e_reg(1), e_const(77)),
                                label: "treiber_node_payload_init".into(),
                            },
                            Op::PlainLoad { dst: r(2), loc: l(1) },
                        ],
                        else_ops: vec![],
                    },
                ],
            ),
        ],
        vec![],
        true,
    )
}

// ============================================================
// 4. Michael-Scott Lock-Free Queue (ms_queue)
// ============================================================
fn ms_queue(link_ord: MemoryOrder, read_next_ord: MemoryOrder) -> Program {
    // Locs: 0=sentinel.next, 1=tail, 2=node1.val, 3=head
    make_prog(
        "ms_queue",
        &[("sentinel_next", 0), ("tail", 0), ("node1_val", 0), ("head", 0)],
        vec![
            (
                "enqueuer",
                vec![
                    Op::PlainStore { loc: l(2), val: e_const(99) },
                    Op::Cas {
                        dst_prev: r(0),
                        dst_ok: r(1),
                        loc: l(0),
                        expected: e_const(0),
                        desired: e_const(1),
                        success: link_ord,
                        failure: Relaxed,
                    },
                    Op::If {
                        cond: e_eq(e_reg(1), e_const(1)),
                        then_ops: vec![Op::Cas {
                            dst_prev: r(2),
                            dst_ok: r(3),
                            loc: l(1),
                            expected: e_const(0),
                            desired: e_const(1),
                            success: Release,
                            failure: Relaxed,
                        }],
                        else_ops: vec![],
                    },
                ],
            ),
            (
                "dequeuer",
                vec![
                    Op::Load { dst: r(0), loc: l(0), order: read_next_ord },
                    Op::If {
                        cond: e_eq(e_reg(0), e_const(1)),
                        then_ops: vec![
                            Op::PlainLoad { dst: r(1), loc: l(2) },
                            Op::Assert {
                                cond: e_eq(e_reg(1), e_const(99)),
                                label: "ms_queue_item_visible".into(),
                            },
                            Op::Cas {
                                dst_prev: r(2),
                                dst_ok: r(3),
                                loc: l(3),
                                expected: e_const(0),
                                desired: e_const(1),
                                success: AcqRel,
                                failure: Acquire,
                            },
                        ],
                        else_ops: vec![],
                    },
                ],
            ),
        ],
        vec![],
        true,
    )
}

// ============================================================
// 5. SPSC Bounded Ring Buffer with Slot Reuse (spsc_ring)
// ============================================================
fn spsc_ring(pub_ord: MemoryOrder, rel_ord: MemoryOrder) -> Program {
    // 1-slot wrap-around ring: producer publishes gen 1, consumer reads & releases, producer reuses for gen 2.
    make_prog(
        "spsc_ring",
        &[("slot0", 0), ("head", 0), ("tail", 0)],
        vec![
            (
                "producer",
                vec![
                    Op::PlainStore { loc: l(0), val: e_const(11) },
                    Op::Store { loc: l(1), val: e_const(1), order: pub_ord },
                    Op::Load { dst: r(0), loc: l(2), order: Acquire },
                    Op::If {
                        cond: e_eq(e_reg(0), e_const(1)),
                        then_ops: vec![
                            Op::PlainStore { loc: l(0), val: e_const(22) },
                            Op::Store { loc: l(1), val: e_const(2), order: pub_ord },
                        ],
                        else_ops: vec![],
                    },
                ],
            ),
            (
                "consumer",
                vec![
                    Op::Load { dst: r(0), loc: l(1), order: Acquire },
                    Op::If {
                        cond: e_eq(e_reg(0), e_const(1)),
                        then_ops: vec![
                            Op::PlainLoad { dst: r(1), loc: l(0) },
                            Op::Assert {
                                cond: e_eq(e_reg(1), e_const(11)),
                                label: "spsc_first_item".into(),
                            },
                            Op::Store { loc: l(2), val: e_const(1), order: rel_ord },
                        ],
                        else_ops: vec![],
                    },
                ],
            ),
        ],
        vec![],
        true,
    )
}

// ============================================================
// 6. Seqlock (seqlock) — Boehm/C11 relaxed data + fences
// ============================================================
fn seqlock(with_reader_fence: bool) -> Program {
    let mut reader_ops = vec![
        Op::Load { dst: r(0), loc: l(0), order: Acquire },
        Op::Load { dst: r(1), loc: l(1), order: Relaxed },
        Op::Load { dst: r(2), loc: l(2), order: Relaxed },
    ];
    if with_reader_fence {
        reader_ops.push(Op::Fence { order: Acquire });
    }
    reader_ops.push(Op::Load { dst: r(3), loc: l(0), order: Relaxed });
    reader_ops.push(Op::If {
        cond: e_and(e_eq(e_reg(0), e_reg(3)), e_eq(e_mod2(e_reg(0)), e_const(0))),
        then_ops: vec![Op::Assert {
            cond: e_eq(e_reg(1), e_reg(2)),
            label: "seqlock_consistent_snapshot".into(),
        }],
        else_ops: vec![],
    });

    make_prog(
        "seqlock",
        &[("seq", 0), ("d1", 0), ("d2", 0)],
        vec![
            (
                "writer",
                vec![
                    Op::Store { loc: l(0), val: e_const(1), order: Relaxed },
                    Op::Fence { order: Release },
                    Op::Store { loc: l(1), val: e_const(55), order: Relaxed },
                    Op::Store { loc: l(2), val: e_const(55), order: Relaxed },
                    Op::Fence { order: Release },
                    Op::Store { loc: l(0), val: e_const(2), order: Relaxed },
                ],
            ),
            ("reader", reader_ops),
        ],
        vec![],
        false,
    )
}

// ============================================================
// 7. Test-and-Set Spinlock (tas_spinlock)
// ============================================================
fn tas_spinlock(lock_ord: MemoryOrder, unlock_ord: MemoryOrder) -> Program {
    make_prog(
        "tas_spinlock",
        &[("lock", 0), ("data", 0)],
        vec![
            (
                "t0",
                vec![
                    Op::Rmw {
                        dst: r(0),
                        loc: l(0),
                        kind: RmwKind::Swap,
                        arg: e_const(1),
                        order: lock_ord,
                    },
                    Op::If {
                        cond: e_eq(e_reg(0), e_const(0)),
                        then_ops: vec![
                            Op::PlainStore { loc: l(1), val: e_const(10) },
                            Op::Store { loc: l(0), val: e_const(0), order: unlock_ord },
                        ],
                        else_ops: vec![],
                    },
                ],
            ),
            (
                "t1",
                vec![
                    Op::Rmw {
                        dst: r(0),
                        loc: l(0),
                        kind: RmwKind::Swap,
                        arg: e_const(1),
                        order: lock_ord,
                    },
                    Op::If {
                        cond: e_eq(e_reg(0), e_const(0)),
                        then_ops: vec![
                            Op::PlainLoad { dst: r(1), loc: l(1) },
                            Op::PlainStore { loc: l(1), val: e_add(e_reg(1), e_const(1)) },
                            Op::Store { loc: l(0), val: e_const(0), order: unlock_ord },
                        ],
                        else_ops: vec![],
                    },
                ],
            ),
        ],
        vec![],
        true,
    )
}

// ============================================================
// 8. Intrusive Reference Count Drop (arc_refcount)
// ============================================================
fn arc_refcount(with_acq_fence: bool) -> Program {
    let mut t0_ops = vec![
        Op::PlainLoad { dst: r(0), loc: l(1) },
        Op::Rmw {
            dst: r(1),
            loc: l(0),
            kind: RmwKind::FetchSub,
            arg: e_const(1),
            order: Release,
        },
    ];
    let mut t1_ops = vec![
        Op::PlainLoad { dst: r(0), loc: l(1) },
        Op::Rmw {
            dst: r(1),
            loc: l(0),
            kind: RmwKind::FetchSub,
            arg: e_const(1),
            order: Release,
        },
    ];
    let make_drop = |with_fence: bool| -> Vec<Op> {
        let mut ops = Vec::new();
        if with_fence {
            ops.push(Op::Fence { order: Acquire });
        }
        ops.push(Op::PlainStore { loc: l(1), val: e_const(0) });
        ops
    };
    t0_ops.push(Op::If {
        cond: e_eq(e_reg(1), e_const(1)),
        then_ops: make_drop(with_acq_fence),
        else_ops: vec![],
    });
    t1_ops.push(Op::If {
        cond: e_eq(e_reg(1), e_const(1)),
        then_ops: make_drop(with_acq_fence),
        else_ops: vec![],
    });
    make_prog(
        "arc_refcount",
        &[("rc", 2), ("payload", 123)],
        vec![("owner_a", t0_ops), ("owner_b", t1_ops)],
        vec![Invariant::RequireFinalExpr {
            name: "freed_exactly_once".into(),
            bindings: vec![
                (r(0), Binding::ThreadReg(t(0), r(1))),
                (r(1), Binding::ThreadReg(t(1), r(1))),
                (r(2), Binding::FinalMem(l(1))),
            ],
            cond: e_and(
                e_ne(e_reg(0), e_reg(1)),
                e_eq(e_reg(2), e_const(0)),
            ),
        }],
        true,
    )
}

// ============================================================
// 9. Chase-Lev Work-Stealing Deque (ws_deque) — pop vs 2 steals
// ============================================================
fn ws_deque(with_pop_fence: bool) -> Program {
    // Queue starts with 2 items: top=0, bot=2.
    // Owner pops slot 1 (`bot = 1; [F.sc]; t = top; if t < 1 { owner_got_1 = 1 }`).
    // Thief1 steals slot 0 (`CAS(top, 0, 1)`), Thief2 reads `t2=top; F.sc; b2=bot; if t2 < b2 { CAS(top, t2, t2+1) }`.
    let mut owner_ops = vec![Op::Store { loc: l(1), val: e_const(1), order: Relaxed }];
    if with_pop_fence {
        owner_ops.push(Op::Fence { order: SeqCst });
    }
    owner_ops.push(Op::Load { dst: r(0), loc: l(0), order: Relaxed });
    owner_ops.push(Op::If {
        cond: e_lt(e_reg(0), e_const(1)),
        then_ops: vec![Op::Local { dst: r(1), expr: e_const(1) }],
        else_ops: vec![Op::Local { dst: r(1), expr: e_const(0) }],
    });

    make_prog(
        "ws_deque",
        &[("top", 0), ("bot", 2)],
        vec![
            ("owner_pop", owner_ops),
            (
                "thief1",
                vec![Op::Cas {
                    dst_prev: r(0),
                    dst_ok: r(1),
                    loc: l(0),
                    expected: e_const(0),
                    desired: e_const(1),
                    success: SeqCst,
                    failure: Relaxed,
                }],
            ),
            (
                "thief2",
                vec![
                    Op::Load { dst: r(0), loc: l(0), order: Acquire },
                    Op::Fence { order: SeqCst },
                    Op::Load { dst: r(1), loc: l(1), order: Acquire },
                    Op::If {
                        cond: e_and(e_eq(e_reg(0), e_const(1)), e_lt(e_reg(0), e_reg(1))),
                        then_ops: vec![Op::Cas {
                            dst_prev: r(2),
                            dst_ok: r(3),
                            loc: l(0),
                            expected: e_const(1),
                            desired: e_const(2),
                            success: SeqCst,
                            failure: Relaxed,
                        }],
                        else_ops: vec![Op::Local { dst: r(3), expr: e_const(0) }],
                    },
                ],
            ),
        ],
        vec![Invariant::ForbidFinalRegs {
            name: "no_double_pop_slot1".into(),
            conds: vec![(t(0), r(1), 1), (t(2), r(3), 1)],
        }],
        false,
    )
}

// ============================================================
// 10. Eventcount / Futex Lost-Wakeup (eventcount)
// ============================================================
fn eventcount(store_ord: MemoryOrder, load_ord: MemoryOrder) -> Program {
    make_prog(
        "eventcount",
        &[("ready", 0), ("waiting", 0)],
        vec![
            (
                "consumer",
                vec![
                    Op::Store { loc: l(1), val: e_const(1), order: store_ord },
                    Op::Load { dst: r(0), loc: l(0), order: load_ord },
                    // r(1) = slept
                    Op::Local { dst: r(1), expr: e_eq(e_reg(0), e_const(0)) },
                ],
            ),
            (
                "producer",
                vec![
                    Op::Store { loc: l(0), val: e_const(1), order: store_ord },
                    Op::Load { dst: r(0), loc: l(1), order: load_ord },
                    // r(1) = woke
                    Op::Local { dst: r(1), expr: e_eq(e_reg(0), e_const(1)) },
                ],
            ),
        ],
        vec![Invariant::ForbidFinalRegs {
            name: "no_lost_wakeup".into(),
            conds: vec![(t(0), r(1), 1), (t(1), r(1), 0)],
        }],
        false,
    )
}

fn without_races(mut program: Program) -> Program {
    program.check_data_races = false;
    program
}

#[test]
fn ten_lock_free_structures_good_clean_and_broken_caught_replayable() {
    // 1. Message-passing publication
    for m in [MemoryModel::Sc, MemoryModel::Tso, MemoryModel::Pso, MemoryModel::Rc11, MemoryModel::ArmV8] {
        assert_clean(&mp_publish(Release, Acquire), m);
    }
    // Hardware value reordering only (check_data_races=false): Relaxed passes SC/TSO, fails PSO/RC11/ARMv8.
    assert_clean(&without_races(mp_publish(Relaxed, Relaxed)), MemoryModel::Sc);
    assert_clean(&without_races(mp_publish(Relaxed, Relaxed)), MemoryModel::Tso);
    let _ = assert_caught_and_replayable(&without_races(mp_publish(Relaxed, Relaxed)), MemoryModel::Pso);
    // C11 DRF (check_data_races=true): unsynchronized plain access is caught on ALL 5 models.
    // On SC/TSO the value assertion still holds, so the defect must be DataRace specifically;
    // on PSO/RC11/ARMv8 either AssertionFailed (stale read) or DataRace fires first.
    for m in [MemoryModel::Sc, MemoryModel::Tso] {
        let trace = assert_caught_and_replayable(&mp_publish(Relaxed, Relaxed), m);
        assert!(matches!(trace.violation, ViolationKind::DataRace { .. }), "expected DataRace on {}", m.name());
    }
    for m in [MemoryModel::Pso, MemoryModel::Rc11, MemoryModel::ArmV8] {
        let trace = assert_caught_and_replayable(&mp_publish(Relaxed, Relaxed), m);
        assert!(
            matches!(trace.violation, ViolationKind::DataRace { .. } | ViolationKind::AssertionFailed { .. }),
            "expected DataRace or AssertionFailed on {}",
            m.name()
        );
    }
    let plain_ww = make_prog(
        "plain_ww",
        &[("x", 0)],
        vec![
            ("w0", vec![Op::PlainStore { loc: l(0), val: e_const(1) }]),
            ("w1", vec![Op::PlainStore { loc: l(0), val: e_const(2) }]),
        ],
        vec![],
        true,
    );
    let plain_wr = make_prog(
        "plain_wr",
        &[("x", 0)],
        vec![
            ("w", vec![Op::PlainStore { loc: l(0), val: e_const(1) }]),
            ("r", vec![Op::PlainLoad { dst: r(0), loc: l(0) }]),
        ],
        vec![],
        true,
    );
    for m in [MemoryModel::Sc, MemoryModel::Tso, MemoryModel::Pso, MemoryModel::Rc11, MemoryModel::ArmV8] {
        let tw = assert_caught_and_replayable(&plain_ww, m);
        assert!(matches!(tw.violation, ViolationKind::DataRace { .. }), "plain W/W on {}", m.name());
        let tr = assert_caught_and_replayable(&plain_wr, m);
        assert!(matches!(tr.violation, ViolationKind::DataRace { .. }), "plain W/R on {}", m.name());
    }

    // 2. Dekker mutual exclusion
    assert_clean(&dekker_lock(SeqCst, SeqCst), MemoryModel::Rc11);
    assert_clean(&dekker_lock(SeqCst, SeqCst), MemoryModel::ArmV8);
    assert_clean(&dekker_lock(Release, Acquire), MemoryModel::Sc);
    let _ = assert_caught_and_replayable(&dekker_lock(Release, Acquire), MemoryModel::Tso);
    let _ = assert_caught_and_replayable(&dekker_lock(Release, Acquire), MemoryModel::Rc11);
    let _ = assert_caught_and_replayable(&dekker_lock(Release, Acquire), MemoryModel::ArmV8);

    // 3. Treiber stack (single-item publication kernel)
    assert_clean(&treiber_stack(Release, Acquire), MemoryModel::Rc11);
    assert_clean(&treiber_stack(Release, Acquire), MemoryModel::ArmV8);
    assert_clean(&without_races(treiber_stack(Relaxed, Relaxed)), MemoryModel::Sc);
    let _ = assert_caught_and_replayable(&treiber_stack(Relaxed, Relaxed), MemoryModel::Sc);
    let _ = assert_caught_and_replayable(&treiber_stack(Relaxed, Relaxed), MemoryModel::Rc11);
    let _ = assert_caught_and_replayable(&treiber_stack(Relaxed, Relaxed), MemoryModel::ArmV8);

    // 4. Michael-Scott queue (single-item publication kernel)
    assert_clean(&ms_queue(Release, Acquire), MemoryModel::Rc11);
    assert_clean(&ms_queue(Release, Acquire), MemoryModel::ArmV8);
    assert_clean(&without_races(ms_queue(Relaxed, Relaxed)), MemoryModel::Sc);
    let _ = assert_caught_and_replayable(&ms_queue(Relaxed, Relaxed), MemoryModel::Sc);
    let _ = assert_caught_and_replayable(&ms_queue(Relaxed, Relaxed), MemoryModel::Rc11);
    let _ = assert_caught_and_replayable(&ms_queue(Relaxed, Relaxed), MemoryModel::ArmV8);

    // 5. SPSC ring buffer with slot reuse
    assert_clean(&spsc_ring(Release, Release), MemoryModel::Rc11);
    assert_clean(&spsc_ring(Release, Release), MemoryModel::ArmV8);
    assert_clean(&without_races(spsc_ring(Relaxed, Release)), MemoryModel::Sc);
    let _ = assert_caught_and_replayable(&spsc_ring(Relaxed, Release), MemoryModel::Sc);
    let _ = assert_caught_and_replayable(&spsc_ring(Relaxed, Release), MemoryModel::Rc11);
    let _ = assert_caught_and_replayable(&spsc_ring(Release, Relaxed), MemoryModel::Rc11);

    // 6. Seqlock
    assert_clean(&seqlock(true), MemoryModel::Rc11);
    assert_clean(&seqlock(true), MemoryModel::ArmV8);
    assert_clean(&seqlock(false), MemoryModel::Sc);
    assert_clean(&seqlock(false), MemoryModel::Tso);
    let _ = assert_caught_and_replayable(&seqlock(false), MemoryModel::Rc11);
    let _ = assert_caught_and_replayable(&seqlock(false), MemoryModel::ArmV8);

    // 7. TAS spinlock
    assert_clean(&tas_spinlock(Acquire, Release), MemoryModel::Rc11);
    assert_clean(&tas_spinlock(Acquire, Release), MemoryModel::ArmV8);
    assert_clean(&without_races(tas_spinlock(Relaxed, Relaxed)), MemoryModel::Sc);
    let _ = assert_caught_and_replayable(&tas_spinlock(Relaxed, Relaxed), MemoryModel::Sc);
    let _ = assert_caught_and_replayable(&tas_spinlock(Relaxed, Relaxed), MemoryModel::Rc11);
    let _ = assert_caught_and_replayable(&tas_spinlock(Acquire, Relaxed), MemoryModel::Rc11);

    // 8. Intrusive Arc::drop refcount
    assert_clean(&arc_refcount(true), MemoryModel::Rc11);
    assert_clean(&arc_refcount(true), MemoryModel::ArmV8);
    let _ = assert_caught_and_replayable(&arc_refcount(false), MemoryModel::Sc);
    let _ = assert_caught_and_replayable(&arc_refcount(false), MemoryModel::Rc11);
    let _ = assert_caught_and_replayable(&arc_refcount(false), MemoryModel::ArmV8);

    // 9. Chase-Lev work-stealing deque
    assert_clean(&ws_deque(true), MemoryModel::Tso);
    assert_clean(&ws_deque(true), MemoryModel::Rc11);
    assert_clean(&ws_deque(true), MemoryModel::ArmV8);
    assert_clean(&ws_deque(false), MemoryModel::Sc);
    let _ = assert_caught_and_replayable(&ws_deque(false), MemoryModel::Tso);
    let _ = assert_caught_and_replayable(&ws_deque(false), MemoryModel::Rc11);
    let _ = assert_caught_and_replayable(&ws_deque(false), MemoryModel::ArmV8);

    // 10. Eventcount / futex lost wakeup
    assert_clean(&eventcount(SeqCst, SeqCst), MemoryModel::Tso);
    assert_clean(&eventcount(SeqCst, SeqCst), MemoryModel::Rc11);
    assert_clean(&eventcount(SeqCst, SeqCst), MemoryModel::ArmV8);
    assert_clean(&eventcount(Release, Acquire), MemoryModel::Sc);
    let _ = assert_caught_and_replayable(&eventcount(Release, Acquire), MemoryModel::Tso);
    let _ = assert_caught_and_replayable(&eventcount(Release, Acquire), MemoryModel::Rc11);
    let _ = assert_caught_and_replayable(&eventcount(Release, Acquire), MemoryModel::ArmV8);
}

#[test]
fn classic_litmus_tests_distinguish_all_five_memory_models() {
    // Store Buffering (SB)
    let sb = make_prog(
        "litmus_sb",
        &[("x", 0), ("y", 0)],
        vec![
            ("t0", vec![Op::Store { loc: l(0), val: e_const(1), order: Relaxed }, Op::Load { dst: r(0), loc: l(1), order: Relaxed }]),
            ("t1", vec![Op::Store { loc: l(1), val: e_const(1), order: Relaxed }, Op::Load { dst: r(0), loc: l(0), order: Relaxed }]),
        ],
        vec![Invariant::ForbidFinalRegs { name: "sb_00".into(), conds: vec![(t(0), r(0), 0), (t(1), r(0), 0)] }],
        false,
    );
    assert_clean(&sb, MemoryModel::Sc);
    assert_caught_and_replayable(&sb, MemoryModel::Tso);
    assert_caught_and_replayable(&sb, MemoryModel::Pso);
    assert_caught_and_replayable(&sb, MemoryModel::Rc11);
    assert_caught_and_replayable(&sb, MemoryModel::ArmV8);

    // SB + Fence(SeqCst)
    let sb_f = make_prog(
        "litmus_sb_fence",
        &[("x", 0), ("y", 0)],
        vec![
            ("t0", vec![Op::Store { loc: l(0), val: e_const(1), order: Relaxed }, Op::Fence { order: SeqCst }, Op::Load { dst: r(0), loc: l(1), order: Relaxed }]),
            ("t1", vec![Op::Store { loc: l(1), val: e_const(1), order: Relaxed }, Op::Fence { order: SeqCst }, Op::Load { dst: r(0), loc: l(0), order: Relaxed }]),
        ],
        vec![Invariant::ForbidFinalRegs { name: "sb_00".into(), conds: vec![(t(0), r(0), 0), (t(1), r(0), 0)] }],
        false,
    );
    for m in [MemoryModel::Sc, MemoryModel::Tso, MemoryModel::Pso, MemoryModel::Rc11, MemoryModel::ArmV8] {
        assert_clean(&sb_f, m);
    }

    // Load Buffering (LB) independent: allowed ONLY on ARMv8, forbidden on SC/TSO/PSO/RC11.
    let lb_indep = make_prog(
        "litmus_lb_indep",
        &[("x", 0), ("y", 0)],
        vec![
            ("t0", vec![Op::Load { dst: r(0), loc: l(0), order: Relaxed }, Op::Store { loc: l(1), val: e_const(1), order: Relaxed }]),
            ("t1", vec![Op::Load { dst: r(0), loc: l(1), order: Relaxed }, Op::Store { loc: l(0), val: e_const(1), order: Relaxed }]),
        ],
        vec![Invariant::ForbidFinalRegs { name: "lb_11".into(), conds: vec![(t(0), r(0), 1), (t(1), r(0), 1)] }],
        false,
    );
    for m in [MemoryModel::Sc, MemoryModel::Tso, MemoryModel::Pso, MemoryModel::Rc11] {
        assert_clean(&lb_indep, m);
    }
    assert_caught_and_replayable(&lb_indep, MemoryModel::ArmV8);

    // LB one-sided Acquire is still allowed on ARMv8; two-sided Acquire is forbidden.
    let lb_one_acq = make_prog(
        "litmus_lb_one_acq",
        &[("x", 0), ("y", 0)],
        vec![
            ("t0", vec![Op::Load { dst: r(0), loc: l(0), order: Acquire }, Op::Store { loc: l(1), val: e_const(1), order: Relaxed }]),
            ("t1", vec![Op::Load { dst: r(0), loc: l(1), order: Relaxed }, Op::Store { loc: l(0), val: e_const(1), order: Relaxed }]),
        ],
        vec![Invariant::ForbidFinalRegs { name: "lb_11".into(), conds: vec![(t(0), r(0), 1), (t(1), r(0), 1)] }],
        false,
    );
    assert_caught_and_replayable(&lb_one_acq, MemoryModel::ArmV8);

    let lb_both_acq = make_prog(
        "litmus_lb_both_acq",
        &[("x", 0), ("y", 0)],
        vec![
            ("t0", vec![Op::Load { dst: r(0), loc: l(0), order: Acquire }, Op::Store { loc: l(1), val: e_const(1), order: Relaxed }]),
            ("t1", vec![Op::Load { dst: r(0), loc: l(1), order: Acquire }, Op::Store { loc: l(0), val: e_const(1), order: Relaxed }]),
        ],
        vec![Invariant::ForbidFinalRegs { name: "lb_11".into(), conds: vec![(t(0), r(0), 1), (t(1), r(0), 1)] }],
        false,
    );
    assert_clean(&lb_both_acq, MemoryModel::ArmV8);

    // LB data-dependent (no out-of-thin-air): forbidden even on ARMv8.
    let lb_data = make_prog(
        "litmus_lb_data",
        &[("x", 0), ("y", 0)],
        vec![
            ("t0", vec![Op::Load { dst: r(0), loc: l(0), order: Relaxed }, Op::Store { loc: l(1), val: e_reg(0), order: Relaxed }]),
            ("t1", vec![Op::Load { dst: r(0), loc: l(1), order: Relaxed }, Op::Store { loc: l(0), val: e_reg(0), order: Relaxed }]),
        ],
        vec![Invariant::ForbidFinalRegs { name: "oota_11".into(), conds: vec![(t(0), r(0), 1), (t(1), r(0), 1)] }],
        false,
    );
    assert_clean(&lb_data, MemoryModel::ArmV8);

    // LB ctrl-dependent: forbidden even on ARMv8.
    let lb_ctrl = make_prog(
        "litmus_lb_ctrl",
        &[("x", 0), ("y", 0)],
        vec![
            ("t0", vec![Op::Load { dst: r(0), loc: l(0), order: Relaxed }, Op::If { cond: e_eq(e_reg(0), e_const(1)), then_ops: vec![Op::Store { loc: l(1), val: e_const(1), order: Relaxed }], else_ops: vec![] }]),
            ("t1", vec![Op::Load { dst: r(0), loc: l(1), order: Relaxed }, Op::If { cond: e_eq(e_reg(0), e_const(1)), then_ops: vec![Op::Store { loc: l(0), val: e_const(1), order: Relaxed }], else_ops: vec![] }]),
        ],
        vec![Invariant::ForbidFinalRegs { name: "ctrl_11".into(), conds: vec![(t(0), r(0), 1), (t(1), r(0), 1)] }],
        false,
    );
    assert_clean(&lb_ctrl, MemoryModel::ArmV8);

    // IRIW: Release/Acquire allows non-multi-copy-atomic read orders on RC11/ARMv8; SeqCst forbids.
    let iriw = |s_ord: MemoryOrder, l_ord: MemoryOrder| {
        make_prog(
            "litmus_iriw",
            &[("x", 0), ("y", 0)],
            vec![
                ("w1", vec![Op::Store { loc: l(0), val: e_const(1), order: s_ord }]),
                ("w2", vec![Op::Store { loc: l(1), val: e_const(1), order: s_ord }]),
                ("r1", vec![Op::Load { dst: r(0), loc: l(0), order: l_ord }, Op::Load { dst: r(1), loc: l(1), order: l_ord }]),
                ("r2", vec![Op::Load { dst: r(0), loc: l(1), order: l_ord }, Op::Load { dst: r(1), loc: l(0), order: l_ord }]),
            ],
            vec![Invariant::ForbidFinalRegs {
                name: "iriw_1010".into(),
                conds: vec![(t(2), r(0), 1), (t(2), r(1), 0), (t(3), r(0), 1), (t(3), r(1), 0)],
            }],
            false,
        )
    };
    for m in [MemoryModel::Sc, MemoryModel::Tso, MemoryModel::Pso] {
        assert_clean(&iriw(Release, Acquire), m);
    }
    assert_caught_and_replayable(&iriw(Release, Acquire), MemoryModel::Rc11);
    assert_caught_and_replayable(&iriw(Release, Acquire), MemoryModel::ArmV8);
    assert_clean(&iriw(SeqCst, SeqCst), MemoryModel::Rc11);
    assert_clean(&iriw(SeqCst, SeqCst), MemoryModel::ArmV8);

    // CoRR: forbidden under all five models.
    let corr = make_prog(
        "litmus_corr",
        &[("x", 0)],
        vec![
            ("w1", vec![Op::Store { loc: l(0), val: e_const(1), order: Relaxed }]),
            ("w2", vec![Op::Store { loc: l(0), val: e_const(2), order: Relaxed }]),
            ("r0", vec![Op::Load { dst: r(0), loc: l(0), order: Relaxed }, Op::Load { dst: r(1), loc: l(0), order: Relaxed }]),
            ("r1", vec![Op::Load { dst: r(0), loc: l(0), order: Relaxed }, Op::Load { dst: r(1), loc: l(0), order: Relaxed }]),
        ],
        vec![Invariant::ForbidFinalRegs {
            name: "corr_cycle".into(),
            conds: vec![(t(2), r(0), 1), (t(2), r(1), 2), (t(3), r(0), 2), (t(3), r(1), 1)],
        }],
        false,
    );
    for m in [MemoryModel::Sc, MemoryModel::Tso, MemoryModel::Pso, MemoryModel::Rc11, MemoryModel::ArmV8] {
        assert_clean(&corr, m);
    }

    // Release Sequence (C++20 P0982): RMW preserves release head, plain Relaxed Store breaks it.
    let rs = |use_rmw: bool| {
        let mid_op = if use_rmw {
            Op::Rmw { dst: r(0), loc: l(1), kind: RmwKind::FetchAdd, arg: e_const(1), order: Relaxed }
        } else {
            Op::Store { loc: l(1), val: e_const(2), order: Relaxed }
        };
        make_prog(
            "litmus_rs",
            &[("data", 0), ("flag", 0)],
            vec![
                ("pub", vec![Op::PlainStore { loc: l(0), val: e_const(88) }, Op::Store { loc: l(1), val: e_const(1), order: Release }]),
                ("mid", vec![mid_op]),
                (
                    "con",
                    vec![
                        Op::Load { dst: r(0), loc: l(1), order: Acquire },
                        Op::If {
                            cond: e_eq(e_reg(0), e_const(2)),
                            then_ops: vec![
                                Op::PlainLoad { dst: r(1), loc: l(0) },
                                Op::Assert { cond: e_eq(e_reg(1), e_const(88)), label: "rs_data".into() },
                            ],
                            else_ops: vec![],
                        },
                    ],
                ),
            ],
            vec![],
            true,
        )
    };
    assert_clean(&rs(true), MemoryModel::Rc11);
    assert_caught_and_replayable(&rs(false), MemoryModel::Rc11);
}

#[test]
fn ordering_matrix_validation_and_tampered_trace_rejection() {
    // Verify exact 5x5 CAS ordering matrix matches C11 and L13 SlimeMemOrder.
    let all = [Relaxed, Acquire, Release, AcqRel, SeqCst];
    for (idx, &ord) in all.iter().enumerate() {
        assert_eq!(ord.code(), idx as u32);
        assert_eq!(MemoryOrder::from_code(idx as u32), Some(ord));
    }
    assert_eq!(MemoryOrder::from_code(5), None);
    for &succ in &all {
        for &fail in &all {
            let expected = match (succ, fail) {
                (_, Release | AcqRel) => Err(OrderingError::InvalidCasFailure { success: succ, failure: fail }),
                (Relaxed, Relaxed)
                | (Release, Relaxed)
                | (Acquire, Relaxed | Acquire)
                | (AcqRel, Relaxed | Acquire)
                | (SeqCst, Relaxed | Acquire | SeqCst) => Ok(()),
                _ => Err(OrderingError::CasFailureStrongerThanSuccess { success: succ, failure: fail }),
            };
            assert_eq!(MemoryOrder::validate_cas(succ, fail), expected, "cas ({succ:?}, {fail:?})");
        }
    }

    // Invalid ordering in a Program is rejected explicitly.
    let bad = make_prog(
        "bad_order",
        &[("x", 0)],
        vec![("t0", vec![Op::Load { dst: r(0), loc: l(0), order: Release }])],
        vec![],
        false,
    );
    assert!(check_program(&bad, MemoryModel::Rc11, CheckLimits::default()).is_err());

    // Tampered replay trace is rejected.
    let broken_mp = mp_publish(Relaxed, Relaxed);
    let mut trace = assert_caught_and_replayable(&broken_mp, MemoryModel::Rc11);
    trace.model = MemoryModel::Sc;
    assert!(replay_trace(&broken_mp, &trace).is_err());

    // Tampered violation kind is rejected.
    let mut trace2 = assert_caught_and_replayable(&broken_mp, MemoryModel::Rc11);
    trace2.violation = ViolationKind::InvariantViolated { name: "fake".into() };
    assert!(replay_trace(&broken_mp, &trace2).is_err());

    // Round-2 tamper checks: final_regs, load/store/plain-load/init forged fields.
    let base_trace = assert_caught_and_replayable(&broken_mp, MemoryModel::Rc11);
    let mut emptied = base_trace.clone();
    for tregs in &mut emptied.final_regs {
        tregs.clear();
    }
    assert!(replay_trace(&broken_mp, &emptied).is_err());

    let mut duped = base_trace.clone();
    if let Some(first) = duped.final_regs.get_mut(1).and_then(|v| v.first().copied()) {
        duped.final_regs[1].push(first);
    }
    assert!(replay_trace(&broken_mp, &duped).is_err());

    let mut forged_load_deps = base_trace.clone();
    if let Some(ev) = forged_load_deps.events.iter_mut().find(|e| e.kind == slime_replay::weakmem::EventKind::Load) {
        ev.data_deps.push(0);
    }
    assert!(replay_trace(&broken_mp, &forged_load_deps).is_err());

    let mut forged_plain_ord = base_trace.clone();
    if let Some(ev) = forged_plain_ord.events.iter_mut().find(|e| e.kind == slime_replay::weakmem::EventKind::Load && e.is_plain) {
        ev.order = SeqCst;
    }
    assert!(replay_trace(&broken_mp, &forged_plain_ord).is_err());

    let mut forged_store_rv = base_trace.clone();
    if let Some(ev) = forged_store_rv.events.iter_mut().find(|e| e.kind == slime_replay::weakmem::EventKind::Store) {
        ev.read_val = Some(1);
    }
    assert!(replay_trace(&broken_mp, &forged_store_rv).is_err());

    let mut forged_load_wv = base_trace.clone();
    if let Some(ev) = forged_load_wv.events.iter_mut().find(|e| e.kind == slime_replay::weakmem::EventKind::Load) {
        ev.write_val = Some(1);
    }
    assert!(replay_trace(&broken_mp, &forged_load_wv).is_err());

    let mut forged_init = base_trace.clone();
    forged_init.events[0].data_deps.push(0);
    assert!(replay_trace(&broken_mp, &forged_init).is_err());

    // Verify `std/atomic` uses exact same ordering codes `0..=4`.
    let std_atomic_src = std::fs::read_to_string(
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("std/atomic/src/lib.slime"),
    )
    .expect("read std/atomic/src/lib.slime");
    for (name, code) in [
        ("Relaxed", 0),
        ("Acquire", 1),
        ("Release", 2),
        ("AcqRel", 3),
        ("SeqCst", 4),
    ] {
        assert!(
            std_atomic_src.contains(&format!(".{name} => {code}u32")),
            "std/atomic mismatch for {name} => {code}u32"
        );
    }

    // Limit truncation reports honestly.
    let report = check_program(
        &dekker_lock(SeqCst, SeqCst),
        MemoryModel::Rc11,
        CheckLimits {
            max_executions: 1,
            ..CheckLimits::default()
        },
    )
    .expect("validate dekker");
    assert!(report.truncated);
    assert!(matches!(report.outcome, SearchOutcome::Truncated(_)));
}

#[test]
fn additional_axiomatic_edge_cases_fences_cas_failure_and_2plus2w() {
    // 2+2W: forbidden on SC/TSO, allowed on PSO/RC11/ARMv8.
    let two_plus_two_w = make_prog(
        "litmus_2plus2w",
        &[("x", 0), ("y", 0)],
        vec![
            ("t0", vec![Op::Store { loc: l(0), val: e_const(1), order: Relaxed }, Op::Store { loc: l(1), val: e_const(2), order: Relaxed }]),
            ("t1", vec![Op::Store { loc: l(1), val: e_const(1), order: Relaxed }, Op::Store { loc: l(0), val: e_const(2), order: Relaxed }]),
        ],
        vec![Invariant::ForbidFinalState {
            name: "2plus2w_11".into(),
            regs: vec![],
            mem: vec![(l(0), 1), (l(1), 1)],
        }],
        false,
    );
    assert_clean(&two_plus_two_w, MemoryModel::Sc);
    assert_clean(&two_plus_two_w, MemoryModel::Tso);
    assert_caught_and_replayable(&two_plus_two_w, MemoryModel::Pso);
    assert_caught_and_replayable(&two_plus_two_w, MemoryModel::Rc11);
    assert_caught_and_replayable(&two_plus_two_w, MemoryModel::ArmV8);

    // MP + Fence(Release) + Fence(Acquire): forbidden on all 5 models (zero data races too).
    let mp_fenced = make_prog(
        "litmus_mp_fenced",
        &[("data", 0), ("flag", 0)],
        vec![
            (
                "prod",
                vec![
                    Op::PlainStore { loc: l(0), val: e_const(42) },
                    Op::Fence { order: Release },
                    Op::Store { loc: l(1), val: e_const(1), order: Relaxed },
                ],
            ),
            (
                "cons",
                vec![
                    Op::Load { dst: r(0), loc: l(1), order: Relaxed },
                    Op::Assume { cond: e_eq(e_reg(0), e_const(1)) },
                    Op::Fence { order: Acquire },
                    Op::PlainLoad { dst: r(1), loc: l(0) },
                    Op::Assert { cond: e_eq(e_reg(1), e_const(42)), label: "mp_fenced".into() },
                ],
            ),
        ],
        vec![],
        true,
    );
    for m in [MemoryModel::Sc, MemoryModel::Tso, MemoryModel::Pso, MemoryModel::Rc11, MemoryModel::ArmV8] {
        assert_clean(&mp_fenced, m);
    }

    // CAS(SeqCst, Relaxed) failure ordering is NOT SeqCst under RC11:
    // T0 writes x=1(SC), then CAS(y, 0->1, SC, Relaxed) fails if y==1, then reads y...
    // Simpler: SB where T0 does Store(x,1,SC) then failed CAS(y,9->9,SC,Relaxed) reading 0;
    // T1 does Store(y,1,SC) then Load(x,SC) reading 0.
    // Under RC11, T0's failed CAS has effective order Relaxed so it is NOT in psc!
    let cas_fail_sb = |fail_ord: MemoryOrder| {
        make_prog(
            "litmus_cas_fail_sb",
            &[("x", 0), ("y", 0)],
            vec![
                (
                    "t0",
                    vec![
                        Op::Store { loc: l(0), val: e_const(1), order: SeqCst },
                        Op::Cas {
                            dst_prev: r(0),
                            dst_ok: r(1),
                            loc: l(1),
                            expected: e_const(9),
                            desired: e_const(9),
                            success: SeqCst,
                            failure: fail_ord,
                        },
                    ],
                ),
                (
                    "t1",
                    vec![
                        Op::Store { loc: l(1), val: e_const(1), order: SeqCst },
                        Op::Load { dst: r(0), loc: l(0), order: SeqCst },
                    ],
                ),
            ],
            vec![Invariant::ForbidFinalRegs {
                name: "cas_fail_00".into(),
                conds: vec![(t(0), r(0), 0), (t(1), r(0), 0)],
            }],
            false,
        )
    };
    assert_clean(&cas_fail_sb(SeqCst), MemoryModel::Rc11);
    assert_caught_and_replayable(&cas_fail_sb(Relaxed), MemoryModel::Rc11);

    // Concurrent PlainLoads are NOT a data race; PlainStore + Relaxed Load IS a data race.
    let two_plain_reads = make_prog(
        "two_plain_reads",
        &[("x", 7)],
        vec![
            ("r0", vec![Op::PlainLoad { dst: r(0), loc: l(0) }]),
            ("r1", vec![Op::PlainLoad { dst: r(0), loc: l(0) }]),
        ],
        vec![],
        true,
    );
    assert_clean(&two_plain_reads, MemoryModel::Rc11);

    let plain_write_rlx_read = make_prog(
        "plain_write_rlx_read",
        &[("x", 0)],
        vec![
            ("w", vec![Op::PlainStore { loc: l(0), val: e_const(5) }]),
            ("r", vec![Op::Load { dst: r(0), loc: l(0), order: Relaxed }]),
        ],
        vec![],
        true,
    );
    let race_trace = assert_caught_and_replayable(&plain_write_rlx_read, MemoryModel::Rc11);
    assert!(matches!(race_trace.violation, ViolationKind::DataRace { .. }));
}
