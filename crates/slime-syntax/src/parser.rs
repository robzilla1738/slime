//! Recursive-descent + Pratt expression parser for Slime v0.1 with error recovery.

use slime_diagnostics::{Diagnostic, DiagnosticBag, FileId, Span};

use crate::ast::{
    ArgMode, AssignOp, AttrArg, AttrArgOp, Attribute, BinaryOp, Block, CallArg, CapabilityItem,
    ClosureParam, ConstItem, ElseBranch, EnumItem, EnumPatPayload, EnumVariant, EnumVariantKind,
    Expr, ExprKind, ExternItem, FnItem, FnTypeParam, ForBinder, FormatPart, FromClause, GenericArg,
    GenericParam, Ident, ImplItem, Item,
    ItemKind, Literal, MapEntry, MatchArm, ModItem, NeedsClause, Param, ParamMode, Path,
    PathSegment, Pattern, PatternKind, ReflectKind, Stmt, StmtKind, StructBody, StructField, StructItem,
    StructLitField, StructPatField, TestItem, TestParam, TraitItem, TupleField, TypeAliasItem, TypeExpr,
    TypeKind, UnaryOp, UseItem, UseSuffix, UseTree, Visibility, WhereClause, WherePredicate,
};
use crate::lexer::lex_from;
use crate::token::{Token, TokenKind, TriviaKind};

const MAX_PARSE_DEPTH: usize = 96;

/// Result of parsing a single Slime source file.
#[derive(Clone, Debug)]
pub struct ParseResult {
    /// Parsed module AST (always present, containing recovered error nodes on failure).
    pub module: crate::ast::Module,
    /// All lexed tokens including trivia (for tooling/CST consumers).
    pub tokens: Vec<Token>,
    /// Combined lexer and parser diagnostics.
    pub diagnostics: DiagnosticBag,
}

/// Parses a Slime source file into a typed AST using [`Edition::V04`] rules.
///
/// Guarantees zero panics on arbitrary or malformed UTF-8 input.
pub fn parse(file: FileId, source: &str) -> ParseResult {
    parse_with_edition(file, source, crate::Edition::V04)
}

/// Parses a Slime source file into a typed AST under the given language [`crate::Edition`].
///
/// Guarantees zero panics on arbitrary or malformed UTF-8 input.
pub fn parse_with_edition(file: FileId, source: &str, edition: crate::Edition) -> ParseResult {
    parse_from_with_edition(file, source, 0, edition)
}

pub(crate) fn parse_from_with_edition(
    file: FileId,
    source: &str,
    start: usize,
    edition: crate::Edition,
) -> ParseResult {
    let lex_result = lex_from(file, source, start);
    let mut parser = Parser::new(file, source, &lex_result.tokens, lex_result.diagnostics, edition);
    let module = parser.parse_module();
    let diagnostics = parser.diagnostics;
    ParseResult {
        module,
        tokens: lex_result.tokens,
        diagnostics,
    }
}

struct FnSig {
    name: Ident,
    generics: Vec<GenericParam>,
    params: Vec<Param>,
    ret: Option<TypeExpr>,
    from_clause: Option<FromClause>,
    needs: Option<NeedsClause>,
    where_clause: Option<WhereClause>,
}

enum PostfixStep {
    Applied(Expr),
    Done(Expr),
}

struct Parser<'a> {
    file: FileId,
    source: &'a str,
    tokens: &'a [Token],
    pos: usize,
    last_ended_stmt: bool,
    /// Tracks split `>` tokens when parsing nested generic type arguments (e.g. `Vec<Option<i32>>`).
    pending_gt: Option<Span>,
    /// Depth inside `(...)` or `[...]` where newlines never terminate expressions.
    delim_depth: usize,
    /// Guard against stack overflow on pathologically nested input.
    depth: usize,
    edition: crate::Edition,
    diagnostics: DiagnosticBag,
}

impl<'a> Parser<'a> {
    fn new(
        file: FileId,
        source: &'a str,
        tokens: &'a [Token],
        diagnostics: DiagnosticBag,
        edition: crate::Edition,
    ) -> Self {
        Self {
            file,
            source,
            tokens,
            pos: 0,
            last_ended_stmt: false,
            pending_gt: None,
            delim_depth: 0,
            depth: 0,
            edition,
            diagnostics,
        }
    }

    #[inline]
    fn eof_token(&self) -> Token {
        Token {
            kind: TokenKind::Eof,
            span: Span::new(self.file, 0, 0),
            leading_trivia: Vec::new(),
            has_newline_before: false,
        }
    }

    #[inline]
    fn cur(&self) -> &Token {
        self.tokens
            .get(self.pos)
            .or_else(|| self.tokens.last())
            .unwrap_or_else(|| {
                // Unreachable in practice because `lex` always pushes `Eof`.
                static EMPTY: std::sync::OnceLock<Token> = std::sync::OnceLock::new();
                EMPTY.get_or_init(|| self.eof_token())
            })
    }

    #[inline]
    fn peek_at(&self, offset: usize) -> Option<&Token> {
        self.tokens.get(self.pos + offset)
    }

    #[inline]
    fn cur_kind(&self) -> &TokenKind {
        if self.pending_gt.is_some() {
            return &TokenKind::Gt;
        }
        &self.cur().kind
    }

    #[inline]
    fn cur_span(&self) -> Span {
        if let Some(span) = self.pending_gt {
            return span;
        }
        self.cur().span
    }

    #[inline]
    fn cur_has_newline(&self) -> bool {
        if self.pending_gt.is_some() {
            return false;
        }
        self.cur().has_newline_before
    }

    #[inline]
    fn prev_span(&self) -> Span {
        if self.pos > 0 {
            self.tokens
                .get(self.pos - 1)
                .map(|t| t.span)
                .unwrap_or(self.cur_span())
        } else {
            self.cur_span()
        }
    }

    #[inline]
    fn at_eof(&self) -> bool {
        self.pending_gt.is_none() && matches!(self.cur().kind, TokenKind::Eof)
    }

    #[inline]
    fn check(&self, expected: &TokenKind) -> bool {
        if self.pending_gt.is_some() {
            return *expected == TokenKind::Gt;
        }
        &self.cur().kind == expected
    }

    #[inline]
    fn bump(&mut self) -> Token {
        if let Some(span) = self.pending_gt.take() {
            self.last_ended_stmt = false;
            return Token {
                kind: TokenKind::Gt,
                span,
                leading_trivia: Vec::new(),
                has_newline_before: false,
            };
        }
        let tok = self.cur().clone();
        if !matches!(tok.kind, TokenKind::Eof) {
            self.last_ended_stmt = tok.kind.ends_stmt();
            self.pos += 1;
        }
        tok
    }

    fn eat(&mut self, expected: &TokenKind) -> Option<Token> {
        if self.check(expected) {
            Some(self.bump())
        } else {
            None
        }
    }

    fn expect(&mut self, expected: &TokenKind, context: &str) -> Option<Token> {
        if self.check(expected) {
            return Some(self.bump());
        }
        self.error_expected(&format!("{}{}", expected.describe(), context));
        None
    }

    fn contextual_ident_name(kind: &TokenKind) -> Option<&str> {
        match kind {
            TokenKind::Ident(name) => Some(name.as_str()),
            TokenKind::Take => Some("take"),
            TokenKind::Test => Some("test"),
            _ => None,
        }
    }

    fn is_test_item_start(&self) -> bool {
        matches!(self.cur_kind(), TokenKind::Test)
            && self
                .peek_at(1)
                .is_some_and(|t| matches!(t.kind, TokenKind::String(_) | TokenKind::RawString { .. }))
    }

    fn is_take_mode_prefix(&self, allow_type_prefix: bool) -> bool {
        if !matches!(self.cur_kind(), TokenKind::Take) {
            return false;
        }
        let Some(next) = self.peek_at(1).map(|t| &t.kind) else {
            return false;
        };
        if allow_type_prefix {
            matches!(
                next,
                TokenKind::Ident(_)
                    | TokenKind::Take
                    | TokenKind::Test
                    | TokenKind::SelfLower
                    | TokenKind::SelfUpper
                    | TokenKind::At
                    | TokenKind::LParen
                    | TokenKind::LBracket
                    | TokenKind::Fn
            )
        } else {
            matches!(
                next,
                TokenKind::Ident(_)
                    | TokenKind::Take
                    | TokenKind::Test
                    | TokenKind::SelfLower
                    | TokenKind::SelfUpper
                    | TokenKind::Int { .. }
                    | TokenKind::Float { .. }
                    | TokenKind::String(_)
                    | TokenKind::RawString { .. }
                    | TokenKind::Char(_)
                    | TokenKind::True
                    | TokenKind::False
                    | TokenKind::LParen
                    | TokenKind::LBracket
                    | TokenKind::LBrace
                    | TokenKind::Bang
                    | TokenKind::Minus
                    | TokenKind::Tilde
                    | TokenKind::Pipe
                    | TokenKind::PipePipe
            )
        }
    }

    fn expect_ident(&mut self, context: &str) -> Option<Ident> {
        if let Some(name) = Self::contextual_ident_name(self.cur_kind()).map(str::to_owned) {
            let tok = self.bump();
            return Some(Ident::new(name, tok.span));
        }
        match self.cur_kind().clone() {
            TokenKind::Error(_) => {
                let _ = self.bump();
                None
            }
            _ => {
                self.error_expected_name(&format!("identifier{context}"));
                None
            }
        }
    }

    fn error_expected_name(&mut self, expected: &str) {
        let span = self.cur_span();
        let text = self.source.get(span.start as usize..span.end as usize);
        if let Some(word) = text.filter(|w| TokenKind::keyword(w).is_some()) {
            self.diagnostics.push(
                Diagnostic::error(format!("`{word}` is a reserved word"))
                    .with_code("E0101")
                    .with_primary(span, "choose a different name"),
            );
        } else {
            self.error_expected(expected);
        }
    }

    fn error_expected(&mut self, expected: &str) {
        if matches!(self.cur_kind(), TokenKind::Error(_)) {
            return;
        }
        let found = self.cur_kind().describe();
        let span = self.cur_span();
        self.diagnostics.push(
            Diagnostic::error(format!("expected {expected}, found {found}"))
                .with_code("E0101")
                .with_primary(span, format!("expected {expected}")),
        );
    }

    fn error_msg(&mut self, code: &'static str, msg: impl Into<String>, span: Span) {
        self.diagnostics
            .push(Diagnostic::error(msg).with_code(code).with_primary(span, "here"));
    }

    fn enter_recursion(&mut self) -> bool {
        if self.depth >= MAX_PARSE_DEPTH {
            let span = self.cur_span();
            self.error_msg(
                "E0199",
                "nesting depth exceeded parser limit",
                span,
            );
            return false;
        }
        self.depth += 1;
        true
    }

    fn exit_recursion(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    fn collect_doc_comments(&self, inner: bool) -> Vec<String> {
        let target = if inner {
            TriviaKind::InnerDocComment
        } else {
            TriviaKind::DocComment
        };
        let mut docs = Vec::new();
        for trivia in &self.cur().leading_trivia {
            if trivia.kind == target {
                let prefix = if inner { "//!" } else { "///" };
                let stripped = trivia
                    .text
                    .strip_prefix(prefix)
                    .unwrap_or(&trivia.text)
                    .trim_start_matches(' ')
                    .to_owned();
                docs.push(stripped);
            }
        }
        docs
    }

    /// True when a newline-leading `.` begins a primary enum shorthand (`.Variant`)
    /// rather than postfix field or method chaining on the previous line.
    fn is_newline_enum_shorthand(&self) -> bool {
        self.cur_has_newline()
            && self.check(&TokenKind::Dot)
            && matches!(
                self.peek_at(1).map(|t| &t.kind),
                Some(TokenKind::Ident(name))
                    if name.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
            )
    }

    #[inline]
    fn is_dot_continuation(&self) -> bool {
        self.check(&TokenKind::Dot) && !self.is_newline_enum_shorthand()
    }

    #[inline]
    fn is_unconditional_binary_continuation(&self) -> bool {
        matches!(
            self.cur_kind(),
            TokenKind::AmpAmp
                | TokenKind::Plus
                | TokenKind::Star
                | TokenKind::Slash
                | TokenKind::Percent
                | TokenKind::EqEq
                | TokenKind::BangEq
                | TokenKind::Lt
                | TokenKind::LtEq
                | TokenKind::Gt
                | TokenKind::GtEq
                | TokenKind::Shl
                | TokenKind::Shr
                | TokenKind::Caret
                | TokenKind::Amp
        )
    }

    fn line_indent(&self, offset: u32) -> usize {
        let bytes = self.source.as_bytes();
        let pos = (offset as usize).min(bytes.len());
        let line_start = bytes[..pos].iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
        let mut indent = 0usize;
        for &byte in &bytes[line_start..pos] {
            match byte {
                b' ' => indent += 1,
                b'\t' => indent = (indent / 4 + 1) * 4,
                _ => break,
            }
        }
        indent
    }

    #[inline]
    fn is_leading_binary_continuation(&self, lhs_start: u32) -> bool {
        if self.is_unconditional_binary_continuation() {
            return true;
        }
        matches!(self.cur_kind(), TokenKind::Minus | TokenKind::PipePipe)
            && self.line_indent(self.cur_span().start) > self.line_indent(lhs_start)
    }

    /// A newline-leading binary operator may continue a value expression, but
    /// never an expression whose value is control flow (`return`, `break`,
    /// `continue`, `assert`) or a parser error. Otherwise `return` followed by
    /// an indented `-x` would silently become `return - x`.
    fn continues_binary_across_newline(&self, lhs: &Expr) -> bool {
        if matches!(
            lhs.kind,
            ExprKind::Return { .. }
                | ExprKind::Break { .. }
                | ExprKind::Continue
                | ExprKind::Assert { .. }
                | ExprKind::Error
        ) {
            return false;
        }
        self.is_leading_binary_continuation(lhs.span.start)
    }

    fn stmt_diverges(stmt: &Stmt) -> bool {
        matches!(
            &stmt.kind,
            StmtKind::Expr { expr, .. }
                if matches!(
                    expr.kind,
                    ExprKind::Return { .. } | ExprKind::Break { .. } | ExprKind::Continue
                )
        )
    }

    #[inline]
    fn at_stmt_terminator(&self) -> bool {
        matches!(self.cur_kind(), TokenKind::Semi | TokenKind::RBrace | TokenKind::Eof)
            || (self.cur_has_newline()
                && self.last_ended_stmt
                && (!self.cur_kind().is_continuation() || self.is_newline_enum_shorthand())
                && !self.is_unconditional_binary_continuation())
    }

    fn eat_term(&mut self) {
        while self.eat(&TokenKind::Semi).is_some() {}
    }

    /// Consumes `>` in a generic parameter/argument list, splitting `>>` cleanly.
    fn eat_type_gt(&mut self) -> Option<Span> {
        if let Some(span) = self.pending_gt.take() {
            self.last_ended_stmt = false;
            return Some(span);
        }
        match self.cur_kind() {
            TokenKind::Gt => Some(self.bump().span),
            TokenKind::Shr => {
                let tok = self.bump();
                let first = Span::new(tok.span.file, tok.span.start, tok.span.start.saturating_add(1));
                let second = Span::new(tok.span.file, tok.span.start.saturating_add(1), tok.span.end);
                self.pending_gt = Some(second);
                self.last_ended_stmt = false;
                Some(first)
            }
            _ => None,
        }
    }

    fn expect_type_gt(&mut self, context: &str) -> Option<Span> {
        if let Some(span) = self.eat_type_gt() {
            return Some(span);
        }
        self.error_expected(&format!("`>`{context}"));
        None
    }

    fn check_type_gt(&self) -> bool {
        self.pending_gt.is_some() || matches!(self.cur_kind(), TokenKind::Gt | TokenKind::Shr)
    }

    // -------------------------------------------------------------------------
    // Module & Attributes
    // -------------------------------------------------------------------------

    fn parse_module(&mut self) -> crate::ast::Module {
        let inner_docs = self.collect_doc_comments(true);
        let start = self.cur_span();
        let mut attrs = Vec::new();
        while self.check(&TokenKind::AtBang) {
            if let Some(attr) = self.parse_attribute(true) {
                attrs.push(attr);
            }
        }

        let mut items = Vec::new();
        while !self.at_eof() {
            if self.eat(&TokenKind::Semi).is_some() {
                continue;
            }
            let before = self.pos;
            items.push(self.parse_item());
            if self.pos == before && !self.at_eof() {
                let _ = self.bump();
            }
        }

        let span = start.merge(self.prev_span());
        crate::ast::Module {
            edition: self.edition,
            inner_docs,
            attrs,
            items,
            span,
        }
    }

    fn parse_attributes(&mut self) -> Vec<Attribute> {
        let mut attrs = Vec::new();
        while self.check(&TokenKind::At) {
            if let Some(attr) = self.parse_attribute(false) {
                attrs.push(attr);
            }
        }
        attrs
    }

    fn parse_attribute(&mut self, is_module: bool) -> Option<Attribute> {
        let marker = if is_module {
            TokenKind::AtBang
        } else {
            TokenKind::At
        };
        let at_tok = self.eat(&marker)?;
        let name = self.expect_ident(" after `@`")?;
        let mut end_span = name.span;
        let mut args = Vec::new();
        let mut has_parens = false;

        if !self.cur_has_newline() && self.eat(&TokenKind::LParen).is_some() {
            has_parens = true;
            self.delim_depth += 1;
            while !self.check(&TokenKind::RParen) && !self.at_eof() {
                let before = self.pos;
                if let Some(arg) = self.parse_attr_arg() {
                    args.push(arg);
                }
                if self.eat(&TokenKind::Comma).is_none() {
                    if !self.check(&TokenKind::RParen) && self.pos == before {
                        let _ = self.bump();
                    } else if !self.check(&TokenKind::RParen) {
                        self.error_expected("`,` or `)` in attribute arguments");
                        break;
                    }
                }
            }
            self.delim_depth = self.delim_depth.saturating_sub(1);
            if let Some(rp) = self.expect(&TokenKind::RParen, " to close attribute arguments") {
                end_span = rp.span;
            }
        }

        Some(Attribute {
            name,
            args,
            has_parens,
            span: at_tok.span.merge(end_span),
        })
    }

    fn parse_attr_arg(&mut self) -> Option<AttrArg> {
        // Spec §2.1: `AttrArg = IDENT (CmpOp | '=') Expr | Expr`
        if let TokenKind::Ident(ident_name) = self.cur_kind().clone() {
            let op = self.peek_at(1).and_then(|t| match t.kind {
                TokenKind::Eq => Some(AttrArgOp::Assign),
                TokenKind::LtEq => Some(AttrArgOp::Le),
                TokenKind::GtEq => Some(AttrArgOp::Ge),
                TokenKind::Lt => Some(AttrArgOp::Lt),
                TokenKind::Gt => Some(AttrArgOp::Gt),
                TokenKind::EqEq => Some(AttrArgOp::Eq),
                TokenKind::BangEq => Some(AttrArgOp::Ne),
                _ => None,
            });
            if let Some(op) = op {
                let id_tok = self.bump();
                let _ = self.bump();
                let value = self.parse_expr(true);
                let span = id_tok.span.merge(value.span);
                return Some(AttrArg {
                    name: Some(Ident::new(ident_name, id_tok.span)),
                    op: Some(op),
                    value,
                    span,
                });
            }
        }
        let value = self.parse_expr(true);
        let span = value.span;
        Some(AttrArg {
            name: None,
            op: None,
            value,
            span,
        })
    }

    // -------------------------------------------------------------------------
    // Items
    // -------------------------------------------------------------------------

    fn is_view_struct_start(&self) -> bool {
        matches!(self.cur_kind(), TokenKind::Ident(s) if s == "view")
            && matches!(self.peek_at(1).map(|t| &t.kind), Some(TokenKind::Struct))
    }

    fn is_item_start(&self) -> bool {
        self.is_view_struct_start()
            || matches!(
                self.cur_kind(),
                TokenKind::At
                    | TokenKind::Pub
                    | TokenKind::Mod
                    | TokenKind::Use
                    | TokenKind::Fn
                    | TokenKind::Struct
                    | TokenKind::Enum
                    | TokenKind::Trait
                    | TokenKind::Impl
                    | TokenKind::Capability
                    | TokenKind::Type
                    | TokenKind::Const
                    | TokenKind::Extern
            )
            || self.is_test_item_start()
    }

    fn parse_item(&mut self) -> Item {
        let docs = self.collect_doc_comments(false);
        let start = self.cur_span();
        let attrs = self.parse_attributes();
        let vis = if let Some(pub_tok) = self.eat(&TokenKind::Pub) {
            Visibility::Public(pub_tok.span)
        } else {
            Visibility::Private
        };

        let kind = match self.cur_kind() {
            TokenKind::Mod => ItemKind::Mod(self.parse_mod_item()),
            TokenKind::Use => ItemKind::Use(self.parse_use_item()),
            TokenKind::Fn => ItemKind::Fn(self.parse_fn_item(true)),
            TokenKind::Struct => ItemKind::Struct(self.parse_struct_item(false)),
            TokenKind::Ident(_) if self.is_view_struct_start() => {
                let _ = self.bump(); // contextual `view`
                ItemKind::Struct(self.parse_struct_item(true))
            }
            TokenKind::Enum => ItemKind::Enum(self.parse_enum_item()),
            TokenKind::Trait => ItemKind::Trait(self.parse_trait_item()),
            TokenKind::Impl => ItemKind::Impl(self.parse_impl_item()),
            TokenKind::Capability => ItemKind::Capability(self.parse_capability_item()),
            TokenKind::Type => ItemKind::TypeAlias(self.parse_type_alias_item(true)),
            TokenKind::Const => ItemKind::Const(self.parse_const_item(true)),
            TokenKind::Extern => ItemKind::Extern(self.parse_extern_item()),
            TokenKind::Test if self.is_test_item_start() => ItemKind::Test(self.parse_test_item()),
            _ => {
                let bad_span = self.cur_span();
                if matches!(self.cur_kind(), TokenKind::Error(_)) {
                    let _ = self.bump();
                } else {
                    self.error_expected("item declaration");
                    self.synchronize_item();
                }
                ItemKind::Error(bad_span.merge(self.prev_span()))
            }
        };

        let span = start.merge(self.prev_span());
        Item {
            docs,
            attrs,
            vis,
            kind,
            span,
        }
    }

    fn parse_mod_item(&mut self) -> ModItem {
        let _ = self.bump(); // `mod`
        let name = self
            .expect_ident(" after `mod`")
            .unwrap_or_else(|| Ident::new("_", self.cur_span()));
        let body = if self.eat(&TokenKind::LBrace).is_some() {
            let mut items = Vec::new();
            while !self.check(&TokenKind::RBrace) && !self.at_eof() {
                if self.eat(&TokenKind::Semi).is_some() {
                    continue;
                }
                let before = self.pos;
                items.push(self.parse_item());
                if self.pos == before && !self.at_eof() {
                    let _ = self.bump();
                }
            }
            let _ = self.expect(&TokenKind::RBrace, " to close `mod` block");
            Some(items)
        } else {
            self.eat_term();
            None
        };
        ModItem { name, body }
    }

    fn parse_import_alias(&mut self) -> Option<Ident> {
        if matches!(&self.cur().kind, TokenKind::Ident(name) if name == "as") {
            self.bump();
            return self.expect_ident(" after `as` in import");
        }
        None
    }

    fn parse_use_item(&mut self) -> UseItem {
        let _ = self.bump(); // `use`
        let start = self.cur_span();
        let mut segments = Vec::new();
        if let Some(first) = self.expect_ident(" in `use` path") {
            segments.push(PathSegment {
                span: first.span,
                ident: first,
                generics: Vec::new(),
            });
        }

        let mut suffix = None;
        while self.eat(&TokenKind::Dot).is_some() {
            if self.check(&TokenKind::LBrace) {
                suffix = Some(self.parse_use_group());
                break;
            }
            if let Some(star) = self.eat(&TokenKind::Star) {
                suffix = Some(UseSuffix::Glob(star.span));
                break;
            }
            if let Some(seg) = self.expect_ident(" in `use` path") {
                segments.push(PathSegment {
                    span: seg.span,
                    ident: seg,
                    generics: Vec::new(),
                });
            } else {
                break;
            }
        }

        let end = segments.last().map(|s| s.span).unwrap_or(start);
        let alias = if suffix.is_none() { self.parse_import_alias() } else { None };
        self.eat_term();
        UseItem {
            alias,
            path: Path {
                segments,
                span: start.merge(end),
            },
            suffix,
        }
    }

    fn parse_use_group(&mut self) -> UseSuffix {
        let _ = self.bump(); // `{`
        self.delim_depth += 1;
        let mut trees = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.at_eof() {
            let start = self.cur_span();
            let mut segments = Vec::new();
            let mut suffix = None;
            if let Some(first) = self.expect_ident(" in `use` group") {
                segments.push(first);
                while self.eat(&TokenKind::Dot).is_some() {
                    if self.check(&TokenKind::LBrace) {
                        suffix = Some(Box::new(self.parse_use_group()));
                        break;
                    }
                    if let Some(star) = self.eat(&TokenKind::Star) {
                        suffix = Some(Box::new(UseSuffix::Glob(star.span)));
                        break;
                    }
                    if let Some(next) = self.expect_ident(" in `use` tree") {
                        segments.push(next);
                    } else {
                        break;
                    }
                }
                let alias = if suffix.is_none() { self.parse_import_alias() } else { None };
                trees.push(UseTree {
                    alias,
                    segments,
                    suffix,
                    span: start.merge(self.prev_span()),
                });
            } else {
                let _ = self.bump();
            }
            if self.eat(&TokenKind::Comma).is_none() && !self.check(&TokenKind::RBrace) {
                break;
            }
        }
        self.delim_depth = self.delim_depth.saturating_sub(1);
        let _ = self.expect(&TokenKind::RBrace, " to close `use` group");
        UseSuffix::Group(trees)
    }

    fn parse_fn_item(&mut self, require_body: bool) -> FnItem {
        let sig = self.parse_fn_sig();
        let body = if self.check(&TokenKind::LBrace) {
            Some(self.parse_block())
        } else {
            if require_body {
                self.error_expected("function body `{ ... }`");
            }
            self.eat_term();
            None
        };
        FnItem {
            name: sig.name,
            generics: sig.generics,
            params: sig.params,
            ret: sig.ret,
            from_clause: sig.from_clause,
            needs: sig.needs,
            where_clause: sig.where_clause,
            body,
        }
    }

    fn parse_fn_sig(&mut self) -> FnSig {
        let _ = self.expect(&TokenKind::Fn, " to start function signature");
        let name = self
            .expect_ident(" for function name")
            .unwrap_or_else(|| Ident::new("_", self.cur_span()));
        let generics = self.parse_optional_generic_params();
        let params = self.parse_param_list();

        let ret = if self.eat(&TokenKind::Arrow).is_some() {
            let ret_attrs = self.parse_attributes();
            let inner = self.parse_type();
            if ret_attrs.is_empty() {
                Some(inner)
            } else {
                let span = ret_attrs[0].span.merge(inner.span);
                Some(TypeExpr {
                    kind: TypeKind::Attributed {
                        attrs: ret_attrs,
                        inner: Box::new(inner),
                    },
                    span,
                })
            }
        } else {
            None
        };

        let from_clause = if ret.is_some()
            && matches!(self.cur_kind(), TokenKind::Ident(s) if s == "from")
        {
            Some(self.parse_from_clause(false))
        } else {
            None
        };

        let needs = if self.check(&TokenKind::Uses) {
            Some(self.parse_needs_clause())
        } else {
            None
        };

        let where_clause = if self.check(&TokenKind::Where) {
            Some(self.parse_where_clause())
        } else {
            None
        };

        FnSig {
            name,
            generics,
            params,
            ret,
            from_clause,
            needs,
            where_clause,
        }
    }

    fn parse_from_clause(&mut self, in_param: bool) -> FromClause {
        let start = self.bump().span; // contextual `from`
        let mut sources = Vec::new();
        loop {
            match self.cur_kind().clone() {
                TokenKind::SelfLower => {
                    let tok = self.bump();
                    sources.push(Ident::new("self", tok.span));
                }
                TokenKind::Ident(name) => {
                    let tok = self.bump();
                    sources.push(Ident::new(name, tok.span));
                }
                _ => {
                    if sources.is_empty() {
                        self.error_expected("parameter name after `from`");
                    }
                    break;
                }
            }
            if !self.check(&TokenKind::Comma) {
                break;
            }
            if in_param {
                let next_is_param = matches!(
                    self.peek_at(1).map(|t| &t.kind),
                    Some(TokenKind::Mut | TokenKind::Take | TokenKind::At | TokenKind::RParen)
                ) || matches!(self.peek_at(2).map(|t| &t.kind), Some(TokenKind::Colon));
                if next_is_param {
                    break;
                }
            }
            let _ = self.bump(); // `,`
            if matches!(
                self.cur_kind(),
                TokenKind::LBrace
                    | TokenKind::Uses
                    | TokenKind::Where
                    | TokenKind::Semi
                    | TokenKind::Eq
                    | TokenKind::RParen
                    | TokenKind::Eof
            ) {
                break;
            }
        }
        let end = sources.last().map_or(start, |id| id.span);
        FromClause {
            sources,
            span: start.merge(end),
        }
    }

    fn parse_needs_clause(&mut self) -> NeedsClause {
        let start = self.bump().span; // `uses`
        let _ = self.expect(&TokenKind::LBrace, " after `uses`");
        self.delim_depth += 1;
        let mut capabilities = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.at_eof() {
            let before = self.pos;
            if let Some(path) = self.parse_path(false) {
                capabilities.push(path);
            }
            if self.eat(&TokenKind::Comma).is_none() && !self.check(&TokenKind::RBrace) {
                if self.pos == before {
                    let _ = self.bump();
                } else {
                    self.error_expected("`,` or `}` in `uses` clause");
                    break;
                }
            }
        }
        self.delim_depth = self.delim_depth.saturating_sub(1);
        let end = self
            .expect(&TokenKind::RBrace, " to close `uses` clause")
            .map(|t| t.span)
            .unwrap_or_else(|| self.prev_span());
        NeedsClause {
            capabilities,
            span: start.merge(end),
        }
    }

    fn parse_optional_generic_params(&mut self) -> Vec<GenericParam> {
        if !self.eat(&TokenKind::Lt).is_some() {
            return Vec::new();
        }
        self.delim_depth += 1;
        let mut params = Vec::new();
        while !self.check_type_gt() && !self.at_eof() {
            let before = self.pos;
            let start = self.cur_span();
            if self.eat(&TokenKind::Const).is_some() {
                if let Some(name) = self.expect_ident(" for const generic parameter") {
                    let _ = self.expect(&TokenKind::Colon, " after const generic parameter name");
                    let ty = self.parse_type();
                    let default = if self.eat(&TokenKind::Eq).is_some() {
                        Some(self.parse_expr(false))
                    } else {
                        None
                    };
                    let span = start.merge(self.prev_span());
                    params.push(GenericParam::Const {
                        name,
                        ty,
                        default,
                        span,
                    });
                }
            } else if let Some(name) = self.expect_ident(" for generic parameter") {
                let bounds = if self.eat(&TokenKind::Colon).is_some() {
                    self.parse_trait_bounds()
                } else {
                    Vec::new()
                };
                let default = if self.eat(&TokenKind::Eq).is_some() {
                    Some(self.parse_type())
                } else {
                    None
                };
                let span = start.merge(self.prev_span());
                params.push(GenericParam::Type {
                    name,
                    bounds,
                    default,
                    span,
                });
            }
            if self.eat(&TokenKind::Comma).is_none() && !self.check_type_gt() {
                if self.pos == before {
                    let _ = self.bump();
                } else {
                    self.error_expected("`,` or `>` in generic parameter list");
                    break;
                }
            }
        }
        self.delim_depth = self.delim_depth.saturating_sub(1);
        let _ = self.expect_type_gt(" to close generic parameters");
        params
    }

    fn parse_trait_bounds(&mut self) -> Vec<TypeExpr> {
        let mut bounds = Vec::new();
        bounds.push(self.parse_path_type());
        while self.eat(&TokenKind::Plus).is_some() {
            bounds.push(self.parse_path_type());
        }
        bounds
    }

    fn parse_where_clause(&mut self) -> WhereClause {
        let start = self.bump().span; // `where`
        let mut predicates = Vec::new();
        loop {
            if self.check(&TokenKind::LBrace)
                || self.check(&TokenKind::Semi)
                || self.at_eof()
            {
                break;
            }
            let pred_start = self.cur_span();
            let ty = self.parse_path_type();
            if self.eat(&TokenKind::Colon).is_some() {
                let bounds = self.parse_trait_bounds();
                let span = pred_start.merge(self.prev_span());
                predicates.push(WherePredicate::TypeBound { ty, bounds, span });
            } else {
                self.error_expected("`:` after type parameter in `where` clause");
                break;
            }
            if self.eat(&TokenKind::Comma).is_none() {
                break;
            }
        }
        WhereClause {
            span: start.merge(self.prev_span()),
            predicates,
        }
    }

    fn parse_param_list(&mut self) -> Vec<Param> {
        if self.expect(&TokenKind::LParen, " for parameter list").is_none() {
            return Vec::new();
        }
        self.delim_depth += 1;
        // A nonempty list often has one element. Avoid reserving four large nodes.
        let mut params = Vec::with_capacity(usize::from(!self.check(&TokenKind::RParen)));
        while !self.check(&TokenKind::RParen) && !self.at_eof() {
            let before = self.pos;
            let start = self.cur_span();
            let attrs = self.parse_attributes();
            let mode = if self.eat(&TokenKind::Mut).is_some() {
                ParamMode::Mut
            } else if self.is_take_mode_prefix(true) {
                let _ = self.bump();
                ParamMode::Take
            } else {
                ParamMode::Read
            };

            if let Some(self_tok) = self.eat(&TokenKind::SelfLower) {
                let ty = if self.eat(&TokenKind::Colon).is_some() {
                    Some(self.parse_type())
                } else {
                    None
                };
                params.push(Param {
                    attrs,
                    mode,
                    is_self: true,
                    name: Ident::new("self", self_tok.span),
                    ty,
                    from_clause: None,
                    refinement: None,
                    default: None,
                    span: start.merge(self.prev_span()),
                });
            } else if let Some(name) = self.expect_ident(" for parameter name") {
                let ty = if self.expect(&TokenKind::Colon, " after parameter name").is_some() {
                    Some(self.parse_type())
                } else {
                    Some(TypeExpr {
                        kind: TypeKind::Error,
                        span: self.cur_span(),
                    })
                };
                let from_clause = if matches!(self.cur_kind(), TokenKind::Ident(s) if s == "from") {
                    Some(self.parse_from_clause(true))
                } else {
                    None
                };
                let refinement = if self.eat(&TokenKind::Where).is_some() {
                    Some(self.parse_expr(false))
                } else {
                    None
                };
                let default = if self.eat(&TokenKind::Eq).is_some() {
                    Some(self.parse_expr(true))
                } else {
                    None
                };
                params.push(Param {
                    attrs,
                    mode,
                    is_self: false,
                    name,
                    ty,
                    from_clause,
                    refinement,
                    default,
                    span: start.merge(self.prev_span()),
                });
            }

            if self.eat(&TokenKind::Comma).is_none() && !self.check(&TokenKind::RParen) {
                if self.pos == before {
                    let _ = self.bump();
                } else {
                    self.error_expected("`,` or `)` in parameter list");
                    break;
                }
            }
        }
        self.delim_depth = self.delim_depth.saturating_sub(1);
        let _ = self.expect(&TokenKind::RParen, " to close parameter list");
        params
    }

    fn parse_struct_item(&mut self, is_view: bool) -> StructItem {
        let _ = self.bump(); // `struct`
        let name = self
            .expect_ident(" after `struct`")
            .unwrap_or_else(|| Ident::new("_", self.cur_span()));
        let generics = self.parse_optional_generic_params();
        let where_clause = if self.check(&TokenKind::Where) {
            Some(self.parse_where_clause())
        } else {
            None
        };

        let body = if self.check(&TokenKind::LBrace) {
            StructBody::Named(self.parse_struct_fields())
        } else if self.eat(&TokenKind::LParen).is_some() {
            self.delim_depth += 1;
            let fields = self.parse_tuple_fields();
            self.delim_depth = self.delim_depth.saturating_sub(1);
            let _ = self.expect(&TokenKind::RParen, " to close tuple struct fields");
            self.eat_term();
            StructBody::Tuple(fields)
        } else {
            self.eat_term();
            StructBody::Unit
        };

        StructItem {
            is_view,
            name,
            generics,
            where_clause,
            body,
        }
    }

    fn parse_struct_fields(&mut self) -> Vec<StructField> {
        let _ = self.expect(&TokenKind::LBrace, " to open struct fields");
        let mut fields = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.at_eof() {
            let before = self.pos;
            let docs = self.collect_doc_comments(false);
            let start = self.cur_span();
            let attrs = self.parse_attributes();
            let vis = if let Some(p) = self.eat(&TokenKind::Pub) {
                Visibility::Public(p.span)
            } else {
                Visibility::Private
            };
            let name = self.expect_ident(" for struct field").or_else(|| {
                let span = self.cur_span();
                let word = self
                    .source
                    .get(span.start as usize..span.end as usize)
                    .filter(|w| TokenKind::keyword(w).is_some())?;
                matches!(self.peek_at(1).map(|t| &t.kind), Some(TokenKind::Colon)).then(|| {
                    let word = word.to_owned();
                    let tok = self.bump();
                    Ident::new(word, tok.span)
                })
            });
            if let Some(name) = name {
                let _ = self.expect(&TokenKind::Colon, " after field name");
                let ty = self.parse_type();
                let refinement = if self.eat(&TokenKind::Where).is_some() {
                    Some(self.parse_expr(false))
                } else {
                    None
                };
                let default = if self.eat(&TokenKind::Eq).is_some() {
                    Some(self.parse_expr(true))
                } else {
                    None
                };
                fields.push(StructField {
                    docs,
                    attrs,
                    vis,
                    name,
                    ty,
                    refinement,
                    default,
                    span: start.merge(self.prev_span()),
                });
            }
            if self.pos == before && !self.at_eof() {
                let _ = self.bump();
                continue;
            }
            if !self.eat_field_sep() && !self.check(&TokenKind::RBrace) {
                self.error_expected("`,` or newline between struct fields");
                break;
            }
        }
        let _ = self.expect(&TokenKind::RBrace, " to close struct fields");
        fields
    }

    fn parse_tuple_fields(&mut self) -> Vec<TupleField> {
        let mut fields = Vec::new();
        while !self.check(&TokenKind::RParen) && !self.at_eof() {
            let before = self.pos;
            let start = self.cur_span();
            let attrs = self.parse_attributes();
            let vis = if let Some(p) = self.eat(&TokenKind::Pub) {
                Visibility::Public(p.span)
            } else {
                Visibility::Private
            };
            let ty = self.parse_type();
            let span = start.merge(ty.span);
            fields.push(TupleField {
                attrs,
                vis,
                ty,
                span,
            });
            if self.eat(&TokenKind::Comma).is_none() && !self.check(&TokenKind::RParen) {
                if self.pos == before {
                    let _ = self.bump();
                } else {
                    self.error_expected("`,` or `)` in tuple field list");
                    break;
                }
            }
        }
        fields
    }

    fn eat_field_sep(&mut self) -> bool {
        if self.eat(&TokenKind::Comma).is_some() {
            return true;
        }
        self.cur_has_newline()
    }

    fn parse_enum_item(&mut self) -> EnumItem {
        let _ = self.bump(); // `enum`
        let name = self
            .expect_ident(" after `enum`")
            .unwrap_or_else(|| Ident::new("_", self.cur_span()));
        let generics = self.parse_optional_generic_params();
        let where_clause = if self.check(&TokenKind::Where) {
            Some(self.parse_where_clause())
        } else {
            None
        };
        let _ = self.expect(&TokenKind::LBrace, " to open enum body");
        let mut variants = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.at_eof() {
            let before = self.pos;
            let docs = self.collect_doc_comments(false);
            let start = self.cur_span();
            let attrs = self.parse_attributes();
            if let Some(vname) = self.expect_ident(" for enum variant") {
                let kind = if !self.cur_has_newline() && self.eat(&TokenKind::LParen).is_some() {
                    self.delim_depth += 1;
                    let fields = self.parse_tuple_fields();
                    self.delim_depth = self.delim_depth.saturating_sub(1);
                    let _ = self.expect(&TokenKind::RParen, " to close tuple variant");
                    EnumVariantKind::Tuple(fields)
                } else if !self.cur_has_newline() && self.check(&TokenKind::LBrace) {
                    EnumVariantKind::Struct(self.parse_struct_fields())
                } else {
                    EnumVariantKind::Unit
                };
                let discriminant = if self.eat(&TokenKind::Eq).is_some() {
                    Some(self.parse_expr(true))
                } else {
                    None
                };
                variants.push(EnumVariant {
                    docs,
                    attrs,
                    name: vname,
                    kind,
                    discriminant,
                    span: start.merge(self.prev_span()),
                });
            }
            if self.pos == before && !self.at_eof() {
                let _ = self.bump();
                continue;
            }
            if !self.eat_field_sep() && !self.check(&TokenKind::RBrace) {
                self.error_expected("`,` or newline between enum variants");
                break;
            }
        }
        let _ = self.expect(&TokenKind::RBrace, " to close enum body");
        EnumItem {
            name,
            generics,
            where_clause,
            variants,
        }
    }

    fn parse_trait_item(&mut self) -> TraitItem {
        let _ = self.bump(); // `trait`
        let name = self
            .expect_ident(" after `trait`")
            .unwrap_or_else(|| Ident::new("_", self.cur_span()));
        let generics = self.parse_optional_generic_params();
        let supertraits = if self.eat(&TokenKind::Colon).is_some() {
            self.parse_trait_bounds()
        } else {
            Vec::new()
        };
        let where_clause = if self.check(&TokenKind::Where) {
            Some(self.parse_where_clause())
        } else {
            None
        };
        let _ = self.expect(&TokenKind::LBrace, " to open trait body");
        let mut items = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.at_eof() {
            if self.eat(&TokenKind::Semi).is_some() {
                continue;
            }
            let before = self.pos;
            let docs = self.collect_doc_comments(false);
            let start = self.cur_span();
            let attrs = self.parse_attributes();
            let vis = if let Some(p) = self.eat(&TokenKind::Pub) {
                Visibility::Public(p.span)
            } else {
                Visibility::Private
            };
            let kind = match self.cur_kind() {
                TokenKind::Fn => ItemKind::Fn(self.parse_fn_item(false)),
                TokenKind::Type => ItemKind::TypeAlias(self.parse_type_alias_item(false)),
                TokenKind::Const => ItemKind::Const(self.parse_const_item(false)),
                _ => {
                    self.error_expected("trait item (`fn`, `type`, or `const`)");
                    self.synchronize_item();
                    ItemKind::Error(start.merge(self.prev_span()))
                }
            };
            items.push(Item {
                docs,
                attrs,
                vis,
                kind,
                span: start.merge(self.prev_span()),
            });
            if self.pos == before && !self.at_eof() {
                let _ = self.bump();
            }
        }
        let _ = self.expect(&TokenKind::RBrace, " to close trait body");
        TraitItem {
            name,
            generics,
            supertraits,
            where_clause,
            items,
        }
    }

    fn parse_impl_item(&mut self) -> ImplItem {
        let _ = self.bump(); // `impl`
        let generics = self.parse_optional_generic_params();
        let first = self.parse_type();
        let (trait_ref, target) = if self.eat_contextual_kw("for") {
            (Some(first), self.parse_type())
        } else {
            (None, first)
        };
        let where_clause = if self.check(&TokenKind::Where) {
            Some(self.parse_where_clause())
        } else {
            None
        };
        let _ = self.expect(&TokenKind::LBrace, " to open `impl` body");
        let mut items = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.at_eof() {
            if self.eat(&TokenKind::Semi).is_some() {
                continue;
            }
            let before = self.pos;
            items.push(self.parse_item());
            if self.pos == before && !self.at_eof() {
                let _ = self.bump();
            }
        }
        let _ = self.expect(&TokenKind::RBrace, " to close `impl` body");
        ImplItem {
            generics,
            trait_ref,
            target,
            where_clause,
            items,
        }
    }

    fn eat_contextual_kw(&mut self, kw: &str) -> bool {
        if kw == "for" && self.check(&TokenKind::For) {
            let _ = self.bump();
            return true;
        }
        false
    }

    fn parse_capability_item(&mut self) -> CapabilityItem {
        let _ = self.bump(); // `capability`
        let name = self
            .expect_ident(" after `capability`")
            .unwrap_or_else(|| Ident::new("_", self.cur_span()));
        let _ = self.expect(&TokenKind::LBrace, " to open `capability` body");
        let mut items = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.at_eof() {
            if self.eat(&TokenKind::Semi).is_some() {
                continue;
            }
            let before = self.pos;
            let docs = self.collect_doc_comments(false);
            let start = self.cur_span();
            let attrs = self.parse_attributes();
            if self.check(&TokenKind::Fn) {
                let fn_item = self.parse_fn_item(false);
                items.push(Item {
                    docs,
                    attrs,
                    vis: Visibility::Private,
                    kind: ItemKind::Fn(fn_item),
                    span: start.merge(self.prev_span()),
                });
            } else {
                self.error_expected("capability operation signature (`fn ...`)");
                if self.pos == before {
                    let _ = self.bump();
                }
            }
        }
        let _ = self.expect(&TokenKind::RBrace, " to close `capability` body");
        CapabilityItem { name, items }
    }

    fn parse_type_alias_item(&mut self, require_eq: bool) -> TypeAliasItem {
        let _ = self.bump(); // `type`
        let name = self
            .expect_ident(" after `type`")
            .unwrap_or_else(|| Ident::new("_", self.cur_span()));
        let generics = self.parse_optional_generic_params();
        let bounds = if self.eat(&TokenKind::Colon).is_some() {
            self.parse_trait_bounds()
        } else {
            Vec::new()
        };
        let where_clause = if self.check(&TokenKind::Where) {
            Some(self.parse_where_clause())
        } else {
            None
        };
        let ty = if self.eat(&TokenKind::Eq).is_some() {
            Some(self.parse_type())
        } else {
            if require_eq {
                self.error_expected("`=` in type alias");
            }
            None
        };
        self.eat_term();
        TypeAliasItem {
            name,
            generics,
            bounds,
            where_clause,
            ty,
        }
    }

    fn parse_const_item(&mut self, require_value: bool) -> ConstItem {
        let _ = self.bump(); // `const`
        let name = self
            .expect_ident(" after `const`")
            .unwrap_or_else(|| Ident::new("_", self.cur_span()));
        let _ = self.expect(&TokenKind::Colon, " after constant name");
        let ty = self.parse_type();
        let value = if self.eat(&TokenKind::Eq).is_some() {
            Some(self.parse_expr(true))
        } else {
            if require_value {
                self.error_expected("`=` in `const` declaration");
            }
            None
        };
        self.eat_term();
        ConstItem { name, ty, value }
    }

    fn parse_extern_item(&mut self) -> ExternItem {
        let _ = self.bump(); // `extern`
        let abi = match self.cur_kind().clone() {
            TokenKind::String(s) => {
                let _ = self.bump();
                Some(s)
            }
            _ => None,
        };
        if self.eat(&TokenKind::LBrace).is_some() {
            let mut items = Vec::new();
            while !self.check(&TokenKind::RBrace) && !self.at_eof() {
                if self.eat(&TokenKind::Semi).is_some() {
                    continue;
                }
                let before = self.pos;
                let docs = self.collect_doc_comments(false);
                let start = self.cur_span();
                let attrs = self.parse_attributes();
                let vis = if let Some(p) = self.eat(&TokenKind::Pub) {
                    Visibility::Public(p.span)
                } else {
                    Visibility::Private
                };
                if self.check(&TokenKind::Fn) {
                    let fn_item = self.parse_fn_item(false);
                    items.push(Item {
                        docs,
                        attrs,
                        vis,
                        kind: ItemKind::Fn(fn_item),
                        span: start.merge(self.prev_span()),
                    });
                } else {
                    self.error_expected("`fn` declaration inside `extern` block");
                    if self.pos == before {
                        let _ = self.bump();
                    }
                }
            }
            let _ = self.expect(&TokenKind::RBrace, " to close `extern` block");
            ExternItem {
                abi,
                items,
                is_block: true,
            }
        } else {
            let start = self.cur_span();
            let fn_item = self.parse_fn_item(false);
            let span = start.merge(self.prev_span());
            ExternItem {
                abi,
                items: vec![Item {
                    docs: Vec::new(),
                    attrs: Vec::new(),
                    vis: Visibility::Private,
                    kind: ItemKind::Fn(fn_item),
                    span,
                }],
                is_block: false,
            }
        }
    }

    fn parse_test_item(&mut self) -> TestItem {
        let _ = self.bump(); // `test`
        let (name, name_span) = match self.cur_kind().clone() {
            TokenKind::String(s) => {
                let tok = self.bump();
                (s, tok.span)
            }
            TokenKind::RawString { value, .. } => {
                let tok = self.bump();
                (value, tok.span)
            }
            _ => {
                self.error_expected("string literal name after `test`");
                (String::new(), self.cur_span())
            }
        };
        let forall = self.check(&TokenKind::LParen);
        let params = if forall {
            self.parse_test_forall_params()
        } else {
            Vec::new()
        };
        let needs = if self.check(&TokenKind::Uses) {
            Some(self.parse_needs_clause())
        } else {
            None
        };
        let replay = if matches!(self.cur_kind(), TokenKind::Ident(id) if id == "replay") {
            let keyword = self.bump().span;
            let caps = needs.as_ref().map(|n| n.capabilities.as_slice());
            if forall || !matches!(caps, Some([cap]) if cap.as_ident().is_some_and(|id| id.name == "Clock")) {
                self.error_msg("E0101", "`replay` requires a plain test with exactly `uses { Clock }`", keyword);
            }
            self.parse_test_fixture("replay")
        } else {
            None
        };
        let releases = if matches!(self.cur_kind(), TokenKind::Ident(id) if id == "releases") {
            let keyword = self.bump().span;
            if forall {
                self.error_msg("E0101", "`releases` requires a plain test without `forall`", keyword);
            }
            self.parse_test_fixture("releases")
        } else {
            None
        };
        let body = self.parse_block();
        TestItem {
            name,
            name_span,
            params,
            needs,
            replay,
            releases,
            body,
        }
    }

    fn parse_test_fixture(&mut self, clause: &str) -> Option<String> {
        match self.cur_kind().clone() {
            TokenKind::String(value) | TokenKind::RawString { value, .. } => {
                self.bump();
                Some(value)
            }
            _ => {
                self.error_expected(&format!("string literal after `{clause}`"));
                None
            }
        }
    }

    fn parse_test_forall_params(&mut self) -> Vec<TestParam> {
        let _ = self.bump(); // `(`
        let mut params = Vec::new();
        match self.cur_kind() {
            TokenKind::Ident(s) if s == "forall" => {
                let _ = self.bump();
            }
            _ => {
                self.error_expected("`forall` after `(` in test declaration");
            }
        }
        while !self.check(&TokenKind::RParen) && !self.at_eof() {
            let pstart = self.cur_span();
            let Some(name) = self.expect_ident("property test parameter name") else {
                break;
            };
            let _ = self.expect(&TokenKind::Colon, "`:` after property test parameter name");
            let ty = self.parse_type();
            let span = pstart.merge(ty.span);
            params.push(TestParam { name, ty, span });
            if self.eat(&TokenKind::Comma).is_none() {
                break;
            }
        }
        let _ = self.expect(&TokenKind::RParen, "`)` after property test parameter list");
        params
    }

    // -------------------------------------------------------------------------
    // Paths & Types
    // -------------------------------------------------------------------------

    fn parse_path(&mut self, allow_type_args: bool) -> Option<Path> {
        let start = self.cur_span();
        let first_ident = if let Some(s) = Self::contextual_ident_name(self.cur_kind()).map(str::to_owned) {
            Ident::new(s, self.bump().span)
        } else if matches!(self.cur_kind(), TokenKind::SelfUpper) {
            Ident::new("Self", self.bump().span)
        } else {
            self.error_expected("path identifier");
            return None;
        };
        let mut segments = Vec::with_capacity(1);
        let first_generics = if allow_type_args && self.check(&TokenKind::Lt) {
            self.parse_type_args()
        } else {
            Vec::new()
        };
        let mut end = self.prev_span();
        segments.push(PathSegment {
            span: first_ident.span.merge(end),
            ident: first_ident,
            generics: first_generics,
        });

        while self.check(&TokenKind::Dot) {
            let next_is_ident = self
                .peek_at(1)
                .is_some_and(|t| matches!(t.kind, TokenKind::Ident(_)));
            if !next_is_ident {
                break;
            }
            let _ = self.bump(); // `.`
            let ident = self.expect_ident(" after `.` in path")?;
            let generics = if allow_type_args && self.check(&TokenKind::Lt) {
                self.parse_type_args()
            } else {
                Vec::new()
            };
            end = self.prev_span();
            segments.push(PathSegment {
                span: ident.span.merge(end),
                ident,
                generics,
            });
        }

        Some(Path {
            segments,
            span: start.merge(end),
        })
    }

    fn parse_type_args(&mut self) -> Vec<GenericArg> {
        if self.eat(&TokenKind::Lt).is_none() {
            return Vec::new();
        }
        self.delim_depth += 1;
        let mut args = Vec::new();
        while !self.check_type_gt() && !self.at_eof() {
            let before = self.pos;
            let arg = if self.looks_like_const_generic_arg() {
                GenericArg::Const(self.parse_expr_bp(9, false))
            } else {
                GenericArg::Type(self.parse_type())
            };
            args.push(arg);
            if self.eat(&TokenKind::Comma).is_none() && !self.check_type_gt() {
                if self.pos == before {
                    let _ = self.bump();
                } else {
                    self.error_expected("`,` or `>` in generic arguments");
                    break;
                }
            }
        }
        self.delim_depth = self.delim_depth.saturating_sub(1);
        let _ = self.expect_type_gt(" to close generic arguments");
        args
    }

    fn looks_like_const_generic_arg(&self) -> bool {
        matches!(
            self.cur_kind(),
            TokenKind::Int { .. }
                | TokenKind::True
                | TokenKind::False
                | TokenKind::Minus
                | TokenKind::LBrace
        )
    }

    fn parse_path_type(&mut self) -> TypeExpr {
        let start = self.cur_span();
        if let Some(path) = self.parse_path(true) {
            let span = path.span;
            TypeExpr {
                kind: TypeKind::Path(path),
                span,
            }
        } else {
            TypeExpr {
                kind: TypeKind::Error,
                span: start,
            }
        }
    }

    fn starts_view_target(&self) -> bool {
        let Some(next) = self.peek_at(1) else {
            return false;
        };
        if next.has_newline_before {
            return false;
        }
        matches!(
            &next.kind,
            TokenKind::Ident(name) if name != "from"
        ) || matches!(
            next.kind,
            TokenKind::SelfUpper | TokenKind::LParen | TokenKind::LBracket | TokenKind::Fn | TokenKind::Mut
        )
    }

    fn parse_view_type(&mut self, qualifier: &'static str) -> TypeExpr {
        let qual_span = self.bump().span;
        let inner = self.parse_type();
        let span = qual_span.merge(inner.span);
        TypeExpr {
            kind: TypeKind::Path(Path {
                segments: vec![PathSegment {
                    ident: Ident::new(qualifier, qual_span),
                    generics: vec![GenericArg::Type(inner)],
                    span,
                }],
                span,
            }),
            span,
        }
    }

    fn parse_type(&mut self) -> TypeExpr {
        if !self.enter_recursion() {
            return TypeExpr {
                kind: TypeKind::Error,
                span: self.cur_span(),
            };
        }
        let start = self.cur_span();
        let ty = match self.cur_kind() {
            TokenKind::Mut if self.starts_view_target() => self.parse_view_type("mut"),
            TokenKind::Ident(s) if s == "view" && self.starts_view_target() => {
                self.parse_view_type("view")
            }
            TokenKind::Ident(s) if s == "dyn" && self.starts_view_target() => {
                self.parse_view_type("dyn")
            }
            TokenKind::Ident(s) if s == "stored" && self.starts_view_target() => {
                self.parse_view_type("stored")
            }
            TokenKind::Ident(s)
                if matches!(s.as_str(), "Fn" | "FnMut" | "FnOnce")
                    && self.peek_at(1).is_some_and(|t| t.kind == TokenKind::LParen) =>
            {
                let kind_name = s.clone();
                let name_span = self.bump().span;
                let _ = self.expect(&TokenKind::LParen, " in closure type");
                self.delim_depth += 1;
                let mut params = Vec::new();
                while !self.check(&TokenKind::RParen) && !self.at_eof() {
                    let p_start = self.cur_span();
                    let mode = if self.eat(&TokenKind::Mut).is_some() {
                        ParamMode::Mut
                    } else if self.eat(&TokenKind::Take).is_some() {
                        ParamMode::Take
                    } else {
                        ParamMode::Read
                    };
                    let ty = self.parse_type();
                    let p_span = p_start.merge(ty.span);
                    params.push(FnTypeParam { mode, ty, span: p_span });
                    if self.eat(&TokenKind::Comma).is_none() && !self.check(&TokenKind::RParen) {
                        self.error_expected("`,` or `)` in closure type");
                        break;
                    }
                }
                self.delim_depth = self.delim_depth.saturating_sub(1);
                let rp_span = self
                    .expect(&TokenKind::RParen, " to close closure type")
                    .map(|t| t.span)
                    .unwrap_or_else(|| self.prev_span());
                let ret = if self.eat(&TokenKind::Arrow).is_some() {
                    Some(Box::new(self.parse_type()))
                } else {
                    None
                };
                let end = ret.as_ref().map_or(rp_span, |r| r.span);
                let span = start.merge(end);
                let fn_te = TypeExpr {
                    kind: TypeKind::Fn { params, ret, needs: None },
                    span,
                };
                TypeExpr {
                    kind: TypeKind::Path(Path {
                        segments: vec![PathSegment {
                            ident: Ident::new(kind_name, name_span),
                            generics: vec![GenericArg::Type(fn_te)],
                            span,
                        }],
                        span,
                    }),
                    span,
                }
            }
            TokenKind::LParen => {
                let _ = self.bump();
                self.delim_depth += 1;
                let mut elems = Vec::new();
                let mut trailing_comma = false;
                while !self.check(&TokenKind::RParen) && !self.at_eof() {
                    let before = self.pos;
                    elems.push(self.parse_type());
                    if self.eat(&TokenKind::Comma).is_some() {
                        trailing_comma = true;
                    } else {
                        trailing_comma = false;
                        if !self.check(&TokenKind::RParen) && self.pos == before {
                            let _ = self.bump();
                        } else if !self.check(&TokenKind::RParen) {
                            self.error_expected("`,` or `)` in tuple type");
                            break;
                        }
                    }
                }
                self.delim_depth = self.delim_depth.saturating_sub(1);
                let end = self
                    .expect(&TokenKind::RParen, " to close tuple type")
                    .map(|t| t.span)
                    .unwrap_or_else(|| self.prev_span());
                if elems.len() == 1 && !trailing_comma {
                    elems.pop().unwrap_or(TypeExpr {
                        kind: TypeKind::Error,
                        span: start.merge(end),
                    })
                } else {
                    TypeExpr {
                        kind: TypeKind::Tuple(elems),
                        span: start.merge(end),
                    }
                }
            }
            TokenKind::LBracket => {
                let _ = self.bump();
                self.delim_depth += 1;
                let elem = self.parse_type();
                let kind = if self.eat(&TokenKind::Semi).is_some() {
                    let len = self.parse_expr(false);
                    TypeKind::Array {
                        elem: Box::new(elem),
                        len: Box::new(len),
                    }
                } else {
                    TypeKind::Slice(Box::new(elem))
                };
                self.delim_depth = self.delim_depth.saturating_sub(1);
                let end = self
                    .expect(&TokenKind::RBracket, " to close array/slice type")
                    .map(|t| t.span)
                    .unwrap_or_else(|| self.prev_span());
                TypeExpr {
                    kind,
                    span: start.merge(end),
                }
            }
            TokenKind::Fn => {
                let _ = self.bump();
                let _ = self.expect(&TokenKind::LParen, " in `fn` type");
                self.delim_depth += 1;
                let mut params = Vec::new();
                while !self.check(&TokenKind::RParen) && !self.at_eof() {
                    let before = self.pos;
                    let p_start = self.cur_span();
                    let mode = if self.eat(&TokenKind::Mut).is_some() {
                        ParamMode::Mut
                    } else if self.eat(&TokenKind::Take).is_some() {
                        ParamMode::Take
                    } else {
                        ParamMode::Read
                    };
                    let ty = self.parse_type();
                    let p_span = p_start.merge(ty.span);
                    params.push(FnTypeParam {
                        mode,
                        ty,
                        span: p_span,
                    });
                    if self.eat(&TokenKind::Comma).is_none() && !self.check(&TokenKind::RParen) {
                        if self.pos == before {
                            let _ = self.bump();
                        } else {
                            self.error_expected("`,` or `)` in `fn` type");
                            break;
                        }
                    }
                }
                self.delim_depth = self.delim_depth.saturating_sub(1);
                let _ = self.expect(&TokenKind::RParen, " to close `fn` type parameters");
                let ret = if self.eat(&TokenKind::Arrow).is_some() {
                    Some(Box::new(self.parse_type()))
                } else {
                    None
                };
                let needs = if self.check(&TokenKind::Uses) {
                    Some(self.parse_needs_clause())
                } else {
                    None
                };
                TypeExpr {
                    kind: TypeKind::Fn { params, ret, needs },
                    span: start.merge(self.prev_span()),
                }
            }
            TokenKind::Underscore => {
                let tok = self.bump();
                TypeExpr {
                    kind: TypeKind::Infer,
                    span: tok.span,
                }
            }
            TokenKind::Ident(_) | TokenKind::SelfUpper => self.parse_path_type(),
            _ => {
                self.error_expected("type");
                if matches!(self.cur_kind(), TokenKind::Error(_)) {
                    let _ = self.bump();
                }
                TypeExpr {
                    kind: TypeKind::Error,
                    span: start,
                }
            }
        };
        self.exit_recursion();
        ty
    }

    // -------------------------------------------------------------------------
    // Blocks & Statements
    // -------------------------------------------------------------------------

    fn parse_block(&mut self) -> Block {
        let start = self.cur_span();
        if !self.enter_recursion() {
            return Block {
                stmts: Vec::new(),
                tail: None,
                span: start,
            };
        }
        if self.expect(&TokenKind::LBrace, " to open block").is_none() {
            self.exit_recursion();
            return Block {
                stmts: Vec::new(),
                tail: None,
                span: start,
            };
        }
        let saved_delim = self.delim_depth;
        self.delim_depth = 0;

        let mut stmts = Vec::new();
        let mut tail = None;

        while !self.check(&TokenKind::RBrace) && !self.at_eof() {
            if let Some(semi) = self.eat(&TokenKind::Semi) {
                stmts.push(Stmt {
                    kind: StmtKind::Empty,
                    span: semi.span,
                });
                continue;
            }
            let before = self.pos;
            match self.cur_kind() {
                TokenKind::Let => stmts.push(self.parse_let_stmt()),
                TokenKind::At if self.at_workgroup_var_stmt() => {
                    stmts.push(self.parse_workgroup_var_stmt());
                }
                _ if self.is_item_start() => {
                    let item = self.parse_item();
                    let span = item.span;
                    stmts.push(Stmt {
                        kind: StmtKind::Item(Box::new(item)),
                        span,
                    });
                }
                _ => {
                    let line_minus_span = (self.cur_has_newline()
                        && self.check(&TokenKind::Minus))
                        .then(|| self.cur_span());
                    let expr = self.parse_expr(true);
                    if let Some(op) = self.eat_assign_op() {
                        let value = self.parse_expr(true);
                        let has_semi = self.eat(&TokenKind::Semi).is_some();
                        let _ = has_semi;
                        let span = expr.span.merge(value.span);
                        stmts.push(Stmt {
                            kind: StmtKind::Assign {
                                target: expr,
                                op,
                                value,
                            },
                            span,
                        });
                    } else if self.eat(&TokenKind::Semi).is_some() {
                        let span = expr.span.merge(self.prev_span());
                        stmts.push(Stmt {
                            kind: StmtKind::Expr {
                                expr,
                                has_semi: true,
                            },
                            span,
                        });
                    } else if self.check(&TokenKind::RBrace) {
                        if let Some(span) = line_minus_span {
                            if let Some(prev) = stmts.last() {
                                if Self::stmt_diverges(prev) {
                                    self.diagnostics.push(
                                        Diagnostic::error(
                                            "unreachable line-leading `-` expression after `return`, `break`, or `continue`",
                                        )
                                        .with_code("E0101")
                                        .with_primary(span, "this expression can never run")
                                        .with_help(
                                            "move `-` to the end of the previous line to continue the earlier expression, or remove the unreachable expression",
                                        ),
                                    );
                                } else if let StmtKind::Expr { expr: previous, has_semi: false } = &prev.kind {
                                    if !matches!(
                                        previous.kind,
                                        ExprKind::If { .. }
                                            | ExprKind::Match { .. }
                                            | ExprKind::While { .. }
                                            | ExprKind::For { .. }
                                            | ExprKind::Loop { .. }
                                            | ExprKind::Block(_)
                                    ) {
                                        self.diagnostics.push(
                                            Diagnostic::error(
                                                "line-leading `-` after an expression statement is ambiguous; the earlier expression's value is discarded",
                                            )
                                            .with_code("E0101")
                                            .with_primary(span, "value is discarded as a separate statement")
                                            .with_help(
                                                "move `-` to the end of the previous line to continue a subtraction, or bind the result with `let`",
                                            ),
                                        );
                                    }
                                }
                            }
                        }
                        tail = Some(Box::new(expr));
                    } else {
                        if let Some(span) = line_minus_span {
                            self.diagnostics.push(
                                Diagnostic::error(
                                    "line-leading `-` starts a new expression whose value is discarded",
                                )
                                .with_code("E0101")
                                .with_primary(span, "value is discarded as a separate statement")
                                .with_help(
                                    "move `-` to the end of the previous line to continue a subtraction, or bind the result with `let`",
                                ),
                            );
                        }
                        if !self.at_stmt_terminator() && self.pos != before {
                            self.error_expected("`;` or newline after statement");
                            self.synchronize_stmt();
                        }
                        let span = expr.span;
                        stmts.push(Stmt {
                            kind: StmtKind::Expr {
                                expr,
                                has_semi: false,
                            },
                            span,
                        });
                    }
                }
            }
            if self.pos == before && !self.at_eof() {
                let _ = self.bump();
            }
        }

        self.delim_depth = saved_delim;
        let end = self
            .expect(&TokenKind::RBrace, " to close block")
            .map(|t| t.span)
            .unwrap_or_else(|| self.prev_span());
        self.exit_recursion();

        Block {
            stmts,
            tail,
            span: start.merge(end),
        }
    }

    fn at_workgroup_var_stmt(&self) -> bool {
        matches!(self.cur_kind(), TokenKind::At)
            && matches!(
                self.peek_at(1).map(|t| &t.kind),
                Some(TokenKind::Ident(s)) if s == "workgroup_var"
            )
    }

    fn parse_workgroup_var_stmt(&mut self) -> Stmt {
        let start = self.cur_span();
        let _ = self.bump(); // `@`
        let _ = self.bump(); // `workgroup_var`
        match self.cur_kind() {
            TokenKind::Ident(s) if s == "var" => {
                let _ = self.bump();
            }
            _ => {
                self.error_expected("`var` after `@workgroup_var`");
            }
        }
        let name = self
            .expect_ident("workgroup variable name")
            .unwrap_or_else(|| Ident::new("_", self.cur_span()));
        let _ = self.expect(&TokenKind::Colon, "`:` after workgroup variable name");
        let ty = self.parse_type();
        let end = self.eat(&TokenKind::Semi).map_or(ty.span, |t| t.span);
        Stmt {
            kind: StmtKind::WorkgroupVar { name, ty },
            span: start.merge(end),
        }
    }

    fn parse_let_stmt(&mut self) -> Stmt {
        let start = self.bump().span; // `let`
        let is_mut = self.eat(&TokenKind::Mut).is_some();
        let pattern = self.parse_pattern();
        let ty = if self.eat(&TokenKind::Colon).is_some() {
            Some(self.parse_type())
        } else {
            None
        };
        let from_clause = if ty.is_some()
            && matches!(self.cur_kind(), TokenKind::Ident(s) if s == "from")
        {
            Some(self.parse_from_clause(false))
        } else {
            None
        };
        let init = if self.expect(&TokenKind::Eq, " in `let` statement").is_some() {
            self.parse_expr(true)
        } else {
            Expr {
                kind: ExprKind::Error,
                span: self.cur_span(),
            }
        };
        let else_branch = self.eat(&TokenKind::Else).map(|_| Box::new(self.parse_block()));
        let end = self.eat(&TokenKind::Semi).map(|t| t.span)
            .or_else(|| else_branch.as_ref().map(|b| b.span)).unwrap_or(init.span);
        Stmt {
            kind: StmtKind::Let {
                is_mut,
                pattern,
                ty: ty.map(Box::new),
                from_clause,
                init,
                else_branch,
            },
            span: start.merge(end),
        }
    }

    fn eat_assign_op(&mut self) -> Option<AssignOp> {
        let op = match self.cur_kind() {
            TokenKind::Eq => AssignOp::Assign,
            TokenKind::PlusEq => AssignOp::AddAssign,
            TokenKind::MinusEq => AssignOp::SubAssign,
            TokenKind::StarEq => AssignOp::MulAssign,
            TokenKind::SlashEq => AssignOp::DivAssign,
            TokenKind::PercentEq => AssignOp::RemAssign,
            TokenKind::AmpEq => AssignOp::BitAndAssign,
            TokenKind::PipeEq => AssignOp::BitOrAssign,
            TokenKind::CaretEq => AssignOp::BitXorAssign,
            TokenKind::ShlEq => AssignOp::ShlAssign,
            TokenKind::ShrEq => AssignOp::ShrAssign,
            _ => return None,
        };
        let _ = self.bump();
        Some(op)
    }

    // -------------------------------------------------------------------------
    // Expressions (Pratt Parser)
    // -------------------------------------------------------------------------

    fn parse_expr(&mut self, allow_struct_lit: bool) -> Expr {
        self.parse_expr_bp(0, allow_struct_lit)
    }

    fn parse_expr_bp(&mut self, min_bp: u8, allow_struct_lit: bool) -> Expr {
        if !self.enter_recursion() {
            return Expr {
                kind: ExprKind::Error,
                span: self.cur_span(),
            };
        }

        let mut lhs = self.parse_prefix_expr(allow_struct_lit);

        loop {
            // At block statement level, a newline after a statement-ending token terminates
            // the expression unless the next token is a continuation token (`.`, etc.).
            if self.delim_depth == 0
                && self.cur_has_newline()
                && self.last_ended_stmt
                && !self.is_dot_continuation()
                && !self.continues_binary_across_newline(&lhs)
            {
                break;
            }

            // Postfix operators bind tighter than any prefix or infix operator.
            lhs = match self.parse_postfix_step(lhs, allow_struct_lit) {
                PostfixStep::Applied(next) => {
                    lhs = next;
                    continue;
                }
                PostfixStep::Done(same) => same,
            };

            // Range operators (`..`, `..=`) at binding power (7, 8), non-associative.
            if matches!(self.cur_kind(), TokenKind::DotDot | TokenKind::DotDotEq) {
                let (l_bp, r_bp) = (7u8, 8u8);
                if l_bp < min_bp {
                    break;
                }
                let inclusive = matches!(self.bump().kind, TokenKind::DotDotEq);
                let end = if self.starts_expr_after_range() {
                    Some(Box::new(self.parse_expr_bp(r_bp, allow_struct_lit)))
                } else {
                    None
                };
                if matches!(self.cur_kind(), TokenKind::DotDot | TokenKind::DotDotEq)
                    && !(self.delim_depth == 0 && self.cur_has_newline())
                {
                    let span = self.cur_span();
                    self.error_msg("E0108", "range operators are non-associative", span);
                }
                let end_span = end.as_ref().map(|e| e.span).unwrap_or_else(|| self.prev_span());
                let span = lhs.span.merge(end_span);
                lhs = Expr {
                    kind: ExprKind::Range {
                        start: Some(Box::new(lhs)),
                        end,
                        inclusive,
                    },
                    span,
                };
                continue;
            }

            // Infix binary operators.
            let Some(op) = self.peek_binary_op() else {
                break;
            };
            let (l_bp, r_bp) = op.binding_power();
            if l_bp < min_bp {
                break;
            }
            let _ = self.bump();
            let rhs = self.parse_expr_bp(r_bp, allow_struct_lit);

            // Comparisons are non-associative per spec §1.5.
            if op.is_comparison()
                && self.peek_binary_op().is_some_and(BinaryOp::is_comparison)
                && !(self.delim_depth == 0 && self.cur_has_newline())
            {
                let span = self.cur_span();
                self.error_msg(
                    "E0108",
                    "comparison operators cannot be chained; use `&&` or parentheses",
                    span,
                );
            }

            let span = lhs.span.merge(rhs.span);
            lhs = Expr {
                kind: ExprKind::Binary {
                    op,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                },
                span,
            };
        }

        self.exit_recursion();
        lhs
    }

    fn peek_binary_op(&self) -> Option<BinaryOp> {
        Some(match self.cur_kind() {
            TokenKind::PipePipe => BinaryOp::Or,
            TokenKind::AmpAmp => BinaryOp::And,
            TokenKind::Pipe => BinaryOp::BitOr,
            TokenKind::Caret => BinaryOp::BitXor,
            TokenKind::Amp => BinaryOp::BitAnd,
            TokenKind::EqEq => BinaryOp::Eq,
            TokenKind::BangEq => BinaryOp::Ne,
            TokenKind::Lt => BinaryOp::Lt,
            TokenKind::LtEq => BinaryOp::Le,
            TokenKind::Gt => BinaryOp::Gt,
            TokenKind::GtEq => BinaryOp::Ge,
            TokenKind::Shl => BinaryOp::Shl,
            TokenKind::Shr => BinaryOp::Shr,
            TokenKind::Plus => BinaryOp::Add,
            TokenKind::Minus => BinaryOp::Sub,
            TokenKind::Star => BinaryOp::Mul,
            TokenKind::Slash => BinaryOp::Div,
            TokenKind::Percent => BinaryOp::Rem,
            _ => return None,
        })
    }

    fn starts_expr_after_range(&self) -> bool {
        if self.delim_depth == 0 && self.cur_has_newline() {
            return false;
        }
        matches!(
            self.cur_kind(),
            TokenKind::Ident(_) | TokenKind::Take | TokenKind::Test
                | TokenKind::SelfLower
                | TokenKind::SelfUpper
                | TokenKind::Int { .. }
                | TokenKind::Float { .. }
                | TokenKind::String(_)
                | TokenKind::RawString { .. }
                | TokenKind::Char(_)
                | TokenKind::True
                | TokenKind::False
                | TokenKind::LParen
                | TokenKind::LBracket
                | TokenKind::Minus
                | TokenKind::Bang
                | TokenKind::Tilde
                | TokenKind::Dot
        )
    }

    fn parse_prefix_expr(&mut self, allow_struct_lit: bool) -> Expr {
        let start = self.cur_span();
        match self.cur_kind() {
            TokenKind::Minus => {
                let _ = self.bump();
                let inner = self.parse_expr_bp(21, allow_struct_lit);
                let span = start.merge(inner.span);
                Expr {
                    kind: ExprKind::Unary {
                        op: UnaryOp::Neg,
                        expr: Box::new(inner),
                    },
                    span,
                }
            }
            TokenKind::Bang => {
                let _ = self.bump();
                let inner = self.parse_expr_bp(21, allow_struct_lit);
                let span = start.merge(inner.span);
                Expr {
                    kind: ExprKind::Unary {
                        op: UnaryOp::Not,
                        expr: Box::new(inner),
                    },
                    span,
                }
            }
            TokenKind::Tilde => {
                let _ = self.bump();
                let inner = self.parse_expr_bp(21, allow_struct_lit);
                let span = start.merge(inner.span);
                Expr {
                    kind: ExprKind::Unary {
                        op: UnaryOp::BitNot,
                        expr: Box::new(inner),
                    },
                    span,
                }
            }
            TokenKind::DotDot | TokenKind::DotDotEq => {
                let inclusive = matches!(self.bump().kind, TokenKind::DotDotEq);
                let end = if self.starts_expr_after_range() {
                    Some(Box::new(self.parse_expr_bp(8, allow_struct_lit)))
                } else {
                    None
                };
                let end_span = end.as_ref().map(|e| e.span).unwrap_or(start);
                Expr {
                    kind: ExprKind::Range {
                        start: None,
                        end,
                        inclusive,
                    },
                    span: start.merge(end_span),
                }
            }
            TokenKind::Pipe | TokenKind::PipePipe => self.parse_closure_expr(),
            _ => self.parse_primary_expr(allow_struct_lit),
        }
    }

    fn parse_postfix_step(&mut self, lhs: Expr, allow_struct_lit: bool) -> PostfixStep {
        match self.cur_kind() {
            TokenKind::LParen => {
                let args = self.parse_call_args();
                let span = lhs.span.merge(self.prev_span());
                PostfixStep::Applied(Expr {
                    kind: ExprKind::Call {
                        callee: Box::new(lhs),
                        turbofish: Vec::new(),
                        args,
                    },
                    span,
                })
            }
            TokenKind::LBracket => {
                let _ = self.bump();
                self.delim_depth += 1;
                let index = self.parse_expr(true);
                self.delim_depth = self.delim_depth.saturating_sub(1);
                let end = self
                    .expect(&TokenKind::RBracket, " to close index expression")
                    .map(|t| t.span)
                    .unwrap_or_else(|| self.prev_span());
                let span = lhs.span.merge(end);
                PostfixStep::Applied(Expr {
                    kind: ExprKind::Index {
                        base: Box::new(lhs),
                        index: Box::new(index),
                    },
                    span,
                })
            }
            TokenKind::Question => {
                let q = self.bump();
                let span = lhs.span.merge(q.span);
                PostfixStep::Applied(Expr {
                    kind: ExprKind::Try {
                        expr: Box::new(lhs),
                    },
                    span,
                })
            }
            TokenKind::Dot => {
                // `expr.<T, U>` explicit generic application or call (e.g. `parse.<i32>(s)` or `table.<Particle>.with_capacity(n)`).
                if self.peek_at(1).is_some_and(|t| t.kind == TokenKind::Lt) {
                    let _ = self.bump(); // `.`
                    let turbofish = self.parse_type_args();
                    if !self.cur_has_newline() && self.check(&TokenKind::LParen) {
                        let args = self.parse_call_args();
                        let span = lhs.span.merge(self.prev_span());
                        return PostfixStep::Applied(Expr {
                            kind: ExprKind::Call {
                                callee: Box::new(lhs),
                                turbofish,
                                args,
                            },
                            span,
                        });
                    }
                    let span = lhs.span.merge(self.prev_span());
                    return PostfixStep::Applied(Expr {
                        kind: ExprKind::TypeApply {
                            expr: Box::new(lhs),
                            args: turbofish,
                        },
                        span,
                    });
                }

                // Comptime field projection: `val.(field)`
                if self.peek_at(1).is_some_and(|t| t.kind == TokenKind::LParen) {
                    let _ = self.bump(); // `.`
                    let _ = self.bump(); // `(`
                    let field_var = self
                        .expect_ident(" inside `.(` comptime field projection")
                        .unwrap_or_else(|| Ident::new("", self.prev_span()));
                    let end = self
                        .expect(&TokenKind::RParen, " to close `.(` comptime field projection")
                        .map(|t| t.span)
                        .unwrap_or_else(|| self.prev_span());
                    let span = lhs.span.merge(end);
                    return PostfixStep::Applied(Expr {
                        kind: ExprKind::FieldProject {
                            base: Box::new(lhs),
                            field_var,
                        },
                        span,
                    });
                }

                // Tuple index `pair.0`
                if let Some(TokenKind::Int { text, suffix: None, .. }) =
                    self.peek_at(1).map(|t| &t.kind)
                {
                    let idx_text = text.clone();
                    let _ = self.bump(); // `.`
                    let idx_tok = self.bump();
                    let span = lhs.span.merge(idx_tok.span);
                    return PostfixStep::Applied(Expr {
                        kind: ExprKind::Field {
                            base: Box::new(lhs),
                            field: Ident::new(idx_text, idx_tok.span),
                        },
                        span,
                    });
                }

                let _ = self.bump(); // `.`
                let field = if matches!(self.cur_kind(), TokenKind::With) {
                    let tok = self.bump();
                    Ident::new("with", tok.span)
                } else if matches!(self.cur_kind(), TokenKind::Take) {
                    let tok = self.bump();
                    Ident::new("take", tok.span)
                } else {
                    let Some(f) = self.expect_ident(" after `.`") else {
                        return PostfixStep::Applied(lhs);
                    };
                    f
                };

                // Method call with optional `.<T>(args)` turbofish.
                let turbofish = if !self.cur_has_newline()
                    && self.check(&TokenKind::Dot)
                    && self.peek_at(1).is_some_and(|t| t.kind == TokenKind::Lt)
                {
                    let _ = self.bump(); // `.`
                    self.parse_type_args()
                } else {
                    Vec::new()
                };

                if !self.cur_has_newline() && self.check(&TokenKind::LParen) {
                    let args = self.parse_call_args();
                    let span = lhs.span.merge(self.prev_span());
                    PostfixStep::Applied(Expr {
                        kind: ExprKind::MethodCall {
                            base: Box::new(lhs),
                            method: field,
                            turbofish,
                            args,
                        },
                        span,
                    })
                } else if !turbofish.is_empty() {
                    let field_span = lhs.span.merge(field.span);
                    let base_field = Expr {
                        kind: ExprKind::Field {
                            base: Box::new(lhs),
                            field,
                        },
                        span: field_span,
                    };
                    let span = base_field.span.merge(self.prev_span());
                    PostfixStep::Applied(Expr {
                        kind: ExprKind::TypeApply {
                            expr: Box::new(base_field),
                            args: turbofish,
                        },
                        span,
                    })
                } else {
                    let span = lhs.span.merge(field.span);
                    PostfixStep::Applied(Expr {
                        kind: ExprKind::Field {
                            base: Box::new(lhs),
                            field,
                        },
                        span,
                    })
                }
            }
            TokenKind::LBrace if allow_struct_lit && !self.cur_has_newline() => {
                if let Some(path) = expr_as_path(&lhs) {
                    PostfixStep::Applied(self.parse_struct_lit(path))
                } else {
                    PostfixStep::Done(lhs)
                }
            }
            _ => PostfixStep::Done(lhs),
        }
    }

    fn parse_primary_expr(&mut self, allow_struct_lit: bool) -> Expr {
        let start = self.cur_span();
        match self.cur_kind().clone() {
            TokenKind::Int { base, text, suffix } => {
                let tok = self.bump();
                Expr {
                    kind: ExprKind::Literal(Literal::Int { base, text, suffix }),
                    span: tok.span,
                }
            }
            TokenKind::Float { text, suffix } => {
                let tok = self.bump();
                Expr {
                    kind: ExprKind::Literal(Literal::Float { text, suffix }),
                    span: tok.span,
                }
            }
            TokenKind::String(s) => {
                let tok = self.bump();
                if self.edition == crate::Edition::V05 && (s.contains('{') || s.contains('}')) {
                    self.parse_format_string(s, tok.span)
                } else {
                    Expr {
                        kind: ExprKind::Literal(Literal::String(s)),
                        span: tok.span,
                    }
                }
            }
            TokenKind::RawString { hashes, value } => {
                let tok = self.bump();
                Expr {
                    kind: ExprKind::Literal(Literal::RawString { hashes, value }),
                    span: tok.span,
                }
            }
            TokenKind::Char(c) => {
                let tok = self.bump();
                Expr {
                    kind: ExprKind::Literal(Literal::Char(c)),
                    span: tok.span,
                }
            }
            TokenKind::True => {
                let tok = self.bump();
                Expr {
                    kind: ExprKind::Literal(Literal::Bool(true)),
                    span: tok.span,
                }
            }
            TokenKind::False => {
                let tok = self.bump();
                Expr {
                    kind: ExprKind::Literal(Literal::Bool(false)),
                    span: tok.span,
                }
            }
            TokenKind::SelfLower => {
                let tok = self.bump();
                Expr {
                    kind: ExprKind::Path(Path {
                        segments: vec![PathSegment {
                            ident: Ident::new("self", tok.span),
                            generics: Vec::new(),
                            span: tok.span,
                        }],
                        span: tok.span,
                    }),
                    span: tok.span,
                }
            }
            TokenKind::SelfUpper => {
                let tok = self.bump();
                Expr {
                    kind: ExprKind::Path(Path {
                        segments: vec![PathSegment {
                            ident: Ident::new("Self", tok.span),
                            generics: Vec::new(),
                            span: tok.span,
                        }],
                        span: tok.span,
                    }),
                    span: tok.span,
                }
            }
            TokenKind::Ident(_) | TokenKind::Take | TokenKind::Test => {
                let name = Self::contextual_ident_name(self.cur_kind())
                    .expect("identifier, take and test tokens all have contextual names")
                    .to_owned();
                if name == "comptime" && self.peek_at(1).is_some_and(|t| t.kind == TokenKind::For) {
                    return self.parse_comptime_for_expr();
                }
                if name == "tasks"
                    && self
                        .peek_at(1)
                        .is_some_and(|t| t.kind == TokenKind::LBrace || t.kind == TokenKind::LParen)
                {
                    return self.parse_tasks_expr();
                }
                if name == "spawn" && self.peek_at(1).is_some_and(|t| t.kind == TokenKind::LBrace) {
                    return self.parse_spawn_expr();
                }
                if name == "par" && self.peek_at(1).is_some_and(|t| t.kind == TokenKind::For) {
                    return self.parse_par_for_expr();
                }
                let tok = self.bump();
                let path = Path {
                    segments: vec![PathSegment {
                        ident: Ident::new(name, tok.span),
                        generics: Vec::new(),
                        span: tok.span,
                    }],
                    span: tok.span,
                };
                if allow_struct_lit && !self.cur_has_newline() && self.check(&TokenKind::LBrace) {
                    self.parse_struct_lit(path)
                } else {
                    Expr {
                        kind: ExprKind::Path(path),
                        span: tok.span,
                    }
                }
            }
            // Implicit enum shorthand `.Space`, `.Fixed(dt: 1.0)`
            TokenKind::Dot => {
                let dot = self.bump();
                let Some(name) = self.expect_ident(" after leading `.` for enum variant") else {
                    return Expr {
                        kind: ExprKind::Error,
                        span: dot.span,
                    };
                };
                let args = if !self.cur_has_newline() && self.check(&TokenKind::LParen) {
                    Some(self.parse_call_args())
                } else {
                    None
                };
                Expr {
                    kind: ExprKind::EnumShorthand { name, args },
                    span: dot.span.merge(self.prev_span()),
                }
            }
            TokenKind::LParen => self.parse_tuple_or_group(),
            TokenKind::LBracket => self.parse_array_or_map_lit(),
            TokenKind::LBrace => {
                let block = self.parse_block();
                let span = block.span;
                Expr {
                    kind: ExprKind::Block(block),
                    span,
                }
            }
            TokenKind::If => self.parse_if_expr(),
            TokenKind::Match => self.parse_match_expr(),
            TokenKind::For => self.parse_for_expr(),
            TokenKind::While => self.parse_while_expr(),
            TokenKind::Loop => self.parse_loop_expr(),
            TokenKind::With => self.parse_provide_expr(),
            TokenKind::Return => self.parse_return_expr(),
            TokenKind::Break => self.parse_break_expr(),
            TokenKind::Continue => {
                let tok = self.bump();
                Expr {
                    kind: ExprKind::Continue,
                    span: tok.span,
                }
            }
            TokenKind::Assert => self.parse_assert_expr(),
            TokenKind::Error(_) => {
                let tok = self.bump();
                Expr {
                    kind: ExprKind::Error,
                    span: tok.span,
                }
            }
            _ => {
                let starts_new_line = matches!(
                    self.cur_kind(),
                    TokenKind::Plus | TokenKind::Minus | TokenKind::Star | TokenKind::Slash
                ) && self
                    .source
                    .get(self.prev_span().end as usize..self.cur_span().start as usize)
                    .is_some_and(|gap| gap.contains('\n'));
                if starts_new_line {
                    let found = self.cur_kind().describe();
                    let span = self.cur_span();
                    self.diagnostics.push(
                        Diagnostic::error(format!("expected expression, found {found}"))
                            .with_code("E0101")
                            .with_primary(span, "expected expression")
                            .with_help("put the operator at the end of the previous line to continue the expression"),
                    );
                } else {
                    self.error_expected("expression");
                }
                if !matches!(
                    self.cur_kind(),
                    TokenKind::RBrace
                        | TokenKind::RParen
                        | TokenKind::RBracket
                        | TokenKind::Comma
                        | TokenKind::Semi
                        | TokenKind::Eof
                ) {
                    let _ = self.bump();
                }
                Expr {
                    kind: ExprKind::Error,
                    span: start,
                }
            }
        }
    }

    fn parse_struct_lit(&mut self, path: Path) -> Expr {
        let start = path.span;
        let _ = self.expect(&TokenKind::LBrace, " to open struct literal");
        self.delim_depth += 1;
        let mut fields = Vec::new();
        let mut rest = None;
        while !self.check(&TokenKind::RBrace) && !self.at_eof() {
            let before = self.pos;
            if self.eat(&TokenKind::DotDot).is_some() {
                rest = Some(Box::new(self.parse_expr(true)));
                let _ = self.eat(&TokenKind::Comma);
                break;
            }
            let Some(name) = self.expect_ident(" for struct field initializer") else {
                if self.pos == before {
                    let _ = self.bump();
                }
                continue;
            };
            let value = if self.eat(&TokenKind::Colon).is_some() {
                Some(self.parse_expr(true))
            } else {
                None
            };
            let span = name.span.merge(value.as_ref().map(|v| v.span).unwrap_or(name.span));
            fields.push(StructLitField { name, value, span });
            if self.pos == before && !self.at_eof() {
                let _ = self.bump();
                continue;
            }
            if !self.eat_field_sep() && !self.check(&TokenKind::RBrace) {
                self.error_expected("`,` or `}` in struct literal");
                break;
            }
        }
        self.delim_depth = self.delim_depth.saturating_sub(1);
        let end = self
            .expect(&TokenKind::RBrace, " to close struct literal")
            .map(|t| t.span)
            .unwrap_or_else(|| self.prev_span());
        Expr {
            kind: ExprKind::StructLit { path, fields, rest },
            span: start.merge(end),
        }
    }

    fn parse_tuple_or_group(&mut self) -> Expr {
        let start = self.bump().span; // `(`
        self.delim_depth += 1;
        if let Some(rp) = self.eat(&TokenKind::RParen) {
            self.delim_depth = self.delim_depth.saturating_sub(1);
            return Expr {
                kind: ExprKind::Tuple(Vec::new()),
                span: start.merge(rp.span),
            };
        }
        let first = self.parse_expr(true);
        if self.eat(&TokenKind::Comma).is_some() {
            let mut elems = vec![first];
            while !self.check(&TokenKind::RParen) && !self.at_eof() {
                let before = self.pos;
                elems.push(self.parse_expr(true));
                if self.eat(&TokenKind::Comma).is_none() && !self.check(&TokenKind::RParen) {
                    if self.pos == before {
                        let _ = self.bump();
                    } else {
                        self.error_expected("`,` or `)` in tuple literal");
                        break;
                    }
                }
            }
            self.delim_depth = self.delim_depth.saturating_sub(1);
            let end = self
                .expect(&TokenKind::RParen, " to close tuple literal")
                .map(|t| t.span)
                .unwrap_or_else(|| self.prev_span());
            Expr {
                kind: ExprKind::Tuple(elems),
                span: start.merge(end),
            }
        } else {
            self.delim_depth = self.delim_depth.saturating_sub(1);
            let end = self
                .expect(&TokenKind::RParen, " to close grouped expression")
                .map(|t| t.span)
                .unwrap_or_else(|| self.prev_span());
            Expr {
                kind: first.kind,
                span: start.merge(end),
            }
        }
    }

    fn parse_array_or_map_lit(&mut self) -> Expr {
        let start = self.bump().span; // `[`
        self.delim_depth += 1;
        if let Some(rb) = self.eat(&TokenKind::RBracket) {
            self.delim_depth = self.delim_depth.saturating_sub(1);
            return Expr {
                kind: ExprKind::Array(Vec::new()),
                span: start.merge(rb.span),
            };
        }
        let first = self.parse_expr(true);
        let kind = if self.eat(&TokenKind::Semi).is_some() {
            let count = self.parse_expr(true);
            ExprKind::ArrayRepeat {
                value: Box::new(first),
                count: Box::new(count),
            }
        } else if self.eat(&TokenKind::FatArrow).is_some() {
            let first_val = self.parse_expr(true);
            let first_span = first.span.merge(first_val.span);
            let mut entries = vec![MapEntry {
                key: first,
                value: first_val,
                span: first_span,
            }];
            while self.eat(&TokenKind::Comma).is_some() && !self.check(&TokenKind::RBracket) {
                let before = self.pos;
                let key = self.parse_expr(true);
                let _ = self.expect(&TokenKind::FatArrow, " in map literal entry");
                let value = self.parse_expr(true);
                let span = key.span.merge(value.span);
                entries.push(MapEntry { key, value, span });
                if self.pos == before {
                    break;
                }
            }
            ExprKind::MapLit(entries)
        } else {
            let mut elems = vec![first];
            while self.eat(&TokenKind::Comma).is_some() && !self.check(&TokenKind::RBracket) {
                let before = self.pos;
                elems.push(self.parse_expr(true));
                if self.pos == before {
                    break;
                }
            }
            ExprKind::Array(elems)
        };
        self.delim_depth = self.delim_depth.saturating_sub(1);
        let end = self
            .expect(&TokenKind::RBracket, " to close array literal")
            .map(|t| t.span)
            .unwrap_or_else(|| self.prev_span());
        Expr {
            kind,
            span: start.merge(end),
        }
    }

    fn parse_call_args(&mut self) -> Vec<CallArg> {
        let _ = self.bump(); // `(`
        self.delim_depth += 1;
        let mut args = Vec::with_capacity(usize::from(!self.check(&TokenKind::RParen)));
        while !self.check(&TokenKind::RParen) && !self.at_eof() {
            let before = self.pos;
            let start = self.cur_span();

            // Named argument: `IDENT ':' Expr` (spec §2.4)
            let label = if Self::contextual_ident_name(self.cur_kind()).is_some()
                && self.peek_at(1).is_some_and(|t| t.kind == TokenKind::Colon)
            {
                let id = self.expect_ident(" for argument label");
                let _ = self.bump(); // `:`
                id
            } else {
                None
            };

            let mode = if self.eat(&TokenKind::Mut).is_some() {
                ArgMode::Mut
            } else if self.is_take_mode_prefix(false) {
                let _ = self.bump();
                ArgMode::Take
            } else {
                ArgMode::Normal
            };

            let value = self.parse_expr(true);
            let span = start.merge(value.span);
            args.push(CallArg {
                label,
                mode,
                value,
                span,
            });

            if self.eat(&TokenKind::Comma).is_none() && !self.check(&TokenKind::RParen) {
                if self.pos == before {
                    let _ = self.bump();
                } else {
                    self.error_expected("`,` or `)` in call arguments");
                    break;
                }
            }
        }
        self.delim_depth = self.delim_depth.saturating_sub(1);
        let _ = self.expect(&TokenKind::RParen, " to close call arguments");
        args
    }

    fn parse_closure_expr(&mut self) -> Expr {
        let start = self.cur_span();
        let mut params = Vec::new();
        if self.eat(&TokenKind::PipePipe).is_some() {
            // Zero-argument closure `|| expr`
        } else {
            let _ = self.expect(&TokenKind::Pipe, " to open closure parameters");
            self.delim_depth += 1;
            while !self.check(&TokenKind::Pipe) && !self.at_eof() {
                let before = self.pos;
                let p_start = self.cur_span();
                let mode = if self.eat(&TokenKind::Mut).is_some() {
                    ParamMode::Mut
                } else if self.is_take_mode_prefix(true) {
                    let _ = self.bump();
                    ParamMode::Take
                } else {
                    ParamMode::Read
                };
                let pattern = self.parse_single_pattern();
                let ty = if self.eat(&TokenKind::Colon).is_some() {
                    Some(self.parse_type())
                } else {
                    None
                };
                let span = p_start.merge(self.prev_span());
                params.push(ClosureParam {
                    mode,
                    pattern,
                    ty,
                    span,
                });
                if self.eat(&TokenKind::Comma).is_none() && !self.check(&TokenKind::Pipe) {
                    if self.pos == before {
                        let _ = self.bump();
                    } else {
                        self.error_expected("`,` or `|` in closure parameters");
                        break;
                    }
                }
            }
            self.delim_depth = self.delim_depth.saturating_sub(1);
            let _ = self.expect(&TokenKind::Pipe, " to close closure parameters");
        }

        let ret = if self.eat(&TokenKind::Arrow).is_some() {
            Some(self.parse_type())
        } else {
            None
        };

        let body = if self.check(&TokenKind::LBrace) {
            let block = self.parse_block();
            let span = block.span;
            Expr {
                kind: ExprKind::Block(block),
                span,
            }
        } else {
            self.parse_expr(true)
        };

        let span = start.merge(body.span);
        Expr {
            kind: ExprKind::Closure {
                params,
                ret: ret.map(Box::new),
                body: Box::new(body),
            },
            span,
        }
    }

    fn parse_if_expr(&mut self) -> Expr {
        let start = self.bump().span; // `if`
        let pattern = if self.eat(&TokenKind::Let).is_some() {
            let pattern = self.parse_pattern();
            let _ = self.expect(&TokenKind::Eq, " after the `if let` pattern");
            Some(Box::new(pattern))
        } else {
            None
        };
        let cond = self.parse_expr(false);
        let then_branch = self.parse_block();
        let else_branch = if self.eat(&TokenKind::Else).is_some() {
            if self.check(&TokenKind::If) {
                Some(ElseBranch::If(Box::new(self.parse_if_expr())))
            } else {
                Some(ElseBranch::Block(self.parse_block()))
            }
        } else {
            None
        };
        let end = match &else_branch {
            Some(ElseBranch::Block(b)) => b.span,
            Some(ElseBranch::If(e)) => e.span,
            None => then_branch.span,
        };
        Expr {
            kind: ExprKind::If {
                pattern,
                cond: Box::new(cond),
                then_branch,
                else_branch,
            },
            span: start.merge(end),
        }
    }

    fn parse_match_expr(&mut self) -> Expr {
        let start = self.bump().span; // `match`
        let scrutinee = self.parse_expr(false);
        let _ = self.expect(&TokenKind::LBrace, " to open `match` body");
        let saved_delim = self.delim_depth;
        self.delim_depth = 0;

        let mut arms = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.at_eof() {
            let before = self.pos;
            let arm_start = self.cur_span();
            let pattern = self.parse_pattern();
            let guard = if self.eat(&TokenKind::If).is_some() {
                Some(self.parse_expr(false))
            } else {
                None
            };
            let _ = self.expect(&TokenKind::FatArrow, " in `match` arm");
            let body = if self.check(&TokenKind::LBrace) {
                let block = self.parse_block();
                let span = block.span;
                Expr {
                    kind: ExprKind::Block(block),
                    span,
                }
            } else {
                self.parse_match_arm_expr()
            };
            let span = arm_start.merge(body.span);
            arms.push(MatchArm {
                pattern,
                guard,
                body,
                span,
            });
            if self.pos == before && !self.at_eof() {
                let _ = self.bump();
                continue;
            }
            if !self.eat_field_sep() && !self.check(&TokenKind::RBrace) {
                self.error_expected("`,` or newline between `match` arms");
                break;
            }
        }

        self.delim_depth = saved_delim;
        let end = self
            .expect(&TokenKind::RBrace, " to close `match` body")
            .map(|t| t.span)
            .unwrap_or_else(|| self.prev_span());
        Expr {
            kind: ExprKind::Match {
                scrutinee: Box::new(scrutinee),
                arms,
            },
            span: start.merge(end),
        }
    }

    /// Parses a match arm body without letting a next-line `.Variant =>` pattern
    /// chain as a field access onto the preceding arm's expression.
    fn parse_match_arm_expr(&mut self) -> Expr {
        let expr = self.parse_prefix_expr(true);
        let mut lhs = expr;
        loop {
            if self.delim_depth == 0
                && self.cur_has_newline()
                && self.last_ended_stmt
                && (self.looks_like_match_arm_pattern_on_new_line()
                    || (!self.is_dot_continuation()
                        && !self.continues_binary_across_newline(&lhs)))
            {
                break;
            }
            lhs = match self.parse_postfix_step(lhs, true) {
                PostfixStep::Applied(next) => {
                    lhs = next;
                    continue;
                }
                PostfixStep::Done(same) => same,
            };
            let Some(op) = self.peek_binary_op() else {
                break;
            };
            let (_, r_bp) = op.binding_power();
            let _ = self.bump();
            let rhs = self.parse_expr_bp(r_bp, true);
            let span = lhs.span.merge(rhs.span);
            lhs = Expr {
                kind: ExprKind::Binary {
                    op,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                },
                span,
            };
        }
        if let Some(op) = self.eat_assign_op() {
            let value = self.parse_expr(true);
            let span = lhs.span.merge(value.span);
            let stmt = Stmt {
                kind: StmtKind::Assign {
                    target: lhs,
                    op,
                    value,
                },
                span,
            };
            return Expr {
                kind: ExprKind::Block(Block {
                    stmts: vec![stmt],
                    tail: None,
                    span,
                }),
                span,
            };
        }
        lhs
    }

    fn looks_like_match_arm_pattern_on_new_line(&self) -> bool {
        if !self.check(&TokenKind::Dot) {
            return false;
        }
        // If the line starts with `.Variant` followed by `=>`, `|`, `if`, or `(`...`) =>`,
        // treat it as the next match arm rather than a chained field/method.
        let mut i = self.pos + 1;
        let mut paren_depth = 0usize;
        while let Some(tok) = self.tokens.get(i) {
            if tok.has_newline_before && paren_depth == 0 {
                break;
            }
            match tok.kind {
                TokenKind::LParen => paren_depth += 1,
                TokenKind::RParen => paren_depth = paren_depth.saturating_sub(1),
                TokenKind::FatArrow if paren_depth == 0 => return true,
                TokenKind::RBrace | TokenKind::Semi | TokenKind::Eof => break,
                _ => {}
            }
            i += 1;
        }
        false
    }

    fn parse_comptime_for_expr(&mut self) -> Expr {
        let start = self.bump().span; // `comptime`
        let _ = self.bump(); // `for`
        let binder = self
            .expect_ident(" after `comptime for`")
            .unwrap_or_else(|| Ident::new("_", self.prev_span()));
        let _ = self.expect(&TokenKind::In, " in `comptime for` header");
        let mut target = self.parse_type();
        let mut kind = None;
        if let TypeKind::Path(path) = &mut target.kind {
            if path.segments.len() >= 2 && path.segments.last().is_some_and(|s| s.generics.is_empty()) {
                match path.segments.last().map(|s| s.ident.name.as_str()) {
                    Some("fields") => {
                        let _ = path.segments.pop();
                        if let Some(last) = path.segments.last() {
                            path.span = path.segments[0].span.merge(last.span);
                            target.span = path.span;
                        }
                        kind = Some(ReflectKind::Fields);
                    }
                    Some("variants") => {
                        let _ = path.segments.pop();
                        if let Some(last) = path.segments.last() {
                            path.span = path.segments[0].span.merge(last.span);
                            target.span = path.span;
                        }
                        kind = Some(ReflectKind::Variants);
                    }
                    _ => {}
                }
            }
        }
        let kind = match kind {
            Some(k) => k,
            None => {
                if self.eat(&TokenKind::Dot).is_some() {
                    let member = self.expect_ident(" (`fields` or `variants`) after `.`");
                    match member.as_ref().map(|m| m.name.as_str()) {
                        Some("fields") => ReflectKind::Fields,
                        Some("variants") => ReflectKind::Variants,
                        _ => {
                            self.diagnostics.push(
                                Diagnostic::error("expected `.fields` or `.variants` in `comptime for`")
                                    .with_code("E0103")
                                    .with_primary(self.prev_span(), "expected `fields` or `variants`"),
                            );
                            ReflectKind::Fields
                        }
                    }
                } else {
                    self.diagnostics.push(
                        Diagnostic::error("expected `T.fields` or `T.variants` in `comptime for`")
                            .with_code("E0103")
                            .with_primary(target.span, "missing `.fields` or `.variants`"),
                    );
                    ReflectKind::Fields
                }
            }
        };
        let body = self.parse_block();
        let span = start.merge(body.span);
        Expr {
            kind: ExprKind::ComptimeFor {
                binder,
                target: Box::new(target),
                kind,
                body,
            },
            span,
        }
    }

    fn parse_format_string(&mut self, value: String, span: Span) -> Expr {
        let mut parts = Vec::new();
        let mut lit = String::new();
        let mut chars = value.char_indices().peekable();
        let mut has_expr = false;
        let raw_inner = self
            .source
            .get(span.start as usize..span.end as usize)
            .and_then(|s| s.strip_prefix('"')?.strip_suffix('"'));
        let mut raw_pos = 0usize;

        while let Some((idx, ch)) = chars.next() {
            match ch {
                '{' => {
                    if chars.peek().is_some_and(|&(_, c)| c == '{') {
                        let _ = chars.next();
                        lit.push('{');
                        if let Some(raw) = raw_inner {
                            advance_raw_escaped_brace(raw, &mut raw_pos);
                        }
                        continue;
                    }
                    if let Some(raw) = raw_inner {
                        if let Some(open_pos) = find_raw_open_brace(raw, raw_pos) {
                            if is_raw_json_object(raw, open_pos) {
                                match scan_raw_json_object(raw, open_pos) {
                                    Ok(close_pos) => {
                                        raw_pos = close_pos + 1;
                                        lit.push('{');
                                        let mut jdepth = 1usize;
                                        let mut in_q = false;
                                        let mut esc = false;
                                        let mut closed = false;
                                        for (_, jc) in chars.by_ref() {
                                            lit.push(jc);
                                            if in_q {
                                                if esc {
                                                    esc = false;
                                                } else if jc == '\\' {
                                                    esc = true;
                                                } else if jc == '"' {
                                                    in_q = false;
                                                }
                                            } else {
                                                match jc {
                                                    '"' => in_q = true,
                                                    '{' => jdepth += 1,
                                                    '}' => {
                                                        jdepth -= 1;
                                                        if jdepth == 0 {
                                                            closed = true;
                                                            break;
                                                        }
                                                    }
                                                    _ => {}
                                                }
                                            }
                                        }
                                        if !closed {
                                            self.diagnostics.push(
                                                Diagnostic::error("unterminated `{` in format string")
                                                    .with_code("E0102")
                                                    .with_primary(span, "missing matching `}`")
                                                    .with_help("escape a literal brace as `{{`"),
                                            );
                                            return Expr {
                                                kind: ExprKind::Error,
                                                span,
                                            };
                                        }
                                        continue;
                                    }
                                    Err(err_msg) => {
                                        self.diagnostics.push(
                                            Diagnostic::error(err_msg)
                                                .with_code("E0102")
                                                .with_primary(span, "nested `{expr}` is not allowed inside a JSON brace literal")
                                                .with_help("escape literal JSON braces as `{{` and `}}` when mixing with `{expr}`"),
                                        );
                                        return Expr {
                                            kind: ExprKind::Error,
                                            span,
                                        };
                                    }
                                }
                            }
                            if let Some(close_pos) = find_raw_placeholder_end(raw, open_pos) {
                                raw_pos = close_pos + 1;
                            } else {
                                raw_pos = raw.len();
                            }
                        }
                    }
                    if !lit.is_empty() {
                        parts.push(FormatPart::Literal(std::mem::take(&mut lit)));
                    }
                    let expr_start = idx + 1;
                    let mut depth = 1usize;
                    let mut in_quote: Option<char> = None;
                    let mut escaped = false;
                    let mut expr_end = None;
                    for (j, c) in chars.by_ref() {
                        if let Some(q) = in_quote {
                            if escaped {
                                escaped = false;
                            } else if c == '\\' {
                                escaped = true;
                            } else if c == q {
                                in_quote = None;
                            }
                        } else {
                            match c {
                                '"' | '\'' => in_quote = Some(c),
                                '{' => depth += 1,
                                '}' => {
                                    depth -= 1;
                                    if depth == 0 {
                                        expr_end = Some(j);
                                        break;
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    let Some(end_idx) = expr_end else {
                        self.diagnostics.push(
                            Diagnostic::error("unterminated `{` in format string")
                                .with_code("E0102")
                                .with_primary(span, "missing matching `}`")
                                .with_help("escape a literal brace as `{{`"),
                        );
                        return Expr {
                            kind: ExprKind::Error,
                            span,
                        };
                    };
                    let inner = &value[expr_start..end_idx];
                    let (raw_expr_src, spec) = split_format_expr_and_spec(inner);
                    if let Some(ref s) = spec {
                        if let Err(reason) = crate::FormatSpec::parse(s) {
                            self.diagnostics.push(
                                Diagnostic::error(format!("{reason} in string interpolation"))
                                    .with_code("E0102")
                                    .with_primary(span, "expected `[[fill]align][+][0][width][.precision][x|X|b]`")
                                    .with_help("if this is literal text (such as JSON), escape literal braces as `{{` and `}}`"),
                            );
                            return Expr {
                                kind: ExprKind::Error,
                                span,
                            };
                        }
                    }
                    let expr_src = raw_expr_src.trim();
                    if expr_src.is_empty() {
                        self.diagnostics.push(
                            Diagnostic::error("empty `{}` placeholder in format string")
                                .with_code("E0102")
                                .with_primary(span, "expected an expression inside `{...}`"),
                        );
                        return Expr {
                            kind: ExprKind::Error,
                            span,
                        };
                    }
                    let sub_lex = crate::lexer::lex(self.file, expr_src);
                    let mut sub_parser = Parser::new(
                        self.file,
                        expr_src,
                        &sub_lex.tokens,
                        sub_lex.diagnostics,
                        self.edition,
                    );
                    let mut expr = sub_parser.parse_expr(true);
                    if !sub_parser.at_eof() {
                        sub_parser.diagnostics.push(
                            Diagnostic::error("unexpected trailing tokens inside format placeholder")
                                .with_code("E0102")
                                .with_primary(sub_parser.cur_span(), "expected `}` or format spec `:`"),
                        );
                    }
                    if sub_parser.diagnostics.has_errors() {
                        for d in sub_parser.diagnostics.into_vec() {
                            self.diagnostics.push(d.with_primary(span, "in format string placeholder"));
                        }
                    }
                    let trimmed_ws = raw_expr_src.len() - raw_expr_src.trim_start().len();
                    let delta = i64::from(
                        span.start
                            .saturating_add(1)
                            .saturating_add(expr_start as u32)
                            .saturating_add(trimmed_ws as u32)
                            .min(span.end),
                    );
                    crate::incremental::relocate::shift_expr(&mut expr, delta);
                    has_expr = true;
                    parts.push(FormatPart::Expr {
                        expr: Box::new(expr),
                        spec,
                        span,
                    });
                }
                '}' => {
                    if chars.peek().is_some_and(|&(_, c)| c == '}') {
                        let _ = chars.next();
                        lit.push('}');
                    } else {
                        self.diagnostics.push(
                            Diagnostic::error("unmatched `}` in format string")
                                .with_code("E0102")
                                .with_primary(span, "escape literal `}` as `}}`"),
                        );
                        return Expr {
                            kind: ExprKind::Error,
                            span,
                        };
                    }
                }
                other => lit.push(other),
            }
        }
        if !has_expr {
            return Expr {
                kind: ExprKind::Literal(Literal::String(lit)),
                span,
            };
        }
        if !lit.is_empty() {
            parts.push(FormatPart::Literal(lit));
        }
        Expr {
            kind: ExprKind::FormatString { parts },
            span,
        }
    }

    fn parse_for_expr(&mut self) -> Expr {
        let start = self.bump().span; // `for`
        let mut binders = Vec::new();
        loop {
            let b_start = self.cur_span();
            let is_mut = self.eat(&TokenKind::Mut).is_some();
            let pattern = self.parse_pattern();
            let span = b_start.merge(pattern.span);
            binders.push(ForBinder {
                is_mut,
                pattern,
                span,
            });
            if self.eat(&TokenKind::Comma).is_none() {
                break;
            }
        }
        let _ = self.expect(&TokenKind::In, " in `for` loop header");
        let iter = self.parse_expr(false);
        let body = self.parse_block();
        let span = start.merge(body.span);
        Expr {
            kind: ExprKind::For {
                binders,
                iter: Box::new(iter),
                body,
            },
            span,
        }
    }

    fn parse_while_expr(&mut self) -> Expr {
        let start = self.bump().span; // `while`
        let pattern = self.eat(&TokenKind::Let).map(|_| {
            let pat = self.parse_pattern();
            let _ = self.expect(&TokenKind::Eq, " after the `while let` pattern");
            Box::new(pat)
        });
        let cond = self.parse_expr(false);
        let body = self.parse_block();
        let span = start.merge(body.span);
        Expr {
            kind: ExprKind::While {
                pattern,
                cond: Box::new(cond),
                body,
            },
            span,
        }
    }

    fn parse_loop_expr(&mut self) -> Expr {
        let start = self.bump().span; // `loop`
        let body = self.parse_block();
        let span = start.merge(body.span);
        Expr {
            kind: ExprKind::Loop { body },
            span,
        }
    }

    fn parse_provide_expr(&mut self) -> Expr {
        let start = self.bump().span; // `with`
        let _ = self.expect(&TokenKind::LBrace, " after `with`");
        self.delim_depth += 1;
        let mut providers = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.at_eof() {
            let before = self.pos;
            if let Some(binding) = self.try_parse_cap_binding() {
                providers.push(binding);
                if !self.eat_field_sep() && !self.check(&TokenKind::RBrace) {
                    self.error_expected("`,` or `}` in `with` block");
                    break;
                }
                continue;
            }
            providers.push(self.parse_expr(true));
            if self.pos == before && !self.at_eof() {
                let _ = self.bump();
                continue;
            }
            if !self.eat_field_sep() && !self.check(&TokenKind::RBrace) {
                self.error_expected("`,` or `}` in `with` block");
                break;
            }
        }
        self.delim_depth = self.delim_depth.saturating_sub(1);
        let _ = self.expect(&TokenKind::RBrace, " to close `with` bindings");
        let body = self.parse_block();
        let span = start.merge(body.span);
        Expr {
            kind: ExprKind::Provide { providers, body },
            span,
        }
    }

    fn make_sentinel_call(name: &str, kw: Span, label: Option<Ident>, value: Expr, span: Span) -> Expr {
        Expr {
            kind: ExprKind::Call {
                callee: Box::new(Expr {
                    kind: ExprKind::Path(Path {
                        segments: vec![PathSegment {
                            ident: Ident::new(name, kw),
                            generics: Vec::new(),
                            span: kw,
                        }],
                        span: kw,
                    }),
                    span: kw,
                }),
                turbofish: Vec::new(),
                args: vec![CallArg {
                    label,
                    mode: ArgMode::Normal,
                    value,
                    span,
                }],
            },
            span,
        }
    }

    fn parse_tasks_expr(&mut self) -> Expr {
        let kw = self.bump().span;
        let mut limits = Vec::new();
        if self.check(&TokenKind::LParen) {
            limits = self.parse_call_args();
            if limits.is_empty() {
                self.error_msg("E0101", "expected a named task limit", kw);
            }
            let mut max = false;
            let mut running = false;
            for arg in &limits {
                let seen = match arg.label.as_ref().map(|label| label.name.as_str()) {
                    Some("max") => &mut max,
                    Some("running") => &mut running,
                    _ => {
                        self.error_msg("E0101", "expected `max:` or `running:`", arg.span);
                        continue;
                    }
                };
                if *seen {
                    self.error_msg("E0101", "duplicate task limit", arg.span);
                }
                *seen = true;
                if arg.mode != ArgMode::Normal {
                    self.error_msg("E0101", "task limits take integer values", arg.span);
                }
            }
        }
        let block = self.parse_block();
        let span = kw.merge(block.span);
        let mut call = Self::make_sentinel_call(
            "__slime_tasks",
            kw,
            None,
            Expr { kind: ExprKind::Block(block), span },
            span,
        );
        if let ExprKind::Call { args, .. } = &mut call.kind {
            args.extend(limits);
        }
        call
    }

    fn parse_spawn_expr(&mut self) -> Expr {
        let kw = self.bump().span;
        let block = self.parse_block();
        let span = kw.merge(block.span);
        let closure = Expr {
            kind: ExprKind::Closure {
                params: Vec::new(),
                ret: None,
                body: Box::new(Expr { kind: ExprKind::Block(block), span }),
            },
            span,
        };
        Self::make_sentinel_call("__slime_spawn", kw, None, closure, span)
    }

    fn parse_par_for_expr(&mut self) -> Expr {
        let kw = self.bump().span;
        let loop_expr = self.parse_for_expr();
        let span = kw.merge(loop_expr.span);
        Self::make_sentinel_call("__slime_par_for", kw, None, loop_expr, span)
    }

    fn try_parse_cap_binding(&mut self) -> Option<Expr> {
        let cap_name = match self.cur_kind() {
            TokenKind::Ident(s) => s.clone(),
            _ => return None,
        };
        if !self.peek_at(1).is_some_and(|t| t.kind == TokenKind::Colon) {
            return None;
        }
        let cap_span = self.bump().span;
        let _ = self.bump(); // `:`
        let is_dyn = matches!(self.cur_kind(), TokenKind::Ident(s) if s == "dyn");
        if is_dyn {
            let _ = self.bump();
        }
        let val = self.parse_expr(true);
        let span = cap_span.merge(val.span);
        let label = Some(Ident::new(if is_dyn { "provide_dyn" } else { "provide" }, cap_span));
        Some(Self::make_sentinel_call(&cap_name, cap_span, label, val, span))
    }

    fn parse_return_expr(&mut self) -> Expr {
        let start = self.bump().span; // `return`
        let value = if self.at_stmt_terminator() || self.check(&TokenKind::Comma) {
            None
        } else {
            Some(Box::new(self.parse_expr(true)))
        };
        let end = value.as_ref().map(|v| v.span).unwrap_or(start);
        Expr {
            kind: ExprKind::Return { value },
            span: start.merge(end),
        }
    }

    fn parse_break_expr(&mut self) -> Expr {
        let start = self.bump().span; // `break`
        let value = if self.at_stmt_terminator() || self.check(&TokenKind::Comma) {
            None
        } else {
            Some(Box::new(self.parse_expr(true)))
        };
        let end = value.as_ref().map(|v| v.span).unwrap_or(start);
        Expr {
            kind: ExprKind::Break { value },
            span: start.merge(end),
        }
    }

    fn parse_assert_expr(&mut self) -> Expr {
        let start = self.bump().span; // `assert`
        let mut cond = self.parse_expr(true);
        let mut end = cond.span;
        let message = if self.eat(&TokenKind::Comma).is_some() {
            let message = self.parse_expr(true);
            end = message.span;
            Some(Box::new(message))
        } else if let ExprKind::Tuple(args) = &mut cond.kind {
            if args.len() == 2 {
                let message = args.pop().map(Box::new);
                cond = args.pop().expect("two assertion arguments");
                message
            } else { None }
        } else { None };
        Expr {
            kind: ExprKind::Assert {
                cond: Box::new(cond),
                message,
            },
            span: start.merge(end),
        }
    }

    // -------------------------------------------------------------------------
    // Patterns
    // -------------------------------------------------------------------------

    fn parse_pattern(&mut self) -> Pattern {
        let first = self.parse_single_pattern();
        if !self.check(&TokenKind::Pipe) {
            return first;
        }
        let start = first.span;
        let mut alts = vec![first];
        while self.eat(&TokenKind::Pipe).is_some() {
            alts.push(self.parse_single_pattern());
        }
        let end = alts.last().map(|p| p.span).unwrap_or(start);
        Pattern {
            kind: PatternKind::Or(alts),
            span: start.merge(end),
        }
    }

    fn parse_single_pattern(&mut self) -> Pattern {
        let start = self.cur_span();
        match self.cur_kind().clone() {
            TokenKind::Underscore => {
                let tok = self.bump();
                Pattern {
                    kind: PatternKind::Wildcard,
                    span: tok.span,
                }
            }
            TokenKind::Mut => {
                let mut_tok = self.bump();
                let Some(name) = self.expect_ident(" after `mut` in pattern") else {
                    return Pattern {
                        kind: PatternKind::Error,
                        span: mut_tok.span,
                    };
                };
                let subpattern = if self.eat(&TokenKind::At).is_some() {
                    Some(Box::new(self.parse_single_pattern()))
                } else {
                    None
                };
                let end = subpattern.as_ref().map(|s| s.span).unwrap_or(name.span);
                Pattern {
                    kind: PatternKind::Ident {
                        is_mut: true,
                        name,
                        subpattern,
                    },
                    span: mut_tok.span.merge(end),
                }
            }
            TokenKind::Dot => {
                let dot = self.bump();
                let Some(name) = self.expect_ident(" after `.` in enum pattern") else {
                    return Pattern {
                        kind: PatternKind::Error,
                        span: dot.span,
                    };
                };
                let payload = if !self.cur_has_newline() && self.eat(&TokenKind::LParen).is_some() {
                    self.delim_depth += 1;
                    let mut fields = Vec::new();
                    while !self.check(&TokenKind::RParen) && !self.at_eof() {
                        let before = self.pos;
                        fields.push(self.parse_pattern());
                        if self.eat(&TokenKind::Comma).is_none()
                            && !self.check(&TokenKind::RParen)
                        {
                            if self.pos == before {
                                let _ = self.bump();
                            } else {
                                self.error_expected("`,` or `)` in enum pattern");
                                break;
                            }
                        }
                    }
                    self.delim_depth = self.delim_depth.saturating_sub(1);
                    let _ = self.expect(&TokenKind::RParen, " to close enum pattern");
                    EnumPatPayload::Tuple(fields)
                } else if !self.cur_has_newline() && self.check(&TokenKind::LBrace) {
                    let (fields, has_rest) = self.parse_struct_pat_fields();
                    EnumPatPayload::Struct { fields, has_rest }
                } else {
                    EnumPatPayload::Unit
                };
                Pattern {
                    kind: PatternKind::EnumShorthand { name, payload },
                    span: dot.span.merge(self.prev_span()),
                }
            }
            TokenKind::DotDot | TokenKind::DotDotEq => {
                let inclusive = matches!(self.bump().kind, TokenKind::DotDotEq);
                let end = self.parse_pattern_bound();
                Pattern {
                    span: start.merge(end.span),
                    kind: PatternKind::Range { start: None, end: Some(Box::new(end)), inclusive },
                }
            }
            TokenKind::Minus => {
                let _ = self.bump();
                let lit_pat = self.parse_literal_pattern(start, true);
                self.maybe_pattern_range(lit_pat)
            }
            TokenKind::Int { .. }
            | TokenKind::Float { .. }
            | TokenKind::String(_)
            | TokenKind::RawString { .. }
            | TokenKind::Char(_)
            | TokenKind::True
            | TokenKind::False => {
                let lit_pat = self.parse_literal_pattern(start, false);
                self.maybe_pattern_range(lit_pat)
            }
            TokenKind::LParen => {
                let _ = self.bump();
                self.delim_depth += 1;
                let mut elems = Vec::new();
                while !self.check(&TokenKind::RParen) && !self.at_eof() {
                    let before = self.pos;
                    elems.push(self.parse_pattern());
                    if self.eat(&TokenKind::Comma).is_none() && !self.check(&TokenKind::RParen) {
                        if self.pos == before {
                            let _ = self.bump();
                        } else {
                            self.error_expected("`,` or `)` in tuple pattern");
                            break;
                        }
                    }
                }
                self.delim_depth = self.delim_depth.saturating_sub(1);
                let end = self
                    .expect(&TokenKind::RParen, " to close tuple pattern")
                    .map(|t| t.span)
                    .unwrap_or_else(|| self.prev_span());
                Pattern {
                    kind: PatternKind::Tuple(elems),
                    span: start.merge(end),
                }
            }
            TokenKind::LBracket => {
                let _ = self.bump();
                self.delim_depth += 1;
                let mut elems = Vec::new();
                while !self.check(&TokenKind::RBracket) && !self.at_eof() {
                    let before = self.pos;
                    elems.push(self.parse_pattern());
                    if self.eat(&TokenKind::Comma).is_none() && !self.check(&TokenKind::RBracket) {
                        if self.pos == before {
                            let _ = self.bump();
                        } else {
                            self.error_expected("`,` or `]` in slice pattern");
                            break;
                        }
                    }
                }
                self.delim_depth = self.delim_depth.saturating_sub(1);
                let end = self
                    .expect(&TokenKind::RBracket, " to close slice pattern")
                    .map(|t| t.span)
                    .unwrap_or_else(|| self.prev_span());
                Pattern {
                    kind: PatternKind::Slice(elems),
                    span: start.merge(end),
                }
            }
            TokenKind::Ident(_) | TokenKind::Take | TokenKind::Test => {
                let Some(path) = self.parse_path(false) else {
                    return Pattern {
                        kind: PatternKind::Error,
                        span: start,
                    };
                };
                if !self.cur_has_newline() && self.eat(&TokenKind::LParen).is_some() {
                    self.delim_depth += 1;
                    let mut fields = Vec::new();
                    while !self.check(&TokenKind::RParen) && !self.at_eof() {
                        let before = self.pos;
                        fields.push(self.parse_pattern());
                        if self.eat(&TokenKind::Comma).is_none()
                            && !self.check(&TokenKind::RParen)
                        {
                            if self.pos == before {
                                let _ = self.bump();
                            } else {
                                self.error_expected("`,` or `)` in tuple struct pattern");
                                break;
                            }
                        }
                    }
                    self.delim_depth = self.delim_depth.saturating_sub(1);
                    let end = self
                        .expect(&TokenKind::RParen, " to close tuple struct pattern")
                        .map(|t| t.span)
                        .unwrap_or_else(|| self.prev_span());
                    Pattern {
                        kind: PatternKind::TupleStruct { path, fields },
                        span: start.merge(end),
                    }
                } else if !self.cur_has_newline() && self.check(&TokenKind::LBrace) {
                    let (fields, has_rest) = self.parse_struct_pat_fields();
                    Pattern {
                        kind: PatternKind::Struct {
                            path,
                            fields,
                            has_rest,
                        },
                        span: start.merge(self.prev_span()),
                    }
                } else if matches!(self.cur_kind(), TokenKind::DotDot | TokenKind::DotDotEq) {
                    self.maybe_pattern_range(Pattern {
                        span: path.span,
                        kind: PatternKind::Path(path),
                    })
                } else if path.segments.len() == 1 {
                    let name = path.segments[0].ident.clone();
                    let subpattern = if self.eat(&TokenKind::At).is_some() {
                        Some(Box::new(self.parse_single_pattern()))
                    } else {
                        None
                    };
                    let end = subpattern.as_ref().map(|s| s.span).unwrap_or(name.span);
                    Pattern {
                        kind: PatternKind::Ident {
                            is_mut: false,
                            name,
                            subpattern,
                        },
                        span: start.merge(end),
                    }
                } else {
                    let span = path.span;
                    Pattern {
                        kind: PatternKind::Path(path),
                        span,
                    }
                }
            }
            _ => {
                self.error_expected_name("pattern");
                if !matches!(
                    self.cur_kind(),
                    TokenKind::RBrace
                        | TokenKind::RParen
                        | TokenKind::FatArrow
                        | TokenKind::Comma
                        | TokenKind::Eof
                ) {
                    let _ = self.bump();
                }
                Pattern {
                    kind: PatternKind::Error,
                    span: start,
                }
            }
        }
    }

    fn parse_literal_pattern(&mut self, start: Span, negated: bool) -> Pattern {
        let lit = match self.cur_kind().clone() {
            TokenKind::Int { base, text, suffix } => {
                let _ = self.bump();
                Literal::Int { base, text, suffix }
            }
            TokenKind::Float { text, suffix } => {
                let _ = self.bump();
                Literal::Float { text, suffix }
            }
            TokenKind::String(s) => {
                let _ = self.bump();
                Literal::String(s)
            }
            TokenKind::RawString { hashes, value } => {
                let _ = self.bump();
                Literal::RawString { hashes, value }
            }
            TokenKind::Char(c) => {
                let _ = self.bump();
                Literal::Char(c)
            }
            TokenKind::True => {
                let _ = self.bump();
                Literal::Bool(true)
            }
            TokenKind::False => {
                let _ = self.bump();
                Literal::Bool(false)
            }
            _ => {
                self.error_expected("literal in pattern");
                return Pattern {
                    kind: PatternKind::Error,
                    span: start,
                };
            }
        };
        Pattern {
            kind: PatternKind::Literal { lit, negated },
            span: start.merge(self.prev_span()),
        }
    }

    fn parse_pattern_bound(&mut self) -> Pattern {
        let end_start = self.cur_span();
        if self.eat(&TokenKind::Minus).is_some() {
            self.parse_literal_pattern(end_start, true)
        } else if matches!(self.cur_kind(), TokenKind::Ident(_) | TokenKind::Take | TokenKind::Test) {
            let path = self.parse_path(false).expect("identifier starts a path");
            Pattern { span: path.span, kind: PatternKind::Path(path) }
        } else {
            self.parse_literal_pattern(end_start, false)
        }
    }

    fn maybe_pattern_range(&mut self, start_pat: Pattern) -> Pattern {
        let inclusive = if self.eat(&TokenKind::DotDotEq).is_some() {
            true
        } else if self.eat(&TokenKind::DotDot).is_some() {
            false
        } else {
            return start_pat;
        };
        if !inclusive && matches!(self.cur_kind(), TokenKind::FatArrow | TokenKind::If | TokenKind::Pipe
            | TokenKind::Comma | TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace | TokenKind::Eq) {
            return Pattern {
                span: start_pat.span.merge(self.prev_span()),
                kind: PatternKind::Range { start: Some(Box::new(start_pat)), end: None, inclusive },
            };
        }
        let end_pat = self.parse_pattern_bound();
        let span = start_pat.span.merge(end_pat.span);
        Pattern {
            kind: PatternKind::Range {
                start: Some(Box::new(start_pat)),
                end: Some(Box::new(end_pat)),
                inclusive,
            },
            span,
        }
    }

    fn parse_struct_pat_fields(&mut self) -> (Vec<StructPatField>, bool) {
        let _ = self.expect(&TokenKind::LBrace, " to open struct pattern");
        self.delim_depth += 1;
        let mut fields = Vec::new();
        let mut has_rest = false;
        while !self.check(&TokenKind::RBrace) && !self.at_eof() {
            let before = self.pos;
            if self.eat(&TokenKind::DotDot).is_some() {
                has_rest = true;
                let _ = self.eat(&TokenKind::Comma);
                break;
            }
            let f_start = self.cur_span();
            let is_mut = self.eat(&TokenKind::Mut).is_some();
            if let Some(name) = self.expect_ident(" for struct pattern field") {
                let pattern = if self.eat(&TokenKind::Colon).is_some() {
                    Some(self.parse_pattern())
                } else {
                    None
                };
                let span = f_start.merge(self.prev_span());
                fields.push(StructPatField {
                    name,
                    pattern,
                    is_mut,
                    span,
                });
            }
            if self.pos == before && !self.at_eof() {
                let _ = self.bump();
                continue;
            }
            if !self.eat_field_sep() && !self.check(&TokenKind::RBrace) {
                self.error_expected("`,` or `}` in struct pattern");
                break;
            }
        }
        self.delim_depth = self.delim_depth.saturating_sub(1);
        let _ = self.expect(&TokenKind::RBrace, " to close struct pattern");
        (fields, has_rest)
    }

    // -------------------------------------------------------------------------
    // Error Recovery
    // -------------------------------------------------------------------------

    /// Deterministic top-level item recovery fence tokens recognized at brace depth 0.
    fn is_top_level_recovery_fence(&self) -> bool {
        matches!(
            self.cur_kind(),
            TokenKind::Fn
                | TokenKind::Struct
                | TokenKind::Enum
                | TokenKind::Capability
                | TokenKind::Trait
                | TokenKind::Impl
                | TokenKind::Type
                | TokenKind::Const
                | TokenKind::Extern
                | TokenKind::Mod
                | TokenKind::Pub
                | TokenKind::Use
                | TokenKind::At
        ) || self.is_test_item_start()
    }

    fn synchronize_item(&mut self) {
        let mut brace_depth = 0usize;
        while !self.at_eof() {
            if brace_depth == 0 && self.is_top_level_recovery_fence() {
                return;
            }
            match self.cur_kind() {
                TokenKind::LBrace => {
                    brace_depth += 1;
                    let _ = self.bump();
                }
                TokenKind::RBrace => {
                    if brace_depth == 0 {
                        let _ = self.bump();
                        return;
                    }
                    brace_depth -= 1;
                    let _ = self.bump();
                }
                _ => {
                    let _ = self.bump();
                }
            }
        }
    }

    fn synchronize_stmt(&mut self) {
        while !self.at_eof() {
            if self.eat(&TokenKind::Semi).is_some() {
                return;
            }
            if self.check(&TokenKind::RBrace) {
                return;
            }
            if self.cur_has_newline()
                && (self.is_item_start()
                    || matches!(
                        self.cur_kind(),
                        TokenKind::Let
                            | TokenKind::Assert
                            | TokenKind::Return
                            | TokenKind::Break
                            | TokenKind::Continue
                            | TokenKind::If
                            | TokenKind::Match
                            | TokenKind::For
                            | TokenKind::While
                            | TokenKind::Loop
                            | TokenKind::With
                    ))
            {
                return;
            }
            let _ = self.bump();
        }
    }
}

fn expr_as_path(expr: &Expr) -> Option<Path> {
    let mut rev_segments = Vec::new();
    let mut cur = expr;
    loop {
        match &cur.kind {
            ExprKind::Path(path) => {
                let mut segments = path.segments.clone();
                rev_segments.reverse();
                segments.extend(rev_segments);
                return Some(Path {
                    segments,
                    span: expr.span,
                });
            }
            ExprKind::Field { base, field } => {
                rev_segments.push(PathSegment {
                    ident: field.clone(),
                    generics: Vec::new(),
                    span: field.span,
                });
                cur = base;
            }
            _ => return None,
        }
    }
}

fn skip_raw_escape(bytes: &[u8], i: &mut usize) {
    if bytes.get(*i) != Some(&b'\\') {
        return;
    }
    *i += 1;
    if bytes.get(*i) == Some(&b'u') && bytes.get(*i + 1) == Some(&b'{') {
        *i += 2;
        while *i < bytes.len() && bytes[*i] != b'}' {
            *i += 1;
        }
        if *i < bytes.len() {
            *i += 1;
        }
    } else if *i < bytes.len() {
        *i += 1;
    }
}

fn find_raw_open_brace(raw: &str, start: usize) -> Option<usize> {
    let bytes = raw.as_bytes();
    let mut i = start;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => skip_raw_escape(bytes, &mut i),
            b'{' if bytes.get(i + 1) == Some(&b'{') => i += 2,
            b'{' => return Some(i),
            b'}' if bytes.get(i + 1) == Some(&b'}') => i += 2,
            _ => i += 1,
        }
    }
    None
}

fn advance_raw_escaped_brace(raw: &str, raw_pos: &mut usize) {
    let bytes = raw.as_bytes();
    let mut i = *raw_pos;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => skip_raw_escape(bytes, &mut i),
            b'{' if bytes.get(i + 1) == Some(&b'{') => {
                *raw_pos = i + 2;
                return;
            }
            b'}' if bytes.get(i + 1) == Some(&b'}') => i += 2,
            _ => i += 1,
        }
    }
}

fn is_raw_json_object(raw: &str, open_brace: usize) -> bool {
    let bytes = raw.as_bytes();
    if bytes.get(open_brace) != Some(&b'{') {
        return false;
    }
    let mut i = open_brace + 1;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if bytes.get(i) != Some(&b'\\') || bytes.get(i + 1) != Some(&b'"') {
        return false;
    }
    i += 2;
    let mut closed = false;
    let mut escaped_json = false;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            if bytes.get(i + 1) == Some(&b'\\') {
                escaped_json = !escaped_json;
                i += 2;
                continue;
            }
            if bytes.get(i + 1) == Some(&b'"') {
                i += 2;
                if !escaped_json {
                    closed = true;
                    break;
                }
                escaped_json = false;
                continue;
            }
            escaped_json = false;
            skip_raw_escape(bytes, &mut i);
            continue;
        }
        escaped_json = false;
        i += 1;
    }
    if !closed {
        return false;
    }
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    bytes.get(i) == Some(&b':')
}

fn scan_raw_json_object(raw: &str, open_brace: usize) -> Result<usize, &'static str> {
    let bytes = raw.as_bytes();
    let mut i = open_brace + 1;
    let mut depth = 1usize;
    let mut in_quote = false;
    let mut escaped_json = false;
    while i < bytes.len() {
        if in_quote {
            if bytes[i] == b'\\' {
                if bytes.get(i + 1) == Some(&b'\\') {
                    escaped_json = !escaped_json;
                    i += 2;
                    continue;
                }
                if bytes.get(i + 1) == Some(&b'"') {
                    if !escaped_json {
                        in_quote = false;
                    }
                    escaped_json = false;
                    i += 2;
                    continue;
                }
                escaped_json = false;
                skip_raw_escape(bytes, &mut i);
                continue;
            }
            escaped_json = false;
            i += 1;
            continue;
        }
        match bytes[i] {
            b'\\' if bytes.get(i + 1) == Some(&b'"') => {
                in_quote = true;
                escaped_json = false;
                i += 2;
            }
            b'\\' => skip_raw_escape(bytes, &mut i),
            b'{' => {
                if !is_raw_json_object(raw, i) {
                    return Err("unescaped `{expr}` inside JSON string literal");
                }
                depth += 1;
                i += 1;
            }
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Ok(i);
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    Err("unterminated `{` in JSON string literal")
}

fn find_raw_placeholder_end(raw: &str, open_brace: usize) -> Option<usize> {
    let bytes = raw.as_bytes();
    let mut i = open_brace + 1;
    let mut depth = 1usize;
    let mut in_quote: Option<u8> = None;
    while i < bytes.len() {
        if let Some(q) = in_quote {
            if bytes[i] == b'\\' {
                if q == b'"' && bytes.get(i + 1) == Some(&b'"') {
                    in_quote = None;
                    i += 2;
                    continue;
                }
                skip_raw_escape(bytes, &mut i);
                continue;
            }
            if q == b'\'' && bytes[i] == b'\'' {
                in_quote = None;
            }
            i += 1;
            continue;
        }
        match bytes[i] {
            b'\\' if bytes.get(i + 1) == Some(&b'"') => {
                in_quote = Some(b'"');
                i += 2;
            }
            b'\'' => {
                in_quote = Some(b'\'');
                i += 1;
            }
            b'\\' => skip_raw_escape(bytes, &mut i),
            b'{' => {
                depth += 1;
                i += 1;
            }
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    None
}

fn split_format_expr_and_spec(inner: &str) -> (&str, Option<String>) {
    let mut depth = 0usize;
    let mut in_quote: Option<char> = None;
    let mut escaped = false;
    let bytes = inner.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let ch = inner[i..].chars().next().unwrap_or('\0');
        let clen = ch.len_utf8();
        if let Some(q) = in_quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                in_quote = None;
            }
        } else {
            match ch {
                '"' | '\'' => in_quote = Some(ch),
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' => depth = depth.saturating_sub(1),
                ':' if depth == 0 => {
                    if bytes.get(i + 1) == Some(&b':') {
                        i += 2;
                        continue;
                    }
                    let rest = inner[i + 1..].trim();
                    return (&inner[..i], Some(rest.to_owned()));
                }
                _ => {}
            }
        }
        i += clen;
    }
    (inner, None)
}
