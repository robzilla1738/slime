//! A guard on a quantified postcondition must bind the same witness throughout.
use slime_verify::{verify_function_source, LadderConfig, Verdict};

fn range_check(upper: usize) -> Verdict {
    let source = format!(
        "fn extent(n: usize) -> usize
         requires n == 13usize
         ensures |out| forall(i, 0usize, out,
             implies(i > 4usize && i < 11usize,
                 implies(i != 10usize, i < {upper}usize)))
         {{ n }}"
    );
    let cfg = LadderConfig {
        max_random: 0,
        max_bounded_cases: 0,
        ..LadderConfig::default()
    };
    verify_function_source(&source, "extent", None, None, &cfg)
        .expect("valid quantified range contract")
        .verdict
}

#[test]
fn nested_guards_exclude_ten_but_leave_nine_as_a_counterexample() {
    assert!(matches!(
        range_check(10),
        Verdict::Proved {
            vacuous_precondition: false,
            termination_proved: true
        }
    ));
    let invalid = range_check(9);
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
