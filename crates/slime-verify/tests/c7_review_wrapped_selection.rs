//! Wrapped indices and quantified array reads must preserve proofs and failures.
use slime_verify::{
    lower_source, verify_with_smt, FailureKind, PointerBits, SmtConfig, SmtOutcome, Value,
};

const SELECT: &str = r#"
fn pick(values: [u32], slot: usize) -> u32
    requires values.len() == 2usize && slot < 2usize
    requires forall(i, 0usize, values.len(), values[i] == i.to_u32())
    ensures |out| out == 1u32 - slot.to_u32()
{
    let previous = slot.wrapping_sub(1usize)
    let i = if previous < 2usize { previous } else { 1usize }
    values[i]
}
"#;

#[test]
fn wrapped_selection_preserves_the_bad_branch() {
    for width in [PointerBits::W32, PointerBits::W64] {
        let good = lower_source(SELECT, "pick", width, None).expect("valid selection");
        let proved = verify_with_smt(&good, &SmtConfig::default());
        assert!(
            matches!(
                proved,
                SmtOutcome::Proved {
                    vacuous_precondition: false,
                    termination_proved: true,
                    ..
                }
            ),
            "{proved:?}"
        );
        let bad_source = SELECT.replace("else { 1usize }", "else { 0usize }");
        let bad = lower_source(&bad_source, "pick", width, None).expect("invalid selection");
        let counterexample = verify_with_smt(&bad, &SmtConfig::default());
        let SmtOutcome::Counterexample {
            kind: FailureKind::PostconditionViolated,
            witness,
            ..
        } = &counterexample
        else {
            panic!("expected postcondition counterexample, got {counterexample:?}");
        };
        assert!(
            witness
                .iter()
                .any(|(name, value)| name == "slot" && matches!(value, Value::Int { val: 0, .. })),
            "{witness:?}"
        );
        let exhausted = SmtConfig {
            timeout_ms: 0,
            ..Default::default()
        };
        assert!(matches!(
            verify_with_smt(&bad, &exhausted),
            SmtOutcome::Timeout { .. }
        ));
    }
}
