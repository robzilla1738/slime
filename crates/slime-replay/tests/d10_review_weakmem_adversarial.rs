//! Independent blind adversarial review tests for D10 (`slime_replay::weakmem`).
//! Designed against `docs/v0.1.0/work/D10.md`, C11/RC11/TSO/PSO/ARMv8 axioms,
//! and replay-trace integrity before inspecting the author's test suites.

use slime_replay::weakmem::{
    check_program, replay_trace, Binding, CheckLimits, EventKind, Expr, Invariant, LocId,
    MemoryModel, MemoryOrder, Op, OrderingError, Program, RegId, ReplayTrace, RmwKind,
    SearchOutcome, ThreadId, ThreadProgram, ViolationKind, WeakMemError, INIT_TID, MAX_REGS,
};

const ALL_MODELS: [MemoryModel; 5] = [
    MemoryModel::Sc,
    MemoryModel::Tso,
    MemoryModel::Pso,
    MemoryModel::Rc11,
    MemoryModel::ArmV8,
];

fn loc(id: u16) -> LocId {
    LocId(id)
}
fn reg(id: u16) -> RegId {
    RegId(id)
}
fn tid(id: u16) -> ThreadId {
    ThreadId(id)
}
fn c(v: u64) -> Expr {
    Expr::Const(v)
}
fn r(id: u16) -> Expr {
    Expr::Reg(reg(id))
}
fn eq(a: Expr, b: Expr) -> Expr {
    Expr::Eq(Box::new(a), Box::new(b))
}
fn add(a: Expr, b: Expr) -> Expr {
    Expr::Add(Box::new(a), Box::new(b))
}

fn prog(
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
            .map(|(i, &(_, v))| (loc(i as u16), v))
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

fn assert_clean(program: &Program, model: MemoryModel) {
    let report = check_program(program, model, CheckLimits::default())
        .unwrap_or_else(|e| panic!("{} on {}: unexpected error {e}", program.name, model.name()));
    assert!(
        !report.truncated,
        "{} on {}: unexpectedly truncated ({:?})",
        program.name,
        model.name(),
        report.outcome
    );
    assert_eq!(
        report.outcome,
        SearchOutcome::Clean,
        "{} on {}: expected Clean, got {:?}",
        program.name,
        model.name(),
        report.outcome
    );
    assert!(report.consistent_executions > 0);
}

fn assert_violated_and_replays(program: &Program, model: MemoryModel) -> ReplayTrace {
    let report = check_program(program, model, CheckLimits::default())
        .unwrap_or_else(|e| panic!("{} on {}: unexpected error {e}", program.name, model.name()));
    let trace = match report.outcome {
        SearchOutcome::Violation(trace) => *trace,
        other => panic!(
            "{} on {}: expected Violation, got {other:?} (consistent={})",
            program.name,
            model.name(),
            report.consistent_executions
        ),
    };
    let json = trace.encode_json();
    let decoded = ReplayTrace::decode_json(&json)
        .unwrap_or_else(|e| panic!("{} on {}: trace JSON decode failed: {e}", program.name, model.name()));
    assert_eq!(decoded, trace);
    let replayed = replay_trace(program, &decoded)
        .unwrap_or_else(|e| panic!("{} on {}: trace replay failed: {e}", program.name, model.name()));
    assert_eq!(replayed, trace.violation);
    trace
}

#[test]
fn blind_data_race_detected_sc_tso_pso_rc11_armv8() {
    // Plain write vs plain read with zero synchronization.
    let ww_wr = prog(
        "unsync_plain_wr",
        &[("x", 0)],
        vec![
            ("writer", vec![Op::PlainStore { loc: loc(0), val: c(42) }]),
            ("reader", vec![Op::PlainLoad { dst: reg(0), loc: loc(0) }]),
        ],
        vec![],
        true,
    );
    // Plain write vs plain write with zero synchronization.
    let ww_race = prog(
        "unsync_plain_ww",
        &[("x", 0)],
        vec![
            ("w1", vec![Op::PlainStore { loc: loc(0), val: c(1) }]),
            ("w2", vec![Op::PlainStore { loc: loc(0), val: c(2) }]),
        ],
        vec![],
        true,
    );
    let mut missed = Vec::new();
    for model in ALL_MODELS {
        let r1 = check_program(&ww_wr, model, CheckLimits::default()).expect("check ww_wr");
        if !matches!(r1.outcome, SearchOutcome::Violation(ref t) if matches!(t.violation, ViolationKind::DataRace { .. })) {
            missed.push(format!("W/R on {}: {:?}", model.name(), r1.outcome));
        }
        let r2 = check_program(&ww_race, model, CheckLimits::default()).expect("check ww_race");
        if !matches!(r2.outcome, SearchOutcome::Violation(ref t) if matches!(t.violation, ViolationKind::DataRace { .. })) {
            missed.push(format!("W/W on {}: {:?}", model.name(), r2.outcome));
        }
    }
    assert!(missed.is_empty(), "missed data races: {missed:?}");

    // Properly synchronized plain W/R must stay Clean on all 5 models.
    let synced = prog(
        "synced_plain_mp",
        &[("data", 0), ("flag", 0)],
        vec![
            (
                "prod",
                vec![
                    Op::PlainStore { loc: loc(0), val: c(42) },
                    Op::Store { loc: loc(1), val: c(1), order: MemoryOrder::Release },
                ],
            ),
            (
                "cons",
                vec![
                    Op::Load { dst: reg(0), loc: loc(1), order: MemoryOrder::Acquire },
                    Op::If {
                        cond: eq(r(0), c(1)),
                        then_ops: vec![
                            Op::PlainLoad { dst: reg(1), loc: loc(0) },
                            Op::Assert { cond: eq(r(1), c(42)), label: "data_visible".into() },
                        ],
                        else_ops: vec![],
                    },
                ],
            ),
        ],
        vec![],
        true,
    );
    for model in ALL_MODELS {
        assert_clean(&synced, model);
    }
}

#[test]
fn blind_litmus_matrix_sb_mp_lb_iriw_wrc_r_22w_coherence() {
    let mk_sb = |so: MemoryOrder, lo: MemoryOrder| {
        prog(
            "sb",
            &[("x", 0), ("y", 0)],
            vec![
                (
                    "t0",
                    vec![
                        Op::Store { loc: loc(0), val: c(1), order: so },
                        Op::Load { dst: reg(0), loc: loc(1), order: lo },
                    ],
                ),
                (
                    "t1",
                    vec![
                        Op::Store { loc: loc(1), val: c(1), order: so },
                        Op::Load { dst: reg(0), loc: loc(0), order: lo },
                    ],
                ),
            ],
            vec![Invariant::ForbidFinalRegs {
                name: "no_0_0".into(),
                conds: vec![(tid(0), reg(0), 0), (tid(1), reg(0), 0)],
            }],
            false,
        )
    };
    let sb_rlx = mk_sb(MemoryOrder::Relaxed, MemoryOrder::Relaxed);
    assert_clean(&sb_rlx, MemoryModel::Sc);
    for m in [MemoryModel::Tso, MemoryModel::Pso, MemoryModel::Rc11, MemoryModel::ArmV8] {
        assert_violated_and_replays(&sb_rlx, m);
    }
    let sb_rel_acq = mk_sb(MemoryOrder::Release, MemoryOrder::Acquire);
    assert_clean(&sb_rel_acq, MemoryModel::Sc);
    for m in [MemoryModel::Tso, MemoryModel::Pso, MemoryModel::Rc11, MemoryModel::ArmV8] {
        assert_violated_and_replays(&sb_rel_acq, m);
    }
    let sb_sc = mk_sb(MemoryOrder::SeqCst, MemoryOrder::SeqCst);
    for m in ALL_MODELS {
        assert_clean(&sb_sc, m);
    }

    // SB with AcqRel fences must NOT prevent (0,0) on weak models.
    let sb_acqrel_fence = prog(
        "sb_acqrel_fence",
        &[("x", 0), ("y", 0)],
        vec![
            (
                "t0",
                vec![
                    Op::Store { loc: loc(0), val: c(1), order: MemoryOrder::Relaxed },
                    Op::Fence { order: MemoryOrder::AcqRel },
                    Op::Load { dst: reg(0), loc: loc(1), order: MemoryOrder::Relaxed },
                ],
            ),
            (
                "t1",
                vec![
                    Op::Store { loc: loc(1), val: c(1), order: MemoryOrder::Relaxed },
                    Op::Fence { order: MemoryOrder::AcqRel },
                    Op::Load { dst: reg(0), loc: loc(0), order: MemoryOrder::Relaxed },
                ],
            ),
        ],
        vec![Invariant::ForbidFinalRegs {
            name: "no_0_0".into(),
            conds: vec![(tid(0), reg(0), 0), (tid(1), reg(0), 0)],
        }],
        false,
    );
    assert_clean(&sb_acqrel_fence, MemoryModel::Sc);
    for m in [MemoryModel::Tso, MemoryModel::Pso, MemoryModel::Rc11, MemoryModel::ArmV8] {
        assert_violated_and_replays(&sb_acqrel_fence, m);
    }

    // Mixed SB: SeqCst atomics on T0 vs Relaxed + Fence(SeqCst) on T1.
    let sb_mixed_sc = prog(
        "sb_mixed_sc",
        &[("x", 0), ("y", 0)],
        vec![
            (
                "t0",
                vec![
                    Op::Store { loc: loc(0), val: c(1), order: MemoryOrder::SeqCst },
                    Op::Load { dst: reg(0), loc: loc(1), order: MemoryOrder::SeqCst },
                ],
            ),
            (
                "t1",
                vec![
                    Op::Store { loc: loc(1), val: c(1), order: MemoryOrder::Relaxed },
                    Op::Fence { order: MemoryOrder::SeqCst },
                    Op::Load { dst: reg(0), loc: loc(0), order: MemoryOrder::Relaxed },
                ],
            ),
        ],
        vec![Invariant::ForbidFinalRegs {
            name: "no_0_0".into(),
            conds: vec![(tid(0), reg(0), 0), (tid(1), reg(0), 0)],
        }],
        false,
    );
    for m in ALL_MODELS {
        assert_clean(&sb_mixed_sc, m);
    }

    // MP one-sided barriers (Rel/Rlx and Rlx/Acq) must fail on PSO, RC11, ARMv8.
    let mk_mp = |so: MemoryOrder, lo: MemoryOrder| {
        prog(
            "mp",
            &[("d", 0), ("f", 0)],
            vec![
                (
                    "t0",
                    vec![
                        Op::Store { loc: loc(0), val: c(42), order: MemoryOrder::Relaxed },
                        Op::Store { loc: loc(1), val: c(1), order: so },
                    ],
                ),
                (
                    "t1",
                    vec![
                        Op::Load { dst: reg(0), loc: loc(1), order: lo },
                        Op::Load { dst: reg(1), loc: loc(0), order: MemoryOrder::Relaxed },
                    ],
                ),
            ],
            vec![Invariant::ForbidFinalRegs {
                name: "no_stale_data".into(),
                conds: vec![(tid(1), reg(0), 1), (tid(1), reg(1), 0)],
            }],
            false,
        )
    };
    for mp in [
        mk_mp(MemoryOrder::Release, MemoryOrder::Relaxed),
        mk_mp(MemoryOrder::Relaxed, MemoryOrder::Acquire),
    ] {
        assert_clean(&mp, MemoryModel::Sc);
        assert_clean(&mp, MemoryModel::Tso);
        assert_violated_and_replays(&mp, MemoryModel::Rc11);
        assert_violated_and_replays(&mp, MemoryModel::ArmV8);
    }
    for m in ALL_MODELS {
        assert_clean(&mk_mp(MemoryOrder::Release, MemoryOrder::Acquire), m);
    }

    // MP with fences placed on the wrong side must fail.
    let mp_wrong_fence = prog(
        "mp_wrong_fence",
        &[("d", 0), ("f", 0)],
        vec![
            (
                "t0",
                vec![
                    Op::PlainStore { loc: loc(0), val: c(42) },
                    Op::Store { loc: loc(1), val: c(1), order: MemoryOrder::Relaxed },
                    Op::Fence { order: MemoryOrder::Release },
                ],
            ),
            (
                "t1",
                vec![
                    Op::Fence { order: MemoryOrder::Acquire },
                    Op::Load { dst: reg(0), loc: loc(1), order: MemoryOrder::Relaxed },
                    Op::If {
                        cond: eq(r(0), c(1)),
                        then_ops: vec![Op::PlainLoad { dst: reg(1), loc: loc(0) }],
                        else_ops: vec![],
                    },
                ],
            ),
        ],
        vec![],
        true,
    );
    assert_violated_and_replays(&mp_wrong_fence, MemoryModel::Rc11);
    assert_violated_and_replays(&mp_wrong_fence, MemoryModel::ArmV8);

    // WRC (write-to-read causality):
    // When t1.y=Release and t2.y=Acquire form sw(t1, t2), `hb; eco` (fr; rf) forbids (1, 1, 0)
    // even when t1 reads x Relaxed. Breaking sw(t1, t2) (t2.y=Relaxed) allows (1, 1, 0) on RC11/ARMv8.
    let mk_wrc = |mid_load: MemoryOrder, t2_y_load: MemoryOrder| {
        prog(
            "wrc",
            &[("x", 0), ("y", 0)],
            vec![
                ("t0", vec![Op::Store { loc: loc(0), val: c(1), order: MemoryOrder::Release }]),
                (
                    "t1",
                    vec![
                        Op::Load { dst: reg(0), loc: loc(0), order: mid_load },
                        Op::If {
                            cond: eq(r(0), c(1)),
                            then_ops: vec![Op::Store { loc: loc(1), val: c(1), order: MemoryOrder::Release }],
                            else_ops: vec![],
                        },
                    ],
                ),
                (
                    "t2",
                    vec![
                        Op::Load { dst: reg(0), loc: loc(1), order: t2_y_load },
                        Op::Load { dst: reg(1), loc: loc(0), order: MemoryOrder::Acquire },
                    ],
                ),
            ],
            vec![Invariant::ForbidFinalRegs {
                name: "no_non_cumulative".into(),
                conds: vec![(tid(1), reg(0), 1), (tid(2), reg(0), 1), (tid(2), reg(1), 0)],
            }],
            false,
        )
    };
    for m in ALL_MODELS {
        assert_clean(&mk_wrc(MemoryOrder::Acquire, MemoryOrder::Acquire), m);
    }
    assert_clean(&mk_wrc(MemoryOrder::Relaxed, MemoryOrder::Acquire), MemoryModel::Rc11);
    assert_clean(&mk_wrc(MemoryOrder::Relaxed, MemoryOrder::Acquire), MemoryModel::ArmV8);
    let wrc_broken = mk_wrc(MemoryOrder::Relaxed, MemoryOrder::Relaxed);
    assert_clean(&wrc_broken, MemoryModel::Sc);
    assert_clean(&wrc_broken, MemoryModel::Tso);
    assert_violated_and_replays(&wrc_broken, MemoryModel::Rc11);
    assert_violated_and_replays(&wrc_broken, MemoryModel::ArmV8);

    // IRIW with fenced SeqCst on readers must hold on all 5 models.
    let iriw_fenced = prog(
        "iriw_fenced_sc",
        &[("x", 0), ("y", 0)],
        vec![
            ("t0", vec![Op::Store { loc: loc(0), val: c(1), order: MemoryOrder::Relaxed }]),
            ("t1", vec![Op::Store { loc: loc(1), val: c(1), order: MemoryOrder::Relaxed }]),
            (
                "t2",
                vec![
                    Op::Load { dst: reg(0), loc: loc(0), order: MemoryOrder::Relaxed },
                    Op::Fence { order: MemoryOrder::SeqCst },
                    Op::Load { dst: reg(1), loc: loc(1), order: MemoryOrder::Relaxed },
                ],
            ),
            (
                "t3",
                vec![
                    Op::Load { dst: reg(0), loc: loc(1), order: MemoryOrder::Relaxed },
                    Op::Fence { order: MemoryOrder::SeqCst },
                    Op::Load { dst: reg(1), loc: loc(0), order: MemoryOrder::Relaxed },
                ],
            ),
        ],
        vec![Invariant::ForbidFinalRegs {
            name: "no_iriw".into(),
            conds: vec![
                (tid(2), reg(0), 1),
                (tid(2), reg(1), 0),
                (tid(3), reg(0), 1),
                (tid(3), reg(1), 0),
            ],
        }],
        false,
    );
    for m in ALL_MODELS {
        assert_clean(&iriw_fenced, m);
    }

    // R litmus: x=1; y=1 || y=2; r=x, forbidding (y==2, r==0).
    let mk_r = |ord: MemoryOrder| {
        prog(
            "r_litmus",
            &[("x", 0), ("y", 0)],
            vec![
                (
                    "t0",
                    vec![
                        Op::Store { loc: loc(0), val: c(1), order: ord },
                        Op::Store { loc: loc(1), val: c(1), order: ord },
                    ],
                ),
                (
                    "t1",
                    vec![
                        Op::Store { loc: loc(1), val: c(2), order: ord },
                        Op::Load { dst: reg(0), loc: loc(0), order: ord },
                    ],
                ),
            ],
            vec![Invariant::ForbidFinalState {
                name: "no_y2_r0".into(),
                regs: vec![(tid(1), reg(0), 0)],
                mem: vec![(loc(1), 2)],
            }],
            false,
        )
    };
    assert_clean(&mk_r(MemoryOrder::Relaxed), MemoryModel::Sc);
    for m in [MemoryModel::Tso, MemoryModel::Pso, MemoryModel::Rc11, MemoryModel::ArmV8] {
        assert_violated_and_replays(&mk_r(MemoryOrder::Relaxed), m);
    }
    for m in ALL_MODELS {
        assert_clean(&mk_r(MemoryOrder::SeqCst), m);
    }

    // CoWR (read own write): x=1; r1=x || x=2 must never yield r1==0.
    let cowr = prog(
        "cowr",
        &[("x", 0)],
        vec![
            (
                "t0",
                vec![
                    Op::Store { loc: loc(0), val: c(1), order: MemoryOrder::Relaxed },
                    Op::Load { dst: reg(0), loc: loc(0), order: MemoryOrder::Relaxed },
                ],
            ),
            ("t1", vec![Op::Store { loc: loc(0), val: c(2), order: MemoryOrder::Relaxed }]),
        ],
        vec![Invariant::ForbidFinalRegs {
            name: "no_init_after_own_write".into(),
            conds: vec![(tid(0), reg(0), 0)],
        }],
        false,
    );
    for m in ALL_MODELS {
        assert_clean(&cowr, m);
    }

    // RMW atomicity: two FetchAdd(1) on Relaxed + wrapping u64::MAX + 1.
    let faa_atom = prog(
        "faa_atomicity_wrap",
        &[("x", u64::MAX)],
        vec![
            (
                "t0",
                vec![Op::Rmw {
                    dst: reg(0),
                    loc: loc(0),
                    kind: RmwKind::FetchAdd,
                    arg: c(1),
                    order: MemoryOrder::Relaxed,
                }],
            ),
            (
                "t1",
                vec![Op::Rmw {
                    dst: reg(0),
                    loc: loc(0),
                    kind: RmwKind::FetchAdd,
                    arg: c(1),
                    order: MemoryOrder::Relaxed,
                }],
            ),
        ],
        vec![Invariant::RequireFinalExpr {
            name: "exact_wrap_to_one".into(),
            bindings: vec![(reg(0), Binding::FinalMem(loc(0)))],
            cond: eq(r(0), c(1)),
        }],
        false,
    );
    for m in ALL_MODELS {
        assert_clean(&faa_atom, m);
    }

    // Two concurrent CAS(0 -> 1): both succeeding must be impossible on all models.
    let two_cas = prog(
        "two_cas_mutual_exclusion",
        &[("x", 0)],
        vec![
            (
                "t0",
                vec![Op::Cas {
                    dst_prev: reg(0),
                    dst_ok: reg(1),
                    loc: loc(0),
                    expected: c(0),
                    desired: c(1),
                    success: MemoryOrder::Relaxed,
                    failure: MemoryOrder::Relaxed,
                }],
            ),
            (
                "t1",
                vec![Op::Cas {
                    dst_prev: reg(0),
                    dst_ok: reg(1),
                    loc: loc(0),
                    expected: c(0),
                    desired: c(1),
                    success: MemoryOrder::Relaxed,
                    failure: MemoryOrder::Relaxed,
                }],
            ),
        ],
        vec![Invariant::ForbidFinalRegs {
            name: "at_most_one_winner".into(),
            conds: vec![(tid(0), reg(1), 1), (tid(1), reg(1), 1)],
        }],
        false,
    );
    for m in ALL_MODELS {
        assert_clean(&two_cas, m);
    }
}

#[test]
fn blind_release_sequence_cpp20_and_oota_with_external_writer() {
    // C++20 P0982R1: same-thread Relaxed store after Release store breaks release sequence.
    let same_thread_break = prog(
        "rs_same_thread_plain_store_break",
        &[("d", 0), ("f", 0)],
        vec![
            (
                "t0",
                vec![
                    Op::PlainStore { loc: loc(0), val: c(42) },
                    Op::Store { loc: loc(1), val: c(1), order: MemoryOrder::Release },
                    Op::Store { loc: loc(1), val: c(2), order: MemoryOrder::Relaxed },
                ],
            ),
            (
                "t1",
                vec![
                    Op::Load { dst: reg(0), loc: loc(1), order: MemoryOrder::Acquire },
                    Op::If {
                        cond: eq(r(0), c(2)),
                        then_ops: vec![Op::PlainLoad { dst: reg(1), loc: loc(0) }],
                        else_ops: vec![],
                    },
                ],
            ),
        ],
        vec![],
        true,
    );
    // Note: in T0, d=42 -> f.rel=1 -> f.rlx=2, wait: `f.rlx=2` is NOT in release sequence in RC11/C++20,
    // so T1 reading `2` does NOT synchronize with `f.rel=1` and must report DataRace.
    assert_violated_and_replays(&same_thread_break, MemoryModel::Rc11);
    assert_violated_and_replays(&same_thread_break, MemoryModel::ArmV8);

    // Release fence + RMW chain + Acquire fence preserves happens-before across 3 threads.
    let fenced_rs = prog(
        "rs_fenced_rmw_chain",
        &[("d", 0), ("f", 0)],
        vec![
            (
                "t0",
                vec![
                    Op::PlainStore { loc: loc(0), val: c(99) },
                    Op::Fence { order: MemoryOrder::Release },
                    Op::Store { loc: loc(1), val: c(1), order: MemoryOrder::Relaxed },
                ],
            ),
            (
                "t1",
                vec![Op::Rmw {
                    dst: reg(0),
                    loc: loc(1),
                    kind: RmwKind::FetchAdd,
                    arg: c(1),
                    order: MemoryOrder::Relaxed,
                }],
            ),
            (
                "t2",
                vec![
                    Op::Load { dst: reg(0), loc: loc(1), order: MemoryOrder::Relaxed },
                    Op::If {
                        cond: eq(r(0), c(2)),
                        then_ops: vec![
                            Op::Fence { order: MemoryOrder::Acquire },
                            Op::PlainLoad { dst: reg(1), loc: loc(0) },
                            Op::Assert { cond: eq(r(1), c(99)), label: "fenced_rs_visible".into() },
                        ],
                        else_ops: vec![],
                    },
                ],
            ),
        ],
        vec![],
        true,
    );
    assert_clean(&fenced_rs, MemoryModel::Rc11);
    assert_clean(&fenced_rs, MemoryModel::ArmV8);

    // ARMv8 LB+data with an external writer seeding 42: (r1=42, r2=42) is legal via T2->T0->T1
    // (NOT thin air), whereas without T2 it is forbidden.
    let mk_lb_data = |with_ext: bool| {
        let mut threads = vec![
            (
                "t0",
                vec![
                    Op::Load { dst: reg(0), loc: loc(0), order: MemoryOrder::Relaxed },
                    Op::Store { loc: loc(1), val: r(0), order: MemoryOrder::Relaxed },
                ],
            ),
            (
                "t1",
                vec![
                    Op::Load { dst: reg(0), loc: loc(1), order: MemoryOrder::Relaxed },
                    Op::Store { loc: loc(0), val: r(0), order: MemoryOrder::Relaxed },
                ],
            ),
        ];
        if with_ext {
            threads.push((
                "t2",
                vec![Op::Store { loc: loc(0), val: c(42), order: MemoryOrder::Relaxed }],
            ));
        }
        prog(
            "lb_data_ext",
            &[("x", 0), ("y", 0)],
            threads,
            vec![Invariant::ForbidFinalRegs {
                name: "both_42".into(),
                conds: vec![(tid(0), reg(0), 42), (tid(1), reg(0), 42)],
            }],
            false,
        )
    };
    assert_clean(&mk_lb_data(false), MemoryModel::ArmV8);
    assert_violated_and_replays(&mk_lb_data(true), MemoryModel::ArmV8);

    // Three-thread independent LB cycle on ARMv8.
    let lb3 = prog(
        "lb3_indep",
        &[("x", 0), ("y", 0), ("z", 0)],
        vec![
            (
                "t0",
                vec![
                    Op::Load { dst: reg(0), loc: loc(0), order: MemoryOrder::Relaxed },
                    Op::Store { loc: loc(1), val: c(1), order: MemoryOrder::Relaxed },
                ],
            ),
            (
                "t1",
                vec![
                    Op::Load { dst: reg(0), loc: loc(1), order: MemoryOrder::Relaxed },
                    Op::Store { loc: loc(2), val: c(1), order: MemoryOrder::Relaxed },
                ],
            ),
            (
                "t2",
                vec![
                    Op::Load { dst: reg(0), loc: loc(2), order: MemoryOrder::Relaxed },
                    Op::Store { loc: loc(0), val: c(1), order: MemoryOrder::Relaxed },
                ],
            ),
        ],
        vec![Invariant::ForbidFinalRegs {
            name: "no_all_ones".into(),
            conds: vec![(tid(0), reg(0), 1), (tid(1), reg(0), 1), (tid(2), reg(0), 1)],
        }],
        false,
    );
    assert_clean(&lb3, MemoryModel::Rc11);
    assert_violated_and_replays(&lb3, MemoryModel::ArmV8);

    // Syntactic fake data dependency `r0 - r0 + 1` forbids LB on ARMv8.
    let lb_fake_dep = prog(
        "lb_fake_data_dep",
        &[("x", 0), ("y", 0)],
        vec![
            (
                "t0",
                vec![
                    Op::Load { dst: reg(0), loc: loc(0), order: MemoryOrder::Relaxed },
                    Op::Store {
                        loc: loc(1),
                        val: add(Expr::Sub(Box::new(r(0)), Box::new(r(0))), c(1)),
                        order: MemoryOrder::Relaxed,
                    },
                ],
            ),
            (
                "t1",
                vec![
                    Op::Load { dst: reg(0), loc: loc(1), order: MemoryOrder::Relaxed },
                    Op::Store {
                        loc: loc(0),
                        val: add(Expr::Sub(Box::new(r(0)), Box::new(r(0))), c(1)),
                        order: MemoryOrder::Relaxed,
                    },
                ],
            ),
        ],
        vec![Invariant::ForbidFinalRegs {
            name: "no_1_1".into(),
            conds: vec![(tid(0), reg(0), 1), (tid(1), reg(0), 1)],
        }],
        false,
    );
    assert_clean(&lb_fake_dep, MemoryModel::ArmV8);
}

#[test]
fn blind_replay_tampering_validation_and_limits_honesty() {
    let sb = prog(
        "sb_tamper",
        &[("x", 0), ("y", 0)],
        vec![
            (
                "t0",
                vec![
                    Op::Store { loc: loc(0), val: c(1), order: MemoryOrder::Relaxed },
                    Op::Load { dst: reg(0), loc: loc(1), order: MemoryOrder::Relaxed },
                ],
            ),
            (
                "t1",
                vec![
                    Op::Store { loc: loc(1), val: c(1), order: MemoryOrder::Relaxed },
                    Op::Load { dst: reg(0), loc: loc(0), order: MemoryOrder::Relaxed },
                ],
            ),
        ],
        vec![Invariant::ForbidFinalRegs {
            name: "no_0_0".into(),
            conds: vec![(tid(0), reg(0), 0), (tid(1), reg(0), 0)],
        }],
        false,
    );

    // Determinism across repeated runs.
    let r1 = check_program(&sb, MemoryModel::Rc11, CheckLimits::default()).expect("check sb run 1");
    let r2 = check_program(&sb, MemoryModel::Rc11, CheckLimits::default()).expect("check sb run 2");
    assert_eq!(r1, r2);
    let trace = match r1.outcome {
        SearchOutcome::Violation(t) => *t,
        other => panic!("expected violation, got {other:?}"),
    };

    let mut accepted = Vec::new();

    // 1. Tampered final_regs emptied: must be rejected!
    let mut emptied_regs = trace.clone();
    emptied_regs.final_regs[0].clear();
    if replay_trace(&sb, &emptied_regs).is_ok() {
        accepted.push("emptied_final_regs");
    }

    // 2. Tampered final_regs duplicated entry: must be rejected!
    let mut dup_regs = trace.clone();
    if let Some(&first) = dup_regs.final_regs[0].first() {
        dup_regs.final_regs[0].push(first);
    }
    if replay_trace(&sb, &dup_regs).is_ok() {
        accepted.push("duplicated_final_regs");
    }

    // 3. Forged data_deps on a Load event: must be rejected!
    let mut forged_load_dep = trace.clone();
    if let Some(ev) = forged_load_dep.events.iter_mut().find(|e| e.kind == EventKind::Load) {
        ev.data_deps.push(0);
    }
    if replay_trace(&sb, &forged_load_dep).is_ok() {
        accepted.push("forged_load_data_deps");
    }

    // 4. Forged ordering on PlainLoad: must be rejected!
    let plain_mp = prog(
        "plain_load_order_tamper",
        &[("x", 0)],
        vec![
            ("w", vec![Op::PlainStore { loc: loc(0), val: c(1) }]),
            ("r", vec![Op::PlainLoad { dst: reg(0), loc: loc(0) }]),
        ],
        vec![],
        true,
    );
    let plain_trace = assert_violated_and_replays(&plain_mp, MemoryModel::Rc11);
    let mut forged_plain = plain_trace;
    if let Some(ev) = forged_plain.events.iter_mut().find(|e| e.is_plain && e.kind == EventKind::Load) {
        ev.order = MemoryOrder::SeqCst;
    }
    if replay_trace(&plain_mp, &forged_plain).is_ok() {
        accepted.push("forged_plain_load_seqcst_order");
    }

    // 5. Forged read_val on a Store / write_val on a Load: must be rejected!
    let mut forged_store_rval = trace.clone();
    if let Some(ev) = forged_store_rval.events.iter_mut().find(|e| e.kind == EventKind::Store) {
        ev.read_val = Some(999);
    }
    if replay_trace(&sb, &forged_store_rval).is_ok() {
        accepted.push("forged_store_read_val");
    }
    let mut forged_load_wval = trace.clone();
    if let Some(ev) = forged_load_wval.events.iter_mut().find(|e| e.kind == EventKind::Load) {
        ev.write_val = Some(999);
    }
    if replay_trace(&sb, &forged_load_wval).is_ok() {
        accepted.push("forged_load_write_val");
    }

    assert!(accepted.is_empty(), "replay_trace accepted tampered traces: {accepted:?}");

    // 5. Wrong model / cross-loc rf / bad JSON / trailing garbage / wrong version.
    let mut cross_loc_rf = trace.clone();
    if let Some(ev) = cross_loc_rf.events.iter_mut().find(|e| e.kind == EventKind::Load && e.loc == Some(loc(1))) {
        ev.rf_from = Some(0); // init write for loc(0)
    }
    assert!(replay_trace(&sb, &cross_loc_rf).is_err());

    let mut wrong_init = trace.clone();
    wrong_init.events[0].tid = tid(0);
    assert!(replay_trace(&sb, &wrong_init).is_err());

    let mut sc_downgrade = trace.clone();
    sc_downgrade.model = MemoryModel::Sc;
    assert!(replay_trace(&sb, &sc_downgrade).is_err(), "SB (0,0) must fail replay under SC");

    let valid_json = trace.encode_json();
    assert!(ReplayTrace::decode_json(&valid_json.replace("\"version\":1", "\"version\":2")).is_err());
    assert!(ReplayTrace::decode_json(&format!("{valid_json} garbage")).is_err());
    assert!(ReplayTrace::decode_json(&valid_json[..valid_json.len() / 2]).is_err());

    // 6. Illegal ordering inside unreachable dead branch MUST still be rejected by validate().
    let dead_bad_order = prog(
        "dead_branch_bad_order",
        &[("x", 0)],
        vec![(
            "t0",
            vec![Op::If {
                cond: c(0),
                then_ops: vec![Op::Load { dst: reg(0), loc: loc(0), order: MemoryOrder::Release }],
                else_ops: vec![],
            }],
        )],
        vec![],
        false,
    );
    assert!(matches!(
        check_program(&dead_bad_order, MemoryModel::Rc11, CheckLimits::default()),
        Err(WeakMemError::Ordering(OrderingError::InvalidLoad(MemoryOrder::Release)))
    ));

    // 7. Invalid register / unknown loc / empty threads / zero-round truncation honesty.
    let bad_reg = prog(
        "bad_reg",
        &[("x", 0)],
        vec![("t0", vec![Op::Load { dst: reg(MAX_REGS), loc: loc(0), order: MemoryOrder::Relaxed }])],
        vec![],
        false,
    );
    assert!(matches!(
        check_program(&bad_reg, MemoryModel::Sc, CheckLimits::default()),
        Err(WeakMemError::InvalidRegister(_))
    ));

    let empty_threads = prog("zero_threads", &[("x", 0)], vec![], vec![], true);
    assert_clean(&empty_threads, MemoryModel::Rc11);

    let trunc_exec = check_program(
        &sb,
        MemoryModel::Sc,
        CheckLimits {
            max_executions: 1,
            ..CheckLimits::default()
        },
    )
    .expect("validate sb under Sc");
    assert!(trunc_exec.truncated);
    assert!(matches!(trunc_exec.outcome, SearchOutcome::Truncated(_)));

    let lb_clean_target = prog(
        "lb_trunc_rounds",
        &[("x", 0), ("y", 0)],
        vec![
            (
                "t0",
                vec![
                    Op::Load { dst: reg(0), loc: loc(0), order: MemoryOrder::Relaxed },
                    Op::Store { loc: loc(1), val: c(1), order: MemoryOrder::Relaxed },
                ],
            ),
            (
                "t1",
                vec![
                    Op::Load { dst: reg(0), loc: loc(1), order: MemoryOrder::Relaxed },
                    Op::Store { loc: loc(0), val: c(1), order: MemoryOrder::Relaxed },
                ],
            ),
        ],
        vec![Invariant::ForbidFinalRegs {
            name: "no_1_1".into(),
            conds: vec![(tid(0), reg(0), 1), (tid(1), reg(0), 1)],
        }],
        false,
    );
    let trunc_rounds = check_program(
        &lb_clean_target,
        MemoryModel::ArmV8,
        CheckLimits {
            max_pending_rounds: 0,
            ..CheckLimits::default()
        },
    )
    .expect("validate lb_trunc_rounds under ArmV8");
    assert!(trunc_rounds.truncated);
    assert!(matches!(trunc_rounds.outcome, SearchOutcome::Truncated(_)));

    // 8. Forged InitWrite fields in replay_trace must be rejected.
    let mut bad_init_tid = trace.clone();
    bad_init_tid.events[0].tid = INIT_TID;
    bad_init_tid.events[0].id = 99;
    assert!(replay_trace(&sb, &bad_init_tid).is_err());

    let mut bad_init_order = trace.clone();
    bad_init_order.events[0].order = MemoryOrder::Relaxed;
    assert!(replay_trace(&sb, &bad_init_order).is_err());

    let mut bad_init_plain = trace.clone();
    bad_init_plain.events[0].is_plain = true;
    assert!(replay_trace(&sb, &bad_init_plain).is_err());

    let mut bad_init_rval = trace.clone();
    bad_init_rval.events[0].read_val = Some(0);
    assert!(replay_trace(&sb, &bad_init_rval).is_err());

    let mut bad_init_dep = trace;
    bad_init_dep.events[0].data_deps.push(0);
    assert!(replay_trace(&sb, &bad_init_dep).is_err());
}

#[test]
fn blind_advanced_axioms_z6u_rwc_lb_rmw_and_pso_acq_fence() {
    // RWC (Read-Write Causality):
    // Mixing Release on t0 with SeqCst on t1/t2 allows (1,0,0) under RC11/ARMv8 (not SC/TSO);
    // using SeqCst on all 4 ops forbids (1,0,0) on all 5 models.
    let mk_rwc = |t0_ord: MemoryOrder, t1_y_ord: MemoryOrder, t2_s_ord: MemoryOrder, t2_l_ord: MemoryOrder| {
        prog(
            "rwc",
            &[("x", 0), ("y", 0)],
            vec![
                ("t0", vec![Op::Store { loc: loc(0), val: c(1), order: t0_ord }]),
                (
                    "t1",
                    vec![
                        Op::Load { dst: reg(0), loc: loc(0), order: if t0_ord == MemoryOrder::SeqCst { MemoryOrder::SeqCst } else { MemoryOrder::Acquire } },
                        Op::Load { dst: reg(1), loc: loc(1), order: t1_y_ord },
                    ],
                ),
                (
                    "t2",
                    vec![
                        Op::Store { loc: loc(1), val: c(1), order: t2_s_ord },
                        Op::Load { dst: reg(0), loc: loc(0), order: t2_l_ord },
                    ],
                ),
            ],
            vec![Invariant::ForbidFinalRegs {
                name: "no_rwc_100".into(),
                conds: vec![(tid(1), reg(0), 1), (tid(1), reg(1), 0), (tid(2), reg(0), 0)],
            }],
            false,
        )
    };
    assert_clean(&mk_rwc(MemoryOrder::Release, MemoryOrder::Relaxed, MemoryOrder::Relaxed, MemoryOrder::Relaxed), MemoryModel::Sc);
    assert_violated_and_replays(&mk_rwc(MemoryOrder::Release, MemoryOrder::Relaxed, MemoryOrder::Relaxed, MemoryOrder::Relaxed), MemoryModel::Tso);
    assert_violated_and_replays(&mk_rwc(MemoryOrder::Release, MemoryOrder::Acquire, MemoryOrder::Release, MemoryOrder::Acquire), MemoryModel::Rc11);
    assert_violated_and_replays(&mk_rwc(MemoryOrder::Release, MemoryOrder::SeqCst, MemoryOrder::SeqCst, MemoryOrder::SeqCst), MemoryModel::Rc11);
    for m in ALL_MODELS {
        assert_clean(&mk_rwc(MemoryOrder::SeqCst, MemoryOrder::SeqCst, MemoryOrder::SeqCst, MemoryOrder::SeqCst), m);
    }

    // Z6.U ordered variant (Lahav et al. PLDI 2017):
    // T0: x.sc=1; y.rel=1 || T1: r0=y.faa_acq(1); y.sc=3 || T2: r1=y.sc; r0=x.sc
    // Forbid (t1.r0==1, t2.r1==3, t2.r0==0): happens-before forces x.sc=1 before t2.r0.
    let z6u_ordered_t2 = prog(
        "z6u_ordered_t2",
        &[("x", 0), ("y", 0)],
        vec![
            (
                "t0",
                vec![
                    Op::Store { loc: loc(0), val: c(1), order: MemoryOrder::SeqCst },
                    Op::Store { loc: loc(1), val: c(1), order: MemoryOrder::Release },
                ],
            ),
            (
                "t1",
                vec![
                    Op::Rmw {
                        dst: reg(0),
                        loc: loc(1),
                        kind: RmwKind::FetchAdd,
                        arg: c(1),
                        order: MemoryOrder::Acquire,
                    },
                    Op::Store { loc: loc(1), val: c(3), order: MemoryOrder::SeqCst },
                ],
            ),
            (
                "t2",
                vec![
                    Op::Load { dst: reg(1), loc: loc(1), order: MemoryOrder::SeqCst },
                    Op::Load { dst: reg(0), loc: loc(0), order: MemoryOrder::SeqCst },
                ],
            ),
        ],
        vec![Invariant::ForbidFinalState {
            name: "no_z6u_ordered".into(),
            regs: vec![(tid(1), reg(0), 1), (tid(2), reg(1), 3), (tid(2), reg(0), 0)],
            mem: vec![],
        }],
        false,
    );
    for m in ALL_MODELS {
        assert_clean(&z6u_ordered_t2, m);
    }

    // LB with RMWs on ARMv8: r0=x.faa_rlx(0); y.rlx=1 || r0=y.faa_rlx(0); x.rlx=1 -> (1, 1) allowed on ARMv8, forbidden on RC11.
    let lb_rmw = prog(
        "lb_rmw",
        &[("x", 0), ("y", 0)],
        vec![
            (
                "t0",
                vec![
                    Op::Rmw { dst: reg(0), loc: loc(0), kind: RmwKind::FetchAdd, arg: c(0), order: MemoryOrder::Relaxed },
                    Op::Store { loc: loc(1), val: c(1), order: MemoryOrder::Relaxed },
                ],
            ),
            (
                "t1",
                vec![
                    Op::Rmw { dst: reg(0), loc: loc(1), kind: RmwKind::FetchAdd, arg: c(0), order: MemoryOrder::Relaxed },
                    Op::Store { loc: loc(0), val: c(1), order: MemoryOrder::Relaxed },
                ],
            ),
        ],
        vec![Invariant::ForbidFinalRegs {
            name: "no_1_1".into(),
            conds: vec![(tid(0), reg(0), 1), (tid(1), reg(0), 1)],
        }],
        false,
    );
    assert_clean(&lb_rmw, MemoryModel::Rc11);
    assert_violated_and_replays(&lb_rmw, MemoryModel::ArmV8);

    // PSO: Acquire fence between two Relaxed writes must NOT prevent W->W reordering.
    let pso_acq_fence = prog(
        "pso_acq_fence_ww",
        &[("d", 0), ("f", 0)],
        vec![
            (
                "t0",
                vec![
                    Op::Store { loc: loc(0), val: c(1), order: MemoryOrder::Relaxed },
                    Op::Fence { order: MemoryOrder::Acquire },
                    Op::Store { loc: loc(1), val: c(1), order: MemoryOrder::Relaxed },
                ],
            ),
            (
                "t1",
                vec![
                    Op::Load { dst: reg(0), loc: loc(1), order: MemoryOrder::Acquire },
                    Op::Load { dst: reg(1), loc: loc(0), order: MemoryOrder::Relaxed },
                ],
            ),
        ],
        vec![Invariant::ForbidFinalRegs {
            name: "no_stale_d".into(),
            conds: vec![(tid(1), reg(0), 1), (tid(1), reg(1), 0)],
        }],
        false,
    );
    assert_clean(&pso_acq_fence, MemoryModel::Tso);
    assert_violated_and_replays(&pso_acq_fence, MemoryModel::Pso);
}
