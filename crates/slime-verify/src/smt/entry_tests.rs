use super::{entry, resolve_z3_bin, run_z3_raw, Encoder, SmtOutcome, SymVal, Z3RawStatus};
use crate::eval::{eval_call, EvalOutcome};
use crate::{lower_source, FailureKind, PointerBits, Value};

#[test]
fn entry_witness_includes_signed_tuple_fields_and_a_changed_unconstrained_input() {
    let z3 = resolve_z3_bin(None).expect("Z3 required");
    let src = "fn sample(xs: [(i8, u32)], i: u32) -> u32
        requires xs.len() == 4usize && xs[0usize].0 == -1i8 && xs[1usize].1 == 42u32
        ensures |out| out == 0u32
    { i }";
    for bits in [PointerBits::W32, PointerBits::W64] {
        let p = lower_source(src, "sample", bits, None).expect("lower");
        let q = Encoder::new(&p).encode_function(&p.target).expect("encode");
        let Some(SmtOutcome::Counterexample {
            witness,
            query,
            kind,
            ..
        }) = entry::search(&q, &z3, 2000, 10000)
        else {
            panic!("expected a reachable failure");
        };
        assert_eq!(kind, FailureKind::PostconditionViolated);
        let args: Vec<_> = witness.into_iter().map(|(_, v)| v).collect();
        assert!(matches!(args[1], Value::Int { val: 1.., .. }));
        assert!(matches!(eval_call(&p, &args, 10000), EvalOutcome::Failed(f) if f.kind == kind));
        assert!(matches!(run_z3_raw(&z3, &query, 2000), Z3RawStatus::Sat));

        // A fresh model with the old scalar or a changed, unused tuple
        // field must now be impossible, even when requires would allow it.
        let SymVal::Scalar(i) = &q.params[1].sym else {
            panic!("integer index")
        };
        let SymVal::Slice { arrays, .. } = &q.params[0].sym else {
            panic!("tuple slice")
        };
        let Value::Slice(items) = &args[0] else {
            panic!("input")
        };
        let Value::Tuple(fields) = &items[3] else {
            panic!("tuple")
        };
        let Value::Int { val, .. } = fields[1] else {
            panic!("field")
        };
        let check = query.strip_suffix("(check-sat)\n").expect("query");
        for contradiction in [
            format!("(= {i} (_ bv0 32))"),
            format!(
                "(not (= (select {} (_ bv3 {})) (_ bv{val} 32)))",
                arrays[1],
                bits.bits()
            ),
        ] {
            let altered = format!("{check}(assert {contradiction})\n(check-sat)\n");
            assert!(matches!(
                run_z3_raw(&z3, &altered, 2000),
                Z3RawStatus::Unsat
            ));
        }
    }
}

#[test]
fn successful_executions_vacuity_and_resource_limits_cannot_generate_a_verdict() {
    let z3 = resolve_z3_bin(None).expect("Z3 required");
    for (requires, ensures, budget, steps) in [
        ("xs.len() == 4usize", "out == i", 2000, 10000),
        ("xs.len() < 0usize", "out != i", 2000, 10000),
        ("xs.len() == 4usize", "out != i", 0, 10000),
        ("xs.len() == 4usize", "out != i", 2000, 1),
    ] {
        let src = format!(
            "fn f(xs: [u32], i: u32) -> u32
            requires {requires}
            ensures |out| {ensures}
        {{ i }}"
        );
        let p = lower_source(&src, "f", PointerBits::W64, None).expect("lower");
        let q = Encoder::new(&p).encode_function(&p.target).expect("encode");
        assert!(entry::search(&q, &z3, budget, steps).is_none());
    }
}
