//! The branch selecting a write is independent from the one selecting a loop.
use slime_verify::{verify_function_source, ContractOverride, LadderConfig, LoopSpec, Verdict};

fn routed(yes: usize, no: usize) -> Verdict {
    let source = format!(
        "fn routed(mut xs: [u64], write_left: bool, take_short: bool) -> u64
         requires xs.len() == 2usize && xs[0usize] == 1u64 && xs[1usize] == 2u64
         ensures |out| forall(j, 0usize, 1usize, out == 7u64)
         {{
             if write_left {{ xs[{yes}usize] = 7u64 }} else {{ xs[{no}usize] = 7u64 }}
             if take_short {{
                 for i in 0u64..1u64 {{ let a = i }}
                 let after = 1u64
             }} else {{
                 for i in 0u64..2u64 {{ let b = i }}
                 let after = 2u64
             }}
             if write_left {{ return xs[0usize] }}
             xs[1usize]
         }}"
    );
    let cfg = LadderConfig {
        max_random: 0,
        max_bounded_cases: 0,
        ..LadderConfig::default()
    };
    let mut contract = ContractOverride::default();
    for (id, bound) in [(0, 1), (1, 2)] {
        contract.loops.insert(
            id,
            LoopSpec {
                invariants: vec![format!("i <= {bound}u64")],
                decreases: Some(format!("{bound}u64 - i")),
            },
        );
    }
    verify_function_source(&source, "routed", None, Some(&contract), &cfg)
        .expect("well-formed routed writes")
        .verdict
}

#[test]
fn either_arm_can_write_the_wrong_element() {
    let valid = routed(0, 1);
    assert!(
        matches!(
            valid,
            Verdict::Proved {
                vacuous_precondition: false,
                termination_proved: true
            }
        ),
        "{valid:?}"
    );
    for (left, right) in [(1, 1), (0, 0)] {
        let invalid = routed(left, right);
        assert!(
            matches!(
                invalid,
                Verdict::Counterexample {
                    replay_confirmed: true,
                    ..
                }
            ),
            "{invalid:?}"
        );
    }
}
