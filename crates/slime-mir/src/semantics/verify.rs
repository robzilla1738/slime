use std::collections::{BTreeMap, BTreeSet};

use crate::ir::{Function, Module};
use crate::span::{MirDiagnostic, Span};
use crate::types::{FuncId, Type};

use super::scan::{mir_direct_contract, mir_transfer_status};
use super::*;

type MirCallEdges = BTreeMap<FuncId, (Vec<(FuncId, Span)>, Vec<Span>)>;

/// Infer the MIR-backed semantic contract for every function in `module`.
pub fn infer_mir_contracts(module: &Module) -> BTreeMap<FuncId, FunctionContract> {
    let mut contracts: BTreeMap<FuncId, FunctionContract> = module
        .functions
        .iter()
        .map(|func| (func.id, mir_direct_contract(module, func)))
        .collect();

    let direct: MirCallEdges = module
        .functions
        .iter()
        .map(|func| {
            let (direct, indirect) = crate::no_alloc::callees_of(func);
            (func.id, (direct, indirect))
        })
        .collect();

    let limit = module.functions.len().max(1) + 2;
    let mut converged = false;
    for _ in 0..limit {
        let snapshot = contracts.clone();
        for func in &module.functions {
            let Some(contract) = contracts.get_mut(&func.id) else {
                continue;
            };
            let Some((calls, indirect)) = direct.get(&func.id) else {
                continue;
            };
            if let Some(span) = indirect.first().copied() {
                if contract.allocation.value != AllocationFact::MayAlloc
                    && contract.allocation.value != AllocationFact::Unknown
                {
                    contract.allocation =
                        Fact::unknown(AllocationFact::Unknown, span, FactOrigin::Unknown);
                }
                if contract.possible_suspension.value == SuspensionFact::NoSuspend {
                    contract.possible_suspension =
                        Fact::unknown(SuspensionFact::Unknown, span, FactOrigin::Unknown);
                }
                if !contract
                    .trap_behavior
                    .iter()
                    .any(|fact| fact.value == "unknown" && fact.certainty == Certainty::Unknown)
                {
                    contract.trap_behavior.retain(|fact| fact.value != "none");
                    push_unique_fact(
                        &mut contract.trap_behavior,
                        Fact::unknown("unknown".to_owned(), span, FactOrigin::Unknown),
                    );
                }
                if !contract
                    .writes
                    .iter()
                    .any(|fact| fact.value == "unknown" && fact.certainty == Certainty::Unknown)
                {
                    push_unique_fact(
                        &mut contract.writes,
                        Fact::unknown("unknown".to_owned(), span, FactOrigin::Unknown),
                    );
                }
                if !contract
                    .effects
                    .iter()
                    .any(|fact| fact.value == "unknown" && fact.certainty == Certainty::Unknown)
                {
                    push_unique_fact(
                        &mut contract.effects,
                        Fact::unknown("unknown".to_owned(), span, FactOrigin::Unknown),
                    );
                }
            }
            for &(callee, call_span) in calls {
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
                            push_unique_fact(
                                &mut contract.effects,
                                Fact::unknown("unknown".to_owned(), call_span, FactOrigin::CallSummary),
                            );
                        }
                        continue;
                    }
                    if !contract.effects.iter().any(|existing| {
                        existing.value == fact.value && existing.certainty != Certainty::Unknown
                    }) {
                        let mut propagated = fact.clone();
                        propagated.span = call_span;
                        if propagated.certainty == Certainty::Proven {
                            propagated.certainty = Certainty::Inferred;
                        }
                        propagated.origin = FactOrigin::CallSummary;
                        contract.effects.push(propagated);
                    }
                }
                for fact in &callee_contract.writes {
                    if fact.certainty == Certainty::Unknown
                        && !contract.writes.iter().any(|existing| {
                            existing.value == "unknown" && existing.certainty == Certainty::Unknown
                        })
                    {
                        push_unique_fact(
                            &mut contract.writes,
                            Fact::unknown("unknown".to_owned(), call_span, FactOrigin::CallSummary),
                        );
                    }
                }
                let alloc = &callee_contract.allocation;
                match alloc.value {
                    AllocationFact::MayAlloc
                        if contract.allocation.value != AllocationFact::MayAlloc =>
                    {
                        contract.allocation = Fact {
                            value: AllocationFact::MayAlloc,
                            span: call_span,
                            certainty: if alloc.certainty == Certainty::Proven {
                                Certainty::Inferred
                            } else {
                                alloc.certainty
                            },
                            origin: FactOrigin::CallSummary,
                        };
                        }
                    AllocationFact::Unknown
                        if contract.allocation.value == AllocationFact::NoAlloc =>
                    {
                        contract.allocation = Fact {
                            value: AllocationFact::Unknown,
                            span: call_span,
                            certainty: Certainty::Unknown,
                            origin: FactOrigin::CallSummary,
                        };
                        }
                    _ => {}
                }
                let susp = &callee_contract.possible_suspension;
                match susp.value {
                    SuspensionFact::MaySuspend
                        if contract.possible_suspension.value != SuspensionFact::MaySuspend =>
                    {
                        contract.possible_suspension = Fact {
                            value: SuspensionFact::MaySuspend,
                            span: call_span,
                            certainty: if susp.certainty == Certainty::Proven {
                                Certainty::Inferred
                            } else {
                                susp.certainty
                            },
                            origin: FactOrigin::CallSummary,
                        };
                        }
                    SuspensionFact::Unknown
                        if contract.possible_suspension.value == SuspensionFact::NoSuspend =>
                    {
                        contract.possible_suspension = Fact {
                            value: SuspensionFact::Unknown,
                            span: call_span,
                            certainty: Certainty::Unknown,
                            origin: FactOrigin::CallSummary,
                        };
                        }
                    _ => {}
                }
                for fact in &callee_contract.trap_behavior {
                    if fact.value == "none" {
                        continue;
                    }
                    if fact.certainty == Certainty::Unknown {
                        if !contract.trap_behavior.iter().any(|existing| {
                            existing.value == "unknown" && existing.certainty == Certainty::Unknown
                        }) {
                            contract.trap_behavior.retain(|existing| existing.value != "none");
                            push_unique_fact(
                                &mut contract.trap_behavior,
                                Fact::unknown("unknown".to_owned(), call_span, FactOrigin::CallSummary),
                            );
                        }
                        continue;
                    }
                    if !contract.trap_behavior.iter().any(|existing| {
                        existing.value == fact.value && existing.certainty == fact.certainty
                    }) {
                        let mut propagated = fact.clone();
                        propagated.span = call_span;
                        if propagated.certainty == Certainty::Proven {
                            propagated.certainty = Certainty::Inferred;
                        }
                        propagated.origin = FactOrigin::CallSummary;
                        contract.trap_behavior.push(propagated);
                    }
                }
            }
            if !contract.trap_behavior.is_empty() {
                let only_none = contract
                    .trap_behavior
                    .iter()
                    .all(|fact| fact.value == "none");
                if !only_none {
                    contract.trap_behavior.retain(|fact| fact.value != "none");
                }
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
            contract.allocation =
                Fact::unknown(AllocationFact::Unknown, contract.allocation.span, FactOrigin::Unknown);
            contract.possible_suspension = Fact::unknown(
                SuspensionFact::Unknown,
                contract.possible_suspension.span,
                FactOrigin::Unknown,
            );
            let span = contract.allocation.span;
            contract.trap_behavior.retain(|fact| fact.value != "none");
            push_unique_fact(
                &mut contract.trap_behavior,
                Fact::unknown("unknown".to_owned(), span, FactOrigin::Unknown),
            );
            push_unique_fact(
                &mut contract.effects,
                Fact::unknown("unknown".to_owned(), span, FactOrigin::Unknown),
            );
            push_unique_fact(
                &mut contract.writes,
                Fact::unknown("unknown".to_owned(), span, FactOrigin::Unknown),
            );
            contract.canonicalize();
        }
    }
    contracts
}

/// Infer the MIR-backed semantic contract for one function.
pub fn infer_mir_contract(module: &Module, func: &Function) -> FunctionContract {
    infer_mir_contracts(module)
        .remove(&func.id)
        .unwrap_or_else(|| mir_direct_contract(module, func))
}

fn check_contract_fact_set<T: PartialEq + Clone + std::fmt::Debug>(
    field: &str,
    declared: &[Fact<T>],
    inferred: &[Fact<T>],
    func: &str,
    span: Span,
    diagnostics: &mut Vec<MirDiagnostic>,
) {
    for fact in declared {
        if fact.certainty == Certainty::Unknown {
            continue;
        }
        if !inferred
            .iter()
            .any(|actual| actual.value == fact.value && actual.certainty != Certainty::Unknown)
        {
            diagnostics.push(
                MirDiagnostic::error(
                    "E_CONTRACT_MISMATCH",
                    format!(
                        "declared {field} fact {:?} for `{func}` is not established by MIR",
                        fact.value
                    ),
                    if fact.span.is_synthetic() { span } else { fact.span },
                )
                .with_func(func)
                .with_secondary(span, "function body"),
            );
        }
    }
    for fact in inferred {
        if fact.certainty == Certainty::Unknown {
            continue;
        }
        if !declared.iter().any(|claimed| {
            claimed.certainty != Certainty::Unknown && claimed.value == fact.value
        }) {
            diagnostics.push(
                MirDiagnostic::error(
                    "E_CONTRACT_UNDERAPPROX",
                    format!(
                        "declared contract for `{func}` omits MIR-proven {field} fact {:?}",
                        fact.value
                    ),
                    span,
                )
                .with_func(func)
                .with_secondary(fact.span, format!("{field} established here")),
            );
        }
    }
}

/// Independently verify declared function contracts against the MIR body and
/// call graph. A mutated or under-approximated declared fact fails here even
/// when the source checker accepted the program.
pub fn verify_semantic_contracts(
    module: &Module,
    declared: &[FunctionContract],
) -> Result<(), Vec<MirDiagnostic>> {
    let inferred = infer_mir_contracts(module);
    let mut diagnostics = Vec::new();
    for contract in declared {
        let exact = module.func_by_name(&contract.function);
        let suffix = format!("__{}", contract.function);
        let func = exact.or_else(|| {
            let mut matches = module
                .functions
                .iter()
                .filter(|func| func.name.ends_with(&suffix));
            let first = matches.next()?;
            matches.next().is_none().then_some(first)
        });
        let Some(func) = func else {
            diagnostics.push(MirDiagnostic::error(
                "E_CONTRACT_TARGET",
                format!(
                    "declared contract for `{}` has no MIR function",
                    contract.function
                ),
                contract.allocation.span,
            ));
            continue;
        };
        if contract.version != SEMANTIC_CONTRACT_VERSION {
            diagnostics.push(MirDiagnostic::error(
                "E_CONTRACT_VERSION",
                format!(
                    "unsupported semantic contract version {} for `{}`",
                    contract.version, contract.function
                ),
                func.span,
            ));
            continue;
        }
        let Some(actual) = inferred.get(&func.id) else {
            continue;
        };
        check_contract_fact_set(
            "reads",
            &contract.reads,
            &actual.reads,
            &contract.function,
            func.span,
            &mut diagnostics,
        );
        check_contract_fact_set(
            "writes",
            &contract.writes,
            &actual.writes,
            &contract.function,
            func.span,
            &mut diagnostics,
        );
        check_contract_fact_set(
            "consumed",
            &contract.consumed,
            &actual.consumed,
            &contract.function,
            func.span,
            &mut diagnostics,
        );
        check_contract_fact_set(
            "escaping_origins",
            &contract.escaping_origins,
            &actual.escaping_origins,
            &contract.function,
            func.span,
            &mut diagnostics,
        );
        check_contract_fact_set(
            "disjointness",
            &contract.disjointness,
            &actual.disjointness,
            &contract.function,
            func.span,
            &mut diagnostics,
        );
        check_contract_fact_set(
            "effects",
            &contract.effects,
            &actual.effects,
            &contract.function,
            func.span,
            &mut diagnostics,
        );
        check_contract_fact_set(
            "trap_behavior",
            &contract.trap_behavior,
            &actual.trap_behavior,
            &contract.function,
            func.span,
            &mut diagnostics,
        );
        let owner = pkg_owner_of(&func.name);
        let normalized_declared_transfer: Vec<Fact<TransferObligation>> = contract
            .transfer_obligations
            .iter()
            .cloned()
            .map(|mut fact| {
                fact.value.detail = normalize_pkg_qualifiers(&fact.value.detail, owner);
                fact
            })
            .collect();
        let normalized_actual_transfer: Vec<Fact<TransferObligation>> = actual
            .transfer_obligations
            .iter()
            .cloned()
            .map(|mut fact| {
                fact.value.detail = normalize_pkg_qualifiers(&fact.value.detail, owner);
                fact
            })
            .collect();
        check_contract_fact_set(
            "transfer_obligations",
            &normalized_declared_transfer,
            &normalized_actual_transfer,
            &contract.function,
            func.span,
            &mut diagnostics,
        );
        if contract.allocation.certainty == Certainty::Unknown {
            if actual.allocation.certainty != Certainty::Unknown
                && actual.allocation.value == AllocationFact::MayAlloc
            {
                diagnostics.push(
                    MirDiagnostic::error(
                        "E_CONTRACT_UNDERAPPROX",
                        format!(
                            "declared allocation `unknown` for `{}` hides MIR-proven `may_alloc`",
                            contract.function
                        ),
                        contract.allocation.span,
                    )
                    .with_func(&contract.function),
                );
            }
        } else if contract.allocation.value != actual.allocation.value {
            diagnostics.push(
                MirDiagnostic::error(
                    "E_CONTRACT_MISMATCH",
                    format!(
                        "declared allocation `{}` for `{}` disagrees with MIR `{}`",
                        contract.allocation.value.as_str(),
                        contract.function,
                        actual.allocation.value.as_str()
                    ),
                    contract.allocation.span,
                )
                .with_func(&contract.function),
            );
        }
        if contract.possible_suspension.certainty == Certainty::Unknown {
            if actual.possible_suspension.certainty != Certainty::Unknown
                && actual.possible_suspension.value == SuspensionFact::MaySuspend
            {
                diagnostics.push(
                    MirDiagnostic::error(
                        "E_CONTRACT_UNDERAPPROX",
                        format!(
                            "declared suspension `unknown` for `{}` hides MIR-proven `may_suspend`",
                            contract.function
                        ),
                        contract.possible_suspension.span,
                    )
                    .with_func(&contract.function),
                );
            }
        } else if contract.possible_suspension.value != actual.possible_suspension.value {
            diagnostics.push(
                MirDiagnostic::error(
                    "E_CONTRACT_MISMATCH",
                    format!(
                        "declared suspension `{}` for `{}` disagrees with MIR `{}`",
                        contract.possible_suspension.value.as_str(),
                        contract.function,
                        actual.possible_suspension.value.as_str()
                    ),
                    contract.possible_suspension.span,
                )
                .with_func(&contract.function),
            );
        }
        let mut seen_targets = BTreeSet::new();
        for fact in &contract.target_availability {
            if fact.value.target.is_empty()
                || !matches!(fact.value.target.as_str(), "native" | "web")
                || !seen_targets.insert(fact.value.target.as_str())
            {
                diagnostics.push(
                    MirDiagnostic::error(
                        "E_CONTRACT_MISMATCH",
                        format!(
                            "invalid or duplicate target label `{}` in contract for `{}`",
                            fact.value.target, contract.function
                        ),
                        fact.span,
                    )
                    .with_func(&contract.function),
                );
            }
        }
        if module.target.is_some() || module.declared_targets.is_some() {
            check_contract_fact_set(
                "target_availability",
                &contract.target_availability,
                &actual.target_availability,
                &contract.function,
                func.span,
                &mut diagnostics,
            );
        }
        for fact in &contract.type_transfer {
            let declared_name = normalize_pkg_qualifiers(&fact.value.name, owner);
            if let Some(expected) = module.carried_type_transfer.iter().find(|entry| {
                normalize_pkg_qualifiers(&entry.value.name, owner) == declared_name
                    && entry.value.requirement == fact.value.requirement
            }) {
                if expected.value.status != fact.value.status {
                    diagnostics.push(
                        MirDiagnostic::error(
                            "E_CONTRACT_MISMATCH",
                            format!(
                                "declared type_transfer for `{}` claims {} {}, contradicting source/erased obligation `{}`",
                                fact.value.name,
                                fact.value.requirement.as_str(),
                                fact.value.status.as_str(),
                                expected.value.status.as_str(),
                            ),
                            if fact.span.is_synthetic() { func.span } else { fact.span },
                        )
                        .with_func(&contract.function),
                    );
                }
                continue;
            }
            if fact.value.status != TransferStatus::Satisfied {
                continue;
            }
            let mir_violated = module
                .structs
                .iter()
                .find(|def| def.name == fact.value.name || def.name.ends_with(&format!("__{}", fact.value.name)))
                .is_some_and(|def| {
                    mir_transfer_status(module, &Type::Struct(def.id), fact.value.requirement)
                        == TransferStatus::Violated
                })
                || module
                    .enums
                    .iter()
                    .find(|def| def.name == fact.value.name || def.name.ends_with(&format!("__{}", fact.value.name)))
                    .is_some_and(|def| {
                        mir_transfer_status(module, &Type::Enum(def.id), fact.value.requirement)
                            == TransferStatus::Violated
                    });
            if mir_violated {
                diagnostics.push(
                    MirDiagnostic::error(
                        "E_CONTRACT_MISMATCH",
                        format!(
                            "declared type_transfer for `{}` claims {} satisfied, contradicting MIR",
                            fact.value.name,
                            fact.value.requirement.as_str()
                        ),
                        if fact.span.is_synthetic() { func.span } else { fact.span },
                    )
                    .with_func(&contract.function),
                );
            }
        }
        let contains_type_ident = |haystack: &str, needle: &str| {
            if needle.is_empty() {
                return false;
            }
            let is_type_ident_byte = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'.';
            let hb = haystack.as_bytes();
            let nb = needle.len();
            let mut from = 0;
            while let Some(rel) = haystack[from..].find(needle) {
                let start = from + rel;
                let end = start + nb;
                let left_ok = start == 0 || !is_type_ident_byte(hb[start - 1]);
                let right_ok = end == hb.len() || !is_type_ident_byte(hb[end]);
                if left_ok && right_ok {
                    return true;
                }
                from = start + 1;
            }
            false
        };
        for expected in &module.carried_type_transfer {
            if expected.value.status != TransferStatus::Violated {
                continue;
            }
            let expected_name = normalize_pkg_qualifiers(&expected.value.name, owner);
            let in_scope = owner.is_none()
                || pkg_owner_of(&expected.value.name) == owner
                || contract.transfer_obligations.iter().any(|ob| {
                    contains_type_ident(&normalize_pkg_qualifiers(&ob.value.detail, owner), &expected_name)
                });
            if !in_scope {
                continue;
            }
            let declared_present = contract.type_transfer.iter().any(|fact| {
                normalize_pkg_qualifiers(&fact.value.name, owner) == expected_name
                    && fact.value.requirement == expected.value.requirement
            });
            if !declared_present {
                diagnostics.push(
                    MirDiagnostic::error(
                        "E_CONTRACT_MISMATCH",
                        format!(
                            "contract for `{}` omits carried violated type_transfer `{}` ({})",
                            contract.function,
                            expected.value.name,
                            expected.value.requirement.as_str(),
                        ),
                        if expected.span.is_synthetic() { func.span } else { expected.span },
                    )
                    .with_func(&contract.function),
                );
            }
        }
    }
    if diagnostics.is_empty() {
        Ok(())
    } else {
        Err(diagnostics)
    }
}

/// Verify a contract's effects, allocation, suspension, traps, ownership facts,
/// targets, and transfer obligations are no wider than an older consumer-visible contract.
pub fn contract_widens(previous: &FunctionContract, next: &FunctionContract) -> Vec<String> {
    let mut widened = Vec::new();
    let previous_effects: BTreeSet<_> =
        previous.effects.iter().map(|fact| fact.value.as_str()).collect();
    for fact in &next.effects {
        if fact.value != "@no_alloc" && !previous_effects.contains(fact.value.as_str()) {
            widened.push(format!("effect `{}`", fact.value));
        }
    }
    let previous_writes: BTreeSet<_> =
        previous.writes.iter().map(|fact| fact.value.as_str()).collect();
    for fact in &next.writes {
        if !previous_writes.contains(fact.value.as_str()) {
            widened.push(format!("write `{}`", fact.value));
        }
    }
    let previous_consumed: BTreeSet<_> =
        previous.consumed.iter().map(|fact| fact.value.as_str()).collect();
    for fact in &next.consumed {
        if !previous_consumed.contains(fact.value.as_str()) {
            widened.push(format!("consumed `{}`", fact.value));
        }
    }
    let previous_escaping: BTreeSet<_> = previous
        .escaping_origins
        .iter()
        .map(|fact| fact.value.as_str())
        .collect();
    for fact in &next.escaping_origins {
        if !previous_escaping.contains(fact.value.as_str()) {
            widened.push(format!("escaping origin `{}`", fact.value));
        }
    }
    let next_disjoint: BTreeSet<_> = next
        .disjointness
        .iter()
        .map(|fact| (&fact.value.left, &fact.value.right))
        .collect();
    for fact in &previous.disjointness {
        if !next_disjoint.contains(&(&fact.value.left, &fact.value.right)) {
            widened.push(format!(
                "lost disjointness `{}` / `{}`",
                fact.value.left, fact.value.right
            ));
        }
    }
    let previous_traps: BTreeSet<_> = previous
        .trap_behavior
        .iter()
        .map(|fact| fact.value.as_str())
        .collect();
    for fact in &next.trap_behavior {
        if fact.value != "none" && !previous_traps.contains(fact.value.as_str()) {
            if fact.value == "unknown" {
                widened.push("trap unknown".to_owned());
            } else {
                widened.push(format!("trap `{}`", fact.value));
            }
        }
    }
    if matches!(next.allocation.value, AllocationFact::MayAlloc)
        && !matches!(previous.allocation.value, AllocationFact::MayAlloc)
    {
        widened.push("allocation".to_owned());
    }
    if matches!(next.allocation.value, AllocationFact::Unknown)
        && matches!(previous.allocation.value, AllocationFact::NoAlloc)
    {
        widened.push("allocation unknown".to_owned());
    }
    if matches!(next.possible_suspension.value, SuspensionFact::MaySuspend)
        && !matches!(previous.possible_suspension.value, SuspensionFact::MaySuspend)
    {
        widened.push("suspension".to_owned());
    }
    if matches!(next.possible_suspension.value, SuspensionFact::Unknown)
        && matches!(previous.possible_suspension.value, SuspensionFact::NoSuspend)
    {
        widened.push("suspension unknown".to_owned());
    }
    for prev_target in &previous.target_availability {
        if !prev_target.value.available {
            continue;
        }
        let still_available = next.target_availability.iter().any(|fact| {
            fact.value.target == prev_target.value.target
                && fact.value.available
                && fact.certainty != Certainty::Unknown
        });
        if !still_available {
            widened.push(format!("target `{}` unavailable", prev_target.value.target));
        }
    }
    for next_fact in &next.transfer_obligations {
        let old_status = previous
            .transfer_obligations
            .iter()
            .find(|fact| {
                fact.value.subject == next_fact.value.subject
                    && fact.value.requirement == next_fact.value.requirement
            })
            .map(|fact| fact.value.status);
        if matches!(
            next_fact.value.status,
            TransferStatus::Violated | TransferStatus::Required | TransferStatus::Unknown
        ) && old_status != Some(next_fact.value.status)
            && old_status != Some(TransferStatus::Violated)
        {
            widened.push(format!(
                "{} obligation on {}",
                next_fact.value.requirement.as_str(),
                next_fact.value.subject
            ));
        }
    }
    widened.sort();
    widened.dedup();
    widened
}
