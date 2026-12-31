use super::*;
use crate::{lower_source, PointerBits};

fn status(script: &str) -> Z3RawStatus {
    run_z3_raw(&resolve_z3_bin(None).expect("Z3 required"), script, 2_000)
}

#[test]
fn bare_universal_and_guarded_true_have_identical_proofs_and_counterexamples() {
    let p = lower_source(
        "fn sample(x: u8) -> u8 { x }",
        "sample",
        PointerBits::W64,
        None,
    )
    .expect("lower");
    let q = Encoder::new(&p).encode_function(&p.target).expect("encode");
    let cache = ParsedLeafCache::new(&q);
    for bound in [3, 4] {
        let formula = format!(
            "(forall ((i (_ BitVec 32))) (=> (bvult i (_ bv4 32)) (bvult i (_ bv{bound} 32))))"
        );
        let guarded = format!("(=> true {formula})");
        let mut queries = Vec::new();
        for formula in [formula, guarded] {
            let vc = Vc {
                kind: FailureKind::PostconditionViolated,
                detail: "guard".to_owned(),
                formula,
                decl_len: q.decls.len(),
                axiom_len: q.axioms.len(),
            };
            assert!(q.can_qf_inst(&vc, vc.decl_len));
            let delta = q
                .render_qf_inst_delta(&vc, vc.axiom_len, &cache)
                .expect("batch");
            let query = q
                .render_check_qf_inst(&vc, vc.decl_len, vc.axiom_len, 2)
                .expect("retry");
            let full =
                q.render_check_prefix(std::slice::from_ref(&vc), false, vc.decl_len, vc.axiom_len);
            for script in [&full, &query] {
                assert!(
                    matches!(
                        (bound, status(script)),
                        (3, Z3RawStatus::Sat) | (4, Z3RawStatus::Unsat)
                    ),
                    "{script}"
                );
            }
            queries.push((delta, query));
        }
        assert_eq!(queries[0], queries[1]);
    }
}

#[test]
fn negated_implication_exposes_all_guards_without_losing_counterexamples() {
    for (a, b, c) in [
        (true, true, true),
        (true, false, false),
        (false, true, false),
        (true, true, false),
    ] {
        let original = format!(
            "(set-logic QF_AUFBV)\n(assert (not (=> (and {a} true) (=> {b} {c}))))\n(check-sat)\n"
        );
        let (converted, dropped) = qf_aufbv_to_auflia(&original).expect("convert");
        assert!(!dropped);
        assert!(!converted.contains("(not (=>"), "{converted}");
        for query in [original, converted] {
            if a && b && !c {
                assert!(matches!(status(&query), Z3RawStatus::Sat));
            } else {
                assert!(matches!(status(&query), Z3RawStatus::Unsat));
            }
        }
    }
}

#[test]
fn retry_preserves_wrapped_array_constraints_and_both_verdicts() {
    for (offset, expected) in [(0, false), (1, true)] {
        let source = format!(
            "(set-logic QF_AUFBV)
(declare-const values (Array (_ BitVec 8) (_ BitVec 8)))
(declare-const i (_ BitVec 8))
(assert (= i (_ bv255 8)))
(assert (= (select values (bvadd i (_ bv1 8))) (bvsub (_ bv0 8) (_ bv1 8))))
(assert (not (= (select values (_ bv{offset} 8)) i)))
(check-sat)"
        );
        let (plain, dropped) = qf_aufbv_to_auflia(&source).expect("ordinary translation");
        let (retry, retry_dropped) =
            render_auflia(&source, AufliaCheck::Retry).expect("retry translation");
        assert!(!dropped && !retry_dropped);
        assert_eq!(
            plain.strip_suffix("(check-sat)\n").expect("ordinary check"),
            retry
                .split_once("(check-sat-using ")
                .expect("retry check")
                .0
        );
        for script in [&source, &plain, &retry] {
            assert!(matches!(
                (expected, status(script)),
                (false, Z3RawStatus::Unsat) | (true, Z3RawStatus::Sat)
            ));
        }
    }
}

#[test]
fn unsupported_implication_guard_requires_the_original_bitvector_query() {
    let script = "(set-logic QF_AUFBV)
(declare-const divisor (_ BitVec 32))
(assert (not (=> (and true (= (bvudiv (_ bv1 32) divisor) (_ bv1 32))) false)))
(check-sat)";
    assert!(qf_aufbv_to_auflia(script).is_none());
    assert!(matches!(status(script), Z3RawStatus::Sat));
}
