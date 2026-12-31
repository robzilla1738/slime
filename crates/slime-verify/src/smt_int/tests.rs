use super::{run_z3_raw, IntEnc, Query, Z3RawStatus};
use crate::{lower_source, PointerBits};

fn encode(source: &str) -> Query {
    let program = lower_source(source, "sample", PointerBits::W64, None).expect("lower contract");
    IntEnc::new(&program)
        .encode_fn(&program.target)
        .expect("encode contract")
}

fn solve(script: &str) -> Z3RawStatus {
    let z3 = std::env::var("SLIME_Z3_BIN").unwrap_or_else(|_| "z3".into());
    run_z3_raw(&z3, script, 2_000)
}

#[test]
fn vacuity_depends_on_inputs_even_when_the_body_mutates_an_array() {
    let plain = encode("fn sample(n: u64) -> u64 requires n > 0u64 { n }");
    let mutated = encode(
        "fn sample(n: u64) -> Vec<u64>
         requires n > 0u64
         ensures |out| out.sum() == n
         {
             let mut values: Vec<u64> = Vec.new()
             values.push(n)
             values
         }",
    );
    assert!(mutated.render(&mutated.vcs).contains("slice_sum"));
    assert_eq!(mutated.render_vacuity(), plain.render_vacuity());
    assert!(matches!(solve(&mutated.render_vacuity()), Z3RawStatus::Sat));
}

#[test]
fn vacuity_retains_input_ghost_definitions_and_quantifiers() {
    let q = encode(
        "fn sample(xs: [u64]) -> u64
         requires xs.len() == 0usize && xs.sum() > 0u64
         { 0u64 }",
    );
    // An empty sum must be zero. Dropping its recursive definition admits a false model.
    assert!(matches!(solve(&q.render_vacuity()), Z3RawStatus::Unsat));
    let quantified = encode(
        "fn sample(xs: [u64]) -> u64
         requires xs.len() == 1usize && forall(i, 0usize, xs.len(), xs[i] > 0u64) && xs[0usize] == 0u64
         { 0u64 }",
    );
    assert!(matches!(
        solve(&quantified.render_vacuity()),
        Z3RawStatus::Unsat
    ));
}

#[test]
fn input_ranges_and_broken_postconditions_still_constrain_the_solver() {
    let impossible = encode("fn sample(n: u8) -> u8 requires n > 255u8 { n }");
    assert!(matches!(
        solve(&impossible.render_vacuity()),
        Z3RawStatus::Unsat
    ));
    let broken =
        encode("fn sample(n: u64) -> u64 requires n > 0u64 ensures |out| out == n { 0u64 }");
    assert!(matches!(
        solve(&broken.render(&broken.vcs)),
        Z3RawStatus::Sat
    ));
}

#[test]
fn joint_and_individual_proofs_agree_on_vacuity() {
    use super::{verify_vcs_individually, verify_with_smt_int, SmtOutcome};
    let z3 = std::env::var("SLIME_Z3_BIN").unwrap_or_else(|_| "z3".into());
    for (predicate, expected) in [("n >= 255u8", false), ("n > 255u8", true)] {
        let source = format!(
            "fn sample(n: u8) -> u8 requires {predicate} ensures |result| result == n {{ n }}"
        );
        let program = lower_source(&source, "sample", PointerBits::W64, None).expect("lower");
        let query = encode(&source);
        for outcome in [
            verify_with_smt_int(&program, &z3, 2_000),
            verify_vcs_individually(&query, &super::ProofBudget::new(&z3, 2_000)),
        ] {
            assert!(
                matches!(
                    outcome,
                    Some(SmtOutcome::Proved { vacuous_precondition, .. })
                        if vacuous_precondition == expected
                ),
                "{predicate} got {outcome:?}"
            );
        }
    }
}

#[test]
fn exhausted_contract_budget_never_starts_a_solver() {
    let z3 = "unreachable-expired-z3";
    for source in [
        "fn sample(n: u8) -> u8 requires n > 0u8 ensures |out| out == n { n }",
        "fn sample(n: u8) -> u8 requires 1u8 / n > 0u8 ensures |out| out == n { n }",
    ] {
        let p = lower_source(source, "sample", PointerBits::W64, None).expect("lower contract");
        let outcome = super::verify_with_smt_int(&p, z3, 0);
        assert!(
            matches!(
                outcome,
                Some(super::SmtOutcome::Timeout { limit_ms: 0, .. })
            ),
            "{outcome:?}"
        );
    }
}

#[test]
fn fallback_and_vacuity_cannot_restart_the_proof_clock() {
    let q = encode("fn sample(n: u8) -> u8 requires n > 0u8 ensures |out| out == n { n }");
    let mut budget = super::ProofBudget::new("unreachable-expired-z3", 3_000);
    budget.started -= std::time::Duration::from_millis(2_500);
    assert!(budget.remaining_ms() <= 500);
    budget.started -= std::time::Duration::from_millis(500);
    assert!(matches!(
        super::verify_vcs_individually(&q, &budget),
        Some(super::SmtOutcome::Timeout {
            limit_ms: 3_000,
            ..
        })
    ));
    assert!(matches!(
        q.finish_proof(&budget, q.render(&q.vcs)),
        super::SmtOutcome::Timeout {
            limit_ms: 3_000,
            ..
        }
    ));
}
