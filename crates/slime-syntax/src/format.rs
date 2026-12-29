//! Canonical AST pretty-printer / formatter for Slime v0.1.
//!
//! Guarantees precedence-preserving, idempotent output such that
//! `parse(format_module(&parse(src).module))` yields an equivalent AST
//! (ignoring byte spans).

use std::fmt::Write as _;

use crate::ast::{
    ArgMode, AttrArg, Attribute, Block, CallArg, CapabilityItem, ClosureParam,
    ConstItem, ElseBranch, EnumItem, EnumPatPayload, EnumVariant, EnumVariantKind, Expr, ExprKind,
    ExternItem, FnItem, ForBinder, FormatPart, FromClause, GenericArg, GenericParam, ImplItem, Item, ItemKind, Literal,
    MatchArm, ModItem, Module, NeedsClause, Param, ParamMode, Path, Pattern, PatternKind, ReflectKind, Stmt,
    StmtKind, StructBody, StructField, StructItem, StructPatField, TestItem, TraitItem, TupleField,
    TypeAliasItem, TypeExpr, TypeKind, UnaryOp, UseItem, UseSuffix, UseTree, Visibility,
    WhereClause, WherePredicate,
};
use crate::token::{Token, TokenKind, Trivia, TriviaKind};
use crate::{lex, parse_with_edition, Edition};
use slime_diagnostics::{Diagnostic, FileId, Span};

/// Formats a parsed [`Module`] into canonical Slime source text.
pub fn format_module(module: &Module) -> String {
    let mut f = Formatter::new(module.edition);
    f.fmt_module(module);
    f.out
}

/// Parses and formats Slime source text, returning errors if parsing failed.
pub fn format_source(source: &str) -> Result<String, Vec<Diagnostic>> {
    format_source_with_edition(source, Edition::default())
}

/// Format with the same grammar as the source package.
pub fn format_source_with_edition(source: &str, edition: Edition) -> Result<String, Vec<Diagnostic>> {
    let parsed = parse_with_edition(FileId(0), source, edition);
    if parsed.diagnostics.has_errors() {
        return Err(parsed.diagnostics.into_vec());
    }
    let mut f = Formatter::new(edition);
    f.comment_offsets = parsed.tokens.iter()
        .flat_map(|t| &t.leading_trivia)
        .filter(|t| ordinary_comment(t))
        .map(|t| t.span.start)
        .collect();
    f.fmt_module(&parsed.module);
    if f.comment_offsets.is_empty() {
        return Ok(f.out);
    }
    // Doc comments are already part of the AST. Ordinary comments live only
    // on the lexer tokens. Never discard them if a spelling cannot be aligned.
    Ok(restore_comments(source, &parsed.tokens, &f.out).unwrap_or_else(|| source.to_owned()))
}

fn ordinary_comment(t: &Trivia) -> bool {
    matches!(t.kind, TriviaKind::LineComment | TriviaKind::BlockComment)
}

fn restore_comments(source: &str, tokens: &[Token], formatted: &str) -> Option<String> {
    // Commas, semicolons and redundant grouping may change during printing.
    // Match the remaining tokens in order, retaining trailing vs leading comments.
    let optional = |k: &TokenKind| matches!(k,
        TokenKind::Comma | TokenKind::Semi | TokenKind::LParen | TokenKind::RParen);
    let printed = lex(FileId(0), formatted).tokens;
    let mut result = String::with_capacity(formatted.len());
    let (mut cursor, mut next, mut last_end) = (0, 0, 0);
    for token in tokens {
        let kind = &token.kind;
        if !optional(kind) {
            while optional(&printed.get(next)?.kind) {
                next += 1;
            }
            if std::mem::discriminant(&printed.get(next)?.kind) != std::mem::discriminant(kind) {
                return None;
            }
        }
        let anchor = printed.get(next)?;
        let to = anchor.span.start as usize;
        let from = next.checked_sub(1).map_or(0, |i| printed[i].span.end as usize);
        let same_printed_line = from <= to
            && formatted
                .get(from..to)
                .is_some_and(|gap| !gap.contains('\n'));
        let printed_line_start = formatted[..to].rfind('\n').map_or(0, |i| i + 1);
        let printed_indent_len = formatted[printed_line_start..]
            .bytes()
            .take_while(|b| matches!(b, b' ' | b'\t'))
            .count();
        let printed_indent = &formatted[printed_line_start..printed_line_start + printed_indent_len];
        let at_open_brace = from == to
            && formatted
                .get(..from)
                .is_some_and(|prefix| prefix.ends_with('{'));
        let comments: Vec<&Trivia> = token
            .leading_trivia
            .iter()
            .filter(|t| ordinary_comment(t))
            .collect();
        if same_printed_line && !at_open_brace {
            // Hoist all line comments before any inline block comments from the
            // same token. Otherwise a preceding block comment advances the
            // cursor past the printed line start and aborts restoration.
            for comment in &comments {
                if comment.kind != TriviaKind::LineComment {
                    continue;
                }
                if printed_line_start < cursor {
                    return None;
                }
                result.push_str(formatted.get(cursor..printed_line_start)?);
                result.push_str(printed_indent);
                result.push_str(&comment.text);
                result.push('\n');
                cursor = printed_line_start;
            }
        }
        for comment in comments {
            if comment.kind == TriviaKind::LineComment && same_printed_line && !at_open_brace {
                continue;
            }
            let indent = formatted[..to]
                .rsplit('\n')
                .next()?
                .chars()
                .take_while(|c| *c == ' ')
                .count();
            let trailing = last_end > 0
                && !source[last_end..comment.span.start as usize].contains('\n');
            let block = comment.kind == TriviaKind::BlockComment;
            let inline = block
                && !source[comment.span.end as usize..token.span.start as usize].contains('\n');

            if block && same_printed_line {
                if trailing {
                    // Keep a trailing block comment inline without introducing
                    // a newline or a split continuation.
                    if from < cursor {
                        return None;
                    }
                    result.push_str(formatted.get(cursor..from)?);
                    result.push(' ');
                    result.push_str(&comment.text);
                    cursor = from;
                } else {
                    // A block comment that was on its own source line can sit
                    // inline before the joined token on the same printed line.
                    if to < cursor {
                        return None;
                    }
                    result.push_str(formatted.get(cursor..to)?);
                    if !result.is_empty()
                        && !result.ends_with([' ', '\n', '\t'])
                    {
                        result.push(' ');
                    }
                    result.push_str(&comment.text);
                    result.push(' ');
                    cursor = to;
                }
                last_end = comment.span.end as usize;
                continue;
            }

            let at = if trailing { from } else { to };
            result.push_str(formatted.get(cursor..at)?);
            cursor = at;
            if trailing {
                result.push(' ');
            } else if from == to && result.ends_with('{') {
                // An empty block prints as {}. Leave room for its only comment.
                result.push('\n');
                result.push_str(&" ".repeat(indent + 4));
            }
            result.push_str(&comment.text);
            if inline {
                if !trailing || from == to {
                    result.push(' ');
                }
            } else if !trailing || !formatted[from..to].contains('\n') {
                result.push('\n');
                if to < formatted.len() {
                    result.push_str(&" ".repeat(indent));
                }
            }
            last_end = comment.span.end as usize;
        }
        if !optional(kind) || kind == &anchor.kind {
            next += 1;
        }
        last_end = token.span.end as usize;
    }
    result.push_str(&formatted[cursor..]);
    Some(result)
}

struct Formatter {
    edition: Edition,
    out: String,
    indent: usize,
    comment_offsets: Vec<u32>,
}

impl Formatter {
    fn new(edition: Edition) -> Self {
        Self {
            edition,
            out: String::new(),
            indent: 0,
            comment_offsets: Vec::new(),
        }
    }

    fn write_indent(&mut self) {
        for _ in 0..self.indent {
            self.out.push_str("    ");
        }
    }

    fn fmt_module(&mut self, module: &Module) {
        for doc in &module.inner_docs {
            let _ = writeln!(self.out, "//! {doc}");
        }
        if !module.inner_docs.is_empty() && (!module.attrs.is_empty() || !module.items.is_empty()) {
            self.out.push('\n');
        }
        for attr in &module.attrs {
            self.fmt_attr(attr, true);
            self.out.push('\n');
        }
        if !module.attrs.is_empty() && !module.items.is_empty() {
            self.out.push('\n');
        }
        for (i, item) in module.items.iter().enumerate() {
            if i > 0 {
                self.out.push('\n');
            }
            self.fmt_item(item);
        }
        if !self.out.is_empty() && !self.out.ends_with('\n') {
            self.out.push('\n');
        }
    }

    fn fmt_attr(&mut self, attr: &Attribute, is_module: bool) {
        self.out.push_str(if is_module { "@!" } else { "@" });
        self.out.push_str(&attr.name.name);
        if attr.has_parens || !attr.args.is_empty() {
            self.out.push('(');
            for (i, arg) in attr.args.iter().enumerate() {
                if i > 0 {
                    self.out.push_str(", ");
                }
                self.fmt_attr_arg(arg);
            }
            self.out.push(')');
        }
    }

    fn fmt_attr_arg(&mut self, arg: &AttrArg) {
        if let (Some(name), Some(op)) = (&arg.name, arg.op) {
            let _ = write!(self.out, "{} {} ", name.name, op.as_str());
        }
        self.fmt_expr(&arg.value, ExprCtx::Normal);
    }

    fn fmt_docs(&mut self, docs: &[String]) {
        for doc in docs {
            self.write_indent();
            if doc.is_empty() {
                self.out.push_str("///\n");
            } else {
                let _ = writeln!(self.out, "/// {doc}");
            }
        }
    }

    fn fmt_vis(&mut self, vis: Visibility) {
        if vis.is_pub() {
            self.out.push_str("pub ");
        }
    }

    fn fmt_item(&mut self, item: &Item) {
        self.fmt_docs(&item.docs);
        for attr in &item.attrs {
            self.write_indent();
            self.fmt_attr(attr, false);
            self.out.push('\n');
        }
        self.write_indent();
        self.fmt_vis(item.vis);
        match &item.kind {
            ItemKind::Mod(m) => self.fmt_mod(m),
            ItemKind::Use(u) => self.fmt_use(u, item.span),
            ItemKind::Fn(f) => self.fmt_fn(f),
            ItemKind::Struct(s) => self.fmt_struct(s),
            ItemKind::Enum(e) => self.fmt_enum(e),
            ItemKind::Trait(t) => self.fmt_trait(t),
            ItemKind::Impl(i) => self.fmt_impl(i),
            ItemKind::Capability(c) => self.fmt_capability(c),
            ItemKind::TypeAlias(t) => self.fmt_type_alias(t),
            ItemKind::Const(c) => self.fmt_const(c),
            ItemKind::Extern(e) => self.fmt_extern(e),
            ItemKind::Test(t) => self.fmt_test(t),
            ItemKind::Error(_) => self.out.push_str("/* syntax error */\n"),
        }
    }

    fn fmt_mod(&mut self, m: &ModItem) {
        let _ = write!(self.out, "mod {}", m.name.name);
        if let Some(body) = &m.body {
            self.out.push_str(" {\n");
            self.indent += 1;
            for (i, item) in body.iter().enumerate() {
                if i > 0 {
                    self.out.push('\n');
                }
                self.fmt_item(item);
            }
            self.indent -= 1;
            self.write_indent();
            self.out.push_str("}\n");
        } else {
            self.out.push('\n');
        }
    }

    fn fmt_use(&mut self, u: &UseItem, span: Span) {
        self.out.push_str("use ");
        self.fmt_path(&u.path);
        if let Some(suffix) = &u.suffix {
            self.out.push('.');
            self.fmt_use_suffix(suffix, span);
        } else if let Some(alias) = &u.alias {
            self.out.push_str(" as ");
            self.out.push_str(&alias.name);
        }
        self.out.push('\n');
    }

    fn fmt_use_suffix(&mut self, suffix: &UseSuffix, span: Span) {
        match suffix {
            UseSuffix::Glob(_) => self.out.push('*'),
            UseSuffix::Group(trees) => {
                self.fmt_braced_list(trees.len(), false, span, |f, i| f.fmt_use_tree(&trees[i]));
            }
        }
    }

    // Render each element once, including nested lists. Keep its final
    // indentation if any element spans lines or the compact form is too wide.
    fn fmt_braced_list(&mut self, count: usize, padded: bool, span: Span, mut item: impl FnMut(&mut Self, usize)) {
        const WIDTH: usize = 100;
        self.out.push('{');
        if count == 0 {
            self.out.push('}');
            return;
        }
        let start = self.out.len();
        let column = self.out.rsplit('\n').next().unwrap_or_default().chars().count();
        let mut width = column + 1 + 2 * usize::from(padded);
        self.indent += 1;
        for i in 0..count {
            self.out.push('\n');
            self.write_indent();
            let begin = self.out.len();
            item(self, i);
            let text = &self.out[begin..];
            if text.contains('\n') {
                width = WIDTH + 1;
            } else if width <= WIDTH {
                width += text.chars().count() + 2 * usize::from(i > 0);
            }
            self.out.push(',');
        }
        self.indent -= 1;
        let i = self.comment_offsets.partition_point(|&start| start < span.start);
        if width <= WIDTH && !self.comment_offsets.get(i).is_some_and(|&start| start < span.end) {
            let compact = self.out[start..].lines().skip(1)
                .map(|s| s.strip_suffix(',').unwrap_or(s).trim_start()).collect::<Vec<_>>().join(", ");
            self.out.truncate(start);
            if padded { self.out.push(' '); }
            self.out.push_str(&compact);
            if padded { self.out.push(' '); }
        } else {
            self.out.push('\n');
            self.write_indent();
        }
        self.out.push('}');
    }

    fn fmt_use_tree(&mut self, tree: &UseTree) {
        for (i, seg) in tree.segments.iter().enumerate() {
            if i > 0 {
                self.out.push('.');
            }
            self.out.push_str(&seg.name);
        }
        if let Some(suffix) = &tree.suffix {
            self.out.push('.');
            self.fmt_use_suffix(suffix, tree.span);
        } else if let Some(alias) = &tree.alias {
            self.out.push_str(" as ");
            self.out.push_str(&alias.name);
        }
    }

    fn fmt_fn(&mut self, f: &FnItem) {
        let _ = write!(self.out, "fn {}", f.name.name);
        self.fmt_generic_params(&f.generics);
        self.out.push('(');
        for (i, param) in f.params.iter().enumerate() {
            if i > 0 {
                self.out.push_str(", ");
            }
            self.fmt_param(param);
        }
        self.out.push(')');
        if let Some(ret) = &f.ret {
            self.out.push_str(" -> ");
            self.fmt_type(ret);
        }
        if let Some(from) = &f.from_clause {
            self.out.push(' ');
            self.fmt_from_clause(from);
        }
        if let Some(needs) = &f.needs {
            self.out.push(' ');
            self.fmt_needs(needs);
        }
        if let Some(wc) = &f.where_clause {
            self.out.push(' ');
            self.fmt_where_clause(wc);
        }
        if let Some(body) = &f.body {
            self.out.push(' ');
            self.fmt_block(body);
            self.out.push('\n');
        } else {
            self.out.push('\n');
        }
    }

    fn fmt_generic_params(&mut self, params: &[GenericParam]) {
        if params.is_empty() {
            return;
        }
        self.out.push('<');
        for (i, gp) in params.iter().enumerate() {
            if i > 0 {
                self.out.push_str(", ");
            }
            match gp {
                GenericParam::Type {
                    name,
                    bounds,
                    default,
                    ..
                } => {
                    self.out.push_str(&name.name);
                    if !bounds.is_empty() {
                        self.out.push_str(": ");
                        self.fmt_bounds(bounds);
                    }
                    if let Some(def) = default {
                        self.out.push_str(" = ");
                        self.fmt_type(def);
                    }
                }
                GenericParam::Const {
                    name, ty, default, ..
                } => {
                    let _ = write!(self.out, "const {}: ", name.name);
                    self.fmt_type(ty);
                    if let Some(def) = default {
                        self.out.push_str(" = ");
                        self.fmt_expr(def, ExprCtx::NoStruct);
                    }
                }
            }
        }
        self.out.push('>');
    }

    fn fmt_bounds(&mut self, bounds: &[TypeExpr]) {
        for (i, b) in bounds.iter().enumerate() {
            if i > 0 {
                self.out.push_str(" + ");
            }
            self.fmt_type(b);
        }
    }

    fn fmt_param(&mut self, p: &Param) {
        for attr in &p.attrs {
            self.fmt_attr(attr, false);
            self.out.push(' ');
        }
        match p.mode {
            ParamMode::Read => {}
            ParamMode::Mut => self.out.push_str("mut "),
            ParamMode::Take => self.out.push_str("take "),
        }
        self.out.push_str(&p.name.name);
        if let Some(ty) = &p.ty {
            self.out.push_str(": ");
            self.fmt_type(ty);
        }
        if let Some(from) = &p.from_clause {
            self.out.push(' ');
            self.fmt_from_clause(from);
        }
        if let Some(r) = &p.refinement {
            self.out.push_str(" where ");
            self.fmt_expr(r, ExprCtx::NoStruct);
        }
        if let Some(def) = &p.default {
            self.out.push_str(" = ");
            self.fmt_expr(def, ExprCtx::Normal);
        }
    }

    fn fmt_from_clause(&mut self, from: &FromClause) {
        self.out.push_str("from ");
        for (i, src) in from.sources.iter().enumerate() {
            if i > 0 {
                self.out.push_str(", ");
            }
            self.out.push_str(&src.name);
        }
    }

    fn fmt_needs(&mut self, needs: &NeedsClause) {
        self.out.push_str("uses { ");
        for (i, cap) in needs.capabilities.iter().enumerate() {
            if i > 0 {
                self.out.push_str(", ");
            }
            self.fmt_path(cap);
        }
        self.out.push_str(" }");
    }

    fn fmt_where_clause(&mut self, wc: &WhereClause) {
        self.out.push_str("where ");
        for (i, pred) in wc.predicates.iter().enumerate() {
            if i > 0 {
                self.out.push_str(", ");
            }
            match pred {
                WherePredicate::TypeBound { ty, bounds, .. } => {
                    self.fmt_type(ty);
                    self.out.push_str(": ");
                    self.fmt_bounds(bounds);
                }
                WherePredicate::Refinement { expr, .. } => {
                    self.fmt_expr(expr, ExprCtx::NoStruct);
                }
            }
        }
    }

    fn fmt_struct(&mut self, s: &StructItem) {
        if s.is_view {
            self.out.push_str("view ");
        }
        let _ = write!(self.out, "struct {}", s.name.name);
        self.fmt_generic_params(&s.generics);
        if let Some(wc) = &s.where_clause {
            self.out.push(' ');
            self.fmt_where_clause(wc);
        }
        match &s.body {
            StructBody::Named(fields) => {
                if fields.is_empty() {
                    self.out.push_str(" {}\n");
                } else {
                    self.out.push_str(" {\n");
                    self.indent += 1;
                    for field in fields {
                        self.fmt_struct_field(field);
                    }
                    self.indent -= 1;
                    self.write_indent();
                    self.out.push_str("}\n");
                }
            }
            StructBody::Tuple(fields) => {
                self.out.push('(');
                self.fmt_tuple_fields(fields);
                self.out.push_str(")\n");
            }
            StructBody::Unit => self.out.push('\n'),
        }
    }

    fn fmt_struct_field(&mut self, field: &StructField) {
        self.fmt_docs(&field.docs);
        for attr in &field.attrs {
            self.write_indent();
            self.fmt_attr(attr, false);
            self.out.push('\n');
        }
        self.write_indent();
        self.fmt_vis(field.vis);
        let _ = write!(self.out, "{}: ", field.name.name);
        self.fmt_type(&field.ty);
        if let Some(r) = &field.refinement {
            self.out.push_str(" where ");
            self.fmt_expr(r, ExprCtx::NoStruct);
        }
        if let Some(def) = &field.default {
            self.out.push_str(" = ");
            self.fmt_expr(def, ExprCtx::Normal);
        }
        self.out.push_str(",\n");
    }

    fn fmt_tuple_fields(&mut self, fields: &[TupleField]) {
        for (i, f) in fields.iter().enumerate() {
            if i > 0 {
                self.out.push_str(", ");
            }
            for attr in &f.attrs {
                self.fmt_attr(attr, false);
                self.out.push(' ');
            }
            self.fmt_vis(f.vis);
            self.fmt_type(&f.ty);
        }
    }

    fn fmt_enum(&mut self, e: &EnumItem) {
        let _ = write!(self.out, "enum {}", e.name.name);
        self.fmt_generic_params(&e.generics);
        if let Some(wc) = &e.where_clause {
            self.out.push(' ');
            self.fmt_where_clause(wc);
        }
        if e.variants.is_empty() {
            self.out.push_str(" {}\n");
            return;
        }
        self.out.push_str(" {\n");
        self.indent += 1;
        for v in &e.variants {
            self.fmt_enum_variant(v);
        }
        self.indent -= 1;
        self.write_indent();
        self.out.push_str("}\n");
    }

    fn fmt_enum_variant(&mut self, v: &EnumVariant) {
        self.fmt_docs(&v.docs);
        for attr in &v.attrs {
            self.write_indent();
            self.fmt_attr(attr, false);
            self.out.push('\n');
        }
        self.write_indent();
        self.out.push_str(&v.name.name);
        match &v.kind {
            EnumVariantKind::Unit => {}
            EnumVariantKind::Tuple(fields) => {
                self.out.push('(');
                self.fmt_tuple_fields(fields);
                self.out.push(')');
            }
            EnumVariantKind::Struct(fields) => {
                if fields.is_empty() {
                    self.out.push_str(" {}");
                } else {
                    self.out.push_str(" {\n");
                    self.indent += 1;
                    for field in fields {
                        self.fmt_struct_field(field);
                    }
                    self.indent -= 1;
                    self.write_indent();
                    self.out.push('}');
                }
            }
        }
        if let Some(disc) = &v.discriminant {
            self.out.push_str(" = ");
            self.fmt_expr(disc, ExprCtx::Normal);
        }
        self.out.push_str(",\n");
    }

    fn fmt_trait(&mut self, t: &TraitItem) {
        let _ = write!(self.out, "trait {}", t.name.name);
        self.fmt_generic_params(&t.generics);
        if !t.supertraits.is_empty() {
            self.out.push_str(": ");
            self.fmt_bounds(&t.supertraits);
        }
        if let Some(wc) = &t.where_clause {
            self.out.push(' ');
            self.fmt_where_clause(wc);
        }
        if t.items.is_empty() {
            self.out.push_str(" {}\n");
            return;
        }
        self.out.push_str(" {\n");
        self.indent += 1;
        for (i, item) in t.items.iter().enumerate() {
            if i > 0 {
                self.out.push('\n');
            }
            self.fmt_item(item);
        }
        self.indent -= 1;
        self.write_indent();
        self.out.push_str("}\n");
    }

    fn fmt_impl(&mut self, imp: &ImplItem) {
        self.out.push_str("impl");
        self.fmt_generic_params(&imp.generics);
        self.out.push(' ');
        if let Some(tr) = &imp.trait_ref {
            self.fmt_type(tr);
            self.out.push_str(" for ");
        }
        self.fmt_type(&imp.target);
        if let Some(wc) = &imp.where_clause {
            self.out.push(' ');
            self.fmt_where_clause(wc);
        }
        if imp.items.is_empty() {
            self.out.push_str(" {}\n");
            return;
        }
        self.out.push_str(" {\n");
        self.indent += 1;
        for (i, item) in imp.items.iter().enumerate() {
            if i > 0 {
                self.out.push('\n');
            }
            self.fmt_item(item);
        }
        self.indent -= 1;
        self.write_indent();
        self.out.push_str("}\n");
    }

    fn fmt_capability(&mut self, c: &CapabilityItem) {
        let _ = write!(self.out, "capability {}", c.name.name);
        if c.items.is_empty() {
            self.out.push_str(" {}\n");
            return;
        }
        self.out.push_str(" {\n");
        self.indent += 1;
        for item in &c.items {
            self.fmt_item(item);
        }
        self.indent -= 1;
        self.write_indent();
        self.out.push_str("}\n");
    }

    fn fmt_type_alias(&mut self, t: &TypeAliasItem) {
        let _ = write!(self.out, "type {}", t.name.name);
        self.fmt_generic_params(&t.generics);
        if !t.bounds.is_empty() {
            self.out.push_str(": ");
            self.fmt_bounds(&t.bounds);
        }
        if let Some(wc) = &t.where_clause {
            self.out.push(' ');
            self.fmt_where_clause(wc);
        }
        if let Some(ty) = &t.ty {
            self.out.push_str(" = ");
            self.fmt_type(ty);
        }
        self.out.push('\n');
    }

    fn fmt_const(&mut self, c: &ConstItem) {
        let _ = write!(self.out, "const {}: ", c.name.name);
        self.fmt_type(&c.ty);
        if let Some(val) = &c.value {
            self.out.push_str(" = ");
            self.fmt_expr(val, ExprCtx::Normal);
        }
        self.out.push('\n');
    }

    fn fmt_extern(&mut self, e: &ExternItem) {
        self.out.push_str("extern");
        if let Some(abi) = &e.abi {
            self.out.push(' ');
            write_escaped_string(&mut self.out, abi);
        }
        if e.is_block {
            self.out.push_str(" {\n");
            self.indent += 1;
            for item in &e.items {
                self.fmt_item(item);
            }
            self.indent -= 1;
            self.write_indent();
            self.out.push_str("}\n");
        } else if let Some(first) = e.items.first() {
            self.out.push(' ');
            if let ItemKind::Fn(f) = &first.kind {
                self.fmt_fn(f);
            }
        } else {
            self.out.push('\n');
        }
    }

    fn fmt_test(&mut self, t: &TestItem) {
        self.out.push_str("test ");
        write_escaped_string(&mut self.out, &t.name);
        if !t.params.is_empty() {
            self.out.push_str(" (forall ");
            for (i, p) in t.params.iter().enumerate() {
                if i > 0 {
                    self.out.push_str(", ");
                }
                self.out.push_str(&p.name.name);
                self.out.push_str(": ");
                self.fmt_type(&p.ty);
            }
            self.out.push(')');
        }
        if let Some(needs) = &t.needs {
            self.out.push(' ');
            self.fmt_needs(needs);
        }
        if let Some(fixture) = &t.replay {
            self.out.push_str(" replay ");
            write_escaped_string(&mut self.out, fixture);
        }
        if let Some(expected) = &t.releases {
            self.out.push_str(" releases ");
            write_escaped_string(&mut self.out, expected);
        }
        self.out.push(' ');
        self.fmt_block(&t.body);
        self.out.push('\n');
    }

    fn fmt_path(&mut self, path: &Path) {
        for (i, seg) in path.segments.iter().enumerate() {
            if i > 0 {
                self.out.push('.');
            }
            self.out.push_str(&seg.ident.name);
            if !seg.generics.is_empty() {
                self.fmt_generic_args(&seg.generics);
            }
        }
    }

    fn fmt_generic_args(&mut self, args: &[GenericArg]) {
        self.out.push('<');
        for (i, arg) in args.iter().enumerate() {
            if i > 0 {
                self.out.push_str(", ");
            }
            match arg {
                GenericArg::Type(t) => self.fmt_type(t),
                GenericArg::Const(e) => self.fmt_expr(e, ExprCtx::NoStruct),
            }
        }
        self.out.push('>');
    }

    fn fmt_type(&mut self, ty: &TypeExpr) {
        match &ty.kind {
            TypeKind::Path(p)
                if p.segments.len() == 1
                    && matches!(p.segments[0].ident.name.as_str(), "view" | "mut" | "dyn" | "stored")
                    && p.segments[0].generics.len() == 1 =>
            {
                if let GenericArg::Type(inner) = &p.segments[0].generics[0] {
                    self.out.push_str(&p.segments[0].ident.name);
                    self.out.push(' ');
                    self.fmt_type(inner);
                } else {
                    self.fmt_path(p);
                }
            }
            TypeKind::Path(p)
                if p.segments.len() == 1
                    && matches!(p.segments[0].ident.name.as_str(), "Fn" | "FnMut" | "FnOnce")
                    && p.segments[0].generics.len() == 1 =>
            {
                if let GenericArg::Type(TypeExpr { kind: TypeKind::Fn { params, ret, .. }, .. }) =
                    &p.segments[0].generics[0]
                {
                    self.out.push_str(&p.segments[0].ident.name);
                    self.out.push('(');
                    for (i, param) in params.iter().enumerate() {
                        if i > 0 {
                            self.out.push_str(", ");
                        }
                        match param.mode {
                            ParamMode::Read => {}
                            ParamMode::Mut => self.out.push_str("mut "),
                            ParamMode::Take => self.out.push_str("take "),
                        }
                        self.fmt_type(&param.ty);
                    }
                    self.out.push(')');
                    if let Some(r) = ret {
                        self.out.push_str(" -> ");
                        self.fmt_type(r);
                    }
                } else {
                    self.fmt_path(p);
                }
            }
            TypeKind::Path(p) => self.fmt_path(p),
            TypeKind::Tuple(elems) => {
                self.out.push('(');
                for (i, el) in elems.iter().enumerate() {
                    if i > 0 {
                        self.out.push_str(", ");
                    }
                    self.fmt_type(el);
                }
                if elems.len() == 1 {
                    self.out.push(',');
                }
                self.out.push(')');
            }
            TypeKind::Array { elem, len } => {
                self.out.push('[');
                self.fmt_type(elem);
                self.out.push_str("; ");
                self.fmt_expr(len, ExprCtx::NoStruct);
                self.out.push(']');
            }
            TypeKind::Slice(elem) => {
                self.out.push('[');
                self.fmt_type(elem);
                self.out.push(']');
            }
            TypeKind::Fn { params, ret, needs } => {
                self.out.push_str("fn(");
                for (i, p) in params.iter().enumerate() {
                    if i > 0 {
                        self.out.push_str(", ");
                    }
                    match p.mode {
                        ParamMode::Read => {}
                        ParamMode::Mut => self.out.push_str("mut "),
                        ParamMode::Take => self.out.push_str("take "),
                    }
                    self.fmt_type(&p.ty);
                }
                self.out.push(')');
                if let Some(r) = ret {
                    self.out.push_str(" -> ");
                    self.fmt_type(r);
                }
                if let Some(n) = needs {
                    self.out.push(' ');
                    self.fmt_needs(n);
                }
            }
            TypeKind::Refined { base, predicate } => {
                self.fmt_type(base);
                self.out.push_str(" where ");
                self.fmt_expr(predicate, ExprCtx::NoStruct);
            }
            TypeKind::Attributed { attrs, inner } => {
                for attr in attrs {
                    self.fmt_attr(attr, false);
                    self.out.push(' ');
                }
                self.fmt_type(inner);
            }
            TypeKind::Infer => self.out.push('_'),
            TypeKind::Error => self.out.push_str("/* error type */"),
        }
    }

    fn fmt_block(&mut self, block: &Block) {
        if block.stmts.is_empty() && block.tail.is_none() {
            self.out.push_str("{}");
            return;
        }
        self.out.push_str("{\n");
        self.indent += 1;
        for stmt in &block.stmts {
            self.fmt_stmt(stmt);
        }
        if let Some(tail) = &block.tail {
            self.write_indent();
            self.fmt_expr(tail, ExprCtx::Normal);
            self.out.push('\n');
        }
        self.indent -= 1;
        self.write_indent();
        self.out.push('}');
    }

    fn fmt_stmt(&mut self, stmt: &Stmt) {
        match &stmt.kind {
            StmtKind::Let {
                is_mut,
                pattern,
                ty,
                from_clause,
                init,
                else_branch,
            } => {
                self.write_indent();
                self.out.push_str(if *is_mut { "let mut " } else { "let " });
                self.fmt_pattern(pattern);
                if let Some(t) = ty {
                    self.out.push_str(": ");
                    self.fmt_type(t);
                }
                if let Some(from) = from_clause {
                    self.out.push(' ');
                    self.fmt_from_clause(from);
                }
                self.out.push_str(" = ");
                self.fmt_expr(init, ExprCtx::Normal);
                if let Some(fallback) = else_branch {
                    self.out.push_str(" else ");
                    self.fmt_block(fallback);
                }
                self.out.push('\n');
            }
            StmtKind::Assign { target, op, value } => {
                self.write_indent();
                self.fmt_expr(target, ExprCtx::Normal);
                let _ = write!(self.out, " {} ", op.as_str());
                self.fmt_expr(value, ExprCtx::Normal);
                self.out.push('\n');
            }
            StmtKind::Expr { expr, has_semi } => {
                self.write_indent();
                self.fmt_expr(expr, ExprCtx::Normal);
                if *has_semi {
                    self.out.push(';');
                }
                self.out.push('\n');
            }
            StmtKind::WorkgroupVar { name, ty } => {
                self.out.push_str("@workgroup_var var ");
                self.out.push_str(&name.name);
                self.out.push_str(": ");
                self.fmt_type(ty);
                self.out.push('\n');
            }
            StmtKind::Item(item) => self.fmt_item(item),
            StmtKind::Empty => {}
        }
    }

    fn fmt_expr(&mut self, expr: &Expr, ctx: ExprCtx) {
        let wrap = matches!(ctx, ExprCtx::NoStruct) && matches!(expr.kind, ExprKind::StructLit { .. });
        if wrap {
            self.out.push('(');
        }
        match &expr.kind {
            ExprKind::Literal(Literal::String(s)) if self.edition == Edition::V05 => {
                self.out.push('"');
                write_string_content(&mut self.out, s, true);
                self.out.push('"');
            }
            ExprKind::Literal(lit) => self.fmt_literal(lit),
            ExprKind::Path(path) => self.fmt_path(path),
            ExprKind::EnumShorthand { name, args } => {
                self.out.push('.');
                self.out.push_str(&name.name);
                if let Some(args) = args {
                    self.fmt_call_args(args);
                }
            }
            ExprKind::Tuple(elems) => {
                self.out.push('(');
                for (i, el) in elems.iter().enumerate() {
                    if i > 0 {
                        self.out.push_str(", ");
                    }
                    self.fmt_expr(el, ExprCtx::Normal);
                }
                if elems.len() == 1 {
                    self.out.push(',');
                }
                self.out.push(')');
            }
            ExprKind::Array(elems) => {
                self.out.push('[');
                for (i, el) in elems.iter().enumerate() {
                    if i > 0 {
                        self.out.push_str(", ");
                    }
                    self.fmt_expr(el, ExprCtx::Normal);
                }
                self.out.push(']');
            }
            ExprKind::ArrayRepeat { value, count } => {
                self.out.push('[');
                self.fmt_expr(value, ExprCtx::Normal);
                self.out.push_str("; ");
                self.fmt_expr(count, ExprCtx::Normal);
                self.out.push(']');
            }
            ExprKind::MapLit(entries) => {
                self.out.push('[');
                for (i, entry) in entries.iter().enumerate() {
                    if i > 0 {
                        self.out.push_str(", ");
                    }
                    self.fmt_expr(&entry.key, ExprCtx::Normal);
                    self.out.push_str(" => ");
                    self.fmt_expr(&entry.value, ExprCtx::Normal);
                }
                self.out.push(']');
            }
            ExprKind::StructLit { path, fields, rest } => {
                self.fmt_path(path);
                self.out.push(' ');
                self.fmt_braced_list(fields.len() + usize::from(rest.is_some()), true, expr.span, |f, i| {
                    if let Some(field) = fields.get(i) {
                        f.out.push_str(&field.name.name);
                        if let Some(val) = &field.value {
                            f.out.push_str(": ");
                            f.fmt_expr(val, ExprCtx::Normal);
                        }
                    } else if let Some(r) = rest {
                        f.out.push_str("..");
                        f.fmt_expr(r, ExprCtx::Normal);
                    }
                });
            }
            ExprKind::Unary { op, expr: inner } => {
                self.out.push_str(op.as_str());
                let need_paren = expr_prec(inner) < 21;
                if need_paren {
                    self.out.push('(');
                }
                self.fmt_expr(inner, ctx);
                if need_paren {
                    self.out.push(')');
                }
            }
            ExprKind::Binary { op, lhs, rhs } => {
                let (l_bp, r_bp) = op.binding_power();
                // Equal-precedence comparisons need parentheses on both sides.
                self.fmt_child_bp(lhs, l_bp, ctx, op.is_comparison());
                let _ = write!(self.out, " {} ", op.as_str());
                self.fmt_child_bp(rhs, r_bp, ctx, true);
            }
            ExprKind::Range {
                start,
                end,
                inclusive,
            } => {
                if let Some(s) = start {
                    self.fmt_child_bp(s, 7, ctx, false);
                }
                self.out.push_str(if *inclusive { "..=" } else { ".." });
                if let Some(e) = end {
                    self.fmt_child_bp(e, 8, ctx, true);
                }
            }
            ExprKind::Try { expr: inner } => {
                self.fmt_postfix_base(inner, ctx);
                self.out.push('?');
            }
            ExprKind::Field { base, field } => {
                self.fmt_postfix_base(base, ctx);
                self.out.push('.');
                self.out.push_str(&field.name);
            }
            ExprKind::FieldProject { base, field_var } => {
                self.fmt_postfix_base(base, ctx);
                self.out.push_str(".(");
                self.out.push_str(&field_var.name);
                self.out.push(')');
            }
            ExprKind::MethodCall {
                base,
                method,
                turbofish,
                args,
            } => {
                self.fmt_postfix_base(base, ctx);
                self.out.push('.');
                self.out.push_str(&method.name);
                if !turbofish.is_empty() {
                    self.out.push('.');
                    self.fmt_generic_args(turbofish);
                }
                self.fmt_call_args(args);
            }
            ExprKind::TypeApply { expr: inner, args } => {
                self.fmt_postfix_base(inner, ctx);
                self.out.push('.');
                self.fmt_generic_args(args);
            }
            ExprKind::Call {
                callee,
                turbofish,
                args,
            } => {
                if turbofish.is_empty() && (args.len() == 1 || args.len() == 2) {
                    if let ExprKind::Path(p) = &callee.kind {
                        if p.segments.len() == 1 {
                            match p.segments[0].ident.name.as_str() {
                                "__slime_tasks" => {
                                    if let ExprKind::Block(b) = &args[0].value.kind {
                                        if let Some(lim) = args.get(1) {
                                            self.out.push_str("tasks(max: ");
                                            self.fmt_expr(&lim.value, ExprCtx::Normal);
                                            self.out.push_str(") ");
                                        } else {
                                            self.out.push_str("tasks ");
                                        }
                                        self.fmt_block(b);
                                        if wrap { self.out.push(')'); }
                                        return;
                                    }
                                }
                                "__slime_spawn" if args.len() == 1 => {
                                    if let ExprKind::Closure { body, .. } = &args[0].value.kind {
                                        if let ExprKind::Block(b) = &body.kind {
                                            self.out.push_str("spawn ");
                                            self.fmt_block(b);
                                            if wrap { self.out.push(')'); }
                                            return;
                                        }
                                    }
                                }
                                "__slime_par_for" if args.len() == 1 => {
                                    self.out.push_str("par ");
                                    self.fmt_expr(&args[0].value, ctx);
                                    if wrap { self.out.push(')'); }
                                    return;
                                }
                                _ => {}
                            }
                        }
                    }
                }
                self.fmt_postfix_base(callee, ctx);
                if !turbofish.is_empty() {
                    self.out.push('.');
                    self.fmt_generic_args(turbofish);
                }
                self.fmt_call_args(args);
            }
            ExprKind::Index { base, index } => {
                self.fmt_postfix_base(base, ctx);
                self.out.push('[');
                self.fmt_expr(index, ExprCtx::Normal);
                self.out.push(']');
            }
            ExprKind::Block(b) => self.fmt_block(b),
            ExprKind::If {
                pattern,
                cond,
                then_branch,
                else_branch,
            } => {
                self.out.push_str("if ");
                if let Some(pattern) = pattern {
                    self.out.push_str("let ");
                    self.fmt_pattern(pattern);
                    self.out.push_str(" = ");
                }
                self.fmt_expr(cond, ExprCtx::NoStruct);
                self.out.push(' ');
                self.fmt_block(then_branch);
                if let Some(eb) = else_branch {
                    self.out.push_str(" else ");
                    match eb {
                        ElseBranch::Block(b) => self.fmt_block(b),
                        ElseBranch::If(e) => self.fmt_expr(e, ExprCtx::Normal),
                    }
                }
            }
            ExprKind::Match { scrutinee, arms } => {
                self.out.push_str("match ");
                self.fmt_expr(scrutinee, ExprCtx::NoStruct);
                if arms.is_empty() {
                    self.out.push_str(" {}");
                } else {
                    self.out.push_str(" {\n");
                    self.indent += 1;
                    for arm in arms {
                        self.fmt_match_arm(arm);
                    }
                    self.indent -= 1;
                    self.write_indent();
                    self.out.push('}');
                }
            }
            ExprKind::For {
                binders,
                iter,
                body,
            } => {
                self.out.push_str("for ");
                for (i, b) in binders.iter().enumerate() {
                    if i > 0 {
                        self.out.push_str(", ");
                    }
                    self.fmt_for_binder(b);
                }
                self.out.push_str(" in ");
                self.fmt_expr(iter, ExprCtx::NoStruct);
                self.out.push(' ');
                self.fmt_block(body);
            }
            ExprKind::While { pattern, cond, body } => {
                self.out.push_str("while ");
                if let Some(pat) = pattern {
                    self.out.push_str("let ");
                    self.fmt_pattern(pat);
                    self.out.push_str(" = ");
                }
                self.fmt_expr(cond, ExprCtx::NoStruct);
                self.out.push(' ');
                self.fmt_block(body);
            }
            ExprKind::Loop { body } => {
                self.out.push_str("loop ");
                self.fmt_block(body);
            }
            ExprKind::Break { value } => {
                self.out.push_str("break");
                if let Some(v) = value {
                    self.out.push(' ');
                    self.fmt_expr(v, ctx);
                }
            }
            ExprKind::Continue => self.out.push_str("continue"),
            ExprKind::Return { value } => {
                self.out.push_str("return");
                if let Some(v) = value {
                    self.out.push(' ');
                    self.fmt_expr(v, ctx);
                }
            }
            ExprKind::Assert { cond, message } => {
                self.out.push_str("assert ");
                self.fmt_expr(cond, ctx);
                if let Some(m) = message {
                    self.out.push_str(", ");
                    self.fmt_expr(m, ExprCtx::Normal);
                }
            }
            ExprKind::Closure { params, ret, body } => {
                if params.is_empty() {
                    self.out.push_str("||");
                } else {
                    self.out.push('|');
                    for (i, p) in params.iter().enumerate() {
                        if i > 0 {
                            self.out.push_str(", ");
                        }
                        self.fmt_closure_param(p);
                    }
                    self.out.push('|');
                }
                if let Some(r) = ret {
                    self.out.push_str(" -> ");
                    self.fmt_type(r);
                }
                self.out.push(' ');
                self.fmt_expr(body, ExprCtx::Normal);
            }
            ExprKind::Provide { providers, body } => {
                self.out.push_str("with { ");
                for (i, p) in providers.iter().enumerate() {
                    if i > 0 {
                        self.out.push_str(", ");
                    }
                    if let ExprKind::Call { callee, args, .. } = &p.kind {
                        if args.len() == 1 {
                            if let Some(lbl) = &args[0].label {
                                if matches!(lbl.name.as_str(), "provide" | "provide_dyn") {
                                    self.fmt_expr(callee, ExprCtx::Normal);
                                    self.out.push_str(": ");
                                    if lbl.name == "provide_dyn" {
                                        self.out.push_str("dyn ");
                                    }
                                    self.fmt_expr(&args[0].value, ExprCtx::Normal);
                                    continue;
                                }
                            }
                        }
                    }
                    self.fmt_expr(p, ExprCtx::Normal);
                }
                self.out.push_str(" } ");
                self.fmt_block(body);
            }
            ExprKind::FormatString { parts } => {
                self.out.push('"');
                for part in parts {
                    match part {
                        FormatPart::Literal(s) => write_string_content(&mut self.out, s, true),
                        FormatPart::Expr { expr, spec, .. } => {
                            self.out.push('{');
                            self.fmt_expr(expr, ExprCtx::Normal);
                            if let Some(sp) = spec {
                                self.out.push(':');
                                self.out.push_str(sp);
                            }
                            self.out.push('}');
                        }
                    }
                }
                self.out.push('"');
            }
            ExprKind::ComptimeFor {
                binder,
                target,
                kind,
                body,
            } => {
                self.out.push_str("comptime for ");
                self.out.push_str(&binder.name);
                self.out.push_str(" in ");
                self.fmt_type(target);
                self.out.push_str(match kind {
                    ReflectKind::Fields => ".fields ",
                    ReflectKind::Variants => ".variants ",
                });
                self.fmt_block(body);
            }
            ExprKind::Error => self.out.push_str("/* error */"),
        }
        if wrap {
            self.out.push(')');
        }
    }

    fn fmt_child_bp(&mut self, child: &Expr, parent_bp: u8, ctx: ExprCtx, wrap_equal: bool) {
        let child_prec = expr_prec(child);
        let need_paren = if wrap_equal {
            child_prec <= parent_bp
        } else {
            child_prec < parent_bp
        };
        if need_paren {
            self.out.push('(');
            self.fmt_expr(child, ExprCtx::Normal);
            self.out.push(')');
        } else {
            self.fmt_expr(child, ctx);
        }
    }

    fn fmt_postfix_base(&mut self, base: &Expr, ctx: ExprCtx) {
        let need_paren = expr_prec(base) < 22
            || matches!(
                base.kind,
                ExprKind::Closure { .. }
                    | ExprKind::Range { .. }
                    | ExprKind::Return { .. }
                    | ExprKind::Break { .. }
                    | ExprKind::Assert { .. }
            );
        if need_paren {
            self.out.push('(');
            self.fmt_expr(base, ExprCtx::Normal);
            self.out.push(')');
        } else {
            self.fmt_expr(base, ctx);
        }
    }

    fn fmt_call_args(&mut self, args: &[CallArg]) {
        self.out.push('(');
        for (i, arg) in args.iter().enumerate() {
            if i > 0 {
                self.out.push_str(", ");
            }
            if let Some(label) = &arg.label {
                let _ = write!(self.out, "{}: ", label.name);
            }
            match arg.mode {
                ArgMode::Normal => {}
                ArgMode::Mut => self.out.push_str("mut "),
                ArgMode::Take => self.out.push_str("take "),
            }
            self.fmt_expr(&arg.value, ExprCtx::Normal);
        }
        self.out.push(')');
    }

    fn fmt_match_arm(&mut self, arm: &MatchArm) {
        self.write_indent();
        self.fmt_pattern(&arm.pattern);
        if let Some(g) = &arm.guard {
            self.out.push_str(" if ");
            self.fmt_expr(g, ExprCtx::NoStruct);
        }
        self.out.push_str(" => ");
        self.fmt_expr(&arm.body, ExprCtx::Normal);
        self.out.push_str(",\n");
    }

    fn fmt_for_binder(&mut self, b: &ForBinder) {
        if b.is_mut {
            self.out.push_str("mut ");
        }
        self.fmt_pattern(&b.pattern);
    }

    fn fmt_closure_param(&mut self, p: &ClosureParam) {
        match p.mode {
            ParamMode::Read => {}
            ParamMode::Mut => self.out.push_str("mut "),
            ParamMode::Take => self.out.push_str("take "),
        }
        self.fmt_pattern(&p.pattern);
        if let Some(ty) = &p.ty {
            self.out.push_str(": ");
            self.fmt_type(ty);
        }
    }

    fn fmt_literal(&mut self, lit: &Literal) {
        match lit {
            Literal::Int { base, text, suffix } => {
                self.out.push_str(base.prefix());
                self.out.push_str(text);
                if let Some(s) = suffix {
                    self.out.push_str(s);
                }
            }
            Literal::Float { text, suffix } => {
                self.out.push_str(text);
                if let Some(s) = suffix {
                    self.out.push_str(s);
                }
            }
            Literal::String(s) => write_escaped_string(&mut self.out, s),
            Literal::RawString { hashes, value } => {
                self.out.push('r');
                for _ in 0..*hashes {
                    self.out.push('#');
                }
                self.out.push('"');
                self.out.push_str(value);
                self.out.push('"');
                for _ in 0..*hashes {
                    self.out.push('#');
                }
            }
            Literal::Char(c) => write_escaped_char(&mut self.out, *c),
            Literal::Bool(b) => self.out.push_str(if *b { "true" } else { "false" }),
        }
    }

    fn fmt_pattern(&mut self, pat: &Pattern) {
        match &pat.kind {
            PatternKind::Wildcard => self.out.push('_'),
            PatternKind::Ident {
                is_mut,
                name,
                subpattern,
            } => {
                if *is_mut {
                    self.out.push_str("mut ");
                }
                self.out.push_str(&name.name);
                if let Some(sub) = subpattern {
                    self.out.push_str(" @ ");
                    self.fmt_pattern(sub);
                }
            }
            PatternKind::Literal { lit, negated } => {
                if *negated {
                    self.out.push('-');
                }
                self.fmt_literal(lit);
            }
            PatternKind::Range {
                start,
                end,
                inclusive,
            } => {
                if let Some(s) = start {
                    self.fmt_pattern(s);
                }
                self.out.push_str(if *inclusive { "..=" } else { ".." });
                if let Some(e) = end {
                    self.fmt_pattern(e);
                }
            }
            PatternKind::Path(p) => self.fmt_path(p),
            PatternKind::EnumShorthand { name, payload } => {
                self.out.push('.');
                self.out.push_str(&name.name);
                match payload {
                    EnumPatPayload::Unit => {}
                    EnumPatPayload::Tuple(fields) => {
                        self.out.push('(');
                        for (i, f) in fields.iter().enumerate() {
                            if i > 0 {
                                self.out.push_str(", ");
                            }
                            self.fmt_pattern(f);
                        }
                        self.out.push(')');
                    }
                    EnumPatPayload::Struct { fields, has_rest } => {
                        self.fmt_struct_pat_fields(fields, *has_rest);
                    }
                }
            }
            PatternKind::TupleStruct { path, fields } => {
                self.fmt_path(path);
                self.out.push('(');
                for (i, f) in fields.iter().enumerate() {
                    if i > 0 {
                        self.out.push_str(", ");
                    }
                    self.fmt_pattern(f);
                }
                self.out.push(')');
            }
            PatternKind::Struct {
                path,
                fields,
                has_rest,
            } => {
                self.fmt_path(path);
                self.fmt_struct_pat_fields(fields, *has_rest);
            }
            PatternKind::Tuple(elems) => {
                self.out.push('(');
                for (i, el) in elems.iter().enumerate() {
                    if i > 0 {
                        self.out.push_str(", ");
                    }
                    self.fmt_pattern(el);
                }
                if elems.len() == 1 {
                    self.out.push(',');
                }
                self.out.push(')');
            }
            PatternKind::Slice(elems) => {
                self.out.push('[');
                for (i, el) in elems.iter().enumerate() {
                    if i > 0 {
                        self.out.push_str(", ");
                    }
                    self.fmt_pattern(el);
                }
                self.out.push(']');
            }
            PatternKind::Or(alts) => {
                for (i, a) in alts.iter().enumerate() {
                    if i > 0 {
                        self.out.push_str(" | ");
                    }
                    self.fmt_pattern(a);
                }
            }
            PatternKind::Error => self.out.push_str("/* error pat */"),
        }
    }

    fn fmt_struct_pat_fields(&mut self, fields: &[StructPatField], has_rest: bool) {
        self.out.push_str(" { ");
        for (i, f) in fields.iter().enumerate() {
            if i > 0 {
                self.out.push_str(", ");
            }
            if f.is_mut {
                self.out.push_str("mut ");
            }
            self.out.push_str(&f.name.name);
            if let Some(p) = &f.pattern {
                self.out.push_str(": ");
                self.fmt_pattern(p);
            }
        }
        if has_rest {
            if !fields.is_empty() {
                self.out.push_str(", ");
            }
            self.out.push_str("..");
        }
        self.out.push_str(" }");
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ExprCtx {
    Normal,
    NoStruct,
}

fn expr_prec(expr: &Expr) -> u8 {
    match &expr.kind {
        ExprKind::Binary { op, .. } => op.binding_power().0,
        ExprKind::Range { .. } => 7,
        ExprKind::Unary { op: UnaryOp::Neg | UnaryOp::Not | UnaryOp::BitNot, .. } => 21,
        ExprKind::Closure { .. }
        | ExprKind::Return { .. }
        | ExprKind::Break { .. }
        | ExprKind::Assert { .. } => 0,
        _ => 25,
    }
}

fn write_escaped_string(out: &mut String, s: &str) {
    out.push('"');
    write_string_content(out, s, false);
    out.push('"');
}

fn write_string_content(out: &mut String, s: &str, interpolate: bool) {
    for ch in s.chars() {
        match ch {
            '{' if interpolate => out.push_str("{{"),
            '}' if interpolate => out.push_str("}}"),
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\0' => out.push_str("\\0"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{{{:x}}}", c as u32);
            }
            c => out.push(c),
        }
    }
}

fn write_escaped_char(out: &mut String, ch: char) {
    out.push('\'');
    match ch {
        '\'' => out.push_str("\\'"),
        '\\' => out.push_str("\\\\"),
        '\n' => out.push_str("\\n"),
        '\r' => out.push_str("\\r"),
        '\t' => out.push_str("\\t"),
        '\0' => out.push_str("\\0"),
        c if c.is_control() => {
            let _ = write!(out, "\\u{{{:x}}}", c as u32);
        }
        c => out.push(c),
    }
    out.push('\'');
}
