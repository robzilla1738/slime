//! Replay a constrained signed tuple at a non-boundary index.
use slime_verify::{
    eval::{eval_call, EvalOutcome},
    lower_source, verify_with_smt, ContractOverride, FailureKind, LoopSpec, PointerBits, SmtConfig,
    SmtOutcome, Value,
};

const SOURCE: &str = r#"
fn probe(mut xs: [(u32, i32)], flip: bool) -> i32 {
    let mut i = 0usize
    while i < 1usize { i = i + 1usize }
    let mut j = 0usize
    while j < 1usize { j = j + 1usize }
    let mut r = 0i32
    if flip { xs[2usize].0 = xs[2usize].0 & 0u32; r = xs[2usize].1 }
    r
}
"#;

#[test]
fn signed_tuple_witness_replays_under_the_exact_entry_constraints() {
    let mut spec = ContractOverride {
        requires: vec![
            "xs.len() == 4usize".into(),
            "forall(k, 0usize, xs.len(), xs[k].0 == 9u32 && xs[k].1 == -7i32)".into(),
        ],
        ensures_binder: Some("out".into()),
        ensures: vec!["out == 0i32".into()],
        ..Default::default()
    };
    for (i, var) in ["i", "j"].iter().enumerate() {
        spec.loops.insert(
            i,
            LoopSpec {
                invariants: vec![format!("{var} <= 1usize")],
                decreases: Some(format!("1usize - {var}")),
            },
        );
    }
    let lower = |s: &ContractOverride| {
        lower_source(SOURCE, "probe", PointerBits::W32, Some(s)).expect("lower")
    };
    let p = lower(&spec);
    let cfg = SmtConfig::default();
    let result = verify_with_smt(&p, &cfg);
    let SmtOutcome::Counterexample {
        kind: FailureKind::PostconditionViolated,
        witness,
        query,
        ..
    } = result
    else {
        panic!("{result:?}")
    };
    let args: Vec<_> = witness.into_iter().map(|(_, v)| v).collect();
    assert_eq!(args[1], Value::Bool(true));
    let Value::Slice(xs) = &args[0] else {
        panic!("expected slice")
    };
    assert_eq!(xs.len(), 4);
    for x in xs {
        let Value::Tuple(pair) = x else {
            panic!("expected tuple")
        };
        assert!(matches!(
            pair.as_slice(),
            [Value::Int { val: 9, .. }, Value::Int { val: -7, .. }]
        ));
    }
    let EvalOutcome::Failed(f) = eval_call(&p, &args, 1000) else {
        panic!("invalid witness")
    };
    assert_eq!(f.kind, FailureKind::PostconditionViolated);
    assert_eq!(query.matches("(assert (= (select ").count(), 8, "{query}");
    let mut disabled = args.clone();
    disabled[1] = Value::Bool(false);
    assert!(matches!(
        eval_call(&p, &disabled, 1000),
        EvalOutcome::Passed(_)
    ));
    assert!(matches!(
        verify_with_smt(
            &p,
            &SmtConfig {
                timeout_ms: 0,
                ..cfg.clone()
            }
        ),
        SmtOutcome::Timeout { .. }
    ));
    spec.requires.push("!flip".into());
    let reachable = verify_with_smt(&lower(&spec), &cfg);
    assert!(
        matches!(
            reachable,
            SmtOutcome::Proved {
                vacuous_precondition: false,
                ..
            }
        ),
        "{reachable:?}"
    );
    spec.requires.push("flip".into());
    let vacuous = verify_with_smt(&lower(&spec), &cfg);
    assert!(
        matches!(
            vacuous,
            SmtOutcome::Proved {
                vacuous_precondition: true,
                ..
            }
        ),
        "{vacuous:?}"
    );
}
