//! Evaluation exhaustion while checking requires and ensures must stay inconclusive.
use slime_verify::{verify_function_source, LadderConfig, Verdict};

#[test]
fn a_contract_budget_cannot_refute_a_true_identity() {
    for contract in ["requires x >= 0u32", "ensures |out| out == x"] {
        let src = format!("fn id(x: u32) -> u32 {contract} {{ x }}");
        for max_eval_steps in 0..=5 {
            let config = LadderConfig {
                max_eval_steps,
                max_random: 0,
                max_bounded_cases: 0,
                ..Default::default()
            };
            let report =
                verify_function_source(&src, "id", None, None, &config).expect("valid contract");
            assert!(
                !matches!(report.verdict, Verdict::Counterexample { .. }),
                "{contract}, {max_eval_steps} steps: {:?}",
                report.verdict
            );
        }
    }
}
