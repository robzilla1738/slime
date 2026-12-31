//! A failed model-free solver process cannot certify an impossible precondition.
#![cfg(unix)]

use slime_verify::{lower_source, verify_with_smt, PointerBits, SmtConfig, SmtOutcome};

#[test]
fn failed_vacuity_process_cannot_report_a_proof_from_its_first_line() {
    let source = "fn f(x: u8) -> u8 requires x < 10u8 ensures |out| out == x { x }";
    let program = lower_source(source, "f", PointerBits::W64, None).expect("valid contract");
    let solver = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/c15_failed_reply.sh"
    );
    let result = verify_with_smt(
        &program,
        &SmtConfig {
            z3_bin: Some(solver.into()),
            ..Default::default()
        },
    );
    let SmtOutcome::Unknown { reason, query } = result else {
        panic!("expected inconclusive solver exit, got {result:?}");
    };
    assert!(
        reason.contains("failed to finish the second query"),
        "{reason}"
    );
    assert!(query.contains("(check-sat)") && !query.contains("(get-model)"));
}
