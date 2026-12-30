//! Fixed-point inference of per-function semantic contracts from checked HIR.

use super::*;
use super::scan::HirContractScan;
use slime_mir::semantics::{
    AllocationFact, Certainty, ContractVisibility, Fact, FactOrigin, FunctionContract,
    SuspensionFact,
};

/// Infer a semantic contract for every function in `hir`, propagating private
/// facts through direct call cycles to a fixed point.
pub fn infer_hir_contracts(hir: &HirModule) -> std::collections::BTreeMap<DefId, FunctionContract> {
    let check = super::super::check_module(hir);
    infer_hir_contracts_with_check(hir, &check)
}

/// Infer contracts using an already completed check result for expression types.
pub fn infer_hir_contracts_with_check(
    hir: &HirModule,
    check: &CheckResult,
) -> std::collections::BTreeMap<DefId, FunctionContract> {
    let caps = super::super::t11::infer_private_uses(hir);
    let mut contracts = std::collections::BTreeMap::new();
    let mut calls = std::collections::BTreeMap::new();
    for (&did, f) in &hir.fns {
        let visibility = if f.vis.is_pub() {
            ContractVisibility::Public
        } else {
            ContractVisibility::Private
        };
        let mut scan = HirContractScan::new(hir, f, visibility, check);
        if let Some(body) = &f.body {
            scan.block(body);
        } else {
            scan.contract.allocation =
                Fact::unknown(AllocationFact::Unknown, contract_span(f.span), FactOrigin::Unknown);
            scan.contract.possible_suspension = Fact::unknown(
                SuspensionFact::Unknown,
                contract_span(f.span),
                FactOrigin::Unknown,
            );
            push_fact(
                &mut scan.contract.trap_behavior,
                "unknown".to_owned(),
                f.span,
                Certainty::Unknown,
                FactOrigin::Unknown,
            );
        }
        scan.finish(&caps.get(&did).cloned().unwrap_or_default());
        for (target_def, drop_fn, _) in
            crate::checker::cleanup::collect_hir_drop_callees_with_targets(hir, f)
        {
            scan.calls.push((drop_fn, f.span));
            let tname = hir.def(target_def).map(|d| d.name.as_str()).unwrap_or("type");
            push_fact(
                &mut scan.contract.effects,
                format!("cleanup:{tname}::drop"),
                f.span,
                Certainty::Proven,
                FactOrigin::Body,
            );
        }
        calls.insert(did, (scan.calls, scan.unknown_call));
        contracts.insert(did, scan.contract);
    }

    let limit = hir.fns.len().max(1) + 2;
    let mut converged = false;
    for _ in 0..limit {
        let snapshot = contracts.clone();
        for (&did, (direct_calls, unknown_call)) in &calls {
            let Some(contract) = contracts.get_mut(&did) else {
                continue;
            };
            if let Some(span) = unknown_call {
                let mir_span = contract_span(*span);
                if contract.allocation.value == AllocationFact::NoAlloc {
                    contract.allocation =
                        Fact::unknown(AllocationFact::Unknown, mir_span, FactOrigin::Unknown);
                }
                if contract.possible_suspension.value == SuspensionFact::NoSuspend {
                    contract.possible_suspension =
                        Fact::unknown(SuspensionFact::Unknown, mir_span, FactOrigin::Unknown);
                }
                if !contract
                    .trap_behavior
                    .iter()
                    .any(|fact| fact.value == "unknown" && fact.certainty == Certainty::Unknown)
                {
                    contract.trap_behavior.retain(|fact| fact.value != "none");
                    push_fact(
                        &mut contract.trap_behavior,
                        "unknown".to_owned(),
                        *span,
                        Certainty::Unknown,
                        FactOrigin::Unknown,
                    );
                }
                if !contract
                    .writes
                    .iter()
                    .any(|fact| fact.value == "unknown" && fact.certainty == Certainty::Unknown)
                {
                    push_fact(
                        &mut contract.writes,
                        "unknown".to_owned(),
                        *span,
                        Certainty::Unknown,
                        FactOrigin::Unknown,
                    );
                }
                if !contract
                    .effects
                    .iter()
                    .any(|fact| fact.value == "unknown" && fact.certainty == Certainty::Unknown)
                {
                    push_fact(
                        &mut contract.effects,
                        "unknown".to_owned(),
                        *span,
                        Certainty::Unknown,
                        FactOrigin::Unknown,
                    );
                }
            }
            for &(callee, call_span) in direct_calls {
                let Some(callee_contract) = snapshot.get(&callee) else {
                    continue;
                };
                for fact in &callee_contract.effects {
                    // `@no_alloc` is a function-local contract attribute, never a transitive effect.
                    if fact.value == "@no_alloc" {
                        continue;
                    }
                    if fact.certainty == Certainty::Unknown {
                        if !contract.effects.iter().any(|existing| {
                            existing.value == "unknown" && existing.certainty == Certainty::Unknown
                        }) {
                            push_fact(
                                &mut contract.effects,
                                "unknown".to_owned(),
                                call_span,
                                Certainty::Unknown,
                                FactOrigin::CallSummary,
                            );
                        }
                        continue;
                    }
                    if !contract.effects.iter().any(|existing| {
                        existing.value == fact.value && existing.certainty != Certainty::Unknown
                    }) {
                        push_fact(
                            &mut contract.effects,
                            fact.value.clone(),
                            call_span,
                            Certainty::Inferred,
                            FactOrigin::CallSummary,
                        );
                    }
                }
                for fact in &callee_contract.writes {
                    if fact.certainty == Certainty::Unknown
                        && !contract.writes.iter().any(|existing| {
                            existing.value == "unknown" && existing.certainty == Certainty::Unknown
                        })
                    {
                        push_fact(
                            &mut contract.writes,
                            "unknown".to_owned(),
                            call_span,
                            Certainty::Unknown,
                            FactOrigin::CallSummary,
                        );
                    }
                }
                match callee_contract.allocation.value {
                    AllocationFact::MayAlloc
                        if contract.allocation.value == AllocationFact::NoAlloc =>
                    {
                        contract.allocation = Fact::inferred(
                            AllocationFact::MayAlloc,
                            contract_span(call_span),
                            FactOrigin::CallSummary,
                        );
                        }
                    AllocationFact::Unknown
                        if contract.allocation.value == AllocationFact::NoAlloc =>
                    {
                        contract.allocation =
                            Fact::unknown(AllocationFact::Unknown, contract_span(call_span), FactOrigin::CallSummary);
                        }
                    _ => {}
                }
                match callee_contract.possible_suspension.value {
                    SuspensionFact::MaySuspend
                        if contract.possible_suspension.value == SuspensionFact::NoSuspend =>
                    {
                        contract.possible_suspension = Fact::inferred(
                            SuspensionFact::MaySuspend,
                            contract_span(call_span),
                            FactOrigin::CallSummary,
                        );
                        }
                    SuspensionFact::Unknown
                        if contract.possible_suspension.value == SuspensionFact::NoSuspend =>
                    {
                        contract.possible_suspension = Fact::unknown(
                            SuspensionFact::Unknown,
                            contract_span(call_span),
                            FactOrigin::CallSummary,
                        );
                        }
                    _ => {}
                }
                for fact in &callee_contract.trap_behavior {
                    if fact.value == "none" {
                        continue;
                    }
                    if fact.certainty == Certainty::Unknown {
                        if !contract
                            .trap_behavior
                            .iter()
                            .any(|existing| existing.value == "unknown" && existing.certainty == Certainty::Unknown)
                        {
                            contract.trap_behavior.retain(|existing| existing.value != "none");
                            push_fact(
                                &mut contract.trap_behavior,
                                "unknown".to_owned(),
                                call_span,
                                Certainty::Unknown,
                                FactOrigin::CallSummary,
                            );
                                }
                        continue;
                    }
                    if !contract.trap_behavior.iter().any(|existing| {
                        existing.value == fact.value && existing.certainty == fact.certainty
                    }) {
                        push_fact(
                            &mut contract.trap_behavior,
                            fact.value.clone(),
                            call_span,
                            Certainty::Inferred,
                            FactOrigin::CallSummary,
                        );
                        }
                }
            }
            if contract.trap_behavior.iter().any(|fact| fact.value != "none") {
                contract.trap_behavior.retain(|fact| fact.value != "none");
            }
            if contract.allocation.certainty == Certainty::Unknown
                && contract.allocation.value == AllocationFact::Unknown
                && contract
                    .reads
                    .iter()
                    .any(|fact| fact.value == "unknown")
            {
                // no-op; preserves an explicit unknown allocation while facts flow
            }
        }
        for contract in contracts.values_mut() {
            contract.canonicalize();
        }
        if contracts == snapshot {
            converged = true;
            break;
        }
    }
    if !converged {
        for contract in contracts.values_mut() {
            contract.allocation = Fact::unknown(
                AllocationFact::Unknown,
                contract.allocation.span,
                FactOrigin::Unknown,
            );
            contract.possible_suspension = Fact::unknown(
                SuspensionFact::Unknown,
                contract.possible_suspension.span,
                FactOrigin::Unknown,
            );
            let span = contract.allocation.span;
            contract.trap_behavior.retain(|fact| fact.value != "none");
            if !contract
                .trap_behavior
                .iter()
                .any(|fact| fact.value == "unknown" && fact.certainty == Certainty::Unknown)
            {
                contract.trap_behavior.push(Fact::unknown(
                    "unknown".to_owned(),
                    span,
                    FactOrigin::Unknown,
                ));
            }
            if !contract
                .effects
                .iter()
                .any(|fact| fact.value == "unknown" && fact.certainty == Certainty::Unknown)
            {
                contract.effects.push(Fact::unknown(
                    "unknown".to_owned(),
                    span,
                    FactOrigin::Unknown,
                ));
            }
            if !contract
                .writes
                .iter()
                .any(|fact| fact.value == "unknown" && fact.certainty == Certainty::Unknown)
            {
                contract.writes.push(Fact::unknown(
                    "unknown".to_owned(),
                    span,
                    FactOrigin::Unknown,
                ));
            }
            contract.canonicalize();
        }
    }
    contracts
}

/// Infer the semantic contract for one function in `hir`.
pub fn infer_hir_contract(hir: &HirModule, def_id: DefId) -> Option<FunctionContract> {
    infer_hir_contracts(hir).remove(&def_id)
}
