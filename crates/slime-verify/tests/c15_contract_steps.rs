//! Resource limits never substitute for a Slime contract violation.
use slime_verify::{
    eval::{eval_call, EvalOutcome},
    lower_source, verify_function_source, FailureKind, LadderConfig, LadderStep, PointerBits,
    Value, Verdict,
};

fn inputs() -> [Value; 1] {
    [Value::int(false, 32, 0, false).expect("u32")]
}

#[test]
fn clause_limits_are_exact_and_actual_contract_traps_keep_their_context() {
    for (clause, steps) in [
        ("requires 1u32 / x == x", 3),
        ("ensures |out| 1u32 / out == x", 4),
    ] {
        let src = format!("fn f(x: u32) -> u32 {clause} {{ x }}");
        let p = lower_source(&src, "f", PointerBits::W64, None).expect("lower");
        let limited = eval_call(&p, &inputs(), steps);
        assert!(
            matches!(&limited, EvalOutcome::Failed(f)
            if f.kind == FailureKind::StepLimitExceeded),
            "{limited:?}"
        );
        let failed = eval_call(&p, &inputs(), steps + 1);
        assert!(
            matches!(&failed, EvalOutcome::Failed(f)
            if f.kind == FailureKind::ContractTrap
                && f.detail.starts_with(clause.split_whitespace().next().expect("clause"))),
            "{failed:?}"
        );
    }
}

#[test]
fn exhausted_contract_evaluations_in_all_three_concrete_rungs_are_inconclusive() {
    let cfg = LadderConfig {
        max_eval_steps: 1,
        max_random: 2,
        max_bounded_cases: 3,
        run_solver: false,
        ..Default::default()
    };
    let src = "fn f(x: u32) -> u32 ensures |out| out == x { x }";
    let report = verify_function_source(src, "f", None, None, &cfg).expect("valid source");
    assert!(
        matches!(report.verdict, Verdict::Unknown { .. }),
        "{report:?}"
    );
    assert_eq!(report.step_reached, LadderStep::BoundedExhaustive);
    assert!(report.steps[..3]
        .iter()
        .all(|r| r.cases_checked > 0 && r.note.contains("step")));
}

#[test]
fn solver_witness_with_exhausted_replay_cannot_claim_confirmation() {
    let src = "fn f(x: u32) -> u32 ensures |out| out != x { x }";
    for (steps, confirmed) in [(0, false), (1, false), (4, true)] {
        let cfg = LadderConfig {
            max_eval_steps: steps,
            max_random: 0,
            max_bounded_cases: 0,
            ..Default::default()
        };
        let report = verify_function_source(src, "f", None, None, &cfg).expect("valid source");
        let Verdict::Counterexample {
            kind,
            replay_confirmed,
            detail,
            minimized_from,
            ..
        } = &report.verdict
        else {
            panic!("{report:?}");
        };
        assert_eq!(*kind, FailureKind::PostconditionViolated);
        assert_eq!(*replay_confirmed, confirmed);
        if !confirmed {
            assert_eq!(report.step_reached, LadderStep::Solver);
            assert!(report.smt_query.is_some());
            assert!(detail.contains("replay incomplete"));
            assert!(minimized_from.is_none());
        }
    }
}

#[test]
fn division_by_zero_still_reports_a_confirmed_failure_in_its_original_context() {
    for (source, expected) in [
        (
            "fn f(x: u32) -> u32 requires 1u32 / x == x { x }",
            FailureKind::ContractTrap,
        ),
        (
            "fn f(x: u32) -> u32 ensures |out| 1u32 / out == x { x }",
            FailureKind::ContractTrap,
        ),
        (
            "fn f(x: u32) -> u32 { 1u32 / x }",
            FailureKind::DivideByZero,
        ),
    ] {
        let cfg = LadderConfig {
            examples: vec![inputs().to_vec()],
            run_solver: false,
            ..Default::default()
        };
        let report = verify_function_source(source, "f", None, None, &cfg).expect("valid source");
        let Verdict::Counterexample {
            kind,
            replay_confirmed,
            ..
        } = report.verdict
        else {
            panic!("{report:?}");
        };
        assert_eq!(kind, expected);
        assert!(replay_confirmed);
    }
}
