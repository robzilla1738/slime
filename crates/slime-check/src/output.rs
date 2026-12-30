//! Types accepted by the shared print, debug and interpolation formatter,
//! and inference of per-function semantic contracts from checked HIR.

use super::*;
use slime_mir::semantics::{
    AllocationFact, Certainty, ContractVisibility, DisjointFact, Fact, FactOrigin, FunctionContract,
    SuspensionFact, TransferObligation, TransferRequirement, TransferStatus, TypeTransferFact,
};

fn contract_span(span: slime_diagnostics::Span) -> slime_mir::Span {
    slime_mir::Span::new(span.file.0, span.start, span.end)
}

fn push_fact<T: PartialEq>(
    facts: &mut Vec<Fact<T>>,
    value: T,
    span: slime_diagnostics::Span,
    certainty: Certainty,
    origin: FactOrigin,
) {
    let span = contract_span(span);
    if let Some(existing) = facts.iter_mut().find(|candidate| {
        candidate.value == value
            && candidate.certainty == certainty
            && candidate.origin == origin
    }) {
        if span < existing.span {
            existing.span = span;
        }
        return;
    }
    facts.push(Fact {
        value,
        span,
        certainty,
        origin,
    });
}

/// Infer a semantic contract for every function in `hir`, propagating private
/// facts through direct call cycles to a fixed point.
pub fn infer_hir_contracts(hir: &HirModule) -> std::collections::BTreeMap<DefId, FunctionContract> {
    let check = super::check_module(hir);
    infer_hir_contracts_with_check(hir, &check)
}

/// Infer contracts using an already completed check result for expression types.
pub fn infer_hir_contracts_with_check(
    hir: &HirModule,
    check: &CheckResult,
) -> std::collections::BTreeMap<DefId, FunctionContract> {
    let caps = super::t11::infer_private_uses(hir);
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

fn contains_unknown_ty(hir: &HirModule, ty: &Ty, visited: &mut HashSet<DefId>) -> bool {
    match ty {
        Ty::Error | Ty::Infer(_) | Ty::ComptimeProj => true,
        Ty::Option(t)
        | Ty::Array(t, _)
        | Ty::Slice(t)
        | Ty::VecList(t)
        | Ty::Table(t)
        | Ty::Columns(t)
        | Ty::Set(t)
        | Ty::View(t)
        | Ty::MutView(t)
        | Ty::Owned(t)
        | Ty::Shared(t)
        | Ty::Box(t)
        | Ty::Secret(t)
        | Ty::Chan(t)
        | Ty::Lock(t)
        | Ty::Ptr(t)
        | Ty::MutPtr(t)
        | Ty::RecvState(t)
        | Ty::SendOwnedResult(t)
        | Ty::RecvWaitResult(t)
        | Ty::SendWaitResult(t) => contains_unknown_ty(hir, t, visited),
        Ty::Result(a, b) | Ty::Map(a, b) => {
            contains_unknown_ty(hir, a, visited) || contains_unknown_ty(hir, b, visited)
        }
        Ty::Tuple(items) => items.iter().any(|t| contains_unknown_ty(hir, t, visited)),
        Ty::Closure { params, ret, .. } | Ty::Fn { params, ret, .. } => {
            params.iter().any(|(_, t)| contains_unknown_ty(hir, t, visited))
                || contains_unknown_ty(hir, ret, visited)
        }
        Ty::Named(did, args) => {
            if args.iter().any(|a| contains_unknown_ty(hir, a, visited)) {
                return true;
            }
            if !visited.insert(*did) {
                return false;
            }
            let unknown_member = hir
                .structs
                .get(did)
                .is_some_and(|s| {
                    s.fields.iter().any(|f| {
                        contains_unknown_ty(
                            hir,
                            &subst_ty(&resolve_hir_type(hir, &f.ty), args),
                            visited,
                        )
                    })
                })
                || hir.enums.get(did).is_some_and(|e| {
                    e.variants.iter().any(|v| match &v.kind {
                        HirVariantKind::Unit => false,
                        HirVariantKind::Tuple(ts) => ts.iter().any(|t| {
                            contains_unknown_ty(
                                hir,
                                &subst_ty(&resolve_hir_type(hir, t), args),
                                visited,
                            )
                        }),
                        HirVariantKind::Struct(fs) => fs.iter().any(|f| {
                            contains_unknown_ty(
                                hir,
                                &subst_ty(&resolve_hir_type(hir, &f.ty), args),
                                visited,
                            )
                        }),
                    })
                });
            visited.remove(did);
            unknown_member
        }
        _ => false,
    }
}

/// Compute source-level Send/Sync obligations for a function signature.
/// Lowering carries the same facts into MIR so they survive type erasure and
/// specialization instead of being lost with erased pointer/handle types.
pub fn transfer_obligations_for_hir_fn(
    hir: &HirModule,
    f: &HirFn,
    type_args: &[Ty],
) -> Vec<Fact<TransferObligation>> {
    let mut facts = Vec::new();
    let mut required_seen: std::collections::BTreeMap<
        (String, TransferRequirement),
        slime_diagnostics::Span,
    > = std::collections::BTreeMap::new();
    let mut subjects: Vec<(String, Option<Ty>, slime_diagnostics::Span)> = f
        .params
        .iter()
        .map(|p| {
            let ty = p.ty.as_ref().map(|t| resolve_hir_type(hir, t)).or_else(|| {
                p.is_self.then_some(()).and_then(|()| {
                    f.owner.map(|owner| Ty::Named(owner, Vec::new()))
                })
            });
            (format!("param:{}", p.name), ty, p.span)
        })
        .collect();
    subjects.push((
        "return".to_owned(),
        Some(f.ret.as_ref().map_or(Ty::Unit, |t| resolve_hir_type(hir, t))),
        f.span,
    ));
    for (subject, ty, span) in subjects {
        let Some(mut ty) = ty else {
            continue;
        };
        if !type_args.is_empty() {
            ty = subst_ty(&ty, type_args);
        }
        let display = ty.display(hir);
        let has_unknown_ty = contains_unknown_ty(hir, &ty, &mut HashSet::new());
        for requirement in [TransferRequirement::Send, TransferRequirement::Sync] {
            let boundary = match requirement {
                TransferRequirement::Send => super::t12::Boundary::Transfer,
                TransferRequirement::Sync => super::t12::Boundary::Scoped,
            };
            let mut required = Vec::new();
            let error = super::t12::transfer_error(
                hir,
                &ty,
                boundary,
                &mut HashSet::new(),
                &mut |index, req_boundary| {
                    let entry = (index, req_boundary);
                    if !required.contains(&entry) {
                        required.push(entry);
                    }
                },
            );
            if let Some(why) = error {
                push_fact(
                    &mut facts,
                    TransferObligation {
                        subject: subject.clone(),
                        requirement,
                        status: TransferStatus::Violated,
                        detail: format!("{display}: {why}"),
                    },
                    span,
                    Certainty::Proven,
                    FactOrigin::Body,
                );
            } else if has_unknown_ty {
                push_fact(
                    &mut facts,
                    TransferObligation {
                        subject: subject.clone(),
                        requirement,
                        status: TransferStatus::Unknown,
                        detail: display.clone(),
                    },
                    span,
                    Certainty::Unknown,
                    FactOrigin::Unknown,
                );
            } else if required.is_empty() {
                push_fact(
                    &mut facts,
                    TransferObligation {
                        subject: subject.clone(),
                        requirement,
                        status: TransferStatus::Satisfied,
                        detail: display.clone(),
                    },
                    span,
                    Certainty::Proven,
                    FactOrigin::Body,
                );
            } else {
                let escalated_to_send = requirement == TransferRequirement::Sync
                    && required
                        .iter()
                        .any(|&(_, req_boundary)| req_boundary == super::t12::Boundary::Transfer);
                if escalated_to_send {
                    push_fact(
                        &mut facts,
                        TransferObligation {
                            subject: subject.clone(),
                            requirement,
                            status: TransferStatus::Required,
                            detail: display.clone(),
                        },
                        span,
                        Certainty::Inferred,
                        FactOrigin::Body,
                    );
                }
                for (index, req_boundary) in required {
                    let req = match req_boundary {
                        super::t12::Boundary::Transfer => TransferRequirement::Send,
                        super::t12::Boundary::Scoped => TransferRequirement::Sync,
                    };
                    let generic = f.generics.iter().find(|generic| generic.index == index);
                    let name = generic
                        .map_or_else(|| format!("T{index}"), |generic| generic.name.clone());
                    let generic_span = generic.map_or(span, |generic| generic.span);
                    let key = (name, req);
                    required_seen
                        .entry(key)
                        .and_modify(|existing| {
                            if generic_span < *existing {
                                *existing = generic_span;
                            }
                        })
                        .or_insert(generic_span);
                }
            }
        }
    }
    for ((name, requirement), span) in required_seen {
        push_fact(
            &mut facts,
            TransferObligation {
                subject: format!("type_param:{name}"),
                requirement,
                status: TransferStatus::Required,
                detail: name,
            },
            span,
            Certainty::Inferred,
            FactOrigin::Body,
        );
    }
    facts.sort();
    facts.dedup();
    facts
}

/// Infer source-level `Send`/`Sync` statuses for every nominal struct and enum in `hir`.
pub fn infer_type_transfer(hir: &HirModule) -> Vec<Fact<TypeTransferFact>> {
    let mut facts = Vec::new();
    let mut record = |did: DefId, name: &str, generics: &[slime_hir::HirGenericParam], span: slime_diagnostics::Span| {
        let args: Vec<Ty> = generics
            .iter()
            .filter(|generic| !generic.is_const)
            .map(|generic| Ty::TypeParam(generic.index, generic.name.clone()))
            .collect();
        let ty = Ty::Named(did, args);
        let has_unknown_ty = contains_unknown_ty(hir, &ty, &mut HashSet::new());
        for requirement in [TransferRequirement::Send, TransferRequirement::Sync] {
            let boundary = match requirement {
                TransferRequirement::Send => super::t12::Boundary::Transfer,
                TransferRequirement::Sync => super::t12::Boundary::Scoped,
            };
            let mut required = Vec::new();
            let error = super::t12::transfer_error(
                hir,
                &ty,
                boundary,
                &mut HashSet::new(),
                &mut |index, _| {
                    if !required.contains(&index) {
                        required.push(index);
                    }
                },
            );
            let (status, certainty, origin) = if error.is_some() {
                (TransferStatus::Violated, Certainty::Proven, FactOrigin::Declared)
            } else if has_unknown_ty {
                (TransferStatus::Unknown, Certainty::Unknown, FactOrigin::Unknown)
            } else if required.is_empty() {
                (TransferStatus::Satisfied, Certainty::Proven, FactOrigin::Declared)
            } else {
                (TransferStatus::Required, Certainty::Proven, FactOrigin::Declared)
            };
            push_fact(
                &mut facts,
                TypeTransferFact {
                    name: name.to_owned(),
                    requirement,
                    status,
                },
                span,
                certainty,
                origin,
            );
        }
    };
    for (&did, s) in &hir.structs {
        record(did, &s.name, &s.generics, s.span);
    }
    for (&did, e) in &hir.enums {
        record(did, &e.name, &e.generics, e.span);
    }
    facts.sort();
    facts.dedup();
    facts
}

struct HirContractScan<'a> {
    hir: &'a HirModule,
    func: &'a HirFn,
    check: &'a CheckResult,
    contract: FunctionContract,
    calls: Vec<(DefId, slime_diagnostics::Span)>,
    unknown_call: Option<slime_diagnostics::Span>,
    local_names: HashMap<LocalId, String>,
    param_names: HashMap<LocalId, String>,
    field_accesses:
        std::collections::BTreeMap<String, std::collections::BTreeMap<String, slime_diagnostics::Span>>,
    has_transfer_boundary: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AccessMode {
    Read,
    Write,
    Consume,
}

impl<'a> HirContractScan<'a> {
    fn new(
        hir: &'a HirModule,
        func: &'a HirFn,
        visibility: ContractVisibility,
        check: &'a CheckResult,
    ) -> Self {
        let mut param_names = HashMap::new();
        for param in &func.params {
            param_names.insert(param.local, param.name.clone());
        }
        let mut scan = Self {
            hir,
            func,
            check,
            contract: FunctionContract::new(func.name.clone(), visibility, contract_span(func.span)),
            calls: Vec::new(),
            unknown_call: None,
            local_names: HashMap::new(),
            param_names,
            field_accesses: std::collections::BTreeMap::new(),
            has_transfer_boundary: false,
        };
        scan.contract.allocation = Fact::proven(
            AllocationFact::NoAlloc,
            contract_span(func.span),
            FactOrigin::Body,
        );
        scan.contract.possible_suspension = Fact::proven(
            SuspensionFact::NoSuspend,
            contract_span(func.span),
            FactOrigin::Body,
        );
        for param in &func.params {
            if param.mode == ParamMode::Take {
                push_fact(
                    &mut scan.contract.consumed,
                    format!("param:{}", param.name),
                    param.span,
                    Certainty::Proven,
                    FactOrigin::Declared,
                );
            }
        }
        scan
    }

    fn finish(&mut self, caps: &std::collections::BTreeSet<String>) {
        for cap in caps {
            let declared = self.func.needs.iter().any(|need| need == cap);
            let origin = if declared {
                FactOrigin::Declared
            } else if self.contract.visibility == ContractVisibility::Public {
                FactOrigin::PublicInference
            } else {
                FactOrigin::PrivateInference
            };
            push_fact(
                &mut self.contract.effects,
                cap.clone(),
                self.func.span,
                Certainty::Proven,
                origin,
            );
        }
        if self.func.attrs.is_no_alloc {
            push_fact(
                &mut self.contract.effects,
                "@no_alloc".to_owned(),
                self.func.span,
                Certainty::Proven,
                FactOrigin::Declared,
            );
        }
        let loans = super::infer_fn_return_loans(self.hir, self.func);
        for (index, param) in self.func.params.iter().enumerate() {
            if index < 64 && (loans.shared_mask & (1u64 << index)) != 0 {
                push_fact(
                    &mut self.contract.escaping_origins,
                    format!("return<-param:{}:shared", param.name),
                    self.func.span,
                    Certainty::Proven,
                    FactOrigin::Body,
                );
            }
            if index < 64 && (loans.mut_mask & (1u64 << index)) != 0 {
                push_fact(
                    &mut self.contract.escaping_origins,
                    format!("return<-param:{}:mut", param.name),
                    self.func.span,
                    Certainty::Proven,
                    FactOrigin::Body,
                );
            }
        }
        for (root, fields) in &self.field_accesses {
            let entries: Vec<(&String, &slime_diagnostics::Span)> = fields.iter().collect();
            for (i, (left, left_span)) in entries.iter().enumerate() {
                for (right, _) in entries.iter().skip(i + 1) {
                    if left == right {
                        continue;
                    }
                    let mut pair = [left.as_str(), right.as_str()];
                    pair.sort_unstable();
                    push_fact(
                        &mut self.contract.disjointness,
                        DisjointFact {
                            left: format!("{root}.{}", pair[0]),
                            right: format!("{root}.{}", pair[1]),
                        },
                        **left_span,
                        Certainty::Proven,
                        FactOrigin::Body,
                    );
                }
            }
        }
        if self.contract.trap_behavior.is_empty() {
            push_fact(
                &mut self.contract.trap_behavior,
                "none".to_owned(),
                self.func.span,
                Certainty::Proven,
                FactOrigin::Body,
            );
        }
        self.contract.transfer_obligations =
            transfer_obligations_for_hir_fn(self.hir, self.func, &[]);
        self.contract.type_transfer = infer_type_transfer(self.hir);
        self.contract.canonicalize();
    }

    fn note_path(
        &mut self,
        expr: &HirExpr,
        mode: AccessMode,
        span: slime_diagnostics::Span,
    ) -> Option<String> {
        let path = self.place_path(expr)?;
        if !path.starts_with("param:") {
            return Some(path);
        }
        let root = path.split('.').next().unwrap_or(&path).to_owned();
        if let Some(rest) = path.strip_prefix(&format!("{root}.")) {
            if !rest.contains('.') && !rest.contains('[') {
                let entry = self
                    .field_accesses
                    .entry(root.clone())
                    .or_default()
                    .entry(rest.to_owned())
                    .or_insert(span);
                if span < *entry {
                    *entry = span;
                }
            }
        }
        match mode {
            AccessMode::Read => push_fact(
                &mut self.contract.reads,
                path.clone(),
                span,
                Certainty::Proven,
                FactOrigin::Body,
            ),
            AccessMode::Write => push_fact(
                &mut self.contract.writes,
                path.clone(),
                span,
                Certainty::Proven,
                FactOrigin::Body,
            ),
            AccessMode::Consume => {
                push_fact(
                    &mut self.contract.reads,
                    path.clone(),
                    span,
                    Certainty::Proven,
                    FactOrigin::Body,
                );
                push_fact(
                    &mut self.contract.consumed,
                    path.clone(),
                    span,
                    Certainty::Proven,
                    FactOrigin::Body,
                );
            }
        }
        Some(path)
    }

    fn place_path(&self, expr: &HirExpr) -> Option<String> {
        match &expr.kind {
            HirExprKind::Path {
                res: Resolution::Local(local),
                ..
            } => {
                if let Some(name) = self.param_names.get(local) {
                    Some(format!("param:{name}"))
                } else {
                    self.local_names
                        .get(local)
                        .map(|name| format!("local:{name}"))
                }
            }
            HirExprKind::Field { base, field, .. } => {
                Some(format!("{}.{field}", self.place_path(base)?))
            }
            HirExprKind::Index { base, .. } => Some(format!("{}[]", self.place_path(base)?)),
            _ => None,
        }
    }

    fn bind_pattern(&mut self, pattern: &HirPattern) {
        match &pattern.kind {
            HirPatternKind::Binding { local, name, .. } => {
                self.local_names.insert(*local, name.clone());
            }
            HirPatternKind::Tuple(parts) | HirPatternKind::Slice(parts) | HirPatternKind::Or(parts) => {
                for part in parts {
                    self.bind_pattern(part);
                }
            }
            HirPatternKind::TupleStruct { fields, .. } => {
                for field in fields {
                    self.bind_pattern(field);
                }
            }
            HirPatternKind::Struct { fields, .. } => {
                for field in fields {
                    if let Some(local) = field.shorthand_local {
                        self.local_names.insert(local, field.name.clone());
                    }
                    if let Some(pattern) = &field.pattern {
                        self.bind_pattern(pattern);
                    }
                }
            }
            HirPatternKind::EnumShorthand { payload, .. } => match payload {
                HirEnumPatPayload::Unit => {}
                HirEnumPatPayload::Tuple(parts) => {
                    for part in parts {
                        self.bind_pattern(part);
                    }
                }
                HirEnumPatPayload::Struct { fields, .. } => {
                    for field in fields {
                        if let Some(local) = field.shorthand_local {
                            self.local_names.insert(local, field.name.clone());
                        }
                        if let Some(pattern) = &field.pattern {
                            self.bind_pattern(pattern);
                        }
                    }
                }
            },
            _ => {}
        }
    }

    fn block(&mut self, block: &HirBlock) {
        for statement in &block.stmts {
            match &statement.kind {
                HirStmtKind::Let {
                    pattern,
                    init,
                    else_branch,
                    ..
                } => {
                    self.expr(init, AccessMode::Read);
                    self.bind_pattern(pattern);
                    if let Some(else_branch) = else_branch {
                        self.block(else_branch);
                    }
                }
                HirStmtKind::Assign { target, op, value } => {
                    self.expr(target, AccessMode::Write);
                    if !matches!(op, AssignOp::Assign) {
                        self.expr(target, AccessMode::Read);
                        if matches!(self.check.expr_types.get(&target.id), Some(Ty::Int(_))) {
                            if matches!(
                                op,
                                AssignOp::AddAssign
                                    | AssignOp::SubAssign
                                    | AssignOp::MulAssign
                                    | AssignOp::DivAssign
                                    | AssignOp::RemAssign
                                    | AssignOp::ShlAssign
                                    | AssignOp::ShrAssign
                            ) {
                                push_fact(
                                    &mut self.contract.trap_behavior,
                                    "IntegerOverflow".to_owned(),
                                    statement.span,
                                    Certainty::Proven,
                                    FactOrigin::Body,
                                );
                            }
                            if matches!(op, AssignOp::DivAssign | AssignOp::RemAssign) {
                                push_fact(
                                    &mut self.contract.trap_behavior,
                                    "DivideByZero".to_owned(),
                                    statement.span,
                                    Certainty::Proven,
                                    FactOrigin::Body,
                                );
                            }
                        }
                    }
                    self.expr(value, AccessMode::Read);
                }
                HirStmtKind::Expr { expr, .. }
                | HirStmtKind::Defer { body: expr }
                | HirStmtKind::ErrDefer { body: expr } => self.expr(expr, AccessMode::Read),
                HirStmtKind::WorkgroupVar { local, name, .. } => {
                    self.local_names.insert(*local, name.clone());
                }
                HirStmtKind::Item => {}
            }
        }
        if let Some(tail) = &block.tail {
            self.expr(tail, AccessMode::Read);
        }
    }

    fn call_arg_mode(mode: ArgMode) -> AccessMode {
        match mode {
            ArgMode::Normal => AccessMode::Read,
            ArgMode::Mut => AccessMode::Write,
            ArgMode::Take => AccessMode::Consume,
        }
    }

    fn note_direct_call(&mut self, callee: &HirExpr, span: slime_diagnostics::Span) {
        match &callee.kind {
            HirExprKind::Path {
                res: Resolution::Def(def_id),
                ..
            } => {
                if self.hir.fns.contains_key(def_id) {
                    self.calls.push((*def_id, span));
                } else {
                    self.unknown_call.get_or_insert(span);
                }
            }
            HirExprKind::TypeApply { expr, .. } => self.note_direct_call(expr, span),
            HirExprKind::Path {
                res: Resolution::Builtin(symbol),
                segments,
                ..
            } => {
                use slime_hir::BuiltinSym;
                match symbol {
                    BuiltinSym::FnPrint | BuiltinSym::FnPrintln => {
                        push_fact(
                            &mut self.contract.effects,
                            "io".to_owned(),
                            span,
                            Certainty::Proven,
                            FactOrigin::Body,
                        );
                        self.contract.allocation =
                            Fact::proven(AllocationFact::MayAlloc, contract_span(span), FactOrigin::Body);
                    }
                    BuiltinSym::FnTasks | BuiltinSym::FnSpawn | BuiltinSym::FnParFor => {
                        self.has_transfer_boundary = true;
                        self.contract.possible_suspension = Fact::proven(
                            SuspensionFact::MaySuspend,
                            contract_span(span),
                            FactOrigin::Body,
                        );
                    }
                    _ => {
                        let _ = segments;
                        if segments.last().is_some_and(|name| name == "panic") {
                            push_fact(
                                &mut self.contract.trap_behavior,
                                "Panic".to_owned(),
                                span,
                                Certainty::Proven,
                                FactOrigin::Body,
                            );
                        }
                    }
                }
            }
            HirExprKind::Path { segments, .. }
                if segments.last().is_some_and(|name| name == "panic") =>
            {
                push_fact(
                    &mut self.contract.trap_behavior,
                    "Panic".to_owned(),
                    span,
                    Certainty::Proven,
                    FactOrigin::Body,
                );
            }
            HirExprKind::Path { .. } => {
                self.unknown_call.get_or_insert(span);
            }
            _ => {
                self.unknown_call.get_or_insert(span);
            }
        }
    }

    fn method_effect(
        &mut self,
        base: &HirExpr,
        method: &str,
        span: slime_diagnostics::Span,
        capability_call: bool,
    ) {
        const ALLOC_METHODS: &[&str] = &[
            "push", "push_str", "insert", "reserve", "clone", "to_string", "collect",
            "extend", "sort", "sort_by", "format", "into_bytes", "concat",
            "bounded", "rendezvous",
        ];
        const SUSPEND_METHODS: &[&str] = &[
            "recv", "send", "recv_wait", "send_wait", "wait", "wait_event", "join",
            "sleep", "acquire", "lock",
        ];
        const PURE_METHODS: &[&str] = &[
            "len", "is_empty", "get", "get_mut", "first", "last", "as_slice",
            "as_mut_slice", "contains", "keys", "values", "iter", "next", "cap",
            "capacity", "has", "is_some", "is_none", "is_ok", "is_err",
        ];
        let receiver_ty = self.check.expr_types.get(&base.id);
        let is_lock_with = method == "with"
            && (matches!(receiver_ty, Some(Ty::Lock(_)))
                || matches!(
                    &base.kind,
                    HirExprKind::Path {
                        res: Resolution::Builtin(BuiltinSym::Lock),
                        ..
                    }
                ));
        let is_string_join = method == "join"
            && matches!(
                receiver_ty,
                Some(Ty::Str | Ty::String | Ty::Slice(_) | Ty::VecList(_))
            );
        if capability_call && self.contract.allocation.value == AllocationFact::NoAlloc {
            self.contract.allocation = Fact::unknown(
                AllocationFact::Unknown,
                contract_span(span),
                FactOrigin::Unknown,
            );
        }
        if (ALLOC_METHODS.contains(&method) || is_string_join)
            && !matches!(self.contract.allocation.value, AllocationFact::MayAlloc)
        {
            self.contract.allocation =
                Fact::proven(AllocationFact::MayAlloc, contract_span(span), FactOrigin::Body);
        }
        if (SUSPEND_METHODS.contains(&method) && !is_string_join) || is_lock_with {
            self.has_transfer_boundary = true;
            if !matches!(self.contract.possible_suspension.value, SuspensionFact::MaySuspend) {
                self.contract.possible_suspension = Fact::proven(
                    SuspensionFact::MaySuspend,
                    contract_span(span),
                    FactOrigin::Body,
                );
            }
        }
        if matches!(method, "unwrap" | "expect") {
            push_fact(
                &mut self.contract.trap_behavior,
                "Panic".to_owned(),
                span,
                Certainty::Proven,
                FactOrigin::Body,
            );
            return;
        }
        if ALLOC_METHODS.contains(&method)
            || SUSPEND_METHODS.contains(&method)
            || is_lock_with
            || PURE_METHODS.contains(&method)
            || capability_call
        {
            return;
        }
        if let Some(Ty::Named(did, _)) = receiver_ty {
            if let Some(method_did) = self
                .hir
                .inherent_methods
                .get(&(*did, method.to_owned()))
                .copied()
                .or_else(|| {
                    self.hir
                        .trait_impl_methods
                        .get(&(*did, method.to_owned()))
                        .map(|(_, f)| *f)
                })
            {
                if self.hir.fns.contains_key(&method_did) {
                    self.calls.push((method_did, span));
                    return;
                }
            }
        }
        self.unknown_call.get_or_insert(span);
    }

    fn expr(&mut self, expr: &HirExpr, mode: AccessMode) {
        match &expr.kind {
            HirExprKind::Literal(_) => {
                if self.check.is_coerced_string_literal(expr.id) {
                    if !matches!(self.contract.allocation.value, AllocationFact::MayAlloc) {
                        self.contract.allocation = Fact::proven(
                            AllocationFact::MayAlloc,
                            contract_span(expr.span),
                            FactOrigin::Body,
                        );
                    }
                    push_fact(
                        &mut self.contract.trap_behavior,
                        "IntegerOverflow".to_owned(),
                        expr.span,
                        Certainty::Proven,
                        FactOrigin::Body,
                    );
                }
            }
            HirExprKind::Error => {}
            HirExprKind::Path { .. } => {
                if self.note_path(expr, mode, expr.span).is_none() {
                    if let HirExprKind::Path {
                        res: Resolution::Builtin(BuiltinSym::FnPrint | BuiltinSym::FnPrintln),
                        ..
                    } = &expr.kind
                    {
                        self.note_direct_call(expr, expr.span);
                    }
                }
            }
            HirExprKind::EnumShorthand { args, .. } => {
                if let Some(args) = args {
                    for arg in args {
                        self.expr(&arg.value, Self::call_arg_mode(arg.mode));
                    }
                }
            }
            HirExprKind::Tuple(items) | HirExprKind::Array(items) => {
                for item in items {
                    self.expr(item, AccessMode::Read);
                }
            }
            HirExprKind::ArrayRepeat { value, count, .. } => {
                self.expr(value, AccessMode::Read);
                self.expr(count, AccessMode::Read);
            }
            HirExprKind::MapLit(entries) => {
                for (key, value) in entries {
                    self.expr(key, AccessMode::Read);
                    self.expr(value, AccessMode::Read);
                }
            }
            HirExprKind::StructLit { fields, rest, .. } => {
                for (_, value, _) in fields {
                    self.expr(value, AccessMode::Read);
                }
                if let Some(rest) = rest {
                    self.expr(rest, AccessMode::Read);
                }
            }
            HirExprKind::Unary { op, expr: inner } => {
                self.expr(inner, AccessMode::Read);
                if matches!(op, UnaryOp::Neg)
                    && matches!(self.check.expr_types.get(&expr.id), Some(Ty::Int(_)))
                {
                    push_fact(
                        &mut self.contract.trap_behavior,
                        "IntegerOverflow".to_owned(),
                        expr.span,
                        Certainty::Proven,
                        FactOrigin::Body,
                    );
                }
            }
            HirExprKind::Try(inner) => self.expr(inner, AccessMode::Read),
            HirExprKind::Binary { op, lhs, rhs } => {
                self.expr(lhs, AccessMode::Read);
                self.expr(rhs, AccessMode::Read);
                let integer = matches!(self.check.expr_types.get(&expr.id), Some(Ty::Int(_)));
                if integer {
                    if matches!(
                        op,
                        BinaryOp::Add
                            | BinaryOp::Sub
                            | BinaryOp::Mul
                            | BinaryOp::Div
                            | BinaryOp::Rem
                            | BinaryOp::Shl
                            | BinaryOp::Shr
                    ) {
                        push_fact(
                            &mut self.contract.trap_behavior,
                            "IntegerOverflow".to_owned(),
                            expr.span,
                            Certainty::Proven,
                            FactOrigin::Body,
                        );
                    }
                    if matches!(op, BinaryOp::Div | BinaryOp::Rem) {
                        push_fact(
                            &mut self.contract.trap_behavior,
                            "DivideByZero".to_owned(),
                            expr.span,
                            Certainty::Proven,
                            FactOrigin::Body,
                        );
                    }
                }
            }
            HirExprKind::Range { start, end, .. } => {
                if let Some(start) = start {
                    self.expr(start, AccessMode::Read);
                }
                if let Some(end) = end {
                    self.expr(end, AccessMode::Read);
                }
            }
            HirExprKind::Field { base, .. } => {
                let recorded = self.note_path(expr, mode, expr.span).is_some();
                if !recorded
                    || !matches!(
                        base.kind,
                        HirExprKind::Path { .. } | HirExprKind::Field { .. }
                    )
                {
                    self.expr(base, AccessMode::Read);
                }
            }
            HirExprKind::FieldProject { base, .. } => self.expr(base, AccessMode::Read),
            HirExprKind::MethodCall {
                base,
                method,
                method_span,
                args,
                ..
            } => {
                let capability_call = matches!(
                    &base.kind,
                    HirExprKind::Path {
                        res: Resolution::Builtin(symbol),
                        ..
                    } if symbol.capability_name().is_some()
                );
                if matches!(
                    &base.kind,
                    HirExprKind::Path {
                        res: Resolution::Builtin(BuiltinSym::Lock | BuiltinSym::Chan),
                        ..
                    }
                ) {
                    self.has_transfer_boundary = true;
                }
                let mutates = matches!(
                    method.as_str(),
                    "push" | "push_str" | "insert" | "reserve" | "pop" | "remove"
                        | "clear" | "set" | "sort" | "sort_by" | "swap" | "extend" | "retain"
                );
                let receiver_int = matches!(
                    self.check.expr_types.get(&base.id),
                    Some(Ty::Int(_))
                );
                self.expr(
                    base,
                    if mutates {
                        AccessMode::Write
                    } else {
                        AccessMode::Read
                    },
                );
                if receiver_int {
                    match method.as_str() {
                        "checked_add" | "checked_sub" | "checked_mul" | "checked_neg" => {
                            push_fact(
                                &mut self.contract.trap_behavior,
                                "IntegerOverflow".to_owned(),
                                *method_span,
                                Certainty::Proven,
                                FactOrigin::Body,
                            );
                        }
                        "checked_div" | "checked_rem" => {
                            push_fact(
                                &mut self.contract.trap_behavior,
                                "IntegerOverflow".to_owned(),
                                *method_span,
                                Certainty::Proven,
                                FactOrigin::Body,
                            );
                            push_fact(
                                &mut self.contract.trap_behavior,
                                "DivideByZero".to_owned(),
                                *method_span,
                                Certainty::Proven,
                                FactOrigin::Body,
                            );
                        }
                        _ => {}
                    }
                }
                self.method_effect(base, method, *method_span, capability_call);
                for arg in args {
                    self.expr(&arg.value, Self::call_arg_mode(arg.mode));
                }
            }
            HirExprKind::TypeApply { expr, .. } => self.expr(expr, mode),
            HirExprKind::Call { callee, args, .. } => {
                self.note_direct_call(callee, expr.span);
                for arg in args {
                    self.expr(&arg.value, Self::call_arg_mode(arg.mode));
                }
            }
            HirExprKind::Index { base, index } => {
                if self.note_path(expr, mode, expr.span).is_none() {
                    self.expr(base, AccessMode::Read);
                }
                self.expr(index, AccessMode::Read);
                push_fact(
                    &mut self.contract.trap_behavior,
                    "OutOfBounds".to_owned(),
                    expr.span,
                    Certainty::Proven,
                    FactOrigin::Body,
                );
            }
            HirExprKind::Block(block) => self.block(block),
            HirExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                self.expr(cond, AccessMode::Read);
                self.block(then_branch);
                if let Some(else_branch) = else_branch {
                    self.expr(else_branch, AccessMode::Read);
                }
            }
            HirExprKind::Match { scrutinee, arms } => {
                self.expr(scrutinee, AccessMode::Read);
                for arm in arms {
                    if let Some(guard) = &arm.guard {
                        self.expr(guard, AccessMode::Read);
                    }
                    self.bind_pattern(&arm.pattern);
                    self.expr(&arm.body, AccessMode::Read);
                }
            }
            HirExprKind::For {
                binders,
                iter,
                body,
            } => {
                self.expr(iter, AccessMode::Read);
                for (_, pattern) in binders {
                    self.bind_pattern(pattern);
                }
                self.block(body);
            }
            HirExprKind::While { cond, body } => {
                self.expr(cond, AccessMode::Read);
                self.block(body);
            }
            HirExprKind::Loop(body) => self.block(body),
            HirExprKind::Break(value) => {
                if let Some(value) = value {
                    self.expr(value, AccessMode::Read);
                }
            }
            HirExprKind::Continue => {}
            HirExprKind::Return(value) => {
                if let Some(value) = value {
                    let non_copy = self
                        .check
                        .expr_types
                        .get(&value.id)
                        .is_some_and(|ty| !ty.is_copy(self.hir));
                    self.expr(
                        value,
                        if non_copy {
                            AccessMode::Consume
                        } else {
                            AccessMode::Read
                        },
                    );
                }
            }
            HirExprKind::Assert { cond, message } => {
                self.expr(cond, AccessMode::Read);
                if let Some(message) = message {
                    self.expr(message, AccessMode::Read);
                }
                push_fact(
                    &mut self.contract.trap_behavior,
                    "AssertFailed".to_owned(),
                    expr.span,
                    Certainty::Proven,
                    FactOrigin::Body,
                );
            }
            HirExprKind::Closure { body, .. } => self.expr(body, AccessMode::Read),
            HirExprKind::Provide { providers, body } => {
                for provider in providers {
                    self.expr(provider, AccessMode::Read);
                }
                self.block(body);
            }
            HirExprKind::FormatString { parts } => {
                let mut has_expr = false;
                for part in parts {
                    if let slime_hir::HirFormatPart::Expr { expr, .. } = part {
                        has_expr = true;
                        self.expr(expr, AccessMode::Read);
                    }
                }
                if has_expr {
                    if !matches!(self.contract.allocation.value, AllocationFact::MayAlloc) {
                        self.contract.allocation = Fact::proven(
                            AllocationFact::MayAlloc,
                            contract_span(expr.span),
                            FactOrigin::Body,
                        );
                    }
                    push_fact(
                        &mut self.contract.trap_behavior,
                        "IntegerOverflow".to_owned(),
                        expr.span,
                        Certainty::Proven,
                        FactOrigin::Body,
                    );
                }
            }
            HirExprKind::ComptimeFor { body, .. } => self.block(body),
        }
    }
}

impl Checker<'_> {
    pub(super) fn check_output(&mut self, got: &Ty, span: Span, verb: &str) {
        let ty = self.tctx.zonk(got, true);
        if self.reject_secret_output(&ty, span) {
            return;
        }
        if let Some(bad) = unprintable(self.hir, &ty, &mut HashSet::new()) {
            let label = if bad == ty {
                "select a printable field or convert the value to a string".to_owned()
            } else {
                format!(
                    "contains a value of type `{}` that cannot be printed",
                    bad.display(self.hir)
                )
            };
            self.diagnostics.push(
                Diagnostic::error(format!(
                    "cannot {verb} value of type `{}`",
                    ty.display(self.hir)
                ))
                .with_code("E0302")
                .with_primary(span, label),
            );
        }
    }
}

// Follow the payloads emitted by slime-lower's emit_fmt_place. Tables, maps
// and sets print only their lengths. The secret check is stricter by design.
fn unprintable(hir: &HirModule, ty: &Ty, active: &mut HashSet<DefId>) -> Option<Ty> {
    let mut child = |t: &Ty| unprintable(hir, t, active);
    match ty {
        Ty::Unit
        | Ty::Bool
        | Ty::Int(_)
        | Ty::Float(_)
        | Ty::Char
        | Ty::Str
        | Ty::String
        | Ty::Vec(..)
        | Ty::StrSpan
        | Ty::ByteSpan
        | Ty::StrSpan64
        | Ty::IoError
        | Ty::DbError
        | Ty::FmtError
        | Ty::Table(_)
        | Ty::Columns(_)
        | Ty::Map(..)
        | Ty::Set(_) => None,
        // Deferred types are validated again when MIR specializes the formatter.
        Ty::TypeParam(..) | Ty::ComptimeProj | Ty::Infer(_) | Ty::Never | Ty::Error => None,
        Ty::View(t)
        | Ty::MutView(t)
        | Ty::Option(t)
        | Ty::Array(t, _)
        | Ty::Slice(t)
        | Ty::VecList(t) => child(t),
        Ty::Result(t, e) => child(t).or_else(|| child(e)),
        Ty::Tuple(items) => items.iter().find_map(child),
        Ty::Named(id, args) => {
            if !active.insert(*id) {
                return args.iter().find_map(|t| unprintable(hir, t, active));
            }
            let mut field = |t: &HirType| {
                let field_ty = subst_ty(&resolve_hir_type(hir, t), args);
                unprintable(hir, &field_ty, active)
            };
            let bad = if let Some(s) = hir.structs.get(id) {
                s.fields.iter().find_map(|f| field(&f.ty))
            } else if let Some(e) = hir.enums.get(id) {
                e.variants.iter().find_map(|v| match &v.kind {
                    HirVariantKind::Unit => None,
                    HirVariantKind::Tuple(ts) => ts.iter().find_map(&mut field),
                    HirVariantKind::Struct(fs) => fs.iter().find_map(|f| field(&f.ty)),
                })
            } else {
                Some(ty.clone())
            };
            active.remove(id);
            bad
        }
        _ => Some(ty.clone()),
    }
}
