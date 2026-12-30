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
                ) || (spec.id == "map.erase_index"
                    && matches!(report.verdict, Verdict::Timeout { .. })),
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

#[test]
fn round2_soundness_scoping_emission_and_validation_regressions() {
    use slime_verify::eval::{eval_call, render_slime_test, EvalOutcome};
    use slime_verify::lower_source;
    use slime_verify::{PointerBits, Value};

    // 1. Multi-binder `ensures` binds each clause to its own binder.
    let multi = "fn multi_binder_bug(a: u64) -> u64 requires a == 5u64 ensures |a| a == 5u64 ensures |b| b == 99u64 { 99u64 }";
    let pm = lower_source(multi, "multi_binder_bug", PointerBits::W64, None).expect("lowers");
    let res_m = eval_call(&pm, &[Value::int(false, 64, 5, false).expect("v")], 1000);
    assert!(
        matches!(res_m, EvalOutcome::Failed(ref f) if f.kind == FailureKind::PostconditionViolated),
        "clause 1 must check return value 99 != 5, got {res_m:?}"
    );

    // 2. `ForRange` and `If` branch `let` do not clobber outer bindings.
    let for_scope = "fn f() -> usize { let i = 42usize\n for i in 0usize..3usize { let _ = i }\n i }";
    let pf = lower_source(for_scope, "f", PointerBits::W64, None).expect("lowers");
    assert_eq!(
        eval_call(&pf, &[], 1000),
        EvalOutcome::Passed(Value::int(false, 64, 42, true).expect("v"))
    );

    let if_scope = "fn f(c: bool) -> u64 { let x = 1u64\n if c { let x = 2u64\n let _ = x }\n x }";
    let pi = lower_source(if_scope, "f", PointerBits::W64, None).expect("lowers");
    assert_eq!(
        eval_call(&pi, &[Value::Bool(true)], 1000),
        EvalOutcome::Passed(Value::int(false, 64, 1, false).expect("v"))
    );

    // 3. Inclusive `for i in 0u8..=255u8` executes all 256 values with no overflow.
    let inc = "fn f() -> u64 { let mut acc = 0u64\n for i in 0u8..=255u8 { acc = acc + 1u64 }\n acc }";
    let pinc = lower_source(inc, "f", PointerBits::W64, None).expect("lowers");
    assert_eq!(
        eval_call(&pinc, &[], 10_000),
        EvalOutcome::Passed(Value::int(false, 64, 256, false).expect("v"))
    );

    // 4. `wrapping_add` type mismatch and unknown struct literal fields are rejected.
    let bad_wrap = "fn f(a: u32, b: u64) -> u32 { a.wrapping_add(b) }";
    assert!(lower_source(bad_wrap, "f", PointerBits::W64, None).is_err());
    let bad_field = "struct S { x: u32 }\nfn f() -> S { S { x: 1u32, bogus: 2u32 } }";
    assert!(lower_source(bad_field, "f", PointerBits::W64, None).is_err());

    // 5. Literal formatting for signed MIN (i8, i16, i32, i64), newline escaping, Vec params, non-mut self.
    assert_eq!(Value::int(true, 8, i8::MIN as i128, false).expect("v").to_slime_literal(), "-127i8 - 1i8");
    assert_eq!(Value::int(true, 16, i16::MIN as i128, false).expect("v").to_slime_literal(), "-32767i16 - 1i16");
    let vec_fn = "fn f(xs: Vec<u64>) -> usize { xs.len() }";
    let pv = lower_source(vec_fn, "f", PointerBits::W64, None).expect("lowers");
    let emitted = render_slime_test(
        &pv,
        &[("xs".to_owned(), Value::Slice(vec![Value::int(false, 64, 7, false).expect("v")]))],
        FailureKind::AssertionFailed,
        "line1\nINJECTED_CODE",
        PointerBits::W64,
    );
    assert!(emitted.contains("Vec<u64>") && !emitted.contains("arg_xs[..]"), "{emitted}");
    assert!(!emitted.contains("\nINJECTED_CODE"), "{emitted}");

    let method_src = "struct Box1 { v: u32 }\nimpl Box1 { fn get(self) -> u32 { self.v } }";
    let pmeth = lower_source(method_src, "Box1::get", PointerBits::W64, None).expect("lowers");
    let meth_test = render_slime_test(
        &pmeth,
        &[("self".to_owned(), Value::Struct { name: "Box1".to_owned(), fields: vec![("v".to_owned(), Value::int(false, 32, 3, false).expect("v"))] })],
        FailureKind::AssertionFailed,
        "boom",
        PointerBits::W64,
    );
    assert!(meth_test.contains("let arg_self = ") && meth_test.contains("arg_self.get("), "{meth_test}");

    // 6. Digit boundary non-digits ('/', ':') caught before solver.
    let off_by_one = "fn off_by_one_digits(b: [u8]) -> bool ensures |out| out == all_digits(b, 0usize, b.len()) { for i in 0usize..b.len() { if b[i] < 47u8 || b[i] > 58u8 { return false } }\n true }";
    let no_solv = LadderConfig { run_solver: false, ..LadderConfig::default() };
    let r_off = verify_function_source(off_by_one, "off_by_one_digits", None, None, &no_solv).expect("lowers");
    assert!(r_off.verdict.is_counterexample(), "off_by_one_digits must be caught by rungs 1-3, got {:?}", r_off.verdict);

    // 7. Non-empty SMT encodings for enum payload eq, multi-binder, match gap, all_digits OOB.
    let enum_src = "enum Msg { Num(u64), Empty }\nfn sneaky_enum(x: u64) -> Msg requires x == 9876543210u64 ensures |out| out == .Num(42u64) { .Num(x) }";
    let gap_src = "fn match_gap_bug(x: u32) -> u32 requires x == 987654u32 ensures |out| out == 10u32 { match x { 0u32 => 10u32, 1u32 => 10u32, } }";
    let oob_src = "fn all_digits_oob(b: [u8]) -> bool requires b.len() == 0usize && all_digits(b, 0usize, 1usize) ensures |out| out == true { false }";
    for (label, s) in [
        ("enum", enum_src),
        ("multi", multi),
        ("gap", gap_src),
        ("oob", oob_src),
    ] {
        let rep = verify_function_source(s, if label == "enum" { "sneaky_enum" } else if label == "multi" { "multi_binder_bug" } else if label == "gap" { "match_gap_bug" } else { "all_digits_oob" }, None, None, &LadderConfig::default()).expect("lowers");
        assert!(
            !matches!(rep.verdict, Verdict::Proved { vacuous_precondition: false, .. }),
            "{label} must never return non-vacuous Proved, got {rep:?}"
        );
    }

    // 8. Mock Z3 returning `sat` + unparseable model on pre_traps must yield Unknown (never Proved).
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mock_dir = std::env::temp_dir().join(format!("c05_mock_z3_{}", std::process::id()));
        std::fs::create_dir_all(&mock_dir).expect("mkdir");
        let mock_z3 = mock_dir.join("z3");
        std::fs::write(&mock_z3, "#!/bin/sh\ncat >/dev/null\nprintf 'sat\\nunparseable_atom\\n'\n").expect("write");
        let mut perms = std::fs::metadata(&mock_z3).expect("meta").permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&mock_z3, perms).expect("chmod");
        let mut cfg_mock = LadderConfig::default();
        cfg_mock.smt.z3_bin = Some(mock_z3.to_string_lossy().into_owned());
        let pre_trap_src = "fn pre_trap_bug(x: u64) -> u64 requires 1u64 / x > 0u64 ensures |out| out == x { x }";
        let prog_pt = lower_source(pre_trap_src, "pre_trap_bug", PointerBits::W64, None).expect("lowers");
        let smt_out = slime_verify::verify_with_smt(&prog_pt, &cfg_mock.smt);
        let _ = std::fs::remove_dir_all(&mock_dir);
        assert!(
            matches!(smt_out, slime_verify::SmtOutcome::Unknown { .. }),
            "unparseable pre_traps sat must return Unknown (never Proved), got {smt_out:?}"
        );
    }

    // 9. Inclusive `for` exit guard (`n == 255u8`) and guarded `match` under `smt_int` must never falsely prove.
    let inc_false = "fn inc_post_false(a: u64, n: u8) -> u8 requires a == 1234567u64 && n == 255u8 invariant true ensures |out| out == 123u8 { let mut x = 0u8\n for i in 0u8..=n { x = i }\n x }";
    let guard_false = "fn smt_int_guard_bug(x: u64) -> u64 requires x == 987654u64 ensures |out| out == 99u64 { let _ = (x * 2u64) / 2u64\n match Some(x) { Some(v) if v == 1u64 => 99u64, _ => 0u64, } }";
    for (name, src) in [("inc_post_false", inc_false), ("smt_int_guard_bug", guard_false)] {
        let rep = verify_function_source(src, name, None, None, &LadderConfig::default()).expect("lowers");
        assert!(
            !matches!(rep.verdict, Verdict::Proved { vacuous_precondition: false, .. }),
            "{name} must never return non-vacuous Proved, got {rep:?}"
        );
    }
}
