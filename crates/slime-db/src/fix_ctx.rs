//! Harvests lightweight semantic context for `slime-diagnostics` fix synthesis.
//!
//! Only executed when a file actually has at least one diagnostic, so clean
//! incremental edits pay zero allocation and zero traversal cost.

use slime_diagnostics::{FixContext, SourceMap, Span};
use slime_hir::{HirModule, HirStmtKind};
use slime_syntax::ast::{self, ItemKind};

use crate::index::FileIndex;

/// Builds a [`FixContext`] from a file's HIR, semantic index, optional AST, and source.
pub(crate) fn build_fix_context(
    hir: &HirModule,
    index: &FileIndex,
    syntax: Option<&ast::Module>,
    sources: &SourceMap,
) -> FixContext {
    let mut ctx = FixContext::default();

    for info in &hir.defs {
        if !info.name.is_empty() && !hir.is_std_def(info.id) {
            ctx.symbols.insert(info.name.clone());
        }
    }
    for cap in hir.capabilities.keys() {
        ctx.capabilities.insert(cap.clone());
    }
    for (name, fields) in &index.struct_fields {
        ctx.struct_fields.insert(
            name.clone(),
            fields.iter().map(|(fname, _)| fname.clone()).collect(),
        );
        for (fname, fty) in fields {
            ctx.field_types
                .insert((name.clone(), fname.clone()), fty.clone());
        }
    }
    for e in hir.enums.values() {
        if hir.is_std_def(e.def_id) {
            continue;
        }
        ctx.enum_variants.insert(
            e.name.clone(),
            e.variants.iter().map(|v| v.name.clone()).collect(),
        );
    }
    for (ty, methods) in &index.type_methods {
        ctx.type_methods.insert(
            ty.clone(),
            methods.iter().map(|(mname, _)| mname.clone()).collect(),
        );
    }

    for s in hir.structs.values() {
        if hir.is_std_def(s.def_id) {
            continue;
        }
        if s.attrs.is_copy {
            if let Some(sp) = find_copy_attr_in_ast(syntax, &s.name, sources, s.span) {
                ctx.copy_attr_spans.insert(s.name.clone(), sp);
            }
        }
    }
    for e in hir.enums.values() {
        if hir.is_std_def(e.def_id) {
            continue;
        }
        if e.attrs.is_copy {
            if let Some(sp) = find_copy_attr_in_ast(syntax, &e.name, sources, e.span) {
                ctx.copy_attr_spans.insert(e.name.clone(), sp);
            }
        }
    }

    for f in hir.fns.values() {
        if hir.is_std_def(f.def_id) {
            continue;
        }
        ctx.fn_spans.push((f.name.clone(), f.span));
        if let Some(ret) = &f.ret {
            ctx.fn_return_types
                .insert(f.name.clone(), format_hir_type_hint(ret));
        }
        if let Some(file) = sources.get(f.span.file) {
            let src = file.source();
            let start = file.clamp_offset(f.span.start);
            let end = file.clamp_offset(f.span.end).max(start);
            if let Some((uses_close, lbrace)) = find_fn_header_spans(src, f.span.file, start, end) {
                ctx.fn_uses_spans
                    .insert(f.name.clone(), (uses_close, lbrace));
            }
        }
        for p in &f.params {
            ctx.binding_spans
                .push((p.name.clone(), p.span, f.span, true));
        }
        if let Some(body) = &f.body {
            collect_let_bindings(&body.stmts, hir, f.span, &mut ctx);
        }
    }
    for t in &hir.tests {
        ctx.fn_spans.push((t.name.clone(), t.span));
        collect_let_bindings(&t.body.stmts, hir, t.span, &mut ctx);
    }

    ctx
}

fn collect_let_bindings(
    stmts: &[slime_hir::HirStmt],
    hir: &HirModule,
    fn_span: Span,
    ctx: &mut FixContext,
) {
    for stmt in stmts {
        match &stmt.kind {
            HirStmtKind::Let { pattern, .. } => {
                if let slime_hir::HirPatternKind::Binding { local, .. } = &pattern.kind {
                    if let Some(info) = hir.local(*local) {
                        ctx.binding_spans
                            .push((info.name.clone(), info.span, fn_span, false));
                    }
                }
            }
            HirStmtKind::Expr { expr: e, .. } => {
                if let slime_hir::HirExprKind::Block(b) = &e.kind {
                    collect_let_bindings(&b.stmts, hir, fn_span, ctx);
                }
            }
            _ => {}
        }
    }
}

fn find_copy_attr_in_ast(
    syntax: Option<&ast::Module>,
    item_name: &str,
    sources: &SourceMap,
    fallback_span: Span,
) -> Option<Span> {
    if let Some(module) = syntax {
        for item in &module.items {
            let matches = match &item.kind {
                ItemKind::Struct(s) => s.name.name == item_name,
                ItemKind::Enum(e) => e.name.name == item_name,
                _ => false,
            };
            if matches {
                if let Some(attr) = item.attrs.iter().find(|a| a.name.name == "copy") {
                    return Some(attr.span);
                }
            }
        }
    }
    let file = sources.get(fallback_span.file)?;
    let slice = file.slice(fallback_span);
    let rel = slice.find("@copy")?;
    let start = fallback_span.start + rel as u32;
    Some(Span::new(fallback_span.file, start, start + 5))
}

fn find_fn_header_spans(
    src: &str,
    file: slime_diagnostics::FileId,
    start: usize,
    end: usize,
) -> Option<(Option<Span>, Span)> {
    let slice = src.get(start..end)?;
    let mut depth = 0usize;
    let mut i = 0usize;
    let bytes = slice.as_bytes();
    while i < bytes.len() {
        match bytes[i] {
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth = depth.saturating_sub(1),
            b'{' if depth == 0 => {
                let before = &slice[..i];
                if let Some(uses_rel) = before.rfind("uses") {
                    let after_uses = &slice[uses_rel + 4..];
                    if after_uses.trim_start().starts_with('{') {
                        let open_rel = uses_rel + 4 + after_uses.find('{')?;
                        let close_rel = open_rel + slice[open_rel..].find('}')?;
                        let body_rel = close_rel + 1 + slice[close_rel + 1..].find('{')?;
                        let close_pos = (start + close_rel) as u32;
                        let body_pos = (start + body_rel) as u32;
                        return Some((
                            Some(Span::new(file, close_pos, close_pos + 1)),
                            Span::new(file, body_pos, body_pos + 1),
                        ));
                    }
                }
                let body_pos = (start + i) as u32;
                return Some((None, Span::new(file, body_pos, body_pos + 1)));
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn format_hir_type_hint(ty: &slime_hir::HirType) -> String {
    match &ty.kind {
        slime_hir::HirTypeKind::Named { name, args, .. } if args.is_empty() => name.clone(),
        slime_hir::HirTypeKind::Named { name, args, .. } => {
            let inner = args
                .iter()
                .map(format_hir_type_hint)
                .collect::<Vec<_>>()
                .join(", ");
            format!("{name}<{inner}>")
        }
        _ => "_".to_owned(),
    }
}
