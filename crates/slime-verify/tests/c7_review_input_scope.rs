//! A loop's mutations cannot make the contract on its incoming arguments vacuous.
use slime_verify::{verify_function_source, LadderConfig, Verdict};

fn check(requirement: &str, ensures: &str) -> Verdict {
    let source = format!(
        "fn count(mut i: u64, n: u64) -> u64
         requires {requirement}
         invariant i <= n
         decreases n - i
         ensures |out| {ensures}
         {{ while i < n {{ i = i + 1u64 }}
           (i * 2u64) / 2u64 }}"
    );
    let result = verify_function_source(&source, "count", None, None, &LadderConfig::default())
        .expect("well-formed countdown");
    assert!(result.total_elapsed_ms <= 10_000);
    result.verdict
}

#[test]
fn postcondition_and_loop_updates_cannot_change_initial_feasibility() {
    assert_eq!(
        check("i < n && n <= 8u64", "out == n"),
        Verdict::Proved {
            vacuous_precondition: false,
            termination_proved: true
        }
    );
    assert_eq!(
        check("i < n && n == 0u64", "out != n"),
        Verdict::Proved {
            vacuous_precondition: true,
            termination_proved: true
        }
    );
    assert!(matches!(
        check("i < n && n <= 8u64", "out != n"),
        Verdict::Counterexample {
            replay_confirmed: true,
            ..
        }
    ));
}
