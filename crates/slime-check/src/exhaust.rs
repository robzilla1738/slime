//! Match exhaustiveness checking for booleans, enums, `Option`, `Result`, and scalars.

use std::collections::HashSet;

use slime_diagnostics::{Diagnostic, DiagnosticBag, Span};
use slime_hir::{BuiltinSym, HirMatchArm, HirModule, HirPattern, HirPatternKind, Resolution};
use slime_syntax::ast::Literal;

use crate::ty::Ty;

/// Checks that `arms` exhaustively cover all reachable values of `scrutinee_ty`.
///
/// Pattern guards (`if cond`) do not contribute to exhaustiveness coverage per spec §3.6.
pub fn check_match_exhaustiveness(
    hir: &HirModule,
    scrutinee_ty: &Ty,
    arms: &[HirMatchArm],
    match_span: Span,
    diagnostics: &mut DiagnosticBag,
) {
    let unguarded: Vec<&HirPattern> = arms
        .iter()
        .filter(|a| a.guard.is_none())
        .map(|a| &a.pattern)
        .collect();

    // Any wildcard or plain binding covers the entire domain.
    if unguarded.iter().any(|p| is_irrefutable(p)) {
        return;
    }

    match scrutinee_ty {
        Ty::Error | Ty::Never | Ty::Infer(_) => {}
        Ty::Bool => {
            let mut saw_true = false;
            let mut saw_false = false;
            for pat in unguarded {
                collect_bool_pats(pat, &mut saw_true, &mut saw_false);
            }
            let mut missing = Vec::new();
            if !saw_true {
                missing.push("true");
            }
            if !saw_false {
                missing.push("false");
            }
            if !missing.is_empty() {
                emit_non_exhaustive(match_span, &missing.join(", "), diagnostics);
            }
        }
        Ty::Option(_) => {
            let mut saw_some = false;
            let mut saw_none = false;
            for pat in unguarded {
                collect_option_pats(pat, &mut saw_some, &mut saw_none);
            }
            let mut missing = Vec::new();
            if !saw_some {
                missing.push("Some(_)");
            }
            if !saw_none {
                missing.push("None");
            }
            if !missing.is_empty() {
                emit_non_exhaustive(match_span, &missing.join(", "), diagnostics);
            }
        }
        Ty::Result(_, _) => {
            let mut saw_ok = false;
            let mut saw_err = false;
            for pat in unguarded {
                collect_result_pats(pat, &mut saw_ok, &mut saw_err);
            }
            let mut missing = Vec::new();
            if !saw_ok {
                missing.push("Ok(_)");
            }
            if !saw_err {
                missing.push("Err(_)");
            }
            if !missing.is_empty() {
                emit_non_exhaustive(match_span, &missing.join(", "), diagnostics);
            }
        }
        Ty::Named(def_id, _) => {
            let Some(enum_def) = hir.enums.get(def_id) else {
                // Struct match without wildcard/binding is exhaustive only if some unguarded
                // struct destructuring arm binds/ignores every field irrefutably.
                let has_irref_struct = unguarded.iter().any(|p| match &p.kind {
                    HirPatternKind::Struct { fields, .. } => fields
                        .iter()
                        .all(|f| f.pattern.as_ref().map_or(true, is_irrefutable)),
                    _ => false,
                });
                if !has_irref_struct {
                    emit_non_exhaustive(match_span, "_", diagnostics);
                }
                return;
            };
            let valid_variants: HashSet<&str> =
                enum_def.variants.iter().map(|v| v.name.as_str()).collect();
            let mut covered: HashSet<String> = HashSet::new();
            for pat in unguarded {
                collect_enum_pats(pat, enum_def.def_id, &valid_variants, &mut covered);
            }
            let missing: Vec<String> = enum_def
                .variants
                .iter()
                .filter(|v| !covered.contains(&v.name))
                .map(|v| format!(".{}", v.name))
                .collect();
            if !missing.is_empty() {
                emit_non_exhaustive(match_span, &missing.join(", "), diagnostics);
            }
        }
        Ty::Tuple(elems) => {
            // Require either irrefutable tuple pattern or wildcard (already checked above).
            let has_irref = unguarded.iter().any(|p| match &p.kind {
                HirPatternKind::Tuple(ps) if ps.len() == elems.len() => {
                    ps.iter().all(is_irrefutable)
                }
                _ => false,
            });
            if !has_irref {
                emit_non_exhaustive(match_span, "_", diagnostics);
            }
        }
        _ => {
            emit_non_exhaustive(match_span, "_", diagnostics);
        }
    }
}

fn is_irrefutable(pat: &HirPattern) -> bool {
    match &pat.kind {
        HirPatternKind::Wildcard | HirPatternKind::Error => true,
        HirPatternKind::Binding { subpattern, .. } => {
            subpattern.as_deref().map_or(true, is_irrefutable)
        }
        HirPatternKind::Or(alts) => alts.iter().any(is_irrefutable),
        HirPatternKind::Tuple(elems) => elems.iter().all(is_irrefutable),
        _ => false,
    }
}

fn enum_payload_is_irrefutable(payload: &slime_hir::HirEnumPatPayload) -> bool {
    match payload {
        slime_hir::HirEnumPatPayload::Unit => true,
        slime_hir::HirEnumPatPayload::Tuple(ps) => ps.iter().all(is_irrefutable),
        slime_hir::HirEnumPatPayload::Struct { fields, .. } => fields
            .iter()
            .all(|f| f.pattern.as_ref().map_or(true, is_irrefutable)),
    }
}

fn collect_bool_pats(pat: &HirPattern, saw_true: &mut bool, saw_false: &mut bool) {
    match &pat.kind {
        HirPatternKind::Literal {
            lit: Literal::Bool(true),
            ..
        } => *saw_true = true,
        HirPatternKind::Literal {
            lit: Literal::Bool(false),
            ..
        } => *saw_false = true,
        HirPatternKind::Or(alts) => {
            for a in alts {
                collect_bool_pats(a, saw_true, saw_false);
            }
        }
        _ => {}
    }
}

fn collect_option_pats(pat: &HirPattern, saw_some: &mut bool, saw_none: &mut bool) {
    match &pat.kind {
        HirPatternKind::Path(Resolution::Builtin(BuiltinSym::None), _) => *saw_none = true,
        HirPatternKind::EnumShorthand { name, payload }
            if name == "None" && matches!(payload, slime_hir::HirEnumPatPayload::Unit) =>
        {
            *saw_none = true
        }
        HirPatternKind::TupleStruct {
            res: Resolution::Builtin(BuiltinSym::Some),
            fields,
            ..
        } if fields.iter().all(is_irrefutable) => *saw_some = true,
        HirPatternKind::EnumShorthand { name, payload }
            if name == "Some" && enum_payload_is_irrefutable(payload) =>
        {
            *saw_some = true
        }
        HirPatternKind::Or(alts) => {
            for a in alts {
                collect_option_pats(a, saw_some, saw_none);
            }
        }
        _ => {}
    }
}

fn collect_result_pats(pat: &HirPattern, saw_ok: &mut bool, saw_err: &mut bool) {
    match &pat.kind {
        HirPatternKind::TupleStruct {
            res: Resolution::Builtin(BuiltinSym::Ok),
            fields,
            ..
        } if fields.iter().all(is_irrefutable) => *saw_ok = true,
        HirPatternKind::TupleStruct {
            res: Resolution::Builtin(BuiltinSym::Err),
            fields,
            ..
        } if fields.iter().all(is_irrefutable) => *saw_err = true,
        HirPatternKind::EnumShorthand { name, payload }
            if name == "Ok" && enum_payload_is_irrefutable(payload) =>
        {
            *saw_ok = true
        }
        HirPatternKind::EnumShorthand { name, payload }
            if name == "Err" && enum_payload_is_irrefutable(payload) =>
        {
            *saw_err = true
        }
        HirPatternKind::Or(alts) => {
            for a in alts {
                collect_result_pats(a, saw_ok, saw_err);
            }
        }
        _ => {}
    }
}

fn collect_enum_pats(
    pat: &HirPattern,
    expected_enum_id: slime_hir::DefId,
    valid_variants: &HashSet<&str>,
    covered: &mut HashSet<String>,
) {
    match &pat.kind {
        HirPatternKind::EnumShorthand { name, payload } => {
            if valid_variants.contains(name.as_str()) && enum_payload_is_irrefutable(payload) {
                covered.insert(name.clone());
            }
        }
        HirPatternKind::Path(res, segs) => {
            let matches_enum = matches!(res, Resolution::Variant(eid, _) if *eid == expected_enum_id);
            if matches_enum {
                if let Some(last) = segs.last() {
                    if valid_variants.contains(last.as_str()) {
                        covered.insert(last.clone());
                    }
                }
            }
        }
        HirPatternKind::TupleStruct {
            res,
            segments,
            fields,
        } => {
            let matches_enum = matches!(res, Resolution::Variant(eid, _) if *eid == expected_enum_id);
            if matches_enum {
                if let Some(last) = segments.last() {
                    if valid_variants.contains(last.as_str()) && fields.iter().all(is_irrefutable) {
                        covered.insert(last.clone());
                    }
                }
            }
        }
        HirPatternKind::Struct {
            res,
            segments,
            fields,
            ..
        } => {
            let matches_enum = matches!(res, Resolution::Variant(eid, _) if *eid == expected_enum_id);
            if matches_enum {
                if let Some(last) = segments.last() {
                    if valid_variants.contains(last.as_str())
                        && fields
                            .iter()
                            .all(|f| f.pattern.as_ref().map_or(true, is_irrefutable))
                    {
                        covered.insert(last.clone());
                    }
                }
            }
        }
        HirPatternKind::Or(alts) => {
            for a in alts {
                collect_enum_pats(a, expected_enum_id, valid_variants, covered);
            }
        }
        _ => {}
    }
}

fn emit_non_exhaustive(span: Span, missing: &str, diagnostics: &mut DiagnosticBag) {
    diagnostics.push(
        Diagnostic::error(format!("non-exhaustive `match`: missing pattern(s) {missing}"))
            .with_code("E0312")
            .with_primary(span, format!("uncovered case(s): {missing}"))
            .with_help("add the missing arms or a wildcard `_ => ...` arm"),
    );
}
