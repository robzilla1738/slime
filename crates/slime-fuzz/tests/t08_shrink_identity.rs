#![allow(clippy::unwrap_used)]

//! Failing-first T08 tests verifying that `slime-fuzz`'s shrinker preserves
//! diagnostic identity and the exact first mismatching observation instead of
//! accepting any failure sharing the coarse prefix before `:`.

use slime_fuzz::model::{
    render_program, ExpectedDiagnostic, Oracle, Section, SectionKind,
};
use slime_fuzz::runner::{Engine, Observation, ProgramVerdict, Verdict};
use slime_fuzz::shrink::failure_signature;

#[test]
fn failure_signature_distinguishes_first_stdout_mismatch_section_and_value() {
    let orig = Observation {
        engine: Engine::Vm,
        passed: false,
        ms: 1.0,
        detail: "stdout mismatch: expected \"alpha=1\\nbeta=2\\n\", got \"alpha=99\\nbeta=2\\n\""
            .into(),
    };
    let same_first_after_prefix_removed = Observation {
        engine: Engine::Vm,
        passed: false,
        ms: 1.0,
        detail: "stdout mismatch: expected \"alpha=1\\n\", got \"alpha=99\\n\"".into(),
    };
    let drifted_section = Observation {
        engine: Engine::Vm,
        passed: false,
        ms: 1.0,
        detail: "stdout mismatch: expected \"beta=2\\n\", got \"beta=77\\n\"".into(),
    };
    let drifted_value = Observation {
        engine: Engine::Vm,
        passed: false,
        ms: 1.0,
        detail: "stdout mismatch: expected \"alpha=1\\n\", got \"alpha=42\\n\"".into(),
    };

    assert_eq!(
        failure_signature(&orig.detail),
        failure_signature(&same_first_after_prefix_removed.detail)
    );
    assert_ne!(
        failure_signature(&orig.detail),
        failure_signature(&drifted_section.detail),
        "must reject drift to a different mismatching section"
    );
    assert_ne!(
        failure_signature(&orig.detail),
        failure_signature(&drifted_value.detail),
        "must reject drift to a different actual value on the same section"
    );
}

#[test]
fn failure_signature_distinguishes_diagnostic_codes_and_ignores_line_shift() {
    let d1 = "diagnostic mismatch: expected [ExpectedDiagnostic { code: \"E0407\", line: 12 }], got [ExpectedDiagnostic { code: \"E0404\", line: 12 }]";
    let d1_shifted = "diagnostic mismatch: expected [ExpectedDiagnostic { code: \"E0407\", line: 5 }], got [ExpectedDiagnostic { code: \"E0404\", line: 5 }]";
    let d2 = "diagnostic mismatch: expected [ExpectedDiagnostic { code: \"E0407\", line: 5 }], got [ExpectedDiagnostic { code: \"E0409\", line: 5 }]";
    let d3 = "run diagnostics missing E0407:12";
    let d3_shifted = "run diagnostics missing E0407:4";
    let d4 = "run diagnostics missing E0404:4";

    assert_eq!(failure_signature(d1), failure_signature(d1_shifted));
    assert_ne!(failure_signature(d1), failure_signature(d2));
    assert_eq!(failure_signature(d3), failure_signature(d3_shifted));
    assert_ne!(failure_signature(d3), failure_signature(d4));

    let t1 = "expected trap BOUNDS, got stderr: trap DivideByZero (3)";
    let t2 = "expected trap BOUNDS, got stderr: trap Overflow (2)";
    assert_ne!(failure_signature(t1), failure_signature(t2));

    let t_panic = "expected trap OutOfBounds, got stderr: error: /tmp/run_E0/main.slime:3:1: Panic";
    let t_step = "expected trap OutOfBounds, got stderr: error: /tmp/run_E0/main.slime:3:1: StepLimit";
    let t_cap = "expected trap OutOfBounds, got stderr: error: /tmp/run_E0/main.slime:3:1: MissingCapability";
    assert_ne!(failure_signature(t_panic), failure_signature(t_step));
    assert_ne!(failure_signature(t_panic), failure_signature(t_cap));
    assert_eq!(failure_signature(t_panic).detail, "OutOfBounds|got=Panic");
    assert_eq!(failure_signature(t_step).detail, "OutOfBounds|got=StepLimit");
    assert_eq!(
        failure_signature(t_cap).detail,
        "OutOfBounds|got=MissingCapability"
    );

    // Control: sanity check rendered reject program shifts line cleanly.
    let s1 = Section {
        name: "pad".into(),
        features: vec![],
        items: "fn pad() -> i64 { 1i64 }\n".into(),
        kind: SectionKind::Value {
            function: "pad".into(),
            value: 1,
        },
    };
    let s2 = Section {
        name: "rej".into(),
        features: vec![],
        items: "fn bad() {\n  let x = 1\n}\n".into(),
        kind: SectionKind::Reject {
            expected: vec![slime_fuzz::model::RejectExpectation {
                code: "E0407",
                line_in_items: 2,
                marker: "let x = 1",
            }],
            check_run: true,
        },
    };
    let p_full = render_program(1, 1, vec![s1, s2.clone()]).unwrap();
    let p_min = render_program(1, 1, vec![s2]).unwrap();
    let Oracle::Reject {
        diagnostics: df, ..
    } = p_full.oracle
    else {
        panic!("expected reject");
    };
    let Oracle::Reject {
        diagnostics: dm, ..
    } = p_min.oracle
    else {
        panic!("expected reject");
    };
    assert_eq!(df[0].code, "E0407");
    assert_eq!(dm[0].code, "E0407");
    assert!(dm[0].line < df[0].line);
    let _ = (ProgramVerdict {
        program_id: 1,
        mode: p_min.mode,
        observations: vec![],
        verdict: Verdict::Pass,
    }, ExpectedDiagnostic { code: "E0407".into(), line: 1 });
}
