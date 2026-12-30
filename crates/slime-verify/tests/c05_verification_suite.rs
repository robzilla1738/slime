//! Comprehensive proof, soundness, honesty, and regression-emission tests for `slime-verify` (C05).

use std::path::Path;

use slime_verify::{
    run_all_targets, verify_function_source, FailureKind, LadderConfig, LadderStep, Verdict,
};

#[test]
fn all_repository_targets_and_controls_finish_within_10_seconds() {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let cfg = LadderConfig::default();
    let results = run_all_targets(&repo_root, &cfg).expect("all targets lower and execute");
    assert!(results.len() >= 15);
    for (spec, report) in results {
        assert!(
            report.total_elapsed_ms <= 10_000,
            "target `{}` exceeded 10s cap: {} ms",
            spec.id,
            report.total_elapsed_ms
        );
        if spec.expect_failure {
            assert!(
                report.verdict.is_counterexample(),
                "expected failing control `{}` to return Counterexample, got {:?}",
                spec.id,
                report.verdict
            );
        } else {
            assert_eq!(
                report.step_reached,
                LadderStep::Solver,
                "target `{}` did not reach solver: {:?}",
                spec.id,
                report
            );
            assert!(
                matches!(
                    report.verdict,
                    Verdict::Proved {
                        vacuous_precondition: false,
                        termination_proved: true
                    }
                ),
                "expected non-vacuous total proof for `{}`, got {:?}",
                spec.id,
                report.verdict
            );
        }
    }
}

#[test]
fn catches_signed_overflow_div_shift_cast_and_negation_traps() {
    let cfg = LadderConfig::default();
    let cases = [
        (
            "add_ovf",
            "fn f(a: i32, b: i32) -> i32 ensures |out| out == out { a + b }",
            FailureKind::Overflow,
        ),
        (
            "neg_min",
            "fn f(a: i32) -> i32 ensures |out| out == out { -a }",
            FailureKind::Overflow,
        ),
        (
            "mul_min_neg1",
            "fn f(a: i64, b: i64) -> i64 ensures |out| out == out { a * b }",
            FailureKind::Overflow,
        ),
        (
            "div_min_neg1",
            "fn f(a: i64, b: i64) -> i64 requires b != 0i64 ensures |out| out == out { a / b }",
            FailureKind::DivideByZero,
        ),
        (
            "rem_min_neg1",
            "fn f(a: i64, b: i64) -> i64 requires b != 0i64 ensures |out| out == out { a % b }",
            FailureKind::DivideByZero,
        ),
        (
            "shl_oob",
            "fn f(a: u32, s: u32) -> u32 ensures |out| out == out { a << s }",
            FailureKind::ShiftOutOfRange,
        ),
        (
            "shr_neg",
            "fn f(a: u32, s: i32) -> u32 requires s < 32i32 ensures |out| out == out { a >> s }",
            FailureKind::ShiftOutOfRange,
        ),
        (
            "cast_neg_to_u64",
            "fn f(a: i32) -> u64 ensures |out| out == out { a.to_u64() }",
            FailureKind::CastOverflow,
        ),
    ];

    for (label, src, expected) in cases {
        let rep = verify_function_source(src, "f", None, None, &cfg)
            .unwrap_or_else(|e| panic!("{label}: {e}"));
        match &rep.verdict {
            Verdict::Counterexample {
                kind,
                replay_confirmed,
                emitted_test,
                ..
            } => {
                assert_eq!(*kind, expected, "{label}: wrong failure kind");
                assert!(*replay_confirmed, "{label}: witness must replay concretely");
                assert!(emitted_test.contains("test "), "{label}: missing emitted test");
            }
            other => panic!("{label}: expected counterexample, got {other:?}"),
        }
    }
}

#[test]
fn detects_contract_traps_vacuous_preconditions_and_forall_oob() {
    let cfg = LadderConfig::default();

    let trap_pre = "fn f(x: u64) -> u64 requires 1u64 / x > 0u64 ensures |out| out == x { x }";
    let r1 = verify_function_source(trap_pre, "f", None, None, &cfg).expect("lowers");
    assert!(
        matches!(
            r1.verdict,
            Verdict::Counterexample {
                kind: FailureKind::ContractTrap,
                replay_confirmed: true,
                ..
            }
        ),
        "expected ContractTrap, got {:?}",
        r1.verdict
    );

    let vacuous = "fn f(x: u64) -> u64 requires x > 10u64 && x < 5u64 ensures |out| out == 999u64 { x }";
    let r2 = verify_function_source(vacuous, "f", None, None, &cfg).expect("lowers");
    assert_eq!(
        r2.verdict,
        Verdict::Proved {
            vacuous_precondition: true,
            termination_proved: true
        }
    );

    let oob_q = "fn f(s: [i64]) -> usize requires forall(i, 0usize, s.len() + 1usize, s[i] >= 0i64) ensures |out| out == 0usize { 0usize }";
    let r3 = verify_function_source(oob_q, "f", None, None, &cfg).expect("lowers");
    assert!(
        matches!(r3.verdict, Verdict::Counterexample { .. }),
        "expected forall OOB counterexample, got {:?}",
        r3.verdict
    );
}

#[test]
fn honest_status_for_unannotated_loop_bad_invariant_no_solver_and_missing_z3() {
    // 1. Unbounded loop without invariant must NOT be claimed proved.
    let no_inv = "fn f(n: u64) -> u64 ensures |out| out == n { let mut i = 0u64\n while i < n { i = i + 1u64 }\n i }";
    let r1 = verify_function_source(no_inv, "f", None, None, &LadderConfig::default()).expect("lowers");
    assert!(
        matches!(r1.verdict, Verdict::Unsupported { .. }),
        "unbounded loop without invariant must be Unsupported, got {:?}",
        r1.verdict
    );

    // 2. Non-terminating loop with `invariant true` and no `decreases` must NOT report termination_proved=true.
    let no_dec = "fn f(n: u64) -> u64 invariant n == n ensures |out| out == n { let mut i = 0u64\n while i < n { i = i }\n n }";
    let r2 = verify_function_source(no_dec, "f", None, None, &LadderConfig::default()).expect("lowers");
    match r2.verdict {
        Verdict::Proved {
            termination_proved, ..
        } => assert!(!termination_proved, "non-terminating loop must not prove termination"),
        Verdict::Counterexample { .. } => {}
        other => panic!("unexpected verdict for non-terminating loop: {other:?}"),
    }

    // 3. Bad decreases measure must fail termination.
    let bad_dec = "fn f(mut i: u64, n: u64) -> u64 requires i <= n invariant i <= n decreases 0u64 ensures |out| out == n { while i < n { i = i + 1u64 }\n i }";
    let r3 = verify_function_source(bad_dec, "f", None, None, &LadderConfig::default()).expect("lowers");
    assert!(
        matches!(
            r3.verdict,
            Verdict::Counterexample {
                kind: FailureKind::TerminationViolated,
                ..
            }
        ),
        "bad decreases must fail TerminationViolated, got {:?}",
        r3.verdict
    );

    // 4. --no-solver stops at BoundedExhaustive and never claims Proved.
    let valid = "fn f(lo: u64, hi: u64) -> u64 requires lo <= hi ensures |out| out >= lo && out <= hi { lo + (hi - lo) / 2u64 }";
    let no_solv = LadderConfig {
        run_solver: false,
        ..LadderConfig::default()
    };
    let r4 = verify_function_source(valid, "f", None, None, &no_solv).expect("lowers");
    assert_eq!(r4.step_reached, LadderStep::BoundedExhaustive);
    assert!(matches!(r4.verdict, Verdict::BoundedPass { .. }));

    // 5. Missing z3 binary reports SolverUnavailable honestly.
    let mut missing_z3 = LadderConfig::default();
    missing_z3.smt.z3_bin = Some("/nonexistent/path/to/z3".to_owned());
    let r5 = verify_function_source(valid, "f", None, None, &missing_z3).expect("lowers");
    assert_eq!(r5.step_reached, LadderStep::Solver);
    assert!(matches!(r5.verdict, Verdict::SolverUnavailable { .. }));

    // 6. Proved midpoint succeeds with full solver proof.
    let r6 = verify_function_source(valid, "f", None, None, &LadderConfig::default()).expect("lowers");
    assert_eq!(
        r6.verdict,
        Verdict::Proved {
            vacuous_precondition: false,
            termination_proved: true
        }
    );
}
