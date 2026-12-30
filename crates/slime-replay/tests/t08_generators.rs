#![allow(clippy::unwrap_used)]

//! Comprehensive T08 suite covering:
//! - Type-directed program, schedule, edit, and API-sequence generators
//! - Independent executable reference semantics for the small core
//! - Separate positive and rejection generators
//! - Seeded faults: wrong drop, incorrect alias decision, schedule divergence, stale cache
//! - Deterministic shrink stability across repeated runs (zero wall-clock dependence)
//! - Distinct program counting independent of optimization and target variants
//! - Non-monotonic signed integer shrinking

use slime_replay::lang_gen::*;
use slime_replay::{shrink_value, PropValue, ShrinkConfig};

#[test]
fn positive_and_rejection_core_generators_stay_strictly_separate() {
    for seed in 0..128u64 {
        let pos = generate_positive_core(seed);
        assert!(
            check_core(pos.program(), None).is_ok(),
            "positive seed {seed} failed independent checker"
        );
        let outcome = eval_core(pos.program(), None);
        assert!(outcome.trap.is_none(), "positive seed {seed} trapped: {outcome:?}");
        assert!(outcome.missing_drops.is_empty(), "positive seed {seed} leaked: {outcome:?}");
        assert!(outcome.double_drops.is_empty(), "positive seed {seed} double-dropped: {outcome:?}");

        let rej = generate_rejected_core(seed);
        let err = check_core(&rej.program, None)
            .expect_err("rejection generator must never emit a valid program");
        assert_eq!(
            err.code, rej.expected_code,
            "seed {seed} expected {:?} ({}) got {}",
            rej.kind, rej.expected_code, err.code
        );
    }
}

#[test]
fn seeded_wrong_drop_faults_are_caught_and_shrunk_deterministically() {
    let sample = generate_positive_core(19);
    for fault in [
        CoreFault::SkipDrop,
        CoreFault::DoubleDrop,
        CoreFault::ReverseDropOrder,
    ] {
        let run = |prog: &CoreProgram| {
            let expected = eval_core(prog, None);
            let actual = eval_core(prog, Some(fault));
            first_core_mismatch(&expected, &actual)
        };
        let (shrunk_a, obs_a, steps_a) =
            shrink_core_positive(&sample, 4096, run).expect("must catch seeded drop fault");
        let (shrunk_b, obs_b, steps_b) =
            shrink_core_positive(&sample, 4096, run).expect("must catch seeded drop fault twice");

        assert_eq!(shrunk_a, shrunk_b, "shrink instability for {fault:?}");
        assert_eq!(obs_a, obs_b, "observation drift for {fault:?}");
        assert_eq!(steps_a, steps_b, "step count drift for {fault:?}");
        assert!(check_core(&shrunk_a, None).is_ok(), "shrunk reproducer must stay well-typed");
        assert!(
            shrunk_a.stmts.len() <= 5,
            "expected short reproducer for {fault:?}, got {} stmts: {shrunk_a:?}",
            shrunk_a.stmts.len()
        );
        match fault {
            CoreFault::SkipDrop => assert!(matches!(obs_a, CoreMismatchObs::MissingDrop { .. })),
            CoreFault::DoubleDrop => assert!(matches!(obs_a, CoreMismatchObs::DoubleDrop { .. })),
            CoreFault::ReverseDropOrder => {
                assert!(matches!(obs_a, CoreMismatchObs::DropOrder { .. }))
            }
            _ => unreachable!(),
        }
    }
}

#[test]
fn seeded_incorrect_alias_decisions_are_caught_and_shrunk_preserving_diagnostics() {
    // 1. Checker falsely allows overlapping mut + shared borrow on a rejected program.
    let mut found_mut_shared = None;
    for seed in 0..128u64 {
        let rej = generate_rejected_core(seed);
        if rej.kind == CoreRejectKind::MutSharedConflict {
            found_mut_shared = Some(rej);
            break;
        }
    }
    let rej = found_mut_shared.expect("generator must produce MutSharedConflict");
    let alias_accept_oracle = |prog: &CoreProgram| {
        let expected = check_core(prog, None).err().map(|e| e.code);
        let actual = check_core(prog, Some(CoreFault::AllowMutSharedOverlap))
            .err()
            .map(|e| e.code);
        (expected != actual).then_some(CoreMismatchObs::CheckDecision {
            expected_code: expected,
            actual_code: actual,
        })
    };
    let (shrunk_rej, obs_rej, _) =
        shrink_core_rejected(&rej, 4096, alias_accept_oracle).expect("must catch alias bypass");
    assert_eq!(
        obs_rej,
        CoreMismatchObs::CheckDecision {
            expected_code: Some("E0404"),
            actual_code: None,
        }
    );
    assert!(shrunk_rej.stmts.len() <= 5, "minimal mut+shared reproducer: {shrunk_rej:?}");

    // 2. Checker falsely rejects valid disjoint field borrows (`p.a` vs `p.b`).
    let pos = generate_positive_core(7);
    let alias_reject_oracle = |prog: &CoreProgram| {
        let expected = check_core(prog, None).err().map(|e| e.code);
        let actual = check_core(prog, Some(CoreFault::RejectDisjointFields))
            .err()
            .map(|e| e.code);
        (expected != actual).then_some(CoreMismatchObs::CheckDecision {
            expected_code: expected,
            actual_code: actual,
        })
    };
    let (shrunk_pos, obs_pos, _) =
        shrink_core_positive(&pos, 4096, alias_reject_oracle).expect("must catch false alias error");
    assert_eq!(
        obs_pos,
        CoreMismatchObs::CheckDecision {
            expected_code: None,
            actual_code: Some("E0404"),
        }
    );
    assert!(check_core(&shrunk_pos, None).is_ok());
    assert!(
        shrunk_pos.stmts.len() <= 3,
        "expected minimal disjoint-field reproducer, got: {shrunk_pos:?}"
    );
}

#[test]
fn seeded_schedule_divergence_is_caught_and_shrunk_deterministically() {
    for (fault, seed) in [
        (SchedFault::DivergentTrapOrder, 1u64),
        (SchedFault::FifoReversal, 2u64),
        (SchedFault::LostWakeup, 3u64),
    ] {
        let mut failing = None;
        for s in seed..seed + 200 {
            let sched = generate_task_schedule(s, 4, 24);
            assert!(task_schedule_well_formed(&sched));
            let expected = eval_task_schedule(&sched, None);
            let actual = eval_task_schedule(&sched, Some(fault));
            if first_schedule_mismatch(&expected, &actual).is_some() {
                failing = Some(sched);
                break;
            }
        }
        let sched = failing.unwrap_or_else(|| panic!("no schedule triggered {fault:?}"));
        let check = |cand: &TaskSchedule| {
            first_schedule_mismatch(
                &eval_task_schedule(cand, None),
                &eval_task_schedule(cand, Some(fault)),
            )
        };
        let (min_a, obs_a, steps_a) = shrink_task_schedule(&sched, 4096, check).unwrap();
        let (min_b, obs_b, steps_b) = shrink_task_schedule(&sched, 4096, check).unwrap();
        assert_eq!(min_a, min_b);
        assert_eq!(obs_a, obs_b);
        assert_eq!(steps_a, steps_b);
        assert!(task_schedule_well_formed(&min_a));
        assert!(
            min_a.ops.len() <= 6,
            "expected short schedule reproducer for {fault:?}, got {} ops: {min_a:?}",
            min_a.ops.len()
        );
    }
}

#[test]
fn seeded_stale_cache_is_caught_and_shrunk_to_single_edit() {
    let base = ModuleModel::sample();
    for fault in [
        CacheFault::StaleSignature,
        CacheFault::StaleStructLayout,
        CacheFault::StaleBody,
    ] {
        let mut found = None;
        for seed in 0..128u64 {
            let edits = generate_edit_sequence(&base, seed, 16);
            assert!(
                check_edit_sequence(&base, &edits, None).is_none(),
                "clean cache must always match rebuild"
            );
            if check_edit_sequence(&base, &edits, Some(fault)).is_some() {
                found = Some(edits);
                break;
            }
        }
        let edits = found.unwrap_or_else(|| panic!("no edit sequence hit {fault:?}"));
        let oracle = |cand: &[EditOp]| check_edit_sequence(&base, cand, Some(fault));
        let (min_a, mm_a, steps_a) = shrink_edit_sequence(&edits, 4096, oracle).unwrap();
        let (min_b, mm_b, steps_b) = shrink_edit_sequence(&edits, 4096, oracle).unwrap();
        assert_eq!(min_a, min_b);
        assert_eq!(mm_a, mm_b);
        assert_eq!(steps_a, steps_b);
        assert!(
            min_a.len() <= 2,
            "expected short stale-cache reproducer preserving exact digests for {fault:?}, got: {min_a:?}"
        );
    }
}

#[test]
fn api_sequence_generator_catches_and_shrinks_faults() {
    for fault in [ApiFault::VecPopFifo, ApiFault::MapLenOffByOne] {
        let mut found = None;
        for seed in 0..64u64 {
            let seq = generate_api_sequence(seed, 24);
            let exp = eval_api_sequence(&seq, None);
            let act = eval_api_sequence(&seq, Some(fault));
            if first_api_mismatch(&exp, &act).is_some() {
                found = Some(seq);
                break;
            }
        }
        let seq = found.expect("must hit api fault");
        let check = |cand: &[ApiCall]| {
            first_api_mismatch(&eval_api_sequence(cand, None), &eval_api_sequence(cand, Some(fault)))
        };
        let (min, _mm, _) = shrink_api_sequence(&seq, 4096, check).unwrap();
        assert!(min.len() <= 3, "expected short API reproducer for {fault:?}: {min:?}");
    }
}

#[test]
fn distinct_program_counter_ignores_opt_target_comments_and_headers() {
    let mut ledger = ProgramLedger::new();
    let v1 = "// Generated by slime-fuzz id=1 seed=42\n@!budget(binary_kb <= 4096)\npub fn main() { println(\"ok\") }\n";
    let v2 = "// Generated by slime-fuzz id=99 seed=7 target=web opt=release\n@!budget(binary_kb <= 512)\npub fn main() { println(\"ok\") } // note\n";
    let v3 = "pub fn main() { println(\"other\") }\n";
    let r1 = "// seed=1\nfn bad() { let x = 1; x = 2 }\n";
    let r2 = "// target=native opt=debug\nfn bad() { let x = 1; x = 2 }\n";

    ledger.record_positive(v1, "native", "debug");
    ledger.record_positive(v2, "web", "release");
    ledger.record_positive(v3, "native", "release");
    ledger.record_rejected(r1, "vm", "debug");
    ledger.record_rejected(r2, "jit", "release");

    assert_eq!(ledger.distinct_positive_count(), 2);
    assert_eq!(ledger.distinct_rejected_count(), 1);
    assert_eq!(ledger.variant_executions, 5);
}

#[test]
fn deterministic_shrink_handles_non_monotonic_signed_predicates_without_clock() {
    let cfg = ShrinkConfig::deterministic(4096);
    let r_pos = shrink_value(&PropValue::I64(-9_876_543_214), cfg, |v| {
        matches!(v, PropValue::I64(x) if *x < 0 && ((-*x) % 9) >= 3 && ((-*x) % 9) <= 6)
    });
    assert!(r_pos.initial_failed && !r_pos.timed_out);
    assert_eq!(r_pos.minimized, PropValue::I64(-3));

    // Repeat twice — must be identical in value and step count.
    let r_pos2 = shrink_value(&PropValue::I64(-9_876_543_214), cfg, |v| {
        matches!(v, PropValue::I64(x) if *x < 0 && ((-*x) % 9) >= 3 && ((-*x) % 9) <= 6)
    });
    assert_eq!(r_pos, r_pos2);
}

#[test]
fn review_regressions_dedup_if_scope_strict_shrink_and_escaping() {
    // 1. `//` inside string literals must stay distinct in canonical dedup.
    let mut ledger = ProgramLedger::new();
    let u1 = "pub fn main() { println(\"http://a.example\") } // comment 1\n";
    let u2 = "pub fn main() { println(\"http://b.example\") } // comment 2\n";
    let u1_dup = "pub fn main() { println(\"http://a.example\") } // other comment\n";
    ledger.record_positive(u1, "native", "debug");
    ledger.record_positive(u2, "native", "debug");
    ledger.record_positive(u1_dup, "web", "release");
    assert_eq!(ledger.distinct_positive_count(), 2);
    assert_eq!(ledger.variant_executions, 3);

    // 2. `If` branch declarations are lexically scoped; outer mutations persist.
    let scoped = CoreProgram {
        stmts: vec![
            CoreStmt::LetI32 {
                name: "x".into(),
                value: 1,
                is_mut: true,
            },
            CoreStmt::LetI32 {
                name: "y".into(),
                value: 2,
                is_mut: true,
            },
            CoreStmt::LetBool {
                name: "c".into(),
                value: true,
            },
            CoreStmt::If {
                cond: "c".into(),
                then_body: vec![
                    CoreStmt::LetI32 {
                        name: "x".into(),
                        value: 99,
                        is_mut: false,
                    },
                    CoreStmt::AssignI32 {
                        name: "y".into(),
                        value: 7,
                    },
                ],
                else_body: vec![],
            },
            CoreStmt::BinOp {
                dst: "sum".into(),
                op: CoreBinOp::Add,
                lhs: "x".into(),
                rhs: "y".into(),
            },
        ],
        result_var: Some("sum".into()),
    };
    assert!(check_core(&scoped, None).is_ok());
    assert_eq!(eval_core(&scoped, None).value, 8);

    // 3. All 4 shrinkers reject drift to a different mismatching value/code/digest.
    let pos = PositiveCoreProgram::try_new(CoreProgram {
        stmts: vec![
            CoreStmt::LetI32 {
                name: "a".into(),
                value: 1,
                is_mut: false,
            },
            CoreStmt::LetI32 {
                name: "b".into(),
                value: 2,
                is_mut: false,
            },
        ],
        result_var: Some("b".into()),
    })
    .unwrap();
    let (shrunk_core, core_obs, _) = shrink_core_positive(&pos, 64, |p| {
        if p.stmts.len() == 2 {
            Some(CoreMismatchObs::Value {
                expected: 10,
                actual: 11,
            })
        } else {
            Some(CoreMismatchObs::Value {
                expected: 1,
                actual: 99,
            })
        }
    })
    .unwrap();
    assert_eq!(shrunk_core.stmts.len(), 2);
    assert_eq!(
        core_obs,
        CoreMismatchObs::Value {
            expected: 10,
            actual: 11
        }
    );

    let sched = TaskSchedule {
        num_tasks: 3,
        num_chans: 1,
        chan_cap: 1,
        num_locks: 0,
        ops: vec![TaskSchedOp::Yield { task: 0 }, TaskSchedOp::Yield { task: 1 }],
    };
    let (shrunk_sched, sched_obs, _) = shrink_task_schedule(&sched, 64, |s| {
        if s.ops.len() == 2 {
            Some(SchedMismatchObs::Trap {
                expected: Some((0, 6)),
                actual: Some((1, 9)),
            })
        } else {
            Some(SchedMismatchObs::Trap {
                expected: Some((1, 9)),
                actual: Some((2, 5)),
            })
        }
    })
    .unwrap();
    assert_eq!(shrunk_sched.ops.len(), 2);
    assert_eq!(
        sched_obs,
        SchedMismatchObs::Trap {
            expected: Some((0, 6)),
            actual: Some((1, 9))
        }
    );

    let api = vec![ApiCall::VecPush(1), ApiCall::VecPop];
    let (shrunk_api, api_obs, _) = shrink_api_sequence(&api, 64, |s| {
        if s.len() == 2 {
            Some(ApiMismatch {
                step: 1,
                expected: ApiObs::OptInt(None),
                actual: ApiObs::OptInt(Some(42)),
            })
        } else {
            Some(ApiMismatch {
                step: 0,
                expected: ApiObs::OptInt(Some(1)),
                actual: ApiObs::OptInt(Some(2)),
            })
        }
    })
    .unwrap();
    assert_eq!(shrunk_api.len(), 2);
    assert_eq!(api_obs.actual, ApiObs::OptInt(Some(42)));

    let edits = vec![
        EditOp::Comment {
            func: "caller".into(),
            text: "a".into(),
        },
        EditOp::BodyConst {
            func: "caller".into(),
            delta: 1,
        },
    ];
    let (shrunk_edits, edit_mm, _) = shrink_edit_sequence(&edits, 64, |es| {
        if es.len() == 2 {
            Some(EditMismatch {
                edit_index: 1,
                item: "caller".into(),
                clean_digest: 0xAAAA,
                cached_digest: 0x1111,
            })
        } else {
            Some(EditMismatch {
                edit_index: 0,
                item: "caller".into(),
                clean_digest: 0xBBBB,
                cached_digest: 0x2222,
            })
        }
    })
    .unwrap();
    assert_eq!(shrunk_edits.len(), 2);
    assert_eq!(edit_mm.clean_digest, 0xAAAA);

    // 4. `render_core_to_slime` emits `let mut` for mutable slices and escapes strings.
    let mut_slice_src = render_core_to_slime(&CoreProgram {
        stmts: vec![
            CoreStmt::NewBuf {
                name: "b0".into(),
                initial: vec![1],
                is_mut: true,
            },
            CoreStmt::BorrowBuf {
                dst: "mv".into(),
                src: "b0".into(),
                is_mut: true,
            },
            CoreStmt::WriteMutView {
                view: "mv".into(),
                val: 9,
            },
        ],
        result_var: None,
    });
    assert!(mut_slice_src.contains("let mut mv = b0.as_mut_slice()"));

    let escaped_api = render_api_sequence_to_slime(&[
        ApiCall::MapInsert {
            key: "{k} \"\\".into(),
            value: 3,
        },
        ApiCall::StrAppend("{foo} {}".into()),
    ]);
    assert!(escaped_api.contains("\"{{k}} \\\"\\\\\""), "{escaped_api}");
    assert!(escaped_api.contains("\"{{foo}} {{}}\""), "{escaped_api}");
}
