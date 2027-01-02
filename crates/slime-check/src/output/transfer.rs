//! Source-level `Send`/`Sync` transfer obligation inference for HIR items.

use super::*;
use slime_mir::semantics::{
    Certainty, Fact, FactOrigin, TransferObligation, TransferRequirement, TransferStatus,
    TypeTransferFact,
};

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
        | Ty::Weak(t)
        | Ty::Box(t)
        | Ty::Secret(t)
        | Ty::Wrapping(t)
        | Ty::Saturating(t)
        | Ty::Chan(t)
        | Ty::Lock(t)
        | Ty::OnceLock(t)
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
                TransferRequirement::Send => super::super::t12::Boundary::Transfer,
                TransferRequirement::Sync => super::super::t12::Boundary::Scoped,
            };
            let mut required = Vec::new();
            let error = super::super::t12::transfer_error(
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
                        .any(|&(_, req_boundary)| req_boundary == super::super::t12::Boundary::Transfer);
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
                        super::super::t12::Boundary::Transfer => TransferRequirement::Send,
                        super::super::t12::Boundary::Scoped => TransferRequirement::Sync,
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
                TransferRequirement::Send => super::super::t12::Boundary::Transfer,
                TransferRequirement::Sync => super::super::t12::Boundary::Scoped,
            };
            let mut required = Vec::new();
            let error = super::super::t12::transfer_error(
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
