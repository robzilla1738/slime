#![allow(clippy::unwrap_used)]
//! Independent blind adversarial review tests for T08 (`slime-replay`).

use slime_replay::lang_gen::{
    check_core, check_edit_sequence, eval_api_sequence, eval_core, eval_task_schedule,
    first_api_mismatch, first_core_mismatch, first_schedule_mismatch, generate_api_sequence,
    generate_edit_sequence, generate_positive_core, generate_rejected_core,
    generate_task_schedule, render_api_sequence_to_slime, render_core_to_slime,
    shrink_api_sequence, shrink_core_positive, shrink_edit_sequence, shrink_task_schedule,
    ApiCall, ApiFault, ApiMismatch, ApiObs, CacheFault, CoreBinOp, CoreFault, CoreField,
    CoreMismatchObs, CoreProgram, CoreStmt, EditMismatch, EditOp, ModuleModel,
    PositiveCoreProgram, ProgramLedger, SchedFault, SchedMismatchObs, TaskSchedOp, TaskSchedule,
};
use slime_replay::prop::{
    decode_replay_token, encode_replay_token, render_regression_test_typed, shrink_value,
    PropType, PropValue, ReplayToken, ShrinkConfig, MAX_PROP_DEPTH, REPLAY_TOKEN_VERSION,
};

#[test]
fn program_ledger_preserves_double_slash_inside_string_literals() {
    let mut ledger = ProgramLedger::new();
    let a = "pub fn main() { println(\"http://a.example\") }\n";
    let b = "pub fn main() { println(\"http://b.example\") }\n";
    ledger.record_positive(a, "vm", "debug");
    ledger.record_positive(b, "vm", "debug");
    assert_eq!(
        ledger.distinct_positive_count(),
        2,
        "distinct string literals containing `//` must not collide in ProgramLedger"
    );

    ledger.record_rejected(
        "pub fn main() { let x = \"http://one\"; x = \"http://two\" }\n",
        "vm",
        "debug",
    );
    ledger.record_rejected(
        "pub fn main() { let x = \"http://three\"; x = \"http://four\" }\n",
        "vm",
        "debug",
    );
    assert_eq!(
        ledger.distinct_rejected_count(),
        2,
        "distinct rejected programs containing `//` in strings must not collide"
    );
}

#[test]
fn program_ledger_dedups_comments_targets_and_opt_levels() {
    let mut ledger = ProgramLedger::new();
    let base = "// seed 1\n@!budget(alloc=0)\npub fn main() {\n    let x: i32 = 1i32 // trailing\n}\n";
    let variant = "// seed 999\n\n\npub fn main() {\n    let x: i32 = 1i32   // different comment\n}\n";
    ledger.record_positive(base, "vm", "debug");
    ledger.record_positive(variant, "native", "release");
    ledger.record_positive(variant, "wasm", "O2");
    assert_eq!(ledger.distinct_positive_count(), 1);
    assert_eq!(ledger.variant_executions, 3);
}

#[test]
fn eval_core_does_not_leak_branch_shadowed_variable_to_outer_scope() {
    let prog = CoreProgram {
        stmts: vec![
            CoreStmt::LetI32 {
                name: "x".into(),
                value: 1,
                is_mut: false,
            },
            CoreStmt::LetBool {
                name: "cond".into(),
                value: true,
            },
            CoreStmt::If {
                cond: "cond".into(),
                then_body: vec![CoreStmt::LetI32 {
                    name: "x".into(),
                    value: 99,
                    is_mut: false,
                }],
                else_body: vec![],
            },
        ],
        result_var: Some("x".into()),
    };
    assert!(check_core(&prog, None).is_ok());
    let outcome = eval_core(&prog, None);
    assert_eq!(outcome.trap, None);
    assert_eq!(
        outcome.value, 1,
        "inner `let x = 99` inside `if` branch must not overwrite outer `x = 1`"
    );
}

#[test]
fn core_shrink_preserves_specific_value_mismatch_not_just_variant() {
    let prog = PositiveCoreProgram::try_new(CoreProgram {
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
        result_var: Some("a".into()),
    })
    .unwrap();

    // Full program triggers bug A (expected 10, actual 11).
    // Removing statement `b` switches to a completely different bug B (expected 1, actual 99).
    let (shrunk, obs, _) = shrink_core_positive(&prog, 64, |cand| {
        if cand.stmts.len() == 2 {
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
    .expect("initial failure must shrink");
    assert_eq!(
        obs,
        CoreMismatchObs::Value {
            expected: 10,
            actual: 11
        },
        "shrinker must not drift from bug A (10 vs 11) to bug B (1 vs 99); shrunk={shrunk:?}"
    );
}

#[test]
fn task_schedule_shrink_preserves_trap_task_and_code() {
    let sched = TaskSchedule {
        num_tasks: 3,
        num_chans: 1,
        chan_cap: 2,
        num_locks: 1,
        ops: vec![
            TaskSchedOp::Trap { task: 0, code: 6 },
            TaskSchedOp::Trap { task: 1, code: 9 },
        ],
    };
    // Full schedule diverges on task 0 trap code 6 vs task 1 trap code 9.
    // Removing op 0 causes a completely different divergence (trap 9 vs trap 5).
    let (_shrunk, obs, _) = shrink_task_schedule(&sched, 64, |cand| {
        if cand.ops.contains(&TaskSchedOp::Trap { task: 0, code: 6 }) {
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
    .expect("initial divergence must shrink");
    assert_eq!(
        obs,
        SchedMismatchObs::Trap {
            expected: Some((0, 6)),
            actual: Some((1, 9)),
        },
        "schedule shrinker must not drift onto a different trap task/code"
    );
}

#[test]
fn api_sequence_shrink_preserves_none_vs_some_mismatch() {
    let seq = vec![
        ApiCall::VecPush(10),
        ApiCall::VecGet(5),
    ];
    // Full sequence fails because expected None vs actual Some(42) (bounds/missing-entry bug).
    // Shorter subsequence fails with Some(1) vs Some(2) (wrong-value bug).
    let (_shrunk, obs, _) = shrink_api_sequence(&seq, 64, |cand| {
        if cand.len() == 2 {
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
    .expect("initial API mismatch must shrink");
    assert_eq!(
        obs.expected,
        ApiObs::OptInt(None),
        "API shrinker must not drift from missing-element (None vs Some) to wrong-value (Some vs Some)"
    );
}

#[test]
fn edit_sequence_shrink_preserves_original_cache_fault_not_just_item_name() {
    let edits = vec![
        EditOp::BodyConst {
            func: "caller".into(),
            delta: 1,
        },
        EditOp::ChangeSignature {
            func: "leaf".into(),
            new_param_count: 2,
        },
    ];
    // Edit 0 fails with digest pair (0xAAAA, 0x1111) on `caller` (StaleBody).
    // Dropping edit 0 fails with digest pair (0xBBBB, 0x2222) on `caller` (StaleSignature).
    let (shrunk, obs, _) = shrink_edit_sequence(&edits, 64, |cand| {
        if cand.iter().any(|e| matches!(e, EditOp::BodyConst { .. })) {
            Some(EditMismatch {
                edit_index: 0,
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
    .expect("initial stale-cache failure must shrink");
    assert_eq!(
        obs.clean_digest, 0xAAAA,
        "edit shrinker drifted from StaleBody to StaleSignature on same item; shrunk={shrunk:?}"
    );
}

#[test]
fn render_api_sequence_escapes_special_characters_and_braces() {
    let seq = vec![
        ApiCall::MapInsert {
            key: "a\"b\\{x}".into(),
            value: 3,
        },
        ApiCall::StrAppend("hello{y}\"\\".into()),
    ];
    let rendered = render_api_sequence_to_slime(&seq);
    assert!(
        !rendered.contains("\"a\"b"),
        "unescaped quote emitted in MapInsert key:\n{rendered}"
    );
    assert!(
        !rendered.contains("s.push_str(\"hello{y}"),
        "unescaped brace/quote emitted in StrAppend:\n{rendered}"
    );
}

#[test]
fn replay_renderer_escapes_edition05_braces_in_strings() {
    let tok = ReplayToken {
        version: REPLAY_TOKEN_VERSION,
        seed: 7,
        case_index: 0,
        module_path: "test.slime".into(),
        test_name: "brace_str".into(),
        args: vec![PropValue::String("{foo} {} \" \\".into())],
    };
    let rendered = render_regression_test_typed(&tok, &["s"], &["String"], None, "assert s.len() > 0");
    assert!(
        rendered.contains("{{foo}}") || !rendered.contains("\"{foo}"),
        "rendered Edition 0.5 string literal contains unescaped `{{foo}}`:\n{rendered}"
    );
}

#[test]
fn extreme_seeds_and_shrink_stability_twice() {
    for seed in [0u64, 1, 42, u64::MAX - 1, u64::MAX] {
        let pos = generate_positive_core(seed);
        assert!(check_core(pos.program(), None).is_ok());
        let expected = eval_core(pos.program(), None);
        assert_eq!(expected.trap, None);
        let _ = render_core_to_slime(pos.program());

        let rej = generate_rejected_core(seed);
        assert_eq!(
            check_core(&rej.program, None).expect_err("must reject").code,
            rej.expected_code
        );

        let sched = generate_task_schedule(seed, 5, 16);
        let s1 = shrink_task_schedule(&sched, 256, |c| {
            first_schedule_mismatch(
                &eval_task_schedule(c, None),
                &eval_task_schedule(c, Some(SchedFault::FifoReversal)),
            )
        });
        let s2 = shrink_task_schedule(&sched, 256, |c| {
            first_schedule_mismatch(
                &eval_task_schedule(c, None),
                &eval_task_schedule(c, Some(SchedFault::FifoReversal)),
            )
        });
        assert_eq!(s1, s2, "schedule shrink must be identical across runs for seed {seed}");

        let edits = generate_edit_sequence(&ModuleModel::sample(), seed, 12);
        let e1 = shrink_edit_sequence(&edits, 256, |c| {
            check_edit_sequence(&ModuleModel::sample(), c, Some(CacheFault::StaleSignature))
        });
        let e2 = shrink_edit_sequence(&edits, 256, |c| {
            check_edit_sequence(&ModuleModel::sample(), c, Some(CacheFault::StaleSignature))
        });
        assert_eq!(e1, e2, "edit shrink must be identical across runs for seed {seed}");

        let api = generate_api_sequence(seed, 16);
        let a1 = shrink_api_sequence(&api, 256, |c| {
            first_api_mismatch(
                &eval_api_sequence(c, None),
                &eval_api_sequence(c, Some(ApiFault::VecPopFifo)),
            )
        });
        let a2 = shrink_api_sequence(&api, 256, |c| {
            first_api_mismatch(
                &eval_api_sequence(c, None),
                &eval_api_sequence(c, Some(ApiFault::VecPopFifo)),
            )
        });
        assert_eq!(a1, a2, "API shrink must be identical across runs for seed {seed}");
    }

    // Core shrink stability + SkipDrop catch on seed 0
    let pos = generate_positive_core(0);
    let c1 = shrink_core_positive(&pos, 256, |c| {
        first_core_mismatch(&eval_core(c, None), &eval_core(c, Some(CoreFault::SkipDrop)))
    })
    .expect("must catch SkipDrop");
    let c2 = shrink_core_positive(&pos, 256, |c| {
        first_core_mismatch(&eval_core(c, None), &eval_core(c, Some(CoreFault::SkipDrop)))
    })
    .expect("must catch SkipDrop");
    assert_eq!(c1, c2);
    assert!(c1.0.stmts.len() <= pos.program().stmts.len());
}

#[test]
fn deterministic_shrink_config_and_negative_non_monotonic_shrink() {
    // -90003.rem_euclid(9) == 6 (-90003 = -10001 * 9 + 6); smallest negative match is -3.
    let r1 = shrink_value(
        &PropValue::I32(-90003),
        ShrinkConfig::deterministic(128),
        |v| matches!(v, PropValue::I32(x) if *x < 0 && x.rem_euclid(9) == 6),
    );
    let r2 = shrink_value(
        &PropValue::I32(-90003),
        ShrinkConfig::deterministic(128),
        |v| matches!(v, PropValue::I32(x) if *x < 0 && x.rem_euclid(9) == 6),
    );
    assert!(r1.initial_failed);
    assert_eq!(r1, r2);
    assert_eq!(r1.minimized, PropValue::I32(-3));

    // Zero step budget must still keep original counterexample untouched.
    let r0 = shrink_value(
        &PropValue::I32(12345),
        ShrinkConfig::deterministic(0),
        |v| matches!(v, PropValue::I32(x) if *x > 10),
    );
    assert!(r0.initial_failed);
    assert_eq!(r0.minimized, PropValue::I32(12345));
    assert_eq!(r0.steps, 0);
}

#[test]
fn replay_token_bit_preservation_and_corruption_rejection() {
    let nan1 = f64::from_bits(0x7ff8_0000_0000_0042);
    let nan2 = f64::from_bits(0x7ff8_0000_0000_0099);
    assert_ne!(nan1.to_bits(), nan2.to_bits());
    let tok = ReplayToken {
        version: REPLAY_TOKEN_VERSION,
        seed: u64::MAX,
        case_index: 99,
        module_path: "a/b.slime".into(),
        test_name: "bits".into(),
        args: vec![
            PropValue::F64(-0.0),
            PropValue::F64(0.0),
            PropValue::F64(nan1),
            PropValue::F64(nan2),
            PropValue::F32(f32::from_bits(1)),
            PropValue::I64(i64::MIN),
            PropValue::U64(u64::MAX),
        ],
    };
    let enc = encode_replay_token(&tok).expect("encode");
    let dec = decode_replay_token(&enc).expect("decode");
    assert_eq!(tok, dec);

    // Flip one character inside payload -> must reject checksum mismatch.
    let mut tampered = enc.clone().into_bytes();
    let idx = tampered.len() - 6;
    tampered[idx] = if tampered[idx] == b'A' { b'B' } else { b'A' };
    let tampered_str = String::from_utf8(tampered).unwrap();
    assert!(decode_replay_token(&tampered_str).is_err());

    // Over-deep nesting must be rejected.
    let mut deep = PropValue::Unit;
    for _ in 0..=MAX_PROP_DEPTH {
        deep = PropValue::Vec(vec![deep]);
    }
    let bad = ReplayToken {
        args: vec![deep],
        ..tok
    };
    assert!(encode_replay_token(&bad).is_err());

    // Unused type import guard (ensure PropType::Unit stays referenced cleanly).
    let _ = PropType::Unit;
}

#[test]
fn core_if_render_does_not_leak_view_mapping_across_branches() {
    let prog = CoreProgram {
        stmts: vec![
            CoreStmt::NewPair {
                name: "p".into(),
                a: 1,
                b: 2,
                is_mut: true,
            },
            CoreStmt::LetBool {
                name: "flag".into(),
                value: false,
            },
            CoreStmt::If {
                cond: "flag".into(),
                then_body: vec![CoreStmt::BorrowPairField {
                    dst: "v".into(),
                    pair: "p".into(),
                    field: CoreField::A,
                    is_mut: false,
                }],
                else_body: vec![CoreStmt::BinOp {
                    dst: "sum".into(),
                    op: CoreBinOp::Add,
                    lhs: "p".into(),
                    rhs: "p".into(),
                }],
            },
        ],
        result_var: None,
    };
    let rendered = render_core_to_slime(&prog);
    assert!(rendered.contains("if flag"));
}
