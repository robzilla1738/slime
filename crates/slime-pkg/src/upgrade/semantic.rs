//! Compare guarantees independently of source spans, declaration order and evidence paths.
use super::{ContractChange, TargetKind};
use crate::PackageInterface;
use slime_mir::semantics::Fact;
use std::collections::{BTreeMap, BTreeSet};

fn values(facts: &[Fact<String>]) -> BTreeSet<&str> {
    facts.iter().map(|f| f.value.as_str()).collect()
}

pub(super) fn compare(
    target: TargetKind,
    before: &PackageInterface,
    after: &PackageInterface,
    changes: &mut Vec<ContractChange>,
) {
    let functions: BTreeMap<_, _> = after.functions.iter().map(|f| (&f.name, f)).collect();
    for old in &before.functions {
        let Some(new) = functions.get(&old.name) else {
            continue;
        };
        let mut record = |aspect, a: String, b: String, breaking| {
            if a != b {
                changes.push(ContractChange {
                    target,
                    item: old.name.clone(),
                    aspect,
                    before: Some(a),
                    after: Some(b),
                    breaking,
                });
            }
        };
        // A shared borrow may replace an exclusive one. A new origin or
        // an exclusive borrow of a formerly shared input restricts callers.
        let loans = |f: &crate::IfaceFn| {
            f.params
                .iter()
                .take(64)
                .enumerate()
                .filter_map(|(i, (name, _))| {
                    let bit = 1u64 << i;
                    if f.return_loan_mut_mask & bit != 0 {
                        Some(format!("mut {name}"))
                    } else if f.return_loan_mask & bit != 0 {
                        Some(format!("view {name}"))
                    } else {
                        None
                    }
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        let prior = old.return_loan_mask | old.return_loan_mut_mask;
        record(
            "returned view",
            loans(old),
            loans(new),
            new.return_loan_mask & !prior != 0
                || new.return_loan_mut_mask & !old.return_loan_mut_mask != 0,
        );
        let (a, b) = (&old.contract, &new.contract);
        for (aspect, left, right) in [
            ("consumes", &a.consumed, &b.consumed),
            ("writes", &a.writes, &b.writes),
        ] {
            let (old, new) = (values(left), values(right));
            let render = |v: &BTreeSet<&str>| v.iter().copied().collect::<Vec<_>>().join(", ");
            record(aspect, render(&old), render(&new), !new.is_subset(&old));
        }
        use slime_mir::semantics::{AllocationFact, SuspensionFact};
        record(
            "allocation",
            a.allocation.value.as_str().into(),
            b.allocation.value.as_str().into(),
            a.allocation.value == AllocationFact::NoAlloc
                || b.allocation.value == AllocationFact::Unknown,
        );
        record(
            "suspension",
            a.possible_suspension.value.as_str().into(),
            b.possible_suspension.value.as_str().into(),
            a.possible_suspension.value == SuspensionFact::NoSuspend
                || b.possible_suspension.value == SuspensionFact::Unknown,
        );
    }
}
