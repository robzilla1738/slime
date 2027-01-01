//! Infer transfer requirements from generic bodies. Store only direct facts
//! between edits, so removing a transfer also removes its transitive effects.
use super::layout::SpecializationFlow;
use super::t12::{transfer_error, Boundary};
use super::{remap_nominal_ty, CheckResult, Checker, HirIdMap};
use crate::ty::Ty;
use slime_diagnostics::{Diagnostic, DiagnosticBag, Span};
use slime_hir::{DefId, HirId, HirModule};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::Arc;

#[derive(Debug, Clone, Copy)]
struct Location {
    offset: u32,
    length: u32,
}

impl Location {
    fn relative(span: Span, start: u32) -> Self {
        Self {
            offset: span.start - start,
            length: span.end - span.start,
        }
    }

    fn resolve(self, owner: Span) -> Span {
        let start = owner.start + self.offset;
        Span::new(owner.file, start, start + self.length)
    }
}

#[derive(Debug, Clone)]
struct Call {
    location: Location,
    node: u32,
}

#[derive(Debug, Clone)]
struct CallSites {
    node_start: u32,
    // Relative positions remain valid even when an edit shifts every node.
    calls: Arc<Vec<Call>>,
    // A caller may import the same definition under multiple names. Store
    // only spellings that differ from its canonical symbol, by relative ID.
    spellings: Option<Arc<BTreeMap<u32, String>>>,
}

impl CallSites {
    fn instances<'a>(
        &'a self,
        key: (DefId, DefId),
        args: &'a HirIdMap<Vec<Ty>>,
        previous: Option<&'a CheckResult>,
    ) -> impl Iterator<Item = (&'a Call, &'a [Ty])> {
        // Unchanged bodies still live in the previous revision. Read their
        // type table in place until the checker merges revisions.
        let prior = previous.and_then(|old| {
            let base = old.transfers.callers.get(&key)?.node_start;
            Some((base, &old.call_type_args))
        });
        self.calls.iter().map(move |call| {
            let types = args
                .get(&HirId(self.node_start + call.node))
                .or_else(|| {
                    let (base, table) = prior?;
                    table.get(&HirId(base + call.node))
                })
                .expect("checked generic instance has type arguments");
            (call, types.as_slice())
        })
    }
}

/// Direct requirements and incoming generic specializations. Ordering by (callee, caller)
/// lets validation visit one callee's sites in definition order without
/// building a second index on each edit.
#[derive(Default, Debug, Clone)]
pub struct TransferFacts {
    // Positions survive edits that renumber locals or shift the body.
    consumed_params: HashSet<(DefId, usize)>,
    requirements: BTreeMap<DefId, Vec<(u32, Boundary, Location)>>,
    callers: BTreeMap<(DefId, DefId), CallSites>,
}

impl Checker<'_> {
    pub(super) fn record_sum_transfer(&mut self, local: slime_hir::LocalId) {
        let Some(id) = self.current_fn_id else { return };
        let Some(&index) = self.sum_bindings.get(&local) else { return };
        self.transfers.consumed_params.insert((id, index));
    }

    pub(super) fn check_boundary(
        &mut self,
        ty: &Ty,
        boundary: Boundary,
        span: Span,
    ) -> Option<String> {
        let owner = self.transfer_owner;
        transfer_error(
            self.hir,
            ty,
            boundary,
            &mut HashSet::new(),
            &mut |index, mode| {
                if let Some((owner, _, start)) = owner {
                    let requirements = self.transfers.requirements.entry(owner).or_default();
                    if !requirements
                        .iter()
                        .any(|&(i, b, _)| i == index && b == mode)
                    {
                        requirements.push((index, mode, Location::relative(span, start)));
                    }
                }
            },
        )
    }

    pub(super) fn generic_call(&mut self, id: HirId, callee: DefId, span: Span, args: Vec<Ty>) {
        self.generic_path(id, callee, span, args, &[]);
    }

    pub(super) fn generic_path(
        &mut self,
        id: HirId,
        callee: DefId,
        span: Span,
        args: Vec<Ty>,
        segments: &[String],
    ) {
        if let Some((owner, node_start, start)) = self.transfer_owner {
            let sites = self
                .transfers
                .callers
                .entry((callee, owner))
                .or_insert_with(|| CallSites {
                    node_start,
                    calls: Arc::default(),
                    spellings: None,
                });
            if !segments.is_empty()
                && self
                    .hir
                    .def(callee)
                    .is_some_and(|def| segments != std::slice::from_ref(&def.name))
            {
                Arc::make_mut(sites.spellings.get_or_insert_with(Arc::default))
                    .insert(id.0 - node_start, segments.join("."));
            }
            Arc::make_mut(&mut sites.calls).push(Call {
                location: Location::relative(span, start),
                node: id.0 - node_start,
            });
        }
        self.call_type_args.insert(id, args);
    }

    pub(super) fn reuse_transfers(
        &mut self,
        old: &CheckResult,
        retained: impl Fn(DefId) -> bool,
        remap: Option<&HashMap<DefId, DefId>>,
    ) -> Option<()> {
        let retained_owner = |id| {
            let owner = match remap {
                Some(map) => *map.get(&id)?,
                None => id,
            };
            retained(owner).then_some(owner)
        };
        for &(id, index) in &old.transfers.consumed_params {
            if let Some(owner) = retained_owner(id) {
                self.transfers.consumed_params.insert((owner, index));
            }
        }
        for (&id, requirements) in &old.transfers.requirements {
            if let Some(owner) = retained_owner(id) {
                self.transfers
                    .requirements
                    .insert(owner, requirements.clone());
            }
        }
        for (&(callee, id), sites) in &old.transfers.callers {
            let Some(owner) = retained_owner(id) else {
                continue;
            };
            let node_start = self
                .hir
                .fns
                .get(&owner)
                .map(|f| f.node_ids.start)
                .or_else(|| {
                    self.hir
                        .tests
                        .iter()
                        .find(|t| t.def_id == owner)
                        .map(|t| t.node_ids.start)
                })?;
            let callee = if let Some(map) = remap {
                let mapped_callee = *map.get(&callee)?;
                for call in sites.calls.iter() {
                    let args = old
                        .call_type_args
                        .get(&HirId(sites.node_start + call.node))?;
                    let mapped = args
                        .iter()
                        .map(|ty| remap_nominal_ty(ty, map))
                        .collect::<Option<_>>()?;
                    self.call_type_args
                        .insert(HirId(node_start + call.node), mapped);
                }
                mapped_callee
            } else {
                callee
            };
            self.transfers.callers.insert(
                (callee, owner),
                CallSites {
                    node_start,
                    calls: Arc::clone(&sites.calls),
                    spellings: sites.spellings.clone(),
                },
            );
        }
        Some(())
    }
}

impl TransferFacts {
    /// True when a built-in sum parameter passes an owned payload out of its match.
    pub fn consumes_param(&self, owner: DefId, index: usize) -> bool {
        self.consumed_params.contains(&(owner, index))
    }

    fn check_specializations(
        &self,
        hir: &HirModule,
        args: &HirIdMap<Vec<Ty>>,
        previous: Option<&CheckResult>,
        diagnostics: &mut DiagnosticBag,
    ) {
        let mut flow = SpecializationFlow::new();
        for (&key @ (callee, owner), sites) in &self.callers {
            if !hir.fns.get(&owner).is_some_and(|f| !f.generics.is_empty()) {
                continue;
            }
            for (call, types) in sites.instances(key, args, previous) {
                flow.record(owner, callee, types, (callee, call.location));
            }
        }

        let mut reported = HashSet::new();
        for (owner, (callee, location)) in flow.unbounded() {
            if reported.insert(owner) {
                let def = &hir.defs[owner.0 as usize];
                let target = &hir.defs[callee.0 as usize];
                diagnostics.push(
                    Diagnostic::error(format!(
                        "unbounded generic specialization of `{}` through `{}`",
                        def.name, target.name
                    ))
                    .with_code("E0408")
                    .with_primary(
                        location.resolve(def.span),
                        "recursive arguments gain a layer on every cycle",
                    ),
                );
            }
        }
    }

    pub(super) fn validate(
        &self,
        hir: &HirModule,
        args: &HirIdMap<Vec<Ty>>,
        previous: Option<&CheckResult>,
        diagnostics: &mut DiagnosticBag,
    ) {
        self.check_specializations(hir, args, previous, diagnostics);
        let mut pending = VecDeque::new();
        let mut seen = HashSet::new();
        for (&owner, requirements) in &self.requirements {
            let definition = hir.def(owner).expect("generic definition");
            for &(index, boundary, location) in requirements {
                seen.insert((owner, index, boundary));
                pending.push_back((owner, index, boundary, location.resolve(definition.span)));
            }
        }
        let mut emitted = HashSet::new();
        while let Some((callee, index, boundary, origin)) = pending.pop_front() {
            let range = (callee, DefId(0))..=(callee, DefId(u32::MAX));
            for (&key @ (_, owner), sites) in self.callers.range(range) {
                let mut require = |i, mode| {
                    if seen.insert((owner, i, mode)) {
                        pending.push_back((owner, i, mode, origin));
                    }
                };
                let mut last: Option<(Ty, Option<String>)> = None;
                for (call, types) in sites.instances(key, args, previous) {
                    let Some(arg) = types.get(index as usize) else {
                        continue;
                    };
                    // Equal consecutive arguments propagate the same obligations
                    // in this caller. Each site still owns its diagnostic.
                    let reason = match &last {
                        Some((ty, reason)) if ty == arg => reason.clone(),
                        _ => {
                            let reason = transfer_error(
                                hir,
                                arg,
                                boundary,
                                &mut HashSet::new(),
                                &mut require,
                            );
                            last = Some((arg.clone(), reason.clone()));
                            reason
                        }
                    };
                    let Some(why) = reason else { continue };
                    if !emitted.insert((owner, call.node, index, boundary)) {
                        continue;
                    }
                    let Some(def) = hir.def(owner) else { continue };
                    let span = call.location.resolve(def.span);
                    let name = sites
                        .spellings
                        .as_ref()
                        .and_then(|names| names.get(&call.node))
                        .or_else(|| hir.def(callee).map(|d| &d.name))
                        .map_or("?", String::as_str);
                    let (code, requirement) = match boundary {
                        Boundary::Transfer => ("E0425", "Send"),
                        Boundary::Scoped => ("E0422", "Sync"),
                    };
                    diagnostics.push(
                        Diagnostic::error(format!(
                            "type argument `{}` of `{name}` must be {requirement} ({why})",
                            arg.display(hir)
                        ))
                        .with_code(code)
                        .with_primary(
                            span,
                            format!("type parameter {} requires {requirement}", index + 1),
                        )
                        .with_secondary(origin, "this operation requires thread-safe access"),
                    );
                }
            }
        }
    }
}
