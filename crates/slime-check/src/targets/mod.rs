//! Static verification of typed `@when(...)` and `when <cond> { ... }` guards.
//!
//! Enforces:
//! - declared package feature validation (`E0218`)
//! - disjointness and signature parity across conditional sibling groups (`E0219`)
//! - additive-only feature monotonicity (`E0219`)
//! - caller-guard implication / target coverage on references (`E0219`)

use std::collections::{BTreeSet, HashMap};

use slime_diagnostics::{Diagnostic, Span};
use slime_hir::{DefId, DefKind, HirFn, HirModule};
use slime_syntax::targets::{disjoint, first_counterexample, first_overlap, TargetCond};

use crate::checker::{resolve_hir_type, Checker};

/// Precomputed group lookup table built once per checked module.
#[derive(Clone, Debug, Default)]
pub(crate) struct TargetGuardIndex {
    pub(crate) conflicts: Vec<(String, String)>,
    pub(crate) declared_features: Option<BTreeSet<String>>,
    /// Maps every conditional sibling `DefId` to its group's union condition.
    pub(crate) group_union: HashMap<DefId, TargetCond>,
    /// Members belonging to any conditional sibling group.
    pub(crate) in_group: BTreeSet<DefId>,
}

impl TargetGuardIndex {
    pub(crate) fn build(hir: &HirModule) -> Self {
        let (conflicts, declared_features) = match &hir.target_context {
            Some(ctx) => (ctx.feature_conflicts.clone(), ctx.declared_features.clone()),
            None => (Vec::new(), None),
        };
        if hir.cond_groups.is_empty() {
            return Self {
                conflicts,
                declared_features,
                group_union: HashMap::new(),
                in_group: BTreeSet::new(),
            };
        }
        let mut group_union = HashMap::new();
        let mut in_group = BTreeSet::new();
        for members in hir.cond_groups.values() {
            let union = members
                .iter()
                .filter_map(|id| hir.def(*id).and_then(|d| d.attrs.when_cond.clone()))
                .fold(TargetCond::Bool(false), TargetCond::disjoin);
            for &id in members {
                in_group.insert(id);
                group_union.insert(id, union.clone());
            }
        }
        Self {
            conflicts,
            declared_features,
            group_union,
            in_group,
        }
    }

    pub(crate) fn available_cond<'a>(
        &'a self,
        hir: &'a HirModule,
        def_id: DefId,
    ) -> Option<&'a TargetCond> {
        if let Some(union) = self.group_union.get(&def_id) {
            return Some(union);
        }
        hir.def(def_id).and_then(|d| d.attrs.when_cond.as_ref())
    }
}

/// Validates that every `feature("...")` predicate inside `cond` is declared in `[features]`
/// when checking a package with a `slime.toml` manifest.
pub(crate) fn validate_declared_features(
    index: &TargetGuardIndex,
    cond: &TargetCond,
    span: Span,
    diagnostics: &mut slime_diagnostics::DiagnosticBag,
) {
    let Some(declared) = &index.declared_features else {
        return;
    };
    let mut used = BTreeSet::new();
    cond.collect_features(&mut used);
    for feat in used {
        if !declared.contains(&feat) {
            diagnostics.push(
                Diagnostic::error(format!(
                    "undeclared feature `{feat}` in target condition"
                ))
                .with_code("E0218")
                .with_primary(span, format!("feature `{feat}` is not declared in `[features]`"))
                .with_help(format!(
                    "declare `{feat} = []` under `[features]` in slime.toml or fix the typo"
                )),
            );
        }
    }
}

/// Validates module-level `@when(...)` attributes, sibling disjointness, signature parity,
/// and additive-only feature monotonicity.
pub(crate) fn check_module_targets(checker: &mut Checker<'_>) {
    let hir = checker.hir;
    let index = &checker.target_guards;

    if let Some(cond) = &hir.attrs.when_cond {
        validate_declared_features(index, cond, Span::DUMMY, &mut checker.diagnostics);
    }

    for def in &hir.defs {
        if let Some(cond) = &def.attrs.when_cond {
            validate_declared_features(index, cond, def.span, &mut checker.diagnostics);
            if !index.in_group.contains(&def.id)
                && matches!(
                    def.kind,
                    DefKind::Fn
                        | DefKind::ExternFn
                        | DefKind::Struct
                        | DefKind::Enum
                        | DefKind::Trait
                        | DefKind::Const
                        | DefKind::TypeAlias
                )
                && !cond.is_feature_monotone()
            {
                checker.diagnostics.push(
                    Diagnostic::error(format!(
                        "non-additive feature condition on `{}`: enabling a feature would remove it",
                        def.name
                    ))
                    .with_code("E0219")
                    .with_primary(def.span, format!("`{cond}` negates a feature predicate"))
                    .with_help(
                        "features only add: provide a matching fallback definition with the same signature or guard an inner `when` expression instead",
                    ),
                );
            }
        }
    }

    for imp in &hir.impls {
        if let Some(cond) = &imp.when_cond {
            validate_declared_features(index, cond, imp.span, &mut checker.diagnostics);
        }
    }

    for test in &hir.tests {
        if let Some(cond) = &test.when_cond {
            validate_declared_features(index, cond, test.span, &mut checker.diagnostics);
        }
    }

    let mut group_keys: Vec<DefId> = hir.cond_groups.keys().copied().collect();
    group_keys.sort();
    for key in group_keys {
        let Some(members) = hir.cond_groups.get(&key) else {
            continue;
        };
        check_cond_group(hir, index, members, &mut checker.diagnostics);
    }
}

fn check_cond_group(
    hir: &HirModule,
    index: &TargetGuardIndex,
    members: &[DefId],
    diagnostics: &mut slime_diagnostics::DiagnosticBag,
) {
    let Some(&first_id) = members.first() else {
        return;
    };
    let Some(first_def) = hir.def(first_id) else {
        return;
    };

    // Disjointness across every pair of variants sharing the same name.
    for i in 0..members.len() {
        for j in (i + 1)..members.len() {
            let (Some(a), Some(b)) = (hir.def(members[i]), hir.def(members[j])) else {
                continue;
            };
            let (Some(ca), Some(cb)) = (&a.attrs.when_cond, &b.attrs.when_cond) else {
                continue;
            };
            if !disjoint(ca, cb, &index.conflicts) {
                let witness = first_overlap(ca, cb, &index.conflicts)
                    .unwrap_or_else(|| "overlapping target/feature".to_owned());
                diagnostics.push(
                    Diagnostic::error(format!(
                        "overlapping conditional definitions for `{}` (both match `{witness}`)",
                        first_def.name
                    ))
                    .with_code("E0219")
                    .with_primary(b.span, format!("condition `{cb}` overlaps `{ca}`"))
                    .with_secondary(a.span, "previous conditional definition here")
                    .with_help(
                        "make the `@when(...)` conditions mutually exclusive (or declare `conflicts` in `[features]`)",
                    ),
                );
            }
        }
    }

    // Additive-only monotonicity check for the group's union.
    if let Some(union) = index.group_union.get(&first_id) {
        if !union.is_feature_monotone() {
            diagnostics.push(
                Diagnostic::error(format!(
                    "non-additive feature condition group for `{}`: enabling a feature removes all matching variants",
                    first_def.name
                ))
                .with_code("E0219")
                .with_primary(first_def.span, format!("combined condition `{union}` is not monotone"))
                .with_help("features only add: ensure every feature combination keeps a matching variant"),
            );
        }
    }

    // Signature parity across every sibling in the group.
    for &mid in &members[1..] {
        let Some(other_def) = hir.def(mid) else {
            continue;
        };
        match (first_def.kind, other_def.kind) {
            (DefKind::Fn | DefKind::ExternFn, DefKind::Fn | DefKind::ExternFn) => {
                if let (Some(fa), Some(fb)) = (hir.fns.get(&first_id), hir.fns.get(&mid)) {
                    check_fn_sig_parity(hir, fa, fb, diagnostics);
                }
            }
            (DefKind::Const, DefKind::Const) => {
                if let (Some(ca), Some(cb)) = (hir.consts.get(&first_id), hir.consts.get(&mid)) {
                    let ta = resolve_hir_type(hir, &ca.ty);
                    let tb = resolve_hir_type(hir, &cb.ty);
                    if ta != tb {
                        diagnostics.push(
                            Diagnostic::error(format!(
                                "conditional const `{}` has mismatched types: `{}` vs `{}`",
                                first_def.name,
                                ta.display(hir),
                                tb.display(hir)
                            ))
                            .with_code("E0219")
                            .with_primary(cb.span, format!("declared `{}` here", tb.display(hir)))
                            .with_secondary(ca.span, format!("declared `{}` here", ta.display(hir))),
                        );
                    }
                }
            }
            (DefKind::TypeAlias, DefKind::TypeAlias) => {
                if let (Some(ta), Some(tb)) =
                    (hir.type_aliases.get(&first_id), hir.type_aliases.get(&mid))
                {
                    let ra = ta.target.as_ref().map(|t| resolve_hir_type(hir, t));
                    let rb = tb.target.as_ref().map(|t| resolve_hir_type(hir, t));
                    if ra != rb {
                        diagnostics.push(
                            Diagnostic::error(format!(
                                "conditional type alias `{}` has mismatched target types",
                                first_def.name
                            ))
                            .with_code("E0219")
                            .with_primary(tb.span, "different target type here")
                            .with_secondary(ta.span, "first target type here"),
                        );
                    }
                }
            }
            _ => {}
        }
    }
}

fn check_fn_sig_parity(
    hir: &HirModule,
    a: &HirFn,
    b: &HirFn,
    diagnostics: &mut slime_diagnostics::DiagnosticBag,
) {
    let mut mismatch = None;
    if a.params.len() != b.params.len() {
        mismatch = Some(format!(
            "parameter count {} vs {}",
            a.params.len(),
            b.params.len()
        ));
    } else if a.generics.len() != b.generics.len() {
        mismatch = Some(format!(
            "generic parameter count {} vs {}",
            a.generics.len(),
            b.generics.len()
        ));
    } else {
        for (pa, pb) in a.params.iter().zip(&b.params) {
            if pa.mode != pb.mode {
                mismatch = Some(format!("parameter `{}` passing mode differs", pa.name));
                break;
            }
            let ta = pa.ty.as_ref().map(|t| resolve_hir_type(hir, t));
            let tb = pb.ty.as_ref().map(|t| resolve_hir_type(hir, t));
            if ta != tb {
                let da = ta.map(|t| t.display(hir)).unwrap_or_else(|| "Self".to_owned());
                let db = tb.map(|t| t.display(hir)).unwrap_or_else(|| "Self".to_owned());
                mismatch = Some(format!(
                    "parameter `{}` has type `{da}` vs `{db}`",
                    pa.name
                ));
                break;
            }
        }
        if mismatch.is_none() {
            let ra = a
                .ret
                .as_ref()
                .map(|t| resolve_hir_type(hir, t))
                .unwrap_or(crate::ty::Ty::Unit);
            let rb = b
                .ret
                .as_ref()
                .map(|t| resolve_hir_type(hir, t))
                .unwrap_or(crate::ty::Ty::Unit);
            if ra != rb {
                mismatch = Some(format!(
                    "return type `{}` vs `{}`",
                    ra.display(hir),
                    rb.display(hir)
                ));
            }
        }
        if mismatch.is_none() {
            let na: BTreeSet<&str> = a.needs.iter().map(String::as_str).collect();
            let nb: BTreeSet<&str> = b.needs.iter().map(String::as_str).collect();
            if na != nb {
                mismatch = Some(format!("capability clause `uses` differs ({na:?} vs {nb:?})"));
            }
        }
    }
    if let Some(reason) = mismatch {
        diagnostics.push(
            Diagnostic::error(format!(
                "conditional variants of `{}` must have identical signatures ({reason})",
                a.name
            ))
            .with_code("E0219")
            .with_primary(b.span, "incompatible signature here")
            .with_secondary(a.span, "first variant signature here"),
        );
    }
}

/// Checks that referencing `def_id` at `span` is justified by `checker.active_when_cond`.
pub(crate) fn check_def_guard(checker: &mut Checker<'_>, def_id: DefId, span: Span) {
    let Some(available) = checker.target_guards.available_cond(checker.hir, def_id) else {
        return;
    };
    if let Some(witness) = first_counterexample(
        &checker.active_when_cond,
        available,
        &checker.target_guards.conflicts,
    ) {
        let name = checker
            .hir
            .def(def_id)
            .map(|d| d.name.as_str())
            .unwrap_or("<item>");
        checker.diagnostics.push(
            Diagnostic::error(format!(
                "`{name}` is not available for `{witness}` (requires `{available}`)"
            ))
            .with_code("E0219")
            .with_primary(span, format!("requires `{available}`"))
            .with_help(format!(
                "guard this call with `when {available} {{ ... }}` or `@when({available})`, or add a fallback variant covering `{witness}`"
            )),
        );
    }
}
