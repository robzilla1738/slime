//! A partial quantified contract must stay distinguishable from a real bad index.
use slime_verify::{
    eval::{eval_call, EvalOutcome},
    lower_source, run_ladder, FailureKind, LadderConfig, LadderStep, PointerBits, Value, Verdict,
};

#[test]
fn exact_step_boundary_in_quantifiers_keeps_the_original_failure_kind() {
    for bits in [PointerBits::W32, PointerBits::W64] {
        for (end, expect) in [
            (
                "exists(k, 0usize, xs.len(), xs[k] == 20u32)",
                FailureKind::PostconditionViolated,
            ),
            ("xs[xs.len()] == 0u32", FailureKind::ContractTrap),
        ] {
            let src = format!(
                "fn scan(xs: [u32]) -> usize
                requires forall(i,0usize,xs.len(),xs[i] < 10u32)
                ensures |out| {end}
                {{ xs.len() }}"
            );
            let p = lower_source(&src, "scan", bits, None).expect("quantified slice");
            let args = vec![Value::Slice(
                (0..8)
                    .map(|i| Value::int(false, 32, i, false).expect("small u32"))
                    .collect(),
            )];
            let mut first = None;
            for limit in 0..=400 {
                let EvalOutcome::Failed(failure) = eval_call(&p, &args, limit) else {
                    panic!("expected failure")
                };
                if failure.kind == FailureKind::StepLimitExceeded {
                    continue;
                }
                assert_eq!(failure.kind, expect, "{end} {limit}");
                first = Some(limit);
                break;
            }
            let first = first.expect("reachable failure");
            let incomplete = LadderConfig {
                examples: vec![args.clone()],
                run_solver: false,
                max_eval_steps: 0,
                ptr_bits: bits,
                max_random: 4,
                max_bounded_cases: 4,
                ..Default::default()
            };
            assert!(matches!(
                run_ladder(&p, None, &incomplete).verdict,
                Verdict::Unknown { .. }
            ));
            let complete = LadderConfig {
                max_eval_steps: first,
                ..incomplete
            };
            let report = run_ladder(&p, None, &complete);
            assert_eq!(report.step_reached, LadderStep::Example);
            assert!(
                matches!(report.verdict,Verdict::Counterexample{kind,replay_confirmed:true,..} if kind==expect)
            );
        }
    }
}
