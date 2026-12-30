//! Independent blind adversarial review tests for T08 (`slime-fuzz`).

use slime_fuzz::generate::generate_positive;
use slime_fuzz::shrink::{failure_signature, shrink_sections};

#[test]
fn failure_signature_distinguishes_stdout_containing_got_separator() {
    let d1 = "stdout mismatch: expected \"msg=a\\\", got \\\"b\", got \"msg=c\"";
    let d2 = "stdout mismatch: expected \"msg=a\\\", got \\\"b\", got \"msg=d\"";
    assert_ne!(
        failure_signature(d1),
        failure_signature(d2),
        "expected text containing `\", got \"` must not confuse failure_signature"
    );
}

#[test]
fn failure_signature_distinguishes_unlisted_traps_with_e0_in_path() {
    let d1 = "expected trap OutOfBounds, got stderr: error: /tmp/run_E0/main.slime:3:1: Panic";
    let d2 = "expected trap OutOfBounds, got stderr: error: /tmp/run_E0/main.slime:3:1: StepLimit";
    assert_ne!(
        failure_signature(d1),
        failure_signature(d2),
        "path component `E0` must not mask distinct trap names (Panic vs StepLimit)"
    );
}

#[test]
fn failure_signature_handles_numeric_traps_and_line_shifts() {
    let t6 = "expected trap OutOfBounds, got stderr: runtime error: trap 6";
    let t7 = "expected trap OutOfBounds, got stderr: runtime error: trap 7";
    assert_ne!(failure_signature(t6), failure_signature(t7));

    let diag1 = "diagnostic mismatch: expected [Diagnostic { code: \"E0404\", line: 20 }], got [Diagnostic { code: \"E0405\", line: 20 }]";
    let diag2 = "diagnostic mismatch: expected [Diagnostic { code: \"E0404\", line: 7 }], got [Diagnostic { code: \"E0405\", line: 7 }]";
    let diag3 = "diagnostic mismatch: expected [Diagnostic { code: \"E0404\", line: 7 }], got [Diagnostic { code: \"E0407\", line: 7 }]";
    assert_eq!(failure_signature(diag1), failure_signature(diag2));
    assert_ne!(failure_signature(diag1), failure_signature(diag3));
}

#[test]
fn failure_signature_preserves_first_stdout_mismatch_after_prefix_removal() {
    let full = "stdout mismatch: expected \"s0=1\\ns1=2\\ns2=3\\n\", got \"s0=1\\ns1=9\\ns2=3\\n\"";
    let shrunk = "stdout mismatch: expected \"s1=2\\ns2=3\\n\", got \"s1=9\\ns2=3\\n\"";
    let drifted = "stdout mismatch: expected \"s1=2\\ns2=3\\n\", got \"s1=8\\ns2=3\\n\"";
    assert_eq!(failure_signature(full), failure_signature(shrunk));
    assert_ne!(failure_signature(full), failure_signature(drifted));
}

#[test]
fn shrink_sections_interaction_pair_and_non_failing_control() {
    let prog = generate_positive(42, 42).expect("generate positive");
    assert!(prog.sections.len() >= 4);

    // Non-failing input must report reproduced=false and remove 0 sections.
    let noop = shrink_sections(&prog, |_| false);
    assert!(!noop.reproduced);
    assert_eq!(noop.removed, 0);

    // Failure requires BOTH first and last original section name.
    let first = prog.sections.first().expect("first section").name.clone();
    let last = prog.sections.last().expect("last section").name.clone();
    let res = shrink_sections(&prog, |cand| {
        cand.sections.iter().any(|s| s.name == first)
            && cand.sections.iter().any(|s| s.name == last)
    });
    assert!(res.reproduced);
    assert_eq!(res.program.sections.len(), 2);
    assert_eq!(res.program.sections[0].name, first);
    assert_eq!(res.program.sections[1].name, last);
}
