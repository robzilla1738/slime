//! Static verification of typed `@when(...)` and `when <cond> { ... }` guards.
//!
//! Enforces:
//! - declared package feature validation per owning package manifest (`E0218`)
//! - disjointness, visibility parity, generic bound parity, and signature parity
//!   across conditional sibling groups (`E0219`)
//! - additive-only feature monotonicity across modules, items, impls, mods, and tests (`E0219`)
//! - caller-guard implication / target coverage on references and type annotations (`E0219`)

use std::collections::{BTreeSet, HashMap};

use slime_diagnostics::{Diagnostic, FileId, Span};
use slime_hir::{
    DefId, DefKind, HirFn, HirGenericParam, HirModule, HirType, HirTypeKind, HirVariantKind,
    Resolution,
};
use slime_syntax::targets::{
    disjoint_with_enables, first_counterexample_with_enables, first_overlap_with_enables,
    is_semantically_monotone_with_enables, TargetCond,
};

use crate::checker::{resolve_hir_type, Checker};

/// Per-file declared feature set, conflict pairs, and transitive enablement edges.
type FileFeatureRules = (
    Option<BTreeSet<String>>,
    Vec<(String, String)>,
    Vec<(String, String)>,
);

/// Precomputed group and per-file manifest lookup table built once per checked module.
#[derive(Clone, Debug, Default)]
pub(crate) struct TargetGuardIndex {
    pub(crate) conflicts: Vec<(String, String)>,
    pub(crate) enables: Vec<(String, String)>,
    pub(crate) declared_features: Option<BTreeSet<String>>,
    pub(crate) file_rules: HashMap<FileId, FileFeatureRules>,
    /// Maps every conditional sibling `DefId` to its group's union condition.
    pub(crate) group_union: HashMap<DefId, TargetCond>,
    /// Members belonging to any conditional sibling group.
    pub(crate) in_group: BTreeSet<DefId>,
}

impl TargetGuardIndex {
    pub(crate) fn build(hir: &HirModule) -> Self {
        let (conflicts, enables, declared_features) = match &hir.target_context {
            Some(ctx) => (
                ctx.feature_conflicts.clone(),
                ctx.feature_enables.clone(),
                ctx.declared_features.clone(),
            ),
            None => (Vec::new(), Vec::new(), None),
        };
        let file_rules: HashMap<FileId, FileFeatureRules> = hir
            .file_target_contexts
            .iter()
            .map(|(&fid, ctx)| {
                (
                    fid,
                    (
                        ctx.declared_features.clone(),
                        ctx.feature_conflicts.clone(),
                        ctx.feature_enables.clone(),
                    ),
                )
            })
            .collect();
        if hir.cond_groups.is_empty() {
            return Self {
                conflicts,
                enables,
                declared_features,
                file_rules,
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
            enables,
            declared_features,
            file_rules,
            group_union,
            in_group,
        }
    }

    pub(crate) fn declared_for_file(&self, file: FileId) -> Option<&BTreeSet<String>> {
        match self.file_rules.get(&file) {
            Some((declared, _, _)) => declared.as_ref(),
            None => self.declared_features.as_ref(),
        }
    }

    pub(crate) fn conflicts_for_file(&self, file: FileId) -> &[(String, String)] {
        match self.file_rules.get(&file) {
            Some((_, conflicts, _)) => conflicts.as_slice(),
            None => self.conflicts.as_slice(),
        }
    }

    pub(crate) fn enables_for_file(&self, file: FileId) -> &[(String, String)] {
        match self.file_rules.get(&file) {
            Some((_, _, enables)) => enables.as_slice(),
            None => self.enables.as_slice(),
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
/// of the package owning `span.file`.
pub(crate) fn validate_declared_features(
    index: &TargetGuardIndex,
    cond: &TargetCond,
    span: Span,
    diagnostics: &mut slime_diagnostics::DiagnosticBag,
) {
    let Some(declared) = index.declared_for_file(span.file) else {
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

fn push_non_additive_error(
    diagnostics: &mut slime_diagnostics::DiagnosticBag,
    kind_label: &str,
    name: &str,
    cond: &TargetCond,
    span: Span,
) {
    diagnostics.push(
        Diagnostic::error(format!(
            "non-additive feature condition on {kind_label} `{name}`: enabling a feature would remove it"
        ))
        .with_code("E0219")
        .with_primary(span, format!("`{cond}` negates a feature predicate"))
        .with_help(
            "features only add: provide a matching fallback definition with the same signature or guard an inner `when` expression instead",
        ),
    );
}

/// Validates module-level `@!when(...)`, item/impl/mod/test `@when(...)` attributes,
/// sibling disjointness, signature/visibility/bounds parity, additive monotonicity,
/// and type-annotation guards.
pub(crate) fn check_module_targets(checker: &mut Checker<'_>) {
    let hir = checker.hir;
    let index = &checker.target_guards;

    if let Some(cond) = &hir.attrs.when_cond {
        let mod_when_span = hir.attrs.when_span.unwrap_or(Span::DUMMY);
        validate_declared_features(index, cond, mod_when_span, &mut checker.diagnostics);
        if !cond.is_feature_monotone() {
            push_non_additive_error(
                &mut checker.diagnostics,
                "module",
                "<module>",
                cond,
                mod_when_span,
            );
        }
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
                        | DefKind::Mod
                )
                && !cond.is_feature_monotone()
            {
                let label = match def.kind {
                    DefKind::Mod => "module",
                    _ => "item",
                };
                push_non_additive_error(
                    &mut checker.diagnostics,
                    label,
                    &def.name,
                    cond,
                    def.span,
                );
            }
        }
    }

    for imp in &hir.impls {
        if let Some(cond) = &imp.when_cond {
            validate_declared_features(index, cond, imp.span, &mut checker.diagnostics);
            let ungrouped_impl = imp.methods.is_empty()
                || imp.trait_id.is_some()
                || imp.methods.iter().any(|m| !index.in_group.contains(m));
            if ungrouped_impl && !cond.is_feature_monotone() {
                push_non_additive_error(
                    &mut checker.diagnostics,
                    "impl",
                    "<impl>",
                    cond,
                    imp.span,
                );
            }
        }
    }

    for test in &hir.tests {
        if let Some(cond) = &test.when_cond {
            validate_declared_features(index, cond, test.span, &mut checker.diagnostics);
            if !cond.is_feature_monotone() {
                push_non_additive_error(
                    &mut checker.diagnostics,
                    "test",
                    &test.name,
                    cond,
                    test.span,
                );
            }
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

    // Check top-level type annotations so unconditional structs, enums, aliases,
    // consts, and function/extern signatures cannot reference conditional types.
    let mut struct_ids: Vec<DefId> = hir.structs.keys().copied().collect();
    struct_ids.sort();
    for sid in struct_ids {
        let Some(s) = hir.structs.get(&sid) else { continue };
        let prev = set_def_when(checker, sid);
        for f in &s.fields {
            check_hir_type_guards(checker, &f.ty);
        }
        checker.active_when_cond = prev;
    }
    let mut enum_ids: Vec<DefId> = hir.enums.keys().copied().collect();
    enum_ids.sort();
    for eid in enum_ids {
        let Some(e) = hir.enums.get(&eid) else { continue };
        let prev = set_def_when(checker, eid);
        for v in &e.variants {
            match &v.kind {
                HirVariantKind::Tuple(ts) => {
                    for t in ts {
                        check_hir_type_guards(checker, t);
                    }
                }
                HirVariantKind::Struct(fs) => {
                    for f in fs {
                        check_hir_type_guards(checker, &f.ty);
                    }
                }
                HirVariantKind::Unit => {}
            }
        }
        checker.active_when_cond = prev;
    }
    let mut alias_ids: Vec<DefId> = hir.type_aliases.keys().copied().collect();
    alias_ids.sort();
    for aid in alias_ids {
        let Some(ta) = hir.type_aliases.get(&aid) else { continue };
        if let Some(target) = &ta.target {
            let prev = set_def_when(checker, aid);
            check_hir_type_guards(checker, target);
            checker.active_when_cond = prev;
        }
    }
    let mut const_ids: Vec<DefId> = hir.consts.keys().copied().collect();
    const_ids.sort();
    for cid in const_ids {
        let Some(c) = hir.consts.get(&cid) else { continue };
        let prev = set_def_when(checker, cid);
        check_hir_type_guards(checker, &c.ty);
        checker.active_when_cond = prev;
    }
    let mut fn_ids: Vec<DefId> = hir.fns.keys().copied().collect();
    fn_ids.sort();
    for fid in fn_ids {
        let Some(f) = hir.fns.get(&fid) else { continue };
        let prev = set_def_when(checker, fid);
        for p in &f.params {
            if let Some(ty) = &p.ty {
                check_hir_type_guards(checker, ty);
            }
        }
        if let Some(ret) = &f.ret {
            check_hir_type_guards(checker, ret);
        }
        checker.active_when_cond = prev;
    }
}

fn set_def_when(checker: &mut Checker<'_>, def_id: DefId) -> TargetCond {
    let next = checker
        .hir
        .def(def_id)
        .and_then(|d| d.attrs.when_cond.clone())
        .unwrap_or(TargetCond::Bool(true));
    std::mem::replace(&mut checker.active_when_cond, next)
}

/// Recursively verifies that every nominal type referenced inside `ty` is available
/// under `checker.active_when_cond`.
pub(crate) fn check_hir_type_guards(checker: &mut Checker<'_>, ty: &HirType) {
    match &ty.kind {
        HirTypeKind::Named { res, args, .. } => {
            if let Resolution::Def(def_id) = res {
                check_def_guard(checker, *def_id, ty.span);
            }
            for arg in args {
                check_hir_type_guards(checker, arg);
            }
        }
        HirTypeKind::Tuple(elems) => {
            for elem in elems {
                check_hir_type_guards(checker, elem);
            }
        }
        HirTypeKind::Array { elem, .. } | HirTypeKind::Slice(elem) => {
            check_hir_type_guards(checker, elem);
        }
        HirTypeKind::Fn { params, ret, .. } => {
            for (_, pty) in params {
                check_hir_type_guards(checker, pty);
            }
            check_hir_type_guards(checker, ret);
        }
        HirTypeKind::Infer | HirTypeKind::Error => {}
    }
}

fn generics_mismatch(a: &[HirGenericParam], b: &[HirGenericParam]) -> Option<String> {
    if a.len() != b.len() {
        return Some(format!("generic parameter count {} vs {}", a.len(), b.len()));
    }
    for (i, (ga, gb)) in a.iter().zip(b).enumerate() {
        if ga.is_const != gb.is_const {
            return Some(format!("generic parameter #{i} const/type kind differs"));
        }
        if ga.bounds != gb.bounds || ga.bound_ids != gb.bound_ids {
            return Some(format!(
                "generic parameter `{}` bounds differ ({:?} vs {:?})",
                ga.name, ga.bounds, gb.bounds
            ));
        }
        if ga.fn_bounds.len() != gb.fn_bounds.len()
            || ga
                .fn_bounds
                .iter()
                .zip(&gb.fn_bounds)
                .any(|((na, _), (nb, _))| na != nb)
        {
            return Some(format!(
                "generic parameter `{}` closure trait bounds differ",
                ga.name
            ));
        }
    }
    None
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
    let conflicts = index.conflicts_for_file(first_def.span.file);
    let enables = index.enables_for_file(first_def.span.file);

    // Disjointness across every pair of variants sharing the same name.
    for i in 0..members.len() {
        for j in (i + 1)..members.len() {
            let (Some(a), Some(b)) = (hir.def(members[i]), hir.def(members[j])) else {
                continue;
            };
            let (Some(ca), Some(cb)) = (&a.attrs.when_cond, &b.attrs.when_cond) else {
                continue;
            };
            if !disjoint_with_enables(ca, cb, conflicts, enables) {
                let witness = first_overlap_with_enables(ca, cb, conflicts, enables)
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
        if !is_semantically_monotone_with_enables(union, conflicts, enables) {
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

    // Visibility, generic bounds, and signature parity across every sibling.
    for &mid in &members[1..] {
        let Some(other_def) = hir.def(mid) else {
            continue;
        };
        if first_def.vis.is_pub() != other_def.vis.is_pub() {
            diagnostics.push(
                Diagnostic::error(format!(
                    "conditional variants of `{}` must have identical visibility",
                    first_def.name
                ))
                .with_code("E0219")
                .with_primary(other_def.span, "mismatched visibility here")
                .with_secondary(first_def.span, "first variant visibility here"),
            );
            continue;
        }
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
                    if let Some(reason) = generics_mismatch(&ta.generics, &tb.generics) {
                        diagnostics.push(
                            Diagnostic::error(format!(
                                "conditional type alias `{}` must have identical generics ({reason})",
                                first_def.name
                            ))
                            .with_code("E0219")
                            .with_primary(tb.span, "incompatible generic signature here")
                            .with_secondary(ta.span, "first generic signature here"),
                        );
                        continue;
                    }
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
    } else if let Some(reason) = generics_mismatch(&a.generics, &b.generics) {
        mismatch = Some(reason);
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
    let owner_file = checker
        .hir
        .def(def_id)
        .map(|d| d.span.file)
        .unwrap_or(span.file);
    let conflicts = checker.target_guards.conflicts_for_file(owner_file);
    let enables = checker.target_guards.enables_for_file(owner_file);
    if let Some(witness) =
        first_counterexample_with_enables(&checker.active_when_cond, available, conflicts, enables)
    {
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
