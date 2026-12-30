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
use crate::{lex_with_edition, parse_with_edition, Edition};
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
    Ok(restore_comments(source, &parsed.tokens, &f.out, edition).unwrap_or_else(|| source.to_owned()))
}

fn ordinary_comment(t: &Trivia) -> bool {
    matches!(t.kind, TriviaKind::LineComment | TriviaKind::BlockComment)
}

fn restore_comments(source: &str, tokens: &[Token], formatted: &str, edition: Edition) -> Option<String> {
    // Commas, semicolons and redundant grouping may change during printing.
    // Match the remaining tokens in order, retaining trailing vs leading comments.
    let optional = |k: &TokenKind| matches!(k,
        TokenKind::Comma | TokenKind::Semi | TokenKind::LParen | TokenKind::RParen);
    let printed = lex_with_edition(FileId(0), formatted, edition).tokens;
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

}

mod expr;
mod item;
mod literal;
mod pattern;
mod ty;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ExprCtx {
    Normal,
    NoStruct,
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
