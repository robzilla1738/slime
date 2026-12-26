//! Recheck an editor change only when both bodies depend solely on local
//! scalars. The linked module remains the authority for signature resolution.
use crate::TargetKind;
use slime_diagnostics::{Diagnostic, FileId, Span};
use slime_hir::{BuiltinSym, HirFn, HirModule, HirType, HirTypeKind, Resolution};
use slime_syntax::ast::{
    Block, ElseBranch, Expr, ExprKind, ItemKind, Literal, ParamMode, PatternKind, StmtKind,
};
use std::collections::HashSet;

pub(crate) fn check_leaf(
    hir: &HirModule,
    file: FileId,
    old: &str,
    new: &str,
    target: TargetKind,
) -> Option<(Span, Vec<Diagnostic>)> {
    let changed = old.bytes().zip(new.bytes()).position(|(a, b)| a != b)?;
    // Top-level declarations precede the block items lifted from their bodies.
    let definition = hir.defs.iter().find(|def| {
        def.span.file == file
            && def.span.start as usize <= changed
            && changed < def.span.end as usize
    })?;
    let function = hir.fns.get(&definition.id)?;
    let span = function.span;
    let body = function.body.as_ref()?.span;
    let start = span.start as usize;
    let end = span.end as usize;
    let suffix = old.get(end.checked_sub(1)?..)?;
    // Match both delimiters. Requiring the parser to consume the entire
    // slice as one function prevents a comment or extra item escaping it.
    if changed <= body.start as usize
        || body.end != span.end
        || old.as_bytes().get(body.start as usize) != Some(&b'{')
        || !suffix.starts_with('}')
        || !new.ends_with(suffix)
        || new.len() > u32::MAX as usize
        || function.owner.is_some()
        || function.trait_id.is_some()
        || function.attrs != Default::default()
    {
        return None;
    }
    let new_end = new.len().checked_sub(old.len() - end)?;
    let edition = hir
        .source_editions
        .get(&file)
        .copied()
        .unwrap_or(hir.edition);
    let parse = |source: &str| {
        let parsed = slime_syntax::parse_with_edition(file, source, edition);
        let [item] = parsed.module.items.as_slice() else {
            return None;
        };
        let ItemKind::Fn(f) = &item.kind else {
            return None;
        };
        let block = f.body.as_ref()?;
        if !parsed.diagnostics.is_empty()
            || item.span != Span::from_usize(file, 0, source.len())
            || block.span.start != body.start.checked_sub(span.start)?
            || block.span.end != item.span.end
            || !item.attrs.is_empty()
            || f.name.name != function.name
            || f.name.name == "main"
            || !f.generics.is_empty()
            || f.needs.is_some()
            || f.from_clause.is_some()
            || f.where_clause.is_some()
            || f.params.iter().any(|p| {
                !p.attrs.is_empty()
                    || p.is_self
                    || p.mode != ParamMode::Read
                    || p.default.is_some()
                    || p.from_clause.is_some()
                    || p.refinement.is_some()
            })
        {
            return None;
        }
        let mut names = HashSet::new();
        for p in &f.params {
            if !names.insert(p.name.name.as_str()) {
                return None;
            }
        }
        let bindings = closed_body(block, names)?;
        Some((parsed.module, bindings))
    };
    let (_, original) = parse(old.get(start..end)?)?;
    let (module, bindings) = parse(new.get(start..new_end)?)?;
    if original != bindings {
        return None;
    }
    let width = target.pointer_width();
    let isolated = slime_hir::lower_module_for_target(hir.id, &module, width);
    let candidate = isolated.fns.values().next()?;
    if !isolated.diagnostics.is_empty() || !same_scalars(function, candidate) {
        return None;
    }
    let checked = slime_check::check_module_with_options(&isolated, width, edition, None, false);
    let mut diagnostics = checked.diagnostics.into_vec();
    for diagnostic in &mut diagnostics {
        if diagnostic.code?.as_str() != "E0301" || !diagnostic.suggestions.is_empty() {
            return None;
        }
        for label in &mut diagnostic.labels {
            if label.span.file != file || label.span.end as usize > new_end - start {
                return None;
            }
            label.span.start += span.start;
            label.span.end += span.start;
        }
    }
    Some((span, diagnostics))
}

fn same_scalars(old: &HirFn, new: &HirFn) -> bool {
    let scalar = |a: Option<&HirType>, b: Option<&HirType>| {
        let (Some(a), Some(b)) = (a, b) else {
            return false;
        };
        let HirTypeKind::Named {
            res: Resolution::Builtin(kind),
            args,
            ..
        } = &a.kind
        else {
            return false;
        };
        use BuiltinSym::{Bool, Isize, Usize, F32, F64, I16, I32, I64, I8, U16, U32, U64, U8};
        args.is_empty()
            && matches!(
                kind,
                Bool | I8 | I16 | I32 | I64 | Isize | U8 | U16 | U32 | U64 | Usize | F32 | F64
            )
            && matches!(&b.kind, HirTypeKind::Named { res: Resolution::Builtin(other), .. } if kind == other)
            && a.attrs == Default::default()
    };
    scalar(old.ret.as_ref(), new.ret.as_ref())
        && old.params.len() == new.params.len()
        && old
            .params
            .iter()
            .zip(&new.params)
            .all(|(a, b)| scalar(a.ty.as_ref(), b.ty.as_ref()))
}

// Inspect syntax before lowering, which lifts local items out of the block.
// A name can enter scope only once, strictly after its initializer.
fn closed_body<'a>(block: &'a Block, mut names: HashSet<&'a str>) -> Option<Vec<String>> {
    let mut bindings = Vec::with_capacity(block.stmts.len());
    for stmt in &block.stmts {
        let StmtKind::Let {
            is_mut: false,
            pattern,
            ty: None,
            from_clause: None,
            init,
            else_branch: None,
        } = &stmt.kind
        else {
            return None;
        };
        let PatternKind::Ident {
            name,
            is_mut: false,
            subpattern: None,
        } = &pattern.kind
        else {
            return None;
        };
        if !closed(init, &names) || !names.insert(&name.name) {
            return None;
        }
        bindings.push(name.name.clone());
    }
    closed(block.tail.as_ref()?, &names).then_some(bindings)
}

fn closed(expr: &Expr, names: &HashSet<&str>) -> bool {
    let branch =
        |b: &Block| b.stmts.is_empty() && b.tail.as_ref().is_some_and(|e| closed(e, names));
    match &expr.kind {
        ExprKind::Literal(Literal::Int { .. } | Literal::Float { .. } | Literal::Bool(_)) => true,
        ExprKind::Path(path) => path
            .as_ident()
            .is_some_and(|id| names.contains(id.name.as_str())),
        ExprKind::Unary { expr, .. } => closed(expr, names),
        ExprKind::Binary { lhs, rhs, .. } => closed(lhs, names) && closed(rhs, names),
        ExprKind::Block(block) => branch(block),
        ExprKind::If {
            pattern: None,
            cond,
            then_branch,
            else_branch: Some(ElseBranch::Block(other)),
        } => closed(cond, names) && branch(then_branch) && branch(other),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use slime_hir::ModuleId;
    use slime_syntax::Edition;

    const FILE: FileId = FileId(42);
    const SOURCE: &str = "// München\nfn before() -> i32 { 9 }\nfn cost(mass: i32) -> i32 {
        let bins = (mass + 9) / 10
        let priority = if mass >= 40 { 20 } else { 0 }
        let gross = bins * 3 + priority
        gross + 32
    }\nfn after() -> i32 { cost(4) }\n";

    fn lower(src: &str, target: TargetKind) -> HirModule {
        let parsed = slime_syntax::parse_with_edition(FILE, src, Edition::V05);
        assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
        let hir =
            slime_hir::lower_module_for_target(ModuleId(7), &parsed.module, target.pointer_width());
        assert!(hir.diagnostics.is_empty(), "{:?}", hir.diagnostics);
        hir
    }

    #[test]
    fn leaf_diagnostics_match_fresh_check_with_utf8_prefix_and_shifted_tail() {
        for target in [TargetKind::Web, TargetKind::Native] {
            let hir = lower(SOURCE, target);
            for replacement in ["gross + 33", "true", "if mass > 0 { true } else { false }"] {
                let source = SOURCE.replace("gross + 32", replacement);
                let (span, diagnostics) =
                    check_leaf(&hir, FILE, SOURCE, &source, target).expect("closed edit");
                assert_eq!(
                    &SOURCE[span.start as usize..span.end as usize],
                    &SOURCE[SOURCE.find("fn cost").expect("function start")
                        ..SOURCE.find("\nfn after").expect("following declaration")]
                );
                let fresh = lower(&source, target);
                let expected = slime_check::check_module_with_options(
                    &fresh,
                    target.pointer_width(),
                    Edition::V05,
                    None,
                    false,
                );
                assert_eq!(diagnostics, expected.diagnostics.into_vec());
                if replacement == "true" {
                    assert_eq!(
                        diagnostics[0].code.expect("diagnostic code").as_str(),
                        "E0301"
                    );
                    let span = diagnostics[0].primary_span().expect("mismatch");
                    assert_eq!(&source[span.start as usize..span.end as usize], "true");
                }
            }
        }
    }

    #[test]
    fn leaf_falls_back_on_scope_or_lexical_changes() {
        let target = TargetKind::Native;
        let hir = lower(SOURCE, target);
        for new in [
            SOURCE.replace("gross + 32", "before()"),
            SOURCE.replace("gross + 32", "unknown"),
            SOURCE.replace("gross + 32", "let bins = 4\nbins"),
            SOURCE.replace("gross + 32", "let x = 4\nx"),
            SOURCE.replace("gross + 32", "fn hidden() -> i32 { 1 }\n1"),
            SOURCE.replace("gross + 32", "1 }\nfn leak() -> i32 { 2"),
            SOURCE.replace("gross + 32", "1 /*"),
            SOURCE
                .replace("gross + 32", "1\n    //")
                .replace("//\n    }", "// }"),
            SOURCE.replace("cost(mass: i32)", "cost(mass: i64)"),
            SOURCE
                .replace("gross + 32", "gross + 3")
                .replace("cost(4)", "cost(5)"),
        ] {
            assert!(
                check_leaf(&hir, FILE, SOURCE, &new, target).is_none(),
                "{new}"
            );
        }
    }

    #[test]
    fn leaf_falls_back_when_prior_definition_is_not_closed() {
        for source in [
            "fn other() -> i32 { 2 }\nfn f() -> i32 { other() }",
            "fn f<T>(x: T) -> i32 { 2 }",
            "@no_alloc\nfn f() -> i32 { 2 }",
            "fn f(x: i32) -> i32 { let x = 1\nx + 2 }",
            "type Count = i32\nfn f(x: Count) -> i32 { 2 }",
            "fn f() -> i32 { fn inner() -> i32 { 2 }\n2 }",
        ] {
            let target = TargetKind::Native;
            let hir = lower(source, target);
            let new = if source.contains("other() }") {
                source.replace("other() }", "3 }")
            } else {
                source.replace("2 }", "3 }")
            };
            assert!(
                check_leaf(&hir, FILE, source, &new, target).is_none(),
                "{source}"
            );
        }
    }
}
