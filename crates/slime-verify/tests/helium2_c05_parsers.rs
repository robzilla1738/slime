//! Helium 2 C05/S05 tests: formal trap-freedom proofs & mutated negative controls
//! for HTTP chunked, HTTP/3 varint/framing, and QPACK parsers.

use std::path::Path;

use slime_verify::targets::run_target_by_id;
use slime_verify::{FailureKind, LadderConfig, LadderStep, Verdict};

fn repo_root() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[test]
fn c05_http_chunked_h3_and_qpack_positive_proofs() {
    let root = repo_root();
    let cfg = LadderConfig::default();
    let ids = [
        "parser.http_chunked_step_guarded",
        "parser.h3_decode_varint",
        "parser.h3_frame_bounds",
        "parser.qpack_decode_ric",
        "parser.qpack_prefix_int",
        "parser.qpack_static_index",
    ];
    for id in ids {
        let (spec, report) = run_target_by_id(&root, id, &cfg)
            .unwrap_or_else(|e| panic!("target `{id}` failed to run: {e}"));
        assert!(!spec.expect_failure);
        assert_eq!(
            report.step_reached,
            LadderStep::Solver,
            "target `{id}` did not reach solver: {report:?}"
        );
        assert!(
            matches!(
                report.verdict,
                Verdict::Proved {
                    vacuous_precondition: false,
                    termination_proved: true
                }
            ),
            "target `{id}` did not produce non-vacuous terminating proof: {:?}",
            report.verdict
        );
    }
}

#[test]
fn c05_http_chunked_h3_and_qpack_negative_controls() {
    let root = repo_root();
    let cfg = LadderConfig::default();
    let cases = [
        ("control_fail.http_chunked_ready_overflow", Some(FailureKind::Overflow)),
        ("control_fail.http_chunked_step_overflow", Some(FailureKind::Overflow)),
        ("control_fail.h3_decode_varint_oob", Some(FailureKind::IndexOutOfBounds)),
        ("control_fail.h3_frame_bounds_overflow", Some(FailureKind::Overflow)),
        ("control_fail.qpack_decode_ric_overflow", Some(FailureKind::Overflow)),
        ("control_fail.qpack_prefix_int_shift_overflow", None),
    ];
    for (id, expected_kind) in cases {
        let (spec, report) = run_target_by_id(&root, id, &cfg)
            .unwrap_or_else(|e| panic!("control `{id}` failed to run: {e}"));
        assert!(spec.expect_failure);
        match &report.verdict {
            Verdict::Counterexample {
                kind,
                witness,
                replay_confirmed,
                ..
            } => {
                if let Some(exp) = expected_kind {
                    assert_eq!(*kind, exp, "control `{id}` wrong failure kind");
                } else {
                    assert!(
                        matches!(*kind, FailureKind::Overflow | FailureKind::ShiftOutOfRange),
                        "control `{id}` expected Overflow or ShiftOutOfRange, got {kind:?}"
                    );
                }
                let has_symbolic_slice = witness
                    .iter()
                    .any(|(_, v)| matches!(v, slime_verify::Value::SymbolicSlice { .. }));
                if !has_symbolic_slice {
                    assert!(
                        *replay_confirmed,
                        "control `{id}` counterexample did not replay: kind={kind:?} witness={witness:?}"
                    );
                }
            }
            other => panic!("control `{id}` expected counterexample, got {other:?}"),
        }
    }
}
