//! Recursive-descent + Pratt expression parser for Slime v0.1 with error recovery.

use slime_diagnostics::{Diagnostic, DiagnosticBag, FileId, Span};

use crate::ast::*;
use crate::lexer::{lex_for_parser, TriviaMode};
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

/// Parsed syntax and diagnostics for clients that do not retain a token stream.
#[derive(Clone, Debug)]
pub struct AstResult {
    /// Recovered syntax tree, including inner and outer documentation.
    pub module: crate::ast::Module,
    /// Combined lexer and parser diagnostics.
    pub diagnostics: DiagnosticBag,
}

/// Parse a complete file without copying non-documentation trivia into tokens.
/// Use [`parse_with_edition`] for formatting, lossless tooling and token inspection.
pub fn parse_ast_with_edition(file: FileId, source: &str, edition: crate::Edition) -> AstResult {
    parse_source(file, source, 0, edition, TriviaMode::DocsOnly).0
}

pub(crate) fn parse_from_with_edition(
    file: FileId,
    source: &str,
    start: usize,
    edition: crate::Edition,
) -> ParseResult {
    let (ast, tokens) = parse_source(file, source, start, edition, TriviaMode::All);
    ParseResult { module: ast.module, tokens, diagnostics: ast.diagnostics }
}

fn parse_source(
    file: FileId,
    source: &str,
    start: usize,
    edition: crate::Edition,
    mode: TriviaMode,
) -> (AstResult, Vec<Token>) {
    let lexed = lex_for_parser(file, source, start, edition, mode);
    let mut parser = Parser::new(file, source, &lexed.tokens, lexed.diagnostics, edition);
    let module = parser.parse_module();
    (AstResult { module, diagnostics: parser.diagnostics }, lexed.tokens)
}

/// Grammar rules need the kind and the precise span, including synthetic
/// closing angles. The lexer retains ownership of the token and its trivia.
pub(crate) struct Consumed<'a> {
    pub(crate) kind: &'a TokenKind,
    pub(crate) span: Span,
}

pub(crate) struct Parser<'a> {
    pub(crate) file: FileId,
    pub(crate) source: &'a str,
    pub(crate) tokens: &'a [Token],
    pub(crate) pos: usize,
    pub(crate) last_ended_stmt: bool,
    /// Tracks split `>` tokens when parsing nested generic type arguments (e.g. `Vec<Option<i32>>`).
    pub(crate) pending_gt: Option<Span>,
    /// Depth inside `(...)` or `[...]` where newlines never terminate expressions.
    pub(crate) delim_depth: usize,
    /// Guard against stack overflow on pathologically nested input.
    pub(crate) depth: usize,
    /// True while parsing a `@when(...)` or `when <cond>` condition so `capability.<name>` parses as a path base.
    pub(crate) in_target_cond: bool,
    pub(crate) edition: crate::Edition,
    pub(crate) diagnostics: DiagnosticBag,
}

impl<'a> Parser<'a> {
    pub(crate) fn new(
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
            in_target_cond: false,
            edition,
            diagnostics,
        }
    }

    #[inline]
    pub(crate) fn eof_token(&self) -> Token {
        Token {
            kind: TokenKind::Eof,
            span: Span::new(self.file, 0, 0),
            leading_trivia: Vec::new(),
            has_newline_before: false,
        }
    }

    #[inline]
    pub(crate) fn cur(&self) -> &'a Token {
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
    pub(crate) fn peek_at(&self, offset: usize) -> Option<&Token> {
        self.tokens.get(self.pos + offset)
    }

    #[inline]
    pub(crate) fn cur_kind(&self) -> &TokenKind {
        if self.pending_gt.is_some() {
            return &TokenKind::Gt;
        }
        &self.cur().kind
    }

    #[inline]
    pub(crate) fn cur_span(&self) -> Span {
        if let Some(span) = self.pending_gt {
            return span;
        }
        self.cur().span
    }

    #[inline]
    pub(crate) fn cur_has_newline(&self) -> bool {
        if self.pending_gt.is_some() {
            return false;
        }
        self.cur().has_newline_before
    }

    #[inline]
    pub(crate) fn prev_span(&self) -> Span {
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
    pub(crate) fn at_eof(&self) -> bool {
        self.pending_gt.is_none() && matches!(self.cur().kind, TokenKind::Eof)
    }

    #[inline]
    pub(crate) fn check(&self, expected: &TokenKind) -> bool {
        if self.pending_gt.is_some() {
            return *expected == TokenKind::Gt;
        }
        &self.cur().kind == expected
    }

    #[inline]
    pub(crate) fn bump(&mut self) -> Consumed<'a> {
        if let Some(span) = self.pending_gt.take() {
            self.last_ended_stmt = false;
            return Consumed { kind: &TokenKind::Gt, span };
        }
        let tok = self.cur();
        if !matches!(tok.kind, TokenKind::Eof) {
            self.last_ended_stmt = tok.kind.ends_stmt();
            self.pos += 1;
        }
        Consumed { kind: &tok.kind, span: tok.span }
    }

    pub(crate) fn eat(&mut self, expected: &TokenKind) -> Option<Consumed<'a>> {
        if self.check(expected) {
            Some(self.bump())
        } else {
            None
        }
    }

    pub(crate) fn expect(&mut self, expected: &TokenKind, context: &str) -> Option<Consumed<'a>> {
        if self.check(expected) {
            return Some(self.bump());
        }
        self.error_expected(&format!("{}{}", expected.describe(), context));
        None
    }

    pub(crate) fn contextual_ident_name(kind: &TokenKind) -> Option<&str> {
        match kind {
            TokenKind::Ident(name) => Some(name.as_str()),
            TokenKind::Take => Some("take"),
            TokenKind::Test => Some("test"),
            _ => None,
        }
    }

    pub(crate) fn is_test_item_start(&self) -> bool {
        matches!(self.cur_kind(), TokenKind::Test)
            && self
                .peek_at(1)
                .is_some_and(|t| matches!(t.kind, TokenKind::String(_) | TokenKind::RawString { .. }))
    }

    pub(crate) fn is_take_mode_prefix(&self, allow_type_prefix: bool) -> bool {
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

    pub(crate) fn expect_ident(&mut self, context: &str) -> Option<Ident> {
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

    pub(crate) fn error_expected_name(&mut self, expected: &str) {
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

    pub(crate) fn error_expected(&mut self, expected: &str) {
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

    pub(crate) fn error_msg(&mut self, code: &'static str, msg: impl Into<String>, span: Span) {
        self.diagnostics
            .push(Diagnostic::error(msg).with_code(code).with_primary(span, "here"));
    }

    pub(crate) fn enter_recursion(&mut self) -> bool {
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

    pub(crate) fn exit_recursion(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    pub(crate) fn collect_doc_comments(&self, inner: bool) -> Vec<String> {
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
    pub(crate) fn is_newline_enum_shorthand(&self) -> bool {
        self.cur_has_newline()
            && self.check(&TokenKind::Dot)
            && matches!(
                self.peek_at(1).map(|t| &t.kind),
                Some(TokenKind::Ident(name))
                    if name.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
            )
    }

    #[inline]
    pub(crate) fn is_dot_continuation(&self) -> bool {
        self.check(&TokenKind::Dot) && !self.is_newline_enum_shorthand()
    }

    #[inline]
    pub(crate) fn is_unconditional_binary_continuation(&self) -> bool {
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

    pub(crate) fn line_indent(&self, offset: u32) -> usize {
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
    pub(crate) fn is_leading_binary_continuation(&self, lhs_start: u32) -> bool {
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
    pub(crate) fn continues_binary_across_newline(&self, lhs: &Expr) -> bool {
        if matches!(
            lhs.kind,
            ExprKind::Return { .. }
                | ExprKind::Break { .. }
                | ExprKind::Continue { .. }
                | ExprKind::Yield { .. }
                | ExprKind::Assert { .. }
                | ExprKind::Error
        ) {
            return false;
        }
        self.is_leading_binary_continuation(lhs.span.start)
    }

    pub(crate) fn stmt_diverges(stmt: &Stmt) -> bool {
        matches!(
            &stmt.kind,
            StmtKind::Expr { expr, .. }
                if matches!(
                    expr.kind,
                    ExprKind::Return { .. } | ExprKind::Break { .. } | ExprKind::Continue { .. }
                )
        )
    }

    #[inline]
    pub(crate) fn at_stmt_terminator(&self) -> bool {
        matches!(self.cur_kind(), TokenKind::Semi | TokenKind::RBrace | TokenKind::Eof)
            || (self.cur_has_newline()
                && self.last_ended_stmt
                && (!self.cur_kind().is_continuation() || self.is_newline_enum_shorthand())
                && !self.is_unconditional_binary_continuation())
    }

    pub(crate) fn eat_term(&mut self) {
        while self.eat(&TokenKind::Semi).is_some() {}
    }

    /// Consumes `>` in a generic parameter/argument list, splitting `>>` cleanly.
    pub(crate) fn eat_type_gt(&mut self) -> Option<Span> {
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

    pub(crate) fn expect_type_gt(&mut self, context: &str) -> Option<Span> {
        if let Some(span) = self.eat_type_gt() {
            return Some(span);
        }
        self.error_expected(&format!("`>`{context}"));
        None
    }

    pub(crate) fn check_type_gt(&self) -> bool {
        self.pending_gt.is_some() || matches!(self.cur_kind(), TokenKind::Gt | TokenKind::Shr)
    }

    // -------------------------------------------------------------------------
    // Module & Attributes
    // -------------------------------------------------------------------------


    // -------------------------------------------------------------------------
    // Error Recovery
    // -------------------------------------------------------------------------

    /// Deterministic top-level item recovery fence tokens recognized at brace depth 0.
    pub(crate) fn is_top_level_recovery_fence(&self) -> bool {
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

    pub(crate) fn synchronize_item(&mut self) {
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

    pub(crate) fn synchronize_stmt(&mut self) {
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

#[cfg(test)]
mod tests;
