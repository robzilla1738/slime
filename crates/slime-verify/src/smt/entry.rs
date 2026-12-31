//! A satisfiable approximation is a reason to search, never a verdict.
//! Try small entry models and their immediate scalar neighbors. The original
//! quantified fallback still runs whenever this bounded search is inconclusive.
use super::{parse_model_params, run_z3, EncodedQuery, SmtOutcome, SymVal, Z3Run};
use crate::eval::{eval_call, EvalOutcome};
use crate::{FailureKind, Value};
use std::time::{Duration, Instant};

pub(super) fn search(
    q: &EncodedQuery<'_>,
    z3: &str,
    budget: u64,
    steps: usize,
) -> Option<SmtOutcome> {
    if steps == 0
        || budget == 0
        || !q
            .params
            .iter()
            .any(|p| matches!(&p.sym, SymVal::Slice { .. }))
    {
        return None;
    }
    let deadline = Instant::now() + Duration::from_millis(budget.min(600));
    let (base, _) = q.precondition_query(true);
    // Use the small lengths of the non-vacuity probe. Start with the
    // larger one so distinct non-boundary indices are available.
    for len in [4, 2] {
        let mut pinned = base.clone();
        for p in &q.params {
            if let SymVal::Slice { len: name, .. } = &p.sym {
                pinned.push_str(&format!(
                    "(assert (= {name} (_ bv{len} {})))\n",
                    q.ptr_bits.bits()
                ));
            }
        }
        let remain = deadline
            .saturating_duration_since(Instant::now())
            .as_millis() as u64;
        if remain == 0 {
            return None;
        }
        let script = format!("(set-option :pp.max-depth 256)\n{pinned}(check-sat)\n(get-model)\n");
        let Z3Run::Sat(model) = run_z3(z3, &script, remain) else {
            continue;
        };
        let Some(parsed) = parse_model_params(q.prog, &model, &q.params, q.ptr_bits, false) else {
            continue;
        };
        let mut seed: Vec<_> = parsed.into_iter().map(|(_, v)| v).collect();
        if seed
            .iter()
            .any(|v| matches!(v, Value::Slice(xs) if xs.len() != len as usize))
        {
            continue;
        }
        if let Some(answer) = confirm(q, z3, &pinned, &mut seed, steps, deadline) {
            return Some(answer);
        }
        let fields = cells(q, &mut seed)?.len();
        for i in 0..fields {
            for v in 0..len {
                if Instant::now() >= deadline {
                    return None;
                }
                let mut args = seed.clone();
                let value = cells(q, &mut args)?.swap_remove(i).1;
                let replacement = match value {
                    Value::Bool(b) if v == 0 => Value::Bool(!*b),
                    Value::Int {
                        signed,
                        bits,
                        is_size,
                        val,
                    } if *val != v => Value::int(*signed, *bits, v, *is_size)?,
                    _ => continue,
                };
                *value = replacement;
                if let Some(answer) = confirm(q, z3, &pinned, &mut args, steps, deadline) {
                    return Some(answer);
                }
            }
        }
    }
    None
}

fn confirm(
    q: &EncodedQuery<'_>,
    z3: &str,
    pinned: &str,
    args: &mut [Value],
    steps: usize,
    deadline: Instant,
) -> Option<SmtOutcome> {
    if Instant::now() >= deadline {
        return None;
    }
    let EvalOutcome::Failed(fail) = eval_call(q.prog, args, steps) else {
        return None;
    };
    // Exhaustion inside requires or ensures is also reported as a
    // ContractTrap. Never turn evaluator resource limits into a verdict.
    if matches!(
        fail.kind,
        FailureKind::StepLimitExceeded
            | FailureKind::InternalSoundnessMismatch
            | FailureKind::ContractTrap
    ) {
        return None;
    }
    let mut query = pinned.to_owned();
    // The model may have changed. Ask Z3 to validate the exact inputs
    // replayed above, including every in-bounds field of every array.
    for (name, v) in cells(q, args)? {
        let term = match v {
            Value::Bool(b) => b.to_string(),
            Value::Int { bits, val, .. } => {
                let mask = u128::MAX >> (128 - *bits);
                format!("(_ bv{} {bits})", (*val as u128) & mask)
            }
            _ => return None,
        };
        query.push_str(&format!("(assert (= {name} {term}))\n"));
    }
    query.push_str("(check-sat)\n");
    let remain = deadline
        .saturating_duration_since(Instant::now())
        .as_millis() as u64;
    if remain == 0
        || !matches!(run_z3(z3, &query, remain), Z3Run::Sat(_))
        || Instant::now() >= deadline
    {
        return None;
    }
    Some(SmtOutcome::Counterexample {
        kind: fail.kind,
        detail: format!("precondition model replay: {}", fail.detail),
        witness: q
            .params
            .iter()
            .zip(args.iter())
            .map(|(p, v)| (p.name.clone(), v.clone()))
            .collect(),
        query,
    })
}

fn cells<'a>(q: &EncodedQuery<'_>, args: &'a mut [Value]) -> Option<Vec<(String, &'a mut Value)>> {
    let mut out = Vec::new();
    for (p, arg) in q.params.iter().zip(args) {
        match (&p.sym, arg) {
            (SymVal::Scalar(s), v) => out.push((s.clone(), v)),
            (SymVal::Slice { arrays, .. }, Value::Slice(items)) => {
                for (i, item) in items.iter_mut().enumerate() {
                    let fields = match item {
                        Value::Tuple(ts) => ts.as_mut_slice(),
                        v => std::slice::from_mut(v),
                    };
                    if fields.len() != arrays.len() {
                        return None;
                    }
                    for (a, v) in arrays.iter().zip(fields) {
                        out.push((format!("(select {a} (_ bv{i} {}))", q.ptr_bits.bits()), v));
                    }
                }
            }
            _ => return None,
        }
    }
    Some(out)
}
